package tv.plurx.app.diagnostics

import com.sun.net.httpserver.HttpServer
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import okhttp3.EventListener
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import tv.plurx.app.data.*
import tv.plurx.app.livetv.LiveTvApi
import tv.plurx.app.livetv.LiveTvFailure
import tv.plurx.app.player.ContinuousProfileHttp
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.SocketTimeoutException
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/** Real requests through each client that can start playback, answered by a
 * loopback server, read back from the recorder a report is made from. There is
 * no Main dispatcher here: naming the default recorder must not need one. */
class DiagnosticRequestTest {
    private lateinit var server: HttpServer
    private lateinit var client: OkHttpClient
    private lateinit var recorder: DiagnosticRecorder
    private lateinit var saved: Session.PlaybackAuthorization
    @Volatile private var answer: () -> Pair<Int, String> = { 500 to "" }
    @Volatile private var startCause: String? = null
    private val origin get() = "http://127.0.0.1:${server.address.port}"

    @Before fun setup() {
        server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 1)
        server.createContext("/") { exchange ->
            exchange.requestBody.use { it.readBytes() }
            val (status, body) = answer(); val bytes = body.toByteArray()
            startCause?.let { exchange.responseHeaders.add("X-Plurx-Start-Cause", it) }
            exchange.sendResponseHeaders(status, if (bytes.isEmpty()) -1 else bytes.size.toLong())
            exchange.responseBody.use { if (bytes.isNotEmpty()) it.write(bytes) }
        }
        server.start()
        saved = Session.playbackAuthorization(); Session.origin = origin; Session.token = "fixture-viewer"
        recorder = DiagnosticRecorder(monotonic = { 0 })
        DiagnosticRequest.sink = { domain, kind, facts, generation -> recorder.record(domain, kind, facts, generation) }
        client = Net.authenticatedClient { System.nanoTime() / 1_000_000 }.newBuilder().eventListener(EventListener.NONE).build()
    }
    @After fun cleanup() {
        DiagnosticRequest.sink = DiagnosticRuntime::record
        server.stop(0); client.connectionPool.evictAll(); client.dispatcher.executorService.shutdown()
        Session.origin = saved.origin; Session.token = saved.token
    }
    /** Recorded requests, each accepted by the validator every client shares. */
    private fun requests(): List<JsonObject> = recorder.freeze().events.filter { it.domain == "network" && it.kind == "request" }.map { event ->
        val text = DiagnosticJson.encodeToString(DiagnosticEvent.serializer(), event)
        DiagnosticWire.event(text.toByteArray()); assertFalse(text, text.contains("CANARY"))
        event.facts
    }
    private fun expect(facts: JsonObject, route: String, method: String, status: Int, code: String?) {
        assertEquals(JsonPrimitive(route), facts["route"]); assertEquals(JsonPrimitive(method), facts["method"])
        assertEquals(JsonPrimitive(status), facts["status"]); assertEquals(code?.let(::JsonPrimitive), facts["code"])
    }
    private suspend fun startMovie() = Net.api(origin, client).createHlsSession(7, CreateSessionReq(playback_id = "fixture"))

    @Test fun refusedMovieStartNamesItsRouteAndTypedCode() = runBlocking {
        val body = """{"code":"hevc_configuration_unverified","message":"CANARY_TITLE cannot play"}"""
        answer = { 409 to body }
        val error = runCatching { startMovie() }.exceptionOrNull() as retrofit2.HttpException
        assertEquals("the caller still reads the whole refusal", body, error.response()!!.errorBody()!!.string())
        expect(requests().single(), "playback", "POST", 409, "hevc_configuration_unverified")
    }

    @Test fun refusedMovieStartNamesItsCauseFromTheClosedListOnly() = runBlocking {
        answer = { 503 to """{"code":"media_owner_transition","message":"reading /CANARY_PATH"}""" }
        for ((sent, kept) in listOf("store_unavailable" to "store_unavailable", "CANARY_PATH" to null, null to null)) {
            startCause = sent; runCatching { startMovie() }.exceptionOrNull().let { (it as retrofit2.HttpException).response()!!.errorBody()!!.string() }
            val last = requests().last()
            expect(last, "playback", "POST", 503, "media_owner_transition")
            assertEquals(kept?.let(::JsonPrimitive), last["start_cause"])
        }
    }

    @Test fun aCauseNeverOutlivesACodeTheRecorderDropped() {
        recorder.record("network", "request", mapOf("route" to JsonPrimitive("playback"), "status" to JsonPrimitive(503),
            "code" to JsonPrimitive("CANARY_CODE"), "start_cause" to JsonPrimitive("store_unavailable")))
        val event = recorder.freeze().events.single()
        assertTrue(event.valid()); assertNull(event.facts["code"]); assertNull(event.facts["start_cause"])
    }

    @Test fun refusedLiveTvStartNamesItsRouteAndTypedCode() = runBlocking {
        val api = LiveTvApi(origin, "fixture-viewer")
        answer = { 503 to """{"code":"drm_unsupported","message":"CANARY_CHANNEL is encrypted"}""" }
        assertEquals("drm_unsupported", (runCatching { api.start("7.1", "") }.exceptionOrNull() as LiveTvFailure).code)
        server.stop(0)
        assertTrue(runCatching { api.keepalive("capability") }.isFailure)
        val recorded = requests(); assertEquals(2, recorded.size)
        expect(recorded[0], "live_tv", "POST", 503, "drm_unsupported")
        expect(recorded[1], "live_tv", "PUT", 0, null); assertEquals(JsonPrimitive("network"), recorded[1]["failure"])
    }

    @Test fun refusedSharedDecisionIsRecordedWithItsTypedCode() = runBlocking {
        val reference = SharedPlaybackReference("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333", "1", "2")
        val base = "/api/v1/shared/imports/${reference.import_id}/files/${"L".repeat(236)}"; val revision = "a".repeat(64)
        val detail = buildJsonObject { put("lifecycle_generation", 1); put("files", buildJsonArray { add(buildJsonObject {
            put("file_id", "7"); put("revision", revision); put("file_base", base)
            put("reference", buildJsonObject { put("item", Json.encodeToJsonElement(reference)); put("file_id", "7"); put("revision", revision); put("lifecycle_generation", 1) })
        }) }) }.toString()
        fun transport(status: Int, text: String) = OkHttpClient.Builder().addInterceptor { response(it.request(), status, text) }.build()
        val context = PlaybackFileContext.authenticatedDetailForTest(reference, "7", transport(200, detail))
        val caps = capsDocument(videoCodecCaps(emptyList()), listOf("aac"), emptySet(), emptyList(), ClientInfo("android", "fixture", "fixture"))
        for ((status, code) in listOf(409 to "hevc_configuration_unverified", 401 to "untyped")) {
            val refusing = transport(status, """{"code":"hevc_configuration_unverified","message":"CANARY_TITLE"}""")
            assertTrue(runCatching { SharedDecisionClient.forTest(refusing).decisionForTest(context, caps) }.isFailure)
            expect(requests().last(), "playback", "POST", status, code)
        }
        val request = CreateSessionReq(playback_id = "shared", request_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc", caps = caps)
        val refusing = transport(503, """{"code":"media_session_overloaded","message":"CANARY_TITLE"}""")
        assertTrue(runCatching { SharedDecisionClient.forTest(refusing).start(context, request) }.isFailure)
        assertEquals(3, requests().size); expect(requests().last(), "playback", "POST", 503, "media_session_overloaded")
    }

    @Test fun refusedContinuousStartIsRecordedThoughItsBodyIsNeverRead() = runBlocking {
        answer = { 409 to """{"code":"hevc_configuration_unverified","message":"CANARY_TITLE"}""" }
        ContinuousProfileHttp(origin, "fixture-viewer").use { http ->
            assertTrue(runCatching { http.request("/api/v1/files/7/hls/continuous-sessions", buildJsonObject {}) }.isFailure)
        }
        expect(requests().single(), "playback", "POST", 409, "hevc_configuration_unverified")
        ContinuousProfileHttp(origin, "another-viewer").use { http ->
            assertTrue(runCatching { http.request("/api/v1/files/7/hls/continuous-sessions", buildJsonObject {}) }.isFailure)
        }
        assertEquals("another profile's request is not this sign-in's", 1, requests().size)
    }

    /** Recording must not hold back an answer or change the caller's error. */
    @Test fun refusalWhoseBodyStallsReachesTheCallerAtOnceAndTimesOutInItsOwnRead() {
        ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { listener ->
            val peer = thread { runCatching {
                val socket = listener.accept(); val input = socket.getInputStream().bufferedReader()
                while (input.readLine()?.isNotEmpty() == true) Unit
                socket.getOutputStream().apply { write("HTTP/1.1 409 Conflict\r\nContent-Length: 100\r\n\r\n{\"code\":".toByteArray()); flush() }
                input.read(); socket.close()
            } }
            val waiting = client.newBuilder().readTimeout(1, TimeUnit.SECONDS).retryOnConnectionFailure(false).build()
            Session.origin = "http://127.0.0.1:${listener.localPort}"; recorder = DiagnosticRecorder(monotonic = { 0 })
            val began = System.nanoTime()
            waiting.newCall(Request.Builder().url("http://127.0.0.1:${listener.localPort}/api/v1/files/7/decision").build()).execute().use { response ->
                assertTrue("headers wait for no body", System.nanoTime() - began < 900_000_000)
                assertEquals(409, response.code); assertTrue(requests().isEmpty())
                assertTrue(runCatching { response.body!!.string() }.exceptionOrNull() is SocketTimeoutException)
            }
            peer.join(2_000)
        }
        expect(requests().single(), "playback", "GET", 409, "untyped")
    }
    private fun response(request: Request, status: Int, text: String) = Response.Builder().request(request).protocol(Protocol.HTTP_1_1)
        .code(status).message("fixture").body(text.toResponseBody()).build()

    @Test fun unlistedCodesAndMessagesNeverEnterTheRecord() = runBlocking {
        for ((body, code) in listOf(
            """{"code":"a_code_this_build_has_never_heard_of","message":"m"}""" to "unlisted",
            """{"code":"https://CANARY_HOST/?token=CANARY_SECRET","message":"m"}""" to "unlisted",
            """{"error":"CANARY_SECRET"}""" to "untyped", "CANARY_SECRET" to "untyped", "" to "untyped", """{"code":42}""" to "untyped",
            """{"code":"untyped"}""" to "unlisted", """{"code":"drm_unsupported","pad":"${"x".repeat(17_000)}"}""" to "untyped",
        )) {
            answer = { 409 to body }; assertTrue(runCatching { startMovie() }.isFailure)
            expect(requests().last(), "playback", "POST", 409, code)
        }
        val direct = DiagnosticRecorder(monotonic = { 0 }); val listed = JsonPrimitive("drm_unsupported")
        direct.record("network", "request", mapOf("route" to JsonPrimitive("playback"), "status" to JsonPrimitive(409), "code" to JsonPrimitive("CANARY_SECRET")))
        direct.record("network", "request", mapOf("route" to JsonPrimitive("playback"), "status" to JsonPrimitive(200), "code" to listed))
        direct.record("playback", "error", mapOf("state" to JsonPrimitive("failed"), "code" to listed))
        val events = direct.freeze().events
        assertEquals(3, events.size); assertTrue(events.all { "code" !in it.facts && it.valid() })
    }

    @Test fun answerSettlingAfterASignOutBelongsToNoReport() = runBlocking {
        answer = { Session.token = "next-viewer"; 409 to """{"code":"drm_unsupported","message":"m"}""" }
        assertTrue(runCatching { startMovie() }.isFailure)
        assertTrue(requests().isEmpty())
    }

    @Test fun routesMatchTheWebClassifier() {
        val routes = mapOf(
            "playback" to listOf("/files/7/decision", "/files/7/hls/sessions", "/files/7/hls/startup-decision", "/hls/s1/status", "/hls/s1", "/sessions",
                "/files/7/direct", "/files/7/stream.mp4", "/playback-handoffs/h", "/shared/imports/i/files/LOCATOR/decision",
                "/shared/imports/i/files/LOCATOR/hls/sessions", "/library-channels/9/sessions", "/library-channels/9/resolve"),
            "live_tv" to listOf("/live-tv/channels/7.1/sessions", "/live-tv/sessions/cap/keepalive", "/live-tv"),
            "auth" to listOf("/auth/login", "/me"), "diagnostics" to listOf("/diagnostics/reports"), "settings" to listOf("/settings"),
            "browse" to listOf("/items/7", "/library-channels/9", "/files/7/decisions", "/shared/imports/i/items/7"),
        )
        for ((route, paths) in routes) for (path in paths) assertEquals(path, route, DiagnosticRequest.routeFor("/api/v1$path"))
    }
}

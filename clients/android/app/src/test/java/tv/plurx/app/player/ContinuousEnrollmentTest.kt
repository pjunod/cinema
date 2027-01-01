package tv.plurx.app.player

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.security.MessageDigest
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.ClientInfo
import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.DisplayCaps
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.MediaIntentEnvelope
import tv.plurx.app.data.MediaIntentSelection
import tv.plurx.app.data.Net
import tv.plurx.app.data.QualityCandidate
import tv.plurx.app.data.RefusalException
import tv.plurx.app.data.parseRefusal
import tv.plurx.app.data.refusalStatusOf

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ContinuousEnrollmentTest {
    private val asked = mutableListOf<String>()
    private var catalogStatus = 200
    private var createStatus = 200
    private val ordinaryStatus = ArrayDeque<Int>()
    /** The family the server has started and not handed over; null once it answers with it. */
    private var pending: String? = null
    private var handsOverAfter = Int.MAX_VALUE
    private val familyPosts = mutableListOf<JsonObject>()
    private val ended = mutableListOf<String>()
    private var code = "transcode_capacity_pending"
    /** Which route first used each request id: the server refuses the other one. */
    private val claims = mutableMapOf<String, String>()
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
        createContext("/api/v1/files/7/hls/") { exchange ->
            val sent = Net.json.parseToJsonElement(exchange.requestBody.use { it.readBytes() }.decodeToString()).jsonObject
            val route = exchange.requestURI.path.substringAfterLast('/')
            asked += route
            if (route == "continuous-sessions") familyPosts += sent
            val id = (sent["start"]?.jsonObject ?: sent).getValue("request_id").jsonPrimitive.content
            val status = when {
                route == "continuous-candidates" -> catalogStatus
                claims.getOrPut(id) { route } != route -> 409
                route == "continuous-sessions" && pending != null -> if (familyPosts.size > handsOverAfter) 200 else 503
                route == "continuous-sessions" -> createStatus
                else -> ordinaryStatus.removeFirst()
            }
            val body = when {
                status == 503 && route == "continuous-sessions" && pending != null ->
                    """{"code":"media_session_handoff_pending","message":"retry this request","pending_session_id":"$pending"}"""
                status != 200 -> """{"code":"$code","message":"refused"}"""
                route == "continuous-candidates" -> catalog()
                route == "continuous-sessions" -> handedOver(requireNotNull(pending))
                else -> """{"session_id":"ordinary","playlist_url":"/p.m3u8","vod":true}"""
            }.toByteArray()
            exchange.responseHeaders.add("Content-Type", "application/json")
            exchange.sendResponseHeaders(status, body.size.toLong())
            exchange.responseBody.use { it.write(body) }
        }
        createContext("/api/v1/hls/") { exchange ->
            val path = exchange.requestURI.path.removePrefix("/api/v1/hls/")
            if (exchange.requestMethod == "DELETE") {
                ended += path
                exchange.sendResponseHeaders(204, -1)
            } else {
                val body = family().toByteArray()
                exchange.sendResponseHeaders(200, body.size.toLong())
                exchange.responseBody.use { it.write(body) }
            }
            exchange.close()
        }
        start()
    }

    private val origin get() = "http://127.0.0.1:${server.address.port}"

    @After fun stop() = server.stop(0)

    /**
     * Two encodes were refused where one may fit, so the ordinary create is
     * asked, under an id the family's request has not used, and a retry of it
     * is the same request again.
     */
    @Test fun aServerWithNoRoomForAFamilyLeavesTheStartToTheOrdinaryCreate() = runBlocking {
        createStatus = 503
        ordinaryStatus += listOf(503, 200)
        assertTrue(runCatching { open() }.exceptionOrNull() is FamilyGivenUp)
        val instead = OrdinaryInstead()
        val ordinary = instead.move(request)
        assertEquals(503, refusalStatusOf(runCatching { ordinary(ordinary) }.exceptionOrNull()))
        val again = requireNotNull(instead.of(request))
        assertEquals(ordinary.request_id, again.request_id)
        assertEquals("ordinary", ordinary(again).session_id)
        assertNull(instead.of(request.copy(request_id = "another")))
    }

    /** The server may still be building this very request: ask it again, not another. */
    @Test fun aFamilyStillStartingIsTheSameRequestAgain() = runBlocking {
        createStatus = 503
        code = "startup_timeout"
        assertEquals("startup_timeout", (runCatching { open() }.exceptionOrNull() as? RefusalException)?.code)
        // The same code without a session names nothing this request owns.
        code = "media_session_handoff_pending"
        assertEquals(503, (runCatching { open() }.exceptionOrNull() as? ContinuousQualityHttpFailure)?.status)
    }

    /** The server started the family and could not hand it over yet: the same request collects it. */
    @Test fun aFamilyNotHandedOverYetIsCollectedByTheSameRequest() = runBlocking {
        pending = FAMILY
        handsOverAfter = 1
        assertEquals(FAMILY, start()?.session_id)
        assertEquals(2, familyPosts.size)
        assertEquals("one request, one family", 1, familyPosts.toSet().size)
        assertEquals("the player owns it now", emptyList<String>(), ended)
    }

    @Test fun aFamilyNeverHandedOverIsEndedWhenTheStartGivesUp() = runBlocking {
        pending = FAMILY
        val exhausted = mutableListOf<String>()
        // The clock passes the deadline between the first retry and the second.
        assertNull(start(nowMs = { if (familyPosts.size < 2) 0L else CreateRetry.DEADLINE_MS.toLong() }, onExhausted = { exhausted += it }))
        assertEquals(listOf("deadline"), exhausted)
        assertEquals(2, familyPosts.size)
        assertEquals(listOf(FAMILY), ended)
    }

    @Test fun aFamilyNeverHandedOverIsEndedWhenTheViewerLeaves() = runBlocking {
        pending = FAMILY
        val waiting = CompletableDeferred<Unit>()
        val start = launch(start = CoroutineStart.UNDISPATCHED) { start(onRetrying = { waiting.complete(Unit) }) }
        waiting.await()
        assertEquals("still wanted while it waits", emptyList<String>(), ended)
        start.cancelAndJoin()
        assertEquals(1, familyPosts.size)
        assertEquals(listOf(FAMILY), ended)
    }

    @Test fun aFamilyNeverHandedOverIsEndedWhenANewerStartReplacesThisOne() = runBlocking {
        pending = FAMILY
        assertNull(start(isCurrent = { familyPosts.isEmpty() }))
        assertEquals(1, familyPosts.size)
        assertEquals(listOf(FAMILY), ended)
    }

    @Test fun aFamilyNeverHandedOverIsEndedWhenNothingWillAskAgain() = runBlocking {
        pending = FAMILY
        assertTrue(runCatching { start(startContext = false) }.exceptionOrNull() is RefusalException)
        assertEquals(1, familyPosts.size)
        assertEquals(listOf(FAMILY), ended)
    }

    /** The ordinary create comes next, and the server refuses it while the family is unfinished. */
    @Test fun aFamilyGivenUpIsEndedBeforeTheOrdinaryCreateIsAsked() = runBlocking {
        pending = FAMILY
        ContinuousEnrollment(origin, "fixture").use { enrollment ->
            assertTrue(runCatching { enrollment.open(7, request) }.exceptionOrNull() is RefusalException)
            catalogStatus = 404
            assertTrue(runCatching { enrollment.open(7, request) }.exceptionOrNull() is FamilyGivenUp)
            assertEquals(listOf(FAMILY), ended)
        }
    }

    @Test fun onlyAHandoffRefusalWithASessionIdNamesASessionToEnd() {
        fun named(code: String, id: String) =
            parseRefusal(503, """{"code":"$code","message":"m","pending_session_id":"$id"}""")?.pendingSessionId
        assertEquals(FAMILY, named("media_session_handoff_pending", FAMILY))
        assertNull(named("media_session_handoff_pending", "../$FAMILY"))
        assertNull(named("startup_timeout", FAMILY))
    }

    @Test fun aCatalogThatIsNotReadyIsAskedAgain() = runBlocking {
        catalogStatus = 503
        code = "quality_catalog_unavailable"
        assertEquals(code, (runCatching { open() }.exceptionOrNull() as? RefusalException)?.code)
        assertEquals(listOf("continuous-candidates"), asked)
    }

    @Test fun aBusyCatalogLeavesTheStartToTheOrdinaryCreate() = runBlocking {
        catalogStatus = 503
        code = ""
        assertNull(open())
    }

    /** Its id already belongs to the family's request, so the ordinary create needs another. */
    @Test fun aFamilyNoLongerOfferedAfterItWasAskedForIsGivenUp() = runBlocking {
        createStatus = 503
        code = "startup_timeout"
        ContinuousEnrollment(origin, "fixture").use { enrollment ->
            assertTrue(runCatching { enrollment.open(7, request) }.exceptionOrNull() is RefusalException)
            catalogStatus = 404
            assertTrue(runCatching { enrollment.open(7, request) }.exceptionOrNull() is FamilyGivenUp)
        }
    }

    @Test fun aServerWithoutTheRouteLeavesTheStartToTheOrdinaryCreate() = runBlocking {
        catalogStatus = 404
        assertNull(open())
    }

    @Test fun aRefusalOfThisRequestIsStillAFailure() = runBlocking {
        createStatus = 422
        assertEquals(422, (runCatching { open() }.exceptionOrNull() as? ContinuousQualityHttpFailure)?.status)
    }

    private suspend fun ordinary(body: CreateSessionReq) = Net.api(origin, OkHttpClient()).createHlsSession(7, body)

    private suspend fun open() =
        ContinuousEnrollment(origin, "fixture").use { it.open(7, request) }

    /** The start as the player makes it: this ladder over this enrollment, ending sessions on the server. */
    private suspend fun start(
        startContext: Boolean = true,
        isCurrent: () -> Boolean = { true },
        nowMs: () -> Long = { 0L },
        onRetrying: (Throwable) -> Unit = {},
        onExhausted: (String) -> Unit = {},
    ): HlsStart? = ContinuousEnrollment(origin, "fixture").use { enrollment ->
        SessionCreateCoordinator(
            createSession = { requireNotNull(enrollment.open(7, it)).playback },
            isBadRequest = { false },
            freshRequestId = { error("the request keeps its id") },
            releaseSession = { id -> runBlocking { Net.api(origin, OkHttpClient()).endHlsSession(id) } },
            nowMs = nowMs,
        ).createRetryingNotYet(request, startContext, isCurrent, isNotYet = ::createIsStillBuilding,
            onRetrying = onRetrying, onExhausted = onExhausted)
    }

    private fun handedOver(session: String) =
        """{"version":1,"playback":{"session_id":"$session","playlist_url":"/api/v1/hls/$session/master.m3u8","vod":true},""" +
            """"quality":{"generation":"$GENERATION","control_epoch":1,"schedule_url":"/api/v1/hls/$session/quality-schedule",""" +
            """"family_url":"/api/v1/hls/$session/quality-family"}}"""

    private fun family(): String {
        val rows = listOf(candidate(1, 720), candidate(2, 360)).mapIndexed { index, row ->
            val rendition = "$index".repeat(64)
            """{"candidate_id":"${row.id}","rendition_id":"$rendition","init_id":"${"c".repeat(64)}","codec":"avc1.640032",""" +
                """"width":${row.width},"height":${row.height},"timescale":24,"frame_ticks":1,"segment_ticks":48,""" +
                """"peak_bps":1000000,"playlist":"video/$rendition/index.m3u8"}"""
        }
        return """{"version":1,"mode":"controlled","family_id":"${"a".repeat(64)}","master":"master.m3u8","video":$rows,"audio":null}"""
    }

    private fun candidate(seed: Int, height: Int): QualityCandidate {
        val digest = List(32) { seed }
        val hash = MessageDigest.getInstance("SHA-256")
        hash.update("plurx:auto-quality-candidate:v1\u0000".toByteArray())
        val id = hash.digest(digest.map { it.toByte() }.toByteArray()).take(16).joinToString("") { "%02x".format(it.toInt() and 255) }
        return QualityCandidate(id, digest, "encode", height * 16 / 9, height, height, grade = "sdr",
            decoder_compatible = true, complete_cache = false, sustainable = true)
    }

    private fun catalog(): String {
        val (first, second) = candidate(1, 720) to candidate(2, 360)
        return """{"version":1,"candidates":${Net.json.encodeToString(listOf(first, second))},""" +
            """"pairs":[{"primary_candidate_id":"${first.id}","companion_candidate_id":"${second.id}"}]}"""
    }

    private val request = CreateSessionReq(
        intent = MediaIntentEnvelope("fixture", 1, 1, 1, MediaIntentSelection(
            quality = QualitySelection.Manual(720), codec = CodecPolicy.AUTO, dynamic_range = DynamicRangePolicy.AUTO,
            audio_offset_ms = 0, subtitles = SubtitleSelection(SubtitleMode.OFF))),
        playback_id = "fixture", request_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc", height = 720,
        caps = DeviceCaps(v = 2, client = ClientInfo("android", "1", "fixture"), video = emptyList(),
            audio = emptyList(), containers = emptyList(), transports = emptyList(),
            display = DisplayCaps(hdr = false, dolby_vision = false)),
    )

    private companion object {
        const val FAMILY = "9e42a96e-742d-4e66-9bb1-716477d4b845"
        const val GENERATION = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
    }
}

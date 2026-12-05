package tv.plurx.app.data

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import tv.plurx.app.player.SharedStartExhausted
import tv.plurx.app.player.SharedStartLadder
import tv.plurx.app.player.SharedStartRetry
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.*
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.Request
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.MediaType.Companion.toMediaType
import okio.Buffer
import org.junit.Assert.*
import org.junit.Test

class SharedDecisionClientTest {
    private val reference = SharedPlaybackReference("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333", "9007199254740993", "9223372036854775807")
    private val base = "/api/v1/shared/imports/${reference.import_id}/files/${"L".repeat(236)}"
    private val revision = "a".repeat(64)
    private fun login() { Session.origin = "https://b.test"; Session.token = "decision-bearer" }
    private fun binding(file: String, lifecycle: JsonElement = JsonPrimitive(Long.MAX_VALUE)) = buildJsonObject {
        put("item", Json.encodeToJsonElement(reference)); put("file_id", file); put("revision", revision); put("lifecycle_generation", lifecycle)
    }
    private suspend fun context(file: String = "0", change: (JsonObject) -> JsonObject = { it }): PlaybackFileContext {
        val detail = change(buildJsonObject { put("lifecycle_generation", Long.MAX_VALUE); put("files", buildJsonArray { add(buildJsonObject {
            put("file_id", file); put("revision", revision); put("file_base", base); put("reference", binding(file))
        }) }) }).toString()
        val transport = OkHttpClient.Builder().addInterceptor { response(it.request(), detail) }.build()
        return PlaybackFileContext.authenticatedDetailForTest(reference, file, transport)
    }
    private fun response(request: Request, text: String, status: Int = 200): Response = Response.Builder().request(request).protocol(Protocol.HTTP_1_1)
        .code(status).message("fixture").body(text.toResponseBody("application/json".toMediaType())).build()
    private fun wire(file: String = "0", change: (JsonObject) -> JsonObject = { it }): String = change(buildJsonObject {
        put("file_id", file); put("reference", binding(file)); put("method", "remux"); put("play_url", "$base/stream.mp4?audio=2")
        put("delivery", buildJsonObject { put("mode", "remux"); put("url", "$base/stream.mp4?audio=2"); put("sessions_url", "$base/hls/sessions"); put("audio", 2); put("requires_hls", true); put("preserve_dolby_vision", true) })
        put("source", buildJsonObject { put("hdr", "dolby_vision"); put("container", "mkv"); put("width", 3840) })
        put("audio", buildJsonArray { add(buildJsonObject { put("index", 2); put("codec", "aac"); put("channels", 6) }) })
        put("subtitles", buildJsonArray { add(buildJsonObject { put("index", 4); put("codec", "hdmv_pgs_subtitle") }) })
        put("selection", buildJsonObject { put("audio_index", 2); put("subtitle_index", -1) })
        put("audio_offset_ms", -500); put("delivered_dynamic_range", "dolby_vision"); put("delivered_dolby_vision_profile", 8)
        put("quality_candidate_id", "candidate"); put("future", buildJsonObject { put("exact", Long.MAX_VALUE) })
    }).toString()
    private fun caps() = capsDocument(videoCodecCaps(listOf(VideoDecoderLimit("h264", 2160), VideoDecoderLimit("hevc", 2160))),
        listOf("aac"), setOf(HdrType.DOLBY_VISION), listOf(8), ClientInfo("android", "fixture", "existing pure capability builder"))
    @Test fun existingV2BuilderExactSourceStringsAndTypedNegotiation(): Unit = runBlocking {
        login()
        for (file in listOf("0", "9007199254740993", Long.MAX_VALUE.toString())) {
            val context = context(file); var body: JsonObject? = null
            val originalAudio = mutableListOf("aac"); val document = caps().copy(audio = originalAudio)
            val transport = OkHttpClient.Builder().addInterceptor { chain ->
                val request = chain.request(); assertEquals("POST", request.method); assertEquals("b.test", request.url.host); assertEquals("$base/decision", request.url.encodedPath)
                assertEquals("Bearer decision-bearer", request.header("Authorization")); assertEquals("-1", request.url.queryParameter("subtitle"))
                val buffer = Buffer(); request.body!!.writeTo(buffer); body = Json.parseToJsonElement(buffer.readUtf8()).jsonObject
                originalAudio.clear()
                response(request, wire(file))
            }.build()
            val result = SharedDecisionClient.forTest(transport).decisionForTest(context, document, mapOf("audio" to "2", "subtitle" to "-1", "force" to "original", "audio_offset_ms" to "-500"))
            assertEquals(Json.encodeToJsonElement(result.caps), body!!.getValue("caps")); assertEquals(2, result.caps.v); assertEquals(listOf("aac"), result.caps.audio)
            assertEquals(file, result.decision.fileId); assertEquals(Long.MAX_VALUE, context.lifecycleGeneration)
            val fields = result.decision.presentation
            assertEquals(2L, fields.delivery!!.audio); assertTrue(fields.delivery.requires_hls); assertTrue(fields.delivery.preserve_dolby_vision)
            assertEquals(6, fields.audio.first().channels); assertEquals(4L, fields.subtitles.first().index); assertEquals(8, fields.delivered_dolby_vision_profile); assertEquals(-500L, fields.audio_offset_ms)
            assertEquals(Long.MAX_VALUE, result.decision.wire.getValue("future").jsonObject.getValue("exact").jsonPrimitive.long)
            assertNotNull(runCatching { context.path("direct") }.exceptionOrNull())
        }
    }
    @Test fun lifecycleAndExactLocatorAreRequiredWithoutLocalFallback(): Unit = runBlocking {
        login()
        for (invalid in listOf(JsonPrimitive(0), JsonPrimitive(-1), JsonPrimitive(1.5), JsonPrimitive("1"), JsonPrimitive(true), JsonNull)) {
            assertNotNull(runCatching { context { JsonObject(it + ("lifecycle_generation" to invalid)) } }.exceptionOrNull())
        }
        assertNotNull(runCatching { context { JsonObject(it - "lifecycle_generation") } }.exceptionOrNull())
        assertNotNull(runCatching { context { detail ->
            val row = detail.getValue("files").jsonArray.single().jsonObject
            val binding = row.getValue("reference").jsonObject
            val source = JsonObject(binding.getValue("item").jsonObject + ("library_id" to JsonPrimitive(9007199254740993L)))
            val replacement = JsonObject(row + ("reference" to JsonObject(binding + ("item" to source))))
            JsonObject(detail + ("files" to JsonArray(listOf(replacement))))
        } }.exceptionOrNull())
        for (bad in listOf("/api/v1/files/0", base + "A", base.dropLast(1), "https://a.test$base")) {
            assertNotNull(runCatching { context { detail ->
                val row = detail.getValue("files").jsonArray.single().jsonObject
                JsonObject(detail + ("files" to JsonArray(listOf(JsonObject(row + ("file_base" to JsonPrimitive(bad)))))))
            } }.exceptionOrNull())
        }
        assertNotNull(runCatching { context { detail ->
            val row = detail.getValue("files").jsonArray.single().jsonObject
            val replacement = JsonObject(row + ("reference" to binding("0", JsonPrimitive(1))))
            JsonObject(detail + ("files" to JsonArray(listOf(replacement))))
        } }.exceptionOrNull())
    }
    @Test fun boundedBodiesForeignResponsesAndRefusalsNeverRetry(): Unit = runBlocking {
        login(); val context = context()
        for (size in listOf(4_194_304, 4_194_305)) {
            val original = wire { JsonObject(it + ("large_future" to JsonPrimitive("x".repeat(1_048_577)))) }; val text = original + " ".repeat(size - original.toByteArray().size)
            val transport = OkHttpClient.Builder().addInterceptor { response(it.request(), text) }.build()
            val result = runCatching { SharedDecisionClient.forTest(transport).decisionForTest(context, caps()) }
            if (size == 4_194_304) assertNotNull(result.getOrThrow().decision.wire["large_future"]) else assertTrue(result.isFailure)
        }
        for (status in listOf(302, 401, 403, 409, 500)) {
            var calls = 0; val transport = OkHttpClient.Builder().addInterceptor { calls++; response(it.request(), "", status).newBuilder().header("Location", "https://a.test").build() }.build()
            assertTrue(runCatching { SharedDecisionClient.forTest(transport).decisionForTest(context, caps()) }.isFailure); assertEquals(1, calls)
        }
        val transport = OkHttpClient.Builder().addInterceptor { response(it.request().newBuilder().url("https://a.test$base/decision").build(), wire()) }.build()
        assertTrue(runCatching { SharedDecisionClient.forTest(transport).decisionForTest(context, caps()) }.isFailure)
        for (key in listOf("file_id", "revision", "lifecycle_generation")) {
            val text = wire { val binding = it.getValue("reference").jsonObject; JsonObject(it + ("reference" to JsonObject(binding + (key to if (key == "lifecycle_generation") JsonPrimitive(1) else JsonPrimitive("7"))))) }
            val client = OkHttpClient.Builder().addInterceptor { response(it.request(), text) }.build()
            assertTrue(runCatching { SharedDecisionClient.forTest(client).decisionForTest(context, caps()) }.isFailure)
        }
    }
    @Test fun actualBlockedCallCancelsOnAccountChangeAndCoroutineCancellation(): Unit = runBlocking {
        for (accountChange in listOf(true, false)) {
            login(); val context = context(); val began = CompletableDeferred<Unit>(); val stopped = CompletableDeferred<Unit>()
            val client = OkHttpClient.Builder().addInterceptor { chain ->
                began.complete(Unit)
                while (!chain.call().isCanceled()) Thread.sleep(2)
                stopped.complete(Unit); throw IOException("actual call cancelled")
            }.build()
            val task = async { runCatching { SharedDecisionClient.forTest(client).decisionForTest(context, caps()) } }
            withTimeout(3000) { began.await() }
            if (accountChange) { Session.origin = "https://new.test"; Session.token = "new-bearer" } else task.cancel()
            withTimeout(3000) { stopped.await() }; assertTrue(runCatching { task.await().getOrThrow() }.isFailure)
            if (accountChange) assertEquals("new-bearer", Session.token)
        }
    }
    @Test fun unapprovedQueryAndOldContextCannotIssueRequest(): Unit = runBlocking {
        login(); val context = context(); var calls = 0
        val transport = OkHttpClient.Builder().addInterceptor { calls++; response(it.request(), wire()) }.build(); val client = SharedDecisionClient.forTest(transport)
        for (query in listOf(mapOf("token" to "x"), mapOf("audio" to "01"), mapOf("subtitle" to "-2"), mapOf("audio_offset_ms" to "15001"))) {
            assertTrue(runCatching { client.decisionForTest(context, caps(), query) }.isFailure)
        }
        assertTrue(runCatching { client.decisionForTest(context, caps().copy(v = 1)) }.isFailure)
        assertTrue(runCatching { client.decisionForTest(context, caps().copy(client = caps().client.copy(ua = "x".repeat(131_073)))) }.isFailure)
        Session.token = "replaced"; assertTrue(runCatching { SharedDecisionClient.forTest(transport).decisionForTest(context, caps()) }.isFailure)
        assertEquals(0, calls)
    }
    // Synthetic complete B response through the actual authenticated client;
    // this does not qualify a physical Source producer or device playback.
    @Test fun initialStartRetainsWholeRequestAndBoundBContext(): Unit = runBlocking {
        login(); val context = context("9223372036854775807"); val session = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        val reply = buildJsonObject {
            put("session_id", session); put("playlist_url", "/api/v1/hls/$session/master.m3u8?native=1&subtitle=2"); put("vod", true); put("start_seconds", 0); put("duration_ms", 90_000)
            put("control", buildJsonObject { put("protocol", "plurx-playback-control-v1"); put("url", "/api/v1/hls/$session/control"); put("generation", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"); put("control_epoch", 1); put("next_exchange_ms", 5_000); put("lease_timeout_ms", 300_000) })
            put("future", buildJsonObject { put("exact", Long.MAX_VALUE) })
        }.toString()
        var sent: String? = null
        var progressReply: String? = null
        var progressSent: String? = null
        val transport = OkHttpClient.Builder().addInterceptor { chain ->
            if (progressReply != null) {
                assertEquals("/api/v1/shared/imports/${reference.import_id}/items/${reference.item_id}/progress", chain.request().url.encodedPath)
                assertEquals("Bearer decision-bearer", chain.request().header("Authorization"))
                val buffer = Buffer(); chain.request().body!!.writeTo(buffer)
                val bytes = buffer.readUtf8(); progressSent?.let { assertEquals(it, bytes) }; progressSent = bytes
                return@addInterceptor response(chain.request(), progressReply!!, 409)
            }
            assertEquals("$base/hls/sessions", chain.request().url.encodedPath); assertEquals("Bearer decision-bearer", chain.request().header("Authorization"))
            val buffer = Buffer(); chain.request().body!!.writeTo(buffer); sent = buffer.readUtf8(); response(chain.request(), reply)
        }.build()
        val request = CreateSessionReq(playback_id = "shared-browser", request_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc", start = 12.5, height = 720, copy = true, caps = caps())
        val result = SharedDecisionClient.forTest(transport).start(context, request)
        val subject = SharedPlaybackSubject(context, "Shared film", 12_500, 7)
        val sdrDecision = SharedDecision.decode(wire("9223372036854775807") { JsonObject(it + mapOf("delivered_dynamic_range" to JsonPrimitive("sdr"), "preserve_dolby_vision" to JsonPrimitive(false))) })
        val plan = SharedPlaybackPlan(subject, sdrDecision, request.caps!!, request)
        assertEquals(720, plan.request.height); assertEquals(12.5, plan.request.start)
        assertEquals("9223372036854775807", plan.subject.context.sourceFileId)
        assertEquals("original", plan.frozenControlSelection().getValue("quality").jsonObject.getValue("mode").jsonPrimitive.content)
        val autoPlan = SharedPlaybackPlan(subject, sdrDecision, request.caps, request.copy(quality_auto = true, native_subtitles = true, subtitle = 0, audio_offset_ms = 250))
        assertEquals(720, autoPlan.frozenControlSelection().getValue("quality").jsonObject.getValue("height").jsonPrimitive.int)
        assertEquals(0, autoPlan.frozenControlSelection().getValue("subtitle").jsonObject.getValue("track").jsonPrimitive.int)
        assertEquals(250L, autoPlan.frozenControlSelection().getValue("audio_offset_ms").jsonPrimitive.long)
        val encodedDecision = SharedDecision.decode(wire("9223372036854775807") { JsonObject(it + mapOf("method" to JsonPrimitive("transcode"), "delivered_dynamic_range" to JsonPrimitive("sdr"), "height" to JsonPrimitive(72), "delivery" to JsonObject(it.getValue("delivery").jsonObject + ("mode" to JsonPrimitive("transcode"))))) })
        val manualPlan = SharedPlaybackPlan(subject, encodedDecision, request.caps, request.copy(height = 144, quality_auto = false, copy = false))
        assertEquals(144, manualPlan.frozenControlSelection().getValue("quality").jsonObject.getValue("height").jsonPrimitive.int)
        assertTrue(runCatching { SharedPlaybackPlan(subject, sdrDecision, request.caps, request.copy(copy = false)) }.isFailure)
        assertTrue(runCatching { SharedPlaybackPlan(subject, sdrDecision, request.caps, request.copy(previous_session_id = "")) }.isFailure)
        assertTrue(runCatching { SharedPlaybackSubject(PlaybackFileContext.local(0), "Local", 0, 0).validate() }.isFailure)

        assertEquals("9223372036854775807", result.context.sourceFileId); assertEquals(reference, result.context.reference); assertEquals(session, result.context.sessionId)
        assertEquals(request, result.request); assertEquals(Net.json.encodeToJsonElement(request).jsonObject, Json.parseToJsonElement(sent!!).jsonObject)
        assertEquals(Long.MAX_VALUE, result.start.wire["future"]!!.jsonObject["exact"]!!.jsonPrimitive.long)
        assertTrue(runCatching { result.context.localId() }.isFailure)
        val metrics = buildJsonObject {
            SharedPlaybackStatus.requiredCounters.forEach { put(it, 0) }
            put("target_height", 72); put("encoder", "libx264"); put("playlist_shape", "vod"); put("producer_state", "ready"); put("server_ready_state", "ready")
            put("admitted", true); put("suspended", false); put("final", false); put("server_ready_seconds", 0.5)
        }
        val statusWire = buildJsonObject { put("subject", "shared"); put("reference", binding("9223372036854775807")); put("session_id", session)
            put("incarnation_id", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"); put("control_epoch", 1); put("status", metrics) }
        val statusClient = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
            assertEquals("/api/v1/hls/$session/status", chain.request().url.encodedPath)
            assertEquals("Bearer decision-bearer", chain.request().header("Authorization"))
            response(chain.request(), statusWire.toString())
        }.build())
        assertEquals("Shared HLS · 72p · libx264 · ready", statusClient.status(result).summary)
        fun refuses(value: JsonObject) = assertTrue(runCatching { SharedPlaybackStatus.decode(value.toString().toByteArray(), result) }.isFailure)
        listOf("file_id", "id", "producer_failed", "message").forEach { key -> refuses(JsonObject(statusWire + ("status" to JsonObject(metrics + (key to JsonPrimitive("/private/source/file")))))) }
        listOf(JsonPrimitive(-1), JsonPrimitive(1.5), JsonPrimitive("0"), JsonNull).forEach { value -> refuses(JsonObject(statusWire + ("status" to JsonObject(metrics + ("delivered_bytes" to value))))) }
        refuses(JsonObject(statusWire + ("control_epoch" to JsonPrimitive(2))))
        refuses(JsonObject(statusWire + ("incarnation_id" to JsonPrimitive("dddddddd-dddd-4ddd-8ddd-dddddddddddd"))))
        assertTrue(runCatching { SharedPlaybackStatus.decode(ByteArray(65_537) { 32 }, result) }.isFailure)
        val foreignReference = JsonObject(binding("9223372036854775807") + ("item" to JsonObject(binding("9223372036854775807").getValue("item").jsonObject + ("catalogue_epoch" to JsonPrimitive("dddddddd-dddd-4ddd-8ddd-dddddddddddd")))))
        refuses(JsonObject(statusWire + ("reference" to foreignReference)))
        val client = SharedDecisionClient.forTest(transport)
        val beat = SharedProgressBeat(session, 7, 0, 90_000, false)
        progressReply = "{\"code\":\"sharing_progress_stale\",\"current_sequence\":20}"
        repeat(2) { assertEquals(SharedProgressResult.ResyncRequired(20), client.progress(result, beat)) }
        val progressBody = Json.parseToJsonElement(progressSent!!).jsonObject
        assertEquals(setOf("session_id", "sequence", "position_ms", "duration_ms", "watched"), progressBody.keys)
        assertEquals(0L, progressBody.getValue("position_ms").jsonPrimitive.long)
        progressReply = "{\"code\":\"sharing_progress_stale\",\"current_sequence\":\"20\"}"
        assertTrue(runCatching { client.progress(result, beat) }.isFailure)
        progressReply = " ".repeat(16_385)
        assertTrue(runCatching { client.progress(result, beat) }.isFailure)
        val sequences = mutableListOf<Long>()
        val orderedTransport = OkHttpClient.Builder().addInterceptor { chain ->
            val buffer = Buffer(); chain.request().body!!.writeTo(buffer)
            sequences += Json.parseToJsonElement(buffer.readUtf8()).jsonObject.getValue("sequence").jsonPrimitive.long
            response(chain.request(), "{}")
        }.build()
        SharedDecisionClient.forTest(orderedTransport).orderedProgress(result, 7, 0, 90_000)
        SharedDecisionClient.forTest(orderedTransport).orderedProgress(result, 0, 500, 90_000)
        assertEquals(listOf(8L, 9L), sequences)
        val other = reference.copy(import_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd", library_id = "0")
        val otherBase = "/api/v1/shared/imports/${other.import_id}/files/${"L".repeat(236)}"
        val otherBinding = JsonObject(binding("0") + ("item" to Json.encodeToJsonElement(other)))
        val detail = buildJsonObject { put("lifecycle_generation", Long.MAX_VALUE); put("files", buildJsonArray { add(buildJsonObject {
            put("file_id", "0"); put("revision", revision); put("file_base", otherBase); put("reference", otherBinding)
        }) }) }.toString()
        val detailTransport = OkHttpClient.Builder().addInterceptor { response(it.request(), detail) }.build()
        val otherContext = PlaybackFileContext.authenticatedDetailForTest(other, "0", detailTransport)
        val otherSession = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"
        val originalReply = Json.parseToJsonElement(reply).jsonObject
        val otherReply = JsonObject(originalReply + mapOf("session_id" to JsonPrimitive(otherSession), "playlist_url" to JsonPrimitive("/api/v1/hls/$otherSession/master.m3u8"),
            "control" to JsonObject(originalReply.getValue("control").jsonObject + ("url" to JsonPrimitive("/api/v1/hls/$otherSession/control"))))).toString()
        val otherTransport = OkHttpClient.Builder().addInterceptor { chain ->
            if (chain.request().url.encodedPath.endsWith("/hls/sessions")) response(chain.request(), otherReply)
            else {
                assertEquals("/api/v1/shared/imports/${other.import_id}/items/${other.item_id}/progress", chain.request().url.encodedPath)
                val buffer = Buffer(); chain.request().body!!.writeTo(buffer)
                sequences += Json.parseToJsonElement(buffer.readUtf8()).jsonObject.getValue("sequence").jsonPrimitive.long
                response(chain.request(), "{}")
            }
        }.build()
        val otherClient = SharedDecisionClient.forTest(otherTransport)
        val otherPlayback = otherClient.start(otherContext, request)
        otherClient.orderedProgress(otherPlayback, 0, 1000, 90_000)
        assertEquals(listOf(8L, 9L, 10L), sequences)
        val uncertainBodies = mutableListOf<String>()
        var uncertain = true
        val retryClient = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
            val buffer = Buffer(); chain.request().body!!.writeTo(buffer)
            uncertainBodies += buffer.readUtf8()
            if (uncertain) { uncertain = false; throw java.io.IOException("lost acknowledgement") }
            response(chain.request(), "{}")
        }.build())
        assertTrue(runCatching { retryClient.orderedProgress(otherPlayback, 0, 2000, 90_000) }.isFailure)
        assertEquals(SharedProgressResult.PreviousBeatAcknowledged, retryClient.orderedProgress(otherPlayback, 0, 3000, 90_000))
        assertEquals(uncertainBodies[0], uncertainBodies[1])
        assertEquals(SharedProgressResult.Acknowledged, retryClient.orderedProgress(otherPlayback, 0, 3000, 90_000))
        assertEquals(12L, Json.parseToJsonElement(uncertainBodies[2]).jsonObject.getValue("sequence").jsonPrimitive.long)
        var ends = 0
        val endClient = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
            assertEquals("DELETE", chain.request().method)
            assertEquals("/api/v1/hls/$otherSession", chain.request().url.encodedPath)
            assertEquals("Bearer decision-bearer", chain.request().header("Authorization"))
            ends++; response(chain.request(), "", 204)
        }.build())
        endClient.end(otherPlayback)
        Session.token = "replacement-bearer"
        assertTrue(runCatching { endClient.end(otherPlayback) }.isFailure)
        assertTrue(runCatching { statusClient.status(result) }.isFailure)
        assertEquals(1, ends)


    }
    @Test fun initialStartRefusesUnsupportedFieldsBeforeNetwork(): Unit = runBlocking {
        login(); val context = context(); var calls = 0
        val client = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { calls++; response(it.request(), "{}") }.build())
        val base = CreateSessionReq(playback_id = "shared", request_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc", caps = caps())
        for (request in listOf(base.copy(previous_session_id = ""), base.copy(control_sequence = 0), base.copy(reopen_reason = ReopenReason.Stall), base.copy(request_id = base.request_id!!.uppercase()))) {
            assertTrue(runCatching { client.start(context, request) }.isFailure)
        }
        assertEquals(0, calls)
    }
    @Test fun dolbyVisionCapableSharedStartAsksToPreserveExactlyAsLocalDoes(): Unit = runBlocking {
        login(); val context = context()
        fun decide(change: (JsonObject) -> JsonObject = { it }) = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor {
            response(it.request(), wire("0", change))
        }.build())
        val subject = SharedPlaybackSubject(context, "Shared", 0, 1)
        val preserved = decide().decisionForTest(context, caps(), emptyMap())
        val plan = sharedPlaybackPlan(subject, preserved, SharedSelection(PlaybackQuality.Original), "shared", "cccccccc-cccc-4ccc-8ccc-cccccccccccc", false)
        assertEquals(true, plan.request.copy); assertEquals(true, plan.request.preserve_dolby_vision)
        // The Start carries the ask to B and on to the Source.
        var sent: JsonObject? = null
        val client = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor {
            val buffer = Buffer(); it.request().body!!.writeTo(buffer); sent = Json.parseToJsonElement(buffer.readUtf8()).jsonObject
            response(it.request(), "{}", 503)
        }.build())
        runCatching { client.start(context, plan.request) }
        assertEquals(JsonPrimitive(true), sent!!.getValue("preserve_dolby_vision"))
        // A decision that does not preserve, a transcode and a burn ask nothing, as Local.
        val stripped = decide { JsonObject(it + ("delivery" to JsonObject(it.getValue("delivery").jsonObject + ("preserve_dolby_vision" to JsonPrimitive(false))))) }
            .decisionForTest(context, caps(), emptyMap())
        assertNull(sharedPlaybackPlan(subject, stripped, SharedSelection(PlaybackQuality.Original), "shared", "cccccccc-cccc-4ccc-8ccc-cccccccccccc", false).request.preserve_dolby_vision)
        val encoded = decide { JsonObject(it + ("method" to JsonPrimitive("transcode")) + ("delivery" to JsonObject(it.getValue("delivery").jsonObject + ("mode" to JsonPrimitive("transcode"))))) }
            .decisionForTest(context, caps(), emptyMap())
        assertNull(sharedPlaybackPlan(subject, encoded, SharedSelection(PlaybackQuality.Auto), "shared", "cccccccc-cccc-4ccc-8ccc-cccccccccccc", false).request.preserve_dolby_vision)
        val burned = sharedPlaybackPlan(subject, preserved, SharedSelection(PlaybackQuality.Original, subtitle = 4, burn = true), "shared", "cccccccc-cccc-4ccc-8ccc-cccccccccccc", false)
        assertEquals(4, burned.request.subtitle_burn); assertNull(burned.request.preserve_dolby_vision)
    }

    private val startRefusals: JsonObject by lazy {
        Json.parseToJsonElement(checkNotNull(javaClass.classLoader?.getResource("protocol-cases.json")) {
            "tests/sharing/protocol-cases.json is not on the JVM test classpath"
        }.readText()).jsonObject.getValue("start_refusals").jsonObject
    }
    /** B's typed answer for [code], in the fixture's sentence for it. */
    private fun refusal(code: String) = buildJsonObject {
        put("code", code); put("message", startRefusals.getValue("sentences").jsonObject.getValue(code))
    }.toString()
    private fun startRequest() = CreateSessionReq(playback_id = "shared-player", request_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc", start = 0.0, copy = true, caps = caps())

    /** `tests/sharing/protocol-cases.json` `start_refusals`, the rows web and
     *  Swift read too: B's typed answer on a shared decision or Start keeps its
     *  status, code and sentence; 401/403 and bare answers keep only the
     *  status; and only the web's shared retry class is a "not yet". */
    @Test fun fixtureStartRefusalsKeepBsTypedAnswerAndOnlyTheSharedClassRetries(): Unit = runBlocking {
        login(); val context = context()
        assertEquals(startRefusals.getValue("retry_codes").jsonArray.map { it.jsonPrimitive.content }.toSet(), SharedStartRetry.codes)
        val rows = startRefusals.getValue("rows").jsonArray.map { it.jsonObject }.filter { it.getValue("layer").jsonPrimitive.content == "client" }
        assertTrue(rows.size >= 10)
        for (row in rows) {
            val id = row.getValue("id").jsonPrimitive.content; val status = row.getValue("status").jsonPrimitive.int
            val body = when (val value = row.getValue("body")) { is JsonNull -> ""; is JsonPrimitive -> value.content; else -> value.toString() }
            var posts = 0
            val client = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { posts++; response(it.request(), body, status) }.build())
            val error = runCatching {
                if (row.getValue("route").jsonPrimitive.content == "decision") client.decisionForTest(context, caps()) else client.start(context, startRequest())
            }.exceptionOrNull()
            assertNotNull(id, error)
            val code = row.getValue("code").takeIf { it !is JsonNull }?.jsonPrimitive?.content
            if (code != null) {
                val refusal = error as? RefusalException ?: return@runBlocking fail("$id: $error")
                assertEquals(id, status, refusal.status); assertEquals(id, code, refusal.code)
                assertEquals(id, row.getValue("body").jsonObject.getValue("message").jsonPrimitive.content, refusal.message)
            } else {
                assertFalse(id, error is RefusalException); assertEquals(id, "Server returned $status", error!!.message)
            }
            assertEquals(id, row.getValue("retry").jsonPrimitive.boolean, SharedStartRetry.isNotYet(error!!))
            assertEquals("$id: the client itself never re-posts", 1, posts)
        }
    }

    /** A Start B keeps answering "not yet" is re-posted on the fixed rungs
     *  only, with the same request and a shrinking clock, and then stops: it
     *  cannot loop. Anything else ends the sequence at once. */
    @Test fun sharedStartLadderIsBoundedAndReusesTheSameRequest(): Unit = runTest {
        login(); val context = context()
        val notYet = refusal("startup_timeout")
        val clocks = mutableListOf<String?>(); val ids = mutableSetOf<String>()
        val client = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
            clocks += chain.request().header("X-Plurx-Startup-Remaining-Ms")
            val buffer = Buffer(); chain.request().body!!.writeTo(buffer)
            ids += Json.parseToJsonElement(buffer.readUtf8()).jsonObject.getValue("request_id").jsonPrimitive.content
            response(chain.request(), notYet, 503)
        }.build())
        val began = testScheduler.currentTime
        val exhausted = runCatching { SharedStartLadder { testScheduler.currentTime }.run { client.start(context, startRequest()) } }.exceptionOrNull()
        assertEquals("ladder_spent", (exhausted as SharedStartExhausted).reason)
        assertEquals("The sharing host took too long to prepare playback.", exhausted.message)
        assertEquals(7_000L, testScheduler.currentTime - began)
        assertEquals(listOf("60000", "59000", "57000", "53000"), clocks)
        assertEquals(setOf("cccccccc-cccc-4ccc-8ccc-cccccccccccc"), ids)

        // A server that holds every answer: the absolute deadline ends it.
        var now = 0L; clocks.clear()
        val slow = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
            clocks += chain.request().header("X-Plurx-Startup-Remaining-Ms"); now += 40_000; response(chain.request(), notYet, 503)
        }.build())
        val late = runCatching { SharedStartLadder { now }.run { slow.start(context, startRequest()) } }.exceptionOrNull()
        assertEquals("deadline", (late as SharedStartExhausted).reason)
        assertEquals(listOf("60000", "20000"), clocks)

        // Not a "not yet": one post, and B's answer stands.
        var posts = 0
        val refused = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor {
            posts++; response(it.request(), refusal("sharing_start_deadline"), 503)
        }.build())
        val error = runCatching { SharedStartLadder { 0L }.run { refused.start(context, startRequest()) } }.exceptionOrNull()
        assertEquals("sharing_start_deadline", (error as RefusalException).code); assertEquals(1, posts)
    }
    /** Backing out ends the ladder at once: a cancel during the first rung's
     *  wait posts nothing more and surfaces as the cancel, never exhaustion. */
    @Test fun sharedStartLadderStopsWhenTheViewerBacksOut(): Unit = runTest {
        login(); val context = context()
        val posts = java.util.concurrent.atomic.AtomicInteger()
        val client = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor {
            posts.incrementAndGet(); response(it.request(), refusal("startup_timeout"), 503)
        }.build())
        val ladder = SharedStartLadder { testScheduler.currentTime }
        val job = async { ladder.run { client.start(context, startRequest()) } }
        // The post runs on the client's IO thread; virtual time stands still
        // until it has answered and the ladder is in its first 1 s wait.
        val began = testScheduler.currentTime
        while (posts.get() == 0) { testScheduler.runCurrent(); Thread.sleep(1) }
        repeat(50) { testScheduler.runCurrent(); Thread.sleep(2) }
        testScheduler.advanceTimeBy(500)
        assertEquals(began + 500, testScheduler.currentTime)
        job.cancel()
        val outcome = runCatching { job.await() }.exceptionOrNull()
        assertTrue("$outcome", outcome is kotlinx.coroutines.CancellationException)
        testScheduler.advanceUntilIdle()
        assertEquals(1, posts.get())
    }

    /** A direct play that falls back to HLS runs the same ladder twice: the
     *  second run's first post carries what is left of the one clock, never a
     *  fresh 60 s, and a spent clock posts nothing. */
    @Test fun sharedStartLadderKeepsOneClockAcrossDirectAndHls(): Unit = runTest {
        login(); val context = context()
        val clocks = mutableListOf<String?>(); val answers = ArrayDeque<String>()
        val client = SharedDecisionClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
            clocks += chain.request().header("X-Plurx-Startup-Remaining-Ms"); response(chain.request(), answers.removeFirst(), 503)
        }.build())
        var now = 0L
        val ladder = SharedStartLadder { now }
        // Direct: one "not yet", then a refusal the HLS fallback answers.
        answers += refusal("startup_timeout"); answers += refusal("sharing_start_unsupported")
        val direct = runCatching { ladder.run { now += 2_000; client.startDirect(context, CreateSessionReq(playback_id = "shared-player", request_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc", presentation = "direct", caps = caps())) } }.exceptionOrNull()
        assertEquals("sharing_start_unsupported", (direct as RefusalException).code)
        assertEquals(listOf("60000", "58000"), clocks)
        // HLS, on the same ladder: its first post is the shrunken clock.
        answers += refusal("sharing_start_capacity")
        val hls = runCatching { ladder.run { client.start(context, startRequest()) } }.exceptionOrNull()
        assertEquals("sharing_start_capacity", (hls as RefusalException).code)
        assertEquals(listOf("60000", "58000", "56000"), clocks)
        // Once the clock is spent, a further run posts nothing.
        now = 60_000
        val spent = runCatching { ladder.run { client.start(context, startRequest()) } }.exceptionOrNull()
        assertEquals("deadline", (spent as SharedStartExhausted).reason)
        assertEquals(3, clocks.size)
    }
}

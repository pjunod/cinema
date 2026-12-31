package tv.plurx.app.player

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.security.MessageDigest
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.encodeToString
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
import tv.plurx.app.data.MediaIntentEnvelope
import tv.plurx.app.data.MediaIntentSelection
import tv.plurx.app.data.Net
import tv.plurx.app.data.QualityCandidate
import tv.plurx.app.data.RefusalException
import tv.plurx.app.data.refusalStatusOf

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ContinuousEnrollmentTest {
    private val asked = mutableListOf<String>()
    private var catalogStatus = 200
    private var createStatus = 200
    private val ordinaryStatus = ArrayDeque<Int>()
    private var code = "transcode_capacity_pending"
    /** Which route first used each request id: the server refuses the other one. */
    private val claims = mutableMapOf<String, String>()
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
        createContext("/api/v1/files/7/hls/") { exchange ->
            val sent = Net.json.parseToJsonElement(exchange.requestBody.use { it.readBytes() }.decodeToString()).jsonObject
            val route = exchange.requestURI.path.substringAfterLast('/')
            asked += route
            val id = (sent["start"]?.jsonObject ?: sent).getValue("request_id").jsonPrimitive.content
            val status = when {
                route == "continuous-candidates" -> catalogStatus
                claims.getOrPut(id) { route } != route -> 409
                route == "continuous-sessions" -> createStatus
                else -> ordinaryStatus.removeFirst()
            }
            val body = when {
                status != 200 -> """{"code":"$code","message":"refused"}"""
                route == "continuous-candidates" -> catalog()
                else -> """{"session_id":"ordinary","playlist_url":"/p.m3u8","vod":true}"""
            }.toByteArray()
            exchange.responseHeaders.add("Content-Type", "application/json")
            exchange.sendResponseHeaders(status, body.size.toLong())
            exchange.responseBody.use { it.write(body) }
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
        code = "media_session_handoff_pending"
        assertEquals(503, (runCatching { open() }.exceptionOrNull() as? ContinuousQualityHttpFailure)?.status)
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
}

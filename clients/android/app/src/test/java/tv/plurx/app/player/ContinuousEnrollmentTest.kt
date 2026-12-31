package tv.plurx.app.player

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.security.MessageDigest
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.encodeToString
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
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

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ContinuousEnrollmentTest {
    private val asked = mutableListOf<String>()
    private var catalogStatus = 200
    private var createStatus = 200
    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
        createContext("/api/v1/files/7/hls/") { exchange ->
            exchange.requestBody.use { it.readBytes() }
            val last = exchange.requestURI.path.substringAfterLast('/')
            asked += last
            val body = (if (last == "continuous-candidates") catalog() else "{}").toByteArray()
            exchange.sendResponseHeaders(if (last == "continuous-candidates") catalogStatus else createStatus, body.size.toLong())
            exchange.responseBody.use { it.write(body) }
        }
        start()
    }

    @After fun stop() = server.stop(0)

    /** Two encodes were refused where one may fit, so the ordinary create is asked. */
    @Test fun aServerWithNoRoomForAFamilyLeavesTheStartToTheOrdinaryCreate() = runBlocking {
        createStatus = 503
        assertNull(open())
        assertEquals(listOf("continuous-candidates", "continuous-sessions"), asked)
    }

    @Test fun aCatalogThatIsNotReadyLeavesTheStartToTheOrdinaryCreate() = runBlocking {
        catalogStatus = 503
        assertNull(open())
        assertEquals(listOf("continuous-candidates"), asked)
    }

    /** Any other refusal is about this request, and stays the caller's failure. */
    @Test fun aRefusalThatIsNotAboutRoomIsStillAFailure() = runBlocking {
        createStatus = 422
        val failure = runCatching { open() }.exceptionOrNull() as? ContinuousQualityHttpFailure
        assertEquals(422, failure?.status)
    }

    private suspend fun open() =
        ContinuousEnrollment("http://127.0.0.1:${server.address.port}", "fixture").use { it.open(7, request) }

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

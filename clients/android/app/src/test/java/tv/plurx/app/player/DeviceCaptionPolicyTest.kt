package tv.plurx.app.player

import kotlinx.coroutines.test.runTest
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import retrofit2.Response
import tv.plurx.app.data.SubTrack

/** What the menu offers and does, and what the audio read accepts. */
class DeviceCaptionPolicyTest {
    private fun offered(
        selected: Boolean = false, hasSource: Boolean = true, support: DeviceSpeechSupport? = null,
        server: Boolean = false, ai: Boolean = false, tracks: List<SubTrack> = emptyList(),
    ) = offersDeviceCaptions(selected, hasSource, support, server, ai, tracks, "sdr", "en", "eng")

    @Test
    fun theEntryIsOfferedOnlyWhenNothingElseServes() {
        assertTrue(offered())
        assertTrue(offered(support = DeviceSpeechSupport.Unavailable("said why")))
        assertFalse(offered(support = DeviceSpeechSupport.Unavailable("refused", offered = false)))
        assertFalse(offered(hasSource = false))
        assertFalse(offered(server = true))
        assertFalse(offered(ai = true))
        assertFalse(offered(tracks = listOf(SubTrack(1, "subrip", "eng"))))
        assertTrue(offered(selected = true, server = true))
        assertTrue(deviceCaptionsEligible(hasSoundtrack = true, shared = false))
        assertFalse(deviceCaptionsEligible(hasSoundtrack = true, shared = true))
        assertFalse(deviceCaptionsEligible(hasSoundtrack = false, shared = false))
    }

    @Test
    fun nothingAsksForPermissionBeforeTheDeviceHasAnswered() {
        val installed = DeviceSpeechSupport.Installed("en-US")
        fun tap(selected: Boolean = false, probed: Boolean = true, support: DeviceSpeechSupport? = installed,
            picked: String? = null, language: String? = "en", permitted: Boolean = false,
        ) = deviceCaptionTap(selected, probed, support, picked, language, permitted)
        assertEquals(DeviceCaptionTap.Wait, tap(probed = false, support = null))
        assertEquals(DeviceCaptionTap.RequestPermission, tap())
        assertEquals(DeviceCaptionTap.Start, tap(permitted = true))
        assertEquals(DeviceCaptionTap.Stop, tap(selected = true))
        assertEquals(DeviceCaptionTap.Explain("no"), tap(support = DeviceSpeechSupport.Unavailable("no")))
        assertEquals(DeviceCaptionTap.AskLanguage, tap(support = null, language = null))
        assertEquals(DeviceCaptionTap.RequestPermission, tap(support = null, picked = "de", language = null))
        assertTrue(deviceCaptionPermissionNotice(canAskAgain = false).contains("Android Settings"))
        assertEquals(DeviceSpeechEngine.PERMISSION_REASON, deviceCaptionPermissionNotice(canAskAgain = true))
    }

    @Test
    fun theAudioReadIsBoundedAndItsStatusesAreNamed() = runTest {
        val window = DeviceCaptionWindow(0, 1_000)
        val type = "audio/wav".toMediaType()
        fun ok(size: Int) = Response.success(ByteArray(size).toResponseBody(type))
        assertEquals(36_096, deviceCaptionAudio(ok(36_096), window).size)
        assertTrue(runCatching { deviceCaptionAudio(ok(36_097), window) }.exceptionOrNull() is DeviceCaptionFetchFailed)
        suspend fun failure(code: Int) = runCatching {
            deviceCaptionAudio(Response.error(code, "".toResponseBody(type)), window)
        }.exceptionOrNull()
        assertTrue(failure(401) is DeviceCaptionUnauthorized)
        assertTrue(failure(403) is DeviceCaptionUnauthorized)
        assertEquals(5L, (failure(503) as DeviceCaptionBusy).seconds)
        assertTrue(failure(422) is DeviceCaptionFetchFailed)
    }

    @Test
    fun segmentsWithNoTimesOfTheirOwnDoNotStackAtTheStart() {
        val collector = DeviceRecognitionCollector("en-US", 30_000)
        collector.segment("one", listOf(DeviceRecognizedPart(0, "One.")))
        collector.segment("two", listOf(DeviceRecognizedPart(0, "Two.")))
        collector.segment("three four", listOf(DeviceRecognizedPart(0, "Three"), DeviceRecognizedPart(0, "four.")))
        assertEquals(listOf(" One."), collector.words().map { it.text })
    }
}

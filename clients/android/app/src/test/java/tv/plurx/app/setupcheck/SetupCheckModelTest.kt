package tv.plurx.app.setupcheck

import android.hardware.display.DisplayManager
import android.hardware.display.HdrConversionMode
import android.media.AudioFormat
import android.media.AudioManager
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.AudioSinkClaim
import tv.plurx.app.data.AudioSinkEvidence
import tv.plurx.app.data.ClientInfo
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.DisplayCaps
import tv.plurx.app.data.HdrType
import tv.plurx.app.data.VideoEntry
import tv.plurx.app.player.AudioTrackOutput

/** A device that plays every clip, less what a test takes away. */
internal fun setupCaps(
    hdr: Boolean = true,
    dolbyVision: Boolean = true,
    hevc: VideoEntry? = VideoEntry("hevc", listOf("main", "main10"), present = listOf("sdr", "pq"), dv_profiles = listOf(5, 7, 8)),
    sinks: List<AudioSinkClaim> = listOf(sink("flac", 8), sink("eac3", 6)),
) = DeviceCaps(
    v = 2, client = ClientInfo("android", "1", "test"), video = listOfNotNull(hevc), audio = sinks.map { it.codec },
    containers = listOf("mp4"), transports = listOf("progressive"), display = DisplayCaps(hdr, dolbyVision), audio_sinks = sinks,
)

internal fun sink(codec: String, channels: Int, decodes: Int? = null, passthrough: Boolean = false) = AudioSinkClaim(
    codec, channels, passthrough, evidence = AudioSinkEvidence(decode = true, offload = false, passthrough = passthrough, objects = false, decode_max_channels = decodes),
)

class SetupCheckModelTest {
    private fun plays(check: SetupCheck, caps: DeviceCaps) = clipSupport(check, caps) is ClipSupport.Plays

    @Test fun theListIsTheApprovedOne() {
        assertEquals(
            listOf("stereo", "eac3-51", "flac-51", "flac-71", "sdr-levels", "sdr-alignment", "pq-windows", "dv7-layer"),
            SetupCheck.entries.map { it.id },
        )
        assertEquals(4, SetupCheck.entries.count { it.sound })
        SetupCheck.entries.forEach { assertTrue(it.name, listOf(it.cue, it.expected, it.wrong, it.advice).all(String::isNotBlank)) }
        assertTrue(LOW_VOLUME.contains("low volume"))
    }

    @Test fun aCapableDevicePlaysEveryClip() = assertTrue(SetupCheck.entries.all { plays(it, setupCaps()) })

    @Test fun aClipThisDeviceCannotDecodeSaysWhy() {
        assertFalse(plays(SetupCheck.Surround, setupCaps(sinks = listOf(sink("flac", 8)))))
        assertFalse(plays(SetupCheck.Flac71, setupCaps(sinks = listOf(sink("flac", 2, decodes = 6)))))
        assertTrue(plays(SetupCheck.Flac51, setupCaps(sinks = listOf(sink("flac", 2, decodes = 6)))))
        assertFalse(plays(SetupCheck.Levels, setupCaps(hevc = null)))
        assertFalse(plays(SetupCheck.Levels, setupCaps(hevc = VideoEntry("hevc", listOf("main"), present = listOf("sdr")))))
        val noLayer = VideoEntry("hevc", listOf("main10"), present = listOf("sdr"), dv_profiles = listOf(5, 8))
        assertEquals("This device has no decoder that takes Dolby Vision Profile 7.", (clipSupport(SetupCheck.Residual, setupCaps(hevc = noLayer)) as ClipSupport.NotHere).reason)
        assertTrue((clipSupport(SetupCheck.Residual, setupCaps(dolbyVision = false, hevc = noLayer)) as ClipSupport.NotHere).reason.startsWith("This screen does not report"))
    }

    @Test fun whatTheDeviceDoesNotSayIsNotHeldAgainstIt() {
        assertTrue(plays(SetupCheck.Levels, setupCaps(hevc = VideoEntry("hevc", present = listOf("sdr")))))
        assertTrue(plays(SetupCheck.Flac71, setupCaps(sinks = listOf(sink("flac", 2)))))
    }

    @Test fun aClipThatWillBeChangedOnTheWaySaysSo() {
        assertNotNull((clipSupport(SetupCheck.Peak, setupCaps(hdr = false)) as ClipSupport.Plays).note)
        assertNull((clipSupport(SetupCheck.Levels, setupCaps(hdr = false)) as ClipSupport.Plays).note)
        assertTrue((clipSupport(SetupCheck.Flac51, setupCaps(sinks = listOf(sink("flac", 2)))) as ClipSupport.Plays).note!!.contains("2 channels"))
        assertNull((clipSupport(SetupCheck.Stereo, setupCaps(sinks = listOf(sink("flac", 2)))) as ClipSupport.Plays).note)
    }

    @Test fun answersSurviveStorageAndOneIsReplacedAlone() {
        val seen = listOf(SetupObserved("Sound decoder", "c2.test.flac"), SetupObserved("What each speaker played", null, "No app can see this."))
        val first = SetupResults().with(SetupCheck.Stereo, SetupResult(SetupAnswer.Wrong, seen, 5)).with(SetupCheck.Peak, SetupResult(SetupAnswer.NotSure))
        val stored = SetupResults.fromStorage(first.toStorage())
        assertEquals(first, stored)
        val again = stored.with(SetupCheck.Stereo, SetupResult(SetupAnswer.Expected, seen, 9))
        assertEquals(SetupAnswer.Expected, again[SetupCheck.Stereo]!!.answer)
        assertEquals(SetupAnswer.NotSure, again[SetupCheck.Peak]!!.answer)
        assertEquals(SetupResults(), SetupResults.fromStorage(null))
        assertEquals(SetupResults(), SetupResults.fromStorage("{not json"))
    }

    @Test fun onlyAnAnswerCountsInTheSummary() {
        val seen = observations(SetupCheck.Residual, ClipSample(videoDecoder = "c2.test.dv", videoDecoderMime = "video/dolby-vision", firstFrame = true))
        val support = SetupCheck.entries.associateWith { clipSupport(it, setupCaps(sinks = listOf(sink("flac", 8)))) }
        val results = SetupResults().with(SetupCheck.Residual, SetupResult(SetupAnswer.Wrong, seen))
        assertEquals("No check answered yet · 1 not supported here", setupSummary(SetupResults(), support))
        assertEquals("1 of 7 answered: 1 with something wrong · 1 not supported here", setupSummary(results, support))
        assertEquals("Something was wrong", setupStatus(results[SetupCheck.Residual], support[SetupCheck.Residual]))
        assertEquals("Not supported here", setupStatus(null, support[SetupCheck.Surround]))
        assertEquals("Not checked", setupStatus(null, null))
    }

    @Test fun theNextCheckIsOneThatPlaysHere() {
        val support = SetupCheck.entries.associateWith { clipSupport(it, setupCaps(sinks = listOf(sink("flac", 8)))) }
        assertEquals(SetupCheck.Flac51, nextCheck(SetupCheck.Stereo, support))
        assertNull(nextCheck(SetupCheck.Residual, support))
    }

    @Test fun aDolbyVisionDecoderIsNoClaimAboutTheLayer() {
        val seen = observations(SetupCheck.Residual, ClipSample(videoDecoder = "c2.test.dv", videoDecoderMime = "video/dolby-vision", firstFrame = true, hdrTypes = setOf(HdrType.DOLBY_VISION)))
        assertEquals("Dolby Vision", seen.single { it.label == "Decoder opened for" }.value)
        val layer = seen.single { it.label == "Enhancement layer used" }
        assertNull(layer.value)
        assertTrue(layer.note!!.contains("badge does not show it"))
        val base = observations(SetupCheck.Residual, ClipSample(videoDecoderMime = "video/hevc"))
        assertEquals("The base picture only (video/hevc)", base.single { it.label == "Decoder opened for" }.value)
    }

    @Test fun whatWasNotReportedIsSaidToBeSo() {
        SetupCheck.entries.forEach { check ->
            observations(check, ClipSample()).filter { it.value == null }.forEach { assertNotNull("${check.name} ${it.label}", it.note) }
        }
        val sound = observations(SetupCheck.Surround, ClipSample(soundDecoder = "c2.test.eac3", soundTrack = AudioTrackOutput(AudioFormat.ENCODING_E_AC3, 48_000, AudioFormat.CHANNEL_OUT_5POINT1, false)))
        assertTrue(sound.first().value!!.startsWith("None here"))
        assertEquals("AudioTrack E-AC-3 · 48000 Hz", sound[1].value)
        assertNull(sound.last().value)
    }

    @Test fun aClipThatOpenedNothingIsNotAskedAbout() {
        assertTrue(clipPlayed(SetupCheck.Stereo, ClipSample()) is ClipEnd.Failed)
        assertTrue(clipPlayed(SetupCheck.Levels, ClipSample(videoDecoder = "c2.test.hevc")) is ClipEnd.Failed)
        assertTrue(clipPlayed(SetupCheck.Levels, ClipSample(firstFrame = true)) is ClipEnd.Played)
    }

    private fun facts(readings: DeviceReadings, television: Boolean = true) = deviceFacts(readings, television).associateBy { it.label }
    private fun value(value: Int) = SettingReading.Value(value)

    @Test fun settingsThatWereReadAreNamed() {
        val facts = facts(DeviceReadings(
            value(DisplayManager.MATCH_CONTENT_FRAMERATE_NEVER), value(AudioManager.ENCODED_SURROUND_OUTPUT_AUTO),
            value(HdrConversionMode.HDR_CONVERSION_FORCE), hdrOutput = HdrType.HDR10, hdrTypes = setOf(HdrType.HDR10, HdrType.DOLBY_VISION),
            mode = DisplayModeFact(3840, 2160, 60f), rates = listOf(23.976f, 24f, 59.94f, 60f),
        ))
        assertEquals("Never", facts.getValue("Match content frame rate").value)
        assertTrue(facts.getValue("Match content frame rate").change!!.contains("Settings, Display & Sound"))
        assertEquals("Automatic: what the TV or receiver reports", facts.getValue("Surround sound").value)
        assertEquals("Everything becomes HDR10", facts.getValue("HDR conversion").value)
        assertEquals("Dolby Vision, HDR10", facts.getValue("HDR the screen says it takes").value)
        assertEquals("3840 × 2160 at 60 Hz", facts.getValue("Screen mode now").value)
        assertEquals("23.976, 24, 59.94, 60 Hz", facts.getValue("Refresh rates at this size").value)
        assertNull(facts.getValue("Refresh rates at this size").note)
    }

    @Test fun settingsThatWereNotReadAreNotGuessed() {
        val facts = facts(DeviceReadings(SettingReading.TooOld("12"), SettingReading.Unreadable, value(HdrConversionMode.HDR_CONVERSION_UNSUPPORTED), rates = listOf(50f, 60f)))
        assertEquals("Cannot be read before Android 12", facts.getValue("Match content frame rate").value)
        assertEquals(UNREADABLE, facts.getValue("Surround sound").value)
        assertEquals("This device has no such setting", facts.getValue("HDR conversion").value)
        assertNull(facts.getValue("HDR conversion").change)
        assertEquals(UNREADABLE, facts.getValue("Screen mode now").value)
        assertNotNull(facts.getValue("Refresh rates at this size").note)
        // -1 is the platform's own "unknown".
        assertEquals(UNREADABLE, facts(DeviceReadings(value(-1), value(-1), value(99))).getValue("Match content frame rate").value)
        assertTrue(deviceFacts(DeviceReadings(value(0), value(0), value(1)), television = false).all { it.change == null })
    }

    @Test fun filmRates() {
        listOf(23.976f, 24f, 47.952f, 48f, 119.88f, 120f).forEach { assertTrue("$it", fitsFilm(it)) }
        listOf(25f, 30f, 50f, 59.94f, 60f, 90f).forEach { assertFalse("$it", fitsFilm(it)) }
    }

    /** A refused format is left out of the claims, which is not the same as having no decoder. */
    @Test
    fun aFormatTheOutputRefusedCanStillBeChecked() {
        val caps = setupCaps().let { it.copy(audio_sinks = it.audio_sinks.filterNot { sink -> sink.codec == "eac3" }) }
        assertTrue(clipSupport(SetupCheck.Surround, caps) is ClipSupport.NotHere)
        assertNotNull((clipSupport(SetupCheck.Surround, caps, setOf("eac3")) as ClipSupport.Plays).note)
    }
}

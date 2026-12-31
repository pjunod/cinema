package tv.plurx.app.player

import android.media.AudioFormat
import android.view.Display
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The observed output-path readings: present, absent, and following the display. */
class PlaybackInfoOutputTest {
    private val details = PlaybackInfoDetails(kind = SessionKind.DirectPlay, title = "Fixture", phase = InfoPhase.Playing)

    private fun PlaybackInfoDetails.row(id: String) = playbackInfoRows(this).single { it.id == id }.value

    @Test
    fun theDecoderSaysHardwareOrSoftwareOnlyWhenTheNamedComponentAnswered() {
        assertEquals("c2.vendor.hevc · Hardware · hvc1", decoderReading("c2.vendor.hevc", true, "hvc1"))
        assertEquals("c2.android.avc · Software", decoderReading("c2.android.avc", false, null))
        assertEquals("c2.vendor.hevc · hvc1", decoderReading("c2.vendor.hevc", null, "hvc1"))
        assertEquals("hvc1", decoderReading(null, true, "hvc1"))
        assertNull(decoderReading(null, null, null))
    }

    @Test
    fun theDecoderKindLeavesWithItsCodec() {
        val evidence = VideoDecoderEvidence()
        assertNull(evidence.hardwareAccelerated)
        val first = evidence.initialized("hw", "video/hevc", hardwareAccelerated = true)
        assertEquals(true, evidence.hardwareAccelerated)
        evidence.initialized("unknown", "video/hevc")
        assertNull(evidence.hardwareAccelerated)
        evidence.released(first)
        assertNull(evidence.hardwareAccelerated)
    }

    @Test
    fun tunnellingComesFromTheOpenSoundTrack() {
        val outputs = AudioTrackOutputs<String>()
        val track = AudioTrackOutput(AudioFormat.ENCODING_PCM_16BIT, 48_000, AudioFormat.CHANNEL_OUT_STEREO, false, tunneled = true)
        assertNull(outputs.tunneled("player"))
        outputs.initialized("player", track)
        assertEquals(true, outputs.tunneled("player"))
        outputs.initialized("player", track.copy(tunneled = false))
        assertEquals(false, outputs.tunneled("player"))
        outputs.released("player", track.copy(tunneled = false))
        assertNull(outputs.tunneled("player"))

        assertEquals("Yes", details.copy(tunneled = true).row("tunnelling"))
        assertEquals("No", details.copy(tunneled = false).row("tunnelling"))
        assertNull(details.row("tunnelling"))
    }

    @Test
    fun theDisplayOutputFollowsAModeSwitchAndItsReturn() {
        fun shown(hz: Float) = details.copy(displayOutput = displayOutputLabel(3840, 2160, hz)).row("display_output")
        assertEquals("3840×2160 · 60 Hz", shown(60.000004f))
        assertEquals("3840×2160 · 23.976 Hz", shown(23.976025f))
        assertEquals("3840×2160 · 59.94 Hz", shown(59.94006f))
        assertNull(displayOutputLabel(0, 0, 60f))
        assertNull(displayOutputLabel(3840, 2160, 0f))
        assertNull(details.row("display_output"))
    }

    @Test
    fun displayHdrListsOnlyWhatTheDisplayReports() {
        val types = setOf(
            Display.HdrCapabilities.HDR_TYPE_HLG,
            Display.HdrCapabilities.HDR_TYPE_HDR10,
            Display.HdrCapabilities.HDR_TYPE_DOLBY_VISION,
        )
        assertEquals("Dolby Vision · HDR10 · HLG", details.copy(displayHdr = displayHdrLabel(types)).row("display_hdr"))
        assertNull(displayHdrLabel(emptySet()))
        assertNull(details.row("display_hdr"))
    }

    @Test
    fun theOutputReadingsSitInDiagnosticsPlayerAndOnlyWhenObserved() {
        fun player(of: PlaybackInfoDetails) = buildPlaybackInfo(of).pages
            .firstOrNull { it.page == InfoPage.Diagnostics }?.groups?.firstOrNull { it.title == "Player" }
            ?.lines.orEmpty().flatMap { it.fields }
        val ids = listOf("tunnelling", "display_output", "display_hdr")
        val observed = details.copy(tunneled = false, displayOutput = "1920×1080 · 50 Hz", displayHdr = "HDR10")
        assertEquals(ids, player(observed).filter { it in ids })
        assertEquals(emptyList<String>(), player(details).filter { it in ids })
    }

    @Test
    fun theDolbyVisionLevelSitsBesideTheSourceProfileAndIsNeverAChange() {
        fun range(level: Int?, profile: Int? = 7) = pictureComparison(
            details.copy(source = SourcePicture(range = "dolby_vision", dolbyVisionProfile = profile, dolbyVisionLevel = level)),
        )!!.group.lines.filterIsInstance<InfoLine.Pair>().single { it.label == "Range" }.value
        assertEquals("Dolby Vision 7 · level 6", range(6))
        assertEquals("Dolby Vision 7", range(null))
        assertEquals("Dolby Vision", range(6, profile = null))
    }
}

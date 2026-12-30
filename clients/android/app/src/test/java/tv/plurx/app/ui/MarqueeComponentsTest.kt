package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.PlaybackDefaults
import tv.plurx.app.data.PlaybackTrackDefault
import tv.plurx.app.data.SubtitleStream
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.SubtitleChoice
import tv.plurx.app.ui.components.audioStreamLabel
import tv.plurx.app.ui.components.subtitleStreamLabel

class MarqueeComponentsTest {
    private val english = AudioStream(index = 1, codec = "eac3", channels = 6, language = "en")
    private val french = AudioStream(index = 2, codec = "aac", channels = 2, language = "fr")
    private val sdh = SubtitleStream(index = 3, codec = "subrip", language = "en", title = "SDH")
    private val file = MediaFileDto(
        id = 7, filename = "Film.mkv",
        audio_streams = listOf(english, french), subtitle_streams = listOf(sdh),
        playback_defaults = PlaybackDefaults(audio = PlaybackTrackDefault(selected_index = 1), subtitle = PlaybackTrackDefault(selected_index = null)),
    )

    @Test fun selectionLineShowsWhatPlayWouldUseNow() {
        assertEquals(
            "Audio ${audioStreamLabel(english)}   ·   Subtitles Off",
            marqueeSelectionLine(file, PreplayTracks.NONE, null),
        )
        assertEquals(
            "Audio ${audioStreamLabel(french)}   ·   Subtitles ${subtitleStreamLabel(sdh)}   ·   Version 2",
            marqueeSelectionLine(file, PreplayTracks(audio = 2, subtitle = SubtitleChoice(3)), "2"),
        )
        // An explicit Off overrides a server default.
        val subtitled = file.copy(playback_defaults = PlaybackDefaults(subtitle = PlaybackTrackDefault(selected_index = 3)))
        assertEquals("Audio Server default   ·   Subtitles Off", marqueeSelectionLine(subtitled, PreplayTracks(subtitle = SubtitleChoice(null)), null))
        assertEquals("Audio None   ·   Subtitles Off", marqueeSelectionLine(MediaFileDto(id = 1, filename = "x"), PreplayTracks.NONE, null))
    }

    @Test fun playbackMethodMapsTheExistingDeliveryModes() {
        assertEquals(PlaybackMethod.DirectPlay, playbackMethod("direct"))
        assertEquals(PlaybackMethod.DirectStream, playbackMethod("remux"))
        assertEquals(PlaybackMethod.Transcode, playbackMethod("transcode"))
        assertNull(playbackMethod(""))
        assertEquals("Direct Play", playbackMethodLabel(PlaybackMethod.DirectPlay, listOf("ignored")))
        assertEquals("Transcode · audio codec unsupported", playbackMethodLabel(PlaybackMethod.Transcode, listOf(" ", "audio codec unsupported")))
        assertEquals("Transcode", playbackMethodLabel(PlaybackMethod.Transcode, emptyList()))
    }
}

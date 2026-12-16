package tv.plurx.app.player

import androidx.compose.ui.test.assertHasClickAction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme

/** The playback-info panel on a device: Overview, a topic, and back (design §3, §3.1). */
class PlaybackInfoOverlayTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun lightThemeShowsOverviewOpensATopicAndComesBack() {
        val info = buildPlaybackInfo(
            PlaybackInfoDetails(
                kind = SessionKind.Transcode,
                title = "Example feature film",
                phase = InfoPhase.Playing,
                fileId = 42,
                reasons = listOf("Source exceeds the selected output rung"),
                position = "0:31:04 / 2:03:04",
                clientLoadedSeconds = 12.3,
                frames = "2 / 12 342 frames",
                source = SourcePicture(width = 3840, height = 2160, codec = "hevc", range = "hdr10", bitrateBps = 48_000_000),
                sourceAudio = SourceAudioTrack(codec = "truehd", channels = 8, language = "eng"),
                playerSize = "1920×1080",
                renderedRange = "sdr",
                playerAudio = "AAC · Stereo · English",
                subtitles = "English · native",
                stalls = 2,
                encoder = "nvenc",
                sessionStatus = PlaybackSessionStatus(id = "session-42", encoder = "nvenc", recent_speed = 1.25, producer_state = "Producing"),
            ),
        )
        val navigator = PlaybackInfoNavigator()
        var closed = false
        compose.setContent {
            PlurxTheme(ThemeId.Classic, Appearance.Light) {
                // The phone layout on any test device. The qualification's emulator is a
                // television, whose panel has no Back or Close control and is
                // PlaybackInfoTvKeysTest's subject; left to the device, this test ran
                // against that panel instead.
                PlaybackInfoHost(info = info, navigator = navigator, onClose = { closed = true }, surface = InfoSurface.SideSheet)
            }
        }

        compose.onNodeWithText("Example feature film", substring = true).assertIsDisplayed()
        // The method, topic and comparison rows expose a single spoken description.
        compose.onNodeWithContentDescription("Transcode", substring = true).assertIsDisplayed()
        compose.onNodeWithContentDescription("Player picture", substring = true)
            .performScrollTo().assertIsDisplayed().assertHasClickAction().performClick()
        compose.waitForIdle()
        assertEquals(InfoPage.Picture, navigator.page)
        compose.onNodeWithContentDescription("Resolution", substring = true, useUnmergedTree = true)
            .performScrollTo().assertIsDisplayed()
        compose.onNodeWithContentDescription("Back to Overview").performClick()
        compose.waitForIdle()
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals(InfoPage.Picture, navigator.returnTopic)
        compose.onNodeWithContentDescription("Close playback info").performClick()
        assertTrue(closed)
    }
}

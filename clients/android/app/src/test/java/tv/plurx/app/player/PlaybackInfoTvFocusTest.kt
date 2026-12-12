package tv.plurx.app.player

import androidx.activity.ComponentActivity
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * Google TV focus in the playback-info panel (design §3, "Google TV"): the
 * panel opens with its first topic row focused, a topic page opens with its
 * first group focused, and Back to Overview returns focus to the topic left.
 * The panel runs in keyboard input mode, as on a television.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi")
@OptIn(ExperimentalComposeUiApi::class)
class PlaybackInfoTvFocusTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val info = buildPlaybackInfo(
        PlaybackInfoDetails(
            kind = SessionKind.Transcode,
            title = "Fixture",
            phase = InfoPhase.Playing,
            reasons = listOf("This display cannot show HDR10"),
            clientLoadedSeconds = 12.0,
            source = SourcePicture(width = 3840, height = 2160, codec = "hevc", range = "hdr10"),
            sourceAudio = SourceAudioTrack(index = 1, codec = "truehd", channels = 8, language = "eng"),
            playerSize = "1920×1080",
            renderedRange = "sdr",
            playerAudio = "AAC · Stereo · English",
            subtitles = "Off",
            stalls = 0,
            build = "0.3.0 (65)",
        ),
    )

    /**
     * Two passes: a topic page's groups are composed during layout, and the
     * entry group asks for focus on the frame after, as on a device.
     */
    private fun settle() {
        repeat(2) {
            compose.mainClock.advanceTimeBy(200)
            compose.waitForIdle()
        }
    }

    @Test
    fun opensOnTheFirstTopicAndComesBackToTheTopicLeft() {
        val navigator = PlaybackInfoNavigator()
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                PlaybackInfoHost(info, navigator, onClose = {}, surface = InfoSurface.Television, stripPinned = false, onToggleStrip = {}, onPin = {})
            }
        }
        settle()
        // Opening: the first topic row holds focus.
        compose.onNode(hasContentDescription("Player picture", substring = true)).assertIsFocused()

        // A topic page: focus moves into the page, onto its first group.
        compose.runOnIdle { navigator.open(InfoPage.Audio) }
        settle()
        val focusedOnPage = compose.onAllNodes(isFocused()).fetchSemanticsNodes()
        assertEquals("one focused element on the page", 1, focusedOnPage.size)
        assertFalse(
            "focus left the Overview rows",
            compose.onAllNodes(isFocused() and hasContentDescription("Player picture", substring = true)).fetchSemanticsNodes().isNotEmpty(),
        )

        // Back to Overview: focus returns to the topic that was open.
        compose.runOnIdle { navigator.backToOverview() }
        settle()
        compose.onNode(hasContentDescription("Audio,", substring = true)).assertIsFocused()
    }

    @Test
    fun aTopicPageOpenedDirectlyFocusesItsFirstGroup() {
        val navigator = PlaybackInfoNavigator(InfoPage.Audio)
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                PlaybackInfoHost(info, navigator, onClose = {}, surface = InfoSurface.Television, stripPinned = false, onToggleStrip = {}, onPin = {})
            }
        }
        settle()
        assertEquals(1, compose.onAllNodes(isFocused()).fetchSemanticsNodes().size)
    }
}

package tv.plurx.app.player

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.isRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performKeyInput
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.ui.EncoreTvRig

/** "What was that?" on a television: its button, and a held OK through the shipped key adapter. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class SubtitleReplayControlsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val done = mutableListOf<String>()
    private var controls by mutableStateOf(true)
    private var hint by mutableStateOf(false)

    /** The controls under the adapter, hidden by a replay as the player hides them. */
    private fun player(encore: Boolean, takesReplay: Boolean = true) = rig.host(encore = encore) {
        val surface = remember { FocusRequester() }
        LaunchedEffect(controls) { if (!controls) surface.requestFocus() }
        fun replay(): Boolean {
            done += "replay"
            if (takesReplay) controls = false
            return takesReplay
        }
        Box(
            Modifier.fillMaxSize().focusRequester(surface).focusable().playerInputAdapter(
                state = { if (controls) PlayerInputState.Transport else PlayerInputState.Hidden },
            ) { outcome, _, _ ->
                when (outcome) {
                    PlayerInputOutcome.Replay -> replay()
                    PlayerInputOutcome.Reveal -> { done += "reveal"; controls = true; true }
                    else -> false
                }
            },
        ) {
            if (controls) Controls(
                title = "The Crossing", positionMs = 1_680_000, durationMs = 3_120_000, isPlaying = true,
                requestInitialFocus = true, replayHint = hint, replaySpan = 1_650_000L..1_680_000L, onReplay = { replay() },
                onClose = {}, onPlayPause = { done += "pause" }, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {},
                onSeekForward30 = {}, onScrub = {}, onScrubEnd = {}, onTracks = {}, onSettings = {}, onInfo = {}, onPip = null,
            )
        }
    }

    private fun hold(ms: Long) {
        compose.onNode(isRoot()).performKeyInput {
            keyDown(Key.DirectionCenter)
            advanceEventTime(ms)
            keyUp(Key.DirectionCenter)
        }
        rig.settle()
    }

    private fun walk(encore: Boolean) {
        player(encore)
        assertEquals("Pause", rig.focused)
        rig.press(Key.DirectionLeft, 3)
        assertEquals(SUBTITLE_REPLAY_BUTTON_LABEL, rig.focused)
        rig.press(Key.DirectionLeft)
        assertEquals("Left leaves the end of the row", SUBTITLE_REPLAY_BUTTON_LABEL, rig.focused)
        rig.press(Key.DirectionUp)
        assertEquals("Playback position", rig.focused)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionLeft, 3)
        rig.press(Key.DirectionCenter)
        assertEquals(listOf("replay"), done)
    }

    @Test fun `the button ends the row on Encore`() = walk(encore = true)
    @Test fun `the button ends the row on the other layouts`() = walk(encore = false)

    private fun holding(encore: Boolean) {
        player(encore)
        hold(1_500)
        assertEquals("a hold also clicked the button under it", listOf("replay"), done)
        assertFalse(controls)
        // Hidden: a hold again, then a tap.
        hold(1_500)
        assertEquals(listOf("replay", "replay"), done)
        hold(100)
        assertEquals(listOf("replay", "replay", "reveal"), done)
        // The button the first hold began on is not left pressed.
        assertEquals("Pause", rig.focused)
        hold(100)
        assertEquals(listOf("replay", "replay", "reveal", "pause"), done)
    }

    @Test fun `a held OK replays once and clicks nothing on Encore`() = holding(encore = true)
    @Test fun `a held OK replays once and clicks nothing on the other layouts`() = holding(encore = false)

    @Test fun `a 600 ms press clicks the button and replays nothing`() {
        player(encore = true)
        hold(600)
        assertEquals(listOf("pause"), done)
        assertTrue(controls)
    }

    @Test fun `a player without a replay lets a long press click`() {
        player(encore = true, takesReplay = false)
        hold(1_500)
        assertEquals(listOf("replay", "pause"), done)
    }

    @Test fun `the hint sits above the timeline and takes no focus`() {
        player(encore = true)
        assertFalse(rig.shows(SUBTITLE_REPLAY_HINT))
        hint = true
        rig.settle()
        val words = compose.onNodeWithTag("player-replay-hint").fetchSemanticsNode().boundsInRoot
        val button = compose.onNodeWithTag("player-replay").fetchSemanticsNode().boundsInRoot
        assertTrue(words.height > 0f && words.bottom < button.top)
        rig.press(Key.DirectionUp, 2)
        assertEquals("Playback position", rig.focused)
    }
}

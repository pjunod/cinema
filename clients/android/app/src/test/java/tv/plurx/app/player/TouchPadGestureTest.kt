package tv.plurx.app.player

import android.view.KeyEvent as NativeKeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performKeyPress
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.requestFocus
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme

/** The real pad: what a swipe, a tap, a cancelled gesture and TalkBack do. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w408dp-h997dp-port-xxhdpi")
class TouchPadGestureTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val previews = mutableListOf<Long>()
    private var commits = 0
    private var cancels = 0
    private var toggles = 0
    private var back = 0
    private var forward = 0

    private fun show() = compose.setContent {
        PlurxTheme(ThemeId.Marquee, Appearance.Dark) {
            TouchPad(
                positionMs = 600_000, durationMs = 3_600_000, pendingMs = null, isPlaying = true,
                onScrub = { previews += it }, onScrubEnd = { commits += 1 }, onScrubCancel = { cancels += 1 },
                onPlayPause = { toggles += 1 }, onSeekBack = { back += 1 }, onSeekForward = { forward += 1 },
                brightness = WindowBrightness(null), focusModifier = Modifier, modifier = Modifier.fillMaxSize(),
            )
        }
    }

    private fun pad() = compose.onNodeWithContentDescription("Touchpad")

    @Test
    fun aSwipeAcrossHalfThePadPreviewsTwoAndAHalfMinutesOnAndSeeksOnceOnLift() {
        show()
        pad().performTouchInput {
            // The pad node is the middle; the gesture belongs to the whole pad, 144 dp wider.
            val whole = width + (144 * density)
            down(center)
            moveBy(Offset(whole / 4f, 0f))
            moveBy(Offset(whole / 4f, 0f))
            up()
        }
        compose.waitForIdle()
        assertTrue(previews.isNotEmpty())
        assertEquals(750_000.0, previews.last().toDouble(), 2_000.0)
        assertEquals(1, commits)
        assertEquals(0, cancels)
        assertEquals("a swipe is not a tap", 0, toggles)
    }

    @Test
    fun aTapPlaysOrPauses() {
        show()
        pad().performTouchInput { click(center) }
        compose.waitForIdle()
        assertEquals(1, toggles)
        assertTrue(previews.isEmpty())
    }

    @Test
    fun aCancelledSwipeSeeksNowhere() {
        show()
        pad().performTouchInput {
            down(center)
            moveBy(Offset(width / 3f, 0f))
            cancel()
        }
        compose.waitForIdle()
        assertTrue(previews.isNotEmpty())
        assertEquals("no seek", 0, commits)
        assertEquals(1, cancels)
    }

    @Test
    fun aSecondFingerCancelsTheSwipe() {
        show()
        pad().performTouchInput {
            down(0, center)
            moveBy(0, Offset(width / 3f, 0f))
            down(1, centerLeft)
            up(1)
            up(0)
        }
        compose.waitForIdle()
        assertEquals(0, commits)
        assertEquals(1, cancels)
    }

    @Test
    fun talkBackReachesEverythingAGestureDoes() {
        show()
        val node = pad().fetchSemanticsNode()
        assertNotNull(node.config.getOrNull(SemanticsActions.OnClick))
        pad().performSemanticsAction(SemanticsActions.OnClick)
        val actions = node.config[SemanticsActions.CustomActions]
        assertEquals(listOf("Back 10 seconds", "Forward 10 seconds"), actions.map { it.label })
        actions.forEach { it.action() }
        assertEquals(1, toggles)
        assertEquals(1, back)
        assertEquals(1, forward)
        // Both strips are adjustable sliders.
        val sliders = compose.onAllNodes(SemanticsMatcher("slider") { it.config.getOrNull(SemanticsProperties.ProgressBarRangeInfo) != null })
            .fetchSemanticsNodes()
        assertEquals(2, sliders.size)
        sliders.forEach { assertNotNull(it.config.getOrNull(SemanticsActions.SetProgress)) }
    }

    @Test
    fun selectOnTheFocusedPadPlaysOrPausesOncePerPress() {
        show()
        pad().requestFocus()
        val keys = listOf(NativeKeyEvent.KEYCODE_ENTER, NativeKeyEvent.KEYCODE_NUMPAD_ENTER, NativeKeyEvent.KEYCODE_DPAD_CENTER)
        keys.forEachIndexed { index, code ->
            pad().performKeyPress(KeyEvent(NativeKeyEvent(NativeKeyEvent.ACTION_DOWN, code)))
            assertEquals("not on the press", index, toggles)
            pad().performKeyPress(KeyEvent(NativeKeyEvent(NativeKeyEvent.ACTION_UP, code)))
            assertEquals(index + 1, toggles)
        }
    }
}

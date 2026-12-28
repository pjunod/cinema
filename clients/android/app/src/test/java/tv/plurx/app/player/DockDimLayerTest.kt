package tv.plurx.app.player

import android.view.KeyEvent as NativeKeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performKeyPress
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The dark dock's wait and its waking touch, on the real layer. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class DockDimLayerTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private var taps = 0
    private var armed by mutableStateOf(true)
    private lateinit var dimmer: DockDimmer

    private fun show() {
        compose.setContent {
            dimmer = remember { DockDimmer() }
            Box(Modifier.fillMaxSize().dockDimInput(dimmer)) {
                // Stands for every control in the dock: a touch that reaches it acts.
                Box(Modifier.fillMaxSize().testTag("control").clickable { taps += 1 })
                DockDimLayer(dimmer, armed, Unit, PlayerStage.Tabletop(426.dp, 426.dp), "Low Water", 60_000, 3_600_000, touchpad = false)
            }
        }
    }

    private fun idle(ms: Long) = repeat((ms / 250).toInt()) { compose.mainClock.advanceTimeBy(250) }

    @Test
    fun itGoesDarkAfterTheWaitAndTheFirstTouchOnlyWakesIt() {
        show()
        idle(DockDimAfterMs - 1_000)
        assertFalse("not before the wait", dimmer.dimmed)
        idle(2_000)
        assertTrue(dimmer.dimmed)
        compose.onNodeWithTag("control").performTouchInput { click(center) }
        compose.waitForIdle()
        assertFalse("the touch brought the controls back", dimmer.dimmed)
        assertEquals("and did nothing else", 0, taps)
        // Lit, the next touch acts.
        compose.onNodeWithTag("control").performTouchInput { click(center) }
        compose.waitForIdle()
        assertEquals(1, taps)
    }

    @Test
    fun aTouchWhileLitRestartsTheWait() {
        show()
        idle(DockDimAfterMs - 1_000)
        compose.onNodeWithTag("control").performTouchInput { click(center) }
        idle(DockDimAfterMs - 1_000)
        assertFalse(dimmer.dimmed)
        idle(2_000)
        assertTrue(dimmer.dimmed)
    }

    @Test
    fun disarmingLightsTheDock() {
        show()
        idle(DockDimAfterMs + 1_000)
        assertTrue("dark", dimmer.dimmed)
        armed = false
        compose.waitForIdle()
        idle(500)
        assertFalse("lit again", dimmer.dimmed)
    }

    @Test
    fun theFirstKeyOnlyWakesItAndTheNextOneActs() {
        show()
        val control = compose.onNodeWithTag("control")
        control.requestFocus()
        fun press(code: Int) = listOf(NativeKeyEvent.ACTION_DOWN, NativeKeyEvent.ACTION_UP).forEach {
            control.performKeyPress(KeyEvent(NativeKeyEvent(it, code)))
        }
        idle(DockDimAfterMs + 1_000)
        assertTrue(dimmer.dimmed)
        press(NativeKeyEvent.KEYCODE_VOLUME_UP)
        assertTrue("volume leaves it dark", dimmer.dimmed)
        press(NativeKeyEvent.KEYCODE_ENTER)
        assertFalse(dimmer.dimmed)
        assertEquals("the waking key is spent, release included", 0, taps)
        press(NativeKeyEvent.KEYCODE_ENTER)
        assertEquals(1, taps)
    }
}

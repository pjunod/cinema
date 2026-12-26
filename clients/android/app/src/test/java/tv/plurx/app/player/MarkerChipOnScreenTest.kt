package tv.plurx.app.player

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The skip chip shows with the controls and lingers after they hide; every
 * other reason it was off screen still holds during the linger.
 */
class MarkerChipOnScreenTest {
    private fun onScreen(
        controlsVisible: Boolean = false,
        lingering: Boolean = true,
        panel: PlayerPanel? = null,
        isInPip: Boolean = false,
        faulted: Boolean = false,
        offered: Boolean = true,
        scrubbing: Boolean = false,
    ) = markerChipOnScreen(isInPip, controlsVisible, lingering, panel, faulted, offered, scrubbing)

    @Test
    fun openControlsAndTheLingerAfterThemShowTheChip() {
        assertTrue(onScreen(controlsVisible = true, lingering = false))
        assertTrue(onScreen(controlsVisible = false, lingering = true))
        assertFalse(onScreen(controlsVisible = false, lingering = false))
    }

    @Test
    fun panelsPictureInPictureFaultsScrubbingAndAutoSkipHideIt() {
        for (controls in listOf(true, false)) {
            for (panel in PlayerPanel.entries) assertFalse("$panel must hide the chip", onScreen(controls, panel = panel))
            assertFalse(onScreen(controls, isInPip = true))
            assertFalse(onScreen(controls, faulted = true))
            assertFalse(onScreen(controls, scrubbing = true))
            // Auto-skip applies, or no marker: nothing is offered by hand.
            assertFalse(onScreen(controls, offered = false))
        }
    }
}

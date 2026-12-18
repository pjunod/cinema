package tv.plurx.app.player

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DockDimmingTest {
    private fun armed(
        tabletop: Boolean = true,
        playing: Boolean = true,
        waiting: Boolean = false,
        failed: Boolean = false,
        panelOpen: Boolean = false,
        scrubbing: Boolean = false,
        skipOffered: Boolean = false,
        touchExploration: Boolean = false,
    ) = dockDimArmed(tabletop, playing, waiting, failed, panelOpen, scrubbing, skipOffered, touchExploration)

    @Test
    fun aPlayingFilmOnATableGoesDark() {
        assertTrue(armed())
    }

    @Test
    fun anythingTheViewerMightNeedKeepsTheDockLit() {
        assertFalse("only on a table", armed(tabletop = false))
        assertFalse("paused", armed(playing = false))
        assertFalse("buffering or waiting", armed(waiting = true))
        assertFalse("failed", armed(failed = true))
        assertFalse("a panel or menu is open", armed(panelOpen = true))
        assertFalse("a scrub is pending", armed(scrubbing = true))
        assertFalse("a skip is offered", armed(skipOffered = true))
        assertFalse("TalkBack owns the first touch", armed(touchExploration = true))
    }

    @Test
    fun backAndVolumeKeepTheirMeaningInTheDark() {
        assertTrue(dimPassesKey(KeyEvent.KEYCODE_BACK))
        assertTrue(dimPassesKey(KeyEvent.KEYCODE_VOLUME_UP))
        assertTrue(dimPassesKey(KeyEvent.KEYCODE_VOLUME_DOWN))
        assertFalse(dimPassesKey(KeyEvent.KEYCODE_DPAD_CENTER))
        assertFalse(dimPassesKey(KeyEvent.KEYCODE_SPACE))
        assertFalse(dimPassesKey(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE))
    }

    @Test
    fun aWakeLightsTheDockAndRestartsTheWait() {
        val dimmer = DockDimmer()
        dimmer.dim()
        val before = dimmer.activity
        dimmer.wake()
        assertFalse(dimmer.dimmed)
        assertEquals(before + 1, dimmer.activity)
    }
}

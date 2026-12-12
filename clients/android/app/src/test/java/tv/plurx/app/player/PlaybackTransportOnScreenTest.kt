package tv.plurx.app.player

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The transport block is composed only while no panel is open. Playback info
 * replaces it like any other panel; the pinned stats strip is not a panel and
 * leaves it alone (docs/clients/PLAYBACK-INFO-DESIGN.md §3).
 */
class PlaybackTransportOnScreenTest {
    private fun onScreen(
        panel: PlayerPanel? = null,
        isInPip: Boolean = false,
        controlsVisible: Boolean = true,
        faulted: Boolean = false,
    ) = playbackTransportOnScreen(isInPip, controlsVisible, panel, faulted)

    @Test
    fun anOpenPanelReplacesTheTransport() {
        for (panel in PlayerPanel.entries) assertFalse("$panel must hide the transport", onScreen(panel = panel))
    }

    @Test
    fun hiddenControlsPictureInPictureAndFaultsHideTheTransport() {
        assertFalse(onScreen(controlsVisible = false))
        assertFalse(onScreen(isInPip = true))
        assertFalse(onScreen(faulted = true))
        assertTrue(onScreen())
    }
}

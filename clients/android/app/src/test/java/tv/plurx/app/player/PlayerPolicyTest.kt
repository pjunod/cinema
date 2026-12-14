package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Test

class PlayerPolicyTest {
    @Test
    fun backClosesPlayerUiBeforeLeavingPlayback() {
        assertEquals(PlayerInputOutcome.CloseMenu, PlayerInputPolicy.backAction(PlayerInputState.Menu))
        assertEquals(PlayerInputOutcome.CloseInfo, PlayerInputPolicy.backAction(PlayerInputState.Info))
        assertEquals(PlayerInputOutcome.Cancel, PlayerInputPolicy.backAction(PlayerInputState.Scrub))
        assertEquals(PlayerInputOutcome.Hide, PlayerInputPolicy.backAction(PlayerInputState.Transport))
        assertEquals(PlayerInputOutcome.Exit, PlayerInputPolicy.backAction(PlayerInputState.Hidden))
    }
}

package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** A press of Select as a tap or a hold (PLAYER-INPUT-CONTRACT.md §4), without a view. */
class SelectPressTest {
    private var state = PlayerInputState.Hidden
    private var surface = PlayerInputSurface.TenFoot
    private var takesReplay = true
    private val delivered = mutableListOf<PlayerInputOutcome>()
    private val press = SelectPress()

    private fun event(phase: SelectPhase, atMs: Long, downTimeMs: Long = 1_000): Boolean = press.handle(
        phase, downTimeMs, 1_000 + atMs,
        select = PlayerInputPolicy.route(surface, state, PlayerContractInput.Select),
        hold = PlayerInputPolicy.route(surface, state, PlayerContractInput.SelectHold),
    ) { input ->
        val outcome = PlayerInputPolicy.route(surface, state, input)
        delivered += outcome
        when (outcome) {
            PlayerInputOutcome.Activate, PlayerInputOutcome.Ignore -> false
            PlayerInputOutcome.Replay -> takesReplay
            else -> true
        }
    }

    /** Down, the repeats Android sends from 500 ms on, and up; whether each was consumed. */
    private fun holdFor(ms: Long): List<Boolean> = buildList {
        add(event(SelectPhase.Down, 0))
        for (at in 500L until ms step 50) add(event(SelectPhase.Repeat, at))
        add(event(SelectPhase.Up, ms))
    }

    @Test fun `where the reducer answers, a tap comes on the release`() {
        for ((where, outcome) in listOf(
            PlayerInputState.Hidden to PlayerInputOutcome.Reveal,
            PlayerInputState.Timeline to PlayerInputOutcome.TogglePlay,
            PlayerInputState.Scrub to PlayerInputOutcome.Commit,
        )) {
            state = where
            delivered.clear()
            assertTrue(event(SelectPhase.Down, 0))
            assertEquals("$where acted on the down", emptyList<PlayerInputOutcome>(), delivered)
            assertTrue(event(SelectPhase.Up, HOLD_MS - 1))
            assertEquals(listOf(outcome), delivered)
        }
    }

    @Test fun `a hold replays once and never also taps`() {
        for (where in listOf(PlayerInputState.Hidden, PlayerInputState.Timeline)) {
            state = where
            delivered.clear()
            assertTrue(holdFor(1_500).all { it })
            assertEquals("$where", listOf(PlayerInputOutcome.Replay), delivered)
        }
    }

    @Test fun `a slow press over a scrub commits once, on the release`() {
        state = PlayerInputState.Scrub
        event(SelectPhase.Down, 0)
        for (at in 500L..1_450L step 50) assertTrue(event(SelectPhase.Repeat, at))
        assertEquals("committed before the release", emptyList<PlayerInputOutcome>(), delivered)
        assertTrue(event(SelectPhase.Up, 1_500))
        assertEquals(listOf(PlayerInputOutcome.Commit), delivered)
        assertFalse(event(SelectPhase.Up, 1_550))
        assertEquals(1, delivered.size)
    }

    @Test fun `on a touch surface a slow press over a scrub commits as well`() {
        surface = PlayerInputSurface.Touch
        state = PlayerInputState.Scrub
        val quick = holdFor(100)
        val tapped = delivered.toList()
        delivered.clear()
        assertEquals(quick.last(), holdFor(1_500).last())
        assertEquals(tapped.last(), delivered.last())
        assertEquals(1, delivered.count { it == PlayerInputOutcome.Commit })
    }

    @Test fun `a control's own press goes to it and a hold keeps the rest from it`() {
        state = PlayerInputState.Transport
        assertEquals(listOf(false, false), holdFor(200))
        assertEquals(listOf(PlayerInputOutcome.Activate), delivered)
        delivered.clear()
        assertFalse(event(SelectPhase.Down, 0))
        assertFalse(event(SelectPhase.Repeat, HOLD_MS - 1))
        assertTrue(event(SelectPhase.Repeat, HOLD_MS))
        // The replay hides the controls.
        state = PlayerInputState.Hidden
        assertTrue(event(SelectPhase.Repeat, HOLD_MS + 50))
        assertTrue(event(SelectPhase.Up, HOLD_MS + 100))
        assertEquals(listOf(PlayerInputOutcome.Activate, PlayerInputOutcome.Activate, PlayerInputOutcome.Replay), delivered)
    }

    @Test fun `a 600 ms press is an ordinary press`() {
        state = PlayerInputState.Transport
        assertFalse("kept from the focused control", holdFor(600).any { it })
        assertEquals(setOf(PlayerInputOutcome.Activate), delivered.toSet())
        delivered.clear()
        state = PlayerInputState.Hidden
        assertTrue(holdFor(600).all { it })
        assertEquals(listOf(PlayerInputOutcome.Reveal), delivered)
    }

    @Test fun `in a menu, the information and a failure a hold is an ordinary press`() {
        for (where in listOf(PlayerInputState.Menu, PlayerInputState.Info, PlayerInputState.Failed)) {
            state = where
            delivered.clear()
            assertFalse("$where", holdFor(1_500).any { it })
            assertEquals(setOf(PlayerInputOutcome.Activate), delivered.toSet())
        }
    }

    @Test fun `a replay the player does not take leaves the press a tap`() {
        takesReplay = false
        assertTrue(holdFor(1_500).all { it })
        assertEquals(listOf(PlayerInputOutcome.Replay, PlayerInputOutcome.Reveal), delivered)
        delivered.clear()
        state = PlayerInputState.Transport
        assertFalse("the button was kept from its own release", holdFor(1_500).any { it })
        assertEquals(1, delivered.count { it == PlayerInputOutcome.Replay })
    }

    @Test fun `a long press without repeats is still a hold`() {
        event(SelectPhase.Down, 0)
        assertTrue(event(SelectPhase.Up, 1_200))
        assertEquals(listOf(PlayerInputOutcome.Replay), delivered)
    }

    @Test fun `a press that began in a menu does not become a replay when the menu goes`() {
        state = PlayerInputState.Menu
        event(SelectPhase.Down, 0)
        state = PlayerInputState.Hidden
        event(SelectPhase.Repeat, 1_200)
        event(SelectPhase.Up, 1_300)
        assertEquals(listOf(PlayerInputOutcome.Activate), delivered)
    }

    @Test fun `a tap is not delivered to a control that took over the press`() {
        event(SelectPhase.Down, 0)
        state = PlayerInputState.Failed
        assertTrue(event(SelectPhase.Up, 100))
        assertEquals(emptyList<PlayerInputOutcome>(), delivered)
    }

    @Test fun `a lost release leaves nothing behind`() {
        event(SelectPhase.Down, 0)
        // Another press, from its down.
        assertTrue(event(SelectPhase.Down, 5_000, downTimeMs = 6_000))
        assertTrue(event(SelectPhase.Up, 5_100, downTimeMs = 6_000))
        assertEquals(listOf(PlayerInputOutcome.Reveal), delivered)
        delivered.clear()
        // Another press of which only the rest is seen: no hold, no tap.
        event(SelectPhase.Down, 0)
        event(SelectPhase.Repeat, 9_000, downTimeMs = 9_500)
        event(SelectPhase.Repeat, 9_600, downTimeMs = 9_500)
        event(SelectPhase.Up, 9_700, downTimeMs = 9_500)
        assertEquals(emptyList<PlayerInputOutcome>(), delivered)
        event(SelectPhase.Down, 0)
        assertFalse(event(SelectPhase.Up, 9_000, downTimeMs = 9_900))
        assertFalse(event(SelectPhase.Up, 9_100, downTimeMs = 9_900))
        assertEquals(emptyList<PlayerInputOutcome>(), delivered)
    }

    @Test fun `a press the system takes back is no tap`() {
        event(SelectPhase.Down, 0)
        assertTrue(event(SelectPhase.Canceled, 100))
        assertFalse(event(SelectPhase.Up, 100))
        assertEquals(emptyList<PlayerInputOutcome>(), delivered)
    }

    @Test fun `an injected release with a down time of its own is still a tap`() {
        event(SelectPhase.Down, 0)
        assertTrue(event(SelectPhase.Up, 3, downTimeMs = 1_003))
        assertEquals(listOf(PlayerInputOutcome.Reveal), delivered)
    }

    @Test fun `on a touch surface a keyboard's Select is as it was`() {
        surface = PlayerInputSurface.Touch
        for (where in listOf(PlayerInputState.Hidden, PlayerInputState.Transport, PlayerInputState.Timeline)) {
            state = where
            assertFalse("$where", holdFor(1_500).any { it })
        }
        assertFalse(PlayerInputOutcome.Replay in delivered)
    }
}

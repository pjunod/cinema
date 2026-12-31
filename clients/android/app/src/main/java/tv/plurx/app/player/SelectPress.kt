package tv.plurx.app.player

/** A Select key event, as [SelectPress] sees it. [Canceled] is the system taking a press back. */
internal enum class SelectPhase { Down, Repeat, Up, Canceled }

/**
 * One press of Select, from its DOWN to its UP: a tap (`select`) or a hold
 * (`select_hold`). PLAYER-INPUT-CONTRACT.md §4.
 *
 * There is no timer. Android repeats a held key, so the first event at or past
 * the threshold is where a hold is noticed.
 *
 * Who answers the press is settled at its DOWN. Where the reducer does (hidden,
 * timeline, scrub), nothing happens until the press is known to be a tap or a
 * hold, so a hold never also taps. Where the focused control does, the events
 * go to it as they come, and only a hold the player took keeps the rest of the
 * press, its UP included, away from it.
 */
internal class SelectPress(private val holdMs: Long = HOLD_MS) {
    private class Press(
        val downTimeMs: Long,
        val startedAtMs: Long,
        /** The reducer answers this press; false when the focused control does. */
        val reducer: Boolean,
        /** What holding meant where the press began. */
        val hold: PlayerInputOutcome,
    ) {
        /** Past the threshold with nothing left to decide. */
        var holdSettled = false
        /** Used up: whatever is left of the press reaches nobody. */
        var spent = false
    }

    private var press: Press? = null

    /**
     * Answers whether the event is consumed.
     *
     * [select] and [hold] are the reducer's answers in the state as it is now.
     * [deliver] applies an input and says whether the player took it.
     */
    fun handle(
        phase: SelectPhase,
        downTimeMs: Long,
        eventTimeMs: Long,
        select: PlayerInputOutcome,
        hold: PlayerInputOutcome,
        deliver: (PlayerContractInput) -> Boolean,
    ): Boolean {
        val reducerNow = select != PlayerInputOutcome.Activate && select != PlayerInputOutcome.Ignore
        val current = when (phase) {
            // A DOWN is always a new press, so one whose UP was lost ends here.
            SelectPhase.Down -> Press(downTimeMs, eventTimeMs, reducerNow, hold)
            // A repeat of a press that began somewhere else (another window). It
            // can be neither a tap nor a hold here.
            SelectPhase.Repeat -> press?.takeIf { it.downTimeMs == downTimeMs }
                ?: Press(downTimeMs, eventTimeMs, reducerNow, hold).apply { holdSettled = true; spent = reducerNow }
            SelectPhase.Up, SelectPhase.Canceled -> press ?: return false
        }
        val held = eventTimeMs - current.startedAtMs >= holdMs
        val released = phase == SelectPhase.Up || phase == SelectPhase.Canceled
        press = current.takeUnless { released }
        if (phase == SelectPhase.Canceled) return current.reducer || current.spent
        // Some injectors stamp an UP with its own time, so a short press is
        // believed whatever its down time. A long one is a press whose UP was
        // lost, ended by the UP of another whose DOWN was never seen.
        if (phase == SelectPhase.Up && held && current.downTimeMs != downTimeMs) return false

        if (held && !current.spent && !current.holdSettled) {
            current.holdSettled = true
            if (current.hold == PlayerInputOutcome.Replay && hold == PlayerInputOutcome.Replay) {
                // A replay the player did not take leaves the press a tap.
                current.spent = deliver(PlayerContractInput.SelectHold)
            } else if (current.reducer) {
                // `select_hold` is not `select`, and here it does nothing.
                current.spent = true
            }
        }
        if (current.spent) return true
        if (current.reducer) {
            if (released && reducerNow) deliver(PlayerContractInput.Select)
            return true
        }
        // The focused control's press: it acts on the release by itself.
        return !released && !reducerNow && deliver(PlayerContractInput.Select)
    }
}

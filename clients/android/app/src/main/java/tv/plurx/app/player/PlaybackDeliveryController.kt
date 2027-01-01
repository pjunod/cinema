package tv.plurx.app.player

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/**
 * Delivery-independent part of Controller. One sampler per presentation, even
 * across a source change. The source supplies its film clock and owns the
 * protocol used to replace a failed attachment.
 */
internal class PlaybackDeliveryController(private val now: () -> Long = ::monotonicNowMs) {
    val budget = StallReopenBudget()
    val tracker = OpenPlaybackStallTracker()
    val guard = ControllerStallGuard(budget, tracker)

    fun run(scope: CoroutineScope, established: () -> Boolean, sample: suspend () -> Unit): Job =
        scope.launch {
            while (isActive) {
                sample()
                delay(tracker.nextSampleDelayMs(now(), established()))
            }
        }

    fun stalled(
        playbackRequested: Boolean,
        playbackEnded: Boolean,
        establishedPlayback: Boolean,
        positionMs: Long,
        observedAtMs: Long,
    ) = tracker.sample(playbackRequested, playbackEnded, establishedPlayback, positionMs, observedAtMs)

    /** The same-rung limit applies to an exhausted media load as to a frozen clock. */
    fun admitReopen(onExhausted: () -> Unit): Boolean {
        if (budget.canReopen()) return true
        onExhausted()
        return false
    }
}

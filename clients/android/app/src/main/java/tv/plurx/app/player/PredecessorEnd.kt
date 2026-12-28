package tv.plurx.app.player

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * How long a replaced session's End may wait for its commit to be accepted.
 * Three whole exchanges, so one lost answer and its replay still fit.
 */
internal const val PREDECESSOR_END_HOLD_BOUND_MS = 3 * PlaybackControl.EXCHANGE_DEADLINE_MS

/**
 * The End of a session a prepared successor has replaced on screen.
 *
 * The server retires a successor whose predecessor ends before the commit is
 * accepted: nothing can commit it any more. The picture moves first and the
 * commit is only queued then, so an End sent in the same pass races it, and an
 * End that wins takes the stream the viewer is watching. While the commit is
 * outstanding the End is therefore held for whoever settles that exchange, and
 * for a bounded time in case nobody does.
 *
 * Main thread only, like the controller that owns it.
 */
internal class PredecessorEnd(
    private val scope: CoroutineScope,
    private val boundMs: Long = PREDECESSOR_END_HOLD_BOUND_MS,
    /** Nobody settled the commit in time; the End about to go can cost the successor. */
    private val expired: () -> Unit = {},
) {
    private var held: (() -> Unit)? = null
    private var bound: Job? = null

    /** The predecessor left the screen: [end] it now, or once its commit is settled. */
    fun retire(commitOutstanding: Boolean, end: () -> Unit) {
        // An earlier predecessor is two pictures back; its End is never dropped.
        release()
        if (!commitOutstanding) {
            end()
            return
        }
        held = end
        bound = scope.launch {
            delay(boundMs)
            expired()
            release()
        }
    }

    /** Hand the held End to a final exchange that will run it when it is over. */
    fun take(): () -> Unit {
        bound?.cancel()
        bound = null
        val end = held ?: return {}
        held = null
        return end
    }

    /** Nothing will settle the commit any more, or it is settled: End now. */
    fun release() = take()()
}

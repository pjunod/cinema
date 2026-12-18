package tv.plurx.app.player

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * What one playback carries from player to player: the sleep timer, whether
 * the picture is off for listening, and whether the bedside view is up.
 *
 * Held by each player screen for as long as it is composed, loading and
 * replanning included ([HoldPlaybackCarry]). A screen the last one handed on
 * to (the next episode or part) continues it, whichever of the two arrives or
 * leaves first; any other screen starts afresh, and when the last screen
 * leaves, playback is over and everything here is reset.
 */
internal object PlaybackCarry {
    var sleep: SleepTimer by mutableStateOf(SleepTimer.Off)
    var listen: ListenReason? by mutableStateOf(null)
    var bedside: BedsideReason? by mutableStateOf(null)
    private var holders = 0
    private var handedOn = false

    /** The next player screen continues this playback. */
    fun handOn() {
        handedOn = true
    }

    fun hold() {
        if (!handedOn) reset()
        handedOn = false
        holders += 1
    }

    fun release() {
        holders = (holders - 1).coerceAtLeast(0)
        if (holders == 0 && !handedOn) reset()
    }

    private fun reset() {
        sleep = SleepTimer.Off
        listen = null
        bedside = null
        handedOn = false
    }
}

/** Holds [PlaybackCarry] while a player screen is composed, whether or not its player exists yet. */
@Composable
internal fun HoldPlaybackCarry() {
    DisposableEffect(Unit) {
        PlaybackCarry.hold()
        onDispose { PlaybackCarry.release() }
    }
}

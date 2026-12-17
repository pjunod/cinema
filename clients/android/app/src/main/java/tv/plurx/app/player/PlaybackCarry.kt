package tv.plurx.app.player

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * What one playback carries from player to player: the sleep timer, whether
 * the picture is off for listening, and whether the bedside view is up.
 *
 * Moving to the next episode composes the next player before the last is
 * disposed, so the holders never all leave while playback goes on; when the
 * last leaves, playback is over and everything here is reset.
 */
internal object PlaybackCarry {
    var sleep: SleepTimer by mutableStateOf(SleepTimer.Off)
    var listen: ListenReason? by mutableStateOf(null)
    var bedside: BedsideReason? by mutableStateOf(null)
    private var holders = 0

    fun hold() {
        holders += 1
    }

    fun release() {
        holders = (holders - 1).coerceAtLeast(0)
        if (holders == 0) {
            sleep = SleepTimer.Off
            listen = null
            bedside = null
        }
    }
}

package tv.plurx.app.player

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * Whether this controller has presented a frame, and the opening's time to
 * first frame (Health, "Started in").
 *
 * Media3 fires onRenderedFirstFrame on every in-place seek too (its renderer
 * resets the first-frame state on a position reset), and after a surface
 * re-attach; the telemetry measures no time for those. Once a frame has been
 * presented it stays presented, and a later unmeasured first frame never
 * erases the opening's measurement.
 */
internal class FirstFrameRecord {
    var presented: Boolean by mutableStateOf(false)
        private set
    var timeToFirstFrameMs: Long? by mutableStateOf(null)
        private set

    /** A frame reached the surface; [measuredMs] is null when the telemetry declined to measure it. */
    fun rendered(measuredMs: Long?) {
        presented = true
        if (measuredMs != null) timeToFirstFrameMs = measuredMs
    }
}

/** The panel's phase for the library player (design §2.7). */
internal fun playerInfoPhase(failed: Boolean, presented: Boolean, buffering: Boolean, ended: Boolean, playing: Boolean): InfoPhase = when {
    failed -> InfoPhase.Failed
    !presented -> InfoPhase.Starting
    buffering -> InfoPhase.Buffering
    ended -> InfoPhase.Ended
    playing -> InfoPhase.Playing
    else -> InfoPhase.Paused
}

/**
 * The soundtrack index the panel compares the server's description with: on
 * a split session the switch the player has confirmed, not the one only
 * requested, which is not playing yet.
 */
internal fun playingAudioIndex(confirmedSplitAudio: Long?, selectedAudio: Long?): Long? = confirmedSplitAudio ?: selectedAudio

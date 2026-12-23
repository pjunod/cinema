package tv.plurx.app.player

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * The start of this controller's playback, in one place: when the opening
 * began, whether a frame has been presented, and how long that took (Health,
 * "Started in"). The header's Starting state and its elapsed time read the same
 * record, so the two cannot disagree.
 *
 * The opening is the first attempt. A repair before the first frame (the
 * untunnelled retry, a fallback, a failover) begins another telemetry attempt
 * but not another opening: the viewer has been waiting since the first one.
 * A seek before the first frame leaves the start with no time to report.
 *
 * Media3 fires onRenderedFirstFrame on every in-place seek too (its renderer
 * resets the first-frame state on a position reset), and after a surface
 * re-attach or a reopened stream. Once a frame has been presented it stays
 * presented, and nothing later changes the opening's time.
 */
internal class FirstFrameRecord {
    private var openedAtMs: Long? = null
    private var seekedBeforeFirstFrame = false
    var presented: Boolean by mutableStateOf(false)
        private set
    var timeToFirstFrameMs: Long? by mutableStateOf(null)
        private set

    /** A playback attempt began; only the first one opens the playback. */
    fun attempt(reason: String, atMs: Long) {
        if (presented) return
        if (openedAtMs == null) openedAtMs = atMs else if (reason == "seek") seekedBeforeFirstFrame = true
    }

    /** A frame reached the surface. */
    fun rendered(atMs: Long) {
        if (presented) return
        presented = true
        if (!seekedBeforeFirstFrame) timeToFirstFrameMs = openedAtMs?.let { (atMs - it).coerceAtLeast(0) }
    }

    /** How long the viewer has waited so far; null once started. */
    fun startingElapsedMs(nowMs: Long): Long? =
        openedAtMs?.takeIf { !presented }?.let { (nowMs - it).coerceAtLeast(0) }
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

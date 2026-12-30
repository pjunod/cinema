@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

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
 * The opening is when the start was asked for, or failing that the first
 * attempt. A repair before the first frame (the
 * untunnelled retry, a fallback, a failover) begins another telemetry attempt
 * but not another opening: the viewer has been waiting since the first one.
 * A seek before the first frame, or a later attempt still carrying one, leaves
 * the start with no time to report.
 *
 * Media3 fires onRenderedFirstFrame on every in-place seek too (its renderer
 * resets the first-frame state on a position reset), and after a surface
 * re-attach or a reopened stream. Once a frame has been presented it stays
 * presented, and nothing later changes the opening's time.
 */
internal class FirstFrameRecord {
    private var openedAtMs: Long? = null
    private var attempted = false
    private var seekedBeforeFirstFrame = false
    var presented: Boolean by mutableStateOf(false)
        private set
    var timeToFirstFrameMs: Long? by mutableStateOf(null)
        private set

    /** The start was asked for; only the first call counts. */
    fun opened(atMs: Long) {
        if (!presented && openedAtMs == null) openedAtMs = atMs
    }

    /** A playback attempt began; the first is the opening's own, whatever it carries. */
    fun attempt(atMs: Long, seekPending: Boolean) {
        if (presented) return
        opened(atMs)
        if (attempted && seekPending) seekedBeforeFirstFrame = true
        attempted = true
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

/** The soundtrack playing out of several, or null when the master offers one. */
@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal fun switchedSplitAudio(options: List<SplitHlsAudio.Option>?): Long? =
    options?.takeIf { it.size > 1 }?.singleOrNull { it.selected }?.sourceIndex

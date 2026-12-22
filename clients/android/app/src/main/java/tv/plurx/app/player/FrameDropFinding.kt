package tv.plurx.app.player

/**
 * Decides when Playback info says that frames keep dropping
 * (docs/clients/PLAYBACK-INFO-FINDING-AMENDMENT.md §2). It only observes: it
 * never changes quality.
 *
 * What counts as sustained is [AutoDecodePressureWindow]'s rule, on an instance
 * of its own that depends only on the attached stream, so it also works on
 * Original and on a chosen quality. Samples are kept at least [SAMPLE_MS] apart.
 */
internal class FrameDropFinding {
    private val window = AutoDecodePressureWindow()
    private var stream: List<Any?> = emptyList()
    private var keptAtMs: Long? = null
    private var keptPositionMs = 0L
    private var playedAtMs: Long? = null
    /** Playback time since the last qualifying pair of intervals. */
    private var calmMs = 0L
    /** Playback time left in which Auto's own reopen may still replace this stream. */
    private var reopenMs = 0L
    private var found = false

    /** Whether the panel draws the sentence. */
    val shown: Boolean get() = found && reopenMs <= 0

    /** Auto is reopening the stream because of the drops: nothing to say until the new one plays. */
    fun autoReopens() {
        reopenMs = CLEAR_MS
    }

    /**
     * One observation. Any change in [stream] starts over; [playing] means the
     * picture is moving, and [eligible] that it is also well supplied with no
     * seek or stream change in progress.
     */
    fun observe(
        stream: List<Any?>, nowMs: Long, positionMs: Long, rate: Float, dropped: Long?, playing: Boolean, eligible: Boolean,
    ): Boolean {
        if (stream != this.stream) {
            this.stream = stream
            keptAtMs = null; playedAtMs = null; calmMs = 0; reopenMs = 0; found = false
        }
        // Only playback counts towards either time, so a pause or a buffering
        // wait cannot retire the sentence, and a reopen that never happened
        // cannot hide it for good.
        val played = playedAtMs?.takeIf { playing }?.let { (nowMs - it).coerceIn(0, MAX_INTERVAL_MS) } ?: 0
        playedAtMs = nowMs.takeIf { playing }
        calmMs += played
        reopenMs = (reopenMs - played).coerceAtLeast(0)
        if (calmMs >= CLEAR_MS) found = false

        val at = keptAtMs
        val elapsed = nowMs - (at ?: nowMs)
        // A jump ahead is a seek that began and ended between two samples.
        val jumped = at != null && positionMs - keptPositionMs > elapsed * rate.coerceAtLeast(1f) + SEEK_SLACK_MS
        if (!eligible || dropped == null || jumped) {
            window.observe(this.stream, STREAM, nowMs, positionMs, dropped, false)
            keptAtMs = null
            if (!eligible || dropped == null) return shown
        } else if (at != null && elapsed in 0 until SAMPLE_MS && positionMs >= keptPositionMs) {
            return shown
        }
        keptAtMs = nowMs
        keptPositionMs = positionMs
        if (window.observe(this.stream, STREAM, nowMs, positionMs, dropped, true)) {
            found = true
            calmMs = 0
        }
        return shown
    }

    private companion object {
        /** The window names a candidate; this instance follows the stream alone. */
        const val STREAM = "attached"
        const val SAMPLE_MS = 2_000L
        const val MAX_INTERVAL_MS = 5_000L
        const val SEEK_SLACK_MS = 1_000L
        const val CLEAR_MS = 30_000L
    }
}

/** What the player says at one sample, and whether drops then count. */
internal data class FrameDropEvidence(
    /** The attached decoder has put a frame on screen. */
    val rendered: Boolean,
    /** Playing in the foreground, not paused or buffering. */
    val advancing: Boolean,
    /** A seek, a reopen or a quality change is in progress. */
    val changing: Boolean,
    val runwayMs: Long,
) {
    val playing: Boolean get() = rendered && advancing
    val eligible: Boolean get() = playing && !changing && runwayMs >= 10_000L
}

/** What Playback info draws about sustained frame drops (amendment §1). */
internal data class FrameDropReading(val lowerQualityOffered: Boolean) {
    val suggestion: String? get() = "Try a lower quality.".takeIf { lowerQualityOffered }

    companion object {
        /** Overview's line; the topic page and the report end it with a full stop. */
        const val SENTENCE = "Frames keep dropping during playback"
    }
}

/** Whether the quality menu itself offers a rung below the picture playing now. */
internal fun lowerQualityOffered(options: List<QualityOption>, pictureHeight: Int): Boolean =
    pictureHeight > 0 && options.any { option -> option.quality.rungHeight?.let { it < pictureHeight } == true }

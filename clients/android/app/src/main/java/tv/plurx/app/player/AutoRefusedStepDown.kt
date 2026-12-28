package tv.plurx.app.player

import tv.plurx.app.data.QualityCandidate

internal enum class AutoStepDownCause { Link, Encode }

/**
 * A step-down Auto was forced to make and could not prepare. A prepared switch
 * is the smooth way down, not the only one: without this, a refused, missing or
 * failed offer left Auto on a stream the link cannot carry until it stalled,
 * and by then the evidence had often expired and recovery reopened the same
 * delivery. It belongs to the exact stream that asked, and outlives a seek
 * inside it: a seek does not change what the link must carry, and the refused
 * rung stays blocked for prepared asks through it.
 */
internal data class AutoRefusedStepDown(
    val session: String,
    val attachment: Any,
    val incumbentCandidate: String,
    val candidate: QualityCandidate,
    val cause: AutoStepDownCause,
    val severe: Boolean,
    val askedAtMs: Long,
    /**
     * The media mutation it was asked under. Not identity: it only says
     * whether low runway since then is the link's doing or a seek's.
     */
    val mutationEpoch: Long,
    /**
     * False when the switch was given up without proof that it was cancelled.
     * It may still be a moment from arriving, so only a stall acts on it.
     */
    val confirmed: Boolean = true,
) {
    fun isCurrent(session: String?, attachment: Any?, candidate: String?, nowMs: Long): Boolean =
        this.session == session && this.attachment === attachment && incumbentCandidate == candidate &&
            nowMs >= askedAtMs && nowMs - askedAtMs <= VALID_MS

    companion object {
        /** As long as the refused rung stays blocked for another prepared ask. */
        const val VALID_MS = 300_000L
        /** Runway at 1x below which waiting longer risks the stall itself. */
        const val REOPEN_RUNWAY_MS = 10_000L
    }
}

/**
 * The step-down in flight and the one that could not be prepared. An ask is
 * tied to the one attempt it was made for, so an attempt that fails, whatever
 * it was, can never act on another attempt's need.
 */
internal class AutoStepDownLedger {
    private var ask: Pair<Any, AutoRefusedStepDown>? = null
    var refused: AutoRefusedStepDown? = null
        private set

    /** Every optional Auto attempt replaces the last; null for a voluntary one. */
    fun began(attempt: Any, ask: AutoRefusedStepDown?) { this.ask = ask?.let { attempt to it } }

    /**
     * [attempt] ended without a successor. The first refusal named the rung the
     * link carries; later asks go lower only because that one is blocked, so
     * they do not replace it while it is still current. Returns what is owed.
     */
    fun failed(attempt: Any, confirmed: Boolean = true, isCurrent: (AutoRefusedStepDown) -> Boolean): AutoRefusedStepDown? {
        val ended = ask?.takeIf { it.first === attempt }?.second ?: return null
        ask = null
        if (refused?.let(isCurrent) != true) refused = null
        if (!isCurrent(ended)) return null
        val standing = refused
        return (standing?.copy(confirmed = standing.confirmed || confirmed) ?: ended.copy(confirmed = confirmed))
            .also { refused = it }
    }

    fun settled() { refused = null }

    /** The viewer chose a quality: whatever Auto owed before is void. */
    fun reset() { ask = null; refused = null }
}

/**
 * What makes a forced step-down worth an interruption: a link below the
 * incumbent's own cost, or a producer that cannot keep up. The headroom margin
 * above that cost is reason to ask for a prepared switch, but the buffer still
 * fills there, so it is no reason to stop the picture.
 */
internal fun autoStepDownFallbackCause(link: Double?, cost: Double?, producerPressure: Boolean): AutoStepDownCause? = when {
    link != null && cost != null && link < cost -> AutoStepDownCause.Link
    producerPressure -> AutoStepDownCause.Encode
    else -> null
}

internal sealed interface AutoRefusedStepDownAction {
    data object KeepPlaying : AutoRefusedStepDownAction
    /** Fresh evidence says the incumbent fits after all. */
    data object Recovered : AutoRefusedStepDownAction
    data class Reopen(val candidate: QualityCandidate) : AutoRefusedStepDownAction
}

/**
 * What a refused step-down asks for now. A reopen stops the picture as soon as
 * it starts, so it waits until the runway is nearly spent: any earlier only
 * gives up the chance of a prepared switch or a recovering link. [freshLink] is
 * fresh evidence or null; evidence that merely expired is not a recovery. A
 * producer's need lasts only while the producer is still behind.
 *
 * After a seek ([needsFreshLink]) the buffer is low because it was emptied, not
 * because the link drained it, and a full buffer before it hid any recovery:
 * then only a fresh deficit, or a stall, is worth the interruption.
 */
internal fun autoRefusedStepDownAction(
    refused: AutoRefusedStepDown,
    current: QualityCandidate,
    candidates: List<QualityCandidate>,
    rejected: Set<String>,
    freshLink: Double?,
    cost: Double?,
    producerPressure: Boolean,
    runwayMs: Long,
    playbackRate: Float,
    switchBudgetOpen: Boolean,
    needsFreshLink: Boolean = false,
): AutoRefusedStepDownAction {
    val link = freshLink.takeIf { refused.cause == AutoStepDownCause.Link }
    if (link != null && cost != null && link >= cost) return AutoRefusedStepDownAction.Recovered
    if (refused.cause == AutoStepDownCause.Encode && !producerPressure) return AutoRefusedStepDownAction.KeepPlaying
    if (refused.cause == AutoStepDownCause.Link && needsFreshLink && (link == null || cost == null))
        return AutoRefusedStepDownAction.KeepPlaying
    if (runwayMs >= AutoRefusedStepDown.REOPEN_RUNWAY_MS * maxOf(1f, playbackRate)) return AutoRefusedStepDownAction.KeepPlaying
    val severe = refused.severe || link != null && cost != null && link < cost * 0.7
    if (!severe && !switchBudgetOpen) return AutoRefusedStepDownAction.KeepPlaying
    // A fresh deficit picks the rung again; otherwise the refused one stands,
    // if the catalog still offers it and the decoder has not rejected it since.
    val next = if (link != null && cost != null && link < cost) {
        autoRecoveryCandidate(candidates, current, rejected, link, currentCost = cost)
    } else {
        candidates.firstOrNull { it.id == refused.candidate.id && it.hasValidIdentity && it.decoder_compatible &&
            it.id !in rejected && it.width.toLong() * it.height < current.width.toLong() * current.height }
    }
    return next?.let { AutoRefusedStepDownAction.Reopen(it) } ?: AutoRefusedStepDownAction.KeepPlaying
}

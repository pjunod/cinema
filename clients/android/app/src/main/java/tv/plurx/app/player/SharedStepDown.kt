package tv.plurx.app.player

import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.SharedPlaybackPlan
import tv.plurx.app.data.SharedStartedPlayback

/** A completed body includes both the measured supply and the cost of the
 * interval it carries. Shared relays may omit the local producer header:
 * slow delivery still consumes buffer, but never constitutes a link receipt. */
internal fun sharedStepDown(
    plan: SharedPlaybackPlan, session: SharedStartedPlayback,
    sample: AutoCompletedTransfer, nowMs: Long, playbackRate: Double,
): PlaybackQuality? {
    if (!sample.networkLoad || sample.fromLocalCache != false || sample.producerPaced == true ||
        sample.bodyBytes <= 0 || sample.ageMs(nowMs) > 15_000 ||
        !sample.segmentId.contains("/${session.sessionId}/")) return null
    val elapsed = sample.bodyDurationMs?.takeIf { it > 0 } ?: return null
    val presentation = plan.decision.presentation
    val height = session.start.response.height?.takeIf { it > 0 }
        ?: plan.selection.quality.rungHeight ?: presentation.source?.height?.toInt() ?: return null
    val delivered = sample.mediaDurationMs?.takeIf { it > 0 }?.let { sample.bodyBytes * 8_000.0 / it }
        ?: presentation.ladder.firstOrNull { it.height == height && it.total_kbps > 0 }?.total_kbps?.times(1_000.0)
        ?: presentation.source?.bitrate?.takeIf { plan.decision.method != "transcode" && it > 0 }?.toDouble()
        ?: return null
    val supply = sample.bodyBytes * 8_000.0 / elapsed
    if (supply >= delivered * playbackRate) return null
    val lower = PlaybackQuality.entries.filter { q ->
        val rung = q.rungHeight ?: return@filter false
        rung < height && (presentation.ladder.isEmpty() || presentation.ladder.any { it.height == rung })
    }
    return lower.firstOrNull { q ->
        presentation.ladder.any { it.height == q.rungHeight && it.total_kbps > 0 && it.total_kbps * 1_000.0 * playbackRate <= supply }
    } ?: lower.firstOrNull()
}

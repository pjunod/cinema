package tv.plurx.app.player

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import tv.plurx.app.data.*
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.explanation
import tv.plurx.app.ui.pixels
import tv.plurx.app.ui.rate

internal fun SharedDecision.qualityRestriction(quality: PlaybackQuality, server: String): String? {
    if (quality == PlaybackQuality.Auto) return null
    val decision = limitDecision() ?: return null
    val caps = decision.effective
    val height = quality.rungHeight
    val source = presentation.source
    val violations = buildList {
        if (height == null) {
            addAll(decision.reduced)
            if (caps.max_height != null && (source?.height ?: 0) > caps.max_height) add("resolution")
            if (caps.max_bitrate_kbps != null && (linkFit()?.original_kbps ?: 0) > caps.max_bitrate_kbps) add("bitrate")
        } else {
            if (caps.max_height != null && height > caps.max_height) add("resolution")
            val rung = presentation.ladder.firstOrNull { it.height == height }
            if (caps.max_bitrate_kbps != null && (rung?.total_kbps ?: 0) > caps.max_bitrate_kbps) add("bitrate")
        }
    }
    if (violations.isEmpty()) return null
    val reason = decision.copy(reduced = violations.distinct())
    return reason.explanation(server)
}

internal fun sharedQualityRows(decision: SharedDecision, chosen: PlaybackQuality, server: String, change: (PlaybackQuality) -> Unit): List<RemoteChoice> {
    val offered = qualityOptions(decision.presentation.ladder)
    val visible = PlaybackQuality.entries.mapNotNull { quality ->
        offered.find { it.quality == quality } ?: QualityOption(quality, quality.label).takeIf {
            quality == chosen || decision.qualityRestriction(quality, server) != null &&
                (quality.rungHeight ?: 0) <= (decision.presentation.source?.height ?: 0)
        }
    }
    return visible.map { option ->
        val quality = option.quality
        val blocked = decision.qualityRestriction(quality, server)
        val fit = decision.linkFit()
        val note = when {
            blocked != null -> blocked
            quality == PlaybackQuality.Auto && fit != null -> rate(fit.delivered_kbps)
            quality == PlaybackQuality.Original && fit?.original_fits == false -> "May buffer on this link"
            else -> null
        }
        RemoteChoice("quality:${quality.storageValue}", option.label, chosen == quality, note, enabled = blocked == null) {
            if (blocked != null) RemoteOutcome.Unavailable
            else {
                if (quality != chosen) change(quality)
                RemoteOutcome.Applied
            }
        }
    }
}

internal fun sharedInfoRows(limits: SharedLimitDecision?, fit: SharedFit?, server: String) = listOf(
    "Limited by" to when {
        limits == null -> "The sharer's limits aren't shown on this version."
        limits.reduced.isEmpty() -> "None"
        else -> limits.reduced.groupBy { limits.party(it) }.entries.joinToString(" · ") { (party, entries) ->
            val label = when (party) {
                "source" -> server
                "receiver" -> "This server"
                "device" -> "This device"
                else -> "Playback"
            }
            label + entries.joinToString(", ", " (", ")") {
                when (it) {
                    "dolby_vision" -> "Dolby Vision"
                    "dv_processing" -> "DV processing"
                    "hdr" -> "HDR"
                    else -> it
                }
            }
        }
    },
    "Served by" to "$server, through this server",
    "Link from sharer" to if (fit?.measured == true && fit.link_kbps != null)
        "${rate(fit.link_kbps)} measured · stream needs ${rate(fit.delivered_kbps)}" else "Not measured yet",
)

@Composable
internal fun SharedPlaybackInfoRows(limits: SharedLimitDecision?, fit: SharedFit?, server: String) {
    Column {
        sharedInfoRows(limits, fit, server).forEach { (label, value) ->
            Text(label, style = MaterialTheme.typography.labelMedium)
            Text(value, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

package tv.plurx.app.player

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import tv.plurx.app.data.*
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.LegacyLimits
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
            addAll(decision.reduced.filterNot { it == "dv_processing" })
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

internal fun SharedDecision.qualityFooter(server: String): String? {
    val limits = limitDecision() ?: return LegacyLimits
    val restrictions = PlaybackQuality.entries.mapNotNull { qualityRestriction(it, server) }.distinct()
    if (restrictions.isEmpty()) return null
    val caps = limits.effective
    val amounts = listOfNotNull(caps.max_height?.let(::pixels), caps.max_bitrate_kbps?.let(::rate))
    if (amounts.isNotEmpty() && limits.party("resolution") == "source" && limits.party("bitrate") == "source" &&
        limits.reduced.all { limits.party(it) == "source" }) return "$server allows up to ${amounts.joinToString(", ")}."
    return restrictions.joinToString(" ")
}

internal fun SharedDecision.qualityDetail(quality: PlaybackQuality): String? {
    val fit = linkFit()
    return when (quality) {
        PlaybackQuality.Auto -> {
            val height = presentation.ladder.firstOrNull { it.total_kbps.toLong() == fit?.delivered_kbps }?.height
            listOfNotNull(height?.let(::pixels), fit?.delivered_kbps?.let(::rate)).joinToString(" · ").ifEmpty { null }
        }
        PlaybackQuality.Original -> {
            val source = presentation.source
            val range = when (source?.hdr_format) {
                "dolby_vision", "dv" -> "Dolby Vision"
                "hdr10" -> "HDR10"
                "hlg" -> "HLG"
                else -> null
            }
            listOfNotNull(source?.height?.toInt()?.let(::pixels), range, fit?.original_kbps?.let(::rate),
                "May buffer on this link".takeIf { fit?.original_fits == false && fit.link_bound }).joinToString(" ").ifEmpty { null }
        }
        else -> presentation.ladder.firstOrNull { it.height == quality.rungHeight }?.total_kbps?.takeIf { it > 0 }?.let { rate(it.toLong()) }
    }
}

internal fun sharedQualityRows(decision: SharedDecision, chosen: PlaybackQuality, server: String, change: (PlaybackQuality) -> Unit): List<RemoteChoice> {
    return qualityOptions(decision.presentation.ladder).map { option ->
        val quality = option.quality
        val blocked = decision.qualityRestriction(quality, server)
        val note = decision.qualityDetail(quality)
        RemoteChoice("quality:${quality.storageValue}", quality.label, chosen == quality, note, enabled = blocked == null) {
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
        limits == null -> LegacyLimits
        else -> {
            val grouped = limits.reduced.groupBy { limits.party(it) }
            (listOf("source", "receiver") + grouped.keys).distinct().joinToString(" · ") { party ->
            val entries = grouped[party].orEmpty()
            val label = when (party) {
                "source" -> server
                "receiver" -> "This server"
                "device" -> "This device"
                else -> "Playback"
            }
            label + if (entries.isEmpty()) " (none)" else entries.joinToString(", ", " (", ")") {
                when (it) {
                    "dolby_vision" -> "Dolby Vision"
                    "dv_processing" -> "DV processing"
                    "hdr" -> "HDR"
                    else -> it
                }
            }
            }
        }
    },
    "Served by" to "$server, through this server",
    "Link from sharer" to if (fit?.measured == true && fit.link_kbps != null)
        "${rate(fit.link_kbps)} measured · stream needs ${rate(fit.delivered_kbps)}" else "Not measured yet",
)

@Composable
internal fun SharedPlaybackInfoRows(
    limits: SharedLimitDecision?, fit: SharedFit?, server: String,
    ink: Color = MaterialTheme.colorScheme.onSurface, labelInk: Color = MaterialTheme.colorScheme.onSurfaceVariant,
) {
    Column {
        sharedInfoRows(limits, fit, server).forEach { (label, value) ->
            Text(label, color = labelInk, style = MaterialTheme.typography.labelMedium)
            Text(value, color = ink, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

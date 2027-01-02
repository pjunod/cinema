@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package tv.plurx.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import tv.plurx.app.data.*
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.qualityRestriction
import tv.plurx.app.ui.components.TvTextButton

internal fun SharedLimitDecision.explanation(server: String): String {
    return reduced.groupBy { party(it) }.entries.joinToString(" ") { (by, fields) ->
        val who = when (by) {
            "source" -> server
            "receiver" -> "This server"
            "device" -> "This device"
            else -> "Playback"
        }
        val restrictions = fields.mapNotNull {
            when (it) {
                "resolution" -> effective.max_height?.let(::pixels)
                "bitrate" -> effective.max_bitrate_kbps?.let(::rate)
                "hdr" -> "no HDR"
                "dolby_vision" -> "no Dolby Vision"
                "dv_processing" -> "no Dolby Vision processing"
                else -> null
            }
        }
        val amounts = restrictions.filterNot { it.startsWith("no ") }
        val denied = restrictions.filter { it.startsWith("no ") }.map { it.removePrefix("no ") }
        val cap = amounts.joinToString(" and ", prefix = "up to ").takeIf { amounts.isNotEmpty() }
        val excluding = denied.joinToString(" or ", prefix = "without ").takeIf { denied.isNotEmpty() }
        val rule = listOfNotNull(cap, excluding).joinToString(", ")
        when {
            rule.isEmpty() -> "$who sets this limit."
            cap == null -> "$who doesn't allow " + denied.joinToString(" or ") + "."
            else -> "$who allows $rule."
        }
    }
}

internal fun SharedLimitDecision.credit(server: String): String = reduced.mapNotNull {
    when (party(it)) {
        "source" -> server
        "receiver" -> "this server"
        "device" -> "this device"
        else -> null
    }
}.distinct().joinToString(" and ")

internal data class PlayPreview(
    val title: String,
    val badge: String? = null,
    val detail: String? = null,
    val fit: SharedFit? = null,
    val offerOriginal: Boolean = false,
    val originalLinkName: String? = null,
    val refused: Boolean = false,
    val before: List<String> = emptyList(),
    val after: List<String> = emptyList(),
    val path: String? = null,
    val reduced: Boolean = false,
    val legacy: Boolean = false,
    val tvSummary: String? = null,
)

internal fun refusalPreview(code: String?, server: String): PlayPreview {
    val who = server.removeSuffix("'s Cinema").removeSuffix("’s Cinema")
    return when (code) {
        "sharing_share_streams_full" -> PlayPreview("Couldn't check right now", "Share busy",
            "All streams on this share are in use. Try again when a stream finishes or ask the sharer to allow more streams.")
        // C5 supplies a refusal code without a binding field, amount or (for unsatisfiable) party.
        "sharing_limits_not_offered" -> PlayPreview("Can't play on this share", "Over $who's limits",
            "$server does not convert titles over its limits. Ask $who to review the share limits or enable conversion.", refused = true)
        "sharing_limits_unsatisfiable" -> PlayPreview("Can't play on this share", "Playback limits",
            "No version fits the current limits. Try a different version of this title.", refused = true)
        else -> PlayPreview("Couldn't check right now")
    }
}

internal fun SharedDecision.preview(server: String, quality: PlaybackQuality, file: MediaFileDto? = null): PlayPreview {
    val limits = limitDecision()
    // The decision query can force conversion but cannot name a rung. Only Start selects it.
    quality.rungHeight?.let { height ->
        val note = qualityRestriction(quality, server) ?: "The server checks this selection when playback starts."
        return PlayPreview("Requested " + pixels(height), "Manual quality",
            if (limits == null) "$note $LegacyLimits" else note, legacy = limits == null)
    }
    val fit = linkFit()
    val reduced = limits?.reduced.orEmpty()
    val original = method != "transcode" && reduced.isEmpty() && fit?.link_bound != true
    val sourceHeight = (presentation.source?.height ?: file?.height)?.takeIf { it in 1..65535 }?.toInt()
    val height = if (original) sourceHeight else {
        val cap = limits?.effective?.max_height
        val advertised = presentation.ladder.firstOrNull { it.total_kbps.toLong() == fit?.delivered_kbps }?.height
        val candidate = presentation.quality_candidates.firstOrNull { it.id == presentation.quality_candidate_id }?.target_height
        candidate?.takeIf { it > 0 } ?: advertised ?: cap?.takeIf { "resolution" in reduced }
    }
    val range = when (presentation.delivered_dynamic_range) {
        "dolby_vision", "dv" -> "Dolby Vision"
        "hdr10" -> "HDR10"
        "hlg" -> "HLG"
        "sdr" -> "SDR"
        else -> null
    }
    val format = listOfNotNull(height?.let(::pixels), range).joinToString(" ")
    val sourceRange = when (presentation.source?.hdr_format ?: file?.hdr_format) {
        "dolby_vision", "dv" -> "DV"
        "hdr10" -> "HDR10"
        "hlg" -> "HLG"
        else -> null
    }
    val from = when {
        original -> emptyList()
        fit?.link_bound == true && reduced.isEmpty() -> listOfNotNull(fit.original_kbps?.let { rate(it) + " original" })
        else -> listOfNotNull(sourceHeight?.let(::pixels), sourceRange, fit?.original_kbps?.let(::rate))
    }
    val to = listOfNotNull(height?.let(::pixels), range, fit?.delivered_kbps?.let(::rate))
    val title = when {
        original -> "Plays as the original"
        format.isEmpty() -> "Plays a converted version"
        else -> "Plays in $format" + if (fit?.link_bound == true) " at " + rate(fit.delivered_kbps) else ""
    }
    val credit = limits?.credit(server).orEmpty()
    val badge = when {
        credit.isNotEmpty() -> "Limited by $credit"
        fit?.link_bound == true -> "Fitted to your link"
        fit?.original_fits == true && original -> "Fits your link"
        else -> null
    }
    val path = when (method) { "direct_play" -> "Direct Play"; "remux" -> "Direct Stream"; else -> "Transcode" }
    val linkReason = if (fit?.link_bound == true && fit.original_kbps != null && fit.link_kbps != null) {
        "The original needs ${rate(fit.original_kbps)} and the link to $server has been ${rate(fit.link_kbps)}."
    } else null
    val note = buildList {
        if (reduced.isNotEmpty()) {
            val explanation = requireNotNull(limits).explanation(server)
            add(if (method == "transcode" && reduced.all { limits.party(it) == "source" })
                "$explanation It converts this title as you watch." else explanation)
        }
        if (linkReason != null) add("$linkReason Auto picked a version that fits.")
        if (fit?.measured == false) add("Link not measured yet.")
        if (limits == null) add(LegacyLimits)
    }
    return PlayPreview(title, badge, note.joinToString(" ").ifBlank { null }, fit,
        quality == PlaybackQuality.Auto && fit?.link_bound == true && fit.original_fits == false &&
            limits != null && qualityRestriction(PlaybackQuality.Original, server) == null, originalLinkName = server.takeIf { original },
        before = from, after = to, path = path, reduced = reduced.isNotEmpty(), legacy = limits == null, tvSummary = linkReason)
}

internal const val LegacyLimits = "The sharer's limits can't be listed on this version."
internal enum class PreviewLayout { Full, Phone, Television }

@Composable
internal fun PlayPreviewCard(preview: PlayPreview?, layout: PreviewLayout = PreviewLayout.Full, onOriginal: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val tone = when {
        preview?.refused == true -> LimitTone.Error
        preview?.reduced == true -> LimitTone.Accent
        preview?.fit?.link_bound == true -> LimitTone.Warning
        else -> LimitTone.Good
    }
    val accent = tone.ink()
    Surface(Modifier.fillMaxWidth(), shape = MaterialTheme.shapes.medium, color = colors.surfaceVariant.copy(alpha = .85f),
        border = BorderStroke(1.dp, accent.copy(alpha = .5f))) {
        Box {
            Spacer(Modifier.matchParentSize().drawBehind {
                drawRect(accent, size = androidx.compose.ui.geometry.Size(4.dp.toPx(), size.height))
            })
            Column(Modifier.padding(horizontal = 14.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) {
                if (preview == null) {
                    Text("Checking how this will play…")
                    return@Column
                }
                val fit = preview.fit
                if (layout == PreviewLayout.Television && preview.tvSummary != null && !preview.reduced) {
                    Text(preview.title + ". " + preview.tvSummary)
                    if (preview.legacy) Text(LegacyLimits)
                    return@Column
                }
                if (layout == PreviewLayout.Phone && preview.reduced && fit?.link_kbps != null && fit.measured) {
                    Text(preview.title, style = MaterialTheme.typography.titleMedium)
                    Text("${preview.badge}. Needs ${rate(fit.delivered_kbps)}; your link has been ${rate(fit.link_kbps)}.")
                    return@Column
                }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), itemVerticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    Text(preview.title, style = MaterialTheme.typography.titleMedium)
                    preview.badge?.let { LimitPill(it, tone = tone) }
                }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(4.dp),
                    itemVerticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    preview.before.forEach { LimitPill(it, denied = true) }
                    if (preview.before.isNotEmpty() && preview.after.isNotEmpty()) Text("→")
                    preview.after.forEach { LimitPill(it, tone = if (it == "HDR10") LimitTone.Hdr else null) }
                    preview.path?.let { Text(it, style = MaterialTheme.typography.labelMedium) }
                }
                preview.detail?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
                if (fit?.measured == true && fit.link_kbps != null && fit.link_kbps > 0) {
                    LinearProgressIndicator(progress = { (fit.delivered_kbps.toFloat() / fit.link_kbps).coerceIn(0f, 1f) },
                        modifier = Modifier.fillMaxWidth(), color = accent)
                    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                        val original = fit.original_kbps?.takeIf { fit.link_bound && !preview.reduced }
                        Text(if (original != null) "Original " + rate(original) else "Needs " + rate(fit.delivered_kbps), style = MaterialTheme.typography.labelMedium)
                        Text((preview.originalLinkName?.let { "Link to $it: " } ?: if (original != null) "Link " else "Link: ") + rate(fit.link_kbps), style = MaterialTheme.typography.labelMedium)
                    }
                }
                if (preview.offerOriginal && layout != PreviewLayout.Television) {
                    TvTextButton(onClick = onOriginal) { Text("Play the original anyway") }
                }
            }
        }
    }
}

/** A decision is descriptive. It cannot create a session or change the primary action. */
@Composable
internal fun SharedPlayPreview(vm: AppViewModel, page: SharedPage, file: MediaFileDto, tracks: PreplayTracks) {
    val shared = file.sharedFile?.reference ?: return
    val preview = rememberFilePreview(vm, shared, page.serverName, tracks, file)
    val tablet = androidx.compose.ui.platform.LocalConfiguration.current.smallestScreenWidthDp >= 600
    PlayPreviewCard(preview, if (tablet) PreviewLayout.Full else PreviewLayout.Phone) { page.playOriginal(file.id, tracks) }
}

@Composable
internal fun FilePreview(
    vm: AppViewModel,
    shared: SharedPlaybackFileReference,
    serverName: String,
    tracks: PreplayTracks,
    onOriginal: () -> Unit,
) {
    PlayPreviewCard(rememberFilePreview(vm, shared, serverName, tracks), onOriginal = onOriginal)
}

@Composable
internal fun rememberFilePreview(
    vm: AppViewModel, shared: SharedPlaybackFileReference, serverName: String, tracks: PreplayTracks,
    file: MediaFileDto? = null,
): PlayPreview? {
    val quality = vm.preferences.collectAsStateWithLifecycle().value.playbackQuality
    val selection = SharedSelection(quality, tracks.audio?.toInt(), tracks.subtitle?.index?.toInt())
    val app = LocalContext.current.applicationContext
    val session = Session.playbackAuthorization().generation
    val preview by key(shared, selection, session, serverName, file?.height, file?.hdr_format) {
        produceState<PlayPreview?>(null) {
            value = try {
                val context = PlaybackFileContext.authenticatedDetail(shared.item, shared.file_id)
                shared.validate(context)
                check(Session.playbackAuthorization().generation == session)
                val result = SharedDecisionClient.create().decision(context, app, selection.decisionQuery())
                result.decision.preview(serverName, quality, file)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                refusalPreview((failure as? RefusalException)?.code, serverName)
            }
        }
    }
    return preview
}

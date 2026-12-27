package tv.plurx.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import tv.plurx.app.data.EnhancementStatus
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Picture
import tv.plurx.app.data.PictureStage
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Warning

// ---- labelled media facts (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md) ----
// Each fact is a value over a small label, never a dot-separated string: the
// owner's rule for the Video, Dolby Vision and File sections. A fact whose
// value is unknown is left out rather than shown as a dash. Mirrors
// `factCells` and friends in crates/plurxd/src/web/detail/track-facts.js.

internal enum class FactStyle { Normal, DolbyVision, Wide }

internal data class LabelledFact(val value: String, val label: String, val style: FactStyle = FactStyle.Normal)

private fun fact(value: String?, label: String, style: FactStyle = FactStyle.Normal): LabelledFact? =
    value?.takeIf { it.isNotBlank() }?.let { LabelledFact(it, label, style) }

private val DynamicRangeNames = mapOf("hdr10" to "HDR10", "hdr10plus" to "HDR10+", "hlg" to "HLG")

/** Codec, resolution, dynamic range (non-Dolby-Vision HDR only), depth, bitrate. */
internal fun videoFacts(file: MediaFileDto): List<LabelledFact> {
    // A Dolby Vision source says so in its own section; another HDR source
    // names its range here.
    val hdr = file.hdr?.takeIf { it.isNotBlank() }
    val range = if (file.dv_profile == null && hdr != null && !hdr.equals("sdr", ignoreCase = true)) {
        DynamicRangeNames[hdr.lowercase()] ?: file.hdr_format?.takeIf { it.isNotBlank() } ?: hdr
    } else null
    val width = file.width?.takeIf { it > 0 }
    val height = file.height?.takeIf { it > 0 }
    return listOfNotNull(
        fact(file.video_codec?.uppercase(), "codec"),
        fact(if (width != null && height != null) "$width×$height" else null,
            resolutionLabel(file.width, file.height) ?: "resolution"),
        fact(range, "dynamic range"),
        fact(file.bit_depth?.takeIf { it > 0 }?.let { "$it-bit" }, "depth"),
        fact(file.bitrate?.takeIf { it > 0 }?.let { String.format(java.util.Locale.US, "%.1f Mbps", it / 1_000_000.0) }, "bitrate"),
    )
}

private val DvBaseLayers = mapOf(0 to "None", 1 to "HDR10", 2 to "SDR", 4 to "HLG", 6 to "HDR10")

/** The Dolby Vision record as labelled values; empty for a file without one. */
internal fun dolbyVisionFacts(file: MediaFileDto): List<LabelledFact> {
    val profile = file.dv_profile ?: return emptyList()
    val enhancementLayer = file.dv_el_present == true
    return listOfNotNull(
        fact("Profile $profile", "profile", FactStyle.DolbyVision),
        fact(if (enhancementLayer) "Dual layer" else "Single layer", "layers"),
        if (!enhancementLayer) null else when (file.dv_el_kind) {
            "fel" -> fact("FEL", "full enhancement")
            "mel" -> fact("MEL", "minimal enhancement")
            else -> fact("Not yet scanned", "enhancement layer")
        },
        fact(file.dv_bl_compat_id?.let { DvBaseLayers[it] }, "base layer"),
        fact(file.dv_level?.toString(), "level"),
    )
}

/** Container, size, duration and the file name (which takes a row of its own). */
internal fun fileFacts(file: MediaFileDto): List<LabelledFact> = listOfNotNull(
    fact(file.container?.uppercase(), "container"),
    // A video's bitrate sits with its video facts; an audio file has no others.
    fact(file.bitrate?.takeIf { it > 0 && file.video_codec == null }
        ?.let { String.format(java.util.Locale.US, "%.1f Mbps", it / 1_000_000.0) }, "bitrate"),
    fact(file.size.takeIf { it > 0 }?.let { String.format(java.util.Locale.US, "%.1f GB", it / 1_073_741_824.0) }, "size"),
    fact(file.duration_ms?.takeIf { it > 0 }?.let(::formatTime), "duration"),
    fact(file.filename, "filename", FactStyle.Wide),
)

private val DvGold = Color(0xFFE7B94D)
private val EnhancementTeal = Color(0xFF62CBBE)
private val DoneGreen = Color(0xFF6CC184)

/** A flat section: a small title, a wrapping row of labelled values, a hairline beneath. */
@Composable
internal fun FactSection(title: String, facts: List<LabelledFact>, modifier: Modifier = Modifier) {
    if (facts.isEmpty()) return
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(title, style = MaterialTheme.typography.labelLarge, color = Muted)
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            facts.forEach { f ->
                Column(
                    if (f.style == FactStyle.Wide) Modifier.fillMaxWidth() else Modifier,
                    verticalArrangement = Arrangement.spacedBy(1.dp),
                ) {
                    Text(
                        f.value,
                        style = MaterialTheme.typography.bodyMedium,
                        color = if (f.style != FactStyle.DolbyVision) OnBg else if (Palette.isMarquee) Warning else DvGold,
                        fontWeight = if (f.style == FactStyle.DolbyVision) FontWeight.SemiBold else null,
                    )
                    Text(f.label, style = MaterialTheme.typography.labelSmall, color = Muted)
                }
            }
        }
        Hairline(Modifier.padding(top = 4.dp))
    }
}

@Composable
internal fun Hairline(modifier: Modifier = Modifier) {
    Box(modifier.fillMaxWidth().height(0.5.dp).background(Outline))
}

// ---- the Picture row ----

/** The status dot beside `next`: the Picture row's state as a shape and colour, or none. */
@Composable
private fun PictureDot(state: String) {
    val dot = Modifier.size(8.dp)
    when (state) {
        "enhanced", "upgrades_in_play" -> Box(dot.background(EnhancementTeal, CircleShape))
        "can_prepare" -> Box(dot.border(1.5.dp, Warning, CircleShape))
        "preparing" -> Box(dot.background(Warning, CircleShape))
        "off_in_settings" -> Box(dot.border(1.5.dp, Muted, CircleShape))
        else -> Unit
    }
}

/**
 * The Picture row for this device (`picture` on `/decision`): what plays now,
 * what an enhancement would add, Prepare when work is needed, and the stage
 * list when tapped. Nothing here starts work except Prepare.
 *
 * @param onViewJob null while Android has no route to a job; the stage's
 *   detail text still names what it waits on.
 */
@Composable
internal fun PictureRow(
    picture: Picture,
    preparing: Boolean,
    onPrepare: () -> Unit,
    modifier: Modifier = Modifier,
    onViewJob: ((String) -> Unit)? = null,
) {
    var open by remember { mutableStateOf(false) }
    val expandable = picture.stages.isNotEmpty()
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text("Picture", style = MaterialTheme.typography.labelLarge, color = Muted)
        Column(
            Modifier.fillMaxWidth()
                .then(if (expandable) (if (tv.plurx.app.ui.LocalEncoreTv.current) Modifier.tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.01f) else Modifier).clickable { open = !open } else Modifier),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(picture.now, style = MaterialTheme.typography.bodyMedium, color = OnBg)
            picture.next?.takeIf { it.isNotBlank() }?.let { next ->
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                    PictureDot(picture.state)
                    Text(next, style = MaterialTheme.typography.bodySmall, color = Muted)
                }
            }
        }
        if (picture.action == "prepare") {
            TvTextButton(onClick = onPrepare, enabled = !preparing, compact = true) { Text("Prepare ›") }
        }
        if (open && expandable) StageList(picture.stages.map { it.toStep() }, onViewJob)
        Hairline(Modifier.padding(top = 4.dp))
    }
}

/** One step of a stage timeline, from the Picture row or the player's pending upgrade. */
internal data class TimelineStep(
    val id: String,
    val label: String,
    val detail: String?,
    /** `done` · `current` · `todo`. */
    val state: String,
    val jobId: String? = null,
)

private fun PictureStage.toStep() = TimelineStep(id, label, detail?.takeIf { it.isNotBlank() }, state, job_id)

/**
 * The player's four-step timeline for a pending upgrade, in the order the
 * server moves through them (First frame, Qualifying, Preparing, Active).
 * Staged is the `prepare` action and active is `effective_processing`, so
 * neither is a status stage; a pending status never sits at Active.
 */
internal fun enhancementTimeline(status: EnhancementStatus): List<TimelineStep> {
    val order = listOf("first_frame", "qualifying", "preparing", "active")
    val at = order.indexOf(status.stage)
    val job = status.blocking?.takeIf { it.type == "job" }
    val steps = listOf(
        Triple("first_frame", "First frame",
            if (at > 0) "Started on the ordinary picture" else "Waiting for the first frame"),
        Triple("qualifying", "Qualifying",
            if (job != null) "Waiting for the title scan" else "Checks the title’s measurement"),
        Triple("preparing", "Preparing",
            if (status.blocking?.type == "slot_trial") "A short trial in a processing slot, not a job"
            else "A short trial in a processing slot"),
        Triple("active", "Active", "Switches at a segment boundary"),
    )
    return steps.mapIndexed { i, (id, label, detail) ->
        TimelineStep(
            id, label, detail,
            if (i < at) "done" else if (i == at) "current" else "todo",
            jobId = if (id == "qualifying") job?.jobId else null,
        )
    }
}

/** A dot per step (done green, current teal, todo grey), its label and detail, and View job when it has one. */
@Composable
internal fun StageList(steps: List<TimelineStep>, onViewJob: ((String) -> Unit)? = null) {
    Column(Modifier.fillMaxWidth().padding(top = 4.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        steps.forEach { step ->
            Row(
                Modifier.fillMaxWidth().clearAndSetSemantics {
                    contentDescription = listOfNotNull(step.label, step.state, step.detail).joinToString(", ")
                },
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.Top,
            ) {
                val color = when (step.state) {
                    "done" -> DoneGreen
                    "current" -> EnhancementTeal
                    else -> Muted
                }
                Box(Modifier.padding(top = 5.dp).size(8.dp).background(color, CircleShape))
                Column(Modifier.weight(1f)) {
                    Text(step.label, style = MaterialTheme.typography.bodyMedium, color = OnBg)
                    step.detail?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = Muted) }
                }
                val jobId = step.jobId
                if (jobId != null && onViewJob != null) {
                    TvTextButton(onClick = { onViewJob(jobId) }, compact = true) { Text("View job") }
                }
            }
        }
    }
}

/**
 * The player's one enhancement chip, shown only while an upgrade is pending.
 * Tapping opens the stage timeline and the server's reason.
 */
@Composable
internal fun EnhancementPendingChip(
    status: EnhancementStatus,
    modifier: Modifier = Modifier,
    /** The ring alone, at full touch size, where a word does not fit. */
    ringOnly: Boolean = false,
    /** Whether the stages are open, so the player's controls do not hide under them. */
    onOpenChange: (Boolean) -> Unit = {},
    onViewJob: ((String) -> Unit)? = null,
) {
    val word = status.chipWord ?: return
    var open by remember { mutableStateOf(false) }
    val reportOpen by rememberUpdatedState(onOpenChange)
    LaunchedEffect(open) { reportOpen(open) }
    DisposableEffect(Unit) { onDispose { reportOpen(false) } }
    val color = EnhancementTeal
    Box(modifier) {
        if (ringOnly) Box(
            Modifier.size(48.dp).clip(CircleShape).clickable { open = true }
                .clearAndSetSemantics { contentDescription = "Enhancement $word; show its stages" },
            contentAlignment = Alignment.Center,
        ) {
            Box(Modifier.size(16.dp).border(2.5.dp, color, CircleShape))
        } else Row(
            Modifier
                .clip(CircleShape)
                .tvFocusRing(CircleShape)
                .clickable { open = true }
                .background(color.copy(alpha = 0.12f), CircleShape)
                .border(0.5.dp, color.copy(alpha = 0.5f), CircleShape)
                .padding(horizontal = 7.dp, vertical = 3.dp)
                .clearAndSetSemantics { contentDescription = "Enhancement $word; show its stages" },
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            // A ring, not a filled dot: the upgrade is pending, not active.
            Box(Modifier.size(8.dp).border(1.5.dp, color, CircleShape))
            Text("Enhancement · $word", color = color, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.Bold)
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                StageList(enhancementTimeline(status), onViewJob?.let { go -> { id: String -> open = false; go(id) } })
                status.reason?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = Muted) }
            }
        }
    }
}

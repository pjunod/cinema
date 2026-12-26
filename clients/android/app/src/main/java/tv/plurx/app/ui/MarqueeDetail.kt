package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.detailMediaFacts
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor

/*
 * Marquee item detail (contract §6 `tv-detail` and `phone-detail`): the same
 * data and actions DetailContent already has, in the contract's order —
 * title, metadata line, quality pills, the existing actions (Play / Resume
 * first and primary), one selection line, synopsis — with episodes and the
 * technical Info section below, laid out by DetailContent.
 *
 * TV focus map (design reference §3):
 *   default    → Play / Resume (the existing DetailPrimaryActionButton
 *                requests it on Television)
 *   Left/Right → along the action row
 *   Down       → selection line → ratings / tags / offload controls when
 *                present → episodes (or editions / children) row by row →
 *                Info (versions and track pickers)
 *   Up         → reverses the same path; from the actions, the breadcrumb or
 *                Back control when shown, then the top tab pill
 *   Select on the selection line → scrolls Info fully into view and moves
 *                focus into its first picker
 *   Back       → the NavHost pops to the previous screen; the lazy column
 *                restores its scroll and the opener restores its card
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun MarqueeDetailHeader(
    detail: ItemDetail,
    best: MediaFileDto?,
    durationMs: Long?,
    annotations: ItemAnnotations?,
    side: Dp,
    formFactor: FormFactor,
    selection: String?,
    onSelection: () -> Unit,
    onOpenItem: (Long) -> Unit,
    onBack: () -> Unit,
    actions: @Composable () -> Unit,
    extras: @Composable () -> Unit,
) {
    val item = detail.item
    val television = formFactor == FormFactor.Television
    Box(Modifier.fillMaxWidth()) {
        // Artwork behind the title block, scrimmed into the page colour so no
        // text sits on unscrimmed artwork.
        (item.backdrop ?: item.poster)?.let { art ->
            Box(Modifier.fillMaxWidth().height(if (television) 300.dp else if (formFactor == FormFactor.Compact) 240.dp else 300.dp)) {
                NetworkImage(imageUrl(art), Modifier.fillMaxSize())
                Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(Bg.copy(alpha = 0.35f), Bg.copy(alpha = 0.85f), Bg))))
                if (television) Box(Modifier.fillMaxSize().background(Brush.horizontalGradient(listOf(Bg, Bg.copy(alpha = 0.6f), Bg.copy(alpha = 0f)))))
            }
        }
        Column(Modifier.fillMaxWidth()) {
            Box(Modifier.fillMaxWidth().height(if (television) 24.dp else 70.dp)) { if (!television) DetailBackButton(onBack) }
            Column(
                Modifier.fillMaxWidth().padding(horizontal = side).padding(top = if (item.backdrop ?: item.poster != null) (if (television) 72.dp else 110.dp) else 0.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (detail.ancestors.isNotEmpty()) AncestorBreadcrumb(detail.ancestors, onOpenItem)
                DetailTitle(item, titleLogoSize(formFactor)) {
                    Text(
                        item.title,
                        color = OnBg,
                        style = if (television) MaterialTheme.typography.headlineMedium.copy(fontSize = MaterialTheme.typography.headlineMedium.fontSize * 1.4f) else MaterialTheme.typography.headlineMedium,
                        fontWeight = FontWeight.Bold,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(metaLine(item, best?.duration_ms ?: durationMs), color = Muted, style = MaterialTheme.typography.bodyMedium)
                best?.let { file ->
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        detailMediaFacts(file).forEach { QualityPill(it, OnBg) }
                    }
                }
                Box(Modifier.padding(top = 4.dp)) { actions() }
                selection?.let { line -> MarqueeSelectionLine(line, television, onSelection) }
                item.overview?.takeIf { it.isNotBlank() }?.let {
                    Text(it, color = OnBg, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.widthIn(max = 760.dp))
                }
                annotations?.ratings?.takeIf { it.isNotEmpty() }?.let { ratings ->
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        ratings.forEach { RatingChip(it) }
                    }
                }
                extras()
            }
        }
    }
}

/** One control showing the current audio, subtitle and version; activating it opens the picker. */
@Composable
internal fun MarqueeSelectionLine(line: String, television: Boolean, onClick: () -> Unit) {
    val shape = MaterialTheme.shapes.medium
    Row(
        Modifier
            .then(if (television) Modifier else Modifier.fillMaxWidth())
            .heightIn(min = 48.dp)
            .tvFocusRing(shape, focusedScale = 1.02f)
            .background(SurfaceColor, shape)
            .border(1.dp, Outline, shape)
            .clickable(role = Role.Button, onClickLabel = "Change audio, subtitles or version", onClick = onClick)
            .semantics { contentDescription = "$line. Change audio, subtitles or version" }
            .padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(line, color = OnBg, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = if (television) Modifier else Modifier.weight(1f))
        Icon(Icons.Filled.ChevronRight, contentDescription = null, tint = Muted)
    }
}

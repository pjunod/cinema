package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.ui.components.MediaFactChip
import tv.plurx.app.ui.components.ItemArt
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.detailMediaFacts
import tv.plurx.app.ui.components.posterArt
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg

/*
 * The item page half folded (docs/clients/ANDROID-FOLDABLES.md §5), decided
 * by `detailTabletop`. Above the hinge the page holds still: artwork, title,
 * meta line and a short synopsis, with Back. Below it is the flat page's own
 * list, whose first item is [DetailTabletopBelow]: the primary action across
 * the width, the other actions, and the rest of the header, before the same
 * sections in the same order. Both themes and Meridian draw it alike, in their
 * own colours.
 *
 * Focus: Back is above the hinge; Down from it enters the list at the primary
 * action, and the list's order is the flat page's.
 */

/** The fade above the words, so they always sit on the scrim and the art never stops on a line. */
private val ScrimLead = 56.dp

/** The scrim's strength where the words start: 4.5:1 for muted text on the worst frame in either theme. */
private const val ScrimUnderWords = 0.9f

/**
 * The still upper half: the backdrop edge to edge (or the poster whole, or a
 * plain ground), Back on a scrim, and the title, meta line and synopsis over
 * the fade at its foot. The synopsis gives up lines before the title or the
 * meta line do; [onSynopsisClipped] says whether it was cut short.
 */
@Composable
internal fun DetailTabletopTop(
    item: Item,
    meta: String,
    side: Dp,
    onBack: () -> Unit,
    onSynopsisClipped: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val backdrop = ItemArt.of(item, wide = true, either = false)
    val poster = item.posterArt.takeIf { backdrop == null }
    val ground = Bg
    Box(modifier.background(ground)) {
        if (backdrop != null) {
            ItemArtwork(backdrop, Modifier.fillMaxSize())
            // Back's scrim: the arrow holds 3:1 over the brightest frame.
            Column(Modifier.fillMaxWidth()) {
                Box(Modifier.fillMaxWidth().windowInsetsTopHeight(WindowInsets.statusBars).background(ground.copy(alpha = 0.7f)))
                Box(Modifier.fillMaxWidth().height(72.dp).background(Brush.verticalGradient(listOf(ground.copy(alpha = 0.7f), ground.copy(alpha = 0f)))))
            }
        }
        Column(Modifier.fillMaxSize()) {
            Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
            Spacer(Modifier.height(64.dp))
            if (poster != null) {
                // The poster whole, never cropped or stretched to the width.
                ItemArtwork(
                    poster,
                    Modifier.weight(1f).fillMaxWidth().padding(bottom = 16.dp),
                    contentScale = ContentScale.Fit,
                )
            } else {
                Spacer(Modifier.weight(1f))
            }
            Column(
                Modifier
                    .fillMaxWidth()
                    .then(if (backdrop != null) Modifier.wordsScrim(ground) else Modifier)
                    .padding(start = side, end = side, bottom = 16.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                // Two lines of the name, so the synopsis keeps the room it has without a logo.
                DetailTitle(item, titleLogoSize(FormFactor.Compact)) {
                    Text(
                        item.title,
                        color = OnBg,
                        style = MaterialTheme.typography.headlineMedium.copy(fontSize = 32.sp, lineHeight = 38.sp),
                        fontWeight = FontWeight.Bold,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(meta, color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                item.overview?.takeIf { it.isNotBlank() }?.let { overview ->
                    Text(
                        overview,
                        color = OnBg,
                        style = MaterialTheme.typography.bodyMedium,
                        maxLines = 3,
                        overflow = TextOverflow.Ellipsis,
                        onTextLayout = { onSynopsisClipped(it.hasVisualOverflow) },
                        modifier = Modifier.weight(1f, fill = false).widthIn(max = 760.dp),
                    )
                }
            }
        }
        DetailBackButton(onBack, tint = OnBg)
    }
}

/**
 * The whole synopsis, when the one above the hinge was cut short: the list's
 * last item, after the episodes (or seasons) and the Info or Media section,
 * so it neither repeats the words in view nor pushes the episodes from under
 * the actions. Being last, it moves no companion-remote key's list index.
 */
@Composable
internal fun DetailTabletopSynopsis(overview: String, side: Dp) {
    Column(Modifier.fillMaxWidth().padding(start = side, end = side, top = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("About", style = MaterialTheme.typography.titleMedium)
        Text(overview, color = OnBg, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.widthIn(max = 760.dp))
    }
}

/** A scrim to the page colour behind the words, starting [ScrimLead] above them. */
private fun Modifier.wordsScrim(ground: androidx.compose.ui.graphics.Color) = drawWithCache {
    val lead = ScrimLead.toPx()
    val total = size.height + lead
    val brush = Brush.verticalGradient(
        0f to ground.copy(alpha = 0f),
        lead / total to ground.copy(alpha = ScrimUnderWords),
        1f to ground,
        startY = -lead,
        endY = size.height,
    )
    onDrawBehind { drawRect(brush, topLeft = Offset(0f, -lead), size = Size(size.width, total)) }
}

/**
 * The list's first item when half folded: the primary action across the
 * width with the others under it, then what the flat header shows besides
 * the artwork and the words above the hinge, in its order. A synopsis cut
 * short above the hinge is given whole at the list's end ([DetailTabletopSynopsis]).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun DetailTabletopBelow(
    detail: ItemDetail,
    best: MediaFileDto?,
    marquee: Boolean,
    side: Dp,
    annotations: ItemAnnotations?,
    selection: String?,
    onSelection: () -> Unit,
    onOpenItem: (Long) -> Unit,
    actions: @Composable () -> Unit,
    tags: @Composable () -> Unit,
    offload: @Composable () -> Unit,
    binge: @Composable () -> Unit = {},
) {
    val item = detail.item
    Column(Modifier.fillMaxWidth()) {
        // The actions bring their own 8 dp inset, level with the words above.
        Box(Modifier.padding(horizontal = side - 8.dp)) { actions() }
        Column(
            Modifier.fillMaxWidth().padding(start = side, end = side, top = 12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (detail.ancestors.isNotEmpty()) AncestorBreadcrumb(detail.ancestors, onOpenItem)
            best?.let { file ->
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    detailMediaFacts(file).forEach { if (marquee) QualityPill(it, OnBg) else MediaFactChip(it, ground = Bg) }
                }
                if (!marquee && item.isPlayableVideo) Text(englishAvailability(file), color = Muted, style = MaterialTheme.typography.bodySmall)
            }
            selection?.let { MarqueeSelectionLine(it, television = false, onClick = onSelection) }
            annotations?.ratings?.takeIf { it.isNotEmpty() }?.let { ratings ->
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    ratings.forEach { RatingChip(it) }
                }
            }
            tags()
            offload()
            binge()
        }
    }
}

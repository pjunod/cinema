package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.itemResolutionFact
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Surface as SurfaceColor

/*
 * The title Encore's Home leads with on a phone (a card) and on a tablet
 * (across the top of the page), ENCORE-DESIGN-CONTRACT.md §5.2 and §5.3.
 * HomeScreen owns the rows under it.
 */

/** Home's page: pulled down, it asks the server again. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EncoreTouchHome(refreshing: Boolean, onRefresh: () -> Unit, content: @Composable () -> Unit) {
    // Only a pull shows the indicator; the page also refreshes by itself.
    var pulled by remember { mutableStateOf(false) }
    LaunchedEffect(refreshing) { if (!refreshing) pulled = false }
    val scroll = rememberScrollState()
    PullToRefreshBox(isRefreshing = pulled, onRefresh = { pulled = true; onRefresh() }, modifier = Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize().verticalScroll(scroll).padding(bottom = 16.dp + encoreCovered())) { content() }
        if (currentFormFactor() == FormFactor.Expanded) EncoreStatusShade(scrolled = scroll.value > 0)
    }
}

/** [facts] reads the title's file for its full pills, which only the wide form has room for. */
@Composable
internal fun EncoreTouchFeature(feature: EncoreFeature, onPlay: () -> Unit, onDetails: () -> Unit, facts: suspend (Long) -> List<MediaFact>?) {
    val item = feature.item
    val resumes = (item.watch?.position_ms ?: 0L) > 3_000
    @Composable fun play(modifier: Modifier) = EncoreButton(
        if (resumes) "Resume" else "Play", onPlay, icon = Icons.Filled.PlayArrow, primary = true,
        modifier = modifier.remoteAction("home:feature:$FEATURE_PLAY", if (resumes) "Resume" else "Play") { onPlay(); RemoteOutcome.Applied },
    )
    @Composable fun details(modifier: Modifier) = EncoreButton("Details", onDetails, modifier.remoteAction("home:feature:$FEATURE_DETAILS", "Details") { onDetails(); RemoteOutcome.Applied })
    @Composable fun Eyebrow() = Text(feature.eyebrow, color = OnBg, fontSize = 12.sp, letterSpacing = 0.1.em, fontWeight = FontWeight.SemiBold, maxLines = 1)
    val art = item.wideArt
    if (currentFormFactor() == FormFactor.Compact) {
        Column(Modifier.padding(horizontal = pageSide()).padding(bottom = 8.dp).fillMaxWidth().clip(encoreCorner()).background(SurfaceColor).testTag("encore-feature")) {
            Box(Modifier.fillMaxWidth().aspectRatio(380f / 214f).clickable(onClickLabel = "Details", onClick = onDetails)) {
                ItemArtwork(art, Modifier.fillMaxSize())
                Box(Modifier.fillMaxSize().background(Brush.verticalGradient(0.3f to SurfaceColor.copy(alpha = 0f), 0.72f to SurfaceColor.copy(alpha = 0.82f), 1f to SurfaceColor)))
                Column(Modifier.align(Alignment.BottomStart).padding(horizontal = 16.dp, vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Eyebrow()
                    EncoreHeadline(item.show_title ?: item.title, 28)
                }
            }
            Column(Modifier.padding(start = 16.dp, end = 16.dp, top = 4.dp, bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(if (feature.inProgress) encoreContinueCaption(item) else encoreMeta(item), color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                item.shared?.let { EncoreFrom(it.serverName) }
                encoreProgressFraction(item)?.let { EncoreTrack(it, Modifier.fillMaxWidth()) }
                Row(Modifier.padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) { play(Modifier.weight(1f)); details(Modifier.weight(1f)) }
            }
        }
        return
    }
    val pills by produceState(listOfNotNull(itemResolutionFact(item.resolution)), item.id) {
        catchingUnlessCancelled { facts(item.id) }.getOrNull()?.let { value = it }
    }
    Box(Modifier.fillMaxWidth().testTag("encore-feature")) {
        val top = (androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp.dp * 0.135f).coerceIn(44.dp, 134.dp)
        EncoreBackdrop(art, Modifier.matchParentSize(), fadeTop = true)
        Column(
            Modifier.windowInsetsPadding(WindowInsets.statusBars).padding(horizontal = pageSide()).padding(top = top, bottom = 28.dp).widthIn(max = 560.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Eyebrow()
            EncoreHeadline(item.show_title ?: item.title, 52)
            encoreEpisodeLine(item)?.let { Text(it, color = OnBg, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            Text(encoreMeta(item), color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (pills.isNotEmpty() || item.shared != null) EncoreFactsLine("", pills, from = item.shared?.serverName)
            encoreProgressFraction(item)?.let { EncoreProgress(it, encoreRemaining(item), Modifier.padding(top = 12.dp)) }
            Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) { play(Modifier.width(184.dp)); details(Modifier.width(128.dp)) }
        }
    }
}

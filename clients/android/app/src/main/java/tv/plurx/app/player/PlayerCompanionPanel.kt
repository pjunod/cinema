package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import tv.plurx.app.data.Item
import tv.plurx.app.ui.AppViewModel
import tv.plurx.app.ui.PlaybackTarget
import tv.plurx.app.ui.catchingUnlessCancelled
import tv.plurx.app.ui.compactRuntimeLabel
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.theme.VideoChrome

/** The season the playing episode belongs to, in order; empty for anything else. */
internal data class CompanionSeason(val title: String, val episodes: List<Item>)

/**
 * What the panel's right-hand column shows: the season while it is known,
 * otherwise the overview the player already has, so it is never empty.
 */
internal sealed interface CompanionContent {
    data class Season(val season: CompanionSeason) : CompanionContent
    data class About(val heading: String, val context: String?, val overview: String?) : CompanionContent
}

internal fun companionContent(
    season: CompanionSeason?,
    heading: String,
    context: String?,
    overview: String?,
): CompanionContent =
    if (season != null && season.episodes.isNotEmpty()) CompanionContent.Season(season)
    else CompanionContent.About(heading, context, overview?.trim()?.takeIf { it.isNotEmpty() })

/** "Playing · 29 min left" for the episode on screen, its runtime for the others. */
internal fun companionEpisodeLine(episode: Item, playing: Boolean, positionMs: Long, durationMs: Long): String? = when {
    playing && durationMs > 0 -> "Playing · ${((durationMs - positionMs).coerceAtLeast(0) / 60_000).coerceAtLeast(1)} min left"
    playing -> "Playing"
    else -> episode.runtime_ms?.takeIf { it > 0 }?.let(::compactRuntimeLabel)
}

/**
 * The right-hand column of the companion panel. Loads the season once per
 * item through the same item-detail reads the next-episode lookup makes; a
 * film, an audiobook or a failed read falls back to the overview.
 */
@Composable
internal fun PlayerCompanionPanel(
    vm: AppViewModel,
    itemId: Long,
    heading: String,
    context: String?,
    overview: String?,
    positionMs: Long,
    durationMs: Long,
    onHide: () -> Unit,
    onPlayEpisode: (PlaybackTarget) -> Unit,
    modifier: Modifier = Modifier,
) {
    val season by produceState<CompanionSeason?>(null, itemId) {
        value = catchingUnlessCancelled {
            val current = vm.itemDetail(itemId)
            val parent = current.ancestors.lastOrNull()?.takeIf { current.item.kind == "episode" }
            parent?.let { seasonItem ->
                CompanionSeason(seasonItem.title, vm.itemDetail(seasonItem.id).children.filter { it.kind == "episode" })
            }
        }.getOrNull()
    }
    val scope = rememberCoroutineScope()
    var starting by remember(itemId) { mutableStateOf<Long?>(null) }
    CompanionPanelBody(
        content = companionContent(season, heading, context, overview),
        itemId = itemId,
        positionMs = positionMs,
        durationMs = durationMs,
        starting = starting,
        onHide = onHide,
        onEpisode = { episode ->
            starting = episode.id
            scope.launch {
                val target = try {
                    catchingUnlessCancelled { vm.episodePlayback(episode) }.getOrNull()
                } finally {
                    starting = null
                }
                target?.let { onPlayEpisode(it.playback) }
            }
        },
        modifier = modifier,
    )
}

/** The panel as drawn, from values alone. */
@Composable
internal fun CompanionPanelBody(
    content: CompanionContent,
    itemId: Long,
    positionMs: Long,
    durationMs: Long,
    starting: Long?,
    onHide: () -> Unit,
    onEpisode: (Item) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = VideoChrome
    Column(modifier.background(colors.background)) {
        Row(
            Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                when (content) {
                    is CompanionContent.Season -> content.season.title
                    is CompanionContent.About -> "About"
                },
                color = colors.text,
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.weight(1f),
            )
            TvIconButton(onClick = onHide) {
                Icon(Icons.Filled.KeyboardArrowDown, contentDescription = "Hide panel", tint = colors.text)
            }
        }
        when (content) {
            is CompanionContent.Season -> {
                // Open on the episode that is playing, not on episode 1.
                val playingIndex = content.season.episodes.indexOfFirst { it.id == itemId }.coerceAtLeast(0)
                val listState = androidx.compose.runtime.remember(content.season, itemId) {
                    androidx.compose.foundation.lazy.LazyListState(firstVisibleItemIndex = (playingIndex - 1).coerceAtLeast(0))
                }
                LazyColumn(Modifier.fillMaxSize(), state = listState) {
                    items(content.season.episodes, key = { it.id }) { episode ->
                        val playing = episode.id == itemId
                        CompanionEpisodeRow(
                            episode = episode,
                            line = companionEpisodeLine(episode, playing, positionMs, durationMs),
                            playing = playing,
                            starting = starting == episode.id,
                            onClick = { if (!playing && starting == null) onEpisode(episode) },
                        )
                    }
                }
            }
            is CompanionContent.About -> Column(
                Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // The transport's heading already names the title and its
                // date, so they are repeated only when there is no overview.
                content.overview?.let { Text(it, color = colors.text, style = MaterialTheme.typography.bodyMedium) } ?: run {
                    Text(content.heading, color = colors.text, style = MaterialTheme.typography.titleMedium)
                    content.context?.let { Text(it, color = colors.muted, style = MaterialTheme.typography.bodyMedium) }
                }
            }
        }
    }
}

@Composable
private fun CompanionEpisodeRow(
    episode: Item,
    line: String?,
    playing: Boolean,
    starting: Boolean,
    onClick: () -> Unit,
) {
    val colors = VideoChrome
    Row(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp)
            .clip(MaterialTheme.shapes.medium)
            .background(if (playing) colors.surface else androidx.compose.ui.graphics.Color.Transparent)
            .clickable(enabled = !playing && !starting, onClick = onClick)
            .semantics {
                role = Role.Button
                if (playing) stateDescription = "Playing"
            }
            .padding(8.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(112.dp).aspectRatio(16f / 9f).clip(MaterialTheme.shapes.small).background(colors.surfaceHigh)) {
            NetworkImage(imageUrl(episode.backdrop ?: episode.poster), Modifier.fillMaxSize())
        }
        Column(Modifier.weight(1f)) {
            Text(
                if (episode.episode_number != null) "${episode.episode_number}. ${episode.title}" else episode.title,
                color = if (playing) colors.accent else colors.text,
                style = MaterialTheme.typography.titleMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            line?.let { Text(it, color = colors.muted, style = MaterialTheme.typography.labelMedium) }
        }
        if (starting) CircularProgressIndicator(Modifier.size(20.dp), color = colors.accent, strokeWidth = 2.dp)
    }
}

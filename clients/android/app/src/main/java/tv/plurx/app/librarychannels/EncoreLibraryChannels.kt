package tv.plurx.app.librarychannels

import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.StarBorder
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.livetv.EncoreChannelRow
import tv.plurx.app.livetv.EncoreLiveTvHeader
import tv.plurx.app.livetv.EncoreWatchFrame
import tv.plurx.app.livetv.LiveTvProgramme
import tv.plurx.app.livetv.encoreAiringLine
import tv.plurx.app.livetv.liveTvTime
import tv.plurx.app.ui.ClearOfEdge
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.encoreDuration

/**
 * The server's own channels as a view of Live TV on Encore's television: On
 * now's page, with these channels in it. Making and editing one stays on a
 * phone, a tablet and the web. Focus map: ENCORE-TV-FOCUS-MAPS.md §1, "Live
 * TV's Channels".
 */
@Composable
internal fun EncoreLibraryChannels(controller: LibraryChannelPlayer, state: LibraryChannelPlayerState, onWatchFromStart: (Long, Long, String) -> Unit) {
    val switcher = LocalLiveTvSwitcher.current
    val viewFocus = remember { FocusRequester() }
    val rowFocus = remember { FocusRequester() }
    val firstAction = remember { FocusRequester() }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(10_000); now = System.currentTimeMillis() } }
    fun onNow(id: String) = state.programmes.firstOrNull { it.channel_id == id && it.starts_at_ms <= now && now < it.ends_at_ms }

    // The page opens on the channel being watched, or the one it was left on.
    var focusedId by rememberSaveable { mutableStateOf<String?>(null) }
    val target = (state.channels.firstOrNull { it.id == focusedId } ?: state.watching ?: state.channels.firstOrNull())?.id
    val rows = rememberLazyListState()
    var arrived by remember { mutableStateOf(false) }
    LaunchedEffect(state.channels.isEmpty()) {
        if (!arrived) state.channels.indexOfFirst { it.id == target }.takeIf { it > 0 }?.let { rows.scrollToItem(it - 1) }
    }
    RequestInitialFocus(if (state.channels.isEmpty()) viewFocus else rowFocus, enabled = !arrived, token = state.channels.isEmpty(), reinforce = false) {
        if (state.channels.isNotEmpty()) arrived = true
    }

    Column(Modifier.fillMaxSize().padding(horizontal = EncoreTvEdge)) {
        EncoreLiveTvHeader(
            LiveTvView.Channels, { switcher?.onView?.invoke(it) }, viewFocus = viewFocus,
            status = if (state.watching != null || state.channels.isEmpty()) state.message else "${state.channels.size} channels from this server",
        )
        Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
            val watching = state.watching
            val shown = watching ?: state.channels.firstOrNull { it.id == target }
            val programme = shown?.let { onNow(it.id) }
            EncoreWatchFrame(
                picture = {
                    if (watching != null) LibraryChannelPicture(controller)
                    else if (state.channels.isNotEmpty()) Text("Choose a channel to join its schedule.", color = Color.White, fontSize = 15.sp, textAlign = TextAlign.Center)
                },
                title = (if (watching != null) state.title else null) ?: programme?.title ?: shown?.name ?: "Channels",
                line = shown?.let { encoreAiringLine(it.name, programme?.asAiring(), now / 1000) }.orEmpty(),
                modifier = Modifier.width(520.dp),
            ) {
                val first = Modifier.focusRequester(firstAction)
                if (watching != null) {
                    EncoreButton(if (state.paused) "Resume live" else "Pause", controller::togglePause, first, compact = true)
                    state.resolved?.let { resolved ->
                        EncoreButton("From start", { controller.stop(); onWatchFromStart(resolved.item_id, resolved.file_id, watching.id) }, compact = true)
                    }
                    EncoreButton("Stop", { controller.stop() }, compact = true)
                } else if (shown?.enabled == true) EncoreButton("Watch", { controller.tune(shown) }, first, compact = true)
                shown?.let {
                    EncoreChip(
                        null, { controller.setFavourite(it) }, selected = it.favourite, icon = if (it.favourite) Icons.Filled.Star else Icons.Filled.StarBorder,
                        description = if (it.favourite) "Remove from favorites" else "Add to favorites",
                    )
                }
            }
            ClearOfEdge {
                LazyColumn(
                    Modifier.weight(1f)
                        .focusProperties {
                            onEnter = { if (requestedFocusDirection == FocusDirection.Right) runCatching { rowFocus.requestFocus() } }
                            onExit = { if (requestedFocusDirection == FocusDirection.Left) runCatching { firstAction.requestFocus() } }
                        }
                        .focusGroup(),
                    state = rows, verticalArrangement = Arrangement.spacedBy(5.dp), contentPadding = PaddingValues(bottom = EncoreTvBottom),
                ) {
                    items(state.channels, key = { it.id }) { channel ->
                        val airing = onNow(channel.id)
                        val next = state.programmes.firstOrNull { it.channel_id == channel.id && it.starts_at_ms > now }
                        EncoreChannelRow(
                            name = channel.name,
                            programme = when {
                                !channel.enabled -> "Switched off"
                                airing != null -> airing.title
                                next != null -> "${next.title} at ${liveTvTime(next.starts_at_ms / 1000)}"
                                else -> "Nothing scheduled"
                            },
                            progress = airing?.let { (now - it.starts_at_ms).toFloat() / (it.ends_at_ms - it.starts_at_ms).coerceAtLeast(1) },
                            left = airing?.let { "${encoreDuration(it.ends_at_ms - now)} left" },
                            watching = watching?.id == channel.id, favorite = channel.favourite, enabled = channel.enabled,
                            onSelect = { controller.tune(channel) },
                            modifier = Modifier.onFocusChanged { if (it.isFocused) focusedId = channel.id }
                                .then(if (channel.id == target) Modifier.focusRequester(rowFocus) else Modifier),
                        )
                    }
                }
            }
        }
    }
}

private fun LibraryChannelProgramme.asAiring() = LiveTvProgramme(starts_at_ms / 1000, ends_at_ms / 1000, title)

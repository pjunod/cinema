package tv.plurx.app.librarychannels

import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Replay
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.StarBorder
import androidx.compose.material.icons.filled.VideoLibrary
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.livetv.EncoreChannelRow
import tv.plurx.app.livetv.EncoreLiveTvHeader
import tv.plurx.app.livetv.EncoreWatchPicture
import tv.plurx.app.livetv.LiveTvProgramme
import tv.plurx.app.livetv.encoreAiringLine
import tv.plurx.app.livetv.liveTvTime
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.ClearOfEdge
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreEpisodeNumber
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.ui.QualityPill

private const val STEADY_MESSAGE = "Following live · seeking and watch history are off"

/** Whether a channel can be joined, and if not, what its row says. */
internal fun channelUnready(channel: LibraryChannel, onNow: LibraryChannelProgramme?, next: LibraryChannelProgramme?): String? = when {
    !channel.enabled -> "Switched off"
    onNow == null && next == null && channel.active_generation_id == null ->
        if (channel.build_state == "failed") "Nothing scheduled" else "Getting ready"
    else -> null
}

/** A channel row's second line. */
internal fun channelRowLine(channel: LibraryChannel, onNow: LibraryChannelProgramme?, next: LibraryChannelProgramme?, detail: ItemDetail?): String =
    channelUnready(channel, onNow, next) ?: when {
        onNow != null -> detail?.item?.takeIf { it.id == onNow.item_id }?.let { item ->
            item.show_title?.let { show -> listOfNotNull(show, encoreEpisodeNumber(item)).joinToString(" · ") }
        } ?: onNow.title
        next != null -> "${next.title} at ${liveTvTime(next.starts_at_ms / 1000)}"
        else -> "Nothing scheduled"
    }

/** The server's own words for why a start was refused, without its codes; null when it gave none. */
internal fun channelFailureReason(message: String): String? {
    val said = Regex("""^(.*) \((?:[a-z0-9_]+, )?HTTP \d+\)$""").find(message)?.groupValues?.get(1)?.trim()
    if (said.isNullOrEmpty() || said.startsWith("The scheduled programme could not start")) return null
    return said.replaceFirstChar { it.uppercase() }.let { if (it.last() in ".!?") it else "$it." }
}

private class Attempt(val channel: LibraryChannel)
private class Failure(val channel: LibraryChannel, val reason: String?)

/**
 * The server's own channels as a view of Live TV on Encore's television: On
 * now's page, with these channels in it. Making and editing one stays on a
 * phone, a tablet and the web. Focus map: ENCORE-TV-FOCUS-MAPS.md §1, "Live
 * TV's Channels".
 */
@Composable
internal fun EncoreLibraryChannels(
    controller: LibraryChannelPlayer,
    state: LibraryChannelPlayerState,
    onWatchFromStart: (Long, Long, String) -> Unit,
    /** A programme's own title page facts: its artwork and quality. */
    detail: suspend (Long) -> ItemDetail,
    onOpenTitle: ((Long) -> Unit)? = null,
    /** The guide of these channels. The View chip is offered once there is one. */
    onGuide: (() -> Unit)? = null,
    /** The channel full screen. Until there is one, its place holds Pause. */
    onFullscreen: (() -> Unit)? = null,
) {
    val switcher = LocalLiveTvSwitcher.current
    val viewFocus = remember { FocusRequester() }
    val rowFocus = remember { FocusRequester() }
    val firstAction = remember { FocusRequester() }
    val retryFocus = remember { FocusRequester() }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(10_000); now = System.currentTimeMillis() } }
    fun onNow(id: String) = state.programmes.firstOrNull { it.channel_id == id && it.starts_at_ms <= now && now < it.ends_at_ms }
    fun next(id: String) = state.programmes.firstOrNull { it.channel_id == id && it.starts_at_ms > now }
    fun unready(channel: LibraryChannel) = channelUnready(channel, onNow(channel.id), next(channel.id))

    var favoritesOnly by rememberSaveable { mutableStateOf(false) }
    var moreOpen by remember { mutableStateOf(false) }
    val listed = if (favoritesOnly) state.channels.filter { it.favourite } else state.channels
    val loading = state.channels.isEmpty() && state.message == LibraryChannelPlayerState().message
    val empty = state.channels.isEmpty() && state.message.startsWith("No Library channels yet")

    // A start that did not happen is said in the picture's place.
    var attempt by remember { mutableStateOf<Attempt?>(null) }
    var failure by remember { mutableStateOf<Failure?>(null) }
    fun tune(channel: LibraryChannel) {
        failure = null
        controller.tune(channel)
        attempt = Attempt(channel)
    }
    LaunchedEffect(attempt) {
        val tried = attempt ?: return@LaunchedEffect
        val done = controller.state.first { !it.busy }
        attempt = null
        if (done.watching?.id == tried.channel.id) return@LaunchedEffect
        failure = Failure(tried.channel, channelFailureReason(done.message))
        // What was playing has lost its place on the schedule to this attempt.
        if (done.watching != null) controller.stop()
    }
    DisposableEffect(controller) {
        val listener = object : Player.Listener {
            override fun onPlayerError(error: PlaybackException) {
                failure = controller.state.value.watching?.let { Failure(it, null) }
            }
        }
        controller.player.addListener(listener)
        onDispose { controller.player.removeListener(listener) }
    }
    // A later programme that plays takes the failure with it.
    LaunchedEffect(state.resolved?.occurrence, state.watching?.id) {
        if (state.watching != null && !state.busy && controller.player.playerError == null) failure = null
    }

    // The page opens on the channel being watched, or the one it was left on.
    var focusedId by rememberSaveable { mutableStateOf<String?>(null) }
    val target = (listed.firstOrNull { it.id == focusedId } ?: listed.firstOrNull { it.id == state.watching?.id }
        ?: listed.firstOrNull { unready(it) == null } ?: listed.firstOrNull())?.id
    val rows = rememberLazyListState()
    var arrived by remember { mutableStateOf(false) }
    LaunchedEffect(state.channels.isEmpty()) {
        if (!arrived) listed.indexOfFirst { it.id == target }.takeIf { it > 0 }?.let { rows.scrollToItem(it - 1) }
    }
    RequestInitialFocus(if (listed.isEmpty()) viewFocus else rowFocus, enabled = !arrived, token = listed.isEmpty(), reinforce = false) {
        if (listed.isNotEmpty()) arrived = true
    }
    RequestInitialFocus(retryFocus, enabled = failure != null, token = failure, reinforce = false) {}

    // Only the channel in focus and the one playing are asked about, once each.
    val details = remember { mutableStateMapOf<Long, ItemDetail>() }
    val watching = state.watching
    val shown = watching ?: listed.firstOrNull { it.id == target }
    val programme = shown?.let { onNow(it.id) }
    val playingItem = state.resolved?.item_id ?: watching?.let { onNow(it.id)?.item_id }
    val focusedItem = target?.let { onNow(it)?.item_id }
    LaunchedEffect(playingItem, focusedItem) {
        suspend fun ask(id: Long?) {
            if (id == null || id in details) return
            try { details[id] = detail(id) } catch (cancelled: CancellationException) { throw cancelled } catch (_: Exception) {}
        }
        ask(playingItem)
        // A list being scrolled through is not asked about row by row.
        delay(250)
        ask(focusedItem)
    }
    val count = "${state.channels.size} ${if (state.channels.size == 1) "channel" else "channels"}"
    val status = when {
        loading -> ""
        empty -> "No channels"
        state.channels.isEmpty() -> state.message
        failure != null || state.message == STEADY_MESSAGE || state.message == scheduledChannels(state.channels.size) ||
            state.message == LibraryChannelPlayerState().message -> count
        else -> state.message
    }

    if (moreOpen) {
        val choices = buildList {
            fun add(key: String, label: String, act: () -> Unit) = add(RemoteChoice(key, label) { act(); RemoteOutcome.Applied })
            if (watching != null) add("stop", "Stop") { moreOpen = false; controller.stop() }
            add("refresh", "Refresh channels") { moreOpen = false; controller.refresh() }
        }
        EncorePanel("Channels", listOf(EncorePanelTab("Channels", choices)), onClose = { moreOpen = false })
    }

    Column(Modifier.fillMaxSize().padding(horizontal = EncoreTvEdge)) {
        EncoreLiveTvHeader(LiveTvView.Channels, { switcher?.onView?.invoke(it) }, viewFocus = viewFocus, status = status) {
            if (state.channels.isNotEmpty()) {
                onGuide?.let { EncoreChip("View", it, value = "On now") }
                EncoreChip(
                    "Favorites", { favoritesOnly = !favoritesOnly }, selected = favoritesOnly,
                    icon = if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder,
                )
                EncoreChip(null, { moreOpen = true }, icon = Icons.Filled.MoreHoriz, description = "More")
            }
        }
        when {
            loading -> ChannelSkeleton()
            empty -> NoChannels()
            state.channels.isEmpty() -> Column(
                Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
            ) { EncoreButton("Try again", controller::refresh, icon = Icons.Filled.Refresh) }
            else -> Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                // Search by position finds no row beside a control that stands below the last of them.
                val toList = if (listed.isEmpty()) FocusRequester.Default else rowFocus
                Column(Modifier.width(472.dp)) {
                    val failed = failure
                    EncoreWatchPicture {
                        when {
                            failed != null -> CannotPlay(
                                failed, onNow(failed.channel.id), next(failed.channel.id), retryFocus,
                                onRetry = { tune(failed.channel); runCatching { rowFocus.requestFocus() } },
                                onOpen = onOpenTitle, toList = toList,
                            )
                            watching != null -> LibraryChannelPicture(controller)
                            else -> Text("Choose a channel to join its schedule.", color = Color.White, fontSize = 15.sp, textAlign = TextAlign.Center)
                        }
                    }
                    if (failed == null && shown != null) {
                        val why = unready(shown)
                        val facts = programme?.let { details[it.item_id] }
                        ChannelCaption(
                            title = (if (watching != null) state.title else null) ?: programme?.title ?: shown.name,
                            facts = facts?.files?.firstOrNull { it.id == programme?.file_id }?.let(::qualityFacts).orEmpty(),
                            next = next(shown.id).takeIf { why == null },
                            line = why?.let { "${shown.name} · $it" } ?: encoreAiringLine(shown.name, programme?.asAiring(), now / 1000),
                        )
                        Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            // One button throughout, so focus stays on it as what it does changes.
                            if (watching != null || why == null) EncoreButton(
                                when {
                                    watching == null -> "Watch"
                                    onFullscreen != null -> "Full screen"
                                    state.paused -> "Resume live"
                                    else -> "Pause"
                                },
                                {
                                    when {
                                        watching == null -> tune(shown)
                                        onFullscreen != null -> onFullscreen()
                                        else -> controller.togglePause()
                                    }
                                },
                                Modifier.focusRequester(firstAction), icon = if (watching != null && onFullscreen == null && !state.paused) Icons.Filled.Pause else Icons.Filled.PlayArrow, compact = true,
                            )
                            val resolved = state.resolved
                            if (watching != null && resolved != null) EncoreButton(
                                "Watch from start", { controller.stop(); onWatchFromStart(resolved.item_id, resolved.file_id, watching.id) },
                                icon = Icons.Filled.Replay, compact = true,
                            )
                            EncoreButton(
                                if (shown.favourite) "Favorited" else "Favorite", { controller.setFavourite(shown) },
                                Modifier.focusProperties { right = toList },
                                icon = if (shown.favourite) Icons.Filled.Star else Icons.Filled.StarBorder, compact = true,
                            )
                        }
                    }
                }
                ClearOfEdge {
                    if (listed.isEmpty()) Text("No favorite channels yet.", color = Muted, fontSize = 14.sp, modifier = Modifier.weight(1f))
                    else LazyColumn(
                        Modifier.weight(1f)
                            .focusProperties {
                                onEnter = {
                                    if (requestedFocusDirection == FocusDirection.Right || requestedFocusDirection == FocusDirection.Down) runCatching { rowFocus.requestFocus() }
                                }
                                onExit = {
                                    if (requestedFocusDirection == FocusDirection.Left) runCatching { (if (failure != null) retryFocus else firstAction).requestFocus() }
                                }
                            }
                            .focusGroup(),
                        state = rows, verticalArrangement = Arrangement.spacedBy(5.dp),
                        contentPadding = PaddingValues(top = 1.dp, end = 6.dp, bottom = EncoreTvBottom),
                    ) {
                        items(listed, key = { it.id }) { channel ->
                            val airing = onNow(channel.id)
                            val coming = next(channel.id)
                            val why = channelUnready(channel, airing, coming)
                            // Only rows that have been in focus or playing have facts.
                            val known = airing?.let { details[it.item_id] }
                            val playing = airing?.takeIf { why == null }
                            EncoreChannelRow(
                                name = channel.name,
                                programme = channelRowLine(channel, airing, coming, known),
                                progress = playing?.let { (now - it.starts_at_ms).toFloat() / (it.ends_at_ms - it.starts_at_ms).coerceAtLeast(1) },
                                left = playing?.let { "${encoreDuration(it.ends_at_ms - now)} left" },
                                watching = (failure?.channel ?: watching)?.id == channel.id, favorite = channel.favourite,
                                // A row that cannot be joined is still reached, and says why.
                                enabled = true, leftBesideProgramme = true,
                                onSelect = { if (why != "Switched off" && why != "Getting ready") tune(channel) },
                                thumbnail = {
                                    val art = known?.item?.let { it.poster ?: it.backdrop }
                                    if (art != null) NetworkImage(imageUrl(art), Modifier.fillMaxSize())
                                    else Box(Modifier.fillMaxSize().background(SurfaceHi))
                                },
                                modifier = Modifier.onFocusChanged { if (it.isFocused) focusedId = channel.id }
                                    .then(if (why == "Switched off" || why == "Getting ready") Modifier.semantics { disabled() } else Modifier)
                                    .then(if (channel.id == target) Modifier.focusRequester(rowFocus) else Modifier),
                            )
                        }
                    }
                }
            }
        }
    }
}

/** The programme's name and quality, what follows it, and whose it is. */
@Composable
private fun ChannelCaption(title: String, facts: List<MediaFact>, next: LibraryChannelProgramme?, line: String) {
    Column(Modifier.fillMaxWidth().padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(1.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    title, color = OnBg, fontSize = 17.sp, lineHeight = 21.sp, fontWeight = FontWeight.SemiBold, maxLines = 1,
                    overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false).padding(end = 6.dp),
                )
                facts.take(3).forEach { QualityPill(it, OnBg) }
            }
            next?.let {
                Text("Next ${liveTvTime(it.starts_at_ms / 1000)}", color = Muted, fontSize = 12.sp, maxLines = 1)
                Text(it.title, color = OnBg, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 160.dp))
            }
        }
        Text(line, color = Muted, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun CannotPlay(
    failure: Failure,
    programme: LibraryChannelProgramme?,
    next: LibraryChannelProgramme?,
    focus: FocusRequester,
    onRetry: () -> Unit,
    onOpen: ((Long) -> Unit)?,
    toList: FocusRequester,
) {
    val title = programme?.title ?: failure.channel.name
    Column(
        Modifier.padding(horizontal = 32.dp), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.Filled.Warning, contentDescription = null, tint = Color.White, modifier = Modifier.size(24.dp))
        Text("Couldn't play $title", color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center)
        listOfNotNull(
            failure.reason,
            next?.let { "${failure.channel.name} moves on to ${it.title} at ${liveTvTime(it.starts_at_ms / 1000)}." },
        ).joinToString(" ").takeIf { it.isNotEmpty() }?.let {
            // The picture's place is black in every theme.
            Text(it, color = Color.White.copy(alpha = 0.7f), fontSize = 13.sp, lineHeight = 17.sp, textAlign = TextAlign.Center)
        }
        Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val opens = onOpen != null && programme != null
            EncoreButton(
                "Try again", onRetry,
                Modifier.focusRequester(focus).focusProperties { down = toList; if (!opens) right = toList },
                icon = Icons.Filled.Refresh, compact = true,
            )
            if (onOpen != null && programme != null) EncoreButton(
                "Open $title", { onOpen(programme.item_id) }, Modifier.focusProperties { down = toList; right = toList }, compact = true,
            )
        }
    }
}

/** Where the picture and the rows will stand. */
@Composable
private fun ChannelSkeleton() {
    Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
        Box(Modifier.width(472.dp).aspectRatio(16f / 9f).clip(MaterialTheme.shapes.small).background(SurfaceColor))
        Column(Modifier.weight(1f).padding(end = 6.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) {
            repeat(6) {
                Row(
                    Modifier.fillMaxWidth().height(56.dp).clip(MaterialTheme.shapes.small).background(SurfaceColor).padding(horizontal = 6.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Box(Modifier.size(31.dp, 46.dp).clip(MaterialTheme.shapes.small).background(SurfaceHi))
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Box(Modifier.size(150.dp, 9.dp).background(SurfaceHi, CircleShape))
                        Box(Modifier.size(220.dp, 9.dp).background(SurfaceHi, CircleShape))
                    }
                }
            }
        }
    }
}

/** A television cannot make a channel, so this says where one is made. */
@Composable
private fun NoChannels() {
    Column(
        Modifier.fillMaxSize().padding(bottom = 80.dp), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically),
    ) {
        Box(Modifier.size(44.dp).background(SurfaceHi, CircleShape), contentAlignment = Alignment.Center) {
            Icon(Icons.Filled.VideoLibrary, contentDescription = null, tint = OnBg, modifier = Modifier.size(22.dp))
        }
        Text("No channels yet", color = OnBg, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
        Text(
            "A channel plays titles from your library on a schedule, like television. Make one on your phone, your tablet or the web and it appears here.",
            color = Muted, fontSize = 13.sp, lineHeight = 18.sp, textAlign = TextAlign.Center, modifier = Modifier.width(420.dp),
        )
    }
}

private fun LibraryChannelProgramme.asAiring() = LiveTvProgramme(starts_at_ms / 1000, ends_at_ms / 1000, title)

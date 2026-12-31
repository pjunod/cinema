package tv.plurx.app.librarychannels

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.Info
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
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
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
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.livetv.EncoreChannelRow
import tv.plurx.app.livetv.EncoreControl
import tv.plurx.app.livetv.EncoreControlRow
import tv.plurx.app.livetv.EncoreLiveBadge
import tv.plurx.app.livetv.EncoreLiveTvHeader
import tv.plurx.app.livetv.EncoreLiveTvSegments
import tv.plurx.app.livetv.EncorePictureTitle
import tv.plurx.app.livetv.EncoreUpNext
import tv.plurx.app.livetv.EncoreWatchPicture
import tv.plurx.app.livetv.LiveTvGridMetrics
import tv.plurx.app.livetv.LiveTvGuide
import tv.plurx.app.livetv.LiveTvGuideChannel
import tv.plurx.app.livetv.LiveTvMobileSchedule
import tv.plurx.app.livetv.LiveTvInputPolicy
import tv.plurx.app.livetv.LiveTvProgramme
import tv.plurx.app.livetv.encoreAiringLine
import tv.plurx.app.livetv.encoreGuideDimensions
import tv.plurx.app.livetv.liveTvTime
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.ClearOfEdge
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncoreIconButton
import tv.plurx.app.ui.EncoreMessage
import tv.plurx.app.ui.EncorePageTitle
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreSegments
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.QualityPill
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.encoreContainer
import tv.plurx.app.ui.encoreCorner
import tv.plurx.app.ui.encoreCovered
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreEpisodeNumber
import tv.plurx.app.ui.encorePageSides
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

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

/** [full] goes to the whole screen once it plays, for a start made where there is no picture. */
private class Attempt(val channel: LibraryChannel, val full: Boolean)
private class Failure(val channel: LibraryChannel, val reason: String?)
private data class Chosen(val channel: LibraryChannel, val programme: LibraryChannelProgramme)

/**
 * A start made from one of these pages, and what is said when it does not
 * happen. [tune] asks the player; [failure] stands in the picture's place.
 */
@Stable
private class ChannelTuning(private val controller: LibraryChannelPlayer) {
    var attempt by mutableStateOf<Attempt?>(null)
        private set
    var failure by mutableStateOf<Failure?>(null)

    /**
     * The channel full screen is changing to, named there until it plays. Every
     * way of changing channel over the picture goes through [go], so the last
     * one chosen is the one that starts and the one the controls are about.
     */
    var going by mutableStateOf<LibraryChannel?>(null)
        private set

    fun go(channel: LibraryChannel) { if (channel.id != (going ?: controller.state.value.watching)?.id) going = channel }

    fun arrived() { going = null }

    fun tune(channel: LibraryChannel, full: Boolean) {
        failure = null
        controller.tune(channel)
        attempt = Attempt(channel, full)
    }

    fun settled() { attempt = null }
}

@Composable
private fun rememberChannelTuning(controller: LibraryChannelPlayer, state: LibraryChannelPlayerState, onFull: () -> Unit): ChannelTuning {
    val tuning = remember(controller) { ChannelTuning(controller) }
    val full by rememberUpdatedState(onFull)
    // A held key is one start: the channel it stops on.
    LaunchedEffect(tuning.going) {
        val next = tuning.going ?: return@LaunchedEffect
        delay(LiveTvInputPolicy.CHANNEL_COALESCE_MS)
        val at = controller.state.value
        // Stopped meanwhile, or back on the one that is playing: nothing starts.
        if (at.busy || (at.watching != null && at.watching.id != next.id)) tuning.tune(next, full = false) else tuning.arrived()
    }
    LaunchedEffect(state.watching?.id, state.busy) { if (!state.busy && tuning.going?.id == state.watching?.id) tuning.arrived() }
    LaunchedEffect(tuning.attempt) {
        val tried = tuning.attempt ?: return@LaunchedEffect
        val done = controller.state.first { !it.busy }
        tuning.settled()
        if (done.watching?.id == tried.channel.id) {
            if (tried.full) full()
            return@LaunchedEffect
        }
        tuning.failure = Failure(tried.channel, channelFailureReason(done.message))
        // What was playing has lost its place on the schedule to this attempt.
        if (done.watching != null) controller.stop()
    }
    DisposableEffect(controller) {
        val listener = object : Player.Listener {
            override fun onPlayerError(error: PlaybackException) {
                tuning.failure = controller.state.value.watching?.let { Failure(it, null) }
            }
        }
        controller.player.addListener(listener)
        onDispose { controller.player.removeListener(listener) }
    }
    // A join the player made by itself, at the end of a programme, fails in the same place.
    LaunchedEffect(state.problem) {
        val problem = state.problem?.takeIf { it.kind == ChannelProblem.Kind.JoinFailed } ?: return@LaunchedEffect
        val channel = problem.channel ?: return@LaunchedEffect
        if (tuning.attempt != null || tuning.failure != null) return@LaunchedEffect
        tuning.failure = Failure(channel, channelFailureReason(state.message))
        if (state.watching != null) controller.stop()
    }
    // A later programme that plays takes the failure with it.
    LaunchedEffect(state.resolved?.occurrence, state.watching?.id) {
        if (state.watching != null && !state.busy && controller.player.playerError == null) tuning.failure = null
    }
    return tuning
}

/**
 * What the page says beside its channels: how many there are. The player's own
 * messages are for the other layouts; only a join under way is said here.
 */
private fun channelStatus(state: LibraryChannelPlayerState, loading: Boolean, empty: Boolean): String = when {
    loading -> ""
    empty -> "No channels"
    // The page's own message says the list did not load.
    state.channels.isEmpty() -> ""
    state.busy && state.message.startsWith("Joining ") -> state.message
    else -> channelCount(state.channels.size)
}

private fun channelCount(count: Int) = "$count ${if (count == 1) "channel" else "channels"}"

/** What a viewer is told under the picture's title, when there is something to tell. Full screen says some of it too. */
internal fun channelNote(state: LibraryChannelPlayerState, schedule: ChannelSchedule): String? {
    val problem = state.problem ?: return null
    val name = problem.channel?.name ?: return null
    return when (problem.kind) {
        ChannelProblem.Kind.MovedOnWhilePaused -> "$name has moved on. Resume joins what is on now.".takeIf { state.paused }
        ChannelProblem.Kind.EndedEarly -> schedule.next(problem.channel.id)?.let { "Next: ${it.title} at ${liveTvTime(it.starts_at_ms / 1000)}" }
            ?: "$name carries on shortly."
        ChannelProblem.Kind.FavoriteNotSaved -> "Couldn't save your favorite. Try again."
        // Said in the picture's place.
        ChannelProblem.Kind.JoinFailed -> null
    }
}

/** The whole page, when the list could not be read at all. */
@Composable
private fun CannotLoad(onRetry: () -> Unit) =
    EncoreMessage("Can't load channels\nCheck that your server is on, then try again.", "Try again", onRetry, arrives = false)

private fun loadingChannels(state: LibraryChannelPlayerState): Boolean =
    state.channels.isEmpty() && state.message == LibraryChannelPlayerState().message

private fun noChannelsYet(state: LibraryChannelPlayerState): Boolean =
    state.channels.isEmpty() && state.message.startsWith("No Library channels yet")

/** What a row in focus grows into above itself, where the list would cut it off. */
private val ROW_LIFT = 10.dp

/**
 * The server's own channels as a view of Live TV on Encore's television: On
 * now's page and the guide with these channels in them, and the one being
 * watched over the whole screen. Making and editing one stays on a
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
    /** What is on these channels between two instants. */
    guide: suspend (ids: List<String>, startMs: Long, endMs: Long) -> List<LibraryChannelProgramme>,
    /** A library's name. */
    libraryName: (Long) -> String? = { null },
    onOpenTitle: ((Long) -> Unit)? = null,
) {
    val switcher = LocalLiveTvSwitcher.current
    val viewFocus = remember { FocusRequester() }
    val rowFocus = remember { FocusRequester() }
    val firstAction = remember { FocusRequester() }
    val retryFocus = remember { FocusRequester() }
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(10_000); now = System.currentTimeMillis() } }
    val schedule = remember(state.programmes, now) { ChannelSchedule(state.programmes, now) }
    val onNow = schedule::onNow
    val next = schedule::next
    val unready = schedule::unready

    var favoritesOnly by rememberSaveable { mutableStateOf(false) }
    var moreOpen by remember { mutableStateOf(false) }
    var guideOpen by rememberSaveable { mutableStateOf(false) }
    val times = rememberChannelGuideTimes()
    var fullscreen by remember { mutableStateOf(false) }
    var chosen by remember { mutableStateOf<Chosen?>(null) }
    val listed = if (favoritesOnly) state.channels.filter { it.favourite } else state.channels
    val loading = loadingChannels(state)
    val empty = noChannelsYet(state)

    // A start that did not happen is said in the picture's place.
    val tuning = rememberChannelTuning(controller, state) { fullscreen = true }
    val failure = tuning.failure
    fun tune(channel: LibraryChannel, full: Boolean = fullscreen) = tuning.tune(channel, full)

    // The page opens on the channel being watched, or the one it was left on.
    var focusedId by rememberSaveable { mutableStateOf<String?>(null) }
    var arrived by remember { mutableStateOf(false) }
    /** On now, with focus on [channel]'s row. */
    fun toRow(channel: LibraryChannel) {
        fullscreen = false; guideOpen = false; chosen = null
        focusedId = channel.id
        arrived = false
    }
    // A picture that was stopped from elsewhere leaves nothing to fill the screen with.
    LaunchedEffect(state.watching == null) { if (state.watching == null && fullscreen) { fullscreen = false; arrived = false } }
    // Only On now has a place to say so.
    LaunchedEffect(failure) { failure?.let { if (fullscreen || guideOpen) toRow(it.channel) } }
    val target = (listed.firstOrNull { it.id == focusedId } ?: listed.firstOrNull { it.id == state.watching?.id }
        ?: listed.firstOrNull { unready(it) == null } ?: listed.firstOrNull())?.id
    val rows = rememberLazyListState()

    // What is playing is asked about wherever its row is.
    val details = rememberProgrammeLookup(detail)
    val watching = state.watching
    val shown = watching ?: listed.firstOrNull { it.id == target }
    val programme = shown?.let { onNow(it.id) }
    details.Want(state.resolved?.item_id ?: programme?.item_id)
    KeepScreenOn(watching != null && !state.paused)

    fun play(programme: LibraryChannelProgramme, channel: LibraryChannel) {
        val back = watching?.id ?: channel.id
        controller.stop()
        onWatchFromStart(programme.item_id, programme.file_id, back)
    }
    fun watch(channel: LibraryChannel) {
        if (fullscreen) tuning.go(channel)
        else if (watching?.id == channel.id && failure == null) fullscreen = true
        else if (schedule.joinable(channel)) tune(channel, full = guideOpen)
    }
    chosen?.let { (channel, programme) ->
        val known = details[programme.item_id]
        details.Want(programme.item_id)
        EncoreChannelProgrammePanel(
            channel, programme, schedule, known, library = known?.item?.library_id?.let(libraryName),
            onPlay = { chosen = null; play(programme, channel) },
            onWatch = { chosen = null; watch(channel) },
            onOpen = onOpenTitle?.let { open -> { chosen = null; open(programme.item_id) } },
            onClose = { chosen = null },
        )
    }
    // The programme being watched is the picture itself; any other says what can be done with it.
    fun choose(channel: LibraryChannel, programme: LibraryChannelProgramme, close: () -> Unit) {
        if (channel.id == watching?.id && programme.starts_at_ms <= now && now < programme.ends_at_ms) close()
        else chosen = Chosen(channel, programme)
    }

    if (fullscreen && watching != null) {
        // The list has the favorite as it is now; the player has it as it was when it started.
        val current = state.channels.firstOrNull { it.id == watching.id } ?: watching
        EncoreChannelFullscreen(
            state, current, tuning.going, state.channels.filter(schedule::joinable), schedule, details, covered = chosen != null,
            picture = { LibraryChannelPicture(controller) },
            guide = { at, close ->
                val over = remember { ChannelGuideTimes() }
                EncoreChannelGuide(
                    state.channels, state.programmes, schedule, over, guide, details, watching.id,
                    onChannel = { if (schedule.joinable(it)) { close(); tuning.go(it) } },
                    // What is playing also takes the picture back from a change under way.
                    onProgramme = { channel, programme -> choose(channel, programme) { close(); tuning.go(channel) } }, modifier = at,
                )
            },
            onTogglePause = controller::togglePause,
            onGo = tuning::go, onGone = tuning::arrived,
            onWatchFromStart = state.resolved?.let { resolved ->
                { toRow(watching); controller.stop(); onWatchFromStart(resolved.item_id, resolved.file_id, watching.id) }
            },
            onFavorite = controller::setFavourite,
            onStop = { toRow(watching); controller.stop() },
            onLeave = { toRow(watching) },
        )
        return
    }

    LaunchedEffect(state.channels.isEmpty(), arrived) {
        if (!arrived) listed.indexOfFirst { it.id == target }.takeIf { it > 0 }?.let { rows.scrollToItem(it - 1) }
    }
    RequestInitialFocus(if (listed.isEmpty()) viewFocus else rowFocus, enabled = !arrived && !guideOpen, token = listed.isEmpty(), reinforce = false) {
        if (listed.isNotEmpty()) arrived = true
    }
    RequestInitialFocus(retryFocus, enabled = failure != null && !guideOpen, token = failure, reinforce = false) {}

    val status = channelStatus(state, loading, empty)

    if (moreOpen) {
        val choices = buildList {
            fun add(key: String, label: String, act: () -> Unit) = add(RemoteChoice(key, label) { act(); RemoteOutcome.Applied })
            if (watching != null) add("stop", "Stop") { moreOpen = false; controller.stop() }
            add("refresh", "Refresh channels") { moreOpen = false; details.retry(); controller.refresh() }
        }
        EncorePanel("Channels", listOf(EncorePanelTab("Channels", choices)), onClose = { moreOpen = false })
    }

    Column(Modifier.fillMaxSize().padding(horizontal = EncoreTvEdge)) {
        EncoreLiveTvHeader(LiveTvView.Channels, { switcher?.onView?.invoke(it) }, viewFocus = viewFocus, status = status) {
            if (state.channels.isNotEmpty()) {
                EncoreChip("View", { guideOpen = !guideOpen; if (!guideOpen) arrived = false }, value = if (guideOpen) "Guide" else "On now")
                EncoreChip(
                    "Favorites", { favoritesOnly = !favoritesOnly }, selected = favoritesOnly,
                    icon = if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder,
                )
            }
            // With no views to switch, an empty page still needs somewhere for focus to be.
            if (state.channels.isNotEmpty() || switcher?.views?.size == 1) EncoreChip(null, { moreOpen = true }, icon = Icons.Filled.MoreHoriz, description = "More")
        }
        when {
            loading -> ChannelSkeleton()
            empty -> NoChannels()
            state.channels.isEmpty() -> CannotLoad { details.retry(); controller.refresh() }
            guideOpen && listed.isEmpty() -> Text("No favorite channels yet.", color = Muted, fontSize = 14.sp)
            guideOpen -> EncoreChannelGuide(
                listed, state.programmes, schedule, times, guide, details, watching?.id,
                onChannel = ::watch, onProgramme = { channel, programme -> choose(channel, programme) { fullscreen = true } }, modifier = Modifier.fillMaxSize(),
            )
            else -> Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                // Search by position finds no row beside a control that stands below the last of them.
                details.WantVisible(rows) { id -> listOfNotNull(onNow(id as String)?.item_id) }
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
                        val facts = details[programme?.item_id]
                        ChannelCaption(
                            title = (if (watching != null) state.title else null) ?: programme?.title ?: shown.name,
                            facts = facts?.files?.firstOrNull { it.id == programme?.file_id }?.let(::qualityFacts).orEmpty(),
                            next = next(shown.id).takeIf { why == null },
                            line = channelNote(state, schedule) ?: why?.let { "${shown.name} · $it" }
                                ?: encoreAiringLine(shown.name, programme?.asAiring(), now / 1000),
                        )
                        Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            // One button throughout, so focus stays on it as what it does changes.
                            if (watching != null || why == null) EncoreButton(
                                if (watching == null) "Watch" else "Full screen", { watch(shown) },
                                Modifier.focusRequester(firstAction), icon = if (watching == null) Icons.Filled.PlayArrow else Icons.Filled.Fullscreen, compact = true,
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
                ClearOfEdge(ROW_LIFT) {
                    if (listed.isEmpty()) Text("No favorite channels yet.", color = Muted, fontSize = 14.sp, modifier = Modifier.weight(1f))
                    else LazyColumn(
                        // The first row stands level with the picture, with room above it to lift clear.
                        Modifier.weight(1f)
                            .layout { measurable, constraints ->
                                val lift = ROW_LIFT.roundToPx()
                                val list = measurable.measure(constraints.copy(maxHeight = constraints.maxHeight + lift))
                                layout(list.width, list.height - lift) { list.place(0, -lift) }
                            }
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
                        contentPadding = PaddingValues(top = ROW_LIFT, end = 6.dp, bottom = EncoreTvBottom),
                    ) {
                        items(listed, key = { it.id }) { channel ->
                            val airing = onNow(channel.id)
                            val coming = next(channel.id)
                            val why = channelUnready(channel, airing, coming)
                            val known = details[airing?.item_id]
                            val playing = airing?.takeIf { why == null }
                            EncoreChannelRow(
                                name = channel.name,
                                programme = channelRowLine(channel, airing, coming, known),
                                progress = playing?.let { (now - it.starts_at_ms).toFloat() / (it.ends_at_ms - it.starts_at_ms).coerceAtLeast(1) },
                                left = playing?.let { "${encoreDuration(it.ends_at_ms - now)} left" },
                                watching = (failure?.channel ?: watching)?.id == channel.id, favorite = channel.favourite,
                                // A row that cannot be joined is still reached, and says why.
                                enabled = true, leftBesideProgramme = true,
                                onSelect = { watch(channel) },
                                thumbnail = {
                                    val art = known?.item?.let { it.poster ?: it.backdrop }
                                    if (art != null) NetworkImage(imageUrl(art), Modifier.fillMaxSize())
                                    else Box(Modifier.fillMaxSize().background(SurfaceHi))
                                },
                                modifier = Modifier.onFocusChanged { if (it.isFocused) focusedId = channel.id }
                                    .then(if (!schedule.joinable(channel)) Modifier.semantics { disabled() } else Modifier)
                                    .then(if (channel.id == target) Modifier.focusRequester(rowFocus) else Modifier),
                            )
                        }
                    }
                }
            }
        }
    }
}

/**
 * Channels on Encore's phone and tablet (renderings and-channels and
 * and-tab-channels), from Live TV's touch parts: the channel in the picture,
 * its buttons, and the channels or their guide. A tap on a row watches it, as
 * on Live TV; a held row opens what else can be done with it. The editor is
 * LibraryChannelsScreen's, opened by [onNew] and [onEdit].
 */
@Composable
internal fun EncoreLibraryChannelsTouch(
    controller: LibraryChannelPlayer,
    state: LibraryChannelPlayerState,
    onWatchFromStart: (Long, Long, String) -> Unit,
    /** A programme's own title page facts: its artwork and quality. */
    detail: suspend (Long) -> ItemDetail,
    /** What is on these channels between two instants. */
    guide: suspend (ids: List<String>, startMs: Long, endMs: Long) -> List<LibraryChannelProgramme>,
    onNew: () -> Unit,
    onEdit: (LibraryChannel) -> Unit,
    /** A library's name. */
    libraryName: (Long) -> String? = { null },
    onOpenTitle: ((Long) -> Unit)? = null,
) {
    val switcher = LocalLiveTvSwitcher.current
    val wide = currentFormFactor() != FormFactor.Compact
    // A tablet's rail has Recordings and Channels of its own, so there the switcher holds this page's two views.
    val rail = encoreContainer() != FormFactor.Compact
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(10_000); now = System.currentTimeMillis() } }
    val schedule = remember(state.programmes, now) { ChannelSchedule(state.programmes, now) }
    val onNow = schedule::onNow
    val unready = schedule::unready

    var favoritesOnly by rememberSaveable { mutableStateOf(false) }
    var guideOpen by rememberSaveable { mutableStateOf(false) }
    var gridOpen by rememberSaveable { mutableStateOf(false) }
    val times = rememberChannelGuideTimes()
    var fullscreen by rememberSaveable { mutableStateOf(false) }
    var chosen by remember { mutableStateOf<Chosen?>(null) }
    var selectedId by rememberSaveable { mutableStateOf<String?>(null) }
    var moreFor by remember { mutableStateOf<String?>(null) }
    val listed = if (favoritesOnly) state.channels.filter { it.favourite } else state.channels

    val tuning = rememberChannelTuning(controller, state) { fullscreen = true }
    val failure = tuning.failure
    val watching = state.watching
    // The list has a channel as it is now; the player and a failure have it as it was.
    fun current(id: String?) = state.channels.firstOrNull { it.id == id }
    val shown = current(failure?.channel?.id ?: watching?.id)
        ?: listed.firstOrNull { it.id == selectedId } ?: listed.firstOrNull { unready(it) == null } ?: listed.firstOrNull()
    val programme = shown?.let { onNow(it.id) }
    val details = rememberProgrammeLookup(detail)
    details.Want(state.resolved?.item_id ?: programme?.item_id)
    KeepScreenOn(watching != null && !state.paused)
    // As Live TV does, a channel stops when the app leaves the screen.
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { controller.state.value.let { if (it.watching != null || it.busy) controller.stop() } }
    LaunchedEffect(watching == null) { if (watching == null) fullscreen = false }
    LaunchedEffect(failure) { if (failure != null) fullscreen = false }
    BackHandler(guideOpen) { guideOpen = false }

    fun play(programme: LibraryChannelProgramme, channel: LibraryChannel) {
        val back = watching?.id ?: channel.id
        controller.stop()
        onWatchFromStart(programme.item_id, programme.file_id, back)
    }
    /** Watches [channel]; one already watched fills the screen, and one that cannot be joined is shown saying why. */
    fun watch(channel: LibraryChannel) {
        selectedId = channel.id
        if (watching?.id == channel.id && failure == null) fullscreen = true
        else if (schedule.joinable(channel)) tuning.tune(channel, full = false)
        else tuning.failure = null
    }
    fun choose(channel: LibraryChannel, programme: LibraryChannelProgramme) {
        if (channel.id == watching?.id && programme.starts_at_ms <= now && now < programme.ends_at_ms) fullscreen = true
        else chosen = Chosen(channel, programme)
    }
    chosen?.let { (channel, programme) ->
        val known = details[programme.item_id]
        details.Want(programme.item_id)
        EncoreChannelProgrammePanel(
            channel, programme, schedule, known, library = known?.item?.library_id?.let(libraryName),
            onPlay = { chosen = null; play(programme, channel) },
            onWatch = { chosen = null; watch(channel) },
            onOpen = onOpenTitle?.let { open -> { chosen = null; open(programme.item_id) } },
            onClose = { chosen = null },
        )
    }
    val fromStart: (() -> Unit)? = state.resolved?.let { resolved ->
        { controller.stop(); onWatchFromStart(resolved.item_id, resolved.file_id, resolved.channel_id) }
    }

    if (fullscreen && watching != null) {
        val playing = current(watching.id) ?: watching
        EncoreChannelFullscreen(
            state, playing, tuning.going, state.channels.filter(schedule::joinable), schedule, details, covered = chosen != null,
            picture = { LibraryChannelPicture(controller) },
            guide = { _, _ -> },
            onTogglePause = controller::togglePause,
            onGo = tuning::go, onGone = tuning::arrived,
            onWatchFromStart = fromStart?.let { start -> { fullscreen = false; start() } },
            onFavorite = controller::setFavourite,
            onStop = { fullscreen = false; controller.stop() },
            onLeave = { selectedId = watching.id; fullscreen = false },
        )
        return
    }

    current(moreFor)?.let { channel ->
        val airing = onNow(channel.id)
        val choices = buildList {
            fun add(key: String, label: String, detail: String? = null, act: () -> Unit) = add(RemoteChoice(key, label, detail = detail) { act(); RemoteOutcome.Applied })
            val here = channel.id == shown?.id
            if (watching?.id == channel.id) add("stop", "Stop") { controller.stop() }
            else if (!here && schedule.joinable(channel)) add("watch", "Watch") { watch(channel) }
            // The channel in the picture has this as a button while it can be joined.
            if (!here && airing != null && schedule.joinable(channel)) add("start", "Watch from start", airing.title) { play(airing, channel) }
            add("favorite", if (channel.favourite) "Remove from favorites" else "Add to favorites") { controller.setFavourite(channel) }
            if (airing != null) onOpenTitle?.let { open -> add("open", "Open ${airing.title}") { open(airing.item_id) } }
            if (channel.can_edit) add("edit", "Edit channel") { onEdit(channel) }
            if (!rail && !guideOpen) add("guide", "Guide") { selectedId = channel.id; guideOpen = true }
            if (!rail) add("favorites", if (favoritesOnly) "Show every channel" else "Favorites only") { favoritesOnly = !favoritesOnly }
            add("refresh", "Refresh channels") { details.retry(); controller.refresh() }
            add("report", "Report a problem") { tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) }
        }
        val about: (@Composable () -> Unit)? = channel.description.takeIf { it.isNotBlank() }?.let {
            { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, modifier = Modifier.padding(start = 12.dp, end = 12.dp, bottom = 8.dp)) }
        }
        EncorePanel(channel.name, listOf(EncorePanelTab(channel.name, choices, header = about)), onClose = { moreFor = null })
    }

    val loading = loadingChannels(state)
    val empty = noChannelsYet(state)
    val status = channelStatus(state, loading, empty)
    val newChannel: @Composable () -> Unit = { EncoreChip("New channel", onNew, icon = Icons.Filled.Add) }
    val views: @Composable (Modifier) -> Unit = { at ->
        if (rail) EncoreSegments(
            listOf(LiveTvView.OnNow.label, LiveTvView.Guide.label), if (guideOpen) 1 else 0, { guideOpen = it == 1 },
            at.width(256.dp), fontSize = 15.sp,
        ) else EncoreLiveTvSegments(LiveTvView.Channels, { switcher?.onView?.invoke(it) }, at, wide = wide)
    }
    val rows = rememberLazyListState()

    Column(
        Modifier.fillMaxSize().encorePageSides().windowInsetsPadding(safeDisplayInsets())
            .then(if (wide) Modifier.padding(start = 32.dp, end = 32.dp, top = 16.dp) else Modifier),
    ) {
        if (state.channels.isEmpty()) {
            if (!wide) EncorePageTitle("Live TV", Modifier.padding(horizontal = 16.dp).padding(top = 16.dp))
            views(Modifier.padding(horizontal = if (wide) 0.dp else 16.dp, vertical = 12.dp))
            when {
                loading -> Text("Loading channels…", color = Muted, fontSize = 14.sp, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(32.dp))
                empty -> NoChannels(onNew)
                else -> CannotLoad { details.retry(); controller.refresh() }
            }
            return@Column
        }

        val airing = if (failure == null) state.resolved?.takeIf { watching?.id == shown?.id }?.let {
            LiveTvProgramme(it.starts_at_ms / 1000, it.ends_at_ms / 1000, state.title ?: programme?.title.orEmpty())
        } ?: programme?.asAiring() else null
        val why = shown?.let(unready)
        val note = channelNote(state, schedule)

        /** The picture's place: the channel being watched, or the artwork of what is on the one in view. */
        val picture: @Composable (Modifier, Boolean) -> Unit = { at, titled ->
            Box(
                at.background(Color.Black).clickable(enabled = watching != null && failure == null, onClickLabel = "Full screen") { fullscreen = true },
                contentAlignment = Alignment.Center,
            ) {
                when {
                    failure != null -> CannotPlay(
                        failure, onNow(failure.channel.id), schedule.next(failure.channel.id), remember { FocusRequester() },
                        onRetry = {}, onOpen = null, toList = FocusRequester.Default, buttons = false,
                    )
                    watching != null -> LibraryChannelPicture(controller)
                    state.busy -> Text(state.message.takeIf { it.startsWith("Joining ") } ?: "Joining…", color = Color.White, fontSize = 15.sp, textAlign = TextAlign.Center, modifier = Modifier.padding(24.dp))
                    else -> details[programme?.item_id]?.item?.let { it.backdrop ?: it.poster }?.let { NetworkImage(imageUrl(it), Modifier.fillMaxSize()) }
                }
                if (failure == null) {
                    if (airing != null) EncoreLiveBadge(state.paused, "ON NOW", dot = false)
                    if (titled && shown != null) EncorePictureTitle(
                        shown.asLiveTvChannel(why == null), airing,
                        why ?: airing?.takeIf { it.end > now / 1000 }?.let { "${encoreDuration(it.end * 1000 - now)} left" },
                        line = note,
                    )
                }
            }
        }

        val controls: @Composable (Boolean, Modifier) -> Unit = controls@{ stacked, at ->
            val channel = shown ?: return@controls
            val buttons = buildList {
                if (failure != null) {
                    add(EncoreControl(Icons.Filled.Refresh, "Try again", primary = true) { tuning.tune(failure.channel, full = false) })
                    val title = onNow(failure.channel.id)
                    if (title != null && onOpenTitle != null) add(EncoreControl(Icons.Filled.Info, "Open ${title.title}") { onOpenTitle(title.item_id) })
                    return@buildList
                }
                if (watching != null) {
                    add(EncoreControl(if (state.paused) Icons.Filled.PlayArrow else Icons.Filled.Pause, if (state.paused) "Resume live" else "Pause", act = controller::togglePause))
                    fromStart?.let { add(EncoreControl(Icons.Filled.Replay, "From start", act = it)) }
                    // The one amber action of a tablet's page while it plays.
                    add(EncoreControl(Icons.Filled.Fullscreen, "Full screen", primary = wide) { fullscreen = true })
                } else {
                    if (why == null) {
                        add(EncoreControl(Icons.Filled.PlayArrow, "Watch", primary = true, enabled = !state.busy) { watch(channel) })
                        programme?.let { on -> add(EncoreControl(Icons.Filled.Replay, "From start") { play(on, channel) }) }
                    }
                    add(EncoreControl(if (channel.favourite) Icons.Filled.Star else Icons.Filled.StarBorder, if (channel.favourite) "Favorited" else "Favorite") { controller.setFavourite(channel) })
                }
                add(EncoreControl(Icons.Filled.MoreHoriz, "More") { moreFor = channel.id })
            }
            // A refusal's two actions are read, not glanced at: their names stand beside their marks.
            EncoreControlRow(buttons, stacked && failure == null, at)
        }

        val list: @Composable (Modifier) -> Unit = { at ->
            if (listed.isEmpty()) Text("No favorite channels yet.", color = Muted, fontSize = 14.sp, modifier = at.padding(16.dp))
            else {
                details.WantVisible(rows) { id -> listOfNotNull(onNow(id as String)?.item_id) }
                LazyColumn(
                    at, state = rows, verticalArrangement = Arrangement.spacedBy(4.dp),
                    contentPadding = PaddingValues(start = if (wide) 0.dp else 8.dp, end = if (wide) 0.dp else 8.dp, bottom = 16.dp + encoreCovered()),
                ) {
                    items(listed, key = { it.id }) { channel ->
                        val on = onNow(channel.id)
                        val coming = schedule.next(channel.id)
                        val known = details[on?.item_id]
                        val playing = on?.takeIf { channelUnready(channel, on, coming) == null }
                        EncoreChannelRow(
                            name = channel.name,
                            programme = channelRowLine(channel, on, coming, known),
                            progress = playing?.let { (now - it.starts_at_ms).toFloat() / (it.ends_at_ms - it.starts_at_ms).coerceAtLeast(1) },
                            left = playing?.let { "${encoreDuration(it.ends_at_ms - now)} left" },
                            watching = shown?.id == channel.id, favorite = channel.favourite, enabled = true,
                            onSelect = { watch(channel) }, onLongPress = { moreFor = channel.id }, couch = false,
                            thumbnail = {
                                val art = known?.item?.let { it.poster ?: it.backdrop }
                                if (art != null) NetworkImage(imageUrl(art), Modifier.fillMaxSize())
                                else Box(Modifier.fillMaxSize().background(SurfaceHi))
                            },
                        )
                    }
                }
            }
        }

        /** The guide: a tablet's grid, and on a phone Live TV's schedule of one channel, with the grid behind it. */
        val channelGuide: @Composable (Modifier) -> Unit = { at ->
            when {
                listed.isEmpty() -> Text("No favorite channels yet.", color = Muted, fontSize = 14.sp, modifier = at.padding(16.dp))
                wide || gridOpen -> EncoreChannelGuide(
                    listed, state.programmes, schedule, times, guide, details, watching?.id,
                    onChannel = ::watch, onProgramme = ::choose, modifier = at, dpad = false,
                    sizes = { if (wide) encoreGuideDimensions(it) else LiveTvGridMetrics.phone },
                )
                else -> {
                    val by = state.programmes.groupBy { it.channel_id }
                    val all = listed.map { it.asLiveTvChannel(schedule.joinable(it)) }
                    LiveTvMobileSchedule(
                        channel = all.firstOrNull { it.id == (selectedId ?: shown?.id) } ?: all.firstOrNull(),
                        channels = all,
                        guide = LiveTvGuide(channels = all.map { row ->
                            LiveTvGuideChannel(row.id, "", programmes = if (row.watchable) by[row.id].orEmpty().map { it.asAiring() } else emptyList())
                        }),
                        now = now / 1000,
                        onChannel = { selectedId = it.id },
                        onAiring = { row -> current(row.id)?.let(::watch) },
                        onFuture = { row, tile ->
                            val channel = current(row.id)
                            val later = by[row.id]?.firstOrNull { it.starts_at_ms / 1000 == tile.start }
                            if (channel != null && later != null) choose(channel, later)
                        },
                        onGrid = { gridOpen = true },
                        covered = 16.dp + encoreCovered(),
                        modifier = at,
                    )
                }
            }
        }

        if (!wide) {
            picture(Modifier.fillMaxWidth().aspectRatio(16f / 9f), true)
            controls(true, Modifier.padding(horizontal = 16.dp).padding(top = 12.dp))
            views(Modifier.padding(horizontal = 16.dp, vertical = 12.dp))
            Row(
                Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 4.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(status, color = Muted, fontSize = 14.sp, lineHeight = 18.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                if (guideOpen) {
                    if (gridOpen) EncoreChip("Schedule", { gridOpen = false })
                    EncoreChip("Channel list", { guideOpen = false })
                }
                newChannel()
            }
            if (guideOpen) channelGuide(Modifier.weight(1f).fillMaxWidth()) else list(Modifier.weight(1f).fillMaxWidth())
        } else {
            Row(Modifier.fillMaxWidth().padding(bottom = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (rail) { views(Modifier); Spacer(Modifier.weight(1f)) } else Box(Modifier.weight(1f)) { views(Modifier) }
                EncoreIconButton(if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder, "Favorites", { favoritesOnly = !favoritesOnly }, on = favoritesOnly)
                newChannel()
            }
            // The count is the list's own; only what the player has to tell is said.
            if (status.isNotEmpty() && status != channelCount(state.channels.size)) {
                Text(status, color = Muted, fontSize = 13.sp, modifier = Modifier.padding(bottom = 8.dp))
            }
            val following = shown?.let { channel -> state.programmes.filter { it.channel_id == channel.id && it.starts_at_ms > now }.take(3) }.orEmpty()
            val caption: @Composable (List<LibraryChannelProgramme>) -> Unit = { later ->
                EncoreUpNext(shown?.asLiveTvChannel(why == null), airing, later.map { it.asAiring() }, why, now / 1000, line = note) { next ->
                    val at = later.firstOrNull { it.starts_at_ms / 1000 == next.start }
                    if (shown != null && at != null) choose(shown, at)
                }
            }
            BoxWithConstraints(Modifier.fillMaxSize()) {
                val tallest = (maxHeight - encoreCovered() - 80.dp).coerceAtLeast(120.dp)
                val beside = maxWidth >= 720.dp && maxWidth > maxHeight || maxHeight < 480.dp
                val pane: @Composable (Modifier, Boolean) -> Unit = { at, whole ->
                    Column(at.then(if (whole) Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp + encoreCovered()) else Modifier)) {
                        picture(Modifier.heightIn(max = tallest).aspectRatio(16f / 9f).clip(encoreCorner()), false)
                        controls(false, Modifier.padding(vertical = 16.dp))
                        caption(if (whole) following else emptyList())
                    }
                }
                val height = minOf(maxWidth * 0.48f * 9f / 16f, maxHeight * 0.45f)
                if (guideOpen) Column(Modifier.fillMaxSize()) {
                    Row(Modifier.fillMaxWidth().height(height), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                        picture(Modifier.width(height * 16f / 9f).fillMaxHeight().clip(encoreCorner()), false)
                        Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                            caption(emptyList())
                            controls(false, Modifier)
                        }
                    }
                    channelGuide(Modifier.weight(1f).fillMaxWidth().padding(top = 12.dp))
                } else if (beside) Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                    pane(Modifier.weight(0.623f).fillMaxHeight(), true)
                    list(Modifier.weight(0.377f).fillMaxHeight())
                } else Column(Modifier.fillMaxSize()) {
                    pane(Modifier.fillMaxWidth(), false)
                    list(Modifier.weight(1f).fillMaxWidth())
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
    /** False leaves its two buttons to the page. */
    buttons: Boolean = true,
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
        if (buttons) Row(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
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

/** A television cannot make a channel, so it says where one is made; a phone or a tablet makes one with [onNew]. */
@Composable
private fun NoChannels(onNew: (() -> Unit)? = null) {
    Column(
        Modifier.fillMaxSize().padding(horizontal = if (onNew == null) 0.dp else 16.dp).padding(bottom = if (onNew == null) 80.dp else encoreCovered()), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically),
    ) {
        Box(Modifier.size(44.dp).background(SurfaceHi, CircleShape), contentAlignment = Alignment.Center) {
            Icon(Icons.Filled.VideoLibrary, contentDescription = null, tint = OnBg, modifier = Modifier.size(22.dp))
        }
        Text("No channels yet", color = OnBg, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
        Text(
            "A channel plays titles from your library on a schedule, like television. " +
                if (onNew == null) "Make one on your phone, your tablet or the web and it appears here." else "Pick a subject and it fills itself.",
            color = Muted, fontSize = 13.sp, lineHeight = 18.sp, textAlign = TextAlign.Center, modifier = Modifier.widthIn(max = 420.dp),
        )
        onNew?.let { EncoreButton("Make a channel", it, Modifier.fillMaxWidth().widthIn(max = 420.dp), icon = Icons.Filled.Add, primary = true) }
    }
}

/** A television left on a channel must not start its screen saver over it. */
@Composable
private fun KeepScreenOn(on: Boolean) {
    val view = LocalView.current
    DisposableEffect(view, on) {
        view.keepScreenOn = on
        onDispose { view.keepScreenOn = false }
    }
}

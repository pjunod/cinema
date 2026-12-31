package tv.plurx.app.librarychannels

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Replay
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.StarBorder
import androidx.compose.material.icons.filled.Stop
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
import androidx.compose.ui.platform.LocalContext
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
import androidx.media3.common.Tracks
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.livetv.EncoreChannelRow
import tv.plurx.app.livetv.EncoreControl
import tv.plurx.app.livetv.EncoreControlLines
import tv.plurx.app.livetv.EncoreFilters
import tv.plurx.app.livetv.EncoreGuideBar
import tv.plurx.app.livetv.EncoreGuideSize
import tv.plurx.app.livetv.EncoreIdleStrip
import tv.plurx.app.livetv.EncoreLiveBadge
import tv.plurx.app.livetv.EncoreLiveStage
import tv.plurx.app.livetv.EncoreLiveTvHeader
import tv.plurx.app.livetv.EncoreLiveTvSegments
import tv.plurx.app.livetv.EncoreOnAir
import tv.plurx.app.livetv.EncorePageForm
import tv.plurx.app.livetv.EncorePictureTitle
import tv.plurx.app.livetv.EncoreStageForm
import tv.plurx.app.livetv.EncoreStagePicture
import tv.plurx.app.livetv.EncoreUpNext
import tv.plurx.app.livetv.EncoreWatchPicture
import tv.plurx.app.livetv.LiveTvAiring
import tv.plurx.app.livetv.LiveTvCaptionDialog
import tv.plurx.app.livetv.LiveTvGridMetrics
import tv.plurx.app.livetv.LiveTvGuide
import tv.plurx.app.livetv.LiveTvGuideChannel
import tv.plurx.app.livetv.LiveTvGuideFocusTarget
import tv.plurx.app.livetv.LiveTvInputPolicy
import tv.plurx.app.livetv.LiveTvMobileSchedule
import tv.plurx.app.livetv.LiveTvProgramme
import tv.plurx.app.livetv.encoreAiringLine
import tv.plurx.app.livetv.liveTvCaptionChoices
import tv.plurx.app.livetv.liveTvTime
import tv.plurx.app.livetv.rememberEncoreGuideExpansion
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
import tv.plurx.app.ui.theme.Bg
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
/** A programme chosen under a finger, of a channel the list has as it is now. [done] closes the guide it was chosen in, once it is watched. */
private class Read(val channelId: String, val programme: LibraryChannelProgramme, val done: () -> Unit = {})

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
        // Stopped before it could play, which is not a failure.
        if (done.stopped != null) return@LaunchedEffect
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
                // Not of the channel on its way, whose join goes on.
                if (controller.state.value.busy) return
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

/** Whether the stream being played has captions to choose from. */
@Composable
private fun hasCaptions(player: Player): Boolean {
    var tracks by remember(player) { mutableStateOf(player.currentTracks) }
    DisposableEffect(player) {
        val listener = object : Player.Listener {
            override fun onTracksChanged(current: Tracks) { tracks = current }
        }
        player.addListener(listener)
        onDispose { player.removeListener(listener) }
    }
    return liveTvCaptionChoices(tracks).isNotEmpty()
}

/**
 * Channels on Encore's phone and tablet: Live TV's page (ENCORE-DESIGN-CONTRACT.md
 * §5.3.1) with the server's own channels in it, from the same parts. A tap on a
 * row watches it; More beside it has what else can be done with that channel.
 * The editor is LibraryChannelsScreen's, opened by [onNew] and [onEdit].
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
    val compact = currentFormFactor() == FormFactor.Compact
    // A tablet's rail has Recordings and Channels of its own, so there the switcher holds this page's two views.
    val rail = encoreContainer() != FormFactor.Compact
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) { while (true) { delay(10_000); now = System.currentTimeMillis() } }
    val schedule = remember(state.programmes, now) { ChannelSchedule(state.programmes, now) }
    val onNow = schedule::onNow

    val context = LocalContext.current
    val expansion = rememberEncoreGuideExpansion(remember(context) { SettingsStore(context) })
    var favoritesOnly by rememberSaveable { mutableStateOf(false) }
    var guideOpen by rememberSaveable { mutableStateOf(false) }
    var gridOpen by rememberSaveable { mutableStateOf(false) }
    val times = rememberChannelGuideTimes()
    var fullscreen by rememberSaveable { mutableStateOf(false) }
    /** A programme read beside the picture, and one read in a sheet: which is settled when it is chosen. */
    var reading by remember { mutableStateOf<Read?>(null) }
    var chosen by remember { mutableStateOf<Read?>(null) }
    // One whose channel is gone from the list is read no further.
    LaunchedEffect(state.channels) {
        fun Read?.listed() = this?.takeIf { read -> state.channels.any { it.id == read.channelId } }
        reading = reading.listed(); chosen = chosen.listed()
    }
    /** The channel whose schedule a phone's guide shows. */
    var scheduleId by rememberSaveable { mutableStateOf<String?>(null) }
    var moreOpen by remember { mutableStateOf(false) }
    var moreFor by remember { mutableStateOf<String?>(null) }
    var captionsOpen by remember { mutableStateOf(false) }
    val captions = hasCaptions(controller.player)
    val listed = if (favoritesOnly) state.channels.filter { it.favourite } else state.channels

    val tuning = rememberChannelTuning(controller, state) { fullscreen = true }
    val failure = tuning.failure
    val watching = state.watching
    // One chosen in full screen is named before its join is asked for.
    val joining = tuning.going ?: state.joining
    /** The channel that plays or is on its way, which is the one every control is about. */
    val held = (joining ?: watching).takeIf { failure == null }
    // The list has a channel as it is now; the player and a failure have it as it was.
    fun current(id: String?) = state.channels.firstOrNull { it.id == id }
    val named = (failure?.channel ?: held)?.let { current(it.id) ?: it } ?: current(state.stopped?.channelId)
    /** What the picture was started with; it is the last channel's while another is on its way. */
    val joined = state.resolved?.takeIf { joining == null && watching != null }
    val details = rememberProgrammeLookup(detail)
    val airingItem = joined?.item_id ?: named?.let { onNow(it.id) }?.item_id
    details.Want(airingItem)
    KeepScreenOn(watching != null && !state.paused)
    // As Live TV does, a channel stops when the app leaves the screen.
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { controller.state.value.let { if (it.watching != null || it.busy) controller.stop(chosenId = tuning.going?.id) } }
    LaunchedEffect(watching == null) { if (watching == null) { fullscreen = false; captionsOpen = false } }
    LaunchedEffect(failure) { if (failure != null) fullscreen = false }
    BackHandler(guideOpen) { guideOpen = false }

    fun stop() {
        fullscreen = false; tuning.failure = null
        controller.stop(byViewer = true, chosenId = tuning.going?.id)
    }
    fun play(item: Long, file: Long, channel: LibraryChannel) {
        val back = (held ?: channel).id
        fullscreen = false
        controller.stop()
        onWatchFromStart(item, file, back)
    }
    /** Plays [channel] where the viewer is, on the page or in full screen. The one on screen is only gone back to. */
    fun watch(channel: LibraryChannel) {
        scheduleId = channel.id
        if (!schedule.joinable(channel)) return
        if (fullscreen) tuning.go(channel)
        else if (held?.id != channel.id) tuning.tune(channel, full = false)
    }
    /** What can be done with [channel] that has no control of its own where this is asked. */
    fun choices(channel: LibraryChannel): List<RemoteChoice> = buildList {
        fun add(key: String, label: String, detail: String? = null, act: () -> Unit) = add(RemoteChoice(key, label, detail = detail) { act(); RemoteOutcome.Applied })
        val on = onNow(channel.id)
        val here = joined?.takeIf { it.channel_id == channel.id && failure == null }
        val title = if (here != null) state.title ?: channel.name else on?.title
        if (schedule.joinable(channel) && channel.id != held?.id) add("watch", "Watch") { watch(channel) }
        if (here != null) add("start", "From start", title) { play(here.item_id, here.file_id, channel) }
        else if (on != null && schedule.joinable(channel)) add("start", "From start", title) { play(on.item_id, on.file_id, channel) }
        add("favorite", if (channel.favourite) "Remove from favorites" else "Add to favorites") { controller.setFavourite(channel) }
        (here?.item_id ?: on?.item_id)?.let { item -> onOpenTitle?.let { open -> add("open", "Open $title") { open(item) } } }
        if (channel.can_edit) add("edit", "Edit channel") { fullscreen = false; onEdit(channel) }
    }
    val programmePanel: @Composable (Read, Boolean) -> Unit = { read, inline ->
        current(read.channelId)?.let { channel ->
            val programme = read.programme
            val close = { if (inline) reading = null else chosen = null }
            val known = details[programme.item_id]
            details.Want(programme.item_id)
            EncoreChannelProgrammePanel(
                channel, programme, schedule, known, library = known?.item?.library_id?.let(libraryName),
                onPlay = { close(); play(programme.item_id, programme.file_id, channel) },
                onWatch = { close(); read.done(); watch(channel) },
                onOpen = onOpenTitle?.let { open -> { close(); open(programme.item_id) } },
                inline = inline, onClose = close,
            )
        }
    }
    if (captionsOpen) LiveTvCaptionDialog(controller.player, isCurrentPlayer = { controller.state.value.watching != null }, title = "Captions") { captionsOpen = false }

    chosen?.let { programmePanel(it, false) }

    if (fullscreen && watching != null) {
        LaunchedEffect(Unit) { reading = null }
        EncoreChannelFullscreen(
            state, current(watching.id) ?: watching, tuning.going, state.channels.filter(schedule::joinable), schedule, details, covered = chosen != null || captionsOpen,
            picture = { LibraryChannelPicture(controller, resizes = true) },
            guide = { at, close ->
                val over = remember { ChannelGuideTimes() }
                val hide = remember { FocusRequester() }
                EncoreChannelGuide(
                    state.channels, state.programmes, schedule, over, guide, details, watching.id,
                    onChannel = { if (schedule.joinable(it)) { close(); watch(it) } },
                    onProgramme = { channel, programme -> chosen = Read(channel.id, programme, close) },
                    bar = { content -> EncoreGuideBar("Guide", EncoreGuideSize("Hide guide", up = false, Modifier.focusRequester(hide), close), content = content) },
                    abovePaging = hide,
                    // Its hours are written for the page, not for a moving picture.
                    modifier = at.background(Bg, encoreCorner(16.dp)),
                )
            },
            onTogglePause = controller::togglePause,
            onGo = ::watch, onGone = tuning::arrived,
            onWatchFromStart = null,
            onFavorite = controller::setFavourite,
            onStop = ::stop,
            onLeave = { fullscreen = false },
            onToggleMute = controller::toggleMute,
            onCaptions = if (captions) ({ captionsOpen = true }) else null,
            choices = ::choices,
        )
        return
    }

    if (moreOpen) {
        val page = buildList {
            fun add(key: String, label: String, act: () -> Unit) = add(RemoteChoice(key, label) { act(); RemoteOutcome.Applied })
            if (held != null && joining == null && captions) add("captions", "Captions") { captionsOpen = true }
            named?.let { addAll(choices(it)) }
            // Where the switcher's Guide is the antenna's.
            if (!rail) add("guide", if (guideOpen) "Channel list" else "Channel guide") { guideOpen = !guideOpen }
            // The phone's bar has it beside the list only.
            if (compact && (guideOpen || listed.isEmpty())) add("new", "New channel", onNew)
            if (compact) add("favorites", if (favoritesOnly) "Show every channel" else "Favorites only") { favoritesOnly = !favoritesOnly }
            add("refresh", "Refresh channels") { details.retry(); controller.refresh() }
            add("report", "Report a problem") { tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) }
        }
        ChannelMore(named?.name ?: "Channels", named?.description, page) { moreOpen = false }
    }
    current(moreFor)?.let { channel -> ChannelMore(channel.name, channel.description, choices(channel)) { moreFor = null } }

    val views: @Composable (Modifier) -> Unit = { at ->
        if (rail) EncoreSegments(
            listOf(LiveTvView.OnNow.label, LiveTvView.Guide.label), if (guideOpen) 1 else 0, { guideOpen = it == 1 },
            at.width(256.dp), fontSize = 15.sp,
        ) else EncoreLiveTvSegments(LiveTvView.Channels, { switcher?.onView?.invoke(it) }, at, wide = !compact)
    }
    val rows = rememberLazyListState()

    Column(
        Modifier.fillMaxSize().encorePageSides().windowInsetsPadding(safeDisplayInsets())
            .then(if (compact) Modifier else Modifier.padding(start = 32.dp, end = 32.dp, top = 16.dp)),
    ) {
        if (state.channels.isEmpty()) {
            if (compact) EncorePageTitle("Live TV", Modifier.padding(horizontal = 16.dp).padding(top = 16.dp))
            views(Modifier.padding(horizontal = if (compact) 16.dp else 0.dp, vertical = 12.dp))
            when {
                loadingChannels(state) -> Text("Loading channels…", color = Muted, fontSize = 14.sp, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth().padding(32.dp))
                noChannelsYet(state) -> NoChannels(onNew)
                else -> CannotLoad { details.retry(); controller.refresh() }
            }
            return@Column
        }
        if (!compact) Row(Modifier.fillMaxWidth().padding(bottom = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Box(Modifier.weight(1f)) { views(Modifier) }
            if (rail) EncoreChip("New channel", onNew, icon = Icons.Filled.Add) else EncoreIconButton(Icons.Filled.Add, "New channel", onNew)
            EncoreIconButton(if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder, "Favorites", { favoritesOnly = !favoritesOnly }, on = favoritesOnly)
            EncoreIconButton(Icons.Filled.MoreHoriz, "More", { moreOpen = true })
        } else if (held == null) Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            EncorePageTitle("Live TV", Modifier.weight(1f))
            EncoreIconButton(Icons.Filled.MoreHoriz, "More", { moreOpen = true })
        }

        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
            val side = if (compact) 16.dp else 0.dp
            val page = EncorePageForm(compact, maxWidth, maxHeight, holds = held != null, list = !guideOpen, expanded = expansion.expanded)
            // Read beside a picture there is room for; without either the reading ends, and does not become a sheet.
            val beside = reading?.takeIf { page.readsBeside && current(it.channelId) != null }
            LaunchedEffect(page.readsBeside) { if (!page.readsBeside) reading = null }
            fun read(channelId: String, programme: LibraryChannelProgramme) { Read(channelId, programme).let { if (page.readsBeside) reading = it else chosen = it } }
            BackHandler(page.sized && page.strip) { expansion.choose(false) }
            BackHandler(beside != null) { reading = null }

            val airing = if (named == null) LiveTvAiring() else channelAiring(state, named, schedule, joined)
                .let { it.copy(now = it.now?.copy(synopsis = details[airingItem]?.item?.overview?.takeIf(String::isNotBlank))) }
            val channel = named?.asLiveTvChannel(schedule.joinable(named))
            val joiningWords = named?.takeIf { joining != null && failure == null }?.let { "Joining ${it.name}…" }
            val note = channelNote(state, schedule)
            fun read(next: LiveTvProgramme) {
                val programme = state.programmes.firstOrNull { it.channel_id == named?.id && it.starts_at_ms / 1000 == next.start }
                if (named != null && programme != null) read(named.id, programme)
            }

            val stage: @Composable (Modifier, androidx.compose.ui.unit.Dp) -> Unit = { at, room ->
                EncoreLiveStage(
                    page.stage, room, page.tallest, modifier = if (page.strip) at.padding(horizontal = side) else at, inset = side, wordsLast = page.listBeside,
                    picture = {
                        EncoreStagePicture("Channel picture", square = compact || page.strip, fills = watching != null && joining == null, onFullscreen = { fullscreen = true }) {
                            if (watching != null) {
                                LibraryChannelPicture(controller, resizes = true)
                                EncoreLiveBadge(state.paused && joining == null, if (joining == null) "ON NOW" else "JOINING", dot = false, inset = if (page.strip) 8.dp else 16.dp)
                                if (compact && !page.strip) EncorePictureTitle(channel, airing.now, null, line = joiningWords ?: note)
                            } else if (!page.strip) Text(joiningWords.orEmpty(), color = Color.White, fontSize = 15.sp, lineHeight = 21.sp, textAlign = TextAlign.Center, modifier = Modifier.padding(24.dp))
                        }
                    },
                    words = {
                        if (beside != null) Column { programmePanel(beside, true) }
                        else if (page.listBeside) EncoreUpNext(
                            channel, airing.now, state.programmes.filter { it.channel_id == named?.id && it.starts_at_ms > now }.take(3).map { it.asAiring() }, null, now / 1000,
                            line = joiningWords ?: note, onProgramme = ::read,
                        )
                        else if (!compact || page.strip) EncoreOnAir(
                            page.stage, channel, airing, now / 1000, recording = null, waiting = joiningWords, brief = page.low, note = joiningWords ?: note, onNext = ::read,
                        )
                    },
                    controls = {
                        val waits = joining != null
                        // A channel that is joined plays, so its control already says Pause.
                        val resumes = state.paused && !waits
                        // Beside a list on a phone's side there is no room for the longer words.
                        val pause = EncoreControl(if (resumes) Icons.Filled.PlayArrow else Icons.Filled.Pause, if (!resumes) "Pause" else if (page.listBeside) "Resume" else "Resume live", waits = waits, act = controller::togglePause)
                        val stop = EncoreControl(Icons.Filled.Stop, "Stop", act = ::stop)
                        fun mute(markOnly: Boolean) = EncoreControl(
                            if (state.muted) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp, if (state.muted) "Unmute" else "Mute",
                            markOnly = markOnly, waits = waits, act = controller::toggleMute,
                        )
                        fun full(primary: Boolean = true) = EncoreControl(Icons.Filled.Fullscreen, "Full screen", primary = primary, waits = waits) { fullscreen = true }
                        fun more(markOnly: Boolean) = EncoreControl(Icons.Filled.MoreHoriz, "More", markOnly = markOnly) { moreOpen = true }
                        // In the place of Live TV's Record, which these have none of.
                        val start = EncoreControl(Icons.Filled.Replay, "From start", waits = joined == null) { joined?.let { play(it.item_id, it.file_id, watching!!) } }
                        when {
                            page.strip -> EncoreControlLines(listOf(pause, stop, mute(true), full()))
                            beside != null -> EncoreControlLines(listOfNotNull(
                                pause, stop, mute(true),
                                if (captions) EncoreControl(Icons.Filled.ClosedCaption, "Captions", markOnly = true, waits = waits) { captionsOpen = true } else null, full(),
                            ))
                            compact -> EncoreControlLines(listOf(pause, stop, mute(false), full(primary = false), more(false)), stacked = true)
                            page.low -> EncoreControlLines(listOf(pause, stop, mute(true), full(), more(true)))
                            page.stage == EncoreStageForm.Beside -> EncoreControlLines(listOf(pause, stop, mute(false), more(false), full(), start), breakAt = 4)
                            else -> EncoreControlLines(listOf(pause, stop, mute(false), more(false), start, full()))
                        }
                    },
                )
            }
            /** The picture's place while nothing plays: why, and the way on from there. */
            val idle: @Composable (Modifier) -> Unit = { at ->
                val stopped = state.stopped
                if (failure != null) {
                    val failed = named ?: failure.channel
                    val on = onNow(failed.id)
                    EncoreIdleStrip(
                        failureWords(Failure(failed, failure.reason), schedule.next(failed.id)),
                        buildList {
                            if (current(failed.id)?.enabled == true) add(EncoreControl(Icons.Filled.Refresh, "Try again", primary = true) { tuning.tune(failed, full = false) })
                            if (on != null && onOpenTitle != null) add(EncoreControl(Icons.Filled.Info, "Open ${on.title}") { onOpenTitle(on.item_id) })
                            // The channel is still followed, and plays by itself when its programme changes.
                            if (watching != null) add(EncoreControl(Icons.Filled.Stop, "Stop", act = ::stop))
                        },
                        at, title = "Couldn't play ${on?.title ?: failed.name}", icon = Icons.Filled.Warning,
                    )
                } else EncoreIdleStrip(
                    listOfNotNull(
                        note,
                        // Nothing is said of a channel that has been deleted since.
                        named?.let { was -> stopped?.at?.let { "You stopped ${was.name} at ${liveTvTime(it)}." } ?: "${was.name} has stopped." },
                        "Pick any channel below to watch.",
                    ).joinToString(" "),
                    listOfNotNull(named?.takeIf(schedule::joinable)?.let { again -> EncoreControl(Icons.Filled.PlayArrow, "Watch ${again.name} again", primary = true) { watch(again) } }),
                    at,
                )
            }

            val everyChannel: @Composable (Modifier) -> Unit = { at ->
                Box(at, contentAlignment = Alignment.Center) { EncoreMessage("No favorite channels yet.", "Show every channel", { favoritesOnly = false }, arrives = false) }
            }
            val list: @Composable (Modifier) -> Unit = { at ->
                details.WantVisible(rows) { id -> listOfNotNull(onNow(id as String)?.item_id) }
                LazyColumn(
                    at, state = rows, verticalArrangement = Arrangement.spacedBy(4.dp),
                    contentPadding = PaddingValues(start = side / 2, end = side / 2, bottom = 16.dp + encoreCovered()),
                ) {
                    items(listed, key = { it.id }) { row ->
                        val on = onNow(row.id)
                        val coming = schedule.next(row.id)
                        val known = details[on?.item_id]
                        val playing = on?.takeIf { channelUnready(row, on, coming) == null }
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            EncoreChannelRow(
                                name = row.name,
                                programme = channelRowLine(row, on, coming, known),
                                progress = playing?.let { (now - it.starts_at_ms).toFloat() / (it.ends_at_ms - it.starts_at_ms).coerceAtLeast(1) },
                                left = playing?.let { "${encoreDuration(it.ends_at_ms - now)} left" },
                                watching = held?.id == row.id, favorite = row.favourite, enabled = schedule.joinable(row),
                                onSelect = { watch(row) }, onLongPress = { moreFor = row.id }, couch = false,
                                thumbnail = {
                                    val art = known?.item?.let { it.poster ?: it.backdrop }
                                    if (art != null) NetworkImage(imageUrl(art), Modifier.fillMaxSize())
                                    else Box(Modifier.fillMaxSize().background(SurfaceHi))
                                },
                                modifier = Modifier.weight(1f),
                            )
                            EncoreIconButton(Icons.Filled.MoreHoriz, "More for ${row.name}", { moreFor = row.id })
                        }
                    }
                }
            }
            if (page.listBeside) {
                Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                    val room = this@BoxWithConstraints.maxHeight - encoreCovered()
                    stage(Modifier.weight(0.623f).fillMaxHeight().verticalScroll(rememberScrollState()).padding(bottom = 16.dp + encoreCovered()), room)
                    if (listed.isEmpty()) everyChannel(Modifier.weight(0.377f)) else list(Modifier.weight(0.377f).fillMaxHeight())
                }
                return@BoxWithConstraints
            }
            Column(Modifier.fillMaxSize()) {
                val under = Modifier.padding(bottom = if (compact) 0.dp else 16.dp)
                if (held != null) stage(under, page.room) else idle(under.padding(horizontal = side))
                if (compact) {
                    views(Modifier.padding(horizontal = 16.dp, vertical = 12.dp))
                    EncoreFilters("", favoritesOnly, onClearSearch = {}, onClearFavorites = { favoritesOnly = false }, Modifier.padding(horizontal = 16.dp))
                }
                val size = if (!page.sized) null else EncoreGuideSize(if (page.strip) "Show picture" else if (guideOpen) "Expand guide" else "Expand list", up = !page.strip) { expansion.choose(!page.strip) }
                val bar: @Composable (@Composable () -> Unit) -> Unit = { content -> EncoreGuideBar(if (guideOpen) "Guide" else "On now", size, Modifier.padding(horizontal = side / 2), content) }
                when {
                    listed.isEmpty() -> { bar {}; everyChannel(Modifier.weight(1f).fillMaxWidth()) }
                    !guideOpen -> {
                        // A phone's bar has the room for one of them.
                        bar { if (compact) EncoreChip("New channel", onNew, icon = Icons.Filled.Add) else Text(channelCount(listed.size), color = Muted, fontSize = 14.sp, maxLines = 1) }
                        list(Modifier.weight(1f).fillMaxWidth().padding(top = 4.dp))
                    }
                    !compact -> EncoreChannelGuide(
                        listed, state.programmes, schedule, times, guide, details, held?.id,
                        onChannel = ::watch, onProgramme = { row, programme -> read(row.id, programme) }, modifier = Modifier.weight(1f).fillMaxWidth(),
                        inspected = beside?.let { LiveTvGuideFocusTarget(it.channelId, it.programme.starts_at_ms / 1000) }, bar = bar,
                    )
                    // A phone's: Live TV's schedule of one channel, with the grid behind it.
                    else -> {
                        bar {
                            EncoreChip("Channel list", { guideOpen = false })
                            if (gridOpen) EncoreChip("Schedule", { gridOpen = false })
                        }
                        if (gridOpen) EncoreChannelGuide(
                            listed, state.programmes, schedule, times, guide, details, held?.id,
                            onChannel = ::watch, onProgramme = { row, programme -> read(row.id, programme) }, modifier = Modifier.weight(1f).fillMaxWidth(),
                            sizes = { LiveTvGridMetrics.phone },
                        ) else {
                            val by = state.programmes.groupBy { it.channel_id }
                            val all = listed.map { it.asLiveTvChannel(schedule.joinable(it)) }
                            LiveTvMobileSchedule(
                                channel = all.firstOrNull { it.id == (scheduleId ?: named?.id) } ?: all.firstOrNull(),
                                channels = all,
                                guide = LiveTvGuide(channels = all.map { row ->
                                    LiveTvGuideChannel(row.id, "", programmes = if (row.watchable) by[row.id].orEmpty().map { it.asAiring() } else emptyList())
                                }),
                                now = now / 1000,
                                onChannel = { scheduleId = it.id },
                                onAiring = { row -> current(row.id)?.let(::watch) },
                                onFuture = { row, tile ->
                                    val from = current(row.id)
                                    val programme = by[row.id]?.firstOrNull { it.starts_at_ms / 1000 == tile.start }
                                    if (from != null && programme != null) read(from.id, programme)
                                },
                                onGrid = { gridOpen = true },
                                covered = 16.dp + encoreCovered(),
                                modifier = Modifier.weight(1f).fillMaxWidth(),
                            )
                        }
                    }
                }
            }
        }
    }
}

/** What can be done with a channel, under what it is. */
@Composable
private fun ChannelMore(title: String, description: String?, choices: List<RemoteChoice>, onClose: () -> Unit) {
    val about: (@Composable () -> Unit)? = description?.takeIf { it.isNotBlank() }?.let {
        { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, modifier = Modifier.padding(start = 12.dp, end = 12.dp, bottom = 8.dp)) }
    }
    EncorePanel(title, listOf(EncorePanelTab(title, choices, header = about)), onClose)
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

/** Why it could not play, and when the channel goes on to something else. */
private fun failureWords(failure: Failure, next: LibraryChannelProgramme?): String = listOfNotNull(
    failure.reason, next?.let { "${failure.channel.name} moves on to ${it.title} at ${liveTvTime(it.starts_at_ms / 1000)}." },
).joinToString(" ")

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
        failureWords(failure, next).takeIf { it.isNotEmpty() }?.let {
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

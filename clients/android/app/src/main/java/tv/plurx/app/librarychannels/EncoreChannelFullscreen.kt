package tv.plurx.app.librarychannels

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Replay
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.Tv
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.livetv.EncoreLiveTag
import tv.plurx.app.livetv.EncoreOverPicture
import tv.plurx.app.livetv.EncoreOverlayAction
import tv.plurx.app.livetv.EncoreOverlayPanel
import tv.plurx.app.livetv.EncorePictureOverlay
import tv.plurx.app.livetv.LiveTvContractInput
import tv.plurx.app.livetv.LiveTvGuideReducer
import tv.plurx.app.livetv.LiveTvInputPolicy
import tv.plurx.app.livetv.LiveTvInputSurface
import tv.plurx.app.livetv.liveTvInputAdapter
import tv.plurx.app.livetv.liveTvTime
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.ImmersiveSurface
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.QualityPill
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreIcon

/**
 * The channel being watched over the whole screen, under Live TV's controls.
 * With them hidden a remote's Up and Down change channel, unlike Live TV, where
 * each change would take a tuner. Focus map: ENCORE-TV-FOCUS-MAPS.md §1.
 */
@Composable
internal fun EncoreChannelFullscreen(
    state: LibraryChannelPlayerState,
    watching: LibraryChannel,
    /** The channel it is changing to, which is what the controls are about until it plays. */
    going: LibraryChannel?,
    /** The channels Up and Down go through. */
    channels: List<LibraryChannel>,
    schedule: ChannelSchedule,
    details: ProgrammeLookup,
    /** Something of the page's own is open over the picture. */
    covered: Boolean,
    picture: @Composable () -> Unit,
    /** The guide over the picture; its argument closes it. */
    guide: @Composable (Modifier, close: () -> Unit) -> Unit,
    onTogglePause: () -> Unit,
    onGo: (LibraryChannel) -> Unit,
    /** Leaving drops a change that has not been asked for yet. */
    onGone: () -> Unit,
    onWatchFromStart: (() -> Unit)?,
    onFavorite: (LibraryChannel) -> Unit,
    onStop: () -> Unit,
    onLeave: () -> Unit,
    onToggleMute: () -> Unit = {},
    /** Null while the stream has no captions to choose from. */
    onCaptions: (() -> Unit)? = null,
    /** What else a finger can do with the channel the controls are about. */
    choices: (LibraryChannel) -> List<RemoteChoice> = { emptyList() },
) {
    ImmersiveSurface(active = true)
    val touch = LocalEncoreTouch.current
    var controls by remember { mutableStateOf(true) }
    var panel by remember { mutableStateOf<EncoreOverlayPanel?>(null) }
    var presses by remember { mutableIntStateOf(0) }
    // Under a finger the controls stand while a channel is on its way: Stop and the way out are among them.
    val changing = touch && going != null
    LaunchedEffect(changing) { if (changing) controls = true }
    LaunchedEffect(presses, controls, panel, covered, state.paused, changing) {
        if (!controls || panel != null || covered || state.paused || changing) return@LaunchedEffect
        delay(LiveTvInputPolicy.HIDE_AFTER_MS)
        controls = false
    }

    val moved = if (state.problem?.kind == ChannelProblem.Kind.MovedOnWhilePaused) channelNote(state, schedule) else null
    // Said with the controls, so controls the viewer had put away come back.
    LaunchedEffect(moved != null) { if (moved != null) controls = true }

    val gone by rememberUpdatedState(onGone)
    DisposableEffect(Unit) { onDispose { gone() } }
    // What a change went to is said until a little after it is on screen.
    var said by remember { mutableStateOf(false) }
    LaunchedEffect(said, going, state.busy) {
        if (going != null) said = true
        if (!said || going != null || state.busy) return@LaunchedEffect
        delay(LiveTvInputPolicy.HIDE_AFTER_MS)
        said = false
    }
    fun neighbour(step: Int): LibraryChannel? = LiveTvGuideReducer.adjacent(channels.map { it.id }, (going ?: watching).id, step)?.let { id -> channels.firstOrNull { it.id == id } }
    // The picture is still the last one's, so what acts on it waits for the new one.
    val waits = going != null || touch && state.busy
    fun togglePause() { if (!waits) onTogglePause() }

    // Under a finger one Back leaves full screen, as Live TV's does; a remote's hides the controls first.
    BackHandler {
        when {
            panel != null -> panel = null
            controls && !touch -> controls = false
            else -> onLeave()
        }
    }
    val alone = !controls && panel == null
    val pictureFocus = remember { FocusRequester() }
    RequestInitialFocus(pictureFocus, enabled = alone && !touch, reinforce = false)
    Box(
        Modifier.fillMaxSize().background(Color.Black)
            .liveTvInputAdapter(enabled = true, surface = if (touch) LiveTvInputSurface.Touch else LiveTvInputSurface.TenFoot) { input ->
                presses++
                when (input) {
                    LiveTvContractInput.PlayPause -> togglePause()
                    LiveTvContractInput.Up -> if (alone) neighbour(-1)?.let(onGo) else return@liveTvInputAdapter false
                    LiveTvContractInput.Down -> if (alone) neighbour(1)?.let(onGo) else return@liveTvInputAdapter false
                    LiveTvContractInput.Left, LiveTvContractInput.Right, LiveTvContractInput.Select ->
                        if (alone) controls = true else return@liveTvInputAdapter false
                    else -> return@liveTvInputAdapter false
                }
                true
            }
            .then(
                // A tap on the picture shows the controls and puts them away.
                if (touch) Modifier.clickable(remember { MutableInteractionSource() }, indication = null) {
                    presses++
                    if (panel == null) controls = !controls || changing
                } else Modifier.focusRequester(pictureFocus).focusProperties { canFocus = alone }.focusable(),
            ),
    ) {
        PictureOfThisSize(picture)
        if (alone && (touch || !said && going == null)) return@Box
        val channel = going?.let { next -> channels.firstOrNull { it.id == next.id } ?: next } ?: watching
        val joined = state.resolved?.takeIf { going == null }
        val onNow = schedule.onNow(channel.id)
        val airing = channelAiring(state, channel, schedule, joined)
        val on = airing.now
        val now = schedule.now / 1000
        val word = if (going != null || state.busy) "Joining" else if (state.paused) "Paused" else "On now"
        // What a finger's control will say once it can be pressed: a channel that is joined plays.
        val resumes = state.paused && !(touch && waits)
        val pause = if (resumes) "Resume live" else "Pause"
        val pauseIcon = if (resumes) Icons.Filled.PlayArrow else Icons.Filled.Pause
        val file = joined?.file_id ?: onNow?.file_id
        val quality = details[joined?.item_id ?: onNow?.item_id]?.files?.firstOrNull { it.id == file }?.let(::qualityFacts).orEmpty().take(3)
        EncorePictureOverlay(
            status = {
                if (touch) {
                    EncoreLiveTag(state.paused && !waits, live = word.uppercase(), dot = false)
                    Text((listOf(channel.name) + quality.map { it.label }).joinToString(" · "), color = EncoreOverPicture, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                } else {
                    Icon(encoreIcon("library-channels"), contentDescription = null, tint = Color.White, modifier = Modifier.size(16.dp))
                    Text(channel.name, color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                    Text(word, color = EncoreOverPicture, fontSize = 14.sp, maxLines = 1)
                }
            },
            title = on?.title ?: channel.name,
            facts = { if (!touch) quality.forEach { QualityPill(it, Color.White) } },
            airing = airing,
            actions = if (alone) emptyList() else if (touch) listOfNotNull(
                EncoreOverlayAction("playing", pause, pauseIcon, filled = true, enabled = !waits, act = ::togglePause),
                EncoreOverlayAction("stop", "Stop", Icons.Filled.Stop, act = onStop),
                EncoreOverlayAction(
                    "mute", if (state.muted) "Unmute" else "Mute", if (state.muted) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp, enabled = !waits,
                ) { if (!waits) onToggleMute() },
                onCaptions?.let { EncoreOverlayAction("captions", "Captions", Icons.Filled.ClosedCaption, enabled = !waits) { if (!waits) it() } },
                EncoreOverlayAction("guide", "Guide", Icons.Filled.CalendarMonth, end = true) { panel = EncoreOverlayPanel.Guide },
                EncoreOverlayAction("more", "More", Icons.Filled.MoreHoriz, remote = false) { panel = EncoreOverlayPanel.More },
            ) else listOfNotNull(
                EncoreOverlayAction("playing", pause, pauseIcon, enabled = !waits, act = ::togglePause),
                onWatchFromStart?.takeIf { going == null }?.let { EncoreOverlayAction("start", "Watch from start", Icons.Filled.Replay, act = it) },
                EncoreOverlayAction("guide", "Guide", Icons.Filled.CalendarMonth) { panel = EncoreOverlayPanel.Guide },
                EncoreOverlayAction("channels", "Channels", Icons.Filled.Tv, act = onLeave),
                EncoreOverlayAction("more", "More", Icons.Filled.MoreHoriz, remote = false) { panel = EncoreOverlayPanel.More },
            ),
            arrival = "playing",
            panel = panel,
            guide = { at -> guide(at) { panel = null; controls = touch } },
            more = buildList {
                fun choice(key: String, label: String, detail: String? = null, act: () -> Unit) = add(RemoteChoice(key, label, detail = detail) { panel = null; act(); RemoteOutcome.Applied })
                neighbour(-1)?.takeIf { it.id != channel.id }?.let { choice("previous", "Previous channel", it.name) { onGo(it) } }
                neighbour(1)?.takeIf { it.id != channel.id }?.let { choice("next", "Next channel", it.name) { onGo(it) } }
                if (touch) addAll(choices(channel))
                else {
                    choice("favorite", if (channel.favourite) "Remove from favorites" else "Add to favorites") { onFavorite(channel) }
                    choice("stop", "Stop", "Returns to Channels", onStop)
                }
                choice("report", "Report a problem") { tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) }
            },
            onDismissMore = { panel = null },
            // A finger reads the bar; only a remote goes up to it.
            place = on?.takeIf { !touch }?.let { "${liveTvTime(now)} · ${encoreDuration((it.end - now) * 1000)} left" },
            onExit = onLeave.takeIf { touch },
            note = moved.takeIf { going == null },
            left = on?.takeIf { touch && it.end > now }?.let { "${encoreDuration((it.end - now) * 1000)} left" },
        )
    }
}

/**
 * [picture], made again for each size it is given. Full screen is first laid
 * out beside a tablet's rail, which leaves a frame later, and a video surface
 * resized in place can keep drawing at its old size, small and off centre
 * (see LiveTvPlayerSurface). One made at its size has no older size to keep.
 */
@Composable
internal fun PictureOfThisSize(picture: @Composable () -> Unit) = BoxWithConstraints(Modifier.fillMaxSize()) {
    key(constraints) { picture() }
}

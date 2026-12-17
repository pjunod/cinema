@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.runtime.rememberUpdatedState
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.ui.PlayerView
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt
import tv.plurx.app.data.offline.OfflineDownloads
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.formatTime

/** Cache-only playback with the same reducer, timeline, and key adapter as online playback. */
@Composable
fun OfflinePlayerScreen(
    downloadId: String,
    onExit: () -> Unit,
    /** The viewer's touchpad choice for a table (PlayerTouchpad.kt), shared with the library player. */
    touchpadOn: Boolean = false,
    onTouchpad: (Boolean) -> Unit = {},
) {
    val records by OfflineDownloads.records.collectAsStateWithLifecycle()
    val record = records.firstOrNull { it.id == downloadId }
    val context = androidx.compose.ui.platform.LocalContext.current
    val player = remember(downloadId) { OfflineDownloads.cacheOnlyPlayer(context) }
    val surfaceFocus = remember { FocusRequester() }
    val focus = remember { PlayerControlFocus() }
    var failure by remember(downloadId) { mutableStateOf<String?>(null) }
    // Half folded on a table, the picture sits above the hinge and the
    // transport below it, as in the library player (PlayerStage.kt). A
    // download has no companion panel.
    val chromeRequest = remember { mutableStateOf(true) }
    val (stageNodeModifier, stageNode) = tv.plurx.app.ui.rememberNodeFold()
    val stageEdges = stageInsets.asPaddingValues()
    val stage = stageNode?.let { node ->
        playerStage(
            node.width, node.height, node.span, 16f / 9f, isTelevision(context), pictureInPicture = false, audioOnly = false, companionShown = false,
            cutoutTop = stageEdges.calculateTopPadding(), cutoutBottom = stageEdges.calculateBottomPadding(),
        )
    }?.withTouchpad(touchpadOn) ?: PlayerStage.Overlay
    val dockedNow = rememberUpdatedState(stage.docked)
    val dockedChrome = remember { DockedChrome(chromeRequest, dockedNow) }
    var controlsVisible by dockedChrome
    LaunchedEffect(stage.docked) { if (!stage.docked) controlsVisible = true }
    var timelineFocused by remember { mutableStateOf(false) }
    var pendingMs by remember(player) { mutableStateOf<Long?>(null) }
    var lastInteraction by remember { mutableLongStateOf(0L) }
    val touchpad = rememberDockTouchpad(stage, touchpadOn, onTouchpad, onScrubCancel = { pendingMs = null; lastInteraction += 1 })
    val dimmer = remember { DockDimmer() }
    // As in the library player: a stage change ends a drag without choosing.
    LaunchedEffect(stage::class) { pendingMs = null }
    var positionMs by remember { mutableLongStateOf(record?.positionMs ?: 0L) }
    var durationMs by remember { mutableLongStateOf(record?.durationMs ?: 0L) }
    var isPlaying by remember { mutableStateOf(true) }
    var infoOpen by remember { mutableStateOf(false) }
    // Pinned from the panel for this playback only; the offline player keeps no stored setting.
    var stripPinned by remember { mutableStateOf(false) }
    var infoNavigator by remember { mutableStateOf(PlaybackInfoNavigator()) }
    var firstFrame by remember(player) { mutableStateOf(false) }
    var playbackState by remember(player) { mutableIntStateOf(Player.STATE_IDLE) }
    val openedAtMs = remember(player) { android.os.SystemClock.elapsedRealtime() }
    var repeatCount by remember { mutableIntStateOf(0) }
    var lastFocusedControl by rememberSaveable { mutableStateOf(PlayerControlId.PlayPause) }
    var focusAfterComposition by remember { mutableStateOf<PlayerControlId?>(null) }
    var focusRequestTicket by remember { mutableIntStateOf(0) }
    // One surface for every producer on this screen. A television routes
    // through the ten-foot table; a phone or tablet through touch — the two
    // tables disagree about what a direction does, so reading one for the
    // adapter and the other for Back was a divergence waiting to be found.
    val playerSurface = playerInputSurfaceFor(currentFormFactor())

    fun poke() {
        controlsVisible = true
        lastInteraction += 1
    }

    fun inputState(): PlayerInputState = when {
        failure != null -> PlayerInputState.Failed
        infoOpen -> PlayerInputState.Info
        // Chrome-hidden first: the timeline flag is cleared by a focus
        // callback that may not have arrived yet. See PlayerScreen.
        !controlsVisible -> PlayerInputState.Hidden
        timelineFocused && pendingMs != null -> PlayerInputState.Scrub
        timelineFocused -> PlayerInputState.Timeline
        else -> PlayerInputState.Transport
    }

    fun requestFocus(control: PlayerControlId) {
        focusAfterComposition = control
        focusRequestTicket += 1
    }

    fun applyOutcome(routed: PlayerInputOutcome, input: PlayerContractInput): Boolean {
        val outcome = if (dockedNow.value) dockedOutcome(routed, input) else routed
        fun commit() {
            pendingMs?.let(player::seekTo)
            pendingMs = null
            poke()
        }

        fun focusTransport() {
            val target = lastFocusedControl.takeIf { it.isTransport } ?: PlayerControlId.PlayPause
            controlsVisible = true
            requestFocus(target)
        }

        return when (outcome) {
            PlayerInputOutcome.Reveal -> {
                poke()
                requestFocus(lastFocusedControl)
                true
            }
            PlayerInputOutcome.FocusTransport -> {
                focusTransport()
                true
            }
            PlayerInputOutcome.TogglePlay -> {
                if (player.isPlaying) player.pause() else player.play()
                poke()
                true
            }
            PlayerInputOutcome.Skip -> {
                val delta = if (input == PlayerContractInput.SkipBack || input == PlayerContractInput.Left) {
                    -PlayerInputPolicy.SKIP_STEP_MS
                } else {
                    PlayerInputPolicy.SKIP_STEP_MS
                }
                // `durationMs` is 0 until the player reports one, and a record
                // may never carry it. Clamping to it then sent every skip to
                // the start of the film.
                player.seekTo(clampToKnownDuration(player.currentPosition + delta, durationMs))
                poke()
                true
            }
            PlayerInputOutcome.Preview -> {
                if (durationMs > 0L) {
                    val sign = if (input == PlayerContractInput.Left) -1 else 1
                    pendingMs = ((pendingMs ?: player.currentPosition) + sign * PlayerInputPolicy.previewStepMs(repeatCount))
                        .coerceIn(0L, durationMs)
                }
                poke()
                true
            }
            PlayerInputOutcome.Commit -> {
                commit()
                true
            }
            PlayerInputOutcome.Cancel -> {
                pendingMs = null
                poke()
                true
            }
            PlayerInputOutcome.CancelThenFocusTransport -> {
                pendingMs = null
                focusTransport()
                poke()
                true
            }
            PlayerInputOutcome.CommitThenTogglePlay -> {
                commit()
                if (player.isPlaying) player.pause() else player.play()
                true
            }
            PlayerInputOutcome.CloseInfo -> {
                infoOpen = false
                poke()
                requestFocus(PlayerControlId.Info)
                true
            }
            PlayerInputOutcome.Hide -> {
                controlsVisible = false
                focusAfterComposition = null
                true
            }
            PlayerInputOutcome.Exit, PlayerInputOutcome.ReturnBrowser -> {
                onExit()
                true
            }
            PlayerInputOutcome.ToggleChrome -> {
                if (controlsVisible) controlsVisible = false else {
                    poke()
                    requestFocus(lastFocusedControl)
                }
                true
            }
            PlayerInputOutcome.FocusMarkerOrIgnore -> true
            PlayerInputOutcome.CancelThenFocusMarkerOrIgnore -> {
                pendingMs = null
                poke()
                true
            }
            PlayerInputOutcome.FocusRow,
            PlayerInputOutcome.Activate,
            -> {
                poke()
                false
            }
            PlayerInputOutcome.CloseMenu,
            PlayerInputOutcome.MenuFocus,
            -> false
            // Consumed for the media keys only — see PlayerScreen.
            PlayerInputOutcome.Ignore -> input == PlayerContractInput.PlayPause ||
                input == PlayerContractInput.SkipBack ||
                input == PlayerContractInput.SkipForward
        }
    }

    BackHandler {
        val input = PlayerContractInput.Back
        applyOutcome(PlayerInputPolicy.route(playerSurface, inputState(), input), input)
    }

    LaunchedEffect(downloadId) {
        val request = runCatching { OfflineDownloads.completedDownloadRequest(downloadId) }.getOrNull()
        if (request == null) {
            failure = "Download incomplete"
            return@LaunchedEffect
        }
        // The package stream keys contain only the caption selected for this download.
        player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
            .setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_TEXT, record?.subtitleIndex == null)
            .setSelectUndeterminedTextLanguage(record?.subtitleIndex != null).build()
        player.setMediaItem(request.toMediaItem(), record?.positionMs ?: 0)
        player.prepare()
        player.playWhenReady = true
    }

    DisposableEffect(player, record?.id) {
        val listener = object : Player.Listener {
            override fun onTracksChanged(tracks: androidx.media3.common.Tracks) {
                if (record?.subtitleIndex == null) return
                val text = tracks.groups.filter { it.type == androidx.media3.common.C.TRACK_TYPE_TEXT }
                    .flatMap { group -> (0 until group.length).filter { group.isTrackSupported(it) }.map { group.mediaTrackGroup to it } }
                // No ordinal inference: the offline package carries exactly the chosen rendition.
                text.singleOrNull()?.let { (group, index) ->
                    player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
                        .setOverrideForType(androidx.media3.common.TrackSelectionOverride(group, index))
                        .setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_TEXT, false).build()
                }
            }

            override fun onPlayerError(error: PlaybackException) {
                failure = "Download incomplete"
            }

            override fun onIsPlayingChanged(playing: Boolean) {
                isPlaying = playing
            }

            override fun onPlaybackStateChanged(state: Int) {
                playbackState = state
            }

            override fun onRenderedFirstFrame() {
                firstFrame = true
            }
        }
        player.addListener(listener)
        onDispose {
            val position = player.currentPosition
            val duration = player.duration.takeIf { it > 0 }
            CoroutineScope(Dispatchers.IO).launch {
                OfflineDownloads.recordProgress(downloadId, position, duration)
            }
            player.removeListener(listener)
            player.release()
        }
    }

    LaunchedEffect(player, record?.id) {
        while (true) {
            if (pendingMs == null) positionMs = player.currentPosition.coerceAtLeast(0L)
            durationMs = player.duration.takeIf { it > 0 } ?: durationMs
            delay(250)
        }
    }

    LaunchedEffect(player, record?.id) {
        while (true) {
            delay(10_000)
            OfflineDownloads.recordProgress(
                downloadId,
                player.currentPosition,
                player.duration.takeIf { it > 0 },
            )
        }
    }

    LaunchedEffect(lastInteraction, isPlaying, infoOpen, pendingMs, failure, stage.docked) {
        if (idleHideArmed(isPlaying, infoOpen, pendingMs != null, failure != null, stage.docked)) {
            delay(PlayerInputPolicy.HIDE_AFTER_MS)
            applyOutcome(
                PlayerInputPolicy.route(playerSurface, inputState(), PlayerContractInput.Idle),
                PlayerContractInput.Idle,
            )
        }
    }

    // Controls asks for its own initial focus a frame after it composes, so a
    // request made here was overwritten; the target travels in as
    // `initialFocus` instead. See PlayerScreen.
    LaunchedEffect(controlsVisible, infoOpen) {
        if (!controlsVisible && !infoOpen) {
            surfaceFocus.requestFocus()
        }
    }

    Box(
        Modifier
            .fillMaxSize()
            .then(stageNodeModifier)
            .background(Color.Black)
            .focusRequester(surfaceFocus)
            .focusable()
            .dockDimInput(dimmer)
            .playerInputAdapter(surface = playerSurface, state = ::inputState) { outcome, input, repeats ->
                repeatCount = repeats
                applyOutcome(outcome, input)
            },
    ) {
        val infoSurface = rememberInfoSurface()
        val panelOpen = infoOpen && failure == null
        val captionInsets = playbackInfoCaptionInsets(panelOpen, infoSurface)
        AndroidView(
            factory = { PlayerView(it).apply { useController = false; this.player = player } },
            update = { view ->
                // The television panel covers the trailing 40%; captions move clear of it.
                val end = (captionInsets.calculateEndPadding(LayoutDirection.Ltr).value * view.resources.displayMetrics.density).roundToInt()
                view.subtitleView?.let { if (it.paddingEnd != end) it.setPaddingRelative(0, 0, end, 0) }
            },
            // The phone sheet leaves the picture clear; the picture refits above it.
            modifier = Modifier.fillMaxSize().padding(
                combinedInsets(stage.pictureInsets(stageNode?.height ?: 0.dp), playbackInfoPictureInsets(panelOpen, infoSurface)),
            ),
        )
        if (failure == null) {
            Box(
                Modifier
                    .fillMaxSize()
                    .focusProperties { canFocus = false }
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {
                        val input = PlayerContractInput.TapSurface
                        applyOutcome(PlayerInputPolicy.route(playerSurface, inputState(), input), input)
                    },
            )
        }
        if (stage.docked) PlayerDockBackdrop(stage)
        if (controlsVisible && !infoOpen && failure == null) {
            Controls(
                stage = stage,
                window = stageNode?.let { DpSize(it.width, it.height) } ?: DpSize.Zero,
                title = record?.title ?: "Downloaded video",
                subtitle = record?.context,
                positionMs = positionMs,
                durationMs = durationMs,
                pendingMs = pendingMs,
                isPlaying = isPlaying,
                requestInitialFocus = true,
                initialFocus = focusAfterComposition ?: PlayerControlId.PlayPause,
                focusRequestTicket = focusRequestTicket,
                focus = focus,
                lastFocusedControl = lastFocusedControl,
                onControlFocused = { lastFocusedControl = it; lastInteraction += 1 },
                onTimelineFocused = { timelineFocused = it },
                onClose = {
                    PlayerInputPolicy.closeSteps(inputState()).forEach { outcome ->
                        applyOutcome(outcome, PlayerContractInput.Select)
                    }
                },
                onPlayPause = { if (player.isPlaying) player.pause() else player.play(); poke() },
                onSeekBack30 = { player.seekTo(clampToKnownDuration(player.currentPosition - 30_000, durationMs)); poke() },
                onSeekBack = { player.seekTo((player.currentPosition - PlayerInputPolicy.SKIP_STEP_MS).coerceAtLeast(0)); poke() },
                onSeekForward30 = { player.seekTo(clampToKnownDuration(player.currentPosition + 30_000, durationMs)); poke() },
                onSeekForward = { player.seekTo(clampToKnownDuration(player.currentPosition + PlayerInputPolicy.SKIP_STEP_MS, durationMs)); poke() },
                onScrub = { pendingMs = it },
                onScrubEnd = { pendingMs?.let(player::seekTo); pendingMs = null; poke() },
                onTracks = null,
                onSettings = null,
                onInfo = {
                    infoNavigator = PlaybackInfoNavigator(InfoPage.Overview)
                    infoOpen = true
                },
                onPip = null,
                touchpad = touchpad,
            )
        }
        DockDimLayer(
            dimmer,
            armed = dockDimArmed(
                tabletop = stage is PlayerStage.Tabletop, playing = isPlaying,
                waiting = playbackState == Player.STATE_BUFFERING, failed = failure != null,
                panelOpen = infoOpen || stripPinned, scrubbing = pendingMs != null, skipOffered = false,
                touchExploration = touchExplorationOn(),
            ),
            interaction = lastInteraction, stage = stage, title = record?.title ?: "Downloaded video",
            positionMs = positionMs, durationMs = durationMs, touchpad = touchpad.on,
        )
        val info = if (failure == null && (infoOpen || stripPinned)) {
            val startingMs = (android.os.SystemClock.elapsedRealtime() - openedAtMs).takeIf { !firstFrame }
            val readings = pictureReadings(player.videoSize)
            buildPlaybackInfo(
                PlaybackInfoDetails(
                    kind = SessionKind.Offline,
                    title = record?.title ?: "Downloaded video",
                    phase = when {
                        !firstFrame -> InfoPhase.Starting
                        playbackState == Player.STATE_ENDED -> InfoPhase.Ended
                        playbackState == Player.STATE_BUFFERING -> InfoPhase.Buffering
                        isPlaying -> InfoPhase.Playing
                        else -> InfoPhase.Paused
                    },
                    startingElapsedMs = startingMs,
                    fileId = record?.fileId,
                    position = "${formatTime(positionMs)} / ${formatTime(durationMs)}",
                    clientLoadedSeconds = (player.bufferedPosition - player.currentPosition).coerceAtLeast(0) / 1_000.0,
                    playerSize = readings.playerSize,
                    streamPixelAspect = readings.streamPixelAspect,
                    playerAudio = player.audioFormat?.let(::audioLabel) ?: record?.audioLabel,
                    subtitles = if (record?.subtitleIndex == null) "Off" else record.subtitleLabel,
                    subtitlesShownBy = record?.subtitleIndex?.let { "Drawn by this device" },
                    frames = videoFramesSummary(player),
                    decoder = player.videoFormat?.let { it.codecs ?: it.sampleMimeType },
                    streamRate = player.videoFormat?.bitrate?.takeIf { it > 0 }?.toLong()?.let(::formatBitrate),
                    build = "${tv.plurx.app.BuildConfig.VERSION_NAME} (${tv.plurx.app.BuildConfig.VERSION_CODE})",
                    transport = "Offline Media3 cache",
                ),
            )
        } else null
        if (panelOpen && info != null) {
            PlaybackInfoHost(
                info = info,
                navigator = infoNavigator,
                onClose = { infoOpen = false; poke(); requestFocus(PlayerControlId.Info) },
                surface = infoSurface,
                stripPinned = stripPinned,
                onToggleStrip = { stripPinned = !stripPinned },
                onPin = { stripPinned = true; infoOpen = false; poke(); requestFocus(PlayerControlId.Info) },
            )
        }
        if (info != null && stripPinned && !(panelOpen && infoSurface != InfoSurface.Television)) {
            PlaybackStatsStrip(
                info = info,
                surface = infoSurface,
                onExpand = { infoNavigator = PlaybackInfoNavigator(InfoPage.Overview); infoOpen = true },
                onClose = { stripPinned = false },
            )
        }
        failure?.let { message ->
            Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
                androidx.compose.foundation.layout.Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(message, color = Color.White)
                    TvButton(onClick = onExit, modifier = Modifier.padding(top = 12.dp)) { Text("Back") }
                }
            }
        }
    }
}

/**
 * Clamp a seek to a duration only when one is known. An offline record may
 * carry no duration and the player reports none until it has prepared, and
 * `coerceIn(0, 0)` is not "no ceiling" — it is the start of the film.
 */
internal fun clampToKnownDuration(positionMs: Long, durationMs: Long): Long =
    if (durationMs > 0L) positionMs.coerceIn(0L, durationMs) else positionMs.coerceAtLeast(0L)

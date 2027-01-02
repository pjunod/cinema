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
fun OfflinePlayerScreen(downloadId: String, onExit: () -> Unit, vm: tv.plurx.app.ui.AppViewModel? = null) {
    HoldPlaybackCarry()
    val records by OfflineDownloads.records.collectAsStateWithLifecycle()
    val record = records.firstOrNull { it.id == downloadId }
    val context = androidx.compose.ui.platform.LocalContext.current
    val player = remember(downloadId) { OfflineDownloads.cacheOnlyPlayer(context) }
    val preferences = vm?.preferences?.collectAsStateWithLifecycle()?.value
    val surfaceFocus = remember { FocusRequester() }
    val focus = remember { PlayerControlFocus() }
    val encoreBounds = remember { EncoreTransportBounds() }
    var playerView by remember { mutableStateOf<PlayerView?>(null) }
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
    }?.withTouchpad(preferences?.playerTouchpad ?: false) ?: PlayerStage.Overlay
    val dockedNow = rememberUpdatedState(stage.docked)
    val dockedChrome = remember { DockedChrome(chromeRequest, dockedNow) }
    var controlsVisible by dockedChrome
    LaunchedEffect(stage.docked) { if (!stage.docked) controlsVisible = true }
    var timelineFocused by remember { mutableStateOf(false) }
    var pendingMs by remember(player) { mutableStateOf<Long?>(null) }
    var lastInteraction by remember { mutableLongStateOf(0L) }
    // Encore's About shelf is open; a menu, to the input contract (EncorePlayerAbout.kt).
    var aboutOpen by remember { mutableStateOf(false) }
    // A hand holds the About bar mid-drag: the controls wait under it.
    var aboutHeld by remember { mutableStateOf(false) }
    // As in the library player: a stage change ends a drag without choosing.
    LaunchedEffect(stage::class) { pendingMs = null }
    // The sleep timer, the bedside view and listening, as in the library player (PlayerNight.kt).
    val television = isTelevision(context)
    val touchpad = rememberDockTouchpad(stage, preferences?.playerTouchpad ?: false, { vm?.setPlayerTouchpad(it) },
        onScrubCancel = { pendingMs = null; lastInteraction += 1 })
    val dimmer = remember { DockDimmer() }
    val coverWindow = stageNode != null && shortWindow(stageNode.width, stageNode.height, television)
    val listen = remember(player) { OfflineListen(context, player, downloadId) }
    DisposableEffect(listen) { onDispose(listen::release) }
    val night = rememberFoldNight(
        target = listen,
        eligible = !television,
        coverWindow = coverWindow,
        pictureInPicture = false,
        behaviour = preferences?.closeBehaviour ?: tv.plurx.app.data.CloseBehaviour.Stop,
        bedsideOnTent = preferences?.bedsideOnTent ?: false,
    )
    val bedsideUp = PlaybackCarry.bedside != null && coverWindow && PlaybackCarry.listen == null
    var settingsOpen by remember { mutableStateOf(false) }
    val sleepTarget = remember(player) {
        object : SleepTarget {
            override val positionMs get() = player.currentPosition
            override val durationMs get() = player.duration.coerceAtLeast(0L)
            override val playing get() = player.isPlaying
            override var volume: Float
                get() = player.volume
                set(value) { player.volume = value }
            override fun pause() = player.pause()
        }
    }
    if (!television) SleepTimerDriver(sleepTarget)
    // Stopped, a download pauses as the library player does, unless the
    // picture is off on purpose; it resumes on return if it was playing.
    val lifecycleOwner = androidx.lifecycle.compose.LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner, listen) {
        val observer = androidx.lifecycle.LifecycleEventObserver { _, _ ->
            val started = lifecycleOwner.lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.STARTED)
            night.beforeForeground(started)
            listen.owner.started = started
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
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

    // "What was that?" (docs/clients/SUBTITLE-REPLAY.md). A download carries only
    // the captions chosen for it, on throughout with nothing to switch them, so a
    // replay here is the rewind and the pill.
    val replay = remember(downloadId) { SubtitleReplaySession() }
    // The hint after a skip back; the ticket restarts its window on another one.
    var skippedBack by remember { mutableStateOf(false) }
    var skipBackTicket by remember { mutableIntStateOf(0) }
    LaunchedEffect(skipBackTicket, controlsVisible) {
        if (controlsVisible && skippedBack) delay(CHIP_MS)
        skippedBack = false
    }

    fun observeReplay() {
        if (replay.state == null) return
        // At rest on the last frame there is nothing left of the replay to play.
        val position = if (player.playbackState == Player.STATE_ENDED) Long.MAX_VALUE else player.currentPosition
        replay.observe(position, record?.subtitleIndex != null)
    }

    fun seekTo(targetMs: Long) {
        player.seekTo(targetMs)
        observeReplay()
    }

    /** A skip by a fixed step, from the buttons and the remote's own keys. */
    fun skipped(deltaMs: Long) {
        if (television && deltaMs < 0) {
            skippedBack = true
            skipBackTicket += 1
        }
    }

    /** "What was that?" False when there is nothing to replay, which leaves a held Select the tap it otherwise is. */
    fun startSubtitleReplay(): Boolean {
        if (failure != null || infoOpen) return false
        val begun = replay.begin(player.currentPosition, record?.subtitleIndex != null, candidate = null, cues = null)
        val start = begun.seekToMs ?: return false
        pendingMs = null
        seekTo(start)
        if (!player.playWhenReady) player.play()
        controlsVisible = false
        focusAfterComposition = null
        return true
    }

    fun inputState(): PlayerInputState = when {
        failure != null -> PlayerInputState.Failed
        infoOpen -> PlayerInputState.Info
        // Chrome-hidden first: the timeline flag is cleared by a focus
        // callback that may not have arrived yet. See PlayerScreen.
        !controlsVisible -> PlayerInputState.Hidden
        aboutOpen -> PlayerInputState.Menu
        timelineFocused && pendingMs != null -> PlayerInputState.Scrub
        timelineFocused -> PlayerInputState.Timeline
        else -> PlayerInputState.Transport
    }
    // About is not in the way of a skip key (EncorePlayerAbout.routed); it is this player's only menu.
    fun inputState(input: PlayerContractInput): PlayerInputState = EncorePlayerAbout.routed(inputState(), aboutOpen, input)

    fun requestFocus(control: PlayerControlId) {
        focusAfterComposition = control
        focusRequestTicket += 1
    }

    fun applyOutcome(routed: PlayerInputOutcome, input: PlayerContractInput): Boolean {
        val outcome = if (dockedNow.value) dockedOutcome(routed, input) else routed
        fun commit() {
            pendingMs?.let(::seekTo)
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
                seekTo(clampToKnownDuration(player.currentPosition + delta, durationMs))
                skipped(delta)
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
            // The held Select, or its button; a refused one stays the ordinary tap.
            PlayerInputOutcome.Replay -> startSubtitleReplay()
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
            // The About shelf is this player's one menu; it is left for the control the viewer came from.
            PlayerInputOutcome.CloseMenu -> aboutOpen.also {
                if (it) {
                    aboutOpen = false
                    focusTransport()
                    poke()
                }
            }
            PlayerInputOutcome.MenuFocus -> false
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
                // A sleep timer set for the end of this item stops here.
                if (state == Player.STATE_ENDED) sleepTarget.take(sleepItemEnded(PlaybackCarry.sleep))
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
            observeReplay()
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

    LaunchedEffect(lastInteraction, isPlaying, infoOpen, aboutOpen, aboutHeld, pendingMs, failure, stage.docked) {
        if (idleHideArmed(isPlaying, infoOpen || aboutOpen || aboutHeld, pendingMs != null, failure != null, stage.docked)) {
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
            .sleepTimerTouches { sleepTarget }
            .background(Color.Black)
            .focusRequester(surfaceFocus)
            .focusable()
            .dockDimInput(dimmer)
            .playerInputAdapter(surface = playerSurface, state = { inputState(it) }) { outcome, input, repeats ->
                repeatCount = repeats
                applyOutcome(outcome, input)
            },
    ) {
        val infoSurface = rememberInfoSurface()
        val panelOpen = infoOpen && failure == null
        val captionInsets = playbackInfoCaptionInsets(panelOpen, infoSurface)
        // About's words lift the picture with the controls, as in the library player.
        val aboutLift = rememberEncoreAboutLift(
            encoreBounds, stageNode?.let { DpSize(it.width, it.height) }, rememberPictureAspect(player),
            stays = stage != PlayerStage.Overlay || television || bedsideUp || panelOpen || failure != null,
        )
        NativeCaptionInsets(playerView, captionInsets.calculateEndPadding(LayoutDirection.Ltr), { encoreBounds.stripTop }) { aboutLift.value }
        HdrPicture(player, shown = failure == null && PlaybackCarry.listen == null)
        AndroidView(
            factory = { PlayerView(it).apply { useController = false; this.player = player } },
            update = { view ->
                view.resizeMode = if (bedsideUp) androidx.media3.ui.AspectRatioFrameLayout.RESIZE_MODE_ZOOM else androidx.media3.ui.AspectRatioFrameLayout.RESIZE_MODE_FIT
                playerView = view
            },
            // The phone sheet leaves the picture clear; the picture refits above it.
            modifier = Modifier.encoreAboutLift(aboutLift).fillMaxSize().padding(
                combinedInsets(if (bedsideUp) androidx.compose.foundation.layout.PaddingValues() else stage.pictureInsets(stageNode?.height ?: 0.dp),
                    playbackInfoPictureInsets(panelOpen, infoSurface)),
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
        if (stage.docked && !bedsideUp) PlayerDockBackdrop(stage)
        if (controlsVisible && !infoOpen && failure == null && !nightCovers(coverWindow)) {
            Controls(
                encoreBounds = encoreBounds,
                about = PlayerAbout(aboutOpen, { aboutOpen = it }, onStartOver = { seekTo(0L); poke() }, onTouched = ::poke, onHeld = { aboutHeld = it }),
                stage = stage,
                foldOptions = nightPlayerOptions(nightOptions(night.hinge, coverWindow, stage.docked && stage !is PlayerStage.Cover), night.propped) { vm?.setBedsideOnTent(it) },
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
                onSeekBack30 = { seekTo(clampToKnownDuration(player.currentPosition - 30_000, durationMs)); skipped(-30_000); poke() },
                onSeekBack = { seekTo((player.currentPosition - PlayerInputPolicy.SKIP_STEP_MS).coerceAtLeast(0)); skipped(-PlayerInputPolicy.SKIP_STEP_MS); poke() },
                onSeekForward30 = { seekTo(clampToKnownDuration(player.currentPosition + 30_000, durationMs)); poke() },
                onSeekForward = { seekTo(clampToKnownDuration(player.currentPosition + PlayerInputPolicy.SKIP_STEP_MS, durationMs)); poke() },
                onScrub = { pendingMs = it },
                onScrubEnd = { pendingMs?.let(::seekTo); pendingMs = null; poke() },
                onTracks = null,
                // The sleep timer and the foldable's choices; a television has neither.
                onSettings = if (television) null else ({ settingsOpen = true }),
                onInfo = {
                    infoNavigator = PlaybackInfoNavigator(InfoPage.Overview)
                    infoOpen = true
                },
                onPip = null,
                touchpad = touchpad,
                replayHint = television && replayHintOnScreen(
                    skippedBack, controlsVisible, null, markerOffered = false, enhancementOffered = false, replay.state != null, pendingMs != null,
                ),
                replaySpan = replay.state?.let { it.startMs..it.originMs },
                onReplay = if (television) { { startSubtitleReplay() } } else null,
            )
        }
        // Under the title while the controls are up, and in its place while they are not.
        if (television && failure == null) ReplayPill(
            replay.state,
            Modifier.align(Alignment.TopStart).padding(
                start = tv.plurx.app.ui.EncoreTvEdge,
                top = tv.plurx.app.ui.EncoreTvBottom + if (controlsVisible) 100.dp else 0.dp,
            ),
        )
        DockDimLayer(
            dimmer,
            armed = dockDimArmed(
                tabletop = stage is PlayerStage.Tabletop, playing = isPlaying,
                waiting = playbackState == Player.STATE_BUFFERING, failed = failure != null,
                panelOpen = infoOpen || settingsOpen || PlaybackCarry.listen != null || stripPinned, scrubbing = pendingMs != null, skipOffered = false,
                touchExploration = touchExplorationOn(),
            ),
            interaction = lastInteraction, stage = stage, title = record?.title ?: "Downloaded video",
            positionMs = positionMs, durationMs = durationMs, touchpad = touchpad.on,
        )
        if (failure == null && !television) PlayerNightLayer(
            night = night,
            coverWindow = coverWindow,
            playback = NightPlayback(
                title = record?.title ?: "Downloaded video", series = record?.context, artwork = null, item = "video",
                positionMs = positionMs, durationMs = durationMs, isPlaying = isPlaying,
                onPlayPause = { if (player.isPlaying) player.pause() else player.play() },
                onSeekBy = { seekTo(clampToKnownDuration(player.currentPosition + it, durationMs)) },
            ),
            onRememberBedside = { vm?.setBedsideOnTent(it) },
        )
        if (settingsOpen && failure == null) {
            PlayerPanelSurface("Playback settings", onDismiss = { settingsOpen = false; poke() }) {
                NightSettings(
                    hinge = night.hinge, item = "video",
                    behaviour = preferences?.closeBehaviour ?: tv.plurx.app.data.CloseBehaviour.Stop,
                    onBehaviour = { vm?.setCloseBehaviour(it) },
                    onTimerChosen = { choice ->
                        if (bedsideAfterTimer(choice, night.hinge, coverWindow, PlaybackCarry.listen != null)) {
                            PlaybackCarry.bedside = BedsideReason.Manual
                            vm?.setBedsideOnTent(true)
                        }
                    },
                    onDismiss = { settingsOpen = false },
                )
            }
        }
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
                    displayOutput = tv.plurx.app.data.Caps.displayOutput(context),
                    displayHdr = displayHdrLabel(tv.plurx.app.data.Caps.displayHdrTypes(context)),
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

/**
 * The downloads player's owner pause, as the library controller's: stopped
 * and not listening, a video stays paused whatever asks it to play (the media
 * notification, a headset, a car kit), and that wish is kept for the return.
 */
internal class DownloadOwnerPause(private val player: Player) : Player.Listener {
    private var ownerPaused = false
    private var requested = player.playWhenReady

    var started = true
        set(value) { field = value; apply() }
    var listening = false
        set(value) { field = value; apply() }

    init {
        player.addListener(this)
    }

    override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) {
        // The owner's own pause is not the viewer's.
        if (playWhenReady || !ownerPaused) requested = playWhenReady
        if (playWhenReady) apply()
    }

    private fun apply() {
        val step = lifecyclePlaybackTransition(ownerPaused, started, false, audioOnly = false, viewerRequested = requested, listening = listening)
        ownerPaused = step.ownerPaused
        val play = requested && !ownerPaused
        if (player.playWhenReady != play) player.playWhenReady = play
    }

    fun release() = player.removeListener(this)
}

/**
 * Listening for a download: the player has no controller, so the media
 * session the service needs is built here, only once something asks for it.
 * The session drives the raw player, so [owner] keeps a stopped video paused.
 */
private class OfflineListen(
    private val context: android.content.Context,
    private val player: androidx.media3.exoplayer.ExoPlayer,
    private val downloadId: String,
) : ListenTarget {
    val owner = DownloadOwnerPause(player)
    private var session: androidx.media3.session.MediaSession? = null
    private var listening = false
    private var held = false

    private fun session() = session ?: androidx.media3.session.MediaSession.Builder(context.applicationContext, player)
        .setId("offline-$downloadId").build().also { session = it }

    override fun setListening(on: Boolean) {
        if (on == listening) return
        listening = on
        owner.listening = on
        player.setWakeMode(if (on) androidx.media3.common.C.WAKE_MODE_NETWORK else androidx.media3.common.C.WAKE_MODE_NONE)
        if (on) PlaybackService.attach(context, session()) else if (!held) session?.let { PlaybackService.detach(context, it) }
    }

    override fun holdBackground(hold: Boolean) {
        if (hold == held) return
        held = hold
        if (hold) PlaybackService.attach(context, session()) else if (!listening) session?.let { PlaybackService.detach(context, it) }
    }

    fun release() {
        owner.release()
        session?.let {
            PlaybackService.detach(context, it)
            it.release()
        }
        session = null
    }
}

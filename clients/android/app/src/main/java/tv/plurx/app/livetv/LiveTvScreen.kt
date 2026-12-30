@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.livetv

import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.CompositionLocalProvider
import tv.plurx.app.remote.*
import kotlinx.serialization.json.*
import java.util.UUID

import tv.plurx.app.data.SentStream
import tv.plurx.app.player.HdrPicture
import tv.plurx.app.player.InfoPage
import tv.plurx.app.player.InfoPhase
import tv.plurx.app.player.LiveReadings
import tv.plurx.app.player.PlaybackInfo
import tv.plurx.app.player.PlaybackInfoDetails
import tv.plurx.app.player.PlaybackInfoHost
import tv.plurx.app.player.PlaybackInfoNavigator
import tv.plurx.app.player.PlaybackInfoSheetContent
import tv.plurx.app.player.PlaybackStatsStrip
import tv.plurx.app.player.SessionKind
import tv.plurx.app.player.SourceAudioTrack
import tv.plurx.app.player.SourcePicture
import tv.plurx.app.player.audioLabel
import tv.plurx.app.player.buildPlaybackInfo
import tv.plurx.app.player.pictureReadings
import tv.plurx.app.player.videoFramesSummary

import android.Manifest
import android.app.PictureInPictureParams
import android.content.pm.PackageManager
import android.os.Build
import android.util.Rational
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.util.Consumer
import androidx.core.app.PictureInPictureModeChangedInfo
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ViewSidebar
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.PictureInPictureAlt
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.VolumeOff
import androidx.compose.material.icons.filled.VolumeUp
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.StarBorder
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncoreMessage
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.EncoreIconButton
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.encoreCorner
import tv.plurx.app.ui.encoreCovered
import tv.plurx.app.ui.ClearOfEdge
import tv.plurx.app.ui.LocalWindowFold
import tv.plurx.app.ui.rememberNodeFold
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.TvTextButton as TextButton
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.tvFocusRing
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.foundation.focusable
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.Alignment
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.ui.PlayerView
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import tv.plurx.app.data.Session
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.reminders.ReminderAlarms
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.encorePageSides
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.rememberEntryPresentation
import tv.plurx.app.ui.LiveTvSwitcher
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.currentFormFactor
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import kotlinx.coroutines.delay

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun LiveTvScreen(
    origin: String,
    dvrController: DvrController? = null,
    /** A channel a reminder notification asked for; tuned once, when it arrives. */
    initialChannelId: String? = null,
    /** A view the shell's switcher asked for from another page; shown once. */
    requestedView: LiveTvView? = null,
    onRequestedViewShown: () -> Unit = {},
    onOpenItem: (Long) -> Unit = {},
    onOpenRecording: (String) -> Unit = {},
    onOpenRecordingActivity: () -> Unit = {},
    openRailRecordings: ((DvrChip) -> Unit)? = null,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val controller = LiveTvPlayer.get(context)
    val state by controller.state.collectAsStateWithLifecycle()
    var search by remember { mutableStateOf("") }
    var searchOpen by remember { mutableStateOf(false) }
    var fullscreen by remember { mutableStateOf(false) }
    val settings = remember(context) { SettingsStore(context) }
    val persistedView by settings.liveTvView.collectAsStateWithLifecycle(initialValue = null)
    val persistedLayout by settings.liveTvLayout.collectAsStateWithLifecycle(initialValue = null)
    val persistedMobileGuide by settings.liveTvMobileGuide.collectAsStateWithLifecycle(initialValue = null)
    var browse by rememberEntryPresentation("live:browse", origin) { mutableStateOf(LiveTvBrowseView.List) }
    var tvLayout by remember { mutableStateOf(TvLiveLayout.GuidePreview) }
    var mobileGuideGrid by remember { mutableStateOf(false) }
    var scheduleChannelId by remember { mutableStateOf<String?>(null) }
    var guideWindowStart by rememberEntryPresentation("live:guideWindowStart", origin) {
        val current = System.currentTimeMillis() / 1000
        mutableLongStateOf(current - current.mod(LiveTvGuideReducer.SLOT_SECONDS))
    }
    var tvFocusedChannelId by rememberEntryPresentation("live:tvFocusedChannelId", origin) { mutableStateOf<String?>(null) }
    var guideFocusTarget by rememberEntryPresentation("live:guideFocusTarget", origin) { mutableStateOf<LiveTvGuideFocusTarget?>(null) }
    var guideAnchorTime by rememberEntryPresentation("live:guideAnchorTime", origin) { mutableStateOf<Long?>(null) }
    // The stored choice arrives asynchronously; adopt it once, then let taps
    // own the value. Re-adopting on every emission would fight the viewer.
    // A view asked for by name wins over the saved one, which can load after it.
    val viewAsked = remember { booleanArrayOf(false) }
    LaunchedEffect(persistedView) {
        persistedView?.takeUnless { viewAsked[0] }?.let { browse = LiveTvBrowseView.fromStorage(it) }
    }
    LaunchedEffect(persistedLayout) { persistedLayout?.let { tvLayout = TvLiveLayout.fromStorage(it) } }
    LaunchedEffect(persistedMobileGuide) { persistedMobileGuide?.let { mobileGuideGrid = it == "grid" } }
    var favoritesOnly by rememberEntryPresentation("live:favoritesOnly", origin) { mutableStateOf(false) }
    var hideProtected by rememberEntryPresentation("live:hideProtected", origin) { mutableStateOf(false) }
    var inspected by rememberEntryPresentation("live:inspected", origin, browse) { mutableStateOf<LiveTvGuideFocusTarget?>(null) }
    var detail by remember { mutableStateOf<Pair<LiveTvChannel, LiveTvProgramme>?>(null) }
    var overlayVisible by remember { mutableStateOf(true) }
    var temporaryGuide by remember { mutableStateOf(false) }
    var showingInfo by remember { mutableStateOf(false) }
    // The stats strip is pinned for the channel being watched only.
    var liveStripPinned by remember { mutableStateOf(false) }
    var showingCaptions by remember { mutableStateOf(false) }
    var showingMore by remember { mutableStateOf(false) }
    var lastInteraction by remember { mutableIntStateOf(0) }
    var isInPip by remember { mutableStateOf(false) }
    var now by remember { mutableLongStateOf(System.currentTimeMillis() / 1000) }
    val scope = rememberCoroutineScope()
    val backFocus = remember { FocusRequester() }
    val formFactor = currentFormFactor()
    val television = formFactor == FormFactor.Television
    val encoreTv = LocalEncoreTv.current
    val encoreTouch = LocalEncoreTouch.current
    val liveInfo = state.watching?.takeIf { showingInfo || liveStripPinned }?.let { channel ->
        rememberLiveTvPlaybackInfo(channel, state.status, state.statusSession, controller.player, state.paused, state.statusObservedAtMs)
    }
    LaunchedEffect(state.watching?.id) { liveStripPinned = false }
    // Full screen and picture-in-picture are full-bleed video: the shell hides
    // its chrome and inset, and the system bars hide, while either holds.
    val wideBrowser = formFactor != FormFactor.Compact
    // Half folded on a table while watching: the picture takes everything
    // above the hinge and the browser everything below it, in place of the
    // top bar and of full screen, which comes back on unfolding
    // (docs/clients/ANDROID-FOLDABLES.md §4).
    val (screenNodeModifier, screenNode) = rememberNodeFold()
    val tabletopPicture = if (!television && !isInPip && liveTvHoldsPicture(state.playing, state.busy, state.watching != null)) {
        liveTvTabletopPicture(screenNode, if (wideBrowser) LiveTvTabletopMinGuide else LiveTvUprightMinGuide)
    } else null
    val tabletop = tabletopPicture != null
    // Full screen's More menu is not drawn in tabletop. Left open, it would
    // hold the remote and the idle timer with nothing on screen, and come
    // back on unfolding.
    LaunchedEffect(tabletop) { if (tabletop) showingMore = false }
    tv.plurx.app.ui.ImmersiveSurface(active = fullscreen || isInPip || tabletop)
    // `backFocus` is attached to the phone nav bar's Back button, which no
    // longer exists on television. Asking for it there is a silent no-op that
    // leaves the guide layouts opening with nothing focused; the television
    // browser seeds its own toolbar instead.
    RequestInitialFocus(backFocus, enabled = !television)
    val activity = LocalActivity.current
    DisposableEffect(controller, activity) {
        activity?.let(controller::bindDisplayMode)
        onDispose { activity?.let(controller::unbindDisplayMode) }
    }
    val componentActivity = activity as? ComponentActivity
    val canUsePip = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    // Key on the token as well: `Session.token` is a plain global, not Compose
    // state, so a profile switch that keeps this screen composed would leave
    // the application-scoped controller heartbeating the previous profile's
    // capability under the new profile's session.
    val token = Session.token.orEmpty()
    LaunchedEffect(origin, token) { controller.load(origin, token) }

    // The DVR is a second, independent surface over the same profile. It never
    // gates the lineup, the guide or a start: an unreachable DVR leaves every
    // Live TV control working and simply draws no marks.
    val dvr = dvrController
    val dvrState by remember(dvr) {
        dvr?.state ?: MutableStateFlow(DvrScreenState()).asStateFlow()
    }.collectAsStateWithLifecycle()
    var recordingsOpen by remember { mutableStateOf(false) }
    // A resized compact window may still have the embedded recordings view open.
    var dvrChip by remember { mutableStateOf(DvrChip.Upcoming) }
    LaunchedEffect(openRailRecordings != null, recordingsOpen) {
        if (openRailRecordings != null && recordingsOpen) {
            recordingsOpen = false
            openRailRecordings(dvrChip)
        }
    }
    LaunchedEffect(requestedView) {
        val wanted = requestedView ?: return@LaunchedEffect
        recordingsOpen = wanted == LiveTvView.Recordings
        val view = when (wanted) {
            LiveTvView.OnNow -> LiveTvBrowseView.List
            LiveTvView.Guide -> LiveTvBrowseView.Guide
            else -> null
        }
        if (view != null) { viewAsked[0] = true; browse = view; settings.saveLiveTvView(view.storage) }
        onRequestedViewShown()
    }
    var stopRecordingFor by remember { mutableStateOf<Pair<String, String>?>(null) }
    var deleteFileFor by remember { mutableStateOf<String?>(null) }
    var reminderNow by remember { mutableLongStateOf(now) }
    var initialChannelTuned by remember(initialChannelId) { mutableStateOf(false) }
    val notificationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { /* Denial is benign: the in-app overlay is the surface that always works. */ }
    LaunchedEffect(dvr) {
        dvr?.load()
        dvr?.startDuePoll()
    }
    DisposableEffect(dvr) {
        dvr?.setHighFrequency("live-tv", true)
        onDispose { dvr?.setHighFrequency("live-tv", false) }
    }
    // Seed the visible guide on entry/load. The profile controller also
    // invalidates it after mutations, active-ID changes and the 30-second cap.
    LaunchedEffect(dvr, state.guide?.fetched_at) { dvr?.refreshMarks() }
    LaunchedEffect(recordingsOpen, dvrChip) {
        if (!recordingsOpen) return@LaunchedEffect
        when (dvrChip) {
            DvrChip.Saved -> dvr?.refreshLibrary()
            DvrChip.Attention -> dvr?.refreshAttention()
            DvrChip.Rules -> dvr?.refreshRules()
            DvrChip.Upcoming, DvrChip.Skipped, DvrChip.Reminders, DvrChip.Manual ->
                dvr?.refreshMarks()
        }
    }
    /**
     * Ask for notifications at the moment a reminder is set, not at launch: a
     * permission prompt on the way into Live TV is a prompt for something the
     * viewer has not asked for yet.
     */
    fun remind(channelId: String, airingStart: Long) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        dvr?.remind(channelId, airingStart)
    }

    /**
     * The second press of Record series: the rules list, open on the rule the
     * server has just made. A rule created from a title-only guide is locked to
     * one channel and keeps everything, and both are decisions worth changing
     * before the next episode airs rather than after it.
     */
    fun recordSeries(channelId: String, airingStart: Long) {
        dvr?.recordSeries(channelId, airingStart) {
            recordingsOpen = true
            dvrChip = DvrChip.Rules
        }
    }

    /**
     * One verb for four meanings, exactly as the route has. The only one that
     * cannot be a single press is the last: a finished recording answers
     * `delete_file_required`, and the file goes only after the viewer has said
     * in a second, separate press that they meant the file too.
     */
    fun stopRecording(id: String) {
        val row = (dvrState.schedule + dvrState.library).firstOrNull { it.id == id }
        val activeTitle = row?.takeIf { it.recording }?.title
            ?: dvrState.overview?.active?.firstOrNull { it.recording_id == id }?.title
        if (activeTitle != null) {
            stopRecordingFor = id to activeTitle
        } else {
            dvr?.stop(id) { needsConfirmation -> deleteFileFor = needsConfirmation }
        }
    }
    // A channel replacement deliberately detaches the old decoder while busy.
    // That transient `playing = false` must not throw the viewer out of the
    // fullscreen guide; only a completed stop or terminal failure closes it.
    LaunchedEffect(state.playing, state.busy) {
        if (!state.playing && !state.busy) fullscreen = false
    }
    // The contract's four seconds. Without this the overlay never hid at all,
    // so `ten-foot · overlay · idle → hide` was a row nothing implemented.
    LaunchedEffect(lastInteraction, overlayVisible, temporaryGuide, showingInfo, showingMore, showingCaptions, state.playing, state.paused, isInPip) {
        if (!overlayVisible || temporaryGuide || showingInfo || showingMore || showingCaptions || !state.playing || state.paused || isInPip) return@LaunchedEffect
        delay(LiveTvInputPolicy.HIDE_AFTER_MS)
        overlayVisible = false
    }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = System.currentTimeMillis() / 1000
            controller.expireSourceFormats(now)
        }
    }
    // A second-by-second clock, and only while a reminder is on screen. The
    // screen's own thirty-second tick is right for "until 9:00" and wrong for a
    // bar that has to reach its end exactly when the programme starts.
    LaunchedEffect(dvrState.due.isEmpty()) {
        if (dvrState.due.isEmpty()) return@LaunchedEffect
        while (true) {
            val at = System.currentTimeMillis() / 1000
            reminderNow = at
            dvr?.expireDue(at)
            delay(1_000)
        }
    }
    // A television has no reminder notifications worth posting, so it sets no
    // alarms; the overlay is the whole story there.
    LaunchedEffect(dvrState.reminders, television) {
        if (!television) ReminderAlarms.mirror(context, dvrState.reminders)
    }
    LaunchedEffect(initialChannelId, state.channels) {
        if (initialChannelTuned || initialChannelId.isNullOrEmpty()) return@LaunchedEffect
        val target = state.channels.firstOrNull { it.id == initialChannelId } ?: return@LaunchedEffect
        initialChannelTuned = true
        controller.watch(target)
    }

    // Entering picture-in-picture drives this activity to ON_STOP, and the old
    // rule released the tuner there — which would have killed the exact case
    // picture-in-picture exists for. The predicate lives on the controller
    // because the screen is precisely the thing that is going away when it
    // matters; an ordinary back-out, with no PiP, still releases.
    LaunchedEffect(isInPip) { controller.setRetained(isInPip) }
    DisposableEffect(controller) { onDispose { controller.stopUnlessRetained() } }
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { controller.stopUnlessRetained() }
    BackHandler(fullscreen && !tabletop) {
        when {
            temporaryGuide -> temporaryGuide = false
            showingCaptions -> showingCaptions = false
            showingInfo -> showingInfo = false
            showingMore -> showingMore = false
            encoreTouch && wideBrowser -> fullscreen = false
            overlayVisible -> overlayVisible = false
            else -> fullscreen = false
        }
    }

    // Leaving full screen returns to the channel that was playing, whichever
    // was in focus when it was entered.
    LaunchedEffect(encoreTv, fullscreen, state.watching?.id) {
        val watching = state.watching?.id ?: return@LaunchedEffect
        if (!encoreTv || !fullscreen) return@LaunchedEffect
        tvFocusedChannelId = watching
        if (guideFocusTarget?.channelId != watching) { guideFocusTarget = null; guideAnchorTime = null }
    }

    // Recordings is a view over the one it was opened from, so Back returns
    // there; it used to stop the channel and leave Live TV. A tablet shows it
    // in a sheet, which closes itself; Encore's tablet shows it in the page.
    // Half folded, a remembered full screen is not drawn and the views are.
    BackHandler(recordingsOpen && (!fullscreen || tabletop) && (television || encoreTouch || !wideBrowser)) { recordingsOpen = false }

    DisposableEffect(componentActivity, canUsePip) {
        val target = componentActivity
        if (!canUsePip || target == null) {
            onDispose { }
        } else {
            val listener = Consumer<PictureInPictureModeChangedInfo> { info ->
                isInPip = info.isInPictureInPictureMode
                controller.setRetained(info.isInPictureInPictureMode)
                // Restore the chrome on the way out, exactly as the VOD screen
                // does. Clearing it with no `else` left the expanded window
                // with no title, no progress, no channel strip and no Exit,
                // permanently — the only recovery was leaving Live TV, which
                // releases the tuner.
                overlayVisible = !info.isInPictureInPictureMode
                lastInteraction += 1
            }
            target.addOnPictureInPictureModeChangedListener(listener)
            onDispose { target.removeOnPictureInPictureModeChangedListener(listener) }
        }
    }

    // Remembered on its inputs. `filter` runs `airing` per channel — a linear
    // scan of that channel's programmes — so recomputing it on every
    // recomposition made one keystroke in the search field O(channels ×
    // programmes).
    val visible = remember(state.channels, state.guide, search, favoritesOnly, hideProtected, now) {
        LiveTvGuideReducer.filter(
            channels = state.channels,
            guide = state.guide,
            options = LiveTvChannelFilter(search, favoritesOnly, hideProtected),
            now = now,
        )
    }
    val guidePageSpan = LiveTvGridMetrics.TELEVISION_VISIBLE_SLOTS *
        LiveTvGuideReducer.SLOT_SECONDS
    fun guidePage(delta: Int): Long {
        val available = state.guide?.window ?: return guideWindowStart
        val latest = maxOf(available.start, available.end - guidePageSpan)
        return (guideWindowStart + delta * guidePageSpan).coerceIn(available.start, latest)
    }
    fun guideNow(): Long {
        val current = now - now.mod(LiveTvGuideReducer.SLOT_SECONDS)
        val available = state.guide?.window ?: return current
        val latest = maxOf(available.start, available.end - guidePageSpan)
        return current.coerceIn(available.start, latest)
    }

    fun enterPip() {
        val target = componentActivity ?: return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        // Retain only if the system actually took us into PiP. Setting the flag
        // first and discarding the Boolean latched it permanently whenever PiP
        // was refused — which it is on any device where the user has turned
        // picture-in-picture off for this app — and every lifecycle release
        // path is gated on that flag. The result was a keepalive loop renewing
        // the household's only tuner against a screen nobody was on, with no
        // way back to the Stop button.
        val entered = target.enterPictureInPictureMode(
            PictureInPictureParams.Builder().setAspectRatio(Rational(16, 9)).build(),
        )
        controller.setRetained(entered)
        if (!entered) {
            controller.report("Picture-in-picture is turned off for plurx in Android settings.")
        }
    }

    // Every press decided by the shared table, exactly as the web page and the
    // Apple clients do. The one ruling this has to preserve: a direction on a
    // hidden overlay only reveals it — it never changes channel behind a
    // picture nobody can see.
    // Named `applyOutcome`, not `apply`: a local function called `apply`
    // shadows kotlin.apply inside this scope, and this file uses `.apply {}`
    // on the PlayerView a few lines below.
    fun applyOutcome(outcome: LiveTvInputOutcome): Boolean {
        when (outcome) {
            LiveTvInputOutcome.Reveal -> { overlayVisible = true; lastInteraction += 1 }
            LiveTvInputOutcome.Hide -> overlayVisible = false
            LiveTvInputOutcome.ToggleChrome -> { overlayVisible = !overlayVisible; lastInteraction += 1 }
            LiveTvInputOutcome.TogglePlay -> { controller.togglePause(); lastInteraction += 1 }
            LiveTvInputOutcome.ReturnBrowser -> {
                temporaryGuide = false
                fullscreen = false
            }
            LiveTvInputOutcome.ClosePanel -> {
                temporaryGuide = false
                showingInfo = false
                showingMore = false
                showingCaptions = false
                detail = null
            }
            LiveTvInputOutcome.Exit -> {
                controller.stop()
                onBack()
            }
            LiveTvInputOutcome.ChannelUp, LiveTvInputOutcome.ChannelDown -> {
                val delta = if (outcome == LiveTvInputOutcome.ChannelUp) -1 else 1
                val next = LiveTvGuideReducer.adjacent(visible.map { it.id }, state.watching?.id, delta)
                    ?.let { id -> visible.firstOrNull { it.id == id } }
                if (next != null) controller.requestChannel(next)
                lastInteraction += 1
            }
            // Focus movement and activation belong to the focus engine and the
            // button's own onClick; the table names them so this stays
            // exhaustive and a future row cannot land silently.
            LiveTvInputOutcome.Delegate,
            LiveTvInputOutcome.FocusControl,
            LiveTvInputOutcome.FocusCell,
            LiveTvInputOutcome.FocusPanel,
            LiveTvInputOutcome.Activate,
            -> return false
            LiveTvInputOutcome.StripPrev, LiveTvInputOutcome.StripNext,
            LiveTvInputOutcome.Tune, LiveTvInputOutcome.Ignore -> return false
        }
        return true
    }

    val surface = if (television) LiveTvInputSurface.TenFoot else LiveTvInputSurface.Touch
    fun inputState(): LiveTvInputState = when {
        !fullscreen || tabletop -> LiveTvInputState.Browser
        temporaryGuide -> LiveTvInputState.TemporaryGuide
        showingInfo -> LiveTvInputState.StreamInfo
        showingCaptions || showingMore -> LiveTvInputState.Menu
        detail != null -> LiveTvInputState.ProgrammeDetails
        overlayVisible -> LiveTvInputState.FullscreenControls
        else -> LiveTvInputState.FullscreenHidden
    }
    val remoteClient = LocalRemoteClient.current
    val remoteNavigation = LocalRemoteNavigation.current
    val remoteScope = LocalRemoteScope.current
    val remoteOwnerToken = remember(controller, remoteScope) { UUID.randomUUID().toString() }
    var remoteCaptions by remember { mutableStateOf(false) }
    data class OwnedCaption(val id: String, val label: String, val selected: Boolean, val choose: () -> RemoteOutcome)
    fun captionOptions(): List<OwnedCaption> {
        val player = controller.player ?: return emptyList()
        val text = player.currentTracks.groups.filter { it.type == androidx.media3.common.C.TRACK_TYPE_TEXT }
        if (text.isEmpty()) return emptyList()
        val options = mutableListOf(OwnedCaption("captions-off", "Off", !player.currentTracks.isTypeSelected(androidx.media3.common.C.TRACK_TYPE_TEXT)) {
            if (controller.player !== player) RemoteOutcome.Unavailable else {
                player.trackSelectionParameters = player.trackSelectionParameters.buildUpon().clearOverridesOfType(androidx.media3.common.C.TRACK_TYPE_TEXT).setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_TEXT, true).build(); RemoteOutcome.Applied
            }
        })
        text.forEachIndexed { groupIndex, group -> for (index in 0 until group.length) if (group.isTrackSupported(index)) options += OwnedCaption("caption:" + UUID.nameUUIDFromBytes((group.mediaTrackGroup.id + ":" + index + ":" + group.getTrackFormat(index).id).toByteArray()), group.getTrackFormat(index).label ?: group.getTrackFormat(index).language ?: "Caption ${index + 1}", group.isTrackSelected(index)) {
            if (controller.player !== player || group !in player.currentTracks.groups) RemoteOutcome.Unavailable else {
                player.trackSelectionParameters = player.trackSelectionParameters.buildUpon().setOverrideForType(androidx.media3.common.TrackSelectionOverride(group.mediaTrackGroup, index)).setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_TEXT, false).build(); RemoteOutcome.Applied
            }
        } }
        return options.take(64)
    }
    fun remoteCapabilities(): Set<String> = if (isInPip || showingInfo || showingMore || showingCaptions || searchOpen || recordingsOpen || stopRecordingFor != null || deleteFileFor != null) emptySet() else
        setOf("navigate", "select", "back") + (if (state.playing && !state.busy) setOf("set_playing", "stop") else emptySet()) +
            (if (captionOptions().isNotEmpty()) setOf("open_tracks", "choose_track") else emptySet())
    fun remoteDispatch(action: RemoteAction): RemoteOutcome {
        if (action.type !in remoteCapabilities()) return RemoteOutcome.Unsupported
        when (action.type) {
            "set_playing" -> return if (controller.requestRemotePlaying(action.boolean("playing") == true)) RemoteOutcome.Applied else RemoteOutcome.Unavailable
            "stop" -> { if (!controller.requestRemotePlaying(false)) return RemoteOutcome.Unavailable; controller.stop(); fullscreen = false; return RemoteOutcome.Applied }
            "open_tracks" -> { if (action.text("kind") != "subtitles" || remoteCaptions || captionOptions().isEmpty()) return RemoteOutcome.Unsupported; remoteNavigation?.changedContext(); remoteCaptions = true; return RemoteOutcome.Applied }
            "choose_track" -> {
                if (remoteNavigation?.ownedChoicesReady != true || !remoteCaptions || action.text("kind") != "subtitles") return RemoteOutcome.Unsupported
                val option = captionOptions().firstOrNull { it.id == action.text("option_id") } ?: return RemoteOutcome.Unavailable
                val result = option.choose()
                if (result == RemoteOutcome.Applied) { remoteNavigation?.dispatch(RemoteAction("back", buildJsonObject {}), remoteNavigation.context); remoteCaptions = false }
                return result
            }
        }
        if (remoteCaptions || detail != null) return remoteNavigation?.dispatch(action, remoteNavigation.context) ?: RemoteOutcome.Unavailable
        val input = when (action.type) {
            "navigate" -> when (action.text("direction")) { "left" -> LiveTvContractInput.Left; "right" -> LiveTvContractInput.Right; "up" -> LiveTvContractInput.Up; else -> LiveTvContractInput.Down }
            "select" -> LiveTvContractInput.Select
            "back" -> LiveTvContractInput.Back
            else -> return RemoteOutcome.Unsupported
        }
        val outcome = LiveTvInputPolicy.route(surface, inputState(), input)
        if (outcome == LiveTvInputOutcome.Ignore) return RemoteOutcome.Unsupported
        if (outcome in setOf(LiveTvInputOutcome.ChannelUp, LiveTvInputOutcome.ChannelDown) && LiveTvGuideReducer.adjacent(visible.map { it.id }, state.watching?.id, if (outcome == LiveTvInputOutcome.ChannelUp) -1 else 1) == null) return RemoteOutcome.Unsupported
        return if (applyOutcome(outcome)) RemoteOutcome.Applied else remoteNavigation?.dispatch(action, remoteNavigation.context) ?: RemoteOutcome.Unsupported
    }
    SideEffect {
        remoteClient?.playback?.attach(RemotePlaybackAdapter.Owner(remoteOwnerToken, remoteScope, ::remoteCapabilities, {
            state.watching?.takeIf { state.playing }?.let { channel -> buildJsonObject {
                put("media", buildJsonObject { put("type", "live_channel"); put("channel_id", channel.id) })
                put("title", RemoteWire.safeLabel(channel.title)); put("playing", !state.paused)
                put("position_ms", 0); put("duration_ms", 0)
                put("tracks", JsonArray(captionOptions().map { option -> buildJsonObject { put("kind", "subtitles"); put("option_id", option.id); put("label", RemoteWire.safeLabel(option.label)) } }))
            } }
        }, ::remoteDispatch, controller::cancelRemoteChannelGesture, { !isInPip && !showingInfo && !showingMore && !showingCaptions && !searchOpen && !recordingsOpen && stopRecordingFor == null && ((detail == null && !remoteCaptions) || remoteNavigation?.ownedChoicesReady == true) }))
    }
    DisposableEffect(remoteClient, remoteOwnerToken) { onDispose { remoteClient?.playback?.detach(remoteOwnerToken) } }
    if (isInPip || showingInfo || showingMore || showingCaptions || searchOpen || recordingsOpen || stopRecordingFor != null || deleteFileFor != null) RemoteRestricted()
    if (remoteCaptions) RemoteChoiceDialog("Captions", captionOptions().map { option -> RemoteChoice(option.id, option.label, option.selected, activate = option.choose) }) { remoteCaptions = false; lastInteraction += 1 }
    // Each host builds its own PlayerView; see LiveTvPlayerSurface. With the
    // panel open over the fullscreen picture, the phone sheet refits the
    // picture above it and the television panel moves captions out from under
    // it, as in the library player (design §3.1: captions are never covered).
    val liveInfoOver = showingInfo && fullscreen && !isInPip && !tabletop
    val livePictureInsets = tv.plurx.app.player.playbackInfoPictureInsets(liveInfoOver)
    val liveCaptionInsets = tv.plurx.app.player.playbackInfoCaptionInsets(liveInfoOver)
    val playerSurface: @Composable () -> Unit = {
        LiveTvPlayerSurface(controller, livePictureInsets, liveCaptionInsets)
    }

    val touchRecordingsPanel: @Composable (Modifier) -> Unit = { panelModifier ->
        DvrRecordingsPanel(
            dvr = dvrState,
            now = now,
            chip = dvrChip,
            onChip = { dvrChip = it },
            onOpenItem = onOpenItem,
            onOpenRecording = onOpenRecording,
            onMoreLibrary = { dvr?.refreshLibrary(more = true) },
            onMoreAttention = { dvr?.refreshAttention(more = true) },
            onMoreUpcoming = { dvr?.refreshSchedule(more = true) },
            onStop = ::stopRecording,
            onRestore = { id -> dvr?.restore(id) },
            onRuleEnabled = { id, enabled -> dvr?.setRuleEnabled(id, enabled) },
            onRuleNewOnly = { id, newOnly -> dvr?.setRuleNewOnly(id, newOnly) },
            onRuleDelete = { id -> dvr?.deleteRule(id) },
            onRuleMove = { id, delta -> dvr?.moveRule(id, delta) },
            onForgetReminder = { id -> dvr?.forgetReminder(id) },
            onManual = { channel, start, end, title ->
                dvr?.recordManual(channel, start, end, title)
            },
            modifier = panelModifier,
        )
    }


    // In parentheses: `.then` after the last branch belongs to that branch, and
    // every one of these has to measure the page for the fold.
    val screenModifier = (if (fullscreen || isInPip || tabletop) {
        Modifier.fillMaxSize()
    } else if (encoreTv) {
        Modifier.fillMaxSize().padding(horizontal = EncoreTvEdge)
    } else if (encoreTouch) {
        // A phone's picture runs to both edges; a tablet's page keeps its margin.
        Modifier.fillMaxSize().encorePageSides().windowInsetsPadding(safeDisplayInsets())
            .then(if (wideBrowser) Modifier.padding(start = 32.dp, end = 32.dp, top = 16.dp) else Modifier)
    } else {
        Modifier.fillMaxSize().windowInsetsPadding(safeDisplayInsets()).padding(16.dp)
    }).then(screenNodeModifier)
    CompositionLocalProvider(LocalRemoteLiveTune provides { channel ->
        RemoteDeferredEffect(RemoteDeferredBinding(remoteScope, controller.remoteOwnerToken, channel.id), { remoteNavigation?.scope == remoteScope }, { check -> controller.admitRemoteChannel(channel, check) })
    }) {
    Column(
        screenModifier
            // Key spellings and the handler that installs them both live in
            // LiveTvKeyAdapter, so this screen can only speak the contract's
            // vocabulary. A press on a hidden overlay is consumed whatever it
            // decides, so the focus engine cannot move focus behind a picture
            // that is showing no chrome.
            .liveTvInputAdapter(enabled = fullscreen && state.playing && !isInPip && !tabletop, surface = surface) { input ->
                val handled = applyOutcome(LiveTvInputPolicy.route(surface, inputState(), input))
                if (!handled && fullscreen && overlayVisible) lastInteraction += 1
                handled
            },
    ) {
        // The Back button, the headline, the title line and the status line
        // were four bands of chrome above the content. The phone gets a nav
        // bar; the television gets one 24 dp toolbar inside the browser.
        val phoneTopBar: @Composable () -> Unit = {
            LiveTvPhoneTopBar(
                onBack = onBack,
                backFocus = backFocus,
                onSearch = { searchOpen = true },
                onRefresh = controller::refresh,
                hideProtected = hideProtected,
                onToggleProtected = { hideProtected = !hideProtected },
                cleanupUnconfirmed = state.message.contains("leanup", ignoreCase = false),
                onRetryCleanup = { controller.stop() },
                onLeave = { controller.stop(); onBack() },
            )
        }
        if (!television && !encoreTouch && !fullscreen && !isInPip && !tabletop) phoneTopBar()
        // Encore's television page offers them in the picture's place.
        if (!encoreTv && !fullscreen && !isInPip && !recordingsOpen && !state.busy && !state.playing) {
            state.capacityOffer?.let { offer ->
                val choices = liveTvWatchableChoices(offer, state.channels)
                if (choices.isNotEmpty()) {
                    val inset = if (encoreTouch && !wideBrowser) Modifier.padding(horizontal = 16.dp) else Modifier
                    Text("Watch an available channel instead", modifier = inset)
                    FlowRow(inset, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        choices.forEach { (row, _) ->
                            TextButton(onClick = { controller.watchOffered(offer, row) }) { Text(row.offer) }
                        }
                    }
                }
            }
        }
        if (wideBrowser && (!fullscreen || tabletop) && !isInPip) {
            WideLiveTvBrowser(
                tabletopPicture = tabletopPicture,
                onInfo = if (tabletop || encoreTouch) ({ showingInfo = true }) else null,
                onPip = if (encoreTouch && canUsePip) ::enterPip else null,
                state = state,
                controller = controller,
                channels = visible,
                now = now,
                layout = tvLayout,
                browse = browse,
                search = search,
                favoritesOnly = favoritesOnly,
                hideProtected = hideProtected,
                playerSurface = playerSurface,
                onBrowse = { selected ->
                    browse = selected
                    scope.launch { settings.saveLiveTvView(selected.storage) }
                },
                onSearch = { search = it },
                onToggleFavorites = { favoritesOnly = !favoritesOnly },
                onToggleProtected = { hideProtected = !hideProtected },
                onLayout = { selected ->
                    tvLayout = selected
                    scope.launch { settings.saveLiveTvLayout(selected.storageValue) }
                },
                guideWindowStart = guideWindowStart,
                onGuideEarlier = { guideWindowStart = guidePage(-1) },
                onGuideNow = { guideWindowStart = guideNow() },
                onGuideLater = { guideWindowStart = guidePage(1) },
                canGuideEarlier = guidePage(-1) != guideWindowStart,
                canGuideLater = guidePage(1) != guideWindowStart,
                focusedChannelId = tvFocusedChannelId,
                guideFocusTarget = guideFocusTarget,
                guideAnchorTime = guideAnchorTime,
                onFocusedChannel = { tvFocusedChannelId = it.id },
                onGuideNavigation = { target, anchor ->
                    guideFocusTarget = target
                    guideAnchorTime = anchor
                    tvFocusedChannelId = target.channelId
                },
                onCaptions = { if (television) remoteCaptions = true else showingCaptions = true },
                onReload = controller::refresh,
                onClearFilters = {
                    search = ""
                    favoritesOnly = false
                    hideProtected = false
                },
                onFullscreen = { fullscreen = true; overlayVisible = true; lastInteraction += 1 },
                onFullscreenGuide = {
                    fullscreen = true
                    temporaryGuide = true
                    overlayVisible = true
                    lastInteraction += 1
                },
                inspected = inspected, onDismissPreview = { inspected = null },
                onDetail = { channel, programme ->
                    if (encoreTouch && !tabletop) {
                        val target = LiveTvGuideFocusTarget(channel.id, programme.start)
                        inspected = target
                        tvFocusedChannelId = channel.id
                        if (browse == LiveTvBrowseView.Guide) guideFocusTarget = target
                    } else detail = channel to programme
                },
                onLeave = { controller.stop(); onBack() },
                dvr = dvrState,
                recordingsOpen = recordingsOpen && (television || encoreTouch),
                onRecordings = { recordingsOpen = it },
                dvrChip = dvrChip,
                onDvrChip = { dvrChip = it },
                onOpenItem = onOpenItem,
                onOpenRecording = onOpenRecording,
                onMoreLibrary = { dvr?.refreshLibrary(more = true) },
                onMoreAttention = { dvr?.refreshAttention(more = true) },
                onMoreUpcoming = { dvr?.refreshSchedule(more = true) },
                onOpenRecordingActivity = onOpenRecordingActivity,
                onRecord = { channel, programme -> dvr?.record(channel.id, programme.start) },
                onRecordSeries = { channel, programme -> recordSeries(channel.id, programme.start) },
                onRemind = { channel, programme -> remind(channel.id, programme.start) },
                onStopRecording = ::stopRecording,
                onForgetReminder = { id -> dvr?.forgetReminder(id) },
                onRestore = { id -> dvr?.restore(id) },
                onRuleEnabled = { id, enabled -> dvr?.setRuleEnabled(id, enabled) },
                onRuleNewOnly = { id, newOnly -> dvr?.setRuleNewOnly(id, newOnly) },
                onRuleDelete = { id -> dvr?.deleteRule(id) },
                onRuleMove = { id, delta -> dvr?.moveRule(id, delta) },
                onManual = { channel, start, end, title ->
                    dvr?.recordManual(channel, start, end, title)
                },
            )
        } else {
        // An upright clamshell on a table: this phone browser, with the
        // picture and what is on above the hinge and every control below it.
        // Full screen is remembered meanwhile and returns on unfolding.
        val wholeScreen = fullscreen && !tabletop
        // In tabletop the playing channel is already on screen: choosing it
        // must not stop it and tune it again.
        fun watch(channel: LiveTvChannel) {
            if (encoreTouch && !tabletop && state.playing && state.watching?.id == channel.id) fullscreen = true
            else if (!tabletop || state.watching?.id != channel.id) controller.watch(channel)
        }
        // Encore's phone page: the picture with its title, four controls and the views.
        val encorePage = encoreTouch && !wholeScreen && !isInPip && !tabletop
        var moreOpen by remember { mutableStateOf(false) }
        if (encorePage && moreOpen) EncorePanel("Live TV", listOf(EncorePanelTab("Live TV", encoreLiveMore(
            state, dvrState, hideProtected, onProtected = { hideProtected = !hideProtected }, onRefresh = controller::refresh,
            onActivity = onOpenRecordingActivity, onCleanup = { controller.stop() }, onCaptions = { showingCaptions = true },
            onInfo = { showingInfo = true }, onPip = if (canUsePip) ::enterPip else null, onStop = { controller.stop() },
            onSearch = { searchOpen = true }, favoritesOnly = favoritesOnly, onFavorites = { favoritesOnly = !favoritesOnly },
            onReport = { tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) },
        ))), onClose = { moreOpen = false })
        val encoreControls: @Composable () -> Unit = {
            EncoreLiveControls(
                state.playing, state.paused, state.muted, stacked = true, onTogglePause = controller::togglePause, onToggleMute = controller::toggleMute,
                onFullscreen = { fullscreen = true; overlayVisible = true; lastInteraction += 1 }, onMore = { moreOpen = true },
                modifier = Modifier.padding(horizontal = 16.dp).padding(top = 12.dp),
            )
        }
        val nowBand = liveTvNowBand(tabletopPicture ?: 0.dp, androidx.compose.ui.platform.LocalDensity.current.fontScale)
        if (state.playing) {
            val tap = remember { MutableInteractionSource() }
            // Hiding the controls disposes the button that had focus, and a
            // remote press with nothing focused never reaches the input
            // adapter above, so the controls could not come back. While they
            // are hidden on a television the picture itself holds focus.
            val pictureFocus = remember { FocusRequester() }
            val pictureHoldsFocus = liveTvPictureHoldsFocus(television, wholeScreen, overlayVisible, isInPip)
            // The controls can hide behind the captions picker or programme
            // details; when either closes, focus must come back here too.
            RequestInitialFocus(pictureFocus, enabled = pictureHoldsFocus, token = remoteCaptions to (detail != null), reinforce = false)
            val picture = if (tabletopPicture != null) {
                Modifier.fillMaxWidth().height(tabletopPicture - nowBand).background(Color.Black)
            } else if (wholeScreen || isInPip) {
                Modifier.weight(1f).fillMaxWidth().background(Color.Black)
            } else if (encorePage) {
                Modifier.fillMaxWidth().aspectRatio(16f / 9f).background(Color.Black)
            } else {
                Modifier.fillMaxWidth().heightIn(min = 160.dp, max = 260.dp).background(Color.Black)
            }
            Box(
                // A tap toggles the chrome, which is the touch table's whole
                // contract for this surface. Never on a television, where the
                // D-pad owns it and a tap would be a phantom press.
                if (television) {
                    picture.focusProperties { canFocus = pictureHoldsFocus }
                        .focusRequester(pictureFocus)
                        .focusable()
                } else picture.clickable(
                    enabled = !tabletop,
                    interactionSource = tap,
                    indication = null,
                ) { applyOutcome(LiveTvInputPolicy.route(surface, inputState(), LiveTvContractInput.TapSurface)) },
            ) {
                playerSurface()
                if (encorePage) {
                    val programme = state.watching?.let { controller.airing(it, now).now }
                    EncoreLiveBadge(state.paused)
                    EncorePictureTitle(state.watching, programme, state.watching?.let { dvrRecordingContext(dvrState, it, programme, now) })
                } else if (!wholeScreen && !isInPip && !tabletop) {
                    // The chips live on the picture. Six lines of `nowBar`
                    // under it left one list row on an iPhone-sized screen.
                    Column(
                        Modifier.align(Alignment.TopStart).padding(10.dp)
                            .background(Color(0x99000000), MaterialTheme.shapes.small)
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                    ) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            state.watching?.let { watching ->
                                LiveTvStationChip(
                                    name = watching.guide_name,
                                    logo = controller.stationLogo(watching),
                                    width = 36.dp,
                                    height = 20.dp,
                                    style = MaterialTheme.typography.labelSmall,
                                    shape = MaterialTheme.shapes.small,
                                    background = Color(0x33FFFFFF),
                                    textColor = Color.White,
                                    padding = 2.dp,
                                )
                            }
                            Text(
                                "● LIVE · ${state.watching?.guide_number.orEmpty()} " +
                                    state.watching?.guide_name.orEmpty(),
                                style = MaterialTheme.typography.labelSmall,
                                color = Color.White,
                            )
                        }
                        state.watching?.let { watching ->
                            dvrRecordingContext(dvrState, watching, controller.airing(watching, now).now, now)
                                ?.let { Text("● $it", style = MaterialTheme.typography.labelSmall, color = Color.White) }
                        }
                    }
                    Row(
                        Modifier.align(Alignment.TopEnd).padding(6.dp),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        if (canUsePip) {
                            TvIconButton(onClick = ::enterPip, modifier = Modifier.size(30.dp)) {
                                Icon(
                                    Icons.Filled.PictureInPictureAlt,
                                    contentDescription = "Picture-in-picture",
                                    tint = Color.White,
                                )
                            }
                        }
                        TvIconButton(
                            onClick = { fullscreen = true },
                            modifier = Modifier.size(30.dp),
                        ) {
                            Icon(
                                Icons.Filled.Fullscreen,
                                contentDescription = "Fullscreen",
                                tint = Color.White,
                            )
                        }
                    }
                    LinearProgressIndicator(
                        progress = {
                            state.watching?.let { controller.airing(it, now).progress } ?: 0f
                        },
                        modifier = Modifier
                            .align(Alignment.BottomCenter)
                            .fillMaxWidth()
                            .height(3.dp),
                    )
                }
                if (wholeScreen && overlayVisible && !isInPip) {
                    LiveTvOverlay(
                        player = controller.player,
                        channel = state.watching,
                        airing = state.watching?.let { controller.airing(it, now) } ?: LiveTvAiring(),
                        status = state.status,
                        neighbours = visible,
                        onSelect = { controller.requestChannel(it) },
                        paused = state.paused,
                        temporaryGuide = temporaryGuide,
                        showingInfo = showingInfo,
                        moreOpen = showingMore,
                        guide = state.guide,
                        dvr = dvrState,
                        now = now,
                        onGuide = { temporaryGuide = true; lastInteraction += 1 },
                        onChannels = { fullscreen = false },
                        onTogglePause = { controller.togglePause(); lastInteraction += 1 },
                        onInfo = { showingInfo = true; lastInteraction += 1 },
                        onCaptions = { if (television) remoteCaptions = true else showingCaptions = true; lastInteraction += 1 },
                        onMore = { showingMore = true; lastInteraction += 1 },
                        onDismissMore = { showingMore = false; lastInteraction += 1 },
                        layout = tvLayout,
                        onLayout = { selected ->
                            tvLayout = selected
                            scope.launch { settings.saveLiveTvLayout(selected.storageValue) }
                            showingMore = false
                            lastInteraction += 1
                        },
                        onFuture = { selected, programme -> detail = selected to programme },
                        guideWindowStart = guideWindowStart,
                        onGuideNow = { guideWindowStart = guideNow() },
                        onGuideEarlier = { guideWindowStart = guidePage(-1) },
                        onGuideLater = { guideWindowStart = guidePage(1) },
                        canGuideEarlier = guidePage(-1) != guideWindowStart,
                        canGuideLater = guidePage(1) != guideWindowStart,
                        guideFocusTarget = guideFocusTarget,
                        guideAnchorTime = guideAnchorTime,
                        onGuideNavigation = { target, anchor ->
                            guideFocusTarget = target
                            guideAnchorTime = anchor
                            tvFocusedChannelId = target.channelId
                        },
                        onClosePanel = {
                            temporaryGuide = false
                            showingInfo = false
                            lastInteraction += 1
                        },
                        onStop = { controller.stop(); fullscreen = false },
                        onLeave = { controller.stop(); onBack() },
                        info = liveInfo,
                        stripPinned = liveStripPinned,
                        onToggleStrip = { liveStripPinned = !liveStripPinned },
                        onPin = { liveStripPinned = true; showingInfo = false; lastInteraction += 1 },
                    )
                }
                // The pinned strip, for this channel only; on a phone the open sheet replaces it.
                if (wholeScreen && !isInPip && liveStripPinned && liveInfo != null &&
                    !(showingInfo && !television)
                ) {
                    PlaybackStatsStrip(
                        info = liveInfo,
                        onExpand = { showingInfo = true; overlayVisible = true; lastInteraction += 1 },
                        onClose = { liveStripPinned = false },
                    )
                }
            }
            if (tabletopPicture != null) {
                LiveTvNowBand(
                    channel = state.watching,
                    logo = state.watching?.let(controller::stationLogo),
                    airing = state.watching?.let { controller.airing(it, now) } ?: LiveTvAiring(),
                    recording = state.watching?.let { dvrRecordingContext(dvrState, it, controller.airing(it, now).now, now) },
                    now = now,
                    modifier = Modifier.fillMaxWidth().height(nowBand),
                )
                LiveTvHinge()
                phoneTopBar()
            }
            if (encorePage) encoreControls()
            else if (!isInPip && !wholeScreen) {
                LiveTvPhoneCaption(
                    // Above the hinge the band already says what is on.
                    actionsOnly = tabletop,
                    channel = state.watching,
                    airing = state.watching?.let { controller.airing(it, now) } ?: LiveTvAiring(),
                    now = now,
                    muted = state.muted,
                    paused = state.paused,
                    onTogglePause = controller::togglePause,
                    onToggleMute = controller::toggleMute,
                    onInfo = { showingInfo = true },
                    onCaptions = { if (television) remoteCaptions = true else showingCaptions = true },
                    onStop = { controller.stop() },
                    onPip = if (tabletop && canUsePip) ::enterPip else null,
                )
            }
        } else if (tabletopPicture != null) {
            // Tuning: the picture area waits, black, with what is starting.
            Box(Modifier.fillMaxWidth().height(tabletopPicture).background(Color.Black), contentAlignment = Alignment.Center) {
                Text(state.message, color = Color.White, style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(24.dp))
            }
            LiveTvHinge()
            phoneTopBar()
            TextButton(onClick = { controller.stop() }) { Text("Stop / retry cleanup") }
        } else if (encorePage) {
            if (liveTvHoldsPicture(state.playing, state.busy, state.watching != null)) {
                EncorePictureWait(state.message)
                encoreControls()
            } else Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Live TV", style = MaterialTheme.typography.headlineMedium, fontWeight = androidx.compose.ui.text.font.FontWeight.Bold, modifier = Modifier.weight(1f))
                EncoreIconButton(Icons.Filled.Search, "Find a channel", { searchOpen = true })
                EncoreIconButton(Icons.Filled.MoreHoriz, "More", { moreOpen = true })
            }
        } else if (!isInPip) {
            TextButton(onClick = { controller.stop() }) { Text("Stop / retry cleanup") }
        }
        if (!wholeScreen && !isInPip) {
            // One 48 dp toolbar: On now · Guide · Favorites, and the count.
            // The FlowRow of four buttons and the always-visible search field
            // were another 130 dp of chrome above a one-row list.
            // Tuning in tabletop, the picture area already says this.
            val showView: (LiveTvBrowseView, Boolean) -> Unit = { selected, favorites ->
                // Favorites is a filter, not a saved browse view: only a
                // real On now / Guide choice writes `liveTvView`.
                val changed = selected != browse
                browse = selected
                favoritesOnly = favorites
                recordingsOpen = false
                if (changed && !favorites) {
                    scope.launch { settings.saveLiveTvView(selected.storage) }
                }
            }
            val switcher = LocalLiveTvSwitcher.current
            if (encorePage) {
                EncoreLiveTvSegments(
                    if (recordingsOpen) LiveTvView.Recordings else if (browse == LiveTvBrowseView.Guide) LiveTvView.Guide else LiveTvView.OnNow,
                    onView = { view ->
                        when (view) {
                            LiveTvView.Channels -> switcher?.onView(view)
                            LiveTvView.Recordings -> recordingsOpen = true
                            LiveTvView.Guide -> showView(LiveTvBrowseView.Guide, favoritesOnly)
                            LiveTvView.OnNow -> showView(LiveTvBrowseView.List, favoritesOnly)
                        }
                    },
                    Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                )
                // The picture's place says it while a channel starts.
                val waiting = !state.playing && liveTvHoldsPicture(state.playing, state.busy, state.watching != null)
                val said = listOfNotNull(
                    state.message.takeIf { it.isNotEmpty() && it != LIVE_TV_STEADY_MESSAGE && !waiting },
                    dvrState.message.takeIf { it.isNotEmpty() && !recordingsOpen },
                    state.guide?.freshness?.takeIf { it != "fresh" }?.let { if (it == "stale") "Guide is stale" else "No guide data" },
                ).joinToString(" · ")
                if (said.isNotEmpty()) Text(said, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = 16.dp).padding(bottom = 8.dp))
                if (!recordingsOpen) EncoreFilters(search, favoritesOnly, { search = "" }, { favoritesOnly = false }, Modifier.padding(horizontal = 16.dp))
            } else {
            if (!tabletop || state.playing) LiveTvStatusLine(state.message)
            LiveTvPhoneToolbar(
                browse = browse,
                favoritesOnly = favoritesOnly,
                recordings = recordingsOpen,
                onRecordings = { recordingsOpen = true },
                summary = buildString {
                    append("${state.channels.size} channels")
                    dvrState.indicatorLabel()?.let { append(" · $it") }
                    if (state.guide?.freshness != null && state.guide?.freshness != "fresh") {
                        append(if (state.guide?.freshness == "stale") " · guide is stale" else " · no guide data")
                    }
                },
                onBrowse = showView,
            )
            dvrState.indicatorLabel()?.let { label ->
                TextButton(onClick = onOpenRecordingActivity) { Text("● $label · Activity") }
            }
            }
            if (recordingsOpen) {
                // Recordings is not a saved browse view: On now and Guide are a
                // habit, and a viewer who last checked the schedule did not ask
                // for Live TV to open there next time.
                touchRecordingsPanel(Modifier.weight(1f).then(if (encorePage) Modifier.padding(horizontal = 16.dp) else Modifier))
            } else if (browse == LiveTvBrowseView.Guide && !television &&
                (formFactor != FormFactor.Compact || mobileGuideGrid)
            ) {
                val window = remember(now) { LiveTvGuideReducer.window(now) }
                // The layout allocates the whole row/cell tree; without this it
                // did so on every recomposition, including every keystroke.
                val layout = remember(state.guide, visible, window, now) {
                    LiveTvGuideReducer.gridLayout(
                        guide = state.guide,
                        channels = visible,
                        window = window,
                        now = now,
                        pxPerSlot = LiveTvGridMetrics.slotWidth.value,
                    )
                }
                LiveTvGuideGrid(
                    layout = layout,
                    slots = remember(window) { LiveTvGuideReducer.gridSlots(window) },
                    playingChannelId = state.watching?.id,
                    marks = dvrState.marks,
                    now = now,
                    onAiring = { watch(it) },
                    onFuture = { channel, programme -> detail = channel to programme },
                    modifier = Modifier.weight(1f),
                )
                if (formFactor == FormFactor.Compact) {
                    TextButton(modifier = if (encorePage) Modifier.padding(bottom = encoreCovered()) else Modifier, onClick = {
                        mobileGuideGrid = false
                        scope.launch { settings.saveLiveTvMobileGuide("schedule") }
                    }) { Text("Selected channel schedule") }
                }
            } else if (browse == LiveTvBrowseView.Guide && !television) {
                val selected = visible.firstOrNull { it.id == scheduleChannelId }
                    ?: state.watching?.takeIf { watching -> visible.any { it.id == watching.id } }
                    ?: visible.firstOrNull()
                LaunchedEffect(selected?.id) { scheduleChannelId = selected?.id }
                LiveTvMobileSchedule(
                    channel = selected,
                    channels = visible,
                    guide = state.guide,
                    now = now,
                    onChannel = { scheduleChannelId = it.id },
                    onAiring = { channel -> watch(channel) },
                    onFuture = { channel, programme -> detail = channel to programme },
                    onGrid = {
                        mobileGuideGrid = true
                        scope.launch { settings.saveLiveTvMobileGuide("grid") }
                    },
                    covered = if (encorePage) 16.dp + encoreCovered() else 0.dp,
                    modifier = Modifier.weight(1f),
                )
            } else {
                LazyColumn(
                    verticalArrangement = Arrangement.spacedBy(if (encorePage) 4.dp else 2.dp),
                    contentPadding = if (encorePage) PaddingValues(start = 8.dp, end = 8.dp, bottom = 16.dp + encoreCovered()) else PaddingValues(),
                    modifier = Modifier.weight(1f),
                ) {
                    items(visible, key = { it.id }) { channel ->
                        if (encorePage) EncoreChannelRow(
                            channel, controller.stationLogo(channel), controller.airing(channel, now), now, state.watching?.id == channel.id,
                            onSelect = { watch(channel) }, couch = false,
                        ) else LiveTvChannelRow(
                            channel = channel,
                            logo = controller.stationLogo(channel),
                            airing = controller.airing(channel, now),
                            selected = state.watching?.id == channel.id,
                            onWatch = { watch(channel) },
                        )
                    }
                }
            }
        }
        }
    }

    // A future programme gets details and no actions. There is no DVR behind
    // this, so offering "record" would be offering something that does not
    // exist.
    // A real sheet. Emitted bare, this drew programme text straight over the
    // channel list with no background, no scrim, no outside-tap dismiss and no
    // scroll — so a long synopsis (guide text is relayed third-party content
    // and only the 2 MiB document cap bounds it) pushed Close off the screen
    // and the only way out was system Back, which drops the tuner.
    if (searchOpen) {
        // The shape Apple already had: a dialog the viewer asks for, not a
        // 260 dp text field standing in the toolbar forever.
        AlertDialog(
            onDismissRequest = { searchOpen = false },
            title = { Text("Find a channel") },
            text = {
                OutlinedTextField(
                    search,
                    onValueChange = { search = it },
                    label = { Text("Number, name, or what is on") },
                    modifier = Modifier.fillMaxWidth().testTag("live-tv-channel-search").tvFocusRing(),
                    singleLine = true,
                )
            },
            confirmButton = { TextButton(onClick = { searchOpen = false }) { Text("Done") } },
            dismissButton = {
                TextButton(onClick = { search = ""; searchOpen = false }) { Text("Clear") }
            },
        )
    }
    if (wideBrowser && !television && !encoreTouch && recordingsOpen) {
        ModalBottomSheet(onDismissRequest = { recordingsOpen = false }) {
            TextButton(onClick = { recordingsOpen = false }) { Text("Close recordings") }
            touchRecordingsPanel(Modifier.fillMaxWidth().fillMaxHeight(0.85f))
        }
    }
    detail?.let { selected ->
        val (channel, programme) = selected
        val token = remember(channel.id, programme.start) { "live-programme:" + UUID.randomUUID().toString() }
        val closeKey = token + ":close"
        val watchKey = token + ":watch"
        val currentAiring = programme.start <= now && now < programme.end && channel.watchable && state.channels.any { it == channel && it.watchable }
        if (encoreTv || encoreTouch) EncoreProgrammePanel(
            channel, programme, dvrState, now,
            onWatch = { controller.watch(channel) },
            onRecord = { dvr?.record(channel.id, programme.start) },
            onRecordSeries = { recordSeries(channel.id, programme.start) },
            onRemind = { remind(channel.id, programme.start) },
            onStop = ::stopRecording,
            onForgetReminder = { id -> dvr?.forgetReminder(id) },
            onClose = { detail = null },
        ) else ModalBottomSheet(onDismissRequest = { detail = null }) {
            val owned = RemoteOwnedWindow(token, listOf(closeKey) + if (currentAiring) listOf(watchKey) else emptyList(), RemotePresentationKind.ProgrammeDetails) { if (detail == selected) detail = null }
            if (!owned) RemoteRestricted()
            val closeRequester = remember(token) { FocusRequester() }
            tv.plurx.app.ui.components.RequestInitialFocus(closeRequester, enabled = owned, reinforce = false)
            fun closeProgramme(): RemoteOutcome {
                if (detail != selected || remoteNavigation?.menuOwned(token) != true) return RemoteOutcome.StaleContext
                remoteNavigation.closeMenu(token); detail = null; return RemoteOutcome.Applied
            }
            val watchModifier = if (owned && currentAiring) Modifier.remoteAction(watchKey, "Watch") {
                if (detail != selected || remoteNavigation?.menuOwned(token) != true || !currentAiring) RemoteOutcome.StaleContext
                else { remoteNavigation.closeMenu(token); detail = null; controller.watch(channel); RemoteOutcome.Applied }
            } else Modifier
            LiveTvProgrammeDetail(
                channel,
                programme,
                actions = {
                    DvrCellActions(
                        channel = channel,
                        programme = programme,
                        dvr = dvrState,
                        now = now,
                        watchModifier = watchModifier,
                        onWatch = { detail = null; controller.watch(channel) },
                        onRecord = { dvr?.record(channel.id, programme.start) },
                        onRecordSeries = { detail = null; recordSeries(channel.id, programme.start) },
                        onRemind = { remind(channel.id, programme.start) },
                        onStop = ::stopRecording,
                        onForgetReminder = { id -> dvr?.forgetReminder(id) },
                    )
                },
                closeModifier = Modifier.remoteAction(closeKey, "Close", enabled = owned) { closeProgramme() }.focusRequester(closeRequester),
            ) { detail = null }
        }
    }
    stopRecordingFor?.let { (id, title) ->
        AlertDialog(
            onDismissRequest = { stopRecordingFor = null },
            title = { Text("Stop recording $title?") },
            text = { Text("Any captured portion will be kept. Watching continues.") },
            confirmButton = {
                TextButton(onClick = {
                    stopRecordingFor = null
                    dvr?.stop(id) { needsConfirmation -> deleteFileFor = needsConfirmation }
                }) { Text("Stop recording") }
            },
            dismissButton = {
                TextButton(onClick = { stopRecordingFor = null }) { Text("Keep recording") }
            },
        )
    }
    deleteFileFor?.let { id ->
        AlertDialog(
            onDismissRequest = { deleteFileFor = null },
            title = { Text("Delete this recording?") },
            text = { Text("The recording and its file are removed. This cannot be undone.") },
            confirmButton = {
                TextButton(onClick = {
                    deleteFileFor = null
                    dvr?.stop(id, deleteFile = true)
                }) { Text("Delete file") }
            },
            dismissButton = {
                TextButton(onClick = { deleteFileFor = null }) { Text("Keep") }
            },
        )
    }
    dvrState.due.firstOrNull()?.let { reminder ->
        // Lower-left, over whatever is on screen — and a sibling of the screen's
        // own column rather than a child of it, so it is not a row that pushes
        // the guide up by its own height.
        Box(
            Modifier
                .fillMaxSize()
                .windowInsetsPadding(safeDisplayInsets())
                .padding(16.dp),
        ) {
            ReminderOverlay(
                reminder = reminder,
                now = reminderNow,
                onWatch = {
                    dvr?.acknowledge(reminder.id)
                    state.channels.firstOrNull { it.id == reminder.channel_id }
                        ?.let { controller.watch(it) }
                },
                onRecord = { dvr?.record(reminder.channel_id, reminder.airing_start) },
                onDismiss = { dvr?.acknowledge(reminder.id) },
                modifier = Modifier.align(Alignment.BottomStart),
            )
        }
    }
    if (showingCaptions && !isInPip) {
        controller.player?.let { attached ->
            LiveTvCaptionDialog(
                player = attached,
                isCurrentPlayer = { controller.player === attached },
                onDismiss = { showingCaptions = false; lastInteraction += 1 },
            )
        }
    }
    LaunchedEffect(controller.player) { showingCaptions = false }
    // In tabletop the remembered full screen is not drawn, so info is the sheet.
    if (showingInfo && (!fullscreen || tabletop) && liveInfo != null) {
        ModalBottomSheet(
            onDismissRequest = { showingInfo = false },
            containerColor = tv.plurx.app.ui.theme.VideoChrome.background,
        ) {
            LiveTvPlaybackInformation(
                liveInfo,
                onClose = { showingInfo = false },
                stripPinned = false,
                onToggleStrip = {},
                onPin = { showingInfo = false; liveStripPinned = true; fullscreen = true },
                sheetContent = true,
            )
        }
    }
}
}

/** 64 dp of nav bar: the title, search, and everything else in one menu. */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun LiveTvPhoneTopBar(
    onBack: () -> Unit,
    backFocus: FocusRequester,
    onSearch: () -> Unit,
    onRefresh: () -> Unit,
    hideProtected: Boolean,
    onToggleProtected: () -> Unit,
    cleanupUnconfirmed: Boolean,
    onRetryCleanup: () -> Unit,
    onLeave: () -> Unit,
) {
    var moreOpen by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().height(64.dp).padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // A tab's first page has nowhere to go back to; its first control is Search.
        val tabRoot = tv.plurx.app.ui.LocalTabRoot.current
        if (!tabRoot) TextButton(onClick = onBack, modifier = Modifier.focusRequester(backFocus)) { Text("Back") }
        Text("Live TV", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(start = if (tabRoot) 12.dp else 0.dp))
        Spacer(Modifier.weight(1f))
        TvIconButton(onClick = onSearch, modifier = if (tabRoot) Modifier.focusRequester(backFocus) else Modifier) {
            Icon(Icons.Filled.Search, contentDescription = "Search channels")
        }
        Box {
            TvIconButton(onClick = { moreOpen = true }) {
                Icon(Icons.Filled.MoreVert, contentDescription = "More")
            }
            DropdownMenu(expanded = moreOpen, onDismissRequest = { moreOpen = false }) {
                DropdownMenuItem(
                    text = { Text("Refresh channels") },
                    onClick = { moreOpen = false; onRefresh() },
                )
                DropdownMenuItem(
                    text = { Text(if (hideProtected) "Show protected" else "Hide protected") },
                    onClick = { moreOpen = false; onToggleProtected() },
                )
                if (cleanupUnconfirmed) {
                    DropdownMenuItem(
                        text = { Text("Retry cleanup") },
                        onClick = { moreOpen = false; onRetryCleanup() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("Leave Live TV") },
                    onClick = { moreOpen = false; onLeave() },
                )
            }
        }
    }
}

/** One 56 dp caption line where the six-line now bar used to be. */
@Composable
internal fun LiveTvPhoneCaption(
    /** The controls alone, at full touch size, where something else says what is on. */
    actionsOnly: Boolean = false,
    channel: LiveTvChannel?,
    airing: LiveTvAiring,
    now: Long,
    muted: Boolean,
    paused: Boolean,
    onTogglePause: () -> Unit,
    onToggleMute: () -> Unit,
    onInfo: () -> Unit,
    onCaptions: () -> Unit,
    onStop: () -> Unit,
    onPip: (() -> Unit)? = null,
) {
    val detail = listOfNotNull(
        airing.now?.let { "${liveTvTime(it.start)}–${liveTvTime(it.end)}" },
        airing.now?.takeIf { it.end > now }?.let { "${(it.end - now) / 60} min left" },
        airing.next?.let { "Next: ${it.title}" },
    ).joinToString(" · ")
    Row(
        Modifier.fillMaxWidth().height(56.dp).padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = if (actionsOnly) Arrangement.SpaceEvenly else Arrangement.spacedBy(8.dp),
    ) {
        val target = if (actionsOnly) 48.dp else 32.dp
        if (!actionsOnly) Column(Modifier.weight(1f)) {
            Text(
                airing.now?.title ?: channel?.guide_name ?: "Live television",
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                detail,
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        TvIconButton(onClick = onTogglePause, modifier = Modifier.size(target)) {
            Icon(
                if (paused) Icons.Filled.PlayArrow else Icons.Filled.Pause,
                contentDescription = if (paused) "Play live" else "Pause",
            )
        }
        TvIconButton(onClick = onToggleMute, modifier = Modifier.size(target)) {
            Icon(
                if (muted) Icons.Filled.VolumeOff else Icons.Filled.VolumeUp,
                contentDescription = if (muted) "Unmute" else "Mute",
            )
        }
        TvIconButton(onClick = onCaptions, modifier = Modifier.size(target)) {
            Icon(Icons.Filled.ClosedCaption, contentDescription = "Captions")
        }
        TvIconButton(onClick = onInfo, modifier = Modifier.size(target)) {
            Icon(Icons.Filled.Info, contentDescription = "Stream info")
        }
        onPip?.let {
            TvIconButton(onClick = it, modifier = Modifier.size(target)) {
                Icon(Icons.Filled.PictureInPictureAlt, contentDescription = "Picture-in-picture")
            }
        }
        TvIconButton(onClick = onStop, modifier = Modifier.size(target)) {
            Icon(Icons.Filled.Stop, contentDescription = "Stop")
        }
    }
}

/** What is on, between the picture and the hinge of an upright clamshell. Nothing here takes a touch. */
@Composable
internal fun LiveTvNowBand(
    channel: LiveTvChannel?,
    logo: String?,
    airing: LiveTvAiring,
    recording: String?,
    now: Long,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier.background(MaterialTheme.colorScheme.background).padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            // Without its logo the chip would only repeat the name beside it.
            channel?.takeIf { logo != null }?.let {
                LiveTvStationChip(
                    name = it.guide_name,
                    logo = logo,
                    width = 36.dp,
                    height = 20.dp,
                    style = MaterialTheme.typography.labelSmall,
                    shape = MaterialTheme.shapes.small,
                    background = MaterialTheme.colorScheme.surfaceVariant,
                    textColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    padding = 2.dp,
                )
            }
            Text(
                listOfNotNull("● LIVE", channel?.let { "${it.guide_number} ${it.guide_name}" }, recording).joinToString(" · "),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Text(
            airing.now?.title ?: channel?.guide_name ?: "Live television",
            style = MaterialTheme.typography.titleLarge,
            color = MaterialTheme.colorScheme.onBackground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            listOfNotNull(
                airing.now?.let { "${liveTvTime(it.start)}–${liveTvTime(it.end)}" },
                airing.now?.takeIf { it.end > now }?.let { "${(it.end - now) / 60} min left" },
                airing.next?.let { "Next: ${it.title}" },
            ).joinToString(" · "),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Spacer(Modifier.weight(1f))
        LinearProgressIndicator(
            progress = { airing.progress ?: 0f },
            trackColor = MaterialTheme.colorScheme.surfaceVariant,
            modifier = Modifier.fillMaxWidth().height(4.dp),
        )
    }
}

/** The gap a physical hinge leaves, and room for a finger beside it. */
@Composable
private fun LiveTvHinge() {
    val fold = LocalWindowFold.current
    val gap = with(androidx.compose.ui.platform.LocalDensity.current) { fold?.let { (it.bottom - it.top).toDp() } ?: 0.dp }
    Spacer(Modifier.height(gap + 8.dp))
}

/** 48 dp: On now · Guide · Recordings · Favorites, and what the lineup holds. */
@Composable
private fun LiveTvPhoneToolbar(
    browse: LiveTvBrowseView,
    favoritesOnly: Boolean,
    recordings: Boolean,
    onRecordings: () -> Unit,
    summary: String,
    onBrowse: (LiveTvBrowseView, Boolean) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().height(48.dp).padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        LiveTvSegment("On now", !recordings && browse == LiveTvBrowseView.List && !favoritesOnly) {
            onBrowse(LiveTvBrowseView.List, false)
        }
        LiveTvSegment("Guide", !recordings && browse == LiveTvBrowseView.Guide) {
            onBrowse(LiveTvBrowseView.Guide, favoritesOnly)
        }
        LiveTvSegment("Recordings", recordings, onClick = onRecordings)
        LiveTvSegment("Favorites", !recordings && favoritesOnly) {
            onBrowse(LiveTvBrowseView.List, true)
        }
        Spacer(Modifier.weight(1f))
        Text(
            summary,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** Live TV's view switcher on a page that holds one of its views; that page's Back control where there is none. */
@Composable
internal fun LiveTvViewSwitcher(switcher: LiveTvSwitcher, shown: LiveTvView, focus: FocusRequester = remember { FocusRequester() }) {
    if (LocalEncoreTouch.current) return EncoreLiveTvSegments(
        shown, switcher.onView, Modifier.padding(bottom = 8.dp), wide = currentFormFactor() != FormFactor.Compact,
        item = { if (switcher.views[it] == shown) Modifier.focusRequester(focus) else Modifier },
    )
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        switcher.views.forEach { view ->
            LiveTvSegment(view.label, view == shown, if (view == shown) Modifier.focusRequester(focus) else Modifier) {
                if (view != shown) switcher.onView(view)
            }
        }
    }
}

@Composable
private fun LiveTvSegment(
    label: String,
    active: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val television = currentFormFactor() == FormFactor.Television
    TextButton(onClick = onClick, compact = true, modifier = modifier.semantics { selected = active }) {
        Text(
            label,
            // 13 sp is the phone's segmented-control size; a television row is
            // 28 dp tall and reads 11 sp from ten feet.
            fontSize = if (television) 11.sp else 13.sp,
            color = if (active) {
                MaterialTheme.colorScheme.primary
            } else {
                MaterialTheme.colorScheme.onSurfaceVariant
            },
        )
    }
}

@Composable
internal fun LiveTvMobileSchedule(
    channel: LiveTvChannel?,
    channels: List<LiveTvChannel>,
    guide: LiveTvGuide?,
    now: Long,
    onChannel: (LiveTvChannel) -> Unit,
    onAiring: (LiveTvChannel) -> Unit,
    onFuture: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onGrid: () -> Unit,
    /** What floats over the end of the list. */
    covered: androidx.compose.ui.unit.Dp = 0.dp,
    modifier: Modifier = Modifier,
) {
    val rowHeight = if (LocalEncoreTouch.current) 52.dp else 44.dp
    var pickerOpen by remember { mutableStateOf(false) }
    Column(modifier) {
        // The channel picker and the Grid toggle share one row, so the schedule
        // itself gets the screen. Both draw small; the row holds the 48 dp a
        // finger gets, which would otherwise reach into the first programme.
        Row(
            Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box {
                TextButton(onClick = { pickerOpen = true }, compact = true) {
                    Text(channel?.title ?: "Choose channel", fontSize = 13.sp)
                }
                DropdownMenu(expanded = pickerOpen, onDismissRequest = { pickerOpen = false }) {
                    channels.forEach { choice ->
                        DropdownMenuItem(
                            text = { Text(choice.title) },
                            onClick = { pickerOpen = false; onChannel(choice) },
                        )
                    }
                }
            }
            Spacer(Modifier.weight(1f))
            TextButton(onClick = onGrid, compact = true) { Text("Grid", fontSize = 13.sp) }
        }
        val programmes = channel?.let { LiveTvGuideReducer.channel(guide, it.id)?.programmes }.orEmpty()
            .filter { it.end > now - LiveTvGuideReducer.SLOT_SECONDS }
        LazyColumn(Modifier.weight(1f), contentPadding = PaddingValues(bottom = covered)) {
            if (channel != null && programmes.isEmpty()) {
                item {
                    TextButton(onClick = { if (channel.watchable) onAiring(channel) }, enabled = channel.watchable) {
                        Text("No programme information · Watch live")
                    }
                }
            }
            items(programmes, key = { "${it.start}:${it.end}:${it.title}" }) { programme ->
                val airing = programme.start <= now && now < programme.end
                Row(
                    Modifier.fillMaxWidth().height(rowHeight).padding(horizontal = if (LocalEncoreTouch.current) 16.dp else 12.dp)
                        .clickable {
                            // Same rule as the grid: the sheet owns the verbs,
                            // and Watch is the first of them.
                            if (channel != null) onFuture(channel, programme)
                        },
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Text(
                        liveTvTime(programme.start),
                        fontSize = 12.sp,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        programme.title,
                        fontSize = 14.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (airing) {
                        Text("NOW", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary)
                    }
                }
            }
        }
    }
}

@Composable
private fun WideLiveTvBrowser(
    state: LiveTvPlayerState,
    controller: LiveTvPlayer,
    channels: List<LiveTvChannel>,
    now: Long,
    layout: TvLiveLayout,
    browse: LiveTvBrowseView,
    search: String,
    favoritesOnly: Boolean,
    hideProtected: Boolean,
    playerSurface: @Composable () -> Unit,
    onBrowse: (LiveTvBrowseView) -> Unit,
    onSearch: (String) -> Unit,
    onToggleFavorites: () -> Unit,
    onToggleProtected: () -> Unit,
    onLayout: (TvLiveLayout) -> Unit,
    guideWindowStart: Long,
    onGuideEarlier: () -> Unit,
    onGuideNow: () -> Unit,
    onGuideLater: () -> Unit,
    canGuideEarlier: Boolean,
    canGuideLater: Boolean,
    focusedChannelId: String?,
    guideFocusTarget: LiveTvGuideFocusTarget?,
    guideAnchorTime: Long?,
    onFocusedChannel: (LiveTvChannel) -> Unit,
    onGuideNavigation: (LiveTvGuideFocusTarget, Long?) -> Unit,
    onCaptions: () -> Unit,
    onReload: () -> Unit,
    onClearFilters: () -> Unit,
    onFullscreen: () -> Unit,
    onFullscreenGuide: () -> Unit,
    onDetail: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onLeave: () -> Unit,
    dvr: DvrScreenState,
    recordingsOpen: Boolean,
    onRecordings: (Boolean) -> Unit,
    dvrChip: DvrChip,
    onDvrChip: (DvrChip) -> Unit,
    onOpenItem: (Long) -> Unit,
    onOpenRecording: (String) -> Unit,
    onMoreLibrary: () -> Unit,
    onMoreAttention: () -> Unit,
    onMoreUpcoming: () -> Unit,
    onOpenRecordingActivity: () -> Unit,
    onRecord: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onRecordSeries: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onRemind: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onStopRecording: (String) -> Unit,
    onForgetReminder: (String) -> Unit,
    onRestore: (String) -> Unit,
    onRuleEnabled: (String, Boolean) -> Unit,
    onRuleNewOnly: (String, Boolean) -> Unit,
    onRuleDelete: (String) -> Unit,
    onRuleMove: (String, Int) -> Unit,
    onManual: (String, Long, Long, String) -> Unit,
    inspected: LiveTvGuideFocusTarget?,
    onDismissPreview: () -> Unit,
    /** Half folded on a table: the picture's height above the hinge (LiveTvScreen). */
    tabletopPicture: androidx.compose.ui.unit.Dp? = null,
    /** Tabletop: stream info, which full screen offers elsewhere, joins More. */
    onInfo: (() -> Unit)? = null,
    onPip: (() -> Unit)? = null,
) {
    // Encore on a tablet. Half folded on a table it keeps the shared page.
    val touch = LocalEncoreTouch.current && tabletopPicture == null
    var layoutOpen by remember { mutableStateOf(false) }
    var moreOpen by remember { mutableStateOf(false) }
    val guideFocus = remember { FocusRequester() }
    val encore = LocalEncoreTv.current
    // The channel this page put focus on, as opposed to one the viewer moved to.
    var placedOn by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(channels, focusedChannelId) {
        if (channels.none { it.id == focusedChannelId }) {
            val oldIndex = state.channels.indexOfFirst { it.id == focusedChannelId }
            val replacement = if (oldIndex < 0) {
                channels.firstOrNull()
            } else {
                channels.minByOrNull { candidate ->
                    val candidateIndex = state.channels.indexOfFirst { it.id == candidate.id }
                    kotlin.math.abs(candidateIndex - oldIndex)
                }
            }
            replacement?.let { placedOn = it.id; onFocusedChannel(it) }
        }
    }
    // Encore arrives on the channel being watched, which a channel resumed a
    // moment after the list appears still is. A viewer who has moved stays put.
    LaunchedEffect(encore, state.watching?.id, focusedChannelId) {
        val watching = state.watching?.takeIf { encore && focusedChannelId == placedOn && it.id != placedOn } ?: return@LaunchedEffect
        if (channels.none { it.id == watching.id }) return@LaunchedEffect
        // After the list has taken its first focus, which reports itself here.
        repeat(2) { androidx.compose.runtime.withFrameNanos { } }
        placedOn = watching.id
        onFocusedChannel(watching)
    }
    // What Encore's list and guide report. Any other channel than the one the
    // page chose is the viewer's own move, and coming back to that one is too.
    fun moved(id: String) { if (id != placedOn) placedOn = null }
    val focusReported: (LiveTvChannel) -> Unit = { moved(it.id); onFocusedChannel(it) }
    val activeFocusId = if (browse == LiveTvBrowseView.Guide) {
        guideFocusTarget?.channelId ?: focusedChannelId
    } else {
        focusedChannelId
    }
    val focused = channels.firstOrNull { it.id == activeFocusId } ?: state.watching ?: channels.firstOrNull()
    val focusedAiring = focused?.let { controller.airing(it, now) } ?: LiveTvAiring()
    val focusedProgramme = if (browse == LiveTvBrowseView.Guide && focused != null) {
        guideFocusTarget?.programmeStart?.let { start ->
            LiveTvGuideReducer.channel(state.guide, focused.id)?.programmes?.firstOrNull { it.start == start }
        }
    } else {
        null
    } ?: focusedAiring.now

    var searchOpen by remember { mutableStateOf(false) }
    val type = LiveTvTypography.current()
    val switcher = LocalLiveTvSwitcher.current

    // Tabletop: the picture fills the half above the hinge, the same player
    // drawn by one more host (LiveTvPlayerSurface); everything else is below.
    if (tabletopPicture != null) {
        Box(Modifier.fillMaxWidth().height(tabletopPicture).background(Color.Black)) {
            playerSurface()
            // A channel change keeps tabletop: the picture area waits, black,
            // with what is starting, until the new channel attaches.
            if (!state.playing) {
                Text(
                    state.message,
                    color = Color.White,
                    style = type.primary,
                    modifier = Modifier.align(Alignment.Center).padding(16.dp),
                )
            }
        }
        LocalWindowFold.current?.let { fold ->
            val density = androidx.compose.ui.platform.LocalDensity.current
            Spacer(Modifier.height(with(density) { (fold.bottom - fold.top).toDp() } + 8.dp))
        } ?: Spacer(Modifier.height(8.dp))
    }

    // One 24 dp row. Earlier / Now / Later moved into the grid header, Return
    // to live went away because the picture is a focus target, and the search
    // field became a dialog — three bands of chrome became one.
    // `heightIn`, not `height`: an 11 sp label inside `TvCompactContentPadding`
    // is about 23 dp, so a fixed 24 dp row clips as soon as the television's
    // font scale moves at all. The trailing actions are declared before the
    // status text takes the slack, so a long search term cannot push Layout
    // and More off the row.
    // Tabletop draws edge to edge for the picture; the rest keeps a margin.
    val tabletopMargin = if (tabletopPicture != null) 16.dp else 0.dp
    val status = buildString {
        val shown = channels.size
        val total = state.channels.size
        append(if (shown == total) "$total channels" else "$shown of $total channels")
        if (state.playing) append(" · 1 tuner in use")
        dvr.indicatorLabel()?.let { append(" · $it") }
        state.guide?.freshness?.takeIf { it != "fresh" }?.let {
            append(if (it == "stale") " · guide is stale" else " · no guide data")
        }
        // Encore's On now says it in the picture's place.
        state.message.takeIf { it.isNotEmpty() && it != LIVE_TV_STEADY_MESSAGE && !(encore && !recordingsOpen && browse == LiveTvBrowseView.List) }
            ?.let { append(" · $it") }
        // The programme panel closes on a choice, so what came of it is said here.
        if (encore) dvr.message.takeIf { it.isNotEmpty() }?.let { append(" · $it") }
    }
    val viewFocus = remember { FocusRequester() }
    if (encore) EncoreLiveTvHeader(
        shown = if (recordingsOpen) LiveTvView.Recordings else if (browse == LiveTvBrowseView.Guide) LiveTvView.Guide else LiveTvView.OnNow,
        onView = { view ->
            if (view == LiveTvView.Channels) switcher?.onView(view)
            else {
                onRecordings(view == LiveTvView.Recordings)
                if (view != LiveTvView.Recordings) onBrowse(if (view == LiveTvView.Guide) LiveTvBrowseView.Guide else LiveTvBrowseView.List)
            }
        },
        status = if (recordingsOpen) dvrStatusLine(dvr) else status,
        viewFocus = viewFocus,
    ) {
        if (!recordingsOpen) {
            EncoreChip(
                "Favorites", onToggleFavorites, selected = favoritesOnly,
                icon = if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder,
            )
            EncoreChip(null, { searchOpen = true }, value = search.take(16).ifEmpty { null }, icon = Icons.Filled.Search, description = "Find a channel")
        }
        EncoreChip(null, { moreOpen = true }, icon = Icons.Filled.MoreHoriz, description = "More")
    } else if (touch) Column(Modifier.padding(bottom = 16.dp)) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Box(Modifier.weight(1f)) { EncoreLiveTvSegments(
            if (recordingsOpen) LiveTvView.Recordings else if (browse == LiveTvBrowseView.Guide) LiveTvView.Guide else LiveTvView.OnNow,
            onView = { view ->
                if (view == LiveTvView.Channels) switcher?.onView(view)
                else {
                    onRecordings(view == LiveTvView.Recordings)
                    if (view != LiveTvView.Recordings) onBrowse(if (view == LiveTvView.Guide) LiveTvBrowseView.Guide else LiveTvBrowseView.List)
                }
            },
            wide = true,
        ) }
        if (!recordingsOpen) {
            EncoreIconButton(Icons.Filled.Search, if (search.isEmpty()) "Find a channel" else "Find a channel: $search", { searchOpen = true }, on = search.isNotEmpty())
            EncoreIconButton(if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder, "Favorites", onToggleFavorites, on = favoritesOnly)
            EncoreIconButton(Icons.AutoMirrored.Filled.ViewSidebar, "Change layout", { layoutOpen = true })
        }
    }
    // Only what the picture's place does not already say.
    val said = listOf(state.message.takeIf { it != LIVE_TV_STEADY_MESSAGE && browse == LiveTvBrowseView.Guide }.orEmpty(), dvr.message).filter { it.isNotEmpty() && !recordingsOpen }.joinToString(" · ")
    if (said.isNotEmpty()) Text(said, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(top = 8.dp))
    } else FlowRow(
        Modifier.fillMaxWidth().padding(horizontal = tabletopMargin).padding(bottom = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        // Leaving and stopping are basic controls, so they lead the row
        // rather than closing out the More menu. Opened from the shell's
        // navigation there is no page to leave to: Stop still leads.
        if (!tv.plurx.app.ui.LocalTabRoot.current) TextButton(onClick = onLeave, compact = true, modifier = Modifier.testTag("live-tv-leave")) {
            Text("‹ Leave", style = type.primary)
        }
        if (state.playing) {
            TextButton(onClick = { controller.stop() }, compact = true, modifier = Modifier.testTag("live-tv-stop")) {
                Text("■ Stop", style = type.primary)
            }
        }
        LiveTvSegment("On now", !recordingsOpen && browse == LiveTvBrowseView.List) {
            onRecordings(false)
            onBrowse(LiveTvBrowseView.List)
        }
        LiveTvSegment(
            "Guide",
            !recordingsOpen && browse == LiveTvBrowseView.Guide,
            Modifier.focusRequester(guideFocus),
        ) {
            onRecordings(false)
            onBrowse(LiveTvBrowseView.Guide)
        }
        LiveTvSegment("Recordings", recordingsOpen) { onRecordings(true) }
        switcher?.takeIf { LiveTvView.Channels in it.views }?.let { switcher ->
            LiveTvSegment(LiveTvView.Channels.label, false) { switcher.onView(LiveTvView.Channels) }
        }
        // Tabletop drops the status line so the toolbar keeps to one row.
        if (tabletopPicture == null) Text(
            status,
            style = type.secondary,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.width(180.dp),
        )
        dvr.indicatorLabel()?.let { label ->
            TextButton(onClick = onOpenRecordingActivity, compact = true) {
                Text("● $label", style = type.primary)
            }
        }
        TextButton(onClick = onToggleFavorites, compact = true) {
            Text(if (favoritesOnly) "★ All" else "★ Favorites", style = type.primary)
        }
        TextButton(onClick = { searchOpen = true }, compact = true) {
            Text(
                if (search.isEmpty()) "⌕ Search" else "⌕ ${search.take(12)}",
                style = type.primary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Box {
            TextButton(onClick = { layoutOpen = true }, compact = true) {
                Text("Layout", style = type.primary)
            }
            DropdownMenu(expanded = layoutOpen, onDismissRequest = { layoutOpen = false }) {
                TvLiveLayout.offered.forEach { choice ->
                    DropdownMenuItem(
                        text = {
                            Text(choice.label + if (choice == layout.presented) " · Selected" else "")
                        },
                        onClick = { layoutOpen = false; onLayout(choice) },
                    )
                }
            }
        }
        Box {
            TextButton(onClick = { moreOpen = true }, compact = true) {
                Text("More", style = type.primary)
            }
            DropdownMenu(expanded = moreOpen, onDismissRequest = { moreOpen = false }) {
                if (state.playing) {
                    DropdownMenuItem(
                        text = { Text("Captions") },
                        onClick = { moreOpen = false; onCaptions() },
                    )
                }
                if (state.playing && onInfo != null) {
                    DropdownMenuItem(
                        text = { Text("Stream info") },
                        onClick = { moreOpen = false; onInfo() },
                    )
                }
                DropdownMenuItem(
                    text = { Text("Refresh channels") },
                    enabled = !state.busy,
                    onClick = { moreOpen = false; onReload() },
                )
                DropdownMenuItem(
                    text = { Text(if (hideProtected) "Show protected" else "Hide protected") },
                    onClick = { moreOpen = false; onToggleProtected() },
                )
            }
        }
    }

    if (touch && layoutOpen) EncorePanel("Layout", listOf(EncorePanelTab("Layout", TvLiveLayout.offered.map { choice ->
        RemoteChoice(choice.storageValue, choice.label, choice == layout.presented) { onLayout(choice); RemoteOutcome.Applied }
    })), onClose = { layoutOpen = false })
    if ((encore || touch) && moreOpen) EncorePanel("Live TV", listOf(EncorePanelTab("Live TV", encoreLiveMore(
        state, dvr, hideProtected, onProtected = onToggleProtected, onRefresh = onReload, onActivity = onOpenRecordingActivity,
        onCleanup = { controller.stop() }, onCaptions = onCaptions, onMute = if (touch) null else controller::toggleMute,
        onInfo = onInfo, onPip = onPip, onStop = if (touch) ({ controller.stop() }) else null,
        onReport = if (touch) ({ tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) }) else null,
    ))), onClose = { moreOpen = false })

    if (searchOpen) {
        AlertDialog(
            onDismissRequest = { searchOpen = false },
            title = { Text("Find a channel") },
            text = {
                OutlinedTextField(
                    value = search,
                    onValueChange = onSearch,
                    label = { Text("Number, name, or what is on") },
                    modifier = Modifier.fillMaxWidth().testTag("live-tv-channel-search").tvFocusRing(),
                    singleLine = true,
                )
            },
            confirmButton = { TextButton(onClick = { searchOpen = false }) { Text("Done") } },
            dismissButton = {
                TextButton(onClick = { onSearch(""); searchOpen = false }) { Text("Clear") }
            },
        )
    }

    if (recordingsOpen) {
        // Before the empty-lineup screen deliberately: the schedule, the
        // library and the rules are all worth reading on a server whose tuner
        // is unreachable, and an unreachable tuner is exactly when the lineup
        // is empty.
        DvrRecordingsPanel(
            dvr = dvr,
            now = now,
            chip = dvrChip,
            onChip = onDvrChip,
            onOpenItem = onOpenItem,
            onOpenRecording = onOpenRecording,
            onMoreLibrary = onMoreLibrary,
            onMoreAttention = onMoreAttention,
            onMoreUpcoming = onMoreUpcoming,
            onStop = onStopRecording,
            onRestore = onRestore,
            onRuleEnabled = onRuleEnabled,
            onRuleNewOnly = onRuleNewOnly,
            onRuleDelete = onRuleDelete,
            onRuleMove = onRuleMove,
            onForgetReminder = onForgetReminder,
            onManual = onManual,
            modifier = Modifier.fillMaxSize(),
        )
        return
    }

    if (encore && channels.isEmpty() || touch && channels.isEmpty() && !state.playing) {
        RequestInitialFocus(viewFocus, enabled = state.channels.isEmpty() && state.busy)
        if (state.busy) Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Text(state.message, style = type.primary) }
        else if (state.channels.isEmpty()) EncoreMessage(state.message, "Try again", onReload)
        else EncoreMessage("No channel matches.", "Show every channel", onClearFilters, arrives = false)
        return
    }
    if (channels.isEmpty()) {
        Box(Modifier.fillMaxSize().background(Color.Black)) {
            // In tabletop the picture is already drawn above the hinge.
            if (state.playing && tabletopPicture == null) playerSurface()
            Column(
                Modifier.align(Alignment.Center)
                    .background(MaterialTheme.colorScheme.surface.copy(alpha = 0.94f)).padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    state.message.takeIf { it.isNotEmpty() && state.channels.isEmpty() }
                        ?: "No matching channels. Clear search or filters.",
                    style = type.primary,
                )
                TextButton(onClick = onClearFilters, compact = true) { Text("Clear filters") }
            }
        }
        return
    }

    val selectAiring: (LiveTvChannel) -> Unit = { channel ->
        onFocusedChannel(channel)
        // Choosing the channel being watched goes full screen, except on a
        // table, where full screen would put the hinge through the picture.
        if (state.watching?.id == channel.id && state.playing) {
            if (tabletopPicture == null) onFullscreen()
        } else {
            controller.watch(channel)
        }
    }
    val selectedChannel = channels.firstOrNull { touch && it.id == inspected?.channelId }
    val selected = selectedChannel?.let { channel ->
        LiveTvGuideReducer.channel(state.guide, channel.id)?.programmes?.firstOrNull { it.start == inspected?.programmeStart }
    }
    BackHandler(selected != null && !moreOpen && !searchOpen && !layoutOpen) { onDismissPreview() }
    fun watchFromGuide(channel: LiveTvChannel) {
        if (!channel.watchable) return
        val current = controller.airing(channel, now).now
        if (current == null) onDismissPreview() else onDetail(channel, current)
        onFocusedChannel(channel)
        if (!state.playing || state.watching?.id != channel.id) controller.watch(channel)
        onFullscreen()
    }
    @Composable
    fun programmeDetails(channel: LiveTvChannel, programme: LiveTvProgramme) {
        EncoreProgrammePanel(
            channel, programme, dvr, now, onWatch = { watchFromGuide(channel) },
            onRecord = { onRecord(channel, programme) }, onRecordSeries = { onRecordSeries(channel, programme) },
            onRemind = { onRemind(channel, programme) }, onStop = onStopRecording, onForgetReminder = onForgetReminder,
            inline = true, onClose = onDismissPreview,
        )
    }
    val paging = LiveTvGuidePaging(
        canEarlier = canGuideEarlier,
        canLater = canGuideLater,
        onEarlier = onGuideEarlier,
        onNow = onGuideNow,
        onLater = onGuideLater,
    )

    if (encore) {
        if (browse == LiveTvBrowseView.Guide) LiveTvTelevisionGrid(
            state = state, channels = channels, now = now, guideWindowStart = guideWindowStart, paging = paging,
            playingChannelId = state.watching?.id, marks = dvr.marks, onAiring = selectAiring, onFuture = onDetail,
            guideFocusTarget = guideFocusTarget, guideAnchorTime = guideAnchorTime, onGuideNavigation = { target, anchor -> moved(target.channelId); onGuideNavigation(target, anchor) },
            onFocusedChannel = focusReported, onToolbarBoundary = { viewFocus.requestFocus() },
            modifier = Modifier.fillMaxSize(),
        ) else Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
            val shown = state.watching ?: focused
            val firstAction = remember { FocusRequester() }
            EncoreWatchPane(
                firstAction,
                state, shown, shown?.let { controller.airing(it, now) }?.now, now, dvr, playerSurface,
                onFullscreen = onFullscreen, onWatch = selectAiring, onStop = { controller.stop() }, onOffer = controller::watchOffered,
                onRecord = onRecord, onStopRecording = onStopRecording, modifier = Modifier.width(520.dp),
            )
            ClearOfEdge {
                LiveTvOnNowList(
                    channels = channels, controller = controller, now = now, watchingChannelId = state.watching?.id,
                    focusedChannelId = focusedChannelId, onFocused = focusReported, onSelect = selectAiring,
                    // By position, Left would find the toolbar from the first rows.
                    modifier = Modifier.weight(1f).focusProperties { onExit = { if (requestedFocusDirection == FocusDirection.Left) runCatching { firstAction.requestFocus() } } },
                )
            }
        }
        return
    }

    // Encore's tablet: the picture, its controls and what follows on one side,
    // the channels on the other; one over the other in a narrow window.
    if (touch && browse == LiveTvBrowseView.List && layout.presented == TvLiveLayout.GuidePreview) {
        val shown = state.watching ?: focused
        val programme = shown?.let { controller.airing(it, now) }?.now
        val following = shown?.let { LiveTvGuideReducer.channel(state.guide, it.id) }?.programmes.orEmpty().filter { it.start > now }.take(3)
        val list: @Composable (Modifier) -> Unit = { at ->
            LiveTvOnNowList(
                channels = channels, controller = controller, now = now, watchingChannelId = state.watching?.id, focusedChannelId = focusedChannelId,
                onFocused = onFocusedChannel, onSelect = ::watchFromGuide, modifier = at,
                onInspect = { channel -> controller.airing(channel, now).now?.let { onDetail(channel, it) } ?: watchFromGuide(channel) },
                inspectedId = inspected?.channelId,
            )
        }
        // On a phone held sideways the picture gives way so its controls stay in sight.
        val pane: @Composable (Modifier, Boolean, androidx.compose.ui.unit.Dp) -> Unit = { at, whole, tallest ->
            if (selectedChannel != null && selected != null) Column(at.verticalScroll(rememberScrollState()).padding(bottom = 12.dp)) {
                if (whole) EncoreProgrammeArtwork(selectedChannel, selected, controller.stationLogo(selectedChannel),
                    Modifier.fillMaxWidth().heightIn(max = tallest).aspectRatio(16f / 9f))
                programmeDetails(selectedChannel, selected)
            } else Column(at.then(if (whole) Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp + encoreCovered()) else Modifier)) {
                Box(Modifier.heightIn(max = tallest).aspectRatio(16f / 9f).clip(encoreCorner()).background(Color.Black).clickable(enabled = state.playing, onClickLabel = "Full screen", onClick = onFullscreen)) {
                    if (state.playing) { playerSurface(); EncoreLiveBadge(state.paused) }
                    else EncorePictureWait(state.message)
                }
                EncoreLiveControls(
                    state.playing, state.paused, state.muted, stacked = false, onTogglePause = controller::togglePause, onToggleMute = controller::toggleMute,
                    onFullscreen = onFullscreen, onMore = { moreOpen = true }, modifier = Modifier.padding(vertical = 16.dp),
                )
                EncoreUpNext(shown, programme, if (whole) following else emptyList(), shown?.let { dvrRecordingContext(dvr, it, programme, now) }, now) { next -> shown?.let { onDetail(it, next) } }
            }
        }
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val stackedPreviewHeight = maxHeight * .56f
            val tallest = (maxHeight - encoreCovered() - 80.dp).coerceAtLeast(120.dp)
            if (maxWidth >= 720.dp && maxWidth > maxHeight || maxHeight < 480.dp) Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                pane(Modifier.weight(0.623f).fillMaxHeight(), true, tallest)
                list(Modifier.weight(0.377f).fillMaxHeight())
            } else Column(Modifier.fillMaxSize()) {
                pane(Modifier.fillMaxWidth().heightIn(max = stackedPreviewHeight), false, tallest)
                list(Modifier.weight(1f).fillMaxWidth())
            }
        }
        return
    }

    // Tabletop: under the toolbar, what is on and the guide or On now list.
    if (tabletopPicture != null) {
        Column(Modifier.fillMaxSize().padding(horizontal = tabletopMargin)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    listOfNotNull(
                        state.watching?.let { "${it.guide_number} ${it.guide_name}" },
                        state.watching?.let { controller.airing(it, now).now?.title },
                    ).joinToString(" · ").ifEmpty { "Guide" },
                    style = type.primary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                TextButton(onClick = onCaptions, enabled = state.playing, compact = true) { Text("Captions", style = type.primary) }
            }
            if (browse == LiveTvBrowseView.Guide) {
                LiveTvTelevisionGrid(
                    state = state,
                    channels = channels,
                    now = now,
                    guideWindowStart = guideWindowStart,
                    paging = paging,
                    playingChannelId = state.watching?.id,
                    marks = dvr.marks,
                    onAiring = selectAiring,
                    onFuture = onDetail,
                    guideFocusTarget = guideFocusTarget,
                    guideAnchorTime = guideAnchorTime,
                    onGuideNavigation = onGuideNavigation,
                    onFocusedChannel = onFocusedChannel,
                    onToolbarBoundary = { guideFocus.requestFocus() },
                    modifier = Modifier.weight(1f),
                )
            } else {
                LiveTvOnNowList(
                    channels = channels,
                    controller = controller,
                    now = now,
                    watchingChannelId = state.watching?.id,
                    focusedChannelId = focusedChannelId,
                    onFocused = onFocusedChannel,
                    onSelect = selectAiring,
                    modifier = Modifier.weight(1f),
                )
            }
        }
    // Lists are tall and narrow; grids are wide.
    } else if (layout.presented == TvLiveLayout.GuideOverlay) {
        Box(Modifier.fillMaxSize().background(Color.Black)) {
            // The picture draws full-bleed but its focus rect stops at the top
            // of the panel. A focus target whose bounds are the whole screen
            // has no candidate below, left or right of it, so it also always
            // wins Down from the toolbar — which made the panel, its Close and
            // its Favorites unreachable by D-pad.
            if (selectedChannel != null && selected != null) Column(
                Modifier.fillMaxWidth().align(Alignment.TopStart).fillMaxHeight().padding(bottom = 260.dp)
                    .background(MaterialTheme.colorScheme.surface).verticalScroll(rememberScrollState()).padding(12.dp),
            ) { programmeDetails(selectedChannel, selected) } else LiveTvPicture(
                state,
                playerSurface,
                onFullscreen,
                Modifier.fillMaxSize(),
                focusModifier = Modifier.fillMaxWidth().fillMaxHeight().padding(bottom = 260.dp),
            )
            Column(
                Modifier.fillMaxWidth().height(260.dp).align(Alignment.BottomCenter)
                    .background(MaterialTheme.colorScheme.surface).padding(10.dp),
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        listOfNotNull(
                            "Guide",
                            focused?.let { "Focused: ${it.guide_number} ${it.guide_name}" },
                            focusedProgramme?.title,
                            focusedProgramme?.let { liveTvTime(it.start) },
                        ).joinToString(" · "),
                        style = type.primary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Spacer(Modifier.weight(1f))
                    TextButton(onClick = onToggleFavorites, compact = true) {
                        Text(if (favoritesOnly) "★ All" else "★ Favorites", style = type.primary)
                    }
                    TextButton(
                        onClick = { onLayout(TvLiveLayout.GuidePreview) },
                        compact = true,
                    ) { Text("Close", style = type.primary) }
                }
                if (browse == LiveTvBrowseView.Guide) {
                    LiveTvTelevisionGrid(
                        state = state,
                        channels = channels,
                        now = now,
                        guideWindowStart = guideWindowStart,
                        paging = paging,
                        playingChannelId = state.watching?.id,
                        marks = dvr.marks,
                        onAiring = if (touch) ::watchFromGuide else selectAiring,
                        inspected = inspected.takeIf { touch },
                        onFuture = onDetail,
                        guideFocusTarget = guideFocusTarget,
                        guideAnchorTime = guideAnchorTime,
                        onGuideNavigation = onGuideNavigation,
                        onFocusedChannel = onFocusedChannel,
                        onToolbarBoundary = { guideFocus.requestFocus() },
                        modifier = Modifier.weight(1f),
                    )
                } else {
                    // The segmented control has to mean something here too:
                    // On now over the picture is the list, not the grid.
                    LiveTvOnNowList(
                        channels = channels,
                        controller = controller,
                        now = now,
                        watchingChannelId = state.watching?.id,
                        focusedChannelId = focusedChannelId,
                        onFocused = onFocusedChannel,
                        onSelect = if (touch) ::watchFromGuide else selectAiring,
                        onInspect = if (touch) ({ channel -> controller.airing(channel, now).now?.let { onDetail(channel, it) } ?: watchFromGuide(channel) }) else null,
                        inspectedId = inspected?.channelId,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    } else if (browse == LiveTvBrowseView.Guide) {
        Column(Modifier.fillMaxSize()) {
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val previewHeight = minOf(maxWidth * 0.48f * 9f / 16f, maxHeight * 0.45f)
                Row(
                    Modifier.fillMaxWidth().height(previewHeight),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    if (selectedChannel != null && selected != null) EncoreProgrammeArtwork(
                        selectedChannel, selected, controller.stationLogo(selectedChannel), Modifier.width(previewHeight * 16f / 9f).fillMaxHeight(),
                    ) else LiveTvPicture(
                        state, playerSurface, onFullscreen,
                        Modifier.width(previewHeight * 16f / 9f).fillMaxHeight(),
                    )
                    Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                        if (selectedChannel != null && selected != null) programmeDetails(selectedChannel, selected) else LiveTvFocusedProgramme(
                            focused, focused?.let(controller::stationLogo), focusedAiring, state.status,
                            focusedProgramme,
                            eyebrow = true, technical = false,
                            actions = {
                                LiveTvFocusedActions(
                                    focused, focusedProgramme, dvr, now,
                                    selectAiring, onRecord, onRecordSeries, onRemind,
                                    onStopRecording, onForgetReminder,
                                )
                            },
                        )
                    }
                }
            }
            LiveTvTelevisionGrid(
                state = state,
                channels = channels,
                now = now,
                guideWindowStart = guideWindowStart,
                paging = paging,
                playingChannelId = state.watching?.id,
                marks = dvr.marks,
                onAiring = if (touch) ::watchFromGuide else selectAiring,
                inspected = inspected.takeIf { touch },
                onFuture = onDetail,
                guideFocusTarget = guideFocusTarget,
                guideAnchorTime = guideAnchorTime,
                onGuideNavigation = onGuideNavigation,
                onFocusedChannel = onFocusedChannel,
                onToolbarBoundary = { guideFocus.requestFocus() },
                modifier = Modifier.weight(1f),
            )
        }
    } else {
        val watching = state.watching ?: focused
        val watchingAiring = watching?.let { controller.airing(it, now) } ?: LiveTvAiring()
        val watchPane: @Composable (Modifier) -> Unit = { paneModifier ->
            Column(
                paneModifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                LiveTvPicture(
                    state, playerSurface, onFullscreen,
                    Modifier.fillMaxWidth().aspectRatio(16f / 9f),
                )
                watching?.let { channel ->
                    dvrRecordingContext(dvr, channel, watchingAiring.now, now)?.let { label ->
                        TextButton(onClick = onOpenRecordingActivity) { Text("● $label") }
                    }
                }
                LiveTvFocusedProgramme(
                    watching, watching?.let(controller::stationLogo), watchingAiring, state.status,
                    watchingAiring.now,
                    actions = {
                        LiveTvFocusedActions(
                            watching, watchingAiring.now, dvr, now,
                            selectAiring, onRecord, onRecordSeries, onRemind,
                            onStopRecording, onForgetReminder,
                        )
                    },
                )
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    TextButton(onClick = onFullscreen, enabled = state.playing) { Text("Fullscreen") }
                    TextButton(onClick = {
                        if (state.playing) onFullscreenGuide() else onBrowse(LiveTvBrowseView.Guide)
                    }) { Text("Guide") }
                    TextButton(onClick = controller::toggleMute, enabled = state.playing) {
                        Text(if (state.muted) "Unmute" else "Mute")
                    }
                }
                watchingAiring.next?.let { programme ->
                    TextButton(onClick = { watching?.let { onDetail(it, programme) } }) {
                        Text("Up next · ${liveTvTime(programme.start)} · ${programme.title}", style = type.primary)
                    }
                }
            }
        }
        val channelPane: @Composable (Modifier) -> Unit = { paneModifier ->
            LiveTvOnNowList(
                channels = channels,
                controller = controller,
                now = now,
                watchingChannelId = state.watching?.id,
                focusedChannelId = focusedChannelId,
                onFocused = onFocusedChannel,
                onSelect = selectAiring,
                modifier = paneModifier,
            )
        }
        BoxWithConstraints(Modifier.fillMaxSize()) {
            if (maxWidth >= 840.dp || currentFormFactor() == FormFactor.Television) {
                Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                    watchPane(Modifier.weight(0.59f).fillMaxHeight())
                    channelPane(Modifier.weight(0.41f).fillMaxHeight())
                }
            } else {
                Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    watchPane(Modifier.weight(0.5f).fillMaxWidth())
                    channelPane(Modifier.weight(0.5f).fillMaxWidth())
                }
            }
        }
    }
}

/**
 * Whether Live TV holds the picture area: while a channel plays, and while
 * one is tuning in place of another or for the first time (busy with a
 * channel being watched). Not while the lineup loads, after a stop or after
 * a failure, which clear `busy` and `watching`.
 */
internal fun liveTvHoldsPicture(playing: Boolean, busy: Boolean, watching: Boolean): Boolean =
    playing || busy && watching

/** Least picture height above the hinge, and least room for the guide below it. */
internal val LiveTvTabletopMinPicture = 140.dp
internal val LiveTvTabletopMinGuide = 180.dp

/** On a compact width the top bar, the actions and the toolbar stack above the list. */
internal val LiveTvUprightMinGuide = 320.dp

/** What is on takes this much of an upright clamshell's top half, whose picture leaves far more. */
internal fun liveTvNowBand(above: androidx.compose.ui.unit.Dp, fontScale: Float = 1f): androidx.compose.ui.unit.Dp =
    minOf(40.dp + 80.dp * fontScale, above / 3)

/**
 * The picture's height when Live TV is half folded on a table, or null to
 * keep the layout the width calls for. The picture takes everything above
 * the hinge; the guide or the On now list everything below it.
 */
internal fun liveTvTabletopPicture(
    node: tv.plurx.app.ui.NodeFold?,
    minGuide: androidx.compose.ui.unit.Dp = LiveTvTabletopMinGuide,
): androidx.compose.ui.unit.Dp? {
    val span = node?.span ?: return null
    if (span.state != tv.plurx.app.ui.FoldState.HalfOpened || span.axis != tv.plurx.app.ui.FoldAxis.Horizontal) return null
    if (span.start < LiveTvTabletopMinPicture || node.height - span.end < minGuide) return null
    return span.start
}

/**
 * The picture is a focus target now: Select on it is Fullscreen, which is what
 * let "Return to live" leave the toolbar.
 */
@Composable
private fun LiveTvPicture(
    state: LiveTvPlayerState,
    playerSurface: @Composable () -> Unit,
    onFullscreen: () -> Unit,
    modifier: Modifier = Modifier,
    /// Where the focus target actually sits inside the drawn box. Defaults to
    /// the whole box; the Over picture layout shrinks it above the panel.
    focusModifier: Modifier? = null,
) {
    val type = LiveTvTypography.current()
    Box(modifier.background(Color.Black)) {
        Box(
            (focusModifier ?: Modifier.matchParentSize())
                .tvFocusRing()
                .clickable(enabled = state.playing, onClick = onFullscreen),
        )
        if (state.playing) {
            playerSurface()
            state.watching?.let { watching ->
                Row(
                    Modifier.align(Alignment.TopStart).padding(6.dp),
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    LiveTvStationChip(
                        name = watching.guide_name,
                        logo = LiveTvGuideReducer.stationLogoUrl(state.guide, watching.id),
                        width = 44.dp,
                        height = 22.dp,
                        style = type.badge,
                        shape = MaterialTheme.shapes.small,
                        background = Color(0x99000000),
                        textColor = Color.White,
                        padding = 2.dp,
                    )
                    Text(watching.title, style = type.secondary, color = Color.White)
                    Text(
                        "LIVE",
                        style = type.eyebrow,
                        color = Color.White,
                        modifier = Modifier
                            .background(Color(0xFFE23A2E), MaterialTheme.shapes.small)
                            .padding(horizontal = 4.dp, vertical = 1.dp),
                    )
                }
            }
            Text(
                "Select · Fullscreen",
                style = type.tertiary,
                color = Color.White.copy(alpha = 0.75f),
                modifier = Modifier.align(Alignment.BottomEnd).padding(6.dp),
            )
        } else {
            Text(
                "Select a channel to watch live",
                style = type.secondary,
                color = Color.White.copy(alpha = 0.7f),
                modifier = Modifier.align(Alignment.Center),
            )
        }
    }
}

/**
 * One muted line for whatever the controller is saying. It replaced a
 * `titleMedium` title plus a full-width status paragraph; it is not optional,
 * because `LiveTvPlayer` puts the tuner failure, the empty-lineup reason and
 * the refused picture-in-picture in exactly this string and nothing else
 * shows them.
 */
@Composable
private fun LiveTvStatusLine(message: String) {
    if (message.isEmpty() || message == LIVE_TV_STEADY_MESSAGE) return
    Text(
        message,
        style = MaterialTheme.typography.labelSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 2.dp),
    )
}

/** While a channel plays normally there is nothing to say. */
private const val LIVE_TV_STEADY_MESSAGE = "Playing live"

/** The television grid, sized from the width it is actually given. */
@Composable
private fun LiveTvTelevisionGrid(
    state: LiveTvPlayerState,
    channels: List<LiveTvChannel>,
    now: Long,
    guideWindowStart: Long,
    paging: LiveTvGuidePaging,
    playingChannelId: String?,
    marks: DvrGuideMarks,
    onAiring: (LiveTvChannel) -> Unit,
    onFuture: (LiveTvChannel, LiveTvProgramme) -> Unit,
    guideFocusTarget: LiveTvGuideFocusTarget?,
    guideAnchorTime: Long?,
    onGuideNavigation: (LiveTvGuideFocusTarget, Long?) -> Unit,
    onFocusedChannel: (LiveTvChannel) -> Unit,
    onToolbarBoundary: () -> Unit,
    modifier: Modifier = Modifier,
    inspected: LiveTvGuideFocusTarget? = null,
) {
    BoxWithConstraints(modifier) {
        val dimensions = if (LocalEncoreTv.current || LocalEncoreTouch.current) encoreGuideDimensions(maxWidth) else LiveTvGridMetrics.forTelevision(maxWidth)
        val window = remember(guideWindowStart) {
            LiveTvGuideWindow(
                guideWindowStart,
                guideWindowStart +
                    LiveTvGridMetrics.TELEVISION_VISIBLE_SLOTS * LiveTvGuideReducer.SLOT_SECONDS,
            )
        }
        val grid = remember(state.guide, channels, window, now, dimensions) {
            LiveTvGuideReducer.gridLayout(
                guide = state.guide,
                channels = channels,
                window = window,
                now = now,
                pxPerSlot = dimensions.slotWidth.value,
            )
        }
        LiveTvGuideGrid(
            layout = grid,
            slots = remember(window) { LiveTvGuideReducer.gridSlots(window) },
            playingChannelId = playingChannelId,
            dimensions = dimensions,
            marks = marks,
            now = now,
            paging = paging,
            onAiring = onAiring,
            onFuture = onFuture,
            dpadNavigation = true,
            inspected = inspected,
            navigationTarget = guideFocusTarget,
            navigationAnchorTime = guideAnchorTime,
            onNavigationState = onGuideNavigation,
            onFocus = { channel, _ -> onFocusedChannel(channel) },
            onToolbarBoundary = onToolbarBoundary,
            modifier = Modifier.fillMaxSize(),
        )
    }
}

@Composable
private fun LiveTvOnNowList(
    channels: List<LiveTvChannel>,
    controller: LiveTvPlayer,
    now: Long,
    watchingChannelId: String?,
    focusedChannelId: String?,
    onFocused: (LiveTvChannel) -> Unit,
    onSelect: (LiveTvChannel) -> Unit,
    modifier: Modifier = Modifier,
    onInspect: ((LiveTvChannel) -> Unit)? = null,
    inspectedId: String? = null,
) {
    val listState = androidx.compose.foundation.lazy.rememberLazyListState()
    val requesters = remember { mutableMapOf<String, FocusRequester>() }
    var pendingRequester by remember { mutableStateOf<FocusRequester?>(null) }
    // The list takes focus when it opens and moves it only while it has it:
    // turning Favorites on from the toolbar used to throw focus down here.
    val encore = LocalEncoreTv.current
    val touch = LocalEncoreTouch.current
    val listHoldsFocus = remember { booleanArrayOf(false) }
    val heldFocus = remember(channels) { listHoldsFocus[0] }
    var arrived by remember { mutableStateOf(false) }
    LaunchedEffect(channels, focusedChannelId, pendingRequester) {
        if (arrived && !heldFocus && !listHoldsFocus[0]) return@LaunchedEffect
        val index = channels.indexOfFirst { it.id == focusedChannelId }
        if (index < 0) return@LaunchedEffect
        val requester = requesters[channels[index].id]
        if (requester == null) {
            listState.scrollToItem(index)
        } else {
            requester.requestFocus()
            arrived = true
        }
    }
    val remoteWork = rememberCoroutineScope()
    val semanticScope = LocalRemoteScope.current
    val semanticNavigation = LocalRemoteNavigation.current
    val semanticChannels = channels.filter { it.watchable }.take(16384)
    RemoteOrder(semanticChannels.map { "live-channel:" + it.id }) { key ->
        val index = channels.indexOfFirst { "live-channel:" + it.id == key }
        if (index >= 0) remoteWork.launch { listState.scrollToItem(index) }
    }
    LazyColumn(modifier.onFocusChanged { listHoldsFocus[0] = it.hasFocus }.then(
        // Encore's list is one stop beside the picture: it is entered on the channel last in focus.
        if (encore) Modifier.focusProperties { onEnter = { if (requestedFocusDirection == FocusDirection.Right) requesters[focusedChannelId]?.requestFocus() } }.focusGroup() else Modifier,
    ), state = listState,
        verticalArrangement = Arrangement.spacedBy(if (encore) 5.dp else if (touch) 4.dp else 2.dp),
        contentPadding = PaddingValues(bottom = if (encore) EncoreTvBottom else if (touch) 16.dp + encoreCovered() else 0.dp),
    ) {
        items(channels, key = { it.id }) { channel ->
            val requester = remember(channel.id) { FocusRequester() }
            DisposableEffect(channel.id, requester) {
                requesters[channel.id] = requester
                pendingRequester = requester
                onDispose {
                    if (requesters[channel.id] === requester) requesters.remove(channel.id)
                    if (pendingRequester === requester) pendingRequester = null
                }
            }
            val rowAction = Modifier.remoteAction("live-channel:" + channel.id, channel.title, enabled = channel in semanticChannels, deferred = { action -> if (action.type != "select") null else RemoteDeferredEffect(RemoteDeferredBinding(semanticScope, controller.remoteOwnerToken, channel.id), { semanticNavigation?.scope == semanticScope }, { check -> controller.admitRemoteChannel(channel, check) }) }) { if (channel.watchable) { onSelect(channel); RemoteOutcome.Applied } else RemoteOutcome.Unavailable }
            val rowModifier = rowAction.focusRequester(requester)
            if (onInspect != null) Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f)) {
                    EncoreChannelRow(
                        channel, controller.stationLogo(channel), controller.airing(channel, now), now, watching = (inspectedId ?: watchingChannelId) == channel.id,
                        onSelect = { onInspect(channel) }, modifier = Modifier.focusRequester(requester)
                            .onFocusChanged { if (it.isFocused) onFocused(channel) }
                            .semantics { selected = (inspectedId ?: watchingChannelId) == channel.id },
                        couch = false, canInspect = true,
                    )
                }
                if (channel.watchable) EncoreIconButton(Icons.Filled.PlayArrow, "Watch ${channel.guide_name} live", { onSelect(channel) }, rowAction)
            } else if (encore || touch) EncoreChannelRow(
                channel, controller.stationLogo(channel), controller.airing(channel, now), now, watchingChannelId == channel.id,
                onSelect = { onSelect(channel) }, modifier = rowModifier.onFocusChanged { if (it.isFocused) onFocused(channel) }, couch = encore,
            ) else LiveTvBrowserRow(
                channel = channel,
                logo = controller.stationLogo(channel),
                airing = controller.airing(channel, now),
                watching = watchingChannelId == channel.id,
                onFocused = { onFocused(channel) },
                onSelect = { onSelect(channel) },
                modifier = rowModifier,
            )
        }
    }
}

@Composable
private fun LiveTvBrowserRow(
    channel: LiveTvChannel,
    logo: String?,
    airing: LiveTvAiring,
    watching: Boolean,
    onFocused: () -> Unit,
    onSelect: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val type = LiveTvTypography.current()
    TextButton(
        onClick = onSelect,
        enabled = channel.watchable,
        compact = true,
        modifier = modifier.fillMaxWidth().heightIn(min = 48.dp)
            .onFocusChanged { if (it.isFocused) onFocused() },
    ) {
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(7.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            LiveTvStationChip(
                name = channel.guide_name.take(5),
                logo = logo,
                width = 48.dp,
                height = 28.dp,
                style = type.eyebrow,
                shape = MaterialTheme.shapes.small,
                padding = 3.dp,
            )
            Column(Modifier.weight(1f)) {
                Row(horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        channel.title,
                        style = type.primary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (watching) {
                        Text("● LIVE", style = type.eyebrow, color = MaterialTheme.colorScheme.primary)
                    }
                }
                Text(
                    airing.now?.title
                        ?: if (channel.watchable) "No programme information" else "Protected · not playable",
                    style = type.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                airing.progress?.let { progress ->
                    LinearProgressIndicator(
                        progress = { progress },
                        modifier = Modifier.fillMaxWidth().height(2.dp),
                    )
                }
            }
            airing.now?.let {
                Text(
                    "until ${liveTvTime(it.end)}",
                    style = type.tertiary,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun LiveTvFocusedProgramme(
    channel: LiveTvChannel?,
    /** The station's logo ([LiveTvPlayer.stationLogo]); null draws the callsign. */
    logo: String?,
    airing: LiveTvAiring,
    status: LiveTvStatus?,
    selectedProgramme: LiveTvProgramme? = airing.now,
    eyebrow: Boolean = false,
    /// A fixed-height stage measures its children in order, so the signal
    /// meters would push the badges to zero height. They are one Info press
    /// away in fullscreen; the stage does without them.
    technical: Boolean = true,
    /// Record · Record series · Remind me. Emitted above the synopsis for the
    /// same reason `technical` exists: on the fixed stage the last child is
    /// the one that loses its height, and that must never be the buttons.
    actions: @Composable () -> Unit = {},
) {
    val type = LiveTvTypography.current()
    if (eyebrow && channel != null) {
        Text(
            // Only a remote has a focus to name; a finger chose this one.
            (if (currentFormFactor() == FormFactor.Television) "FOCUSED · " else "") + "${channel.guide_number} ${channel.guide_name}" +
                (selectedProgramme?.let { " · ${liveTvTime(it.start)}–${liveTvTime(it.end)}" } ?: ""),
            style = type.eyebrow,
            color = if (LocalEncoreTouch.current) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
    Row(
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        channel?.let {
            LiveTvStationChip(
                name = it.guide_name,
                logo = logo,
                width = 56.dp,
                height = 34.dp,
                style = type.badge,
                shape = RoundedCornerShape(6.dp),
            )
        }
        Text(
            selectedProgramme?.title ?: channel?.guide_name ?: "Select a channel",
            style = type.title,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
    channel?.let {
        if (!eyebrow) {
            Text(
                listOfNotNull(
                    it.title,
                    selectedProgramme?.let { p -> "${liveTvTime(p.start)}–${liveTvTime(p.end)}" },
                ).joinToString(" · "),
                style = type.secondary,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        actions()
        selectedProgramme?.synopsis?.let { synopsis ->
            Text(
                synopsis,
                style = type.secondary,
                maxLines = if (eyebrow) 3 else 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        LiveTvFormatBadges(it)
        if (technical) {
            LiveTvTechnicalDetails(it, status?.takeIf { observed -> observed.channel?.id == null || observed.channel.id == it.id })
        }
    }
}

/**
 * The DVR actions for whatever the ten-foot browser has focused.
 *
 * A guide cell can be focused before a guide has loaded, and the picture stage
 * is drawn whether or not anything is focused at all, so a missing channel or
 * programme is an ordinary state here rather than a caller's mistake.
 */
@Composable
private fun LiveTvFocusedActions(
    channel: LiveTvChannel?,
    programme: LiveTvProgramme?,
    dvr: DvrScreenState,
    now: Long,
    onWatch: (LiveTvChannel) -> Unit,
    onRecord: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onRecordSeries: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onRemind: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onStopRecording: (String) -> Unit,
    onForgetReminder: (String) -> Unit,
) {
    if (channel == null || programme == null) return
    DvrCellActions(
        channel = channel,
        programme = programme,
        dvr = dvr,
        now = now,
        onWatch = { onWatch(channel) },
        onRecord = { onRecord(channel, programme) },
        onRecordSeries = { onRecordSeries(channel, programme) },
        onRemind = { onRemind(channel, programme) },
        onStop = onStopRecording,
        onForgetReminder = onForgetReminder,
    )
}

/**
 * The overlay over the picture: channel and programme, a progress bar, and a
 * strip of neighbouring channels. On a television every press reaches it
 * already decided by the shared contract table.
 */
@Composable
private fun LiveTvOverlay(
    player: androidx.media3.exoplayer.ExoPlayer?,
    channel: LiveTvChannel?,
    airing: LiveTvAiring,
    status: LiveTvStatus?,
    neighbours: List<LiveTvChannel>,
    onSelect: (LiveTvChannel) -> Unit,
    paused: Boolean,
    temporaryGuide: Boolean,
    showingInfo: Boolean,
    moreOpen: Boolean,
    guide: LiveTvGuide?,
    dvr: DvrScreenState,
    now: Long,
    onGuide: () -> Unit,
    onChannels: () -> Unit,
    onTogglePause: () -> Unit,
    onInfo: () -> Unit,
    onCaptions: () -> Unit,
    onMore: () -> Unit,
    onDismissMore: () -> Unit,
    layout: TvLiveLayout,
    onLayout: (TvLiveLayout) -> Unit,
    onFuture: (LiveTvChannel, LiveTvProgramme) -> Unit,
    guideWindowStart: Long,
    onGuideEarlier: () -> Unit,
    onGuideNow: () -> Unit,
    onGuideLater: () -> Unit,
    canGuideEarlier: Boolean,
    canGuideLater: Boolean,
    guideFocusTarget: LiveTvGuideFocusTarget?,
    guideAnchorTime: Long?,
    onGuideNavigation: (LiveTvGuideFocusTarget, Long?) -> Unit,
    onClosePanel: () -> Unit,
    onStop: () -> Unit,
    onLeave: () -> Unit,
    info: PlaybackInfo? = null,
    stripPinned: Boolean = false,
    onToggleStrip: () -> Unit = {},
    onPin: () -> Unit = {},
) {
    // Closing the panel puts focus back on Info, from any depth (design §3.1).
    val infoFocus = remember { FocusRequester() }
    var returnToInfo by remember { mutableStateOf(false) }
    if (showingInfo) {
        returnToInfo = true
        info?.let { LiveTvPlaybackInformation(it, onClosePanel, stripPinned, onToggleStrip, onPin) }
        return
    }
    val encore = LocalEncoreTv.current
    val guideFocus = remember { FocusRequester() }
    val pagingFocus = remember { FocusRequester() }
    val closeFocus = remember { FocusRequester() }
    val guideGrid: @Composable (Modifier) -> Unit = { at ->
        BoxWithConstraints(at) {
            val dimensions = if (encore || LocalEncoreTouch.current) encoreGuideDimensions(maxWidth) else LiveTvGridMetrics.forTelevision(maxWidth)
            val window = remember(guideWindowStart) {
                LiveTvGuideWindow(
                    guideWindowStart,
                    guideWindowStart +
                        LiveTvGridMetrics.TELEVISION_VISIBLE_SLOTS *
                        LiveTvGuideReducer.SLOT_SECONDS,
                )
            }
            val grid = remember(guide, neighbours, window, now, dimensions) {
                LiveTvGuideReducer.gridLayout(
                    guide = guide,
                    channels = neighbours,
                    window = window,
                    now = now,
                    pxPerSlot = dimensions.slotWidth.value,
                )
            }
            LiveTvGuideGrid(
                extraRemoteKeys = if (encore) emptyList() else listOf("live-guide:close"),
                layout = grid,
                slots = remember(window) { LiveTvGuideReducer.gridSlots(window) },
                playingChannelId = channel?.id,
                dimensions = dimensions,
                marks = dvr.marks,
                now = now,
                paging = LiveTvGuidePaging(
                    canEarlier = canGuideEarlier,
                    canLater = canGuideLater,
                    onEarlier = onGuideEarlier,
                    onNow = onGuideNow,
                    onLater = onGuideLater,
                ),
                onAiring = onSelect,
                onFuture = onFuture,
                dpadNavigation = true,
                navigationTarget = guideFocusTarget,
                navigationAnchorTime = guideAnchorTime,
                onNavigationState = onGuideNavigation,
                pagingFocus = pagingFocus,
                abovePaging = closeFocus.takeUnless { encore },
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
    val remoteTune = LocalRemoteLiveTune.current
    val previousChannel = LiveTvGuideReducer.adjacent(neighbours.filter { it.watchable }.map { it.id }, channel?.id, -1)?.let { id -> neighbours.firstOrNull { it.id == id } }
    val nextChannel = LiveTvGuideReducer.adjacent(neighbours.filter { it.watchable }.map { it.id }, channel?.id, 1)?.let { id -> neighbours.firstOrNull { it.id == id } }
    if (encore || LocalEncoreTouch.current) return EncoreLiveTvOverlay(
        channel = channel, airing = airing, now = now, paused = paused,
        recording = channel?.let { dvrRecordingContext(dvr, it, airing.now, now) },
        panel = when { temporaryGuide -> EncoreOverlayPanel.Guide; moreOpen -> EncoreOverlayPanel.More; else -> null },
        fromInfo = returnToInfo, guide = guideGrid,
        onTogglePause = onTogglePause, onStop = onStop, onGuide = onGuide, onChannels = onChannels,
        onInfo = { returnToInfo = false; onInfo() }, onMore = onMore, onDismissMore = onDismissMore,
        more = buildList {
            fun choice(key: String, label: String, detail: String? = null, act: () -> Unit) = add(RemoteChoice(key, label, false, detail) { act(); RemoteOutcome.Applied })
            choice("captions", "Captions", act = onCaptions)
            previousChannel?.let { choice("previous", "Previous channel", it.title) { onSelect(it) } }
            nextChannel?.let { choice("next", "Next channel", it.title) { onSelect(it) } }
            choice("report", "Report a problem") { tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) }
            choice("leave", "Leave Live TV", "Stops the channel", onLeave)
        },
    )
    if (!temporaryGuide && !moreOpen) RemoteOrder(buildList {
        add("live-overlay:guide"); add("live-overlay:channels"); add("live-overlay:playing"); add("live-overlay:captions")
        if (previousChannel != null) add("live-overlay:previous")
        if (nextChannel != null) add("live-overlay:next")
    })
    val type = LiveTvTypography.current()
    // The guide closes to the button that opened it, whatever was opened before it.
    if (temporaryGuide) returnToInfo = false
    // Not keyed on More: its menu is a window of its own and hands focus back
    // to More, which asking again here took away.
    RequestInitialFocus(if (returnToInfo) infoFocus else guideFocus, enabled = !temporaryGuide)
    Column(
        Modifier
            .fillMaxSize()
            .background(Color(0x66000000))
            .padding(16.dp),
        verticalArrangement = Arrangement.SpaceBetween,
    ) {
        Column {
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                // The station's logo once it decodes; the channel number until
                // then, and for a station the guide has no artwork for.
                channel?.let {
                    LiveTvStationChip(
                        name = it.guide_number,
                        logo = LiveTvGuideReducer.stationLogoUrl(guide, it.id),
                        width = 64.dp,
                        height = 40.dp,
                        style = MaterialTheme.typography.titleMedium,
                        shape = RoundedCornerShape(8.dp),
                        background = Color(0x99000000),
                        textColor = Color.White,
                    )
                }
                Text(
                    airing.now?.title ?: channel?.guide_name ?: "Live television",
                    style = MaterialTheme.typography.titleLarge,
                    color = Color.White,
                )
            }
            Text(channel?.title.orEmpty(), style = MaterialTheme.typography.labelMedium, color = Color.White)
            channel?.let {
                val summary = liveTvTechnicalSummary(it, status)
                if (summary.isNotEmpty()) {
                    Text(
                        summary,
                        style = MaterialTheme.typography.labelSmall,
                        color = Color.White.copy(alpha = 0.78f),
                    )
                }
            }
            airing.now?.let {
                Text(
                    "${liveTvTime(it.start)}–${liveTvTime(it.end)}" +
                        (airing.next?.let { next -> " · Next: ${next.title}" } ?: ""),
                    style = MaterialTheme.typography.labelSmall,
                    color = Color.White,
                )
            }
            if (channel != null) {
                dvrRecordingContext(dvr, channel, airing.now, now)?.let {
                    Text("● $it", style = MaterialTheme.typography.labelMedium, color = Color.White)
                }
            }
        }
        Column {
            if (temporaryGuide) {
                // The identical panel the Over picture layout draws, so the
                // grid a viewer meets from fullscreen is the grid they know.
                Column(
                    Modifier.fillMaxWidth().height(260.dp)
                        .background(MaterialTheme.colorScheme.surface).padding(10.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            listOfNotNull(
                                "Guide",
                                channel?.let { "Focused: ${it.guide_number} ${it.guide_name}" },
                                airing.now?.title,
                            ).joinToString(" · "),
                            style = type.primary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Spacer(Modifier.weight(1f))
                        TextButton(modifier = Modifier.focusRequester(closeFocus).focusProperties { down = pagingFocus; left = pagingFocus }.remoteAction("live-guide:close", "Close guide") { onClosePanel(); RemoteOutcome.Applied }, onClick = onClosePanel, compact = true) {
                            Text("Close", style = type.primary)
                        }
                    }
                    guideGrid(Modifier.weight(1f))
                }
            }
            LinearProgressIndicator(
                progress = { airing.progress ?: 0f },
                modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton(onClick = onGuide, modifier = Modifier.remoteAction("live-overlay:guide", "Guide") { onGuide(); RemoteOutcome.Applied }.focusRequester(guideFocus)) {
                    Text("Guide", color = Color.White)
                }
                TextButton(modifier = Modifier.remoteAction("live-overlay:channels", "Channels") { onChannels(); RemoteOutcome.Applied }, onClick = onChannels) { Text("Channels", color = Color.White) }
                TextButton(modifier = Modifier.remoteAction("live-overlay:playing", if (paused) "Play live" else "Pause") { onTogglePause(); RemoteOutcome.Applied }, onClick = onTogglePause) {
                    Text(if (paused) "Play live" else "Pause", color = Color.White)
                }
                TextButton(modifier = Modifier.remoteAction("live-overlay:stop", "Stop") { onStop(); RemoteOutcome.Applied }, onClick = onStop) {
                    Text("Stop", color = Color.White)
                }
                TextButton(modifier = Modifier.focusRequester(infoFocus), onClick = { returnToInfo = false; onInfo() }) { Text("Info", color = Color.White) }
                tv.plurx.app.diagnostics.DiagnosticReportButton(category="playback")
                TextButton(modifier = Modifier.remoteAction("live-overlay:captions", "Captions") { onCaptions(); RemoteOutcome.Applied }, onClick = onCaptions) { Text("Captions", color = Color.White) }
                listOf("previous" to previousChannel, "next" to nextChannel).forEach { (direction, candidate) ->
                    if (candidate != null) TextButton(modifier = Modifier.remoteAction("live-overlay:" + direction, candidate.title, deferred = { action -> if (action.type == "select") remoteTune?.invoke(candidate) else null }) { RemoteOutcome.Unsupported }, onClick = { onSelect(candidate) }) { Text(if (direction == "previous") "Previous channel" else "Next channel", color = Color.White) }
                }
                Box {
                    TextButton(onClick = onMore) { Text("More", color = Color.White) }
                    DropdownMenu(expanded = moreOpen, onDismissRequest = onDismissMore) {
                        TvLiveLayout.offered.forEach { choice ->
                            DropdownMenuItem(
                                text = {
                                    Text(
                                        "Layout: ${choice.label}" +
                                            if (choice == layout.presented) " · Selected" else "",
                                    )
                                },
                                onClick = { onLayout(choice) },
                            )
                        }
                        DropdownMenuItem(
                            text = { Text("Leave Live TV") },
                            onClick = { onDismissMore(); onLeave() },
                        )
                    }
                }
            }
        }
    }
}

/**
 * The Live TV picture for one host box. Every box that shows the picture —
 * the phone's inline/fullscreen/PiP box, each wide-browser preview and the
 * wide fullscreen box — composes its own PlayerView, and the shared ExoPlayer
 * moves its video output to whichever view was bound last. Media3 swaps the
 * codec output surface in place, so the tuner, the session and the decoder
 * all carry on; the new box is black for the one frame between its surface
 * being created and the first frame landing on it, and Media3 releases that
 * frame whether or not playback is paused.
 *
 * This replaced moving one PlayerView between the boxes with
 * `movableContentOf`. A SurfaceView's window surface is positioned and sized
 * apart from its View bounds, and after a move into the fullscreen box
 * tablets (Lenovo TB322FC, TCL 9445X) kept drawing the picture at the inline
 * box's geometry in the corner of a black screen — including after a forced
 * layout pass and a surface rebind (#509, #546). A view created in the box it
 * draws in has no earlier geometry to keep.
 *
 * No two hosts are ever composed at once: the phone box, the empty-channels
 * box, the Over picture, the Guide preview and the watch pane are separated
 * by `return` or if/else, so the player never has two live views fighting
 * over its output.
 *
 * The box that is resized in place — the phone box between inline,
 * fullscreen and PiP, the Guide preview when its constraints change — still
 * relies on the SurfaceView following its View bounds, which on API 34 is
 * androidx/media#1237; PlayerView's opt-in `SurfaceSyncGroup` workaround
 * covers that case and is a no-op on every other API level.
 */
@Composable
private fun LiveTvPlayerSurface(
    controller: LiveTvPlayer,
    pictureInsets: androidx.compose.foundation.layout.PaddingValues = androidx.compose.foundation.layout.PaddingValues(),
    captionInsets: androidx.compose.foundation.layout.PaddingValues = androidx.compose.foundation.layout.PaddingValues(),
) {
    val state by controller.state.collectAsStateWithLifecycle()
    HdrPicture(controller.player)
    AndroidView(
        factory = { context ->
            PlayerView(context).apply {
                useController = false
                layoutParams = ViewGroup.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.MATCH_PARENT,
                )
                // API 34 can draw a SurfaceView inside a Compose AndroidView at
                // its old geometry after an in-place resize (androidx/media#1237);
                // this keeps the surface and the View in one sync group.
                setEnableComposeSurfaceSyncWorkaround(true)
                player = controller.player
                keepScreenOn = state.playing
            }
        },
        update = { view ->
            view.player = controller.player
            view.keepScreenOn = state.playing
            val captionEnd = kotlin.math.round(
                captionInsets.calculateEndPadding(androidx.compose.ui.unit.LayoutDirection.Ltr).value * view.resources.displayMetrics.density,
            ).toInt()
            view.subtitleView?.let { if (it.paddingEnd != captionEnd) it.setPaddingRelative(0, 0, captionEnd, 0) }
        },
        // Unbinding clears this view's surface from the player only while it
        // is still the player's output (ExoPlayer ignores a clear for any
        // other holder), so it cannot blank the box that took over.
        onRelease = { view -> view.player = null },
        modifier = Modifier.fillMaxSize().background(Color.Black).padding(pictureInsets),
    )
}

/**
 * What the delivery plan and the last observed broadcast say about the
 * source, and what the attached sample adds. Every member is null (or false)
 * when nothing reports it: the panel draws no placeholder for it.
 */
internal data class LiveTvPictureInfo(
    val source: SourcePicture? = null,
    /** True when [source] comes from the last observed broadcast, not the session's probe. */
    val sourceObserved: Boolean = false,
    val sourceAudio: SourceAudioTrack? = null,
    val streamPixelAspect: String? = null,
    /** True only when the attached stream's shape was checked against the source and differs. */
    val shapeDiffers: Boolean = false,
    val reasons: List<String> = emptyList(),
)

internal data class LiveTvEligibleVideoSample(
    val width: Int,
    val height: Int,
    val pixelWidthHeightRatio: Float,
)

internal fun eligibleLiveTvVideoSample(
    width: Int,
    height: Int,
    unappliedRotationDegrees: Int,
    pixelWidthHeightRatio: Float,
): LiveTvEligibleVideoSample? = if (width in 1..16_384 && height in 1..16_384 &&
    unappliedRotationDegrees == 0) {
    LiveTvEligibleVideoSample(width, height, pixelWidthHeightRatio)
} else null

internal fun liveTvPictureInfo(
    plan: LiveTvDelivery?,
    readAttachedSample: () -> androidx.media3.common.VideoSize?,
    channel: LiveTvChannel?,
    nowSeconds: Long = System.currentTimeMillis() / 1_000,
    format: androidx.media3.common.Format? = null,
    attachmentCurrent: Boolean = true,
): LiveTvPictureInfo {
    fun dimension(value: Int?): Int? = value?.takeIf { it in 1..16_384 }
    val probe = plan?.source
    val observation = channel?.measuredSource?.takeIf { it.observed_at + 1_200 > nowSeconds }
    val sourceWidth = dimension(probe?.width ?: if (probe == null) observation?.validVideoWidth else null)
    val sourceHeight = dimension(probe?.height ?: if (probe == null) observation?.validVideoHeight else null)
    val eligible = (if (attachmentCurrent) readAttachedSample() else null)?.let {
        eligibleLiveTvVideoSample(it.width, it.height, it.unappliedRotationDegrees, it.pixelWidthHeightRatio)
    }
    val ratio = probe?.sample_aspect_ratio?.takeIf { Regex("^[1-9][0-9]*:[1-9][0-9]*$").matches(it) }
        ?.split(':')?.let { pieces ->
            val n = pieces[0].toLongOrNull()
            val d = pieces[1].toLongOrNull()
            if (n != null && d != null && n > 0 && d > 0) n to d else null
        }
    fun gcd(a: Long, b: Long): Long { var x = a; var y = b; while (y != 0L) { val next = x % y; x = y; y = next }; return x }
    val sourceSar = ratio?.let { (n, d) -> val g = gcd(n, d); "${n / g}:${d / g}" }
    val sourceDar = if (ratio != null && sourceWidth != null && sourceHeight != null) {
        try {
            val n = Math.multiplyExact(sourceWidth.toLong(), ratio.first)
            val d = Math.multiplyExact(sourceHeight.toLong(), ratio.second)
            val g = gcd(n, d)
            "${n / g}:${d / g}"
        } catch (_: ArithmeticException) { null }
    } else null
    val sampleSar = eligible?.pixelWidthHeightRatio?.takeIf { it.isFinite() && it > 0f }
    val streamSar = when {
        sampleSar == null -> null
        sampleSar == 1f -> "1:1"
        kotlin.math.abs(sampleSar - 40f / 33f) <= 0.0001f -> "≈40:33"
        kotlin.math.abs(sampleSar - 10f / 11f) <= 0.0001f -> "≈10:11"
        else -> String.format(java.util.Locale.US, "≈%.4f:1", sampleSar)
    }
    // Media3 videoSize is a decoded/cropped frame. Compare shapes only when
    // the attached format establishes that no crop changed its frame basis.
    val compatibleBasis = eligible != null && format?.let {
        it.width == eligible.width && it.height == eligible.height
    } == true
    val shapeDiffers = compatibleBasis && sampleSar != null && ratio != null &&
        sourceWidth != null && sourceHeight != null && run {
            val expectedWidth = eligible.height.toDouble() * sourceWidth * ratio.first /
                (sourceHeight.toDouble() * ratio.second)
            val observedWidth = eligible.width.toDouble() * sampleSar
            expectedWidth.isFinite() && observedWidth.isFinite() &&
                (observedWidth < kotlin.math.floor(expectedWidth) || observedWidth > kotlin.math.ceil(expectedWidth))
        }
    val reasons = LinkedHashSet<String>()
    plan?.reasons?.forEach { item -> item.explanation?.trim()?.takeIf { it.isNotEmpty() }?.let(reasons::add) }
    val source = if (sourceWidth != null || sourceHeight != null || probe?.video_codec != null) {
        SourcePicture(
            width = sourceWidth?.toLong(),
            height = sourceHeight?.toLong(),
            codec = probe?.video_codec,
            frameRate = probe?.frame_rate?.takeIf { it.num > 0 && it.den > 0 }?.let { it.num.toDouble() / it.den },
            pixelAspect = sourceSar,
            displayAspect = sourceDar,
        )
    } else null
    return LiveTvPictureInfo(
        source = source,
        sourceObserved = probe == null && source != null,
        sourceAudio = observation?.validAudioChannels?.let { SourceAudioTrack(channels = it) },
        streamPixelAspect = streamSar,
        shapeDiffers = shapeDiffers,
        reasons = reasons.toList(),
    )
}

/** What the attached tuner player reported at one sample; null is not reported. */
internal data class LiveTvPlayerReadings(
    val phase: InfoPhase = InfoPhase.Starting,
    val startingElapsedMs: Long? = null,
    val playerSize: String? = null,
    val audioTrack: String? = null,
    val deviceAudio: String? = null,
    val subtitles: String? = null,
    val bufferedMs: Long? = null,
    val liveEdgeMs: Long? = null,
    val decoder: String? = null,
    val frames: String? = null,
)

/**
 * Live TV's readings, as the playback-info model takes them. The sent stream
 * is the live session's own description, used only when it names the session
 * the status was read for. Reception the tuner does not report is absent and
 * listed under Data availability. Nothing in the live player counts buffering
 * interruptions, so there is no such reading.
 */
internal fun liveTvPlaybackDetails(
    channel: LiveTvChannel,
    picture: LiveTvPictureInfo,
    status: LiveTvStatus?,
    statusSession: String?,
    player: LiveTvPlayerReadings,
    build: String? = null,
    statusAgeMs: Long? = null,
): PlaybackInfoDetails = PlaybackInfoDetails(
    kind = SessionKind.LiveTv,
    statusAgeMs = statusAgeMs,
    title = channel.title,
    phase = player.phase,
    liveCopiesBothTracks = status?.delivery?.let { it.video_action == "copy" && it.audio_action == "copy" } == true,
    startingElapsedMs = player.startingElapsedMs,
    reasons = picture.reasons,
    clientLoadedSeconds = player.bufferedMs?.takeIf { it >= 0 }?.let { it / 1_000.0 },
    source = picture.source,
    sourceAudio = picture.sourceAudio,
    playerSize = player.playerSize,
    streamPixelAspect = picture.streamPixelAspect,
    playerAudio = player.audioTrack,
    deviceAudio = player.deviceAudio,
    subtitles = player.subtitles,
    subtitlesShownBy = player.subtitles?.takeIf { it != "Off" }?.let { "Drawn by this device" },
    decoder = player.decoder,
    frames = player.frames,
    encoder = status?.encoder?.takeUnless { it == "pending" },
    build = build,
    transport = "Live HLS · Android Media3",
    sessionId = statusSession,
    liveServerState = status?.state,
    sentStream = statusSession?.let { session -> SentStream.fromJson(status?.sent_stream)?.forSession("live_tv", session) },
    sentStreamAnswered = status != null,
    live = LiveReadings(
        liveEdgeMs = player.liveEdgeMs?.takeIf { it >= 0 },
        signalStrength = status?.signal?.strength_percent,
        signalQuality = status?.signal?.quality_percent,
        symbolQuality = status?.signal?.symbol_quality_percent,
        shapeDiffers = picture.shapeDiffers,
    ),
)

/** The live panel's model, resampled once a second while it is composed. */
@Composable
private fun rememberLiveTvPlaybackInfo(
    channel: LiveTvChannel,
    status: LiveTvStatus?,
    statusSession: String?,
    player: androidx.media3.exoplayer.ExoPlayer?,
    paused: Boolean,
    statusObservedAtMs: Long? = null,
): PlaybackInfo {
    var sample by remember(player) { mutableLongStateOf(0L) }
    LaunchedEffect(player) {
        while (true) { sample += 1; delay(1_000) }
    }
    val openedAt = remember(player) { android.os.SystemClock.elapsedRealtime() }
    // The sample only exists while the panel is composed; it never polls or
    // renews a tuner lease. A replaced player creates a fresh observation set.
    val appContext = androidx.compose.ui.platform.LocalContext.current.applicationContext
    return remember(player, channel, status, statusSession, paused, sample, statusObservedAtMs) {
        val attached = player?.takeIf { it.currentMediaItem != null }
        val picture = liveTvPictureInfo(status?.delivery, { player?.videoSize }, channel,
            format = player?.videoFormat,
            attachmentCurrent = attached != null)
        val started = attached != null && (attached.currentPosition > 0 || attached.playbackState == androidx.media3.common.Player.STATE_READY)
        val phase = when {
            attached?.playerError != null -> InfoPhase.Failed
            !started -> InfoPhase.Starting
            attached.playbackState == androidx.media3.common.Player.STATE_BUFFERING -> InfoPhase.Buffering
            attached.playbackState == androidx.media3.common.Player.STATE_ENDED -> InfoPhase.Ended
            paused || !attached.isPlaying -> InfoPhase.Paused
            else -> InfoPhase.Playing
        }
        // Status refreshes only while the watchdog sees frames: during a stall
        // its readings age and are drawn with their age (design §2.7, Stale).
        val statusAgeMs = statusObservedAtMs?.takeIf { status != null }
            ?.let { (android.os.SystemClock.elapsedRealtime() - it).coerceAtLeast(0) }
        buildPlaybackInfo(liveTvPlaybackDetails(channel, picture, status, statusSession, statusAgeMs = statusAgeMs, player = LiveTvPlayerReadings(
            phase = phase,
            startingElapsedMs = (android.os.SystemClock.elapsedRealtime() - openedAt).takeIf { phase == InfoPhase.Starting },
            playerSize = attached?.let { pictureReadings(it.videoSize).playerSize },
            audioTrack = attached?.audioFormat?.let(::audioLabel),
            deviceAudio = tv.plurx.app.data.deviceAudioSummary(tv.plurx.app.data.Caps.audioOutputRoute(appContext)),
            subtitles = attached?.let { p -> liveTvCaptionSummary(p.currentTracks, p.currentCues.cues.isNotEmpty()) },
            bufferedMs = attached?.let { (it.bufferedPosition - it.currentPosition).coerceAtLeast(0) },
            liveEdgeMs = attached?.takeIf { it.isCurrentMediaItemLive && it.duration != androidx.media3.common.C.TIME_UNSET && it.duration >= 0 }
                ?.let { (it.duration - it.currentPosition).coerceAtLeast(0) },
            decoder = attached?.videoFormat?.let { it.codecs ?: it.sampleMimeType },
            frames = attached?.let(::videoFramesSummary),
        ), build = "${tv.plurx.app.BuildConfig.VERSION_NAME} (${tv.plurx.app.BuildConfig.VERSION_CODE})"))
    }
}

/**
 * The Live TV panel: the same panel as the library player, in the container
 * the surface calls for. [sheetContent] draws only the sheet's content, for
 * the browse page's Material bottom sheet, which brings its own scrim and drag.
 */
@Composable
private fun LiveTvPlaybackInformation(
    info: PlaybackInfo,
    onClose: () -> Unit,
    stripPinned: Boolean,
    onToggleStrip: () -> Unit,
    onPin: () -> Unit,
    sheetContent: Boolean = false,
) {
    // Live TV always opens on Overview (design §3, "Stored setting").
    val navigator = remember { PlaybackInfoNavigator(InfoPage.Overview) }
    if (sheetContent) {
        PlaybackInfoSheetContent(info, navigator, onClose, onPin = onPin)
    } else {
        PlaybackInfoHost(info, navigator, onClose, stripPinned = stripPinned, onToggleStrip = onToggleStrip, onPin = onPin)
    }
}

@Composable
private fun LiveTvTechnicalDetails(channel: LiveTvChannel, status: LiveTvStatus?) {
    Column(
        Modifier.fillMaxWidth().padding(vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        channel.sourceFormatDescription?.let { LiveTvTechnicalRow("Source", it) }
        channel.measuredSource?.observed_at?.let { observed ->
            LiveTvTechnicalRow("Observed", liveTvObservedTime(observed))
        }
        status?.let {
            val delivery = it.delivery?.let { plan ->
                listOf(
                    if (plan.video_action == "copy") "Original video" else "${plan.output.video_codec.uppercase()} video",
                    if (plan.audio_action == "copy") "Original audio" else "${plan.output.audio_codec.uppercase()} audio",
                    "${plan.output.width}×${plan.output.height}",
                    plan.packaging.uppercase(),
                ).joinToString(" · ")
            } ?: buildList {
                    add("H.264")
                    it.output_height?.let { height -> add("${height}p") }
                    add("AAC")
                    it.encoder?.takeUnless { encoder -> encoder == "pending" }
                        ?.let { encoder -> add("${encoder.uppercase()} encoder") }
                }.joinToString(" · ")
            LiveTvTechnicalRow("Stream format", delivery)
        }
        val meters = status?.signal?.let { signal ->
            listOfNotNull(
                signal.strength_percent?.let { "Strength" to it },
                signal.quality_percent?.let { "Quality" to it },
                signal.symbol_quality_percent?.let { "Symbol" to it },
            )
        }.orEmpty()
        if (meters.isNotEmpty()) {
            Text(
                "SIGNAL",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                meters.forEach { (label, value) ->
                    Column(Modifier.weight(1f)) {
                        Text("$label $value%", style = MaterialTheme.typography.labelSmall)
                        LinearProgressIndicator(
                            progress = { value / 100f },
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }
            }
        }
    }
}

private fun liveTvObservedTime(unixSeconds: Long): String =
    java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM, java.text.DateFormat.SHORT)
        .format(java.util.Date(unixSeconds * 1000))

@Composable
private fun LiveTvTechnicalRow(label: String, value: String) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            label.uppercase(),
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(
            value,
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

private fun liveTvTechnicalSummary(channel: LiveTvChannel, status: LiveTvStatus?): String {
    val signal = status?.signal
    val reception = listOfNotNull(
        signal?.strength_percent?.let { "strength $it%" },
        signal?.quality_percent?.let { "quality $it%" },
        signal?.symbol_quality_percent?.let { "symbol $it%" },
    ).joinToString(" · ")
    return listOfNotNull(channel.sourceFormatDescription, reception.takeIf { it.isNotEmpty() })
        .joinToString(" · ")
}

@Composable
private fun LiveTvProgrammeDetail(
    channel: LiveTvChannel,
    programme: LiveTvProgramme,
    /** Record · Record series · Remind me, beside Watch. */
    actions: @Composable () -> Unit = {},
    closeModifier: Modifier = Modifier,
    onClose: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(16.dp)) {
        Text(programme.title, style = MaterialTheme.typography.titleMedium)
        Text(
            "${channel.title} · ${liveTvTime(programme.start)}–${liveTvTime(programme.end)}" +
                (programme.episode?.let { " · $it" } ?: ""),
            style = MaterialTheme.typography.labelSmall,
        )
        programme.episode_title?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
        programme.synopsis?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        if (programme.filters.isNotEmpty()) {
            Text(programme.filters.joinToString(" · "), style = MaterialTheme.typography.labelSmall)
        }
        actions()
        TextButton(modifier = closeModifier, onClick = onClose) { Text("Close") }
    }
}

/**
 * Whether the full-screen picture is the focus target. On a television the
 * remote's presses reach Live TV only through a focused node; with the
 * controls hidden there is no button left, so the picture takes focus and a
 * press reveals the controls. Touch screens tap the picture instead.
 */
internal fun liveTvPictureHoldsFocus(
    television: Boolean,
    fullscreen: Boolean,
    overlayVisible: Boolean,
    inPictureInPicture: Boolean,
): Boolean = television && fullscreen && !overlayVisible && !inPictureInPicture

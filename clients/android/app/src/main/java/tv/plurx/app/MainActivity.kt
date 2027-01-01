package tv.plurx.app

import tv.plurx.app.ui.EncoreDiagnostics
import tv.plurx.app.ui.navigatePrimary
import tv.plurx.app.ui.returnToSeriesFrom
import tv.plurx.app.ui.openView
import tv.plurx.app.ui.encoreIcon
import tv.plurx.app.ui.isTabRoot
import tv.plurx.app.ui.backToHome
import tv.plurx.app.ui.playNextFrom
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.ui.unit.dp
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavType
import androidx.navigation.compose.navigation
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.navigation.navArgument
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import tv.plurx.app.data.Caps
import tv.plurx.app.data.Session
import tv.plurx.app.reminders.ReminderAlarms
import tv.plurx.app.player.PlayerScreen
import tv.plurx.app.player.OfflinePlayerScreen
import tv.plurx.app.player.preplayRouteQuery
import tv.plurx.app.player.preplayTracksFromRoute
import tv.plurx.app.ui.AppViewModel
import tv.plurx.app.ui.ConnectScreen
import tv.plurx.app.ui.DetailScreen
import tv.plurx.app.ui.DownloadsScreen
import tv.plurx.app.ui.HomeScreen
import tv.plurx.app.ui.LibraryScreen
import tv.plurx.app.ui.LoginScreen
import tv.plurx.app.ui.OfflineBookReaderScreen
import tv.plurx.app.ui.Phase
import tv.plurx.app.ui.PhotoScreen
import tv.plurx.app.ui.ReaderScreen
import tv.plurx.app.ui.PdfReaderScreen
import tv.plurx.app.ui.SearchScreen
import tv.plurx.app.ui.SharedLibrariesScreen
import tv.plurx.app.ui.SharedSharingSettingsScreen
import tv.plurx.app.ui.SettingsScreen
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.player.HdrWindowHost
import tv.plurx.app.ui.theme.PlurxTheme
import tv.plurx.app.livetv.LiveTvPlayer
import tv.plurx.app.livetv.LiveTvScreen
import tv.plurx.app.livetv.LiveTvSettingsScreen
import tv.plurx.app.livetv.DvrApi
import tv.plurx.app.livetv.DvrController
import tv.plurx.app.livetv.DvrRecordingsScreen
import tv.plurx.app.livetv.DvrRecordingDetailScreen
import tv.plurx.app.livetv.DvrCaptureActivityScreen
import tv.plurx.app.librarychannels.LibraryChannelPlayer
import tv.plurx.app.librarychannels.LibraryChannelsScreen
import androidx.compose.ui.platform.LocalContext
import androidx.compose.foundation.layout.Box
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.constrainHeight
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.unit.offset
import kotlin.math.roundToInt
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import tv.plurx.app.ui.*
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import android.view.KeyEvent
import tv.plurx.app.remote.*

class MainActivity : ComponentActivity() {
    /**
     * The channel a reminder notification's *Watch* asked for. A flow rather
     * than a read of `intent`, because the activity is usually already running
     * when the notification is tapped and `onNewIntent` is the only place that
     * fact arrives.
     */
    private val reminderChannel = MutableStateFlow<String?>(null)
    private val invitationId = MutableStateFlow<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Observe the public Window callback before native dispatch. Keep the
        // original callback, so forwarding cannot re-enter this wrapper.
        val nativeWindowCallback = window.callback
        window.callback = object : android.view.Window.Callback by nativeWindowCallback {
            override fun dispatchKeyEvent(event: KeyEvent): Boolean {
                tv.plurx.app.remote.RemotePhysicalInput.observe(event) { RemoteRuntime.get(applicationContext).physicalInput() }
                return nativeWindowCallback.dispatchKeyEvent(event)
            }
        }
        val rootView = java.lang.ref.WeakReference(window.decorView)
        RemoteRuntime.get(applicationContext).mainWindowEligible = { rootView.get()?.hasWindowFocus() == true }
        // Keep a real-hardware capability snapshot in logcat even before sign
        // in. Decoder/display regressions otherwise surface only as a later
        // server transcode, after the evidence that caused it is gone.
        lifecycleScope.launch { Caps.query(this@MainActivity) }
        reminderChannel.value = intent?.getStringExtra(EXTRA_LIVE_TV_CHANNEL)
        invitationId.value = invitationFrom(intent)
        setContent {
            val vm: AppViewModel = viewModel()
            val preferences by vm.preferences.collectAsStateWithLifecycle()
            // The one reader of the fold; screens read LocalWindowFold.
            ProvideWindowFold(this) {
                PlurxTheme(preferences.theme, preferences.appearance) {
                    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                        HdrWindowHost(window) {
                            AppRoot(vm, reminderChannel, { reminderChannel.value = null }, invitationId, { invitationId.value = null })
                        }
                    }
                }
            }
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) { super.onWindowFocusChanged(hasFocus); RemoteRuntime.get(applicationContext).windowChanged() }
    override fun onResume() { super.onResume(); RemoteRuntime.scene(true, false) }
    override fun onPause() { RemoteRuntime.scene(false, false); super.onPause() }
    override fun onStop() { if (!isChangingConfigurations) tv.plurx.app.diagnostics.DiagnosticRuntime.background(); if (!isChangingConfigurations) RemoteRuntime.scene(false, true); super.onStop() }
    override fun dispatchTouchEvent(event: android.view.MotionEvent): Boolean {
        if (event.actionMasked == android.view.MotionEvent.ACTION_DOWN) RemoteRuntime.get(applicationContext).physicalInput()
        return super.dispatchTouchEvent(event)
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        reminderChannel.value = intent.getStringExtra(EXTRA_LIVE_TV_CHANNEL)
        invitationId.value = invitationFrom(intent)
    }

    private fun invitationFrom(intent: Intent?): String? = intent?.getStringExtra(tv.plurx.app.invitations.InvitationNotifications.EXTRA_ID)?.takeIf {
        it.length == 43 && runCatching { tv.plurx.app.invitations.InvitationWire.invitation(it) }.isSuccess
    }
    companion object {
        const val EXTRA_LIVE_TV_CHANNEL = "live_tv_channel"
    }
}

@Composable
private fun AppRoot(
    vm: AppViewModel,
    reminderChannel: StateFlow<String?>,
    onReminderChannelUsed: () -> Unit,
    invitationId: StateFlow<String?>,
    onInvitationUsed: () -> Unit,
) {
    val context = LocalContext.current
    val liveTv = LiveTvPlayer.get(context)
    val libraryChannels = LibraryChannelPlayer.get(context)
    val phase by vm.phase.collectAsStateWithLifecycle()
    val busy by vm.busy.collectAsStateWithLifecycle()
    val authError by vm.authError.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()

    LifecycleEventEffect(Lifecycle.Event.ON_START) {
        vm.onForeground()
        // On launch and on every return to the foreground. This is the only
        // moment the phone can learn that a reminder was created, deleted or
        // moved somewhere else while it was closed.
        scope.launch { ReminderAlarms.refresh(context, vm.origin, Session.token) }
    }
    LaunchedEffect(phase) {
        if (phase == Phase.Ready) {
            vm.onForeground()
            ReminderAlarms.refresh(context, vm.origin, Session.token)
        } else {
            liveTv.stop(clearProfile = true)
            libraryChannels.stop(clearProfile = true)
            // A signed-out profile's reminders must not go on firing here —
            // but `Loading` is the phase every cold start passes through, and
            // clearing there would lose every reminder on a launch that could
            // not reach the server.
            if (phase != Phase.Loading) ReminderAlarms.clear(context)
        }
    }

    LaunchedEffect(phase,vm.identityOrigin,vm.serverInstanceId,vm.currentUserId) {
        if (phase != Phase.Loading) tv.plurx.app.diagnostics.DiagnosticRuntime.configure(vm.identityOrigin,vm.serverInstanceId,vm.currentUserId,tv.plurx.app.player.isTelevision(context))
    }
    Box(Modifier.fillMaxSize()) {
    when (phase) {
        Phase.Loading -> LoadingBox()
        Phase.NeedServer -> ConnectScreen(vm, busy, authError)
        Phase.NeedLogin -> LoginScreen(vm, busy, authError)
        Phase.Ready -> MainNav(vm, reminderChannel, onReminderChannelUsed, invitationId, onInvitationUsed)
    }
        if (phase != Phase.Ready && phase != Phase.NeedLogin) Box(Modifier.align(androidx.compose.ui.Alignment.BottomEnd).navigationBarsPadding().padding(16.dp)) { tv.plurx.app.diagnostics.DiagnosticReportButton(category="connection") }
        tv.plurx.app.diagnostics.DiagnosticReportHost()
    }
}

@Composable
internal fun MainNav(
    vm: AppViewModel,
    reminderChannel: StateFlow<String?>,
    onReminderChannelUsed: () -> Unit,
    invitationId: StateFlow<String?>,
    onInvitationUsed: () -> Unit,
    controller: androidx.navigation.NavHostController? = null,
) {
    val nav = controller ?: rememberNavController()
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val home by vm.home.collectAsStateWithLifecycle()
    val features by vm.features.collectAsStateWithLifecycle()
    val formFactor = currentFormFactor()
    val meridian = preferences.layout == tv.plurx.app.data.ViewerLayout.Meridian
    val marquee = preferences.layout.marqueeFamily
    // Every layout but Standard owns primary destinations through selectPrimary;
    // Standard keeps its original Home navigation.
    val primaryShell = meridian || marquee
    // A screen showing full-bleed video claims this; the chrome below hides
    // while it is held (see ImmersiveChrome).
    val immersive = remember { tv.plurx.app.ui.ImmersiveChrome() }
    var selectedPrimary by rememberSaveable { mutableStateOf("home") }
    var selectedSource by rememberSaveable { mutableStateOf<String?>(null) }
    var sourceNotice by rememberSaveable { mutableStateOf<String?>(null) }
    val encore = preferences.layout == tv.plurx.app.data.ViewerLayout.Encore
    val television = formFactor == FormFactor.Television
    val identity = Triple(vm.identityOrigin, vm.currentUserId, vm.serverInstanceId)
    // Whether another Cinema shares a library with this profile, which decides
    // a television's Movies and Shows tabs in Encore. Asked wherever the app
    // opens and again on each return to Home, like the rest of Home; a refusal
    // keeps the last answer. Held as the profile it is true of, and across the
    // process, so that a page restored in it still has its tab.
    var sharedLibraryOf by rememberSaveable { mutableStateOf<String?>(null) }
    val sharedLibrary = sharedLibraryOf == identity.toString()
    var sharedLibraryAsked by remember(identity) { mutableStateOf(false) }
    val onHome = nav.currentBackStackEntryAsState().value?.destination?.route == tv.plurx.app.ui.HOME_ROUTE
    LaunchedEffect(identity, encore && television, features.shared_libraries, onHome) {
        if (!encore || !television || !onHome && sharedLibraryAsked) return@LaunchedEffect
        if (!features.shared_libraries) { sharedLibraryOf = null; return@LaunchedEffect }
        try {
            sharedLibraryOf = identity.toString().takeIf { tv.plurx.app.data.SharedLibraryClient.create().assignments().isNotEmpty() }
            sharedLibraryAsked = true
        } catch (cancelled: kotlinx.coroutines.CancellationException) {
            throw cancelled
        } catch (_: Exception) {
        }
    }
    val destinations = if (encore) tv.plurx.app.ui.encoreDestinations(features, home.libraries, sharedLibrary, television)
        else meridianDestinations(features, television)
    // The back stack decides what a tab press does; selectedPrimary only
    // mirrors it for the tab bar's highlight.
    val container = if (encore) tv.plurx.app.ui.encoreContainer() else formFactor
    val encoreRail = encore && container == FormFactor.Expanded
    fun selectPrimary(destination: MeridianDestination) {
        nav.navigatePrimary(destination.route, destinations.map { it.route }, within = "live-tv".takeIf { encore && !encoreRail })
        selectedPrimary = destination.id
    }
    // A shared library's card. One whose server has not answered has no library to open yet; it offers another try.
    fun openSharedLibrary(shelf: tv.plurx.app.ui.SharedShelf) {
        shelf.row?.let { nav.navigate(tv.plurx.app.ui.sharedLibraryRoute(it)) }
    }
    fun selectSource(ids: String, name: String) {
        // Already on this library's page, or on something opened from it. A
        // title opened from the overview's Latest shelf is neither.
        val libraryOpen = runCatching { nav.getBackStackEntry("library/{ids}/{name}") }.isSuccess
        if (selectedPrimary == "libraries" && selectedSource == ids && libraryOpen && nav.currentDestination?.route != "libraries") return
        val openFromOverview = nav.currentDestination?.route == "libraries"
        if (selectedSource != ids) nav.clearBackStack("libraries")
        nav.navigate("libraries") {
            popUpTo(nav.graph.startDestinationId) { saveState = selectedPrimary != "libraries" }
            launchSingleTop = true
            restoreState = selectedSource == ids
        }
        if (selectedSource != ids || openFromOverview || runCatching { nav.getBackStackEntry("library/{ids}/{name}") }.isFailure) nav.navigate("library/$ids/${Uri.encode(name)}")
        selectedPrimary = "libraries"
        selectedSource = ids
        sourceNotice = null
    }
    LaunchedEffect(home.libraries, home.loading, selectedSource) {
        val source = selectedSource ?: return@LaunchedEffect
        if (!home.loading && source.split(',').any { id -> home.libraries.none { it.id.toString() == id } }) {
            nav.clearBackStack("libraries")
            selectedSource = null
            sourceNotice = "The selected library is no longer available. Choose another library."
            if (selectedPrimary == "libraries") {
                nav.navigate("libraries") { popUpTo(nav.graph.startDestinationId); launchSingleTop = true }
            }
        }
    }

    val shellFocus = remember { tv.plurx.app.ui.ShellFocus() }
    // One Back for the system, a page's own control and the companion remote:
    // leave the page, then from a tab root go to the shell's navigation (a
    // television only: touch has no focus to move), then Home.
    fun back(entry: androidx.navigation.NavBackStackEntry): Boolean = when {
        nav.currentBackStackEntry?.id != entry.id -> false
        nav.popBackStackFrom(entry) -> true
        nav.currentDestination?.route == tv.plurx.app.ui.HOME_ROUTE -> false
        formFactor == FormFactor.Television && shellFocus.take() -> true
        else -> nav.backToHome(destinations.map { it.route })
    }

    val context = LocalContext.current
    val remote = remember(context) { RemoteRuntime.get(context) }
    val invitations = remember(context) { tv.plurx.app.invitations.InvitationRuntime.get(context) }
    LaunchedEffect(vm.identityOrigin, vm.currentUserId, vm.serverInstanceId, invitations.authorizationGeneration) { invitations.configure(vm, remote) }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { invitations.resume() }
    val remoteNavigation = remember { RemoteNavigationCoordinator() }
    val currentEntry by nav.currentBackStackEntryAsState()
    val entryScope = currentEntry?.id ?: "restricted"
    val route = currentEntry?.destination?.route.orEmpty()
    val category = tv.plurx.app.remote.RemoteRoutes.category(route)
    val selectHome by androidx.compose.runtime.rememberUpdatedState({
        if (primaryShell) selectPrimary(MeridianDestination("home", "Home", "home"))
        // Everything above the viewer graph, not "home" itself: after a layout
        // change a tab root can be the bottom page, with no Home under it.
        else nav.navigate("home") { popUpTo(nav.graph.startDestinationId); launchSingleTop = true }
    })
    val profileIdentity = identity
    var previousProfile by remember { mutableStateOf(profileIdentity) }
    LaunchedEffect(profileIdentity) {
        if (previousProfile != profileIdentity) {
            destinations.forEach { nav.clearBackStack(it.route) }
            nav.clearBackStack("libraries")
            nav.navigate("home") { popUpTo(nav.graph.id) { inclusive = true }; launchSingleTop = true }
            selectedPrimary = "home"; selectedSource = null; sourceNotice = null
            remoteNavigation.resetIdentity()
            remoteNavigation.onHome = { selectHome() }
            previousProfile = profileIdentity
        }
    }
    LaunchedEffect(currentEntry?.id, route, destinations, encoreRail) {
        val primary = tv.plurx.app.ui.primaryOf(route, destinations.map { it.route })
        val tab = if (encore) tv.plurx.app.ui.encoreTabOf(route, destinations, !encoreRail && nav.isOver("live-tv")) else destinations.firstOrNull { it.route == primary }
        tab?.let { selectedPrimary = it.id }
    }
    // Live TV's switcher asks for one of its views from the Channels page.
    var requestedLiveView by remember { mutableStateOf<tv.plurx.app.ui.LiveTvView?>(null) }
    var requestedDvrChip by remember { mutableStateOf<tv.plurx.app.livetv.DvrChip?>(null) }
    val liveTvSwitcher = if (encore) tv.plurx.app.ui.LiveTvSwitcher(tv.plurx.app.ui.liveTvViews(features, encoreRail), features.recordings) { view ->
        when {
            encoreRail && view == tv.plurx.app.ui.LiveTvView.Recordings -> nav.navigatePrimary("recordings", destinations.map { it.route })
            view == tv.plurx.app.ui.LiveTvView.Channels -> nav.openView("library-channels")
            view == tv.plurx.app.ui.LiveTvView.Recordings && !features.live_tv -> nav.openView("recordings")
            else -> { requestedLiveView = view; nav.navigatePrimary("live-tv", destinations.map { it.route }) }
        }
    } else null
    DisposableEffect(entryScope, category) {
        val entry = currentEntry
        remoteNavigation.enter(entryScope, category) { entry != null && back(entry) }
        onDispose { remoteNavigation.releaseScope(entryScope) }
    }
    DisposableEffect(remoteNavigation) {
        remoteNavigation.onHome = { selectHome() }
        onDispose { remote.suspendNavigation(); remoteNavigation.resetIdentity() }
    }
    LaunchedEffect(vm.identityOrigin, vm.currentUserId, vm.serverInstanceId, remote.enabled, remote.sceneEligible) {
        remote.configure(vm, remoteNavigation, tv.plurx.app.player.isTelevision(context))
        // configure may retire the former authenticated remote identity as well.
        remoteNavigation.onHome = { selectHome() }
    }
    val dvrScope = rememberCoroutineScope()
    val token = Session.token.orEmpty()
    val dvr = androidx.compose.runtime.remember(vm.identityOrigin, token, dvrScope) {
        if (token.isEmpty()) null
        else runCatching { DvrController(DvrApi(vm.origin, token), dvrScope) }.getOrNull()
    }
    DisposableEffect(dvr) {
        dvr?.load()
        dvr?.startDuePoll()
        dvr?.startObservation()
        onDispose { dvr?.stopObservation() }
    }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { dvr?.startObservation() }
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { dvr?.stopObservation() }
    val requestedChannel by reminderChannel.collectAsStateWithLifecycle()
    LaunchedEffect(requestedChannel) {
        val channel = requestedChannel ?: return@LaunchedEffect
        // `launchSingleTop`, because tapping the same notification twice is one
        // request to watch one channel, not two Live TV screens stacked — and
        // two of them would mean two tuner leases.
        nav.navigate("live-tv?channel=${Uri.encode(channel)}") { launchSingleTop = true }
        onReminderChannelUsed()
    }
    // Composed before the NavHost, so a page's own Back handling and the
    // NavHost's pop both come first; this answers only where they end.
    BackHandler(enabled = currentEntry?.let { nav.isTabRoot(it) && it.destination.route != tv.plurx.app.ui.HOME_ROUTE } == true) {
        currentEntry?.let(::back)
    }
    Box(Modifier.fillMaxSize().onGloballyPositioned { remoteNavigation.viewport = it.boundsInWindow() }) {
    CompositionLocalProvider(LocalRemoteClient provides remote, LocalRemoteNavigation provides remoteNavigation, LocalRemoteScope provides entryScope, tv.plurx.app.ui.LocalImmersiveChrome provides immersive) {
    val chromeVisible = tv.plurx.app.ui.shellChromeVisible(primaryShell, immersive.active, route, remoteNavigation.route)
    // The navigation belongs to the page on screen, whether or not that page has gone full screen where it stands.
    val chromeOnPage = tv.plurx.app.ui.shellChromeVisible(primaryShell, false, route, null)
    val marqueeInsets = if (marquee) marqueeContentInsets(container, preferences.tabletNavigation) else MarqueeInsets()
    val tabletChrome = remember { tv.plurx.app.ui.TabletChrome() }
    val topBarRoom = if (marquee && chromeVisible && container == FormFactor.Expanded) with(androidx.compose.ui.platform.LocalDensity.current) { marqueeInsets.top.toPx() } else 0f
    androidx.compose.runtime.SideEffect { tabletChrome.barRoom = topBarRoom }
    LaunchedEffect(route, preferences.tabletNavigation, chromeVisible) { tabletChrome.rest() }
    // What the navigation takes from a page it shows on. Encore's bar and pill
    // float over the pages, so each page steps around them itself
    // (ViewerPage); only its rail takes room.
    val shellRoom = when {
        encore -> tv.plurx.app.ui.ShellRoom(start = marqueeInsets.start)
        marquee -> tv.plurx.app.ui.ShellRoom(marqueeInsets.start, marqueeInsets.top, marqueeInsets.bottom, navigationBar = formFactor == FormFactor.Compact)
        meridian -> tv.plurx.app.ui.ShellRoom(
            start = when (formFactor) { FormFactor.Compact -> 0.dp; FormFactor.Television -> 88.dp; FormFactor.Expanded -> 208.dp },
            top = 88.dp,
            bottom = if (formFactor == FormFactor.Compact) 88.dp else 0.dp,
        )
        else -> tv.plurx.app.ui.ShellRoom()
    }
    val shellCovered = if (encore) marqueeInsets.copy(start = 0.dp) else MarqueeInsets()
    val shellPlacement = remember(shellRoom, shellCovered, primaryShell) {
        tv.plurx.app.ui.ShellPlacement(shellRoom, shellCovered, topShown = { tabletChrome.barShown }) { pageRoute ->
            tv.plurx.app.ui.shellChromeVisible(primaryShell, immersive.active, pageRoute.orEmpty(), remoteNavigation.route)
        }
    }
    CompositionLocalProvider(
        tv.plurx.app.ui.components.LocalTvFocusStyle provides if (marquee) tv.plurx.app.ui.components.TvFocusStyle.Marquee else tv.plurx.app.ui.components.TvFocusStyle.Standard,
        tv.plurx.app.ui.LocalShellPlacement provides shellPlacement,
        tv.plurx.app.ui.LocalShellTabs provides primaryShell,
        tv.plurx.app.ui.LocalLiveTvSwitcher provides liveTvSwitcher,
        tv.plurx.app.ui.LocalEncoreTv provides (encore && television),
        tv.plurx.app.ui.LocalEncoreTouch provides (encore && !television),
        tv.plurx.app.ui.LocalPageEdge provides if (encore) tv.plurx.app.ui.encoreEdge(container) else null,
    ) {
    // Always this wrapper, so changing layout does not rebuild the pages under it.
    MaterialTheme(MaterialTheme.colorScheme, if (encore && television) tv.plurx.app.ui.encoreShapes(MaterialTheme.shapes) else MaterialTheme.shapes, if (encore && television) tv.plurx.app.ui.encoreType(MaterialTheme.typography) else MaterialTheme.typography) {
    // Unpadded: each page takes its own place beside the navigation (ViewerPage).
    NavHost(navController = nav, startDestination = "viewer", modifier = Modifier.nestedScroll(tabletChrome.scroll)
        .then(if (topBarRoom > 0f) Modifier.pointerInput(tabletChrome, tabletChrome.pull) else Modifier)
        .then(if (encore && television) tv.plurx.app.ui.encorePageFocus(shellFocus) else Modifier)) {
        // A retained graph parent gives every primary root its own saved-state key.
        // Retaining Home itself would alias a popped foreign branch to Home.
        navigation(startDestination = "home", route = "viewer") {
        composable("libraries") { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            // Encore lists other servers' libraries among its own.
            LaunchedEffect(encore, features.shared_libraries) { if (encore) vm.loadSharedShelves() }
            MeridianLibraries(
                home.libraries, sourceNotice, { selectSource(it.id.toString(), it.name) },
                items = home.libraryItems, totals = home.libraryTotals, loading = home.loading, error = home.error,
                lastOpened = tv.plurx.app.ui.lastOpenedIds(selectedSource),
                onOpenItem = { id -> nav.navigate("detail/$id") },
                shared = if (encore) home.sharedShelves.values.flatten() else emptyList(),
                onShared = ::openSharedLibrary,
                onRetryShared = vm::loadSharedShelves,
            )
            }
        }
        // Encore's television tabs for a server with one library of each kind.
        listOf(tv.plurx.app.ui.MOVIES_ROUTE, tv.plurx.app.ui.SHOWS_ROUTE).forEach { tab ->
            composable(tab) { entry ->
                ViewerPage(nav, entry, behindBar = true) {
                val library = tv.plurx.app.ui.libraryOfTab(tab, home.libraries)
                if (library == null) tv.plurx.app.ui.components.LoadingBox()
                else LibraryScreen(
                    vm = vm,
                    libraryIds = listOf(library.id),
                    title = library.name,
                    onOpenItem = { id -> nav.navigate("detail/$id") },
                    onBack = { back(entry) },
                )
                }
            }
        }
        composable("home") { entry ->
            // Plays the featured title from where it was left, or from its start.
            fun playFeatured(id: Long, startOver: Boolean) {
                // Another server's title is started by its own page.
                if (tv.plurx.app.data.SharedItems.isShared(id)) {
                    vm.startSharedOnArrival(id, startOver)
                    nav.navigate("detail/$id")
                    return
                }
                val owner = entry.id
                val authorization = Session.playbackAuthorization()
                dvrScope.launch {
                    val target = try { vm.homePlayback(id, startOver) } catch (cancelled: kotlinx.coroutines.CancellationException) { throw cancelled } catch (_: Exception) { null }
                    if (nav.currentBackStackEntry?.id == owner && Session.playbackAuthorization() == authorization) {
                        if (target != null) nav.navigate("player/${target.itemId}/${target.fileId}/${target.startMs}")
                        else nav.navigate("detail/$id")
                    }
                }
            }
            ViewerPage(nav, entry, behindBar = true, behindPill = television) {
            HomeScreen(
                vm = vm,
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onOpenCollection = { title, libraries ->
                    // The library whose own tab it is, when it has one.
                    val tab = if (libraries.size != 1) null else destinations.firstOrNull { tv.plurx.app.ui.libraryOfTab(it.route, libraries) != null }
                    if (tab != null) selectPrimary(tab)
                    else if (primaryShell && destinations.any { it.id == "libraries" }) selectSource(libraries.joinToString(",") { it.id.toString() }, title) else nav.navigate("library/${libraries.joinToString(",") { it.id.toString() }}/${Uri.encode(title)}")
                },
                onOpenRow = { id, title -> nav.navigate("row/$id/${Uri.encode(title)}") },
                onSearch = { nav.navigate("search") },
                onPlayFeatured = { id -> playFeatured(id, startOver = false) },
                onStartOverFeatured = { id -> playFeatured(id, startOver = true) },
                onOpenDownloads = { nav.navigate("downloads") },
                onOpenSettings = { nav.navigate("settings") },
                onOpenLiveTv = { nav.navigate("live-tv") },
                onOpenRecordings = { nav.navigate("recordings") },
                onOpenLibraryChannels = { nav.navigate("library-channels") },
                onOpenSharedLibraries = { nav.navigate("shared-libraries") },
                onOpenSharedLibrary = { nav.navigate(it) },
            )
            }
        }
        composable(
            "library/{ids}/{name}",
            arguments = listOf(
                navArgument("ids") { type = NavType.StringType },
                navArgument("name") { type = NavType.StringType },
            ),
        ) { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            LibraryScreen(
                vm = vm,
                libraryIds = entry.arguments!!.getString("ids").orEmpty().split(',').mapNotNull(String::toLongOrNull),
                title = entry.arguments!!.getString("name").orEmpty(),
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onBack = { back(entry) },
            )
            }
        }
        composable(
            "row/{id}/{name}",
            arguments = listOf(
                navArgument("id") { type = NavType.LongType },
                navArgument("name") { type = NavType.StringType },
            ),
        ) { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            RowScreen(
                vm = vm,
                rowId = entry.arguments!!.getLong("id"),
                title = entry.arguments!!.getString("name").orEmpty(),
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onBack = { back(entry) },
            )
            }
        }
        composable("search") { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            SearchScreen(
                vm = vm,
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onBack = { back(entry) },
            )
            }
        }
        composable(
            tv.plurx.app.ui.DETAIL_ROUTE,
            arguments = listOf(navArgument("id") { type = NavType.LongType }),
        ) { entry ->
            ViewerPage(nav, entry, behindBar = true, behindPill = encore && television) {
            DetailScreen(
                vm = vm,
                itemId = entry.arguments!!.getLong("id"),
                onPlay = { itemId, fileId, startMs, tracks ->
                    nav.navigate("player/$itemId/$fileId/$startMs" + preplayRouteQuery(tracks))
                },
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onViewPhoto = { id -> nav.navigate("photo/$id") },
                onRead = { itemId, fileId -> nav.navigate("reader/$itemId/$fileId") },
                onReadPdf = { fileId, expectedSize -> nav.navigate("pdf-reader/$fileId/$expectedSize") },
                onMakeChannel = { item ->
                    nav.navigate("library-channels?seedId=${item.id}&seedKind=${Uri.encode(item.kind)}&seedTitle=${Uri.encode(item.title)}")
                },
                onBack = { back(entry) },
            )
            }
        }
        composable(
            "reader/{itemId}/{fileId}",
            arguments = listOf(
                navArgument("itemId") { type = NavType.LongType },
                navArgument("fileId") { type = NavType.LongType },
            ),
        ) { entry ->
            ViewerPage(nav, entry) {
            ReaderScreen(
                itemId = entry.arguments!!.getLong("itemId"),
                fileId = entry.arguments!!.getLong("fileId"),
                onExit = { nav.popBackStackFrom(entry) },
            )
            }
        }
        composable(
            "pdf-reader/{fileId}/{expectedSize}",
            arguments = listOf(
                navArgument("fileId") { type = NavType.LongType },
                navArgument("expectedSize") { type = NavType.LongType },
            ),
        ) { entry ->
            ViewerPage(nav, entry) {
            PdfReaderScreen(
                fileId = entry.arguments!!.getLong("fileId"),
                expectedSize = entry.arguments!!.getLong("expectedSize"),
                onExit = { nav.popBackStackFrom(entry) },
            )
            }
        }
        composable(
            "photo/{id}",
            arguments = listOf(navArgument("id") { type = NavType.LongType }),
        ) { entry ->
            ViewerPage(nav, entry) {
            PhotoScreen(
                itemId = entry.arguments!!.getLong("id"),
                onBack = { back(entry) },
            )
            }
        }
        composable(tv.plurx.app.ui.SHARED_LIBRARY_ROUTE) { entry ->
            ViewerPage(nav, entry, behindBar = encore) {
            if (encore) tv.plurx.app.ui.SharedLibraryScreen(
                vm = vm,
                library = remember(entry) { tv.plurx.app.ui.sharedLibraryOf(entry.arguments!!) },
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onBack = { back(entry) },
            ) else SharedLibrariesScreen(onBack = { back(entry) }, initial = remember(entry) { tv.plurx.app.ui.sharedLibraryOf(entry.arguments!!) })
            }
        }
        composable("shared-libraries") { entry ->
            // Encore's shared libraries are on its Libraries page. This one can be left on the stack by a
            // change of layout, or be restored with it.
            if (encore) LaunchedEffect(entry) {
                nav.navigate("libraries") { popUpTo("shared-libraries") { inclusive = true }; launchSingleTop = true }
            } else ViewerPage(nav, entry) {
            SharedLibrariesScreen(onBack = { back(entry) })
            }
        }
        composable("sharing-settings") { entry ->
            ViewerPage(nav, entry) {
            SharedSharingSettingsScreen(onBack = { back(entry) },
                onLibraries = {
                    // Encore's shared libraries are on its Libraries page.
                    val libraries = destinations.firstOrNull { it.id == "libraries" }
                    // A television with one library of each kind has no tab for the page.
                    if (encore && libraries != null) selectPrimary(libraries) else nav.navigate(if (encore) "libraries" else "shared-libraries")
                })
            }
        }
        composable("settings") { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            SettingsScreen(
                vm = vm,
                onBack = { back(entry) },
                onOpenLiveTvSettings = { nav.navigate("live-tv-settings") },
                onOpenSharing = { nav.navigate("sharing-settings") },
                onOpenRemotes = { nav.navigate("remote-devices") },
                onOpenDiagnostics = { nav.navigate("settings-diagnostics") },
                onOpenSetupCheck = { nav.navigate("settings-setup-check") },
            )
            }
        }
        composable(
            "live-tv?channel={channel}",
            arguments = listOf(
                navArgument("channel") {
                    type = NavType.StringType
                    nullable = true
                    defaultValue = null
                },
            ),
        ) { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            // Its player keeps what it tuned for one origin. A later change of
            // node is followed by the client, not by loading the page again.
            val liveOrigin = remember(vm.identityOrigin, token) { vm.origin }
            LiveTvScreen(
                origin = liveOrigin,
                dvrController = dvr,
                initialChannelId = entry.arguments?.getString("channel"),
                requestedView = requestedLiveView,
                openRailRecordings = if (encoreRail && features.recordings) ({ chip ->
                    if (nav.currentBackStackEntry?.id == entry.id) {
                        requestedDvrChip = chip
                        nav.navigatePrimary("recordings", destinations.map { it.route })
                    }
                }) else null,
                onRequestedViewShown = { requestedLiveView = null },
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onOpenRecording = { id -> nav.navigate("recording/${Uri.encode(id)}") },
                onOpenRecordingActivity = { nav.navigate("recording-activity") },
                onBack = { back(entry) },
            )
            }
        }
        composable("recordings") { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            DvrRecordingsScreen(
                controller = dvr,
                requestedChip = requestedDvrChip,
                onChipShown = { requestedDvrChip = null },
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onOpenRecording = { id -> nav.navigate("recording/${Uri.encode(id)}") },
                onOpenActivity = { nav.navigate("recording-activity") },
                onBack = { back(entry) },
            )
            }
        }
        composable(
            "recording/{id}",
            arguments = listOf(navArgument("id") { type = NavType.StringType }),
        ) { entry ->
            ViewerPage(nav, entry) {
            DvrRecordingDetailScreen(
                controller = dvr,
                recordingId = entry.arguments?.getString("id").orEmpty(),
                onOpenItem = { id -> nav.navigate("detail/$id") },
                onBack = { back(entry) },
            )
            }
        }
        composable("recording-activity") { entry ->
            ViewerPage(nav, entry) {
            DvrCaptureActivityScreen(
                controller = dvr,
                onOpenRecording = { id -> nav.navigate("recording/${Uri.encode(id)}") },
                onBack = { back(entry) },
            )
            }
        }
        composable(
            "library-channels?seedId={seedId}&seedKind={seedKind}&seedTitle={seedTitle}",
            arguments = listOf(
                navArgument("seedId") { type = NavType.LongType; defaultValue = -1L },
                navArgument("seedKind") { type = NavType.StringType; nullable = true },
                navArgument("seedTitle") { type = NavType.StringType; nullable = true },
            ),
        ) { entry ->
            // Encore's phone page runs behind the floating bar, as Live TV does.
            ViewerPage(nav, entry, behindBar = encore && !television) {
            LibraryChannelsScreen(
                vm = vm,
                seedItemId = entry.arguments?.getLong("seedId")?.takeIf { it > 0 },
                seedKind = entry.arguments?.getString("seedKind"),
                seedTitle = entry.arguments?.getString("seedTitle"),
                onWatchFromStart = { itemId, fileId, channelId ->
                    nav.navigate("player/$itemId/$fileId/0?returnChannel=${Uri.encode(channelId)}")
                },
                onBack = { back(entry) },
                onOpenItem = { id -> nav.navigate("detail/$id") },
            )
            }
        }
        composable("remote-devices") { entry -> ViewerPage(nav, entry) { RemoteDeviceSettings(remote) { back(entry) } } }
        composable("settings-diagnostics") { entry -> ViewerPage(nav, entry, behindBar = true) { EncoreDiagnostics(vm.origin) { back(entry) } } }
        composable("settings-setup-check") { entry -> ViewerPage(nav, entry, behindBar = true) { tv.plurx.app.setupcheck.SetupCheckScreen({ back(entry) }) } }
        composable("live-tv-settings") { entry ->
            ViewerPage(nav, entry) {
            LiveTvSettingsScreen(origin = vm.origin, onBack = { back(entry) })
            }
        }
        composable("downloads") { entry ->
            ViewerPage(nav, entry, behindBar = true) {
            DownloadsScreen(
                vm = vm,
                onPlay = { id -> nav.navigate("offline/$id") },
                onRead = { id -> nav.navigate("offline-book/$id") },
                onBack = { back(entry) },
            )
            }
        }
        composable(
            "offline-book/{id}",
            arguments = listOf(navArgument("id") { type = NavType.StringType }),
        ) { entry ->
            ViewerPage(nav, entry) {
            OfflineBookReaderScreen(
                bookId = entry.arguments!!.getString("id").orEmpty(),
                onExit = { nav.popBackStackFrom(entry) },
            )
            }
        }
        composable(
            "offline/{id}",
            arguments = listOf(navArgument("id") { type = NavType.StringType }),
        ) { entry ->
            ViewerPage(nav, entry) {
            OfflinePlayerScreen(
                downloadId = entry.arguments!!.getString("id").orEmpty(),
                onExit = { nav.popBackStackFrom(entry) },
                vm = vm,
            )
            }
        }
        composable(
            // `audio` and `subtitle` are the viewer's pre-play choice and are
            // optional: an ordinary Play navigates to exactly the route it
            // always did, and the next episode below carries neither — the
            // choice belongs to one playback, not to the queue.
            "player/{itemId}/{fileId}/{startMs}?audio={audio}&subtitle={subtitle}&subtitleId={subtitleId}&returnChannel={returnChannel}",
            arguments = listOf(
                navArgument("itemId") { type = NavType.LongType },
                navArgument("fileId") { type = NavType.LongType },
                navArgument("startMs") { type = NavType.LongType },
                navArgument("audio") {
                    type = NavType.StringType
                    nullable = true
                    defaultValue = null
                },
                navArgument("subtitle") {
                    type = NavType.StringType
                    nullable = true
                    defaultValue = null
                },
                navArgument("returnChannel") {
                    type = NavType.StringType
                    nullable = true
                    defaultValue = null
                },
                navArgument("subtitleId") {
                    type = NavType.StringType
                    nullable = true
                    defaultValue = null
                },
            ),
        ) { entry ->
            ViewerPage(nav, entry) {
            val a = entry.arguments!!
            PlayerScreen(
                vm = vm,
                itemId = a.getLong("itemId"),
                fileId = a.getLong("fileId"),
                startMs = a.getLong("startMs"),
                preplayTracks = preplayTracksFromRoute(
                    audio = a.getString("audio"),
                    subtitle = a.getString("subtitle"),
                    subtitleId = a.getString("subtitleId"),
                ),
                returnChannelId = a.getString("returnChannel"),
                onReturnToChannel = {
                    a.getString("returnChannel")?.let(
                        tv.plurx.app.librarychannels.LibraryChannelPlayer::returnToChannel
                    )
                    nav.popBackStack("library-channels", inclusive = false)
                },
                onUpNextSeries = { id -> nav.returnToSeriesFrom(entry, id) },
                onPlayNext = { target ->
                    nav.playNextFrom(entry, target.itemId, "player/${target.itemId}/${target.fileId}/${target.startMs}")
                },
                onExit = { nav.popBackStackFrom(entry) },
            )
            }
        }
    }
    }
    }
    MeridianChrome(chromeVisible && meridian, formFactor, selectedPrimary, destinations, home.libraries,
        onSelect = ::selectPrimary, onLibrary = { selectSource(it.id.toString(), it.name) }, focus = shellFocus)
    if (encore) MarqueeChrome(chromeOnPage, container, selectedPrimary, destinations, onSelect = ::selectPrimary, focus = shellFocus,
        tabs = tv.plurx.app.ui.encoreTabs(destinations, container), icon = ::encoreIcon, fade = true,
        immersive = chromeOnPage && !chromeVisible, navigation = preferences.tabletNavigation, tablet = tabletChrome)
    else if (marquee) MarqueeChrome(chromeOnPage, formFactor, selectedPrimary, destinations, onSelect = ::selectPrimary, focus = shellFocus,
        immersive = chromeOnPage && !chromeVisible, navigation = preferences.tabletNavigation, tablet = tabletChrome)
    }
    val requestedInvitation by invitationId.collectAsStateWithLifecycle()
    requestedInvitation?.let { invitation ->
        AlertDialog(onDismissRequest = onInvitationUsed, title = { Text("Open invited screen?") },
            text = { Text("Use the saved Cinema profile that received this invitation. Opening the remote does not take control or start playback. " + invitations.status) },
            confirmButton = { TextButton(onClick = { if (invitations.canOpenTap(invitation)) { invitations.tap(invitation); onInvitationUsed() } }) { Text("Open remote") } },
            dismissButton = { TextButton(onClick = onInvitationUsed) { Text("Dismiss") } })
    }
    RemoteRootOverlay(remote, television = tv.plurx.app.player.isTelevision(context))
    if (!tv.plurx.app.player.isTelevision(context)) NearbySignInOverlay(vm, preferences.nearbySignIn)
    }
    }
}

/**
 * One page of the graph: its companion-remote scope, whether it is a tab's
 * first page, and its place under Encore's floating navigation. A page is held
 * clear of the phone's bar and the television's pill unless it says it runs
 * behind them; one that does reads what they cover from LocalShellInsets and
 * keeps its own ends clear.
 */
@Composable
private fun ViewerPage(
    nav: androidx.navigation.NavController,
    entry: androidx.navigation.NavBackStackEntry,
    behindBar: Boolean = false,
    behindPill: Boolean = false,
    content: @Composable () -> Unit,
) {
    // Held for the page's life: on its way out it is no longer on the stack to ask.
    // Only a layout with tabs has tab roots: a page left at the bottom by a
    // change to Standard needs its Back control, which goes Home.
    val root = remember(entry.id) { nav.isTabRoot(entry) } && tv.plurx.app.ui.LocalShellTabs.current
    // This page's own place, by its own route: a player has the whole window
    // while the page under it is still beside the navigation.
    val placement = tv.plurx.app.ui.LocalShellPlacement.current
    val shown = placement.showsOn(entry.destination.route)
    val room = if (shown) placement.room else tv.plurx.app.ui.ShellRoom()
    val covered = if (shown) placement.covered else MarqueeInsets()
    val top = if (behindPill) 0.dp else covered.top
    val bottom = if (behindBar) 0.dp else covered.bottom
    CompositionLocalProvider(
        LocalRemoteScope provides entry.id,
        tv.plurx.app.ui.LocalTabRoot provides root,
        tv.plurx.app.ui.LocalShellStartInset provides room.start,
        tv.plurx.app.ui.LocalShellInsets provides MarqueeInsets(top = covered.top - top, bottom = covered.bottom - bottom),
    ) {
        // Always this Box, so hiding the navigation for full screen moves the page and does not rebuild it.
        Box(
            Modifier.fillMaxSize()
                .padding(start = room.start, bottom = room.bottom + bottom)
                .then(if (room.navigationBar || bottom > 0.dp) Modifier.navigationBarsPadding() else Modifier)
                // Read while laying out, so a top bar tucking away moves the page without recomposing it.
                .layout { measurable, constraints ->
                    val taken = ((room.top + top).toPx() * placement.topShown()).roundToInt()
                    val page = measurable.measure(constraints.offset(vertical = -taken))
                    layout(page.width, constraints.constrainHeight(page.height + taken)) { page.place(0, taken) }
                },
        ) { content() }
    }
}

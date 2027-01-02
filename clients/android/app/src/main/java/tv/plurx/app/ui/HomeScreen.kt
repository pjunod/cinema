package tv.plurx.app.ui

import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import tv.plurx.app.ui.components.TvTextButton
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.filled.Tune
import androidx.compose.runtime.key
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.LiveTv
import androidx.compose.material.icons.filled.VideoLibrary
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.runtime.LaunchedEffect
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import tv.plurx.app.data.BINGE_POLL_MS
import tv.plurx.app.data.BingeCopy
import tv.plurx.app.data.Features
import tv.plurx.app.data.HomeSection
import tv.plurx.app.data.homeSections
import tv.plurx.app.data.SHORTCUTS_KEY
import tv.plurx.app.data.ShortcutTarget
import tv.plurx.app.data.fromSource
import tv.plurx.app.data.shortcutTiles
import tv.plurx.app.data.Item
import tv.plurx.app.data.Library
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.MediaFactChip
import tv.plurx.app.ui.components.MediaRow
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.ui.components.PosterResolutionPlacement
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.components.tallArt
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.components.itemResolutionFact
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.VideoChrome
import tv.plurx.app.remote.*

/** The Customize Home button's place at the end of a television page. */
private const val CUSTOMIZE_KEY = "customize"


/** The optional sections Home links to from its header, each behind a server switch. */
internal enum class HomeHeaderSection { LiveTv, Recordings, LibraryChannels, SharedLibraries }

/**
 * Which optional sections Home shows an entry for. Only the entries are
 * hidden — the routes stay registered, so a deep link or reminder still lands
 * on the section's own disabled state.
 */
internal fun homeHeaderSections(features: Features): Set<HomeHeaderSection> = buildSet {
    if (features.live_tv) add(HomeHeaderSection.LiveTv)
    if (features.recordings) add(HomeHeaderSection.Recordings)
    if (features.library_channels) add(HomeHeaderSection.LibraryChannels)
    if (features.shared_libraries) add(HomeHeaderSection.SharedLibraries)
}

/**
 * The header's remote-navigation stops, in D-pad order. A hidden section's
 * key must not stay in the order: linear remote navigation would otherwise
 * step onto a stop with no control behind it.
 */
internal fun homeHeaderRemoteKeys(features: Features): List<String> = buildList {
    val sections = homeHeaderSections(features)
    add("home:search")
    if (HomeHeaderSection.LiveTv in sections) add("home:live")
    add("home:customize")
    if (HomeHeaderSection.SharedLibraries in sections) add("home:shared")
}

@Composable
fun HomeScreen(
    vm: AppViewModel,
    onOpenItem: (Long) -> Unit,
    onOpenCollection: (title: String, libraries: List<Library>) -> Unit,
    onSearch: () -> Unit,
    onPlayFeatured: (Long) -> Unit = onOpenItem,
    /** The featured title from its beginning, whatever its watch position. */
    onStartOverFeatured: (Long) -> Unit = onPlayFeatured,
    onOpenDownloads: () -> Unit,
    onOpenSettings: () -> Unit,
    onOpenLiveTv: () -> Unit = {},
    onOpenRecordings: () -> Unit = {},
    onOpenLibraryChannels: () -> Unit = {},
    onOpenSharedLibraries: () -> Unit = {},
    onOpenRow: (id: Long, title: String) -> Unit = { _, _ -> },
    /** Opens another server's library by its route (`sharedLibraryRoute`). */
    onOpenSharedLibrary: (route: String) -> Unit = {},
) {
    val state by vm.home.collectAsStateWithLifecycle()
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val features by vm.features.collectAsStateWithLifecycle()
    val meridian = preferences.layout == tv.plurx.app.data.ViewerLayout.Meridian
    // Marquee's shell carries the destinations this header would repeat
    // (search, settings, Live TV, recordings, channels, shared libraries).
    //
    var customizing by rememberSaveable { mutableStateOf(false) }
    if (customizing) CustomizeHome(vm) { customizing = false }
    // Marquee TV focus map (design reference §3):
    //   default  → first card of the first visible shelf (Continue watching
    //              when the server's Home order puts it first), once per visit
    //   Up       → previous shelf (its View all, then its cards); from the
    //              first shelf, the top tab pill on the selected tab
    //   Down     → next shelf; Customize Home is the stop after the last
    //   Left/Right → within a shelf; each shelf restores its last card
    //   Back     → the NavHost (Home is a root, so Back leaves the app)
    val marquee = preferences.layout.marqueeFamily
    val resolutionPlacement = homeResolutionPlacement(preferences.layout)
    val formFactor = currentFormFactor()
    // Encore's television Home: a band over the shelves (EncoreHome.kt).
    val theater = if (preferences.layout == ViewerLayout.Encore && formFactor == FormFactor.Television) rememberEncoreHome() else null
    val side = pageSide()
    // Encore elsewhere: the featured title over the rows (EncoreTouchHome.kt), and stills for what is in progress.
    val touch = LocalEncoreTouch.current
    val stills = theater != null || touch
    val posterWidth = posterWidth(preferences.posterSize)
    // The Binging rail follows its plans while Home is on screen and the app
    // is in the foreground; loadHome() read it on arrival. A poll replaces
    // the rail's data, never its cards' identity, so focus stays put.
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    // What was watched, added or listed since: sign-in loads Home once, and
    // every later look at it, from another page or another app, asks again.
    var looked by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            if (looked) vm.refreshHome()
            looked = true
        }
    }
    LaunchedEffect(lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                delay(BINGE_POLL_MS)
                catchingUnlessCancelled { vm.refreshBinging() }
            }
        }
    }

    Column(Modifier.fillMaxSize().then(if (touch) Modifier.encorePageSides() else Modifier.navigationBarsPadding()).semantics { testTagsAsResourceId = true }
        .testTag(if (state.hasContent) "plurx-home-ready" else "plurx-home-loading")) {
        // A tablet's featured artwork runs under the status bar.
        if (marquee && formFactor != FormFactor.Television && !(touch && formFactor == FormFactor.Expanded)) Spacer(Modifier.statusBarsPadding().height(8.dp))
        if (!meridian && !marquee) HomeTopBar(
            theme = preferences.theme,
            username = vm.username,
            formFactor = formFactor,
            side = side,
            onRefresh = vm::loadHome,
            onSearch = onSearch,
            onOpenDownloads = onOpenDownloads,
            onOpenSettings = onOpenSettings,
            onOpenLiveTv = onOpenLiveTv,
            onOpenRecordings = onOpenRecordings,
            onOpenLibraryChannels = onOpenLibraryChannels,
            features = features,
            onCustomize = { customizing = true },
        )

        if (!meridian && !marquee && HomeHeaderSection.SharedLibraries in homeHeaderSections(features)) SharedLibrariesEntry(onOpenSharedLibraries)

        when {
            // Only a cold start gets a spinner. Once anything has arrived the
            // shelves stay up and fill in — a refresh must never blank a
            // dashboard the viewer is already reading, and neither must a
            // refresh that fails.
            !state.hasContent && state.loading -> LoadingBox()
            // The band's subject is still on its way: without it, focus would
            // land on a shelf and move when it arrived.
            theater != null && !state.hubsLanded && state.hubs == tv.plurx.app.data.Hubs() && state.error == null -> LoadingBox()
            stills && !state.hasContent && state.error != null -> EncoreMessage(state.error!!, "Try again", vm::loadHome, arrives = !touch)
            !state.hasContent && state.error != null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text(state.error!!, color = Muted)
            }
            else -> {
                // Other servers' titles join Encore's row. Arriving after the page
                // was drawn, they neither take the featured place from the title
                // already under the viewer nor move the row the remote is in.
                val arrivedBare = remember { state.sharedContinue.isEmpty() }
                var sharedShown by remember { mutableStateOf(!arrivedBare) }
                val shared = if (!stills || !sharedShown && theater?.shelf == "continue") emptyList() else state.sharedContinue.values.toList()
                SideEffect { if (shared.any { it.isNotEmpty() }) sharedShown = true }
                val inProgress = mergeContinueWatching(state.hubs.continue_watching, shared)
                // Every vertical stop on this page, in the order a D-pad walks
                // them.
                val sections = remember(state.homeRows, state.libraries, state.homeRowsFailed) {
                    homeSections(state.homeRows, state.libraries, state.homeRowsFailed)
                }
                val libraryById = state.libraries.associateBy { it.id }
                val tiles = sections.filterIsInstance<HomeSection.Shortcuts>().firstOrNull()
                    ?.let {
                        shortcutTiles(
                            it.tiles, state.libraries, state.homeShared.names, features,
                            libraryItems = state.libraryItems,
                            rows = state.homeRows?.rows.orEmpty(),
                            sharedItems = state.homeShared.items,
                            hasArtwork = { item -> item.tallArt != null },
                        )
                    }.orEmpty()
                // A shared library's row is its server's first page; none while that server is away.
                fun sharedItems(key: String): List<Item> =
                    if (features.shared_libraries) state.homeShared.items[key].orEmpty() else emptyList()
                // The header's button is Standard's. Elsewhere a television ends
                // its page with one, and touch puts it at the top.
                val standard = !meridian && !marquee
                val customizeAtEnd = !standard && formFactor == FormFactor.Television
                fun openShortcut(target: ShortcutTarget) {
                    when (target) {
                        is ShortcutTarget.LocalLibrary -> onOpenCollection(target.library.name, listOf(target.library))
                        is ShortcutTarget.Shared -> state.homeShared.libraries[target.key]?.let { onOpenSharedLibrary(sharedLibraryRoute(it)) }
                        ShortcutTarget.LiveTv -> onOpenLiveTv()
                        ShortcutTarget.Recordings -> onOpenRecordings()
                        ShortcutTarget.Channels -> onOpenLibraryChannels()
                        is ShortcutTarget.Row -> onOpenRow(target.id, target.title)
                    }
                }
                val builtIns = sections.filterIsInstance<HomeSection.BuiltIn>().map { it.key }.toSet()
                var featured by remember { mutableStateOf<Long?>(null) }
                val feature = if (!stills) null else {
                    val watching = if ("continue_watching" in builtIns) inProgress else emptyList()
                    val added = if ("recently_added" in builtIns) state.hubs.recently_added else emptyList()
                    val latest = encoreFeature(watching, added)
                    val held = if (!arrivedBare || latest?.item?.shared == null) null
                    else watching.firstOrNull { it.id == featured }?.let { EncoreFeature(it, true) }
                        ?: added.firstOrNull { it.id == featured }?.let { EncoreFeature(it, false) }
                    held ?: latest
                }
                SideEffect { featured = feature?.item?.id }
                val continueShelfItems = if (stills && "continue_watching" in builtIns) inProgress.filter { it.id != feature?.item?.id }
                    else continueWatchingShelfItems(inProgress, formFactor)
                val visibleShelfKeys = buildList {
                    sections.forEach { section ->
                        when (section) {
                            is HomeSection.CustomRow -> if (section.row.items.isNotEmpty()) add("custom-${section.id}")
                            is HomeSection.LibraryRow -> if (section.libraryId in libraryById && !state.libraryItems[section.libraryId].isNullOrEmpty()) add("library-${section.libraryId}")
                            is HomeSection.SharedRow -> if (sharedItems(section.key).isNotEmpty()) add(section.key)
                            is HomeSection.Shortcuts -> if (tiles.isNotEmpty()) add(SHORTCUTS_KEY)
                            is HomeSection.BuiltIn -> when (section.key) {
                                "continue_watching" -> if (continueShelfItems.isNotEmpty()) add("continue")
                                "next_up" -> if (state.hubs.next_up.isNotEmpty()) add("next")
                                "binging" -> if (state.binging != null) add("binging")
                                "watchlist" -> if (state.watchlist.isNotEmpty()) add("watchlist")
                                "favorites" -> if (state.favorites.isNotEmpty()) add("favorites")
                                "recently_added" -> if (state.hubs.recently_added.isNotEmpty()) add("recent")
                            }
                        }
                    }
                    if (customizeAtEnd) add(CUSTOMIZE_KEY)
                }
                RemoteOrder(buildList {
                    if (!standard && !customizeAtEnd) add("home:customize")
                    if (stills) { if (feature != null) listOfNotNull(FEATURE_PLAY, FEATURE_DETAILS, FEATURE_START_OVER.takeUnless { touch }).forEach { add("home:feature:$it") } }
                    else if (meridian) addAll(listOf("meridian:feature:play", "meridian:feature:details")) else if (!marquee) addAll(homeHeaderRemoteKeys(features))
                    sections.forEach { section ->
                        when (section) {
                            is HomeSection.CustomRow -> section.row.items.forEach { add("row:custom-" + section.id + ":item:" + it.id) }
                            is HomeSection.LibraryRow -> {
                                val items = state.libraryItems[section.libraryId].orEmpty()
                                if (items.isNotEmpty()) {
                                    val key = "row:collection:" + section.libraryId
                                    add("$key:all"); items.forEach { add("$key:item:" + it.id) }
                                }
                            }
                            is HomeSection.SharedRow -> sharedItems(section.key).let { items ->
                                if (items.isNotEmpty()) {
                                    val key = "row:collection:" + section.key
                                    add("$key:all"); items.forEach { add("$key:item:" + it.id) }
                                }
                            }
                            is HomeSection.Shortcuts -> tiles.forEach { add(shortcutRemoteKey(it)) }
                            is HomeSection.BuiltIn -> when (section.key) {
                                "continue_watching" -> continueShelfItems.forEach { add(sharedContinueKey(it) ?: ("row:Continue watching:item:" + it.id)) }
                                "next_up" -> state.hubs.next_up.forEach { add("row:Next up:item:" + it.id) }
                                "binging" -> addAll(bingeRailRemoteKeys(state.binging))
                                "watchlist" -> state.watchlist.forEach { add("row:Watchlist:item:" + it.id) }
                                "favorites" -> state.favorites.forEach { add("row:Favorites:item:" + it.id) }
                                "recently_added" -> state.hubs.recently_added.forEach { add("row:Recently added:item:" + it.id) }
                            }
                        }
                    }
                    if (customizeAtEnd) add("home:customize")
                }.distinct().take(16384))
                val shelfFocus = remember(visibleShelfKeys) {
                    visibleShelfKeys.associateWith { FocusRequester() }
                }
                // Home arrived with focus nowhere: the first D-pad press was
                // spent finding a starting point rather than moving from one.
                // The first VISIBLE shelf, so this can never aim at a
                // requester whose row was not composed — the button that ends
                // the page only when there is nothing else — and once, because
                // loadHome() runs on every return from the player and a hub
                // gaining a row would otherwise yank focus back to the top.
                val fallbackFocus = remember { FocusRequester() }
                val featureFocus = remember { FocusRequester() }
                var claimedInitialFocus by rememberSaveable { mutableStateOf(false) }
                val firstShelf = visibleShelfKeys.firstOrNull { it != CUSTOMIZE_KEY }
                    ?: CUSTOMIZE_KEY.takeIf { it in visibleShelfKeys && state.hubsLanded && !state.loading }
                RequestInitialFocus(
                    if (meridian) featureFocus else shelfFocus[firstShelf] ?: fallbackFocus,
                    enabled = theater == null && !claimedInitialFocus && firstShelf != null,
                    onFocusRequested = { claimedInitialFocus = true },
                )
                fun previousShelf(key: String): FocusRequester? {
                    val index = visibleShelfKeys.indexOf(key)
                    return visibleShelfKeys.getOrNull(index - 1)?.let { shelfFocus[it] } ?: featureFocus.takeIf { meridian } ?: theater?.feature?.takeIf { feature != null }
                }
                fun nextShelf(key: String): FocusRequester? {
                    val index = visibleShelfKeys.indexOf(key)
                    return visibleShelfKeys.getOrNull(index + 1)?.let { shelfFocus[it] }
                }
                // Scrolled, not lazy — deliberately.
                //
                // Every stop above points `up`/`down` at the *next* stop's
                // `FocusRequester`, and a `FocusRequester` only works while the
                // node it is attached to is composed. In a `LazyColumn` each
                // shelf is an item, so scrolling one out of the window detached
                // its requester and the next D-pad press towards it threw
                // `IllegalStateException: FocusRequester is not initialized` —
                // strictly worse than the horizontal case, which merely
                // no-opped. Compose's own spatial focus search handles that by
                // composing beyond-bounds items mid-search, but a custom
                // `up`/`down` destination bypasses spatial search entirely, so
                // that rescue never runs.
                //
                // The alternative — drop the explicit chain and let spatial
                // search do the vertical walk — steps past any narrow stop that
                // is not under the focused card. So the chain stays and the
                // container stops being lazy.
                //
                // The cost is bounded: this list holds the hub shelves and one
                // shelf per library the reader placed as a row — and each shelf
                // is still a `LazyRow`, so
                // per-shelf composition stays bounded by screen width rather
                // than by the 24 items it was handed. If a library count ever
                // reaches the dozens this needs revisiting.
                // One card's hold on the band, and one shelf's place under it. Nothing outside Encore's band.
                @Composable fun held(shelf: String, eyebrow: String, items: List<Item>): @Composable (Item) -> Modifier =
                    { item -> theater?.card(shelf, eyebrow, item, items.indexOfFirst { it.id == item.id }.coerceAtLeast(0)) ?: Modifier }
                @Composable fun Shelf(key: String, row: @Composable () -> Unit) {
                    if (theater == null) row() else Box(theater.shelf(key)) { row() }
                }
                val shelves: @Composable () -> Unit = {
                    sections.forEach { section ->
                        key(section.key) { when (section) {
                            is HomeSection.Shortcuts -> if (tiles.isNotEmpty()) {
                                Shelf(SHORTCUTS_KEY) {
                                    ShortcutRow(
                                        tiles,
                                        cardWidth = shortcutCardWidth(formFactor, stills, posterWidth),
                                        rowFocusRequester = shelfFocus[SHORTCUTS_KEY],
                                        previousRowFocusRequester = previousShelf(SHORTCUTS_KEY),
                                        nextRowFocusRequester = nextShelf(SHORTCUTS_KEY),
                                        onOpen = ::openShortcut,
                                    )
                                }
                            }
                            is HomeSection.LibraryRow -> libraryById[section.libraryId]?.let { library ->
                                val rowKey = "library-${library.id}"
                                val items = state.libraryItems[library.id].orEmpty()
                                Shelf(rowKey) {
                                MediaRow(
                                    title = library.name,
                                    remoteKey = "collection:${library.id}",
                                    items = items,
                                    posterWidth = posterWidth,
                                    onViewAll = { onOpenCollection(library.name, listOf(library)) },
                                    cardModifier = held(rowKey, library.name, items),
                                    revealItem = theater?.reveal(rowKey),
                                    rowFocusRequester = shelfFocus[rowKey],
                                    previousRowFocusRequester = previousShelf(rowKey),
                                    nextRowFocusRequester = nextShelf(rowKey),
                                    onOpen = { onOpenItem(it.id) },
                                )
                                }
                            }
                            is HomeSection.SharedRow -> state.homeShared.libraries[section.key]?.let { library ->
                                val items = sharedItems(section.key)
                                val from = fromSource(library.sourceName)
                                val title = library.name.ifBlank { from.removePrefix("From ") }
                                Shelf(section.key) {
                                MediaRow(
                                    title = title,
                                    note = from,
                                    remoteKey = "collection:" + section.key,
                                    items = items,
                                    posterWidth = posterWidth,
                                    markShared = true,
                                    onViewAll = { onOpenSharedLibrary(sharedLibraryRoute(library)) },
                                    cardModifier = held(section.key, title, items),
                                    revealItem = theater?.reveal(section.key),
                                    rowFocusRequester = shelfFocus[section.key],
                                    previousRowFocusRequester = previousShelf(section.key),
                                    nextRowFocusRequester = nextShelf(section.key),
                                    onOpen = { onOpenItem(it.id) },
                                )
                                }
                            }
                            is HomeSection.CustomRow -> {
                                val rowKey = "custom-${section.id}"
                                Shelf(rowKey) {
                                MediaRow(
                                    title = section.row.title,
                                    remoteKey = rowKey,
                                    items = section.row.items,
                                    posterWidth = posterWidth,
                                    onViewAll = if (section.row.total > section.row.items.size) {
                                        { onOpenRow(section.id, section.row.title) }
                                    } else null,
                                    cardModifier = held(rowKey, section.row.title, section.row.items),
                                    revealItem = theater?.reveal(rowKey),
                                    rowFocusRequester = shelfFocus[rowKey],
                                    previousRowFocusRequester = previousShelf(rowKey),
                                    nextRowFocusRequester = nextShelf(rowKey),
                                    onOpen = { onOpenItem(it.id) },
                                )
                                }
                            }
                            is HomeSection.BuiltIn -> when (section.key) {
                                "continue_watching" -> {
                    Shelf("continue") {
                    MediaRow(
                        "Continue watching",
                        continueShelfItems,
                        if (touch) encoreStillWidth() else if (theater != null) EncoreStillWidth else posterWidth,
                        landscape = stills,
                        // A still carries its progress; its resolution is in the band above.
                        shown = { if (stills) it.copy(title = it.show_title ?: it.title, resolution = null) else it },
                        captions = if (stills) ({ listOf(encoreContinueCaption(it)) }) else null,
                        resolutionPlacement = resolutionPlacement,
                        cardModifier = held("continue", "Continue watching", continueShelfItems),
                        markShared = true,
                        remoteName = ::sharedContinueKey,
                        revealItem = theater?.reveal("continue"),
                        rowFocusRequester = shelfFocus["continue"],
                        previousRowFocusRequester = previousShelf("continue"),
                        nextRowFocusRequester = nextShelf("continue"),
                        onOpen = { onOpenItem(it.id) },
                    )
                    }
                                }
                                "next_up" -> {
                    Shelf("next") {
                    MediaRow(
                        "Next up",
                        state.hubs.next_up,
                        posterWidth,
                        // Encore names the show first, then which episode of it.
                        shown = { if (stills) it.copy(title = it.show_title ?: it.title) else it },
                        captions = if (stills) ({ encoreNextCaptions(it, lines = if (touch) 2 else 1) }) else null,
                        // The one line a television has for it, so a long name does not make the row taller.
                        captionLines = if (stills && !touch) 1 else 2,
                        cardModifier = held("next", "Next up", state.hubs.next_up),
                        revealItem = theater?.reveal("next"),
                        rowFocusRequester = shelfFocus["next"],
                        previousRowFocusRequester = previousShelf("next"),
                        nextRowFocusRequester = nextShelf("next"),
                        onOpen = { onOpenItem(it.id) },
                    )
                    }
                                }
                                "binging" -> state.binging?.let { binging ->
                    Shelf("binging") {
                    BingeHomeRail(
                        vm = vm,
                        home = binging,
                        posterWidth = posterWidth,
                        rowFocusRequester = shelfFocus["binging"],
                        previousRowFocusRequester = previousShelf("binging"),
                        nextRowFocusRequester = nextShelf("binging"),
                        cardModifier = held("binging", BingeCopy.text("rail.title"), binging.cards.mapNotNull { binging.shows[it.show] }),
                        onOpenItem = onOpenItem,
                    )
                    }
                                }
                                "watchlist" -> {
                    Shelf("watchlist") {
                    MediaRow(
                        "Watchlist",
                        state.watchlist,
                        posterWidth,
                        cardModifier = held("watchlist", "Watchlist", state.watchlist),
                        revealItem = theater?.reveal("watchlist"),
                        rowFocusRequester = shelfFocus["watchlist"],
                        previousRowFocusRequester = previousShelf("watchlist"),
                        nextRowFocusRequester = nextShelf("watchlist"),
                        onOpen = { onOpenItem(it.id) },
                    )
                    }
                                }
                                "favorites" -> {
                    Shelf("favorites") {
                    MediaRow(
                        "Favorites",
                        state.favorites,
                        posterWidth,
                        cardModifier = held("favorites", "Favorites", state.favorites),
                        revealItem = theater?.reveal("favorites"),
                        rowFocusRequester = shelfFocus["favorites"],
                        previousRowFocusRequester = previousShelf("favorites"),
                        nextRowFocusRequester = nextShelf("favorites"),
                        onOpen = { onOpenItem(it.id) },
                    )
                    }
                                }
                                "recently_added" -> {
                    Shelf("recent") {
                    MediaRow(
                        "Recently added",
                        state.hubs.recently_added,
                        posterWidth,
                        resolutionPlacement = resolutionPlacement,
                        cardModifier = held("recent", "Recently added", state.hubs.recently_added),
                        revealItem = theater?.reveal("recent"),
                        rowFocusRequester = shelfFocus["recent"],
                        previousRowFocusRequester = previousShelf("recent"),
                        nextRowFocusRequester = nextShelf("recent"),
                        onOpen = { onOpenItem(it.id) },
                    )
                    }
                                }
                                else -> Unit
                            }
                        } }
                    }

                    if (customizeAtEnd) Shelf(CUSTOMIZE_KEY) {
                        Box(Modifier.fillMaxWidth().padding(horizontal = side, vertical = 12.dp)) {
                            TvTextButton(
                                onClick = { customizing = true },
                                modifier = (shelfFocus[CUSTOMIZE_KEY]?.let { Modifier.focusRequester(it) } ?: Modifier)
                                    .focusProperties { previousShelf(CUSTOMIZE_KEY)?.let { up = it } }
                                    .remoteAction("home:customize", "Customize Home") { customizing = true; RemoteOutcome.Applied },
                            ) {
                                Icon(Icons.Filled.Tune, contentDescription = null, tint = Muted)
                                Spacer(Modifier.width(8.dp))
                                Text("Customize Home")
                            }
                        }
                    }

                    val empty = inProgress.isEmpty() &&
                        state.hubs.next_up.isEmpty() && state.hubs.recently_added.isEmpty() &&
                        state.libraries.isEmpty()
                    if (empty) {
                        Box(Modifier.fillMaxWidth().padding(40.dp), contentAlignment = Alignment.Center) {
                            Text("Nothing here yet — add a library on your server.", color = Muted)
                        }
                    }
                }
                if (theater != null) {
                    val opened = theater.arrivalShelf
                    EncoreHome(
                        state = theater,
                        feature = feature,
                        shelves = shelfFocus,
                        arrivalIds = when (opened) {
                            null, SHORTCUTS_KEY, CUSTOMIZE_KEY -> emptyList()
                            "continue" -> continueShelfItems
                            "next" -> state.hubs.next_up
                            "binging" -> state.binging?.let { binging -> binging.cards.mapNotNull { binging.shows[it.show] } }.orEmpty()
                            "watchlist" -> state.watchlist
                            "favorites" -> state.favorites
                            "recent" -> state.hubs.recently_added
                            else -> sections.filterIsInstance<HomeSection.LibraryRow>().firstOrNull { "library-${it.libraryId}" == opened }
                                ?.let { state.libraryItems[it.libraryId] }
                                ?: sections.filterIsInstance<HomeSection.CustomRow>().firstOrNull { "custom-${it.id}" == opened }?.row?.items
                                ?: sharedItems(opened)
                        }.map { it.id },
                        facts = vm::titleFacts,
                        onPlay = { startOver -> feature?.let { if (startOver) onStartOverFeatured(it.item.id) else onPlayFeatured(it.item.id) } },
                        onDetails = { feature?.let { onOpenItem(it.item.id) } },
                        content = shelves,
                    )
                } else if (touch) EncoreTouchHome(refreshing = state.loading, onRefresh = vm::loadHome) {
                    // Over the featured picture's corner; on its own line without one.
                    if (feature == null) CustomizeHomeLine(side) { customizing = true }
                    else Box {
                        EncoreTouchFeature(
                            feature, onPlay = { onPlayFeatured(feature.item.id) }, onDetails = { onOpenItem(feature.item.id) },
                            facts = vm::titleFacts,
                        )
                        CustomizeHomeButton(
                            Modifier.align(Alignment.TopEnd)
                                .then(if (formFactor == FormFactor.Expanded) Modifier.statusBarsPadding() else Modifier)
                                .padding(end = side + 4.dp, top = 4.dp)
                                .background(Bg.copy(alpha = 0.7f), CircleShape),
                        ) { customizing = true }
                    }
                    shelves()
                } else Column(
                    Modifier
                        .verticalScroll(rememberScrollState())
                        .padding(bottom = 32.dp + LocalShellInsets.current.bottom)
                ) {
                    if (!standard && !customizeAtEnd) CustomizeHomeLine(side) { customizing = true }
                    if (meridian || formFactor == FormFactor.Compact) {
                        ((state.hubs.continue_watching.takeIf { "continue_watching" in builtIns })?.firstOrNull() ?: (state.hubs.recently_added.takeIf { "recently_added" in builtIns })?.firstOrNull())?.let { featured ->
                            if (meridian) MeridianFeature(featured, side, featureFocus = featureFocus, onPlay = { onPlayFeatured(featured.id) }, onDetails = { onOpenItem(featured.id) })
                            else CompactContinueHero(item = featured, side = side, onOpen = { onOpenItem(featured.id) })
                        }
                    }
                    shelves()
                }
            }
        }
    }
}

@Composable
private fun CustomizeHomeButton(modifier: Modifier = Modifier, onClick: () -> Unit) {
    TvIconButton(
        onClick = onClick,
        modifier = modifier.remoteAction("home:customize", "Customize Home") { onClick(); RemoteOutcome.Applied },
    ) {
        Icon(Icons.Filled.Tune, contentDescription = "Customize Home", tint = Muted)
    }
}

/** The button on a line of its own, at the trailing edge: touch layouts without a header. */
@Composable
private fun CustomizeHomeLine(side: Dp, onClick: () -> Unit) {
    Box(Modifier.fillMaxWidth().padding(horizontal = side - 8.dp), contentAlignment = Alignment.CenterEnd) {
        CustomizeHomeButton(onClick = onClick)
    }
}

@Composable
private fun CompactContinueHero(
    item: Item,
    side: Dp,
    onOpen: () -> Unit,
) {
    val progress = compactProgress(item)
    Box(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = side, vertical = 8.dp)
            .height(238.dp)
            .clip(MaterialTheme.shapes.large)
            .clickable(onClick = onOpen),
    ) {
        NetworkImage(imageUrl(item.backdrop ?: item.poster), Modifier.fillMaxSize())
        Box(
            Modifier.fillMaxSize().background(
                Brush.verticalGradient(
                    listOf(Color.Transparent, Color(0x33000000), Color(0xF2111114)),
                ),
            ),
        )
        Column(
            Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            Text(
                "CONTINUE",
                // On the picture's black scrim in both modes, so Marquee takes its dark accent.
                color = if (Palette.isMarquee) VideoChrome.accent else Accent,
                fontSize = 10.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = 1.7.sp,
            )
            Text(
                item.show_title ?: item.title,
                color = Color.White,
                fontSize = 25.sp,
                fontWeight = FontWeight.ExtraBold,
                maxLines = 1,
            )
            if (item.show_title != null) {
                Text(
                    compactEpisodeSubtitle(item),
                    color = Color.White.copy(alpha = 0.78f),
                    style = MaterialTheme.typography.labelMedium,
                    maxLines = 1,
                )
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                compactHomeFacts(item).forEach { fact ->
                    Text(fact, color = Color.White.copy(alpha = 0.7f), style = MaterialTheme.typography.labelSmall)
                }
                itemResolutionFact(item.resolution)?.let { MediaFactChip(it, ground = Color.Black) }
            }
            if (progress > 0f) {
                Box(Modifier.fillMaxWidth().height(3.dp).background(Color.White.copy(alpha = 0.2f))) {
                    Box(Modifier.fillMaxWidth(progress).height(3.dp).background(if (Palette.isMarquee) VideoChrome.accent else Accent))
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    Modifier.background(Palette.accentFill, MaterialTheme.shapes.extraLarge)
                        .padding(horizontal = 14.dp, vertical = 9.dp),
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(Icons.Filled.PlayArrow, contentDescription = null, tint = Palette.accentBadgeInk, modifier = Modifier.size(18.dp))
                    Text("Resume", color = Palette.accentBadgeInk, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.Bold)
                }
                compactTimeRemaining(item)?.let { remaining ->
                    Text(remaining, color = Color.White.copy(alpha = 0.58f), style = MaterialTheme.typography.labelSmall)
                }
            }
        }
    }
}

internal fun continueWatchingShelfItems(items: List<Item>, formFactor: FormFactor): List<Item> =
    if (formFactor == FormFactor.Compact) items.drop(1) else items

internal fun compactRuntimeLabel(milliseconds: Long): String {
    val totalMinutes = milliseconds / 60_000
    val hours = totalMinutes / 60
    val minutes = totalMinutes % 60
    return if (hours > 0) "${hours}h ${minutes}m" else "${minutes}m"
}

private fun compactHomeFacts(item: Item): List<String> = buildList {
    item.year?.let { add(it.toString()) }
    item.runtime_ms?.takeIf { it > 0 }?.let { add(compactRuntimeLabel(it)) }
}

private fun compactEpisodeSubtitle(item: Item): String = buildList {
    if (item.season_number != null && item.episode_number != null) {
        add("S${item.season_number} E${item.episode_number}")
    }
    add(item.title)
}.joinToString("  ")

private fun compactProgress(item: Item): Float {
    val watch = item.watch ?: return 0f
    val position = watch.position_ms
    val duration = watch.duration_ms ?: item.runtime_ms ?: return 0f
    if (duration <= 0) return 0f
    return (position.toFloat() / duration).coerceIn(0f, 1f)
}

private fun compactTimeRemaining(item: Item): String? {
    val watch = item.watch ?: return null
    val position = watch.position_ms
    val duration = watch.duration_ms ?: item.runtime_ms ?: return null
    if (duration <= position) return null
    return "${maxOf(1, (duration - position) / 60_000)}m left"
}

@Composable
@OptIn(ExperimentalLayoutApi::class)
internal fun HomeTopBar(
    theme: ThemeId,
    username: String?,
    formFactor: FormFactor,
    side: Dp,
    onRefresh: () -> Unit,
    onSearch: () -> Unit,
    onOpenDownloads: () -> Unit = {},
    onOpenSettings: () -> Unit,
    safeInsets: WindowInsets = safeDisplayInsets(),
    onOpenLiveTv: () -> Unit = {},
    onOpenRecordings: () -> Unit = {},
    onOpenLibraryChannels: () -> Unit = {},
    features: Features = Features(),
    onCustomize: () -> Unit = {},
) {
    val brand: @Composable () -> Unit = {
        Text(
            when (theme) {
                ThemeId.Classic -> "cinema"
                ThemeId.Terminal -> ":~\$ cinema ▊"
                ThemeId.Noirr -> "noirr ▬"
                ThemeId.Meridian -> "Cinema"
                ThemeId.Marquee -> "cinema"
            },
            color = Accent,
            fontSize = if (formFactor == FormFactor.Television) 32.sp else 26.sp,
            fontWeight = FontWeight.Bold,
        )
    }
    val user: @Composable () -> Unit = {
        username?.let {
            Text(it, color = Muted, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(end = 4.dp))
        }
    }
    val actions: @Composable () -> Unit = {
        TvIconButton(onClick = onRefresh) {
            Icon(Icons.Filled.Refresh, contentDescription = "Refresh", tint = Muted)
        }
        TvIconButton(onClick = onSearch, modifier = Modifier.remoteAction("home:search", "Search") { onSearch(); RemoteOutcome.Applied }) {
            Icon(Icons.Filled.Search, contentDescription = "Search", tint = Muted)
        }
        // Each optional section's button exists only while the server has
        // that section switched on. Hiding the Live TV button also drops its
        // remote action; [homeHeaderRemoteKeys] drops it from the order.
        val sections = homeHeaderSections(features)
        if (HomeHeaderSection.LiveTv in sections) {
            TvIconButton(onClick = onOpenLiveTv, modifier = Modifier.remoteAction("home:live", "Live TV") { onOpenLiveTv(); RemoteOutcome.Applied }) {
                Icon(Icons.Filled.LiveTv, contentDescription = "Live TV", tint = Muted)
            }
        }
        if (HomeHeaderSection.Recordings in sections) {
            TvIconButton(onClick = onOpenRecordings) {
                Icon(Icons.Filled.RadioButtonChecked, contentDescription = "Recordings", tint = Muted)
            }
        }
        if (HomeHeaderSection.LibraryChannels in sections) {
            TvIconButton(onClick = onOpenLibraryChannels) {
                Icon(Icons.Filled.VideoLibrary, contentDescription = "Library channels", tint = Muted)
            }
        }
        CustomizeHomeButton(onClick = onCustomize)
        if (formFactor != FormFactor.Television) {
            TvIconButton(onClick = onOpenDownloads) {
                Icon(Icons.Filled.Download, contentDescription = "Downloads", tint = Muted)
            }
        }
        TvIconButton(onClick = onOpenSettings) {
            Icon(Icons.Filled.Settings, contentDescription = "Settings", tint = Muted)
        }
    }
    val chrome = Modifier.fillMaxWidth().windowInsetsPadding(safeInsets)
        .padding(start = side, end = side - 8.dp, top = 14.dp, bottom = 4.dp)
    if (formFactor == FormFactor.Compact) {
        // Keep every action reachable at its full touch size on narrow phones;
        // added actions wrap instead of overflowing the available width.
        Column(chrome) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                brand(); Box(Modifier.weight(1f)); user()
            }
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) { actions() }
        }
    } else {
        Row(chrome, verticalAlignment = Alignment.CenterVertically) {
            brand(); Box(Modifier.weight(1f)); user(); actions()
        }
    }
}

/**
 * Where Home's own rows put a poster's resolution. Encore has one place for it
 * on every screen, the artwork's corner (ENCORE-DESIGN-CONTRACT.md §3).
 */
internal fun homeResolutionPlacement(layout: ViewerLayout): PosterResolutionPlacement =
    if (layout == ViewerLayout.Encore) PosterResolutionPlacement.ArtworkOverlay else PosterResolutionPlacement.BelowArtwork

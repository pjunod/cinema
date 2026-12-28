package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Search
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.text.style.TextOverflow
import tv.plurx.app.ui.components.safeDisplayInsets
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items as rowItems
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.TextButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.launch
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.ui.components.MediaRow
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.DialogWindowProvider
import tv.plurx.app.ui.components.RequestInitialFocus
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.foundation.lazy.LazyListLayoutInfo
import androidx.compose.foundation.lazy.grid.LazyGridLayoutInfo
import androidx.compose.ui.unit.dp
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.mapLatest
import kotlinx.coroutines.withContext
import tv.plurx.app.data.Item
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.ui.components.ChoicePicker
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.SafeTopRow
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.remote.*

/**
 * Whether a television moves focus from the toolbar to a poster now: once,
 * when there is a poster, and only while the viewer is still on the control
 * where arrival put them (Back, or Find a title on a tab's first page).
 */
internal fun libraryArrivalFocusOnPoster(television: Boolean, arrivalDone: Boolean, backFocused: Boolean, hasTitles: Boolean): Boolean =
    television && !arrivalDone && backFocused && hasTitles

private fun LazyListLayoutInfo.roomBelow(): Float {
    val last = visibleItemsInfo.lastOrNull()?.takeIf { it.index == totalItemsCount - 1 } ?: return Float.POSITIVE_INFINITY
    return (last.offset + last.size + afterContentPadding - viewportEndOffset).toFloat()
}

private fun LazyGridLayoutInfo.roomBelow(): Float {
    val last = visibleItemsInfo.lastOrNull()?.takeIf { it.index == totalItemsCount - 1 } ?: return Float.POSITIVE_INFINITY
    return (last.offset.y + last.size.height + afterContentPadding - viewportEndOffset).toFloat()
}

internal enum class WatchFilter(val label: String) {
    Everything("Everything"), Unwatched("Unwatched"), InProgress("In progress"), Watched("Watched")
}


@Composable
fun LibraryScreen(
    vm: AppViewModel,
    libraryIds: List<Long>,
    title: String,
    onOpenItem: (Long) -> Unit,
    onBack: () -> Unit,
) {
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val home by vm.home.collectAsStateWithLifecycle()
    val kind = home.libraries.firstOrNull { it.id in libraryIds }?.kind
    val presence = preferences.libraryPresence
    val pagerFactory = remember(vm, libraryIds, presence) { { order: String -> vm.libraryPager(libraryIds, order, presence) } }
    LibraryScreen(
        libraryIds, title, preferences, kind, pagerFactory, onOpenItem, onBack, vm::setLibraryPresentation,
        presence = presence, onPresenceChange = vm::setLibraryPresence,
    )
}

/** The production grid with its account-bound dependencies supplied by the
 * public view-model route. Local loaders can exercise this same focus/paging
 * composition without constructing a view model that reads saved accounts. */
@OptIn(kotlinx.coroutines.FlowPreview::class, kotlinx.coroutines.ExperimentalCoroutinesApi::class)
@Composable
internal fun LibraryScreen(
    libraryIds: List<Long>,
    title: String,
    preferences: ViewerPreferences,
    kind: String?,
    pagerFactory: (String) -> LibraryPager,
    onOpenItem: (Long) -> Unit,
    onBack: () -> Unit,
    onPresentationChange: (LibraryPresentation) -> Unit = {},
    presence: tv.plurx.app.data.LibraryPresence = tv.plurx.app.data.LibraryPresence.Disk,
    onPresenceChange: ((tv.plurx.app.data.LibraryPresence) -> Unit)? = null,
) {
    val formFactor = currentFormFactor()
    val side = pageSide()
    // Retained across configuration changes and process death: a rotation, or
    // coming back from a two-hour film, should not silently reset the grid the
    // viewer set up.
    var sort by rememberSaveable(libraryIds) { mutableStateOf(if (kind == "home") "recorded" else "title") }
    var filter by rememberSaveable(libraryIds) { mutableStateOf(WatchFilter.Everything) }
    val pager = remember(pagerFactory, libraryIds, sort) { pagerFactory(sort) }
    val load by pager.state.collectAsStateWithLifecycle()
    val gridState = rememberLazyGridState()
    val rowsState = rememberLazyListState()
    val scope = rememberCoroutineScope()
    var presentation by rememberSaveable { mutableStateOf(preferences.libraryPresentation) }
    var query by rememberSaveable(libraryIds) { mutableStateOf("") }
    var expandedGroup by rememberSaveable(libraryIds, sort, filter, query) { mutableStateOf<String?>(null) }
    var jumpGroup by rememberSaveable(libraryIds, sort) { mutableStateOf("") }
    var groups by remember(pager) { mutableStateOf<List<LibraryGroup>>(emptyList()) }
    val rows = presentation == LibraryPresentation.Rows
    val landscape = kind == "home"
    LaunchedEffect(preferences.libraryPresentation) { presentation = preferences.libraryPresentation }
    var shown by remember(pager) { mutableStateOf<List<Item>>(emptyList()) }
    // The loaded titles [shown] was chosen from: it follows them a moment later.
    var shownFrom by remember(pager) { mutableStateOf<List<Item>>(emptyList(), androidx.compose.runtime.referentialEqualityPolicy()) }
    // In Rows a card's place is its place in the groups, read top to bottom.
    val shownIds = remember(shown, groups, rows) { if (rows) groups.flatMap { group -> group.items.map { it.id } } else shown.map { it.id } }
    val shownAt = remember(shownIds) { shownIds.withIndex().associate { (index, id) -> id to index } }
    // Whether [shown] is an answer yet, and not the empty list it starts as.
    var filtered by remember(pager) { mutableStateOf(false) }
    RemoteOrder((listOfNotNull("library:back".takeUnless { LocalTabRoot.current }, "choice:Sort", "choice:Show", "choice:View") + if (rows) groups.flatMap { group -> listOf("row:library-group:" + group.key + ":all") + group.items.map { "row:library-group:" + group.key + ":item:" + it.id } } else shown.map { "item:" + it.id }).distinct().take(16384)) { key ->
        if (!rows) {
            val index = shown.indexOfFirst { "item:" + it.id == key }
            if (index >= 0) scope.launch { gridState.scrollToItem(index) }
        }
    }
    // Back to the card that was left, when another library's titles have
    // replaced these in memory meanwhile.
    val itemFocus = rememberItemFocus(libraryIds)
    LaunchedEffect(pager) { pager.ensure(maxOf(40, itemFocus.index + 1)) }
    LaunchedEffect(pager, gridState, rows) {
        if (rows) return@LaunchedEffect
        snapshotFlow {
            val layout = gridState.layoutInfo
            libraryPrefetchExclusive(layout.visibleItemsInfo.maxOfOrNull { it.index } ?: -1, layout.maxSpan)
        }.distinctUntilChanged().collectLatest { pager.ensure(it) }
    }
    LaunchedEffect(pager, filter, query, rows) {
        pager.setDriveToCompletion(rows || filter != WatchFilter.Everything || query.isNotBlank())
    }
    DisposableEffect(pager) { onDispose { pager.setDriveToCompletion(false) } }
    LaunchedEffect(pager, filter, query) {
        // The wait is for typing. A page that opens, or comes back, has nothing to wait for.
        combine(pager.state, snapshotFlow { filter to query }.debounce { if (filtered) 150L else 0L }) { state, selected -> state.decided to selected }
            .mapLatest { (snapshot, selected) ->
                withContext(Dispatchers.Default) {
                    val titles = snapshot.filter { matchesFilter(it, selected.first) && it.title.contains(selected.second, ignoreCase = true) }
                    Triple(snapshot, titles, libraryGroups(titles, sort))
                }
            }.collectLatest { (snapshot, titles, grouped) -> shown = titles; groups = grouped; shownFrom = snapshot; filtered = true }
    }
    val touch = LocalEncoreTouch.current
    val encore = touch || LocalEncoreTv.current
    val posterWidth = posterWidth(preferences.posterSize)
    val rowWidth = if (landscape) posterWidth * 1.6f else posterWidth
    val retry: () -> Unit = { scope.launch { pager.ensure(if (rows || filter != WatchFilter.Everything || query.isNotBlank()) Int.MAX_VALUE else shown.size + 40) } }

    // This screen arrived with focus nowhere, so a television's first D-pad
    // press was spent finding a stop instead of moving between them. The stop
    // is the toolbar's first control, which is always composed: Back, or Find
    // a title on a tab's first page, which draws no Back.
    val tabRoot = LocalTabRoot.current
    val stopFocus = remember { FocusRequester() }
    // Its request settles after its 80 ms reinforce; asking for the poster
    // before then let that reinforce pull focus back to the toolbar.
    var stopSettled by remember { mutableStateOf(false) }
    // It is only where focus waits while titles load. Coming back to titles
    // that are still here, a television goes straight to the one it left.
    val television = formFactor == FormFactor.Television
    val direct = television && itemFocus.returning && load.decided.isNotEmpty() && !(filtered && shown.isEmpty())
    RequestInitialFocus(stopFocus, enabled = !direct && !itemFocus.settled, onFocusRequested = { stopSettled = true })
    // Once there is a poster, a television starts on it (UI design reference
    // §3, focus rule 1: "the first item of the first row"), or on the one it
    // left, unless the viewer has already moved off the stop.
    var stopFocused by remember { mutableStateOf(false) }
    // Leaving the stop ends the arrival: coming back to it later is the viewer's choice.
    val arrivalStop = Modifier.focusRequester(stopFocus).onFocusChanged {
        if (stopFocused && stopSettled && !it.isFocused) itemFocus.settled = true
        stopFocused = it.isFocused
    }
    itemFocus.Arrive(
        ids = shownIds,
        enabled = libraryArrivalFocusOnPoster(television, itemFocus.settled, direct || (stopFocused && stopSettled), if (rows) groups.isNotEmpty() else shown.isNotEmpty()),
        complete = load.complete,
    ) { index ->
        if (rows) {
            val row = groups.indexOfFirst { group -> group.items.any { it.id == shownIds[index] } }
            if (row >= 0 && rowsState.layoutInfo.visibleItemsInfo.none { it.index == row }) rowsState.scrollToItem(row)
        } else if (gridState.layoutInfo.visibleItemsInfo.none { it.index == index }) gridState.scrollToItem(index)
    }
    var searching by rememberSaveable(libraryIds) { mutableStateOf(query.isNotBlank()) }
    val searchFocus = remember { FocusRequester() }
    RequestInitialFocus(searchFocus, enabled = searching, reinforce = false)
    val compact = formFactor == FormFactor.Compact
    // Only a phone gives the toolbar's height back to the posters: a remote
    // has to reach the toolbar with Up from anywhere in the list. One instance
    // for the screen: it knows whether focus is inside, which a View switch
    // made from the toolbar does not change.
    val scrollsAway = toolbarScrollsAway()
    val rowsNow by rememberUpdatedState(rows)
    val collapse = remember {
        LibraryToolbarCollapse { if (rowsNow) rowsState.layoutInfo.roomBelow() else gridState.layoutInfo.roomBelow() }
    }
    // Other titles start under a whole toolbar: a short result could not scroll it back.
    LaunchedEffect(rows, filter) { collapse.show() }

    val count = if (load.error == null && load.decided.isNotEmpty()) libraryCount(shown.size, load.total, kind, whole = filter == WatchFilter.Everything && query.isBlank(), complete = load.complete) else null
    val choices: @Composable () -> Unit = {
        ChoicePicker(
            label = "Sort",
            value = sort,
            options = listOf("title", "added", "recorded", "year", "resolution"),
            optionLabel = {
                when (it) {
                    "title" -> "Title (A–Z)"
                    "added" -> "Recently added"
                    "recorded" -> "Date recorded"
                    "year" -> "Year"
                    else -> "Resolution"
                }
            },
            onSelect = { sort = it },
            compact = true,
            chipLabel = { when (it) { "title" -> "Title"; "added" -> "Recently added"; "recorded" -> "Date recorded"; "year" -> "Year"; else -> "Resolution" } },
        )
        ChoicePicker(
            label = "Show",
            value = filter,
            options = WatchFilter.entries,
            optionLabel = { it.label },
            onSelect = { filter = it },
            compact = true,
            chipLabel = { if (it == WatchFilter.Everything) "All" else it.label },
        )
        val view: @Composable () -> Unit = {
            ChoicePicker("View", presentation, LibraryPresentation.entries, { it.label }, {
                presentation = it; onPresentationChange(it)
            }, compact = true)
        }
        // A phone's row shows three of these; Files is the one least often changed.
        if (touch) view()
        if (onPresenceChange != null) {
            ChoicePicker(
                label = "Files",
                value = presence,
                options = tv.plurx.app.data.LibraryPresence.entries,
                optionLabel = { it.label },
                onSelect = onPresenceChange,
                compact = true,
                chipLabel = { if (it == tv.plurx.app.data.LibraryPresence.Everything) "All" else it.label },
            )
        }
        if (!touch) view()
    }

    // One toolbar — Back, title and count, search, then the choices as chips
    // in a row that scrolls sideways — above the titles, not among them. It
    // used to be a fixed stack of a title row, three full-width pickers, a
    // search field and a second picker row: most of a television screen before the first
    // poster (UI design reference §4 Library). It is one instance whatever
    // the titles below are doing, so the focused chip or search field
    // survives a sort, a search with no matches and the first page arriving.
    val chipRow: @Composable (Modifier) -> Unit = { modifier ->
        Row(
            modifier.horizontalScroll(rememberScrollState()),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) { choices() }
    }

    Column(
        Modifier
            .fillMaxSize()
            .then(if (touch) Modifier.encorePageSides() else Modifier)
            .windowInsetsPadding(safeDisplayInsets().only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))
            .then(if (touch) Modifier else Modifier.navigationBarsPadding())
            .then(if (scrollsAway) Modifier.nestedScroll(collapse) else Modifier),
    ) {
        CollapsingLibraryToolbar(collapse, hold = !scrollsAway || searching || shown.isEmpty() || load.error != null) {
        Column(Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (touch) EncoreTouchLibraryHeader(
                title = title,
                count = count,
                onBack = onBack.takeUnless { tabRoot },
                query = query.takeIf { searching },
                onQuery = { query = it },
                onSearch = { searching = true },
                onClearSearch = { query = ""; searching = false },
                field = Modifier.focusRequester(searchFocus),
                choices = chipRow.takeUnless { compact },
            ) else if (LocalEncoreTv.current) EncoreLibraryToolbar(
                title = title,
                count = count,
                onBack = onBack.takeUnless { tabRoot },
                query = query.takeIf { searching },
                onQuery = { query = it },
                onSearch = { searching = true },
                onClearSearch = { query = ""; searching = false; itemFocus.settled = true },
                arrival = arrivalStop,
                field = Modifier.focusRequester(searchFocus),
                choices = choices,
            ) else Row(
                Modifier.fillMaxWidth().padding(start = if (tabRoot) side else side - 12.dp, end = side),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (!tabRoot) TvIconButton(
                    onClick = onBack,
                    modifier = Modifier.remoteAction("library:back", "Back") { onBack(); RemoteOutcome.Applied }.then(arrivalStop),
                ) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                }
                if (searching) {
                    // The system keyboard and dictation do the typing (UI design
                    // reference §3, TV focus rule 8: no custom TV keyboards).
                    OutlinedTextField(
                        value = query, onValueChange = { query = it }, placeholder = { Text("Find a title") },
                        singleLine = true, modifier = Modifier.weight(1f).focusRequester(searchFocus),
                    )
                    TvIconButton(onClick = { query = ""; searching = false }) {
                        Icon(Icons.Filled.Close, contentDescription = "Close search")
                    }
                } else {
                    // Beside the chips the title takes what it needs up to a
                    // cap, and the chips scroll in the rest of the width.
                    Column(if (compact) Modifier.weight(1f) else Modifier.widthIn(max = 280.dp)) {
                        Text(title, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        if (load.error == null) {
                            Text("${load.loadedCount} of ${load.total} loaded · ${shown.size} match", color = Muted, style = MaterialTheme.typography.labelMedium, maxLines = 1)
                        }
                    }
                    TvIconButton(onClick = { searching = true }, modifier = if (tabRoot) arrivalStop else Modifier) {
                        Icon(Icons.Filled.Search, contentDescription = "Find a title")
                    }
                    if (!compact) chipRow(Modifier.weight(1f))
                }
            }
            // A phone has no width for the chips beside the title: they get
            // their own row.
            if (compact) chipRow(Modifier.fillMaxWidth().padding(horizontal = side))
            if (rows && groups.isNotEmpty()) {
                LazyRow(
                    modifier = Modifier.fillMaxWidth().testTag("library-group-index"),
                    contentPadding = PaddingValues(horizontal = side), horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    rowItems(groups, key = { it.key }) { group ->
                        val jump = { jumpGroup = group.key; scope.launch { rowsState.animateScrollToItem(groups.indexOfFirst { it.key == group.key }) }; Unit }
                        val chosen = Modifier.semantics { selected = jumpGroup == group.key }
                        if (encore) EncoreJump(group.label, jump, chosen)
                        else TextButton(onClick = jump, modifier = chosen) { Text(group.label) }
                    }
                }
            }
            // Encore says it once, in the page, when there is nothing else to show.
            LibraryLoadError(load.error.takeUnless { encore && load.decided.isEmpty() }, Modifier.padding(horizontal = side), retry)
        }
        }
        // What the last row has to clear: Encore's page runs behind the bar and the system's own.
        val foot = if (touch) 16.dp + encoreCovered() else 32.dp + LocalShellInsets.current.bottom
        when {
            load.loadedCount == 0 && !load.complete && load.error == null -> LoadingBox()
            load.error != null && load.decided.isEmpty() -> if (encore) EncoreMessage(load.error.orEmpty(), "Try again", retry, arrives = !touch) else {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(load.error.orEmpty(), color = MaterialTheme.colorScheme.error)
                }
            }
            shown.isEmpty() -> {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(if (!load.complete) "Still loading — ${load.loadedCount} of ${load.total} titles checked" else if (filter == WatchFilter.Everything) "This library is empty." else "No titles match this filter.", color = Muted)
                }
            }
            rows -> LazyColumn(state = rowsState, contentPadding = PaddingValues(bottom = foot)) {
                rowItems(groups, key = { it.key }) { group ->
                    MediaRow(
                        title = "${group.label} · ${group.items.size}${if (load.complete) "" else " loaded"}",
                        remoteKey = "library-group:" + group.key,
                        items = group.items, posterWidth = rowWidth, landscape = landscape,
                        cardModifier = { itemFocus.card(it.id, shownAt[it.id] ?: 0) },
                        revealItem = itemFocus.pending?.takeIf { id -> group.items.any { it.id == id } },
                        onViewAll = { expandedGroup = group.key }, onOpen = { onOpenItem(it.id) },
                    )
                }
            }
            else -> Box(Modifier.fillMaxSize()) {
                // In title order the letters run down the end of an Encore grid, off the television.
                val letters = touch && sort == "title"
                LazyVerticalGrid(
                    state = gridState,
                    columns = if (touch) encoreColumns(preferences.posterSize) else GridCells.Adaptive(minSize = posterWidth),
                    contentPadding = PaddingValues(start = side, end = if (letters) maxOf(side, EncoreScrubberWidth) else side, top = if (LocalEncoreTv.current) 14.dp else 8.dp, bottom = foot),
                    horizontalArrangement = Arrangement.spacedBy(if (touch) encoreGap() else 16.dp),
                    verticalArrangement = Arrangement.spacedBy(if (touch) 16.dp else 22.dp),
                ) {
                    itemsIndexed(shown, key = { _, item -> item.id }) { index, item ->
                        PosterCard(item, modifier = itemFocus.card(item.id, index), width = posterWidth) { onOpenItem(item.id) }
                    }
                }
                if (letters) {
                    var wanted by remember(pager) { mutableStateOf<String?>(null) }
                    // Titles arrive as they are scrolled to, so a letter further on is loaded up to first.
                    LaunchedEffect(wanted, shownFrom, load) {
                        val letter = wanted ?: return@LaunchedEffect
                        val index = libraryJump(shown, letter)
                        if (index < 0 && shownFrom !== load.decided) return@LaunchedEffect
                        if (index < 0 && !load.complete && load.error == null) { pager.ensure(load.decided.size + 200); return@LaunchedEffect }
                        gridState.scrollToItem(if (index >= 0) index else shown.lastIndex)
                        wanted = null
                    }
                    val here by remember(pager) { derivedStateOf { shown.getOrNull(gridState.firstVisibleItemIndex)?.let(::libraryLetter) ?: "#" } }
                    var chosen by remember(pager) { mutableStateOf<String?>(null) }
                    LaunchedEffect(gridState) {
                        snapshotFlow { gridState.isScrollInProgress }.collect { if (it && wanted == null) chosen = null }
                    }
                    EncoreScrubber(
                        // A letter that was asked for stays marked until the grid is moved by hand:
                        // the last ones share a screen, and none of them can come to its top.
                        chosen ?: here, { chosen = it; wanted = it },
                        Modifier.align(Alignment.TopEnd).padding(top = 8.dp, bottom = 8.dp + encoreCovered()).fillMaxHeight(),
                    )
                }
            }
        }
    }
    // A full-screen group sheet leaves the keyed rows composed underneath it,
    // so closing View all returns to the same horizontal and vertical position.
    val expanded = groups.firstOrNull { it.key == expandedGroup }
    if (expanded != null) {
        val navigation = LocalRemoteNavigation.current
        val remoteScope = LocalRemoteScope.current
        val token = remember(remoteScope, expanded.key) { java.util.UUID.randomUUID().toString() }
        val prefix = "library-expanded:$token:item"
        val currentItems by rememberUpdatedState(expanded.items)
        val semanticItems = currentItems.distinctBy { it.id }.take(16382)
        val semanticIds = semanticItems.map { it.id }.toSet()
        val keys = listOf("library-expanded:$token:close") + (if (load.error != null) listOf("library-expanded:$token:retry") else emptyList()) + semanticItems.map { "$prefix:${it.id}" }
        val expandedGrid = rememberLazyGridState()
        val currentOpen by rememberUpdatedState(onOpenItem)
        val currentRetry by rememberUpdatedState(retry)
        var owned by remember(token) { mutableStateOf(false) }
        fun closeExpanded() { navigation?.closeMenu(token); expandedGroup = null }
        DisposableEffect(navigation, remoteScope, token) {
            owned = navigation?.enterMenu(token, keys, RemotePresentationKind.LibraryGroup, realize = { key ->
                val index = currentItems.indexOfFirst { "$prefix:${it.id}" == key }
                if (index >= 0) scope.launch { if (navigation.menuOwned(token)) expandedGrid.scrollToItem(index) }
            }) { expandedGroup = null } == true
            onDispose { navigation?.closeMenu(token) }
        }
        SideEffect { if (owned) navigation?.updateMenu(token, keys) }
        Dialog(onDismissRequest = { closeExpanded() }, properties = DialogProperties(usePlatformDefaultWidth = false)) {
            if (!owned) RemoteRestricted()
            val view = LocalView.current
            val windowView = (view.parent as? DialogWindowProvider)?.window?.decorView ?: view
            DisposableEffect(navigation, windowView, token, owned) {
                if (owned) navigation?.ownedWindow(token, windowView)
                onDispose { navigation?.ownedWindow(token, null) }
            }
            val first = remember(token) { FocusRequester() }
            RequestInitialFocus(first, enabled = owned, reinforce = false)
            Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background).navigationBarsPadding()) {
                SafeTopRow(Modifier.fillMaxWidth().padding(horizontal = side, vertical = 8.dp)) {
                    TextButton(onClick = { closeExpanded() }, modifier = Modifier.remoteAction("library-expanded:$token:close", "All rows", enabled = owned) {
                        if (navigation?.menuOwned(token) != true) RemoteOutcome.StaleContext else { closeExpanded(); RemoteOutcome.Applied }
                    }.focusRequester(first)) { Text("All rows") }
                    Text("${expanded.label} · ${expanded.items.size}${if (load.complete) "" else " loaded"}", style = MaterialTheme.typography.titleLarge)
                }
                if (load.error != null) Row(Modifier.fillMaxWidth().padding(horizontal = side)) {
                    Text("Incomplete library: ${load.error}", modifier = Modifier.weight(1f), color = MaterialTheme.colorScheme.error)
                    TextButton(onClick = { currentRetry() }, modifier = Modifier.remoteAction("library-expanded:$token:retry", "Retry", enabled = owned) {
                        if (navigation?.menuOwned(token) != true) RemoteOutcome.StaleContext else { currentRetry(); RemoteOutcome.Applied }
                    }) { Text("Retry") }
                }
                CompositionLocalProvider(LocalRemoteItemPrefix provides prefix) {
                    LazyVerticalGrid(
                        columns = if (touch && !landscape) encoreColumns(preferences.posterSize) else GridCells.Adaptive(rowWidth), state = expandedGrid,
                        contentPadding = PaddingValues(side),
                        horizontalArrangement = Arrangement.spacedBy(if (touch) encoreGap() else 16.dp), verticalArrangement = Arrangement.spacedBy(if (touch) 16.dp else 22.dp),
                    ) {
                        items(currentItems, key = { it.id }) { item -> PosterCard(item, width = rowWidth, landscape = landscape,
                            remoteEnabled = owned && item.id in semanticIds,
                            remoteActivate = {
                                if (navigation?.menuOwned(token) != true || item.id !in semanticIds) RemoteOutcome.StaleContext
                                else { itemFocus.keep(item.id, shownAt[item.id] ?: 0); closeExpanded(); currentOpen(item.id); RemoteOutcome.Applied }
                            }) { itemFocus.keep(item.id, shownAt[item.id] ?: 0); closeExpanded(); currentOpen(item.id) }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LibraryLoadError(error: String?, modifier: Modifier, retry: () -> Unit) {
    if (error != null) {
        Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text("Incomplete library: $error", color = MaterialTheme.colorScheme.error, modifier = Modifier.weight(1f))
            if (LocalEncoreTv.current || LocalEncoreTouch.current) EncoreChip("Try again", retry) else TextButton(onClick = retry) { Text("Retry") }
        }
    }
}

/**
 * Which bucket this card belongs in.
 *
 * A show, season, or folder has no watch row of its own — the state lives on
 * its episodes, which are not in this response — so filtering a TV library on
 * `item.watch` alone put every show in "Unwatched" and left "Watched" and "In
 * progress" empty. `list_items` now attaches the same `rollup` the detail
 * endpoint returns for containers (remediation §8.1), and a container
 * classifies by it, exactly as `orderedSeasonCandidates` already reasons
 * elsewhere:
 *
 * ```
 * watched == leaves (leaves > 0)  → watched
 * 0 < watched < leaves            → in progress
 * otherwise                       → unwatched
 * ```
 *
 * A container from an older server sends no rollup and keeps the leaf
 * behaviour, which is the pre-§8.1 answer rather than a new wrong one.
 */
internal fun matchesFilter(item: Item, filter: WatchFilter): Boolean {
    val rollup = item.rollup?.takeIf { it.leaves > 0 }
    val watched = if (rollup != null) rollup.watched >= rollup.leaves else item.watch?.watched == true
    val inProgress = if (rollup != null) {
        rollup.watched in 1 until rollup.leaves
    } else {
        item.watch?.let { it.position_ms > 3_000 && !it.watched } == true
    }
    return when (filter) {
        WatchFilter.Everything -> true
        WatchFilter.Unwatched -> !watched && !inProgress
        WatchFilter.InProgress -> inProgress
        WatchFilter.Watched -> watched
    }
}

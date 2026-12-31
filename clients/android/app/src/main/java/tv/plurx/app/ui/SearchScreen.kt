package tv.plurx.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed as chipsIndexed
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.flowOf
import tv.plurx.app.data.Item
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.SafeTopRow
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.remote.*
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import kotlinx.coroutines.launch
import java.util.UUID

/** The server answers with at most this many. */
private const val SEARCH_LIMIT = 200

internal fun searchCount(found: Int): String = when {
    found >= SEARCH_LIMIT -> "First $found results"
    found == 1 -> "1 result"
    else -> "$found results"
}

/** [searchCount] over both, with what the shared libraries added, or which server could not be asked. */
internal fun searchLine(local: Int, shared: Int, failed: List<String>): String {
    val count = if (local >= SEARCH_LIMIT) "First ${local + shared} results" else searchCount(local + shared)
    return when {
        failed.isNotEmpty() -> "$count · ${serverList(failed)} could not be searched"
        shared > 0 -> "$count · $shared from shared libraries"
        else -> count
    }
}

/** Under "Nothing found", when other servers were asked too. */
internal fun searchedLine(searched: List<String>, failed: List<String>): String {
    val answered = searched - failed.toSet()
    val where = "Searched " + serverList(listOf("your libraries") + answered) + "."
    return if (failed.isEmpty()) where else "$where ${serverList(failed)} could not be searched."
}

/** Encore's answer when nothing anywhere matches: no button, so focus stays in the field. */
@Composable
private fun NothingFound(query: String, shared: SharedSearch, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically), horizontalAlignment = Alignment.CenterHorizontally) {
        Text("Nothing found for \u201c$query\u201d", color = OnBg, style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
        Text(searchedLine(shared.searched, shared.failed), color = Muted, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center)
    }
}

/** What a result is, for a grid that mixes kinds: "Movie · 2022". An episode needs its show to mean anything. */
internal fun searchCaption(item: Item): String =
    if (item.kind == "episode") listOfNotNull(encoreEpisodeNumber(item), item.show_title).joinToString(" · ")
    else listOfNotNull(item.kind.replace('_', ' ').replaceFirstChar(Char::uppercase), item.year?.toString()).joinToString(" · ")

@Composable
fun SearchScreen(
    vm: AppViewModel,
    onOpenItem: (Long) -> Unit,
    onBack: () -> Unit,
) {
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val formFactor = currentFormFactor()
    val side = pageSide()
    val posterWidth = posterWidth(preferences.posterSize)
    // Retained across rotation and process death: retyping a query on a TV
    // remote because the app was backgrounded is the whole reason this exists.
    var query by rememberSaveable { mutableStateOf("") }
    var results by rememberEntryPresentation("search:results") { mutableStateOf<List<Item>>(emptyList()) }
    var loading by rememberEntryPresentation("search:loading") { mutableStateOf(false) }
    var error by rememberEntryPresentation("search:error") { mutableStateOf<String?>(null) }
    // The query [results] answers. Coming back to an answered search shows it
    // as it was left, and the card that was opened keeps its place.
    var answered by rememberEntryPresentation("search:answered") { mutableStateOf<String?>(null) }
    val itemFocus = rememberItemFocus()
    // Encore searches the shared libraries too, beside this server's answer and
    // never ahead of it. Their titles go after this server's.
    val everywhere = LocalEncoreTv.current || LocalEncoreTouch.current
    var others by rememberEntryPresentation("search:shared") { mutableStateOf(SharedSearch("")) }
    val current = others.takeIf { everywhere && it.query == query && answered == query }
    val merged = if (current == null || current.items.isEmpty()) results else results + current.items
    val waiting = everywhere && answered == query && current?.done != true
    val failed = current?.failed.orEmpty()
    val tabRoot = LocalTabRoot.current
    val remoteNavigation = LocalRemoteNavigation.current
    val remoteScope = LocalRemoteScope.current
    val textNonce = remember(remoteScope) { UUID.randomUUID().toString() }
    val remoteGrid = rememberLazyGridState()
    val coroutineScope = rememberCoroutineScope()
    DisposableEffect(remoteNavigation, remoteScope, textNonce) {
        remoteNavigation?.search(remoteScope, textNonce) { query = it }
        onDispose { remoteNavigation?.clearSearch(remoteScope, textNonce) }
    }
    // Encore on touch offers what was searched for before.
    val touch = LocalEncoreTouch.current
    val context = LocalContext.current
    val store = remember(context) { SettingsStore(context) }
    val profile = tv.plurx.app.data.searchProfile(vm.serverInstanceId, vm.currentUserId)
    fun keep(words: String?) { if (profile != null) vm.viewModelScope.launch { store.rememberSearch(profile, words) } }
    val searched by remember(store, profile) { profile?.let(store::recentSearches) ?: flowOf(emptyList()) }.collectAsStateWithLifecycle(emptyList())
    val recent = if (touch) searched.filterNot { it.equals(query.trim(), ignoreCase = true) } else emptyList()
    val ahead = if (recent.isEmpty()) 0 else 1
    RemoteOrder((listOfNotNull("search:back".takeUnless { tabRoot }, "search:field", "search:clear") + recent.indices.map { "search:recent:$it" } + merged.map { "item:" + it.id }).take(16384)) { key ->
        val index = merged.indexOfFirst { "item:" + it.id == key }
        if (index >= 0) coroutineScope.launch { remoteGrid.scrollToItem(if (touch) index + ahead + 1 else index) }
    }

    // Counts retries of a search that failed.
    var attempt by remember { mutableStateOf(0) }
    LaunchedEffect(query, attempt) {
        if (query.isBlank()) {
            results = emptyList()
            loading = false
            error = null
            answered = null
            itemFocus.forget()
            return@LaunchedEffect
        }
        if (query == answered) {
            // What was watched since shows on the cards; a refusal leaves them as they were.
            try { results = vm.search(query) } catch (cancelled: CancellationException) { throw cancelled } catch (_: Exception) { }
            return@LaunchedEffect
        }
        // A restored query with no results in memory is the same search, not a new one.
        if (answered != null) itemFocus.forget()
        delay(300)
        loading = true
        error = null
        answered = null
        try {
            results = vm.search(query)
            answered = query
        } catch (cancelled: CancellationException) {
            // The next keystroke superseding this query, not a failed search.
            // Reporting it flashed "StandaloneCoroutine was cancelled" under
            // the field for the length of the debounce on every fast typist.
            throw cancelled
        } catch (e: Exception) {
            error = e.message ?: "Search failed"
        } finally {
            loading = false
        }
    }

    LaunchedEffect(query, attempt, everywhere) {
        if (!everywhere) return@LaunchedEffect
        if (query.isBlank()) { others = SharedSearch(""); return@LaunchedEffect }
        if (others.query == query && others.done) {
            // Asked again for what was watched since: cards keep their places.
            var latest = others
            vm.searchShared(query) { latest = it }
            val now = latest.items.associateBy { it.id }
            val kept = others.items.mapNotNull { now[it.id] }
            others = latest.copy(items = kept + latest.items.filter { item -> kept.none { it.id == item.id } })
            return@LaunchedEffect
        }
        delay(300)
        vm.searchShared(query) { others = it }
    }

    // Search arrives with nothing focused, so the first D-pad press on a
    // television was spent finding something rather than doing something. Only
    // on a television: on a phone the field opens the soft keyboard on focus,
    // and taking over the screen on arrival is not this change's business.
    val searchFieldFocus = remember { FocusRequester() }
    val television = formFactor == FormFactor.Television
    // Clear goes away with the query. On a television focus moves first, or the
    // system hands it to whatever is nearest. A phone's field would open the keyboard.
    val clear = {
        if (television) runCatching { searchFieldFocus.requestFocus() }
        query = ""
    }
    val direct = remember { television && itemFocus.returning && answered == query && merged.isNotEmpty() }
    RequestInitialFocus(searchFieldFocus, enabled = television && !direct)
    itemFocus.Arrive(merged.map { it.id }, enabled = direct) { index ->
        if (remoteGrid.layoutInfo.visibleItemsInfo.none { it.index == index }) remoteGrid.scrollToItem(index)
    }

    val encoreTv = LocalEncoreTv.current
    if (touch) {
        val low = LocalConfiguration.current.screenHeightDp < 500
        @Composable fun Field(modifier: Modifier) = EncoreField(
            query, { remoteNavigation?.physicalInput(); query = it }, "Movies, shows, episodes, tags",
            modifier.remoteAction("search:field", "Search") { RemoteOutcome.Unsupported }.focusRequester(searchFieldFocus), height = 52.dp,
        ) {
            if (query.isNotEmpty()) EncorePlainIcon(Icons.Filled.Close, "Clear", clear, Modifier.remoteAction("search:clear", "Clear search") { clear(); RemoteOutcome.Applied })
        }
        @Composable fun Recent() = Column {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Recent searches", color = Muted, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                Box(
                    Modifier.clickable(role = Role.Button, onClickLabel = "Forget recent searches") { keep(null) }.heightIn(min = 48.dp).padding(horizontal = 8.dp),
                    contentAlignment = Alignment.Center,
                ) { Text("Forget", color = Muted, fontSize = 14.sp, fontWeight = FontWeight.SemiBold) }
            }
            LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                chipsIndexed(recent) { index, words -> EncoreChip(words, { query = words }, Modifier.remoteAction("search:recent:$index", words) { query = words; RemoteOutcome.Applied }) }
            }
        }
        Column(Modifier.fillMaxSize().encorePageSides().statusBarsPadding().imePadding()) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(start = if (tabRoot) side else side - 12.dp, end = side),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (!tabRoot) EncorePlainIcon(Icons.AutoMirrored.Filled.ArrowBack, "Back", onBack, Modifier.remoteAction("search:back", "Back") { onBack(); RemoteOutcome.Applied })
                EncorePageTitle("Search")
                if (low) Field(Modifier.weight(1f).padding(start = 12.dp))
            }
            if (!low) Field(Modifier.widthIn(max = 640.dp).fillMaxWidth().padding(horizontal = side))
            // An answer that is on its way, or none, leaves the searches before it in reach.
            if (recent.isNotEmpty() && merged.isEmpty() && !loading) Box(Modifier.padding(horizontal = side)) { Recent() }
            when {
                loading -> LoadingBox()
                // The viewer may still be typing, so this does not take focus.
                error != null -> EncoreMessage(error.orEmpty(), "Try again", { attempt++ }, arrives = false)
                // Nothing here, but the other servers have not all answered.
                merged.isEmpty() && waiting -> LoadingBox()
                merged.isEmpty() && current?.searched?.isNotEmpty() == true -> NothingFound(query, current, Modifier.padding(horizontal = side).padding(bottom = encoreCovered()))
                merged.isEmpty() -> Box(Modifier.fillMaxSize().padding(horizontal = side).padding(bottom = encoreCovered()), contentAlignment = Alignment.Center) {
                    // Between a keystroke and its answer there is nothing to say yet.
                    if (query.isBlank()) { if (recent.isEmpty()) Text("Search your library", color = Muted) } else if (answered == query) Text("No results for “$query”", color = Muted)
                }
                else -> LazyVerticalGrid(
                    state = remoteGrid,
                    columns = encoreColumns(preferences.posterSize),
                    contentPadding = PaddingValues(start = side, end = side, top = 4.dp, bottom = 16.dp + encoreCovered()),
                    horizontalArrangement = Arrangement.spacedBy(encoreGap()),
                    verticalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    if (recent.isNotEmpty()) item("recent", span = { GridItemSpan(maxLineSpan) }) { Recent() }
                    item("count", span = { GridItemSpan(maxLineSpan) }) {
                        Row(Modifier.fillMaxWidth().padding(top = if (recent.isEmpty()) 8.dp else 0.dp), verticalAlignment = Alignment.CenterVertically) {
                            EncoreHeading("Results", Modifier.weight(1f))
                            Text(searchLine(results.size, merged.size - results.size, failed), color = Muted, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                    }
                    itemsIndexed(merged, key = { _, item -> item.id }) { index, item ->
                        PosterCard(item, modifier = itemFocus.card(item.id, index), width = posterWidth, captions = listOf(searchCaption(item)), markShared = true) {
                            keep(query.trim())
                            onOpenItem(item.id)
                        }
                    }
                }
            }
        }
        return
    }
    Column(Modifier.fillMaxSize().navigationBarsPadding().imePadding()) {
        if (encoreTv) Row(
            Modifier.fillMaxWidth().padding(start = side, end = side, top = 4.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            if (!tabRoot) EncoreChip(null, onBack, Modifier.remoteAction("search:back", "Back") { onBack(); RemoteOutcome.Applied }, icon = Icons.AutoMirrored.Filled.ArrowBack, description = "Back")
            EncoreField(
                query, { remoteNavigation?.physicalInput(); query = it }, "Search movies, shows, episodes, tags…",
                Modifier.width(450.dp).remoteAction("search:field", "Search") { RemoteOutcome.Unsupported }.focusRequester(searchFieldFocus),
            )
            if (query.isNotEmpty()) EncoreChip("Clear", clear, Modifier.remoteAction("search:clear", "Clear search") { clear(); RemoteOutcome.Applied }, icon = Icons.Filled.Close)
            if (answered != null && merged.isNotEmpty()) Text(searchLine(results.size, merged.size - results.size, failed), color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1)
        } else SafeTopRow(
            Modifier.fillMaxWidth().padding(start = if (tabRoot) side else side - 12.dp, end = side, top = 8.dp),
        ) {
            if (!tabRoot) TvIconButton(onClick = onBack, modifier = Modifier.remoteAction("search:back", "Back") { onBack(); RemoteOutcome.Applied }) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
            }
            // The TV field, not a bare OutlinedTextField: on a television a
            // focused text field that opens the keyboard on focus swallows the
            // D-pad, so Select enters editing and Back leaves it. AuthScreens
            // has done this since sign-in; Search was the one field that did
            // not.
            AuthTextField(
                value = query,
                onValueChange = { remoteNavigation?.physicalInput(); query = it },
                label = "Search",
                modifier = Modifier.weight(1f).remoteAction("search:field", "Search") { RemoteOutcome.Unsupported }.focusRequester(searchFieldFocus),
                placeholder = "Search movies, shows, episodes, tags…",
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                leadingIcon = { Icon(Icons.Filled.Search, contentDescription = null) },
            )
            // Clear sits beside the field rather than inside it: the field
            // takes Select to begin editing, so a button nested under that
            // preview handler needs two presses to answer one.
            if (query.isNotEmpty()) {
                TvIconButton(onClick = clear, modifier = Modifier.remoteAction("search:clear", "Clear search") { clear(); RemoteOutcome.Applied }) {
                    Icon(Icons.Filled.Close, contentDescription = "Clear")
                }
            }
        }

        when {
            loading -> LoadingBox()
            // The viewer may still be typing, so this does not take focus; Down reaches it.
            error != null && encoreTv -> EncoreMessage(error.orEmpty(), "Try again", { runCatching { searchFieldFocus.requestFocus() }; attempt++ }, arrives = false)
            error != null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text(error.orEmpty(), color = MaterialTheme.colorScheme.error)
            }
            query.isBlank() -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text("Search your library", color = Muted)
            }
            merged.isEmpty() && waiting -> LoadingBox()
            merged.isEmpty() && current?.searched?.isNotEmpty() == true -> NothingFound(query, current)
            merged.isEmpty() -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text("No results for “$query”", color = Muted)
            }
            else -> LazyVerticalGrid(
                state = remoteGrid,
                columns = GridCells.Adaptive(posterWidth),
                contentPadding = PaddingValues(start = side, end = side, top = if (encoreTv) 16.dp else 20.dp, bottom = 32.dp + LocalShellInsets.current.bottom),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalArrangement = Arrangement.spacedBy(22.dp),
            ) {
                itemsIndexed(merged, key = { _, item -> item.id }) { index, item ->
                    PosterCard(
                        item, markShared = everywhere, modifier = itemFocus.card(item.id, index), width = posterWidth,
                        // Among films and shows, an episode needs its show to mean anything.
                        captions = if (encoreTv && item.kind == "episode") listOfNotNull(encoreEpisodeNumber(item), item.show_title).joinToString(" · ").takeIf { it.isNotEmpty() }?.let(::listOf) else null,
                    ) { onOpenItem(item.id) }
                }
            }
        }
    }
}

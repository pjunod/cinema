package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.Link
import androidx.compose.material.icons.filled.MenuBook
import androidx.compose.material.icons.filled.Movie
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.WifiOff
import androidx.compose.material.icons.filled.MusicNote
import androidx.compose.material.icons.filled.Tv
import androidx.compose.material.icons.filled.VideoLibrary
import androidx.compose.material.icons.filled.Videocam
import androidx.compose.material.icons.outlined.Group
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import tv.plurx.app.data.Item
import tv.plurx.app.data.SharedPlexAccountLink
import tv.plurx.app.data.Library
import tv.plurx.app.remote.RemoteOrder
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.MediaRow
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.posterArt
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.SurfaceHi
import java.text.NumberFormat
import java.util.Locale

/** How many of the latest items the home load asks for per library. */
internal const val LIBRARY_PREVIEW_LIMIT = 24

private const val WEEK_SECONDS = 7L * 24 * 60 * 60

private fun counted(count: Int, noun: String, plural: String, locale: Locale): String =
    NumberFormat.getIntegerInstance(locale).format(count) + " " + if (count == 1) noun else plural

internal fun libraryCountLine(kind: String, total: Int, locale: Locale = Locale.getDefault()): String = when (kind) {
    "movie", "movies" -> counted(total, "movie", "movies", locale)
    "show", "shows" -> counted(total, "show", "shows", locale)
    else -> counted(total, "title", "titles", locale)
}

/** Sums only the totals that have arrived, and says nothing about titles until one has. */
internal fun librariesHeaderLine(
    libraries: List<Library>,
    totals: Map<Long, Int>,
    locale: Locale = Locale.getDefault(),
    shared: List<SharedShelf> = emptyList(),
): String {
    val count = counted(libraries.size + shared.size, "library", "libraries", locale)
    val known = libraries.mapNotNull { totals[it.id] } + shared.mapNotNull { it.total.takeUnless { _ -> it.closed } }
    return if (known.isEmpty()) count else count + " · " + counted(known.sum(), "title", "titles", locale)
}

/**
 * Counted from the loaded preview. When the whole preview is from this week and
 * the library holds more than that, the real number is unknown, so none is said.
 */
internal fun newThisWeekLine(items: List<Item>, total: Int?, nowSeconds: Long): String? {
    val fresh = items.count { item -> item.added_at?.let { it >= nowSeconds - WEEK_SECONDS } == true }
    return when {
        fresh == 0 -> null
        fresh >= LIBRARY_PREVIEW_LIMIT && (total == null || total > fresh) -> "New this week"
        else -> "$fresh new this week"
    }
}

/** The ids in a last-opened source such as "3" or "3,7". */
internal fun lastOpenedIds(source: String?): Set<Long> =
    source?.split(',')?.mapNotNull { it.toLongOrNull() }?.toSet().orEmpty()

/** The first last-opened library still listed, else the first library. */
internal fun defaultLibraryIndex(libraries: List<Library>, lastOpened: Set<Long>): Int =
    libraries.indexOfFirst { it.id in lastOpened }.coerceAtLeast(0)

internal fun libraryIcon(kind: String): ImageVector = when (kind) {
    "movie", "movies" -> Icons.Filled.Movie
    "show", "shows" -> Icons.Filled.Tv
    "music" -> Icons.Filled.MusicNote
    "book", "books", "audiobooks" -> Icons.Filled.MenuBook
    "home" -> Icons.Filled.Videocam
    else -> Icons.Filled.VideoLibrary
}

private data class LibraryCardModel(
    /** This server's library, or null for another server's, which is [shared]. */
    val library: Library?,
    val shared: SharedShelf?,
    val items: List<Item>,
    val count: String?,
    val fresh: String?,
    val lastOpened: Boolean,
) {
    val key: String = shared?.key ?: library!!.id.toString()
    val remoteName: String = shared?.row?.let { "shared-library:" + it.identity } ?: "libraries:$key"
    val name: String = shared?.name ?: library!!.name
    val kind: String = shared?.kind ?: library!!.kind
    /** Another server's card with nothing to open: it is away, or waits for an account link. */
    val closed: Boolean = shared?.closed == true
    val linkRequired: Boolean = shared?.linkRequired == true
    val from: String? = shared?.let { "From ${it.serverName}" }
    val problem: String? = shared?.takeIf { it.closed }?.let { if (it.linkRequired) "Link a Plex account" else "Can't reach ${it.serverName}" }
    val problemDetail: String? = shared?.takeIf { it.closed }?.let {
        if (it.linkRequired) SharedPlexAccountLink.MESSAGE
        else "Its libraries come back when ${it.serverName} is online again. Your place in every title is kept here."
    }
    val phrase: String = listOfNotNull(name, problem ?: count, from.takeIf { !closed }, fresh?.replaceFirstChar { it.lowercase() }, "last opened".takeIf { lastOpened }).joinToString(", ")
}

@Composable
internal fun MeridianLibraries(
    libraries: List<Library>,
    notice: String?,
    onLibrary: (Library) -> Unit,
    items: Map<Long, List<Item>> = emptyMap(),
    totals: Map<Long, Int> = emptyMap(),
    loading: Boolean = false,
    lastOpened: Set<Long> = emptySet(),
    onOpenItem: (Long) -> Unit = {},
    error: String? = null,
    /** Encore: other servers' libraries, after this server's own. */
    shared: List<SharedShelf> = emptyList(),
    onShared: (SharedShelf) -> Unit = {},
    onRetryShared: () -> Unit = {},
) {
    val now = System.currentTimeMillis() / 1000
    val cards = libraries.map { library ->
        val latest = items[library.id].orEmpty()
        val total = totals[library.id]
        LibraryCardModel(
            library, null, latest,
            count = total?.let { libraryCountLine(library.kind, it) },
            fresh = newThisWeekLine(latest, total, now),
            lastOpened = library.id in lastOpened,
        )
    } + shared.map { shelf ->
        LibraryCardModel(null, shelf, shelf.items, shelf.total?.let { libraryCountLine(shelf.kind, it) }, fresh = null, lastOpened = false)
    }
    // Try again asks one server: the first of its offline cards answers to the server's name.
    val retries = cards.filter { it.closed }.groupBy { it.shared!!.sourceId }.values
        .associate { it.first().key to "shared-source:" + it.first().shared!!.sourceId }
    val open: (LibraryCardModel) -> Unit = { card ->
        val shelf = card.shared
        when {
            shelf == null -> onLibrary(card.library!!)
            shelf.closed -> onRetryShared()
            else -> onShared(shelf)
        }
    }
    val header: @Composable (Modifier) -> Unit = { modifier ->
        Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            if (LocalEncoreTouch.current) EncorePageTitle("Libraries") else Text("Libraries", style = MaterialTheme.typography.headlineMedium)
            if (cards.isNotEmpty()) Text(librariesHeaderLine(libraries, totals, shared = shared), color = Muted, style = MaterialTheme.typography.bodyMedium)
            notice?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
        }
    }
    val formFactor = currentFormFactor()
    val television = formFactor == FormFactor.Television
    val touch = LocalEncoreTouch.current
    // The shell pads for its own chrome; the status bar and cutouts are the screen's.
    val screen = Modifier.fillMaxSize().then(
        if (television) Modifier
        else if (touch) Modifier.encorePageSides().windowInsetsPadding(safeDisplayInsets().only(WindowInsetsSides.Top))
        else Modifier.windowInsetsPadding(safeDisplayInsets().only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal)).navigationBarsPadding(),
    )
    val side = if (television) rowSide() else pageSide()
    when {
        cards.isEmpty() -> Column(screen.padding(horizontal = side, vertical = 16.dp)) {
            header(Modifier)
            if (loading) LibrarySkeletons(formFactor) else LibrariesEmpty(error)
        }
        television -> TvLibraries(cards, header, open, onRetryShared, onOpenItem, lastOpened)
        else -> {
            RemoteOrder(cards.map { retries[it.key] ?: it.remoteName })
            LazyVerticalGrid(
                columns = if (formFactor == FormFactor.Compact) GridCells.Fixed(1) else GridCells.Adaptive(360.dp),
                state = rememberLazyGridState(),
                modifier = screen,
                contentPadding = PaddingValues(start = side, end = side, top = 16.dp, bottom = if (touch) 16.dp + encoreCovered() else 24.dp + LocalShellInsets.current.bottom),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                item(span = { GridItemSpan(maxLineSpan) }) { header(Modifier) }
                items(cards, key = { it.key }) { card -> if (card.closed) ClosedLibraryCard(card, retries[card.key] ?: card.remoteName, onRetryShared) else LibraryCard(card, open) }
            }
        }
    }
}

/** The one focusable, clickable surface of a library; [content] is read as [LibraryCardModel.phrase]. */
@Composable
private fun LibraryCardSurface(card: LibraryCardModel, onOpen: (LibraryCardModel) -> Unit, modifier: Modifier, content: @Composable () -> Unit) {
    val shape = MaterialTheme.shapes.large
    Box(
        modifier
            .remoteAction(card.remoteName, card.name) { onOpen(card); RemoteOutcome.Applied }
            .tvFocusRing(shape)
            .clip(shape)
            .background(MaterialTheme.colorScheme.surface)
            .border(1.dp, Outline, shape)
            .clickable { onOpen(card) }
            .semantics { contentDescription = card.phrase },
    ) {
        Box(Modifier.clearAndSetSemantics {}) { content() }
    }
}

@Composable
private fun KindTile(kind: String, size: androidx.compose.ui.unit.Dp) {
    Box(Modifier.size(size).background(SurfaceHi, MaterialTheme.shapes.small), contentAlignment = Alignment.Center) {
        Icon(libraryIcon(kind), contentDescription = null, tint = Muted)
    }
}

@Composable
private fun LastOpenedMark(modifier: Modifier = Modifier) {
    Text("Last opened", color = if (LocalEncoreTouch.current) Muted else Accent, style = MaterialTheme.typography.labelMedium, modifier = modifier)
}

/** Artwork, or a neutral block where there is none yet. */
@Composable
private fun Artwork(item: Item?, landscape: Boolean, modifier: Modifier) {
    ItemArtwork(if (landscape) item?.wideArt else item?.posterArt, modifier.background(SurfaceHi))
}

/** "312 movies · From Juniper", the share mark before "From"; "Can't reach Juniper" for a server that is away, "Link a Plex account" for one that waits for that. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CountLine(card: LibraryCardModel, style: androidx.compose.ui.text.TextStyle, stacked: Boolean = false) {
    val problem = card.problem
    val from = card.from
    when {
        problem != null -> Text(problem, color = Muted, style = style)
        from != null -> FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            // A television's card is too narrow for one line, and a line's end is no place for a dot.
            card.count?.let { Text(if (stacked) it else "$it ·", color = Muted, style = style, modifier = if (stacked) Modifier.fillMaxWidth() else Modifier) }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Icon(Icons.Outlined.Group, contentDescription = null, tint = Muted, modifier = Modifier.size(14.dp))
                Text(from, color = Muted, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

/** A phone or tablet's card for a server with nothing to open: Try again where the artwork was. */
@Composable
private fun ClosedLibraryCard(card: LibraryCardModel, remoteName: String, onRetry: () -> Unit) {
    val shape = MaterialTheme.shapes.large
    Column(
        Modifier.fillMaxWidth().clip(shape).background(MaterialTheme.colorScheme.surface).border(1.dp, Outline, shape).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            KindTile(card.kind, 40.dp)
            Column(Modifier.weight(1f)) {
                Text(card.name, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                CountLine(card, MaterialTheme.typography.bodyMedium)
            }
        }
        if (card.linkRequired) Text(card.problemDetail!!, color = Muted, style = MaterialTheme.typography.bodyMedium)
        EncoreButton("Try again", onRetry, Modifier.fillMaxWidth().remoteAction(remoteName, "Try again") { onRetry(); RemoteOutcome.Applied }, icon = Icons.Filled.Refresh)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun LibraryCard(card: LibraryCardModel, onOpen: (LibraryCardModel) -> Unit) {
    val landscape = card.kind == "home"
    LibraryCardSurface(card, onOpen, Modifier.fillMaxWidth().heightIn(min = 48.dp)) {
        Column(Modifier.fillMaxWidth().padding(vertical = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(
                Modifier.padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                KindTile(card.kind, 40.dp)
                Column(Modifier.weight(1f)) {
                    // Wraps the mark under the name rather than squeezing the name.
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(card.name, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.alignByBaseline())
                        if (card.lastOpened) LastOpenedMark(Modifier.alignByBaseline())
                    }
                    val line = listOfNotNull(card.count, card.fresh).joinToString(" · ")
                    if (card.shared != null) CountLine(card, MaterialTheme.typography.bodyMedium)
                    else if (line.isNotEmpty()) Text(line, color = Muted, style = MaterialTheme.typography.bodyMedium)
                }
                Icon(Icons.Filled.ChevronRight, contentDescription = null, tint = Muted)
            }
            // Decoration that runs off the trailing edge to say there is more.
            Box(Modifier.padding(start = 16.dp).fillMaxWidth().clipToBounds()) {
                Row(
                    Modifier.wrapContentWidth(Alignment.Start, unbounded = true),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    repeat(if (card.items.isEmpty()) 6 else minOf(card.items.size, 6)) { index ->
                        Artwork(card.items.getOrNull(index), landscape, Modifier.size(if (landscape) 160.dp else 60.dp, 90.dp).clip(if (LocalEncoreTouch.current) encoreCorner(8.dp) else RoundedCornerShape(8.dp)))
                    }
                }
            }
        }
    }
}

/*
 * Android TV Libraries — focus map (design reference §3, rules 1–8):
 *
 *   Libraries · N libraries · M titles
 *   [ library ] [ library ] [ library ] …
 *   Latest in <focused library>
 *   [poster] [poster] [poster] …
 *
 * - Default focus: the last-opened library's card, else the first card. After
 *   a return to this screen, the card that was focused last.
 * - Left/Right walk the cards; the row scrolls the focused one into view.
 * - Down from a card enters the Latest row (first poster, or the one focus
 *   left from).
 * - Up from a poster returns to the card the row belongs to, never a diagonal
 *   neighbour. The row has no View all: its card opens the library.
 * - Another server's libraries are cards after this one's own (Encore). When
 *   its server is away, Down from the card reaches Try again in the shelf's
 *   place.
 * - Up from a card reaches the shell's tab pill.
 * - Select opens; focus alone only changes which library the Latest row shows.
 * - Back is never consumed here: it goes to the NavHost.
 */
@Composable
private fun TvLibraries(
    cards: List<LibraryCardModel>,
    header: @Composable (Modifier) -> Unit,
    onOpen: (LibraryCardModel) -> Unit,
    onRetry: () -> Unit,
    onOpenItem: (Long) -> Unit,
    lastOpened: Set<Long>,
) {
    val side = rowSide()
    val start = defaultLibraryIndex(cards.mapNotNull { it.library }, lastOpened)
    var focusedId by rememberSaveable { mutableStateOf<String?>(null) }
    val shownIndex = cards.indexOfFirst { it.key == focusedId }.takeIf { it >= 0 } ?: start
    val shown = cards[shownIndex]
    val ids = cards.map { it.key }
    val cardFocus = remember(ids) { ids.associateWith { FocusRequester() } }
    val latestFocus = remember { FocusRequester() }
    val rowState = rememberLazyListState(initialFirstVisibleItemIndex = shownIndex)
    val vertical = rememberScrollState()
    val scope = rememberCoroutineScope()
    // Whether focus was last in the shelf, so a return from a title goes back there.
    var inShelf by rememberSaveable { mutableStateOf(false) }
    // The library whose shelf is attached: Down must not aim at one still being composed.
    var shelfOf by remember { mutableStateOf<String?>(null) }
    var arrived by remember { mutableStateOf(false) }
    val returning = focusedId != null
    RequestInitialFocus(
        if (inShelf && shelfOf == shown.key) latestFocus else cardFocus.getValue(shown.key),
        enabled = !arrived && (!inShelf || shown.items.isEmpty() && !shown.closed || shelfOf == shown.key),
        // The second request is for the first arrival; on a return it would undo a press.
        reinforce = !returning,
        onFocusRequested = { arrived = true },
    )
    val retryName = shown.shared?.takeIf { it.closed }?.let { "shared-source:" + it.sourceId }
    RemoteOrder(
        cards.map { it.remoteName } + listOfNotNull(retryName) +
            shown.items.map { "row:libraries-latest:item:${it.id}" },
    ) { key ->
        val index = cards.indexOfFirst { it.remoteName == key }
        if (index >= 0) scope.launch { rowState.scrollToItem(index) }
    }

    Column(Modifier.fillMaxSize().verticalScroll(vertical).padding(bottom = 24.dp)) {
        header(Modifier.padding(horizontal = side))
        LazyRow(
            state = rowState,
            // Room for the focused card's growth and ring, and no more: the shelf below has to fit too.
            contentPadding = PaddingValues(horizontal = side, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            itemsIndexed(cards, key = { _, card -> card.key }) { _, card ->
                val id = card.key
                LibraryCardSurface(
                    card, onOpen,
                    Modifier
                        .width(240.dp)
                        .focusRequester(cardFocus.getValue(id))
                        .focusProperties { if (shelfOf == id) down = latestFocus }
                        .onFocusChanged {
                            if (it.hasFocus) {
                                focusedId = id
                                inShelf = false
                                // Coming back up from the posters brings the header back too.
                                scope.launch { vertical.animateScrollTo(0) }
                            }
                        },
                ) { TvCardContent(card) }
            }
        }
        // Another server gives its first titles, not its newest.
        val title = if (shown.shared == null) "Latest in ${shown.name}" else "In ${shown.name}"
        if (shown.closed) {
            androidx.compose.runtime.key(shown.key) {
                androidx.compose.runtime.DisposableEffect(Unit) {
                    shelfOf = shown.key
                    onDispose { shelfOf = null }
                }
                Row(
                    Modifier.padding(horizontal = side, vertical = 12.dp).fillMaxWidth()
                        .background(MaterialTheme.colorScheme.surface, MaterialTheme.shapes.large).border(1.dp, Outline, MaterialTheme.shapes.large).padding(20.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(20.dp),
                ) {
                    Box(Modifier.size(44.dp).background(SurfaceHi, androidx.compose.foundation.shape.CircleShape), contentAlignment = Alignment.Center) {
                        Icon(if (shown.linkRequired) Icons.Filled.Link else Icons.Filled.WifiOff, contentDescription = null, tint = Muted)
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text(shown.problem!!, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        Text(shown.problemDetail!!, color = Muted, style = MaterialTheme.typography.bodyMedium)
                    }
                    // Its card holds focus while the answer is on its way: this button may not be here when it lands.
                    val retry = { runCatching { cardFocus.getValue(shown.key).requestFocus() }; inShelf = false; onRetry() }
                    EncoreButton(
                        "Try again", retry,
                        Modifier
                            .focusRequester(latestFocus)
                            .focusProperties { up = cardFocus.getValue(shown.key) }
                            .onFocusChanged { if (it.hasFocus) inShelf = true }
                            .remoteAction(retryName!!, "Try again") { retry(); RemoteOutcome.Applied },
                        icon = Icons.Filled.Refresh,
                        primary = true,
                    )
                }
            }
        } else if (shown.items.isEmpty()) {
            Column(Modifier.padding(horizontal = side, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(title, style = MaterialTheme.typography.titleMedium)
                Text("Nothing loaded for ${shown.name} yet.", color = Muted, style = MaterialTheme.typography.bodyMedium)
            }
        } else {
            val landscape = shown.kind == "home"
            // A new library starts its shelf at the beginning.
            androidx.compose.runtime.key(shown.key) {
                androidx.compose.runtime.DisposableEffect(Unit) {
                    shelfOf = shown.key
                    onDispose { shelfOf = null }
                }
                Box(Modifier.onFocusChanged { if (it.hasFocus) inShelf = true }) { MediaRow(
                    title = title,
                    items = shown.items,
                    // Eight and a cut-off ninth, with the captions clear of the bottom safe area.
                    posterWidth = if (landscape) 140.dp else 88.dp,
                    landscape = landscape,
                    rowFocusRequester = latestFocus,
                    previousRowFocusRequester = cardFocus.getValue(shown.key),
                    remoteKey = "libraries-latest",
                    onOpen = { onOpenItem(it.id) },
                ) }
            }
        }
    }
}

@Composable
private fun TvCardContent(card: LibraryCardModel) {
    val landscape = card.kind == "home"
    Row(Modifier.fillMaxWidth().heightIn(min = 135.dp).padding(12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            KindTile(card.kind, 32.dp)
            Text(card.name, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (card.shared != null) CountLine(card, MaterialTheme.typography.labelMedium, stacked = true)
            else card.count?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium) }
            card.fresh?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium) }
            if (card.lastOpened) LastOpenedMark()
        }
        // Three overlapping posters, the newest in front.
        Box(Modifier.align(Alignment.CenterVertically).size(88.dp, 84.dp)) {
            (2 downTo 0).forEach { index ->
                Artwork(
                    card.items.getOrNull(index), landscape,
                    Modifier
                        .offset(x = (index * 18).dp, y = (index * 6).dp)
                        .size(48.dp, 72.dp)
                        .clip(MaterialTheme.shapes.small)
                        .border(1.dp, Outline, MaterialTheme.shapes.small),
                )
            }
        }
    }
}

@Composable
private fun LibrarySkeletons(formFactor: FormFactor) {
    val block = @Composable { modifier: Modifier -> Box(modifier.background(SurfaceHi, MaterialTheme.shapes.large)) }
    if (formFactor == FormFactor.Television) {
        Row(Modifier.padding(vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            repeat(3) { block(Modifier.size(240.dp, 135.dp)) }
        }
    } else {
        Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            repeat(3) { block(Modifier.fillMaxWidth().height(170.dp)) }
        }
    }
}

@Composable
private fun LibrariesEmpty(error: String?) {
    Column(
        Modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // A load that failed says so: it is not an account without libraries.
        Text(if (error == null) "No libraries available for this account." else "Libraries could not be loaded.", style = MaterialTheme.typography.titleMedium, textAlign = TextAlign.Center)
        Text(
            error ?: "Ask the server's owner to share a library with you, or add one in the web app.",
            color = Muted, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center,
        )
    }
}

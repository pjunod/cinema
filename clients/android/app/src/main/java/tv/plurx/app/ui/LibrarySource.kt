package tv.plurx.app.ui

import android.net.Uri
import android.os.Bundle
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import tv.plurx.app.data.Item
import tv.plurx.app.data.RefusalException
import tv.plurx.app.data.Session
import tv.plurx.app.data.SharedBrowseAccumulator
import tv.plurx.app.data.SharedItems
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedLibraryIdentity
import tv.plurx.app.data.SharedLibraryPage
import tv.plurx.app.data.SharedLibraryRow
import tv.plurx.app.data.SharedPlaybackReference
import tv.plurx.app.data.SharedShow
import tv.plurx.app.data.SharedSort
import tv.plurx.app.data.asItem
import tv.plurx.app.data.asItemDetail
import tv.plurx.app.data.capabilities
import tv.plurx.app.data.sharedServerName

/** One list of a library's titles, read a page at a time and held while its page is on the stack. */
internal interface LibraryList {
    val state: StateFlow<LibraryGridState>
    /** Reads on until there are [visibleThrough] titles, or no more. */
    suspend fun ensure(visibleThrough: Int)
    /** [ensure], for a page that opens and for Try again: a list that stops at a failure goes on from it. */
    suspend fun retry(visibleThrough: Int) = ensure(visibleThrough)
    /** Whether the page needs every title, as it does to filter them itself. */
    fun setDriveToCompletion(enabled: Boolean) {}
}

/** Where a library page's titles come from. The page is the same for both. */
internal sealed interface LibrarySource {
    /** Names the library in what the page saves. */
    val key: Any
}

/** Libraries of this server. They are ordered by it, and filtered and searched here. */
internal data class LocalLibrarySource(override val key: List<Long>, val pager: (sort: String) -> LibraryPager) : LibrarySource

/**
 * A library of another server, which orders and searches its titles; this
 * server filters them by the viewer's own history. It belongs to its page's
 * back stack entry, so a title opened from it comes back to the same list.
 */
internal class SharedLibrarySource(
    val library: SharedLibraryRow,
    private val client: () -> SharedLibraryClient = SharedLibraryClient::create,
) : LibrarySource {
    override val key: Any = library.identity.id
    val serverName = sharedServerName(library.sourceName)

    /** The orders its server offers; null until it has said. An older one has titles in title order only. */
    var sorts by mutableStateOf<List<String>?>(null)
        private set

    private var current: SharedLibraryList? = null

    /** The list for these choices: the one held, or a new one in its place. */
    fun list(sort: String, filter: WatchFilter, query: String): SharedLibraryList {
        val asked = SharedChoice(SharedSort.entries.firstOrNull { it.wire == sort } ?: SharedSort.TITLE, filter.shared, query)
        return current?.takeIf { it.choice == asked }
            ?: SharedLibraryList(library, asked, client) { sorts = it }.also { current = it }
    }

    /** The titles last opened from here: what a change is likely to be about. */
    private val opened = ArrayDeque<Item>()
    private var followed: Long? = null

    fun open(id: Long) {
        val item = SharedItems.card(id)?.takeIf { it.capabilities.markWatched } ?: return
        opened.removeAll { it.id == id }
        opened.addLast(item)
        if (opened.size > 3) opened.removeFirst()
    }

    /**
     * Brings the held list up to date after [change] (`sharedWatchChanges`).
     * Only the titles opened from it are read again; it keeps its order, so
     * the page keeps its place, and a title that no longer fits Show stays
     * until the list is next read.
     */
    suspend fun follow(change: Long) {
        val before = followed
        if (before == change) return
        if (before != null) {
            val read = catchingUnlessCancelled {
                opened.toList().forEach { item ->
                    client().detail(checkNotNull(item.shared).reference).asItemDetail(serverName)
                }
            }
            current?.adoptWatches()
            // Asked again on the next visit when the server was away.
            if (read.isFailure) return
        }
        followed = change
    }
}

internal data class SharedChoice(val sort: SharedSort, val show: SharedShow, val query: String)

private val WatchFilter.shared: SharedShow
    get() = when (this) {
        WatchFilter.Everything -> SharedShow.ALL
        WatchFilter.Unwatched -> SharedShow.UNWATCHED
        WatchFilter.InProgress -> SharedShow.INPROGRESS
        WatchFilter.Watched -> SharedShow.WATCHED
    }

/** The shared routes take at most 512 bytes of words, and no control characters. */
internal fun sharedQuery(typed: String): String = typed.filterNot { it.isISOControl() }.trim().take(128)

/** One order and filter of a shared library, page after page behind a cursor. */
internal class SharedLibraryList(
    private val library: SharedLibraryRow,
    val choice: SharedChoice,
    private val client: () -> SharedLibraryClient,
    private val onSorts: (List<String>) -> Unit,
) : LibraryList {
    private val mutable = MutableStateFlow(LibraryGridState())
    override val state: StateFlow<LibraryGridState> = mutable
    private val mutex = Mutex()
    private var owner: Session.PlaybackAuthorization? = null
    private var browse = SharedBrowseAccumulator()
    /** [browse] as items. Behind the published list only while an expired cursor's list is read over again. */
    private var read = emptyList<Item>()

    /** A failure stands until the viewer, or a new visit, asks again. */
    override suspend fun ensure(visibleThrough: Int) { if (mutable.value.error == null) readTo(visibleThrough) }

    override suspend fun retry(visibleThrough: Int) {
        mutable.value = mutable.value.copy(error = null)
        readTo(visibleThrough)
    }

    /** Forgets the list and reads its first titles. */
    suspend fun reload() {
        mutex.withLock { forget() }
        readTo(40)
    }

    private fun forget() {
        browse = SharedBrowseAccumulator()
        read = emptyList()
        mutable.value = LibraryGridState()
    }

    private suspend fun readTo(visibleThrough: Int) = mutex.withLock {
        // Links and pictures last for one sign-in, and so does a list of them.
        val now = Session.playbackAuthorization()
        if (owner != now) { forget(); owner = now }
        var over = false
        try {
            // An Unwatched page can be empty and still have more behind it.
            while (mutable.value.decided.size < visibleThrough && !mutable.value.complete) {
                val cursor = browse.nextCursor
                val page = try {
                    client().page(library.identity, q = choice.query, cursor = cursor, sort = choice.sort, show = choice.show)
                } catch (refused: RefusalException) {
                    // A cursor lasts five minutes, less than any film. The list is read
                    // over from its start, under the titles already on screen.
                    if (cursor == null || over || refused.status !in setOf(400, 409, 410)) throw refused
                    over = true
                    browse = SharedBrowseAccumulator()
                    read = emptyList()
                    continue
                }
                receive(page, cursor)
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            mutable.value = mutable.value.copy(error = sharedListProblem(failure, library))
        }
    }

    private suspend fun receive(page: SharedLibraryPage, cursor: String?) {
        val (next, items) = withContext(Dispatchers.Default) {
            val next = browse.append(page, cursor, library.identity, choice.sort, choice.show)
            next to next.items.drop(browse.items.size).map { it.asItem(library.sourceName) }
        }
        browse = next
        read = read + items
        if (cursor == null && !choice.show.isWatchList) onSorts(next.sorts?.filter { sort -> SharedSort.entries.any { it.wire == sort } }.orEmpty().ifEmpty { listOf("title") })
        val complete = next.nextCursor == null
        if (!complete && read.size < mutable.value.decided.size) return
        val total = next.total.takeIf { choice.show == SharedShow.ALL }
        mutable.value = LibraryGridState(read, read.size, total?.toInt() ?: 0, complete, counted = total != null)
    }

    /** Takes each title's newest known place and tick. */
    suspend fun adoptWatches() = mutex.withLock {
        fun List<Item>.adopted() = map { item ->
            val known = SharedItems.card(item.id)
            if (known == null || known.watch == item.watch) item else item.copy(watch = known.watch)
        }
        read = read.adopted()
        mutable.value = mutable.value.run { copy(decided = decided.adopted()) }
    }
}

/** Why a shared library could not be read, in the title page's words. */
private fun sharedListProblem(failure: Exception, library: SharedLibraryRow): String {
    val server = sharedServerName(library.sourceName)
    val status = (failure as? RefusalException)?.status
    return when {
        status == 404 -> "${library.name} is no longer shared by $server"
        status == 429 || status == 503 || failure is IOException -> sharedLoadProblem(failure, server).message
        else -> "Couldn't load ${library.name} from $server"
    }
}

// ---- the page ----

internal const val SHARED_LIBRARY_ROUTE = "shared-library/{import}/{server}/{epoch}/{library}?name={name}&from={from}&kind={kind}"

/** The page of a library on another server: everything it needs, so that it opens again after the process has died. */
internal fun sharedLibraryRoute(row: SharedLibraryRow): String = row.identity.run {
    "shared-library/" + listOf(import_id, server_id, catalogue_epoch, library_id).joinToString("/", transform = Uri::encode) +
        "?name=${Uri.encode(row.name)}&from=${Uri.encode(row.sourceName)}&kind=${Uri.encode(row.kind)}"
}

internal fun sharedLibraryOf(arguments: Bundle): SharedLibraryRow {
    fun part(name: String) = arguments.getString(name).orEmpty()
    return SharedLibraryRow(SharedLibraryIdentity(part("import"), part("server"), part("epoch"), part("library")), part("name"), part("from"), part("kind"))
}

/** A library of another server, on the page every library has. Encore only: the other layouts list these titles on a screen of their own. */
@Composable
internal fun SharedLibraryScreen(vm: AppViewModel, library: SharedLibraryRow, onOpenItem: (Long) -> Unit, onBack: () -> Unit) {
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val source = rememberEntryPresentation("shared-library", library) { SharedLibrarySource(library) }
    val changes by vm.sharedWatchChanges.collectAsStateWithLifecycle()
    LaunchedEffect(source, changes) { source.follow(changes) }
    LibraryScreen(
        source, library.name, preferences, library.kind,
        onOpenItem = { source.open(it); onOpenItem(it) }, onBack = onBack, onPresentationChange = vm::setLibraryPresentation,
    )
}

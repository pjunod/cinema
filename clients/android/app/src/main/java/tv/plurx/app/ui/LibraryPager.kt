package tv.plurx.app.ui

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import tv.plurx.app.data.Item
import tv.plurx.app.data.Page

internal data class LibraryGridState(
    val decided: List<Item> = emptyList(),
    val loadedCount: Int = 0,
    val total: Int = 0,
    val complete: Boolean = false,
    val error: String? = null,
    /** Whether [total] is known: another server counts only a whole list. */
    val counted: Boolean = true,
)

/** Owned by AppViewModel so a configuration change retains loaded pages. */
internal class LibraryPager(
    val ids: List<Long>,
    val sort: String,
    private val scope: CoroutineScope,
    private val fetch: suspend (Long, Int, String) -> Page,
) : LibraryList {
    private val merge = LibraryMerge(ids, sort)
    private val mutex = Mutex()
    private val mutable = MutableStateFlow(LibraryGridState())
    override val state: StateFlow<LibraryGridState> = mutable
    private var drive: Job? = null
    @Volatile private var invalidated = false

    override suspend fun ensure(visibleThrough: Int) = mutex.withLock {
        if (invalidated) return@withLock
        try {
            while (merge.decided.size < visibleThrough && !merge.complete) {
                val (id, offset) = merge.nextRequest ?: break
                val page = fetch(id, offset, sort)
                if (invalidated) return@withLock
                withContext(Dispatchers.Default) { merge.receive(id, page.items, page.total) }
                if (invalidated) return@withLock
                mutable.value = LibraryGridState(
                    decided = merge.decided.toList(),
                    loadedCount = merge.loadedCount,
                    total = merge.total,
                    complete = merge.complete,
                )
                if (merge.missingSortKey) {
                    loadLegacyWholeCollection()
                    return@withLock
                }
            }
            if (ids.isEmpty() && !invalidated) mutable.value = LibraryGridState(complete = true)
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            if (!invalidated) mutable.value = mutable.value.copy(error = e.message ?: "Couldn't load this library")
        }
    }

    fun invalidate() {
        invalidated = true
        drive?.cancel()
        drive = null
        mutable.value = LibraryGridState()
    }

    override fun setDriveToCompletion(enabled: Boolean) {
        drive?.cancel()
        drive = if (enabled && !invalidated) scope.launch { ensure(Int.MAX_VALUE) } else null
    }

    fun setWatchFilter(filter: WatchFilter) = setDriveToCompletion(filter != WatchFilter.Everything)

    private suspend fun loadLegacyWholeCollection() {
        val all = mutableListOf<Item>()
        for (id in ids) {
            var offset = 0
            while (!invalidated) {
                val page = fetch(id, offset, sort)
                if (invalidated) return
                all += page.items
                offset += page.items.size
                if (page.items.isEmpty() || offset >= page.total || page.items.size < 200) break
            }
        }
        // An old server has no sort_title; preserve its full-walk behaviour.
        val ordered = all.map { it.copy(sort_title = legacySortTitle(it.title)) }
            .sortedWith { a, b -> LibraryMerge.compare(a, b, sort) }
        if (!invalidated) mutable.value = LibraryGridState(ordered, ordered.size, ordered.size, complete = true)
    }
}

private fun legacySortTitle(title: String): String {
    val lower = title.lowercase()
    return listOf("the ", "an ", "a ").firstOrNull { lower.startsWith(it) && lower.length > it.length }
        ?.let { lower.removePrefix(it) } ?: lower
}

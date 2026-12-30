package tv.plurx.app.librarychannels

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import tv.plurx.app.data.ItemDetail

/** How many titles are asked about at once. */
private const val LOOKUPS_AT_ONCE = 3

/**
 * What a channel's guide leaves out of its programmes: the title's artwork,
 * its show and its quality. A title is asked about once in the page's life
 * and [LOOKUPS_AT_ONCE] at a time; one that failed waits for [retry].
 */
@Stable
internal class ProgrammeLookup(private val scope: CoroutineScope, private val ask: suspend (Long) -> ItemDetail) {
    private val known = mutableStateMapOf<Long, ItemDetail>()
    private val asked = mutableSetOf<Long>()
    private val failed = mutableSetOf<Long>()
    private val turns = Semaphore(LOOKUPS_AT_ONCE)

    /** Counts the page's refreshes, so whoever is on screen then asks again. */
    var refreshes by mutableIntStateOf(0)
        private set

    operator fun get(id: Long?): ItemDetail? = id?.let { known[it] }

    /** Waits its turn, which cancelling gives up. A question once put is answered, whoever is still there to see it. */
    suspend fun want(id: Long) {
        if (id in asked) return
        turns.acquire()
        if (!asked.add(id)) return turns.release()
        scope.launch {
            try {
                known[id] = ask(id)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                failed += id
            } finally {
                turns.release()
            }
        }
    }

    /** The page was refreshed: what failed may be asked about again. */
    fun retry() {
        asked -= failed
        failed.clear()
        refreshes++
    }
}

@Composable
internal fun rememberProgrammeLookup(ask: suspend (Long) -> ItemDetail): ProgrammeLookup {
    val scope = rememberCoroutineScope()
    val latest by rememberUpdatedState(ask)
    return remember { ProgrammeLookup(scope) { latest(it) } }
}

/** Asks about one title, wherever its row is. */
@Composable
internal fun ProgrammeLookup.Want(id: Long?) {
    LaunchedEffect(id, refreshes) { id?.let { want(it) } }
}

/**
 * Asks about the titles of the rows of [rows] that are on screen, from when
 * each appears. A row that leaves before its turn gives its place up.
 * [titles] answers for a row's key; a row that shows no programme has none.
 */
@Composable
internal fun ProgrammeLookup.WantVisible(rows: LazyListState, titles: (key: Any) -> List<Long>) {
    val of by rememberUpdatedState(titles)
    LaunchedEffect(this, rows, refreshes) {
        val waiting = mutableMapOf<Long, Job>()
        snapshotFlow { rows.layoutInfo.visibleItemsInfo.flatMapTo(LinkedHashSet()) { of(it.key) } }.collect { shown ->
            (waiting.keys - shown).forEach { waiting.remove(it)?.cancel() }
            shown.forEach { id -> if (id !in waiting) waiting[id] = launch { want(id) } }
        }
    }
}

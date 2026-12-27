package tv.plurx.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged

/**
 * Which card a page of posters gives a remote's focus to: the one that was
 * opened when the viewer comes back to the page, the first one when they
 * arrive (ENCORE-DESIGN-CONTRACT.md §3, "Focus memory").
 *
 * It is saved with the page, like the scroll position and the filters. The
 * scroll position alone was not enough: the page came back to the right row
 * and then put focus on Back or the search field above it.
 */
@Stable
internal class ItemFocus(id: Long? = null, index: Int = 0) {
    /** The card that last held focus, and where it was if it has since gone. */
    var id by mutableStateOf(id)
        private set
    var index by mutableStateOf(index)
        private set

    /** Whether this page was left on a card and is being shown again. */
    val returning = id != null

    /** Set once the page has handed focus to a card, or the viewer moved first. */
    var settled by mutableStateOf(false)

    /** The card that takes focus as soon as it is on screen. */
    var pending by mutableStateOf<Long?>(null)
        private set

    fun keep(id: Long, index: Int) { this.id = id; this.index = index }

    fun forget() { id = null; index = 0 }

    internal fun give(id: Long) { pending = id; settled = true }

    /** Holds a card: it remembers taking focus, and takes it when it is its turn. */
    @Composable
    fun card(id: Long, index: Int): Modifier {
        val requester = remember { FocusRequester() }
        if (pending == id) LaunchedEffect(requester) {
            // One frame, so a card inside nested lazy lists has been laid out.
            withFrameNanos { }
            runCatching { requester.requestFocus() }
            pending = null
        }
        return Modifier.focusRequester(requester).onFocusChanged { if (it.isFocused) keep(id, index) }
    }

    companion object {
        val Saver = listSaver<ItemFocus, Any?>(save = { listOf(it.id, it.index) }, restore = { ItemFocus(it[0] as Long?, it[1] as Int) })
    }
}

@Composable
internal fun rememberItemFocus(vararg inputs: Any?): ItemFocus = rememberSaveable(*inputs, saver = ItemFocus.Saver) { ItemFocus() }

/**
 * Gives focus to the kept card, or to the first, once: when [enabled] and the
 * card is among [ids]. A kept card that is not there yet is waited for until
 * [complete]; one that has gone (watched, filtered out) gives its place to
 * whatever is there now. [reveal] scrolls to the index before focus is asked for.
 */
@Composable
internal fun ItemFocus.Arrive(ids: List<Long>, enabled: Boolean, complete: Boolean = true, reveal: suspend (Int) -> Unit) {
    LaunchedEffect(this, ids, enabled, complete) {
        if (settled || !enabled || ids.isEmpty()) return@LaunchedEffect
        val kept = id?.let(ids::indexOf) ?: 0
        if (kept < 0 && !complete && index >= ids.size) return@LaunchedEffect
        val at = if (kept >= 0) kept else index.coerceIn(ids.indices)
        // The list restores its own scroll position in its first layout.
        withFrameNanos { }
        reveal(at)
        give(ids[at])
    }
}

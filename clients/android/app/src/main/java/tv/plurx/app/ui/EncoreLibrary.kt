package tv.plurx.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.clickable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg

/** What a library holds, in its own words. */
internal fun libraryNoun(kind: String?, count: Int): String = when (kind) {
    "movie", "movies" -> "movie"
    "show", "shows" -> "show"
    "book", "books" -> "book"
    "audiobook", "audiobooks" -> "audiobook"
    "home" -> "video"
    else -> "title"
} + if (count == 1) "" else "s"

/**
 * "840 movies"; "12 of 840 movies" once something narrows them ([whole]
 * false). While the rest is still being checked the answer says so.
 */
internal fun libraryCount(shown: Int, total: Int, kind: String?, whole: Boolean, complete: Boolean): String = when {
    whole -> "%,d %s".format(total, libraryNoun(kind, total))
    complete -> "%,d of %,d %s".format(shown, total, libraryNoun(kind, total))
    else -> "%,d so far of %,d %s".format(shown, total, libraryNoun(kind, total))
}

/**
 * A library's one line on a television (ENCORE-DESIGN-CONTRACT.md §5.1): its
 * name and count at the left edge, its choices at the right one. A null
 * [query] means the title is not being searched.
 */
@Composable
internal fun EncoreLibraryToolbar(
    title: String,
    count: String?,
    onBack: (() -> Unit)?,
    query: String?,
    onQuery: (String) -> Unit,
    onSearch: () -> Unit,
    onClearSearch: () -> Unit,
    /** On the control where arrival waits for the first poster. */
    arrival: Modifier,
    /** On the field that opens for a search. */
    field: Modifier,
    choices: @Composable () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 34.dp).padding(horizontal = EncoreTvEdge),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        onBack?.let {
            EncoreChip(null, it, Modifier.remoteAction("library:back", "Back") { it(); RemoteOutcome.Applied }.then(arrival), icon = Icons.AutoMirrored.Filled.ArrowBack, description = "Back")
        }
        if (query == null) {
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(title, color = OnBg, fontSize = 24.sp, lineHeight = 28.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false).alignByBaseline())
                count?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1, modifier = Modifier.alignByBaseline()) }
            }
        } else {
            EncoreField(query, onQuery, "Find a title", field.weight(1f), height = 34.dp)
            count?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1) }
        }
        // One control in both states, so closing a search keeps focus on it.
        EncoreChip(
            null, { if (query == null) onSearch() else onClearSearch() }, if (onBack == null) arrival else Modifier,
            icon = if (query == null) Icons.Filled.Search else Icons.Filled.Close, description = if (query == null) "Find a title" else "Close search",
        )
        choices()
    }
}

/** One entry of the line that jumps to a group of rows: a way through the page, so never amber. */
@Composable
internal fun EncoreJump(label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, CircleShape)
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = 32.dp).widthIn(min = 32.dp).padding(horizontal = 10.dp),
        contentAlignment = Alignment.Center,
    ) { Text(label, color = encoreInk(focused, Muted), fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
}

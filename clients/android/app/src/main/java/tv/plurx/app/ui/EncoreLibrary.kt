package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.drag
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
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
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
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
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.data.Item
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import kotlin.math.roundToInt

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
    /** The other server, for a library that is not this one's. */
    from: String? = null,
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
                from?.let { EncoreFrom(it, Modifier.alignByBaseline(), ink = Muted) }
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

/**
 * A library's name, its count under it and a search that opens in their
 * place, on a phone and a tablet (ENCORE-DESIGN-CONTRACT.md §5.2). A null
 * [query] means the title is not being searched.
 */
@Composable
internal fun EncoreTouchLibraryHeader(
    title: String,
    count: String?,
    onBack: (() -> Unit)?,
    query: String?,
    onQuery: (String) -> Unit,
    onSearch: () -> Unit,
    onClearSearch: () -> Unit,
    field: Modifier,
    /** Beside the title, where the window is wide enough for them. */
    choices: (@Composable (Modifier) -> Unit)?,
    /** The other server, for a library that is not this one's. */
    from: String? = null,
) {
    val side = pageSide()
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(start = if (onBack == null) side else side - 12.dp, end = side - 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        onBack?.let { EncorePlainIcon(Icons.AutoMirrored.Filled.ArrowBack, "Back", it, Modifier.remoteAction("library:back", "Back") { it(); RemoteOutcome.Applied }) }
        if (query != null) {
            EncoreField(query, onQuery, "Find a title", field.weight(1f).padding(end = if (choices == null) 12.dp else 0.dp), height = 48.dp) {
                EncorePlainIcon(Icons.Filled.Close, "Close search", onClearSearch)
            }
        } else {
            Column(if (choices == null) Modifier.weight(1f) else Modifier.widthIn(max = 360.dp)) {
                Text(title, color = OnBg, fontSize = 26.sp, lineHeight = 30.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() })
                if (from == null) count?.let { Text(it, color = Muted, fontSize = 13.sp, maxLines = 1) }
                else Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    count?.let { Text(it, color = Muted, fontSize = 13.sp, maxLines = 1) }
                    EncoreFrom(from, ink = Muted)
                }
            }
            EncorePlainIcon(Icons.Filled.Search, "Find a title", onSearch)
        }
        choices?.invoke(Modifier.weight(1f).padding(start = 8.dp, end = 12.dp))
    }
}

/** A choice with one answer: said where its chip would be, with nothing to open. */
@Composable
internal fun EncoreFixedChoice(label: String, value: String) {
    Row(Modifier.padding(horizontal = 6.dp).semantics(mergeDescendants = true) {}, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        val size = if (LocalEncoreTouch.current) 14.sp else 13.sp
        Text(label, color = Muted, fontSize = size, maxLines = 1)
        Text(value, color = Muted, fontSize = size, fontWeight = FontWeight.SemiBold, maxLines = 1)
    }
}

/** Where a library's posters will be, on the grid they will stand on. */
@Composable
internal fun EncorePosterPlaces(title: String, columns: GridCells, padding: PaddingValues, across: Dp, down: Dp) {
    val shape = if (LocalEncoreTouch.current) encoreCorner(8.dp) else MaterialTheme.shapes.medium
    val caption = if (LocalEncoreTouch.current) 38.dp else 34.dp
    LazyVerticalGrid(
        columns, Modifier.fillMaxSize().clearAndSetSemantics { contentDescription = "Loading $title" }.testTag("library-places"),
        contentPadding = padding, horizontalArrangement = Arrangement.spacedBy(across), verticalArrangement = Arrangement.spacedBy(down),
        userScrollEnabled = false,
    ) {
        items(36) {
            // The space below is the card's two lines.
            Box(Modifier.padding(bottom = caption).fillMaxWidth().aspectRatio(2f / 3f).background(SurfaceColor, shape))
        }
    }
}

/** What a library page says in place of its posters. */
internal class LibraryNotice(val title: String, val detail: String?, val action: String, val remoteKey: String, val onAction: () -> Unit)

/** Why there is nothing to show, and the one way on, which has focus when it [arrives]. */
@Composable
internal fun EncoreLibraryNotice(notice: LibraryNotice, arrives: Boolean) {
    val focus = remember { FocusRequester() }
    tv.plurx.app.ui.components.RequestInitialFocus(focus, enabled = arrives, token = notice.title)
    Box(Modifier.fillMaxSize().padding(horizontal = pageSide()).padding(bottom = if (LocalEncoreTouch.current) encoreCovered() else 48.dp), contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(notice.title, color = OnBg, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center, modifier = Modifier.semantics { heading() })
            notice.detail?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center, modifier = Modifier.padding(top = 6.dp)) }
            EncoreButton(
                notice.action, notice.onAction, primary = true,
                modifier = Modifier.padding(top = 18.dp).remoteAction(notice.remoteKey, notice.action) { notice.onAction(); RemoteOutcome.Applied }.focusRequester(focus),
            )
        }
    }
}

private val JumpLetters = listOf("#") + ('A'..'Z').map { it.toString() }

/** The width the letters take at a grid's end. */
internal val EncoreScrubberWidth = 33.dp

/**
 * The first title filed at [letter] or after it, for a list in title order;
 * -1 when none is that far on.
 */
internal fun libraryJump(titles: List<Item>, letter: String): Int {
    val wanted = JumpLetters.indexOf(letter)
    return titles.indexOfFirst { JumpLetters.indexOf(libraryLetter(it)) >= wanted }
}

/**
 * # and A to Z down the end of a grid: a tap or a drag goes to a letter, and
 * [current] is where the grid is now. The letters keep one size, as they are
 * one control; a screen reader steps through them. A window too low for all
 * of them shows every second or third, and still reaches the rest.
 */
@Composable
internal fun EncoreScrubber(current: String, onLetter: (String) -> Unit, modifier: Modifier = Modifier) {
    val pick by rememberUpdatedState(onLetter)
    val at = JumpLetters.indexOf(current).coerceAtLeast(0)
    BoxWithConstraints(modifier.width(EncoreScrubberWidth), contentAlignment = Alignment.TopCenter) {
        val pitch = minOf(20.dp, maxHeight / JumpLetters.size)
        val step = if (pitch >= 14.dp) 1 else if (pitch >= 7.dp) 2 else 3
        val letterSize = with(LocalDensity.current) { 12.dp.toSp() }
        Box(
            Modifier.fillMaxWidth().height(pitch * JumpLetters.size).testTag("library-scrubber")
                .semantics {
                    contentDescription = "Jump to a letter"
                    stateDescription = JumpLetters[at]
                    progressBarRangeInfo = ProgressBarRangeInfo(at.toFloat(), 0f..(JumpLetters.size - 1).toFloat(), JumpLetters.size - 2)
                    setProgress { value -> pick(JumpLetters[value.roundToInt().coerceIn(JumpLetters.indices)]); true }
                }
                .pointerInput(Unit) {
                    awaitEachGesture {
                        var last = -1
                        fun reach(y: Float) {
                            val index = (y / size.height * JumpLetters.size).toInt().coerceIn(JumpLetters.indices)
                            if (index != last) { last = index; pick(JumpLetters[index]) }
                        }
                        val down = awaitFirstDown()
                        down.consume()
                        reach(down.position.y)
                        drag(down.id) { it.consume(); reach(it.position.y) }
                    }
                },
        ) {
            JumpLetters.forEachIndexed { index, letter ->
                if (index % step != 0 && index != at || index % step == 0 && step > 1 && index != at && kotlin.math.abs(index - at) < step) return@forEachIndexed
                Box(
                    Modifier.align(Alignment.TopCenter).offset(y = pitch * index + (pitch - 20.dp) / 2).size(20.dp)
                        .then(if (index == at) Modifier.background(Palette.accentFill, CircleShape) else Modifier),
                    contentAlignment = Alignment.Center,
                ) { Text(letter, color = if (index == at) Palette.onAccent else Muted, fontSize = letterSize, lineHeight = letterSize, fontWeight = FontWeight.SemiBold, modifier = Modifier.clearAndSetSemantics {}) }
            }
        }
    }
}

/** One entry of the line that jumps to a group of rows: a way through the page, so never amber. */
@Composable
internal fun EncoreJump(label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val target = if (LocalEncoreTouch.current) 48.dp else 32.dp
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, CircleShape)
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = target).widthIn(min = target).padding(horizontal = 10.dp),
        contentAlignment = Alignment.Center,
    ) { Text(label, color = encoreInk(focused, Muted), fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
}

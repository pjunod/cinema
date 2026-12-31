package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Collections
import androidx.compose.material.icons.filled.LiveTv
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material.icons.filled.Subscriptions
import androidx.compose.material.icons.filled.VideoLibrary
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import tv.plurx.app.data.ShortcutTarget
import tv.plurx.app.data.ShortcutTile
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.RemoteRealizer
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.heldAsLast
import tv.plurx.app.ui.components.shelfTestTag
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.SurfaceHi

/** The companion-remote id of a tile. */
internal fun shortcutRemoteKey(tile: ShortcutTile): String = "shortcut:" + tile.key

private fun shortcutIcon(target: ShortcutTarget) = when (target) {
    is ShortcutTarget.LocalLibrary -> libraryIcon(target.library.kind)
    is ShortcutTarget.Shared -> Icons.Filled.VideoLibrary
    ShortcutTarget.LiveTv -> Icons.Filled.LiveTv
    ShortcutTarget.Recordings -> Icons.Filled.RadioButtonChecked
    ShortcutTarget.Channels -> Icons.Filled.Subscriptions
    is ShortcutTarget.Row -> Icons.Filled.Collections
}

/**
 * Home's one row of tiles. Its place in the vertical D-pad chain is wired as a
 * poster shelf's is (ui/components/Common.kt, MediaCardRow): the requester on
 * the row, the up and down on each tile.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun ShortcutRow(
    tiles: List<ShortcutTile>,
    rowFocusRequester: FocusRequester?,
    previousRowFocusRequester: FocusRequester?,
    nextRowFocusRequester: FocusRequester?,
    onOpen: (ShortcutTarget) -> Unit,
) {
    val side = rowSide()
    val touch = LocalEncoreTouch.current
    val state = rememberLazyListState()
    val scope = rememberCoroutineScope()
    RemoteRealizer { wanted ->
        val index = tiles.indexOfFirst { shortcutRemoteKey(it) == wanted }
        if (index >= 0) scope.launch { state.scrollToItem(index) }
    }
    val lastTile = remember { mutableStateOf<FocusRequester?>(null) }
    val railBeside = LocalShellStartInset.current > 0.dp
    val leftToRight = LocalLayoutDirection.current == LayoutDirection.Ltr
    val pastLast = if (leftToRight) FocusDirection.Right else FocusDirection.Left
    val pastFirst = if (leftToRight) FocusDirection.Left else FocusDirection.Right
    Column(if (touch) Modifier.padding(top = 4.dp, bottom = 8.dp) else Modifier.padding(vertical = 10.dp)) {
        if (touch) EncoreHeading("Shortcuts", Modifier.padding(start = side, end = side, top = 12.dp, bottom = 12.dp))
        else Text(
            "Shortcuts", style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.padding(start = side, end = side, bottom = 10.dp).semantics { heading() },
        )
        LazyRow(
            state = state,
            modifier = Modifier
                .testTag(shelfTestTag("Shortcuts"))
                .then(rowFocusRequester?.let { Modifier.focusRequester(it) } ?: Modifier)
                .focusProperties {
                    onEnter = { if (requestedFocusDirection != FocusDirection.Enter) lastTile.value?.requestFocus() }
                    onExit = {
                        if (requestedFocusDirection == pastLast || requestedFocusDirection == pastFirst && !railBeside) cancelFocusChange()
                    }
                }
                .focusGroup(),
            contentPadding = PaddingValues(horizontal = side, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(if (touch) encoreGap() else 14.dp),
        ) {
            items(tiles, key = { it.key }) { tile ->
                val shape = MaterialTheme.shapes.medium
                Row(
                    Modifier
                        .then(heldAsLast(lastTile, first = tile.key == tiles.first().key))
                        .focusProperties {
                            previousRowFocusRequester?.let { up = it }
                            nextRowFocusRequester?.let { down = it }
                        }
                        .width(208.dp)
                        .tvFocusRing(shape)
                        .background(SurfaceHi, shape)
                        .border(1.dp, Outline, shape)
                        .remoteAction(shortcutRemoteKey(tile), tile.title) { onOpen(tile.target); RemoteOutcome.Applied }
                        .clickable { onOpen(tile.target) }
                        .heightIn(min = 68.dp)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(shortcutIcon(tile.target), contentDescription = null, tint = Muted, modifier = Modifier.size(24.dp))
                    Column {
                        Text(tile.title, style = MaterialTheme.typography.titleSmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        tile.line?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                    }
                }
            }
        }
    }
}

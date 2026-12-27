package tv.plurx.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import tv.plurx.app.data.Item
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.SafeTopRow
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.theme.Muted

private const val ROW_PAGE = 60

/** "See all" for a custom Home row: its titles as a poster grid, paged from `rows/{id}/items`. */
@Composable
fun RowScreen(
    vm: AppViewModel,
    rowId: Long,
    title: String,
    onOpenItem: (Long) -> Unit,
    onBack: () -> Unit,
) {
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val formFactor = currentFormFactor()
    val side = pageSide()
    val touch = LocalEncoreTouch.current
    val posterWidth = posterWidth(preferences.posterSize)
    // Kept with the page, so coming back from a title shows the same cards at once.
    var shown by rememberEntryPresentation("row:shown", rowId) { mutableStateOf<List<Item>>(emptyList()) }
    var total by rememberEntryPresentation("row:total", rowId) { mutableStateOf(0) }
    var error by remember(rowId) { mutableStateOf<String?>(null) }
    var loading by remember(rowId) { mutableStateOf(true) }
    var retry by remember(rowId) { mutableStateOf(0) }
    val grid = rememberLazyGridState()
    suspend fun loadMore() {
        try {
            val page = vm.rowItems(rowId, shown.size, ROW_PAGE)
            val known = shown.map { it.id }.toSet()
            shown = shown + page.items.filter { it.id !in known }
            total = page.total
            error = null
            if (page.items.isEmpty()) total = shown.size
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = e.message ?: "Failed to load"
        }
    }
    // What was watched since shows on the cards; a refusal leaves them as they were.
    suspend fun refresh() {
        try {
            for (offset in shown.indices step ROW_PAGE) {
                val fresh = vm.rowItems(rowId, offset, ROW_PAGE).items.associateBy { it.id }
                shown = shown.map { fresh[it.id] ?: it }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
        }
    }
    // Back to the card that was left, when only the page itself was saved.
    val itemFocus = rememberItemFocus(rowId)
    LaunchedEffect(rowId, retry) {
        if (shown.isNotEmpty() && retry == 0) { loading = false; refresh(); return@LaunchedEffect }
        loading = true
        do loadMore() while (error == null && shown.size <= itemFocus.index && shown.size < total)
        loading = false
    }
    LaunchedEffect(rowId, grid) {
        snapshotFlow { grid.layoutInfo.visibleItemsInfo.maxOfOrNull { it.index } ?: -1 }.collect { last ->
            if (!loading && error == null && shown.size < total && last >= shown.size - 12) {
                loading = true; loadMore(); loading = false
            }
        }
    }
    // Back is where focus waits while titles load; then a television goes to
    // the title it left, or the first, unless the viewer has moved.
    val television = formFactor == FormFactor.Television
    val direct = television && itemFocus.returning && shown.isNotEmpty()
    val backFocus = remember { FocusRequester() }
    var backSettled by remember { mutableStateOf(false) }
    var backFocused by remember { mutableStateOf(false) }
    RequestInitialFocus(backFocus, enabled = !direct && !itemFocus.settled, onFocusRequested = { backSettled = true })
    itemFocus.Arrive(shown.map { it.id }, enabled = television && (direct || (backFocused && backSettled)), complete = !loading) { index ->
        if (grid.layoutInfo.visibleItemsInfo.none { it.index == index }) grid.scrollToItem(index)
    }
    Column(Modifier.fillMaxSize().then(if (touch) Modifier.encorePageSides() else Modifier.navigationBarsPadding())) {
        SafeTopRow(Modifier.fillMaxWidth().padding(start = side - 12.dp, end = side, top = 8.dp)) {
            TvIconButton(onClick = onBack, modifier = Modifier.focusRequester(backFocus).onFocusChanged {
                if (backFocused && backSettled && !it.isFocused) itemFocus.settled = true
                backFocused = it.isFocused
            }) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
            }
            Column(Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.titleLarge)
                if (total > 0) Text("${shown.size} of $total", color = Muted, style = MaterialTheme.typography.labelMedium)
            }
        }
        when {
            shown.isEmpty() && loading -> LoadingBox()
            shown.isEmpty() -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                if (error != null) {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(error.orEmpty(), color = MaterialTheme.colorScheme.error)
                        tv.plurx.app.ui.components.TvTextButton(onClick = { retry++ }) { Text("Retry") }
                    }
                } else Text("Nothing here yet.", color = Muted)
            }
            else -> LazyVerticalGrid(
                state = grid,
                columns = if (touch) encoreColumns(preferences.posterSize) else GridCells.Adaptive(minSize = posterWidth),
                contentPadding = PaddingValues(start = side, end = side, top = 8.dp, bottom = if (touch) 16.dp + encoreCovered() else 32.dp + LocalShellInsets.current.bottom),
                horizontalArrangement = Arrangement.spacedBy(if (touch) encoreGap() else 16.dp),
                verticalArrangement = Arrangement.spacedBy(if (touch) 16.dp else 22.dp),
            ) {
                itemsIndexed(shown, key = { _, item -> item.id }) { index, item -> PosterCard(item, modifier = itemFocus.card(item.id, index), width = posterWidth) { onOpenItem(item.id) } }
            }
        }
    }
}

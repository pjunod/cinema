package tv.plurx.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import tv.plurx.app.data.HomeEditor
import tv.plurx.app.data.HomePlace
import tv.plurx.app.data.NOT_AVAILABLE
import tv.plurx.app.data.fromSource
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteChoiceDialog
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.RemoteRestricted
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.SurfaceHi

private const val PLACES_HELP =
    "Row gives a library its own poster row on Home. Shortcut puts a tile for it in the Shortcuts row. Off leaves it in the Libraries tab."
private const val SHORTCUTS_HELP = "A shortcut can be a library, Live TV, Recordings, Library channels or one of your rows."

private fun placeHelp(place: HomePlace): String = when (place) {
    HomePlace.Row -> "It has its own poster row on Home."
    HomePlace.Shortcut -> "It has a tile in the Shortcuts row."
    HomePlace.Off -> "It is not on Home. It stays in the Libraries tab."
}

/** The libraries in the editor's order, under the heading of the server each is on. */
private fun libraryGroups(editor: HomeEditor) = editor.catalogue.groupBy {
    if (it.scope == "shared") fromSource(it.source_name.orEmpty()) else "On this server"
}

/** The editor and what can be done with it, shared by both presentations. */
private class CustomizeState(
    val editor: HomeEditor,
    val error: String?,
    val saving: Boolean,
    val change: (HomeEditor) -> Unit,
    val save: () -> Unit,
    val reset: () -> Unit,
)

/** Customize Home: a full-height sheet on a phone or tablet, the whole screen on a television. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun CustomizeHome(vm: AppViewModel, onClose: () -> Unit) {
    var editor by remember { mutableStateOf<HomeEditor?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var saving by remember { mutableStateOf(false) }
    var attempt by remember { mutableStateOf(0) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(attempt) {
        error = null
        try {
            editor = vm.homeEditor()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            error = "Home's layout could not be read."
            return@LaunchedEffect
        }
        vm.sharedLibraryNames { found -> editor = editor?.copy(shared = found.names, away = found.away) }
    }
    fun send(request: suspend () -> Unit, failed: String) {
        if (saving) return
        saving = true
        error = null
        scope.launch {
            try {
                request()
                onClose()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                error = failed
                saving = false
            }
        }
    }
    val state = editor?.let { current ->
        CustomizeState(
            current, error, saving,
            change = { editor = it },
            save = { send({ vm.saveHomeLayout(current.body()) }, "Home could not be saved.") },
            reset = { send({ vm.resetHomeLayout() }, "Home could not be reset.") },
        )
    }
    // Before there is anything to edit: waiting, or why there is nothing.
    val waiting: @Composable () -> Unit = {
        if (error == null) LoadingBox() else Column(Modifier.fillMaxWidth().padding(24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(error.orEmpty(), color = MaterialTheme.colorScheme.error)
            Row {
                TvTextButton(onClick = { attempt++ }) { Text("Retry") }
                TvTextButton(onClick = onClose) { Text("Close") }
            }
        }
    }
    if (currentFormFactor() == FormFactor.Television) {
        Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
            RemoteRestricted()
            Surface(Modifier.fillMaxSize()) {
                if (state == null) waiting() else TvCustomizeHome(state, onClose)
            }
        }
    } else {
        ModalBottomSheet(onDismissRequest = onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
            RemoteRestricted()
            Column(Modifier.fillMaxSize()) {
                if (state == null) waiting() else TouchCustomizeHome(state)
            }
        }
    }
}

// ---- phone and tablet ----

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun ColumnScope.TouchCustomizeHome(state: CustomizeState) {
    val editor = state.editor
    var tab by rememberSaveable { mutableStateOf(0) }
    var adding by remember { mutableStateOf(false) }
    FlowRow(Modifier.fillMaxWidth().padding(horizontal = 20.dp), verticalArrangement = Arrangement.Center) {
        Text("Customize Home", style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f).align(Alignment.CenterVertically))
        if (editor.source == "user") TextButton(onClick = state.reset, enabled = !state.saving) { Text("Reset") }
        Button(onClick = state.save, enabled = !state.saving) { Text("Save") }
    }
    state.error?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 20.dp)) }
    TabRow(selectedTabIndex = tab) {
        listOf("Rows", "Libraries").forEachIndexed { index, label ->
            Tab(selected = tab == index, onClick = { tab = index }, text = { Text(label) })
        }
    }
    key(tab) {
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (tab == 0) {
                Text("${editor.statusLine} Hidden rows stay here so you can bring them back.", color = Muted, style = MaterialTheme.typography.bodyMedium)
                val rows = editor.rowKeys()
                rows.forEachIndexed { index, key ->
                    key(key) {
                        OrderedLine(editor.title(key), editor.detail(key), index, rows.size, { state.change(editor.moveRow(key, it)) }) {
                            Switch(
                                checked = editor.shown(key),
                                onCheckedChange = { state.change(editor.setShown(key, it)) },
                                modifier = Modifier.semantics { contentDescription = "Show ${editor.title(key)}" },
                            )
                        }
                    }
                }
            } else {
                if (editor.catalogue.isNotEmpty()) {
                    Text("Set all libraries to", style = MaterialTheme.typography.titleSmall)
                    PlaceSegments("all libraries", editor.commonPlace) { state.change(editor.setAll(it)) }
                }
                libraryGroups(editor).forEach { (group, libraries) ->
                    Text(group, color = Muted, style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(top = 8.dp))
                    libraries.forEach { library ->
                        key(library.key) {
                            Text(editor.title(library.key), style = MaterialTheme.typography.bodyLarge)
                            PlaceSegments(editor.title(library.key), editor.place(library.key)) { state.change(editor.setPlace(library.key, it)) }
                        }
                    }
                }
                Text(PLACES_HELP, color = Muted, style = MaterialTheme.typography.bodySmall)
                Text("In the Shortcuts row", style = MaterialTheme.typography.titleSmall, modifier = Modifier.padding(top = 12.dp))
                val shortcuts = editor.shortcuts
                shortcuts.forEachIndexed { index, key ->
                    key(key) {
                        OrderedLine(editor.title(key), editor.detail(key), index, shortcuts.size, { state.change(editor.moveShortcut(key, it)) }) {
                            IconButton(onClick = { state.change(editor.removeShortcut(key)) }) {
                                Icon(Icons.Filled.Close, contentDescription = "Remove ${editor.title(key)}")
                            }
                        }
                    }
                }
                TextButton(onClick = { adding = true }, enabled = editor.addable().isNotEmpty()) { Text("Add a shortcut") }
                Text(SHORTCUTS_HELP, color = Muted, style = MaterialTheme.typography.bodySmall)
            }
        }
    }
    if (adding) AddShortcut(state) { adding = false }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PlaceSegments(of: String, place: HomePlace?, onPlace: (HomePlace) -> Unit) {
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        HomePlace.entries.forEachIndexed { index, option ->
            SegmentedButton(
                selected = option == place,
                onClick = { onPlace(option) },
                shape = SegmentedButtonDefaults.itemShape(index, HomePlace.entries.size),
                modifier = Modifier.semantics { contentDescription = "${option.label}: $of" },
            ) { Text(option.label) }
        }
    }
}

/** A line of an ordered list: its name, up and down, and one control of its own. */
@Composable
private fun OrderedLine(title: String, detail: String?, index: Int, count: Int, onMove: (Int) -> Unit, control: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            detail?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium) }
        }
        IconButton(onClick = { onMove(-1) }, enabled = index > 0) { Icon(Icons.Filled.KeyboardArrowUp, contentDescription = "Move $title up") }
        IconButton(onClick = { onMove(1) }, enabled = index < count - 1) { Icon(Icons.Filled.KeyboardArrowDown, contentDescription = "Move $title down") }
        control()
    }
}

@Composable
private fun AddShortcut(state: CustomizeState, onClose: () -> Unit) {
    val editor = state.editor
    RemoteChoiceDialog("Add a shortcut", editor.addable().map { key ->
        RemoteChoice(key, editor.title(key)) { state.change(editor.addShortcut(key)); RemoteOutcome.Applied }
    }, onClose)
}

// ---- television ----

/**
 * The television editor. On a library Up and Down move between libraries and
 * Left and Right change its place; Right from Row goes on to the panel. On a
 * row OK picks it up, Up and Down move it, and OK puts it down.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TvCustomizeHome(state: CustomizeState, onClose: () -> Unit) {
    val editor = state.editor
    var focused by remember { mutableStateOf<String?>(null) }
    var moving by remember { mutableStateOf<String?>(null) }
    var adding by remember { mutableStateOf(false) }
    val libraryFocus = remember { mutableMapOf<String, FocusRequester>() }
    val rowFocus = remember { mutableMapOf<String, FocusRequester>() }
    val save = remember { FocusRequester() }
    val add = remember { FocusRequester() }
    // Where focus goes when the control that had it has left the screen.
    var claim by remember { mutableStateOf<FocusRequester?>(null) }
    LaunchedEffect(claim) {
        claim?.let { runCatching { it.requestFocus() } }
        claim = null
    }
    val rows = editor.rowKeys()
    val first = editor.catalogue.firstOrNull()?.key
    RequestInitialFocus(first?.let { libraryFocus.requester(it) } ?: save)
    BackHandler(enabled = moving != null) { moving = null }
    Column(Modifier.fillMaxSize().padding(horizontal = 48.dp, vertical = 27.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text("Customize Home", style = MaterialTheme.typography.headlineSmall)
                Text(state.error ?: "${editor.statusLine} Hidden rows stay here so you can bring them back.",
                    color = if (state.error != null) MaterialTheme.colorScheme.error else Muted, style = MaterialTheme.typography.bodyMedium)
            }
            TvTextButton(onClick = state.save, modifier = Modifier.focusRequester(save), enabled = !state.saving) { Text("Save") }
            if (editor.source == "user") TvTextButton(onClick = state.reset, enabled = !state.saving) { Text("Reset") }
            TvTextButton(onClick = onClose) { Text("Close") }
        }
        Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(32.dp)) {
            Column(
                Modifier.weight(1.4f).fillMaxHeight().verticalScroll(rememberScrollState()).padding(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (editor.catalogue.isNotEmpty()) Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("Set all libraries to", style = MaterialTheme.typography.titleSmall)
                    HomePlace.entries.forEach { place ->
                        TvTextButton(onClick = { state.change(editor.setAll(place)) }) { Text(place.label) }
                    }
                }
                libraryGroups(editor).forEach { (group, libraries) ->
                    Text(group, color = Muted, style = MaterialTheme.typography.labelLarge)
                    libraries.forEach { library ->
                        key(library.key) {
                            TvLibraryLine(
                                editor.title(library.key), editor.place(library.key),
                                Modifier.focusRequester(libraryFocus.requester(library.key))
                                    .onFocusChanged { if (it.isFocused) focused = library.key },
                            ) { state.change(editor.setPlace(library.key, it)) }
                        }
                    }
                }
                Text("Rows", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 16.dp))
                Text("OK picks a row up. Up and Down move it, and OK puts it down.", color = Muted, style = MaterialTheme.typography.bodySmall)
                rows.forEachIndexed { index, key ->
                    key(key) {
                        val own = rowFocus.requester(key)
                        val inSight = remember { BringIntoViewRequester() }
                        val held = moving == key
                        // A moved row keeps focus and stays on screen.
                        LaunchedEffect(index, held) { if (held) { own.requestFocus(); inSight.bringIntoView() } }
                        Row(Modifier.bringIntoViewRequester(inSight), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                            TvTextButton(
                                onClick = { moving = if (held) null else key },
                                modifier = Modifier.weight(1f).focusRequester(own)
                                    .onFocusChanged { if (!it.isFocused && moving == key) moving = null }
                                    .onPreviewKeyEvent { event ->
                                        val step = when (event.key) { Key.DirectionUp -> -1; Key.DirectionDown -> 1; else -> 0 }
                                        if (!held || step == 0) return@onPreviewKeyEvent false
                                        if (event.type == KeyEventType.KeyDown) state.change(editor.moveRow(key, step))
                                        true
                                    }
                                    .semantics { stateDescription = if (held) "Moving" else "" },
                                shape = MaterialTheme.shapes.small,
                                surface = Modifier.background(if (held) SurfaceHi else MaterialTheme.colorScheme.surface, MaterialTheme.shapes.small),
                            ) {
                                Column(Modifier.fillMaxWidth()) {
                                    Text(if (held) "\u2195 " + editor.title(key) else editor.title(key))
                                    editor.detail(key)?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium) }
                                }
                            }
                            TvTextButton(onClick = {
                                val shown = !editor.shown(key)
                                val next = editor.setShown(key, shown)
                                // A library's row leaves the list when it goes off.
                                if (key !in next.rowKeys()) claim = (rows.getOrNull(index + 1) ?: rows.getOrNull(index - 1))?.let(rowFocus::get) ?: save
                                state.change(next)
                            }) { Text(if (editor.shown(key)) "Shown" else "Hidden") }
                        }
                    }
                }
            }
            Column(
                Modifier.weight(1f).fillMaxHeight().verticalScroll(rememberScrollState()).padding(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                (focused ?: first)?.let { key ->
                    Text(editor.title(key), style = MaterialTheme.typography.titleMedium)
                    editor.detail(key)?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium) }
                    Text(placeHelp(editor.place(key)), style = MaterialTheme.typography.bodyMedium)
                }
                Text(PLACES_HELP, color = Muted, style = MaterialTheme.typography.bodySmall)
                Text("In the Shortcuts row", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 16.dp))
                editor.shortcuts.forEach { key ->
                    key(key) {
                        val title = editor.title(key)
                        Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text(title)
                                if (editor.unavailable(key)) Text(NOT_AVAILABLE, color = Muted, style = MaterialTheme.typography.labelMedium)
                            }
                            // Never disabled: a control that lost focus at the end of the list would strand the remote.
                            TvTextButton(onClick = { state.change(editor.moveShortcut(key, -1)) }, compact = true) {
                                Icon(Icons.Filled.KeyboardArrowUp, contentDescription = "Move $title up")
                            }
                            TvTextButton(onClick = { state.change(editor.moveShortcut(key, 1)) }, compact = true) {
                                Icon(Icons.Filled.KeyboardArrowDown, contentDescription = "Move $title down")
                            }
                            TvTextButton(onClick = { claim = add; state.change(editor.removeShortcut(key)) }, compact = true) {
                                Icon(Icons.Filled.Close, contentDescription = "Remove $title")
                            }
                        }
                    }
                }
                // Stays focusable with nothing left to add, for the same reason.
                TvTextButton(onClick = { if (editor.addable().isNotEmpty()) adding = true }, modifier = Modifier.focusRequester(add)) { Text("Add a shortcut") }
                Text(SHORTCUTS_HELP, color = Muted, style = MaterialTheme.typography.bodySmall)
            }
        }
    }
    if (adding) AddShortcut(state) { adding = false }
}

@Composable
private fun TvLibraryLine(title: String, place: HomePlace, modifier: Modifier, onPlace: (HomePlace) -> Unit) {
    val shape = MaterialTheme.shapes.small
    Row(
        modifier
            .fillMaxWidth()
            .onPreviewKeyEvent { event ->
                val step = when (event.key) { Key.DirectionLeft -> -1; Key.DirectionRight -> 1; else -> return@onPreviewKeyEvent false }
                val next = HomePlace.entries.getOrNull(place.ordinal + step)
                // Past Row, Right goes on to the panel.
                if (next == null) return@onPreviewKeyEvent step < 0
                if (event.type == KeyEventType.KeyDown) onPlace(next)
                true
            }
            .tvFocusRing(shape, focusedScale = 1.02f)
            .clickable { onPlace(HomePlace.entries[(place.ordinal + 1) % HomePlace.entries.size]) }
            .semantics { stateDescription = place.label }
            .padding(horizontal = 12.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, modifier = Modifier.weight(1f))
        HomePlace.entries.forEach { option ->
            val on = option == place
            Box(
                Modifier
                    .background(if (on) Palette.accentFill else MaterialTheme.colorScheme.surface, MaterialTheme.shapes.extraLarge)
                    .border(1.dp, Outline, MaterialTheme.shapes.extraLarge)
                    .semantics { selected = on }
                    .padding(horizontal = 12.dp, vertical = 4.dp),
            ) {
                Text(option.label, color = if (on) Palette.accentBadgeInk else Muted, style = MaterialTheme.typography.labelMedium)
            }
        }
    }
}

/** The focus target kept for [key]. Made here, outside composition, and held by the remembered map. */
private fun MutableMap<String, FocusRequester>.requester(key: String): FocusRequester =
    getOrPut(key) { FocusRequester() }

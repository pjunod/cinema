package tv.plurx.app.remote

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogWindowProvider
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.RequestInitialFocus
import java.util.UUID

/** [detail] is a second, quieter line under the label (a version's Dolby Vision facts, say). */
internal data class RemoteChoice(val key: String, val label: String, val selected: Boolean = false, val detail: String? = null, val enabled: Boolean = true, val activate: () -> RemoteOutcome)

/** A menu's claim on the companion remote: its order while it is open, and its window. */
@Stable
internal class RemoteMenu(private val navigation: RemoteNavigationCoordinator?, private val token: String) {
    var owned by mutableStateOf(false)
    internal var dismiss: () -> Unit = {}

    fun key(name: String) = "choice-menu:$token:$name"
    fun close() { navigation?.closeMenu(token); dismiss() }
    fun physicalInput() { navigation?.physicalInput() }

    /** A control of this menu for the companion remote, while the menu has it. */
    fun action(name: String, label: String, activate: () -> RemoteOutcome): Modifier =
        if (!owned) Modifier else Modifier.remoteAction(key(name), label) { if (navigation?.menuOwned(token) != true) RemoteOutcome.StaleContext else activate() }

    internal fun open(keys: List<String>) { owned = navigation?.enterMenu(token, keys.map(::key)) { dismiss() } == true }
    internal fun update(keys: List<String>) { if (owned) navigation?.updateMenu(token, keys.map(::key)) }
    internal fun release() { navigation?.closeMenu(token) }

    /** Called inside the menu's own window. */
    @Composable
    fun Window() {
        if (!owned) RemoteRestricted()
        val view = LocalView.current
        val windowView = (view.parent as? DialogWindowProvider)?.window?.decorView ?: view
        DisposableEffect(navigation, windowView, owned) {
            if (owned) navigation?.ownedWindow(token, windowView)
            onDispose { navigation?.ownedWindow(token, null) }
        }
    }
}

/** Claims the companion remote for a menu of [keys]; it starts on [first]. */
@Composable
internal fun rememberRemoteMenu(keys: List<String>, first: String? = keys.firstOrNull(), onClose: () -> Unit): RemoteMenu {
    val navigation = LocalRemoteNavigation.current
    val scope = LocalRemoteScope.current
    val menu = remember(navigation, scope) { RemoteMenu(navigation, UUID.randomUUID().toString()) }
    SideEffect { menu.dismiss = onClose }
    DisposableEffect(menu) {
        menu.dismiss = onClose
        // The coordinator starts a menu on its first key.
        menu.open(listOfNotNull(first) + (keys - setOfNotNull(first)))
        onDispose { menu.release() }
    }
    SideEffect { menu.update(keys) }
    return menu
}

@Composable
internal fun RemoteChoiceDialog(title: String, choices: List<RemoteChoice>, onClose: () -> Unit) {
    if (LocalEncoreTv.current || LocalEncoreTouch.current) {
        EncorePanel(title, listOf(EncorePanelTab(title, choices)), onClose)
        return
    }
    val choiceKeys = choices.take(128).map { it.key }
    val closeKey = "close"
    // Close is the remote's too, or a choice list has no way out for it.
    val keys = choiceKeys + closeKey
    val menu = rememberRemoteMenu(keys, onClose = onClose)
    Dialog(onDismissRequest = menu::close) {
        menu.Window()
        val first = remember { FocusRequester() }
        RequestInitialFocus(first, enabled = choices.isNotEmpty(), reinforce = false)
        Surface(shape = MaterialTheme.shapes.large) {
            Column(Modifier.widthIn(max = 640.dp).heightIn(max = 600.dp).verticalScroll(rememberScrollState()).padding(24.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(title, style = MaterialTheme.typography.titleLarge)
                choices.take(128).forEachIndexed { index, choice ->
                    TvTextButton(onClick = { menu.physicalInput(); choice.activate(); menu.close() },
                        modifier = Modifier.fillMaxWidth().semantics { selected = choice.selected }
                            .then(menu.action(choice.key, choice.label) { choice.activate().also { if (it == RemoteOutcome.Applied) menu.close() } })
                            .then(if (index == 0) Modifier.focusRequester(first) else Modifier)) {
                        Column(Modifier.fillMaxWidth()) {
                            Text(choice.label)
                            choice.detail?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                        }
                    }
                }
                TextButton(modifier = menu.action(closeKey, "Close") { menu.close(); RemoteOutcome.Applied }, onClick = { menu.physicalInput(); menu.close() }) { Text("Close") }
            }
        }
    }
}

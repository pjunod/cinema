package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.remote.rememberRemoteMenu
import tv.plurx.app.ui.components.MarqueeFocusWhite
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.inFlight
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.ui.draw.clip
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

/*
 * Encore's one way to choose on a television (ENCORE-DESIGN-CONTRACT.md §3,
 * §5.1 Track picker): a panel at the right over the dimmed page. It opens on
 * the current choice, which is ticked, and one Back closes it.
 *
 * Every shared picker reaches it through RemoteChoiceDialog, so a screen that
 * uses ChoicePicker already has it. On a phone or a tablet the same call is a
 * bottom sheet (EncoreSheet). Focus map: ENCORE-TV-FOCUS-MAPS.md §1,
 * "Side panel".
 */

/**
 * One list of a panel. [note] is what an empty list says instead. [header] is
 * what the choices are about, over the list. [content] is the page's own, under it; in a panel with nothing to choose, the
 * modifier it is given goes on the control that takes the first focus.
 */
internal class EncorePanelTab(
    val label: String,
    val choices: List<RemoteChoice> = emptyList(),
    val note: String? = null,
    val header: (@Composable () -> Unit)? = null,
    val content: (@Composable (Modifier) -> Unit)? = null,
)

/**
 * [tabs] with one entry is a plain list: choosing closes it. With more, their
 * names stand over the list and choosing keeps the panel open, so audio and
 * subtitles are one visit.
 */
@Composable
internal fun EncorePanel(
    title: String,
    tabs: List<EncorePanelTab>,
    onClose: () -> Unit,
    initialTab: Int = 0,
) {
    if (LocalEncoreTouch.current) return EncoreSheet(title, tabs, onClose, initialTab)
    var open by rememberSaveable { mutableIntStateOf(initialTab) }
    val tab = open.coerceIn(tabs.indices)
    val choices = tabs[tab].choices.take(128)
    val many = tabs.size > 1
    val current = choices.indexOfFirst { it.selected }.coerceAtLeast(0)
    val menu = rememberRemoteMenu(
        keys = (if (many) tabs.indices.map { "tab:$it" } else emptyList()) + choices.map { "$tab:${it.key}" },
        first = choices.getOrNull(current)?.let { "$tab:${it.key}" },
        onClose = onClose,
    )
    Dialog(onDismissRequest = menu::close, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        menu.Window()
        // The panel draws the dimming itself, in the theme's scrim.
        val window = (LocalView.current.parent as? DialogWindowProvider)?.window
        SideEffect { window?.setDimAmount(0f) }
        // The current choice, or its tab when the list is empty.
        val arrival = remember { FocusRequester() }
        val names = remember(tabs.size) { List(tabs.size) { FocusRequester() } }
        var entered by remember { mutableIntStateOf(0) }
        // A new window gives focus to its first control, which is a name; until the
        // panel has placed focus itself, that does not open the name's list.
        var arrived by remember { mutableStateOf(false) }
        val inList = remember { booleanArrayOf(false) }
        RequestInitialFocus(arrival, token = entered, reinforce = false) { arrived = true }
        // A choice that takes its own row away hands focus to the row in its place.
        var held by remember { mutableStateOf<HeldRow?>(null) }
        val gone = held?.takeIf { row -> inList[0] && row.tab == tab && choices.none { it.key == row.key } }
        val heir = gone?.let { minOf(it.index, choices.lastIndex) }
        val inItsPlace = remember { FocusRequester() }
        // Meanwhile the system gives focus to a name, which must not open its list.
        val passing by rememberUpdatedState(heir != null)
        RequestInitialFocus(inItsPlace, enabled = heir != null, token = gone, reinforce = false)
        Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.scrim.copy(alpha = 0.6f)).padding(vertical = 27.dp, horizontal = EncoreTvEdge), contentAlignment = Alignment.CenterEnd) {
            val shape = MaterialTheme.shapes.large
            Column(
                Modifier.width(404.dp).fillMaxHeight().background(SurfaceColor, shape).border(1.dp, Outline, shape).padding(start = 18.dp, end = 18.dp, top = 20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(title, color = OnBg, fontSize = 20.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (many) Row(
                    Modifier
                        .fillMaxWidth().height(37.dp).background(Bg, CircleShape).border(1.dp, Outline, CircleShape).padding(4.dp)
                        .focusProperties { onEnter = { if (requestedFocusDirection == FocusDirection.Up) names[tab].requestFocus() } }
                        .focusGroup(),
                ) {
                    tabs.forEachIndexed { index, item ->
                        PanelTab(
                            item.label, selected = index == tab,
                            modifier = Modifier.weight(1f)
                                .focusRequester(names[index])
                                .then(if (index == tab && choices.isEmpty()) Modifier.focusRequester(arrival) else Modifier)
                                .then(menu.action("tab:$index", item.label) { open = index; RemoteOutcome.Applied }),
                            onFocus = {
                                // Left or Right from a list comes by way of the next
                                // name: that list opens and takes the focus.
                                if (passing) return@PanelTab
                                if (arrived) { if (inList[0] && index != tab) entered++; open = index }
                                inList[0] = false
                            },
                            onOpen = { open = index },
                        )
                    }
                }
                Column(
                    Modifier
                        .weight(1f).fillMaxWidth()
                        .onFocusChanged { if (it.hasFocus) inList[0] = true }
                        .verticalScroll(rememberScrollState())
                        .focusProperties { onEnter = { if (requestedFocusDirection == FocusDirection.Down && choices.isNotEmpty()) arrival.requestFocus() } }
                        .focusGroup()
                        .padding(top = 2.dp, bottom = 20.dp),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    tabs[tab].header?.invoke()
                    choices.forEachIndexed { index, choice ->
                        androidx.compose.runtime.key(tab, choice.key) {
                            EncoreRow(
                                choice.label, choice.detail,
                                onClick = {
                                    menu.physicalInput()
                                    choice.activate()
                                    if (!many) menu.close()
                                },
                                modifier = Modifier
                                    .semantics { selected = choice.selected }
                                    .focusProperties {
                                        names.getOrNull(tab - 1)?.let { left = it }
                                        names.getOrNull(tab + 1)?.let { right = it }
                                    }
                                    .onFocusChanged { if (it.isFocused) held = HeldRow(tab, choice.key, index) }
                                    .then(if (index == heir) Modifier.focusRequester(inItsPlace) else Modifier)
                                    .then(if (index == current) Modifier.focusRequester(arrival) else Modifier)
                                    .then(menu.action("$tab:${choice.key}", choice.label) { choice.activate().also { if (!many && it == RemoteOutcome.Applied) menu.close() } }),
                                trailing = if (choice.selected) Icons.Filled.Check else null,
                            )
                        }
                    }
                    if (choices.isEmpty()) tabs[tab].note?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(14.dp)) }
                    tabs[tab].content?.invoke(if (choices.isEmpty() && !many) Modifier.focusRequester(arrival) else Modifier)
                }
            }
        }
    }
}

/** The panel's row last in focus. */
private data class HeldRow(val tab: Int, val key: String, val index: Int)

/** Text in a panel that the remote can stop on, so a long page of facts scrolls. */
@Composable
internal fun EncoreReadable(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    val shape = MaterialTheme.shapes.medium
    Box(
        modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }
            .border(if (focused) 2.dp else 1.dp, if (focused) MarqueeFocusWhite else androidx.compose.ui.graphics.Color.Transparent, shape)
            .focusable().padding(horizontal = 14.dp, vertical = 8.dp),
    ) { content() }
}

@Composable
private fun PanelTab(label: String, selected: Boolean, modifier: Modifier, onFocus: () -> Unit, onOpen: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .fillMaxHeight()
            // The list below follows the name in focus; nothing is chosen by it.
            .onFocusChanged { focused = it.isFocused; if (it.isFocused) onFocus() }
            .encoreFocusFill(focused, CircleShape, rest = if (selected) SurfaceHi else androidx.compose.ui.graphics.Color.Transparent)
            .clickable(role = Role.Tab, onClick = onOpen)
            .semantics { this.selected = selected },
        contentAlignment = Alignment.Center,
    ) {
        Text(label, color = encoreInk(focused, if (selected) Accent else Muted), fontSize = 14.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center, maxLines = 1)
    }
}

/**
 * A row to choose or to open: its name, one quieter line of help, and at the
 * trailing edge its value or a mark. [chevron] says it opens something.
 */
@Composable
internal fun EncoreRow(
    label: String,
    detail: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    value: String? = null,
    trailing: ImageVector? = null,
    chevron: Boolean = false,
    enabled: Boolean = true,
    minHeight: androidx.compose.ui.unit.Dp = 52.dp,
    /** How far the row grows in focus; a row inside a card stays within it. */
    scale: Float = 1.03f,
    end: (@Composable (focused: Boolean) -> Unit)? = null,
) {
    var focused by remember { mutableStateOf(false) }
    Row(
        modifier
            .fillMaxWidth()
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, MaterialTheme.shapes.medium, scale = scale)
            .then(if (LocalEncoreTouch.current) Modifier.clip(MaterialTheme.shapes.medium) else Modifier)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .heightIn(min = minHeight)
            .padding(horizontal = 14.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(label, color = encoreInk(focused, if (enabled) OnBg else Muted), fontSize = 15.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
            detail?.let { Text(it, color = encoreQuietInk(focused), fontSize = 13.sp, lineHeight = 17.sp, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        }
        value?.let { Text(it, color = encoreInk(focused), fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 220.dp)) }
        end?.invoke(focused)
        (trailing ?: Icons.AutoMirrored.Filled.KeyboardArrowRight.takeIf { chevron })?.let {
            Icon(it, contentDescription = null, tint = encoreInk(focused, if (chevron) Muted else OnBg), modifier = Modifier.size(20.dp))
        }
    }
}

/** A toolbar control: "Sort  Title" names the value it holds; one without a [value] is an action. */
@Composable
internal fun EncoreChip(
    label: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    value: String? = null,
    icon: ImageVector? = null,
    /** What the chip is called aloud when it is only an [icon]. */
    description: String? = null,
    /** The view or filter on screen: filled and in the accent, as a tab is. Null for a chip that is neither. */
    selected: Boolean? = null,
    /** False keeps the chip in place and in reach while there is nothing for it to do. */
    enabled: Boolean = true,
) {
    var focused by remember { mutableStateOf(false) }
    val touch = LocalEncoreTouch.current
    Row(
        modifier
            .then(if (touch) Modifier.minimumInteractiveComponentSize() else Modifier)
            .onFocusChanged { focused = it.isFocused }
            .then(if (selected == null) Modifier else Modifier.semantics { this.selected = selected })
            .inFlight(!enabled)
            .encoreFocusFill(focused, CircleShape, rest = if (selected == true) SurfaceHi else SurfaceColor, border = Outline)
            .then(if (touch) Modifier.clip(CircleShape) else Modifier)
            .clickable(role = Role.Button) { if (enabled) onClick() }
            .height(if (touch) 36.dp else 32.dp)
            .padding(horizontal = if (label == null) 8.dp else if (touch) 14.dp else 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        val ink = encoreInk(focused, if (selected == true) Accent else OnBg)
        icon?.let { Icon(it, contentDescription = description, tint = ink, modifier = Modifier.size(16.dp)) }
        val size = if (touch) 14.sp else 13.sp
        // Read together on a phone, "Sort: Title"; a television sets them apart by weight.
        label?.let { Text(if (touch && value != null) "$it:" else it, color = if (value == null) ink else encoreQuietInk(focused), fontSize = size, fontWeight = if (value == null) FontWeight.SemiBold else null, maxLines = 1) }
        value?.let { Text(it, color = encoreInk(focused), fontSize = size, fontWeight = FontWeight.SemiBold, maxLines = 1) }
        if (touch && value != null) Icon(Icons.Filled.KeyboardArrowDown, contentDescription = null, tint = Muted, modifier = Modifier.size(18.dp))
    }
}

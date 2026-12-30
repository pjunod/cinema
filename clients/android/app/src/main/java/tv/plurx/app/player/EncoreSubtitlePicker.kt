package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.key.*
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import kotlin.math.roundToInt
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.rememberRemoteMenu
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

/** Rows that select a track close the picker. Language, generation and timing actions can have a second step. */
internal fun isSubtitleTrack(key: String): Boolean = key.startsWith("subtitle:") || key.startsWith("subtitle-own:") ||
    (key.startsWith("made:") && key !in setOf("made:more", "made:earlier", "made:later"))

internal class SubtitlePopupPosition(private val trigger: Rect, private val gap: Int) : PopupPositionProvider {
    override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
        val left = if (layoutDirection == LayoutDirection.Ltr) trigger.left.roundToInt() else trigger.right.roundToInt() - popupContentSize.width
        return IntOffset(
            left.coerceIn(0, (windowSize.width - popupContentSize.width).coerceAtLeast(0)),
            (trigger.top.roundToInt() - gap - popupContentSize.height).coerceAtLeast(0),
        )
    }
}

@Composable
internal fun EncoreSubtitlePicker(trigger: Rect, choices: List<RemoteChoice>, onClose: () -> Unit) {
    val off = choices.firstOrNull { it.key == "subtitle:off" }
    val rows = choices.filterNot { it.key == "subtitle:off" }
    val selectedIndex = rows.indexOfFirst { it.selected }.coerceAtLeast(0)
    val menu = rememberRemoteMenu(choices.map { it.key } + "close", choices.firstOrNull { it.selected }?.key, onClose)
    val density = LocalDensity.current
    val gap = with(density) { 12.dp.roundToPx() }
    val available = with(density) { (trigger.top.roundToInt() - gap).coerceAtLeast(0).toDp() }
    val rowHeight = with(density) { maxOf(48.dp, 38.sp.toDp() + 8.dp) }
    val scroll = rememberScrollState(initial = with(density) { rowHeight.roundToPx() } * selectedIndex)
    Popup(
        popupPositionProvider = remember(trigger, gap) { SubtitlePopupPosition(trigger, gap) },
        onDismissRequest = menu::close,
        properties = PopupProperties(focusable = true),
    ) {
        menu.Window()
        @Composable
        fun row(choice: RemoteChoice) {
            fun choose(): RemoteOutcome = choice.activate().also {
                if (it == RemoteOutcome.Applied && isSubtitleTrack(choice.key)) menu.close()
            }
            Row(
                Modifier.fillMaxWidth().height(rowHeight)
                    .background(if (choice.selected) SurfaceHi else SurfaceColor)
                    .then(menu.action(choice.key, choice.label, ::choose))
                    .semantics { selected = choice.selected }
                    .clickable(role = Role.RadioButton) { menu.physicalInput(); choose() }
                    .padding(horizontal = 14.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Column(Modifier.weight(1f)) {
                    Text(choice.label, color = if (choice.selected) Accent else OnBg, fontSize = 15.sp, lineHeight = 19.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    choice.detail?.let { Text(it, color = Muted, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                }
                if (choice.selected) Icon(Icons.Filled.Check, null, Modifier.size(18.dp), tint = Accent)
            }
        }
        val shape = RoundedCornerShape(12.dp)
        Column(
            Modifier.width(312.dp).heightIn(max = available).clip(shape).background(SurfaceColor).border(1.dp, Outline, shape)
                .testTag("encore-subtitle-picker").onPreviewKeyEvent {
                    if (it.key == Key.Escape && it.type == KeyEventType.KeyUp) { menu.close(); true } else false
                },
        ) {
            Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = 14.dp), verticalAlignment = Alignment.CenterVertically) {
                Text("Subtitles", color = OnBg, fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
                val count = rows.count { isSubtitleTrack(it.key) }
                Text(if (count == 1) "1 track" else "$count tracks", Modifier.weight(1f).padding(start = 8.dp), color = Muted, fontSize = 12.sp)
                IconButton(onClick = { menu.physicalInput(); menu.close() }, modifier = menu.action("close", "Close") { menu.close(); RemoteOutcome.Applied }) {
                    Icon(Icons.Filled.Close, "Close", tint = OnBg)
                }
            }
            off?.let { row(it) }
            HorizontalDivider(color = Outline)
            val indicator = Muted
            Column(Modifier.heightIn(max = rowHeight * 5).drawWithContent {
                drawContent()
                if (scroll.maxValue in 1 until Int.MAX_VALUE) {
                    val thumb = size.height * size.height / (size.height + scroll.maxValue)
                    val y = (size.height - thumb) * scroll.value / scroll.maxValue
                    val w = 2.dp.toPx()
                    drawRect(indicator, Offset(if (layoutDirection == LayoutDirection.Ltr) size.width - 2 * w else w, y), Size(w, thumb))
                }
            }.verticalScroll(scroll).testTag("encore-subtitle-tracks")) {
                rows.forEach { choice -> key(choice.key) { row(choice) } }
            }
        }
    }
}

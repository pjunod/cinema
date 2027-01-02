package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.data.PosterSize
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.rememberRemoteMenu
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

/*
 * What Encore's phone and tablet pages share (ENCORE-DESIGN-CONTRACT.md §3,
 * §5.2, §5.3): the segmented switcher, the square icon action and the bottom
 * sheet every choice opens in. Nothing here is smaller than 48 dp to touch.
 */

/** Whether this is Encore on a phone or a tablet, for shared controls that take its form there. */
internal val LocalEncoreTouch = staticCompositionLocalOf { false }

/** Encore's radii off the television, where the theme's own shapes stay. A square theme stays square. */
@Composable
internal fun encoreCorner(radius: Dp = 12.dp): Shape =
    if (MaterialTheme.shapes.medium == RoundedCornerShape(0.dp)) RoundedCornerShape(0.dp) else RoundedCornerShape(radius)

/** What the floating bar and the system's own bar cover at the foot of a page that runs behind them. */
@Composable
internal fun encoreCovered(): Dp =
    LocalShellInsets.current.bottom + WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()

/** The space between two posters, across. */
@Composable
@ReadOnlyComposable
internal fun encoreGap(): Dp = if (currentFormFactor() == FormFactor.Compact) 12.dp else 16.dp

/** Poster sizes on touch: Medium is 112 dp on a phone, where three stand across it, and 124 dp on a tablet. */
@Composable
@ReadOnlyComposable
internal fun encorePosterScale(): Float = (if (currentFormFactor() == FormFactor.Compact) 112f else 124f) / PosterSize.Medium.widthDp

/** The width of a 16:9 card in a row. */
@Composable
@ReadOnlyComposable
internal fun encoreStillWidth(): Dp = if (currentFormFactor() == FormFactor.Compact) 224.dp else 208.dp

/**
 * A grid of posters whose columns fill the width evenly. A phone held upright
 * has a number of them for each size (contract §5.2); wider windows fit as
 * many as the size allows.
 */
@Composable
@ReadOnlyComposable
internal fun encoreColumns(size: PosterSize): GridCells = when {
    currentFormFactor() != FormFactor.Compact -> GridCells.Adaptive(posterWidth(size))
    size == PosterSize.Small -> GridCells.Fixed(4)
    size == PosterSize.Medium -> GridCells.Fixed(3)
    else -> GridCells.Fixed(2)
}

/** A page that runs behind the floating bar: clear of the cutout and a sideways phone's own bar, never of its foot. */
@Composable
internal fun Modifier.encorePageSides(): Modifier =
    windowInsetsPadding(safeDisplayInsets().union(WindowInsets.navigationBars).only(WindowInsetsSides.Horizontal))

/** Keeps the clock and the battery readable where a page has scrolled under them: nothing shows through. */
@Composable
internal fun EncoreStatusShade(scrolled: Boolean) {
    if (scrolled) Box(Modifier.fillMaxWidth().windowInsetsTopHeight(WindowInsets.statusBars).background(Bg))
}

/** What a page is called. */
@Composable
internal fun EncorePageTitle(text: String, modifier: Modifier = Modifier) = Text(
    text, color = OnBg, fontSize = 28.sp, lineHeight = 34.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis,
    modifier = modifier.semantics { heading() },
)

/** A control of a page's header: an icon with nothing drawn around it. */
@Composable
internal fun EncorePlainIcon(icon: ImageVector, description: String, onClick: () -> Unit, modifier: Modifier = Modifier) = Box(
    modifier.size(48.dp).clip(CircleShape).clickable(role = Role.Button, onClick = onClick), contentAlignment = Alignment.Center,
) { Icon(icon, contentDescription = description, tint = OnBg, modifier = Modifier.size(24.dp)) }

/** What a row or a part of a page is called. */
@Composable
internal fun EncoreHeading(text: String, modifier: Modifier = Modifier) = Text(
    text, color = OnBg, fontSize = if (currentFormFactor() == FormFactor.Compact) 18.sp else 20.sp, lineHeight = 24.sp,
    fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = modifier.semantics { heading() },
)

/**
 * Controls side by side, equal while each has room for its words. Larger text
 * takes the width it needs from the others, and when there is no more to
 * take the row scrolls, so no label is ever cut. [shown] is kept in sight.
 */
@Composable
private fun EncoreFitRow(modifier: Modifier = Modifier, shown: Int = 0, content: @Composable () -> Unit) = BoxWithConstraints(modifier) {
    val room = constraints.maxWidth
    val scroll = rememberScrollState()
    // Where the middle of the shown one is, from the start of the row.
    var middle by remember { mutableIntStateOf(0) }
    LaunchedEffect(middle, room, scroll.maxValue) {
        if (scroll.maxValue in 1 until Int.MAX_VALUE) scroll.scrollTo((middle - room / 2).coerceIn(0, scroll.maxValue))
    }
    Layout(content, Modifier.horizontalScroll(scroll)) { parts, limits ->
        val wanted = parts.map { it.maxIntrinsicWidth(limits.maxHeight) }
        val free = if (room == Constraints.Infinity) (wanted.maxOrNull() ?: 0) * parts.size else room
        val spare = ((free - wanted.sum()) / parts.size.coerceAtLeast(1)).coerceAtLeast(0)
        val equal = (wanted.maxOrNull() ?: 0) * parts.size <= free
        val placed = parts.mapIndexed { index, part ->
            val width = if (equal) free / parts.size else wanted[index] + spare
            part.measure(Constraints(width, width, limits.minHeight, limits.maxHeight))
        }
        middle = placed.getOrNull(shown)?.let { part -> placed.take(shown).sumOf { it.width } + part.width / 2 } ?: 0
        layout(placed.sumOf { it.width }, placed.maxOfOrNull { it.height } ?: 0) {
            var x = 0
            placed.forEach { it.placeRelative(x, 0); x += it.width }
        }
    }
}

/** One choice of a few, side by side: the views of Live TV, the lists of a sheet. */
@Composable
internal fun EncoreSegments(
    labels: List<String>,
    selected: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
    fontSize: TextUnit = 14.sp,
    item: (Int) -> Modifier = { Modifier },
) {
    EncoreFitRow(modifier.height(56.dp).background(SurfaceColor, CircleShape).border(1.dp, Outline, CircleShape).padding(4.dp).clip(CircleShape).selectableGroup(), shown = selected) {
        labels.forEachIndexed { index, label ->
            val on = index == selected
            Box(
                item(index).fillMaxHeight().clip(CircleShape)
                    .background(if (on) SurfaceHi else SurfaceColor)
                    .semantics { this.selected = on }
                    .clickable(role = Role.Tab) { onSelect(index) }.padding(horizontal = 8.dp),
                contentAlignment = Alignment.Center,
            ) { Text(label, color = if (on) Accent else Muted, fontSize = fontSize, fontWeight = FontWeight.SemiBold, maxLines = 1) }
        }
    }
}

/** A page's own action at the end of its toolbar. [on] is for one that stays on. */
@Composable
internal fun EncoreIconButton(icon: ImageVector, description: String, onClick: () -> Unit, modifier: Modifier = Modifier, on: Boolean = false) {
    val shape = encoreCorner()
    Box(
        modifier.size(48.dp).clip(shape).background(if (on) SurfaceHi else SurfaceColor).border(1.dp, Outline, shape)
            .semantics { if (on) selected = true }
            .clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, contentDescription = description, tint = if (on) Accent else OnBg, modifier = Modifier.size(22.dp)) }
}

/**
 * [EncorePanel] on a phone or a tablet: the same lists in a sheet from the
 * bottom. A drag, a touch outside it or Back closes it; choosing closes one
 * list and keeps several open.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EncoreSheet(title: String, tabs: List<EncorePanelTab>, onClose: () -> Unit, initialTab: Int = 0) {
    var open by rememberSaveable { mutableIntStateOf(initialTab) }
    val tab = open.coerceIn(tabs.indices)
    val choices = tabs[tab].choices.take(128)
    val many = tabs.size > 1
    val menu = rememberRemoteMenu(
        keys = (if (many) tabs.indices.map { "tab:$it" } else emptyList()) + choices.map { "$tab:${it.key}" },
        first = choices.firstOrNull { it.selected }?.let { "$tab:${it.key}" },
        onClose = onClose,
    )
    ModalBottomSheet(
        onDismissRequest = menu::close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = SurfaceColor, contentColor = OnBg,
        // Material's handle is a button of its own, too small for a finger and
        // without a name. The whole sheet can be dragged, so the bar is only drawn.
        dragHandle = null,
    ) {
        Box(Modifier.align(Alignment.CenterHorizontally).padding(vertical = 12.dp).size(36.dp, 4.dp).background(Muted.copy(alpha = 0.6f), CircleShape))
        menu.Window()
        if (many) EncoreSegments(
            tabs.map { it.label }, tab, { open = it }, Modifier.fillMaxWidth().padding(horizontal = 16.dp).padding(bottom = 12.dp),
            item = { index -> menu.action("tab:$index", tabs[index].label) { open = index; RemoteOutcome.Applied } },
        ) else Text(title, color = OnBg, fontSize = 20.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(horizontal = 28.dp).padding(bottom = 10.dp))
        Column(
            Modifier.weight(1f, fill = false).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(bottom = 20.dp).navigationBarsPadding(),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            tabs[tab].header?.invoke()
            choices.forEach { choice ->
                androidx.compose.runtime.key(tab, choice.key) {
                    EncoreSheetRow(
                        choice.label, choice.detail, choice.selected, enabled = choice.enabled,
                        modifier = menu.action("$tab:${choice.key}", choice.label) {
                            if (!choice.enabled) RemoteOutcome.Unavailable else choice.activate().also { if (!many && it == RemoteOutcome.Applied) menu.close() }
                        },
                    ) {
                        menu.physicalInput()
                        if (choice.activate() == RemoteOutcome.Applied && !many) menu.close()
                    }
                }
            }
            if (choices.isEmpty()) tabs[tab].note?.let { Text(it, color = Muted, fontSize = 14.sp, modifier = Modifier.padding(12.dp)) }
            tabs[tab].content?.invoke(Modifier)
        }
    }
}

/** One line of a sheet: what it does or is, more about it, and a tick on the current choice. */
@Composable
internal fun EncoreSheetRow(
    label: String, detail: String?, chosen: Boolean, modifier: Modifier = Modifier,
    enabled: Boolean = true, onClick: () -> Unit,
) = Row(
    modifier.fillMaxWidth().clip(encoreCorner()).background(if (chosen) SurfaceHi else SurfaceColor)
        .semantics(mergeDescendants = true) {
            selected = chosen
            if (!enabled) {
                disabled()
                role = Role.Button
            }
        }
        .then(if (enabled) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier)
        .heightIn(min = 56.dp).padding(horizontal = 12.dp, vertical = 8.dp),
    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
) {
    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
        Text(label, color = if (enabled) OnBg else Muted, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold)
        detail?.let { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 17.sp) }
    }
    if (chosen) Icon(Icons.Filled.Check, contentDescription = null, tint = if (enabled) Accent else Muted, modifier = Modifier.size(22.dp))
}

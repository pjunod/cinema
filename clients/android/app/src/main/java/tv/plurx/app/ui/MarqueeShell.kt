package tv.plurx.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.Velocity
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusRestorer
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import tv.plurx.app.data.TabletNavigation
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.ui.components.MarqueeFocusEdge
import tv.plurx.app.ui.components.MarqueeFocusWhite
import tv.plurx.app.ui.components.marqueeFocusEdge
import tv.plurx.app.ui.components.tvFocusRing

/*
 * Marquee — docs/clients/MARQUEE-DESIGN-CONTRACT.md §4. The chrome is a
 * sibling of the single production NavHost, exactly as Meridian's is: it owns
 * no route, no back stack and no content, and it navigates only through the
 * `selectPrimary` owner MainNav already has. The destination list is the one
 * Meridian projects from the existing routes and feature policy, in the same
 * order, so changing layout never adds, drops or reorders a destination.
 *
 * Containers: phone = floating bottom pill; tablet = navigation rail, which
 * the viewer may have come out only when asked for or trade for a top bar
 * ([TabletNavigation]); Android TV = centred top tab pill inside the 48 dp / 27 dp overscan margins,
 * Settings as a separate trailing control. Colours come from the theme only.
 */

/** Android TV overscan margins, design reference §3 (960×540 dp canvas). */
internal val MarqueeTvSide: Dp = 48.dp
internal val MarqueeTvTop: Dp = 27.dp
private val MarqueeTvPillHeight: Dp = 56.dp
private val MarqueePhonePillHeight: Dp = 64.dp
private val MarqueeRailWidth: Dp = 88.dp
private val MarqueeTopBarHeight: Dp = 56.dp
private val MarqueeTopBarGap: Dp = 8.dp

/** The NavHost's own crossfade between two pages, which the tablet's navigation leaves and returns with. */
private const val PageFadeMillis = 700

/** How much of the window the Marquee chrome takes, so the NavHost can step around it. */
internal data class MarqueeInsets(val start: Dp = 0.dp, val top: Dp = 0.dp, val bottom: Dp = 0.dp)

internal fun marqueeContentInsets(formFactor: FormFactor, tablet: TabletNavigation = TabletNavigation.Rail): MarqueeInsets = when (formFactor) {
    // The pill floats 12 dp above the navigation bar; content scrolls clear of it.
    FormFactor.Compact -> MarqueeInsets(bottom = MarqueePhonePillHeight + 12.dp + 12.dp)
    FormFactor.Expanded -> when (tablet) {
        TabletNavigation.Rail -> MarqueeInsets(start = MarqueeRailWidth)
        // Comes out over the page, so it takes nothing from it.
        TabletNavigation.AutoHide -> MarqueeInsets()
        TabletNavigation.TopBar -> MarqueeInsets(top = MarqueeTopBarGap + MarqueeTopBarHeight + MarqueeTopBarGap)
    }
    FormFactor.Television -> MarqueeInsets(top = MarqueeTvTop + MarqueeTvPillHeight + 12.dp)
}

/**
 * Marquee's own destination order (contract §4: Home · libraries · Live TV ·
 * … · Search · Settings). It holds the same destinations as
 * [meridianDestinations] and only moves Search to sit just before Settings;
 * Meridian's order is untouched.
 */
internal fun marqueeDestinations(destinations: List<MeridianDestination>): List<MeridianDestination> {
    val search = destinations.filter { it.id == "search" }
    val settings = destinations.filter { it.id == "settings" }
    return destinations.filter { it.id != "search" && it.id != "settings" } + search + settings
}

/** The phone pill's four when not everything fits: the contract's most-used destinations. */
private val MarqueePhonePriority = listOf("home", "libraries", "live-tv", "search")

/**
 * What each container shows. TV keeps Settings out of the pill (it is the
 * trailing control). The phone pill shows everything when five or fewer fit;
 * otherwise it shows Home, Libraries, Live TV and Search (topped up in order
 * from the rest, never Settings, when one is absent) and puts the rest,
 * Settings last, behind More, so it never carries more than five tabs.
 */
internal data class MarqueeTabs(val primary: List<MeridianDestination>, val overflow: List<MeridianDestination>, val trailing: MeridianDestination?)

internal fun marqueeTabs(destinations: List<MeridianDestination>, formFactor: FormFactor): MarqueeTabs {
    val settings = destinations.firstOrNull { it.id == "settings" }
    return when (formFactor) {
        FormFactor.Television -> MarqueeTabs(destinations - listOfNotNull(settings).toSet(), emptyList(), settings)
        FormFactor.Expanded -> MarqueeTabs(destinations, emptyList(), null)
        FormFactor.Compact -> if (destinations.size <= 5) MarqueeTabs(destinations, emptyList(), null)
            else {
                val chosen = destinations.filter { it.id in MarqueePhonePriority }.toMutableSet()
                destinations.filter { it !in chosen && it != settings }.take(4 - chosen.size.coerceAtMost(4)).forEach { chosen += it }
                MarqueeTabs(destinations.filter { it in chosen }, destinations.filter { it !in chosen }, null)
            }
    }
}

/** Where a top bar [offset] pixels out of place (0 in place, -[room] tucked away) is after the page scrolls by [dy]. */
internal fun tuckedBy(offset: Float, dy: Float, room: Float): Float = (offset + dy).coerceIn(-room, 0f)

/**
 * What a tablet's navigation is doing when it is not a fixed rail: whether
 * the auto-hide rail is out, and how far the top bar has tucked away. The top
 * bar follows the page's own scrolling, as a collapsing toolbar does: it
 * takes the scroll it needs to leave or return, so the page under it moves
 * with the finger throughout.
 */
@Stable
internal class TabletChrome {
    var railOpen by mutableStateOf(false)

    /** The room the top bar takes from a page, in pixels. Zero without a top bar, which makes the rest of this inert. */
    var barRoom by mutableFloatStateOf(0f)
    private var barOffset by mutableFloatStateOf(0f)

    /** Whether the page has scrolled under the finger now down, which is what moves the bar. */
    private var scrolled = false

    /** 1 with the bar in place, 0 with it tucked away. */
    val barShown: Float get() = if (barRoom > 0f) 1f + barOffset.coerceIn(-barRoom, 0f) / barRoom else 1f

    val scroll = object : NestedScrollConnection {
        override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
            scrolled = true
            val was = barOffset.coerceIn(-barRoom, 0f)
            barOffset = tuckedBy(was, available.y, barRoom)
            return Offset(0f, barOffset - was)
        }

        // A drag that ends with the bar part way goes on to the nearer end.
        override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
            val at = barOffset.coerceIn(-barRoom, 0f)
            if (at != 0f && at != -barRoom) animate(at, if (at < -barRoom / 2) -barRoom else 0f) { value, _ -> barOffset = value }
            return Velocity.Zero
        }
    }

    /**
     * Watches the page's touches without taking them. A page with nothing to
     * scroll (an empty search, an error) has no scroll to bring a tucked bar
     * back with, so a pull down on it does.
     */
    val pull: suspend PointerInputScope.() -> Unit = {
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            scrolled = false
            var pulled = 0f
            do {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                pulled += event.changes.firstOrNull()?.positionChange()?.y ?: 0f
            } while (event.changes.any { it.pressed })
            if (!scrolled && pulled > viewConfiguration.touchSlop) barOffset = 0f
        }
    }

    /** A new page starts with the bar in place and the rail away. */
    fun rest() {
        railOpen = false
        barOffset = 0f
    }
}

@Composable
internal fun MarqueeChrome(
    /** Whether the page on screen is one the navigation belongs to: false in a layout without it, and on a player. */
    enabled: Boolean,
    formFactor: FormFactor,
    selected: String,
    destinations: List<MeridianDestination>,
    onSelect: (MeridianDestination) -> Unit,
    focus: ShellFocus = remember { ShellFocus() },
    tabs: MarqueeTabs = marqueeTabs(marqueeDestinations(destinations), formFactor),
    icon: (String) -> ImageVector = ::meridianIcon,
    /** Encore's phone bar: its pages run behind it and fade into it, and it stays, no wider than a thumb reaches, on a phone on its side. */
    fade: Boolean = false,
    /** A page has gone full screen where it stands (ImmersiveChrome), which takes the navigation away at once. */
    immersive: Boolean = false,
    navigation: TabletNavigation = TabletNavigation.Rail,
    tablet: TabletChrome = remember { TabletChrome() },
) {
    if (formFactor == FormFactor.Expanded) {
        // A player is a page of the same NavHost and fades in over the whole
        // window, so the navigation fades with the page it belongs to instead
        // of vanishing under it. Full screen in place moves no page: a cut.
        // While it fades it is a picture of itself: a touch there is the player's.
        AnimatedVisibility(enabled, enter = fadeIn(tween(PageFadeMillis)), exit = fadeOut(tween(PageFadeMillis))) {
            if (!immersive) when (navigation) {
                TabletNavigation.Rail -> MarqueeRail(tabs, selected, icon, live = enabled, onSelect = onSelect)
                TabletNavigation.AutoHide -> if (enabled) MarqueeRailDrawer(tablet, tabs, selected, icon, onSelect)
                TabletNavigation.TopBar -> MarqueeTopBar(tablet, tabs, selected, live = enabled, onSelect = onSelect)
            }
        }
        return
    }
    if (!enabled || immersive) return
    when (formFactor) {
        FormFactor.Compact -> MarqueePhoneBar(tabs, selected, icon, fade, onSelect)
        FormFactor.Expanded -> Unit
        FormFactor.Television -> MarqueeTvTabs(tabs, selected, focus, onSelect)
    }
}

/* Phone: a floating pill; the selected tab sits on `raised` in accent-text. */
@Composable
private fun MarqueePhoneBar(tabs: MarqueeTabs, selected: String, icon: (String) -> ImageVector, fade: Boolean, onSelect: (MeridianDestination) -> Unit) {
    var more by rememberSaveable { mutableStateOf(false) }
    Box(Modifier.fillMaxSize()) {
        if (fade) Box(
            Modifier.align(Alignment.BottomCenter).fillMaxWidth()
                .background(androidx.compose.ui.graphics.Brush.verticalGradient(0f to Bg.copy(alpha = 0f), 0.45f to Bg.copy(alpha = 0.8f), 0.75f to Bg))
                .navigationBarsPadding().height(MarqueePhonePillHeight + 12.dp + 48.dp),
        )
        Row(
            Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(start = 16.dp, end = 16.dp, bottom = 12.dp)
                .then(if (fade) Modifier.widthIn(max = 560.dp) else Modifier)
                .fillMaxWidth()
                .shadow(12.dp, CircleShape)
                .background(SurfaceColor, CircleShape)
                .border(1.dp, Outline, CircleShape)
                .padding(4.dp)
                .height(MarqueePhonePillHeight - 8.dp)
                .testTag("marquee-tabbar"),
        ) {
            tabs.primary.forEach { destination ->
                MarqueePhoneTab(destination.label, icon(destination.id), selected == destination.id) { onSelect(destination) }
            }
            if (tabs.overflow.isNotEmpty()) {
                val active = tabs.overflow.any { it.id == selected }
                MarqueePhoneTab("More", Icons.Filled.MoreHoriz, active) { more = true }
            }
        }
    }
    if (more) {
        MarqueeOverflowSheet(tabs.overflow, selected, icon, onDismiss = { more = false }) { more = false; onSelect(it) }
    }
}

@Composable
private fun androidx.compose.foundation.layout.RowScope.MarqueePhoneTab(label: String, icon: ImageVector, active: Boolean, onClick: () -> Unit) {
    Column(
        Modifier
            .weight(1f)
            .fillMaxHeight()
            .background(if (active) SurfaceHi else androidx.compose.ui.graphics.Color.Transparent, CircleShape)
            .selectable(selected = active, role = Role.Tab, onClick = onClick),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        val ink = if (active) Accent else Muted
        Icon(icon, contentDescription = null, tint = ink, modifier = Modifier.size(22.dp))
        Text(label, color = ink, style = MaterialTheme.typography.labelMedium, fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** The phone's remaining destinations, as a dismissible dialog with focus moved into it. */
@Composable
private fun MarqueeOverflowSheet(destinations: List<MeridianDestination>, selected: String, icon: (String) -> ImageVector, onDismiss: () -> Unit, onSelect: (MeridianDestination) -> Unit) {
    androidx.compose.ui.window.Dialog(onDismissRequest = onDismiss) {
        val first = remember { FocusRequester() }
        tv.plurx.app.ui.components.RequestInitialFocus(first)
        Surface(shape = MaterialTheme.shapes.extraLarge, color = MaterialTheme.colorScheme.surface) {
            Column(Modifier.padding(16.dp).widthIn(min = 260.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text("More", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(8.dp))
                destinations.forEachIndexed { index, destination ->
                    val active = selected == destination.id
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp)
                            .then(if (index == 0) Modifier.focusRequester(first) else Modifier)
                            .background(if (active) SurfaceHi else androidx.compose.ui.graphics.Color.Transparent, MaterialTheme.shapes.medium)
                            .selectable(selected = active, role = Role.Tab) { onSelect(destination) }
                            .padding(horizontal = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Icon(icon(destination.id), null, tint = if (active) Accent else Muted)
                        Text(destination.label, color = if (active) Accent else OnBg)
                    }
                }
            }
        }
    }
}

/* Tablet: a navigation rail (design reference §3, Tablet). */
@Composable
private fun MarqueeRail(tabs: MarqueeTabs, selected: String, icon: (String) -> ImageVector, live: Boolean = true, onSelect: (MeridianDestination) -> Unit) {
    Column(
        Modifier
            .width(MarqueeRailWidth)
            .fillMaxHeight()
            .background(SurfaceColor)
            .statusBarsPadding()
            .navigationBarsPadding()
            .verticalScroll(rememberScrollState(), enabled = live)
            .padding(vertical = 12.dp)
            .testTag("marquee-rail"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        MarqueeWordmark(compact = true)
        Spacer(Modifier.height(12.dp))
        tabs.primary.forEach { destination ->
            val active = selected == destination.id
            Column(
                Modifier
                    .width(MarqueeRailWidth - 8.dp)
                    .heightIn(min = 56.dp)
                    .selectable(selected = active, enabled = live, role = Role.Tab) { onSelect(destination) }
                    .tvFocusRing(CircleShape)
                    .padding(vertical = 4.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Box(
                    Modifier.width(56.dp).height(32.dp).background(if (active) SurfaceHi else androidx.compose.ui.graphics.Color.Transparent, CircleShape),
                    contentAlignment = Alignment.Center,
                ) { Icon(icon(destination.id), null, tint = if (active) Accent else Muted) }
                Text(destination.label, color = if (active) Accent else Muted, style = MaterialTheme.typography.labelMedium, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
            }
        }
    }
}

/**
 * Tablet, auto-hide: the same rail, kept off the page until asked for. The
 * system owns swipes from the screen's edge (they are Back), and lends an app
 * at most 200 dp of each edge, so the rail answers a swipe or a tap on that
 * much of it, marked by a handle. It leaves on a destination, a tap outside
 * it, or Back.
 */
@Composable
private fun MarqueeRailDrawer(tablet: TabletChrome, tabs: MarqueeTabs, selected: String, icon: (String) -> ImageVector, onSelect: (MeridianDestination) -> Unit) {
    val towardPage = if (LocalLayoutDirection.current == LayoutDirection.Rtl) -1 else 1
    // Registered as the rail comes out, so it is the newest Back and comes before the page's own.
    if (tablet.railOpen) BackHandler { tablet.railOpen = false }
    Box(Modifier.fillMaxSize()) {
        AnimatedVisibility(tablet.railOpen, enter = fadeIn(), exit = fadeOut()) {
            Box(
                Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.5f))
                    .clickable(interactionSource = null, indication = null, onClickLabel = "Hide navigation") { tablet.railOpen = false }
                    .testTag("marquee-rail-scrim"),
            )
        }
        AnimatedVisibility(
            tablet.railOpen,
            enter = slideInHorizontally { -it * towardPage },
            exit = slideOutHorizontally { -it * towardPage },
        ) {
            MarqueeRail(tabs, selected, icon, onSelect = { tablet.railOpen = false; onSelect(it) })
        }
        if (!tablet.railOpen) Box(
            Modifier
                .align(Alignment.CenterStart)
                .width(20.dp)
                .height(200.dp)
                .systemGestureExclusion()
                .pointerInput(towardPage) { detectHorizontalDragGestures { _, dx -> if (dx * towardPage > 0f) tablet.railOpen = true } }
                .clickable(interactionSource = null, indication = null, onClickLabel = "Show navigation", role = Role.Button) { tablet.railOpen = true }
                .semantics { contentDescription = "Navigation" }
                .testTag("marquee-rail-handle"),
            contentAlignment = Alignment.CenterStart,
        ) {
            Box(Modifier.width(5.dp).height(56.dp).background(Muted, RoundedCornerShape(topEnd = 3.dp, bottomEnd = 3.dp)))
        }
    }
}

/**
 * Tablet, top bar: every destination in one floating pill under the status
 * bar. It slides out of the window as [TabletChrome.barShown] falls; a tablet
 * held upright may be too narrow for all of it, so it scrolls and keeps the
 * current destination in view.
 */
@Composable
private fun MarqueeTopBar(tablet: TabletChrome, tabs: MarqueeTabs, selected: String, live: Boolean = true, onSelect: (MeridianDestination) -> Unit) {
    Box(
        Modifier
            .fillMaxWidth()
            .graphicsLayer { translationY = -(1f - tablet.barShown) * size.height }
            .statusBarsPadding()
            .padding(horizontal = 16.dp, vertical = MarqueeTopBarGap),
        contentAlignment = Alignment.TopCenter,
    ) {
        Row(
            Modifier
                .shadow(12.dp, CircleShape)
                .background(SurfaceColor, CircleShape)
                .border(1.dp, Outline, CircleShape)
                .padding(4.dp)
                .height(MarqueeTopBarHeight - 8.dp)
                .horizontalScroll(rememberScrollState(), enabled = live)
                .testTag("marquee-topbar"),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            tabs.primary.forEach { destination ->
                val active = selected == destination.id
                val inView = remember { BringIntoViewRequester() }
                LaunchedEffect(active) { if (active) inView.bringIntoView() }
                Box(
                    Modifier
                        .fillMaxHeight()
                        .bringIntoViewRequester(inView)
                        .clip(CircleShape)
                        .background(if (active) SurfaceHi else Color.Transparent)
                        .selectable(selected = active, enabled = live, role = Role.Tab) { onSelect(destination) }
                        .tvFocusRing(CircleShape)
                        .padding(horizontal = 16.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(destination.label, color = if (active) Accent else Muted, style = MaterialTheme.typography.labelLarge, maxLines = 1)
                }
            }
        }
    }
}

/** Where Back enters the bar: the current destination, or the first tab when that has none here. */
internal fun tvFocusHolder(tabs: MarqueeTabs, selected: String): String? =
    (tabs.primary + listOfNotNull(tabs.trailing)).firstOrNull { it.id == selected }?.id ?: tabs.primary.firstOrNull()?.id

/*
 * Android TV top tab pill — focus map (design reference §3, rules 1–8):
 *
 *   [wordmark]      ( Home | Libraries | … | Live TV | … | Search )      (⚙ Settings)
 *   ─────────────────────────── screen content ───────────────────────────
 *
 * - Default focus belongs to the screen below (its primary action or first
 *   row's first item); the pill never takes focus on arrival.
 * - Up from the top of any screen enters the pill on the selected tab
 *   (focusRestorer falls back to it; afterwards it restores the last tab).
 * - Left/Right walk the tabs; Right from the last tab reaches Settings;
 *   Left from Settings returns to the last tab. The pill scrolls the focused
 *   tab fully into view.
 * - Down from any tab or Settings returns to the screen below.
 * - Select opens the destination; focus alone never navigates.
 * - Back leaves the page while one is open; from a tab's first page it comes
 *   here, to the current destination, and from here it goes Home. Only Home
 *   leaves the app ([ShellFocus], MainNav's `back`), so the pill is no trap.
 * - Focus is a white (text-colour) fill with background-colour ink, scale
 *   1.05 and a shadow; selection is `raised` with accent-text. Amber never
 *   marks focus.
 */
@Composable
private fun MarqueeTvTabs(tabs: MarqueeTabs, selected: String, focus: ShellFocus, onSelect: (MeridianDestination) -> Unit) {
    val selectedTab = remember { FocusRequester() }
    val holder = tvFocusHolder(tabs, selected)
    androidx.compose.runtime.DisposableEffect(focus) { onDispose { focus.focused = false } }
    Row(
        Modifier
            .fillMaxWidth()
            .padding(start = MarqueeTvSide, end = MarqueeTvSide, top = MarqueeTvTop)
            .height(MarqueeTvPillHeight)
            .onFocusChanged { focus.focused = it.hasFocus }
            .testTag("marquee-tv-tabs"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(140.dp)) { MarqueeWordmark(compact = false) }
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            Row(
                Modifier
                    .background(SurfaceColor, CircleShape)
                    .border(1.dp, Outline, CircleShape)
                    .padding(4.dp)
                    .focusRestorer(selectedTab)
                    .focusGroup()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                tabs.primary.forEach { destination ->
                    val active = destination.id == selected
                    MarqueeTvTab(
                        label = destination.label,
                        active = active,
                        modifier = Modifier
                            .focusProperties { down = focus.page }
                            .then(if (active) Modifier.focusRequester(selectedTab) else Modifier)
                            .then(if (destination.id == holder) Modifier.focusRequester(focus.selected) else Modifier),
                    ) { onSelect(destination) }
                }
            }
        }
        Box(Modifier.width(140.dp), contentAlignment = Alignment.CenterEnd) {
            tabs.trailing?.let { settings ->
                MarqueeTvSettings(
                    active = selected == settings.id,
                    modifier = Modifier.focusProperties { down = focus.page }.then(if (settings.id == holder) Modifier.focusRequester(focus.selected) else Modifier),
                ) { onSelect(settings) }
            }
        }
    }
}

@Composable
private fun MarqueeTvTab(label: String, active: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    val fill = when {
        focused -> MarqueeFocusWhite
        active -> SurfaceHi
        else -> androidx.compose.ui.graphics.Color.Transparent
    }
    val ink = when {
        focused -> MarqueeFocusEdge
        active -> Accent
        else -> Muted
    }
    Box(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .zIndex(if (focused) 1f else 0f)
            .scale(if (focused) 1.05f else 1f)
            .shadow(if (focused) 10.dp else 0.dp, CircleShape)
            .then(if (focused) Modifier.marqueeFocusEdge(CircleShape) else Modifier)
            .background(fill, CircleShape)
            .selectable(selected = active, role = Role.Tab, onClick = onClick)
            .heightIn(min = 48.dp)
            .padding(horizontal = 20.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, color = ink, style = MaterialTheme.typography.titleMedium, fontWeight = if (active || focused) FontWeight.SemiBold else FontWeight.Medium, maxLines = 1)
    }
}

@Composable
private fun MarqueeTvSettings(active: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .size(48.dp)
            .onFocusChanged { focused = it.isFocused }
            .scale(if (focused) 1.05f else 1f)
            .shadow(if (focused) 10.dp else 0.dp, CircleShape)
            .then(if (focused) Modifier.marqueeFocusEdge(CircleShape) else Modifier)
            .background(if (focused) MarqueeFocusWhite else if (active) SurfaceHi else SurfaceColor, CircleShape)
            .border(BorderStroke(1.dp, Outline), CircleShape)
            .selectable(selected = active, role = Role.Tab, onClick = onClick)
            .testTag("marquee-tv-settings"),
        contentAlignment = Alignment.Center,
    ) {
        Icon(meridianIcon("settings"), contentDescription = "Settings", tint = if (focused) MarqueeFocusEdge else if (active) Accent else Muted)
    }
}

@Composable
private fun MarqueeWordmark(compact: Boolean) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Box(Modifier.size(if (compact) 8.dp else 10.dp).background(Accent, CircleShape))
        if (!compact) Text("cinema", color = OnBg, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold)
    }
}

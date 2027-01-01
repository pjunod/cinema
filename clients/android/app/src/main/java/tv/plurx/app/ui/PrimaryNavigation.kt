package tv.plurx.app.ui

import android.annotation.SuppressLint
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.focus.FocusRequester
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.NavGraph

/**
 * The primary destination a route belongs to, or null for a page inside one.
 * `live-tv?channel={channel}` and `library-channels?…` count as their tab.
 */
internal fun primaryOf(route: String?, primaries: Collection<String>): String? =
    route?.let { r -> primaries.firstOrNull { r == it || r.startsWith("$it?") } }

/**
 * Moves the shell to [target], deciding from the controller's back stack
 * rather than from a separately remembered selection.
 *
 * - Pressing a tab whose page is already on the stack returns to that page
 *   without rebuilding it: Live TV opened from Home keeps playing, and
 *   Home → Settings (Standard pushes Settings over Home, and switching layout
 *   in Settings keeps it) goes back to Home. Before, pressing Home restored
 *   [home, settings] and Settings stayed on screen.
 * - Pressing any other tab restores that tab's saved pages, but never leaves
 *   another primary on top of the tab's own root.
 * - A page opened over [within], as one of its views, is still that tab's: the
 *   page's own tab opens it anew, at the root of its own.
 */
internal fun NavController.navigatePrimary(target: String, primaries: Collection<String>, within: String? = null) {
    val viewer = graph.startDestinationId

    val open = pages()
    val at = open.indexOfLast { primaryOf(it.destination.route, primaries) == target }
    val borrowed = within != null && target != within && open.take(at.coerceAtLeast(0)).any { primaryOf(it.destination.route, listOf(within)) != null }
    open.getOrNull(at)?.takeUnless { borrowed }?.let { shown ->
        if (pages().last() !== shown) popBackStack(shown.destination.id, inclusive = false)
        return
    }
    navigate(target) {
        popUpTo(viewer) { saveState = true }
        launchSingleTop = true
        restoreState = true
    }
    val root = pages().firstOrNull() ?: return
    val above = pages().drop(1).any { primaryOf(it.destination.route, primaries) != null }
    if (above) popBackStack(root.destination.id, inclusive = false)
}

/** The viewer's pages, bottom first. */
// currentBackStack is the only public read of the whole stack and is marked
// @RestrictTo(LIBRARY_GROUP) in navigation 2.9.8; there is no unrestricted equivalent.
@SuppressLint("RestrictedApi")
private fun NavController.pages(): List<NavBackStackEntry> = currentBackStack.value
    .dropWhile { it.destination.id != graph.startDestinationId }
    .drop(1)
    .filter { it.destination !is NavGraph }

/**
 * Shows a view that is a page of its own, such as Live TV's Channels: returns
 * to it if it is already under the current page, else opens it over that page,
 * so that Back goes to the view before it.
 */
internal fun NavController.openView(route: String) {
    val shown = pages().lastOrNull { primaryOf(it.destination.route, listOf(route)) != null }
    if (shown == null) navigate(route) else if (shown !== pages().last()) popBackStack(shown.destination.id, inclusive = false)
}

/** Whether the page on screen was opened from [route], or from something opened there. */
internal fun NavController.isOver(route: String): Boolean = pages().dropLast(1).any { primaryOf(it.destination.route, listOf(route)) != null }

/** Whether nothing lies under [entry], so popping it would leave the app. */
internal fun NavController.isTabRoot(entry: NavBackStackEntry): Boolean = pages().firstOrNull()?.id == entry.id

/**
 * Back from a tab root, once it has left the page: to Home's own first page,
 * whatever was open over it when the viewer left. False on Home itself, the
 * one page Back leaves the app from (ENCORE-DESIGN-CONTRACT.md §4.2).
 *
 * A tab press replaces the pages of the tab before it, so a root has nothing
 * under it. Leaving Back to the controller there closed the app from every
 * tab, and made the arrow each page drew a control that did nothing.
 */
internal fun NavController.backToHome(primaries: Collection<String>): Boolean {
    if (currentDestination?.route == HOME_ROUTE) return false
    navigatePrimary(HOME_ROUTE, primaries)
    popBackStack(HOME_ROUTE, inclusive = false)
    return true
}

/**
 * Auto-play and "next episode": [playerRoute] takes the place of [player],
 * and [nextItemId]'s page the place of the finished episode's page if the
 * player was opened from it. Pushing them instead left one page per episode
 * for Back to walk through, because the old "pop to Home" found no Home under
 * any other tab.
 */
internal fun NavController.playNextFrom(player: NavBackStackEntry, nextItemId: Long, playerRoute: String) {
    // A finished player still on its way out must not move the page over it.
    if (currentBackStackEntry?.id != player.id) return
    val finished = player.arguments?.getLong("itemId")
    val page = previousBackStackEntry?.takeIf {
        it.destination.route == DETAIL_ROUTE && it.arguments?.getLong("id") == finished
    }
    navigate("detail/$nextItemId") { popUpTo((page ?: player).destination.id) { inclusive = true } }
    navigate(playerRoute)
}

/** Cancel autoplay back to the existing show, or replace just the finished episode. */
internal fun NavController.returnToSeriesFrom(player: NavBackStackEntry, show: Long) {
    if (currentBackStackEntry?.id != player.id) return
    val finished = player.arguments?.getLong("itemId")
    val episode = previousBackStackEntry?.takeIf {
        it.destination.route == DETAIL_ROUTE && it.arguments?.getLong("id") == finished
    }
    val parent = pages().dropLast(if (episode == null) 1 else 2).lastOrNull()
    if (parent?.destination?.route == DETAIL_ROUTE && parent.arguments?.getLong("id") == show) {
        popBackStack("detail/$show", inclusive = false)
    } else {
        navigate("detail/$show") { popUpTo((episode ?: player).destination.id) { inclusive = true } }
    }
}

internal const val DETAIL_ROUTE = "detail/{id}"
internal const val HOME_ROUTE = "home"

/** Whether the layout draws navigation of its own; Standard opens everything from Home. */
internal val LocalShellTabs = staticCompositionLocalOf { false }

/**
 * True for a page with nothing under it: one opened from the shell's own
 * navigation ([LocalShellTabs]). It draws no Back control, and its arrival focus goes to its
 * first real control. Back itself still works there (see [backToHome]).
 */
internal val LocalTabRoot = staticCompositionLocalOf { false }

/**
 * The shell's navigation as a television's Back reaches it. The chrome
 * attaches [selected] to the current destination and reports [focused]; Back
 * from a tab root stops there once before it goes Home.
 */
@Stable
internal class ShellFocus {
    val selected = FocusRequester()
    var focused by mutableStateOf(false)

    /**
     * Where Down from the chrome goes, when the page lies under it: Encore's
     * page is one focus group from the top of the screen, which a search for
     * something below the chrome does not find.
     */
    var page by mutableStateOf(FocusRequester.Default)

    /** Moves focus into the chrome. False when it is already there, or no chrome is on screen. */
    fun take(): Boolean = !focused && runCatching { selected.requestFocus() }.getOrDefault(false)
}

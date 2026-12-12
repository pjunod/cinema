package tv.plurx.app.ui

import android.annotation.SuppressLint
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
 */
// currentBackStack is the only public read of the whole stack and is marked
// @RestrictTo(LIBRARY_GROUP) in navigation 2.9.8; there is no unrestricted equivalent.
@SuppressLint("RestrictedApi")
internal fun NavController.navigatePrimary(target: String, primaries: Collection<String>) {
    val viewer = graph.startDestinationId
    fun pages(): List<NavBackStackEntry> = currentBackStack.value
        .dropWhile { it.destination.id != viewer }
        .drop(1)
        .filter { it.destination !is NavGraph }

    pages().lastOrNull { primaryOf(it.destination.route, primaries) == target }?.let { shown ->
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

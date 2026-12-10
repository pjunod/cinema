package tv.plurx.app.ui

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
 * - Pressing the tab whose branch is showing returns to that tab's first page.
 * - Pressing another tab restores that tab's saved pages, as before.
 * - A tab never shows another primary on top of its own root: a stack such as
 *   Home → Settings (Standard pushes Settings over Home, and switching layout
 *   in Settings keeps it) is cut back to the tab that was pressed. Otherwise
 *   pressing Home restored [home, settings] and Settings stayed on screen.
 */
internal fun NavController.navigatePrimary(target: String, primaries: Collection<String>) {
    val viewer = graph.startDestinationId
    fun branchRoot(): NavBackStackEntry? = currentBackStack.value
        .dropWhile { it.destination.id != viewer }
        .drop(1)
        .firstOrNull { it.destination !is NavGraph }

    if (primaryOf(branchRoot()?.destination?.route, primaries) != target) {
        navigate(target) {
            popUpTo(viewer) { saveState = true }
            launchSingleTop = true
            restoreState = true
        }
        val top = primaryOf(currentDestination?.route, primaries)
        if (top == null || top == target) return
    }
    val root = branchRoot() ?: return
    if (currentDestination?.id != root.destination.id) popBackStack(root.destination.id, inclusive = false)
}

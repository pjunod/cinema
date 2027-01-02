package tv.plurx.app.ui

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Movie
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material.icons.filled.Subscriptions
import androidx.compose.material.icons.filled.Tv
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import tv.plurx.app.data.Features
import tv.plurx.app.data.Library

/*
 * Encore's navigation — docs/clients/ENCORE-DESIGN-CONTRACT.md §4.1. It draws
 * Marquee's containers (MarqueeShell.kt) and decides three things itself:
 * which destinations they hold, which container a device gets, and that a
 * phone's pages run behind the bar. Routes, back stack and screens are the
 * shared ones.
 */

internal const val MOVIES_ROUTE = "movies"
internal const val SHOWS_ROUTE = "shows"

private val MovieKinds = setOf("movie", "movies")
private val ShowKinds = setOf("show", "shows")

/** The library the Movies or Shows tab opens, or null for any other route. */
internal fun libraryOfTab(route: String, libraries: List<Library>): Library? = when (route) {
    MOVIES_ROUTE -> libraries.firstOrNull { it.kind in MovieKinds }
    SHOWS_ROUTE -> libraries.firstOrNull { it.kind in ShowKinds }
    else -> null
}

/**
 * A television's Movies and Shows stand for the server's one movie library
 * and one show library. Anything else (a second one, another kind, a shared
 * library, or no answer yet) needs the Libraries page.
 */
private fun libraryTabs(libraries: List<Library>, sharedLibrary: Boolean): List<MeridianDestination> {
    val movies = libraries.count { it.kind in MovieKinds }
    val shows = libraries.count { it.kind in ShowKinds }
    if (libraries.isEmpty() || sharedLibrary || movies > 1 || shows > 1 || movies + shows < libraries.size) {
        return listOf(MeridianDestination("libraries", "Libraries", "libraries"))
    }
    return listOfNotNull(
        MeridianDestination("movies", "Movies", MOVIES_ROUTE).takeIf { movies == 1 },
        MeridianDestination("shows", "Shows", SHOWS_ROUTE).takeIf { shows == 1 },
    )
}

/**
 * Every destination of Encore's navigation, in order. On a television
 * Recordings and Channels are views in Live TV's switcher; if the server has
 * those without Live TV, the first of them takes Live TV's place so that they
 * can still be reached. Shared libraries are opened from the Libraries page.
 */
internal fun encoreDestinations(features: Features, libraries: List<Library>, sharedLibrary: Boolean, television: Boolean): List<MeridianDestination> = buildList {
    val live = MeridianDestination("live-tv", "Live TV", "live-tv")
    val recordings = MeridianDestination("recordings", "Recordings", "recordings")
    val channels = MeridianDestination("library-channels", "Channels", "library-channels")
    add(MeridianDestination("home", "Home", HOME_ROUTE))
    if (television) {
        addAll(libraryTabs(libraries, sharedLibrary))
        listOfNotNull(live.takeIf { features.live_tv }, recordings.takeIf { features.recordings }, channels.takeIf { features.library_channels })
            .firstOrNull()?.let(::add)
    } else {
        add(MeridianDestination("libraries", "Libraries", "libraries"))
        if (features.live_tv) add(live)
        if (features.recordings) add(recordings)
        if (features.library_channels) add(channels)
    }
    add(MeridianDestination("search", "Search", "search"))
    if (!television) add(MeridianDestination("downloads", "Downloads", "downloads"))
    add(MeridianDestination("settings", "Settings", "settings"))
}

/** The phone's fixed tabs; everything else is behind More, whatever would fit. */
private val EncorePhoneTabs = setOf("home", "libraries", "live-tv", "search")

internal fun encoreTabs(destinations: List<MeridianDestination>, container: FormFactor): MarqueeTabs = when (container) {
    FormFactor.Compact -> destinations.partition { it.id in EncorePhoneTabs }.let { (tabs, more) -> MarqueeTabs(tabs, more, null) }
    else -> marqueeTabs(destinations, container)
}

/**
 * The tab a page without its own tab belongs to: a page that was a tab before
 * a layout or library change, or a view inside Live TV. A view opened from
 * Live TV's own switcher stays inside it ([overLiveTv]), whether or not it is
 * also a destination here (contract §4.1).
 */
internal fun encoreTabOf(route: String?, destinations: List<MeridianDestination>, overLiveTv: Boolean = false): MeridianDestination? {
    val views = listOf("live-tv", "recordings", "library-channels")
    if (overLiveTv && primaryOf(route, views) != null) destinations.firstOrNull { it.id == "live-tv" }?.let { return it }
    val own = primaryOf(route, destinations.map { it.route })
    destinations.firstOrNull { it.route == own }?.let { return it }
    val libraries = listOf("libraries", "shared-libraries", MOVIES_ROUTE, SHOWS_ROUTE)
    return when {
        primaryOf(route, views) != null -> destinations.firstOrNull { it.id in views }
        primaryOf(route, libraries) != null -> destinations.firstOrNull { it.id == "libraries" }
        else -> null
    }
}

/** A distinct icon for each destination (AND-28). */
internal fun encoreIcon(id: String): ImageVector = when (id) {
    "movies" -> Icons.Filled.Movie
    "shows" -> Icons.Filled.Tv
    "recordings" -> Icons.Filled.RadioButtonChecked
    "library-channels" -> Icons.Filled.Subscriptions
    else -> meridianIcon(id)
}

/**
 * Which container the device gets. A phone keeps its bar when it is turned
 * sideways (AND-17), so this asks how small the window's smaller side is;
 * [currentFormFactor] asks how wide it is now, and still lays out the pages.
 */
@Composable
@ReadOnlyComposable
internal fun encoreContainer(): FormFactor {
    val form = currentFormFactor()
    return if (form == FormFactor.Expanded && LocalConfiguration.current.smallestScreenWidthDp < 600) FormFactor.Compact else form
}

/** Whether this layout draws a tablet's navigation here, which the viewer may then place ([tv.plurx.app.data.TabletNavigation]). */
@Composable
@ReadOnlyComposable
internal fun tabletNavigationOffered(layout: tv.plurx.app.data.ViewerLayout): Boolean = when (layout) {
    tv.plurx.app.data.ViewerLayout.Encore -> encoreContainer() == FormFactor.Expanded
    tv.plurx.app.data.ViewerLayout.Marquee -> currentFormFactor() == FormFactor.Expanded
    else -> false
}

/**
 * How much of a page the shell's navigation covers. Zero unless the page asked
 * to run behind it (`ViewerPage`); such a page keeps its last row clear by
 * adding [MarqueeInsets.bottom] to the end of its list, and its first control
 * clear by adding [MarqueeInsets.top] above it.
 */
internal val LocalShellInsets = staticCompositionLocalOf { MarqueeInsets() }

/** Live TV's four views, in the switcher's order. */
enum class LiveTvView(val label: String) { OnNow("On now"), Guide("Guide"), Recordings("Recordings"), Channels("Channels") }

internal fun liveTvViews(features: Features, rail: Boolean = false): List<LiveTvView> = buildList {
    if (features.live_tv) { add(LiveTvView.OnNow); add(LiveTvView.Guide) }
    if (rail) return@buildList
    if (features.recordings) add(LiveTvView.Recordings)
    if (features.library_channels) add(LiveTvView.Channels)
}

/**
 * Live TV's views as one switcher across the pages that hold them: Live TV
 * itself for the first three, and the Channels page. Provided in Encore; null
 * in the other layouts.
 */
internal class LiveTvSwitcher(
    val views: List<LiveTvView>,
    // The tablet rail owns the Recordings route even when recording is supported.
    val recordingsEnabled: Boolean = LiveTvView.Recordings in views,
    val onView: (LiveTvView) -> Unit,
)

internal val LocalLiveTvSwitcher = staticCompositionLocalOf<LiveTvSwitcher?> { null }

package tv.plurx.app.ui

import android.app.Application
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.ViewModelStore
import androidx.navigation.NavHostController
import androidx.navigation.NavType
import androidx.navigation.navArgument
import androidx.navigation.compose.ComposeNavigator
import androidx.navigation.compose.composable
import androidx.navigation.createGraph
import androidx.navigation.navigation
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** The shell's tab presses, against a controller shaped like MainActivity's graph. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class PrimaryNavigationTest {
    private val primaries = listOf("home", "libraries", "live-tv", "search", "shared-libraries", "settings")

    private fun controller(): NavHostController {
        val owner = object : LifecycleOwner {
            val registry = LifecycleRegistry.createUnsafe(this).apply { currentState = Lifecycle.State.RESUMED }
            override val lifecycle: Lifecycle get() = registry
        }
        return NavHostController(RuntimeEnvironment.getApplication()).apply {
            navigatorProvider.addNavigator(ComposeNavigator())
            setLifecycleOwner(owner)
            setViewModelStore(ViewModelStore())
            graph = createGraph(startDestination = "viewer") {
                navigation(startDestination = "home", route = "viewer") {
                    (primaries + listOf("sharing-settings", "live-tv-settings", "remote-devices", "detail")).forEach { composable(it) {} }
                    composable(DETAIL_ROUTE, listOf(navArgument("id") { type = NavType.LongType })) {}
                    composable("player/{itemId}", listOf(navArgument("itemId") { type = NavType.LongType })) {}
                }
            }
        }
    }

    private val NavHostController.route get() = currentDestination?.route

    @Test
    fun homeLeavesSettingsThatWasOpenedOverHome() {
        // Standard opens Settings on top of Home; switching layout there keeps that stack.
        val nav = controller()
        nav.navigate("settings")
        nav.navigatePrimary("home", primaries)
        assertEquals("home", nav.route)
        nav.navigatePrimary("home", primaries)
        assertEquals("home", nav.route)
    }

    @Test
    fun homeStillWinsAfterVisitingAnotherTab() {
        val nav = controller()
        nav.navigate("settings")
        nav.navigatePrimary("libraries", primaries)
        assertEquals("libraries", nav.route)
        nav.navigatePrimary("home", primaries)
        assertEquals("home", nav.route)
    }

    @Test
    fun aTabKeepsItsOwnPagesAcrossTabSwitches() {
        listOf("sharing-settings", "live-tv-settings", "remote-devices").forEach { page ->
            val nav = controller()
            nav.navigatePrimary("settings", primaries)
            nav.navigate(page)
            nav.navigatePrimary("home", primaries)
            assertEquals("home", nav.route)
            nav.navigatePrimary("settings", primaries)
            assertEquals(page, nav.route)
        }
    }

    @Test
    fun pressingTheShowingTabReturnsToItsFirstPage() {
        val nav = controller()
        nav.navigate("detail")
        nav.navigatePrimary("home", primaries)
        assertEquals("home", nav.route)

        nav.navigatePrimary("settings", primaries)
        nav.navigate("sharing-settings")
        nav.navigate("shared-libraries")
        nav.navigatePrimary("settings", primaries)
        assertEquals("settings", nav.route)
    }

    @Test
    fun pressingLiveTvOpenedFromHomeKeepsThatScreen() {
        // A second Live TV screen would restart playback and take a second tuner lease.
        val nav = controller()
        nav.navigate("live-tv")
        val watching = nav.currentBackStackEntry?.id
        nav.navigatePrimary("live-tv", primaries)
        assertEquals("live-tv", nav.route)
        assertEquals(watching, nav.currentBackStackEntry?.id)
        nav.navigatePrimary("home", primaries)
        assertEquals("home", nav.route)
    }

    @Test
    fun backFromATabRootGoesToHomesOwnPage() {
        val nav = controller()
        nav.navigate("detail")
        nav.navigatePrimary("search", primaries)
        assertEquals(true, nav.isTabRoot(nav.currentBackStackEntry!!))
        assertEquals(true, nav.backToHome(primaries))
        // Not the page that was open over Home when the viewer left it.
        assertEquals("home", nav.route)
        assertEquals(false, nav.backToHome(primaries))
        // The tab that was left still has its pages.
        nav.navigate("detail")
        assertEquals(false, nav.isTabRoot(nav.currentBackStackEntry!!))
    }

    /** Every page from the top down, as Back would show them. */
    private fun NavHostController.unwind(): List<String> = buildList {
        while (true) {
            val entry = currentBackStackEntry ?: break
            val id = entry.arguments?.run { if (containsKey("itemId")) getLong("itemId") else getLong("id") } ?: 0L
            add(entry.destination.route!!.substringBefore('/') + if (id > 0) " $id" else "")
            if (previousBackStackEntry == null) break
            popBackStack()
        }
    }

    @Test
    fun theNextEpisodeReplacesTheOneThatFinished() {
        // From the Search tab, where no Home lies under the player.
        val nav = controller()
        nav.navigatePrimary("search", primaries)
        nav.navigate("detail/1"); nav.navigate("player/1")
        (2L..4L).forEach { nav.playNextFrom(nav.currentBackStackEntry!!, it, "player/$it") }
        assertEquals(listOf("player 4", "detail 4", "search"), nav.unwind())
    }

    @Test
    fun thePageAShowWasPlayedFromStaysUnderTheNextEpisode() {
        val nav = controller()
        nav.navigate("detail/90"); nav.navigate("player/1")
        (2L..3L).forEach { nav.playNextFrom(nav.currentBackStackEntry!!, it, "player/$it") }
        assertEquals(listOf("player 3", "detail 3", "detail 90", "home"), nav.unwind())
    }

    @Test
    fun cancellingUpNextReturnsToOneSeriesPageAndIgnoresStaleCallbacks() {
        for (fromShow in listOf(false, true)) {
            val nav = controller()
            if (fromShow) nav.navigate("detail/90")
            nav.navigate("player/1")
            nav.playNextFrom(nav.currentBackStackEntry!!, 2, "player/2")
            val player = nav.currentBackStackEntry!!
            nav.returnToSeriesFrom(player, 90)
            nav.returnToSeriesFrom(player, 91)
            assertEquals(listOf("detail 90", "home"), nav.unwind())
        }
    }

    @Test
    fun aPlayerStartedFromHomeLeavesOneEpisodePage() {
        val nav = controller()
        nav.navigate("player/1")
        val finished = nav.currentBackStackEntry!!
        nav.playNextFrom(finished, 2, "player/2")
        // The finished player's late second call changes nothing.
        nav.playNextFrom(finished, 9, "player/9")
        assertEquals(listOf("player 2", "detail 2", "home"), nav.unwind())
    }

    @Test
    fun primaryOfCountsQueryRoutesAsTheirTab() {
        val tabs = listOf("live-tv", "library-channels", "settings")
        assertEquals("live-tv", primaryOf("live-tv?channel={channel}", tabs))
        assertEquals("library-channels", primaryOf("library-channels?item={item}", tabs))
        assertEquals(null, primaryOf("live-tv-settings", tabs))
        assertEquals(null, primaryOf(null, tabs))
    }
}

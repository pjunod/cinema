package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.test.performSemanticsAction
import androidx.navigation.NavHostController
import androidx.navigation.compose.rememberNavController
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.MainNav
import tv.plurx.app.data.Hubs
import tv.plurx.app.data.Item
import tv.plurx.app.data.Library
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.TabletNavigation
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.ui.theme.PlurxTheme

/** Encore's navigation on the production host: tabs, containers and Live TV's views. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi")
class EncoreNavigationTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val restored = StateRestorationTester(compose)
    private lateinit var vm: AppViewModel
    private lateinit var nav: NavHostController

    @Before
    fun setUp() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        tv.plurx.app.data.offline.OfflineDownloads.initialize(app)
        tv.plurx.app.data.offline.OfflineBooks.initialize(app)
        vm = AppViewModel(app)
        settled { vm.phase.value != Phase.Loading }
        compose.runOnIdle { vm.setLayout(ViewerLayout.Encore) }
        settled { vm.preferences.value.layout == ViewerLayout.Encore }
        // Saved choices outlive a test; each starts from the rail a tablet has until asked otherwise.
        compose.runOnIdle { vm.setTabletNavigation(TabletNavigation.Rail) }
        settled { vm.preferences.value.tabletNavigation == TabletNavigation.Rail }
        // A server that refuses every call: these pages are about where they are, not what they hold.
        AppViewModel::class.java.getDeclaredField("origin").apply { isAccessible = true }.set(vm, "http://127.0.0.1:9")
        restored.setContent {
            nav = rememberNavController()
            PlurxTheme {
                Surface(color = MaterialTheme.colorScheme.background) {
                    MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = nav)
                }
            }
        }
        compose.waitForIdle()
    }

    @org.junit.After
    fun restoreNavigation() {
        compose.runOnIdle { vm.setTabletNavigation(TabletNavigation.Rail) }
        settled { vm.preferences.value.tabletNavigation == TabletNavigation.Rail }
    }

    private fun settled(condition: () -> Boolean) = compose.waitUntil(UI_WAIT_MS) {
        org.robolectric.shadows.ShadowLooper.idleMainLooper()
        condition()
    }

    @Suppress("UNCHECKED_CAST")
    private fun home(state: HomeState) {
        val home = AppViewModel::class.java.getDeclaredField("_home").apply { isAccessible = true }.get(vm) as MutableStateFlow<HomeState>
        home.value = state
        compose.waitForIdle()
    }

    private fun libraries(vararg kinds: String) =
        home(HomeState(loading = false, libraries = kinds.mapIndexed { index, kind -> Library(id = index + 1L, name = "$kind ${index + 1}", kind = kind) }))

    private fun control(name: String, role: Role) = hasText(name) and SemanticsMatcher.expectValue(SemanticsProperties.Role, role)
    private fun press(name: String, role: Role) {
        compose.onNode(control(name, role)).performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
    }
    private fun back() {
        compose.runOnIdle { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }
    private val route get() = nav.currentDestination?.route.orEmpty()

    @Test fun moviesIsATabAndBackFromItGoesHome() {
        libraries("movie", "show")
        press("Movies", Role.Tab)
        assertEquals("movies", route)
        compose.onNode(control("Movies", Role.Tab)).assertIsSelected()
        press("Shows", Role.Tab)
        press("Movies", Role.Tab)
        // Touch mode has no focus for the pill to take, so Back may need one press or two.
        back(); if (route != "home") back()
        assertEquals("home", route)
        // A second movie library arrives: one Libraries tab replaces the two.
        libraries("movie", "show", "movie")
        press("Libraries", Role.Tab)
        assertEquals("libraries", route)
    }

    @Test fun aTabWhoseLibraryRuleChangedStaysOnItsPageUnderLibraries() {
        libraries("movie", "show")
        press("Movies", Role.Tab)
        libraries("movie", "show", "music")
        assertEquals("movies", route)
        compose.onNode(control("Libraries", Role.Tab)).assertIsSelected()
    }

    /** Another server's library is asked for on whatever page the app opens, and kept with that page. */
    @Test fun aLibrarySharedWithTheProfileIsKnownAwayFromHome() {
        var answers = 0
        val row = """{"import_id":"00000000-0000-4000-8000-000000000001","server_id":"00000000-0000-4000-8000-000000000002","catalogue_epoch":"00000000-0000-4000-8000-000000000003","library_id":"4","source_name":"The cabin","availability":"available"}"""
        val server = com.sun.net.httpserver.HttpServer.create(java.net.InetSocketAddress("127.0.0.1", 0), 0).apply {
            createContext("/api/v1/shared/libraries") { exchange ->
                val body = if (answers++ == 0) """{"libraries":[$row]}""".toByteArray() else null
                exchange.sendResponseHeaders(if (body == null) 503 else 200, body?.size?.toLong() ?: -1)
                exchange.responseBody.use { out -> body?.let(out::write) }
            }
            start()
        }
        try {
            tv.plurx.app.data.Session.origin = "http://127.0.0.1:${server.address.port}"
            tv.plurx.app.data.Session.token = "viewer"
            libraries("movie", "show")
            press("Search", Role.Tab)
            settled { compose.onAllNodes(control("Libraries", Role.Tab)).fetchSemanticsNodes().isNotEmpty() }
            press("Libraries", Role.Tab)
            // The process ends and the page comes back, with the server out of reach.
            restored.emulateSavedInstanceStateRestore()
            compose.waitForIdle()
            assertEquals("libraries", route)
            compose.onNode(control("Libraries", Role.Tab)).assertIsSelected()
            compose.onNode(control("Movies", Role.Tab)).assertDoesNotExist()
        } finally {
            server.stop(0)
            tv.plurx.app.data.Session.token = null
            tv.plurx.app.data.Session.origin = ""
        }
    }

    @Test fun channelsIsAViewOfLiveTv() {
        libraries("movie", "show")
        press("Live TV", Role.Tab)
        press("Channels", Role.Button)
        assertTrue(route.startsWith("library-channels"))
        compose.onNode(control("Live TV", Role.Tab)).assertIsSelected()
        back()
        assertTrue(route, route.startsWith("live-tv"))
        press("Channels", Role.Button)
        press("Recordings", Role.Button)
        assertTrue(route, route.startsWith("live-tv"))
        compose.onNode(control("Recordings", Role.Button) and isSelected()).assertExists()
    }

    @Test @Config(qualifiers = "sw360dp-w800dp-h360dp-land-xhdpi")
    fun aSidewaysPhoneKeepsItsBar() {
        compose.onNodeWithTag("marquee-tabbar").assertExists()
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
        press("More", Role.Tab)
        press("Settings", Role.Tab)
        assertEquals("settings", route)
        compose.onNode(control("More", Role.Tab)).assertIsSelected()
    }

    @Test @Config(qualifiers = "sw360dp-w408dp-h900dp-port-xhdpi")
    fun aPhonesPagesRunBehindTheBar() {
        libraries(*Array(9) { "movie" })
        press("Libraries", Role.Tab)
        val list = compose.onNode(hasScrollToIndexAction())
        val bar = compose.onNodeWithTag("marquee-tabbar").getBoundsInRoot()
        assertTrue("the list runs under the bar", list.getBoundsInRoot().bottom >= bar.bottom)
        list.performScrollToIndex(9)
        val last = compose.onNode(hasContentDescription("movie 9", substring = true)).getBoundsInRoot()
        assertTrue("its last card scrolls clear of the bar", last.bottom <= bar.top)
        // A page that does not ask to run behind the bar is held above it.
        press("Live TV", Role.Tab)
        assertTrue(route.startsWith("live-tv"))
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun aTabletHasARail() {
        compose.onNodeWithTag("marquee-rail").assertExists()
        press("Channels", Role.Tab)
        assertTrue(route.startsWith("library-channels"))
        // The rail names the page; its own switcher is between its two views.
        compose.onNode(control("Channels", Role.Tab) and hasAnyAncestor(hasTestTag("marquee-rail"))).assertIsSelected()
        compose.onNode(control("On now", Role.Tab) and !hasAnyAncestor(hasTestTag("marquee-rail"))).assertIsSelected()
        compose.onNode(control("Guide", Role.Tab) and !hasAnyAncestor(hasTestTag("marquee-rail"))).assertExists()
    }

    private fun navigation(choice: TabletNavigation) {
        compose.runOnIdle { vm.setTabletNavigation(choice) }
        settled { vm.preferences.value.tabletNavigation == choice }
        compose.waitForIdle()
    }

    private fun librariesList(): androidx.compose.ui.test.SemanticsNodeInteraction {
        libraries(*Array(9) { "movie" })
        press("Libraries", Role.Tab)
        return compose.onNode(hasScrollToIndexAction())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun aPlayerOpeningLeavesThePageUnderItBesideTheRail() {
        val list = librariesList()
        val rail = compose.onNodeWithTag("marquee-rail").getBoundsInRoot()
        val before = list.getBoundsInRoot()
        assertEquals(rail.right, before.left)
        compose.mainClock.autoAdvance = false
        compose.runOnUiThread { nav.navigate("offline/none") }
        repeat(3) { compose.mainClock.advanceTimeByFrame() }
        // Mid-crossfade: the page the player opened from has not moved or
        // widened, and the rail is still beside it. Both were placed by the
        // page on top before, so a player opening slid them under it.
        assertTrue(route.startsWith("offline/"))
        assertEquals(before, list.getBoundsInRoot())
        compose.onNodeWithTag("marquee-rail").assertExists()
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun anAutoHideRailComesOutOverThePageWhenAskedFor() {
        val list = librariesList()
        navigation(TabletNavigation.AutoHide)
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
        assertEquals("the page has the window's full width", 0f, list.getBoundsInRoot().left.value)
        val handle = compose.onNodeWithTag("marquee-rail-handle")
        handle.performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        compose.onNodeWithTag("marquee-rail").assertExists()
        assertEquals("and keeps it with the rail out", 0f, list.getBoundsInRoot().left.value)
        back()
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
        assertEquals("libraries", route)
        handle.performSemanticsAction(SemanticsActions.OnClick)
        compose.onNodeWithTag("marquee-rail-scrim").performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
        handle.performSemanticsAction(SemanticsActions.OnClick)
        press("Settings", Role.Tab)
        assertEquals("settings", route)
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun aTopBarTucksAwayAsThePageScrollsAndReturnsWithIt() {
        val list = librariesList()
        navigation(TabletNavigation.TopBar)
        compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
        val bar = compose.onNodeWithTag("marquee-topbar")
        compose.onNode(control("Libraries", Role.Tab) and hasAnyAncestor(hasTestTag("marquee-topbar"))).assertIsSelected()
        val resting = list.getBoundsInRoot()
        assertEquals(0f, resting.left.value)
        assertTrue("the page starts under the bar", resting.top >= bar.getBoundsInRoot().bottom)
        list.performTouchInput { swipeUp() }
        compose.waitForIdle()
        assertTrue("the bar has left the window", bar.getBoundsInRoot().bottom.value <= 0f)
        assertEquals("and the page has its room", 0f, list.getBoundsInRoot().top.value)
        list.performTouchInput { swipeDown() }
        compose.waitForIdle()
        assertEquals(resting, list.getBoundsInRoot())
        press("Settings", Role.Tab)
        assertEquals("settings", route)
    }

    @Test @Config(qualifiers = "sw360dp-w408dp-h900dp-port-xhdpi")
    fun aPhoneKeepsItsBarWhateverATabletWouldDo() {
        TabletNavigation.entries.forEach { choice ->
            navigation(choice)
            compose.onNodeWithTag("marquee-tabbar").assertExists()
            compose.onNodeWithTag("marquee-rail").assertDoesNotExist()
            compose.onNodeWithTag("marquee-rail-handle").assertDoesNotExist()
            compose.onNodeWithTag("marquee-topbar").assertDoesNotExist()
        }
    }

    @Test @Config(qualifiers = "sw360dp-w408dp-h900dp-port-xhdpi")
    fun aHomePosterWearsItsResolutionOnTheArtworkAtEverySize() {
        home(HomeState(loading = false, hubs = Hubs(recently_added = listOf(Item(id = 1, kind = "movie", title = "Alpha", year = 2024, resolution = 2160)))))
        PosterSize.entries.forEach { size ->
            compose.runOnIdle { vm.setPosterSize(size) }
            settled { vm.preferences.value.posterSize == size }
            compose.waitForIdle()
            compose.onNodeWithTag("poster-resolution-overlay", useUnmergedTree = true).assertTextEquals("4K")
            compose.onNodeWithTag("poster-resolution-metadata", useUnmergedTree = true).assertDoesNotExist()
        }
    }

    private val inShell = hasAnyAncestor(hasTestTag("marquee-rail")) or hasAnyAncestor(hasTestTag("marquee-tabbar"))
    private fun channelsFromLiveTv() {
        press("Live TV", Role.Tab)
        compose.onNode(control("Channels", Role.Tab) and !inShell).performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        assertTrue(route.startsWith("library-channels"))
        compose.onNode(control("Live TV", Role.Tab) and inShell).assertIsSelected()
    }

    @Test @Config(qualifiers = "sw360dp-w408dp-h900dp-port-xhdpi")
    fun onAPhoneChannelsOpenedFromLiveTvStaysUnderLiveTv() = channelsFromLiveTv()

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun onATabletLiveTvAndChannelsHaveOneRouteEach() {
        press("Live TV", Role.Tab)
        for (name in listOf("Channels", "Recordings")) {
            compose.onNode(control(name, Role.Tab) and !inShell).assertDoesNotExist()
            compose.onNode(control(name, Role.Tab) and inShell).performSemanticsAction(SemanticsActions.OnClick)
            compose.waitForIdle()
            compose.onNode(control(name, Role.Tab) and inShell).assertIsSelected()
            press("Live TV", Role.Tab)
            assertTrue(route, route.startsWith("live-tv"))
            compose.onNode(control("Live TV", Role.Tab) and inShell).assertIsSelected()
        }
    }

    /** The rail's own Channels is a tab like the others: selected, and Back from it goes Home. */
    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun onATabletTheRailsChannelsIsItsOwnTabEvenFromLiveTvs() {
        fun rail(name: String) = compose.onNode(control(name, Role.Tab) and inShell)
        fun pressRail(name: String) { rail(name).performSemanticsAction(SemanticsActions.OnClick); compose.waitForIdle() }
        pressRail("Live TV")
        pressRail("Channels")
        restored.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        assertTrue(route.startsWith("library-channels"))
        rail("Channels").assertIsSelected()
        back()
        assertEquals("home", route)
        rail("Home").assertIsSelected()
        // Live TV opens on itself, not on the Channels page that was over it.
        pressRail("Live TV")
        assertTrue(route, route.startsWith("live-tv"))
        rail("Live TV").assertIsSelected()
    }
}

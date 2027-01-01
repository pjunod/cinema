package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import kotlinx.coroutines.runBlocking
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.geometry.Rect
import tv.plurx.app.remote.LocalRemoteNavigation
import tv.plurx.app.remote.LocalRemoteScope
import tv.plurx.app.remote.RemoteAction
import tv.plurx.app.remote.RemoteNavigationCoordinator
import tv.plurx.app.remote.RemoteOutcome
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Hubs
import tv.plurx.app.data.shortcutTiles
import tv.plurx.app.data.sharedTileKeys
import tv.plurx.app.data.sharedRowKeys
import tv.plurx.app.data.sharedKey
import tv.plurx.app.data.homeSections
import tv.plurx.app.data.HomeShortcut
import tv.plurx.app.data.HomeRows
import tv.plurx.app.data.HomeLayoutEntry
import tv.plurx.app.data.Features
import tv.plurx.app.data.Item
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedServers
import tv.plurx.app.data.SharedTitles
import tv.plurx.app.data.Watch

/** Titles from other servers in Encore's one Continue Watching row. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSharedHomeTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val servers = SharedServers("Juniper", "Lakehouse")

    @After fun signOut() = SharedTitles.signOut()

    private fun own(id: Long, title: String, at: Long) = Item(
        id = id, kind = "movie", title = title, runtime_ms = 6_000_000,
        watch = Watch(position_ms = 600_000, duration_ms = 6_000_000, updated_at = at),
    )

    private fun read(previous: Map<String, List<Item>> = emptyMap()): Map<String, List<Item>> {
        var last = previous
        runBlocking { readSharedContinue(SharedLibraryClient.forTest(servers.transport), previous) { last = it } }
        return last
    }

    @Test fun theRowIsInTheOrderTitlesWereLastWatched() {
        SharedTitles.signIn()
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "Long Tide", watchedAt = 250))
        servers["Lakehouse"].continuing = listOf(SharedServers.Title("1", "Night Ferry", watchedAt = 50), SharedServers.Title("2", "Ebb", watchedAt = 400))
        val merged = mergeContinueWatching(listOf(own(1, "Northfield", 300), own(2, "Lanterns", 100)), read().values)
        assertEquals(listOf("Ebb", "Northfield", "Long Tide", "Lanterns", "Night Ferry"), merged.map { it.title })
    }

    @Test fun anOfflineServerAddsNothing() {
        SharedTitles.signIn()
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "Long Tide", watchedAt = 250))
        servers["Lakehouse"].continuing = listOf(SharedServers.Title("1", "Night Ferry", watchedAt = 50))
        val before = read()
        servers["Juniper"].offline = true
        assertEquals(listOf("Night Ferry"), read(before).values.flatten().map { it.title })
    }

    @Test fun aSharedShortcutGetsItsTitlesAndNoRow() {
        SharedTitles.signIn()
        val library = servers["Juniper"].library
        val key = sharedKey(library.import_id, library.library_id)
        servers["Juniper"].titles = listOf(SharedServers.Title("1", "Paper Lanterns"))
        val rows = HomeRows(
            layout = listOf(HomeLayoutEntry("shortcuts", "shortcuts")),
            shortcuts = listOf(HomeShortcut(key, "shared_library")),
        )
        val wanted = sharedRowKeys(rows) + sharedTileKeys(rows)
        var home = HomeShared()
        runBlocking { readHomeShared(SharedLibraryClient.forTest(servers.transport), wanted, wanted, home) { home = it } }
        val tile = shortcutTiles(rows.shortcuts, emptyList(), home.names, Features(), sharedItems = home.items, hasArtwork = { true }).single()
        assertEquals(listOf("Paper Lanterns"), tile.artwork.map { it.title })
        assertEquals("From Juniper", tile.line)
        assertEquals(listOf("shortcuts"), homeSections(rows, emptyList()).map { it.key })
    }

    private fun home() {
        SharedTitles.signIn()
        val local = listOf(own(1, "Northfield", 300), own(2, "Lanterns", 100))
        val vm = rig.viewModel { name, _ -> error(name) }
        vm.sharedClient = { SharedLibraryClient.forTest(servers.transport) }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = Hubs(continue_watching = local)))
        rig.host { HomeScreen(vm, onOpenItem = {}, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {}) }
        this.vm = vm
    }

    private lateinit var vm: AppViewModel

    private fun arrive() {
        rig.home(vm, vm.home.value.copy(sharedContinue = read()))
        rig.settle()
    }

    /** As words in the band; the card's own mark only says it aloud. */
    private fun bandSays(text: String) = compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()

    @Test fun aSharedTitleArrivingLaterTakesNeitherTheFeaturedPlaceNorTheFocus() {
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "The Long Tide", watchedAt = 900))
        home()
        val focused = rig.focused
        arrive()
        assertEquals(focused, rig.focused)
        assertTrue(rig.shows("Northfield"))
        assertFalse(bandSays("From Juniper"))
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.startsWith("The Long Tide"))
        assertTrue("the band says where the focused title is from", bandSays("From Juniper"))
    }

    @Test fun aRowTheRemoteIsAlreadyInDoesNotGainACardUnderIt() {
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "The Long Tide", watchedAt = 900))
        home()
        rig.press(Key.DirectionDown)
        val focused = rig.focused
        arrive()
        assertEquals(focused, rig.focused)
        assertFalse(rig.shows("The Long Tide"))
        rig.press(Key.DirectionUp)
        assertTrue(rig.shows("The Long Tide"))
    }

    private fun touchHome() {
        SharedTitles.signIn()
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "The Long Tide", watchedAt = 900))
        val vm = rig.viewModel { name, _ -> error(name) }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = Hubs(continue_watching = listOf(own(1, "Northfield", 300))), sharedContinue = read()))
        rig.host(touch = true) { HomeScreen(vm, onOpenItem = {}, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {}) }
    }

    /** A title already there when the page opens leads it, and the band says where it is from. */
    @Test @Config(qualifiers = "w412dp-h892dp-port-xhdpi") fun aPhonesBandSaysWhereTheFeaturedTitleIsFrom() {
        touchHome()
        assertTrue(bandSays("From Juniper"))
        assertTrue(rig.shows("Northfield"))
    }

    @Test @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") fun aTabletsBandSaysWhereTheFeaturedTitleIsFrom() {
        touchHome()
        assertTrue(bandSays("From Juniper"))
        assertTrue(rig.shows("Northfield"))
    }

    private fun lowWater(show: String?, watchedAt: Long = 900) =
        SharedServers.Title("4", "Low Water", watchedAt = watchedAt, season = 2, episode = 4, show = show)

    private fun says(text: String) = compose.onAllNodes(hasText(text, substring = true), useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    @Test fun aSharedEpisodeInTheRowAndTheBandReadsAsALocalOne() {
        servers["Juniper"].continuing = listOf(lowWater("Harbor Lights"))
        home()
        arrive()
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.startsWith("Harbor Lights"))
        assertTrue(says("S2 · E4 · Low Water"))
        assertTrue(says("S2 · E4 · " + encoreRemaining(tide)))
    }

    @Test fun aSharedEpisodeWithNoSeriesNameReadsAsItDid() {
        servers["Juniper"].continuing = listOf(lowWater(null))
        home()
        arrive()
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.startsWith("Low Water"))
        assertTrue(says("S2 · E4 · " + encoreRemaining(tide)))
        assertFalse(says("S2 · E4 · Low Water"))
        assertFalse(says("Harbor Lights"))
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-xhdpi") fun aPhonesFeaturedEpisodeIsHeadedByItsSeries() {
        SharedTitles.signIn()
        servers["Juniper"].continuing = listOf(lowWater("Harbor Lights"))
        val vm = rig.viewModel { name, _ -> error(name) }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = Hubs(continue_watching = listOf(own(1, "Northfield", 300))), sharedContinue = read()))
        rig.host(touch = true) { HomeScreen(vm, onOpenItem = {}, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {}) }
        assertTrue(says("Harbor Lights"))
        assertTrue(says("S2 · E4 · "))
    }

    @Test fun aSharedEpisodeKeepsItsSeriesWhenHomeIsReadAgain() {
        servers["Juniper"].continuing = listOf(lowWater("Harbor Lights", watchedAt = 200))
        companionHomeOf()
        servers["Juniper"].continuing = listOf(lowWater("Harbor Lights", watchedAt = 500))
        compose.runOnIdle { vm.sharedTitleStopped(tv.plurx.app.player.SharedPlayerController(compose.activity, vm)) }
        compose.waitUntil(UI_WAIT_MS) {
            org.robolectric.shadows.ShadowLooper.idleMainLooper()
            tide.watch?.updated_at == 500L
        }
        rig.settle()
        assertTrue(rig.shows("Harbor Lights"))
    }

    private val companion = RemoteNavigationCoordinator().apply { enter("page", "home") { false }; viewport = Rect(0f, 0f, 10_000f, 10_000f) }
    private val opened = mutableListOf<Long>()

    private fun companionHome() {
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "The Long Tide", watchedAt = 200))
        companionHomeOf()
    }

    private fun companionHomeOf() {
        SharedTitles.signIn()
        val vm = rig.viewModel { name, _ -> error(name) }
        vm.sharedClient = { SharedLibraryClient.forTest(servers.transport) }
        val local = listOf(own(1, "Northfield", 300), own(2, "Lanterns", 100))
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = Hubs(continue_watching = local), sharedContinue = read()))
        rig.host {
            CompositionLocalProvider(LocalRemoteNavigation provides companion, LocalRemoteScope provides "page") {
                HomeScreen(vm, onOpenItem = { opened += it }, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {})
            }
        }
        this.vm = vm
    }

    @Test fun leavingASharedPlayerRereadsHome() {
        companionHome()
        servers["Juniper"].continuing = listOf(SharedServers.Title("2", "Night Ferry", watchedAt = 500))
        compose.runOnIdle { vm.sharedTitleStopped(tv.plurx.app.player.SharedPlayerController(compose.activity, vm)) }
        compose.waitUntil(UI_WAIT_MS) {
            org.robolectric.shadows.ShadowLooper.idleMainLooper()
            vm.home.value.sharedContinue.values.flatten().map { it.title } == listOf("Night Ferry")
        }
        rig.settle()
        assertTrue(rig.shows("Night Ferry"))
        assertFalse(rig.shows("The Long Tide"))
    }

    private val tide get() = vm.home.value.sharedContinue.values.flatten().single()

    @Test fun aCompanionSelectsASharedContinueCardByTheKeyItAlwaysHad() {
        companionHome()
        rig.press(Key.DirectionDown)
        assertEquals("shared-continue:" + tide.shared!!.reference, companion.focusedControl)
        assertEquals(RemoteOutcome.Applied, companion.dispatch(RemoteAction("select"), companion.context))
        assertEquals(listOf(tide.id), opened)
    }

    @Test fun aMarkedSharedTitleLeavesTheRowAndFocusStaysWhereItWas() {
        companionHome()
        vm.loadSharedShelves()
        compose.waitUntil(UI_WAIT_MS) { org.robolectric.shadows.ShadowLooper.idleMainLooper(); vm.home.value.sharedShelves.values.flatten().size == 2 }
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionRight)
        val focused = rig.focused
        assertTrue(focused, focused.startsWith("Lanterns"))
        val marked = tide
        servers["Juniper"].total = 311
        runBlocking { vm.markWatched(marked, true) }
        compose.waitUntil(UI_WAIT_MS) {
            org.robolectric.shadows.ShadowLooper.idleMainLooper()
            vm.home.value.sharedContinue.values.flatten().isEmpty() && vm.home.value.sharedShelves.values.flatten().first().total == 311
        }
        rig.settle()
        assertFalse(rig.shows("The Long Tide"))
        assertEquals(focused, rig.focused)
    }
}

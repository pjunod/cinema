package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTouchHeightIsEqualTo
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.async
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
import tv.plurx.app.data.Item
import tv.plurx.app.data.Library
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.data.Page
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.SearchResponse
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.data.Watch

private const val PHONE = "w412dp-h892dp-port-xhdpi"
private const val TABLET = "sw800dp-w1280dp-h800dp-land-xhdpi"

/** Encore's phone and tablet pages (ENCORE-DESIGN-CONTRACT.md §5.2, §5.3) under a finger. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = PHONE)
class EncoreTouchPagesTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val did = mutableListOf<String>()

    private fun film(id: Long, title: String, minutesIn: Long = 0) = Item(
        id = id, kind = "movie", title = title, year = 2024, resolution = 2160, runtime_ms = 100 * 60_000L,
        watch = if (minutesIn > 0) Watch(position_ms = minutesIn * 60_000, duration_ms = 100 * 60_000L) else null,
    )

    private fun control(text: String) = compose.onAllNodes((hasText(text) or hasContentDescription(text)) and hasClickAction()).onLast()

    private fun home(hubs: Hubs) {
        val vm = rig.viewModel { name, _ -> error(name) }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = hubs, libraries = listOf(Library(1, "Movies", "movie")), libraryItems = mapOf(1L to hubs.recently_added)))
        rig.host(touch = true) {
            HomeScreen(vm, onOpenItem = { did += "open $it" }, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {}, onPlayFeatured = { did += "play $it" })
        }
    }

    private val inProgress = listOf(film(1, "Harbor", 40), film(2, "Tide", 10))

    private fun homeLeads() {
        home(Hubs(continue_watching = inProgress, recently_added = listOf(film(10, "Added"))))
        listOf("Resume", "Details").forEach { control(it).assertHeightIsAtLeast(48.dp) }
        rig.tap("Resume")
        rig.tap("Details")
        assertEquals(listOf("play 1", "open 1"), did)
        assertTrue(rig.shows("1 h 30 min left"))
        // The featured title is not also the first card, and grouping is Settings' to change.
        assertEquals(1, compose.onAllNodes(hasText("Harbor", substring = true)).fetchSemanticsNodes().size)
        assertFalse(rig.shows("Group by"))
    }

    @Test fun aPhonesHomeResumesFromItsCard() = homeLeads()
    @Test @Config(qualifiers = TABLET) fun aTabletsHomeResumesFromItsBand() = homeLeads()

    @Test fun withNothingInProgressHomePlaysTheNewestAddition() {
        home(Hubs(recently_added = listOf(film(10, "Added"))))
        assertTrue(rig.shows("NEW IN YOUR LIBRARY"))
        assertFalse(rig.shows("Resume"))
        rig.tap("Play")
        assertEquals(listOf("play 10"), did)
    }

    @Test fun aHomeThatCouldNotLoadOffersAnotherTry() {
        val vm = rig.viewModel { name, _ -> error(name) }
        rig.home(vm, HomeState(loading = false, error = "No answer"))
        rig.host(touch = true) { HomeScreen(vm, onOpenItem = {}, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {}) }
        rig.asked.clear()
        rig.tap("Try again")
        assertTrue(rig.asked.any { it.first == "hubs" })
    }

    private val letters = ('A'..'Z').flatMap { letter -> (1..20).map { "$letter film %02d".format(it) } }.mapIndexed { index, title ->
        Item(id = index + 1L, kind = "movie", title = title, sort_title = title.lowercase(), year = 2020)
    }

    private fun library(size: PosterSize = PosterSize.Medium) {
        val pagers = mutableMapOf<String, LibraryPager>()
        rig.host(touch = true) {
            LibraryScreen(
                listOf(1), "Movies", ViewerPreferences(libraryPresentation = LibraryPresentation.Grid, posterSize = size), "movie",
                { sort -> pagers.getOrPut(sort) { LibraryPager(listOf(1), sort, MainScope()) { _, offset, _ -> Page(letters.drop(offset).take(200), total = letters.size) } } },
                onOpenItem = { did += "open $it" }, onBack = {}, onPresenceChange = {},
            )
        }
        rig.await("A film 01")
    }

    /** Posters side by side in the grid's first row. */
    private fun across() = compose.onAllNodes(hasText("A film", substring = true)).fetchSemanticsNodes().map { it.boundsInRoot }.let { all -> all.count { it.top == all.minOf { card -> card.top } } }

    @Test fun aPhonesLibraryStandsThreePostersAcrossAtMedium() { library(); assertEquals(3, across()) }
    @Test fun andFourAtSmall() { library(PosterSize.Small); assertEquals(4, across()) }
    @Test fun andTwoAtLarge() { library(PosterSize.Large); assertEquals(2, across()) }
    @Test @Config(qualifiers = TABLET) fun aTabletsLibraryUsesItsWidth() { library(); assertTrue("${across()} across", across() >= 7) }

    @Test fun aLibrarysChoicesNameTheirValueAndOpenInASheetWithItTicked() {
        library()
        assertTrue(rig.shows("520 movies"))
        listOf("Sort:", "Show:", "Files:", "View:").forEach { compose.onNode(hasText(it, substring = true) and hasClickAction()).performScrollTo().assertTouchHeightIsEqualTo(48.dp) }
        compose.onNode(hasText("Show:") and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick)
        rig.settle()
        compose.onNode(hasText("Everything") and hasClickAction()).assertIsSelected()
        rig.tap("Watched")
        rig.await("No titles match this filter.")
        assertTrue(rig.shows("Watched"))
        assertTrue(rig.shows("0 of 520 movies"))
    }

    @Test fun aLetterIsReachedThoughItsTitlesWereNotLoadedYet() {
        library()
        assertFalse(rig.shows("S film"))
        compose.onNodeWithTag("library-scrubber").performTouchInput { down(Offset(centerX, height * 19.5f / 27)); up() }
        rig.await("S film 01")
        assertEquals("S", compose.onNodeWithTag("library-scrubber").fetchSemanticsNode().config[SemanticsProperties.StateDescription])
        compose.onNodeWithTag("library-scrubber").performSemanticsAction(SemanticsActions.SetProgress) { it(2f) }
        rig.await("B film 01")
    }

    @Test fun titlesAreFiledWithoutTheirArticle() {
        val titles = listOf("9 Lives", "Anchor", "The Long Tide", "Zephyr").map { Item(id = 1, kind = "movie", title = it) }
        assertEquals(listOf(0, 1, 2, 2, 3), listOf("#", "A", "B", "L", "M").map { libraryJump(titles, it) })
        assertEquals(-1, libraryJump(titles.dropLast(1), "Q"))
    }

    private fun search(signedIn: Boolean = true) {
        val vm = rig.viewModel { name, given ->
            if (name == "search") SearchResponse(listOf(film(1, "Night Ferry").copy(year = 2022), film(2, "Nightjar"))) else error("No $name with $given")
        }
        if (signedIn) mapOf("serverInstanceId" to "cluster-a", "currentUserId" to 1L).forEach { (name, value) ->
            AppViewModel::class.java.getDeclaredField(name).apply { isAccessible = true }.set(vm, value)
        }
        rig.host(touch = true) { SearchScreen(vm, onOpenItem = { rig.nav.navigate("detail") }, onBack = {}) }
    }

    private fun aSearchIsRememberedOnceItFoundSomething() {
        search()
        assertFalse("no dead Back on a tab's first page", rig.shows("Back"))
        rig.type("night")
        rig.await("2 results")
        assertTrue(rig.shows("Movie · 2022"))
        assertFalse(rig.shows("Recent searches"))
        control("Clear").assertHeightIsAtLeast(48.dp)
        // Opening a result writes on the view model's scope. Navigation can
        // finish before DataStore has delivered the edit on a busy test worker.
        val store = SettingsStore(compose.activity.application)
        val saved = compose.activity.lifecycleScope.async {
            store.recentSearches("cluster-a:1").first { it.firstOrNull() == "night" }
        }
        rig.tap("Night Ferry")
        rig.await("The title page")
        compose.waitUntil(UI_WAIT_MS) { org.robolectric.shadows.ShadowLooper.idleMainLooper(); saved.isCompleted }
        // A failed read is reported as itself, not as a wait that ran out.
        kotlinx.coroutines.runBlocking { saved.await() }
        rig.back()
        assertTrue("the results stay", rig.shows("2 results"))
        rig.tap("Clear")
        rig.await("Recent searches")
        rig.tap("night")
        rig.await("2 results")
        rig.tap("Clear")
        rig.tap("Forget")
        compose.waitUntil(UI_WAIT_MS) { org.robolectric.shadows.ShadowLooper.idleMainLooper(); !rig.shows("Recent searches") }
        assertTrue(rig.shows("Search your library"))
    }

    @Test fun aSearchBeforeTheViewerIsKnownIsNotRemembered() {
        search(signedIn = false)
        rig.type("night")
        rig.await("2 results")
        rig.tap("Night Ferry")
        rig.await("The title page")
        rig.back()
        rig.tap("Clear")
        rig.settle()
        assertFalse(rig.shows("Recent searches"))
        assertTrue(rig.shows("Search your library"))
    }

    @Test fun aPhoneSearchIsRemembered() = aSearchIsRememberedOnceItFoundSomething()
    @Test @Config(qualifiers = TABLET) fun aTabletSearchIsRemembered() = aSearchIsRememberedOnceItFoundSomething()

    @Test fun nextUpNamesTheShowThenTheEpisode() {
        val episode = Item(id = 7, kind = "episode", title = "The Crossing", show_title = "Harbor Lights", season_number = 2, episode_number = 4)
        home(Hubs(next_up = listOf(episode), recently_added = listOf(film(10, "Added"))))
        val card = control("Harbor Lights").fetchSemanticsNode().config[SemanticsProperties.Text].map { it.text }
        assertEquals(listOf("Harbor Lights", "S2 · E4", "The Crossing"), card.takeLast(3))
        assertEquals(listOf("S2 · E4 · The Crossing"), encoreNextCaptions(episode, lines = 1))
        assertEquals(listOf("2024 · 1 h 40 min"), encoreNextCaptions(film(1, "Tide"), lines = 2))
    }
}

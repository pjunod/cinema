package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.unit.dp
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
import tv.plurx.app.data.PosterSize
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
}

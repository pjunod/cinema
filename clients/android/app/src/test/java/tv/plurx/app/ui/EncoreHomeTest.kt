package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.test.pressKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.Hubs
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.Library
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Watch
import tv.plurx.app.ui.components.qualityFacts

/** Encore's television Home (ENCORE-DESIGN-CONTRACT.md §5.1), walked with a remote. */
@OptIn(ExperimentalTestApi::class)
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreHomeTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val played = mutableListOf<String>()

    private val file = MediaFileDto(
        id = 1, filename = "a.mkv", width = 3840, height = 2160, video_codec = "hevc", container = "mkv", hdr = "hdr10", hdr_format = "HDR10",
        audio_streams = listOf(AudioStream(index = 1, codec = "eac3", channels = 6, default = true)),
    )

    private fun film(id: Long, title: String, minutesIn: Long = 0) = Item(
        id = id, kind = "movie", title = title, year = 2024, resolution = 2160, runtime_ms = 100 * 60_000L,
        watch = if (minutesIn > 0) Watch(position_ms = minutesIn * 60_000, duration_ms = 100 * 60_000L) else null,
    )

    private val inProgress = listOf(film(1, "Harbor", 40), film(2, "Tide", 10), film(3, "Lantern", 70))
    private val added = (10L..20L).map { film(it, "Added $it") }

    private fun home(hubs: Hubs) {
        val vm = rig.viewModel { name, given ->
            if (name == "item") ItemDetail(film(given[0] as Long, "x"), files = listOf(file)) else error(name)
        }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = hubs, libraries = listOf(Library(1, "Movies", "movie")), libraryItems = mapOf(1L to added)))
        rig.host {
            HomeScreen(
                vm, onOpenItem = { rig.nav.navigate("detail") }, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {},
                onPlayFeatured = { played += "play $it" }, onStartOverFeatured = { played += "start over $it" },
            )
        }
    }

    @Test fun itArrivesOnResumeForTheTitleInProgress() {
        home(Hubs(continue_watching = inProgress, recently_added = added))
        assertEquals("Resume", rig.focused)
        assertTrue(rig.shows("CONTINUE WATCHING"))
        assertTrue(rig.shows("1 h left"))
        listOf("4K", "HDR10", "Dolby Digital Plus", "5.1 channels").forEach { assertTrue(it, rig.shows(it)) }
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionRight, times = 2)
        assertEquals("Start over", rig.focused)
        rig.press(Key.DirectionCenter)
        // Nothing beyond the last action: the shell's Settings is not "right" of it.
        rig.press(Key.DirectionRight)
        assertEquals("Start over", rig.focused)
        assertEquals(listOf("play 1", "start over 1"), played)
    }

    @Test fun aLongEpisodeNameKeepsNextUpToOneLine() {
        home(Hubs(continue_watching = inProgress, next_up = listOf(Item(
            id = 30, kind = "episode", title = "The Long Way Round the Harbor Wall in Winter", show_title = "Low Water", season_number = 2, episode_number = 4,
        ))))
        rig.press(Key.DirectionDown, times = 2)
        val laid = mutableListOf<TextLayoutResult>()
        // The band says it too, above the shelves.
        val said = compose.onAllNodes(hasText("S2 · E4 · The Long Way", substring = true) and !hasClickAction(), useUnmergedTree = true)
        val card = said.fetchSemanticsNodes().let { nodes -> nodes.indexOf(nodes.maxBy { it.boundsInRoot.top }) }
        said[card].performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(laid) }
        assertEquals(1, laid.single().lineCount)
        assertTrue(laid.single().isLineEllipsized(0))
    }

    @Test fun theBandFollowsFocusAndUpFromTheFirstShelfReturnsToResume() {
        home(Hubs(continue_watching = inProgress, recently_added = added))
        rig.press(Key.DirectionDown)
        // The featured title is not repeated as the first card.
        assertEquals("Tide 1 h 30 min left", rig.focused)
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.contains("Added 10"))
        assertTrue(rig.shows("RECENTLY ADDED"))
        rig.press(Key.DirectionUp, times = 2)
        assertEquals("Resume", rig.focused)
        assertTrue(rig.shows("CONTINUE WATCHING"))
    }

    @Test fun runningAlongAShelfAsksForNoFileUntilFocusRests() {
        home(Hubs(continue_watching = inProgress, recently_added = added))
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionDown)
        rig.asked.clear()
        compose.mainClock.autoAdvance = false
        repeat(4) {
            compose.onRoot().performKeyInput { pressKey(Key.DirectionRight) }
            compose.mainClock.advanceTimeBy(64)
        }
        assertEquals(emptyList<Any>(), rig.asked.filter { it.first == "item" })
        compose.mainClock.autoAdvance = true
        rig.settle()
        assertEquals(listOf(listOf<Any?>(14L)), rig.asked.filter { it.first == "item" }.map { it.second })
    }

    @Test fun aTitleOpenedFromAShelfReturnsToItsCard() {
        home(Hubs(continue_watching = inProgress, recently_added = added))
        rig.press(Key.DirectionDown, times = 2)
        rig.press(Key.DirectionRight, times = 3)
        val opened = rig.focused
        assertTrue(opened, opened.contains("Added 13"))
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("The title page"))
        rig.back()
        assertEquals(opened, rig.focused)
        assertTrue(rig.shows("RECENTLY ADDED"))
    }

    @Test fun withNothingInProgressItLeadsWithTheNewestAddition() {
        home(Hubs(recently_added = added))
        assertEquals("Play", rig.focused)
        assertTrue(rig.shows("NEW IN YOUR LIBRARY"))
        assertFalse(rig.shows("Start over"))
    }

    @Test fun withNothingToFeatureTheFirstShelfHasFocus() {
        home(Hubs())
        assertTrue(rig.focused, rig.focused.contains("Added 10"))
        assertTrue(rig.shows("MOVIES"))
        // The page ends with its own editor's button, one Down below the last shelf.
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.contains("Customize Home"))
        rig.press(Key.DirectionUp)
        assertTrue(rig.focused, rig.focused.contains("Added 10"))
    }

    @Test fun theOnlyTitleInProgressIsNotAlsoARowOfOne() {
        home(Hubs(continue_watching = inProgress.take(1), recently_added = added))
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.contains("Added 10"))
    }

    @Test fun aFilesQualityIsOneFactPerPillWithoutItsTechnicalDetail() {
        assertEquals(listOf("4K", "HDR10", "DD+", "5.1"), qualityFacts(file).map { it.label })
        val plain = file.copy(hdr = null, hdr_format = null, audio_streams = listOf(AudioStream(codec = "truehd", channels = 8, object_audio = "truehd_atmos")))
        assertEquals(listOf("4K", "Atmos", "7.1"), qualityFacts(plain).map { it.label })
    }

    @Test fun lengthsAreInWords() {
        assertEquals("52 min", encoreDuration(52 * 60_000L))
        assertEquals("2 h 4 min", encoreDuration(124 * 60_000L))
        assertEquals("2 h", encoreDuration(120 * 60_000L))
        assertEquals("1 min", encoreDuration(10_000L))
    }
}

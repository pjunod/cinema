package tv.plurx.app.librarychannels

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelCapabilities
import tv.plurx.app.data.LibraryChannelOccurrence
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.data.LibraryChannelRecipe
import tv.plurx.app.data.LibraryChannelResolved
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.LiveTvSwitcher
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher

/** Encore's Channels on a television (ENCORE-TV-FOCUS-MAPS.md §1). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreLibraryChannelsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)
    private val asked = mutableListOf<Long>()
    private val opened = mutableListOf<Long>()
    private var episodes = emptySet<Long>()
    private val now = System.currentTimeMillis()

    private fun channel(id: String, name: String, enabled: Boolean = true, generation: String? = "g", favourite: Boolean = false) =
        LibraryChannel(id, 1, name, enabled = enabled, revision = 1, recipe = LibraryChannelRecipe(), active_generation_id = generation, favourite = favourite)

    private fun programme(channel: String, item: Long, title: String, start: Long, length: Long = 7_200_000) =
        LibraryChannelProgramme("library", channel, "g", 0, 0, start, start + length, item, item, title)

    private val harbor = channel("a", "Harbor Nights", favourite = true)
    private val channels = listOf(
        harbor, channel("b", "Saturday Matinee", generation = null), channel("c", "Northfield Day"),
        channel("d", "Short Docs", enabled = false), channel("e", "Late Noir"),
    )
    private val programmes = listOf(
        programme("a", 1, "The Long Tide", now - 3_000_000), programme("a", 9, "Night Ferry", now + 4_200_000),
        programme("c", 3, "Pilot", now - 3_000_000), programme("e", 5, "Glasshouse", now - 3_000_000),
    )

    private val playing = LibraryChannelPlayerState(
        channels, programmes, harbor,
        LibraryChannelResolved("library", "a", 1, "g", LibraryChannelOccurrence(0, 0), now, now - 3_000_000, now + 4_200_000, 1, 1, 0, LibraryChannelCapabilities(true, true, false, false)),
        title = "The Long Tide", message = "Following live · seeking and watch history are off",
    )

    @Suppress("UNCHECKED_CAST")
    private fun open(state: LibraryChannelPlayerState, onGuide: (() -> Unit)? = null, onFullscreen: (() -> Unit)? = null) {
        val controller = LibraryChannelPlayer.get(ApplicationProvider.getApplicationContext<Application>())
        fun field(name: String) = LibraryChannelPlayer::class.java.getDeclaredField(name).apply { isAccessible = true }
        // No server: a start goes nowhere, which is a start that failed.
        field("api").set(controller, null)
        (field("mutableState").get(controller) as MutableStateFlow<LibraryChannelPlayerState>).value = state
        rig.host {
            val current by controller.state.collectAsState()
            CompositionLocalProvider(LocalLiveTvSwitcher provides LiveTvSwitcher(LiveTvView.entries) {}) {
                EncoreLibraryChannels(
                    controller, current, { _, _, _ -> },
                    detail = { id ->
                        asked += id
                        ItemDetail(
                            if (id in episodes) Item(id = id, kind = "episode", title = "Frost Line", show_title = "Northfield", season_number = 1, episode_number = 7)
                            else Item(id = id, kind = "movie", title = "t$id"),
                            files = listOf(MediaFileDto(id = id, filename = "f", width = 3840, height = 2160)),
                        )
                    },
                    onOpenTitle = { opened += it }, onGuide = onGuide, onFullscreen = onFullscreen,
                )
            }
        }
    }

    private fun assertFocus(text: String) = assertTrue("focus is on '${rig.focused}', not '$text'", text in rig.focused)

    private fun nothingSays(text: String, exact: Boolean = true) =
        compose.onAllNodes(hasText(text, substring = !exact)).fetchSemanticsNodes().isEmpty()

    @Test fun aRowSaysOffGettingReadyOrNothingScheduled() {
        val on = programme("a", 1, "The Long Tide", now - 1)
        assertEquals("Switched off", channelRowLine(channel("x", "x", enabled = false), on, null, null))
        assertEquals("Getting ready", channelRowLine(channel("x", "x", generation = null), null, null, null))
        assertEquals("Nothing scheduled", channelRowLine(channel("x", "x", generation = null).copy(build_state = "failed"), null, null, null))
        assertEquals("Nothing scheduled", channelRowLine(channel("x", "x"), null, null, null))
        assertEquals("The Long Tide", channelRowLine(channel("x", "x"), on, null, null))
        val episode = ItemDetail(Item(id = 1, kind = "episode", title = "Pilot", show_title = "Northfield", season_number = 1, episode_number = 7))
        assertEquals("Northfield · S1 · E7", channelRowLine(channel("x", "x"), on, null, episode))
    }

    @Test fun aRefusalIsSaidWithoutItsCodes() {
        assertEquals("Its file is missing.", channelFailureReason("its file is missing (file_missing, HTTP 409)"))
        assertNull(channelFailureReason("The scheduled programme could not start (HTTP 500)."))
        assertNull(channelFailureReason("HTTP 404 "))
        assertNull(channelFailureReason("Unable to resolve host"))
    }

    @Test fun thePageArrivesOnThePlayingChannelAndWalksTheFocusMap() {
        open(playing)
        assertFocus("Harbor Nights")
        rig.press(Key.DirectionRight); assertFocus("Harbor Nights")
        rig.press(Key.DirectionLeft); assertFocus("Pause")
        rig.press(Key.DirectionRight); assertFocus("Watch from start")
        rig.press(Key.DirectionRight); assertFocus("Favorited")
        rig.press(Key.DirectionRight); assertFocus("Harbor Nights")
        rig.press(Key.DirectionUp); assertFocus("Channels")
        // Back on the picture's side, and across to the row again.
        rig.press(Key.DirectionDown); rig.press(Key.DirectionRight, 3); assertFocus("Harbor Nights")
        assertTrue(rig.shows("5 channels"))
        assertTrue(rig.shows("Night Ferry"))
        assertTrue(rig.shows("4K"))
        assertTrue(nothingSays("Record"))
        assertTrue(nothingSays("%", exact = false))
        // Nothing to go to yet, so neither is offered.
        assertTrue(nothingSays("View"))
        assertTrue(nothingSays("Full screen"))
    }

    @Test fun theViewChipAndFullScreenAppearWithSomewhereToGo() {
        var full = 0
        open(playing, onGuide = {}, onFullscreen = { full++ })
        assertTrue(rig.shows("View"))
        rig.press(Key.DirectionLeft); assertFocus("Full screen")
        rig.press(Key.DirectionCenter)
        assertEquals(1, full)
    }

    /** Forty channels, each with a programme of its own. */
    private val many = (0 until 40).map { channel("m$it", "Channel $it") }
    private val manyOn = many.mapIndexed { i, it -> programme(it.id, 100L + i, "Programme $i", now - 60_000) }

    @Test fun everyRowOnScreenIsAskedAboutOnceAndNoOther() {
        open(LibraryChannelPlayerState(many, manyOn, message = scheduledChannels(40)))
        val first = asked.toList()
        // A television shows some eight rows of the forty.
        assertTrue("$first", first.size in 6..10)
        assertEquals((100L until 100L + first.size).toList(), first)
        rig.press(Key.DirectionDown, 12); rig.press(Key.DirectionUp, 12); rig.press(Key.DirectionDown, 12)
        assertEquals(asked.distinct(), asked)
        assertTrue("$asked", asked.size in 12..24)
    }

    @Test fun aRowTakesItsPosterAndItsShowFromTheSameReply() {
        episodes = setOf(3L)
        open(playing)
        assertTrue(rig.shows("Northfield · S1 · E7"))
        assertEquals(listOf(1L, 3L, 5L), asked.sorted())
    }

    @Test fun threeAreAskedAboutAtOnceAndARowThatLeavesGivesItsPlaceUp() = kotlinx.coroutines.test.runTest {
        val put = mutableListOf<Long>()
        val answers = mutableMapOf<Long, kotlinx.coroutines.CompletableDeferred<ItemDetail>>()
        val lookup = ProgrammeLookup(backgroundScope) { id -> put += id; answers.getOrPut(id) { kotlinx.coroutines.CompletableDeferred() }.await() }
        val rows = (1L..6L).map { id -> launch { lookup.want(id) } }
        testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L), put)
        // The first is under way, so it finishes; the fourth has not started, so it never does.
        rows[0].cancel(); rows[3].cancel()
        answers.getValue(1).complete(ItemDetail(Item(id = 1, kind = "movie", title = "t")))
        answers.getValue(2).completeExceptionally(IllegalStateException("no"))
        testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L, 5L, 6L), put)
        assertEquals("t", lookup[1]?.item?.title)
        lookup.want(1); lookup.want(2); testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L, 5L, 6L), put)
        // Refreshing the page is what lets the one that failed be asked about again.
        answers.values.forEach { it.complete(ItemDetail(Item(id = 9, kind = "movie", title = "t"))) }
        answers.remove(2)
        testScheduler.runCurrent()
        lookup.retry(); lookup.want(1); lookup.want(2); testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L, 5L, 6L, 2L), put)
    }

    @Test fun aChannelThatIsNotReadyIsReachedAndNotStarted() {
        open(playing)
        rig.press(Key.DirectionDown); assertFocus("Saturday Matinee")
        assertTrue(rig.shows("Getting ready"))
        rig.press(Key.DirectionCenter); assertFocus("Saturday Matinee")
        assertTrue(rig.shows("The Long Tide"))
        assertTrue(nothingSays("Couldn't play", exact = false))
        assertTrue(rig.shows("Switched off"))
        assertTrue(nothingSays("%", exact = false))
    }

    @Test fun aProgrammeThatCannotPlayOffersAnotherTryAndItsTitle() {
        open(LibraryChannelPlayerState(channels, programmes, message = scheduledChannels(5)))
        assertFocus("Harbor Nights")
        rig.press(Key.DirectionCenter)
        assertFocus("Try again")
        assertTrue(rig.shows("Couldn't play The Long Tide"))
        assertTrue(rig.shows("Harbor Nights moves on to Night Ferry at"))
        rig.press(Key.DirectionRight); assertFocus("Open The Long Tide")
        rig.press(Key.DirectionCenter)
        assertEquals(listOf(1L), opened)
        rig.press(Key.DirectionDown); assertFocus("Harbor Nights")
    }

    @Test fun noChannelsSaysWhereToMakeOneAndKeepsFocusOnTheViews() {
        open(LibraryChannelPlayerState(message = "No Library channels yet. An administrator can make the first one."))
        assertTrue(rig.shows("No channels yet"))
        assertTrue(rig.shows("Make one on your phone, your tablet or the web"))
        assertFocus("Channels")
        assertTrue(nothingSays("Favorites"))
    }

    @Test fun loadingShowsNoWordsForTheRowsStillToCome() {
        open(LibraryChannelPlayerState())
        assertFocus("Channels")
        assertTrue(nothingSays("channels", exact = false))
        assertTrue(nothingSays("No channels yet"))
    }
}

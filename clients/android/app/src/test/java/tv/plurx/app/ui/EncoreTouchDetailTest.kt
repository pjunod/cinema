package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.PlaybackDefaults
import tv.plurx.app.data.PlaybackTrackDefault
import tv.plurx.app.data.Rollup
import tv.plurx.app.data.Watch

private const val PHONE = "w412dp-h892dp-port-xhdpi"
private const val TABLET = "sw800dp-w1280dp-h800dp-land-xhdpi"

/** Encore's title and show page on a phone and a tablet (ENCORE-DESIGN-CONTRACT.md §5.2, §5.3). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = PHONE)
// Lines have to break where a phone breaks them.
@org.robolectric.annotation.GraphicsMode(org.robolectric.annotation.GraphicsMode.Mode.NATIVE)
class EncoreTouchDetailTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val did = mutableListOf<String>()
    private var away = false
    private var awaySeason: Long? = null

    private val show = Item(id = 1, kind = "show", title = "Harbor Lights", overview = "A ledger. ".repeat(60))
    private fun season(number: Int) = Item(id = 1L + number, kind = "season", title = "Season $number", season_number = number, parent_id = 1, rollup = Rollup(leaves = 6, watched = if (number == 1) 6 else 3))
    private fun episodes(season: Int) = (1..6).map {
        Item(
            id = season * 10L + it, kind = "episode", title = "Part $season.$it", show_title = "Harbor Lights", season_number = season, episode_number = it, parent_id = 1L + season,
            runtime_ms = 3_000_000, overview = "A ledger. ".repeat(60),
            watch = if (season == 1 || it < 4) Watch(position_ms = 0, duration_ms = 3_000_000, watched = true) else if (it == 4) Watch(position_ms = 1_500_000, duration_ms = 3_000_000) else null,
        )
    }
    private val file = MediaFileDto(
        id = 90, filename = "part.2160p.mkv", available = true, probed = true, video_codec = "hevc", width = 3840, height = 2160, duration_ms = 3_000_000,
        audio_streams = listOf(AudioStream(index = 1, codec = "eac3", language = "en", channels = 6)),
        playback_defaults = PlaybackDefaults(audio = PlaybackTrackDefault(selected_index = 1), subtitle = PlaybackTrackDefault()),
    )

    private fun page(id: Long, fold: WindowFold? = null) {
        val vm = rig.viewModel { name, given ->
            if (away || name == "item" && given[0] == awaySeason) error("The server is away")
            when (name) {
                "item" -> when (val wanted = given[0] as Long) {
                    1L -> ItemDetail(show, children = listOf(season(1), season(2)))
                    2L, 3L -> ItemDetail(season(wanted.toInt() - 1), children = episodes(wanted.toInt() - 1), ancestors = listOf(show))
                    else -> ItemDetail(episodes((wanted / 10).toInt()).first { it.id == wanted }, listOf(file), ancestors = listOf(show, season((wanted / 10).toInt())))
                }
                "annotations" -> ItemAnnotations()
                else -> error("No $name in this test")
            }
        }
        rig.host(touch = true) {
            CompositionLocalProvider(LocalWindowFold provides fold) {
                DetailScreen(
                    vm = vm, itemId = id, onOpenItem = { did += "open $it" },
                    onPlay = { item, _, from, _ -> did += "play $item from ${from / 60_000}" }, onViewPhoto = {}, onRead = { _, _ -> }, onReadPdf = { _, _ -> },
                    onMakeChannel = { did += "channel" }, onBack = { did += "back" },
                )
            }
        }
        rig.settle()
    }

    private fun control(name: String): SemanticsNodeInteraction = compose.onAllNodes((hasText(name) or hasContentDescription(name)) and hasClickAction()).onLast()
    private fun reach(name: String, list: String = "encore-detail") {
        compose.onNode(hasTestTag(list)).performScrollToNode(hasText(name, substring = true) or hasContentDescription(name, substring = true))
        rig.settle()
    }

    @Test fun anEpisodesActionsAreOneAmberAndThreeEqual() {
        page(24)
        val resume = control("Resume S2 · E4 · 25 min left")
        resume.assertHeightIsAtLeast(48.dp)
        val three = listOf("Start over", "Watchlist", "Download").map { control(it).assertHeightIsAtLeast(48.dp).fetchSemanticsNode().boundsInRoot }
        assertTrue("equal widths", three.maxOf { it.width } - three.minOf { it.width } <= 1f)
        assertEquals("one row", 1, three.map { it.top }.toSet().size)
        listOf("Back", "More").forEach { control(it).assertHeightIsAtLeast(48.dp) }
        rig.tap("Resume S2 · E4 · 25 min left")
        rig.tap("Start over")
        rig.tap("Back")
        assertEquals(listOf("play 24 from 25", "play 24 from 0", "back"), did)
    }

    @Test fun theLineOpensTheTracksAndTechnicalLinesAreBehindMore() {
        page(24)
        assertTrue(rig.shows("English"))
        listOf("VOD", "Preparation", "Diagnostics", "Info").forEach { assertFalse(it, rig.shows(it)) }
        rig.tap("More")
        rig.tap("File details")
        rig.await("Preparation")
        rig.pressBack()
        rig.tap("More")
        rig.tap("Make a channel")
        assertEquals(listOf("channel"), did)
    }

    @Test fun watchedEpisodesFoldAndAStillPlaysWhileItsWordsOpenThePage() {
        page(24)
        reach("Episodes 1 to 3 watched")
        assertFalse(rig.shows("1. Part 2.1"))
        reach("5. Part 2.5")
        rig.tap("5. Part 2.5")
        rig.tap("Play 5. Part 2.5")
        assertEquals(listOf("open 25", "play 25 from 0"), did)
        reach("Episodes 1 to 3 watched")
        rig.tap("Episodes 1 to 3 watched")
        reach("1. Part 2.1")
    }

    @Test fun aShowResumesItsEpisodeAndChangesSeasonInPlace() {
        page(1)
        rig.await("Resume S2 · E4 · 25 min left")
        reach("Season 1")
        reach("Play 4. Part 2.4")
        reach("Season 1")
        rig.tap("Season 1")
        reach("1. Part 1.1")
        assertTrue(did.isEmpty())
    }

    /** Another season chosen on a season's own page never lists that page's episodes under its name. */
    @Test fun aSeasonThatCannotLoadSaysSoAndOffersAnotherTry() {
        awaySeason = 3L
        page(2)
        reach("1. Part 1.1")
        reach("Season 2")
        rig.tap("Season 2")
        rig.await("This season could not be loaded.")
        assertFalse(rig.shows("Part 1."))
        awaySeason = null
        rig.tap("Try again")
        reach("4. Part 2.4")
        assertFalse(rig.shows("Part 1."))
        rig.tap("Play 4. Part 2.4")
        assertEquals(listOf("play 24 from 25"), did)
    }

    /** 360 dp high: the picture used to fill it, with the title and Play below the fold. */
    @Test @Config(qualifiers = "w780dp-h360dp-land-xhdpi") fun aLowPhoneOnItsSideOpensOnTheTitleAndItsActions() {
        page(24)
        val play = control("Resume S2 · E4 · 25 min left").getUnclippedBoundsInRoot()
        assertTrue("$play", play.bottom <= 360.dp - 72.dp)
    }

    @Test fun aLongSynopsisIsClampedUntilItIsTapped() {
        page(24)
        val words = compose.onNode(hasText("A ledger.", substring = true) and hasClickAction())
        val clamped = words.fetchSemanticsNode().size.height
        words.performSemanticsActionAndSettle()
        assertTrue(compose.onNode(hasText("A ledger.", substring = true) and hasClickAction()).fetchSemanticsNode().size.height > clamped * 2)
    }

    private fun SemanticsNodeInteraction.performSemanticsActionAndSettle() {
        fetchSemanticsNode().config.getOrNull(SemanticsActions.OnClick)!!.action!!.let { act -> compose.runOnIdle { act() } }
        rig.settle()
    }

    @Test fun aTitleThatCouldNotLoadHasBackAndAnotherTry() {
        away = true
        page(24)
        rig.await("The server is away")
        rig.tap("Back")
        assertEquals(listOf("back"), did)
        away = false
        rig.tap("Try again")
        rig.await("Resume S2 · E4 · 25 min left")
    }

    @Test @Config(qualifiers = TABLET) fun tabletKeepsArtworkAboveActionsAndStartsAtTheCurrentEpisode() {
        page(24)
        val title = compose.onAllNodes(hasText("Harbor Lights")).onLast().fetchSemanticsNode().boundsInRoot
        val play = control("Resume S2 · E4").fetchSemanticsNode().boundsInRoot
        val about = compose.onNode(hasText("About")).fetchSemanticsNode().boundsInRoot
        val playback = compose.onNode(hasTestTag("encore-playback")).fetchSemanticsNode().boundsInRoot
        assertTrue(play.top >= title.bottom && about.top >= play.bottom)
        assertTrue(playback.left > about.right)
        reach("4. Part 2.4")
        assertFalse(rig.shows("1. Part 2.1"))
        rig.tap("Earlier episodes (3)")
        reach("1. Part 2.1")
        reach("Season 1")
        rig.tap("Season 1")
        reach("1. Part 1.1")
    }

    @Test fun aRewatchHasOneStateAndVersionsKeepComparableFacts() {
        val resuming = episodes(2)[3]
        assertEquals("Rewatching · 25 min left", encoreEpisodeState(resuming.copy(watch = resuming.watch!!.copy(watched = true))))
        assertEquals("— · —", encoreFileStats(file))
        val copy = file.copy(size = 83_600_000_000, bitrate = 56_600_000, hdr = "dolby_vision", hdr_format = "Dolby Vision · Profile 8", dv_profile = 8, dv_bl_compat_id = 1)
        val choice = encoreTrackChoices(copy, listOf(copy), tv.plurx.app.player.PreplayTracks(), {}, {}).third.single()
        assertTrue(choice.label.startsWith("4K · DVP8.1"))
        val sdr = file.copy(hdr = "sdr", hdr_format = null)
        val other = encoreTrackChoices(sdr, listOf(sdr), tv.plurx.app.player.PreplayTracks(), {}, {}).third.single()
        assertTrue(other.label.startsWith("4K · SDR"))
        assertTrue(tv.plurx.app.ui.components.qualityFacts(copy).any { it.accessibilityLabel == "Dolby Vision Profile 8.1 (HDR10-compatible)" })
        assertTrue(choice.detail.orEmpty().contains("83.6 GB · 56.6 Mb/s"))
        assertTrue(choice.detail.orEmpty().contains(copy.filename))
        assertEquals("4K DVP7", encoreVersionName(copy.copy(dv_profile = 7)))
    }

    @Test fun halfFoldedTheWordsStayAboveTheHingeAndTheActionsBelow() {
        val metrics = compose.activity.resources.displayMetrics
        val middle = metrics.heightPixels / 2
        page(24, WindowFold(FoldState.HalfOpened, FoldAxis.Horizontal, 0, middle, metrics.widthPixels, middle))
        assertTrue(compose.onAllNodes(hasText("S2 · E4 · Part", substring = true)).fetchSemanticsNodes().first().boundsInRoot.bottom <= middle)
        assertTrue(control("Resume S2 · E4 · 25 min left").fetchSemanticsNode().boundsInRoot.top >= middle)
        rig.tap("More")
        assertTrue(rig.shows("File details"))
    }

    @Test fun theMainActionSaysWhatItPlays() {
        val film = Item(id = 5, kind = "movie", title = "Tide", runtime_ms = 6_000_000, watch = Watch(position_ms = 3_000_000, duration_ms = 6_000_000))
        assertEquals("Resume · 50 min left", encorePlayLabel(film, null, canResume = true))
        assertEquals("Play", encorePlayLabel(film.copy(watch = null), null, canResume = false))
        assertEquals("Play S1 · E1", encorePlayLabel(show, EpisodePlaybackTarget(episodes(1).first(), PlaybackTarget(11, 90, 0)), canResume = false))
        assertEquals(3, foldedEpisodes(episodes(2)))
        assertEquals(0, foldedEpisodes(episodes(1)))
    }

    @Test @Config(qualifiers = "sw412dp-w892dp-h412dp-land-xhdpi") fun aSidewaysPhonesPlayIsClearOfTheBar() {
        page(24)
        // The bar is 64 dp high, 12 dp above the system's own 24.
        val foot = control("Resume S2 · E4 · 25 min left").fetchSemanticsNode().boundsInRoot.bottom / compose.activity.resources.displayMetrics.density
        assertTrue("Play ends at $foot of 412 dp", foot <= 412 - 100)
    }

    @Test fun aFileWithoutSoundSaysNothingOfIt() {
        assertEquals("Subtitles off · 4K", encoreSelectionLine(encoreSelection(file.copy(audio_streams = emptyList()), tv.plurx.app.player.PreplayTracks())).replace(" HDR10", ""))
        assertTrue(encoreSelectionLine(encoreSelection(file, tv.plurx.app.player.PreplayTracks())).startsWith("English"))
    }
}

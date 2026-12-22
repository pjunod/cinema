package tv.plurx.app.ui

import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.livetv.liveTvHoldsPicture
import tv.plurx.app.livetv.LiveTvUprightMinGuide
import tv.plurx.app.livetv.liveTvTabletopPicture

class WindowFoldTest {
    // Pixel 10 Pro Fold inner screen, 2076 x 2152 px, hinge down the middle.
    private val bookHinge = FoldReading(halfOpened = false, horizontal = false, left = 1038, top = 0, right = 1038, bottom = 2152)
    private val tableHinge = FoldReading(halfOpened = true, horizontal = true, left = 0, top = 1038, right = 2152, bottom = 1038)

    @Test
    fun aHingeThatDividesTheWindowIsReported() {
        assertEquals(
            WindowFold(FoldState.Flat, FoldAxis.Vertical, 1038, 0, 1038, 2152),
            windowFold(listOf(bookHinge), 2076, 2152, television = false, pictureInPicture = false),
        )
        assertEquals(
            WindowFold(FoldState.HalfOpened, FoldAxis.Horizontal, 0, 1038, 2152, 1038),
            windowFold(listOf(tableHinge), 2152, 2076, television = false, pictureInPicture = false),
        )
    }

    @Test
    fun televisionAndPictureInPictureIgnoreTheFold() {
        assertNull(windowFold(listOf(bookHinge), 2076, 2152, television = true, pictureInPicture = false))
        assertNull(windowFold(listOf(bookHinge), 2076, 2152, television = false, pictureInPicture = true))
    }

    @Test
    fun noFeatureOrAWindowBesideTheHingeIsNoFold() {
        assertNull(windowFold(emptyList(), 2076, 2152, television = false, pictureInPicture = false))
        // Split screen: the window ends at the hinge, so nothing is divided.
        assertNull(windowFold(listOf(bookHinge.copy(left = 1038, right = 1038)), 1038, 2152, false, false))
        // A hinge that does not run the window's full height does not split it.
        assertNull(windowFold(listOf(bookHinge.copy(top = 400)), 2076, 2152, false, false))
    }

    @Test
    fun theSpanIsMeasuredInTheNodesOwnCoordinates() {
        val fold = WindowFold(FoldState.Flat, FoldAxis.Vertical, 1038, 0, 1038, 2152)
        // A pane right of a 231 px navigation rail.
        assertEquals(FoldSpan(FoldState.Flat, FoldAxis.Vertical, 807, 807, 1845), foldSpanIn(fold, 231, 0, IntSize(1845, 2152)))
        // A pane that ends before the hinge is not crossed by it.
        assertNull(foldSpanIn(fold, 0, 0, IntSize(1000, 2152)))
        assertNull(foldSpanIn(null, 0, 0, IntSize(2076, 2152)))
    }

    @Test
    fun theDetailPageSplitsAtTheHingeOrNotAtAll() {
        val span = FoldSpanDp(FoldState.Flat, FoldAxis.Vertical, 337.dp, 337.dp)
        assertEquals(DetailSplit(337.dp, 0.dp), detailSplit(763.dp, span, hasChildren = true, television = false))
        // Nothing to put on the right: one column.
        assertNull(detailSplit(763.dp, span, hasChildren = false, television = false))
        // Meridian's 208 dp rail leaves about 218 dp left of the hinge: one column.
        assertNull(detailSplit(643.dp, span.copy(start = 218.dp, end = 218.dp), hasChildren = true, television = false))
        // A horizontal hinge or none at all: one column.
        assertNull(detailSplit(763.dp, span.copy(axis = FoldAxis.Horizontal), hasChildren = true, television = false))
        assertNull(detailSplit(763.dp, null, hasChildren = true, television = false))
        assertNull(detailSplit(763.dp, span, hasChildren = true, television = true))
    }

    @Test
    fun theDetailPageHalfFoldsOnlyAtAHalfOpenHingeAcrossIt() {
        // A clamshell propped up: 408 x 997 dp, hinge at 498 dp.
        val upright = FoldSpanDp(FoldState.HalfOpened, FoldAxis.Horizontal, 498.dp, 498.dp)
        assertEquals(DetailTabletop(490.dp, 506.dp), detailTabletop(997.dp, upright, "show", television = false))
        // A book foldable on a table, under a 48 dp toolbar: the page is 835 dp, the hinge 393 dp into it.
        val table = upright.copy(start = 393.dp, end = 393.dp)
        assertEquals(DetailTabletop(385.dp, 401.dp), detailTabletop(835.dp, table, "movie", television = false))
        // A hinge with a physical gap: the list starts past its far edge.
        assertEquals(DetailTabletop(490.dp, 530.dp), detailTabletop(997.dp, upright.copy(end = 522.dp), "episode", television = false))
        for (kind in listOf("season", "episode", "video", "audiobook", "collection")) {
            assertEquals(kind, DetailTabletop(490.dp, 506.dp), detailTabletop(997.dp, upright, kind, television = false))
        }
        // Photos and books keep the flat page.
        assertNull(detailTabletop(997.dp, upright, "photo", television = false))
        assertNull(detailTabletop(997.dp, upright, "book", television = false))
        // Flat, vertical, none, or a television: flat page.
        assertNull(detailTabletop(997.dp, upright.copy(state = FoldState.Flat), "show", television = false))
        assertNull(detailTabletop(997.dp, upright.copy(axis = FoldAxis.Vertical), "show", television = false))
        assertNull(detailTabletop(997.dp, null, "show", television = false))
        assertNull(detailTabletop(997.dp, upright, "show", television = true))
        // Either side too short: flat page.
        assertNull(detailTabletop(997.dp, upright.copy(start = 247.dp, end = 247.dp), "show", television = false))
        assertEquals(DetailTabletop(240.dp, 256.dp), detailTabletop(997.dp, upright.copy(start = 248.dp, end = 248.dp), "show", television = false))
        assertNull(detailTabletop(745.dp, upright, "show", television = false))
        assertEquals(DetailTabletop(490.dp, 506.dp), detailTabletop(746.dp, upright, "show", television = false))
    }

    @Test
    fun halfFoldedBackScrollsNothingAndTheRestFollowsTheSingleColumn() {
        val episodes = (1L..3L).map { Item(id = it, kind = "episode", title = "E$it") }
        val detail = ItemDetail(item = Item(id = 9, kind = "season", title = "Season 1"), children = episodes)
        for (marquee in listOf(true, false)) {
            val keys = detailRemoteKeys(marquee, listOf("detail:back", "detail:play"), listOf("choice:Audio"), detail)
            keys.forEach { key ->
                val target = detailRemoteTarget(key, marquee, detail, split = false, tabletop = true)
                if (key == "detail:back") assertEquals(DetailPane.Top to 0, target)
                else assertEquals(key, DetailPane.Main to detailRemoteListIndex(key, marquee, detail), target)
            }
        }
        // Flat, Back still scrolls the list to its top.
        assertEquals(DetailPane.Main to 0, detailRemoteTarget("detail:back", false, detail, split = false))
    }

    @Test
    fun episodeRowsSayHowMuchIsLeft() {
        val episode = Item(id = 1, kind = "episode", title = "Low Water", runtime_ms = 2_520_000)
        assertEquals("42m", episodeStatusLine(episode))
        assertNull(episodeProgress(episode))
        val started = episode.copy(watch = tv.plurx.app.data.Watch(position_ms = 780_000, duration_ms = 2_520_000))
        assertEquals("42m · 29 min left", episodeStatusLine(started))
        assertEquals(780_000f / 2_520_000f, episodeProgress(started)!!, 0.001f)
        val watched = episode.copy(watch = tv.plurx.app.data.Watch(position_ms = 2_500_000, watched = true))
        assertEquals("42m · watched", episodeStatusLine(watched))
        assertNull(episodeProgress(watched))
        // The last seconds still say a minute.
        assertEquals("42m · 1 min left", episodeStatusLine(episode.copy(watch = tv.plurx.app.data.Watch(position_ms = 2_510_000))))
    }

    @Test
    fun theReaderPairsPagesLikeABook() {
        val portrait: (Int) -> Boolean = { false }
        assertEquals(ReaderSpread(listOf(0), SpreadLayout.Recto), readerSpread(0, 214, twoUp = true, landscape = portrait))
        assertEquals(ReaderSpread(listOf(1, 2), SpreadLayout.Pair), readerSpread(1, 214, true, portrait))
        assertEquals(ReaderSpread(listOf(1, 2), SpreadLayout.Pair), readerSpread(2, 214, true, portrait))
        // Pages 62-63 (zero-based 61, 62): the even page is on the left.
        assertEquals(ReaderSpread(listOf(61, 62), SpreadLayout.Pair), readerSpread(62, 214, true, portrait))
        // A last even page with no partner stays on the left.
        assertEquals(ReaderSpread(listOf(213), SpreadLayout.Verso), readerSpread(213, 214, true, portrait))
        assertEquals("Pages 62–63 of 214", readerPageLabel(listOf(61, 62), 214))
        assertEquals("Page 1 of 214", readerPageLabel(listOf(0), 214))
    }

    @Test
    fun aLandscapePageStandsAloneAndThePairingDoesNotShift() {
        val landscape: (Int) -> Boolean = { it == 6 } // page 7
        assertEquals(ReaderSpread(listOf(5), SpreadLayout.Verso), readerSpread(5, 12, true, landscape))
        assertEquals(ReaderSpread(listOf(6), SpreadLayout.Across), readerSpread(6, 12, true, landscape))
        assertEquals(ReaderSpread(listOf(7, 8), SpreadLayout.Pair), readerSpread(7, 12, true, landscape))
    }

    @Test
    fun withoutAHingeTheReaderShowsOnePage() {
        assertEquals(ReaderSpread(listOf(4), SpreadLayout.Single), readerSpread(4, 12, twoUp = false) { error("not asked") })
        assertEquals(ReaderSpread(listOf(11), SpreadLayout.Single), readerSpread(40, 12, twoUp = false) { false })
    }

    @Test
    fun theSplitPageScrollsTheListTheKeyIsIn() {
        val episodes = (1L..3L).map { Item(id = it, kind = "episode", title = "E$it") }
        val detail = ItemDetail(item = Item(id = 9, kind = "season", title = "Season 1"), children = episodes)
        assertEquals(DetailPane.Children to 3, detailRemoteTarget("detail-episode:2", marquee = true, detail = detail, split = true))
        assertEquals(DetailPane.Main to 1, detailRemoteTarget("choice:Audio", marquee = true, detail = detail, split = true))
        assertEquals(DetailPane.Main to 0, detailRemoteTarget("detail:play", marquee = false, detail = detail, split = true))
        // One column: unchanged.
        assertEquals(
            DetailPane.Main to detailRemoteListIndex("detail-episode:2", false, detail),
            detailRemoteTarget("detail-episode:2", marquee = false, detail = detail, split = false),
        )
    }

    @Test
    fun liveTvGoesTabletopOnlyHalfFoldedAcrossTheScreen() {
        val table = FoldSpanDp(FoldState.HalfOpened, FoldAxis.Horizontal, 330.dp, 330.dp)
        assertEquals(330.dp, liveTvTabletopPicture(NodeFold(850.dp, 760.dp, table)))
        assertNull(liveTvTabletopPicture(NodeFold(850.dp, 760.dp, table.copy(state = FoldState.Flat))))
        assertNull(liveTvTabletopPicture(NodeFold(850.dp, 760.dp, table.copy(axis = FoldAxis.Vertical))))
        // Too little room for the guide below the hinge.
        assertNull(liveTvTabletopPicture(NodeFold(850.dp, 450.dp, table)))
        assertNull(liveTvTabletopPicture(NodeFold(850.dp, 760.dp, null)))
        assertNull(liveTvTabletopPicture(null))
        // An upright clamshell keeps the phone browser, which needs more below the hinge.
        val upright = FoldSpanDp(FoldState.HalfOpened, FoldAxis.Horizontal, 498.dp, 498.dp)
        assertEquals(498.dp, liveTvTabletopPicture(NodeFold(408.dp, 997.dp, upright), LiveTvUprightMinGuide))
        assertNull(liveTvTabletopPicture(NodeFold(408.dp, 780.dp, upright), LiveTvUprightMinGuide))
    }

    @Test
    fun seasonsFillTheRightPaneAsAGrid() {
        val seasons = (1L..6L).map { Item(id = it, kind = "season", title = "Season $it") }
        val show = ItemDetail(item = Item(id = 9, kind = "show", title = "Saltmarsh"), children = seasons)
        // 426 dp right of the hinge with 24 dp margins: two 132 dp posters a row.
        val columns = detailChildColumns(426.dp, 24.dp)
        assertEquals(2, columns)
        assertEquals(DetailPane.Children to 2, detailRemoteTarget("detail-child:1", false, show, split = true, childColumns = columns))
        assertEquals(DetailPane.Children to 4, detailRemoteTarget("detail-child:5", false, show, split = true, childColumns = columns))
        assertEquals(1, detailChildColumns(100.dp, 24.dp))
    }

    @Test
    fun aSpreadIsDrawnOnlyWithItsOwnPages() {
        val pair = ReaderSpread(listOf(1, 2), SpreadLayout.Pair)
        val next = ReaderSpread(listOf(3, 4), SpreadLayout.Pair)
        val rendered = RenderedSpread(pair, Result.success(listOf("p2", "p3")))
        assertEquals(listOf("p2", "p3"), renderedFor(rendered, pair)?.getOrNull())
        // Turning the page: the old bitmaps are not drawn under the new spread.
        assertNull(renderedFor(rendered, next))
        // A single old page never fills a pair.
        assertNull(renderedFor(RenderedSpread(pair, Result.success(listOf("p2"))), pair))
        assertNull(renderedFor<String>(null, pair))
    }

    @Test
    fun liveTvKeepsTheTabletopPictureWhileAChannelTunes() {
        // Playing, and a refresh while playing.
        assertTrue(liveTvHoldsPicture(playing = true, busy = false, watching = true))
        assertTrue(liveTvHoldsPicture(playing = true, busy = true, watching = true))
        // Replacing one channel with another, or a first tune: busy, watching, not yet playing.
        assertTrue(liveTvHoldsPicture(playing = false, busy = true, watching = true))
        // Loading the lineup: busy with nothing watched.
        assertFalse(liveTvHoldsPicture(playing = false, busy = true, watching = false))
        // Stopped, or failed (busy cleared).
        assertFalse(liveTvHoldsPicture(playing = false, busy = false, watching = false))
        assertFalse(liveTvHoldsPicture(playing = false, busy = false, watching = true))
    }
}

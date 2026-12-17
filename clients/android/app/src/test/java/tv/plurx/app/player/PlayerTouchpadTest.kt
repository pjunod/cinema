package tv.plurx.app.player

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.BookChapter

class PlayerTouchpadTest {
    @Test
    fun aSwipeSeeksRelativeToWhereTheFilmIs() {
        // A full width is five minutes, half a width two and a half, either way.
        assertEquals(1_300_000L, padScrubMs(1_000_000L, 376f, 376f, 7_200_000L))
        assertEquals(850_000L, padScrubMs(1_000_000L, -188f, 376f, 7_200_000L))
        // One dp on a clamshell's pad is under a second.
        assertTrue(padScrubMs(0L, 1f, 376f, 7_200_000L) < 1_000L)
        // Never outside the film.
        assertEquals(0L, padScrubMs(60_000L, -376f, 376f, 7_200_000L))
        assertEquals(7_200_000L, padScrubMs(7_100_000L, 376f, 376f, 7_200_000L))
        // No known duration: nothing moves.
        assertEquals(60_000L, padScrubMs(60_000L, 376f, 376f, 0L))
    }

    @Test
    fun theEdgesAreStripsAndTheMiddleScrubs() {
        assertEquals(PadZone.Brightness, padZone(10f, 376f, 72f))
        assertEquals(PadZone.Middle, padZone(188f, 376f, 72f))
        assertEquals(PadZone.Volume, padZone(370f, 376f, 72f))
    }

    @Test
    fun aDragKeepsTheAxisItFirstMovedAlong() {
        assertTrue(padHorizontal(10f, 4f))
        assertTrue(padHorizontal(-10f, 9f))
        assertFalse(padHorizontal(3f, -12f))
    }

    @Test
    fun upIsMoreAndOneStripIsTheWholeRange() {
        assertEquals(0.75f, padLevel(0.5f, -50f, 200f), 0.001f)
        assertEquals(0.25f, padLevel(0.5f, 50f, 200f), 0.001f)
        assertEquals(1f, padLevel(0.9f, -400f, 200f), 0.001f)
        assertEquals(0f, padLevel(0.1f, 400f, 200f), 0.001f)
    }

    @Test
    fun theCardSaysHowFarTheSeekGoes() {
        assertEquals("+3:10", signedTime(190_000L))
        assertEquals("−0:42", signedTime(-42_000L))
        assertEquals("+1:00:00", signedTime(3_600_000L))
    }

    @Test
    fun theChapterIsTheOneThatHoldsTheTarget() {
        val chapters = listOf(
            BookChapter(index = 0, title = "Opening", start_ms = 0, end_ms = 300_000),
            BookChapter(index = 1, title = "The Causeway", start_ms = 300_000, end_ms = 900_000),
        )
        assertEquals(0, chapterIndexAt(chapters, 0L))
        assertEquals(1, chapterIndexAt(chapters, 300_000L))
        assertNull(chapterIndexAt(chapters, 900_000L))
        assertNull(chapterIndexAt(emptyList(), 10L))
    }

    @Test
    fun theSwitchJoinsTheOptionsOnlyWhereEveryOptionKeepsItsRoom() {
        // A book foldable on a table: eight options in a 560 dp row.
        assertTrue(touchpadSwitchInRow(835.dp, 7))
        // A clamshell: seven options already fill 360 dp.
        assertFalse(touchpadSwitchInRow(360.dp, 7))
        assertFalse(touchpadSwitchInRow(360.dp, 6))
    }

    @Test
    fun theSeasonListGivesItsRoomToThePad() {
        val upright = PlayerStage.Tabletop(pictureBottom = 322.dp, dockTop = 498.dp, hinge = 498.dp, companionTop = 746.dp)
        assertEquals(null, (upright.withTouchpad(true) as PlayerStage.Tabletop).companionTop)
        assertEquals(upright, upright.withTouchpad(false))
        // Never anywhere but a table.
        val companion = PlayerStage.Companion(479.dp, 426.dp, 426.dp)
        assertEquals(companion, companion.withTouchpad(true))
        assertEquals(PlayerStage.Overlay, PlayerStage.Overlay.withTouchpad(true))
    }

    @Test fun theStripsWidenForTheirWordsOnlyWhereThePadHasRoom() {
        assertEquals("a word that fits keeps the strip", PadStripWidth, padStripWidth(376.dp, 70.dp))
        assertEquals("a narrow pad keeps its strips; the word is left out", PadStripWidth, padStripWidth(376.dp, 96.dp))
        assertEquals("the Fold's wide pad gives the word its width", 96.dp, padStripWidth(840.dp, 96.dp))
    }
}

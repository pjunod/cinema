package tv.plurx.app.livetv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Guide programmes are tiles; before, every cell but the watched one was transparent text. */
class LiveTvTileStyleTest {
    @Test fun everyProgrammeSitsOnATile() {
        for (airing in listOf(false, true)) for (past in listOf(false, true)) for (playing in listOf(false, true)) {
            val style = liveTvTileStyle(airing, past, playing)
            assertEquals(if (airing) LiveTvTileFill.Airing else LiveTvTileFill.Upcoming, style.fill)
        }
    }

    @Test fun pastTitlesDimAndOnlyTheAiringWatchedProgrammeIsMarked() {
        assertTrue(liveTvTileStyle(airing = false, past = true, playing = false).dimmed)
        assertFalse(liveTvTileStyle(airing = true, past = false, playing = false).dimmed)
        assertTrue(liveTvTileStyle(airing = true, past = false, playing = true).watching)
        assertFalse(liveTvTileStyle(airing = false, past = false, playing = true).watching)
    }
}

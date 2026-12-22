package tv.plurx.app.livetv

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.viewerColors

/** Guide programmes are tiles; before, every cell but the watched one was transparent text. */
class LiveTvTileStyleTest {
    private fun contrast(a: Color, b: Color): Float {
        val (dark, light) = listOf(a.luminance(), b.luminance()).sorted()
        return (light + 0.05f) / (dark + 0.05f)
    }

    @Test fun everyProgrammeSitsOnATile() {
        for (airing in listOf(false, true)) for (past in listOf(false, true)) for (playing in listOf(false, true)) {
            val style = liveTvTileStyle(airing, past, playing)
            assertEquals(if (airing) LiveTvTileFill.Airing else LiveTvTileFill.Upcoming, style.fill)
        }
    }

    @Test fun tilesStandOffThePageAndTheGuidePanelsInEveryTheme() {
        // The guide is drawn on the page background, and on Surface in the
        // temporary and fullscreen guide panels: a tile must show on both.
        for (theme in ThemeId.entries) for (dark in listOf(false, true)) {
            val colors = viewerColors(theme, dark)
            for (container in listOf(colors.background, colors.surface)) {
                val upcoming = colors.text.copy(alpha = LiveTvTileFill.Upcoming.tint).compositeOver(container)
                val airing = colors.text.copy(alpha = LiveTvTileFill.Airing.tint).compositeOver(container)
                val label = "$theme dark=$dark on $container"
                assertTrue(label, contrast(upcoming, container) >= 1.15f)
                assertTrue(label, contrast(airing, container) > contrast(upcoming, container))
            }
        }
    }

    @Test fun pastTitlesDimAndOnlyTheAiringWatchedProgrammeIsMarked() {
        assertTrue(liveTvTileStyle(airing = false, past = true, playing = false).dimmed)
        assertFalse(liveTvTileStyle(airing = true, past = false, playing = false).dimmed)
        assertTrue(liveTvTileStyle(airing = true, past = false, playing = true).watching)
        assertFalse(liveTvTileStyle(airing = false, past = false, playing = true).watching)
    }
}

package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import androidx.compose.ui.unit.dp
import tv.plurx.app.data.PosterSize
import tv.plurx.app.ui.components.posterBadgeMetrics

/** Television posters are sized for the 960x540 dp canvas a TV reports. */
class TelevisionPosterSizeTest {
    private val tvHeightDp = 540f
    // PosterCard: 6 dp gap, then the title and the year in labelMedium.
    private val titleBlockDp = 38f

    private fun tvCardHeight(size: PosterSize): Float =
        size.widthDp * FormFactor.Television.posterScale() * 3f / 2f + titleBlockDp

    @Test
    fun aSmallPosterTakesAboutAQuarterOfTheTelevisionScreen() {
        assertTrue(tvCardHeight(PosterSize.Small) <= tvHeightDp / 4f)
    }

    @Test
    fun theGridShowsAtLeastTwoRowsAtEverySize() {
        // The toolbar's back row and group index take about 110 dp.
        PosterSize.entries.forEach { size ->
            assertTrue("$size", 2 * tvCardHeight(size) <= tvHeightDp - 110f)
        }
    }

    @Test
    fun phoneAndTabletSizesAreUnchanged() {
        assertEquals(1f, FormFactor.Compact.posterScale())
        assertEquals(1.08f, FormFactor.Expanded.posterScale())
    }

    @Test
    fun narrowTelevisionPostersUseCompactBadges() {
        val scale = FormFactor.Television.posterScale()
        assertTrue(posterBadgeMetrics((PosterSize.Small.widthDp * scale).dp).compact)
        assertTrue(posterBadgeMetrics((PosterSize.Medium.widthDp * scale).dp).compact)
        PosterSize.entries.forEach { size ->
            assertTrue("$size", !posterBadgeMetrics((size.widthDp * FormFactor.Compact.posterScale()).dp).compact)
        }
    }
}

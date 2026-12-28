package tv.plurx.app.ui

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.pinch
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * The two-page reader keeps pinch-to-zoom (docs/clients/ANDROID-FOLDABLES.md):
 * one two-finger pinch zooms both pages together, 1x to 4x, with a finger on
 * each side of the hinge, and a new spread starts unzoomed.
 */
@RunWith(RobolectricTestRunner::class)
// Native graphics lays the pages out and applies the zoom layer for real.
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// Close to the Pixel 10 Pro Fold's inner screen, opened flat.
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w800dp-h820dp-xhdpi")
class PdfSpreadPinchTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val pair = ReaderSpread(listOf(1, 2), SpreadLayout.Pair)
    private val nextPair = ReaderSpread(listOf(3, 4), SpreadLayout.Pair)
    private var shown by mutableStateOf(pair)
    private val foldStart: Dp = 390.dp
    private val foldEnd: Dp = 410.dp

    private fun showSpread() {
        val pages = listOf(
            Bitmap.createBitmap(600, 800, Bitmap.Config.ARGB_8888),
            Bitmap.createBitmap(600, 800, Bitmap.Config.ARGB_8888),
        )
        // Keyed by the spread, as PdfReaderScreen draws it.
        compose.setContent { key(shown) { PdfSpread(pages, shown, foldStart = foldStart, foldEnd = foldEnd) } }
        compose.waitForIdle()
    }

    /** Where a page's top corners are drawn, after the spread's zoom and pan. */
    private fun drawnTopEdge(page: Int): Pair<Offset, Offset> {
        val node = compose.onNodeWithContentDescription("PDF page $page").fetchSemanticsNode()
        val coordinates = node.layoutInfo.coordinates
        return coordinates.localToRoot(Offset.Zero) to
            coordinates.localToRoot(Offset(coordinates.size.width.toFloat(), 0f))
    }

    private fun drawnWidth(page: Int): Float = drawnTopEdge(page).let { (left, right) -> right.x - left.x }

    /**
     * Two fingers on one row, one each side of the hinge, moving apart or
     * together. [slide] moves the pair as a whole while it pinches, which pans.
     */
    private fun pinch(fromGap: Float, toGap: Float, slide: Offset = Offset.Zero) {
        val density = compose.density.density
        compose.onRoot().performTouchInput {
            val left0 = center - Offset(fromGap / 2f, 0f)
            val right0 = center + Offset(fromGap / 2f, 0f)
            assertTrue("the fingers start either side of the hinge", left0.x < foldStart.value * density && right0.x > foldEnd.value * density)
            pinch(
                start0 = left0,
                end0 = center - Offset(toGap / 2f, 0f) + slide,
                start1 = right0,
                end1 = center + Offset(toGap / 2f, 0f) + slide,
            )
        }
        compose.waitForIdle()
    }

    @Test
    fun aPinchAcrossTheHingeZoomsBothPagesTogether() {
        showSpread()
        val leftBefore = drawnWidth(2)
        val rightBefore = drawnWidth(3)
        assertTrue("pages are laid out", leftBefore > 0f && rightBefore > 0f)

        pinch(fromGap = 200f, toGap = 500f)

        val leftZoom = drawnWidth(2) / leftBefore
        val rightZoom = drawnWidth(3) / rightBefore
        assertTrue("spreading two fingers zooms in, got $leftZoom", leftZoom > 1.5f && leftZoom <= 4f)
        assertEquals("both pages zoom as one spread", leftZoom, rightZoom, 0.001f)
    }

    @Test
    fun zoomStopsAtFourTimesAndPinchingInReturnsToTheWholeSpread() {
        showSpread()
        val before = drawnTopEdge(2)
        val widthBefore = drawnWidth(2)

        pinch(fromGap = 100f, toGap = 900f)
        pinch(fromGap = 100f, toGap = 900f)
        assertEquals("zoom stops at 4x", 4f, drawnWidth(2) / widthBefore, 0.001f)

        pinch(fromGap = 900f, toGap = 100f)
        pinch(fromGap = 900f, toGap = 100f)
        assertEquals("zoom stops at 1x", 1f, drawnWidth(2) / widthBefore, 0.001f)
        val after = drawnTopEdge(2)
        assertEquals("the page is back where it started", before.first.x, after.first.x, 0.5f)
        assertEquals("the page is back where it started", before.first.y, after.first.y, 0.5f)
    }

    @Test
    fun aZoomedSpreadPansWithTheFingersAndPinchingInCentresItAgain() {
        showSpread()
        val before = drawnTopEdge(2)
        val widthBefore = drawnWidth(2)

        pinch(fromGap = 200f, toGap = 500f)
        val zoomed = drawnTopEdge(2)
        pinch(fromGap = 200f, toGap = 200f, slide = Offset(120f, 80f))
        val panned = drawnTopEdge(2)
        assertTrue("sliding both fingers right moves the page right", panned.first.x > zoomed.first.x + 40f)
        assertTrue("sliding both fingers down moves the page down", panned.first.y > zoomed.first.y + 20f)

        // Far more than the zoomed spread can travel: the pan stops at its edge.
        pinch(fromGap = 200f, toGap = 200f, slide = Offset(700f, 0f))
        pinch(fromGap = 200f, toGap = 200f, slide = Offset(700f, 0f))
        pinch(fromGap = 200f, toGap = 200f, slide = Offset(700f, 0f))
        val zoom = drawnWidth(2) / widthBefore
        // Scaled about the centre and panned right as far as allowed, the
        // spread's left edge is on the window's left edge, so each point sits
        // at its unzoomed distance from that edge times the zoom.
        assertEquals("the pan stops with the spread's left edge on the window's", before.first.x * zoom, drawnTopEdge(2).first.x, 1f)

        pinch(fromGap = 900f, toGap = 100f)
        pinch(fromGap = 900f, toGap = 100f)
        val after = drawnTopEdge(2)
        assertEquals(1f, drawnWidth(2) / widthBefore, 0.001f)
        assertEquals("pinching in centres the spread again", before.first.x, after.first.x, 0.5f)
        assertEquals("pinching in centres the spread again", before.first.y, after.first.y, 0.5f)
    }

    @Test
    fun theNextSpreadStartsUnzoomed() {
        showSpread()
        val widthBefore = drawnWidth(2)
        pinch(fromGap = 200f, toGap = 500f)
        assertTrue(drawnWidth(2) / widthBefore > 1.5f)

        shown = nextPair
        compose.waitForIdle()

        assertEquals(widthBefore, drawnWidth(4), 0.5f)
    }
}

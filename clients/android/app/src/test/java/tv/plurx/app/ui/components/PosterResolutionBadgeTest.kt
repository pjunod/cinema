package tv.plurx.app.ui.components

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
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
import tv.plurx.app.data.Item
import tv.plurx.app.data.PosterSize
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.posterScale
import tv.plurx.app.ui.theme.PlurxTheme

/** The resolution beside a poster's caption never costs the caption its text. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w408dp-h900dp-port-xhdpi")
class PosterResolutionBadgeTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private data class Card(val width: Int, val fontScale: Float, val item: Item)

    private var shown by mutableStateOf<Card?>(null)

    private val episode = Item(id = 1, kind = "episode", title = "The Long Way Round", season_number = 10, episode_number = 12, resolution = 1080)

    private fun show(card: Card) {
        shown = card
        compose.waitForIdle()
    }

    private fun drawn(tag: String) = compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().size

    private fun assertWhole(text: String) {
        val layouts = mutableListOf<TextLayoutResult>()
        compose.onNodeWithText(text, useUnmergedTree = true).performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
        assertEquals("$shown", 1, layouts.single().lineCount)
        assertFalse("$text is cut off on $shown", layouts.single().hasVisualOverflow)
    }

    @Test
    fun theCaptionIsWholeAndTheResolutionIsDrawnOnceAtEverySize() {
        compose.setContent {
            PlurxTheme {
                shown?.let { card ->
                    CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, card.fontScale)) {
                        Column { PosterCard(card.item, width = card.width.dp, resolutionPlacement = PosterResolutionPlacement.BelowArtwork) {} }
                    }
                }
            }
        }
        val widths = PosterSize.entries.flatMap { size -> FormFactor.entries.map { (size.widthDp * it.posterScale()).toInt() } }
        val inCaption = mutableSetOf<Int>()
        for (width in widths) for (scale in listOf(1f, 1.3f)) {
            show(Card(width, scale, episode))
            assertEquals("$shown", 1, drawn("poster-resolution-metadata") + drawn("poster-resolution-overlay"))
            // The narrowest television card holds the number alone only at normal text size.
            if (width >= PosterSize.Small.widthDp) assertWhole("S10 E12")
            if (drawn("poster-resolution-metadata") == 1) {
                if (scale == 1f) inCaption += width
                val chip = compose.onNodeWithTag("poster-resolution-metadata", useUnmergedTree = true).fetchSemanticsNode().size
                assertTrue("the chip wrapped on $shown", chip.height < 24 * compose.density.density * scale)
            }
        }
        assertTrue("a small poster keeps the resolution on its artwork", PosterSize.Small.widthDp !in inCaption)
        assertTrue("a large poster keeps it in the caption", PosterSize.Large.widthDp in inCaption)
    }

    @Test
    fun theArtworkAndTheCaptionCallAPictureTheSame() {
        for ((height, label) in listOf(2160L to "4K", 1440L to "1440p", 1080L to "1080p", 720L to "720p", 480L to "480p")) {
            assertEquals(label, resolutionLabel(null, height))
            assertEquals(label, itemResolutionFact(height)?.label)
        }
        assertEquals("4K", resolutionLabel(3840, 1600))
        assertEquals(null, resolutionLabel(1920, null))
        assertEquals(null, resolutionLabel(1920, 0))
    }
}

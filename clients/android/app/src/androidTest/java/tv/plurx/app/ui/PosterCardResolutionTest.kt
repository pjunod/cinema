package tv.plurx.app.ui

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.data.Item
import tv.plurx.app.data.Watch
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.PosterResolutionPlacement
import tv.plurx.app.ui.theme.PlurxTheme

class PosterCardResolutionTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun belowArtworkResolutionIsNotDrawnOverTheThumbnail() {
        compose.setContent {
            PlurxTheme {
                PosterCard(
                    item = Item(id = 1, kind = "movie", title = "Resolution check", resolution = 2160),
                    resolutionPlacement = PosterResolutionPlacement.BelowArtwork,
                    onClick = {},
                )
            }
        }

        assertTrue(
            compose.onAllNodesWithTag("poster-resolution-overlay", useUnmergedTree = true)
                .fetchSemanticsNodes().isEmpty()
        )
        val artwork = compose.onNodeWithTag("poster-artwork", useUnmergedTree = true)
            .fetchSemanticsNode().boundsInRoot
        val metadata = compose.onNodeWithTag("poster-resolution-metadata", useUnmergedTree = true)
            .fetchSemanticsNode().boundsInRoot
        assertTrue(metadata.top >= artwork.bottom)
    }

    @Test
    fun aSmallTelevisionPosterFitsTheResolutionAndWatchedBadgesSideBySide() {
        compose.setContent {
            PlurxTheme {
                PosterCard(
                    item = Item(
                        id = 1, kind = "movie", title = "Narrow card", resolution = 1080,
                        watch = Watch(watched = true),
                    ),
                    width = 64.dp,
                    onClick = {},
                )
            }
        }

        val artwork = compose.onNodeWithTag("poster-artwork", useUnmergedTree = true)
            .fetchSemanticsNode().boundsInRoot
        val watched = compose.onNodeWithTag("poster-watched", useUnmergedTree = true)
            .fetchSemanticsNode().boundsInRoot
        val resolutionBadge = compose.onNodeWithTag("poster-resolution-overlay", useUnmergedTree = true)
        val resolution = resolutionBadge.fetchSemanticsNode().boundsInRoot
        assertTrue(watched.right <= resolution.left)
        assertTrue(resolution.right <= artwork.right && watched.left >= artwork.left)

        val textLayouts = mutableListOf<TextLayoutResult>()
        resolutionBadge.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { getResults ->
            assertTrue(getResults(textLayouts))
        }
        val layout = textLayouts.single()
        val visibleEnd = layout.getLineEnd(0, visibleEnd = true)
        assertEquals("1080p", layout.layoutInput.text.text.take(visibleEnd))
        assertFalse("The resolution label must fit without ellipsis", layout.isLineEllipsized(0))
    }
}

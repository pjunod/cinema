package tv.plurx.app.player

import androidx.compose.ui.test.junit4.v2.createComposeRule
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.TelevisionRemote
import tv.plurx.app.TelevisionSurface
import tv.plurx.app.data.EnhancementStatus

/** The pending-enhancement chip opens the stage timeline, so a remote must be able to reach it and come back. */
class PlayerEnhancementChipFocusTest {
    @get:Rule val compose = createComposeRule()
    private val remote = TelevisionRemote(compose)

    @Before fun connect() = remote.connect()

    private fun show(durationMs: Long, marquee: Boolean = false) {
        compose.setContent {
            TelevisionSurface {
                Controls(
                    title = "Example episode", positionMs = 0, durationMs = durationMs, isPlaying = true,
                    requestInitialFocus = true, marquee = marquee,
                    enhancementStatus = EnhancementStatus("g1", "preparing", "Preparing a better picture", null, null),
                    onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {},
                    onScrub = {}, onScrubEnd = {}, onTracks = {}, onSettings = {}, onInfo = {}, onPip = null,
                )
            }
        }
        remote.awaitFocus("the player arrives on Pause") { it.contains("Pause") }
    }

    private fun reachChipAndReturn(presses: Int) {
        val trail = mutableListOf(remote.focused())
        repeat(presses) { remote.up(); trail += remote.focused() }
        assertTrue("Up from the buttons reaches the enhancement chip; focus went $trail", trail.last().contains("Enhancement preparing"))
        remote.select()
        compose.waitUntil(5_000) { compose.onAllNodesWithTextSafe("Preparing a better picture") }
        remote.back()
        remote.awaitFocus("closing its stages returns to the chip") { it.contains("Enhancement preparing") }
        repeat(presses) { remote.down() }
        remote.awaitFocus("Down returns to the button the viewer left") { it.contains("Pause") }
    }

    @Test fun upFromTheTimelineReachesTheChip() { show(durationMs = 60_000); reachChipAndReturn(2) }
    @Test fun marqueeReachesTheChipToo() { show(durationMs = 60_000, marquee = true); reachChipAndReturn(2) }
    @Test fun upFromTheButtonsReachesTheChipWhenTheLengthIsUnknown() { show(durationMs = 0); reachChipAndReturn(1) }

    private fun androidx.compose.ui.test.junit4.ComposeContentTestRule.onAllNodesWithTextSafe(text: String): Boolean =
        onAllNodes(androidx.compose.ui.test.hasText(text)).fetchSemanticsNodes(atLeastOneRootRequired = false).isNotEmpty()
}

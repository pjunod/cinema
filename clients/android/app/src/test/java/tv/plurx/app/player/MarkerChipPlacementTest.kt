package tv.plurx.app.player

import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * The skip chip over the real overlay transport: clear of the overview, the
 * timeline and every button, and in the same place once the controls hide.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
class MarkerChipPlacementTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private var controls by mutableStateOf(true)
    private var offered by mutableStateOf(false)
    private var marquee = false
    private var slot by mutableStateOf<Rect?>(null)

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun aPhoneWithTwoButtonRows() = check()

    @Test
    @Config(qualifiers = "w1280dp-h800dp")
    fun aWideWindow() = check()

    @Test
    @Config(qualifiers = "w411dp-h891dp")
    fun aPhoneInTheMarqueeLayout() {
        marquee = true
        check()
    }

    private fun check() {
        compose.setContent {
            PlurxTheme(if (marquee) ThemeId.Marquee else ThemeId.Classic, Appearance.Dark) {
                Box(Modifier.fillMaxSize()) {
                    if (controls) {
                        Controls(
                            title = "The Causeway", overview = "A long story about the tide. ".repeat(20),
                            positionMs = 30_000, durationMs = 3_726_000, isPlaying = true, requestInitialFocus = false,
                            markerAvailable = offered, onMarkerSlot = { slot = it },
                            onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {},
                            onSeekForward30 = {}, onScrub = {}, onScrubEnd = {}, onTracks = {}, onSettings = {},
                            onInfo = {}, onPip = {}, marquee = marquee,
                        )
                    }
                    // The root box is the compose root here, so no offset to take off.
                    slot?.let {
                        MarkerChipPlacement(it) {
                            TvButton(onClick = {}, modifier = Modifier.wrapContentHeight(unbounded = true).testTag("chip")) {
                                Text("Skip Intro")
                            }
                        }
                    }
                }
            }
        }
        compose.waitForIdle()
        // With no offer the transport still says where the chip would go, and
        // that is where it goes once one is made: an offer that starts with
        // the controls hidden uses the place reported before.
        val before = slot
        offered = true
        compose.waitForIdle()
        assertEquals("the slot moved when the offer was made", before, slot)
        val open = chip()
        val reserved = compose.onNodeWithTag("marker-slot").fetchSemanticsNode().boundsInRoot
        assertTrue("$open is not at the end of $reserved", open.right == reserved.right)
        val others = compose.onAllNodes(hasClickAction(), useUnmergedTree = true).fetchSemanticsNodes()
            .map { it.boundsInRoot }.filter { it != open }
        assertTrue("the transport drew no buttons", others.size >= 5)
        others.forEach { assertTrue("chip $open covers a control $it", !open.overlaps(it)) }
        // Nothing with words either: the overview above, the times on the timeline below.
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.Text), useUnmergedTree = true)
            .fetchSemanticsNodes()
            .filter { node -> node.config[SemanticsProperties.Text].none { it.text == "Skip Intro" } }
            .map { it.boundsInRoot }
            .forEach { assertTrue("chip $open covers words $it", !open.overlaps(it)) }

        controls = false
        compose.waitForIdle()
        assertEquals("the chip moved when the controls hid", open, chip())
    }

    private fun chip(): Rect = compose.onNodeWithTag("chip").fetchSemanticsNode().boundsInRoot
}

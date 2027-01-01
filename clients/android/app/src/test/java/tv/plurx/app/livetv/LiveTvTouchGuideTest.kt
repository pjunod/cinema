package tv.plurx.app.livetv

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onFirst
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.ui.EncoreTvRig

/** Live TV's guide under a finger, in the layouts that are not Encore. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w412dp-h892dp-port-xhdpi")
class LiveTvTouchGuideTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)

    private fun guide() {
        LiveTvSeed.awaitClock()
        rig.viewModel(ViewerLayout.Standard) { name, _ -> error(name) }
        rig.host(encore = false, touch = true) { LiveTvScreen("http://127.0.0.1:9", onBack = {}) }
        LiveTvSeed.apply()
        rig.settle()
        rig.tap("Guide")
    }

    private fun control(text: String) = compose.onAllNodes(hasText(text, substring = true) and hasClickAction()).onFirst().fetchSemanticsNode()

    /** What a finger can hit is 48 dp high, and none of it belongs to the first programme. */
    @Test fun thePhoneGuidesButtonsHaveRoomForAFingerAboveTheFirstProgramme() {
        guide()
        val density = compose.activity.resources.displayMetrics.density
        val programme = control("Evening Report").boundsInRoot
        listOf("2.1", "Grid").forEach { name ->
            val finger = control(name).touchBoundsInRoot
            assertTrue("$name: $finger", finger.height >= 48 * density - 1)
            assertTrue("$name: $finger reaches into $programme", finger.bottom <= programme.top)
        }
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletsGuideDoesNotSpeakOfFocus() {
        guide()
        assertTrue(rig.shows("2.1 Bay News · "))
        assertFalse(rig.shows("FOCUSED"))
    }
}

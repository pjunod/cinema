package tv.plurx.app.livetv

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.FoldAxis
import tv.plurx.app.ui.FoldState
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalWindowFold
import tv.plurx.app.ui.WindowFold

/** A phone half folded on a table while a channel fills its screen (ANDROID-FOLDABLES.md §4). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w412dp-h892dp-port-xhdpi")
class LiveTvFoldTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)
    private var view by mutableStateOf<LiveTvView?>(LiveTvView.OnNow)
    private var fold by mutableStateOf<WindowFold?>(null)

    private fun foldFromFullScreen(encore: Boolean) {
        LiveTvSeed.awaitClock()
        rig.viewModel { name, _ -> error(name) }
        rig.host(encore = encore, touch = true) {
            CompositionLocalProvider(LocalWindowFold provides fold) {
                LiveTvScreen("http://127.0.0.1:9", requestedView = view, onRequestedViewShown = { view = null }, onBack = {})
            }
        }
        LiveTvSeed.apply(watching = 0) { it.copy(paused = true) }
        rig.settle()
        rig.tap(if (encore) "Full screen" else "Fullscreen")
        assertTrue("full screen", rig.shows(if (encore) "Exit full screen" else "Channels"))
        // The hinge crosses the middle, 446 dp down, at two pixels to a dp.
        compose.runOnIdle { fold = WindowFold(FoldState.HalfOpened, FoldAxis.Horizontal, 0, 892, 824, 892) }
        rig.settle()
    }

    private fun thePictureReachesTheHinge(encore: Boolean) {
        foldFromFullScreen(encore)
        // Below the hinge: 8 dp, then the 64 dp bar this control is centred in.
        val search = compose.onNode(hasContentDescription("Search channels") and hasClickAction()).getBoundsInRoot()
        assertEquals(446f + 8f + 32f, (search.top + search.bottom).value / 2, 1f)
    }

    @Test fun thePictureReachesTheHingeInStandard() = thePictureReachesTheHinge(encore = false)
    @Test fun thePictureReachesTheHingeInEncore() = thePictureReachesTheHinge(encore = true)

    /** Full screen is remembered on the table and not drawn, so it does not answer for the views that are. */
    @Test fun backFromRecordingsOnTheTableReturnsToTheChannels() {
        foldFromFullScreen(encore = false)
        rig.tap("Recordings")
        compose.onNode(hasText("Recordings") and isSelected()).assertExists()
        rig.pressBack()
        compose.onNode(hasText("On now") and isSelected()).assertExists()
        assertTrue("the channel plays on", LiveTvSeed.shown.playing)
    }
}

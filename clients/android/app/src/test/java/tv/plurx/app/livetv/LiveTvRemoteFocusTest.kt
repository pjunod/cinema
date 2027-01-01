package tv.plurx.app.livetv

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.ui.EncoreTvRig

/** Where a remote's focus goes in Live TV's browser, in every layout a television has. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class LiveTvRemoteFocusTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)

    private fun open(watching: Int? = 1) {
        LiveTvSeed.awaitClock()
        rig.viewModel { name, _ -> error(name) }
        rig.host(encore = false) { LiveTvScreen("http://127.0.0.1:9", onBack = {}) }
        LiveTvSeed.apply(watching)
        rig.settle()
    }

    /** The toolbar's Guide, from On now: the view last used is remembered between tests. */
    private fun guide() = listOf("On now", "Guide").forEach { view ->
        // The picture has a Guide button of its own, after the toolbar's.
        compose.onAllNodes(hasText(view)).onFirst().performSemanticsAction(SemanticsActions.RequestFocus)
        rig.settle(); rig.press(Key.DirectionCenter)
    }

    /** GTV-09: the guide opened with no focus, and a remote's next press went anywhere. */
    @Test fun theGuideOpensOnTheProgrammeBeingWatched() {
        open()
        guide()
        assertTrue(rig.focused, "The Long Tide" in rig.focused)
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, "Ferry Tales" in rig.focused)
    }

    /** Paging the guide moved focus off the control that pages it. */
    @Test fun pagingTheGuideKeepsFocusOnTheControl() {
        open()
        guide()
        rig.focus("Snow Fence")
        rig.focus("›"); rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, "›" in rig.focused)
    }

    /** GTV-12: turning Favorites on threw focus into the channel list. */
    @Test fun favoritesKeepsFocusOnFavorites() {
        open(watching = null)
        compose.onAllNodes(hasText("On now")).onFirst().performSemanticsAction(SemanticsActions.RequestFocus)
        rig.settle(); rig.press(Key.DirectionCenter)
        rig.focus("★ Favorites"); rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, "★ All" in rig.focused)
    }
}

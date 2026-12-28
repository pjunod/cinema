package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.Item
import tv.plurx.app.data.SearchResponse
import tv.plurx.app.data.ViewerLayout

/** Search on a television, in a layout that is not Encore. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class SearchFocusTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }

    @Test fun clearingASearchGivesFocusToTheField() {
        val vm = rig.viewModel(ViewerLayout.Marquee) { _, _ -> SearchResponse((1..12L).map { Item(id = it, kind = "movie", title = "Film $it") }) }
        // The layout's tabs come first on the real page.
        rig.host(encore = false) { Column { Button({}) { Text("Home") }; SearchScreen(vm, {}, {}) } }
        rig.type("tide")
        assertTrue(rig.shows("Film 1"))
        rig.focus("Clear")
        rig.press(Key.DirectionCenter)
        assertFalse(rig.shows("Film 1"))
        assertTrue("focus is on '${rig.focused}'", rig.typing)
    }
}

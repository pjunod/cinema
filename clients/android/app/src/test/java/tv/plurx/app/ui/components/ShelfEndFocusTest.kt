package tv.plurx.app.ui.components

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Item
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.LocalShellStartInset

/** A shelf ends at its last card: Right used to land in another section of the page. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class ShelfEndFocusTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)

    private fun film(id: Long, title: String) = Item(id = id, kind = "movie", title = title)

    @Test fun aRemoteStaysOnTheLastAndTheFirstCardInEveryLayout() {
        var style by mutableStateOf(TvFocusStyle.Marquee)
        rig.host(encore = false) {
            CompositionLocalProvider(LocalTvFocusStyle provides style) {
                Column {
                    MediaRow("Next up", listOf(film(1, "Low Water"), film(2, "Ash"))) {}
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                        TvTextButton(onClick = {}) { androidx.compose.material3.Text("Movies") }
                        TvTextButton(onClick = {}) { androidx.compose.material3.Text("Group by") }
                    }
                }
            }
        }
        for (each in TvFocusStyle.entries) {
            compose.runOnIdle { style = each }
            rig.settle()
            rig.focus("Movies")
            rig.press(Key.DirectionUp); rig.press(Key.DirectionLeft, 3)
            assertTrue("$each: ${rig.focused}", "Low Water" in rig.focused)
            rig.press(Key.DirectionRight, 3)
            assertTrue("$each: ${rig.focused}", "Ash" in rig.focused)
        }
    }

    @Test fun aRailBesideThePageIsStillReachedFromTheFirstCard() {
        rig.host(encore = false) {
            CompositionLocalProvider(LocalShellStartInset provides 88.dp) {
                Row {
                    TvTextButton(onClick = {}) { androidx.compose.material3.Text("Rail") }
                    MediaRow("Next up", listOf(film(1, "Low Water"))) {}
                }
            }
        }
        rig.focus("Rail")
        rig.press(Key.DirectionRight); assertTrue(rig.focused, "Low Water" in rig.focused)
        rig.press(Key.DirectionLeft); assertTrue(rig.focused, "Rail" in rig.focused)
    }

    /** Right to left, the rail stands at the right, before the first card, and the last card is at the left. */
    @Test fun aRightToLeftRowIsLeftForTheRailAndEndsAtItsLastCard() {
        rig.host(encore = false) {
            CompositionLocalProvider(LocalShellStartInset provides 88.dp, LocalLayoutDirection provides LayoutDirection.Rtl) {
                Column {
                    Row {
                        TvTextButton(onClick = {}) { androidx.compose.material3.Text("Rail") }
                        MediaRow("Next up", listOf(film(1, "Low Water"), film(2, "Ash"))) {}
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                        TvTextButton(onClick = {}) { androidx.compose.material3.Text("Group by") }
                    }
                }
            }
        }
        rig.focus("Rail")
        rig.press(Key.DirectionLeft); assertTrue(rig.focused, "Low Water" in rig.focused)
        rig.press(Key.DirectionLeft, 3); assertTrue(rig.focused, "Ash" in rig.focused)
        rig.press(Key.DirectionRight); assertTrue(rig.focused, "Low Water" in rig.focused)
        rig.press(Key.DirectionRight); assertTrue(rig.focused, "Rail" in rig.focused)
    }
}

package tv.plurx.app.ui.components

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.unit.dp
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.Item
import tv.plurx.app.ui.theme.PlurxTheme

/** A shelf gives focus back to the card that last had it (UI-DESIGN-REFERENCE.md §3, focus rule 5). */
@OptIn(ExperimentalComposeUiApi::class, ExperimentalTestApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class ShelfFocusMemoryTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun cards(prefix: String) = (1..20).map { Item(id = "$prefix $it".hashCode().toLong(), kind = "movie", title = "$prefix $it") }

    private fun shelves() = compose.setContent {
        val input = LocalInputModeManager.current
        SideEffect { input.requestInputMode(InputMode.Keyboard) }
        val top = androidx.compose.runtime.remember { FocusRequester() }
        val bottom = androidx.compose.runtime.remember { FocusRequester() }
        PlurxTheme {
            CompositionLocalProvider(LocalTvFocusStyle provides TvFocusStyle.Marquee) {
                Column {
                    MediaRow("Top", cards("Top"), 78.dp, rowFocusRequester = top, nextRowFocusRequester = bottom, onOpen = {})
                    MediaRow("Bottom", cards("Bottom"), 78.dp, rowFocusRequester = bottom, previousRowFocusRequester = top, onOpen = {})
                }
            }
        }
    }

    private fun press(key: Key) { compose.onRoot().performKeyInput { pressKey(key) }; compose.waitForIdle() }

    @Test fun aShelfReturnsToTheCardItWasLeftOn() {
        shelves()
        compose.onNodeWithText("Top 2").performSemanticsAction(SemanticsActions.RequestFocus)
        press(Key.DirectionDown)
        repeat(4) { press(Key.DirectionRight) }
        compose.onNodeWithText("Bottom 5").assertIsFocused()
        press(Key.DirectionUp)
        compose.onNodeWithText("Top 2").assertIsFocused()
        press(Key.DirectionDown)
        compose.onNodeWithText("Bottom 5").assertIsFocused()
    }

    @Test fun aShelfWhoseLastCardIsGoneTakesOneThatIsOnScreen() {
        shelves()
        compose.onNodeWithText("Top 2").performSemanticsAction(SemanticsActions.RequestFocus)
        press(Key.DirectionDown)
        compose.onNodeWithTag(shelfTestTag("Top")).performScrollToIndex(19)
        press(Key.DirectionUp)
        compose.onNodeWithTag(shelfTestTag("Top")).assertExists()
        org.junit.Assert.assertTrue(compose.onAllNodes(androidx.compose.ui.test.isFocused()).fetchSemanticsNodes().single()
            .config[androidx.compose.ui.semantics.SemanticsProperties.Text].first().text.startsWith("Top "))
    }
}

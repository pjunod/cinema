package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** "Get a new code" under the sign-in form: a tap must keep the new code in
 *  view, a remote or hardware keyboard must not lose its focus with the button. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w408dp-h900dp-port-xhdpi")
class NewSignInCodeButtonTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private var asked by mutableStateOf(0)

    private class Input(override val inputMode: InputMode) : InputModeManager {
        override fun requestInputMode(inputMode: InputMode) = inputMode == this.inputMode
    }

    private fun show(mode: InputMode) = compose.setContent {
        CompositionLocalProvider(LocalInputModeManager provides Input(mode)) {
            Column {
                AuthTextField(value = "", onValueChange = {}, label = "Password")
                if (asked == 0) NewSignInCodeButton { asked++ }
            }
        }
    }

    private fun pressWithFocus() {
        show(InputMode.Keyboard)
        val button = compose.onNodeWithText("Get a new code")
        button.performSemanticsAction(SemanticsActions.RequestFocus)
        button.assertIsFocused()
        button.performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        assertEquals(1, asked)
        compose.onNode(hasSetTextAction()).assertIsFocused()
    }

    @Test
    fun aTapLeavesTheFormUnfocusedSoNoKeyboardCoversTheNewCode() {
        show(InputMode.Touch)
        compose.onNodeWithText("Get a new code").performClick()
        compose.waitForIdle()
        assertEquals(1, asked)
        compose.onNode(hasSetTextAction()).assertIsNotFocused()
    }

    @Test
    @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aRemotePressMovesFocusToTheForm() = pressWithFocus()

    @Test
    fun aHardwareKeyboardOnAPhoneKeepsItsPlaceToo() = pressWithFocus()
}

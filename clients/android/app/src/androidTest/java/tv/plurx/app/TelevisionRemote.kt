package tv.plurx.app

import android.content.res.Configuration
import android.view.KeyEvent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.fail
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * The television composition on any emulator. The app decides "television"
 * from the configuration's UI mode alone, so a focus rule can be checked on a
 * phone image as well as on the lane's Android TV one.
 */
@Composable
fun TelevisionSurface(content: @Composable () -> Unit) {
    val base = LocalConfiguration.current
    val television = remember(base) {
        Configuration(base).apply {
            uiMode = (uiMode and Configuration.UI_MODE_TYPE_MASK.inv()) or Configuration.UI_MODE_TYPE_TELEVISION
        }
    }
    CompositionLocalProvider(LocalConfiguration provides television) { PlurxTheme(content = content) }
}

/**
 * A remote: every press is a system key event delivered to whichever window
 * holds focus, a menu's popup included, not a call to a focus requester.
 */
class TelevisionRemote(private val compose: ComposeContentTestRule) {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    /** Call before setContent: a remote never leaves the system in touch mode. */
    fun connect() = instrumentation.setInTouchMode(false)

    fun press(key: Int) {
        compose.waitForIdle()
        instrumentation.sendKeyDownUpSync(key)
        settle()
    }
    fun up() = press(KeyEvent.KEYCODE_DPAD_UP)
    fun down() = press(KeyEvent.KEYCODE_DPAD_DOWN)
    fun left() = press(KeyEvent.KEYCODE_DPAD_LEFT)
    fun right() = press(KeyEvent.KEYCODE_DPAD_RIGHT)
    fun select() = press(KeyEvent.KEYCODE_DPAD_CENTER)
    fun back() = press(KeyEvent.KEYCODE_BACK)

    /** Past the 80 ms second focus request, short of any idle timer. */
    fun settle() {
        compose.mainClock.advanceTimeBy(300)
        compose.waitForIdle()
    }

    /** The words on the focused control, or "nothing". */
    fun focused(): String {
        fun words(node: SemanticsNode): List<String> =
            node.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty() +
                node.config.getOrNull(SemanticsProperties.Text).orEmpty().map { it.text }
        val nodes = compose.onAllNodes(isFocused()).fetchSemanticsNodes(atLeastOneRootRequired = false)
        return nodes.map { words(it).joinToString(" | ").ifEmpty { "unlabelled" } }.ifEmpty { listOf("nothing") }.joinToString(" + ")
    }

    private fun onScreen(): String =
        compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.Text)).fetchSemanticsNodes(atLeastOneRootRequired = false)
            .joinToString(" / ") { node -> node.config[SemanticsProperties.Text].joinToString(" ") { it.text } }.take(600)

    fun awaitFocus(why: String, matches: (String) -> Boolean) {
        try {
            compose.waitUntil(5_000) { matches(focused()) }
        } catch (_: ComposeTimeoutException) {
            fail("$why; focus is on: ${focused()}; on screen: ${onScreen()}")
        }
    }
}

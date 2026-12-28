package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.components.ChoicePicker

/** Encore's side panel: every picker opens on its ticked value, and one Back closes it (contract §3, §5.1). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncorePanelTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }

    @Test fun aPickerOpensOnItsValueAndOneBackReturnsToIt() {
        rig.host {
            var sort by remember { mutableStateOf("Year") }
            Column { ChoicePicker("Sort", sort, listOf("Title", "Added", "Year", "Size"), { it }, { sort = it }, compact = true) }
        }
        rig.focus("Sort")
        rig.press(Key.DirectionCenter)
        assertEquals("Year", rig.focused)
        rig.pressBack()
        assertFalse(rig.shows("Added"))
        assertEquals("Sort Year", rig.focused)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        // Choosing closes a plain list, and the chip names what it now holds.
        assertEquals("Sort Size", rig.focused)
    }

    private fun tracks(subtitles: List<String> = listOf("Off", "English")) = rig.host {
        var audio by remember { mutableStateOf("French") }
        var open by remember { mutableStateOf(true) }
        fun choices(names: List<String>, current: String, choose: (String) -> Unit) =
            names.map { RemoteChoice(it, it, it == current) { choose(it); RemoteOutcome.Applied } }
        if (open) EncorePanel("Audio and subtitles", listOf(
            EncorePanelTab("Audio", choices(listOf("Deutsch", "French", "Commentary"), audio) { audio = it }),
            EncorePanelTab("Subtitles", choices(subtitles, "Off") {}, note = "This file has no subtitles."),
        ), onClose = { open = false })
    }

    @Test fun aPanelWithListsKeepsOpenWhileChoosing() {
        tracks()
        assertEquals("French", rig.focused)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        assertEquals("Commentary", rig.focused)
        compose.onNodeWithText("Commentary").assertIsSelected()
        rig.press(Key.DirectionRight)
        assertEquals("Off", rig.focused)
        // Nothing past the last list.
        rig.press(Key.DirectionRight)
        assertEquals("Off", rig.focused)
        rig.press(Key.DirectionUp)
        assertEquals("Subtitles", rig.focused)
        rig.press(Key.DirectionLeft)
        assertEquals("Audio", rig.focused)
        rig.press(Key.DirectionDown)
        assertEquals("Commentary", rig.focused)
        rig.pressBack()
        assertFalse(rig.shows("Commentary"))
    }

    @Test fun anEmptyListSaysSoAndKeepsFocusOnItsName() {
        tracks(subtitles = emptyList())
        rig.press(Key.DirectionRight)
        assertEquals("Subtitles", rig.focused)
        assertTrue(rig.shows("This file has no subtitles."))
        rig.press(Key.DirectionLeft)
        assertEquals("Audio", rig.focused)
    }
}

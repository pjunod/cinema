package tv.plurx.app.player

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.Rung
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.EncoreTvRig

/** Encore's television player: its one line of controls and its one panel (ENCORE-TV-FOCUS-MAPS.md §1, "Player"). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncorePlayerTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val opened = mutableListOf<String>()

    private fun transport(settings: Boolean = true) = rig.host {
        Controls(
            title = "The Crossing", subtitle = "Harbor Lights   ·   S2E4", overview = "Never drawn over the picture.",
            positionMs = 1_680_000, durationMs = 3_120_000, isPlaying = true, requestInitialFocus = true,
            onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {}, onScrub = {}, onScrubEnd = {},
            onTracks = if (settings) ({ opened += "Subtitles" }) else null, onAudio = if (settings) ({ opened += "Audio" }) else null,
            onSettings = if (settings) ({ opened += "More" }) else null, onInfo = { opened += "Info" }, onPip = null,
        )
    }

    @Test fun theLineOfControlsIsOneWalkFromPlay() {
        transport()
        assertEquals("Pause", rig.focused)
        assertTrue(rig.shows("Harbor Lights"))
        assertTrue(rig.shows("S2 · E4 · The Crossing"))
        assertTrue(rig.shows("-24:00"))
        // Nothing at the top is for a remote, and Back is the remote's own key.
        assertFalse(rig.shows("Never drawn"))
        rig.press(Key.DirectionUp)
        rig.press(Key.DirectionUp)
        assertEquals("Playback position", rig.focused)
        rig.press(Key.DirectionDown)
        assertEquals("Pause", rig.focused)
        rig.press(Key.DirectionRight, 3)
        for (name in listOf("Subtitles", "Audio", "Info", "More")) {
            assertEquals(name, rig.focused)
            rig.press(Key.DirectionCenter)
            rig.press(Key.DirectionRight)
        }
        assertEquals(listOf("Subtitles", "Audio", "Info", "More"), opened)
        assertEquals("More", rig.focused)
    }

    @Test fun aDownloadOffersOnlyWhatItCanDo() {
        transport(settings = false)
        assertFalse(rig.shows("Subtitles"))
        assertFalse(rig.shows("More"))
        assertTrue(rig.shows("Report a problem"))
    }

    private fun panel(opener: PlayerControlId) = rig.host {
        var open by remember { mutableStateOf(true) }
        var quality by remember { mutableStateOf(PlaybackQuality.Original) }
        var offset by remember { androidx.compose.runtime.mutableLongStateOf(0L) }
        fun tracks(vararg names: String) = names.map { RemoteChoice(it, it, it == "French") { RemoteOutcome.Applied } }
        if (open) EncorePlayerPanel(
            opener, tracks("English", "French"), tracks("Off", "French"),
            encorePlayerQuality(qualityOptions(listOf(Rung(1080, 10_000)), false), quality, null, { quality = it }, {}, {}),
            encorePlayerMore(true, {}, false, {}, true, { _, _ -> }, offset, null, { offset = it }, { opened += "info" }, null, null, {}, {}),
        ) { open = false; opened += "closed" }
    }

    @Test fun eachControlOpensThePanelOnItsOwnList() {
        panel(PlayerControlId.Audio)
        assertEquals("French", rig.focused)
        rig.press(Key.DirectionRight, 2)
        assertEquals(PlaybackQuality.Original.label, rig.focused)
        rig.press(Key.DirectionUp)
        rig.press(Key.DirectionCenter)
        // A choice is made in place; one Back closes the panel.
        assertFalse("closed" in opened)
        rig.pressBack()
        assertEquals(listOf("closed"), opened)
    }

    @Test fun moreOpensOnPlaybackInfo() {
        panel(PlayerControlId.Settings)
        assertEquals("Playback info", rig.focused)
        assertTrue(rig.shows("Skip intros and credits"))
    }

    /** "Reset the sound" is there only while there is something to reset, so choosing it takes it away. */
    @Test fun aRowThatGoesAwayWhenChosenGivesFocusToTheOneInItsPlace() {
        panel(PlayerControlId.Settings)
        rig.focus("Sound 50 ms later"); rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, "Now +50 ms" in rig.focused)
        rig.press(Key.DirectionDown, 4)
        assertEquals("Reset the sound to 0 ms", rig.focused)
        rig.press(Key.DirectionCenter)
        assertFalse(rig.shows("Reset the sound"))
        assertEquals("Report a problem", rig.focused)
        rig.press(Key.DirectionUp)
        assertTrue(rig.focused, "250 ms earlier" in rig.focused && "In sync" in rig.focused)
    }

    @Test fun aFilmIsHeadedByItsYearAndLength() {
        assertEquals("The Quiet Orbit" to "2026 · 2 h 11 min", encorePlayerHeading("The Quiet Orbit", null, "2026", 7_860_000))
    }
}

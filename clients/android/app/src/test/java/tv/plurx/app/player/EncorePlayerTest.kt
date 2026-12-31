package tv.plurx.app.player

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import tv.plurx.app.data.Item
import tv.plurx.app.ui.PlaybackTarget
import tv.plurx.app.ui.UpNextTarget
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

    @Test fun touchSubtitlesReopenAtTheSelectionAndOffAndCloseStayInReach() {
        val tracks = (1..30).map { "Track $it" }
        var chosen = 22
        rig.host(touch = true) {
            var open by remember { mutableStateOf(false) }
            val bounds = remember { EncoreTransportBounds() }
            Controls(
                title = "Harbor Lights", positionMs = 1_000, durationMs = 8_000, isPlaying = true, requestInitialFocus = false,
                onClose = {}, onPlayPause = {}, onSeekBack30 = { opened += "back30" }, onSeekBack = {}, onSeekForward = {},
                onSeekForward30 = { opened += "forward30" }, onScrub = {}, onScrubEnd = {},
                onTracks = { open = true }, onSettings = {}, onInfo = {}, onPip = null, encoreBounds = bounds,
            )
            if (open) EncorePlayerPanel(
                PlayerControlId.Tracks, emptyList(),
                listOf(RemoteChoice("subtitle:off", "Off", chosen < 0) { chosen = -1; RemoteOutcome.Applied }) +
                    tracks.mapIndexed { i, label -> RemoteChoice("subtitle:$i", label, chosen == i) { chosen = i; RemoteOutcome.Applied } },
                emptyList(), emptyList(), bounds = bounds,
            ) { open = false }
        }
        rig.tap("Back 30 seconds"); rig.tap("Forward 30 seconds")
        assertEquals(listOf("back30", "forward30"), opened)
        rig.tap("Subtitles")
        compose.onNodeWithText("Track 23").assertIsDisplayed()
        compose.onNodeWithText("Off").assertIsDisplayed()
        rig.tap("Track 24")
        compose.onNodeWithTag("encore-subtitle-picker").assertDoesNotExist()
        assertEquals(23, chosen)
        rig.tap("Subtitles")
        compose.onNodeWithText("Track 24").assertIsDisplayed()
        rig.tap("Close")
        assertEquals(23, chosen)
        rig.tap("Subtitles"); rig.tap("Off")
        assertEquals(-1, chosen)
    }

    @Test fun popupStaysAboveItsButtonAndCaptionsMoveOnlyWhereTheStripOverlaps() {
        val pos = SubtitlePopupPosition(Rect(500f, 450f, 600f, 498f), gap = 12)
        assertEquals(IntOffset(288, 102), pos.calculatePosition(IntRect.Zero, IntSize(600, 520), LayoutDirection.Ltr, IntSize(312, 336)))
        assertEquals(0, captionOverlap(surfaceBottom = 410, stripTop = 450))
        assertEquals(70, captionOverlap(surfaceBottom = 520, stripTop = 450))
        assertEquals(0, captionOverlap(surfaceBottom = 520, stripTop = null))
    }

    @Test fun anEncoreEpisodeEndsOnItsSeriesAndCancelLeavesWithoutPlaying() {
        val vm = rig.viewModel { _, _ -> error("No server data") }
        val show = Item(id = 34, kind = "show", title = "Harbor Lights")
        val target = UpNextTarget(Item(id = 8, kind = "episode", title = "The Crossing", season_number = 2, episode_number = 4),
            show.id, PlaybackTarget(8, 80))
        rig.host(touch = true) {
            UpNextCard(vm, target, show, { opened += "series:$it" }, autoplay = false,
                onPlay = { opened += "play" }, onClose = { opened += "dismiss" })
        }
        for (text in listOf("Harbor Lights", "Season 2", "Episode 4", "The Crossing", "Play now")) assertTrue(text, rig.shows(text))
        rig.tap("Cancel")
        assertEquals(listOf("series:34"), opened)
    }

    private fun about(touch: Boolean = false, durationMs: Long = 3_120_000) = rig.host(touch = touch) {
        var open by remember { mutableStateOf(false) }
        var last by remember { mutableStateOf(PlayerControlId.PlayPause) }
        Controls(
            title = "The Crossing", subtitle = "Harbor Lights   ·   S2E4", releaseDate = "Mar 4, 2024", overview = "Mara takes the last boat.",
            positionMs = 1_680_000, durationMs = durationMs, isPlaying = true, requestInitialFocus = !touch,
            lastFocusedControl = last, onControlFocused = { last = it },
            onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {}, onScrub = {}, onScrubEnd = {},
            onTracks = {}, onAudio = {}, onSettings = {}, onInfo = {}, onPip = null,
            about = PlayerAbout(open, { open = it }, onStartOver = { opened += "start over" }, onTouched = { opened += "touched" }),
        )
    }

    private fun aboutText() = compose.onNodeWithTag("player-about-text")

    @Test fun downFromAnyControlOpensAboutAndUpOrSelectReturnsToIt() {
        about()
        assertTrue(rig.shows("About"))
        aboutText().assertDoesNotExist()
        rig.press(Key.DirectionRight, 3)
        assertEquals("Subtitles", rig.focused)
        rig.press(Key.DirectionDown)
        assertEquals("About", rig.focused)
        aboutText().assertIsDisplayed()
        for (text in listOf("Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min", "Mara takes the last boat.")) assertTrue(text, rig.shows(text))
        rig.press(Key.DirectionDown)
        assertEquals("nothing is under the handle", "About", rig.focused)
        rig.press(Key.DirectionUp)
        assertEquals("Subtitles", rig.focused)
        aboutText().assertDoesNotExist()
        assertFalse(rig.shows("Start over"))
        // Start over is beside the handle while the shelf is open, and Select on the handle closes it.
        rig.press(Key.DirectionLeft, 2)
        assertEquals("+10", rig.focused)
        rig.press(Key.DirectionDown); rig.press(Key.DirectionRight)
        assertEquals("Start over", rig.focused)
        aboutText().assertIsDisplayed()
        rig.press(Key.DirectionCenter)
        assertEquals(listOf("start over"), opened)
        rig.press(Key.DirectionRight)
        assertEquals("Left and Right stay on the shelf", "Start over", rig.focused)
        rig.press(Key.DirectionLeft, 2)
        assertEquals("About", rig.focused)
        rig.press(Key.DirectionCenter)
        assertEquals("+10", rig.focused)
        aboutText().assertDoesNotExist()
    }

    @Test fun startOverSitsBesideTheTitleAndTheSynopsisRunsUnderBoth() {
        about(touch = true)
        compose.onNodeWithTag("player-about-start-over").assertDoesNotExist()
        rig.tap("About")
        rig.settle()
        val words = aboutText().fetchSemanticsNode().boundsInRoot
        val startOver = compose.onNodeWithTag("player-about-start-over").fetchSemanticsNode().boundsInRoot
        val title = compose.onNodeWithText("The Crossing").fetchSemanticsNode().boundsInRoot
        val synopsis = compose.onNodeWithText("Mara takes the last boat.").fetchSemanticsNode().boundsInRoot
        assertTrue("beside the title", startOver.left >= title.right && startOver.top < title.bottom && startOver.bottom > title.top)
        assertEquals("at the far edge", words.right, startOver.right, 1f)
        assertTrue("a full touch target", startOver.height >= with(compose.density) { 48.dp.toPx() } - 1f)
        assertTrue("the synopsis is under both", synopsis.top >= startOver.bottom && synopsis.top >= title.bottom)
        assertEquals("and starts at the leading edge", words.left, synopsis.left, 1f)
        // Short words take their own height, not the limit's.
        assertTrue(words.height < with(compose.density) { 240.dp.toPx() })
        rig.tap("About")
        rig.settle()
        compose.onNodeWithTag("player-about-start-over").assertDoesNotExist()
    }

    @Test fun aLengthNobodyKnowsHasNoStartOver() {
        about(durationMs = 0)
        rig.press(Key.DirectionDown)
        assertEquals("About", rig.focused)
        aboutText().assertIsDisplayed()
        assertFalse(rig.shows("Start over"))
        rig.press(Key.DirectionRight)
        assertEquals("About", rig.focused)
    }

    @Test fun otherLayoutsHaveNoAbout() {
        rig.host(encore = false) {
            Controls(
                title = "The Crossing", positionMs = 1_000, durationMs = 8_000, isPlaying = true, requestInitialFocus = true,
                onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {}, onScrub = {}, onScrubEnd = {},
                onTracks = {}, onSettings = {}, onInfo = {}, onPip = null,
                about = PlayerAbout(false, {}, {}, {}),
            )
        }
        compose.onNodeWithTag("player-about").assertDoesNotExist()
    }

    @Test fun aHandPullsTheBarUpAndDownOrTapsIt() {
        about(touch = true)
        aboutText().assertDoesNotExist()
        val bar = compose.onNodeWithTag("player-about")
        bar.performTouchInput { swipe(center, center - Offset(0f, 240f), 300) }
        rig.settle()
        aboutText().assertIsDisplayed()
        for (text in listOf("The Crossing", "Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min", "Mara takes the last boat.")) assertTrue(text, rig.shows(text))
        assertTrue("a hand on the bar keeps the controls up", "touched" in opened)
        rig.tap("Start over")
        assertTrue("start over" in opened)
        bar.performTouchInput { swipe(center, center + Offset(0f, 240f), 300) }
        rig.settle()
        aboutText().assertDoesNotExist()
        rig.tap("About")
        aboutText().assertIsDisplayed()
        rig.tap("About")
        aboutText().assertDoesNotExist()
    }

    @Test fun aFilmIsHeadedByItsYearAndLength() {
        assertEquals("The Quiet Orbit" to "2026 · 2 h 11 min", encorePlayerHeading("The Quiet Orbit", null, "2026", 7_860_000))
    }
}

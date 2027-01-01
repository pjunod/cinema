package tv.plurx.app.livetv

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.cancel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.LiveTvView

/** Encore's Live TV on a television, walked with a remote (ENCORE-TV-FOCUS-MAPS.md §1). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreLiveTvTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)
    private var view by mutableStateOf<LiveTvView?>(null)

    private fun open(shown: LiveTvView, watching: Int? = 1, change: (LiveTvPlayerState) -> LiveTvPlayerState = { it }) {
        LiveTvSeed.awaitClock()
        rig.viewModel { name, _ -> error(name) }
        view = shown
        rig.host { LiveTvScreen("http://127.0.0.1:9", requestedView = view, onRequestedViewShown = { view = null }, onBack = {}) }
        LiveTvSeed.apply(watching, change)
        rig.settle()
    }

    private fun assertFocus(text: String) = assertTrue("focus is on '${rig.focused}', not '$text'", text in rig.focused)

    @Test fun onNowArrivesOnTheChannelBeingWatchedAndTheListRemembersItsPlace() {
        open(LiveTvView.OnNow)
        assertFocus("The Long Tide")
        rig.press(Key.DirectionDown); assertFocus("Kestrel TV")
        rig.press(Key.DirectionLeft); assertFocus("Full screen")
        rig.press(Key.DirectionRight, 3); assertFocus("Kestrel TV")
        rig.press(Key.DirectionUp, 2); assertFocus("Bay News")
        rig.press(Key.DirectionUp); assertFocus("On now")
        rig.press(Key.DirectionRight, 3); assertFocus("Favorites")
        rig.press(Key.DirectionCenter); assertFocus("Favorites")
        assertFalse(rig.shows("Bay News"))
    }

    /** The page moves focus to a channel that starts by itself, and never again once the viewer has moved. */
    @Test fun theChannelAViewerStartedDoesNotPullFocusBackToIt() {
        open(LiveTvView.OnNow, watching = null)
        assertFocus("Bay News")
        rig.press(Key.DirectionDown); assertFocus("Harbor 7")
        LiveTvSeed.apply(1); rig.settle(); assertFocus("Harbor 7")
        rig.press(Key.DirectionUp); assertFocus("Bay News")
    }

    @Test fun nothingLeavesTheScreensMargins() {
        open(LiveTvView.OnNow)
        rig.press(Key.DirectionDown, 9)
        val row = compose.onNode(isFocused()).getBoundsInRoot()
        assertTrue("$row", row.bottom <= 540.dp - 27.dp + 2.dp)
        assertTrue("$row", row.right <= 960.dp - 48.dp + 6.dp)
    }

    @Test fun aRefusalIsReadWholeInThePicturesPlace() {
        val why = "Every tuner is in use. Bay News is being recorded until 9:00 PM and Harbor 7 is being watched in the living room."
        open(LiveTvView.OnNow, watching = null) { it.copy(message = why) }
        compose.onNode(hasText(why)).assertExists()
        assertTrue(rig.shows("Watch"))
        assertFalse(rig.shows("Full screen"))
    }

    @Test fun theGuideOpensOnWhatIsWatchedAndUpReachesItsOwnLineThenTheViews() {
        open(LiveTvView.Guide)
        assertFocus("The Long Tide")
        rig.press(Key.DirectionUp, 2); assertFocus("Now")
        rig.press(Key.DirectionRight); assertFocus("Later")
        rig.press(Key.DirectionCenter); assertFocus("Later")
        rig.press(Key.DirectionLeft); rig.press(Key.DirectionCenter); assertFocus("Now")
        rig.press(Key.DirectionUp); assertFocus("Guide")
        compose.onNode(hasText("Guide") and isSelected()).assertExists()
        rig.press(Key.DirectionDown); assertFocus("Now")
        rig.press(Key.DirectionDown); assertFocus("Evening Report")
    }

    @Test fun theGuidesFocusStaysOnScreenThroughEveryChannel() {
        open(LiveTvView.Guide, watching = 0)
        repeat(LiveTvSeed.channels.size - 1) {
            rig.press(Key.DirectionDown)
            val cell = compose.onNode(isFocused()).getBoundsInRoot()
            assertTrue("row $it: $cell", cell.top >= 200.dp - 95.dp && cell.bottom <= 540.dp - 27.dp + 1.dp)
        }
        assertFocus("Clay")
        repeat(LiveTvSeed.channels.size - 1) { rig.press(Key.DirectionUp) }
        assertFocus("Evening Report")
    }

    @Test fun aProgrammeOpensOnWatchAndBackReturnsToIt() {
        open(LiveTvView.Guide)
        rig.press(Key.DirectionCenter); assertFocus("Watch")
        assertTrue(rig.shows("Record series"))
        rig.pressBack(); assertFocus("The Long Tide")
        rig.press(Key.DirectionRight); rig.press(Key.DirectionCenter); assertFocus("Record")
        assertTrue(rig.shows("Remind me at"))
    }

    /** Paused, so the controls do not hide while the test reads them. */
    @Test fun fullScreenOpensOnPauseAndWhatAControlOpenedGivesFocusBackToIt() {
        open(LiveTvView.OnNow) { it.copy(paused = true) }
        rig.press(Key.DirectionDown); assertFocus("Kestrel TV")
        rig.press(Key.DirectionLeft); assertFocus("Full screen")
        rig.press(Key.DirectionCenter); assertFocus("Play live")
        rig.press(Key.DirectionRight, 2); assertFocus("Guide")
        rig.press(Key.DirectionCenter); assertFocus("The Long Tide")
        rig.pressBack(); assertFocus("Guide")
        rig.press(Key.DirectionRight, 3); assertFocus("More")
        rig.press(Key.DirectionCenter); assertFocus("Captions")
        assertTrue(rig.shows("Leave Live TV"))
        rig.pressBack(); assertFocus("More")
        rig.pressBack(); assertFalse(rig.shows("More"))
        // The channel that was playing, not the one focus was on when it was entered.
        rig.pressBack(); assertFocus("Harbor 7")
        compose.onNode(hasText("On now") and isSelected()).assertExists()
    }

    @Test fun timesAreSaidOnceWhenBothAreInTheSameHalfOfTheDay() {
        val zone = java.util.TimeZone.getDefault()
        val midnight = LiveTvSeed.now - LiveTvSeed.now.mod(86_400L) - zone.getOffset(LiveTvSeed.now * 1000) / 1000
        fun at(hours: Int) = midnight + hours * 3600L
        assertEquals("8:00 to 10:00 PM", encoreAiringTimes(LiveTvProgramme(at(20), at(22), "x")))
        assertEquals("11:00 AM to 1:00 PM", encoreAiringTimes(LiveTvProgramme(at(11), at(13), "x")))
    }

    private fun recordings(test: (DvrController) -> Unit) = DvrSeed().use { server ->
        val scope = kotlinx.coroutines.MainScope()
        try {
            val dvr = DvrController(DvrApi(server.origin, "viewer"), scope)
            rig.viewModel { name, _ -> error(name) }
            rig.host { DvrRecordingsScreen(dvr, onOpenItem = { rig.nav.navigate("detail") }, onOpenRecording = { rig.nav.navigate("detail") }, onOpenActivity = {}, onBack = {}) }
            test(dvr)
        } finally { scope.cancel() }
    }

    @Test fun recordingsOpenOnTheFirstRowWithItsActionBesideIt() = recordings {
        rig.await("Evening Report")
        assertFocus("Evening Report")
        rig.press(Key.DirectionRight); assertFocus("Cancel")
        rig.press(Key.DirectionDown); assertFocus("Skip")
        assertTrue(rig.shows("No tuner is free at that time."))
        assertFalse(rig.shows("Back"))
        rig.press(Key.DirectionUp, 2); assertFocus("Upcoming")
        rig.press(Key.DirectionLeft); rig.press(Key.DirectionCenter); assertFocus("Saved")
        rig.await("Harbor Lights")
        assertFocus("Saved")
        rig.press(Key.DirectionDown); assertFocus("The Long Tide")
        rig.press(Key.DirectionCenter); assertTrue(rig.shows("The title page"))
    }

    /** What is being recorded arrives after the page does, and ends while it is open. */
    @Test fun recordingActivityAlwaysHasFocus() = DvrSeed().use { server ->
        val scope = kotlinx.coroutines.MainScope()
        try {
            val dvr = DvrController(DvrApi(server.origin, "viewer"), scope)
            @Suppress("UNCHECKED_CAST")
            val state = DvrController::class.java.getDeclaredField("mutableState").apply { isAccessible = true }.get(dvr) as kotlinx.coroutines.flow.MutableStateFlow<DvrScreenState>
            fun recording(vararg titles: String) {
                val now = LiveTvSeed.now
                compose.runOnIdle {
                    state.value = state.value.copy(overviewReceivedAtNanos = System.nanoTime(), overview = DvrOverview(server_now_ms = now * 1000, availability = "complete", active = titles.map {
                        DvrActiveRecording(it, "c1", now, it, durable_state = "recording", airing_end = now + 3600, capture_start = now, capture_end = now + 3600, display_state = "Recording")
                    }))
                }
                rig.settle()
            }
            rig.viewModel { name, _ -> error(name) }
            rig.host { DvrCaptureActivityScreen(dvr, onOpenRecording = {}, onBack = {}) }
            assertFocus("Status unavailable")
            recording("Low Water", "Night Ferry", "Glasshouse"); assertFocus("Low Water")
            rig.press(Key.DirectionDown); assertFocus("Night Ferry")
            recording("Low Water", "Night Ferry"); assertFocus("Night Ferry")
            recording("Low Water"); assertFocus("Low Water")
            recording(); assertFocus("No active recordings")
        } finally { scope.cancel() }
    }

    @Test fun aSeriesRuleOpensItsChoicesAndBackReturnsToIt() = recordings {
        rig.await("Evening Report")
        rig.press(Key.DirectionUp); rig.press(Key.DirectionRight, 2); assertFocus("Series rules")
        rig.press(Key.DirectionCenter); rig.await("Harbor Lights")
        rig.press(Key.DirectionDown); assertFocus("Harbor Lights")
        rig.press(Key.DirectionCenter); assertFocus("Disable")
        rig.pressBack(); assertFocus("Harbor Lights")
    }

    @Test fun theServersOwnChannelsAreTheSamePageAsOnNow() {
        val vm = rig.viewModel { name, _ -> error(name) }
        tv.plurx.app.ui.AppViewModel::class.java.getDeclaredField("origin").apply { isAccessible = true }.set(vm, "http://127.0.0.1:9")
        rig.host {
            androidx.compose.runtime.CompositionLocalProvider(tv.plurx.app.ui.LocalLiveTvSwitcher provides tv.plurx.app.ui.LiveTvSwitcher(LiveTvView.entries) {}) {
                tv.plurx.app.librarychannels.LibraryChannelsScreen(vm, onWatchFromStart = { _, _, _ -> }, onBack = {})
            }
        }
        tv.plurx.app.librarychannels.LibraryChannelSeed.apply()
        rig.settle()
        assertFocus("Harbor Nights")
        rig.press(Key.DirectionDown, 3); assertFocus("Film Noir")
        rig.press(Key.DirectionLeft); assertFocus("Watch")
        rig.press(Key.DirectionRight, 3); assertFocus("Film Noir")
        rig.press(Key.DirectionUp, 4); assertFocus("Channels")
        assertFalse(rig.shows("Library channels"))
        assertFalse(rig.shows("Layout"))
    }
}

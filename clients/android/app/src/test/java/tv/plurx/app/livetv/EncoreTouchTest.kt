package tv.plurx.app.livetv

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.width
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreSegments
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.LiveTvView

private val VIEWS = listOf("On now", "Guide", "Recordings", "Channels")

/** Encore's Live TV and its sheets under a finger (ENCORE-DESIGN-CONTRACT.md §5.2, §5.3). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w412dp-h892dp-port-xhdpi")
class EncoreTouchTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)
    private var view by mutableStateOf<LiveTvView?>(LiveTvView.OnNow)

    private fun open(watching: Int? = 0, recordings: Boolean = true) {
        rig.viewModel { name, _ -> error(name) }
        rig.host(touch = true) {
            val switcher = if (recordings) null else tv.plurx.app.ui.LiveTvSwitcher(listOf(LiveTvView.OnNow, LiveTvView.Guide)) {}
            androidx.compose.runtime.CompositionLocalProvider(tv.plurx.app.ui.LocalLiveTvSwitcher provides switcher) {
                LiveTvScreen("http://127.0.0.1:9", requestedView = view, onRequestedViewShown = { view = null }, onBack = {})
            }
        }
        // Paused, so full screen's controls stay while the test reads them.
        LiveTvSeed.apply(watching) { it.copy(paused = true) }
        rig.settle()
    }

    private fun bounds(text: String) = compose.onAllNodes((hasText(text) or hasContentDescription(text)) and hasClickAction()).onFirst().getBoundsInRoot()
    private fun assertView(name: String) = compose.onNode(hasText(name) and isSelected() and hasClickAction()).assertExists()

    @Test fun aListingCannotChooseANewArtworkOrigin() {
        val station = "https://example.test/logo"
        val still = "https://example.test/film"
        assertEquals(still, LiveTvGuideReducer.programmeArtworkUrl(still, station))
        assertEquals(null, LiveTvGuideReducer.programmeArtworkUrl("https://other.test/film", station))
        assertEquals(null, LiveTvGuideReducer.programmeArtworkUrl(still, null))
        assertEquals(null, LiveTvGuideReducer.programmeArtworkUrl("http://example.test/film", station))
    }

    @Test fun aPhoneHasTheViewsInOneSwitcherUnderThePictureAndItsControls() {
        open()
        assertView("On now")
        listOf("Play live", "Mute", "Full screen", "More", "On now", "Guide", "Recordings").forEach {
            assertTrue("$it: ${bounds(it)}", bounds(it).height >= 48.dp && bounds(it).width >= 48.dp)
        }
        assertTrue(bounds("Play live").top < bounds("Guide").top && bounds("Guide").top < bounds("Harbor 7").top)
        assertTrue(bounds("Harbor 7").height >= 64.dp)
        rig.tap("Guide"); assertView("Guide")
        assertTrue(rig.shows("Evening Report 2"))
        rig.tap("Recordings"); assertView("Recordings")
        assertTrue(rig.shows("Series rules"))
        assertTrue("the picture stays", rig.shows("Full screen"))
        rig.pressBack(); assertView("Guide")
    }

    @Test fun choosingTheChannelBeingWatchedFillsThePhonesScreenAndBackLeavesIt() {
        open()
        rig.tap("Bay News")
        assertFalse(rig.shows("Recordings"))
        assertTrue(rig.shows("Channels"))
        rig.pressBack(); if (!rig.shows("Recordings")) rig.pressBack()
        assertView("On now")
    }

    @Test fun moreHasWhatHasNoControlOfItsOwnAndAFilterSaysSo() {
        open()
        rig.tap("More")
        listOf("Find a channel", "Captions", "Playback info", "Stop", "Refresh channels", "Report a problem").forEach { assertTrue(it, rig.shows(it)) }
        rig.tap("Favorites only")
        assertFalse(rig.shows("Refresh channels"))
        assertFalse(rig.shows("Harbor 7"))
        assertTrue(rig.shows("Northfield"))
        rig.tap("Favorites")
        assertTrue(rig.shows("Open Kitchen"))
    }

    @Test fun withNothingPlayingThePhoneStillHasSearchAndMore() {
        open(watching = null)
        assertFalse(rig.shows("Mute"))
        assertTrue(bounds("Find a channel").width >= 48.dp)
        assertView("On now")
        rig.tap("More")
        assertTrue(rig.shows("Refresh channels"))
        assertFalse(rig.shows("Captions"))
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletHasThePictureBesideItsChannelsInEachView() {
        open()
        assertTrue(bounds("Harbor 7").left > bounds("More").right)
        assertEquals(bounds("Guide").top, bounds("Recordings").top)
        assertTrue("what follows", rig.shows("Evening Report 2"))
        rig.tap("Evening Report 2")
        assertTrue(rig.shows("Record series"))
        rig.pressBack()
        rig.tap("Recordings"); assertView("Recordings")
        assertTrue(rig.shows("Series rules"))
        rig.pressBack(); assertView("On now")
        rig.tap("Guide"); assertView("Guide")
        assertTrue(rig.shows("Later"))
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aLiveOnlyServerShowsTheListingWithoutOfferingDvrActions() {
        open(recordings = false)
        rig.tap("Evening Report 2")
        assertTrue(rig.shows("Back to listings"))
        assertFalse(rig.shows("Record series"))
        assertFalse(rig.shows("Record"))
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletInspectsAiringAndFutureListingsBesideTheGuide() {
        open()
        rig.tap("Harbor 7")
        assertTrue(rig.shows("Watch live"))
        assertTrue(rig.shows("Back to listings"))
        compose.onNode(hasText("Harbor 7") and isSelected() and hasClickAction()).assertExists()
        assertEquals("reading another listing keeps the tuner", "c0", LiveTvSeed.shown.watching?.id)
        rig.tap("Watch Bay News live")
        rig.pressBack()
        assertView("On now")
        compose.onNode(hasText("Bay News") and isSelected() and hasClickAction()).assertExists()
        rig.tap("Guide")
        rig.tap("Evening Report 2")
        assertTrue(rig.shows("Record series"))
        assertTrue(rig.shows("Remind me"))
        assertFalse(rig.shows("Watch live"))
        assertTrue(rig.shows("Later"))
        compose.onNode(hasText("Evening Report 2") and isSelected() and hasClickAction()).assertExists()
        rig.pressBack()
        assertFalse(rig.shows("Back to listings"))
        assertView("Guide")
    }

    /** Three-button navigation stands at the side of a phone on its side. */
    @Config(qualifiers = "w892dp-h412dp-land-xhdpi") @Test fun aPhoneOnItsSideKeepsClearOfTheNavigationBar() {
        open()
        val before = bounds("Harbor 7").right
        val page = compose.activity.findViewById<android.view.ViewGroup>(android.R.id.content).getChildAt(0)
        val bar = androidx.core.view.WindowInsetsCompat.Builder()
            .setInsets(androidx.core.view.WindowInsetsCompat.Type.navigationBars(), androidx.core.graphics.Insets.of(0, 0, 96, 0)).build()
        compose.runOnIdle { androidx.core.view.ViewCompat.dispatchApplyWindowInsets(page, bar) }
        rig.settle()
        assertEquals(before.value - 48f, bounds("Harbor 7").right.value, 1f)
    }

    @Config(qualifiers = "w800dp-h1280dp-port-xhdpi") @Test fun anUprightTabletKeepsItsActionsOnTheScreen() {
        open()
        assertTrue("${bounds("Change layout")}", bounds("Change layout").width >= 48.dp && bounds("Change layout").right <= 800.dp)
        assertTrue(bounds("Harbor 7").top > bounds("More").bottom)
    }

    private fun sheet(vararg lists: String, chosen: MutableList<String>, closed: () -> Unit) {
        rig.viewModel { name, _ -> error(name) }
        var current by mutableStateOf("English")
        var open by mutableStateOf(true)
        rig.host(touch = true) {
            Text("The page")
            if (open) EncorePanel("Audio", lists.map { list ->
                EncorePanelTab(list, listOf("English", "French").map { name -> RemoteChoice(name, "$list $name", name == current) { current = name; chosen += name; RemoteOutcome.Applied } })
            }, onClose = { open = false; closed() })
        }
    }

    @Test fun aSheetOfSeveralListsMarksTheChoiceAndStaysOpen() {
        val chosen = mutableListOf<String>(); var closed = 0
        sheet("Audio", "Subtitles", chosen = chosen) { closed++ }
        compose.onNode(hasText("Audio English") and isSelected()).assertExists()
        rig.tap("Audio French")
        compose.onNode(hasText("Audio French") and isSelected()).assertExists()
        rig.tap("Subtitles")
        assertTrue(rig.shows("Subtitles French"))
        assertEquals(0, closed)
        rig.pressBack()
        assertEquals(1, closed)
        assertEquals(listOf("French"), chosen)
    }

    @Test fun aSheetOfOneListClosesOnAChoice() {
        val chosen = mutableListOf<String>(); var closed = 0
        sheet("Quality", chosen = chosen) { closed++ }
        rig.tap("Quality French")
        assertEquals(1, closed)
        assertEquals(listOf("French"), chosen)
    }

    /** The sheet closes by Back, by a touch beside it and by a drag; the bar at its top is only drawn. */
    @Test fun everyControlOfASheetHasANameAndRoomForAFinger() {
        sheet("Audio", "Subtitles", chosen = mutableListOf()) {}
        val controls = compose.onAllNodes(hasClickAction() and hasAnyAncestor(isDialog())).fetchSemanticsNodes()
        assertTrue(controls.size >= 4)
        val density = compose.activity.resources.displayMetrics.density
        controls.forEach { control ->
            val name = control.config.getOrNull(SemanticsProperties.Text)?.joinToString() ?: control.config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString()
            assertFalse("${control.config}", name.isNullOrEmpty())
            assertTrue("$name: ${control.boundsInRoot}", control.boundsInRoot.height >= 48 * density - 1)
        }
    }

    private fun largeText(scale: Float, width: Dp, shown: Int = 0, content: @Composable () -> Unit = { EncoreSegments(VIEWS, shown, {}) }) {
        rig.host(touch = true) {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, scale)) { Box(Modifier.width(width)) { content() } }
        }
    }

    private fun assertWhole(vararg names: String) = names.forEach { name ->
        val laid = mutableListOf<TextLayoutResult>()
        compose.onNode(hasText(name) and !hasClickAction(), useUnmergedTree = true).performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(laid) }
        laid.single().let { assertTrue("$name wants ${it.multiParagraph.maxIntrinsicWidth} of ${it.size}", it.lineCount == 1 && it.multiParagraph.maxIntrinsicWidth <= it.size.width) }
    }

    @Test fun largeTextTakesItsRoomFromShorterViews() {
        largeText(1.3f, 380.dp)
        assertWhole(*VIEWS.toTypedArray())
        assertTrue(bounds("Recordings").width > bounds("Guide").width)
        VIEWS.forEach { assertTrue("$it is out of sight: ${bounds(it)}", bounds(it).left >= 0.dp && bounds(it).right <= 380.dp) }
    }

    @Test fun atTheUsualSizeTheViewsAreEqual() {
        largeText(1f, 380.dp)
        assertEquals(bounds("Recordings").width.value, bounds("Guide").width.value, 1f)
    }

    @Test fun whatNoLongerFitsScrollsToTheViewOnScreen() {
        largeText(2f, 380.dp, shown = 3)
        assertWhole(*VIEWS.toTypedArray())
        assertTrue("${bounds("Channels")}", bounds("Channels").right <= 380.dp && bounds("Channels").width >= 48.dp)
    }

    @Test fun aViewAmongUnequalOnesIsScrolledToWhereItIs() {
        largeText(1.6f, 300.dp) { EncoreSegments(listOf("Everything recorded this year", "Guide", "On", "Now"), 1, {}) }
        val guide = compose.onNode(hasText("Guide") and hasClickAction()).getUnclippedBoundsInRoot()
        assertTrue("$guide", guide.left >= 0.dp && guide.right <= 300.dp)
    }

    @Test fun theLiveControlsKeepTheirWordsWithLargeText() {
        largeText(1.3f, 440.dp) { EncoreLiveControls(false, false, false, stacked = false, {}, {}, {}, {}) }
        assertWhole("Pause", "Mute", "Full screen", "More")
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletsGuidePreviewHasButtonsForAFinger() {
        open()
        rig.tap("Guide")
        listOf("Watch", "Record", "Record series", "Remind me").forEach { assertTrue("$it: ${bounds(it)}", bounds(it).height >= 48.dp) }
        assertFalse(rig.shows("FOCUSED"))
    }
}

package tv.plurx.app.livetv

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.createAndroidComposeRule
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
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import kotlinx.coroutines.flow.first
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

    /** The choice is the device's, so one test's would be the next one's. */
    @org.junit.Before fun thePictureIsShown() = kotlinx.coroutines.runBlocking {
        tv.plurx.app.data.SettingsStore(androidx.test.core.app.ApplicationProvider.getApplicationContext()).saveLiveTvGuideExpanded(false)
    }
    private var view by mutableStateOf<LiveTvView?>(LiveTvView.OnNow)

    private fun open(watching: Int? = 0, recordings: Boolean = true, largeText: Float = 1f, change: (LiveTvPlayerState) -> LiveTvPlayerState = { it }) {
        LiveTvSeed.renew()
        rig.viewModel { name, _ -> error(name) }
        rig.host(touch = true) {
            val switcher = if (recordings) null else tv.plurx.app.ui.LiveTvSwitcher(listOf(LiveTvView.OnNow, LiveTvView.Guide)) {}
            CompositionLocalProvider(tv.plurx.app.ui.LocalLiveTvSwitcher provides switcher, LocalDensity provides Density(LocalDensity.current.density, largeText)) {
                LiveTvScreen("http://127.0.0.1:9", requestedView = view, onRequestedViewShown = { view = null }, onBack = {})
            }
        }
        // Paused, so full screen's controls stay while the test reads them.
        LiveTvSeed.apply(watching) { change(it.copy(paused = true)) }
        rig.settle()
    }

    private fun bounds(text: String) = compose.onAllNodes((hasText(text) or hasContentDescription(text)) and hasClickAction()).onFirst().getBoundsInRoot()
    private fun shownOnScreen(text: String, width: Dp, height: Dp) = bounds(text).let {
        assertTrue("$text: $it", it.width >= 47.dp && it.height >= 47.dp && it.left >= 0.dp && it.right <= width && it.top >= 0.dp && it.bottom <= height)
    }
    private fun picture() = compose.onNode(hasTestTag("live-picture")).getBoundsInRoot()
    private fun surfaces(): List<android.view.View> = mutableListOf<android.view.View>().also { found ->
        fun walk(view: android.view.View) {
            if (view is androidx.media3.ui.PlayerView) found += view
            (view as? android.view.ViewGroup)?.let { group -> (0 until group.childCount).forEach { walk(group.getChildAt(it)) } }
        }
        walk(compose.activity.window.decorView)
    }
    private fun assertView(name: String) = compose.onNode(hasText(name) and isSelected() and hasClickAction()).assertExists()

    @Test fun aPhoneHasTheViewsInOneSwitcherUnderThePictureAndItsControls() {
        open()
        assertView("On now")
        listOf("Play live", "Stop", "Mute", "Full screen", "More", "On now", "Guide", "Recordings", "Expand list").forEach {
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

    @Test fun choosingAChannelNeverFillsThePhonesScreen() {
        open()
        rig.tap("Bay News"); assertView("On now")
        assertEquals("the one playing is not tuned again", "c0", LiveTvSeed.shown.watching?.id)
        rig.tap("Harbor 7"); assertView("On now")
    }

    @Test fun fullScreenNamesItsWayOutAndBackIsTheSame() {
        open()
        rig.tap("Full screen")
        assertFalse(rig.shows("Recordings"))
        assertFalse("Exit full screen does its job", rig.shows("Channels"))
        listOf("Exit full screen", "Play live", "Stop", "Mute", "Captions", "Guide", "Info", "More").forEach { shownOnScreen(it, 412.dp, 892.dp) }
        rig.tap("Exit full screen"); assertView("On now")
        rig.tap("Full screen"); rig.pressBack(); assertView("On now")
    }

    @Test fun moreHasWhatHasNoControlOfItsOwnAndAFilterSaysSo() {
        open()
        rig.tap("More")
        listOf("Find a channel", "Captions", "Playback info", "Refresh channels", "Report a problem").forEach { assertTrue(it, rig.shows(it)) }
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

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletHasThePictureOverItsChannelsInEachView() {
        open()
        val watching = picture()
        assertTrue("the controls stand beside it", bounds("Play live").left > watching.right && bounds("Full screen").bottom <= watching.bottom + 1.dp)
        assertTrue("the channels stand under it, across the page", bounds("Harbor 7").top > watching.bottom && bounds("Harbor 7").width > 900.dp)
        listOf("Play live", "Stop", "Mute", "More", "Full screen", "Record", "Expand list").forEach { shownOnScreen(it, 1280.dp, 800.dp) }
        rig.tap("Guide"); assertView("Guide")
        assertEquals("both views share one picture", watching, picture())
        assertTrue(rig.shows("Later"))
        rig.tap("Recordings"); assertView("Recordings")
        assertTrue(rig.shows("Series rules"))
        assertEquals("in a strip", 80.dp, picture().height)
        assertTrue(rig.shows("Stop"))
        rig.pressBack(); assertView("Guide")
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun theGuidesBarGivesItThePageAndGivesItBack() {
        open(); rig.tap("Guide")
        val watching = picture(); val surface = surfaces()
        rig.tap("Expand guide")
        assertEquals(80.dp, picture().height)
        listOf("Show picture", "Play live", "Stop", "Mute", "Full screen").forEach { shownOnScreen(it, 1280.dp, 800.dp) }
        assertEquals("one player, in the same view", 1, surfaces().size)
        assertTrue(surfaces().single() === surface.single())
        assertEquals("nothing was tuned again", "c0", LiveTvSeed.shown.watching?.id)
        rig.tap("On now"); assertTrue("one choice for both views", rig.shows("Show picture"))
        rig.pressBack(); assertEquals("Back gives the picture back first", watching, picture())
        assertTrue(rig.shows("Expand list")); assertView("On now")
        val drag = compose.onNode(hasTestTag("live-guide-bar"))
        drag.performTouchInput { down(topCenter + androidx.compose.ui.geometry.Offset(0f, 12f)); repeat(8) { moveBy(androidx.compose.ui.geometry.Offset(0f, -30f)) }; up() }
        rig.settle()
        assertEquals("a drag does the same", 80.dp, picture().height)
        assertTrue(surfaces().single() === surface.single())
        drag.performTouchInput { down(topCenter + androidx.compose.ui.geometry.Offset(0f, 12f)); repeat(8) { moveBy(androidx.compose.ui.geometry.Offset(0f, 30f)) }; up() }
        rig.settle()
        assertEquals(watching, picture())
    }

    /** Each choice is saved, and the store can report one after the viewer has chosen again. */
    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aSaveReportedLateDoesNotUndoTheLastChoice() {
        open(); rig.tap("Guide")
        val watching = picture()
        // The page hears of a save on another thread; two it has not heard of yet can arrive as one.
        fun heard() = repeat(10) { Thread.sleep(50); rig.settle() }
        rig.tap("Expand guide"); rig.pressBack(); heard()
        assertEquals(watching, picture())
        kotlinx.coroutines.runBlocking {
            tv.plurx.app.data.SettingsStore(androidx.test.core.app.ApplicationProvider.getApplicationContext()).saveLiveTvGuideExpanded(true)
        }
        heard()
        assertEquals("the picture stays where Back put it", watching, picture())
        assertTrue(rig.shows("Expand guide"))
    }

    /** A choice is saved, and the saved value comes back. An earlier one that comes back late is not the viewer's. */
    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun anEarlierGuideChoiceThatArrivesLateChangesNothing() {
        val settings = tv.plurx.app.data.SettingsStore(androidx.test.core.app.ApplicationProvider.getApplicationContext())
        fun saved(expanded: Boolean) = kotlinx.coroutines.runBlocking { settings.liveTvGuideExpanded.first { it == expanded } }
        open(); rig.tap("Guide"); rig.tap("Expand guide")
        saved(true)
        kotlinx.coroutines.runBlocking { settings.saveLiveTvGuideExpanded(false) }
        saved(false)
        repeat(20) { Thread.sleep(25); rig.settle() }
        assertTrue("the guide keeps the page", rig.shows("Show picture"))
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun backLeavesTheFullScreenGuideThenFullScreenThenTheExpandedGuide() {
        open(); rig.tap("Guide"); rig.tap("Expand guide"); rig.tap("Full screen")
        rig.tap("Guide")
        listOf("Hide guide", "Exit full screen", "Stop").forEach { shownOnScreen(it, 1280.dp, 800.dp) }
        rig.pressBack()
        assertFalse(rig.shows("Hide guide")); assertTrue(rig.shows("Exit full screen"))
        rig.pressBack()
        assertFalse(rig.shows("Exit full screen")); assertTrue("the layout it was opened from", rig.shows("Show picture"))
        rig.pressBack()
        assertTrue(rig.shows("Expand guide"))
        assertFalse("nothing is left to step back from", compose.activity.onBackPressedDispatcher.hasEnabledCallbacks())
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun choosingAChannelInFullScreenKeepsItAndClosesTheGuide() {
        open(); rig.tap("Full screen"); rig.tap("Guide")
        compose.onNode(hasText("Harbor 7") and hasText("3.1") and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick)
        rig.settle()
        assertFalse(rig.shows("Hide guide")); assertFalse(rig.shows("Expand"))
    }

    /** A replacement has no picture for a moment. It can still be left and stopped. */
    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun fullScreenStaysWhileOneChannelReplacesAnother() {
        open(); rig.tap("Full screen")
        LiveTvSeed.apply(1) { it.copy(playing = false, busy = true, message = "Starting Harbor 7…") }; rig.settle()
        assertTrue(rig.shows("Starting Harbor 7"))
        listOf("Exit full screen", "Stop").forEach { shownOnScreen(it, 1280.dp, 800.dp) }
        assertFalse(rig.shows("Mute"))
        rig.tap("Exit full screen"); assertView("On now")
        assertTrue("and on the page", rig.shows("Stop"))
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun stopSaysWhatWasStoppedAndOffersItAgain() {
        open(); rig.tap("Guide")
        val guide = compose.onNode(hasTestTag("live-guide-bar")).getBoundsInRoot().top
        rig.tap("Stop")
        assertTrue(rig.shows("Nothing is playing"))
        assertTrue(rig.shows("You stopped 2.1 Bay News at"))
        shownOnScreen("Watch Bay News again", 1280.dp, 800.dp)
        listOf("Expand guide", "Show picture", "Full screen", "Mute").forEach { assertFalse(it, rig.shows(it)) }
        assertTrue("the guide takes the page", compose.onNode(hasTestTag("live-guide-bar")).getBoundsInRoot().top < guide)
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun theTunerIsCalledFreeOnlyOnceItIs() {
        val stopped = LiveTvStopped(LiveTvSeed.channels[0], LiveTvSeed.now)
        open(watching = null) { it.copy(stopped = stopped) }
        assertFalse(rig.shows("The tuner is free."))
        assertTrue(rig.shows("Press play beside any channel to watch."))
        LiveTvSeed.apply { it.copy(stopped = stopped.copy(released = true)) }; rig.settle()
        assertTrue(rig.shows("The tuner is free."))
        LiveTvSeed.apply { it.copy(stopped = stopped, message = "Owner cleanup is unconfirmed. Retry Stop before opening another channel.") }; rig.settle()
        assertTrue(rig.shows("Owner cleanup is unconfirmed")); assertTrue(rig.shows("Retry cleanup"))
        assertFalse(rig.shows("Watch Bay News again"))
    }

    /** Leaving the app ends the channel too, and nobody pressed Stop. */
    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aChannelThatEndedByItselfIsNotCalledStoppedByTheViewer() {
        open(watching = null) { it.copy(stopped = LiveTvStopped(LiveTvSeed.channels[0], null, released = true), message = "Live TV stopped. Select a channel to resume.") }
        assertFalse(rig.shows("You stopped")); assertTrue(rig.shows("Live TV stopped."))
        shownOnScreen("Watch Bay News again", 1280.dp, 800.dp)
    }

    /** No width and no text size takes a control away. */
    private fun assertEveryControl(width: Dp, height: Dp, expanded: Boolean = true) {
        listOf("Play live", "Stop", "Mute", "Full screen", "More", "Expand guide").forEach { shownOnScreen(it, width, height) }
        assertWhole("Stop")
        if (!expanded) return
        rig.tap("Expand guide")
        listOf("Play live", "Stop", "Mute", "Full screen", "Show picture").forEach { shownOnScreen(it, width, height) }
        rig.tap("Full screen")
        listOf("Exit full screen", "Play live", "Stop", "Mute", "Captions", "Guide", "Info", "More").forEach { shownOnScreen(it, width, height) }
    }

    @Config(qualifiers = "w320dp-h640dp-port-xhdpi") @Test fun aNarrowPhoneHasEveryControl() { open(); rig.tap("Guide"); assertEveryControl(320.dp, 640.dp) }
    @Test fun aPhoneWithLargeTextHasEveryControl() { open(largeText = 2f); rig.tap("Guide"); assertEveryControl(412.dp, 892.dp) }
    @Config(qualifiers = "w800dp-h1280dp-port-xhdpi") @Test fun anUprightTabletWithLargeTextHasEveryControl() { open(largeText = 2f); rig.tap("Guide"); assertEveryControl(800.dp, 1280.dp) }
    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletWithLargeTextHasEveryControl() { open(largeText = 2f); rig.tap("Guide"); assertEveryControl(1280.dp, 800.dp) }
    @Config(qualifiers = "w640dp-h360dp-land-xhdpi") @Test fun aSmallPhoneOnItsSideHasEveryControl() { open(); rig.tap("Guide"); assertEveryControl(640.dp, 360.dp) }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aLiveOnlyServerShowsTheListingWithoutOfferingDvrActions() {
        open(recordings = false)
        assertFalse(rig.shows("Record"))
        rig.tap("Evening Report 2")
        assertTrue(rig.shows("What's playing"))
        assertFalse(rig.shows("Record series"))
        assertFalse(rig.shows("Record"))
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletReadsAnyListingBesideThePictureWhichPlaysOn() {
        open()
        val watching = picture()
        rig.tap("Harbor 7")
        assertTrue(rig.shows("Watch live"))
        compose.onNode(hasText("Harbor 7") and isSelected() and hasClickAction()).assertExists()
        assertEquals("reading another listing keeps the tuner", "c0", LiveTvSeed.shown.watching?.id)
        assertEquals("and the picture", watching, picture())
        listOf("Play live", "Stop", "Mute", "Captions", "Full screen").forEach { shownOnScreen(it, 1280.dp, 800.dp) }
        rig.tap("What's playing")
        assertFalse(rig.shows("Watch live"))
        rig.tap("Guide")
        compose.onAllNodes(hasText("The Long Tide") and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick); rig.settle()
        assertTrue("a programme that is on leads with watching it", rig.shows("Watch live"))
        assertEquals("c0", LiveTvSeed.shown.watching?.id)
        rig.tap("Evening Report 2")
        assertTrue(rig.shows("Record series"))
        assertTrue(rig.shows("Remind me"))
        assertFalse(rig.shows("Watch live"))
        compose.onNode(hasText("Evening Report 2") and isSelected() and hasClickAction()).assertExists()
        rig.pressBack()
        assertFalse(rig.shows("What's playing"))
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

    @Config(qualifiers = "w800dp-h1280dp-port-xhdpi") @Test fun anUprightTabletHasItsControlsUnderThePicture() {
        open()
        assertTrue(bounds("Play live").top > picture().bottom && bounds("Harbor 7").top > bounds("Full screen").bottom)
        listOf("Play live", "Stop", "Mute", "More", "Record", "Full screen", "Expand list").forEach { shownOnScreen(it, 800.dp, 1280.dp) }
        rig.tap("Harbor 7")
        assertTrue("its details open over the page", rig.shows("Record series"))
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

    @Test fun controlsTakeAnotherLineBeforeTheyLoseAWord() {
        val names = listOf("Pause", "Stop", "Mute", "Full screen", "More")
        largeText(2f, 300.dp) { EncoreControlLines(names.map { EncoreControl(androidx.compose.material.icons.Icons.Filled.Stop, it) {} }) }
        assertWhole(*names.toTypedArray())
        names.forEach { shownOnScreen(it, 300.dp, 892.dp) }
    }

    @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") @Test fun aTabletsListingHasButtonsForAFinger() {
        open()
        rig.tap("Guide"); rig.tap("Evening Report 2")
        listOf("Record", "Record series").forEach { assertTrue("$it: ${bounds(it)}", bounds(it).height >= 48.dp) }
        assertFalse(rig.shows("FOCUSED"))
    }
}

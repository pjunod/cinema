package tv.plurx.app.librarychannels

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.width
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.Player
import androidx.media3.common.TrackGroup
import androidx.media3.common.Tracks
import androidx.navigation.compose.rememberNavController
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import com.sun.net.httpserver.HttpServer
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetSocketAddress
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.MainNav
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelCapabilities
import tv.plurx.app.data.LibraryChannelOccurrence
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.data.LibraryChannelRecipe
import tv.plurx.app.data.LibraryChannelResolved
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.Session
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.AppViewModel
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.HomeState
import tv.plurx.app.ui.LiveTvSwitcher
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.PlurxTheme

private const val PHONE = "w412dp-h892dp-port-mdpi"
private const val PHONE_SIDEWAYS = "sw412dp-w892dp-h412dp-land-mdpi"
private const val TABLET = "sw800dp-w1280dp-h800dp-land-mdpi"
private const val TABLET_UPRIGHT = "sw800dp-w800dp-h1280dp-port-mdpi"

/** Encore's Channels on a phone and a tablet, under a finger. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = PHONE)
class EncoreLibraryChannelsTouchTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val now = System.currentTimeMillis()
    private val did = mutableListOf<String>()
    private var mainFill = 0
    private lateinit var input: InputModeManager

    private fun channel(id: String, name: String, enabled: Boolean = true, generation: String? = "g", favourite: Boolean = false, edits: Boolean = false) =
        LibraryChannel(id, 1, name, enabled = enabled, revision = 1, recipe = LibraryChannelRecipe(), active_generation_id = generation, favourite = favourite, can_edit = edits)

    private fun programme(channel: String, item: Long, title: String, start: Long, length: Long = 7_500_000) =
        LibraryChannelProgramme("library", channel, "g", 0, 0, start, start + length, item, item, title)

    private val harbor = channel("a", "Harbor Nights", favourite = true, edits = true)
    private val channels = listOf(
        harbor, channel("b", "Saturday Matinee"), channel("c", "Northfield Day", favourite = true),
        channel("d", "Short Docs"), channel("e", "Kids' Corner"), channel("f", "Late Noir"), channel("g", "Space Docs"),
    )
    private val titles = listOf("The Long Tide", "Glasshouse", "Pilot", "Salt Road", "Paper Lanterns", "Night Ferry", "The Quiet Orbit")
    private val programmes = channels.mapIndexed { at, it -> programme(it.id, at + 1L, titles[at], now - 3_180_000 - at * 420_000L) } +
        listOf(programme("a", 8, "Night Ferry", now + 4_320_000, 6_720_000), programme("a", 9, "Ninth Bell", now + 11_040_000, 5_400_000))

    private val playing = LibraryChannelPlayerState(
        channels, programmes, harbor,
        LibraryChannelResolved("library", "a", 1, "g", LibraryChannelOccurrence(0, 0), now, now - 3_180_000, now + 4_320_000, 1, 1, 0, LibraryChannelCapabilities(true, true, false, false)),
        title = "The Long Tide", message = "Following live · seeking and watch history are off",
    )
    private val idle = LibraryChannelPlayerState(channels, programmes)

    private val controller by lazy { LibraryChannelPlayer.get(ApplicationProvider.getApplicationContext<Application>()) }
    private fun field(name: String) = LibraryChannelPlayer::class.java.getDeclaredField(name).apply { isAccessible = true }

    @Suppress("UNCHECKED_CAST")
    private var state: LibraryChannelPlayerState
        get() = controller.state.value
        set(value) { (field("mutableState").get(controller) as MutableStateFlow<LibraryChannelPlayerState>).value = value }

    /** A server a start reaches, which never answers. */
    private fun server() = java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, method, arguments ->
        if (method.name == "resolveLibraryChannel") did += "tune ${arguments[0]}"
        if (method.name == "setLibraryChannelFavourite") did += "favorite ${arguments[0]} ${(arguments[1] as tv.plurx.app.data.LibraryChannelFavourite).favourite}"
        kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
    }

    private fun detail(id: Long) = ItemDetail(
        Item(id = id, library_id = 7, kind = "movie", title = "t$id", overview = "About t$id.", poster = "/art/p$id", backdrop = "/art/b$id"),
        files = listOf(MediaFileDto(id = id, filename = "f", width = 3840, height = 2160)),
    )

    private var views: List<LiveTvView> = LiveTvView.entries

    private fun open(from: LibraryChannelPlayerState, largeText: Float = 1f) {
        field("api").set(controller, server())
        state = from
        rig.host(touch = true) {
            mainFill = Palette.accentFill.toArgb()
            input = LocalInputModeManager.current
            val current by controller.state.collectAsState()
            CompositionLocalProvider(LocalLiveTvSwitcher provides LiveTvSwitcher(views) { did += "view $it" }, LocalDensity provides Density(LocalDensity.current.density, largeText)) {
                EncoreLibraryChannelsTouch(
                    controller, current, { item, file, channel -> did += "play $item $file $channel" },
                    detail = ::detail, guide = { _, start, end -> programmes.filter { it.ends_at_ms > start && it.starts_at_ms < end } },
                    onNew = { did += "new" }, onEdit = { did += "edit ${it.id}" }, onOpenTitle = { did += "open $it" },
                )
            }
        }
    }

    /** The choice is the device's, so one test's would be the next one's. */
    @Before fun thePictureIsShown() = expandedOnThisDevice(false)
    private fun settings() = SettingsStore(ApplicationProvider.getApplicationContext())
    private fun expandedOnThisDevice(expanded: Boolean) = runBlocking { settings().saveLiveTvGuideExpanded(expanded) }

    @After fun leaveNothingPlaying() {
        field("api").set(controller, null)
        controller.stop(clearProfile = true)
        picturesServed?.stop(0)
    }

    private fun shows(text: String) = rig.shows(text)
    /** A control or line that is exactly [text]. */
    private fun says(text: String) = compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()
    private fun left(text: String) = compose.onAllNodes(hasText(text)).onFirst().fetchSemanticsNode().boundsInRoot.left
    private fun hold(name: String) {
        compose.onAllNodes(hasText(name) and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnLongClick)
        rig.settle()
    }

    @Test fun thePhoneOffersTheViewsInOrderWithChannelsChosen() {
        open(idle)
        val order = listOf("On now", "Guide", "Recordings", "Channels").map(::left)
        assertEquals(order.sorted(), order)
        rig.tap("Guide")
        assertEquals(listOf("view Guide"), did)
    }

    @Test @Config(qualifiers = TABLET) fun theTabletKeepsOnNowAndGuideAndSwitchesBetweenThem() {
        open(idle)
        assertTrue(left("On now") < left("Guide"))
        assertFalse(shows("Recordings"))
        rig.tap("Guide")
        assertTrue(shows("Earlier"))
        rig.tap("On now")
        assertFalse(shows("Earlier"))
        assertEquals(emptyList<String>(), did)
    }

    @Test fun aChannelIsMadeByAnyoneAndEditedOnlyWhereAllowed() {
        open(idle)
        rig.tap("New channel")
        rig.tap("More for Harbor Nights")
        rig.tap("Edit channel")
        assertEquals(listOf("new", "edit a"), did)
        hold("Saturday Matinee")
        assertTrue(shows("Add to favorites"))
        assertFalse(shows("Edit channel"))
    }

    @Test fun aTapOnARowWatchesItAndItsMoreWatchesFromStart() {
        open(idle)
        rig.tap("More for Harbor Nights"); rig.tap("From start")
        rig.tap("Saturday Matinee")
        assertEquals(listOf("play 1 1 a", "tune b"), did)
        assertFalse("where it was chosen", shows("Exit full screen"))
    }

    @Test fun choosingTheChannelOnScreenNeitherJoinsItAgainNorFillsTheScreen() {
        open(playing)
        rig.tap("Harbor Nights")
        assertEquals(emptyList<String>(), did)
        assertFalse(shows("Exit full screen"))
    }

    private fun bounds(text: String) = compose.onAllNodes((hasText(text) or hasContentDescription(text)) and hasClickAction()).onLast().getBoundsInRoot()
    private fun seen(text: String, width: Dp, height: Dp) = bounds(text).let {
        assertTrue("$text: $it", it.width >= 47.dp && it.height >= 47.dp && it.left >= 0.dp && it.right <= width && it.top >= 0.dp && it.bottom <= height)
    }
    private fun picture() = compose.onNode(hasTestTag("live-picture")).getBoundsInRoot()
    private fun bar() = compose.onNode(hasTestTag("live-guide-bar"))
    private fun surfaces(): List<android.view.View> = mutableListOf<android.view.View>().also { found ->
        fun walk(view: android.view.View) {
            if (view is androidx.media3.ui.PlayerView) found += view
            (view as? android.view.ViewGroup)?.let { group -> (0 until group.childCount).forEach { walk(group.getChildAt(it)) } }
        }
        walk(compose.activity.window.decorView)
    }

    /** The same controls in the same places as Live TV's own page (EncoreTouchTest). */
    @Test fun aPhoneHasItsControlsUnderThePictureAndTheListUnderThose() {
        open(playing)
        listOf("Pause", "Stop", "Mute", "Full screen", "More", "Expand list").forEach { seen(it, 412.dp, 892.dp) }
        assertTrue("whole beside the bar's button", bounds("New channel").right < bounds("Expand list").left)
        assertEquals("edge to edge", 412.dp, picture().width)
        assertTrue(picture().bottom <= bounds("Pause").top && bounds("Full screen").bottom < bounds("Channels").top && bounds("Channels").bottom < bounds("Expand list").top)
        assertTrue(bounds("Expand list").bottom < bounds("Saturday Matinee").top)
    }

    @Test @Config(qualifiers = TABLET) fun aTabletHasItsControlsBesideThePictureAndTheListAcrossThePage() {
        open(playing)
        listOf("Pause", "Stop", "Mute", "More", "From start", "Full screen", "Expand list").forEach { seen(it, 1280.dp, 800.dp) }
        assertTrue(bounds("Pause").left > picture().right && bounds("Full screen").bottom <= picture().bottom + 1.dp)
        assertTrue(bounds("Saturday Matinee").top > picture().bottom && bounds("Saturday Matinee").width > 900.dp)
        assertTrue("what the programme is about", shows("About t1."))
        val shown = picture()
        rig.tap("Guide")
        assertEquals("both views share one picture", shown, picture())
    }

    @Test @Config(qualifiers = TABLET) fun theBarGivesTheGuideThePageAndGivesItBack() {
        open(playing); rig.tap("Guide")
        val shown = picture(); val surface = surfaces().single()
        rig.tap("Expand guide")
        assertEquals(80.dp, picture().height)
        listOf("Show picture", "Pause", "Stop", "Mute", "Full screen").forEach { seen(it, 1280.dp, 800.dp) }
        assertTrue("one player, in the same view", surfaces().single() === surface)
        rig.pressBack()
        assertEquals("Back gives the picture back first", shown, picture()); assertTrue(shows("Expand guide"))
        fun drag(by: Float) { bar().performTouchInput { down(topCenter + Offset(0f, 12f)); repeat(8) { moveBy(Offset(0f, by)) }; up() }; rig.settle() }
        drag(-15f); assertEquals("a drag does the same", 80.dp, picture().height)
        drag(15f); assertEquals(shown, picture())
        assertTrue(surfaces().single() === surface)
        assertEquals(emptyList<String>(), did)
    }

    /** One choice on the device, whichever of the two pages it was made on. */
    @Test @Config(qualifiers = TABLET) fun howMuchTheGuideHasIsLiveTvsOwnChoice() {
        expandedOnThisDevice(true)
        open(playing)
        compose.waitUntil(tv.plurx.app.ui.UI_WAIT_MS) { org.robolectric.shadows.ShadowLooper.idleMainLooper(); shows("Show picture") }
        rig.tap("Show picture")
        compose.waitUntil(tv.plurx.app.ui.UI_WAIT_MS) { org.robolectric.shadows.ShadowLooper.idleMainLooper(); runBlocking { !settings().liveTvGuideExpanded.first() } }
    }

    private fun everyControl(width: Dp, height: Dp) {
        listOf("Pause", "Stop", "Mute", "Full screen", "More").forEach { seen(it, width, height) }
        if (!shows("Expand list")) { rig.tap("More"); rig.tap("Channel guide") }
        rig.tap(if (shows("Expand list")) "Expand list" else "Expand guide")
        listOf("Pause", "Stop", "Mute", "Full screen", "Show picture").forEach { seen(it, width, height) }
        rig.tap("Full screen")
        listOf("Exit full screen", "Pause", "Stop", "Mute", "Guide", "More").forEach { seen(it, width, height) }
        rig.tap("Guide")
        listOf("Hide guide", "Exit full screen", "Stop").forEach { seen(it, width, height) }
    }
    @Test @Config(qualifiers = "w320dp-h640dp-port-mdpi") fun aNarrowPhoneHasEveryControl() { open(playing); everyControl(320.dp, 640.dp) }
    @Test @Config(qualifiers = PHONE_SIDEWAYS) fun aPhoneOnItsSideHasEveryControl() {
        open(playing.copy(paused = true))
        assertEquals("one line of controls", bounds("Resume").top, compose.onAllNodes(hasContentDescription("More") and hasClickAction()).onLast().getBoundsInRoot().top)
        rig.tap("Resume")
        everyControl(892.dp, 412.dp)
    }
    @Test @Config(qualifiers = TABLET_UPRIGHT) fun anUprightTabletHasEveryControl() { open(playing); everyControl(800.dp, 1280.dp) }
    @Test fun aPhoneWithLargeTextHasEveryControl() { open(playing, largeText = 2f); everyControl(412.dp, 892.dp) }

    @Test @Config(qualifiers = TABLET) fun stopSaysWhatWasStoppedAndWhenAndOffersItAgain() {
        open(playing)
        val list = bar().getBoundsInRoot().top
        rig.tap("Mute")
        rig.tap("Stop")
        assertEquals(null, state.watching)
        assertTrue(shows("Nothing is playing")); assertTrue(shows("You stopped Harbor Nights at"))
        assertFalse("a library channel uses none", shows("tuner"))
        listOf("Expand list", "Show picture", "Full screen", "Mute", "Unmute").forEach { assertFalse(it, shows(it)) }
        assertTrue("the list takes the page", bar().getBoundsInRoot().top < list)
        assertEquals("the next one is heard", 1f, controller.player.volume)
        rig.tap("Watch Harbor Nights again")
        assertEquals(listOf("tune a"), did)
    }

    /** Leaving the app ends the channel too, and nobody pressed Stop. */
    @Test fun aChannelThatEndedByItselfIsNotCalledStoppedByTheViewer() {
        open(idle.copy(stopped = LibraryChannelStopped("a", null)))
        assertFalse(shows("You stopped")); assertTrue(shows("Harbor Nights has stopped."))
        assertTrue(shows("Watch Harbor Nights again"))
    }

    /** A first start has no picture to show, and is named, waited for and stopped like any other. */
    @Test fun aChannelOnItsWayCanBeStoppedAndThatIsNoFailure() {
        open(idle)
        rig.tap("Saturday Matinee")
        assertTrue(shows("Joining Saturday Matinee…"))
        listOf("Pause", "Mute", "Full screen").forEach { compose.onNode((hasText(it) or hasContentDescription(it)) and hasClickAction()).assertIsNotEnabled() }
        rig.tap("Full screen"); assertFalse(shows("Exit full screen"))
        rig.tap("Stop")
        assertFalse(state.busy); assertFalse(shows("Couldn't play"))
        assertTrue(shows("You stopped Saturday Matinee at"))
    }

    /** The picture is still the last one's, and everything that is said and pressed is about the next. */
    @Test @Config(qualifiers = TABLET) fun whileThePageJoinsAnotherChannelItsControlsWaitInPlaceAndKeepFocus() {
        open(playing)
        compose.runOnIdle { InstrumentationRegistry.getInstrumentation().setInTouchMode(false); input.requestInputMode(InputMode.Keyboard) }; rig.settle()
        rig.focus("Pause"); assertEquals("Pause", rig.focused)
        val before = bounds("Pause")
        rig.tap("Saturday Matinee")
        assertTrue(shows("Joining Saturday Matinee…")); assertTrue(shows("ON NOW · SATURDAY MATINEE"))
        assertEquals("Pause", rig.focused); assertEquals(before, bounds("Pause"))
        state = state.copy(paused = true); rig.settle()
        assertFalse("it plays once it is joined", shows("Resume")); state = state.copy(paused = false)
        rig.tap("Pause"); assertFalse(state.paused)
        rig.tap("Mute"); assertFalse(state.muted)
        rig.tap("From start"); assertEquals(listOf("tune b"), did)
        compose.onNode(hasText("Stop") and hasClickAction()).assertIsEnabled()
    }

    @Test fun muteLastsFromOneProgrammeToTheNext() {
        open(playing)
        rig.tap("Mute"); assertEquals(0f, controller.player.volume); assertTrue(shows("Unmute"))
        controller.tune(harbor); rig.settle()
        assertTrue(state.muted); assertEquals(0f, controller.player.volume)
        state = state.copy(busy = false, joining = null); rig.settle()
        rig.tap("Unmute"); assertEquals(1f, controller.player.volume)
    }

    @Test @Config(qualifiers = TABLET) fun aTabletReadsAnotherProgrammeBesideThePictureWhichPlaysOn() {
        open(playing); rig.tap("Guide")
        val shown = picture()
        rig.tap("Salt Road")
        listOf("What's playing", "Watch Short Docs", "Watch from start", "Open Salt Road", "Pause", "Stop", "Mute", "Full screen").forEach { seen(it, 1280.dp, 800.dp) }
        assertEquals(shown, picture()); assertEquals("a", state.watching?.id)
        rig.pressBack(); assertFalse(shows("What's playing")); assertTrue(shows("Expand guide"))
        rig.tap("Salt Road"); rig.tap("What's playing"); assertFalse(shows("Watch Short Docs"))
        rig.tap("Salt Road"); rig.tap("Watch Short Docs")
        assertEquals(listOf("tune d"), did); assertFalse(shows("What's playing"))
    }

    /** It never opens as a sheet over whatever ended it: Play now stands in both, and only a sheet has Close. */
    @Test @Config(qualifiers = TABLET) fun aReadingEndsWithItsPlaceBesideThePicture() {
        fun reads() { rig.tap("Salt Road"); assertTrue(shows("Watch Short Docs")); assertTrue(shows("What's playing")) }
        fun ended(by: String) = listOf("Watch Short Docs", "What's playing").forEach { assertFalse("$it after $by", shows(it)) }
        open(playing); rig.tap("Guide")
        reads(); rig.tap("Expand guide"); ended("Expand guide")
        rig.tap("Show picture"); ended("Show picture")
        reads(); rig.tap("Full screen"); ended("Full screen")
        rig.tap("Exit full screen"); ended("Exit full screen")
        reads(); rig.tap("Stop"); ended("Stop")
        state = playing; rig.settle(); ended("another picture")
        reads()
        state = playing.copy(watching = null, resolved = null, message = "Its file is missing.", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, harbor)); rig.settle()
        assertTrue(shows("Couldn't play")); ended("a failed join")
    }

    /** One chosen where there is no picture to read beside is a sheet, and stays one when a picture comes. */
    @Test @Config(qualifiers = TABLET) fun aSheetStaysASheet() {
        open(idle); rig.tap("Guide"); rig.tap("Salt Road")
        assertTrue(shows("Watch Short Docs")); assertFalse(shows("What's playing"))
        state = playing; rig.settle()
        assertTrue(shows("Watch Short Docs")); assertFalse(shows("What's playing"))
    }

    private fun listed(change: (LibraryChannel) -> LibraryChannel?) { state = state.copy(channels = state.channels.mapNotNull(change)); rig.settle() }

    @Test @Config(qualifiers = TABLET) fun whatIsReadIsOfTheChannelAsItIsNow() {
        open(playing); rig.tap("Guide"); rig.tap("Salt Road")
        listed { if (it.id == "d") it.copy(name = "Shorts") else it }
        assertTrue(shows("Watch Shorts")); assertFalse(shows("Short Docs"))
        listed { if (it.id == "d") it.copy(enabled = false) else it }
        assertFalse("switched off", shows("Watch Shorts")); assertTrue(shows("What's playing"))
        listed { it.takeIf { it.id != "d" } }
        assertFalse("deleted", shows("What's playing")); assertTrue(shows("ON NOW · HARBOR NIGHTS"))
        // The same in a sheet.
        rig.tap("Stop"); rig.tap("Paper Lanterns"); assertTrue(shows("Watch Kids' Corner"))
        listed { if (it.id == "e") it.copy(name = "Early Birds") else it }; assertTrue(shows("Watch Early Birds"))
        listed { it.takeIf { it.id != "e" } }; assertFalse(shows("Watch from start"))
    }

    @Test fun whatWasStoppedIsTheChannelAsItIsNow() {
        open(playing); rig.tap("Stop")
        listed { if (it.id == "a") it.copy(name = "Harbor Lights") else it }
        assertTrue(shows("You stopped Harbor Lights at")); assertTrue(shows("Watch Harbor Lights again")); assertFalse(shows("Harbor Nights"))
        listed { if (it.id == "a") it.copy(enabled = false) else it }
        assertTrue(shows("You stopped Harbor Lights at")); assertFalse("switched off", shows("Watch Harbor Lights again"))
        listed { it.takeIf { it.id != "a" } }
        assertFalse(shows("You stopped")); assertFalse(shows("Harbor Lights")); assertTrue(shows("Pick any channel below to watch."))
    }

    /** Cut with an ellipsis where the page is too narrow for it, and still said whole. */
    @Test fun aNameLongerThanThePageIsShortenedAndSaidWhole() {
        val name = "Harbor Nights Late Evening Double Feature"
        fun shortened(label: String) {
            val laid = mutableListOf<androidx.compose.ui.text.TextLayoutResult>()
            compose.onNode(hasText(label) and !hasClickAction(), useUnmergedTree = true).performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(laid) }
            assertTrue("$label: cut without saying so", laid.single().isLineEllipsized(0))
            compose.onNode(hasContentDescription(label) and hasClickAction()).assertIsEnabled()
            assertTrue(bounds(label).right <= 412.dp)
        }
        open(idle.copy(channels = channels.map { if (it.id == "a") it.copy(name = name) else it }, stopped = LibraryChannelStopped("a", now / 1000)), largeText = 2f)
        shortened("Watch $name again")
        val title = "The Long Tide and Everything That Came After It"
        state = idle.copy(programmes = programmes.map { if (it.item_id == 1L) it.copy(title = title) else it }, message = "Its file is missing.", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, harbor))
        rig.settle()
        shortened("Open $title")
    }

    /** A press with no time after it, so a change of channel it asks for is still waiting. */
    private fun flick(text: String) = compose.onAllNodes((hasText(text) or hasContentDescription(text)) and hasClickAction()).onLast().performSemanticsAction(SemanticsActions.OnClick)

    @Test fun stoppingAChangeStillWaitingNamesTheChannelTheControlsNamed() {
        open(playing); rig.tap("Full screen"); rig.tap("More")
        flick("Next channel"); flick("Stop"); rig.settle()
        assertEquals("its join was never asked for", emptyList<String>(), did)
        assertEquals("b", state.stopped?.channelId); assertTrue(shows("You stopped Saturday Matinee at"))
        assertFalse(shows("Joining"))
    }

    /** Left before its join is asked for, a change is dropped, and the page names what plays on. */
    @Test fun leavingFullScreenDropsAChangeStillWaiting() {
        open(playing); rig.tap("Full screen"); rig.tap("More")
        flick("Next channel"); flick("Exit full screen"); rig.settle()
        assertEquals(emptyList<String>(), did); assertFalse(shows("Joining"))
        rig.tap("Stop"); assertTrue(shows("You stopped Harbor Nights at"))
    }

    /** Both sizes it has here; EncoreLibraryChannelsTest holds the television to its own. */
    @Test fun thePictureCanChangeSizeWhereItIs() {
        fun resizes() = surfaces().single().let { view -> view.javaClass.getDeclaredField("enableComposeSurfaceSyncWorkaround").apply { isAccessible = true }.getBoolean(view) }
        open(playing); assertTrue(resizes())
        rig.tap("Full screen"); assertTrue(resizes())
    }

    private fun pictureFails() {
        compose.runOnIdle { listeners().filter { it.javaClass.name.startsWith("tv.plurx.") }.forEach { it.onPlayerError(androidx.media3.common.PlaybackException("gone", null, androidx.media3.common.PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED)) } }
        rig.settle()
    }

    @Test fun anErrorOfTheOldPictureLeavesTheNewJoinAlone() {
        open(playing); rig.tap("Saturday Matinee"); pictureFails()
        assertTrue(shows("Joining Saturday Matinee…")); assertFalse(shows("Couldn't play")); assertTrue(state.busy)
        state = state.copy(watching = channels[1], busy = false, joining = null); rig.settle()
        assertFalse(shows("Couldn't play")); assertTrue(shows("Pause"))
        // Its own is said.
        pictureFails(); assertTrue(shows("Couldn't play Glasshouse"))
    }

    @Test fun aPhoneMakesAChannelFromMoreWhereItsBarHasNoRoomForIt() {
        fun more(present: Boolean) { rig.tap("More"); assertEquals(present, says("New channel")); if (present) rig.tap("New channel") else rig.pressBack() }
        open(playing); rig.tap("More"); rig.tap("Channel guide")
        more(true); assertEquals(listOf("new"), did)
        rig.tap("Channel list"); rig.tap("More"); rig.tap("Favorites only")
        listed { it.copy(favourite = false) }; assertTrue(shows("No favorite channels yet."))
        more(true); assertEquals(listOf("new", "new"), did)
    }

    /** Guide and More stay together where a line has room for both, and take two where none has. */
    @Test @Config(qualifiers = "w480dp-h900dp-port-mdpi") fun fullScreensLastControlsTakeTwoLinesRatherThanLoseAWord() {
        open(playing.copy(paused = true), largeText = 2f); rig.tap("Full screen")
        assertEquals(bounds("Guide").top, bounds("More").top)
        listOf("Exit full screen", "Resume live", "Stop", "Mute", "Guide", "More").forEach { seen(it, 480.dp, 900.dp) }
    }
    /** Tall: the times over the controls wrap or not with the hour, and take the height the second line needs. */
    @Test @Config(qualifiers = "w480dp-h1400dp-port-mdpi") fun fullScreensLastControlsWrapWhereNoLineHasBoth() {
        open(playing.copy(paused = true), largeText = 5f); rig.tap("Full screen")
        assertTrue(bounds("Guide").bottom <= bounds("More").top)
        listOf("Guide", "More").forEach { seen(it, 480.dp, 1400.dp); assertTrue(bounds(it).width > 200.dp) }
    }

    @Test @Config(qualifiers = TABLET) fun theFullScreenGuideStandsUnderTheWayOutAndStop() {
        open(playing); rig.tap("Guide"); rig.tap("Expand guide"); rig.tap("Full screen"); rig.tap("Guide")
        listOf("Hide guide", "Exit full screen", "Stop").forEach { seen(it, 1280.dp, 800.dp) }
        assertTrue(bounds("Exit full screen").bottom < bounds("Hide guide").top && bounds("Stop").bottom < bounds("Hide guide").top)
        rig.tap("Hide guide"); assertFalse(shows("Hide guide")); assertTrue(shows("Pause"))
        // Back: the guide, then full screen, then the expanded guide.
        rig.tap("Guide"); rig.pressBack()
        assertFalse(shows("Hide guide")); assertTrue(shows("Exit full screen"))
        rig.pressBack(); assertFalse(shows("Exit full screen")); assertTrue(shows("Show picture"))
        rig.pressBack(); assertTrue(shows("Expand guide"))
    }

    @Test @Config(qualifiers = TABLET) fun choosingAChannelInTheFullScreenGuideClosesItAndStays() {
        open(playing); rig.tap("Full screen"); rig.tap("Guide")
        rig.tap("Salt Road"); rig.tap("Watch Short Docs")
        assertFalse(shows("Hide guide")); assertTrue(shows("Exit full screen")); assertTrue(shows("JOINING"))
        assertEquals(listOf("tune d"), did)
        seen("Stop", 1280.dp, 800.dp)
        rig.tap("Stop")
        assertFalse(shows("Exit full screen")); assertTrue(shows("You stopped Short Docs at"))
    }

    @Test fun fullScreensMoreKeepsWhatAChannelCanDo() {
        open(playing); rig.tap("Full screen"); rig.tap("More")
        listOf("Next channel", "From start", "Remove from favorites", "Open The Long Tide", "Edit channel", "Report a problem").forEach { assertTrue(it, shows(it)) }
        rig.tap("Edit channel"); assertEquals(listOf("edit a"), did)
        rig.tap("Full screen"); rig.tap("More"); rig.tap("From start")
        assertEquals(listOf("edit a", "play 1 1 a"), did); assertEquals(null, state.watching)
    }

    /** Offered while the stream has some, in full screen and under the page's More. */
    @Test fun captionsAreOfferedOnlyWhereTheStreamHasThem() {
        open(playing)
        rig.tap("Full screen"); assertFalse(shows("Captions")); rig.tap("Exit full screen")
        val track = TrackGroup(Format.Builder().setSampleMimeType(MimeTypes.TEXT_VTT).setLabel("English").setLanguage("en").build())
        val tracks = Tracks(listOf(Tracks.Group(track, false, intArrayOf(C.FORMAT_HANDLED), booleanArrayOf(false))))
        listeners().forEach { it.onTracksChanged(tracks) }; rig.settle()
        rig.tap("More"); assertTrue(shows("Captions")); rig.pressBack()
        rig.tap("Full screen"); seen("Captions", 412.dp, 892.dp)
        rig.tap("Captions"); assertTrue(shows("Close")); assertFalse(shows("Live TV captions"))
    }

    /** What listens to the player's tracks: the page's own is one of them. */
    private fun listeners(): List<Player.Listener> {
        val held = controller.player.javaClass.getDeclaredField("listeners").apply { isAccessible = true }.get(controller.player)
        val set = held.javaClass.getDeclaredField("listeners").apply { isAccessible = true }.get(held) as Iterable<*>
        return set.map { it!!.javaClass.getDeclaredField("listener").apply { isAccessible = true }.get(it) as Player.Listener }
    }

    @Test fun aPlayingChannelPausesAndFillsTheScreenAndBackReturns() {
        open(playing)
        assertTrue(shows("ON NOW"))
        assertFalse(says("Record"))
        rig.tap("Full screen")
        listOf("Harbor Nights · 4K", "ON NOW", "Pause", "Stop", "Mute", "Guide", "More", "Next").forEach { assertTrue(it, shows(it)) }
        assertEquals("together at the end", bounds("Guide").top, bounds("More").top); assertTrue(bounds("More").right > 390.dp)
        assertFalse(says("Record")); assertFalse("Exit full screen does its job", shows("Channels"))
        rig.pressBack()
        assertTrue(shows("New channel"))
        rig.tap("Full screen")
        state = state.copy(paused = true)
        rig.settle()
        assertTrue(shows("Resume live")); assertTrue(shows("PAUSED"))
        rig.tap("Exit full screen")
        assertTrue(shows("New channel"))
    }

    @Test fun whileAChannelIsJoinedTheControlsAreAboutThatOne() {
        open(playing)
        rig.tap("Full screen")
        rig.tap("More"); rig.tap("Next channel")
        // Choosing one puts the panel away and leaves the controls.
        assertTrue(shows("Saturday Matinee")); assertTrue(shows("JOINING")); assertFalse(shows("Harbor Nights"))
        rig.tap("Pause"); assertFalse(state.paused)
        rig.tap("Mute"); assertFalse(state.muted)
        rig.tap("More"); rig.tap("Add to favorites")
        assertEquals(listOf("tune b", "favorite b true"), did)
        state = state.copy(watching = channels[1], busy = false, joining = null); rig.settle()
        assertTrue(shows("Saturday Matinee")); assertTrue(shows("ON NOW"))
        rig.tap("Pause"); assertTrue(state.paused)
    }

    /** A narrow phone upright: every control whole, Guide and More together, and what follows under what is on rather than in its way. */
    @Test @Config(qualifiers = "w360dp-h740dp-port-mdpi") fun fullScreenFitsAnUprightPhone() {
        open(playing)
        rig.tap("Full screen")
        fun line(control: String) = compose.onAllNodes((hasContentDescription(control) or hasText(control)) and hasClickAction()).onFirst()
            .fetchSemanticsNode().boundsInRoot.center.y
        assertEquals(line("Guide"), line("More"), 1f)
        listOf("Exit full screen", "Pause", "Stop", "Mute", "Guide", "More").forEach { seen(it, 360.dp, 740.dp) }
        fun top(text: String) = compose.onAllNodes(hasText(text), useUnmergedTree = true).onFirst().fetchSemanticsNode().boundsInRoot.top
        assertTrue(top("Night Ferry") > top("Harbor Nights · 4K"))
    }

    /** The rail leaves a frame after full screen opens; a video surface resized in place can keep its old size. */
    @Test @Config(qualifiers = TABLET) fun theFullScreenPictureIsMadeForTheSizeItIsDrawnAt() {
        var rail by mutableStateOf(88.dp)
        val made = mutableListOf<Int>()
        compose.setContent {
            Box(Modifier.padding(start = rail)) {
                PictureOfThisSize {
                    BoxWithConstraints {
                        val width = constraints.maxWidth
                        DisposableEffect(Unit) { made += width; onDispose {} }
                    }
                }
            }
        }
        compose.waitForIdle()
        rail = 0.dp
        compose.waitForIdle()
        assertEquals(listOf(1192, 1280), made)
    }

    private fun saysNothingOfThePlayers() = listOf("server-now", "boundary", "Rejoin", "Following live", "HTTP")
        .forEach { assertFalse(it, shows(it)) }

    private fun movedOn() {
        rig.tap("Pause")
        assertTrue(state.paused); saysNothingOfThePlayers()
        state = state.copy(message = "The programme changed while paused. Resume to rejoin live.", problem = ChannelProblem(ChannelProblem.Kind.MovedOnWhilePaused, harbor))
        rig.settle()
        assertTrue(shows("Harbor Nights has moved on. Resume joins what is on now."))
        saysNothingOfThePlayers()
    }

    @Test fun aPhoneSaysUnderThePictureThatAPausedChannelMovedOn() {
        open(playing)
        movedOn()
    }

    @Test @Config(qualifiers = TABLET) fun aTabletSaysUnderThePictureThatAPausedChannelMovedOn() {
        open(playing)
        movedOn()
    }

    /** A server without live television has only this view, and a switch with one choice does nothing. */
    @Test fun aServerWithOnlyChannelsHasNoViewsToSwitchBetween() {
        views = listOf(LiveTvView.Channels)
        open(idle)
        assertFalse(says("Channels"))
        assertTrue(shows("New channel"))
        state = LibraryChannelPlayerState(message = "No Library channels yet. An administrator can make the first one.")
        rig.settle()
        assertFalse(says("Channels"))
        assertTrue(shows("Make a channel"))
    }

    /** Full screen says it in the page's words, and brings back controls that were put away. */
    @Test fun fullScreenSaysThatAPausedChannelMovedOn() {
        open(playing)
        rig.tap("Full screen")
        rig.tap("Pause")
        assertTrue(shows("Night Ferry")); assertFalse(shows("moved on"))
        compose.onRoot().performTouchInput { click(center) }; rig.settle()
        assertFalse(shows("Resume live"))
        state = state.copy(problem = ChannelProblem(ChannelProblem.Kind.MovedOnWhilePaused, harbor))
        rig.settle()
        assertTrue(shows("Harbor Nights has moved on. Resume joins what is on now."))
        assertTrue(shows("Resume live"))
        // What followed has started by now, so it is not still to come.
        assertFalse(shows("Night Ferry"))
        state = state.copy(paused = false, problem = null)
        rig.settle()
        assertFalse(shows("moved on"))
    }

    @Test fun deletingAChannelAsksFirst() {
        val asked = mutableListOf<String>()
        val vm = rig.viewModel { name, _ -> asked += name; if (name == "deleteLibraryChannel") Unit else error(name) }
        AppViewModel::class.java.getDeclaredField("origin").apply { isAccessible = true }.set(vm, "http://127.0.0.1:9")
        rig.host(touch = true) { LibraryChannelsScreen(vm, onWatchFromStart = { _, _, _ -> }, onBack = {}) }
        state = idle; rig.settle()
        fun toDelete() { rig.tap("More for Harbor Nights"); rig.tap("Edit channel"); repeat(2) { rig.tap("Next") }; rig.tap("Delete channel") }
        toDelete()
        assertTrue(shows("Delete Harbor Nights?")); assertTrue(shows("This cannot be undone."))
        assertFalse("deleteLibraryChannel" in asked)
        rig.tap("Keep")
        assertFalse(shows("Delete Harbor Nights?")); assertFalse("deleteLibraryChannel" in asked)
        // The dialog's own button is the one in front.
        rig.tap("Delete channel"); rig.tap("Delete channel")
        assertEquals(1, asked.count { it == "deleteLibraryChannel" })
    }

    @Test fun aJoinIsSaidAndAFailedOneNamesNothingOfThePlayers() {
        open(idle.copy(busy = true, joining = harbor, message = "8 scheduled channels · guide times come from the server"))
        assertTrue(shows("Joining Harbor Nights…")); assertFalse(shows("scheduled"))
        state = idle.copy(message = "vod engine unattested (vod_engine_unattested, HTTP 503)", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, harbor))
        rig.settle()
        assertTrue(shows("Couldn't play The Long Tide")); assertTrue(shows("Try again"))
        assertFalse(shows("vod")); saysNothingOfThePlayers()
        rig.tap("Try again"); assertEquals(listOf("tune a"), did)
    }

    @Test fun tryAgainIsTheMainActionWhereAProgrammeCannotPlay() {
        open(idle.copy(message = "Its file is missing.", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, harbor)))
        rig.settle()
        val root = compose.activity.window.decorView
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888).also { root.draw(Canvas(it)) }
        val at = compose.onAllNodes(hasText("Try again") and hasClickAction()).onFirst().fetchSemanticsNode().boundsInRoot
        val filled = (at.left.toInt() until at.right.toInt()).sumOf { x -> (at.top.toInt() until at.bottom.toInt()).count { y -> image.getPixel(x, y) == mainFill } }
        assertTrue("Try again is not the main action", filled > at.width * at.height / 3)
    }

    @Test fun aListThatCannotBeReadSaysWhatToDo() {
        open(LibraryChannelPlayerState(message = "Guide request failed (500)"))
        assertTrue(shows("Can't load channels")); assertTrue(shows("Check that your server is on, then try again."))
        assertFalse(shows("Guide request")); saysNothingOfThePlayers()
    }

    @Test fun aLaterProgrammeFromTheScheduleOpensItsChoices() {
        open(idle)
        rig.tap("More")
        rig.tap("Channel guide")
        assertTrue(shows("Grid")); assertTrue("the way back", shows("Channel list"))
        rig.tap("Night Ferry")
        listOf("Play now", "Watch Harbor Nights", "Open Night Ferry").forEach { assertTrue(it, shows(it)) }
        rig.tap("Play now")
        assertEquals(listOf("play 8 8 a"), did)
    }

    @Test fun leavingTheAppStopsTheChannel() {
        open(playing)
        compose.activityRule.scenario.moveToState(androidx.lifecycle.Lifecycle.State.CREATED)
        assertEquals(null, state.watching)
    }

    @Test fun noChannelsYetOffersToMakeOne() {
        open(LibraryChannelPlayerState(message = "No Library channels yet. An administrator can make the first one."))
        assertTrue(shows("No channels yet"))
        rig.tap("Make a channel")
        assertEquals(listOf("new"), did)
    }

    // ---- captures: set PLURX_CHANNELS_CAPTURE_DIR to keep a picture of the whole app ----

    private var picturesServed: HttpServer? = null

    /** A sun over water, in a colour of its title's own. */
    private fun picture(name: String): ByteArray {
        val (width, height) = if (name.startsWith("b")) 780 to 439 else 300 to 450
        val hue = (name.drop(1).toInt() * 47 + 130) % 360f
        val image = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        Canvas(image).run {
            paint.shader = LinearGradient(0f, 0f, 0f, height * 1f, Color.HSVToColor(floatArrayOf(hue, 0.55f, 0.30f)), Color.HSVToColor(floatArrayOf(hue, 0.5f, 0.42f)), Shader.TileMode.CLAMP)
            drawPaint(paint); paint.shader = null
            paint.color = Color.rgb(243, 184, 128); drawCircle(width * 0.56f, height * 0.42f, height * 0.17f, paint)
            paint.color = Color.HSVToColor(floatArrayOf(hue, 0.6f, 0.18f)); drawRect(0f, height * 0.45f, width * 1f, height * 1f, paint)
        }
        return ByteArrayOutputStream().also { image.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    private fun capture(name: String, from: LibraryChannelPlayerState, fromLiveTv: Boolean = true, largeText: Float = 1f, then: ((String) -> Unit) -> Unit) {
        val dir = System.getenv("PLURX_CHANNELS_CAPTURE_DIR") ?: return
        val http = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
            createContext("/art/") { exchange ->
                val bytes = picture(exchange.requestURI.path.substringAfterLast('/'))
                exchange.responseHeaders.add("Content-Type", "image/png")
                exchange.sendResponseHeaders(200, bytes.size.toLong()); exchange.responseBody.use { it.write(bytes) }
            }
            start()
        }
        picturesServed = http
        val origin = "http://127.0.0.1:${http.address.port}"
        val vm = rig.viewModel { method, arguments ->
            when (method) {
                "item" -> detail(arguments[0] as Long)
                else -> kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
            }
        }
        AppViewModel::class.java.getDeclaredField("origin").apply { isAccessible = true }.set(vm, origin)
        Session.origin = origin; Session.token = "viewer"
        // The page loads the player for this origin; it already is.
        field("api").set(controller, server())
        field("profileOrigin").set(controller, origin)
        state = from
        compose.setContent {
            rig.nav = rememberNavController()
            PlurxTheme(ThemeId.Marquee, Appearance.Dark) {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, largeText)) {
                    Surface(color = MaterialTheme.colorScheme.background) { MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = rig.nav) }
                }
            }
        }
        rig.settle()
        rig.home(vm, HomeState(loading = false, hubsLanded = true))
        // A phone opens it from Live TV's switcher; a tablet from its rail.
        if (fromLiveTv) {
            compose.runOnIdle { rig.nav.navigate("live-tv") }
            rig.settle()
        }
        compose.runOnIdle { rig.nav.navigate("library-channels") }
        rig.settle()
        state = from
        rig.settle()
        // Titles are asked about three at a time and their pictures fade in.
        fun landed() = repeat(12) { Thread.sleep(100); org.robolectric.shadows.ShadowLooper.idleMainLooper(500, java.util.concurrent.TimeUnit.MILLISECONDS); compose.waitForIdle() }
        val root = compose.activity.window.decorView
        fun drawn() = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888).also { root.draw(Canvas(it)) }
        then { shown ->
            // A picture's fade starts when it is first drawn.
            landed(); drawn(); landed()
            val image = drawn()
            File(dir, "$name-$shown.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
    }

    private val cannotPlay = playing.copy(watching = null, resolved = null, channels = channels.map { if (it.id == "b") it.copy(active_generation_id = null) else if (it.id == "d") it.copy(enabled = false) else it }, programmes = programmes.filter { it.channel_id != "b" })

    /** Every state of the page and of full screen, on the screen the test names. */
    private fun captureStates(name: String, fromLiveTv: Boolean) = capture(name, playing, fromLiveTv) { keep ->
        keep("playing")
        rig.tap("Full screen"); keep("full")
        rig.tap("Guide"); keep("full-guide"); rig.tap("Hide guide"); rig.tap("Exit full screen")
        // The app's own bar has a More too, after the page's.
        fun guide() {
            compose.onAllNodes((hasText("More") or hasContentDescription("More")) and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick); rig.settle()
            rig.tap("Channel guide")
        }
        if (!shows("Expand")) guide()
        rig.tap(if (shows("Expand list")) "Expand list" else "Expand guide"); keep("expanded"); rig.tap("Show picture")
        if (!fromLiveTv) rig.tap("Guide") else if (!shows("Expand guide")) guide()
        keep("guide")
        if (!fromLiveTv) { rig.tap("Night Ferry"); keep("reading"); rig.pressBack() }
        rig.tap("Pause"); state = state.copy(problem = ChannelProblem(ChannelProblem.Kind.MovedOnWhilePaused, harbor)); rig.settle(); keep("moved-on")
        rig.pressBack()
        rig.tap("Saturday Matinee"); keep("joining")
        rig.tap("Stop"); keep("stopped")
        rig.tap("Northfield Day"); state = state.copy(busy = false, joining = null, message = "Its file is missing (file_missing, HTTP 409)", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, channels[2]))
        rig.settle(); keep("cannot-play")
    }
    @Test fun capturePhone() = captureStates("and-channels", fromLiveTv = true)
    @Test @Config(qualifiers = PHONE_SIDEWAYS) fun capturePhoneSideways() = captureStates("and-channels-sideways", fromLiveTv = true)
    @Test @Config(qualifiers = TABLET) fun captureTablet() = captureStates("and-tab-channels", fromLiveTv = false)
    @Test @Config(qualifiers = TABLET_UPRIGHT) fun captureTabletUpright() = captureStates("and-tab-channels-upright", fromLiveTv = false)
    /** Stopped and unable to play, with a channel's and a title's long names. */
    private fun captureLong(name: String, fromLiveTv: Boolean, largeText: Float = 1f) {
        val from = playing.copy(
            channels = channels.map { if (it.id == "a") it.copy(name = "Harbor Nights Late Evening Double Feature") else it },
            programmes = programmes.map { if (it.item_id == 1L) it.copy(title = "The Long Tide and Everything That Came After It") else it },
        )
        capture(name, from, fromLiveTv, largeText) { keep ->
            rig.tap("Stop"); keep("stopped")
            state = state.copy(message = "Its file is missing (file_missing, HTTP 409)", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, from.channels[0]))
            rig.settle(); keep("cannot-play")
        }
    }
    @Test fun captureLongNames() = captureLong("and-channels-long", fromLiveTv = true)
    @Test fun captureLongNamesInLargeText() = captureLong("and-channels-long-large", fromLiveTv = true, largeText = 2f)
    @Test @Config(qualifiers = TABLET) fun captureLongNamesOnATablet() = captureLong("and-tab-channels-long", fromLiveTv = false)
    @Test @Config(qualifiers = TABLET) fun captureLongNamesInLargeTextOnATablet() = captureLong("and-tab-channels-long-large", fromLiveTv = false, largeText = 2f)
    @Test fun captureIdle() = capture("and-channels", cannotPlay) { it("idle") }
    @Test fun captureEmpty() = capture("and-channels", LibraryChannelPlayerState(message = "No Library channels yet.")) { it("none") }
}

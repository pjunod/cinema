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
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performSemanticsAction
import androidx.navigation.compose.rememberNavController
import androidx.test.core.app.ApplicationProvider
import com.sun.net.httpserver.HttpServer
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetSocketAddress
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.MainNav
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
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.AppViewModel
import tv.plurx.app.data.Appearance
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

    private fun open(from: LibraryChannelPlayerState) {
        field("api").set(controller, server())
        state = from
        rig.host(touch = true) {
            mainFill = Palette.accentFill.toArgb()
            val current by controller.state.collectAsState()
            CompositionLocalProvider(LocalLiveTvSwitcher provides LiveTvSwitcher(views) { did += "view $it" }) {
                EncoreLibraryChannelsTouch(
                    controller, current, { item, file, channel -> did += "play $item $file $channel" },
                    detail = ::detail, guide = { _, start, end -> programmes.filter { it.ends_at_ms > start && it.starts_at_ms < end } },
                    onNew = { did += "new" }, onEdit = { did += "edit ${it.id}" }, onOpenTitle = { did += "open $it" },
                )
            }
        }
    }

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
        rig.tap("More")
        rig.tap("Edit channel")
        assertEquals(listOf("new", "edit a"), did)
        hold("Saturday Matinee")
        assertTrue(shows("Add to favorites"))
        assertFalse(shows("Edit channel"))
    }

    @Test fun aTapOnARowWatchesItAndTheIdlePageWatchesFromStart() {
        open(idle)
        rig.tap("From start")
        rig.tap("Saturday Matinee")
        assertEquals(listOf("play 1 1 a", "tune b"), did)
    }

    @Test fun aPlayingChannelPausesAndFillsTheScreenAndBackReturns() {
        open(playing)
        assertTrue(shows("ON NOW"))
        assertFalse(says("Record"))
        rig.tap("Full screen")
        listOf("Harbor Nights · On now", "Pause", "From start", "Channels", "Back", "Next").forEach { assertTrue(it, shows(it)) }
        assertFalse(says("Record"))
        // The system's Back hides the controls first, then leaves.
        rig.pressBack()
        assertFalse(shows("Channels"))
        rig.pressBack()
        assertTrue(shows("New channel"))
        rig.tap("Full screen")
        state = state.copy(paused = true)
        rig.settle()
        assertTrue(shows("Resume live"))
        rig.tap("Back")
        assertTrue(shows("New channel"))
    }

    @Test fun whileAChannelIsJoinedTheControlsAreAboutThatOne() {
        open(playing)
        rig.tap("Full screen")
        rig.tap("More"); rig.tap("Next channel")
        // Choosing one puts the panel away and leaves the controls.
        assertTrue(shows("Saturday Matinee · Joining")); assertFalse(says("From start"))
        rig.tap("Pause"); assertFalse(state.paused)
        rig.tap("More"); rig.tap("Add to favorites")
        assertEquals(listOf("tune b", "favorite b true"), did)
        state = state.copy(watching = channels[1], busy = false); rig.settle()
        assertTrue(shows("Saturday Matinee · On now")); assertTrue(says("From start"))
    }

    /** A narrow phone upright: every control on one line, and what follows under what is on rather than in its way. */
    @Test @Config(qualifiers = "w360dp-h740dp-port-mdpi") fun fullScreenFitsAnUprightPhone() {
        open(playing)
        rig.tap("Full screen")
        fun line(control: String) = compose.onAllNodes((hasContentDescription(control) or hasText(control)) and hasClickAction()).onFirst()
            .fetchSemanticsNode().boundsInRoot.center.y
        listOf("From start", "Channels", "More").forEach { assertEquals(it, line("Pause"), line(it), 1f) }
        fun top(text: String) = compose.onAllNodes(hasText(text), useUnmergedTree = true).onFirst().fetchSemanticsNode().boundsInRoot.top
        assertTrue(top("Night Ferry") > top("Harbor Nights · On now"))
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
        rig.pressBack()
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
        fun toDelete() { rig.tap("More"); rig.tap("Edit channel"); repeat(2) { rig.tap("Next") }; rig.tap("Delete channel") }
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
        open(idle.copy(busy = true, message = "8 scheduled channels · guide times come from the server"))
        assertTrue(shows("Joining…")); assertFalse(shows("scheduled"))
        state = idle.copy(message = "vod engine unattested (vod_engine_unattested, HTTP 503)", problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, harbor))
        rig.settle()
        assertTrue(shows("Couldn't play The Long Tide")); assertTrue(shows("Try again"))
        assertFalse(shows("vod")); saysNothingOfThePlayers()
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
        rig.tap("Guide")
        assertTrue(shows("Grid"))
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

    private fun capture(name: String, from: LibraryChannelPlayerState, fromLiveTv: Boolean = true, then: () -> Unit = {}) {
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
                Surface(color = MaterialTheme.colorScheme.background) { MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = rig.nav) }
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
        landed()
        then()
        landed()
        val root = compose.activity.window.decorView
        fun drawn() = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888).also { root.draw(Canvas(it)) }
        // A picture's fade starts when it is first drawn.
        drawn(); landed()
        val image = drawn()
        File(dir, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    @Test fun capturePhone() = capture("and-channels", idle)
    @Test fun capturePhonePlaying() = capture("and-channels-phone-playing", playing)
    @Test @Config(qualifiers = TABLET) fun captureTablet() = capture("and-tab-channels", playing, fromLiveTv = false)
    @Test @Config(qualifiers = TABLET) fun captureTabletGuide() = capture("and-tab-channels-guide", playing, fromLiveTv = false) { rig.tap("Guide") }
    @Test @Config(qualifiers = PHONE_SIDEWAYS) fun captureFullScreen() = capture("and-channel-playing", playing) { rig.tap("Full screen") }
    @Test fun captureEmpty() = capture("and-states-channels-none", LibraryChannelPlayerState(message = "No Library channels yet."))
    @Test fun captureCannotPlay() = capture("and-states-channels-cannot-play", playing.copy(watching = null, resolved = null, channels = channels.map { if (it.id == "b") it.copy(active_generation_id = null) else if (it.id == "d") it.copy(enabled = false) else it }, programmes = programmes.filter { it.channel_id != "b" })) {
        rig.tap("Watch")
        state = state.copy(busy = false, message = "Its file is missing (file_missing, HTTP 409)")
    }
    @Test fun capturePhoneGuide() = capture("and-channels-phone-guide", idle) {
        // The page's More, not the bar's.
        compose.onAllNodes(hasText("More") and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        rig.settle()
        rig.tap("Guide")
    }
}

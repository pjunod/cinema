package tv.plurx.app.librarychannels

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.pressKey
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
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
import tv.plurx.app.data.libraryChannelGuide
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.LiveTvSwitcher
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher

/** Encore's Channels on a television (ENCORE-TV-FOCUS-MAPS.md §1). */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreLibraryChannelsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig = EncoreTvRig(compose)
    private val asked = mutableListOf<Long>()
    private val opened = mutableListOf<Long>()
    private var episodes = emptySet<Long>()
    private val now = System.currentTimeMillis()

    private fun channel(id: String, name: String, enabled: Boolean = true, generation: String? = "g", favourite: Boolean = false) =
        LibraryChannel(id, 1, name, enabled = enabled, revision = 1, recipe = LibraryChannelRecipe(), active_generation_id = generation, favourite = favourite)

    private fun programme(channel: String, item: Long, title: String, start: Long, length: Long = 7_200_000) =
        LibraryChannelProgramme("library", channel, "g", 0, 0, start, start + length, item, item, title)

    private val harbor = channel("a", "Harbor Nights", favourite = true)
    private val channels = listOf(
        harbor, channel("b", "Saturday Matinee", generation = null), channel("c", "Northfield Day"),
        channel("d", "Short Docs", enabled = false), channel("e", "Late Noir"),
    )
    private val programmes = listOf(
        programme("a", 1, "The Long Tide", now - 3_000_000), programme("a", 9, "Night Ferry", now + 4_200_000),
        programme("c", 3, "Pilot", now - 3_000_000), programme("e", 5, "Glasshouse", now - 3_000_000),
    )

    private val playing = LibraryChannelPlayerState(
        channels, programmes, harbor,
        LibraryChannelResolved("library", "a", 1, "g", LibraryChannelOccurrence(0, 0), now, now - 3_000_000, now + 4_200_000, 1, 1, 0, LibraryChannelCapabilities(true, true, false, false)),
        title = "The Long Tide", message = "Following live · seeking and watch history are off",
    )

    private val controller by lazy { LibraryChannelPlayer.get(ApplicationProvider.getApplicationContext<Application>()) }
    private val tuned = mutableListOf<String>()
    private val played = mutableListOf<Triple<Long, Long, String>>()
    private val guideAsked = mutableListOf<Triple<List<String>, Long, Long>>()

    private fun field(name: String) = LibraryChannelPlayer::class.java.getDeclaredField(name).apply { isAccessible = true }

    @Suppress("UNCHECKED_CAST")
    private var state: LibraryChannelPlayerState
        get() = controller.state.value
        set(value) { (field("mutableState").get(controller) as MutableStateFlow<LibraryChannelPlayerState>).value = value }

    private var views: List<LiveTvView> = LiveTvView.entries

    /** Without a [server] a start goes nowhere, which is a start that failed; with one it is under way until the test ends it. */
    private fun open(from: LibraryChannelPlayerState, server: Boolean = false) {
        field("api").set(controller, if (!server) null else java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, method, arguments ->
            if (method.name == "resolveLibraryChannel") tuned += arguments[0] as String
            kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
        })
        state = from
        rig.host {
            val current by controller.state.collectAsState()
            CompositionLocalProvider(LocalLiveTvSwitcher provides LiveTvSwitcher(views) {}) {
                EncoreLibraryChannels(
                    controller, current, { item, file, channel -> played += Triple(item, file, channel) },
                    detail = { id ->
                        asked += id
                        ItemDetail(
                            if (id in episodes) Item(id = id, library_id = 7, kind = "episode", title = "Frost Line", show_title = "Northfield", season_number = 1, episode_number = 7)
                            else Item(id = id, library_id = 7, kind = "movie", title = "t$id", overview = "About t$id."),
                            files = listOf(MediaFileDto(id = id, filename = "f", width = 3840, height = 2160)),
                        )
                    },
                    guide = { ids, start, end ->
                        guideAsked += Triple(ids, start, end)
                        programmes.filter { it.ends_at_ms > start && it.starts_at_ms < end }
                    },
                    libraryName = { if (it == 7L) "Movies" else null },
                    onOpenTitle = { opened += it },
                )
            }
        }
    }

    @org.junit.After fun leaveNothingPlaying() { field("api").set(controller, null); controller.stop(clearProfile = true); picturesServed?.stop(0) }

    // ---- captures: set PLURX_CHANNELS_CAPTURE_DIR to keep a picture of the whole app ----

    private var picturesServed: com.sun.net.httpserver.HttpServer? = null

    /** A sun over water, in a colour of its title's own. */
    private fun picture(name: String): ByteArray {
        val (width, height) = if (name.startsWith("b")) 780 to 439 else 300 to 450
        val hue = (name.drop(1).toInt() * 47 + 130) % 360f
        val image = android.graphics.Bitmap.createBitmap(width, height, android.graphics.Bitmap.Config.ARGB_8888)
        val paint = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
        android.graphics.Canvas(image).run {
            paint.color = android.graphics.Color.HSVToColor(floatArrayOf(hue, 0.55f, 0.34f)); drawPaint(paint)
            paint.color = android.graphics.Color.rgb(243, 184, 128); drawCircle(width * 0.66f, height * 0.42f, height * 0.17f, paint)
            paint.color = android.graphics.Color.HSVToColor(floatArrayOf(hue, 0.6f, 0.18f)); drawRect(0f, height * 0.42f, width * 1f, height * 1f, paint)
        }
        return java.io.ByteArrayOutputStream().also { image.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    /** Seven channels as gtv-channels-states draws them. */
    private fun drawn(gettingReady: Boolean): LibraryChannelPlayerState {
        val names = listOf("Harbor Nights", "Saturday Matinee", "Northfield Day", "Short Docs", "Kids' Corner", "Late Noir", "Space Docs")
        val titles = listOf("The Long Tide", "Glasshouse", "Northfield", "Salt Road", "Paper Lanterns", "Night Ferry", "The Quiet Orbit")
        val all = names.mapIndexed { i, name ->
            channel("s$i", name, enabled = !(gettingReady && i == 3), generation = if (gettingReady && i == 1) null else "g", favourite = i == 0 || i == 2)
        }
        val on = all.indices.filter { !(gettingReady && (it == 1 || it == 3)) }.map { programme("s$it", it + 1L, titles[it], now - 3_180_000, 3_180_000 + 4_320_000L - it * 540_000L) } +
            programme("s0", 9, "Night Ferry", now + 4_320_000)
        return LibraryChannelPlayerState(all, on, message = scheduledChannels(all.size))
    }

    private fun capture(name: String, from: LibraryChannelPlayerState, then: () -> Unit = {}) {
        val dir = System.getenv("PLURX_CHANNELS_CAPTURE_DIR") ?: return
        val http = com.sun.net.httpserver.HttpServer.create(java.net.InetSocketAddress("127.0.0.1", 0), 0).apply {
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
            if (method != "item") kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED else (arguments[0] as Long).let { id ->
                ItemDetail(
                    if (id == 3L) Item(id = id, library_id = 7, kind = "episode", title = "Frost Line", show_title = "Northfield", season_number = 1, episode_number = 7, poster = "/art/p$id")
                    else Item(id = id, library_id = 7, kind = "movie", title = "t$id", poster = "/art/p$id", backdrop = "/art/b$id"),
                    files = listOf(MediaFileDto(id = id, filename = "f", width = 3840, height = 2160)),
                )
            }
        }
        tv.plurx.app.ui.AppViewModel::class.java.getDeclaredField("origin").apply { isAccessible = true }.set(vm, origin)
        tv.plurx.app.data.Session.origin = origin; tv.plurx.app.data.Session.token = "viewer"
        // The page loads the player for this origin; it already is.
        field("api").set(controller, java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, _, _ -> kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED })
        field("profileOrigin").set(controller, origin)
        state = from
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().setInTouchMode(false)
        compose.setContent {
            val input = androidx.compose.ui.platform.LocalInputModeManager.current
            androidx.compose.runtime.SideEffect { input.requestInputMode(androidx.compose.ui.input.InputMode.Keyboard) }
            rig.nav = androidx.navigation.compose.rememberNavController()
            tv.plurx.app.ui.theme.PlurxTheme(tv.plurx.app.data.ThemeId.Marquee, tv.plurx.app.data.Appearance.Dark) {
                androidx.compose.material3.Surface(color = androidx.compose.material3.MaterialTheme.colorScheme.background) {
                    tv.plurx.app.MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = rig.nav)
                }
            }
        }
        rig.settle()
        val libraries = listOf("Movies" to "movies", "More movies" to "movies", "Shows" to "shows").mapIndexed { i, (title, kind) -> tv.plurx.app.data.Library(id = 7L + i, name = title, kind = kind) }
        rig.home(vm, tv.plurx.app.ui.HomeState(loading = false, hubsLanded = true, libraries = libraries))
        compose.runOnIdle { rig.nav.navigate("live-tv") }
        rig.settle()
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
        // Nothing decodes here: a picture stands in for the channel's.
        fun film(view: android.view.View) {
            if (view is androidx.media3.ui.PlayerView) {
                val still = picture("b1").let { android.graphics.BitmapFactory.decodeByteArray(it, 0, it.size) }
                view.overlayFrameLayout?.background = android.graphics.drawable.BitmapDrawable(view.resources, android.graphics.Bitmap.createScaledBitmap(still, view.width, view.height, true))
            }
            if (view is android.view.ViewGroup) (0 until view.childCount).forEach { film(view.getChildAt(it)) }
        }
        fun drawnNow() = android.graphics.Bitmap.createBitmap(root.width, root.height, android.graphics.Bitmap.Config.ARGB_8888).also { root.draw(android.graphics.Canvas(it)) }
        film(root)
        // A picture's fade starts when it is first drawn.
        drawnNow(); landed()
        val image = drawnNow()
        java.io.File(dir, "$name.png").outputStream().use { image.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it) }
    }

    @Test fun captureLoading() = capture("gtv-channels-state-loading", LibraryChannelPlayerState())
    @Test fun captureNone() = capture("gtv-channels-state-none", LibraryChannelPlayerState(message = "No Library channels yet. An administrator can make the first one."))
    @Test fun captureGettingReady() = drawn(gettingReady = true).let { from ->
        val watched = from.copy(
            watching = from.channels[0],
            resolved = playing.resolved!!.copy(channel_id = "s0", starts_at_ms = now - 3_180_000, ends_at_ms = now + 4_320_000),
            title = "The Long Tide", message = "Following live · seeking and watch history are off",
        )
        capture("gtv-channels-state-getting-ready", watched) { rig.press(Key.DirectionDown) }
    }
    @Test fun captureCannotPlay() = drawn(gettingReady = false).let { from ->
        capture("gtv-channels-state-cannot-play", from) {
            rig.press(Key.DirectionCenter)
            state = state.copy(busy = false, message = "its file is missing (file_missing, HTTP 409)")
            rig.settle()
        }
    }

    private fun assertFocus(text: String) = assertTrue("focus is on '${rig.focused}', not '$text'", text in rig.focused)

    private fun nothingSays(text: String, exact: Boolean = true) =
        compose.onAllNodes(hasText(text, substring = !exact)).fetchSemanticsNodes().isEmpty()

    @Test fun aRowSaysOffGettingReadyOrNothingScheduled() {
        val on = programme("a", 1, "The Long Tide", now - 1)
        assertEquals("Switched off", channelRowLine(channel("x", "x", enabled = false), on, null, null))
        assertEquals("Getting ready", channelRowLine(channel("x", "x", generation = null), null, null, null))
        assertEquals("Nothing scheduled", channelRowLine(channel("x", "x", generation = null).copy(build_state = "failed"), null, null, null))
        assertEquals("Nothing scheduled", channelRowLine(channel("x", "x"), null, null, null))
        assertEquals("The Long Tide", channelRowLine(channel("x", "x"), on, null, null))
        val episode = ItemDetail(Item(id = 1, kind = "episode", title = "Pilot", show_title = "Northfield", season_number = 1, episode_number = 7))
        assertEquals("Northfield · S1 · E7", channelRowLine(channel("x", "x"), on, null, episode))
    }

    @Test fun aRefusalIsSaidWithoutItsCodes() {
        assertEquals("Its file is missing.", channelFailureReason("its file is missing (file_missing, HTTP 409)"))
        assertNull(channelFailureReason("The scheduled programme could not start (HTTP 500)."))
        assertNull(channelFailureReason("HTTP 404 "))
        assertNull(channelFailureReason("Unable to resolve host"))
        // The server's own words name its files and its schedule, so only the code is read.
        assertEquals("Its file is missing or has changed.", channelFailureReason("the pinned file for this occurrence is missing or changed (scheduled_media_unavailable, HTTP 422)"))
        assertEquals("Its file is missing or has changed.", channelFailureReason("the source could not be held for encoded preparation: opening /films/Green Hour (1972).mp4: No such file or directory (os error 2) (vod_source_rescan_required, HTTP 409)"))
        assertNull(channelFailureReason("vod engine unattested (vod_engine_unattested, HTTP 503)"))
    }

    /** Nothing the player says to itself is on the page. */
    private fun saysNothingOfThePlayers() = listOf("server-now", "boundary", "Rejoin", "Following live", "Paused.", "HTTP")
        .forEach { assertTrue(it, nothingSays(it, exact = false)) }

    @Test fun aPausedChannelSaysNothingUntilItsScheduleMovesOn() {
        open(playing)
        compose.runOnIdle { controller.togglePause() }; rig.settle()
        assertTrue(state.paused); assertTrue(rig.shows("5 channels")); saysNothingOfThePlayers()
        state = state.copy(message = "The programme changed while paused. Resume to rejoin live.", problem = ChannelProblem(ChannelProblem.Kind.MovedOnWhilePaused, harbor)); rig.settle()
        assertTrue(rig.shows("Harbor Nights has moved on. Resume joins what is on now."))
        assertTrue(rig.shows("5 channels")); saysNothingOfThePlayers()
    }

    /** A server without live television: no switch with one choice, and focus still has somewhere to be. */
    @Test fun aServerWithOnlyChannelsGoesUpToThePagesActions() {
        views = listOf(LiveTvView.Channels)
        open(playing)
        assertFocus("Harbor Nights"); assertTrue(nothingSays("Channels"))
        rig.press(Key.DirectionUp); assertFocus("View")
        rig.press(Key.DirectionRight); assertFocus("Favorites")
        rig.press(Key.DirectionRight); assertFocus("More")
    }

    @Test fun aServerWithOnlyChannelsAndNoneYetStillTakesFocus() {
        views = listOf(LiveTvView.Channels)
        open(LibraryChannelPlayerState(message = "No Library channels yet. An administrator can make the first one."))
        assertTrue(rig.shows("No channels yet")); assertFocus("More")
        rig.press(Key.DirectionCenter); assertFocus("Refresh channels")
    }

    @Test fun fullScreenSaysThatAPausedChannelMovedOn() {
        open(playing)
        rig.press(Key.DirectionCenter); assertFocus("Pause")
        rig.press(Key.DirectionCenter); assertTrue(state.paused)
        rig.pressBack(); assertTrue(nothingSays("Resume live"))
        state = state.copy(problem = ChannelProblem(ChannelProblem.Kind.MovedOnWhilePaused, harbor)); rig.settle()
        assertTrue(rig.shows("Harbor Nights has moved on. Resume joins what is on now."))
        assertFocus("Resume live"); assertTrue(nothingSays("Night Ferry"))
    }

    @Test fun aProgrammeThatEndsEarlySaysWhatIsNext() {
        open(playing.copy(message = "This programme ended early. Waiting for its scheduled boundary.", problem = ChannelProblem(ChannelProblem.Kind.EndedEarly, harbor)))
        assertTrue(rig.shows("Next: Night Ferry at "))
        assertTrue(rig.shows("5 channels")); saysNothingOfThePlayers()
    }

    @Test fun aJoinUnderWayIsTheOnlyThingSaidBesideTheViews() {
        open(playing.copy(busy = true, message = "Joining Northfield Day…"))
        assertTrue(rig.shows("Joining Northfield Day…"))
        state = playing.copy(message = "Paused. Resume rejoins server-now if the programme changes.", paused = true); rig.settle()
        assertTrue(rig.shows("5 channels")); saysNothingOfThePlayers()
    }

    /** The end of a programme joins the next one without the page asking. */
    @Test fun aJoinThePlayerMadeThatFailsSaysSoInThePicturesPlace() {
        open(playing)
        field("api").set(controller, java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, _, _ -> throw java.io.IOException("Unable to resolve host \"nas\"") })
        compose.runOnIdle { controller.tune(harbor) }; rig.settle()
        assertFocus("Try again"); assertTrue(rig.shows("Couldn't play The Long Tide"))
        assertTrue(nothingSays("resolve host", exact = false)); saysNothingOfThePlayers()
    }

    @Test fun aListThatCannotBeReadSaysWhatToDo() {
        open(LibraryChannelPlayerState(message = "HTTP 503 "))
        assertTrue(rig.shows("Can't load channels")); assertTrue(rig.shows("Check that your server is on, then try again."))
        assertTrue(rig.shows("Try again")); saysNothingOfThePlayers()
    }

    @Test fun thePageArrivesOnThePlayingChannelAndWalksTheFocusMap() {
        open(playing)
        assertFocus("Harbor Nights")
        rig.press(Key.DirectionRight); assertFocus("Harbor Nights")
        rig.press(Key.DirectionLeft); assertFocus("Full screen")
        rig.press(Key.DirectionRight); assertFocus("Watch from start")
        rig.press(Key.DirectionRight); assertFocus("Favorited")
        rig.press(Key.DirectionRight); assertFocus("Harbor Nights")
        rig.press(Key.DirectionUp); assertFocus("Channels")
        // Back on the picture's side, and across to the row again.
        rig.press(Key.DirectionDown); rig.press(Key.DirectionRight, 3); assertFocus("Harbor Nights")
        assertTrue(rig.shows("5 channels"))
        assertTrue(rig.shows("Night Ferry"))
        assertTrue(rig.shows("4K"))
        assertTrue(nothingSays("Record"))
        assertTrue(nothingSays("%", exact = false))
        // Pausing belongs to full screen.
        assertTrue(nothingSays("Pause"))
    }

    /** The page's View chip, from the row it arrives on. */
    private fun openGuide() { rig.focus("View"); rig.press(Key.DirectionCenter) }

    @Test fun theGuideAsksForTheTwoHoursItShows() {
        open(playing)
        assertTrue(guideAsked.isEmpty())
        openGuide()
        val from = now / 1_800_000 * 1_800_000
        assertEquals(listOf(Triple(channels.map { it.id }, from, from + 7_200_000)), guideAsked)
        rig.focus("Later"); rig.press(Key.DirectionCenter)
        assertEquals(Triple(channels.map { it.id }, from + 7_200_000, from + 14_400_000), guideAsked.last())
        rig.focus("Now"); rig.press(Key.DirectionCenter)
        rig.focus("Earlier"); rig.press(Key.DirectionCenter)
        assertEquals(Triple(channels.map { it.id }, from - 7_200_000, from), guideAsked.last())
    }

    @Test fun theGuideOpensOnWhatIsPlayingAndWalksItsFocusMap() {
        episodes = setOf(3L)
        open(playing)
        openGuide()
        assertFocus("The Long Tide")
        assertTrue(rig.shows("S1 · E7 · Frost Line"))
        assertTrue(rig.shows("Getting ready"))
        assertTrue(rig.shows("Switched off"))
        assertTrue(nothingSays("Record"))
        rig.press(Key.DirectionRight); assertFocus("Night Ferry")
        rig.press(Key.DirectionLeft, 2); assertFocus("Harbor Nights")
        rig.press(Key.DirectionDown); assertFocus("Saturday Matinee")
        rig.press(Key.DirectionUp, 2)
        assertTrue(rig.focused, listOf("Earlier", "Now", "Later").any { it in rig.focused })
        rig.press(Key.DirectionUp); rig.focus("View"); rig.press(Key.DirectionCenter)
        assertFocus("Harbor Nights"); assertTrue(rig.shows("Next "))
    }

    @Test fun aLaterProgrammeCanBePlayedNowItsChannelWatchedOrItsPageOpened() {
        open(playing.copy(watching = null, resolved = null, title = null, message = scheduledChannels(5)))
        openGuide()
        rig.press(Key.DirectionRight); assertFocus("Night Ferry")
        rig.press(Key.DirectionCenter)
        assertFocus("Play now"); assertFocus("It is in your library, so there is no wait")
        assertTrue(rig.shows("About t9."))
        rig.press(Key.DirectionDown); assertFocus("Watch Harbor Nights"); assertFocus("On now: The Long Tide · 1 h ")
        rig.press(Key.DirectionDown); assertFocus("Open Night Ferry"); assertFocus("Its page in Movies")
        rig.press(Key.DirectionDown); assertFocus("Open Night Ferry")
        assertTrue(nothingSays("Record"))
        rig.pressBack(); assertFocus("Night Ferry"); assertTrue(nothingSays("Play now"))
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionDown, 2); rig.press(Key.DirectionCenter)
        assertEquals(listOf(9L), opened)
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionCenter)
        assertEquals(listOf(Triple(9L, 9L, "a")), played)
    }

    @Test fun watchingFromTheGuideFillsTheScreenOnceItPlaysAndSaysWhenItCannot() {
        open(playing.copy(watching = null, resolved = null, title = null, message = scheduledChannels(5)), server = true)
        openGuide()
        rig.press(Key.DirectionLeft); assertFocus("Harbor Nights")
        rig.press(Key.DirectionCenter)
        assertEquals(listOf("a"), tuned); assertTrue(rig.shows("View"))
        state = playing; rig.settle()
        assertFocus("Pause")
        // A change that fails is said on On now, the one page with a place for it.
        rig.pressBack(); rig.press(Key.DirectionDown)
        assertEquals(listOf("a", "c"), tuned)
        state = state.copy(busy = false, message = "its file is missing (file_missing, HTTP 409)"); rig.settle()
        assertFocus("Try again"); assertTrue(rig.shows("Its file is missing."))
    }

    @Test fun selectingWhatIsPlayingFillsTheScreenAndBackReturnsToItsRowStillPlaying() {
        open(playing)
        rig.press(Key.DirectionCenter)
        assertFocus("Pause")
        listOf("Harbor Nights", "On now", "The Long Tide", "4K", "Next at", "Night Ferry").forEach { assertTrue(it, rig.shows(it)) }
        assertTrue(nothingSays("Record", exact = false))
        listOf("Watch from start", "Guide", "Channels", "More", "More").forEach { rig.press(Key.DirectionRight); assertFocus(it) }
        rig.pressBack(); assertTrue(nothingSays("Pause"))
        rig.pressBack(); assertFocus("Harbor Nights"); assertTrue(rig.shows("5 channels"))
        assertEquals("a", state.watching?.id)
        assertTrue(tuned.isEmpty())
    }

    @Test fun fullScreensBarSaysWhereTheProgrammeIsAndCannotBeMoved() {
        open(playing)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionUp); assertFocus("left")
        rig.press(Key.DirectionRight, 2); rig.press(Key.DirectionLeft, 3); assertFocus("left")
        rig.press(Key.DirectionCenter); assertFocus("left")
        val bar = compose.onNode(androidx.compose.ui.test.isFocused()).fetchSemanticsNode().config
        assertTrue(androidx.compose.ui.semantics.SemanticsActions.SetProgress !in bar && androidx.compose.ui.semantics.SemanticsActions.OnClick !in bar)
        rig.press(Key.DirectionDown); assertFocus("Pause")
    }

    @Test fun withTheControlsHiddenUpAndDownChangeChannelAndSelectShowsThem() {
        open(playing, server = true)
        rig.press(Key.DirectionCenter)
        rig.pressBack(); assertTrue(nothingSays("Pause"))
        // Saturday Matinee is getting ready and Short Docs is off, so neither is stopped at.
        rig.press(Key.DirectionDown)
        assertEquals(listOf("c"), tuned)
        assertTrue(rig.shows("Northfield Day")); assertTrue(rig.shows("Joining")); assertTrue(nothingSays("Pause"))
        state = playing.copy(watching = channels[2], resolved = playing.resolved!!.copy(channel_id = "c", item_id = 3, file_id = 3), title = "Pilot"); rig.settle()
        rig.press(Key.DirectionCenter); assertFocus("Pause"); assertTrue(rig.shows("Pilot"))
        rig.pressBack(); rig.press(Key.DirectionUp)
        assertEquals(listOf("c", "a"), tuned)
        state = playing; rig.settle()
        rig.pressBack(); assertFocus("Harbor Nights")
    }

    @Test fun theGuideOverThePictureIsClosedByWhatIsPlaying() {
        open(playing)
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionRight, 2); rig.press(Key.DirectionCenter)
        assertFocus("The Long Tide"); assertTrue(nothingSays("Pause"))
        rig.press(Key.DirectionRight); rig.press(Key.DirectionCenter); assertFocus("Play now")
        rig.pressBack(); assertFocus("Night Ferry")
        rig.pressBack(); assertFocus("Guide"); assertTrue(rig.shows("Pause"))
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionCenter)
        assertTrue(nothingSays("Pause")); assertTrue(nothingSays("Harbor Nights"))
        assertEquals("a", state.watching?.id)
    }

    @Test fun fullScreensMoreChangesChannelAndStops() {
        open(playing, server = true)
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionRight, 4); rig.press(Key.DirectionCenter)
        assertFocus("Previous channel"); assertTrue(nothingSays("Record"))
        rig.press(Key.DirectionDown); assertFocus("Next channel Northfield Day"); rig.press(Key.DirectionCenter)
        assertEquals(listOf("c"), tuned); assertFocus("More")
        state = playing.copy(watching = channels[2]); rig.settle()
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionDown, 3); assertFocus("Stop"); rig.press(Key.DirectionCenter)
        assertNull(state.watching); assertFocus("Northfield Day"); assertTrue(rig.shows("Watch"))
    }

    @Test fun theTelevisionsPictureIsLeftAsItWas() {
        open(playing)
        val found = mutableListOf<androidx.media3.ui.PlayerView>()
        fun walk(view: android.view.View) {
            if (view is androidx.media3.ui.PlayerView) found += view
            if (view is android.view.ViewGroup) (0 until view.childCount).forEach { walk(view.getChildAt(it)) }
        }
        walk(compose.activity.window.decorView)
        assertEquals(false, found.single().let { it.javaClass.getDeclaredField("enableComposeSurfaceSyncWorkaround").apply { isAccessible = true }.getBoolean(it) })
    }

    /** Its join ended without a picture because it was stopped, not because it could not play. */
    @Test fun stoppingAJoinIsNotReportedAsAFailure() {
        open(playing, server = true)
        rig.press(Key.DirectionCenter); rig.pressBack(); rig.press(Key.DirectionDown)
        assertEquals(listOf("c"), tuned)
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionRight, 3); assertFocus("More"); rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown, 3); assertFocus("Stop"); rig.press(Key.DirectionCenter)
        assertNull(state.watching); assertEquals(false, state.busy)
        assertTrue(nothingSays("Couldn't play", exact = false)); assertTrue(nothingSays("Try again")); assertTrue(rig.shows("Watch"))
    }

    private val favorites = mutableListOf<Pair<String, Boolean>>()

    /** A server that keeps favorites and lists them back; a start on it never answers. */
    private fun keepFavorites() {
        var kept = state.channels
        field("api").set(controller, java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, method, arguments ->
            when (method.name) {
                "setLibraryChannelFavourite" -> {
                    val (id, to) = arguments[0] as String to (arguments[1] as tv.plurx.app.data.LibraryChannelFavourite).favourite
                    favorites += id to to
                    kept = kept.map { if (it.id == id) it.copy(favourite = to) else it }
                }
                "libraryChannels" -> kept
                "libraryChannelGuidePage" -> retrofit2.Response.success(programmes)
                "resolveLibraryChannel" -> { tuned += arguments[0] as String; kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED }
                else -> kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
            }
        })
    }

    @Test fun theFavoriteOfWhatIsPlayingIsTheOneItHasNow() {
        open(playing); keepFavorites()
        rig.focus("Favorites"); rig.press(Key.DirectionCenter)
        rig.focus("Favorited"); rig.press(Key.DirectionCenter)
        assertEquals(listOf("a" to false), favorites)
        // It has left the list of favorites and is still the one playing.
        assertTrue(rig.shows("No favorite channels yet.")); assertEquals("a", state.watching?.id); assertFocus("Favorite")
        rig.press(Key.DirectionCenter)
        assertEquals(listOf("a" to false, "a" to true), favorites)
        assertFocus("Favorited")
    }

    @Test fun whileAChannelIsJoinedTheControlsAreAboutThatOne() {
        open(playing); keepFavorites()
        rig.press(Key.DirectionCenter); rig.pressBack(); rig.press(Key.DirectionDown)
        assertEquals(listOf("c"), tuned)
        rig.press(Key.DirectionCenter); assertFocus("Pause")
        assertTrue(rig.shows("Northfield Day")); assertTrue(rig.shows("Joining")); assertTrue(nothingSays("Watch from start"))
        rig.press(Key.DirectionCenter); assertEquals(false, state.paused)
        rig.press(Key.DirectionRight, 3); assertFocus("More"); rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown, 2); assertFocus("Add to favorites"); rig.press(Key.DirectionCenter)
        assertEquals(listOf("c" to true), favorites); assertEquals("a", state.watching?.id)
        // Once it plays they are about its picture again.
        state = state.copy(watching = state.channels.first { it.id == "c" }, busy = false); rig.settle()
        assertTrue(rig.shows("On now")); assertTrue(rig.shows("Watch from start"))
    }

    /** A press with no time after it, so a change it asks for is still waiting. */
    private fun flick(key: Key) = compose.onAllNodes(isRoot()).onLast().performKeyInput { pressKey(key) }

    @Test fun aChangeStillWaitingEndsWithAStepBackOrAStop() {
        open(playing, server = true)
        rig.press(Key.DirectionCenter); rig.pressBack()
        flick(Key.DirectionDown); flick(Key.DirectionUp); rig.settle()
        assertEquals(emptyList<String>(), tuned); assertEquals("a", state.watching?.id)
        flick(Key.DirectionDown); flick(Key.DirectionDown); rig.settle()
        assertEquals(listOf("e"), tuned)
        state = playing; rig.settle()
        flick(Key.DirectionUp); compose.runOnIdle { controller.stop() }; rig.settle()
        assertEquals(listOf("e"), tuned); assertNull(state.watching)
    }

    @Test fun resumingAChannelSwitchedOffMeanwhileAsksTheServer() {
        open(playing.copy(paused = true, watching = harbor.copy(enabled = false), resolved = playing.resolved!!.copy(ends_at_ms = now - 60_000)), server = true)
        rig.press(Key.DirectionCenter); assertFocus("Resume live"); rig.press(Key.DirectionCenter)
        assertEquals(listOf("a"), tuned)
    }

    @Test fun choosingWhatIsPlayingInTheGuideTakesItBackFromAChangeUnderWay() {
        open(playing, server = true)
        rig.press(Key.DirectionCenter); rig.pressBack(); rig.press(Key.DirectionDown)
        assertEquals(listOf("c"), tuned)
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionRight); assertFocus("Guide"); rig.press(Key.DirectionCenter)
        assertFocus("The Long Tide"); rig.press(Key.DirectionCenter)
        assertEquals(listOf("c", "a"), tuned)
        assertTrue(rig.shows("Harbor Nights")); assertTrue(rig.shows("Joining"))
        state = playing; rig.settle()
        assertEquals(listOf("c", "a"), tuned)
    }

    @Test fun aSecondChoiceFromMoreIsTheOneNamedAndStarted() {
        open(playing, server = true)
        rig.press(Key.DirectionCenter); rig.pressBack(); rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter); rig.press(Key.DirectionRight, 3); rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown); assertFocus("Next channel Late Noir"); rig.press(Key.DirectionCenter)
        assertEquals(listOf("c", "e"), tuned)
        assertTrue(rig.shows("Late Noir"))
        state = playing.copy(watching = channels[4], resolved = playing.resolved!!.copy(channel_id = "e")); rig.settle()
        assertTrue(rig.shows("On now")); assertTrue(nothingSays("Joining"))
    }

    @Test fun theServerIsAskedForTwentyChannelsAtATimeAndEveryPage() = kotlinx.coroutines.test.runTest {
        val calls = mutableListOf<List<Any?>>()
        val api = java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, _, given ->
            calls += given.toList().dropLast(1)
            val more = calls.size == 1
            retrofit2.Response.success(listOf(programmes[calls.size % programmes.size]), if (more) okhttp3.Headers.headersOf("X-Plurx-Next-Cursor", "p2") else okhttp3.Headers.headersOf())
        } as PlurxApi
        assertEquals(3, api.libraryChannelGuide((1..25).map { "$it" }, 10, 20).size)
        val first = (1..20).joinToString(",")
        assertEquals(listOf(listOf(first, 10L, 20L, null), listOf(first, 10L, 20L, "p2"), listOf("21,22,23,24,25", 10L, 20L, null)), calls)
    }

    @Test fun aPausedPictureOffersToResumeAndKeepsItsControls() {
        open(playing.copy(paused = true))
        rig.press(Key.DirectionCenter); assertFocus("Resume live")
        repeat(4) { rig.settle() }
        assertFocus("Resume live"); assertTrue(rig.shows("Paused"))
    }

    /** Forty channels, each with a programme of its own. */
    private val many = (0 until 40).map { channel("m$it", "Channel $it") }
    private val manyOn = many.mapIndexed { i, it -> programme(it.id, 100L + i, "Programme $i", now - 60_000) }

    @Test fun everyRowOnScreenIsAskedAboutOnceAndNoOther() {
        open(LibraryChannelPlayerState(many, manyOn, message = scheduledChannels(40)))
        val first = asked.toList()
        // A television shows some eight rows of the forty.
        assertTrue("$first", first.size in 6..10)
        assertEquals((100L until 100L + first.size).toList(), first)
        rig.press(Key.DirectionDown, 12); rig.press(Key.DirectionUp, 12); rig.press(Key.DirectionDown, 12)
        assertEquals(asked.distinct(), asked)
        assertTrue("$asked", asked.size in 12..24)
    }

    @Test fun aRowTakesItsPosterAndItsShowFromTheSameReply() {
        episodes = setOf(3L)
        open(playing)
        assertTrue(rig.shows("Northfield · S1 · E7"))
        assertEquals(listOf(1L, 3L, 5L), asked.sorted())
    }

    @Test fun threeAreAskedAboutAtOnceAndARowThatLeavesGivesItsPlaceUp() = kotlinx.coroutines.test.runTest {
        val put = mutableListOf<Long>()
        val answers = mutableMapOf<Long, kotlinx.coroutines.CompletableDeferred<ItemDetail>>()
        val lookup = ProgrammeLookup(backgroundScope) { id -> put += id; answers.getOrPut(id) { kotlinx.coroutines.CompletableDeferred() }.await() }
        val rows = (1L..6L).map { id -> launch { lookup.want(id) } }
        testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L), put)
        // The first is under way, so it finishes; the fourth has not started, so it never does.
        rows[0].cancel(); rows[3].cancel()
        answers.getValue(1).complete(ItemDetail(Item(id = 1, kind = "movie", title = "t")))
        answers.getValue(2).completeExceptionally(IllegalStateException("no"))
        testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L, 5L, 6L), put)
        assertEquals("t", lookup[1]?.item?.title)
        lookup.want(1); lookup.want(2); testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L, 5L, 6L), put)
        // Refreshing the page is what lets the one that failed be asked about again.
        answers.values.forEach { it.complete(ItemDetail(Item(id = 9, kind = "movie", title = "t"))) }
        answers.remove(2)
        testScheduler.runCurrent()
        lookup.retry(); lookup.want(1); lookup.want(2); testScheduler.runCurrent()
        assertEquals(listOf(1L, 2L, 3L, 5L, 6L, 2L), put)
    }

    @Test fun aChannelThatIsNotReadyIsReachedAndNotStarted() {
        open(playing)
        rig.press(Key.DirectionDown); assertFocus("Saturday Matinee")
        assertTrue(rig.shows("Getting ready"))
        rig.press(Key.DirectionCenter); assertFocus("Saturday Matinee")
        assertTrue(rig.shows("The Long Tide"))
        assertTrue(nothingSays("Couldn't play", exact = false))
        assertTrue(rig.shows("Switched off"))
        assertTrue(nothingSays("%", exact = false))
    }

    @Test fun aProgrammeThatCannotPlayOffersAnotherTryAndItsTitle() {
        open(LibraryChannelPlayerState(channels, programmes, message = scheduledChannels(5)))
        assertFocus("Harbor Nights")
        rig.press(Key.DirectionCenter)
        assertFocus("Try again")
        assertTrue(rig.shows("Couldn't play The Long Tide"))
        assertTrue(rig.shows("Harbor Nights moves on to Night Ferry at"))
        rig.press(Key.DirectionRight); assertFocus("Open The Long Tide")
        rig.press(Key.DirectionCenter)
        assertEquals(listOf(1L), opened)
        rig.press(Key.DirectionDown); assertFocus("Harbor Nights")
    }

    @Test fun noChannelsSaysWhereToMakeOneAndKeepsFocusOnTheViews() {
        open(LibraryChannelPlayerState(message = "No Library channels yet. An administrator can make the first one."))
        assertTrue(rig.shows("No channels yet"))
        assertTrue(rig.shows("Make one on your phone, your tablet or the web"))
        assertFocus("Channels")
        assertTrue(nothingSays("Favorites"))
    }

    @Test fun loadingShowsNoWordsForTheRowsStillToCome() {
        open(LibraryChannelPlayerState())
        assertFocus("Channels")
        assertTrue(nothingSays("channels", exact = false))
        assertTrue(nothingSays("No channels yet"))
    }
}

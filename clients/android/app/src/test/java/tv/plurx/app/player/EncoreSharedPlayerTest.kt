@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.click
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performTouchInput
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.exoplayer.ExoPlaybackException
import androidx.media3.exoplayer.ExoPlayer
import com.sun.net.httpserver.HttpServer
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetSocketAddress
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.double
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.ResponseBody.Companion.toResponseBody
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
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.Rung
import tv.plurx.app.data.Session
import tv.plurx.app.data.SharedCaptionAsset
import tv.plurx.app.data.SharedFixture
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedPlaybackPlan
import tv.plurx.app.data.SharedTitles
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.asItem
import tv.plurx.app.ui.EncoreTvRig
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * Encore's player over a title from another server: the real screen, its
 * real controller and owner, and a server made here. What the player on
 * screen reports is set by the test; nothing is decoded.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSharedPlayerTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val f = SharedFixture("124")
    private val exits = mutableListOf<String>()
    private lateinit var controller: SharedPlayerController
    private var server: HttpServer? = null
    /** Held shut, a start is asked for and not answered. */
    private var gate = CountDownLatch(0)
    private var captions = ""

    // ---- the player on screen, as the test says it is ----

    private var state = Player.STATE_READY
    private var fault: PlaybackException? = null
    private var prepared = 0
    private var requested = false
    private val listeners = mutableListOf<Player.Listener>()
    private fun screen(real: ExoPlayer) = java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(ExoPlayer::class.java)) { self, method, arguments ->
        when (method.name) {
            // The stand-in is one player to anything that remembers it by key.
            "equals" -> self === arguments[0]
            "hashCode" -> System.identityHashCode(self)
            "getPlaybackState" -> state
            "getPlayerError" -> fault
            "addListener" -> { listeners += arguments[0] as Player.Listener; null }
            "removeListener" -> { listeners -= arguments[0] as Player.Listener; null }
            "getCurrentPosition" -> PLACE
            "getPlayWhenReady" -> requested
            "setPlayWhenReady" -> {
                requested = arguments[0] as Boolean
                listeners.toList().forEach { it.onPlayWhenReadyChanged(requested, Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST) }
                null
            }
            "prepare" -> { prepared++; null }
            else -> try { method.invoke(real, *arguments.orEmpty()) } catch (e: java.lang.reflect.InvocationTargetException) { throw e.targetException }
        }
    } as ExoPlayer

    private fun report(state: Int, fault: PlaybackException? = null) {
        compose.runOnIdle {
            this.state = state; this.fault = fault
            listeners.toList().forEach { it.onEvents(controller.surfacePlayer.value, Player.Events(androidx.media3.common.FlagSet.Builder().add(Player.EVENT_PLAYBACK_STATE_CHANGED).build())) }
        }
        rig.settle()
    }

    private fun failed(code: Int) = ExoPlaybackException.createForSource(java.io.IOException("gone"), code)

    // ---- the server ----

    private fun serve() {
        f.login()
        val inner = f.transport()
        val http = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        http.executor = Executors.newCachedThreadPool()
        http.createContext("/") { exchange ->
            runCatching {
                val body = exchange.requestBody.readBytes()
                if (exchange.requestURI.path.endsWith("/hls/sessions")) gate.await(20, TimeUnit.SECONDS)
                val method = exchange.requestMethod
                val asked = Request.Builder().url("https://b.test" + exchange.requestURI).method(method, body.toRequestBody().takeIf { method == "POST" || method == "PUT" })
                exchange.requestHeaders["X-plurx-startup-remaining-ms"]?.firstOrNull()?.let { asked.header("X-Plurx-Startup-Remaining-Ms", it) }
                val answer = synchronized(f) { inner.newCall(asked.build()).execute() }
                val bytes = answer.body!!.string().replace("\"duration_ms\":90000", "\"duration_ms\":$LENGTH").toByteArray()
                exchange.responseHeaders.add("Content-Type", "application/json")
                exchange.sendResponseHeaders(answer.code, if (bytes.isEmpty()) -1 else bytes.size.toLong())
                exchange.responseBody.use { if (bytes.isNotEmpty()) it.write(bytes) }
            }.onFailure { exchange.close() }
        }
        http.start(); server = http
        Session.origin = "http://127.0.0.1:${http.address.port}"
    }

    @After fun stop() {
        gate.countDown()
        if (::controller.isInitialized) compose.runOnIdle { controller.close() }
        rig.settle()
        (server?.executor as? ExecutorService)?.shutdownNow(); server?.stop(0)
        SharedTitles.signOut()
    }

    private var comparison: Appearance? = null
    private fun decision() = JsonObject(Json.parseToJsonElement(f.decision(if (comparison == null) "remux" else "transcode")).jsonObject + mapOf(
        "audio" to buildJsonArray {
            add(buildJsonObject { put("index", 1); put("codec", "eac3"); put("channels", 6); put("language", "en"); put("default", true) })
            add(buildJsonObject { put("index", 2); put("codec", "aac"); put("channels", 2); put("language", "de") })
        },
        "subtitles" to buildJsonArray {
            add(buildJsonObject { put("index", 4); put("codec", "subrip"); put("language", "en"); put("native", true) })
            add(buildJsonObject { put("index", 5); put("codec", "hdmv_pgs_subtitle"); put("language", "fr"); put("native", false) })
        },
        "source" to buildJsonObject { put("width", 3840); put("height", 2160); put("video_codec", "hevc"); put("hdr", "dolby_vision"); put("duration_ms", LENGTH) },
        "ladder" to buildJsonArray { add(buildJsonObject { put("height", 1080); put("total_kbps", 10_000) }) },
        "delivered_dynamic_range" to Json.parseToJsonElement("\"dolby_vision\""),
    ) + if (comparison == null) emptyMap() else tv.plurx.app.ui.sampleDecision("limited").wire.filterKeys {
        it in listOf("limits", "fit", "source", "ladder", "delivered_dynamic_range")
    }).toString()

    /** The show and its episode, known as a title page leaves them. */
    private fun meet() {
        fun read(id: String, title: String, kind: String, parent: String?) = runBlocking {
            val reference = f.reference.copy(item_id = id)
            val art = "/api/v1/shared/imports/${reference.import_id}/art/" + "A".repeat(272)
            val body = buildJsonObject {
                put("item", buildJsonObject {
                    put("source", "shared"); put("reference", Json.encodeToJsonElement(reference)); put("title", title); put("kind", kind); put("genres", buildJsonArray { })
                    parent?.let { put("parent", Json.encodeToJsonElement(f.reference.copy(item_id = it))) }
                    if (kind == "episode") { put("season_number", 2); put("episode_number", 4) }
                    put("art", buildJsonArray { add(buildJsonObject { put("kind", "backdrop"); put("variant", "w780"); put("url", art) }) }); put("backdrop_url", art)
                })
                put("files", buildJsonArray { }); put("delivery_status", "available")
            }.toString()
            val transport = OkHttpClient.Builder().addInterceptor { chain ->
                val picture = "/art/" in chain.request().url.encodedPath
                okhttp3.Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(200).message("fixture").header("Content-Type", if (picture) "image/png" else "application/json")
                    .body(if (picture) picture().toResponseBody("image/png".toMediaType()) else body.toResponseBody("application/json".toMediaType())).build()
            }.build()
            SharedLibraryClient.forTest(transport).detail(reference).item.asItem(if (comparison != null) "Maya's Cinema" else "Juniper")
        }
        read("10", "Harbor Lights", "show", null); read("12", "Season 2", "season", "10"); read("124", "The Crossing", "episode", "12")
    }

    private fun picture(): ByteArray {
        val image = Bitmap.createBitmap(780, 439, Bitmap.Config.ARGB_8888)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        Canvas(image).run {
            paint.shader = LinearGradient(0f, 0f, 0f, 439f, Color.rgb(18, 28, 56), Color.rgb(40, 62, 100), Shader.TileMode.CLAMP); drawPaint(paint); paint.shader = null
            paint.color = Color.rgb(243, 216, 163); drawCircle(650f, 137f, 66f, paint)
            paint.color = Color.rgb(14, 20, 38); drawRect(0f, 290f, 780f, 439f, paint)
        }
        return ByteArrayOutputStream().also { image.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    /** Opens the player. [playing]: the picture is up, whatever the server then does. */
    private fun open(playing: Boolean = true, touch: Boolean = false, known: Boolean = true, appearance: Appearance = Appearance.Dark) {
        serve()
        @Suppress("DEPRECATION")
        org.robolectric.Shadows.shadowOf(compose.activity.windowManager.defaultDisplay).setDisplayHdrCapabilities(0, 1000f, 400f, 0f, android.view.Display.HdrCapabilities.HDR_TYPE_DOLBY_VISION, android.view.Display.HdrCapabilities.HDR_TYPE_HDR10)
        val vm = rig.viewModel { name, _ ->
            if (name != "sharedCaptionReadPath") error("$name was asked of the viewer's own library")
            retrofit2.Response.success(captions.toResponseBody("application/json".toMediaType()), okhttp3.Headers.headersOf("Content-Type", "application/json"))
        }
        if (known) meet()
        val plan: SharedPlaybackPlan = runBlocking { f.plan(f.context(), resumeMs = PLACE, wire = decision()) }
        // The stand-in owns both playback and the surface. Letting the real
        // decoder request nonexistent fragments would trigger real recovery.
        val built = buildPlayer(compose.activity, vm)
        val pipeline = if (playing) BuiltPlayer(screen(built.player), built.progressiveMediaOrigin, built.autoTransfers) else built
        controller = SharedPlayerController(compose.activity, vm, pipeline)
        rig.host(touch = touch) { PlurxTheme(ThemeId.Marquee, appearance) { PlayerScreen(vm, plan, incumbent = controller) { exits += "left" } } }
        if (playing) {
            until("the session is bound") { controller.owner.currentSession != null }
            rig.settle()
            reveal(touch)
        }
    }

    /** Waiting has let the controls hide themselves; this brings them back. */
    private fun reveal(touch: Boolean = false) {
        if (rig.shows(if (comparison != null) "From Maya's Cinema" else "From Juniper")) return
        if (touch) compose.onRoot().performTouchInput { click(center) } else rig.press(Key.DirectionDown)
        rig.settle()
    }

    private fun until(what: String, condition: () -> Boolean) = try { compose.waitUntil(15_000) { rig.settle(); condition() } } catch (late: Throwable) { throw AssertionError("$what; server saw ${f.log}", late) }

    private val stopped get() = SharedPlayerController::class.java.getDeclaredField("stopped").apply { isAccessible = true }.getBoolean(controller)

    /** Set PLURX_SHARED_CAPTURE_DIR to keep a picture of the whole screen. */
    private fun keep(name: String, still: Boolean = false) = System.getenv("PLURX_SHARED_CAPTURE_DIR")?.let { dir ->
        if (!still) repeat(6) { Thread.sleep(150); rig.settle() }
        val root = compose.activity.window.decorView
        // Nothing decodes here: a picture stands in for the film's.
        fun film(view: android.view.View) {
            if (view is androidx.media3.ui.PlayerView) {
                val still = picture().let { android.graphics.BitmapFactory.decodeByteArray(it, 0, it.size) }
                val fitted = Bitmap.createScaledBitmap(still, view.width, view.width * still.height / still.width, true)
                view.overlayFrameLayout?.background = android.graphics.drawable.BitmapDrawable(view.resources, fitted).apply { gravity = android.view.Gravity.CENTER; setTargetDensity(fitted.density) }
            }
            if (view is android.view.ViewGroup) (0 until view.childCount).forEach { film(view.getChildAt(it)) }
        }
        if (still) film(root)
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
        compose.runOnIdle {
            val canvas = Canvas(image)
            root.draw(canvas)
            if (name.startsWith("06-")) {
                val dialog = requireNotNull(org.robolectric.shadows.ShadowDialog.getLatestDialog())
                require(dialog.isShowing)
                requireNotNull(dialog.window).decorView.draw(canvas)
            }
        }
        File(dir).mkdirs()
        File(dir, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    private fun pill(text: String) = compose.onNode(androidx.compose.ui.test.hasText(text), useUnmergedTree = true).fetchSemanticsNode().boundsInRoot

    // ---- playing ----

    @Test fun tvKeepsPlayingWhileReconnecting() = reconnecting(Appearance.Dark)

    @Test @Config(qualifiers = "w800dp-h412dp-land-xhdpi")
    fun phoneKeepsPlayingWhileReconnecting() = reconnecting(Appearance.Light, touch = true)

    private fun reconnecting(appearance: Appearance, touch: Boolean = false) {
        open(touch = touch, appearance = appearance)
        val text = "Reconnecting to Juniper. Playing from your buffer."
        compose.runOnIdle { controller.owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(503, "sharing_source_reconnecting", 500)) }
        until("reconnecting banner") { rig.shows(text) }
        assertTrue(requested)
        assertFalse(rig.shows("Try again"))
        if (touch) {
            reveal(touch = true)
            assertTrue("the reconnecting banner clears the heading", pill(text).top > pill("From Juniper").bottom)
        }
        keep("reconnecting-${appearance.name.lowercase()}", still = true)
        compose.runOnIdle { controller.owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(200, null)) }
        until("banner clears") { !rig.shows(text) }
        assertTrue(requested)
    }

    @Test fun itIsTheNormalPlayerAndSaysWhereTheTitleIsFrom() {
        open()
        assertEquals("Pause", rig.focused)
        for (text in listOf("Harbor Lights", "S2 · E4 · The Crossing", "4K", "Direct Stream", "From Juniper", "28:04", "-23:56")) assertTrue(text, rig.shows(text))
        for (text in listOf("Info", "Source", "Shared")) assertFalse(text, rig.shows(text))
        keep("gtv-shared-player", still = true)
        rig.press(Key.DirectionRight, 3)
        for ((name, row) in listOf("Subtitles" to "Off", "Audio" to "English", "Quality" to "Auto", "More" to "Report a problem")) {
            assertEquals(name, rig.focused)
            rig.press(Key.DirectionCenter)
            assertTrue("$name opens on $row, not ${rig.focused}", rig.focused.startsWith(row))
            rig.pressBack()
            assertEquals("Back closes the panel onto its control", name, rig.focused)
            rig.press(Key.DirectionRight)
        }
        assertEquals(emptyList<String>(), exits)
    }

    @Test fun backHidesTheControlsAndThenLeaves() {
        open()
        rig.pressBack()
        assertFalse(rig.shows("Harbor Lights"))
        assertFalse(stopped)
        rig.press(Key.DirectionRight)
        assertEquals("the first key only shows them", "Pause", rig.focused)
        rig.pressBack(); rig.pressBack()
        assertEquals(listOf("left"), exits)
        assertTrue(stopped)
    }

    @Test fun aboutStaysUpUntilBackReturnsToTheControlItCameFrom() {
        open()
        rig.press(Key.DirectionRight, 3)
        assertEquals("Subtitles", rig.focused)
        rig.press(Key.DirectionDown)
        assertEquals("About", rig.focused)
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        repeat(6) { rig.settle() }
        assertEquals("the controls wait under the shelf", "About", rig.focused)
        rig.pressBack()
        assertEquals("Back closes the shelf, not the controls", "Subtitles", rig.focused)
        compose.onNodeWithTag("player-about-text").assertDoesNotExist()
        assertTrue(rig.shows("From Juniper"))
        // Hidden and shown again, the controls come back on the transport and the shelf closed.
        rig.pressBack()
        assertFalse(rig.shows("From Juniper"))
        rig.press(Key.DirectionDown)
        assertEquals("Subtitles", rig.focused)
        compose.onNodeWithTag("player-about-text").assertDoesNotExist()
        // Start over goes to the first frame and leaves the shelf where it is.
        rig.press(Key.DirectionDown); rig.press(Key.DirectionRight)
        assertEquals("Start over", rig.focused)
        rig.press(Key.DirectionCenter)
        until("the server is asked for the start") { f.bodies.any { (name, body) -> name.startsWith("control") && Regex("\"seek_target_ms\"\\s*:\\s*0\\b").containsMatchIn(body) } }
        assertEquals("Start over", rig.focused)
        assertEquals(emptyList<String>(), exits)
        assertFalse(stopped)
    }

    private fun seeksAsked() = f.bodies.count { (name, body) -> name.startsWith("control") && Regex("\"seek_target_ms\"\\s*:\\s*[1-9]").containsMatchIn(body) }

    @Test fun aSkipKeySeeksUnderAnOpenAboutAndLeftAndRightDoNot() {
        open()
        rig.press(Key.DirectionRight, 3)
        rig.press(Key.DirectionDown)
        assertEquals("About", rig.focused)
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        // The handle speaks the words it shows: they take no focus of their own.
        assertTrue(compose.onNodeWithTag("player-about").fetchSemanticsNode().config[androidx.compose.ui.semantics.SemanticsProperties.StateDescription].startsWith("Shown. "))
        val before = seeksAsked()
        rig.press(Key.DirectionLeft); rig.press(Key.DirectionRight, 2); rig.press(Key.DirectionLeft)
        repeat(3) { rig.settle() }
        assertEquals("Left and Right stay on the shelf", before, seeksAsked())
        assertEquals("About", rig.focused)
        rig.press(Key.MediaFastForward)
        until("the skip key's seek reaches the server") { seeksAsked() > before }
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        assertEquals("About", rig.focused)
        rig.pressBack()
        compose.onNodeWithTag("player-about-text").assertDoesNotExist()
        assertTrue("Back closes About and keeps the controls", rig.shows("From Juniper"))
    }

    private fun pictureTop(): Int {
        fun find(view: android.view.View): android.view.View? =
            if (view is androidx.media3.ui.PlayerView) view else (view as? android.view.ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { find(group.getChildAt(it)) } }
        val picture = compose.runOnIdle { find(compose.activity.window.decorView) } ?: error("no picture")
        return IntArray(2).also(picture::getLocationInWindow)[1]
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-mdpi") fun anUprightPhonesPictureRisesWithAboutOnceItsSizeIsKnown() {
        open(touch = true)
        val rest = pictureTop()
        rig.tap("About")
        repeat(2) { rig.settle() }
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        assertEquals("a picture of no known size stays put", rest, pictureTop())
        compose.runOnIdle { listeners.toList().forEach { it.onVideoSizeChanged(androidx.media3.common.VideoSize(1920, 1080)) } }
        repeat(2) { rig.settle() }
        val words = compose.onNodeWithTag("player-about-text").fetchSemanticsNode().boundsInRoot.height
        val risen = rest - pictureTop()
        assertTrue("a 16:9 picture rises with the words: $risen for $words", risen > 0 && risen >= words.toInt())
        // Closed, the picture is back where it was.
        compose.onRoot().performTouchInput { click(Offset(centerX, height * 0.2f)) }
        repeat(2) { rig.settle() }
        compose.onNodeWithTag("player-about-text").assertDoesNotExist()
        assertEquals(rest, pictureTop())
    }

    @Test fun aTouchOnThePictureClosesAboutAndLeavesTheControls() {
        open(touch = true)
        rig.tap("About")
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        repeat(6) { rig.settle() }
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        // The picture, above the controls the sheet has pushed up.
        compose.onRoot().performTouchInput { click(Offset(centerX, height * 0.3f)) }
        rig.settle()
        compose.onNodeWithTag("player-about-text").assertDoesNotExist()
        assertTrue("the controls stay", rig.shows("From Juniper"))
        // Controls that hide take the sheet with them.
        rig.tap("About")
        compose.onNodeWithTag("player-about-text").assertIsDisplayed()
        rig.pressBack()
        compose.onNodeWithTag("player-about-text").assertDoesNotExist()
        assertEquals(emptyList<String>(), exits)
    }

    private fun limitsPanel(mode: Appearance) {
        comparison = mode
        open(appearance = mode)
        rig.focus("Quality")
        rig.press(Key.DirectionCenter)
        until("quality summary") { rig.shows("1080p · 12 Mb/s") }
        assertTrue(rig.shows("Maya's Cinema allows up to 1080p and 20 Mb/s, without Dolby Vision."))
        repeat(4) { rig.settle() }
        keep("06-quality-" + mode.name.lowercase(), still = true)
        rig.pressBack()
        rig.focus("More")
        rig.press(Key.DirectionCenter)
        until("playback info") { rig.shows("Limited by") }
        assertTrue(rig.shows("Method"))
        assertTrue(rig.shows("Transcode"))
        assertTrue(rig.shows("Reason"))
        assertTrue(rig.shows("Maya's Cinema allows up to 1080p and 20 Mb/s, without Dolby Vision."))
        repeat(4) { rig.settle() }
        keep("06-info-" + mode.name.lowercase(), still = true)
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-mdpi")
    fun phoneDoesNotAdvertiseAProhibitedOriginal() {
        comparison = Appearance.Light
        open(touch = true, appearance = Appearance.Light)
        rig.tap("Quality")
        until("actual phone quality choices") { rig.shows("1080p · 12 Mb/s") }
        val blocked = compose.onNodeWithText("Original")
        blocked.assertIsNotEnabled()
        blocked.performTouchInput { click(center) }
        rig.settle()
        blocked.assertIsNotEnabled()
        assertTrue(rig.shows("1080p · 12 Mb/s"))
    }

    @Test fun limitsPanelLight() = limitsPanel(Appearance.Light)
    @Test fun limitsPanelDark() = limitsPanel(Appearance.Dark)

    @Test fun theControlsHideThemselvesButNotUnderAPanel() {
        open()
        rig.focus("Quality"); rig.press(Key.DirectionCenter)
        repeat(6) { rig.settle() }
        assertTrue(rig.focused.startsWith("Auto"))
        rig.pressBack()
        assertEquals("Quality", rig.focused)
        repeat(6) { rig.settle() }
        assertFalse(rig.shows("From Juniper"))
        assertEquals(emptyList<String>(), exits)
    }

    @Test fun theTimelinePreviewsAndGoesThereOnSelect() {
        open()
        rig.press(Key.DirectionUp)
        assertEquals("Playback position", rig.focused)
        rig.press(Key.DirectionRight)
        assertTrue(rig.shows("28:14"))
        rig.pressBack()
        assertTrue("Back forgets the preview", rig.shows("28:04"))
        rig.press(Key.DirectionRight); rig.press(Key.DirectionCenter)
        until("the server is asked") { f.bodies.any { (name, body) -> name.startsWith("control") && "1694000" in body } }
        assertEquals(emptyList<String>(), exits)
    }

    @Test fun moreShowsPlaybackInfoWithCurrentStatus() {
        open()
        compose.runOnIdle { controller.owner.statusSummary.value = "Shared HLS · 2160p · copy · ready" }
        rig.focus("More"); rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("2160p · copy · ready"))
        assertTrue(rig.shows("Playback info"))
        assertTrue(rig.shows("Limited by"))
        assertTrue(rig.shows("Served by"))
        assertTrue(rig.shows("Link from sharer"))
    }

    @Test fun captionsTheOtherServerMadeAreOfferedAndNoneCanBeAskedFor() {
        captions = buildJsonObject {
            put("version", 1); put("next_asset", JsonNull)
            put("assets", buildJsonArray { add(Json.encodeToJsonElement(made("de", "transcribe").copy(audio_index = 1))) })
        }.toString()
        open()
        rig.focus("Subtitles"); rig.press(Key.DirectionCenter)
        until("the made captions are listed") { rig.shows("Made from the soundtrack") }
        assertTrue(rig.shows("In this title"))
        assertFalse(rig.shows("AI subtitles"))
    }

    // ---- starting, and stopping by itself ----

    @Test fun aSlowStartSaysWhatItWaitsForAndStopEndsIt() {
        gate = CountDownLatch(1)
        open(playing = false)
        until("it says so") { rig.shows("Starting on Juniper") }
        assertTrue(rig.shows("Juniper is getting the 4K version ready"))
        assertTrue(rig.shows("From Juniper"))
        assertFalse(rig.shows("%"))
        assertEquals("Stop", rig.focused)
        keep("gtv-shared-states-starting")
        rig.press(Key.DirectionCenter)
        assertEquals(listOf("left"), exits)
        assertTrue(stopped)
    }

    @Test fun retiredPlaybackOffersTryAgainAtTheSavedPosition() {
        open()
        val starts = f.starts
        compose.runOnIdle { controller.owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended")) }
        until("retired session offers retry") { rig.shows("Juniper stopped responding.") && rig.focused == "Try again" }
        assertFalse(requested)
        assertEquals(starts, f.starts)
        keep("retired-dark")
        rig.press(Key.DirectionCenter)
        until("retry authorizes a fresh session") { f.starts == starts + 1 && !controller.owner.retiredWhilePlaying.value }
        assertEquals(PLACE / 1000.0, f.body("start", starts).getValue("start").jsonPrimitive.double, 0.0)
        assertTrue(requested)
    }

    @Test fun tvShowsExhaustedAndEndedCovers() = stoppedCovers(Appearance.Dark)

    @Test @Config(qualifiers = "w800dp-h412dp-land-xhdpi")
    fun phoneShowsExhaustedAndEndedCovers() = stoppedCovers(Appearance.Light, touch = true)

    private fun stoppedCovers(appearance: Appearance, touch: Boolean = false) {
        open(touch = touch, appearance = appearance)
        val owner = controller.owner
        compose.runOnIdle {
            owner.exhausted.value = true
            owner.failure.value = "Shared playback stopped responding."
        }
        until("exhausted cover") { rig.shows("Juniper stopped responding.") && rig.shows("Try again") }
        assertFalse(rig.shows("Shared playback stopped responding."))
        keep("exhausted-${appearance.name.lowercase()}")
        compose.runOnIdle {
            owner.exhausted.value = false
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(403, null))
        }
        until("revoked cover") { rig.shows("This shared playback has ended.") && rig.shows("Try again") }
        assertFalse(requested)
        keep("ended-${appearance.name.lowercase()}")
    }

    @Test fun aDropOutKeepsThePlaceAndTryAgainStartsThere() {
        open()
        compose.runOnIdle { controller.owner.failure.value = "Response code: 503" }
        report(Player.STATE_IDLE, failed(PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS))
        assertTrue(rig.shows("Juniper stopped answering"))
        assertTrue(rig.shows("Your place is saved at 28:04. You can carry on when it is back."))
        assertFalse(rig.shows("Response code"))
        assertEquals("Try again", rig.focused)
        keep("gtv-shared-states-drop-out")
        rig.press(Key.DirectionRight)
        assertEquals("Close", rig.focused)
        rig.press(Key.DirectionLeft)
        val starts = f.starts
        rig.press(Key.DirectionCenter)
        until("a new start") { f.starts == starts + 1 }
        val asked = f.bodies.filter { it.first == "start" }.map { Json.parseToJsonElement(it.second).jsonObject }
        assertEquals(PLACE / 1000.0, asked.last().getValue("start").jsonPrimitive.double, 0.0)
        assertEquals(asked.size, asked.map { it.getValue("request_id") }.distinct().size)
        report(Player.STATE_READY)
        compose.runOnIdle { controller.owner.failure.value = null }
        // Stop stands until the retry itself is over, which may be just after the picture is ready.
        until("Pause has focus") { rig.focused == "Pause" }
        assertEquals(emptyList<String>(), exits)
    }

    /** The same address may simply answer again; only then is a new start asked for. */
    @Test fun aFileSentAsItIsCarriesOnWhereItWas() {
        open()
        compose.runOnIdle { controller.owner.direct.value = true; controller.owner.failure.value = "gone" }
        report(Player.STATE_IDLE, failed(PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS))
        val starts = f.starts; val before = prepared
        rig.press(Key.DirectionCenter)
        assertEquals(before + 1, prepared)
        report(Player.STATE_BUFFERING)
        assertTrue(rig.shows("Waiting for Juniper"))
        assertFalse(rig.shows("couldn't do that"))
        report(Player.STATE_READY)
        assertFalse(rig.shows("Waiting for Juniper"))
        assertEquals(starts, f.starts)
    }

    @Test fun closeAfterADropOutLeaves() {
        open()
        compose.runOnIdle { controller.owner.failure.value = "gone" }
        report(Player.STATE_IDLE, failed(PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS))
        rig.press(Key.DirectionRight); rig.press(Key.DirectionCenter)
        assertEquals(listOf("left"), exits)
        assertTrue(stopped)
    }

    @Test fun aStartThatFailsIsNeverABlackScreenAndCanBeTriedAgain() {
        f.startStatus = { 500 }
        open(playing = false)
        until("it says so") { rig.shows("Juniper did not start this title") }
        assertEquals("Try again", rig.focused)
        val starts = f.starts
        rig.press(Key.DirectionCenter)
        until("it asks again") { f.starts > starts }
        until("and says it still is not answering") { rig.shows("Juniper is still not answering") && rig.focused == "Try again" }
        val asked = f.bodies.filter { it.first == "start" }.map { Json.parseToJsonElement(it.second).jsonObject.getValue("request_id") }
        assertEquals(asked.size, asked.distinct().size)
    }

    @Test fun aRefusedChangeIsANoticeOverThePicture() {
        open()
        compose.runOnIdle { controller.owner.failure.value = "The server refused this playback change (busy)." }
        rig.settle()
        assertTrue(rig.shows("Juniper couldn't do that. Playback carries on."))
        assertFalse(rig.shows("Try again"))
        until("it goes away") { controller.owner.failure.value == null }
    }

    // ---- a finger ----

    @Test @Config(qualifiers = "w412dp-h892dp-port-mdpi") fun aPhoneHasTheSamePlayer() {
        open(touch = true)
        for (text in listOf("Harbor Lights", "From Juniper", "Direct Stream", "Subtitles", "Quality", "More")) assertTrue(text, rig.shows(text))
        assertFalse(rig.shows("Playback info"))
        // The last of the heading's pills: on their line, or the next one when that is full.
        val (method, from) = pill("Direct Stream") to pill("From Juniper")
        assertTrue("$method $from", from.top < method.bottom + 16 * compose.density.density && from.center.y >= method.center.y - 1)
        keep("and-shared-player", still = true)
        rig.tap("Quality")
        assertTrue(rig.shows("Original"))
        rig.pressBack()
        rig.tap("Close")
        assertEquals(listOf("left"), exits)
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-mdpi") fun aTabletHasTheSamePlayer() {
        open(touch = true)
        val (method, from) = pill("Direct Stream") to pill("From Juniper")
        assertEquals("on the pills' own line", method.center.y, from.center.y, 2f)
        assertTrue("after them", from.left > method.right)
        keep("and-tab-shared-player", still = true)
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-mdpi") fun aPhoneCanStopASlowStart() {
        gate = CountDownLatch(1)
        open(playing = false, touch = true)
        until("it says so") { rig.shows("Starting on Juniper") }
        keep("and-shared-states-starting")
        rig.tap("Stop")
        assertEquals(listOf("left"), exits)
        assertTrue(stopped)
    }

    // ---- lists and words ----

    private fun made(language: String, task: String) = SharedCaptionAsset("a".repeat(64), "b".repeat(64), "small", "c".repeat(64), "d".repeat(64), 1, language, if (task == "translate") "en" else language, task, LENGTH)

    @Test fun subtitlesNameWhereTheyComeFrom() {
        val tracks = listOf(SubTrack(index = 4, codec = "subrip", language = "en", native = true), SubTrack(index = 5, codec = "hdmv_pgs_subtitle", language = "fr", native = false))
        fun list(made: List<SharedCaptionAsset>, chosen: SharedCaptionAsset? = null) = sharedPlayerSubtitles(tracks, null, made, chosen, "", 0, false, {}, {}, {}, {})
        assertEquals(listOf("Off", "English"), list(emptyList()).map { it.label })
        assertTrue(list(emptyList()).none { "soundtrack" in it.detail.orEmpty() })
        val german = made("de", "translate")
        val offered = list(listOf(german))
        assertEquals("Made from the soundtrack · translated from German", offered.last().detail)
        assertEquals(listOf("Earlier by 250 ms", "Later by 250 ms"), list(listOf(german), german).takeLast(2).map { it.label })
        assertEquals(listOf("English"), list(listOf(german), german).filter { it.selected }.map { it.label })
    }

    @Test fun whatIsPlayingIsNotAskedForAgain() {
        val asked = mutableListOf<Any>()
        val audio = sharedPlayerAudio(listOf(AudioTrack(index = 1, codec = "aac", channels = 2, language = "en"), AudioTrack(index = 2, codec = "ac3", channels = 6, language = "de")), 1) { asked += it }
        audio.forEach { it.activate() }
        sharedPlayerQuality(listOf(Rung(1080, 10_000)), PlaybackQuality.Q720) { asked += it }.also { list -> assertEquals(PlaybackQuality.Q720.label, list.single { it.selected }.label) }.forEach { it.activate() }
        assertEquals(listOf(2, PlaybackQuality.Auto, PlaybackQuality.Original, PlaybackQuality.Q1080), asked)
    }

    @Test fun aStopBlamesWhatStopped() {
        fun title(code: Int?, started: Boolean = true) = sharedStopWords("Juniper", code, started, PLACE).first
        assertEquals("Juniper stopped answering", title(PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS))
        assertEquals("Can't reach your server", title(PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED))
        assertEquals("This stopped playing", title(PlaybackException.ERROR_CODE_DECODING_FAILED))
        assertEquals("Juniper did not start this title", title(null, started = false))
        assertEquals("Juniper is still not answering", sharedStopWords("Juniper", null, false, PLACE, stillFailing = true).first)
        assertEquals("You can try again, or close and pick something else.", sharedStopWords("Juniper", null, false, 0).second)
        assertTrue(sharedStopWords("Juniper", null, false, PLACE).second.endsWith("You can carry on when it is back."))
        assertEquals("Waiting for Juniper to send the picture", sharedStartWords("Juniper", "4K", attached = false, direct = true))
        assertEquals("Juniper is getting the 4K version ready", sharedStartWords("Juniper", "4K", attached = false))
    }

    private companion object {
        const val PLACE = 1_684_000L
        const val LENGTH = 3_120_000L
    }
}

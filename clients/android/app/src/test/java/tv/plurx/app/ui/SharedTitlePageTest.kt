package tv.plurx.app.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.ViewModelStoreOwner
import androidx.lifecycle.viewmodel.compose.LocalViewModelStoreOwner
import androidx.navigation.compose.rememberNavController
import androidx.test.platform.app.InstrumentationRegistry
import com.sun.net.httpserver.HttpExchange
import com.sun.net.httpserver.HttpServer
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetSocketAddress
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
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
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.Hubs
import tv.plurx.app.data.Library
import tv.plurx.app.data.Session
import tv.plurx.app.data.SharedItems
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedTitles
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.asItem
import tv.plurx.app.remote.RemoteAction
import tv.plurx.app.remote.RemoteNavigationCoordinator
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.RemoteRuntime
import tv.plurx.app.ui.theme.PlurxTheme

private const val TV = "w960dp-h540dp-land-television-xhdpi-notouch"
private const val PHONE = "w412dp-h892dp-port-mdpi"
private const val TABLET = "sw800dp-w1280dp-h800dp-land-mdpi"

/** A title from another server on Encore's own title page, in the app's shell, over HTTP to a server made here. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = TV)
class SharedTitlePageTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val restored = StateRestorationTester(compose)
    private lateinit var vm: AppViewModel

    /** What a process keeps for its pages; a new one starts with nothing. */
    private class Process : ViewModelStoreOwner { override val viewModelStore = ViewModelStore() }
    private var process = Process()

    // ---- the other server's titles, as the viewer's own server passes them on ----

    private class Title(
        val id: String, val kind: String, val title: String, val parent: String? = null, val number: Int? = null, val season: Int? = null,
        var position: Long = 0, var watched: Boolean = false, val runtime: Long = 3_120_000, val year: Int? = null, val overview: String? = null, val genre: String = "Drama",
        /** Language and channels of each audio track. */
        val audio: List<Pair<String, Int>> = listOf("en" to 6), val files: Int = 1,
        /** The series as the server itself names it on an episode; older ones send nothing. */
        val show: String? = null,
    )

    private val names = listOf("Neap Tide", "The Pilot's Wife", "Night Pilot", "The Crossing", "Low Water", "The Ledger", "Slack Tide", "Breakwater")
    private var example: String? = null
    private var previewWire: JsonObject? = null
    private val checking = java.util.concurrent.CountDownLatch(1)
    private var appearance = Appearance.Dark
    private val cinema get() = when (example) {
        "original" -> "Rob's Cinema"
        "limited" -> "Maya's Cinema"
        "link_bound" -> "Tom's Cinema"
        "not_offered" -> "Dana's Cinema"
        else -> "Juniper"
    }

    private val titles = listOf(
        Title("1", "movie", "The Long Tide", position = 3_120_000, runtime = 7_440_000, year = 2023, genre = "Thriller",
            overview = "A salvage crew finds a trawler adrift with its nets full and nobody aboard. The log stops in the middle of a sentence, and the radio is still warm."),
        Title("2", "movie", "Night Ferry", year = 2024, audio = listOf("en" to 6, "de" to 2, "fr" to 2), files = 2),
        Title("10", "show", "Harbor Lights", year = 2024),
        Title("11", "season", "Season 1", parent = "10", number = 1), Title("12", "season", "Season 2", parent = "10", number = 2),
        Title("111", "episode", "Landfall", parent = "11", number = 1, season = 1, watched = true),
        // Episodes whose season cannot be read: only their own answer can name the series.
        Title("131", "episode", "Ebb", parent = "99", number = 1, season = 3, show = "Harbor Lights"),
        Title("132", "episode", "Flood", parent = "99", number = 2, season = 3),
    ) + names.mapIndexed { at, name ->
        Title("${121 + at}", "episode", name, parent = "12", number = at + 1, season = 2, watched = at < 3, position = if (at == 3) 1_680_000 else 0, year = 2024,
            overview = "The ferry strike strands Mara on the wrong side of the bay the night the harbor ledger goes missing. Ansel bargains with the pilots for one crossing.")
    }
    private fun title(id: String) = titles.first { it.id == id }

    /** What the server was asked, in order: "GET items/1", "POST items/1/watched", "POST decision?audio=2". Pictures are left out. */
    private val asked = CopyOnWriteArrayList<String>()
    /** Where each session was asked to start, in seconds. */
    private val sessions = CopyOnWriteArrayList<Double>()
    /** Every call is refused with this, as when the other server is away. */
    @Volatile private var refusal: Pair<Int, String>? = null
    @Volatile private var delivery = "available"
    /** Whether a start is agreed to; the session after it never is, so no media is needed. */
    @Volatile private var starts = false
    /** Held shut, a session is asked for and not answered. */
    @Volatile private var held = java.util.concurrent.CountDownLatch(0)
    @Volatile private var holdDetail = false
    private var server: HttpServer? = null

    private val imports = "/api/v1/shared/imports/${SharedTitles.library.import_id}"
    private val revision = "a".repeat(64)
    private fun fileIds(title: Title) = (1..title.files).map { "${title.id}0$it" }

    private fun wire(title: Title) = buildJsonObject {
        put("source", "shared"); put("reference", Json.encodeToJsonElement(SharedTitles.reference(title.id))); put("title", when (example) {
            "original" -> "The Long Tide"
            "limited" -> "Harbor Lights"
            "link_bound" -> "Northern Line"
            "not_offered" -> "Glass Orchard"
            else -> title.title
        }); put("kind", title.kind)
        put("genres", buildJsonArray { add(title.genre) }); title.year?.let { put("year", it) }; title.overview?.let { put("overview", it) }
        title.parent?.let { put("parent", Json.encodeToJsonElement(SharedTitles.reference(it))) }
        if (title.kind == "episode") { put("episode_number", title.number); put("season_number", title.season) }
        if (title.kind == "season") put("season_number", title.number)
        if (title.position > 0 || title.watched) put("watch", buildJsonObject { put("position_ms", title.position); put("duration_ms", title.runtime); put("watched", title.watched) })
        val art = { kind: String -> "$imports/art/" + "$kind${title.id}-".padEnd(272, 'A') }
        put("art", buildJsonArray {
            add(buildJsonObject { put("kind", "poster"); put("variant", "w300"); put("url", art("p")) })
            add(buildJsonObject { put("kind", "backdrop"); put("variant", "w780"); put("url", art("b")) })
        })
        put("poster_url", art("p")); put("backdrop_url", art("b"))
    }

    private fun detail(title: Title) = buildJsonObject {
        put("item", JsonObject(wire(title) - "watch" + ("presentation" to buildJsonObject { put("runtime_ms", title.runtime) }) + listOfNotNull(title.show?.let { "show_title" to kotlinx.serialization.json.JsonPrimitive(it) })))
        val plays = title.kind == "movie" || title.kind == "episode"
        put("files", buildJsonArray {
            if (plays) fileIds(title).forEachIndexed { at, file ->
                add(buildJsonObject {
                    put("file_id", file); put("revision", revision); put("size", "${40_000_000_000 / (at + 1)}"); put("container", "mkv"); put("video_codec", "hevc"); put("bit_depth", 10); put("probed", true)
                    put("width", if (at == 0) 3840 else 1920); put("height", if (at == 0) 2160 else 1080); put("duration_ms", title.runtime)
                    if (at == 0) { put("hdr", "dolby_vision"); put("dolby_vision", buildJsonObject { put("profile", 8); put("bl_compat_id", 1) }) }
                    put("audio_streams", buildJsonArray { title.audio.forEachIndexed { index, (language, channels) -> add(buildJsonObject { put("index", index + 1); put("codec", "eac3"); put("language", language); put("channels", channels) }) } })
                    put("subtitle_streams", buildJsonArray { add(buildJsonObject { put("index", 9); put("codec", "subrip"); put("language", "en") }) })
                    if (delivery == "available") put("file_base", "$imports/files/" + "f$file-".padEnd(236, 'A'))
                    put("reference", buildJsonObject { put("item", Json.encodeToJsonElement(SharedTitles.reference(title.id))); put("file_id", file); put("revision", revision); put("lifecycle_generation", 5) })
                })
            }
        })
        if (title.position > 0 || title.watched) put("watch", watch(title))
        put("delivery_status", if (plays) delivery else "unavailable"); put("lifecycle_generation", 5)
    }
    private fun decision(title: Title) = buildJsonObject {
        val base = "$imports/files/" + "f${title.id}01-".padEnd(236, 'A')
        put("file_id", "${title.id}01"); put("method", "remux"); put("play_url", "$base/stream.mp4")
        put("reference", buildJsonObject { put("item", Json.encodeToJsonElement(SharedTitles.reference(title.id))); put("file_id", "${title.id}01"); put("revision", revision); put("lifecycle_generation", 5) })
        put("delivery", buildJsonObject { put("mode", "remux"); put("url", "$base/stream.mp4"); put("sessions_url", "$base/hls/sessions") })
        put("audio", buildJsonArray { add(buildJsonObject { put("index", 1); put("codec", "eac3"); put("channels", 6) }) }); put("subtitles", buildJsonArray { })
        put("audio_offset_ms", 0); put("transcode_audio", false); put("delivered_dynamic_range", "sdr")
    }
    private fun watch(title: Title) = buildJsonObject { put("position_ms", title.position); put("duration_ms", title.runtime); put("watched", title.watched); put("sequence", 4); put("updated_at_ms", 1_700_000_000_000) }

    /** A moon over water, in a colour of its title's own. */
    private fun picture(name: String): ByteArray {
        val wide = name.startsWith("b")
        val (width, height) = if (wide) 780 to 439 else 300 to 450
        val hue = (name.drop(1).substringBefore('-').toInt() * 47 % 360).toFloat()
        val image = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        Canvas(image).run {
            paint.shader = LinearGradient(0f, 0f, 0f, height * 1f, Color.HSVToColor(floatArrayOf(hue, 0.55f, 0.30f)), Color.HSVToColor(floatArrayOf(hue, 0.5f, 0.42f)), Shader.TileMode.CLAMP)
            drawPaint(paint); paint.shader = null
            paint.color = Color.rgb(243, 216, 163); drawCircle(width * 0.72f, height * 0.30f, height * 0.13f, paint)
            paint.color = Color.HSVToColor(floatArrayOf(hue, 0.6f, 0.18f)); drawRect(0f, height * 0.62f, width * 1f, height * 1f, paint)
        }
        return ByteArrayOutputStream().also { image.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    private fun HttpExchange.reply(status: Int, body: ByteArray, type: String = "application/json") {
        responseHeaders.add("Content-Type", type); sendResponseHeaders(status, body.size.toLong()); responseBody.use { it.write(body) }
    }

    private fun answer(exchange: HttpExchange) {
        val path = exchange.requestURI.path
        if (path.startsWith("$imports/art/")) return exchange.reply(200, picture(path.substringAfterLast('/')), "image/png")
        if (!path.startsWith(imports)) return exchange.reply(404, "{}".toByteArray())
        val body = exchange.requestBody.readBytes().decodeToString()
        val rest = path.removePrefix("$imports/")
        val called = if (rest.startsWith("files/")) rest.substringAfterLast('/') + exchange.requestURI.query?.let { "?$it" }.orEmpty() else rest
        if (called == "sessions") sessions += Json.parseToJsonElement(body).let { it as JsonObject }.getValue("start").toString().toDouble()
        asked += "${exchange.requestMethod} $called"
        if (called == "sessions" || holdDetail && called == "items/1") held.await(20, java.util.concurrent.TimeUnit.SECONDS)
        refusal?.let { (status, code) -> return exchange.reply(status, """{"code":"$code","message":"No"}""".toByteArray()) }
        val parts = rest.split("/")
        val wanted = parts.getOrNull(1)?.let { id -> titles.firstOrNull { it.id == id } }
        if (called.startsWith("decision") && example == "not_offered") {
            checking.await(45, java.util.concurrent.TimeUnit.SECONDS)
            val refusal = requireNotNull(previewWire)
            return exchange.reply(409, JsonObject(refusal + ("message" to kotlinx.serialization.json.JsonPrimitive("Over limit"))).toString().toByteArray())
        }
        val answer = when {
            example != null && called.startsWith("decision") -> decision(title("2"))
            starts && called.startsWith("decision") -> decision(titles.first { it.id == rest.substringAfter("/f").substringBefore("01-") })
            // Nothing here plays: a start gets as far as being asked for, and fails.
            parts[0] != "items" || wanted == null -> return exchange.reply(503, """{"code":"sharing_source_unavailable","message":"No"}""".toByteArray())
            parts.size == 2 -> detail(wanted)
            parts[2] == "children" -> buildJsonObject {
                put("items", buildJsonArray { titles.filter { it.parent == wanted.id }.forEach { add(wire(it)) } }); put("next_cursor", JsonNull)
                put("catalogue_revision", 1); put("scope_generation", 1); put("catalogue_generation", 1)
            }
            else -> { wanted.watched = "true" in body; wanted.position = 0; buildJsonObject { put("updated", 1); put("watch", watch(wanted)) } }
        }
        val rendered = if (example != null && called.startsWith("decision")) {
            val sample = requireNotNull(previewWire)
            val method = sample.getValue("method")
            val delivery = (answer.getValue("delivery") as JsonObject) + ("mode" to
                if (example == "original") kotlinx.serialization.json.JsonPrimitive("direct") else method)
            JsonObject(answer + sample.filterKeys { it in listOf("source", "fit", "limits", "delivered_dynamic_range", "ladder", "method") } +
                ("delivery" to JsonObject(delivery)))
        } else answer
        exchange.reply(200, rendered.toString().toByteArray())
    }

    // ---- the app around it ----

    @OptIn(ExperimentalComposeUiApi::class)
    private fun app(touch: Boolean = false, layout: tv.plurx.app.data.ViewerLayout = tv.plurx.app.data.ViewerLayout.Encore) {
        vm = rig.viewModel(layout) { name, _ -> error("$name was asked of the viewer's own library") }
        val http = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
            executor = java.util.concurrent.Executors.newCachedThreadPool()
            createContext("/") { exchange -> runCatching { answer(exchange) }.onFailure { exchange.close() } }
            start()
        }
        server = http
        val origin = "http://127.0.0.1:${http.address.port}"
        AppViewModel::class.java.getDeclaredField("origin").apply { isAccessible = true }.set(vm, origin)
        Session.origin = origin; Session.token = "viewer"
        InstrumentationRegistry.getInstrumentation().setInTouchMode(touch)
        restored.setContent {
            val input = LocalInputModeManager.current
            if (!touch) SideEffect { input.requestInputMode(InputMode.Keyboard) }
            rig.nav = rememberNavController()
            PlurxTheme(ThemeId.Marquee, appearance) {
                Surface(color = MaterialTheme.colorScheme.background) {
                    CompositionLocalProvider(LocalViewModelStoreOwner provides process) { MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = rig.nav) }
                }
            }
        }
        rig.settle()
    }

    @After fun stop() {
        (server?.executor as? java.util.concurrent.ExecutorService)?.shutdownNow()
        server?.stop(0); SharedTitles.signOut()
    }

    /** A list that shows [id]: its card is known from then on. */
    private fun card(id: String) = runBlocking { SharedLibraryClient.create().detail(SharedTitles.reference(id)).item.asItem(cinema) }.also { asked.clear() }

    private fun libraries() = (1..3L).map { Library(id = it, name = "Films $it", kind = "movie") }

    /** Opens [id] as its card does. With [cold], as after the process has died: no card is known. */
    private fun open(id: String, cold: Boolean = false, tab: Boolean = false): Long {
        val key = if (cold) SharedItems.id(SharedTitles.reference(id)) else card(id).id
        rig.home(vm, HomeState(loading = false, hubsLanded = true, libraries = libraries()))
        rig.settle()
        if (tab) { compose.runOnIdle { rig.nav.navigate("libraries") }; rig.settle() }
        compose.runOnIdle { rig.nav.navigate("detail/$key") }
        rig.settle()
        return key
    }

    private fun words() = compose.onAllNodes(androidx.compose.ui.test.SemanticsMatcher.keyIsDefined(androidx.compose.ui.semantics.SemanticsProperties.Text), useUnmergedTree = true).fetchSemanticsNodes().map { it.config[androidx.compose.ui.semantics.SemanticsProperties.Text].joinToString() }

    /** Lets calls in flight come back. */
    private fun awaits(text: String) = until(text) { rig.shows(text) }
    private fun until(what: String, condition: () -> Boolean) = try { compose.waitUntil(UI_WAIT_MS) { rig.settle(); condition() } } catch (late: Throwable) { throw AssertionError("$what; asked $asked; shown ${words()}", late) }

    /** Set PLURX_SHARED_CAPTURE_DIR to keep a picture of the whole screen. */
    private fun keep(name: String) = System.getenv("PLURX_SHARED_CAPTURE_DIR")?.let { dir ->
        repeat(8) { Thread.sleep(150); rig.settle() }
        val root = compose.activity.window.decorView
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888).also { root.draw(Canvas(it)) }
        File(dir, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    private val decisions get() = asked.filter { "decision" in it }

    private fun comparison(example: String, touch: Boolean, light: Boolean, number: String, expected: String) {
        this.example = example
        previewWire = if (example == "not_offered") {
            (limitsFixture().getValue("decisions") as JsonObject).getValue(example) as JsonObject
        } else sampleDecision(example).wire
        appearance = if (light) Appearance.Light else Appearance.Dark
        starts = true
        app(touch)
        open("2", tab = true)
        if (example == "not_offered") {
            try {
                awaits("Checking how this will play…")
                keep("04-e-" + if (light) "light" else "dark")
            } finally {
                checking.countDown()
            }
        }
        until(expected) { rig.shows(expected) || rig.shows("Couldn't check right now") }
        assertTrue("$expected; asked $asked; shown ${words()}", rig.shows(expected))
        if (example == "not_offered") {
            assertTrue(words().any { "Ask Dana to review the share limits" in it && "allow 4K" !in it })
        }
        assertTrue(sessions.isEmpty())
        if (number == "07-phone") {
            val words = words()
            val play = words.indexOfFirst { it == "Play" }
            val verdict = words.indexOfFirst { it.contains(expected) }
            val selection = words.indexOfFirst { it.contains("Subtitles") }
            val mark = words.indexOfFirst { it.contains("Mark watched") }
            assertTrue("Phone actions: $words", play >= 0 && verdict > play && selection > verdict && mark > selection)
        }
        keep("$number-" + if (light) "light" else "dark")
        if (!touch && example == "link_bound") {
            assertEquals("Play", rig.focused)
            rig.press(Key.DirectionRight)
            assertEquals("Play original", rig.focused)
            rig.press(Key.DirectionRight)
            assertEquals("Audio and subtitles", rig.focused)
            rig.press(Key.DirectionCenter)
            awaits("German")
            rig.pressBack()
            rig.focus("Play original")
            rig.press(Key.DirectionLeft)
            assertEquals("Play", rig.focused)
            rig.press(Key.DirectionRight)
            assertEquals("Play original", rig.focused)
            rig.press(Key.DirectionCenter)
            until("explicit original decision") { decisions.any { "force=original" in it } }
        }
    }

    @Test @Config(qualifiers = TABLET) fun limitsOriginalLight() =
        comparison("original", true, true, "04-a", "Fits your link")

    @Test @Config(qualifiers = TABLET) fun limitsOriginalDark() =
        comparison("original", true, false, "04-a", "Fits your link")

    @Test @Config(qualifiers = TABLET) fun limitsLimitedLight() =
        comparison("limited", true, true, "04-b", "Limited by Maya's Cinema")

    @Test @Config(qualifiers = TABLET) fun limitsLimitedDark() =
        comparison("limited", true, false, "04-b", "Limited by Maya's Cinema")

    @Test @Config(qualifiers = TABLET) fun limitsFittedLight() =
        comparison("link_bound", true, true, "04-c", "Play the original anyway")

    @Test @Config(qualifiers = TABLET) fun limitsFittedDark() =
        comparison("link_bound", true, false, "04-c", "Play the original anyway")

    @Test @Config(qualifiers = TABLET) fun limitsRefusedLight() =
        comparison("not_offered", true, true, "04-d", "Over Dana's limits")

    @Test @Config(qualifiers = TABLET) fun limitsRefusedDark() =
        comparison("not_offered", true, false, "04-d", "Over Dana's limits")

    @Test @Config(qualifiers = PHONE) fun limitsPhoneLight() =
        comparison("limited", true, true, "07-phone", "Limited by Maya's Cinema. Needs 12 Mb/s; your link has been 38 Mb/s.")

    @Test @Config(qualifiers = PHONE) fun limitsPhoneDark() =
        comparison("limited", true, false, "07-phone", "Limited by Maya's Cinema. Needs 12 Mb/s; your link has been 38 Mb/s.")

    @Test @Config(qualifiers = TV) fun limitsTvLight() =
        comparison("link_bound", false, true, "07-tv", "Play original")

    @Test @Config(qualifiers = TV) fun limitsTvDark() =
        comparison("link_bound", false, false, "07-tv", "Play original")

    // ---- Google TV ----

    @Test fun anEpisodePreviewsOnceAndPlayRechecksEvenWhenPreviewFails() {
        app()
        open("124", tab = true)
        awaits("The Crossing")
        awaits("Breakwater")
        listOf("Harbor Lights", "Resume", "Start over", "Mark watched", "More", "24 min left", "English · 5.1", "Off", "4K DVP8.1", "From Juniper", "Season 2").forEach { assertTrue("$it in ${words()}", rig.shows(it)) }
        listOf("Default", "Atmos", "Favorite", "can't").forEach { assertFalse(it, rig.shows(it)) }
        assertEquals("Resume", rig.focused)
        awaits("Couldn't check right now")
        assertEquals("preview has no Start", listOf("POST decision"), asked.filter { it.startsWith("POST") })
        assertTrue(sessions.isEmpty())
        keep("gtv-shared-title")
        rig.press(Key.Enter)
        until("Play asks for a fresh decision") { decisions.size == 2 && rig.shows("Juniper can't play this right now") }
        assertEquals(listOf("POST decision", "POST decision"), decisions)
        assertTrue("a failed decision cannot start", sessions.isEmpty())
        assertEquals("Try again", rig.focused)
        // Another try reads the page again; it does not start by itself.
        asked.clear()
        rig.press(Key.Enter)
        until("the page is whole again") { rig.shows("Resume") }
        awaits("Couldn't check right now")
        assertEquals(listOf("POST decision"), decisions)
        assertTrue(sessions.isEmpty())
    }

    @Test fun anEpisodeWhoseSeasonCannotBeReadIsStillHeadedByItsSeries() {
        app()
        open("131")
        awaits("Harbor Lights")
    }

    @Test fun anEpisodeNoServerNamesASeriesForIsHeadedByItsOwnName() {
        app()
        open("132")
        awaits("Flood")
        assertFalse(rig.shows("Harbor Lights"))
    }

    @Test fun chosenTracksAndVersionReachTheStart() {
        app()
        open("2")
        awaits("3 audio tracks")
        rig.tap("Audio")
        awaits("German")
        rig.tap("German")
        rig.pressBack()
        awaits("German · Stereo")
        until("selected audio is reflected in the preview") { decisions.lastOrNull() == "POST decision?audio=2" }
        assertTrue("a change of tracks does not start playback", sessions.isEmpty())
        val beforePlay = decisions.toList()
        rig.focus("Play"); rig.press(Key.Enter)
        until("the choice is asked for") { decisions.size > beforePlay.size }
        assertEquals(beforePlay + "POST decision?audio=2", decisions)
    }

    @Test fun markWatchedGoesToTheOtherServersRouteAndThePageAndTheSignalFollow() {
        app()
        open("1")
        awaits("Mark watched")
        awaits("Couldn't check right now")
        val before = vm.sharedWatchChanges.value
        asked.clear()
        rig.focus("Mark watched"); rig.press(Key.Enter)
        until("the page reads itself again") { rig.shows("Mark unwatched") }
        assertEquals("POST items/1/watched", asked.first())
        assertEquals(before + 1, vm.sharedWatchChanges.value)
        assertTrue("read after it was marked", asked.lastIndexOf("GET items/1") > asked.indexOf("POST items/1/watched"))
        assertFalse(rig.shows("Start over"))
        assertEquals("nothing of the viewer's own library was asked", emptyList<Any>(), rig.asked.filter { it.first in setOf("setWatched", "item", "annotations") })
    }

    @Test fun aShowPlaysTheEpisodeThatIsNextAndIsNotMarkedAsAWhole() {
        app()
        open("10")
        awaits("Resume")
        assertTrue(rig.shows("Season 1"))
        assertFalse(rig.shows("Mark watched"))
        assertFalse("a show has no files, which is not a fault", rig.shows("can't play"))
        assertEquals(emptyList<String>(), decisions)
    }

    @Test fun offlineFromACardShowsWhatTheCardKnewAndACoveredPageComesBack() {
        app()
        val key = card("1").id
        refusal = 503 to "sharing_source_unavailable"
        compose.runOnIdle { rig.nav.navigate("detail/$key") }
        awaits("Can't reach Juniper")
        assertTrue(rig.shows("The Long Tide"))
        assertEquals("Try again", rig.focused)
        listOf("Resume", "Start over", "Mark watched", "Subtitles").forEach { assertFalse(it, rig.shows(it)) }
        assertTrue(rig.shows("More"))
        refusal = null
        rig.press(Key.Enter)
        awaits("Resume")
        assertFalse(rig.shows("Can't reach Juniper"))
        assertEquals("Resume", rig.focused)
    }

    @Test fun offlineAfterTheProcessDiedIsAMessageThatStillNamesTheServer() {
        app()
        open("1")
        awaits("Resume")
        refusal = 503 to "sharing_source_unavailable"
        forget()
        restored.emulateSavedInstanceStateRestore()
        awaits("Can't reach Juniper")
        assertFalse(rig.shows("The Long Tide"))
        assertEquals("Try again", rig.focused)
        refusal = null
        rig.press(Key.Enter)
        awaits("The Long Tide")
        assertTrue(rig.shows("From Juniper"))
    }

    @Test fun anotherAccountIsNotToldWhatThePageWasAbout() {
        app()
        open("1")
        awaits("Resume")
        forget()
        AppViewModel::class.java.getDeclaredField("identityOrigin").apply { isAccessible = true }.set(vm, "https://elsewhere.test")
        asked.clear()
        restored.emulateSavedInstanceStateRestore()
        // The app starts the new account at Home; the page is not read for it.
        assertEquals("home", rig.nav.currentDestination?.route)
        assertFalse(rig.shows("Juniper"))
        assertEquals(emptyList<String>(), asked.toList())
    }

    @Test fun aTitleNothingKnowsAnyMoreSaysWhereToOpenIt() {
        app()
        open("1", cold = true)
        awaits("Open it again from its library")
        assertEquals("Go back", rig.focused)
        assertEquals("there is no server to ask", emptyList<String>(), asked.toList())
        rig.press(Key.Enter)
        assertEquals("home", rig.nav.currentDestination?.route)
    }

    @Test fun aTitleThatIsNoLongerSharedOffersOnlyTheWayBack() {
        app()
        val key = card("1").id
        refusal = 404 to "sharing_not_found"
        compose.runOnIdle { rig.nav.navigate("detail/$key") }
        awaits("no longer shared by Juniper")
        assertFalse(rig.shows("Try again"))
        rig.press(Key.Enter)
        assertEquals("home", rig.nav.currentDestination?.route)
    }

    @Test fun aTitleItsServerCannotPlayKeepsThePlaceAndCanStillBeMarked() {
        delivery = "unavailable"
        app()
        open("1", tab = true)
        awaits("Juniper can't play this right now")
        assertTrue(rig.shows("It may be offline or busy. Your place, 52 minutes in, is kept here."))
        assertEquals("Try again", rig.focused)
        assertTrue(rig.shows("Mark watched"))
        listOf("Resume", "Start over", "Subtitles", "min left").forEach { assertFalse(it, rig.shows(it)) }
        keep("gtv-shared-unavailable")
        delivery = "available"
        rig.press(Key.Enter)
        awaits("Resume")
    }

    @Test fun backReturnsToTheCardWithFocus() {
        app()
        val cards = listOf("2", "1", "124").map(::card)
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = Hubs(recently_added = cards), libraries = libraries()))
        rig.settle()
        rig.focus("The Long Tide")
        val card = rig.focused
        assertTrue(card, "The Long Tide" in card)
        rig.press(Key.Enter)
        awaits("Start over")
        rig.pressBack()
        rig.settle()
        assertEquals("home", rig.nav.currentDestination?.route)
        assertEquals(card, rig.focused)
    }

    @Test fun leavingThePlayerRefreshesThePageAndGivesFocusBack() {
        starts = true
        app()
        open("1")
        awaits("Resume")
        val before = vm.sharedWatchChanges.value
        rig.press(Key.Enter)
        until("the player asks for its session") { asked.any { "sessions" in it } }
        assertFalse("the page is under the player", rig.shows("Start over"))
        // The other server heard how far the viewer got.
        title("1").position = 5_640_000
        asked.clear()
        rig.pressBack()
        until("the page shows the new place") { rig.shows("30 min left") }
        assertTrue(vm.sharedWatchChanges.value > before)
        assertEquals("Resume", rig.focused)
        assertEquals("detail/{id}", rig.nav.currentDestination?.route)
        assertEquals("Resume starts at the place kept", 3_120.0, sessions.first(), 0.0)
        sessions.clear()
        rig.focus("Start over"); rig.press(Key.Enter)
        until("Start over asks for a session") { sessions.isNotEmpty() }
        assertEquals("Start over starts at the beginning", 0.0, sessions.first(), 0.0)
    }

    @Test fun stopDuringASlowStartGoesBackToThePage() {
        starts = true
        held = java.util.concurrent.CountDownLatch(1)
        app()
        open("1")
        awaits("Resume")
        val before = vm.sharedWatchChanges.value
        rig.press(Key.Enter)
        awaits("Starting on Juniper")
        assertEquals("Stop", rig.focused)
        rig.press(Key.DirectionCenter)
        awaits("Start over")
        assertEquals("Resume", rig.focused)
        assertFalse(rig.shows("Starting on Juniper"))
        held.countDown()
        until("the page reads the place again") { vm.sharedWatchChanges.value > before }
    }

    @Test fun aStartThatFailsOffersTryAgainAndCloseGoesBackToThePage() {
        starts = true
        app()
        open("1")
        awaits("Resume")
        val before = vm.sharedWatchChanges.value
        rig.press(Key.Enter)
        awaits("Juniper did not start this title")
        assertTrue(rig.shows("Your place is saved at 52:00. You can carry on when it is back."))
        assertEquals("Try again", rig.focused)
        sessions.clear()
        rig.press(Key.DirectionCenter)
        until("it asks again") { sessions.isNotEmpty() }
        assertEquals("from the same place", 3_120.0, sessions.first(), 0.0)
        until("and says so again") { rig.shows("Juniper is still not answering") && rig.focused == "Try again" }
        rig.press(Key.DirectionRight); rig.press(Key.DirectionCenter)
        awaits("Start over")
        assertEquals("Resume", rig.focused)
        until("the page reads the place again") { vm.sharedWatchChanges.value > before }
    }

    @Test fun resumeAndStartOverOnAFeaturedSharedTitleStartIt() {
        starts = true
        app()
        val featured = card("1").copy(watch = tv.plurx.app.data.Watch(3_120_000, 7_440_000, updated_at = 900))
        rig.home(vm, HomeState(loading = false, hubsLanded = true, libraries = libraries(), sharedContinue = mapOf("juniper" to listOf(featured))))
        rig.settle()
        for ((button, start) in listOf("Resume" to 3_120.0, "Start over" to 0.0)) {
            sessions.clear()
            rig.focus(button); rig.press(Key.Enter)
            until("$button asks for a session") { sessions.isNotEmpty() }
            assertEquals(button, start, sessions.first(), 0.0)
            // Back from the player is the title's page; back again is Home.
            rig.pressBack()
            until("the title page") { rig.shows("Mark watched") }
            rig.pressBack()
            until("Home") { rig.nav.currentDestination?.route == "home" && rig.shows(button) }
        }
    }

    /** Resume on Home, then Back before a slow server answered: the start does not wait for the next visit. */
    @Test fun aStartLeftBeforeThePageLoadedDoesNotStartLater() {
        starts = true
        held = java.util.concurrent.CountDownLatch(1)
        holdDetail = true
        app()
        val key = card("1").id
        rig.home(vm, HomeState(loading = false, hubsLanded = true, libraries = libraries()))
        rig.settle()
        compose.runOnIdle { vm.startSharedOnArrival(key, fromStart = false); rig.nav.navigate("detail/$key") }
        until("the page asks for the title") { asked.any { it.startsWith("GET items/1") } }
        rig.pressBack()
        until("Home") { rig.nav.currentDestination?.route == "home" }
        holdDetail = false
        held.countDown()
        compose.runOnIdle { rig.nav.navigate("detail/$key") }
        awaits("Start over")
        repeat(5) { rig.settle() }
        assertEquals(emptyList<Double>(), sessions.toList())
    }

    /** The companion's Select prepares; the viewer confirms on the screen that follows. */
    @Test fun aCompanionsSelectPreparesAndWaitsForTheViewer() {
        starts = true
        app()
        open("1")
        awaits("Resume")
        val navigation = RemoteRuntime.get(compose.activity).let { model -> model.javaClass.getDeclaredField("navigation").apply { isAccessible = true }.get(model) as RemoteNavigationCoordinator }
        fun select(name: String): RemoteOutcome {
            rig.focus(name)
            asked.clear()
            val effect = checkNotNull(navigation.deferred(RemoteAction("select"), navigation.context)) { "$name does not wait for the viewer" }
            val outcome = java.util.concurrent.atomic.AtomicReference<RemoteOutcome?>()
            kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.Main).launch { effect.run { true }.also { effect.didComplete(it); outcome.set(it) } }
            until("$name is prepared") { outcome.get() != null }
            return checkNotNull(outcome.get())
        }
        for (name in listOf("Start over", "Resume")) {
            assertEquals(name, RemoteOutcome.Applied, select(name))
            awaits("Ready to play")
            assertEquals(1, decisions.size)
            assertFalse("nothing starts by itself", asked.any { "sessions" in it })
            assertEquals("Play", rig.focused)
            rig.pressBack()
            awaits("Start over")
            assertEquals(name, rig.focused)
        }
    }

    // ---- phone and tablet ----

    @Test @Config(qualifiers = PHONE) fun onAPhone() {
        app(touch = true)
        open("124", tab = true)
        awaits("Low Water")
        listOf("Harbor Lights", "Resume S2 · E4 · 24 min left", "Start over", "Mark watched", "English 5.1 · Subtitles off · 4K DVP8.1", "From Juniper", "Season 2").forEach { assertTrue("$it in ${words()}", rig.shows(it)) }
        awaits("Couldn't check right now")
        assertEquals(listOf("POST decision"), decisions)
        assertTrue(sessions.isEmpty())
        keep("and-shared-title")
        rig.tap("Start over")
        until("Start over asks once more") { decisions.size == 2 }
    }

    @Test @Config(qualifiers = TABLET) fun onATablet() {
        app(touch = true)
        open("124", tab = true)
        awaits("Resume S2 · E4")
        listOf("Harbor Lights", "24 min left", "Start over", "Mark watched", "From Juniper").forEach { assertTrue("$it in ${words()}", rig.shows(it)) }
        awaits("Couldn't check right now")
        assertEquals(listOf("POST decision"), decisions)
        assertTrue(sessions.isEmpty())
        // The episode preview and the two independent catalogue reads can
        // finish in either order. Wait for the season strip before scrolling it.
        until("both seasons are listed") { rig.shows("Season 1") && rig.shows("Season 2") }
        compose.onNode(hasTestTag("encore-detail")).performScrollToNode(hasText("Season 2", substring = true))
        assertTrue(rig.shows("Season 1"))
        compose.onNode(hasTestTag("encore-detail")).performScrollToNode(hasText("Slack Tide", substring = true))
        keep("and-tab-shared-title")
    }

    /** What the process held about shared titles is gone, as after it died. */
    private fun forget() {
        process = Process()
        val token = Session.token; val origin = Session.origin
        SharedTitles.signOut(); Session.origin = origin; Session.token = token
        assertEquals(null, SharedItems.link(SharedItems.id(SharedTitles.reference("1"))))
    }
}

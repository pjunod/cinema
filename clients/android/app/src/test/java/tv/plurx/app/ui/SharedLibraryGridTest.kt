package tv.plurx.app.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performSemanticsAction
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
import kotlinx.serialization.json.Json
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
import tv.plurx.app.data.Library
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.data.Session
import tv.plurx.app.data.SharedLibraryRow
import tv.plurx.app.data.SharedTitles
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.remote.RemoteAction
import tv.plurx.app.remote.RemoteNavigationCoordinator
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.RemoteRuntime
import tv.plurx.app.ui.theme.PlurxTheme

private const val TV = "w960dp-h540dp-land-television-xhdpi-notouch"
private const val PHONE = "w412dp-h892dp-port-mdpi"
private const val TABLET = "sw800dp-w1280dp-h800dp-land-mdpi"

/** A library of another server on Encore's own library page, in the app's shell, over HTTP to a server made here. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = TV)
class SharedLibraryGridTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val restored = StateRestorationTester(compose)
    private lateinit var vm: AppViewModel

    /** What a process keeps for its pages; a new one starts with nothing. */
    private class Process : ViewModelStoreOwner { override val viewModelStore = ViewModelStore() }
    private var process = Process()

    // ---- the other server's library, as the viewer's own server passes it on ----

    private class Title(val id: Int, val title: String, val year: Int, val high: Boolean, @Volatile var watched: Boolean = false, @Volatile var position: Long = 0)

    private val names = ("Paper Lanterns 2021,Night Ferry 2022 -,Northfield 2020,Harbor Lights 2024,The Long Tide 2023 -,Blue Hour 2020,Sable 2019,Wintering 2019 -,Far Shore 2018," +
        "Copper Line 2018,Ember 2017 -,Halcyon 2017,Dry County 2016,Signal Fire 2016 -,Odd Hours 2015,Lantern Hill 2015,Salt Road 2026 -,The Quiet Mile 2026," +
        "Low Season 2025,Undertow 2025 -,Glasswork 2024,Meridian 2023,Slow River 2022,Night Shift 2021,Tidewater 2020 -,Overland 2019,The Ledger 2018").split(",")
    private val titles = (0 until 312).map { at ->
        val given = names.getOrNull(at)?.removeSuffix(" -")
        Title(at + 1, given?.dropLast(5) ?: "Film %03d".format(at + 1), given?.takeLast(4)?.toInt() ?: 2000, at < names.size && !names[at].endsWith("-"), watched = at == 4 || at == 11)
    }
    private fun title(name: String) = titles.first { it.title == name }

    /** What the server was asked, in order: "GET items?limit=60", "GET items/3". Pictures are left out. */
    private val asked = CopyOnWriteArrayList<String>()
    private val lists get() = asked.filter { it.startsWith("GET list") }
    @Volatile private var refusal: Pair<Int, String>? = null
    /** Holds every list back while set. */
    @Volatile private var held: java.util.concurrent.CountDownLatch? = null
    /** A source server from before sort, show and total. */
    @Volatile private var older = false
    /** Cursors from before this moment have expired. */
    @Volatile private var cursors = 0
    /** Whether the Libraries page has its card. The card reads the first page too, which would be counted with the grid's. */
    @Volatile private var shelved = false
    private var server: HttpServer? = null
    private val imports = "/api/v1/shared/imports/${SharedTitles.library.import_id}"
    private var comparison: Appearance? = null
    private val privilegedReads = CopyOnWriteArrayList<String>()
    private val row get() = SharedLibraryRow(SharedTitles.library, "Films", if (comparison == null) "Juniper" else "Maya's Cinema", "movie")

    private fun wire(title: Title, listed: Boolean) = buildJsonObject {
        put("source", "shared"); put("reference", Json.encodeToJsonElement(SharedTitles.reference("${title.id}"))); put("title", title.title); put("sort_title", title.title.lowercase().removePrefix("the ")); put("kind", "movie")
        put("genres", buildJsonArray { add("Drama") }); put("year", title.year)
        if (listed && !older) put("resolution", if (title.high) 2160 else 1080)
        if (listed && (title.watched || title.position > 0)) put("watch", buildJsonObject { put("position_ms", title.position); put("duration_ms", 6_000_000); put("watched", title.watched) })
        val art = "$imports/art/" + "p${title.id}-".padEnd(272, 'A')
        put("art", buildJsonArray { add(buildJsonObject { put("kind", "poster"); put("variant", "w300"); put("url", art) }) }); put("poster_url", art)
    }
    private fun watch(title: Title) = buildJsonObject { put("position_ms", title.position); put("duration_ms", 6_000_000); put("watched", title.watched); put("sequence", 4); put("updated_at_ms", 1_700_000_000_000) }

    /** The drawings' stand-in artwork. */
    private fun picture(name: String): ByteArray {
        val at = name.drop(1).substringBefore('-').toInt() - 1
        val tones = listOf("#25403B", "#2C3B57", "#3B3F2A", "#3B2F2C", "#40382C", "#2A4250", "#2F3452", "#3E2D48", "#4B2F2D", "#472A3A")
        val image = Bitmap.createBitmap(300, 450, Bitmap.Config.ARGB_8888)
        Canvas(image).run {
            drawColor(Color.parseColor(tones[at % tones.size]))
            drawCircle(190f, 12f, 150f, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.argb(22, 255, 255, 255) })
        }
        return ByteArrayOutputStream().also { image.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    private fun HttpExchange.reply(status: Int, body: ByteArray, type: String = "application/json") {
        responseHeaders.add("Content-Type", type); sendResponseHeaders(status, body.size.toLong()); responseBody.use { it.write(body) }
    }

    private fun kotlinx.serialization.json.JsonObjectBuilder.scope() {
        put("import_id", row.identity.import_id); put("server_id", row.identity.server_id); put("catalogue_epoch", row.identity.catalogue_epoch)
    }

    private fun answer(exchange: HttpExchange) {
        val path = exchange.requestURI.path
        if (path.startsWith("/api/v1/sharing/")) privilegedReads += path
        if (path.startsWith("$imports/art/")) return exchange.reply(200, picture(path.substringAfterLast('/')), "image/png")
        if (path == "/api/v1/shared/libraries") return exchange.reply(200, buildJsonObject {
            put("libraries", buildJsonArray { if (shelved) add(buildJsonObject { scope(); put("library_id", "7"); put("source_name", "Juniper"); put("availability", "unverified") }) })
        }.toString().toByteArray())
        if (path == "$imports/libraries") return exchange.reply(200, buildJsonObject {
            scope(); put("libraries", buildJsonArray { add(buildJsonObject { put("library_id", "7"); put("name", "Films"); put("kind", "movie"); put("anime", false) }) })
        }.toString().toByteArray())
        if (!path.startsWith(imports)) return exchange.reply(404, "{}".toByteArray())
        val body = exchange.requestBody.readBytes().decodeToString()
        val rest = path.removePrefix("$imports/")
        val query = exchange.requestURI.query.orEmpty().split("&").filter { "=" in it }.associate { it.substringBefore('=') to it.substringAfter('=') }
        val list = rest == "libraries/7/items"
        // Read before the request is seen to have been asked: a test that then expires the cursors means the next one.
        val cursors = cursors
        asked += "${exchange.requestMethod} " + if (list) "list " + query.filterKeys { it != "limit" }.filterValues { it.isNotEmpty() }.toSortedMap().entries.joinToString("&") { "${it.key}=${it.value.substringBefore('@')}" } else rest
        if (list) held?.await()
        refusal?.let { (status, code) -> return exchange.reply(status, """{"code":"$code","message":"No"}""".toByteArray()) }
        if (list) {
            val show = query["show"] ?: "all"
            val all = titles.filter { it.title.contains(query["q"].orEmpty(), ignoreCase = true) }.let { if (query["sort"] == "year") it.sortedByDescending(Title::year) else it }
            val cursor = query["cursor"]?.split("@")
            if (cursor != null && cursor[1].toInt() < cursors) return exchange.reply(410, """{"code":"sharing_cursor_expired","message":"No"}""".toByteArray())
            val from = cursor?.get(0)?.toInt() ?: 0
            val watching = show == "watched" || show == "inprogress"
            val page = when (show) {
                "watched" -> all.filter { it.watched }
                "inprogress" -> all.filter { it.position > 0 }
                "unwatched" -> all.drop(from).take(60).filter { !it.watched && it.position == 0L }
                else -> all.drop(from).take(60)
            }
            return exchange.reply(200, buildJsonObject {
                put("items", buildJsonArray { page.forEach { add(wire(it, true)) } })
                if (!watching) {
                    if (from + 60 < all.size) put("next_cursor", "${from + 60}@$cursors")
                    put("catalogue_revision", 1); put("scope_generation", 1); put("catalogue_generation", 1)
                }
                if (from == 0 && show == "all" && !older) put("total", all.size)
                if (from == 0) put("sorts", buildJsonArray { if (!watching) if (older) add("title") else listOf("title", "added", "year", "resolution").forEach { add(it) } })
            }.toString().toByteArray())
        }
        val parts = rest.split("/")
        val wanted = titles.first { "${it.id}" == parts[1] }
        val answer = if (parts.size == 2) buildJsonObject {
            put("item", wire(wanted, false)); put("files", buildJsonArray { }); if (wanted.watched || wanted.position > 0) put("watch", watch(wanted)); put("delivery_status", "available"); put("lifecycle_generation", 5)
        } else { wanted.watched = "true" in body; wanted.position = 0; buildJsonObject { put("updated", 1); put("watch", watch(wanted)) } }
        exchange.reply(200, answer.toString().toByteArray())
    }

    // ---- the app around it ----

    @OptIn(ExperimentalComposeUiApi::class)
    private fun app(touch: Boolean = false, presentation: LibraryPresentation = LibraryPresentation.Grid, layout: ViewerLayout = ViewerLayout.Encore, page: String? = sharedLibraryRoute(row)) {
        shelved = page == null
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
        vm.setLibraryPresentation(presentation)
        InstrumentationRegistry.getInstrumentation().setInTouchMode(touch)
        restored.setContent {
            val input = LocalInputModeManager.current
            if (!touch) SideEffect { input.requestInputMode(InputMode.Keyboard) }
            rig.nav = rememberNavController()
            PlurxTheme(ThemeId.Marquee, comparison ?: Appearance.Dark) {
                Surface(color = MaterialTheme.colorScheme.background) {
                    CompositionLocalProvider(LocalViewModelStoreOwner provides process) { MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = rig.nav) }
                }
            }
        }
        rig.settle()
        rig.home(vm, HomeState(loading = false, hubsLanded = true, libraries = (1..3L).map { Library(id = it, name = "Films $it", kind = "movie") }))
        AppViewModel::class.java.getDeclaredField("_features").apply { isAccessible = true }.let {
            @Suppress("UNCHECKED_CAST")
            val features = it.get(vm) as MutableStateFlow<tv.plurx.app.data.Features>
            features.value = features.value.copy(live_tv = true, shared_libraries = true)
        }
        rig.settle()
        page?.let {
            compose.runOnIdle { rig.nav.navigate("libraries") }
            rig.settle()
            compose.runOnIdle { rig.nav.navigate(it) }
            rig.settle()
        }
        asked.removeAll { "libraries" in it }
    }

    /** The page, once its first titles are there. */
    private fun library(touch: Boolean = false) { app(touch); awaits("Paper Lanterns") }

    @After fun stop() {
        held?.countDown()
        (server?.executor as? java.util.concurrent.ExecutorService)?.shutdownNow()
        server?.stop(0); SharedTitles.signOut()
    }

    private fun awaits(text: String) = until(text) { rig.shows(text) }
    private fun until(what: String, condition: () -> Boolean) =
        try { compose.waitUntil(UI_WAIT_MS) { rig.settle(); condition() } } catch (late: Throwable) { throw AssertionError("$what; asked $asked; focused ${rig.focused}", late) }

    private fun grid() = compose.onNode(hasScrollToIndexAction() and androidx.compose.ui.test.hasAnyDescendant(hasTestTag("poster-artwork")), useUnmergedTree = true)
    private fun scrollTo(index: Int) { grid().performScrollToIndex(index); rig.settle() }
    private fun count(text: String) = compose.onAllNodes(hasText(text) and hasClickAction()).fetchSemanticsNodes().size
    /** Nothing stands after the titles. */
    private fun healthy() = listOf("Load more", "Refresh list", "Try again", "Couldn't load").none { rig.shows(it) }
    /** Reads the whole list, as scrolling through it does. */
    private fun toTheEnd() = listOf(59, 119, 179, 239, 299, 311).forEach { at ->
        until("title ${at + 1}") { runCatching { scrollTo(at) }.isSuccess && rig.shows("Film %03d".format(at + 1)) }
    }
    private fun ticks() = compose.onAllNodes(hasTestTag("poster-watched"), useUnmergedTree = true).fetchSemanticsNodes().size
    private fun opens(text: String) = compose.onAllNodes(hasText(text) and hasClickAction()).fetchSemanticsNodes().isNotEmpty()

    /** Set PLURX_SHARED_CAPTURE_DIR to keep a picture of the whole screen. */
    private fun keep(name: String) = System.getenv("PLURX_SHARED_CAPTURE_DIR")?.let { dir ->
        repeat(12) { Thread.sleep(150); rig.settle() }
        val root = compose.activity.window.decorView
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888).also { root.draw(Canvas(it)) }
        File(dir, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    private fun limitedGrid(mode: Appearance) {
        comparison = mode
        library(touch = true)
        // No C6 projection on this receiver. Exercise the normal navigation scope.
        // The authorized assignment already names the server. A header alone
        // cannot satisfy this check: the actual title card must carry it.
        compose.onNode(hasClickAction() and hasText("Paper Lanterns") and hasText(row.sourceName)).assertExists()
        assertEquals(listOf("GET list "), lists)
        assertFalse(rig.shows("Up to 1080p · 20 Mb/s on this share"))
        assertFalse(rig.shows("4K → 1080p"))
        keep("05-" + mode.name.lowercase())
        assertTrue("Catalogue must not consult sharing management: $privilegedReads", privilegedReads.isEmpty())
    }

    @Test @Config(qualifiers = TABLET) fun limitsGridLight() = limitedGrid(Appearance.Light)
    @Test @Config(qualifiers = TABLET) fun limitsGridDark() = limitedGrid(Appearance.Dark)

    // ---- Google TV ----

    @Test fun itIsTheLibraryPageWithTheOtherServerNamed() {
        library()
        until("the first poster has focus") { "Paper Lanterns" in rig.focused }
        assertTrue(rig.shows("312 movies"))
        // Screen 05 uses the assignment name as a pill and the same text
        // under the title. Check each separately, not a substring anywhere.
        compose.onNode(hasText(row.sourceName) and !hasClickAction()).assertExists()
        compose.onNode(hasClickAction() and hasText("Paper Lanterns") and hasText(row.sourceName)).assertExists()
        assertTrue(rig.shows("4K"))
        rig.press(Key.DirectionUp)
        rig.focus("Find a title")
        assertEquals(listOf("Sort Title", "Show All", "View Grid"), (1..3).map { rig.press(Key.DirectionRight); rig.focused })
        rig.press(Key.DirectionRight)
        assertEquals("no Files", "View Grid", rig.focused)
        assertEquals("the first page is enough for the first screen", listOf("GET list "), lists)
        rig.focus("Paper Lanterns")
        rig.press(Key.DirectionDown); rig.press(Key.DirectionRight, 2)
        keep("gtv-shared-library")
    }

    @Test fun sortAndShowAreAskedOfTheServerAndDecideWhatTheLineSays() {
        library()
        rig.tap("Sort")
        listOf("Recently added", "Year", "Resolution").forEach { assertTrue(it, rig.shows(it)) }
        assertFalse("only what the server offers", rig.shows("Date recorded"))
        rig.tap("Year")
        until("sorted there") { "GET list sort=year" in lists }
        awaits("Salt Road")
        assertTrue(rig.shows("312 movies"))
        rig.tap("Show"); rig.tap("Unwatched")
        until("filtered there") { "GET list show=unwatched&sort=year" in lists }
        assertFalse("a count is of the whole list only", rig.shows("movies"))
        assertTrue(opens("Year"))
        rig.tap("Show"); rig.tap("Watched")
        until("its history") { lists.any { "show=watched" in it } && rig.shows("Halcyon") }
        assertFalse("a watch list has its own order", rig.shows("Sort"))
        assertFalse(rig.shows("Paper Lanterns"))
        rig.tap("Show"); rig.tap("Everything")
        awaits("312 movies")
        assertTrue("Sort is as it was left", opens("Year"))
    }

    @Test fun theCountStaysWhileTheListIsReadOn() {
        library()
        scrollTo(59)
        until("the next page") { lists.size > 1 }
        assertEquals("GET list cursor=60", lists[1])
        assertTrue(rig.shows("312 movies"))
        // A place part-way is not the end: nothing else was read.
        assertTrue("$lists", lists.size <= 3)
    }

    @Test fun anOlderServerHasOneOrderAndNoCount() {
        older = true
        library()
        assertTrue(rig.shows("Sort"))
        assertFalse("nothing to open", opens("Sort"))
        assertTrue(rig.shows("From Juniper"))
        assertFalse(rig.shows("movies"))
        assertFalse("no badge is guessed", rig.shows("4K"))
        rig.focus("Find a title"); rig.press(Key.DirectionRight)
        assertEquals("Show All", rig.focused)
    }

    @Test fun anUnwatchedPageThatIsEmptyIsNotTheEnd() {
        titles.take(300).forEach { it.watched = true }
        library()
        rig.tap("Show"); rig.tap("Unwatched")
        awaits("Film 301")
        assertEquals(6, lists.count { "show=unwatched" in it })
        assertFalse(rig.shows("Nothing left"))
    }

    @Test fun nothingLeftToWatchOffersTheWholeLibrary() {
        titles.forEach { it.watched = true }
        library()
        rig.tap("Show"); rig.tap("Unwatched")
        awaits("Nothing left to watch here")
        assertEquals("only once the list has ended", 6, lists.count { "show=unwatched" in it })
        assertTrue(rig.shows("You have watched everything in Films."))
        until("the way on has focus") { rig.focused == "Show all" }
        keep("gtv-shared-states-empty")
        rig.press(Key.Enter)
        until("back on the first poster") { "Paper Lanterns" in rig.focused }
        assertTrue(rig.shows("312 movies"))
    }

    @Test fun whileItLoadsThePostersHaveTheirPlaces() {
        held = java.util.concurrent.CountDownLatch(1)
        app()
        awaits("Loading Films")
        assertTrue(rig.shows("From Juniper"))
        keep("gtv-shared-states-loading")
        held?.countDown()
        until("the first poster takes focus") { "Paper Lanterns" in rig.focused }
        assertFalse(rig.shows("Loading Films"))
    }

    @Test fun anotherServerThatIsAwayIsNamedAndCanBeTriedAgain() {
        refusal = 503 to "sharing_source_unavailable"
        app()
        awaits("Can't reach Juniper")
        until("Try again has focus") { rig.focused == "Try again" }
        keep("gtv-shared-states-offline")
        refusal = null
        rig.press(Key.Enter)
        until("the first poster takes focus") { "Paper Lanterns" in rig.focused }
    }

    @Test fun aServerThatGoesAwayPartWayKeepsWhatWasRead() {
        library()
        refusal = 503 to "sharing_source_unavailable"
        scrollTo(59)
        awaits("Can't reach Juniper")
        assertTrue(rig.shows("Film 060"))
        val tried = lists.size
        scrollTo(40); scrollTo(59)
        assertEquals("not asked again by scrolling", tried, lists.size)
        assertTrue(rig.shows("Couldn't load the rest of Films"))
        assertTrue("the count is still the library's", rig.shows("312 movies"))
        assertEquals("said once", 1, count("Try again"))
        rig.focus("Film 060")
        rig.press(Key.DirectionDown)
        assertEquals("Try again", rig.focused)
        rig.press(Key.Enter)
        until("still away") { lists.size > tried && rig.shows("Can't reach Juniper") }
        assertEquals("Try again", rig.focused)
        keep("gtv-shared-library-stopped")
        refusal = null
        rig.press(Key.Enter)
        until("the next titles take focus") { "Film 061" in rig.focused }
        assertTrue(healthy())
    }

    @Test fun rowsThatStopPartWayGoOnFromTryAgain() {
        app(presentation = LibraryPresentation.Rows)
        until("rows") { lists.isNotEmpty() && rig.shows("loaded") }
        assertTrue(healthy())
        refusal = 503 to "sharing_source_unavailable"
        val rows = compose.onAllNodes(hasScrollToIndexAction()).onFirst()
        until("the end of what was read") { rows.performScrollToIndex(rows.fetchSemanticsNode().config[androidx.compose.ui.semantics.SemanticsProperties.CollectionInfo].rowCount.coerceAtLeast(1) - 1); rig.shows("Try again") }
        assertEquals(1, count("Try again"))
        rig.focus("Try again")
        refusal = null
        rig.press(Key.Enter)
        until("a title takes focus") { "Film" in rig.focused }
        assertFalse(rig.shows("Try again"))
    }

    @Test fun aListThatEndsHasNothingAfterItsLastTitle() {
        library()
        toTheEnd()
        assertTrue(healthy())
        rig.focus("Film 312")
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, "Film 312" in rig.focused)
        keep("gtv-shared-library-end")
        rig.press(Key.DirectionUp)
        assertTrue(rig.focused, "Film 30" in rig.focused)
    }

    @Test fun aCursorThatExpiredBehindAFilmIsReplacedInPlace() {
        library()
        scrollTo(50)
        until("the second page") { "GET list cursor=60" in lists }
        cursors = 1
        asked.clear()
        // Asked for is not yet drawn: the row exists once the second page's titles are in the grid.
        until("the second page's titles") { runCatching { scrollTo(115) }.isSuccess }
        rig.focus("Film 116")
        until("read over, then on") { "GET list cursor=120" in lists.drop(1) }
        assertEquals("the old cursor, then the list from its start", listOf("GET list cursor=120", "GET list ", "GET list cursor=60", "GET list cursor=120"), lists)
        assertTrue("under the poster in focus", "Film 116" in rig.focused)
        until("the third page's titles") { runCatching { scrollTo(130) }.isSuccess }
        assertFalse(rig.shows("Couldn't load"))
        assertTrue(rig.shows("312 movies"))
    }

    @Test fun aTitleMarkedOnItsPageComesBackMarkedInItsPlace() {
        library()
        rig.tap("Sort"); rig.tap("Year")
        awaits("Salt Road")
        scrollTo(30)
        rig.focus("Film 040")
        val card = rig.focused
        val before = ticks()
        rig.press(Key.Enter)
        awaits("Mark watched")
        rig.focus("Mark watched"); rig.press(Key.Enter)
        awaits("Mark unwatched")
        asked.clear()
        rig.pressBack()
        until("its card has the tick") { ticks() == before + 1 }
        until("and focus") { rig.focused.contains("Film 040") }
        assertTrue(card.contains("Film 040"))
        assertTrue(opens("Year"))
        assertEquals("the list was not read again", emptyList<String>(), lists)
    }

    @Test fun aPlaceStoredAfterTheReturnReachesTheCard() {
        library()
        until("arrived") { "Paper Lanterns" in rig.focused }
        rig.press(Key.Enter)
        awaits("Mark watched")
        rig.pressBack()
        until("back") { "Paper Lanterns" in rig.focused }
        val before = ticks()
        // The player's last position is stored once its page has gone.
        title("Paper Lanterns").watched = true
        @Suppress("UNCHECKED_CAST")
        val signal = AppViewModel::class.java.getDeclaredField("_sharedWatchChanges").apply { isAccessible = true }.get(vm) as MutableStateFlow<Long>
        asked.clear()
        signal.value++
        until("the tick") { ticks() == before + 1 }
        assertEquals(listOf("GET items/1"), asked.toList())
        assertTrue("Paper Lanterns" in rig.focused)
    }

    @Test fun afterTheProcessDiedThePageOpensAsItWasSet() {
        library()
        rig.tap("Sort"); rig.tap("Year")
        awaits("Salt Road")
        rig.focus("Overland")
        process = Process()
        val token = Session.token; val origin = Session.origin
        SharedTitles.signOut(); Session.origin = origin; Session.token = token
        asked.clear()
        restored.emulateSavedInstanceStateRestore()
        until("the same poster") { "Overland" in rig.focused }
        assertEquals("GET list sort=year", lists.first())
        assertTrue(rig.shows("From Juniper"))
    }

    @Test fun aSearchIsAskedOfTheServer() {
        library()
        rig.tap("Find a title")
        rig.type("ferry")
        until("asked") { "GET list q=ferry" in lists && !rig.shows("Paper Lanterns") }
        // The list is empty between the question and its answer.
        awaits("Night Ferry")
        awaits("1 movie")
        rig.type("zz")
        awaits("No matching titles")
        assertTrue("focus stays in the field", rig.typing)
    }

    @Test fun rowsReadOnlyAsFarAsTheyAreSeen() {
        app(presentation = LibraryPresentation.Rows)
        awaits("From Juniper")
        until("rows") { lists.isNotEmpty() && rig.shows("loaded") }
        assertTrue("$lists", lists.size < 6)
        assertTrue(compose.onAllNodes(hasTestTag("library-group-index")).fetchSemanticsNodes().isEmpty())
    }

    // ---- the ways in ----

    private val route get() = rig.nav.currentDestination?.route
    /** Words only the old screen has. */
    private fun oldScreen() = rig.shows("Refresh Shared libraries") || rig.shows("Libraries shared with your account")

    @Test fun itsCardOpensItAndBackReturnsToTheCard() {
        app(page = null)
        compose.runOnIdle { rig.nav.navigate("libraries") }
        awaits("From Juniper")
        rig.press(Key.DirectionRight, 3)
        until("its card has focus") { "Films, 312 movies" in rig.focused || "From Juniper" in rig.focused }
        val card = rig.focused
        rig.press(Key.Enter)
        until("the grid") { route == SHARED_LIBRARY_ROUTE && "Paper Lanterns" in rig.focused }
        rig.pressBack()
        until("the card again") { route == "libraries" && rig.focused == card }
    }

    @Test fun theCompanionOpensItFromItsCard() {
        app(page = null)
        compose.runOnIdle { rig.nav.navigate("libraries") }
        awaits("From Juniper")
        rig.press(Key.DirectionRight, 3)
        until("its card has focus") { remote.focusedControl == "shared-library:" + row.identity }
        assertEquals(RemoteOutcome.Applied, compose.runOnIdle { remote.dispatch(RemoteAction("select"), remote.context) })
        until("the grid") { route == SHARED_LIBRARY_ROUTE }
    }

    @Test fun theOldPageLeftOnTheStackIsTheLibrariesPageInEncore() {
        app(page = "shared-libraries")
        until("Encore's page") { route == "libraries" }
        assertFalse(oldScreen())
        assertTrue(runCatching { rig.nav.getBackStackEntry("shared-libraries") }.isFailure)
    }

    @Test fun andSoItIsAfterAChangeOfLayoutAndARestore() {
        app(layout = ViewerLayout.Marquee, page = "shared-libraries")
        awaits("Libraries shared with your account")
        compose.runOnIdle { vm.setLayout(ViewerLayout.Encore) }
        until("Encore's page") { route == "libraries" && !oldScreen() }
        restored.emulateSavedInstanceStateRestore()
        rig.settle()
        assertEquals("libraries", route)
        assertFalse(oldScreen())
    }

    @Test fun settingsLeadsToTheLibrariesPage() {
        app(page = "sharing-settings")
        awaits("Shared libraries")
        rig.tap("Shared libraries · Browse by Source")
        until("Encore's page") { route == "libraries" }
        assertFalse(oldScreen())
    }

    @Test fun theOtherLayoutsKeepTheirScreen() {
        app(layout = ViewerLayout.Marquee, page = "shared-libraries")
        awaits("Libraries shared with your account")
        assertEquals("shared-libraries", route)
        compose.runOnIdle { rig.nav.navigate("sharing-settings") }
        rig.settle()
        rig.tap("Shared libraries · Browse by Source")
        until("their screen") { route == "shared-libraries" && oldScreen() }
    }

    @Test fun anEncoreLibraryLeftOpenBecomesTheirScreen() {
        library()
        compose.runOnIdle { vm.setLayout(ViewerLayout.Marquee) }
        // Their screen opens at the same library, as Home's shared rows and shortcuts do.
        until("their screen") { rig.shows("Find a title") }
    }

    // ---- the companion remote ----

    private val remote get() = RemoteRuntime.get(compose.activity).let { model -> model.javaClass.getDeclaredField("navigation").apply { isAccessible = true }.get(model) as RemoteNavigationCoordinator }

    /** Moves the companion to [key], which the page has to bring on screen, and selects it. */
    private fun select(key: String) {
        compose.runOnIdle { remote.restoreFocus(remote.scope, key); remote.realize?.invoke(key) }
        until("$key has focus") { remote.focusedControl == key && remote.requestedFocus == null }
        val outcome = compose.runOnIdle { remote.dispatch(RemoteAction("select"), remote.context) }
        assertEquals(RemoteOutcome.Applied, outcome)
        rig.settle()
    }

    @Test fun theCompanionOpensATitleByItsReference() {
        library()
        until("arrived") { "Paper Lanterns" in rig.focused }
        select("shared-item:" + SharedTitles.reference("40"))
        awaits("Mark watched")
        assertTrue(rig.shows("Film 040"))
        assertEquals("detail/{id}", rig.nav.currentDestination?.route)
    }

    @Test fun theCompanionReadsMore() {
        library()
        until("arrived") { "Paper Lanterns" in rig.focused }
        // Reading on by itself is stopped by a failure; the control goes on from there.
        refusal = 503 to "sharing_source_unavailable"
        scrollTo(59)
        awaits("Can't reach Juniper")
        refusal = null
        asked.clear()
        assertFalse("not before it is asked for", rig.shows("Refresh list"))
        select("shared:more")
        until("the next titles take focus") { "Film 061" in rig.focused }
        assertEquals("GET list cursor=60", lists.first())
    }

    @Test fun theCompanionRefreshesTheList() {
        library()
        until("arrived") { "Paper Lanterns" in rig.focused }
        title("Night Ferry").watched = true
        val before = ticks()
        asked.clear()
        select("shared:refresh")
        until("read again from its start") { "GET list " in lists && ticks() == before + 1 && "Paper Lanterns" in rig.focused }
    }

    private fun move(direction: String) {
        val outcome = compose.runOnIdle { remote.dispatch(RemoteAction("navigate", buildJsonObject { put("direction", direction) }), remote.context) }
        assertEquals(RemoteOutcome.Applied, outcome)
        rig.settle()
    }

    @Test fun theCompanionGoesOnPastTheLastTitle() {
        library()
        until("arrived") { "Paper Lanterns" in rig.focused }
        held = java.util.concurrent.CountDownLatch(1)
        scrollTo(59)
        rig.focus("Film 060")
        var pressed = 0
        compose.runOnIdle { remote.onPhysicalInput = { pressed++ } }
        move("down")
        assertTrue("focus waits on a title", "Film 060" in rig.focused)
        assertTrue("and nothing is drawn for it", healthy())
        held?.countDown(); held = null
        until("the next title") { "Film 061" in rig.focused && remote.requestedFocus == null }
        assertEquals("shared-item:" + SharedTitles.reference("61"), remote.focusedControl)
        assertEquals("the companion did it, not the viewer", 0, pressed)
        assertTrue(healthy())
    }

    @Test fun theCompanionFindsTryAgainWhereThePageFailed() {
        library()
        until("arrived") { "Paper Lanterns" in rig.focused }
        held = java.util.concurrent.CountDownLatch(1)
        scrollTo(59)
        rig.focus("Film 060")
        move("down")
        refusal = 503 to "sharing_source_unavailable"
        held?.countDown(); held = null
        until("Try again") { rig.focused == "Try again" && remote.focusedControl == "shared:more" }
        move("up")
        assertTrue(rig.focused, "Film 0" in rig.focused)
    }

    @Test fun theCompanionsRefreshIsThereOnlyWhileItIsOnIt() {
        library()
        toTheEnd()
        rig.focus("Film 312")
        move("down")
        until("asked for") { rig.focused == "Refresh list" && remote.focusedControl == "shared:refresh" }
        move("up")
        until("back on a title") { "Film 3" in rig.focused }
        assertTrue(healthy())
        rig.focus("Film 312")
        move("down")
        until("asked for again") { rig.focused == "Refresh list" && remote.requestedFocus == null }
        asked.clear()
        assertEquals(RemoteOutcome.Applied, compose.runOnIdle { remote.dispatch(RemoteAction("select"), remote.context) })
        until("read again") { "GET list " in lists && "Paper Lanterns" in rig.focused }
        assertTrue(healthy())
    }

    // ---- phone and tablet ----

    private fun stopsAndGoesOnByTouch() {
        library(touch = true)
        assertTrue(healthy())
        refusal = 503 to "sharing_source_unavailable"
        scrollTo(59)
        until("the page failed") { runCatching { scrollTo(60) }.isSuccess && rig.shows("Couldn't load the rest of Films") }
        assertEquals(1, count("Try again"))
        keep(if (compose.activity.resources.configuration.smallestScreenWidthDp < 600) "and-shared-library-stopped" else "and-tab-shared-library-stopped")
        refusal = null
        rig.tap("Try again")
        toTheEnd()
        assertTrue(healthy())
    }

    @Test @Config(qualifiers = PHONE) fun aPhoneGoesOnFromWhereItStopped() = stopsAndGoesOnByTouch()

    @Test @Config(qualifiers = TABLET) fun aTabletGoesOnFromWhereItStopped() = stopsAndGoesOnByTouch()

    @Test @Config(qualifiers = PHONE) fun onAPhone() {
        title("Paper Lanterns").position = 2_700_000
        library(touch = true)
        listOf("312 movies", "From Juniper", "Sort:", "Show:", "View:").forEach { assertTrue(it, rig.shows(it)) }
        assertTrue("no letters", compose.onAllNodes(hasTestTag("library-scrubber")).fetchSemanticsNodes().isEmpty())
        keep("and-shared-library")
        scrollTo(45)
        compose.onAllNodes(hasText("Film 046", substring = true) and hasClickAction()).onFirst().performSemanticsAction(SemanticsActions.OnClick)
        awaits("Mark watched")
        rig.tap("Mark watched")
        awaits("Mark unwatched")
        rig.pressBack()
        awaits("Film 046")
        until("the tick") { ticks() == 1 }
    }

    @Test @Config(qualifiers = PHONE) fun onAPhoneWhoseOtherServerIsAway() {
        refusal = 503 to "sharing_source_unavailable"
        app(touch = true)
        awaits("Can't reach Juniper")
        keep("and-shared-library-offline")
        refusal = null
        rig.tap("Try again")
        awaits("Paper Lanterns")
    }

    @Test @Config(qualifiers = TABLET) fun onATablet() {
        library(touch = true)
        listOf("312 movies", "From Juniper", "Sort:", "Show:", "View:").forEach { assertTrue(it, rig.shows(it)) }
        keep("and-tab-shared-library")
    }

    @Test fun theRouteCarriesTheWholeLibrary() {
        val odd = SharedLibraryRow(SharedTitles.library, "Films & more / 4K?", "", "movie")
        val uri = android.net.Uri.parse("app://" + sharedLibraryRoute(odd))
        val arguments = Bundle().apply {
            listOf("import", "server", "epoch", "library").forEachIndexed { at, name -> putString(name, uri.pathSegments[at]) }
            listOf("name", "from", "kind").forEach { putString(it, uri.getQueryParameter(it)) }
        }
        assertEquals(odd, sharedLibraryOf(arguments))
    }
}

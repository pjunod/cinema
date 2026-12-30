package tv.plurx.app.livetv

import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performSemanticsAction
import androidx.test.platform.app.InstrumentationRegistry
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.Collections
import kotlin.concurrent.thread
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.AfterClass
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.TelevisionRemote
import tv.plurx.app.TelevisionSurface
import tv.plurx.app.data.Session
import tv.plurx.app.data.SettingsStore

/**
 * Focus on the way into, around and out of Live TV's full screen on a
 * television, on the shipped screen with real remote keys. Loopback only: the
 * fixture tunes a channel whose live playlist never lists a segment, so the
 * screen is playing and no picture is needed.
 */
class LiveTvFullscreenFocusTest {
    @get:Rule val compose = createComposeRule()
    private val remote = TelevisionRemote(compose)
    private val context get() = InstrumentationRegistry.getInstrumentation().targetContext
    private var previousToken: String? = null
    private val stations = listOf("one" to "News", "two" to "Films", "three" to "Sport")
    private val hour = 3_600L
    private val slot = (System.currentTimeMillis() / 1000).let { it - it % 1_800 }

    @Before fun start() {
        remote.connect()
        previousToken = Session.token
        Session.token = "live-tv-focus-fixture"
        answers = ::answer
    }

    @After fun stop() {
        InstrumentationRegistry.getInstrumentation().runOnMainSync { LiveTvPlayer.get(context).stop(clearProfile = true) }
        runBlocking { SettingsStore(context).saveLiveTvView(LiveTvBrowseView.List.storage) }
        Session.token = previousToken
    }

    /**
     * One server for the class. The Live TV player outlives a test, and its
     * next load first releases the last session: against a closed server that
     * fails, and the next test opens on an error instead of a lineup.
     */
    companion object {
        private val unexpected = Collections.synchronizedList(mutableListOf<String>())
        @Volatile private var answers: (Socket) -> Unit = {}
        private val server = ServerSocket(0, 16, InetAddress.getByName("127.0.0.1")).also { server ->
            thread(isDaemon = true) {
                while (!server.isClosed) {
                    val socket = runCatching { server.accept() }.getOrNull() ?: break
                    thread(isDaemon = true) { runCatching { socket.use(answers) } }
                }
            }
        }

        @AfterClass @JvmStatic fun closeServer() = server.close()
    }

    private fun channel(id: String): String {
        val index = stations.indexOfFirst { it.first == id }
        return """{"id":"$id","guide_number":"${index + 1}.1","guide_name":"${stations[index].second}","support":"ready"}"""
    }

    /** Two-hour programmes, starting an hour before the window, across twelve hours. */
    private fun programmes(name: String) = (-1..5).joinToString(",") { offset ->
        val start = slot - hour + offset * 2 * hour
        """{"start":$start,"end":${start + 2 * hour},"title":"$name $offset"}"""
    }

    private fun answer(socket: Socket) {
        socket.soTimeout = 3_000
        val input = socket.getInputStream().bufferedReader()
        val request = input.readLine() ?: return
        var length = 0
        while (true) {
            val line = input.readLine()?.takeIf { it.isNotEmpty() } ?: break
            if (line.startsWith("Content-Length:", true)) length = line.substringAfter(':').trim().toInt()
        }
        repeat(length) { input.read() }
        val path = request.split(' ')[1].substringBefore('?')
        var type = "application/json"
        val body = when {
            path == "/api/v1/live-tv/channels" -> """{"freshness":"fresh","channels":[${stations.joinToString(",") { channel(it.first) }}]}"""
            path == "/api/v1/live-tv/guide" -> """{"source":"fixture","freshness":"fresh","age_seconds":0,
                "window":{"start":${slot - 3 * hour},"end":${slot + 11 * hour}},"matched_channels":3,"lineup_channels":3,
                "channels":[${stations.withIndex().joinToString(",") { (i, it) -> """{"id":"${it.first}","guide_number":"${i + 1}.1","programmes":[${programmes(it.second)}]}""" }}]}"""
            path.endsWith("/sessions") -> """{"session_id":"fixture-live","playlist_url":"/api/v1/live-tv/sessions/fixture-live/master.m3u8",
                "live":true,"channel":${channel(path.split('/')[5])}}"""
            path.endsWith(".m3u8") -> { type = "application/vnd.apple.mpegurl"; "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:60\n#EXT-X-MEDIA-SEQUENCE:0\n" }
            path.endsWith("/status") -> """{"state":"active"}"""
            path.startsWith("/api/v1/live-tv/sessions/") || path.contains("log") -> "{}"
            else -> { unexpected += request; "{}" }
        }.toByteArray()
        socket.getOutputStream().apply {
            write("HTTP/1.1 200 OK\r\nContent-Type: $type\r\nContent-Length: ${body.size}\r\nConnection: close\r\n\r\n".toByteArray())
            write(body); flush()
        }
    }

    private fun buttons(text: String) = compose.onAllNodes(hasText(text, substring = true) and hasClickAction())
    private fun shown(text: String) = buttons(text).fetchSemanticsNodes(atLeastOneRootRequired = false).isNotEmpty()
    private fun rest(target: SemanticsNodeInteraction) { target.performSemanticsAction(SemanticsActions.RequestFocus); remote.settle() }

    /** Live TV with 1.1 News playing, the On now list on screen and focus on it. */
    private fun watchNews() {
        compose.setContent { TelevisionSurface { LiveTvScreen("http://127.0.0.1:${server.localPort}") {} } }
        remote.awaitFocus("Live TV arrives on its first channel") { it.contains("1.1 · News") }
        remote.select()
        compose.waitUntil(10_000) { shown("■ Stop") }
        remote.settle()
    }

    private fun openGuidePage() {
        rest(buttons("Guide").onFirst())
        remote.select()
        compose.waitUntil(5_000) { shown("Films 0") }
    }

    private fun assertInFullscreen() = compose.waitUntil(5_000) { shown("Previous channel") || shown("Next channel") }

    private fun returnToGuidePage() {
        // The system delivers Back asynchronously. Wait for the first press to
        // hide the controls before sending the one that leaves full screen.
        remote.back()
        compose.waitUntil(5_000) { !shown("Previous channel") && !shown("Next channel") }
        assertFalse("one Back should keep the picture fullscreen", shown("■ Stop"))
        compose.onNode(isFocused()).assertExists("the fullscreen picture must hold focus with the controls hidden")
        remote.back()
        compose.waitUntil(5_000) { shown("Films 0") }
    }

    @Test fun backFromFullScreenReturnsToTheGuideCellLastUsed() {
        watchNews()
        openGuidePage()
        // The watched channel's own header opens full screen.
        rest(buttons("1.1").onLast())
        val left = remote.focused()
        remote.select()
        assertInFullscreen()
        returnToGuidePage()
        remote.awaitFocus("Back from full screen returns to $left") { it == left }
    }

    @Test fun backFromFullScreenReturnsToTheGuideWhenItWasOpenedFromThePicture() {
        watchNews()
        openGuidePage()
        rest(buttons("Films 0").onFirst())
        remote.awaitFocus("a programme is focused") { it.contains("Films 0") }
        rest(buttons("Select · Fullscreen").fetchSemanticsNodes().let { if (it.isEmpty()) compose.onAllNodes(hasClickAction())[pictureIndex()] else buttons("Select · Fullscreen").onFirst() })
        remote.select()
        assertInFullscreen()
        returnToGuidePage()
        remote.awaitFocus("Back from full screen returns to the programme last used") { it.contains("Films 0") }
    }

    /** The picture is the one unlabelled press target on the page. */
    private fun pictureIndex(): Int = compose.onAllNodes(hasClickAction()).fetchSemanticsNodes()
        .indexOfFirst { it.config.getOrElse(androidx.compose.ui.semantics.SemanticsProperties.Text) { emptyList() }.isEmpty() }

    @Test fun closingMoreInFullScreenReturnsToMore() {
        watchNews()
        remote.select()
        assertInFullscreen()
        remote.awaitFocus("full screen arrives on Guide") { it == "Guide" }
        rest(buttons("More").onFirst())
        remote.select()
        compose.waitUntil(5_000) { shown("Leave Live TV") }
        remote.back()
        compose.waitUntil(5_000) { !shown("Leave Live TV") }
        remote.settle()
        remote.awaitFocus("closing More returns to More") { it == "More" }
    }

    /** The watch pane's own Guide button, not the toolbar's tab. */
    private fun openFullscreenGuide() {
        watchNews()
        rest(buttons("Guide").onLast())
        remote.select()
        assertInFullscreen()
        compose.waitUntil(5_000) { shown("Films 0") }
    }

    @Test fun openingStraightIntoTheGuideFocusesTheWatchedChannelsProgramme() {
        openFullscreenGuide()
        remote.awaitFocus("the full-screen guide arrives on what is on now") { it.contains("News 0") }
    }

    @Test fun openingStraightIntoTheGuideReturnsToTheCellLastUsedOnThePage() {
        watchNews()
        openGuidePage()
        rest(buttons("Films 0").onFirst())
        remote.awaitFocus("a programme is focused") { it.contains("Films 0") }
        rest(buttons("On now").onFirst())
        remote.select()
        compose.waitUntil(5_000) { !shown("Films 1") }
        rest(buttons("Guide").onLast())
        remote.select()
        assertInFullscreen()
        remote.awaitFocus("the full-screen guide arrives on the programme last used") { it.contains("Films 0") }
    }

    @Test fun theFullScreenGuidesCloseAndPagingAreReachableWithTheArrows() {
        openFullscreenGuide()
        rest(buttons("News 0").onFirst())
        remote.up()
        remote.awaitFocus("Up from the first row reaches the paging above it") { it == "Now" }
        remote.left()
        remote.awaitFocus("Left reaches Earlier") { it == "‹" }
        remote.right(); remote.right()
        remote.awaitFocus("Right reaches Later") { it == "›" }
        remote.down()
        remote.awaitFocus("Down returns to the programme") { it.contains("News 0") }
        remote.up(); remote.up()
        remote.awaitFocus("Up from the paging reaches Close") { it == "Close" }
        remote.down()
        remote.awaitFocus("Down from Close returns to the paging") { it == "Now" }
        remote.right(); remote.right()
        remote.awaitFocus("Close is where the walk ends") { it == "Close" }
        remote.select()
        compose.waitUntil(5_000) { !shown("Films 0") }
        remote.awaitFocus("closing the guide returns to Guide") { it == "Guide" }
        assertEquals("unanswered requests", emptyList<String>(), unexpected.filterNot { it.contains("/dvr/") })
    }
}

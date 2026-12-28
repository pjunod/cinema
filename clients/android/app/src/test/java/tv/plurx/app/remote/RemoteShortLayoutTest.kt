package tv.plurx.app.remote

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

/**
 * The real remote in short windows: nothing written lies over anything else
 * or leaves the window, every control is a 48 dp target clear of the others
 * and of the cameras and bars, and each button sends what it says. With
 * PLURX_SCREENSHOT_DIR set each case is also written there as a PNG.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
class RemoteShortLayoutTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val out: File? = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)?.also { it.mkdirs() }

    /** What the remote shows. */
    private enum class Screen { Playing, Live, Idle, NotControlling, Waiting, NoScreen, Unpaired, Tracks, Text }

    private data class Case(
        val name: String,
        val screen: Screen,
        val marquee: Boolean = true,
        val light: Boolean = false,
        val fontScale: Float = 1f,
        /** A camera's (or a bar's) inset, in dp: left, top, right, bottom. */
        val insets: List<Int> = listOf(0, 0, 0, 0),
    )

    private var shown by mutableStateOf<Case?>(null)
    private var remote = FakeRemote()

    private fun check(case: Case) {
        remote = FakeRemote().apply { show(case.screen) }
        if (shown == null) {
            shown = case
            compose.setContent { shown?.let { key(it) { Remote(it) } } }
        } else shown = case
        compose.mainClock.advanceTimeBy(600)
        compose.waitForIdle()
        out?.let { dir ->
            val root = compose.activity.window.decorView
            val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(android.graphics.Canvas(image))
            File(dir, "remote-${case.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        assertNothingOverlaps(case.name)
        assertTargets(case)
        expected(case.screen).forEach { label ->
            assertTrue("${case.name}: no \"$label\"", compose.onAllNodes(SemanticsMatcher("says $label") { node ->
                node.config.getOrNull(SemanticsProperties.ContentDescription)?.contains(label) == true ||
                    node.config.getOrNull(SemanticsProperties.Text)?.any { it.text == label } == true
            }, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty())
        }
    }

    private val grid = listOf("Back 10 seconds", "Forward 10 seconds", "Back", "Home", "Subtitles", "More remote actions")
    private val pad = listOf("Up", "Down", "Left", "Right", "Select")
    private fun expected(screen: Screen) = when (screen) {
        Screen.Playing -> grid + pad + listOf("Pause", "Dune: Part Two", "Playing on Living room TV", "1:01:40", "2:46:00")
        Screen.Live -> grid + pad + listOf("Play", "BBC One")
        Screen.Idle -> grid + pad + listOf("Play", "Continue Watching: Dune", "Living room TV")
        Screen.NotControlling -> grid + listOf("Take over", "Pixel 9 is controlling this screen.")
        Screen.Waiting -> grid + pad + listOf("Waiting for safe TV focus")
        Screen.NoScreen -> listOf("Close", "Living room TV", "Bedroom · Offline", "Den · In use")
        Screen.Unpaired -> listOf("Close", "Choose another screen", "Scan TV QR", "Request pairing")
        Screen.Tracks -> grid + listOf("Off", "English (SDH)", "Audio", "English 5.1")
        Screen.Text -> grid + listOf("Text for TV search", "Send", "Show the pad")
    }

    private fun words() = compose.onAllNodes(
        SemanticsMatcher("has words") {
            it.config.getOrNull(SemanticsProperties.Text) != null || it.config.getOrNull(SemanticsProperties.ContentDescription) != null
        },
        useUnmergedTree = true,
    ).fetchSemanticsNodes().filter { it.children.isEmpty() && it.layoutInfo.isPlaced }.mapNotNull { node ->
        val text = node.config.getOrNull(SemanticsProperties.Text)?.joinToString()
            ?: node.config.getOrNull(SemanticsProperties.ContentDescription)!!.joinToString()
        if (text.isEmpty()) return@mapNotNull null
        visible(node)?.let { text to it }
    }

    // Unclipped, unlike boundsInRoot, so what leaves the window is seen; a
    // scrolling list shows only what lies in its box.
    private fun visible(node: SemanticsNode): Rect? {
        val bounds = Rect(node.positionInRoot, androidx.compose.ui.geometry.Size(node.size.width.toFloat(), node.size.height.toFloat()))
        var parent = node.parent
        while (parent != null) {
            if (parent.config.getOrNull(SemanticsProperties.TestTag) == RemoteScrollTag) {
                val box = parent.boundsInRoot
                return bounds.intersect(box).takeIf { it.width > 0 && it.height > 0 }
            }
            parent = parent.parent
        }
        return bounds
    }

    private fun assertNothingOverlaps(name: String) {
        val root = compose.activity.window.decorView
        val window = Rect(0f, 0f, root.width.toFloat(), root.height.toFloat())
        val nodes = words()
        assertTrue("$name drew nothing", nodes.size > 3)
        nodes.forEachIndexed { i, (label, bounds) ->
            assertTrue("$name: \"$label\" $bounds leaves the window $window", bounds.left >= 0 && bounds.top >= 0 && bounds.right <= window.right && bounds.bottom <= window.bottom)
            nodes.drop(i + 1).forEach { (other, otherBounds) ->
                assertTrue("$name: \"$label\" $bounds overlaps \"$other\" $otherBounds", !bounds.overlaps(otherBounds))
            }
        }
    }

    private fun assertTargets(case: Case) {
        val density = compose.activity.resources.displayMetrics.density
        val root = compose.activity.window.decorView
        val (left, top, right, bottom) = case.insets.map { it * density }
        val safe = Rect(left, top, root.width - right, root.height - bottom)
        val targets = compose.onAllNodes(SemanticsMatcher("is tappable") { it.config.getOrNull(SemanticsActions.OnClick) != null })
            .fetchSemanticsNodes().mapNotNull { node ->
                val label = node.config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString()
                    ?: node.config.getOrNull(SemanticsProperties.Text)?.joinToString()
                    ?: node.children.firstNotNullOfOrNull { it.config.getOrNull(SemanticsProperties.Text)?.joinToString() }
                // A list's rows past its box are reached by scrolling it.
                visible(node)?.let { label to node.touchBoundsInRoot }
            }
        assertTrue("${case.name} has no controls", targets.size >= 3)
        // Compose grows a small target's touch area to 48 dp, so the size alone
        // always passes. Two grown areas that meet are the failure: the
        // controls are too close for both to have 48 dp.
        targets.forEachIndexed { i, (label, touch) ->
            assertTrue("${case.name}: $label is $touch", touch.width >= 48 * density - 1 && touch.height >= 48 * density - 1)
            assertTrue("${case.name}: $label $touch is under a camera or bar, outside $safe",
                touch.left >= safe.left - 1 && touch.top >= safe.top - 1 && touch.right <= safe.right + 1 && touch.bottom <= safe.bottom + 1)
            targets.drop(i + 1).forEach { (other, otherTouch) ->
                val shared = touch.intersect(otherTouch)
                assertTrue("${case.name}: $label $touch and $other $otherTouch share a touch area", shared.width <= 1.5f || shared.height <= 1.5f)
            }
        }
    }

    @androidx.compose.runtime.Composable
    private fun Remote(case: Case) {
        val (left, top, right, bottom) = case.insets
        CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, case.fontScale)) {
            PlurxTheme(if (case.marquee) ThemeId.Marquee else ThemeId.Classic, if (case.light) Appearance.Light else Appearance.Dark) {
                Surface(color = MaterialTheme.colorScheme.background) {
                    RemoteCompanion(remote, WindowInsets(left.dp, top.dp, right.dp, bottom.dp))
                }
            }
        }
    }

    // A Razr Ultra's cover screen: 1272 x 1080 px.
    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun clamshellCover() {
        check(Case("cover-playing-marquee", Screen.Playing))
        check(Case("cover-playing-standard", Screen.Playing, marquee = false))
        check(Case("cover-playing-light", Screen.Playing, marquee = false, light = true))
        check(Case("cover-live", Screen.Live))
        check(Case("cover-idle", Screen.Idle))
        check(Case("cover-not-controlling", Screen.NotControlling))
        check(Case("cover-waiting", Screen.Waiting))
        check(Case("cover-no-screen", Screen.NoScreen))
        check(Case("cover-unpaired", Screen.Unpaired))
        check(Case("cover-tracks", Screen.Tracks))
        check(Case("cover-text", Screen.Text, marquee = false))
    }

    // Cameras in a corner: the window reports them as an inset at that side.
    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun clamshellCoverWithCameras() {
        check(Case("cover-camera-playing", Screen.Playing, insets = listOf(56, 0, 0, 0)))
        check(Case("cover-camera-bottom-playing", Screen.Playing, insets = listOf(0, 0, 0, 48)))
        check(Case("cover-camera-tracks", Screen.Tracks, marquee = false, insets = listOf(56, 0, 0, 0)))
        check(Case("cover-camera-no-screen", Screen.NoScreen, insets = listOf(56, 0, 0, 0)))
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun clamshellCoverLargeText() {
        check(Case("cover-large-playing", Screen.Playing, fontScale = 2f))
        check(Case("cover-large-playing-standard", Screen.Playing, marquee = false, fontScale = 2f))
        check(Case("cover-large-idle", Screen.Idle, fontScale = 2f))
        check(Case("cover-large-not-controlling", Screen.NotControlling, fontScale = 2f))
        check(Case("cover-large-tracks", Screen.Tracks, fontScale = 2f))
        check(Case("cover-large-text", Screen.Text, fontScale = 2f))
        check(Case("cover-large-no-screen", Screen.NoScreen, fontScale = 2f))
        check(Case("cover-large-camera-playing", Screen.Playing, fontScale = 2f, insets = listOf(56, 0, 0, 0)))
    }

    // The top half of a phone's split screen, under its status bar.
    @Test
    @Config(qualifiers = "w411dp-h420dp-port-xxhdpi")
    fun splitScreen() {
        check(Case("split-playing", Screen.Playing, insets = listOf(0, 24, 0, 0)))
        check(Case("split-playing-standard", Screen.Playing, marquee = false, insets = listOf(0, 24, 0, 0)))
        check(Case("split-tracks", Screen.Tracks, insets = listOf(0, 24, 0, 0)))
        check(Case("split-large-playing", Screen.Playing, fontScale = 2f, insets = listOf(0, 24, 0, 0)))
        check(Case("split-large-text", Screen.Text, fontScale = 2f, insets = listOf(0, 24, 0, 0)))
    }

    private fun setRemote() {
        compose.setContent {
            PlurxTheme(ThemeId.Marquee, Appearance.Dark) {
                Surface { RemoteCompanion(remote, WindowInsets(0.dp)) }
            }
        }
        compose.waitForIdle()
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun eachButtonSendsWhatItSays() {
        remote = FakeRemote().apply { show(Screen.Playing) }
        setRemote()
        fun sends(label: String, type: String, vararg fields: Pair<String, Any>) {
            remote.sent.clear()
            compose.onNodeWithContentDescription(label, useUnmergedTree = true).performClick()
            compose.waitForIdle()
            assertEquals(label, listOf(action(type, *fields)), remote.sent)
        }
        sends("Back 10 seconds", "seek_relative", "seconds" to -10)
        sends("Pause", "set_playing", "playing" to false)
        sends("Forward 10 seconds", "seek_relative", "seconds" to 10)
        sends("Back", "back")
        sends("Home", "home")
        sends("Subtitles", "open_tracks", "kind" to "subtitles")
        sends("Select", "select")
        // A press holds and repeats in the model; TalkBack's click sends once.
        remote.sent.clear()
        compose.onNodeWithContentDescription("Up").performClick()
        compose.waitForIdle()
        assertEquals(listOf("hold up", "stop"), remote.holds)
        compose.onNodeWithContentDescription("Left").performSemanticsAction(SemanticsActions.OnClick)
        assertEquals(listOf(action("navigate", "direction" to "left")), remote.sent)

        // The menu: Stop, the other track kinds, another screen, Close.
        fun menu(item: String) {
            compose.onNodeWithContentDescription("More remote actions", useUnmergedTree = true).performClick()
            compose.waitForIdle()
            compose.onNodeWithText(item).performClick()
            compose.waitForIdle()
        }
        remote.sent.clear()
        menu("Stop")
        menu("Choose audio")
        assertEquals(listOf(action("stop"), action("open_tracks", "kind" to "audio")), remote.sent)
        menu("Choose another screen")
        assertEquals(1, remote.closed)
        menu("Close")
        assertEquals(1, remote.released)
        assertEquals(false, remote.remotePresented)
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun statesThatStandInForThePadLeadSomewhere() {
        remote = FakeRemote().apply { show(Screen.NotControlling) }
        setRemote()
        compose.onNodeWithText("Take over").performClick()
        assertEquals(listOf(true), remote.acquired)
        compose.onNodeWithContentDescription("Back").assertIsNotEnabled()

        remote.show(Screen.Tracks)
        compose.waitForIdle()
        compose.onNodeWithText("English (SDH)").performClick()
        assertEquals(listOf(action("choose_track", "kind" to "subtitles", "option_id" to "s-en")), remote.sent)

        remote.sent.clear()
        remote.show(Screen.Text)
        compose.waitForIdle()
        compose.onNodeWithText("Text for TV search").performTextInput("dune")
        compose.onNodeWithText("Send").performClick()
        assertEquals(listOf(action("text_replace", "text_nonce" to TextNonce, "text" to "dune")), remote.sent)
        // Back to the pad until the TV asks again; the menu offers the field meanwhile.
        compose.onNodeWithText("Show the pad").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Up").fetchSemanticsNode()
        compose.onNodeWithContentDescription("More remote actions", useUnmergedTree = true).performClick()
        compose.onNodeWithText("Type text for the TV").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Send").fetchSemanticsNode()
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun foldingKeepsTheTvAndWhatWasTyped() {
        remote = FakeRemote().apply { show(Screen.Text) }
        var size by mutableStateOf(DpSize(462.dp, 393.dp))
        var open by mutableStateOf(true)
        compose.setContent {
            PlurxTheme(ThemeId.Marquee, Appearance.Dark) {
                Surface { if (open) Box(Modifier.requiredSize(size)) { RemoteCompanion(remote, WindowInsets(0.dp)) } }
            }
        }
        compose.onNodeWithText("Text for TV search").performTextInput("dune")
        compose.onNodeWithText("Show the pad").fetchSemanticsNode()
        // Opened: the tall column. Closed again: the cover. The controller stays.
        size = DpSize(408.dp, 997.dp)
        compose.waitForIdle()
        compose.onNodeWithText("Send search text").fetchSemanticsNode()
        compose.onNodeWithText("dune").fetchSemanticsNode()
        size = DpSize(462.dp, 393.dp)
        compose.waitForIdle()
        compose.onNodeWithText("Show the pad").fetchSemanticsNode()
        compose.onNodeWithText("dune").fetchSemanticsNode()
        assertEquals("a layout swap closed the controller", 0, remote.closed)
        // Leaving the remote still closes it.
        open = false
        compose.waitForIdle()
        assertEquals(1, remote.closed)
    }

    @Test
    @Config(qualifiers = "w411dp-h891dp-port-xxhdpi")
    fun aPhoneKeepsTheColumn() {
        remote = FakeRemote().apply { show(Screen.Playing) }
        setRemote()
        compose.onNodeWithText("Cinema remote").fetchSemanticsNode()
        compose.onNodeWithText("−10 s").performClick()
        compose.onNodeWithText("Choose subtitles").performClick()
        compose.onNodeWithText("Stop").performClick()
        assertEquals(listOf(action("seek_relative", "seconds" to -10), action("open_tracks", "kind" to "subtitles"), action("stop")), remote.sent)
    }

    private fun action(type: String, vararg fields: Pair<String, Any>) = RemoteAction(type, buildJsonObject {
        fields.forEach { (key, value) -> when (value) { is Int -> put(key, value); is Boolean -> put(key, value); else -> put(key, value.toString()) } }
    })
}

private const val TextNonce = "0b6f7a52-3c1e-4a8e-9d2f-5b7c8e9f0a1b"

/** The model's surface with recorded calls instead of a network. */
private class FakeRemote : RemoteCompanionModel {
    override var status by mutableStateOf("2 screens found.")
    override var devices by mutableStateOf(listOf<RemoteDevice>())
    override var unavailableNodes by mutableStateOf(listOf<String>())
    override var selected by mutableStateOf<RemoteDevice?>(null)
    override var state by mutableStateOf<JsonObject?>(null)
    override var control by mutableStateOf<RemoteControl?>(null)
    override var controlling by mutableStateOf(true)
    override var controlledByOther by mutableStateOf(false)
    override var isPaired by mutableStateOf(true)
    override var commandStatus by mutableStateOf("TV accepted the action.")
    override val scannedPairing: Pair<String, String>? = null
    override val scanRevision = 0L
    override var remotePresented = true
    val sent = mutableListOf<RemoteAction>()
    val holds = mutableListOf<String>()
    val acquired = mutableListOf<Boolean>()
    var closed = 0
    var released = 0

    private val tv = RemoteDevice("tv", "Living room TV", "android_tv", RemoteTarget("node", "1b4e28ba-2fa1-11d2-883f-0016d3cca427", "2b4e28ba-2fa1-11d2-883f-0016d3cca427"), true, false)

    fun show(screen: Any) {
        val name = screen.toString()
        selected = tv; isPaired = true; controlling = true; controlledByOther = false; control = null
        val all = listOf("navigate", "select", "back", "home", "stop", "set_playing", "seek_relative", "seek_absolute", "open_tracks", "choose_track", "text_replace")
        val film = playback("Dune: Part Two", 3_700_000, 9_960_000)
        state = when (name) {
            "Playing" -> state(all, "playback", "Pause", film)
            "Live" -> state(listOf("navigate", "select", "back", "set_playing", "stop", "open_tracks", "choose_track"), "playback", null, playback("BBC One", 0, 0, playing = false))
            "Idle" -> state(listOf("navigate", "select", "back", "home"), "home", "Continue Watching: Dune", null)
            "NotControlling" -> state(all, "playback", null, film).also {
                controlling = false; controlledByOther = true; control = RemoteControl("3b4e28ba-2fa1-11d2-883f-0016d3cca427", "4b4e28ba-2fa1-11d2-883f-0016d3cca427", "Pixel 9")
            }
            "Waiting" -> null
            "Tracks" -> state(all, "tracks", "Subtitles", film)
            "Text" -> state(all - "home", "search", "Search", null, nonce = TextNonce)
            else -> null
        }
        if (name == "NoScreen") {
            selected = null
            devices = listOf(tv, RemoteDevice("b", "Bedroom", "android_tv", null, false, false), RemoteDevice("d", "Den", "android_tv", tv.target, true, true))
        }
        if (name == "Unpaired") isPaired = false
    }

    private fun playback(title: String, position: Long, duration: Long, playing: Boolean = true) = buildJsonObject {
        put("title", title); put("playing", playing); put("position_ms", position); put("duration_ms", duration)
        put("tracks", JsonArray(listOf(
            track("subtitles", "s-off", "Off"), track("subtitles", "s-en", "English (SDH)"), track("audio", "a-en", "English 5.1"),
        )))
    }

    private fun track(kind: String, id: String, label: String) = buildJsonObject { put("kind", kind); put("option_id", id); put("label", label) }

    private fun state(capabilities: List<String>, route: String, focused: String?, playback: JsonObject?, nonce: String? = null) = buildJsonObject {
        put("context_revision", 1); put("focus_revision", 1); put("route", route)
        put("capabilities", JsonArray(capabilities.map(::JsonPrimitive)))
        put("focused_label", focused?.let(::JsonPrimitive) ?: JsonNull)
        put("text_nonce", nonce?.let(::JsonPrimitive) ?: JsonNull)
        put("playback", playback ?: JsonNull)
    }

    override fun select(device: RemoteDevice) { selected = device }
    override fun closeController(preserveScan: Boolean) { closed++ }
    override fun releaseControl() { released++ }
    override fun acquire(takeover: Boolean) { acquired += takeover }
    override fun pair(code: String, challengeId: String?) {}
    override fun beginQrScan(): RemoteClientModel.ScanTicket? = null
    override fun finishQrScan(ticket: RemoteClientModel.ScanTicket, payload: String) = false
    override fun supports(action: String) = state?.get("capabilities")?.let { it as JsonArray }?.any { (it as JsonPrimitive).content == action } == true
    override fun send(action: RemoteAction) { sent += action }
    override fun beginHolding(direction: String) { holds += "hold $direction" }
    override fun stopHolding() { holds += "stop" }
}

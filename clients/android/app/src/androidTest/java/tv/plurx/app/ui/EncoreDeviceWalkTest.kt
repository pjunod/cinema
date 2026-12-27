package tv.plurx.app.ui

import android.app.Application
import android.app.Instrumentation
import android.app.UiAutomation
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import androidx.compose.ui.semantics.Role
import androidx.lifecycle.Lifecycle
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import tv.plurx.app.MainActivity
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.player.isTelevision
import tv.plurx.app.remote.RemoteAction
import tv.plurx.app.remote.RemoteNavigationCoordinator
import tv.plurx.app.remote.RemoteRuntime
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Walks Encore on the device in hand and records what a viewer would see: the
 * installed app's own activity, real key events on a television (real taps on
 * a phone), a screenshot and a line of `walk.log` after every step. The app is
 * signed in to [EncoreWalkFixture], a synthetic server on the device itself.
 *
 * Skipped unless asked, so ordinary instrumented runs, CI's included, never
 * run it. Build with `-PplurxIsolatedBudgetProbe=true`, so that it runs in
 * `tv.plurx.app.capabilityprobe` beside the viewer's own app, and pass
 * - `-e encoreWalk true` to run it;
 * - `-e encoreWalkPlayer true` to also play the bundled silent clip. Without
 *   it the walk never opens a play control and the fixture refuses to play;
 * - `-e encoreWalkRehearseTv true` to rehearse the television path on a phone
 *   emulator.
 *
 * It asserts only what the navigation contract fixes (ENCORE-DESIGN-CONTRACT.md
 * §4.2): the activity survives, Back from a tab's first page reaches the pill
 * and then Home, and a title page gives focus back to the card that opened it.
 * The rest is recorded. Results are in the app's external files directory,
 * under `encore-walk/`; stored preferences are put back at the end.
 */
class EncoreDeviceWalkTest {
    private val instrumentation: Instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context get() = instrumentation.targetContext
    private val arguments = InstrumentationRegistry.getArguments()
    private val mayPlay = arguments.getString("encoreWalkPlayer") == "true"
    // Without the flag, connecting would switch off the device's own accessibility services.
    private val automation by lazy { instrumentation.getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES) }

    private val output by lazy { File(context.getExternalFilesDir(null), "encore-walk").apply { deleteRecursively(); mkdirs() } }
    private val writer = Executors.newSingleThreadExecutor()
    private val started = SystemClock.elapsedRealtime()
    private val broken = mutableListOf<String>()
    private var steps = 0
    private var skipped = 0
    private lateinit var activity: MainActivity

    private class ActivityEnded(message: String) : AssertionError(message)

    @Test fun walk() {
        assumeTrue("asked for with -e encoreWalk true", arguments.getString("encoreWalk") == "true")
        assumeTrue("runs only beside the viewer's app, never in it", context.packageName.endsWith(".capabilityprobe"))
        // The app's own start-up writes land before its state is taken.
        SystemClock.sleep(1_500)
        val stored = WalkStoredState(context)
        File(output, "preferences-before.txt").writeText(stored.before)
        val rehearsal = if (arguments.getString("encoreWalkRehearseTv") == "true") TelevisionRehearsal(context.applicationContext as Application) else null
        try {
            EncoreWalkFixture(mayPlay).use { fixture ->
                stored.clearSettings()
                runBlocking {
                    SettingsStore(context).run {
                        saveOrigin(fixture.origin, EncoreWalkFixture.INSTANCE_ID)
                        saveSession(fixture.origin, EncoreWalkFixture.TOKEN, EncoreWalkFixture.USERNAME, EncoreWalkFixture.USER_ID)
                        saveViewerPreferences(ViewerPreferences(theme = ThemeId.Marquee, appearance = Appearance.Dark, layout = ViewerLayout.Encore,
                            autoplayNext = false, nearbySignIn = false))
                    }
                }
                // A television is never in touch mode; a phone rehearsing one starts there.
                if (rehearsal != null || isTelevision(context)) instrumentation.setInTouchMode(false)
                ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                    scenario.onActivity { activity = it }
                    val television = isTelevision(activity)
                    note("form: ${if (television) "television" else "touch"}${if (rehearsal != null) " (rehearsed)" else ""}, " +
                        "leanback feature ${context.packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK)}, player step $mayPlay")
                    waitFor(20_000) { screen().nodes.any { "plurx-home-ready" in it.tags } || screen().nodes.any { it.label.contains("Glass Horizon") } }
                    try {
                        if (television) televisionWalk() else touchWalk()
                    } catch (ended: ActivityEnded) {
                        broken += ended.message!!
                        note("STOPPED ${ended.message}")
                    }
                    note("not in the fixture: ${fixture.unanswered.joinToString().ifEmpty { "nothing asked for" }}")
                }
            }
        } finally {
            rehearsal?.close()
            // The closed activity's last writes land first.
            SystemClock.sleep(1_000)
            stored.restore()
            val after = stored.describe()
            File(output, "preferences-after.txt").writeText(after)
            if (after != stored.before) broken += "stored preferences differ from what the walk found"
            note("preferences restored: ${after == stored.before}")
            note("RESULT steps=$steps skipped=$skipped failed=${broken.size}")
            writer.shutdown()
            writer.awaitTermination(60, TimeUnit.SECONDS)
        }
        assertEquals("the walk completed, but:\n" + broken.joinToString("\n"), 0, broken.size)
    }

    /* The television's walk, in the order of the acceptance list. */

    private fun televisionWalk() {
        section("home") {
            step("home-arrival", "none")
            press("home-down-1", KeyEvent.KEYCODE_DPAD_DOWN)
            press("home-down-2", KeyEvent.KEYCODE_DPAD_DOWN)
            press("home-right-1", KeyEvent.KEYCODE_DPAD_RIGHT)
            press("home-right-2", KeyEvent.KEYCODE_DPAD_RIGHT)
            climbToPill("home")
        }
        section("pill") {
            toPillTab("Home")
            repeat(6) { if (focus()?.label != "Settings") press("pill-right-${it + 1}", KeyEvent.KEYCODE_DPAD_RIGHT) }
            repeat(6) { if (focus()?.label != "Home") press("pill-left-${it + 1}", KeyEvent.KEYCODE_DPAD_LEFT) }
        }
        section("movies") {
            val root = openTab("Movies") ?: return@section
            press("movies-down-1", KeyEvent.KEYCODE_DPAD_DOWN)
            press("movies-down-2", KeyEvent.KEYCODE_DPAD_DOWN)
            openCardAndReturn("movies", root) { page -> pageDown("title", page) }
            if (moveTo("movies-to-sort", towards = KeyEvent.KEYCODE_DPAD_UP) { it.label.startsWith("Sort") }) {
                select("movies-sort-open")
                press("movies-sort-back", KeyEvent.KEYCODE_BACK)
            }
        }
        section("shows") {
            val root = openTab("Shows") ?: return@section
            openCardAndReturn("shows", root) { page ->
                val episode = { node: WalkNode -> EncoreWalkFixture.EPISODES.any { it in node.label } && node.role != Role.Tab }
                if (screen().find(episode) == null && moveTo("show-to-season") { it.label.contains("Season 1") }) select("show-season-open")
                if (moveTo("show-to-episode", accept = episode)) {
                    press("show-episode-right", KeyEvent.KEYCODE_DPAD_RIGHT)
                    val season = scope()
                    select("episode-open")
                    backTo("episode-back", season)
                }
                backTo("show-season-back", page)
            }
        }
        section("tracks") {
            val root = openTab("Movies") ?: return@section
            openCardAndReturn("tracks", root) { page ->
                if (moveTo("tracks-to-selection-line") { "audio, subtitles or version" in it.label.lowercase() }) {
                    select("tracks-open")
                    press("tracks-down", KeyEvent.KEYCODE_DPAD_DOWN)
                    press("tracks-back", KeyEvent.KEYCODE_BACK)
                    note("one Back closed the picker and kept the page: ${scope() == page && scopeIsQuiet()}")
                }
            }
        }
        section("search") {
            val root = openTab("Search") ?: return@section
            search()
            closeKeyboard("search")
            if (!moveTo("search-to-result") { it.label.contains(EncoreWalkFixture.SEARCH, ignoreCase = true) && !it.editable }) return@section
            openCardAndReturn("search", root) { }
            note("results kept after Back: ${screen().nodes.count { it.label.contains(EncoreWalkFixture.SEARCH, ignoreCase = true) } > 1}")
        }
        section("settings") {
            openTab("Settings") ?: return@section
            repeat(5) { press("settings-down-${it + 1}", KeyEvent.KEYCODE_DPAD_DOWN) }
            press("settings-right", KeyEvent.KEYCODE_DPAD_RIGHT)
            repeat(3) { press("settings-pane-down-${it + 1}", KeyEvent.KEYCODE_DPAD_DOWN) }
            press("settings-left", KeyEvent.KEYCODE_DPAD_LEFT)
            if (moveTo("settings-to-picker", limit = 25, towards = KeyEvent.KEYCODE_DPAD_UP) { node -> PICKERS.any { node.label.startsWith(it) } && node.role != Role.Tab }) {
                select("settings-picker-open")
                press("settings-picker-back", KeyEvent.KEYCODE_BACK)
            }
        }
        section("live") {
            openTab("Live TV") ?: return@section
            LiveTvView.entries.forEach { view ->
                val name = "live-${view.name.lowercase()}"
                if (!moveTo("$name-to-switcher", towards = KeyEvent.KEYCODE_DPAD_UP) { it.label == view.label && !it.inPill }) return@forEach
                select("$name-open")
                press("$name-down-1", KeyEvent.KEYCODE_DPAD_DOWN)
                press("$name-down-2", KeyEvent.KEYCODE_DPAD_DOWN)
                press("$name-right", KeyEvent.KEYCODE_DPAD_RIGHT)
            }
            // Channels is a page over Live TV, and the tab would open on it again.
            if (moveTo("live-to-onnow", towards = KeyEvent.KEYCODE_DPAD_UP) { it.label == LiveTvView.OnNow.label && !it.inPill }) select("live-onnow-again")
        }
        // Each tab again, untouched since it opened, so that nothing on the page is a layer for Back to close.
        listOf("Movies", "Shows", "Live TV", "Search", "Settings").forEach { tab ->
            section("back-${tab.lowercase().replace(" ", "-")}") {
                // From Home: choosing the tab that is already open leaves focus in the pill, where Back would skip a step.
                if (!atHome() && openTab("Home") == null) return@section
                openTab(tab) ?: return@section
                closeKeyboard("back")
                if (focus()?.inPill == true) press("back-into-page", KeyEvent.KEYCODE_DPAD_DOWN)
                press("back-1", KeyEvent.KEYCODE_BACK)
                expect("Back from $tab's first page puts focus on $tab in the pill") { !atHome() && focus()?.let { it.inPill && it.label == tab } == true }
                if (atHome()) return@section
                press("back-2", KeyEvent.KEYCODE_BACK)
                expect("a second Back from $tab goes Home") { atHome() }
            }
        }
        // Last, so that a player that will not close costs nothing else.
        if (mayPlay) section("player") {
            // Through Search, which finds the title whatever order a library draws its posters in.
            val root = openTab("Search") ?: return@section
            search(EncoreWalkFixture.PLAYER_TITLE, EncoreWalkFixture.PLAYER_TITLE)
            closeKeyboard("player")
            if (moveTo("player-to-title") { EncoreWalkFixture.PLAYER_TITLE in it.label && !it.editable }) openCardAndReturn("player-title", root, ::player)
        }
    }

    /**
     * Opens the focused card, looks at its page with [look], and comes back.
     * Focus must be on the same card again.
     */
    private fun openCardAndReturn(name: String, root: String, look: (page: String) -> Unit) {
        val card = focus()
        if (card == null || card.inPill) return skip("$name-card", "no card holds focus")
        if (!select("$name-card-open")) return
        waitFor(5_000) { scope() != root }
        if (scope() == root) return skip("$name-page", "\"${card.label}\" did not open a page")
        waitFor(4_000) { focus()?.label != card.label }
        step("$name-page", "none")
        look(scope())
        backTo("$name-card-return", root)
        expect("focus is on \"${card.label}\" again after its page") { focus()?.label == card.label }
    }

    /** Down until focus and page both stop moving. */
    private fun pageDown(name: String, page: String) {
        for (index in 1..12) {
            val before = screen().nodes
            press("$name-down-$index", KeyEvent.KEYCODE_DPAD_DOWN)
            if (screen().nodes == before || scope() != page) break
        }
    }

    private fun player(page: String) {
        if (!moveTo("player-to-play", towards = KeyEvent.KEYCODE_DPAD_UP) { it.label.trim().startsWith("Play") }) return
        select("player-open", playing = true)
        waitFor(15_000) { playing() }
        note("the silent clip is playing: ${playing()}")
        press("player-chrome", KeyEvent.KEYCODE_DPAD_UP)
        if (moveTo("player-to-more", limit = 10, accept = ::opensPlayerOptions)) {
            select("player-more-open", playing = true)
            press("player-more-down", KeyEvent.KEYCODE_DPAD_DOWN)
            press("player-more-back", KeyEvent.KEYCODE_BACK)
        }
        backTo("player-back", page)
        waitFor(5_000) { !playing() }
        expect("nothing plays after the player is left") { !playing() }
    }

    /** Encore's player gathers its options under More; until it does they are under Settings. */
    private fun opensPlayerOptions(node: WalkNode) = node.label.trim().let { it.startsWith("More") || it == "Settings" || it == "Playback settings" }

    private fun playing(): Boolean {
        fun player(view: View): androidx.media3.common.Player? = (view as? androidx.media3.ui.PlayerView)?.player
            ?: (view as? ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { player(group.getChildAt(it)) } }
        var result = false
        instrumentation.runOnMainSync { result = player(activity.window.decorView)?.isPlaying == true }
        return result
    }

    /** The phone's short walk, by touch. */
    private fun touchWalk() {
        section("phone-home") { step("home-arrival", "none"); swipeUp("home-scrolled") }
        section("phone-libraries") {
            if (!tapTab("Libraries")) return@section
            if (!tap("library-open") { it.label.startsWith("Walk films") }) return@section
            swipeUp("library-scrolled")
            val library = scope()
            if (!tap("title-open") { "City of Lanterns" in it.label }) return@section
            swipeUp("title-scrolled")
            backTo("title-back", library)
        }
        section("phone-shows") {
            if (!tapTab("Libraries")) return@section
            if (screen().find { it.label.startsWith("Walk series") } == null) press("libraries-back", KeyEvent.KEYCODE_BACK)
            if (!tap("shows-open") { it.label.startsWith("Walk series") }) return@section
            tap("show-open") { "Beacon Street" in it.label }
            swipeUp("show-scrolled")
        }
        section("phone-search") {
            if (!tapTab("Search")) return@section
            search()
            val results = scope()
            if (tap("search-result-open") { "Northern Passage" in it.label }) backTo("search-result-back", results)
        }
        section("phone-live") { tapTab("Live TV") }
        section("phone-settings") {
            if (!tapTab("More")) return@section
            if (tap("settings-open") { it.label == "Settings" }) swipeUp("settings-scrolled")
        }
        listOf("Search", "Live TV").forEach { tab ->
            section("phone-back-${tab.lowercase().replace(" ", "-")}") {
                if (!tapTab(tab)) return@section
                press("back", KeyEvent.KEYCODE_BACK)
                expect("Back from $tab goes Home") { atHome() }
            }
        }
        if (mayPlay) section("phone-player") {
            if (!tapTab("Search")) return@section
            search(EncoreWalkFixture.PLAYER_TITLE, EncoreWalkFixture.PLAYER_TITLE)
            if (!tap("player-title") { EncoreWalkFixture.PLAYER_TITLE in it.label && !it.editable }) return@section
            val page = scope()
            if (!tap("player-open", playing = true) { it.label.trim().startsWith("Play") && it.role == Role.Button }) return@section
            waitFor(15_000) { playing() }
            note("the silent clip is playing: ${playing()}")
            step("player-playing", "none")
            if (tap("player-more", playing = true, accept = ::opensPlayerOptions)) press("player-more-back", KeyEvent.KEYCODE_BACK)
            backTo("player-back", page)
        }
    }

    /* Moves. */

    /** A part of the walk. It leaves from wherever the last one ended, and whatever goes wrong inside stays inside. */
    private fun section(name: String, body: () -> Unit) {
        part = name
        try {
            body()
        } catch (ended: ActivityEnded) {
            throw ended
        } catch (problem: Exception) {
            broken += "$name: $problem"
            note("ERROR $name: $problem")
        }
    }
    private var part = ""

    private fun press(name: String, key: Int) {
        // Home is where Back leaves the app, so the walk never presses it there.
        if (key == KeyEvent.KEYCODE_BACK && atHome()) return skip(name, "Back on Home would leave the app")
        send(key)
        step(name, KeyEvent.keyCodeToString(key).removePrefix("KEYCODE_"))
    }

    private fun send(key: Int) {
        requireActivity()
        if (key in ARROWS && focus()?.editable == true && sendAsRemote(key)) return
        // Injected as the app itself, so a key can never reach another app.
        instrumentation.sendKeyDownUpSync(key)
    }

    /**
     * Android stamps every injected key as a virtual keyboard's, and a Compose
     * text field moves focus only for arrows from a real remote. So from a
     * field, an arrow goes to the window as the device's own remote sends it.
     */
    private fun sendAsRemote(key: Int): Boolean {
        val device = remoteDevice ?: return false
        return onMain {
            val at = SystemClock.uptimeMillis()
            fun event(action: Int) = KeyEvent(at, at, action, key, 0, 0, device.id, 0, 0, InputDevice.SOURCE_DPAD)
            val window = WalkScreen.frontWindow()
            (window?.dispatchKeyEvent(event(KeyEvent.ACTION_DOWN)) == true).also { if (it) window?.dispatchKeyEvent(event(KeyEvent.ACTION_UP)) }
        }
    }
    private val remoteDevice by lazy {
        InputDevice.getDeviceIds().toList().mapNotNull(InputDevice::getDevice).firstOrNull { !it.isVirtual && it.supportsSource(InputDevice.SOURCE_DPAD) }
            .also { note("arrow keys from a text field are sent as: ${it?.name ?: "injected keys, which a field may ignore"}") }
    }

    /** An open keyboard is the nearest layer: it takes the arrows and the first Back. */
    private fun closeKeyboard(name: String) {
        // It opens a moment after the page.
        if (waitFor(1_500) { keyboard() }) press("$name-keyboard-closed", KeyEvent.KEYCODE_BACK)
    }
    private fun keyboard(): Boolean = onMain { WalkScreen.frontWindow()?.rootWindowInsets?.isVisible(WindowInsets.Type.ime()) == true }

    /** Select on the focused element, unless it would play or change something. */
    private fun select(name: String, playing: Boolean = false): Boolean {
        val target = focus() ?: return false.also { skip(name, "nothing holds focus") }
        if (!playing && UNTOUCHED.containsMatchIn(target.label)) return false.also { skip(name, "\"${target.label}\" is not selected by this walk") }
        press(name, KeyEvent.KEYCODE_DPAD_CENTER)
        return true
    }

    /**
     * Moves focus with the arrow keys to the element [accept] names, judging
     * each press by where the two are drawn. [towards] is the way to look
     * while it is not on the page yet.
     */
    private fun moveTo(name: String, limit: Int = 16, towards: Int = KeyEvent.KEYCODE_DPAD_DOWN, accept: (WalkNode) -> Boolean): Boolean {
        val keys = mutableListOf<Int>()
        var stuck = 0
        while (true) {
            val screen = screen()
            val from = screen.focus
            val target = screen.find { it.actionable && accept(it) }
            if (from != null && accept(from)) {
                step(name, keys.joinToString(",") { KeyEvent.keyCodeToString(it).removePrefix("KEYCODE_DPAD_") }.ifEmpty { "none" })
                return true
            }
            if (keys.size >= limit || stuck >= 3) {
                skip(name, if (target == null) "not on this page" else "focus did not reach $target; it is on ${screen.description}")
                return false
            }
            val aim = when {
                from == null || target == null -> listOf(towards, KeyEvent.KEYCODE_DPAD_RIGHT)
                else -> {
                    val across = if (target.frame.center.x > from.frame.center.x) KeyEvent.KEYCODE_DPAD_RIGHT else KeyEvent.KEYCODE_DPAD_LEFT
                    val along = if (target.frame.center.y > from.frame.center.y) KeyEvent.KEYCODE_DPAD_DOWN else KeyEvent.KEYCODE_DPAD_UP
                    if (target.frame.top < from.frame.bottom && target.frame.bottom > from.frame.top) listOf(across, along) else listOf(along, across)
                }
            }
            val key = aim[stuck % aim.size]
            send(key)
            keys += key
            settle()
            val now = focus()
            stuck = if (now?.id == from?.id && now?.frame == from?.frame) stuck + 1 else 0
        }
    }

    private fun climbToPill(name: String): Boolean {
        for (index in 1..12) {
            if (focus()?.inPill == true) return true
            press("$name-up-$index", KeyEvent.KEYCODE_DPAD_UP)
        }
        if (focus()?.inPill != true) skip("$name-pill", "Up did not reach the pill")
        return focus()?.inPill == true
    }

    private fun toPillTab(tab: String) = moveTo("to-pill-${tab.lowercase()}", towards = KeyEvent.KEYCODE_DPAD_UP) { it.inPill && it.label == tab }

    /** Opens [tab] from the pill and returns its page, or null. */
    private fun openTab(tab: String): String? {
        // Up is a page's own business; from deep in one, Back is the rule that always ends at Home.
        for (attempt in 0 until 14) { if (focus()?.inPill == true) break; send(KeyEvent.KEYCODE_DPAD_UP); settle() }
        for (attempt in 1..5) { if (focus()?.inPill == true || atHome()) break; press("$part-leave-$attempt", KeyEvent.KEYCODE_BACK) }
        if (!toPillTab(tab)) return null
        val before = scope()
        select("$part-open")
        waitFor(5_000) { scope() != before && focus()?.inPill != true }
        step("$part-arrival", "none")
        return scope()
    }

    /** Back until [page] is showing again, at most three times. */
    private fun backTo(name: String, page: String) {
        for (attempt in 1..3) {
            if (scope() == page) return
            press(if (attempt == 1) name else "$name-$attempt", KeyEvent.KEYCODE_BACK)
        }
        if (scope() != page) skip(name, "three Backs did not return to the page")
    }

    /** The companion remote's text entry, which types into Search without a keyboard on screen. */
    private fun search(text: String = EncoreWalkFixture.SEARCH, title: String = "Northern Passage") {
        instrumentation.runOnMainSync {
            val remote = coordinator()
            val nonce = remote.snapshot().textNonce ?: return@runOnMainSync
            remote.dispatch(RemoteAction("text_replace", buildJsonObject { put("text_nonce", nonce); put("text", text) }), remote.context)
        }
        waitFor(6_000) { screen().nodes.any { title in it.label && !it.editable } }
        step("$part-results", "text $text")
    }

    private fun tapTab(tab: String): Boolean = tap("tab-${tab.lowercase().replace(" ", "-")}") { it.inPhoneBar && it.label == tab }

    private fun tap(name: String, playing: Boolean = false, accept: (WalkNode) -> Boolean): Boolean {
        waitFor(3_000) { screen().find(accept)?.onScreen == true }
        val target = screen().find(accept)?.takeIf { it.onScreen } ?: return false.also { skip(name, "not on this page") }
        if (!playing && UNTOUCHED.containsMatchIn(target.label)) return false.also { skip(name, "\"${target.label}\" is not selected by this walk") }
        val before = screen().nodes
        fun touchIt() = touch(target.visible.center.x, target.visible.center.y, target.visible.center.y)
        touchIt()
        step(name, "tap $target")
        // A page still fading in can miss a tap. Once more, and on the record.
        if (!playing && target.role != Role.Tab && screen().nodes == before) { touchIt(); step("$name-again", "tap $target") }
        return true
    }

    private fun swipeUp(name: String) {
        val display = context.resources.displayMetrics
        touch(display.widthPixels / 2f, display.heightPixels * .7f, display.heightPixels * .35f)
        step(name, "swipe up")
    }

    private fun touch(x: Float, fromY: Float, toY: Float) {
        requireActivity()
        val down = SystemClock.uptimeMillis()
        val moves = if (fromY == toY) 0 else 12
        fun send(action: Int, y: Float) = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0)
            .also { instrumentation.sendPointerSync(it); it.recycle() }
        send(MotionEvent.ACTION_DOWN, fromY)
        for (move in 1..moves) { SystemClock.sleep(16); send(MotionEvent.ACTION_MOVE, fromY + (toY - fromY) * move / moves) }
        send(MotionEvent.ACTION_UP, toY)
    }

    /* What is on screen. */

    private fun screen() = WalkScreen.read()
    private fun focus() = screen().focus
    private fun coordinator(): RemoteNavigationCoordinator = RemoteRuntime.get(context).let { model ->
        model.javaClass.getDeclaredField("navigation").apply { isAccessible = true }.get(model) as RemoteNavigationCoordinator
    }

    /** The open page's back-stack entry. */
    private fun scope(): String = onMain { coordinator().scope }
    private fun scopeIsQuiet(): Boolean = onMain { activity.hasWindowFocus() }
    private fun atHome(): Boolean = onMain { coordinator().route == HOME_ROUTE }
    private fun <T> onMain(read: () -> T): T {
        var result: Result<T>? = null
        instrumentation.runOnMainSync { result = runCatching(read) }
        return result!!.getOrThrow()
    }

    private fun requireActivity() {
        waitFor(3_000) { activity.lifecycle.currentState == Lifecycle.State.RESUMED }
        if (activity.isFinishing || activity.isDestroyed) throw ActivityEnded("the activity ended during $part")
        if (activity.lifecycle.currentState != Lifecycle.State.RESUMED) throw ActivityEnded("another app came to the front during $part")
    }

    private fun waitFor(timeoutMs: Long, ready: () -> Boolean): Boolean {
        val end = SystemClock.uptimeMillis() + timeoutMs
        while (!ready()) { if (SystemClock.uptimeMillis() > end) return false; SystemClock.sleep(100) }
        return true
    }

    /** Waits until nothing on the page has moved for a moment, or for [limitMs]: a clock or a film never stops. */
    private fun settle(limitMs: Long = 3_000) {
        val end = SystemClock.uptimeMillis() + limitMs
        var last = screen().nodes
        var since = SystemClock.uptimeMillis()
        while (SystemClock.uptimeMillis() < end && SystemClock.uptimeMillis() - since < 600) {
            SystemClock.sleep(70)
            val next = screen().nodes
            if (next != last) { last = next; since = SystemClock.uptimeMillis() }
        }
    }

    /* The record. */

    private fun step(name: String, key: String) {
        settle()
        requireActivity()
        steps++
        val number = "%03d".format(steps)
        val route = onMain { coordinator().route }
        note("$number | $part | $name | key $key | focus ${screen().description} | route $route")
        if (keyboard()) note("$number   the keyboard is open")
        val shot = automation.takeScreenshot() ?: return note("no screenshot for $number")
        val file = File(output, "$number-$part-$name.png")
        writer.execute { file.outputStream().use { shot.compress(Bitmap.CompressFormat.PNG, 100, it) }; shot.recycle() }
    }

    private fun skip(name: String, reason: String) {
        skipped++
        note("SKIPPED $part | $name | $reason")
    }

    /** One of the few things the walk asserts. It is waited for, recorded, and failed only once everything is captured. */
    private fun expect(what: String, holds: () -> Boolean) {
        requireActivity()
        val held = waitFor(4_000, holds)
        note("${if (held) "HOLDS" else "FAILED"} $what${if (held) "" else "; focus is on ${screen().description}"}")
        if (!held) broken += "$part: $what"
    }

    private fun note(line: String) = File(output, "walk.log").appendText("%6.1fs  %s\n".format((SystemClock.elapsedRealtime() - started) / 1000f, line))

    private companion object {
        val ARROWS = setOf(KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT)

        /** Controls that play, record, download, delete or sign out. */
        val UNTOUCHED = Regex("^\\W*(play|resume|start over|watch\\b|watch from|full screen|record\\b|download\\b|delete|remove|sign out|change server|mark |make channel|get it back)|play episode",
            RegexOption.IGNORE_CASE)
        val PICKERS = listOf("Appearance", "Theme", "Poster size", "Dark", "Marquee")
    }
}

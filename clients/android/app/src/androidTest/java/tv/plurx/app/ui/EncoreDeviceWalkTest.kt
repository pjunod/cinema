package tv.plurx.app.ui

import android.accessibilityservice.AccessibilityService
import android.app.Application
import android.app.Instrumentation
import android.app.UiAutomation
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import androidx.compose.ui.geometry.Rect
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
import tv.plurx.app.livetv.LiveTvPlayer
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
 * - `-e encoreWalkPlayer true` to also play the bundled silent clip and, on a
 *   television, to watch a channel, move about beside it, and leave the app
 *   from full screen with the Home key and come back. Without it the walk never
 *   opens a play control and the fixture refuses to play;
 * - `-e encoreWalkRehearseTv true` to rehearse the television path on a phone
 *   emulator.
 *
 * It asserts only what the navigation contract fixes (ENCORE-DESIGN-CONTRACT.md
 * §4.2): the activity survives, Back from a tab's first page reaches the pill
 * and then Home, and a title page gives focus back to the card that opened it.
 * On a television it also asserts that a long episode name leaves the Next up
 * cards equally tall, that a playing channel does not take focus back from a
 * viewer who has moved on, and what Back does after the app was left and
 * reopened in full screen.
 * By touch it also asserts what only a real screen can show ([checkPage],
 * [checkEnd]): nothing to tap under the system bars or the cutout, nothing
 * left under the floating bar, and nothing too small for a finger.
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
                    val opened = activity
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
                    // One opened again after a Back had closed the first.
                    if (activity !== opened) { onMain { activity.finish() }; waitFor(5_000) { activity.isDestroyed } }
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
            nextUpIsOneLine()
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
        if (mayPlay) section("live-focus") { channelsKeepFocus() }
        // Near the end, so that a player that will not close costs little else.
        if (mayPlay) section("player") {
            // Through Search, which finds the title whatever order a library draws its posters in.
            val root = openTab("Search") ?: return@section
            search(EncoreWalkFixture.PLAYER_TITLE, EncoreWalkFixture.PLAYER_TITLE)
            closeKeyboard("player")
            if (moveTo("player-to-title") { EncoreWalkFixture.PLAYER_TITLE in it.label && !it.editable }) openCardAndReturn("player-title", root, ::player)
        }
        // Last: it leaves the app, and Back may close it.
        if (mayPlay) section("live-away") { awayFromFullScreen() }
    }

    /** One of the row's episodes has a name far too long for a card, and one a name that fits. Both cards are as tall. */
    private fun nextUpIsOneLine() {
        step("home-next-up-captions", "none")
        fun cards() = screen().nodes.filter { node -> "shelf-Next up" in node.tags && node.tappable && node.onScreen && EncoreWalkFixture.NEXT_SHOWS.any { it in node.label } }
        note("Next up: ${cards().joinToString("; ")}")
        expect("all three Next up cards are on screen, the long name among them") { cards().size == 3 && cards().any { EncoreWalkFixture.LONG_TITLE in it.label } }
        expect("the Next up cards are equally tall") { cards().map { it.frame.height }.distinct().size == 1 }
    }

    private fun channelRow(name: String) = { node: WalkNode -> name in node.label && node.role == Role.Button && !node.inPill }

    /** From Home to Live TV's first page and [name] in its list, started and playing. */
    private fun watchChannel(name: String): Boolean {
        if (!atHome()) openTab("Home")
        openTab("Live TV") ?: return false.also { fail("Live TV did not open") }
        val first = EncoreWalkFixture.CHANNELS.first()
        if (!waitFor(5_000) { focus()?.let(channelRow(first)) == true }) return false.also { fail("Live TV did not open on $first in its list; focus is on ${screen().description}") }
        if (!moveTo("$part-to-channel", accept = channelRow(name))) return false.also { fail("focus did not reach $name") }
        select("$part-tune", playing = true)
        if (!waitFor(30_000, ::livePlaying)) return false.also { fail("$name did not start: ${onMain { LiveTvPlayer.get(context).state.value.message }}") }
        step("$part-playing", "none")
        return true
    }
    private fun livePlaying(): Boolean = onMain { LiveTvPlayer.get(context).let { it.state.value.playing && it.player?.isPlaying == true } }

    /**
     * The page itself puts focus on its first channel as it opens. Coming back
     * to that one is where focus was once thrown down to the playing channel.
     */
    private fun channelsKeepFocus() {
        val channels = EncoreWalkFixture.CHANNELS
        if (!watchChannel(channels[4])) return
        fun moveAndWait(name: String, key: Int, presses: Int, target: String) {
            repeat(presses) { send(key); settle() }
            SystemClock.sleep(2_000)
            step(name, "${KeyEvent.keyCodeToString(key).removePrefix("KEYCODE_")} x$presses, then 2 s")
            expect("focus stays on $target while ${channels[4]} plays") { livePlaying() && focus()?.let(channelRow(target)) == true }
        }
        moveAndWait("live-focus-first-channel", KeyEvent.KEYCODE_DPAD_UP, 4, channels[0])
        moveAndWait("live-focus-third-channel", KeyEvent.KEYCODE_DPAD_DOWN, 2, channels[2])
    }

    /** Full screen hides the pill and Live TV's views. */
    private fun fullScreen() = screen().nodes.let { nodes -> nodes.isNotEmpty() && nodes.none { it.inPill || it.label == LiveTvView.OnNow.label } }

    /** The Home key in full screen, the app opened again, then Back, Back. */
    private fun awayFromFullScreen() {
        if (!watchChannel(EncoreWalkFixture.CHANNELS[1])) return
        // Select on the channel that is playing.
        select("live-away-full-screen", playing = true)
        if (!waitFor(5_000, ::fullScreen)) return fail("Select on the playing channel did not open full screen")
        // Its controls hide by themselves, and until then they are the first thing a Back closes.
        SystemClock.sleep(5_000)
        step("live-away-controls-hidden", "none")
        note("the picture in full screen: ${picture()}")
        val live = scope()
        if (!leaveWithHomeAndReturn()) return
        settle()
        note("back in the app: full screen ${fullScreen()}, playing ${livePlaying()}, television ${isTelevision(activity)}")
        step("live-away-returned", "HOME, then the app again")
        expect("the app comes back to Live TV") { scope() == live }
        if (fullScreen()) SystemClock.sleep(5_000)
        if (!backInApp("live-away-back-1")) return
        expect("one Back after coming back leaves Live TV showing, out of full screen") { scope() == live && !atHome() && !fullScreen() }
        if (!atHome() && !backInApp("live-away-back-2")) return
        expect("a second Back goes Home") { atHome() }
        expect("on Home nothing is left for Back to close, so only there it leaves the app") { atHome() && !onMain { activity.onBackPressedDispatcher.hasEnabledCallbacks() } }
    }

    /** Where the page puts the picture, and the size of the surface the film is drawn to. A screenshot on a television may leave it black. */
    private fun picture(): String = onMain {
        fun surface(view: View): android.view.SurfaceView? = view as? android.view.SurfaceView
            ?: (view as? ViewGroup)?.let { group -> (0 until group.childCount).firstNotNullOfOrNull { surface(group.getChildAt(it)) } }
        val window = activity.window.decorView
        surface(window)?.let { view ->
            val at = IntArray(2).also(view::getLocationInWindow)
            "view ${view.width}x${view.height} at ${at[0]},${at[1]}, surface ${view.holder.surfaceFrame.width()}x${view.holder.surfaceFrame.height()}, window ${window.width}x${window.height}"
        } ?: "no surface"
    }

    private fun resumed() = activity.lifecycle.currentState == Lifecycle.State.RESUMED

    /** Back where it may wrongly leave the app: that is recorded, and the app is brought back. */
    private fun backInApp(name: String): Boolean {
        send(KeyEvent.KEYCODE_BACK)
        SystemClock.sleep(1_500)
        if (!waitFor(3_000, ::resumed)) {
            fail("$name left the app")
            returnToApp()
            return false
        }
        step(name, "BACK")
        return true
    }

    /** The device's launcher shows for a moment. Whatever happens, the app is in front again afterwards. */
    private fun leaveWithHomeAndReturn(): Boolean {
        requireActivity()
        var left = false
        try {
            automation.performGlobalAction(AccessibilityService.GLOBAL_ACTION_HOME)
            left = waitFor(10_000) { !activity.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED) }
            note("the Home key sent the app to the background: $left")
            SystemClock.sleep(2_000)
        } finally {
            returnToApp()
        }
        if (!left) fail("the Home key did not send the app to the background")
        return left && resumed()
    }

    /**
     * As a launcher does it: the intent the app was started with, which brings
     * its task forward as it was. An app that was closed is opened anew.
     */
    private fun returnToApp() {
        for (attempt in 1..3) {
            val again = Intent(activity.intent).setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED)
            if (activity.isFinishing || activity.isDestroyed) {
                activity = instrumentation.startActivitySync(again) as MainActivity
                waitFor(20_000) { resumed() && screen().nodes.any { it.inPill } }
                return note("the app had been closed; it is open again, resumed ${resumed()}")
            }
            context.startActivity(again)
            if (waitFor(10_000) { resumed() && scopeIsQuiet() }) return note("the same activity is in front again")
        }
        note("the app did not come back to the front")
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

    /**
     * A phone's or a tablet's walk, by touch and Back: every page of Encore,
     * each checked against the real insets when it opens and at its end.
     */
    private fun touchWalk() {
        val area = WalkScreen.safeArea(activity)
        note("window ${area.window}, density ${area.density}, font scale ${activity.resources.configuration.fontScale}, tablet $tablet; ${area.description}")
        section("home") {
            step("home-arrival", "none")
            checkPage()
            expect("Home leads with a feature card and its Resume button") { screen().nodes.any { "encore-feature" in it.tags && it.label == "Resume" && it.tappable } }
            expect("a Next up card names its show, then the episode") { screen().nodes.any { EncoreWalkFixture.NEXT_UP in it.label } }
            toEnd("home-end")
        }
        section("title") {
            goTo("Home", again = true)
            if (!tapOn("feature-details") { "encore-feature" in it.tags && it.label == "Details" && it.role == Role.Button }) return@section
            val page = scope()
            checkPage()
            checkActions(expected = 3)
            selectionSheet(page, dragged = true)
            if (tapOn("title-more") { it.label == "More" && it.role == Role.Button && !it.inPhoneBar }) {
                expect("Tags is one of the sheet's lines") {
                    val lines = screen().nodes.filter { it.role == Role.Button && it.tappable && it.label.isNotEmpty() }
                    lines.firstOrNull { it.label == "Tags…" }?.let { tags -> tags.frame.height >= 56 * density - 1 && lines.count { it.frame.left == tags.frame.left && it.frame.width == tags.frame.width } > 1 } == true
                }
                sheet("title-more", page)
            }
            endOfTitle("title-end")
            backTo("title-back", homeScope ?: return@section)
        }
        section("libraries") {
            goTo("Libraries") ?: return@section
            checkPage()
            toEnd("libraries-end")
        }
        section("library") {
            goTo("Libraries") ?: return@section
            if (!tapOn("library-open") { it.label.startsWith("Walk films") }) return@section
            val library = scope()
            checkPage()
            listOf("Sort", "Show", "View", "Files").forEach { chip ->
                if (tapOn("library-${chip.lowercase()}") { it.label.startsWith("$chip:") && it.tappable }) sheet("library-${chip.lowercase()}", library)
            }
            // A library opens in rows; the letters belong to the grid.
            if (tapOn("library-view-again") { it.label.startsWith("View:") && it.tappable }) {
                tap("library-grid") { it.label == "Grid" && it.role == Role.Button }
                expect("the View chip says Grid") { screen().nodes.any { it.label.startsWith("View:") && it.label.endsWith("Grid") } }
                checkPage()
            }
            if (tapOn("library-title") { "City of Lanterns" in it.label && it.tappable }) {
                checkPage()
                endOfTitle("library-title-end")
                backTo("library-title-back", library)
            }
            screen().find { it.tags.firstOrNull() == "library-scrubber" }?.let { letters ->
                val area = WalkScreen.safeArea(activity)
                val end = floor(screen().nodes)
                expect("the letters clear the bar and the system's: ${letters.frame} above $end") { letters.frame.top >= area.safe.top && letters.frame.bottom <= end + 1 }
                touch(letters.frame.center.x, letters.frame.top + letters.frame.height * 19.5f / 27, letters.frame.top + letters.frame.height * 19.5f / 27)
                step("library-letter-s", "tap S in the letters")
                expect("the letter S brings Salt and Thunder on screen") { screen().nodes.any { "Salt and Thunder" in it.label && it.onScreen } }
            } ?: skip("library-letters", "no letters on this page")
            toEnd("library-end")
            if (tapOn("library-find") { it.label == "Find a title" && it.role == Role.Button }) {
                checkKeyboard()
                closeKeyboard("library-find")
                tapOn("library-find-close") { it.label == "Close search" }
            }
        }
        section("show") {
            goTo("Libraries") ?: return@section
            if (!tapOn("shows-open") { it.label.startsWith("Walk series") }) return@section
            val library = scope()
            if (!tapOn("show-open") { "Beacon Street" in it.label && it.tappable }) return@section
            val page = scope()
            checkPage()
            checkActions(expected = 3)
            if (tapOn("show-season-2") { it.label == "Season 2" && it.tappable }) {
                expect("Season 2 is the chosen chip") { screen().nodes.any { it.label == "Season 2" && it.selected } }
                checkPage()
            }
            tapOn("show-season-1") { it.label == "Season 1" && it.tappable }
            if (!tablet) tapOn("show-unfold") { it.label.startsWith("Episodes 1 to 2 watched") }
            endOfTitle("show-end")
            if (tapOn("episode-open", if (tablet) .8f else .5f) { it.label.startsWith("5. Signal Lost") && it.tappable }) {
                val episode = scope()
                checkPage()
                expect("the episode opened its own page") { scope() != page }
                selectionSheet(episode)
                endOfTitle("episode-end")
                backTo("episode-back", page)
            }
            backTo("show-back", library)
        }
        section("search") {
            goTo("Search") ?: return@section
            checkPage()
            if (!tapOn("search-field") { it.editable }) return@section
            checkKeyboard()
            type(EncoreWalkFixture.SEARCH)
            waitFor(6_000) { screen().nodes.any { "Northern Passage" in it.label && !it.editable } }
            step("search-typed", "typed ${EncoreWalkFixture.SEARCH}")
            checkKeyboard()
            val results = scope()
            expect("a result can be seen above the keyboard") {
                val top = WalkScreen.safeArea(activity).keyboardTop
                top == null || screen().nodes.any { NORTH in it.label && it.tappable && !it.editable && it.visible.height > 48 * density && it.visible.top + 48 * density < top }
            }
            if (tapOn("search-result-open") { NORTH in it.label && it.tappable && !it.editable }) {
                expect("the keyboard does not follow to the title page") { !keyboard() }
                checkPage()
                backTo("search-result-back", results)
                expect("the results are still there after Back") { screen().nodes.count { NORTH in it.label && it.tappable && !it.editable } > 1 }
                closeKeyboard("search")
                toEnd("search-end")
            }
            if (tapOn("search-clear") { it.label == "Clear" && it.tappable }) {
                closeKeyboard("search-clear")
                expect("the search is offered again under Recent searches") { screen().nodes.any { it.label == EncoreWalkFixture.SEARCH && it.tappable } }
                checkPage()
                if (tapOn("search-recent") { it.label == EncoreWalkFixture.SEARCH && it.tappable && !it.editable })
                    expect("a recent search finds its results again") { screen().nodes.any { NORTH in it.label && it.tappable && !it.editable } }
            }
        }
        section("live") {
            goTo("Live TV") ?: return@section
            checkPage()
            LiveTvView.entries.forEach { view ->
                if (view != LiveTvView.OnNow && !tapOn("live-${view.name.lowercase()}") { it.label == view.label && it.role == Role.Tab && !it.inPhoneBar && !it.inRail }) return@forEach
                expect("${view.label} is the chosen view") { screen().nodes.any { it.label == view.label && it.selected && !it.inPhoneBar && !it.inRail } }
                checkPage()
                expect("${view.label} is inside Live TV") { screen().nodes.any { it.label == "Live TV" && it.selected && (it.inPhoneBar || it.inRail) } }
                if (!tablet) expect("${view.label} has Live TV's heading") { screen().nodes.any { it.label == "Live TV" && !it.inPhoneBar && it.visible.height > 24 * density } }
                expect("no words about focus under a finger") { screen().nodes.none { "FOCUSED" in it.label } }
                if (view == LiveTvView.Channels) expect("one channel is counted as one") { screen().nodes.any { it.label.startsWith("1 scheduled channel ·") } }
                if (view == LiveTvView.Guide && tapOn("live-programme") { "The Tide Report" in it.label && it.tappable }) sheet("live-programme", scope(), ticked = false)
                if (tablet && view == LiveTvView.OnNow) {
                    toEnd("live-onnow-picture-end", .3f, to = .6f)
                    toEnd("live-onnow-end", .85f, from = .6f)
                } else toEnd("live-${view.name.lowercase()}-end", if (tablet) .7f else .5f)
            }
            if (tapOn("live-onnow-again") { it.label == LiveTvView.OnNow.label && it.role == Role.Tab }) {
                val live = scope()
                if (tapOn("live-more") { it.label == "More" && !it.inPhoneBar && it.role == Role.Button }) sheet("live-more", live, ticked = false)
            }
        }
        section("more") {
            // A tablet's rail has every destination.
            if (!tablet && tapOn("more-open") { it.inPhoneBar && it.label == "More" }) {
                checkDialog()
                press("more-back", KeyEvent.KEYCODE_BACK)
                expect("Back closes More and keeps the page") { screen().nodes.any { it.inPhoneBar } }
            }
            listOf("Recordings", "Channels", "Downloads").forEach { name ->
                goTo(name) ?: return@forEach
                checkPage()
                if (name == "Downloads") expect("Downloads has a page's title") { screen().nodes.any { it.label == name && it.heading } }
            }
        }
        section("settings") {
            goTo("Settings") ?: return@section
            checkPage()
            if (tablet) toEnd("settings-end", .2f, to = .32f) else toEnd("settings-end")
            val settings = scope()
            SettingsCategory.entries.forEach { category ->
                if (!tapOn("settings-${category.name.lowercase()}", .2f) { (it.label == category.label || it.label.startsWith("${category.label} · ")) && it.tappable && !it.inRail }) return@forEach
                checkPage()
                if (category == SettingsCategory.Playback) changeQuality(settings)
                if (tablet) toEnd("settings-${category.name.lowercase()}-end", .75f, from = .32f) else toEnd("settings-${category.name.lowercase()}-end")
                if (!tablet) {
                    press("settings-${category.name.lowercase()}-back", KeyEvent.KEYCODE_BACK)
                    expect("Back from ${category.label} returns to the categories") { screen().nodes.any { it.label == "Settings" && it.heading } }
                }
            }
        }
        if (!tablet) section("sideways") { sideways() }
        listOf("Libraries", "Live TV", "Search", "Settings", "Recordings", "Channels", "Downloads").forEach { tab ->
            section("back-${tab.lowercase().replace(" ", "-")}") {
                goTo("Home")
                goTo(tab) ?: return@section
                press("back", KeyEvent.KEYCODE_BACK)
                expect("Back from $tab's first page goes Home") { atHome() }
            }
        }
        section("back-home") { expect("on Home nothing is left for Back to close, so it leaves the app") { atHome() && !onMain { activity.onBackPressedDispatcher.hasEnabledCallbacks() } } }
        if (mayPlay) section("phone-player") {
            if (!tapTab("Search")) return@section
            search(EncoreWalkFixture.PLAYER_TITLE, EncoreWalkFixture.PLAYER_TITLE)
            if (!tap("player-title") { EncoreWalkFixture.PLAYER_TITLE in it.label && !it.editable }) return@section
            val page = scope()
            expect("a file without sound does not offer None") { screen().nodes.none { it.label.startsWith("None") || "Audio None" in it.label } }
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

    /** Opens a destination from the bar, More or the rail, at its first page, and returns that page. */
    private fun goTo(name: String, again: Boolean = false): String? {
        val id = "tab-${name.lowercase().replace(" ", "-")}"
        fun direct() = screen().nodes.firstOrNull { (it.inPhoneBar || it.inRail) && it.label == name }
        // From inside a destination its own tab returns to its first page or does nothing, so go by way of Home.
        if (!again && !atHome()) for (attempt in 1..5) { if (atHome()) break; send(KeyEvent.KEYCODE_BACK); settle() }
        if (name == "Home") return if (atHome() || direct() != null && tap(id) { (it.inPhoneBar || it.inRail) && it.label == name }) scope() else null
        val opened = if (direct() != null) tapOn(id, .03f) { (it.inPhoneBar || it.inRail) && it.label == name }
            else tap("$id-more") { it.inPhoneBar && it.label == "More" } && tap(id) { it.label == name && it.role == Role.Tab }
        if (!opened) return null
        expect("$name opened from the navigation") { !atHome() }
        return scope()
    }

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

    /** [tap], after bringing the element out from behind the bar or from further down or along the page. [column] is where a finger drags. */
    private fun tapOn(name: String, column: Float = middle, accept: (WalkNode) -> Boolean): Boolean {
        waitFor(3_000) { screen().find(accept) != null }
        val area = WalkScreen.safeArea(activity)
        for (attempt in 1..16) {
            val nodes = screen().nodes
            val target = nodes.firstOrNull { it.onScreen && accept(it) } ?: nodes.firstOrNull(accept)
            val floor = if (target?.inPhoneBar == true || target?.inRail == true) area.window.bottom else floor(nodes)
            val y = area.window.height
            when {
                target != null && target.visible.width > minOf(target.frame.width, 48 * density) * .6f && target.visible.height > target.frame.height * .4f && target.visible.center.y < floor -> return tap(name, accept = accept)
                // Off the side of a row that scrolls sideways.
                target != null && target.frame.top < floor && target.frame.bottom > area.safe.top && target.frame.left >= area.window.right - 24 * density ->
                    drag(area.window.width * .8f, target.frame.center.y, area.window.width * .3f, target.frame.center.y)
                target != null && target.frame.top < area.safe.top -> drag(area.window.width * column, y * .4f, area.window.width * column, y * .65f)
                else -> drag(area.window.width * column, y * .7f, area.window.width * column, y * .4f)
            }
            settle()
            if (screen().nodes == nodes && attempt > 1) break
        }
        return false.also { skip(name, "not on this page, or it cannot be scrolled into reach") }
    }

    /** Types with the keys of a keyboard into the field that has focus, as a viewer would. */
    private fun type(text: String) = instrumentation.sendStringSync(text)

    private fun touch(x: Float, fromY: Float, toY: Float) = drag(x, fromY, x, toY, hold = false)

    /** A finger from one place to another. With [hold] it rests before it lifts, so the page stays where it was put. */
    private fun drag(fromX: Float, fromY: Float, toX: Float, toY: Float, hold: Boolean = true) {
        requireActivity()
        val down = SystemClock.uptimeMillis()
        val moves = if (fromY == toY && fromX == toX) 0 else 12
        fun send(action: Int, x: Float, y: Float) = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0)
            .also { instrumentation.sendPointerSync(it); it.recycle() }
        send(MotionEvent.ACTION_DOWN, fromX, fromY)
        for (move in 1..moves) { SystemClock.sleep(16); send(MotionEvent.ACTION_MOVE, fromX + (toX - fromX) * move / moves, fromY + (toY - fromY) * move / moves) }
        if (hold && moves > 0) repeat(8) { SystemClock.sleep(25); send(MotionEvent.ACTION_MOVE, toX, toY) }
        send(MotionEvent.ACTION_UP, toX, toY)
    }

    /* What only a real screen shows. */

    private val tablet by lazy { activity.resources.configuration.smallestScreenWidthDp >= 600 }
    /** Where a finger scrolls the page itself: on a tablet, its first column. */
    private val middle get() = if (tablet) .3f else .5f
    private val density get() = activity.resources.displayMetrics.density
    private var homeScope: String? = null

    /** The lowest a page's own content can be seen whole: the floating bar's top, or the system bar's. */
    private fun floor(nodes: List<WalkNode>): Float {
        val area = WalkScreen.safeArea(activity)
        return minOf(nodes.filter { it.inPhoneBar }.minOfOrNull { it.frame.top } ?: area.safe.bottom, area.keyboardTop ?: Float.MAX_VALUE)
    }

    private fun fail(what: String) {
        note("FAILED $what")
        if (broken.none { it == "$part: $what" }) broken += "$part: $what"
    }

    /** Elements that answer a tap, without a sheet's scrim, which is the whole window. */
    private fun List<WalkNode>.targets(area: SafeArea) = filter { it.tappable && it.onScreen && !(it.frame.width >= area.window.width * .98f && it.frame.height >= area.window.height * .8f) }

    /**
     * The page as it opened: nothing to tap under the status bar, the cutout
     * or the system's own bar beside it, the navigation clear of the gesture
     * bar, and room for a finger on every control.
     */
    private fun checkPage() {
        if (atHome()) homeScope = scope()
        val area = WalkScreen.safeArea(activity)
        val targets = screen().nodes.targets(area)
        targets.filter { it.visible.top < area.safe.top - 1 && it.frame.top >= area.window.top }.forEach { fail("under the status bar or cutout: $it, safe from ${area.safe.top}") }
        targets.filter { it.frame.left < area.safe.left - 1 && it.frame.left >= area.window.left || it.visible.right > area.safe.right + 1 && it.frame.right <= area.window.right }.forEach { fail("under the cutout or bar at the side: $it, safe ${area.safe}") }
        targets.filter { (it.inPhoneBar || it.inRail) && it.visible.bottom > area.safe.bottom + 1 }.forEach { fail("under the gesture bar: $it, safe to ${area.safe.bottom}") }
        checkSizes(targets)
        checkTexts()
    }

    /**
     * Compose gives a smaller control the space around it up to 48 dp, so
     * what counts is that space, and that no neighbour stands in it.
     */
    private fun checkSizes(targets: List<WalkNode>) {
        val least = 48 * density
        // Of a neighbour, what can be seen: a list's rows also run on behind the controls above it.
        fun reach(node: WalkNode, at: Rect = node.visible): Rect {
            val x = maxOf(0f, least - node.frame.width) / 2
            val y = maxOf(0f, least - node.frame.height) / 2
            return Rect(at.left - x, at.top - y, at.right + x, at.bottom + y)
        }
        targets.filter { it.frame.width < least - 1 || it.frame.height < least - 1 }.forEach { small ->
            val own = reach(small, small.frame)
            val crowd = targets.filter { it !== small && it.frame != small.frame && !it.frame.contains(small.frame.center) }.filter { other ->
                val shared = own.intersect(reach(other))
                shared.width > 2 * density && shared.height > 2 * density
            }
            val size = "${(small.frame.width / density).toInt()}x${(small.frame.height / density).toInt()} dp"
            // A sheet's handle is the only one without words.
            if (crowd.isNotEmpty()) fail("less than 48 dp to touch: ${if (small.label.isEmpty()) "a sheet's handle, which has no name either," else small.toString()} is $size and shares its room with \"${crowd.first().label}\"")
            else if (noted.add("$part $size ${small.label.take(24)}")) note("drawn at $size with 48 dp free to touch: $small")
        }
    }
    private val noted = mutableSetOf<String>()

    /** A long title may end in dots. The words on a control may not, at any text size. */
    private fun checkTexts() {
        val cut = WalkScreen.cutTexts().distinct()
        note("cut texts: ${cut.joinToString(" | ").ifEmpty { "none" }}")
        cut.filter { it in CONTROLS }.forEach { fail("a control's words are cut: $it") }
    }

    /** Both columns of a title page where it has two, or its one. */
    private fun endOfTitle(name: String) {
        if (!screen().nodes.any { "encore-detail-beside" in it.tags }) return toEnd(name)
        toEnd(name, .3f, to = .5f)
        toEnd("$name-beside", .8f, from = .5f)
    }

    /**
     * Scrolls to the end of the page, where nothing may be left behind the
     * bar. A page of two columns is asked one at a time: [column] is where the
     * finger goes and [from], [to] what part of the width it answers for.
     */
    private fun toEnd(name: String, column: Float = middle, from: Float = 0f, to: Float = 1f) {
        val area = WalkScreen.safeArea(activity)
        for (swipe in 1..14) {
            val before = screen().nodes
            touch(area.window.width * column, area.window.height * .7f, area.window.height * .3f)
            settle()
            if (screen().nodes == before) break
        }
        step(name, "swipe up to the end")
        checkEnd(from, to)
    }

    private fun checkEnd(from: Float, to: Float) {
        val area = WalkScreen.safeArea(activity)
        val part = area.window.width * from..area.window.width * to
        val nodes = screen().nodes.filter { it.inPhoneBar || it.frame.center.x in part }
        val end = floor(nodes)
        nodes.filter { !it.inPhoneBar && !it.inRail && it.onScreen && (it.tappable || it.label.isNotEmpty()) && it.visible.bottom > end + 1 && it.frame.height < area.window.height * .8f }
            .forEach { fail("still behind the bar at the end of the page: $it, bar from $end") }
        // What scrolled up may pass under the page's own Back.
        checkSizes(nodes.targets(area).filter { it.frame.top > area.safe.top + 80 * density })
    }

    /** A dialog or a sheet: whole, between the system's bars. */
    private fun checkDialog() {
        val area = WalkScreen.safeArea(activity)
        val targets = screen().nodes.targets(area)
        targets.filter { it.visible.top < area.safe.top - 1 || it.visible.bottom > area.safe.bottom + 1 && it.visible.bottom >= it.frame.bottom - 1 }.forEach { fail("a choice under a system bar: $it, safe ${area.safe}") }
        checkSizes(targets)
        checkTexts()
    }

    /** The open sheet: its current choice is ticked, it clears the bars, and one Back closes it onto [page]. */
    private fun sheet(name: String, page: String, ticked: Boolean = name != "title-more") {
        expect("$name opened a sheet") { !activity.hasWindowFocusNow() }
        checkDialog()
        if (ticked) expect("$name shows its current choice ticked") { screen().nodes.any { it.selected && it.role != Role.Tab } }
        press("$name-back", KeyEvent.KEYCODE_BACK)
        expect("one Back closes $name and keeps the page") { activity.hasWindowFocusNow() && scope() == page }
    }
    private fun MainActivity.hasWindowFocusNow() = onMain { hasWindowFocus() }

    private fun selectionSheet(page: String, dragged: Boolean = false) {
        if (!tapOn("tracks-open") { it.label.startsWith("Audio ") && it.role == Role.Button }) return
        listOf("Subtitles", "Version").forEach { tab ->
            expect("the list before $tab has its choice ticked") { screen().nodes.any { it.selected && it.role != Role.Tab } }
            checkDialog()
            tap("tracks-${tab.lowercase()}") { it.label == tab && it.role == Role.Tab }
        }
        sheet("tracks", page)
        // The bar at its top is only drawn, so the sheet itself has to follow a finger.
        if (dragged && tapOn("tracks-again") { it.label.startsWith("Audio ") && it.role == Role.Button }) {
            val tab = screen().find { it.label == "Audio" && it.role == Role.Tab } ?: return skip("tracks-drag", "no sheet to drag")
            touch(WalkScreen.safeArea(activity).window.width / 2, tab.frame.top - 14 * density, WalkScreen.safeArea(activity).window.height * .97f)
            step("tracks-drag", "drag down from the bar")
            expect("a drag closes the sheet and keeps the page") { activity.hasWindowFocusNow() && scope() == page }
        }
    }

    /** One wide primary button over [expected] equal ones. */
    private fun checkActions(expected: Int) {
        val nodes = screen().nodes.filter { it.role == Role.Button && it.onScreen }
        val primary = nodes.firstOrNull { it.label.startsWith("Resume") || it.label.startsWith("Play ") && it.frame.width > 200 * density } ?: return fail("no primary button on the title page")
        val row = nodes.filter { it.frame.top > primary.frame.bottom }.groupBy { it.frame.top }.minByOrNull { it.key }?.value.orEmpty()
        note("primary \"${primary.label}\" ${primary.frame}; then ${row.joinToString { "\"${it.label}\" ${it.frame.width}" }}")
        if (row.size != expected) fail("${row.size} secondary buttons, not $expected")
        if (row.isNotEmpty() && row.maxOf { it.frame.width } - row.minOf { it.frame.width } > 2) fail("the secondary buttons are not equally wide")
        // The nodes' own row, not their words: a button that shrank its words says so in the picture.
        if (row.isNotEmpty() && (row.first().frame.left - primary.frame.left > 2 || primary.frame.right - row.last().frame.right > 2)) fail("the secondary buttons do not end where the primary one does")
    }

    /** With the keyboard open, the field it types into is whole and above it. */
    private fun checkKeyboard() {
        if (!waitFor(4_000) { keyboard() }) return fail("no keyboard opened for the field")
        SystemClock.sleep(600)
        val area = WalkScreen.safeArea(activity)
        val top = area.keyboardTop ?: return fail("no keyboard opened for the field")
        val field = screen().nodes.firstOrNull { it.editable } ?: return fail("no text field on the page")
        note("the keyboard starts at $top; the field is $field")
        if (field.visible.bottom > top || field.visible.height < field.frame.height - 1 || field.frame.top < area.safe.top) fail("the keyboard at $top hides the field: $field")
    }

    /** Settings · Playback · Quality, to another value and back. */
    private fun changeQuality(page: String) {
        val row = { node: WalkNode -> node.label.startsWith("Quality") && node.tappable }
        val before = screen().find(row)?.label ?: return skip("settings-quality", "no Quality row")
        fun pick(name: String, wanted: String) {
            if (!tapOn(name, if (tablet) .75f else .5f, row)) return
            checkDialog()
            expect("the Quality sheet has its current choice ticked") { screen().nodes.any { it.selected && it.role != Role.Tab } }
            tap("$name-pick") { it.label == wanted && it.role == Role.Button }
            waitFor(4_000) { activity.hasWindowFocusNow() }
            expect("the Quality row says $wanted") { screen().find(row)?.label?.endsWith(wanted) == true }
        }
        pick("settings-quality", "720p")
        pick("settings-quality-restore", "Auto")
        expect("the Quality row is as it was, on the same page") { screen().find(row)?.label == before && scope() == page }
    }

    /** A phone on its side keeps its bar, and the cutout is at the side. */
    private fun sideways() {
        goTo("Home")
        onMain { activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE }
        try {
            if (!waitFor(6_000) { WalkScreen.safeArea(activity).window.let { it.width > it.height } }) return skip("sideways", "the window did not turn")
            step("sideways-home", "turned")
            note(WalkScreen.safeArea(activity).description)
            checkPage()
            toEnd("sideways-home-end")
            listOf("Libraries", "Live TV", "Search", "Settings").forEach { tab ->
                goTo(tab) ?: return@forEach
                checkPage()
                val columns = when (tab) { "Live TV" -> .6f; "Settings" -> .4f; else -> null }
                val end = "sideways-${tab.lowercase().replace(" ", "-")}-end"
                if (columns == null) toEnd(end) else { toEnd("$end-first", .2f, to = columns); toEnd(end, .8f, from = columns) }
                if (tab == "Search" && tapOn("sideways-search-field") { it.editable }) { checkKeyboard(); step("sideways-search-keyboard", "none"); closeKeyboard("sideways-search") }
            }
            goTo("Libraries")
            if (tapOn("sideways-library") { it.label.startsWith("Walk films") }) {
                checkPage()
                if (tapOn("sideways-title") { "City of Lanterns" in it.label && it.tappable }) {
                    checkPage()
                    val foot = floor(screen().nodes)
                    expect("a sideways title page opens with Play clear of the bar at $foot") { screen().nodes.any { it.role == Role.Button && (it.label.startsWith("Play") || it.label.startsWith("Resume")) && it.frame.width > 200 * density && it.frame.bottom <= foot } }
                    endOfTitle("sideways-title-end")
                }
            }
        } finally {
            onMain { activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_PORTRAIT }
            waitFor(6_000) { WalkScreen.safeArea(activity).window.let { it.height > it.width } }
            settle()
        }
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
        val UNTOUCHED = Regex("^\\W*(play\\b|resume|start over|watch\\b|watch from|full screen|record\\b|download\\b|delete|remove|sign out|change server|mark |make channel|get it back)|play episode",
            RegexOption.IGNORE_CASE)
        /** The start of every movie and show the search finds. */
        const val NORTH = "North"
        /** Words that stand side by side with others, where large text runs out of room first. */
        val CONTROLS = LiveTvView.entries.map { it.label } + listOf("Audio", "Subtitles", "Version", "Pause", "Play live", "Mute", "Unmute", "Full screen", "More", "Resume", "Details", "Make a channel")
        val PICKERS = listOf("Appearance", "Theme", "Poster size", "Dark", "Marquee")
    }
}

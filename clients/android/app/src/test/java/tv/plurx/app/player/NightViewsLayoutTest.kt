package tv.plurx.app.player

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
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
 * The bedside and listening views, and the cover transport with a foldable's
 * options, drawn for real at a clamshell's cover and inner sizes: nothing
 * written may lie over anything else or leave the window, at normal and
 * large text, in both themes, with and without a camera in a corner. Every
 * control has its own 48 dp. With PLURX_SCREENSHOT_DIR set each case is
 * also written there as a PNG.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
class NightViewsLayoutTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val out: File? = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)?.also { it.mkdirs() }

    private enum class View { Bedside, Listening, CoverTransport }

    private data class Case(
        val name: String,
        val view: View,
        val marquee: Boolean = true,
        val light: Boolean = false,
        val fontScale: Float = 1f,
        /** A camera in the window's corner, as the cover screen reports it. */
        val cutout: PaddingValues = PaddingValues(),
        val timer: Boolean = true,
        val twentyFour: Boolean = false,
    )

    private var shown by mutableStateOf<Case?>(null)

    private fun check(case: Case) {
        if (shown == null) {
            shown = case
            compose.setContent { shown?.let { key(it) { Draw(it) } } }
        } else shown = case
        compose.mainClock.advanceTimeBy(600)
        compose.waitForIdle()
        out?.let { dir ->
            val root = compose.activity.window.decorView
            val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(android.graphics.Canvas(image))
            File(dir, "${case.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        assertNothingOverlaps(case)
        assertTargets(case.name)
    }

    private fun bounds(node: SemanticsNode) =
        Rect(node.positionInRoot, androidx.compose.ui.geometry.Size(node.size.width.toFloat(), node.size.height.toFloat()))

    private fun assertNothingOverlaps(case: Case) {
        val root = compose.activity.window.decorView
        val window = Rect(0f, 0f, root.width.toFloat(), root.height.toFloat())
        val nodes = compose.onAllNodes(
            SemanticsMatcher("has words") {
                it.config.getOrNull(SemanticsProperties.Text) != null || it.config.getOrNull(SemanticsProperties.ContentDescription) != null
            },
            useUnmergedTree = true,
        ).fetchSemanticsNodes().filter { it.children.isEmpty() && it.layoutInfo.isPlaced }.map { node ->
            val text = node.config.getOrNull(SemanticsProperties.Text)?.joinToString()
                ?: node.config.getOrNull(SemanticsProperties.ContentDescription)!!.joinToString()
            text to bounds(node)
        } + compose.onAllNodesWithTag("player-option-label", useUnmergedTree = true).fetchSemanticsNodes().map { "option label" to bounds(it) }
        assertTrue("${case.name} drew nothing", nodes.size >= 5)
        val density = compose.activity.resources.displayMetrics.density
        val cutoutLeft = case.cutout.calculateLeftPadding(androidx.compose.ui.unit.LayoutDirection.Ltr).value * density
        nodes.forEachIndexed { i, (label, b) ->
            assertTrue("${case.name}: \"$label\" $b leaves the window $window", b.left >= 0 && b.top >= 0 && b.right <= window.right + 0.5f && b.bottom <= window.bottom + 0.5f)
            assertTrue("${case.name}: \"$label\" $b lies under the camera", b.left >= cutoutLeft - 0.5f)
            nodes.drop(i + 1).forEach { (other, o) ->
                assertTrue("${case.name}: \"$label\" $b overlaps \"$other\" $o", !b.overlaps(o))
            }
        }
    }

    private fun assertTargets(name: String) {
        val density = compose.activity.resources.displayMetrics.density
        val targets = compose.onAllNodes(SemanticsMatcher("is tappable") { it.config.getOrNull(SemanticsActions.OnClick) != null })
            .fetchSemanticsNodes().map { (it.config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString() ?: it.config.getOrNull(SemanticsProperties.Text)?.joinToString()) to it.touchBoundsInRoot }
        assertTrue("$name has no controls", targets.size >= 3)
        targets.forEachIndexed { i, (label, touch) ->
            assertTrue("$name: $label is $touch", touch.width >= 48 * density - 1 && touch.height >= 48 * density - 1)
            targets.drop(i + 1).forEach { (other, otherTouch) ->
                val shared = touch.intersect(otherTouch)
                assertTrue("$name: $label $touch and $other $otherTouch share a touch area", shared.width <= 1.5f || shared.height <= 1.5f)
            }
        }
    }

    @Composable
    private fun Draw(case: Case) {
        val metrics = compose.activity.resources.displayMetrics
        val window = DpSize((metrics.widthPixels / metrics.density).dp, (metrics.heightPixels / metrics.density).dp)
        CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, case.fontScale)) {
            PlurxTheme(if (case.marquee) ThemeId.Marquee else ThemeId.Classic, if (case.light) Appearance.Light else Appearance.Dark) {
                Box(Modifier.fillMaxSize().background(Color.Black)) {
                    when (case.view) {
                        View.Bedside -> {
                            Picture(Modifier.fillMaxSize())
                            BedsideView(
                                clock = if (case.twentyFour) BedsideClock("22:42", "", "Thursday, December 17")
                                else BedsideClock("10:42", "PM", "Wednesday, September 17"),
                                title = "The Causeway  ·  Slack Tide  ·  S1E5",
                                positionMs = 1_268_000, durationMs = 3_012_000, isPlaying = true,
                                timerLabel = if (case.timer) "Stops in 18 min" else null,
                                remainingMs = if (case.timer) 18 * 60_000L else null,
                                shiftAtMs = 3 * BurnInStepMs,
                                insets = case.cutout,
                                onPlayPause = {}, onTimer = {}, onWatch = {},
                            )
                        }
                        View.Listening -> ListeningView(
                            output = OutputKind.Headphones, artwork = null,
                            title = "The Causeway", series = "Slack Tide   ·   S1E5",
                            positionMs = 1_268_000, durationMs = 3_012_000, isPlaying = true,
                            timerLabel = if (case.timer) "Stops in 18 min" else null,
                            sideBySide = listeningSideBySide(window.height),
                            insets = case.cutout,
                            onBack10 = {}, onPlayPause = {}, onForward10 = {}, onWatch = {}, onTimer = {},
                        )
                        View.CoverTransport -> {
                            val stage = playerStage(window.width, window.height, null, 16f / 9f, television = false,
                                pictureInPicture = false, audioOnly = false, companionShown = true)
                            Box(Modifier.fillMaxSize().padding(stage.pictureInsets(window.height)), contentAlignment = Alignment.Center) {
                                Picture(Modifier.aspectRatio(16f / 9f))
                            }
                            PlayerDockBackdrop(stage)
                            Controls(
                                stage = stage, window = window,
                                foldOptions = nightPlayerOptions(nightOptions(hinge = true, coverWindow = true, docked = false), propped = !case.timer) {},
                                title = "The Causeway", subtitle = "S1 E5",
                                positionMs = 121_000, durationMs = 3_726_000, isPlaying = true, requestInitialFocus = false,
                                onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {},
                                onScrub = {}, onScrubEnd = {}, onTracks = {}, onSettings = {}, onInfo = {}, onPip = {},
                                marquee = case.marquee,
                            )
                        }
                    }
                }
            }
        }
    }

    @Composable
    private fun Picture(modifier: Modifier) {
        Box(modifier.background(Brush.linearGradient(listOf(Color(0xFF0E7C66), Color(0xFF7FD8BE), Color(0xFF13524A)))))
    }

    private val corner = PaddingValues(start = 72.dp)

    // A Razr Ultra's cover screen: 1272 x 1080 px.
    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun bedsideOnTheCover() {
        check(Case("bedside-cover-marquee", View.Bedside))
        compose.onNodeWithText("Stops in 18 min").assertExists()
        check(Case("bedside-cover-standard", View.Bedside, marquee = false))
        check(Case("bedside-cover-light", View.Bedside, light = true))
        check(Case("bedside-cover-no-timer", View.Bedside, timer = false, twentyFour = true))
        compose.onNodeWithText("Sleep timer").assertExists()
        check(Case("bedside-cover-camera", View.Bedside, cutout = corner))
        check(Case("bedside-cover-large-text", View.Bedside, fontScale = 1.3f))
        check(Case("bedside-cover-huge-text-camera", View.Bedside, fontScale = 2f, cutout = corner))
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun listeningOnTheCover() {
        check(Case("listening-cover-marquee", View.Listening))
        compose.onNodeWithText("Picture off. Sound continues in your headphones.").assertExists()
        check(Case("listening-cover-standard", View.Listening, marquee = false))
        check(Case("listening-cover-light", View.Listening, light = true, timer = false))
        check(Case("listening-cover-camera", View.Listening, cutout = corner))
        check(Case("listening-cover-large-text", View.Listening, fontScale = 1.3f))
        check(Case("listening-cover-huge-text-camera", View.Listening, fontScale = 2f, cutout = corner))
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun coverTransportWithTheFoldablesOptions() {
        check(Case("cover-transport-listen-bedside", View.CoverTransport))
        compose.onNodeWithContentDescription("Bedside view").assertExists()
        compose.onNodeWithContentDescription("Listen with the picture off").assertExists()
        check(Case("cover-transport-standard", View.CoverTransport, marquee = false))
        check(Case("cover-transport-large-text", View.CoverTransport, fontScale = 1.5f))
        check(Case("cover-transport-propped", View.CoverTransport, timer = false))
        // Each option draws its word under its icon, inside its own button.
        val labels = compose.onAllNodesWithTag("player-option-label", useUnmergedTree = true).fetchSemanticsNodes().map(::bounds)
        listOf("Bedside view", "Listen with the picture off").forEach { name ->
            val button = bounds(compose.onNode(hasContentDescription(name) and hasClickAction()).fetchSemanticsNode())
            assertTrue("$name has no word under its icon", labels.any { button.contains(it.topLeft) && button.contains(it.bottomRight - androidx.compose.ui.geometry.Offset(1f, 1f)) })
        }
    }

    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun coverTransportWithHugeText() {
        check(Case("cover-transport-huge-text", View.CoverTransport, fontScale = 2f))
    }

    // Narrower covers: the labelled options give up width down to their 48 dp targets.
    @Test
    @Config(qualifiers = "w430dp-h388dp-land-xxhdpi")
    fun coverTransportOnANarrowerCover() {
        check(Case("cover-transport-430", View.CoverTransport))
        check(Case("cover-transport-430-large-text", View.CoverTransport, fontScale = 1.5f))
    }

    @Test
    @Config(qualifiers = "w408dp-h388dp-land-xxhdpi")
    fun coverTransportOnTheNarrowestCoverItFits() {
        check(Case("cover-transport-408", View.CoverTransport))
        compose.onNodeWithContentDescription("Back 30 seconds").assertExists()
        compose.onNodeWithContentDescription("Forward 30 seconds").assertExists()
    }

    // An upright cover too narrow for all five buttons beside the options: the
    // ±30 s skips are left out, the ±10 s ones and both options stay.
    @Test
    @Config(qualifiers = "w393dp-h388dp-land-xxhdpi")
    fun coverTransportOnAnUprightCover() {
        check(Case("cover-transport-393", View.CoverTransport))
        assertCompactTransport()
        check(Case("cover-transport-393-propped", View.CoverTransport, timer = false))
        check(Case("cover-transport-393-large-text", View.CoverTransport, fontScale = 1.5f))
    }

    @Test
    @Config(qualifiers = "w360dp-h380dp-land-xxhdpi")
    fun coverTransportOnASmallUprightCover() {
        check(Case("cover-transport-360", View.CoverTransport))
        assertCompactTransport()
    }

    // Focus aimed at a ±30 s skip that is left out lands on the ±10 s skip beside it.
    @Test
    @Config(qualifiers = "w393dp-h388dp-land-xxhdpi")
    fun focusForALeftOutSkipLandsBesideIt() {
        val focus = PlayerControlFocus()
        val focused = mutableListOf<PlayerControlId>()
        var input: androidx.compose.ui.input.InputModeManager? = null
        val remote = tv.plurx.app.remote.RemoteNavigationCoordinator()
        compose.setContent {
          CompositionLocalProvider(tv.plurx.app.remote.LocalRemoteNavigation provides remote) {
            // A remote or keyboard drives focus; under touch the buttons take none.
            input = androidx.compose.ui.platform.LocalInputModeManager.current
            val metrics = compose.activity.resources.displayMetrics
            val window = DpSize((metrics.widthPixels / metrics.density).dp, (metrics.heightPixels / metrics.density).dp)
            val stage = playerStage(window.width, window.height, null, 16f / 9f, television = false,
                pictureInPicture = false, audioOnly = false, companionShown = true)
            assertTrue("$stage is not the cover", stage is PlayerStage.Cover)
            PlurxTheme(ThemeId.Marquee, Appearance.Dark) {
                Controls(
                    stage = stage, window = window,
                    foldOptions = nightPlayerOptions(nightOptions(hinge = true, coverWindow = true, docked = false), propped = false) {},
                    title = "The Causeway", subtitle = "S1 E5",
                    positionMs = 121_000, durationMs = 3_726_000, isPlaying = true, requestInitialFocus = false,
                    focus = focus, onControlFocused = { focused += it },
                    onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {},
                    onScrub = {}, onScrubEnd = {}, onTracks = {}, onSettings = {}, onInfo = {}, onPip = {},
                )
            }
          }
        }
        // The phone remote's order holds only skips that are on screen: it can
        // move focus to Back 10, never to the left-out Back 30.
        compose.runOnIdle {
            remote.restoreFocus(remote.scope, "player:SkipBack30")
            assertTrue("the remote can still aim at Back 30", remote.requestedFocus == null)
            remote.restoreFocus(remote.scope, "player:SkipBack")
            assertTrue("the remote cannot aim at Back 10", remote.requestedFocus == "player:SkipBack")
        }
        compose.runOnIdle { input!!.requestInputMode(androidx.compose.ui.input.InputMode.Keyboard) }
        compose.waitForIdle()
        listOf(PlayerControlId.SkipBack30 to PlayerControlId.SkipBack, PlayerControlId.SkipForward30 to PlayerControlId.SkipForward).forEach { (aimed, lands) ->
            compose.runOnIdle { focus.requester(aimed).requestFocus() }
            compose.waitForIdle()
            assertTrue("focus aimed at $aimed reached $focused", focused.lastOrNull() == lands)
        }
    }

    private fun assertCompactTransport() {
        listOf("Back 10 seconds", "Forward 10 seconds", "Bedside view", "Listen with the picture off").forEach {
            compose.onNodeWithContentDescription(it).assertExists()
        }
        listOf("Back 30 seconds", "Forward 30 seconds").forEach {
            compose.onNodeWithContentDescription(it).assertDoesNotExist()
        }
    }

    // The clamshell's inner screen: Listen chosen with the phone open.
    @Test
    @Config(qualifiers = "w408dp-h997dp-port-xxhdpi")
    fun listeningOpen() {
        check(Case("listening-open-marquee", View.Listening))
        check(Case("listening-open-standard", View.Listening, marquee = false))
        check(Case("listening-open-light", View.Listening, light = true))
        check(Case("listening-open-huge-text", View.Listening, fontScale = 2f))
        check(Case("bedside-open-marquee", View.Bedside))
        check(Case("bedside-open-huge-text", View.Bedside, fontScale = 2f))
    }
}

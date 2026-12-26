package tv.plurx.app.player

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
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
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.Item
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.FoldAxis
import tv.plurx.app.ui.FoldSpanDp
import tv.plurx.app.ui.FoldState
import tv.plurx.app.ui.PlaybackMethod
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.MediaFactKind
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

/**
 * The real player controls at foldable window sizes: nothing written or
 * tappable may lie over anything else, whole controls stay in the window, and
 * docked targets are 48 dp (UI-DESIGN-REFERENCE.md §2). With
 * PLURX_SCREENSHOT_DIR set each case is also written there as a PNG.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
class PlayerDockLayoutTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val out: File? = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)?.also { it.mkdirs() }

    private data class Case(
        val name: String,
        val fold: FoldSpanDp? = null,
        val marquee: Boolean = true,
        val episode: Boolean = false,
        val companionShown: Boolean = true,
        val fontScale: Float = 1f,
        val reasons: List<String> = emptyList(),
        val aspect: Float = 16f / 9f,
        /** The dock below a table's hinge is the touchpad. */
        val touchpad: Boolean = false,
        /** A seek pending at this position: the preview card over the picture. */
        val scrubMs: Long? = null,
        /** The server has made the file's preview tiles. */
        val tiles: Boolean = false,
        /** Untouched long enough for the dock to go dark. */
        val dimmed: Boolean = false,
    )

    private var shown by mutableStateOf<Case?>(null)
    private var stage: PlayerStage = PlayerStage.Overlay
    private var lastDimmer: DockDimmer? = null

    private val season = CompanionSeason(
        "Season 1",
        listOf("Slack Tide", "The Pilot Boat", "Fog Signal", "Low Water", "The Causeway", "Spring Tide").mapIndexed { index, title ->
            Item(id = index + 1L, title = title, kind = "episode", episode_number = index + 1, runtime_ms = 3_012_000)
        },
    )

    private fun check(case: Case) {
        if (shown == null) {
            shown = case
            compose.setContent { shown?.let { key(it) { Player(it) } } }
        } else shown = case
        compose.mainClock.advanceTimeBy(600)
        if (case.dimmed) {
            // The case composes first, then the wait runs on the test clock.
            compose.waitForIdle()
            repeat(25) { compose.mainClock.advanceTimeBy(250) }
            assertTrue("${case.name} did not go dark", lastDimmer?.dimmed == true)
        }
        compose.waitForIdle()
        out?.let { dir ->
            val root = compose.activity.window.decorView
            val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(android.graphics.Canvas(image))
            File(dir, "${case.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        if (case.dimmed) {
            assertTrue("${case.name} is not dark", compose.onAllNodesWithTag(DockDimTag).fetchSemanticsNodes().isNotEmpty())
            assertNothingOverlaps(case.name, dark = true)
            assertWordsWhole(case.name)
            return
        }
        if (case.scrubMs != null) {
            val tag = if (stage is PlayerStage.Tabletop) ScrubPreviewTag else ScrubTipTag
            assertEquals("${case.name} previews", 1, compose.onAllNodesWithTag(tag).fetchSemanticsNodes().size)
            assertEquals("${case.name} tiles", case.tiles, compose.onAllNodesWithTag(ScrubTileTag, useUnmergedTree = true).fetchSemanticsNodes().any { it.layoutInfo.isPlaced })
            // The tip lies over the picture and the words above the bar, for as long as a finger is down.
            if (stage !is PlayerStage.Tabletop) return
        }
        assertNothingOverlaps(case.name)
        assertWordsWhole(case.name)
        assertRoomAboveTheTimes(case.name)
        if (case.touchpad) assertEdgesNamed(case.name)
        if (stage.docked) assertTargets(case.name, case.touchpad)
    }

    /** Words that are always the same and must never lose a letter. */
    private val fixedLabels = setOf("Brightness", "Volume", "Touch anywhere to bring the controls back")

    /**
     * No text is cut by the room it was given, and a fixed label is never
     * ellipsised: one that does not fit is left out instead.
     */
    private fun assertWordsWhole(name: String) {
        compose.onAllNodes(SemanticsMatcher("has text") { it.config.getOrNull(SemanticsProperties.Text) != null }, useUnmergedTree = true)
            .fetchSemanticsNodes().filter { it.layoutInfo.isPlaced }.forEach { node ->
                val text = node.config[SemanticsProperties.Text].joinToString()
                val results = mutableListOf<androidx.compose.ui.text.TextLayoutResult>()
                node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(results)
                val layout = results.firstOrNull() ?: return@forEach
                // Lines left out by maxLines are the text's own choice; a laid-out line cut short is not.
                assertTrue("$name: \"$text\" is cut at its foot", layout.multiParagraph.height <= layout.size.height + 0.5f)
                if (text in fixedLabels) {
                    // A label on one line has all its letters when it is as wide as the text.
                    val whole = layout.lineCount > 1 || layout.multiParagraph.intrinsics.maxIntrinsicWidth <= layout.size.width + 0.5f
                    assertTrue("$name: \"$text\" is ellipsised", whole)
                }
            }
    }

    /** The timeline's times keep 8 dp clear above them: nothing written sits on them. */
    private fun assertRoomAboveTheTimes(name: String) {
        val density = compose.activity.resources.displayMetrics.density
        val times = compose.onAllNodesWithTag(TimelineElapsedTag, useUnmergedTree = true).fetchSemanticsNodes()
            .filter { it.layoutInfo.isPlaced }.map(::bounds)
        times.forEach { time ->
            words().filter { (_, it) -> it.bottom <= time.top + 1 && it.left < time.right && it.right > time.left }
                .forEach { (label, above) ->
                    assertTrue("$name: \"$label\" $above is ${(time.top - above.bottom) / density} dp above the times $time",
                        time.top - above.bottom >= 8 * density - 1)
                }
        }
    }

    /** An edge strip with its word left out still says what it is. */
    private fun assertEdgesNamed(name: String) {
        listOf("Brightness", "Volume").forEach { word ->
            assertTrue("$name: the $word strip has no name",
                compose.onAllNodes(androidx.compose.ui.test.hasText(word) or androidx.compose.ui.test.hasContentDescription(word)).fetchSemanticsNodes().isNotEmpty())
        }
    }

    private fun words(dark: Boolean = false) = compose.onAllNodes(
        SemanticsMatcher("has words") {
            it.config.getOrNull(SemanticsProperties.Text) != null || it.config.getOrNull(SemanticsProperties.ContentDescription) != null
        }.let { if (dark) it and hasAnyAncestor(hasTestTag(DockDimTag)) else it },
        useUnmergedTree = true,
    ).fetchSemanticsNodes().filter { it.children.isEmpty() && it.layoutInfo.isPlaced }.map { node ->
        val text = node.config.getOrNull(SemanticsProperties.Text)?.joinToString()
            ?: node.config.getOrNull(SemanticsProperties.ContentDescription)!!.joinToString()
        text to bounds(node)
    } + if (dark) emptyList() else compose.onAllNodesWithTag("player-option-label", useUnmergedTree = true).fetchSemanticsNodes().map { "option label" to bounds(it) }

    // Unclipped, unlike boundsInRoot, so what leaves the window is seen.
    private fun bounds(node: SemanticsNode) =
        Rect(node.positionInRoot, androidx.compose.ui.geometry.Size(node.size.width.toFloat(), node.size.height.toFloat()))

    /** The season list scrolls, so its rows may run past the window. */
    private fun inList(bounds: Rect): Boolean {
        val density = compose.activity.resources.displayMetrics.density
        return when (val stage = stage) {
            is PlayerStage.Companion -> bounds.left >= stage.splitEnd.value * density
            is PlayerStage.Tabletop -> stage.companionTop?.let { bounds.top >= it.value * density } ?: false
            else -> false
        }
    }

    private fun assertNothingOverlaps(name: String, dark: Boolean = false) {
        val root = compose.activity.window.decorView
        val window = Rect(0f, 0f, root.width.toFloat(), root.height.toFloat())
        val nodes = words(dark)
        assertTrue("$name drew nothing", nodes.size > if (dark) 1 else 5)
        nodes.forEachIndexed { i, (label, bounds) ->
            if (inList(bounds) && bounds.bottom > window.bottom) return@forEachIndexed
            assertTrue("$name: \"$label\" $bounds leaves the window $window", bounds.left >= 0 && bounds.top >= 0 && bounds.right <= window.right && bounds.bottom <= window.bottom)
            nodes.drop(i + 1).forEach { (other, otherBounds) ->
                assertTrue("$name: \"$label\" $bounds overlaps \"$other\" $otherBounds", !bounds.overlaps(otherBounds))
            }
        }
    }

    private fun assertTargets(name: String, touchpad: Boolean = false) {
        val density = compose.activity.resources.displayMetrics.density
        // The touchpad's timeline is a thin line with nothing to grab.
        val timeline = if (touchpad) null else compose.onNodeWithContentDescription("Playback position").fetchSemanticsNode()
        timeline?.let { assertTrue("$name: the timeline is ${it.size}", it.size.height >= 48 * density - 1) }
        val targets = (compose.onAllNodes(SemanticsMatcher("is tappable") { it.config.getOrNull(SemanticsActions.OnClick) != null }).fetchSemanticsNodes() + listOfNotNull(timeline))
            .filter { !inList(bounds(it)) }
            .map { (it.config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString()) to it.touchBoundsInRoot }
        assertTrue("$name has no controls", targets.size >= if (touchpad) 4 else 8)
        // Compose grows a small target's touch area to 48 dp, so the size alone
        // always passes. Two grown areas that meet are the failure: the
        // controls are too close for both to have 48 dp.
        targets.forEachIndexed { i, (label, touch) ->
            assertTrue("$name: $label is $touch", touch.width >= 48 * density - 1 && touch.height >= 48 * density - 1)
            targets.drop(i + 1).forEach { (other, otherTouch) ->
                val shared = touch.intersect(otherTouch)
                assertTrue("$name: $label $touch and $other $otherTouch share a touch area", shared.width <= 1.5f || shared.height <= 1.5f)
            }
        }
    }

    @androidx.compose.runtime.Composable
    private fun Player(case: Case) {
        val metrics = compose.activity.resources.displayMetrics
        val window = DpSize((metrics.widthPixels / metrics.density).dp, (metrics.heightPixels / metrics.density).dp)
        stage = playerStage(window.width, window.height, case.fold, case.aspect, television = false, pictureInPicture = false, audioOnly = false, companionShown = case.companionShown)
            .withTouchpad(case.touchpad)
        val stage = stage
        val scope = androidx.compose.runtime.rememberCoroutineScope()
        val previews = androidx.compose.runtime.remember { if (case.tiles) ScrubPreviews(DrawnTiles, scope).also { it.refresh() } else null }
        ConsiderScrub(previews, case.scrubMs)
        val dimmer = androidx.compose.runtime.remember { DockDimmer() }.also { lastDimmer = it }
        val context = playerContextLine("Mar 18, 2016", "1h 2m")
        val overview = "British comedian Jimmy Carr unleashes his deadpan delivery and wickedly funny one-liners to a sold-out audience at the UK's Hammersmith Apollo."
        CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, case.fontScale)) {
            PlurxTheme(if (case.marquee) ThemeId.Marquee else ThemeId.Classic, Appearance.Dark) {
                Box(Modifier.fillMaxSize().background(Color.Black)) {
                    Box(Modifier.fillMaxSize().padding(stage.pictureInsets(window.height)), contentAlignment = Alignment.Center) {
                        Box(Modifier.aspectRatio(case.aspect).background(Brush.linearGradient(listOf(Color(0xFF0E7C66), Color(0xFF7FD8BE), Color(0xFF13524A)))))
                    }
                    PlayerDockBackdrop(stage)
                    if (stage.hasCompanion) CompanionPanelBody(
                        content = companionContent(season.takeIf { case.episode }, "Jimmy Carr: Funny Business", context, overview),
                        itemId = 4, positionMs = 1_268_000, durationMs = 3_012_000, starting = null, onHide = {}, onEpisode = {},
                        modifier = stage.companionModifier(),
                    )
                    Controls(
                        stage = stage, window = window,
                        title = if (case.episode) "Low Water" else "Jimmy Carr: Funny Business",
                        subtitle = if (case.episode) "S1 E4" else null,
                        releaseDate = "Mar 18, 2016", runtimeLabel = "1h 2m", overview = overview,
                        positionMs = 121_000, durationMs = 3_726_000, pendingMs = case.scrubMs, previews = previews, isPlaying = true, requestInitialFocus = false,
                        touchpad = DockTouchpad(case.touchpad, {}, WindowBrightness(null), {}) { ScrubChapter("The Pilot Boat", null).takeIf { case.episode } },
                        mediaFacts = listOf(MediaFact(MediaFactKind.Resolution, "2160P"), MediaFact(MediaFactKind.DynamicRange, "Dolby Vision"), MediaFact(MediaFactKind.Audio, "DD 5.1")),
                        onNextEpisode = if (case.episode && !stage.hasCompanion) ({}) else null,
                        onShowCompanion = if (!case.companionShown) ({}) else null,
                        onClose = {}, onPlayPause = {}, onSeekBack30 = {}, onSeekBack = {}, onSeekForward = {}, onSeekForward30 = {},
                        onScrub = {}, onScrubEnd = {}, onTracks = {}, onSettings = {}, onInfo = {}, onPip = {},
                        marquee = case.marquee,
                        playbackMethod = if (case.reasons.isEmpty()) PlaybackMethod.DirectPlay else PlaybackMethod.Transcode,
                        playbackReasons = case.reasons,
                    )
                    DockDimLayer(
                        dimmer, armed = case.dimmed, interaction = Unit, stage = stage,
                        title = if (case.episode) "Low Water" else "Jimmy Carr: Funny Business",
                        positionMs = 121_000, durationMs = 3_726_000, touchpad = case.touchpad,
                    )
                }
            }
        }
    }

    private fun table(hinge: Dp) = FoldSpanDp(FoldState.HalfOpened, FoldAxis.Horizontal, hinge, hinge)
    private val longReason = listOf("This display does not decode Dolby Vision profile 8")

    @Test
    @Config(qualifiers = "w883dp-h852dp-xhdpi")
    fun bookFoldableOnATable() {
        check(Case("fold-tabletop-marquee", table(426.dp)))
        assertTrue(stage is PlayerStage.Tabletop && !stage.headingAboveHinge)
        check(Case("fold-tabletop-standard", table(426.dp), marquee = false))
        check(Case("fold-tabletop-episode", table(426.dp), episode = true))
        check(Case("fold-tabletop-transcode-large-text", table(426.dp), fontScale = 1.5f, reasons = longReason))
        check(Case("fold-tabletop-shallow", table(590.dp)))
        check(Case("fold-tabletop-shallow-large-text", table(600.dp), fontScale = 1.5f, reasons = longReason))
        check(Case("fold-tabletop-touchpad", table(426.dp), touchpad = true))
        check(Case("fold-tabletop-touchpad-standard", table(426.dp), marquee = false, episode = true, touchpad = true))
        check(Case("fold-tabletop-touchpad-large-text", table(426.dp), touchpad = true, fontScale = 2f, reasons = longReason))
        check(Case("fold-tabletop-touchpad-scrub", table(426.dp), episode = true, touchpad = true, scrubMs = 311_000))
        check(Case("fold-tabletop-scrub", table(426.dp), scrubMs = 87_000))
        check(Case("fold-tabletop-scrub-tiles", table(426.dp), scrubMs = 87_000, tiles = true))
        check(Case("fold-tabletop-dark", table(426.dp), dimmed = true))
        check(Case("fold-tabletop-dark-touchpad", table(426.dp), touchpad = true, dimmed = true, fontScale = 2f))
    }

    @Test
    @Config(qualifiers = "w852dp-h883dp-xhdpi")
    fun bookFoldableOpen() {
        val book = FoldSpanDp(FoldState.Flat, FoldAxis.Vertical, 426.dp, 426.dp)
        check(Case("fold-open-episode", book, episode = true))
        check(Case("fold-open-film", book))
        check(Case("fold-open-standard", book, marquee = false, episode = true))
        check(Case("fold-open-transcode-large-text", book, episode = true, fontScale = 1.3f, reasons = longReason))
        check(Case("fold-open-panel-hidden", book, companionShown = false))
    }

    // A Razr Ultra's inner screen: 1224 x 2992 px at 3x.
    @Test
    @Config(qualifiers = "w408dp-h997dp-port-xxhdpi")
    fun clamshellUpright() {
        check(Case("clamshell-upright-episode", table(498.dp), episode = true))
        val upright = stage as PlayerStage.Tabletop
        assertTrue("what is playing is above the hinge", upright.headingAboveHinge && upright.hasCompanion)
        check(Case("clamshell-upright-film", table(498.dp)))
        check(Case("clamshell-upright-scope", table(498.dp), episode = true, aspect = 2.39f))
        check(Case("clamshell-upright-panel-hidden", table(498.dp), episode = true, companionShown = false))
        check(Case("clamshell-upright-standard", table(498.dp), marquee = false, episode = true))
        check(Case("clamshell-upright-large-text", table(498.dp), episode = true, fontScale = 1.5f, reasons = longReason))
        check(Case("clamshell-upright-touchpad", table(498.dp), episode = true, touchpad = true))
        assertTrue("the season gives its room to the pad", !stage.hasCompanion)
        check(Case("clamshell-upright-touchpad-film", table(498.dp), touchpad = true))
        check(Case("clamshell-upright-touchpad-standard", table(498.dp), marquee = false, episode = true, touchpad = true))
        check(Case("clamshell-upright-touchpad-text-1-3", table(498.dp), episode = true, touchpad = true, fontScale = 1.3f, reasons = longReason))
        check(Case("clamshell-upright-touchpad-text-2", table(498.dp), episode = true, touchpad = true, fontScale = 2f, reasons = longReason))
        check(Case("clamshell-upright-touchpad-scrub", table(498.dp), episode = true, touchpad = true, scrubMs = 311_000))
        check(Case("clamshell-upright-scrub", table(498.dp), episode = true, scrubMs = 9_000))
        check(Case("clamshell-upright-dark", table(498.dp), episode = true, dimmed = true))
        check(Case("clamshell-upright-dark-standard", table(498.dp), marquee = false, dimmed = true, fontScale = 2f))
        check(Case("clamshell-upright-dark-touchpad", table(498.dp), touchpad = true, dimmed = true))
        check(Case("clamshell-flat", null))
    }

    // A smaller clamshell with every option a dock can have.
    @Test
    @Config(qualifiers = "w384dp-h940dp-port-xxhdpi")
    fun smallClamshellUpright() {
        check(Case("clamshell-small-all-options", table(470.dp), episode = true, companionShown = false))
        check(Case("clamshell-small-least-dock", table(690.dp), fontScale = 1.5f, reasons = longReason))
        check(Case("clamshell-small-least-dock-touchpad", table(690.dp), touchpad = true, fontScale = 2f, reasons = longReason))
        check(Case("clamshell-small-least-dock-dark", table(690.dp), dimmed = true, fontScale = 2f))
    }

    // Its cover screen: 1272 x 1080 px.
    @Test
    @Config(qualifiers = "w462dp-h393dp-land-xxhdpi")
    fun clamshellCover() {
        check(Case("clamshell-cover-episode", episode = true))
        assertTrue(stage is PlayerStage.Cover)
        check(Case("clamshell-cover-film"))
        check(Case("clamshell-cover-large-text", fontScale = 1.5f))
        // Older 4:3 picture: no strip to dock in, so the short transport lies over it.
        check(Case("clamshell-cover-four-three", aspect = 4f / 3f))
        assertEquals(PlayerStage.Overlay, stage)
    }

    @Test
    @Config(qualifiers = "w915dp-h412dp-land-xxhdpi")
    fun phoneOnItsSide() {
        check(Case("phone-landscape-marquee"))
        check(Case("phone-landscape-standard", marquee = false))
        check(Case("phone-landscape-scrub", scrubMs = 1_811_000, tiles = true))
        check(Case("phone-landscape-scrub-start", scrubMs = 0, tiles = true))
        check(Case("phone-landscape-scrub-end", marquee = false, scrubMs = 3_720_000, tiles = true))
        check(Case("phone-landscape-scrub-time-only", scrubMs = 1_811_000))
    }

    @Test
    @Config(qualifiers = "w412dp-h915dp-port-xxhdpi")
    fun phoneUpright() {
        check(Case("phone-portrait-scrub", scrubMs = 1_811_000, tiles = true))
        check(Case("phone-portrait-scrub-end", marquee = false, scrubMs = 3_720_000, tiles = true))
    }

    @Test
    @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun television() {
        check(Case("television-scrub", scrubMs = 1_811_000, tiles = true))
        check(Case("television-scrub-standard", marquee = false, scrubMs = 3_720_000, tiles = true))
    }
}

/** A finished set whose every tile is its own colour with its number on it. */
private object DrawnTiles : ScrubSource {
    override suspend fun manifest() = ScrubManifest("00112233aabbccdd", 10_000, 320, 180, 5, 5, 373, 373)

    override suspend fun sheet(generation: String, index: Int): androidx.compose.ui.graphics.ImageBitmap {
        val sheet = Bitmap.createBitmap(1600, 900, Bitmap.Config.ARGB_8888)
        val canvas = android.graphics.Canvas(sheet)
        val ink = android.graphics.Paint().apply { color = android.graphics.Color.WHITE; textSize = 90f }
        repeat(25) { cell ->
            val x = cell % 5 * 320f
            val y = cell / 5 * 180f
            val ground = android.graphics.Paint().apply { color = android.graphics.Color.HSVToColor(floatArrayOf(cell * 14f, 0.7f, 0.6f)) }
            canvas.drawRect(x, y, x + 320f, y + 180f, ground)
            canvas.drawText("${index * 25 + cell}", x + 80f, y + 120f, ink)
        }
        return sheet.asImageBitmap()
    }
}

package tv.plurx.app.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.graphics.drawable.BitmapDrawable
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import coil.Coil
import coil.ImageLoader
import coil.decode.DataSource
import coil.intercept.Interceptor
import coil.request.ImageResult
import coil.request.SuccessResult
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Rollup
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.data.Watch
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

/**
 * The real item page, half folded at foldable window sizes: the title, meta
 * line and synopsis stay above the hinge, nothing is drawn in the hinge strip,
 * the primary action is 56 dp across the width directly under it, nothing
 * written overlaps or leaves the window, and targets are 48 dp
 * (UI-DESIGN-REFERENCE.md §2). Folding and unfolding on the page keeps its
 * scroll and its sections' state. With PLURX_SCREENSHOT_DIR set each case is
 * also written there as a PNG.
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class)
class DetailTabletopLayoutTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val out: File? = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)?.also { it.mkdirs() }

    private data class Case(
        val name: String,
        val detail: ItemDetail,
        val hinge: Int?,
        val marquee: Boolean = true,
        val meridian: Boolean = false,
        val resume: Item? = null,
        val fontScale: Float = 1f,
        val flat: Boolean = false,
        val navigationBar: Int = 0,
    )

    private var shown by mutableStateOf<Case?>(null)
    private lateinit var inputMode: androidx.compose.ui.input.InputModeManager
    private lateinit var vm: AppViewModel

    @Before
    fun setUp() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        // Artwork without a network: a bright backdrop (the scrim's worst
        // case), a dark poster, and stills.
        Coil.setImageLoader(
            ImageLoader.Builder(app).components {
                add(object : Interceptor {
                    override suspend fun intercept(chain: Interceptor.Chain): ImageResult {
                        val path = chain.request.data.toString()
                        val (w, h, colors) = when {
                            "backdrop" in path -> Triple(640, 360, intArrayOf(0xFFFFFFFF.toInt(), 0xFFF6E7A8.toInt(), 0xFFFFFFFF.toInt()))
                            "poster" in path -> Triple(200, 300, intArrayOf(0xFF13524A.toInt(), 0xFF7FD8BE.toInt(), 0xFF0E7C66.toInt()))
                            else -> Triple(320, 180, intArrayOf(0xFF2B3A55.toInt(), 0xFF6C83B5.toInt(), 0xFF2B3A55.toInt()))
                        }
                        val bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                        android.graphics.Canvas(bitmap).drawRect(0f, 0f, w.toFloat(), h.toFloat(), Paint().apply {
                            shader = LinearGradient(0f, 0f, w.toFloat(), h.toFloat(), colors, null, Shader.TileMode.CLAMP)
                        })
                        // Drawn at once: a crossfade runs on the system clock, not the test's.
                        return SuccessResult(BitmapDrawable(app.resources, bitmap), chain.request.newBuilder().crossfade(false).build(), DataSource.MEMORY)
                    }
                })
            }.build(),
        )
        // What PlurxApp starts before any view-model.
        tv.plurx.app.data.offline.OfflineDownloads.initialize(app)
        tv.plurx.app.data.offline.OfflineBooks.initialize(app)
        vm = AppViewModel(app)
    }

    @After
    fun tearDown() = Coil.reset()

    private fun show(case: Case) {
        if (shown == null) {
            shown = case
            compose.setContent { shown?.let { key(it.name.substringBefore('~')) { Page(it) } } }
        } else shown = case
        compose.mainClock.advanceTimeBy(600)
        compose.waitForIdle()
        // Coil's crossfade runs on the system clock, not the test's.
        org.robolectric.shadows.ShadowLooper.idleMainLooper(1, java.util.concurrent.TimeUnit.SECONDS)
        compose.mainClock.advanceTimeBy(100)
        compose.waitForIdle()
    }

    private fun check(case: Case) {
        show(case)
        out?.let { dir ->
            val root = compose.activity.window.decorView
            val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(android.graphics.Canvas(image))
            File(dir, "detail-${case.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        assertNothingOverlaps(case)
        assertTargets(case)
        if (case.hinge != null && !case.flat) assertHalfFolded(case)
    }

    private val density get() = compose.activity.resources.displayMetrics.density

    private fun words() = compose.onAllNodes(
        SemanticsMatcher("has words") {
            it.config.getOrNull(SemanticsProperties.Text) != null || it.config.getOrNull(SemanticsProperties.ContentDescription) != null
        },
        useUnmergedTree = true,
    ).fetchSemanticsNodes().filter { it.children.isEmpty() && it.layoutInfo.isPlaced }.map { node ->
        val text = node.config.getOrNull(SemanticsProperties.Text)?.joinToString()
            ?: node.config.getOrNull(SemanticsProperties.ContentDescription)!!.joinToString()
        text to bounds(node)
    }

    // Unclipped, unlike boundsInRoot, so what leaves the window is seen.
    private fun bounds(node: SemanticsNode) =
        Rect(node.positionInRoot, androidx.compose.ui.geometry.Size(node.size.width.toFloat(), node.size.height.toFloat()))

    /** Where the list starts: below the hinge when half folded, else the top. */
    private fun listTop(case: Case) = if (case.hinge == null || case.flat) 0f else (case.hinge + 8) * density

    /** The list scrolls down and its action row sideways, so they may run past the window there. */
    private fun inList(case: Case, bounds: Rect) = bounds.top >= listTop(case) - 1

    private fun assertNothingOverlaps(case: Case) {
        val root = compose.activity.window.decorView
        val window = Rect(0f, 0f, root.width.toFloat(), root.height.toFloat())
        val nodes = words()
        assertTrue("${case.name} drew nothing", nodes.size > 5)
        nodes.forEachIndexed { i, (label, bounds) ->
            val inside = bounds.left >= 0 && bounds.top >= 0 && bounds.right <= window.right + 0.5f && bounds.bottom <= window.bottom + 0.5f
            if (!inside) assertTrue("${case.name}: \"$label\" $bounds leaves the window $window", inList(case, bounds) && bounds.left >= 0)
            nodes.drop(i + 1).forEach { (other, otherBounds) ->
                assertTrue("${case.name}: \"$label\" $bounds overlaps \"$other\" $otherBounds", !bounds.overlaps(otherBounds))
            }
        }
    }

    private fun assertTargets(case: Case) {
        val root = compose.activity.window.decorView
        val targets = compose.onAllNodes(SemanticsMatcher("is tappable") { it.config.getOrNull(SemanticsActions.OnClick) != null })
            .fetchSemanticsNodes()
            .filter { it.layoutInfo.isPlaced && bounds(it).right <= root.width && bounds(it).bottom <= root.height }
            .map { (it.config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString() ?: it.config.getOrNull(SemanticsProperties.Text)?.joinToString()) to it.touchBoundsInRoot }
        assertTrue("${case.name} has no controls", targets.size >= 3)
        targets.forEachIndexed { i, (label, touch) ->
            assertTrue("${case.name}: $label is $touch", touch.width >= 48 * density - 1 && touch.height >= 48 * density - 1)
            targets.drop(i + 1).forEach { (other, otherTouch) ->
                val shared = touch.intersect(otherTouch)
                assertTrue("${case.name}: $label $touch and $other $otherTouch share a touch area", shared.width <= 1.5f || shared.height <= 1.5f)
            }
        }
    }

    private fun assertHalfFolded(case: Case) {
        val hinge = case.hinge!! * density
        val margin = 8 * density
        val item = case.detail.item
        // Title and meta line wholly above the hinge.
        val title = words().single { it.first == item.title }.second
        assertTrue("${case.name}: the title $title is not above the hinge", title.bottom <= hinge - margin)
        assertTrue("${case.name}: the title $title is under Back", title.top >= compose.onNodeWithContentDescription("Back").fetchSemanticsNode().touchBoundsInRoot.bottom - 1)
        // Nothing in the hinge strip or its margin.
        words().forEach { (label, bounds) ->
            assertTrue("${case.name}: \"$label\" $bounds is in the hinge strip", bounds.bottom <= hinge - margin + 0.5f || bounds.top >= hinge + margin - 0.5f)
        }
        // The primary action: 56 dp, across the width, directly under the hinge.
        val primary = compose.onNode(SemanticsMatcher("primary") { node ->
            node.config.getOrNull(SemanticsActions.OnClick) != null &&
                node.config.getOrNull(SemanticsProperties.Text)?.joinToString()?.trim()?.let { it.startsWith("Resume") || it.startsWith("Play") } == true
        }).fetchSemanticsNode()
        val bounds = bounds(primary)
        val width = compose.activity.window.decorView.width
        assertTrue("${case.name}: the primary action is ${bounds.height / density} dp high", bounds.height >= 56 * density - 1)
        assertTrue("${case.name}: the primary action is ${bounds.width / density} dp of ${width / density}", bounds.width >= width - 2 * 32 * density)
        assertTrue("${case.name}: the primary action starts ${(bounds.top - hinge) / density} dp below the hinge", bounds.top >= hinge + margin && bounds.top <= hinge + 40 * density)
    }

    @androidx.compose.runtime.Composable
    private fun Page(case: Case) {
        val metrics = compose.activity.resources.displayMetrics
        inputMode = androidx.compose.ui.platform.LocalInputModeManager.current
        val fold = case.hinge?.let { hinge ->
            val px = (hinge * metrics.density).toInt()
            WindowFold(if (case.flat) FoldState.Flat else FoldState.HalfOpened, FoldAxis.Horizontal, 0, px, metrics.widthPixels, px)
        }
        val layout = when {
            case.marquee -> ViewerLayout.Marquee
            case.meridian -> ViewerLayout.Meridian
            else -> ViewerLayout.Standard
        }
        val theme = when {
            case.marquee -> ThemeId.Marquee
            case.meridian -> ThemeId.Meridian
            else -> ThemeId.Classic
        }
        CompositionLocalProvider(
            LocalDensity provides Density(LocalDensity.current.density, case.fontScale),
            LocalWindowFold provides fold,
        ) {
            PlurxTheme(theme, Appearance.Dark) {
                Surface(color = MaterialTheme.colorScheme.background) {
                    Column(Modifier.fillMaxSize()) {
                        Box(Modifier.weight(1f).fillMaxWidth()) {
                            DetailContent(
                                vm = vm, layout = layout, detail = case.detail,
                                seriesPlayback = case.resume?.let { EpisodePlaybackTarget(it, PlaybackTarget(it.id, 400 + it.id, 780_000)) },
                                onPlay = { _, _, _, _ -> }, onOpenItem = {}, onViewPhoto = {}, onRead = { _, _ -> }, onReadPdf = { _, _ -> },
                                onMakeChannel = {}, onWatchedChanged = {}, onBack = {},
                            )
                        }
                        // The app's navigation bar, when the shell draws one below the page.
                        if (case.navigationBar > 0) Box(Modifier.fillMaxWidth().height(case.navigationBar.dp))
                    }
                }
            }
        }
    }

    private val overview = "A fishing town on the estuary keeps its secrets until a storm tide uncovers the wreck of a pilot boat " +
        "that went missing thirty years ago, and the harbour master's daughter starts asking who was aboard."

    private val show = Item(id = 1, kind = "show", title = "Saltmarsh", year = 2024)
    private val episodes = listOf("Slack Tide", "The Pilot Boat", "Fog Signal", "Low Water", "The Causeway", "Spring Tide", "Neap", "High Water").mapIndexed { index, title ->
        Item(
            id = 101L + index, kind = "episode", title = title, season_number = 1, episode_number = index + 1,
            runtime_ms = 2_520_000, backdrop = "/still/${index + 1}.jpg",
            watch = when {
                index < 3 -> Watch(position_ms = 2_500_000, watched = true)
                index == 3 -> Watch(position_ms = 780_000, duration_ms = 2_520_000)
                else -> null
            },
        )
    }
    private val season = ItemDetail(
        item = Item(id = 10, kind = "season", title = "Season 1", year = 2024, overview = overview, season_number = 1,
            backdrop = "/art/backdrop.jpg", poster = "/art/poster.jpg", rollup = Rollup(leaves = 8, watched = 3)),
        children = episodes,
        ancestors = listOf(show),
    )
    private val film = ItemDetail(
        item = Item(id = 20, kind = "movie", title = "Jimmy Carr: Funny Business", year = 2016, overview = overview,
            backdrop = "/art/backdrop.jpg", poster = "/art/poster.jpg", watch = Watch(position_ms = 1_268_000)),
        files = listOf(
            MediaFileDto(
                id = 30, filename = "Funny Business (2016).mkv", duration_ms = 3_726_000, width = 3840, height = 2160,
                video_codec = "hevc", hdr = "dolby_vision", hdr_format = "Dolby Vision",
                audio_streams = listOf(AudioStream(index = 1, codec = "eac3", channels = 6, language = "eng")),
            ),
        ),
    )
    private val longTitle = film.copy(item = film.item.copy(title = "The Extraordinarily Long and Winding Story of the Harbour Master's Daughter and the Wreck of the Pilot Boat"))
    private val noArt = season.copy(item = season.item.copy(backdrop = null, poster = null))
    private val posterOnly = film.copy(item = film.item.copy(backdrop = null))
    private val resume = episodes[3]

    // A Razr Ultra's inner screen propped up: 1224 x 2992 px at 3x, hinge across the middle.
    @Test
    @Config(qualifiers = "w408dp-h997dp-port-xxhdpi")
    fun clamshellPropped() {
        check(Case("clamshell-series-marquee", season, 498, resume = resume))
        // The episodes follow the actions: the first row is whole in the first
        // view, and the synopsis is not repeated there.
        val window = compose.activity.window.decorView.height
        val first = bounds(compose.onNode(hasText("1. Slack Tide"), useUnmergedTree = true).fetchSemanticsNode())
        assertTrue("the first episode row ends at ${first.bottom / density} dp of ${window / density}", first.bottom <= window)
        assertEquals("the synopsis shows once", 1, words().count { it.first == overview })
        // The whole synopsis is the list's last item, after the episodes.
        val list = compose.onNode(hasScrollAction().and(SemanticsMatcher("vertical") { it.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange) != null }))
        list.performScrollToNode(hasText("8. High Water"))
        list.performScrollToNode(hasText("About"))
        val about = bounds(compose.onNodeWithText("About").fetchSemanticsNode())
        compose.onAllNodes(hasText("8. High Water"), useUnmergedTree = true).fetchSemanticsNodes().forEach {
            assertTrue("the synopsis comes after the last episode", bounds(it).bottom <= about.top)
        }
        list.performScrollToIndex(0)
        assertEquals("Resume S1 E4", compose.onNode(hasText("Resume S1 E4", substring = true)).fetchSemanticsNode().config[SemanticsProperties.Text].joinToString().trim())
        // The episode under way, with its time left (further down the list).
        compose.onNode(hasScrollAction().and(SemanticsMatcher("vertical") { it.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange) != null }))
            .performScrollToNode(hasText("4. Low Water"))
        compose.onNodeWithText("42m · 29 min left", useUnmergedTree = true).assertExists()
        check(Case("clamshell-series-standard", season, 498, marquee = false, resume = resume))
        check(Case("clamshell-series-meridian", season, 498, marquee = false, meridian = true, resume = resume))
        check(Case("clamshell-film-marquee", film, 498))
        check(Case("clamshell-film-standard", film, 498, marquee = false))
        // The title's logo in the name's place, inside the same bounds.
        TitleLogos.measured.evictAll()
        val logo = Case("clamshell-film-logo", film.copy(item = film.item.copy(logo = "/art/backdrop-logo.png")), 498)
        show(logo)
        val deadline = System.nanoTime() + 20_000_000_000
        while (compose.onAllNodesWithTag("title-logo", useUnmergedTree = true).fetchSemanticsNodes().isEmpty()) {
            assertTrue("the logo never arrived", System.nanoTime() < deadline)
            Thread.sleep(10)
            show(logo)
        }
        check(logo)
        val hinge = 498 * density
        assertTrue("the logo is above the hinge", bounds(compose.onNodeWithTag("title-logo", useUnmergedTree = true).fetchSemanticsNode()).bottom <= hinge - 8 * density)
        check(Case("clamshell-long-title", longTitle, 498))
        check(Case("clamshell-no-artwork", noArt, 498, resume = resume))
        check(Case("clamshell-poster-only", posterOnly, 498, marquee = false))
        check(Case("clamshell-large-text", season, 498, resume = resume, fontScale = 1.3f))
        check(Case("clamshell-largest-text", season, 498, resume = resume, fontScale = 2f))
        check(Case("clamshell-largest-text-standard", film, 498, marquee = false, fontScale = 2f))
        // Under the shell's 80 dp navigation bar: measured from the page, not the window.
        check(Case("clamshell-under-navigation-bar", season, 498, resume = resume, navigationBar = 80))
        check(Case("clamshell-flat", season, 498, resume = resume, flat = true))
        compose.onNodeWithText("Resume S1 E4", substring = true).assertExists()
    }

    // A Pixel 10 Pro Fold's inner screen on a table, hinge across the middle.
    @Test
    @Config(qualifiers = "w852dp-h883dp-xhdpi")
    fun bookFoldableOnATable() {
        check(Case("fold-series-marquee", season, 441, resume = resume))
        check(Case("fold-series-standard", season, 441, marquee = false, resume = resume))
        check(Case("fold-film-marquee", film, 441))
        check(Case("fold-film-standard", film, 441, marquee = false))
        check(Case("fold-long-title", longTitle, 441, marquee = false))
        check(Case("fold-no-artwork", noArt, 441, marquee = false, resume = resume))
        check(Case("fold-poster-only", posterOnly, 441))
        check(Case("fold-large-text", season, 441, resume = resume, fontScale = 1.3f))
        check(Case("fold-largest-text", film, 441, fontScale = 2f))
    }

    // Folding and unfolding on the page: the same list, scrolled where it was,
    // with what was opened still open.
    @Test
    @Config(qualifiers = "w408dp-h997dp-port-xxhdpi")
    fun foldingKeepsThePlace() {
        show(Case("keep~flat", season, 498, resume = resume, flat = true))
        compose.onNode(hasScrollAction().and(SemanticsMatcher("vertical") { it.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange) != null }))
            .performScrollToNode(hasText("7. Neap"))
        val before = bounds(compose.onNodeWithText("7. Neap").fetchSemanticsNode())
        show(Case("keep~half", season, 498, resume = resume))
        compose.onNodeWithText("7. Neap").assertExists()
        show(Case("keep~flat", season, 498, resume = resume, flat = true))
        assertEquals("the list came back where it was", before.top, bounds(compose.onNodeWithText("7. Neap").fetchSemanticsNode()).top, 2f)

        // An Info section opened flat stays open half folded and back.
        show(Case("info~flat", film, 498, flat = true))
        val list = compose.onNode(hasScrollAction().and(SemanticsMatcher("vertical") { it.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange) != null }))
        list.performScrollToNode(hasText("Audio · ", substring = true))
        compose.onNode(hasText("Audio · ", substring = true)).performClick()
        compose.waitForIdle()
        list.performScrollToNode(hasText("Find audio tracks"))
        show(Case("info~half", film, 498))
        list.performScrollToNode(hasText("Find audio tracks"))
        show(Case("info~flat", film, 498, flat = true))
        list.performScrollToNode(hasText("Find audio tracks"))
    }

    // Keyboard and d-pad: Down from Back, above the hinge, reaches the primary action below it.
    @Test
    @Config(qualifiers = "w408dp-h997dp-port-xxhdpi")
    fun downFromBackReachesThePrimaryAction() {
        show(Case("focus", season, 498, resume = resume))
        // Buttons take focus in keyboard mode, which a key press starts on a phone.
        compose.runOnIdle { @OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class) inputMode.requestInputMode(androidx.compose.ui.input.InputMode.Keyboard) }
        val back = compose.onNodeWithContentDescription("Back")
        back.requestFocus()
        back.assertIsFocused()
        compose.onRoot().performKeyInput { pressKey(Key.DirectionDown) }
        compose.waitForIdle()
        compose.onNode(hasText("Resume S1 E4", substring = true).and(SemanticsMatcher("clickable") { it.config.getOrNull(SemanticsActions.OnClick) != null }))
            .assertIsFocused()
    }
}

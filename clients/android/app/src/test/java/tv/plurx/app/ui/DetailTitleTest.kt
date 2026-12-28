package tv.plurx.app.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.drawable.BitmapDrawable
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.Density
import androidx.test.core.app.ApplicationProvider
import coil.Coil
import coil.ImageLoader
import coil.decode.DataSource
import coil.intercept.Interceptor
import coil.request.ErrorResult
import coil.request.ImageResult
import coil.request.SuccessResult
import kotlinx.coroutines.CompletableDeferred
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

/**
 * The real item page's title: the logo takes the name's place only when it
 * loads and can be read, nothing moves when it does, and the name is always
 * there for a screen reader. With PLURX_SCREENSHOT_DIR set each page is also
 * written there as a PNG.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w408dp-h900dp-port-xhdpi")
class DetailTitleTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private data class Page(
        val name: String,
        val logo: String?,
        val layout: ViewerLayout = ViewerLayout.Marquee,
        val dark: Boolean = true,
        val fontScale: Float = 1f,
    )

    private var shown by mutableStateOf<Page?>(null)
    private lateinit var vm: AppViewModel
    private var gate: CompletableDeferred<Unit>? = null
    private val answered: MutableSet<String> = java.util.concurrent.ConcurrentHashMap.newKeySet()

    @Before
    fun setUp() {
        TitleLogos.measured.evictAll()
        answered.clear()
        val app = ApplicationProvider.getApplicationContext<Application>()
        Coil.setImageLoader(
            ImageLoader.Builder(app).components {
                add(object : Interceptor {
                    override suspend fun intercept(chain: Interceptor.Chain): ImageResult {
                        val path = chain.request.data.toString()
                        val request = chain.request.newBuilder().crossfade(false).build()
                        if ("logo" !in path) return SuccessResult(BitmapDrawable(app.resources, picture(320, 180) { it.drawColor(0xFF34506B.toInt()) }), request, DataSource.MEMORY)
                        gate?.await()
                        answered += path
                        if ("broken" in path) return ErrorResult(null, request, IllegalStateException("no logo"))
                        val ink = if ("black" in path) Color.BLACK else Color.WHITE
                        return SuccessResult(BitmapDrawable(app.resources, if ("corner" in path) corner() else wordmark(ink)), request, DataSource.MEMORY)
                    }
                })
            }.build(),
        )
        tv.plurx.app.data.offline.OfflineDownloads.initialize(app)
        tv.plurx.app.data.offline.OfflineBooks.initialize(app)
        vm = AppViewModel(app)
    }

    @After
    fun tearDown() = Coil.reset()

    private fun picture(width: Int, height: Int, draw: (Canvas) -> Unit): Bitmap =
        Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { draw(Canvas(it)) }

    private fun wordmark(ink: Int) = picture(500, 160) {
        it.drawText("SALTMARSH", 10f, 120f, Paint(Paint.ANTI_ALIAS_FLAG).apply { color = ink; textSize = 84f; isFakeBoldText = true })
    }

    /** Ink only at the right, so a name still drawn under it would show. */
    private fun corner() = picture(500, 160) { it.drawRect(440f, 0f, 500f, 160f, Paint().apply { color = Color.WHITE }) }

    private fun show(page: Page) {
        val first = shown == null
        shown = page
        if (first) compose.setContent { shown?.let { key(it.name) { Content(it) } } }
        settle()
        System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)?.let { dir ->
            dir.mkdirs()
            val root = compose.activity.window.decorView
            val image = picture(root.width, root.height) { root.draw(it) }
            File(dir, "title-${page.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
    }

    /** Until the page's logo has been answered and, unless it was refused, measured. */
    private fun settle() {
        val logo = shown?.logo
        val deadline = System.nanoTime() + 20_000_000_000
        do {
            org.robolectric.shadows.ShadowLooper.idleMainLooper(1, java.util.concurrent.TimeUnit.SECONDS)
            compose.mainClock.advanceTimeBy(300)
            compose.waitForIdle()
            val waiting = logo != null && shown!!.fontScale < 1.5f && gate?.isCompleted != false &&
                (answered.none { logo in it } || ("broken" !in logo && TitleLogos.measured.snapshot().keys.none { logo in it.first }))
            if (waiting) {
                assertTrue("the logo was never answered", System.nanoTime() < deadline)
                Thread.sleep(10)
            }
        } while (waiting)
        // The answer reaches the page, and the fade ends.
        repeat(3) {
            org.robolectric.shadows.ShadowLooper.idleMainLooper(1, java.util.concurrent.TimeUnit.SECONDS)
            compose.mainClock.advanceTimeBy(300)
            compose.waitForIdle()
        }
    }

    @androidx.compose.runtime.Composable
    private fun Content(page: Page) {
        val theme = when (page.layout) {
            ViewerLayout.Marquee -> ThemeId.Marquee
            ViewerLayout.Meridian -> ThemeId.Meridian
            else -> ThemeId.Classic
        }
        CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, page.fontScale)) {
            PlurxTheme(theme, if (page.dark) Appearance.Dark else Appearance.Light) {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    DetailContent(
                        vm = vm, layout = page.layout, detail = film(page.logo), seriesPlayback = null,
                        onPlay = { _, _, _, _ -> }, onOpenItem = {}, onViewPhoto = {}, onRead = { _, _ -> }, onReadPdf = { _, _ -> },
                        onMakeChannel = {}, onWatchedChanged = {}, onBack = {},
                    )
                }
            }
        }
    }

    private fun film(logo: String?) = ItemDetail(
        item = Item(id = 20, kind = "movie", title = "Saltmarsh", year = 2024, overview = "A fishing town keeps its secrets.",
            backdrop = "/art/backdrop.jpg", poster = "/art/poster.jpg", logo = logo),
        files = listOf(MediaFileDto(id = 30, filename = "Saltmarsh (2024).mkv", duration_ms = 3_726_000, width = 3840, height = 2160, video_codec = "hevc")),
    )

    private fun assertLogo(page: Page, expected: Boolean) {
        show(page)
        compose.onAllNodesWithTag("title-logo", useUnmergedTree = true).assertCountEquals(if (expected) 1 else 0)
        // The name is in the page either way.
        compose.onNodeWithText("Saltmarsh").fetchSemanticsNode()
    }

    @Test
    fun aReadableLogoTakesTheNamesPlaceInEveryLayout() {
        ViewerLayout.entries.forEach { layout -> assertLogo(Page("logo-$layout", "/art/logo-white.png", layout), true) }
    }

    @Test
    @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aTelevisionShowsIt() = assertLogo(Page("logo-television", "/art/logo-white.png"), true)

    @Test
    fun theNameStaysWithoutAUsableLogo() {
        assertLogo(Page("none", null), false)
        assertLogo(Page("broken", "/art/logo-broken.png"), false)
        assertLogo(Page("black-on-dark", "/art/logo-black.png"), false)
        assertLogo(Page("white-on-light", "/art/logo-white.png", dark = false), false)
        assertLogo(Page("large-text", "/art/logo-white.png", fontScale = 1.5f), false)
        assertLogo(Page("black-on-light", "/art/logo-black.png", dark = false), true)
    }

    @Test
    fun theNameIsNotDrawnUnderTheLogo() {
        val lit = {
            val name = compose.onNodeWithText("Saltmarsh").fetchSemanticsNode().boundsInRoot
            val root = compose.activity.window.decorView
            val image = picture(root.width, root.height) { root.draw(it) }
            (name.left.toInt() until name.right.toInt()).sumOf { x ->
                (name.top.toInt() until name.bottom.toInt()).count { y -> Color.luminance(image.getPixel(x, y)) > 0.5f }
            }
        }
        assertLogo(Page("no-logo", null), false)
        assertTrue("the name is drawn without a logo", lit() > 100)
        assertLogo(Page("corner", "/art/logo-corner.png"), true)
        assertEquals("the name is still drawn under the logo", 0, lit())
    }

    @Test
    fun nothingMovesWhenTheLogoArrives() {
        gate = CompletableDeferred()
        assertLogo(Page("waiting", "/art/logo-white.png"), false)
        val overview = { compose.onNodeWithText("A fishing town keeps its secrets.").fetchSemanticsNode().boundsInRoot }
        val before = overview()
        gate!!.complete(Unit)
        settle()
        compose.onAllNodesWithTag("title-logo", useUnmergedTree = true).assertCountEquals(1)
        assertEquals(before, overview())
    }

    @Test
    fun inkIsMeasuredByWhatCanBeSeen() {
        val black = 0.0
        val white = 1.0
        assertTrue(TitleLogoInk.of(wordmark(Color.WHITE))!!.isLegible(black))
        assertFalse(TitleLogoInk.of(wordmark(Color.WHITE))!!.isLegible(white))
        assertFalse(TitleLogoInk.of(wordmark(Color.BLACK))!!.isLegible(black))
        // A third bright, the rest lost in the page: not enough.
        val mostlyBlack = picture(90, 30) { canvas ->
            canvas.drawColor(Color.BLACK)
            canvas.drawRect(0f, 0f, 30f, 30f, Paint().apply { color = Color.WHITE })
        }
        assertFalse(TitleLogoInk.of(mostlyBlack)!!.isLegible(black))
        // Nothing visible, or only a faint glow.
        assertNull(TitleLogoInk.of(picture(40, 40) {}))
        assertNull(TitleLogoInk.of(picture(40, 40) { it.drawColor(0x20FFFFFF) }))
    }
}

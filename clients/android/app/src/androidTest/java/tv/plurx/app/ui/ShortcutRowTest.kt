package tv.plurx.app.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.view.KeyEvent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toSize
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.TelevisionRemote
import tv.plurx.app.TelevisionSurface
import tv.plurx.app.data.Item
import tv.plurx.app.data.Library
import tv.plurx.app.data.Session
import tv.plurx.app.data.ShortcutTarget
import tv.plurx.app.data.ShortcutTile
import tv.plurx.app.data.shortcutArtwork
import tv.plurx.app.ui.components.shelfTestTag
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

/**
 * Home's row of picture cards (docs/features/HOME-LIBRARY-PLACEMENT.md §2.1):
 * a library of films, a library of clips, Live TV and a custom row.
 */
class ShortcutRowTest {
    @get:Rule
    val compose = createComposeRule()

    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val pictures = File(context.cacheDir, "shortcut-row-test")
    private var savedOrigin = ""
    private val opened = mutableListOf<ShortcutTarget>()
    private lateinit var tiles: List<ShortcutTile>

    @Before
    fun drawTheArtwork() {
        // No server: a picture's path is then its whole address, and these are files.
        savedOrigin = Session.origin
        Session.origin = ""
        pictures.mkdirs()
        val films = listOf(Color.RED, Color.GREEN, Color.BLUE).mapIndexed { index, color ->
            Item(id = 1L + index, kind = "movie", title = "Film $index", poster = picture("film$index", 400, 600, color))
        }
        val clips = listOf(Item(id = 11, kind = "video", title = "Clip", backdrop = picture("clip", 1280, 720, Color.MAGENTA)))
        val picks = listOf(Color.YELLOW, Color.CYAN).mapIndexed { index, color ->
            Item(id = 21L + index, kind = "show", title = "Pick $index", poster = picture("pick$index", 400, 600, color))
        }
        fun library(id: Long, name: String, kind: String, items: List<Item>) = ShortcutTile(
            "library:$id", name, "On this server", ShortcutTarget.LocalLibrary(Library(id, name, kind)), shortcutArtwork(items),
        )
        tiles = listOf(
            library(1, "Films", "movie", films),
            library(2, "Home videos", "home_video", clips),
            ShortcutTile("dest:live_tv", "Live TV", null, ShortcutTarget.LiveTv),
            ShortcutTile("row:5", "Staff picks", "2 titles", ShortcutTarget.Row(5, "Staff picks"), shortcutArtwork(picks)),
        )
        assertEquals(listOf(3, 1, 0, 2), tiles.map { it.artwork.size })
    }

    @After
    fun restore() {
        // Touch mode is the whole device's, and it outlives the test that set it: nothing after this could take focus.
        InstrumentationRegistry.getInstrumentation().setInTouchMode(false)
        Session.origin = savedOrigin
        pictures.deleteRecursively()
    }

    private fun picture(name: String, width: Int, height: Int, color: Int): String {
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        canvas.drawColor(color)
        // A disc, so that a stretched or squeezed picture shows as one.
        canvas.drawCircle(width / 2f, height / 2f, width / 4f, Paint(Paint.ANTI_ALIAS_FLAG).apply { this.color = Color.WHITE })
        val file = File(pictures, "$name.png")
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        bitmap.recycle()
        return "file://${file.absolutePath}"
    }

    @Composable
    private fun TheRow(cardWidth: Dp, row: FocusRequester? = null, previous: FocusRequester? = null, next: FocusRequester? = null) =
        ShortcutRow(tiles, cardWidth, row, previous, next) { opened += it }

    private fun tile(title: String): SemanticsNodeInteraction = compose.onNode(hasText(title) and hasClickAction())

    /** Layout bounds: not clipped to what is visible, and not grown by the focus scale. */
    private fun SemanticsNode.layoutRect() = Rect(positionInRoot, size.toSize())

    private fun Rect.holds(inner: Rect) =
        inner.left >= left - 1 && inner.top >= top - 1 && inner.right <= right + 1 && inner.bottom <= bottom + 1

    private fun assertShape(tile: ShortcutTile, cardWidth: Dp): IntSize {
        val node = tile(tile.title).fetchSemanticsNode()
        val density = node.layoutInfo.density.density
        val size = node.size
        assertEquals("${tile.title} is the width it was given", cardWidth.value, size.width / density, 1f)
        assertEquals("${tile.title} is 16:9", size.width * 9f / 16f / density, size.height / density, 1f)
        return size
    }

    private fun assertLabelAndIcon(tile: ShortcutTile) {
        val card = tile(tile.title).fetchSemanticsNode().layoutRect()
        for (words in listOfNotNull(tile.title, tile.line)) {
            // "On this server" is on two tiles: the one inside this card.
            val matches = compose.onAllNodes(hasText(words), useUnmergedTree = true)
            val here = matches.fetchSemanticsNodes().map { card.holds(it.layoutRect()) }.withIndex().filter { it.value }
            assertEquals("\"$words\" lies inside ${tile.title}", 1, here.size)
            val text = matches[here.single().index]
            text.assertIsDisplayed()
            val layouts = mutableListOf<TextLayoutResult>()
            text.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
            val layout = layouts.single()
            assertFalse("\"$words\" is not cut short", layout.isLineEllipsized(0))
            assertFalse("\"$words\" is not cut off", layout.didOverflowHeight)
        }
        val icons = compose.onAllNodes(hasTestTag(SHORTCUT_ICON_TAG), useUnmergedTree = true)
        val here = icons.fetchSemanticsNodes().map { card.holds(it.layoutRect()) }.withIndex().filter { it.value }
        assertEquals("icon on ${tile.title}", if (tile.artwork.isEmpty()) 1 else 0, here.size)
        if (here.isEmpty()) return
        val icon = icons[here.single().index]
        icon.assertIsDisplayed()
        val title = compose.onNode(hasText(tile.title), useUnmergedTree = true).fetchSemanticsNode().layoutRect()
        assertTrue("the icon stays above the title", icon.fetchSemanticsNode().layoutRect().bottom <= title.top)
    }

    /** Each picture's own colour, above the label's scrim and beside its disc. */
    private fun assertPictures(title: String, vararg colors: Int) {
        val wanted = colors.toList()
        var seen = emptyList<Int>()
        fun look(): Boolean {
            val pixels = tile(title).captureToImage().toPixelMap()
            seen = wanted.indices.map { index ->
                val color = pixels[pixels.width * (index * 10 + 1) / (wanted.size * 10), pixels.height * 12 / 100]
                Color.rgb(color.red.level(), color.green.level(), color.blue.level())
            }
            return seen == wanted
        }
        runCatching { compose.waitUntil(5_000) { look() } }
        assertEquals("the pictures on $title, left to right", wanted, seen)
    }

    private fun Float.level() = if (this > 0.6f) 255 else if (this < 0.3f) 0 else 128

    @Test
    fun televisionCardsAreSixteenByNineAndCarryTheirLabels() {
        compose.setContent {
            // Wide enough for all four at once, whatever screen runs this.
            val density = context.resources.displayMetrics.widthPixels / 960f
            CompositionLocalProvider(LocalDensity provides Density(density)) {
                TelevisionSurface { TheRow(TELEVISION_CARD) }
            }
        }

        val sizes = tiles.map { assertShape(it, TELEVISION_CARD) }
        assertEquals("all one size", 1, sizes.distinct().size)
        tiles.forEach(::assertLabelAndIcon)
        assertPictures("Films", Color.RED, Color.GREEN, Color.BLUE)
        assertPictures("Home videos", Color.MAGENTA)
        assertPictures("Staff picks", Color.YELLOW, Color.CYAN)
    }

    @Test
    fun theRemoteWalksTheRowAndComesBackToTheCardItLeft() {
        val remote = TelevisionRemote(compose)
        val above = FocusRequester()
        val row = FocusRequester()
        val below = FocusRequester()
        remote.connect()
        compose.setContent {
            val density = context.resources.displayMetrics.widthPixels / 960f
            CompositionLocalProvider(LocalDensity provides Density(density)) {
                TelevisionSurface {
                    Column(Modifier.fillMaxSize()) {
                        // Above and below sit under the first card, so only the
                        // row's own memory can bring the remote back to a later one.
                        Button({}, Modifier.focusRequester(above).focusProperties { down = row }) { Text("Above") }
                        // Something on each side that the row's ends must not reach.
                        Row {
                            Button({}) { Text("West") }
                            Box(Modifier.width(720.dp)) { TheRow(TELEVISION_CARD, row, above, below) }
                            Button({}) { Text("East") }
                        }
                        Button({}, Modifier.focusRequester(below).focusProperties { up = row }) { Text("Below") }
                    }
                }
            }
        }
        fun expect(title: String) = remote.awaitFocus("expected $title") { it.contains(title) }

        compose.runOnIdle { above.requestFocus() }
        expect("Above")
        remote.down()
        expect("Films")
        remote.left()
        expect("Films")
        for (title in listOf("Home videos", "Live TV", "Staff picks")) {
            remote.right()
            expect(title)
        }
        remote.right()
        expect("Staff picks")
        remote.left()
        expect("Live TV")

        remote.down()
        expect("Below")
        remote.up()
        expect("Live TV")
        remote.up()
        expect("Above")
        remote.down()
        expect("Live TV")

        remote.left()
        remote.left()
        expect("Films")
        for (tile in tiles) {
            expect(tile.title)
            compose.runOnIdle { opened.clear() }
            remote.press(KeyEvent.KEYCODE_ENTER)
            compose.runOnIdle { assertEquals("Enter on ${tile.title}", listOf(tile.target), opened.toList()); opened.clear() }
            remote.select()
            compose.runOnIdle { assertEquals("Center on ${tile.title}", listOf(tile.target), opened.toList()) }
            remote.right()
        }
    }

    @Test
    fun touchCardsAreSixteenByNineAndATapOpensTheirTarget() {
        InstrumentationRegistry.getInstrumentation().setInTouchMode(true)
        compose.setContent { PlurxTheme { TheRow(TOUCH_CARD) } }

        val sizes = tiles.map { tile ->
            compose.onNodeWithTag(shelfTestTag("Shortcuts")).performScrollToNode(hasText(tile.title))
            tile(tile.title).assertIsDisplayed()
            assertLabelAndIcon(tile)
            val size = assertShape(tile, TOUCH_CARD)
            compose.runOnIdle { opened.clear() }
            tile(tile.title).performClick()
            compose.runOnIdle { assertEquals("tap on ${tile.title}", listOf(tile.target), opened.toList()) }
            size
        }
        assertEquals("all one size", 1, sizes.distinct().size)
    }

    private companion object {
        /** Encore's television still, the narrowest card the row is given there. */
        val TELEVISION_CARD = 176.dp
        val TOUCH_CARD = 240.dp
    }
}

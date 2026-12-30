package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import kotlinx.coroutines.MainScope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.Item
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.data.Page
import tv.plurx.app.data.ViewerPreferences

/** A library in Encore on a television (contract §5.1): one line above the posters, reached with Up from any of them. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreLibraryTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private var refuse = false

    private fun library() {
        val films = (0..99).map { Item(id = it + 1L, kind = "movie", title = "Film %03d".format(it), sort_title = "film %03d".format(it), year = 2020) }
        val pagers = mutableMapOf<String, LibraryPager>()
        rig.host {
            LibraryScreen(
                listOf(1), "Movies", ViewerPreferences(libraryPresentation = LibraryPresentation.Grid), "movie",
                { sort -> pagers.getOrPut(sort) { LibraryPager(listOf(1), sort, MainScope()) { _, offset, _ -> if (refuse) error("The server is away") else Page(films.drop(offset), total = films.size) } } },
                onOpenItem = {}, onBack = {}, onPresenceChange = {},
            )
        }
        rig.await(if (refuse) "The server is away" else "Film 000")
    }

    @Test fun itArrivesOnTheFirstPosterWithEveryChoiceNamed() {
        library()
        assertTrue(rig.focused, rig.focused.contains("Film 000"))
        assertTrue(rig.shows("100 movies"))
        rig.press(Key.DirectionUp)
        assertEquals("Find a title", rig.focused)
        val line = (1..4).map { rig.press(Key.DirectionRight); rig.focused }
        assertEquals(listOf("Sort Title", "Show All", "Files On disk", "View Grid"), line)
        // The shell's Settings is above the end of the line, not after it.
        rig.press(Key.DirectionRight)
        assertEquals("View Grid", rig.focused)
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.contains("Film 0"))
    }

    @Test fun closingASearchKeepsFocusOnTheControlThatClosedIt() {
        library()
        rig.press(Key.DirectionUp)
        rig.press(Key.DirectionCenter)
        assertEquals("Find a title", rig.focused)
        rig.press(Key.DirectionRight)
        assertEquals("Close search", rig.focused)
        rig.press(Key.DirectionCenter)
        assertEquals("Find a title", rig.focused)
    }

    @Test fun aLibraryThatCannotLoadOffersOneFocusedWayOn() {
        refuse = true
        library()
        assertTrue(rig.shows("The server is away"))
        assertEquals("Try again", rig.focused)
        refuse = false
        rig.press(Key.DirectionCenter)
        rig.await("Film 000")
    }

    @Test @org.robolectric.annotation.GraphicsMode(org.robolectric.annotation.GraphicsMode.Mode.NATIVE)
    fun focusOnBackKeepsToItsCircle() {
        rig.host { EncoreLibraryToolbar("Films", "840 movies", {}, null, {}, {}, {}, androidx.compose.ui.Modifier, androidx.compose.ui.Modifier) { } }
        fun corners(): List<Int> {
            val root = compose.activity.window.decorView
            val image = android.graphics.Bitmap.createBitmap(root.width, root.height, android.graphics.Bitmap.Config.ARGB_8888).also { root.draw(android.graphics.Canvas(it)) }
            val chip = compose.onNode(hasContentDescription("Back") and hasClickAction()).fetchSemanticsNode().boundsInWindow
            return listOf(chip.left + 3 to chip.top + 3, chip.right - 4 to chip.top + 3, chip.left + 3 to chip.bottom - 4, chip.right - 4 to chip.bottom - 4)
                .map { (x, y) -> image.getPixel(x.toInt(), y.toInt()) }
        }
        rig.focus("Find a title")
        val before = corners()
        rig.focus("Back")
        assertEquals("Back", rig.focused)
        assertEquals(before, corners())
    }

    @Test fun countsAreInWords() {
        assertEquals("1,840 movies", libraryCount(200, 1840, "movie", whole = true, complete = false))
        assertEquals("1 show", libraryCount(1, 1, "show", whole = true, complete = true))
        assertEquals("12 of 840 movies", libraryCount(12, 840, "movie", whole = false, complete = true))
        assertEquals("3 so far of 840 titles", libraryCount(3, 840, null, whole = false, complete = false))
    }
}

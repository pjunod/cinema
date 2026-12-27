package tv.plurx.app.ui

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The library's controls are one toolbar row outside the titles, and a TV lands on the first poster. */
class LibraryToolbarTest {
    private val screen: String = listOf(
        File("app/src/main/java/tv/plurx/app/ui/LibraryScreen.kt"),
        File("src/main/java/tv/plurx/app/ui/LibraryScreen.kt"),
        File("clients/android/app/src/main/java/tv/plurx/app/ui/LibraryScreen.kt"),
    ).firstOrNull(File::isFile)?.readText() ?: error("LibraryScreen.kt source not found")

    @Test fun theToolbarIsOneInstanceOutsideTheTitles() {
        // A toolbar drawn per content state was rebuilt when the titles changed
        // state, dropping the focused chip or search field; one drawn as a lazy
        // item left composition, with Back and the group index, once scrolled.
        assertEquals(1, Regex("""remoteAction\("library:back"""").findAll(screen).count())
        assertFalse(screen.contains("\"library-toolbar\""))
        val toolbar = screen.indexOf("remoteAction(\"library:back\"")
        assertTrue(toolbar < screen.indexOf("LazyVerticalGrid("))
        assertTrue(toolbar < screen.indexOf("rows -> LazyColumn("))
    }

    @Test fun theChipsScrollSidewaysOnEveryFormFactor() {
        assertTrue(screen.contains("modifier.horizontalScroll(rememberScrollState())"))
        assertTrue(screen.contains("if (!compact) chipRow(Modifier.weight(1f))"))
        assertTrue(screen.contains("if (compact) chipRow("))
    }

    @Test fun televisionArrivalMovesFromBackToTheFirstPosterOnce() {
        assertTrue(libraryArrivalFocusOnPoster(television = true, arrivalDone = false, backFocused = true, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = true, arrivalDone = true, backFocused = true, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = true, arrivalDone = false, backFocused = false, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = true, arrivalDone = false, backFocused = true, hasTitles = false))
        assertFalse(libraryArrivalFocusOnPoster(television = false, arrivalDone = false, backFocused = true, hasTitles = true))
    }

    @Test fun aReturnGoesToTheOpenedTitleOrTheOneInItsPlace() {
        val shown = listOf(1L, 2L, 3L)
        assertEquals(2L, libraryReturnTitle(2, 1, shown, complete = false))
        // It may only not have loaded yet, so wait rather than land elsewhere.
        assertEquals(null, libraryReturnTitle(9, 8, shown, complete = false))
        assertEquals(3L, libraryReturnTitle(9, 8, shown, complete = true))
        assertEquals(2L, libraryReturnTitle(9, 1, shown, complete = false))
        assertEquals(null, libraryReturnTitle(null, 0, shown, complete = true))
        assertEquals(null, libraryReturnTitle(9, 0, emptyList(), complete = true))
    }
}

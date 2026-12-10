package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The library's controls are the first item of its one scroll container, and a TV lands on the first poster. */
class LibraryToolbarTest {
    @Test fun titlesSitAfterTheToolbarItem() {
        assertEquals(1, LIBRARY_TOOLBAR_ITEMS)
        assertEquals(1, libraryLazyIndex(0))
        assertEquals(41, libraryLazyIndex(40))
    }

    @Test fun prefetchCountsTitlesNotTheToolbar() {
        assertEquals(-1, libraryLastVisibleTitle(null))
        assertEquals(-1, libraryLastVisibleTitle(0))
        assertEquals(17, libraryLastVisibleTitle(18))
        assertEquals(libraryPrefetchExclusive(17, 6), libraryPrefetchExclusive(libraryLastVisibleTitle(18), 6))
        assertEquals(0, libraryPrefetchExclusive(libraryLastVisibleTitle(0), 6))
    }

    @Test fun televisionArrivalMovesFromBackToTheFirstPosterOnce() {
        assertTrue(libraryArrivalFocusOnPoster(television = true, rows = false, arrivalDone = false, backFocused = true, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = true, rows = false, arrivalDone = true, backFocused = true, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = true, rows = false, arrivalDone = false, backFocused = false, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = true, rows = false, arrivalDone = false, backFocused = true, hasTitles = false))
        assertFalse(libraryArrivalFocusOnPoster(television = true, rows = true, arrivalDone = false, backFocused = true, hasTitles = true))
        assertFalse(libraryArrivalFocusOnPoster(television = false, rows = false, arrivalDone = false, backFocused = true, hasTitles = true))
    }
}

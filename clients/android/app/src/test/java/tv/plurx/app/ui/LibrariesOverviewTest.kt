package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.Item
import tv.plurx.app.data.Library
import java.util.Locale

class LibrariesOverviewTest {
    private val libraries = listOf(Library(3, "Movies", "movies"), Library(7, "Series", "shows"), Library(9, "Shelf", "books"))

    @Test fun theCountLineNamesTheKindAndGroupsThousands() {
        assertEquals("1,284 movies", libraryCountLine("movies", 1284, Locale.US))
        assertEquals("1 movie", libraryCountLine("movies", 1, Locale.US))
        assertEquals("212 shows", libraryCountLine("shows", 212, Locale.US))
        assertEquals("1 show", libraryCountLine("shows", 1, Locale.US))
        assertEquals("1 title", libraryCountLine("home", 1, Locale.US))
        assertEquals("0 titles", libraryCountLine("recordings", 0, Locale.US))
    }

    @Test fun theHeaderCountsTitlesOnlyFromTotalsItHas() {
        assertEquals("3 libraries", librariesHeaderLine(libraries, emptyMap(), Locale.US))
        assertEquals("3 libraries · 1,496 titles", librariesHeaderLine(libraries, mapOf(3L to 1284, 7L to 212, 99L to 5), Locale.US))
        assertEquals("1 library · 1 title", librariesHeaderLine(libraries.take(1), mapOf(3L to 1), Locale.US))
    }

    @Test fun newThisWeekSaysNoNumberItCannotKnow() {
        val now = 2_000_000_000L
        val day = 24 * 60 * 60L
        fun items(fresh: Int, old: Int) = (0 until fresh + old).map {
            Item(id = it.toLong(), kind = "movie", title = "$it", added_at = if (it < fresh) now - day else now - 8 * day)
        }
        assertNull(newThisWeekLine(items(0, 5), 5, now))
        assertNull(newThisWeekLine(listOf(Item(id = 1, kind = "movie", title = "undated")), 1, now))
        assertEquals("3 new this week", newThisWeekLine(items(3, 21), 900, now))
        assertEquals("24 new this week", newThisWeekLine(items(24, 0), 24, now))
        assertEquals("New this week", newThisWeekLine(items(24, 0), 900, now))
        assertEquals("New this week", newThisWeekLine(items(24, 0), null, now))
    }

    @Test fun defaultFocusIsTheLastOpenedLibraryThatStillExists() {
        assertEquals(0, defaultLibraryIndex(libraries, emptySet()))
        assertEquals(1, defaultLibraryIndex(libraries, lastOpenedIds("7")))
        assertEquals(1, defaultLibraryIndex(libraries, lastOpenedIds("9,7")))
        assertEquals(0, defaultLibraryIndex(libraries, lastOpenedIds("42")))
        assertEquals(emptySet<Long>(), lastOpenedIds(null))
    }
}

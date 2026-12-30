package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.Features
import tv.plurx.app.data.Library

/** What Encore's navigation holds on each device (ENCORE-DESIGN-CONTRACT.md §4.1). */
class EncoreShellTest {
    private fun library(id: Long, kind: String) = Library(id = id, name = "$kind $id", kind = kind)
    private val simple = listOf(library(1, "movie"), library(2, "show"))
    private fun ids(list: List<MeridianDestination>) = list.map { it.id }
    private fun tv(features: Features = Features(), libraries: List<Library> = simple, shared: Boolean = false) =
        encoreTabs(encoreDestinations(features, libraries, shared, television = true), FormFactor.Television)

    @Test fun aTelevisionHasOneMovieAndOneShowTab() {
        assertEquals(listOf("home", "movies", "shows", "live-tv", "search"), ids(tv().primary))
        assertEquals("settings", tv().trailing?.id)
        assertEquals(1L, libraryOfTab(MOVIES_ROUTE, simple)?.id)
        assertEquals(2L, libraryOfTab(SHOWS_ROUTE, simple)?.id)
        assertEquals(listOf("home", "movies", "live-tv", "search"), ids(tv(libraries = simple.take(1)).primary))
    }

    @Test fun anyOtherLibraryBringsTheLibrariesTabInstead() {
        val whole = listOf("home", "libraries", "live-tv", "search")
        assertEquals(whole, ids(tv(shared = true).primary))
        assertEquals(whole, ids(tv(libraries = simple + library(3, "movie")).primary))
        assertEquals(whole, ids(tv(libraries = simple + library(3, "music")).primary))
        assertEquals(whole, ids(tv(libraries = emptyList()).primary))
    }

    @Test fun aTelevisionNeverHoldsMoreThanFiveTabsOrLosesAView() {
        for (live in listOf(true, false)) for (recordings in listOf(true, false)) for (channels in listOf(true, false)) for (shared in listOf(true, false)) {
            val features = Features(live_tv = live, recordings = recordings, library_channels = channels, shared_libraries = shared)
            val tabs = tv(features, shared = shared)
            assertTrue(tabs.primary.size <= 5)
            assertTrue(tabs.overflow.isEmpty())
            val views = liveTvViews(features)
            assertEquals("$features", views.isNotEmpty(), tabs.primary.any { it.id in setOf("live-tv", "recordings", "library-channels") })
        }
        assertEquals(listOf("On now", "Guide", "Recordings", "Channels"), liveTvViews(Features()).map { it.label })
        assertTrue("live-tv" !in ids(tv(Features(live_tv = false)).primary))
    }

    @Test fun aPhoneKeepsItsFiveTabsWhateverElseTheServerHas() {
        for (features in listOf(Features(), Features(recordings = false, library_channels = false, shared_libraries = false))) {
            val tabs = encoreTabs(encoreDestinations(features, simple, false, television = false), FormFactor.Compact)
            assertEquals(listOf("home", "libraries", "live-tv", "search"), ids(tabs.primary))
            assertTrue(ids(tabs.overflow).containsAll(listOf("downloads", "settings")))
        }
    }

    @Test fun aTabletRailListsEverythingWithItsOwnIcon() {
        val rail = encoreTabs(encoreDestinations(Features(), simple, false, television = false), FormFactor.Expanded).primary
        assertEquals(listOf("Home", "Libraries", "Live TV", "Recordings", "Channels", "Search", "Downloads", "Settings"), rail.map { it.label })
        assertEquals(rail.size, rail.map { encoreIcon(it.id) }.toSet().size)
        assertEquals(listOf(LiveTvView.OnNow, LiveTvView.Guide), liveTvViews(Features(), rail = true))
        assertEquals("library-channels", encoreTabOf("library-channels?seedId={seedId}", rail)?.id)
        assertEquals("recordings", encoreTabOf("recordings", rail)?.id)
        assertEquals(LiveTvView.entries.toList(), liveTvViews(Features()))
    }

    @Test fun aPageWithoutItsOwnTabBelongsToTheOneThatHoldsIt() {
        val tabs = encoreDestinations(Features(), simple, false, television = true)
        assertEquals("live-tv", encoreTabOf("recordings", tabs)?.id)
        assertEquals("live-tv", encoreTabOf("library-channels?seedId={seedId}", tabs)?.id)
        assertEquals("movies", encoreTabOf("movies", tabs)?.id)
        assertNull(encoreTabOf("detail/{id}", tabs))
        val whole = encoreDestinations(Features(), simple, true, television = true)
        assertEquals("libraries", encoreTabOf("movies", whole)?.id)
        assertEquals("libraries", encoreTabOf("shared-libraries", whole)?.id)
    }
}

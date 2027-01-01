package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.TabletNavigation
import tv.plurx.app.data.Features

/** Marquee changes the container and uses the contract §4 order, never the destination list (contract §4). */
class MarqueeShellTest {
    private fun ids(list: List<MeridianDestination>) = list.map { it.id }

    @Test fun everyContainerKeepsTheExistingDestinationsInOrder() {
        for (television in listOf(false, true)) {
            val destinations = marqueeDestinations(meridianDestinations(Features(), television))
            assertEquals(ids(meridianDestinations(Features(), television)).toSet(), ids(destinations).toSet())
            for (form in FormFactor.entries.filter { (it == FormFactor.Television) == television }) {
                val tabs = marqueeTabs(destinations, form)
                val shown = tabs.primary + tabs.overflow + listOfNotNull(tabs.trailing)
                assertEquals("$form", ids(destinations).toSet(), ids(shown).toSet())
                assertEquals("$form", shown.size, destinations.size)
            }
        }
    }

    @Test fun tvKeepsSettingsOutOfThePillAsItsTrailingControl() {
        val tabs = marqueeTabs(marqueeDestinations(meridianDestinations(Features(), true)), FormFactor.Television)
        assertEquals("settings", tabs.trailing?.id)
        assertTrue(tabs.primary.none { it.id == "settings" })
        assertTrue(tabs.overflow.isEmpty())
    }

    @Test fun phonePillNeverCarriesMoreThanFiveTabs() {
        val full = marqueeTabs(marqueeDestinations(meridianDestinations(Features(), false)), FormFactor.Compact)
        assertEquals(listOf("home", "libraries", "live-tv", "search"), ids(full.primary))
        assertEquals(listOf("shared-libraries", "recordings", "library-channels", "downloads", "settings"), ids(full.overflow))
        val restricted = marqueeTabs(marqueeDestinations(meridianDestinations(Features(live_tv = false, recordings = false, library_channels = false, shared_libraries = false), false)), FormFactor.Compact)
        assertEquals(listOf("home", "libraries", "downloads", "search", "settings"), ids(restricted.primary))
        assertTrue(restricted.overflow.isEmpty())
        assertNull(restricted.trailing)
    }

    @Test fun marqueeUsesTheContractOrderAndLeavesMeridianAlone() {
        val meridian = meridianDestinations(Features(), false)
        assertEquals(listOf("home", "libraries", "search"), ids(meridian).take(3))
        assertEquals(
            listOf("home", "libraries", "shared-libraries", "live-tv", "recordings", "library-channels", "downloads", "search", "settings"),
            ids(marqueeDestinations(meridian)),
        )
        val tv = marqueeTabs(marqueeDestinations(meridianDestinations(Features(), true)), FormFactor.Television)
        assertEquals("search", ids(tv.primary).last())
    }

    @Test fun phonePillTopsUpFromTheRestWhenAPriorityDestinationIsAbsent() {
        val tabs = marqueeTabs(marqueeDestinations(meridianDestinations(Features(live_tv = false), false)), FormFactor.Compact)
        assertEquals(listOf("home", "libraries", "shared-libraries", "search"), ids(tabs.primary))
        assertEquals("settings", ids(tabs.overflow).last())
    }

    @Test fun onlyTheVisibleContainerReservesSpace() {
        assertEquals(MarqueeInsets(), MarqueeInsets())
        assertTrue(marqueeContentInsets(FormFactor.Compact).bottom.value > 0f)
        assertTrue(marqueeContentInsets(FormFactor.Expanded).start.value > 0f)
        val tv = marqueeContentInsets(FormFactor.Television)
        assertTrue(tv.top.value > MarqueeTvTop.value)
        assertEquals(0f, tv.start.value)
    }

    @Test fun aTabletsNavigationTakesRoomOnlyWhereItStands() {
        val rail = marqueeContentInsets(FormFactor.Expanded, TabletNavigation.Rail)
        assertEquals(marqueeContentInsets(FormFactor.Expanded), rail)
        assertEquals("an auto-hide rail comes out over the page", MarqueeInsets(), marqueeContentInsets(FormFactor.Expanded, TabletNavigation.AutoHide))
        val bar = marqueeContentInsets(FormFactor.Expanded, TabletNavigation.TopBar)
        assertEquals(0f, bar.start.value)
        assertTrue(bar.top.value > 0f)
        // The choice is a tablet's: a phone and a television keep their own.
        TabletNavigation.entries.forEach {
            assertEquals(marqueeContentInsets(FormFactor.Compact), marqueeContentInsets(FormFactor.Compact, it))
            assertEquals(marqueeContentInsets(FormFactor.Television), marqueeContentInsets(FormFactor.Television, it))
        }
        assertEquals(TabletNavigation.Rail, TabletNavigation.fromStorage(null))
        assertEquals(TabletNavigation.Rail, TabletNavigation.fromStorage("something-newer"))
        TabletNavigation.entries.forEach { assertEquals(it, TabletNavigation.fromStorage(it.storageValue)) }
    }

    @Test fun theTopBarTakesOnlyTheScrollItNeedsToLeaveAndReturn() {
        assertEquals(-30f, tuckedBy(0f, -30f, 100f))
        assertEquals(-100f, tuckedBy(-90f, -30f, 100f))
        assertEquals(0f, tuckedBy(-10f, 30f, 100f))
        val chrome = TabletChrome()
        val drag = androidx.compose.ui.input.nestedscroll.NestedScrollSource.UserInput
        fun scrolled(dy: Float) = chrome.scroll.onPreScroll(androidx.compose.ui.geometry.Offset(0f, dy), drag).y
        assertEquals("without a bar the page keeps all of its scroll", 0f, scrolled(-50f))
        assertEquals(1f, chrome.barShown)
        chrome.barRoom = 100f
        assertEquals(-60f, scrolled(-60f))
        assertEquals(0.4f, chrome.barShown, 0.001f)
        assertEquals("the rest of the drag is the page's", -40f, scrolled(-60f))
        assertEquals(0f, chrome.barShown)
        assertEquals(0f, scrolled(-60f))
        assertEquals("it returns as soon as the page is pulled back", 25f, scrolled(25f))
        chrome.railOpen = true
        chrome.rest()
        assertEquals(1f, chrome.barShown)
        assertTrue(!chrome.railOpen)
    }
}

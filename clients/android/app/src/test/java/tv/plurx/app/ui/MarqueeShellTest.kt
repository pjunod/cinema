package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.Features

/** Marquee changes the container, never the destination list or its order (contract §4). */
class MarqueeShellTest {
    private fun ids(list: List<MeridianDestination>) = list.map { it.id }

    @Test fun everyContainerKeepsTheExistingDestinationsInOrder() {
        for (television in listOf(false, true)) {
            val destinations = meridianDestinations(Features(), television)
            for (form in FormFactor.entries.filter { (it == FormFactor.Television) == television }) {
                val tabs = marqueeTabs(destinations, form)
                val shown = tabs.primary + tabs.overflow + listOfNotNull(tabs.trailing)
                assertEquals("$form", ids(destinations), ids(shown))
            }
        }
    }

    @Test fun tvKeepsSettingsOutOfThePillAsItsTrailingControl() {
        val tabs = marqueeTabs(meridianDestinations(Features(), true), FormFactor.Television)
        assertEquals("settings", tabs.trailing?.id)
        assertTrue(tabs.primary.none { it.id == "settings" })
        assertTrue(tabs.overflow.isEmpty())
    }

    @Test fun phonePillNeverCarriesMoreThanFiveTabs() {
        val full = marqueeTabs(meridianDestinations(Features(), false), FormFactor.Compact)
        assertEquals(4, full.primary.size)
        assertEquals(listOf("home", "libraries", "search"), ids(full.primary).take(3))
        val restricted = marqueeTabs(meridianDestinations(Features(live_tv = false, recordings = false, library_channels = false, shared_libraries = false), false), FormFactor.Compact)
        assertEquals(listOf("home", "libraries", "search", "downloads", "settings"), ids(restricted.primary))
        assertTrue(restricted.overflow.isEmpty())
        assertNull(restricted.trailing)
    }

    @Test fun onlyTheVisibleContainerReservesSpace() {
        assertEquals(MarqueeInsets(), MarqueeInsets())
        assertTrue(marqueeContentInsets(FormFactor.Compact).bottom.value > 0f)
        assertTrue(marqueeContentInsets(FormFactor.Expanded).start.value > 0f)
        val tv = marqueeContentInsets(FormFactor.Television)
        assertTrue(tv.top.value > MarqueeTvTop.value)
        assertEquals(0f, tv.start.value)
    }
}

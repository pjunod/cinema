package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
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
}

package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Where Info opens, what the stored setting records, and moving between pages. */
class PlaybackInfoNavigationTest {
    private val all = InfoPage.entries

    @Test
    fun theFourStoredValuesKeepWorking() {
        // Phones: Compact pins the strip; televisions open Overview and do not pin.
        assertEquals(InfoOpening.PinStrip, infoOpening(PlaybackStatsMode.Mini, television = false, live = false, pages = all, lastTopic = null))
        assertEquals(InfoOpening.Open(InfoPage.Overview), infoOpening(PlaybackStatsMode.Mini, television = true, live = false, pages = all, lastTopic = null))
        assertEquals(InfoOpening.Open(InfoPage.Overview), infoOpening(PlaybackStatsMode.Standard, television = true, live = false, pages = all, lastTopic = InfoPage.Audio))
        // Details opens the last topic this process visited, or Overview.
        assertEquals(InfoOpening.Open(InfoPage.Audio), infoOpening(PlaybackStatsMode.Details, television = false, live = false, pages = all, lastTopic = InfoPage.Audio))
        assertEquals(InfoOpening.Open(InfoPage.Overview), infoOpening(PlaybackStatsMode.Details, television = false, live = false, pages = all, lastTopic = null))
        assertEquals(InfoOpening.Open(InfoPage.Overview), infoOpening(PlaybackStatsMode.Details, television = false, live = false, pages = listOf(InfoPage.Overview, InfoPage.Diagnostics), lastTopic = InfoPage.Audio))
        assertEquals(InfoOpening.Open(InfoPage.Diagnostics), infoOpening(PlaybackStatsMode.Debug, television = true, live = false, pages = all, lastTopic = null))
        // Live TV always opens on Overview.
        PlaybackStatsMode.entries.forEach {
            assertEquals(InfoOpening.Open(InfoPage.Overview), infoOpening(it, television = false, live = true, pages = all, lastTopic = InfoPage.Picture))
        }
        assertEquals(listOf("mini", "standard", "details", "debug"), PlaybackStatsMode.entries.map { it.storageValue })
        assertEquals(PlaybackStatsMode.Standard, PlaybackStatsMode.fromStorage("unknown"))
    }

    @Test
    fun visitingAPageRecordsWhereTheViewerLeftIt() {
        assertEquals(PlaybackStatsMode.Standard, storedModeAfterVisit(InfoPage.Overview, PlaybackStatsMode.Debug, television = true))
        assertEquals(PlaybackStatsMode.Details, storedModeAfterVisit(InfoPage.Picture, PlaybackStatsMode.Standard, television = true))
        assertEquals(PlaybackStatsMode.Debug, storedModeAfterVisit(InfoPage.Diagnostics, PlaybackStatsMode.Standard, television = false))
        // A phone viewer's pinned strip survives browsing; a television never stores Compact.
        assertEquals(PlaybackStatsMode.Mini, storedModeAfterVisit(InfoPage.Audio, PlaybackStatsMode.Mini, television = false))
        assertEquals(PlaybackStatsMode.Details, storedModeAfterVisit(InfoPage.Audio, PlaybackStatsMode.Mini, television = true))
        assertEquals(PlaybackStatsMode.Mini, storedModeAfterPin(true))
        assertEquals(PlaybackStatsMode.Standard, storedModeAfterPin(false))
    }

    @Test
    fun leftAndRightStepThroughTopicsWithoutWrappingAndFocusReturnsToTheTopic() {
        val pages = listOf(InfoPage.Overview, InfoPage.Picture, InfoPage.Audio, InfoPage.Diagnostics)
        val navigator = PlaybackInfoNavigator()
        assertFalse("Overview does not page sideways", navigator.step(1, pages))
        navigator.open(InfoPage.Picture)
        assertTrue(navigator.step(1, pages))
        assertEquals(InfoPage.Audio, navigator.page)
        assertTrue(navigator.step(1, pages))
        assertEquals(InfoPage.Diagnostics, navigator.page)
        assertFalse("no wrap past the last page", navigator.step(1, pages))
        navigator.backToOverview()
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals(InfoPage.Diagnostics, navigator.returnTopic)
        navigator.open(InfoPage.Picture)
        assertTrue(navigator.step(-1, pages))
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals(InfoPage.Picture, navigator.returnTopic)
    }

    @Test
    fun aPageWhoseReadingsWentFallsBackToOverview() {
        val navigator = PlaybackInfoNavigator(InfoPage.Audio)
        navigator.setSubPage(2)
        assertEquals(2, navigator.subPage())
        navigator.reconcile(listOf(InfoPage.Overview, InfoPage.Diagnostics))
        assertEquals(InfoPage.Overview, navigator.page)
    }

    @Test
    fun onlyTheViewersMovesAreVisits() {
        // The page the panel opens on is not a visit, so a stored Details is
        // not rewritten to Standard by opening (§3).
        val navigator = PlaybackInfoNavigator(InfoPage.Overview)
        assertEquals(null, navigator.visit)
        navigator.open(InfoPage.Audio)
        assertEquals(InfoPage.Audio, navigator.visit?.page)
        val number = navigator.visit?.number
        // A fallback when the page's readings go is not a visit either.
        navigator.reconcile(listOf(InfoPage.Overview, InfoPage.Diagnostics))
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals(number, navigator.visit?.number)
    }

    @Test
    fun aReturnTopicWhosePageWentIsForgotten() {
        val navigator = PlaybackInfoNavigator()
        navigator.open(InfoPage.Audio)
        navigator.backToOverview()
        assertEquals(InfoPage.Audio, navigator.returnTopic)
        navigator.reconcile(listOf(InfoPage.Overview, InfoPage.Diagnostics))
        assertEquals(null, navigator.returnTopic)
    }

    @Test
    fun aStepEitherChangesThePageOrDoesNothing() {
        // A step never "moves" to the page already shown, which would leave
        // a television's focus waiting on a turn node for an entry that the
        // page does not bring (§3).
        val pages = listOf(InfoPage.Overview, InfoPage.Picture, InfoPage.Audio, InfoPage.Health, InfoPage.Diagnostics)
        (InfoPage.entries).forEach { from ->
            listOf(-1, 1).forEach { delta ->
                val navigator = PlaybackInfoNavigator(from)
                val moved = navigator.step(delta, pages)
                if (moved) org.junit.Assert.assertNotEquals("$from by $delta", from, navigator.page)
                else org.junit.Assert.assertEquals("$from by $delta", from, navigator.page)
            }
        }
    }
}

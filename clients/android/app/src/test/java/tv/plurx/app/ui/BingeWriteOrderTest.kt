package tv.plurx.app.ui

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.BingeInvitation
import tv.plurx.app.data.BingeLocal
import tv.plurx.app.data.BingePageContext
import tv.plurx.app.data.BingePerson
import tv.plurx.app.data.BingeStatus

/**
 * The show strip's reads and dialogs: an older read never draws over a newer
 * one, a dialog closed after an inline refusal that asked for a re-read still
 * re-reads, and a poll moves focus only when the focused control is gone.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class BingeWriteOrderTest {
    private val context = BingePageContext(showId = 100, showTitle = "Show", kind = "show", itemId = 100, season = null, episode = null)

    @Test
    fun anOlderReadWaitingOnNamesNeverDrawsOverANewerRead() = runTest {
        val state = BingeShowState(context, null)
        // The older read has invitations, so it fetches names; they are slow.
        val older = BingeStatus(state = "active", local = BingeLocal(invitations = listOf(BingeInvitation(id = "inv-1", show = 100))))
        val newer = BingeStatus(state = "ended")
        val names = CompletableDeferred<List<BingePerson>>()
        launch { state.reread(read = { older }, names = { names.await() }) }
        runCurrent()
        assertSame("a landed read is drawn at once, before its names", older, state.status)
        launch { state.reread(read = { newer }, names = { emptyList() }) }
        runCurrent()
        assertSame(newer, state.status)
        names.complete(listOf(BingePerson(id = 3, username = "sam")))
        runCurrent()
        assertSame("the older read's names landing must not redraw its status", newer, state.status)
        assertEquals(listOf("sam"), state.people.map { it.username })
    }

    @Test
    fun anOvertakenReadDrawsNothing() = runTest {
        val state = BingeShowState(context, BingeStatus(state = "active"))
        state.reread(read = { null }, names = { error("no names for an overtaken read") })
        assertEquals("active", state.status?.state)
    }

    @Test
    fun aDialogClosedAfterARefusalThatAskedForARereadStillRereads() {
        assertNull("a plain Cancel says nothing and reads nothing", bingeDismissed(refusedReread = false))
        val result = bingeDismissed(refusedReread = true)
        assertTrue(result!!.reread)
        assertNull(result.notice)
    }

    @Test
    fun focusMovesOnlyWhenTheFocusedControlIsNoLongerDrawn() {
        assertFalse("nothing focused in the strip", bingeFocusLost(null, listOf("binge:leave")))
        assertFalse("a poll that redraws the same control", bingeFocusLost("binge:leave", listOf("binge:leave", "binge:end")))
        assertTrue("the role changed under it", bingeFocusLost("binge:leave", listOf("binge:start")))
    }
}

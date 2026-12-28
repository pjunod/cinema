package tv.plurx.app.player

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PredecessorEndTest {
    private val ended = mutableListOf<String>()
    private var expiries = 0
    private fun CoroutineScope.owner(boundMs: Long = 60_000) = PredecessorEnd(this, boundMs) { expiries++ }

    @Test fun anEndWithNoCommitOutstandingIsSentAtOnce() = runBlocking {
        owner().retire(commitOutstanding = false) { ended += "a" }
        assertEquals(listOf("a"), ended)
    }

    @Test fun anEndWaitsForTheCommitAndIsSentOnce() = runBlocking {
        val owner = owner()
        owner.retire(commitOutstanding = true) { ended += "a" }
        assertEquals(emptyList<String>(), ended)
        owner.release()
        owner.release()
        assertEquals(listOf("a"), ended)
        assertEquals(0, expiries)
    }

    @Test fun aFinalExchangeTakesTheEndAndNothingElseSendsIt() = runBlocking {
        val owner = owner()
        owner.retire(commitOutstanding = true) { ended += "a" }
        val afterFinalExchange = owner.take()
        owner.release()
        assertEquals(emptyList<String>(), ended)
        afterFinalExchange()
        assertEquals(listOf("a"), ended)
    }

    @Test fun aSecondPredecessorNeverDropsTheFirstOnesEnd() = runBlocking {
        val owner = owner()
        owner.retire(commitOutstanding = true) { ended += "a" }
        owner.retire(commitOutstanding = true) { ended += "b" }
        assertEquals(listOf("a"), ended)
        owner.release()
        assertEquals(listOf("a", "b"), ended)
    }

    @Test fun aCommitNobodySettlesDoesNotHoldTheEndForever() = runBlocking {
        owner(boundMs = 50).retire(commitOutstanding = true) { ended += "a" }
        assertTrue(ended.isEmpty())
        withTimeout(5_000) { while (ended.isEmpty()) delay(5) }
        assertEquals(listOf("a"), ended)
        assertEquals(1, expiries)
    }

    /** The Controller owns the real player, so its calls are pinned in the source. */
    @Test fun theControllerHoldsThePredecessorsEndUntilItsCommitIsSettled() {
        val source = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        fun body(start: String, end: String) = source.substringAfter(start).substringBefore(end)

        val collect = body("fun collectRetiredPlayer()", "private var pendingAcknowledgement")
        val retire = collect.indexOf("predecessorEnd.retire(commitOutstanding = commitOutstanding())")
        assertTrue(retire > collect.indexOf("retired.release()"))
        assertEquals(1, Regex("finishAfterRelease\\(\\)").findAll(collect).count())
        assertTrue(collect.indexOf("finishAfterRelease()") > retire)

        // The commit is queued before the predecessor is collected, so the
        // collection can see that it is still outstanding.
        val settle = body("private fun settleCommitOnFirstFrame(", "private fun drainSeekDeferredBehindSwitch(")
        assertTrue(settle.indexOf("preparedLedger.committed(firstFrameUnixMs)") in
            0 until settle.lastIndexOf("collectRetiredPlayer()"))

        // Accepted: after `switched`, which is the predecessor's own last word.
        val delivered = body("private fun acknowledgementDelivered(", "\n    }\n")
        assertTrue(delivered.contains(
            "playbackControl.endAfterFinalExchange(vm.viewModelScope, switched, predecessorEnd.take())"))
        // Every other way the commit can stop being outstanding.
        assertEquals(3, Regex("predecessorEnd\\.release\\(\\)").findAll(delivered).count())
        val teardown = body("private fun endPlaybackControl(", "\n    }\n")
        assertTrue(teardown.contains("val endPredecessor = predecessorEnd.take()"))
        assertEquals(2, Regex("endPredecessor\\(\\)").findAll(teardown).count())
        assertTrue(body("private fun controlReportingGaveUp(", "\n    }\n").contains("predecessorEnd.release()"))
    }
}

package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import tv.plurx.app.data.PlaybackQuality

/** When Playback info says that frames keep dropping (PLAYBACK-INFO-FINDING-AMENDMENT.md §2). */
class FrameDropFindingTest {
    /** A player sampled once a second, as the controller's loop does. */
    private class Rig {
        val finding = FrameDropFinding()
        var stream: List<Any?> = listOf("player", "session-1", 3840, 1600)
        var now = 0L
        var position = 0L
        var dropped: Long? = 0
        var shown = false

        fun play(seconds: Int, dropsPerSecond: Long = 0, rate: Float = 1f, playing: Boolean = true, eligible: Boolean = playing, moving: Boolean = playing): Boolean {
            repeat(seconds) {
                now += 1_000
                if (moving) position += (1_000 * rate).toLong()
                dropped = dropped?.plus(dropsPerSecond)
                shown = finding.observe(stream, now, position, rate, dropped, playing, eligible)
            }
            return shown
        }
    }

    @Test fun steadyDropsShowTheSentenceAndASingleBurstNever() {
        // Two frames a second is far below Media3's batches of 50.
        val steady = Rig()
        assertFalse(steady.play(4, dropsPerSecond = 2))
        assertTrue(steady.play(1, dropsPerSecond = 2))
        val burst = Rig()
        burst.play(3)
        assertFalse(burst.play(1, dropsPerSecond = 200))
        assertFalse(burst.play(20))
        val sparse = Rig()
        assertFalse(sparse.play(60, dropsPerSecond = 1))
    }

    @Test fun itStaysThroughAPauseAndGoesAfterThirtySecondsOfPlayback() {
        val rig = Rig()
        assertTrue(rig.play(5, dropsPerSecond = 5))
        assertTrue(rig.play(120, playing = false))
        // The first second after a pause has no playing sample before it.
        assertTrue(rig.play(30))
        assertFalse(rig.play(1))
    }

    @Test fun aSeekAPauseOrALowBufferNeverJoinsTwoIntervals() {
        for (gap in listOf<Rig.() -> Unit>(
            { play(1, dropsPerSecond = 5, eligible = false) },
            { play(1, dropsPerSecond = 5, playing = false) },
            { position += 60_000 },
            { position = 0 },
        )) {
            val rig = Rig()
            assertFalse(rig.play(3, dropsPerSecond = 5))
            rig.gap()
            assertFalse(rig.play(3, dropsPerSecond = 5))
            assertTrue("two whole intervals after the gap", rig.play(3, dropsPerSecond = 5))
        }
    }

    @Test fun aPictureThatIsNotMovingAMissingCountOrACounterThatRestartsIsNoEvidence() {
        assertFalse(Rig().play(20, dropsPerSecond = 9, moving = false))
        assertFalse(Rig().apply { dropped = null }.play(20))
        val restarted = Rig()
        restarted.play(3, dropsPerSecond = 5)
        restarted.dropped = 0
        assertFalse(restarted.play(3, dropsPerSecond = 5))
    }

    @Test fun fasterPlaybackIsNotTakenForASeek() {
        assertTrue(Rig().play(5, dropsPerSecond = 5, rate = 2f))
    }

    @Test fun aNewStreamClearsItAtOnce() {
        val rig = Rig()
        assertTrue(rig.play(5, dropsPerSecond = 5))
        rig.stream = listOf("player", "session-2", 1920, 800)
        assertFalse(rig.play(3, dropsPerSecond = 5))
        assertTrue(rig.play(2, dropsPerSecond = 5))
    }

    @Test fun autosOwnReopenHoldsItUntilTheNewStreamPlays() {
        val rig = Rig()
        assertTrue(rig.play(5, dropsPerSecond = 5))
        rig.finding.autoReopens()
        assertFalse(rig.finding.shown)
        assertFalse(rig.play(10, dropsPerSecond = 5))
        rig.stream = listOf("player", "session-2", 1920, 800)
        assertFalse(rig.play(4, dropsPerSecond = 5))
        assertTrue("the new stream drops frames too", rig.play(1, dropsPerSecond = 5))
    }

    @Test fun aReopenThatNeverHappenedCannotHideItForGood() {
        val rig = Rig()
        rig.play(5, dropsPerSecond = 5)
        rig.finding.autoReopens()
        assertFalse(rig.play(29, dropsPerSecond = 5))
        assertTrue(rig.play(1, dropsPerSecond = 5))
    }

    @Test fun aRefusedReopenLeavesTheStreamCountingAgain() {
        val guard = ControllerStallGuard(StallReopenBudget())
        fun evidence() = FrameDropEvidence(rendered = true, advancing = true, changing = guard.requestPending, runwayMs = 20_000)
        val rig = Rig()
        fun play(seconds: Int, drops: Long): Boolean {
            repeat(seconds) { evidence().let { rig.play(1, drops, playing = it.playing, eligible = it.eligible) } }
            return rig.shown
        }
        assertTrue(play(5, 5))
        // Auto asks for a reopen; the server takes three seconds to refuse it.
        rig.finding.autoReopens()
        val request = guard.beginRequest()
        assertFalse("evidence during the create", evidence().eligible)
        assertFalse(play(3, 5))
        guard.finishRequest(request)
        assertTrue(evidence().eligible)
        assertFalse(play(26, 5))
        assertTrue("drops on the stream that stayed show again", play(1, 5))
        // Another reopen is refused over smooth playback: nothing stays on screen.
        guard.finishRequest(guard.beginRequest())
        assertFalse(play(31, 0))
    }

    @Test fun aRequestThatWasSupersededIsNotPending() {
        val guard = ControllerStallGuard(StallReopenBudget())
        assertFalse(guard.requestPending)
        guard.beginRequest()
        assertTrue(guard.requestPending)
        guard.invalidateForUserAction()
        assertFalse(guard.requestPending)
    }

    @Test fun onlyAMovingWellSuppliedUnchangedPictureIsEvidence() {
        val good = FrameDropEvidence(rendered = true, advancing = true, changing = false, runwayMs = 10_000)
        assertTrue(good.playing && good.eligible)
        assertFalse(good.copy(rendered = false).playing)
        assertFalse(good.copy(advancing = false).playing)
        assertTrue(good.copy(changing = true).playing)
        for (bad in listOf(good.copy(rendered = false), good.copy(advancing = false), good.copy(changing = true), good.copy(runwayMs = 9_999)))
            assertFalse("$bad", bad.eligible)
    }

    /** No unit test can run the controller, so its three connections are pinned in the source. */
    @Test fun theControllerSamplesHoldsAndPublishesTheFinding() {
        fun source(name: String) = File("src/main/java/tv/plurx/app/player/$name").readText()
        val controller = source("Controller.kt")
        val loop = controller.substringAfter("stallWatchdogJob = scope.launch {").substringBefore("openStallTracker.nextSampleDelayMs(")
        assertTrue("the one-second loop samples it", "sampleFrameDropFinding(mediaPositionMs, observedAtMs)" in loop)
        val reopen = controller.substringAfter("if (noteAutoDecodeFailure(pressure = evidence)) {").substringBefore("}")
        assertTrue("held before the reopen starts", reopen.indexOf("frameDropFinding.autoReopens()") in 0 until reopen.indexOf("restartAt("))
        val sampler = controller.substringAfter("private fun sampleFrameDropFinding(").substringBefore("/** One `prepared_seam` beacon.")
        assertTrue("reads the decoder's own count", "counters?.droppedBufferCount" in sampler)
        for (gate in listOf("autoActiveCandidateId", "playbackQuality", "autoExecuting", "establishedPlayback &&"))
            assertFalse("the finding must not depend on $gate", gate in sampler)
        assertTrue("the panel reads it", "finding = if (controller.framesKeepDropping)" in source("PlayerScreen.kt"))
    }

    @Test fun aLowerQualityIsSuggestedOnlyWhenTheMenuHasOne() {
        val all = PlaybackQuality.entries.map { QualityOption(it, it.label) }
        val lowest = all.mapNotNull { it.quality.rungHeight }.min()
        assertTrue(lowerQualityOffered(all, 1600))
        assertFalse(lowerQualityOffered(all, lowest))
        assertFalse(lowerQualityOffered(all, 0))
        assertFalse(lowerQualityOffered(all.filter { it.quality.rungHeight == null }, 1600))
        assertEquals("Try a lower quality.", FrameDropReading(lowerQualityOffered = true).suggestion)
        assertEquals(null, FrameDropReading(lowerQualityOffered = false).suggestion)
    }
}

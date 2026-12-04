package tv.plurx.app.player

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json
import tv.plurx.app.data.PlaybackQuality

/**
 * The rendezvous, driven by two simulated clocks.
 *
 * The two clocks are not decoration. *Film* time is what both pipelines measure
 * positions in and what the 250 ms commit window is expressed in; *wall* time is
 * what a coroutine delay and a seek are measured in. They run at the same rate
 * only at 1x. A 1 500 ms wall lead therefore covers 750 ms of film at
 * 0.5x and 3 000 ms of film at 2x.
 *
 * What is being proved is **convergence**, not that a target was computed. An
 * earlier draft of this milestone proposed seeking the successor 1.5 s ahead
 * and letting it run; that arithmetic produces the same first target this one
 * does and never converges, because two pipelines at the same rate keep
 * whatever gap the seek landed with. [Sim] therefore models the successor's own
 * clock and honours [RendezvousHold.Park.playWhenReady], so a policy that lets
 * the successor run is a policy these tests fail.
 */

/** How often the readiness poll looks, matching the controller's own cadence. */
private const val POLL_MS = RENDEZVOUS_READY_POLL_MS

/** Nobody's seek or wait is allowed to take longer than this in simulation. */
private const val SIM_LIMIT_MS = 120_000L

private sealed interface Outcome {
    data class Committed(val wallMs: Long, val filmMs: Long, val reparks: Int) : Outcome
    data class Abandoned(val reason: String, val reparks: Int) : Outcome
    data object NeverSettled : Outcome
}

/**
 * Two pipelines and a wall clock.
 *
 * The incumbent always plays at the rate [speedAt] gives for the current wall
 * time. The successor advances only while it is running — which, under the
 * rendezvous, it never is until the swap.
 */
private class Sim(
    private val seekMs: Long,
    private val speedAt: (Long) -> Double,
    /** How far past its own position the successor holds contiguous media. */
    private val runwayMs: Long = 60_000L,
) {
    var wallMs = 0L
        private set

    private var incumbentFilm = 0.0
    private var successorFilm = 0.0
    private var successorRuns = false
    private var seekLandsAtMs: Long? = null
    private var seekTargetMs = 0L

    var landed = false
        private set

    val incumbentFilmMs: Long get() = incumbentFilm.toLong()
    val successorFilmMs: Long get() = successorFilm.toLong()
    val speed: Double get() = speedAt(wallMs)
    val bufferedThroughMs: Long get() = successorFilmMs + runwayMs

    /** One millisecond at a time, so a rate change lands where it happened. */
    fun advance(deltaMs: Long) {
        repeat(deltaMs.coerceAtLeast(0L).toInt()) {
            val rate = speedAt(wallMs)
            wallMs += 1
            incumbentFilm += rate
            if (successorRuns) successorFilm += rate
            val lands = seekLandsAtMs
            if (lands != null && wallMs >= lands) {
                successorFilm = seekTargetMs.toDouble()
                seekLandsAtMs = null
                landed = true
            }
        }
    }

    fun seek(park: RendezvousHold.Park) {
        seekTargetMs = park.rendezvousFilmMs
        seekLandsAtMs = wallMs + seekMs
        landed = false
        // The policy's own answer, honoured. This is where "parked" and
        // "chasing" become two different simulations.
        successorRuns = park.playWhenReady
    }
}

/**
 * Drive a hold to a terminal outcome, exactly as the controller drives it:
 * park, poll for the seek and the runway, then wait out the film distance and
 * fire.
 */
private fun run(sim: Sim, hold: RendezvousHold = RendezvousHold()): Outcome {
    sim.seek(hold.park(sim.wallMs, sim.incumbentFilmMs, sim.speed))
    while (sim.wallMs < SIM_LIMIT_MS) {
        if (!hold.isReady) {
            sim.advance(POLL_MS)
            val target = hold.rendezvousFilmMs ?: return Outcome.NeverSettled
            if (sim.landed) hold.seekReady(sim.wallMs)
            if (sim.landed && successorIsBuffered(sim.bufferedThroughMs, target)) {
                hold.ready(sim.wallMs)
            }
            continue
        }
        sim.advance(hold.delayMs(sim.incumbentFilmMs, sim.speed))
        val step = hold.fire(
            nowMs = sim.wallMs,
            incumbentFilmMs = sim.incumbentFilmMs,
            successorFilmMs = sim.successorFilmMs,
            successorReady = hold.isReady,
            speed = sim.speed,
        )
        when (step) {
            is RendezvousHold.Step.Commit ->
                return Outcome.Committed(sim.wallMs, step.filmMs, hold.reparks)
            is RendezvousHold.Step.Wait -> Unit
            is RendezvousHold.Step.Repark -> sim.seek(step.park)
            is RendezvousHold.Step.Abandon ->
                return Outcome.Abandoned(step.reason, hold.reparks)
        }
    }
    return Outcome.NeverSettled
}

private fun committed(outcome: Outcome): Outcome.Committed {
    assertTrue(outcome is Outcome.Committed, "expected a commit, got $outcome")
    return outcome
}

class RendezvousModelTest {

    /**
     * The commit happens with both pipelines on the same frame, and that is the
     * only thing that makes the swap invisible. The successor is parked at the
     * meeting point from the moment it is seeked there; the incumbent plays all
     * the way to it without ever being stopped.
     */
    @Test
    fun aFastSeekMeetsTheIncumbentAtTheLead() {
        val sim = Sim(seekMs = 200, speedAt = { 1.0 })
        val outcome = committed(run(sim))
        assertEquals(0, outcome.reparks)
        assertEquals(RENDEZVOUS_LEAD_MS, outcome.filmMs)
        assertTrue(
            kotlin.math.abs(sim.successorFilmMs - outcome.filmMs) <= PREPARED_ALIGNMENT_SLACK_MS,
            "successor at ${sim.successorFilmMs}, commit at ${outcome.filmMs}",
        )
    }

    /**
     * A seek slower than the lead misses the first meeting point, which is what
     * the re-park is for. The second one is aimed using what this device's seek
     * actually cost rather than the device-class estimate that has just been
     * observed to be too short.
     */
    @Test
    fun aSlowSeekConvergesAfterOneRepark() {
        val sim = Sim(seekMs = 2_000, speedAt = { 1.0 })
        val outcome = committed(run(sim))
        assertEquals(1, outcome.reparks)
        assertTrue(
            kotlin.math.abs(sim.successorFilmMs - outcome.filmMs) <= PREPARED_ALIGNMENT_SLACK_MS,
            "successor at ${sim.successorFilmMs}, commit at ${outcome.filmMs}",
        )
    }

    /**
     * The lead covers the same wall-time seek budget at every playback rate.
     * Its film distance changes with the incumbent, rather than cutting the
     * seek budget in half at double speed.
     */
    @Test
    fun wallLeadIsConvertedToFilmDistanceAtThePlaybackRate() {
        for (rate in listOf(0.5, 1.0, 2.0)) {
            val sim = Sim(seekMs = 200, speedAt = { rate })
            val outcome = committed(run(sim))
            assertEquals((RENDEZVOUS_LEAD_MS * rate).toLong(), outcome.filmMs, "rate=$rate")
            assertEquals(0, outcome.reparks, "rate=$rate")
            // The seek budget is wall time, independent of playback rate.
            assertEquals(
                RENDEZVOUS_LEAD_MS,
                outcome.wallMs,
                "rate=$rate",
            )
        }
    }

    /**
     * A viewer who pauses during the hold postpones the swap and nothing else.
     * The meeting point does not move, the successor stays parked on it, and
     * the wait resumes from wherever the playhead is when play does.
     */
    @Test
    fun aPauseDuringTheHoldPostponesTheSwap() {
        val resumeAtMs = 5_000L
        val sim = Sim(
            seekMs = 200,
            speedAt = { wall -> if (wall in 500 until resumeAtMs) 0.0 else 1.0 },
        )
        val outcome = committed(run(sim))
        assertEquals(RENDEZVOUS_LEAD_MS, outcome.filmMs)
        assertEquals(0, outcome.reparks)
        // 500 ms of film before the pause, 1 000 ms after it resumes.
        assertTrue(outcome.wallMs >= resumeAtMs, "swapped at ${outcome.wallMs}ms, before the resume")
        assertEquals(resumeAtMs + (RENDEZVOUS_LEAD_MS - 500), outcome.wallMs)
    }

    /**
     * An incumbent running far faster than the successor can be parked ahead of
     * outruns every meeting point. That is bounded rather than endless: two
     * misses is enough evidence, and the viewer's rung is then owed the
     * ordinary reopen.
     */
    @Test
    fun anIncumbentThatOutrunsTheLeadFailsAfterTwoReparks() {
        val sim = Sim(seekMs = 2_000, speedAt = { 64.0 })
        val outcome = run(sim)
        assertTrue(outcome is Outcome.Abandoned, "expected an abandon, got $outcome")
        assertEquals(RENDEZVOUS_MAX_REPARKS, outcome.reparks)
        assertEquals("rendezvous_missed", outcome.reason)
    }

    /**
     * The incumbent is never stopped, at any point, for any reason. The freeze
     * this replaces — `playWhenReady = false` on the pipeline the viewer is
     * watching, while the successor seeked onto its position — was a visible
     * pause on every prepared switch, which is the one thing the handoff exists
     * to avoid.
     */
    @Test
    fun theSuccessorWaitsAndTheIncumbentIsNeverAskedToStop() {
        val hold = RendezvousHold()
        val park = hold.park(nowMs = 0, incumbentFilmMs = 10_000)
        assertEquals(false, park.playWhenReady)
        assertEquals(10_000 + RENDEZVOUS_LEAD_MS, park.rendezvousFilmMs)
    }

    /**
     * A successor staged ahead of the viewer (a processed upgrade begins at the
     * window its trial produced) is met where it begins, never before it: the
     * successor holds nothing earlier. Once the viewer is past that start the
     * ordinary lead applies again.
     */
    @Test
    fun aSuccessorStagedAheadIsMetAtItsOwnStart() {
        val hold = RendezvousHold(floorFilmMs = 18_000)
        assertEquals(18_000L, hold.park(nowMs = 0, incumbentFilmMs = 10_000).rendezvousFilmMs)
        val step = hold.fire(
            nowMs = 9_000,
            incumbentFilmMs = 18_000,
            successorFilmMs = 18_000,
            successorReady = true,
            speed = 1.0,
        )
        assertTrue(step is RendezvousHold.Step.Commit, "got $step")
        val late = RendezvousHold(floorFilmMs = 18_000)
        assertEquals(20_000 + RENDEZVOUS_LEAD_MS, late.park(nowMs = 0, incumbentFilmMs = 20_000).rendezvousFilmMs)
    }

    /** A hold that has not been parked yet asks to be parked. */
    @Test
    fun firingBeforeAParkParksInstead() {
        val hold = RendezvousHold()
        val step = hold.fire(
            nowMs = 0,
            incumbentFilmMs = 4_000,
            successorFilmMs = 0,
            successorReady = false,
            speed = 1.0,
        )
        assertTrue(step is RendezvousHold.Step.Repark, "got $step")
        assertEquals(4_000 + RENDEZVOUS_LEAD_MS, step.park.rendezvousFilmMs)
        assertEquals(0, hold.reparks)
    }

    /** A stopped incumbent never arrives on its own, so the hold looks again. */
    @Test
    fun aStoppedIncumbentGetsAPollRatherThanADivisionByZero() {
        val hold = RendezvousHold()
        hold.park(nowMs = 0, incumbentFilmMs = 0)
        assertEquals(RENDEZVOUS_PAUSED_POLL_MS, hold.delayMs(0, 0.0))
        assertEquals(RENDEZVOUS_PAUSED_POLL_MS, hold.delayMs(0, Double.NaN))
    }
    @Test
    fun decodedFrameWindowReparksInsteadOfAcceptingQuarterSecondLateArrival() {
        val frameMs = 1000.0 / 24
        val hold = RendezvousHold()
        val parked = hold.park(0, 10_000)
        hold.ready(300)
        val early = hold.fire(1400, parked.rendezvousFilmMs - 100,
            parked.rendezvousFilmMs, true, 1.0, frameMs)
        assertTrue(early is RendezvousHold.Step.Wait)
        val onFrame = hold.fire(1500, parked.rendezvousFilmMs + 41,
            parked.rendezvousFilmMs, true, 1.0, frameMs)
        assertTrue(onFrame is RendezvousHold.Step.Commit)
        val missed = hold.fire(1600, parked.rendezvousFilmMs + 100,
            parked.rendezvousFilmMs, true, 1.0, frameMs)
        assertTrue(missed is RendezvousHold.Step.Repark)
        assertEquals(false, missed.park.playWhenReady)
    }

    @Test
    fun invalidDecodedCadenceCannotAuthorizeARendezvous() {
        for (window in listOf(Double.NaN, Double.POSITIVE_INFINITY, 0.0, -1.0)) {
            val hold = RendezvousHold()
            val parked = hold.park(0, 10_000)
            hold.ready(300)
            assertTrue(hold.fire(1500, parked.rendezvousFilmMs, parked.rendezvousFilmMs,
                true, 1.0, window) is RendezvousHold.Step.Abandon)
        }
    }

    @Test
    fun observedSeekLatencyRemainsWallTimeWhenReparkingAtFastRates() {
        for (rate in listOf(0.5, 2.0, 8.0)) {
            val outcome = committed(run(Sim(seekMs = 2_400, speedAt = { rate })))
            assertEquals(1, outcome.reparks, "rate=$rate")
            assertEquals(5_050L, outcome.wallMs, "rate=$rate")
        }
        val hold = RendezvousHold()
        val park = hold.park(0, Long.MAX_VALUE - 1, 2.0)
        assertEquals(Long.MAX_VALUE, park.rendezvousFilmMs)
        assertEquals(false, park.playWhenReady)
    }

    @Test
    fun bufferSupplyWaitDoesNotBecomeSeekLatencyOrAFiveSecondLead() {
        val hold = RendezvousHold()
        val parked = hold.park(0, 1_417_121)
        hold.seekReady(125) // native seek-ready and aligned at the target
        hold.ready(4_824) // HTTP supply finally proves the separate 3s runway
        assertEquals(125L, hold.observedSeekMs)
        val step = hold.fire(4_836, 1_421_958, parked.rendezvousFilmMs, true, 1.0)
        assertTrue(step is RendezvousHold.Step.Repark)
        assertEquals(1_423_458L, step.park.rendezvousFilmMs) // ordinary 1.5s lead, not 5.074s
        assertEquals(false, hold.isReady)
        hold.seekReady(5_036)
        hold.seekReady(8_000) // repeated state callbacks cannot grow the same park's receipt
        hold.ready(9_000)
        assertEquals(200L, hold.observedSeekMs)
    }

    @Test
    fun reconstructedFelWaitsForRetryRunwayOnlyAsAnOptionalUpgrade() {
        val reconstructed = Json.decodeFromString<ControlAction>(
            """{"type":"prepare","enhancement":{"active":["FEL","RPU","DYN"],"details":[],
                "requires_effective_processing":false}}"""
        )
        val converted = Json.decodeFromString<ControlAction>(
            """{"type":"prepare","enhancement":{"active":["DYN"],"details":[
                {"badge":"FEL","active":false,"text":"The enhancement layer was dropped."}],
                "requires_effective_processing":false}}"""
        )
        val processedHdr = Json.decodeFromString<ControlAction>(
            """{"type":"prepare","enhancement":{"active":["RPU"],"details":[],
                "requires_effective_processing":true}}"""
        )
        val directed = DirectedChange(epoch = 1, quality = PlaybackQuality.Auto)

        assertTrue(shouldWaitForPreparedRetryRunway(reconstructed, false, null))
        assertTrue(shouldWaitForPreparedRetryRunway(processedHdr, false, null))
        assertFalse(shouldWaitForPreparedRetryRunway(converted, false, null))
        assertFalse(shouldWaitForPreparedRetryRunway(reconstructed, true, null))
        assertFalse(shouldWaitForPreparedRetryRunway(reconstructed, false, directed))
    }

    @Test
    fun optionalVodMakesRoomForTheFirstColdSeekWithoutExtendingRetries() {
        val hold = RendezvousHold(floorFilmMs = 6_006L)
        val park = hold.park(50L, 7_103L, initialLeadMs = PROCESSED_VOD_INITIAL_LEAD_MS)
        assertEquals(12_103L, park.rendezvousFilmMs)
        hold.seekReady(2_800L)
        hold.ready(4_300L)
        val commit = hold.fire(5_050L, 12_103L, 12_103L, true, 1.0,
            bufferedThroughForRetryMs = 16_016L)
        assertEquals(RendezvousHold.Step.Commit(12_103L), commit)

        val retry = hold.fire(5_350L, 12_403L, 12_103L, true, 1.0,
            bufferedThroughForRetryMs = 20_020L)
        assertEquals(RendezvousHold.Step.Repark(RendezvousHold.Park(15_403L, false)), retry)
    }

    @Test
    fun optionalEnhancementKeepsItsParkUntilTheRetryHasLoadedRunway() {
        val hold = RendezvousHold()
        val parked = hold.park(563, 10_050)
        assertEquals(11_550L, parked.rendezvousFilmMs)
        hold.seekReady(700)
        hold.ready(3_483)

        // Media covered the first park by the time it warmed, but could not
        // cover the new park 1.5s ahead of the current incumbent.
        for ((elapsedMs, incumbentMs, bufferedThroughMs) in listOf(
            Triple(3_483L, 12_969L, 16_016L),
            Triple(5_701L, 15_188L, 18_018L),
            Triple(8_030L, 17_519L, 20_020L),
        )) {
            val waiting = hold.fire(elapsedMs, incumbentMs, 11_550, true, 1.0,
                alignmentWindowMs = 41.71, bufferedThroughForRetryMs = bufferedThroughMs)
            assertEquals(RendezvousHold.Step.Wait(RENDEZVOUS_READY_POLL_MS), waiting)
            assertEquals(0, hold.reparks)
            assertEquals(11_550L, hold.rendezvousFilmMs)
            assertTrue(hold.isReady)
        }

        // Simulate the buffer catching up to the fresh target and runway.
        val retry = hold.fire(8_530, 18_019, 11_550, true, 1.0,
            alignmentWindowMs = 41.71, bufferedThroughForRetryMs = 24_024)
        assertEquals(RendezvousHold.Step.Repark(RendezvousHold.Park(19_519, false)), retry)
        assertEquals(1, hold.reparks)
        assertEquals(false, hold.isReady)

        hold.seekReady(8_700)
        hold.ready(8_790)
        val committed = hold.fire(10_030, 19_519, 19_520, true, 1.0,
            alignmentWindowMs = 41.71, bufferedThroughForRetryMs = 24_024)
        assertEquals(RendezvousHold.Step.Commit(19_519), committed)
    }

    @Test
    fun runwayReadinessAloneDoesNotFabricateANativeSeekReceipt() {
        val hold = RendezvousHold()
        hold.park(10, 10_000)
        hold.ready(5_000)
        assertEquals(0L, hold.observedSeekMs)
        assertTrue(hold.isReady)
        assertEquals(false, preparedSeekReady(false, true, true, 11_500, 11_500))
        assertEquals(false, preparedSeekReady(true, false, true, 11_500, 11_500))
        assertEquals(false, preparedSeekReady(true, true, false, 11_500, 11_500))
        assertEquals(false, preparedSeekReady(true, true, true, 11_000, 11_500))
        assertTrue(preparedSeekReady(true, true, true, 11_500, 11_500))
    }

}

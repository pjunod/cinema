package tv.plurx.app.player

import java.security.MessageDigest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.QualityCandidate

class AutoRefusedStepDownTest {
    private fun rung(seed: Int, height: Int, peak: Long, route: String = "encode"): QualityCandidate {
        val digest = List(32) { seed }
        val hash = MessageDigest.getInstance("SHA-256")
        hash.update("plurx:auto-quality-candidate:v1\u0000".toByteArray(Charsets.UTF_8))
        val id = hash.digest(digest.map { it.toByte() }.toByteArray()).take(16).joinToString("") { "%02x".format(it.toInt() and 255) }
        return QualityCandidate(id, digest, route, height * 16 / 9, height, height, average_bps = peak, peak_bps = peak,
            grade = "sdr", decoder_compatible = true, complete_cache = false, sustainable = false)
    }
    // Gran Turismo's shape: a 71 Mb/s copy over a link of about 21 Mb/s.
    private val current = rung(1, 2160, 71_000_000, "remux")
    private val high = rung(2, 1440, 20_000_000)
    private val low = rung(3, 1080, 8_000_000)
    private val ladder = listOf(current, high, low)
    private val player = Any()

    private fun refused(candidate: QualityCandidate = high, severe: Boolean = true, cause: AutoStepDownCause = AutoStepDownCause.Link) =
        AutoRefusedStepDown("s", player, current.id, candidate, cause, severe, 1_000L, mutationEpoch = 7L)

    private fun action(refused: AutoRefusedStepDown = refused(), link: Double? = null, runway: Long = 4_850L,
        rate: Float = 1f, rejected: Set<String> = emptySet(), budget: Boolean = true, producer: Boolean = false,
        candidates: List<QualityCandidate> = ladder, needsFreshLink: Boolean = false) =
        autoRefusedStepDownAction(refused, current, candidates, rejected, link, 71_000_000.0, producer, runway, rate, budget, needsFreshLink)

    @Test fun aRefusedStepDownReopensTheLowerRungBeforeTheBufferRunsOut() {
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(runway = 10_000L))
        // The evidence it was asked on has expired; the need has not.
        assertEquals(AutoRefusedStepDownAction.Reopen(high), action(runway = 9_999L))
        assertEquals(AutoRefusedStepDownAction.Reopen(high), action(runway = 15_000L, rate = 2f))
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(runway = 40_000L))
    }

    @Test fun freshEvidencePicksTheRungAgainOrEndsTheNeed() {
        assertEquals(AutoRefusedStepDownAction.Reopen(low), action(link = 9_000_000.0))
        assertEquals(AutoRefusedStepDownAction.Recovered, action(link = 80_000_000.0))
    }

    /** A seek empties a full buffer, and the full buffer hid any recovery of the link. */
    @Test fun afterASeekOnlyAFreshDeficitReopens() {
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(runway = 2_000L, needsFreshLink = true))
        assertEquals(AutoRefusedStepDownAction.Reopen(low), action(link = 9_000_000.0, runway = 2_000L, needsFreshLink = true))
        assertEquals(AutoRefusedStepDownAction.Reopen(high),
            action(refused(cause = AutoStepDownCause.Encode), producer = true, runway = 2_000L, needsFreshLink = true))
    }

    @Test fun aProducersNeedLastsOnlyWhileTheProducerIsBehind() {
        val encode = refused(cause = AutoStepDownCause.Encode)
        assertEquals(AutoRefusedStepDownAction.Reopen(high), action(encode, producer = true))
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(encode, producer = false))
        assertEquals("a fast link does not help a slow producer",
            AutoRefusedStepDownAction.Reopen(high), action(encode, link = 80_000_000.0, producer = true))
    }

    @Test fun theSwitchBudgetAndRejectedDecodersStillHold() {
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(refused(severe = false), budget = false))
        assertEquals(AutoRefusedStepDownAction.Reopen(high), action(refused(severe = true), budget = false))
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(rejected = setOf(high.id)))
        assertEquals(AutoRefusedStepDownAction.KeepPlaying, action(candidates = listOf(current, low)))
    }

    @Test fun onlyARealDeficitIsWorthAnInterruption() {
        assertEquals(AutoStepDownCause.Link, autoStepDownFallbackCause(21e6, 71e6, producerPressure = false))
        // Inside the margin that asks for a prepared switch the buffer still fills.
        assertNull(autoStepDownFallbackCause(80e6, 71e6, producerPressure = false))
        assertNull(autoStepDownFallbackCause(null, 71e6, producerPressure = false))
        assertEquals(AutoStepDownCause.Encode, autoStepDownFallbackCause(null, 71e6, producerPressure = true))
    }

    @Test fun aRefusedStepDownBelongsToTheExactStreamThatAsked() {
        val step = refused()
        assertTrue(step.isCurrent("s", player, current.id, 301_000L))
        assertFalse(step.isCurrent("s", player, current.id, 301_001L))
        assertFalse(step.isCurrent("s", player, current.id, 999L))
        assertFalse(step.isCurrent("other", player, current.id, 2_000L))
        assertFalse(step.isCurrent("s", Any(), current.id, 2_000L))
        assertFalse(step.isCurrent("s", player, high.id, 2_000L))
    }

    @Test fun onlyTheAttemptThatAskedCanLeaveAStepDownOwed() {
        val ledger = AutoStepDownLedger()
        val forced = Any(); val voluntary = Any()
        ledger.began(forced, refused())
        assertNull("another attempt's failure is not this need", ledger.failed(voluntary) { true })
        ledger.began(voluntary, null)
        assertNull(ledger.failed(forced) { true })
        assertNull(ledger.failed(voluntary) { true })
        assertNull(ledger.refused)
        ledger.began(forced, refused())
        assertNull("a presentation that is gone owes nothing", ledger.failed(forced) { false })
        assertNull(ledger.refused)
    }

    @Test fun theFirstCurrentRefusalStandsUntilItIsActedOn() {
        val ledger = AutoStepDownLedger()
        val one = Any(); val two = Any()
        ledger.began(one, refused(high))
        assertEquals(refused(high), ledger.failed(one) { true })
        assertNull("an attempt fails once", ledger.failed(one) { true })
        ledger.began(two, refused(low))
        assertEquals(refused(high), ledger.failed(two) { true })
        ledger.began(two, refused(low))
        assertEquals(refused(low), ledger.failed(two) { it.candidate == low })
        ledger.settled()
        // Given up without proof of cancellation: owed, but not confirmed
        // until a later ask really is refused.
        ledger.began(one, refused(high))
        assertEquals(refused(high).copy(confirmed = false), ledger.failed(one, confirmed = false) { true })
        ledger.began(two, refused(low))
        assertEquals(refused(high), ledger.failed(two) { true })
        ledger.settled()
        assertNull(ledger.refused)
    }

    /** The decisions above only help if every way a forced step-down can fail reaches them. */
    @Test fun everyFailedStepDownReachesTheEvaluationAndStallRecovery() {
        val source = listOf("app/src/main/java/tv/plurx/app/player/Controller.kt",
            "src/main/java/tv/plurx/app/player/Controller.kt",
            "clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt")
            .map { java.io.File(it) }.first { it.isFile }.readText()
        fun section(from: String, to: String) = source.substringAfter(from, "").substringBefore(to)
        val settle = section("private fun settleOptionalAutoFailure(", "private fun stepDownAsk(")
        assertTrue(settle.contains("if (restored && blockTarget) keepRefusedStepDown(attempt, confirmed)"))
        val tick = section("private fun tickDisplayAwareAuto(", "private fun continuousAutoUncertain(")
        val check = tick.indexOf("if (reopenForRefusedStepDown(")
        assertTrue(check in 0 until tick.indexOf("requestOptionalAutoCandidate(chosen)"))
        assertTrue(tick.contains("autoStepDown.began(attempt, if (pressure) stepDownAsk("))
        // An unconfirmed continuous switch may still arrive: it is not a refusal.
        assertFalse(section("private fun continuousAutoUncertain(", "\n    }\n").contains("failAutoPreparation"))
        val stall = section("private suspend fun onStall(", "val requestVersion = stallGuard.beginRequest()")
        val evidence = stall.indexOf("selectAutoStallRecoveryCandidate(observation,")
        val fence = stall.indexOf("if (sessionId != session || !stallGuard.isCurrent(observation)) return", evidence)
        val budget = stall.indexOf("if (!stallReopenBudget.canReopen())", fence)
        val fallback = stall.indexOf("selectRefusedStepDownForStall()")
        assertTrue(evidence in 0 until fence && fence < budget && budget < fallback &&
            fallback < stall.indexOf("val recipe = currentRecipe()"))
        val reopen = section("private fun reopenForRefusedStepDown(", "private fun selectRefusedStepDownForStall(")
        assertTrue(reopen.indexOf("if (!refused.confirmed ||") in 0 until reopen.indexOf("adoptRefusedStepDown("))
        assertTrue(source.contains("failAutoPreparation(confirmed = cancelProven)"))
        assertTrue(section("private fun selectRefusedStepDownForStall(", "private fun adoptRefusedStepDown(").contains("stalled = true"))
        assertTrue(section("private fun resetAutoQualityBudgetForViewer(", "\n    }\n").contains("autoStepDown.reset()"))
        assertTrue(section("private fun adoptRefusedStepDown(", "\n    }\n").contains("autoSwitchTimes.add(now)"))
    }
}

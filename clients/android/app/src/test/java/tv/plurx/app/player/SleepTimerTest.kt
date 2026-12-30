package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SleepTimerTest {
    private val start = 1_000_000L

    @Test fun minutesCountOnTheMonotonicClockEvenWhilePaused() {
        val timer = sleepTimerFor(SleepChoice.Minutes15, start)
        val later = start + 14 * 60_000L
        // Paused at the same position for fourteen minutes: still counting.
        assertEquals(60_000L, sleepRemainingMs(timer, later, positionMs = 500, durationMs = 3_600_000))
        assertEquals(SleepStep(timer, 1f, false), sleepStep(timer, later, 500, 3_600_000, playing = false))
    }

    @Test fun fadesOverTheLastTenSecondsThenStopsAndRestoresVolume() {
        val timer = sleepTimerFor(SleepChoice.Minutes30, start)
        val deadline = start + 30 * 60_000L
        assertEquals(1f, sleepStep(timer, deadline - SleepFadeMs, 0, 0, true).volume)
        assertEquals(0.5f, sleepStep(timer, deadline - 5_000, 0, 0, true).volume, 0.001f)
        val end = sleepStep(timer, deadline, 0, 0, true)
        assertTrue(end.stop)
        assertEquals(1f, end.volume)
        assertEquals(SleepTimer.Off, end.timer)
    }

    @Test fun endOfItemFollowsTheItemsOwnClockAndHoldsAutoplay() {
        val timer = sleepTimerFor(SleepChoice.EndOfItem, start)
        assertTrue(timer.holdsNext)
        // An hour of wall time changes nothing; the item's position does.
        assertEquals(1f, sleepStep(timer, start + 3_600_000, 100_000, 3_000_000, true).volume)
        assertEquals(0.2f, sleepStep(timer, start, 2_998_000, 3_000_000, true).volume, 0.001f)
        val end = sleepStep(timer, start, 3_000_000, 3_000_000, false)
        assertTrue(end.stop)
        assertEquals(SleepTimer.Spent, end.timer)
        assertTrue("the ended item does not autoplay", end.timer.holdsNext)
        // Playing again releases it.
        assertEquals(SleepTimer.Off, sleepStep(SleepTimer.Spent, start, 0, 3_000_000, playing = true).timer)
    }

    @Test fun minuteTimersNeverHoldAutoplay() {
        assertFalse(sleepTimerFor(SleepChoice.Minutes60, start).holdsNext)
        assertFalse(SleepTimer.Off.holdsNext)
    }

    @Test fun anItemWithoutADurationNeverFadesOrStops() {
        val timer = sleepTimerFor(SleepChoice.EndOfItem, start)
        assertEquals(SleepStep(timer, 1f, false), sleepStep(timer, start, 5_000, 0, true))
    }

    @Test fun aTouchDuringTheFadeRestoresVolumeAndOffersMoreTime() {
        val timer = sleepTimerFor(SleepChoice.Minutes15, start)
        val deadline = start + 15 * 60_000L
        // Outside the fade a touch is just a touch.
        assertEquals(timer, sleepTouched(timer, deadline - 60_000, 0, 0))
        val offer = sleepTouched(timer, deadline - 4_000, 0, 0)
        assertEquals(SleepTimer.Offer(SleepChoice.Minutes15, deadline - 4_000 + SleepOfferMs), offer)
        assertEquals(SleepStep(offer, 1f, false), sleepStep(offer, deadline + 1_000, 0, 0, true))
    }

    @Test fun anUnansweredOfferFadesAgainAndStops() {
        val offer = SleepTimer.Offer(SleepChoice.Minutes15, start)
        val again = sleepStep(offer, start, 0, 0, true)
        assertEquals(SleepTimer.Armed(SleepChoice.Minutes15, start + SleepFadeMs), again.timer)
        assertTrue(sleepStep(again.timer, start + SleepFadeMs, 0, 0, true).stop)
    }

    @Test fun pillSaysWholeMinutesRoundedUp() {
        val timer = sleepTimerFor(SleepChoice.Minutes30, start)
        assertEquals("Stops in 18 min", sleepPillLabel(timer, start + 12 * 60_000L + 1, 0, 0, "film"))
        assertEquals("Stops in 1 min", sleepPillLabel(timer, start + 30 * 60_000L - 5_000, 0, 0, "film"))
        assertEquals("Stops after this episode", sleepPillLabel(sleepTimerFor(SleepChoice.EndOfItem, start), start, 0, 1, "episode"))
        assertEquals(null, sleepPillLabel(SleepTimer.Off, start, 0, 0, "film"))
    }

    @Test fun choicesNameWhatEnds() {
        assertEquals(listOf("Off", "15 minutes", "30 minutes", "45 minutes", "60 minutes", "End of this episode"),
            SleepChoice.entries.map { it.label(sleepItemNoun(episode = true, audio = false)) })
        assertEquals("End of this film", SleepChoice.EndOfItem.label(sleepItemNoun(episode = false, audio = false)))
        assertEquals("End of this part", SleepChoice.EndOfItem.label(sleepItemNoun(episode = false, audio = true)))
    }

    @Test fun anItemThatEndsShortOfItsCatalogueLengthStillSpendsTheTimer() {
        val timer = sleepTimerFor(SleepChoice.EndOfItem, start)
        // The catalogue says 60 minutes, the file ends at 58 with the volume
        // half faded: the timer's own clock never reaches zero.
        val faded = sleepStep(timer, start, 3_600_000 - 5_000, 3_600_000, playing = true)
        assertFalse(faded.stop)
        val ended = sleepItemEnded(timer)
        assertEquals(SleepStep(SleepTimer.Spent, 1f, true), ended)
        assertTrue("the next item waits", ended.timer.holdsNext)
        assertEquals(SleepTimer.Spent, sleepItemEnded(SleepTimer.Offer(SleepChoice.EndOfItem, start)).timer)
        val minutes = sleepTimerFor(SleepChoice.Minutes30, start)
        assertEquals("a minute timer is not about the item", SleepStep(minutes, 1f, false), sleepItemEnded(minutes))
        assertEquals(SleepStep(SleepTimer.Off, 1f, false), sleepItemEnded(SleepTimer.Off))
    }

    @Test fun takingTheEndRestoresTheVolumeAsAViewersPause() {
        var paused = false
        val player = object : SleepTarget {
            override val positionMs = 0L
            override val durationMs = 0L
            override val playing = false
            override var volume = 0.4f
            override fun pause() { paused = true }
        }
        player.take(sleepItemEnded(sleepTimerFor(SleepChoice.EndOfItem, start)))
        assertEquals(1f, player.volume)
        assertTrue(paused)
        assertEquals(SleepTimer.Spent, PlaybackCarry.sleep)
        PlaybackCarry.sleep = SleepTimer.Off
    }

    @Test fun thePlayersLengthCountsOnlyWhereItIsTheItems() {
        assertEquals(3_480_000L, filmDurationMs(3_480_000, filmClock = true, dynamic = false))
        assertNull("a session that starts part way has its own clock", filmDurationMs(3_480_000, filmClock = false, dynamic = false))
        assertNull("a playlist still growing", filmDurationMs(600_000, filmClock = true, dynamic = true))
        assertNull(filmDurationMs(androidx.media3.common.C.TIME_UNSET, filmClock = true, dynamic = false))
    }
}

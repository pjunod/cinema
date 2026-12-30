package tv.plurx.app.player

import androidx.media3.common.Format
import androidx.media3.common.TrackGroup
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The player's phase after its first frame (design §2.7). Media3 1.10.1 fires
 * onRenderedFirstFrame again after every in-place seek (onPositionReset resets
 * VideoFrameReleaseControl's first-frame state), and the telemetry measures
 * no time to first frame for a seek or for a repeated first frame. The panel
 * must not read that as "not started".
 */
class FirstFrameRecordTest {
    private fun phase(record: FirstFrameRecord) =
        playerInfoPhase(failed = false, presented = record.presented, buffering = false, ended = false, playing = true)

    @Test
    fun aSeekAfterTheFirstFrameStaysPlayingAndKeepsStartedIn() {
        val record = FirstFrameRecord()
        assertEquals(InfoPhase.Starting, phase(record))
        assertNull(record.timeToFirstFrameMs)

        record.attempt(10_000, seekPending = false)
        record.rendered(11_200) // the opening's first frame
        assertEquals(InfoPhase.Playing, phase(record))

        record.attempt(20_000, seekPending = true)
        record.rendered(20_300) // an in-place seek's first frame
        assertTrue(record.presented)
        assertEquals(InfoPhase.Playing, phase(record))
        assertEquals("Started in keeps the opening's time", 1_200L, record.timeToFirstFrameMs)
    }

    @Test
    fun aRepairBeforeTheFirstFrameIsStillTheSameStart() {
        // Build 2472: "Starting · 26 s" then "Started in 1.2 s", the repair's time.
        val record = FirstFrameRecord()
        record.attempt(10_000, seekPending = false)
        assertEquals(26_000L, record.startingElapsedMs(36_000))
        record.attempt(40_000, seekPending = false)
        assertEquals("the wait is still counted from the opening", 31_000L, record.startingElapsedMs(41_000))
        record.rendered(41_200)
        assertEquals(31_200L, record.timeToFirstFrameMs)
        assertNull("once started there is no starting time", record.startingElapsedMs(50_000))
        record.attempt(50_000, seekPending = false)
        record.rendered(51_000)
        assertEquals("a later reopen never replaces it", 31_200L, record.timeToFirstFrameMs)
    }

    @Test
    fun aSeekBeforeTheFirstFrameLeavesNoStartTime() {
        val record = FirstFrameRecord()
        record.attempt(10_000, seekPending = false)
        record.attempt(12_000, seekPending = true)
        assertEquals(InfoPhase.Starting, phase(record))
        record.rendered(13_000)
        assertEquals(InfoPhase.Playing, phase(record))
        assertNull(record.timeToFirstFrameMs)
    }

    @Test
    fun aPendingSeekCarriedIntoARepairLeavesNoStartTime() {
        // The reopen's reason is "fallback", "quality" or "selection", not "seek".
        val record = FirstFrameRecord()
        record.attempt(10_000, seekPending = false)
        record.attempt(12_000, seekPending = true)
        record.rendered(13_000)
        assertNull(record.timeToFirstFrameMs)
    }

    @Test
    fun theFirstAttemptIsTheOpeningEvenWithASeekPending() {
        val record = FirstFrameRecord()
        record.opened(10_000)
        record.attempt(12_000, seekPending = true)
        record.rendered(13_000)
        assertEquals(3_000L, record.timeToFirstFrameMs)
    }

    @Test
    fun theWaitCountsFromTheStartRequestThroughADisplayModeMatch() {
        val record = FirstFrameRecord()
        record.opened(10_000)
        assertEquals("counted before any attempt", 3_000L, record.startingElapsedMs(13_000))
        record.opened(12_000)
        record.attempt(14_000, seekPending = false)
        assertEquals(5_000L, record.startingElapsedMs(15_000))
        record.rendered(16_000)
        assertEquals(6_000L, record.timeToFirstFrameMs)
    }

    @Test
    fun aFirstFrameWithNoRecordedOpeningStillEndsStarting() {
        val record = FirstFrameRecord()
        record.rendered(1_000)
        assertTrue(record.presented)
        assertEquals(InfoPhase.Playing, phase(record))
        assertNull(record.timeToFirstFrameMs)
    }

    @Test
    fun nothingPresentedIsStartingWithNoStartTime() {
        val record = FirstFrameRecord()
        assertFalse(record.presented)
        assertNull(record.timeToFirstFrameMs)
        assertNull(record.startingElapsedMs(5_000))
    }

    @Test
    fun aSplitSessionComparesTheConfirmedTrackNotTheRequestedOne() {
        // The viewer asked for track 3; the player still plays track 1.
        assertEquals(1L, playingAudioIndex(confirmedSplitAudio = 1, selectedAudio = 3))
        // Not a split session: the selection is what plays.
        assertEquals(3L, playingAudioIndex(confirmedSplitAudio = null, selectedAudio = 3))
    }

    @Test
    fun aSingleSplitSoundtrackIsWhatIsSentForTheSelectionAndNoSwitch() {
        fun option(index: Long, selected: Boolean) = SplitHlsAudio.Option(
            index, TrackGroup(Format.Builder().setId("a$index").build()), 0, selected, default = false,
        )
        // The server copied sibling 1 beside a converted picture for track 0.
        assertNull(switchedSplitAudio(listOf(option(1, true))))
        assertEquals(1L, switchedSplitAudio(listOf(option(0, false), option(1, true))))
        assertNull(switchedSplitAudio(null))
    }
}


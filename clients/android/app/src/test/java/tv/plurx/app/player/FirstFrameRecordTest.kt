package tv.plurx.app.player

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

        record.rendered(1_200) // the opening's first frame, measured
        assertEquals(InfoPhase.Playing, phase(record))

        record.rendered(null) // an in-place seek's first frame: no measurement
        assertTrue(record.presented)
        assertEquals(InfoPhase.Playing, phase(record))
        assertEquals("Started in keeps the opening's time", 1_200L, record.timeToFirstFrameMs)
    }

    @Test
    fun aFirstFrameWithNoMeasurementStillEndsStarting() {
        // A first frame the telemetry declines to measure (an attempt already
        // completed, a surface re-attach) is still a presented frame.
        val record = FirstFrameRecord()
        record.rendered(null)
        assertTrue(record.presented)
        assertEquals(InfoPhase.Playing, phase(record))
        assertNull(record.timeToFirstFrameMs)
    }

    @Test
    fun nothingPresentedIsStarting() {
        assertFalse(FirstFrameRecord().presented)
    }

    @Test
    fun aSplitSessionComparesTheConfirmedTrackNotTheRequestedOne() {
        // The viewer asked for track 3; the player still plays track 1.
        assertEquals(1L, playingAudioIndex(confirmedSplitAudio = 1, selectedAudio = 3))
        // Not a split session: the selection is what plays.
        assertEquals(3L, playingAudioIndex(confirmedSplitAudio = null, selectedAudio = 3))
    }
}


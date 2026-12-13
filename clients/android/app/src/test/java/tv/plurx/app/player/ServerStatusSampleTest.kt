package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.PlaybackSessionStatus

/**
 * The status poll's transitions as the controller records them, read through
 * the player screen's own mapping into the panel model (design §2.7, Failed;
 * late responses).
 */
class ServerStatusSampleTest {
    private var nowMs = 0L
    private val sample = ServerStatusSample { nowMs }
    private val base = PlaybackInfoDetails(kind = SessionKind.Transcode, title = "Fixture", phase = InfoPhase.Playing)

    private fun status(id: String) = PlaybackSessionStatus(id = id, delivered_bps = 8_000_000, production_ahead_seconds = 42)
    private fun details() = base.withServerStatus(sample)
    private fun delivery() = playbackInfoRows(details()).first { it.id == "delivery_rate" }.value
    private fun failureListed() = dataAvailability(details()).any { it.first == "Server status" }
    private fun drawn(): String = buildPlaybackInfo(details()).pages
        .flatMap { page -> page.groups.flatMap { group -> group.lines } }.joinToString("\n")

    @Test
    fun aFailedPollDrawsTheLastSampleWithItsAgeAtOnce() {
        sample.begin("s1")
        nowMs = 1_000
        assertTrue(sample.answered("s1", status("s1")))
        nowMs = 3_000
        // Two seconds old and answering: a fresh reading, no age, no failure.
        assertEquals("8.0 Mb/s", delivery())
        assertFalse(failureListed())

        // The next request fails: the same sample, now with its age, and one
        // reason under Data availability, without waiting out six seconds.
        assertTrue(sample.failedRequest("s1"))
        assertEquals("8.0 Mb/s · 2 s ago", delivery())
        assertTrue(failureListed())
        assertEquals(1, dataAvailability(details()).count { it.first == "Server status" })
        assertTrue(drawn(), drawn().contains("The last request failed"))

        // The next answer clears the failure and the age.
        nowMs = 4_000
        assertTrue(sample.answered("s1", status("s1")))
        assertEquals("8.0 Mb/s", delivery())
        assertFalse(failureListed())
    }

    @Test
    fun aFailureWithNoSampleIsTheReasonAlone() {
        sample.begin("s1")
        assertTrue(sample.failedRequest("s1"))
        assertNull(delivery())
        assertTrue(failureListed())
        assertFalse(drawn(), drawn().contains("Mb/s"))
    }

    @Test
    fun aNewSessionClearsTheSampleAndTheFailure() {
        sample.begin("s1")
        sample.answered("s1", status("s1"))
        sample.failedRequest("s1")
        sample.begin("s2")
        assertNull(delivery())
        assertFalse(failureListed())
        // Stopping clears it too.
        sample.failedRequest("s2")
        sample.begin(null)
        assertFalse(failureListed())
    }

    @Test
    fun aLateResponseFromAPreviousSessionIsDiscarded() {
        sample.begin("s1")
        sample.begin("s2")
        assertFalse(sample.answered("s1", status("s1")))
        assertFalse(sample.failedRequest("s1"))
        assertNull(sample.status)
        assertNull(delivery())
        assertFalse(failureListed())
    }
}

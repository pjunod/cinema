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

    // The session kind (design §2.7): a whole-file HLS encode is a cached
    // transcode only when its first answer is already a finished, admitted
    // encode, decided once for the session id; the web's mirror rule (#2529).
    private fun producing(id: String, state: String, admitted: Boolean? = true) =
        PlaybackSessionStatus(id = id, producer_state = state, admitted = admitted)
    private fun kind(id: String?, vod: Boolean = true, mode: String = "transcode") =
        librarySessionKind(mode, id, vod, sample)

    @Test
    fun aTranscodeThatFinishesWhileItPlaysIsNotReLabelledAsACachedOne() {
        sample.begin("s-1")
        sample.answered("s-1", producing("s-1", "running"))
        assertEquals(SessionKind.Transcode, kind("s-1"))
        sample.answered("s-1", producing("s-1", "complete"))
        assertEquals("finished mid-film: still this transcode", SessionKind.Transcode, kind("s-1"))
        // A session whose first answer is already complete plays a finished conversion.
        sample.begin("s-2")
        sample.answered("s-2", producing("s-2", "complete"))
        assertEquals(SessionKind.CachedTranscode, kind("s-2"))
        sample.answered("s-2", producing("s-2", "running"))
        assertEquals("decided once for the session", SessionKind.CachedTranscode, kind("s-2"))
    }

    @Test
    fun aVodSessionReadsAsATranscodeUntilItsFirstAnswer() {
        sample.begin("s-1")
        assertEquals("no sample yet", SessionKind.Transcode, kind("s-1"))
        sample.failedRequest("s-1")
        assertEquals("a failed request is no sample", SessionKind.Transcode, kind("s-1"))
        // The first answer after the failure is the one that decides.
        sample.answered("s-1", producing("s-1", "complete"))
        assertEquals(SessionKind.CachedTranscode, kind("s-1"))
    }

    @Test
    fun aPreviousSessionsAnswerNeverDecidesTheKind() {
        sample.begin("s-1")
        sample.answered("s-1", producing("s-1", "complete"))
        assertEquals(SessionKind.CachedTranscode, kind("s-1"))
        // The player has switched to s-2 before its poll starts: s-1's
        // decision is s-1's alone.
        assertEquals(SessionKind.Transcode, kind("s-2"))
        sample.begin("s-2")
        // A late complete answer for s-1 is discarded, and decides nothing for s-2.
        assertFalse(sample.answered("s-1", producing("s-1", "complete")))
        assertEquals(SessionKind.Transcode, kind("s-2"))
        sample.answered("s-2", producing("s-2", "running"))
        assertEquals(SessionKind.Transcode, kind("s-2"))
        // A rollback to s-1 polls it again and restores its sample: its own
        // first answer still decides it.
        sample.begin("s-1")
        sample.restore(producing("s-1", "complete"), 0)
        assertEquals(SessionKind.CachedTranscode, kind("s-1"))
    }

    @Test
    fun onlyAnAdmittedFinishedWholeFileEncodeIsCached() {
        sample.begin("s-1")
        sample.answered("s-1", producing("s-1", "complete", admitted = false))
        assertEquals("not admitted", SessionKind.Transcode, kind("s-1"))
        sample.begin("s-2")
        sample.answered("s-2", producing("s-2", "complete", admitted = null))
        assertEquals("admission not reported", SessionKind.Transcode, kind("s-2"))
        sample.begin("s-3")
        sample.answered("s-3", producing("s-3", "complete"))
        assertEquals("a rolling session is never cached", SessionKind.Transcode, kind("s-3", vod = false))
        assertEquals(SessionKind.DirectPlay, kind("s-3", mode = "direct"))
        assertEquals(SessionKind.DirectStream, kind("s-3", mode = "remux"))
    }

    @Test
    fun aTranscodeStillEncodingOffersItsProductionRowsAndItsMissingReason() {
        sample.begin("s-1")
        sample.answered("s-1", producing("s-1", "running"))
        val encoding = base.copy(kind = kind("s-1")).withServerStatus(sample)
        val encodingRows = playbackInfoRows(encoding).map { it.id }
        for (id in listOf("producer_state", "production_actual", "production_target", "produced", "pacing", "suspend_count")) {
            assertTrue(id, id in encodingRows)
        }
        assertTrue(dataAvailability(encoding).any { it.first == "Reason" })
        assertEquals("Transcode", InfoMethod.of(encoding).label)
        assertTrue("encode_speed" in encodingRows && "server_ready" in encodingRows)

        // A finished conversion is still a transcode on the badge, without
        // the producer rows a stored encode has no use for.
        sample.begin("s-2")
        sample.answered("s-2", producing("s-2", "complete"))
        val cached = base.copy(kind = kind("s-2")).withServerStatus(sample)
        val cachedRows = playbackInfoRows(cached).map { it.id }
        assertFalse("producer_state" in cachedRows)
        assertTrue("encode_speed" in cachedRows && "server_ready" in cachedRows)
        assertFalse(dataAvailability(cached).any { it.first == "Reason" })
        assertEquals("Transcode", InfoMethod.of(cached).label)
    }
}

package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.SubTrack

/** What the shared-library and downloads players decide for a replay; the replay's own rules are SubtitleReplayTest's. */
class SubtitleReplayOtherPlayersTest {
    private val english = SubTrack(index = 0, codec = "subrip", language = "eng", native = true)
    private val french = SubTrack(index = 1, codec = "subrip", language = "fre", native = true)
    private val forced = SubTrack(index = 2, codec = "subrip", language = "eng", forced = true, native = true)
    private val forcedByTitle = SubTrack(index = 3, codec = "subrip", language = "eng", title = "English (Forced)", native = true)
    private val picture = SubTrack(index = 4, codec = "hdmv_pgs_subtitle", language = "eng", text = false, native = false)
    private val beyond = SubTrack(index = 1025, codec = "subrip", language = "eng", native = true)
    private val tracks = listOf(english, french, forced, forcedByTitle, picture, beyond)

    @Test fun `made captions or a full track count as on, a forced track does not`() {
        assertFalse(sharedReplayCaptionsOn(tracks, null, made = false))
        assertTrue(sharedReplayCaptionsOn(tracks, null, made = true))
        assertTrue(sharedReplayCaptionsOn(tracks, 1, made = false))
        assertFalse(sharedReplayCaptionsOn(tracks, 2, made = false))
        assertFalse(sharedReplayCaptionsOn(tracks, 3, made = false))
        assertTrue(sharedReplayCaptionsOn(tracks, 2, made = true))
        assertTrue(sharedReplayCaptionsOn(tracks, 9, made = false))
    }

    @Test fun `the pick follows the preferred language, then the audio`() {
        assertEquals(french, sharedReplayCandidate(tracks, preferred = "fra", audio = "eng"))
        assertEquals(english, sharedReplayCandidate(tracks, preferred = "en", audio = "fre"))
        assertEquals(french, sharedReplayCandidate(tracks, preferred = null, audio = "fr-CA"))
        assertEquals(english, sharedReplayCandidate(tracks, preferred = null, audio = null))
    }

    @Test fun `forced, picture and out of range tracks are never picked`() {
        assertNull(sharedReplayCandidate(listOf(forced, forcedByTitle, picture, beyond), "eng", "eng"))
        assertEquals(listOf(english, french, forced, forcedByTitle), sharedOfferedSubtitles(tracks))
    }

    @Test fun `a loan is followed by what the other server settles on`() {
        val loan = SharedReplayLoan(track = 0, replaced = 2)
        // Lending: nothing is asked, and an ask that settled without the track was refused.
        assertEquals(SharedLoanStep(loan), sharedReplayLoanStep(loan, lending = true, settling = true, selected = 2))
        assertEquals(SharedLoanStep(loan), sharedReplayLoanStep(loan, lending = true, settling = false, selected = 0))
        assertEquals(SharedLoanStep(loan, refused = true), sharedReplayLoanStep(loan, lending = true, settling = false, selected = 2))
        // Over: asked back at once, even with the track still on its way.
        val asked = loan.copy(asks = 1)
        assertEquals(SharedLoanStep(asked, ask = true, subtitle = 2), sharedReplayLoanStep(loan, lending = false, settling = true, selected = 2))
        // The loan stands until that has settled, so a second hold does not take the track for the viewer's.
        assertEquals(SharedLoanStep(asked), sharedReplayLoanStep(asked, lending = false, settling = true, selected = 0))
        assertEquals(SharedLoanStep(null), sharedReplayLoanStep(asked, lending = false, settling = false, selected = 2))
        // Still on the picture: Off once, and then the loan stands without asking again.
        val again = loan.copy(asks = 2)
        assertEquals(SharedLoanStep(again, ask = true, subtitle = null), sharedReplayLoanStep(asked, lending = false, settling = false, selected = 0))
        assertEquals(SharedLoanStep(again), sharedReplayLoanStep(again, lending = false, settling = false, selected = 0))
        assertEquals(SharedLoanStep(null), sharedReplayLoanStep(again, lending = false, settling = false, selected = null))
        assertEquals(SharedLoanStep(null), sharedReplayLoanStep(null, lending = false, settling = false, selected = 0))
    }

    @Test fun `a download's replay is the rewind, and ends without touching its captions`() {
        for ((captions, shown) in listOf(true to SubtitleReplaySubtitles.AlreadyOn, false to SubtitleReplaySubtitles.Unavailable)) {
            val session = SubtitleReplaySession()
            val begun = session.begin(600_000, captions, candidate = null, cues = null)
            assertEquals(570_000L, begun.seekToMs)
            assertNull(begun.enableTrack)
            assertEquals(shown, session.state?.subtitles)
            assertNull(session.observe(570_000, captions))
            assertNull(session.observe(600_000, captions))
            assertNull(session.state)
        }
    }
}

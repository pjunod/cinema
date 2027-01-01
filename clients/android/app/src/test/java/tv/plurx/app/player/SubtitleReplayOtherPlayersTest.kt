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

    @Test fun `the borrowed track goes back once the replay is over and the track is on`() {
        val loan = SharedReplayLoan(track = 0, replaced = 2)
        assertFalse(sharedReplayTakesBack(loan, replaying = true, selected = 0))
        assertTrue(sharedReplayTakesBack(loan, replaying = false, selected = 0))
        // Still on its way from the other server, or never granted: nothing to take back yet.
        assertFalse(sharedReplayTakesBack(loan, replaying = false, selected = 2))
        assertFalse(sharedReplayTakesBack(loan, replaying = false, selected = null))
        assertFalse(sharedReplayTakesBack(null, replaying = false, selected = 0))
    }

    @Test fun `a track that lands after it was given up for refused is shown as on`() {
        val session = SubtitleReplaySession()
        val begun = session.begin(600_000, false, sharedReplayCandidate(tracks, "eng", "eng"), null)
        assertEquals(0L, begun.enableTrack)
        session.enableFailed()
        assertEquals(SubtitleReplaySubtitles.Unavailable, session.state?.subtitles)
        session.observe(begun.seekToMs!!, sharedReplayCaptionsOn(tracks, 0, made = false))
        assertEquals(SubtitleReplaySubtitles.AlreadyOn, session.state?.subtitles)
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

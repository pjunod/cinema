package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Test
import tv.plurx.app.data.Item

class PlaybackInfoTest {
    private fun method(kind: SessionKind, liveCopiesBothTracks: Boolean = false) =
        InfoMethod.of(PlaybackInfoDetails(kind = kind, title = "", phase = InfoPhase.Playing, liveCopiesBothTracks = liveCopiesBothTracks)).label

    @Test
    fun methodBadgeHasFourWordsAndACachedTranscodeStaysTranscode() {
        assertEquals("Direct Play", method(SessionKind.DirectPlay))
        assertEquals("Direct Stream", method(SessionKind.DirectStream))
        assertEquals("Transcode", method(SessionKind.Transcode))
        assertEquals("Transcode", method(SessionKind.CachedTranscode))
        assertEquals("Offline", method(SessionKind.Offline))
    }

    /** A Live TV plan that copies both tracks only repackages the channel; any encode is a transcode. */
    @Test
    fun liveTvMethodFollowsThePlan() {
        assertEquals("Transcode", method(SessionKind.LiveTv))
        assertEquals("Direct Stream", method(SessionKind.LiveTv, liveCopiesBothTracks = true))
    }

    @Test
    fun playbackInfoPreservesStoredModesAndAddsDetails() {
        assertEquals(
            listOf("Compact", "Overview", "Details", "Diagnostics"),
            PlaybackStatsMode.entries.map { it.label },
        )
    }

    @Test
    fun playMenuCarriesTheWebMetadataHierarchy() {
        val episode = Item(
            id = 7,
            kind = "episode",
            title = "The Return",
            show_title = "Example Show",
            season_number = 2,
            episode_number = 5,
        )

        assertEquals("Example Show   ·   S2E5", playerSubtitle(episode))
        assertEquals(
            "Example Show   ·   S2E5   ·   The Return",
            playerHeading(episode.title, playerSubtitle(episode)),
        )
        assertEquals("Jun 10, 2026", playerDateLabel("2026-06-10", 2025))
        assertEquals("2025", playerDateLabel(null, 2025))
        assertEquals("1h 53m", playerRuntimeLabel(6_780_000))
        assertEquals("Jun 10, 2026   ·   1h 53m", playerContextLine("Jun 10, 2026", "1h 53m"))
    }
}

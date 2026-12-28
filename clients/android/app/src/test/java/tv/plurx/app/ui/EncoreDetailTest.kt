package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.PlaybackDefaults
import tv.plurx.app.data.PlaybackTrackDefault
import tv.plurx.app.data.SubtitleStream
import tv.plurx.app.data.Watch
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.SubtitleChoice

/** Encore's title page and its track panel on a television (contract §5.1). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreDetailTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }

    private val show = Item(id = 1, kind = "show", title = "Harbor Lights")
    private val season = Item(id = 2, kind = "season", title = "Season 2", season_number = 2, parent_id = 1)
    private val episodes = (1..8).map {
        Item(
            id = 10L + it, kind = "episode", title = "Part $it", show_title = "Harbor Lights", season_number = 2, episode_number = it, parent_id = 2,
            runtime_ms = 3_000_000, watch = if (it == 4) Watch(position_ms = 1_500_000, duration_ms = 3_000_000) else null,
        )
    }
    private val file = MediaFileDto(
        id = 90, filename = "part.2160p.mkv", available = true, probed = true, video_codec = "hevc", width = 3840, height = 2160, duration_ms = 3_000_000,
        audio_streams = listOf(AudioStream(index = 1, codec = "eac3", language = "en", channels = 6), AudioStream(index = 2, codec = "ac3", language = "fr", channels = 6)),
        subtitle_streams = listOf(SubtitleStream(index = 3, codec = "subrip", language = "en")),
        playback_defaults = PlaybackDefaults(audio = PlaybackTrackDefault(selected_index = 1), subtitle = PlaybackTrackDefault()),
    )
    private val opened = mutableListOf<Long>()
    private val played = mutableListOf<Pair<Long, PreplayTracks>>()

    private fun page(id: Long) {
        val vm = rig.viewModel { name, given ->
            when (name) {
                "item" -> when (val wanted = given[0] as Long) {
                    1L -> ItemDetail(show, children = listOf(season))
                    2L -> ItemDetail(season, children = episodes, ancestors = listOf(show))
                    else -> ItemDetail(episodes.first { it.id == wanted }, listOf(file), ancestors = listOf(show, season))
                }
                "annotations" -> ItemAnnotations()
                else -> error("No $name in this test")
            }
        }
        rig.host {
            DetailScreen(
                vm = vm, itemId = id,
                onOpenItem = { opened += it; rig.nav.navigate("detail") },
                onPlay = { _, _, from, tracks -> played += from to tracks }, onViewPhoto = {}, onRead = { _, _ -> }, onReadPdf = { _, _ -> }, onMakeChannel = {}, onBack = {},
            )
        }
    }

    @Test fun anEpisodeArrivesOnResumeWithItsShowSeasonAndTracksInSight() {
        page(14)
        assertEquals("Resume", rig.focused)
        listOf("Harbor Lights", "S2 · E4 · Part 4", "25 min left", "Season 2", "5 · Part 5").forEach { assertTrue(it, rig.shows(it)) }
        assertFalse(rig.shows("VOD"))
        rig.press(Key.DirectionCenter)
        assertEquals(1_500_000L to PreplayTracks.NONE, played.single())
    }

    @Test fun theRemoteWalksDownToTheSeasonAndAnEpisodeGivesFocusBack() {
        page(14)
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.startsWith("Audio"))
        rig.press(Key.DirectionDown)
        assertTrue("the row opens on this episode: ${rig.focused}", rig.focused.startsWith("4 · Part 4"))
        assertTrue("the header stays", rig.shows("S2 · E4 · Part 4"))
        rig.press(Key.DirectionRight)
        rig.press(Key.DirectionCenter)
        assertEquals(listOf(15L), opened)
        rig.back()
        assertTrue(rig.focused, rig.focused.startsWith("5 · Part 5"))
    }

    @Test fun theTrackPanelOpensOnWhatWouldPlayAndGivesFocusBack() {
        page(14)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, rig.focused.startsWith("English"))
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionRight)
        assertEquals("Off", rig.focused)
        rig.pressBack()
        assertTrue(rig.focused, rig.focused.startsWith("Audio") && rig.focused.contains("French"))
        rig.press(Key.DirectionUp)
        rig.press(Key.DirectionCenter)
        assertEquals(PreplayTracks(audio = 2), played.single().second)
    }

    @Test fun markingWatchedLeavesFocusOnMore() {
        page(14)
        rig.press(Key.DirectionRight, 3)
        assertEquals("More", rig.focused)
        rig.press(Key.DirectionCenter)
        assertEquals("Mark watched", rig.focused)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.asked.any { it.first == "markWatched" && it.second.first() == 14L })
        assertEquals("More", rig.focused)
    }

    @Test fun fileDetailsAreBehindMore() {
        page(14)
        rig.press(Key.DirectionRight, 3)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown, 6)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("Preparation"))
        rig.pressBack()
        assertEquals("More", rig.focused)
    }

    @Test fun theWatchlistOnAnEpisodeHoldsItsShow() {
        page(14)
        rig.press(Key.DirectionRight, 2)
        assertEquals("Watchlist", rig.focused)
        rig.press(Key.DirectionCenter)
        assertEquals(listOf(1L, "watchlist"), rig.asked.first { it.first == "addToList" }.second.take(2))
    }

    @Test fun choosingWhatTheServerWouldPickPinsNothing() {
        var tracks = PreplayTracks(audio = 2, subtitle = SubtitleChoice(3))
        fun choices() = encoreTrackChoices(file, listOf(file), tracks, { tracks = it }, {})
        choices().first.first { it.label == "English" }.activate()
        choices().second.first { it.label == "Off" }.activate()
        assertNull(tracks.audio)
        assertNull(tracks.subtitle)
        assertEquals(Triple("English", "Off", "4K"), encoreSelection(file, tracks).let { Triple(it.first.substringBefore(" ·"), it.second, it.third) })
    }

    @Test fun aCommentaryIsNamedByItsTitle() {
        assertEquals("Director's commentary" to "English · Stereo", encoreAudioName(AudioStream(index = 4, codec = "ac3", language = "en", channels = 2, title = "Director's commentary")))
    }
}

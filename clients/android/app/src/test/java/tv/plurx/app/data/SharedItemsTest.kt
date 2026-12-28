package tv.plurx.app.data

import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import okhttp3.Request
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test

/** Titles from another server as items: their ids, what they carry over, and what they may never reach. */
@OptIn(ExperimentalCoroutinesApi::class)
class SharedItemsTest {
    @Before fun setup() { Dispatchers.setMain(StandardTestDispatcher()); SharedTitles.signIn() }
    @After fun teardown() { SharedTitles.signOut(); Dispatchers.resetMain() }

    @Test fun anIdIsNegativeAndTheSameEverywhere() {
        val reference = SharedTitles.reference("42")
        val id = SharedItems.id(reference)
        // Pinned: a route saved by one version of the app is read by the next.
        assertEquals(PINNED, id)
        assertEquals(id, SharedTitles.item("42").asItem("Juniper").id)
        // Every part of the reference counts, and a file is not its title.
        val all = listOf(
            reference, reference.copy(item_id = "43"), reference.copy(library_id = "8"),
            reference.copy(import_id = reference.server_id), reference.copy(server_id = reference.import_id), reference.copy(catalogue_epoch = reference.import_id),
        ).map(SharedItems::id) + SharedItems.fileId(reference, SharedTitles.FILE)
        assertEquals(all.size, all.toSet().size)
        assertTrue(all.all { it < 0 && SharedItems.isShared(it) })
        assertFalse(SharedItems.isShared(42))
        val many = (1..20_000).map { SharedItems.id(reference.copy(item_id = "$it")) }
        assertEquals(many.size, many.toSet().size); assertTrue(many.all { it < 0 })
    }

    @Test fun aTitleIsKnownOnlyToTheSignInThatReadIt() {
        val read = SharedTitles.item("42", kind = "season") { put("parent", Json.encodeToJsonElement(SharedTitles.reference("41"))) }
        val card = read.asItem("Juniper")
        assertEquals(SharedTitles.reference("42"), SharedItems.link(card.id)?.reference)
        assertEquals(card, SharedItems.card(card.id))
        // Its show is known by reference, before anything has read it.
        assertEquals(SharedTitles.reference("41"), SharedItems.link(checkNotNull(card.parent_id))?.reference)
        assertNull(SharedItems.card(checkNotNull(card.parent_id)))

        SharedTitles.signIn("someone-else")
        assertNull(SharedItems.link(card.id)); assertNull(SharedItems.card(card.id)); assertNull(SharedItems.link(checkNotNull(card.parent_id)))
        // An answer that arrives late, for the account that has gone, does not get in.
        assertThrows(IllegalArgumentException::class.java) { read.asItem("Juniper") }
        assertNull(SharedItems.link(card.id))
        // Nor does it when the first account comes back: it signs in anew.
        SharedTitles.signIn()
        assertNull(SharedItems.link(card.id))
        assertThrows(IllegalArgumentException::class.java) { read.asItem("Juniper") }
        // Read again, it has the id a restored page still holds.
        assertEquals(card.id, SharedTitles.item("42").asItem("Juniper").id)
        assertNotNull(SharedItems.link(card.id))
        SharedTitles.signOut()
        assertNull(SharedItems.link(card.id))
    }

    @Test fun aRowKeepsWhatTheServerSentAndGuessesNothing() {
        val episode = SharedTitles.item("42", kind = "episode", title = "Low Water") {
            put("parent", Json.encodeToJsonElement(SharedTitles.reference("41"))); put("sort_title", "low water"); put("year", 2024); put("overview", "A ledger.")
            put("season_number", 2); put("episode_number", 4); put("resolution", 2160)
            put("watch", buildJsonObject { put("position_ms", 5_000); put("duration_ms", 10_000); put("watched", false) })
            put("presentation", buildJsonObject { put("runtime_ms", 3_000_000); put("air_date", "2024-05-01") })
        }.asItem(" Juniper ")
        assertEquals("Juniper", episode.shared?.serverName)
        assertEquals(SharedTitles.library, episode.shared?.library)
        assertEquals(SharedItems.id(SharedTitles.reference("41")), episode.parent_id)
        assertEquals(listOf("episode", "Low Water", "low water", 2024, "A ledger.", 2, 4, 2160L), listOf(episode.kind, episode.title, episode.sort_title, episode.year, episode.overview, episode.season_number, episode.episode_number, episode.resolution))
        assertEquals(Watch(5_000, 10_000, false), episode.watch)
        assertEquals(3_000_000L to "2024-05-01", episode.runtime_ms to episode.air_date)
        assertEquals(listOf("Drama"), episode.tags)
        // Its pictures are the link's; a path here would be asked of this server.
        assertNull(episode.poster); assertNull(episode.backdrop); assertNull(episode.library_id)

        val bare = SharedTitles.item("43", kind = "show").asItem("  ")
        assertEquals("Another server", bare.shared?.serverName)
        assertNull(bare.resolution); assertNull(bare.watch); assertNull(bare.parent_id)
        // Nothing of the link is ever written out.
        assertFalse(Json.encodeToString(episode).contains("Juniper"))
    }

    @Test fun aTitlePageAnswerBecomesAnItemDetail() {
        val answer = SharedTitles.detail("42", files = true, watch = SharedTitles.watch(1_500_000))
        val child = SharedTitles.item("44", kind = "episode").asItem("Juniper")
        val detail = answer.asItemDetail("Juniper", children = listOf(child))
        assertEquals(Watch(1_500_000, 6_000_000, false, updated_at = 1_700_000_000), detail.item.watch)
        assertEquals(listOf(child), detail.children)
        val file = detail.files.single()
        assertEquals(SharedItems.fileId(SharedTitles.reference("42"), SharedTitles.FILE), file.id)
        assertEquals(answer.files.single().reference, file.sharedFile?.reference)
        assertEquals("", file.filename)
        assertEquals(listOf(9007199254740993L, "mkv", "hevc", 3840L, 2160L, 10L, 6_000_000L), listOf(file.size, file.container, file.video_codec, file.width, file.height, file.bit_depth, file.duration_ms))
        assertFalse("nothing to play it from yet", file.available)
        // The other server says nothing of defaults or object audio, so neither is claimed.
        assertEquals(listOf(false to null), file.audio_streams.map { it.default to it.object_audio })
        assertEquals(listOf(false), file.subtitle_streams.map { it.default })
        assertNull(file.playback_defaults)

        val row = SharedContinueEntry(answer.item, checkNotNull(answer.watch)).asItem("Juniper")
        assertEquals(detail.item.watch, row.watch)
    }

    @Test fun anEpisodesSeriesIsNamedWhenItsServerNamesItAndStaysOnItsCard() {
        val named = SharedTitles.detail("42", kind = "episode", watch = SharedTitles.watch(1_500_000)) { put("show_title", "Harbor Lights") }
        assertEquals("Harbor Lights", named.asItemDetail("Juniper").item.show_title)
        val row = SharedContinueEntry(named.item, checkNotNull(named.watch)).asItem("Juniper")
        assertEquals("Harbor Lights", row.show_title)
        // A season's list does not name it: the list's row is as sent, the card keeps the name.
        val listed = SharedTitles.item("42", kind = "episode").asItem("Juniper")
        assertNull(listed.show_title)
        assertEquals("Harbor Lights", SharedItems.card(listed.id)?.show_title)
        // An older server sends nothing, and an empty name is no name.
        assertNull(SharedTitles.item("43", kind = "episode").asItem("Juniper").show_title)
        assertNull(SharedTitles.item("44", kind = "episode") { put("show_title", " ") }.asItem("Juniper").show_title)
    }

    @Test fun onlyWhatWorksForASharedTitleIsOffered() {
        for (kind in listOf("movie", "show", "season", "episode")) {
            val shared = SharedTitles.item("42", kind).asItem("Juniper").capabilities
            // The server refuses to mark a whole show or season.
            assertEquals(kind, ItemCapabilities(false, false, false, false, false, false, markWatched = kind in setOf("movie", "episode")), shared)
            assertEquals(ItemCapabilities(true, true, true, true, true, true, true), Item(id = 1, kind = kind, title = "Local").capabilities)
        }
        val season = SharedTitles.item("42", "season") { put("season_number", 2) }.asItem("Juniper")
        assertNull(bingePageContext(ItemDetail(season, ancestors = listOf(SharedTitles.item("41", "show").asItem("Juniper")))))
    }

    @Test fun noRequestToThisServerCarriesASharedId() {
        val id = SharedItems.id(SharedTitles.reference("42"))
        assertEquals(42L, SharedItems.requireLocal(42))
        assertThrows(IllegalArgumentException::class.java) { SharedItems.requireLocal(id) }
        // Addresses built away from the view model: photos, artwork, sessions, the reader.
        val paths = listOf("items/$id", "items/$id/photo", "files/$id/hls/start", "files/$id/subtitles/ai", "binge/shows/$id", "binge/episodes/$id/skip")
        for (client in listOf(Net.client, Net.profileClient("profile"))) for (path in paths) {
            val refusal = assertThrows(path, IOException::class.java) { client.newCall(Request.Builder().url("https://b.test/api/v1/$path").build()).execute() }
            assertEquals("This title is on another server.", refusal.message)
        }
        listOf("/api/v1/items/42", "/api/v1/items/42/photo", "/api/v1/shared/imports/-1/art/x", "/api/v1/libraries").forEach(SharedItems::requireLocalPath)
    }

    private companion object { const val PINNED = -2910534705657871175L }
}

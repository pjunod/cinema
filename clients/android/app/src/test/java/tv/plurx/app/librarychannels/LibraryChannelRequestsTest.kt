package tv.plurx.app.librarychannels

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelDefinition
import tv.plurx.app.data.LibraryChannelFavourite
import tv.plurx.app.data.LibraryChannelPreviewRequest
import tv.plurx.app.data.LibraryChannelRebuild
import tv.plurx.app.data.LibraryChannelRecipe
import tv.plurx.app.data.LibraryChannelUpdate
import tv.plurx.app.data.LibraryChannelVisibility
import tv.plurx.app.data.Net
import tv.plurx.app.data.Session
import tv.plurx.app.data.SubjectPreviewRequest

/** What the server's own channels are asked for, over HTTP, and what is played from the answer. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class LibraryChannelRequestsTest {
    private val sent = ConcurrentHashMap<String, JsonObject>()
    private val answers = ConcurrentHashMap<String, String>()
    private lateinit var server: HttpServer
    private lateinit var origin: String
    private val player by lazy { LibraryChannelPlayer.get(ApplicationProvider.getApplicationContext<Application>()) }
    private fun setApi(value: Any?) = LibraryChannelPlayer::class.java.getDeclaredField("api").apply { isAccessible = true }.set(player, value)

    @Before fun serve() {
        server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0).apply {
            createContext("/") { exchange ->
                val call = "${exchange.requestMethod} ${exchange.requestURI.path.removePrefix("/api/v1/library-channels")}"
                val body = exchange.requestBody.use { it.readBytes() }.decodeToString()
                if (body.isNotEmpty()) sent[call] = Json.parseToJsonElement(body).jsonObject
                val answer = answers[call]?.toByteArray()
                exchange.responseHeaders.add("Content-Type", "application/json")
                exchange.sendResponseHeaders(if (answer == null) 422 else 200, answer?.size?.toLong() ?: -1L)
                answer?.let { bytes -> exchange.responseBody.use { it.write(bytes) } }
                exchange.close()
            }
            start()
        }
        origin = "http://127.0.0.1:${server.address.port}"
        Session.origin = origin
    }

    @After fun stop() {
        setApi(null)
        player.stop(clearProfile = true)
        server.stop(0)
        Session.origin = ""
    }

    /** The server names the playlist by its path alone, which a player cannot open. */
    @Test fun joiningAChannelPlaysThePlaylistOfTheServerItIsOn() {
        val now = System.currentTimeMillis()
        answers["POST /a/resolve"] = """{"source":"library","channel_id":"a","definition_revision":1,"generation_id":"g","occurrence":{"cycle":0,"ordinal":0},"server_now_ms":$now,"starts_at_ms":${now - 60_000},"ends_at_ms":${now + 600_000},"item_id":1,"file_id":1,"position_ms":60000,"capabilities":{"join_schedule":true,"watch_from_start":true,"seek_while_following":false,"record":false}}"""
        setApi(Net.api(origin))
        // The number of the join is the player's own, and comes back in the answer.
        val next = LibraryChannelPlayer::class.java.getDeclaredField("tuneSequence").apply { isAccessible = true }.getLong(player) + 1
        answers["POST /a/sessions"] = """{"playback":{"session_id":"s1","playlist_url":"/api/v1/hls/s1/index.m3u8","start_seconds":60.0},"library_channel":{"channel_id":"a","generation_id":"g","cycle":0,"ordinal":0,"tune_sequence":$next,"starts_at_ms":${now - 60_000},"ends_at_ms":${now + 600_000}}}"""
        player.tune(LibraryChannel("a", 1, "Harbor Nights", enabled = true, revision = 1, recipe = LibraryChannelRecipe()))
        val until = System.currentTimeMillis() + 10_000
        while (player.player.currentMediaItem == null && player.state.value.problem == null && System.currentTimeMillis() < until) { ShadowLooper.idleMainLooper(); Thread.sleep(20) }
        assertEquals(null, player.state.value.problem)
        assertEquals("$origin/api/v1/hls/s1/index.m3u8", player.player.currentMediaItem?.localConfiguration?.uri.toString())
    }

    /**
     * The recipes are the ones the server's own test reads
     * (`subject_absence_preserves_intent_without_changing_request_replay_hash`).
     * It refuses one with a field missing, however ordinary its value; only a
     * year that is not set may be left out.
     */
    @Test fun aRecipeIsSentWithEveryFieldTheServerRequires() = runBlocking {
        val api = Net.api(origin)
        val cases = Json.parseToJsonElement(checkNotNull(javaClass.classLoader?.getResource("channel-subject-wire.json")).readText()).jsonObject.getValue("cases").jsonArray
        for (case in cases.map { it.jsonObject.getValue("recipe").jsonObject }.filter { "subject" in it }) {
            val recipe = Net.json.decodeFromJsonElement(LibraryChannelRecipe.serializer(), case)
            val accepted = JsonObject(case.filterNot { it.key.startsWith("year_") && it.value == JsonNull })
            sent.clear()
            runCatching { api.previewLibraryChannel(LibraryChannelPreviewRequest(recipe)) }
            runCatching { api.createSubjectPreview(SubjectPreviewRequest(recipe)) }
            runCatching { api.createLibraryChannel(LibraryChannelDefinition(name = "n", description = "", visibility = LibraryChannelVisibility.personal, enabled = false, recipe = recipe)) }
            runCatching { api.updateLibraryChannel("a", LibraryChannelUpdate(expected_revision = 0, name = "n", description = "", visibility = LibraryChannelVisibility.personal, enabled = false, recipe = recipe)) }
            assertEquals(setOf("POST /preview", "POST /subject-previews", "POST ", "PUT /a"), sent.keys.toSet())
            sent.forEach { (call, body) -> assertEquals(call, accepted, body["recipe"]) }
            assertTrue(sent.getValue("POST /subject-previews").containsKey("request_id"))
            assertTrue(sent.getValue("POST ").keys.containsAll(listOf("request_id", "name", "enabled", "visibility", "description")))
            assertTrue(sent.getValue("PUT /a").keys.containsAll(listOf("expected_revision", "request_id", "name", "enabled")))
        }
    }

    /** The other changes a channel is sent, each with what the server does not fill in itself. */
    @Test fun aFavoriteAndAScheduleChangeAreSentWhole() = runBlocking {
        val api = Net.api(origin)
        runCatching { api.setLibraryChannelFavourite("a", LibraryChannelFavourite(false)) }
        assertEquals(setOf("favourite"), sent.getValue("PUT /a/favourite").keys)
        for (activation in listOf("next_programme", "next_rotation")) {
            runCatching { api.rebuildLibraryChannel("a", LibraryChannelRebuild(0, activation = activation)) }
            assertTrue(sent.getValue("POST /a/rebuild").keys.containsAll(listOf("expected_revision", "request_id", "activation")))
        }
    }
}

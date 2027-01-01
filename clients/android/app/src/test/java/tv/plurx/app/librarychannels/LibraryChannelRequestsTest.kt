package tv.plurx.app.librarychannels

import android.app.Application
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.test.core.app.ApplicationProvider
import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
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
    private val called = java.util.concurrent.CopyOnWriteArrayList<String>()
    /** The calls whose answers wait until the test lets them go. */
    private val held = ConcurrentHashMap<String, CountDownLatch>()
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
                called += call
                held[call]?.await(20, TimeUnit.SECONDS)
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
        join()
        until { player.player.currentMediaItem != null || player.state.value.problem != null }
        assertEquals(null, player.state.value.problem)
        assertEquals("$origin/api/v1/hls/s1/index.m3u8", player.player.currentMediaItem?.localConfiguration?.uri.toString())
    }

    /** The viewer has gone on; the session it made is given back and nothing plays. */
    @Test fun theAnswerToAJoinThatWasStoppedChangesNothing() {
        val answer = CountDownLatch(1)
        held["POST /a/sessions"] = answer
        join()
        until { "POST /a/sessions" in called }
        player.stop(byViewer = true)
        val stopped = player.state.value
        assertEquals("a", stopped.stopped?.channelId); assertTrue(stopped.stopped?.at != null)
        answer.countDown()
        until { called.any { it.startsWith("DELETE") && it.endsWith("s1") } }
        assertTrue("$called", called.any { it.startsWith("DELETE") && it.endsWith("s1") })
        ShadowLooper.idleMainLooper()
        assertEquals(null, player.player.currentMediaItem); assertEquals(stopped, player.state.value)
    }

    /** Stopped while a join gives back the session before it: the channel joined does not start after all. */
    @Test fun aStopWhileTheLastSessionIsGivenBackStartsNothing() {
        join()
        until { player.player.currentMediaItem != null }
        val given = CountDownLatch(1)
        held["DELETE /api/v1/hls/s1"] = given
        join("s2")
        until { "DELETE /api/v1/hls/s1" in called }
        player.stop(byViewer = true)
        val stopped = player.state.value
        given.countDown()
        until { "DELETE /api/v1/hls/s2" in called }
        assertTrue("$called", "DELETE /api/v1/hls/s2" in called)
        ShadowLooper.idleMainLooper()
        assertEquals(null, player.player.currentMediaItem); assertEquals(stopped, player.state.value)
    }

    /** The picture a join replaces can fail before the join is answered. */
    @Test fun anErrorOfTheOldPictureDoesNotEndTheJoinThatReplacesIt() {
        val answer = CountDownLatch(1)
        held["POST /a/sessions"] = answer
        join()
        until { "POST /a/sessions" in called }
        val set = player.player.javaClass.getDeclaredField("listeners").apply { isAccessible = true }.get(player.player)
        val each = set.javaClass.getDeclaredField("listeners").apply { isAccessible = true }.get(set) as Iterable<*>
        each.map { it!!.javaClass.getDeclaredField("listener").apply { isAccessible = true }.get(it) as Player.Listener }
            .filter { it.javaClass.name.startsWith("tv.plurx.") }.forEach { it.onPlayerError(PlaybackException("gone", null, PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED)) }
        assertTrue(player.state.value.busy); assertEquals("a", player.state.value.joining?.id)
        answer.countDown()
        until { player.player.currentMediaItem != null || player.state.value.problem != null }
        assertEquals("a", player.state.value.watching?.id); assertEquals(null, player.state.value.problem)
    }

    private fun until(done: () -> Boolean) {
        val end = System.currentTimeMillis() + 10_000
        while (!done() && System.currentTimeMillis() < end) { ShadowLooper.idleMainLooper(); Thread.sleep(20) }
    }

    /** Asks for channel a, which the server answers with [session]. */
    private fun join(session: String = "s1") {
        val now = System.currentTimeMillis()
        answers["POST /a/resolve"] = """{"source":"library","channel_id":"a","definition_revision":1,"generation_id":"g","occurrence":{"cycle":0,"ordinal":0},"server_now_ms":$now,"starts_at_ms":${now - 60_000},"ends_at_ms":${now + 600_000},"item_id":1,"file_id":1,"position_ms":60000,"capabilities":{"join_schedule":true,"watch_from_start":true,"seek_while_following":false,"record":false}}"""
        setApi(Net.api(origin))
        // The number of the join is the player's own, and comes back in the answer.
        val next = LibraryChannelPlayer::class.java.getDeclaredField("tuneSequence").apply { isAccessible = true }.getLong(player) + 1
        answers["POST /a/sessions"] = """{"playback":{"session_id":"$session","playlist_url":"/api/v1/hls/$session/index.m3u8","start_seconds":60.0},"library_channel":{"channel_id":"a","generation_id":"g","cycle":0,"ordinal":0,"tune_sequence":$next,"starts_at_ms":${now - 60_000},"ends_at_ms":${now + 600_000}}}"""
        player.tune(LibraryChannel("a", 1, "Harbor Nights", enabled = true, revision = 1, recipe = LibraryChannelRecipe()))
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

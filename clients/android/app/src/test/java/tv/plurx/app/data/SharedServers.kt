package tv.plurx.app.data

import java.io.IOException
import java.util.Collections
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody

/** Other servers as this one's shared routes answer for them, each with one movie
 * library. As there, a server is read for one request at a time and one that comes meanwhile is refused. */
internal class SharedServers(vararg names: String) {
    /** With a [season] it is that season's [episode]; [show] is its series, which not every server names. */
    class Title(val id: String, val title: String, val watchedAt: Long = 0, val season: Int? = null, val episode: Int? = null, val show: String? = null)

    class Server(val name: String, number: Int) {
        val library = SharedLibraryIdentity(
            "${number}1111111-1111-4111-8111-111111111111", "${number}2222222-2222-4222-8222-222222222222",
            "${number}3333333-3333-4333-8333-333333333333", "7",
        )
        var libraryName = "Films"
        /** A second library, with the same titles. */
        var secondLibrary: String? = null
        /** How many more requests find it being read for another device. */
        var busyElsewhere = 0
        internal val reading = java.util.concurrent.atomic.AtomicBoolean()
        var offline = false
        /** A Plex server this viewer has not linked an account for; its reads are refused. */
        var linkRequired = false
        /** Holds this server's answers until counted down. */
        var held: java.util.concurrent.CountDownLatch? = null
        /** Null from a server that does not count. */
        var total: Int? = 312
        var titles = emptyList<Title>()
        var continuing = emptyList<Title>()
    }

    val servers = names.mapIndexed { index, name -> Server(name, index + 1) }
    operator fun get(name: String) = servers.single { it.name == name }

    /** Every path asked, in order. */
    val asked: MutableList<String> = Collections.synchronizedList(mutableListOf())

    val transport: OkHttpClient = OkHttpClient.Builder().addInterceptor { chain ->
        val url = chain.request().url
        asked += url.encodedPath + url.encodedQuery?.let { "?$it" }.orEmpty()
        val server = servers.firstOrNull { it.library.import_id in url.encodedPath }
        val free = server == null || server.reading.compareAndSet(false, true)
        val (code, body) = try {
            if (free) server?.held?.await()
            if (server?.secondLibrary != null) Thread.sleep(50)
            if (!free || server != null && server.busyElsewhere-- > 0) 429 to """{"code":"sharing_metadata_capacity","message":"sharing metadata capacity"}"""
            else answer(url.encodedPath.removePrefix("/api/v1/"), url.queryParameter("q").orEmpty())
        } finally { if (free) server?.reading?.set(false) }
        Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(code).message("fixture")
            .body(body.toResponseBody("application/json".toMediaType())).build()
    }.build()

    private fun answer(path: String, q: String): Pair<Int, String> {
        if (path == "shared/libraries") return 200 to buildJsonObject {
            put("libraries", buildJsonArray {
                servers.forEach { server ->
                    listOfNotNull(server.library.library_id, "8".takeIf { server.secondLibrary != null }).forEach { library ->
                        add(buildJsonObject { scope(server); put("library_id", library); put("source_name", server.name); put("availability", if (server.linkRequired) SharedPlexAccountLink.AVAILABILITY else "unverified") })
                    }
                }
            })
        }.toString()
        if (path == "shared/continue-watching") return 200 to buildJsonObject {
            put("groups", buildJsonArray {
                servers.forEach { server -> add(buildJsonObject { scope(server); put("source_name", server.name); put("count", server.continuing.size) }) }
            })
        }.toString()
        val server = servers.firstOrNull { it.library.import_id in path } ?: throw IOException("Unknown route $path")
        if (server.linkRequired) return 409 to """{"code":"plex_account_link_required","message":"Link a Plex account"}"""
        if (path.endsWith("/watched")) {
            server.continuing = server.continuing.filterNot { "/items/${it.id}/" in "/$path" }
            return 200 to buildJsonObject {
                put("updated", 1)
                put("watch", buildJsonObject { put("position_ms", 0); put("duration_ms", 6_000_000); put("watched", true); put("sequence", 2); put("updated_at_ms", 1_000_000) })
            }.toString()
        }
        if (path.endsWith("/continue-watching")) return 200 to buildJsonObject {
            scope(server); put("source_name", server.name); put("count", server.continuing.size)
            put("availability", if (server.offline) "unavailable" else "online")
            put("items", buildJsonArray {
                if (!server.offline) server.continuing.forEach { title ->
                    add(buildJsonObject {
                        put("item", item(server, title))
                        put("watch", buildJsonObject {
                            put("position_ms", 1_800_000); put("duration_ms", 6_000_000); put("watched", false)
                            put("sequence", 1); put("updated_at_ms", title.watchedAt * 1000)
                        })
                    })
                }
            })
        }.toString()
        if (server.offline) return 503 to buildJsonObject { put("code", "sharing_source_unavailable"); put("message", "Source unavailable") }.toString()
        if (path.endsWith("/libraries")) return 200 to buildJsonObject {
            scope(server)
            put("libraries", buildJsonArray {
                listOfNotNull(server.library.library_id to server.libraryName, server.secondLibrary?.let { "8" to it }).forEach { (id, name) ->
                    add(buildJsonObject { put("library_id", id); put("name", name); put("kind", "movie"); put("anime", false) })
                }
            })
        }.toString()
        if (path.endsWith("/items")) return 200 to buildJsonObject {
            put("items", buildJsonArray { server.titles.filter { it.title.contains(q, ignoreCase = true) }.forEach { add(item(server, it, path.split('/')[4])) } })
            put("catalogue_revision", 1); put("scope_generation", 1); put("catalogue_generation", 1)
            server.total?.let { put("total", it) }
        }.toString()
        throw IOException("Unknown route $path")
    }

    private fun kotlinx.serialization.json.JsonObjectBuilder.scope(server: Server) {
        put("import_id", server.library.import_id); put("server_id", server.library.server_id); put("catalogue_epoch", server.library.catalogue_epoch)
    }

    private fun item(server: Server, title: Title, library: String = server.library.library_id) = buildJsonObject {
        put("source", "shared"); put("reference", Json.encodeToJsonElement(server.library.copy(library_id = library).reference(title.id)))
        put("title", title.title); put("kind", if (title.season == null) "movie" else "episode"); put("year", 2023)
        title.season?.let { put("season_number", it) }; title.episode?.let { put("episode_number", it) }; title.show?.let { put("show_title", it) }; put("genres", buildJsonArray { add("Thriller") })
    }
}

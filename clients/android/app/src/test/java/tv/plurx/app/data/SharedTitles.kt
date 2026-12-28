package tv.plurx.app.data

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.JsonPrimitive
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

/** Titles from another server, read the only way the app can: by the signed-in client, from an answer made here. */
internal object SharedTitles {
    val library = SharedLibraryIdentity("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333", "7")
    const val FILE = "9007199254740993"

    fun reference(item: String) = library.reference(item)

    fun signIn(token: String = "fixture-bearer") { Session.origin = "https://b.test"; Session.token = token }
    fun signOut() { Session.token = null; Session.origin = "" }

    /** The title page's answer for [item]; [extra] adds to its item, and [picture] is every artwork's bytes. */
    fun detail(
        item: String, kind: String = "movie", title: String = "Night Ferry", picture: ByteArray? = null,
        watch: JsonObject? = null, files: Boolean = false, extra: JsonObjectBuilder.() -> Unit = {},
    ): SharedLibraryDetail {
        val poster = "/api/v1/shared/imports/${library.import_id}/art/" + "A".repeat(272)
        val wide = poster.dropLast(1) + "B"
        val body = buildJsonObject {
            put("item", buildJsonObject {
                put("source", "shared"); put("reference", Json.encodeToJsonElement(reference(item))); put("title", title); put("kind", kind); put("genres", buildJsonArray { add("Drama") })
                if (picture != null) {
                    put("art", buildJsonArray {
                        add(buildJsonObject { put("kind", "poster"); put("variant", "w300"); put("url", poster) })
                        add(buildJsonObject { put("kind", "backdrop"); put("variant", "w780"); put("url", wide) })
                    })
                    put("poster_url", poster); put("backdrop_url", wide)
                }
                extra()
            })
            put("files", if (files) buildJsonArray { add(file(item)) } else JsonArray(emptyList()))
            watch?.let { put("watch", it) }
            put("delivery_status", "unavailable")
        }.toString()
        val transport = OkHttpClient.Builder().addInterceptor { chain ->
            val art = "/art/" in chain.request().url.encodedPath
            Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(200).message("fixture")
                .header("Content-Type", if (art) "image/png" else "application/json")
                .body(if (art) checkNotNull(picture).toResponseBody("image/png".toMediaType()) else body.toResponseBody("application/json".toMediaType())).build()
        }.build()
        return runBlocking { SharedLibraryClient.forTest(transport).detail(reference(item)) }
    }

    fun item(item: String, kind: String = "movie", title: String = "Night Ferry", picture: ByteArray? = null, extra: JsonObjectBuilder.() -> Unit = {}) =
        detail(item, kind, title, picture, extra = extra).item

    fun watch(position: Long, watched: Boolean = false) = buildJsonObject {
        put("position_ms", position); put("duration_ms", 6_000_000); put("watched", watched); put("sequence", 1); put("updated_at_ms", 1_700_000_000_999)
    }

    private fun file(item: String) = buildJsonObject {
        val revision = "a".repeat(64)
        put("file_id", FILE); put("revision", revision); put("size", "9007199254740993"); put("container", "mkv"); put("video_codec", "hevc")
        put("width", 3840); put("height", 2160); put("duration_ms", 6_000_000); put("bit_depth", 10); put("probed", true)
        put("audio_streams", buildJsonArray { add(buildJsonObject { put("index", 1); put("codec", "truehd"); put("language", "en"); put("channels", 8); put("default", true); put("object_audio", JsonPrimitive("atmos")) }) })
        put("subtitle_streams", buildJsonArray { add(buildJsonObject { put("index", 2); put("codec", "subrip"); put("language", "en"); put("default", true) }) })
        put("reference", buildJsonObject { put("item", Json.encodeToJsonElement(reference(item))); put("file_id", FILE); put("revision", revision) })
    }
}

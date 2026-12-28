package tv.plurx.app.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.net.Uri
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import tv.plurx.app.data.*
import tv.plurx.app.livetv.*
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentSkipListSet
import kotlin.concurrent.thread

/**
 * A whole small server on the device's own loopback, for [EncoreDeviceWalkTest]:
 * one profile, one movie library, one show library, Live TV with a guide and a
 * finished recording, and one library channel. Every title, name and picture
 * is invented here. It listens on 127.0.0.1 only and stores nothing.
 *
 * Nothing can play unless [playable]: a playback decision is refused and a
 * channel start answers that the tuners are busy, whatever the walk selects.
 * The one clip it can play is Meridian's silent `meridian-owner-green.mp4`. A
 * channel, once started, broadcasts that clip's first two seconds over and over
 * (`encore-walk-live.ts`, the same picture copied into a broadcast's container).
 */
internal class EncoreWalkFixture(private val playable: Boolean) : AutoCloseable {
    private val socket = ServerSocket(0, 64, InetAddress.getByName("127.0.0.1"))
    val origin = "http://127.0.0.1:${socket.localPort}"

    /** Requests this fixture has no answer for, for the walk log. */
    val unanswered: MutableSet<String> = ConcurrentSkipListSet()

    private val json = Json { encodeDefaults = true; explicitNulls = false }
    private val nowMs = System.currentTimeMillis()
    private val now = nowMs / 1000
    private val pictures = ConcurrentHashMap<String, ByteArray>()
    private val clip by lazy {
        InstrumentationRegistry.getInstrumentation().context.assets.open("meridian-owner-green.mp4").use { it.readBytes() }
    }

    private val broadcast by lazy {
        InstrumentationRegistry.getInstrumentation().context.assets.open("encore-walk-live.ts").use { it.readBytes() }
    }

    private val movies: List<Item> = MOVIES.mapIndexed { index, title ->
        val id = 101L + index
        Item(
            id = id, library_id = MOVIE_LIBRARY, kind = "movie", title = title, year = 2011 + index,
            overview = "$title is an invented film. A surveyor returns to the valley she mapped as a student and finds " +
                "that one village is missing from every chart but her own. The search for it takes a winter, a borrowed " +
                "boat and the help of the one neighbour who remembers the road.",
            poster = "/api/v1/images/$id/poster", backdrop = "/api/v1/images/$id/backdrop",
            runtime_ms = (88L + index * 5) * 60_000, resolution = if (index % 3 == 1) 1080 else 2160,
            added_at = now - index * 86_400L,
            watch = when (index) {
                3 -> Watch(position_ms = 2_700_000, duration_ms = 6_180_000, updated_at = now - 3_600)
                6 -> Watch(position_ms = 5_400_000, duration_ms = 7_080_000, updated_at = now - 90_000)
                8 -> Watch(watched = true, updated_at = now - 900_000)
                else -> null
            },
        )
    }

    private val shows: List<Item> = SHOWS.mapIndexed { index, title ->
        val id = 201L + index
        Item(
            id = id, library_id = SHOW_LIBRARY, kind = "show", title = title, year = 2014 + index,
            overview = "$title is an invented series about the night crew of a small harbour radio station.",
            poster = "/api/v1/images/$id/poster", backdrop = "/api/v1/images/$id/backdrop",
            resolution = if (index % 2 == 0) 2160 else 1080, child_count = if (index == 0) 2 else 1,
            added_at = now - index * 86_400L - 40_000,
            rollup = if (index == 0) Rollup(leaves = 14, watched = 2) else Rollup(leaves = 8),
        )
    }

    private fun seasonId(show: Long, season: Int) = show * 100 + season
    private fun seasons(show: Item): List<Item> = (1..(show.child_count ?: 1).toInt()).map { season ->
        Item(
            id = seasonId(show.id, season), library_id = SHOW_LIBRARY, kind = "season", parent_id = show.id,
            title = "Season $season", season_number = season, show_title = show.title, poster = show.poster, backdrop = show.backdrop,
            child_count = 8, rollup = Rollup(leaves = 8, watched = if (show.id == 201L && season == 1) 2 else 0),
        )
    }

    private fun episodes(season: Item): List<Item> = EPISODES.mapIndexed { index, title ->
        val id = season.id * 100 + index + 1
        val tracked = season.id == seasonId(201, 1)
        Item(
            id = id, library_id = SHOW_LIBRARY, kind = "episode", parent_id = season.id,
            title = when (id) { LONG_EPISODE -> LONG_TITLE; SHORT_EPISODE -> SHORT_TITLE; else -> title }, show_title = season.show_title,
            season_number = season.season_number, episode_number = index + 1, air_date = "2024-03-%02d".format(index + 1),
            overview = "The station loses its signal in the storm, and somebody on the pier keeps answering anyway.",
            poster = "/api/v1/images/$id/backdrop", backdrop = season.backdrop, runtime_ms = 47L * 60_000,
            resolution = if (index % 2 == 0) 2160 else 1080,
            watch = when {
                !tracked -> null
                index < 2 -> Watch(watched = true, updated_at = now - 200_000 + index)
                index == 2 -> Watch(position_ms = 1_260_000, duration_ms = 2_820_000, updated_at = now - 7_200)
                else -> null
            },
        )
    }

    private val seasonsById = shows.flatMap(::seasons).associateBy { it.id }
    private val everything: Map<Long, Item> =
        (movies + shows + seasonsById.values + seasonsById.values.flatMap(::episodes)).associateBy { it.id }
    private val partEpisode = episodes(seasonsById.getValue(seasonId(201, 1)))[2]
    /** The first episodes of three shows. The second has a name no card has room for, the third one that fits on its line. */
    private val nextEpisodes = listOf(203L, 204L, 206L).map { episodes(seasonsById.getValue(seasonId(it, 1)))[0] }

    private fun file(item: Item): MediaFileDto {
        // What the clip really is. A richer description would have the player ask for a conversion this server cannot make.
        if (item.title == PLAYER_TITLE) return MediaFileDto(FILE_BASE + item.id, "Quiet.Signal.mp4", size = clip.size.toLong(), duration_ms = 30_000,
            container = "mp4", video_codec = "h264", width = 320, height = 180, bit_depth = 8)
        val uhd = item.resolution == 2160L
        return MediaFileDto(
            id = FILE_BASE + item.id, filename = "${item.title.replace(' ', '.')}.${if (uhd) "2160p" else "1080p"}.mkv",
            size = if (uhd) 42_000_000_000 else 9_000_000_000,
            duration_ms = item.runtime_ms,
            container = "mkv", video_codec = if (uhd) "hevc" else "h264", width = if (uhd) 3840 else 1920, height = if (uhd) 2160 else 1080,
            bit_depth = if (uhd) 10 else 8, hdr = if (uhd) "hdr10" else null, hdr_format = if (uhd) "HDR10" else null,
            bitrate = if (uhd) 48_000_000 else 11_000_000,
            audio_streams = listOf(
                AudioStream(1, "eac3", 6, "eng", "Surround 5.1", default = true),
                AudioStream(2, "aac", 2, "eng", "Commentary"), AudioStream(3, "ac3", 6, "fra"),
            ),
            subtitle_streams = listOf(
                SubtitleStream(4, "subrip", "eng", default = false), SubtitleStream(5, "subrip", "eng", "SDH", hearing_impaired = true),
                SubtitleStream(6, "subrip", "spa"),
            ),
            playback_defaults = PlaybackDefaults(PlaybackTrackDefault(1, "eng", "selected"), PlaybackTrackDefault(null, "eng", "available")),
        )
    }

    private fun detail(item: Item): String {
        val season = item.takeIf { it.kind == "season" } ?: seasonsById[item.parent_id]
        val show = if (item.kind == "episode") everything[season?.parent_id] else everything[item.parent_id]
        return json.encodeToString(ItemDetail(
            item = item,
            files = if (item.isPlayableVideo) listOf(file(item)) else emptyList(),
            children = when (item.kind) { "show" -> seasons(item); "season" -> episodes(item); else -> emptyList() },
            ancestors = listOfNotNull(show, season.takeIf { item.kind == "episode" }),
        ))
    }

    private fun page(all: List<Item>, uri: Uri): String {
        val offset = uri.getQueryParameter("offset")?.toIntOrNull() ?: 0
        val limit = uri.getQueryParameter("limit")?.toIntOrNull() ?: 200
        val sorted = when (uri.getQueryParameter("sort")) {
            "added" -> all.sortedByDescending { it.added_at }
            "year" -> all.sortedByDescending { it.year }
            else -> all.sortedBy { it.title }
        }
        return json.encodeToString(Page(sorted.drop(offset).take(limit), all.size, offset, limit))
    }

    /* Live TV: half-hour programmes on the half hour, so every channel has a now and a next. */

    private val channels = CHANNELS.mapIndexed { index, name ->
        LiveTvChannel(
            id = "walk-${index + 1}", guide_number = "${index + 2}.1", guide_name = name, favorite = index < 2,
            hd = index != 3, video_codec = "mpeg2video", audio_codec = "ac3",
        )
    }

    private fun guide(uri: Uri): String {
        val from = (uri.getQueryParameter("from")?.toLongOrNull() ?: (now - 3_600)).let { it - it % 1_800 }
        val hours = uri.getQueryParameter("hours")?.toLongOrNull() ?: 6
        val end = from + hours * 3_600
        return json.encodeToString(LiveTvGuide(
            source = "hdhomerun", freshness = "fresh", age_seconds = 60, fetched_at = now - 60, window = LiveTvGuideWindow(from, end),
            matched_channels = channels.size, lineup_channels = channels.size, next_refresh_at = now + 3_600,
            channels = channels.mapIndexed { row, channel ->
                LiveTvGuideChannel(channel.id, channel.guide_number, programmes = (from until end step 1_800).map { start ->
                    val which = ((start / 1_800 + row * 3) % PROGRAMMES.size).toInt()
                    LiveTvProgramme(start, start + 1_800, PROGRAMMES[which], episode_title = "Part ${which + 1}",
                        synopsis = "An invented programme for the walk: ${PROGRAMMES[which]}.", series_id = "walk-series-$which")
                })
            },
        ))
    }

    private val recording = DvrRecording(
        id = "walk-recording", channel_id = "walk-1", guide_number = "2.1", channel_name = CHANNELS[0],
        airing_start = now - 90_000, airing_end = now - 88_200, capture_start = now - 90_060, capture_end = now - 88_140,
        title = PROGRAMMES[1], episode_title = "Part 2", synopsis = "A finished recording, invented for the walk.",
        state = "done", bytes = 1_900_000_000, item_id = movies[1].id, file_id = FILE_BASE + movies[1].id, finished_at_ms = nowMs - 88_140_000,
    )

    private fun libraryChannel(): LibraryChannel {
        fun programme(item: Item, from: Long, ordinal: Int) = LibraryChannelProgramme(
            source = "library", channel_id = LIBRARY_CHANNEL, generation_id = "walk-generation", cycle = 0, ordinal = ordinal,
            starts_at_ms = from, ends_at_ms = from + item.runtime_ms!!, item_id = item.id, file_id = FILE_BASE + item.id, title = item.title,
        )
        val first = programme(movies[2], nowMs - 1_200_000, 0)
        return LibraryChannel(
            id = LIBRARY_CHANNEL, owner_user_id = USER_ID, name = "Harbour nights", description = "Films from the walk's own library.",
            enabled = true, revision = 1, recipe = LibraryChannelRecipe(library_ids = listOf(MOVIE_LIBRARY)),
            active_generation_id = "walk-generation", active_epoch_ms = nowMs - 1_200_000, now = first,
            next = programme(movies[4], first.ends_at_ms, 1),
        )
    }

    private class Answer(val body: ByteArray, val status: String = "200 OK", val type: String = "application/json", val headers: String = "")
    private fun ok(body: String) = Answer(body.toByteArray())
    private fun refused(status: String, code: String, message: String) = Answer("""{"code":"$code","message":"$message"}""".toByteArray(), status)

    private fun answer(method: String, uri: Uri, headers: Map<String, String>): Answer {
        val path = uri.path.orEmpty().removePrefix("/api/v1")
        val parts = path.trim('/').split('/')
        fun id() = parts.getOrNull(1)?.toLongOrNull()
        if (path.startsWith("/images/")) return picture(id() ?: 0, parts.getOrNull(2) == "backdrop")
        if (path == "/media.mp4") return media(headers["range"])
        if (parts[0] == "files" && parts.getOrNull(2) == "decision") {
            return if (!playable) refused("409 Conflict", "playback_unavailable", "This walk does not play anything.")
            else ok(json.encodeToString(Decision(id()!!, "direct_play", "$origin/media.mp4")))
        }
        if (playable && parts[0] == "live-tv" && "sessions" in parts) return live(method, parts) ?: missing(method, path)
        if (method != "GET") return when {
            path.endsWith("/sessions") && parts[0] in setOf("live-tv", "library-channels") ->
                refused("409 Conflict", "tuner_unavailable", "This walk does not play anything.")
            parts[0] in setOf("items", "auth", "playback") -> ok("""{"ok":true,"updated":0}""")
            else -> missing(method, path)
        }
        return when {
            path == "/server" -> ok(json.encodeToString(Server(name = "Walk fixture", version = "0.0.0-walk", instance_id = INSTANCE_ID)))
            path == "/server/node" -> ok(json.encodeToString(ServerNode("walk-fixture", "Walk fixture")))
            path == "/me" -> ok(json.encodeToString(User(USER_ID, USERNAME)))
            path == "/ai-subtitles/preferences" -> ok(json.encodeToString(AISubtitlePreferences("eng", "auto")))
            path == "/features" -> ok(json.encodeToString(Features(live_tv = true, recordings = true, shared_libraries = false, library_channels = true)))
            path == "/libraries" -> ok(json.encodeToString(listOf(Library(MOVIE_LIBRARY, "Walk films", "movie"), Library(SHOW_LIBRARY, "Walk series", "show"))))
            path == "/libraries/$MOVIE_LIBRARY/items" -> ok(page(movies, uri))
            path == "/libraries/$SHOW_LIBRARY/items" -> ok(page(shows, uri))
            path == "/hubs" -> ok(json.encodeToString(Hubs(
                continue_watching = listOf(movies[3], partEpisode, movies[6]), next_up = nextEpisodes,
                recently_added = (movies + shows).sortedByDescending { it.added_at },
            )))
            path.startsWith("/lists/") -> ok(json.encodeToString(ItemList(if (path.endsWith("watchlist")) listOf(movies[5], shows[2]) else listOf(movies[9]))))
            path == "/search" -> uri.getQueryParameter("q").orEmpty().let { q ->
                ok(json.encodeToString(SearchResponse(everything.values.filter { it.kind != "season" && it.title.contains(q, ignoreCase = true) }.take(40))))
            }
            path == "/tags" || path.endsWith("/tags") -> ok("""{"tags":[]}""")
            parts[0] == "items" && parts.size == 2 -> everything[id()]?.let { ok(detail(it)) } ?: missing(method, path)
            parts[0] == "items" && parts.getOrNull(2) == "annotations" -> ok(json.encodeToString(ItemAnnotations(
                ratings = listOf(Rating("imdb", 7.4, 10, 18_200), Rating("rotten_tomatoes", 88.0, 100)), watchlist = id() == movies[5].id,
            )))
            path == "/live-tv/channels" -> ok(json.encodeToString(LiveTvLineup(channels)))
            path == "/live-tv/guide" -> ok(guide(uri))
            path == "/dvr/status" -> ok(json.encodeToString(DvrStatus(enabled = true, free_bytes = 800_000_000_000, slots = DvrSlots(max = 2))))
            path == "/dvr/overview" -> ok(json.encodeToString(DvrOverview(server_now_ms = System.currentTimeMillis(), availability = "complete")))
            path == "/dvr/schedule" -> ok(json.encodeToString(DvrSchedule()))
            path == "/dvr/recordings" -> ok(json.encodeToString(DvrRecordingsPage(listOf(recording))))
            path == "/dvr/recordings/${recording.id}" -> ok(json.encodeToString(recording))
            path.startsWith("/dvr/recordings/") && path.endsWith("/events") -> ok(json.encodeToString(DvrEventsPage(history_complete = true)))
            path == "/dvr/attention" -> ok(json.encodeToString(DvrAttentionPage()))
            path == "/dvr/reminders" || path == "/dvr/rules" -> ok("[]")
            path == "/library-channels" -> ok(json.encodeToString(listOf(libraryChannel())))
            path == "/library-channels/guide" -> ok(json.encodeToString(libraryChannel().let { listOfNotNull(it.now, it.next) }))
            path == "/library-channels/$LIBRARY_CHANNEL" -> ok(json.encodeToString(libraryChannel()))
            else -> missing(method, path)
        }
    }

    /** One started channel: a playlist that moves on with the clock, always over the same two seconds. */
    private fun live(method: String, parts: List<String>): Answer? {
        if (parts.getOrNull(1) == "channels") {
            val channel = channels.firstOrNull { it.id == parts.getOrNull(2) } ?: return null
            val session = "walk-live-${channel.id}"
            return ok(json.encodeToString(LiveTvStarted(session, channel, live = true, playlist_url = "/api/v1/live-tv/sessions/$session/master.m3u8")))
        }
        val playlist = "application/vnd.apple.mpegurl"
        return when (parts.getOrNull(3)) {
            null -> if (method == "DELETE") ok("{}") else null
            "keepalive" -> ok("{}")
            "status" -> ok(json.encodeToString(LiveTvStatus("active")))
            "master.m3u8" -> Answer("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=200000,CODECS=\"avc1.64000d\",RESOLUTION=320x180\nindex.m3u8\n".toByteArray(), type = playlist)
            "index.m3u8" -> {
                // 26 pictures, twelve a second.
                val first = (System.currentTimeMillis() - nowMs) * 12 / 26_000
                Answer(buildString {
                    append("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:3\n#EXT-X-MEDIA-SEQUENCE:$first\n#EXT-X-DISCONTINUITY-SEQUENCE:$first\n")
                    for (part in first until first + 6) append("#EXT-X-DISCONTINUITY\n#EXTINF:2.16667,\n$part.ts\n")
                }.toByteArray(), type = playlist)
            }
            else -> if (parts[3].endsWith(".ts")) Answer(broadcast, type = "video/mp2t") else null
        }
    }

    /** An endpoint this server does not have, which every client treats as an older server. */
    private fun missing(method: String, path: String): Answer {
        unanswered += "$method ${path.replace(Regex("/\\d+"), "/{id}")}"
        return refused("404 Not Found", "not_found", "Not part of the walk fixture.")
    }

    private fun media(range: String?): Answer {
        if (!playable) return refused("404 Not Found", "not_found", "This walk does not play anything.")
        val bounds = range?.removePrefix("bytes=")?.split('-') ?: return Answer(clip, type = "video/mp4", headers = "Accept-Ranges: bytes\r\n")
        val first = (bounds[0].toIntOrNull() ?: 0).coerceIn(0, clip.lastIndex)
        val last = (bounds.getOrNull(1)?.toIntOrNull() ?: clip.lastIndex).coerceIn(first, clip.lastIndex)
        return Answer(clip.copyOfRange(first, last + 1), "206 Partial Content", "video/mp4",
            "Accept-Ranges: bytes\r\nContent-Range: bytes $first-$last/${clip.size}\r\n")
    }

    /** A dusk gradient, a low sun and a skyline, with the title on posters: distinct per title and never blank. */
    private fun picture(id: Long, backdrop: Boolean) = Answer(type = "image/jpeg", body = pictures.getOrPut("$id/$backdrop") {
        val width = if (backdrop) 1280 else 400
        val height = if (backdrop) 720 else 600
        val hue = (id * 47 % 360).toFloat()
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        paint.shader = LinearGradient(0f, 0f, width * .4f, height.toFloat(), Color.HSVToColor(floatArrayOf(hue, .55f, .75f)),
            Color.HSVToColor(floatArrayOf((hue + 40) % 360, .6f, .2f)), Shader.TileMode.CLAMP)
        canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), paint)
        paint.shader = null
        paint.color = Color.argb(150, 245, 220, 170)
        canvas.drawCircle(width * .7f, height * .32f, height * .13f, paint)
        paint.color = Color.argb(200, 14, 18, 28)
        val blocks = if (backdrop) 16 else 7
        for (block in 0 until blocks) {
            val left = block * width / blocks.toFloat()
            canvas.drawRect(left, height * (.58f + (block * 7 + id) % 5 * .05f), left + width / blocks * .86f, height.toFloat(), paint)
        }
        if (!backdrop) {
            paint.color = Color.WHITE
            paint.textSize = 38f
            everything[id]?.title.orEmpty().split(' ').chunked(2).forEachIndexed { line, words -> canvas.drawText(words.joinToString(" "), 24f, 130f + line * 46f, paint) }
        }
        ByteArrayOutputStream().also { bitmap.compress(Bitmap.CompressFormat.JPEG, 88, it); bitmap.recycle() }.toByteArray()
    })

    private fun serve(connection: Socket) {
        connection.soTimeout = 15_000
        val input = BufferedInputStream(connection.getInputStream())
        fun line(): String? {
            val bytes = ByteArrayOutputStream()
            while (true) {
                val next = input.read()
                if (next < 0) return if (bytes.size() == 0) null else bytes.toString()
                if (next == '\n'.code) return bytes.toString().trimEnd('\r')
                bytes.write(next)
            }
        }
        val request = line()?.split(' ') ?: return
        val headers = generateSequence { line()?.takeIf { it.isNotEmpty() } }
            .associate { it.substringBefore(':').lowercase() to it.substringAfter(':').trim() }
        var body = headers["content-length"]?.toLongOrNull() ?: 0
        while (body > 0 && input.read() >= 0) body--
        val answer = answer(request[0], Uri.parse(request[1]), headers)
        connection.getOutputStream().apply {
            // Never cached: the walk must not leave its pictures in the app's image cache.
            write(("HTTP/1.1 ${answer.status}\r\nContent-Type: ${answer.type}\r\n${answer.headers}Cache-Control: no-store\r\n" +
                "Content-Length: ${answer.body.size}\r\nConnection: close\r\n\r\n").toByteArray())
            if (request[0] != "HEAD") write(answer.body)
            flush()
        }
    }

    private val worker = thread(name = "encore-walk-fixture", isDaemon = true) {
        while (!socket.isClosed) {
            try {
                val client = socket.accept()
                thread(isDaemon = true) {
                    // A screen that is left cancels what it was reading.
                    try { client.use(::serve) } catch (_: java.io.IOException) { }
                }
            } catch (failed: SocketException) {
                if (!socket.isClosed) throw failed
            }
        }
    }

    override fun close() { socket.close(); worker.join(1_000) }

    companion object {
        const val INSTANCE_ID = "e2c0e5a1-0000-4000-8000-00000000a1c5"
        const val USER_ID = 9_001L
        const val USERNAME = "walk-viewer"
        const val TOKEN = "encore-walk-fixture-token"
        const val PLAYER_TITLE = "Quiet Signal"
        const val SEARCH = "north"
        /** What the first Next up card says. */
        const val NEXT_UP = "Deep Field · S1 · E1 · Low Water"
        /** The first episode of East Pier, the second Next up card. */
        const val LONG_TITLE = "The Long Way Round the Harbour Wall in the Last Week of Winter"
        private const val LONG_EPISODE = 2_040_101L
        /** The first episode of Gravity Hill, the third: without a card this short a row that grows would grow alike. */
        private const val SHORT_TITLE = "Fog"
        private const val SHORT_EPISODE = 2_060_101L
        /** The shows on the three Next up cards. */
        val NEXT_SHOWS = listOf("Deep Field", "East Pier", "Gravity Hill")
        private const val MOVIE_LIBRARY = 7L
        private const val SHOW_LIBRARY = 8L
        private const val FILE_BASE = 500_000_000L
        private const val LIBRARY_CHANNEL = "walk-library-channel"

        private val MOVIES = listOf(
            "Adrift by Lantern", "After the Rain", "City of Lanterns", "Glass Horizon", "Harbour Lights", "Iron Orchard", "Last Observatory",
            "North of Winter", "Northern Passage", "Paper Moons", PLAYER_TITLE, "River Without Maps", "Salt and Thunder", "The Long Meridian", "Yellow Station",
        )
        private val SHOWS = listOf(
            "Beacon Street", "Cold Harbour", "Deep Field", "East Pier", "Foxglove", "Gravity Hill", "Hollow Coast", "Night Signal",
            "Northern Line", "Quarry Road", "Tidewater", "Winterhold",
        )
        val EPISODES = listOf("Low Water", "The Second Bell", "Storm Glass", "Ferryman", "Signal Lost", "Undertow", "Open Channel", "Landfall")
        val CHANNELS = listOf("WALK One", "WALK News", "Harbour Arts", "Retro Reel", "Coast Sport", "WALK Kids")
        private val PROGRAMMES = listOf("Morning Ledger", "The Tide Report", "Garden Hour", "Lighthouse Kitchen", "Evening Ledger", "Small Boats", "Quiz Pier")
    }
}

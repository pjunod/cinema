package tv.plurx.app.livetv

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import kotlinx.serialization.encodeToString
import tv.plurx.app.data.Net

/** A recording service on this machine: a plan with a conflict in it, a library and two rules. */
internal class DvrSeed : AutoCloseable {
    private val now = LiveTvSeed.now
    private fun recording(id: String, title: String, state: String, start: Long, item: Long? = null, reason: String? = null) = DvrRecording(
        id = id, channel_id = "c1", guide_number = "3.1", channel_name = "Harbor 7", airing_start = start, airing_end = start + 3600,
        capture_start = start, capture_end = start + 3600, title = title, state = state, state_reason = reason,
        bytes = if (item == null) 0 else 4_200_000_000, item_id = item, file_id = item,
    )

    val saved = listOf(recording("live", "The Long Tide", "recording", now - 1800)) +
        listOf("Harbor Lights", "Northfield", "Paper Lanterns", "Night Ferry", "Salt Road", "Glasshouse", "Low Winter Sun", "Ninth Bell", "Kestrel")
            .mapIndexed { i, title -> recording("s$i", title, if (i == 2) "partial" else "done", now - 86_400L * (i + 1), 100L + i) }
    val planned = listOf("Evening Report", "Coastal Cup", "Garden Hour").mapIndexed { i, title ->
        recording("p$i", title, if (i == 1) "conflict" else "scheduled", now + 5400L * (i + 1), reason = "No tuner is free at that time.".takeIf { i == 1 })
    }
    private val rules = listOf(DvrRule("u1", name = "Harbor Lights", match_mode = "series_id"), DvrRule("u2", 1, "Evening Report", new_only = false))

    private val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 4).apply {
        createContext("/api/v1/dvr/") { exchange ->
            val path = exchange.requestURI.path.removePrefix("/api/v1/dvr/")
            val body = if (exchange.requestMethod != "GET") null else when {
                path == "status" -> Net.json.encodeToString(DvrStatus(enabled = true, slots = DvrSlots(max = 4, reserve = 1, recording = 1), free_bytes = 812_000_000_000, next_start = now + 5400))
                path == "schedule" -> Net.json.encodeToString(DvrSchedule(conflicts = 1, rows = planned))
                path == "recordings" -> Net.json.encodeToString(DvrRecordingsPage(saved))
                path == "rules" -> Net.json.encodeToString(rules)
                path == "attention" -> Net.json.encodeToString(DvrAttentionPage())
                path == "reminders" -> "[]"
                path.endsWith("/events") -> Net.json.encodeToString(DvrEventsPage((1L..12L).map { DvrEvent("live", it, "e$it", "capture_started", now * 1000) }, history_complete = true))
                path.startsWith("recordings/") -> (saved + planned).firstOrNull { it.id == path.substringAfter('/') }?.let { Net.json.encodeToString(it) }
                else -> null
            }?.toByteArray()
            exchange.sendResponseHeaders(if (body == null) 404 else 200, body?.size?.toLong() ?: -1)
            exchange.responseBody.use { out -> body?.let(out::write) }
        }
        start()
    }
    val origin = "http://127.0.0.1:${server.address.port}"

    override fun close() = server.stop(0)
}

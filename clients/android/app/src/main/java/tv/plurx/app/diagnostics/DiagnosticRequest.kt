package tv.plurx.app.diagnostics

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import okhttp3.Call
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody
import okio.Buffer
import okio.ForwardingSource
import okio.buffer
import tv.plurx.app.data.Net
import tv.plurx.app.data.Session
import java.io.IOException
import java.io.InterruptedIOException

/** One API request's line in the incident report: which part of the product it
 * served, how it was answered and, when it was refused, the server's typed
 * code. The status alone cannot tell a 409 `vod_reopen_required` from a 409
 * `hevc_configuration_unverified`. The Kotlin side of `diagnosticRouteFor` and
 * `observeDiagnosticResponse` in `crates/plurxd/src/web/core/api.js`.
 *
 * [generation] is the sign-in the request was made under, or null when it was
 * not this session's. An answer that settles after it ended belongs to no
 * report. */
internal class DiagnosticRequest(request: Request, private val generation: Long?, private val millis: () -> Long = { System.nanoTime() / 1_000_000 }) {
    private val route = routeFor(request.url.encodedPath)
    private val method = request.method
    private val started = millis()

    /** The response to carry on with, in place of [response]. A refusal is
     * recorded once its body has been read or closed: reading it here would
     * hold the caller back, and turn its own read timeout into another error.
     *
     * [readRefusal] false: the caller's contract is never to read this body,
     * so it names no typed code. */
    fun answered(response: Response, readRefusal: Boolean = true): Response {
        val body = response.body
        if (response.code < 400) { record(response.code, emptyMap()); return response }
        val cause = response.header(START_CAUSE_HEADER)
        if (!readRefusal || body == null) { refused(response.code, null, cause); return response }
        return response.newBuilder().body(ObservedBody(body) { refused(response.code, it, cause) }).build()
    }
    /** The recorder keeps only a [cause] from the closed list. */
    private fun refused(status: Int, body: ByteArray?, cause: String?) = record(status,
        mapOf("code" to JsonPrimitive(code(body))) + (cause?.let { mapOf("start_cause" to JsonPrimitive(it)) } ?: emptyMap()))

    /** A request that never came back, or was given up on. OkHttp cancels a
     * call that ran out of time as well; that one was not given up on. */
    fun unanswered(call: Call, error: IOException) =
        record(0, mapOf("failure" to JsonPrimitive(if (call.isCanceled() && error !is InterruptedIOException) "cancelled" else "network")))

    private fun record(status: Int, extra: Map<String, JsonPrimitive>) {
        if (generation == null || Session.playbackAuthorization().generation != generation) return
        sink("network", "request", mapOf("route" to JsonPrimitive(route), "method" to JsonPrimitive(method), "status" to JsonPrimitive(status),
            "duration_ms" to JsonPrimitive((millis() - started).coerceIn(0, 604800000))) + extra, generation)
    }

    /** [body], handing [settled] a bounded copy of what was read of it. */
    private class ObservedBody(private val body: ResponseBody, private val settled: (ByteArray?) -> Unit) : ResponseBody() {
        private val copy = Buffer()
        private var done = false
        private val source = object : ForwardingSource(body.source()) {
            override fun read(sink: Buffer, byteCount: Long): Long {
                val count = try { super.read(sink, byteCount) } catch (error: IOException) { settle(); throw error }
                if (count < 0) settle()
                else if (!done) sink.copyTo(copy, sink.size - count, minOf(count, MAX_REFUSAL_BYTES + 1L - copy.size))
                return count
            }
            override fun close() {
                if (!done) { runCatching { takeRest() }; settle() }
                super.close()
            }
            /** Closed unread: take what arrives within the time OkHttp itself
             * spends discarding a body to keep its connection. */
            private fun takeRest() {
                if (body.contentLength() > MAX_REFUSAL_BYTES) return
                val timeout = delegate.timeout()
                val before = if (timeout.hasDeadline()) timeout.deadlineNanoTime() else null
                val limit = System.nanoTime() + DISCARD_NANOS
                timeout.deadlineNanoTime(if (before == null) limit else minOf(before, limit))
                try { while (copy.size <= MAX_REFUSAL_BYTES && delegate.read(copy, MAX_REFUSAL_BYTES + 1L - copy.size) >= 0) Unit }
                finally { if (before == null) timeout.clearDeadline() else timeout.deadlineNanoTime(before) }
            }
        }.buffer()
        private fun settle() { if (!done) { done = true; settled(copy.readByteArray()) } }
        override fun contentType() = body.contentType()
        override fun contentLength() = body.contentLength()
        override fun source() = source
    }

    companion object {
        private const val DISCARD_NANOS = 100_000_000L
        /** A refusal body longer than this names no typed code. */
        const val MAX_REFUSAL_BYTES = 16_384
        /** Names why a start was refused; the code alone covers many causes. */
        const val START_CAUSE_HEADER = "x-plurx-start-cause"
        private val channelStart = Regex("^/library-channels/[^/]+/(resolve|sessions)(/|$)")
        private val fileStart = Regex("/files/[^/]+/(decision|direct|stream\\.mp4|hls)(/|$)")

        /** Where a finished request is recorded; JVM tests supply a recorder. */
        @Volatile internal var sink: (String, String, Map<String, JsonPrimitive>, Long?) -> Unit = DiagnosticRuntime::record

        /** A movie start is `/files/{id}/decision` then `/files/{id}/hls/sessions`
         * (local or shared file base alike), then `/hls/...` for the session;
         * none of those may read as `browse`, or a failed start looks like a
         * failed catalogue read. Live TV is its own class: a tuner start is not
         * a file start. */
        fun routeFor(path: String): String {
            val p = if (path.startsWith("/api/v1/")) path.removePrefix("/api/v1") else path
            return when {
                p.startsWith("/auth") || p == "/me" -> "auth"
                p.startsWith("/diagnostics") -> "diagnostics"
                p.startsWith("/live-tv/") || p == "/live-tv" -> "live_tv"
                listOf("/sessions", "/stream", "/hls/", "/playback-handoffs").any(p::startsWith)
                    || channelStart.containsMatchIn(p) || fileStart.containsMatchIn(p) -> "playback"
                p.startsWith("/settings") -> "settings"
                else -> "browse"
            }
        }

        /** The closed value for a refusal's code: never the server's text. */
        fun code(value: String?): String = when {
            value.isNullOrEmpty() -> "untyped"
            value in DiagnosticCodes.codes -> value
            else -> "unlisted"
        }
        fun code(body: ByteArray?): String {
            if (body == null || body.size > MAX_REFUSAL_BYTES) return "untyped"
            val value = runCatching { (Net.json.parseToJsonElement(body.toString(Charsets.UTF_8)) as? JsonObject)?.get("code") as? JsonPrimitive }.getOrNull()
            return code(value?.takeIf { it.isString }?.content)
        }
    }
}

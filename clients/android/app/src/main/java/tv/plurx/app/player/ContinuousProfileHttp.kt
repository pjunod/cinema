package tv.plurx.app.player

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.charset.CodingErrorAction
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import okhttp3.Call
import okhttp3.Callback
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import tv.plurx.app.data.Net
import tv.plurx.app.data.Session
import tv.plurx.app.data.parseRefusal
import tv.plurx.app.diagnostics.DiagnosticRequest

/** Captured-profile JSON transport for bootstrap, family and schedule work.
 * Paths cannot redirect or resolve outside the captured origin. */
internal class ContinuousProfileHttp(val origin: String, token: String) : AutoCloseable {
    private val closed = AtomicBoolean()
    private val calls = ConcurrentHashMap.newKeySet<Call>()
    private val originUrl = origin.toHttpUrl().also {
        require(it.username.isEmpty() && it.password.isEmpty() && it.query == null && it.fragment == null)
    }
    internal val http = Net.profileClient(token).newBuilder().callTimeout(EXCHANGE_TIMEOUT_MS, TimeUnit.MILLISECONDS).build()

    /** The sign-in these requests belong to, when it is the app's own. */
    private val generation = Session.playbackAuthorization().takeIf { it.token == token && Session.isSameServer(origin) }?.generation

    suspend fun request(path: String, body: JsonObject? = null, limit: Int = MAX_BYTES): JsonObject {
        require(limit in 1..MAX_BYTES && path.startsWith("/api/v1/"))
        val url = requireNotNull(originUrl.resolve(path))
        require(url.scheme == originUrl.scheme && url.host == originUrl.host && url.port == originUrl.port &&
            url.encodedPath == path && url.query == null && url.fragment == null && url.username.isEmpty() && url.password.isEmpty())
        check(!closed.get()) { "Continuous profile exchange closed" }
        val bytes = body?.toString()?.toByteArray(Charsets.UTF_8)
        require(bytes == null || bytes.size <= MAX_BYTES)
        val request = Request.Builder().url(url).apply {
            if (bytes != null) post(bytes.toRequestBody("application/json".toMediaType()))
        }.build()
        return suspendCancellableCoroutine { continuation ->
            val call = http.newCall(request)
            val observed = DiagnosticRequest(request, generation)
            calls.add(call)
            if (closed.get()) call.cancel()
            continuation.invokeOnCancellation { call.cancel() }
            call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) {
                    calls.remove(call)
                    observed.unanswered(call, e)
                    continuation.resumeWith(Result.failure(e))
                }
                override fun onResponse(call: Call, response: Response) {
                    val result = runCatching {
                        observed.answered(response).use {
                            if (!it.isSuccessful) {
                                val seconds = it.header("Retry-After")?.toLongOrNull()?.coerceIn(0, 1) ?: 1L
                                val words = runCatching { it.peekBody(MAX_REFUSAL_BYTES).string() }.getOrNull()
                                throw ContinuousQualityHttpFailure(it.code, seconds * 1000, parseRefusal(it.code, words))
                            }
                            val payload = it.body ?: throw IOException("Continuous quality response body missing")
                            if (payload.contentLength() > limit) throw IOException("Continuous quality response bound")
                            val bytesOut = ByteArrayOutputStream()
                            payload.byteStream().use { stream ->
                                val buffer = ByteArray(4096)
                                while (true) {
                                    val read = stream.read(buffer)
                                    if (read < 0) break
                                    if (bytesOut.size() + read > limit) throw IOException("Continuous quality response bound")
                                    bytesOut.write(buffer, 0, read)
                                }
                            }
                            val decoder = Charsets.UTF_8.newDecoder().onMalformedInput(CodingErrorAction.REPORT)
                                .onUnmappableCharacter(CodingErrorAction.REPORT)
                            Json.parseToJsonElement(decoder.decode(ByteBuffer.wrap(bytesOut.toByteArray())).toString()) as? JsonObject
                                ?: throw IOException("Continuous quality response shape")
                        }
                    }
                    calls.remove(call)
                    continuation.resumeWith(if (closed.get()) Result.failure(IOException("Continuous profile exchange closed")) else result)
                }
            })
        }
    }

    override fun close() {
        if (closed.compareAndSet(false, true)) {
            calls.forEach { it.cancel() }
            http.dispatcher.cancelAll()
            http.connectionPool.evictAll()
        }
    }

    companion object {
        private const val MAX_BYTES = 270_336
        /** Transport slack above the server's 12,000 ms quality-schedule answer. */
        const val EXCHANGE_TIMEOUT_MS = 14_000L
    }
}

private const val MAX_REFUSAL_BYTES = 16_384L

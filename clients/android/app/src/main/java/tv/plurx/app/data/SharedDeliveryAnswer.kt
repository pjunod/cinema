package tv.plurx.app.data

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

/** A Receiver answer on the existing playback, control, or status route. */
internal data class SharedDeliveryAnswer(
    val status: Int, val code: String?, val retryAfterMs: Long? = null, val persistence: String? = null,
) {
    val reconnecting get() = (status == 503 || status == 429) && code == "sharing_source_reconnecting"
    // A retired Receiver binding needs fresh authorization. It does not by
    // itself establish that the share was revoked. An acknowledged switch
    // may even have retired the predecessor on which we replay its commit.
    val retired get() = status == 410 && persistence == null && code == "session_ended"
    val terminal get() = status == 401 || status == 403 ||
        (status in 400..599 && persistence == "terminal" && code in terminalCodes)

    companion object {
        private val terminalCodes = setOf("revoked", "ended", "superseded", "title_removed", "session_ended", "sharing_revoked")

        fun decode(status: Int, bytes: ByteArray): SharedDeliveryAnswer {
            val fields = if (bytes.size in 1..16_384) runCatching {
                Json.parseToJsonElement(bytes.decodeToString()) as? JsonObject
            }.getOrNull() else null
            val code = (fields?.get("code") as? JsonPrimitive)?.takeIf { it.isString }?.content
            val after = (fields?.get("retry_after_ms") as? JsonPrimitive)?.takeUnless { it.isString }
                ?.longOrNull?.takeIf { it in 0..4_294_967_295L }
            val persistence = (fields?.get("persistence") as? JsonPrimitive)?.takeIf { it.isString }?.content
            return SharedDeliveryAnswer(status, code, after, persistence)
        }
    }
}

internal class SharedDeliveryFailure(val answer: SharedDeliveryAnswer) : IllegalStateException("Server returned ${answer.status}")

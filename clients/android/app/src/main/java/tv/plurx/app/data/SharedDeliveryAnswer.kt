package tv.plurx.app.data

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull
import java.io.IOException

/** A Receiver answer on the existing playback, control, or status route. */
internal data class SharedDeliveryAnswer(val status: Int, val code: String?, val retryAfterMs: Long? = null) {
    val reconnecting get() = (status == 503 || status == 429) && code == "sharing_source_reconnecting"
    val terminal get() = status == 401 || status == 403 || (status == 410 && code == "session_ended")

    companion object {
        fun decode(status: Int, bytes: ByteArray): SharedDeliveryAnswer {
            val fields = if (bytes.size in 1..16_384) runCatching {
                Json.parseToJsonElement(bytes.decodeToString()) as? JsonObject
            }.getOrNull() else null
            val code = (fields?.get("code") as? JsonPrimitive)?.takeIf { it.isString }?.content
            val after = (fields?.get("retry_after_ms") as? JsonPrimitive)?.takeUnless { it.isString }
                ?.longOrNull?.takeIf { it in 0..4_294_967_295L }
            return SharedDeliveryAnswer(status, code, after)
        }
    }
}

internal class SharedStatusFailure(val answer: SharedDeliveryAnswer) : IOException("Shared status HTTP ${answer.status}")

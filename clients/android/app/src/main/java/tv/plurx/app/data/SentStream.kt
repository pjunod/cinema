package tv.plurx.app.data

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.longOrNull

/**
 * `sent_stream` (docs/API.md §9.7): what the server reports sending for one
 * playback session. Every value is optional and carries its basis; an absent
 * value is not reported and is never filled from the source or the player.
 *
 * Decoded by hand, value by value, so a malformed or newer description drops
 * the value it cannot read instead of failing the status or decision it rides
 * on.
 */
internal data class SentStream(
    val session: SentSession,
    val rendition: String? = null,
    val packaging: SentValue<String>? = null,
    val container: SentValue<String>? = null,
    val video: SentVideo? = null,
    val audio: SentAudio? = null,
) {
    /** Sent when any value was sampled from the server's own output; Planned otherwise. */
    val sampled: Boolean
        get() = listOfNotNull(packaging, container).any { it.sampled } ||
            video?.values?.any { it.sampled } == true || audio?.values?.any { it.sampled } == true

    /** Direct play: the file is sent as stored and no track objects come with it. */
    val sendsFileUnchanged: Boolean
        get() = packaging?.value == "file" && video == null && audio == null

    /**
     * This description, or null when it belongs to another session or to an
     * audio rendition other than the one attached. A late answer from a
     * previous session is never drawn (design §2.7).
     */
    fun forSession(kind: String, id: String?, rendition: String? = null): SentStream? = takeIf {
        id != null && session.kind == kind && session.id == id &&
            (rendition == null || this.rendition == null || this.rendition == rendition)
    }

    companion object {
        fun fromJson(value: JsonElement?): SentStream? {
            val root = value as? JsonObject ?: return null
            val session = root["session"] as? JsonObject ?: return null
            val kind = session.text("kind") ?: return null
            val id = session.text("id") ?: return null
            return SentStream(
                session = SentSession(kind, id),
                rendition = root.text("rendition"),
                packaging = root.textValue("packaging"),
                container = root.textValue("container"),
                video = (root["video"] as? JsonObject)?.let { video ->
                    SentVideo(
                        action = video.textValue("action")?.takeIf { it.value == "copy" || it.value == "encode" },
                        codec = video.textValue("codec"),
                        profile = video.textValue("profile"),
                        width = video.numberValue("width")?.takeIf { it.value > 0 },
                        height = video.numberValue("height")?.takeIf { it.value > 0 },
                        dynamicRange = video.textValue("dynamic_range"),
                        dolbyVisionProfile = video.numberValue("dolby_vision_profile")?.takeIf { it.value > 0 },
                        hdr10plus = video.textValue("hdr10plus")?.takeIf { Hdr10PlusDelivery.normalized(it.value) != null },
                        bitrateBps = video.numberValue("bitrate_bps")?.takeIf { it.value > 0 },
                        frameRate = video.frameRate("frame_rate"),
                    )
                },
                audio = (root["audio"] as? JsonObject)?.let { audio ->
                    SentAudio(
                        action = audio.textValue("action")?.takeIf { it.value == "copy" || it.value == "encode" },
                        sourceIndex = audio.numberValue("source_index")?.takeIf { it.value >= 0 },
                        codec = audio.textValue("codec"),
                        channels = audio.numberValue("channels")?.takeIf { it.value > 0 },
                        bitrateBps = audio.numberValue("bitrate_bps")?.takeIf { it.value > 0 },
                        language = audio.textValue("language"),
                        objectAudio = audio.textValue("object_audio"),
                    )
                },
            )
        }

        private fun JsonObject.text(key: String): String? =
            (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull?.trim()?.takeIf { it.isNotEmpty() }

        private fun JsonObject.basis(): String? = text("basis")?.takeIf { it == "planned" || it == "sampled" }

        private fun JsonObject.textValue(key: String): SentValue<String>? {
            val leaf = this[key] as? JsonObject ?: return null
            val basis = leaf.basis() ?: return null
            return leaf.text("value")?.let { SentValue(it, basis) }
        }

        private fun JsonObject.numberValue(key: String): SentValue<Long>? {
            val leaf = this[key] as? JsonObject ?: return null
            val basis = leaf.basis() ?: return null
            return (leaf["value"] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull?.let { SentValue(it, basis) }
        }

        private fun JsonObject.frameRate(key: String): SentValue<SentFrameRate>? {
            val leaf = this[key] as? JsonObject ?: return null
            val basis = leaf.basis() ?: return null
            val value = leaf["value"] as? JsonObject ?: return null
            val numerator = (value["numerator"] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull ?: return null
            val denominator = (value["denominator"] as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull ?: return null
            if (numerator <= 0 || denominator <= 0) return null
            return SentValue(SentFrameRate(numerator, denominator), basis)
        }
    }
}

internal data class SentSession(val kind: String, val id: String)

internal data class SentValue<T>(val value: T, val basis: String) {
    val sampled: Boolean get() = basis == "sampled"
}

internal data class SentFrameRate(val numerator: Long, val denominator: Long) {
    val perSecond: Double get() = numerator.toDouble() / denominator
}

internal data class SentVideo(
    val action: SentValue<String>? = null,
    val codec: SentValue<String>? = null,
    val profile: SentValue<String>? = null,
    val width: SentValue<Long>? = null,
    val height: SentValue<Long>? = null,
    val dynamicRange: SentValue<String>? = null,
    /** The Dolby Vision profile the sent bytes carry, when Dolby Vision is kept or converted. */
    val dolbyVisionProfile: SentValue<Long>? = null,
    /**
     * Whether the sent bytes carry HDR10+ metadata, beside [dynamicRange] the
     * way [dolbyVisionProfile] sits beside `"dolby_vision"`: see
     * [Hdr10PlusDelivery]. A value this client does not know is dropped, so it
     * reads as not reported.
     */
    val hdr10plus: SentValue<String>? = null,
    val bitrateBps: SentValue<Long>? = null,
    val frameRate: SentValue<SentFrameRate>? = null,
) {
    val copies: Boolean get() = action?.value == "copy"
    val values: List<SentValue<*>> get() = listOfNotNull(action, codec, profile, width, height, dynamicRange, dolbyVisionProfile, hdr10plus, bitrateBps, frameRate)
}

internal data class SentAudio(
    val action: SentValue<String>? = null,
    val sourceIndex: SentValue<Long>? = null,
    val codec: SentValue<String>? = null,
    val channels: SentValue<Long>? = null,
    val bitrateBps: SentValue<Long>? = null,
    val language: SentValue<String>? = null,
    /** Object audio the sent track carries; null when none or when the server does not say. */
    val objectAudio: SentValue<String>? = null,
) {
    val copies: Boolean get() = action?.value == "copy"
    val values: List<SentValue<*>> get() = listOfNotNull(action, sourceIndex, codec, channels, bitrateBps, language, objectAudio)
}

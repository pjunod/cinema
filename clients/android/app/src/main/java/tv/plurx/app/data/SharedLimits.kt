package tv.plurx.app.data

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*

@Serializable
internal data class SharedLimits(
    val max_height: Int? = null,
    val max_bitrate_kbps: Long? = null,
    val allow_hdr: Boolean? = null,
    val allow_dolby_vision: Boolean? = null,
    val allow_dv_processing: Boolean? = null,
    val when_over_limit: String? = null,
    val max_streams: Int? = null,
) {
    /** A per-share null means inherit that individual field, even for boolean flags. */
    fun inherit(defaults: SharedLimits) = SharedLimits(
        max_height ?: defaults.max_height, max_bitrate_kbps ?: defaults.max_bitrate_kbps,
        allow_hdr ?: defaults.allow_hdr, allow_dolby_vision ?: defaults.allow_dolby_vision,
        allow_dv_processing ?: defaults.allow_dv_processing, when_over_limit ?: defaults.when_over_limit,
        max_streams ?: defaults.max_streams,
    )

    /** Merge independent server policies only for catalogue projection. Start remains authoritative. */
    fun restrict(other: SharedLimits): SharedLimits {
        fun allow(a: Boolean?, b: Boolean?) = if (a == false || b == false) false else a ?: b
        return copy(
            max_height = listOfNotNull(max_height, other.max_height).minOrNull(),
            max_bitrate_kbps = listOfNotNull(max_bitrate_kbps, other.max_bitrate_kbps).minOrNull(),
            allow_hdr = allow(allow_hdr, other.allow_hdr),
            allow_dolby_vision = allow(allow_dolby_vision, other.allow_dolby_vision),
            allow_dv_processing = allow(allow_dv_processing, other.allow_dv_processing),
        )
    }
}

@Serializable
internal data class SharedDefaults(val source_default: SharedLimits, val receiver_default: SharedLimits)

@Serializable
internal data class SharedLinkRate(val down_kbps: Long? = null, val age_ms: Long? = null, val samples: Long = 0)

@Serializable
internal data class ShareLimitsReply(
    val limits: SharedLimits? = null,
    val effective: SharedLimits,
    val generation: ULong,
    val source_limits: JsonElement? = null,
    val link: SharedLinkRate? = null,
) {
    val source: SharedLimits? get() = (source_limits as? JsonObject)?.let {
        runCatching { sharingJson.decodeFromJsonElement<SharedLimits>(it) }.getOrNull()
    }
    val combined get() = source?.restrict(effective) ?: effective

    fun update(value: SharedLimits?) = buildJsonObject {
        put("generation", Json.parseToJsonElement(generation.toString()))
        put("limits", Json.encodeToJsonElement(value))
    }
}

@Serializable
internal data class SharedFit(
    val measured: Boolean,
    val link_kbps: Long? = null,
    val delivered_kbps: Long,
    val original_kbps: Long? = null,
    val link_bound: Boolean = false,
    val original_fits: Boolean? = null,
)

@Serializable
internal data class SharedLimitDecision(
    val effective: SharedLimits,
    val bound_by: Map<String, String?>,
    val reduced: List<String>,
) {
    fun party(field: String): String? = bound_by[when (field) {
        "resolution" -> "max_height"
        "bitrate" -> "max_bitrate_kbps"
        "dv_processing" -> "allow_dv_processing"
        else -> "allow_$field"
    }]
}

internal val sharingJson = Json { ignoreUnknownKeys = true }

internal fun SharedDecision.limitDecision() = wire["limits"]?.let {
    runCatching { sharingJson.decodeFromJsonElement<SharedLimitDecision>(it) }.getOrNull()
}

internal fun SharedDecision.linkFit() = wire["fit"]?.let {
    runCatching { sharingJson.decodeFromJsonElement<SharedFit>(it) }.getOrNull()
}

internal fun shareLimitsPath(id: String, source: Boolean): String {
    require(PlaybackFileContext.canonicalUuid(id))
    return "sharing/" + (if (source) "exports" else "imports") + "/$id/limits"
}

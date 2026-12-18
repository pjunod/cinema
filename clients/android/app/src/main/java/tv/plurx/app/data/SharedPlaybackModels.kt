package tv.plurx.app.data

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
import tv.plurx.app.player.PGSOverlayCue
import tv.plurx.app.player.PGSOverlayPolicy

@Serializable
internal data class SharedPlaybackFileReference(
    val item: SharedPlaybackReference, val file_id: String, val revision: String, val lifecycle_generation: Long? = null,
) {
    fun validate(context: PlaybackFileContext) {
        item.validate()
        require(lifecycle_generation != null && lifecycle_generation > 0 && lifecycle_generation == context.lifecycleGeneration)
        context.validateSharedReference(item, file_id, revision)
    }
}

@Serializable
internal data class SharedDecisionPresentation(
    val delivery: Delivery? = null,
    val source: SourceSummary? = null,
    val reasons: List<String> = emptyList(),
    val transcode_audio: Boolean = false,
    /** The source DV metadata survives this decision, including direct play. */
    val preserve_dolby_vision: Boolean = false,
    val audio: List<AudioTrack> = emptyList(),
    val subtitles: List<SubTrack> = emptyList(),
    /** Present only for a selection-aware request; see [DecisionSelection]. */
    val selection: DecisionSelection? = null,
    val markers: List<Marker> = emptyList(),
    val ladder: List<Rung> = emptyList(),
    val quality_candidates: List<QualityCandidate> = emptyList(),
    val quality_candidate_id: String? = null,
    val display_aware_auto_protocol: String? = null,
    val audio_offset_ms: Long = 0,
    val declared_offset_ms: Long? = null,
    /**
     * The dynamic range of the bytes this delivery plan would put on the wire —
     * `"dolby_vision" | "hdr10" | "hlg" | "sdr"`, the source's own vocabulary
     * plus `"sdr"`, so a client compares source against delivered with string
     * equality. Absent on a server that predates it; the badge then falls back
     * to describing the source alone.
     */
    val delivered_dynamic_range: String? = null,
    /**
     * The Dolby Vision profile actually on the wire, when the delivery carries
     * Dolby Vision at all.
     *
     * [delivered_dynamic_range] answers `"dolby_vision"` for both a Profile 7
     * title preserved for a device that enumerates 7 and the same title
     * converted to 8.1 for one that does not, because the grade really is the
     * same in both. What differs is that in the second case the profile on
     * screen is not the profile on disk, and a badge reading the file's
     * profile for both is describing the disk rather than the picture.
     *
     * **Absent means "no answer", not "not Dolby Vision."** Three things
     * produce it: a delivery carrying no Dolby Vision at all (a transcode, a
     * strip), a source that never had any, and a library row scanned before
     * the profile columns existed. [delivered_dynamic_range] beside it is the
     * field that answers "is this Dolby Vision".
     */
    val delivered_dolby_vision_profile: Int? = null,
    /**
     * Whether the HDR10+ per-picture metadata survives this delivery, beside
     * [delivered_dynamic_range] the way [delivered_dolby_vision_profile] sits
     * beside `"dolby_vision"`: `"hdr10"` is the grade, this says whether it is
     * HDR10 or HDR10+. `"copied"` · `"carried"` · `"generated"` · `"not_carried"`;
     * see [tv.plurx.app.data.Decision.delivered_hdr10plus].
     */
    val delivered_hdr10plus: String? = null,
)

/** Retains every server wire field; never decoded through the numeric Local Decision. */
internal class SharedDecision private constructor(
    val fileId: String, val reference: SharedPlaybackFileReference,
    val method: String, val playUrl: String, val wire: JsonObject, val presentation: SharedDecisionPresentation,
) {
    fun validated(context: PlaybackFileContext): SharedDecision {
        reference.validate(context)
        context.validateDescriptiveUrl(playUrl)
        val delivery = wire.getValue("delivery").jsonObject
        require(delivery.strictString("mode") == if (method == "direct_play") "direct" else method)
        listOf("url", "sessions_url").forEach { key ->
            delivery[key]?.takeUnless { it == JsonNull }?.let {
                val url = delivery.strictString(key)
                context.validateDescriptiveUrl(url)
                if (key == "sessions_url") require(url == "${context.fileBase}/hls/sessions")
            }
        }
        return this
    }
    companion object {
        fun decode(text: String): SharedDecision {
            require(text.toByteArray().size <= 4_194_304)
            val wire = Json.parseToJsonElement(text).jsonObject
            val file = wire.strictString("file_id")
            require(PlaybackFileContext.canonicalId(file))
            val reference = decodeSharedReference(wire.getValue("reference"))
            require(reference.file_id == file)
            val method = wire.strictString("method")
            require(method in setOf("direct_play", "remux", "transcode"))
            wire.getValue("delivery").jsonObject
            return SharedDecision(file, reference, method, wire.strictString("play_url"), wire, Json { ignoreUnknownKeys = true }.decodeFromJsonElement(wire))
        }
    }
}

private fun decodeSharedReference(value: JsonElement): SharedPlaybackFileReference {
    val binding = value.jsonObject
    binding.strictString("file_id"); binding.strictString("revision")
    val item = binding.getValue("item").jsonObject
    listOf("import_id", "server_id", "catalogue_epoch", "library_id", "item_id").forEach(item::strictString)
    return Json.decodeFromJsonElement(value)
}

private fun JsonObject.strictString(key: String): String = getValue(key).jsonPrimitive.let {
    require(it.isString); it.content
}

internal sealed interface PlaybackSubject {
    data class Local(val itemId: String, val context: PlaybackFileContext) : PlaybackSubject
    data class Shared(val context: PlaybackFileContext) : PlaybackSubject
    fun validated(): PlaybackSubject {
        when (this) {
            is Local -> { require(PlaybackFileContext.canonicalId(itemId)); context.localId() }
            is Shared -> context.validateSharedReference(requireNotNull(context.reference), context.sourceFileId, requireNotNull(context.revision))
        }
        return this
    }
}

/** Preserves the full additive start wire beside the existing session-only projection. */
internal class SharedStart private constructor(val response: HlsStart, val wire: JsonObject) {
    fun validated(context: PlaybackFileContext): SharedStart {
        SharedStartValidation.validated(response, context)
        return this
    }
    companion object {
        fun decode(text: String): SharedStart {
            require(text.toByteArray().size <= 1_048_576)
            val wire = Json.parseToJsonElement(text).jsonObject
            wire.strictString("session_id"); wire.strictString("playlist_url")
            return SharedStart(Json { ignoreUnknownKeys = true }.decodeFromJsonElement(wire), wire)
        }

        /**
         * The successor B offered in a `prepare` on [predecessor]'s channel,
         * bound like a Start. The offer names only B's own identities: the
         * successor B session, its playlist under `/api/v1/hls/{successor}/`,
         * and its control bootstrap (generation = the successor's B
         * incarnation). Nothing else of the predecessor is inherited except the
         * file context and the film duration; [request] is the ask the
         * successor was created for, as this client would have started it.
         */
        fun successor(action: JsonObject, predecessor: SharedStartedPlayback, request: CreateSessionReq): SharedStartedPlayback {
            require(action.toString().toByteArray().size <= 16_384)
            require(action.strictString("type") == "prepare")
            val session = action.strictString("session_id")
            val previous = requireNotNull(predecessor.start.response.control)
            require(V4.matches(session) && session != predecessor.sessionId)
            val control = Json { ignoreUnknownKeys = false }.decodeFromJsonElement(tv.plurx.app.player.ControlBootstrap.serializer(), action.getValue("control"))
            require(V4.matches(control.generation) && control.generation != previous.generation)
            require(control.nextExchangeMs == 5_000L && control.leaseTimeoutMs == 300_000L)
            val origin = action.getValue("media_origin_ms").jsonPrimitive.let { require(!it.isString); requireNotNull(it.longOrNull) }
            require(origin in -9_007_199_254_740_991L..9_007_199_254_740_991L)
            val height = action["effective_selection"]?.jsonObject?.get("height")?.jsonPrimitive?.intOrNull?.takeIf { it > 0 }
            val response = predecessor.start.response.copy(
                session_id = session, playlist_url = action.strictString("playlist_url"), control = control,
                media_origin_ms = origin, vod = false,
                height = height ?: predecessor.start.response.height,
            )
            val bound = predecessor.context.withSession(session)
            val start = SharedStart(response, action).validated(bound)
            return SharedStartedPlayback(start, bound, request)
        }
        private val V4 = Regex("[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}")
    }
}

/** Authenticated ordinary B Start metadata, never Source physical evidence. */
internal class SharedStartedPlayback(val start: SharedStart, override val context: PlaybackFileContext, override val request: CreateSessionReq) : SharedBoundSession {
    override val sessionId: String get() = start.response.session_id
    override fun validateBound() { start.validated(context); require(context.sessionId == sessionId) }
}

internal fun SharedStart.bindInitial(context: PlaybackFileContext, request: CreateSessionReq): SharedStartedPlayback {
    require(context.reference != null && context.sessionId == null)
    require((response.vod && (response.media_origin_ms ?: 0L) == 0L)
        || (request.caps?.transports?.contains("hls-bounded-range-v1") == true
            && response.media_origin_ms?.let { it in -9_007_199_254_740_991L..9_007_199_254_740_991L } == true))
    require(response.start_seconds.isFinite() && response.start_seconds >= 0 && response.start_seconds <= 9_007_199_254_740.0)
    require(response.duration_ms?.let { it in 0..9_007_199_254_740_991L } != false)
    val control = requireNotNull(response.control)
    require(Regex("[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}").matches(control.generation))
    require(control.nextExchangeMs == 5_000L && control.leaseTimeoutMs == 300_000L)
    val bound = context.withSession(response.session_id)
    validated(bound)
    return SharedStartedPlayback(this, bound, request)
}

internal object SharedStartValidation {
    fun validated(start: HlsStart, context: PlaybackFileContext): HlsStart {
        context.validateSessionPlaylist(start.playlist_url, start.session_id)
        require(start.vod || start.media_origin_ms?.let { it in -9_007_199_254_740_991L..9_007_199_254_740_991L } == true)
        val control = requireNotNull(start.control)
        require(control.isValid && control.url == "/api/v1/hls/${start.session_id}/control")
        return start
    }
}

@Serializable
internal data class SharedPGSManifest(
    val schema: Int,
    val generation: String,
    @kotlinx.serialization.SerialName("file_id") val fileId: String,
    val reference: SharedPlaybackFileReference,
    @kotlinx.serialization.SerialName("track_index") val trackIndex: Long,
    val kind: String,
    val timebase: String,
    @kotlinx.serialization.SerialName("duration_ms") val durationMs: Long,
    val cues: List<PGSOverlayCue>,
) {
    fun validated(context: PlaybackFileContext, expectedTrackIndex: Long): SharedPGSManifest {
        reference.validate(context)
        require(
            schema == 1 &&
                Regex("[0-9a-f]{64}").matches(generation) &&
                fileId == reference.file_id &&
                trackIndex == expectedTrackIndex &&
                kind == "pgs" &&
                timebase == "source_ms" &&
                durationMs > 0 &&
                cues.size <= PGSOverlayPolicy.maximumManifestCues,
        ) { "invalid PGS overlay manifest header" }

        var previousEnd = 0L
        val dimensions = mutableMapOf<String, Pair<Int, Int>>()
        cues.forEach { cue ->
            require(
                cue.id.isNotBlank() &&
                    cue.startMs >= previousEnd &&
                    cue.endMs > cue.startMs &&
                    cue.endMs <= durationMs &&
                    cue.canvasWidth in 1..PGSOverlayPolicy.maximumCanvasWidth &&
                    cue.canvasHeight in 1..PGSOverlayPolicy.maximumCanvasHeight &&
                    cue.objects.size <= PGSOverlayPolicy.maximumObjectsPerCue,
            ) { "invalid PGS overlay cue" }
            previousEnd = cue.endMs

            cue.objects.forEach { object_ ->
                require(
                    object_.x >= 0 &&
                        object_.y >= 0 &&
                        object_.width > 0 &&
                        object_.height > 0 &&
                        object_.x <= cue.canvasWidth &&
                        object_.y <= cue.canvasHeight &&
                        object_.width <= cue.canvasWidth - object_.x &&
                        object_.height <= cue.canvasHeight - object_.y &&
                        objectHash(object_.image) != null,
                ) { "invalid PGS overlay object" }
                val existing = dimensions[object_.image]
                require(existing == null || existing == (object_.width to object_.height)) {
                    "PGS overlay object dimensions changed"
                }
                if (existing == null) {
                    dimensions[object_.image] = object_.width to object_.height
                }
            }
        }
        return this
    }

    companion object {
        fun decode(text: String): SharedPGSManifest {
            require(text.toByteArray().size <= 1_048_576)
            val wire = Json.parseToJsonElement(text).jsonObject
            wire.strictString("file_id")
            decodeSharedReference(wire.getValue("reference"))
            return Json.decodeFromJsonElement(wire)
        }
    }

    fun objectHash(path: String): String? {
        val prefix = "overlay/$generation/objects/"
        if (!path.startsWith(prefix) || !path.endsWith(".png")) return null
        return path.removePrefix(prefix).removeSuffix(".png")
            .takeIf { Regex("[0-9a-f]{64}").matches(it) }
    }
}


@Serializable
internal data class SharedProgressBeat(
    val session_id: String, val sequence: Long, val position_ms: Long,
    val duration_ms: Long? = null, val watched: Boolean,
) {
    fun validate() {
        require(Regex("[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}").matches(session_id))
        require(sequence in 0..9_007_199_254_740_991L && position_ms in 0..9_007_199_254_740_991L)
        require(duration_ms == null || duration_ms in 0..9_007_199_254_740_991L)
    }
}
internal sealed interface SharedProgressResult {
    data object Acknowledged : SharedProgressResult
    data object PreviousBeatAcknowledged : SharedProgressResult
    data class ResyncRequired(val currentSequence: Long?) : SharedProgressResult
}
/** One watch-key order: uncertain sends retain the exact beat; conflicts require
 * a fresh authorized watch read and never renumber the discarded old beat. */
internal class SharedProgressOrder(initialSequence: Long) {
    var sequence = initialSequence; private set
    var pending: SharedProgressBeat? = null; private set
    var needsResync = false; private set
    init { require(sequence in 0..9_007_199_254_740_991L) }
    fun beat(sessionId: String, positionMs: Long, durationMs: Long?, watched: Boolean): SharedProgressBeat {
        require(!needsResync)
        pending?.let { require(it.session_id == sessionId); return it }
        require(sequence < 9_007_199_254_740_991L)
        val beat = SharedProgressBeat(sessionId, sequence + 1, positionMs, durationMs, watched)
        beat.validate(); sequence = beat.sequence; pending = beat; return beat
    }
    fun complete(beat: SharedProgressBeat, result: SharedProgressResult) {
        require(pending == beat)
        if (result is SharedProgressResult.ResyncRequired) {
            result.currentSequence?.let { require(it in 0..9_007_199_254_740_991L); sequence = maxOf(sequence, it) }
            needsResync = true
        }
        pending = null
    }
    fun resync(freshAuthorizedSequence: Long) {
        require(needsResync && freshAuthorizedSequence in 0..9_007_199_254_740_991L)
        sequence = maxOf(sequence, freshAuthorizedSequence); needsResync = false
    }
}

/** Initial Shared subject carries full strings/opaque B context, never a Local ID. */
internal data class SharedPlaybackSubject(val context: PlaybackFileContext, val title: String, val resumeMs: Long, val watchSequence: Long) {
    fun validate() {
        require(context.sessionId == null && title.toByteArray().size <= 4096)
        require(resumeMs in 0..9_007_199_254_740_991L && watchSequence in 0..9_007_199_254_740_991L)
        context.validateSharedReference(requireNotNull(context.reference), context.sourceFileId, requireNotNull(context.revision))
    }
}
/** Retains the raw original desired ask, not normalized delivered dimensions. */
internal class SharedPlaybackPlan(val subject: SharedPlaybackSubject, val decision: SharedDecision, val caps: DeviceCaps, val request: CreateSessionReq, private val adopted: Boolean = false) {
    /** Original bytes from B's direct relay; no status or control exchange exists for it. */
    val direct: Boolean get() = request.presentation == "direct"
    init {
        subject.validate(); decision.validated(subject.context)
        require(caps.v == 2 && "hls" in caps.transports && request.caps == caps)
        require(request.presentation in setOf("vod", "direct") && request.intent == null && request.previous_session_id == null && request.control_sequence == null && request.reopen_reason == null)
        require((request.start ?: 0.0) == subject.resumeMs.toDouble() / 1000)
        require(request.height?.let { it in 1..8192 } != false)
        if (direct) {
            // The Source repeats the decision at Start and refuses anything but
            // direct play, a rung, a remux flag or a subtitle ask for raw bytes.
            require(decision.method == "direct_play" && request.copy == null && request.height == null && request.native_subtitles == null &&
                request.subtitle == null && request.audio == null && (request.audio_offset_ms ?: 0L) == 0L && request.aac != true)
        } else if (!adopted) require(if (decision.method == "transcode" || request.subtitle_burn != null) request.copy != true else request.copy == true)
    }
    /** The viewer's raw ask, as the Start request carries it. */
    val selection: SharedSelection get() = SharedSelection(
        quality = when {
            request.quality_auto == true -> PlaybackQuality.Auto
            request.height == null -> PlaybackQuality.Original
            else -> PlaybackQuality.entries.firstOrNull { it.rungHeight == request.height } ?: PlaybackQuality.Auto
        },
        audio = request.audio, subtitle = request.subtitle_burn ?: request.subtitle?.takeIf { request.native_subtitles == true }, burn = request.subtitle_burn != null,
    )
}

/** Exact original current-rendition selection, without Local candidate coercion. */
internal fun SharedPlaybackPlan.frozenControlSelection(): JsonObject = buildJsonObject {
    require(request.height?.let { it in tv.plurx.app.player.PlaybackControl.MIN_HEIGHT..tv.plurx.app.player.PlaybackControl.MAX_HEIGHT } != false)
    require(request.audio?.let { it in 0..1024 } != false)
    require((request.audio_offset_ms ?: 0) in -15000L..15000L)
    put("quality", buildJsonObject {
        when {
            request.quality_auto ?: (request.height == null) -> { put("mode", "auto"); request.height?.let { put("height", it) } }
            request.copy == true -> put("mode", "original")
            else -> { val height = requireNotNull(request.height); require(height > 0); put("mode", "manual"); put("height", height) }
        }
    })
    put("audio_track", request.audio?.let(::JsonPrimitive) ?: JsonNull)
    put("audio_offset_ms", request.audio_offset_ms ?: 0)
    put("subtitle", buildJsonObject {
        if (request.subtitle_burn != null) {
            require(request.subtitle_burn in 0..1024); put("mode", "burn"); put("track", request.subtitle_burn)
        } else if (request.native_subtitles == true && request.subtitle != null) {
            require(request.subtitle in 0..1024); put("mode", "native"); put("track", request.subtitle)
        } else put("mode", "off")
    })
    put("codec", "auto"); put("dynamic_range", "auto")
}

/** Typed Shared-only metrics. Every word passed the server's own status token
 * grammar, so nothing rendered from here can be Source prose or a path. */
internal data class SharedVodMetrics(
    val targetHeight: Long, val encoder: String, val playlistShape: String, val producerState: String,
    val serverReadyState: String, val producerHold: String?, val controlDemand: String?, val renderState: String?,
    val aheadSeconds: Long?, val reportedPositionMs: Long?, val clientRunwayMs: Long?, val serverReadySeconds: Double?,
    val deliveredBytes: Long, val deliveredIdleMs: Long, val httpWaitCount: ULong,
    val admitted: Boolean, val suspended: Boolean, val final: Boolean, val statusGeneratedUnixMs: Long,
) {
    /** Fixed words and bounded numbers only; never a Local ID or a server sentence. */
    fun summary(): String = buildList {
        add("Shared HLS"); add("${targetHeight}p"); add(encoder); add(producerState)
        aheadSeconds?.let { add("$it s ahead") }
        if (httpWaitCount > 0UL) add("$httpWaitCount waiting")
        if (suspended) add("suspended")
    }.joinToString(" · ")
}

/** Shared telemetry cannot acquire numeric Local ownership or recovery policy.
 * It belongs to the exact started playback it was read for ([sessionId]). */
internal class SharedPlaybackStatus private constructor(val sessionId: String, val metrics: SharedVodMetrics) {
    val summary: String get() = metrics.summary()
    companion object {
        val requiredCounters = "target_height fetched_end_ms materialized_segments planned_segments materialized_bytes planned_bytes working_set_bytes working_set_budget_bytes completed_cache_bytes delivered_bytes delivered_idle_ms http_wait_count status_generated_unix_ms".split(" ").toSet()
        val optionalCounters = "active_encode_milli_realtime active_encode_age_ms active_encode_active_ms active_encode_segments tone_map_peak_nits reported_position_ms client_runway_ms server_ready_anchor_ms server_ready_end_ms server_next_ready_start_ms server_next_ready_end_ms published_end_ms ready_ahead_end_ms fetched_segment ahead_seconds delivered_bps http_wait_oldest_ms http_wait_segment".split(" ").toSet()
        val requiredWords = setOf("encoder", "playlist_shape", "producer_state", "server_ready_state")
        val optionalWords = setOf("tone_map_peak_source", "producer_hold", "producer_decision", "control_demand", "render_state")
        /** `status_token` in sharing_playback_client.rs. */
        private val token = Regex("[A-Za-z0-9_.-]{1,32}")
        fun isToken(text: String): Boolean = token.matches(text)
        fun decode(bytes: ByteArray, playback: SharedStartedPlayback): SharedPlaybackStatus {
            require(bytes.size <= 65_536)
            val outer = Json.parseToJsonElement(bytes.decodeToString()).jsonObject
            require(outer.keys == setOf("subject", "reference", "session_id", "incarnation_id", "control_epoch", "status"))
            require(outer.strictString("subject") == "shared" && outer.strictString("session_id") == playback.start.response.session_id)
            val control = requireNotNull(playback.start.response.control)
            require(outer.strictString("incarnation_id") == control.generation)
            val epoch = outer.getValue("control_epoch").jsonPrimitive
            require(!epoch.isString && epoch.content.matches(Regex("[1-9][0-9]*")) && epoch.longOrNull == control.controlEpoch)
            playback.validateBound()
            Json.decodeFromJsonElement<SharedPlaybackFileReference>(outer.getValue("reference")).validate(playback.context)
            val status = outer.getValue("status").jsonObject
            val booleans = setOf("admitted", "suspended", "final")
            val required = requiredCounters + requiredWords + booleans
            val allowed = required + optionalCounters + optionalWords + setOf("server_ready_seconds", "active_encode_candidate_id")
            require(status.keys.all { it in allowed } && required.all { status[it] != null && status[it] != JsonNull })
            (requiredCounters + optionalCounters).forEach { key ->
                status[key]?.takeUnless { it == JsonNull }?.jsonPrimitive?.let {
                    require(!it.isString && it.content.matches(Regex("0|[1-9][0-9]*")) && it.content.toULongOrNull() != null)
                }
            }
            val u32Fields = setOf("active_encode_milli_realtime", "active_encode_age_ms", "active_encode_active_ms", "active_encode_segments", "tone_map_peak_nits")
            val wideFields = setOf("materialized_segments", "planned_segments", "materialized_bytes", "planned_bytes", "working_set_bytes", "working_set_budget_bytes", "completed_cache_bytes", "http_wait_count")
            (requiredCounters + optionalCounters).forEach { key -> status[key]?.takeUnless { it == JsonNull }?.jsonPrimitive?.content?.toULongOrNull()?.let {
                require(key in wideFields || it <= Long.MAX_VALUE.toULong())
                require(key !in u32Fields || it <= UInt.MAX_VALUE.toULong())
            } }
            fun word(key: String): String? = status[key]?.takeUnless { it == JsonNull }?.let { status.strictString(key).also { text -> require(token.matches(text)) } }
            (requiredWords + optionalWords).forEach { word(it) }
            booleans.forEach { require(!status.getValue(it).jsonPrimitive.isString && status.getValue(it).jsonPrimitive.booleanOrNull != null) }
            status["active_encode_candidate_id"]?.takeUnless { it == JsonNull }?.let { require(status.strictString("active_encode_candidate_id").matches(Regex("[0-9a-f]{32}"))) }
            val readySeconds = status["server_ready_seconds"]?.takeUnless { it == JsonNull }?.jsonPrimitive?.let {
                val number = it.doubleOrNull; require(!it.isString && number != null && number.isFinite() && number >= 0); number
            }
            fun long(key: String): Long? = status[key]?.takeUnless { it == JsonNull }?.jsonPrimitive?.longOrNull
            fun flag(key: String): Boolean = status.getValue(key).jsonPrimitive.boolean
            val height = long("target_height")
            require(height != null && height in 1..16384)
            val metrics = SharedVodMetrics(
                targetHeight = height, encoder = word("encoder")!!, playlistShape = word("playlist_shape")!!,
                producerState = word("producer_state")!!, serverReadyState = word("server_ready_state")!!,
                producerHold = word("producer_hold"), controlDemand = word("control_demand"), renderState = word("render_state"),
                aheadSeconds = long("ahead_seconds"), reportedPositionMs = long("reported_position_ms"), clientRunwayMs = long("client_runway_ms"),
                serverReadySeconds = readySeconds, deliveredBytes = long("delivered_bytes")!!, deliveredIdleMs = long("delivered_idle_ms")!!,
                httpWaitCount = status.getValue("http_wait_count").jsonPrimitive.content.toULong(),
                admitted = flag("admitted"), suspended = flag("suspended"), final = flag("final"),
                statusGeneratedUnixMs = long("status_generated_unix_ms")!!,
            )
            return SharedPlaybackStatus(playback.sessionId, metrics)
        }
    }
}

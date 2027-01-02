package tv.plurx.app.data

import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.Serializable

/**
 * Wire models — a subset of plurx's native `/api/v1` JSON (see crates/plurxd
 * http/dto.rs). Every optional field has a default so an older/newer server
 * that omits or adds one still deserializes (the client sets
 * `ignoreUnknownKeys`).
 */

@Serializable
data class Server(
    /** Additive capability-document features the server reads; absent on an older one. */
    val capability_features: List<String> = emptyList(),
    val decoder_compaction_contract: String? = null,
    val setup_required: Boolean = false,
    val name: String? = null,
    val version: String? = null,
    /** The cluster id: every committed voter answers with the same one. */
    val instance_id: String? = null,
    val node_id: String? = null,
    /** The server's switch for showing individual nodes. Absent on older
     *  servers, which reads as off. */
    val present_nodes: Boolean = false,
    val display_mode_match: Boolean = false,
    val playback_display_aware_auto: Boolean = false,
    val playback_auto_abr: Boolean = false,
    val display_aware_auto_protocol: String? = null,
)

/** `GET /api/v1/server/node` (signed in): which machine this client is talking to. */
@Serializable
data class ServerNode(
    val hostname: String? = null,
    /** The server's own label: a chosen name, else the hostname. */
    val display_name: String? = null,
)

/**
 * The Settings "Server" value: the server's label, with the answering node's
 * hostname added when the label is a name an operator chose — so every node of
 * a custom-named cluster still says which machine this client is talking to.
 */
fun serverSettingsLabel(name: String?, hostname: String?): String? {
    if (name.isNullOrEmpty()) return hostname
    if (hostname.isNullOrEmpty() || hostname.equals(name, ignoreCase = true)) return name
    return "$name · $hostname"
}

@Serializable
data class LoginReq(
    val username: String,
    val password: String,
    val device: String = "Android",
)

@Serializable
data class User(
    val id: Long,
    val username: String,
    val is_admin: Boolean = false,
)

@Serializable
data class LoginResp(val token: String, val user: User)

/* Sign in a new device from a signed-in one (docs/features/DEVICE-SIGN-IN.md). */

/** Neither field has a default, so that both are always encoded. `nearby`
 *  asks for the number signed-in devices on this network can be prompted with. */
@Serializable
data class DeviceSignInStartReq(val device: String, val nearby: Boolean)

@Serializable
data class DeviceSignInStart(
    val id: String,
    val code: String,
    val secret: String,
    val expires_in: Long,
    val interval: Long = 2,
    /** The number to show; absent when the server cannot prompt for this request. */
    val match: Int? = null,
)

@Serializable
data class DeviceSignInPollReq(val secret: String)

/** `token` and `user` arrive once, with `status == "approved"`. */
@Serializable
data class DeviceSignInPoll(
    val status: String,
    val expires_in: Long? = null,
    val token: String? = null,
    val user: User? = null,
)

@Serializable
data class DeviceSignInClaimReq(val code: String)

/** A request a signed-in device on the same network may be prompted for. */
@Serializable
data class DeviceSignInNearby(
    val id: String,
    val device: String? = null,
    val expires_in: Long = 0,
    val choices: List<Int> = emptyList(),
)

/** A null `poll_after` means: stop asking until the next time in front. */
@Serializable
data class DeviceSignInNearbyList(
    val requests: List<DeviceSignInNearby> = emptyList(),
    val poll_after: Long? = null,
)

@Serializable
data class DeviceSignInNumberReq(val number: Int)

@Serializable
data class DeviceSignInClaim(
    val id: String,
    /** Null when the new device gave no label. */
    val device: String? = null,
    val address: String = "",
    val same_network: Boolean = false,
    val expires_in: Long = 0,
)

/**
 * `GET /api/v1/features` — which optional sections the server has switched
 * on, readable by any signed-in user (the switches themselves live in the
 * admin-only `/settings`). Every field defaults to `true`: a server that
 * predates the route, or omits a field, must never hide anything.
 */
@Serializable
data class Features(
    val live_tv: Boolean = true,
    val recordings: Boolean = true,
    val shared_libraries: Boolean = true,
    val library_channels: Boolean = true,
)

@Serializable
data class Library(
    val id: Long,
    val name: String,
    val kind: String,
    val anime: Boolean = false,
)

@Serializable
data class Watch(
    val position_ms: Long = 0,
    val duration_ms: Long? = null,
    val watched: Boolean = false,
    val updated_at: Long? = null,
)

@Serializable
data class Rollup(
    val leaves: Long = 0,
    val watched: Long = 0,
    /** Leaves whose files Curator removed to free disk (absent before Offload). */
    val offloaded: Long = 0,
)

/** `POST items/{id}/get-it-back` and `GET items/{id}/offload-status`. */
@Serializable
data class OffloadAnswer(
    val matched: Boolean = false,
    val state: String = "",
    val message: String = "",
)

@Serializable
data class Item(
    val id: Long,
    val library_id: Long? = null,
    val kind: String,
    val parent_id: Long? = null,
    val title: String,
    val sort_title: String? = null,
    val year: Int? = null,
    val overview: String? = null,
    val poster: String? = null,
    val backdrop: String? = null,
    /** The title's own artwork logo, on a movie or show's detail only. */
    val logo: String? = null,
    val season_number: Int? = null,
    val episode_number: Int? = null,
    val air_date: String? = null,
    val recorded_at: String? = null,
    val tags: List<String> = emptyList(),
    val author: String? = null,
    val book_work_id: String? = null,
    val book_edition_id: String? = null,
    val book_metadata_source: String? = null,
    val show_title: String? = null,
    val runtime_ms: Long? = null,
    val resolution: Long? = null,
    val child_count: Long? = null,
    /**
     * Epoch seconds the server first saw this item. The stable ordering key
     * for a merged category, where each share sorts correctly on its own but
     * the combined grid cannot without it.
     */
    val added_at: Long? = null,
    val watch: Watch? = null,
    val rollup: Rollup? = null,
    /**
     * Curator removed this title's files to free disk; the item, its metadata
     * and its watch history stay. For a show or season, true only when every
     * leaf is (`rollup.offloaded` counts a partial offload).
     */
    val offloaded: Boolean = false,
    /** Set on a title from another server, whose [id] is then negative ([SharedItems]). Never on the wire. */
    @kotlinx.serialization.Transient val shared: SharedLink? = null,
) {
    val hasOffloadedLeaves get() = offloaded || (rollup?.offloaded ?: 0L) > 0L
    val isPlayableVideo get() = kind == "movie" || kind == "episode" || kind == "video"
    val isPlayable get() = isPlayableVideo || kind == "audiobook"
    val isBook get() = kind == "book"
    val isAudiobook get() = kind == "audiobook"
}

@Serializable
data class Hubs(
    val continue_watching: List<Item> = emptyList(),
    val next_up: List<Item> = emptyList(),
    val recently_added: List<Item> = emptyList(),
)

/** One review-site score: `imdb` out of 10, `rotten_tomatoes` / `metacritic` / `tmdb` out of 100. */
@Serializable
data class Rating(
    val source: String,
    val value: Double,
    val scale: Int,
    val votes: Long? = null,
)

/** `GET items/{id}/annotations`: scores and the reader's list flags. */
@Serializable
data class ItemAnnotations(
    val ratings: List<Rating> = emptyList(),
    val watchlist: Boolean = false,
    val favorite: Boolean = false,
)

/** `GET lists/{list}`: the reader's watchlist or favorites, newest first. */
@Serializable
data class ItemList(val items: List<Item> = emptyList())

@Serializable
data class Page(
    val items: List<Item> = emptyList(),
    val total: Int = 0,
    val offset: Int = 0,
    val limit: Int = 0,
)

@Serializable
data class SearchResponse(val results: List<Item> = emptyList())

@Serializable
data class AudioStream(
    val index: Long? = null,
    val codec: String? = null,
    val channels: Int? = null,
    val language: String? = null,
    val title: String? = null,
    val default: Boolean = false,
    /** What object audio the server's probe found; null when it does not know. Never read from [title]. */
    val object_audio: String? = null,
    /** Sent for Shared files. */
    val sample_rate: Int? = null,
)

@Serializable
data class SubtitleStream(
    val index: Long? = null,
    val codec: String? = null,
    val language: String? = null,
    val title: String? = null,
    val default: Boolean = false,
    val forced: Boolean = false,
    /**
     * The container's `hearing_impaired` disposition — the SDH track that also
     * transcribes the door slam. Absent on a library probed before the server
     * learned to read the flag, which is indistinguishable from "not SDH" and
     * is why the detail screen only ever *adds* the marker.
     */
    val hearing_impaired: Boolean = false,
    val ai: Boolean = false,
    val track_id: String? = null,
)

/**
 * One half of `playback_defaults` — the server's cold-start answer for a file's
 * audio or subtitle tracks (`PlaybackTrackDefaultDto`, crates/plurxd
 * http/dto.rs). Clients mark [selected_index] and render
 * [preferred_language_status]; they do not fetch admin settings or re-run
 * `select_tracks`. See docs/CLIENTS.md §"Shared track facts".
 */
@Serializable
data class PlaybackTrackDefault(
    /** The policy-selected stream index, or null for none (subtitles Off). */
    val selected_index: Long? = null,
    /** The configured preferred language, as a wire code ("eng"). */
    val preferred_language: String = "",
    /** `selected` | `available` | `missing` | `unknown` | `no_tracks`. */
    val preferred_language_status: String = "",
)

@Serializable
data class PlaybackDefaults(
    val audio: PlaybackTrackDefault = PlaybackTrackDefault(),
    val subtitle: PlaybackTrackDefault = PlaybackTrackDefault(),
)

@Serializable
data class ReaderSurfaceCapability(
    val online: String = "unavailable",
    val offline: String = "unavailable",
)

@Serializable
data class ReaderCapability(
    val format: String = "",
    val web: ReaderSurfaceCapability = ReaderSurfaceCapability(),
    val apple: ReaderSurfaceCapability = ReaderSurfaceCapability(),
    val android: ReaderSurfaceCapability = ReaderSurfaceCapability(),
    val television: ReaderSurfaceCapability = ReaderSurfaceCapability(),
)

@Serializable
data class MediaFileDto(
    val id: Long,
    val filename: String,
    val size: Long = 0,
    val duration_ms: Long? = null,
    val container: String? = null,
    val video_codec: String? = null,
    val video_profile: String? = null,
    val width: Long? = null,
    val height: Long? = null,
    val bit_depth: Long? = null,
    val hdr: String? = null,
    val hdr_format: String? = null,
    /**
     * The Dolby Vision facts as the server's version list sends them (flat
     * `dv_*` fields on `FileDto`). Absent on a row scanned before those
     * columns existed, whose only DV evidence is the prose in [hdr_format].
     */
    val dv_profile: Int? = null,
    val dv_level: Int? = null,
    val dv_bl_compat_id: Int? = null,
    val dv_el_present: Boolean? = null,
    /** `fel` or `mel`, once the complete-title scan found it consistent. */
    val dv_el_kind: String? = null,
    /**
     * The facts above as the one line the server words for every client
     * ("Profile 7 · FEL · full enhancement layer · level 6 · HDR10 base").
     * Shown as sent; never rebuilt here.
     */
    val dv_facts: String? = null,
    val bitrate: Long? = null,
    val audio_streams: List<AudioStream> = emptyList(),
    val subtitle_streams: List<SubtitleStream> = emptyList(),
    val subtitle_search_enabled: Boolean = false,
    /**
     * The server's own track outcome for this file. Null on a server that
     * predates the shared contract — the detail screen then lists the tracks
     * without claiming which one plays, rather than inventing a policy of its
     * own.
     */
    val playback_defaults: PlaybackDefaults? = null,
    val part_offset_ms: Long = 0,
    val chapters: List<BookChapter> = emptyList(),
    val available: Boolean = true,
    /** Server-owned format/action verdict; absent on older servers. */
    val reader: ReaderCapability? = null,
    val vod_index_status: String? = null,
    val vod_index_refusal: String? = null,
    val probed: Boolean = true,
    val missing_path: String? = null,
    /** Set on a file from another server, whose [id] is then negative ([SharedItems]). Never on the wire. */
    @kotlinx.serialization.Transient val sharedFile: SharedFileLink? = null,
) {
    val isEpub: Boolean
        get() = container.equals("epub", ignoreCase = true) || filename.endsWith(".epub", ignoreCase = true)

    val supportsOnlineBookReader: Boolean
        get() = reader?.android?.online?.equals("read", ignoreCase = true) ?: isEpub

    val supportsOfflineBookReader: Boolean
        get() = reader?.android?.offline?.equals("read", ignoreCase = true) ?: isEpub
}

@Serializable
data class BookChapter(
    val index: Long,
    val title: String,
    val start_ms: Long,
    val end_ms: Long,
)

@Serializable
data class ReadingRevision(
    val size: Long,
    val mtime: Long,
)

@Serializable
data class ReadingLocations(
    val fragments: List<String> = emptyList(),
    val progression: Double? = null,
    val totalProgression: Double? = null,
    val position: Long? = null,
)

@Serializable
data class ReadingText(
    val before: String? = null,
    val highlight: String? = null,
    val after: String? = null,
)

@Serializable
data class ReadingCinemaLocator(
    val path: List<Int> = emptyList(),
    val text: String? = null,
)

@Serializable
data class ReadingLocator(
    val version: Int,
    val href: String,
    val type: String? = null,
    val title: String? = null,
    val locations: ReadingLocations? = null,
    val text: ReadingText? = null,
    val cinema: ReadingCinemaLocator? = null,
)

@Serializable
data class PublicationMetadata(
    val title: String,
    val author: String? = null,
    val identifier: String? = null,
    val language: String? = null,
)

@Serializable
data class PublicationLink(
    val href: String,
    val type: String,
    val title: String? = null,
)

@Serializable
data class PublicationTocLink(
    val href: String,
    val title: String,
    val children: List<PublicationTocLink> = emptyList(),
)

@Serializable
data class PublicationManifest(
    val metadata: PublicationMetadata,
    val readingOrder: List<PublicationLink>,
    val resources: List<PublicationLink> = emptyList(),
    val toc: List<PublicationTocLink> = emptyList(),
)

@Serializable
data class PublicationLimits(
    val entries: Int,
    val total_uncompressed_bytes: Long,
    val resource_bytes: Long,
    val markup_bytes: Long,
    val compression_ratio: Long,
    val concurrent_resource_reads: Int,
    val resource_chunk_bytes: Int,
)

@Serializable
data class OpenPublicationResponse(
    val session_id: String,
    val resource_base: String,
    val expires_in: Long,
    val file_id: Long,
    val revision: ReadingRevision,
    val publication: PublicationManifest,
    val limits: PublicationLimits,
)

@Serializable
data class ReadingState(
    val file_id: Long,
    val revision: ReadingRevision,
    val locator: ReadingLocator,
    val progression: Double,
    val completed: Boolean,
    val updated_at: Long,
)

@Serializable
data class ReadingStateResponse(
    val state: ReadingState? = null,
    val stale: Boolean,
)

@Serializable
data class PutReadingStateRequest(
    val file_id: Long,
    val revision: ReadingRevision,
    val locator: ReadingLocator,
    val progression: Double,
    val completed: Boolean,
    val recorded_at: Long? = null,
)

@Serializable
data class ItemDetail(
    val item: Item,
    val files: List<MediaFileDto> = emptyList(),
    val children: List<Item> = emptyList(),
    val ancestors: List<Item> = emptyList(),
    val reading: ReadingState? = null,
    val editions: List<Item> = emptyList(),
)

@Serializable
data class AudioTrack(
    val index: Long,
    val codec: String,
    val channels: Int? = null,
    val language: String? = null,
    val title: String? = null,
    val default: Boolean = false,
    /** As [AudioStream.object_audio]. */
    val object_audio: String? = null,
)

@Serializable
data class SubTrack(
    val index: Long,
    val codec: String,
    val language: String? = null,
    val title: String? = null,
    val default: Boolean = false,
    val forced: Boolean = false,
    /** Not a bitmap. True for ASS/SSA, which are still unservable as WebVTT. */
    val text: Boolean = true,
    /**
     * The server's own answer to "can this become a native HLS rendition?"
     * (`SubTrackDto.native`, crates/plurxd/src/http/stream.rs). Absent on
     * servers that predate the field — read [isNativeHls], never this.
     */
    val native: Boolean? = null,
    /**
     * Versioned application-overlay contract advertised by the server. Only
     * `pgs-v1` is understood; an absent or future value deliberately keeps the
     * legacy burn/refusal policy.
     */
    val overlay: String? = null,
    /** Additive origin: downloaded captions are absent from the source container. */
    val source: String = "embedded",
    val downloaded_subtitle_id: String? = null,
    val ai: Boolean = false,
) {
    /**
     * Route on this, not on [text]. The two questions differ for exactly one
     * family and the difference is expensive: ASS/SSA carry text, so [text] is
     * true, but their authored positioning does not survive WebVTT conversion,
     * the master never advertises them, and `POST …/hls/sessions` answers a
     * native request for one with "the selected subtitle requires burn-in".
     *
     * When the server didn't answer (an older build omits the field) we fall
     * back to the classification this client could already make. `false` would
     * be the safe-looking default and is the wrong one: it would burn every
     * SRT on every 4K remux — the bug this milestone exists to remove — against
     * servers that serve renditions perfectly well. `text` alone would be too
     * eager the other way and ask an old server to serve an ASS rendition, so
     * the styled formats are excluded here. That codec list is the one place
     * this client duplicates the server's classifier, and it is consulted only
     * when the server declined to classify.
     */
    val isNativeHls: Boolean
        get() = native ?: (text && codec.lowercase().trim() !in STYLED_SUBTITLE_CODECS)

    val isPgsOverlay: Boolean
        get() = overlay == tv.plurx.app.player.PGS_OVERLAY_PROTOCOL

    private companion object {
        val STYLED_SUBTITLE_CODECS = setOf("ass", "ssa")
    }
}

@Serializable
data class Marker(
    val kind: String,
    val label: String,
    val start_ms: Long,
    val end_ms: Long,
    val chapter: Boolean = true,
    val provenance: String? = null,
    val confidence: Int? = null,
    val generation: String? = null,
    val detector_version: String? = null,
) {
    /**
     * A `preview` is never automatic whatever its provenance. The preference
     * this gates is spelled "Skip intros and credits" on every surface
     * that offers it, and a preview is the one kind that is new footage every
     * week: skipping it is a choice about this episode's ending, not a
     * standing preference about repeated material. The button still appears.
     */
    val isAutoSkipEligible: Boolean
        get() = when {
            kind == "preview" -> false
            provenance == null -> chapter
            provenance == "authored" || provenance == "manual" -> true
            else -> false
        }

    val isEstimated: Boolean
        get() = when (provenance) {
            null -> !chapter
            "estimated" -> true
            else -> false
        }

    val displayLabel: String
        get() = if (isEstimated) "$label (estimated)" else label
}

/**
 * The server-owned execution plan for a verdict (`DecisionResponse.delivery`
 * in crates/plurxd http/stream.rs). The player executes this rather than
 * re-deriving policy from `method` — re-deriving is how this app came to play
 * transcode verdicts through the copy-only progressive path.
 */
@Serializable
data class Delivery(
    val mode: String, // "direct" | "remux" | "transcode"
    val url: String? = null, // direct: the file; remux: progressive fMP4
    val sessions_url: String? = null, // POST target for an HLS session
    val aac: Boolean = false, // remux over HLS: re-encode the audio
    /**
     * Remux only: the selected operation exists only in the copy-HLS
     * producer. Omitted by older servers, where progressive remux remains the
     * compatible default.
     */
    val requires_hls: Boolean = false,
    /**
     * Remux only: keep Dolby Vision signaling through the copy. Carried on a
     * copy session create so a subtitle selection can't quietly cost the
     * stream its DV layer — the server decided this, the client repeats it.
     */
    val preserve_dolby_vision: Boolean = false,
    /**
     * The audio stream index this plan carries, when the caller selected one.
     * It is **already applied** to [url] (`stream.mp4?audio=<index>`); it is
     * repeated here because the HLS transport takes it in the session-create
     * body instead of a query. Execute it as given — a client that re-derives
     * the index, or reuses a bare `/stream.mp4`, gets the server's language
     * default rather than the viewer's choice.
     */
    val audio: Long? = null,
)

/**
 * `DecisionResponse.selection` — the effective request-local choices, present
 * only when the request carried `audio=` or `subtitle=`. This is what lets the
 * detail screen price a pre-play subtitle *before* playback starts instead of
 * re-deriving burn-in policy from the codec.
 */
@Serializable
data class DecisionSelection(
    val audio_index: Long? = null,
    /** Null means Off — either the request's `-1`, or no track selected. */
    val subtitle_index: Long? = null,
    /**
     * The selected subtitle is bitmap data with no enabled overlay route, so
     * showing it costs a video re-encode. Text tracks stay false here and are
     * priced by [SubTrack.isNativeHls] instead.
     */
    val subtitle_requires_burn_in: Boolean = false,
    /**
     * The HDR guard refused that burn rather than replacing HDR with SDR, so
     * the current delivery was kept and the subtitle is *not* being shown.
     */
    val subtitle_burn_in_blocked_by_hdr: Boolean = false,
)

/**
 * `DecisionResponse.source` — what the file actually is. `height` is the one
 * the player owes back to the server whenever its own height is a *promise*
 * rather than a transcode rung (a burn, or Quality = Original): §3.2 of
 * docs/clients/CLIENTS-REMEDIATION-PLAN.md, and `hls.rs`'s "the source's own height
 * is the Original/forced-burn promise" escape from ladder snapping.
 */
@Serializable
data class SourceSummary(
    val container: String? = null,
    val video_codec: String? = null,
    val video_profile: String? = null,
    val width: Long? = null,
    val height: Long? = null,
    val bit_depth: Long? = null,
    val hdr: String? = null,
    val hdr_format: String? = null,
    val bitrate: Long? = null,
    val duration_ms: Long? = null,
    /** ffprobe rational, e.g. `24000/1001`; kept exact on the wire. */
    val frame_rate: String? = null,
)

/** HTTP-only provenance, never forwarded as worker execution authority. */
@Serializable
data class MeasuredCandidateOutput(
    val candidate_id: String,
    val recipe_digest: List<Int>,
    val route: String,
    val artifact_id: String,
    val output_identity: String,
    val qualification: String,
    val average_bps: Long,
    val peak_bps: Long,
) {
    fun matches(candidate: QualityCandidate): Boolean = candidate.hasValidIdentity &&
        candidate_id == candidate.id && recipe_digest == candidate.recipe_digest && route == candidate.route &&
        Regex("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").matches(artifact_id) &&
        Regex("[0-9a-f]{64}").matches(output_identity) && qualification == "complete_full_mux_rfc8216_v1" &&
        average_bps > 0 && peak_bps >= average_bps
}

internal fun measuredCandidatePeak(candidate: QualityCandidate, outputs: List<MeasuredCandidateOutput>): Long? {
    if (outputs.size > 64) return null
    val matched = outputs.filter { it.matches(candidate) }
    return matched.singleOrNull()?.peak_bps
}

/**
 * One advertised rung of the server's quality ladder (`transcode::Rung`), top
 * rung first and already filtered to what the source can feed — so the client's
 * quality menu stops hardcoding heights the source cannot reach.
 */
@Serializable
data class QualityCandidate(
    val id: String,
    val recipe_digest: List<Int>,
    val route: String,
    val width: Int,
    val height: Int,
    val target_height: Int,
    val average_bps: Long? = null,
    val peak_bps: Long? = null,
    val grade: String,
    val decoder_compatible: Boolean,
    val complete_cache: Boolean,
    val sustainable: Boolean,
    val planned_codec: String? = null,
    val processed_hdr10: Boolean = false,
) {
    val hasValidIdentity: Boolean
        get() {
            if (recipe_digest.size != 32 || recipe_digest.any { it !in 0..255 } || width !in 1..16384 ||
                height !in 1..16384 || target_height !in 0..16384 || route !in listOf("original", "remux", "encode") ||
                grade !in listOf("sdr", "hdr10") || processed_hdr10 &&
                (route != "encode" || planned_codec != "hevc")) return false
            val hash = java.security.MessageDigest.getInstance("SHA-256")
            hash.update("plurx:auto-quality-candidate:v1\u0000".toByteArray(Charsets.UTF_8))
            val expected = hash.digest(recipe_digest.map { it.toByte() }.toByteArray())
                .take(16).joinToString("") { "%02x".format(it.toInt() and 255) }
            return id == expected
        }
}

fun manualCatalogHeights(candidates: List<QualityCandidate>): List<Int> = candidates.filter {
    it.hasValidIdentity && it.decoder_compatible && it.route == "encode"
}.map { it.target_height }.distinct().sortedDescending()

@Serializable
data class Rung(
    val height: Int,
    val total_kbps: Int = 0,
    val peak_kbps: Int = 0,
)

@Serializable
data class Decision(
    val file_id: Long,
    val method: String,
    val play_url: String,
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
    val measured_candidate_outputs: List<MeasuredCandidateOutput> = emptyList(),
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
     * HDR10 or HDR10+. `"copied"` (the file's HDR10+ passes through unchanged),
     * `"carried"` (a re-encode kept the file's per-picture metadata),
     * `"generated"` (the server built HDR10+ from a Dolby Vision source) or
     * `"not_carried"` (an HDR10+ title delivered without it: static HDR10, or
     * an SDR tone map).
     *
     * **Absent means "no answer"**: an older server, a re-encode whose carriage
     * this node cannot know, or no HDR10+ involved at all; the badge then reads
     * exactly as it did before the field. A value this client does not know is
     * treated as absent, so read it through
     * [tv.plurx.app.data.Hdr10PlusDelivery]. Never a control input: playback
     * still branches on [delivered_dynamic_range].
     */
    val delivered_hdr10plus: String? = null,
    /**
     * A subtitle burned into an HDR10 **encode** on this server keeps HDR10.
     * False (an older server too) means a burn costs HDR.
     */
    val subtitle_burn_keeps_hdr10: Boolean = false,
    /** Enhancement carried by this direct delivery; session responses replace it. */
    val enhancement: kotlinx.serialization.json.JsonElement? = null,
    /** Direct play only: the file is sent unchanged (docs/API.md §9.7); read with [SentStream.fromJson]. */
    val sent_stream: kotlinx.serialization.json.JsonElement? = null,
)

/** `POST /files/{id}/picture`: [picture] is null for a file without video. */
@Serializable
data class PictureResponse(val file_id: Long? = null, val picture: Picture? = null)

/**
 * `picture` in `POST /files/{id}/picture`'s answer (docs/API.md §7.2): what plays on
 * this device now and what an enhancement would add. [state] stays a string so
 * a state a newer server sends renders as a row without a dot, never a failure.
 */
@Serializable
data class Picture(
    val now: String = "",
    val next: String? = null,
    /** `enhanced` · `upgrades_in_play` · `can_prepare` · `preparing` · `off_in_settings` · `none`. */
    val state: String = "none",
    /** `prepare` when the title scan the enhancement needs is not queued. */
    val action: String? = null,
    val setting: String? = null,
    val stages: List<PictureStage> = emptyList(),
)

/** One step of the Picture row's (or the player's) stage timeline. */
@Serializable
data class PictureStage(
    val id: String = "",
    val label: String = "",
    /** `done` · `current` · `todo`. */
    val state: String = "todo",
    val detail: String? = null,
    val job_id: String? = null,
)

/**
 * `GET /enhancement-work/{job_id}` (docs/API.md): the viewer-safe job view
 * behind View job. [admin] is null for a non-admin.
 */
@Serializable
data class EnhancementWork(
    val job_id: String,
    val title: String = "",
    /** `queued` · `running` · `cancelling` · and the terminal states. */
    val state: String = "",
    val item: EnhancementWorkItem = EnhancementWorkItem(),
    val file_id: Long? = null,
    val stages: List<EnhancementWorkStage> = emptyList(),
    val unlocks: String = "",
    val fallback: String = "",
    val admin: EnhancementWorkAdmin? = null,
)

@Serializable
data class EnhancementWorkItem(val id: Long = 0, val title: String = "")

@Serializable
data class EnhancementWorkStage(
    val id: String = "",
    val label: String = "",
    val state: String = "todo",
    val detail: String? = null,
    val at_ms: Long? = null,
)

@Serializable
data class EnhancementWorkAdmin(
    val node_id: String? = null,
    val last_error_code: String? = null,
    val cancellable: Boolean = false,
    val prioritizable: Boolean = false,
)

/** Body of `POST /files/{id}/enhancements/prepare`, which takes `{}`. */
@Serializable
class PrepareEnhancementsBody

data class EffectiveProcessingReport(
    val generation: String,
    val hdr10Enhanced: Boolean,
    val felContributed: Boolean,
    val appliedOperations: List<String>,
    val sdrProcessed: Boolean = false,
    /** Some, but not every, served frame applied creative trims. */
    val creativeTrimsPartial: Boolean = false,
    /** Server-written Dolby Vision metadata sub-row texts for this processed delivery. */
    val dvMetadata: DvMetadataTexts? = null,
    /** Server-written display-target sub-row texts for this processed delivery. */
    val displayTarget: DisplayTargetTexts? = null,
) {
    val mark: String get() = if (sdrProcessed) "SDR-E" else "HDR10-E"
    fun matches(active: String?, delivered: String?): Boolean = ((hdr10Enhanced && !sdrProcessed && delivered == "hdr10") || (!hdr10Enhanced && sdrProcessed && delivered == "sdr" && appliedOperations.contains("Bt709Gamma24Conversion") && appliedOperations.contains("DisplayTargetMapping:100"))) &&
        active == generation && tv.plurx.app.player.PlaybackControl.isUuid(generation) &&
        appliedOperations.isNotEmpty() && appliedOperations.size <= 16 &&
        appliedOperations.all { it.isNotEmpty() && it.length <= 64 }

    val detail: String get() {
        val names = mapOf("PolynomialReshape" to "RPU polynomial mapping", "MmrReshape" to "RPU MMR mapping",
            "RpuColorConversion" to "RPU color conversion", "TargetMapping" to "target mapping",
            "CreativeTrimApplication" to "creative trims")
        val metadata = appliedOperations.mapNotNull { names[it] }.joinToString(", ")
        val trims = if ("CreativeTrimApplication" in appliedOperations) "creative trims applied" else if (creativeTrimsPartial) "creative trims on some shots" else "L1 only"
        return "${if (sdrProcessed) "Dolby Vision–processed SDR (BT.709 gamma 2.4, $trims)" else "Dolby Vision–enhanced HDR10"} · FEL used: ${if (felContributed) "yes" else "no"}" +
            if (metadata.isEmpty()) "" else " · Applied: $metadata"
    }

    companion object {
        fun fromJson(value: kotlinx.serialization.json.JsonElement?): EffectiveProcessingReport? {
            val objectValue = value as? kotlinx.serialization.json.JsonObject ?: return null
            fun string(key: String): String? = (objectValue[key] as? kotlinx.serialization.json.JsonPrimitive)
                ?.takeIf { it.isString }?.content
            fun boolean(key: String): Boolean? = (objectValue[key] as? kotlinx.serialization.json.JsonPrimitive)
                ?.takeIf { !it.isString }?.content?.let { when (it) { "true" -> true; "false" -> false; else -> null } }
            val sdr = boolean("sdr_processed") ?: false
            val operations = objectValue["applied_operations"] as? kotlinx.serialization.json.JsonArray ?: return null
            val names = operations.map { item ->
                (item as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content ?: run {
                    val operation = item as? kotlinx.serialization.json.JsonObject ?: return null
                    val target = operation["DisplayTargetMapping"] as? kotlinx.serialization.json.JsonObject ?: return null
                    val nits = (target["nits"] as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { !it.isString }?.content?.toIntOrNull() ?: return null
                    if (operation.size != 1 || target.size != 1 || nits !in (if (sdr) listOf(100) else HdrDisplayPeak.entries.mapNotNull { it.nits })) return null
                    "DisplayTargetMapping:$nits"
                }
            }
            return EffectiveProcessingReport(string("generation") ?: return null, boolean("hdr10_enhanced") ?: return null,
                boolean("fel_contributed") ?: return null, names, sdr, boolean("creative_trims_partial") ?: false,
                DvMetadataTexts.fromJson(objectValue["dv_metadata"]), DisplayTargetTexts.fromJson(objectValue["display_target"]))
        }
    }
}

private fun jsonText(obj: kotlinx.serialization.json.JsonObject, key: String): String? =
    (obj[key] as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content

private fun jsonTextAt(element: kotlinx.serialization.json.JsonElement?, key: String): String? =
    (element as? kotlinx.serialization.json.JsonObject)?.let { jsonText(it, key) }

/** The `text` of each `dv_metadata` sub-row; the server wrote them, the client only shows them. */
data class DvMetadataTexts(val inFile: String?, val applied: String?, val leftForDisplay: String?) {
    companion object {
        fun fromJson(value: kotlinx.serialization.json.JsonElement?): DvMetadataTexts? {
            val obj = value as? kotlinx.serialization.json.JsonObject ?: return null
            return DvMetadataTexts(jsonTextAt(obj["in_file"], "text"), jsonTextAt(obj["applied"], "text"),
                jsonTextAt(obj["left_for_display"], "text"))
        }
    }
}

/** The server-written `display_target` texts of a processed delivery's report. */
data class DisplayTargetTexts(val reportedPeak: String?, val mappedFor: String?, val titlePeak: String?) {
    companion object {
        fun fromJson(value: kotlinx.serialization.json.JsonElement?): DisplayTargetTexts? {
            val obj = value as? kotlinx.serialization.json.JsonObject ?: return null
            return DisplayTargetTexts(jsonText(obj, "reported_peak_text"), jsonText(obj, "mapped_for_text"),
                jsonText(obj, "title_peak_text"))
        }
    }
}

/**
 * The `text` of each `hdr10plus` sub-row: what the delivered stream carries and
 * what the display does with it. The server wrote them; the client only shows them.
 */
data class Hdr10PlusTexts(val delivered: String?, val forDisplay: String?) {
    companion object {
        fun fromJson(value: kotlinx.serialization.json.JsonElement?): Hdr10PlusTexts? {
            val obj = value as? kotlinx.serialization.json.JsonObject ?: return null
            return Hdr10PlusTexts(jsonTextAt(obj["delivered"], "text"), jsonTextAt(obj["for_display"], "text"))
        }
    }
}

/** A Dolby Vision enhancement the server can name; its wire spelling is [name]. */
enum class EnhancementBadge { FEL, RPU, DYN }

data class EnhancementDetail(
    /** Null for a badge this client does not know; its sentence still stands. */
    val badge: EnhancementBadge?,
    val active: Boolean,
    val text: String,
)

/** The owner-authored explanation for a skipped optional enhancement upgrade. */
data class ProcessingSkip(val generation: String, val reason: String) {
    fun matches(current: String?): Boolean = generation == current && generation.isNotEmpty() &&
        reason.isNotBlank() && reason.codePointCount(0, reason.length) <= 512 && reason.none { it.isISOControl() }

    companion object {
        fun fromJson(value: kotlinx.serialization.json.JsonElement?): ProcessingSkip? {
            val obj = value as? kotlinx.serialization.json.JsonObject ?: return null
            fun text(key: String) = (obj[key] as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content
            return ProcessingSkip(text("generation") ?: return null, text("reason") ?: return null)
                .takeIf { it.matches(it.generation) }
        }
    }
}

/**
 * The control response's `enhancement_status` (docs/API.md §10): the stage of
 * a pending optional upgrade, for the player's one chip and its timeline.
 * Current generation only; a stage this client cannot render is dropped.
 */
data class EnhancementStatus(
    val generation: String,
    /** `first_frame` · `qualifying` · `preparing` · `declined`. */
    val stage: String,
    val reason: String?,
    val reasonCode: String?,
    val blocking: EnhancementBlocking?,
) {
    /** The word the chip carries, or null once the stage is not pending. */
    val chipWord: String?
        get() = when (stage) {
            "first_frame" -> "starting"
            "qualifying" -> "qualifying"
            "preparing" -> "preparing"
            else -> null
        }

    companion object {
        val STAGES = listOf("first_frame", "qualifying", "preparing", "declined")

        fun fromJson(value: kotlinx.serialization.json.JsonElement?, generation: String?): EnhancementStatus? {
            val obj = value as? kotlinx.serialization.json.JsonObject ?: return null
            fun text(o: kotlinx.serialization.json.JsonObject, key: String) =
                (o[key] as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content
            val own = text(obj, "generation")?.takeIf { it.isNotEmpty() } ?: return null
            if (generation.isNullOrEmpty() || own != generation) return null
            val stage = text(obj, "stage")?.takeIf { it in STAGES } ?: return null
            val reasonRaw = obj["reason"]
            val reason = if (reasonRaw == null || reasonRaw is kotlinx.serialization.json.JsonNull) null else {
                text(obj, "reason")?.takeIf { r ->
                    r.isNotBlank() && r.codePointCount(0, r.length) <= 512
                } ?: return null
            }
            val blockingObj = obj["blocking"] as? kotlinx.serialization.json.JsonObject
            val type = blockingObj?.let { text(it, "type") }
            val blocking = if (blockingObj != null && type in setOf("job", "slot_trial", "awaiting_first_frame")) {
                EnhancementBlocking(type!!, text(blockingObj, "kind"), text(blockingObj, "job_id"))
            } else null
            return EnhancementStatus(own, stage, reason, text(obj, "reason_code"), blocking)
        }
    }
}

/** What a pending upgrade waits on: a `job` (the title scan), a `slot_trial` or the first frame. */
data class EnhancementBlocking(val type: String, val kind: String?, val jobId: String?)

/**
 * The HLS create response's `enhancement`: what Dolby Vision enhancement the
 * delivered picture carries, computed once by the server
 * (`plurx_core::playback::enhancement`) so every client shows the same thing.
 *
 * Absent for a non-Dolby-Vision source or SDR. A badge name this client does
 * not know is dropped from [active] rather than failing the parse.
 */
data class PlaybackEnhancement(
    /** Badges for the active enhancements only, in display order. */
    val active: List<EnhancementBadge>,
    /** Every enhancement that applies, active or not, as one sentence each. */
    val details: List<EnhancementDetail>,
    /**
     * The badges of a processed HDR10 delivery are true only while the client
     * holds a current, generation-matching `effective_processing` report.
     */
    val requiresEffectiveProcessing: Boolean = false,
    /** Dolby Vision metadata texts of an unprocessed delivery; a processed one's ride its report. */
    val dvMetadata: DvMetadataTexts? = null,
) {
    fun explainingSkip(skip: ProcessingSkip?, generation: String?): PlaybackEnhancement {
        if (skip?.matches(generation) != true) return this
        return copy(details = details.map { detail ->
            if (!detail.active && detail.badge in listOf(EnhancementBadge.FEL, EnhancementBadge.RPU) &&
                detail.text.startsWith("${detail.badge}: not used"))
                detail.copy(text = "${detail.badge}: not used for this play — ${skip.reason}") else detail
        })
    }

    /**
     * This enhancement as it may be shown right now, or null when it must not
     * be: a processed delivery whose report is missing, stale or for another
     * generation shows neither pills nor the info row. A carried DYN (a
     * Profile 7 source the server converted or rebuilt as Profile 8.1; the
     * source's own Dolby Vision delivered unchanged has no active badge) also needs
     * a configured Dolby Vision codec and a Dolby Vision display verdict;
     * server-applied dynamic mapping remains governed by its processing report.
     */
    fun shown(
        report: EffectiveProcessingReport?,
        activeGeneration: String?,
        delivered: String?,
        rendered: String? = null,
        selectedCodecMime: String? = null,
    ): PlaybackEnhancement? {
        if (requiresEffectiveProcessing) {
            return takeIf { report?.matches(activeGeneration, delivered) == true }
        }
        // A server reports the bytes it sent. Do not award carried dynamic
        // metadata before Media3 initializes a Dolby Vision codec, or after
        // it chooses an HEVC alternate for the same Dolby Vision input Format.
        // The two vendor aliases are Media3's configured Dolby Vision MIME types.
        val nativeCodec = selectedCodecMime?.lowercase() in setOf(
            "video/dolby-vision", "video/hevcdv", "video/dv_hevc",
        )
        if (EnhancementBadge.DYN !in active ||
            (rendered == DynamicRange.DOLBY_VISION && nativeCodec)) return this
        val reason = if (selectedCodecMime == null) {
            "Dynamic metadata is carried by the stream; waiting for the player to initialize a Dolby Vision decoder."
        } else {
            "Dynamic metadata is carried by the stream but is not active in the player's current output."
        }
        return copy(
            active = active.filterNot { it == EnhancementBadge.DYN },
            details = details.map { detail ->
                if (detail.badge == EnhancementBadge.DYN) detail.copy(active = false, text = reason) else detail
            },
        )
    }

    companion object {
        fun fromJson(value: kotlinx.serialization.json.JsonElement?): PlaybackEnhancement? {
            val objectValue = value as? kotlinx.serialization.json.JsonObject ?: return null
            fun badge(element: kotlinx.serialization.json.JsonElement?): EnhancementBadge? =
                (element as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content
                    ?.let { name -> EnhancementBadge.entries.firstOrNull { it.name == name } }
            val active = (objectValue["active"] as? kotlinx.serialization.json.JsonArray)
                ?.mapNotNull(::badge)?.distinct().orEmpty()
            val details = (objectValue["details"] as? kotlinx.serialization.json.JsonArray)?.mapNotNull { item ->
                val detail = item as? kotlinx.serialization.json.JsonObject ?: return@mapNotNull null
                val text = (detail["text"] as? kotlinx.serialization.json.JsonPrimitive)
                    ?.takeIf { it.isString }?.content?.trim()?.takeIf { it.isNotEmpty() } ?: return@mapNotNull null
                val activeFlag = (detail["active"] as? kotlinx.serialization.json.JsonPrimitive)
                    ?.takeIf { !it.isString }?.content == "true"
                EnhancementDetail(badge(detail["badge"]), activeFlag, text)
            }.orEmpty()
            if (active.isEmpty() && details.isEmpty()) return null
            val requires = (objectValue["requires_effective_processing"] as? kotlinx.serialization.json.JsonPrimitive)
                ?.takeIf { !it.isString }?.content == "true"
            return PlaybackEnhancement(active, details, requires, DvMetadataTexts.fromJson(objectValue["dv_metadata"]))
        }
    }
}

@Serializable
data class HlsStart(
    /**
     * Raw `enhancement` object, read through [PlaybackEnhancement.fromJson]
     * so a malformed or newer shape can never fail the whole create response.
     */
    val enhancement: kotlinx.serialization.json.JsonElement? = null,
    /** Raw `hdr10plus` Playback info row, read through [Hdr10PlusTexts.fromJson]. */
    val hdr10plus: kotlinx.serialization.json.JsonElement? = null,
    val effective_processing: kotlinx.serialization.json.JsonElement? = null,
    /** Raw `delivered_audio` report, read through [DeliveredAudio.fromJson]. */
    val delivered_audio: kotlinx.serialization.json.JsonElement? = null,
    val session_id: String,
    val playlist_url: String,
    /**
     * The normalized height the server resolved for this session. The
     * authoritative answer a stall reopen reads to detect the floor.
     */
    val height: Int? = null,
    val duration_ms: Long? = null,
    val start_seconds: Double = 0.0,
    /**
     * Source timestamp represented by player-local time zero. Copy sessions
     * can begin at the keyframe preceding [start_seconds], so this optional
     * origin is the authoritative timeline anchor on newer servers.
     */
    val media_origin_ms: Long? = null,
    val encoder: String? = null,
    /**
     * The whole stream is already on disk (a pre-transcode cache hit), so it
     * behaves like direct play: `start_seconds` is 0 and the client seeks.
     * Defaults false because a server that omits it has no such cache to
     * promise — §5.5 consumes this.
     */
    val vod: Boolean = false,
    /** The rungs this source can feed, top first — §5.6's quality menu. */
    val ladder: List<Rung> = emptyList(),
    val quality_candidates: List<QualityCandidate> = emptyList(),
    val measured_candidate_outputs: List<MeasuredCandidateOutput> = emptyList(),
    val quality_candidate_id: String? = null,
    val display_aware_auto_protocol: String? = null,
    /**
     * What *this session* delivers, which overrides the decision's answer the
     * moment the session attaches: a burn or a manually-picked rung forces a
     * transcode the decision never promised. Null when the server could not
     * read the source mid-request — the client then keeps what it had.
     */
    val delivered_dynamic_range: String? = null,
    /**
     * This session's answer for the Dolby Vision profile, overriding the
     * decision's the moment the session attaches.
     *
     * Read together with [delivered_dynamic_range], never on its own: a
     * session that reports a range must CLEAR a decision's profile when it
     * omits this. That is not hypothetical — the legacy single-ffmpeg copy
     * path serves the HDR10 base for a title the decision said would be
     * converted, which is the *normal* first watch of a converting title,
     * before its fragment index exists. A stale profile there paints
     * "DV → DV P8" over HDR10.
     */
    val delivered_dolby_vision_profile: Int? = null,
    /**
     * This session's answer for [Decision.delivered_hdr10plus], overriding the
     * decision's the moment the session attaches. Read together with
     * [delivered_dynamic_range], like [delivered_dolby_vision_profile]: a
     * session that reports a range clears the decision's value when it omits
     * this one.
     */
    val delivered_hdr10plus: String? = null,
    /**
     * Where this session's playback-control exchange lives, and the exact
     * generation and owner epoch it addresses. Absent from an older server,
     * and absent from a session the server does not consider controllable —
     * either way the client simply does not report, which is the passive M2
     * behaviour rather than a failure.
     */
    val control: tv.plurx.app.player.ControlBootstrap? = null,
)

/** Live HLS telemetry shared by the web, Apple, and Android stats views. */
@Serializable
data class PlaybackSessionStatus(
    val active_encode_milli_realtime: Int? = null,
    val active_encode_age_ms: Long? = null,
    val active_encode_active_ms: Long? = null,
    val active_encode_segments: Int? = null,
    val active_encode_candidate_id: String? = null,
    val id: String,
    val file_id: Long? = null,
    val target_height: Long? = null,
    val encoder: String? = null,
    /** Explicit CPU tone-map input; `default` is policy, not source truth. */
    val tone_map_peak_nits: Long? = null,
    val tone_map_peak_source: String? = null,
    /** HDR input delivered as SDR on any server pipeline. Absent from older servers. */
    val tone_mapped: Boolean? = null,
    val speed: Double? = null,
    val recent_speed: Double? = null,
    val out_time_ms: Long? = null,
    val progress_idle_ms: Long? = null,
    val startup_state: String? = null,
    val startup_remaining_ms: Long? = null,
    val presentation_progress_seen: Boolean? = null,
    val produced_end_ms: Long? = null,
    val served_end_ms: Long? = null,
    val staged_bytes: Long? = null,
    val playlist_target_ms: Long? = null,
    val served_revision: Long? = null,
    val last_segment_advanced_idle_ms: Long? = null,
    val next_publication_in_ms: Long? = null,
    val publication_deadline_remaining_ms: Long? = null,
    val maintenance_state: String? = null,
    val rate_estimate_source: String? = null,
    val estimate_active_speed: Double? = null,
    val pause_grace_remaining_ms: Long? = null,
    val retirement_reason: String? = null,
    val advertised_bytes: Long? = null,
    val grace_bytes: Long? = null,
    val reserved_bytes: Long? = null,
    val live_bytes: Long? = null,
    val published_end_ms: Long? = null,
    val fetched_end_ms: Long? = null,
    val fetched_segment: Long? = null,
    val first_retained_segment: Long? = null,
    val playlist_shape: String? = null,
    val control_demand: String? = null,
    val reported_position_ms: Long? = null,
    val client_runway_ms: Long? = null,
    val render_state: String? = null,
    val server_ready_state: String? = null,
    val server_ready_anchor_ms: Long? = null,
    val server_ready_end_ms: Long? = null,
    val server_ready_seconds: Double? = null,
    val server_next_ready_start_ms: Long? = null,
    val server_next_ready_end_ms: Long? = null,
    val production_policy: String? = null,
    val production_ahead_seconds: Long? = null,
    val production_target_seconds: Long? = null,
    val producer_state: String? = null,
    /** VOD arm: the session holds an admitted place in the title store (docs/API.md §9.5). */
    val admitted: Boolean? = null,
    val ahead_seconds: Long? = null,
    val ahead_bytes: Long? = null,
    val hold_reason: String? = null,
    val resume_below_seconds: Long? = null,
    val resume_below_bytes: Long? = null,
    val delivered_bytes: Long? = null,
    val delivered_bps: Long? = null,
    val delivered_idle_ms: Long? = null,
    val http_wait_count: Long? = null,
    val http_wait_oldest_ms: Long? = null,
    val http_wait_segment: Long? = null,
    val status_generated_unix_ms: Long? = null,
    val readrate: Double? = null,
    val suspended: Boolean? = null,
    val suspend_count: Long? = null,
    val last_request: String? = null,
    val idle_seconds: Long? = null,
    /** What the server reports sending for this session (docs/API.md §9.7); read with [SentStream.fromJson]. */
    val sent_stream: kotlinx.serialization.json.JsonElement? = null,
)

/**
 * `GET /stream/{id}/status`: a progressive remux's own registry entry. Only its
 * description is read; it is keyed to the `stream=` id the player opened with.
 */
@Serializable
data class ProgressiveStreamStatus(
    val sent_stream: kotlinx.serialization.json.JsonElement? = null,
)

/**
 * Why a session is being reopened — typed so the server can tell a stall
 * downgrade from an ordinary seek. See docs/streaming/ADAPTIVE-QUALITY.md §"Native
 * stall-reopen server boundary".
 */
@Serializable
enum class ReopenReason {
    @kotlinx.serialization.SerialName("stall") Stall,
    @kotlinx.serialization.SerialName("link") Link,
    @kotlinx.serialization.SerialName("encode") Encode,
    @kotlinx.serialization.SerialName("decode") Decode,
    @kotlinx.serialization.SerialName("hold") Hold,
    @kotlinx.serialization.SerialName("authority") Authority,
    /** The audio output route changed and its canonical claim no longer matches the session's. Not a failure. */
    @kotlinx.serialization.SerialName("route") Route,
}

/**
 * Body for `POST /files/{id}/hls/sessions`. `height` stays null on purpose:
 * omitting it selects the server's Auto rung — the rung depends on which
 * encoder wins, and only the create response knows that. (`Net`'s Json has
 * `explicitNulls = false`, so nulls are genuinely absent on the wire.)
 */
@Serializable
data class MediaIntentSelection(
    val quality: tv.plurx.app.player.QualitySelection,
    val codec: tv.plurx.app.player.CodecPolicy,
    val dynamic_range: tv.plurx.app.player.DynamicRangePolicy,
    val audio_track: Int? = null,
    val audio_offset_ms: Long,
    val subtitles: tv.plurx.app.player.SubtitleSelection,
)

@Serializable
data class MediaIntentEnvelope(
    val lifetime_id: String,
    val recipe_revision: Long,
    val destination_revision: Long,
    val transport_revision: Long,
    val selection: MediaIntentSelection,
)

/**
 * Per-playback overrides of server settings. `retain_output = false` means this
 * playback queues no complete-output preparation and keeps no rolling output;
 * the field is only ever sent as false, and absent means "follow the server".
 */
@Serializable
data class SessionOverrides(val retain_output: Boolean? = null)

/** Body for `POST hls/{session}/retain-output`; off-only. */
@Serializable
// No default: the shared Json omits default values, and the server requires
// the field, so `{}` would be refused.
data class RetainOutputReq(val retain_output: Boolean)

@Serializable
@OptIn(ExperimentalSerializationApi::class)
data class CreateSessionReq(
    val intent: MediaIntentEnvelope? = null,
    /** Stable for one player instance; supersession is keyed by it. */
    val playback_id: String,
    /** Fresh per attempt: a replayed create recovers the same session. */
    val request_id: String? = null,
    /**
     * Where this start sits in the control ordering. A seek storm asks for a
     * session per destination; this orders those asks against the destination
     * the client has since settled on, so the server can refuse to produce one
     * the viewer already scrolled past. Null before the first exchange —
     * there is no earlier ask to be stale against, and absent means *do the
     * work*.
     */
    val control_sequence: Long? = null,
    val height: Int? = null,
    val start: Double? = null,
    val audio: Int? = null,
    /**
     * Draw a subtitle into the frames. Only for tracks with no text to send —
     * a bitmap (PGS/VobSub) or a styled one the server won't serve as WebVTT.
     */
    val subtitle_burn: Int? = null,
    /**
     * The viewer says image tracks are authored for HDR. Sent without a burn
     * too: the server can switch this playback to one later.
     */
    val subtitle_burn_pq: Boolean? = null,
    /**
     * Acknowledge that the plan selected before this request already delivers
     * SDR. This lets an HDR source keep its forced bitmap subtitle when the
     * base transcode was already tone-mapping; it is never sent for an HDR
     * delivery, where the server's anti-downgrade guard must still win.
     */
    val subtitle_burn_sdr: Boolean? = null,
    /**
     * Advertise the source's WebVTT-convertible tracks as HLS renditions in
     * the master playlist. Changes only HLS metadata, never the video recipe,
     * so it composes with `copy` — which is the entire point of §5.4.
     */
    val native_subtitles: Boolean? = null,
    /**
     * The initially selected native rendition: the **absolute** subtitle
     * stream index (`SubTrack.index`), not an ordinal among native tracks.
     * The server rejects a non-native index here with a 400.
     */
    val subtitle: Int? = null,
    /** Manual A/V correction for this playback only; positive delays audio. */
    val audio_offset_ms: Long? = null,
    val copy: Boolean? = null,
    val aac: Boolean? = null,
    /** With `copy`: the decision said this client can take the source's DV. */
    val preserve_dolby_vision: Boolean? = null,
    /** Per-title request for the HDR10 transcode rung selected by `/decision`. */
    val hdr10: Boolean? = null,
    /** The probe snapshot that produced `/decision`, repeated for server-side
     * plan derivation instead of trusting the DV/HDR echo above. */
    val caps: DeviceCaps? = null,
    /**
     * The session this one replaces — set only on a stall-driven reopen so
     * the server can step the resolved rung down. Omitted on ordinary seeks
     * and track switches.
     */
    val previous_session_id: String? = null,
    /**
     * Why this session replaces its predecessor. Typed cause so the server
     * distinguishes a stall downgrade from an ordinary restart. Omitted on
     * ordinary seeks and track switches.
     */
    val reopen_reason: ReopenReason? = null,
    /**
     * Explicit viewer mode. New clients send true for Auto and false for every
     * sticky manual/Original choice; null exists only for legacy decoding.
     */
    val quality_auto: Boolean? = null,
    /** Immutable film-addressed HLS is the only supported presentation. */
    @EncodeDefault(EncodeDefault.Mode.ALWAYS)
    val presentation: String = "vod",
    /** Media3's measured first-byte budget will replace the server default. */
    val block_budget_secs: Double? = null,
    /** Per-playback overrides; null unless the viewer turned a switch off. */
    val overrides: SessionOverrides? = null,
)

@Serializable
data class DecisionCapsReq(val caps: DeviceCaps)

@Serializable
data class ProgressReq(
    val position_ms: Long,
    val duration_ms: Long? = null,
    val recorded_at: Long? = null,
    @kotlinx.serialization.Transient private val deliveryMethod: String? = null,
) {
    // Its initializer depends on another field; default-value elision would
    // otherwise suppress every live method as equal to that same expression.
    // JSON explicitNulls=false still omits the offline replay's null method.
    @OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
    @kotlinx.serialization.EncodeDefault
    val method: String? = deliveryMethod.takeIf { recorded_at == null }
}

@Serializable
data class OfflineQualityOption(
    val height: Int,
    val label: String,
    val estimated_bytes: Long,
    val reserved_bytes: Long,
)

@Serializable
data class OfflineAudioOption(
    val index: Long,
    val codec: String,
    val channels: Int? = null,
    val language: String? = null,
    val title: String? = null,
    val default: Boolean = false,
)

@Serializable
data class OfflineSubtitleOption(
    val index: Long,
    val codec: String,
    val language: String? = null,
    val title: String? = null,
    val default: Boolean = false,
    val forced: Boolean = false,
    val offline_mode: String,
)

@Serializable
data class OfflineOptions(
    val file_id: Long,
    val qualities: List<OfflineQualityOption> = emptyList(),
    val audio: List<OfflineAudioOption> = emptyList(),
    val subtitles: List<OfflineSubtitleOption> = emptyList(),
    val recommended_audio_index: Long? = null,
    val recommended_subtitle_index: Long? = null,
)

@Serializable
data class CreateOfflinePackageReq(
    val request_id: String,
    val height: Int,
    val audio_index: Long? = null,
    val subtitle_index: Long? = null,
)

@Serializable
data class OfflinePackageOutput(
    val height: Int,
    val video_codec: String,
    val audio_codec: String,
    val dynamic_range: String,
    val subtitle_mode: String,
)

@Serializable
data class OfflinePackageFailure(val code: String, val message: String)

@Serializable
data class OfflinePackageStatus(
    val id: String,
    val state: String,
    val phase: String,
    val status_url: String,
    val progress: Double? = null,
    val bytes_ready: Long = 0,
    val estimated_bytes: Long,
    val actual_bytes: Long? = null,
    val duration_ms: Long? = null,
    val output: OfflinePackageOutput,
    val error: OfflinePackageFailure? = null,
)

@Serializable
data class OfflineLeaseReq(val token: String)

@Serializable
data class OfflineLease(
    val manifest_url: String,
    val expires_at: Long,
    val bytes: Long,
    val duration_ms: Long,
)

@Serializable
data class MutationResult(val ok: Boolean = true, val updated: Int = 0)

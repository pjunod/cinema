package tv.plurx.app.data

import kotlinx.serialization.Serializable
import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import java.util.UUID

@Serializable
enum class LibraryChannelVisibility {
    personal, shared,
}

@Serializable
enum class LibraryChannelOrdering {
    balanced_shuffle, release_order,
}

/** The server refuses a recipe with a field left out, so every one but an unset year is sent, whatever it holds. */
@OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)
@Serializable
data class LibraryChannelRecipe(
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val version: Int = 1,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val subject: JsonElement = JsonNull,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val library_ids: List<Long> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val kinds: List<String> = listOf("movie", "episode"),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val genres_any: List<String> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val tags_any: List<String> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val keywords_any: List<String> = emptyList(),
    val year_min: Int? = null,
    val year_max: Int? = null,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val include_item_ids: List<Long> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val include_show_ids: List<Long> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val exclude_item_ids: List<Long> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val exclude_show_ids: List<Long> = emptyList(),
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val ordering: LibraryChannelOrdering = LibraryChannelOrdering.balanced_shuffle,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val include_specials: Boolean = false,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val auto_refresh: Boolean = true,
    @EncodeDefault(EncodeDefault.Mode.ALWAYS) val match_all_in_scope: Boolean = false,
)

@Serializable
data class LibraryChannelOccurrence(val cycle: Long, val ordinal: Int)

@Serializable
data class LibraryChannelProgramme(
    val source: String,
    val channel_id: String,
    val generation_id: String,
    val cycle: Long,
    val ordinal: Int,
    val starts_at_ms: Long,
    val ends_at_ms: Long,
    val item_id: Long,
    val file_id: Long,
    val title: String,
) {
    val identity: String get() = "$channel_id:$generation_id:$cycle:$ordinal"
}

/** Every page of the server's guide for these channels between two instants. */
suspend fun PlurxApi.libraryChannelGuide(ids: List<String>, startMs: Long, endMs: Long): List<LibraryChannelProgramme> = buildList {
    // The server answers for twenty channels at a time.
    ids.chunked(20).forEach { group ->
        var cursor: String? = null
        do {
            val page = libraryChannelGuidePage(group.joinToString(","), startMs, endMs, cursor)
            if (!page.isSuccessful) error("Guide request failed (${page.code()})")
            addAll(page.body().orEmpty())
            cursor = page.headers()["X-Plurx-Next-Cursor"]
        } while (cursor != null)
    }
}.sortedBy { it.starts_at_ms }

@Serializable
data class LibraryChannel(
    val id: String,
    val owner_user_id: Long,
    val name: String,
    val description: String = "",
    val visibility: LibraryChannelVisibility = LibraryChannelVisibility.personal,
    val enabled: Boolean = false,
    val revision: Long,
    val recipe: LibraryChannelRecipe,
    val seed: List<Int> = emptyList(),
    val active_generation_id: String? = null,
    val active_epoch_ms: Long? = null,
    val pending_generation_id: String? = null,
    val pending_epoch_ms: Long? = null,
    /** `draft`, `queued`, `building`, `ready` or `failed`; absent from a server that does not say. */
    val build_state: String? = null,
    val favourite: Boolean = false,
    val created_at_ms: Long = 0,
    val updated_at_ms: Long = 0,
    val source: String? = null,
    val can_edit: Boolean = false,
    val can_delete: Boolean = false,
    val can_share: Boolean = false,
    val now: LibraryChannelProgramme? = null,
    val next: LibraryChannelProgramme? = null,
    val matching: SubjectMatchingSummary? = null,
)

@Serializable
data class LibraryChannelDefinition(
    val request_id: String = UUID.randomUUID().toString(),
    val name: String,
    val description: String,
    val visibility: LibraryChannelVisibility,
    val enabled: Boolean,
    val recipe: LibraryChannelRecipe,
    val preview_seed: String? = null,
)

@Serializable
data class LibraryChannelUpdate(
    val expected_revision: Long,
    val request_id: String = UUID.randomUUID().toString(),
    val name: String,
    val description: String,
    val visibility: LibraryChannelVisibility,
    val enabled: Boolean,
    val recipe: LibraryChannelRecipe,
    val preview_seed: String? = null,
)

@Serializable
data class LibraryChannelMutation(val channel: LibraryChannel, val build_state: String)

@Serializable
data class LibraryChannelPreviewRequest(
    val recipe: LibraryChannelRecipe,
    val limit: Int = 50,
    val preview_seed: String? = null,
)

@Serializable
data class LibraryChannelPreviewCandidate(
    val item_id: Long,
    val file_id: Long,
    val title: String,
    val duration_ms: Long,
)

@Serializable
data class LibraryChannelMatch(
    val candidate: LibraryChannelPreviewCandidate,
    val reasons: List<String> = emptyList(),
)

@Serializable
data class LibraryChannelPreviewEntry(
    val ordinal: Int,
    val item_id: Long,
    val file_id: Long,
    val duration_ms: Long,
)

@Serializable
data class LibraryChannelPreview(
    val eligible_count: Int,
    val unique_duration_ms: Long,
    val repeat_description: String,
    val content_digest: String,
    val matches: List<LibraryChannelMatch> = emptyList(),
    val first_ten: List<LibraryChannelPreviewEntry> = emptyList(),
    val preview_seed: String,
    val excluded_count: Int = 0,
)

@Serializable
data class LibraryChannelFavourite(val favourite: Boolean)

@Serializable
data class LibraryChannelRebuild(
    val expected_revision: Long,
    val request_id: String = UUID.randomUUID().toString(),
    val activation: String,
    val reshuffle: Boolean = false,
)

@Serializable
data class LibraryChannelBuild(
    val matching: SubjectMatchingSummary? = null,    val state: String,
    val active_generation_id: String? = null,
    val pending_generation_id: String? = null,
    val pending_activation_ms: Long? = null,
)

@Serializable
data class LibraryChannelCapabilities(
    val join_schedule: Boolean,
    val watch_from_start: Boolean,
    val seek_while_following: Boolean,
    val record: Boolean,
)

@Serializable
data class LibraryChannelResolved(
    val source: String,
    val channel_id: String,
    val definition_revision: Long,
    val generation_id: String,
    val occurrence: LibraryChannelOccurrence,
    val server_now_ms: Long,
    val starts_at_ms: Long,
    val ends_at_ms: Long,
    val item_id: Long,
    val file_id: Long,
    val position_ms: Long,
    val capabilities: LibraryChannelCapabilities,
)

@Serializable
data class LibraryChannelSessionRequest(
    val generation_id: String,
    val occurrence: LibraryChannelOccurrence,
    val tune_sequence: Long,
    val playback: CreateSessionReq,
)

@Serializable
data class LibraryChannelPurpose(
    val channel_id: String,
    val generation_id: String,
    val cycle: Long,
    val ordinal: Int,
    val tune_sequence: Long,
    val starts_at_ms: Long,
    val ends_at_ms: Long,
)

@Serializable
data class LibraryChannelSession(val playback: HlsStart, val library_channel: LibraryChannelPurpose)

@Serializable
data class DeveloperRequirement(
    val id: String,
    val title: String,
    val status: String,
    val evidence: String,
)

@Serializable
data class DeveloperEnableItem(
    val id: String,
    val title: String,
    val enabled: Boolean? = null,
    val setting: String? = null,
    val requirements: List<DeveloperRequirement> = emptyList(),
)

@Serializable
data class DeveloperReadiness(val items: List<DeveloperEnableItem> = emptyList())

@Serializable
data class SubjectMatchingSummary(val job_id: String, val state: String)

@Serializable
data class SubjectPreviewRequest(val recipe: LibraryChannelRecipe, val request_id: String = UUID.randomUUID().toString(), val preview_seed: String? = null)
@Serializable
data class SubjectPreviewRow(val item_id: String, val title: String, val verdict: String, val reason: String)
@Serializable
data class SubjectPreview(val job_id: String, val state: String, val total: Int, val processed: Int, val matched: Int, val uncertain: Int, val complete: Boolean, val error: String? = null, val rows: List<SubjectPreviewRow> = emptyList(), val next_cursor: String? = null, val preview_seed: String)

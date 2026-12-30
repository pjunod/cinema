package tv.plurx.app.data

import kotlinx.serialization.Serializable

@Serializable
internal data class SharedLibraryIdentity(val import_id: String, val server_id: String, val catalogue_epoch: String, val library_id: String) {
    val id get() = listOf(import_id, server_id, catalogue_epoch, library_id).joinToString("|")
    val sourceId get() = listOf(import_id, server_id, catalogue_epoch).joinToString("|")
    fun reference(item: String) = SharedPlaybackReference(import_id, server_id, catalogue_epoch, library_id, item)
    fun validate() = reference("0").validate()
    fun contains(reference: SharedPlaybackReference) = this.reference(reference.item_id) == reference
}
/** The library this title is in. */
internal val SharedPlaybackReference.library get() = SharedLibraryIdentity(import_id, server_id, catalogue_epoch, library_id)
@Serializable
internal data class SharedLibraryAssignment(val import_id: String, val server_id: String, val catalogue_epoch: String,
    val library_id: String, val source_name: String, val availability: String) {
    val identity get() = SharedLibraryIdentity(import_id, server_id, catalogue_epoch, library_id)
    val id get() = identity.id
}
/** A shared Plex server whose viewer must first link a Plex account it is shared with (T4c): its rows say
 *  `account_link_required`, nothing of it is read, and the viewer is told where to link. */
internal object SharedPlexAccountLink {
    const val AVAILABILITY = "account_link_required"
    const val MESSAGE = "To watch from this Plex server, link a Plex account it is shared with under Settings → Account in the Cinema web app."
    /** The assignments a Source group may read, and whether any of them waits for a link. */
    fun split(assignments: List<SharedLibraryAssignment>): Pair<List<SharedLibraryAssignment>, Boolean> {
        val readable = assignments.filter { it.availability != AVAILABILITY }
        return readable to (readable.size != assignments.size)
    }
}
@Serializable
internal data class SharedLibraryMetadata(val library_id: String, val name: String, val kind: String, val anime: Boolean)
internal data class SharedLibraryRow(val identity: SharedLibraryIdentity, val name: String, val sourceName: String, val kind: String)
/** `sort` of a Shared root list. A Source without browse v2 answers in title order. */
internal enum class SharedSort(val wire: String) { TITLE("title"), ADDED("added"), YEAR("year"), RESOLUTION("resolution") }
/**
 * `show` of a Shared root list, filtered by this server's own history.
 * [isWatchList] replies are newest first, at most 200, with no cursor,
 * counters or total, and an empty `sorts`.
 */
internal enum class SharedShow(val wire: String) {
    ALL("all"), UNWATCHED("unwatched"), INPROGRESS("inprogress"), WATCHED("watched");
    val isWatchList get() = this == INPROGRESS || this == WATCHED
}
/** A list row's history: movies and episodes this viewer has history for, on list pages only. */
@Serializable
internal data class SharedListWatch(val position_ms: Long, val duration_ms: Long? = null, val watched: Boolean)
/** Item detail only, and only when the Source supplies it. */
@Serializable
internal data class SharedItemPresentation(val runtime_ms: Long? = null, val air_date: String? = null, val tmdb_id: String? = null,
    val imdb_id: String? = null, val ratings: List<Rating> = emptyList())
@Serializable
internal data class SharedLibraryItem(val source: String, val reference: SharedPlaybackReference, val parent: SharedPlaybackReference? = null,
    val title: String, val kind: String, val year: Int? = null, val overview: String? = null, val genres: List<String> = emptyList(),
    val season_number: Int? = null, val episode_number: Int? = null,
    /** An episode's series, on Continue Watching and item detail only; absent when that server cannot say. */
    val show_title: String? = null,
    val art: List<SharedArtworkDescriptor>? = null, val poster_url: String? = null, val backdrop_url: String? = null,
    /** Every item of a current server; absent from older ones. */
    val sort_title: String? = null,
    /** Best stored file height, 1..65535: root-list movies from a browse v2 Source only. */
    val resolution: Int? = null,
    val watch: SharedListWatch? = null,
    val presentation: SharedItemPresentation? = null,
    @kotlinx.serialization.Transient val artworkSubject: SharedArtworkSubject? = null) {
    val id get() = listOf(reference.import_id, reference.server_id, reference.catalogue_epoch, reference.library_id, reference.item_id).joinToString("|")
    /** The server's word for a series is "show". */
    val hasChildren get() = kind in setOf("show", "series", "season", "album", "artist", "collection")
    fun validate(library: SharedLibraryIdentity) {
        reference.validate(); require(source == "shared" && library.contains(reference) && title.toByteArray().size <= 512 && genres.size <= 64)
        parent?.let { it.validate(); require(library.contains(it)) }
        require((sort_title?.toByteArray()?.size ?: 0) <= 512 && resolution?.let { it in 1..65535 } != false)
        watch?.let { require(it.position_ms >= 0 && (it.duration_ms == null || it.duration_ms >= 0)) }
        require((presentation?.ratings?.size ?: 0) <= 4)
        SharedArtworkDescriptor.validate(art, poster_url, backdrop_url, reference)
    }
}
@Serializable
internal data class SharedLibraryPage(val items: List<SharedLibraryItem>, val next_cursor: String? = null,
    /** The three counters are absent only from watched and in-progress lists. */
    val catalogue_revision: Long? = null, val scope_generation: Long? = null, val catalogue_generation: Long? = null,
    /** Titles matching `q`: first root page of a browse v2 Source with `show=all` only. */
    val total: Long? = null,
    /** Orders on offer: first root page only (`["title"]` without browse v2), empty on watch lists. */
    val sorts: List<String>? = null) {
    fun validate(library: SharedLibraryIdentity, show: SharedShow = SharedShow.ALL) {
        require(items.size <= 200 && (next_cursor?.toByteArray()?.size ?: 0) <= 4096)
        val counters = listOf(catalogue_revision, scope_generation, catalogue_generation)
        if (show.isWatchList) require(next_cursor == null) else require(counters.none { it == null })
        require(counters.all { it == null || it >= 0 })
        require((total == null || total >= 0) && (sorts?.size ?: 0) <= 16)
        items.forEach { it.validate(library) }
    }
}
@Serializable
internal data class SharedLibraryFile(val file_id: String, val revision: String, val reference: SharedPlaybackFileReference,
    val size: String, val duration_ms: Long? = null, val container: String? = null, val video_codec: String? = null,
    val width: Int? = null, val height: Int? = null, val file_base: String? = null,
    val video_codec_tag: String? = null, val video_profile: String? = null, val field_order: String? = null,
    val bit_depth: Int? = null, val hdr: String? = null, val hdr_format: String? = null, val bitrate: Long? = null,
    val max_cll: Long? = null, val max_fall: Long? = null, val mastering_max_luminance: Long? = null,
    val luminance_source: String? = null,
    /** Labels only: the Source alone routes a Shared file. */
    val dolby_vision: SharedDolbyVision? = null,
    val audio_offset_ms: Long? = null, val probed: Boolean? = null,
    val audio_streams: List<AudioStream> = emptyList(), val subtitle_streams: List<SubtitleStream> = emptyList(),
    val chapters: List<BookChapter> = emptyList(), val skip_regions: List<SharedSkipRegion> = emptyList())
@Serializable
internal data class SharedDolbyVision(val profile: Int? = null, val level: Int? = null, val bl_compat_id: Int? = null,
    val el_present: Boolean? = null, val rpu_present: Boolean? = null)
@Serializable
internal data class SharedSkipRegion(val kind: String, val start_ms: Long, val end_ms: Long)
@Serializable
internal data class SharedLibraryWatch(val position_ms: Long, val duration_ms: Long? = null, val watched: Boolean,
    val sequence: Long, val updated_at_ms: Long)
@Serializable
internal data class SharedLibraryDetail(val item: SharedLibraryItem, val files: List<SharedLibraryFile>,
    val watch: SharedLibraryWatch? = null, val delivery_status: String, val lifecycle_generation: Long? = null) {
    fun validate(expected: SharedPlaybackReference) {
        val library = SharedLibraryIdentity(expected.import_id, expected.server_id, expected.catalogue_epoch, expected.library_id)
        item.validate(library)
        require(item.reference == expected && files.size <= 64 && files.map { it.file_id }.toSet().size == files.size)
        files.forEach {
            require(PlaybackFileContext.canonicalId(it.file_id) && PlaybackFileContext.canonicalId(it.size) && Regex("[0-9a-f]{64}").matches(it.revision))
            require(it.reference.item == expected && it.reference.file_id == it.file_id && it.reference.revision == it.revision)
            require(it.audio_streams.size <= 64 && it.subtitle_streams.size <= 128 && it.chapters.size <= 1024 && it.skip_regions.size <= 32)
        }
        watch?.let { require(it.position_ms >= 0 && it.sequence >= 0 && it.updated_at_ms >= 0 && (it.duration_ms == null || it.duration_ms >= 0)) }
    }
}

/** Readiness has no input into selection or Save availability. */
internal data class SharedSharingDraft(val enabled: Boolean = false, val revision: Long = 0) {
    fun choose(value: Boolean) = copy(enabled = value, revision = revision + 1)
    fun received(value: Boolean, requestedAt: Long) = if (revision == requestedAt) copy(enabled = value) else this
}
internal data class SharedBrowseAccumulator(val items: List<SharedLibraryItem> = emptyList(), val nextCursor: String? = null,
    private val seen: Set<String> = emptySet(),
    /** The order and filter the held cursor belongs to; null before the first page. */
    private val query: Pair<SharedSort, SharedShow>? = null,
    /** From the first page; later pages do not repeat them. */
    val total: Long? = null, val sorts: List<String>? = null) {
    /** The held cursor, or null when [sort] or [show] is not what produced it. */
    fun cursorFor(sort: SharedSort, show: SharedShow): String? = nextCursor.takeIf { query == sort to show }
    fun append(page: SharedLibraryPage, requestedCursor: String?, library: SharedLibraryIdentity,
        sort: SharedSort = SharedSort.TITLE, show: SharedShow = SharedShow.ALL): SharedBrowseAccumulator {
        page.validate(library, show)
        require(query == null || query == sort to show)
        require(requestedCursor == nextCursor && (page.next_cursor == null || page.next_cursor != requestedCursor))
        val keys = seen.toMutableSet()
        val additions = page.items.filter { keys.add(it.id) }
        return SharedBrowseAccumulator(items + additions, page.next_cursor, keys, sort to show,
            if (query == null) page.total else total, if (query == null) page.sorts else sorts)
    }
}


@Serializable
internal data class SharedContinueGroup(val import_id: String, val server_id: String, val catalogue_epoch: String, val source_name: String, val count: Int) {
    val id get() = listOf(import_id, server_id, catalogue_epoch).joinToString("|")
    fun validate() {
        SharedLibraryIdentity(import_id, server_id, catalogue_epoch, "0").validate()
        require(count in 0..200 && source_name.toByteArray().size <= 512)
    }
}
@Serializable
internal data class SharedContinueEntry(val item: SharedLibraryItem, val watch: SharedLibraryWatch)
@Serializable
internal data class SharedContinueItems(val import_id: String, val server_id: String, val catalogue_epoch: String, val source_name: String,
    val count: Int, val availability: String, val items: List<SharedContinueEntry>) {
    fun validate(group: SharedContinueGroup, assigned: List<SharedLibraryAssignment>) {
        require(listOf(import_id, server_id, catalogue_epoch).joinToString("|") == group.id)
        require(count in 0..200 && items.size <= count && items.map { it.item.reference }.toSet().size == items.size)
        require(availability in setOf("online", "unavailable", "busy") && (availability == "online" || items.isEmpty()))
        items.forEach { entry ->
            val assignment = requireNotNull(assigned.firstOrNull { it.identity.contains(entry.item.reference) })
            entry.item.validate(assignment.identity)
            val watch = entry.watch
            require(!watch.watched && watch.position_ms in 0..9_007_199_254_740_991L && watch.sequence in 0..9_007_199_254_740_991L && watch.updated_at_ms >= 0)
            require(watch.duration_ms?.let { it in 0..9_007_199_254_740_991L } != false)
        }
    }
}

package tv.plurx.app.data

import java.io.IOException
import java.nio.ByteBuffer
import java.security.MessageDigest

/*
 * Titles from another server as [Item]s, so that Encore draws them with the
 * components it draws this server's titles with.
 *
 * Their ids are negative and this server's are positive, so an id alone says
 * which kind it is. A negative id is only a name inside this app: nothing may
 * send it to a server. What acts on a shared title uses [SharedLink.reference]
 * with [SharedLibraryClient]; everything else calls [SharedItems.requireLocal]
 * or reads [capabilities] first.
 */

/**
 * What a shared [Item] is on the server it comes from. [Item.shared] is set
 * exactly when the item's id is negative.
 *
 * Two reads of one title are not equal: each signs the picture addresses
 * again, and a list that was refreshed must take the new ones.
 */
class SharedLink internal constructor(
    internal val reference: SharedPlaybackReference,
    /** For "From Juniper": never empty, and never an id. */
    val serverName: String,
    /** Null for a title known only as another's season or show. */
    internal val artwork: SharedArtworkSubject?,
    internal val dynamicRange: String? = null,
) {
    internal val library get() = reference.library

    override fun equals(other: Any?) = other is SharedLink && other.reference == reference && other.serverName == serverName && other.artwork === artwork
    override fun hashCode() = 31 * reference.hashCode() + serverName.hashCode()
    override fun toString() = "SharedLink($reference, $serverName)"
}

/** The words for a server that sent no name. */
internal fun sharedServerName(sent: String): String = sent.trim().ifEmpty { "Another server" }

/**
 * The way back from a shared item's id to its title, for a route or anything
 * else that holds only the id.
 *
 * An id is worked out from the reference, so it is the same in every session
 * and after the process has died, and two titles never trade ids. What the
 * registry holds lasts for one sign-in: it is emptied when the account or the
 * server changes, and an answer read under an earlier sign-in is refused, not
 * added. It is in memory only.
 *
 * So [link] is null after process death, and after a change of account, until
 * something maps that title again. A page restored with such an id knows
 * nothing about its title, not even its server's name; if a list then loads
 * the title, the same id finds it. [link] is not observable: read it again to
 * notice that.
 */
internal object SharedItems {
    private class Entry(val link: SharedLink, val card: Item?)

    private val lock = Any()
    private var owner: Session.PlaybackAuthorization? = null
    private val entries = HashMap<Long, Entry>()

    init {
        // Nothing of an account stays in memory after it. Reads check the
        // owner too, so none depends on when this runs.
        Session.observeAuthorizationChanges { synchronized(lock) { current() } }
    }

    /** Whether [id] names a shared title, known here or not. */
    fun isShared(id: Long): Boolean = id < 0

    /** The id of the title at [reference]. Asking for it does not make it known to [link]. */
    fun id(reference: SharedPlaybackReference): Long = reference.run { negativeId("item", import_id, server_id, catalogue_epoch, library_id, item_id) }

    /** The id of one of that title's files. The file itself is [MediaFileDto.sharedFile]. */
    fun fileId(reference: SharedPlaybackReference, file: String): Long =
        reference.run { negativeId("file", import_id, server_id, catalogue_epoch, library_id, item_id, file) }

    /** The title behind a shared id, or null when this sign-in has not met it (see above). */
    fun link(id: Long): SharedLink? = synchronized(lock) { current()[id]?.link }

    /** The item last drawn for a shared id: what a title page shows before, or without, its server's answer. */
    fun card(id: Long): Item? = synchronized(lock) { current()[id]?.card }

    /** For anything that is about to name [id] to this server. */
    fun requireLocal(id: Long): Long {
        require(!isShared(id)) { REFUSAL }
        return id
    }

    /** [requireLocal], as the failure a network call may throw. */
    fun requireLocalPath(path: String) {
        if (sharedIdPath.containsMatchIn(path)) throw IOException(REFUSAL)
    }

    /** Remember [card], and the title it belongs to, for the sign-in its artwork was read under. */
    internal fun remember(card: Item, parent: SharedLink?) {
        val link = requireNotNull(card.shared)
        val artwork = requireNotNull(link.artwork) { "A shared title comes from the signed-in client" }
        synchronized(lock) {
            val known = current()
            require(artwork.generation == owner?.generation && !owner?.token.isNullOrEmpty()) { "The account changed" }
            check(known[card.id].let { it == null || it.link.reference == link.reference })
            // A season's list does not name the series: the card keeps what it knew.
            val show = card.show_title ?: known[card.id]?.card?.show_title
            known[card.id] = Entry(link, card.copy(show_title = show))
            parent?.let { known.putIfAbsent(id(it.reference), Entry(it, null)) }
        }
    }

    /** Caller holds [lock]. The entries of the sign-in now in force. */
    private fun current(): HashMap<Long, Entry> {
        val now = Session.playbackAuthorization()
        if (owner != now) { entries.clear(); owner = now }
        return entries
    }

    /** 62 bits of a digest: far too many for two titles to meet, and safe to negate. */
    private fun negativeId(vararg parts: String): Long {
        val digest = MessageDigest.getInstance("SHA-256").digest(parts.joinToString("|").toByteArray())
        return -(ByteBuffer.wrap(digest).long ushr 2) - 1
    }

    private const val REFUSAL = "This title is on another server."
    private val sharedIdPath = Regex("^/api/v1/(items|files|binge/shows|binge/episodes)/-[0-9]")
}

/**
 * What a title page may offer for an item. This server's titles have all of
 * it; each is still subject to the title's kind, as it always was.
 */
internal data class ItemCapabilities(
    /** The viewer's Watchlist and Favorites, and the scores that are read with them. */
    val lists: Boolean,
    val tags: Boolean,
    val download: Boolean,
    val makeChannel: Boolean,
    val binge: Boolean,
    /** The File details panel, which asks this server about the file. */
    val fileDetails: Boolean,
    /** Shared: movies and episodes only; the server refuses a whole show or season. */
    val markWatched: Boolean,
)

internal val Item.capabilities: ItemCapabilities
    get() {
        val local = shared == null
        return ItemCapabilities(
            lists = local, tags = local, download = local, makeChannel = local, binge = local, fileDetails = local,
            markWatched = local || kind == "movie" || kind == "episode",
        )
    }

// ---- what the shared routes answer, as items ----

/** Whole seconds, as [Watch.updated_at] is. */
private fun SharedLibraryWatch.asWatch() = Watch(position_ms, duration_ms, watched, updated_at_ms / 1000)

/**
 * This title as an item, known to [SharedItems] from here on. [serverName] is
 * `source_name` as it was sent.
 *
 * `poster` and `backdrop` stay null: the pictures are [SharedLink.artwork],
 * drawn by `ItemArtwork`. A title from an older server, a season, or a row of
 * Continue Watching has no `resolution`, and that is not guessed.
 *
 * Throws when the account changed after the title was read.
 */
internal fun SharedLibraryItem.asItem(
    serverName: String,
    watch: Watch? = this.watch?.let { Watch(it.position_ms, it.duration_ms, it.watched) },
): Item {
    val name = sharedServerName(serverName)
    val above = parent?.let { SharedLink(it, name, artwork = null) }
    return Item(
        id = SharedItems.id(reference),
        kind = if (kind == "series") "show" else kind,
        parent_id = above?.let { SharedItems.id(it.reference) },
        title = title,
        sort_title = sort_title,
        year = year,
        overview = overview,
        season_number = season_number,
        episode_number = episode_number,
        show_title = show_title?.takeIf { it.isNotBlank() },
        air_date = presentation?.air_date,
        tags = genres,
        runtime_ms = presentation?.runtime_ms,
        resolution = resolution?.toLong(),
        watch = watch,
        shared = SharedLink(reference, name, artworkSubject, dynamic_range),
    ).also { SharedItems.remember(it, above) }
}

/** A row of Continue Watching, with where it was left and when. */
internal fun SharedContinueEntry.asItem(serverName: String): Item = item.asItem(serverName, watch.asWatch())

/**
 * A title page's answer. [children] and [ancestors] (the show, then the
 * season) are read apart and already mapped. The rest of the answer, such as
 * whether playback can start (`delivery_status`), has no place in an
 * [ItemDetail]: a page that needs it keeps the answer as well.
 */
internal fun SharedLibraryDetail.asItemDetail(
    serverName: String,
    children: List<Item> = emptyList(),
    ancestors: List<Item> = emptyList(),
) = ItemDetail(
    item = item.asItem(serverName, watch?.asWatch()),
    files = files.map { it.asFile() },
    children = children,
    ancestors = ancestors,
)

/**
 * A file as the pages and the track panel read it. The other server sends no
 * default track and no object audio, so neither is claimed; and no file name,
 * so [MediaFileDto.filename] is empty. `available` is whether it can be asked
 * to play at all.
 */
internal fun SharedLibraryFile.asFile() = MediaFileDto(
    id = SharedItems.fileId(reference.item, file_id),
    filename = "",
    size = size.toLong(),
    duration_ms = duration_ms,
    container = container,
    video_codec = video_codec,
    video_profile = video_profile,
    width = width?.toLong(),
    height = height?.toLong(),
    bit_depth = bit_depth?.toLong(),
    hdr = hdr,
    hdr_format = hdr_format,
    dv_profile = dolby_vision?.profile,
    dv_level = dolby_vision?.level,
    dv_bl_compat_id = dolby_vision?.bl_compat_id,
    dv_el_present = dolby_vision?.el_present,
    bitrate = bitrate,
    audio_streams = audio_streams.map { it.copy(default = false, object_audio = null) },
    subtitle_streams = subtitle_streams.map { it.copy(default = false) },
    chapters = chapters,
    available = file_base != null,
    probed = probed ?: true,
    sharedFile = SharedFileLink(reference),
)

/** The file on the server it comes from: what a shared start is given in place of [MediaFileDto.id]. */
class SharedFileLink internal constructor(internal val reference: SharedPlaybackFileReference) {
    override fun equals(other: Any?) = other is SharedFileLink && other.reference == reference
    override fun hashCode() = reference.hashCode()
    override fun toString() = "SharedFileLink($reference)"
}

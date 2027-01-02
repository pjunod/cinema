package tv.plurx.app.data

import kotlinx.serialization.Serializable

/*
 * The Home layout the server keeps for each person
 * (docs/features/HOME-LIBRARY-PLACEMENT.md): what Home draws
 * (`GET home/rows`), and what Customize Home edits (`home/layout`).
 * Shared library ids are opaque strings and are never read as numbers.
 */

/** The key of the one Shortcuts row. */
const val SHORTCUTS_KEY = "shortcuts"

fun libraryKey(id: Long): String = "library:$id"
fun sharedKey(importId: String, libraryId: String): String = "shared:$importId:$libraryId"
fun localLibraryId(key: String): Long? = key.takeIf { it.startsWith("library:") }?.substringAfter(':')?.toLongOrNull()
fun isSharedKey(key: String): Boolean = key.startsWith("shared:")

private fun rowKeyId(key: String): Long? = key.takeIf { it.startsWith("row:") }?.substringAfter(':')?.toLongOrNull()
private fun isLibraryKey(key: String): Boolean = key.startsWith("library:") || isSharedKey(key)

// ---- what Home draws ----

/** One entry of `home/rows`' `layout`. Library ids are read from [key]. */
@Serializable
data class HomeLayoutEntry(
    val key: String,
    val kind: String = "builtin",
    val row_id: Long? = null,
    val source_name: String? = null,
)

/** One tile of the Shortcuts row, as `home/rows` sends it. */
@Serializable
data class HomeShortcut(
    val key: String,
    val kind: String = "",
    val row_id: Long? = null,
    val title: String? = null,
    val source_name: String? = null,
)

@Serializable
data class HomeRow(
    val title: String = "",
    val total: Int = 0,
    val items: List<Item> = emptyList(),
)

/** `GET home/rows`. */
@Serializable
data class HomeRows(
    val layout: List<HomeLayoutEntry> = emptyList(),
    val shortcuts: List<HomeShortcut> = emptyList(),
    val rows: Map<String, HomeRow> = emptyMap(),
)

/** `GET home/previews`: every library's newest, in one read. */
@Serializable
data class HomePreviews(val libraries: List<HomeLibraryPreview> = emptyList())

@Serializable
data class HomeLibraryPreview(val library: Library, val items: List<Item> = emptyList(), val total: Int = 0)

/** One Home section, in drawing order. */
sealed interface HomeSection {
    val key: String

    data class BuiltIn(override val key: String) : HomeSection
    data class CustomRow(val id: Long, val row: HomeRow) : HomeSection {
        override val key: String get() = "row:$id"
    }
    data class LibraryRow(val libraryId: Long) : HomeSection {
        override val key: String get() = libraryKey(libraryId)
    }
    data class SharedRow(override val key: String) : HomeSection
    data class Shortcuts(val tiles: List<HomeShortcut>) : HomeSection {
        override val key: String get() = SHORTCUTS_KEY
    }
}

/**
 * The built-ins the app draws, in the server's order.
 * `binging` (the binge plans rail) draws nothing without a plan or invitation.
 */
val DEFAULT_HOME_BUILTINS = listOf(
    "continue_watching", "next_up", "binging", "watchlist", "favorites", "recently_added",
)

/**
 * The Home sections to draw. With no `home/rows` answer yet, only the
 * built-ins: which libraries are rows is not known. When the request [failed]
 * (404, error) this is the standard Home: the built-ins, then each of
 * [libraries] as a row. Otherwise the reader's `layout` decides: anything the app does not
 * draw (`coming_soon`, unknown keys, and the legacy `libraries` entry kept for
 * older apps) is ignored, what the layout leaves out is hidden, and a custom
 * row with no `rows` object is dropped.
 */
fun homeSections(homeRows: HomeRows?, libraries: List<Library>, failed: Boolean = false): List<HomeSection> {
    if (homeRows == null) {
        val builtIns = DEFAULT_HOME_BUILTINS.map { HomeSection.BuiltIn(it) }
        return if (failed) builtIns + libraries.map { HomeSection.LibraryRow(it.id) } else builtIns
    }
    return homeRows.layout.distinctBy { it.key }.mapNotNull { entry ->
        val key = entry.key
        when {
            key == SHORTCUTS_KEY -> homeRows.shortcuts.takeIf { it.isNotEmpty() }?.let { HomeSection.Shortcuts(it) }
            key.startsWith("row:") || entry.kind == "row" -> {
                val id = entry.row_id ?: rowKeyId(key) ?: return@mapNotNull null
                homeRows.rows[id.toString()]?.let { HomeSection.CustomRow(id, it) }
            }
            key.startsWith("library:") -> localLibraryId(key)?.let { HomeSection.LibraryRow(it) }
            isSharedKey(key) -> HomeSection.SharedRow(key)
            key in DEFAULT_HOME_BUILTINS -> HomeSection.BuiltIn(key)
            else -> null
        }
    }
}

/** The shared libraries `home/rows` needs: those drawn as rows, and those drawn as tiles. */
fun sharedRowKeys(homeRows: HomeRows): Set<String> =
    homeRows.layout.map { it.key }.filter(::isSharedKey).toSet()

fun sharedTileKeys(homeRows: HomeRows): Set<String> =
    homeRows.shortcuts.map { it.key }.filter(::isSharedKey).toSet()

// ---- the Shortcuts row ----

/** What a shared library is called; [name] is blank until its server has answered. */
data class SharedName(val name: String, val sourceName: String)

sealed interface ShortcutTarget {
    data class LocalLibrary(val library: Library) : ShortcutTarget
    data class Shared(val key: String) : ShortcutTarget
    data object LiveTv : ShortcutTarget
    data object Recordings : ShortcutTarget
    data object Channels : ShortcutTarget
    data class Row(val id: Long, val title: String) : ShortcutTarget
}

data class ShortcutTile(
    val key: String,
    val title: String,
    val line: String?,
    val target: ShortcutTarget,
    /** The titles the card pictures ([shortcutArtwork]); none draws the icon card. */
    val artwork: List<Item> = emptyList(),
)

/** Whether a tile pictures this title as a poster, beside others; anything else stands alone, wide. */
val Item.picturedAsPoster: Boolean get() = kind == "movie" || kind == "show" || kind == "book" || kind == "audiobook"

/**
 * The titles a tile pictures, from [newest]: up to three posters when the first
 * title with artwork is a movie, show, book or audiobook, otherwise that one.
 */
fun shortcutArtwork(
    newest: List<Item>,
    hasArtwork: (Item) -> Boolean = { it.poster != null || it.backdrop != null },
): List<Item> {
    val pictured = newest.filter(hasArtwork)
    val first = pictured.firstOrNull() ?: return emptyList()
    return if (first.picturedAsPoster) pictured.filter { it.picturedAsPoster }.take(3) else listOf(first)
}

private fun destinationName(key: String): String? = when (key) {
    "dest:live_tv" -> "Live TV"
    "dest:recordings" -> "Recordings"
    "dest:channels" -> "Library channels"
    else -> null
}

private fun destinationEnabled(key: String, features: Features): Boolean = when (key) {
    "dest:live_tv" -> features.live_tv
    "dest:recordings" -> features.recordings
    "dest:channels" -> features.library_channels
    else -> false
}

fun fromSource(sourceName: String): String = "From " + sourceName.trim().ifEmpty { "Another server" }

/**
 * The tiles to draw, in the server's order. A tile is left out when this app
 * has no screen for it, the viewer cannot use it, or (a library) it has not
 * been listed yet. Each tile pictures its titles in [libraryItems], [rows] or
 * [sharedItems], whichever it opens.
 */
fun shortcutTiles(
    shortcuts: List<HomeShortcut>,
    libraries: List<Library>,
    shared: Map<String, SharedName>,
    features: Features,
    libraryItems: Map<Long, List<Item>> = emptyMap(),
    rows: Map<String, HomeRow> = emptyMap(),
    sharedItems: Map<String, List<Item>> = emptyMap(),
    hasArtwork: (Item) -> Boolean = { it.poster != null || it.backdrop != null },
): List<ShortcutTile> = shortcuts.mapNotNull { shortcut ->
    val key = shortcut.key
    when {
        key.startsWith("library:") -> libraries.firstOrNull { it.id == localLibraryId(key) }?.let {
            val art = shortcutArtwork(libraryItems[it.id].orEmpty(), hasArtwork)
            ShortcutTile(key, it.name, "On this server", ShortcutTarget.LocalLibrary(it), art)
        }
        isSharedKey(key) -> shared[key]?.takeIf { features.shared_libraries }?.let {
            val from = fromSource(it.sourceName)
            if (it.name.isBlank()) ShortcutTile(key, from.removePrefix("From "), null, ShortcutTarget.Shared(key))
            else ShortcutTile(key, it.name, from, ShortcutTarget.Shared(key), shortcutArtwork(sharedItems[key].orEmpty(), hasArtwork))
        }
        key.startsWith("row:") -> (shortcut.row_id ?: rowKeyId(key))?.let { id ->
            val title = shortcut.title.orEmpty()
            val row = rows[id.toString()]
            val count = row?.let { if (it.total == 1) "1 title" else "${java.text.NumberFormat.getIntegerInstance().format(it.total)} titles" }
            ShortcutTile(key, title, count, ShortcutTarget.Row(id, title), shortcutArtwork(row?.items.orEmpty(), hasArtwork))
        }
        destinationEnabled(key, features) -> destinationName(key)?.let { name ->
            val target = when (key) {
                "dest:live_tv" -> ShortcutTarget.LiveTv
                "dest:recordings" -> ShortcutTarget.Recordings
                else -> ShortcutTarget.Channels
            }
            ShortcutTile(key, name, null, target)
        }
        else -> null
    }
}

// ---- what Customize Home edits ----

/** Neither field has a default: defaults are not encoded and the server needs both. */
@Serializable
data class HomeEntry(val key: String, val hidden: Boolean)

/** The body of `PUT home/layout`. `shortcuts` is always sent: left out, the server keeps what it had. */
@Serializable
data class HomeLayoutBody(val entries: List<HomeEntry>, val shortcuts: List<String>)

/** A library as `home/layout` lists it. A shared one has no [name]: its server holds that. */
@Serializable
data class HomeCatalogueLibrary(
    val key: String,
    val scope: String = "local",
    val name: String? = null,
    val source_name: String? = null,
)

/** A custom row as `home/layout` lists it; [matching] is how many titles it has now. */
@Serializable
data class HomeCustomRow(val id: Long, val title: String = "", val matching: Int? = null)

/** `GET home/layout`. */
@Serializable
data class HomeLayout(
    val entries: List<HomeEntry> = emptyList(),
    val shortcuts: List<String> = emptyList(),
    val libraries: List<HomeCatalogueLibrary> = emptyList(),
    val destinations: List<String> = emptyList(),
    val source: String = "",
    val rows: List<HomeCustomRow> = emptyList(),
)

enum class HomePlace(val label: String) { Off("Off"), Shortcut("Shortcut"), Row("Row") }

const val NOT_AVAILABLE = "Not available right now"

private val BUILTIN_NAMES = mapOf(
    SHORTCUTS_KEY to "Shortcuts",
    "continue_watching" to "Continue watching",
    "next_up" to "Next up",
    "binging" to "Binging",
    "watchlist" to "Watchlist",
    "favorites" to "Favorites",
    "recently_added" to "Recently added",
    "coming_soon" to "Coming soon",
)

/**
 * One editing session of Customize Home. Every change returns a new value.
 * Entries and shortcuts this app does not list (a destination it has no screen
 * for, a key from a newer server) keep their places and are saved back.
 */
data class HomeEditor(
    val entries: List<HomeEntry>,
    val shortcuts: List<String>,
    val catalogue: List<HomeCatalogueLibrary>,
    val destinations: List<String>,
    val rows: List<HomeCustomRow>,
    val source: String,
    val features: Features,
    val shared: Map<String, SharedName> = emptyMap(),
    /** Shared libraries whose server did not answer for them. */
    val away: Set<String> = emptySet(),
) {
    constructor(layout: HomeLayout, features: Features) : this(
        layout.entries, layout.shortcuts, layout.libraries, layout.destinations, layout.rows, layout.source, features,
    )

    val statusLine: String
        get() = when (source) {
            "user" -> "This is your own arrangement."
            "household" -> "You are using the household default."
            else -> "This is the standard Home."
        }

    fun place(key: String): HomePlace = when {
        key in shortcuts -> HomePlace.Shortcut
        entries.any { it.key == key && !it.hidden } -> HomePlace.Row
        else -> HomePlace.Off
    }

    /** Row: shown and not a shortcut. Shortcut: a tile, its entry hidden. Off: hidden and not a tile. */
    fun setPlace(key: String, place: HomePlace): HomeEditor = copy(
        entries = withHidden(key, place != HomePlace.Row),
        shortcuts = when {
            place != HomePlace.Shortcut -> shortcuts - key
            key in shortcuts -> shortcuts
            else -> shortcuts + key
        },
    )

    /** Every library, local and shared. */
    fun setAll(place: HomePlace): HomeEditor = catalogue.fold(this) { editor, library -> editor.setPlace(library.key, place) }

    /** The one place every library is in, or null when they differ. */
    val commonPlace: HomePlace?
        get() = catalogue.map { place(it.key) }.distinct().singleOrNull()

    /** The Rows list: built-ins, custom rows, and the libraries whose place is Row. */
    fun rowKeys(): List<String> = entries.map { it.key }.filter { key ->
        key in BUILTIN_NAMES ||
            rowKeyId(key)?.let { id -> rows.any { it.id == id } } == true ||
            isLibraryKey(key) && place(key) == HomePlace.Row && catalogue.any { it.key == key }
    }

    fun shown(key: String): Boolean = entries.any { it.key == key && !it.hidden }

    /** Switching a library's row off sets it Off; it leaves the Rows list. */
    fun setShown(key: String, shown: Boolean): HomeEditor = when {
        isLibraryKey(key) -> setPlace(key, if (shown) HomePlace.Row else HomePlace.Off)
        else -> copy(entries = withHidden(key, !shown))
    }

    /** Moves a row one step ([delta] is -1 or 1) among the rows listed. */
    fun moveRow(key: String, delta: Int): HomeEditor {
        val neighbour = neighbour(rowKeys(), key, delta) ?: return this
        val moving = entries.firstOrNull { it.key == key } ?: return this
        val rest = entries - moving
        val at = rest.indexOfFirst { it.key == neighbour } + if (delta > 0) 1 else 0
        return copy(entries = rest.take(at) + moving + rest.drop(at))
    }

    /** A stored tile this app cannot offer at present. It stays listed, so it can be moved or removed. */
    fun unavailable(key: String): Boolean = key in shortcuts && !offers(key)

    fun moveShortcut(key: String, delta: Int): HomeEditor {
        val neighbour = neighbour(shortcuts, key, delta) ?: return this
        val rest = shortcuts - key
        val at = rest.indexOf(neighbour) + if (delta > 0) 1 else 0
        return copy(shortcuts = rest.take(at) + key + rest.drop(at))
    }

    /** A library that loses its tile is Off; anything else is just no longer a tile. */
    fun removeShortcut(key: String): HomeEditor =
        if (isLibraryKey(key)) setPlace(key, HomePlace.Off) else copy(shortcuts = shortcuts - key)

    /** What "Add a shortcut" offers: destinations and custom rows not yet in the row. */
    fun addable(): List<String> =
        (destinations.filter { destinationEnabled(it, features) } + rows.map { "row:${it.id}" }).filter { it !in shortcuts }

    fun addShortcut(key: String): HomeEditor = if (key in shortcuts) this else copy(shortcuts = shortcuts + key)

    fun title(key: String): String {
        BUILTIN_NAMES[key]?.let { return it }
        destinationName(key)?.let { return it }
        rowKeyId(key)?.let { id -> return rows.firstOrNull { it.id == id }?.title ?: key }
        val library = catalogue.firstOrNull { it.key == key }
        return library?.name ?: shared[key]?.name?.takeIf { it.isNotBlank() } ?: library?.source_name ?: key
    }

    /** A second line for a row or tile, or null. */
    fun detail(key: String): String? {
        if (unavailable(key)) return NOT_AVAILABLE
        if (key == "coming_soon") return "Not shown in this app"
        rowKeyId(key)?.let { id -> return if (rows.any { it.id == id && it.matching == 0 }) "No titles match it right now" else null }
        val library = catalogue.firstOrNull { it.key == key } ?: return null
        return if (library.scope == "shared") fromSource(library.source_name.orEmpty()) else "On this server"
    }

    fun body(): HomeLayoutBody = HomeLayoutBody(entries, shortcuts)

    private fun offers(key: String): Boolean = when {
        key.startsWith("dest:") -> destinationEnabled(key, features)
        key.startsWith("row:") -> rows.any { "row:${it.id}" == key }
        isSharedKey(key) -> features.shared_libraries && key !in away && catalogue.any { it.key == key }
        else -> catalogue.any { it.key == key }
    }

    private fun neighbour(list: List<String>, key: String, delta: Int): String? {
        val index = list.indexOf(key)
        return if (index < 0) null else list.getOrNull(index + delta)
    }

    private fun withHidden(key: String, hidden: Boolean): List<HomeEntry> =
        if (entries.any { it.key == key }) entries.map { if (it.key == key) it.copy(hidden = hidden) else it }
        else entries + HomeEntry(key, hidden)
}

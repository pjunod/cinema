package tv.plurx.app.ui

import tv.plurx.app.data.Item
import tv.plurx.app.data.SharedLibraryAssignment
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedLibraryRow
import tv.plurx.app.data.SharedPlexAccountLink
import tv.plurx.app.data.asItem
import tv.plurx.app.data.sharedServerName
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

/*
 * What other servers add to Encore's own pages. Each server is asked apart, so
 * that a slow or offline one holds back nothing but its own titles.
 */

/**
 * This server's Continue Watching with [shared] placed by time last watched.
 * This server's own order is kept as it sent it.
 */
internal fun mergeContinueWatching(local: List<Item>, shared: Collection<List<Item>>): List<Item> {
    val rest = ArrayDeque(shared.flatten().sortedByDescending { it.watchedAt })
    if (rest.isEmpty()) return local
    return buildList {
        local.forEach { own ->
            while (rest.isNotEmpty() && rest.first().watchedAt > own.watchedAt) add(rest.removeFirst())
            add(own)
        }
        addAll(rest)
    }
}

/** The companion-remote id of another server's title in Continue Watching. */
internal fun sharedContinueKey(item: Item): String? = item.shared?.let { "shared-continue:" + it.reference }

private val Item.watchedAt: Long get() = watch?.updated_at ?: 0L

/**
 * Titles in progress on each server, by server, published as each answers.
 * [previous] stays for a server until its answer; an offline or busy one then
 * has nothing. Throws when this server cannot say which servers there are.
 */
internal suspend fun readSharedContinue(
    client: SharedLibraryClient,
    previous: Map<String, List<Item>>,
    publish: (Map<String, List<Item>>) -> Unit,
) = coroutineScope {
    val (assigned, linkRequired) = client.assignments().partition { it.availability != SharedPlexAccountLink.AVAILABILITY }
    // Nothing is read of a server that waits for the viewer to link an account.
    val waiting = linkRequired.map { it.identity.sourceId }.toSet() - assigned.map { it.identity.sourceId }.toSet()
    val groups = client.continueGroups().filter { it.id !in waiting }
    val known = LinkedHashMap<String, List<Item>>()
    groups.forEach { known[it.id] = previous[it.id].orEmpty() }
    client.requireCurrent()
    publish(LinkedHashMap(known))
    groups.forEach { group ->
        launch {
            known[group.id] = catchingUnlessCancelled {
                val reply = client.continueItems(group, assigned)
                if (reply.availability != "online") emptyList() else reply.items.map { it.asItem(reply.source_name) }
            }.getOrDefault(emptyList())
            client.requireCurrent()
            publish(LinkedHashMap(known))
        }
    }
}

/**
 * One library of another server, as the Libraries page draws it. [row] is null
 * when that server has not been reached since sign-in, so that not even the
 * library's name is known; the card then stands for the server.
 */
class SharedShelf internal constructor(
    val key: String,
    val name: String,
    val serverName: String,
    val kind: String,
    internal val row: SharedLibraryRow?,
    /** The first page, in the order that server gives it. */
    val items: List<Item> = emptyList(),
    val total: Int? = null,
    val offline: Boolean = false,
    /** A Plex server the viewer must link an account for. The card stands for the server. */
    val linkRequired: Boolean = false,
) {
    /** Nothing to open: the card says why and offers another try. */
    val closed: Boolean get() = offline || linkRequired
    internal val sourceId: String get() = row?.identity?.sourceId ?: key.substringAfter(":")

    internal fun with(items: List<Item> = this.items, total: Int? = this.total, offline: Boolean = this.offline) =
        SharedShelf(key, name, serverName, kind, row, items, total, offline, linkRequired)
}

/**
 * The shared libraries, by server, published as each server answers. A server
 * keeps what [previous] held until then. One that cannot be reached keeps its
 * cards, marked offline. One that waits for a Plex account link is not read.
 */
internal suspend fun readSharedShelves(
    client: SharedLibraryClient,
    previous: Map<String, List<SharedShelf>>,
    publish: (Map<String, List<SharedShelf>>) -> Unit,
) = coroutineScope {
    val sources = client.assignments().groupBy { it.identity.sourceId }
        .entries.sortedWith(compareBy({ it.value.first().source_name }, { it.key }))
    val known = LinkedHashMap<String, List<SharedShelf>>()
    sources.forEach { known[it.key] = previous[it.key].orEmpty() }
    client.requireCurrent()
    publish(LinkedHashMap(known))
    sources.forEach { (source, assigned) ->
        launch {
            val (readable, linkRequired) = SharedPlexAccountLink.split(assigned)
            val shelves = if (readable.isEmpty()) emptyList() else {
                val rows = catchingUnlessCancelled { client.libraries(readable) }.getOrNull()
                if (rows == null) offlineShelves(source, readable, previous[source].orEmpty())
                else rows.map { row -> async { readShelf(client, row) } }.awaitAll()
            }
            known[source] = if (linkRequired) shelves + linkShelf(source, assigned) else shelves
            client.requireCurrent()
            publish(LinkedHashMap(known))
        }
    }
}

private suspend fun readShelf(client: SharedLibraryClient, row: SharedLibraryRow): SharedShelf {
    val shelf = SharedShelf("shared:" + row.identity.id, row.name, sharedServerName(row.sourceName), row.kind, row)
    return catchingUnlessCancelled {
        val page = client.page(row.identity)
        shelf.with(items = page.items.map { it.asItem(row.sourceName) }, total = page.total?.toInt())
    }.getOrElse { shelf.with(offline = true) }
}

private fun offlineShelves(source: String, assigned: List<SharedLibraryAssignment>, previous: List<SharedShelf>): List<SharedShelf> {
    val still = assigned.map { it.identity }.toSet()
    val named = previous.filter { it.row?.identity in still }
    if (named.isNotEmpty()) return named.map { it.with(items = emptyList(), offline = true) }
    val name = sharedServerName(assigned.first().source_name)
    return listOf(SharedShelf("shared:$source", name, name, "", null, offline = true))
}

private fun linkShelf(source: String, assigned: List<SharedLibraryAssignment>): SharedShelf {
    val name = sharedServerName(assigned.first().source_name)
    return SharedShelf("shared-link:$source", name, name, "", null, linkRequired = true)
}

/** What the shared libraries have answered for [query] so far. */
internal data class SharedSearch(
    val query: String,
    /** In the order each library answered, so that nothing already drawn moves. */
    val items: List<Item> = emptyList(),
    /** The servers asked, and those that did not answer. */
    val searched: List<String> = emptyList(),
    val failed: List<String> = emptyList(),
    val done: Boolean = false,
)

/** The first page of every shared library for [query], published as each answers. */
internal suspend fun readSharedSearch(client: SharedLibraryClient, query: String, publish: (SharedSearch) -> Unit) {
    // A server that waits for an account link is not searched; Libraries says so.
    val assigned = SharedPlexAccountLink.split(client.assignments()).first
    var found = SharedSearch(query, searched = assigned.map { sharedServerName(it.source_name) }.distinct().sorted())
    coroutineScope {
        assigned.groupBy { it.identity.sourceId }.values.forEach { libraries ->
            launch {
                for (library in libraries) {
                    val name = sharedServerName(library.source_name)
                    val read = catchingUnlessCancelled {
                        client.page(library.identity, q = query).items.map { it.asItem(library.source_name) }
                    }
                    client.requireCurrent()
                    found = read.fold(
                        { found.copy(items = (found.items + it).distinctBy { item -> item.id }) },
                        { found.copy(failed = (found.failed + name).distinct().sorted()) },
                    )
                    publish(found)
                    // A server that is away is away for its other libraries too; asking would only wait again.
                    if ((read.exceptionOrNull() as? tv.plurx.app.data.RefusalException)?.status == 503) break
                }
            }
        }
    }
    publish(found.copy(done = true))
}

internal fun serverList(names: List<String>): String =
    if (names.size < 2) names.joinToString() else names.dropLast(1).joinToString(", ") + " and " + names.last()

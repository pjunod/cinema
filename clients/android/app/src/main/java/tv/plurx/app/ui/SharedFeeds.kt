package tv.plurx.app.ui

import tv.plurx.app.data.Item
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.asItem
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
    val assigned = client.assignments()
    val groups = client.continueGroups()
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

package tv.plurx.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Rating
import tv.plurx.app.data.RefusalException
import tv.plurx.app.data.Rollup
import tv.plurx.app.data.SharedItems
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedLibraryDetail
import tv.plurx.app.data.SharedLink
import tv.plurx.app.data.SharedPlaybackReference
import tv.plurx.app.data.asItem
import tv.plurx.app.data.asItemDetail
import tv.plurx.app.data.capabilities
import tv.plurx.app.data.library
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.remote.LocalRemoteNavigation
import tv.plurx.app.remote.LocalRemoteScope
import tv.plurx.app.remote.RemoteDeferredEffect

/*
 * The title page of a title from another server. It loads the title and
 * starts it; DetailContent and Encore's pages draw it, as they draw any title.
 */

// ---- reading it ----

/** A title as the pages draw it, with the parts of the [answer] that an [ItemDetail] has no place for. */
internal class SharedTitle(val detail: ItemDetail, val answer: SharedLibraryDetail)

/** Everything a title page shows. What is above the title is only named, so a page is not lost for want of it. */
internal suspend fun readSharedTitle(reference: SharedPlaybackReference, serverName: String): SharedTitle {
    val client = SharedLibraryClient.create()
    val answer = client.detail(reference)
    val children = if (answer.item.hasChildren) client.children(reference.library, reference).map { it.asItem(serverName) } else emptyList()
    val ancestors = ArrayDeque<Item>()
    var above = answer.item.parent
    while (above != null && ancestors.size < 2) {
        val up: SharedPlaybackReference = above
        val id = SharedItems.id(up)
        val item = SharedItems.card(id) ?: catchingUnlessCancelled { client.detail(up).item.asItem(serverName) }.getOrNull() ?: break
        ancestors.addFirst(item)
        above = item.parent_id?.let(SharedItems::link)?.reference
    }
    client.requireCurrent()
    val show = ancestors.firstOrNull { it.kind == "show" }?.title
    val detail = answer.asItemDetail(serverName, children, ancestors)
    return SharedTitle(if (answer.item.kind == "episode") detail.copy(item = detail.item.copy(show_title = show ?: detail.item.show_title)) else detail, answer)
}

private fun knownLink(id: Long): SharedLink = requireNotNull(SharedItems.link(id)) { "This title is not known here any more" }

private suspend fun sharedChildren(id: Long): List<Item> {
    val link = knownLink(id)
    return SharedLibraryClient.create().children(link.library, link.reference).map { it.asItem(link.serverName) }
}

/** The seasons and episodes under a title, wherever it is. */
internal suspend fun AppViewModel.titleChildren(id: Long): List<Item> =
    if (SharedItems.isShared(id)) sharedChildren(id) else itemDetail(id).children

/** An episode and its files: enough to say what Play means. */
internal suspend fun sharedEpisode(id: Long): ItemDetail {
    val link = knownLink(id)
    return SharedLibraryClient.create().detail(link.reference).asItemDetail(link.serverName)
}

/** The episodes of each of [seasons], by the season's id. Few are asked for at once: every one is a call to the other server. */
internal suspend fun sharedSeasons(seasons: List<Item>): Map<Long, List<Item>> = coroutineScope {
    val turn = Semaphore(3)
    seasons.filter { it.kind == "season" }.map { season -> async { season.id to turn.withPermit { sharedChildren(season.id) } } }.awaitAll().toMap()
}

internal fun watchedOf(episodes: List<Item>): Rollup =
    Rollup(leaves = episodes.size.toLong(), watched = episodes.count { it.watch?.watched == true }.toLong())

// ---- what the pages are told about it ----

/** What stands in place of the progress line when the title cannot be played, and why. */
internal class SharedNotice(val title: String, val detail: String? = null)

/** What a title page needs to know about a title from another server, besides the title itself. */
internal class SharedPage(
    val serverName: String,
    val ratings: List<Rating>,
    /** While this is set, the main action is Try again and nothing starts. */
    val notice: SharedNotice?,
    val onRetry: () -> Unit,
    /** A start or another try is on its way. */
    val busy: Boolean,
    /** Its server has to answer before it can be marked. */
    val canMark: Boolean,
    /** The page is drawn and has taken its own first focus. */
    val onArrived: () -> Unit,
    /** The companion remote's Select on what plays this: it prepares, and the viewer confirms. */
    val playOriginal: (Long, PreplayTracks) -> Unit = { _, _ -> },
    val remotePlay: (itemId: Long, fileId: Long?, startMs: Long, tracks: PreplayTracks) -> RemoteDeferredEffect?,
)

/** Why the page could not be read. [gone]: the title is not shared any more, so another try is no use. */
internal class SharedLoadProblem(val message: String, val gone: Boolean = false)

internal fun sharedLoadProblem(failure: Exception, serverName: String): SharedLoadProblem = when {
    failure is RefusalException && failure.status == 404 -> SharedLoadProblem("This title is no longer shared by $serverName", gone = true)
    failure is RefusalException && failure.status == 429 -> SharedLoadProblem("$serverName is busy right now")
    failure is RefusalException && failure.status == 503 -> SharedLoadProblem("Can't reach $serverName")
    // The answer always comes through the viewer's own server.
    failure is IOException -> SharedLoadProblem("Can't reach your server")
    else -> SharedLoadProblem("Couldn't load this title from $serverName")
}

/** "52 minutes", "1 hour 4 minutes". */
private fun spokenLength(ms: Long): String {
    val minutes = (ms / 60_000).coerceAtLeast(1)
    fun count(number: Long, unit: String) = "$number $unit${if (number == 1L) "" else "s"}"
    return listOfNotNull((minutes / 60).takeIf { it > 0 }?.let { count(it, "hour") }, (minutes % 60).takeIf { it > 0 }?.let { count(it, "minute") }).joinToString(" ")
}

internal fun cannotStartNotice(item: Item, serverName: String): SharedNotice {
    val place = item.watch?.takeIf { !it.watched && it.position_ms > 3_000 }?.position_ms
    return SharedNotice("$serverName can't play this right now", "It may be offline or busy." + if (place != null) " Your place, ${spokenLength(place)} in, is kept here." else "")
}

// ---- the page ----

/** The title a page is about, saved with it: after the process has died nothing else knows it. */
@Serializable
private data class SavedSharedTitle(val account: String, val reference: SharedPlaybackReference, val serverName: String)

private class SharedLoad(val title: SharedTitle?, val problem: SharedLoadProblem?)

@Composable
internal fun SharedDetailScreen(vm: AppViewModel, itemId: Long, onOpenItem: (Long) -> Unit, onBack: () -> Unit) {
    val touch = LocalEncoreTouch.current
    if (!touch && !LocalEncoreTv.current) {
        // The layout changed under an open page. The other layouts keep these titles on a screen of their own.
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { DetailBackButton(onBack); Text("This title is in Shared libraries.") }
        return
    }
    val account = listOf(vm.identityOrigin, vm.currentUserId, vm.serverInstanceId).joinToString("|")
    var saved by rememberSaveable(itemId) { mutableStateOf<String?>(null) }
    val title = remember(itemId, account) {
        SharedItems.link(itemId)?.let { SavedSharedTitle(account, it.reference, it.serverName) }
            ?: saved?.let { runCatching { Json.decodeFromString<SavedSharedTitle>(it) }.getOrNull() }?.takeIf { it.account == account && SharedItems.id(it.reference) == itemId }
    }
    LaunchedEffect(title) { saved = title?.let { Json.encodeToString(it) } }
    if (title == null) {
        Message("This title is on another server. Open it again from its library.", "Go back", onBack, onBack)
        return
    }

    val pages = rememberSaveableStateHolder()
    val navigation = LocalRemoteNavigation.current
    val remoteScope = LocalRemoteScope.current
    val back by androidx.compose.runtime.rememberUpdatedState(onBack)
    var opener by remember { mutableStateOf<String?>(null) }
    val playback = rememberSharedTitlePlayback(
        vm, title.reference,
        restoreParent = { control -> navigation?.enter(remoteScope, "details") { back(); true }; opener = control },
        // The player's last position is not stored yet: sharedWatchChanges says when it is.
        reload = {},
    )
    ImmersiveSurface(playback.plan != null)

    var kept by rememberEntryPresentation("detail:shared", itemId, account) { mutableStateOf<SharedTitle?>(null) }
    // On touch the page comes back as it was left, and is read again in place.
    var load by remember(title) { mutableStateOf(if (touch) kept?.let { SharedLoad(it, null) } else null) }
    var reading by remember(title) { mutableStateOf(false) }
    var attempt by remember(title) { mutableIntStateOf(0) }
    val changes by vm.sharedWatchChanges.collectAsStateWithLifecycle()
    LaunchedEffect(title, attempt, changes) {
        reading = true
        load = try {
            SharedLoad(readSharedTitle(title.reference, title.serverName).also { kept = it }, null)
                // An answer newer than the failure: what did not start may have been the episode after this one.
                .also { playback.error = null }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            SharedLoad(kept, sharedLoadProblem(failure, title.serverName))
        }
        reading = false
    }
    LaunchedEffect(load) {
        val read = load ?: return@LaunchedEffect
        val fromStart = vm.takeSharedStart(itemId) ?: return@LaunchedEffect
        // A page that could not be read says so instead.
        if (read.problem == null) playback.play(SharedStartRequest(title.reference, null, fromStart))
    }
    val activity = androidx.activity.compose.LocalActivity.current
    androidx.compose.runtime.DisposableEffect(itemId) {
        // Turning the device rebuilds this page, which still has the title to start.
        onDispose { if (activity?.isChangingConfigurations != true) vm.dropSharedStart(itemId) }
    }

    if (playback.Screen()) return
    val now = load
    if (now == null) {
        Box(Modifier.fillMaxSize()) {
            tv.plurx.app.ui.components.LoadingBox()
            if (touch) EncorePinnedBack(onBack)
        }
        return
    }
    val problem = now.problem
    // Without an answer the page still has what the card that opened it showed.
    val detail = now.title?.detail ?: SharedItems.card(itemId)?.let(::ItemDetail)
    if (detail == null || problem?.gone == true) {
        if (problem?.gone == true) Message(problem.message, "Go back", onBack, onBack)
        else Message(problem?.message.orEmpty(), "Try again", { if (!reading) attempt++ }, onBack)
        return
    }
    val series by produceState<Result<EpisodePlaybackTarget?>?>(null, detail) {
        value = if (now.title == null) Result.success(null) else catchingUnlessCancelled { vm.seriesPlayback(detail) }
    }
    fun request(id: Long, fileId: Long?, startMs: Long, tracks: PreplayTracks): SharedStartRequest? {
        val reference = if (id == itemId) title.reference else SharedItems.link(id)?.reference ?: return null
        val file = detail.files.firstOrNull { it.id == fileId }?.sharedFile?.reference?.file_id
        // Where to resume is read again at the start: it may have moved on another device.
        return SharedStartRequest(reference, file, fromStart = startMs == 0L, audio = tracks.audio?.toInt(), subtitle = tracks.subtitle?.index?.toInt())
    }
    val cannotStart = now.title?.answer?.let { it.item.kind in setOf("movie", "episode") && it.delivery_status != "available" } == true || playback.error != null
    val page = SharedPage(
        serverName = title.serverName,
        ratings = now.title?.answer?.item?.presentation?.ratings.orEmpty(),
        notice = if (problem != null) SharedNotice(problem.message) else if (cannotStart) cannotStartNotice(detail.item, title.serverName) else null,
        onRetry = { if (!reading) { playback.error = null; reading = true; attempt++ } },
        busy = playback.loading || reading && (problem != null || cannotStart),
        canMark = problem == null && detail.item.capabilities.markWatched,
        onArrived = { opener?.let { navigation?.restoreFocus(remoteScope, it) }; opener = null },
        playOriginal = { file, tracks ->
            request(itemId, file, -1L, tracks)?.let { playback.play(it.copy(quality = tv.plurx.app.data.PlaybackQuality.Original)) }
        },
        remotePlay = { id, file, start, tracks -> request(id, file, start, tracks)?.let(playback::fileEffect) },
    )
    // The page is out of sight while the player is up, and comes back scrolled and focused as it was.
    pages.SaveableStateProvider("page") {
        DetailContent(
            vm = vm,
            layout = vm.preferences.collectAsStateWithLifecycle().value.layout,
            detail = detail,
            seriesPlayback = series?.getOrNull(),
            seriesPending = series == null,
            onPlay = { id, file, start, tracks -> request(id, file, start, tracks)?.let(playback::play) },
            onOpenItem = onOpenItem, onViewPhoto = {}, onRead = { _, _ -> }, onReadPdf = { _, _ -> }, onMakeChannel = {},
            // A mark moves sharedWatchChanges, which reads the page again.
            onWatchedChanged = {},
            onBack = onBack,
            shared = page,
        )
    }
}

@Composable
private fun Message(message: String, action: String, onAction: () -> Unit, onBack: () -> Unit) {
    if (LocalEncoreTv.current) { EncoreMessage(message, action, onAction); return }
    Box(Modifier.fillMaxSize()) {
        EncoreMessage(message, action, onAction, arrives = false)
        EncorePinnedBack(onBack)
    }
}

/** A shared file by its size and codec, for telling two versions of one resolution apart. */
internal fun sharedVersionDetail(file: MediaFileDto): String =
    listOfNotNull(file.video_codec?.uppercase(), file.size.takeIf { it > 0 }?.let(::formatBytes)).joinToString(" · ")

package tv.plurx.app.ui

import tv.plurx.app.remote.*
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.foundation.lazy.rememberLazyListState

import android.Manifest
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bookmark
import androidx.compose.material.icons.filled.BookmarkBorder
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Favorite
import androidx.compose.material.icons.filled.FavoriteBorder
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Download
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.OutlinedTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlin.math.roundToInt
import tv.plurx.app.data.Session
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Picture
import tv.plurx.app.data.BingeBadge
import tv.plurx.app.data.bingeBadge
import tv.plurx.app.data.ReadingState
import tv.plurx.app.data.SharedItems
import tv.plurx.app.ui.components.ChoicePicker
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.MediaFactChip
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.SafeBackButton
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvOutlinedButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.formatTime
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.components.detailMediaFacts
import tv.plurx.app.ui.components.FactSection
import tv.plurx.app.ui.components.PictureRow
import tv.plurx.app.ui.components.dolbyVisionFacts
import tv.plurx.app.ui.components.fileFacts
import tv.plurx.app.ui.components.videoFacts
import tv.plurx.app.ui.components.audioPreferredLanguageLine
import tv.plurx.app.ui.components.audioStreamLabel
import tv.plurx.app.ui.components.subtitlePreferredLanguageLine
import tv.plurx.app.ui.components.subtitleStreamLabel
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.player.PreplaySubtitleCost
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.SubtitleChoice
import tv.plurx.app.player.preplaySubtitleCost
import tv.plurx.app.player.preplaySubtitleNotice
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.data.capabilities
import tv.plurx.app.data.offline.OfflineBooks
import tv.plurx.app.data.offline.OfflineDownloads
import tv.plurx.app.data.offline.needsExplicitResume

private data class DetailLoad(
    val detail: ItemDetail? = null,
    val error: String? = null,
)

/** Which episode a show or season plays; [target] null when it has none to play. */
private class SeriesAnswer(val target: EpisodePlaybackTarget?)

@Composable
fun DetailScreen(
    vm: AppViewModel,
    itemId: Long,
    onPlay: (itemId: Long, fileId: Long, startMs: Long, tracks: PreplayTracks) -> Unit,
    onOpenItem: (Long) -> Unit,
    onViewPhoto: (Long) -> Unit,
    onRead: (itemId: Long, fileId: Long) -> Unit,
    onReadPdf: (fileId: Long, expectedSize: Long) -> Unit,
    onMakeChannel: (Item) -> Unit,
    onBack: () -> Unit,
) {
    if (SharedItems.isShared(itemId)) { SharedDetailScreen(vm, itemId, onOpenItem, onBack); return }
    var refresh by remember(itemId) { mutableIntStateOf(0) }
    val touch = LocalEncoreTouch.current
    // Encore on touch comes back to the page as it was left and refreshes it in place.
    var kept by rememberEntryPresentation("detail:load", itemId) { mutableStateOf<DetailLoad?>(null) }
    val load by produceState(initialValue = if (touch) kept else null, itemId, refresh) {
        val answer = try {
            DetailLoad(detail = vm.itemDetail(itemId))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            DetailLoad(error = e.message ?: "Couldn't load this item")
        }
        if (answer.detail != null) kept = answer
        value = answer.takeIf { it.detail != null || !touch } ?: kept ?: answer
    }
    // Resolving "which episode does Play mean" walks seasons and episodes
    // serially. That is the answer to a button's *label*, not to whether the
    // page can be drawn, so the page draws first and the button resolves
    // behind it.
    val detail = load?.detail
    val series by produceState<SeriesAnswer?>(null, detail) {
        val loaded = detail ?: return@produceState
        value = SeriesAnswer(try {
            vm.seriesPlayback(loaded)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        })
    }

    when {
        load == null -> Box(Modifier.fillMaxSize()) {
            LoadingBox()
            if (touch) EncorePinnedBack(onBack) else if (!LocalEncoreTv.current) DetailBackButton(onBack)
        }
        load?.error != null && touch -> Box(Modifier.fillMaxSize()) {
            EncoreMessage(load?.error.orEmpty(), "Try again", { refresh++ }, arrives = false)
            EncorePinnedBack(onBack)
        }
        load?.error != null && LocalEncoreTv.current -> EncoreMessage(load?.error.orEmpty(), "Try again", { refresh++ })
        load?.error != null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            DetailBackButton(onBack)
            Text(load?.error.orEmpty(), color = MaterialTheme.colorScheme.error)
        }
        else -> DetailContent(
            vm = vm,
            layout = vm.preferences.collectAsStateWithLifecycle().value.layout,
            detail = load!!.detail!!,
            seriesPlayback = series?.target,
            seriesPending = series == null,
            onPlay = onPlay,
            onOpenItem = onOpenItem,
            onViewPhoto = onViewPhoto,
            onRead = onRead,
            onReadPdf = onReadPdf,
            onMakeChannel = onMakeChannel,
            onWatchedChanged = { refresh++ },
            onBack = onBack,
        )
    }
}

@Composable
internal fun DetailContent(
    vm: AppViewModel,
    layout: tv.plurx.app.data.ViewerLayout,
    detail: ItemDetail,
    seriesPlayback: EpisodePlaybackTarget?,
    onPlay: (Long, Long, Long, PreplayTracks) -> Unit,
    onOpenItem: (Long) -> Unit,
    onViewPhoto: (Long) -> Unit,
    onRead: (itemId: Long, fileId: Long) -> Unit,
    onReadPdf: (fileId: Long, expectedSize: Long) -> Unit,
    onMakeChannel: (Item) -> Unit,
    onWatchedChanged: () -> Unit,
    onBack: () -> Unit,
    /** Whether which episode Play means is still being asked. */
    seriesPending: Boolean = false,
    /** Set for a title from another server, which only Encore's pages draw. */
    shared: SharedPage? = null,
) {
    val meridian = layout == tv.plurx.app.data.ViewerLayout.Meridian
    val marquee = layout.marqueeFamily
    val formFactor = currentFormFactor()
    val side = pageSide()
    val item = detail.item
    val scope = rememberCoroutineScope()
    var startingEpisodeId by remember(item.id) { mutableStateOf<Long?>(null) }
    // Scores and list flags arrive beside the item, never holding the page.
    var annotations by remember(item.id) { mutableStateOf<ItemAnnotations?>(null) }
    val encoreTv = LocalEncoreTv.current
    val touch = LocalEncoreTouch.current
    // The lists hold movies and shows. Encore's pages offer the
    // watchlist on an episode too, for the show it belongs to.
    val listedId = if (!item.capabilities.lists) null
    else if (item.kind == "movie" || item.kind == "show") item.id
    else if (encoreTv || touch) detail.ancestors.firstOrNull { it.kind == "show" }?.id else null
    LaunchedEffect(item.id, listedId) {
        if (listedId != null) annotations = catchingUnlessCancelled { vm.annotations(listedId) }.getOrNull()
    }
    // The rest of an episode's season, for the row under it. Kept with the
    // page, so coming back from one of them finds its card at once.
    var siblings by rememberEntryPresentation("detail:siblings", item.id) { mutableStateOf<List<Item>?>(null) }
    if (encoreTv) LaunchedEffect(detail) {
        val season = item.parent_id?.takeIf { item.kind == "episode" }
        val found = season?.let { id -> catchingUnlessCancelled { vm.titleChildren(id) }.getOrNull()?.filter { it.kind == "episode" } }
        siblings = found ?: siblings.orEmpty()
    }
    // The viewer's pre-play track choice, per file, for this item only. Keyed
    // on the item so opening the next one starts from the server's defaults
    // again — the choice belongs to one playback and is never written back as
    // a Playback setting.
    var trackChoices by rememberEntryPresentation("detail:trackChoices", item.id) { mutableStateOf(emptyMap<Long, PreplayTracks>()) }
    val resumeMs = item.watch?.position_ms ?: 0L
    val resumeFile = playbackFile(item, detail.files, resumeMs)
    val durationMs = if (item.isAudiobook) item.runtime_ms ?: resumeFile?.duration_ms else resumeFile?.duration_ms ?: item.runtime_ms
    val nearlyDone = durationMs != null && durationMs > 0 && resumeMs > durationMs * 0.95
    val canResume = resumeMs > 3_000 && !nearlyDone
    var selectedVersion by rememberEntryPresentation("detail:selectedVersion", item.id) { mutableStateOf<Long?>(null) }
    val best = detail.files.find { it.id == selectedVersion } ?: playbackFile(item, detail.files, if (canResume) resumeMs else 0L)
    val remoteNavigation = LocalRemoteNavigation.current
    val remoteScope = LocalRemoteScope.current
    val remotePlayToken = remember(remoteScope) { java.util.UUID.randomUUID().toString() }
    // The companion names a title by this server's id, which a shared one does not have.
    if (shared == null) SideEffect {
        remoteNavigation?.registerPlayItem(remoteScope, remotePlayToken) { requested ->
            when {
                requested != item.id -> RemoteOutcome.Unsupported
                seriesPlayback != null -> { val target = seriesPlayback.playback; onPlay(target.itemId, target.fileId, target.startMs, PreplayTracks.NONE); RemoteOutcome.Applied }
                item.isPlayable && best != null -> { onPlay(item.id, best.id, if (canResume) audiobookLocalPosition(resumeMs, best.part_offset_ms) else 0, trackChoices[best.id] ?: PreplayTracks.NONE); RemoteOutcome.Applied }
                else -> RemoteOutcome.Unavailable
            }
        }
    }
    DisposableEffect(remoteNavigation, remoteScope, remotePlayToken) { onDispose { remoteNavigation?.unregisterPlayItem(remoteScope, remotePlayToken) } }
    val remoteList = rememberLazyListState()
    // Opened on a foldable, the show stays left of the hinge and its
    // episodes go right of it (docs/clients/ANDROID-FOLDABLES.md).
    val (paneNodeModifier, paneNode) = rememberNodeFold()
    val split = paneNode?.let {
        detailSplit(it.width, it.span, hasChildren = detail.children.isNotEmpty(), television = formFactor == FormFactor.Television)
    }
    // Half folded on a table or propped up, the artwork and the words stay
    // above the hinge and the rest of the page scrolls below it.
    val tabletop = if (split == null) paneNode?.let {
        detailTabletop(it.height, it.span, item.kind, television = formFactor == FormFactor.Television)
    } else null
    // Whether the synopsis above the hinge was cut short; the list then ends with it whole.
    var synopsisClipped by remember(item.id) { mutableStateOf(false) }
    val childList = rememberLazyListState()
    // Seasons (or other poster children) fill the right pane as a grid.
    val childColumns = if (split != null && paneNode != null) {
        detailChildColumns(paneNode.width - split.firstWidth - split.gap, side)
    } else 1
    // The show's binge plan: the strip on show and season pages, the badges
    // on episode rows, and Skip on an episode page, from one polled read.
    val binge = rememberBingeShow(vm, detail)
    val primaryFocus = remember { FocusRequester() }
    val bingeKeys = bingeRemoteKeys(binge, vm.bingeViewer)
    val remoteKeys = detailRemoteKeys(
        marquee = marquee && split == null,
        actions = detailActionKeys(
            // The strip is drawn below the actions by the Marquee header (flat
            // or split) and by the half-folded page, above them otherwise.
            marquee = marquee || tabletop != null,
            play = seriesPlayback != null || best != null && item.isPlayable,
            startOver = canResume && best != null && item.isPlayable,
            lists = annotations != null && (item.kind == "movie" || item.kind == "show"),
            binge = bingeKeys,
            bingeIsStrip = binge?.context?.kind != "episode",
            back = !(marquee && formFactor == FormFactor.Television),
        ),
        choices = buildList {
            if (item.isPlayableVideo && detail.files.size > 1 && best != null) add("choice:Version")
            if (item.isPlayableVideo && best != null) { add("choice:Audio"); add("choice:Subtitles") }
        },
        detail = detail,
    )
    if (!touch) RemoteOrder(if (encoreTv) encoreDetailKeys(
        actions = detailActionKeys(
            marquee = true, play = seriesPlayback != null || best != null && item.isPlayable || shared?.notice != null,
            startOver = canResume && best != null && item.isPlayable && shared?.notice == null,
            lists = annotations != null, binge = bingeKeys.takeIf { binge?.context?.kind == "episode" }.orEmpty(), bingeIsStrip = false, back = false,
        ) - "detail:favorite" + listOfNotNull("detail:watched".takeIf { shared?.canMark == true }),
        selection = best != null && item.isPlayableVideo && shared?.notice == null, strip = bingeKeys.takeUnless { binge?.context?.kind == "episode" }.orEmpty(),
        detail = detail, siblings = siblings.orEmpty(),
    ) else remoteKeys) { key ->
        // Encore's page scrolls to whatever takes focus; its rows find their own cards.
        if (encoreTv) return@RemoteOrder
        val (pane, index) = detailRemoteTarget(key, marquee, detail, split != null, childColumns, tabletop != null)
        if (pane != DetailPane.Top) scope.launch { (if (pane == DetailPane.Children) childList else remoteList).scrollToItem(index) }
    }
    val actions: @Composable (wide: Boolean) -> Unit = { wide ->
                Actions(vm = vm, item = item, annotations = annotations, onAnnotations = { annotations = it },
                    onAnnotationsRevert = { list, attempted ->
                        annotations = annotations?.let { now ->
                            when {
                                list == "watchlist" && now.watchlist == attempted -> now.copy(watchlist = !attempted)
                                list == "favorite" && now.favorite == attempted -> now.copy(favorite = !attempted)
                                else -> now
                            }
                        }
                    }, files = if (item.isPlayableVideo && best != null) listOf(best) else detail.files,
                    seriesPlayback = seriesPlayback, resumeMs = resumeMs, canResume = canResume,
                    trackChoices = trackChoices, requestInitialFocus = formFactor == FormFactor.Television,
                    reading = detail.reading, onPlay = onPlay, onViewPhoto = onViewPhoto,
                    onRead = onRead, onReadPdf = onReadPdf,
                    onMakeChannel = onMakeChannel, onWatchedChanged = onWatchedChanged, wide = wide,
                    primaryFocus = primaryFocus, binge = binge)
    }
    val tags: @Composable () -> Unit = { if (item.capabilities.tags && (item.kind == "movie" || item.kind == "show")) ItemTagsSection(vm, item.id) }
    val offload: @Composable () -> Unit = { if (item.hasOffloadedLeaves) OffloadSection(vm, item, onReload = onWatchedChanged) }
    val bingeStrip: @Composable () -> Unit = { binge?.let { BingeSection(vm, it, primaryFocus) } }
    val mediaFocus = remember { FocusRequester() }
    val selection = best?.takeIf { item.isPlayableVideo }?.let { file ->
        val chosen = (trackChoices[file.id] ?: PreplayTracks.NONE).withCurrentSubtitles(file.subtitle_streams)
        marqueeSelectionLine(
            file,
            chosen,
            if (detail.files.size > 1) "${detail.files.indexOfFirst { it.id == file.id } + 1}" else null,
        )
    }
    val onSelection: () -> Unit = {
        // Opens the existing picker: the Info section's version and
        // track choices, scrolled into view with focus moved there.
        val target = detailRemoteTarget("choice:Version", marquee, detail, split != null, childColumns, tabletop != null).second
        scope.launch {
            remoteList.animateScrollToItem(target)
            runCatching { mediaFocus.requestFocus() }
        }
    }
    val headerSection: androidx.compose.foundation.lazy.LazyListScope.() -> Unit = {
        item {
            // The header's stateful parts (the actions' pending writes, the
            // tags, the offload poll, the binge strip's dialogs) move between the flat and half-folded
            // header instead of starting again when the hinge moves.
            val actionsNow by androidx.compose.runtime.rememberUpdatedState(actions)
            val movableActions = remember { androidx.compose.runtime.movableContentOf { wide: Boolean -> actionsNow(wide) } }
            val movableTags = rememberMovable(tags)
            val movableOffload = rememberMovable(offload)
            val movableBinge = rememberMovable(bingeStrip)
            if (tabletop != null) {
                DetailTabletopBelow(
                    detail = detail,
                    best = best,
                    marquee = marquee,
                    side = side,
                    annotations = annotations,
                    selection = if (marquee) selection else null,
                    onSelection = onSelection,
                    onOpenItem = onOpenItem,
                    actions = { movableActions(true) },
                    tags = movableTags,
                    offload = movableOffload,
                    binge = movableBinge,
                )
            } else if (marquee) {
                MarqueeDetailHeader(
                    detail = detail,
                    best = best,
                    durationMs = durationMs,
                    annotations = annotations,
                    side = side,
                    formFactor = formFactor,
                    selection = selection,
                    onSelection = onSelection,
                    onOpenItem = onOpenItem,
                    onBack = onBack,
                    actions = { movableActions(false) },
                    extras = {
                        movableTags()
                        movableOffload()
                        movableBinge()
                    },
                )
            } else {
                if (meridian && item.backdrop != null) {
                    Box(Modifier.fillMaxWidth().height(if (formFactor == FormFactor.Compact) 180.dp else 260.dp)) {
                        NetworkImage(imageUrl(item.backdrop), Modifier.fillMaxSize())
                        Box(Modifier.fillMaxSize().background(androidx.compose.ui.graphics.Brush.verticalGradient(listOf(MaterialTheme.colorScheme.background.copy(alpha = .3f), MaterialTheme.colorScheme.background))))
                        DetailBackButton(onBack)
                    }
                } else Box(Modifier.fillMaxWidth().height(70.dp)) { DetailBackButton(onBack) }
                Column(Modifier.fillMaxWidth().padding(horizontal = side), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    if (detail.ancestors.isNotEmpty()) AncestorBreadcrumb(detail.ancestors, onOpenItem)
                    Row(horizontalArrangement = Arrangement.spacedBy(18.dp), verticalAlignment = Alignment.Top) {
                        NetworkImage(imageUrl(item.poster ?: item.backdrop), Modifier.width(if (formFactor == FormFactor.Television) 160.dp else 82.dp).aspectRatio(2f / 3f).clip(MaterialTheme.shapes.medium))
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            DetailTitle(item, titleLogoSize(formFactor)) { Text(item.title, style = MaterialTheme.typography.headlineMedium) }
                            Text(metaLine(item, best?.duration_ms ?: durationMs), color = Muted, style = MaterialTheme.typography.bodySmall)
                            best?.let { file ->
                                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    detailMediaFacts(file).forEach { MediaFactChip(it, ground = Bg) }
                                }
                                if (item.isPlayableVideo) Text(englishAvailability(file), color = Muted, style = MaterialTheme.typography.bodySmall)
                            }
                            annotations?.ratings?.takeIf { it.isNotEmpty() }?.let { ratings ->
                                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    ratings.forEach { RatingChip(it) }
                                }
                            }
                            movableTags()
                        }
                    }
                    item.overview?.takeIf { it.isNotBlank() }?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium) }
                    movableOffload()
                    movableBinge()
                    movableActions(false)
                }
            }
        }
    }

    @Composable
    fun MediaInfo() {
        Column(Modifier.then(if (marquee) Modifier.focusRequester(mediaFocus) else Modifier).padding(horizontal = side, vertical = 22.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (marquee) {
                // Contract: the section is "Info"; a sub-label stays where it says more.
                Text("Info", style = MaterialTheme.typography.titleMedium)
                best?.takeIf { item.isPlayableVideo }?.let { Text(englishAvailability(it), color = Muted, style = MaterialTheme.typography.bodySmall) }
                when {
                    item.isAudiobook -> "Parts & chapters"
                    detail.files.size > 1 -> "Versions"
                    else -> null
                }?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelLarge) }
            } else {
                Text(
                    when {
                        item.isAudiobook -> "Parts & chapters"
                        detail.files.size > 1 -> "Versions"
                        else -> "Media"
                    },
                    style = MaterialTheme.typography.titleMedium,
                )
            }
            if (item.isPlayableVideo && detail.files.size > 1 && best != null) {
                ChoicePicker(label = "Version", value = best, options = detail.files, optionLabel = { it.filename }, onSelect = { selectedVersion = it.id }, optionDetail = { it.dv_facts })
            }
            (if (item.isPlayableVideo && best != null) listOf(best) else detail.files).forEachIndexed { index, file ->
                val chosen = (trackChoices[file.id] ?: PreplayTracks.NONE)
                    .withCurrentSubtitles(file.subtitle_streams)
                VersionCard(
                    vm = vm,
                    file = file,
                    showPlay = !item.isPlayableVideo && !item.isBook && detail.files.size > 1 && file.available,
                    playStartMs = if (item.isAudiobook && canResume && best?.id == file.id) {
                        audiobookLocalPosition(resumeMs, file.part_offset_ms)
                    } else {
                        0L
                    },
                    onPlay = { startMs ->
                        onPlay(
                            item.id,
                            file.id,
                            if (item.isAudiobook) startMs else if (canResume) resumeMs else 0L,
                            chosen,
                        )
                    },
                    label = if (detail.files.size > 1) (if (item.isAudiobook) "Part ${index + 1}" else "Version ${index + 1}") else null,
                    showChapters = item.isAudiobook,
                    // A video's tracks are a choice; an audiobook part
                    // or a book has nothing here worth a picker.
                    showTracks = item.isPlayableVideo,
                    tracks = chosen,
                    onSubtitlesChanged = onWatchedChanged,
                    onTracks = { picked ->
                        trackChoices = trackChoices + (file.id to picked)
                    },
                )
            }
        }
    }
        val mediaSection: androidx.compose.foundation.lazy.LazyListScope.() -> Unit = { if (detail.files.isNotEmpty()) item { MediaInfo() } }

        val editionsSection: androidx.compose.foundation.lazy.LazyListScope.() -> Unit = {
        if (detail.editions.isNotEmpty()) {
            item {
                Text(
                    "Other editions",
                    style = MaterialTheme.typography.titleMedium,
                    modifier = Modifier.padding(start = side, end = side, top = 16.dp, bottom = 10.dp),
                )
            }
            item {
                LazyRow(
                    contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = side),
                    horizontalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    items(detail.editions, key = { it.id }) { edition ->
                        CompositionLocalProvider(LocalRemoteItemPrefix provides "detail-edition") {
                        PosterCard(edition, width = if (formFactor == FormFactor.Television) 166.dp else 132.dp) {
                            onOpenItem(edition.id)
                        }
                        }
                    }
                }
            }
        }
        }

        fun playEpisode(child: Item) {
            if (startingEpisodeId != null) return
            startingEpisodeId = child.id
            scope.launch {
                val result = try { catchingUnlessCancelled { vm.episodePlayback(child) }.getOrNull() }
                finally { startingEpisodeId = null }
                if (result != null) {
                    val target = result.playback
                    // A different item: its own defaults apply.
                    onPlay(target.itemId, target.fileId, target.startMs, PreplayTracks.NONE)
                } else {
                    onOpenItem(child.id)
                }
            }
        }

        val childrenSection: androidx.compose.foundation.lazy.LazyListScope.() -> Unit = {
        if (detail.children.isNotEmpty()) {
            item {
                Text(
                    childrenHeading(item.kind),
                    style = MaterialTheme.typography.titleMedium,
                    modifier = Modifier.padding(start = side, end = side, top = 16.dp, bottom = 10.dp),
                )
            }
            if (detail.children.firstOrNull()?.kind == "episode") {
                items(detail.children, key = { it.id }) { child ->
                    val badge = bingeBadge(binge?.status, child.season_number ?: 0, child.episode_number ?: 0, child.id, binge?.people.orEmpty())
                    EpisodeRow(child, side, starting = startingEpisodeId == child.id, compact = tabletop != null, badge = badge) {
                        playEpisode(child)
                    }
                }
            } else if (split != null) {
                items(detail.children.chunked(childColumns), key = { row -> "child-row:${row.first().id}" }) { row ->
                    Row(
                        Modifier.padding(start = side, end = side, bottom = 16.dp),
                        horizontalArrangement = Arrangement.spacedBy(DetailChildGap),
                    ) {
                        row.forEach { child ->
                            CompositionLocalProvider(LocalRemoteItemPrefix provides "detail-child") {
                                PosterCard(child, width = DetailChildWidth) { onOpenItem(child.id) }
                            }
                        }
                    }
                }
            } else {
                item {
                    LazyRow(
                        contentPadding = androidx.compose.foundation.layout.PaddingValues(horizontal = side),
                        horizontalArrangement = Arrangement.spacedBy(16.dp),
                    ) {
                        items(detail.children, key = { it.id }) { child ->
                            CompositionLocalProvider(LocalRemoteItemPrefix provides "detail-child") {
                            PosterCard(child, width = if (formFactor == FormFactor.Television) 166.dp else 132.dp) {
                                onOpenItem(child.id)
                            }
                            }
                        }
                    }
                }
            }
        }
        }

    if (encoreTv || touch) {
        val file = playbackFile(item, if (item.isPlayableVideo && best != null) listOf(best) else detail.files, if (canResume) resumeMs else 0L)
        val first = if (item.isAudiobook) detail.files.firstOrNull { it.available } ?: file else file
        fun play(target: MediaFileDto, fromMs: Long) = onPlay(item.id, target.id, fromMs, trackChoices[target.id] ?: PreplayTracks.NONE)
        val chosen = best?.let { (trackChoices[it.id] ?: PreplayTracks.NONE).withCurrentSubtitles(it.subtitle_streams) } ?: PreplayTracks.NONE
        val onTracks: (PreplayTracks) -> Unit = { picked -> best?.let { trackChoices = trackChoices + (it.id to picked) } }
        val onPrimary: (() -> Unit)? = when {
            item.kind == "photo" -> ({ onViewPhoto(item.id) })
            item.isBook -> null
            // A show's or season's episode is another item, with its own defaults.
            seriesPlayback != null -> ({ seriesPlayback.playback.let { onPlay(it.itemId, it.fileId, it.startMs, PreplayTracks.NONE) } })
            file != null && item.isPlayable -> ({ play(file, if (!canResume) 0L else if (item.isAudiobook) audiobookLocalPosition(resumeMs, file.part_offset_ms) else resumeMs) })
            else -> null
        }
        val onStartOver: (() -> Unit)? = if (canResume && first != null && item.isPlayable && shared?.notice == null) ({ play(first, 0L) }) else null
        // The same starts, as the companion remote asks for them from a page of another server's title.
        val remoteStart: ((Boolean) -> RemoteDeferredEffect?)? = shared?.takeIf { it.notice == null }?.let { page ->
            { fromStart ->
                when {
                    seriesPlayback != null -> seriesPlayback.playback.let { page.remotePlay(it.itemId, it.fileId, if (fromStart) 0L else it.startMs, PreplayTracks.NONE) }
                    file != null && item.isPlayable -> page.remotePlay(item.id, file.id, if (fromStart || !canResume) 0L else resumeMs, trackChoices[file.id] ?: PreplayTracks.NONE)
                    else -> null
                }
            }
        }
        val media: (@Composable () -> Unit)? = if (item.isPlayableVideo || detail.files.isEmpty()) null else ({ MediaInfo() })
        if (touch) {
            // A book is read here, and nowhere else in Encore.
            val book = file?.takeIf { item.isBook }?.let { book ->
                when {
                    book.isPdfBook && book.available && book.size in 1L..MAX_PDF_READER_BYTES -> "Read PDF" to { onReadPdf(book.id, book.size) }
                    offersBookReader(formFactor, book) -> bookReadingLabel(detail.reading, book) to { onRead(item.id, book.id) }
                    else -> null
                }
            }
            EncoreTouchDetail(
                vm = vm, detail = detail, best = best, file = file, durationMs = durationMs,
                annotations = annotations, onAnnotations = { annotations = it }, listedId = listedId,
                seriesPlayback = seriesPlayback, pending = seriesPending && item.kind in setOf("show", "season"), canResume = canResume,
                tracks = chosen, onTracks = onTracks, onVersion = { selectedVersion = it },
                binge = binge, primaryFocus = primaryFocus,
                primary = if (item.isBook) book else onPrimary?.let { encorePlayLabel(item, seriesPlayback, canResume) to it },
                notice = if (item.isBook && file != null && book == null) unreadableBook(file) else null,
                onStartOver = onStartOver ?: seriesPlayback?.playback?.takeIf { it.startMs > 0 }?.let { ({ onPlay(it.itemId, it.fileId, 0L, PreplayTracks.NONE) }) },
                onOpenItem = onOpenItem, onPlayEpisode = ::playEpisode, startingEpisodeId = startingEpisodeId,
                onMakeChannel = onMakeChannel, onReload = onWatchedChanged, onBack = onBack,
                split = split, tabletop = tabletop, media = media, modifier = paneNodeModifier, shared = shared, remoteStart = remoteStart,
            )
            return
        }
        EncoreDetail(
            vm = vm, detail = detail, best = best, durationMs = durationMs,
            annotations = annotations, onAnnotations = { annotations = it }, listedId = listedId,
            siblings = siblings, seriesPlayback = seriesPlayback,
            pending = seriesPending && item.kind in setOf("show", "season"), canResume = canResume,
            tracks = chosen, onTracks = onTracks,
            onVersion = { selectedVersion = it },
            binge = binge, primaryFocus = primaryFocus,
            onPrimary = onPrimary, onStartOver = onStartOver,
            onOpenItem = onOpenItem, onReload = onWatchedChanged,
            media = media, shared = shared, remoteStart = remoteStart,
        )
        return
    }
    Box(Modifier.fillMaxSize().then(paneNodeModifier)) {
        if (split == null) {
            // Flat and half folded share this one list, so its scroll and its
            // items' state carry across the hinge; half folded it starts
            // below the hinge and the upper half is drawn over the space above.
            LazyColumn(Modifier.fillMaxSize().padding(top = tabletop?.listTop ?: 0.dp).navigationBarsPadding(), state = remoteList) {
                headerSection()
                if (!marquee) mediaSection()
                editionsSection()
                childrenSection()
                // Marquee: technical detail sits below the episodes, as "Info".
                if (marquee) mediaSection()
                if (tabletop != null && synopsisClipped) item.overview?.takeIf { it.isNotBlank() }?.let { overview ->
                    item(key = "detail:synopsis") { DetailTabletopSynopsis(overview, side) }
                }
                item { Spacer(Modifier.height(32.dp + LocalShellInsets.current.bottom)) }
            }
            tabletop?.let { arrangement ->
                DetailTabletopTop(
                    item = item,
                    meta = metaLine(item, best?.duration_ms ?: durationMs),
                    side = side,
                    onBack = onBack,
                    onSynopsisClipped = { synopsisClipped = it },
                    modifier = Modifier.fillMaxWidth().height(arrangement.top),
                )
            }
        } else {
            // Every section the single column draws, in the same order, with
            // the children moved to their own pane right of the hinge.
            Row(Modifier.fillMaxSize()) {
                LazyColumn(Modifier.width(split.firstWidth).fillMaxHeight().navigationBarsPadding(), state = remoteList) {
                    headerSection()
                    mediaSection()
                    editionsSection()
                    item { Spacer(Modifier.height(32.dp + LocalShellInsets.current.bottom)) }
                }
                Spacer(Modifier.width(split.gap))
                LazyColumn(Modifier.weight(1f).fillMaxHeight().navigationBarsPadding(), state = childList) {
                    // Level with the details: clear the status bar as they do.
                    item { Spacer(Modifier.padding(bottom = 24.dp).windowInsetsTopHeight(WindowInsets.statusBars)) }
                    childrenSection()
                    item { Spacer(Modifier.height(32.dp + LocalShellInsets.current.bottom)) }
                }
            }
        }
    }
}

/**
 * The page's own controls in drawn order. Standard and Meridian draw the
 * binge strip above the actions; Marquee (flat or split at a hinge) and the
 * half-folded page draw it below them, with the header's extras, so callers
 * pass [marquee] true for either. An episode page's binge key is Skip, the
 * last action. Marquee draws no Back control on a television, where the
 * remote's own Back does it, so callers pass [back] false there.
 */
internal fun detailActionKeys(
    marquee: Boolean,
    play: Boolean,
    startOver: Boolean,
    lists: Boolean,
    binge: List<String>,
    bingeIsStrip: Boolean,
    back: Boolean = true,
): List<String> = buildList {
    if (back) add("detail:back")
    if (bingeIsStrip && !marquee) addAll(binge)
    if (play) add("detail:play")
    if (startOver) add("detail:start-over")
    if (lists) { add("detail:watchlist"); add("detail:favorite") }
    if (!bingeIsStrip || marquee) addAll(binge)
}

/**
 * Companion-remote key order for the detail page: it follows the drawn order.
 * Standard and Meridian draw the audio/subtitle/version pickers above the
 * editions and children; Marquee draws them last, so its pickers come last.
 */
internal fun detailRemoteKeys(marquee: Boolean, actions: List<String>, choices: List<String>, detail: ItemDetail): List<String> {
    val editions = detail.editions.map { "detail-edition:${it.id}" }
    val children = detail.children.map { if (it.kind == "episode") "detail-episode:${it.id}" else "detail-child:${it.id}" }
    return if (marquee) actions + editions + children + choices else actions + choices + editions + children
}

/** The fold-split series page's two panes (docs/clients/ANDROID-FOLDABLES.md). */
internal data class DetailSplit(val firstWidth: Dp, val gap: Dp)

/** The details pane's least usable width: the action row, two lines of title, a readable synopsis. */
internal val DetailMinFirstPane = 300.dp

/** The episode pane's least width: a 142 dp still and a title beside it. */
internal val DetailMinSecondPane = 320.dp

/**
 * Two panes split at a vertical hinge, or null for today's single column.
 *
 * Only a page with children (episodes, seasons, parts) splits, and only at a
 * hinge that runs top to bottom through this page, flat or half open. When
 * the hinge leaves either side narrower than its least width, the page keeps
 * one column: a wide navigation rail (Meridian's 208 dp) next to an 850 dp
 * inner screen leaves about 220 dp left of the fold, too narrow for the
 * details, and a split anywhere but the hinge would put the hinge through a
 * pane. A television never splits.
 */
internal fun detailSplit(width: Dp, fold: FoldSpanDp?, hasChildren: Boolean, television: Boolean): DetailSplit? {
    if (television || !hasChildren || fold == null || fold.axis != FoldAxis.Vertical) return null
    if (fold.start < DetailMinFirstPane || width - fold.end < DetailMinSecondPane) return null
    return DetailSplit(firstWidth = fold.start, gap = fold.end - fold.start)
}

/**
 * The half-folded page (docs/clients/ANDROID-FOLDABLES.md §5): the artwork and
 * the words above the hinge, [top] tall from the page's top; the list from
 * [listTop] down. Between them the hinge and [DetailHingeMargin] each side
 * stay empty.
 */
internal data class DetailTabletop(val top: Dp, val listTop: Dp)

/** Above the hinge: Back, two lines of 32 sp title, the meta line and a line of synopsis. */
internal val DetailTabletopMinTop = 240.dp

/** Below it: the 56 dp primary action, a row of the others, and the first rows of the list. */
internal val DetailTabletopMinBelow = 240.dp

/** Kept clear each side of the hinge. */
internal val DetailHingeMargin = 8.dp

/**
 * The half-folded arrangement, or null for the page as it is flat.
 *
 * Only at a half-open hinge running side to side through this page (a
 * clamshell propped up, a book foldable on a table), never on a television
 * and never with the hinge flat. Photos and books keep the flat page: a
 * photo's page is its picture and a book's is its reader, with no artwork
 * and synopsis to lead with. Either side shorter than its least height keeps
 * the flat page too.
 */
internal fun detailTabletop(height: Dp, fold: FoldSpanDp?, kind: String, television: Boolean): DetailTabletop? {
    if (television || fold == null || fold.axis != FoldAxis.Horizontal || fold.state != FoldState.HalfOpened) return null
    if (kind == "photo" || kind == "book") return null
    val top = fold.start - DetailHingeMargin
    val listTop = fold.end + DetailHingeMargin
    if (top < DetailTabletopMinTop || height - listTop < DetailTabletopMinBelow) return null
    return DetailTabletop(top, listTop)
}

/**
 * Which part of the page a companion-remote key scrolls. [Top] is the
 * half-folded page's upper half, which holds Back and never scrolls.
 */
internal enum class DetailPane { Main, Children, Top }

/** Poster width and gap in the split page's grid of seasons. */
internal val DetailChildWidth = 132.dp
internal val DetailChildGap = 16.dp

/** How many posters fit across the right pane between its [side] margins. */
internal fun detailChildColumns(paneWidth: Dp, side: Dp): Int =
    ((paneWidth - side * 2 + DetailChildGap) / (DetailChildWidth + DetailChildGap)).toInt().coerceAtLeast(1)

/**
 * Which list a companion-remote key scrolls, and to which item. One column:
 * [detailRemoteListIndex]. Split: the children pane starts with a spacer and
 * its heading; the details pane is the header, the media section and the
 * editions, in that order whatever the layout. Half folded: Back is above the
 * hinge and scrolls nothing; every other key is in the list below, whose items
 * are the single column's (its first holds the actions and the rest of the
 * header).
 */
internal fun detailRemoteTarget(key: String, marquee: Boolean, detail: ItemDetail, split: Boolean, childColumns: Int = 1, tabletop: Boolean = false): Pair<DetailPane, Int> {
    if (tabletop && key == "detail:back") return DetailPane.Top to 0
    if (!split) return DetailPane.Main to detailRemoteListIndex(key, marquee, detail)
    val episode = detail.children.indexOfFirst { "detail-episode:${it.id}" == key }
    val child = detail.children.indexOfFirst { "detail-child:${it.id}" == key }
    val edition = detail.editions.any { "detail-edition:${it.id}" == key }
    val mediaOffset = if (detail.files.isNotEmpty()) 1 else 0
    return when {
        episode >= 0 -> DetailPane.Children to 2 + episode
        child >= 0 -> DetailPane.Children to 2 + child / childColumns.coerceAtLeast(1)
        edition -> DetailPane.Main to 1 + mediaOffset + 1
        key.startsWith("choice:") -> DetailPane.Main to 1
        else -> DetailPane.Main to 0
    }
}

/** The LazyColumn item a companion-remote key scrolls to. */
internal fun detailRemoteListIndex(key: String, marquee: Boolean, detail: ItemDetail): Int {
    val episode = detail.children.indexOfFirst { "detail-episode:${it.id}" == key }
    val child = detail.children.indexOfFirst { "detail-child:${it.id}" == key }
    val edition = detail.editions.any { "detail-edition:${it.id}" == key }
    val mediaOffset = if (detail.files.isNotEmpty() && !marquee) 1 else 0
    val editionOffset = if (detail.editions.isNotEmpty()) 2 else 0
    val childItems = when {
        detail.children.isEmpty() -> 0
        detail.children.first().kind == "episode" -> 1 + detail.children.size
        else -> 2
    }
    return when {
        marquee && key.startsWith("choice:") -> 1 + editionOffset + childItems
        episode >= 0 -> 1 + mediaOffset + editionOffset + 1 + episode
        child >= 0 -> 1 + mediaOffset + editionOffset + 1
        edition -> 1 + mediaOffset + 1
        key.startsWith("choice:") -> 1
        else -> 0
    }
}

internal fun compactDetailFacts(item: Item, durationMs: Long?): List<String> = buildList {
    if (item.kind == "episode" && item.season_number != null && item.episode_number != null) {
        add("S${item.season_number} E${item.episode_number}")
    }
    item.year?.let { add(it.toString()) }
    durationMs?.takeIf { it > 0 }?.let { add(compactRuntimeLabel(it)) }
    addAll(item.tags.take(2))
}

@Composable
internal fun AncestorBreadcrumb(
    ancestors: List<Item>,
    onOpenItem: (Long) -> Unit,
    modifier: Modifier = Modifier,
) {
    LazyRow(
        modifier = modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        itemsIndexed(ancestors, key = { _, ancestor -> ancestor.id }) { index, ancestor ->
            if (index > 0) {
                Text(
                    "/",
                    color = Muted,
                    style = MaterialTheme.typography.labelMedium,
                    modifier = Modifier.padding(horizontal = 2.dp),
                )
            }
            Text(
                ancestor.title,
                color = Accent,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier
                    .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.04f)
                    .clickable { onOpenItem(ancestor.id) }
                    .padding(horizontal = 6.dp, vertical = 4.dp),
            )
        }
    }
}

@Composable
private fun Actions(
    vm: AppViewModel,
    item: Item,
    annotations: ItemAnnotations?,
    onAnnotations: (ItemAnnotations) -> Unit,
    onAnnotationsRevert: (list: String, attempted: Boolean) -> Unit,
    files: List<MediaFileDto>,
    seriesPlayback: EpisodePlaybackTarget?,
    resumeMs: Long,
    canResume: Boolean,
    trackChoices: Map<Long, PreplayTracks>,
    requestInitialFocus: Boolean,
    reading: ReadingState?,
    onPlay: (Long, Long, Long, PreplayTracks) -> Unit,
    onViewPhoto: (Long) -> Unit,
    onRead: (itemId: Long, fileId: Long) -> Unit,
    onReadPdf: (fileId: Long, expectedSize: Long) -> Unit,
    onMakeChannel: (Item) -> Unit,
    onWatchedChanged: () -> Unit,
    /** The primary action across the whole width at 56 dp, the others in a row under it (the half-folded page). */
    wide: Boolean = false,
    primaryFocus: FocusRequester,
    binge: BingeShowState?,
) {
    val scope = rememberCoroutineScope()
    var listBusy by remember(item.id) { mutableStateOf(emptySet<String>()) }
    val formFactor = currentFormFactor()
    var changingWatch by remember { mutableStateOf(false) }
    val playable = playbackFile(item, files, if (canResume) resumeMs else 0L)
    val startOverFile = if (item.isAudiobook) files.firstOrNull { it.available } ?: playable else playable
    val localResume = if (item.isAudiobook) {
        audiobookLocalPosition(resumeMs, playable?.part_offset_ms ?: 0L)
    } else {
        resumeMs
    }
    // Play means "play the file the track picker below is describing", so the
    // two have to read the same choice.
    val chosenTracks = playable?.let { trackChoices[it.id] } ?: PreplayTracks.NONE
    val download = rememberDetailDownload(vm, item, playable)
    // The one accent-filled action, drawn first: in the row, or across the
    // width above it when [wide].
    val primary: (@Composable (Modifier) -> Unit)? = when {
        item.kind == "photo" -> { modifier ->
            DetailPrimaryActionButton(
                onClick = { onViewPhoto(item.id) },
                requestInitialFocus = requestInitialFocus,
                focusRequester = primaryFocus,
                modifier = modifier,
            ) {
                Icon(Icons.Filled.Image, contentDescription = null)
                Text("  View full size")
            }
        }
        item.isBook && playable != null && formFactor != FormFactor.Television -> when {
            playable.isPdfBook && playable.available && playable.size in 1L..MAX_PDF_READER_BYTES -> { modifier ->
                DetailPrimaryActionButton(
                    onClick = { onReadPdf(playable.id, playable.size) },
                    requestInitialFocus = requestInitialFocus,
                    focusRequester = primaryFocus,
                    modifier = modifier,
                ) { Text("Read PDF", fontWeight = FontWeight.SemiBold) }
            }
            offersBookReader(formFactor, playable) -> { modifier ->
                DetailPrimaryActionButton(
                    onClick = { onRead(item.id, playable.id) },
                    requestInitialFocus = requestInitialFocus,
                    focusRequester = primaryFocus,
                    modifier = modifier,
                ) { Text(bookReadingLabel(reading, playable), fontWeight = FontWeight.SemiBold) }
            }
            else -> null
        }
        item.isBook -> null
        seriesPlayback != null -> { modifier ->
            DetailPrimaryActionButton(
                onClick = {
                    val target = seriesPlayback.playback
                    // A show/season page plays an episode that is a
                    // different item, with its own detail screen and its
                    // own defaults.
                    onPlay(target.itemId, target.fileId, target.startMs, PreplayTracks.NONE)
                },
                requestInitialFocus = requestInitialFocus,
                focusRequester = primaryFocus,
                remoteKey = "detail:play",
                modifier = modifier,
            ) {
                Icon(Icons.Filled.PlayArrow, contentDescription = null, modifier = Modifier.size(20.dp))
                Text("  ${seriesPlayLabel(seriesPlayback)}", fontWeight = FontWeight.SemiBold)
            }
        }
        playable != null && item.isPlayable -> { modifier ->
            DetailPrimaryActionButton(
                onClick = {
                    onPlay(item.id, playable.id, if (canResume) localResume else 0L, chosenTracks)
                },
                requestInitialFocus = requestInitialFocus,
                focusRequester = primaryFocus,
                remoteKey = "detail:play",
                modifier = modifier,
            ) {
                Icon(Icons.Filled.PlayArrow, contentDescription = null, modifier = Modifier.size(20.dp))
                Text(if (canResume) "  Resume  ${formatTime(resumeMs)}" else "  Play", fontWeight = FontWeight.SemiBold)
            }
        }
        else -> null
    }
    val rest: androidx.compose.foundation.lazy.LazyListScope.() -> Unit = {
        if (item.kind == "photo") {
            // Its only action is the primary one.
        } else if (item.isBook) {
            if (playable != null && formFactor != FormFactor.Television) {
                if (primary == null) {
                    item {
                        Text(
                            unreadableBook(playable),
                            color = Muted,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
                download?.let { downloadButton(it) }
                download?.error?.let { message ->
                    item {
                        Text(
                            message,
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }
        } else if (seriesPlayback != null) {
            // Its only action of this kind is the primary one.
        } else if (playable != null && item.isPlayable) {
            if (canResume) {
                item {
                    TvOutlinedButton(modifier = Modifier.remoteAction("detail:start-over", "Start over") { val file = startOverFile?.id ?: playable.id; onPlay(item.id, file, 0L, trackChoices[file] ?: PreplayTracks.NONE); RemoteOutcome.Applied }, onClick = {
                        val file = startOverFile?.id ?: playable.id
                        onPlay(item.id, file, 0L, trackChoices[file] ?: PreplayTracks.NONE)
                    }) {
                        Icon(Icons.Filled.Refresh, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text("  Start over")
                    }
                }
            }
            if (download != null) {
                downloadButton(download)
                download.error?.let { message ->
                    item {
                        Text(
                            message,
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }
        }

        if (formFactor != FormFactor.Television && item.kind in setOf("movie", "show", "episode")) {
            item {
                TvOutlinedButton(onClick = { onMakeChannel(item) }) {
                    Text("Make channel")
                }
            }
        }

        annotations?.let { a ->
            // One write per list at a time; a failure undoes only its own
            // field, and only while that field still shows its change.
            fun toggle(list: String) {
                if (list in listBusy) return
                listBusy = listBusy + list
                val target = if (list == "watchlist") !a.watchlist else !a.favorite
                onAnnotations(if (list == "watchlist") a.copy(watchlist = target) else a.copy(favorite = target))
                scope.launch {
                    val ok = catchingUnlessCancelled { vm.setListed(item.id, list, target) }.isSuccess
                    if (ok) vm.refreshLists() else onAnnotationsRevert(list, target)
                    listBusy = listBusy - list
                }
            }
            item {
                TvOutlinedButton(
                    modifier = Modifier.remoteAction("detail:watchlist", if (a.watchlist) "On watchlist" else "Watchlist") { toggle("watchlist"); RemoteOutcome.Applied },
                    onClick = { toggle("watchlist") },
                ) {
                    Icon(if (a.watchlist) Icons.Filled.Bookmark else Icons.Filled.BookmarkBorder, contentDescription = null, modifier = Modifier.size(18.dp))
                    Text(if (a.watchlist) "  On watchlist" else "  Watchlist")
                }
            }
            item {
                TvOutlinedButton(
                    modifier = Modifier.remoteAction("detail:favorite", if (a.favorite) "Favorited" else "Favorite") { toggle("favorite"); RemoteOutcome.Applied },
                    onClick = { toggle("favorite") },
                ) {
                    Icon(if (a.favorite) Icons.Filled.Favorite else Icons.Filled.FavoriteBorder, contentDescription = null, modifier = Modifier.size(18.dp))
                    Text(if (a.favorite) "  Favorited" else "  Favorite")
                }
            }
        }

        val rollup = item.rollup
        val watched = item.watch?.watched == true
        if (rollup != null) {
            if (rollup.leaves > rollup.watched) {
                item {
                    TvTextButton(enabled = !changingWatch, onClick = {
                        changingWatch = true
                        scope.launch { catchingUnlessCancelled { vm.setWatched(item.id, true) }; changingWatch = false; onWatchedChanged() }
                    }) {
                        Icon(Icons.Filled.CheckCircle, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text("  ${markWatchedLabel(item.kind)}")
                    }
                }
            }
            if (rollup.watched > 0) {
                item {
                    TvTextButton(enabled = !changingWatch, onClick = {
                        changingWatch = true
                        scope.launch { catchingUnlessCancelled { vm.setWatched(item.id, false) }; changingWatch = false; onWatchedChanged() }
                    }) {
                        Icon(Icons.Filled.Refresh, contentDescription = null, modifier = Modifier.size(18.dp))
                        Text("  ${markUnwatchedLabel(item.kind)}")
                    }
                }
            }
        } else if (item.kind != "photo" && !item.isBook) {
            item {
                TvTextButton(enabled = !changingWatch, onClick = {
                    changingWatch = true
                    scope.launch { catchingUnlessCancelled { vm.setWatched(item.id, !watched) }; changingWatch = false; onWatchedChanged() }
                }) {
                    Icon(
                        if (watched) Icons.Filled.Refresh else Icons.Filled.CheckCircle,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Text(if (watched) "  Mark unwatched" else "  Mark watched")
                }
            }
        }

        // Skip this episode, beside the watched controls, for an active member.
        if (binge != null && binge.context.kind == "episode") {
            item { BingeSkipButton(vm, binge) }
        }
    }
    val rowPadding = PaddingValues(horizontal = 8.dp, vertical = 6.dp)
    if (wide && primary != null) {
        Column(Modifier.padding(top = 16.dp)) {
            primary(Modifier.padding(horizontal = 8.dp, vertical = 6.dp).fillMaxWidth().heightIn(min = DetailWideActionHeight))
            LazyRow(contentPadding = rowPadding, horizontalArrangement = Arrangement.spacedBy(10.dp)) { rest() }
        }
    } else {
        LazyRow(
            Modifier.padding(top = 16.dp),
            contentPadding = rowPadding,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            primary?.let { item { it(Modifier) } }
            rest()
        }
    }
}

/** What the download button of a title says and does now. */
internal class DetailDownload(val label: String, val enabled: Boolean, val error: String?, val press: () -> Unit)

/**
 * The download of a title's [playable] file, video or book; null where there
 * is none to offer. The current package builder prices and encodes a video
 * ladder. Audio-only offline packages need their own contract; do not offer a
 * button that reserves video-sized quota and then cannot finish.
 */
@Composable
internal fun rememberDetailDownload(vm: AppViewModel, item: Item, playable: MediaFileDto?): DetailDownload? {
    val context = androidx.compose.ui.platform.LocalContext.current
    val offlineRecords by vm.offlineRecords.collectAsStateWithLifecycle()
    val offlineBookRecords by vm.offlineBookRecords.collectAsStateWithLifecycle()
    val notificationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { /* denial is benign; Android still exposes foreground work */ }
    var downloadError by remember(item.id) { mutableStateOf<String?>(null) }
    if (playable == null || !item.capabilities.download) return null
    if (item.isBook) {
        if (currentFormFactor() == FormFactor.Television || !playable.supportsOfflineBookReader || !OfflineBooks.canUse(context)) return null
        val book = offlineBookRecords.firstOrNull {
            it.serverInstanceId == vm.serverInstanceId && it.userId == vm.currentUserId && it.fileId == playable.id
        }
        val again = book != null && book.state in setOf("failed", "missing")
        return DetailDownload(
            when {
                book == null -> "Download"
                book.isPlayable -> "Downloaded"
                again -> "Download again"
                else -> "Cancel download"
            },
            enabled = book?.isPlayable != true, error = downloadError,
        ) {
            if (book == null || again) downloadError = vm.queueOfflineBook(item, playable)
            else { downloadError = null; vm.removeOfflineBook(book) }
        }
    }
    if (!item.isPlayable || item.isAudiobook || !OfflineDownloads.canUse(context)) return null
    val offline = offlineRecords.firstOrNull {
        it.serverInstanceId == vm.serverInstanceId && it.userId == vm.currentUserId && it.fileId == playable.id
    }
    return DetailDownload(
        when {
            offline == null -> "Download"
            offline.isPlayable -> "Downloaded"
            offline.needsExplicitResume -> "Resume download"
            offline.state in setOf("failed", "missing") -> "Download again"
            else -> "Cancel download"
        },
        enabled = offline?.isPlayable != true, error = downloadError,
    ) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        when {
            offline == null || offline.state in setOf("failed", "missing") -> downloadError = vm.queueOffline(item, playable)
            offline.needsExplicitResume -> { downloadError = null; vm.resumeOffline(offline) }
            else -> { downloadError = null; vm.removeOffline(offline) }
        }
    }
}

private fun androidx.compose.foundation.lazy.LazyListScope.downloadButton(download: DetailDownload) = item {
    TvOutlinedButton(enabled = download.enabled, onClick = download.press) {
        Icon(Icons.Filled.Download, contentDescription = null, modifier = Modifier.size(18.dp))
        Text("  ${download.label}")
    }
}

/** The half-folded page's primary action height. */
internal val DetailWideActionHeight = 56.dp

internal fun bookReadingLabel(reading: ReadingState?, file: MediaFileDto): String {
    if (reading?.file_id != file.id) return "Read"
    if (reading.completed) return "Read again"
    val percent = (reading.progression.coerceIn(0.0, 1.0) * 100).roundToInt()
    return if (percent > 0) "Resume reading · $percent%" else "Read"
}

/** Why this device does not open a book. */
private fun unreadableBook(file: MediaFileDto): String =
    if (file.isPdfBook && file.size > MAX_PDF_READER_BYTES) "This PDF is larger than Cinema's 1 GiB reader limit."
    else if (!file.available) "This book is unavailable on the server."
    else "Cinema cannot read this book format on this device."

internal fun offersBookReader(formFactor: FormFactor, file: MediaFileDto): Boolean =
    formFactor != FormFactor.Television && file.available && file.supportsOnlineBookReader

private val MediaFileDto.isPdfBook: Boolean
    get() = filename.endsWith(".pdf", ignoreCase = true)
        || container.equals("pdf", ignoreCase = true)
        || reader?.format.equals("pdf", ignoreCase = true)

@Composable
internal fun DetailPrimaryActionButton(
    onClick: () -> Unit,
    requestInitialFocus: Boolean,
    modifier: Modifier = Modifier,
    remoteKey: String? = null,
    focusRequester: FocusRequester = remember { FocusRequester() },
    content: @Composable RowScope.() -> Unit,
) {
    RequestInitialFocus(focusRequester, enabled = requestInitialFocus)
    TvButton(
        onClick = onClick,
        modifier = modifier.focusRequester(focusRequester).then(if (remoteKey != null) Modifier.remoteAction(remoteKey, "Play") { onClick(); RemoteOutcome.Applied } else Modifier),
        content = content,
    )
}

@Composable
private fun VersionCard(
    vm: AppViewModel,
    file: MediaFileDto,
    showPlay: Boolean,
    playStartMs: Long,
    onPlay: (Long) -> Unit,
    label: String?,
    showChapters: Boolean,
    showTracks: Boolean,
    tracks: PreplayTracks,
    onTracks: (PreplayTracks) -> Unit,
    onSubtitlesChanged: () -> Unit,
) {
    Column(
        Modifier.fillMaxWidth().background(SurfaceHi, MaterialTheme.shapes.medium)
            .border(1.dp, Outline, MaterialTheme.shapes.medium).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(label ?: file.filename, style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f))
            if (!file.available) SpecChip("Missing", MaterialTheme.colorScheme.error)
            if (showPlay) TvOutlinedButton(onClick = { onPlay(playStartMs) }) { Text("Play") }
        }
        // Flat labelled sections with hairlines, not dot-separated strings.
        FactSection("Video", videoFacts(file))
        FactSection("Dolby Vision", dolbyVisionFacts(file))
        if (showTracks && file.video_codec != null && file.available) {
            PictureSection(vm, file)
        }
        FactSection("File", fileFacts(file))
        if (!file.available) {
            Text(
                file.missing_path ?: "This file is missing on the server and cannot be played.",
                color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodyMedium,
            )
        } else if (!file.probed) {
            Text("Media details have not been read yet; re-analyze it from the web admin.", color = MaterialTheme.colorScheme.error)
        }
        // Only a probed file has tracks to describe. An unprobed one would
        // otherwise report "No subtitles in this file" for a file nobody has
        // read yet, which is a claim the server never made.
        if (showTracks && file.probed) {
            TrackFactsCard(
                vm = vm,
                file = file,
                enabled = file.available,
                tracks = tracks,
                onTracks = onTracks,
                onSubtitlesChanged = onSubtitlesChanged,
            )
        }
        if (showTracks) {
            Text("Preparation", style = MaterialTheme.typography.labelLarge)
            Text(preparationLine(file), color = Muted)
            file.vod_index_refusal?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodySmall) }
            Text("Diagnostics", style = MaterialTheme.typography.labelLarge)
            Text(if (file.probed) "Media metadata available." else "Media metadata has not been read yet.", color = Muted)
        }
        if (showChapters && file.chapters.isNotEmpty()) {
            Text("Chapters", style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(top = 4.dp))
            file.chapters.forEach { chapter ->
                TvTextButton(
                    onClick = { onPlay(chapter.start_ms) },
                    enabled = file.available,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(chapter.title, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(formatTime(file.part_offset_ms + chapter.start_ms), color = Muted)
                }
            }
        }
    }
}

/** What the chosen subtitle costs to show, as the server prices it; null when nothing was chosen. */
@Composable
internal fun preplayCost(vm: AppViewModel, file: MediaFileDto, tracks: PreplayTracks): PreplaySubtitleCost? {
    // Pricing a subtitle is the server's answer too. Ask `/decision` with the
    // pending selection and read `selection`; a newer choice supersedes the
    // request in flight, and no choice asks nothing at all.
    // Another server's title page asks for no decision: starting it does.
    val cost by produceState<PreplaySubtitleCost?>(null, file.id, tracks) {
        val chosen = tracks.subtitle?.index
        value = if (chosen == null || file.sharedFile != null) {
            null
        } else {
            try {
                preplaySubtitleCost(vm.decision(file.id, tracks), chosen)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // A preflight that could not be made claims nothing. The
                // in-player path still discloses the burn when playback starts.
                null
            }
        }
    }
    return cost
}

/** What plays on this device, with Prepare when the server offers it. */
@Composable
internal fun PictureSection(vm: AppViewModel, file: MediaFileDto, modifier: Modifier = Modifier) {
    // What plays on THIS device, answered by `/decision` for its own
    // capabilities. Hidden until it answers, and when the server
    // returns no row; opening it never starts work, only Prepare does.
    val scope = rememberCoroutineScope()
    val context = androidx.compose.ui.platform.LocalContext.current
    var picture by remember(file.id) { mutableStateOf<Picture?>(null) }
    var asked by remember(file.id) { mutableIntStateOf(0) }
    var preparing by remember(file.id) { mutableStateOf(false) }
    var jobSheet by remember(file.id) { mutableStateOf<String?>(null) }
    jobSheet?.let { id ->
        tv.plurx.app.ui.components.EnhancementWorkSheet(
            jobId = id,
            load = vm::enhancementWork,
            prioritize = vm::prioritizeEnhancementWork,
            cancel = vm::cancelEnhancementWork,
            onDismiss = { jobSheet = null; asked += 1 },
        )
    }
    LaunchedEffect(file.id, asked) {
        picture = try {
            vm.picture(file.id)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }
    picture?.let { shown ->
        PictureRow(
            picture = shown,
            preparing = preparing,
            onPrepare = {
                scope.launch {
                    preparing = true
                    val outcome = try {
                        vm.prepareEnhancements(file.id)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        tv.plurx.app.ui.components.PrepareOutcome(false, null)
                    }
                    val accepted = outcome.accepted
                    android.widget.Toast.makeText(
                        context,
                        if (accepted) "Preparing enhancements"
                        else outcome.message ?: "Couldn\u2019t prepare enhancements",
                        android.widget.Toast.LENGTH_SHORT,
                    ).show()
                    preparing = false
                    if (accepted) asked += 1
                }
            },
            onViewJob = { jobSheet = it },
            modifier = modifier,
        )
    }
}

/** How ready the file is to stream, in the server's terms. */
internal fun preparationLine(file: MediaFileDto): String = when (file.vod_index_status) {
    "indexed" -> "VOD HLS ready · seekable timeline analyzed"
    "partial" -> "VOD HLS ready for some delivery routes"
    "pending" -> "VOD analysis pending"
    "refused" -> "VOD analysis refused · live recovery may be available"
    "unsupported" -> "VOD analysis unsupported for this codec"
    else -> "Preparation status not reported"
}

/**
 * Every audio and subtitle track this file carries, the server's own default
 * markers and language verdicts, and a pre-play choice of both.
 *
 * Nothing here re-derives policy. The default markers are
 * `playback_defaults.*.selected_index`, the sentences under each list are the
 * five `preferred_language_status` states, and the cost of a burn-in comes from
 * a selection-aware `/decision` rather than from a codec table — see
 * docs/CLIENTS.md §"Shared track facts — clients render the server's answer".
 */
@Composable
private fun TrackFactsCard(
    vm: AppViewModel,
    file: MediaFileDto,
    enabled: Boolean,
    tracks: PreplayTracks,
    onTracks: (PreplayTracks) -> Unit,
    onSubtitlesChanged: () -> Unit,
) {
    val cost = preplayCost(vm, file, tracks)
    val aiSelection = remember(file.id, Session.playbackAuthorization().generation) { ItemSubtitleSelection() }
    TrackFactsSection(
        file = file,
        enabled = enabled,
        tracks = tracks,
        subtitleNotice = preplaySubtitleNotice(cost),
        onTracks = { picked ->
            aiSelection.cancel()
            onTracks(picked)
        },
    )
    if (file.video_codec != null) {
        AISubtitleItemSection(vm, file, enabled, tracks, aiSelection, onSubtitlesChanged) { choice ->
            onTracks(tracks.copy(subtitle = choice))
        }
    }
}

@Composable
internal fun TrackFactsSection(
    file: MediaFileDto,
    enabled: Boolean,
    tracks: PreplayTracks,
    subtitleNotice: String?,
    onTracks: (PreplayTracks) -> Unit,
) {
    val defaults = file.playback_defaults
    // What would play if Play were pressed now: the viewer's choice where they
    // made one, the server's answer everywhere else.
    val chosenAudio = tracks.audio ?: defaults?.audio?.selected_index
    val chosenSubtitle = if (tracks.subtitle != null) {
        tracks.subtitle.index
    } else {
        defaults?.subtitle?.selected_index
    }
    val audioLine = audioPreferredLanguageLine(defaults?.audio, file.audio_streams)
    val subtitleLine = subtitlePreferredLanguageLine(defaults?.subtitle, file.subtitle_streams)

    var audioExpanded by remember(file.id) { mutableStateOf(false) }
    var subExpanded by remember(file.id) { mutableStateOf(false) }
    var audioQuery by remember(file.id) { mutableStateOf("") }
    var subQuery by remember(file.id) { mutableStateOf("") }
    var audioAll by remember(file.id) { mutableStateOf(false) }
    var subAll by remember(file.id) { mutableStateOf(false) }
    val audioMatches = file.audio_streams.filter { audioStreamLabel(it).contains(audioQuery, ignoreCase = true) }
    val subMatches = file.subtitle_streams.filter { subtitleStreamLabel(it).contains(subQuery, ignoreCase = true) }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        TvTextButton(onClick = { audioExpanded = !audioExpanded }, modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.weight(1f)) {
                Text("Audio · " + (file.audio_streams.find { it.index == chosenAudio }?.let(::audioStreamLabel) ?: if (file.audio_streams.isEmpty()) "None" else "Server default"))
                Text(englishTrackNote(file.audio_streams.map { it.language }, "audio", file.probed), color = Muted, style = MaterialTheme.typography.bodySmall)
            }
            Text("${file.audio_streams.size} tracks ${if (audioExpanded) "▴" else "▾"}")
        }
        if (audioExpanded) {
            OutlinedTextField(value = audioQuery, onValueChange = { audioQuery = it }, label = { Text("Find audio tracks") }, modifier = Modifier.fillMaxWidth())
            TrackChoiceRow("Use server default", tracks.audio == null, false, enabled, { onTracks(tracks.copy(audio = null)) })
            audioMatches.take(if (audioAll) audioMatches.size else 6).forEach { stream ->
                val index = stream.index
                TrackChoiceRow(audioStreamLabel(stream), index != null && index == chosenAudio, index != null && index == defaults?.audio?.selected_index, enabled && index != null, { if (index != null) onTracks(tracks.copy(audio = index)) })
            }
            if (audioMatches.size > 6) TvTextButton(onClick = { audioAll = !audioAll }) { Text(if (audioAll) "Show fewer tracks" else "Show all ${audioMatches.size} tracks") }
            if (audioMatches.isEmpty()) Text("No matching tracks", color = Muted)
        }
        audioLine?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodySmall) }
        TvTextButton(onClick = { subExpanded = !subExpanded }, modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.weight(1f)) {
                Text("Subtitles · " + (file.subtitle_streams.find { it.index == chosenSubtitle }?.let(::subtitleStreamLabel) ?: "Off"))
                Text(englishTrackNote(file.subtitle_streams.map { it.language }, "subtitles", file.probed), color = Muted, style = MaterialTheme.typography.bodySmall)
            }
            Text("${file.subtitle_streams.size} tracks ${if (subExpanded) "▴" else "▾"}")
        }
        if (subExpanded) {
            OutlinedTextField(value = subQuery, onValueChange = { subQuery = it }, label = { Text("Find subtitle tracks") }, modifier = Modifier.fillMaxWidth())
            TrackChoiceRow("Use server default", tracks.subtitle == null, false, enabled, { onTracks(tracks.copy(subtitle = null)) })
            TrackChoiceRow("Off", chosenSubtitle == null, defaults != null && defaults.subtitle.selected_index == null, enabled, { onTracks(tracks.copy(subtitle = SubtitleChoice(null))) })
            subMatches.take(if (subAll) subMatches.size else 6).forEach { stream ->
                val index = stream.index
                TrackChoiceRow(subtitleStreamLabel(stream), index != null && index == chosenSubtitle, index != null && index == defaults?.subtitle?.selected_index, enabled && index != null, { if (index != null) onTracks(tracks.copy(subtitle = SubtitleChoice(index, stream.track_id))) })
            }
            if (subMatches.size > 6) TvTextButton(onClick = { subAll = !subAll }) { Text(if (subAll) "Show fewer tracks" else "Show all ${subMatches.size} tracks") }
            if (subMatches.isEmpty()) Text("No matching tracks", color = Muted)
        }
        subtitleLine?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodySmall) }
        subtitleNotice?.let { Text(it, color = Accent, style = MaterialTheme.typography.bodySmall) }
    }
}

internal fun englishTrackNote(languages: List<String?>, kind: String, probed: Boolean): String {
    val normalized = languages.map { it.orEmpty().lowercase().replace('_', '-').substringBefore('-') }
    return when {
        normalized.any { it in listOf("en", "eng", "english") } -> "English $kind available"
        !probed || normalized.any { it in listOf("", "und", "unknown") } -> "English $kind not confirmed"
        else -> "No English $kind"
    }
}
internal fun englishAvailability(file: MediaFileDto): String = listOf(
    englishTrackNote(file.audio_streams.map { it.language }, "audio", file.probed),
    englishTrackNote(file.subtitle_streams.map { it.language }, "subtitles", file.probed),
).joinToString(" · ")

@Composable
private fun TrackChoiceRow(
    label: String,
    selected: Boolean,
    isServerDefault: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.01f)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 6.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            if (selected) "●" else "○",
            color = if (selected) Accent else Muted,
            style = MaterialTheme.typography.bodyMedium,
        )
        Text(
            label,
            modifier = Modifier.weight(1f),
            color = if (enabled) OnBg else Muted,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            style = MaterialTheme.typography.bodyMedium,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (isServerDefault) SpecChip("Default")
    }
}

@Composable
private fun EpisodeRow(item: Item, side: androidx.compose.ui.unit.Dp, starting: Boolean, compact: Boolean = false, badge: BingeBadge? = null, onClick: () -> Unit) {
    val focusEndPadding = 12.dp
    val progress = if (compact) episodeProgress(item) else null
    Row(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = side - focusEndPadding)
            .tvFocusRing(MaterialTheme.shapes.medium, focusedScale = 1.02f)
            .remoteAction("detail-episode:${item.id}", item.title, enabled = !starting) { onClick(); RemoteOutcome.Applied }
            .clickable(enabled = !starting, onClick = onClick)
            .padding(horizontal = focusEndPadding, vertical = if (compact) 6.dp else 9.dp),
        horizontalArrangement = Arrangement.spacedBy(if (compact) 12.dp else 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(if (compact) 96.dp else 142.dp).aspectRatio(16f / 9f).clip(MaterialTheme.shapes.medium).background(SurfaceHi)) {
            NetworkImage(imageUrl(item.backdrop ?: item.poster), Modifier.fillMaxSize())
            if (item.watch?.watched == true && !compact) {
                Text("✓", color = Palette.accentBadgeInk, modifier = Modifier.align(Alignment.TopEnd).padding(6.dp).background(Palette.accentFill).padding(4.dp))
            }
            progress?.let { fraction ->
                // Thin and at the foot of the still, as on Continue Watching.
                Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp).background(Color.Black.copy(alpha = 0.5f))) {
                    Box(Modifier.fillMaxWidth(fraction).fillMaxHeight().background(Accent))
                }
            }
        }
        Column(Modifier.weight(1f)) {
            Text(
                if (item.episode_number != null) "${item.episode_number}. ${item.title}" else item.title,
                style = MaterialTheme.typography.titleMedium,
                maxLines = if (compact) 2 else 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                if (compact) episodeStatusLine(item) else listOfNotNull(item.air_date, item.runtime_ms?.let(::compactRuntimeLabel)).joinToString("   "),
                color = Muted,
                style = MaterialTheme.typography.labelMedium,
            )
            badge?.let { BingeEpisodeBadge(it) }
            if (!compact) item.overview?.let {
                Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
        if (starting) {
            CircularProgressIndicator(Modifier.size(24.dp), color = Accent, strokeWidth = 2.dp)
        } else {
            Icon(Icons.Filled.PlayArrow, contentDescription = "Play episode", tint = Accent)
        }
    }
}

@Composable
private fun SpecChip(text: String, color: Color = Accent) {
    Text(
        text,
        color = color,
        style = MaterialTheme.typography.labelMedium,
        modifier = Modifier.border(1.dp, color, MaterialTheme.shapes.small).padding(horizontal = 8.dp, vertical = 4.dp),
    )
}

internal fun playbackFile(item: Item, files: List<MediaFileDto>, positionMs: Long): MediaFileDto? {
    val available = files.filter { it.available }
    if (item.isBook) return available.firstOrNull { it.supportsOnlineBookReader }
        ?: available.firstOrNull()
    if (!item.isAudiobook) return available.firstOrNull()
    return available.lastOrNull { positionMs >= it.part_offset_ms } ?: available.firstOrNull()
}

internal fun audiobookLocalPosition(globalPositionMs: Long, partOffsetMs: Long): Long =
    (globalPositionMs - partOffsetMs).coerceAtLeast(0L)

internal fun metaLine(item: Item, durationMs: Long?): String = buildList {
    if (item.kind == "episode") {
        item.show_title?.let(::add)
        if (item.season_number != null && item.episode_number != null) add("S${item.season_number} E${item.episode_number}")
    }
    if ((item.isBook || item.isAudiobook) && !item.author.isNullOrBlank()) add(item.author)
    item.recorded_at?.let(::add)
    item.year?.let { add(it.toString()) }
    durationMs?.takeIf { it > 0 }?.let { add(formatTime(it)) }
    add(item.kind.replaceFirstChar { it.uppercase() })
    item.rollup?.takeIf { it.leaves > 0 }?.let { add("${it.watched} of ${it.leaves} watched") }
}.joinToString("  ·  ")

/** How far into an episode the viewer is (0 to 1), or null when it is not under way. */
internal fun episodeProgress(item: Item): Float? {
    val watch = item.watch ?: return null
    val duration = watch.duration_ms ?: item.runtime_ms ?: return null
    if (watch.watched || duration <= 0 || watch.position_ms <= 0) return null
    return (watch.position_ms.toFloat() / duration).coerceIn(0f, 1f)
}

/** "42m · watched", "42m · 29 min left" or "42m": the half-folded page's episode line. */
internal fun episodeStatusLine(item: Item): String {
    val watch = item.watch
    val duration = watch?.duration_ms ?: item.runtime_ms
    val status = when {
        watch?.watched == true -> "watched"
        episodeProgress(item) != null && duration != null ->
            "${((duration - watch!!.position_ms).coerceAtLeast(0) / 60_000).coerceAtLeast(1)} min left"
        else -> null
    }
    return listOfNotNull(item.runtime_ms?.takeIf { it > 0 }?.let(::compactRuntimeLabel), status).joinToString(" · ")
}

private fun childrenHeading(kind: String): String = when (kind) {
    "show" -> "Seasons"
    "season" -> "Episodes"
    else -> "Contents"
}

internal fun seriesPlayLabel(target: EpisodePlaybackTarget): String {
    val episode = target.episode
    val number = if (episode.season_number != null && episode.episode_number != null) {
        "S${episode.season_number} E${episode.episode_number}"
    } else {
        episode.title
    }
    return if (target.playback.startMs > 0L) "Resume $number" else "Play $number"
}

internal fun markWatchedLabel(kind: String): String = when (kind) {
    "show" -> "Mark all watched"
    "season" -> "Mark season watched"
    else -> "Mark watched"
}

internal fun markUnwatchedLabel(kind: String): String = when (kind) {
    "show" -> "Mark all unwatched"
    "season" -> "Mark season unwatched"
    else -> "Mark unwatched"
}

@Composable
internal fun DetailBackButton(
    onBack: () -> Unit,
    safeInsets: WindowInsets = safeDisplayInsets(),
    tint: Color = Color.White,
) {
    SafeBackButton(onBack = onBack, modifier = Modifier.remoteAction("detail:back", "Back") { onBack(); RemoteOutcome.Applied }, safeInsets = safeInsets, tint = tint)
}

/** [content] as movable content that always draws its latest version. */
@Composable
private fun rememberMovable(content: @Composable () -> Unit): @Composable () -> Unit {
    val current by androidx.compose.runtime.rememberUpdatedState(content)
    return remember { androidx.compose.runtime.movableContentOf { current() } }
}

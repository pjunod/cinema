package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.filled.MenuBook
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Favorite
import androidx.compose.material.icons.filled.FavoriteBorder
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.capabilities
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteDeferredEffect
import tv.plurx.app.remote.RemoteOrder
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.ItemArt
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.MediaRow
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.components.tallArt
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.ui.theme.VideoChrome

/*
 * Encore's title and show page under a finger (ENCORE-DESIGN-CONTRACT.md §5.2
 * and §5.3). DetailContent still loads the title and owns the viewer's
 * choices. On tablets the artwork and actions span the page. Only a physical
 * hinge separates the title and its episodes into independent scroll panes.
 */

/** Enough room for About and Playback to share a row under the artwork. */
internal val TwoPanes = 840.dp

/** What the main action does, in words: "Resume S2 · E4 · 24 min left". */
internal fun encorePlayLabel(item: Item, series: EpisodePlaybackTarget?, canResume: Boolean, includeRemaining: Boolean = true): String {
    if (item.kind == "photo") return "View full size"
    val played = series?.episode ?: item
    val resumes = if (series != null) series.playback.startMs > 0 else canResume
    val number = encoreEpisodeNumber(played).takeIf { played.kind == "episode" } ?: series?.episode?.title
    return listOfNotNull(listOfNotNull(if (resumes) "Resume" else "Play", number).joinToString(" "), if (resumes && includeRemaining) encoreRemaining(played) else null).joinToString(" · ")
}

/** How many episodes at the start of a season stand as one line: the watched ones, when there is something after them. */
internal fun foldedEpisodes(episodes: List<Item>): Int =
    episodes.takeWhile { it.watch?.watched == true && encoreProgressFraction(it) == null }.size.takeIf { it >= 2 && it < episodes.size } ?: 0

private class DetailPart(val key: String, val content: @Composable () -> Unit)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun EncoreTouchDetail(
    vm: AppViewModel,
    detail: ItemDetail,
    best: MediaFileDto?,
    /** What the page's own actions act on; for a video, [best]. */
    file: MediaFileDto?,
    durationMs: Long?,
    annotations: ItemAnnotations?,
    onAnnotations: (ItemAnnotations) -> Unit,
    listedId: Long?,
    seriesPlayback: EpisodePlaybackTarget?,
    pending: Boolean,
    canResume: Boolean,
    tracks: PreplayTracks,
    onTracks: (PreplayTracks) -> Unit,
    onVersion: (Long) -> Unit,
    binge: BingeShowState?,
    primaryFocus: FocusRequester,
    /** The main action and its words; null when there is nothing to play or read. */
    primary: Pair<String, () -> Unit>?,
    /** Why there is no main action, when the title has one somewhere else. */
    notice: String?,
    onStartOver: (() -> Unit)?,
    onOpenItem: (Long) -> Unit,
    onPlayEpisode: (Item) -> Unit,
    startingEpisodeId: Long?,
    onMakeChannel: (Item) -> Unit,
    onReload: () -> Unit,
    onBack: () -> Unit,
    split: DetailSplit?,
    tabletop: DetailTabletop?,
    media: (@Composable () -> Unit)?,
    modifier: Modifier = Modifier,
    shared: SharedPage? = null,
    /** The companion remote's way to start a shared title: from the beginning, or where the main action would. */
    remoteStart: ((fromStart: Boolean) -> RemoteDeferredEffect?)? = null,
) {
    val item = detail.item
    val side = pageSide()
    val scope = rememberCoroutineScope()
    val blocked = shared?.notice
    val video = best?.takeIf { item.isPlayableVideo && blocked == null }
    val busy = shared?.busy == true
    LaunchedEffect(Unit) { shared?.onArrived?.invoke() }
    val edits = rememberDetailEdits(vm, item, annotations, onAnnotations, listedId, onReload)
    val download = rememberDetailDownload(vm, item, file.takeIf { item.isPlayable || item.isBook })
    var trackTab by remember(item.id) { mutableIntStateOf(0) }
    var panel by remember(item.id) { mutableStateOf<DetailPanel?>(null) }
    var next by remember(item.id) { mutableStateOf<DetailPanel?>(null) }
    val closePanel = { panel = next; next = null }

    // ---- the seasons ----
    val showId = if (item.kind == "show") item.id else detail.ancestors.firstOrNull { it.kind == "show" }?.id
    var seasons by rememberEntryPresentation("detail:seasons", item.id) { mutableStateOf(detail.children.filter { item.kind == "show" && it.kind == "season" }) }
    var picked by rememberEntryPresentation("detail:season", item.id) { mutableStateOf(if (item.kind == "season") item.id else item.parent_id?.takeIf { item.kind == "episode" }) }
    var loaded by rememberEntryPresentation("detail:episodes", item.id) { mutableStateOf(emptyMap<Long, List<Item>>()) }
    var opened by rememberEntryPresentation("detail:unfolded", item.id) { mutableStateOf(emptySet<Long>()) }
    LaunchedEffect(detail) {
        if (item.kind == "show") seasons = detail.children.filter { it.kind == "season" }
        else if (showId != null && (item.kind == "season" || item.kind == "episode"))
            catchingUnlessCancelled { vm.titleChildren(showId) }.getOrNull()?.let { children -> seasons = children.filter { it.kind == "season" } }
    }
    // A show opens on the season Play is in, once that is known.
    val season = picked ?: if (pending || seasons.isEmpty()) null
    else (seasons.firstOrNull { it.season_number != null && it.season_number == seriesPlayback?.episode?.season_number } ?: seasons.first()).id
    var attempt by remember { mutableIntStateOf(0) }
    var refused by remember(season) { mutableStateOf(false) }
    LaunchedEffect(detail, season, attempt) {
        val id = season ?: return@LaunchedEffect
        refused = false
        val children = if (id == item.id) detail.children else catchingUnlessCancelled { vm.titleChildren(id) }.getOrNull()
        if (children == null) refused = id !in loaded else loaded = loaded + (id to children.filter { it.kind == "episode" })
    }
    // The page's own episodes: a season's, or those of a show without seasons.
    // Never under another season's name, while that one loads or when it cannot.
    val episodes = season?.let { loaded[it] } ?: detail.children.takeIf { season == null || season == item.id }?.filter { it.kind == "episode" }?.ifEmpty { null }
    val others = detail.children.filter { it.kind != "episode" && it.kind != "season" }

    // ---- the parts ----
    val show = item.show_title ?: detail.ancestors.firstOrNull { it.kind == "show" }?.title
    val name = show?.takeIf { it != item.title } ?: item.title
    val meta = listOfNotNull(
        if (name == item.title) null else encoreEpisodeLine(item) ?: item.title,
        seasons.takeIf { item.kind == "show" && it.isNotEmpty() }?.let { if (it.size == 1) "1 season" else "${it.size} seasons" },
        encoreMeta(item, best?.duration_ms ?: durationMs).ifEmpty { null },
    ).joinToString(" · ")

    @Composable
    fun Titles(size: Int) {
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            DetailTitle(item, titleLogoSize(FormFactor.Compact)) { EncoreHeadline(name, size) }
            if (meta.isNotEmpty()) Text(meta, color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
    }

    @Composable
    fun Quality() {
        val from = item.shared?.serverName
        pageFacts(best, detail).takeIf { it.isNotEmpty() || from != null }?.let { EncoreFactsLine("", it, from = from) }
    }

    @Composable
    fun Ratings() {
        (annotations?.ratings?.takeIf { listedId == item.id } ?: shared?.ratings)?.takeIf { it.isNotEmpty() }?.let { ratings ->
            FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) { ratings.forEach { RatingChip(it) } }
        }
    }

    val watched = item.rollup?.let { it.leaves > 0 && it.watched >= it.leaves } ?: (item.watch?.watched == true)
    // Three at most, the likeliest first; More has the rest.
    val secondary = buildList<@Composable (Modifier) -> Unit> {
        fun action(key: String, label: String, icon: ImageVector, busy: Boolean = false, deferred: (() -> RemoteDeferredEffect?)? = null, press: () -> Unit) = add { at ->
            EncoreButton(
                label, { if (!busy) press() }, icon = icon, busy = busy, compact = true,
                modifier = at.remotePress("detail:$key", label, enabled = !busy, deferred = deferred, press = press),
            )
        }
        onStartOver?.takeIf { blocked == null }?.let { action("start-over", "Start over", Icons.Filled.Refresh, busy = busy, deferred = remoteStart?.let { start -> { start(true) } }, press = it) }
        if (listedId != null) action("watchlist", if (annotations?.watchlist == true) "On watchlist" else "Watchlist", if (annotations?.watchlist == true) Icons.Filled.Check else Icons.Filled.Add, busy = annotations == null) { edits.toggle("watchlist") }
        download?.let { action("download", it.label, Icons.Filled.Download, busy = !it.enabled, press = it.press) }
        if (item.kind == "show" && item.capabilities.lists) action("favorite", if (annotations?.favorite == true) "Favorited" else "Favorite", if (annotations?.favorite == true) Icons.Filled.Favorite else Icons.Filled.FavoriteBorder, busy = annotations == null) { edits.toggle("favorite") }
        if (item.kind != "photo" && !item.isBook && item.capabilities.markWatched && shared?.canMark != false) action("watched", if (watched) "Mark unwatched" else "Mark watched", if (watched) Icons.Filled.Refresh else Icons.Filled.CheckCircle, busy = edits.marking) { edits.mark(!watched) }
    }.take(3)

    @Composable
    fun MainAction(at: Modifier, concise: Boolean) {
        (if (blocked != null) "Try again" to shared.onRetry else primary).takeIf { it != null || pending }.let { action ->
            if (action != null || pending) EncoreButton(
                if (concise && blocked == null && !item.isBook && action != null) encorePlayLabel(item, seriesPlayback, canResume, includeRemaining = false)
                else action?.first ?: "Play",
                { if (!busy) action?.second?.invoke() }, primary = true, busy = action == null || busy,
                icon = if (blocked != null) Icons.Filled.Refresh else if (item.kind == "photo") Icons.Filled.Image else if (item.isBook) Icons.AutoMirrored.Filled.MenuBook else Icons.Filled.PlayArrow,
                modifier = at.focusRequester(primaryFocus)
                    .remotePress("detail:play", action?.first ?: "Play", enabled = action != null && !busy, deferred = remoteStart?.let { start -> { start(false) } }) { action?.second?.invoke() },
            )
        }
    }

    @Composable
    fun Actions(wide: Boolean = false) {
        blocked?.let { SharedNoticeLines(it) }
        if (wide) {
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                MainAction(Modifier.width(212.dp), concise = true)
                secondary.forEach { it(Modifier.width(148.dp)) }
            }
        } else {
            MainAction(Modifier.fillMaxWidth(), concise = false)
        }
        if (video != null && shared != null) SharedPlayPreview(vm, shared, video, tracks)
        if (!wide && video != null) TouchSelectionLine(encoreSelection(video, tracks)) { trackTab = 0; panel = DetailPanel.Tracks }
        if (!wide && secondary.isNotEmpty()) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                secondary.forEach { it(Modifier.weight(1f)) }
            }
        }
        notice?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium) }
        download?.error?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium) }
        if (binge?.context?.kind == "episode") BingeSkipButton(vm, binge)
    }

    @Composable
    fun Extras() {
        if (item.hasOffloadedLeaves) OffloadSection(vm, item, onReload = onReload)
        binge?.let { BingeSection(vm, it, primaryFocus) }
    }

    val synopsis = item.overview?.takeIf { it.isNotBlank() }

    fun contents(stills: Dp, fold: Boolean, wide: Boolean): List<DetailPart> = buildList {
        if (seasons.size > 1 || seasons.isNotEmpty() && item.kind == "show") add(DetailPart("seasons") {
            val seasonRow = rememberLazyListState()
            LaunchedEffect(season, seasons) {
                val selected = seasons.indexOfFirst { it.id == season }
                if (selected >= 0 && seasonRow.layoutInfo.visibleItemsInfo.none { it.index == selected }) seasonRow.scrollToItem(selected)
            }
            LazyRow(state = seasonRow, contentPadding = PaddingValues(horizontal = side), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                items(seasons, key = { it.id }) { one ->
                    val label = one.season_number?.takeIf { it > 0 }?.let { "Season $it" } ?: one.title
                    EncoreChip(label, { picked = one.id }, Modifier.remoteAction("detail-child:${one.id}", label) { picked = one.id; RemoteOutcome.Applied }, selected = one.id == season)
                }
            }
        }) else if (!episodes.isNullOrEmpty()) add(DetailPart("episodes") {
            EncoreHeading(episodes.first().season_number?.takeIf { it > 0 }?.let { "Season $it" } ?: "Episodes", Modifier.padding(horizontal = side).padding(top = 12.dp, bottom = 4.dp))
        })
        if (refused) add(DetailPart("refused") {
            Column(Modifier.padding(horizontal = side, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("This season could not be loaded.", color = Muted, style = MaterialTheme.typography.bodyMedium)
                EncoreButton("Try again", { attempt++ }, compact = true)
            }
        })
        if (season != null && episodes == null && season != item.id && !refused) add(DetailPart("loading") {
            Box(Modifier.fillMaxWidth().padding(vertical = 24.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(28.dp).semantics { contentDescription = "Loading episodes" }) }
        })
        episodes?.let { list ->
            val current = if (item.kind == "episode") item.id else seriesPlayback?.episode?.id
            val start = list.indexOfFirst { it.id == current }
            val group = season ?: item.id
            val folded = when {
                !fold || group in opened -> 0
                wide && start >= 0 -> start
                season == null -> 0
                else -> foldedEpisodes(list)
            }
            if (folded > 0) add(DetailPart("folded") {
                Row(
                    Modifier.fillMaxWidth().clickable(role = Role.Button, onClickLabel = "Show them") { opened = opened + group }.heightIn(min = 48.dp).padding(horizontal = side),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (!wide) Icon(Icons.Filled.CheckCircle, contentDescription = null, tint = Accent, modifier = Modifier.size(20.dp))
                    Text(if (wide) "Earlier episodes ($folded)" else watchedLine(list.take(folded)), color = Muted, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                    Icon(Icons.Filled.KeyboardArrowDown, contentDescription = null, tint = Muted, modifier = Modifier.size(20.dp))
                }
            })
            list.drop(folded).forEach { episode ->
                add(DetailPart("detail-episode:${episode.id}") {
                    TouchEpisodeRow(
                        episode, stills, side, listOfNotNull(episode.runtime_ms?.takeIf { it > 0 && episode.watch?.watched == true }?.let(::encoreDuration), encoreEpisodeState(episode, binge).ifEmpty { null }).joinToString(" · "), starting = startingEpisodeId == episode.id,
                        // Its file is not known here; the start takes the first that can be played, as a press does.
                        remotePlay = shared?.let { page -> { page.remotePlay(episode.id, null, resumableStartMs(episode.watch?.position_ms ?: 0L, episode.watch?.duration_ms ?: episode.runtime_ms), PreplayTracks.NONE) } },
                        onPlay = { onPlayEpisode(episode) }, onOpen = if (episode.id == item.id) null else ({ onOpenItem(episode.id) }),
                    )
                })
            }
        }
        if (others.isNotEmpty()) add(DetailPart("children") {
            MediaRow(if (others.first().kind == "track") "Tracks" else "Contents", others, remoteKey = "detail-children", posterWidth = 112.dp, onOpen = { onOpenItem(it.id) })
        })
        if (detail.editions.isNotEmpty()) add(DetailPart("editions") {
            MediaRow("Other editions", detail.editions, remoteKey = "detail-editions", posterWidth = 112.dp, onOpen = { onOpenItem(it.id) })
        })
        media?.let { add(DetailPart("media", it)) }
    }

    // ---- the page ----
    BoxWithConstraints(modifier.fillMaxSize()) {
        val panes = split != null
        val wide = !panes && tabletop == null && maxWidth >= TwoPanes && maxHeight >= 480.dp && encoreContainer() == FormFactor.Expanded
        val main = rememberLazyListState()
        val beside = rememberLazyListState()
        val below = contents(if (wide) 176.dp else 128.dp, fold = !panes, wide = wide)
        // What stands beside the title is its episodes, or, for a film, what it is about.
        val about = panes && below.isEmpty()
        // On a phone held sideways the title starts just under Back, so Play is clear of the floating bar.
        // Elsewhere half the height at most: the title and its actions come before more picture.
        val art = if (maxHeight < 480.dp) minOf(156.dp, maxHeight * 0.42f) else minOf(if (panes) 396.dp else if (maxWidth > 600.dp) 360.dp else 312.dp, maxHeight * 0.5f)

        RemoteOrder((buildList {
            add("detail:back"); add("detail:more")
            if (primary != null || blocked != null) add("detail:play")
            if (onStartOver != null && blocked == null) add("detail:start-over")
            if (shared?.canMark == true) add("detail:watched")
            if (listedId != null) add("detail:watchlist")
            if (download != null) add("detail:download")
            if (video != null) {
                add("detail:selection")
                if (wide) { add("detail:subtitles"); add("detail:versions") }
            }
            addAll(bingeRemoteKeys(binge, vm.bingeViewer))
            seasons.forEach { add("detail-child:${it.id}") }
            below.mapNotNullTo(this) { part -> part.key.takeIf { it.startsWith("detail-episode:") } }
            detail.editions.forEach { add("row:detail-editions:item:${it.id}") }
        }).distinct().take(16384)) { key ->
            val index = below.indexOfFirst { it.key == key }
            if (index >= 0) scope.launch { if (panes) beside.scrollToItem(index) else main.scrollToItem(index + 1) }
        }

        @Composable
        fun Header(titles: Boolean, clamp: Int?) {
            Box {
                if (titles) TouchArtwork(item.wideArt, art)
                Column(
                    Modifier.fillMaxWidth().padding(horizontal = side).padding(top = if (titles) art - 76.dp else 12.dp, bottom = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    if (titles) Titles(28)
                    Quality()
                    Ratings()
                    Actions()
                    if (clamp != null) synopsis?.let { Synopsis(it, clamp) }
                    Extras()
                }
            }
        }

        if (!panes) {
            LazyColumn(Modifier.fillMaxSize().padding(top = tabletop?.listTop ?: 0.dp).encorePageSides().testTag("encore-detail"), state = main) {
                item("header") {
                    if (!wide) Header(titles = tabletop == null, clamp = 3)
                    else {
                        val heroHeight = (this@BoxWithConstraints.maxHeight * 0.42f).coerceIn(240.dp, 432.dp)
                        val played = seriesPlayback?.episode ?: item
                        Box(Modifier.fillMaxWidth().heightIn(min = heroHeight), contentAlignment = Alignment.BottomStart) {
                            EncoreBackdrop(item.wideArt, Modifier.matchParentSize(), fadeTop = true)
                            Column(
                                Modifier.fillMaxWidth(0.55f).padding(horizontal = side).padding(top = 92.dp, bottom = 18.dp),
                                verticalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                Titles(38)
                                Quality()
                                encoreProgressFraction(played)?.let { EncoreProgress(it, encoreRemaining(played)) }
                            }
                        }
                        Column(Modifier.padding(horizontal = side).padding(bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                            Actions(wide = true)
                            Row(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(40.dp)) {
                                Column(Modifier.weight(1.4f), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                    synopsis?.let { EncoreHeading("About"); Synopsis(it, if (episodes == null) 5 else 2) }
                                    Ratings()
                                }
                                video?.let { version ->
                                    PlaybackRows(version, tracks, detail.files.size, Modifier.weight(1f)) { tab ->
                                        trackTab = tab
                                        panel = DetailPanel.Tracks
                                    }
                                }
                            }
                            Extras()
                        }
                    }
                }
                items(below, key = { it.key }) { it.content() }
                item("foot") { Spacer(Modifier.height(16.dp + encoreCovered())) }
            }
            tabletop?.let {
                DetailTabletopTop(item = item, meta = meta, side = side, onBack = onBack, onSynopsisClipped = { }, modifier = Modifier.fillMaxWidth().height(it.top))
                PinnedMore(Modifier.align(Alignment.TopEnd)) { panel = DetailPanel.More }
            } ?: PinnedBar(main, onBack) { panel = DetailPanel.More }
        } else Row(Modifier.fillMaxSize().encorePageSides()) {
            Box(Modifier.width(split.firstWidth).fillMaxHeight()) {
                LazyColumn(Modifier.fillMaxSize().testTag("encore-detail"), state = main) {
                    item("header") { Header(titles = true, clamp = if (about) null else 3) }
                    item("foot") { Spacer(Modifier.height(16.dp + encoreCovered())) }
                }
                PinnedBar(main, onBack) { panel = DetailPanel.More }
            }
            Spacer(Modifier.width(split.gap))
            // The whole season stands here; a long one opens at the episode in question.
            val current = "detail-episode:${if (item.kind == "episode") item.id else seriesPlayback?.episode?.id}"
            var arrived by rememberEntryPresentation("detail:arrived", item.id) { mutableStateOf(false) }
            LaunchedEffect(below.any { it.key == current }) {
                val index = below.indexOfFirst { it.key == current }
                if (!arrived && index >= 0) { arrived = true; if (index > if (this@BoxWithConstraints.maxHeight < 500.dp) 1 else 4) beside.scrollToItem(index) }
            }
            LazyColumn(
                Modifier.weight(1f).fillMaxHeight().windowInsetsPadding(WindowInsets.statusBars).testTag("encore-detail-beside"), state = beside,
                contentPadding = PaddingValues(top = 16.dp),
            ) {
                if (about) item("about") {
                    Row(Modifier.padding(horizontal = side), horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                        ItemArtwork(item.tallArt, Modifier.padding(top = 24.dp).width(160.dp).aspectRatio(2f / 3f).clip(encoreCorner(8.dp)))
                        Column(Modifier.weight(1f).padding(top = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            EncoreHeading("About")
                            Text(synopsis ?: "No description yet.", color = Muted, style = MaterialTheme.typography.bodyLarge.copy(lineHeight = 24.sp))
                        }
                    }
                }
                items(below, key = { it.key }) { it.content() }
                item("foot") { Spacer(Modifier.height(16.dp + encoreCovered())) }
            }
        }
    }

    when (panel) {
        null -> Unit
        DetailPanel.Tracks -> video?.let { TracksPanel(vm, it, detail.files, tracks, onTracks, onVersion, onReload, closePanel, trackTab) }
        DetailPanel.More -> DetailMorePanel(
            vm, detail, annotations, listedId, edits, onOpenItem,
            onFile = if (video != null && item.capabilities.fileDetails) ({ next = DetailPanel.File }) else null, onClose = closePanel, canMark = shared?.canMark != false,
            extra = if (item.capabilities.makeChannel && item.kind in setOf("movie", "show", "episode")) listOf(RemoteChoice("channel", "Make a channel", false, "A channel that plays this and titles like it") { onMakeChannel(item); RemoteOutcome.Applied }) else emptyList(),
        )
        DetailPanel.File -> video?.let { DetailFilePanel(vm, it, closePanel) }
    }
}

/** "Episodes 1 to 3 watched". */
internal fun watchedLine(episodes: List<Item>): String {
    val first = episodes.first().episode_number
    val last = episodes.last().episode_number
    return if (first != null && last != null) "Episodes $first to $last watched" else "${episodes.size} episodes watched"
}

@Composable
private fun TouchArtwork(art: ItemArt?, height: Dp) {
    Box(Modifier.fillMaxWidth().height(height)) {
        ItemArtwork(art, Modifier.fillMaxSize())
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(
            0f to Bg.copy(alpha = 0.45f), 0.3f to Bg.copy(alpha = 0f), 0.45f to Bg.copy(alpha = 0f), 0.82f to Bg.copy(alpha = 0.8f), 1f to Bg,
        )))
    }
}

// ---- Back and More, which stay ----

@Composable
private fun PinnedIcon(icon: ImageVector, description: String, onClick: () -> Unit, modifier: Modifier = Modifier) = Box(
    modifier.size(48.dp).clip(CircleShape).background(VideoChrome.background.copy(alpha = 0.72f))
        // A hairline, so the circle is there over dark artwork and a scrolled page too.
        .border(1.dp, VideoChrome.text.copy(alpha = 0.3f), CircleShape).clickable(role = Role.Button, onClick = onClick),
    contentAlignment = Alignment.Center,
) { Icon(icon, contentDescription = description, tint = VideoChrome.text, modifier = Modifier.size(24.dp)) }

/** Over a page's top edge, clear of the status bar and a cutout. */
@Composable
private fun Modifier.pinned(): Modifier =
    windowInsetsPadding(safeDisplayInsets().only(WindowInsetsSides.Top)).padding(horizontal = 12.dp, vertical = 8.dp)

@Composable
private fun PinnedMore(modifier: Modifier = Modifier, onMore: () -> Unit) = PinnedIcon(
    Icons.Filled.MoreHoriz, "More", onMore, modifier.pinned().remoteAction("detail:more", "More") { onMore(); RemoteOutcome.Applied },
)

/** A title page's Back while there is no page yet. */
@Composable
internal fun BoxScope.EncorePinnedBack(onBack: () -> Unit) = PinnedIcon(
    Icons.AutoMirrored.Filled.ArrowBack, "Back", onBack,
    Modifier.align(Alignment.TopStart).pinned().remoteAction("detail:back", "Back") { onBack(); RemoteOutcome.Applied },
)

@Composable
private fun BoxScope.PinnedBar(list: LazyListState, onBack: () -> Unit, onMore: () -> Unit) {
    val scrolled by remember(list) { derivedStateOf { list.firstVisibleItemIndex > 0 || list.firstVisibleItemScrollOffset > 0 } }
    EncoreStatusShade(scrolled)
    Box(Modifier.fillMaxWidth().encorePageSides()) {
        EncorePinnedBack(onBack)
        PinnedMore(Modifier.align(Alignment.TopEnd), onMore)
    }
}

// ---- the rows ----

/** "English Atmos · Subtitles off · 4K"; a file without sound says nothing about it. */
internal fun encoreSelectionLine(selection: Triple<String, String, String>): String {
    val (audio, subtitles, version) = selection
    return listOfNotNull(audio.replace(" · ", " ").takeIf { it != "None" }, "Subtitles ${if (subtitles == "Off") "off" else subtitles}", version.takeIf { it.isNotBlank() }).joinToString(" · ")
}

/** What Play would use now, and the way to change it. */
@Composable
private fun TouchSelectionLine(selection: Triple<String, String, String>, onOpen: () -> Unit) {
    val (audio, subtitles, version) = selection
    Row(
        Modifier.fillMaxWidth().clip(encoreCorner()).border(1.dp, Outline, encoreCorner())
            .remoteAction("detail:selection", "Audio, subtitles and version") { onOpen(); RemoteOutcome.Applied }
            .clickable(role = Role.Button, onClick = onOpen)
            .semantics { contentDescription = "${if (audio == "None") "No audio" else "Audio $audio"}. Subtitles $subtitles. Version $version. Change audio, subtitles or version" }
            .heightIn(min = 48.dp).padding(start = 14.dp, end = 10.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            encoreSelectionLine(selection),
            color = OnBg, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
        )
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = Muted, modifier = Modifier.size(20.dp))
    }
}

/** Keep each playback choice beside its current value. Open directly on its own tab. */
@Composable
private fun PlaybackRows(file: MediaFileDto, tracks: PreplayTracks, count: Int, modifier: Modifier, open: (Int) -> Unit) {
    val (audio, subtitles, version) = encoreSelection(file, tracks)
    Column(modifier.testTag("encore-playback")) {
        EncoreHeading("Playback", Modifier.padding(bottom = 6.dp))
        val values = listOf(audio, subtitles, version + " · " + encoreFileStats(file))
        val keys = listOf("selection", "subtitles", "versions")
        listOf("Audio", "Subtitles", if (count > 1) "Versions ($count)" else "Version").forEachIndexed { tab, title ->
            Box(Modifier.fillMaxWidth().height(1.dp).background(Outline))
            Row(
                Modifier.fillMaxWidth().remoteAction("detail:${keys[tab]}", title) { open(tab); RemoteOutcome.Applied }
                    .clickable(role = Role.Button) { open(tab) }.heightIn(min = 50.dp).padding(vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(title, color = OnBg, style = MaterialTheme.typography.bodyMedium)
                Text(values[tab], color = Muted, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f), textAlign = androidx.compose.ui.text.style.TextAlign.End)
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = Muted, modifier = Modifier.size(18.dp))
            }
        }
    }
}

/** The first [lines] of what a title is about; a tap shows the rest. */
@Composable
private fun Synopsis(text: String, lines: Int) {
    var whole by remember(text) { mutableStateOf(false) }
    var cut by remember(text) { mutableStateOf(false) }
    val style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, lineHeight = 22.sp)
    Column(if (cut || whole) Modifier.clickable(onClickLabel = if (whole) "Show less" else "Show all") { whole = !whole } else Modifier) {
        Text(text, color = Muted, style = style, maxLines = if (whole) Int.MAX_VALUE else lines, overflow = TextOverflow.Ellipsis, onTextLayout = { if (!whole) cut = it.hasVisualOverflow })
        if (cut || whole) Text(if (whole) "Show less" else "More", color = Accent, style = style, fontWeight = FontWeight.SemiBold)
    }
}

/** An episode: its still plays it, its words open its own page. */
@Composable
private fun TouchEpisodeRow(episode: Item, still: Dp, side: Dp, state: String, starting: Boolean, remotePlay: (() -> RemoteDeferredEffect?)?, onPlay: () -> Unit, onOpen: (() -> Unit)?) {
    val title = if (episode.episode_number != null) "${episode.episode_number}. ${episode.title}" else episode.title
    val watched = episode.watch?.watched == true && encoreProgressFraction(episode) == null
    Row(Modifier.fillMaxWidth().padding(horizontal = side, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(
            Modifier.width(still).aspectRatio(16f / 9f).clip(encoreCorner(8.dp)).background(SurfaceHi)
                .remotePress("detail-episode:${episode.id}", title, enabled = !starting, deferred = remotePlay, press = onPlay)
                .clickable(enabled = !starting, role = Role.Button, onClick = onPlay)
                .semantics { contentDescription = "Play $title" },
        ) {
            ItemArtwork(episode.wideArt, Modifier.fillMaxSize())
            Box(Modifier.align(Alignment.Center).size(32.dp).background(VideoChrome.background.copy(alpha = 0.62f), CircleShape), contentAlignment = Alignment.Center) {
                if (starting) CircularProgressIndicator(Modifier.size(20.dp), color = VideoChrome.text, strokeWidth = 2.dp)
                else Icon(Icons.Filled.PlayArrow, contentDescription = null, tint = VideoChrome.text, modifier = Modifier.size(20.dp))
            }
            if (watched) Icon(
                Icons.Filled.Check, contentDescription = null, tint = Palette.onAccent,
                modifier = Modifier.padding(6.dp).size(22.dp).background(Palette.accentFill, CircleShape).padding(4.dp),
            )
            encoreProgressFraction(episode)?.let { fraction ->
                Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(4.dp).background(VideoChrome.text.copy(alpha = 0.25f))) {
                    Box(Modifier.fillMaxWidth(fraction).fillMaxHeight().background(Accent))
                }
            }
        }
        Column(
            Modifier.weight(1f).clip(encoreCorner(8.dp)).then(if (onOpen != null) Modifier.clickable(role = Role.Button, onClick = onOpen) else Modifier)
                .heightIn(min = 48.dp).padding(start = 14.dp, top = 4.dp, bottom = 4.dp),
            verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.CenterVertically),
        ) {
            Text(title, color = OnBg, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
            if (state.isNotEmpty()) Text(state, color = if (watched) Muted else OnBg, fontSize = 13.sp, lineHeight = 17.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
            if (still > 150.dp) episode.overview?.takeIf { it.isNotBlank() }?.let { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        }
    }
}

package tv.plurx.app.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.WifiOff
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Session
import tv.plurx.app.data.SubtitleStream
import tv.plurx.app.data.capabilities
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.SubtitleChoice
import tv.plurx.app.player.languageName
import tv.plurx.app.player.preplaySubtitleNotice
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteDeferredEffect
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.FactSection
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.MediaFactKind
import tv.plurx.app.ui.components.MediaRow
import tv.plurx.app.ui.components.audioChannelName
import tv.plurx.app.ui.components.audioMark
import tv.plurx.app.ui.components.audioPill
import tv.plurx.app.ui.components.dolbyVisionFacts
import tv.plurx.app.ui.components.fileFacts
import tv.plurx.app.ui.components.isForcedSubtitleStream
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.components.subtitleFormatLabel
import tv.plurx.app.ui.components.videoFacts
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import kotlin.math.roundToInt

/*
 * Encore's title page on a television (ENCORE-DESIGN-CONTRACT.md §5.1, "Title
 * page" and "Track picker"). DetailContent still loads the title and owns the
 * viewer's choices; this draws them: the header that stays, the season's
 * episodes under it, the tracks in a side panel and everything technical
 * behind More.
 *
 * Focus map: docs/clients/ENCORE-TV-FOCUS-MAPS.md §1, "Title page".
 */

/** An episode's 16:9 card on a title page. */
private val EpisodeStillWidth = 160.dp

// ---- the words for tracks and versions ----

internal fun encoreFileStats(file: MediaFileDto): String {
    fun value(raw: Long?, unit: Double, large: String, small: String): String {
        if (raw == null || raw <= 0) return "—"
        val n = raw / unit
        return if (n >= 1) "%.1f %s".format(n, large) else "%.1f %s".format(n * 1000, small)
    }
    return value(file.size, 1e9, "GB", "MB") + " · " + value(file.bitrate, 1e6, "Mb/s", "kb/s")
}

/** A file by what tells it from the others: "4K DVP7". */
internal fun encoreVersionName(file: MediaFileDto): String =
    qualityFacts(file).filter { it.kind != MediaFactKind.Audio }.joinToString(" ") { it.label }.ifEmpty { file.filename }.ifEmpty { "Original" }

private val PlainTitleWords = setOf("audio", "subtitles", "subtitle", "track", "dolby", "digital", "plus", "surround", "stereo", "mono", "full", "sdh", "forced")

/** A stream's own title when it says more than the language, format and channels already do. */
private fun ownTitle(title: String?, vararg said: String?): String? {
    val known = said.filterNotNull().flatMap { it.lowercase().split(Regex("[^\\p{L}\\p{N}.]+")) }.toSet() + PlainTitleWords
    return title?.trim()?.takeIf { text -> text.isNotEmpty() && text.lowercase().split(Regex("[^\\p{L}\\p{N}.+]+")).any { it.isNotEmpty() && it !in known } }
}

/** A track as the panel shows it: its name, and what kind of track it is under it. */
internal fun encoreAudioName(stream: AudioStream): Pair<String, String> {
    val language = languageName(stream.language) ?: "Unknown language"
    val format = audioMark(stream.codec, stream.object_audio)
    val channels = stream.channels?.let(::audioChannelName)
    val own = ownTitle(stream.title, language, format?.second, format?.first, stream.codec, channels)
    // A commentary is the thing being chosen, whatever its language.
    return if (own != null && own.contains("comment", ignoreCase = true)) own to listOfNotNull(language, channels).joinToString(" · ")
    else language to listOfNotNull(own, format?.second, channels).joinToString(" · ")
}

internal fun encoreSubtitleName(stream: SubtitleStream): Pair<String, String> {
    val language = languageName(stream.language) ?: "Unknown language"
    val format = stream.codec?.takeIf { it.isNotBlank() }?.let(::subtitleFormatLabel)
    return language to listOfNotNull(
        ownTitle(stream.title, language, format), "Forced".takeIf { isForcedSubtitleStream(stream) }, "SDH".takeIf { stream.hearing_impaired }, format,
    ).joinToString(" · ")
}

/** The only track there is, on a file whose server does not say which it would pick. */
private fun onlyAudio(file: MediaFileDto): Long? = file.audio_streams.singleOrNull()?.index?.takeIf { file.sharedFile != null }
private fun chosenAudio(file: MediaFileDto, tracks: PreplayTracks): Long? = tracks.audio ?: file.playback_defaults?.audio?.selected_index ?: onlyAudio(file)
private fun chosenSubtitle(file: MediaFileDto, tracks: PreplayTracks): Long? =
    if (tracks.subtitle != null) tracks.subtitle.index else file.playback_defaults?.subtitle?.selected_index

/**
 * What Play would use now, short enough for one line: "English · Atmos", "Off",
 * "4K Dolby Vision". Another server says nothing about object audio or which
 * track it would pick, so one of its files reads "English · 5.1", or "3 audio
 * tracks" until the viewer has chosen.
 */
internal fun encoreSelection(file: MediaFileDto, tracks: PreplayTracks): Triple<String, String, String> {
    val audio = file.audio_streams.find { it.index == chosenAudio(file, tracks) }?.let { stream ->
        val name = encoreAudioName(stream).first
        val kind = if (file.sharedFile != null) stream.channels?.let(::audioChannelName) else audioMark(stream.codec, stream.object_audio)?.first?.let(::audioPill)
        listOfNotNull(name, kind).joinToString(" · ")
    } ?: if (file.audio_streams.isEmpty()) "None" else if (file.sharedFile != null) "${file.audio_streams.size} audio tracks" else "Default"
    val subtitles = file.subtitle_streams.find { it.index == chosenSubtitle(file, tracks) }?.let { encoreSubtitleName(it).first } ?: "Off"
    return Triple(audio, subtitles, encoreVersionName(file))
}

/**
 * The three lists of the track panel. Choosing what the server would pick
 * anyway goes back to no choice at all, so nothing is pinned by looking.
 */
internal fun encoreTrackChoices(
    file: MediaFileDto,
    files: List<MediaFileDto>,
    tracks: PreplayTracks,
    onTracks: (PreplayTracks) -> Unit,
    onVersion: (Long) -> Unit,
): Triple<List<RemoteChoice>, List<RemoteChoice>, List<RemoteChoice>> {
    val defaults = file.playback_defaults
    val usable = file.available && file.probed
    fun choice(key: String, name: Pair<String, String>, selected: Boolean, act: () -> Unit) =
        RemoteChoice(key, name.first, selected, name.second.ifEmpty { null }) { act(); RemoteOutcome.Applied }
    fun marked(name: Pair<String, String>, default: Boolean) = if (default) name.first to listOf(name.second, "Default").filter { it.isNotEmpty() }.joinToString(" · ") else name
    val audio = if (!usable) emptyList() else file.audio_streams.mapNotNull { stream ->
        val index = stream.index ?: return@mapNotNull null
        val default = index == defaults?.audio?.selected_index
        choice("audio:$index", marked(encoreAudioName(stream), default), index == chosenAudio(file, tracks)) { onTracks(tracks.copy(audio = index.takeUnless { default || it == onlyAudio(file) })) }
    }
    val current = chosenSubtitle(file, tracks)
    val offIsDefault = defaults != null && defaults.subtitle.selected_index == null
    val subtitles = if (!usable) emptyList() else listOf(
        choice("subtitle:off", "Off" to "", current == null) { onTracks(tracks.copy(subtitle = if (offIsDefault) null else SubtitleChoice(null))) },
    ) + file.subtitle_streams.mapNotNull { stream ->
        val index = stream.index ?: return@mapNotNull null
        val default = index == defaults?.subtitle?.selected_index
        choice("subtitle:$index", marked(encoreSubtitleName(stream), default), index == current) { onTracks(tracks.copy(subtitle = if (default) null else SubtitleChoice(index, stream.track_id))) }
    }
    val versions = files.map { version ->
        val facts = qualityFacts(version, comparing = true).filter { version.sharedFile == null || it.kind != MediaFactKind.Audio }
            .joinToString(" · ") { it.label }.ifEmpty { "Original" }
        val info = listOfNotNull(
            "Missing on the server".takeIf { !version.available }, encoreFileStats(version),
            version.video_codec?.uppercase(), version.container?.uppercase(),
            version.filename.takeIf { version.sharedFile == null && it.isNotBlank() }, version.dv_facts,
        ).joinToString(" · ")
        choice("version:${version.id}", facts to info, version.id == file.id) { onVersion(version.id) }
    }
    return Triple(audio, subtitles, versions)
}

/** The companion remote's keys for this page, in drawn order. Each row adds its own under it. */
internal fun encoreDetailKeys(actions: List<String>, selection: Boolean, strip: List<String>, detail: ItemDetail, siblings: List<Item>): List<String> = buildList {
    addAll(actions)
    add("detail:more")
    if (selection) add("detail:selection")
    addAll(strip)
    (detail.children.ifEmpty { siblings }).forEach { add("row:detail-children:item:${it.id}") }
    detail.editions.forEach { add("row:detail-editions:item:${it.id}") }
}

// ---- the page ----

/** Lets what has scrolled up go out before it reaches the tab pill, which has no background of its own. */
private fun Modifier.fadeUnderPill(scrolled: () -> Boolean): Modifier = this
    .graphicsLayer { compositingStrategy = if (scrolled()) CompositingStrategy.Offscreen else CompositingStrategy.Auto }
    .drawWithContent {
        drawContent()
        if (scrolled()) drawRect(Brush.verticalGradient(listOf(Color.Transparent, Color.Black), startY = 84.dp.toPx(), endY = 104.dp.toPx()), blendMode = BlendMode.DstIn)
    }

internal enum class DetailPanel { Tracks, More, File }

/**
 * [primary] null means the title has nothing to play. [pending] means its
 * episode is still being looked up: the button is there from the first frame
 * and only its label and target arrive later, so focus never moves for it.
 */
@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class)
@Composable
internal fun EncoreDetail(
    vm: AppViewModel,
    detail: ItemDetail,
    best: MediaFileDto?,
    durationMs: Long?,
    annotations: ItemAnnotations?,
    onAnnotations: (ItemAnnotations) -> Unit,
    /** The title the lists hold: this one, or the show an episode belongs to. */
    listedId: Long?,
    siblings: List<Item>?,
    seriesPlayback: EpisodePlaybackTarget?,
    pending: Boolean,
    canResume: Boolean,
    tracks: PreplayTracks,
    onTracks: (PreplayTracks) -> Unit,
    onVersion: (Long) -> Unit,
    binge: BingeShowState?,
    primaryFocus: FocusRequester,
    onPrimary: (() -> Unit)?,
    onStartOver: (() -> Unit)?,
    onOpenItem: (Long) -> Unit,
    onReload: () -> Unit,
    /** Parts and chapters, for a title whose files are not one picture with tracks. */
    media: (@Composable () -> Unit)?,
    shared: SharedPage? = null,
    /** The companion remote's way to start a shared title: from the beginning, or where the main action would. */
    remoteStart: ((fromStart: Boolean) -> RemoteDeferredEffect?)? = null,
) {
    val item = detail.item
    val scope = rememberCoroutineScope()
    val notice = shared?.notice
    val video = best?.takeIf { item.isPlayableVideo && notice == null }
    val itemFocus = rememberItemFocus(item.id)
    val moreFocus = remember { FocusRequester() }
    val showsPrimary = onPrimary != null || pending || notice != null
    var lastAction by remember { mutableStateOf<FocusRequester?>(null) }
    var actionsFocused by remember { mutableStateOf(false) }
    // The part under the header that has focus; null for the header itself.
    var section by remember { mutableStateOf<String?>(null) }

    // First focus: the main action, in the page's first frame, or the card a
    // returning viewer opened. Nothing that arrives later moves it.
    LaunchedEffect(siblings == null) {
        if (itemFocus.settled) return@LaunchedEffect
        val cards = detail.children.ifEmpty { siblings.orEmpty() } + detail.editions
        if (itemFocus.returning && (cards.any { it.id == itemFocus.id } || siblings == null)) return@LaunchedEffect
        withFrameNanos { }
        runCatching { (if (showsPrimary) primaryFocus else moreFocus).requestFocus() }
        itemFocus.settled = true
        shared?.onArrived?.invoke()
    }
    // The main action turned out to have nothing behind it.
    LaunchedEffect(showsPrimary) {
        if (!showsPrimary && itemFocus.settled && !actionsFocused) { withFrameNanos { }; runCatching { moreFocus.requestFocus() } }
    }

    // Try again is the way on, unless the viewer is down among the episodes.
    LaunchedEffect(notice != null) {
        if (notice != null && itemFocus.settled && section == null) { withFrameNanos { }; runCatching { primaryFocus.requestFocus() } }
    }

    // The header stays: the page moves only as far as the row in focus needs.
    val scroll = rememberScrollState()
    val bottoms = remember { mutableStateMapOf<String, Pair<Int, Int>>() }
    // A row of cards ends in its own padding, which may stay below the screen.
    val slack = with(LocalDensity.current) { 10.dp.roundToPx() }
    LaunchedEffect(section, section?.let { bottoms[it] }, scroll.viewportSize) {
        val (top, bottom) = section?.let { bottoms[it] } ?: (0 to 0)
        if (scroll.viewportSize > 0) scroll.animateScrollTo((bottom - slack - scroll.viewportSize).coerceIn(0, top.coerceAtLeast(0)))
    }
    fun part(name: String) = Modifier
        .onPlaced { val top = it.positionInParent().y.roundToInt(); bottoms[name] = top to top + it.size.height }
        .onFocusChanged { if (it.hasFocus) section = name }

    var panel by remember(item.id) { mutableStateOf<DetailPanel?>(null) }
    var next by remember(item.id) { mutableStateOf<DetailPanel?>(null) }
    val closePanel = { panel = next; next = null }

    val edits = rememberDetailEdits(vm, item, annotations, onAnnotations, listedId, onReload)

    @Composable
    fun action(key: String, label: String, focus: FocusRequester, icon: ImageVector, primary: Boolean = false, busy: Boolean = false, deferred: (() -> RemoteDeferredEffect?)? = null, press: () -> Unit) = EncoreButton(
        label, { if (!busy) press() }, icon = icon, primary = primary, busy = busy,
        modifier = Modifier.focusRequester(focus).onFocusChanged { if (it.isFocused) lastAction = focus }
            .remotePress("detail:$key", label, enabled = !busy, deferred = deferred, press = press),
    )

    Box(Modifier.fillMaxSize()) {
        EncoreBackdrop(item.wideArt)
        val rows = LocalBringIntoViewSpec.current
        CompositionLocalProvider(LocalBringIntoViewSpec provides PageScrollsItself) {
            Column(Modifier.fillMaxSize().fadeUnderPill { scroll.value > 0 }.verticalScroll(scroll)) {
                Column(
                    Modifier.fillMaxWidth().padding(start = EncoreTvEdge, end = EncoreTvEdge, top = 90.dp, bottom = 4.dp)
                        .onFocusChanged { if (it.hasFocus) { section = null; if (itemFocus.settled) itemFocus.forget() } },
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    val show = item.show_title ?: detail.ancestors.firstOrNull { it.kind == "show" }?.title
                    val within = show != null && show != item.title
                    DetailTitle(item, titleLogoSize(FormFactor.Television)) { EncoreHeadline(if (within) show!! else item.title, 40, Modifier.widthIn(max = 640.dp)) }
                    if (within) Text(encoreEpisodeLine(item) ?: item.title, color = OnBg, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    EncoreFactsLine(encoreMeta(item, best?.duration_ms ?: durationMs), pageFacts(best, detail), from = item.shared?.serverName)
                    (annotations?.ratings ?: shared?.ratings)?.takeIf { it.isNotEmpty() && !within }?.let { ratings ->
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) { ratings.forEach { RatingChip(it) } }
                    }
                    if (notice != null) SharedNoticeLines(notice)
                    else if (canResume) episodeProgress(item)?.let { EncoreProgress(it, encoreRemaining(item), Modifier.padding(vertical = 2.dp)) }
                    val preview = if (video != null && shared != null) video.sharedFile?.reference?.let {
                        rememberFilePreview(vm, it, shared.serverName, tracks, video)
                    } else null
                    if (video != null && shared != null && video.sharedFile != null) {
                        PlayPreviewCard(preview, PreviewLayout.Television) { shared.playOriginal(video.id, tracks) }
                    }
                    @Composable
                    fun secondaryActions() {
                        onStartOver?.let { action("start-over", "Start over", remember { FocusRequester() }, Icons.Filled.Refresh, busy = shared?.busy == true, deferred = remoteStart?.let { start -> { start(true) } }, press = it) }
                        // It has no place on a list, so what is left to do with it stands here.
                        if (shared?.canMark == true) (item.watch?.watched == true).let { watched ->
                            action("watched", if (watched) "Mark unwatched" else "Mark watched", remember { FocusRequester() }, if (watched) Icons.Filled.Refresh else Icons.Filled.Check, busy = edits.marking) { edits.mark(!watched) }
                        }
                        annotations?.let { action("watchlist", if (it.watchlist) "On watchlist" else "Watchlist", remember { FocusRequester() }, if (it.watchlist) Icons.Filled.Check else Icons.Filled.Add) { edits.toggle("watchlist") } }
                        if (binge?.context?.kind == "episode") BingeSkipButton(vm, binge)
                        action("more", "More", moreFocus, Icons.Filled.MoreHoriz) { panel = DetailPanel.More }
                    }
                    val inlineTracks = preview?.offerOriginal == true
                    Row(
                        Modifier.onFocusChanged { actionsFocused = it.hasFocus }
                            .focusProperties { onEnter = { if (requestedFocusDirection == FocusDirection.Up || requestedFocusDirection == FocusDirection.Down) lastAction?.requestFocus() } }
                            .focusGroup(),
                        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (showsPrimary) action(
                            "play",
                            when {
                                notice != null -> "Try again"
                                item.kind == "photo" -> "View full size"
                                seriesPlayback != null -> seriesPlayLabel(seriesPlayback)
                                canResume -> "Resume"
                                else -> "Play"
                            },
                            primaryFocus, if (notice != null) Icons.Filled.Refresh else if (item.kind == "photo") Icons.Filled.Image else Icons.Filled.PlayArrow, primary = true,
                            busy = onPrimary == null && notice == null || shared?.busy == true, deferred = remoteStart?.let { start -> { start(false) } },
                        ) { if (notice != null) shared.onRetry() else onPrimary?.invoke() }
                        if (inlineTracks && shared != null && video != null) {
                            action("play-original", "Play original", remember { FocusRequester() }, Icons.Filled.PlayArrow,
                                busy = shared.busy) { shared.playOriginal(video.id, tracks) }
                            action("selection", "Audio and subtitles", remember { FocusRequester() }, Icons.Filled.ClosedCaption) {
                                panel = DetailPanel.Tracks
                            }
                        }
                        if (!inlineTracks) secondaryActions()
                    }
                    if (inlineTracks) {
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            secondaryActions()
                        }
                    } else video?.let { file -> SelectionLine(encoreSelection(file, tracks)) { panel = DetailPanel.Tracks } }
                    item.overview?.takeIf { it.isNotBlank() }?.let {
                        Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium.copy(lineHeight = 19.sp), maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 3.dp).widthIn(max = 620.dp))
                    }
                }
                // Offloading and a binge plan draw nothing for most titles.
                Column(part("extras").fillMaxWidth().padding(horizontal = EncoreTvEdge), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (item.hasOffloadedLeaves) OffloadSection(vm, item, onReload = onReload)
                    binge?.let { BingeSection(vm, it, primaryFocus) }
                }
                CompositionLocalProvider(LocalBringIntoViewSpec provides rows) {
                    val children = detail.children.ifEmpty { siblings.orEmpty() }
                    val cards = remember(children, detail.editions) { (children + detail.editions).map { it.id } }
                    itemFocus.Arrive(cards, enabled = itemFocus.returning, complete = siblings != null) { }
                    if (children.isNotEmpty()) {
                        val episodes = children.first().kind == "episode"
                        // This episode, or the one (or its season) that Play means.
                        val current = if (detail.children.isEmpty()) item.id
                        else seriesPlayback?.episode?.let { next -> if (episodes) next.id else children.firstOrNull { it.season_number != null && it.season_number == next.season_number }?.id }
                        val upNext = children.indexOfFirst { it.id == current }.takeIf { it >= 0 }?.let { children[(it - 1).coerceAtLeast(0)].id }
                        Box(part("children")) {
                            MediaRow(
                                title = when {
                                    detail.children.isEmpty() -> item.season_number?.let { "Season $it" } ?: "Episodes"
                                    item.kind == "show" && !episodes -> "Seasons"
                                    episodes -> "Episodes"
                                    else -> "Contents"
                                },
                                items = children, remoteKey = "detail-children", landscape = episodes,
                                posterWidth = if (episodes) EpisodeStillWidth else 104.dp,
                                shown = { if (episodes) it.copy(title = encoreEpisodeCard(it), resolution = null) else it },
                                captions = { child -> listOf(if (episodes) encoreEpisodeState(child, binge) else encoreSeasonState(child)) },
                                cardModifier = { itemFocus.card(it.id, cards.indexOf(it.id)) },
                                // An episode's row opens on the one before it, so both ways are in sight.
                                revealItem = if (itemFocus.returning) itemFocus.id else upNext.takeIf { section == null },
                                revealAtStart = !itemFocus.returning, enterItem = current,
                                onOpen = { if (it.id == item.id) runCatching { (if (showsPrimary) primaryFocus else moreFocus).requestFocus() } else onOpenItem(it.id) },
                            )
                        }
                    }
                    if (detail.editions.isNotEmpty()) Box(part("editions")) {
                        MediaRow(
                            title = "Other editions", items = detail.editions, remoteKey = "detail-editions", posterWidth = 104.dp,
                            cardModifier = { itemFocus.card(it.id, cards.indexOf(it.id)) }, onOpen = { onOpenItem(it.id) },
                        )
                    }
                }
                // Long and made of ordinary controls: it scrolls to the one in focus.
                media?.let { CompositionLocalProvider(LocalBringIntoViewSpec provides rows) { Box(Modifier.onFocusChanged { if (it.hasFocus) section = "media" }) { it() } } }
                Spacer(Modifier.height(27.dp))
            }
        }
    }

    when (panel) {
        null -> Unit
        DetailPanel.Tracks -> video?.let { TracksPanel(vm, it, detail.files, tracks, onTracks, onVersion, onReload, closePanel) }
        DetailPanel.More -> DetailMorePanel(vm, detail, annotations, listedId, edits, onOpenItem, onFile = if (video != null && item.capabilities.fileDetails) ({ next = DetailPanel.File }) else null, onClose = closePanel, canMark = shared?.canMark != false)
        DetailPanel.File -> video?.let { DetailFilePanel(vm, it, closePanel) }
    }
}

/** What a file is, for the line under its title. Another server's file is not said to play any one of its tracks. */
internal fun pageFacts(best: MediaFileDto?, detail: ItemDetail): List<MediaFact> {
    // A title its server cannot play now is still what it is.
    val file = best ?: detail.files.firstOrNull { it.sharedFile != null } ?: return emptyList()
    return qualityFacts(file).filter { file.sharedFile == null || it.kind != MediaFactKind.Audio }
}

/** A companion remote's control: [deferred] when it starts another server's title, which the viewer then confirms. */
internal fun Modifier.remotePress(key: String, label: String, enabled: Boolean, deferred: (() -> RemoteDeferredEffect?)?, press: () -> Unit): Modifier =
    if (deferred == null) remoteAction(key, label, enabled = enabled) { press(); RemoteOutcome.Applied }
    else remoteAction(key, label, enabled = enabled, deferred = { if (it.type == "select") deferred() else null }) { RemoteOutcome.Unsupported }

/** Why another server's title cannot be played, where its progress would be. */
@Composable
internal fun SharedNoticeLines(notice: SharedNotice, modifier: Modifier = Modifier) {
    Column(modifier.padding(vertical = 2.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Icon(Icons.Filled.WifiOff, contentDescription = null, tint = OnBg, modifier = Modifier.size(18.dp))
            Text(notice.title, color = OnBg, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.SemiBold)
        }
        notice.detail?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium) }
    }
}

/** What an Encore title page can change: the viewer's lists and what is watched. */
internal class DetailEdits(val toggle: (list: String) -> Unit, val mark: (watched: Boolean) -> Unit, val marking: Boolean)

@Composable
internal fun rememberDetailEdits(
    vm: AppViewModel,
    item: Item,
    annotations: ItemAnnotations?,
    onAnnotations: (ItemAnnotations) -> Unit,
    /** The title the lists hold: this one, or the show an episode belongs to. */
    listedId: Long?,
    onReload: () -> Unit,
): DetailEdits {
    val scope = rememberCoroutineScope()
    // One write per list at a time; a failure undoes only its own change.
    var listBusy by remember(item.id) { mutableStateOf(emptySet<String>()) }
    val latest by androidx.compose.runtime.rememberUpdatedState(annotations)
    fun toggle(list: String) {
        val now = latest ?: return
        val id = listedId ?: return
        if (list in listBusy) return
        listBusy = listBusy + list
        fun ItemAnnotations.with(on: Boolean) = if (list == "watchlist") copy(watchlist = on) else copy(favorite = on)
        val target = if (list == "watchlist") !now.watchlist else !now.favorite
        onAnnotations(now.with(target))
        scope.launch {
            val saved = catchingUnlessCancelled { vm.setListed(id, list, target) }.isSuccess
            if (saved) vm.refreshLists() else latest?.let { onAnnotations(it.with(!target)) }
            listBusy = listBusy - list
        }
    }
    var changingWatch by remember { mutableStateOf(false) }
    fun mark(watched: Boolean) {
        if (changingWatch) return
        changingWatch = true
        scope.launch { catchingUnlessCancelled { vm.markWatched(item, watched) }; changingWatch = false; onReload() }
    }
    return DetailEdits(::toggle, ::mark, changingWatch)
}

/** Everything a title offers that its page does not draw. [extra] rows come first; [onFile] null means there is no file to describe. */
@Composable
internal fun DetailMorePanel(
    vm: AppViewModel,
    detail: ItemDetail,
    annotations: ItemAnnotations?,
    listedId: Long?,
    edits: DetailEdits,
    onOpenItem: (Long) -> Unit,
    onFile: (() -> Unit)?,
    onClose: () -> Unit,
    extra: List<RemoteChoice> = emptyList(),
    canMark: Boolean = true,
) {
    val item = detail.item
    EncorePanel("More", listOf(EncorePanelTab("More", extra + buildList {
        fun row(key: String, label: String, detail: String? = null, on: Boolean = false, act: () -> Unit) =
            add(RemoteChoice(key, label, on, detail) { act(); RemoteOutcome.Applied })
        val rollup = item.rollup
        if (!item.capabilities.markWatched || !canMark) Unit
        else if (rollup != null) {
            if (rollup.leaves > rollup.watched) row("watched", markWatchedLabel(item.kind)) { edits.mark(true) }
            if (rollup.watched > 0) row("unwatched", markUnwatchedLabel(item.kind)) { edits.mark(false) }
        } else if (item.kind != "photo" && !item.isBook) {
            val watched = item.watch?.watched == true
            row("watched", if (watched) "Mark unwatched" else "Mark watched") { edits.mark(!watched) }
        }
        annotations?.let { row("favorite", "Favorite", "The whole show".takeIf { listedId != item.id }, on = it.favorite) { edits.toggle("favorite") } }
        detail.ancestors.filter { it.kind == "show" || it.kind == "season" }.reversed().forEach { above ->
            row("open:${above.id}", "Go to ${above.title}") { onOpenItem(above.id) }
        }
        onFile?.let { row("file", "File details", "Video, Dolby Vision, preparation and diagnostics", act = it) }
    }, note = "Nothing more for this title.") { first ->
        if (item.capabilities.tags && (item.kind == "movie" || item.kind == "show")) Column(if (LocalEncoreTouch.current) first else first.padding(start = 14.dp, end = 14.dp, top = 10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) { ItemTagsSection(vm, item.id) }
    }), onClose)
}

internal fun encoreEpisodeCard(episode: Item): String = listOfNotNull(episode.episode_number?.toString(), episode.title).joinToString(" · ")

/** Under an episode's card: where the viewer is with it, else how long it is; its binge state when it has one. */
internal fun encoreEpisodeState(episode: Item, binge: BingeShowState? = null): String {
    val left = encoreRemaining(episode)
    val own = when {
        episode.watch?.watched == true -> left?.let { "Rewatching · $it" } ?: "Watched"
        else -> left ?: episode.runtime_ms?.takeIf { it > 0 }?.let(::encoreDuration) ?: episode.air_date.orEmpty()
    }
    val badge = binge?.let { tv.plurx.app.data.bingeBadge(it.status, episode.season_number ?: 0, episode.episode_number ?: 0, episode.id, it.people) }
    return listOfNotNull(own.ifEmpty { null }, badge?.text).joinToString(" · ")
}

internal fun encoreSeasonState(season: Item): String =
    season.rollup?.takeIf { it.leaves > 0 }?.let { if (it.watched >= it.leaves) "Watched" else "${it.watched} of ${it.leaves} watched" } ?: season.year?.toString().orEmpty()

/** What Play would use now, and the way to change it. */
@Composable
private fun SelectionLine(selection: Triple<String, String, String>, onOpen: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    val (audio, subtitles, version) = selection
    val spoken = "Audio $audio. Subtitles $subtitles. Version $version. Change audio, subtitles or version"
    Row(
        Modifier
            .padding(top = 5.dp)
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, MaterialTheme.shapes.medium, rest = SurfaceColor.copy(alpha = 0.92f), border = Outline, scale = 1.02f)
            .remoteAction("detail:selection", "Audio, subtitles and version") { onOpen(); RemoteOutcome.Applied }
            .clickable(role = Role.Button, onClick = onOpen)
            .semantics { contentDescription = spoken }
            .height(34.dp).padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        @Composable fun part(icon: ImageVector?, label: String, value: String) {
            icon?.let { Icon(it, contentDescription = null, tint = encoreQuietInk(focused), modifier = Modifier.padding(end = 6.dp).size(14.dp)) }
            Text(label, color = encoreQuietInk(focused), fontSize = 13.sp, maxLines = 1, modifier = Modifier.padding(end = 5.dp))
            Text(value, color = encoreInk(focused), fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(end = 15.dp).widthIn(max = 220.dp))
        }
        part(Icons.AutoMirrored.Filled.VolumeUp, "Audio", audio)
        part(Icons.Filled.ClosedCaption, "Subtitles", subtitles)
        part(null, "Version", version)
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = encoreInk(focused), modifier = Modifier.size(18.dp))
    }
}

/** Audio, subtitles and version of a title: a side panel on a television, a bottom sheet elsewhere. */
@Composable
internal fun TracksPanel(
    vm: AppViewModel,
    file: MediaFileDto,
    files: List<MediaFileDto>,
    tracks: PreplayTracks,
    onTracks: (PreplayTracks) -> Unit,
    onVersion: (Long) -> Unit,
    onReload: () -> Unit,
    onClose: () -> Unit,
    initialTab: Int = 0,
) {
    val generated = remember(file.id, Session.playbackAuthorization().generation) { ItemSubtitleSelection() }
    val (audio, subtitles, versions) = encoreTrackChoices(file, files, tracks, onTracks = { generated.cancel(); onTracks(it) }, onVersion = onVersion)
    val notice = preplaySubtitleNotice(preplayCost(vm, file, tracks))
    val unread = when {
        !file.available -> "This file is missing on the server."
        !file.probed -> "The server has not read this file's tracks yet."
        else -> null
    }
    EncorePanel("Audio and subtitles", listOf(
        EncorePanelTab("Audio", audio, note = unread ?: "This file has no audio."),
        EncorePanelTab("Subtitles", subtitles, note = unread) {
            Column(Modifier.padding(start = 14.dp, end = 14.dp, top = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                notice?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodySmall) }
                if (unread == null && file.video_codec != null && file.sharedFile == null) AISubtitleItemSection(vm, file, file.available, tracks, generated, onReload) { onTracks(tracks.copy(subtitle = it)) }
            }
        },
        EncorePanelTab("Version", versions),
    ), onClose, initialTab)
}

/** Everything technical about the file, for whoever asks (GTV-20). */
@Composable
internal fun DetailFilePanel(vm: AppViewModel, file: MediaFileDto, onClose: () -> Unit) {
    EncorePanel("File details", listOf(EncorePanelTab("File details") { first ->
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            @Composable fun lines(title: String, vararg text: String?, modifier: Modifier = Modifier) = EncoreReadable(modifier) {
                Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    Text(title, color = Muted, style = MaterialTheme.typography.labelLarge)
                    text.filterNotNull().forEach { Text(it, color = OnBg, style = MaterialTheme.typography.bodyMedium) }
                }
            }
            lines("Languages", englishAvailability(file), modifier = first)
            if (!file.available) lines("Missing", file.missing_path ?: "This file is missing on the server and cannot be played.")
            videoFacts(file).takeIf { it.isNotEmpty() }?.let { EncoreReadable { FactSection("Video", it) } }
            dolbyVisionFacts(file).takeIf { it.isNotEmpty() }?.let { EncoreReadable { FactSection("Dolby Vision", it) } }
            if (file.video_codec != null && file.available) PictureSection(vm, file, Modifier.padding(horizontal = 14.dp, vertical = 8.dp))
            fileFacts(file).takeIf { it.isNotEmpty() }?.let { EncoreReadable { FactSection("File", it) } }
            lines("Preparation", preparationLine(file), file.vod_index_refusal)
            lines("Diagnostics", if (file.probed) "Media metadata available." else "Media metadata has not been read yet.")
        }
    }), onClose)
}

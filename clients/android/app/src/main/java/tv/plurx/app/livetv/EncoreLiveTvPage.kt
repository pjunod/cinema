package tv.plurx.app.livetv

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.StarBorder
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.Tv
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.RectangleShape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.launch
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreIconButton
import tv.plurx.app.ui.EncoreMessage
import tv.plurx.app.ui.EncorePageTitle
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.encoreCorner
import tv.plurx.app.ui.encoreCovered
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor

/*
 * Encore's Live TV page on a phone, a foldable and a tablet: the picture on
 * top, the channels or the guide under it. The guide's own bar changes how
 * much of the page each has; full screen is LiveTvScreen's.
 */

/**
 * Where the picture stands. [Beside]: with what is on and every control at its
 * side. [Under]: across the page, with them under it. [Strip]: in a strip over
 * a tall guide.
 */
internal enum class EncoreStageForm { Beside, Under, Strip }

private val StripPicture = 80.dp
private val LeastPicture = 96.dp

/**
 * The head of the page: the picture, the words about it and its controls. One
 * layout for every form, so the picture is resized where it is and its surface
 * is never made again. The controls are measured first and always drawn whole;
 * the words scroll, and the picture gives way, when there is not room for all.
 */
@Composable
internal fun EncoreLiveStage(
    form: EncoreStageForm,
    /** The height the page has for this. */
    room: Dp,
    /** The most of it the picture takes. */
    tallest: Dp,
    modifier: Modifier = Modifier,
    /** The margin of the words and the controls under a picture that runs to the page's edges. */
    inset: Dp = 0.dp,
    /** The controls stand between the picture and the words, which run on below [room]. */
    wordsLast: Boolean = false,
    picture: @Composable () -> Unit,
    words: @Composable () -> Unit,
    controls: @Composable () -> Unit,
) {
    val shape = encoreCorner(16.dp)
    val scale = LocalDensity.current.fontScale
    Layout(
        content = {
            Box(propagateMinConstraints = true) { picture() }
            Box(Modifier.verticalScroll(rememberScrollState())) { words() }
            Box { controls() }
        },
        modifier = modifier.then(if (form == EncoreStageForm.Strip) Modifier.clip(shape).background(SurfaceColor).border(1.dp, Outline, shape) else Modifier),
    ) { (pictureAt, wordsAt, controlsAt), limits ->
        val width = limits.maxWidth
        val gap = 12.dp.roundToPx()
        val least = LeastPicture.roundToPx()
        val roomPx = room.roundToPx()
        when (form) {
            EncoreStageForm.Strip -> {
                val high = StripPicture.roundToPx()
                val wide = high * 16 / 9
                val wanted = controlsAt.maxIntrinsicWidth(Constraints.Infinity)
                val beside = width - wide - gap * 4 - wanted >= (150.dp * scale).roundToPx()
                val row = if (beside) wanted else width - gap * 2
                val controlsPart = controlsAt.measure(Constraints.fixedWidth(row.coerceAtLeast(0)))
                val wordsWidth = (width - wide - gap * 2 - if (beside) wanted + gap * 2 else 0).coerceAtLeast(0)
                val wordsPart = wordsAt.measure(Constraints(minWidth = wordsWidth, maxWidth = wordsWidth, maxHeight = roomPx.coerceAtLeast(high)))
                val picturePart = pictureAt.measure(Constraints.fixed(wide, high))
                val head = maxOf(high, wordsPart.height, if (beside) controlsPart.height else 0)
                layout(width, if (beside) head else head + gap + controlsPart.height + gap) {
                    picturePart.place(0, (head - high) / 2)
                    wordsPart.place(wide + gap, (head - wordsPart.height) / 2)
                    if (beside) controlsPart.place(width - gap - wanted, (head - controlsPart.height) / 2)
                    else controlsPart.place(gap, head + gap)
                }
            }
            EncoreStageForm.Beside -> {
                val high = minOf(width * 48 / 100 * 9 / 16, tallest.roundToPx()).coerceAtLeast(least)
                val wide = high * 16 / 9
                val across = wide + gap * 2
                val side = (width - across).coerceAtLeast(0)
                val controlsPart = controlsAt.measure(Constraints.fixedWidth(side))
                val wordsRoom = maxOf(high - controlsPart.height - gap, (72.dp * scale).roundToPx())
                    .coerceAtMost(roomPx - controlsPart.height - gap).coerceAtLeast(0)
                val wordsPart = wordsAt.measure(Constraints(minWidth = side, maxWidth = side, maxHeight = wordsRoom))
                val picturePart = pictureAt.measure(Constraints.fixed(wide, high))
                val total = maxOf(high, wordsPart.height + gap + controlsPart.height)
                layout(width, total) {
                    picturePart.place(0, 0)
                    wordsPart.place(across, 0)
                    controlsPart.place(across, total - controlsPart.height)
                }
            }
            EncoreStageForm.Under -> {
                val side = (width - inset.roundToPx() * 2).coerceAtLeast(0)
                val controlsPart = controlsAt.measure(Constraints.fixedWidth(side))
                val spare = roomPx - controlsPart.height - gap
                val wordsPart = wordsAt.measure(
                    Constraints(minWidth = side, maxWidth = side, maxHeight = if (wordsLast) 2_000.dp.roundToPx() else (spare - least - gap).coerceAtLeast(0)),
                )
                val wordsHigh = if (wordsPart.height == 0) 0 else wordsPart.height + gap
                val high = minOf(width * 9 / 16, tallest.roundToPx(), if (wordsLast) spare else spare - wordsHigh).coerceAtLeast(least)
                val picturePart = pictureAt.measure(Constraints.fixed(width, high))
                layout(width, high + gap + controlsPart.height + wordsHigh) {
                    val from = inset.roundToPx()
                    picturePart.place(0, 0)
                    if (wordsLast) {
                        controlsPart.place(from, high + gap)
                        wordsPart.place(from, high + gap + controlsPart.height + gap)
                    } else {
                        wordsPart.place(from, high + gap)
                        controlsPart.place(from, high + gap + wordsHigh)
                    }
                }
            }
        }
    }
}

/**
 * Controls on as many lines as their words need, so none is cut or left out
 * whatever the width or the text size. A line's spare width goes to its amber
 * one, or to all of them alike; one that is only a mark keeps its size.
 */
@Composable
internal fun EncoreControlLines(
    controls: List<EncoreControl>,
    modifier: Modifier = Modifier,
    stacked: Boolean = false,
    /** The control that always starts a new line. */
    breakAt: Int = -1,
) {
    Layout({ controls.forEach { EncoreControlButton(it, stacked) } }, modifier) { parts, limits ->
        val gap = (if (stacked) 8.dp else 10.dp).roundToPx()
        val room = limits.maxWidth
        val bounded = limits.hasBoundedWidth
        val ease = if (stacked) 0 else 14.dp.roundToPx()
        val wanted = parts.mapIndexed { index, part -> (part.maxIntrinsicWidth(Constraints.Infinity) + if (controls[index].markOnly) 0 else ease).let { if (bounded) it.coerceAtMost(room) else it } }
        val lines = mutableListOf<MutableList<Int>>()
        var used = 0
        parts.indices.forEach { index ->
            if (lines.isEmpty() || index == breakAt || bounded && used + gap + wanted[index] > room) { lines += mutableListOf(index); used = wanted[index] }
            else { lines.last() += index; used += gap + wanted[index] }
        }
        val widths = lines.map { line ->
            val free = if (bounded) room - gap * (line.size - 1) else line.sumOf { wanted[it] }
            val spare = free - line.sumOf { wanted[it] }
            val amber = line.filter { controls[it].primary }
            val stretch = amber.ifEmpty { line.filter { !controls[it].markOnly } }
            val kept = line.filter { it !in stretch }.sumOf { wanted[it] }
            val equal = if (amber.isEmpty() && stretch.isNotEmpty()) (free - kept) / stretch.size else 0
            line.map { index ->
                when {
                    index !in stretch -> wanted[index]
                    equal >= stretch.maxOf { wanted[it] } -> equal
                    else -> wanted[index] + spare / stretch.size
                }
            }
        }
        val placed = lines.mapIndexed { at, line -> line.mapIndexed { index, part -> parts[part].measure(Constraints.fixedWidth(widths[at][index])) } }
        val heights = placed.map { line -> line.maxOf { it.height } }
        layout(if (bounded) room else widths.maxOfOrNull { line -> line.sum() + gap * (line.size - 1) } ?: 0, heights.sum() + gap * (lines.size - 1).coerceAtLeast(0)) {
            var y = 0
            placed.forEachIndexed { at, line ->
                var x = 0
                line.forEach { it.placeRelative(x, y); x += it.width + gap }
                y += heights[at] + gap
            }
        }
    }
}

/** What the button at the end of the guide's bar does; dragging the bar the way its arrow points does the same. */
internal class EncoreGuideSize(val label: String, val up: Boolean, val modifier: Modifier = Modifier, val act: () -> Unit)

/**
 * The bar along the top of the guide or the list: what it is, [content] of its
 * own, and how much of the page it has. The button is measured before anything
 * else here, so nothing on the bar can push it off. Without [size] there is no
 * picture to make room for, and neither the button nor the handle.
 */
@Composable
internal fun EncoreGuideBar(title: String, size: EncoreGuideSize?, modifier: Modifier = Modifier, content: @Composable () -> Unit = {}) {
    val shape = encoreCorner(16.dp).let { if (it is RoundedCornerShape) it.copy(bottomStart = androidx.compose.foundation.shape.CornerSize(0.dp), bottomEnd = androidx.compose.foundation.shape.CornerSize(0.dp)) else it }
    var travelled by remember { mutableFloatStateOf(0f) }
    val far = with(LocalDensity.current) { 40.dp.toPx() }
    Box(
        modifier.fillMaxWidth().testTag("live-guide-bar").clip(shape).background(SurfaceColor).border(1.dp, Outline, shape).then(
            if (size == null) Modifier else Modifier.draggable(
                rememberDraggableState { travelled += it }, Orientation.Vertical,
                onDragStarted = { travelled = 0f },
                onDragStopped = { if ((if (size.up) -travelled else travelled) >= far) size.act() },
            ),
        ),
    ) {
        if (size != null) Box(Modifier.align(Alignment.TopCenter).padding(top = 5.dp).size(44.dp, 4.dp).background(Muted.copy(alpha = 0.6f), CircleShape))
        Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 16.dp, end = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(
                Modifier.weight(1f).horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(title, color = OnBg, fontSize = 17.sp, fontWeight = FontWeight.Bold, maxLines = 1, modifier = Modifier.semantics { heading() })
                content()
            }
            size?.let { EncoreButton(it.label, it.act, it.modifier, icon = if (it.up) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown) }
        }
    }
}

/** Whether the guide or the list has the page: one choice for Live TV and Channels, kept on the device. */
@Stable
internal class EncoreGuideExpansion(private val keep: (Boolean) -> Unit) {
    var expanded by mutableStateOf(false)
        private set

    /** Saving a choice sends it back here, and an earlier one can arrive after the viewer's next. */
    private var chosen = false

    fun adopt(kept: Boolean) { if (!chosen) expanded = kept }
    fun choose(expanded: Boolean) { chosen = true; this.expanded = expanded; keep(expanded) }
}

@Composable
internal fun rememberEncoreGuideExpansion(settings: SettingsStore): EncoreGuideExpansion {
    val scope = rememberCoroutineScope()
    val kept by settings.liveTvGuideExpanded.collectAsStateWithLifecycle(initialValue = null)
    val expansion = remember(settings) { EncoreGuideExpansion { scope.launch { settings.saveLiveTvGuideExpanded(it) } } }
    LaunchedEffect(kept) { kept?.let(expansion::adopt) }
    return expansion
}

/** How Live TV's page and Channels' divide the room they have under their own toolbar. */
internal class EncorePageForm(
    /** A phone held upright. */
    compact: Boolean,
    width: Dp,
    height: Dp,
    /** A channel is playing or on its way. */
    holds: Boolean,
    /** The page is a list of channels, which a low page has beside the picture. */
    list: Boolean,
    expanded: Boolean,
    /** What else is on the page leaves the picture a strip in any case. */
    stripOnly: Boolean = false,
) {
    /** A phone on its side has no height for a list under a picture. */
    val low = !compact && height < 480.dp
    val listBeside = low && holds && list
    /** The bar can give the picture's room to what stands under it, and back. */
    val sized = holds && !stripOnly && !listBeside
    val strip = stripOnly || expanded && sized
    val stage = when {
        strip -> EncoreStageForm.Strip
        compact || listBeside -> EncoreStageForm.Under
        low || width >= 720.dp && width > height -> EncoreStageForm.Beside
        else -> EncoreStageForm.Under
    }
    /** Another programme is read in the place of what is on. */
    val readsBeside = stage == EncoreStageForm.Beside && holds && !low
    /** The most of the page the picture takes. */
    val tallest = if (listBeside) height else height * 0.45f
    /** What the guide leaves: it keeps its bar, its times and two rows, and on a phone the views over it. */
    val room = (height - (if (compact) 256.dp else 192.dp)).coerceAtLeast(160.dp)
}

/** The picture's own box on the page: a tap on it is Full screen. */
@Composable
internal fun EncoreStagePicture(
    name: String,
    /** Runs to the edges of the page or of its strip. */
    square: Boolean,
    /** There is a picture to fill the screen with. */
    fills: Boolean,
    onFullscreen: () -> Unit,
    content: @Composable BoxScope.() -> Unit,
) = Box(
    Modifier.testTag("live-picture").clip(if (square) RectangleShape else encoreCorner(16.dp)).background(Color.Black)
        .semantics { contentDescription = name }
        .clickable(enabled = fills, onClickLabel = "Full screen", role = Role.Button, onClick = onFullscreen),
    contentAlignment = Alignment.Center, content = content,
)

/** How much of the programme is behind, and what is left of it. */
@Composable
private fun EncoreAirBar(airing: LiveTvAiring, now: Long, modifier: Modifier = Modifier, left: Boolean = true) {
    val progress = airing.progress ?: return
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Box(Modifier.weight(1f).height(4.dp).clip(CircleShape).background(OnBg.copy(alpha = 0.16f))) {
            Box(Modifier.fillMaxWidth(progress.coerceIn(0f, 1f)).fillMaxHeight().background(Accent, CircleShape))
        }
        airing.now?.takeIf { left && it.end > now }?.let { Text("${encoreDuration((it.end - now) * 1000)} left", color = OnBg, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
    }
}

@Composable
private fun EncoreOnAirTitle(text: String, size: Int) =
    Text(text, color = OnBg, fontSize = size.sp, lineHeight = (size + 6).sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)

@Composable
private fun EncoreOnAirLine(text: String, lines: Int = 1) =
    Text(text, color = Muted, fontSize = 14.sp, lineHeight = 20.sp, maxLines = lines, overflow = TextOverflow.Ellipsis)

/** What is on, in the words each form of the page has room for. */
@Composable
internal fun EncoreOnAir(
    form: EncoreStageForm, channel: LiveTvChannel?, airing: LiveTvAiring, now: Long, recording: String?,
    /** What the strip says in the line's place while a channel is on its way. */
    waiting: String?,
    /** A page with no height for more than what it is and when. */
    brief: Boolean,
    /** Something to tell, in the line's place. */
    note: String? = null,
    onNext: (LiveTvProgramme) -> Unit,
) {
    val programme = airing.now
    val title = programme?.title ?: channel?.guide_name ?: "Live TV"
    val name = channel?.let { "${it.guide_number} ${it.guide_name}".trim() }
    val facts = listOfNotNull(programme?.let(::encoreAiringTimes), programme?.filters?.firstOrNull(), channel?.pictureClass, recording)
    when (form) {
        EncoreStageForm.Strip -> Column(Modifier.padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            EncoreOnAirTitle(title, 17)
            EncoreOnAirLine(waiting ?: note ?: listOfNotNull(name?.let { encoreAiringLine(it, programme, now) }, recording).joinToString(" · "))
            EncoreAirBar(airing, now, Modifier.padding(top = 4.dp), left = false)
        }
        EncoreStageForm.Under -> {
            // Large text needs the width the bar would take.
            val roomy = LocalDensity.current.fontScale <= 1.3f
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                    Column(Modifier.weight(1f)) {
                        EncoreOnAirTitle(title, 22)
                        EncoreOnAirLine(note ?: (listOfNotNull(name) + facts).joinToString(" · "), lines = if (note == null) 1 else 2)
                    }
                    if (roomy) EncoreAirBar(airing, now, Modifier.width(250.dp))
                }
                if (!roomy) EncoreAirBar(airing, now, Modifier.fillMaxWidth())
            }
        }
        EncoreStageForm.Beside -> Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
            Text(
                listOfNotNull("On now", name).joinToString(" · ").uppercase(), color = Accent, fontSize = 13.sp, lineHeight = 17.sp, fontWeight = FontWeight.Bold,
                letterSpacing = 1.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            EncoreOnAirTitle(title, 24)
            val left = programme?.takeIf { brief && it.end > now }?.let { "${encoreDuration((it.end - now) * 1000)} left" }
            if (note != null) EncoreOnAirLine(note, lines = 2)
            else if (facts.isNotEmpty()) EncoreOnAirLine((facts + listOfNotNull(left)).joinToString(" · "))
            if (brief) return@Column
            EncoreAirBar(airing, now, Modifier.fillMaxWidth(0.7f))
            programme?.synopsis?.let { Text(it, color = OnBg, fontSize = 14.sp, lineHeight = 20.sp, maxLines = 2, overflow = TextOverflow.Ellipsis) }
            airing.next?.let { next ->
                Row(Modifier.clickable(role = Role.Button) { onNext(next) }, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text("Next at ${liveTvTime(next.start)}", color = Muted, fontSize = 14.sp, lineHeight = 20.sp, maxLines = 1)
                    Text(next.title, color = OnBg, fontSize = 14.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}

/** The picture's place with nothing playing: that nothing is, why, and what can be done about it. */
@Composable
internal fun EncoreIdleStrip(
    text: String,
    controls: List<EncoreControl>,
    modifier: Modifier = Modifier,
    title: String = "Nothing is playing",
    icon: ImageVector = Icons.Filled.Tv,
) = EncoreLiveStage(
    EncoreStageForm.Strip, room = 240.dp, tallest = StripPicture, modifier = modifier,
    picture = {
        Box(contentAlignment = Alignment.Center) {
            Box(Modifier.size(48.dp).border(1.dp, Outline, CircleShape), contentAlignment = Alignment.Center) { Icon(icon, contentDescription = null, tint = OnBg, modifier = Modifier.size(24.dp)) }
        }
    },
    words = {
        Column(Modifier.padding(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            EncoreOnAirTitle(title, 17)
            Text(text, color = Muted, fontSize = 14.sp, lineHeight = 20.sp)
        }
    },
    controls = { if (controls.isNotEmpty()) EncoreControlLines(controls) },
)

/** [EncoreIdleStrip] for Live TV: what was stopped, whether its tuner is free, and the way back to it. */
@Composable
internal fun EncoreNothingPlaying(
    state: LiveTvPlayerState,
    /** How a channel is started from what stands below. */
    howTo: String,
    onAgain: (LiveTvChannel) -> Unit,
    onCleanup: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val stopped = state.stopped
    val cleanup = state.message.contains("leanup")
    EncoreIdleStrip(
        if (stopped?.at == null || cleanup || state.busy) state.message
        else listOfNotNull(
            "You stopped ${"${stopped.channel.guide_number} ${stopped.channel.guide_name}".trim()} at ${liveTvTime(stopped.at)}.",
            "The tuner is free.".takeIf { stopped.released }, howTo,
        ).joinToString(" "),
        listOfNotNull(when {
            cleanup -> EncoreControl(Icons.Filled.Stop, "Retry cleanup", primary = true, act = onCleanup)
            stopped != null -> EncoreControl(Icons.Filled.PlayArrow, "Watch ${stopped.channel.guide_name} again", primary = true, enabled = !state.busy) { onAgain(stopped.channel) }
            else -> null
        }),
        modifier,
    )
}

/** What the page can ask of Live TV. */
internal class EncoreLiveTvActions(
    val onView: (LiveTvView) -> Unit,
    val onExpanded: (Boolean) -> Unit,
    val onWatch: (LiveTvChannel) -> Unit,
    val onFullscreen: () -> Unit,
    val onMore: () -> Unit,
    val onSearch: () -> Unit,
    val onClearSearch: () -> Unit,
    val onFavorites: () -> Unit,
    val onClearFilters: () -> Unit,
    val onReload: () -> Unit,
    val onCaptions: () -> Unit,
    /** Shows a listing beside the picture. Null goes back to what is playing. */
    val onInspect: (LiveTvGuideFocusTarget?) -> Unit,
    /** Opens a listing in a sheet, where there is no room beside a picture. */
    val onDetail: (LiveTvChannel, LiveTvProgramme) -> Unit,
    val onRecord: (LiveTvChannel, LiveTvProgramme) -> Unit,
    val onStopRecording: (String) -> Unit,
    val onFocusedChannel: (LiveTvChannel) -> Unit,
    val onGuideNavigation: (LiveTvGuideFocusTarget, Long?) -> Unit,
)

@Composable
internal fun EncoreLiveTvPage(
    state: LiveTvPlayerState,
    controller: LiveTvPlayer,
    channels: List<LiveTvChannel>,
    now: Long,
    dvr: DvrScreenState,
    /** A phone held upright: the picture runs to both edges and the views stand under it. */
    compact: Boolean,
    browse: LiveTvBrowseView,
    recordingsOpen: Boolean,
    /** The guide has the page and the picture a strip over it. */
    expanded: Boolean,
    search: String,
    favoritesOnly: Boolean,
    guideWindowStart: Long,
    paging: LiveTvGuidePaging,
    focusedChannelId: String?,
    guideFocusTarget: LiveTvGuideFocusTarget?,
    guideAnchorTime: Long?,
    inspected: LiveTvGuideFocusTarget?,
    actions: EncoreLiveTvActions,
    playerSurface: @Composable () -> Unit,
    /** The listing being read beside the picture. */
    details: @Composable (LiveTvChannel, LiveTvProgramme) -> Unit,
    recordings: @Composable (Modifier) -> Unit,
    /** A phone's guide: one channel's schedule, or its own grid. */
    schedule: @Composable (Modifier) -> Unit,
) {
    val holds = liveTvHoldsPicture(state.playing, state.busy, state.watching != null)
    val side = if (compact) 16.dp else 0.dp
    val shown = if (recordingsOpen) LiveTvView.Recordings else if (browse == LiveTvBrowseView.Guide) LiveTvView.Guide else LiveTvView.OnNow
    // The picture's place says how a channel is coming, or why there is none.
    val said = listOfNotNull(
        state.message.takeIf { state.playing && it.isNotEmpty() && it != LIVE_TV_STEADY_MESSAGE },
        dvr.message.takeIf { it.isNotEmpty() && !recordingsOpen },
        state.guide?.freshness?.takeIf { it != "fresh" }?.let { if (it == "stale") "Guide is stale" else "No guide data" },
    ).joinToString(" · ")
    val notice: @Composable () -> Unit = {
        if (said.isNotEmpty()) Text(said, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(horizontal = side).padding(bottom = 8.dp))
    }
    Column(Modifier.fillMaxSize()) {
        if (!compact) {
            Row(Modifier.fillMaxWidth().padding(bottom = 16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Box(Modifier.weight(1f)) { EncoreLiveTvSegments(shown, actions.onView, wide = true) }
                if (!recordingsOpen) {
                    EncoreIconButton(Icons.Filled.Search, if (search.isEmpty()) "Find a channel" else "Find a channel: $search", actions.onSearch, on = search.isNotEmpty())
                    EncoreIconButton(if (favoritesOnly) Icons.Filled.Star else Icons.Filled.StarBorder, "Favorites", actions.onFavorites, on = favoritesOnly)
                }
                EncoreIconButton(Icons.Filled.MoreHoriz, "More", actions.onMore)
            }
            notice()
        } else if (!holds) Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            EncorePageTitle("Live TV", Modifier.weight(1f))
            EncoreIconButton(Icons.Filled.Search, "Find a channel", actions.onSearch)
            EncoreIconButton(Icons.Filled.MoreHoriz, "More", actions.onMore)
        }
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
            val pageHeight = maxHeight
            val page = EncorePageForm(compact, maxWidth, pageHeight, holds, list = !recordingsOpen && browse == LiveTvBrowseView.List, expanded = expanded, stripOnly = recordingsOpen)
            val low = page.low
            val listBeside = page.listBeside
            val sized = page.sized
            val strip = page.strip
            val form = page.stage
            val channel = state.watching
            val airing = channel?.let { controller.airing(it, now) } ?: LiveTvAiring()
            val recording = channel?.let { dvrRecordingContext(dvr, it, airing.now, now) }
            val readsBeside = page.readsBeside
            val inspectedChannel = channels.firstOrNull { readsBeside && it.id == inspected?.channelId }
            val listing = inspectedChannel?.let { read -> LiveTvGuideReducer.channel(state.guide, read.id)?.programmes?.firstOrNull { it.start == inspected?.programmeStart } }
            fun read(target: LiveTvChannel, programme: LiveTvProgramme) {
                if (readsBeside) actions.onInspect(LiveTvGuideFocusTarget(target.id, programme.start)) else actions.onDetail(target, programme)
            }
            BackHandler(sized && expanded) { actions.onExpanded(false) }
            BackHandler(listing != null) { actions.onInspect(null) }

            val stage: @Composable (Modifier, Dp) -> Unit = { at, room ->
                EncoreLiveStage(
                    form, room, tallest = page.tallest,
                    modifier = if (strip) at.padding(horizontal = side) else at, inset = side, wordsLast = listBeside,
                    picture = {
                        EncoreStagePicture("Live picture", square = compact || strip, fills = state.playing, onFullscreen = actions.onFullscreen) {
                            if (state.playing) {
                                playerSurface()
                                EncoreLiveBadge(state.paused, inset = if (strip) 8.dp else 16.dp)
                                if (compact && !strip) EncorePictureTitle(channel, airing.now, recording)
                            } else if (!strip) Text(state.message, color = Color.White, fontSize = 15.sp, lineHeight = 21.sp, textAlign = TextAlign.Center, modifier = Modifier.padding(24.dp))
                        }
                    },
                    words = {
                        if (inspectedChannel != null && listing != null) Column { details(inspectedChannel, listing) }
                        else if (listBeside) EncoreUpNext(
                            channel, airing.now, channel?.let { LiveTvGuideReducer.channel(state.guide, it.id) }?.programmes.orEmpty().filter { it.start > now }.take(3), recording, now,
                        ) { next -> channel?.let { read(it, next) } }
                        else if (!compact || strip) EncoreOnAir(form, channel, airing, now, recording, waiting = state.message.takeIf { !state.playing }, brief = low) { next -> channel?.let { read(it, next) } }
                    },
                    controls = {
                        val pause = EncoreControl(if (state.paused) Icons.Filled.PlayArrow else Icons.Filled.Pause, if (state.paused) "Play live" else "Pause", enabled = state.playing, act = controller::togglePause)
                        val stop = EncoreControl(Icons.Filled.Stop, "Stop") { controller.stop() }
                        fun mute(markOnly: Boolean) = EncoreControl(
                            if (state.muted) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp, if (state.muted) "Unmute" else "Mute",
                            enabled = state.playing, markOnly = markOnly, act = controller::toggleMute,
                        )
                        fun full(primary: Boolean = true) = EncoreControl(Icons.Filled.Fullscreen, "Full screen", primary = primary, enabled = state.playing, act = actions.onFullscreen)
                        fun more(markOnly: Boolean) = EncoreControl(Icons.Filled.MoreHoriz, "More", markOnly = markOnly, act = actions.onMore)
                        val record = airing.now?.takeIf { LocalLiveTvSwitcher.current?.recordingsEnabled != false }?.let { programme ->
                            val row = dvr.marks.recording(channel!!.id, programme.start)
                            EncoreControl(Icons.Filled.RadioButtonChecked, when { row?.recording == true -> "Stop recording"; row?.pending == true -> "Don't record"; else -> "Record" }) {
                                if (row != null && (row.recording || row.pending)) actions.onStopRecording(row.id) else actions.onRecord(channel, programme)
                            }
                        }
                        when {
                            strip -> EncoreControlLines(listOf(pause, stop, mute(true), full()))
                            listing != null -> EncoreControlLines(listOf(pause, stop, mute(true), EncoreControl(Icons.Filled.ClosedCaption, "Captions", enabled = state.playing, markOnly = true, act = actions.onCaptions), full()))
                            compact -> EncoreControlLines(listOf(pause, stop, mute(false), full(primary = false), more(false)), stacked = true)
                            low -> EncoreControlLines(listOf(pause, stop, mute(true), full(), more(true)))
                            form == EncoreStageForm.Beside -> EncoreControlLines(listOfNotNull(pause, stop, mute(false), more(false), full(), record), breakAt = 4)
                            else -> EncoreControlLines(listOfNotNull(pause, stop, mute(false), more(false), record, full()))
                        }
                    },
                )
            }
            val list: @Composable (Modifier) -> Unit = { at ->
                LiveTvOnNowList(
                    channels = channels, controller = controller, now = now, watchingChannelId = channel?.id, focusedChannelId = focusedChannelId,
                    onFocused = actions.onFocusedChannel, onSelect = actions.onWatch, modifier = if (compact) at.padding(horizontal = 8.dp) else at,
                    onInspect = if (compact) null else ({ row -> controller.airing(row, now).now?.let { read(row, it) } ?: actions.onWatch(row) }),
                    inspectedId = inspectedChannel?.id,
                )
            }
            if (listBeside) {
                Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                    val room = pageHeight - encoreCovered()
                    stage(Modifier.weight(0.623f).fillMaxHeight().verticalScroll(rememberScrollState()).padding(bottom = 16.dp + encoreCovered()), room)
                    if (channels.isEmpty()) Box(Modifier.weight(0.377f)) { EncoreMessage("No channel matches.", "Show every channel", actions.onClearFilters, arrives = false) }
                    else list(Modifier.weight(0.377f).fillMaxHeight())
                }
                return@BoxWithConstraints
            }
            Column(Modifier.fillMaxSize()) {
                if (holds) stage(Modifier.padding(bottom = if (compact) 0.dp else 16.dp), page.room)
                else if (state.channels.isNotEmpty() && !recordingsOpen) EncoreNothingPlaying(
                    state, howTo = if (!compact && browse == LiveTvBrowseView.List) "Press play beside any channel to watch." else "Pick any channel below to watch.",
                    onAgain = actions.onWatch, onCleanup = { controller.stop() }, modifier = Modifier.padding(horizontal = side).padding(bottom = if (compact) 0.dp else 16.dp),
                )
                if (compact) {
                    EncoreLiveTvSegments(shown, actions.onView, Modifier.padding(horizontal = 16.dp, vertical = 12.dp))
                    notice()
                    if (!recordingsOpen) EncoreFilters(search, favoritesOnly, actions.onClearSearch, actions.onFavorites, Modifier.padding(horizontal = 16.dp))
                }
                if (recordingsOpen) return@Column recordings(Modifier.weight(1f).padding(horizontal = side))
                val guide = browse == LiveTvBrowseView.Guide
                val size = if (!sized) null else EncoreGuideSize(if (expanded) "Show picture" else if (guide) "Expand guide" else "Expand list", up = !expanded) { actions.onExpanded(!expanded) }
                val bar: @Composable (@Composable () -> Unit) -> Unit = { content -> EncoreGuideBar(if (guide) "Guide" else "On now", size, Modifier.padding(horizontal = side / 2), content) }
                when {
                    channels.isEmpty() -> {
                        if (state.channels.isNotEmpty()) bar {}
                        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                            if (state.channels.isNotEmpty()) EncoreMessage("No channel matches.", "Show every channel", actions.onClearFilters, arrives = false)
                            else if (state.busy) Text(state.message, color = OnBg, style = MaterialTheme.typography.bodyLarge)
                            else EncoreMessage(state.message, "Try again", actions.onReload)
                        }
                    }
                    !guide -> {
                        bar { Text(if (channels.size == 1) "1 channel" else "${channels.size} channels", color = Muted, fontSize = 14.sp, maxLines = 1) }
                        list(Modifier.weight(1f).padding(top = 4.dp))
                    }
                    compact -> { bar {}; schedule(Modifier.weight(1f)) }
                    else -> LiveTvTelevisionGrid(
                        state = state, channels = channels, now = now, guideWindowStart = guideWindowStart, paging = paging,
                        playingChannelId = channel?.id, marks = dvr.marks, onAiring = actions.onWatch, onFuture = ::read,
                        guideFocusTarget = guideFocusTarget, guideAnchorTime = guideAnchorTime, onGuideNavigation = actions.onGuideNavigation,
                        onFocusedChannel = actions.onFocusedChannel, onToolbarBoundary = {}, modifier = Modifier.weight(1f),
                        inspected = inspected.takeIf { listing != null }, bar = bar,
                    )
                }
            }
        }
    }
}

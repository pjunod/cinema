@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.livetv

import tv.plurx.app.remote.*
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.launch

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Warning
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.clipPath
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.currentFormFactor
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * How the browse region is drawn. Persisted, because the choice between
 * surfing a list and planning off a grid is a habit rather than a mode.
 */
enum class LiveTvBrowseView(val storage: String, val label: String) {
    List("list", "On now"),
    Guide("guide", "Guide"),
    ;

    companion object {
        fun fromStorage(value: String?): LiveTvBrowseView =
            entries.firstOrNull { it.storage == value } ?: List
    }
}

/**
 * One grid's drawn geometry. Passed in rather than read from the object, so
 * the slot width can follow the screen on a television without the phone's
 * fixed columns moving.
 */
data class LiveTvGridDimensions(
    val slotWidth: Dp,
    val rowHeight: Dp,
    val channelColumnWidth: Dp,
    /**
     * The station tile at the head of each row: logo, or callsign until one
     * decodes. Inside the fixed channel column, so no slot geometry moves.
     */
    val stationChipWidth: Dp = 44.dp,
    val stationChipHeight: Dp = 30.dp,
    val stationChipGap: Dp = 5.dp,
)

/** Half-hour geometry, shared by the grid composable and its tests. */
object LiveTvGridMetrics {
    const val SLOT_SECONDS: Long = LiveTvGuideReducer.SLOT_SECONDS
    val slotWidth: Dp = 160.dp
    val rowHeight: Dp = 56.dp
    val channelColumnWidth: Dp = 132.dp
    /** Programme tiles: the corner radius, and the gutter on each side of a tile. */
    val tileRadius: Dp = 6.dp
    val tileInset: Dp = 3.dp
    /** The amber edge that marks the programme on the channel being watched. */
    val watchingEdge: Dp = 3.dp

    /** Two hours on screen. The paging chips move by exactly this much. */
    const val TELEVISION_VISIBLE_SLOTS: Int = 4
    val televisionChannelColumnWidth: Dp = 100.dp
    val televisionRowHeight: Dp = 37.dp

    /** The phone scrolls horizontally, so its columns are a fixed size. */
    val phone: LiveTvGridDimensions =
        LiveTvGridDimensions(slotWidth, rowHeight, channelColumnWidth)

    /**
     * Slot width follows the screen. One shared 160 dp column meant 320 px on
     * a television — the grid showed barely an hour and the 56 dp rows drew
     * 112 px tall, so six channels filled the screen.
     */
    fun forTelevision(contentWidth: Dp): LiveTvGridDimensions = LiveTvGridDimensions(
        slotWidth = ((contentWidth - televisionChannelColumnWidth) / TELEVISION_VISIBLE_SLOTS)
            .coerceAtLeast(60.dp),
        rowHeight = televisionRowHeight,
        channelColumnWidth = televisionChannelColumnWidth,
        // The 37 dp row leaves 21 dp inside the header button's padding.
        stationChipWidth = 36.dp,
        stationChipHeight = 20.dp,
        stationChipGap = 4.dp,
    )
}

/**
 * One explicit scale for the ten-foot surface. Material's semantic styles are
 * sized for a phone held at arm's length; on a television `titleLarge` is a
 * banner and `bodyMedium` a headline, which is why the rows were three feet
 * long. The phone keeps exactly the styles it drew before.
 */
data class LiveTvTypeScale(
    val title: TextStyle,
    val primary: TextStyle,
    val cell: TextStyle,
    val secondary: TextStyle,
    val tertiary: TextStyle,
    val badge: TextStyle,
    val eyebrow: TextStyle,
)

object LiveTvTypography {
    val television = LiveTvTypeScale(
        title = TextStyle(fontSize = 15.sp, fontWeight = FontWeight.SemiBold),
        primary = TextStyle(fontSize = 11.sp, fontWeight = FontWeight.SemiBold),
        cell = TextStyle(fontSize = 11.sp),
        secondary = TextStyle(fontSize = 10.sp),
        tertiary = TextStyle(fontSize = 9.sp),
        badge = TextStyle(fontSize = 8.sp, fontWeight = FontWeight.Bold),
        eyebrow = TextStyle(fontSize = 7.sp, fontWeight = FontWeight.Bold),
    )

    /** Encore's, on a television: nothing under 12 sp and body text at 14 (ENCORE-DESIGN-CONTRACT.md §3). */
    val encoreTelevision = LiveTvTypeScale(
        title = TextStyle(fontSize = 17.sp, fontWeight = FontWeight.SemiBold),
        primary = TextStyle(fontSize = 14.sp, fontWeight = FontWeight.SemiBold),
        cell = TextStyle(fontSize = 14.sp),
        secondary = TextStyle(fontSize = 14.sp),
        tertiary = TextStyle(fontSize = 12.sp),
        badge = TextStyle(fontSize = 12.sp, fontWeight = FontWeight.Bold),
        eyebrow = TextStyle(fontSize = 12.sp, fontWeight = FontWeight.Bold),
    )

    @Composable
    fun current(): LiveTvTypeScale = when {
        LocalEncoreTv.current -> encoreTelevision
        currentFormFactor() == FormFactor.Television -> television
        else -> phone()
    }

    @Composable
    private fun phone(): LiveTvTypeScale {
        val typography = MaterialTheme.typography
        return remember(typography) { phoneScale(typography) }
    }

    private fun phoneScale(typography: androidx.compose.material3.Typography) = LiveTvTypeScale(
        title = typography.titleMedium,
        primary = typography.titleSmall,
        cell = typography.labelSmall,
        secondary = typography.bodyMedium,
        tertiary = typography.labelSmall,
        badge = typography.labelSmall,
        eyebrow = typography.labelSmall,
    )
}

private val liveTvClock = SimpleDateFormat("h:mm a", Locale.getDefault())

private val liveTvDayFormat = SimpleDateFormat("EEEE, MMMM d", Locale.getDefault())

/** "Saturday, December 26". */
internal fun liveTvDay(unixSeconds: Long): String = liveTvDayFormat.format(Date(unixSeconds * 1000))

/** "Today · 7:00 to 9:00 PM", or the day's own name. */
internal fun liveTvHours(start: Long, end: Long, now: Long): String {
    val day = liveTvDay(start)
    return "${if (day == liveTvDay(now)) "Today" else day} · ${encoreTimes(start, end)}"
}

fun liveTvTime(unixSeconds: Long): String = liveTvClock.format(Date(unixSeconds * 1000))

/** Small lineup facts that fit both a list row and the grid's channel column. */
@Composable
fun LiveTvFormatBadges(channel: LiveTvChannel) {
    if (channel.formatBadges.isEmpty()) return
    Row(
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.semantics {
            contentDescription = "Source format: ${channel.formatBadges.joinToString(", ")}"
        },
    ) {
        channel.formatBadges.forEach { badge ->
            Text(
                badge,
                style = LiveTvTypography.current().badge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier
                    .background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(12.dp))
                    .padding(horizontal = 5.dp, vertical = 1.dp),
            )
        }
    }
}

/**
 * One channel row: chip, number and callsign, what is on with a bar to its
 * end, and when it ends. A protected channel is dimmed, never hidden.
 *
 * A fixed three-column grid — chip · text · star — at a fixed 78 dp, so five
 * of them fit a phone under a playing picture. The old row was a
 * `fillMaxWidth` TextButton wrapping a five-line Column: two fit.
 */
@Composable
fun LiveTvChannelRow(
    channel: LiveTvChannel,
    /**
     * The guide's station artwork ([LiveTvPlayer.stationLogo]). Required,
     * not defaulted: a row built without it is how the native guides went
     * without logos while the web had them.
     */
    logo: String?,
    airing: LiveTvAiring,
    selected: Boolean,
    onWatch: () -> Unit,
) {
    val type = LiveTvTypography.current()
    Row(
        Modifier
            .fillMaxWidth()
            .height(78.dp)
            .clickable(enabled = channel.watchable, onClick = onWatch)
            .tvFocusRing()
            .padding(horizontal = 10.dp)
            .semantics {
                contentDescription = buildString {
                    append(channel.title)
                    airing.now?.let { append(", ${it.title}") }
                    if (!channel.watchable) append(", protected channel")
                }
            },
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
    ) {
        LiveTvStationChip(
            name = channel.guide_name.take(5),
            logo = logo,
            width = 52.dp,
            height = 32.dp,
            style = type.badge,
            shape = RoundedCornerShape(6.dp),
        )
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    channel.title,
                    style = type.primary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (selected) {
                    Text("● LIVE", style = type.eyebrow, color = MaterialTheme.colorScheme.primary)
                }
                LiveTvFormatBadges(channel)
            }
            when {
                !channel.watchable -> Text("Protected · not playable", style = type.secondary)
                airing.now != null -> {
                    Text(
                        airing.now.title,
                        style = type.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    LinearProgressIndicator(
                        progress = { airing.progress ?: 0f },
                        modifier = Modifier.fillMaxWidth().height(3.dp),
                    )
                    Text(
                        listOfNotNull(
                            "until ${liveTvTime(airing.now.end)}",
                            airing.next?.let { "Next: ${it.title}" },
                        ).joinToString(" · "),
                        style = type.tertiary,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                else -> Text("No programme information", style = type.secondary)
            }
        }
        if (channel.favorite) {
            Text("★", style = type.primary, color = MaterialTheme.colorScheme.primary)
        }
    }
}

/** Earlier / Now / Later, drawn as chips inside the grid's own header. */
data class LiveTvGuidePaging(
    val canEarlier: Boolean,
    val canLater: Boolean,
    val onEarlier: () -> Unit,
    val onNow: () -> Unit,
    val onLater: () -> Unit,
)

@Composable
private fun LiveTvPagingChip(
    label: String,
    enabled: Boolean,
    onClick: () -> Unit,
    type: LiveTvTypeScale,
    modifier: Modifier = Modifier,
) {
    // Three buttons share the channel column. At a button's usual least width
    // the second was cut short and the third had no width, so a remote could
    // not reach Later.
    TvTextButton(modifier = modifier.width(if (label == "Now") 38.dp else 28.dp).remoteAction("live-guide-page:" + label, label, enabled) { onClick(); RemoteOutcome.Applied }, onClick = onClick, enabled = enabled, compact = true) {
        Text(label, style = type.badge, maxLines = 1, softWrap = false)
    }
}

/**
 * The half-hour grid. One horizontal scroll state is shared by every row and
 * by the time header, so the channel column and the cells cannot drift apart.
 */
@Composable
fun LiveTvGuideGrid(
    layout: LiveTvGridLayout,
    slots: List<Long>,
    playingChannelId: String?,
    dimensions: LiveTvGridDimensions = LiveTvGridMetrics.phone,
    /** The schedule and the reminders, as read once per guide load. */
    marks: DvrGuideMarks = DvrGuideMarks.EMPTY,
    /**
     * Only a `recording` mark reads this, and only to size its underline. It
     * defaults to zero rather than to the clock so a grid drawn without marks
     * does not change on every recomposition merely because time passed.
     */
    now: Long = 0,
    paging: LiveTvGuidePaging? = null,
    onAiring: (LiveTvChannel) -> Unit,
    onFuture: (LiveTvChannel, LiveTvProgramme) -> Unit,
    dpadNavigation: Boolean = false,
    navigationTarget: LiveTvGuideFocusTarget? = null,
    navigationAnchorTime: Long? = null,
    onNavigationState: (LiveTvGuideFocusTarget, Long?) -> Unit = { _, _ -> },
    onFocus: (LiveTvChannel, LiveTvProgramme?) -> Unit = { _, _ -> },
    onToolbarBoundary: () -> Unit = {},
    modifier: Modifier = Modifier,
    extraRemoteKeys: List<String> = emptyList(),
    inspected: LiveTvGuideFocusTarget? = null,
    /** The channels' own scroll; a caller passes one to know which are on screen. */
    rows: androidx.compose.foundation.lazy.LazyListState = rememberLazyListState(),
    pagingFocus: FocusRequester = remember { FocusRequester() },
    /** The control above the paging row, for a grid with no toolbar over it: Up goes to the paging, then here. */
    abovePaging: FocusRequester? = null,
    /** Draws the guide's own bar around its paging, for a guide under a picture. Its tiles then say when, and the time stands over the now line. */
    bar: (@Composable (@Composable () -> Unit) -> Unit)? = null,
) {
    val scroll = rememberScrollState()
    val requesters = remember { mutableStateMapOf<LiveTvGuideFocusTarget, FocusRequester>() }
    val remoteScope = rememberCoroutineScope()
    val remoteTune = LocalRemoteLiveTune.current
    val remoteNavigation = LocalRemoteNavigation.current
    val density = androidx.compose.ui.platform.LocalDensity.current.density
    val semanticKeys = (buildList {
        addAll(extraRemoteKeys)
        paging?.let { if (it.canEarlier) add("live-guide-page:‹"); add("live-guide-page:Now"); if (it.canLater) add("live-guide-page:›") }
        layout.rows.forEach { row ->
            if (row.channel.watchable) add("live-guide-channel:" + row.channel.id)
            row.cells.forEach { add("live-guide-cell:" + row.channel.id + ":" + it.programme.start) }
            if (row.cells.isEmpty() && row.channel.watchable) add("live-guide-empty:" + row.channel.id)
        }
    }).distinct().take(16384)
    var lastWindow by remember { mutableStateOf<List<Long>?>(null) }
    SideEffect { if (lastWindow != slots) { lastWindow = slots.toList(); remoteNavigation?.changedContext() } }
    RemoteOrder(semanticKeys) { key ->
        val rowIndex = layout.rows.indexOfFirst { row -> key == "live-guide-channel:" + row.channel.id || key == "live-guide-empty:" + row.channel.id || row.cells.any { key == "live-guide-cell:" + row.channel.id + ":" + it.programme.start } }
        if (rowIndex >= 0) remoteScope.launch {
            rows.scrollToItem(rowIndex)
            val cell = layout.rows[rowIndex].cells.firstOrNull { key == "live-guide-cell:" + layout.rows[rowIndex].channel.id + ":" + it.programme.start }
            if (cell != null) scroll.scrollTo((cell.left * density).toInt().coerceIn(0, scroll.maxValue))
        } else if (key.startsWith("live-guide-page:") || key in extraRemoteKeys) remoteScope.launch { rows.scrollToItem(0) }
    }
    // Encore's guide on a television or a tablet: its own line for the paging, its own tiles, the same movement.
    val television = LocalEncoreTv.current
    val encore = television || LocalEncoreTouch.current && paging != null
    var focused by remember { mutableStateOf(navigationTarget) }
    var pending by remember { mutableStateOf<LiveTvGuideFocusTarget?>(null) }
    var preserveAnchorFor by remember { mutableStateOf<LiveTvGuideFocusTarget?>(null) }
    var anchorTime by remember { mutableStateOf(navigationAnchorTime) }
    val pendingRequester = pending?.let { requesters[it] }
    // The remote's focus is the grid's to move only while the grid holds it.
    // Read as the layout changes, before a cell that had it has gone.
    val rowsHoldFocus = remember { booleanArrayOf(false) }
    val heldFocus = remember(layout) { rowsHoldFocus[0] }

    // The guide opens with focus on a programme: the one it was left on, or
    // the one being watched. Without this it opened with no focus at all.
    var arrived by remember { mutableStateOf(false) }
    LaunchedEffect(dpadNavigation, layout.rows.isEmpty()) {
        if (!dpadNavigation || arrived || layout.rows.isEmpty()) return@LaunchedEffect
        arrived = true
        val target = LiveTvGuideReducer.guideArrival(layout, navigationTarget, navigationAnchorTime, playingChannelId)
        if (target == navigationTarget) preserveAnchorFor = target
        focused = target
        pending = target
    }

    LaunchedEffect(dpadNavigation, navigationTarget, navigationAnchorTime) {
        val restored = navigationTarget ?: return@LaunchedEffect
        anchorTime = navigationAnchorTime
        if (dpadNavigation && focused != restored) {
            focused = restored
            pending = restored
            preserveAnchorFor = restored
        }
    }

    LaunchedEffect(layout) {
        val current = focused ?: return@LaunchedEffect
        val row = layout.rows.firstOrNull { it.channel.id == current.channelId }
        if (row == null) {
            focused = null
            pending = null
        } else {
            val replacement = LiveTvGuideReducer.keptFocus(row, current, anchorTime)
            if (replacement == current) return@LaunchedEffect
            focused = replacement
            preserveAnchorFor = replacement
            // Paging from the header moves the programmes, not the remote.
            if (heldFocus) pending = replacement
            onNavigationState(replacement, anchorTime)
        }
    }
    LaunchedEffect(pending, pendingRequester) {
        val target = pending ?: return@LaunchedEffect
        val rowIndex = layout.rows.indexOfFirst { it.channel.id == target.channelId }
        if (rowIndex < 0) {
            pending = null
            return@LaunchedEffect
        }
        if (pendingRequester == null) {
            // A row that is only waiting for its first layout needs no scrolling;
            // one that is off the screen comes in with its neighbour above it.
            if (encore) {
                androidx.compose.runtime.withFrameNanos { }
                if (rows.layoutInfo.visibleItemsInfo.any { it.index == rowIndex }) return@LaunchedEffect
            }
            rows.scrollToItem(if (encore) (rowIndex - 1).coerceAtLeast(0) else rowIndex)
            return@LaunchedEffect
        }
        pendingRequester.requestFocus()
        pending = null
    }

    fun receiveFocus(target: LiveTvGuideFocusTarget, channel: LiveTvChannel) {
        focused = target
        if (preserveAnchorFor == target) {
            preserveAnchorFor = null
        } else if (target.programmeStart != null) {
            val cell = layout.rows.firstOrNull { it.channel.id == target.channelId }
                ?.cells?.firstOrNull { it.programme.start == target.programmeStart }
            anchorTime = cell?.programme?.let { it.start + (it.end - it.start).coerceAtLeast(1) / 2 }
        }
        val programme = target.programmeStart?.let { start ->
            layout.rows.firstOrNull { it.channel.id == target.channelId }
                ?.cells?.firstOrNull { it.programme.start == start }?.programme
        }
        onNavigationState(target, anchorTime)
        onFocus(channel, programme)
    }

    fun move(direction: LiveTvGuideFocusDirection) {
        val current = focused ?: return
        val outcome = LiveTvGuideReducer.moveGuideFocus(layout, current, anchorTime, direction)
        if (outcome.toolbarBoundary) {
            if ((encore || abovePaging != null) && paging != null) pagingFocus.requestFocus() else onToolbarBoundary()
            return
        }
        val target = outcome.target ?: return
        if (direction == LiveTvGuideFocusDirection.Up || direction == LiveTvGuideFocusDirection.Down) {
            preserveAnchorFor = target
        }
        anchorTime = outcome.anchorTime
        onNavigationState(target, anchorTime)
        if (target != current) pending = target
    }

    val type = LiveTvTypography.current()
    Column(modifier) {
        if (encore && paging != null) {
            val steps: @Composable (String?) -> Unit = { hours ->
                EncoreGuidePaging(
                    paging, showsNow = layout.nowX != null, day = slots.firstOrNull(), focus = pagingFocus, onUp = { if (abovePaging == null) onToolbarBoundary() else abovePaging.requestFocus() },
                    onDown = { pending = focused ?: LiveTvGuideReducer.guideArrival(layout, null, null, playingChannelId) }, hours = hours,
                )
            }
            if (bar == null) steps(null)
            else bar { steps(if (slots.isEmpty()) "" else liveTvHours(slots.first(), slots.last() + LiveTvGuideReducer.SLOT_SECONDS, now)) }
        }
        // 24 dp, not 17: `TvTextButton(compact = true)` has a 24 dp minimum
        // and 5 dp of vertical padding, so a 17 dp parent clipped the chips.
        Row(Modifier.heightIn(min = 24.dp), verticalAlignment = if (encore) androidx.compose.ui.Alignment.CenterVertically else androidx.compose.ui.Alignment.Top) {
            // Earlier / Now / Later live in the header's channel column
            // rather than as three more full-height buttons in the toolbar.
            Row(
                Modifier.width(dimensions.channelColumnWidth).then(
                    if (abovePaging == null) Modifier else Modifier.focusProperties {
                        onExit = {
                            when (requestedFocusDirection) {
                                FocusDirection.Down -> { cancelFocusChange(); pending = focused }
                                FocusDirection.Up, FocusDirection.Right -> abovePaging.requestFocus()
                                else -> Unit
                            }
                        }
                    }.focusGroup(),
                ),
                horizontalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                paging?.takeUnless { encore }?.let {
                    LiveTvPagingChip("\u2039", it.canEarlier, it.onEarlier, type)
                    LiveTvPagingChip("Now", true, it.onNow, type, Modifier.focusRequester(pagingFocus))
                    LiveTvPagingChip("\u203a", it.canLater, it.onLater, type)
                }
            }
            Box(Modifier.horizontalScroll(scroll)) {
                // Where the present is, over its line; an hour it would cover gives way to it.
                val present = layout.nowX?.takeIf { bar != null }
                Row { slots.forEachIndexed { index, at ->
                    val from = dimensions.slotWidth.value * index
                    Text(
                        if (present != null && present > from - 30 && present < from + 100) "" else liveTvTime(at),
                        style = type.tertiary,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        fontWeight = if (encore) FontWeight.SemiBold else null,
                        modifier = Modifier.width(dimensions.slotWidth).padding(start = 3.dp),
                    )
                } }
                present?.let {
                    Text(
                        liveTvTime(now).substringBeforeLast(' '), style = type.tertiary, color = Palette.onAccent, fontWeight = FontWeight.Bold, maxLines = 1,
                        modifier = Modifier.layout { measurable, limits ->
                            val pill = measurable.measure(limits.copy(minWidth = 0))
                            layout(0, pill.height) { pill.place((it.dp.roundToPx() - pill.width / 2).coerceAtLeast(0), 0) }
                        }.background(Palette.accentFill, RoundedCornerShape(6.dp)).padding(horizontal = 8.dp, vertical = 1.dp),
                    )
                }
            }
        }
        // The red now line. It was computed by the reducer and drawn by nobody,
        // while ANDROID-CLIENT-PARITY.md said it shipped — so the grid gave a
        // viewer no way to tell where the present was in a four-hour window.
        Box(Modifier.weight(1f)) {
        val list: @Composable () -> Unit = {
        LazyColumn(state = rows, contentPadding = androidx.compose.foundation.layout.PaddingValues(bottom = if (television) tv.plurx.app.ui.EncoreTvBottom else if (encore) 16.dp + tv.plurx.app.ui.encoreCovered() else 0.dp), modifier = Modifier.onFocusChanged { rowsHoldFocus[0] = it.hasFocus }) {
            items(layout.rows, key = { it.channel.id }) { row ->
                Row(Modifier.height(dimensions.rowHeight)) {
                    val channelTarget = LiveTvGuideFocusTarget(row.channel.id, channelHeader = true)
                    val channelModifier = Modifier
                            .remoteAction("live-guide-channel:" + row.channel.id, row.channel.title, enabled = "live-guide-channel:" + row.channel.id in semanticKeys, deferred = { action -> if (action.type == "select") remoteTune?.invoke(row.channel) else null }) { if (row.channel.watchable) { onAiring(row.channel); RemoteOutcome.Applied } else RemoteOutcome.Unavailable }
                            .liveTvGuideFocusTarget(channelTarget, requesters) {
                                receiveFocus(channelTarget, row.channel)
                            }
                            .liveTvGuideNavigation(dpadNavigation, ::move)
                    if (encore) EncoreGuideChannel(
                        row.channel, row.logo, dimensions, watching = playingChannelId == row.channel.id,
                        onSelect = { if (row.channel.watchable) onAiring(row.channel) }, modifier = channelModifier,
                    ) else TvTextButton(
                        onClick = { if (row.channel.watchable) onAiring(row.channel) },
                        modifier = Modifier.width(dimensions.channelColumnWidth).then(channelModifier),
                    ) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(dimensions.stationChipGap),
                            verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
                        ) {
                            // Only a station with artwork gives up header width to
                            // a tile — the name column already says the callsign,
                            // and the layout knows before any load.
                            row.logo?.let { logo ->
                                LiveTvStationChip(
                                    name = row.channel.guide_name,
                                    logo = logo,
                                    width = dimensions.stationChipWidth,
                                    height = dimensions.stationChipHeight,
                                    style = type.badge,
                                    shape = RoundedCornerShape(5.dp),
                                    padding = 2.dp,
                                )
                            }
                            // Clipped at the column edge, as on the web.
                            Column(Modifier.weight(1f).clipToBounds()) {
                                Text(row.channel.guide_number, style = type.secondary)
                                Text(
                                    row.channel.guide_name,
                                    style = type.badge,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                LiveTvFormatBadges(row.channel)
                            }
                        }
                    }
                    Box(Modifier.horizontalScroll(scroll)) {
                        // An empty row is a channel the guide has no data for,
                        // not a channel that went away.
                        Box(
                            Modifier
                                .width(dimensions.slotWidth * slots.size)
                                .height(dimensions.rowHeight),
                        )
                        // `left` and `width` arrive already in Dp units: the
                        // caller hands the reducer `slotWidth.value` as its
                        // pixels-per-slot, so no second conversion is needed —
                        // and a second one is exactly how a grid drifts out of
                        // step with its own time header.
                        row.cells.forEach { cell ->
                            val target = LiveTvGuideFocusTarget(row.channel.id, cell.programme.start)
                            val playing = playingChannelId == row.channel.id && cell.airing
                            val past = cell.programme.end <= now
                            val mark = marks.mark(row.channel.id, cell.programme.start, now)
                            val cellModifier = Modifier
                                    .remoteAction("live-guide-cell:" + row.channel.id + ":" + cell.programme.start, cell.programme.title, enabled = "live-guide-cell:" + row.channel.id + ":" + cell.programme.start in semanticKeys) { onFuture(row.channel, cell.programme); RemoteOutcome.Applied }
                                    .liveTvGuideFocusTarget(target, requesters) {
                                        receiveFocus(target, row.channel)
                                    }
                                    .liveTvGuideNavigation(dpadNavigation, ::move)
                            if (encore) EncoreGuideTile(
                                cell.left.dp, cell.width.dp, dimensions, cell.programme.title, liveTvTileStyle(cell.airing, past, playing),
                                elapsed = layout.nowX?.takeIf { cell.airing && bar == null }?.let { (it - cell.left) / cell.width }, mark = mark,
                                onSelect = { onFuture(row.channel, cell.programme) }, modifier = cellModifier,
                                inspected = inspected?.let { it == target }, times = if (bar == null) null else encoreAiringTimes(cell.programme),
                            ) else LiveTvGridCellButton(
                                cell = cell,
                                channel = row.channel,
                                dimensions = dimensions,
                                playing = playing,
                                past = past,
                                mark = mark,
                                onFuture = onFuture,
                                modifier = cellModifier,
                            )
                        }
                        if (row.cells.isEmpty()) {
                            val emptyTarget = LiveTvGuideFocusTarget(row.channel.id)
                            val emptyModifier = Modifier
                                    .remoteAction("live-guide-empty:" + row.channel.id, row.channel.title, enabled = "live-guide-empty:" + row.channel.id in semanticKeys, deferred = { action -> if (action.type == "select") remoteTune?.invoke(row.channel) else null }) { if (row.channel.watchable) { onAiring(row.channel); RemoteOutcome.Applied } else RemoteOutcome.Unavailable }
                                    .liveTvGuideFocusTarget(emptyTarget, requesters) {
                                        receiveFocus(emptyTarget, row.channel)
                                    }
                                    .liveTvGuideNavigation(dpadNavigation, ::move)
                            val nothing = row.note ?: if (row.channel.watchable) "No programme information · Watch live"
                                else "Protected channel · unavailable"
                            if (encore) EncoreGuideTile(
                                0.dp, dimensions.slotWidth * slots.size, dimensions, nothing, LiveTvTileStyle(LiveTvTileFill.Upcoming, dimmed = true, watching = playingChannelId == row.channel.id),
                                elapsed = null, mark = DvrCellMark(), onSelect = { if (row.channel.watchable) onAiring(row.channel) }, modifier = emptyModifier,
                            ) else TvTextButton(
                                onClick = { if (row.channel.watchable) onAiring(row.channel) },
                                modifier = emptyModifier.width(dimensions.slotWidth * slots.size).height(dimensions.rowHeight),
                            ) {
                                Text(
                                    nothing,
                                    style = type.cell,
                                )
                            }
                        }
                    }
                }
            }
        }
        }
        if (television) tv.plurx.app.ui.ClearOfEdge(content = list) else list()
        layout.nowX?.let { x ->
            val offset = dimensions.channelColumnWidth + x.dp - scroll.value.dp
            if (offset >= dimensions.channelColumnWidth) {
                Box(
                    Modifier
                        .offset(x = offset)
                        .fillMaxHeight()
                        .width(2.dp)
                        // The now rule is progress, so it is the accent (UI
                        // design reference §1.6), like the airing tiles' bars.
                        .background(Accent),
                )
            }
        }
        }
    }
}

/**
 * Which surface a programme tile sits on. There is no transparent tile. The
 * fill is the text colour at [tint] over whatever the grid is drawn on, so a
 * tile stands off the page and off the Surface-coloured guide panels alike.
 */
internal enum class LiveTvTileFill(val tint: Float) { Upcoming(0.10f), Airing(0.18f) }

internal data class LiveTvTileStyle(val fill: LiveTvTileFill, val dimmed: Boolean, val watching: Boolean)

/**
 * A programme's tile: airing tiles one step lighter than upcoming ones, past
 * titles dimmed, the airing programme on the watched channel marked.
 */
internal fun liveTvTileStyle(airing: Boolean, past: Boolean, playing: Boolean): LiveTvTileStyle = LiveTvTileStyle(
    fill = if (airing) LiveTvTileFill.Airing else LiveTvTileFill.Upcoming,
    dimmed = past && !airing,
    watching = playing && airing,
)

@Composable
private fun LiveTvGridCellButton(
    cell: LiveTvGridCell,
    channel: LiveTvChannel,
    dimensions: LiveTvGridDimensions,
    playing: Boolean,
    past: Boolean,
    mark: DvrCellMark,
    onFuture: (LiveTvChannel, LiveTvProgramme) -> Unit,
    modifier: Modifier = Modifier,
) {
    val type = LiveTvTypography.current()
    val inset = LiveTvGridMetrics.tileInset
    val shape = RoundedCornerShape(LiveTvGridMetrics.tileRadius)
    // A programme is a tile, not text on the page: before this every cell was
    // transparent and the guide read as floating titles. Airing tiles are one
    // step lighter than upcoming ones; past titles dim. Colours are the
    // palette's roles, so every layout and theme draws its own guide.
    val style = liveTvTileStyle(cell.airing, past, playing)
    val fill = OnBg.copy(alpha = style.fill.tint)
    val accent = Accent
    // The cell is positioned by an outer box rather than by the button, so the
    // recording underline can sit at the bottom edge of the drawn cell. The
    // passed modifier stays on the button: it carries the focus requester and
    // the D-pad handler, and a focus target on a box the grid does not
    // navigate would be a target the reducer cannot reach.
    Box(
        Modifier
            .offset(x = cell.left.dp + inset, y = inset)
            .width((cell.width.dp - inset * 2).coerceAtLeast(28.dp))
            .height((dimensions.rowHeight - inset * 2).coerceAtLeast(18.dp)),
    ) {
        TvTextButton(
            // Every cell opens its actions sheet, airing or not. Branching on
            // `airing` here sent a live programme straight to `watch` and
            // returned, so Record and Record series — which `DvrCellActions`
            // has always offered for an on-air programme — were reachable only
            // on a FUTURE cell. The sheet puts Watch first, so tuning is one
            // more press and recording what you are watching is possible at all.
            onClick = { onFuture(channel, cell.programme) },
            compact = true,
            shape = shape,
            modifier = modifier.matchParentSize(),
            surface = Modifier
                .background(fill, shape)
                .border(1.dp, Outline, shape)
                .then(
                    if (style.watching) {
                        Modifier.drawBehind {
                            val edge = LiveTvGridMetrics.watchingEdge.toPx()
                            val radius = LiveTvGridMetrics.tileRadius.toPx()
                            clipPath(androidx.compose.ui.graphics.Path().apply {
                                addRoundRect(RoundRect(0f, 0f, size.width, size.height, CornerRadius(radius)))
                            }) { drawRect(accent, size = Size(edge, size.height)) }
                        }
                    } else {
                        Modifier
                    },
                ),
        ) {
            if (style.watching) {
                // Watching is said with a glyph as well as the amber edge, never
                // colour alone (UI design reference §2, "Status").
                Icon(
                    Icons.Filled.PlayArrow,
                    contentDescription = "Watching",
                    tint = accent,
                    modifier = Modifier.size(type.cell.fontSize.value.dp + 2.dp),
                )
            }
            Text(
                cell.programme.title,
                style = type.cell,
                color = if (style.dimmed) Muted else OnBg,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            LiveTvCellMarks(mark)
        }
        mark.progress?.let { progress ->
            Box(
                Modifier
                    .align(androidx.compose.ui.Alignment.BottomStart)
                    .padding(horizontal = LiveTvGridMetrics.tileRadius / 2)
                    .fillMaxWidth(progress)
                    .height(2.dp)
                    .background(accent),
            )
        }
    }
}

/**
 * Marks are glyphs, never text: ruling 7 of the DVR plan is that a cell says
 * what it is doing in 12 dp on a television and 8 dp on a phone, because a
 * word would not fit a 31 dp row and a guide full of words is unreadable from
 * ten feet. `REC` is the one exception, and it is the one state where silence
 * would be wrong.
 */
private val DvrMarkSizeTelevision: Dp = 12.dp
private val DvrMarkSizePhone: Dp = 8.dp


@Composable
internal fun LiveTvCellMarks(mark: DvrCellMark) {
    if (!mark.drawn) return
    val size = if (currentFormFactor() == FormFactor.Television) {
        DvrMarkSizeTelevision
    } else {
        DvrMarkSizePhone
    }
    val type = LiveTvTypography.current()
    Row(
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
        modifier = Modifier
            .padding(start = 3.dp)
            .semantics { contentDescription = liveTvCellMarkDescription(mark) },
    ) {
        when (mark.shape) {
            DvrMarkShape.Scheduled -> LiveTvMarkDot(size, MaterialTheme.colorScheme.primary)
            DvrMarkShape.Series -> {
                LiveTvMarkDot(size, MaterialTheme.colorScheme.primary)
                LiveTvMarkDot(size, MaterialTheme.colorScheme.primary)
            }
            DvrMarkShape.Conflict -> LiveTvMarkDot(size, Warning)
            DvrMarkShape.Withdrawn -> LiveTvMarkDot(
                size,
                Color.Transparent,
                border = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            DvrMarkShape.Recording -> Text(
                "REC",
                style = type.eyebrow,
                // Recording is a status, so it takes the palette's danger role.
                color = Palette.bad,
                maxLines = 1,
            )
            null -> Unit
        }
        if (mark.bell) {
            Icon(
                Icons.Filled.Notifications,
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.size(size),
            )
        }
    }
}

@Composable
private fun LiveTvMarkDot(size: Dp, fill: Color, border: Color? = null) {
    Box(
        Modifier
            .size(size)
            .background(fill, CircleShape)
            .then(if (border == null) Modifier else Modifier.border(1.dp, border, CircleShape)),
    )
}

/**
 * The marks are the only thing on a cell that a screen reader cannot infer
 * from the title, so each one says its whole meaning rather than its shape.
 */
internal fun liveTvCellMarkDescription(mark: DvrCellMark): String = listOfNotNull(
    when (mark.shape) {
        DvrMarkShape.Scheduled -> "Scheduled to record"
        DvrMarkShape.Series -> "Scheduled by a series rule"
        DvrMarkShape.Conflict -> "Scheduled, but no tuner is free"
        DvrMarkShape.Withdrawn -> "No longer scheduled"
        DvrMarkShape.Recording -> "Recording now"
        null -> null
    },
    if (mark.bell) "Reminder set" else null,
).joinToString(", ")

@Composable
private fun Modifier.liveTvGuideFocusTarget(
    target: LiveTvGuideFocusTarget,
    requesters: MutableMap<LiveTvGuideFocusTarget, FocusRequester>,
    onFocused: () -> Unit,
): Modifier {
    val requester = remember(target) { FocusRequester() }
    DisposableEffect(target, requester) {
        requesters[target] = requester
        onDispose { if (requesters[target] === requester) requesters.remove(target) }
    }
    return focusRequester(requester).onFocusChanged { if (it.isFocused) onFocused() }
}

internal val LocalRemoteLiveTune = androidx.compose.runtime.staticCompositionLocalOf<((LiveTvChannel) -> RemoteDeferredEffect)?>( { null })

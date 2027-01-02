package tv.plurx.app.librarychannels

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.data.LibraryChannelResolved
import tv.plurx.app.livetv.EncoreInlineProgramme
import tv.plurx.app.livetv.LiveTvAiring
import tv.plurx.app.livetv.LiveTvChannel
import tv.plurx.app.livetv.LiveTvGridDimensions
import tv.plurx.app.livetv.LiveTvGridLayout
import tv.plurx.app.livetv.LiveTvGridMetrics
import tv.plurx.app.livetv.LiveTvGuide
import tv.plurx.app.livetv.LiveTvGuideChannel
import tv.plurx.app.livetv.LiveTvGuideFocusTarget
import tv.plurx.app.livetv.LiveTvGuideGrid
import tv.plurx.app.livetv.LiveTvGuidePaging
import tv.plurx.app.livetv.LiveTvGuideReducer
import tv.plurx.app.livetv.LiveTvGuideWindow
import tv.plurx.app.livetv.LiveTvProgramme
import tv.plurx.app.livetv.encoreAiringLine
import tv.plurx.app.livetv.encoreGuideDimensions
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.QualityPill
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreEpisodeLine
import tv.plurx.app.ui.encoreEpisodeNumber
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.SurfaceHi

/** The guide's two hours, in seconds. */
private const val GUIDE_SPAN = LiveTvGridMetrics.TELEVISION_VISIBLE_SLOTS * LiveTvGuideReducer.SLOT_SECONDS

/** How far the guide goes each way from the present. */
private const val GUIDE_REACH = 24 * 3600L

/** A shorter programme's tile has no room for more than its title, so its title is not looked up. */
private const val LOOKED_UP_FROM_MS = 10 * 60_000L

private const val ASK_AGAIN_MS = 30_000L

/** What is said of a programme over and under its picture; [joined] is what the picture was started with. */
internal fun channelAiring(state: LibraryChannelPlayerState, channel: LibraryChannel, schedule: ChannelSchedule, joined: LibraryChannelResolved?): LiveTvAiring {
    // A paused picture can be behind the schedule, so it is named by what was joined.
    val on = joined?.let { LiveTvProgramme(it.starts_at_ms / 1000, it.ends_at_ms / 1000, state.title ?: channel.name) } ?: schedule.onNow(channel.id)?.asAiring()
    // By then what followed has started too.
    val movedOn = joined != null && state.problem?.kind == ChannelProblem.Kind.MovedOnWhilePaused
    val next = if (movedOn) null else joined?.let { schedule.from(channel.id, it.ends_at_ms) } ?: schedule.next(channel.id)
    return LiveTvAiring(on, next?.asAiring(), on?.let { (schedule.now / 1000 - it.start).toFloat() / it.seconds.coerceAtLeast(1) })
}

internal fun LibraryChannelProgramme.asAiring(title: String = this.title) = LiveTvProgramme(starts_at_ms / 1000, ends_at_ms / 1000, title)

/** What the channels are showing at [now], from the server's guide. */
internal class ChannelSchedule(private val programmes: List<LibraryChannelProgramme>, val now: Long) {
    fun onNow(id: String): LibraryChannelProgramme? = programmes.firstOrNull { it.channel_id == id && it.starts_at_ms <= now && now < it.ends_at_ms }
    fun next(id: String): LibraryChannelProgramme? = from(id, now + 1)
    /** The first programme that starts at [at] or later. */
    fun from(id: String, at: Long): LibraryChannelProgramme? = programmes.firstOrNull { it.channel_id == id && it.starts_at_ms >= at }
    fun unready(channel: LibraryChannel): String? = channelUnready(channel, onNow(channel.id), next(channel.id))
    fun joinable(channel: LibraryChannel): Boolean = unready(channel).let { it != "Switched off" && it != "Getting ready" }
}

/** The part of the day the guide shows, what the server said is on in each part it has shown, and where the remote is in it. */
@Stable
internal class ChannelGuideTimes(from: Long? = null, at: LiveTvGuideFocusTarget? = null) {
    /** Unix seconds; null follows the present. */
    var from by mutableStateOf(from)
    var at by mutableStateOf(at)
    var anchor by mutableStateOf<Long?>(null)
    internal val answered = mutableStateMapOf<Long, List<LibraryChannelProgramme>>()
    internal var refused by mutableStateOf(false)

    fun window(now: Long): LiveTvGuideWindow = (from ?: LiveTvGuideReducer.window(now).start).let { LiveTvGuideWindow(it, it + GUIDE_SPAN) }

    /** Where a step of [pages] leads; the same place when it leads nowhere. */
    private fun step(now: Long, pages: Int): Long {
        val present = LiveTvGuideReducer.window(now).start
        return (window(now).start + pages * GUIDE_SPAN).coerceIn(present - GUIDE_REACH, present + GUIDE_REACH)
    }

    fun paging(now: Long): LiveTvGuidePaging {
        val here = window(now).start
        fun go(pages: Int) { from = step(now, pages).takeIf { it != LiveTvGuideReducer.window(now).start } }
        return LiveTvGuidePaging(step(now, -1) != here, step(now, 1) != here, { go(-1) }, { from = null }, { go(1) })
    }
}

@Composable
internal fun rememberChannelGuideTimes(): ChannelGuideTimes =
    rememberSaveable(saver = listSaver<ChannelGuideTimes, Any?>(
        { listOf(it.from, it.at?.channelId, it.at?.programmeStart) },
        { (from, channel, start) -> ChannelGuideTimes(from as Long?, (channel as String?)?.let { LiveTvGuideFocusTarget(it, start as Long?) }) },
    )) { ChannelGuideTimes() }

/** A tuner's channel in the guide has a number, a format and a lock; one of the server's own has only its name. */
internal fun LibraryChannel.asLiveTvChannel(joinable: Boolean) =
    LiveTvChannel(id = id, guide_number = "", guide_name = name, favorite = favourite, support = if (joinable) "ready" else "unavailable")

/** The channels as rows of Live TV's own guide. [title] is what a programme's tile says; [note], what a row with none does. */
internal fun channelGuideLayout(
    channels: List<LibraryChannel>,
    programmes: List<LibraryChannelProgramme>,
    schedule: ChannelSchedule,
    window: LiveTvGuideWindow,
    slotWidth: Float,
    note: String,
    title: (LibraryChannelProgramme) -> String,
): LiveTvGridLayout {
    val rows = channels.map { it.asLiveTvChannel(schedule.joinable(it)) }
    val by = programmes.groupBy { it.channel_id }
    val guide = LiveTvGuide(channels = rows.map { row ->
        LiveTvGuideChannel(row.id, row.guide_number, programmes = if (row.watchable) by[row.id].orEmpty().map { it.asAiring(title(it)) } else emptyList())
    })
    val layout = LiveTvGuideReducer.gridLayout(guide, rows, window, schedule.now / 1000, pxPerSlot = slotWidth)
    return layout.copy(rows = layout.rows.mapIndexed { index, row ->
        row.copy(note = channels[index].takeUnless(schedule::joinable)?.let(schedule::unready) ?: note)
    })
}

/**
 * The server's own channels in Live TV's guide. The page's list of what is on
 * starts at the present, so the guide asks for the part of the day it shows,
 * and again when the schedule moves on.
 */
@Composable
internal fun EncoreChannelGuide(
    channels: List<LibraryChannel>,
    listed: List<LibraryChannelProgramme>,
    schedule: ChannelSchedule,
    times: ChannelGuideTimes,
    load: suspend (ids: List<String>, startMs: Long, endMs: Long) -> List<LibraryChannelProgramme>,
    details: ProgrammeLookup,
    watchingId: String?,
    onChannel: (LibraryChannel) -> Unit,
    onProgramme: (LibraryChannel, LibraryChannelProgramme) -> Unit,
    modifier: Modifier = Modifier,
    /** The programme being read, which the guide marks. */
    inspected: LiveTvGuideFocusTarget? = null,
    /** Draws the guide's own bar around its paging, where it stands under or over a picture. */
    bar: (@Composable (@Composable () -> Unit) -> Unit)? = null,
    /** The control on [bar] that Up from the paging goes to. */
    abovePaging: FocusRequester? = null,
    /** The rows' sizes for a guide this wide. */
    sizes: (Dp) -> LiveTvGridDimensions = ::encoreGuideDimensions,
) {
    val now = schedule.now / 1000
    val window = times.window(now)
    val ask by rememberUpdatedState(load)
    LaunchedEffect(window, channels.map { it.id }, listed) {
        while (true) {
            try {
                times.answered[window.start] = ask(channels.map { it.id }, window.start * 1000, window.end * 1000)
                times.refused = false
                return@LaunchedEffect
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                times.refused = true
                delay(ASK_AGAIN_MS)
            }
        }
    }
    val answered = times.answered[window.start]
    // Until the server answers, what the page already knows of this part of the day.
    val programmes = (answered ?: listed).filter { it.ends_at_ms > window.start * 1000 && it.starts_at_ms < window.end * 1000 }
    val rows = rememberLazyListState()
    details.WantVisible(rows) { id -> programmes.filter { it.channel_id == id && it.ends_at_ms - it.starts_at_ms >= LOOKED_UP_FROM_MS }.map { it.item_id } }
    BoxWithConstraints(modifier) {
        val dimensions = sizes(maxWidth)
        LiveTvGuideGrid(
            layout = channelGuideLayout(
                channels, programmes, schedule, window, dimensions.slotWidth.value,
                note = if (answered != null) "Nothing scheduled" else if (times.refused) "The guide could not be loaded" else "Loading",
            ) { programme -> details[programme.item_id]?.item?.let(::encoreEpisodeLine) ?: programme.title },
            slots = LiveTvGuideReducer.gridSlots(window),
            playingChannelId = watchingId,
            dimensions = dimensions,
            now = now,
            paging = times.paging(now),
            onAiring = { row -> channels.firstOrNull { it.id == row.id }?.let(onChannel) },
            onFuture = { row, tile ->
                val channel = channels.firstOrNull { it.id == row.id }
                val programme = programmes.firstOrNull { it.channel_id == row.id && it.starts_at_ms / 1000 == tile.start }
                if (channel != null && programme != null) onProgramme(channel, programme)
            },
            dpadNavigation = true,
            inspected = inspected,
            bar = bar,
            abovePaging = abovePaging,
            navigationTarget = times.at,
            navigationAnchorTime = times.anchor,
            onNavigationState = { at, anchor -> times.at = at; times.anchor = anchor },
            modifier = Modifier.fillMaxSize(),
            rows = rows,
        )
    }
}

/** "Short Docs · 9:02 to 9:38 PM", the title's own facts, and what the title is about. */
@Composable
private fun ProgrammeFacts(channel: LibraryChannel, programme: LibraryChannelProgramme, detail: ItemDetail?, now: Long, modifier: Modifier = Modifier) {
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        val item = detail?.item
        val place = Modifier.size(48.dp, 72.dp).clip(RoundedCornerShape(6.dp))
        (item?.poster ?: item?.backdrop)?.let { NetworkImage(imageUrl(it), place) } ?: Box(place.background(SurfaceHi))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(5.dp)) {
            Text(encoreAiringLine(channel.name, programme.asAiring(), now / 1000), color = Muted, fontSize = 13.sp, lineHeight = 17.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    listOfNotNull(
                        item?.show_title, item?.let(::encoreEpisodeNumber), item?.year?.toString(), encoreDuration(programme.ends_at_ms - programme.starts_at_ms),
                    ).joinToString(" · "),
                    color = Muted, fontSize = 13.sp, lineHeight = 17.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false),
                )
                detail?.files?.firstOrNull { it.id == programme.file_id }?.let(::qualityFacts).orEmpty().take(3).forEach { QualityPill(it, OnBg) }
            }
            item?.overview?.takeIf { it.isNotBlank() }?.let { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 3, overflow = TextOverflow.Ellipsis) }
        }
    }
}

/**
 * A programme chosen in the guide. Its title is in the library, so one that is
 * not on now can be played at once; there is nothing to record.
 */
@Composable
internal fun EncoreChannelProgrammePanel(
    channel: LibraryChannel,
    programme: LibraryChannelProgramme,
    schedule: ChannelSchedule,
    detail: ItemDetail?,
    /** The library the title is in, by name. */
    library: String?,
    onPlay: () -> Unit,
    onWatch: () -> Unit,
    onOpen: (() -> Unit)?,
    /** Read in the place of what is on, beside a picture that plays on. */
    inline: Boolean = false,
    onClose: () -> Unit,
) {
    val now = schedule.now
    val airing = programme.starts_at_ms <= now && now < programme.ends_at_ms
    val choices = buildList {
        fun add(key: String, label: String, detail: String?, act: () -> Unit) = add(RemoteChoice(key, label, detail = detail) { act(); RemoteOutcome.Applied })
        val watch = {
            if (schedule.joinable(channel)) add("watch", "Watch ${channel.name}", schedule.onNow(channel.id)?.let { "On now: ${it.title} · ${encoreDuration(it.ends_at_ms - now)} left" }, onWatch)
        }
        if (airing) watch()
        add("play", if (airing) "Watch from start" else "Play now", "It is in your library, so there is no wait", onPlay)
        if (!airing) watch()
        onOpen?.let { add("open", "Open ${programme.title}", "Its page in ${library ?: "your library"}", it) }
    }
    if (inline) EncoreInlineProgramme(programme.asAiring(), channel.id, choices, onClose) { ProgrammeFacts(channel, programme, detail, now, Modifier.padding(top = 6.dp)) }
    else EncorePanel(
        programme.title,
        listOf(EncorePanelTab(programme.title, choices, header = { ProgrammeFacts(channel, programme, detail, now, Modifier.padding(start = 14.dp, end = 14.dp, bottom = 12.dp)) })), onClose,
    )
}

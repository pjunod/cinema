package tv.plurx.app.livetv

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.Tv
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOrder
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreReadable
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.components.MarqueeFocusEdge
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.encoreCovered
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreFocusFill
import tv.plurx.app.ui.encoreInk
import tv.plurx.app.ui.encoreQuietInk
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

/*
 * Live TV in Encore (ENCORE-DESIGN-CONTRACT.md §5.1–5.3). What is Encore's own
 * here is how a view is framed and drawn; the lists, the guide's movement and
 * every action stay LiveTvScreen's. Focus maps: ENCORE-TV-FOCUS-MAPS.md §1.
 */

/**
 * The one line above every view of Live TV on a television: the views, what
 * the tuner is doing, and the page's own actions at the far edge. Down from
 * the tab pill enters it on the view on screen.
 */
@Composable
internal fun EncoreLiveTvHeader(
    shown: LiveTvView,
    onView: (LiveTvView) -> Unit,
    status: String,
    modifier: Modifier = Modifier,
    viewFocus: FocusRequester = remember { FocusRequester() },
    actions: @Composable RowScope.() -> Unit = {},
) {
    val views = LocalLiveTvSwitcher.current?.views ?: listOf(LiveTvView.OnNow, LiveTvView.Guide, LiveTvView.Recordings)
    Row(
        modifier.fillMaxWidth().padding(top = 3.dp, bottom = 18.dp)
            .focusProperties { onEnter = { if (requestedFocusDirection == FocusDirection.Down || requestedFocusDirection == FocusDirection.Up) viewFocus.requestFocus() } }
            .focusGroup(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            views.forEach { view ->
                EncoreChip(
                    view.label, { if (view != shown) onView(view) }, selected = view == shown,
                    modifier = if (view == shown) Modifier.focusRequester(viewFocus) else Modifier,
                )
            }
        }
        // Two lines, so a tuner's refusal is read whole and not cut short.
        Text(
            status, color = Muted, fontSize = 12.sp, lineHeight = 15.sp, maxLines = 2, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(horizontal = 8.dp),
        )
        actions()
    }
}

/** "8:00 to 10:05 PM", or "11:30 AM to 1:00 PM". */
internal fun encoreAiringTimes(programme: LiveTvProgramme): String {
    val start = liveTvTime(programme.start)
    val end = liveTvTime(programme.end)
    val half = end.substringAfterLast(' ', "")
    return "${if (half.isEmpty()) start else start.removeSuffix(" $half")} to $end"
}

/** "Harbor 7 · 8:00 to 10:05 PM · 1 h 12 min left". */
internal fun encoreAiringLine(channel: String, programme: LiveTvProgramme?, now: Long): String = listOfNotNull(
    channel,
    programme?.let(::encoreAiringTimes),
    programme?.takeIf { it.start <= now && now < it.end }?.let { "${encoreDuration((it.end - now) * 1000)} left" },
).joinToString(" · ")

/**
 * The channel being watched, its programme and what to do with it. With
 * nothing playing, the picture's place says why, whole, and the actions are
 * for the channel in focus.
 */
@Composable
internal fun EncoreWatchPane(
    /** The first action, for a remote coming from the list beside it. */
    actionFocus: FocusRequester,
    state: LiveTvPlayerState,
    channel: LiveTvChannel?,
    programme: LiveTvProgramme?,
    now: Long,
    dvr: DvrScreenState,
    playerSurface: @Composable () -> Unit,
    onFullscreen: () -> Unit,
    onWatch: (LiveTvChannel) -> Unit,
    onStop: () -> Unit,
    onOffer: (LiveTvCapacityOffer, LiveTvWatchable) -> Unit,
    onRecord: (LiveTvChannel, LiveTvProgramme) -> Unit,
    onStopRecording: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val offered = state.capacityOffer?.takeIf { !state.busy && !state.playing }
    EncoreWatchFrame(
        picture = {
            if (state.playing) playerSurface()
            else Column(Modifier.padding(horizontal = 32.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(state.message, color = Color.White, fontSize = 15.sp, lineHeight = 20.sp, textAlign = TextAlign.Center)
                offered?.let { offer ->
                    liveTvWatchableChoices(offer, state.channels).take(3).forEach { (choice, _) ->
                        EncoreButton(choice.offer, { onOffer(offer, choice) }, compact = true)
                    }
                }
            }
        },
        title = programme?.title ?: channel?.guide_name ?: "Live TV",
        line = channel?.let { encoreAiringLine(it.guide_name, programme, now) }.orEmpty(),
        note = channel?.let { dvrRecordingContext(dvr, it, programme, now) }?.let { "● $it" },
        modifier = modifier,
    ) {
        if (channel != null) {
            if (state.playing) EncoreButton("Full screen", onFullscreen, compact = true, modifier = Modifier.focusRequester(actionFocus))
            else if (channel.watchable) EncoreButton("Watch", { onWatch(channel) }, compact = true, modifier = Modifier.focusRequester(actionFocus))
            if (programme != null) {
                val row = dvr.marks.recording(channel.id, programme.start)
                EncoreButton(
                    when { row?.recording == true -> "Stop recording"; row?.pending == true -> "Don't record"; else -> "Record" },
                    { if (row != null && (row.recording || row.pending)) onStopRecording(row.id) else onRecord(channel, programme) },
                    icon = Icons.Filled.RadioButtonChecked, compact = true,
                )
            }
            if (state.playing) EncoreButton("Stop", onStop, compact = true)
        }
    }
}

/** The picture's place at the head of a watch pane. */
@Composable
internal fun EncoreWatchPicture(picture: @Composable () -> Unit) {
    Box(
        Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(MaterialTheme.shapes.small).background(Color.Black),
        contentAlignment = Alignment.Center,
    ) { picture() }
}

/** A picture with what it shows under it and what to do about it beside that. */
@Composable
internal fun EncoreWatchFrame(
    picture: @Composable () -> Unit,
    title: String,
    line: String,
    modifier: Modifier = Modifier,
    note: String? = null,
    actions: @Composable RowScope.() -> Unit,
) {
    Column(modifier) {
        EncoreWatchPicture(picture)
        Row(
            Modifier.fillMaxWidth().padding(top = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.Top,
        ) {
            Column(Modifier.weight(1f).padding(end = 8.dp), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Text(title, color = OnBg, fontSize = 17.sp, lineHeight = 21.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(line, color = Muted, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                note?.let {
                    Text(it, color = Muted, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            actions()
        }
    }
}

@Composable
internal fun EncoreChannelRow(
    channel: LiveTvChannel,
    /** The guide's station artwork; null leaves the number and the name to say it. */
    logo: String?,
    airing: LiveTvAiring,
    now: Long,
    watching: Boolean,
    onSelect: () -> Unit,
    modifier: Modifier = Modifier,
    couch: Boolean = true,
) = EncoreChannelRow(
    name = channel.guide_name, number = channel.guide_number, logo = logo,
    programme = airing.now?.title ?: if (channel.watchable) "No programme information" else "Protected · not playable",
    progress = airing.progress, left = airing.now?.takeIf { it.end > now }?.let { "${encoreDuration((it.end - now) * 1000)} left" },
    watching = watching, favorite = channel.favorite, enabled = channel.watchable, onSelect = onSelect, modifier = modifier, couch = couch,
)

/**
 * One channel and what is on it. [couch] is a television's row: a block of
 * its own that fills white in focus. On a phone or a tablet the row being
 * watched is filled instead, and what is left stands at the end.
 */
@Composable
internal fun EncoreChannelRow(
    name: String,
    programme: String,
    progress: Float?,
    /** "23 min left". */
    left: String?,
    watching: Boolean,
    favorite: Boolean,
    enabled: Boolean,
    onSelect: () -> Unit,
    modifier: Modifier = Modifier,
    number: String? = null,
    logo: String? = null,
    couch: Boolean = true,
    /** A poster in the number's place, for a channel that has no number. */
    thumbnail: (@Composable () -> Unit)? = null,
    /** A television's row with what is left at the end of the programme's line. */
    leftBesideProgramme: Boolean = false,
) {
    var focused by remember { mutableStateOf(false) }
    val shape = if (couch) MaterialTheme.shapes.small else MaterialTheme.shapes.large
    val quiet = encoreQuietInk(focused)
    Row(
        modifier.fillMaxWidth()
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(
                focused, shape, scale = 1.03f,
                rest = if (couch) SurfaceColor else if (watching) SurfaceHi else Color.Transparent,
                border = if (couch) Outline else null,
            )
            .clip(shape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onSelect)
            .alpha(if (enabled) 1f else 0.6f)
            .heightIn(min = if (couch) 56.dp else 64.dp)
            .padding(
                start = if (thumbnail != null) 6.dp else if (couch) 13.dp else 12.dp,
                end = if (couch) 13.dp else 12.dp,
                top = if (thumbnail != null) 5.dp else 6.dp,
                bottom = if (thumbnail != null) 5.dp else 6.dp,
            ),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(if (couch) 11.dp else 10.dp),
    ) {
        if (number != null) Text(
            number, color = if (watching && !couch) encoreInk(focused, Accent) else quiet, fontSize = 14.sp, fontWeight = FontWeight.Bold, maxLines = 1,
            style = MaterialTheme.typography.labelLarge.copy(fontFeatureSettings = "tnum"), modifier = Modifier.width(if (couch) 37.dp else 36.dp),
        )
        thumbnail?.let { Box(Modifier.size(31.dp, 46.dp).clip(RoundedCornerShape(4.dp))) { it() } }
        logo?.let {
            LiveTvStationChip(
                name = name.take(5), logo = it, width = 44.dp, height = 28.dp, style = LiveTvTypography.current().badge,
                shape = RoundedCornerShape(5.dp), padding = 3.dp,
            )
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(name, color = encoreInk(focused), fontSize = if (couch) 14.sp else 15.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                    if (watching && couch) Icon(Icons.Filled.PlayArrow, contentDescription = "Watching", tint = encoreInk(focused, Accent), modifier = Modifier.size(14.dp))
                    if (favorite) Text("★", color = quiet, fontSize = 12.sp, modifier = Modifier.semantics { contentDescription = "Favorite" })
                }
                if (!couch) left?.let { Text(it, color = quiet, fontSize = 12.sp, maxLines = 1) }
            }
            if (leftBesideProgramme) Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(programme, color = quiet, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                left?.let { Text(it, color = quiet, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1) }
            } else Text(
                programme,
                color = quiet, fontSize = if (couch) 12.sp else 13.sp, lineHeight = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            progress?.let {
                Box(Modifier.fillMaxWidth().height(if (couch) 2.dp else 3.dp).clip(CircleShape).background(if (focused) MarqueeFocusEdge.copy(alpha = 0.18f) else OnBg.copy(alpha = 0.16f))) {
                    Box(Modifier.fillMaxWidth(progress.coerceIn(0f, 1f)).fillMaxHeight().background(if (focused) MarqueeFocusEdge else if (couch || watching) Accent else Muted, CircleShape))
                }
            }
        }
    }
}

/** The programme chosen in the guide and what can be done with it, Watch first. */
@Composable
internal fun EncoreProgrammePanel(
    channel: LiveTvChannel,
    programme: LiveTvProgramme,
    dvr: DvrScreenState,
    now: Long,
    onWatch: () -> Unit,
    onRecord: () -> Unit,
    onRecordSeries: () -> Unit,
    onRemind: () -> Unit,
    onStop: (String) -> Unit,
    onForgetReminder: (String) -> Unit,
    onClose: () -> Unit,
) {
    val airing = programme.start <= now && now < programme.end
    val row = dvr.marks.recording(channel.id, programme.start)
    val reminder = dvr.reminders.firstOrNull { it.channel_id == channel.id && it.airing_start == programme.start && it.state == "armed" }
    val choices = buildList {
        fun add(key: String, label: String, act: () -> Unit) = add(RemoteChoice(key, label) { act(); RemoteOutcome.Applied })
        if (airing && channel.watchable) add("watch", "Watch", onWatch)
        when {
            row != null && row.recording -> add("stop", "Stop recording") { onStop(row.id) }
            row != null && row.pending -> add("stop", "Don't record") { onStop(row.id) }
            programme.end > now -> add("record", "Record", onRecord)
        }
        if (programme.end > now) add("series", "Record series", onRecordSeries)
        if (reminder != null) add("forget", "Forget reminder") { onForgetReminder(reminder.id) }
        else if (programme.start > now) add("remind", "Remind me at ${liveTvTime(programme.start)}", onRemind)
    }
    EncorePanel(programme.title, listOf(EncorePanelTab(programme.title, choices) { arrival ->
        EncoreReadable(arrival.padding(top = 8.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                programme.episode_title?.let { Text(it, color = OnBg, fontSize = 15.sp, fontWeight = FontWeight.SemiBold) }
                Text(encoreAiringLine("${channel.guide_number} ${channel.guide_name}", programme, now), color = Muted, fontSize = 13.sp)
                programme.synopsis?.let { Text(it, color = OnBg, fontSize = 14.sp, lineHeight = 20.sp) }
                Text(dvrTunerLine(dvr, programme), color = Muted, fontSize = 12.sp)
                row?.state_reason?.takeIf { row.state != "scheduled" && row.state != "recording" }?.let { Text(it, color = Muted, fontSize = 12.sp) }
            }
        }
    }), onClose)
}

/** Encore's guide on a television: 52 dp tiles with a 4 dp gap, two hours across. */
internal fun encoreGuideDimensions(contentWidth: Dp): LiveTvGridDimensions {
    val column = 130.dp
    return LiveTvGridDimensions(
        slotWidth = ((contentWidth - column) / LiveTvGridMetrics.TELEVISION_VISIBLE_SLOTS).coerceAtLeast(60.dp),
        rowHeight = 56.dp, channelColumnWidth = column, stationChipWidth = 40.dp, stationChipHeight = 26.dp, stationChipGap = 6.dp,
    )
}

/**
 * The guide's own line: earlier, now and later, and the day on screen. Up
 * from the first channel comes here; Down gives focus back to the guide on
 * the programme it was left on. A step with nowhere to go stays in reach.
 */
@Composable
internal fun EncoreGuidePaging(
    paging: LiveTvGuidePaging,
    /** Whether the present is on screen, which is what Now is for. */
    showsNow: Boolean,
    day: Long?,
    focus: FocusRequester,
    onUp: () -> Unit,
    onDown: () -> Unit,
) {
    val touch = LocalEncoreTouch.current
    Row(
        Modifier.fillMaxWidth().padding(bottom = if (touch) 2.dp else 10.dp)
            .focusProperties {
                onExit = {
                    if (requestedFocusDirection == FocusDirection.Down) { cancelFocusChange(); onDown() }
                    else if (requestedFocusDirection == FocusDirection.Up) onUp()
                }
            }
            .focusGroup(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        // The keys are the shared guide's, so the companion remote walks both alike.
        fun Modifier.page(key: String, label: String, enabled: Boolean, act: () -> Unit) =
            remoteAction("live-guide-page:$key", label, enabled) { act(); RemoteOutcome.Applied }
                .then(if (touch) Modifier.minimumInteractiveComponentSize() else Modifier)
        EncoreChip("Earlier", paging.onEarlier, Modifier.page("‹", "Earlier", paging.canEarlier, paging.onEarlier), icon = Icons.AutoMirrored.Filled.KeyboardArrowLeft, enabled = paging.canEarlier)
        EncoreChip("Now", paging.onNow, Modifier.page("Now", "Now", true, paging.onNow).focusRequester(focus), selected = showsNow)
        EncoreChip("Later", paging.onLater, Modifier.page("›", "Later", paging.canLater, paging.onLater), enabled = paging.canLater)
        day?.let { Text(liveTvDay(it), color = Muted, fontSize = 13.sp, maxLines = 1, modifier = Modifier.padding(start = 8.dp)) }
    }
}

/** A channel at the head of its row. The one being watched wears an amber edge; the one in focus is white. */
@Composable
internal fun EncoreGuideChannel(channel: LiveTvChannel, logo: String?, dimensions: LiveTvGridDimensions, watching: Boolean, onSelect: () -> Unit, modifier: Modifier) {
    var focused by remember { mutableStateOf(false) }
    val shape = MaterialTheme.shapes.extraSmall
    val accent = Accent
    Row(
        Modifier.padding(end = 4.dp, top = EncoreGuideGap, bottom = EncoreGuideGap).then(modifier)
            .width(dimensions.channelColumnWidth - 4.dp).fillMaxHeight()
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, shape, rest = SurfaceColor, border = Outline, scale = 1f)
            .clip(shape)
            .then(if (watching) Modifier.drawWithContent { drawContent(); drawRect(accent, size = Size(4.dp.toPx(), size.height)) } else Modifier)
            .clickable(role = Role.Button, onClick = onSelect)
            .padding(start = 12.dp, end = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(dimensions.stationChipGap),
    ) {
        logo?.let {
            LiveTvStationChip(channel.guide_name, it, dimensions.stationChipWidth, dimensions.stationChipHeight, LiveTvTypography.current().badge, RoundedCornerShape(5.dp), padding = 2.dp)
        }
        Column(Modifier.weight(1f)) {
            Text(channel.guide_number, color = encoreQuietInk(focused), fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Bold, maxLines = 1)
            Text(channel.guide_name, color = encoreInk(focused), fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** Half the space between two tiles, on each side of one. */
private val EncoreGuideGap = 2.dp

/**
 * A programme in the guide. Focus fills it white where it stands, so nothing
 * lies over a neighbour. On now is a lighter tile with its progress; the one
 * being watched has the play mark.
 */
@Composable
internal fun EncoreGuideTile(
    left: Dp,
    width: Dp,
    dimensions: LiveTvGridDimensions,
    title: String,
    style: LiveTvTileStyle,
    /** How much of the tile is behind the now line, for what is on now. */
    elapsed: Float?,
    mark: DvrCellMark,
    onSelect: () -> Unit,
    modifier: Modifier,
) {
    var focused by remember { mutableStateOf(false) }
    val shape = MaterialTheme.shapes.extraSmall
    val airing = style.fill == LiveTvTileFill.Airing
    val ink = encoreInk(focused, if (style.dimmed) Muted else OnBg)
    val line = if (focused) MarqueeFocusEdge else Accent
    Row(
        Modifier.offset(x = left + EncoreGuideGap, y = EncoreGuideGap).then(modifier)
            .width((width - EncoreGuideGap * 2).coerceAtLeast(28.dp)).height(dimensions.rowHeight - EncoreGuideGap * 2)
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, shape, rest = if (airing) OnBg.copy(alpha = 0.07f).compositeOver(SurfaceHi) else SurfaceColor, border = Outline, scale = 1f)
            .clip(shape)
            .drawWithContent {
                drawContent()
                elapsed?.let { drawRect(line, topLeft = Offset(0f, size.height - 2.5.dp.toPx()), size = Size(size.width * it.coerceIn(0f, 1f), 2.5.dp.toPx())) }
            }
            .clickable(role = Role.Button, onClick = onSelect)
            .padding(horizontal = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (style.watching) Icon(Icons.Filled.PlayArrow, contentDescription = "Watching", tint = encoreInk(focused, Accent), modifier = Modifier.size(16.dp))
        Text(title, color = ink, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        LiveTvCellMarks(mark)
    }
}

/** What is open over the picture in full screen. */
internal enum class EncoreOverlayPanel { Guide, More }

/**
 * The controls over the picture in full screen (rendering atv-live-full):
 * what is on, how far through, and one line of actions. The shading runs to
 * the screen's edges and the controls keep to its margins. It opens on Pause;
 * whatever a control opened gives focus back to that control.
 */
@Composable
internal fun EncoreLiveTvOverlay(
    channel: LiveTvChannel?,
    airing: LiveTvAiring,
    now: Long,
    paused: Boolean,
    recording: String?,
    panel: EncoreOverlayPanel?,
    /** Playback information has just closed. */
    fromInfo: Boolean,
    guide: @Composable (Modifier) -> Unit,
    more: List<RemoteChoice>,
    onTogglePause: () -> Unit,
    onStop: () -> Unit,
    onGuide: () -> Unit,
    onChannels: () -> Unit,
    onInfo: () -> Unit,
    onMore: () -> Unit,
    onDismissMore: () -> Unit,
) {
    val controls = remember { List(4) { FocusRequester() } }
    val (pauseFocus, guideFocus, infoFocus, moreFocus) = controls
    val opened = remember { mutableStateOf<EncoreOverlayPanel?>(null) }
    LaunchedEffect(panel) { if (panel != null) opened.value = panel }
    RequestInitialFocus(
        when { opened.value == EncoreOverlayPanel.Guide -> guideFocus; opened.value == EncoreOverlayPanel.More -> moreFocus; fromInfo -> infoFocus; else -> pauseFocus },
        enabled = panel == null,
    )
    // The same controls under a finger: a phone's margins, larger buttons and as many lines as they need.
    val touch = LocalEncoreTouch.current
    val edge = if (touch) 16.dp else EncoreTvEdge
    val bottom = if (touch) 16.dp + encoreCovered() else EncoreTvBottom
    val scrim = MaterialTheme.colorScheme.scrim
    Box(Modifier.fillMaxSize()) {
        Box(
            Modifier.fillMaxWidth().fillMaxHeight(if (panel == EncoreOverlayPanel.Guide) 0.9f else 0.6f).align(Alignment.BottomCenter)
                .background(Brush.verticalGradient(0f to scrim.copy(alpha = 0f), 0.45f to scrim.copy(alpha = 0.66f), 1f to scrim.copy(alpha = 0.92f))),
        )
        if (panel == EncoreOverlayPanel.Guide) {
            guide(Modifier.align(Alignment.BottomCenter).fillMaxWidth().fillMaxHeight(0.62f).padding(horizontal = edge).padding(bottom = bottom))
            return@Box
        }
        RemoteOrder(if (panel == null) listOf("live-overlay:playing", "live-overlay:stop", "live-overlay:guide", "live-overlay:channels") else emptyList())
        Column(
            Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(horizontal = edge).padding(bottom = bottom),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp)) {
                Box(Modifier.size(7.dp).background(MaterialTheme.colorScheme.error, CircleShape))
                Text(if (paused) "Paused" else "Live", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
                Text(
                    listOfNotNull(channel?.let { "${it.guide_number} · ${it.guide_name}" }, recording).joinToString(" · "),
                    color = EncoreOverPicture, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                Text(
                    airing.now?.title ?: channel?.guide_name ?: "Live TV",
                    color = Color.White, fontSize = 30.sp, lineHeight = 36.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                channel?.sourceFormatDescription?.let { Text(it, color = EncoreOverPicture, fontSize = 13.sp, maxLines = 1) }
            }
            airing.now?.let { programme ->
                Row(Modifier.padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(liveTvTime(programme.start), color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                    Box(Modifier.weight(1f).height(4.dp).clip(CircleShape).background(Color.White.copy(alpha = 0.28f))) {
                        Box(Modifier.fillMaxWidth((airing.progress ?: 0f).coerceIn(0f, 1f)).fillMaxHeight().background(Accent, CircleShape))
                    }
                    Text(liveTvTime(programme.end), color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                }
            }
            val buttons: @Composable () -> Unit = {
                fun act(key: String, label: String, run: () -> Unit) = Modifier.remoteAction("live-overlay:$key", label) { run(); RemoteOutcome.Applied }
                val play = if (paused) "Play live" else "Pause"
                EncoreButton(play, onTogglePause, act("playing", play, onTogglePause).focusRequester(pauseFocus), icon = if (paused) Icons.Filled.PlayArrow else Icons.Filled.Pause, compact = !touch)
                EncoreButton("Stop", onStop, act("stop", "Stop", onStop), icon = Icons.Filled.Stop, compact = !touch)
                EncoreButton("Guide", onGuide, act("guide", "Guide", onGuide).focusRequester(guideFocus), icon = Icons.Filled.CalendarMonth, compact = !touch)
                EncoreButton("Channels", onChannels, act("channels", "Channels", onChannels), icon = Icons.Filled.Tv, compact = !touch)
                EncoreButton("Info", { opened.value = null; onInfo() }, Modifier.focusRequester(infoFocus), icon = Icons.Filled.Info, compact = !touch)
                EncoreButton("More", onMore, Modifier.focusRequester(moreFocus), icon = Icons.Filled.MoreHoriz, compact = !touch)
            }
            if (touch) FlowRow(
                Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
            ) { buttons() }
            else Row(Modifier.fillMaxWidth().padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                buttons()
                airing.next?.let { next ->
                    Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.End)) {
                        Text("Next at ${liveTvTime(next.start)}", color = EncoreOverPicture, fontSize = 13.sp, maxLines = 1)
                        Text(next.title, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                    }
                }
            }
        }
    }
    if (panel == EncoreOverlayPanel.More) EncorePanel("More", listOf(EncorePanelTab("More", more)), onDismissMore)
}

/** The quieter text over a moving picture, which is dark under the shading whatever the theme. */
internal val EncoreOverPicture = Color.White.copy(alpha = 0.72f)

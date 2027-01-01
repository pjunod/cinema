package tv.plurx.app.livetv

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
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
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.RadioButtonChecked
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.filled.Tv
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.FullscreenExit
import androidx.compose.ui.graphics.Shape
import tv.plurx.app.ui.encoreCorner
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
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.selected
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
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.encoreCovered
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreFocusFill
import tv.plurx.app.ui.encoreInk
import tv.plurx.app.ui.encoreQuietInk
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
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
 * the tab pill enters it on the view on screen, or on the first action where
 * the server has only one view and there is nothing to switch.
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
        if (views.size > 1) Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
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
            modifier = Modifier.weight(1f).padding(start = if (views.size > 1) 8.dp else 0.dp, end = 8.dp),
        )
        if (views.size > 1) actions()
        else Row(Modifier.focusRequester(viewFocus).focusGroup(), horizontalArrangement = Arrangement.spacedBy(8.dp), content = actions)
    }
}

/** "8:00 to 10:05 PM", or "11:30 AM to 1:00 PM". */
internal fun encoreAiringTimes(programme: LiveTvProgramme): String = encoreTimes(programme.start, programme.end)

internal fun encoreTimes(from: Long, to: Long): String {
    val start = liveTvTime(from)
    val end = liveTvTime(to)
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
    canInspect: Boolean = false,
) = EncoreChannelRow(
    name = channel.guide_name, number = channel.guide_number, logo = logo,
    programme = airing.now?.title ?: if (channel.watchable) "No programme information" else "Protected · not playable",
    progress = airing.progress, left = airing.now?.takeIf { it.end > now }?.let { "${encoreDuration((it.end - now) * 1000)} left" },
    watching = watching, favorite = channel.favorite, enabled = canInspect || channel.watchable, onSelect = onSelect, modifier = modifier, couch = couch,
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
    /** What holding a finger on the row opens. */
    onLongPress: (() -> Unit)? = null,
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
            .then(
                if (onLongPress == null) Modifier.clickable(enabled = enabled, role = Role.Button, onClick = onSelect)
                else Modifier.combinedClickable(enabled = enabled, role = Role.Button, onLongClickLabel = "More", onLongClick = onLongPress, onClick = onSelect),
            )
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
        thumbnail?.let { Box(Modifier.size(if (couch) 31.dp else 36.dp, if (couch) 46.dp else 54.dp).clip(RoundedCornerShape(4.dp))) { it() } }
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
    inline: Boolean = false,
    onClose: () -> Unit,
) {
    val recordingEnabled = tv.plurx.app.ui.LocalLiveTvSwitcher.current?.recordingsEnabled != false
    val airing = programme.start <= now && now < programme.end
    val row = dvr.marks.recording(channel.id, programme.start)
    val reminder = dvr.reminders.firstOrNull { it.channel_id == channel.id && it.airing_start == programme.start && it.state == "armed" }
    val choices = buildList {
        fun add(key: String, label: String, act: () -> Unit) = add(RemoteChoice(key, label) { act(); RemoteOutcome.Applied })
        if (airing && channel.watchable) add("watch", if (inline) "Watch live" else "Watch", onWatch)
        if (!recordingEnabled) return@buildList
        when {
            row != null && row.recording -> add("stop", "Stop recording") { onStop(row.id) }
            row != null && row.pending -> add("stop", "Don't record") { onStop(row.id) }
            programme.end > now -> add("record", "Record", onRecord)
        }
        if (programme.end > now) add("series", "Record series", onRecordSeries)
        if (reminder != null) add("forget", "Forget reminder") { onForgetReminder(reminder.id) }
        else if (programme.start > now) add("remind", "Remind me at ${liveTvTime(programme.start)}", onRemind)
    }
    @Composable
    fun details() {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            programme.episode_title?.let { Text(it, color = OnBg, fontSize = 15.sp, fontWeight = FontWeight.SemiBold) }
            Text(encoreAiringLine("${channel.guide_number} ${channel.guide_name}", programme, now), color = Muted, fontSize = 13.sp)
            programme.synopsis?.let { Text(it, color = OnBg, fontSize = 14.sp, lineHeight = 20.sp) }
            if (recordingEnabled) Text(dvrTunerLine(dvr, programme), color = Muted, fontSize = 12.sp)
            row?.state_reason?.takeIf { row.state != "scheduled" && row.state != "recording" }?.let { Text(it, color = Muted, fontSize = 12.sp) }
        }
    }
    if (inline) {
        val menu = androidx.compose.runtime.key(channel.id, programme.start) {
            tv.plurx.app.remote.rememberRemoteMenu(choices.map { it.key } + "close", onClose = onClose)
        }
        menu.Window()
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(programme.title, Modifier.weight(1f), color = OnBg, fontSize = 24.sp, lineHeight = 30.sp, fontWeight = FontWeight.Bold)
            EncoreButton("What's playing", menu::close, menu.action("close", "What's playing") { menu.close(); RemoteOutcome.Applied }, compact = true)
        }
        details()
        FlowRow(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            choices.forEachIndexed { index, choice ->
                EncoreButton(choice.label, { menu.physicalInput(); choice.activate() },
                    modifier = menu.action(choice.key, choice.label, choice.activate), primary = index == 0, compact = true)
            }
        }
    } else EncorePanel(programme.title, listOf(EncorePanelTab(programme.title, choices) { arrival ->
        EncoreReadable(arrival.padding(top = 8.dp)) { details() }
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
    /** The hours on screen, for a guide whose bar this stands in. Earlier and later are marks there. */
    hours: String? = null,
) {
    val touch = LocalEncoreTouch.current
    Row(
        (if (hours != null) Modifier else Modifier.fillMaxWidth().padding(bottom = if (touch) 2.dp else 10.dp))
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
        if (hours != null) {
            EncoreChip("Now", paging.onNow, Modifier.page("Now", "Now", true, paging.onNow).focusRequester(focus), selected = showsNow)
            EncoreChip(null, paging.onEarlier, Modifier.page("‹", "Earlier", paging.canEarlier, paging.onEarlier), icon = Icons.AutoMirrored.Filled.KeyboardArrowLeft, description = "Earlier", enabled = paging.canEarlier)
            EncoreChip(null, paging.onLater, Modifier.page("›", "Later", paging.canLater, paging.onLater), icon = Icons.AutoMirrored.Filled.KeyboardArrowRight, description = "Later", enabled = paging.canLater)
            Text(hours, color = Muted, fontSize = 14.sp, maxLines = 1, modifier = Modifier.padding(start = 4.dp))
            return@Row
        }
        EncoreChip("Earlier", paging.onEarlier, Modifier.page("‹", "Earlier", paging.canEarlier, paging.onEarlier), icon = Icons.AutoMirrored.Filled.KeyboardArrowLeft, enabled = paging.canEarlier)
        EncoreChip("Now", paging.onNow, Modifier.page("Now", "Now", true, paging.onNow).focusRequester(focus), selected = showsNow)
        EncoreChip("Later", paging.onLater, Modifier.page("›", "Later", paging.canLater, paging.onLater), enabled = paging.canLater)
        day?.let { Text(liveTvDay(it), color = Muted, fontSize = 13.sp, maxLines = 1, modifier = Modifier.padding(start = 8.dp)) }
    }
}

/**
 * A channel at the head of its row. The one being watched wears an amber
 * edge; the one in focus is white. One of the server's own channels has its
 * favorite's star where a station has its number.
 */
@Composable
internal fun EncoreGuideChannel(channel: LiveTvChannel, logo: String?, dimensions: LiveTvGridDimensions, watching: Boolean, onSelect: () -> Unit, modifier: Modifier) {
    var focused by remember { mutableStateOf(false) }
    val shape = MaterialTheme.shapes.extraSmall
    val accent = Accent
    val numbered = channel.guide_number.isNotEmpty()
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
            if (numbered) Text(channel.guide_number, color = encoreQuietInk(focused), fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Bold, maxLines = 1)
            Text(channel.guide_name, color = encoreInk(focused), fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (!numbered && channel.favorite) Text("★", color = encoreQuietInk(focused), fontSize = 12.sp, modifier = Modifier.padding(end = 4.dp).semantics { contentDescription = "Favorite" })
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
    inspected: Boolean? = null,
    /** When it is on, on a line of its own under the title. */
    times: String? = null,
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
            .encoreFocusFill(focused, shape, rest = if (airing) OnBg.copy(alpha = 0.07f).compositeOver(SurfaceHi) else SurfaceColor, border = if (inspected == true || times != null && style.watching) Accent else Outline, scale = 1f)
            .then(if (inspected != null) Modifier.semantics { selected = inspected } else Modifier)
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
        // A tile with room for the word says Watching at its end.
        val tagged = style.watching && times != null && width >= 190.dp
        if (style.watching && !tagged) Icon(Icons.Filled.PlayArrow, contentDescription = "Watching", tint = encoreInk(focused, Accent), modifier = Modifier.size(16.dp))
        val name = @Composable { at: Modifier -> Text(title, color = ink, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = at) }
        // The tile keeps its height, so large text leaves it one line.
        if (times == null || LocalDensity.current.fontScale > 1.3f) name(Modifier.weight(1f, fill = tagged))
        else Column(Modifier.weight(1f, fill = tagged)) {
            name(Modifier)
            Text(times, color = encoreQuietInk(focused), fontSize = 12.sp, lineHeight = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        LiveTvCellMarks(mark)
        if (tagged) Text(
            "Watching", color = Palette.onAccent, fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Bold, maxLines = 1,
            modifier = Modifier.background(Palette.accentFill, RoundedCornerShape(6.dp)).padding(horizontal = 7.dp, vertical = 2.dp),
        )
    }
}

/** What is open over the picture in full screen. */
internal enum class EncoreOverlayPanel { Guide, More }

/**
 * One control over the picture. [key] is its name to a companion remote, which
 * is not offered it without [remote]. Under a finger one may be a [round] mark
 * without words, [filled] white, or the first of those at the [end] of the row.
 * One that is not [enabled] keeps its place, and focus, and does nothing.
 */
internal class EncoreOverlayAction(
    val key: String, val label: String, val icon: ImageVector, val remote: Boolean = true,
    val round: Boolean = false, val filled: Boolean = false, val end: Boolean = false, val enabled: Boolean = true, val act: () -> Unit,
)

/** Live TV's controls over its picture. */
@Composable
internal fun EncoreLiveTvOverlay(
    channel: LiveTvChannel?,
    airing: LiveTvAiring,
    now: Long,
    paused: Boolean,
    muted: Boolean,
    /** False while the channel is on its way: it can be stopped, and another chosen. */
    playing: Boolean,
    recording: String?,
    panel: EncoreOverlayPanel?,
    /** Playback information has just closed. */
    fromInfo: Boolean,
    guide: @Composable (Modifier) -> Unit,
    more: List<RemoteChoice>,
    onTogglePause: () -> Unit,
    onToggleMute: () -> Unit,
    onCaptions: () -> Unit,
    onStop: () -> Unit,
    onGuide: () -> Unit,
    onLeaveFullscreen: () -> Unit,
    onInfo: () -> Unit,
    onMore: () -> Unit,
    onDismissMore: () -> Unit,
) {
    val touch = LocalEncoreTouch.current
    val pause = EncoreOverlayAction("playing", if (paused) "Play live" else "Pause", if (paused) Icons.Filled.PlayArrow else Icons.Filled.Pause, filled = touch, act = onTogglePause)
    val stop = EncoreOverlayAction("stop", "Stop", Icons.Filled.Stop, act = onStop)
    val open = EncoreOverlayAction("guide", "Guide", Icons.Filled.CalendarMonth, end = touch, act = onGuide)
    val info = EncoreOverlayAction("info", "Info", Icons.Filled.Info, remote = false, act = onInfo)
    val others = EncoreOverlayAction("more", "More", Icons.Filled.MoreHoriz, remote = false, act = onMore)
    EncorePictureOverlay(
        status = {
            if (touch) {
                EncoreLiveTag(paused)
                Text(
                    listOfNotNull(channel?.let { "${it.guide_number} ${it.guide_name}".trim() }, channel?.pictureClass, recording).joinToString(" · "),
                    color = EncoreOverPicture, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            } else {
                Box(Modifier.size(7.dp).background(MaterialTheme.colorScheme.error, CircleShape))
                Text(if (paused) "Paused" else "Live", color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
                Text(
                    listOfNotNull(channel?.let { "${it.guide_number} · ${it.guide_name}" }, recording).joinToString(" · "),
                    color = EncoreOverPicture, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
        },
        title = airing.now?.title ?: channel?.guide_name ?: "Live TV",
        facts = { if (!touch) channel?.sourceFormatDescription?.let { Text(it, color = EncoreOverPicture, fontSize = 13.sp, maxLines = 1) } },
        airing = airing,
        actions = when {
            !touch -> listOf(pause, stop, open, EncoreOverlayAction("channels", "Channels", Icons.Filled.Tv, act = onLeaveFullscreen), info, others)
            !playing -> listOf(stop, open)
            else -> listOf(
                pause, stop,
                EncoreOverlayAction("mute", if (muted) "Unmute" else "Mute", if (muted) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp, act = onToggleMute),
                EncoreOverlayAction("captions", "Captions", Icons.Filled.ClosedCaption, act = onCaptions),
                open, info, others,
            )
        },
        arrival = if (fromInfo) "info" else if (playing) "playing" else "stop",
        panel = panel, guide = guide, more = more, onDismissMore = onDismissMore,
        onBack = onLeaveFullscreen.takeIf { touch }, exit = "Exit full screen".takeIf { touch },
        left = airing.now?.takeIf { touch && it.end > now }?.let { "${encoreDuration((it.end - now) * 1000)} left" },
    )
}

/**
 * The controls over the picture in full screen (rendering atv-live-full):
 * what is on, how far through, and one line of actions. The shading runs to
 * the screen's edges and the controls keep to its margins. It opens on
 * [arrival]; whatever a control opened gives focus back to that control.
 * Without [actions] it only says what is on.
 */
@Composable
internal fun EncorePictureOverlay(
    status: @Composable RowScope.() -> Unit,
    title: String,
    facts: @Composable RowScope.() -> Unit,
    airing: LiveTvAiring,
    actions: List<EncoreOverlayAction>,
    /** The key of the action focus starts on. */
    arrival: String,
    panel: EncoreOverlayPanel?,
    guide: @Composable (Modifier) -> Unit,
    more: List<RemoteChoice>,
    onDismissMore: () -> Unit,
    /** Where the programme is, said over the bar when Up reaches it. Null keeps the bar out of reach. */
    place: String? = null,
    /** Under a finger, what is on stands at the top beside this way back, with what follows across from it. */
    onBack: (() -> Unit)? = null,
    /** Something to tell about what is on, said over the bar. */
    note: String? = null,
    /** The way back's own words. It and Stop then stay in place over an open guide too. */
    exit: String? = null,
    /** What is left of the programme, after its end. */
    left: String? = null,
) {
    val controls = remember { mutableMapOf<String, FocusRequester>() }
    fun focusOf(key: String) = controls.getOrPut(key) { FocusRequester() }
    val opened = remember { mutableStateOf<EncoreOverlayPanel?>(null) }
    LaunchedEffect(panel) { if (panel != null) opened.value = panel }
    RequestInitialFocus(
        focusOf(when (opened.value) { EncoreOverlayPanel.Guide -> "guide"; EncoreOverlayPanel.More -> "more"; null -> arrival }),
        enabled = panel == null && actions.isNotEmpty(),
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
            if (onBack != null && exit != null) EncoreOverlayHeading(onBack, title, status, facts, null, nextBelow = false, exit = exit, stop = actions.firstOrNull { it.key == "stop" })
            guide(Modifier.align(Alignment.BottomCenter).fillMaxWidth().fillMaxHeight(0.62f).padding(horizontal = edge).padding(bottom = if (exit == null) bottom else 0.dp))
            return@Box
        }
        RemoteOrder(if (panel == null) actions.filter { it.remote && it.enabled }.map { "live-overlay:${it.key}" } else emptyList())
        // A phone held upright has room for neither: what follows across from the title, nor every control's words.
        val narrow = touch && LocalConfiguration.current.screenWidthDp < 480
        if (onBack != null) EncoreOverlayHeading(onBack, title, status, facts, airing.next, nextBelow = narrow, exit = exit)
        Column(
            Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(horizontal = edge).padding(bottom = bottom),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (onBack == null) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp), content = status)
            if (onBack == null) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                Text(
                    title,
                    color = Color.White, fontSize = 30.sp, lineHeight = 36.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                facts()
            }
            note?.let { Text(it, color = Color.White, fontSize = 14.sp, lineHeight = 19.sp) }
            airing.now?.let { programme ->
                Row(Modifier.padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(liveTvTime(programme.start), color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                    val progress = (airing.progress ?: 0f).coerceIn(0f, 1f)
                    val track = @Composable { at: Modifier ->
                        Box(at.height(4.dp).clip(CircleShape).background(Color.White.copy(alpha = 0.28f))) {
                            Box(Modifier.fillMaxWidth(progress).fillMaxHeight().background(Accent, CircleShape))
                        }
                    }
                    if (place == null) track(Modifier.weight(1f))
                    else EncorePlaceBar(progress, place, Modifier.weight(1f).focusProperties { down = focusOf(arrival) }) { track(Modifier.fillMaxWidth()) }
                    Text(listOfNotNull(liveTvTime(programme.end), left).joinToString(" · "), color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                }
            }
            if (actions.isEmpty()) return@Column
            fun reach(action: EncoreOverlayAction, at: Modifier) = at.focusRequester(focusOf(action.key)).then(if (action.enabled) Modifier else Waiting)
            val buttons: @Composable () -> Unit = {
                actions.forEach { action ->
                    androidx.compose.runtime.key(action.key) {
                        val at = reach(action, action.offered())
                        if (action.round) EncoreRoundControl(action.icon, action.label, action.filled, action.act, at)
                        else EncoreButton(action.label, action.act, at, icon = action.icon, compact = !touch)
                    }
                }
            }
            if (touch) FlowRow(
                Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (actions.none { it.end }) buttons()
                else {
                    // What stands at the end is pushed there by the space between.
                    val first = actions.indexOfFirst { it.end }
                    actions.forEachIndexed { index, action ->
                        if (index == first) Spacer(Modifier.weight(1f))
                        val at = reach(action, if (exit == null) Modifier else action.offered())
                        if (action.round || narrow && (action.end || exit != null && index >= first)) EncoreRoundControl(action.icon, action.label, action.filled, action.act, at)
                        else if (exit != null) EncoreOverlayPill(action.icon, action.label, action.act, at, filled = action.filled)
                        else EncoreButton(action.label, action.act, at, icon = action.icon)
                    }
                }
            }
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

/** A control that waits for the picture it is about. */
private val Waiting = Modifier.alpha(0.5f).semantics { disabled() }

/** What a companion remote can press. */
@Composable
private fun EncoreOverlayAction.offered(): Modifier =
    if (remote && enabled) Modifier.remoteAction("live-overlay:$key", label) { act(); RemoteOutcome.Applied } else Modifier

/** A control in words over a picture: white for the one that starts and stops it, dark for the rest. */
@Composable
private fun EncoreOverlayPill(icon: ImageVector, label: String, act: () -> Unit, modifier: Modifier = Modifier, filled: Boolean = false, shape: Shape = encoreCorner()) {
    val ink = if (filled) Color.Black else Color.White
    Row(
        modifier.heightIn(min = 48.dp).clip(shape).background(if (filled) Color.White else Color.Black.copy(alpha = 0.55f))
            .then(if (filled) Modifier else Modifier.border(1.dp, Color.White.copy(alpha = 0.28f), shape))
            .clickable(role = Role.Button, onClick = act).padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Icon(icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp))
        Text(label, color = ink, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
    }
}

/** A control that is only its mark, in a circle: white for the one that starts and stops the picture. */
@Composable
private fun EncoreRoundControl(icon: ImageVector, label: String, filled: Boolean, act: () -> Unit, modifier: Modifier) {
    Box(
        modifier.size(48.dp).clip(CircleShape).background(if (filled) Color.White else Color.Black.copy(alpha = 0.45f))
            .then(if (filled) Modifier else Modifier.border(1.dp, Color.White.copy(alpha = 0.28f), CircleShape))
            .clickable(role = Role.Button, onClick = act),
        contentAlignment = Alignment.Center,
    ) { Icon(icon, contentDescription = label, tint = if (filled) Color.Black else Color.White, modifier = Modifier.size(22.dp)) }
}

/** Back, what is on, and what follows it, along the top of a picture under a finger. */
@Composable
private fun BoxScope.EncoreOverlayHeading(
    onBack: () -> Unit,
    title: String,
    status: @Composable RowScope.() -> Unit,
    facts: @Composable RowScope.() -> Unit,
    next: LiveTvProgramme?,
    /** What follows stands under the rest instead of across from it. */
    nextBelow: Boolean,
    /** The way back in words, over the rest where a line has no room for both. */
    exit: String? = null,
    /** Stop, while something else is open over the controls. */
    stop: EncoreOverlayAction? = null,
) {
    val scrim = MaterialTheme.colorScheme.scrim
    val follows = @Composable { at: Modifier ->
        if (exit != null && !nextBelow) next?.let {
            Column(at, horizontalAlignment = Alignment.End) {
                Text("Next at ${liveTvTime(it.start)}", color = EncoreOverPicture, fontSize = 13.sp, maxLines = 1)
                Text(it.title, color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        } else next?.let {
            Row(at.padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Next ${liveTvTime(it.start)}", color = EncoreOverPicture, fontSize = 13.sp, maxLines = 1)
                Text(it.title, color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
    val band = Modifier.align(Alignment.TopStart).fillMaxWidth()
        .background(Brush.verticalGradient(listOf(scrim.copy(alpha = 0.8f), scrim.copy(alpha = 0f))))
        .windowInsetsPadding(safeDisplayInsets()).padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 24.dp)
    val about = @Composable { at: Modifier ->
        Column(at, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(title, color = Color.White, fontSize = 20.sp, lineHeight = 26.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp), content = status)
            Row(Modifier.padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), content = facts)
            if (nextBelow) follows(Modifier)
        }
    }
    val leave = @Composable {
        if (exit == null) EncoreRoundControl(Icons.AutoMirrored.Filled.ArrowBack, "Back", false, onBack, Modifier)
        else EncoreOverlayPill(Icons.Filled.FullscreenExit, exit, onBack, shape = encoreCorner(24.dp))
    }
    val halt = @Composable { stop?.let { EncoreOverlayPill(it.icon, it.label, it.act, shape = encoreCorner(24.dp)) } }
    if (exit != null && (LocalConfiguration.current.screenWidthDp < 480 || LocalDensity.current.fontScale > 1.3f)) Column(band, verticalArrangement = Arrangement.spacedBy(10.dp)) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) { leave(); halt() }
        about(Modifier)
    } else Row(band, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        leave()
        about(Modifier.weight(1f))
        if (!nextBelow) follows(Modifier.widthIn(max = 260.dp))
        halt()
    }
}

/** A bar that says where the programme is and cannot be moved: only Down leaves it. */
@Composable
private fun EncorePlaceBar(progress: Float, place: String, modifier: Modifier, track: @Composable () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .focusProperties { up = FocusRequester.Cancel; left = FocusRequester.Cancel; right = FocusRequester.Cancel }
            .focusable()
            .semantics { contentDescription = place }
            .then(if (focused) Modifier.border(2.dp, Color.White, CircleShape) else Modifier)
            .padding(vertical = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        track()
        if (focused) Text(
            place, color = MarqueeFocusEdge, fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1,
            modifier = Modifier.fillMaxWidth().layout { measurable, constraints ->
                val label = measurable.measure(constraints.copy(minWidth = 0, minHeight = 0, maxHeight = androidx.compose.ui.unit.Constraints.Infinity))
                // Over the end of the fill, and never past an end of the bar.
                layout(constraints.maxWidth, 0) {
                    label.place((constraints.maxWidth * progress - label.width / 2f).toInt().coerceIn(0, (constraints.maxWidth - label.width).coerceAtLeast(0)), -label.height - 8.dp.roundToPx())
                }
            }.background(Color.White, RoundedCornerShape(6.dp)).padding(horizontal = 8.dp, vertical = 2.dp),
        )
    }
}

/** The quieter text over a moving picture, which is dark under the shading whatever the theme. */
internal val EncoreOverPicture = Color.White.copy(alpha = 0.72f)

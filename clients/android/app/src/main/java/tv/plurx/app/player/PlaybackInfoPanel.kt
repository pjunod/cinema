package tv.plurx.app.player

import android.content.Intent
import android.content.res.Configuration
import android.provider.Settings
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.AccessTime
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.DownloadForOffline
import androidx.compose.material.icons.filled.Error
import androidx.compose.material.icons.filled.IosShare
import androidx.compose.material.icons.filled.OpenInFull
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import kotlinx.coroutines.delay
import tv.plurx.app.ui.theme.VideoChrome
import tv.plurx.app.ui.theme.ViewerColors

/*
 * Playback info's containers (docs/clients/PLAYBACK-INFO-DESIGN.md §3 and
 * §3.1): a bottom sheet on a phone in portrait, a 364 dp side sheet in short
 * landscape, and a trailing panel at 40% of the screen on Google TV. Every
 * container draws the same [PlaybackInfo]; only the container and the way
 * between pages differ.
 */

internal enum class InfoSurface { Sheet, SideSheet, Television }

@Composable
internal fun rememberInfoSurface(): InfoSurface {
    val configuration = LocalConfiguration.current
    return when {
        configuration.uiMode and Configuration.UI_MODE_TYPE_MASK == Configuration.UI_MODE_TYPE_TELEVISION -> InfoSurface.Television
        configuration.screenWidthDp > configuration.screenHeightDp -> InfoSurface.SideSheet
        else -> InfoSurface.Sheet
    }
}

/** The phone sheet's share of the screen, below the refitted picture. */
internal const val InfoSheetFraction = 0.70f
internal val InfoSideSheetWidth = 364.dp
internal const val InfoTvPanelFraction = 0.40f

/**
 * The room the picture gives up while the panel is open, so the sheet leaves
 * it clear. The picture refits into what remains and keeps its aspect ratio;
 * the player, its quality and its position are untouched (design §1, rule 6).
 * The television panel lies over the trailing 40% and refits nothing.
 */
@Composable
internal fun playbackInfoPictureInsets(open: Boolean, surface: InfoSurface = rememberInfoSurface()): PaddingValues {
    if (!open) return PaddingValues()
    val configuration = LocalConfiguration.current
    return when (surface) {
        InfoSurface.Sheet -> PaddingValues(bottom = (configuration.screenHeightDp * InfoSheetFraction).dp)
        InfoSurface.SideSheet -> PaddingValues(end = InfoSideSheetWidth)
        InfoSurface.Television -> PaddingValues()
    }
}

/**
 * Where captions may draw while the panel is open: on a television they move
 * into the visible 60%, so the panel never covers them (design §3.1).
 */
@Composable
internal fun playbackInfoCaptionInsets(open: Boolean, surface: InfoSurface = rememberInfoSurface()): PaddingValues {
    if (!open || surface != InfoSurface.Television) return PaddingValues()
    return PaddingValues(end = (LocalConfiguration.current.screenWidthDp * InfoTvPanelFraction).dp)
}

/** Reduce Motion, as Android spells it: animator duration scale off. */
@Composable
internal fun animationsReduced(): Boolean {
    val context = LocalContext.current
    return remember(context) {
        Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
}

// ---------------------------------------------------------------------------
// Look (design §3.1): three type levels, two weights, tabular figures,
// the 4-pt spacing scale and colours by role from the player chrome palette.

internal data class InfoType(val title: TextStyle, val body: TextStyle, val secondary: TextStyle, val label: TextStyle)

@Composable
private fun infoType(tv: Boolean): InfoType {
    val tabular = "tnum"
    return if (tv) {
        // Android TV: about 28 px body at 1080p (14 sp at the 960×540 dp canvas),
        // row labels at the secondary size so three columns fit the panel.
        val body = TextStyle(fontSize = 14.sp, lineHeight = 19.sp, fontFeatureSettings = tabular)
        InfoType(
            title = body.copy(fontSize = 19.sp, lineHeight = 24.sp, fontWeight = FontWeight.SemiBold),
            body = body,
            secondary = body.copy(fontSize = 12.sp, lineHeight = 16.sp),
            label = body.copy(fontSize = 12.sp, lineHeight = 16.sp),
        )
    } else {
        val type = MaterialTheme.typography
        val body = type.bodyLarge.copy(fontFeatureSettings = tabular)
        InfoType(
            title = type.titleLarge.copy(fontWeight = FontWeight.SemiBold, fontFeatureSettings = tabular),
            body = body,
            secondary = type.bodySmall.copy(fontFeatureSettings = tabular),
            label = body,
        )
    }
}

internal fun InfoTone.color(colors: ViewerColors): Color = when (this) {
    InfoTone.Plain -> colors.text
    InfoTone.Muted -> colors.muted
    InfoTone.Changed, InfoTone.Info -> colors.info
    InfoTone.Ok -> colors.good
    InfoTone.Warn -> colors.warning
    InfoTone.Bad -> colors.bad
}

internal fun InfoGlyph.icon(): ImageVector = when (this) {
    InfoGlyph.Play -> Icons.Filled.PlayArrow
    InfoGlyph.Pause -> Icons.Filled.Pause
    InfoGlyph.Clock -> Icons.Filled.AccessTime
    InfoGlyph.Warning -> Icons.Filled.Warning
    InfoGlyph.Check -> Icons.Filled.CheckCircle
    InfoGlyph.Swap -> Icons.Filled.SwapHoriz
    InfoGlyph.Download -> Icons.Filled.DownloadForOffline
    InfoGlyph.Error -> Icons.Filled.Error
}

/** The focused row's fill: 87% white, under the 90% limit beside video; the same in both palettes. */
private val FocusFill = Color(0xFFDCDFE6)
private val FocusInk = Color(0xFF0E0F13)
private val FocusInkSecondary = Color(0xFF3B4254)
private val FocusInkChanged = Color(0xFF17408A)

/** What TalkBack says for a value: "3840 by 2160". */
internal fun spoken(text: String): String = text.replace("×", " by ").replace(" → ", " to ")

// ---------------------------------------------------------------------------
// The host.

/**
 * The open panel, in the container [surface] calls for. [stripPinned] and
 * [onToggleStrip] drive the television's Stats strip row; [onPin] is the
 * phone header's pin button. Back is the player's (`close_info` in the input
 * contract): it closes from any depth. [onClose] is the on-screen close.
 */
@Composable
internal fun PlaybackInfoHost(
    info: PlaybackInfo,
    navigator: PlaybackInfoNavigator,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    surface: InfoSurface = rememberInfoSurface(),
    stripPinned: Boolean = false,
    onToggleStrip: (() -> Unit)? = null,
    onPin: (() -> Unit)? = null,
    onVisit: (InfoPage) -> Unit = {},
) {
    val colors = VideoChrome
    val reduced = animationsReduced()
    val appear = remember { MutableTransitionState(false).apply { targetState = true } }
    LaunchedEffect(info.topics) { navigator.reconcile(info.topics) }
    // Only a page the viewer moved to is a visit: the page the panel opens on,
    // or a fallback when a page's readings went, stores nothing (§3).
    LaunchedEffect(navigator.visit) { navigator.visit?.let { onVisit(it.page) } }
    val share = if (surface == InfoSurface.Television) null else rememberShareReport(info)
    // Taps on the panel are the panel's: the picture's tap-to-close sits under it.
    val swallow = Modifier.clickable(interactionSource = remember { MutableInteractionSource() }, indication = null, onClick = {})
    Box(modifier.fillMaxSize()) {
        when (surface) {
            InfoSurface.Sheet -> AnimatedVisibility(
                appear,
                Modifier.align(Alignment.BottomCenter),
                enter = if (reduced) fadeIn(tween(250)) else slideInVertically(tween(250)) { it } + fadeIn(tween(250)),
            ) {
                var dragged by remember { mutableStateOf(0f) }
                val density = LocalDensity.current
                Column(
                    Modifier.fillMaxWidth().fillMaxHeight(InfoSheetFraction)
                        .background(colors.background, RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp))
                        .then(swallow)
                        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal)),
                ) {
                    // Grabber and header take the swipe down that closes the sheet.
                    Column(
                        Modifier.draggable(
                            rememberDraggableState { delta -> dragged = (dragged + delta).coerceAtLeast(0f) },
                            Orientation.Vertical,
                            onDragStopped = {
                                if (dragged > with(density) { 72.dp.toPx() }) onClose()
                                dragged = 0f
                            },
                        ),
                    ) {
                        Box(
                            Modifier.padding(top = 8.dp).align(Alignment.CenterHorizontally).size(36.dp, 4.dp)
                                .background(colors.outline, RoundedCornerShape(2.dp)),
                        )
                        PhoneHeader(info, navigator, onClose, onPin)
                    }
                    PhoneBody(info, navigator, share, Modifier.weight(1f))
                }
            }
            InfoSurface.SideSheet -> AnimatedVisibility(
                appear,
                Modifier.align(Alignment.CenterEnd),
                enter = if (reduced) fadeIn(tween(250)) else slideInHorizontally(tween(250)) { it } + fadeIn(tween(250)),
            ) {
                Column(
                    Modifier.width(InfoSideSheetWidth).fillMaxHeight().background(colors.background).then(swallow)
                        .drawWithContent {
                            drawContent()
                            drawLine(colors.outline, Offset(0f, 0f), Offset(0f, size.height), 1.dp.toPx())
                        }
                        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical + WindowInsetsSides.End)),
                ) {
                    PhoneHeader(info, navigator, onClose, onPin)
                    PhoneBody(info, navigator, share, Modifier.weight(1f))
                }
            }
            InfoSurface.Television -> AnimatedVisibility(
                appear,
                Modifier.align(Alignment.CenterEnd),
                enter = if (reduced) fadeIn(tween(250)) else slideInHorizontally(tween(250)) { it } + fadeIn(tween(250)),
            ) {
                TelevisionPanel(info, navigator, stripPinned, onToggleStrip)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Phones.

/** Share report (phones only): the plain-text report through the system share sheet. */
@Composable
private fun rememberShareReport(info: PlaybackInfo): () -> Unit {
    val context = LocalContext.current
    return {
        val send = Intent(Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(Intent.EXTRA_SUBJECT, "Playback info · ${info.title}")
            putExtra(Intent.EXTRA_TEXT, info.report)
        }
        context.startActivity(Intent.createChooser(send, "Share report").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }
}

/**
 * The phone sheet's content alone, for a host that brings its own bottom
 * sheet (Live TV's browse page uses Material's, with its scrim and drag).
 */
@Composable
internal fun PlaybackInfoSheetContent(
    info: PlaybackInfo,
    navigator: PlaybackInfoNavigator,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    onPin: (() -> Unit)? = null,
) {
    LaunchedEffect(info.topics) { navigator.reconcile(info.topics) }
    Column(modifier.fillMaxWidth().fillMaxHeight(InfoSheetFraction)) {
        PhoneHeader(info, navigator, onClose, onPin)
        PhoneBody(info, navigator, rememberShareReport(info), Modifier.weight(1f))
    }
}

@Composable
private fun PhoneHeader(info: PlaybackInfo, navigator: PlaybackInfoNavigator, onClose: () -> Unit, onPin: (() -> Unit)?) {
    val colors = VideoChrome
    val type = infoType(false)
    val overview = navigator.page == InfoPage.Overview
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(start = if (overview) 16.dp else 4.dp, end = 4.dp, top = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (!overview) {
            IconTarget(Icons.AutoMirrored.Filled.KeyboardArrowLeft, "Back to Overview", colors.text) { navigator.backToOverview() }
        }
        Text(
            if (overview) "Playback info" else navigator.page.label,
            style = type.body, fontWeight = FontWeight.SemiBold, color = colors.text,
            modifier = Modifier.weight(1f).semantics { heading() },
        )
        if (overview && onPin != null) IconTarget(Icons.Filled.PushPin, "Pin stats strip", colors.text, onClick = onPin)
        IconTarget(Icons.Filled.Close, "Close playback info", colors.text, onClick = onClose)
    }
}

/** A 48 dp target with a 24 dp glyph (reference §2). */
@Composable
private fun IconTarget(icon: ImageVector, label: String, tint: Color, glyph: Dp = 24.dp, onClick: () -> Unit) {
    Box(
        Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp).clickable(onClick = onClick).semantics {
            contentDescription = label
            role = Role.Button
        },
        contentAlignment = Alignment.Center,
    ) { Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(glyph)) }
}

@Composable
private fun PhoneBody(info: PlaybackInfo, navigator: PlaybackInfoNavigator, share: (() -> Unit)?, modifier: Modifier) {
    val page = info.page(navigator.page) ?: info.pages.first()
    val scroll = rememberScrollState()
    LaunchedEffect(page.page) { scroll.scrollTo(0) }
    Column(
        modifier.fillMaxWidth().scrollIndicator(scroll, VideoChrome.muted).verticalScroll(scroll)
            .padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 16.dp),
        verticalArrangement = Arrangement.spacedBy(24.dp),
    ) {
        if (page.page == InfoPage.Overview) {
            OverviewHeader(info, tv = false)
            OverviewTopics(info, navigator, tv = false, stripPinned = false, onToggleStrip = null)
        } else {
            if (page.page == InfoPage.Diagnostics && share != null) ShareReport(share)
            page.groups.forEach { InfoGroupBlock(it, tv = false) }
        }
    }
}

/**
 * A visible scroll indicator while a sheet's rows continue below or above
 * (design §3.1): one scrolling body per sheet, and the indicator says so.
 */
private fun Modifier.scrollIndicator(scroll: ScrollState, color: Color): Modifier = drawWithContent {
    drawContent()
    val max = scroll.maxValue
    if (max <= 0 || max == Int.MAX_VALUE) return@drawWithContent
    val viewport = size.height
    val content = viewport + max
    val thumb = (viewport * viewport / content).coerceAtLeast(24.dp.toPx())
    val top = (viewport - thumb) * (scroll.value.toFloat() / max)
    drawRoundRect(
        color.copy(alpha = 0.7f),
        topLeft = Offset(size.width - 4.dp.toPx(), top),
        size = Size(3.dp.toPx(), thumb),
        cornerRadius = androidx.compose.ui.geometry.CornerRadius(1.5.dp.toPx()),
    )
}

@Composable
private fun ShareReport(onShare: () -> Unit) {
    val colors = VideoChrome
    Row(
        Modifier.heightIn(min = 48.dp).border(1.dp, colors.outline, RoundedCornerShape(8.dp)).clickable(onClick = onShare)
            .padding(horizontal = 16.dp).semantics(mergeDescendants = true) { role = Role.Button },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.Filled.IosShare, contentDescription = null, tint = colors.text, modifier = Modifier.size(20.dp))
        Text("Share report", style = infoType(false).body, fontWeight = FontWeight.SemiBold, color = colors.text)
    }
}

// ---------------------------------------------------------------------------
// Overview, shared by both surfaces.

@Composable
private fun OverviewHeader(info: PlaybackInfo, tv: Boolean) {
    val colors = VideoChrome
    val type = infoType(tv)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.semantics(mergeDescendants = true) {},
        ) {
            StatusWord(info.state, type.secondary, colors)
            Text("· ${info.title}", style = type.secondary, color = colors.muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.clearAndSetSemantics {
                contentDescription = listOfNotNull(info.method.word, info.reason).joinToString(". ")
                heading()
            },
        ) {
            Icon(info.method.glyph.icon(), contentDescription = null, tint = info.method.tone.color(colors), modifier = Modifier.size(if (tv) 20.dp else 22.dp))
            Text(info.method.word, style = type.title, color = colors.text)
        }
        info.reason?.let {
            Text(it, style = type.body, color = colors.muted, modifier = Modifier.padding(top = 4.dp).clearAndSetSemantics {})
        }
    }
}

@Composable
private fun StatusWord(status: InfoStatus, style: TextStyle, colors: ViewerColors, modifier: Modifier = Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Icon(status.glyph.icon(), contentDescription = null, tint = status.tone.color(colors), modifier = Modifier.size(14.dp))
        Text(status.word, style = style, fontWeight = FontWeight.SemiBold, color = status.tone.color(colors))
    }
}

@Composable
private fun OverviewTopics(
    info: PlaybackInfo,
    navigator: PlaybackInfoNavigator,
    tv: Boolean,
    stripPinned: Boolean,
    onToggleStrip: (() -> Unit)?,
    focus: Map<InfoPage, FocusRequester> = emptyMap(),
    firstFocus: FocusRequester? = null,
) {
    val colors = VideoChrome
    val topics = info.page(InfoPage.Overview)?.groups?.firstOrNull()?.lines.orEmpty().filterIsInstance<InfoLine.Topic>()
    Column {
        topics.forEachIndexed { index, topic ->
            val requester = if (topic.page == navigator.returnTopic && topic.title != "Subtitles") focus[topic.page] else null
            TopicRow(
                topic, tv, colors,
                focusRequester = requester ?: if (index == 0) firstFocus else null,
                onOpen = if (topic.opens) ({ navigator.open(topic.page) }) else null,
            )
        }
        if (tv && onToggleStrip != null) {
            ToggleRow("Stats strip", stripPinned, colors, onToggleStrip)
        }
    }
}

@Composable
private fun TopicRow(
    topic: InfoLine.Topic,
    tv: Boolean,
    colors: ViewerColors,
    focusRequester: FocusRequester?,
    /** Null when the topic's page is absent: no chevron, nothing to open (§4). */
    onOpen: (() -> Unit)?,
) {
    val type = infoType(tv)
    var focused by remember { mutableStateOf(false) }
    val phrase = buildList {
        add(topic.title)
        topic.status?.let { add(it.word) }
        topic.reading?.let { add(spoken(it)) }
        if (topic.previous != null) add("changed from ${spoken(topic.previous)}")
        else topic.second?.let { add(spoken(it)) }
    }.joinToString(", ")
    val ink = if (focused) FocusInk else colors.text
    val inkSecondary = if (focused) FocusInkSecondary else colors.muted
    Column(Modifier.fillMaxWidth()) {
        // A hairline above every topic row, the first included: it parts the
        // reason sentence from the topics (design §2.1). A focused row's fill
        // replaces it.
        if (!focused) HorizontalHairline(colors.outline)
        Row(
            Modifier.fillMaxWidth()
                .then(if (focusRequester != null) Modifier.focusRequester(focusRequester) else Modifier)
                .tvRowFocus(tv, focused) { focused = it }
                // A television row that opens nothing stays a focus stop, so
                // focus can still land on Overview's first row.
                .then(if (onOpen != null) Modifier.clickable(onClick = onOpen) else if (tv) Modifier.focusable() else Modifier)
                // 48 dp is a touch target; a television row is a focus stop and
                // keeps the rendering's density so Stats strip fits on Overview.
                .heightIn(min = if (tv) 0.dp else 48.dp)
                .padding(vertical = if (tv) 6.dp else 8.dp)
                .clearAndSetSemantics {
                    contentDescription = phrase
                    if (onOpen != null) role = Role.Button
                },
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(if (tv) 2.dp else 4.dp)) {
                Text(topic.title, style = type.body, fontWeight = if (topic.reading == null && topic.second == null) FontWeight.Normal else FontWeight.SemiBold, color = ink)
                topic.reading?.let { reading ->
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        topic.status?.let { Icon(it.glyph.icon(), null, tint = if (focused) FocusInk else it.tone.color(colors), modifier = Modifier.size(14.dp)) }
                        Text(reading, style = type.secondary, color = if (topic.status != null && !focused) topic.status.tone.color(colors) else inkSecondary)
                    }
                }
                topic.second?.let {
                    Text(it, style = type.secondary, color = if (focused) FocusInkChanged else colors.info)
                }
            }
            if (onOpen != null) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = inkSecondary, modifier = Modifier.size(20.dp))
        }
    }
}

@Composable
private fun ToggleRow(label: String, on: Boolean, colors: ViewerColors, onToggle: () -> Unit) {
    val type = infoType(true)
    var focused by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth()) {
        if (!focused) HorizontalHairline(colors.outline)
        Row(
            Modifier.fillMaxWidth().tvRowFocus(true, focused) { focused = it }.clickable(onClick = onToggle)
                .padding(vertical = 8.dp)
                .clearAndSetSemantics {
                    contentDescription = label
                    stateDescription = if (on) "On" else "Off"
                    role = Role.Switch
                },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(label, style = type.body, color = if (focused) FocusInk else colors.text, modifier = Modifier.weight(1f))
            Text(if (on) "On" else "Off", style = type.body, color = if (focused) FocusInkSecondary else colors.muted)
        }
    }
}

/**
 * Television row focus (Marquee §5, design §3.1): white fill, 1.05 scale and
 * a drop shadow, plus the ring on Google TV. Phones draw nothing extra.
 */
private fun Modifier.tvRowFocus(tv: Boolean, focused: Boolean, onFocus: (Boolean) -> Unit): Modifier {
    if (!tv) return this
    val shape = RoundedCornerShape(12.dp)
    return this
        .onFocusChanged { onFocus(it.isFocused) }
        .zIndex(if (focused) 1f else 0f)
        .scale(if (focused) 1.05f else 1f)
        .then(
            if (focused) Modifier.shadow(16.dp, shape).background(FocusFill, shape).border(2.dp, Color.White, shape).padding(horizontal = 12.dp)
            else Modifier.padding(horizontal = 0.dp),
        )
}

@Composable
private fun HorizontalHairline(color: Color) {
    Box(Modifier.fillMaxWidth().padding(0.dp).drawWithContent {
        drawLine(color, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx())
    }.heightIn(min = 1.dp))
}

// ---------------------------------------------------------------------------
// Groups and rows.

@Composable
private fun InfoGroupBlock(group: InfoGroup, tv: Boolean, lines: List<InfoLine> = group.lines, title: String? = group.title, showFoot: Boolean = true) {
    val colors = VideoChrome
    val type = infoType(tv)
    Column(Modifier.fillMaxWidth()) {
        title?.let {
            Text(
                it.uppercase(), style = type.secondary, fontWeight = FontWeight.SemiBold, color = colors.muted,
                letterSpacing = 0.5.sp, modifier = Modifier.padding(bottom = 8.dp).semantics { heading() },
            )
        }
        val compare = lines.any { it is InfoLine.Compare } || group.columns.isNotEmpty()
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val fontScale = LocalDensity.current.fontScale
            // Stack rather than clip: accessibility text sizes, or too narrow a column.
            val columns = group.columns.size.coerceAtLeast(1)
            val stack = compare && (fontScale >= 1.3f || (maxWidth - 104.dp) / columns < 88.dp)
            Column(Modifier.fillMaxWidth()) {
                if (compare && group.columns.isNotEmpty() && !stack) {
                    Row(Modifier.fillMaxWidth().padding(bottom = 8.dp).clearAndSetSemantics {}) {
                        Spacer(Modifier.width(labelWidth(tv)))
                        group.columns.forEach { heading ->
                            Text(heading.uppercase(), style = type.secondary, fontWeight = FontWeight.SemiBold, color = colors.muted, letterSpacing = 0.5.sp, modifier = Modifier.weight(1f))
                        }
                    }
                }
                lines.forEach { line ->
                    HorizontalHairline(colors.outline)
                    when (line) {
                        is InfoLine.Compare -> CompareRow(line, group.columns, stack, tv, colors)
                        is InfoLine.Pair -> if (compare && group.columns.size == 1 && line.note == null) {
                            CompareRow(InfoLine.Compare(line.label, line.value, null, false), group.columns, stack, tv, colors)
                        } else PairRow(line, tv, colors)
                        is InfoLine.Statement -> StatementRow(line, tv, colors)
                        is InfoLine.Topic -> Unit
                    }
                }
            }
        }
        if (showFoot) {
            group.provenance?.let { Text(it, style = type.secondary, color = colors.muted, modifier = Modifier.padding(top = 8.dp)) }
            group.note?.let { Text(it, style = type.secondary, color = colors.muted, modifier = Modifier.padding(top = 4.dp)) }
        }
    }
}

private fun labelWidth(tv: Boolean): Dp = if (tv) 64.dp else 100.dp

/** Television rows are read from across the room, not touched: half the phone's row padding (design §3.1 density). */
private fun rowPadding(tv: Boolean) = if (tv) 4.dp else 8.dp

@Composable
private fun CompareRow(line: InfoLine.Compare, columns: List<String>, stack: Boolean, tv: Boolean, colors: ViewerColors) {
    val type = infoType(tv)
    val sentHeading = columns.getOrNull(1)
    val phrase = buildList {
        add(line.label)
        line.source?.let { add("${columns.firstOrNull()?.lowercase() ?: "source"} ${spoken(it)}") }
        line.sent?.let { add("${sentHeading?.lowercase() ?: "sent"} ${spoken(it)}") }
        if (line.changed) add("changed")
    }.joinToString(", ")
    val sentColor = when {
        line.changed -> colors.info
        else -> colors.muted
    }
    val sentText = line.sent?.let { if (line.changed) "→ $it" else it }
    val modifier = Modifier.fillMaxWidth().padding(vertical = rowPadding(tv)).clearAndSetSemantics { contentDescription = phrase }
    if (stack) {
        Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(line.label, style = type.label, color = colors.muted)
            line.source?.let { Text("${columns.firstOrNull() ?: "Source"}  $it", style = type.body, color = colors.text) }
            if (sentText != null && sentHeading != null) Text("$sentHeading  $sentText", style = type.body, color = sentColor)
        }
    } else {
        // Cells share a baseline: the arrow's glyph would otherwise push the
        // sent value below the source value beside it.
        Row(modifier) {
            Text(line.label, style = type.label, color = colors.muted, modifier = Modifier.width(labelWidth(tv)).alignByBaseline())
            Text(line.source.orEmpty(), style = type.body, color = colors.text, modifier = Modifier.weight(1f).padding(end = 8.dp).alignByBaseline())
            if (columns.size > 1) Text(sentText.orEmpty(), style = type.body, color = sentColor, modifier = Modifier.weight(1f).alignByBaseline())
        }
    }
}

@Composable
private fun PairRow(line: InfoLine.Pair, tv: Boolean, colors: ViewerColors) {
    val type = infoType(tv)
    Row(
        Modifier.fillMaxWidth().padding(vertical = rowPadding(tv)).semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalAlignment = Alignment.Top,
    ) {
        // The label keeps its own width; the value takes the rest and ends at the edge.
        Text(line.label, style = type.label, color = colors.muted, modifier = Modifier.widthIn(max = 200.dp))
        Column(Modifier.weight(1f), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            if (line.status != null) {
                StatusWord(line.status.copy(word = line.value), type.body, colors)
            } else {
                Text(line.value, style = type.body, color = colors.text, textAlign = TextAlign.End)
            }
            line.note?.let { Text(it, style = type.secondary, color = colors.muted, textAlign = TextAlign.End) }
        }
    }
}

@Composable
private fun StatementRow(line: InfoLine.Statement, tv: Boolean, colors: ViewerColors) {
    val type = infoType(tv)
    Row(
        Modifier.fillMaxWidth().padding(vertical = rowPadding(tv)).semantics(mergeDescendants = true) {},
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        line.status?.let { Icon(it.glyph.icon(), contentDescription = it.word, tint = it.tone.color(colors), modifier = Modifier.size(16.dp)) }
        Text(line.text, style = type.body, color = line.status?.tone?.color(colors) ?: colors.text)
    }
}

// ---------------------------------------------------------------------------
// Google TV.

/** A slice of a group that fits one television page; [part] names it for TalkBack. */
private data class TvChunk(val group: InfoGroup, val lines: List<InfoLine>, val part: Int, val parts: Int, val first: Boolean, val last: Boolean)

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun TelevisionPanel(info: PlaybackInfo, navigator: PlaybackInfoNavigator, stripPinned: Boolean, onToggleStrip: (() -> Unit)?) {
    val colors = VideoChrome
    val type = infoType(true)
    val configuration = LocalConfiguration.current
    val topicFocus = remember { mutableStateMapOf<InfoPage, FocusRequester>() }
    InfoPage.entries.forEach { page -> if (page !in topicFocus) topicFocus[page] = FocusRequester() }
    val firstRow = remember { FocusRequester() }
    val firstGroup = remember { FocusRequester() }
    val lastGroup = remember { FocusRequester() }
    var chunkCount by remember { mutableIntStateOf(0) }
    var subPages by remember { mutableIntStateOf(1) }
    var focusLast by remember { mutableStateOf(false) }
    // Which group of a topic page takes focus on entry. The group requests it
    // itself once composed: the page's groups are composed during layout, so a
    // request from here could run before the group's requester is attached.
    var groupEntry by remember { mutableStateOf<TvGroupEntry?>(null) }
    // Bumped when the panel loses focus because the focused row or group left
    // (a new session clears the Server group, a topic row goes): focus enters
    // the page again rather than being left nowhere.
    var refocus by remember { mutableIntStateOf(0) }
    var panelFocused by remember { mutableStateOf(false) }
    val page = info.page(navigator.page) ?: info.pages.first()
    val index = info.pages.indexOf(page) + 1
    val sub = navigator.subPage(page.page).coerceAtMost((subPages - 1).coerceAtLeast(0))

    LaunchedEffect(page.page, sub, refocus) {
        // Focus lands on the first Overview row, or back on the topic just left;
        // on a topic page, on its first group (or its last, after paging up).
        delay(16)
        when {
            page.page == InfoPage.Overview -> {
                // requestFocus on a requester no row carries does not throw: it
                // returns false (Compose UI 1.11). The topic's row may be gone,
                // or the topic was opened through another row (Subtitles).
                val back = navigator.returnTopic?.let { topicFocus[it] }
                if (back?.requestFocus(FocusDirection.Enter) != true) firstRow.requestFocus(FocusDirection.Enter)
            }
            else -> groupEntry = TvGroupEntry((groupEntry?.token ?: 0) + 1, last = focusLast)
        }
        focusLast = false
    }

    Column(
        Modifier.width((configuration.screenWidthDp * InfoTvPanelFraction).dp).fillMaxHeight()
            .background(colors.background)
            .drawWithContent {
                drawContent()
                drawLine(colors.outline, Offset(0f, 0f), Offset(0f, size.height), 1.dp.toPx())
            }
            // Android TV safe area: 27 dp top and bottom, 48 dp at the side, and
            // 14 dp more inside it: the room a focused row grows into (design §3.1).
            .padding(start = 20.dp, top = 27.dp, end = 48.dp + 14.dp, bottom = 27.dp)
            .onFocusChanged {
                if (panelFocused && !it.hasFocus) refocus += 1
                panelFocused = it.hasFocus
            }
            // The player routes every arrow in the Info state to the focus
            // engine (input contract, `menu_focus`); no key is decoded here.
            // A move the engine would take out of the panel turns a page
            // instead: Left and Right step through the topics, never wrapping
            // and doing nothing on Overview; past the last group Down turns to
            // the next page of the same topic, and Up back. Pages never scroll.
            .focusProperties {
                onExit = {
                    if (page.page != InfoPage.Overview) when (requestedFocusDirection) {
                        FocusDirection.Left -> navigator.step(-1, info.topics)
                        FocusDirection.Right -> navigator.step(1, info.topics)
                        FocusDirection.Down -> if (sub < subPages - 1) navigator.setSubPage(sub + 1, page.page)
                        FocusDirection.Up -> if (sub > 0) {
                            focusLast = true
                            navigator.setSubPage(sub - 1, page.page)
                        }
                        else -> Unit
                    }
                    cancelFocusChange()
                }
            }
            .focusGroup(),
    ) {
        // Header: the page title and where it sits.
        if (page.page == InfoPage.Overview) {
            Text("Playback info", style = type.secondary, fontWeight = FontWeight.SemiBold, color = colors.muted, modifier = Modifier.semantics { heading() })
        } else {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(page.page.label, style = type.title, color = colors.text, modifier = Modifier.weight(1f).semantics { heading() })
                Text(
                    "$index of ${info.pages.size}" + if (subPages > 1) " · page ${sub + 1} of $subPages" else "",
                    style = type.secondary, color = colors.muted,
                )
            }
        }
        Spacer(Modifier.size(if (page.page == InfoPage.Overview) 16.dp else 8.dp))
        Box(Modifier.weight(1f).fillMaxWidth()) {
            if (page.page == InfoPage.Overview) {
                // A long reason, the Live row or a larger text size can outgrow
                // the panel: Overview then scrolls under the focus, which keeps
                // the focused row in view, and never draws under the key hints.
                Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    OverviewHeader(info, tv = true)
                    OverviewTopics(info, navigator, tv = true, stripPinned = stripPinned, onToggleStrip = onToggleStrip, focus = topicFocus, firstFocus = firstRow)
                }
            } else {
                TvPagedGroups(
                    page = page, sub = sub,
                    onPages = { subPages = it },
                    onChunks = { chunkCount = it },
                    firstGroup = firstGroup, lastGroup = lastGroup,
                    entry = groupEntry,
                )
            }
        }
        Spacer(Modifier.size(16.dp))
        // The remote's keys, in words.
        Row(horizontalArrangement = Arrangement.spacedBy(24.dp), modifier = Modifier.clearAndSetSemantics {}) {
            if (page.page == InfoPage.Overview) {
                KeyHint("▲▼", "Move", type, colors); KeyHint("Select", "Open", type, colors)
            } else {
                KeyHint("◀▶", "Topic", type, colors); KeyHint("▲▼", "Section", type, colors)
            }
            KeyHint("Back", "Close", type, colors)
        }
    }
}

@Composable
private fun KeyHint(key: String, action: String, type: InfoType, colors: ViewerColors) {
    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(key, style = type.secondary, fontWeight = FontWeight.SemiBold, color = colors.text)
        Text(action, style = type.secondary, color = colors.muted)
    }
}

/**
 * Lays a topic's groups out as whole-group pages (design §3): each group is
 * measured once, packed onto pages that fit the panel, and a group taller than
 * a page splits at a row boundary, each part keeping the group's name. Only
 * the current page is placed, so only it can take focus.
 */
@Composable
private fun TvPagedGroups(
    page: InfoPageContent,
    sub: Int,
    onPages: (Int) -> Unit,
    onChunks: (Int) -> Unit,
    firstGroup: FocusRequester,
    lastGroup: FocusRequester,
    entry: TvGroupEntry?,
) {
    // Each group already carries 8 dp of focus padding above and below.
    val gap = 8.dp
    SubcomposeLayout(Modifier.fillMaxSize()) { constraints ->
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        val loose = Constraints(maxWidth = width)
        val gapPx = gap.roundToPx()
        // Measure every group's head (title, columns) and every row on its own.
        val chunks = mutableListOf<List<TvChunk>>()
        var current = mutableListOf<TvChunk>()
        var used = 0
        page.groups.forEachIndexed { g, group ->
            val headHeight = subcompose("head-$g") { InfoGroupBlock(group, tv = true, lines = emptyList(), showFoot = true) }
                .maxOfOrNull { it.measure(loose).height } ?: 0
            // A row's height is its block's height less the block's own frame
            // (a comparison group's column headings), so headings count once.
            val frameHeight = subcompose("frame-$g") { InfoGroupBlock(group, tv = true, lines = emptyList(), title = null, showFoot = false) }
                .maxOfOrNull { it.measure(loose).height } ?: 0
            val rowHeights = group.lines.mapIndexed { r, line ->
                (subcompose("row-$g-$r") { InfoGroupBlock(group, tv = true, lines = listOf(line), title = null, showFoot = false) }
                    .maxOfOrNull { it.measure(loose).height } ?: 0) - frameHeight
            }
            // TvGroupFocus pads 8 dp above and below.
            val padding = 16.dp.roundToPx()
            val whole = (subcompose("whole-$g") { InfoGroupBlock(group, tv = true) }.maxOfOrNull { it.measure(loose).height } ?: 0) + padding
            val pieces = mutableListOf<List<InfoLine>>()
            if (whole <= height) pieces += group.lines else {
                var piece = mutableListOf<InfoLine>()
                var pieceHeight = headHeight + padding
                group.lines.forEachIndexed { r, line ->
                    if (piece.isNotEmpty() && pieceHeight + rowHeights[r] > height) {
                        pieces += piece
                        piece = mutableListOf()
                        pieceHeight = headHeight + padding
                    }
                    piece += line
                    pieceHeight += rowHeights[r]
                }
                if (piece.isNotEmpty()) pieces += piece
            }
            pieces.forEachIndexed { p, lines ->
                val chunkHeight = headHeight + padding + lines.sumOf { line -> rowHeights[group.lines.indexOf(line)] }
                if (current.isNotEmpty() && used + gapPx + chunkHeight > height) {
                    chunks += current
                    current = mutableListOf()
                    used = 0
                }
                current += TvChunk(group, lines, p + 1, pieces.size, first = false, last = false)
                used += (if (used > 0) gapPx else 0) + chunkHeight
            }
        }
        if (current.isNotEmpty()) chunks += current
        val pages = chunks.size.coerceAtLeast(1)
        val shown = chunks.getOrNull(sub.coerceIn(0, pages - 1)).orEmpty()
        onPages(pages)
        onChunks(shown.size)
        val placeables = shown.mapIndexed { c, chunk ->
            subcompose("page-$sub-$c") {
                TvGroupFocus(
                    chunk,
                    requester = when (c) { 0 -> firstGroup; shown.lastIndex -> lastGroup; else -> null },
                    entryToken = entry?.takeIf { if (it.last) c == shown.lastIndex else c == 0 }?.token,
                )
            }.map { it.measure(loose) }
        }
        layout(width, height) {
            var y = 0
            placeables.forEach { group ->
                group.forEach { it.placeRelative(0, y) }
                y += (group.maxOfOrNull { it.height } ?: 0) + gapPx
            }
        }
    }
}

/** A request for focus to enter a topic page at its first group, or at its last after paging up. */
private data class TvGroupEntry(val token: Int, val last: Boolean)

/** One focus stop per group (Marquee §5): ring, shadow and a 1.02 scale. Rows stay readable to TalkBack. */
@Composable
private fun TvGroupFocus(chunk: TvChunk, requester: FocusRequester?, entryToken: Int?) {
    var focused by remember { mutableStateOf(false) }
    LaunchedEffect(entryToken) {
        if (entryToken != null && requester != null) {
            withFrameNanos { }
            runCatching { requester.requestFocus() }
        }
    }
    val colors = VideoChrome
    val title = chunk.group.title?.let { if (chunk.parts > 1) "$it, part ${chunk.part} of ${chunk.parts}" else it }
    val shape = RoundedCornerShape(4.dp)
    Box(
        Modifier.fillMaxWidth()
            // The ring and fill reach 12 dp past the column on each side, into
            // the room reserved for focus growth, so the rows inside stay on
            // the column the page title starts (Marquee §5).
            .layout { measurable, constraints ->
                val grow = 12.dp.roundToPx()
                val placeable = measurable.measure(
                    constraints.copy(
                        minWidth = constraints.minWidth + 2 * grow,
                        maxWidth = if (constraints.hasBoundedWidth) constraints.maxWidth + 2 * grow else constraints.maxWidth,
                    ),
                )
                layout(placeable.width - 2 * grow, placeable.height) { placeable.place(-grow, 0) }
            }
            .then(if (requester != null) Modifier.focusRequester(requester) else Modifier)
            .onFocusChanged { focused = it.isFocused }
            .focusable()
            .semantics { title?.let { contentDescription = it } }
            .zIndex(if (focused) 1f else 0f)
            .scale(if (focused) 1.02f else 1f)
            .then(
                if (focused) Modifier.shadow(16.dp, shape).background(colors.surface, shape).border(4.dp, FocusFill, shape)
                else Modifier,
            )
            .padding(horizontal = 12.dp, vertical = 8.dp),
    ) {
        InfoGroupBlock(chunk.group, tv = true, lines = chunk.lines, title = chunk.group.title?.let { if (chunk.parts > 1) "$it · ${chunk.part} of ${chunk.parts}" else it })
    }
}

// ---------------------------------------------------------------------------
// The stats strip (design §3, "Stats strip").

/**
 * The pinned one-line strip: method, player picture, device buffer, audio,
 * download rate; narrow widths drop audio and download rate first. Opaque.
 * On phones it carries Expand and Close with 48 dp targets; on Google TV it
 * takes no focus, is dim, and shifts a few dp once a minute as a cut.
 */
@Composable
internal fun PlaybackStatsStrip(
    info: PlaybackInfo,
    modifier: Modifier = Modifier,
    surface: InfoSurface = rememberInfoSurface(),
    onExpand: (() -> Unit)? = null,
    onClose: (() -> Unit)? = null,
) {
    val colors = VideoChrome
    val tv = surface == InfoSurface.Television
    val type = infoType(tv)
    var shift by remember { mutableIntStateOf(0) }
    if (tv) LaunchedEffect(Unit) {
        while (true) {
            delay(60_000)
            shift = (shift + 1) % 4
        }
    }
    val offsets = listOf(0 to 0, 4 to 2, 8 to 4, 4 to 6)
    val (dx, dy) = offsets[shift]
    val ink = if (tv) Color(0xFFDCDFE6) else colors.text
    val inkSecondary = if (tv) Color(0xFFB0B5C0) else colors.muted
    BoxWithConstraints(
        modifier
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(if (tv) PaddingValues(start = 48.dp, top = 27.dp) else PaddingValues(start = 16.dp, top = 16.dp))
            .offset(dx.dp, dy.dp)
            .then(if (tv) Modifier.focusProperties { canFocus = false } else Modifier),
    ) {
        val narrow = maxWidth < 560.dp
        val items = info.strip.filter { !(narrow && it.droppable) }
        Row(
            Modifier.background(colors.background).border(1.dp, colors.outline)
                .padding(horizontal = if (tv) 16.dp else 12.dp, vertical = if (tv) 12.dp else 0.dp)
                .semantics(mergeDescendants = true) {
                    contentDescription = "Stats strip, " + items.joinToString(", ") { item -> spoken(listOfNotNull(item.text, item.emphasis).joinToString(" ")) }
                },
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(if (tv) 24.dp else 16.dp),
        ) {
            items.forEachIndexed { i, item ->
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    item.status?.let { Icon(it.glyph.icon(), null, tint = it.tone.color(colors), modifier = Modifier.size(14.dp)) }
                    Text(item.text, style = type.secondary, fontWeight = if (i == 0) FontWeight.SemiBold else FontWeight.Normal, color = if (i == 0) ink else inkSecondary, maxLines = 1)
                    item.emphasis?.let { Text(it, style = type.secondary, fontWeight = FontWeight.SemiBold, color = ink, maxLines = 1) }
                }
            }
            if (!tv) {
                onExpand?.let { IconTarget(Icons.Filled.OpenInFull, "Expand playback info", colors.muted, glyph = 18.dp, onClick = it) }
                onClose?.let { IconTarget(Icons.Filled.Close, "Close stats strip", colors.muted, glyph = 18.dp, onClick = it) }
            }
        }
    }
}

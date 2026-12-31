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
import androidx.compose.foundation.LocalIndication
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
import androidx.compose.material.icons.filled.Info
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
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.focus.focusTarget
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
import tv.plurx.app.ui.theme.VideoChrome
import tv.plurx.app.ui.theme.ViewerColors
import kotlinx.coroutines.delay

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
    InfoGlyph.Info -> Icons.Filled.Info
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

/**
 * An Overview row as one phrase (amendment §4): "Playback health, 28.4 seconds
 * buffered, 0 interruptions, warning, frames keep dropping during playback".
 */
internal fun topicPhrase(topic: InfoLine.Topic): String = buildList {
    add(topic.title)
    topic.status?.let { add(if (it.glyph == InfoGlyph.Warning) "warning, ${it.word.replaceFirstChar(Char::lowercase)}" else it.word) }
    topic.reading?.let { add(spoken(it).replace(SpokenSeconds, "$1 seconds").replace(" · ", ", ")) }
    if (topic.previous != null) add("changed from ${spoken(topic.previous)}")
    else topic.second?.let { add(spoken(it)) }
    topic.finding?.let { add("warning, ${it.replaceFirstChar(Char::lowercase)}") }
}.joinToString(", ")

private val SpokenSeconds = Regex("""(\d) s\b""")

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

/** What Share report hands to other apps. Neither field names what is playing. */
internal fun playbackInfoShareIntent(info: PlaybackInfo): Intent = Intent(Intent.ACTION_SEND).apply {
    type = "text/plain"
    putExtra(Intent.EXTRA_SUBJECT, PLAYBACK_INFO_REPORT_HEADING)
    putExtra(Intent.EXTRA_TEXT, info.report)
}

/** Share report (phones only): the plain-text report through the system share sheet. */
@Composable
private fun rememberShareReport(info: PlaybackInfo): () -> Unit {
    val context = LocalContext.current
    return {
        context.startActivity(Intent.createChooser(playbackInfoShareIntent(info), "Share report").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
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
) {
    val colors = VideoChrome
    Column {
        overviewTopics(info).forEach { topic ->
            TopicRow(topic, tv, colors, onOpen = if (topic.opens) ({ navigator.open(topic.page) }) else null)
        }
        if (tv && onToggleStrip != null) {
            ToggleRow("Stats strip", stripPinned, colors, onToggleStrip)
        }
    }
}

private fun overviewTopics(info: PlaybackInfo): List<InfoLine.Topic> =
    info.page(InfoPage.Overview)?.groups?.firstOrNull()?.lines.orEmpty().filterIsInstance<InfoLine.Topic>()

/** An Overview row's key on a television: stable across rewraps and repaging. */
private fun topicKey(topic: InfoLine.Topic) = "topic:${topic.title}"

@Composable
private fun TopicRow(
    topic: InfoLine.Topic,
    tv: Boolean,
    colors: ViewerColors,
    /** Null when the topic's page is absent: no chevron, nothing to open (§4). */
    onOpen: (() -> Unit)?,
    tvFocus: TvItemFocus? = null,
) {
    val type = infoType(tv)
    var focused by remember { mutableStateOf(false) }
    val phrase = topicPhrase(topic)
    val ink = if (focused) FocusInk else colors.text
    val inkSecondary = if (focused) FocusInkSecondary else colors.muted
    // Raised here, among its sibling rows, so the next hairline stays under the ring.
    Column(Modifier.fillMaxWidth().zIndex(if (tv && focused) 1f else 0f)) {
        // A hairline above every topic row, the first included: it parts the
        // reason sentence from the topics (design §2.1). A focused row's fill
        // replaces it.
        if (!focused) HorizontalHairline(colors.outline)
        Row(
            Modifier.fillMaxWidth()
                .tvEntryTarget(tvFocus)
                .tvRowFocus(tv && tvFocus?.measuring != true, focused) { focused = it }
                // A television row that opens nothing stays a focus stop, so
                // focus can still land on Overview's first row.
                .then(
                    when {
                        tvFocus?.measuring == true -> Modifier
                        onOpen != null -> Modifier.clickable(interactionSource = null, indication = if (tv) null else LocalIndication.current, onClick = onOpen)
                        tv -> Modifier.focusable()
                        else -> Modifier
                    },
                )
                // 48 dp is a touch target; a television row is a focus stop and
                // keeps the rendering's density so Stats strip fits on Overview.
                .heightIn(min = if (tv) 0.dp else 48.dp)
                .padding(vertical = if (tv) 6.dp else 8.dp)
                .clearAndSetSemantics {
                    if (tvFocus?.measuring == true) return@clearAndSetSemantics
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
                // A television always lays the line out, so a row that gains or
                // loses its finding never moves the rows and pages below it.
                (topic.finding ?: topic.findingSpace.takeIf { tv })?.let {
                    val ink = if (focused) FocusInk else colors.warning
                    Row(
                        if (topic.finding == null) Modifier.alpha(0f) else Modifier,
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Icon(InfoGlyph.Warning.icon(), null, tint = ink, modifier = Modifier.size(14.dp))
                        Text(it, style = type.secondary, color = ink)
                    }
                }
            }
            if (onOpen != null) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = inkSecondary, modifier = Modifier.size(20.dp))
        }
    }
}

@Composable
private fun ToggleRow(label: String, on: Boolean, colors: ViewerColors, onToggle: () -> Unit, tvFocus: TvItemFocus? = null) {
    val type = infoType(true)
    var focused by remember { mutableStateOf(false) }
    val measuring = tvFocus?.measuring == true
    Column(Modifier.fillMaxWidth().zIndex(if (focused) 1f else 0f)) {
        if (!focused) HorizontalHairline(colors.outline)
        Row(
            Modifier.fillMaxWidth().tvEntryTarget(tvFocus)
                .tvRowFocus(!measuring, focused) { focused = it }
                .then(if (measuring) Modifier else Modifier.clickable(interactionSource = null, indication = null, onClick = onToggle))
                .padding(vertical = 8.dp)
                .clearAndSetSemantics {
                    if (measuring) return@clearAndSetSemantics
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
 * a drop shadow, plus the ring on Google TV. Phones draw nothing extra. This
 * is the whole focus cue, so a television row's `clickable` takes no
 * indication: the platform's would shade part of the fill grey.
 */
private fun Modifier.tvRowFocus(tv: Boolean, focused: Boolean, onFocus: (Boolean) -> Unit): Modifier {
    if (!tv) return this
    val shape = RoundedCornerShape(12.dp)
    return this
        .onFocusChanged { onFocus(it.isFocused) }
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
private fun InfoGroupBlock(group: InfoGroup, tv: Boolean, lines: List<InfoLine> = group.lines, title: String? = group.title, showFoot: Boolean = true, lead: InfoLine.Statement? = group.lead) {
    val colors = VideoChrome
    val type = infoType(tv)
    Column(Modifier.fillMaxWidth()) {
        lead?.let { Box(Modifier.padding(bottom = 8.dp)) { StatementRow(it, tv, colors) } }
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
        Column {
            Text(line.text, style = type.body, color = line.status?.tone?.color(colors) ?: colors.text)
            line.note?.let { Text(it, style = type.secondary, color = colors.muted) }
        }
    }
}

// ---------------------------------------------------------------------------
// Google TV.

/** A slice of a group that fits one television page; [part] names it for TalkBack. */
private data class TvChunk(val group: InfoGroup, val lines: List<InfoLine>, val part: Int, val parts: Int, val first: Boolean, val last: Boolean, val key: String = "")

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun TelevisionPanel(info: PlaybackInfo, navigator: PlaybackInfoNavigator, stripPinned: Boolean, onToggleStrip: (() -> Unit)?) {
    val colors = VideoChrome
    val type = infoType(true)
    val configuration = LocalConfiguration.current
    // Sub-page counts per page, from each page's last layout: a page's first
    // frame uses its own count, not the previous page's (header, routes).
    val subPagesOf = remember { mutableStateMapOf<InfoPage, Int>() }
    val page = info.page(navigator.page) ?: info.pages.first()
    val subPages = subPagesOf[page.page] ?: 1
    val onPages: (Int) -> Unit = { count -> if (subPagesOf[page.page] != count) subPagesOf[page.page] = count }
    val index = info.pages.indexOf(page) + 1
    // Where focus enters, as one request at a time: the first stop of a page,
    // its last (after paging up), or a stop by key. Each stop asks for focus
    // itself once composed, because a page's stops are composed during layout.
    // Only the viewer's moves post a request; losing focus posts one only once
    // the previous request has landed, so it never overrides an entry still
    // on its way (paging up must land on the last group, not the first).
    //
    // A new page (or the same page visited again) brings its own entry in the
    // same frame it is drawn: the first Overview row or the topic row just
    // left; on a topic page, its first group. An entry posted after the page
    // is drawn would show the wrong sub-page for a frame.
    val tokens = remember { intArrayOf(0) }
    val scope = (navigator.visit?.number ?: 0) to page.page
    val pageEntry = remember(scope) {
        TvEntry(
            ++tokens[0], scope,
            if (page.page == InfoPage.Overview) {
                // The topic's own row; none when the topic went or was opened
                // through another row (Subtitles), and then the first row.
                overviewTopics(info).firstOrNull { it.page == navigator.returnTopic && it.title != "Subtitles" }
                    ?.let { TvTarget.Key(topicKey(it)) } ?: TvTarget.First
            } else TvTarget.First,
        )
    }
    var requested by remember { mutableStateOf<TvEntry?>(null) }
    val entry = requested?.takeIf { it.scope == scope } ?: pageEntry
    val latestEntry by rememberUpdatedState(entry)
    // Whether the stop the entry names has taken focus. Until it has,
    // focus moving elsewhere (a stop the engine picks while the page turns,
    // the old page's stops going) is part of the turn and posts nothing:
    // otherwise two requests could take turns flipping the sub-page.
    var landedToken by remember { mutableIntStateOf(0) }
    val entryLanded = landedToken == entry.token
    var panelFocused by remember { mutableStateOf(false) }
    var lastFocusedKey by remember { mutableStateOf<String?>(null) }
    // The stops nearest the focused one, nearest first: the next stops, then
    // the earlier ones. If the focused stop goes, focus moves to the nearest
    // that remains (design §4), not to the page's first.
    var lastNear by remember { mutableStateOf<List<String>>(emptyList()) }
    // The sub-page each stop sits on, in page order, from each page's last
    // layout: a page shown again knows at once where its entry's stop is.
    val keyPagesOf = remember { mutableStateMapOf<InfoPage, Map<String, Int>>() }
    val keyPages = keyPagesOf[page.page].orEmpty()
    fun nearest(order: List<String>, key: String): List<String> {
        val at = order.indexOf(key)
        return if (at < 0) emptyList() else order.drop(at + 1) + order.take(at).reversed()
    }
    fun request(target: TvTarget) {
        requested = TvEntry(++tokens[0], scope, target)
    }
    fun landed() = landedToken == latestEntry.token
    // Where focus goes back to: the stop last focused, or its nearest.
    fun back(): TvTarget = lastFocusedKey?.let { TvTarget.Key(it, lastNear) } ?: TvTarget.First

    // An entry by key on another sub-page of this page shows that sub-page
    // in the same frame (a return to a paged Overview opens on the row's
    // page); a group a rewrap pushed to the next page is followed there.
    // Only until the entry lands: after that the viewer's own moves decide
    // (a key that moves later must not flip the page out from under them).
    val wanted = tvWantedSubPage(entry, entryLanded, keyPages)
    val sub = (wanted ?: navigator.subPage(page.page)).coerceAtMost((subPages - 1).coerceAtLeast(0))
    SideEffect { if (wanted != null && wanted != navigator.subPage(page.page)) navigator.setSubPage(wanted, page.page) }
    // A move off the edge of a page turns it: Left and Right step through the
    // topics (never wrapping, nothing on Overview), Down from the last stop
    // turns to the next sub-page and Up from the first back. Each edge stop
    // sends the move to a turn node in the panel, which turns the page; the
    // focus engine cannot, as nothing outside the panel takes focus.
    val turns = remember { TvTurns() }
    fun canStep(delta: Int) = page.page != InfoPage.Overview && info.topics.getOrNull(info.topics.indexOf(page.page) + delta) != null
    val routes = TvRoutes(
        left = if (canStep(-1)) turns.left else FocusRequester.Cancel,
        right = if (canStep(1)) turns.right else FocusRequester.Cancel,
        up = if (sub > 0) turns.up else FocusRequester.Cancel,
        down = if (sub < subPages - 1) turns.down else FocusRequester.Cancel,
    )
    // The same moves as accessibility actions on every stop, for a TalkBack
    // user who does not drive the focus engine: sub-pages that are not shown
    // are not composed, so without these they could not be reached (§3).
    // Read when the move arrives, not when the route was set: the page may
    // have turned or repaged since (TalkBack, a rewrap).
    fun turnPage(delta: Int): Boolean {
        val count = subPagesOf[page.page] ?: 1
        val to = navigator.subPage(page.page).coerceAtMost(count - 1) + delta
        if (navigator.page != page.page || to !in 0 until count) return false
        request(if (delta > 0) TvTarget.First else TvTarget.Last)
        navigator.setSubPage(to, page.page)
        return true
    }
    val actions = buildList {
        if (sub < subPages - 1) add(CustomAccessibilityAction("Next page") { turnPage(1) })
        if (sub > 0) add(CustomAccessibilityAction("Previous page") { turnPage(-1) })
        if (canStep(1)) add(CustomAccessibilityAction("Next topic") { navigator.step(1, info.topics) })
        if (canStep(-1)) add(CustomAccessibilityAction("Previous topic") { navigator.step(-1, info.topics) })
    }
    val itemFocus = TvFocusHost(
        entry, entryLanded, routes, actions,
        onFocused = { key, token ->
            if (key != lastFocusedKey) lastNear = nearest(keyPagesOf[page.page].orEmpty().keys.toList(), key)
            lastFocusedKey = key
            // Read now, not when the stop was composed: a stop composed for
            // an earlier request must not count as this one landing.
            if (token != null && token == latestEntry.token) landedToken = token
        },
        onKeyPages = { pages ->
            lastFocusedKey?.takeIf { it in pages }?.let { key ->
                val near = nearest(pages.keys.toList(), key)
                if (near != lastNear) lastNear = near
            }
            if (keyPagesOf[page.page] != pages) keyPagesOf[page.page] = pages
        },
    )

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
                // The focused stop left (a new session cleared the Server
                // group, a topic row went): enter again at the same stop, on
                // whichever sub-page it now sits, or at the page's first.
                if (panelFocused && !it.hasFocus && landed()) request(back())
                panelFocused = it.hasFocus
            }
            // The player routes every arrow in the Info state to the focus
            // engine (input contract, `menu_focus`); no key is decoded here.
            // Focus never leaves the panel for the player behind it. Pages
            // never scroll: a move off a page's edge turns it (TvRoutes).
            .focusProperties { onExit = { cancelFocusChange() } }
            .focusGroup(),
    ) {
        // Header: the page title and where it sits.
        if (page.page == InfoPage.Overview) {
            Text(
                "Playback info" + if (subPages > 1) " · page ${sub + 1} of $subPages" else "",
                style = type.secondary, fontWeight = FontWeight.SemiBold, color = colors.muted, modifier = Modifier.semantics { heading() },
            )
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
            // A turn node takes focus only from an edge stop's route, while
            // the panel holds focus: with nothing focused, a search from the
            // root never lands on one. Each turn ends with an entry request,
            // so a turn that cannot happen (the page count changed since the
            // route was set) gives focus straight back instead of parking it.
            val armed = { panelFocused }
            TvTurn(turns.left, armed) { if (!navigator.step(-1, info.topics)) request(back()) }
            TvTurn(turns.right, armed) { if (!navigator.step(1, info.topics)) request(back()) }
            TvTurn(turns.down, armed) { if (!turnPage(1)) request(back()) }
            TvTurn(turns.up, armed) { if (!turnPage(-1)) request(back()) }
            if (page.page == InfoPage.Overview) {
                // A long reason, the Live row or a larger text size can outgrow
                // the panel: Overview then pages like a topic, whole rows to a
                // page, and never draws under the key hints.
                TvPagedOverview(info, navigator, sub, stripPinned, onToggleStrip, onPages = onPages, focus = itemFocus)
            } else {
                TvPagedGroups(page = page, sub = sub, onPages = onPages, focus = itemFocus)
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
    focus: TvFocusHost,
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
            val frameHeight = subcompose("frame-$g") { InfoGroupBlock(group, tv = true, lines = emptyList(), title = null, showFoot = false, lead = null) }
                .maxOfOrNull { it.measure(loose).height } ?: 0
            val rowHeights = group.lines.mapIndexed { r, line ->
                (subcompose("row-$g-$r") { InfoGroupBlock(group, tv = true, lines = listOf(line), title = null, showFoot = false, lead = null) }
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
                current += TvChunk(group, lines, p + 1, pieces.size, first = false, last = false, key = "${page.page.id}/${group.title ?: "group-$g"}#${p + 1}")
                used += (if (used > 0) gapPx else 0) + chunkHeight
            }
        }
        if (current.isNotEmpty()) chunks += current
        val pages = chunks.size.coerceAtLeast(1)
        onPages(pages)
        val keyPages = chunks.flatMapIndexed { n, list -> list.map { it.key to n } }.toMap()
        focus.onKeyPages(keyPages)
        // The entry's stop decides the sub-page while the entry is on its way,
        // including on a page's first layout.
        val shown = chunks.getOrNull((focus.wanted(keyPages) ?: sub).coerceIn(0, pages - 1)).orEmpty()
        val target = focus.resolve(shown.map { it.key }, keyPages)
        // Keyed by the group, not its position, so a group that stays on the
        // page keeps its node, and its focus, when a value rewraps.
        val placeables = shown.mapIndexed { c, chunk ->
            subcompose("show-${chunk.key}") {
                TvGroupFocus(chunk, focus.item(chunk.key, entered = chunk.key == target, first = c == 0, last = c == shown.lastIndex))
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

/** Where focus enters a television page: its first stop, its last, or a stop by key. */
private sealed interface TvTarget {
    data object First : TvTarget
    data object Last : TvTarget
    /** A stop by key, or failing that the first of `near` that remains. */
    data class Key(val key: String, val near: List<String> = emptyList()) : TvTarget {
        val candidates: List<String> get() = listOf(key) + near
    }
}

/** One request for focus to enter, made for one visit to one page; a new token is a new request. */
private data class TvEntry(val token: Int, val scope: Pair<Int, InfoPage>, val target: TvTarget)

/** The sub-page an entry by key still on its way must show, or null. */
private fun tvWantedSubPage(entry: TvEntry, landed: Boolean, keyPages: Map<String, Int>): Int? =
    if (landed) null else (entry.target as? TvTarget.Key)?.candidates?.firstNotNullOfOrNull { keyPages[it] }

/** What a paged television layout needs to place focus. */
private class TvFocusHost(
    val entry: TvEntry,
    /** The entry has landed: no stop takes it again, whatever the layout does. */
    val landed: Boolean,
    val routes: TvRoutes,
    val actions: List<CustomAccessibilityAction>,
    /** A stop took focus; `token` is the request it was composed to take, if any. */
    val onFocused: (key: String, token: Int?) -> Unit,
    val onKeyPages: (Map<String, Int>) -> Unit,
) {
    /**
     * The stop on this sub-page that takes the entry, or null: a key that
     * sits on another sub-page waits for that sub-page to show.
     */
    fun resolve(shown: List<String>, keyPages: Map<String, Int>): String? = if (landed) null else when (val target = entry.target) {
        TvTarget.First -> shown.firstOrNull()
        TvTarget.Last -> shown.lastOrNull()
        is TvTarget.Key -> when (val key = target.candidates.firstOrNull { it in keyPages }) {
            null -> shown.firstOrNull()
            in shown -> key
            else -> null
        }
    }

    fun wanted(keyPages: Map<String, Int>): Int? = tvWantedSubPage(entry, landed, keyPages)

    fun item(key: String, entered: Boolean, first: Boolean, last: Boolean): TvItemFocus {
        val token = entry.token.takeIf { entered }
        return TvItemFocus(
            entryToken = token,
            onFocused = { onFocused(key, token) },
            left = routes.left, right = routes.right,
            up = routes.up.takeIf { first }, down = routes.down.takeIf { last },
            actions = actions,
        )
    }
}

/** Where a move off a page's edge goes: a turn node, or nowhere (Cancel). */
private class TvRoutes(val left: FocusRequester, val right: FocusRequester, val up: FocusRequester, val down: FocusRequester)

/** The panel's turn nodes, one per direction. */
private class TvTurns {
    val left = FocusRequester()
    val right = FocusRequester()
    val up = FocusRequester()
    val down = FocusRequester()
}

/**
 * An invisible node that turns the page when a move is sent to it. It holds
 * focus only until the new page's entry stop takes it; it has no semantics.
 */
@Composable
private fun TvTurn(requester: FocusRequester, armed: () -> Boolean, turn: () -> Unit) {
    val action by rememberUpdatedState(turn)
    Box(
        Modifier.size(0.dp)
            .focusProperties {
                canFocus = armed()
                // A press while focus waits here for the new page does nothing:
                // the entry request places focus.
                left = FocusRequester.Cancel
                right = FocusRequester.Cancel
                up = FocusRequester.Cancel
                down = FocusRequester.Cancel
            }
            .focusRequester(requester)
            .onFocusChanged { if (it.isFocused) action() }
            .focusTarget(),
    )
}

/**
 * One television focus stop: whether it takes the entry, how it reports
 * focus, and where a move off the page's edge goes (null: the engine's own
 * search, inside the page). A measuring copy takes no focus.
 */
private class TvItemFocus(
    val entryToken: Int?,
    val onFocused: () -> Unit,
    val measuring: Boolean = false,
    val left: FocusRequester? = null,
    val right: FocusRequester? = null,
    val up: FocusRequester? = null,
    val down: FocusRequester? = null,
    val actions: List<CustomAccessibilityAction> = emptyList(),
) {
    companion object {
        val Measuring = TvItemFocus(null, {}, measuring = true)
    }
}

/** Asks for focus when this stop takes the entry, once composed; reports when it holds focus. */
@Composable
private fun Modifier.tvEntryTarget(focus: TvItemFocus?): Modifier {
    if (focus == null || focus.measuring) return this
    val requester = remember { FocusRequester() }
    var holds by remember { mutableStateOf(false) }
    LaunchedEffect(focus.entryToken) {
        if (focus.entryToken != null) {
            withFrameNanos { }
            requester.requestFocus(FocusDirection.Enter)
            // A stop that already held focus gets no focus change; it has
            // still taken the entry.
            if (holds) focus.onFocused()
        }
    }
    return this
        .semantics { if (focus.actions.isNotEmpty()) customActions = focus.actions }
        .focusProperties {
            focus.left?.let { left = it }
            focus.right?.let { right = it }
            focus.up?.let { up = it }
            focus.down?.let { down = it }
        }
        .focusRequester(requester)
        .onFocusChanged {
            holds = it.isFocused
            if (it.isFocused) focus.onFocused()
        }
}

/**
 * Overview on a television, paged like a topic (design §3: pages never
 * scroll): the header, then whole rows, as many as fit; Down past the last
 * row turns the page. Each row is measured with a copy that takes no focus.
 */
@Composable
private fun TvPagedOverview(
    info: PlaybackInfo,
    navigator: PlaybackInfoNavigator,
    sub: Int,
    stripPinned: Boolean,
    onToggleStrip: (() -> Unit)?,
    onPages: (Int) -> Unit,
    focus: TvFocusHost,
) {
    val colors = VideoChrome
    val topics = overviewTopics(info)
    val keys = topics.map(::topicKey) + listOfNotNull("strip".takeIf { onToggleStrip != null })
    @Composable
    fun Stop(key: String, item: TvItemFocus) {
        val topic = topics.firstOrNull { topicKey(it) == key }
        if (topic != null) TopicRow(topic, tv = true, colors, onOpen = if (topic.opens) ({ navigator.open(topic.page) }) else null, tvFocus = item)
        else if (onToggleStrip != null) ToggleRow("Stats strip", stripPinned, colors, onToggleStrip, tvFocus = item)
    }
    SubcomposeLayout(Modifier.fillMaxSize()) { constraints ->
        val loose = Constraints(maxWidth = constraints.maxWidth)
        val height = constraints.maxHeight
        val headerGap = 16.dp.roundToPx()
        val headerHeight = subcompose("measure-header") { OverviewHeader(info, tv = true) }.maxOfOrNull { it.measure(loose).height } ?: 0
        // A focused row is 24 dp narrower inside (12 dp of fill each side), so
        // a reading near the wrap point can gain a line: measure at that width.
        val focusedWidth = Constraints(maxWidth = (constraints.maxWidth - 24.dp.roundToPx()).coerceAtLeast(0))
        val heights = keys.map { key -> subcompose("measure-$key") { Stop(key, TvItemFocus.Measuring) }.maxOfOrNull { it.measure(focusedWidth).height } ?: 0 }
        // Page 1 opens with the header; every page holds whole rows.
        val pages = mutableListOf<MutableList<Int>>(mutableListOf())
        var used = headerHeight + headerGap
        keys.indices.forEach { i ->
            if (pages.last().isNotEmpty() && used + heights[i] > height) {
                pages += mutableListOf<Int>()
                used = 0
            }
            pages.last() += i
            used += heights[i]
        }
        val count = pages.size
        onPages(count)
        val keyPages = pages.flatMapIndexed { n, list -> list.map { keys[it] to n } }.toMap()
        focus.onKeyPages(keyPages)
        // The entry's row decides the sub-page while the entry is on its way,
        // including on Overview's first layout.
        val current = (focus.wanted(keyPages) ?: sub).coerceIn(0, count - 1)
        val shown = pages[current].map { keys[it] }
        val target = focus.resolve(shown, keyPages)
        val header = if (current == 0) subcompose("show-header") { OverviewHeader(info, tv = true) }.map { it.measure(loose) } else emptyList()
        val rows = shown.mapIndexed { r, key ->
            subcompose("show-$key") { Stop(key, focus.item(key, entered = key == target, first = r == 0, last = r == shown.lastIndex)) }.map { it.measure(loose) }
        }
        layout(constraints.maxWidth, height) {
            var y = 0
            if (header.isNotEmpty()) {
                header.forEach { it.placeRelative(0, y) }
                y += (header.maxOfOrNull { it.height } ?: 0) + headerGap
            }
            rows.forEach { row ->
                row.forEach { it.placeRelative(0, y) }
                y += row.maxOfOrNull { it.height } ?: 0
            }
        }
    }
}

/** One focus stop per group (Marquee §5): ring, shadow and a 1.02 scale. Rows stay readable to TalkBack. */
@Composable
private fun TvGroupFocus(chunk: TvChunk, item: TvItemFocus) {
    var focused by remember { mutableStateOf(false) }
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
            .tvEntryTarget(item)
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
        InfoGroupBlock(chunk.group, tv = true, lines = chunk.lines, title = chunk.group.title?.let { if (chunk.parts > 1) "$it · ${chunk.part} of ${chunk.parts}" else it },
            lead = chunk.group.lead.takeIf { chunk.part == 1 })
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

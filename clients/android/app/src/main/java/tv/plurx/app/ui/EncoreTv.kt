package tv.plurx.app.ui

import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.outlined.Group
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import tv.plurx.app.data.Item
import tv.plurx.app.ui.components.MarqueeFocusEdge
import tv.plurx.app.ui.components.MarqueeFocusWhite
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.ItemArt
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.inFlight
import tv.plurx.app.ui.components.marqueeFocusEdge
import tv.plurx.app.ui.components.tvFocusVisible
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.ui.theme.VideoChrome

/*
 * What Encore's television pages share (ENCORE-DESIGN-CONTRACT.md §3, §5.1):
 * artwork to the screen's edges under its scrims, the action button with its
 * white focus, the facts line and the progress line. Colours come from the
 * theme; white focus is Marquee's.
 */

/** Whether this is Encore on a television, for shared controls that take its form there. */
internal val LocalEncoreTv = staticCompositionLocalOf { false }

/** Encore's one edge on a television (contract §3). */
internal val EncoreTvEdge: Dp = 48.dp

/** Encore's one edge on each device (contract §3). */
internal fun encoreEdge(container: FormFactor): Dp = when (container) {
    FormFactor.Compact -> 16.dp
    FormFactor.Expanded -> 32.dp
    FormFactor.Television -> EncoreTvEdge
}

/**
 * The page under the pill, for focus: only Up and Back leave it, and Up goes
 * to the tab on screen. Android's search by position would otherwise take
 * Right from the last control on a line, or Up from the end of a toolbar, to
 * the shell's Settings, which is above it.
 */
@Composable
internal fun encorePageFocus(shell: ShellFocus? = null): Modifier {
    val page = remember { androidx.compose.ui.focus.FocusRequester() }
    androidx.compose.runtime.DisposableEffect(shell) {
        shell?.page = page
        onDispose { shell?.page = androidx.compose.ui.focus.FocusRequester.Default }
    }
    return Modifier.focusRequester(page).focusProperties {
        onExit = {
            when (requestedFocusDirection) {
                FocusDirection.Left, FocusDirection.Right -> cancelFocusChange()
                FocusDirection.Up -> shell?.take()
            }
        }
    }.focusGroup()
}

/** What a television may cut off at the bottom of the screen (contract §3). */
internal val EncoreTvBottom: Dp = 27.dp

/**
 * For a list that runs off the bottom of the screen: focus scrolls a row
 * clear of what the television may cut off, and no further. [top] is what the
 * list keeps above a row for it to grow into.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
internal fun ClearOfEdge(top: Dp = 0.dp, content: @Composable () -> Unit) {
    val density = androidx.compose.ui.platform.LocalDensity.current
    val clear = with(density) { EncoreTvBottom.toPx() }
    val above = with(density) { top.toPx() }
    val scroll = remember(clear, above) {
        object : androidx.compose.foundation.gestures.BringIntoViewSpec {
            override fun calculateScrollDistance(offset: Float, size: Float, containerSize: Float): Float {
                val past = offset + size - (containerSize - clear)
                return if (offset < above) offset - above else if (past > 0f) minOf(past, offset - above) else 0f
            }
        }
    }
    androidx.compose.runtime.CompositionLocalProvider(androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides scroll, content = content)
}

/** How far the full-bleed artwork reaches down the screen before it has faded into the page. */
internal val EncoreArtworkHeight: Dp = 400.dp

/** The contract's radii (6 small controls, 8 posters and buttons, 12 cards). A square theme stays square. */
internal fun encoreShapes(theme: Shapes): Shapes =
    if (theme.medium == RoundedCornerShape(0.dp)) theme
    else Shapes(
        extraSmall = RoundedCornerShape(6.dp), small = RoundedCornerShape(6.dp), medium = RoundedCornerShape(8.dp),
        large = RoundedCornerShape(12.dp), extraLarge = RoundedCornerShape(8.dp),
    )

/** Nothing on a television is under 12 sp (contract §3); the theme's smallest label is. */
internal fun encoreType(theme: Typography): Typography = theme.copy(labelSmall = theme.labelSmall.copy(fontSize = 12.sp, lineHeight = 16.sp))

/** A title's artwork across the top of the screen, behind the pill, faded into the page wherever text sits. */
@Composable
internal fun EncoreBackdrop(art: ItemArt?, modifier: Modifier = Modifier, fadeTop: Boolean = false) {
    Box(modifier.fillMaxWidth().height(EncoreArtworkHeight)) {
        Crossfade(art, animationSpec = tween(300), label = "encore-artwork") { picture ->
            if (picture == null) Box(Modifier.fillMaxSize()) else ItemArtwork(picture, Modifier.fillMaxSize())
        }
        Box(Modifier.fillMaxSize().background(Brush.horizontalGradient(
            0f to Bg, 0.3f to Bg.copy(alpha = 0.9f), 0.58f to Bg.copy(alpha = 0.35f), 0.76f to Bg.copy(alpha = 0f),
        )))
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(
            0f to Bg.copy(alpha = if (fadeTop) 1f else 0.55f), 0.22f to Bg.copy(alpha = 0f), 0.6f to Bg.copy(alpha = 0f), 0.97f to Bg,
        )))
    }
}

/**
 * Focus as a white fill with dark ink and a lift: Encore's treatment for a
 * control that is a block of its own (a button, a row in a panel or a page).
 * [rest] is its fill without focus. The caller colours its content with
 * [encoreInk] from the same [focused].
 */
@Composable
internal fun Modifier.encoreFocusFill(focused: Boolean, shape: Shape, rest: Color = Color.Transparent, border: Color? = null, scale: Float = 1.05f): Modifier {
    val size by animateFloatAsState(if (focused) scale else 1f, label = "encore-focus")
    return this
        .zIndex(if (focused) 1f else 0f)
        .scale(size)
        .then(if (focused) Modifier.shadow(12.dp, shape, clip = false).marqueeFocusEdge(shape) else Modifier)
        .background(if (focused) MarqueeFocusWhite else rest, shape)
        .then(if (!focused && border != null) Modifier.border(BorderStroke(1.dp, border), shape) else Modifier)
        .semantics { tvFocusVisible = focused }
        // The press and focus tint of what is clickable inside would otherwise fill the corners.
        .clip(shape)
}

@Composable
internal fun encoreInk(focused: Boolean, rest: Color = OnBg): Color = if (focused) MarqueeFocusEdge else rest

/** The quieter second line of a control that fills white on focus. */
@Composable
internal fun encoreQuietInk(focused: Boolean): Color = if (focused) MarqueeFocusEdge.copy(alpha = 0.75f) else Muted

/**
 * An action on a page. [primary] is the page's one main action: the accent
 * fill marks it while focus is elsewhere. [busy] keeps focus on the button
 * while its write runs ([inFlight]); the caller ignores the press.
 */
@Composable
internal fun EncoreButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    primary: Boolean = false,
    busy: Boolean = false,
    /** The smaller size, for actions beside something else rather than under a title. */
    compact: Boolean = false,
) {
    var focused by remember { mutableStateOf(false) }
    val touch = LocalEncoreTouch.current
    val shape = if (touch) encoreCorner() else MaterialTheme.shapes.medium
    val ink = encoreInk(focused, if (primary) Palette.onAccent else OnBg)
    Row(
        modifier
            .inFlight(busy)
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, shape, rest = if (primary) Palette.accentFill else if (touch) SurfaceHi else SurfaceColor.copy(alpha = 0.92f), border = if (primary) null else Outline)
            .clickable(role = Role.Button, onClick = onClick)
            .height(if (touch) 48.dp else if (compact) 36.dp else 42.dp)
            .padding(horizontal = if (touch) (if (compact) 8.dp else 16.dp) else if (compact) 15.dp else 20.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = if (touch) Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally) else Arrangement.spacedBy(8.dp),
    ) {
        icon?.let { Icon(it, contentDescription = null, tint = ink, modifier = Modifier.size(if (compact) 15.dp else 18.dp)) }
        val weight = if (focused || primary) FontWeight.Bold else FontWeight.SemiBold
        // A finger's button has the width it is given: long words and large text shrink to it before they are cut.
        if (touch) Text(
            label, color = ink, fontWeight = weight, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false),
            autoSize = TextAutoSize.StepBased(minFontSize = 10.sp, maxFontSize = if (compact) 14.sp else 16.sp, stepSize = 0.5.sp),
        )
        else Text(label, color = ink, fontSize = if (compact) 13.sp else 15.sp, fontWeight = weight, maxLines = 1)
    }
}

/** A title across Encore's artwork: one line, smaller when it is long. */
@Composable
internal fun EncoreHeadline(title: String, size: Int, modifier: Modifier = Modifier) {
    Text(
        title,
        color = OnBg,
        style = MaterialTheme.typography.headlineMedium.copy(letterSpacing = (-0.02).em, lineHeight = 1.05.em),
        autoSize = TextAutoSize.StepBased(minFontSize = 24.sp, maxFontSize = size.sp, stepSize = 2.sp),
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}

/** Which server a shared title comes from: "From Juniper". It has no colour of its own and takes no focus. */
@Composable
internal fun EncoreFrom(serverName: String, modifier: Modifier = Modifier, ink: Color = OnBg) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        Icon(Icons.Outlined.Group, contentDescription = null, tint = ink, modifier = Modifier.size(14.dp))
        Text("From $serverName", color = ink, style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** The same mark on a card's artwork, which has no room for the name; a screen reader hears it. */
@Composable
internal fun EncoreSharedMark(serverName: String, modifier: Modifier = Modifier, size: Dp = 20.dp) {
    Box(modifier.size(size).background(VideoChrome.background.copy(alpha = 0.72f), CircleShape), contentAlignment = Alignment.Center) {
        Icon(Icons.Outlined.Group, contentDescription = "From $serverName", tint = VideoChrome.text, modifier = Modifier.size(size * 0.6f))
    }
}

/** Year, kind and length, with the quality pills after them on the same line, then [from], the server of a shared title. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun EncoreFactsLine(text: String, facts: List<MediaFact>, modifier: Modifier = Modifier, from: String? = null) {
    FlowRow(
        modifier.heightIn(min = 22.dp),
        horizontalArrangement = Arrangement.spacedBy(7.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        if (text.isNotEmpty()) Text(text, color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1)
        facts.forEach { QualityPill(it, OnBg) }
        from?.let { EncoreFrom(it, Modifier.padding(start = if (text.isEmpty() && facts.isEmpty()) 0.dp else 5.dp)) }
    }
}

/** The progress line alone. */
@Composable
internal fun EncoreTrack(fraction: Float, modifier: Modifier = Modifier) {
    Box(modifier.height(4.dp).clip(CircleShape).background(OnBg.copy(alpha = 0.22f))) {
        Box(Modifier.fillMaxWidth(fraction).fillMaxHeight().background(Accent, CircleShape))
    }
}

/** How far in the viewer is, and what is left. */
@Composable
internal fun EncoreProgress(fraction: Float, remaining: String?, modifier: Modifier = Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        EncoreTrack(fraction, Modifier.width(260.dp))
        remaining?.let { Text(it, color = OnBg, style = MaterialTheme.typography.labelMedium.copy(fontFeatureSettings = "tnum"), fontWeight = FontWeight.Medium, maxLines = 1) }
    }
}

/** "52 min", "2 h 4 min": a length in words. */
internal fun encoreDuration(ms: Long): String {
    val minutes = (ms / 60_000).coerceAtLeast(1)
    return if (minutes < 60) "$minutes min" else if (minutes % 60 == 0L) "${minutes / 60} h" else "${minutes / 60} h ${minutes % 60} min"
}

/** "24 min left" for a title in progress, or null. */
internal fun encoreProgressFraction(item: Item): Float? {
    val watch = item.watch ?: return null
    val duration = watch.duration_ms ?: item.runtime_ms ?: return null
    if (duration <= 0 || resumableStartMs(watch.position_ms, duration) == 0L) return null
    return watch.position_ms.toFloat() / duration
}

internal fun encoreRemaining(item: Item): String? {
    val watch = item.watch ?: return null
    val duration = watch.duration_ms ?: item.runtime_ms ?: return null
    return if (encoreProgressFraction(item) == null) null else "${encoreDuration(duration - watch.position_ms)} left"
}

/** "S2 · E4", or null for anything that is not a numbered episode. */
internal fun encoreEpisodeNumber(item: Item): String? =
    if (item.season_number != null && item.episode_number != null) "S${item.season_number} · E${item.episode_number}" else null

/** The episode's own line under its show's name: "S2 · E4 · The Crossing". */
internal fun encoreEpisodeLine(item: Item): String? =
    if (item.kind != "episode") null else listOfNotNull(encoreEpisodeNumber(item), item.title.takeIf { item.show_title != null }).joinToString(" · ").ifEmpty { null }

/** "2024 · Drama · 52 min". */
internal fun encoreMeta(item: Item, durationMs: Long? = item.runtime_ms): String = listOfNotNull(
    item.author?.takeIf { (item.isBook || item.isAudiobook) && it.isNotBlank() },
    item.year?.toString() ?: item.recorded_at?.take(10),
    item.tags.firstOrNull(),
    durationMs?.takeIf { it > 0 }?.let(::encoreDuration),
    item.rollup?.takeIf { it.leaves > 0 }?.let { "${it.watched} of ${it.leaves} watched" },
).joinToString(" · ")

/** A page that could not load: what went wrong and the way on, which has focus. */
@Composable
internal fun EncoreMessage(message: String, action: String, onAction: () -> Unit, arrives: Boolean = true) {
    val focus = remember { androidx.compose.ui.focus.FocusRequester() }
    tv.plurx.app.ui.components.RequestInitialFocus(focus, enabled = arrives)
    Box(Modifier.fillMaxSize().padding(horizontal = pageSide()).padding(bottom = if (LocalEncoreTouch.current) encoreCovered() else 0.dp), contentAlignment = Alignment.Center) {
        androidx.compose.foundation.layout.Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Text(message, color = OnBg, style = MaterialTheme.typography.bodyLarge, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
            EncoreButton(action, onAction, modifier = Modifier.focusRequester(focus), primary = true)
        }
    }
}

/** A search field on a television: Select types into it ([tvTextEntry]). */
@Composable
internal fun EncoreField(value: String, onValueChange: (String) -> Unit, placeholder: String, modifier: Modifier = Modifier, height: Dp = 44.dp, trailing: (@Composable () -> Unit)? = null) {
    val touch = LocalEncoreTouch.current
    val shape = if (touch) encoreCorner() else CircleShape
    val entry = tvTextEntry(arrowsLeave = true)
    var focused by remember { mutableStateOf(false) }
    BasicTextField(
        value = value,
        onValueChange = onValueChange,
        singleLine = true,
        textStyle = MaterialTheme.typography.bodyLarge.copy(color = OnBg),
        cursorBrush = SolidColor(OnBg),
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search, showKeyboardOnFocus = entry.showKeyboard),
        modifier = modifier.onFocusChanged { focused = it.isFocused }.then(entry.modifier)
            .semantics { contentDescription = placeholder },
        decorationBox = { field ->
            Row(
                Modifier.fillMaxWidth().height(height).background(SurfaceColor, shape)
                    .border(if (!focused) 1.dp else if (touch) 2.dp else 3.dp, if (!focused) Outline else if (touch) Muted else MarqueeFocusWhite, shape)
                    .padding(start = if (touch) 14.dp else 18.dp, end = if (trailing != null) 2.dp else 18.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Icon(Icons.Filled.Search, contentDescription = null, tint = OnBg, modifier = Modifier.size(18.dp))
                Box(Modifier.weight(1f)) {
                    if (value.isEmpty()) Text(placeholder, color = Muted, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    field()
                }
                trailing?.invoke()
            }
        },
    )
}

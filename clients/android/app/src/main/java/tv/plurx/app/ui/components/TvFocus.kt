package tv.plurx.app.ui.components

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalMinimumInteractiveComponentSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawOutline
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import kotlinx.coroutines.delay
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.theme.Palette

internal val TvFocusVisibleKey = SemanticsPropertyKey<Boolean>("TvFocusVisible")
internal var SemanticsPropertyReceiver.tvFocusVisible by TvFocusVisibleKey

/**
 * A button whose action is in flight: it looks and reads as disabled but
 * stays focusable, so the D-pad focus on it is not dropped while a write
 * runs (an `enabled = false` button gives its focus up, and nothing brings
 * it back). The button stays `enabled`; its click must do nothing while
 * [busy] — the caller's guard, as every in-flight write already has one.
 */
fun Modifier.inFlight(busy: Boolean): Modifier =
    if (busy) this.alpha(0.5f).semantics { disabled() } else this

/** Requests focus after the target has been attached and laid out for a frame. */
@Composable
fun RequestInitialFocus(
    focusRequester: FocusRequester,
    enabled: Boolean = true,
    /**
     * Changing this re-issues the request even when the requester and
     * `enabled` are unchanged — a caller that asks for the SAME control twice
     * (the player moving focus back to the transport row it is already
     * remembering) is asking for a move, not restating a fact.
     */
    token: Any? = null,
    /**
     * The 80 ms second request wins races against focus layout, but it also
     * undoes a press made inside that window. Callers that re-request focus
     * during ordinary navigation, rather than once on arrival, pass false.
     */
    reinforce: Boolean = true,
    /** Called only after an attached target accepts focus. */
    onFocusRequested: (() -> Unit)? = null,
) {
    val notifyFocused by rememberUpdatedState(onFocusRequested)
    LaunchedEffect(focusRequester, enabled, token) {
        if (!enabled) return@LaunchedEffect
        // Detail content is nested in lazy containers. One frame can attach a
        // button before the outer column has completed focus layout, allowing
        // the breadcrumb above it to win. Reinforce the request after layout.
        withFrameNanos { }
        // A requester whose node is not composed throws; asking for focus is
        // never worth a crash.
        var acquired = runCatching { focusRequester.requestFocus() }.getOrDefault(false)
        if (reinforce) {
            delay(80)
            acquired = runCatching { focusRequester.requestFocus() }.getOrDefault(false) || acquired
        }
        if (acquired) notifyFocused?.invoke()
    }
}

@Composable
internal fun tvFocusGradient(): Brush = Brush.linearGradient(
    listOf(
        MaterialTheme.colorScheme.primary.copy(alpha = 0.88f),
        MaterialTheme.colorScheme.onBackground.copy(alpha = 0.72f),
        MaterialTheme.colorScheme.secondary.copy(alpha = 0.88f),
    ),
)

/**
 * A clearly visible focus treatment for ten-foot/D-pad navigation.
 *
 * Material 3's phone components accept focus but do not draw a focused state,
 * which made Android TV navigation move invisibly. This modifier observes the
 * component's focus target and adds a theme-aware gradient ring, subtle fill, scale,
 * and z-order lift. It is harmless on touch devices because it only appears
 * while keyboard or D-pad focus is present.
 */
fun Modifier.tvFocusRing(
    shape: Shape? = null,
    focusedScale: Float = 1.06f,
    ringWidth: Dp = 2.dp,
    showRing: Boolean = true,
): Modifier = composed {
    if (LocalTvFocusStyle.current == TvFocusStyle.Marquee) return@composed marqueeFocus(shape, focusedScale, showRing)
    var focused by remember { mutableStateOf(false) }
    val scale by animateFloatAsState(if (focused) focusedScale else 1f, label = "tv-focus-scale")
    val resolvedShape = shape ?: MaterialTheme.shapes.medium
    val ring = tvFocusGradient()
    val fill = MaterialTheme.colorScheme.primary.copy(alpha = 0.10f)

    this
        .onFocusChanged { focused = it.hasFocus }
        .zIndex(if (focused) 1f else 0f)
        .scale(scale)
        .background(if (focused) fill else Color.Transparent, resolvedShape)
        .then(if (focused && showRing) Modifier.border(ringWidth, ring, resolvedShape) else Modifier)
        .semantics { tvFocusVisible = focused }
}

/**
 * Which focus treatment [tvFocusRing] draws. The Marquee layout provides
 * [TvFocusStyle.Marquee] around its NavHost; everything else keeps Standard,
 * so no other layout's focus changes.
 */
enum class TvFocusStyle { Standard, Marquee }

val LocalTvFocusStyle = androidx.compose.runtime.staticCompositionLocalOf { TvFocusStyle.Standard }

/** Marquee focus is white in dark and light mode alike (contract §5): never the text colour, never amber. */
internal val MarqueeFocusWhite = Color.White

/** Ink on a white Marquee focus fill, and the hairline that keeps a white ring visible on a light surface. */
internal val MarqueeFocusEdge = Color(0xFF0E0F13)

/**
 * A dark hairline just outside the element's [shape], so a white focus ring
 * or fill still reads on Marquee's light surfaces. It is drawn outside the
 * bounds and changes no layout.
 */
internal fun Modifier.marqueeFocusEdge(shape: Shape, width: Dp = 1.5.dp): Modifier = drawWithContent {
    drawContent()
    val stroke = width.toPx()
    val outset = stroke / 2f
    val outline = shape.createOutline(Size(size.width + 2 * outset, size.height + 2 * outset), layoutDirection, this)
    translate(-outset, -outset) { drawOutline(outline, MarqueeFocusEdge, style = Stroke(stroke)) }
}

/**
 * Marquee focus (contract §5, "TV focus"): a 4 dp white ring in both modes,
 * with a dark hairline outside it so it holds on the light surface, scale up
 * to 1.06 and a drop shadow. Never the amber accent, which is reserved for
 * progress. Rows that ask for a smaller scale keep it so a full-width row
 * stays on screen; ring and shadow are the two cues there.
 */
@Composable
private fun Modifier.marqueeFocus(shape: Shape?, focusedScale: Float, showRing: Boolean): Modifier {
    var focused by remember { mutableStateOf(false) }
    val target = focusedScale.coerceAtMost(1.06f)
    val scale by animateFloatAsState(if (focused) target else 1f, label = "marquee-focus-scale")
    val resolvedShape = shape ?: MaterialTheme.shapes.medium
    return this
        .onFocusChanged { focused = it.hasFocus }
        .zIndex(if (focused) 1f else 0f)
        .scale(scale)
        .then(if (focused) Modifier.shadow(12.dp, resolvedShape, clip = false) else Modifier)
        .then(if (focused && showRing) Modifier.marqueeFocusEdge(resolvedShape).border(4.dp, MarqueeFocusWhite, resolvedShape) else Modifier)
        .semantics { tvFocusVisible = focused }
}

/**
 * A ten-foot page can afford one row of chrome, not three. `compact` is the
 * toolbar size: Material's 40 dp surface inside a 48 dp target is most of the
 * reason the Live TV toolbar took 180 dp before any content.
 */
internal val TvCompactContentPadding = PaddingValues(horizontal = 10.dp, vertical = 5.dp)
internal val TvCompactMinHeight = 24.dp

@Composable
fun TvButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    val shape = MaterialTheme.shapes.extraLarge
    TightTvButtonFocusBounds {
        Button(
            onClick = onClick,
            modifier = modifier.tvFocusRing(shape),
            enabled = enabled,
            shape = shape,
            colors = if (Palette.isMarquee) {
                ButtonDefaults.buttonColors(containerColor = Palette.accentFill, contentColor = Palette.onAccent)
            } else {
                ButtonDefaults.buttonColors()
            },
            content = content,
        )
    }
}

@Composable
fun TvOutlinedButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    val shape = MaterialTheme.shapes.extraLarge
    TightTvButtonFocusBounds {
        OutlinedButton(
            onClick = onClick,
            modifier = modifier.tvFocusRing(shape),
            enabled = enabled,
            shape = shape,
            content = content,
        )
    }
}

@Composable
fun TvTextButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    compact: Boolean = false,
    /** The button's and its focus ring's shape; a pill unless the caller draws a tile. */
    shape: Shape = MaterialTheme.shapes.extraLarge,
    /**
     * A painted surface (a guide tile's fill and edge). It goes inside the
     * focus ring, so it scales with the ring instead of sitting still under it.
     */
    surface: Modifier = Modifier,
    content: @Composable RowScope.() -> Unit,
) {
    TightTvButtonFocusBounds {
        TextButton(
            onClick = onClick,
            modifier = if (compact) {
                modifier.tvFocusRing(shape).then(surface).defaultMinSize(minHeight = TvCompactMinHeight)
            } else {
                modifier.tvFocusRing(shape).then(surface)
            },
            enabled = enabled,
            shape = shape,
            contentPadding = if (compact) TvCompactContentPadding else ButtonDefaults.TextButtonContentPadding,
            content = content,
        )
    }
}

/**
 * Material buttons paint a 40dp surface inside a 48dp layout touch target. A focus modifier on the
 * button otherwise outlines that invisible outer layout, leaving a gap around the painted surface.
 * Android still expands touch hit testing; TV navigation uses the component's focus target.
 *
 * **Television only.** On a phone or tablet the 48dp minimum is an accessibility
 * guarantee for fingers, and there is no focus ring to tighten because there is
 * no D-pad — surrendering it everywhere traded a real touch target for a
 * cosmetic fix to a ten-foot problem.
 */
@Composable
private fun TightTvButtonFocusBounds(content: @Composable () -> Unit) {
    if (currentFormFactor() != FormFactor.Television) {
        content()
        return
    }
    CompositionLocalProvider(
        LocalMinimumInteractiveComponentSize provides Dp.Unspecified,
        content = content,
    )
}

@Composable
fun TvIconButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    showFocusRing: Boolean = true,
    content: @Composable () -> Unit,
) {
    IconButton(
        onClick = onClick,
        modifier = modifier.tvFocusRing(CircleShape, focusedScale = 1.12f, showRing = showFocusRing),
        enabled = enabled,
        content = content,
    )
}

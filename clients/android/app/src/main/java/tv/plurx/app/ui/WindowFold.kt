package tv.plurx.app.ui

import android.content.res.Configuration
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntSize
import androidx.core.util.Consumer
import androidx.window.layout.FoldingFeature
import androidx.window.layout.WindowInfoTracker
import androidx.window.layout.WindowLayoutInfo
import kotlinx.coroutines.flow.map

/*
 * The fold, read once (docs/clients/ANDROID-FOLDABLES.md).
 *
 * Jetpack WindowManager reports a foldable's hinge as a `FoldingFeature`:
 * whether it is flat or half open, which way it runs, and where it is in this
 * window. [ProvideWindowFold] is the only reader. Screens read
 * [LocalWindowFold], decide with the pure functions beside their layouts, and
 * never ask WindowManager themselves.
 */

/** Whether the hinge is open flat or bent (a laptop or a book standing up). */
enum class FoldState { Flat, HalfOpened }

/** The direction the hinge line runs on screen. */
enum class FoldAxis {
    /** Top to bottom: left and right panes, like a book. */
    Vertical,

    /** Side to side: top and bottom panes; half opened, this is tabletop. */
    Horizontal,
}

/**
 * The hinge in window pixels. A Pixel Fold reports a zero-width line; a
 * device with a physical gap reports the gap, and nothing should draw in it.
 */
@Immutable
data class WindowFold(
    val state: FoldState,
    val axis: FoldAxis,
    val left: Int,
    val top: Int,
    val right: Int,
    val bottom: Int,
)

/** One `FoldingFeature`, as plain values. */
internal data class FoldReading(
    val halfOpened: Boolean,
    val horizontal: Boolean,
    val left: Int,
    val top: Int,
    val right: Int,
    val bottom: Int,
)

/**
 * The fold the layouts may use, or null.
 *
 * Null on a television, in picture-in-picture, and when the reported hinge
 * does not divide this window into two non-empty parts: WindowManager reports
 * a feature only where it meets the window, but a window can still sit
 * entirely to one side of the line it reports, for example in split screen.
 */
internal fun windowFold(
    readings: List<FoldReading>,
    windowWidth: Int,
    windowHeight: Int,
    television: Boolean,
    pictureInPicture: Boolean,
): WindowFold? {
    if (television || pictureInPicture || windowWidth <= 0 || windowHeight <= 0) return null
    val reading = readings.firstOrNull() ?: return null
    val divides = if (reading.horizontal) {
        reading.top > 0 && reading.bottom < windowHeight && reading.top <= reading.bottom &&
            reading.left <= 0 && reading.right >= windowWidth
    } else {
        reading.left > 0 && reading.right < windowWidth && reading.left <= reading.right &&
            reading.top <= 0 && reading.bottom >= windowHeight
    }
    if (!divides) return null
    return WindowFold(
        state = if (reading.halfOpened) FoldState.HalfOpened else FoldState.Flat,
        axis = if (reading.horizontal) FoldAxis.Horizontal else FoldAxis.Vertical,
        left = reading.left,
        top = reading.top,
        right = reading.right,
        bottom = reading.bottom,
    )
}

internal fun WindowLayoutInfo.foldReadings(): List<FoldReading> = displayFeatures
    .filterIsInstance<FoldingFeature>()
    .map { feature ->
        FoldReading(
            halfOpened = feature.state == FoldingFeature.State.HALF_OPENED,
            horizontal = feature.orientation == FoldingFeature.Orientation.HORIZONTAL,
            left = feature.bounds.left,
            top = feature.bounds.top,
            right = feature.bounds.right,
            bottom = feature.bounds.bottom,
        )
    }

/** The window's fold, or null; provided once, by [ProvideWindowFold]. */
val LocalWindowFold = compositionLocalOf<WindowFold?> { null }

/**
 * Collects the activity's window layout and provides [LocalWindowFold].
 * Called once, around the whole app, in `MainActivity`.
 */
@Composable
fun ProvideWindowFold(activity: ComponentActivity, content: @Composable () -> Unit) {
    val readings by remember(activity) {
        WindowInfoTracker.getOrCreate(activity).windowLayoutInfo(activity).map { it.foldReadings() }
    }.collectAsState(initial = emptyList())
    var pictureInPicture by remember(activity) { mutableStateOf(activity.isInPictureInPictureMode) }
    DisposableEffect(activity) {
        val listener = Consumer<androidx.core.app.PictureInPictureModeChangedInfo> {
            pictureInPicture = it.isInPictureInPictureMode
        }
        activity.addOnPictureInPictureModeChangedListener(listener)
        onDispose { activity.removeOnPictureInPictureModeChangedListener(listener) }
    }
    val configuration = LocalConfiguration.current
    val television = configuration.uiMode and Configuration.UI_MODE_TYPE_MASK == Configuration.UI_MODE_TYPE_TELEVISION
    // Read on every composition that the configuration triggers: a fold or
    // an unfold changes the window without recreating this activity.
    val bounds = androidx.window.layout.WindowMetricsCalculator.getOrCreate().computeCurrentWindowMetrics(activity).bounds
    val fold = windowFold(readings, bounds.width(), bounds.height(), television, pictureInPicture)
    CompositionLocalProvider(LocalWindowFold provides fold, content = content)
}

/**
 * The hinge measured inside one layout node, along the axis it divides:
 * [start] and [end] are in that node's own pixels, and [size] is the node's
 * extent on the same axis.
 */
@Immutable
internal data class FoldSpan(
    val state: FoldState,
    val axis: FoldAxis,
    val start: Int,
    val end: Int,
    val size: Int,
)

/**
 * The fold inside a node placed at [originX], [originY] (window pixels) with
 * [size]; null when the fold does not cross the node strictly inside it.
 */
internal fun foldSpanIn(fold: WindowFold?, originX: Int, originY: Int, size: IntSize): FoldSpan? {
    fold ?: return null
    val (start, end, extent) = when (fold.axis) {
        FoldAxis.Vertical -> Triple(fold.left - originX, fold.right - originX, size.width)
        FoldAxis.Horizontal -> Triple(fold.top - originY, fold.bottom - originY, size.height)
    }
    if (start <= 0 || end >= extent || start > end) return null
    return FoldSpan(fold.state, fold.axis, start, end, extent)
}

/** [FoldSpan] in dp, for the layout policies. */
internal data class FoldSpanDp(val state: FoldState, val axis: FoldAxis, val start: Dp, val end: Dp)

/** A placed node's size and the fold inside it ([span] null when none crosses it). */
internal data class NodeFold(val width: Dp, val height: Dp, val span: FoldSpanDp?)

/**
 * Where the fold crosses the node this modifier is attached to.
 *
 * Returns the modifier to attach and the node's size with the fold inside it,
 * null until the node has been placed once. The node's position comes from
 * its own placement, so rails, insets and padding around it are already
 * accounted for.
 */
@Composable
internal fun rememberNodeFold(): Pair<Modifier, NodeFold?> {
    val fold = LocalWindowFold.current
    val density = LocalDensity.current
    var placement by remember { mutableStateOf<Pair<androidx.compose.ui.geometry.Offset, IntSize>?>(null) }
    val modifier = remember {
        Modifier.onGloballyPositioned { coordinates ->
            val next = coordinates.positionInWindow() to coordinates.size
            if (placement != next) placement = next
        }
    }
    val node = placement?.let { (origin, size) ->
        with(density) {
            NodeFold(
                width = size.width.toDp(),
                height = size.height.toDp(),
                span = foldSpanIn(fold, origin.x.toInt(), origin.y.toInt(), size)?.let { px ->
                    FoldSpanDp(px.state, px.axis, px.start.toDp(), px.end.toDp())
                },
            )
        }
    }
    return modifier to node
}

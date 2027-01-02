package tv.plurx.app.player

import android.view.View
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.PlayerView
import kotlin.math.roundToInt
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.theme.OverPicture

/** Measurements in the playing window, shared by the overlay, subtitle menu and caption renderers. */
internal class EncoreTransportBounds {
    var subtitleButton by mutableStateOf<Rect?>(null)
    var headingHeight by mutableStateOf(0.dp)
    var stripTop by mutableStateOf<Int?>(null)
    var stripHeight by mutableStateOf(0.dp)
    /** How much of About's words is showing in the strip, in dp as it animates, for the player to lift the picture by. */
    var aboutRevealed by mutableStateOf<State<Float>?>(null)
}

/** The bottom of Media3's subtitle surface can be well above the bottom of a letterboxed window. */
internal fun captionOverlap(surfaceBottom: Int, stripTop: Int?): Int =
    stripTop?.let { (surfaceBottom - it).coerceAtLeast(0) } ?: 0

/**
 * [stripTop] and [lift] move on every frame of a drag on the About bar, so
 * they are read as they change and the listener stays where it is.
 */
@OptIn(UnstableApi::class)
@Composable
internal fun NativeCaptionInsets(view: PlayerView?, end: Dp, stripTop: () -> Int?, lift: () -> Dp = { 0.dp }) {
    val endPx = with(LocalDensity.current) { end.roundToPx() }
    val top by rememberUpdatedState(stripTop)
    val lifted by rememberUpdatedState(lift)
    LaunchedEffect(view, endPx) {
        val subtitles = view?.subtitleView ?: return@LaunchedEffect
        val location = IntArray(2)
        fun update() {
            subtitles.getLocationInWindow(location)
            val bottom = captionOverlap(location[1] + subtitles.height, top())
            if (subtitles.paddingBottom != bottom || subtitles.paddingEnd != endPx)
                subtitles.setPaddingRelative(0, 0, endPx, bottom)
        }
        val listener = View.OnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> update() }
        // A lifted picture moves without a layout of its own; read where it is once the frame has placed it.
        val placed = Runnable { update() }
        subtitles.addOnLayoutChangeListener(listener)
        try {
            snapshotFlow { top() to lifted() }.collect { (_, by) -> update(); if (by > 0.dp) subtitles.post(placed) }
        } finally {
            subtitles.removeOnLayoutChangeListener(listener)
            subtitles.removeCallbacks(placed)
        }
    }
}

@Composable
internal fun EncoreTouchTransport(
    bounds: EncoreTransportBounds?,
    onClose: () -> Unit,
    subtitles: PlayerOption?,
    options: List<PlayerOption>,
    heading: @Composable (Modifier) -> Unit,
    timeline: @Composable () -> Unit,
    buttons: @Composable () -> Unit,
    /** The About bar and the words it pulls up, at the foot of the controls. */
    about: (@Composable () -> Unit)? = null,
) = OverPicture {
    val density = LocalDensity.current
    DisposableEffect(bounds) {
        onDispose {
            bounds?.headingHeight = 0.dp
            bounds?.stripTop = null
            bounds?.stripHeight = 0.dp
        }
    }
    Box(Modifier.fillMaxSize()) {
        Row(
            Modifier.align(Alignment.TopStart).fillMaxWidth().onGloballyPositioned {
                bounds?.headingHeight = with(density) { it.size.height.toDp() }
            }.background(Color.Black.copy(alpha = .78f))
                .edgePadding(WindowInsetsSides.Horizontal + WindowInsetsSides.Top).padding(horizontal = 12.dp, vertical = 4.dp),
            verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            EncoreChip(null, onClose, icon = Icons.Filled.Close, description = "Close")
            heading(Modifier.weight(1f))
        }
        Column(
            Modifier.align(Alignment.BottomCenter).fillMaxWidth().onGloballyPositioned {
                bounds?.stripTop = it.boundsInWindow().top.roundToInt()
                bounds?.stripHeight = with(density) { it.size.height.toDp() }
            }.background(Color.Black.copy(alpha = .9f))
                .edgePadding(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom).padding(horizontal = 12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            timeline()
            @Composable
            fun option(option: PlayerOption) = EncoreChip(option.label, option.onClick, option.modifier, icon = option.icon)
            // Equal side columns keep Play centred. A compact window uses a second line;
            // secondary actions can scroll horizontally before a transport button is lost.
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val wide = maxWidth >= 720.dp && options.size <= 3
                if (wide) Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.weight(1f)) { subtitles?.let { option(it) } }
                    buttons()
                    Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.End) {
                        options.forEach { option(it) }
                    }
                } else Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
                    Row(Modifier.horizontalScroll(rememberScrollState())) { buttons() }
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        subtitles?.let { option(it) }
                        Spacer(Modifier.weight(1f))
                        Row(Modifier.weight(5f).horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.End) {
                            options.forEach { option(it) }
                        }
                    }
                }
            }
            about?.invoke()
        }
    }
}

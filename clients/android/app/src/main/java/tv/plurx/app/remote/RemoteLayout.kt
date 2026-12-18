package tv.plurx.app.remote

import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import tv.plurx.app.player.shortWindow

/** How the phone's TV remote is drawn in a window. */
internal enum class RemoteLayout {
    /** One scrolling column: a phone, a tablet, an open foldable. */
    Tall,

    /** Everything in one view, pad left and buttons right: a clamshell's cover screen, half a split screen. */
    Short,
}

/** Narrower than this, beside the cameras and bars, pad and grid do not fit side by side; the column scrolls instead. */
internal val RemoteShortMinWidth = 360.dp

/**
 * The player's short window (under 600 dp wide, at most 480 dp tall), when
 * what the cutouts and bars at its sides ([sideInsets]) leave is wide enough
 * for pad and grid.
 */
internal fun remoteLayout(width: Dp, height: Dp, sideInsets: Dp = 0.dp): RemoteLayout =
    if (shortWindow(width, height, television = false) && width - sideInsets >= RemoteShortMinWidth) RemoteLayout.Short else RemoteLayout.Tall

/** Sizes in the short remote's body, the room under its heading and above its status line. */
internal data class RemotePadMetrics(val pad: Dp, val arrow: Dp, val select: Dp, val button: Dp) {
    val gridWidth get() = button * 3 + RemoteGridGap * 2
}

internal val RemotePadMax = 208.dp
internal val RemoteGridGap = 8.dp
internal val RemoteBodyGap = 16.dp
private val RemoteArrowMax = 56.dp
private val RemoteSelectMax = 76.dp
private val RemoteTouchTarget = 48.dp

/** The tall remote's pad: there is always room for the whole one. */
internal val RemoteFullPad = RemotePadMetrics(RemotePadMax, 56.dp, 76.dp, 56.dp)

/** Least pad: two 48 dp arrows and a 56 dp Select across it. */
internal val RemotePadMin = 152.dp

/**
 * The pad takes what the grid leaves, up to 208 dp. The grid's buttons are
 * 56 dp unless that would squeeze the pad under 180 dp (a camera's inset, a
 * split screen); then they are 48 dp. Arrows and Select scale with the pad and
 * never fall under a 48 dp target.
 */
internal fun remotePadMetrics(width: Dp, height: Dp): RemotePadMetrics {
    fun padBeside(button: Dp) = width - RemoteBodyGap - (button * 3 + RemoteGridGap * 2)
    val button = if (padBeside(56.dp) >= 180.dp) 56.dp else RemoteTouchTarget
    val pad = minOf(RemotePadMax, height, padBeside(button)).coerceAtLeast(RemotePadMin)
    val share = pad / RemotePadMax
    return RemotePadMetrics(
        pad = pad,
        arrow = (RemoteArrowMax * share).coerceAtLeast(RemoteTouchTarget),
        select = (RemoteSelectMax * share).coerceAtLeast(56.dp),
        button = button,
    )
}

/** What fills the pad's place while it matters; the buttons beside it stay. */
internal enum class RemotePanel { Pad, Control, Tracks, Text }

/**
 * Not controlling: the way to take control. The TV's track list open: its
 * choices. The TV asking for text, until the viewer goes back to the pad: the
 * text field. Otherwise the pad.
 */
internal fun remotePanel(controlling: Boolean, tracksOpen: Boolean, textWanted: Boolean): RemotePanel = when {
    !controlling -> RemotePanel.Control
    tracksOpen -> RemotePanel.Tracks
    textWanted -> RemotePanel.Text
    else -> RemotePanel.Pad
}

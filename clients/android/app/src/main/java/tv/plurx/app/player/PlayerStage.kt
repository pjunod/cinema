package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import tv.plurx.app.ui.FoldAxis
import tv.plurx.app.ui.FoldSpanDp
import tv.plurx.app.ui.FoldState

/*
 * Where the picture and the transport sit (docs/clients/ANDROID-FOLDABLES.md).
 *
 * The player has one video surface, composed once. Every arrangement below is
 * that surface with different padding: a posture change or the panel toggle
 * moves and resizes it and never recreates the view, the surface, the player
 * or the session, so HDR and Dolby Vision output and the chosen quality are
 * untouched. The decision is a pure function of the window, so it is tested
 * on the JVM and a device model never enters it.
 */
internal sealed interface PlayerStage {
    /** The picture fills the window; the transport lies over it and hides. */
    data object Overlay : PlayerStage

    /**
     * Half folded with the hinge across the screen: the picture keeps the
     * top half, the transport stays visible on the bottom half.
     *
     * An upright clamshell's top half is much taller than the fitted picture.
     * There the picture ends at [pictureBottom], what is playing is written
     * between it and [hinge], and the season fills the dock from
     * [companionTop] down. On a wide screen the picture needs the whole top
     * half: [pictureBottom] is the hinge and everything else is in the dock.
     */
    data class Tabletop(
        val pictureBottom: Dp,
        val dockTop: Dp,
        val hinge: Dp = pictureBottom,
        val companionTop: Dp? = null,
    ) : PlayerStage

    /**
     * A small, nearly square window, such as a clamshell's cover screen: the
     * picture at the top at (almost) its full size and a short transport in
     * the strip it leaves.
     */
    data class Cover(val pictureTop: Dp, val pictureHeight: Dp) : PlayerStage

    /**
     * Opened flat with room under the fitted picture: the picture at the top,
     * the transport on the left beneath it and the episodes (or the overview)
     * on the right. [splitStart] and [splitEnd] are the two columns' edges,
     * the fold's when there is one.
     */
    data class Companion(val pictureHeight: Dp, val splitStart: Dp, val splitEnd: Dp) : PlayerStage
}

/** The transport is drawn in its own region and never hides. */
internal val PlayerStage.docked: Boolean get() = this != PlayerStage.Overlay

/** What is playing is written above the hinge, under the picture. */
internal val PlayerStage.headingAboveHinge: Boolean
    get() = this is PlayerStage.Tabletop && hinge > pictureBottom

/** The season (or the overview) is on screen beside or under the transport. */
internal val PlayerStage.hasCompanion: Boolean
    get() = this is PlayerStage.Companion || this is PlayerStage.Tabletop && companionTop != null

/** The least dock: heading, timeline, buttons and options at the overlay's size. */
internal val DockMinHeight = 248.dp

/** The transport's own height when the season shares an upright clamshell's dock. */
internal val UprightTransportHeight = 248.dp

/** The least season list worth showing under the transport: a header and two episodes. */
internal val UprightCompanionMinHeight = 200.dp

/** The heading band above the hinge: title, pills and the context line, then a short synopsis. */
internal val UprightHeadingMin = 136.dp
internal val UprightHeadingMax = 176.dp

/** Kept free above the picture's band, clear of a camera in the top edge. */
internal val UprightPictureMargin = 48.dp

/** A cover screen's transport: the title with the options, the timeline, the buttons. */
internal val CoverTransportHeight = 160.dp

/** How much of its fitted size the picture may give up to that transport. */
internal const val CoverMinPictureShare = 0.85f

/** At or under this height a compact window draws the short transport, docked or not. */
internal val ShortWindowMaxHeight = 480.dp

/** A compact window too short for the ordinary transport: a cover screen, half a split screen. */
internal fun shortWindow(width: Dp, height: Dp, television: Boolean): Boolean =
    !television && width < CompanionMinWidth && height <= ShortWindowMaxHeight

/** Picture height below which a half-folded screen keeps today's layout. */
internal val TabletopMinPicture = 160.dp

/** What is left under the fitted picture before the panel is worth showing. */
internal val CompanionMinHeight = 300.dp

/** Each companion column's least width; the transport's centred rows need it. */
internal val CompanionMinColumn = 300.dp

/** Compact phones never get the companion panel: their width is too small for two columns. */
internal val CompanionMinWidth = 600.dp

/**
 * Whether the window has room for the companion panel under the fitted
 * picture, whether or not the viewer has it shown.
 */
internal fun companionFits(
    width: Dp,
    height: Dp,
    videoAspect: Float,
    television: Boolean,
    pictureInPicture: Boolean,
    audioOnly: Boolean,
): Boolean {
    if (television || pictureInPicture || audioOnly) return false
    if (width < CompanionMinWidth || videoAspect <= 0f) return false
    val picture = fittedPictureHeight(width, height, videoAspect)
    return height - picture >= CompanionMinHeight && width >= CompanionMinColumn * 2
}

internal fun fittedPictureHeight(width: Dp, height: Dp, videoAspect: Float): Dp =
    minOf(height, (width.value / videoAspect).dp)

/**
 * The arrangement for this window.
 *
 * [fold] is the hinge inside the player's own box (null without one, on a
 * television and in picture-in-picture). Tabletop wins whenever the hinge is
 * half open across the screen and both halves can hold their part (the lower
 * one clear of [cutoutBottom]: a camera, or a navigation bar that shows); otherwise
 * the companion panel when it fits and the viewer has it shown; otherwise the
 * overlay the player has always had.
 */
internal fun playerStage(
    width: Dp,
    height: Dp,
    fold: FoldSpanDp?,
    videoAspect: Float,
    television: Boolean,
    pictureInPicture: Boolean,
    audioOnly: Boolean,
    companionShown: Boolean,
    cutoutTop: Dp = 0.dp,
    cutoutBottom: Dp = 0.dp,
): PlayerStage {
    if (television || pictureInPicture) return PlayerStage.Overlay
    if (fold != null && fold.state == FoldState.HalfOpened && fold.axis == FoldAxis.Horizontal &&
        fold.start >= TabletopMinPicture && height - fold.end - cutoutBottom >= DockMinHeight
    ) {
        return tabletopStage(width, height, fold, videoAspect, audioOnly, companionShown)
    }
    coverStage(width, height, fold, videoAspect, audioOnly, cutoutTop, cutoutBottom)?.let { return it }
    if (!companionShown || !companionFits(width, height, videoAspect, television, pictureInPicture, audioOnly)) {
        return PlayerStage.Overlay
    }
    val picture = fittedPictureHeight(width, height, videoAspect)
    val split = fold?.takeIf {
        it.axis == FoldAxis.Vertical && it.start >= CompanionMinColumn && width - it.end >= CompanionMinColumn
    }
    return PlayerStage.Companion(
        pictureHeight = picture,
        splitStart = split?.start ?: (width / 2),
        splitEnd = split?.end ?: (width / 2),
    )
}

/**
 * Half folded on a table. The room the fitted picture leaves above the hinge
 * decides where the heading goes; the room under the transport, whether the
 * season joins the dock.
 */
private fun tabletopStage(
    width: Dp,
    height: Dp,
    fold: FoldSpanDp,
    videoAspect: Float,
    audioOnly: Boolean,
    companionShown: Boolean,
): PlayerStage.Tabletop {
    val wide = PlayerStage.Tabletop(pictureBottom = fold.start, dockTop = fold.end)
    if (audioOnly || videoAspect <= 0f) return wide
    val band = minOf(fold.start - fittedPictureHeight(width, fold.start, videoAspect) - UprightPictureMargin, UprightHeadingMax)
    if (band < UprightHeadingMin) return wide
    val companionTop = fold.end + UprightTransportHeight
    return PlayerStage.Tabletop(
        pictureBottom = fold.start - band,
        dockTop = fold.end,
        hinge = fold.start,
        companionTop = companionTop.takeIf { companionShown && height - it >= UprightCompanionMinHeight },
    )
}

/** [PlayerStage.Cover] when the strip holds the transport without shrinking the picture much. */
private fun coverStage(
    width: Dp,
    height: Dp,
    fold: FoldSpanDp?,
    videoAspect: Float,
    audioOnly: Boolean,
    cutoutTop: Dp,
    cutoutBottom: Dp,
): PlayerStage.Cover? {
    if (fold != null || audioOnly || videoAspect <= 0f || !shortWindow(width, height, television = false)) return null
    val fitted = fittedPictureHeight(width, height, videoAspect)
    val picture = minOf(fitted, height - cutoutTop - cutoutBottom - CoverTransportHeight)
    if (picture < fitted * CoverMinPictureShare) return null
    return PlayerStage.Cover(pictureTop = cutoutTop, pictureHeight = picture)
}

/** The room the picture gives up to the docked transport (and the panel). */
internal fun PlayerStage.pictureInsets(height: Dp): PaddingValues = when (this) {
    PlayerStage.Overlay -> PaddingValues()
    is PlayerStage.Cover -> PaddingValues(top = pictureTop, bottom = height - pictureTop - pictureHeight)
    is PlayerStage.Tabletop -> PaddingValues(bottom = height - pictureBottom)
    is PlayerStage.Companion -> PaddingValues(bottom = height - pictureHeight)
}

/** The region the transport fills: the whole window, or its dock. */
internal fun PlayerStage.dockModifier(): Modifier = when (this) {
    PlayerStage.Overlay -> Modifier.fillMaxSize()
    is PlayerStage.Tabletop -> Modifier.padding(top = dockTop).fillMaxWidth()
        .then(companionTop?.let { Modifier.height(it - dockTop) } ?: Modifier.fillMaxHeight())
    is PlayerStage.Companion -> Modifier.padding(top = pictureHeight).width(splitStart).fillMaxHeight()
    is PlayerStage.Cover -> Modifier.padding(top = pictureTop + pictureHeight).fillMaxSize()
}

/** The region the season (or the overview) fills; only for a stage that [hasCompanion]. */
internal fun PlayerStage.companionModifier(): Modifier = when (this) {
    is PlayerStage.Companion -> Modifier.padding(top = pictureHeight, start = splitEnd).fillMaxSize()
    is PlayerStage.Tabletop -> Modifier.padding(top = companionTop ?: dockTop).fillMaxSize()
    else -> Modifier
}

/** The plain ground under a docked transport, from the picture's edge down. */
@Composable
internal fun PlayerDockBackdrop(stage: PlayerStage) {
    val top = when (stage) {
        PlayerStage.Overlay -> return
        is PlayerStage.Tabletop -> stage.pictureBottom
        is PlayerStage.Companion -> stage.pictureHeight
        is PlayerStage.Cover -> stage.pictureTop + stage.pictureHeight
    }
    Box(Modifier.padding(top = top).fillMaxSize().background(tv.plurx.app.ui.theme.VideoChrome.background))
}

/** Two insets together: each side gives up the larger of the two. */
internal fun combinedInsets(a: PaddingValues, b: PaddingValues): PaddingValues {
    val ltr = androidx.compose.ui.unit.LayoutDirection.Ltr
    return PaddingValues(
        start = max(a.calculateStartPadding(ltr), b.calculateStartPadding(ltr)),
        top = max(a.calculateTopPadding(), b.calculateTopPadding()),
        end = max(a.calculateEndPadding(ltr), b.calculateEndPadding(ltr)),
        bottom = max(a.calculateBottomPadding(), b.calculateBottomPadding()),
    )
}

/**
 * The input contract with docked chrome (PLAYER-INPUT-CONTRACT.md, "watch":
 * inline chrome ignores idle). A transport that cannot hide has no `hide`:
 * idle and a tap on the picture do nothing, and Back, which hides overlay
 * chrome before it leaves, leaves at once. Everything else is the outcome the
 * contract already gave.
 */
internal fun dockedOutcome(outcome: PlayerInputOutcome, input: PlayerContractInput): PlayerInputOutcome = when (outcome) {
    PlayerInputOutcome.Hide -> if (input == PlayerContractInput.Back) PlayerInputOutcome.Exit else PlayerInputOutcome.Ignore
    PlayerInputOutcome.ToggleChrome -> PlayerInputOutcome.Ignore
    else -> outcome
}

/**
 * The transport's visibility: the viewer's request, or always while docked.
 * Writes go to the request, so hiding while docked takes effect on undocking
 * and nothing a docked stage ignores is lost or invented.
 */
internal class DockedChrome(
    private val requested: androidx.compose.runtime.MutableState<Boolean>,
    private val docked: androidx.compose.runtime.State<Boolean>,
) {
    operator fun getValue(thisRef: Any?, property: kotlin.reflect.KProperty<*>): Boolean = requested.value || docked.value
    operator fun setValue(thisRef: Any?, property: kotlin.reflect.KProperty<*>, value: Boolean) {
        requested.value = value
    }
}

/** Whether the idle timer runs: never while docked, where the transport stays. */
internal fun idleHideArmed(playing: Boolean, panelOpen: Boolean, previewing: Boolean, failed: Boolean, docked: Boolean): Boolean =
    playing && !panelOpen && !previewing && !failed && !docked

/** The largest transport, as approved for tabletop: a 96 dp play button and 68 dp skips. */
internal const val TransportMaxScale = 96f / 56f

/**
 * How much larger than the overlay's the docked transport is drawn: as large
 * as the dock allows, up to [TransportMaxScale]. The dock must hold the five
 * buttons across (less its margins and four gaps) and grows from the
 * overlay's size at [DockMinHeight] to the largest at 400 dp. The overlay and
 * a cover screen stay at 1.
 */
internal fun PlayerStage.transportScale(width: Dp, height: Dp): Float {
    val (dockWidth, dockHeight) = when (this) {
        PlayerStage.Overlay, is PlayerStage.Cover -> return 1f
        is PlayerStage.Tabletop -> width to (companionTop ?: height) - dockTop
        is PlayerStage.Companion -> splitStart to height - pictureHeight
    }
    val across = (dockWidth - 56.dp - 32.dp) / (48.dp * 4 + 56.dp)
    val tall = 1f + (TransportMaxScale - 1f) * ((dockHeight - DockMinHeight) / (400.dp - DockMinHeight)).coerceIn(0f, 1f)
    return minOf(across, tall).coerceIn(1f, TransportMaxScale)
}

/** A skip button's size at [scale]: 48 dp at 1, 68 dp at [TransportMaxScale]. */
/**
 * The transport buttons' row as `TransportButtons` draws them: four skips,
 * play and four gaps, or with [compact] only the ±10 s skips, play and two gaps.
 */
internal fun transportButtonsWidth(scale: Float, compact: Boolean = false): Dp =
    if (compact) transportSkipSize(scale) * 2 + 56.dp * scale + 8.dp * scale * 2
    else transportSkipSize(scale) * 4 + 56.dp * scale + 8.dp * scale * 4

/**
 * Whether a buttons row [width] wide must leave out the ±30 s skips: when the
 * four skips, play and [sides] 48 dp options beside them do not fit across it.
 */
internal fun transportCompact(width: Dp, sides: Int): Boolean =
    width < transportButtonsWidth(1f) + DockTarget * sides

internal fun transportSkipSize(scale: Float): Dp =
    48.dp + 20.dp * ((scale - 1f) / (TransportMaxScale - 1f)).coerceIn(0f, 1f)

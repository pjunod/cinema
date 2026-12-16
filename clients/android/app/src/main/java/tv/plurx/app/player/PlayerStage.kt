package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.fillMaxSize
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
     */
    data class Tabletop(val pictureBottom: Dp, val dockTop: Dp) : PlayerStage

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

/** The tallest transport the docked layouts draw: heading, timeline, buttons, options. */
internal val DockMinHeight = 200.dp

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
 * half open across the screen and both halves can hold their part; otherwise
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
): PlayerStage {
    if (television || pictureInPicture) return PlayerStage.Overlay
    if (fold != null && fold.state == FoldState.HalfOpened && fold.axis == FoldAxis.Horizontal &&
        fold.start >= TabletopMinPicture && height - fold.end >= DockMinHeight
    ) {
        return PlayerStage.Tabletop(pictureBottom = fold.start, dockTop = fold.end)
    }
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

/** The room the picture gives up to the docked transport (and the panel). */
internal fun PlayerStage.pictureInsets(height: Dp): PaddingValues = when (this) {
    PlayerStage.Overlay -> PaddingValues()
    is PlayerStage.Tabletop -> PaddingValues(bottom = height - pictureBottom)
    is PlayerStage.Companion -> PaddingValues(bottom = height - pictureHeight)
}

/** The region the transport fills: the whole window, or its dock. */
internal fun PlayerStage.controlsModifier(): Modifier = when (this) {
    PlayerStage.Overlay -> Modifier
    is PlayerStage.Tabletop -> Modifier.padding(top = dockTop)
    is PlayerStage.Companion -> Modifier.padding(top = pictureHeight).width(splitStart)
}

/** The plain ground under a docked transport, from the picture's edge down. */
@Composable
internal fun PlayerDockBackdrop(stage: PlayerStage) {
    val top = when (stage) {
        PlayerStage.Overlay -> return
        is PlayerStage.Tabletop -> stage.pictureBottom
        is PlayerStage.Companion -> stage.pictureHeight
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

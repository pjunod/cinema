package tv.plurx.app.player

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.calculateTargetValue
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.rememberSplineBasedDecay
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.Replay
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import kotlin.math.abs
import tv.plurx.app.ui.encoreFocusFill
import tv.plurx.app.ui.encoreInk
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg

/*
 * What is playing, asked for from inside Encore's player: a shelf under the
 * television's controls, a bar the hand pulls up on a phone or a tablet. It is
 * never drawn until the viewer asks, and it leaves playback alone.
 */

/**
 * The shelf as the screen that owns the player's input holds it. While [open]
 * the player is in the input contract's `menu` state: Back closes the shelf
 * and the controls do not hide under it.
 */
internal class PlayerAbout(
    val open: Boolean,
    /** A television's handle took or lost focus; a hand pulled the bar up or down. */
    val onOpen: (Boolean) -> Unit,
    /** Back to the first frame; offered where the title's length is known. */
    val onStartOver: () -> Unit,
    /** The viewer has a hand on the bar: keep the controls up. */
    val onTouched: () -> Unit,
    /** A hand took hold of the bar or let it go: held, the controls wait as they do under an open shelf. */
    val onHeld: (Boolean) -> Unit = {},
)

/** The words of the About shelf and sheet. */
internal object EncorePlayerAbout {
    data class Words(
        /** The episode's own name, or the film's. */
        val title: String,
        /** `Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min` */
        val facts: String?,
        val synopsis: String,
    )

    const val MISSING = "No description for this title."

    /** A drag shorter than this, flick included, leaves the sheet where it was. */
    const val SETTLE_DP = 24f

    /**
     * The state an input is routed in. About is a menu to Back, to a touch on
     * the picture, to the wait that hides the controls and to a television's
     * directions. It is not in the way of a skip key: unlike the other menus
     * it stays up as long as the viewer likes, and a seek leaves it up.
     * [aboutMenu] is true when About is the only thing making [state] a menu.
     */
    fun routed(state: PlayerInputState, aboutMenu: Boolean, input: PlayerContractInput): PlayerInputState =
        if (input == PlayerContractInput.SkipBack || input == PlayerContractInput.SkipForward) seeking(state, aboutMenu) else state

    /** The state a seek from a skip key, the media session or a companion is taken in. */
    fun seeking(state: PlayerInputState, aboutMenu: Boolean): PlayerInputState =
        if (aboutMenu && state == PlayerInputState.Menu) PlayerInputState.Transport else state

    /** What a television's handle says of an open shelf: its words take no focus, so the handle carries them. */
    fun spoken(words: Words): String = listOfNotNull("Shown", words.title, words.facts, words.synopsis).joinToString(". ")

    /** [subtitle] is the player's own: an episode's show and number, nothing for a film. */
    fun text(title: String, subtitle: String?, releaseDate: String?, durationMs: Long, overview: String?): Words {
        val facts = encorePlayerContext(subtitle) +
            listOfNotNull(releaseDate?.trim()?.takeIf { it.isNotEmpty() }, runtime(durationMs))
        return Words(title, facts.joinToString(" · ").ifEmpty { null }, overview?.trim().orEmpty().ifEmpty { MISSING })
    }

    /** `52 min`, `2 hr 14 min`; nothing for a length nobody knows. */
    fun runtime(durationMs: Long): String? {
        val minutes = (durationMs + 30_000) / 60_000
        return when {
            minutes <= 0 -> null
            minutes < 60 -> "$minutes min"
            minutes % 60 == 0L -> "${minutes / 60} hr"
            else -> "${minutes / 60} hr ${minutes % 60} min"
        }
    }

    /**
     * How much of the sheet shows for a drag that began open or closed and has
     * moved [translation] down the screen.
     */
    fun revealed(open: Boolean, translation: Float, height: Float): Float =
        ((if (open) height else 0f) - translation).coerceIn(0f, height)

    /**
     * Where a drag leaves the sheet: with the hand's direction once it has
     * travelled far enough to mean it, otherwise where it was. [predicted] is
     * where the fling would carry it.
     */
    fun settles(open: Boolean, translation: Float, predicted: Float): Boolean {
        val travel = if (abs(predicted) > abs(translation)) predicted else translation
        return when {
            travel <= -SETTLE_DP -> true
            travel >= SETTLE_DP -> false
            else -> open
        }
    }
}

/** A control of the shelf: quiet at rest, Encore's white on focus. */
@Composable
private fun EncoreAboutHandle(label: String, onClick: () -> Unit, modifier: Modifier = Modifier, icon: ImageVector? = null) {
    var focused by remember { mutableStateOf(false) }
    val ink = encoreInk(focused, OnBg.copy(alpha = 0.78f))
    Row(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, CircleShape, scale = 1f)
            .clickable(role = Role.Button, onClick = onClick)
            .height(32.dp).padding(horizontal = AboutHandleInset),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        icon?.let { Icon(it, contentDescription = null, tint = ink, modifier = Modifier.size(16.dp)) }
        Text(label, color = ink, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
    }
}

private val AboutHandleInset = 14.dp

/**
 * A television's shelf. Its handle is the one thing under the controls, so
 * Down from any of them reaches it, and focus on it is what opens the shelf:
 * the words take no focus. [handle] and [beside] (Start over's) carry where Up goes;
 * [onReturn] is Select on the handle, back to the control the viewer came from.
 */
@Composable
internal fun EncoreAboutShelf(
    words: EncorePlayerAbout.Words,
    about: PlayerAbout,
    startOver: Boolean,
    handle: Modifier,
    beside: Modifier,
    onReturn: () -> Unit,
) {
    val onOpen by rememberUpdatedState(about.onOpen)
    // Controls that go take the shelf with them: the next reveal starts closed.
    DisposableEffect(Unit) { onDispose { onOpen(false) } }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp)) {
        Row(
            // The label, not its ground, stands on the television's margin.
            Modifier.offset(x = -AboutHandleInset).onFocusChanged { onOpen(it.hasFocus) }.focusGroup(),
            horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            val action = about.open && startOver
            // Left and Right stay on the shelf: only Up, Select and Back leave it.
            EncoreAboutHandle(
                "About", onReturn, handle.focusProperties { left = FocusRequester.Cancel; if (!action) right = FocusRequester.Cancel }.testTag("player-about").semantics { stateDescription = if (about.open) EncorePlayerAbout.spoken(words) else "Hidden" },
                icon = if (about.open) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown,
            )
            if (action) EncoreAboutHandle("Start over", about.onStartOver, beside.focusProperties { right = FocusRequester.Cancel }.testTag("player-about-start-over"))
        }
        AnimatedVisibility(about.open, enter = expandVertically() + fadeIn(), exit = shrinkVertically() + fadeOut()) {
            Column(
                Modifier.widthIn(max = 620.dp).padding(top = 10.dp).testTag("player-about-text"),
                verticalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                Text(words.title, color = OnBg, fontSize = 17.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() })
                words.facts?.let { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                Text(words.synopsis, color = OnBg, fontSize = 15.sp, lineHeight = 21.sp, maxLines = 5, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 4.dp))
            }
        }
    }
}

internal val EncoreAboutBarHeight: Dp = 40.dp

/** The room the sheet's words take and how far the picture rises with them, in dp. */
internal object EncoreAboutSheetMetrics {
    /** The heading's height under the top inset. */
    const val HEADING = 64f

    /** Lines of words stay a readable length on a wide screen. */
    const val READABLE_WIDTH = 640f

    /** The most room the words take: a short window has little, everything else more. */
    fun limit(compact: Boolean): Float = if (compact) 132f else 240f

    /** The words' room for their own height, within the limit; the limit until they are measured. */
    fun height(natural: Float, compact: Boolean): Float = limit(compact).let { if (natural > 0f) minOf(natural, it) else it }

    /**
     * How far the picture rises with the words: as far as they show, while
     * there is empty screen above it under the heading. A picture that fills
     * the window, as on a phone on its side, has none and stays put.
     */
    fun lift(revealed: Float, width: Float, height: Float, videoAspect: Float?, top: Float): Float {
        if (revealed <= 0f || width <= 0f || height <= 0f || videoAspect == null || videoAspect <= 0f) return 0f
        val picture = if (width / height > videoAspect) height else width / videoAspect
        return minOf(revealed, (height - picture) / 2f - top).coerceAtLeast(0f)
    }
}

/**
 * The bar at the foot of a phone's or a tablet's controls and the words it
 * pulls up. The bar is inside the system's insets, above the gesture area, so
 * the drag starts on it and not at the screen's edge.
 */
@Composable
internal fun EncoreAboutSheet(words: EncorePlayerAbout.Words, about: PlayerAbout, startOver: Boolean, bounds: EncoreTransportBounds? = null) {
    val onOpen by rememberUpdatedState(about.onOpen)
    val onHeld by rememberUpdatedState(about.onHeld)
    val density = LocalDensity.current
    val compact = LocalConfiguration.current.screenHeightDp < 480
    // The words' own height, once they have been laid out.
    var natural by remember(words) { mutableStateOf(0f) }
    val height = EncoreAboutSheetMetrics.height(natural, compact)
    val scrolls = natural > EncoreAboutSheetMetrics.limit(compact)
    // How far the hand has moved down the screen, while it is on the bar.
    var drag by remember { mutableStateOf<Float?>(null) }
    val decay = rememberSplineBasedDecay<Float>()
    val revealed = animateFloatAsState(
        EncorePlayerAbout.revealed(about.open, drag ?: 0f, height),
        if (drag != null) snap() else spring(dampingRatio = 0.86f, stiffness = 400f), label = "player-about",
    )
    val shown by revealed
    // The player lifts the picture by as much of the words as is showing, and
    // reads it where it places the picture. Controls that go take the sheet
    // with them: the next reveal starts closed.
    DisposableEffect(bounds, revealed) {
        bounds?.aboutRevealed = revealed
        onDispose { onOpen(false); onHeld(false); if (bounds?.aboutRevealed === revealed) bounds.aboutRevealed = null }
    }
    Column(Modifier.fillMaxWidth()) {
        Column(
            Modifier.fillMaxWidth().height(EncoreAboutBarHeight)
                .testTag("player-about")
                .semantics { stateDescription = if (about.open) "Shown" else "Hidden" }
                .clickable(role = Role.Button, onClickLabel = if (about.open) "Hide what this title is about" else "Show what this title is about") {
                    about.onOpen(!about.open); about.onTouched()
                }
                .draggable(
                    rememberDraggableState { delta -> drag = (drag ?: 0f) + with(density) { delta.toDp().value }; about.onTouched() },
                    Orientation.Vertical,
                    onDragStarted = { drag = 0f; about.onHeld(true) },
                    onDragStopped = { velocity ->
                        val moved = drag ?: 0f
                        val carried = with(density) { (decay.calculateTargetValue(0f, velocity)).toDp().value }
                        drag = null
                        about.onHeld(false)
                        about.onOpen(EncorePlayerAbout.settles(about.open, moved, moved + carried))
                        about.onTouched()
                    },
                ),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.CenterVertically),
        ) {
            Box(Modifier.size(36.dp, 5.dp).background(Color.White.copy(alpha = 0.6f), CircleShape))
            Text("About", color = Color.White.copy(alpha = 0.85f), fontSize = 12.sp, lineHeight = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
        }
        // Nothing of the words, Start over included, exists while the sheet is away.
        if (shown > 0f) Box(Modifier.fillMaxWidth().height(shown.dp).clipToBounds()) {
            val scroll = rememberScrollState()
            // Words longer than their room scroll, and fade at the foot so a cut line reads as more to come.
            val fades = scrolls && scroll.canScrollForward
            Column(
                Modifier.fillMaxWidth().wrapContentHeight(Alignment.Top, unbounded = true).height(height.dp).padding(horizontal = 2.dp)
                    .then(if (fades) Modifier.graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }.drawWithContent {
                        drawContent()
                        drawRect(Brush.verticalGradient(0.82f to Color.Black, 1f to Color.Transparent), blendMode = BlendMode.DstIn)
                    } else Modifier)
                    .verticalScroll(scroll, enabled = scrolls)
                    // The room's height is not the words': measure them free of it.
                    .wrapContentHeight(Alignment.Top)
                    .onSizeChanged { natural = with(density) { it.height.toDp().value } }
                    .padding(top = 8.dp, bottom = if (scrolls) 18.dp else 10.dp)
                    .testTag("player-about-text"),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // The row keeps Start over's height whether or not it is there, so the words measure the same.
                Row(Modifier.fillMaxWidth().heightIn(min = AboutStartOverTarget), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(words.title, color = Color.White, fontSize = 16.sp, lineHeight = 21.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() })
                        words.facts?.let { Text(it, color = Color.White.copy(alpha = 0.72f), fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis) }
                    }
                    if (startOver) EncoreAboutStartOver(about.onStartOver)
                }
                Text(words.synopsis, color = Color.White.copy(alpha = 0.92f), fontSize = 14.sp, lineHeight = 20.sp, modifier = Modifier.widthIn(max = EncoreAboutSheetMetrics.READABLE_WIDTH.dp))
            }
        }
    }
}

/**
 * How far an Encore touch player's picture rises with About's words: into the
 * empty window above it, under the heading, so the words cover no more of it.
 * [stays] is a picture that is docked, fitted, covered or on a television.
 * The answer is read where the picture is placed, not where the player is
 * composed, so a drag moves the picture without recomposing the player.
 */
@Composable
internal fun rememberEncoreAboutLift(bounds: EncoreTransportBounds, window: DpSize?, videoAspect: Float?, stays: Boolean): State<Dp> {
    val size by rememberUpdatedState(window)
    val aspect by rememberUpdatedState(videoAspect)
    val still by rememberUpdatedState(stays)
    val top by rememberUpdatedState(stageInsets.asPaddingValues().calculateTopPadding())
    return remember(bounds) {
        derivedStateOf {
            val within = size
            if (still || within == null) 0.dp
            else EncoreAboutSheetMetrics.lift(bounds.aboutRevealed?.value ?: 0f, within.width.value, within.height.value, aspect, top.value + EncoreAboutSheetMetrics.HEADING).dp
        }
    }
}

/** The picture placed higher by [lift], the same size: the player is told nothing. */
internal fun Modifier.encoreAboutLift(lift: State<Dp>): Modifier = offset { IntOffset(0, -lift.value.roundToPx()) }

/** The picture's shape once the player has said its size; nothing before, and no guess. */
@Composable
internal fun rememberPictureAspect(player: Player?): Float? {
    fun aspect(size: VideoSize?): Float? = size?.takeIf { it.width > 0 && it.height > 0 }?.let { it.width * it.pixelWidthHeightRatio / it.height }
    var known by remember(player) { mutableStateOf(aspect(player?.videoSize)) }
    DisposableEffect(player) {
        val listener = object : Player.Listener {
            override fun onVideoSizeChanged(videoSize: VideoSize) { aspect(videoSize)?.let { known = it } }
        }
        player?.addListener(listener)
        onDispose { player?.removeListener(listener) }
    }
    return known
}

private val AboutStartOverTarget = 48.dp

/** Start over beside the title: a small pill in a full touch target. */
@Composable
private fun EncoreAboutStartOver(onClick: () -> Unit) {
    Box(
        Modifier.testTag("player-about-start-over").clip(CircleShape).clickable(role = Role.Button, onClick = onClick).heightIn(min = AboutStartOverTarget),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier.height(34.dp).background(Color.White.copy(alpha = 0.12f), CircleShape).border(1.dp, Color.White.copy(alpha = 0.3f), CircleShape).padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Filled.Replay, contentDescription = null, tint = Color.White, modifier = Modifier.size(16.dp))
            Text("Start over", color = Color.White, fontSize = 13.sp, lineHeight = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
        }
    }
}

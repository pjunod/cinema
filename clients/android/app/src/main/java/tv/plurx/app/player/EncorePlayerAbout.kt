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
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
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
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import tv.plurx.app.ui.EncoreChip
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
                "About", onReturn, handle.focusProperties { left = FocusRequester.Cancel; if (!action) right = FocusRequester.Cancel }.testTag("player-about").semantics { stateDescription = if (about.open) "Shown" else "Hidden" },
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

/** The words' room: a phone on its side has little, everything else more. */
internal fun encoreAboutSheetHeight(compact: Boolean): Dp = if (compact) 132.dp else 188.dp

/**
 * The bar at the foot of a phone's or a tablet's controls and the words it
 * pulls up. The bar is inside the system's insets, above the gesture area, so
 * the drag starts on it and not at the screen's edge.
 */
@Composable
internal fun EncoreAboutSheet(words: EncorePlayerAbout.Words, about: PlayerAbout, startOver: Boolean) {
    val onOpen by rememberUpdatedState(about.onOpen)
    DisposableEffect(Unit) { onDispose { onOpen(false) } }
    val density = LocalDensity.current
    val height = encoreAboutSheetHeight(compact = LocalConfiguration.current.screenHeightDp < 480)
    // How far the hand has moved down the screen, while it is on the bar.
    var drag by remember { mutableStateOf<Float?>(null) }
    val decay = rememberSplineBasedDecay<Float>()
    val shown by animateFloatAsState(
        EncorePlayerAbout.revealed(about.open, drag ?: 0f, height.value),
        if (drag != null) snap() else spring(dampingRatio = 0.86f, stiffness = 400f), label = "player-about",
    )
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
                    onDragStarted = { drag = 0f },
                    onDragStopped = { velocity ->
                        val moved = drag ?: 0f
                        val carried = with(density) { (decay.calculateTargetValue(0f, velocity)).toDp().value }
                        drag = null
                        about.onOpen(EncorePlayerAbout.settles(about.open, moved, moved + carried))
                        about.onTouched()
                    },
                ),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.CenterVertically),
        ) {
            Box(Modifier.size(36.dp, 5.dp).background(Color.White.copy(alpha = 0.6f), CircleShape))
            Text("About", color = Color.White.copy(alpha = 0.85f), fontSize = 12.sp, lineHeight = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
        }
        if (shown > 0f) Box(Modifier.fillMaxWidth().height(shown.dp).clipToBounds()) {
            Row(
                Modifier.fillMaxWidth().wrapContentHeight(Alignment.Top, unbounded = true).height(height).padding(top = 6.dp, bottom = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.Top,
            ) {
                Column(
                    Modifier.weight(1f).verticalScroll(rememberScrollState()).testTag("player-about-text"),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Text(words.title, color = Color.White, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() })
                    words.facts?.let { Text(it, color = Color.White.copy(alpha = 0.75f), fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis) }
                    Text(words.synopsis, color = Color.White, fontSize = 14.sp, lineHeight = 20.sp, modifier = Modifier.padding(top = 4.dp))
                }
                if (startOver) EncoreChip("Start over", about.onStartOver, Modifier.testTag("player-about-start-over"))
            }
        }
    }
}

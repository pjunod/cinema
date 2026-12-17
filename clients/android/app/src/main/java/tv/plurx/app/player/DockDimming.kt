package tv.plurx.app.player

import android.view.KeyEvent
import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import tv.plurx.app.ui.components.formatTime

/*
 * A dock that goes dark while the film plays (docs/clients/ANDROID-FOLDABLES.md §3).
 *
 * Half folded on a table the transport never hides, and in a dark room its
 * light competes with the picture. After a few seconds without a touch or a
 * key the room outside the picture fades to black and only the facts stay,
 * very dim. Dimming is a look, not hiding: the controls stay composed, the
 * input contract is unchanged, and Back still leaves at once. The picture
 * itself is never dimmed.
 */

/** How long a playing film goes untouched before the dock goes dark. */
internal const val DockDimAfterMs = 5_000L

private const val DimFadeDownMs = 600
private const val DimFadeUpMs = 150

/** Text left on the dark dock: about 5:1 on black, far below the lit chrome. */
private val DimInk = Color.White.copy(alpha = 0.5f)

/** Lines and outlines on the dark dock: 3:1 on black, the floor for a boundary. */
private val DimLine = Color.White.copy(alpha = 0.36f)

/**
 * Whether the dock may go dark: only half folded on a table while the film
 * plays, and never while the viewer is in the middle of something or might
 * need a control at once. A skip offer keeps the dock lit, because a skip
 * taken in the dark would cost two touches and the offer lasts a minute or
 * two. With touch exploration on, the first touch belongs to TalkBack.
 */
internal fun dockDimArmed(
    tabletop: Boolean,
    playing: Boolean,
    waiting: Boolean,
    failed: Boolean,
    panelOpen: Boolean,
    scrubbing: Boolean,
    skipOffered: Boolean,
    touchExploration: Boolean,
): Boolean = tabletop && playing && !waiting && !failed && !panelOpen && !scrubbing && !skipOffered && !touchExploration

/** The dark dock's state, shared by its input guard and its layer. */
@Stable
internal class DockDimmer {
    var dimmed by mutableStateOf(false)
        private set
    internal var activity by mutableLongStateOf(0L)
        private set
    internal var touching by mutableStateOf(false)
    /** The key whose press woke the dock; its repeats and release are spent too. */
    internal var wakingKey by mutableIntStateOf(KeyEvent.KEYCODE_UNKNOWN)

    fun wake() {
        dimmed = false
        activity += 1
    }

    internal fun touched() {
        activity += 1
    }

    internal fun dim() {
        dimmed = true
    }

    internal fun undim() {
        dimmed = false
    }
}

/** Keys that keep their meaning in the dark: Back leaves at once, volume is the system's. */
internal fun dimPassesKey(keyCode: Int): Boolean = keyCode == KeyEvent.KEYCODE_BACK ||
    keyCode == KeyEvent.KEYCODE_ESCAPE ||
    keyCode == KeyEvent.KEYCODE_VOLUME_UP ||
    keyCode == KeyEvent.KEYCODE_VOLUME_DOWN ||
    keyCode == KeyEvent.KEYCODE_VOLUME_MUTE

/**
 * On the player's root, outside its key adapter: while dark, the first key
 * (and its repeats and release) only brings the controls back; any touch or
 * key while lit restarts the wait.
 */
internal fun Modifier.dockDimInput(dimmer: DockDimmer): Modifier = this
    .onPreviewKeyEvent { event ->
        val native = event.nativeKeyEvent
        when {
            dimPassesKey(native.keyCode) -> false
            native.keyCode == dimmer.wakingKey -> {
                if (native.action == KeyEvent.ACTION_UP) dimmer.wakingKey = KeyEvent.KEYCODE_UNKNOWN
                true
            }
            dimmer.dimmed && native.action == KeyEvent.ACTION_DOWN -> {
                dimmer.wakingKey = native.keyCode
                dimmer.wake()
                true
            }
            else -> {
                if (native.action == KeyEvent.ACTION_DOWN) dimmer.touched()
                false
            }
        }
    }
    .pointerInput(dimmer) {
        // Observes without consuming: the dark layer's own sink takes the waking touch.
        awaitPointerEventScope {
            while (true) {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                val pressed = event.changes.any { it.pressed }
                if (pressed != dimmer.touching) dimmer.touching = pressed
                if (pressed && !dimmer.dimmed) dimmer.touched()
            }
        }
    }

/** Whether TalkBack (or another touch-exploring service) is on, followed live. */
@Composable
internal fun touchExplorationOn(): Boolean {
    val context = LocalContext.current
    val manager = remember(context) { context.getSystemService(AccessibilityManager::class.java) }
    var on by remember(manager) { mutableStateOf(manager?.isTouchExplorationEnabled == true) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { on = it }
        manager?.addTouchExplorationStateChangeListener(listener)
        onDispose { manager?.removeTouchExplorationStateChangeListener(listener) }
    }
    return on
}

/**
 * Runs the wait and draws the dark dock over everything outside the picture.
 * Drawn last in the player, so its sink takes the waking touch before any
 * control, the picture's included. [interaction] is the screen's own record
 * of the viewer's last act; any change to it lights the dock.
 */
@Composable
internal fun DockDimLayer(
    dimmer: DockDimmer,
    armed: Boolean,
    interaction: Any?,
    stage: PlayerStage,
    title: String,
    positionMs: Long,
    durationMs: Long,
    touchpad: Boolean,
) {
    LaunchedEffect(armed, interaction, dimmer.activity, dimmer.touching) {
        dimmer.undim()
        if (armed && !dimmer.touching) {
            delay(DockDimAfterMs)
            dimmer.dim()
        }
    }
    if (stage !is PlayerStage.Tabletop) return
    val reduced = animationsReduced()
    val darkness by animateFloatAsState(
        targetValue = if (dimmer.dimmed) 1f else 0f,
        animationSpec = when {
            reduced -> snap()
            dimmer.dimmed -> tween(DimFadeDownMs)
            else -> tween(DimFadeUpMs)
        },
        label = "dock dimming",
    )
    if (darkness > 0f) {
        Box(
            Modifier.padding(top = stage.pictureBottom).fillMaxSize()
                .graphicsLayer { alpha = darkness }
                .background(Color.Black)
                .testTag(DockDimTag),
        ) {
            DarkDock(
                Modifier.padding(top = stage.dockTop - stage.pictureBottom)
                    .then(stage.companionTop?.takeIf { !touchpad }?.let { Modifier.height(it - stage.dockTop) } ?: Modifier.fillMaxSize()),
                title, positionMs, durationMs, touchpad,
            )
        }
    }
    if (dimmer.dimmed) {
        Box(
            Modifier.fillMaxSize().pointerInput(dimmer) {
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent()
                        event.changes.forEach { it.consume() }
                        if (event.changes.any { it.pressed }) dimmer.wake()
                    }
                }
            },
        )
    }
}

internal const val DockDimTag = "dock-dim"

/**
 * What stays readable in the dark: the title, the time left, a thin line,
 * the pause (or pad) outline and the hint. Nothing is clipped: where the
 * dock is too short, the hint goes first and then the outline.
 */
@Composable
private fun DarkDock(modifier: Modifier, title: String, positionMs: Long, durationMs: Long, touchpad: Boolean) {
    val known = durationMs > 0L
    @Composable
    fun Facts() {
        Text(
            title, color = DimInk, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (known) {
            Text(
                "${formatTime((durationMs - positionMs).coerceAtLeast(0L))} left",
                color = DimInk, style = MaterialTheme.typography.bodyMedium,
            )
            val fraction = (positionMs.toFloat() / durationMs).coerceIn(0f, 1f)
            Canvas(Modifier.widthIn(max = 560.dp).fillMaxWidth().height(2.dp)) {
                drawRect(DimLine.copy(alpha = 0.16f))
                drawRect(DimLine, size = size.copy(width = size.width * fraction))
            }
        }
    }
    val inset = modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 16.dp)
    if (touchpad) {
        Column(inset, horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically)) {
            Facts()
            Box(Modifier.weight(1f).fillMaxWidth()) {
                Canvas(Modifier.fillMaxSize()) {
                    val corner = 24.dp.toPx()
                    drawRoundRect(DimLine, cornerRadius = CornerRadius(corner, corner), style = Stroke(1.dp.toPx()))
                }
                FittingColumn(Modifier.fillMaxSize().padding(24.dp), keep = 0) { DimHint() }
            }
        }
    } else {
        FittingColumn(inset, keep = if (known) 3 else 1) {
            Facts()
            Canvas(Modifier.size(72.dp)) {
                val stroke = Stroke(1.5.dp.toPx())
                drawCircle(DimLine, style = stroke)
                val bar = size.width * 0.08f
                val tall = size.height * 0.34f
                val top = (size.height - tall) / 2f
                listOf(-1f, 1f).forEach { side ->
                    val left = size.width / 2f + side * size.width * 0.09f - bar / 2f
                    drawRoundRect(DimLine, Offset(left, top), androidx.compose.ui.geometry.Size(bar, tall), CornerRadius(bar / 3f), style = stroke)
                }
            }
            DimHint(Modifier.padding(top = 4.dp))
        }
    }
}

/**
 * A centred column, 12 dp apart, that leaves out its last children one by
 * one until the rest fit, never fewer than the first [keep]; nothing in it
 * is clipped or squeezed.
 */
@Composable
private fun FittingColumn(modifier: Modifier, keep: Int, content: @Composable () -> Unit) {
    Layout(content, modifier) { measurables, constraints ->
        val gap = 12.dp.roundToPx()
        val loose = constraints.copy(minWidth = 0, minHeight = 0, maxHeight = Constraints.Infinity)
        val placeables = measurables.map { it.measure(loose) }
        fun height(count: Int) = placeables.take(count).sumOf { it.height } + gap * (count - 1).coerceAtLeast(0)
        var count = placeables.size
        while (count > keep && height(count) > constraints.maxHeight) count--
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        layout(width, height) {
            var y = ((height - height(count)) / 2).coerceAtLeast(0)
            placeables.take(count).forEach {
                it.placeRelative((width - it.width) / 2, y)
                y += it.height + gap
            }
        }
    }
}

@Composable
private fun DimHint(modifier: Modifier = Modifier) {
    Text(
        "Touch anywhere to bring the controls back",
        color = DimInk, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center, modifier = modifier,
    )
}

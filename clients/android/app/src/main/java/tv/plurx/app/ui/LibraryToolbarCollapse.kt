package tv.plurx.app.ui

import android.content.Context
import android.view.accessibility.AccessibilityManager
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import kotlin.math.roundToInt

/**
 * How far a phone's library toolbar has scrolled off the top: it leaves with
 * the posters and returns on the first scroll back, wherever the list is.
 *
 * The toolbar is not an item of the list. As one it was rebuilt or disposed
 * with the titles, taking the focused chip, the search field and the keyboard
 * with it. Here it stays composed and only gives up its height.
 */
internal class LibraryToolbarCollapse(
    /** Pixels the list can still scroll, as last laid out; infinite when its last item is out of sight. */
    private val roomBelow: () -> Float,
) : NestedScrollConnection {
    /** Pixels scrolled off, from 0 (all of it shows) to [height]. */
    var hidden by mutableFloatStateOf(0f)
        private set
    var height = 0f
        private set
    private var laidOutHidden = 0

    /**
     * Records the toolbar's measured height and answers how much of it to cut
     * off. A toolbar that was gone stays gone when turning the phone, or the
     * group index arriving, changes its height.
     */
    fun layOut(measured: Int, held: Boolean): Int {
        if (height > 0f && hidden >= height && measured.toFloat() != height) hidden = measured.toFloat()
        height = measured.toFloat()
        laidOutHidden = if (held) 0 else hidden.roundToInt().coerceIn(0, measured)
        return laidOutHidden
    }

    /** While either is true the toolbar stays whole and takes no scroll. */
    var held = false
    var focusInside = false
        set(value) { field = value; if (value) show() }

    fun show() { hidden = 0f }

    override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
        if (held || focusInside) return Offset.Zero
        // Hiding the toolbar uses up the list's own room, pixel for pixel. With
        // less of it than the toolbar is tall, the toolbar would stop half cut
        // off, so the list scrolls under a whole one instead.
        if (available.y < 0f && roomBelow() + laidOutHidden < height - 1f) return Offset.Zero
        val before = hidden
        hidden = (before - available.y).coerceIn(0f, height)
        return Offset(0f, before - hidden)
    }
}

/**
 * Draws the toolbar less what [collapse] has scrolled off. [held] keeps all of
 * it on screen, as does focus inside it, so no control is ever used unseen.
 * Touch exploration holds it too: a screen reader is offered no way to scroll
 * back from the top of a list, so a toolbar gone from there would stay gone.
 */
@Composable
internal fun CollapsingLibraryToolbar(collapse: LibraryToolbarCollapse, hold: Boolean, content: @Composable () -> Unit) {
    val held = hold || touchExplorationOn()
    SideEffect { collapse.held = held }
    LaunchedEffect(collapse, held) { if (held) collapse.show() }
    Box(
        Modifier
            .clipToBounds()
            .layout { measurable, constraints ->
                val toolbar = measurable.measure(constraints)
                val off = collapse.layOut(toolbar.height, held)
                layout(toolbar.width, toolbar.height - off) { toolbar.place(0, -off) }
            }
            .onFocusChanged { collapse.focusInside = it.hasFocus },
    ) { content() }
}

/** Whether TalkBack or another touch-exploring screen reader is on, as it changes. */
@Composable
private fun touchExplorationOn(): Boolean {
    val context = LocalContext.current
    val manager = remember(context) { context.getSystemService(Context.ACCESSIBILITY_SERVICE) as? AccessibilityManager } ?: return false
    var on by remember(manager) { mutableStateOf(manager.isTouchExplorationEnabled) }
    DisposableEffect(manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { on = it }
        manager.addTouchExplorationStateChangeListener(listener)
        on = manager.isTouchExplorationEnabled
        onDispose { manager.removeTouchExplorationStateChangeListener(listener) }
    }
    return on
}

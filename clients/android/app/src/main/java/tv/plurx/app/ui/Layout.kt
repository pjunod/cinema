package tv.plurx.app.ui

import android.content.res.Configuration
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

enum class FormFactor { Compact, Expanded, Television }

@Composable
@ReadOnlyComposable
fun currentFormFactor(): FormFactor {
    val configuration = LocalConfiguration.current
    val television = configuration.uiMode and Configuration.UI_MODE_TYPE_MASK ==
        Configuration.UI_MODE_TYPE_TELEVISION
    return when {
        television -> FormFactor.Television
        configuration.screenWidthDp >= 600 -> FormFactor.Expanded
        else -> FormFactor.Compact
    }
}

fun FormFactor.horizontalPadding(): Dp = when (this) {
    FormFactor.Compact -> 20.dp
    FormFactor.Expanded -> 32.dp
    FormFactor.Television -> 56.dp
}

/**
 * Whether the window is a phone's, upright or sideways, so a toolbar above a
 * list gives its height back while the list scrolls. A sideways phone is wide
 * enough to be [FormFactor.Expanded]; what it lacks is height, and 480 dp is
 * where Android's compact window height ends. A tablet keeps its toolbar, and
 * a television's has to stay where a remote's focus can reach it.
 */
@Composable
@ReadOnlyComposable
fun toolbarScrollsAway(): Boolean = when (currentFormFactor()) {
    FormFactor.Compact -> true
    FormFactor.Expanded -> LocalConfiguration.current.screenHeightDp < 480
    FormFactor.Television -> false
}

/** How far the shell's side menu already holds content off the screen's start edge. */
val LocalShellStartInset = staticCompositionLocalOf { 0.dp }

/** What a shell's navigation takes from the edges of a page it shows on. */
internal data class ShellRoom(val start: Dp = 0.dp, val top: Dp = 0.dp, val bottom: Dp = 0.dp, val navigationBar: Boolean = false)

/**
 * Where the shell puts a page. Each page takes its own place
 * (MainActivity's ViewerPage) instead of the NavHost placing them all by the
 * page on top: a player then has the whole window from its first frame, while
 * the page it opened from stays beside the navigation until it has gone.
 * Before, both were laid out beside a tablet's rail and widened together when
 * the rail left, which moved and resized the picture as it opened.
 */
internal class ShellPlacement(
    /** What the navigation takes from a page it shows on. */
    val room: ShellRoom = ShellRoom(),
    /** What Encore's floating navigation covers of such a page ([LocalShellInsets]). */
    val covered: MarqueeInsets = MarqueeInsets(),
    /** How much of [room]'s and [covered]'s top is taken now: a tablet's top bar gives it back as it tucks away. */
    val topShown: () -> Float = { 1f },
    /** Whether the navigation shows on the page with this route. */
    val showsOn: (String?) -> Boolean = { false },
)

internal val LocalShellPlacement = staticCompositionLocalOf { ShellPlacement() }

/**
 * The one horizontal edge every page starts its content at, when the layout
 * names one (ENCORE-DESIGN-CONTRACT.md §3, "One edge"). Null keeps each
 * page's own margin: [horizontalPadding], and [mediaRowSide] for rows.
 */
val LocalPageEdge = staticCompositionLocalOf<Dp?> { null }

@Composable
@ReadOnlyComposable
internal fun pageSide(): Dp = LocalPageEdge.current ?: currentFormFactor().horizontalPadding()

@Composable
@ReadOnlyComposable
internal fun rowSide(): Dp = LocalPageEdge.current ?: mediaRowSide(currentFormFactor(), LocalShellStartInset.current)

/**
 * The side margin of a [tv.plurx.app.ui.components.MediaRow]. A television may
 * crop the outer 48 dp (UI design reference §3), so rows line up with the
 * screen's title and grid there, unless a side menu already holds them clear.
 */
internal fun mediaRowSide(formFactor: FormFactor, shellStart: Dp): Dp =
    if (formFactor == FormFactor.Television && shellStart < 48.dp) formFactor.horizontalPadding() else 20.dp

/** How wide a poster is in a row on this screen, and at least how wide in a grid. */
@Composable
@ReadOnlyComposable
internal fun posterWidth(size: tv.plurx.app.data.PosterSize): Dp =
    (size.widthDp * (if (LocalEncoreTouch.current) encorePosterScale() else currentFormFactor().posterScale())).dp

/**
 * Poster widths are phone sizes; this fits them to each screen. A television
 * reports a 960x540 dp canvas (a phone is 800+ dp tall), so phone-sized
 * posters already fill far more of it: Small at the old 1.25x stood 210 dp
 * tall, half the screen, and the grid showed one row. At 0.575x a Small
 * poster and its title take a quarter of the screen height, and even Extra
 * large leaves room for two full rows below the toolbar.
 */
fun FormFactor.posterScale(): Float = when (this) {
    FormFactor.Compact -> 1f
    FormFactor.Expanded -> 1.08f
    FormFactor.Television -> 0.575f
}

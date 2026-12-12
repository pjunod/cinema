package tv.plurx.app.ui

import android.content.res.Configuration
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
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

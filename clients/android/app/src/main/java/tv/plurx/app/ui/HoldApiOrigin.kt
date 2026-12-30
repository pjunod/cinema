package tv.plurx.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import tv.plurx.app.data.Session

/** Keeps the API origin on its node while the calling screen is open. */
@Composable
internal fun HoldApiOrigin() {
    DisposableEffect(Unit) {
        val hold = Session.holdOrigin()
        onDispose { hold.close() }
    }
}

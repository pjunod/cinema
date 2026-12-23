package tv.plurx.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner

/**
 * Whether some screen inside the shell is showing edge-to-edge video.
 *
 * The shell decides its chrome from the route, but a route cannot say that
 * Live TV has gone full screen: that is state inside the screen. Before this
 * holder the shell kept its tab pill, rail and their inset around a "full
 * screen" picture, and drew them inside the picture-in-picture window. A
 * screen claims the holder while its video is full bleed, and the shell hides
 * its chrome while any claim is held (UI design reference §3, "all static
 * chrome hides during playback").
 *
 * Claims are keyed by owner so two screens composed at once (a navigation
 * transition) cannot release each other's claim.
 */
@Stable
class ImmersiveChrome {
    private val owners = mutableStateListOf<Any>()

    val active: Boolean get() = owners.isNotEmpty()

    fun claim(owner: Any) {
        if (owner !in owners) owners.add(owner)
    }

    fun release(owner: Any) {
        owners.remove(owner)
    }
}

/**
 * Whether the Meridian or Marquee shell draws its chrome (tab pill, rail or
 * bar) and reserves its inset. Standard has no shell. Full-screen routes hide
 * it by name; a screen whose full screen is its own state hides it with an
 * [ImmersiveChrome] claim.
 */
internal fun shellChromeVisible(primaryShell: Boolean, immersive: Boolean, route: String, remoteRoute: String?): Boolean =
    primaryShell && !immersive &&
        !(route == "shared-libraries" && remoteRoute in setOf("playback", "tracks")) &&
        FULL_SCREEN_ROUTE_PREFIXES.none { route.startsWith(it) }

private val FULL_SCREEN_ROUTE_PREFIXES = listOf("player/", "offline/", "reader/", "pdf-reader/", "offline-book/", "photo/")

/** Provided by the shell. The default is a holder no shell reads. */
val LocalImmersiveChrome = staticCompositionLocalOf { ImmersiveChrome() }

/**
 * Marks this screen's video as full bleed while [active]: the shell hides its
 * chrome and the system bars hide. The claim is dropped when [active] turns
 * false or the screen leaves composition.
 */
@Composable
fun ImmersiveSurface(active: Boolean) {
    val chrome = LocalImmersiveChrome.current
    val owner = remember { Any() }
    DisposableEffect(chrome, owner, active) {
        if (active) chrome.claim(owner)
        onDispose { chrome.release(owner) }
    }
    if (active) ImmersiveSystemBars()
}

/**
 * Hides the status and navigation bars while composed, and restores them on
 * dispose. Re-applies on window focus and resume, because the system shows
 * the bars again after a dialog, the notification shade or a return from
 * another app.
 */
@Composable
fun ImmersiveSystemBars() {
    val activity = androidx.activity.compose.LocalActivity.current ?: return
    val lifecycleOwner = LocalLifecycleOwner.current

    DisposableEffect(activity, lifecycleOwner) {
        val window = activity.window
        val decorView = window.decorView
        val insetsController = WindowCompat.getInsetsController(window, decorView)
        var active = true

        val enterImmersiveMode = Runnable {
            if (!active) return@Runnable
            WindowCompat.setDecorFitsSystemWindows(window, false)
            insetsController.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            insetsController.hide(WindowInsetsCompat.Type.systemBars())
        }
        val focusListener = android.view.ViewTreeObserver.OnWindowFocusChangeListener { hasFocus ->
            if (hasFocus) decorView.post(enterImmersiveMode)
        }
        val lifecycleObserver = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) decorView.post(enterImmersiveMode)
        }

        decorView.viewTreeObserver.addOnWindowFocusChangeListener(focusListener)
        lifecycleOwner.lifecycle.addObserver(lifecycleObserver)
        // Waiting for the decor view's next frame prevents the initial request from
        // being lost while Compose and PlayerView are still taking window focus.
        decorView.post(enterImmersiveMode)

        onDispose {
            active = false
            decorView.removeCallbacks(enterImmersiveMode)
            if (decorView.viewTreeObserver.isAlive) {
                decorView.viewTreeObserver.removeOnWindowFocusChangeListener(focusListener)
            }
            lifecycleOwner.lifecycle.removeObserver(lifecycleObserver)
            insetsController.show(WindowInsetsCompat.Type.systemBars())
            WindowCompat.setDecorFitsSystemWindows(window, true)
        }
    }
}

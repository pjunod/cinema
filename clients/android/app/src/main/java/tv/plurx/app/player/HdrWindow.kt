@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.content.pm.ActivityInfo
import android.os.Build
import android.view.Window
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.LocalConfiguration
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.Player
import androidx.media3.common.Tracks
import androidx.media3.common.VideoSize
import androidx.media3.exoplayer.ExoPlayer
import tv.plurx.app.data.DynamicRange

/**
 * Whether this window is showing an HDR picture, counted across the video
 * hosts. While it is, the window's colour mode is `COLOR_MODE_HDR`, which is
 * how an app tells Android its window holds HDR content.
 *
 * Without it Android sees only the picture's own layer. It raises the panel
 * for HDR when one HDR layer covers a share of the display that the maker
 * picks (`minimumHdrPercentOfScreen`; AOSP's default is half), and a 16:9
 * picture on an upright phone covers under a quarter, so its highlights were
 * held to the brightness of white text (Razr Ultra: 172 nits upright against
 * 803 on its side). The window, said to be HDR, is the layer that is counted.
 *
 * Asked for only where the display holds SDR at its own brightness beside
 * HDR ([holdsSdrBesideHdr]): elsewhere the platform would turn the request
 * into a wide-gamut window, which nothing here wants. Where the display's
 * colour mode is not wide-gamut the platform ignores the request.
 *
 * docs/clients/ANDROID-FOLDABLES.md, "HDR on an upright phone".
 */
internal class HdrWindow {
    private var claims by mutableIntStateOf(0)

    val showsHdr: Boolean get() = claims > 0

    fun claim() { claims += 1 }

    fun release() {
        check(claims > 0) { "HDR window released more often than claimed" }
        claims -= 1
    }
}

internal val LocalHdrWindow = staticCompositionLocalOf { HdrWindow() }

/** `Display.isHdrSdrRatioAvailable` is API 34; the display is the one the window is on now. */
internal fun holdsSdrBesideHdr(window: Window): Boolean =
    Build.VERSION.SDK_INT >= 34 && window.decorView.display?.isHdrSdrRatioAvailable == true

/** Keeps [window]'s colour mode in step with what the hosts under [content] show. One per window. */
@Composable
internal fun HdrWindowHost(
    window: Window?,
    state: HdrWindow = remember { HdrWindow() },
    capable: (Window) -> Boolean = ::holdsSdrBesideHdr,
    content: @Composable () -> Unit,
) {
    val hdr = state.showsHdr
    // A fold moves the window to another display; the configuration changes with it.
    val configuration = LocalConfiguration.current
    DisposableEffect(window, hdr, configuration) {
        window?.colorMode = if (hdr && capable(window)) ActivityInfo.COLOR_MODE_HDR else ActivityInfo.COLOR_MODE_DEFAULT
        onDispose { }
    }
    DisposableEffect(window) {
        onDispose { window?.colorMode = ActivityInfo.COLOR_MODE_DEFAULT }
    }
    CompositionLocalProvider(LocalHdrWindow provides state, content = content)
}

/**
 * Whether what is being decoded is HDR. The decoder wins over the server's
 * word, as in [renderedRange]; a stream that names no transfer (an HLS
 * variant may) leaves the server's answer standing.
 */
internal fun videoIsHdr(format: Format?, delivered: String?): Boolean {
    if (format == null) return false
    if (MimeTypes.VIDEO_DOLBY_VISION.equals(format.sampleMimeType, ignoreCase = true)) return true
    return when (val transfer = format.colorInfo?.colorTransfer) {
        null, Format.NO_VALUE -> delivered == DynamicRange.HDR10 || delivered == DynamicRange.HLG ||
            delivered == DynamicRange.DOLBY_VISION
        else -> transfer == C.COLOR_TRANSFER_ST2084 || transfer == C.COLOR_TRANSFER_HLG
    }
}

/**
 * The format the player is decoding, re-read when Media3 says the picture
 * changed. [key] is the player itself: a successor that takes over already
 * prepared has reported its tracks before any listener here hears it.
 */
@Composable
internal fun rememberVideoFormat(
    addListener: (Player.Listener) -> Unit,
    removeListener: (Player.Listener) -> Unit,
    key: Any?,
    read: () -> Format?,
): Format? {
    var format by remember(key) { mutableStateOf(read()) }
    DisposableEffect(key) {
        val listener = object : Player.Listener {
            override fun onTracksChanged(tracks: Tracks) { format = read() }
            override fun onVideoSizeChanged(videoSize: VideoSize) { format = read() }
            override fun onRenderedFirstFrame() { format = read() }
        }
        addListener(listener)
        format = read()
        onDispose { removeListener(listener) }
    }
    return format
}

/** Claims the window for HDR while this host shows an HDR picture. */
@Composable
internal fun HdrPicture(format: Format?, delivered: String? = null, shown: Boolean = true) {
    val window = LocalHdrWindow.current
    val hdr = shown && videoIsHdr(format, delivered)
    DisposableEffect(window, hdr) {
        if (hdr) window.claim()
        onDispose { if (hdr) window.release() }
    }
}

@Composable
internal fun HdrPicture(player: ExoPlayer?, shown: Boolean = true) {
    if (player == null) return
    HdrPicture(rememberVideoFormat(player::addListener, player::removeListener, player) { player.videoFormat }, shown = shown)
}

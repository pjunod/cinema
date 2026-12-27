@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.app.Activity
import android.content.pm.ActivityInfo
import android.graphics.Rect
import android.os.Build
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.media3.common.C
import androidx.media3.common.ColorInfo
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.Player
import androidx.media3.datasource.ByteArrayDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.ui.PlayerView
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test

/**
 * The window turning HDR and back under a playing picture: the platform
 * rebuilds the window's own buffers, and the picture's surface, a separate
 * layer, has to live through it. Only a real compositor can say it does, and
 * only on a display the mode is asked of; elsewhere this is skipped.
 */
class HdrWindowRenderingTest {
    @get:Rule val compose = createComposeRule()

    @Test fun thePictureKeepsItsSurfaceWhileTheWindowTurnsHdrAndBack() {
        assumeTrue(Build.VERSION.SDK_INT >= 35)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val bytes = instrumentation.context.assets.open("prepared-surface-green.mp4").use { it.readBytes() }
        val pq = Format.Builder().setSampleMimeType(MimeTypes.VIDEO_H265)
            .setColorInfo(ColorInfo.Builder().setColorTransfer(C.COLOR_TRANSFER_ST2084).build()).build()
        var claimed by mutableStateOf<Format?>(null)
        var destroyed = 0
        var capable = false
        lateinit var activity: Activity
        lateinit var player: ExoPlayer
        lateinit var view: PlayerView
        lateinit var surfaces: PreparedVideoSurfaces
        compose.setContent {
            activity = checkNotNull(LocalActivity.current)
            capable = holdsSdrBesideHdr(activity.window)
            HdrWindowHost(activity.window) {
                HdrPicture(claimed)
                AndroidView(modifier = Modifier.size(300.dp, 220.dp), factory = { context ->
                    player = ExoPlayer.Builder(context).build()
                    surfaces = checkNotNull(PreparedVideoSurfaces.create(true))
                    view = PlayerView(context).apply {
                        useController = false
                        keepScreenOn = true
                        this.player = surfaces.presenter(player)
                    }
                    (view.videoSurfaceView as SurfaceView).holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) = Unit
                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                        override fun surfaceDestroyed(holder: SurfaceHolder) { destroyed += 1 }
                    })
                    player.setMediaSource(ProgressiveMediaSource.Factory(
                        DataSource.Factory { ByteArrayDataSource(bytes) },
                    ).createMediaSource(MediaItem.fromUri("memory://prepared-surface-green.mp4")))
                    player.repeatMode = Player.REPEAT_MODE_ALL
                    player.prepare()
                    player.play()
                    view
                })
            }
        }
        try {
            val bounds = Rect()
            fun pictureDrawn() = compose.waitUntil(timeoutMillis = 15_000) {
                var decoded = false
                compose.runOnIdle {
                    decoded = player.videoSize.width == 1920 && player.isPlaying &&
                        view.videoSurfaceView?.getGlobalVisibleRect(bounds) == true
                }
                decoded && greenAt(bounds)
            }
            fun framesAdvance() {
                var before = 0
                compose.runOnIdle { before = player.videoDecoderCounters?.renderedOutputBufferCount ?: 0 }
                compose.waitUntil(timeoutMillis = 5_000) {
                    var now = 0
                    compose.runOnIdle { now = player.videoDecoderCounters?.renderedOutputBufferCount ?: 0 }
                    now > before + 5
                }
            }
            pictureDrawn()
            assumeTrue("this display is never asked for an HDR window", capable)
            for ((format, mode) in listOf(pq to ActivityInfo.COLOR_MODE_HDR, null to ActivityInfo.COLOR_MODE_DEFAULT)) {
                compose.runOnIdle { claimed = format }
                compose.runOnIdle { assertEquals(mode, activity.window.attributes.colorMode) }
                framesAdvance()
                pictureDrawn()
                assertTrue("frames still reach the screen", greenAt(bounds))
            }
            assertEquals("the picture's surface was never torn down", 0, destroyed)
        } finally {
            compose.runOnIdle {
                view.player = null
                surfaces.release()
                player.release()
            }
        }
    }

    private fun greenAt(bounds: Rect): Boolean {
        val screenshot = InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot() ?: return false
        try {
            val color = screenshot.getPixel(bounds.centerX(), bounds.centerY())
            return android.graphics.Color.green(color) > 150 &&
                android.graphics.Color.red(color) < 80 && android.graphics.Color.blue(color) < 80
        } finally {
            screenshot.recycle()
        }
    }
}

@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.content.pm.ActivityInfo
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.media3.common.C
import androidx.media3.common.ColorInfo
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.Player
import androidx.media3.common.Tracks
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.DynamicRange

/** When the window says it shows HDR. That a phone then raises its panel needs the phone. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class HdrWindowTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private fun format(transfer: Int?, mime: String = MimeTypes.VIDEO_H265) = Format.Builder().setSampleMimeType(mime)
        .apply { if (transfer != null) setColorInfo(ColorInfo.Builder().setColorTransfer(transfer).build()) }.build()

    private val colorMode get() = compose.activity.window.attributes.colorMode

    @Test
    fun theDecoderDecidesAndSilenceLeavesTheServersAnswer() {
        assertTrue(videoIsHdr(format(C.COLOR_TRANSFER_ST2084), DynamicRange.SDR))
        assertTrue(videoIsHdr(format(C.COLOR_TRANSFER_HLG), null))
        assertTrue(videoIsHdr(format(null, MimeTypes.VIDEO_DOLBY_VISION), null))
        assertTrue(videoIsHdr(format(null), DynamicRange.HDR10))
        assertFalse(videoIsHdr(format(C.COLOR_TRANSFER_SDR), DynamicRange.HDR10))
        assertFalse(videoIsHdr(format(null), null))
        assertFalse("no picture yet", videoIsHdr(null, DynamicRange.HDR10))
    }

    @Test
    fun theWindowIsHdrOnlyWhileAnHdrPictureShows() {
        var playing by mutableStateOf<Format?>(null)
        var shown by mutableStateOf(true)
        compose.setContent {
            HdrWindowHost(compose.activity.window, capable = { true }) { HdrPicture(playing, shown = shown) }
        }
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_DEFAULT, colorMode)
        playing = format(C.COLOR_TRANSFER_ST2084)
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_HDR, colorMode)
        shown = false
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_DEFAULT, colorMode)
        shown = true
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_HDR, colorMode)
        playing = format(C.COLOR_TRANSFER_SDR)
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_DEFAULT, colorMode)
    }

    @Test
    fun twoHostsHoldTheWindowUntilTheLastLeaves() {
        var first by mutableStateOf(true)
        var second by mutableStateOf(true)
        compose.setContent {
            HdrWindowHost(compose.activity.window, capable = { true }) {
                if (first) HdrPicture(format(C.COLOR_TRANSFER_ST2084))
                if (second) HdrPicture(format(C.COLOR_TRANSFER_HLG))
            }
        }
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_HDR, colorMode)
        first = false
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_HDR, colorMode)
        second = false
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_DEFAULT, colorMode)
    }

    @Test
    fun aDisplayThatCannotHoldSdrBesideHdrIsNeverAsked() {
        compose.setContent {
            HdrWindowHost(compose.activity.window, capable = { false }) { HdrPicture(format(C.COLOR_TRANSFER_ST2084)) }
        }
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_DEFAULT, colorMode)
    }

    @Test
    fun theFormatIsReadAgainWhenThePictureChangesAndWhenThePlayerIsReplaced() {
        var decoding = format(C.COLOR_TRANSFER_ST2084)
        var player by mutableStateOf("first")
        val listeners = mutableListOf<Player.Listener>()
        var seen: Format? = null
        compose.setContent {
            seen = rememberVideoFormat({ listeners += it }, { listeners -= it }, player) { decoding }
        }
        compose.waitForIdle(); assertEquals(C.COLOR_TRANSFER_ST2084, seen?.colorInfo?.colorTransfer)
        // The same player moves to an SDR rendition.
        decoding = format(C.COLOR_TRANSFER_SDR)
        compose.runOnIdle { listeners.single().onTracksChanged(Tracks.EMPTY) }
        compose.waitForIdle(); assertEquals(C.COLOR_TRANSFER_SDR, seen?.colorInfo?.colorTransfer)
        // A prepared successor takes over without telling the listener anything.
        decoding = format(C.COLOR_TRANSFER_HLG)
        player = "successor"
        compose.waitForIdle(); assertEquals(C.COLOR_TRANSFER_HLG, seen?.colorInfo?.colorTransfer)
        assertEquals("the old player's listener is gone", 1, listeners.size)
    }

    @Test
    fun everyVideoHostClaimsAndTheWindowHasItsHost() {
        fun source(path: String) = java.io.File("src/main/java/tv/plurx/app/$path").readText()
        for (host in listOf("player/PlayerScreen.kt", "player/OfflinePlayerScreen.kt", "livetv/LiveTvScreen.kt", "librarychannels/LibraryChannelsScreen.kt")) {
            val text = source(host)
            assertEquals("$host: one claim per PlayerView", Regex("""\bPlayerView\(""").findAll(text).count(), Regex("""\bHdrPicture\(""").findAll(text).count())
        }
        assertTrue(source("MainActivity.kt").contains("HdrWindowHost(window)"))
        assertTrue("the library player follows a replaced player", source("player/PlayerScreen.kt").contains("controller::removePlayerListener, controller.player)"))
    }

    @Test
    fun aHostThatLeavesGivesTheWindowBack() {
        var open by mutableStateOf(true)
        compose.setContent {
            HdrWindowHost(compose.activity.window, capable = { true }) { if (open) HdrPicture(format(C.COLOR_TRANSFER_ST2084)) }
        }
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_HDR, colorMode)
        open = false
        compose.waitForIdle(); assertEquals(ActivityInfo.COLOR_MODE_DEFAULT, colorMode)
    }
}

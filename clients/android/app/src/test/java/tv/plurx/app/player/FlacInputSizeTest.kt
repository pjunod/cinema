@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.datasource.cache.CacheDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.mediacodec.MediaCodecInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** A lossless 7.1 block does not fit the decoder's own input buffer. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class FlacInputSizeTest {
    /** The header FFmpeg writes with the server's FLAC arguments, as Media3 hands it to the decoder. */
    private fun header(channelsAndBits: String) =
        ("664c6143" + "80000022" + "10001000" + "000000000000" + "0bb8" + channelsAndBits + "00000000" + "00".repeat(16))
            .chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    private val surround71 = header("0f70")
    private val surround51 = header("0b70")

    @Test
    fun theHeaderStatesTheLargestBlock() {
        assertEquals(42, surround71.size)
        // 4096 samples of 24-bit sound, stored whole, and room for headers.
        assertEquals(4096 * 8 * 3 + 512 + 256, flacMaxInputSize(surround71))
        assertEquals(4096 * 6 * 3 + 512 + 256, flacMaxInputSize(surround51))
        assertNull(flacMaxInputSize(null))
        assertNull(flacMaxInputSize(surround71.copyOf(41)))
        assertNull(flacMaxInputSize(ByteArray(42)))
    }

    @Test
    fun everyPlayersSoundRendererAsksForThatRoom() {
        for (role in PlayerRole.entries) {
            val player = PlurxPlayerBuilder(RuntimeEnvironment.getApplication(), role)
                .build(if (role == PlayerRole.Offline) CacheDataSource.Factory()
                    else OkHttpDataSource.Factory(okhttp3.OkHttpClient()))
            try {
                val sound = (0 until player.rendererCount).map(player::getRenderer)
                    .single { it.trackType == C.TRACK_TYPE_AUDIO }
                assertTrue(role.name, sound is PlurxAudioRenderer)
                assertEquals(role.name, 4096 * 8 * 3 + 512 + 256, askedOf(sound, MimeTypes.AUDIO_FLAC))
                assertEquals(role.name, Format.NO_VALUE, askedOf(sound, MimeTypes.AUDIO_E_AC3))
            } finally {
                player.release()
            }
        }
    }

    private fun askedOf(renderer: Any, mime: String): Any? {
        val format = Format.Builder().setSampleMimeType(mime).setChannelCount(8).setSampleRate(48_000)
            .setInitializationData(listOf(surround71)).build()
        val codec = MediaCodecInfo.newInstance("test.decoder", mime, mime, null, false, true, false, false, false)
        return PlurxAudioRenderer::class.java.getDeclaredMethod("getCodecMaxInputSize",
            MediaCodecInfo::class.java, Format::class.java, Array<Format>::class.java)
            .apply { isAccessible = true }.invoke(renderer, codec, format, arrayOf(format))
    }
}

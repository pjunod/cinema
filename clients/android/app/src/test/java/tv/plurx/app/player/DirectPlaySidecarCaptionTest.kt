@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.app.Application
import android.net.Uri
import android.os.Looper
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.Player
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.text.CueGroup
import androidx.media3.datasource.ByteArrayDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.TransferListener
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import tv.plurx.app.data.SubTrack
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.TimeUnit

/** Runs the real Media3 merge: a hand-built track list hid that it renames every format. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class DirectPlaySidecarCaptionTest {
    @Test fun aSavedTrackBesideADirectlyPlayedFileIsFoundAndDrawsItsCaption() {
        val saved = "a".repeat(64)
        val bodies = mapOf(
            "/film.wav" to silentWav(seconds = 2),
            "/saved.vtt" to vtt("saved caption"),
            "/provider.vtt" to vtt("provider caption"),
            "/legacy.vtt" to vtt("legacy caption"),
        )
        val item = MediaItem.Builder().setUri("https://fixture.invalid/film.wav").setSubtitleConfigurations(listOf(
            sidecar("provider.vtt", downloadedCaptionId(1, "provider:7")),
            sidecar("saved.vtt", downloadedCaptionId(2, saved)),
            sidecar("legacy.vtt", downloadedCaptionId(3)),
        )).build()
        val shown = mutableListOf<String>()
        var failure: Throwable? = null
        val player = ExoPlayer.Builder(RuntimeEnvironment.getApplication())
            .setMediaSourceFactory(DefaultMediaSourceFactory(DataSource.Factory { FixtureSource(bodies) })).build()
        try {
            player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
                .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true).build()
            player.addListener(object : Player.Listener {
                override fun onCues(cueGroup: CueGroup) { cueGroup.cues.mapTo(shown) { it.text.toString() } }
                override fun onPlayerError(error: androidx.media3.common.PlaybackException) { failure = error }
            })
            player.setMediaItem(item)
            player.prepare()
            await("tracks", { failure }) { player.currentTracks.groups.count { it.type == C.TRACK_TYPE_TEXT } == 3 }

            for ((track, caption) in listOf(
                stored(2, saved) to "saved caption",
                stored(1, "provider:7") to "provider caption",
                stored(3, null) to "legacy caption",
            )) {
                val target = player.storedTextTrack(track, directTransport = true)
                assertNotNull("${track.index} in ${player.currentTracks.groups.map { it.getTrackFormat(0).id }}", target)
                player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
                    .setOverrideForType(TrackSelectionOverride(target!!.first, target.second))
                    .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, false).build()
                await(caption, { failure }) { caption in shown }
            }
            assertEquals(listOf("saved caption", "provider caption", "legacy caption"), shown.distinct())
            assertNull(player.storedTextTrack(stored(4, "b".repeat(64)), directTransport = true))
            assertNull("a bare id suffix is not a match", player.currentTracks.sidecarTextTrack("7"))
        } finally {
            player.release()
        }
    }

    private fun stored(index: Long, id: String?) =
        SubTrack(index = index, codec = "webvtt", source = "downloaded", text = true, downloaded_subtitle_id = id)

    private fun sidecar(name: String, id: String) =
        MediaItem.SubtitleConfiguration.Builder(Uri.parse("https://fixture.invalid/$name"))
            .setId(id).setMimeType(MimeTypes.TEXT_VTT).setLanguage("en").build()

    private fun vtt(text: String) = "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\n$text\n".toByteArray()

    private fun await(what: String, failure: () -> Throwable?, ready: () -> Boolean) {
        val deadline = System.nanoTime() + 30_000_000_000L
        while (!ready() && System.nanoTime() < deadline) {
            failure()?.let { throw AssertionError("player failed waiting for $what", it) }
            // The player schedules its next pass on this clock, which only the test moves.
            shadowOf(Looper.getMainLooper()).idleFor(10, TimeUnit.MILLISECONDS)
            Thread.sleep(5)
        }
        assertTrue("timed out waiting for $what", ready())
    }

    private fun silentWav(seconds: Int): ByteArray {
        val data = 8_000 * 2 * seconds
        return ByteBuffer.allocate(44 + data).order(ByteOrder.LITTLE_ENDIAN)
            .put("RIFF".toByteArray()).putInt(36 + data).put("WAVEfmt ".toByteArray()).putInt(16)
            .putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(data).array()
    }

    private class FixtureSource(private val bodies: Map<String, ByteArray>) : DataSource {
        private var delegate: ByteArrayDataSource? = null
        override fun addTransferListener(listener: TransferListener) = Unit
        override fun getUri(): Uri? = delegate?.uri
        override fun open(spec: DataSpec): Long =
            ByteArrayDataSource(bodies.getValue(spec.uri.path.orEmpty())).also { delegate = it }.open(spec)
        override fun read(buffer: ByteArray, offset: Int, length: Int) = delegate!!.read(buffer, offset, length)
        override fun close() { delegate?.close(); delegate = null }
    }
}

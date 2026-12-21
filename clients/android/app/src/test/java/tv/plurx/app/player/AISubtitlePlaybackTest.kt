@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.app.Application
import android.net.Uri
import androidx.media3.common.C
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.TrackGroup
import androidx.media3.common.Tracks
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.hls.playlist.HlsMultivariantPlaylist
import androidx.media3.exoplayer.hls.playlist.HlsPlaylistParser
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.Headers.Companion.headersOf
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.ResponseBody
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import retrofit2.Response
import tv.plurx.app.data.*
import java.lang.reflect.Proxy

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class AISubtitlePlaybackTest {
    @Test fun media3ResolvesOnlyTheAdvertisedStoredRenditionInReorderedTextGroups() {
        fun master(secondId: String): HlsMultivariantPlaylist {
            val playlist = """
                #EXTM3U
                #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",NAME="English",LANGUAGE="en",URI="subs/0/index.m3u8?track_id=provider%3A7"
                #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",NAME="English (2)",LANGUAGE="en",URI="subs/1/prepared.m3u8?track_id=$secondId"
                #EXT-X-STREAM-INF:BANDWIDTH=800000,CODECS="avc1.42001e",SUBTITLES="subs"
                video.m3u8
            """.trimIndent()
            return HlsPlaylistParser().parse(Uri.parse("https://fixture.invalid/master.m3u8"),
                playlist.byteInputStream()) as HlsMultivariantPlaylist
        }
        val id = "a".repeat(64)
        val parsed = master(id)
        val groups = parsed.subtitles.reversed().map { row ->
            Tracks.Group(TrackGroup(row.name, row.format), false, intArrayOf(C.FORMAT_HANDLED), booleanArrayOf(false))
        }
        val tracks = Tracks(groups)
        assertEquals(groups[0].mediaTrackGroup to 0, tracks.exactTextTrack(parsed.storedSubtitleFormatId(id)!!))
        assertEquals(groups[1].mediaTrackGroup to 0, tracks.exactTextTrack(parsed.storedSubtitleFormatId("provider:7")!!))
        assertNull(master("provider%3A7").storedSubtitleFormatId("provider:7"))
        assertNull(parsed.storedSubtitleFormatId("removed"))
    }

    @Test fun aViewerWaitingForTheFirstCaptionPollsEverySecond() {
        assertEquals(1_000L, aiCuePollMs("queued", null, 0, 600_000))
        assertEquals(1_000L, aiCuePollMs("working", null, 600_000, 600_000))
        assertEquals(2_000L, aiCuePollMs("working", null, 640_000, 600_000))
        assertEquals(1_000L, aiCuePollMs("working", 620_000, 640_000, 600_000))
        assertEquals(2_000L, aiCuePollMs("complete", null, 0, 600_000))
    }

    @Test fun transientRenewalStillReadsCuesAndASlowSeekWindowDoesNotPinThePlayhead() = runBlocking {
        val firstRead = CompletableDeferred<Unit>()
        val finishRead = CompletableDeferred<Unit>()
        val released = CompletableDeferred<Unit>()
        val windows = mutableListOf<Long>()
        val renewals = mutableListOf<Long>()
        val releases = mutableListOf<Pair<String, String>>()
        fun response(body: String) = Response.success(body.toResponseBody("application/json".toMediaType()),
            headersOf("Content-Type", "application/json"))
        val unused = Proxy.newProxyInstance(PlurxApi::class.java.classLoader, arrayOf(PlurxApi::class.java)) { _, method, _ ->
            error("Unexpected API call ${method.name}")
        } as PlurxApi
        val api = object : PlurxApi by unused {
            override suspend fun aiSubtitleViewer(id: String, body: AISubtitleViewer): Response<ResponseBody> {
                renewals += body.position_ms
                return Response.error(503, """{"code":"busy","message":"Try again"}""".toResponseBody())
            }
            override suspend fun aiSubtitleCues(id: String, from: Long, to: Long): Response<ResponseBody> {
                windows += from
                if (windows.size == 1) {
                    firstRead.complete(Unit)
                    finishRead.await()
                    return response("""{"state":"working","ready_to_ms":640000,"cues":[]}""")
                }
                return Response.error(409, """{"code":"source_changed","message":"Source changed"}""".toResponseBody())
            }
        }
        val player = Proxy.newProxyInstance(ExoPlayer::class.java.classLoader, arrayOf(ExoPlayer::class.java)) { _, method, _ ->
            if (method.name == "getPlaybackParameters") PlaybackParameters.DEFAULT else error("Unexpected player call ${method.name}")
        } as ExoPlayer
        val playback = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        val intent = ProgressiveCaptionIntent()
        var actual = 20_000L
        val captions = ProgressiveCaptions({ api }, this, this, 41, intent, { 0L }, { actual }, { it },
            { player }, { true }, aiPosition = { playback.positionForPlaybackIntent(actual) })
        val selection = AISubtitlePlayback(41, AISubtitleStart("create", target = "en", playback_id = "viewer", audio_index = 0)) { id, owner ->
            releases += id to owner
            released.complete(Unit)
        }
        intent.ai = selection
        selection.started(AISubtitleOperation("work", "working", 0.0, route = "audio"))
        val pending = playback.beginSeek(600_000, actual)
        captions.viewerSeek()
        try {
            captions.resumeAI { _, _, _ -> fail("Unfinished subtitle attached"); false }
            withTimeout(5_000) { firstRead.await() }
            playback.markExecuted(pending.sequence, observedAtMs = 1_000)
            assertTrue(playback.presentedInPlace(pending.sequence))
            actual = 603_000
            finishRead.complete(Unit)
            withTimeout(5_000) { released.await() }
            assertEquals(listOf(590_000L, 593_000L), windows)
            assertEquals(listOf(600_000L, 603_000L), renewals)
            assertFalse(captions.aiSelected)
        } finally { finishRead.complete(Unit); captions.release() }
        assertEquals(listOf("work" to "viewer"), releases)
    }
}

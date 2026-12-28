@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@file:Suppress("DEPRECATION")

package tv.plurx.app.player

import android.content.Context
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.DefaultAudioSink
import java.lang.reflect.Proxy
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.time.Duration
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock

/**
 * On a Ugoos AM9 Pro (2026-12-27) seven quick rewinds turned a 4K Dolby
 * Vision film into a 1080p conversion. The box held the tunnelled sound
 * output of an abandoned seek for 2 s and refused each new one. Media3 never
 * tried again, although the output came free 1.3 s after the last refusal,
 * and the app read the refusal as sound the device cannot play.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class AudioOutputReleasesTest {
    private val context: Context = RuntimeEnvironment.getApplication()
    private val pcm = Format.Builder().setSampleMimeType(MimeTypes.AUDIO_RAW).setPcmEncoding(C.ENCODING_PCM_16BIT)
        .setChannelCount(2).setSampleRate(48_000).build()
    private val listener = Proxy.newProxyInstance(
        AudioSink.Listener::class.java.classLoader, arrayOf(AudioSink.Listener::class.java),
    ) { _, _, _ -> null } as AudioSink.Listener

    private fun <T> Looper.run(block: () -> T): T =
        FutureTask(block).also { Handler(this).post(it) }.get(10, TimeUnit.SECONDS)

    /** Media3's sink; its first [refusals] opens fail as the box's did. */
    private fun sink(refusals: Int = 0): AudioSink {
        var left = refusals
        val provider = DefaultAudioSink.AudioTrackProvider { config, attributes, session, owner ->
            if (left-- > 0) throw UnsupportedOperationException("Cannot create AudioTrack")
            DefaultAudioSink.AudioTrackProvider.DEFAULT.getAudioTrack(config, attributes, session, owner)
        }
        return DefaultAudioSink.Builder(context).setAudioTrackProvider(provider).build()
    }

    private fun AudioSink.start() {
        setListener(listener)
        configure(pcm, 0, null)
        play()
    }

    private fun samples() = ByteBuffer.allocateDirect(4_096).order(ByteOrder.nativeOrder())

    private fun eventually(what: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        while (!condition()) {
            assertTrue(what, System.nanoTime() < deadline)
            Thread.sleep(5)
        }
    }

    /** What closing a player does to its sink, on its own thread. */
    private fun close(looper: Looper, sink: AudioSink) = looper.run { sink.reset(); sink.release() }

    @Test
    fun aSoundTrackRefusedOnceIsOpenedAgainAfterAnEarlierPlayerClosed() {
        val releases = AudioOutputReleases()
        val first = PlaybackThread(releases)
        val firstSink = first.watch(sink())
        first.looper.run { firstSink.start(); firstSink.handleBuffer(samples(), 0, 1) }
        assertEquals(1, releases.held(first.looper))
        // A seek lets the output go; the next sample opens another.
        first.looper.run { firstSink.flush(); firstSink.handleBuffer(samples(), 0, 1) }
        eventually("the seek's old output is released") { releases.held(first.looper) == 1 }
        close(first.looper, firstSink)
        eventually("the closed player's output is released") { releases.held(first.looper) == 0 }
        eventually("and its thread ends with it") { !first.looper.thread.isAlive }

        val second = PlaybackThread(releases)
        val secondSink = second.watch(sink(refusals = 1))
        val buffer = samples()
        second.looper.run { secondSink.start(); secondSink.handleBuffer(buffer, 0, 1) }
        assertEquals("the device refused it", 0, releases.held(second.looper))
        ShadowSystemClock.advanceBy(Duration.ofMillis(60))
        second.looper.run { secondSink.handleBuffer(buffer, 0, 1) }
        assertEquals("Media3 tried again", 1, releases.held(second.looper))
        close(second.looper, secondSink)
        eventually("the second thread ends too") { !second.looper.thread.isAlive }
    }

    @Test
    fun aPlayerThatOpenedNoSoundEndsItsThreadAtOnce() {
        val thread = PlaybackThread(AudioOutputReleases())
        val sink = thread.watch(sink())
        thread.looper.run { sink.setListener(listener) }
        close(thread.looper, sink)
        eventually("nothing to wait for") { !thread.looper.thread.isAlive }
    }

    @Test
    fun aFailedOpenIsJudgedOnlyOnceTheOutputsItWaitsForAreReleased() = runTest {
        val threads = List(3) { HandlerThread("player-$it").apply { start() } }
        val (player, earlier, other) = threads.map { it.looper }
        val releases = AudioOutputReleases()
        // Another player still in use holds its own output; nobody waits for it.
        releases.opened(other)
        assertTrue(releases.awaitReleased(player))
        // The seek before this one, and the film before this one.
        releases.opened(player)
        releases.opened(earlier)
        releases.lettingGo(earlier)
        // It opened another since, which it is using.
        releases.opened(earlier)
        val waiting = async { releases.awaitReleased(player) }
        advanceTimeBy(2_000)
        releases.released(player)
        runCurrent()
        assertFalse("the earlier film's first output is not released", waiting.isCompleted)
        releases.released(earlier)
        runCurrent()
        assertTrue(waiting.isCompleted)
        assertTrue(waiting.await())
        // An output that never comes back does not hold the viewer.
        releases.opened(player)
        val stuck = async { releases.awaitReleased(player) }
        advanceTimeBy(SOUND_OUTPUT_RELEASE_LIMIT_MS + 1)
        assertTrue(stuck.isCompleted)
        assertFalse(stuck.await())
        threads.forEach { it.quit() }
    }

    @Test
    fun everyPlayerRunsOnAThreadItsSinkReportsTo() {
        val builder = java.io.File("src/main/java/tv/plurx/app/player/PlurxPlayerBuilder.kt").readText()
        assertTrue(builder.contains(".setPlaybackLooper(playbackThread.looper)"))
        assertTrue(builder.contains("playbackThread = playbackThread,"))
        assertTrue(builder.contains("?.let(playbackThread::watch)"))
        val factory = java.io.File("src/main/java/tv/plurx/app/player/PreparedFrameRenderersFactory.kt").readText()
        assertTrue(factory.contains("?.let(playbackThread::watch)"))
    }
}

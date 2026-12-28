@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.os.HandlerThread
import android.os.Looper
import android.os.Process
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withTimeoutOrNull

/**
 * How long earlier sound outputs may take to be released before a failed open
 * is judged without them. A Ugoos AM9 Pro (2026-12-27) holds a tunnelled
 * output for 2 s when a seek takes its picture away; an output that never
 * comes back must not leave the viewer waiting for it.
 */
internal const val SOUND_OUTPUT_RELEASE_LIMIT_MS = 3_000L

/**
 * The sound outputs every player has opened and Android has not yet released.
 *
 * A device can keep an output busy after the player lets go of it, and refuse
 * a new one until then. Media3 knows: it holds its next try until no release
 * is outstanding. A failed open says nothing about the device before that.
 *
 * Players are known by their playback looper. Any thread.
 */
internal class AudioOutputReleases {
    private class Outputs(var held: Int = 0, var releasing: Int = 0)

    private val players = mutableMapOf<Looper, Outputs>()
    private val changes = MutableStateFlow(0L)

    fun opened(player: Looper) = change { players.getOrPut(player) { Outputs() }.held++ }

    fun released(player: Looper) = change {
        val outputs = players[player] ?: return@change
        outputs.held--
        if (outputs.releasing > 0) outputs.releasing--
        if (outputs.held <= 0) players.remove(player)
    }

    /** [player] sought, stopped or closed: whatever it holds now is on its way out. */
    fun lettingGo(player: Looper) = change { players[player]?.let { it.releasing = it.held } }

    fun held(player: Looper): Int = synchronized(players) { players[player]?.held ?: 0 }

    private fun change(block: () -> Unit) {
        synchronized(players) { block() }
        changes.update { it + 1 }
    }

    /**
     * Asked about a [player] whose sound track failed to open: it has no
     * output in use, so everything it holds is being released. Another
     * player's output counts once that player has let go of it.
     */
    private fun outstanding(player: Looper): Boolean = synchronized(players) {
        players.any { (looper, outputs) -> looper === player || outputs.releasing > 0 }
    }

    /** Waits for the releases [player]'s next open depends on, at most [limitMs]. */
    suspend fun awaitReleased(player: Looper, limitMs: Long = SOUND_OUTPUT_RELEASE_LIMIT_MS): Boolean =
        withTimeoutOrNull(limitMs) { changes.first { !outstanding(player) } } != null

    companion object {
        val process = AudioOutputReleases()
    }
}

/**
 * One player's playback thread, kept until its sound outputs are released.
 *
 * Media3 1.10.1 counts outstanding releases for the whole process and lowers
 * the count on the thread of the player that owned the output, if that thread
 * is still alive. The thread it makes itself ends with the player, some 20 ms
 * before the release runs. So closing a player that had sound left the count
 * up for good, and from then on a sound track that failed to open was never
 * tried again: on a Ugoos AM9 Pro (2026-12-20, 2026-12-27) the player sat
 * buffering over media it had in hand. This thread outlives the player by its
 * last release, which is where that count comes down.
 */
internal class PlaybackThread(private val releases: AudioOutputReleases = AudioOutputReleases.process) {
    // The priority Media3 gives the thread it makes itself.
    private val thread = HandlerThread("ExoPlayer:Playback", Process.THREAD_PRIORITY_AUDIO).apply { start() }
    val looper: Looper = thread.looper

    // Playback thread only.
    private var closed = false

    /** [sink], with this thread told what it opens, releases and when its player closes. */
    fun watch(sink: AudioSink): AudioSink = object : ForwardingAudioSink(sink) {
        override fun setListener(listener: AudioSink.Listener) = super.setListener(
            forwardingSinkListener(
                listener,
                opened = { releases.opened(looper) },
                released = {
                    releases.released(looper)
                    endWhenReleased()
                },
            ),
        )

        override fun flush() {
            super.flush()
            releases.lettingGo(looper)
        }

        override fun reset() {
            super.reset()
            releases.lettingGo(looper)
        }

        // Media3 resets a renderer, which lets go of its output, before this.
        override fun release() {
            super.release()
            closed = true
            endWhenReleased()
        }
    }

    private fun endWhenReleased() {
        if (closed && releases.held(looper) == 0) thread.quitSafely()
    }
}

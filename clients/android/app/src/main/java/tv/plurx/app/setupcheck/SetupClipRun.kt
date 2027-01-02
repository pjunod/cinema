@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.setupcheck

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.analytics.AnalyticsListener
import androidx.media3.exoplayer.audio.AudioSink
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import tv.plurx.app.data.AudioOutputRoute
import tv.plurx.app.data.Caps
import tv.plurx.app.data.deviceAudioSummary
import tv.plurx.app.player.AudioTrackOutput
import tv.plurx.app.player.PlayerRole
import tv.plurx.app.player.PlurxPlayerBuilder
import tv.plurx.app.player.VideoDecoderEvidence

/** How a clip ended. Only a clip that played to its end is worth a question. */
internal sealed interface ClipEnd {
    data class Played(val observed: List<SetupObserved>) : ClipEnd
    data class Failed(val why: String) : ClipEnd
}

/** One playing of one clip. Making one starts it, so only a press may make one. */
internal interface SetupClipRun {
    /** What a surface shows; null for a run with nothing to draw. */
    val player: ExoPlayer?
    val playing: Boolean
    /** Null while it plays. */
    val end: ClipEnd?
    fun togglePlay()
    /** Reads what the player does not announce. Called a few times a second while it plays. */
    suspend fun sample()
    /** Stops the clip and lets the decoder and the sound output go. Safe to call twice. */
    fun release()
}

/**
 * The clip in the player films use: the same builder, role, renderers and
 * sound attributes, with the packaged file in place of a server. A clip has
 * sound or a picture and never both, so tunnelling, which needs both, is the
 * one part of a television's film path it does not exercise.
 */
internal class MediaSetupClipRun(context: Context, private val check: SetupCheck) : SetupClipRun, AnalyticsListener, Player.Listener {
    private val app = context.applicationContext
    private val display = context
    private val decoder = VideoDecoderEvidence()
    private var seen = ClipSample()
    private var route: AudioOutputRoute? = null
    private var released = false

    override var playing by mutableStateOf(true)
        private set
    override var end: ClipEnd? by mutableStateOf(null)
        private set

    override val player: ExoPlayer = PlurxPlayerBuilder(context, PlayerRole.Finite)
        .build(DefaultDataSource.Factory(app), videoDecoderEvidence = decoder)
        .also {
            it.addAnalyticsListener(this)
            it.addListener(this)
            it.setMediaItem(MediaItem.fromUri("asset:///${check.clip}"))
            it.prepare()
            it.play()
        }

    override fun togglePlay() {
        if (!released && end == null) { if (player.playWhenReady) player.pause() else player.play() }
    }

    override fun onPlayWhenReadyChanged(playWhenReady: Boolean, reason: Int) { playing = playWhenReady }

    override fun onRenderedFirstFrame() {
        seen = seen.copy(firstFrame = true)
        readPicture()
    }

    override fun onAudioDecoderInitialized(eventTime: AnalyticsListener.EventTime, decoderName: String, initializedTimestampMs: Long, initializationDurationMs: Long) {
        seen = seen.copy(soundDecoder = decoderName)
    }

    override fun onAudioTrackInitialized(eventTime: AnalyticsListener.EventTime, audioTrackConfig: AudioSink.AudioTrackConfig) {
        seen = seen.copy(soundTrack = with(audioTrackConfig) { AudioTrackOutput(encoding, sampleRate, channelConfig, offload, tunneling) })
    }

    override fun onPlayerError(error: PlaybackException) =
        finish(ClipEnd.Failed("This device could not play the clip (${error.errorCodeName})."))

    override fun onPlaybackStateChanged(playbackState: Int) {
        if (playbackState != Player.STATE_ENDED) return
        readPicture()
        finish(clipPlayed(check, seen))
    }

    private fun readPicture() {
        if (check.sound || released) return
        seen = seen.copy(
            videoDecoder = decoder.name ?: seen.videoDecoder,
            videoDecoderMime = decoder.codecMimeType ?: seen.videoDecoderMime,
            transfer = player.videoFormat?.colorInfo?.colorTransfer?.takeIf { it > 0 } ?: seen.transfer,
        )
    }

    override suspend fun sample() {
        if (released || end != null) return
        readPicture()
        if (check.sound) {
            val now = withContext(Dispatchers.IO) { Caps.audioOutputRoute(app) }
            if (released || end != null) return
            val before = route
            if (now != null && before != null && now.devices != before.devices) {
                return finish(ClipEnd.Failed("The sound output changed during the clip. Choose the one you want, then play it again."))
            }
            route = now ?: before
            seen = seen.copy(soundRoute = deviceAudioSummary(now) ?: seen.soundRoute)
        } else {
            val (mode, types) = withContext(Dispatchers.IO) {
                runCatching { Caps.currentDisplay(display)?.mode?.fact() }.getOrNull() to Caps.displayHdrTypes(display)
            }
            seen = seen.copy(displayMode = mode ?: seen.displayMode, hdrTypes = types)
        }
    }

    private fun finish(how: ClipEnd) {
        if (released || end != null) return
        player.pause()
        end = how
    }

    override fun release() {
        if (released) return
        released = true
        playing = false
        player.release()
    }
}

/**
 * A clip that ran to its end. The player also reaches the end when it found
 * nothing it could show or play, and then there is nothing to ask about.
 */
internal fun clipPlayed(check: SetupCheck, sample: ClipSample): ClipEnd = when {
    check.sound && sample.soundTrack == null -> ClipEnd.Failed("The clip ended without opening a sound output on this device.")
    !check.sound && !sample.firstFrame -> ClipEnd.Failed("The clip ended without showing a picture on this device.")
    else -> ClipEnd.Played(observations(check, sample))
}

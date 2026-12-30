@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.content.Context
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.TransferListener
import androidx.media3.datasource.cache.CacheDataSource
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.Renderer
import android.os.Handler
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.trackselection.DefaultTrackSelector

/** The caller supplies the transport; the role selects only player behavior. */
internal enum class PlayerRole { Finite, Successor, LiveTv, LibraryChannel, Offline, Audio }

/** The attributes every plurx player plays under. */
internal val PLURX_MEDIA_AUDIO_ATTRIBUTES: AudioAttributes = AudioAttributes.Builder()
    .setUsage(C.USAGE_MEDIA)
    .setContentType(C.AUDIO_CONTENT_TYPE_MOVIE)
    .build()

/**
 * Audio focus, and pausing when the output becomes noisy, belong to the one
 * player the viewer hears. A prepared successor plays silently before its
 * switch; if it requested focus, the platform would take focus away from the
 * player on screen and Media3 would pause it — a quality change that freezes
 * the picture it was meant to replace without a gap.
 */
internal fun handlesAudioFocus(role: PlayerRole): Boolean = role != PlayerRole.Successor

/**
 * Television tunneling belongs to the finite player alone. A tunneled pipeline
 * claims the device's hardware A/V sync, and a television's audio HAL keeps
 * one: on the Google TV Streamer, a parked tunneled successor opening its audio
 * output invalidated the incumbent's HW_AV_SYNC stream, which froze the
 * incumbent short of the meeting point until the overlap bound abandoned the
 * switch. A successor therefore primes untunneled and keeps serving untunneled
 * after its commit.
 */
internal fun requestsTunneling(role: PlayerRole, television: Boolean): Boolean =
    role == PlayerRole.Finite && television

/** The one player capability that focus ownership moves. */
internal fun interface AudioFocusOwner {
    fun ownAudioFocus(owns: Boolean)
}

internal fun ExoPlayer.asAudioFocusOwner(): AudioFocusOwner = AudioFocusOwner { owns ->
    setAudioAttributes(PLURX_MEDIA_AUDIO_ATTRIBUTES, owns)
    setHandleAudioBecomingNoisy(owns)
}

/**
 * Move focus from the player going silent to the player becoming audible.
 * The release is issued first, but each player applies it on its own
 * playback thread, so the platform may still see the new request before the
 * old abandon; a late loss on the outgoing player is harmless because it is
 * already paused (commit) or being retired (rollback).
 */
internal fun handOverAudioFocus(from: AudioFocusOwner, to: AudioFocusOwner) {
    from.ownAudioFocus(false)
    to.ownAudioFocus(true)
}

/**
 * The prepared-handoff view of the same ownership. [handOverAudioFocus] is the
 * one move; this adds the staged successor (it never requests focus) and the
 * rollback, whose failed successor stays parked behind the surface overlap
 * until it is collected, up to the overlap bound. Losing focus alone left it
 * playing and audible over the restored player, so it is paused and muted
 * before focus moves back. The caller reads any viewer volume it carries over
 * before this runs.
 */
internal fun interface AudioFocusHandling { fun handle(owned: Boolean) }

internal object PreparedAudioFocus {
    fun stage(successor: AudioFocusHandling) = successor.handle(false)
    fun move(from: AudioFocusHandling, to: AudioFocusHandling) =
        handOverAudioFocus(AudioFocusOwner { from.handle(it) }, AudioFocusOwner { to.handle(it) })

    fun rollback(failed: AudioFocusHandling, failedOutput: PlaybackSilencing, restored: AudioFocusHandling) {
        failedOutput.silence()
        move(failed, restored)
    }
}

internal fun interface PlaybackSilencing { fun silence() }

internal fun ExoPlayer.audioFocusHandling(): AudioFocusHandling {
    val owner = asAudioFocusOwner()
    return AudioFocusHandling { owner.ownAudioFocus(it) }
}

internal fun ExoPlayer.playbackSilencing() = PlaybackSilencing { volume = 0f; playWhenReady = false }

/**
 * One construction path for every player. In particular, Offline still has a
 * cache-only source with no account-bearing upstream, and only finite players
 * request television tunneling ([requestsTunneling]).
 */
@UnstableApi
internal class PlurxPlayerBuilder(private val context: Context, private val role: PlayerRole) {
    fun build(
        dataSource: DataSource.Factory,
        audioLanguage: String? = null,
        transferListener: TransferListener? = null,
        continuousSources: ContinuousSourceRegistry? = null,
        continuousOutput: ContinuousOutputEvidence? = null,
        videoDecoderEvidence: VideoDecoderEvidence? = null,
        tunnelingRefusals: TunnelingRefusals = TunnelingRefusals(),
    ): ExoPlayer {
        require(role != PlayerRole.Offline || dataSource is CacheDataSource.Factory) {
            "Offline playback requires a cache-only data source"
        }
        val source = if (transferListener == null) {
            dataSource
        } else {
            require(dataSource is OkHttpDataSource.Factory) {
                "The progressive transfer listener requires an OkHttp data source"
            }
            dataSource.setTransferListener(transferListener)
        }
        val selector = (if (continuousSources == null) DefaultTrackSelector(context)
            else DefaultTrackSelector(context, ContinuousTrackSelectionFactory(continuousSources::binding))).apply {
            parameters = buildUponParameters()
                .setPreferredAudioLanguage(audioLanguage)
                .setTunnelingEnabled(requestsTunneling(role, isTelevision(this@PlurxPlayerBuilder.context)))
                .apply {
                    // Continuous quality is the server's reservation; Media3's
                    // display-size filter would drop a reserved rendition
                    // larger than the screen and leave the selection without
                    // its track. Only decoder support may exclude one. The
                    // controller's ordinary sessions publish one variant, which
                    // that filter never removes.
                    if (continuousSources != null && role in setOf(PlayerRole.Finite, PlayerRole.Successor)) {
                        clearViewportSizeConstraints()
                    }
                }
                .apply {
                    // Controller-managed playback owns subtitle selection.
                    // Live TV, library channels and offline HLS need Media3 to
                    // discover and render the text renditions in their playlists.
                    if (role in setOf(PlayerRole.Finite, PlayerRole.Successor, PlayerRole.Audio)) {
                        setPreferredTextLanguage(null)
                        setSelectUndeterminedTextLanguage(false)
                        setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true)
                    }
                }
                .build()
        }
        val playbackThread = PlaybackThread()
        val renderers = (if (role in setOf(PlayerRole.Finite, PlayerRole.Successor))
            PreparedFrameRenderersFactory(context, continuousOutput, videoDecoderEvidence,
                playbackThread = playbackThread,
                // Each answer asks the system for the present output; a player
                // that never requests tunnelling has no use for it.
                refusesTunneling = if (!requestsTunneling(role, isTelevision(context))) null else context.applicationContext.let { app ->
                    { format -> TunnelingMemory.refuses(app, format, tunnelingRefusals) }
                }) else object : DefaultRenderersFactory(context) {
                    override fun buildAudioRenderers(
                        context: Context, extensionRendererMode: Int, mediaCodecSelector: MediaCodecSelector,
                        enableDecoderFallback: Boolean, audioSink: AudioSink, eventHandler: Handler,
                        eventListener: AudioRendererEventListener, out: ArrayList<Renderer>,
                    ) {
                        out.add(PlurxAudioRenderer(context, codecAdapterFactory, mediaCodecSelector,
                            enableDecoderFallback, eventHandler, eventListener, audioSink) { false })
                    }
                    override fun buildAudioSink(context: Context, enableFloatOutput: Boolean, enableAudioTrackPlaybackParams: Boolean) =
                        super.buildAudioSink(context, enableFloatOutput, enableAudioTrackPlaybackParams)?.let(playbackThread::watch)
                })
            .setEnableDecoderFallback(true)
        val ordinaryLoadControl = playbackLoadControl(
            context,
            live = role == PlayerRole.LiveTv,
            role = when (role) {
                PlayerRole.Successor -> BufferRole.Successor
                PlayerRole.LiveTv -> BufferRole.Live
                else -> BufferRole.Incumbent
            },
        )
        val loadControl = continuousSources?.let { sources ->
            ContinuousLoadControl(ordinaryLoadControl, continuousOutput?.allocations) { id, timeline -> sources.binding(id, timeline) != null }
        } ?: ordinaryLoadControl
        val player = ExoPlayer.Builder(context)
            .setPlaybackLooper(playbackThread.looper)
            .setLoadControl(loadControl)
            .setTrackSelector(selector)
            .setRenderersFactory(renderers)
            .setMediaSourceFactory(DefaultMediaSourceFactory(source))
            .setAudioAttributes(PLURX_MEDIA_AUDIO_ATTRIBUTES, handlesAudioFocus(role))
            .setHandleAudioBecomingNoisy(handlesAudioFocus(role))
            .build()
        if (role == PlayerRole.Audio) player.setWakeMode(C.WAKE_MODE_NETWORK)
        return player
    }
}

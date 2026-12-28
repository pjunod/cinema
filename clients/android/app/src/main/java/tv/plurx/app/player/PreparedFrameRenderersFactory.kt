@file:androidx.annotation.OptIn(
    androidx.media3.common.util.UnstableApi::class,
    androidx.media3.common.util.ExperimentalApi::class,
)
@file:Suppress("DEPRECATION")

package tv.plurx.app.player

import android.content.Context
import android.media.MediaFormat
import android.os.Handler
import android.os.Looper
import java.nio.ByteBuffer
import androidx.media3.exoplayer.mediacodec.MediaCodecAdapter
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import androidx.media3.exoplayer.audio.AudioRendererEventListener
import androidx.media3.exoplayer.audio.DefaultAudioSink
import androidx.media3.exoplayer.audio.MediaCodecAudioRenderer
import androidx.media3.exoplayer.RendererCapabilities
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.video.MediaCodecVideoRenderer
import androidx.media3.exoplayer.video.VideoFrameMetadataListener
import androidx.media3.exoplayer.video.VideoRendererEventListener

/** Keep the pinned default renderer policy, including TV tunneling for the
 * finite player ([requestsTunneling]); a successor is untunneled. The tunneled
 * hardware callback supplies frame PTS where tunneling is on; the normal path
 * reports item-local PTS. */
internal class PreparedFrameRenderersFactory(
    context: Context,
    private val continuousOutput: ContinuousOutputEvidence? = null,
    private val videoDecoderEvidence: VideoDecoderEvidence? = null,
    /** Asked on the playback thread for each sound format a selection considers. */
    private val refusesTunneling: ((Format) -> Boolean)? = null,
    private val playbackThread: PlaybackThread,
) : DefaultRenderersFactory(context) {
    override fun buildAudioRenderers(
        context: Context, extensionRendererMode: Int, mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean, audioSink: AudioSink, eventHandler: Handler,
        eventListener: AudioRendererEventListener, out: ArrayList<Renderer>,
    ) {
        if (refusesTunneling == null || extensionRendererMode != EXTENSION_RENDERER_MODE_OFF) {
            super.buildAudioRenderers(context, extensionRendererMode, mediaCodecSelector,
                enableDecoderFallback, audioSink, eventHandler, eventListener, out)
            return
        }
        out.add(RefusedTunnelingAudioRenderer(context, codecAdapterFactory, mediaCodecSelector,
            enableDecoderFallback, eventHandler, eventListener, audioSink, refusesTunneling))
    }
    override fun getCodecAdapterFactory(): MediaCodecAdapter.Factory {
        val original = super.getCodecAdapterFactory()
        return continuousOutput?.let { ContinuousCodecAdapterFactory(original, it) } ?: original
    }
    override fun buildVideoRenderers(
        context: Context, extensionRendererMode: Int, mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean, eventHandler: Handler,
        eventListener: VideoRendererEventListener, allowedVideoJoiningTimeMs: Long,
        out: ArrayList<Renderer>,
    ) {
        // This application uses the bundled codec renderer. Preserve extension
        // selection if another construction path explicitly asks for it.
        if (extensionRendererMode != EXTENSION_RENDERER_MODE_OFF) {
            super.buildVideoRenderers(context, extensionRendererMode, mediaCodecSelector,
                enableDecoderFallback, eventHandler, eventListener, allowedVideoJoiningTimeMs, out)
            return
        }
        val builder = MediaCodecVideoRenderer.Builder(context)
            .setCodecAdapterFactory(codecAdapterFactory)
            .setMediaCodecSelector(mediaCodecSelector)
            .setAllowedJoiningTimeMs(allowedVideoJoiningTimeMs)
            .setEnableDecoderFallback(enableDecoderFallback)
            .setEventHandler(eventHandler)
            .setEventListener(eventListener)
            .setMaxDroppedFramesToNotify(50)
            .experimentalSetParseAv1SampleDependencies(true)
            .experimentalSetLateThresholdToDropDecoderInputUs(
                MediaCodecVideoRenderer.DEFAULT_LATE_THRESHOLD_TO_DROP_DECODER_INPUT_US)
            .setEnableDurationToProgressUs(false)
        out.add(PreparedFrameVideoRenderer(builder, continuousOutput, videoDecoderEvidence))
    }
    override fun buildAudioSink(context: Context, enableFloatOutput: Boolean, enableAudioTrackPlaybackParams: Boolean): AudioSink? =
        buildEvidenceSink(context, enableFloatOutput, enableAudioTrackPlaybackParams)?.let(playbackThread::watch)
    private fun buildEvidenceSink(context: Context, enableFloatOutput: Boolean, enableAudioTrackPlaybackParams: Boolean): AudioSink? {
        val evidence = continuousOutput ?: return super.buildAudioSink(context, enableFloatOutput, enableAudioTrackPlaybackParams)
        val outputProvider = ContinuousAudioTrackProvider(evidence)
        val sink = DefaultAudioSink.Builder(context)
            .setEnableFloatOutput(enableFloatOutput)
            .setEnableAudioOutputPlaybackParameters(enableAudioTrackPlaybackParams)
            .setAudioTrackProvider(outputProvider)
            .build()
        return object : ForwardingAudioSink(sink) {
            private var offsetUs = C.TIME_UNSET
            private var audioOwner: Any? = null
            override fun setListener(listener: AudioSink.Listener) {
                super.setListener(forwardingSinkListener(listener, released = outputProvider::released))
            }
            override fun setOutputStreamOffsetUs(outputStreamOffsetUs: Long) {
                super.setOutputStreamOffsetUs(outputStreamOffsetUs)
                offsetUs = outputStreamOffsetUs
                audioOwner = evidence.owner()
            }
            override fun getCurrentPositionUs(sourceEnded: Boolean): Long {
                val position = super.getCurrentPositionUs(sourceEnded)
                if (position != AudioSink.CURRENT_POSITION_NOT_SET) preparedItemFramePositionUs(position, offsetUs)?.let {
                    evidence.emit(ContinuousOutputEvidence.Event.AudioHead(it), audioOwner)
                }
                return position
            }
            override fun flush() { super.flush(); evidence.emit(ContinuousOutputEvidence.Event.AudioSinkFlushed, audioOwner) }
            override fun reset() { super.reset(); evidence.emit(ContinuousOutputEvidence.Event.AudioSinkFlushed, audioOwner) }
            override fun release() { super.release(); evidence.emit(ContinuousOutputEvidence.Event.AudioSinkFlushed, audioOwner) }
        }
    }
}

/**
 * Media3's sound renderer, except that it does not offer tunnelling for a
 * format whose tunnelled start is known to fail here ([refuses]).
 *
 * Media3 asks each renderer what it supports, and tunnels only what they all
 * support, before it opens anything. Turning the request off once the tracks
 * are known is too late: on a Ugoos AM9 Pro (2026-12-26) the tunnelled output
 * was opened and closed again 0.2 s later, and sound written to it in that
 * time would have taken the device's audio down.
 */
internal class RefusedTunnelingAudioRenderer(
    context: Context,
    codecAdapterFactory: MediaCodecAdapter.Factory,
    mediaCodecSelector: MediaCodecSelector,
    enableDecoderFallback: Boolean,
    eventHandler: Handler?,
    eventListener: AudioRendererEventListener?,
    audioSink: AudioSink,
    private val refuses: (Format) -> Boolean,
) : MediaCodecAudioRenderer(context, codecAdapterFactory, mediaCodecSelector, enableDecoderFallback,
    eventHandler, eventListener, audioSink) {
    override fun supportsFormat(mediaCodecSelector: MediaCodecSelector, format: Format): Int {
        val support = super.supportsFormat(mediaCodecSelector, format)
        if (RendererCapabilities.getTunnelingSupport(support) == RendererCapabilities.TUNNELING_NOT_SUPPORTED ||
            !refuses(format)) return support
        return support and RendererCapabilities.TUNNELING_SUPPORT_MASK.inv()
    }
}

/**
 * Every notice of [listener] passed on, with [opened] run before an opened
 * sound track is, and [released] before a released one.
 *
 * Each one is written out. `object : AudioSink.Listener by listener` forwards
 * only the interface's abstract members: Media3 declares the rest as Java
 * default methods, and a delegating object answers those with the empty
 * default. From 2026-10-02 to 2026-12-20 that dropped eight of the twelve on
 * every player with continuous-output evidence, which is every serving
 * player: a sound track opening, a sink error, the position starting to
 * advance, a change in what the output can play. Nothing failed; the app
 * never heard.
 */
internal fun forwardingSinkListener(
    listener: AudioSink.Listener,
    opened: () -> Unit = {},
    released: () -> Unit,
): AudioSink.Listener =
    object : AudioSink.Listener {
        override fun onPositionDiscontinuity() = listener.onPositionDiscontinuity()
        override fun onPositionAdvancing(playoutStartSystemTimeMs: Long) =
            listener.onPositionAdvancing(playoutStartSystemTimeMs)
        override fun onUnderrun(bufferSize: Int, bufferSizeMs: Long, elapsedSinceLastFeedMs: Long) =
            listener.onUnderrun(bufferSize, bufferSizeMs, elapsedSinceLastFeedMs)
        override fun onSkipSilenceEnabledChanged(skipSilenceEnabled: Boolean) =
            listener.onSkipSilenceEnabledChanged(skipSilenceEnabled)
        override fun onOffloadBufferEmptying() = listener.onOffloadBufferEmptying()
        override fun onOffloadBufferFull() = listener.onOffloadBufferFull()
        override fun onAudioSinkError(audioSinkError: Exception) = listener.onAudioSinkError(audioSinkError)
        override fun onAudioCapabilitiesChanged() = listener.onAudioCapabilitiesChanged()
        override fun onAudioTrackInitialized(audioTrackConfig: AudioSink.AudioTrackConfig) {
            opened()
            listener.onAudioTrackInitialized(audioTrackConfig)
        }
        override fun onAudioTrackReleased(audioTrackConfig: AudioSink.AudioTrackConfig) {
            released()
            listener.onAudioTrackReleased(audioTrackConfig)
        }
        override fun onSilenceSkipped() = listener.onSilenceSkipped()
        override fun onAudioSessionIdChanged(audioSessionId: Int) = listener.onAudioSessionIdChanged(audioSessionId)
    }

/** Media3's normal path already reports item-local PTS. Its tunneled path
 * reports codec timestamps through a different callback, before first render. */
private class PreparedFrameVideoRenderer(
    builder: MediaCodecVideoRenderer.Builder,
    private val continuousOutput: ContinuousOutputEvidence?,
    private val videoDecoderEvidence: VideoDecoderEvidence?,
) : MediaCodecVideoRenderer(builder) {
    private var decoderClaim: VideoDecoderEvidence.Claim? = null
    private var metadataListener: VideoFrameMetadataListener? = null
    private var decodedFormat: Format? = null
    private val actualFrames = ContinuousCodecFrames()
    private var observerEpoch: Long? = null

    private fun installActualFrameObserver() {
        val codec = codec ?: return
        if (configuration.tunneling || continuousOutput?.owner() == null) return
        val observedEpoch = actualFrames.epoch
        observerEpoch = observedEpoch
        val handler = Handler(checkNotNull(Looper.myLooper()))
        codec.setOnFrameRenderedListener({ _, timestampUs, _ ->
            // Post even on newer Android to avoid calling renderer or codec
            // code while the hardware callback may hold its codec lock.
            handler.post {
                actualFrames.rendered(timestampUs, observedEpoch)?.let { frame ->
                    continuousOutput.emit(ContinuousOutputEvidence.Event.Frame(frame.positionUs, frame.format, System.currentTimeMillis()), frame.owner)
                }
            }
        }, handler)
    }

    override fun onCodecInitialized(name: String, configuration: MediaCodecAdapter.Configuration, initializedTimestampMs: Long, initializationDurationMs: Long) {
        super.onCodecInitialized(name, configuration, initializedTimestampMs, initializationDurationMs)
        decoderClaim = videoDecoderEvidence?.initialized(name, configuration.codecInfo.codecMimeType)
        actualFrames.reset()
        installActualFrameObserver()
    }
    override fun processOutputBuffer(positionUs: Long, elapsedRealtimeUs: Long, codec: MediaCodecAdapter?, buffer: ByteBuffer?,
        bufferIndex: Int, bufferFlags: Int, sampleCount: Int, bufferPresentationTimeUs: Long, isDecodeOnlyBuffer: Boolean,
        isLastBuffer: Boolean, format: Format): Boolean {
        if (observerEpoch != actualFrames.epoch) installActualFrameObserver()
        continuousOutput?.owner()?.let { actualFrames.queued(bufferPresentationTimeUs, outputStreamOffsetUs, format, it, skippedFlushOffsetUs) }
        return super.processOutputBuffer(positionUs, elapsedRealtimeUs, codec, buffer, bufferIndex, bufferFlags,
            sampleCount, bufferPresentationTimeUs, isDecodeOnlyBuffer, isLastBuffer, format)
    }
    override fun resetCodecStateForFlush() {
        super.resetCodecStateForFlush()
        actualFrames.reset()
    }
    override fun onCodecReleased(name: String) {
        super.onCodecReleased(name)
        if (decoderClaim?.name == name) {
            videoDecoderEvidence?.released(decoderClaim)
            decoderClaim = null
        }
        actualFrames.reset()
    }
    override fun onPositionReset(positionUs: Long, joining: Boolean, sampleStreamIsResetToKeyFrame: Boolean) {
        super.onPositionReset(positionUs, joining, sampleStreamIsResetToKeyFrame)
        actualFrames.reset()
        installActualFrameObserver()
    }

    override fun handleMessage(messageType: Int, message: Any?) {
        if (messageType == Renderer.MSG_SET_VIDEO_FRAME_METADATA_LISTENER) {
            metadataListener = message as? VideoFrameMetadataListener
        }
        super.handleMessage(messageType, message)
    }

    override fun onOutputFormatChanged(format: Format, mediaFormat: MediaFormat?) {
        super.onOutputFormatChanged(format, mediaFormat)
        decodedFormat = format
    }

    override fun onProcessedTunneledBuffer(presentationTimeUs: Long) {
        // Resolve the format belonging to this timestamp, rather than the
        // latest format already queued to the decoder. No reflection or fork.
        updateOutputFormatForTime(presentationTimeUs)
        val itemPositionUs = preparedItemFramePositionUs(presentationTimeUs, outputStreamOffsetUs)
        val format = decodedFormat
        if (itemPositionUs != null && format != null) {
            continuousOutput?.emit(ContinuousOutputEvidence.Event.Frame(itemPositionUs, format, System.currentTimeMillis()), continuousOutput.owner())
            metadataListener?.onVideoFrameAboutToBeRendered(
                itemPositionUs, System.nanoTime(), format, codecOutputMediaFormat)
        }
        // This posts the ordinary first-render event after its PTS is retained.
        super.onProcessedTunneledBuffer(presentationTimeUs)
    }

    override fun onDisabled() {
        videoDecoderEvidence?.released(decoderClaim)
        decoderClaim = null
        decodedFormat = null
        super.onDisabled()
    }
}

internal fun preparedItemFramePositionUs(codecPositionUs: Long, streamOffsetUs: Long): Long? {
    if (codecPositionUs == C.TIME_UNSET || codecPositionUs == Long.MAX_VALUE || streamOffsetUs == C.TIME_UNSET) return null
    val position = try { Math.subtractExact(codecPositionUs, streamOffsetUs) } catch (_: ArithmeticException) { return null }
    return position.takeIf { it >= 0 }
}

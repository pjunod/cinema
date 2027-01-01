@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.data

import android.content.Context
import android.hardware.display.DisplayManager
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.os.Build
import android.util.Log
import android.view.Display
import androidx.media3.common.AudioAttributes
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.C
import androidx.media3.exoplayer.audio.AudioCapabilities
import androidx.media3.exoplayer.mediacodec.MediaCodecUtil
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.first
import tv.plurx.app.BuildConfig

internal data class CapabilitySnapshot(
    val legacyQuery: Map<String, String>,
    /** Probe evidence the server only logs; it rides every decision's query. */
    val diagnostics: Map<String, String>,
    val document: DeviceCaps,
    val audioOutputRoute: AudioOutputRoute?,
)

/** [channels] is the largest channel count the platform reports for the device, 0 when it reports none. */
data class AudioOutputDevice(val id: Int, val type: Int, val channels: Int = 0)
data class AudioOutputRoute(val devices: Set<AudioOutputDevice>, val activeMediaRoute: Boolean = true) {
    val present: Boolean get() = devices.isNotEmpty()
}

/**
 * Runtime playback capabilities for this device, sent to `/decision` so the
 * server only transcodes what this hardware can't play. Android's advantage
 * over browsers: ExoPlayer direct-plays MKV/TS and the SoC decoders handle
 * HEVC/AV1/DTS on capable devices — so most files come back direct-play or a
 * cheap copy-remux. HDR (and Dolby Vision) is only claimed on a display that
 * shows it, matching the server's tone-map-on-SDR rule.
 *
 * **Recompute this per `/decision` call, never cache it.** Audio support is a
 * property of the *active route*, not the box: re-plugging HDMI, power-cycling
 * an AVR, or switching to the TV's own speakers changes the truthful answer,
 * and a stale claim over-promises a bitstream nothing downstream can decode.
 * The probes are binder IPC, which is why [query] suspends onto IO.
 */
object Caps {

    private const val DOLBY_VISION_MIME = "video/dolby-vision"
    private const val LOG_TAG = "plurx-capabilities"
    private val VIDEO_CODEC_MIMES = mapOf(
        "video/avc" to "h264",
        "video/hevc" to "hevc",
        "video/av01" to "av1",
        "video/x-vnd.on2.vp9" to "vp9",
        // ATSC 1.0 is MPEG-2, and a television SoC decodes it in hardware.
        // Claiming it lets Live TV copy the broadcast instead of encoding it;
        // [videoCodecCaps] keeps the claim to hardware components.
        "video/mpeg2" to "mpeg2video",
        // MPEG-4 Part 2. Claimed from a hardware component only, and only for
        // the packagings Media3 reads it from ([PACKAGED_VIDEO]).
        "video/mp4v-es" to "mpeg4",
    )
    private val VIDEO_PROBE_SIZES = listOf(
        3840 to 2160,
        2560 to 1440,
        1920 to 1080,
        1280 to 720,
        854 to 480,
        640 to 360,
    )

    suspend fun query(context: Context): Map<String, String> = withContext(Dispatchers.IO) {
        probe(context).legacyQuery
    }

    /** One probe, two equivalent wire spellings. Re-run for every decision:
     * the active audio sink can change while the app remains open. */
    internal suspend fun snapshot(context: Context): CapabilitySnapshot =
        withContext(Dispatchers.IO) {
            probe(context, SettingsStore(context.applicationContext).flow.first().preferences.hdrDisplayPeak)
        }

    private fun probe(context: Context, peakOverride: HdrDisplayPeak = HdrDisplayPeak.Auto): CapabilitySnapshot {
        val codecs = try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        } catch (_: Exception) {
            emptyArray()
        }
        val decoderMimes = decoderMimes(codecs)
        val videoLimits = videoDecoderLimits(codecs).toMutableList()
        // AVC decoding is mandatory on Android. If a vendor registry is
        // temporarily unreadable, retain that baseline conservatively instead
        // of restoring the old, dangerous "codec present means uncapped 4K"
        // claim.
        if (videoLimits.none { it.codec == "h264" }) {
            videoLimits += VideoDecoderLimit("h264", 1080)
        }
        val video = videoCodecCaps(claimableDecoderLimits(videoLimits, Session.capabilityFeatures))

        val encodings = sinkEncodings(context)
        val sinkFacts = liveSinkFacts(context)
        PassthroughRefusals.process.forgetOld()
        val audioSinks = PassthroughRefusals.process.remaining(
            soundOutputKey(context, encodings),
            audioSinkClaims(decoderMimes, encodings, sinkFacts.aacChannels, dtsPaths(context), flacDecoderChannels(codecs)),
        )
        val audio = audioCodecClaims(audioSinks)

        val hdrTypes = displayHdrTypes(context)
        // Ask the same Media3 decoder selector that ExoPlayer uses. The raw
        // platform registry can omit aliases and device workarounds that
        // Media3 applies at playback time, which made capable Google TV boxes
        // under-report Dolby Vision and receive an SDR transcode instead.
        val dolbyVisionDecoderProbe = decoderDolbyVisionProbe()
        val rawDolbyVisionProfiles = dolbyVisionDecoderProbe.flatMap { it.levels.keys }.distinct()
        val dolbyVisionProfiles = dolbyVisionProfiles(rawDolbyVisionProfiles)
        val dolbyVision = dolbyVisionCaps(
            profiles = dolbyVisionProfiles,
            displaySupportsDolbyVision = HdrType.DOLBY_VISION in hdrTypes,
        )
        val diagnostics = capabilityDiagnostics(
            version = "${BuildConfig.VERSION_NAME}(${BuildConfig.VERSION_CODE})",
            hdrTypes = hdrTypes,
            decoders = dolbyVisionDecoderProbe,
            claimedProfiles = dolbyVisionProfiles,
        )

        val soc = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            socName(Build.SOC_MANUFACTURER, Build.SOC_MODEL)
        } else {
            ""
        }
        val result = video.queryParams() + mapOf(
            "client" to "android",
            "device" to Build.MODEL,
            "acodec" to audio.joinToString(","),
            // Media3's progressive extractors handle the audiobook containers
            // too. Leaving them out routes audio-only sources through the
            // video HLS machinery even when this device can play them raw.
            "container" to DIRECT_PLAY_CONTAINERS,
        ) + legacyPresentationClaims(video, hdrTypes) + dolbyVision + diagnostics
        Log.i(
            LOG_TAG,
            "model=${Build.MODEL} soc=$soc hdrTypes=${hdrTypes.sorted()} " +
                "audioSinks=${audioSinks.joinToString { "${it.codec}:${it.max_channels}${if (it.passthrough) "p" else ""}" }} " +
                "dvDecoders=${dolbyVisionDecoderProbe.map { it.name }} " +
                "dvLevels=${diagnostics["dvlevels"]} " +
                "rawDvProfiles=${rawDolbyVisionProfiles.sorted()} " +
                "claimedDvProfiles=$dolbyVisionProfiles caps=$result",
        )
        return CapabilitySnapshot(
            legacyQuery = result,
            diagnostics = diagnostics,
            audioOutputRoute = audioOutputRoute(context),
            document = capsDocument(
                video = video,
                displayAwareAuto = Session.displayAwareAuto,
                audio = audio,
                hdrTypes = hdrTypes,
                peak = displayPeak(displayDesiredMaxLuminance(context), peakOverride),
                decoderDolbyVisionProfiles = dolbyVisionProfiles,
                client = ClientInfo(
                    kind = "android",
                    build = BuildConfig.VERSION_CODE.toString().take(48),
                    ua = Build.MODEL.take(160),
                    soc = soc,
                ),
                audioSinks = audioSinks,
                hlsHevcSampleEntries = hlsHevcSampleEntries(context, video),
            ).let { document ->
                if (Session.decoderCompactionContract == DECODER_COMPACTION_CONTRACT && document.video.size <= MAX_CLIENT_DECODER_ENTRIES) {
                    document.copy(decoder_compaction = DECODER_COMPACTION_CONTRACT)
                } else {
                    if (document.video.size > MAX_CLIENT_DECODER_ENTRIES) Log.w(LOG_TAG, "decoder compaction exceeds contract: observed=${document.video.size} limit=$MAX_CLIENT_DECODER_ENTRIES")
                    document
                }
            },
        )
    }

    /**
     * The canonical audio claim for the route as it is now: the same
     * [audioSinkClaims] the decision document carries, so an unchanged route
     * gives an equal claim and a playing session can be compared with it.
     */
    internal suspend fun currentAudioSinkClaims(context: Context): List<AudioSinkClaim> =
        withContext(Dispatchers.IO) {
            val codecs = try {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            } catch (_: Exception) {
                emptyArray()
            }
            val encodings = sinkEncodings(context)
            PassthroughRefusals.process.remaining(
                soundOutputKey(context, encodings),
                audioSinkClaims(decoderMimes(codecs), encodings, liveSinkFacts(context).aacChannels, dtsPaths(context),
                    flacDecoderChannels(codecs)),
            )
        }

    private fun soundOutputKey(context: Context, encodings: Set<Int>) = SoundOutputKey(
        audioOutputRoute(context)?.devices.orEmpty().mapTo(mutableSetOf()) { it.type }, encodings,
    )

    /** The output in use would not play [codec]'s bitstream. False while an earlier refusal stands. */
    internal fun notePassthroughRefused(context: Context, codec: String): Boolean =
        PassthroughRefusals.process.refuse(soundOutputKey(context, sinkEncodings(context)), codec)

    /** The formats the output in use refused and which are not claimed now. */
    internal suspend fun refusedPassthrough(context: Context): Set<String> = withContext(Dispatchers.IO) {
        PassthroughRefusals.process.standing(soundOutputKey(context, sinkEncodings(context)))
    }

    // Require the active HDMI device and the actual player to agree on this
    // input. A Media3 fallback from DTS-HD to the core is not an MA path.
    private fun dtsPaths(context: Context): List<AudioPath> {
        if (Build.VERSION.SDK_INT < 33) return emptyList()
        return try {
            val device = activeOutputDevices(context).singleOrNull() ?: return emptyList()
            if (device.type !in HDMI_OUTPUT_TYPES) return emptyList()
            val attributes = AudioAttributes.Builder()
                .setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MOVIE).build()
            val player = AudioCapabilities.getCapabilities(context, attributes, device, emptyList())
            buildList {
                for (profile in device.audioProfiles) {
                    val ma = Build.VERSION.SDK_INT >= 34 && profile.format == AudioFormat.ENCODING_DTS_HD_MA
                    if (!ma && profile.format != AudioFormat.ENCODING_DTS) continue
                    val encoding = if (ma) AudioSinkEncoding.DTS_HD else AudioSinkEncoding.DTS
                    for (mask in profile.channelMasks) {
                        val layout = when (mask) {
                            AudioFormat.CHANNEL_OUT_5POINT1 -> "5.1"
                            AudioFormat.CHANNEL_OUT_7POINT1_SURROUND -> if (ma) "7.1" else continue
                            else -> continue
                        }
                        for (rate in profile.sampleRates) {
                            if (rate !in listOf(32000, 44100, 48000, 88200, 96000, 176400, 192000)) continue
                            val format = Format.Builder()
                                .setSampleMimeType(if (ma) MimeTypes.AUDIO_DTS_HD else MimeTypes.AUDIO_DTS)
                                .setChannelCount(Integer.bitCount(mask)).setSampleRate(rate).build()
                            val selected = player.getEncodingAndChannelConfigForPassthrough(format, attributes)
                            if (selected?.first != encoding || selected.second != mask) continue
                            add(AudioPath("passthrough", if (ma) "dts_hd_ma" else "dts_core", layout, rate, false))
                        }
                    }
                }
            }
        } catch (_: Exception) {
            emptyList()
        }
    }

    private fun decoderMimes(codecs: Array<MediaCodecInfo>): Set<String> = buildSet {
        codecs.forEach { info ->
            if (!info.isEncoder) info.supportedTypes.forEach { add(it.lowercase()) }
        }
    }

    /**
     * The most channels a FLAC decoder here takes, or null when none can be
     * read. Media3 opens a decoder that takes the sound's own count first.
     */
    internal fun flacDecoderChannels(codecs: Array<MediaCodecInfo>): Int? = codecs.filter { !it.isEncoder }
        .mapNotNull { info ->
            try {
                info.supportedTypes.firstOrNull { it.equals("audio/flac", ignoreCase = true) }
                    ?.let { info.getCapabilitiesForType(it).audioCapabilities?.maxInputChannelCount }
            } catch (_: Exception) {
                null
            }
        }.maxOrNull()

    /** The active media route on API 33+, with the available outputs as the older fallback. */
    internal fun audioOutputRoute(context: Context): AudioOutputRoute? = try {
        val manager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
        val devices: List<AudioDeviceInfo> = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            manager.getAudioDevicesForAttributes(
                android.media.AudioAttributes.Builder()
                    .setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                    .setContentType(android.media.AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build(),
            )
        } else {
            manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).toList()
        }
        AudioOutputRoute(
            devices.mapTo(mutableSetOf()) { AudioOutputDevice(it.id, it.type, it.channelCounts.maxOrNull() ?: 0) },
            activeMediaRoute = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU,
        )
    } catch (_: Exception) {
        // A failed route query is unknown, not proof that the output vanished.
        null
    }

    /**
     * What the live envelope says about the sink this device plays into,
     * beyond codec names: whether it may take interlaced video untouched,
     * and how many channels its AAC decode can actually reach.
     *
     * Television SoCs deinterlace in the video pipeline behind MediaCodec,
     * which is how every Android TV live-TV app direct-plays 480i/1080i
     * MPEG-2; a phone or tablet decoder weaves fields and shows combing, so
     * the claim follows the UI mode.
     *
     * The channel count is what the HDMI sink advertises for PCM
     * (`AudioDeviceInfo.channelCounts` on the HDMI/ARC/eARC output), floored
     * at stereo and capped at 5.1 (the most the server encodes). Media3's
     * `AudioCapabilities.maxChannelCount` is not that number: without an HDMI
     * plug intent it is a fixed 8, and on API 33+ it folds in AC-3/E-AC-3
     * passthrough masks, so it would claim 5.1 on earbuds. A handset is
     * stereo; a television with no HDMI device listed (the panel's own
     * speakers) is stereo too.
     */
    internal fun liveSinkFacts(context: Context): LiveSinkFacts {
        val television = try {
            val mode = context.resources.configuration.uiMode and
                android.content.res.Configuration.UI_MODE_TYPE_MASK
            mode == android.content.res.Configuration.UI_MODE_TYPE_TELEVISION
        } catch (_: Exception) {
            false
        }
        val channels = if (!television) {
            LiveSinkFacts.MIN_AAC_CHANNELS
        } else {
            try {
                hdmiPcmChannelsOf(activeOutputDevices(context))
            } catch (_: Exception) {
                LiveSinkFacts.MIN_AAC_CHANNELS
            }
        }
        return LiveSinkFacts(
            deinterlaces = television,
            aacChannels = channels.coerceIn(LiveSinkFacts.MIN_AAC_CHANNELS, LiveSinkFacts.MAX_AAC_CHANNELS),
        )
    }

    /**
     * The outputs media would play to now. On API 33+ that is the active
     * route, so Bluetooth headphones on a television are not mistaken for its
     * HDMI receiver; older releases can only list every output.
     */
    private fun activeOutputDevices(context: Context): List<AudioDeviceInfo> {
        val manager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            manager.getAudioDevicesForAttributes(
                android.media.AudioAttributes.Builder()
                    .setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                    .setContentType(android.media.AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build(),
            )
        } else {
            manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).toList()
        }
    }

    /** The widest PCM channel count an HDMI-class output device advertises, or stereo. */
    private fun hdmiPcmChannelsOf(devices: List<android.media.AudioDeviceInfo>): Int =
        hdmiPcmChannels(devices.filter { it.type in HDMI_OUTPUT_TYPES }.map { it.channelCounts.toList() })

    internal fun hdmiPcmChannels(hdmiChannelCounts: List<List<Int>>): Int =
        hdmiChannelCounts.flatten().maxOrNull() ?: LiveSinkFacts.MIN_AAC_CHANNELS

    private val HDMI_OUTPUT_TYPES = setOf(
        android.media.AudioDeviceInfo.TYPE_HDMI,
        android.media.AudioDeviceInfo.TYPE_HDMI_ARC,
        // TYPE_HDMI_EARC (API 31); the constant is stable across releases.
        30,
    )

    /** Keep every component/profile envelope; codec-wide maxima are legacy only.
     * Platform profile-level limits intersect the actual component's size/rate
     * support. They describe advertised support, not physical qualification. */
    private fun videoDecoderLimits(codecs: Array<MediaCodecInfo>): List<VideoDecoderLimit> =
        buildList {
            codecs.filterNot { it.isEncoder }.forEach { info ->
                info.supportedTypes.forEach typeLoop@{ advertisedType ->
                    val codec = VIDEO_CODEC_MIMES[advertisedType.lowercase()] ?: return@typeLoop
                    val capabilities = try {
                        info.getCapabilitiesForType(advertisedType)
                    } catch (_: Exception) { null } ?: return@typeLoop
                    val video = capabilities.videoCapabilities ?: return@typeLoop
                    val hardware = isHardwareAccelerated(info)
                    // Every Android playback path selects decoders through Media3,
                    // so the envelope claims only what Media3's selector admits
                    // for this component: its performance-point coverage, its
                    // rule for devices whose declared points are wrong, and its
                    // achievable-rate check. The platform ranges alone overstate
                    // (HEVC L5.1 gives 64.47 fps at 2160p against a declared
                    // 3840x2160@60 point, which Media3 refuses).
                    val admits = media3Admits(info, advertisedType, capabilities, hardware)
                    val sizes = VIDEO_PROBE_SIZES.filter { hardware || it.second <= SOFTWARE_VIDEO_MAX_HEIGHT }
                    val levels = capabilities.profileLevels.toList()
                    // Preserve unknown profile as unknown. The measured rectangle
                    // is still a geometry claim: without its width the server
                    // reads any width as admissible at this height.
                    if (levels.isEmpty()) {
                        val size = sizes.firstOrNull { (width, height) ->
                            runCatching { video.areSizeAndRateSupported(width, height, 30.0) }.getOrDefault(false) &&
                                admits(width, height, 30.0)
                        } ?: return@typeLoop
                        add(VideoDecoderLimit(codec, size.second, hardware,
                            maxWidth = widestAdmittedWidth(video, null, size, 30.0, admits)))
                    }
                    levels.forEach levelLoop@{ level ->
                        val profile = videoProfileName(codec, level.profile)
                        val profileVideo = runCatching {
                            MediaCodecInfo.CodecCapabilities.createFromProfileLevel(advertisedType, level.profile, level.level)
                                ?.videoCapabilities
                        }.getOrNull() ?: runCatching {
                            // Some platform builds have no synthetic capabilities for
                            // constrained AVC constants. The parent profile at the
                            // same level has the same coded-size and cadence limits;
                            // decoder admission still uses the actual component.
                            val levelProfile = when (profile) {
                                "constrainedbaseline" -> MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline
                                "constrainedhigh" -> MediaCodecInfo.CodecProfileLevel.AVCProfileHigh
                                else -> return@runCatching null
                            }
                            MediaCodecInfo.CodecCapabilities.createFromProfileLevel(advertisedType, levelProfile, level.level)
                                ?.videoCapabilities
                        }.getOrNull()
                        fun supports(size: Pair<Int, Int>, cadence: Double): Boolean = runCatching {
                            val (width, height) = size
                            video.areSizeAndRateSupported(width, height, cadence) &&
                                (profileVideo?.areSizeAndRateSupported(width, height, cadence) ?: (profile == null)) &&
                                admits(width, height, cadence)
                        }.getOrDefault(false)
                        // Unlike a successful query at one cadence, the platform
                        // ranges supply an advertised maximum for this rectangle.
                        // Intersect the component and profile-level envelopes, lower
                        // that to the highest rate Media3's selector admits, then
                        // round downward to a rational and verify that exact tuple.
                        fun measuredRate(size: Pair<Int, Int>): DecoderFrameRate? =
                            if (profile != null && profileVideo != null) {
                                runCatching {
                                    val upper = highestAcceptedRate(minOf(
                                        video.getSupportedFrameRatesFor(size.first, size.second).upper,
                                        profileVideo.getSupportedFrameRatesFor(size.first, size.second).upper,
                                    )) { rate -> admits(size.first, size.second, rate) }
                                    measuredDecoderFrameRate(upper) { cadence ->
                                        supports(size, cadence)
                                    }
                                }.getOrNull()
                            } else { null }
                        fun limitFor(size: Pair<Int, Int>, rate: DecoderFrameRate?, faster: Boolean): VideoDecoderLimit =
                            VideoDecoderLimit(
                                codec = codec, maxHeight = size.second, hardwareAccelerated = hardware,
                                profiles = profile?.let(::listOf).orEmpty(),
                                maxWidth = widestAdmittedWidth(video, profileVideo, size,
                                    rate?.let { it.numerator.toDouble() / it.denominator } ?: 30.0, admits),
                                maxFrameRate = rate,
                                fasterRaster = faster,
                            )
                        // The width is measured for every level, mapped profile or
                        // not, rate or not: it bounds the rectangle this decoder
                        // admits (a 1920x1080 Constrained High level must not admit
                        // a 2592x1080 scope rung). Only the rate depends on a
                        // mapped profile.
                        decoderLevelRectangles(sizes, ::supports, ::measuredRate).forEachIndexed { index, (size, rate) ->
                            add(limitFor(size, rate, faster = index > 0))
                        }
                    }
                }
            }
        }

    /**
     * The rectangles one decoder profile level claims: the largest that plays
     * at 30 with its measured rate, then each smaller one that carries a
     * common fast cadence the largest cannot.
     *
     * Coded size and cadence trade off inside a decoder, whatever the codec
     * or profile: a component that vouches for 2160p30 and 1080p60 has its
     * largest rectangle at 30, and a claim of that rectangle alone sends
     * 1080p60 to a transcode. This takes no profile on purpose; the extra
     * rectangles were once written for constrained AVC only. A level with no
     * measured rate (an unmapped profile) claims one rectangle that admits
     * any rate.
     */
    internal fun decoderLevelRectangles(
        sizes: List<Pair<Int, Int>>,
        supports: (Pair<Int, Int>, Double) -> Boolean,
        measuredRate: (Pair<Int, Int>) -> DecoderFrameRate?,
    ): List<Pair<Pair<Int, Int>, DecoderFrameRate?>> {
        fun cadence(rate: DecoderFrameRate) = rate.numerator.toDouble() / rate.denominator
        val primary = sizes.firstOrNull { supports(it, 30.0) } ?: return emptyList()
        val primaryRate = measuredRate(primary) ?: return listOf(primary to null)
        return listOf(primary to primaryRate) +
            fasterConstrainedAvcSizes(sizes, primary, cadence(primaryRate), supports).mapNotNull { size ->
                measuredRate(size)?.takeIf { cadence(it) > cadence(primaryRate) }?.let { size to it }
            }
    }

    internal fun measuredDecoderFrameRate(
        upper: Double,
        supports: (Double) -> Boolean,
    ): DecoderFrameRate? {
        if (!upper.isFinite() || upper <= 0.0 || upper > 1000.0) return null
        val floor = DecoderFrameRate(kotlin.math.floor(upper * 1000.0).toInt(), 1000)
        // Rounding 60000/1001 to thousandths understates a decoder whose
        // exact limit is the broadcast cadence, for any codec or profile.
        val standard =
            listOf(DecoderFrameRate(60_000, 1001), DecoderFrameRate(30_000, 1001), DecoderFrameRate(24_000, 1001))
        return (standard + floor)
            .filter { it.numerator > 0 && supports(it.numerator.toDouble() / it.denominator) }
            .maxByOrNull { it.numerator.toDouble() / it.denominator }
    }

    /**
     * The smaller probe sizes worth a decoder entry of their own: for each
     * common fast cadence the primary rectangle cannot carry, the largest
     * smaller size that carries it. It serves every codec and profile; the
     * name is from its first use and is an anchor in `tests/client-fixes.toml`.
     */
    internal fun fasterConstrainedAvcSizes(
        sizes: List<Pair<Int, Int>>,
        primary: Pair<Int, Int>,
        primaryCadence: Double,
        supports: (Pair<Int, Int>, Double) -> Boolean,
    ): List<Pair<Int, Int>> =
        listOf(60.0, 60_000.0 / 1001, 50.0)
            .filter { it > primaryCadence }
            .mapNotNull { cadence ->
                sizes.firstOrNull { it.second < primary.second && supports(it, cadence) }
            }
            .distinct()

    /**
     * The widest coded width this component (and profile level) decodes at the
     * measured height and cadence. The probe sizes are 16:9, so their width
     * understates a decoder that also opens 2048x1080 or 4096x2160; the
     * platform's width range at that height, verified by the same checks the
     * probe used, is the claim. Any doubt keeps the probe's own width.
     */
    private fun widestAdmittedWidth(
        video: MediaCodecInfo.VideoCapabilities,
        profileVideo: MediaCodecInfo.VideoCapabilities?,
        size: Pair<Int, Int>,
        cadence: Double,
        admits: (Int, Int, Double) -> Boolean,
    ): Int = runCatching {
        val (probeWidth, height) = size
        val upper = minOf(
            video.getSupportedWidthsFor(height).upper,
            profileVideo?.getSupportedWidthsFor(height)?.upper ?: Int.MAX_VALUE,
        )
        val alignment = video.widthAlignment.coerceAtLeast(1)
        val width = upper - upper % alignment
        width.takeIf {
            it > probeWidth &&
                video.areSizeAndRateSupported(it, height, cadence) &&
                (profileVideo?.areSizeAndRateSupported(it, height, cadence) ?: true) &&
                admits(it, height, cadence)
        }
    }.getOrNull() ?: size.first

    /**
     * Media3's verdict on a rectangle and rate for this component
     * (`MediaCodecInfo.isVideoSizeAndRateSupportedV21`, the check its
     * `isFormatSupported` applies). A component Media3 cannot describe, or a
     * query that throws, leaves the platform ranges to decide.
     */
    private fun media3Admits(
        info: MediaCodecInfo,
        type: String,
        capabilities: MediaCodecInfo.CodecCapabilities,
        hardware: Boolean,
    ): (Int, Int, Double) -> Boolean {
        val selector = runCatching {
            androidx.media3.exoplayer.mediacodec.MediaCodecInfo.newInstance(
                info.name, type, type, capabilities, hardware,
                /* softwareOnly = */ Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isSoftwareOnly,
                /* vendor = */ Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && info.isVendor,
                /* forceDisableAdaptive = */ false,
                /* forceSecure = */ false,
            )
        }.getOrNull() ?: return { _, _, _ -> true }
        return { width, height, rate ->
            runCatching { selector.isVideoSizeAndRateSupportedV21(width, height, rate) }.getOrDefault(true)
        }
    }

    /** Unmapped profiles remain absent instead of becoming a blanket main claim. */
    internal fun videoProfileName(codec: String, profile: Int): String? = when (codec) {
        "h264" -> when (profile) {
            MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline -> "baseline"
            MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedBaseline -> "constrainedbaseline"
            MediaCodecInfo.CodecProfileLevel.AVCProfileMain -> "main"
            MediaCodecInfo.CodecProfileLevel.AVCProfileHigh -> "high"
            MediaCodecInfo.CodecProfileLevel.AVCProfileConstrainedHigh -> "constrainedhigh"
            else -> null
        }
        "hevc" -> when (profile) {
            MediaCodecInfo.CodecProfileLevel.HEVCProfileMain -> "main"
            MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10,
            MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10,
            MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10Plus -> "main10"
            else -> null
        }
        "vp9" -> when (profile) {
            MediaCodecInfo.CodecProfileLevel.VP9Profile0 -> "profile0"
            MediaCodecInfo.CodecProfileLevel.VP9Profile2,
            MediaCodecInfo.CodecProfileLevel.VP9Profile2HDR,
            MediaCodecInfo.CodecProfileLevel.VP9Profile2HDR10Plus -> "profile2"
            else -> null
        }
        "av1" -> when (profile) {
            MediaCodecInfo.CodecProfileLevel.AV1ProfileMain8 -> "main"
            MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10,
            MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10,
            MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10Plus -> "main10"
            else -> null
        }
        else -> null
    }

    /**
     * API 29 made this classification authoritative. Before that, use the
     * component naming convention Android and Media3 use for software codecs;
     * unknown vendor components remain eligible instead of disabling hardware
     * playback on an old device merely because its vendor chose a novel name.
     */
    private fun isHardwareAccelerated(info: MediaCodecInfo): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return info.isHardwareAccelerated
        }
        val name = info.name.lowercase()
        return !(
            name.startsWith("omx.google.") ||
                name.startsWith("c2.android.") ||
                name.startsWith("c2.google.") ||
                name.startsWith("omx.ffmpeg.")
        )
    }

    // The app uses Media3 HlsMediaSource with its fragmented-MP4 extractor.
    // Ask that same decoder selector about every advertised HEVC rectangle and
    // profile; a platform registry entry alone cannot admit this transport.
    private fun hlsHevcSampleEntries(context: Context, video: VideoCodecCaps): List<String> = try {
        val entries = video.decoderEntries.filter { entry ->
            entry.codec == "hevc" && entry.profiles.any { it == "main" || it.startsWith("main10") }
        }
        val decoders = MediaCodecUtil.getDecoderInfos(MimeTypes.VIDEO_H265, false, false)
        val supported = entries.isNotEmpty() && entries.all { entry ->
            val width = entry.maxWidth
            val rate = entry.maxFrameRate
            width != null && rate != null && entry.profiles.filter { it == "main" || it.startsWith("main10") }.all { profile ->
                val codec = when (profile) {
                    "main" -> "hvc1.1.6.L153.B0"
                    "main10", "main10_hdr10" -> "hvc1.2.4.L153.B0"
                    else -> null
                }
                codec != null && decoders.any { decoder ->
                    decoder.isFormatSupported(context, Format.Builder()
                        .setSampleMimeType(MimeTypes.VIDEO_H265)
                        .setCodecs(codec)
                        .setWidth(width)
                        .setHeight(entry.maxHeight)
                        .setFrameRate(rate.numerator.toFloat() / rate.denominator)
                        .build())
                }
            }
        }
        if (supported) listOf("hvc1") else emptyList()
    } catch (_: Exception) {
        emptyList()
    }

    /**
     * Non-secure Dolby Vision decoders Media3 can select without tunnelling,
     * each with its own profiles, levels and tunnelling support.
     *
     * The untunnelled list is the one a claim may rest on. Media3 tunnels a
     * format only when a tunnelling decoder also admits it, and otherwise
     * plays it on one of these, so a profile listed here plays either way.
     * `tunneling` on a row is that decoder's own feature flag, reported so a
     * device whose Dolby Vision decoder cannot tunnel is visible as such.
     */
    private fun decoderDolbyVisionProbe(): List<DolbyVisionDecoderFacts> = try {
        dolbyVisionDecoderFacts(
            MediaCodecUtil.getDecoderInfos(
                DOLBY_VISION_MIME,
                /* secure = */ false,
                /* tunneling = */ false,
            ).map { decoder ->
                DolbyVisionDecoderRow(
                    name = decoder.name,
                    profileLevels = decoder.profileLevels.map { it.profile to it.level },
                    tunneling = decoder.tunneling,
                )
            },
        )
    } catch (_: Exception) {
        emptyList()
    }

    /**
     * What the *sink on the other end of the active route* accepts as a
     * bitstream. Media3 reads `ACTION_HDMI_AUDIO_PLUG` extras and, on API 33+,
     * `AudioManager.getDirectProfilesForAttributes`; passing the same
     * attributes the player uses is what makes the answer route-aware rather
     * than a blanket claim.
     */
    private fun sinkEncodings(context: Context): Set<Int> = try {
        val caps = AudioCapabilities.getCapabilities(
            context,
            AudioAttributes.Builder()
                .setUsage(C.USAGE_MEDIA)
                .setContentType(C.AUDIO_CONTENT_TYPE_MOVIE)
                .build(),
            /* routedDevice = */ null,
            // Spatializer channel masks. Empty is what the three-argument
            // overload passes; spatialization has no bearing on whether a
            // sink takes an AC3/DTS/TrueHD bitstream.
            /* spatializerChannelMasks = */ emptyList(),
        )
        setOf(
            AudioSinkEncoding.AC3,
            AudioSinkEncoding.E_AC3,
            AudioSinkEncoding.E_AC3_JOC,
            AudioSinkEncoding.DTS,
            AudioSinkEncoding.DTS_HD,
            AudioSinkEncoding.DOLBY_TRUEHD,
        ).filterTo(mutableSetOf()) { caps.supportsEncoding(it) }
    } catch (_: Exception) {
        emptySet()
    }

    @Suppress("DEPRECATION")
    internal fun displayDesiredMaxLuminance(context: Context): Float? = try {
        currentDisplay(context)?.hdrCapabilities?.desiredMaxLuminance
    } catch (_: Exception) { null }

    /** The current display mode as playback info words it, or null when it cannot be read. */
    internal fun displayOutput(context: Context): String? = try {
        currentDisplay(context)?.mode?.let {
            tv.plurx.app.player.displayOutputLabel(it.physicalWidth, it.physicalHeight, it.refreshRate)
        }
    } catch (_: Exception) {
        null
    }

    internal fun currentDisplay(context: Context): Display? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            runCatching { context.display }.getOrNull()?.let { return it }
        }
        return (context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager)
            ?.getDisplay(Display.DEFAULT_DISPLAY)
    }

    /**
     * Which grades *this display* can show, as `Display.HdrCapabilities`
     * constants. The caps probe only ever needed the boolean ([displayIsHdr]),
     * but the media badges need to know whether Dolby Vision specifically is on
     * the other end of the cable — an HDR10 panel and a DV panel are both
     * "HDR" to `/decision` and mean different things on screen. Widening the
     * probe rather than adding a second one keeps the two answers from drifting;
     * the caps map it feeds is unchanged.
     */
    @Suppress("DEPRECATION") // Display.getHdrCapabilities: fine as a coarse HDR probe here.
    internal fun displayHdrTypes(context: Context): Set<Int> {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return emptySet()
        return try {
            val display = currentDisplay(context)
            display?.hdrCapabilities?.supportedHdrTypes?.toSet().orEmpty()
        } catch (_: Exception) {
            emptySet()
        }
    }
}

/**
 * The dynamic-range vocabulary shared by `MediaFile.hdr`, the decision's
 * `delivered_dynamic_range`, and the session's — one spelling, so source and
 * delivered compare with string equality (MEDIA-BADGES-PLAN.md §3.2).
 */
internal object DynamicRange {
    const val DOLBY_VISION = "dolby_vision"
    const val HDR10 = "hdr10"
    const val HLG = "hlg"
    const val SDR = "sdr"
}

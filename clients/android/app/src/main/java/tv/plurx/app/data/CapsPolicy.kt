package tv.plurx.app.data

import kotlinx.serialization.EncodeDefault
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerialName
import tv.plurx.app.player.PGS_OVERLAY_PROTOCOL

/**
 * The pure half of [Caps] — what the device's probes *mean*, with no Android
 * framework in sight so the whole table is one screen of code and one JVM
 * unit test.
 *
 * Two rules run through it, both from the server's side of the wire
 * (CLIENTS-REMEDIATION-PLAN §5.1/§5.2):
 *  - Claim only the intersection of what is true. A capability the server
 *    believes and the hardware can't honor is worse than silence: the server
 *    hands over a stream nothing can play.
 *  - Dolby Vision profile 7 is claimed only when the decoder enumeration
 *    names `DvheDtb`. M5a can convert P7 to P8.1 for every other decoder, but
 *    a decoder that genuinely takes the dual layer should keep it; guessing
 *    from a display bit or manufacturer string still risks a black screen.
 */

@Serializable
data class DeviceCaps(
    // Required on the wire: kotlinx.serialization otherwise omits a property
    // whose value equals its default, which would make this look like v1.
    val v: Int,
    val decoder_compaction: String? = null,
    val client: ClientInfo,
    val video: List<VideoEntry>,
    val audio: List<String>,
    val containers: List<String>,
    val transports: List<String>,
    // Decoder enumeration alone does not prove the HLS/fMP4 transport.
    val hls_hevc_sample_entries: List<String>? = null,
    val display: DisplayCaps,
    val learned_limits: List<LearnedLimit> = emptyList(),
    // ALWAYS, because kotlinx omits a property equal to its default and an
    // omitted claim reads as "cannot draw an overlay" on the server. The list
    // is constant — `AndroidPGSOverlay` is compiled in — so without this the
    // claim would never reach the wire at all.
    @EncodeDefault(EncodeDefault.Mode.ALWAYS)
    val subtitle_overlays: List<String> = listOf(PGS_OVERLAY_PROTOCOL),
    // The current route's reach per codec (AUDIO-RESOLVED-INDEPENDENTLY.md
    // §3.1). Omitted when empty, which is the legacy audio contract.
    val audio_sinks: List<AudioSinkClaim> = emptyList(),
    // [AUDIO_SINK_EVIDENCE_VERSION] whenever [audio_sinks] is sent: every sink
    // then carries its evidence. The server refuses evidence without it and
    // a version without evidence, so the two travel together.
    val audio_sink_version: Int? = null,
)

/** The only `audio_sink_version` the server reads. */
internal const val AUDIO_SINK_EVIDENCE_VERSION = 2

@Serializable
data class AudioSinkClaim(
    val codec: String,
    val max_channels: Int,
    /** The legacy summary of [evidence]'s passthrough; the server refuses a mismatch. */
    val passthrough: Boolean = false,
    val sample_rates_hz: List<Int> = emptyList(),
    val evidence: AudioSinkEvidence? = null,
    val limits: AudioLimits? = null,
)

@Serializable
data class AudioLimits(val version: Int, val paths: List<AudioPath>)

@Serializable
data class AudioPath(
    val path: String,
    val profile: String,
    val layout: String,
    val sample_rate_hz: Int,
    val objects: Boolean,
)

/**
 * How this device reproduces one codec on the current route
 * (`AudioSinkEvidence` in plurx-core). No defaults on purpose: kotlinx omits
 * a property equal to its default, and every field is a statement.
 */
@Serializable
data class AudioSinkEvidence(
    /** A MediaCodec decoder turns the codec into PCM on this device. */
    val decode: Boolean,
    /** A qualified hardware offload path. Android claims none today. */
    val offload: Boolean,
    /** The route's sink takes the bitstream and decodes it itself. */
    val passthrough: Boolean,
    /** The sink renders the object audio the codec carries (E-AC-3 JOC). */
    val objects: Boolean,
    /**
     * The most channels the decoder takes, whatever the route then plays: a
     * phone decodes 7.1 and Android folds it to its speakers. Null (left off
     * the wire) keeps the route's count.
     */
    val decode_max_channels: Int? = null,
    /**
     * Speaker layouts at which this player was tested with the server's own
     * lossless encode (AUDIO-CARRIER-QUALIFICATION.md). Null declares none.
     */
    val lossless_encode_layouts: List<String>? = null,
)

/**
 * What the FLAC decoder on this device may be sent. Both layouts were played
 * in fragmented MP4, over HLS and as the progressive remux; a decoder that
 * reports fewer channels claims only what it reports.
 */
internal fun flacEvidence(decoderChannels: Int?): AudioSinkEvidence {
    val channels = decoderChannels?.coerceAtMost(8)?.takeIf { it > 0 }
    return AudioSinkEvidence(
        decode = true, offload = false, passthrough = false, objects = false,
        decode_max_channels = channels,
        lossless_encode_layouts = listOf("5.1(side)" to 6, "7.1" to 8)
            .filter { (_, needed) -> channels != null && channels >= needed }
            .map { it.first }.takeIf { it.isNotEmpty() },
    )
}

/**
 * This document with its audio claim replaced by [claim], spelled as the
 * versioned claim. Video, display and everything else stay as decided.
 */
internal fun DeviceCaps.withAudioClaim(claim: List<AudioSinkClaim>): DeviceCaps =
    copy(
        audio = audioCodecClaims(claim),
        audio_sinks = claim.canonicalPaths(),
        audio_sink_version = AUDIO_SINK_EVIDENCE_VERSION.takeIf { claim.isNotEmpty() },
    )

internal fun List<AudioSinkClaim>.canonicalPaths() = map { sink ->
    val limits = sink.limits ?: return@map sink
    sink.copy(
        sample_rates_hz = sink.sample_rates_hz.distinct().sorted(),
        limits = limits.copy(paths = limits.paths.distinct().sortedWith(
            compareBy(AudioPath::profile, AudioPath::path, AudioPath::layout, AudioPath::sample_rate_hz, AudioPath::objects),
        )),
    )
}

@Serializable
data class ClientInfo(
    val kind: String,
    val build: String,
    val ua: String,
    /** The system-on-chip ([socName]); left off the wire when unknown. */
    val soc: String = "",
)

/**
 * The document a shared-play request carries: this one without the fields a
 * server may not know yet.
 *
 * A shared start is relayed as the client wrote it to the Source server,
 * which may be older than the viewer's own and belong to someone else. Both
 * servers close every field of the request against their own types, so one
 * field either does not know fails the start. The chip name is diagnostic
 * only and is left out here; on every other request an older server ignores
 * it.
 *
 * `packaging` goes too, and with it every entry that carries one: without
 * the field a packaging-bound codec ([PACKAGED_VIDEO]) would be claimed for
 * every container. A shared title in such a codec is re-encoded by the
 * Source, as it was before the codec could be claimed. What the viewer's own
 * server advertises ([claimableDecoderLimits]) says nothing about the Source.
 *
 * So do the FLAC decoder's ceiling and tested layouts ([flacEvidence]); the
 * Source then sends the lossy sound it always did.
 */
internal fun DeviceCaps.forSharedPlay(): DeviceCaps {
    val unpackaged = video.filter { it.packaging == null }
    val sinks = audio_sinks.map {
        it.copy(evidence = it.evidence?.copy(decode_max_channels = null, lossless_encode_layouts = null))
    }
    return if (client.soc.isEmpty() && unpackaged.size == video.size && sinks == audio_sinks) this
    else copy(client = client.copy(soc = ""), video = unpackaged, audio_sinks = sinks)
}

/**
 * The system-on-chip as the platform names it, for the device list and logs:
 * "Amlogic S905X5", or empty when the platform does not say.
 *
 * It is reported, never consulted. Every ability this client claims comes
 * from asking the decoders, the display and the audio route; a chip name
 * would make a second, staler source of the same facts.
 */
internal fun socName(manufacturer: String?, model: String?): String =
    listOfNotNull(manufacturer, model)
        .map { it.trim() }
        .filter { it.isNotEmpty() && !it.equals("unknown", ignoreCase = true) }
        .joinToString(" ")
        .take(64)

@Serializable
data class VideoEntry(
    val codec: String,
    val profiles: List<String> = emptyList(),
    val max_height: Int? = null,
    val max_width: Int? = null,
    val max_frame_rate: DecoderFrameRate? = null,
    val present: List<String>,
    val dv_profiles: List<Int>? = null,
    /** Where the player reads this codec from; absent makes no statement. */
    val packaging: List<VideoPackaging>? = null,
)

/** One container, and for Matroska the kind of track, a codec is read from. */
@Serializable
data class VideoPackaging(val container: String, val track: String = "native")

/**
 * Codecs the player's demuxers read from some packagings and not others, and
 * the packagings they do read. A decoder for one of these is not enough: a
 * file in any other packaging plays its sound with no picture, so the claim
 * names these and the server re-encodes the rest.
 *
 * Read from Media3 1.10.1's extractors. MPEG-4 Part 2: `mp4v` sample entries
 * in MP4 and QuickTime, and the native `V_MPEG4/ISO/` Matroska track; a
 * Matroska `V_MS/VFW/FOURCC` track (a remux from AVI) reads as an unknown
 * video type.
 *
 * A `container` is the file extension, as the server names one, and must be
 * in [DIRECT_PLAY_CONTAINERS]: a packaging outside it can never direct-play.
 * The claim says nothing about a profile; an Advanced Simple stream using
 * quarter-pel or global motion compensation can still fail in a decoder, and
 * the no-picture rescue is what answers that.
 */
/** The server reads `packaging`, with the track kinds [PACKAGED_VIDEO] uses (`native`). */
internal const val VIDEO_PACKAGING_FEATURE = "video_packaging_v1"

/**
 * The decoders this client may claim to a server that advertises
 * [serverFeatures]. A codec in [PACKAGED_VIDEO] is claimed only where the
 * server reads `packaging`: a server that predates the field ignores it, and
 * would take the codec as claimed for every container. There it is left out,
 * as it was before it could be claimed at all, and the server re-encodes it.
 */
internal fun claimableDecoderLimits(
    limits: List<VideoDecoderLimit>,
    serverFeatures: Collection<String>,
): List<VideoDecoderLimit> =
    if (VIDEO_PACKAGING_FEATURE in serverFeatures) limits
    else limits.filterNot { it.codec in PACKAGED_VIDEO }

internal val PACKAGED_VIDEO: Map<String, List<VideoPackaging>> = mapOf(
    "mpeg4" to listOf(
        VideoPackaging("mp4"),
        VideoPackaging("mov"),
        VideoPackaging("mkv"),
    ),
)

@Serializable
data class DecoderFrameRate(val numerator: Int, val denominator: Int)

/** Measured player-container pixels; an unmeasured or hidden surface sends none. */
@Serializable
data class PresentationTarget(val width_px: Int, val height_px: Int, val revision: Long)

@Serializable
data class DisplayCaps(
    val hdr: Boolean,
    val dolby_vision: Boolean,
    val presentation_target: PresentationTarget? = null,
    val max_nits: Int? = null,
    val peak_source: DisplayPeakSource? = null,
    /** The display lists HDR10+ among its HDR types. Diagnostic only on the server. */
    val hdr10plus: Boolean? = null,
)

/** A live playback retains even Unknown while other display facts refresh. */
internal fun DisplayCaps.withPeakFrom(retained: DisplayCaps?): DisplayCaps =
    if (retained == null) this else copy(max_nits = retained.max_nits, peak_source = retained.peak_source)

@Serializable
enum class DisplayPeakSource {
    @SerialName("platform") Platform,
    @SerialName("viewer") Viewer,
}

internal data class DisplayPeak(val nits: Int, val source: DisplayPeakSource)

/** EDID desired content maximum is a hint, never a measured optical result. */
internal fun displayPeak(platformNits: Float?, preference: HdrDisplayPeak): DisplayPeak? {
    preference.nits?.let { return DisplayPeak(it, DisplayPeakSource.Viewer) }
    val raw = platformNits?.takeIf { it.isFinite() && it > 0f && it < 5000f } ?: return null
    val nits = raw.toInt().takeIf { it > 0 } ?: return null
    return DisplayPeak(nits, DisplayPeakSource.Platform)
}

/** Native learned limits are M6 work; native documents send none today. */
@Serializable
data class LearnedLimit(
    val identity: String,
    val label: String,
    val lost: Long,
    val secs: Long,
    val rate: Long,
    val at_ms: Long,
)

/**
 * `MediaCodecInfo.CodecProfileLevel` Dolby Vision constants, restated here so
 * this file stays framework-free (they are compile-time constants either way,
 * and several were added across API levels).
 */
internal object DolbyVisionCodecProfile {
    const val DVAV_PER = 0x1
    const val DVAV_PEN = 0x2
    const val DVHE_DER = 0x4
    const val DVHE_DEN = 0x8
    const val DVHE_DTR = 0x10
    const val DVHE_STN = 0x20
    const val DVHE_DTH = 0x40
    const val DVHE_DTB = 0x80
    const val DVHE_ST = 0x100
    const val DVAV_SE = 0x200
    const val DVAV_110 = 0x400
}

/**
 * `android.media.AudioFormat` encodings, restated for the same reason. These
 * are what an HDMI sink reports it will take as a bitstream — a passthrough
 * receiver decodes formats this box has no decoder for.
 */
internal object AudioSinkEncoding {
    const val AC3 = 5
    const val E_AC3 = 6
    const val DTS = 7
    const val DTS_HD = 8
    const val DOLBY_TRUEHD = 14
    const val E_AC3_JOC = 18
}

/** One codec decoder's highest movie-sized frame proven by MediaCodec. */
internal data class VideoDecoderLimit(
    val codec: String,
    val maxHeight: Int,
    /** False for platform/software components such as `c2.android.av1-dav1d.decoder`. */
    val hardwareAccelerated: Boolean = true,
    val profiles: List<String> = emptyList(),
    val maxWidth: Int? = null,
    val maxFrameRate: DecoderFrameRate? = null,
    /**
     * A smaller, faster rectangle added beside a level's largest one. It is
     * the first thing left out when the document would pass
     * [MAX_CLIENT_DECODER_ENTRIES]; it never reaches the wire.
     */
    val fasterRaster: Boolean = false,
)

/**
 * A registered software decoder is useful capability evidence, but its
 * advertised size range is not a realtime performance guarantee. Android's
 * dav1d component can report 3840x2160 on a mid-grade CPU while dropping a
 * material share of the frames. Keep the software fallback for ordinary HD;
 * require hardware evidence above it.
 */
internal const val SOFTWARE_VIDEO_MAX_HEIGHT = 1080

/** The width of the same ordinary-HD rectangle [SOFTWARE_VIDEO_MAX_HEIGHT] bounds. */
internal const val SOFTWARE_VIDEO_MAX_WIDTH = 1920

internal data class VideoCodecCaps(
    val codecs: List<String>,
    val maxHeights: Map<String, Int>,
    val decoderEntries: List<VideoDecoderLimit> = emptyList(),
) {
    /**
     * The flat form has no slot for a packaging, so a codec that needs one is
     * left out of it: named there it would be claimed for every container.
     */
    fun queryParams(): Map<String, String> = codecs.filterNot(PACKAGED_VIDEO::containsKey).let { flat ->
        mapOf(
            "vcodec" to flat.joinToString(","),
            "vmaxheight" to flat.joinToString(",") { "$it:${maxHeights.getValue(it)}" },
        )
    }

    fun videoEntries(present: List<String>, dvProfiles: List<Int>): List<VideoEntry> {
        val limits = decoderEntries.takeIf { it.isNotEmpty() }
            ?: codecs.map { VideoDecoderLimit(it, maxHeights.getValue(it)) }
        val all = videoRows(limits, present, dvProfiles)
        // The server refuses a document past the entry contract in several
        // places. The faster rectangles are an addition to each level's claim,
        // so a device with enough decoders to pass it sends the claim without
        // them (1080p60 beside 2160p30 is then transcoded, as before they
        // existed) and stays inside the contract.
        return if (all.size <= MAX_CLIENT_DECODER_ENTRIES || limits.none { it.fasterRaster }) all
        else videoRows(limits.filterNot { it.fasterRaster }, present, dvProfiles)
    }

    private fun videoRows(limits: List<VideoDecoderLimit>, present: List<String>, dvProfiles: List<Int>): List<VideoEntry> =
        limits.map { limit ->
            VideoEntry(
                codec = limit.codec,
                profiles = limit.profiles,
                max_height = limit.maxHeight,
                max_width = limit.maxWidth,
                max_frame_rate = limit.maxFrameRate,
                present = present,
                // Unknown profile enumeration never becomes a guessed profile.
                dv_profiles = dvProfiles.takeIf { limit.codec == "hevc" && it.isNotEmpty() },
                packaging = PACKAGED_VIDEO[limit.codec],
            )
        }.let(::compactVideoEntries)

}

/** Unknown limits are not evidence of dominance; compare whole envelopes. */
internal fun compactVideoEntries(rows: List<VideoEntry>): List<VideoEntry> {
    fun normalized(row: VideoEntry): VideoEntry {
        val rate = row.max_frame_rate?.let {
            fun gcd(a: Int, b: Int): Int = if (b == 0) a else gcd(b, a % b)
            if (it.numerator > 0 && it.denominator > 0) {
                val divisor = gcd(it.numerator, it.denominator)
                DecoderFrameRate(it.numerator / divisor, it.denominator / divisor)
            } else it
        }
        return row.copy(profiles = row.profiles.distinct().sorted(), present = row.present.distinct().sorted(),
            dv_profiles = row.dv_profiles?.distinct()?.sorted(), max_frame_rate = rate)
    }
    fun axis(covers: Int?, covered: Int?): Boolean =
        covers == covered || (covers != null && covered != null && covers >= covered)
    fun cadence(covers: DecoderFrameRate?, covered: DecoderFrameRate?): Boolean =
        covers == covered || (covers != null && covered != null &&
            covers.numerator > 0 && covers.denominator > 0 && covered.numerator > 0 && covered.denominator > 0 &&
            covers.numerator.toLong() * covered.denominator >= covered.numerator.toLong() * covers.denominator)
    val unique = rows.map(::normalized).distinct()
    return unique.filter { row ->
        unique.none { other -> other != row && other.codec == row.codec && other.profiles == row.profiles &&
            other.present == row.present && other.dv_profiles == row.dv_profiles &&
            other.packaging == row.packaging &&
            axis(other.max_width, row.max_width) && axis(other.max_height, row.max_height) &&
            cadence(other.max_frame_rate, row.max_frame_rate) }
    }
}

internal const val DECODER_COMPACTION_CONTRACT = "compact-v1"
internal const val MAX_CLIENT_DECODER_ENTRIES = 64

/**
 * `Display.HdrCapabilities.HDR_TYPE_*`, restated so policy stays free of the
 * Android framework (these are API-24 stable constants).
 */
internal object HdrType {
    const val DOLBY_VISION = 1
    const val HDR10 = 2
    const val HLG = 3
    const val HDR10_PLUS = 4
}

internal fun presentationTransfers(hdrTypes: Set<Int>): List<String> = buildList {
    add("sdr")
    if (HdrType.HDR10 in hdrTypes || HdrType.HDR10_PLUS in hdrTypes) add("pq")
    if (HdrType.HLG in hdrTypes) add("hlg")
}

internal fun displayIsHdr(hdrTypes: Set<Int>): Boolean = hdrTypes.isNotEmpty()

/** Legacy spelling of the same display and HEVC/PQ facts carried by v2. */
internal fun legacyPresentationClaims(
    video: VideoCodecCaps,
    hdrTypes: Set<Int>,
): Map<String, String> = mapOf(
    // `hdr` is an output fact, so a VP9-only HDR box must still report it.
    "hdr" to if (displayIsHdr(hdrTypes)) "1" else "0",
    // Without `hdr10t`, an old server chooses SDR where v2 chooses HDR10.
    "hdr10t" to if (
        "hevc" in video.codecs &&
        (HdrType.HDR10 in hdrTypes || HdrType.HDR10_PLUS in hdrTypes)
    ) {
        "1"
    } else {
        "0"
    },
)

internal fun capsDocument(
    video: VideoCodecCaps,
    audio: List<String>,
    hdrTypes: Set<Int>,
    decoderDolbyVisionProfiles: List<Int>,
    client: ClientInfo,
    audioSinks: List<AudioSinkClaim> = emptyList(),
    hlsHevcSampleEntries: List<String>? = null,
    displayAwareAuto: Boolean = true,
    peak: DisplayPeak? = null,
): DeviceCaps {
    val dvProfiles = decoderDolbyVisionProfiles.takeIf {
        HdrType.DOLBY_VISION in hdrTypes
    }.orEmpty()
    return DeviceCaps(
        v = 2,
        client = client,
        // Explicit HLS HEVC needs its measured decoder envelope independently
        // of Display-aware Auto. Other codecs retain the legacy policy.
        video = video.videoEntries(presentationTransfers(hdrTypes), dvProfiles).map { entry ->
            if (displayAwareAuto || (entry.codec == "hevc" && !hlsHevcSampleEntries.isNullOrEmpty())) {
                entry
            } else {
                entry.copy(profiles = emptyList(), max_height = video.maxHeights.getValue(entry.codec),
                    max_width = null, max_frame_rate = null)
            }
        }.let(::compactVideoEntries),
        audio = audio,
        containers = DIRECT_PLAY_CONTAINERS.split(','),
        transports = listOf("progressive", "hls", "hls-bounded-range-v1", "hls-split-av-v1"),
        hls_hevc_sample_entries = hlsHevcSampleEntries,
        display = DisplayCaps(
            hdr = displayIsHdr(hdrTypes),
            dolby_vision = HdrType.DOLBY_VISION in hdrTypes,
            max_nits = peak?.nits,
            peak_source = peak?.source,
            hdr10plus = HdrType.HDR10_PLUS in hdrTypes,
        ),
        audio_sinks = audioSinks,
        audio_sink_version = AUDIO_SINK_EVIDENCE_VERSION.takeIf { audioSinks.isNotEmpty() },
    )
}

/**
 * The highest rate up to [upper] that [accepts] admits: [upper] itself when
 * admitted, otherwise the highest whole rate (Media3 compares whole frames),
 * found by bisection because a decoder that plays a rate at a rectangle plays
 * every lower one there; 0.0 when no whole rate is admitted. A non-finite or
 * non-positive [upper] is returned unchanged for the caller to refuse.
 */
internal fun highestAcceptedRate(upper: Double, accepts: (Double) -> Boolean): Double {
    if (!upper.isFinite() || upper <= 0.0 || accepts(upper)) return upper
    var low = 1
    var high = minOf(kotlin.math.floor(upper), 1000.0).toInt()
    var best = 0
    while (low <= high) {
        val mid = (low + high) ushr 1
        if (accepts(mid.toDouble())) { best = mid; low = mid + 1 } else high = mid - 1
    }
    return best.toDouble()
}

internal fun shouldFallBackToLegacyDecision(
    statusCode: Int,
    caps: DeviceCaps? = null,
): Boolean = caps?.hls_hevc_sample_entries == null &&
    (statusCode == 400 || statusCode == 404 || statusCode == 405)

/**
 * Normalize MediaCodec evidence into the two server capability fields.
 * Duplicate decoders are intentional — the best decoder for a codec wins —
 * while unknown codecs and non-positive limits are not capability evidence.
 */
internal fun videoCodecCaps(limits: Iterable<VideoDecoderLimit>): VideoCodecCaps {
    val supported = setOf("h264", "hevc", "av1", "vp9", "mpeg2video", "mpeg4")
    // Android's software MPEG-2 component neither deinterlaces nor keeps up
    // with a 1080i broadcast, and its software MPEG-4 one stops at CIF; only
    // a hardware decoder earns either claim.
    val hardwareOnly = setOf("mpeg2video", "mpeg4")
    val maxima = mutableMapOf<String, Int>()
    val entries = mutableListOf<VideoDecoderLimit>()
    for (limit in limits) {
        val codec = limit.codec.lowercase()
        if (codec !in supported || limit.maxHeight <= 0) continue
        if (codec in hardwareOnly && !limit.hardwareAccelerated) continue
        val effectiveHeight = if (limit.hardwareAccelerated) {
            limit.maxHeight
        } else {
            minOf(limit.maxHeight, SOFTWARE_VIDEO_MAX_HEIGHT)
        }
        maxima[codec] = maxOf(maxima[codec] ?: 0, effectiveHeight)
        val clamped = effectiveHeight != limit.maxHeight
        entries += limit.copy(
            codec = codec,
            maxHeight = effectiveHeight,
            // The measured width always travels: an entry without one admits
            // any width at its height, so a profile-less 1080 entry would admit
            // a 2592x1080 rung the decoder cannot open. A software-clamped
            // ceiling clamps its width to the same HD rectangle.
            maxWidth = limit.maxWidth?.let { width ->
                if (clamped) minOf(width, SOFTWARE_VIDEO_MAX_WIDTH) else width
            },
            // A rate is measured only for a mapped profile at the measured
            // rectangle; a clamped ceiling has none.
            maxFrameRate = limit.maxFrameRate.takeIf { !clamped && limit.profiles.isNotEmpty() },
        )
    }
    val ordered = listOf("h264", "hevc", "av1", "vp9", "mpeg2video", "mpeg4").filter(maxima::containsKey)
    return VideoCodecCaps(ordered, ordered.associateWith(maxima::getValue), entries)
}

/** Sink facts the Live TV envelope carries beside the codec claims. */
data class LiveSinkFacts(
    /** Whether interlaced video may be copied to this device untouched. */
    val deinterlaces: Boolean = false,
    /** Channels the sink's AAC decode reaches, between stereo and 5.1. */
    val aacChannels: Int = MIN_AAC_CHANNELS,
) {
    companion object {
        const val MIN_AAC_CHANNELS = 2
        const val MAX_AAC_CHANNELS = 6
    }
}

/**
 * Dolby Vision profile numbers this client is willing to claim, from the raw
 * profile constants a `video/dolby-vision` decoder advertises.
 *
 * The HEVC profiles map through only when the decoder names them: DvheDtr → 4,
 * DvheStn → 5, DvheDtb → 7, DvheSt → 8. P7 is dual-layer and therefore the
 * most dangerous one to guess, but a real enumeration should receive the
 * untouched stream instead of an M5a conversion that discards its enhancement
 * layer. The AVC- and AV1-based profiles (9, 10) stay out until the library
 * contains such a file.
 */
internal fun dolbyVisionProfiles(decoderProfiles: Iterable<Int>): List<Int> {
    val claimed = sortedSetOf<Int>()
    for (profile in decoderProfiles) {
        when (profile) {
            DolbyVisionCodecProfile.DVHE_DTR -> claimed.add(4)
            DolbyVisionCodecProfile.DVHE_STN -> claimed.add(5)
            DolbyVisionCodecProfile.DVHE_DTB -> claimed.add(7)
            DolbyVisionCodecProfile.DVHE_ST -> claimed.add(8)
            else -> Unit
        }
    }
    return claimed.toList()
}

/**
 * Legacy codec names describe decoders only. Build them from the same probe
 * on first open and every route change. A DTS path proves just one profile.
 */
internal fun audioCodecClaims(sinks: List<AudioSinkClaim>): List<String> = buildList {
    addAll(listOf("aac", "mp3", "opus", "flac"))
    for (sink in sinks) {
        val evidence = sink.evidence ?: continue
        if ((evidence.decode || evidence.offload) && sink.codec in setOf("ac3", "eac3", "truehd")) {
            add(sink.codec)
        }
    }
}

/**
 * The route claim the server negotiates audio from.
 *
 * A codec this device decodes reaches the route's PCM channel count
 * ([LiveSinkFacts.aacChannels]: the HDMI sink's advertised PCM channels on a
 * television, stereo on a handset or the panel's own speakers); Media3
 * resamples whatever it decodes. Dolby codecs that the *sink* accepts as a
 * bitstream are claimed as passthrough at the format's own channel count —
 * the receiver decodes them.
 */
internal fun audioSinkClaims(
    decoders: Set<String>,
    sinkEncodings: Set<Int>,
    pcmChannels: Int,
    dtsPaths: List<AudioPath> = emptyList(),
    flacDecoderChannels: Int? = null,
): List<AudioSinkClaim> {
    val channels = pcmChannels.coerceIn(LiveSinkFacts.MIN_AAC_CHANNELS, 8)
    val decodedRates = listOf(44_100, 48_000, 88_200, 96_000)
    val dolbyRates = listOf(32_000, 44_100, 48_000)
    // AAC, MP3 and FLAC decoders are mandatory on every Android device
    // (CDD §5.1.2), and an unreadable codec registry must not turn them into
    // a claim with no evidence, which the server refuses outright.
    val decoded = AudioSinkEvidence(decode = true, offload = false, passthrough = false, objects = false)
    val claims = mutableListOf(
        AudioSinkClaim("aac", channels, false, decodedRates, decoded),
        AudioSinkClaim("mp3", minOf(2, channels), false, listOf(32_000, 44_100, 48_000), decoded),
        AudioSinkClaim("flac", channels, false, decodedRates, flacEvidence(flacDecoderChannels)),
    )
    fun dolby(codec: String, decoderMime: String, formatChannels: Int, encoding: Int, objectsEncoding: Int? = null) {
        val rates = if (codec == "truehd") listOf(48_000) else dolbyRates
        val bitstream = encoding in sinkEncodings
        val decoder = decoderMime in decoders
        // Offload stays false: nothing here proves a qualified offload path.
        when {
            bitstream -> claims += AudioSinkClaim(
                codec, formatChannels, true, rates,
                AudioSinkEvidence(
                    decode = decoder,
                    offload = false,
                    passthrough = true,
                    // Objects only reach a renderer through the bitstream: a
                    // local decode produces channel PCM.
                    objects = objectsEncoding != null && objectsEncoding in sinkEncodings,
                ),
            )
            decoder -> claims += AudioSinkClaim(
                codec, minOf(formatChannels, channels), false, rates,
                AudioSinkEvidence(decode = true, offload = false, passthrough = false, objects = false),
            )
        }
    }
    dolby("ac3", "audio/ac3", 6, AudioSinkEncoding.AC3)
    // Plain E-AC-3 is what the server sends; Media3 checks ENCODING_E_AC3
    // for it, so a sink that only advertises the JOC (Atmos) variant earns
    // no plain E-AC-3 passthrough claim. When it advertises both, the JOC
    // encoding is the evidence that it renders the objects.
    dolby("eac3", "audio/eac3", 8, AudioSinkEncoding.E_AC3, objectsEncoding = AudioSinkEncoding.E_AC3_JOC)
    dolby("truehd", "audio/true-hd", 8, AudioSinkEncoding.DOLBY_TRUEHD)
    if (dtsPaths.isNotEmpty()) {
        claims += AudioSinkClaim(
            codec = "dts",
            max_channels = dtsPaths.maxOf { if (it.layout == "7.1") 8 else 6 },
            passthrough = true,
            sample_rates_hz = dtsPaths.map { it.sample_rate_hz }.distinct().sorted(),
            evidence = AudioSinkEvidence(decode = false, offload = false, passthrough = true, objects = false),
            limits = AudioLimits(1, dtsPaths),
        )
    }
    return claims.canonicalPaths()
}

/**
 * The `dv` / `dvprofile` pair for the decision query, or an empty map.
 *
 * Both facts must hold: a decoder that produces Dolby Vision and a display
 * that shows it. Claiming DV on an HDR10-only panel buys a stream the TV
 * tone-maps blind. `dvprofile` is authoritative over `dv` server-side
 * (`stream.rs:193`), so they always travel together.
 */
internal fun dolbyVisionCaps(profiles: List<Int>, displaySupportsDolbyVision: Boolean): Map<String, String> =
    if (profiles.isEmpty() || !displaySupportsDolbyVision) {
        emptyMap()
    } else {
        mapOf("dv" to "1", "dvprofile" to profiles.joinToString(","))
    }

/**
 * Compact capability evidence carried with `/decision` and surfaced by the
 * server log. A remote playback failure is otherwise indistinguishable from
 * an old APK, a missing decoder, or a display route with Dolby Vision off.
 * These fields are diagnostic only and never affect the delivery decision.
 */
internal fun capabilityDiagnostics(
    version: String,
    hdrTypes: Set<Int>,
    decoders: List<DolbyVisionDecoderFacts>,
    claimedProfiles: List<Int>,
): Map<String, String> {
    val rawProfiles = decoders.flatMap { it.levels.keys }.distinct()
    val status = when {
        HdrType.DOLBY_VISION !in hdrTypes -> "display-no-dv"
        decoders.isEmpty() -> "decoder-missing"
        rawProfiles.isEmpty() -> "decoder-no-profiles"
        claimedProfiles.isEmpty() -> "unsupported-profiles"
        else -> "ready"
    }
    // Whole decoders only: `dvlevels` is read by position against
    // `dvdecoders`, so a value cut mid-entry would describe the wrong decoder.
    val reported = decodersWithinDiagnosticLimit(decoders)
    return mapOf(
        "capver" to version,
        "hdrtypes" to hdrTypes.sorted().joinToString(","),
        "dvdecoders" to reported.joinToString(",") { it.name },
        "dvraw" to rawProfiles.sorted().joinToString(","),
        "dvlevels" to dolbyVisionLevelsValue(reported),
        "dvstatus" to status,
    )
}

/**
 * The query of a capabilities-document decision. The abilities are the body;
 * the probe evidence has no place in that document, and left off the query it
 * reached the server only on the fallback an old server forces, so the log
 * line that exists to explain a device's claim stayed empty.
 */
internal fun decisionDocumentQuery(
    request: Map<String, String>,
    diagnostics: Map<String, String>,
): Map<String, String> = diagnostics.filterValues(String::isNotEmpty) + request

/**
 * What one Dolby Vision decoder says about itself: the highest level it lists
 * for each profile, and whether it can be driven tunnelled. Kept per decoder
 * because a device can carry several (HEVC, AVC and AV1 based) with different
 * ceilings, and a list flattened across them describes none of them.
 *
 * [levels] maps `CodecProfileLevel` profile constants to level constants, both
 * as the platform spells them; the levels are ordered, so the largest is the
 * ceiling.
 */
internal data class DolbyVisionDecoderFacts(
    val name: String,
    val levels: Map<Int, Int>,
    val tunneling: Boolean,
)

/** One raw decoder-selector row: name, its (profile, level) pairs, tunnelling. */
internal data class DolbyVisionDecoderRow(
    val name: String,
    val profileLevels: List<Pair<Int, Int>>,
    val tunneling: Boolean,
)

/**
 * One entry per decoder name, in the selector's preference order. Media3 can
 * return a component more than once (an alias, a fallback MIME); those rows
 * describe the same hardware, so they merge instead of repeating.
 */
internal fun dolbyVisionDecoderFacts(rows: List<DolbyVisionDecoderRow>): List<DolbyVisionDecoderFacts> =
    rows.groupBy { it.name }.map { (name, same) ->
        DolbyVisionDecoderFacts(
            name = name,
            levels = same.flatMap { it.profileLevels }
                .groupBy({ it.first }, { it.second })
                .mapValues { (_, levels) -> levels.max() }
                .toSortedMap(),
            tunneling = same.any { it.tunneling },
        )
    }

/** The longest value every client's file-context check admits for a diagnostic. */
internal const val DIAGNOSTIC_VALUE_LIMIT = 256

private fun dolbyVisionLevelsValue(decoders: List<DolbyVisionDecoderFacts>): String =
    decoders.joinToString(";") { decoder ->
        decoder.levels.entries.joinToString(",") { (profile, level) -> "$profile:$level" } +
            if (decoder.tunneling) "|t" else ""
    }

private fun decodersWithinDiagnosticLimit(decoders: List<DolbyVisionDecoderFacts>): List<DolbyVisionDecoderFacts> {
    var kept = decoders
    while (
        kept.isNotEmpty() && (
            kept.joinToString(",") { it.name }.length > DIAGNOSTIC_VALUE_LIMIT ||
                dolbyVisionLevelsValue(kept).length > DIAGNOSTIC_VALUE_LIMIT
            )
    ) {
        kept = kept.dropLast(1)
    }
    return kept
}

internal const val DIRECT_PLAY_CONTAINERS =
    "mkv,mp4,webm,mov,ts,m4a,m4b,mp3,aac,flac,ogg,opus,wav"

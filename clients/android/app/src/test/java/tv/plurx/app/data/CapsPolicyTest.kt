package tv.plurx.app.data

import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CapsPolicyTest {

    @Test
    fun displayPeakRejectsUnknownPlatformReportsAndPreservesProvenance() {
        for (raw in listOf<Float?>(null, 0f, -1f, 5000f, 10000f, Float.NaN,
            Float.POSITIVE_INFINITY, Float.NEGATIVE_INFINITY)) {
            assertNull(displayPeak(raw, HdrDisplayPeak.Auto))
        }
        assertEquals(DisplayPeak(1600, DisplayPeakSource.Platform), displayPeak(1600.9f, HdrDisplayPeak.Auto))
        assertEquals(DisplayPeak(4999, DisplayPeakSource.Platform), displayPeak(4999f, HdrDisplayPeak.Auto))
        assertEquals(DisplayPeak(1000, DisplayPeakSource.Viewer), displayPeak(1600f, HdrDisplayPeak.N1000))
        assertEquals(DisplayPeak(600, DisplayPeakSource.Viewer), displayPeak(null, HdrDisplayPeak.N600))
        assertEquals(HdrDisplayPeak.Auto, HdrDisplayPeak.fromStorage("corrupt"))
    }

    @Test
    // client-fix: direct-gpt.android-display-peak-provenance source=clients/android/app/src/main/java/tv/plurx/app/data/CapsPolicy.kt anchor="peak_source = peak?.source,"
    fun peakWireIsExplicitAndSnapshotDoesNotFollowLaterPreferences() {
        fun document(peak: DisplayPeak?) = capsDocument(
            videoCodecCaps(listOf(VideoDecoderLimit("hevc", 2160))), listOf("aac"),
            setOf(HdrType.HDR10), emptyList(), ClientInfo("android", "fixture", "fixture"), peak = peak)
        val admitted = document(displayPeak(1600f, HdrDisplayPeak.Auto))
        val next = document(displayPeak(600f, HdrDisplayPeak.N1000))
        val successor = next.copy(display = next.display.withPeakFrom(admitted.display)
            .copy(presentation_target = PresentationTarget(1920, 1080, 2)))
        val unknown = next.display.withPeakFrom(document(null).display)
        assertNull(unknown.max_nits)
        assertNull(unknown.peak_source)
        assertEquals(1600, successor.display.max_nits)
        assertEquals(DisplayPeakSource.Platform, successor.display.peak_source)
        assertEquals(1000, next.display.max_nits)
        assertTrue(Json.encodeToString(admitted).contains("\"peak_source\":\"platform\""))
        assertTrue(Json.encodeToString(next).contains("\"peak_source\":\"viewer\""))
        assertFalse(Json.encodeToString(document(null)).contains("max_nits"))
        assertFalse(Json.encodeToString(document(null)).contains("peak_source"))
    }


    @Test
    fun hlsHevcClaimIsIndependentAndCannotFallBackToUnrestrictedLegacy() {
        val unknown = capsDocument(videoCodecCaps(listOf(VideoDecoderLimit("hevc", 1080))),
            listOf("aac"), emptySet(), emptyList(), ClientInfo("android", "fixture", "fixture"))
        assertNull(unknown.hls_hevc_sample_entries)
        assertTrue(shouldFallBackToLegacyDecision(404, unknown))
        val refused = unknown.copy(hls_hevc_sample_entries = emptyList())
        val accepted = unknown.copy(hls_hevc_sample_entries = listOf("hvc1"))
        assertFalse(shouldFallBackToLegacyDecision(404, refused))
        assertFalse(shouldFallBackToLegacyDecision(404, accepted))
        assertTrue(Json.encodeToString(refused).contains("\"hls_hevc_sample_entries\":[]"))
    }

    @Test
    fun decoderEnvelopeRateIsTheHighestRateMedia3Admits() {
        // Google TV Streamer (c2.mtk.hevc.decoder): HEVC L5.1 alone allows
        // 64.47 fps at 3840x2160; the vendor declares one performance point,
        // 3840x2160@60, and Media3 covers PerformancePoint(w, h, rate.toInt()),
        // so it refuses 64. The hvc1 probe asks Media3 at the envelope's maximum.
        val levelLimit = 32237.0 / 500.0
        var calls = 0
        val mtk = highestAcceptedRate(levelLimit) { rate -> calls++; rate.toInt() <= 60 }
        assertEquals(60.0, mtk, 0.0)
        assertTrue("bisection, not a scan: $calls", calls <= 8)
        // Where Media3 ignores wrong performance points, nothing is lowered.
        assertEquals(levelLimit, highestAcceptedRate(levelLimit) { true }, 0.0)
        assertEquals(0.0, highestAcceptedRate(levelLimit) { false }, 0.0)
        assertEquals(Double.POSITIVE_INFINITY, highestAcceptedRate(Double.POSITIVE_INFINITY) { false }, 0.0)
        calls = 0
        assertEquals(240.0, highestAcceptedRate(999.5) { rate -> calls++; rate <= 240.0 }, 0.0)
        assertTrue("bisection over the whole range: $calls", calls <= 12)
    }

    @Test
    // client-fix: android.decoder-envelope-media3-admits source=clients/android/app/src/main/java/tv/plurx/app/data/Caps.kt anchor="selector.isVideoSizeAndRateSupportedV21(width, height, rate)"
    fun decoderEnvelopeAsksMedia3AtEveryRectangleAndRate() {
        val source = java.io.File("src/main/java/tv/plurx/app/data/Caps.kt").readText()
        val limits = source.substringAfter("private fun videoDecoderLimits(").substringBefore("    /**")
        assertEquals("both rectangle choices ask Media3", 2, Regex("admits\\(width, height, 30\\.0\\)").findAll(limits).count())
        assertTrue(limits.contains("highestAcceptedRate(minOf("))
        assertTrue(limits.contains("admits(size.first, size.second, cadence)"))
        assertTrue(source.contains("selector.isVideoSizeAndRateSupportedV21(width, height, rate)"))
        val probe = source.substringAfter("private fun hlsHevcSampleEntries(").substringBefore("private fun ")
        assertTrue(probe.contains("val rate = entry.maxFrameRate"))
    }

    @Test
    // client-fix: android.hls-hevc-retains-measured-envelope source=clients/android/app/src/main/java/tv/plurx/app/data/CapsPolicy.kt anchor="if (displayAwareAuto || (entry.codec == \"hevc\" && !hlsHevcSampleEntries.isNullOrEmpty())) {"
    fun hlsHevcKeepsMeasuredEnvelopeWhenDisplayAwareAutoIsOff() {
        fun document(entries: List<VideoDecoderLimit>, claim: List<String>) = capsDocument(
            videoCodecCaps(entries), listOf("aac"), emptySet(), emptyList(),
            ClientInfo("android", "fixture", "fixture"),
            hlsHevcSampleEntries = claim, displayAwareAuto = false,
        )
        val measured = VideoDecoderLimit("hevc", 2160, profiles = listOf("main10"),
            maxWidth = 3840, maxFrameRate = DecoderFrameRate(60, 1))
        val h264 = measured.copy(codec = "h264", profiles = listOf("high"))
        val positive = document(listOf(measured, h264), listOf("hvc1"))
        val hevc = positive.video.single { it.codec == "hevc" }
        assertEquals(listOf("main10"), hevc.profiles)
        assertEquals(3840, hevc.max_width)
        assertEquals(2160, hevc.max_height)
        assertEquals(DecoderFrameRate(60, 1), hevc.max_frame_rate)
        assertEquals(listOf("hvc1"), positive.hls_hevc_sample_entries)
        val wire = Json.encodeToString(positive)
        assertTrue(wire.contains("\"profiles\":[\"main10\"]"))
        assertTrue(wire.contains("\"max_width\":3840"))
        assertTrue(positive.video.single { it.codec == "h264" }.profiles.isEmpty())
        assertNull(positive.video.single { it.codec == "h264" }.max_width)
        val unknown = document(listOf(VideoDecoderLimit("hevc", 1080)), emptyList())
        assertTrue(unknown.video.single().profiles.isEmpty())
        assertNull(unknown.video.single().max_width)
        assertNull(unknown.video.single().max_frame_rate)
        assertEquals(emptyList<String>(), unknown.hls_hevc_sample_entries)
        val unsupported = document(listOf(VideoDecoderLimit("hevc", 1080)), listOf("hvc1"))
        assertTrue(unsupported.video.single().profiles.isEmpty())
        assertNull(unsupported.video.single().max_width)
        assertNull(unsupported.video.single().max_frame_rate)
        val unclaimed = document(listOf(measured), emptyList())
        assertTrue(unclaimed.video.single().profiles.isEmpty())
    }

    @Test
    // client-fix: android.tcl-decoder-envelope-compaction source=clients/android/app/src/main/java/tv/plurx/app/data/CapsPolicy.kt anchor="internal fun compactVideoEntries(rows: List<VideoEntry>): List<VideoEntry>"
    fun mediatekRegistryCompactsThroughActualWirePolicyWithoutDroppingProfiles() {
        // Review registry: six AVC, four HEVC, four AV1, five VP9 and one MPEG2
        // mapped profiles, each exposed by regular, low-latency and software components.
        val profiles = mapOf("h264" to listOf("baseline", "constrained_baseline", "main", "high", "constrained_high", "high10"),
            "hevc" to listOf("main", "main10", "main10_hdr10", "main_still"),
            "av1" to listOf("main8", "main10", "main10_hdr10", "main10_hdr_plus"),
            "vp9" to listOf("0", "1", "2", "2_hdr", "2_hdr_plus"), "mpeg2video" to listOf("main"))
        val registry = profiles.flatMap { (codec, values) -> values.flatMap { profile ->
            listOf(
                VideoDecoderLimit(codec, 2160, profiles = listOf(profile), maxWidth = 3840, maxFrameRate = DecoderFrameRate(60, 1)),
                VideoDecoderLimit(codec, 2160, profiles = listOf(profile), maxWidth = 3840, maxFrameRate = DecoderFrameRate(60000, 1000)),
                VideoDecoderLimit(codec, 1080, hardwareAccelerated = false, profiles = listOf(profile), maxWidth = 1920, maxFrameRate = DecoderFrameRate(30, 1)),
            )
        } }
        assertEquals(60, registry.size)
        val wire = videoCodecCaps(registry).videoEntries(listOf("sdr", "pq"), listOf(8))
        assertEquals(20, wire.size)
        assertTrue(wire.size <= MAX_CLIENT_DECODER_ENTRIES)
        assertEquals(profiles.flatMap { (codec, values) -> values.map { codec to listOf(it) } }.toSet(),
            wire.map { it.codec to it.profiles }.toSet())
        assertTrue(wire.all { it.max_width == 3840 && it.max_height == 2160 && it.max_frame_rate == DecoderFrameRate(60, 1) })
    }

    @Test
    fun compactionPreservesCrossingUnknownAndDifferentGradeEnvelopes() {
        val row = VideoEntry("h264", listOf("high"), 1080, 3840, DecoderFrameRate(60, 1), listOf("sdr"))
        val crossing = row.copy(max_height = 2160, max_width = 1920)
        val unknown = row.copy(max_width = null)
        val grade = row.copy(present = listOf("pq"))
        val rows = listOf(row, crossing, unknown, grade, row.copy(max_frame_rate = DecoderFrameRate(60000, 1000)))
        assertEquals(setOf(row, crossing, unknown, grade), compactVideoEntries(rows).toSet())
        assertFalse(compactVideoEntries(rows).any { it.max_width == 3840 && it.max_height == 2160 })
    }

    @Test
    // client-fix: android.per-codec-video-height-caps source=clients/android/app/src/main/java/tv/plurx/app/data/CapsPolicy.kt anchor="internal data class VideoDecoderLimit("
    fun videoCapsKeepTheBestHeightForEachCodec() {
        val caps = videoCodecCaps(
            listOf(
                VideoDecoderLimit("hevc", 1080),
                VideoDecoderLimit("H264", 2160),
                VideoDecoderLimit("hevc", 2160),
                VideoDecoderLimit("av1", 1080),
                VideoDecoderLimit("unknown", 4320),
                VideoDecoderLimit("vp9", 0),
            ),
        )

        assertEquals(listOf("h264", "hevc", "av1"), caps.codecs)
        assertEquals(mapOf("h264" to 2160, "hevc" to 2160, "av1" to 1080), caps.maxHeights)
        assertEquals(
            mapOf(
                "vcodec" to "h264,hevc,av1",
                "vmaxheight" to "h264:2160,hevc:2160,av1:1080",
            ),
            caps.queryParams(),
        )
    }

    @Test
    // client-fix: android.software-video-decoder-ceiling source=clients/android/app/src/main/java/tv/plurx/app/data/CapsPolicy.kt anchor="val hardwareAccelerated: Boolean = true"
    fun softwareDecoderClaimsStopAtHdUnlessHardwareProvesMore() {
        val softwareOnly = videoCodecCaps(
            listOf(
                VideoDecoderLimit("av1", 2160, hardwareAccelerated = false),
                VideoDecoderLimit("hevc", 2160, hardwareAccelerated = true),
            ),
        )
        assertEquals(mapOf("hevc" to 2160, "av1" to 1080), softwareOnly.maxHeights)

        val withHardwareAv1 = videoCodecCaps(
            listOf(
                VideoDecoderLimit("av1", 2160, hardwareAccelerated = false),
                VideoDecoderLimit("av1", 2160, hardwareAccelerated = true),
            ),
        )
        assertEquals(2160, withHardwareAv1.maxHeights["av1"])
    }

    @Test
    // client-fix: android.google-tv-dolby-vision-detection source=clients/android/app/src/main/java/tv/plurx/app/data/Caps.kt anchor="private fun decoderDolbyVisionProbe()"
    fun capabilityDiagnosticsExplainWhyDolbyVisionWasNotClaimed() {
        assertEquals(
            "display-no-dv",
            capabilityDiagnostics(
                "0.2.7(28)",
                setOf(HdrType.HDR10),
                listOf("dv.decoder"),
                listOf(DolbyVisionCodecProfile.DVHE_STN),
                listOf(5),
            )["dvstatus"],
        )
        assertEquals(
            "decoder-missing",
            capabilityDiagnostics(
                "0.2.7(28)",
                setOf(HdrType.DOLBY_VISION),
                emptyList(),
                emptyList(),
                emptyList(),
            )["dvstatus"],
        )
        val ready = capabilityDiagnostics(
            "0.2.7(28)",
            setOf(HdrType.DOLBY_VISION, HdrType.HDR10),
            listOf("c2.vendor.dv.decoder"),
            listOf(DolbyVisionCodecProfile.DVHE_STN),
            listOf(5),
        )
        assertEquals("ready", ready["dvstatus"])
        assertEquals("1,2", ready["hdrtypes"])
        assertEquals("32", ready["dvraw"])
    }

    @Test
    fun directPlayContainersIncludeSupportedAudiobookSources() {
        val containers = DIRECT_PLAY_CONTAINERS.split(',').toSet()
        assertEquals(
            setOf("m4a", "m4b", "mp3", "aac", "flac", "ogg", "opus", "wav"),
            containers.intersect(setOf("m4a", "m4b", "mp3", "aac", "flac", "ogg", "opus", "wav")),
        )
    }

    @Test
    fun dolbyVisionClaimsEveryEnumeratedHevcDeliveryProfileInOrder() {
        val decoder = listOf(
            DolbyVisionCodecProfile.DVHE_DTR,
            DolbyVisionCodecProfile.DVHE_STN,
            DolbyVisionCodecProfile.DVHE_DTB,
            DolbyVisionCodecProfile.DVHE_ST,
        )
        assertEquals(listOf(4, 5, 7, 8), dolbyVisionProfiles(decoder))
    }

    @Test
    fun dolbyVisionClaimsProfileSevenOnlyFromDvheDtb() {
        assertEquals(listOf(7), dolbyVisionProfiles(listOf(DolbyVisionCodecProfile.DVHE_DTB)))
        assertEquals(
            listOf(7, 8),
            dolbyVisionProfiles(
                listOf(DolbyVisionCodecProfile.DVHE_ST, DolbyVisionCodecProfile.DVHE_DTB),
            ),
        )
    }

    @Test
    fun dolbyVisionIgnoresTheAvcAndAv1BasedProfiles() {
        assertEquals(
            emptyList<Int>(),
            dolbyVisionProfiles(
                listOf(
                    DolbyVisionCodecProfile.DVAV_PER,
                    DolbyVisionCodecProfile.DVAV_PEN,
                    DolbyVisionCodecProfile.DVHE_DER,
                    DolbyVisionCodecProfile.DVHE_DEN,
                    DolbyVisionCodecProfile.DVHE_DTH,
                    DolbyVisionCodecProfile.DVAV_SE,
                    DolbyVisionCodecProfile.DVAV_110,
                ),
            ),
        )
    }

    @Test
    fun dolbyVisionIsClaimedOnlyWhenDecoderAndDisplayBothAgree() {
        assertEquals(
            mapOf("dv" to "1", "dvprofile" to "5,8"),
            dolbyVisionCaps(listOf(5, 8), displaySupportsDolbyVision = true),
        )
        // An HDR10-only panel: claiming DV buys a stream the TV cannot show.
        assertEquals(emptyMap<String, String>(), dolbyVisionCaps(listOf(5, 8), false))
        // No DV decoder: the display alone proves nothing.
        assertEquals(emptyMap<String, String>(), dolbyVisionCaps(emptyList(), true))
    }

    @Test
    fun capsDocumentKeepsDisplayPresentationAndDecoderClaimsSeparate() {
        val video = videoCodecCaps(
            listOf(
                VideoDecoderLimit("h264", 2160),
                VideoDecoderLimit("hevc", 2160),
                VideoDecoderLimit("av1", 2160, hardwareAccelerated = false),
            ),
        )
        val client = ClientInfo("android", "52", "Shield")

        val hdr10Only = capsDocument(
            video = video,
            audio = listOf("aac", "truehd"),
            hdrTypes = setOf(HdrType.HDR10, HdrType.HLG),
            decoderDolbyVisionProfiles = listOf(7, 8),
            client = client,
        )
        assertEquals(DisplayCaps(hdr = true, dolby_vision = false), hdr10Only.display)
        assertTrue(hdr10Only.video.all { it.present.toSet() == setOf("sdr", "pq", "hlg") })
        assertTrue(hdr10Only.video.all { it.dv_profiles == null })
        assertEquals(1080, hdr10Only.video.single { it.codec == "av1" }.max_height)

        val dolbyVision = capsDocument(
            video = video,
            audio = listOf("aac", "truehd"),
            hdrTypes = setOf(HdrType.DOLBY_VISION, HdrType.HDR10),
            decoderDolbyVisionProfiles = listOf(7, 8),
            client = client,
        )
        assertEquals(listOf(7, 8), dolbyVision.video.single { it.codec == "hevc" }.dv_profiles)
        assertTrue(dolbyVision.display.dolby_vision)
        assertNull(dolbyVision.video.single { it.codec == "h264" }.dv_profiles)
        assertEquals(listOf("progressive", "hls", "hls-bounded-range-v1"), dolbyVision.transports)
        assertFalse(dolbyVision.transports.any { it.startsWith("plurx-internal-relay-") })
        assertEquals(DIRECT_PLAY_CONTAINERS.split(','), dolbyVision.containers)

        val wire = Json.encodeToString(dolbyVision)
        assertTrue(wire.contains("\"v\":2"))
        assertTrue(wire.contains("\"max_height\":2160"))
        assertTrue(wire.contains("\"dv_profiles\":[7,8]"))
        assertFalse(wire.contains("dv_transport"))
    }

    @Test
    fun legacyPresentationClaimsMatchTheV2DisplayAndHevcPqFacts() {
        val hevc = videoCodecCaps(listOf(VideoDecoderLimit("hevc", 2160)))
        assertEquals(
            mapOf("hdr" to "1", "hdr10t" to "1"),
            legacyPresentationClaims(hevc, setOf(HdrType.HDR10)),
        )

        val vp9Only = videoCodecCaps(listOf(VideoDecoderLimit("vp9", 2160)))
        assertEquals(
            mapOf("hdr" to "1", "hdr10t" to "0"),
            legacyPresentationClaims(vp9Only, setOf(HdrType.HDR10, HdrType.HLG)),
        )
        assertEquals(
            mapOf("hdr" to "0", "hdr10t" to "0"),
            legacyPresentationClaims(hevc, emptySet()),
        )
    }

    @Test
    fun decisionPostFallsBackOnlyForTheMixedFleetStatuses() {
        assertTrue(shouldFallBackToLegacyDecision(400))
        assertTrue(shouldFallBackToLegacyDecision(404))
        assertTrue(shouldFallBackToLegacyDecision(405))
        assertFalse(shouldFallBackToLegacyDecision(401))
        assertFalse(shouldFallBackToLegacyDecision(500))
    }

    @Test
    // client-fix: android.audio-route-sink-claim source=clients/android/app/src/main/java/tv/plurx/app/data/CapsPolicy.kt anchor="internal fun audioSinkClaims("
    fun theAudioSinkClaimFollowsTheRouteAndPassesBitstreamsOnlyToTheSink() {
        // A handset: stereo PCM, software E-AC-3 decode, no receiver.
        val phone = audioSinkClaims(setOf("audio/eac3"), emptySet(), pcmChannels = 2)
        assertEquals(listOf("aac", "mp3", "flac", "eac3"), phone.map { it.codec })
        assertTrue(phone.all { it.max_channels == 2 && !it.passthrough })
        assertTrue(phone.first { it.codec == "aac" }.sample_rates_hz.contains(48_000))

        // A television on a 5.1 HDMI receiver that takes AC-3 and E-AC-3.
        val receiver = audioSinkClaims(
            setOf("audio/ac3", "audio/eac3"),
            setOf(AudioSinkEncoding.AC3, AudioSinkEncoding.E_AC3),
            pcmChannels = 6,
        ).associateBy { it.codec }
        assertEquals(6, receiver.getValue("aac").max_channels)
        assertTrue(receiver.getValue("eac3").passthrough)
        assertEquals(8, receiver.getValue("eac3").max_channels)
        assertTrue(receiver.getValue("ac3").passthrough)
        assertEquals(6, receiver.getValue("ac3").max_channels)

        // JOC alone is not plain E-AC-3: decoded at the route's channels.
        val joc = audioSinkClaims(setOf("audio/eac3"), setOf(AudioSinkEncoding.E_AC3_JOC), 2)
            .first { it.codec == "eac3" }
        assertFalse(joc.passthrough)
        assertEquals(2, joc.max_channels)

        // Neither decoder nor sink: no Dolby claim at all; out-of-range route
        // counts clamp, never a guessed surround claim.
        val bare = audioSinkClaims(emptySet(), emptySet(), pcmChannels = 0)
        assertEquals(listOf("aac", "mp3", "flac"), bare.map { it.codec })
        assertTrue(bare.all { it.max_channels == 2 })
        assertEquals(8, audioSinkClaims(emptySet(), emptySet(), 16).first().max_channels)
    }

    @Test
    fun audioIsClaimedFromADecoderOrFromTheSink() {
        val base = listOf("aac", "mp3", "opus", "flac")

        // Neither: bare stereo output.
        assertEquals(base, audioCodecClaims(emptySet(), emptySet()))

        // Decoder only — a phone that decodes E-AC3 in software.
        assertEquals(
            base + listOf("eac3"),
            audioCodecClaims(setOf("audio/eac3"), emptySet()),
        )

        // Sink only — a Shield with no TrueHD decoder feeding an AVR that
        // decodes it. This is the case that used to lose lossless Atmos.
        assertEquals(
            base + listOf("truehd"),
            audioCodecClaims(emptySet(), setOf(AudioSinkEncoding.DOLBY_TRUEHD)),
        )

        // Both, from either side, and never duplicated.
        assertEquals(
            base + listOf("ac3", "eac3", "dts", "truehd"),
            audioCodecClaims(
                setOf("audio/ac3", "audio/vnd.dts"),
                setOf(
                    AudioSinkEncoding.AC3,
                    AudioSinkEncoding.E_AC3_JOC,
                    AudioSinkEncoding.DTS_HD,
                    AudioSinkEncoding.DOLBY_TRUEHD,
                ),
            ),
        )
    }

    @Test fun hdmiPcmChannelsTakeTheWidestSinkAndFallBackToStereo() {
        assertEquals(2, Caps.hdmiPcmChannels(emptyList<List<Int>>()))
        assertEquals(2, Caps.hdmiPcmChannels(listOf(listOf(2))))
        assertEquals(8, Caps.hdmiPcmChannels(listOf(listOf(2, 6), listOf(8))))
    }

    @Test fun mpeg2IsClaimedOnlyFromAHardwareDecoder() {
        val software = videoCodecCaps(listOf(
            VideoDecoderLimit("h264", 1080),
            VideoDecoderLimit("mpeg2video", 1080, hardwareAccelerated = false),
        ))
        assertEquals(listOf("h264"), software.codecs)
        val hardware = videoCodecCaps(listOf(
            VideoDecoderLimit("h264", 1080),
            VideoDecoderLimit("mpeg2video", 1080, hardwareAccelerated = false),
            VideoDecoderLimit("mpeg2video", 1080, hardwareAccelerated = true),
        ))
        assertEquals(listOf("h264", "mpeg2video"), hardware.codecs)
        assertEquals(1080, hardware.maxHeights["mpeg2video"])
    }
}

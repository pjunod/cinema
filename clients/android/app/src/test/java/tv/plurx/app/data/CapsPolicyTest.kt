package tv.plurx.app.data

import android.media.MediaCodecInfo.CodecProfileLevel
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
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
        assertEquals(DisplayPeak(3000, DisplayPeakSource.Viewer), displayPeak(null, HdrDisplayPeak.fromStorage("3000")))
        assertEquals(HdrDisplayPeak.Auto, HdrDisplayPeak.fromStorage("corrupt"))
    }

    @Test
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
    fun decoderEnvelopeAsksMedia3AtEveryRectangleAndRate() {
        val source = java.io.File("src/main/java/tv/plurx/app/data/Caps.kt").readText()
        val limits = source.substringAfter("private fun videoDecoderLimits(").substringBefore("    /**")
        assertTrue(limits.contains("admits(width, height, 30.0)"))
        // The largest rectangle is chosen by the same check, in the per-level
        // rule the probe hands its `supports` to.
        assertTrue(limits.contains("decoderLevelRectangles(sizes, ::supports, ::measuredRate)"))
        // Asked for every level as it stands, straight after the helpers it
        // is handed: a profile condition wrapped around the call (the fault
        // this rule replaced) would sit between these lines.
        assertTrue(limits.contains(
            "                        // mapped profile.\n" +
                "                        decoderLevelRectangles(sizes, ::supports, ::measuredRate)" +
                ".forEachIndexed { index, (size, rate) ->\n" +
                "                            add(limitFor(size, rate, faster = index > 0))\n" +
                "                        }\n",
        ))
        assertTrue(source.substringAfter("internal fun decoderLevelRectangles(").substringBefore("    internal fun ")
            .contains("supports(it, 30.0)"))
        assertTrue(limits.contains("admits(width, height, cadence)"))
        assertTrue(limits.contains("highestAcceptedRate(minOf("))
        assertTrue(limits.contains("supports(size, cadence)"))
        assertTrue(source.contains("selector.isVideoSizeAndRateSupportedV21(width, height, rate)"))
        val probe = source.substringAfter("private fun hlsHevcSampleEntries(").substringBefore("private fun ")
        assertTrue(probe.contains("val rate = entry.maxFrameRate"))
    }

    @Test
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

    /**
     * An unrecognized H.264 decoder profile still carries its measured width.
     * A height-only entry can admit a 2592x1080
     * scope rung the decoder could not open. The measured width now travels
     * with every entry, profile or not.
     */
    @Test
    fun profileLessDecoderEntriesKeepTheirMeasuredWidth() {
        val caps = videoCodecCaps(listOf(
            VideoDecoderLimit("h264", 1080, profiles = listOf("high"), maxWidth = 1920,
                maxFrameRate = DecoderFrameRate(60, 1)),
            // Unrecognized profile: no mapped profile, so no measured rate.
            VideoDecoderLimit("h264", 1080, profiles = emptyList(), maxWidth = 1920),
        ))
        assertEquals(listOf(1920, 1920), caps.decoderEntries.map { it.maxWidth })
        val unmapped = caps.decoderEntries.single { it.profiles.isEmpty() }
        assertNull(unmapped.maxFrameRate)
        val wire = caps.videoEntries(emptyList(), emptyList())
        assertTrue(wire.all { it.max_width == 1920 && it.max_height == 1080 })

        // A software ceiling clamps its width to the same HD rectangle and
        // drops the rate it no longer measured.
        val software = videoCodecCaps(listOf(
            VideoDecoderLimit("hevc", 2160, hardwareAccelerated = false, profiles = listOf("main"),
                maxWidth = 3840, maxFrameRate = DecoderFrameRate(30, 1)),
        )).decoderEntries.single()
        assertEquals(1080, software.maxHeight)
        assertEquals(1920, software.maxWidth)
        assertNull(software.maxFrameRate)
    }

    @Test
    fun constrainedH264ProfilesKeepTheirOwnNamesAndMeasuredWidths() {
        val profiles = listOf(CodecProfileLevel.AVCProfileConstrainedBaseline, CodecProfileLevel.AVCProfileConstrainedHigh)
        val limits = profiles.map { profile ->
            VideoDecoderLimit("h264", 1080,
                profiles = listOf(requireNotNull(Caps.videoProfileName("h264", profile))), maxWidth = 1920)
        }
        val wire = videoCodecCaps(limits).videoEntries(emptyList(), emptyList())
        assertEquals(setOf("constrainedbaseline", "constrainedhigh"), wire.flatMap { it.profiles }.toSet())
        assertTrue(wire.all { it.max_width == 1920 && it.max_height == 1080 })
    }

    @Test
    fun constrainedAvcKeepsTheSmallerVerifiedFastRaster() {
        val hd = 1920 to 1080
        val fast = 1280 to 720
        val small = 854 to 480
        val sizes = listOf(hd, fast, small)
        assertEquals(listOf(fast), Caps.fasterConstrainedAvcSizes(sizes, hd, 30.0) { size, rate ->
            (size == hd && rate <= 30.0) || (size != hd && rate <= 60.0)
        })
        assertTrue(Caps.fasterConstrainedAvcSizes(sizes, hd, 60.0) { _, _ -> true }.isEmpty())
        val ntsc = 60_000.0 / 1001
        val exactCadence = Caps.measuredDecoderFrameRate(ntsc) { it <= ntsc }
        val fastRow = videoCodecCaps(listOf(
            VideoDecoderLimit("h264", fast.second, profiles = listOf("constrainedbaseline"),
                maxWidth = fast.first, maxFrameRate = exactCadence),
        )).videoEntries(emptyList(), emptyList()).single()
        assertEquals(DecoderFrameRate(60_000, 1001), fastRow.max_frame_rate)
        assertEquals(1280, fastRow.max_width)
        val roundedLimit = 59.94
        assertEquals(DecoderFrameRate(59_940, 1000),
            Caps.measuredDecoderFrameRate(roundedLimit) { it <= roundedLimit })
    }

    @Test
    fun aDecoderThatTradesSizeForCadenceClaimsBothRectangles() {
        // The hardware AVC decoder of a Ugoos AM9 Pro (Android 14) vouches
        // for 3840x2160 at 30 and 1920x1080 at 60, in every profile. Claiming
        // only the larger rectangle sent 1080p59.94 High to a transcode. The
        // rule takes no profile: it holds for High as for a constrained one.
        val uhd = 3840 to 2160
        val hd = 1920 to 1080
        val sizes = listOf(uhd, 2560 to 1440, hd, 1280 to 720, 854 to 480, 640 to 360)
        fun supports(size: Pair<Int, Int>, rate: Double) =
            if (size.second > 1080) rate <= 30.0 else rate <= 60.0
        fun measured(size: Pair<Int, Int>) =
            Caps.measuredDecoderFrameRate(if (size.second > 1080) 30.0 else 60.0) { supports(size, it) }
        val rectangles = Caps.decoderLevelRectangles(sizes, ::supports, ::measured)
        assertEquals(listOf(uhd to DecoderFrameRate(30_000, 1000), hd to DecoderFrameRate(60_000, 1000)), rectangles)
        val wire = videoCodecCaps(rectangles.mapIndexed { index, (size, rate) ->
            VideoDecoderLimit("h264", size.second, hardwareAccelerated = true, profiles = listOf("high"),
                maxWidth = size.first, maxFrameRate = rate, fasterRaster = index > 0)
        }).videoEntries(emptyList(), emptyList())
        // Neither rectangle covers the other, so both survive to the wire.
        assertEquals(
            listOf(Triple(3840, 2160, DecoderFrameRate(30, 1)), Triple(1920, 1080, DecoderFrameRate(60, 1))),
            wire.map { Triple(it.max_width, it.max_height, it.max_frame_rate) },
        )
        // A decoder whose largest rectangle already carries 60 adds nothing,
        // and neither does a level with no measured rate (an unmapped profile):
        // its one rectangle admits any rate.
        assertEquals(listOf(uhd to DecoderFrameRate(60_000, 1000)),
            Caps.decoderLevelRectangles(sizes, { _, rate -> rate <= 60.0 }) { DecoderFrameRate(60_000, 1000) })
        assertEquals(listOf(uhd to null), Caps.decoderLevelRectangles(sizes, ::supports) { null })
        assertEquals(emptyList<Any>(), Caps.decoderLevelRectangles(sizes, { _, _ -> false }) { null })
        // The exact broadcast cadence is kept for every profile, not rounded
        // down to 59.940, which would refuse a 60000/1001 source.
        val ntsc = 60_000.0 / 1001
        assertEquals(DecoderFrameRate(60_000, 1001), Caps.measuredDecoderFrameRate(ntsc) { it <= ntsc })
    }

    @Test
    fun fasterRectanglesNeverPushTheDocumentPastTheEntryContract() {
        // One level per profile name: distinct rows that compaction cannot merge.
        fun levels(count: Int) = (0 until count).flatMap { index ->
            listOf(
                VideoDecoderLimit("h264", 2160, profiles = listOf("p$index"), maxWidth = 3840,
                    maxFrameRate = DecoderFrameRate(30, 1)),
                VideoDecoderLimit("h264", 1080, profiles = listOf("p$index"), maxWidth = 1920,
                    maxFrameRate = DecoderFrameRate(60, 1), fasterRaster = true),
            )
        }
        val within = videoCodecCaps(levels(MAX_CLIENT_DECODER_ENTRIES / 2)).videoEntries(emptyList(), emptyList())
        assertEquals(MAX_CLIENT_DECODER_ENTRIES, within.size)
        // One level more would be 66 rows: the additions go, every level's own claim stays.
        val over = videoCodecCaps(levels(MAX_CLIENT_DECODER_ENTRIES / 2 + 1)).videoEntries(emptyList(), emptyList())
        assertEquals(MAX_CLIENT_DECODER_ENTRIES / 2 + 1, over.size)
        assertTrue(over.all { it.max_height == 2160 })
    }

    @Test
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
    fun socNameJoinsWhatThePlatformSaysAndLeavesOutPlaceholders() {
        assertEquals("Amlogic S905X5", socName("Amlogic", "S905X5"))
        assertEquals("S905X5", socName("unknown", " S905X5 "))
        assertEquals("", socName("unknown", "UNKNOWN"))
        assertEquals("", socName(null, ""))
        assertEquals(64, socName("V".repeat(60), "M".repeat(60)).length)
    }

    @Test
    fun capabilityDiagnosticsExplainWhyDolbyVisionWasNotClaimed() {
        fun decoder(name: String) = DolbyVisionDecoderFacts(
            name = name,
            levels = mapOf(DolbyVisionCodecProfile.DVHE_STN to 0x100),
            tunneling = false,
        )
        assertEquals(
            "display-no-dv",
            capabilityDiagnostics(
                "0.2.7(28)",
                setOf(HdrType.HDR10),
                listOf(decoder("dv.decoder")),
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
            )["dvstatus"],
        )
        assertEquals(
            "decoder-no-profiles",
            capabilityDiagnostics(
                "0.2.7(28)",
                setOf(HdrType.DOLBY_VISION),
                listOf(DolbyVisionDecoderFacts("dv.decoder", emptyMap(), tunneling = false)),
                emptyList(),
            )["dvstatus"],
        )
        val ready = capabilityDiagnostics(
            "0.2.7(28)",
            setOf(HdrType.DOLBY_VISION, HdrType.HDR10),
            listOf(decoder("c2.vendor.dv.decoder")),
            listOf(5),
        )
        assertEquals("ready", ready["dvstatus"])
        assertEquals("1,2", ready["hdrtypes"])
        assertEquals("32", ready["dvraw"])
        assertEquals("c2.vendor.dv.decoder", ready["dvdecoders"])
        assertEquals("32:256", ready["dvlevels"])
    }

    @Test
    fun dolbyVisionFactsStayPerDecoderWithEachProfilesHighestLevel() {
        // Three decoders with different ceilings, as a television SoC ships
        // them. Flattened, the HEVC decoder's UHD60 would read as the AVC
        // decoder's ceiling too.
        val facts = dolbyVisionDecoderFacts(
            listOf(
                DolbyVisionDecoderRow(
                    "c2.vendor.dvhe",
                    listOf(0x20 to 0x20, 0x20 to 0x100, 0x100 to 0x40),
                    tunneling = true,
                ),
                DolbyVisionDecoderRow("c2.vendor.dvav", listOf(0x200 to 0x10), tunneling = false),
                // The selector lists a component again under an alias.
                DolbyVisionDecoderRow("c2.vendor.dvhe", listOf(0x100 to 0x100), tunneling = false),
            ),
        )
        assertEquals(listOf("c2.vendor.dvhe", "c2.vendor.dvav"), facts.map { it.name })
        assertEquals(mapOf(0x20 to 0x100, 0x100 to 0x100), facts[0].levels)
        assertEquals(true, facts[0].tunneling)
        assertEquals(mapOf(0x200 to 0x10), facts[1].levels)
        assertEquals(false, facts[1].tunneling)

        val diagnostics = capabilityDiagnostics("1(1)", setOf(HdrType.DOLBY_VISION), facts, listOf(5, 8))
        assertEquals("c2.vendor.dvhe,c2.vendor.dvav", diagnostics["dvdecoders"])
        assertEquals("32:256,256:256|t;512:16", diagnostics["dvlevels"])
        assertEquals("32,256,512", diagnostics["dvraw"])
    }

    @Test
    fun dolbyVisionDiagnosticsDropWholeDecodersAtTheValueLimit() {
        // `dvlevels` is read by position against `dvdecoders`; a value cut in
        // the middle of an entry would be rejected by the file-context check
        // or, worse, describe the wrong decoder.
        val decoders = (1..12).map { index ->
            DolbyVisionDecoderFacts(
                name = "c2.vendor.dolby-vision.decoder.number-$index",
                levels = mapOf(0x20 to 0x100, 0x100 to 0x100),
                tunneling = false,
            )
        }
        val diagnostics = capabilityDiagnostics("1(1)", setOf(HdrType.DOLBY_VISION), decoders, listOf(5))
        val names = diagnostics.getValue("dvdecoders").split(",")
        val levels = diagnostics.getValue("dvlevels").split(";")
        assertEquals(names.size, levels.size)
        assertEquals(decoders.take(names.size).map { it.name }, names)
        assertEquals(true, names.size in 1 until decoders.size)
        assertEquals(true, diagnostics.getValue("dvdecoders").length <= DIAGNOSTIC_VALUE_LIMIT)
        assertEquals(true, diagnostics.getValue("dvlevels").length <= DIAGNOSTIC_VALUE_LIMIT)
        assertEquals(true, levels.all { it == "32:256,256:256" })
    }

    @Test
    fun aLongLevelListAloneAlsoDropsWholeDecoders() {
        // Short names, many profiles: the names fit many times over, so the
        // levels value is what reaches the limit here.
        val decoders = (1..12).map { index ->
            DolbyVisionDecoderFacts(
                name = "d$index",
                levels = (0..9).associate { (1 shl it) to 65536 },
                tunneling = true,
            )
        }
        val diagnostics = capabilityDiagnostics("1(1)", setOf(HdrType.DOLBY_VISION), decoders, listOf(5))
        val names = diagnostics.getValue("dvdecoders").split(",")
        val levels = diagnostics.getValue("dvlevels").split(";")
        assertEquals(names.size, levels.size)
        assertEquals(decoders.take(names.size).map { it.name }, names)
        assertEquals(true, names.size in 1 until decoders.size)
        assertEquals(true, diagnostics.getValue("dvdecoders").length < DIAGNOSTIC_VALUE_LIMIT / 4)
        assertEquals(true, diagnostics.getValue("dvlevels").length <= DIAGNOSTIC_VALUE_LIMIT)
        assertEquals(true, levels.all { it.endsWith("|t") && it.split(",").size == 10 })
    }

    @Test
    fun aDocumentDecisionCarriesTheProbeEvidenceInItsQuery() {
        // The abilities are the request body. Without these on the query a
        // current server logged every Android decision with empty evidence.
        val diagnostics = capabilityDiagnostics(
            "1(1)",
            setOf(HdrType.DOLBY_VISION),
            listOf(DolbyVisionDecoderFacts("c2.vendor.dolby-vision.decoder", mapOf(0x20 to 0x100), tunneling = false)),
            listOf(5),
        )
        val query = decisionDocumentQuery(mapOf("force" to "auto", "audio" to "2"), diagnostics)
        assertEquals("auto", query["force"])
        assertEquals("2", query["audio"])
        for (key in listOf("capver", "hdrtypes", "dvdecoders", "dvraw", "dvlevels", "dvstatus")) {
            assertEquals(key, diagnostics.getValue(key), query[key])
        }
        // An empty value says nothing and is left off; the request's own keys
        // are never displaced.
        val bare = decisionDocumentQuery(mapOf("force" to "original"), mapOf("dvraw" to "", "force" to "auto"))
        assertEquals(mapOf("force" to "original"), bare)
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
        assertEquals(DisplayCaps(hdr = true, dolby_vision = false, hdr10plus = false), hdr10Only.display)
        val hdr10plus = capsDocument(
            video = video,
            audio = listOf("aac"),
            hdrTypes = setOf(HdrType.HDR10, HdrType.HDR10_PLUS),
            decoderDolbyVisionProfiles = emptyList(),
            client = client,
        )
        assertEquals(true, hdr10plus.display?.hdr10plus)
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
        assertEquals(listOf("progressive", "hls", "hls-bounded-range-v1", "hls-split-av-v1"), dolbyVision.transports)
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
    fun everySinkCarriesEvidenceThatAgreesWithTheLegacyFlag() {
        val decoded = AudioSinkEvidence(decode = true, offload = false, passthrough = false, objects = false)

        // A handset: stereo PCM, decoders only. Everything is decoded here.
        val phone = audioSinkClaims(setOf("audio/ac3", "audio/eac3"), emptySet(), pcmChannels = 2)
        assertEquals(listOf("aac", "mp3", "flac", "ac3", "eac3"), phone.map { it.codec })
        assertTrue(phone.all { it.evidence == decoded })

        // A television on an HDMI receiver advertising AC-3, E-AC-3 and the
        // JOC (Atmos) variant, with decoders for both on the box.
        val receiver = audioSinkClaims(
            setOf("audio/ac3", "audio/eac3"),
            setOf(AudioSinkEncoding.AC3, AudioSinkEncoding.E_AC3, AudioSinkEncoding.E_AC3_JOC),
            pcmChannels = 8,
        ).associateBy { it.codec }
        assertEquals(
            AudioSinkEvidence(decode = true, offload = false, passthrough = true, objects = false),
            receiver.getValue("ac3").evidence,
        )
        assertEquals(
            AudioSinkEvidence(decode = true, offload = false, passthrough = true, objects = true),
            receiver.getValue("eac3").evidence,
        )
        assertEquals(decoded, receiver.getValue("aac").evidence)

        // The same receiver feeding a box with no Dolby decoders: passthrough
        // is the only evidence, and it is enough.
        val sinkOnly = audioSinkClaims(
            emptySet(),
            setOf(AudioSinkEncoding.AC3, AudioSinkEncoding.E_AC3),
            pcmChannels = 6,
        ).associateBy { it.codec }
        assertEquals(
            AudioSinkEvidence(decode = false, offload = false, passthrough = true, objects = false),
            sinkOnly.getValue("eac3").evidence,
        )

        // TV speakers: stereo PCM, no bitstream; JOC alone earns neither a
        // passthrough claim nor objects on a local decode.
        val speakers = audioSinkClaims(setOf("audio/eac3"), setOf(AudioSinkEncoding.E_AC3_JOC), 2)
        assertEquals(decoded, speakers.first { it.codec == "eac3" }.evidence)

        // The server's rules, checked over every route above: evidence on
        // every sink, at least one way to reproduce it, the legacy flag equal
        // to its passthrough, objects only on a codec that carries them,
        // offload never claimed.
        listOf(phone, receiver.values.toList(), sinkOnly.values.toList(), speakers).flatten().forEach { sink ->
            val evidence = requireNotNull(sink.evidence) { sink.codec }
            assertTrue(sink.codec, evidence.decode || evidence.offload || evidence.passthrough)
            assertEquals(sink.codec, sink.passthrough, evidence.passthrough)
            assertFalse(sink.codec, evidence.offload)
            if (evidence.objects) assertTrue(sink.codec in setOf("truehd", "eac3", "dts"))
        }
    }

    @Test
    fun flacIsClaimedLosslessUpToWhatTheDecoderTakesOnEveryRoute() {
        fun flac(route: Int, decoder: Int?) =
            audioSinkClaims(setOf("audio/eac3"), emptySet(), route, flacDecoderChannels = decoder)
                .single { it.codec == "flac" }
        // A phone's speakers play two channels of what its decoder takes.
        for (route in listOf(2, 8)) {
            val sink = flac(route, 8)
            assertEquals(route, sink.max_channels)
            assertEquals(8, sink.evidence?.decode_max_channels)
            assertEquals(listOf("5.1(side)", "7.1"), sink.evidence?.lossless_encode_layouts)
        }
        assertEquals(8, flac(2, 12).evidence?.decode_max_channels)
        assertEquals(listOf("5.1(side)"), flac(8, 6).evidence?.lossless_encode_layouts)
        assertNull(flac(8, 2).evidence?.lossless_encode_layouts)
        // An unreadable registry claims what it claimed before.
        assertEquals(AudioSinkEvidence(true, false, false, false), flac(8, null).evidence)
        val wire = Json.encodeToString(flac(2, 8))
        assertTrue(wire, wire.contains(""""decode_max_channels":8,"lossless_encode_layouts":["5.1(side)","7.1"]"""))
        assertFalse(Json.encodeToString(flac(2, null)).contains("null"))
        // Both the decision and the route check read the decoder.
        assertEquals(2, java.io.File("src/main/java/tv/plurx/app/data/Caps.kt").readText()
            .split("flacDecoderChannels(codecs))").size - 1)
    }

    @Test
    fun aSharedStartLeavesOutTheLosslessClaim() {
        val document = capsDocument(
            video = videoCodecCaps(listOf(VideoDecoderLimit("h264", 1080))),
            audio = listOf("aac"), hdrTypes = emptySet(), decoderDolbyVisionProfiles = emptyList(),
            client = ClientInfo("android", "52", "test device"),
            audioSinks = audioSinkClaims(emptySet(), emptySet(), 8, flacDecoderChannels = 8),
        )
        val shared = document.forSharedPlay()
        assertEquals(document.copy(audio_sinks = audioSinkClaims(emptySet(), emptySet(), 8)), shared)
        assertTrue(shared.forSharedPlay() === shared)
    }

    @Test
    fun theVersionedClaimTravelsWithItsEvidenceInSnakeCase() {
        val sinks = audioSinkClaims(setOf("audio/eac3"), setOf(AudioSinkEncoding.E_AC3, AudioSinkEncoding.E_AC3_JOC), 6)
        fun document(audioSinks: List<AudioSinkClaim>) = capsDocument(
            video = videoCodecCaps(listOf(VideoDecoderLimit("h264", 1080))),
            audio = listOf("aac"),
            hdrTypes = emptySet(),
            decoderDolbyVisionProfiles = emptyList(),
            client = ClientInfo("android", "52", "test device"),
            audioSinks = audioSinks,
        )
        val versioned = document(sinks)
        assertEquals(AUDIO_SINK_EVIDENCE_VERSION, versioned.audio_sink_version)

        val wire = Json.parseToJsonElement(Json.encodeToString(versioned)).jsonObject
        assertEquals(2, wire.getValue("audio_sink_version").jsonPrimitive.int)
        val eac3 = wire.getValue("audio_sinks").jsonArray.map { it.jsonObject }
            .first { it.getValue("codec").jsonPrimitive.content == "eac3" }
        assertTrue(eac3.getValue("passthrough").jsonPrimitive.boolean)
        val evidence = eac3.getValue("evidence").jsonObject
        // Every field is on the wire, false ones included.
        assertEquals(setOf("decode", "offload", "passthrough", "objects"), evidence.keys)
        assertTrue(evidence.getValue("objects").jsonPrimitive.boolean)
        assertFalse(evidence.getValue("offload").jsonPrimitive.boolean)
        val aac = wire.getValue("audio_sinks").jsonArray.map { it.jsonObject }
            .first { it.getValue("codec").jsonPrimitive.content == "aac" }
        assertTrue(aac.getValue("evidence").jsonObject.getValue("decode").jsonPrimitive.boolean)

        // No sinks: no version either, the legacy audio contract.
        val legacy = Json.encodeToString(document(emptyList()))
        assertFalse(legacy.contains("audio_sink_version"))
        assertFalse(legacy.contains("evidence"))

        // Replacing the claim keeps the two together.
        assertEquals(2, document(emptyList()).withAudioClaim(sinks).audio_sink_version)
        assertNull(versioned.withAudioClaim(emptyList()).audio_sink_version)
    }

    @Test
    fun legacyAudioTracksDecodersAcrossReceiverLoss() {
        val base = listOf("aac", "mp3", "opus", "flac")
        val encodings = setOf(
            AudioSinkEncoding.AC3, AudioSinkEncoding.E_AC3,
            AudioSinkEncoding.DOLBY_TRUEHD, AudioSinkEncoding.DTS_HD,
        )
        val receiver = audioSinkClaims(emptySet(), encodings, 6)
        assertEquals(base, audioCodecClaims(receiver))
        assertEquals(listOf("ac3", "eac3", "truehd"), receiver.filter { it.passthrough }.map { it.codec })
        assertEquals(listOf(48_000), receiver.single { it.codec == "truehd" }.sample_rates_hz)

        val stale = capsDocument(
            video = videoCodecCaps(listOf(VideoDecoderLimit("h264", 1080))),
            audio = base + listOf("ac3", "eac3", "truehd", "dts"),
            hdrTypes = emptySet(),
            decoderDolbyVisionProfiles = emptyList(),
            client = ClientInfo("android", "52", "test device"),
            audioSinks = receiver,
        )
        assertEquals(base, stale.withAudioClaim(emptyList()).audio)
        assertEquals(base, stale.withAudioClaim(receiver).audio)
        val phone = audioSinkClaims(setOf("audio/eac3"), emptySet(), 2)
        assertEquals(base + "eac3", stale.withAudioClaim(phone).audio)
        val both = audioSinkClaims(setOf("audio/ac3", "audio/true-hd", "audio/vnd.dts"), encodings, 6)
        assertEquals(base + listOf("ac3", "truehd"), stale.withAudioClaim(both).audio)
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

    @Test fun mpeg4IsClaimedFromAHardwareDecoderWithThePackagingsThePlayerReads() {
        val software = videoCodecCaps(listOf(
            VideoDecoderLimit("h264", 1080),
            VideoDecoderLimit("mpeg4", 288, hardwareAccelerated = false),
        ))
        assertEquals(listOf("h264"), software.codecs)
        val hardware = videoCodecCaps(listOf(
            VideoDecoderLimit("h264", 1080),
            VideoDecoderLimit("mpeg4", 1080, hardwareAccelerated = true),
        ))
        assertEquals(listOf("h264", "mpeg4"), hardware.codecs)
        // The flat form cannot say where a codec is read from, so it leaves
        // this one out; named there it would be claimed for every container.
        assertEquals("h264", hardware.queryParams()["vcodec"])
        assertEquals("h264:1080", hardware.queryParams()["vmaxheight"])

        val entries = hardware.videoEntries(present = listOf("sdr"), dvProfiles = emptyList())
        val plain = entries.single { it.codec == "h264" }
        val packaged = entries.single { it.codec == "mpeg4" }
        assertNull(plain.packaging)
        assertEquals(
            listOf(VideoPackaging("mp4"), VideoPackaging("mov"), VideoPackaging("mkv")),
            packaged.packaging,
        )
        val wire = Json { explicitNulls = false }
        assertFalse(wire.encodeToString(plain).contains("packaging"))
        assertTrue(
            wire.encodeToString(packaged)
                .contains(
                    """"packaging":[{"container":"mp4"},{"container":"mov"},{"container":"mkv"}]""",
                ),
        )
    }

    @Test
    fun aPackagingBoundCodecIsClaimedOnlyToAServerThatReadsPackaging() {
        val limits = listOf(VideoDecoderLimit("h264", 1080), VideoDecoderLimit("mpeg4", 360))
        // A server that predates the field ignores it on `/decision` and
        // would take MPEG-4 as claimed for every container, including the
        // Matroska Video-for-Windows tracks that play with no picture.
        assertEquals(listOf("h264"), claimableDecoderLimits(limits, emptyList()).map { it.codec })
        assertEquals(listOf("h264"), claimableDecoderLimits(limits, listOf("video_packaging_v2")).map { it.codec })
        assertEquals(limits, claimableDecoderLimits(limits, listOf("other", VIDEO_PACKAGING_FEATURE)))
        // The token covers the track kinds: this client sends only `native`.
        assertTrue(PACKAGED_VIDEO.values.flatten().all { it.track == "native" })
        assertTrue(Server().capability_features.isEmpty())
    }

    @Test
    fun aSharedPlayRequestCarriesNoFieldAnOlderServerWouldRefuse() {
        // Both servers of a shared start close every provided field against
        // their own types; the chip name is one a server before 2026-12 lacks.
        // So is `packaging`, and without it a packaging-bound codec would be
        // claimed for every container, so the codec goes with the field.
        val document = capsDocument(
            videoCodecCaps(listOf(VideoDecoderLimit("h264", 1080), VideoDecoderLimit("mpeg4", 360))),
            listOf("aac"), emptySet(), emptyList(),
            ClientInfo("android", "fixture", "fixture", soc = "Amlogic S905X5"),
        )
        val wire = Json.encodeToString(document)
        assertTrue(wire.contains("\"soc\":\"Amlogic S905X5\""))
        assertTrue(wire.contains("\"packaging\""))
        val shared = document.forSharedPlay()
        val sharedWire = Json.encodeToString(shared)
        assertFalse(sharedWire.contains("soc"))
        assertFalse(sharedWire.contains("packaging"))
        assertEquals(listOf("h264"), shared.video.map { it.codec })
        assertEquals(
            document.copy(
                client = document.client.copy(soc = ""),
                video = document.video.filter { it.codec == "h264" },
            ),
            shared,
        )
        // Nothing else changes, and a document without the fields is itself.
        assertTrue(shared.forSharedPlay() === shared)
    }

    @Test
    fun thePackagingRulesAreWiredWhereTheDocumentIsBuiltAndSent() {
        // The rules above are pure; these are the three places that use them.
        val data = "src/main/java/tv/plurx/app/data"
        assertTrue(
            java.io.File("$data/Caps.kt").readText()
                .contains("videoCodecCaps(claimableDecoderLimits(videoLimits, Session.capabilityFeatures))"),
        )
        assertTrue(
            java.io.File("$data/SharedDecisionClient.kt").readText()
                .contains("Caps.snapshot(device).document.forSharedPlay()"),
        )
        // The no-picture rescue is spent only once the error handler is past
        // the exits that decline it.
        val handler = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
            .substringAfter("private suspend fun handlePlayerError(")
            .substringBefore("reportControlEvidence(")
        assertTrue(handler.contains("paused error parked"))
        assertTrue(handler.substringAfter("paused error parked").contains("unreadablePictureEpoch = failureEpoch"))
    }
}

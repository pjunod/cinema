package tv.plurx.app.ui.components

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.DynamicRange
import tv.plurx.app.data.HdrType
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.player.renderedRange

class MediaFactsTest {
    @Test
    fun videoFactsAreLabelledValuesNeverADottedString() {
        val file = MediaFileDto(
            id = 1, filename = "movie.mkv", video_codec = "hevc", width = 3840, height = 2160,
            hdr = "hdr10", bit_depth = 10, bitrate = 58_400_000,
        )
        assertEquals(
            listOf(
                LabelledFact("HEVC", "codec"),
                LabelledFact("3840×2160", "4K"),
                LabelledFact("HDR10", "dynamic range"),
                LabelledFact("10-bit", "depth"),
                LabelledFact("58.4 Mbps", "bitrate"),
            ),
            videoFacts(file),
        )
        assertTrue(videoFacts(file).none { "·" in it.value })
        // Dolby Vision names itself in its own section; SDR names nothing.
        assertTrue(videoFacts(file.copy(dv_profile = 7)).none { it.label == "dynamic range" })
        assertTrue(videoFacts(file.copy(hdr = "sdr")).none { it.label == "dynamic range" })
        // Unknown values are left out, not shown as a dash.
        assertEquals(listOf(LabelledFact("H264", "codec")), videoFacts(MediaFileDto(id = 2, filename = "a", video_codec = "h264")))
    }

    @Test
    fun dolbyVisionFactsKeepEveryFactAsItsOwnCell() {
        val fel = MediaFileDto(
            id = 1, filename = "fel.mkv", dv_profile = 7, dv_level = 6, dv_bl_compat_id = 6,
            dv_el_present = true, dv_el_kind = "fel",
        )
        assertEquals(
            listOf(
                LabelledFact("Profile 7", "profile", FactStyle.DolbyVision),
                LabelledFact("Dual layer", "layers"),
                LabelledFact("FEL", "full enhancement"),
                LabelledFact("HDR10", "base layer"),
                LabelledFact("6", "level"),
            ),
            dolbyVisionFacts(fel),
        )
        assertEquals("MEL", dolbyVisionFacts(fel.copy(dv_el_kind = "mel"))[2].value)
        assertEquals(LabelledFact("Not yet scanned", "enhancement layer"), dolbyVisionFacts(fel.copy(dv_el_kind = null))[2])
        val single = dolbyVisionFacts(MediaFileDto(id = 2, filename = "p8.mkv", dv_profile = 8, dv_el_present = false, dv_bl_compat_id = 1))
        assertEquals(listOf("Profile 8", "Single layer", "HDR10"), single.map { it.value })
        assertEquals(emptyList<LabelledFact>(), dolbyVisionFacts(MediaFileDto(id = 3, filename = "sdr.mkv")))
    }

    @Test
    fun fileFactsCarryContainerSizeDurationAndTheFilename() {
        val facts = fileFacts(MediaFileDto(
            id = 1, filename = "The Movie (2020).mkv", container = "matroska", size = 2_147_483_648, duration_ms = 5_400_000,
        ))
        assertEquals(
            listOf(
                LabelledFact("MATROSKA", "container"),
                LabelledFact("2.0 GB", "size"),
                LabelledFact("1:30:00", "duration"),
                LabelledFact("The Movie (2020).mkv", "filename", FactStyle.Wide),
            ),
            facts,
        )
    }

    @Test
    fun theEnhancementTimelineFollowsTheStageAndNamesWhatItWaitsOn() {
        fun status(stage: String, blocking: tv.plurx.app.data.EnhancementBlocking? = null) =
            tv.plurx.app.data.EnhancementStatus("g", stage, null, null, blocking)
        val job = tv.plurx.app.data.EnhancementBlocking("job", "dv_title_scan", "job-1")
        val qualifying = enhancementTimeline(status("qualifying", job))
        assertEquals(listOf("First frame", "Qualifying", "Preparing", "Active"), qualifying.map { it.label })
        assertEquals(listOf("done", "current", "todo", "todo"), qualifying.map { it.state })
        assertEquals("Waiting for the title scan", qualifying[1].detail)
        assertEquals("job-1", qualifying[1].jobId)
        val trial = enhancementTimeline(status("preparing", tv.plurx.app.data.EnhancementBlocking("slot_trial", null, null)))
        assertEquals(listOf("done", "done", "current", "todo"), trial.map { it.state })
        assertEquals("A short trial in a processing slot, not a job", trial[2].detail)
        val first = enhancementTimeline(status("first_frame"))
        assertEquals(listOf("current", "todo", "todo", "todo"), first.map { it.state })
        assertEquals("Waiting for the first frame", first[0].detail)
        assertNull(first[1].jobId)
    }

    @Test
    fun toneMappingPillRequiresActiveProcessingEvidence() {
        val generation = "11111111-1111-4111-8111-111111111111"
        val report = tv.plurx.app.data.EffectiveProcessingReport(generation, true, false,
            listOf("DisplayTargetMapping:600"))
        fun pills(peak: Long? = null, source: String? = null,
                  processing: tv.plurx.app.data.EffectiveProcessingReport? = null, active: String? = null) =
            playerMediaFacts(null, null, delivered = "hdr10", effectiveProcessing = processing,
                activeGeneration = active, toneMapPeakNits = peak, toneMapPeakSource = source)
                .filter { it.kind == MediaFactKind.ToneMapping }
        assertTrue(pills().isEmpty())
        assertTrue(pills(0, "cll").isEmpty())
        assertTrue(pills(1000, "unknown").isEmpty())
        assertEquals(listOf("Tone mapping"), pills(1000, "cll").map { it.label })
        assertEquals(listOf("Cinema tone mapping active"), pills(processing = report, active = generation).map { it.accessibilityLabel })
        assertTrue(pills(processing = report, active = "22222222-2222-4222-8222-222222222222").isEmpty())
        assertTrue(pills(processing = report.copy(appliedOperations = listOf("PolynomialReshape")), active = generation).isEmpty())
        assertEquals(1, pills(1000, "default", report, generation).size)
        val sdr = report.copy(hdr10Enhanced = false, sdrProcessed = true,
            appliedOperations = listOf("Bt709Gamma24Conversion", "DisplayTargetMapping:100"))
        assertTrue(playerMediaFacts(null, null, delivered = "sdr", effectiveProcessing = sdr,
            activeGeneration = generation).any { it.kind == MediaFactKind.ToneMapping })
    }

    /**
     * Bad Boys: Ride or Die tone-mapped on a VA-API node: the session says
     * `tone_mapped` but carries no peak, because that graph takes none. The
     * pill follows the flag; the peak is only detail.
     */
    @Test
    fun toneMappingPillFollowsTheSessionFlagWithoutAPeak() {
        fun pills(mapped: Boolean?, peak: Long? = null, source: String? = null) =
            playerMediaFacts(null, null, delivered = "sdr", toneMapped = mapped,
                toneMapPeakNits = peak, toneMapPeakSource = source)
                .filter { it.kind == MediaFactKind.ToneMapping }
        assertEquals(listOf("Tone mapping"), pills(true).map { it.label })
        assertEquals(1, pills(true, 1000, "cll").size)
        assertTrue(pills(false).isEmpty())
        // The flag is the server's word: a stray peak cannot overrule it.
        assertTrue(pills(false, 1000, "cll").isEmpty())
        // An older server sends no flag; its peak still answers.
        assertEquals(1, pills(null, 1000, "cll").size)
        assertTrue(pills(null).isEmpty())
    }

    @Test
    fun nativeDynAndServerToneMappingDescribeDifferentAppliedPaths() {
        val file = MediaFileDto(id = 8, filename = "native-p8.mp4", hdr = "dolby_vision",
            hdr_format = "Dolby Vision Profile 8")
        val native = tv.plurx.app.data.PlaybackEnhancement(
            listOf(tv.plurx.app.data.EnhancementBadge.DYN), emptyList(),
        )
        val direct = playerMediaFacts(file, null, delivered = "dolby_vision", rendered = "dolby_vision",
            selectedCodecMime = "video/dolby-vision", enhancement = native)
        assertEquals(listOf("DYN"), direct.filter { it.kind == MediaFactKind.Enhancement }.map { it.label })
        assertTrue(direct.none { it.kind == MediaFactKind.ToneMapping })

        val generation = "11111111-1111-4111-8111-111111111111"
        val report = tv.plurx.app.data.EffectiveProcessingReport(generation, true, false,
            listOf("RpuColorConversion", "TargetMapping", "DisplayTargetMapping:1000"))
        val processed = native.copy(requiresEffectiveProcessing = true)
        fun mapped(active: String) = playerMediaFacts(file, null, delivered = "hdr10", rendered = "hdr10",
            selectedCodecMime = "video/hevc", enhancement = processed,
            effectiveProcessing = report, activeGeneration = active)
        assertEquals(listOf("DYN"), mapped(generation).filter { it.kind == MediaFactKind.Enhancement }.map { it.label })
        assertEquals(listOf("Tone mapping"), mapped(generation).filter { it.kind == MediaFactKind.ToneMapping }.map { it.label })
        assertTrue(mapped("replacement").none { it.kind in setOf(MediaFactKind.Enhancement, MediaFactKind.ToneMapping) })
    }

    @Test
    fun hdr10EnhancedRequiresCurrentReportAndKeepsFelDetailSeparate() {
        val generation = "11111111-1111-4111-8111-111111111111"
        val report = tv.plurx.app.data.EffectiveProcessingReport(generation, true, true,
            listOf("PolynomialReshape", "RpuColorConversion"))
        val file = MediaFileDto(id = 1, filename = "fixture.mkv", hdr = "dolby_vision", hdr_format = "Dolby Vision Profile 7")
        fun fact(value: tv.plurx.app.data.EffectiveProcessingReport?, active: String?, delivered: String = "hdr10") =
            playerMediaFacts(file, null, delivered = delivered, rendered = delivered,
                effectiveProcessing = value, activeGeneration = active).first { it.kind == MediaFactKind.DynamicRange }
        assertEquals("HDR10-E", fact(report, generation).activeLabel)
        org.junit.Assert.assertTrue(fact(report, generation).accessibilityLabel.contains("FEL used: yes"))
        assertEquals("HDR10-E", fact(report.copy(felContributed = false), generation).activeLabel)
        assertEquals("HDR10", fact(null, generation).activeLabel)
        assertEquals("HDR10", fact(report, "22222222-2222-4222-8222-222222222222").activeLabel)
        assertNull(fact(report, generation, "dolby_vision").activeLabel)
    }

    @Test
    fun malformedOrOmittedAdditiveReportCannotAwardEnhancement() {
        val generation = "11111111-1111-4111-8111-111111111111"
        for (text in listOf("true", "{\"generation\":\"$generation\",\"hdr10_enhanced\":\"true\",\"fel_contributed\":false,\"applied_operations\":[\"RpuColorConversion\"]}")) {
            val report = tv.plurx.app.data.EffectiveProcessingReport.fromJson(kotlinx.serialization.json.Json.parseToJsonElement(text))
            org.junit.Assert.assertFalse(report?.matches(generation, "hdr10") ?: false)
        }
    }

    @Test
    fun portraitDimensionsUseTheShortEdgeAndCompactPlaybackFacts() {
        val file = MediaFileDto(
            id = 1,
            filename = "episode.mkv",
            width = 1_080,
            height = 1_920,
            video_codec = "hevc",
            hdr = "dolby_vision",
            hdr_format = "Dolby Vision Profile 8",
        )
        val audio = AudioTrack(
            index = 0,
            codec = "eac3",
            channels = 8,
            title = "English",
            default = true,
            object_audio = "eac3_joc",
        )

        val facts = playerMediaFacts(file, audio)

        assertEquals(listOf("1080p", "Dolby Vision P8", "ATMOS 7.1"), facts.map { it.label })
        assertEquals(
            listOf(MediaFactKind.Resolution, MediaFactKind.DynamicRange, MediaFactKind.Audio),
            facts.map { it.kind },
        )
    }

    @Test
    fun objectAudioIsTheServersProbeFactAndNeverTheTitle() {
        assertEquals("ATMOS" to "Dolby Atmos", audioMark("truehd", "truehd_atmos"))
        assertEquals("ATMOS" to "Dolby Atmos", audioMark("eac3", "eac3_joc"))
        assertEquals("DTS:X" to "DTS:X", audioMark("dts", "dts_x"))
        assertEquals("TRUEHD" to "Dolby TrueHD", audioMark("truehd", "none"))
        val titled = MediaFileDto(
            id = 1, filename = "f.mkv",
            audio_streams = listOf(
                AudioStream(index = 0, codec = "dts", channels = 8, title = "Dolby Atmos", object_audio = "none"),
                AudioStream(index = 1, codec = "truehd", channels = 8, title = null, object_audio = "truehd_atmos"),
            ),
        )
        assertEquals(listOf("Atmos", "7.1"), qualityFacts(titled).map { it.label })
        // A server that does not say leaves the codec's own name.
        val unknown = titled.copy(audio_streams = listOf(AudioStream(index = 0, codec = "truehd", channels = 8, title = "Atmos")))
        assertEquals(listOf("TrueHD", "7.1"), qualityFacts(unknown).map { it.label })
    }

    @Test
    fun detailFactsAddTheVideoCodecWithoutInventingVerticalResolution() {
        val file = MediaFileDto(
            id = 2,
            filename = "movie.mkv",
            width = 3_840,
            height = 1_608,
            video_codec = "hevc",
        )

        assertEquals(
            listOf("4K", "HEVC", "SDR"),
            detailMediaFacts(file).map { it.label },
        )
    }

    @Test
    fun lightweightItemResolutionUsesTheSameTechnicalBadgeVocabulary() {
        assertEquals("4K", itemResolutionFact(2_160)?.label)
        assertEquals(MediaFactKind.Resolution, itemResolutionFact(2_160)?.kind)
    }

    // ---- MEDIA-BADGES-PLAN §2.3: the three states, case by case -------------
    //
    // Source and delivered profiles remain visible, including active conversions.

    @Test
    fun aStrippedDolbyVisionRemuxSaysWhatItIsPlayingInstead() {
        // 6041: DV Profile 7, HDR10-compatible base, HDR panel. The server
        // stripped DV for this client, so the base layer is what arrives.
        val fact = rangeFact(
            file = dolbyVision("Dolby Vision · Profile 7 (HDR10-compatible)"),
            delivered = DynamicRange.HDR10,
            display = setOf(HdrType.HDR10),
        )

        assertEquals(FactState.Downgraded, fact.state)
        assertEquals("Dolby Vision P7 → HDR10", fact.chipText)
        assertEquals("Dolby Vision Profile 7, playing as HDR10", fact.accessibilityLabel)
    }

    @Test
    fun aPreservedDolbyVisionCopyOnADolbyVisionPanelIsLit() {
        // 6045: DV Profile 8 preserved through the copy, panel says it can
        // show DV, nothing in the decoder contradicts it.
        val fact = rangeFact(
            file = dolbyVision("Dolby Vision · Profile 8 (HDR10-compatible)"),
            delivered = DynamicRange.DOLBY_VISION,
            display = setOf(HdrType.DOLBY_VISION, HdrType.HDR10),
        )

        assertEquals(FactState.Active, fact.state)
        assertEquals("Dolby Vision P8", fact.chipText)
    }

    @Test
    fun theDecoderOverrulesTheServerWhenItSaysSomethingElseIsOnScreen() {
        // The panel claims Dolby Vision and the server preserved it, but the
        // decoder reports a PQ stream through a non-DV codec: whatever the plan
        // said, HDR10 is what the viewer is looking at.
        val fact = rangeFact(
            file = dolbyVision("Dolby Vision · Profile 8 (HDR10-compatible)"),
            delivered = DynamicRange.DOLBY_VISION,
            display = setOf(HdrType.DOLBY_VISION, HdrType.HDR10),
            decoderMime = "video/hevc",
            decoderColorTransfer = COLOR_TRANSFER_ST2084,
        )

        assertEquals(FactState.Downgraded, fact.state)
        assertEquals("Dolby Vision P8 → HDR10", fact.chipText)
    }

    @Test
    fun anHdrStreamOnAnSdrPanelIsSdr() {
        val fact = rangeFact(
            file = hdr10(),
            delivered = DynamicRange.HDR10,
            display = emptySet(),
        )

        assertEquals(FactState.Downgraded, fact.state)
        assertEquals("HDR10 → SDR", fact.chipText)
    }

    @Test
    fun aToneMappedTranscodeOfAnHdrSourceIsSdrOnAnyPanel() {
        val fact = rangeFact(
            file = hdr10(),
            delivered = DynamicRange.SDR,
            display = setOf(HdrType.HDR10),
        )

        assertEquals(FactState.Downgraded, fact.state)
        assertEquals("HDR10 → SDR", fact.chipText)
    }

    @Test
    fun anSdrSourceHasNoDynamicRangeChipAtAll() {
        val file = MediaFileDto(id = 7, filename = "sdr.mkv", width = 1_920, height = 1_080)

        assertNull(
            playerMediaFacts(file, null, delivered = DynamicRange.SDR, rendered = DynamicRange.SDR)
                .firstOrNull { it.kind == MediaFactKind.DynamicRange },
        )
    }

    @Test
    fun aServerThatDoesNotSendTheFieldKeepsTheOldSourceOnlyChip() {
        // No `delivered_dynamic_range` on the wire — the chip must not start
        // guessing. Same rendering as before this feature existed.
        val fact = playerMediaFacts(dolbyVision("Dolby Vision · Profile 7"), null)
            .single { it.kind == MediaFactKind.DynamicRange }

        assertEquals(FactState.Source, fact.state)
        assertEquals("Dolby Vision P7", fact.chipText)
        assertNull(fact.activeLabel)
    }

    @Test
    fun theDetailScreenStaysSourceOnlyBecauseThereIsNoSessionToReportOn() {
        val facts = detailMediaFacts(dolbyVision("Dolby Vision · Profile 7 (HDR10-compatible)"))

        assertEquals(
            listOf(FactState.Source),
            facts.filter { it.kind == MediaFactKind.DynamicRange }.map { it.state },
        )
    }

    @Test
    fun theSourceGradeIsReadInTheServersOwnVocabulary() {
        // A DV format string names its *base* layer's compatibility, so "Dolby
        // Vision … (HLG-compatible)" is a Dolby Vision source, not an HLG one.
        assertEquals(
            DynamicRange.DOLBY_VISION,
            sourceDynamicRange(dolbyVision("Dolby Vision · Profile 7 (HLG-compatible)")),
        )
        assertEquals(DynamicRange.HDR10, sourceDynamicRange(hdr10()))
        assertEquals(
            DynamicRange.HDR10,
            sourceDynamicRange(MediaFileDto(id = 8, filename = "plus.mkv", hdr = "hdr10", hdr_format = "HDR10+")),
        )
        assertEquals(
            DynamicRange.HLG,
            sourceDynamicRange(MediaFileDto(id = 9, filename = "hlg.mkv", hdr = "hlg")),
        )
        assertNull(sourceDynamicRange(MediaFileDto(id = 10, filename = "sdr.mkv")))
    }

    private fun rangeFact(
        file: MediaFileDto,
        delivered: String,
        display: Set<Int>,
        decoderMime: String? = null,
        decoderColorTransfer: Int? = null,
    ) = playerMediaFacts(
        file = file,
        audio = null,
        delivered = delivered,
        rendered = renderedRange(delivered, decoderMime, decoderColorTransfer, display),
    ).single { it.kind == MediaFactKind.DynamicRange }

    /** The converted state: same grade, different profile, neither half dim. */
    @Test
    fun aConvertedProfileSevenTitleShowsBothHalvesLit() {
        val fact = playerMediaFacts(
            dolbyVision("Dolby Vision · Profile 7 (HDR10-compatible)", profile = 7),
            null,
            delivered = DynamicRange.DOLBY_VISION,
            rendered = DynamicRange.DOLBY_VISION,
            deliveredDolbyVisionProfile = 8,
        ).single { it.kind == MediaFactKind.DynamicRange }

        // Active, not Downgraded. The dimmed source half means "this
        // capability is unavailable"; here the base layer is copied byte for
        // byte and what reaches the device IS Dolby Vision, so dimming it
        // would say the opposite of what happened.
        assertEquals(FactState.Active, fact.state)
        assertEquals("Dolby Vision P7 → Dolby Vision P8", fact.chipText)
        assertEquals("Dolby Vision P8", fact.activeLabel)
        assertEquals("Dolby Vision Profile 7, playing as Dolby Vision Profile 8", fact.accessibilityLabel)
    }

    @Test
    fun aPreservedTitleAtItsOwnProfileGetsNoArrow() {
        // A device that genuinely decodes this profile gets the stream
        // untouched. Nothing changed, so there is nothing to announce.
        val fact = playerMediaFacts(
            dolbyVision("Dolby Vision · Profile 8 (HDR10-compatible)", profile = 8),
            null,
            delivered = DynamicRange.DOLBY_VISION,
            rendered = DynamicRange.DOLBY_VISION,
            deliveredDolbyVisionProfile = 8,
        ).single { it.kind == MediaFactKind.DynamicRange }

        assertEquals(FactState.Active, fact.state)
        assertNull(fact.activeLabel)
    }

    @Test
    fun aServerThatOmitsTheProfileGetsExactlyTodaysChip() {
        // Absent means "no answer", not "not Dolby Vision". An older server
        // sends nothing here and the badge must be what it always was — a
        // client that renders a new state off a missing optional field is a
        // client that lies on every server that predates the field.
        val fact = playerMediaFacts(
            dolbyVision("Dolby Vision · Profile 7 (HDR10-compatible)", profile = 7),
            null,
            delivered = DynamicRange.DOLBY_VISION,
            rendered = DynamicRange.DOLBY_VISION,
        ).single { it.kind == MediaFactKind.DynamicRange }

        assertEquals(FactState.Active, fact.state)
        assertNull(fact.activeLabel)
    }

    @Test
    fun aRowWithNoProfileColumnAndNoNumberInItsLabelGetsNoArrow() {
        // Scanned before the profile columns existed: the label is the bare
        // string with no number in it. Reading a number out of prose that does
        // not have one is how a badge invents a conversion that never
        // happened.
        val fact = playerMediaFacts(
            dolbyVision("Dolby Vision"),
            null,
            delivered = DynamicRange.DOLBY_VISION,
            rendered = DynamicRange.DOLBY_VISION,
            deliveredDolbyVisionProfile = 8,
        ).single { it.kind == MediaFactKind.DynamicRange }

        assertEquals(FactState.Active, fact.state)
        assertEquals("Dolby Vision", fact.chipText)
        assertNull(fact.activeLabel)
    }

    @Test
    fun theSourceProfileIsReadFromTheColumnBeforeTheProse() {
        // The column wins, and the prose is the fallback — the same order the
        // web chip uses, so the same file cannot show an arrow on one client
        // and not the other.
        assertEquals(
            7,
            sourceDolbyVisionProfile(dolbyVision("Dolby Vision · Profile 5", profile = 7)),
        )
        assertEquals(5, sourceDolbyVisionProfile(dolbyVision("Dolby Vision · Profile 5")))
        assertNull(sourceDolbyVisionProfile(dolbyVision("Dolby Vision")))
        assertNull(sourceDolbyVisionProfile(hdr10()))
    }

    @Test
    fun aForcedTranscodeStillDimsTheSourceHalf() {
        // The converted state must not swallow the real downgrade beside it:
        // a forced 1080p rung re-encodes to SDR and reports no profile, and
        // that half MUST dim.
        val fact = playerMediaFacts(
            dolbyVision("Dolby Vision · Profile 7 (HDR10-compatible)", profile = 7),
            null,
            delivered = DynamicRange.SDR,
            rendered = DynamicRange.SDR,
        ).single { it.kind == MediaFactKind.DynamicRange }

        assertEquals(FactState.Downgraded, fact.state)
        assertEquals("SDR", fact.activeLabel)
    }

    private fun dolbyVision(format: String, profile: Int? = null) = MediaFileDto(
        id = 6_041,
        filename = "dv.mkv",
        width = 3_840,
        height = 2_160,
        video_codec = "hevc",
        hdr = "dolby_vision",
        hdr_format = format,
        dv_profile = profile,
    )

    private fun hdr10() = MediaFileDto(
        id = 6_100,
        filename = "hdr10.mkv",
        width = 3_840,
        height = 2_160,
        video_codec = "hevc",
        hdr = "hdr10",
        hdr_format = "HDR10",
    )

    private val enhancementGeneration = "11111111-1111-4111-8111-111111111111"

    private fun dolbyVisionP7() = MediaFileDto(
        id = 6_200, filename = "p7.mkv", width = 3_840, height = 2_160, video_codec = "hevc",
        hdr = "dolby_vision", hdr_format = "Dolby Vision Profile 7",
    )

    private fun enhancement(requires: Boolean) = tv.plurx.app.data.PlaybackEnhancement(
        active = listOf(tv.plurx.app.data.EnhancementBadge.FEL, tv.plurx.app.data.EnhancementBadge.DYN),
        details = listOf(
            tv.plurx.app.data.EnhancementDetail(tv.plurx.app.data.EnhancementBadge.FEL, true, "The full enhancement layer is in the picture."),
            tv.plurx.app.data.EnhancementDetail(tv.plurx.app.data.EnhancementBadge.RPU, false, "RPU reshaping is not applied on this route."),
            tv.plurx.app.data.EnhancementDetail(tv.plurx.app.data.EnhancementBadge.DYN, true, "Dynamic metadata reaches the display."),
        ),
        requiresEffectiveProcessing = requires,
    )

    @Test
    fun activeEnhancementsAreOnePillEachRightAfterTheDynamicRangeFact() {
        val audio = AudioTrack(index = 0, codec = "eac3", channels = 6, default = true)
        val facts = playerMediaFacts(
            dolbyVisionP7(), audio, delivered = DynamicRange.DOLBY_VISION, rendered = DynamicRange.DOLBY_VISION,
            enhancement = enhancement(requires = false), selectedCodecMime = "video/dolby-vision",
        )
        assertEquals(
            listOf(MediaFactKind.Resolution, MediaFactKind.DynamicRange, MediaFactKind.Enhancement,
                MediaFactKind.Enhancement, MediaFactKind.Audio),
            facts.map { it.kind },
        )
        // Exact labels, active ones only: the inactive RPU has no pill and no
        // reason text rides in the compact row.
        val pills = facts.filter { it.kind == MediaFactKind.Enhancement }
        assertEquals(listOf("FEL", "DYN"), pills.map { it.chipText })
        assertTrue(pills.all { it.state == FactState.Active })
    }

    @Test
    fun nativePillsAndInfoAgreeWhenTheDecoderFallsBackToHdr10() {
        val native = enhancement(requires = false)
        val facts = playerMediaFacts(dolbyVisionP7(), null,
            delivered = DynamicRange.DOLBY_VISION, rendered = DynamicRange.HDR10,
            enhancement = native, selectedCodecMime = "video/hevc")
        assertFalse(facts.any { it.kind == MediaFactKind.Enhancement && it.label == "DYN" })
        val shown = native.shown(null, null, DynamicRange.DOLBY_VISION, DynamicRange.HDR10, "video/hevc")
        assertFalse(checkNotNull(enhancementSummary(shown)).contains("DYN"))
        assertTrue(checkNotNull(enhancementLines(shown)).any { it.contains("not active") })
    }

    @Test
    fun noEnhancementMeansNoPills() {
        val facts = playerMediaFacts(dolbyVisionP7(), null, delivered = DynamicRange.HDR10, rendered = DynamicRange.HDR10)
        assertTrue(facts.none { it.kind == MediaFactKind.Enhancement })
        assertNull(enhancementLines(null))
    }

    @Test
    fun aProcessedDeliveryHidesPillsAndRowWithoutACurrentReport() {
        val report = tv.plurx.app.data.EffectiveProcessingReport(enhancementGeneration, true, true, listOf("PolynomialReshape"))
        fun pills(value: tv.plurx.app.data.EffectiveProcessingReport?, generation: String?) = playerMediaFacts(
            dolbyVisionP7(), null, delivered = DynamicRange.HDR10, rendered = DynamicRange.HDR10,
            effectiveProcessing = value, activeGeneration = generation, enhancement = enhancement(requires = true),
        ).filter { it.kind == MediaFactKind.Enhancement }.map { it.label }
        assertEquals(emptyList<String>(), pills(null, enhancementGeneration))
        assertEquals(emptyList<String>(), pills(report, "22222222-2222-4222-8222-222222222222"))
        assertEquals(listOf("FEL", "DYN"), pills(report, enhancementGeneration))
        // The info row follows the same gate.
        assertNull(enhancementLines(enhancement(requires = true).shown(null, enhancementGeneration, DynamicRange.HDR10)))
    }

    @Test
    fun theInfoRowIsOneLinePerServerDetailIncludingInactiveOnes() {
        assertEquals(
            listOf(
                "The full enhancement layer is in the picture.",
                "RPU reshaping is not applied on this route.",
                "Dynamic metadata reaches the display.",
            ),
            enhancementLines(enhancement(requires = false)),
        )
    }

    @Test
    fun theInfoRowSummaryNamesTheActiveBadgesOrSaysNoneActive() {
        assertEquals("FEL · DYN", enhancementSummary(enhancement(requires = false)))
        assertEquals(
            "None active",
            enhancementSummary(
                tv.plurx.app.data.PlaybackEnhancement(
                    active = emptyList(),
                    details = listOf(
                        tv.plurx.app.data.EnhancementDetail(tv.plurx.app.data.EnhancementBadge.FEL, false, "FEL is not in this source."),
                    ),
                ),
            ),
        )
        assertNull(enhancementSummary(null))
        // The summary follows the same report gate as the pills and the lines.
        assertNull(enhancementSummary(enhancement(requires = true).shown(null, enhancementGeneration, DynamicRange.HDR10)))
    }

    private companion object {
        /** `C.COLOR_TRANSFER_ST2084`, restated so the table reads as a table. */
        const val COLOR_TRANSFER_ST2084 = 6
    }
}

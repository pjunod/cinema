package tv.plurx.app.player

import androidx.media3.common.VideoSize
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Test
import tv.plurx.app.data.DisplayTargetTexts
import tv.plurx.app.data.DvMetadataTexts
import tv.plurx.app.data.EffectiveProcessingReport
import tv.plurx.app.data.EnhancementBadge
import tv.plurx.app.data.PlaybackEnhancement
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.ui.components.DisplayTargetSubRowLabels
import tv.plurx.app.ui.components.DvInfoRow
import tv.plurx.app.ui.components.DvInfoRows
import tv.plurx.app.ui.components.DvMetadataSubRowLabels
import tv.plurx.app.ui.components.Hdr10PlusSubRowLabels
import tv.plurx.app.ui.components.hdr10plusInfoRow
import tv.plurx.app.ui.components.dvInfoRows

class PlaybackInfoContractTest {
    private val fixture = checkNotNull(
        javaClass.classLoader?.getResource("playback-info-fields.json"),
    ) { "tests/playback/playback-info-fields.json is not on the JVM test classpath" }
        .readText()
        .let { Json.parseToJsonElement(it).jsonObject }

    private val details = PlaybackInfoDetails(
        title = "Fixture",
        fileId = 42,
        delivery = "Transcode · nvenc · 1080p",
        position = "1:00 / 2:00",
        clientLoadedSeconds = 12.3,
        presentationAgeMs = 320,
        statusAgeMs = 85,
        frames = "2 / 4,380 frames",
        sourceFile = "fixture.mkv",
        sourceVideo = "HEVC · Main 10 · 10-bit · HDR10",
        sourceResolution = "3840×2160",
        sourceBitrate = "48 Mb/s",
        container = "MKV",
        sourceAudio = "TRUEHD · 7.1 · English",
        playingVideo = "HEVC",
        streamFrame = "1920×1080",
        streamPixelAspect = "1:1",
        playingAudio = "AAC · Stereo · English",
        dynamicRange = "HDR10",
        enhancementSummary = "FEL · DYN",
        enhancement = listOf("The full enhancement layer is in the picture.", "Dynamic metadata reaches the display."),
        dvRows = DvInfoRows(
            metadata = DvInfoRow("L1 and L2", "In the file: L1, L2\nApplied by Cinema: L1, L2\nLeft for the display: none"),
            target = DvInfoRow("1000 nits", "Reported peak: 1000 nits\nMapped for: 1000 nits\nTitle peak: 4000 nits"),
        ),
        hdr10plusRow = DvInfoRow("Copied from the file, unchanged",
            "Delivered: Copied from the file, unchanged\nFor the display: This display reports HDR10+ support and can use it"),
        subtitles = "English · native",
        decoder = "c2.android.hevc.decoder",
        stalls = "2",
        observedRate = "18 Mb/s",
        streamRate = "12 Mb/s",
        startedIn = "1.2 s",
        encoder = "nvenc",
        audioSync = "250 ms",
        build = "0.3.0 (65)",
        transport = "Segmented HLS · Android Media3",
        sessionId = "session-42",
        sessionStatus = PlaybackSessionStatus(
            id = "session-42",
            encoder = "nvenc",
            tone_map_peak_nits = 1_000,
            tone_map_peak_source = "default",
            speed = 1.25,
            recent_speed = 1.20,
            out_time_ms = 90_000,
            published_end_ms = 90_000,
            fetched_end_ms = 88_000,
            playlist_shape = "VOD",
            server_ready_state = "ready",
            server_ready_anchor_ms = 60_000,
            server_ready_end_ms = 74_500,
            server_ready_seconds = 14.5,
            server_next_ready_start_ms = 78_000,
            server_next_ready_end_ms = 82_000,
            production_policy = "adaptive target",
            production_ahead_seconds = 18,
            production_target_seconds = 24,
            producer_state = "Producing",
            ahead_seconds = 12,
            ahead_bytes = 8_600_000,
            hold_reason = "runway",
            delivered_bytes = 86_000_000,
            delivered_bps = 12_300_000,
            delivered_idle_ms = 250,
            http_wait_count = 1,
            http_wait_oldest_ms = 180,
            http_wait_segment = 13,
            readrate = 1.05,
            suspended = true,
            suspend_count = 2,
            last_request = "segment 12",
            idle_seconds = 1,
        ),
        playerState = "Playing",
        control = "node-a · active",
        surfaceKind = "Blocking",
        surfaceClass = "stopped",
        surfaceSource = "owner_stopped",
        surfaceIds = "3 / —",
        surfaceHistory = "stopped · owner_stopped · raised 1000 ms → open",
    )

    /** Listed for Android, but no library or downloaded source gives this client the fact. */
    private val rowsWithoutAnAndroidFact =
        setOf("source_pixel_aspect", "source_display_aspect", "frame_comparison", "aspect_comparison")

    @Test
    fun rowsMatchTheSharedAndroidFieldListInEveryMode() {
        PlaybackStatsMode.entries.forEach { mode ->
            // Label AND placement: the fixture's `notes` column decides
            // whether a row joins the grid or the notes strip, and comparing
            // labels alone left that column checked by nothing.
            val expected = fixture.getValue("fields").jsonArray.map { it.jsonObject }
                .filter { field ->
                    mode.storageValue in field.getValue("modes").jsonArray.map {
                        it.jsonPrimitive.content
                    } && field["available_on"]?.jsonArray?.map {
                        it.jsonPrimitive.content
                    }?.let { "android" in it } != false &&
                        field.getValue("id").jsonPrimitive.content !in rowsWithoutAnAndroidFact
                }
                .map {
                    it.getValue("label").jsonPrimitive.content to
                        (it["placement"]?.jsonPrimitive?.content ?: "grid")
                }
            val actual = playbackInfoRows(
                details,
                listOf("fixture reason"),
            ).filter { mode in it.modes && it.value != null }
                .map { it.label to it.placement }

            assertEquals(mode.label, expected, actual)
        }
    }

    @Test
    fun theMiniStripShowsTheFixtureRowsForMini() {
        // The Mini strip used to render a composite (codec · W×H · HDR ·
        // bitrate) that no mode of the contract has, and that is blank for an
        // offline file. Mini ⊂ Standard ⊂ Debug is the whole point of §7.
        val mini = playbackInfoRows(details, emptyList())
            .filter { PlaybackStatsMode.Mini in it.modes }
            .map(InfoRow::id)
        assertEquals(
            listOf("decode_resolution", "stream_frame", "player_state", "client_loaded"),
            mini,
        )
    }

    @Test
    fun theEnhancementRowLeadsWithTheSummaryThenOneMutedLinePerDetail() {
        val row = playbackInfoRows(details, emptyList()).single { it.id == "enhancement" }
        assertEquals("Enhancement", row.label)
        assertEquals("FEL · DYN", row.value)
        assertEquals(
            listOf("The full enhancement layer is in the picture.", "Dynamic metadata reaches the display."),
            row.note?.lines(),
        )
        assertEquals(PlaybackStatTone.Muted, row.tone)
        val none = playbackInfoRows(details.copy(enhancementSummary = "None active", enhancement = null), emptyList())
            .single { it.id == "enhancement" }
        assertEquals("None active", none.value)
        assertEquals(null, none.note)
        assertEquals(
            null,
            playbackInfoRows(details.copy(enhancementSummary = null, enhancement = null), emptyList())
                .single { it.id == "enhancement" }.value,
        )
    }

    @Test
    fun missingPlayerSizeDoesNotFallBackToTheSourceSize() {
        val rows = playbackInfoRows(details.copy(decodeResolution = null, sourceResolution = "3840×2160"), emptyList())
        assertEquals("Unavailable", rows.single { it.id == "decode_resolution" }.value)
        assertEquals("1920×1080", rows.single { it.id == "stream_frame" }.value)
        assertEquals("3840×2160", rows.single { it.id == "source_resolution" }.value)
    }

    @Test
    fun theStreamFrameAndThePlayerSizeAreSeparateReadings() {
        // Anamorphic: the stream carries 1440 coded columns and the player
        // presents them 1920 wide.
        val picture = pictureReadings(VideoSize(1_440, 1_080, 4f / 3f))
        assertEquals(PictureReadings("1440×1080", "≈1.3333:1", "1920×1080"), picture)
        val rows = playbackInfoRows(
            details.copy(streamFrame = picture.streamFrame, decodeResolution = picture.playerSize),
            emptyList(),
        )
        assertEquals("1440×1080", rows.single { it.id == "stream_frame" }.value)
        val player = rows.single { it.id == "decode_resolution" }
        assertEquals("1920×1080", player.value)
        assertEquals(null, player.note)
        assertEquals(PictureReadings("1920×1080", "1:1", "1920×1080"), pictureReadings(VideoSize(1_920, 1_080)))
        assertEquals(PictureReadings(), pictureReadings(VideoSize.UNKNOWN))
    }

    @Test
    fun shapeRowsHaveNoValueWithoutAFact() {
        val rows = playbackInfoRows(details.copy(streamPixelAspect = null), emptyList())
        (rowsWithoutAnAndroidFact + "stream_pixel_aspect").forEach { id ->
            assertEquals(id, null, rows.single { it.id == id }.value)
        }
        assertEquals(
            "1:1",
            playbackInfoRows(details, emptyList()).single { it.id == "stream_pixel_aspect" }.value,
        )
    }

    @Test
    fun bufferingInterruptionsReportOnlyTheTotal() {
        assertEquals("0", interruptionsReading(0))
        assertEquals("3", interruptionsReading(3))
    }

    @Test
    fun detailsKeepsEveryRowTheContractGivesDetails() {
        val inDetails = fixture.getValue("fields").jsonArray.map { it.jsonObject }
            .filter { field -> "details" in field.getValue("modes").jsonArray.map { it.jsonPrimitive.content } }
            .map { it.getValue("id").jsonPrimitive.content }
            .toSet()
        val facts = playbackInfoFacts(details, listOf("fixture reason"))
        facts.forEach { assertEquals(it.id, it.id !in inDetails, it.diagnosticOnly) }
        listOf("dv_metadata", "display_target", "hdr10plus_metadata").forEach { id ->
            assertEquals(id, false, facts.single { it.id == id }.diagnosticOnly)
        }
    }

    @Test
    fun encodeSpeedDrawsTheServerActiveEncodeReading() {
        fun row(status: PlaybackSessionStatus) =
            playbackInfoRows(details.copy(sessionStatus = status), emptyList()).single { it.id == "encode_speed" }
        val bare = PlaybackSessionStatus(id = "vod")
        val active = row(bare.copy(active_encode_milli_realtime = 3_200))
        assertEquals("3.20×", active.value)
        assertEquals(null, active.note)
        assertEquals("3.20×", row(bare.copy(active_encode_milli_realtime = 3_200, recent_speed = 1.0)).value)
        assertEquals("1.20×", row(bare.copy(recent_speed = 1.2, speed = 1.25)).value)
        assertEquals("average", row(bare.copy(speed = 1.25)).note)
        assertEquals(null, row(bare).value)
    }

    @Test
    fun waitingCopyDoesNotCallServerWaitsClientBuffering() {
        assertEquals(
            PlaybackWaitPresentation(
                title = "Buffering…",
                detail = "3.3 s client loaded · 2 server HTTP waits",
            ),
            playbackWaitPresentation(3.25, 2, buffering = true),
        )
        assertEquals(
            "0.0 s client loaded · server wait state unavailable",
            playbackWaitPresentation(0.0, null, buffering = true).detail,
        )
        assertEquals(
            "Loading…",
            playbackWaitPresentation(0.0, null, buffering = false).title,
        )
    }

    @Test
    fun nativeUnitsMatchTheSharedVocabulary() {
        assertEquals("800 kb/s", formatBitrate(800_000))
        assertEquals("9.5 Mb/s", formatBitrate(9_500_000))
        assertEquals("12 Mb/s", formatBitrate(12_300_000))
    }

    @Test
    fun toneMapPeakProvenanceDoesNotCallThePolicyDefaultSourceTruth() {
        val dynamicRange = playbackInfoRows(details, emptyList()).single { it.id == "dynamic_range" }
        assertEquals("Tone-map peak 1,000 nits · policy default", dynamicRange.note)
        assertEquals(
            "Tone-map peak 4,000 nits · source MaxCLL",
            toneMapPeakSummary(
                PlaybackSessionStatus(
                    id = "source-cll",
                    tone_map_peak_nits = 4_000,
                    tone_map_peak_source = "cll",
                ),
            ),
        )
    }

    private fun contractSubRows(id: String) = fixture.getValue("fields").jsonArray.map { it.jsonObject }
        .single { it.getValue("id").jsonPrimitive.content == id }
        .getValue("sub_rows").jsonArray.map { it.jsonPrimitive.content }

    @Test
    fun theHdr10PlusRowTakesItsLabelsFromTheContractAndRefusesWhatItCannotShow() {
        assertEquals(contractSubRows("hdr10plus_metadata"), Hdr10PlusSubRowLabels)
        val texts = tv.plurx.app.data.Hdr10PlusTexts(
            "Copied from the file, unchanged", "This display reports HDR10+ support and can use it")
        val row = hdr10plusInfoRow(texts)!!
        assertEquals("Copied from the file, unchanged", row.value)
        assertEquals(listOf("Delivered: Copied from the file, unchanged",
            "For the display: This display reports HDR10+ support and can use it"), row.note.split("\n"))
        assertEquals(null, hdr10plusInfoRow(texts.copy(forDisplay = "bad\u0007")))
        val rows = playbackInfoRows(details.copy(hdr10plusRow = row), emptyList())
        assertEquals("HDR10+ metadata", rows.single { it.id == "hdr10plus_metadata" }.label)
    }

    @Test
    fun theDolbyVisionRowsTakeTheirLabelsAndSubRowOrderFromTheContract() {
        assertEquals(contractSubRows("dv_metadata"), DvMetadataSubRowLabels)
        assertEquals(contractSubRows("display_target"), DisplayTargetSubRowLabels)
        val rows = playbackInfoRows(details, emptyList())
        assertEquals("Dolby Vision metadata", rows.single { it.id == "dv_metadata" }.label)
        assertEquals("Display target", rows.single { it.id == "display_target" }.label)
        val generation = "11111111-1111-4111-8111-111111111111"
        val processed = PlaybackEnhancement(listOf(EnhancementBadge.DYN), emptyList(), requiresEffectiveProcessing = true)
        val report = EffectiveProcessingReport(generation, true, false, listOf("PolynomialReshape"),
            dvMetadata = DvMetadataTexts("a", "b", "c"), displayTarget = DisplayTargetTexts("d", "e", "f"))
        val built = dvInfoRows(processed, report, generation, "hdr10")
        assertEquals(DvInfoRow("b", contractSubRows("dv_metadata").zip(listOf("a", "b", "c")).joinToString("\n") { "${it.first}: ${it.second}" }), built.metadata)
        assertEquals(DvInfoRow("e", contractSubRows("display_target").zip(listOf("d", "e", "f")).joinToString("\n") { "${it.first}: ${it.second}" }), built.target)
    }

    @Test
    fun aProcessedDeliveryShowsTheRowsOnlyFromItsCurrentReport() {
        val generation = "11111111-1111-4111-8111-111111111111"
        val processed = PlaybackEnhancement(listOf(EnhancementBadge.DYN), emptyList(), requiresEffectiveProcessing = true,
            dvMetadata = DvMetadataTexts("x", "y", "z"))
        val report = EffectiveProcessingReport(generation, true, false, listOf("PolynomialReshape"),
            dvMetadata = DvMetadataTexts("a", "b", "c"), displayTarget = DisplayTargetTexts("d", "e", "f"))
        assertEquals(DvInfoRows(), dvInfoRows(processed, null, generation, "hdr10"))
        assertEquals(DvInfoRows(), dvInfoRows(processed, report, "22222222-2222-4222-8222-222222222222", "hdr10"))
        assertEquals(DvInfoRows(), dvInfoRows(processed, report, generation, "sdr"))
        assertEquals("b", dvInfoRows(processed, report, generation, "hdr10").metadata?.value)
    }

    @Test
    fun anUnprocessedDeliveryTakesMetadataFromTheEnhancementAndHasNoDisplayTarget() {
        val plain = PlaybackEnhancement(listOf(EnhancementBadge.DYN), emptyList(),
            dvMetadata = DvMetadataTexts("a", "b", "c"))
        val report = EffectiveProcessingReport("11111111-1111-4111-8111-111111111111", true, false, listOf("PolynomialReshape"),
            displayTarget = DisplayTargetTexts("d", "e", "f"))
        val rows = dvInfoRows(plain, report, report.generation, "hdr10")
        assertEquals("b", rows.metadata?.value)
        assertEquals(null, rows.target)
        assertEquals(DvInfoRows(), dvInfoRows(null, null, null, null))
    }

    @Test
    fun anOutOfShapeTextDropsItsRow() {
        fun metadata(vararg texts: String?) = dvInfoRows(
            PlaybackEnhancement(listOf(EnhancementBadge.DYN), emptyList(), dvMetadata = DvMetadataTexts(texts[0], texts[1], texts[2])),
            null, null, null,
        ).metadata
        assertEquals("b", metadata("a", "b", "c")?.value)
        assertEquals(null, metadata("a", "b", null))
        assertEquals(null, metadata("a", "  ", "c"))
        assertEquals(null, metadata("a", "b\u0085", "c"))
        assertEquals(null, metadata("a\u007f", "b", "c"))
        assertEquals(null, metadata("a", "b", "x".repeat(513)))
        assertEquals("b", metadata("a", "b", "x".repeat(512))?.value)
    }

    @Test
    fun theWireFieldsParseLeniently() {
        val json = Json.parseToJsonElement(
            """{"active":["DYN"],"details":[],"dv_metadata":{"in_file":{"text":"a"},"applied":7,"left_for_display":{"text":"c"}}}""",
        )
        val enhancement = checkNotNull(PlaybackEnhancement.fromJson(json))
        assertEquals(DvMetadataTexts("a", null, "c"), enhancement.dvMetadata)
        assertEquals(null, PlaybackEnhancement.fromJson(Json.parseToJsonElement("""{"active":["DYN"],"dv_metadata":"x"}"""))?.dvMetadata)
    }
}

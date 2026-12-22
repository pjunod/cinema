package tv.plurx.app.player

import androidx.media3.common.VideoSize
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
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

/**
 * Android's field table against tests/playback/playback-info-fields.json:
 * every key the page model reads (home, group, applies_to, summary,
 * folds_into, available_on, the planned Live TV fields), and the rows each
 * session kind gets from it.
 */
class PlaybackInfoContractTest {
    private val fixture = checkNotNull(
        javaClass.classLoader?.getResource("playback-info-fields.json"),
    ) { "tests/playback/playback-info-fields.json is not on the JVM test classpath" }
        .readText()
        .let { Json.parseToJsonElement(it).jsonObject }

    private fun JsonObject.text(key: String) = this[key]?.jsonPrimitive?.content
    private fun JsonObject.list(key: String) = this[key]?.jsonArray?.map { it.jsonPrimitive.content }

    private val fixtureFields = fixture.getValue("fields").jsonArray.map { it.jsonObject to false } +
        fixture.getValue("planned_fields").jsonArray.map { it.jsonObject to true }

    private val details = PlaybackInfoDetails(
        kind = SessionKind.Transcode,
        title = "Fixture",
        phase = InfoPhase.Playing,
        fileId = 42,
        reasons = listOf("fixture reason"),
        position = "1:00 / 2:00",
        clientLoadedSeconds = 12.3,
        presentationAgeMs = 320,
        statusAgeMs = 85,
        frames = "2 / 4 380 frames",
        sourceFile = "fixture.mkv",
        source = SourcePicture(
            width = 3840, height = 2160, codec = "hevc", profile = "Main 10", bitDepth = 10, range = "hdr10",
            bitrateBps = 48_000_000, container = "matroska", pixelAspect = "1:1", displayAspect = "16:9",
        ),
        sourceAudio = SourceAudioTrack(index = 1, codec = "truehd", channels = 8, language = "eng"),
        sourceAudioTracks = 2,
        playerSize = "1920×1080",
        renderedRange = "hdr10",
        streamPixelAspect = "1:1",
        playerAudio = "AAC · Stereo · English",
        deviceAudio = "HDMI · 8 ch",
        subtitles = "English · native",
        subtitlesShownBy = "Drawn by this device",
        toneMapNote = "Tone-map peak 1,000 nits · policy default",
        enhancementSummary = "FEL · DYN",
        enhancement = listOf("The full enhancement layer is in the picture.", "Dynamic metadata reaches the display."),
        dvRows = DvInfoRows(
            metadata = DvInfoRow("L1 and L2", "In the file: L1, L2\nApplied by Cinema: L1, L2\nLeft for the display: none"),
            target = DvInfoRow("1000 nits", "Reported peak: 1000 nits\nMapped for: 1000 nits\nTitle peak: 4000 nits"),
        ),
        hdr10plusRow = DvInfoRow("Copied from the file, unchanged",
            "Delivered: Copied from the file, unchanged\nFor the display: This display reports HDR10+ support and can use it"),
        decoder = "c2.android.hevc.decoder",
        stalls = 2,
        finding = FrameDropReading(lowerQualityOffered = true),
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
        control = "node-a · active",
        surfaceKind = "Blocking",
        surfaceClass = "stopped",
        surfaceSource = "owner_stopped",
        surfaceIds = "3 / —",
        surfaceHistory = "stopped · owner_stopped · raised 1000 ms → open",
        live = LiveReadings(liveEdgeMs = 6_200, signalStrength = 82, signalQuality = 91, symbolQuality = 100),
    )

    @Test
    fun everyFixtureFieldIsCarriedWithItsKeysInOrder() {
        assertEquals(fixtureFields.map { it.first.text("id") }, PlaybackInfoFields.map { it.id })
        fixtureFields.forEach { (field, planned) ->
            val id = field.text("id")!!
            val ours = PlaybackInfoFieldsById.getValue(id)
            assertEquals(id, field.text("label"), ours.label)
            assertEquals(id, field.text("home"), ours.home.id)
            assertEquals(id, field.text("group"), ours.group)
            assertEquals(id, field.list("applies_to")!!.toSet(), ours.appliesTo.map { it.code.toString() }.toSet())
            assertEquals(id, field.list("summary").orEmpty().toSet(), ours.summary.map { it.name.lowercase() }.toSet())
            assertEquals(id, field.text("folds_into"), ours.foldsInto)
            assertEquals(id, field.list("available_on")?.contains("android") != false, ours.onAndroid)
            assertEquals(id, planned, ours.planned)
        }
    }

    @Test
    fun pagesKindsSummaryPlacesAndGroupsMatchTheFixture() {
        val pages = fixture.getValue("pages").jsonArray.map { it.jsonObject }
        assertEquals(pages.map { it.text("id") to it.text("label") }, InfoPage.entries.map { it.id to it.label })
        assertEquals(pages.single { it.text("id") == "diagnostics" }.list("groups"), DiagnosticsGroups)
        assertEquals(fixture.getValue("session_kinds").jsonObject.keys.toList(), SessionKind.entries.map { it.code.toString() })
        assertEquals(fixture.getValue("summary_places").jsonObject.keys.toList(), SummaryPlace.entries.map { it.name.lowercase() })
        // A fold names a reading that exists and is drawn wherever the folded field could be.
        PlaybackInfoFields.filter { it.foldsInto != null }.forEach { field ->
            val target = checkNotNull(PlaybackInfoFieldsById[field.foldsInto!!]) { field.id }
            assertTrue(field.id, target.appliesTo.containsAll(field.appliesTo))
        }
        // Diagnostics fields name a Diagnostics group; no other page has groups.
        PlaybackInfoFields.forEach { field ->
            if (field.home == InfoPage.Diagnostics) assertTrue(field.id, field.group in DiagnosticsGroups)
            else assertNull(field.id, field.group)
        }
    }

    @Test
    fun eachKindGetsARowForEveryApplicableAndroidFieldAndNoOther() {
        SessionKind.entries.forEach { kind ->
            val expected = fixtureFields.map { it.first }
                .filter { kind.code.toString() in it.list("applies_to")!! && it.list("available_on")?.contains("android") != false }
                .map { it.text("id") }
            val rows = playbackInfoRows(details.copy(kind = kind))
            assertEquals(kind.name, expected, rows.map { it.id })
            rows.forEach { assertTrue("${kind.name} ${it.id}", kind in it.field.appliesTo) }
        }
    }

    @Test
    fun theEnhancementRowLeadsWithTheSummaryThenOneLinePerDetail() {
        val row = playbackInfoRows(details).single { it.id == "enhancement" }
        assertEquals("Enhancement", row.label)
        assertEquals("FEL · DYN", row.value)
        assertEquals(
            listOf("The full enhancement layer is in the picture.", "Dynamic metadata reaches the display."),
            row.note?.lines(),
        )
        val none = playbackInfoRows(details.copy(enhancementSummary = "None active", enhancement = null))
            .single { it.id == "enhancement" }
        assertEquals("None active", none.value)
        assertNull(none.note)
        assertNull(playbackInfoRows(details.copy(enhancementSummary = null, enhancement = null)).single { it.id == "enhancement" }.value)
    }

    @Test
    fun missingPlayerSizeDoesNotFallBackToTheSourceSize() {
        val rows = playbackInfoRows(details.copy(playerSize = null))
        assertNull(rows.single { it.id == "decode_resolution" }.value)
        assertEquals("3840×2160", rows.single { it.id == "source_resolution" }.value)
    }

    @Test
    fun theStreamFrameAndThePlayerSizeAreSeparateReadings() {
        // Anamorphic: the stream carries 1440 coded columns and the player
        // presents them 1920 wide. Neither is the sent frame.
        val picture = pictureReadings(VideoSize(1_440, 1_080, 4f / 3f))
        assertEquals(PictureReadings("1440×1080", "≈1.3333:1", "1920×1080"), picture)
        val rows = playbackInfoRows(details.copy(playerSize = picture.playerSize))
        assertEquals("1920×1080", rows.single { it.id == "decode_resolution" }.value)
        assertNull(rows.single { it.id == "stream_frame" }.value)
        assertEquals(PictureReadings("1920×1080", "1:1", "1920×1080"), pictureReadings(VideoSize(1_920, 1_080)))
        assertEquals(PictureReadings(), pictureReadings(VideoSize.UNKNOWN))
    }

    @Test
    fun shapeRowsHaveNoValueWithoutAFact() {
        val rows = playbackInfoRows(details.copy(streamPixelAspect = null, source = details.source?.copy(pixelAspect = null, displayAspect = null)))
        listOf("source_pixel_aspect", "source_display_aspect", "frame_comparison", "aspect_comparison", "stream_pixel_aspect").forEach { id ->
            assertNull(id, rows.single { it.id == id }.value)
        }
        assertEquals("1:1", playbackInfoRows(details).single { it.id == "stream_pixel_aspect" }.value)
    }

    @Test
    fun bufferingInterruptionsReportOnlyTheTotal() {
        assertEquals("0", playbackInfoRows(details.copy(stalls = 0)).single { it.id == "stalls" }.value)
        assertEquals("3", playbackInfoRows(details.copy(stalls = 3)).single { it.id == "stalls" }.value)
        assertNull(playbackInfoRows(details.copy(stalls = null)).single { it.id == "stalls" }.value)
    }

    @Test
    fun encodeSpeedDrawsTheServerActiveEncodeReading() {
        fun row(status: PlaybackSessionStatus, kind: SessionKind = SessionKind.Transcode) =
            playbackInfoRows(details.copy(kind = kind, sessionStatus = status)).single { it.id == "encode_speed" }
        val bare = PlaybackSessionStatus(id = "vod")
        val active = row(bare.copy(active_encode_milli_realtime = 3_200))
        assertEquals("3.20×", active.value)
        assertNull(active.note)
        assertEquals("3.20×", row(bare.copy(active_encode_milli_realtime = 3_200, recent_speed = 1.0)).value)
        assertEquals("1.20×", row(bare.copy(recent_speed = 1.2, speed = 1.25)).value)
        assertEquals("average", row(bare.copy(speed = 1.25)).note)
        assertNull(row(bare).value)
        // A cached transcode shows the finished encode's speed as final.
        assertEquals("1.20×", row(bare.copy(recent_speed = 1.2), SessionKind.CachedTranscode).value)
        assertEquals("1.20× · final", row(bare.copy(recent_speed = 1.2, producer_state = "complete"), SessionKind.CachedTranscode).value)
    }

    @Test
    fun aStaleServerSampleCarriesItsAge() {
        val rows = playbackInfoRows(details.copy(statusAgeMs = 9_000))
        assertEquals("Producing · 9 s ago", rows.single { it.id == "producer_state" }.value)
        assertEquals("Producing", playbackInfoRows(details).single { it.id == "producer_state" }.value)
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
        assertEquals("Loading…", playbackWaitPresentation(0.0, null, buffering = false).title)
    }

    @Test
    fun nativeUnitsMatchTheSharedVocabulary() {
        assertEquals("800 kb/s", formatBitrate(800_000))
        assertEquals("9.5 Mb/s", formatBitrate(9_500_000))
        assertEquals("12 Mb/s", formatBitrate(12_300_000))
    }

    @Test
    fun toneMapPeakProvenanceDoesNotCallThePolicyDefaultSourceTruth() {
        val dynamicRange = playbackInfoRows(details).single { it.id == "dynamic_range" }
        assertEquals("Tone-map peak 1,000 nits · policy default", dynamicRange.note)
        assertEquals(
            "Tone-map peak 1,000 nits · policy default",
            toneMapPeakSummary(details.sessionStatus),
        )
        assertEquals(
            "Tone-map peak 4,000 nits · source MaxCLL",
            toneMapPeakSummary(PlaybackSessionStatus(id = "source-cll", tone_map_peak_nits = 4_000, tone_map_peak_source = "cll")),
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
        val rows = playbackInfoRows(details.copy(hdr10plusRow = row))
        assertEquals("HDR10+ metadata", rows.single { it.id == "hdr10plus_metadata" }.label)
    }

    @Test
    fun theDolbyVisionRowsTakeTheirLabelsAndSubRowOrderFromTheContract() {
        assertEquals(contractSubRows("dv_metadata"), DvMetadataSubRowLabels)
        assertEquals(contractSubRows("display_target"), DisplayTargetSubRowLabels)
        val rows = playbackInfoRows(details)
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

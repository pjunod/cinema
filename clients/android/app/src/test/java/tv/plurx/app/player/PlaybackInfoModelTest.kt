package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.SentAudio
import tv.plurx.app.data.SentSession
import tv.plurx.app.data.SentStream
import tv.plurx.app.data.SentValue
import tv.plurx.app.data.SentVideo

/** The page model (docs/clients/PLAYBACK-INFO-DESIGN.md §2): what each session kind draws, and where. */
class PlaybackInfoModelTest {
    private fun planned(value: String) = SentValue(value, "planned")
    private fun planned(value: Long) = SentValue(value, "planned")

    private val encoded = SentStream(
        session = SentSession("hls", "s-1"),
        packaging = planned("hls"),
        container = planned("fmp4"),
        video = SentVideo(
            action = planned("encode"), codec = planned("h264"), width = planned(1920L), height = planned(1080L),
            dynamicRange = planned("sdr"), bitrateBps = planned(12_000_000L),
        ),
        audio = SentAudio(action = planned("encode"), sourceIndex = planned(1L), codec = planned("aac"), channels = planned(2L)),
    )

    private val rich = PlaybackInfoDetails(
        kind = SessionKind.Transcode,
        title = "Fixture",
        phase = InfoPhase.Playing,
        fileId = 42,
        reasons = listOf("This display cannot show HDR10"),
        position = "1:00 / 2:00",
        clientLoadedSeconds = 12.3,
        statusAgeMs = 85,
        frames = "2 / 4 380 frames",
        source = SourcePicture(width = 3840, height = 2160, codec = "hevc", profile = "Main 10", range = "hdr10", bitrateBps = 48_000_000, container = "matroska"),
        sourceAudio = SourceAudioTrack(index = 1, codec = "truehd", channels = 8, language = "eng"),
        sourceAudioTracks = 2,
        playerSize = "1920×1080",
        renderedRange = "sdr",
        playerAudio = "AAC · Stereo · English",
        deviceAudio = "HDMI · 8 ch",
        subtitles = "Off",
        decoder = "c2.android.avc.decoder",
        stalls = 1,
        observedRate = "18 Mb/s",
        startedIn = "1.2 s",
        build = "0.3.0 (65)",
        transport = "Segmented HLS · Android Media3",
        sessionId = "s-1",
        sessionStatus = PlaybackSessionStatus(id = "s-1", encoder = "nvenc", server_ready_state = "ready", server_ready_seconds = 14.5, producer_state = "Producing"),
        sentStream = encoded,
        live = LiveReadings(liveEdgeMs = 6_200, signalStrength = 82, signalQuality = 91, symbolQuality = 100),
    )

    private fun PlaybackInfo.lines() = pages.flatMap { page -> page.groups.flatMap { group -> group.lines.map { page.page to it } } }

    private fun PlaybackInfo.diagnosticsGroup(title: String) =
        page(InfoPage.Diagnostics)?.groups?.firstOrNull { it.title == title }?.lines?.filterIsInstance<InfoLine.Pair>()

    @Test
    fun theSurfaceGroupExistsOnlyAfterASurfaceEvent() {
        // Nothing over the picture is no row, whatever was over it before.
        assertNull(surfaceKindLabel(PlaybackSurface.None))
        assertNull(surfaceHistoryLine(emptyList(), epochMs = 0))
        val plain = buildPlaybackInfo(rich.copy(surfaceKind = null))
        assertNotNull(plain.page(InfoPage.Diagnostics))
        assertNull(plain.diagnosticsGroup("Surface"))
        val faulted = buildPlaybackInfo(rich.copy(surfaceKind = "Blocking"))
        assertEquals(listOf("Blocking"), faulted.diagnosticsGroup("Surface")?.map { it.value })
    }

    @Test
    fun surfaceHistoryIsOneLineAFaultInWordsFromThePlayersStart() {
        fun row(seq: Long, cls: SurfaceClass, source: String, raised: Long, cleared: Long?) = SurfaceLedgerRow(
            seq = seq, cls = cls, source = source, attached = 1, intent = null, raisedAtMs = raised,
            playerAtRaise = SurfacePlayerSample(rate = 0f, positionMs = 0, presenting = false, stoppedByOwner = false),
            clearedAtMs = cleared, clearedBy = cleared?.let { "presenting" },
        )
        val rows = listOf(
            row(1, SurfaceClass.Preparing, "client_preparing", 252_848_100, 252_848_900),
            row(2, SurfaceClass.Recovering, "owner_recovery_step", 252_848_922, null),
        )
        val drawn = surfaceHistoryLine(rows, epochMs = 252_848_000)
        assertEquals("Recovering · since 0.9 s\nPreparing · 0.1 s → 0.9 s", drawn)
        assertEquals("Recovering · since 0.9 s · demoted", surfaceHistoryLine(listOf(rows[1].copy(disagreed = true)), epochMs = 252_848_000))
        val record = surfaceHistoryRecord(rows, epochMs = 252_848_000)
        assertEquals(
            "recovering · owner_recovery_step · 922 ms → open · rate 0.0 · 0 ms · not presenting · owner running\n" +
                "preparing · client_preparing · 100 ms → 900 ms (presenting) · rate 0.0 · 0 ms · not presenting · owner running",
            record,
        )
        // The panel draws the words; the shared report keeps the whole record.
        val info = buildPlaybackInfo(rich.copy(surfaceHistory = drawn, surfaceHistoryRecord = record))
        assertEquals(listOf(drawn), info.diagnosticsGroup("Surface")?.map { it.value })
        assertTrue(info.report.contains("owner_recovery_step"))
    }

    @Test
    fun aPlayWithNoSwitchHasNoPreparedSwitchRowsOrAvailability() {
        val direct = rich.copy(kind = SessionKind.DirectPlay, preparedSwitch = null)
        val info = buildPlaybackInfo(direct)
        assertNotNull(info.page(InfoPage.Diagnostics))
        assertNull(info.diagnosticsGroup("Prepared switch"))
        val switchLabels = listOf("Frames at the switch", "Audio at the switch", "Tap to new quality")
        assertTrue(info.dataAvailability.none { it.first in switchLabels })
        // The same play with a reading has the rows, so their absence above means something.
        val switched = buildPlaybackInfo(
            direct.copy(preparedSwitch = PreparedSwitchReading(frames = "f", audio = "a", visibleIn = "v", settled = true)),
        )
        assertEquals(switchLabels, switched.diagnosticsGroup("Prepared switch")?.map { it.label })
    }

    @Test
    fun aSwitchDrawsWhatItMeasuredAndListsTheRest() {
        val info = buildPlaybackInfo(rich.copy(preparedSwitch = PreparedSwitchReading(frames = null, audio = "0 audio underruns · ±2.0 s", visibleIn = null, settled = true)))
        assertEquals(listOf("Audio at the switch"), info.diagnosticsGroup("Prepared switch")?.map { it.label })
        assertTrue(info.dataAvailability.contains("Frames at the switch" to "Not measured at this switch"))
        assertTrue(info.dataAvailability.contains("Tap to new quality" to "Not measured at this switch"))
        val none = buildPlaybackInfo(rich.copy(preparedSwitch = PreparedSwitchReading(null, null, null, settled = true)))
        assertNull(none.diagnosticsGroup("Prepared switch"))
    }

    @Test
    fun aSwitchStillBeingMeasuredIsPendingNotMissing() {
        val labels = setOf("Frames at the switch", "Audio at the switch", "Tap to new quality")
        fun missing(settled: Boolean) = buildPlaybackInfo(
            rich.copy(preparedSwitch = PreparedSwitchReading(null, null, null, settled = settled)),
        ).dataAvailability.map { it.first }.filter { it in labels }
        assertEquals(emptyList<String>(), missing(settled = false))
        assertEquals(labels, missing(settled = true).toSet())
    }

    @Test
    fun theRangeRowDoesNotClaimWhatTheScreenRenders() {
        val rows = buildPlaybackInfo(rich).page(InfoPage.Picture)!!.groups.single { it.title == "Player" }.lines.filterIsInstance<InfoLine.Pair>()
        assertTrue(rows.any { it.label == "Dynamic range" })
    }

    @Test
    fun aCodecAloneIsNotADecoder() {
        assertNull(decoderReading(null, null, "hvc1.2.4.L153"))
        assertEquals("c2.qti.hevc.decoder · hvc1.2.4.L153", decoderReading("c2.qti.hevc.decoder", null, "hvc1.2.4.L153"))
        assertEquals("c2.qti.hevc.decoder", decoderReading("c2.qti.hevc.decoder", null, null))
    }

    @Test
    fun theTextExportKeepsOneLineARow() {
        val details = rich.copy(surfaceKind = "Banner", surfaceHistory = "newest fault\nolder fault")
        val report = playbackInfoReport(details, playbackInfoRows(details), emptyList())
        val lines = report.lines()
        assertTrue(report, lines.any { it.endsWith(": newest fault  |  older fault") })
        assertTrue(report, lines.none { it.startsWith("older fault") })
    }

    @Test
    fun theSharedReportNeverNamesWhatIsPlaying() {
        for (kind in SessionKind.entries) {
            val details = rich.copy(
                kind = kind,
                title = "Sentinel Programme 7Q\nSentinel Episode 8R",
                sourceFile = "Sentinel.File.9S.mkv",
            )
            val info = buildPlaybackInfo(details)
            assertEquals("$kind: the panel keeps its title", details.title, info.title)
            for (part in listOf("Sentinel", "7Q", "8R", "9S")) assertFalse("$kind: ${info.report}", info.report.contains(part))
            assertEquals("Playback info", info.report.lines().first())
            assertTrue("$kind: the diagnostics survive", info.report.contains("0.3.0 (65)"))
        }
    }

    @Test
    fun theSharedReportLeavesOutADownloadedSubtitlesReleaseName() {
        for (kind in SessionKind.entries) {
            val label = "English · OpenSubtitles · Sentinel.2019 · 7Q\nGRP · Burn-in"
            val info = buildPlaybackInfo(rich.copy(kind = kind, subtitles = label))
            for (part in listOf("Sentinel", "7Q", "GRP")) assertFalse("$kind: ${info.report}", info.report.contains(part))
            assertTrue("$kind: ${info.report}", info.report.contains("English · OpenSubtitles"))
            assertTrue("$kind: the panel keeps it", info.toString().contains("Sentinel.2019"))
        }
    }

    @Test
    fun theOutputRouteQualifierIsANoteNotPartOfTheValue() {
        fun route(note: String?) = buildPlaybackInfo(rich.copy(deviceAudioNote = note)).lines()
            .map { it.second }.filterIsInstance<InfoLine.Pair>().single { it.label == "Output route" }
        val plain = route(null)
        assertEquals("HDMI · 8 ch", plain.value)
        assertEquals("Reported by the device", plain.note)
        val withheld = route("Tunnelling off: it could not start this sound on this device")
        assertEquals("HDMI · 8 ch", withheld.value)
        assertEquals("Reported by the device\nTunnelling off: it could not start this sound on this device", withheld.note)
    }

    @Test
    fun transcodeIsDeliveryInformationNotAWarning() {
        val expected = InfoStatus("Transcode", InfoGlyph.Info, InfoTone.Info)
        assertEquals(expected, methodStatus(InfoMethod.Transcode))
        assertEquals(expected, buildPlaybackInfo(rich).method)
    }

    @Test
    fun missingProducerStateDoesNotImplyCompletionOrRunning() {
        val sample = PlaybackSessionStatus(id = "s-1", recent_speed = 3.2)
        for (kind in listOf(SessionKind.Transcode, SessionKind.CachedTranscode)) {
            val details = rich.copy(kind = kind, sessionStatus = sample)
            assertNull(serverJobState(details))
            assertFalse(playbackInfoRows(details).any { it.value?.contains(" · final") == true })
            assertEquals("Paused", serverJobState(details.copy(sessionStatus = sample.copy(suspended = true)))?.word)
        }
    }

    @Test
    fun producerStateIsIndependentOfPlaybackAndCacheKind() {
        fun details(state: String) = rich.copy(
            sessionStatus = PlaybackSessionStatus(id = "s-1", producer_state = state, recent_speed = 3.2),
            statusAgeMs = 2_000L, statusFailed = true,
        )
        for ((state, label) in mapOf("failed" to "Failed", "held" to "Paused", "waiting" to "Queued",
            "running" to "Running", "complete" to "Completed", "vod" to "Completed")) {
            val active = details(state)
            assertEquals(label, serverJobState(active)?.word)
            assertEquals(label, serverJobState(active.copy(kind = SessionKind.CachedTranscode))?.word)
        }
        assertNull(serverJobState(details("unknown")))
        fun speed(state: String) = playbackInfoRows(details(state)).first { it.id == "encode_speed" }.value
        assertEquals("3.20× · final", speed("complete"))
        assertEquals("3.20× · 2 s ago", speed("running"))
    }

    @Test
    fun liveTvServerStateReadsTheServersFourPhasesAndNothingElse() {
        // `session_phase_name` in crates/plurxd/src/live_tv.rs publishes
        // exactly these four; Apple and the web read them the same way.
        fun live(state: String?) = rich.copy(kind = SessionKind.LiveTv, sessionStatus = null, liveServerState = state)
        fun stateLine(state: String?) = buildPlaybackInfo(live(state)).lines()
            .map { it.second }.filterIsInstance<InfoLine.Pair>().firstOrNull { it.label == "State" }
        for ((state, word) in listOf("starting" to "Queued", "active" to "Running", "provisional" to "Running", "failed" to "Failed")) {
            assertEquals(state, word, serverJobState(live(state))?.word)
            assertEquals(state, word, stateLine(state)?.value)
        }
        assertEquals(InfoTone.Ok, serverJobState(live("provisional"))?.tone)
        assertEquals("Plan not yet confirmed", stateLine("provisional")?.note)
        assertNull(stateLine("active")?.note)
        // A word the server never sends draws no row, not a guess.
        for (state in listOf("tuning", "ready", "stopped", "error", "something-new", "", null)) {
            assertNull(state, serverJobState(live(state)))
            assertNull(state, stateLine(state))
        }
    }

    @Test
    fun noKindDrawsAFieldOutsideItsAppliesToOrALineWithoutAValue() {
        SessionKind.entries.forEach { kind ->
            val info = buildPlaybackInfo(rich.copy(kind = kind))
            info.lines().forEach { (page, line) ->
                line.fields.mapNotNull(PlaybackInfoFieldsById::get).forEach { field ->
                    assertTrue("${kind.name}: ${field.id} drawn on $page", kind in field.appliesTo)
                }
                when (line) {
                    is InfoLine.Pair -> assertTrue("${kind.name} ${line.label}", line.value.isNotBlank())
                    is InfoLine.Compare -> assertTrue("${kind.name} ${line.label}", line.source != null || line.sent != null)
                    is InfoLine.Statement -> assertTrue(line.text.isNotBlank())
                    is InfoLine.Topic -> assertTrue(line.title.isNotBlank())
                }
            }
            val placeholders = setOf("Unavailable", "Not reported", "Not measured", "Not verified")
            info.lines().forEach { (_, line) ->
                if (line is InfoLine.Pair) assertFalse("${kind.name} ${line.label}", line.value in placeholders)
            }
            assertEquals(kind.name, InfoPage.Overview, info.pages.first().page)
            assertEquals(kind.name, InfoPage.Diagnostics, info.pages.last().page)
            if (kind != SessionKind.LiveTv) assertNull(kind.name, info.page(InfoPage.Live))
        }
    }

    @Test
    fun foldedFieldsAreDrawnOnceInsideTheReadingTheyFoldInto() {
        SessionKind.entries.forEach { kind ->
            val info = buildPlaybackInfo(rich.copy(kind = kind))
            info.lines().forEach { (_, line) ->
                if (line !is InfoLine.Topic && line.fields.size == 1) {
                    assertNull("${kind.name}: ${line.fields.single()} is folded", PlaybackInfoFieldsById[line.fields.single()]?.foldsInto)
                }
            }
            val diagnostics = checkNotNull(info.page(InfoPage.Diagnostics)).groups.flatMap { it.lines }.flatMap { it.fields }
            assertEquals(kind.name, diagnostics.distinct(), diagnostics)
            diagnostics.forEach { assertEquals(it, InfoPage.Diagnostics, PlaybackInfoFieldsById.getValue(it).home) }
        }
        // The server_ready reading carries ready_state; ready_state has no line of its own.
        val health = checkNotNull(buildPlaybackInfo(rich).page(InfoPage.Health)).groups.flatMap { it.lines }
        assertTrue(health.any { "server_ready" in it.fields && "ready_state" in it.fields })
    }

    @Test
    fun theFindingIsDrawnForLibraryPlaybackOnlyAndNeverAsAnEmptyRow() {
        val sentence = "Frames keep dropping during playback"
        SessionKind.entries.forEach { kind ->
            val applies = kind in PlaybackInfoFieldsById.getValue("finding").appliesTo
            for (finding in listOf(null, FrameDropReading(lowerQualityOffered = false), FrameDropReading(lowerQualityOffered = true))) {
                val info = buildPlaybackInfo(rich.copy(kind = kind, finding = finding))
                val name = "${kind.name} $finding"
                val drawn = applies && finding != null
                val topics = info.pages.first().groups.single().lines.filterIsInstance<InfoLine.Topic>()
                assertEquals(name, if (drawn) listOf(sentence) else emptyList<String>(), topics.mapNotNull { it.finding })
                // Televisions keep the line on every kind it applies to, found or not.
                assertEquals(name, if (applies) listOf("Playback health") else emptyList(), topics.filter { it.findingSpace != null }.map { it.title })
                val leads = info.pages.flatMap { page -> page.groups.mapIndexedNotNull { g, group -> group.lead?.let { Triple(page.page, g, it) } } }
                assertEquals(name, if (drawn) listOf(InfoPage.Health to 0) else emptyList<Any>(), leads.map { it.first to it.second })
                leads.forEach { (_, _, lead) ->
                    assertEquals(name, "$sentence.", lead.text)
                    assertEquals(name, finding?.suggestion, lead.note)
                }
                assertEquals(name, drawn, "Playback finding" in info.report)
            }
        }
        // Original quality, sent as stored: where the suggestion helps most.
        val original = buildPlaybackInfo(rich.copy(kind = SessionKind.DirectPlay, finding = FrameDropReading(lowerQualityOffered = true)))
        assertTrue("Playback finding: $sentence. (Try a lower quality.)" in original.report)
    }

    @Test
    fun theHealthRowIsSpokenAsOnePhrase() {
        fun phrase(details: PlaybackInfoDetails) = topicPhrase(
            buildPlaybackInfo(details).pages.first().groups.single().lines.filterIsInstance<InfoLine.Topic>().single { it.title == "Playback health" },
        )
        val dropping = rich.copy(clientLoadedSeconds = 28.4, stalls = 0, finding = FrameDropReading(lowerQualityOffered = true))
        assertEquals("Playback health, 28.4 seconds buffered, 0 interruptions, warning, frames keep dropping during playback", phrase(dropping))
        assertEquals("Playback health, 28.4 seconds buffered, 0 interruptions", phrase(dropping.copy(finding = null)))
        assertEquals(
            "Playback health, warning, buffering, 0.0 seconds buffered, 1 interruption, warning, frames keep dropping during playback",
            phrase(dropping.copy(phase = InfoPhase.Buffering, clientLoadedSeconds = 0.0, stalls = 1)),
        )
    }

    @Test
    fun dataAvailabilityListsWhatIsMissingAndWhy() {
        val transcode = buildPlaybackInfo(rich.copy(reasons = emptyList()))
        assertNull("no sentence without the server's reason", transcode.reason)
        assertTrue(transcode.dataAvailability.any { it.first == "Reason" })
        // What nothing can ever measure is not a missing reading of this session.
        SessionKind.entries.forEach { kind ->
            val listed = buildPlaybackInfo(rich.copy(kind = kind)).dataAvailability
            assertTrue("$kind: $listed", listed.none { it.first == "Source read" || it.second == "No measurement exists" })
        }
        val copy = buildPlaybackInfo(rich.copy(kind = SessionKind.DirectStream, sessionId = null, sentStream = null, sentStreamGap = "Not described"))
        assertTrue(copy.dataAvailability.contains("Sent stream" to "Not described"))
        val live = buildPlaybackInfo(rich.copy(kind = SessionKind.LiveTv, live = LiveReadings(liveEdgeMs = 1_000)))
        assertTrue(live.dataAvailability.any { it.first == "Reception" })
        val group = checkNotNull(live.page(InfoPage.Diagnostics)).groups.last()
        assertEquals("Data availability", group.title)
        val failed = buildPlaybackInfo(rich.copy(statusFailed = true, statusAgeMs = 20_000))
        assertTrue(failed.dataAvailability.any { it.first == "Server status" })
        // Readings this client never exposes are named, not drawn as rows;
        // never one a page draws under the same name, and F+ curves only for
        // a Dolby Vision source.
        val drawn = checkNotNull(transcode.page(InfoPage.Picture)).groups.flatMap { it.lines }
            .mapNotNull { (it as? InfoLine.Compare)?.label ?: (it as? InfoLine.Pair)?.label }.toSet()
        PlaybackInfoFields.filter { !it.onAndroid && SessionKind.Transcode in it.appliesTo && it.home != InfoPage.Diagnostics }
            .forEach { field ->
                val expected = field.label !in drawn && (field.id != "dv_refit" || rich.source?.range?.startsWith("dolby") == true)
                assertEquals(field.id, expected, transcode.dataAvailability.any { it.first == field.label })
            }
        // The finding is a sentence: without one, nothing is missing.
        assertFalse(transcode.dataAvailability.any { it.first == "Playback finding" })
        val dolby = buildPlaybackInfo(rich.copy(source = rich.source?.copy(range = "dolby_vision", dolbyVisionProfile = 8)))
        assertTrue(dolby.dataAvailability.any { it.first == "F+ curves" })
        // A copy or encode with no description of what is sent says why its
        // Sent column is missing; while starting that is pending, not missing.
        val undescribed = buildPlaybackInfo(rich.copy(sentStream = null, sentStreamAnswered = true))
        assertTrue(undescribed.dataAvailability.contains("Sent stream" to "Not reported by the server for this session"))
        // Playing, but no status has answered yet (a remux's or Live TV's
        // first moments): pending, not listed.
        val pending = buildPlaybackInfo(rich.copy(sentStream = null, sentStreamAnswered = false))
        assertFalse(pending.dataAvailability.any { it.first == "Sent stream" })
        val liveFirstMoments = buildPlaybackInfo(rich.copy(kind = SessionKind.LiveTv, sentStream = null, sentStreamAnswered = false))
        assertFalse(liveFirstMoments.dataAvailability.any { it.first == "Sent stream" })
    }

    @Test
    fun theComparisonShowsSourceAndSentWithTheChangeMarked() {
        val picture = checkNotNull(pictureComparison(rich))
        assertEquals(listOf("Source", "Planned"), picture.group.columns)
        assertEquals("Planned: the server's plan; no sample yet", picture.group.provenance)
        val resolution = picture.group.lines.filterIsInstance<InfoLine.Compare>().single { it.label == "Resolution" }
        assertEquals("3840×2160", resolution.source)
        assertEquals("1920×1080", resolution.sent)
        assertTrue(resolution.changed)
        assertTrue(picture.summaryChanged)
        val audio = checkNotNull(audioComparison(rich))
        assertEquals(listOf("Source", "Planned"), audio.group?.columns)
        assertNotNull(audio.change)
    }

    /**
     * After an in-place quality switch the player's measured frame is the
     * reading, and the session's initial target stays labelled as a plan
     * until the server samples what it sends (android.measured-quality-after-switch).
     */
    @Test
    fun aSwitchedFrameOverridesTheInitialSessionTarget() {
        val switched = rich.copy(playerSize = "854×480")
        val overview = checkNotNull(buildPlaybackInfo(switched).page(InfoPage.Overview)).groups.single().lines.filterIsInstance<InfoLine.Topic>()
        assertEquals("854×480 · SDR", overview.first { it.page == InfoPage.Picture }.reading)
        val planned = checkNotNull(pictureComparison(switched))
        assertEquals(listOf("Source", "Planned"), planned.group.columns)
        assertEquals("1920×1080", planned.group.lines.filterIsInstance<InfoLine.Compare>().single { it.label == "Resolution" }.sent)

        val sampled = switched.copy(
            sentStream = encoded.copy(video = encoded.video?.copy(width = SentValue(854L, "sampled"), height = SentValue(480L, "sampled"))),
        )
        val sent = checkNotNull(pictureComparison(sampled))
        assertEquals("Sent", sent.group.columns[1])
        assertEquals("854×480", sent.group.lines.filterIsInstance<InfoLine.Compare>().single { it.label == "Resolution" }.sent)
    }

    /** The summary names a cropped picture by both edges, as its card does. */
    @Test
    fun theSummaryNamesACroppedPictureByBothEdges() {
        fun summary(from: Pair<Int, Int>, to: Pair<Long, Long>) = checkNotNull(pictureComparison(rich.copy(
            source = SourcePicture(width = from.first.toLong(), height = from.second.toLong()),
            sentStream = encoded.copy(video = SentVideo(action = planned("encode"), width = planned(to.first), height = planned(to.second))),
        ))).summary
        assertEquals("4K → 1080p", summary(3840 to 1600, 1920L to 800L))
        assertEquals("1080p → 720p", summary(1920 to 800, 1280L to 534L))
        assertEquals("1440p → 480p", summary(2560 to 1072, 854L to 356L))
        assertNull(summary(1920 to 1080, 1920L to 800L))
        val widthOnly = SourcePicture(width = 1920)
        assertNull(pictureComparison(rich.copy(source = widthOnly))?.sourceSummary)
    }

    /** A video copy can change its signalling; its own planned range and profile win over the file's (API §9.7). */
    @Test
    fun aCopyDrawsTheRangeAndProfileItCarries() {
        val profile7 = rich.copy(
            kind = SessionKind.DirectStream,
            source = rich.source?.copy(range = "dolby_vision", dolbyVisionProfile = 7),
        )
        fun range(video: SentVideo) = checkNotNull(pictureComparison(profile7.copy(sentStream = encoded.copy(video = video))))
            .group.lines.filterIsInstance<InfoLine.Compare>().single { it.label == "Range" }

        val converted = range(SentVideo(action = planned("copy"), dynamicRange = planned("dolby_vision"), dolbyVisionProfile = planned(8L)))
        assertEquals(rangeLabel("dolby_vision", 7), converted.source)
        assertEquals(rangeLabel("dolby_vision", 8), converted.sent)
        assertTrue(converted.changed)

        val stripped = range(SentVideo(action = planned("copy"), dynamicRange = planned("hdr10")))
        assertEquals(rangeLabel("hdr10", null), stripped.sent)
        assertTrue(stripped.changed)

        val untouched = range(SentVideo(action = planned("copy")))
        assertEquals(converted.source, untouched.sent)
        assertFalse(untouched.changed)
    }

    @Test
    fun aCopyShowsTheSourceValueWhereTheCopyCarriesNone() {
        val copied = rich.copy(
            kind = SessionKind.DirectStream,
            sentStream = encoded.copy(video = SentVideo(action = planned("copy")), audio = SentAudio(action = planned("copy"), sourceIndex = planned(1L))),
        )
        val picture = checkNotNull(pictureComparison(copied))
        picture.group.lines.filterIsInstance<InfoLine.Compare>().filter { it.label != "Container" }.forEach {
            assertEquals(it.label, it.source, it.sent)
            assertFalse(it.label, it.changed)
        }
        assertEquals("Original quality", picture.summary)
        assertEquals(listOf("Source", "Original track"), audioComparison(copied)?.group?.columns)
    }

    @Test
    fun aDescriptionOfAnotherAudioTrackIsDiscarded() {
        val other = rich.copy(sentStream = encoded.copy(audio = encoded.audio?.copy(sourceIndex = planned(3L))))
        val audio = checkNotNull(audioComparison(other))
        assertEquals(listOf("Source"), audio.group?.columns)
        audio.group?.lines?.filterIsInstance<InfoLine.Compare>()?.forEach { assertNull(it.label, it.sent) }
    }

    @Test
    fun anAbsentDescriptionIsNeverFilledFromThePlayer() {
        val none = rich.copy(sentStream = null, playerSize = "1920×1080", playerAudio = "AAC · Stereo")
        val picture = checkNotNull(pictureComparison(none))
        assertEquals(listOf("Source"), picture.group.columns)
        picture.group.lines.filterIsInstance<InfoLine.Compare>().forEach { assertNull(it.label, it.sent) }
        assertNull(picture.summary)
        val rows = playbackInfoRows(none)
        assertNull(rows.single { it.id == "stream_frame" }.value)
        assertNull(rows.single { it.id == "stream_format" }.value)
        assertEquals("1920×1080", rows.single { it.id == "decode_resolution" }.value)
    }

    @Test
    fun aFileSentUnchangedHasOneColumn() {
        val direct = rich.copy(
            kind = SessionKind.DirectPlay, reasons = emptyList(), sessionId = null, sessionStatus = null,
            sentStream = SentStream(SentSession("direct_file", "42"), packaging = planned("file")),
        )
        val picture = checkNotNull(pictureComparison(direct))
        assertEquals(listOf("File, sent unchanged"), picture.group.columns)
        assertEquals("Original quality", picture.summary)
        val info = buildPlaybackInfo(direct)
        assertEquals("Direct Play", info.method.word)
        assertEquals("The original file is sent as stored.", info.reason)
        // Not verified without the server's description: no "Original quality".
        assertNull(pictureComparison(direct.copy(sentStream = null))?.summary)
    }

    @Test
    fun overviewCarriesStateMethodAndTopics() {
        val playing = buildPlaybackInfo(rich)
        assertEquals("Playing", playing.state.word)
        assertEquals("Transcode", playing.method.word)
        assertEquals("This display cannot show HDR10.", playing.reason)
        val topics = checkNotNull(playing.page(InfoPage.Overview)).groups.single().lines.filterIsInstance<InfoLine.Topic>()
        assertEquals(InfoPage.Diagnostics, topics.last().page)
        val picture = topics.first { it.page == InfoPage.Picture }
        assertEquals("1920×1080 · SDR", picture.reading)
        assertEquals(InfoTone.Changed, picture.secondTone)

        val starting = buildPlaybackInfo(rich.copy(phase = InfoPhase.Starting, startingElapsedMs = 3_400, playerSize = null, renderedRange = null))
        assertEquals("Starting · 3 s", starting.state.word)
        val startingPicture = checkNotNull(starting.page(InfoPage.Overview)).groups.single().lines.filterIsInstance<InfoLine.Topic>().first()
        assertEquals("the one sanctioned placeholder", "Not reported", startingPicture.reading)
        assertEquals("Starting", buildPlaybackInfo(rich.copy(phase = InfoPhase.Starting, startingElapsedMs = 400)).state.word)

        val offline = buildPlaybackInfo(rich.copy(kind = SessionKind.Offline, sentStream = null, sessionStatus = null, reasons = emptyList()))
        assertEquals("Offline", offline.method.word)
        assertNull(offline.page(InfoPage.Health))
        assertEquals("Offline", offline.strip.first().text)
    }

    @Test
    fun theStripLeadsWithTheMethodAndDropsAudioAndRateFirst() {
        val strip = buildPlaybackInfo(rich).strip
        assertEquals("Transcode", strip.first().text)
        assertTrue(strip.filter { it.droppable }.isNotEmpty())
        assertTrue(strip.takeWhile { !it.droppable }.size >= 2)
    }

    @Test
    fun withoutASentTrackAudioShowsWhatThePlayerGetsNotTheSource() {
        // TrueHD 7.1 transcoded to AAC stereo, with no description of the sent
        // track (an older server, a status without sent_stream): the Overview
        // row and the strip show what reaches the player, never the source.
        val details = PlaybackInfoDetails(
            kind = SessionKind.Transcode,
            title = "Fixture",
            phase = InfoPhase.Playing,
            sourceAudio = SourceAudioTrack(index = 1, codec = "truehd", channels = 8, language = "eng"),
            playerAudio = "AAC · Stereo · English",
        )
        val info = buildPlaybackInfo(details)
        val audio = info.pages.first().groups.first().lines.filterIsInstance<InfoLine.Topic>().first { it.title == "Audio" }
        assertEquals("AAC · Stereo · English", audio.reading)
        assertNull("no sent track, so no change line", audio.second)
        assertTrue(info.strip.map { it.text }.toString(), info.strip.any { it.text == "AAC · Stereo · English" })
        assertFalse(info.strip.map { it.text }.toString(), info.strip.any { "TrueHD" in it.text })

        // The server's delivered_audio report comes before the decoded format.
        val delivered = buildPlaybackInfo(
            details.copy(deliveredAudio = tv.plurx.app.data.DeliveredAudio("encode", "aac", 2, 192, "This player cannot take TrueHD")),
        )
        val deliveredAudio = delivered.pages.first().groups.first().lines.filterIsInstance<InfoLine.Topic>().first { it.title == "Audio" }
        assertEquals("Encode · AAC · 2 ch · 192 kb/s", deliveredAudio.reading)
        assertTrue(delivered.strip.any { it.text == "Encode · AAC · 2 ch · 192 kb/s" })

        // Before the player reports a decoded format and with nothing else
        // known, there is no audio reading: never the source track.
        val unknown = buildPlaybackInfo(details.copy(playerAudio = null))
        val unknownAudio = unknown.pages.first().groups.first().lines.filterIsInstance<InfoLine.Topic>().firstOrNull { it.title == "Audio" }
        assertNull("no reading, no row", unknownAudio)
        assertFalse(unknown.strip.map { it.text }.toString(), unknown.strip.any { "TrueHD" in it.text || "English" in it.text })
    }

    @Test
    fun aCopiedSiblingIsWhatIsSentWithItsObjectAudio() {
        fun lines(json: String): Map<String, InfoLine.Compare> {
            val details = PlaybackInfoDetails(
                kind = SessionKind.DirectStream, title = "Fixture", phase = InfoPhase.Playing,
                sourceAudio = SourceAudioTrack(index = 0, codec = "truehd", channels = 8, bitrateBps = 4_000_000, language = "eng", objectAudio = "truehd_atmos"),
                sentStream = SentStream.fromJson(kotlinx.serialization.json.Json.parseToJsonElement(
                    """{"session":{"kind":"hls","id":"s"},"audio":$json}""")),
            )
            return audioComparison(details)!!.group!!.lines.filterIsInstance<InfoLine.Compare>().associateBy { it.label }
        }
        fun value(v: String) = """{"value":$v,"basis":"planned"}"""
        // The film's own Atmos E-AC-3, sent in place of the selected TrueHD.
        val sibling = lines("""{"action":${value("\"copy\"")},"source_index":${value("0")},"codec":${value("\"eac3\"")},"channels":${value("6")},"object_audio":${value("\"eac3_joc\"")}}""")
        assertEquals("5.1", sibling.getValue("Channels").sent)
        assertTrue(sibling.getValue("Codec").changed)
        assertEquals("Dolby Atmos", sibling.getValue("Object audio").sent)
        assertFalse(sibling.getValue("Object audio").changed)
        assertNull("the TrueHD's bitrate is not the sibling's", sibling.getValue("Bitrate").sent)
        // An encode of an Atmos track carries no objects.
        val encode = lines("""{"action":${value("\"encode\"")},"source_index":${value("0")},"codec":${value("\"eac3\"")},"channels":${value("6")}}""")
        assertEquals("Not carried", encode.getValue("Object audio").sent)
        // A copy of the selected track keeps the source's values.
        assertEquals("7.1", lines("""{"action":${value("\"copy\"")},"source_index":${value("0")}}""").getValue("Channels").sent)
    }

    @Test
    fun anAudioChangeComparesOnlyWhatBothSidesReport() {
        // Live TV: the source reports only channels, the sent track only a codec.
        val details = PlaybackInfoDetails(
            kind = SessionKind.LiveTv,
            title = "Fixture",
            phase = InfoPhase.Playing,
            sourceAudio = SourceAudioTrack(index = 1, codec = null, channels = 6, language = null),
            sentStream = SentStream(
                session = SentSession("live_tv", "s"),
                audio = SentAudio(codec = SentValue("aac", "planned")),
            ),
        )
        val audio = buildPlaybackInfo(details).pages.first().groups.first().lines.filterIsInstance<InfoLine.Topic>().first { it.title == "Audio" }
        assertNull("5.1 against AAC is no change", audio.second)
        assertNull(audio.previous)
    }

    @Test
    fun aTopicWhosePageIsAbsentOpensNothing() {
        // Starting with no picture readings: Player picture says "Not reported"
        // but there is no Picture page to open (§4).
        val info = buildPlaybackInfo(PlaybackInfoDetails(kind = SessionKind.LiveTv, title = "Fixture", phase = InfoPhase.Starting))
        val topics = info.pages.first().groups.first().lines.filterIsInstance<InfoLine.Topic>()
        val picture = topics.first { it.page == InfoPage.Picture }
        assertEquals("Not reported", picture.reading)
        assertFalse(picture.opens)
        val pages = info.pages.map { it.page }.toSet()
        topics.filter { it.opens }.forEach { assertTrue("${it.title} opens ${it.page}", it.page in pages) }
    }

    @Test
    fun aPreviousSessionsStatusIsNotAnAnswerForThisOne() {
        // After a session switch the old status, or the old poll's failure,
        // is still held until this session's poll begins: neither answers
        // for the new session, so "Not reported" waits (§2.7, §4).
        assertFalse(sentStreamAnswered(SessionKind.Transcode, "session-2", statusSessionId = "session-1", failedSessionId = null, progressiveAnswered = false))
        assertFalse("the previous session's poll failed", sentStreamAnswered(SessionKind.Transcode, "session-2", statusSessionId = "session-1", failedSessionId = "session-1", progressiveAnswered = false))
        assertTrue(sentStreamAnswered(SessionKind.Transcode, "session-2", statusSessionId = "session-2", failedSessionId = null, progressiveAnswered = false))
        assertTrue("this session's poll failed", sentStreamAnswered(SessionKind.Transcode, "session-2", statusSessionId = null, failedSessionId = "session-2", progressiveAnswered = false))
        assertFalse(sentStreamAnswered(SessionKind.DirectStream, null, statusSessionId = null, failedSessionId = null, progressiveAnswered = false))
        assertTrue(sentStreamAnswered(SessionKind.DirectStream, null, statusSessionId = null, failedSessionId = null, progressiveAnswered = true))
    }

    @Test
    fun everyPageHasAGroupSoATelevisionPageAlwaysHasAFocusStop() {
        // Nothing links to an empty page (§4); on a television a page with no
        // group would have no stop for focus to enter, leaving it on a turn
        // node. A session with no readings and nothing missing has no
        // Diagnostics page; its Overview row is drawn but opens nothing.
        val bare = PlaybackInfoDetails(kind = SessionKind.DirectPlay, title = "Bare", phase = InfoPhase.Playing)
        val samples = listOf(bare, bare.copy(kind = SessionKind.Transcode), bare.copy(kind = SessionKind.LiveTv), bare.copy(phase = InfoPhase.Starting))
        samples.forEach { details ->
            val info = buildPlaybackInfo(details)
            info.pages.forEach { page -> assertTrue("${details.kind} ${details.phase}: ${page.page} has a group", page.groups.isNotEmpty()) }
            val diagnosticsRow = info.page(InfoPage.Overview)!!.groups.single().lines.filterIsInstance<InfoLine.Topic>().single { it.page == InfoPage.Diagnostics }
            assertEquals(InfoPage.Diagnostics in info.topics, diagnosticsRow.opens)
        }
    }
}

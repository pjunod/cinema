import XCTest
@testable import plurx

/// The playback info page model (docs/clients/PLAYBACK-INFO-DESIGN.md §2):
/// rows only where the contract says a reading can exist and one does,
/// folds drawn once, absences listed under Data availability, the stored
/// setting's mapping, and `sent_stream` drawn only for its own session.
@MainActor
final class PlaybackInfoModelTests: XCTestCase {
    private typealias V = SentStream.Value

    // MARK: Helpers

    private func snapshot(_ kind: PlaybackSessionKind,
                          state: PlaybackInfoState = .playing,
                          readings ids: [String]? = nil,
                          source: PlaybackSourceFacts = PlaybackSourceFacts(width: 3840, height: 2160,
                                                                            dynamicRange: "sdr", videoCodec: "hevc",
                                                                            audioCodec: "eac3", audioChannels: 6),
                          sent: SentStream? = nil,
                          absences: [String: PlaybackInfoAbsence] = [:]) -> PlaybackInfoSnapshot {
        // A reading for every field in the list, including those the kind
        // does not allow, so the builder alone decides what is drawn.
        let all = ids ?? applePlaybackInfoFields.map(\.id)
        let readings = Dictionary(uniqueKeysWithValues: all.map { ($0, PlaybackInfoReading(value: "v-\($0)")) })
        return PlaybackInfoSnapshot(kind: kind, title: "Title", state: state,
                                    method: MarqueePlaybackMethod.classify("Transcode"),
                                    readings: readings, absences: absences, source: source, sent: sent)
    }

    private func drawnRows(_ document: PlaybackInfoDocument) -> [PlaybackInfoRow] {
        document.pages.flatMap { document.groups($0) }.flatMap(\.rows)
    }

    // MARK: Rows

    func testNoRowOutsideAppliesTo() {
        for kind in PlaybackSessionKind.allCases {
            let document = PlaybackInfoModel.build(snapshot(kind))
            for id in document.drawnFields {
                guard let field = ApplePlaybackInfoField.named(id) else { continue }
                XCTAssertTrue(field.appliesTo.contains(kind), "\(id) drawn for \(kind)")
                XCTAssertTrue(field.measuredHere, "\(id) is not measured by this client")
            }
        }
    }

    func testNoRowWithoutAValueAndNoPlaceholderWords() {
        for kind in PlaybackSessionKind.allCases {
            let document = PlaybackInfoModel.build(snapshot(kind, readings: []))
            let rows = drawnRows(document)
            XCTAssertFalse(rows.contains { $0.value.isEmpty }, "\(kind)")
            XCTAssertFalse(rows.contains { $0.value == "Unavailable" || $0.value == "Not reported" }, "\(kind)")
            // Without readings no topic page has content.
            for page in [PlaybackInfoPage.health, .live] {
                XCTAssertFalse(document.pages.contains(page), "\(page) for \(kind)")
            }
        }
    }

    func testPlayerPictureSaysNotReportedOnlyWhileStarting() {
        let starting = PlaybackInfoModel.build(snapshot(.transcode, state: .starting(elapsedSeconds: 4, awaiting: nil),
                                                        readings: []))
        let picture = starting.topics.first { $0.page == .picture }
        XCTAssertEqual(picture?.line, "Not reported")
        XCTAssertEqual(starting.state.word, "Starting · 4 s")
        XCTAssertNotNil(starting.waiting)

        let playing = PlaybackInfoModel.build(snapshot(.transcode, readings: []))
        XCTAssertNotEqual(playing.topics.first { $0.page == .picture }?.line, "Not reported")
    }

    func testThePlayerRowsOnPictureUseTheirShortNames() {
        let document = PlaybackInfoModel.build(snapshot(.transcode, readings: ["decode_resolution", "dynamic_range"]))
        let rows = document.groups(.picture).flatMap(\.rows)
        XCTAssertEqual(rows.first { $0.id == "decode_resolution" }?.label, "Display size")
        XCTAssertEqual(rows.first { $0.id == "dynamic_range" }?.label, "Rendered as")
        XCTAssertEqual(ApplePlaybackInfoField.named("decode_resolution")?.label, "Player display size")
    }

    func testAFailureSaysWhy() {
        var snap = snapshot(.directStream, readings: [])
        snap.state = .failed("The server stopped sending the stream.")
        XCTAssertEqual(PlaybackInfoModel.build(snap).waiting, "The server stopped sending the stream.")
        snap.state = .playing
        XCTAssertNil(PlaybackInfoModel.build(snap).waiting)
    }

    func testTheReasonIsOneSentence() {
        var snap = snapshot(.transcode, readings: ["reason"])
        snap.method = MarqueePlaybackMethod.classify("Transcode · Dolby Vision is not supported by this display")
        snap.readings["reason"] = PlaybackInfoReading(value: "dolby Vision profile 8 is not supported")
        XCTAssertEqual(PlaybackInfoModel.build(snap).reasonSentence, "Dolby Vision profile 8 is not supported.")
        snap.readings["reason"] = nil
        XCTAssertEqual(PlaybackInfoModel.build(snap).reasonSentence, "Dolby Vision is not supported by this display.")
        snap.method = MarqueePlaybackMethod.classify("Transcode · cached")
        XCTAssertNil(PlaybackInfoModel.build(snap).reasonSentence)
    }

    func testFoldedFieldsAreNeverDrawnOnTheirOwn() {
        let folded = applePlaybackInfoFields.filter { $0.foldsInto != nil }.map(\.id)
        XCTAssertEqual(Set(folded), ["presentation", "ready_state", "held", "hold_reason"])
        for kind in PlaybackSessionKind.allCases {
            let document = PlaybackInfoModel.build(snapshot(kind))
            for id in folded { XCTAssertFalse(document.drawnFields.contains(id), "\(id) for \(kind)") }
            XCTAssertFalse(PlaybackInfoModel.offered(kind).contains { folded.contains($0.id) })
        }
    }

    func testEachFieldIsDrawnOnce() {
        let document = PlaybackInfoModel.build(snapshot(.transcode))
        for page in document.pages {
            let ids = document.groups(page).flatMap(\.rows).map(\.id)
            XCTAssertEqual(ids.count, Set(ids).count, "\(page) repeats a row")
        }
    }

    // MARK: Data availability

    func testUnsupportedAndMissingReadingsAreListedUnderDataAvailability() {
        let live = PlaybackInfoModel.build(snapshot(.liveTv, readings: ["live_edge", "player_state"]))
        XCTAssertTrue(live.availability.contains { $0.id == "reception" && $0.reason == "this tuner reports no signal data" })
        XCTAssertTrue(live.pages.contains(.live))
        XCTAssertTrue(live.groups(.diagnostics).contains { $0.title == "Data availability" })

        // A transcode with no description for its session says so, and does
        // not borrow a Sent column from the source or the player.
        let transcode = PlaybackInfoModel.build(snapshot(.transcode))
        XCTAssertTrue(transcode.availability.contains { $0.label == "Sent" })
        let comparison = transcode.groups(.picture).compactMap(\.comparison).first
        XCTAssertFalse(comparison?.hasSent == true)

        // Fields this client cannot measure, whose home is a reading page.
        let unsupported = applePlaybackInfoFields.filter { !$0.measuredHere && $0.home.isTopic && $0.appliesTo.contains(.transcode) }
        for field in unsupported {
            XCTAssertTrue(transcode.availability.contains { $0.id == field.id }, field.id)
        }

        // A pending reading is not listed.
        let pending = PlaybackInfoModel.build(snapshot(.transcode, readings: [], absences: ["stalls": .pending]))
        XCTAssertFalse(pending.availability.contains { $0.id == "stalls" })
    }

    func testDiagnosticsGroupsFollowThePageOrder() {
        let document = PlaybackInfoModel.build(snapshot(.transcode))
        let titles = document.groups(.diagnostics).compactMap(\.title).map { title in
            title.components(separatedBy: ", part").first ?? title
        }
        let order = PlaybackDiagnosticsGroup.allCases.map(\.rawValue)
        let positions = titles.compactMap { order.firstIndex(of: $0) }
        XCTAssertEqual(positions, positions.sorted())
        XCTAssertFalse(document.groups(.diagnostics).contains { $0.rows.count > 9 })
    }

    // MARK: sent_stream

    func testSentStreamFromAnotherSessionIsDiscarded() {
        let other = SentStream(session: .init(kind: "hls", id: "old"), packaging: V(value: "hls", basis: .sampled))
        XCTAssertNil(SentStreamKey(kind: "hls", id: "new").accept(other))
        XCTAssertNil(SentStreamKey(kind: "direct_file", id: "old").accept(other))
        XCTAssertNotNil(SentStreamKey(kind: "hls", id: "old").accept(other))
        XCTAssertNil(SentStreamKey(kind: "hls", id: "old").accept(nil))
        let noSession = SentStream(session: nil)
        XCTAssertNil(SentStreamKey(kind: "hls", id: "old").accept(noSession))

        let rendition = SentStream(session: .init(kind: "hls", id: "s"), rendition: "1080")
        XCTAssertNil(SentStreamKey(kind: "hls", id: "s", rendition: "720").accept(rendition))
        // Another soundtrack selected: the video stays, the audio goes.
        let audio = SentStream(session: .init(kind: "hls", id: "s"),
                               video: .init(width: V(value: 1920, basis: .planned)),
                               audio: .init(sourceIndex: V(value: 2, basis: .planned)))
        let otherTrack = SentStreamKey(kind: "hls", id: "s", audioSourceIndex: 1).accept(audio)
        XCTAssertNil(otherTrack?.audio)
        XCTAssertEqual(otherTrack?.video?.width?.value, 1920)
        XCTAssertNotNil(SentStreamKey(kind: "hls", id: "s", audioSourceIndex: 2).accept(audio)?.audio)
    }

    func testAbsentSentValuesAreNeverReplacedByPlayerValues() {
        // The player decodes 1920×1080; the server described nothing about
        // the frame. The Sent column stays empty for that row.
        var snap = snapshot(.transcode, sent: SentStream(session: .init(kind: "hls", id: "s"),
                                                       packaging: V(value: "hls", basis: .planned),
                                                       video: .init(action: V(value: "encode", basis: .planned),
                                                                    codec: V(value: "h264", basis: .planned))))
        snap.readings["decode_resolution"] = PlaybackInfoReading(value: "1920×1080")
        let comparison = PlaybackInfoModel.build(snap).groups(.picture).compactMap(\.comparison).first
        XCTAssertNotNil(comparison)
        XCTAssertNil(comparison?.row("Resolution")?.sent)
        XCTAssertEqual(comparison?.row("Codec")?.sent, "H.264")
        XCTAssertEqual(comparison?.provenance, .planned)
    }

    func testCopyDrawsTheSourceValueOnlyWhereTheCopyCarriesNone() {
        let source = PlaybackSourceFacts(width: 3840, height: 2160, dynamicRange: "hdr10", videoCodec: "hevc",
                                         bitrateBps: 40_000_000)
        let sent = SentStream(session: .init(kind: "hls", id: "s"), packaging: V(value: "hls", basis: .sampled),
                              video: .init(action: V(value: "copy", basis: .sampled),
                                           bitrateBps: V(value: 38_000_000, basis: .sampled)))
        let comparison = PlaybackComparison.picture(kind: .directStream, source: source, sent: sent)
        XCTAssertEqual(comparison?.row("Resolution")?.sent, "3840×2160")
        XCTAssertEqual(comparison?.row("Bitrate")?.sent, "38 Mb/s")
        XCTAssertEqual(comparison?.provenance, .sent)
        XCTAssertEqual(comparison?.provenance.line, "Sent: reported by the server for this session")
    }

    func testACopyThatChangesTheRangeDrawsTheSentRange() throws {
        let source = PlaybackSourceFacts(width: 3840, height: 2160, dynamicRange: "dolby_vision", dolbyVisionProfile: 7)
        let wire = #"{"session":{"kind":"hls","id":"s"},"video":{"action":{"value":"copy","basis":"planned"},"dynamic_range":{"value":"dolby_vision","basis":"planned"},"dolby_vision_profile":{"value":8,"basis":"planned"}}}"#
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let sent = try decoder.decode(SentStream.self, from: Data(wire.utf8))
        let comparison = PlaybackComparison.picture(kind: .directStream, source: source, sent: sent)
        XCTAssertEqual(comparison?.row("Range")?.source, "Dolby Vision 7")
        XCTAssertEqual(comparison?.row("Range")?.sent, "Dolby Vision 8.1")
        XCTAssertEqual(comparison?.row("Resolution")?.sent, "3840×2160")
        XCTAssertEqual(comparison?.provenance, .planned)
    }

    func testAFileWithNoTracksIsSentUnchanged() {
        let sent = SentStream(session: .init(kind: "direct_file", id: "7"), packaging: V(value: "file", basis: .planned))
        let comparison = PlaybackComparison.picture(kind: .directPlay,
                                                    source: PlaybackSourceFacts(width: 1920, height: 1080), sent: sent)
        XCTAssertEqual(comparison?.provenance, .fileUnchanged)
        XCTAssertEqual(comparison?.provenance.columnTitle, "File, sent unchanged")
        XCTAssertFalse(comparison?.hasSent == true)
    }

    func testChangedRowsAreMarked() {
        let sent = SentStream(session: .init(kind: "hls", id: "s"), packaging: V(value: "hls", basis: .planned),
                              video: .init(action: V(value: "encode", basis: .planned),
                                           width: V(value: 1920, basis: .planned), height: V(value: 1080, basis: .planned)))
        let comparison = PlaybackComparison.picture(kind: .transcode,
                                                    source: PlaybackSourceFacts(width: 3840, height: 2160), sent: sent)
        XCTAssertEqual(comparison?.row("Resolution")?.changed, true)
        XCTAssertEqual(comparison?.provenance.columnTitle, "Planned")
    }

    func testSentStreamDecodesLenientlyAndNeverThrows() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let wire = #"{"id":"s","sent_stream":{"session":{"kind":"hls","id":"s"},"rendition":"1080","packaging":{"value":"hls","basis":"planned"},"container":{"value":"fmp4","basis":"planned"},"video":{"action":{"value":"encode","basis":"sampled"},"width":{"value":1920,"basis":"sampled"},"height":{"value":"oops","basis":"sampled"},"frame_rate":{"value":{"numerator":24000,"denominator":1001},"basis":"planned"}},"audio":{"action":{"value":"copy","basis":"planned"},"source_index":{"value":1,"basis":"planned"}}}}"#
        let status = try decoder.decode(PlaybackSessionStatus.self, from: Data(wire.utf8))
        let sent = try XCTUnwrap(status.sentStream)
        XCTAssertEqual(sent.session?.id, "s")
        XCTAssertEqual(sent.video?.width?.value, 1920)
        XCTAssertNil(sent.video?.height, "a malformed value is dropped, not fatal")
        XCTAssertEqual(sent.video?.frameRate?.value.framesPerSecond ?? 0, 23.976, accuracy: 0.001)
        XCTAssertEqual(sent.audio?.sourceIndex?.value, 1)
        XCTAssertTrue(sent.hasSampledValue)

        let broken = try decoder.decode(PlaybackSessionStatus.self, from: Data(#"{"id":"s","sent_stream":7}"#.utf8))
        XCTAssertNil(broken.sentStream?.session)
        let absent = try decoder.decode(PlaybackSessionStatus.self, from: Data(#"{"id":"s"}"#.utf8))
        XCTAssertNil(absent.sentStream)
    }

    // MARK: Stored setting

    func testTheFourStoredValuesKeepWorking() {
        XCTAssertEqual(PlaybackStatsMode.allCases.map(\.rawValue), ["mini", "standard", "details", "debug"])
        let defaults = UserDefaults(suiteName: "PlaybackInfoModelTests")!
        defaults.removePersistentDomain(forName: "PlaybackInfoModelTests")
        XCTAssertEqual(PlaybackStatsMode.persisted(defaults), .standard)
        defaults.set("debug", forKey: PlaybackStatsMode.defaultsKey)
        XCTAssertEqual(PlaybackStatsMode.persisted(defaults), .debug)
        defaults.set("bogus", forKey: PlaybackStatsMode.defaultsKey)
        XCTAssertEqual(PlaybackStatsMode.persisted(defaults), .standard)
    }

    func testStoredModeMapping() {
        let pages: [PlaybackInfoPage] = [.overview, .picture, .audio, .diagnostics]
        // Compact pins the strip on touch; on a television it opens Overview.
        XCTAssertEqual(PlaybackStatsMode.mini.opening(television: false, live: false, lastTopic: nil, available: pages),
                       .init(panelOpen: false, page: .overview, pinsStrip: true))
        XCTAssertEqual(PlaybackStatsMode.mini.opening(television: true, live: false, lastTopic: nil, available: pages),
                       .init(panelOpen: true, page: .overview, pinsStrip: false))
        XCTAssertEqual(PlaybackStatsMode.standard.opening(television: true, live: false, lastTopic: .audio, available: pages).page,
                       .overview)
        XCTAssertEqual(PlaybackStatsMode.details.opening(television: false, live: false, lastTopic: .audio, available: pages).page,
                       .audio)
        // The last topic is not offered by this session: Overview.
        XCTAssertEqual(PlaybackStatsMode.details.opening(television: false, live: false, lastTopic: .live, available: pages).page,
                       .overview)
        XCTAssertEqual(PlaybackStatsMode.details.opening(television: false, live: false, lastTopic: nil, available: pages).page,
                       .overview)
        XCTAssertEqual(PlaybackStatsMode.debug.opening(television: true, live: false, lastTopic: nil, available: pages).page,
                       .diagnostics)
        // Live TV always opens Overview.
        for mode in PlaybackStatsMode.allCases {
            XCTAssertEqual(mode.opening(television: false, live: true, lastTopic: .audio, available: pages),
                           .init(panelOpen: true, page: .overview, pinsStrip: false))
        }
    }

    func testRememberingAPageStoresTheModeAndTopic() {
        let defaults = UserDefaults(suiteName: "PlaybackInfoModelTests.remember")!
        defaults.removePersistentDomain(forName: "PlaybackInfoModelTests.remember")
        XCTAssertEqual(PlaybackStatsMode.remember(page: .picture, defaults: defaults), .details)
        XCTAssertEqual(PlaybackStatsMode.persistedTopic(defaults), .picture)
        XCTAssertEqual(PlaybackStatsMode.remember(page: .diagnostics, defaults: defaults), .debug)
        XCTAssertEqual(PlaybackStatsMode.persistedTopic(defaults), .picture, "Diagnostics is not a topic")
        XCTAssertEqual(PlaybackStatsMode.remember(page: .overview, defaults: defaults), .standard)
        XCTAssertEqual(PlaybackStatsMode.rememberCompact(defaults: defaults), .mini)
        XCTAssertEqual(PlaybackStatsMode.persisted(defaults), .mini)
    }

    // MARK: Layout and refit

    func testContainersFollowTheDesign() {
        let tv = PlaybackInfoLayout.resolve(size: CGSize(width: 1920, height: 1080), safeTop: 0, regularWidth: true,
                                            compactHeight: false, television: true, videoAspect: 16.0 / 9.0)
        XCTAssertEqual(tv.surface, .television)
        XCTAssertEqual(tv.panel.width, 768)
        XCTAssertEqual(tv.panel.maxX, 1920)
        XCTAssertNil(tv.pictureRegion, "the television picture stays full-bleed")

        let iPad = PlaybackInfoLayout.resolve(size: CGSize(width: 1366, height: 1024), safeTop: 24, regularWidth: true,
                                              compactHeight: false, television: false, videoAspect: 16.0 / 9.0)
        XCTAssertEqual(iPad.surface, .docked)
        XCTAssertEqual(iPad.panel.width, 440)
        XCTAssertEqual(iPad.pictureRegion?.width, 926)

        let narrowPad = PlaybackInfoLayout.resolve(size: CGSize(width: 820, height: 1180), safeTop: 24, regularWidth: true,
                                                   compactHeight: false, television: false, videoAspect: 16.0 / 9.0)
        XCTAssertEqual(narrowPad.surface, .sheet, "a dock would leave the picture under 480 pt")

        let phone = PlaybackInfoLayout.resolve(size: CGSize(width: 393, height: 852), safeTop: 59, regularWidth: false,
                                               compactHeight: false, television: false, videoAspect: 16.0 / 9.0)
        XCTAssertEqual(phone.surface, .sheet)
        XCTAssertEqual(phone.pictureRegion?.height, 221)
        XCTAssertEqual(phone.panel.minY, 59 + 221)

        let landscape = PlaybackInfoLayout.resolve(size: CGSize(width: 852, height: 393), safeTop: 0, regularWidth: false,
                                                   compactHeight: true, television: false, videoAspect: 16.0 / 9.0)
        XCTAssertEqual(landscape.surface, .sideSheet)
        XCTAssertEqual(landscape.panel.width, 364)
    }

    func testRefitKeepsBoundsAndFitsThePictureIntoItsRegion() {
        let bounds = CGSize(width: 1366, height: 1024)
        let region = CGRect(x: 0, y: 0, width: 926, height: 1024)
        let refit = PlaybackInfoRefit.fit(bounds: bounds, videoAspect: 16.0 / 9.0, into: region)
        let video = PlaybackInfoRefit.aspectFit(aspect: 16.0 / 9.0, in: CGRect(origin: .zero, size: bounds))
        let left = video.minX * refit.scale + refit.offset.width
        let right = video.maxX * refit.scale + refit.offset.width
        XCTAssertEqual(left, 0, accuracy: 0.5)
        XCTAssertEqual(right, 926, accuracy: 0.5)
        XCTAssertLessThan(refit.scale, 1)
        XCTAssertEqual(PlaybackInfoRefit.fit(bounds: bounds, videoAspect: nil, into: nil), .identity)
    }

    func testCaptionsMoveClearOfATelevisionPanel() {
        let bounds = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        let region = CaptionClearance.region(videoRect: bounds, bounds: bounds, clearance: 0.4)
        XCTAssertEqual(region.maxX, 1152, accuracy: 0.5)
        XCTAssertEqual(CaptionClearance.region(videoRect: bounds, bounds: bounds, clearance: 0), bounds)
        let bitmap = CaptionClearance.bitmapFrame(videoRect: bounds, region: region)
        XCTAssertEqual(bitmap.maxY, 1080, accuracy: 0.5, "bitmap subtitles stay on the picture's bottom edge")
        XCTAssertEqual(bitmap.width, 1152, accuracy: 0.5)
        XCTAssertEqual(CaptionClearance.visibleFraction(videoRect: bounds, bounds: bounds, clearance: 0.4), 0.6, accuracy: 0.001)
        XCTAssertNil(CaptionClearance.textStyleRules(visibleFraction: 1))
        XCTAssertEqual(CaptionClearance.textStyleRules(visibleFraction: 0.6)?.count, 1)
    }

    // MARK: Television paging

    func testPagerSplitsAtGroupBoundariesAndStepsBetweenPages() {
        let rows = (0..<6).map { PlaybackInfoRow(id: "r\($0)", label: "Row \($0)", value: "v") }
        let groups = (0..<5).map { PlaybackInfoGroup(id: "g\($0)", title: "Group \($0)", rows: rows) }
        let screens = PlaybackInfoPager.screens(groups, height: 700)
        XCTAssertGreaterThan(screens.count, 1)
        XCTAssertEqual(screens.flatMap { $0 }.map(\.id), groups.map(\.id), "every group once, in order")
        let pages: [PlaybackInfoPage] = [.overview, .picture, .audio, .diagnostics]
        XCTAssertEqual(PlaybackInfoPager.step(.picture, by: 1, pages: pages), .audio)
        XCTAssertEqual(PlaybackInfoPager.step(.picture, by: -1, pages: pages), .overview)
        XCTAssertEqual(PlaybackInfoPager.step(.diagnostics, by: 1, pages: pages), .diagnostics)
        XCTAssertEqual(PlaybackInfoPager.position(page: .audio, pages: pages, screen: 0, screens: 2),
                       "3 of 4 · page 1 of 2")
    }

    // MARK: Live TV

    func testLiveTvWithoutReceptionListsItAndDrawsNoPlaceholder() {
        let channel = LiveTvChannel(id: "7.1", guideNumber: "7.1", guideName: "Local", favorite: false,
                                    drm: false, support: "ready", hd: true, videoCodec: nil,
                                    audioCodec: nil, sourceFormat: nil)
        let player = LiveTvPlayerFacts.from(events: [], behindEdgeSeconds: 5.5, bufferedSeconds: 3,
                                            attachedAt: nil, asOf: Date())
        let source = LiveTvPlaybackInfoSource(channel: channel, programmeTitle: "News", sessionId: "lt-1", status: nil,
                                              delivery: nil, player: player, state: .playing, audioRoute: nil)
        let document = PlaybackInfoModel.build(source.snapshot())
        XCTAssertEqual(document.title, "News")
        XCTAssertTrue(document.pages.contains(.live))
        XCTAssertEqual(document.groups(.live).first?.rows.first?.value, "5.5 s")
        XCTAssertTrue(document.availability.contains { $0.id == "reception" })
        XCTAssertFalse(drawnRows(document).contains { $0.value == "Not reported" || $0.value == "Unavailable" })
    }

    func testServerJobReadsTheWireStateWhileTheMoviePlays() {
        for (state, label) in [("held", "Paused"), ("waiting", "Queued"), ("running", "Running"),
                               ("complete", "Completed"), ("vod", "Completed"), ("failed", "Failed")] {
            let reading = PlaybackServerJobState.reading(producerState: state, suspended: nil, holdReason: nil)
            XCTAssertEqual(reading?.value, label)
        }
    }

    func testMissingProducerStateDoesNotImplyRunning() {
        for state: String? in [nil, "", "unknown", "exited", "absent", "producer_ended_with_proposal"] {
            XCTAssertNil(PlaybackServerJobState.reading(producerState: state, suspended: false, holdReason: nil))
        }
        XCTAssertEqual(PlaybackServerJobState.reading(producerState: nil, suspended: true, holdReason: nil)?.value, "Paused")
    }

    func testTheLiveEdgeRowSaysWhatItMeasures() {
        let document = PlaybackInfoModel.build(snapshot(.liveTv, readings: ["live_edge"]))
        let row = document.groups(.live).flatMap(\.rows).first { $0.id == "live_edge" }
        XCTAssertEqual(row?.label, "Behind the live edge")
        XCTAssertEqual(row?.note, "Distance to the newest media. Broadcast delay is unknown.")
    }

    // MARK: Failed status polls (§2.7), through the production adapter

    private func status(_ session: String, producer: String = "running") throws -> PlaybackSessionStatus {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let wire = #"{"id":"\#(session)","producer_state":"\#(producer)","delivered_bytes":1000}"#
        return try decoder.decode(PlaybackSessionStatus.self, from: Data(wire.utf8))
    }

    func testAFailedStatusPollShowsTheLastSampleStaleWithOneReason() throws {
        let controller = PlayerController()
        let t0 = Date(timeIntervalSince1970: 1_000_000)
        func source(at seconds: TimeInterval) -> PlayerPlaybackInfoSource {
            PlayerPlaybackInfoSource(controller: controller, title: "T", openedAt: t0, now: t0.addingTimeInterval(seconds))
        }
        controller.attachSessionForTesting("s1")

        // A fresh sample: drawn without an age, nothing listed.
        controller.publishStatusPollForTesting(try status("s1"), session: "s1", now: t0)
        XCTAssertNotNil(source(at: 2).reading("status"))
        XCTAssertNil(source(at: 2).reading("status")?.ageSeconds)
        XCTAssertNil(source(at: 2).snapshot().absences["server_status"])

        // The poll fails: playback's status clears as before, the panel keeps
        // the sample, stale with its age at once, and lists one reason.
        controller.publishStatusPollForTesting(nil, session: "s1", now: t0.addingTimeInterval(4))
        XCTAssertNil(controller.sessionStatus, "playback's own reading is unchanged")
        XCTAssertEqual(source(at: 5).reading("status")?.ageSeconds, 5)
        XCTAssertEqual(source(at: 5).reading("delivered")?.ageSeconds, 5)
        let failed = PlaybackInfoModel.build(source(at: 5).snapshot())
        XCTAssertEqual(failed.availability.filter { $0.id == "server_status" }.count, 1)
        XCTAssertFalse(failed.availability.contains { $0.id == "sent_stream" }, "one reason, not one per reading")
        XCTAssertTrue(failed.availability.first { $0.id == "server_status" }?.reason.contains("last answer") == true)

        // The next success clears it.
        controller.publishStatusPollForTesting(try status("s1"), session: "s1", now: t0.addingTimeInterval(6))
        XCTAssertNil(source(at: 7).reading("status")?.ageSeconds)
        XCTAssertNil(source(at: 7).snapshot().absences["server_status"])

        // A new session starts from nothing; a late answer for the old one is ignored.
        controller.attachSessionForTesting("s2")
        XCTAssertNil(controller.panelStatusPoll)
        controller.publishStatusPollForTesting(try status("s1"), session: "s1", now: t0.addingTimeInterval(8))
        XCTAssertNil(controller.panelStatusPoll)
        XCTAssertNil(source(at: 8).reading("status"))

        // A failure with no sample: the reason alone, no rows.
        controller.publishStatusPollForTesting(nil, session: "s2", now: t0.addingTimeInterval(9))
        XCTAssertNil(source(at: 9).reading("status"))
        XCTAssertEqual(source(at: 9).snapshot().absences["server_status"], .failed("the server's status request failed"))
    }

    func testThePanelPollTransitions() throws {
        let t0 = Date(timeIntervalSince1970: 0)
        let ok = PanelStatusPoll.next(nil, session: "a", status: try status("a"), now: t0)
        XCTAssertFalse(ok.failed)
        let stale = PanelStatusPoll.next(ok, session: "a", status: nil, now: t0.addingTimeInterval(2))
        XCTAssertTrue(stale.failed)
        XCTAssertEqual(stale.sampledAt, t0, "a failure keeps the sample's own time")
        XCTAssertNotNil(stale.sample)
        let other = PanelStatusPoll.next(stale, session: "b", status: nil, now: t0.addingTimeInterval(3))
        XCTAssertNil(other.sample, "another session never inherits a sample")
        XCTAssertNil(PanelStatusPoll.restored(session: "a", latest: nil, lastSample: nil, sampledAt: nil))
        XCTAssertEqual(PanelStatusPoll.restored(session: "a", latest: nil, lastSample: try status("a"), sampledAt: t0)?.failed, true)
    }
}

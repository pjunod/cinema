import XCTest
import AVFoundation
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

    /// No playback response carries a file name and a playback URL is not
    /// one, so the File row is offered on no session kind here.
    func testFileRowIsNotOfferedOnApple() {
        for kind in PlaybackSessionKind.allCases {
            XCTAssertFalse(PlaybackInfoModel.offered(kind).contains { $0.id == "source_file" }, "\(kind)")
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
        XCTAssertEqual(rows.first { $0.id == "dynamic_range" }?.label, "Dynamic range")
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
        // The finding is a sentence: without one, nothing is missing.
        let quiet = PlaybackInfoModel.build(snapshot(.transcode, readings: ["stalls"]))
        XCTAssertFalse(quiet.availability.contains { $0.id == "finding" })
        // What nothing can ever measure is not a missing reading of this session.
        XCTAssertFalse((transcode.availability + live.availability).contains { $0.id == "source_read" || $0.reason == "no measurement exists" })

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

    func testTheChangeLineNamesACroppedPictureByBothEdges() {
        func change(_ from: (Int, Int), _ to: (Int, Int)) -> String? {
            let sent = SentStream(session: .init(kind: "hls", id: "s"), packaging: V(value: "hls", basis: .planned),
                                  video: .init(action: V(value: "encode", basis: .planned),
                                               width: V(value: to.0, basis: .planned), height: V(value: to.1, basis: .planned)))
            return PlaybackInfoModel.pictureChange(
                PlaybackComparison.picture(kind: .transcode, source: PlaybackSourceFacts(width: from.0, height: from.1), sent: sent),
                kind: .transcode)
        }
        XCTAssertEqual(change((3840, 1600), (1920, 800)), "4K → 1080p")
        XCTAssertEqual(change((1920, 800), (1280, 534)), "1080p → 720p")
        XCTAssertEqual(change((2560, 1072), (854, 356)), "1440p → 480p")
        XCTAssertNil(change((1920, 1080), (1920, 800)), "two sizes with one name are no change worth a line")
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
        XCTAssertEqual(CaptionClearance.textStyleRules(visibleFraction: 0.6).count, 1)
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
        // A status that carries no signal data: the tuner reports none.
        let status = LiveTvStatus(state: "active", channel: channel, ownerNodeId: "", encoder: "", outputHeight: 0, signal: nil)
        let source = LiveTvPlaybackInfoSource(channel: channel, programmeTitle: "News", sessionId: "lt-1", status: status,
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

    func testTheSharedReportNeverNamesWhatIsPlaying() {
        for kind in PlaybackSessionKind.allCases {
            var input = snapshot(kind)
            input.title = "Sentinel Programme 7Q\nSentinel Episode 8R"
            let document = PlaybackInfoModel.build(input)
            XCTAssertEqual(document.title, input.title, "\(kind): the panel keeps its title")
            let report = PlaybackInfoModel.report(document)
            for part in ["Sentinel", "7Q", "8R"] { XCTAssertFalse(report.contains(part), "\(kind): \(part)") }
            let lines = report.components(separatedBy: "\n")
            XCTAssertEqual(lines.first, "Playback info", "\(kind)")
            XCTAssertEqual(lines.dropFirst().first, "\(document.state.word) · \(document.method.label)", "\(kind)")
            XCTAssertTrue(report.contains("v-build"), "\(kind): the diagnostics survive")
        }
    }

    func testTheSharedReportLeavesOutADownloadedSubtitlesReleaseName() {
        for kind in PlaybackSessionKind.allCases {
            var input = snapshot(kind)
            input.readings["subtitles"] = PlaybackInfoReading(value: "OpenSubtitles · Sentinel.2019 · 7Q\nGRP", note: "Drawn by this device")
            let document = PlaybackInfoModel.build(input)
            XCTAssertTrue(drawnRows(document).contains { $0.id == "subtitles" && $0.value.contains("Sentinel.2019") },
                          "\(kind): the panel keeps the track's name")
            let report = PlaybackInfoModel.report(document)
            for part in ["Sentinel", "7Q", "GRP"] { XCTAssertFalse(report.contains(part), "\(kind): \(part)") }
            XCTAssertTrue(report.contains("Track: OpenSubtitles\n"), "\(kind)")
        }
    }

    // MARK: Review follow-up (2026-12-13)

    /// One column headed Source, no empty cells, no provenance line.
    private func assertSourceOnly(_ comparison: PlaybackComparison?, _ message: String,
                                  file: StaticString = #filePath, line: UInt = #line) {
        guard let comparison else { return XCTFail("no comparison: \(message)", file: file, line: line) }
        XCTAssertEqual(comparison.provenance, .sourceOnly, message, file: file, line: line)
        XCTAssertTrue(comparison.provenance.singleColumn, message, file: file, line: line)
        XCTAssertEqual(comparison.provenance.columnTitle, "Source", message, file: file, line: line)
        XCTAssertNil(comparison.provenance.line, message, file: file, line: line)
        XCTAssertFalse(comparison.hasSent, message, file: file, line: line)
        XCTAssertTrue(comparison.rows.allSatisfy { $0.source != nil && $0.sent == nil }, message, file: file, line: line)
    }

    func testWithoutASentDescriptionTheComparisonIsTheSourceAlone() throws {
        // Before the first poll, an older server with no sent_stream, and a
        // failed poll with no earlier sample all reach the model as no `sent`.
        for kind in [PlaybackSessionKind.transcode, .directStream, .cachedTranscode, .liveTv] {
            let document = PlaybackInfoModel.build(snapshot(kind))
            assertSourceOnly(document.groups(.picture).compactMap(\.comparison).first, "picture \(kind)")
            assertSourceOnly(document.groups(.audio).compactMap(\.comparison).first, "audio \(kind)")
            let report = PlaybackInfoModel.report(document)
            XCTAssertFalse(report.contains("Planned"), "\(kind)")
            XCTAssertFalse(report.contains(" → —"), "\(kind)")
        }
        // A description that names nothing the page compares is no column.
        let empty = SentStream(session: .init(kind: "hls", id: "s"), video: .init(action: V(value: "encode", basis: .planned)))
        assertSourceOnly(PlaybackComparison.picture(kind: .transcode, source: PlaybackSourceFacts(width: 1920, height: 1080),
                                                    sent: empty), "empty video description")
    }

    func testAudioAfterASoundtrackSwitchIsTheSourceAlone() {
        let wire = SentStream(session: .init(kind: "hls", id: "s"), packaging: V(value: "hls", basis: .planned),
                              video: .init(action: V(value: "copy", basis: .planned)),
                              audio: .init(action: V(value: "encode", basis: .planned), sourceIndex: V(value: 1, basis: .planned),
                                           codec: V(value: "aac", basis: .planned)))
        let accepted = SentStreamKey(kind: "hls", id: "s", audioSourceIndex: 2).accept(wire)
        let document = PlaybackInfoModel.build(snapshot(.transcode, sent: accepted))
        assertSourceOnly(document.groups(.audio).compactMap(\.comparison).first, "another soundtrack")
        XCTAssertNotEqual(document.groups(.picture).compactMap(\.comparison).first?.provenance, .sourceOnly)
    }

    func testACopiedSiblingIsWhatIsSentWithItsObjectAudio() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let source = PlaybackSourceFacts(audioCodec: "truehd", audioChannels: 8, audioBitrateBps: 4_000_000,
                                         audioLanguage: "eng", audioObjects: "truehd_atmos")
        func table(_ audio: String) throws -> PlaybackComparison {
            let wire = #"{"session":{"kind":"hls","id":"s"},"audio":\#(audio)}"#
            let sent = try decoder.decode(SentStream.self, from: Data(wire.utf8))
            let accepted = SentStreamKey(kind: "hls", id: "s", audioSourceIndex: 0).accept(sent)
            return try XCTUnwrap(PlaybackComparison.audio(kind: .directStream, source: source, sent: accepted))
        }
        // The film's own Atmos E-AC-3, sent in place of the selected TrueHD.
        let sibling = try table(#"{"action":{"value":"copy","basis":"planned"},"source_index":{"value":0,"basis":"planned"},"codec":{"value":"eac3","basis":"planned"},"channels":{"value":6,"basis":"planned"},"object_audio":{"value":"eac3_joc","basis":"planned"}}"#)
        XCTAssertFalse(sibling.originalTrack)
        XCTAssertEqual(sibling.row("Codec")?.changed, true)
        XCTAssertEqual(sibling.row("Channels")?.sent, "5.1")
        XCTAssertNil(sibling.row("Bitrate")?.sent, "the TrueHD's bitrate is not the sibling's")
        XCTAssertEqual(sibling.row("Object audio")?.sent, "Dolby Atmos")
        let encode = try table(#"{"action":{"value":"encode","basis":"planned"},"codec":{"value":"eac3","basis":"planned"}}"#)
        XCTAssertEqual(encode.row("Object audio")?.sent, "Not carried")
        XCTAssertTrue(try table(#"{"action":{"value":"copy","basis":"planned"}}"#).originalTrack)
    }

    func testAFailedPollWithNoSampleLeavesTheAdapterWithoutADescription() {
        let controller = PlayerController()
        controller.attachSessionForTesting("s1")
        controller.publishStatusPollForTesting(nil, session: "s1", now: Date())
        let source = PlayerPlaybackInfoSource(controller: controller, title: "T", openedAt: Date())
        XCTAssertNil(source.acceptedSentStream)
        XCTAssertNil(source.snapshot().sent)
    }

    func testADolbyVisionCopyIsNotMarkedChanged() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let summary = try decoder.decode(SourceSummary.self, from: Data(#"{"hdr":"dolby_vision","dv_profile":8}"#.utf8))
        XCTAssertEqual(summary.dvProfile, 8, "the decision's source carries the profile")
        let sent = try decoder.decode(SentStream.self, from: Data(#"{"session":{"kind":"hls","id":"s"},"video":{"action":{"value":"copy","basis":"planned"},"dynamic_range":{"value":"dolby_vision","basis":"planned"},"dolby_vision_profile":{"value":8,"basis":"planned"}}}"#.utf8))
        let known = PlaybackComparison.picture(
            kind: .directStream, source: PlaybackSourceFacts(width: 3840, height: 2160, dynamicRange: "dolby_vision",
                                                             dolbyVisionProfile: summary.dvProfile), sent: sent)
        XCTAssertEqual(known?.row("Range")?.source, "Dolby Vision 8.1")
        XCTAssertEqual(known?.row("Range")?.changed, false)
        let unknown = PlaybackComparison.picture(
            kind: .directStream, source: PlaybackSourceFacts(width: 3840, height: 2160, dynamicRange: "dolby_vision"), sent: sent)
        XCTAssertEqual(unknown?.row("Range")?.sent, "Dolby Vision", "no profile against an unknown one")
        XCTAssertEqual(unknown?.changed, false)
        XCTAssertEqual(PlaybackInfoModel.pictureChange(unknown, kind: .directStream), "Original quality")
    }

    func testOriginalQualityNeedsACopyAndAComparedRow() {
        let source = PlaybackSourceFacts(width: 1920, height: 1080, videoCodec: "hevc")
        // A re-encode at the same size is not the original.
        let encode = SentStream(session: .init(kind: "hls", id: "s"), packaging: V(value: "hls", basis: .planned),
                                video: .init(action: V(value: "encode", basis: .planned), codec: V(value: "hevc", basis: .planned),
                                             width: V(value: 1920, basis: .planned), height: V(value: 1080, basis: .planned)))
        XCTAssertNil(PlaybackInfoModel.pictureChange(PlaybackComparison.picture(kind: .transcode, source: source, sent: encode),
                                                     kind: .transcode))
        // Live TV re-encoding at the same height, the frame unknown on one side.
        let live = SentStream(session: .init(kind: "live_tv", id: "l"), packaging: V(value: "hls", basis: .sampled),
                              video: .init(action: V(value: "encode", basis: .sampled), codec: V(value: "h264", basis: .sampled)))
        XCTAssertNil(PlaybackInfoModel.pictureChange(PlaybackComparison.picture(kind: .liveTv, source: source, sent: live),
                                                     kind: .liveTv))
        let copy = SentStream(session: .init(kind: "hls", id: "s"), packaging: V(value: "hls", basis: .planned),
                              video: .init(action: V(value: "copy", basis: .planned)))
        XCTAssertEqual(PlaybackInfoModel.pictureChange(PlaybackComparison.picture(kind: .directStream, source: source, sent: copy),
                                                       kind: .directStream), "Original quality")
    }

    func testTheSelectedTrackIsNamedNotNumbered() {
        let track = AudioTrack(index: 2, codec: "truehd", channels: 8, language: "eng", title: "Atmos", default: false)
        let name = PlayerPlaybackInfoSource.trackName(track)
        XCTAssertFalse(name.hasPrefix("a"), name)
        XCTAssertTrue(name.contains("Atmos"), name)
        XCTAssertTrue(name.contains("7.1"), name)
    }

    func testDeliveredAudioIsTheServersAndOnlyForItsOwnTrack() {
        let delivered = DeliveredAudio(kind: "copy", codec: "eac3", channels: 6)
        XCTAssertEqual(DeliveredAudio.forSelection(delivered, openedWith: 1, selected: 1), delivered)
        XCTAssertNil(DeliveredAudio.forSelection(delivered, openedWith: 1, selected: 2), "after an in-master switch")
        XCTAssertEqual(DeliveredAudio.forSelection(delivered, openedWith: nil, selected: 2), delivered)
        let document = PlaybackInfoModel.build(snapshot(.transcode))
        XCTAssertFalse(document.groups(.audio).first { $0.id == "audio.player" }?.rows.contains { $0.id == "delivered_audio" } ?? false,
                       "a server value is not under Player")
        XCTAssertEqual(document.groups(.audio).first { $0.id == "audio.server" }?.rows.map(\.id), ["delivered_audio"])
    }

    func testTheSurfaceGroupWaitsForASurfaceEvent() {
        let source = PlayerPlaybackInfoSource(controller: PlayerController(), title: "T", openedAt: Date())
        XCTAssertNil(source.reading("surface_kind"))
        XCTAssertNil(source.reading("surface_class"))
    }

    func testTheWaitingLineIsSpoken() throws {
        var snap = snapshot(.transcode, state: .starting(elapsedSeconds: 3, awaiting: nil))
        snap.readings = [:]
        let document = PlaybackInfoModel.build(snap)
        let waiting = try XCTUnwrap(document.waiting, "a starting session has a waiting line")
        XCTAssertTrue(PlaybackInfoSpeech.methodPhrase(document).contains(waiting))
        let other = PlaybackInfoModel.build(snapshot(.transcode))
        XCTAssertTrue(PlaybackInfoSpeech.methodPhrase(other).hasPrefix("Transcode"))
    }

    func testTheRenditionIsReadFromASplitVariantOnly() {
        let id = String(repeating: "ab", count: 32)
        XCTAssertEqual(SentStreamKey.rendition(fromVariantURI: "https://h/api/v1/hls/s/video/\(id)/index.m3u8?x=1"), id)
        XCTAssertNil(SentStreamKey.rendition(fromVariantURI: "https://h/api/v1/hls/s/video.m3u8"))
        XCTAssertNil(SentStreamKey.rendition(fromVariantURI: "https://h/api/v1/hls/s/audio/\(id)/index.m3u8"))
        XCTAssertNil(SentStreamKey.rendition(fromVariantURI: nil))
        let other = String(repeating: "cd", count: 32)
        let sent = SentStream(session: .init(kind: "hls", id: "s"), rendition: other, packaging: V(value: "hls", basis: .planned))
        XCTAssertNil(SentStreamKey(kind: "hls", id: "s", rendition: id).accept(sent), "another rendition is discarded")
        XCTAssertNotNil(SentStreamKey(kind: "hls", id: "s", rendition: nil).accept(sent), "unknown rendition: not guessed")
    }

    func testThePlayersOwnReadingsReachThePanel() {
        let controller = PlayerController()
        let source = PlayerPlaybackInfoSource(controller: controller, title: "T", openedAt: Date())
        func item() -> AVPlayerItem { AVPlayerItem(url: URL(fileURLWithPath: "/dev/null")) }
        let playing = item()
        controller.player.replaceCurrentItem(with: playing)
        XCTAssertNil(source.reading("finding"))
        controller.pictureLag.attach(playing)
        for index in 0..<2 {
            _ = controller.pictureLag.observe(PictureLagSample(lagMs: 900, framesPerSecond: 24), nowMs: index * 2_000)
        }
        XCTAssertEqual(source.reading("finding")?.value, PictureLagSentence.sentence)
        XCTAssertNil(source.reading("finding")?.note, "no quality menu, so nothing to suggest")
        controller.player.replaceCurrentItem(with: item())
        XCTAssertNil(source.reading("finding"), "gone with the item, before the next reading")
        controller.stop()
    }

    private func behind(_ kind: PlaybackSessionKind, state: PlaybackInfoState = .playing,
                        rungs: [Int] = [1080]) -> PlaybackInfoDocument {
        var value = snapshot(kind, state: state, readings: ["client_loaded", "stalls"])
        value.readings["client_loaded"] = PlaybackInfoReading(value: "28.4 s")
        value.readings["stalls"] = PlaybackInfoReading(value: "0")
        value.readings["finding"] = PictureLagSentence.reading(fallingBehind: true, rungs: rungs, pictureHeight: 2160)
        return PlaybackInfoModel.build(value)
    }

    /// PLAYBACK-INFO-FINDING-AMENDMENT.md §1: a second line on Overview's
    /// health row, and the sentence with its suggestion opening the page.
    func testAPictureThatKeepsFallingBehindIsSaidOnOverviewAndOpensPlaybackHealth() throws {
        for kind in [PlaybackSessionKind.directPlay, .directStream, .transcode, .cachedTranscode] {
            let document = behind(kind)
            let topic = try XCTUnwrap(document.topics.first { $0.page == .health })
            XCTAssertEqual(topic.line, "28.4 s buffered · 0 interruptions")
            XCTAssertEqual(topic.finding, "The picture keeps falling behind during playback")
            XCTAssertNil(topic.symbol, "the first line's glyph still means buffering")
            XCTAssertTrue(topic.spokenPhrase.hasSuffix("0 interruptions, warning, the picture keeps falling behind during playback"),
                          topic.spokenPhrase)
            let first = try XCTUnwrap(document.groups(.health).first)
            XCTAssertEqual(first.lead, PlaybackInfoStatement(text: "The picture keeps falling behind during playback.",
                                                             suggestion: "Try a lower quality."))
            XCTAssertFalse(drawnRows(document).contains { $0.id == "finding" }, "a sentence, not a label and a value")
            XCTAssertTrue(PlaybackInfoModel.report(document).contains(
                "Playback finding: The picture keeps falling behind during playback. (Try a lower quality.)"))
        }
        XCTAssertNil(behind(.transcode, rungs: []).groups(.health).first?.lead?.suggestion)
        for kind in [PlaybackSessionKind.liveTv, .offline] {
            let document = behind(kind)
            XCTAssertNil(document.topics.compactMap(\.finding).first, "\(kind)")
            XCTAssertNil(document.topics.compactMap(\.findingSpace).first, "\(kind)")
            XCTAssertFalse(PlaybackInfoModel.report(document).contains("falling behind"), "\(kind)")
        }
        let buffering = try XCTUnwrap(behind(.transcode, state: .buffering).topics.first { $0.page == .health })
        XCTAssertTrue(buffering.spokenPhrase.hasPrefix("Playback health, warning, buffering, 28.4"), buffering.spokenPhrase)
        XCTAssertTrue(buffering.spokenPhrase.hasSuffix("warning, the picture keeps falling behind during playback"))
    }

    /// The sentence comes and goes while the panel is open. It may not add a
    /// focus stop, and on a television it may not move a row.
    func testTheSentenceAddsNoFocusStopAndTheTelevisionKeepsItsLine() throws {
        var quiet = snapshot(.transcode, readings: ["client_loaded", "stalls"])
        let without = PlaybackInfoModel.build(quiet)
        quiet.readings["finding"] = PictureLagSentence.reading(fallingBehind: true, rungs: [1080], pictureHeight: 2160)
        let with = PlaybackInfoModel.build(quiet)
        XCTAssertEqual(without.topics.map(\.id), with.topics.map(\.id))
        XCTAssertEqual(without.groups(.health).map(\.id), with.groups(.health).map(\.id))
        let topic = try XCTUnwrap(without.topics.first { $0.page == .health })
        XCTAssertNil(topic.finding)
        XCTAssertEqual(topic.findingSpace, "The picture keeps falling behind during playback")

        // A page that is full without the sentence keeps its screens with it.
        for height in stride(from: CGFloat(300), through: 1_000, by: 20) {
            func screens(_ document: PlaybackInfoDocument) -> [[String]] {
                PlaybackInfoPager.screens(document.groups(.health), height: height).map { $0.map(\.id) }
            }
            var full = snapshot(.transcode)
            full.readings["finding"] = nil
            let before = screens(PlaybackInfoModel.build(full))
            full.readings["finding"] = PictureLagSentence.reading(fallingBehind: true, rungs: [1080], pictureHeight: 2160)
            XCTAssertEqual(before, screens(PlaybackInfoModel.build(full)), "\(height)")
        }

        let rows = (0..<8).map { PlaybackInfoRow(id: "r\($0)", label: "R", value: "v") }
        let lead = PlaybackInfoStatement(text: "Sentence.", suggestion: "Suggestion.")
        let group = PlaybackInfoGroup(id: "g", title: "G", lead: lead, rows: rows)
        XCTAssertGreaterThan(PlaybackInfoPager.height(group), PlaybackInfoPager.height(PlaybackInfoGroup(id: "g", title: "G", rows: rows)))
        let split = PlaybackInfoPager.screens([group], height: 400).flatMap { $0 }
        XCTAssertGreaterThan(split.count, 1)
        XCTAssertEqual(split.compactMap(\.lead), [lead], "drawn once, on the first part")
    }

    func testTheTelevisionPagerCountsEveryNoteLine() {
        let one = PlaybackInfoRow(id: "a", label: "A", value: "v", note: "short")
        let three = PlaybackInfoRow(id: "b", label: "B", value: "v", note: "In the file: L1 L2\nApplied by Cinema: L1\nLeft for the display: L2")
        XCTAssertEqual(PlaybackInfoPager.lineCount("short"), 1)
        XCTAssertEqual(PlaybackInfoPager.lineCount("a\nb\nc"), 3)
        XCTAssertEqual(PlaybackInfoPager.lineCount(String(repeating: "x", count: PlaybackInfoPager.lineCharacters + 1)), 2)
        XCTAssertEqual(PlaybackInfoPager.rowHeight(three) - PlaybackInfoPager.rowHeight(one), 2 * PlaybackInfoPager.rowLine)
        // Groups of such rows never overrun a screen.
        let rows = (0..<8).map { PlaybackInfoRow(id: "r\($0)", label: "R", value: "v", note: three.note) }
        let screens = PlaybackInfoPager.screens([PlaybackInfoGroup(id: "g", title: "G", rows: rows)], height: 600)
        for screen in screens {
            XCTAssertLessThanOrEqual(screen.reduce(0) { $0 + PlaybackInfoPager.height($1) }, 600 + PlaybackInfoPager.groupGap)
        }
    }

    func testTelevisionFocusFollowsAGroupThatChanges() {
        XCTAssertEqual(PlaybackInfoPager.refocus("b", previous: ["a", "b", "c"], current: ["a", "b"]), "b")
        XCTAssertEqual(PlaybackInfoPager.refocus("b", previous: ["a", "b", "c"], current: ["a", "c"]), "c",
                       "the group now at its position")
        XCTAssertEqual(PlaybackInfoPager.refocus("c", previous: ["a", "b", "c"], current: ["a"]), "a", "else the last")
        XCTAssertEqual(PlaybackInfoPager.refocus("g", previous: ["g"], current: ["g.part0", "g.part1"]), "g.part0",
                       "a group split again")
        XCTAssertNil(PlaybackInfoPager.refocus("a", previous: ["a"], current: []))
    }

    func testStartingEndsAtTheFirstOutputAndNeverReturns() {
        var fact = PlaybackFirstOutputFact()
        fact.observe(positionMs: 0, playing: false, frameReady: false, localFrameExpected: true)
        XCTAssertFalse(fact.presented)
        fact.observe(positionMs: 0, playing: true, frameReady: true, localFrameExpected: true)
        XCTAssertTrue(fact.presented)
        // Nothing later (a seek, a frame not ready during a reopen) undoes it.
        fact.observe(positionMs: 600_000, playing: false, frameReady: false, localFrameExpected: true)
        XCTAssertTrue(fact.presented)
        // Without a local picture (audio only, AirPlay) playing progress counts, a seek's jump does not.
        var remote = PlaybackFirstOutputFact()
        remote.observe(positionMs: 0, playing: true, frameReady: false, localFrameExpected: false)
        remote.observe(positionMs: 60_000, playing: true, frameReady: false, localFrameExpected: false)
        XCTAssertFalse(remote.presented, "a jump is a seek, not progress")
        remote.observe(positionMs: 60_300, playing: true, frameReady: false, localFrameExpected: false)
        XCTAssertTrue(remote.presented)
        // A local picture expected: progress alone is not a presented frame.
        var local = PlaybackFirstOutputFact()
        local.observe(positionMs: 0, playing: true, frameReady: false, localFrameExpected: true)
        local.observe(positionMs: 500, playing: true, frameReady: false, localFrameExpected: true)
        XCTAssertFalse(local.presented)

        // Through the adapter: Starting reads the fact, not the TTFF metric.
        let controller = PlayerController()
        let source = PlayerPlaybackInfoSource(controller: controller, title: "T", openedAt: Date())
        XCTAssertTrue(source.state.isStarting)
        controller.observeFirstOutputForTesting(positionMs: 0, playing: true, frameReady: true, localFrameExpected: true)
        XCTAssertNil(controller.lastTTFFMs, "no TTFF was measured")
        XCTAssertFalse(source.state.isStarting)
    }

    func testTheOverviewAudioNeverReadsTheSourceAsSent() {
        // A transcode with no Sent audio: TrueHD 7.1 in the source, AAC delivered.
        let source = PlaybackSourceFacts(width: 1920, height: 1080, audioCodec: "truehd", audioChannels: 8)
        func line(_ ids: [String], kind: PlaybackSessionKind = .transcode, sent: SentStream? = nil) -> String? {
            var snap = snapshot(kind, readings: ids, source: source, sent: sent)
            if ids.contains("delivered_audio") { snap.readings["delivered_audio"] = PlaybackInfoReading(value: "Encode · AAC · 2 ch") }
            if ids.contains("decode_audio") { snap.readings["decode_audio"] = PlaybackInfoReading(value: "English · AAC · Stereo") }
            let document = PlaybackInfoModel.build(snap)
            return document.topics.first { $0.title == "Audio" }?.line
        }
        XCTAssertNil(line([]), "no reading of what is sent: no line, never the source")
        XCTAssertEqual(line(["delivered_audio", "decode_audio"]), "Encode · AAC · 2 ch", "the delivery comes first")
        XCTAssertEqual(line(["decode_audio"]), "English · AAC · Stereo", "then what the player chose")
        XCTAssertFalse(line(["decode_audio"])?.contains("TrueHD") ?? false)
        XCTAssertTrue(line([], kind: .directPlay)?.contains("TrueHD") ?? false, "a file sent unchanged sends its source")
        let document = PlaybackInfoModel.build(snapshot(.transcode, readings: [], source: source))
        XCTAssertFalse(document.strip.contains { $0.id == "audio" }, "nor in the strip")
    }

    func testAnUnreportedAVOffsetIsNoRow() {
        XCTAssertNil(PlayerPlaybackInfoSource.avOffsetReading(applied: nil, declared: nil))
        XCTAssertNil(PlayerPlaybackInfoSource.avOffsetReading(applied: nil, declared: 40), "never a zero for unknown")
        XCTAssertEqual(PlayerPlaybackInfoSource.avOffsetReading(applied: 0, declared: 40)?.value, "0 ms")
        XCTAssertEqual(PlayerPlaybackInfoSource.avOffsetReading(applied: 0, declared: 40)?.note, "Container declared 40 ms")
    }

    func testTelevisionPagingKeepsTheGroupItChose() {
        let screens = [["a", "b", "c"], ["d", "e"], ["f"]]
        // Down from the last group of screen 0: the first group of screen 1.
        let down = try? XCTUnwrap(PlaybackInfoPager.vertical(down: true, screen: 0, screens: screens, focused: "c"))
        XCTAssertEqual(down?.screen, 1)
        XCTAssertEqual(down?.target, "d")
        // The new screen's id-list change, with focus still on "c", leaves it.
        XCTAssertNil(PlaybackInfoPager.retarget(down?.target, previous: screens[0], current: screens[1]))
        // Up from the first group of screen 2: the last group of screen 1.
        let up = PlaybackInfoPager.vertical(down: false, screen: 2, screens: screens, focused: "f")
        XCTAssertEqual(up?.screen, 1)
        XCTAssertEqual(up?.target, "e", "the last group, not the one at the old index")
        XCTAssertNil(PlaybackInfoPager.retarget(up?.target, previous: screens[2], current: screens[1]))
        // Up from the first group of screen 1 lands on the last of screen 0.
        XCTAssertEqual(PlaybackInfoPager.vertical(down: false, screen: 1, screens: screens, focused: "d")?.target, "c")
        // Within a screen, and at both ends.
        XCTAssertEqual(PlaybackInfoPager.vertical(down: true, screen: 0, screens: screens, focused: "a")?.target, "b")
        XCTAssertNil(PlaybackInfoPager.vertical(down: true, screen: 2, screens: screens, focused: "f"))
        XCTAssertNil(PlaybackInfoPager.vertical(down: false, screen: 0, screens: screens, focused: "a"))
        // A group that really went away still moves focus.
        XCTAssertEqual(PlaybackInfoPager.retarget("b", previous: ["a", "b", "c"], current: ["a", "c"]), "c")
    }

    func testALostOverviewRowHandsFocusToTheNearestRow() {
        let rows = ["picture", "audio", "audio.Subtitles", "health", "diagnostics"]
        // The next row, then the previous one: never the first row.
        XCTAssertEqual(PlaybackInfoPager.rowFocus("audio.Subtitles", previous: rows,
                                                  current: ["picture", "audio", "health", "diagnostics"]), "health")
        XCTAssertEqual(PlaybackInfoPager.rowFocus("diagnostics", previous: ["picture", "audio", "diagnostics"],
                                                  current: ["picture", "audio"]), "audio")
        // The same answer the topic page gives a lost group.
        XCTAssertEqual(PlaybackInfoPager.rowFocus("audio", previous: rows, current: ["picture", "health"]),
                       PlaybackInfoPager.retarget("audio", previous: rows, current: ["picture", "health"]))
        // A row still there, the Stats strip row and no focus stay put.
        XCTAssertNil(PlaybackInfoPager.rowFocus("health", previous: rows, current: ["health", "diagnostics"]))
        XCTAssertNil(PlaybackInfoPager.rowFocus("strip", previous: rows, current: ["diagnostics"]))
        XCTAssertNil(PlaybackInfoPager.rowFocus(nil, previous: rows, current: ["diagnostics"]))
    }

    func testLeftFromTheFirstTopicReturnsToTheRowOfThePageItLeaves() {
        let topics = [PlaybackInfoTopic(page: .picture, title: "Player picture"),
                      PlaybackInfoTopic(page: .audio, title: "Audio"),
                      PlaybackInfoTopic(page: .audio, title: "Subtitles", group: "Subtitles"),
                      PlaybackInfoTopic(page: .diagnostics, title: "Diagnostics")]
        // Opened Audio, stepped Right and back Left to Picture, then Left:
        // the Picture row, not the Audio row first opened.
        XCTAssertEqual(PlaybackInfoPager.returnRow(leaving: .picture, opened: "audio", topics: topics), "picture")
        // The row opened is kept when it belongs to the page being left.
        XCTAssertEqual(PlaybackInfoPager.returnRow(leaving: .audio, opened: "audio.Subtitles", topics: topics),
                       "audio.Subtitles")
        XCTAssertEqual(PlaybackInfoPager.returnRow(leaving: .audio, opened: "diagnostics", topics: topics), "audio")
        // A page with no row of its own keeps the row opened.
        XCTAssertEqual(PlaybackInfoPager.returnRow(leaving: .health, opened: "audio", topics: topics), "audio")
    }

    private func sessionStatus(_ json: String) throws -> PlaybackSessionStatus {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(PlaybackSessionStatus.self, from: Data(json.utf8))
    }

    func testOnlyAnAdmittedFinishedWholeFileEncodeIsCached() throws {
        let finished = try sessionStatus(#"{"id":"s1","producer_state":"complete","admitted":true}"#)
        XCTAssertEqual(finished.admitted, true, "the VOD arm's admitted is read")
        var decisions = CachedTranscodeDecisions()
        decisions.answered(session: "s1", status: finished)
        XCTAssertTrue(decisions.isCached(session: "s1", isVOD: true))
        XCTAssertFalse(decisions.isCached(session: "s1", isVOD: false), "only a whole-file encode is cached")
        for (session, json) in [("s2", #"{"id":"s2","producer_state":"complete"}"#),
                                ("s3", #"{"id":"s3","producer_state":"complete","admitted":false}"#),
                                ("s4", #"{"id":"s4","producer_state":"running","admitted":true}"#)] {
            decisions.answered(session: session, status: try sessionStatus(json))
            XCTAssertFalse(decisions.isCached(session: session, isVOD: true), json)
        }
    }

    func testAVodSessionReadsAsATranscodeUntilItsFirstAnswer() {
        let decisions = CachedTranscodeDecisions()
        XCTAssertFalse(decisions.isCached(session: "s1", isVOD: true))
        XCTAssertFalse(decisions.isCached(session: nil, isVOD: true))
        // The badge and the panel's method say so too.
        let label = PlayerController.onlinePlaybackMethodLabel(
            selectedHeight: nil, subtitleBurned: false, fallbackMode: "transcode",
            cachedTranscode: decisions.isCached(session: "s1", isVOD: true), pgsOverlay: false,
            activeCandidateId: nil, candidates: nil, sessionHeight: nil, isDirectPlayback: false)
        XCTAssertEqual(label, "Transcode")
        XCTAssertNil(MarqueePlaybackMethod.classify(label).reason)
    }

    func testATranscodeThatFinishesWhileItPlaysIsNotRelabelledAsACachedOne() throws {
        var decisions = CachedTranscodeDecisions()
        decisions.answered(session: "s1", status: try sessionStatus(#"{"id":"s1","producer_state":"running","admitted":true}"#))
        decisions.answered(session: "s1", status: try sessionStatus(#"{"id":"s1","producer_state":"complete","admitted":true}"#))
        XCTAssertFalse(decisions.isCached(session: "s1", isVOD: true))
    }

    func testAPreviousSessionsAnswerNeverDecidesTheKind() throws {
        var decisions = CachedTranscodeDecisions()
        decisions.answered(session: "old", status: try sessionStatus(#"{"id":"old","producer_state":"complete","admitted":true}"#))
        XCTAssertTrue(decisions.isCached(session: "old", isVOD: true))
        // A new session has no answer of its own yet: a transcode.
        XCTAssertFalse(decisions.isCached(session: "new", isVOD: true))
        decisions.answered(session: "new", status: try sessionStatus(#"{"id":"new","producer_state":"running","admitted":true}"#))
        // Rolled back: the earlier session keeps the decision its own first answer made.
        XCTAssertTrue(decisions.isCached(session: "old", isVOD: true))
        XCTAssertFalse(decisions.isCached(session: "new", isVOD: true))
    }

    func testATranscodeStillEncodingOffersItsProductionRows() {
        // What a still-encoding session gains by reading as a transcode: rows
        // that apply to a transcode and not to a cached one.
        let transcode = Set(PlaybackInfoModel.offered(.transcode).map(\.id))
        let cached = Set(PlaybackInfoModel.offered(.cachedTranscode).map(\.id))
        XCTAssertFalse(transcode.subtracting(cached).isEmpty)
    }

    func testAPageChangeEndsOnItsFirstGroupInEitherOrder() {
        let old = ["p.1", "p.2", "p.3"]
        let groups = [PlaybackInfoGroup(id: "q.1", title: "One", rows: []), PlaybackInfoGroup(id: "q.2", title: "Two", rows: [])]
        let new = groups.map(\.id)
        let first = PlaybackInfoPager.firstFocus(groups, preferring: nil)
        // Page handler first, then the id-list change: the id change leaves it.
        XCTAssertEqual(first, "q.1")
        XCTAssertNil(PlaybackInfoPager.retarget(first, previous: old, current: new))
        // Id-list change first (focus still on the old page), then the page
        // handler, which runs last and wins.
        XCTAssertNotNil(PlaybackInfoPager.retarget("p.3", previous: old, current: new))
        XCTAssertEqual(PlaybackInfoPager.firstFocus(groups, preferring: nil), "q.1")
        XCTAssertEqual(PlaybackInfoPager.firstFocus(groups, preferring: "Two"), "q.2", "the topic's own group")
    }

    func testTheStripPinClearsWithTheFile() throws {
        // View state (`@State stripPinned` in PlayerView): no model or
        // controller holds it, so the handler itself is checked.
        let tests = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        let source = try String(contentsOf: tests.appendingPathComponent("../Sources/PlayerView.swift").standardizedFileURL,
                                encoding: .utf8)
        let handler = try XCTUnwrap(source.range(of: ".onChange(of: fileId) { _, _ in"))
        let body = source[handler.upperBound...].prefix(400)
        let end = try XCTUnwrap(body.range(of: "\n        }"))
        XCTAssertTrue(body[..<end.lowerBound].contains("stripPinned = false"))
        XCTAssertTrue(source.contains("        showStats = false\n        stripPinned = false"), "and at teardown")
    }

    func testClosingThePanelClearsCaptionRulesWithAnEmptyList() {
        // Nil reaches MediaToolbox as a NULL array and crashes the app when
        // the panel closes; an empty list clears the override safely.
        let rules: [AVTextStyleRule]? = CaptionClearance.textStyleRules(visibleFraction: 1)
        XCTAssertNotNil(rules)
        XCTAssertEqual(rules?.isEmpty, true)
        XCTAssertEqual(CaptionClearance.textStyleRules(visibleFraction: 2).isEmpty, true)
    }
}

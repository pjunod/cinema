import AVFoundation
import XCTest
@testable import plurx

/// A player whose clock the test moves. A seek lands at once.
private final class SharedReplayPlayer: AVPlayer {
    var positionMs = 0
    var seeks: [Int] = []
    private var attached: AVPlayerItem?
    private var observedRate: Float = 0
    private var tick: (@Sendable (CMTime) -> Void)?
    override var isExternalPlaybackActive: Bool { false }
    override var currentItem: AVPlayerItem? { attached }
    override func replaceCurrentItem(with item: AVPlayerItem?) { attached = item }
    override var rate: Float { get { observedRate } set { observedRate = newValue } }
    override var timeControlStatus: AVPlayer.TimeControlStatus { observedRate == 0 ? .paused : .playing }
    override func currentTime() -> CMTime { CMTime(value: CMTimeValue(positionMs), timescale: 1000) }
    override func play() { observedRate = 1 }
    override func pause() { observedRate = 0 }
    override func seek(to time: CMTime, toleranceBefore: CMTime, toleranceAfter: CMTime,
                      completionHandler: @escaping @Sendable (Bool) -> Void) {
        positionMs = Int((time.seconds * 1000).rounded())
        seeks.append(positionMs)
        completionHandler(true)
    }
    override func addPeriodicTimeObserver(
        forInterval interval: CMTime, queue: DispatchQueue?, using block: @escaping @Sendable (CMTime) -> Void
    ) -> Any { tick = block; return NSObject() }
    override func removeTimeObserver(_ observer: Any) { tick = nil }
    /// One tick of the controller's own clock observer.
    func sample() { tick?(currentTime()) }
}

/// B, answering from the request it is sent.
private final class SharedReplayHTTP: URLProtocol {
    @MainActor static var respond: ((URLRequest) async throws -> (Int, Data))?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        Task { @MainActor in await answer() }
    }
    @MainActor private func answer() async {
        do {
            let (status, body) = try await Self.respond?(request) ?? (404, Data())
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: [:])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body); client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

/// "What was that?" on another server's title: what it decides from the plan,
/// and the replay through the shared controller's own seek and change paths.
@MainActor
final class SubtitleReplaySharedPlayerTests: XCTestCase {
    private let reference = SharedPlaybackReference(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
                                                    catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "7", itemId: "12")
    private let generation = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
    private var fileBase: String { "/api/v1/shared/imports/\(reference.importId)/files/" + String(repeating: "L", count: 236) }
    private var configuration: URLSessionConfiguration {
        let value = URLSessionConfiguration.ephemeral; value.protocolClasses = [SharedReplayHTTP.self]; return value
    }
    override func setUp() async throws { Session.shared.setCredentials(origin: "https://b.test", token: "shared-replay-bearer") }
    override func tearDown() async throws { SharedReplayHTTP.respond = nil; Session.shared.setCredentials(origin: "", token: nil) }

    // MARK: What the plan says

    private func track(_ index: Int, _ language: String, forced: Bool = false, native: Bool = true, title: String? = nil) -> [String: Any] {
        var value: [String: Any] = ["index": index, "codec": native ? "subrip" : "hdmv_pgs_subtitle", "language": language,
                                    "default": false, "forced": forced, "text": native, "native": native]
        if let title { value["title"] = title }
        return value
    }

    private var standardTracks: [[String: Any]] {
        [track(3, "eng"), track(4, "fre"), track(5, "eng", native: false), track(6, "eng", title: "English (Forced)")]
    }

    private func binding() throws -> [String: Any] {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        return ["item": try JSONSerialization.jsonObject(with: encoder.encode(reference)), "file_id": "5",
                "revision": String(repeating: "a", count: 64), "lifecycle_generation": 3]
    }

    private func decisionData(video: Bool = false) throws -> Data {
        var source = ["container": "mkv", "hdr": "sdr"]
        if video { source["video_codec"] = "hevc" }
        return try JSONSerialization.data(withJSONObject: [
            "file_id": "5", "reference": try binding(), "method": "remux", "play_url": fileBase + "/hls/sessions",
            "delivery": ["mode": "remux", "sessions_url": fileBase + "/hls/sessions"], "source": source,
            "audio": [["index": 1, "codec": "aac", "language": "fre", "default": true]],
            "subtitles": standardTracks, "delivered_dynamic_range": "sdr"] as [String: Any])
    }

    private func context() async throws -> PlaybackFileContext {
        let detail = try JSONSerialization.data(withJSONObject: ["lifecycle_generation": 3, "files": [
            ["file_id": "5", "revision": String(repeating: "a", count: 64), "file_base": fileBase, "reference": try binding()]]])
        SharedReplayHTTP.respond = { _ in (200, detail) }
        return try await PlaybackFileContext.authenticatedDetail(reference: reference, fileId: "5", testTransport: URLSession(configuration: configuration))
    }

    private func plan(subtitle: Int? = nil) async throws -> SharedPlaybackPlan {
        let context = try await context()
        let subject = SharedPlaybackSubject(context: context, title: "The Long Tide", resumeMs: 0, watchSequence: 0)
        return try SharedPlaybackPlan.make(subject: subject, decision: try SharedDecision.decode(try decisionData()),
                                           caps: Caps.snapshot(displayPeak: .auto).document, quality: .auto,
                                           audioIndex: 1, subtitleIndex: subtitle)
    }

    func testOnlyADialogueTrackCountsAsSubtitlesOn() async throws {
        let off = try await plan()
        let tracks = off.decision.presentation.subtitles ?? []
        XCTAssertFalse(SharedSubtitleReplay.showsDialogue(nil, in: tracks))
        XCTAssertTrue(SharedSubtitleReplay.showsDialogue(3, in: tracks))
        XCTAssertFalse(SharedSubtitleReplay.showsDialogue(6, in: tracks), "forced by its title alone")
        XCTAssertNil(SharedSubtitleReplay.selected(off))
        let on = try await plan(subtitle: 4)
        XCTAssertEqual(SharedSubtitleReplay.selected(on), 4)
        let burned = try await plan(subtitle: 5)
        XCTAssertNil(burned.rawSubtitleIndex)
        XCTAssertEqual(SharedSubtitleReplay.selected(burned), 5, "a burned one is on the picture too")
    }

    func testThePickIsFromTheOfferedTracksByTheViewersLanguageThenTheSoundtracks() async throws {
        let plan = try await plan()
        XCTAssertEqual(SharedSubtitleReplay.tracks(plan.decision.presentation.subtitles ?? []).map(\.index), [3, 4, 6])
        XCTAssertEqual(SharedSubtitleReplay.candidate(plan, preferredLanguage: "eng"), 3, "not the forced or the picture one")
        XCTAssertEqual(SharedSubtitleReplay.candidate(plan, preferredLanguage: "off"), 4, "the soundtrack is French")
        XCTAssertEqual(SharedSubtitleReplay.candidate(plan, preferredLanguage: nil), 4)
    }

    func testTheOldTrackIsAskedForFirstAndOffIsTheFallback() {
        XCTAssertEqual(SharedSubtitleReplay.restores(to: nil), [nil])
        XCTAssertEqual(SharedSubtitleReplay.restores(to: 6), [6, nil])
    }

    // MARK: Through the controller

    @MainActor
    private final class Server {
        var sessions = 0
        /// Sessions opened since the title started playing.
        var reopened: Int { sessions - 1 }
        /// A revoked session ends playback. An unsupported subtitle change leaves it running.
        var refusesSeek = false
        var refusesChange = false
        var holdOff = false
        var beforeStart: (() async -> Void)?
        var demand: [String: String] = [:]
        var beforeEnd: (() async -> Void)?
        var firstReport: [String: (position: Int, subtitle: String)] = [:]
        var starts: [(ms: Int, subtitle: Int?)] = []
        var inFlight = 0
        var ended: [String] = []
    }

    private struct Playing {
        let controller: SharedPlayerController
        let player: SharedReplayPlayer
        let server: Server
    }

    private nonisolated static func body(_ request: URLRequest) -> [String: Any] {
        var data = request.httpBody ?? Data()
        if data.isEmpty, let stream = request.httpBodyStream {
            stream.open(); defer { stream.close() }
            var buffer = [UInt8](repeating: 0, count: 4096)
            while true { let count = stream.read(&buffer, maxLength: buffer.count); if count <= 0 { break }; data.append(contentsOf: buffer.prefix(count)) }
        }
        return (try? JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    private func startData(_ number: Int, boundedStartMs: Int? = nil) throws -> Data {
        let id = "aaaaaaaa-aaaa-4aaa-8aaa-" + String(format: "%012d", number)
        var reply: [String: Any] = ["session_id": id, "playlist_url": "/api/v1/hls/\(id)/master.m3u8", "vod": boundedStartMs == nil,
            "start_seconds": Double(boundedStartMs ?? 0) / 1000, "duration_ms": 1_200_000, "control": ["protocol": "plurx-playback-control-v1", "url": "/api/v1/hls/\(id)/control",
            "generation": generation, "control_epoch": 4, "next_exchange_ms": 5_000, "lease_timeout_ms": 300_000]]
        if let boundedStartMs { reply["media_origin_ms"] = boundedStartMs - 1_000 }
        return try JSONSerialization.data(withJSONObject: reply)
    }

    /// A shared title playing ten minutes in.
    private func playing(subtitle: Int? = nil, video: Bool = false, bounded: Bool = false) async throws -> Playing {
        let plan = try await plan(subtitle: subtitle)
        let server = Server()
        let decision = try decisionData(video: video)
        let initial = try startData(1)
        let generation = generation
        SharedReplayHTTP.respond = { request in
            let path = request.url?.path ?? ""
            if path.hasSuffix("/control") {
                let sent = Self.body(request)
                let selection = (try? JSONSerialization.data(withJSONObject: sent["selection"] ?? [:])) ?? Data()
                let asksForSubtitles = String(decoding: selection, as: UTF8.self).contains("native")
                    && (sent["intent"] == nil || sent["intent"] is NSNull)
                server.demand[path] = sent["demand"] as? String
                if server.firstReport[path] == nil, let position = sent["position_ms"] as? Int,
                   let selection = sent["selection"] as? [String: Any], let subtitle = selection["subtitle"] as? [String: Any],
                   let mode = subtitle["mode"] as? String {
                    server.firstReport[path] = (position, mode)
                }
                if server.holdOff && !asksForSubtitles {
                    return (503, Data(#"{"code":"sharing_source_reconnecting","retry_after_ms":5000}"#.utf8))
                }
                if server.refusesSeek { return (403, Data("{}".utf8)) }
                if server.refusesChange && asksForSubtitles {
                    return (422, Data(#"{"code":"shared_control_unsupported"}"#.utf8))
                }
                return (200, try JSONSerialization.data(withJSONObject: [
                    "protocol": "plurx-playback-control-v1", "generation": generation, "control_epoch": 4,
                    "accepted_sequence": sent["sequence"] ?? 0, "server_time_unix_ms": 1,
                    "delivery": ["presentation": "vod", "preparation": "none"], "action": ["type": "none"],
                    "effective_selection": ["quality_auto": false, "height": 0, "audio_offset_ms": 0, "codec": "source"]]))
            }
            if path.hasSuffix("/hls/sessions") {
                let body = Self.body(request)
                let ms = Int(((body["start"] as? Double ?? 0) * 1000).rounded())
                server.starts.append((ms, body["subtitle"] as? Int))
                server.sessions += 1
                let number = server.sessions
                server.inFlight += 1
                XCTAssertEqual(server.inFlight, 1, "only one Start may own the replacement")
                defer { server.inFlight -= 1 }
                await server.beforeStart?()
                return (200, try self.startData(number, boundedStartMs: bounded && number > 1 ? ms : nil))
            }
            if path.hasSuffix("/decision") { return (200, decision) }
            if request.httpMethod == "DELETE" {
                await server.beforeEnd?()
                server.ended.append(path)
                return (204, Data())
            }
            return (200, initial)
        }
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let started = try await client.start(context: plan.subject.context, request: plan.request)
        let player = SharedReplayPlayer()
        let controller = SharedPlayerController(testConfiguration: configuration, player: player)
        try controller.seedCaptionPlaybackForTesting(plan: plan, playback: started, client: client,
                                                     item: AVPlayerItem(asset: AVMutableComposition()))
        await controller.control(.play)
        player.positionMs = 600_000
        return Playing(controller: controller, player: player, server: server)
    }

    private func until(_ what: String, file: StaticString = #filePath, line: UInt = #line, _ condition: () -> Bool) async throws {
        for _ in 0..<2_000 {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("never happened: \(what)", file: file, line: line)
        throw CancellationError()
    }

    private func settle() async throws { try await Task.sleep(for: .milliseconds(300)) }

    private func replay(_ playing: Playing, choosingSubtitles: Bool = false) -> Bool {
        playing.controller.startSubtitleReplay(positionMs: playing.player.positionMs, preferredLanguage: "eng",
                                               choosingSubtitles: choosingSubtitles)
    }

    private func play(_ playing: Playing, to ms: Int) {
        playing.player.positionMs = ms
        playing.player.sample()
    }

    private func subtitle(_ playing: Playing) -> Int? { playing.controller.plan.flatMap(SharedSubtitleReplay.selected) }

    func testAReplayTurnsATrackOnAndOffAgainWhereTheViewerWas() async throws {
        let shared = try await playing()
        XCTAssertTrue(replay(shared))
        try await until("the track is on") { subtitle(shared) == 3 && !shared.controller.busy }
        XCTAssertEqual(shared.player.seeks.first, 570_000)
        XCTAssertEqual(shared.controller.subtitleReplay.pillLabel, SubtitleReplayRules.temporaryPillLabel)
        XCTAssertNil(shared.controller.subtitleReplaySeekMs)
        play(shared, to: 599_000)
        try await settle()
        XCTAssertEqual(subtitle(shared), 3, "not yet back")
        play(shared, to: 600_000)
        try await until("the track is off") { subtitle(shared) == nil && !shared.controller.busy }
        XCTAssertFalse(shared.controller.subtitleReplay.isActive)
        await shared.controller.stop()
    }

    func testRecoveryReturnsTheBorrowedTrackAfterInterruptingOff() async throws {
        try await interruptOff(keepTrack: false)
    }

    func testRecoveryKeepsTheViewersNewSubtitleChoice() async throws {
        try await interruptOff(keepTrack: true)
    }

    private func interruptOff(keepTrack: Bool) async throws {
        let shared = try await playing()
        XCTAssertTrue(replay(shared))
        try await until("borrowed") { subtitle(shared) == 3 && !shared.controller.busy }
        let incumbent = try XCTUnwrap(shared.player.currentItem)
        shared.server.holdOff = true
        play(shared, to: 600_000)
        try await until("Off awaits a retry") { shared.controller.reconnecting && shared.controller.busy }
        shared.server.holdOff = false
        if keepTrack {
            // During recovery the viewer explicitly chooses the borrowed track.
            shared.server.beforeStart = { [controller = shared.controller] in controller.viewerChoseSubtitles() }
        }
        NotificationCenter.default.post(name: .AVPlayerItemFailedToPlayToEndTime, object: incumbent)
        try await until("recovered") { shared.player.currentItem !== incumbent && !shared.controller.busy }
        await shared.controller.waitForReplayWorkForTesting()
        XCTAssertEqual(subtitle(shared), keepTrack ? 3 : nil)
        XCTAssertFalse(shared.controller.subtitleReplay.isActive)
        XCTAssertTrue(shared.controller.playing)
        await shared.controller.stop()
    }

    func testReplayFallbackPreservesPauseOnTheReplacement() async throws {
        let shared = try await playing(video: true)
        XCTAssertTrue(replay(shared))
        try await until("borrowed") { subtitle(shared) == 3 && !shared.controller.busy }
        let incumbent = try XCTUnwrap(shared.player.currentItem)
        shared.server.beforeStart = { [controller = shared.controller] in
            XCTAssertTrue(controller.preparing)
            await controller.control(.pause)
            XCTAssertFalse(controller.playing)
            XCTAssertEqual(controller.player.rate, 0)
        }
        play(shared, to: 600_000)
        try await until("fallback attached") { shared.player.currentItem !== incumbent && !shared.controller.busy }
        let path = try XCTUnwrap(shared.controller.playback?.context.sessionId)
        let route = "/api/v1/hls/\(path)/control"
        try await until("successor reported demand") { shared.server.demand[route] != nil }
        XCTAssertEqual(shared.server.demand[route], "hold")
        XCTAssertFalse(shared.controller.playing)
        XCTAssertEqual(shared.player.rate, 0)
        XCTAssertNil(subtitle(shared))
        await shared.controller.stop()
    }

    func testReplayFallbackKeepsTheLatestLocalSeekAndReportsOff() async throws {
        try await seekDuringReplayRestore(bounded: false)
    }

    func testReplayFallbackSerializesOutOfRangeSeeksWithOff() async throws {
        try await seekDuringReplayRestore(bounded: true)
    }

    func testReplayFallbackHonorsSeekDuringObsoleteRangeRelease() async throws {
        try await seekDuringReplayRestore(bounded: true, seekDuringRelease: true)
    }

    private func seekDuringReplayRestore(bounded: Bool, seekDuringRelease: Bool = false) async throws {
        let shared = try await playing(video: true, bounded: bounded)
        let controller = shared.controller, server = shared.server
        XCTAssertTrue(replay(shared))
        try await until("borrowed") { subtitle(shared) == 3 && !controller.busy }
        let incumbent = try XCTUnwrap(shared.player.currentItem)
        server.beforeStart = {
            // Hold the Off Start while newer transport intents reach the incumbent.
            server.beforeStart = nil
            XCTAssertTrue(controller.preparing)
            await controller.control(.seek(targetMs: 660_000))
            await controller.control(.seek(targetMs: 720_000))
            XCTAssertTrue(shared.player.currentItem === incumbent)
            if !bounded { XCTAssertEqual(controller.currentPositionMs(), 720_000) }
        }
        if seekDuringRelease {
            server.beforeEnd = {
                server.beforeEnd = nil
                await controller.control(.seek(targetMs: 450_000))
            }
        }
        // The bounded item's clock starts one second before the borrowed track at 570s.
        play(shared, to: bounded ? 31_000 : 600_000)
        try await until("fallback settled") { shared.player.currentItem !== incumbent && !controller.busy }
        await controller.waitForReplayWorkForTesting()
        let id = try XCTUnwrap(controller.playback?.sessionId)
        let route = "/api/v1/hls/\(id)/control"
        try await until("replacement reported") { server.firstReport[route] != nil }
        let target = seekDuringRelease ? 450_000 : 720_000
        XCTAssertEqual(controller.currentPositionMs(), target)
        XCTAssertEqual(server.firstReport[route]?.position, target)
        XCTAssertEqual(server.firstReport[route]?.subtitle, "off")
        XCTAssertNil(subtitle(shared))
        XCTAssertFalse(controller.subtitleReplay.isActive)
        XCTAssertEqual(server.starts.dropFirst(2).map { $0.ms }, bounded ? [600_000, target] : [600_000])
        XCTAssertTrue(server.starts.dropFirst(2).allSatisfy { $0.subtitle == nil })
        if bounded {
            let obsolete = "/api/v1/hls/aaaaaaaa-aaaa-4aaa-8aaa-000000000003"
            XCTAssertEqual(server.ended.filter { $0 == obsolete }.count, 1)
            XCTAssertNil(server.firstReport[obsolete + "/control"])
        }
        await controller.stop()
    }

    func testAutomaticStepDownSurvivesPreparedReplayAndReturn() async throws {
        let shared = try await playing()
        let controller = shared.controller
        func commit(_ change: SharedDirectedChange, automatic: Bool = false) throws {
            let plan = try XCTUnwrap(controller.plan)
            guard case .hls(let previous)? = controller.playback else { return XCTFail("expected HLS") }
            let id = UUID().uuidString.lowercased()
            let control: [String: Any] = ["protocol": "plurx-playback-control-v1", "url": "/api/v1/hls/\(id)/control",
                "generation": generation, "control_epoch": 4, "next_exchange_ms": 5_000, "lease_timeout_ms": 300_000]
            let action = ControlAction(type: "prepare", actionId: UUID().uuidString.lowercased(), sessionId: id,
                playlistUrl: "/api/v1/hls/\(id)/master.m3u8", mediaOriginMs: 0,
                effectiveSelection: EffectiveSelection(qualityAuto: false, height: 720, audioTrack: 1, audioOffsetMs: 0, codec: "server_selected"))
            let offer = try SharedPreparedOffer.decode(action, raw: JSONSerialization.data(withJSONObject: ["action": ["control": control]]),
                                                       predecessor: XCTUnwrap(previous.context.sessionId))
            let next = try plan.adopting(offer, change: change, predecessor: previous, positionMs: shared.player.positionMs)
            controller.adoptForTesting(next, automatic: automatic)
            XCTAssertEqual(controller.plan?.rawQuality, .p720)
        }
        func pressure() -> PlaybackQuality? {
            controller.automaticStepDown(height: 720, streamBps: 4_000_000, peakBps: 6_000_000, downloadBps: 2_000_000,
                                         runwayMs: 5_000, ladder: [QualityRung(height: 480, totalKbps: 1_500, peakKbps: 2_000)])
        }
        XCTAssertEqual(controller.plan?.rawQuality, .auto)
        try commit(SharedDirectedChange(quality: .p720), automatic: true)
        XCTAssertEqual(pressure(), .p480)
        try commit(SharedDirectedChange(subtitleIndex: .some(3)))
        XCTAssertEqual(pressure(), .p480)
        try commit(SharedDirectedChange(subtitleIndex: .some(nil)))
        XCTAssertEqual(pressure(), .p480)
        await controller.change(SharedDirectedChange(quality: .p720))
        XCTAssertNil(pressure(), "choosing the current rung explicitly disables further adaptation")
        await controller.stop()
    }

    func testAForcedTrackComesBackAfterTheFullOneShownOverIt() async throws {
        let shared = try await playing(subtitle: 6)
        XCTAssertTrue(replay(shared))
        try await until("the full track is on") { subtitle(shared) == 3 && !shared.controller.busy }
        play(shared, to: 600_500)
        try await until("the forced track is back") { subtitle(shared) == 6 && !shared.controller.busy }
        await shared.controller.stop()
    }

    func testSubtitlesAlreadyOnOrBeingChosenAreLeftAlone() async throws {
        for (on, choosing) in [(4, false), (nil, true)] as [(Int?, Bool)] {
            let shared = try await playing(subtitle: on)
            XCTAssertTrue(replay(shared, choosingSubtitles: choosing))
            try await until("rewound") { shared.player.positionMs == 570_000 && !shared.controller.busy }
            play(shared, to: 600_500)
            try await settle()
            XCTAssertEqual(subtitle(shared), on)
            XCTAssertEqual(shared.server.reopened, 0, "nothing was changed")
            await shared.controller.stop()
        }
    }

    func testAPausedReplayPlays() async throws {
        let shared = try await playing(subtitle: 4)
        await shared.controller.control(.pause)
        XCTAssertTrue(replay(shared))
        try await until("playing") { shared.controller.playing }
        await shared.controller.stop()
    }

    func testARefusedSubtitleChangeReplaysWithoutThem() async throws {
        let shared = try await playing()
        shared.server.refusesChange = true
        XCTAssertTrue(replay(shared))
        try await until("told") { shared.controller.subtitleReplay.pillLabel == SubtitleReplayRules.unavailablePillLabel }
        XCTAssertNil(subtitle(shared))
        XCTAssertNotNil(shared.controller.notice)
        XCTAssertNil(shared.controller.failure)
        XCTAssertTrue(shared.controller.playing)
        await shared.controller.stop()
    }

    func testARefusedRewindLeavesNoReplayAndNoTrack() async throws {
        let shared = try await playing()
        shared.server.refusesSeek = true
        XCTAssertTrue(replay(shared))
        try await until("given up") { !shared.controller.subtitleReplay.isActive && !shared.controller.busy }
        try await settle()
        XCTAssertNil(subtitle(shared))
        XCTAssertEqual(shared.server.reopened, 0)
        XCTAssertNotNil(shared.controller.failure)
        XCTAssertFalse(shared.controller.playing)
        await shared.controller.stop()
    }

    func testAChoiceMadeDuringAReplayStays() async throws {
        let shared = try await playing()
        XCTAssertTrue(replay(shared))
        try await until("the track is on") { subtitle(shared) == 3 && !shared.controller.busy }
        shared.controller.viewerChoseSubtitles()
        await shared.controller.change(SharedDirectedChange(subtitleIndex: .some(4)))
        play(shared, to: 600_500)
        try await settle()
        XCTAssertEqual(subtitle(shared), 4)
        XCTAssertFalse(shared.controller.subtitleReplay.isActive)
        await shared.controller.stop()
    }

    func testCaptionsMadeFromTheSoundtrackSendTheBorrowedTrackBackFirst() async throws {
        let shared = try await playing()
        XCTAssertTrue(replay(shared))
        try await until("the track is on") { subtitle(shared) == 3 && !shared.controller.busy }
        await shared.controller.viewerChoseMadeCaptions()
        XCTAssertNil(subtitle(shared), "left in the plan, the next reopen would put it on over the viewer's captions")
        XCTAssertEqual(shared.controller.subtitleReplay.pillLabel, SubtitleReplayRules.alreadyOnPillLabel)
        play(shared, to: 600_500)
        try await settle()
        XCTAssertNil(subtitle(shared))
        await shared.controller.stop()
    }

    func testAskingAgainGoesFurtherBackAndKeepsTheEnd() async throws {
        let shared = try await playing()
        XCTAssertTrue(replay(shared))
        try await until("the track is on") { subtitle(shared) == 3 && !shared.controller.busy }
        shared.player.positionMs = 580_000
        XCTAssertTrue(replay(shared))
        try await until("further back") { shared.player.positionMs == 550_000 && !shared.controller.busy }
        XCTAssertEqual(shared.controller.subtitleReplay.state?.originMs, 600_000)
        play(shared, to: 590_000)
        try await settle()
        XCTAssertEqual(subtitle(shared), 3)
        play(shared, to: 600_000)
        try await until("the track is off") { subtitle(shared) == nil && !shared.controller.busy }
        await shared.controller.stop()
    }

    func testARetriedStartDoesNotAskForABorrowedTrack() async throws {
        let shared = try await playing()
        XCTAssertTrue(replay(shared))
        try await until("the track is on") { subtitle(shared) == 3 && !shared.controller.busy }
        let current = try XCTUnwrap(shared.controller.plan)
        let kept = shared.controller.keepingViewerSubtitles(SharedPlaybackContinuation(after: current, positionMs: 570_000))
        XCTAssertEqual(kept.ask.selection.subtitleIndex, PrePlaySelection.subtitleOff)
        await shared.controller.stop()
        XCTAssertFalse(shared.controller.subtitleReplay.isActive, "the title is over")
        XCTAssertFalse(replay(shared), "nothing is playing")
    }

    func testThereIsNothingToReplayInTheFirstSecond() async throws {
        let shared = try await playing()
        shared.player.positionMs = 900
        XCTAssertFalse(replay(shared))
        XCTAssertFalse(shared.controller.subtitleReplay.isActive)
        await shared.controller.stop()
    }
}

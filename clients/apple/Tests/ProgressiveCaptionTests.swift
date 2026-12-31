import AVFoundation
import Combine
import Foundation
import XCTest
@testable import plurx

/// The renderer boundary owns the exact items handed to it, without asking
/// AVFoundation to load fake network playlists or trigger transport recovery.
private final class CaptionHandoffItem: AVPlayerItem {
    var time = CMTime.zero
    override var status: AVPlayerItem.Status { .readyToPlay }
    override func currentTime() -> CMTime { time }
}
private class CaptionHandoffPlayer: AVPlayer {
    private var attached: AVPlayerItem?
    private var observedRate: Float = 0
    var simulatedExternalPlayback = false
    override var isExternalPlaybackActive: Bool { simulatedExternalPlayback }
    override var currentItem: AVPlayerItem? { attached }
    override func replaceCurrentItem(with item: AVPlayerItem?) { attached = item }
    override var rate: Float { get { observedRate } set { observedRate = newValue } }
    override var timeControlStatus: AVPlayer.TimeControlStatus { observedRate == 0 ? .paused : .playing }
    override func currentTime() -> CMTime { attached?.currentTime() ?? .zero }
    override func play() { observedRate = 1 }
    override func pause() { observedRate = 0 }
}

/// Seek fixtures advance their own clock. Only stop may publish their progress.
private final class CaptionSeekHandoffPlayer: CaptionHandoffPlayer {
    override func addPeriodicTimeObserver(
        forInterval interval: CMTime, queue: DispatchQueue?, using block: @escaping @Sendable (CMTime) -> Void
    ) -> Any { NSObject() }
    override func removeTimeObserver(_ observer: Any) {}
}

/// Synthetic HTTP exercises the production native session. It is not a claim
/// of shipped model quality, server execution, or physical output acceptance.
private final class CaptionFixture: @unchecked Sendable {
    let lock = NSLock()
    var requests: [URLRequest] = []
    private var progressReplies: [URLRequest] = []
    var invalidCue = false
    var substituteSavedRendition = false
    var largeCueWindow = false
    var oversizedOptions = false
    var completeOperation = false
    var offeredRoute = "audio"
    var terminalState: String?
    var defaultProfileID: String?
    let asset = String(repeating: "a", count: 64)
    let profileID = String(repeating: "b", count: 64)
    let source = String(repeating: "c", count: 64)
    let model = String(repeating: "d", count: 64)
    let operation = "11111111-1111-4111-8111-111111111111"
    let demand = "22222222-2222-4222-8222-222222222222"
    let lease = "33333333-3333-4333-8333-333333333333"
    let cueID = String(repeating: "f", count: 64)
    func data(_ value: Any) -> Data { try! JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]) }
    var profile: [String: Any] {
        ["profile_id": profileID, "model_id": "small", "model_sha256": model, "task": "transcribe", "output_language": NSNull(),
         "input_languages": ["en", "de"], "timeline_contract": "source-audio-clock-v1", "window": ["core_ms": 30000],
         "limits": ["segment_bytes": 16384, "segment_cues": 128, "page_bytes": 65536, "page_entries": 64,
                    "coverage_intervals": 64, "concurrent_fetches": 2, "cue_memory_bytes": 524288, "cue_count": 1024,
                    "cue_window_before_ms": 30000, "cue_window_after_ms": 90000, "poll_min_ms": 1000,
                    "poll_max_ms": 5000, "retry_max_ms": 30000, "heartbeat_interval_ms": 5000]]
    }
    var retainedOptions: [String: Any] {
        ["version": 1, "file_id": "7", "source_size": "10000", "source_mtime": "200", "duration_ms": 120000,
         "audio_tracks": [["index": 2, "audio_ordinal": 2, "source_index": 5, "normalized_language": "en"]],
         "models": [profile], "default_profile_id": defaultProfileID.map { $0 as Any } ?? NSNull(),
         "capability": ["supported": true], "permissions": ["read": true, "demand": true, "stop": true, "resume": true],
         "assets": [], "server_now_ms": 100000]
    }

    var retainedOperation: [String: Any] {
        ["version": 1, "operation_id": operation, "operation_epoch": "9007199254740994", "view_revision": "2",
         "state": "stopped", "retryable": false, "asset_id": NSNull(), "content_revision": NSNull(),
         "file_id": "7", "source_size": "10000", "source_mtime": "200", "audio_index": 2,
         "spoken_language": "en", "output_language": "en", "task": "transcribe", "profile_id": profileID,
         "model_id": "small", "model_sha256": model, "timeline_contract": "source-audio-clock-v1",
         "failed_ranges": [], "server_now_ms": 100000]
    }

    func reply(_ request: URLRequest) -> Data {
        lock.lock(); defer { lock.unlock() }
        requests.append(request)
        let path = request.url!.path
        if path.hasPrefix("/api/v1/hls/"), path.hasSuffix("/master.m3u8") {
            // The first successor and the post-handoff quality reopen carry B.
            // The intervening explicit retry is the one session that carries A.
            let id = substituteSavedRendition && !path.contains("/s3/")
                ? String(repeating: "b", count: 64) : asset
            return Data("""
            #EXTM3U
            #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",NAME="English · English",LANGUAGE="en",DEFAULT=NO,AUTOSELECT=YES,FORCED=NO,URI="subs/3/index.m3u8?track_id=\(id)"
            #EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS="avc1.64001f,mp4a.40.2",SUBTITLES="subs"
            index.m3u8
            """.utf8)
        }
        let filePath = "/api/v1/files/7/ai-subtitles"
        let operationPath = "/api/v1/ai-subtitles/operations/" + operation
        if path == filePath && request.httpMethod == "GET" {
            if oversizedOptions { return Data(repeating: 120, count: 70_000) }
            return data(["allowed": true, "target": "en", "route": offeredRoute, "alternatives": []])
        }
        let state = terminalState ?? (completeOperation ? "complete" : "working")
        let trackID: Any = completeOperation ? asset as Any : NSNull()
        if path == operationPath + "/cues" {
            let from = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)?
                .queryItems?.first(where: { $0.name == "from_ms" })?.value.flatMap(Int.init) ?? 0
            let cues: [[String: Any]] = (state == "working" || state == "complete") && from < 67000
                ? [["start_ms": invalidCue ? -1 : 64000, "end_ms": 67000, "text": "A literal <caption> & source clock"]] : []
            var window: [String: Any] = ["state": state, "track_id": trackID,
                "ready_from_ms": completeOperation ? 0 : 60000, "ready_to_ms": completeOperation ? 120000 : 90000,
                "cues": cues]
            if largeCueWindow {
                window["cues"] = (0..<96).map { cueIndex in
                    ["start_ms": 60_000 + 50 * cueIndex, "end_ms": 60_050 + 50 * cueIndex,
                     "text": String(repeating: "caption ", count: 90)] as [String: Any]
                }
            }
            return data(window)
        }
        if path == operationPath + "/viewer" && request.httpMethod == "DELETE" { return Data() }
        if (path == filePath && request.httpMethod == "POST") || (path == operationPath + "/viewer" && request.httpMethod == "PUT") {
            return data(["id": operation, "route": offeredRoute, "state": state, "progress": completeOperation ? 1 : 0.25,
                         "track_id": trackID, "track_index": completeOperation ? 100005 as Any : NSNull()])
        }
        return data([:])
    }
    var captured: [URLRequest] { lock.lock(); defer { lock.unlock() }; return requests }
    func recordReply(to request: URLRequest) {
        guard request.httpMethod == "POST", request.url?.path == "/api/v1/items/7/progress" else { return }
        lock.lock(); defer { lock.unlock() }
        progressReplies.append(request)
    }
    var completedProgress: [URLRequest] {
        lock.lock(); defer { lock.unlock() }
        return progressReplies
    }
}
private final class CaptionFixtureProtocol: URLProtocol {
    static var fixture: CaptionFixture?
    static var statusOverrides: [String:Int] = [:]
    static var holdRequest: (method:String,path:String)?
    static var onHeld: (() -> Void)?
    static var releaseHeld: (() -> Void)?
    private var cancelled = false
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        guard let fixture = Self.fixture else { client?.urlProtocol(self, didFailWithError: URLError(.cancelled)); return }
        // URLSession may deliver a POST as an InputStream to URLProtocol.
        // Preserve the exact bytes the synthetic server consumes so assertions
        // inspect wire input rather than assuming URLRequest.httpBody storage.
        var recorded=request
        if recorded.httpBody == nil,let stream=recorded.httpBodyStream {
            stream.open();defer { stream.close() }
            var data=Data(),buffer=[UInt8](repeating:0,count:4096)
            while true {
                let count=stream.read(&buffer,maxLength:buffer.count)
                if count < 0 { client?.urlProtocol(self,didFailWithError:stream.streamError ?? URLError(.cannotDecodeRawData));return }
                if count == 0 { break }
                guard data.count+count<=65_536 else { client?.urlProtocol(self,didFailWithError:CaptionProtocolError.budget);return }
                data.append(contentsOf:buffer.prefix(count))
            }
            recorded.httpBodyStream=nil;recorded.httpBody=data
        }
        let body = fixture.reply(recorded)
        if let held = Self.holdRequest, request.httpMethod == held.method, request.url?.path == held.path {
            Self.releaseHeld = { [weak self] in self?.deliver(body, for: recorded, fixture: fixture) }
            Self.onHeld?()
            return
        }
        deliver(body, for: recorded, fixture: fixture)
    }
    private func deliver(_ body: Data, for request: URLRequest, fixture: CaptionFixture) {
        guard !cancelled else { return }
        let status=Self.statusOverrides.first { request.url?.path.hasSuffix($0.key)==true }?.value
            ?? (request.httpMethod == "DELETE" ? 204 : 200)
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        let payload = status == 409 ? Data(#"{"code":"source_changed"}"#.utf8) : body
        client?.urlProtocol(self, didLoad: payload)
        client?.urlProtocolDidFinishLoading(self)
        fixture.recordReply(to: request)
    }
    override func stopLoading() { cancelled = true }
}

@MainActor
final class ProgressiveCaptionTests: XCTestCase {
    func testAIEntryRequiresAnAvailableRouteAndNoExistingEnglishTrack() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let available = Data(#"{"allowed":true,"route":"audio","alternatives":[]}"#.utf8)
        let existing = Data(#"{"allowed":true,"existing_index":0,"alternatives":[]}"#.utf8)
        let denied = Data(#"{"allowed":false,"route":"audio","alternatives":[]}"#.utf8)
        XCTAssertTrue(try decoder.decode(AISubtitleOptions.self, from: available).canStart)
        XCTAssertFalse(try decoder.decode(AISubtitleOptions.self, from: existing).canStart)
        XCTAssertFalse(try decoder.decode(AISubtitleOptions.self, from: denied).canStart)
    }


    private var subscriptions: Set<AnyCancellable> = []
    private var transport: URLSession!
    private var fixture: CaptionFixture!
    private var owner: ProgressiveCaptionSession!
    private var captionOwners:[ProgressiveCaptionSession]=[]
    override func setUp() {
        fixture = CaptionFixture(); CaptionFixtureProtocol.fixture = fixture
        CaptionFixtureProtocol.statusOverrides=[:]
        CaptionFixtureProtocol.holdRequest=nil;CaptionFixtureProtocol.onHeld=nil;CaptionFixtureProtocol.releaseHeld=nil
        let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [CaptionFixtureProtocol.self]
        transport = URLSession(configuration: config)
        owner = ProgressiveCaptionSession()
        captionOwners=[owner]
        Session.shared.setCredentials(origin: "https://captions.test", token: "caption-fixture")
    }
    override func tearDown() async throws {
        // Fence every owner first, then settle its work before closing the
        // shared injected transport. URLSession task creation is asynchronous.
        for caption in captionOwners { caption.retire() }
        for caption in captionOwners { await caption.retireAndDrain() }
        subscriptions=[];captionOwners=[]
        transport.invalidateAndCancel()
        CaptionFixtureProtocol.holdRequest=nil;CaptionFixtureProtocol.onHeld=nil;CaptionFixtureProtocol.releaseHeld=nil
        Session.shared.setCredentials(origin:"",token:nil);CaptionFixtureProtocol.fixture=nil
    }
    private func configure(now: @escaping () -> (Int, Int, Double, Bool) = { (65000, 60000, 1.5, false) }) async {
        let loaded = expectation(description: "fresh validated options")
        // Ignore the current owner's replayed value: reconfiguration must wait
        // for the next options response, not return on the previous snapshot.
        owner.$aiOptions.dropFirst().compactMap { $0 }.prefix(1).sink { _ in loaded.fulfill() }.store(in: &subscriptions)
        owner.configure(api: PlurxAPI(origin: "https://captions.test", testTransport: transport), fileId: 7, sourceAudioIndex: 2,
                        now: now, current: { true })
        await fulfillment(of: [loaded], timeout: 2)
    }
    func testNonzeroAudioOrdinalAndProgressiveTranscriptionUseSourceClock() async throws {
        await configure()
        let visible = expectation(description: "validated partial cue")
        owner.$window.compactMap { $0 }.filter { $0.cues.count == 1 }.prefix(1).sink { _ in visible.fulfill() }.store(in: &subscriptions)
        XCTAssertTrue(owner.requestAI { _, _ in false })
        await fulfillment(of: [visible], timeout: 2)
        let window = try XCTUnwrap(owner.window), cue = try XCTUnwrap(window.cues.first)
        XCTAssertEqual(CaptionRenderWindow.itemInterval(cue, baseMs: window.baseMs, offsetMs: 0), 4000..<7000)
        XCTAssertEqual(cue.text, "A literal <caption> & source clock")
        let create = try XCTUnwrap(fixture.captured.first { $0.httpMethod == "POST" })
        let body = try XCTUnwrap(JSONSerialization.jsonObject(with: XCTUnwrap(create.httpBody,"CREATE must carry its exact serialized body")) as? [String: Any])
        XCTAssertEqual(body["audio_index"] as? Int, 2)
        XCTAssertEqual(body["route"] as? String, "auto")
        XCTAssertEqual(body["target"] as? String, "en")
        XCTAssertEqual(create.url?.path, "/api/v1/files/7/ai-subtitles")
        XCTAssertEqual(body["position_ms"] as? Int, 65000)
        owner.subtitleOffsetMs = 250
        XCTAssertEqual(CaptionRenderWindow.itemInterval(cue, baseMs: 60000, offsetMs: owner.window!.offsetMs), 4250..<7250)
        XCTAssertEqual(body["position_ms"] as? Int, 65000)
    }
    private func body(_ request: URLRequest) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: XCTUnwrap(request.httpBody)) as? [String: Any])
    }
    func testAdvancingPlaybackKeepsViewerAcrossCoreBoundaryPauseRateAndAttachment() async throws {
        var position = 65000, base = 60000
        var rate = 1.0, paused = false
        await configure(now: { (position, base, rate, paused) })
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.window?.cues.count == 1 }
        let create = try body(XCTUnwrap(fixture.captured.first { $0.httpMethod == "POST" }))
        let playback = try XCTUnwrap(create["playback_id"] as? String)
        XCTAssertTrue(CaptionValidation.uuid(playback))

        position = 95000; base = 90000; rate = 1.5; paused = true
        owner.mediaChanged()
        try await eventually {
            self.fixture.captured.contains { $0.httpMethod == "PUT" && (try? self.body($0)["position_ms"] as? Int) == 95000 }
        }
        let updates = try fixture.captured.filter { $0.httpMethod == "PUT" }.map(body)
        XCTAssertTrue(updates.allSatisfy { $0["playback_id"] as? String == playback })
        XCTAssertTrue(updates.contains { $0["playback_rate"] as? Double == 1.5 })
        XCTAssertEqual(owner.window?.baseMs, 90000)
        XCTAssertTrue(owner.selected)
    }

    func testSeekDuringHeldHeartbeatDiscardsTheOldCueWindow() async throws {
        var position = 65000
        await configure(now: { (position, 60000, 1, false) })
        let held = expectation(description: "old viewer update held")
        CaptionFixtureProtocol.holdRequest = (method: "PUT", path: "/api/v1/ai-subtitles/operations/\(fixture.operation)/viewer")
        CaptionFixtureProtocol.onHeld = { held.fulfill() }
        XCTAssertTrue(owner.requestAI { _, _ in false })
        await fulfillment(of: [held], timeout: 2)
        let first = try body(XCTUnwrap(fixture.captured.first { $0.httpMethod == "PUT" }))
        var showedOldCue = false
        owner.$window.sink { if $0?.cues.isEmpty == false { showedOldCue = true } }.store(in: &subscriptions)
        position = 95000
        owner.mediaChanged(seek: true, positionMs: position)
        CaptionFixtureProtocol.holdRequest = nil
        CaptionFixtureProtocol.releaseHeld?()
        try await eventually {
            self.fixture.captured.contains { $0.url?.path.hasSuffix("/cues") == true && $0.url?.query?.contains("from_ms=85000") == true }
        }
        let updates = try fixture.captured.filter { $0.httpMethod == "PUT" }.map(body)
        XCTAssertEqual(updates.last?["playback_id"] as? String, first["playback_id"] as? String)
        XCTAssertEqual(updates.last?["position_ms"] as? Int, 95000)
        XCTAssertFalse(showedOldCue)
        XCTAssertTrue(owner.selected)
    }

    func testRetirementThenRestartCreatesANewViewer() async throws {
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.window?.cues.count == 1 }
        await owner.retireAndDrain()
        let create = try body(XCTUnwrap(fixture.captured.first { $0.httpMethod == "POST" }))
        let release = try XCTUnwrap(fixture.captured.first { $0.httpMethod == "DELETE" })
        let playback = try XCTUnwrap(create["playback_id"] as? String)
        XCTAssertEqual(release.url?.query, "playback_id=" + playback)
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.window?.cues.count == 1 }
        let replacement = try body(XCTUnwrap(fixture.captured.last { $0.httpMethod == "POST" }))
        XCTAssertNotEqual(replacement["playback_id"] as? String, playback)
    }

    func testRecoveredOperationIdentityAndNonretryableCoreStatusStayFenced() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let options = try decoder.decode(CaptionOptions.self, from: fixture.data(fixture.retainedOptions))
        var value = fixture.retainedOperation
        let validate: ([String: Any]) throws -> CaptionOperation = { value in
            let row = try decoder.decode(CaptionOperation.self, from: self.fixture.data(value))
            try row.validateRecovery(id: self.fixture.operation, file: 7, options: options, profile: options.models[0], audio: 2, language: "en")
            return row
        }
        _ = try validate(value)
        for (key, wrong) in [("file_id", "8"), ("source_size", "99"), ("model_sha256", String(repeating: "9", count: 64)), ("profile_id", String(repeating: "9", count: 64)), ("spoken_language", "de"), ("timeline_contract", "other")] {
            var changed = value; changed[key] = wrong; XCTAssertThrowsError(try validate(changed), key)
        }
        value["failed_ranges"] = [["core_index": 2, "range_revision": "1", "retryable": false, "reason": "source_clock_unsupported"]]
        let row = try validate(value)
        XCTAssertEqual(row.currentFailure(position: 65000, coreMs: 30000, covered: false)?.reason, "source_clock_unsupported")
        XCTAssertNil(row.currentFailure(position: 1000, coreMs: 30000, covered: false))
        XCTAssertNil(row.currentFailure(position: 65000, coreMs: 30000, covered: true))
        value["active_job"] = ["state": "running", "core_index": 2]
        XCTAssertNil(try validate(value).currentFailure(position: 65000, coreMs: 30000, covered: false))
        value.removeValue(forKey: "active_job")
        value["failed_ranges"] = (0..<16).map { ["core_index": $0, "range_revision": "1", "retryable": false, "reason": "source_clock_unsupported"] as [String: Any] }
        let firstPage = try validate(value)
        let later = [CaptionFailedRange(coreIndex: 20, rangeRevision: "1", retryable: false, reason: "source_clock_unsupported")]
        XCTAssertNil(firstPage.currentFailure(position: 605000, coreMs: 30000, covered: false))
        XCTAssertEqual(firstPage.currentFailure(position: 605000, coreMs: 30000, covered: false, displayedFailures: later)?.reason, "source_clock_unsupported")
        XCTAssertNil(firstPage.currentFailure(position: 605000, coreMs: 30000, covered: true, displayedFailures: later))
        value["active_job"] = ["state": "running", "core_index": 20]
        XCTAssertNil(try validate(value).currentFailure(position: 605000, coreMs: 30000, covered: false, displayedFailures: later))
    }

    func testDemandReceiptMustEchoSentContinuityExactly() throws {
        let expected = UUID().uuidString.lowercased()
        let json: [String: Any] = ["version": 1, "outcome": "updated", "operation_id": fixture.operation,
                                 "operation_epoch": "1", "view_revision": "1", "demand_id": fixture.demand,
                                 "demand_generation": "2", "continuity_id": UUID().uuidString.lowercased(), "server_now_ms": 100000]
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let receipt = try decoder.decode(CaptionReceipt.self, from: fixture.data(json))
        XCTAssertThrowsError(try receipt.validate(continuity: expected))
        XCTAssertNoThrow(try receipt.validate(continuity: receipt.continuityId))
    }
    func testUnifiedRequestUsesExplicitRouteAndLanguageWithServerOwnedModel() async throws {
        await configure()
        XCTAssertTrue(owner.requestAI(route: "audio", language: "de") { _, _ in true })
        try await eventually { self.owner.window?.cues.count == 1 }
        let request = try XCTUnwrap(fixture.captured.first { $0.httpMethod == "POST" })
        let input = try body(request)
        XCTAssertEqual(input["route"] as? String, "audio")
        XCTAssertEqual(input["spoken_language"] as? String, "de")
        XCTAssertEqual(input["target"] as? String, "en")
        XCTAssertNil(input["profile_id"])
        XCTAssertNil(input["model_id"])
    }

    func testRetainedOptionsRejectUnknownProfileIdentity() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        for invalid in [String(repeating: "9", count: 64), "not-a-profile-digest"] {
            fixture.defaultProfileID = invalid
            let options = try decoder.decode(CaptionOptions.self, from: fixture.data(fixture.retainedOptions))
            XCTAssertThrowsError(try options.validate(file: 7))
        }
        fixture.defaultProfileID = nil
        var legacy = fixture.retainedOptions
        legacy.removeValue(forKey: "default_profile_id")
        let absent = try decoder.decode(CaptionOptions.self, from: fixture.data(legacy))
        XCTAssertNoThrow(try absent.validate(file: 7))
    }

    func testCueWindowCanExceedTheOptionsByteBudget() async throws {
        fixture.largeCueWindow = true
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.window?.cues.count == 96 }
    }

    func testOutOfBoundsCueNeverPublishesText() async throws {
        fixture.invalidCue = true
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.coverageStatus == "Coverage ahead: 25 seconds." }
        XCTAssertTrue(owner.window?.cues.isEmpty == true)
    }

    func testDeselectRevokesPresentationAndViewerBeforeSeek() async throws {
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.window?.cues.count == 1 }
        owner.deselect()
        owner.mediaChanged(seek: true)
        try await eventually { self.fixture.captured.contains { $0.httpMethod == "DELETE" } }
        let released = try XCTUnwrap(fixture.captured.last { $0.httpMethod == "DELETE" })
        XCTAssertEqual(released.url?.path, "/api/v1/ai-subtitles/operations/\(fixture.operation)/viewer")
        XCTAssertFalse(owner.selected)
        XCTAssertNil(owner.window)
    }

    func testSynchronizedTextRebindsToSuccessorOriginAndTeardownRemovesIt() throws {
        let view = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 320, height: 180))
        let first = AVPlayerItem(url: URL(string: "https://captions.test/first.mp4")!)
        let second = AVPlayerItem(url: URL(string: "https://captions.test/second.mp4")!)
        let cue = CaptionCue(cueId: fixture.cueID, startMs: 64000, endMs: 67000, text: "Literal <text>")
        view.applyCaptionWindow(.init(revision: 1, baseMs: 60000, offsetMs: 0, cues: [cue]), to: first)
        var layer = try XCTUnwrap(view.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        XCTAssertTrue(layer.playerItem === first)
        var animation = try XCTUnwrap(layer.sublayers?.first?.animation(forKey: "caption-visibility"))
        XCTAssertEqual(animation.beginTime - AVCoreAnimationBeginTimeAtZero, 4, accuracy: 0.0001)
        XCTAssertFalse(animation.isRemovedOnCompletion)
        XCTAssertEqual(animation.fillMode, .removed)
        XCTAssertEqual(animation.duration, 3, accuracy: 0.0001)
        XCTAssertEqual(layer.sublayers?.first?.opacity, 0)
        let previous = layer
        view.applyCaptionWindow(.init(revision: 2, baseMs: 63000, offsetMs: 250, cues: [cue]), to: second)
        XCTAssertNil(previous.superlayer)
        layer = try XCTUnwrap(view.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        XCTAssertTrue(layer.playerItem === second)
        animation = try XCTUnwrap(layer.sublayers?.first?.animation(forKey: "caption-visibility"))
        XCTAssertEqual(animation.beginTime - AVCoreAnimationBeginTimeAtZero, 1.25, accuracy: 0.0001)
        XCTAssertFalse(animation.isRemovedOnCompletion)
        view.applyCaptionWindow(nil, to: nil)
        XCTAssertTrue(view.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.isEmpty ?? true)
    }
    func testPinnedCaptionAPIRejectsAReplacementPrincipalBeforeSending() async throws {
        let authorization = Session.shared.playbackAuthorization.generation
        let api = PlurxAPI(origin: "https://captions.test", testTransport: transport).captionOwner(generation: authorization)
        Session.shared.setCredentials(origin: "https://captions.test", token: "replacement-principal")
        do {
            let _: CaptionHTTPReply<AISubtitleOptions> = try await api.caption("files/7/ai-subtitles")
            XCTFail("The old caption owner must not send with a replacement principal")
        } catch { XCTAssertTrue(error is CancellationError) }
        XCTAssertTrue(fixture.captured.isEmpty)
    }
    func testStreamingBodyCeilingRejectsUnboundedOptionsBeforeDecode() async {
        fixture.oversizedOptions = true
        let rejected = expectation(description: "body ceiling")
        owner.$status.filter { $0.contains("memory limit") }.prefix(1).sink { _ in rejected.fulfill() }.store(in: &subscriptions)
        owner.configure(api: PlurxAPI(origin: "https://captions.test", testTransport: transport), fileId: 7, sourceAudioIndex: 2,
                        now: { (65000, 60000, 1, false) }, current: { true })
        await fulfillment(of: [rejected], timeout: 2)
        XCTAssertNil(owner.aiOptions)
    }
    func testTextRouteKeepsCuesUntilTheStoredTrackAttaches() async throws {
        fixture.offeredRoute = "text"
        fixture.completeOperation = true
        await configure()
        owner.waitForAIPoll = { _ in try await Task.sleep(for: .milliseconds(10)) }
        var attempts = 0
        XCTAssertTrue(owner.requestAI { id, index in
            XCTAssertEqual(id, self.fixture.asset)
            XCTAssertNil(index)
            attempts += 1
            return false
        })
        try await eventually { self.fixture.captured.filter { $0.url?.path.hasSuffix("/cues") == true }.count >= 6 }
        XCTAssertEqual(attempts, 1)
        XCTAssertTrue(owner.selected)
        XCTAssertEqual(owner.window?.cues.first?.text, "A literal <caption> & source clock")
        XCTAssertFalse(fixture.captured.contains { $0.httpMethod == "DELETE" })
    }

    func testStoredHandoffRefusesDifferentEnglishRendition() {
        let tracks = [
            SubtitleTrack(index: 0, codec: "subrip", language: "en", title: "English",
                          default: false, forced: false, text: true, native: true),
            SubtitleTrack(index: 1, codec: "subrip", language: "en", title: "English (2)",
                          default: false, forced: false, text: true, native: true),
            SubtitleTrack(index: 2, codec: "webvtt", language: "en", title: "English",
                          default: false, forced: false, text: true, native: true,
                          downloadedSubtitleId: fixture.asset),
        ]
        let original = SubtitleRenditionOption(languageTag: "en", displayName: "English · English")
        let numbered = SubtitleRenditionOption(languageTag: "en", displayName: "English · English (2)")
        let stored = SubtitleRenditionOption(languageTag: "en", displayName: "English · English (3)")
        let localized = SubtitleRenditionOption(languageTag: "en", displayName: "English",
                                               authoredTitles: [stored.displayName])
        let misleading = SubtitleRenditionOption(languageTag: "en", displayName: stored.displayName,
                                                authoredTitles: [original.displayName])
        XCTAssertEqual(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [misleading, localized]), 1)
        XCTAssertNil(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [localized, stored]))
        XCTAssertNil(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [misleading], exact: true))
        var ambiguous = localized
        ambiguous.authoredTitles.append(original.displayName)
        XCTAssertNil(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [ambiguous]))
        var german = localized
        german.languageTag = "de"
        XCTAssertNil(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [german]))
        XCTAssertNil(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [original]))
        XCTAssertEqual(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [stored, original]), 0)
        XCTAssertNil(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [original, numbered], exact: true))
        XCTAssertEqual(PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: [original, numbered, stored], exact: true), 2)
    }

    func testAViewerWaitingForTheFirstCaptionPollsEverySecond() {
        XCTAssertEqual(ProgressiveCaptionSession.aiPollDelay(active: true, readyFromMs: nil, readyToMs: 0, position: 600_000), .seconds(1))
        XCTAssertEqual(ProgressiveCaptionSession.aiPollDelay(active: true, readyFromMs: nil, readyToMs: 600_000, position: 600_000), .seconds(1))
        XCTAssertEqual(ProgressiveCaptionSession.aiPollDelay(active: true, readyFromMs: nil, readyToMs: 640_000, position: 600_000), .seconds(2))
        XCTAssertEqual(ProgressiveCaptionSession.aiPollDelay(active: true, readyFromMs: 620_000, readyToMs: 640_000, position: 600_000), .seconds(1))
        XCTAssertEqual(ProgressiveCaptionSession.aiPollDelay(active: false, readyFromMs: nil, readyToMs: 0, position: 600_000), .seconds(2))
    }

    func testDownloadRouteHandsOffWithoutStartingAViewerLoop() async throws {
        fixture.offeredRoute = "download"
        fixture.completeOperation = true
        await configure()
        let completed = expectation(description: "existing track selected")
        XCTAssertTrue(owner.requestAI { id, index in
            XCTAssertEqual(id, self.fixture.asset)
            XCTAssertEqual(index, 100005)
            completed.fulfill()
            return true
        })
        await fulfillment(of: [completed], timeout: 2)
        await owner.retireAndDrain()
        XCTAssertFalse(fixture.captured.contains { $0.url?.path.contains("/operations/") == true })
    }

    func testExplicitUseResolvesStableArtifactAfterIndexReuseOrReordering() {
        let wanted = String(repeating: "a", count: 64), other = String(repeating: "b", count: 64)
        let result = TextCaptionResult(fileId: "7", subtitleIndex: 100005, downloadedSubtitleId: wanted, language: "en")
        func track(_ index: Int, _ identity: String?) -> SubtitleTrack {
            SubtitleTrack(index: index, codec: "webvtt", language: "en", title: "English",
                          default: false, forced: false, text: true, native: true, downloadedSubtitleId: identity)
        }
        XCTAssertEqual(PlayerController.translatedTextCaptionIndex(result, fileId: 7,
            tracks: [track(100005, other), track(100004, wanted)]), 100004,
            "Use follows the immutable artifact to its refreshed index")
        XCTAssertNil(PlayerController.translatedTextCaptionIndex(result, fileId: 7,
            tracks: [track(100005, other)]), "A reused old index cannot select another caption")
        XCTAssertNil(PlayerController.translatedTextCaptionIndex(result, fileId: 7,
            tracks: [track(100005, nil)]), "Older servers without identity cannot establish this result")
        XCTAssertNil(PlayerController.translatedTextCaptionIndex(result, fileId: 7,
            tracks: [track(100004, wanted), track(100005, wanted)]), "Ambiguous identities refuse")
        XCTAssertNil(PlayerController.translatedTextCaptionIndex(result, fileId: 8,
            tracks: [track(100004, wanted)]), "A result never migrates to another source file")
    }

    func testCounterPrecisionAndOffsetClipping() throws {
        XCTAssertEqual(CaptionValidation.compare("9007199254740993", "9007199254740992"), .orderedDescending)
        XCTAssertEqual(try CaptionValidation.next("9007199254740993"), "9007199254740994")
        XCTAssertThrowsError(try CaptionValidation.next("9223372036854775807"))
        XCTAssertFalse(CaptionValidation.counter("01"))
        let cue = CaptionCue(cueId: fixture.cueID, startMs: 1000, endMs: 2000, text: "active at attach")
        XCTAssertEqual(CaptionRenderWindow.itemInterval(cue, baseMs: 1500, offsetMs: 0), 0..<500)
        XCTAssertNil(CaptionRenderWindow.itemInterval(cue, baseMs: 2000, offsetMs: 0))
        XCTAssertEqual(CaptionRenderWindow.itemInterval(cue, baseMs: 2000, offsetMs: 250), 0..<250)
    }
    private func eventually(file: StaticString = #filePath, line: UInt = #line,
                            _ condition: @MainActor () -> Bool) async throws {
        for _ in 0..<400 {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("Caption transition did not settle", file: file, line: line)
        throw CaptionProtocolError.expired
    }
    func testLateStartReceiptReleasesSupersededViewerWithoutPresentingCues() async throws {
        await configure()
        let held = expectation(description: "start receipt held")
        CaptionFixtureProtocol.holdRequest = (method: "POST", path: "/api/v1/files/7/ai-subtitles")
        CaptionFixtureProtocol.onHeld = { held.fulfill() }
        XCTAssertTrue(owner.requestAI { _, _ in XCTFail("Superseded work cannot select a track"); return false })
        await fulfillment(of: [held], timeout: 2)
        let create = try body(XCTUnwrap(fixture.captured.first { $0.httpMethod == "POST" }))
        owner.deselect()
        CaptionFixtureProtocol.holdRequest = nil
        CaptionFixtureProtocol.releaseHeld?()
        try await eventually { self.fixture.captured.contains { $0.httpMethod == "DELETE" } }
        let release = try XCTUnwrap(fixture.captured.first { $0.httpMethod == "DELETE" })
        XCTAssertEqual(release.url?.query, "playback_id=" + (try XCTUnwrap(create["playback_id"] as? String)))
        XCTAssertFalse(fixture.captured.contains { $0.url?.path.hasSuffix("/cues") == true })
        XCTAssertFalse(owner.selected)
        XCTAssertNil(owner.window)
    }

    private func burnHandoff(_ outcome: String) async throws {
        let decision=try JSONDecoder().decode(Decision.self,from:Data("""
        {"fileId":7,"method":"transcode","playUrl":"/not-fetched","source":{"height":1080,"durationMs":120000},
         "audio":[{"index":2,"codec":"aac","default":true}],
         "subtitles":[{"index":0,"codec":"ass","language":"en","default":false,"forced":false,"text":true,"native":false}],"ladder":[]}
        """.utf8))
        func session(_ id:String) throws -> HlsStart { try JSONDecoder().decode(HlsStart.self,from:Data("""
        {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8","mediaOriginMs":0,"durationMs":120000,"vod":true}
        """.utf8)) }
        let queued=outcome.hasPrefix("queued")
        let caps=Caps.snapshot(displayPeak: .auto).document,entered=expectation(description:"subtitle-off successor held")
        var calls=0,release:CheckedContinuation<HlsStart,Error>?
        var initialAttached=false,holdNextChange=false
        let controller=PlayerController(player:CaptionHandoffPlayer(),
            makePlayerItem:{ _ in CaptionHandoffItem(asset:AVMutableComposition()) },requestPlaybackDecision:{ _,_,_,_ in (decision,caps) },
            mediaSelectionPreparation:.init(native:{ _,_,_ in .init(hasSubtitleOptions:false,apply:{true}) },audio:{_,_ in nil}),
            itemPreparation:.init(ready:{_,_ in },seek:{_,_ in true}),
            releaseHlsSession:{_,_ in },prepareGrowingPlaylist:{_ in },requestHlsSession:{_,_,body in
                calls+=1
                if calls==1 { XCTAssertEqual(body.subtitleBurn,0);return try session("burned") }
                guard initialAttached else {
                    XCTFail("unexpected recovery during initial fixture attachment")
                    throw URLError(.badServerResponse)
                }
                if queued,holdNextChange { XCTAssertEqual(body.subtitleBurn,0) }
                else { XCTAssertNil(body.subtitleBurn) }
                if holdNextChange {
                    holdNextChange=false
                    return try await withCheckedThrowingContinuation { release=$0;entered.fulfill() }
                }
                return try session("subtitle-off-queued")
            },requestHlsStatus:{_,id in PlaybackSessionStatus(id:id)})
        captionOwners.append(controller.progressiveCaptions)
        defer { release?.resume(throwing:CancellationError());controller.stop() }
        let playbackTransport=try XCTUnwrap(transport)
        let model=AppModel(startServices:false,makeAPI:{ _ in PlurxAPI(origin:"https://captions.test",testTransport:playbackTransport) })
        controller.start(model:model,itemId:7,fileId:7,startMs:0,durationMs:120000,title:"Burned fixture",selection:PrePlaySelection(audioIndex:2,subtitleIndex:0))
        try await eventually { calls==1 && controller.player.currentItem != nil && !controller.isChangingStream }
        initialAttached=true
        let incumbent=try XCTUnwrap(controller.player.currentItem)
        let captions=controller.progressiveCaptions
        captions.retire()
        let loaded=expectation(description:"caption options")
        captions.$aiOptions.compactMap{$0}.prefix(1).sink{_ in loaded.fulfill()}.store(in:&subscriptions)
        captions.configure(api:PlurxAPI(origin:"https://captions.test",testTransport:transport),fileId:7,sourceAudioIndex:2,
                           now:{(65000,0,1,false)},current:{true})
        await fulfillment(of:[loaded],timeout:2)
        func generationPostCount() -> Int {
            fixture.captured.count { request in
                request.httpMethod == "POST" && request.url?.path.hasSuffix("/ai-subtitles") == true
            }
        }
        let before=generationPostCount()
        holdNextChange=true
        if queued { controller.selectQuality(720);await fulfillment(of:[entered],timeout:2) }
        controller.selectAISubtitles()
        if !queued { await fulfillment(of:[entered],timeout:2) }
        XCTAssertFalse(captions.selected);XCTAssertTrue(controller.player.currentItem===incumbent)
        XCTAssertEqual(generationPostCount(),before)
        if outcome=="newer-off" { controller.selectSubtitle(nil) }
        if queued { try await eventually { !controller.progressiveCaptionOutputSelected } }
        let continuation=try XCTUnwrap(release);release=nil
        if outcome=="failure" || outcome=="queued-failure" { continuation.resume(throwing:URLError(.cannotConnectToHost)) }
        else { continuation.resume(returning:try session("subtitle-off")) }
        if outcome=="success" {
            // Selection updates before the generation task sends its request.
            try await eventually { captions.selected && generationPostCount() == before + 1 }
            XCTAssertFalse(controller.player.currentItem===incumbent)
            XCTAssertEqual(generationPostCount(),before+1)
        } else {
            try await eventually { !controller.isChangingStream && !controller.progressiveCaptionOutputSelected }
            XCTAssertFalse(captions.selected)
            XCTAssertEqual(generationPostCount(),before)
            if outcome=="failure" || outcome=="queued-failure" { XCTAssertTrue(controller.player.currentItem===incumbent) }
            if outcome=="queued" { XCTAssertGreaterThanOrEqual(calls,3,"the existing reopen owner still drains the queued removal") }
        }
    }
    func testBurnRemovalFailureNeverStartsAISubtitles() async throws {
        try await burnHandoff("failure")
    }
    func testBurnRemovalMustAttachBeforeAISubtitlesStart() async throws {
        try await burnHandoff("success")
    }
    func testQueuedRemovalAndNewerOffCannotAdoptOldCaptionIntent() async throws {
        for outcome in ["queued","queued-failure","newer-off"] { try await burnHandoff(outcome) }
    }

    /// A saved text track chosen while a direct-play title's first open is still
    /// waiting on its item. The direct file carries no subtitle renditions, so
    /// only the stream that replaces it can show the track.
    private func chooseSavedSubtitleDuringDirectFirstOpen(replacementRefused: Bool) async throws {
        let decoder = JSONDecoder()
        let decision = try decoder.decode(Decision.self, from: Data("""
        {"fileId":7,"method":"direct_play","playUrl":"/api/v1/files/7/stream","source":{"height":1080,"durationMs":120000},
         "audio":[{"index":0,"codec":"aac","default":true}],
         "subtitles":[{"index":0,"codec":"webvtt","language":"en","default":false,"forced":false,"text":true,"native":true}],"ladder":[]}
        """.utf8))
        let caps = Caps.snapshot(displayPeak: .auto).document
        let player = CaptionHandoffPlayer()
        var created: [Int?] = []
        var held: CheckedContinuation<Void, Error>?
        var readyCalls = 0
        let moveClock: @MainActor (AVPlayer, Int) async -> Bool = { player, ms in
            (player.currentItem as? CaptionHandoffItem)?.time = CMTime(value: Int64(ms), timescale: 1000)
            return true
        }
        let controller = PlayerController(
            player: player, makePlayerItem: { _ in CaptionHandoffItem(asset: AVMutableComposition()) },
            requestPlaybackDecision: { _, _, _, _ in (decision, caps) },
            mediaSelectionPreparation: .init(native: { index, _, _ in
                let carriesTracks = created.count > (replacementRefused ? 1 : 0)
                return .init(hasSubtitleOptions: carriesTracks, apply: { index == nil || carriesTracks })
            }, audio: { _, _ in nil }),
            itemPreparation: .init(ready: { _, _ in
                readyCalls += 1
                if readyCalls == 1 { try await withCheckedThrowingContinuation { held = $0 } }
            }, seek: moveClock), nativeSeek: moveClock,
            releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
            requestHlsSession: { _, _, body in
                created.append(body.subtitle)
                if replacementRefused, created.count == 1 { throw URLError(.badServerResponse) }
                let id = "s\(created.count)"
                return try decoder.decode(HlsStart.self, from: Data("""
                {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8","mediaOriginMs":0,"durationMs":120000,"vod":true}
                """.utf8))
            },
            requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        captionOwners.append(controller.progressiveCaptions)
        let playbackTransport = try XCTUnwrap(transport)
        let model = AppModel(startServices: false, makeAPI: { _ in
            PlurxAPI(origin: "https://captions.test", testTransport: playbackTransport)
        })
        // Other tests may leave the server-first setting stored on this simulator.
        model.subtitleReadiness = .onDemand
        addTeardownBlock { @MainActor in
            held?.resume(throwing: CancellationError())
            held = nil
            (player.currentItem as? CaptionHandoffItem)?.time = .zero
            withExtendedLifetime(model) { controller.stop() }
        }
        controller.start(
            model: model, itemId: 7, fileId: 7, startMs: 0, durationMs: 120000, title: "Early saved choice",
            selection: PrePlaySelection(audioIndex: nil, subtitleIndex: PrePlaySelection.subtitleOff)
        )
        try await eventually { held != nil }
        XCTAssertNotNil(player.currentItem)
        XCTAssertTrue(created.isEmpty, "The title must open by direct play for this case")

        controller.selectSubtitle(0)
        // Long enough for the choice's own reopen to queue behind the open.
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertEqual(controller.selectedSubtitle, 0)
        let release = try XCTUnwrap(held)
        held = nil
        release.resume()

        await controller.loadingTask?.value
        if replacementRefused {
            XCTAssertEqual(created, [0])
            XCTAssertTrue(controller.isPlaybackBlocked, "Nothing has played yet, so the refusal takes the screen")
            XCTAssertEqual(controller.selectedSubtitle, 0, "Try again still owes the viewer this track")
            controller.retryAfterPlaybackFailure()
            try await eventually { created.count == 2 && !controller.isChangingStream }
            try await Task.sleep(for: .milliseconds(150))
            XCTAssertFalse(controller.isPlaybackBlocked)
            XCTAssertEqual(controller.selectedSubtitle, 0)
            XCTAssertEqual(created, [0, 0], "Trying again opens once, with the chosen track")
            return
        }
        try await eventually { !created.isEmpty && !controller.isChangingStream }
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertEqual(controller.selectedSubtitle, 0, "Opening must not turn the viewer's choice off")
        XCTAssertEqual(created, [0], "One replacement stream carries the chosen track")
        XCTAssertNotEqual(controller.surface.surface.detail, "That subtitle track could not be turned on.")
    }

    func testSavedSubtitleChosenDuringDirectFirstOpenSurvivesIt() async throws {
        try await chooseSavedSubtitleDuringDirectFirstOpen(replacementRefused: false)
    }

    func testSavedSubtitleChosenDuringDirectFirstOpenSurvivesARefusedReplacement() async throws {
        try await chooseSavedSubtitleDuringDirectFirstOpen(replacementRefused: true)
    }

    private enum EarlyChoiceOutcome {
        case attached, burnedDefault, attachedNotReady, retried, seek, off, stopped, failed, external, laterReopen
    }

    /// AI captions chosen before the title's first open has settled.
    private func chooseBeforeFirstAttach(_ outcome: EarlyChoiceOutcome) async throws {
        let decoder = JSONDecoder()
        let decision = try decoder.decode(Decision.self, from: Data("""
        {"fileId":7,"method":"transcode","playUrl":"/not-fetched","source":{"height":1080,"durationMs":120000},
         "audio":[{"index":2,"codec":"aac","default":true}],
         "subtitles":[{"index":0,"codec":"ass","language":"en","default":false,"forced":false,"text":true,"native":false}],"ladder":[]}
        """.utf8))
        let caps = Caps.snapshot(displayPeak: .auto).document
        let player = outcome == .seek ? CaptionSeekHandoffPlayer() : CaptionHandoffPlayer()
        var starts = 0, burns: [Int?] = []
        var held: CheckedContinuation<Void, Error>?
        var readyCalls = 0
        let burnsDefault = outcome == .burnedDefault || outcome == .attachedNotReady
        let moveClock: @MainActor (AVPlayer, Int) async -> Bool = { player, ms in
            (player.currentItem as? CaptionHandoffItem)?.time = CMTime(value: Int64(ms), timescale: 1000)
            return true
        }
        let controller = PlayerController(
            player: player, makePlayerItem: { _ in CaptionHandoffItem(asset: AVMutableComposition()) },
            requestPlaybackDecision: { _, _, _, _ in (decision, caps) },
            mediaSelectionPreparation: .init(native: { _, _, _ in
                .init(hasSubtitleOptions: false, apply: { true })
            }, audio: { _, _ in nil }),
            itemPreparation: .init(ready: { _, _ in
                readyCalls += 1
                if outcome == .attachedNotReady, readyCalls == 1 {
                    try await withCheckedThrowingContinuation { held = $0 }
                }
            }, seek: moveClock), nativeSeek: moveClock,
            releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
            requestHlsSession: { _, _, body in
                starts += 1
                burns.append(body.subtitleBurn)
                let id = "s\(starts)"
                if outcome == .retried, starts == 1 { throw URLError(.badServerResponse) }
                if starts == (outcome == .retried ? 2 : 1), outcome != .attachedNotReady {
                    try await withCheckedThrowingContinuation { held = $0 }
                }
                return try decoder.decode(HlsStart.self, from: Data("""
                {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8","mediaOriginMs":0,"durationMs":120000,"vod":true}
                """.utf8))
            },
            requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        let captions = controller.progressiveCaptions
        captionOwners.append(captions)
        let playbackTransport = try XCTUnwrap(transport)
        let model = AppModel(startServices: false, makeAPI: { _ in
            PlurxAPI(origin: "https://captions.test", testTransport: playbackTransport)
        })
        // Stopping past zero writes the final progress; the transport has to
        // outlive that request.
        addTeardownBlock { @MainActor in
            held?.resume(throwing: CancellationError())
            held = nil
            if outcome != .seek { (player.currentItem as? CaptionHandoffItem)?.time = .zero }
            let position = controller.positionForPlaybackStop()
            withExtendedLifetime(model) { controller.stop() }
            guard position > 0 else { return }
            try await self.eventually { !self.fixture.completedProgress.isEmpty }
        }
        controller.start(
            model: model, itemId: 7, fileId: 7, startMs: 0, durationMs: 120000, title: "Early choice",
            selection: PrePlaySelection(
                audioIndex: 2, subtitleIndex: burnsDefault ? 0 : PrePlaySelection.subtitleOff
            )
        )
        if outcome == .retried {
            try await eventually { controller.isPlaybackBlocked }
            controller.retryAfterPlaybackFailure()
        }
        try await eventually { held != nil && captions.aiOptions?.canStart == true }
        XCTAssertEqual(player.currentItem != nil, outcome == .attachedNotReady)
        func posts() -> Int {
            fixture.captured.count { $0.httpMethod == "POST" && $0.url?.path.hasSuffix("/ai-subtitles") == true }
        }
        func sawFailedRemoval() -> Bool {
            controller.surface.surface.detail?.contains("subtitle removal did not attach") == true
        }

        controller.selectAISubtitles()
        // Long enough for an immediate refusal to have settled.
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertFalse(captions.selected)
        XCTAssertEqual(posts(), 0)
        XCTAssertFalse(sawFailedRemoval(), "A stream that has not attached yet is not a failed removal")
        XCTAssertTrue(controller.progressiveCaptionOutputSelected, "The choice stays pending until the stream attaches")

        if outcome == .seek { controller.seek(toMs: 65_000) }
        if outcome == .off { controller.selectSubtitle(nil) }
        if outcome == .stopped { controller.stop() }
        if outcome == .external { player.simulatedExternalPlayback = true }
        let release = try XCTUnwrap(held)
        held = nil
        if outcome == .failed { release.resume(throwing: URLError(.badServerResponse)) } else { release.resume() }

        switch outcome {
        case .attached, .burnedDefault, .attachedNotReady, .retried, .seek, .laterReopen:
            try await eventually { captions.selected && posts() == 1 }
            XCTAssertNil(controller.selectedSubtitle)
            XCTAssertFalse(player.allowsExternalPlayback)
            XCTAssertFalse(sawFailedRemoval())
            if burnsDefault {
                XCTAssertEqual(burns, [0, nil], "Captions start only once the burned subtitle has left the picture")
            }
            if outcome == .seek {
                try await eventually { abs(player.currentTime().seconds - 65) < 0.1 }
            }
            if outcome == .laterReopen {
                let incumbent = player.currentItem
                controller.selectQuality(720)
                try await eventually { player.currentItem !== incumbent && !controller.isChangingStream }
                XCTAssertTrue(captions.selected)
                XCTAssertEqual(posts(), 1, "A later stream change cannot replay the choice")
            }
        case .off, .external:
            try await eventually { player.currentItem != nil && !controller.isChangingStream
                && !controller.progressiveCaptionOutputSelected }
            await controller.loadingTask?.value
            try await Task.sleep(for: .milliseconds(50))
            XCTAssertFalse(captions.selected)
            XCTAssertEqual(posts(), 0)
            if outcome == .external {
                XCTAssertEqual(controller.surface.surface.detail,
                               "Return playback to this device to show progressive captions.")
            }
        case .stopped, .failed:
            try await eventually { !controller.progressiveCaptionOutputSelected }
            try await Task.sleep(for: .milliseconds(150))
            XCTAssertFalse(captions.selected)
            XCTAssertEqual(posts(), 0)
            XCTAssertFalse(sawFailedRemoval())
            if outcome == .failed { XCTAssertTrue(controller.isPlaybackBlocked, "The playback failure stays on screen") }
        }
    }

    func testAIChoiceBeforeFirstAttachStartsOnceStreamAttaches() async throws {
        try await chooseBeforeFirstAttach(.attached)
    }

    func testAIChoiceBeforeFirstAttachWaitsForBurnedDefaultToLeave() async throws {
        try await chooseBeforeFirstAttach(.burnedDefault)
    }

    func testAIChoiceWhileFirstStreamIsNotReadyWaitsForBurnedDefaultToLeave() async throws {
        try await chooseBeforeFirstAttach(.attachedNotReady)
    }

    func testAIChoiceDuringARetriedFirstOpenStartsOnceStreamAttaches() async throws {
        try await chooseBeforeFirstAttach(.retried)
    }

    func testAIChoiceBeforeFirstAttachSurvivesASeek() async throws {
        try await chooseBeforeFirstAttach(.seek)
    }

    func testAIChoiceBeforeFirstAttachIsNotReplayedByALaterReopen() async throws {
        try await chooseBeforeFirstAttach(.laterReopen)
    }

    func testAIChoiceBeforeFirstAttachYieldsToOff() async throws {
        try await chooseBeforeFirstAttach(.off)
    }

    func testAIChoiceBeforeFirstAttachEndsWithThePlayback() async throws {
        try await chooseBeforeFirstAttach(.stopped)
    }

    func testAIChoiceBeforeFirstAttachLeavesAFailedOpenOnScreen() async throws {
        try await chooseBeforeFirstAttach(.failed)
    }

    func testAIChoiceBeforeFirstAttachRefusesExternalPlayback() async throws {
        try await chooseBeforeFirstAttach(.external)
    }

    private func switchFromGeneratedCaptions(
        to index: Int, externalPlayback: Bool = false, refusedWith notice: String? = nil
    ) async throws {
        let decoder = JSONDecoder()
        let decision = try decoder.decode(Decision.self, from: Data("""
        {"fileId":7,"method":"remux","playUrl":"/not-fetched","deliveredDynamicRange":"hdr10",
         "source":{"height":1080,"durationMs":120000},
         "audio":[{"index":2,"codec":"aac","default":true}],
         "subtitles":[
           {"index":0,"codec":"ass","default":false,"forced":false,"text":true,"native":false},
           {"index":1,"codec":"hdmv_pgs_subtitle","default":false,"forced":false,"text":false,"native":false,"overlay":"pgs-v1"},
           {"index":2,"codec":"subrip","default":false,"forced":false,"text":true,"native":true}
         ],"ladder":[]}
        """.utf8))
        let session = try decoder.decode(HlsStart.self, from: Data("""
        {"sessionId":"hdr","playlistUrl":"/hls/hdr/index.m3u8","mediaOriginMs":0,
         "durationMs":120000,"vod":true,"deliveredDynamicRange":"hdr10"}
        """.utf8))
        let player = CaptionHandoffPlayer()
        let caps = Caps.snapshot(displayPeak: .auto).document
        var sessionStarts = 0
        var nativeSelections: [Int?] = []
        let controller = PlayerController(
            player: player, makePlayerItem: { _ in CaptionHandoffItem(asset: AVMutableComposition()) },
            requestPlaybackDecision: { _, _, _, _ in (decision, caps) },
            mediaSelectionPreparation: .init(native: { selection, _, _ in
                .init(hasSubtitleOptions: true, apply: { nativeSelections.append(selection); return true })
            }, audio: { _, _ in nil }),
            itemPreparation: .init(ready: { _, _ in }, seek: { _, _ in true }),
            releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
            requestHlsSession: { _, _, _ in sessionStarts += 1; return session },
            requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        let captions = controller.progressiveCaptions
        captionOwners.append(captions)
        defer {
            // Fixture time only drives the caption window. A zero position
            // keeps stop's detached progress report off the test transport.
            (player.currentItem as? CaptionHandoffItem)?.time = .zero
            controller.stop()
        }
        let playbackTransport = try XCTUnwrap(transport)
        let model = AppModel(startServices: false, makeAPI: { _ in
            PlurxAPI(origin: "https://captions.test", testTransport: playbackTransport)
        })
        controller.start(
            model: model, itemId: 7, fileId: 7, startMs: 0, durationMs: 120000, title: "HDR fixture",
            selection: PrePlaySelection(audioIndex: 2, subtitleIndex: PrePlaySelection.subtitleOff)
        )
        try await eventually { player.currentItem != nil && !controller.isChangingStream && captions.aiOptions != nil }
        let incumbent = try XCTUnwrap(player.currentItem as? CaptionHandoffItem)
        incumbent.time = CMTime(seconds: 65, preferredTimescale: 1000)
        controller.selectAISubtitles()
        try await eventually { captions.window?.cues.count == 1 }
        let window = try XCTUnwrap(captions.window)
        let cue = try XCTUnwrap(window.cues.first)
        let interval = try XCTUnwrap(CaptionRenderWindow.itemInterval(cue, baseMs: window.baseMs, offsetMs: window.offsetMs))
        XCTAssertTrue(interval.contains(65000))
        XCTAssertTrue(controller.progressiveCaptionOutputSelected)
        XCTAssertFalse(player.allowsExternalPlayback)
        XCTAssertEqual(controller.deliveredRange, "hdr10")

        func demandRequests(_ method: String) -> [URLRequest] {
            fixture.captured.filter { $0.httpMethod == method && $0.url?.path.hasSuffix("/operations/" + fixture.operation + "/viewer") == true }
        }
        let selectionCount = nativeSelections.count
        let cueReadCount = fixture.captured.filter { $0.url?.path.hasSuffix("/cues") == true }.count
        player.simulatedExternalPlayback = externalPlayback
        controller.selectSubtitle(index)
        if let notice {
            XCTAssertEqual(controller.surface.surface.detail, notice)
            XCTAssertNil(controller.selectedSubtitle)
            XCTAssertTrue(controller.progressiveCaptionOutputSelected)
            XCTAssertTrue(captions.selected)
            XCTAssertEqual(captions.window?.cues, window.cues)
            XCTAssertFalse(player.allowsExternalPlayback)
            XCTAssertTrue(player.currentItem === incumbent)
            XCTAssertEqual(controller.deliveredRange, "hdr10")
            XCTAssertEqual(nativeSelections.count, selectionCount)
            try await eventually { self.fixture.captured.filter { $0.url?.path.hasSuffix("/cues") == true }.count > cueReadCount }
            XCTAssertTrue(demandRequests("DELETE").isEmpty)
            controller.selectSubtitle(nil)
        }

        let replacement: Int? = notice == nil ? index : nil
        try await eventually { nativeSelections.count == selectionCount + 1 && demandRequests("DELETE").count == 1 }
        XCTAssertEqual(nativeSelections.last, .some(replacement))
        XCTAssertEqual(controller.selectedSubtitle, replacement)
        XCTAssertFalse(controller.progressiveCaptionOutputSelected)
        XCTAssertNil(captions.window)
        XCTAssertTrue(player.allowsExternalPlayback)
        XCTAssertTrue(player.currentItem === incumbent)
        XCTAssertEqual(controller.deliveredRange, "hdr10")
        XCTAssertEqual(sessionStarts, 1)
        XCTAssertFalse(fixture.captured.contains { $0.url?.path.contains("/subtitle-text-translation") == true })
        await captions.retireAndDrain()
        XCTAssertEqual(demandRequests("DELETE").count, 1)
    }

    func testRefusedHDRSubtitlePreservesGeneratedCaptionsUntilOff() async throws {
        try await switchFromGeneratedCaptions(to: 0, refusedWith: PlayerController.hdrSubtitleNotice)
    }

    func testRefusedExternalOverlayPreservesGeneratedCaptionsUntilOff() async throws {
        try await switchFromGeneratedCaptions(
            to: 1, externalPlayback: true, refusedWith: PlayerController.pgsOverlayExternalPlaybackNotice
        )
    }

    func testSupportedNativeSubtitleReplacesGeneratedCaptionsInPlace() async throws {
        try await switchFromGeneratedCaptions(to: 2)
    }

    private enum SavedTrackOutcome { case missingOption, sameNameReplacement, seekDuringSelection, seekDuringCreate, rejectedCreate }

    private func exerciseSavedTrackHandoff(_ outcome: SavedTrackOutcome) async throws {
        fixture.completeOperation = true
        fixture.substituteSavedRendition = outcome == .sameNameReplacement
        let decoder = JSONDecoder()
        let initial = try decoder.decode(Decision.self, from: Data("""
        {"fileId":7,"method":"remux","playUrl":"/fixture","source":{"height":1080,"durationMs":120000},
         "audio":[{"index":2,"codec":"aac","default":true}],"subtitles":[],"ladder":[]}
        """.utf8))
        let saved = SubtitleTrack(index: 3, codec: "webvtt", language: "en", title: "English",
            default: false, forced: false, text: true, native: true, downloadedSubtitleId: fixture.asset)
        var refreshed = initial
        refreshed.subtitles = [saved]
        let seeks = outcome == .seekDuringSelection || outcome == .seekDuringCreate
        let player = seeks ? CaptionSeekHandoffPlayer() : CaptionHandoffPlayer()
        let caps = Caps.snapshot(displayPeak: .nits1000).document
        player.allowsExternalPlayback = true
        var decisions = 0, starts = 0, exactPreparations = 0, nativeCommits = 0
        var allowSaved = outcome == .sameNameReplacement
        weak var previousItem: AVPlayerItem?
        var held: CheckedContinuation<Void, Never>?
        let seekItem: @MainActor (AVPlayer, Int) async -> Bool = { player, ms in
            (player.currentItem as? CaptionHandoffItem)?.time = CMTime(value: Int64(ms), timescale: 1000)
            return true
        }
        let controller = PlayerController(player: player,
            makePlayerItem: { CaptionHandoffItem(asset: AVURLAsset(url: $0)) },
            requestPlaybackDecision: { _, _, _, _ in
                decisions += 1
                if decisions > 1 {
                    XCTAssertEqual(Caps.PresentationContext.admittedDisplay, caps.display,
                        "Refreshing the stored subtitle must retain the display peak of the playing title")
                }
                return (decisions == 1 ? initial : refreshed, caps)
            },
            mediaSelectionPreparation: .init(native: { index, _, _ in
                .init(hasSubtitleOptions: false, apply: { XCTAssertNil(index); return true })
            }, audio: { _, _ in nil }, exactNative: { index, tracks, item in
                XCTAssertFalse(item === previousItem, "The old master can advertise the same option name for another stored ID")
                XCTAssertEqual(tracks.first { $0.index == index }?.downloadedSubtitleId, saved.downloadedSubtitleId)
                exactPreparations += 1
                if outcome == .seekDuringSelection, exactPreparations == 1 {
                    await withCheckedContinuation { held = $0 }
                }
                return .init(hasSubtitleOptions: allowSaved, apply: {
                    if allowSaved { nativeCommits += 1 }
                    return allowSaved
                })
            }),
            itemPreparation: .init(ready: { _, _ in }, seek: seekItem), nativeSeek: seekItem,
            releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
            requestHlsSession: { _, _, body in
                starts += 1
                XCTAssertNil(body.subtitle)
                XCTAssertNil(body.subtitleBurn)
                if starts == 2, outcome == .seekDuringCreate {
                    await withCheckedContinuation { held = $0 }
                }
                if starts == 2, outcome == .rejectedCreate { throw URLError(.cannotCreateFile) }
                return try decoder.decode(HlsStart.self, from: Data("""
                {"sessionId":"s\(starts)","playlistUrl":"/api/v1/hls/s\(starts)/master.m3u8",
                 "mediaOriginMs":0,"durationMs":120000,"vod":true}
                """.utf8))
            }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) })
        let captions = controller.progressiveCaptions
        captions.waitForAIPoll = { _ in try await Task.sleep(for: .milliseconds(10)) }
        captionOwners.append(captions)
        let injected = try XCTUnwrap(transport)
        let model = AppModel(startServices: false, makeAPI: { _ in
            PlurxAPI(origin: "https://captions.test", testTransport: injected)
        })
        defer {
            if !seeks {
                held?.resume()
                (player.currentItem as? CaptionHandoffItem)?.time = .zero
                controller.stop()
            }
        }
        if seeks {
            addTeardownBlock { @MainActor in
                held?.resume()
                held = nil
                let position = controller.positionForPlaybackStop()
                XCTAssertTrue(self.fixture.completedProgress.isEmpty)
                withExtendedLifetime(model) { controller.stop() }
                // A pending seek still owns the final progress write after captions retire.
                guard position > 0 else { return }
                try await self.eventually { !self.fixture.completedProgress.isEmpty }
                let replies = self.fixture.completedProgress
                XCTAssertEqual(replies.count, 1)
                let progress = try XCTUnwrap(replies.first)
                XCTAssertEqual(try self.body(progress)["position_ms"] as? Int, position)
            }
        }
        controller.start(model: model, itemId: 7, fileId: 7, startMs: 0, durationMs: 120000, title: "Saved track",
            selection: PrePlaySelection(audioIndex: 2, subtitleIndex: PrePlaySelection.subtitleOff))
        try await eventually { player.currentItem != nil && !controller.isChangingStream && captions.aiOptions != nil }
        let incumbent = try XCTUnwrap(player.currentItem)
        previousItem = incumbent
        controller.selectAISubtitles()
        if seeks {
            try await eventually { held != nil }
            controller.seek(toMs: 65_000)
            allowSaved = true
            held?.resume()
            held = nil
            try await eventually { abs(player.currentTime().seconds - 65) < 0.1 }
        }
        try await eventually { starts >= 2 && captions.status == "Select the saved subtitle track to try again." }
        let reads = fixture.captured.filter { $0.url?.path.hasSuffix("/cues") == true }.count
        try await eventually { self.fixture.captured.filter { $0.url?.path.hasSuffix("/cues") == true }.count >= reads + 6 }
        XCTAssertEqual(starts, 2)
        XCTAssertEqual(decisions, 2)
        XCTAssertEqual(nativeCommits, 0)
        XCTAssertNil(controller.selectedSubtitle)
        XCTAssertTrue(captions.selected)
        XCTAssertFalse(player.allowsExternalPlayback)
        XCTAssertEqual(captions.window?.cues.first?.text, "A literal <caption> & source clock")
        XCTAssertFalse(fixture.captured.contains { $0.httpMethod == "DELETE" })
        if outcome == .sameNameReplacement {
            XCTAssertEqual(exactPreparations, 0, "The reused display name cannot authorize AVFoundation selection")
            let masterReads = fixture.captured.filter { $0.url?.path == "/api/v1/hls/s2/master.m3u8" }
            XCTAssertEqual(masterReads.count, 1)
            XCTAssertNil(masterReads.first?.value(forHTTPHeaderField: "Authorization"))
        }

        if outcome == .rejectedCreate {
            XCTAssertTrue(player.currentItem === incumbent)
            XCTAssertFalse(controller.isPlaybackBlocked)
            CaptionFixtureProtocol.statusOverrides = ["/cues":404]
        } else {
            previousItem = player.currentItem
            allowSaved = true
            controller.selectSubtitle(saved.index)
        }
        try await eventually { !captions.selected && self.fixture.captured.contains { $0.httpMethod == "DELETE" } }
        XCTAssertNil(captions.window)
        XCTAssertTrue(player.allowsExternalPlayback)
        XCTAssertEqual(starts, outcome == .rejectedCreate ? 2 : 3)
        XCTAssertEqual(nativeCommits, outcome == .rejectedCreate ? 0 : 1)
        XCTAssertEqual(controller.selectedSubtitle, outcome == .rejectedCreate ? nil : saved.index)
        XCTAssertEqual(fixture.captured.filter { $0.httpMethod == "DELETE" }.count, 1)
        if seeks {
            XCTAssertEqual(controller.positionForPlaybackStop(), 65_000)
        }
        if outcome == .sameNameReplacement {
            controller.selectQuality(720)
            try await eventually { starts == 4 && !controller.isChangingStream && controller.selectedSubtitle == nil }
            XCTAssertEqual(fixture.captured.filter { $0.url?.path == "/api/v1/hls/s4/master.m3u8" }.count, 1)
            XCTAssertEqual(nativeCommits, 1, "The decoy must remain Off on a later ordinary reopen")
        }
    }

    func testCompletedCaptionReopensOnceAndManualSavedSelectionKeepsLiveCuesUntilCommit() async throws {
        try await exerciseSavedTrackHandoff(.missingOption)
    }

    func testSavedHandoffRetainsLiveViewerWhenFreshMasterReusesNameForDifferentStoredID() async throws {
        try await exerciseSavedTrackHandoff(.sameNameReplacement)
    }

    func testSavedMasterRequiresOneBoundRenditionInTheVariantGroup() {
        let name = "English · speech, music"
        let row = "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"\(name)\",LANGUAGE=\"en\",URI=\"subs/0/prepared.m3u8?track_id=provider%3A17\""
        func proves(_ rows: [String], group: String = "subs") -> Bool {
            let master = (["#EXTM3U"] + rows + ["#EXT-X-STREAM-INF:BANDWIDTH=1000,SUBTITLES=\"\(group)\"", "index.m3u8"]).joined(separator: "\n")
            return PlayerController.masterProvesStoredRendition(master, id: "provider:17", name: name, language: "en")
        }
        XCTAssertTrue(proves([row]))
        XCTAssertFalse(proves([row, row]))
        XCTAssertFalse(proves([row.replacingOccurrences(of: "?track_id=provider%3A17", with: "")]))
        XCTAssertFalse(proves([row.replacingOccurrences(of: "LANGUAGE=\"en\"", with: "LANGUAGE=\"de\"")]))
        XCTAssertFalse(proves([row], group: "other"))
    }

    func testItemCaptionPollingRetiresMissingOrChangedSourceAndPreservesNewerChoice() {
        let result = AISubtitleOperation(id: "op", state: "complete", progress: 1, trackId: "wanted", trackIndex: 3, route: "audio")
        let after = [SubtitleStream(index: 3, codec: "webvtt", default: false, forced: false, trackId: "wanted")]
        let off = PrePlaySelection.subtitleOff
        func choice(_ started: (String, Int)?, revision: Int) -> Int? {
            ItemSubtitleChange.completed(result, started: started, currentRevision: revision).selectedIndex(off, before: [], after: after)
        }
        XCTAssertEqual(choice(nil, revision: 2), off)
        XCTAssertEqual(choice(("other", 2), revision: 2), off)
        XCTAssertEqual(choice(("op", 2), revision: 3), off)
        XCTAssertEqual(choice(("op", 2), revision: 2), 3)
        let prior = SubtitleStream(index: 3, codec: "webvtt", default: false, forced: false, trackId: "prior")
        let moved = SubtitleStream(index: 4, codec: "webvtt", default: false, forced: false, trackId: "prior")
        for owner: (String, Int)? in [nil, ("op", 2)] {
            let refresh = ItemSubtitleChange.completed(result, started: owner, currentRevision: 3)
            XCTAssertEqual(refresh.selectedIndex(3, before: [prior], after: after + [moved]), 4)
            XCTAssertEqual(refresh.selectedIndex(3, before: [prior], after: after), off)
        }
        XCTAssertTrue(CaptionServiceError(status: 404, code: "not_found").endsAISubtitleOperation)
        XCTAssertTrue(CaptionServiceError(status: 409, code: "source_changed").endsAISubtitleOperation)
        XCTAssertFalse(CaptionServiceError(status: 409, code: "demand_conflict").endsAISubtitleOperation)
        XCTAssertFalse(CaptionServiceError(status: 503, code: "unavailable").endsAISubtitleOperation)
    }

    func testViewerSeekFencesSavedNativeSelectionAfterMasterRefresh() async throws {
        try await exerciseSavedTrackHandoff(.seekDuringSelection)
    }

    func testSeekDuringSavedMasterCreateRetainsDestinationAndLiveSubtitleOwner() async throws {
        try await exerciseSavedTrackHandoff(.seekDuringCreate)
    }

    func testRejectedSavedMasterKeepsIncumbentAndTerminalViewerRestoresAirPlay() async throws {
        try await exerciseSavedTrackHandoff(.rejectedCreate)
    }

    func testSourceChangedHeartbeatRetiresViewerAndReleasesOnce() async throws {
        await configure()
        CaptionFixtureProtocol.statusOverrides = ["/viewer":409]
        XCTAssertTrue(owner.requestAI { _, _ in XCTFail("A revoked viewer cannot adopt a saved track"); return false })
        try await eventually { !self.owner.selected && self.fixture.captured.contains { $0.httpMethod == "DELETE" } }
        XCTAssertNil(owner.window)
        XCTAssertFalse(fixture.captured.contains { $0.url?.path.hasSuffix("/cues") == true })
        XCTAssertEqual(fixture.captured.filter { $0.httpMethod == "DELETE" }.count, 1)
    }

    func testTransientHeartbeatFailureStillReadsPublishedCues() async throws {
        await configure()
        CaptionFixtureProtocol.statusOverrides = ["/viewer":503]
        XCTAssertTrue(owner.requestAI { _, _ in false })
        try await eventually { self.owner.window?.cues.count == 1 }
        XCTAssertTrue(owner.selected)
        XCTAssertTrue(fixture.captured.contains { $0.httpMethod == "PUT" })
        XCTAssertFalse(fixture.captured.contains { $0.httpMethod == "DELETE" })
    }

    func testViewerAccessLossClearsPresentation() async throws {
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in XCTFail("An unauthorized viewer cannot select a track"); return false })
        try await eventually { self.owner.window?.cues.count == 1 }
        CaptionFixtureProtocol.statusOverrides = ["/cues": 403]
        try await eventually { !self.owner.selected }
        XCTAssertNil(owner.window)
    }

    func testStoppedOperationEndsPresentationAndReleasesViewer() async throws {
        fixture.terminalState = "stopped"
        await configure()
        XCTAssertTrue(owner.requestAI { _, _ in XCTFail("A stopped operation cannot select a track"); return false })
        try await eventually { !self.owner.selected && self.fixture.captured.contains { $0.httpMethod == "DELETE" } }
        XCTAssertNil(owner.window)
        XCTAssertEqual(owner.status, "AI subtitles stopped.")
    }

    func testNetworkDrainWaitsForCancelledWorkAndCapturedCleanup() async throws {
        let tasks=CaptionNetworkTasks(),entered=expectation(description:"work entered"),cancelled=expectation(description:"work cancelled"),cleanupEntered=expectation(description:"cleanup entered")
        var finishWork:CheckedContinuation<Void,Never>?,finishCleanup:CheckedContinuation<Void,Never>?
        tasks.run {
            await withTaskCancellationHandler {
                await withCheckedContinuation { finishWork=$0;entered.fulfill() }
            } onCancel:{ cancelled.fulfill() }
        }
        tasks.run(cleanup:true) { await withCheckedContinuation { finishCleanup=$0;cleanupEntered.fulfill() } }
        await fulfillment(of:[entered,cleanupEntered],timeout:2)
        tasks.cancelWork();await fulfillment(of:[cancelled],timeout:2)
        var drainFinished=false
        let drainEntered=expectation(description:"drain entered")
        let drain=Task { drainEntered.fulfill();await tasks.drain();drainFinished=true }
        await fulfillment(of:[drainEntered],timeout:2)
        XCTAssertFalse(drainFinished,"drain must wait while work and cleanup are held")
        XCTAssertEqual(tasks.pendingCount,2,"cancelled work remains owned until it settles")
        let work=try XCTUnwrap(finishWork);work.resume()
        try await eventually { tasks.pendingCount==1 }
        XCTAssertEqual(tasks.pendingCount,1,"best-effort cleanup also belongs to transport retirement")
        XCTAssertFalse(drainFinished,"drain must also await captured cleanup after work settles")
        let cleanup=try XCTUnwrap(finishCleanup);cleanup.resume()
        await drain.value;XCTAssertTrue(drainFinished);XCTAssertEqual(tasks.pendingCount,0)
    }

}

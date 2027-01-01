#if os(tvOS)
import AVFoundation
import XCTest
@testable import plurx

private final class ReplayItem: AVPlayerItem {
    var time = CMTime.zero
    override var status: AVPlayerItem.Status { .readyToPlay }
    override func currentTime() -> CMTime { time }
}

/// The test moves the clock, so nothing here observes one of its own.
private final class ReplayPlayer: AVPlayer {
    private var attached: AVPlayerItem?
    private var observedRate: Float = 0
    override var isExternalPlaybackActive: Bool { false }
    override var currentItem: AVPlayerItem? { attached }
    override func replaceCurrentItem(with item: AVPlayerItem?) { attached = item }
    override var rate: Float { get { observedRate } set { observedRate = newValue } }
    override var timeControlStatus: AVPlayer.TimeControlStatus { observedRate == 0 ? .paused : .playing }
    override func currentTime() -> CMTime { attached?.currentTime() ?? .zero }
    override func play() { observedRate = 1 }
    override func pause() { observedRate = 0 }
    override func addPeriodicTimeObserver(
        forInterval interval: CMTime, queue: DispatchQueue?, using block: @escaping @Sendable (CMTime) -> Void
    ) -> Any { NSObject() }
    override func removeTimeObserver(_ observer: Any) {}
}

/// Answers `subs/{index}.vtt` and nothing else.
private final class ReplayCueHTTP: URLProtocol {
    static var paths: [String] = []
    static var body: String?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let path = request.url?.path ?? "", body = Self.body
        guard path.hasSuffix(".vtt"), let url = request.url else {
            client?.urlProtocol(self, didFailWithError: URLError(.unsupportedURL)); return
        }
        DispatchQueue.main.async { Self.paths.append(path) }
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: url, statusCode: body == nil ? 404 : 200,
                                httpVersion: nil, headerFields: nil)!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data((body ?? "").utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

/// A replay through the production seek and subtitle-selection paths: how many
/// times each route moves the player, and whose choice the subtitles are.
@MainActor
final class SubtitleReplayPlaybackTests: XCTestCase {
    private struct Failure: Error {}

    @MainActor
    private final class Fixture {
        let player = ReplayPlayer()
        /// Where each server session was opened, in milliseconds.
        var creates: [Int] = []
        var seeks: [Int] = []
        var selections: [Int?] = []
        /// Tracks the player fails to turn on.
        var refused: Set<Int> = []
        private(set) var controller: PlayerController!
        private var model: AppModel!

        static let text = #"{"index":2,"codec":"subrip","language":"eng","default":false,"forced":false,"text":true,"native":true}"#
        static let pgs = #"{"index":1,"codec":"hdmv_pgs_subtitle","language":"eng","default":false,"forced":false,"text":false,"native":false,"overlay":"pgs-v1"}"#
        static let styled = #"{"index":0,"codec":"ass","language":"eng","default":false,"forced":false,"text":true,"native":false}"#

        static let forced = #"{"index":3,"codec":"subrip","language":"eng","default":true,"forced":true,"text":true,"native":true}"#
        static let forcedByTitle = #"{"index":3,"codec":"subrip","language":"eng","title":"English (Forced)","default":true,"forced":false,"text":true,"native":true}"#
        static let forcedBurn = #"{"index":4,"codec":"ass","language":"eng","default":true,"forced":true,"text":true,"native":false}"#

        init(method: String, tracks: [String]) throws {
            let decision = try JSONDecoder().decode(Decision.self, from: Data("""
            {"fileId":7,"method":"\(method)","playUrl":"/not-fetched","source":{"height":1080,"durationMs":1200000},
             "audio":[{"index":2,"codec":"aac","language":"eng","default":true}],
             "subtitles":[\(tracks.joined(separator: ","))],"ladder":[]}
            """.utf8))
            let caps = Caps.snapshot(displayPeak: .auto).document
            let move: @MainActor (AVPlayer, Int) async -> Bool = { player, ms in
                (player.currentItem as? ReplayItem)?.time = CMTime(value: Int64(ms), timescale: 1000)
                return true
            }
            controller = PlayerController(
                player: player, makePlayerItem: { _ in ReplayItem(asset: AVMutableComposition()) },
                requestPlaybackDecision: { _, _, _, _ in (decision, caps) },
                mediaSelectionPreparation: .init(native: { [unowned self] index, _, _ in
                    .init(hasSubtitleOptions: true, apply: { self.selections.append(index); return !(index.map(self.refused.contains) ?? false) })
                }, audio: { _, _ in nil }),
                itemPreparation: .init(ready: { _, _ in }, seek: move),
                nativeSeek: { [unowned self] player, ms in self.seeks.append(ms); return await move(player, ms) },
                releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
                requestHlsSession: { [unowned self] _, _, body in
                    self.creates.append(Int((body.start ?? 0) * 1000))
                    let id = "s\(self.creates.count)"
                    return try JSONDecoder().decode(HlsStart.self, from: Data("""
                    {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8","mediaOriginMs":0,"durationMs":1200000,"vod":true}
                    """.utf8))
                },
                requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
            )
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [ReplayCueHTTP.self]
            let transport = URLSession(configuration: config)
            model = AppModel(startServices: false, makeAPI: { _ in
                PlurxAPI(origin: "https://replay.invalid", testTransport: transport)
            })
            model.subtitleReadiness = .onDemand
        }

        func start(subtitle: Int = PrePlaySelection.subtitleOff) async throws {
            controller.start(model: model, itemId: 7, fileId: 7, startMs: 0, durationMs: 1_200_000, title: "Replay",
                             selection: PrePlaySelection(audioIndex: nil, subtitleIndex: subtitle))
            try await until { self.player.currentItem != nil && !self.controller.isChangingStream }
            await controller.loadingTask?.value
            try await play(at: 600_000)
            creates = []; seeks = []; selections = []
        }

        /// Puts the clock somewhere and lets the player and the replay see it.
        func play(at ms: Int) async throws {
            try await until { !self.controller.isChangingStream && self.controller.pendingPlaybackIntentForTesting.targetMs == nil }
            (player.currentItem as? ReplayItem)?.time = CMTime(value: Int64(ms), timescale: 1000)
            await sample()
        }

        /// One tick of the player's own clock observer, with no view anywhere,
        /// and the turn of the main queue the replay sees it on.
        func sample() async {
            controller.makePeriodicPlaybackObservation()()
            await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
        }

        /// The clock runs while waiting, as it would: an executed seek is
        /// settled by media that moves.
        func until(file: StaticString = #filePath, line: UInt = #line, _ condition: () -> Bool) async throws {
            for _ in 0..<500 {
                if condition() { return }
                if player.rate > 0, let item = player.currentItem as? ReplayItem {
                    item.time = item.time + CMTime(value: 10, timescale: 1000)
                }
                try await Task.sleep(for: .milliseconds(10))
            }
            XCTFail("did not settle", file: file, line: line)
            throw Failure()
        }

        func settled() async throws {
            try await until { !self.controller.isChangingStream && self.controller.pendingPlaybackIntentForTesting.targetMs == nil }
            // Long enough for a second seek or reopen to show itself.
            try await Task.sleep(for: .milliseconds(400))
        }

        func stop() {
            (player.currentItem as? ReplayItem)?.time = .zero
            controller.stop()
        }
    }

    override func setUp() async throws {
        ReplayCueHTTP.paths = []
        ReplayCueHTTP.body = nil
    }

    private func fixture(_ method: String, _ tracks: [String]) throws -> Fixture {
        let fixture = try Fixture(method: method, tracks: tracks)
        addTeardownBlock { @MainActor in fixture.stop() }
        return fixture
    }

    func testFirstEnableOnDirectPlayIsOneReopenAtTheReplayStart() async throws {
        let f = try fixture("direct_play", [Fixture.text])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertEqual(f.controller.selectedSubtitle, 2)
        XCTAssertEqual(f.controller.subtitleReplay.pillLabel, SubtitleReplayRules.temporaryPillLabel)
        try await f.settled()
        XCTAssertEqual(f.creates, [570_000])
        XCTAssertEqual(f.seeks, [])

        await f.sample()
        XCTAssertTrue(f.controller.subtitleReplay.isActive)
        try await f.play(at: 600_100)
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertNil(f.controller.selectedSubtitle)
        try await f.until { f.selections.last == .some(nil) }
        try await f.settled()
        XCTAssertEqual(f.creates, [570_000], "turning it off is in place")
        XCTAssertEqual(f.seeks, [])

        // The stream has its renditions now, so the next replay stays in it.
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        XCTAssertEqual(f.creates.count, 1)
        XCTAssertEqual(f.seeks.count, 1)
    }

    func testAnHLSSessionIsOneSeekWithTheTrackSelectedInPlace() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        XCTAssertEqual(f.creates, [])
        XCTAssertEqual(f.seeks, [570_000])
        XCTAssertEqual(f.selections.last, .some(2))
    }

    func testABitmapOverlayIsOneSeekAndNoReopen() async throws {
        let f = try fixture("direct_play", [Fixture.pgs])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertEqual(f.controller.selectedSubtitle, 1)
        try await f.settled()
        XCTAssertTrue(f.controller.pgsOverlayIsActive)
        XCTAssertEqual(f.creates, [])
        XCTAssertEqual(f.seeks, [570_000])
        await f.sample()
        try await f.play(at: 600_100)
        try await f.settled()
        XCTAssertFalse(f.controller.pgsOverlayIsActive)
        XCTAssertEqual(f.creates, [])
        XCTAssertEqual(f.seeks, [570_000])
    }

    func testATrackThatCanOnlyBeBurnedIsNotUsed() async throws {
        let f = try fixture("direct_play", [Fixture.styled])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertNil(f.controller.selectedSubtitle)
        XCTAssertEqual(f.controller.subtitleReplay.pillLabel, SubtitleReplayRules.unavailablePillLabel)
        try await f.settled()
        XCTAssertEqual(f.creates, [])
        XCTAssertEqual(f.seeks, [570_000])
    }

    func testATrackThePlayerCouldNotTurnOnLeavesTheReplayWithoutSubtitles() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        f.refused = [2]
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.until { f.controller.subtitleReplay.state?.subtitles == .unavailable }
        try await f.settled()
        XCTAssertNil(f.controller.selectedSubtitle)
        XCTAssertEqual(f.seeks, [570_000])
    }

    func testAPausedReplayPlaysAndStillMovesOnce() async throws {
        for method in ["direct_play", "remux"] {
            let f = try fixture(method, [Fixture.text])
            try await f.start()
            f.controller.setPlaybackRequested(false)
            XCTAssertTrue(f.controller.startSubtitleReplay())
            XCTAssertTrue(f.controller.wantsPlayback)
            try await f.settled()
            XCTAssertEqual(f.player.rate, 1, method)
            XCTAssertEqual(f.creates + f.seeks, [570_000], method)
        }
    }

    func testAChoiceTheViewerMakesDuringTheReplayStays() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        // The same track, picked in the menu: nothing changes on screen, and
        // it is theirs now.
        f.controller.selectSubtitle(2)
        XCTAssertEqual(f.controller.subtitleReplay.state?.subtitles, .alreadyOn)
        await f.sample()
        try await f.play(at: 600_100)
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertEqual(f.controller.selectedSubtitle, 2)

        f.controller.selectSubtitle(nil)
        try await f.settled()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        f.controller.selectSubtitle(nil)
        XCTAssertEqual(f.controller.subtitleReplay.pillLabel, SubtitleReplayRules.alreadyOnPillLabel)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertNil(f.controller.selectedSubtitle, "Off is theirs too: asking again does not turn a track on")
    }

    func testSubtitlesAlreadyOnAreLeftAlone() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start(subtitle: 2)
        XCTAssertEqual(f.controller.selectedSubtitle, 2)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertEqual(f.controller.subtitleReplay.pillLabel, SubtitleReplayRules.alreadyOnPillLabel)
        try await f.settled()
        await f.sample()
        try await f.play(at: 600_100)
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertEqual(f.controller.selectedSubtitle, 2)
    }

    func testStoppingDropsATemporaryTrackWithTheReplay() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertEqual(f.controller.selectedSubtitle, 2)
        f.stop()
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertNil(f.controller.selectedSubtitle)
    }

    func testAForcedTrackIsReplacedForTheReplayAndPutBack() async throws {
        for forced in [Fixture.forced, Fixture.forcedByTitle] {
            let f = try fixture("remux", [Fixture.text, forced])
            try await f.start(subtitle: 3)
            XCTAssertEqual(f.controller.selectedSubtitle, 3)
            XCTAssertTrue(f.controller.startSubtitleReplay())
            XCTAssertEqual(f.controller.selectedSubtitle, 2)
            XCTAssertEqual(f.controller.subtitleReplay.pillLabel, SubtitleReplayRules.temporaryPillLabel)
            try await f.settled()
            await f.sample()
            try await f.play(at: 590_000)
            XCTAssertTrue(f.controller.startSubtitleReplay(), "asking again keeps what the first replaced")
            try await f.settled()
            await f.sample()
            try await f.play(at: 600_100)
            XCTAssertFalse(f.controller.subtitleReplay.isActive)
            XCTAssertEqual(f.controller.selectedSubtitle, 3)
            try await f.until { f.selections.last == .some(3) }
            try await f.settled()
            XCTAssertEqual(f.creates, [])
            XCTAssertEqual(f.seeks, [570_000, 560_000])
        }
    }

    func testAForcedTrackThatWasBurnedIsBurnedAgain() async throws {
        let f = try fixture("remux", [Fixture.text, Fixture.forcedBurn])
        try await f.start(subtitle: 4)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertEqual(f.controller.selectedSubtitle, 2)
        try await f.settled()
        XCTAssertEqual(f.creates, [570_000])
        await f.sample()
        try await f.play(at: 600_100)
        XCTAssertEqual(f.controller.selectedSubtitle, 4)
        try await f.settled()
        XCTAssertEqual(f.creates.count, 2, "only a new stream can draw it")
        XCTAssertEqual(f.seeks, [])
    }

    func testAForcedTrackSurvivesARefusedReplayTrack() async throws {
        let f = try fixture("remux", [Fixture.text, Fixture.forced])
        try await f.start(subtitle: 3)
        f.refused = [2]
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.until { f.controller.subtitleReplay.state?.subtitles == .unavailable }
        try await f.settled()
        XCTAssertEqual(f.controller.selectedSubtitle, 3)
        XCTAssertEqual(f.selections.last, .some(3))
        XCTAssertEqual(f.seeks, [570_000])
        await f.sample()
        try await f.play(at: 600_100)
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertEqual(f.controller.selectedSubtitle, 3)
    }

    func testATitleThatEndsBelowTheOriginEndsTheReplayWithoutMovingThePlayer() async throws {
        let f = try fixture("remux", [Fixture.text, Fixture.forced])
        try await f.start(subtitle: 3)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        await f.sample()
        let seeks = f.seeks
        f.player.pause()
        f.controller.finishAfterObservedEnd(at: 590_000)
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertEqual(f.controller.selectedSubtitle, 3)
        try await f.until { f.selections.last == .some(3) }
        try await f.settled()
        XCTAssertTrue(f.controller.finished)
        XCTAssertEqual(f.player.rate, 0)
        XCTAssertEqual(f.seeks, seeks)
        XCTAssertEqual(f.creates, [])
    }

    func testATitleThatEndsDoesNotReopenToPutABurnBack() async throws {
        let f = try fixture("remux", [Fixture.text, Fixture.forcedBurn])
        try await f.start(subtitle: 4)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        await f.sample()
        f.player.pause()
        f.controller.finishAfterObservedEnd(at: 590_000)
        try await f.settled()
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertEqual(f.controller.selectedSubtitle, 4)
        XCTAssertTrue(f.controller.finished)
        XCTAssertEqual(f.creates.count, 1, "only the replay's own")
        XCTAssertTrue(f.controller.recipeRevision.needsReopen, "a seek back in draws it again")
    }

    func testThereIsNothingToReplayInTheFirstSecondOrAfterTheEnd() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        try await f.play(at: 500)
        XCTAssertFalse(f.controller.startSubtitleReplay())
        try await f.play(at: 600_000)
        f.controller.finishAfterObservedEnd(at: 1_200_000)
        XCTAssertFalse(f.controller.startSubtitleReplay())
    }

    func testStoppingOrAnotherTitleLeavesNoTemporaryTrack() async throws {
        let f = try fixture("remux", [Fixture.text, Fixture.forced])
        try await f.start(subtitle: 3)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        XCTAssertEqual(f.controller.selectedSubtitle, 2)
        f.stop()
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertEqual(f.controller.selectedSubtitle, 3)

        try await f.start(subtitle: 3)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        f.stop()
        try await f.start()
        XCTAssertFalse(f.controller.subtitleReplay.isActive)
        XCTAssertNil(f.controller.selectedSubtitle, "the next title has its own choice")
    }

    func testOnlyAReplayAsksForCueTimingsAndLaterOnesUseThem() async throws {
        ReplayCueHTTP.body = "WEBVTT\n\n00:09:28.000 --> 00:09:33.000\nWhat was that?\n"
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        for second in 1...30 { try await f.play(at: 600_000 + second * 1_000) }
        try await f.play(at: 600_000)
        XCTAssertEqual(ReplayCueHTTP.paths, [])

        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        XCTAssertEqual(ReplayCueHTTP.paths, ["/api/v1/files/7/subs/2.vtt"])
        XCTAssertEqual(f.seeks, [570_000], "the first replay does not wait for them")

        await f.sample()
        try await f.play(at: 600_100)
        try await f.settled()
        try await f.play(at: 600_000)
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        let snapped = SubtitleReplayRules.snap(targetMs: 570_000, cues: [.init(startMs: 568_000, endMs: 573_000)])
        XCTAssertNotEqual(snapped, 570_000)
        XCTAssertEqual(f.seeks, [570_000, snapped])
        XCTAssertEqual(ReplayCueHTTP.paths.count, 1)
    }

    func testCueTimingsThatFailedAreNotAskedForAgain() async throws {
        let f = try fixture("remux", [Fixture.text])
        try await f.start()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        XCTAssertTrue(f.controller.startSubtitleReplay())
        try await f.settled()
        XCTAssertEqual(ReplayCueHTTP.paths.count, 1)
        XCTAssertTrue(f.controller.subtitleReplay.isActive)
    }

    func testNoTextTrackShowingAsksForNothing() async throws {
        for tracks in [[Fixture.pgs], [Fixture.styled], [Fixture.forced]] {
            let f = try fixture("remux", tracks)
            try await f.start()
            XCTAssertTrue(f.controller.startSubtitleReplay())
            try await f.settled()
        }
        XCTAssertEqual(ReplayCueHTTP.paths, [])
    }

    func testClassificationAsksTheSelectionRoutes() throws {
        let tracks = try [Fixture.styled, Fixture.pgs, Fixture.text].map {
            try JSONDecoder().decode(SubtitleTrack.self, from: Data($0.utf8))
        }
        let kinds = { (range: String?, external: Bool) in
            PlayerController.subtitleReplayTracks(tracks, deliveredRange: range, externalPlayback: external).map(\.kind)
        }
        XCTAssertEqual(kinds("sdr", false), [.burn, .overlay, .text])
        XCTAssertEqual(kinds("sdr", true), [.burn, .text], "an overlay is refused on an external output")
        XCTAssertEqual(kinds("hdr10", false), [.overlay, .text], "a burn that would drop HDR is refused")
        // The setting says "eng" and a track may say "en": one language.
        XCTAssertEqual(PlayerController.subtitleReplayTracks(tracks, deliveredRange: nil, externalPlayback: false).map(\.language),
                       ["en", "en", "en"])
    }
}

final class PlayerSelectHoldTimingTests: XCTestCase {
    func testAShortPressIsATapOnRelease() {
        var timing = PlayerSelectHoldTiming()
        timing.began(at: 10, timed: true)
        XCTAssertFalse(timing.hold(at: 10.9))
        XCTAssertTrue(timing.deliversTap())
        timing.retire()
        XCTAssertFalse(timing.hold(at: 12), "a released press cannot become a hold")
    }

    func testAHoldFiresOnceAndSwallowsOnlyItsRelease() {
        var timing = PlayerSelectHoldTiming()
        timing.began(at: 10, timed: true)
        XCTAssertTrue(timing.hold(at: 11))
        XCTAssertFalse(timing.hold(at: 12))
        // The control's release first, then the recognizer's end.
        XCTAssertFalse(timing.deliversTap())
        timing.retire()
        timing.released()
        XCTAssertTrue(timing.deliversTap(), "an activation without a press is never swallowed")

        // The recognizer's end first.
        timing.began(at: 20, timed: true)
        XCTAssertTrue(timing.hold(at: 21))
        timing.retire()
        XCTAssertFalse(timing.deliversTap())
        timing.released()
        XCTAssertTrue(timing.deliversTap())

        // No control was left to release.
        timing.began(at: 30, timed: true)
        XCTAssertTrue(timing.hold(at: 31))
        timing.retire()
        timing.released()
        XCTAssertTrue(timing.deliversTap())
    }

    func testTheEndOfOnePressLeavesTheNextAlone() {
        var timing = PlayerSelectHoldTiming()
        timing.began(at: 10, timed: true)
        timing.released()
        XCTAssertTrue(timing.hold(at: 11))
    }

    @MainActor
    func testARefusedHoldIsStillATap() async {
        let hold = PlayerSelectHold()
        var asked = 0
        hold.began(at: 10, timed: true)
        hold.hold(at: 11) { asked += 1; return false }
        hold.hold(at: 12) { asked += 1; return true }
        XCTAssertEqual(asked, 1)
        XCTAssertTrue(hold.deliversTap())

        hold.began(at: 20, timed: true)
        hold.hold(at: 21) {
            // Taking it hides the chrome, which retires what is not held.
            hold.retire()
            return true
        }
        hold.ended()
        XCTAssertFalse(hold.deliversTap())

        hold.began(at: 30, timed: true)
        hold.hold(at: 31) { true }
        hold.ended()
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
        XCTAssertTrue(hold.deliversTap())
    }

    func testATapNoControlActedOnIsReportedOnce() {
        var timing = PlayerSelectHoldTiming()
        // The reveal target took focus under a held press and did not fire.
        timing.began(at: 10, timed: true)
        timing.retire()
        XCTAssertTrue(timing.released())
        XCTAssertFalse(timing.released())

        // A control acted on it.
        timing.began(at: 20, timed: true)
        XCTAssertTrue(timing.deliversTap())
        XCTAssertFalse(timing.released())

        // A hold is not a tap, unless there was nothing to replay.
        timing.began(at: 30, timed: true)
        XCTAssertTrue(timing.hold(at: 31))
        XCTAssertFalse(timing.released())
        timing.began(at: 40, timed: true)
        XCTAssertTrue(timing.hold(at: 41))
        timing.refuse()
        XCTAssertTrue(timing.released())

        // A press the player does not time is the platform's.
        timing.began(at: 50, timed: false)
        XCTAssertFalse(timing.released())
    }

    @MainActor
    func testAnUnclaimedTapIsAnsweredAfterTheReleaseAndNeverForAnEarlierPress() async {
        let hold = PlayerSelectHold()
        var answered = 0
        hold.began(at: 10, timed: true)
        hold.ended { answered += 1 }
        XCTAssertEqual(answered, 0, "the control's own activation may still be coming")
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
        XCTAssertEqual(answered, 1)

        hold.began(at: 20, timed: true)
        hold.ended { answered += 1 }
        hold.began(at: 21, timed: true)
        await withCheckedContinuation { done in DispatchQueue.main.async { done.resume() } }
        XCTAssertEqual(answered, 1)
    }

    func testAPressThatLosesItsPlaceNeverFires() {
        var timing = PlayerSelectHoldTiming()
        timing.began(at: 10, timed: true)
        timing.retire()
        XCTAssertFalse(timing.hold(at: 11))
        XCTAssertTrue(timing.deliversTap())

        timing.began(at: 20, timed: true)
        XCTAssertTrue(timing.hold(at: 21))
        timing.reset()
        XCTAssertTrue(timing.deliversTap(), "an inactive app leaves nothing swallowed")
    }

    func testAScrubMenusPanelsAndFailuresKeepThePlatformsPress() {
        for state in PlayerInputState.allCases {
            XCTAssertEqual(PlayerSelectHoldTiming.isTimed(in: state), ![.scrub, .menu, .info, .failed].contains(state), state.rawValue)
        }
        var timing = PlayerSelectHoldTiming()
        timing.began(at: 10, timed: false)
        XCTAssertFalse(timing.hold(at: 12))
        XCTAssertTrue(timing.deliversTap())
    }
}
#endif

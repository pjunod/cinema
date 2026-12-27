import AVFoundation
import XCTest
@testable import plurx

private final class UpgradeItem: AVPlayerItem {
    override var status: AVPlayerItem.Status { .readyToPlay }
    var time = CMTime.zero
    override func currentTime() -> CMTime { time }
}

private final class UpgradePlayer: AVPlayer {
    private var attached: AVPlayerItem?
    private var observedRate: Float = 0
    var external = false
    override var isExternalPlaybackActive: Bool { external }
    override var currentItem: AVPlayerItem? { attached }
    override func replaceCurrentItem(with item: AVPlayerItem?) { attached = item }
    override var rate: Float { get { observedRate } set { observedRate = newValue } }
    override var timeControlStatus: AVPlayer.TimeControlStatus { observedRate == 0 ? .paused : .playing }
    override func currentTime() -> CMTime { attached?.currentTime() ?? .zero }
    override func addPeriodicTimeObserver(
        forInterval interval: CMTime, queue: DispatchQueue?, using block: @escaping @Sendable (CMTime) -> Void
    ) -> Any { NSObject() }
    override func removeTimeObserver(_ observer: Any) {}
    override func play() { observedRate = 1 }
    override func pause() { observedRate = 0 }
}

/// A title opened just after an Apple TV woke was tone-mapped to SDR for its
/// whole run, because the display had not yet reported HDR (2026-12-26).
@MainActor
final class DisplayHDRUpgradeTests: XCTestCase {
    /// A server and a television whose HDR answer the test can change.
    @MainActor private final class Fixture {
        var displayHDR = false
        var displayDolbyVision = false
        var serverDeliversHDR = true
        /// Profile 5 has no HDR10 base: without Dolby Vision it is SDR.
        var needsDolbyVision = false
        var burnedSubtitle = false
        var failedDecisions = 0
        var source = #""hdr":"dolby_vision","#
        var refuseSecondSession = false
        var asked: [PlaybackQuality] = []
        var sessions: [CreateSessionRequest] = []
        var heldDecision: CheckedContinuation<Void, Never>?, holdDecision = 0
        var heldSession: CheckedContinuation<Void, Never>?, holdSession = 0
        let player = UpgradePlayer()
        let model = AppModel(startServices: false)

        func caps() -> DeviceCaps {
            Caps.capsDocument(hevc: true, av1: false, displayHDR: displayHDR, dolbyVision: displayDolbyVision)
        }

        func controller(enabled: Bool = true) -> PlayerController {
            PlayerController(
                player: player, makePlayerItem: { _ in UpgradeItem(asset: AVMutableComposition()) },
                requestPlaybackDecision: { [self] _, _, _, quality in
                    asked.append(quality)
                    let caps = caps()
                    if asked.count == holdDecision { await withCheckedContinuation { heldDecision = $0 } }
                    if failedDecisions > 0, asked.count > 1 {
                        failedDecisions -= 1
                        throw APIError.http(503)
                    }
                    return (try decision(hdr: delivers(caps)), caps)
                },
                mediaSelectionPreparation: .init(native: { _, _, _ in
                    .init(hasSubtitleOptions: false, apply: { true })
                }, audio: { _, _ in nil }),
                itemPreparation: .init(ready: { _, _ in }, seek: { player, ms in
                    (player.currentItem as? UpgradeItem)?.time = CMTime(value: Int64(ms), timescale: 1_000)
                    return true
                }),
                nativeSeek: { player, ms in
                    (player.currentItem as? UpgradeItem)?.time = CMTime(value: Int64(ms), timescale: 1_000)
                    return true
                },
                releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
                requestHlsSession: { [self] _, _, body in
                    sessions.append(body)
                    let number = sessions.count
                    if number == holdSession { await withCheckedContinuation { heldSession = $0 } }
                    if refuseSecondSession, number == 2 { throw APIError.http(409) }
                    let range = body.caps.map(delivers) == true && body.subtitleBurn == nil ? "dolby_vision" : "sdr"
                    return try JSONDecoder().decode(HlsStart.self, from: Data("""
                    {"sessionId":"s\(number)","playlistUrl":"/hls/s\(number)/index.m3u8","mediaOriginMs":0,
                     "durationMs":120000,"vod":true,"deliveredDynamicRange":"\(range)"}
                    """.utf8))
                },
                requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) },
                displayHDR: DisplayHDRSource(
                    claim: { [self] in .init(hdr: displayHDR, dolbyVision: displayHDR && displayDolbyVision) },
                    enabled: enabled, quiet: .milliseconds(30)
                )
            )
        }

        private func delivers(_ caps: DeviceCaps) -> Bool {
            serverDeliversHDR && caps.display.hdr && (!needsDolbyVision || caps.display.dolbyVision)
        }

        private func decision(hdr: Bool) throws -> Decision {
            let subtitle = #"{"index":0,"codec":"ass","default":true,"forced":false,"text":true,"native":false}"#
            return try JSONDecoder().decode(Decision.self, from: Data("""
            {"fileId":7,"method":"\(hdr ? "remux" : "transcode")","playUrl":"/unused",
             "source":{\(source)"videoCodec":"hevc","height":2160,"durationMs":120000},
             "audio":[{"index":1,"codec":"aac","default":true}],"subtitles":[\(burnedSubtitle ? subtitle : "")],"ladder":[],
             "deliveredDynamicRange":"\(hdr ? "dolby_vision" : "sdr")"}
            """.utf8))
        }

        func displayGainsHDR() {
            displayHDR = true
            displayDolbyVision = true
            announce()
        }

        func announce(_ name: Notification.Name = AVPlayer.eligibleForHDRPlaybackDidChangeNotification) {
            NotificationCenter.default.post(name: name, object: nil)
        }
    }

    private func start(_ controller: PlayerController, _ fixture: Fixture, at startMs: Int = 0) {
        addTeardownBlock { @MainActor in
            fixture.heldDecision?.resume(); fixture.heldDecision = nil
            fixture.heldSession?.resume(); fixture.heldSession = nil
            withExtendedLifetime(fixture) { controller.stop() }
        }
        controller.start(model: fixture.model, itemId: 7, fileId: 7, startMs: startMs, durationMs: 120_000,
                         title: "Wake", selection: PrePlaySelection(
                            subtitleIndex: fixture.burnedSubtitle ? 0 : PrePlaySelection.subtitleOff))
    }

    private func startSDR(_ controller: PlayerController, _ fixture: Fixture, at startMs: Int = 0) async throws {
        start(controller, fixture, at: startMs)
        try await eventually { fixture.sessions.count == 1 && fixture.player.currentItem != nil
            && !controller.isChangingStream }
        XCTAssertEqual(controller.deliveredRange, "sdr")
    }

    private func eventually(file: StaticString = #filePath, line: UInt = #line,
                            _ condition: @MainActor () -> Bool) async throws {
        for _ in 0..<400 {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("did not settle", file: file, line: line)
        throw CancellationError()
    }

    /// Long enough for a decision and a reopen the fixture answers at once.
    private func settle() async throws { try await Task.sleep(for: .milliseconds(250)) }

    func testAnSDRPictureMovesToHDROnceWhenTheDisplayGainsHDR() async throws {
        let fixture = Fixture(), controller = fixture.controller()
        try await startSDR(controller, fixture)
        let incumbent = fixture.player.currentItem
        (incumbent as? UpgradeItem)?.time = CMTime(value: 42_000, timescale: 1_000)

        fixture.displayGainsHDR()
        try await eventually { controller.deliveredRange == "dolby_vision" && !controller.isChangingStream }
        XCTAssertFalse(fixture.player.currentItem === incumbent)
        XCTAssertEqual(fixture.sessions.count, 2)
        XCTAssertEqual(fixture.sessions[1].caps?.display.hdr, true)
        XCTAssertEqual(fixture.sessions[1].start, 42, "the stream is replaced where the viewer is")
        XCTAssertEqual(fixture.sessions[1].playbackId, fixture.sessions[0].playbackId)
        XCTAssertTrue(controller.wantsPlayback)

        fixture.announce()
        try await settle()
        XCTAssertEqual(fixture.sessions.count, 2, "one title is replaced at most once")
        XCTAssertEqual(fixture.asked.count, 2)
    }

    func testAPausedPictureStaysPaused() async throws {
        let fixture = Fixture(), controller = fixture.controller()
        try await startSDR(controller, fixture)
        controller.setPlaybackRequested(false)
        fixture.displayGainsHDR()
        try await eventually { controller.deliveredRange == "dolby_vision" && !controller.isChangingStream }
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(fixture.player.rate, 0)
    }

    func testAnAnswerThatArrivesDuringTheFirstOpenIsUsedWhenItSettles() async throws {
        let fixture = Fixture()
        fixture.holdSession = 1
        let controller = fixture.controller()
        start(controller, fixture)
        try await eventually { fixture.heldSession != nil }
        fixture.displayGainsHDR()
        try await settle()
        XCTAssertEqual(fixture.asked.count, 1)
        fixture.heldSession?.resume(); fixture.heldSession = nil
        try await eventually { controller.deliveredRange == "dolby_vision" && !controller.isChangingStream }
        XCTAssertEqual(fixture.sessions.count, 2)
    }

    func testAServerThatStillAnswersSDRIsAskedOnceAndNothingIsReplaced() async throws {
        let fixture = Fixture()
        fixture.serverDeliversHDR = false
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        let incumbent = fixture.player.currentItem
        fixture.displayGainsHDR()
        try await eventually { fixture.asked.count == 2 }
        try await settle()
        fixture.announce()
        try await settle()
        XCTAssertEqual(fixture.asked.count, 2)
        XCTAssertEqual(fixture.sessions.count, 1)
        XCTAssertTrue(fixture.player.currentItem === incumbent)
    }

    func testARefusedReplacementKeepsTheSDRPictureAndIsNotRepeated() async throws {
        let fixture = Fixture()
        fixture.refuseSecondSession = true
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        let incumbent = fixture.player.currentItem
        fixture.displayGainsHDR()
        try await eventually { fixture.sessions.count == 2 && !controller.isChangingStream }
        try await settle()
        fixture.announce()
        try await settle()
        XCTAssertEqual(fixture.sessions.count, 2)
        XCTAssertTrue(fixture.player.currentItem === incumbent)
        XCTAssertEqual(controller.deliveredRange, "sdr")
        XCTAssertFalse(controller.isPlaybackBlocked)
        XCTAssertEqual(fixture.player.rate, 1)
        XCTAssertEqual(controller.decision?.deliveredDynamicRange, "sdr", "the refused decision is rolled back")
        controller.selectQuality(720)
        try await eventually { fixture.sessions.count == 3 && !controller.isChangingStream }
        XCTAssertEqual(fixture.sessions[2].caps?.display.hdr, false, "with the claim it was made for")
    }

    func testAChoiceQueuedDuringARefusedReplacementUsesTheRestoredDecision() async throws {
        let fixture = Fixture()
        fixture.refuseSecondSession = true
        fixture.holdSession = 2
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        fixture.displayGainsHDR()
        try await eventually { fixture.heldSession != nil }
        controller.selectQuality(720)
        try await settle()
        XCTAssertEqual(fixture.sessions.count, 2)
        fixture.heldSession?.resume(); fixture.heldSession = nil
        try await eventually { fixture.sessions.count == 3 && !controller.isChangingStream }
        XCTAssertEqual(fixture.sessions[2].height, 720, "the viewer's choice is not lost")
        XCTAssertEqual(fixture.sessions[2].caps?.display.hdr, false, "nor asked against the refused decision")
        XCTAssertEqual(controller.deliveredRange, "sdr")
        XCTAssertFalse(controller.isPlaybackBlocked)
    }

    func testDolbyVisionArrivingAfterHDRIsAskedForAgain() async throws {
        let fixture = Fixture()
        fixture.needsDolbyVision = true
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        fixture.displayHDR = true
        fixture.announce()
        try await eventually { fixture.asked.count == 2 }
        try await settle()
        XCTAssertEqual(fixture.asked.count, 2)
        XCTAssertEqual(controller.deliveredRange, "sdr")
        fixture.displayDolbyVision = true
        fixture.announce(.AVPlayerAvailableHDRModesDidChange)
        try await eventually { controller.deliveredRange == "dolby_vision" && !controller.isChangingStream }
        XCTAssertEqual(fixture.sessions.count, 2)
    }

    func testAFailedRequestIsRetriedWithinABound() async throws {
        let fixture = Fixture()
        fixture.failedDecisions = 2
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        fixture.displayGainsHDR()
        try await eventually { controller.deliveredRange == "dolby_vision" && !controller.isChangingStream }
        XCTAssertEqual(fixture.asked.count, 4)

        let failing = Fixture()
        failing.failedDecisions = .max
        let other = failing.controller()
        try await startSDR(other, failing)
        failing.displayGainsHDR()
        try await eventually { failing.asked.count == 1 + DisplayHDRUpgradeState.askLimit }
        try await settle()
        XCTAssertEqual(failing.asked.count, 1 + DisplayHDRUpgradeState.askLimit)
        XCTAssertFalse(other.isPlaybackBlocked)
    }

    func testEveryKindOfHDRSourceIsUpgraded() async throws {
        for source in [#""hdr":"hdr10plus","#, #""hdr":"hdr10","#, #""hdr":"hlg","#, #""hdrFormat":"HDR10+","#] {
            let fixture = Fixture()
            fixture.source = source
            let controller = fixture.controller()
            try await startSDR(controller, fixture)
            fixture.displayGainsHDR()
            try await eventually { fixture.sessions.count == 2 }
        }
    }

    func testABurnedSubtitleIsNotTradedForHDR() async throws {
        let fixture = Fixture()
        fixture.burnedSubtitle = true
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        XCTAssertEqual(fixture.sessions[0].subtitleBurn, 0)
        fixture.displayGainsHDR()
        try await eventually { fixture.asked.count == 2 }
        try await settle()
        XCTAssertEqual(fixture.sessions.count, 1)
        XCTAssertEqual(controller.selectedSubtitle, 0)
    }

    /// The server's own SDR answer to an HDR claim is not the display's doing.
    func testSDRDeliveredToAnHDRDisplayIsLeftAlone() async throws {
        let fixture = Fixture()
        fixture.displayHDR = true
        fixture.displayDolbyVision = true
        fixture.serverDeliversHDR = false
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        fixture.serverDeliversHDR = true
        fixture.announce()
        try await settle()
        XCTAssertEqual(fixture.asked.count, 1)
        XCTAssertEqual(fixture.sessions.count, 1)
    }

    func testAChoiceMadeWhileAskingGetsItsOwnAnswer() async throws {
        let fixture = Fixture()
        fixture.holdDecision = 2
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        fixture.displayGainsHDR()
        try await eventually { fixture.heldDecision != nil }
        controller.selectQuality(720)
        try await eventually { fixture.sessions.count == 2 && !controller.isChangingStream }
        fixture.heldDecision?.resume(); fixture.heldDecision = nil
        try await eventually { controller.deliveredRange == "dolby_vision" && !controller.isChangingStream }
        XCTAssertEqual(fixture.asked.last, .p720)
        XCTAssertEqual(fixture.sessions.last?.height, 720)
    }

    func testStoppingWhileAskingReplacesNothing() async throws {
        let fixture = Fixture()
        fixture.holdDecision = 2
        let controller = fixture.controller()
        try await startSDR(controller, fixture)
        fixture.displayGainsHDR()
        try await eventually { fixture.heldDecision != nil }
        controller.stop()
        fixture.heldDecision?.resume(); fixture.heldDecision = nil
        try await settle()
        XCTAssertEqual(fixture.sessions.count, 1)
    }

    func testPicturesThatAreNotTheDisplaysDoingAreLeftAlone() async throws {
        for reason in ["sdr source", "external", "not enabled", "display still SDR"] {
            let fixture = Fixture()
            if reason == "sdr source" { fixture.source = "" }
            let controller = fixture.controller(enabled: reason != "not enabled")
            try await startSDR(controller, fixture)
            fixture.player.external = reason == "external"
            if reason == "display still SDR" { fixture.announce() } else { fixture.displayGainsHDR() }
            try await settle()
            XCTAssertEqual(fixture.asked.count, 1, reason)
            XCTAssertEqual(fixture.sessions.count, 1, reason)
        }
    }
}

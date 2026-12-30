import XCTest
@testable import plurx

/// Window scheduling, seek and cancel, and cue time mapping for captions
/// recognized on the device. The recognizer and server are stand-ins.
final class DeviceCaptionScheduleTests: XCTestCase {
    private func schedule(_ window: DeviceCaptionWindow) -> DeviceCaptionSchedule {
        var value = DeviceCaptionSchedule()
        _ = value.completed(window)
        return value
    }

    func testStartsJustBeforeThePlayheadAndStaysInsideTheFile() {
        let empty = DeviceCaptionSchedule()
        XCTAssertEqual(empty.next(positionMs: 2_000, durationMs: 600_000, horizonMs: 90_000),
                       DeviceCaptionWindow(fromMs: 0, durationMs: 30_000))
        XCTAssertEqual(empty.next(positionMs: 100_000, durationMs: 600_000, horizonMs: 90_000),
                       DeviceCaptionWindow(fromMs: 95_000, durationMs: 30_000))
        XCTAssertEqual(empty.next(positionMs: 599_000, durationMs: 600_000, horizonMs: 90_000),
                       DeviceCaptionWindow(fromMs: 594_000, durationMs: 6_000))
        XCTAssertNil(empty.next(positionMs: 0, durationMs: 0, horizonMs: 90_000))
        XCTAssertNil(empty.next(positionMs: 0, durationMs: 600_000, horizonMs: 0))
    }

    func testExtendsWithOverlapUntilTheHorizonThenIdles() {
        var value = schedule(DeviceCaptionWindow(fromMs: 0, durationMs: 30_000))
        let second = value.next(positionMs: 1_000, durationMs: 600_000, horizonMs: 90_000)
        XCTAssertEqual(second, DeviceCaptionWindow(fromMs: 28_000, durationMs: 30_000))
        XCTAssertEqual(value.completed(second!), 29_000)
        XCTAssertEqual(value.covered, 0..<58_000)
        let third = value.next(positionMs: 1_000, durationMs: 600_000, horizonMs: 90_000)!
        _ = value.completed(third)
        let fourth = value.next(positionMs: 1_000, durationMs: 600_000, horizonMs: 90_000)!
        _ = value.completed(fourth)
        XCTAssertNil(value.next(positionMs: 1_000, durationMs: 600_000, horizonMs: 90_000))
        XCTAssertNotNil(value.next(positionMs: 30_000, durationMs: 600_000, horizonMs: 90_000))
        XCTAssertNil(schedule(DeviceCaptionWindow(fromMs: 0, durationMs: 20_000))
            .next(positionMs: 19_000, durationMs: 20_000, horizonMs: 90_000))
    }

    func testFallingBehindRestartsAtThePlayhead() {
        let value = schedule(DeviceCaptionWindow(fromMs: 0, durationMs: 30_000))
        XCTAssertEqual(value.next(positionMs: 80_000, durationMs: 600_000, horizonMs: 90_000)?.fromMs, 75_000)
    }

    func testSeekKeepsCoveredOrInFlightAudioAndDropsTheRest() {
        var value = schedule(DeviceCaptionWindow(fromMs: 0, durationMs: 30_000))
        XCTAssertFalse(value.seek(to: 12_000, inFlight: nil))
        XCTAssertFalse(value.seek(to: 40_000, inFlight: DeviceCaptionWindow(fromMs: 28_000, durationMs: 30_000)))
        XCTAssertTrue(value.seek(to: 300_000, inFlight: DeviceCaptionWindow(fromMs: 28_000, durationMs: 30_000)))
        XCTAssertNil(value.covered)
        XCTAssertEqual(value.next(positionMs: 300_000, durationMs: 600_000, horizonMs: 90_000)?.fromMs, 295_000)
    }

    func testPressureShortensTheHorizonAndSpeedLengthensIt() {
        XCTAssertEqual(DeviceCaptionPressure.from(thermal: .fair, lowPower: false), .normal)
        XCTAssertEqual(DeviceCaptionPressure.from(thermal: .serious, lowPower: false), .constrained)
        XCTAssertEqual(DeviceCaptionPressure.from(thermal: .nominal, lowPower: true), .constrained)
        XCTAssertEqual(DeviceCaptionPressure.from(thermal: .critical, lowPower: false), .paused)
        XCTAssertEqual(DeviceCaptionSchedule.horizonMs(rate: 1, pressure: .normal), 90_000)
        XCTAssertEqual(DeviceCaptionSchedule.horizonMs(rate: 0, pressure: .constrained), 45_000)
        XCTAssertEqual(DeviceCaptionSchedule.horizonMs(rate: 2, pressure: .normal), 180_000)
        XCTAssertEqual(DeviceCaptionSchedule.horizonMs(rate: 1, pressure: .paused), 0)
    }

    func testOverlappingCuesMeetAtTheSeam() {
        func cue(_ id: String, _ start: Int, _ end: Int) -> CaptionCue {
            CaptionCue(cueId: id, startMs: start, endMs: end, text: id)
        }
        let merged = DeviceCaptionSchedule.merge(
            [cue("a", 27_000, 28_000), cue("b", 29_200, 29_900)],
            [cue("a2", 28_000, 28_200), cue("b2", 29_200, 30_000)], seamMs: 29_000)
        XCTAssertEqual(merged.map(\.cueId), ["a", "b2"])
        XCTAssertEqual(DeviceCaptionSchedule.merge([cue("a", 0, 1)], [], seamMs: nil), [])
    }

    func testCueTimesMoveOntoTheFilmClock() {
        let words = [
            DeviceWord(startMs: 500, endMs: 900, text: "Ask "),
            DeviceWord(startMs: 900, endMs: 1_400, text: "not."),
            DeviceWord(startMs: 1_600, endMs: 2_000, text: "Ask "),
            DeviceWord(startMs: 4_000, endMs: 4_300, text: "again"),
        ]
        let cues = DeviceCaptionCues.cues(words: words, window: DeviceCaptionWindow(fromMs: 60_000, durationMs: 30_000))
        XCTAssertEqual(cues.map(\.text), ["Ask not.", "Ask", "again"])
        XCTAssertEqual(cues.map(\.startMs), [60_500, 61_600, 64_000])
        XCTAssertEqual(cues.map(\.endMs), [61_500, 62_600, 65_000])
        // The render path then applies the item's base and the audio offset.
        XCTAssertEqual(CaptionRenderWindow.itemInterval(cues[0], baseMs: 60_000, offsetMs: 250), 750..<1_750)
    }

    func testLanguageAndStoredTrackRules() {
        XCTAssertEqual(DeviceCaptionLanguage.normalized("ger"), "de")
        XCTAssertEqual(DeviceCaptionLanguage.normalized("en-US"), "en")
        XCTAssertNil(DeviceCaptionLanguage.normalized("und"))
        XCTAssertNil(DeviceCaptionLanguage.normalized(nil))
        func track(_ language: String?, forced: Bool = false) -> SubtitleTrack {
            SubtitleTrack(index: 0, codec: "subrip", language: language, title: nil,
                          default: false, forced: forced, text: true)
        }
        func fits(_ tracks: [SubtitleTrack]) -> Bool {
            DeviceCaptionLanguage.storedTrackFits(tracks, spoken: "eng", preferred: "fre")
        }
        XCTAssertFalse(fits([]))
        XCTAssertTrue(fits([track("en")]))
        XCTAssertTrue(fits([track("fra")]))
        XCTAssertTrue(fits([track(nil)]))
        XCTAssertFalse(fits([track("eng", forced: true)]))
        XCTAssertFalse(fits([track("jpn")]))
    }

    func testWavReaderTakesOnlyTheServersFormat() throws {
        var wav = Data("RIFF".utf8)
        func le32(_ value: UInt32) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
        func le16(_ value: UInt16) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }
        wav += le32(40) + Data("WAVEfmt ".utf8) + le32(16) + le16(1) + le16(1) + le32(16_000)
        wav += le32(32_000) + le16(2) + le16(16) + Data("data".utf8) + le32(4) + Data([1, 0, 2, 0])
        XCTAssertEqual(try DeviceCaptionAudio.samples(wav: wav), Data([1, 0, 2, 0]))
        XCTAssertEqual(try DeviceCaptionAudio.buffer(wav: wav).frameLength, 2)
        XCTAssertThrowsError(try DeviceCaptionAudio.samples(wav: wav.prefix(46)))
    }
}

@MainActor
final class DeviceCaptionSessionTests: XCTestCase {
    private final class World {
        var position = 0
        var fetched: [DeviceCaptionWindow] = []
        var block = false
        var cancelled = 0
        var failing = false
        var installs = 0
        var waits: [Double] = []
    }

    private func source(_ world: World, audio: Int = 0, language: String? = "en",
                        support: DeviceSpeechSupport = .installed(Locale(identifier: "en_US"))) -> DeviceCaptionSession.Source {
        var backend = DeviceCaptionBackend(
            support: { _ in support },
            install: { _, _ in await MainActor.run { world.installs += 1 } },
            fetch: { _, _, window in
                await MainActor.run { world.fetched.append(window) }
                if await MainActor.run(body: { world.failing }) { throw DeviceCaptionFetchError.failed(status: 500) }
                if await MainActor.run(body: { world.block }) {
                    do { try await Task.sleep(for: .seconds(30)) } catch {
                        await MainActor.run { world.cancelled += 1 }
                        throw error
                    }
                }
                return Data()
            },
            transcribe: { _, _ in [DeviceWord(startMs: 1_000, endMs: 2_000, text: "words")] })
        backend.pressure = { .normal }
        backend.wait = { seconds in
            await MainActor.run { world.waits.append(seconds) }
            try await Task.sleep(for: .milliseconds(5))
        }
        backend.languages = { DeviceCaptionLanguage.codes(["en_US", "en_GB", "ar_SA"]) }
        return DeviceCaptionSession.Source(
            fileId: 1, audioIndex: audio, language: language, durationMs: { 600_000 },
            sample: { .init(position: world.position, base: 0, rate: 1, audioOffsetMs: 250) },
            current: { true }, backend: backend)
    }

    private func settle(_ condition: @escaping () -> Bool) async throws {
        for _ in 0..<400 where !condition() { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertTrue(condition())
    }

    func testTranscribesAheadThenPublishesFilmTimedCues() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world))
        XCTAssertNil(session.window)
        session.start()
        try await settle { world.fetched.count == 4 && session.window?.cues.count == 4 }
        XCTAssertEqual(world.fetched.map(\.fromMs), [0, 28_000, 56_000, 84_000])
        XCTAssertEqual(session.window?.cues.first?.startMs, 1_000)
        XCTAssertEqual(session.window?.offsetMs, 250)
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(world.fetched.count, 4, "a full horizon idles, paused or playing")
        session.deselect()
        XCTAssertNil(session.window)
    }

    func testSeekCancelsTheWindowInFlightAndRestartsAtTheDestination() async throws {
        let world = World(), session = DeviceCaptionSession()
        world.block = true
        session.configure(source(world))
        session.start()
        try await settle { world.fetched.count == 1 }
        world.block = false
        world.position = 300_000
        session.mediaChanged(seek: true, positionMs: 300_000)
        try await settle { world.cancelled == 1 && world.fetched.count >= 2 }
        XCTAssertEqual(world.fetched[1].fromMs, 295_000)
        session.retire()
        XCTAssertFalse(session.selected)
    }

    func testDeselectCancelsAndNothingIsPublishedAfterwards() async throws {
        let world = World(), session = DeviceCaptionSession()
        world.block = true
        session.configure(source(world))
        session.start()
        try await settle { world.fetched.count == 1 }
        session.deselect()
        try await settle { world.cancelled == 1 }
        XCTAssertNil(session.window)
        XCTAssertNil(session.notice)
    }

    func testAnotherSoundtrackStartsAfresh() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world))
        session.start()
        try await settle { world.fetched.count == 4 }
        session.configure(source(world, audio: 1))
        XCTAssertTrue(session.selected)
        XCTAssertNil(session.window)
        try await settle { world.fetched.count == 8 }
        session.configure(source(world, audio: 2, language: nil))
        XCTAssertFalse(session.selected)
    }

    /// The player lags behind a seek and then plays past the destination.
    func testASeekThePlayerNeverSamplesNearTheDestinationKeepsFollowing() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world))
        session.start()
        try await settle { world.fetched.count == 4 }
        session.mediaChanged(seek: true, positionMs: 300_000)
        world.position = 310_000
        try await settle { world.fetched.contains { $0.fromMs >= 300_000 } }
        world.position = 500_000
        try await settle { world.fetched.contains { $0.fromMs <= 500_000 && $0.endMs > 500_000 } }
    }

    func testASeekThenANudgeInsideTheWindowInFlightKeepsFollowing() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world))
        session.start()
        try await settle { world.fetched.count == 4 }
        world.block = true
        session.mediaChanged(seek: true, positionMs: 300_000)
        try await settle { world.fetched.count == 5 }
        world.block = false
        session.mediaChanged(seek: true, positionMs: 310_000)
        world.position = 500_000
        session.mediaChanged(seek: true, positionMs: 310_000)
        session.configure(source(world))
        try await settle { world.fetched.contains { $0.fromMs <= 500_000 && $0.endMs > 500_000 } }
    }

    func testPersistentFailureRetriesOnTheLadderThenStopsVisibly() async throws {
        let world = World(), session = DeviceCaptionSession()
        world.failing = true
        session.configure(source(world))
        session.start()
        try await settle { !session.selected }
        XCTAssertEqual(world.waits, [1, 2, 4])
        XCTAssertEqual(world.fetched.count, 4)
        XCTAssertTrue(session.notice?.hasPrefix("Captions on this device stopped") == true)
    }

    func testASoundtrackChangeNeverDownloadsAModel() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world))
        session.start()
        try await settle { world.fetched.count == 4 }
        session.configure(source(world, audio: 1, language: "de",
                                 support: .downloadable(Locale(identifier: "de_DE"))))
        try await settle { !session.selected }
        XCTAssertEqual(world.installs, 0)
        XCTAssertNotNil(session.notice)
        session.start()
        try await settle { world.installs == 1 }
    }

    func testAnUntaggedSoundtrackOffersTheRecognizersLanguages() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world, language: nil))
        try await settle { session.languages == ["ar", "en"] }
    }

    func testThePlayerSaysWhatDeviceCaptionsReport() async throws {
        let world = World(), controller = PlayerController()
        controller.deviceCaptions.configure(source(world, support: .unavailable("No recognizer here.")))
        controller.deviceCaptions.start()
        try await settle { controller.surface.surface.detail == "No recognizer here." }
        XCTAssertEqual(controller.surface.surface.source, "degraded_notice")
    }

    func testOfflineAndSharedPlaybackAreExcludedAndDirectPlayHasNoOffset() {
        func eligible(_ method: String?, shared: Bool = false) -> Bool {
            PlayerController.deviceCaptionsEligible(fileId: 7, decisionMethod: method, shared: shared)
        }
        XCTAssertTrue(eligible("direct_play"))
        XCTAssertFalse(eligible("offline"))
        XCTAssertFalse(eligible("direct_play", shared: true))
        XCTAssertFalse(eligible(nil))
        XCTAssertEqual(PlayerController.deviceCaptionOffsetMs(direct: true, decided: 250), 0)
        XCTAssertEqual(PlayerController.deviceCaptionOffsetMs(direct: false, decided: 250), 250)
    }

    /// Results that never end must not hold a window that consumed no audio.
    func testAWindowThatFeedsNothingNeverWaitsForResults() async throws {
        let never = Task<[DeviceWord], Error> {
            await withCheckedContinuation { (_: CheckedContinuation<Void, Never>) in }
            return []
        }
        var finished = false
        let run = Task { @MainActor in
            _ = try await DeviceSpeechEngine.drain(never, feed: { false }, abandon: {})
            finished = true
        }
        try await settle { finished }
        run.cancel()
    }

    /// Only `SFSpeechRecognizer.requestAuthorization` uses the speech key.
    func testNoSpeechPermissionIsDeclaredOrRequested() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("..")
        for path in ["project.yml", "Sources/DeviceSpeechEngine.swift", "Sources/DeviceCaptionSession.swift"] {
            let text = try String(contentsOf: root.appendingPathComponent(path), encoding: .utf8)
            XCTAssertFalse(text.contains("NSSpeechRecognitionUsageDescription"), path)
            XCTAssertFalse(text.contains("requestAuthorization"), path)
        }
    }

    func testAnUnavailableRecognizerSaysWhyAndFetchesNothing() async throws {
        let world = World(), session = DeviceCaptionSession()
        session.configure(source(world, support: .unavailable("No recognizer here.")))
        session.start()
        try await settle { session.notice == "No recognizer here." }
        XCTAssertTrue(world.fetched.isEmpty)
    }
}

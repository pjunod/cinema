import Foundation
import XCTest
@testable import plurx

// MARK: - Fixtures

/// Every control request the stub server saw.
///
/// A class with a lock rather than a static var because `startLoading()` runs
/// on URLSession's own queue while the test reads from the main actor — which
/// is the whole point of these tests.
private final class ControlExchangeLog: @unchecked Sendable {
    private let lock = NSLock()
    private var requests: [ControlRequest] = []
    private var echoes: [String?] = []
    private var subtitleResponses: [String: Int] = [:]

    func append(_ request: ControlRequest, echo: String?) {
        lock.lock()
        defer { lock.unlock() }
        requests.append(request)
        echoes.append(echo)
    }

    func all() -> [ControlRequest] {
        lock.lock()
        defer { lock.unlock() }
        return requests
    }
    func firstEcho() -> String? { lock.lock(); defer { lock.unlock() }; return echoes.first ?? nil }

    func recordResponse(_ response: ControlResponse) {
        lock.lock()
        defer { lock.unlock() }
        if let state = response.delivery?.subtitleReadiness, subtitleResponses[state] == nil {
            subtitleResponses[state] = response.acceptedSequence
        }
    }

    func firstResponse(withReadiness state: String) -> Int? {
        lock.lock()
        defer { lock.unlock() }
        return subtitleResponses[state]
    }

    func reset() {
        lock.lock()
        defer { lock.unlock() }
        requests = []
        echoes = []
        subtitleResponses = [:]
    }
}

private let controlExchanges = ControlExchangeLog()

/// What the stub server answers with. `none` unless a test says otherwise,
/// because every node in the fleet answers `none` today.
private final class ControlAnswer: @unchecked Sendable {
    private let lock = NSLock()
    private var value = ControlAction(type: "none")
    private var readiness: String?
    private var preparation: String?

    func set(_ action: ControlAction) {
        lock.lock()
        defer { lock.unlock() }
        value = action
    }

    func get() -> ControlAction {
        lock.lock()
        defer { lock.unlock() }
        return value
    }

    func setReadiness(_ readiness: String?) {
        lock.lock()
        defer { lock.unlock() }
        self.readiness = readiness
    }

    func setPreparation(_ preparation: String?) {
        lock.lock()
        defer { lock.unlock() }
        self.preparation = preparation
    }

    func delivery() -> ControlDelivery? {
        lock.lock()
        defer { lock.unlock() }
        guard readiness != nil || preparation != nil else { return nil }
        return ControlDelivery(subtitleReadiness: readiness, preparation: preparation)
    }
}

private let controlAnswer = ControlAnswer()

/// Holds the actual callback scheduled by the production session so the
/// main-actor queue race is deterministic rather than dependent on timing.
private final class SubtitleCallbackQueue: @unchecked Sendable {
    private let lock = NSLock()
    private var callbacks: [@MainActor @Sendable () -> Void] = []

    func append(_ callback: @escaping @MainActor @Sendable () -> Void) {
        lock.lock()
        defer { lock.unlock() }
        callbacks.append(callback)
    }

    func takeAll() -> [@MainActor @Sendable () -> Void] {
        lock.lock()
        defer { lock.unlock() }
        let batch = callbacks
        callbacks.removeAll()
        return batch
    }

    func take() -> (@MainActor @Sendable () -> Void)? {
        lock.lock()
        defer { lock.unlock() }
        return callbacks.isEmpty ? nil : callbacks.removeFirst()
    }
}

/// Holds one exchange open so a test can stage a race that is otherwise
/// unstageable: an old reporter's response landing after the next session has
/// already begun. The answer is captured before the wait, so the held
/// response carries what the server said when the request arrived.
private final class ControlGate: @unchecked Sendable {
    private let semaphore = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var armed = false

    func arm() {
        lock.lock()
        defer { lock.unlock() }
        armed = true
    }

    func waitIfArmed(onHold: () -> Void = {}) {
        lock.lock()
        let holding = armed
        if holding { armed = false }
        lock.unlock()
        if holding {
            onHold()
            _ = semaphore.wait(timeout: .now() + 5)
        }
    }

    func release() { semaphore.signal() }

    func reset() {
        lock.lock()
        defer { lock.unlock() }
        armed = false
    }
}

private let controlGate = ControlGate()

/// One-shot owner handoff used to prove an ask does not wait on the new
/// owner's unrelated sequence space.
private final class ControlOwnerChange: @unchecked Sendable {
    private let lock = NSLock()
    private var armed = false

    func arm() { lock.lock(); armed = true; lock.unlock() }
    func reset() { lock.lock(); armed = false; lock.unlock() }
    func take(sequence: Int) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard armed, sequence > 1 else { return false }
        armed = false
        return true
    }
}

private let controlOwnerChange = ControlOwnerChange()

/// Accepts every exchange the way the server does, and records what it carried.
private final class ControlExchangeURLProtocol: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let url = request.url,
              let decoded = try? PlaybackControl.decoder.decode(
                  ControlRequest.self,
                  from: Self.body(of: request)
              ),
              let http = HTTPURLResponse(
                  url: url,
                  statusCode: 200,
                  httpVersion: "HTTP/1.1",
                  headerFields: ["Content-Type": "application/json"]
              )
        else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }
        controlExchanges.append(decoded, echo: request.value(forHTTPHeaderField: "X-Plurx-Read-After"))
        if controlOwnerChange.take(sequence: decoded.sequence) {
            let failure = #"{"code":"owner_changed","generation":"44444444-4444-4444-8444-444444444444","control_epoch":9,"retry_after_ms":250}"#
            let changed = HTTPURLResponse(
                url: url,
                statusCode: 409,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            client?.urlProtocol(self, didReceive: changed, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(failure.utf8))
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        let response = ControlResponse(
            proto: PlaybackControl.protocolName,
            generation: decoded.generation,
            controlEpoch: decoded.controlEpoch,
            acceptedSequence: decoded.sequence,
            delivery: controlAnswer.delivery(),
            action: controlAnswer.get()
        )
        controlExchanges.recordResponse(response)
        let body = (try? PlaybackControl.encoder.encode(response)) ?? Data()
        // Encoded first, so a held response carries the answer that was
        // current when the request arrived rather than when it was released.
        controlGate.waitIfArmed()
        client?.urlProtocol(self, didReceive: http, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    /// URLSession hands a body to a protocol as a stream, not as `httpBody`.
    private static func body(of request: URLRequest) -> Data {
        if let body = request.httpBody { return body }
        guard let stream = request.httpBodyStream else { return Data() }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4_096)
        while stream.hasBytesAvailable {
            let read = stream.read(&buffer, maxLength: buffer.count)
            if read <= 0 { break }
            data.append(buffer, count: read)
        }
        return data
    }
}

/// What the player would report. Held in a class so a test can move the
/// playhead between exchanges the way the player does.
@MainActor
private final class PlayerStub {
    var positionMs = 4_000
    var isPaused = false
    var reads = 0
    var subtitleTrack: Int?

    func observation() -> PlayerControlObservation? {
        reads += 1
        return PlayerControlObservation(
            positionMs: positionMs,
            durationMs: 7_200_000,
            bufferedFromMs: positionMs,
            bufferedThroughMs: positionMs + 30_000,
            rate: 1,
            isPaused: isPaused,
            isEnded: false,
            isSeeking: false,
            hasStarted: true,
            waitingForMs: nil,
            isLikelyToKeepUp: true,
            errorCode: nil,
            errorDetail: nil,
            droppedFrames: nil,
            observedDownloadBps: nil,
            observationOverride: nil,
            renderOverride: nil,
            selection: ClientSelection(
                quality: .auto,
                audioTrack: 0,
                subtitle: SubtitleSelection(mode: subtitleTrack == nil ? .off : .native, track: subtitleTrack),
                audioOffsetMs: 0,
                codec: .auto,
                dynamicRange: .auto
            ),
            capabilities: DynamicCapabilities(
                platform: "apple",
                maxHeight: 2_160,
                codecs: [.hevc, .h264],
                dynamicRanges: [.hdr10, .sdr],
                dualPlayerPreparation: false
            )
        )
    }
}

/// The exchange cadence is the protocol minimum so a second exchange is a
/// quarter of a second away rather than five seconds.
private struct ExchangeTimeout: Error {}

/// `nextExchangeMs` defaults to the protocol floor because most of these tests
/// want exchanges as fast as they can get them. One does not: the cadence test
/// has to run against the value a real server sets, which is
/// `NEXT_EXCHANGE_MS` — five seconds — or it cannot tell a solicited exchange
/// from one the pump would have made anyway.
private func sessionBootstrap(
    nextExchangeMs: Int = PlaybackControl.minimumExchangeMs
) -> ControlBootstrap {
    ControlBootstrap(
        proto: PlaybackControl.protocolName,
        url: "/api/v1/hls/session-1/control",
        generation: "11111111-1111-4111-8111-111111111111",
        controlEpoch: 7,
        nextExchangeMs: nextExchangeMs,
        leaseTimeoutMs: 300_000
    )
}

/// What the server puts in every bootstrap, and the number the whole of A1
/// turns on. Named here rather than inlined so the arithmetic in the cadence
/// test's comments can be checked against it.
private let serverNextExchangeMs = 5_000

// MARK: - Tests

/// The seam between `PlayerController` and the reporter, driven end to end.
///
/// These tests exist because everything either side of the seam was covered
/// and the seam itself was not: the reporter's own suite hands it a snapshot
/// closure of the test's making, so nothing ever ran the closure the session
/// actually installs. That closure asked to be on the main actor while running
/// on the reporter's, and `MainActor.assumeIsolated` traps when it is wrong —
/// so build 90 died the instant a controllable session opened. A test that
/// stubs the closure would leave that free again; these drive the real session
/// through the real actor.
@MainActor
final class PlaybackControlSessionTests: XCTestCase {
    func testActualControlTransportEchoesAndRetiresUnknownWriteReceipt() async throws {
        let saved = Session.shared.credentials
        defer { Session.shared.setCredentials(origin: saved.origin, token: saved.token) }
        Session.shared.setCredentials(origin: "https://cinema.example", token: "control-fixture")
        var write = URLRequest(url: URL(string: "https://cinema.example/api/v1/items/7/progress")!)
        write.httpMethod = "POST"; Session.shared.authorize(&write)
        let exchange = ReadAfterHTTP.shared.prepare(for: write)
        ReadAfterHTTP.shared.received(HTTPURLResponse(url: write.url!, statusCode: 204, httpVersion: nil,
            headerFields: ["X-Plurx-Commit-Index": "41"])!, exchange: exchange)
        controlExchanges.reset()
        let (base, urlSession) = makeTransport()
        var transport = base; transport.authorize = { Session.shared.authorize(&$0) }
        let control = PlaybackControlSession(); let player = PlayerStub()
        control.begin(bootstrap: sessionBootstrap(), transport: transport, observe: { player.observation() })
        _ = try await waitForExchange { $0.sequence == 1 }
        await control.endAndWait(); urlSession.invalidateAndCancel()
        XCTAssertEqual(controlExchanges.firstEcho(), "41")
        var read = URLRequest(url: URL(string: "https://cinema.example/api/v1/libraries")!)
        Session.shared.authorize(&read)
        XCTAssertNil(ReadAfterHTTP.shared.prepare(for: read).request.value(forHTTPHeaderField: "X-Plurx-Read-After"))
    }

    private func makeTransport() -> (PlaybackControlTransport, URLSession) {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ControlExchangeURLProtocol.self]
        let urlSession = URLSession(configuration: configuration)
        return (
            PlaybackControlTransport(
                origin: "https://cinema.example",
                authorize: { _ in },
                session: urlSession
            ),
            urlSession
        )
    }

    /// An injected URLSession may only be invalidated after every detached
    /// final reporter has stopped. URLSession raises an Objective-C exception
    /// (rather than returning an Error) if one of those reporters creates its
    /// end request after invalidation.
    private func tearDownTransport(
        _ session: PlaybackControlSession,
        _ urlSession: URLSession
    ) {
        addTeardownBlock { @MainActor in
            await session.endAndWait()
            urlSession.invalidateAndCancel()
        }
    }

    private func waitForExchange(
        timeout: TimeInterval = 5,
        where predicate: (ControlRequest) -> Bool
    ) async throws -> ControlRequest {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if let match = controlExchanges.all().first(where: predicate) { return match }
            try await Task.sleep(nanoseconds: 20_000_000)
        }
        XCTFail("no matching control exchange arrived within \(timeout)s")
        throw ExchangeTimeout()
    }

    func testAStartedSessionExchangesWhatThePlayerReported() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        let first = try await waitForExchange { $0.sequence == 1 }
        session.end()

        // The reporter takes this snapshot on its own executor. Reaching back
        // into the player from there is what crashed the app, so the position
        // arriving at all is the assertion.
        XCTAssertEqual(first.positionMs, 4_000)
        XCTAssertEqual(first.demand, .active)
        XCTAssertEqual(first.renderState, .rendering)
        XCTAssertEqual(first.generation, "11111111-1111-4111-8111-111111111111")
        XCTAssertEqual(first.controlEpoch, 7)
        XCTAssertNotNil(first.capabilities)
    }

    func testRapidPauseResumePublishesLatestDemandAfterHeldResponse() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)
        session.begin(
            bootstrap: sessionBootstrap(nextExchangeMs: 60_000),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }

        controlGate.arm()
        player.isPaused = true
        let pauseFloor = await session.reportIntent()
        let pause = try await waitForExchange(timeout: 2) { $0.sequence == 2 }
        XCTAssertEqual(pause.demand, .hold)

        player.isPaused = false
        let resumeFloor = await session.reportIntent()
        controlGate.release()
        let resume = try await waitForExchange(timeout: 2) { $0.sequence == 3 }
        XCTAssertEqual(resume.demand, .active)
        XCTAssertEqual(resume.positionMs, pause.positionMs)
        XCTAssertEqual(pauseFloor, 2)
        XCTAssertEqual(resumeFloor, 3)
        session.end()
    }

    func testSourceActorPublishesBeforeReporterCadenceAndNeverPullsLivePlayer() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)
        var reads = 0
        session.begin(bootstrap: sessionBootstrap(), transport: transport, observe: {
            MainActor.assertIsolated()
            reads += 1
            return player.observation()
        })
        _ = try await waitForExchange { $0.sequence == 1 }
        player.positionMs = 7_000
        session.clearVerdict()
        session.reportEvidence()
        // No MainActor suspension separates source capture from this change.
        // A reporter pull or a deferred capture would observe 99s instead.
        player.positionMs = 99_000
        let evidence = try await waitForExchange { $0.sequence == 2 }
        let cadence = try await waitForExchange { $0.sequence == 3 }
        XCTAssertEqual(evidence.positionMs, 7_000)
        XCTAssertEqual(cadence.positionMs, 7_000)
        XCTAssertEqual(reads, 2, "cadence reads the capture slot, never AVPlayer")
    }

    func testQueuedSubtitleFailureIsDeliveredOnlyToItsCurrentIntent() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: nil, unavailable: true)
    }

    func testQueuedSubtitleFailureCannotCrossSessionReplacement() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: true, unavailable: true)
    }

    func testQueuedSubtitleFailureCannotCrossTeardown() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: false, unavailable: true)
    }

    func testQueuedSubtitleFailureCannotCrossNewIntent() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: nil, newIntent: true, unavailable: true)
    }

    func testQueuedSubtitleReadinessFromSessionACannotMutateSessionBWithTheSameTrack() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: true)
    }

    func testQueuedSubtitleReadinessCannotMutatePlaybackAfterEnd() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: false)
    }

    func testQueuedSubtitleReadinessIsDeliveredForItsCurrentSession() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: nil)
    }

    func testQueuedSubtitleReadinessCannotCrossANewerIntentInTheSameSession() async throws {
        try await assertQueuedSubtitleReadinessIsFenced(replaceSession: nil, newIntent: true)
    }

    func testEndRevokesATerminalPublicationAlreadyPastTheCaptureGuard() async throws {
        controlExchanges.reset()
        // The first response is already terminal. Blocking every scheduled
        // callback during a pending warm-up would stop the reporter before
        // it could send the second request: processing-status callbacks now
        // share this scheduling seam with subtitle readiness.
        controlAnswer.set(ControlAction(type: "terminal", code: "unsupported", message: "late"))
        controlAnswer.setReadiness("ready")
        let publicationHeld = DispatchSemaphore(value: 0)
        let publicationGate = ControlGate()
        publicationGate.arm()
        let session = PlaybackControlSession(scheduleSubtitleReady: { _ in
            // Hold only the first callback at the real cross-actor boundary.
            // Later processing/subtitle callbacks must not block publication.
            publicationGate.waitIfArmed { publicationHeld.signal() }
        })
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        tearDownTransport(session, urlSession)
        defer {
            publicationGate.release()
            controlAnswer.set(ControlAction(type: "none")); controlAnswer.setReadiness(nil)
        }
        session.begin(bootstrap: sessionBootstrap(), transport: transport,
                      observe: { player.observation() })
        // The first response is terminal: the held processing callback belongs
        // to that exact response, after its capture guard and before verdict store.
        _ = try await waitForExchange { $0.sequence == 1 }
        let deadline = Date().addingTimeInterval(5)
        var held = false
        while !held, Date() < deadline {
            held = publicationHeld.wait(timeout: .now()) == .success
            if !held { try await Task.sleep(nanoseconds: 10_000_000) }
        }
        XCTAssertTrue(held)
        XCTAssertEqual(controlExchanges.firstResponse(withReadiness: "ready"), 1)
        session.end()
        publicationGate.release()
        // Join the reporter before asserting, so nil cannot merely mean that
        // the attempted late verdict has not reached its publication point.
        await session.endAndWait()
        XCTAssertNil(session.terminalVerdict, "End revokes publication even after its outer guard passed")
    }

    private func assertQueuedSubtitleReadinessIsFenced(replaceSession: Bool?, newIntent: Bool = false, unavailable: Bool = false) async throws {
        controlExchanges.reset()
        controlAnswer.setReadiness("pending")
        defer { controlAnswer.setReadiness(nil) }
        let player = PlayerStub()
        player.subtitleTrack = 7
        let callbacks = SubtitleCallbackQueue()
        let session = PlaybackControlSession(scheduleSubtitleReady: { callbacks.append($0) })
        let (transport, urlSession) = makeTransport()
        tearDownTransport(session, urlSession)
        var deliveries = 0

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() },
            onSubtitleReady: { if !unavailable { deliveries += 1 } },
            onSubtitleUnavailable: { if unavailable { deliveries += 1 } }
        )
        // Seeing two requests guarantees the first non-ready response was
        // consumed before the readiness edge is introduced.
        _ = try await waitForExchange { $0.sequence == 2 }
        controlAnswer.setReadiness(unavailable ? "unavailable" : "ready")
        let requestFloor = await session.reportIntent()
        let floor = try XCTUnwrap(requestFloor)
        // onExchange schedules every callback synchronously before another
        // request starts. N+1 therefore fences the complete response batch
        // for N, including processing updates before the subtitle edge.
        _ = try await waitForExchange { $0.sequence >= floor + 1 }
        let queuedBatch = callbacks.takeAll()
        XCTAssertFalse(queuedBatch.isEmpty, "the real session must schedule its response batch")

        if replaceSession == true {
            var next = sessionBootstrap()
            next.generation = "22222222-2222-4222-8222-222222222222"
            session.begin(
                bootstrap: next,
                transport: transport,
                observe: { player.observation() },
                onSubtitleReady: { if !unavailable { deliveries += 100 } },
                onSubtitleUnavailable: { if unavailable { deliveries += 100 } }
            )
        } else if replaceSession == false {
            session.end()
        }
        if newIntent { session.clearVerdict() }
        for callback in queuedBatch { callback() }
        XCTAssertEqual(deliveries, replaceSession == nil && !newIntent ? 1 : 0,
                       "a queued response loses its authority when its reporting session ends")
        if newIntent {
            session.playerChanged()
            let deadline = Date().addingTimeInterval(5)
            while deliveries == 0, Date() < deadline {
                callbacks.take()?()
                if deliveries == 0 { try await Task.sleep(nanoseconds: 10_000_000) }
            }
            XCTAssertEqual(deliveries, 1, "discarding A's callback cannot consume B's ready edge")
            session.reportEvidence()
            try await Task.sleep(nanoseconds: 300_000_000)
            while let callback = callbacks.take() { callback() }
            XCTAssertEqual(deliveries, 1, "current ready cadence commits only one retry")
        }
    }

    /// The return path M5 exists to open. Before this the reporter was built
    /// without `onExchange`, so it defaulted to a no-op and the server could
    /// send a verdict the player would never see.
    func testATerminalVerdictReachesThePlayerAndOutlivesTheReporter() async throws {
        controlExchanges.reset()
        controlAnswer.set(ControlAction(
            type: "terminal",
            code: "unsupported",
            message: "This file's audio is not playable here."
        ))
        defer { controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        // The reporter stops on a terminal verdict, as it always has. The
        // verdict must not stop with it: the failure it explains arrives
        // later, and by then there is nothing left to ask.
        try await Task.sleep(nanoseconds: 200_000_000)
        XCTAssertEqual(
            session.terminalVerdict?.message,
            "This file's audio is not playable here."
        )
        XCTAssertEqual(session.terminalVerdict?.code, "unsupported")
        session.end()
        XCTAssertNotNil(session.terminalVerdict, "ending reporting does not retract a verdict")
    }

    /// A viewer command is an atomic intent boundary even when the prior
    /// request has already reached the server. Its late terminal response may
    /// neither re-arm the cleared verdict nor stop reporting the new intent.
    func testClearingVerdictFencesATerminalResponseAlreadyInFlight() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        defer {
            controlGate.reset()
            controlAnswer.set(ControlAction(type: "none"))
        }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }

        controlAnswer.set(ControlAction(
            type: "terminal", code: "unsupported", message: "stale intent"
        ))
        controlGate.arm()
        session.playerChanged()
        _ = try await waitForExchange { $0.sequence == 2 }

        session.clearVerdict()
        controlAnswer.set(ControlAction(type: "none"))
        session.playerChanged()
        controlGate.release()
        _ = try await waitForExchange { $0.sequence == 3 }

        XCTAssertNil(session.terminalVerdict)
        session.end()
    }

    func testAnOrdinaryVerdictArmsNothing() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        session.end()
        XCTAssertNil(session.terminalVerdict)
    }

    /// A verdict survives a reopen and does not survive a title.
    ///
    /// The distinction is the whole design. A reopen is the same viewer on the
    /// same source, and the failure a verdict explains normally arrives on the
    /// far side of one — the stall funnel reopens once before it stops, so a
    /// verdict cleared by `begin` would be gone by the stop that needed it. A
    /// new title is a different source, and a confident sentence about the
    /// wrong film is worse than a generic one.
    func testAVerdictSurvivesAReopenAndIsClearedByANewTitle() async throws {
        controlExchanges.reset()
        controlAnswer.set(ControlAction(
            type: "terminal", code: "unsupported", message: "the old recipe"
        ))
        // The answer is file-scope shared state and this class runs its tests
        // in one process. A throw before the mid-body reset would leave every
        // later test with a reporter that stops after sequence 1.
        defer { controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        try await Task.sleep(nanoseconds: 200_000_000)
        XCTAssertNotNil(session.terminalVerdict)

        controlAnswer.set(ControlAction(type: "none"))
        controlExchanges.reset()
        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        XCTAssertEqual(
            session.terminalVerdict?.message, "the old recipe",
            "a reopen keeps the verdict: the failure it explains arrives after one"
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        session.clearVerdict()
        XCTAssertNil(session.terminalVerdict, "a new title starts clean")
        session.end()
    }

    /// The ask: report evidence, then wait briefly for the verdict it earns.
    func testAnAskIsAnsweredByTheExchangeItProvoked() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "hold", reason: "no_room"))
        defer { controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        let verdict = await session.askForAction(bound: 5, cap: 8, publish: {})
        XCTAssertEqual(verdict?.type, "hold")
        XCTAssertEqual(verdict?.reason, "no_room")
        session.end()
    }

    /// A terminal verdict is answered and then stops the reporter in the same
    /// instant, so an ask that gives up on `stopped` without reading the slot
    /// again discards the one verdict it most needed to see — and the client
    /// falls through to its own guess for the exact case where the server was
    /// certain.
    func testATerminalVerdictReachesTheAskThatProvokedIt() async throws {
        controlExchanges.reset()
        controlGate.reset()
        defer { controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        // The bootstrap exchange answers `none`, or the reporter stops before
        // the ask exists and the test measures that instead.
        controlAnswer.set(ControlAction(type: "none"))
        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        controlAnswer.set(ControlAction(
            type: "terminal", code: "unsupported", message: "Nothing more to send."
        ))
        let verdict = await session.askForAction(bound: 5, cap: 8, publish: {})
        XCTAssertEqual(verdict?.type, "terminal",
                       "the verdict that stopped the reporter still answers the ask")
        XCTAssertEqual(verdict?.message, "Nothing more to send.")
        session.end()
    }

    /// An exchange that was already in flight when the ask was made carries an
    /// observation taken before the stall existed. Settling on it would hand
    /// this stall somebody else's verdict.
    func testAnAskIsNotAnsweredByAnExchangeAlreadyInFlight() async throws {
        controlExchanges.reset()
        controlGate.reset()
        defer { controlGate.reset(); controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        // Sequence 1 is held with a verdict this ask must refuse.
        controlAnswer.set(ControlAction(
            type: "terminal", code: "unsupported", message: "not this stall's"
        ))
        controlGate.arm()
        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }

        // Everything after it answers `none`, so the only way to see the held
        // verdict is to have taken the wrong exchange.
        controlAnswer.set(ControlAction(type: "none"))
        async let asked = session.askForAction(bound: 4, cap: 6, publish: {})
        try await Task.sleep(nanoseconds: 150_000_000)
        controlGate.release()
        let verdict = await asked
        XCTAssertNotEqual(verdict?.type, "terminal",
                          "an in-flight exchange does not answer this ask")
        session.end()
    }

    /// The ask always settles. A stalled viewer waiting on a promise nothing
    /// will resolve is worse than the guess the client would have made.
    func testAnAskWithNoAnswerSettlesAtItsBound() async throws {
        controlExchanges.reset()
        controlGate.reset()
        defer { controlGate.reset() }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        controlGate.arm()
        let started = Date()
        let verdict = await session.askForAction(bound: 0.3, cap: 0.5, publish: {})
        controlGate.release()
        XCTAssertNil(verdict)
        XCTAssertLessThan(Date().timeIntervalSince(started), 3,
                          "the bound is the bound")
        session.end()
    }

    /// An ask against a session that never began answers at once rather than
    /// after the bound.
    func testAnAskWithNoReporterAnswersImmediately() async throws {
        let session = PlaybackControlSession()
        let started = Date()
        let verdict = await session.askForAction(bound: 5, cap: 8, publish: {})
        XCTAssertNil(verdict)
        XCTAssertLessThan(Date().timeIntervalSince(started), 1)
    }

    func testAnOwnerChangeSettlesTheCurrentAskWithoutWaitingOnTheNewOwner() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlOwnerChange.reset()
        defer { controlOwnerChange.reset() }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        controlOwnerChange.arm()
        let started = Date()
        let verdict = await session.askForAction(bound: 5, cap: 8, publish: {})
        XCTAssertNil(verdict)
        XCTAssertLessThan(Date().timeIntervalSince(started), 2,
                          "the old ask is released while the reporter adopts the new owner")
        session.end()
    }

    /// A verdict outlives its reporter and its session, but not the lease the
    /// server gave that session.
    ///
    /// Without a bound a sentence delivered at ten o'clock captions an
    /// unrelated failure at eleven with total confidence, because nothing but
    /// a new title clears it.
    func testAVerdictDoesNotOutliveTheLeaseItWasGivenUnder() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(
            type: "terminal", code: "unsupported", message: "an hour ago"
        ))
        defer { controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        // The shortest lease the bootstrap validator accepts — it must be at
        // least `nextExchangeMs` — so the bound is reachable in a test rather
        // than in five minutes.
        var short = sessionBootstrap()
        short.leaseTimeoutMs = PlaybackControl.minimumExchangeMs
        session.begin(
            bootstrap: short,
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        try await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(session.terminalVerdict?.message, "an hour ago",
                       "inside the lease it is the answer")
        try await Task.sleep(nanoseconds: 400_000_000)
        XCTAssertNil(session.terminalVerdict,
                     "past the lease the session it described is gone")
        session.end()
    }

    /// An exchange from the reporter a reopen just replaced must not arm a
    /// verdict for the session that replaced it.
    ///
    /// `end()` stops the old reporter with an unstructured task, so the stop
    /// does not necessarily land before the next `begin`. The race is real and
    /// not otherwise stageable, so the stub server holds the first response
    /// open until the second generation has begun.
    func testAStaleReporterCannotArmTheNewSessionsVerdict() async throws {
        controlExchanges.reset()
        controlGate.reset()
        defer { controlGate.reset(); controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        // Generation 1 asks, and the server's terminal answer is held.
        controlAnswer.set(ControlAction(
            type: "terminal", code: "unsupported", message: "from the old generation"
        ))
        controlGate.arm()
        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }

        // Generation 2 begins while that answer is still in flight.
        controlAnswer.set(ControlAction(type: "none"))
        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        controlGate.release()
        try await Task.sleep(nanoseconds: 400_000_000)

        XCTAssertNil(
            session.terminalVerdict,
            "a verdict answered to a generation that has been replaced arms nothing"
        )
        session.end()
    }

    /// The server keeps a committed predecessor draining, and its successor's
    /// control closed, until the predecessor ends. The player hands over the
    /// way this does: `begin` for the successor when the commit is accepted.
    /// Its `end` on the predecessor is what releases the drain, so this client
    /// owes no separate `switched`.
    func testAnAcceptedCommitEndsThePredecessorOnceWhenTheSuccessorBegins() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)
        let predecessor = sessionBootstrap()
        var successor = predecessor
        successor.url = "/api/v1/hls/session-2/control"
        successor.generation = "22222222-2222-4222-8222-222222222222"
        var owed: ActionAcknowledgement? = ActionAcknowledgement(
            actionId: "33333333-3333-4333-8333-333333333333", state: .committed,
            committedMediaOriginMs: 0, firstFrameUnixMs: 1_788_000_000_000
        )
        session.begin(
            bootstrap: predecessor,
            transport: transport,
            observe: {
                var observation = player.observation()
                observation?.acknowledgement = owed
                return observation
            },
            onAcknowledgementDelivered: { [successor] delivered in
                guard delivered.state == .committed, owed != nil else { return }
                owed = nil
                session.begin(
                    bootstrap: successor, transport: transport, observe: { player.observation() }
                )
            }
        )
        _ = try await waitForExchange { $0.generation == successor.generation }
        _ = try await waitForExchange {
            $0.generation == predecessor.generation && $0.demand == .end
        }
        // Several cadences: a predecessor still reporting would show up here.
        try await Task.sleep(nanoseconds: 800_000_000)
        let old = controlExchanges.all().filter { $0.generation == predecessor.generation }
        XCTAssertEqual(old.last?.demand, .end)
        XCTAssertEqual(old.filter { $0.demand == .end }.count, 1)
        let new = controlExchanges.all().filter { $0.generation == successor.generation }
        XCTAssertTrue(new.allSatisfy { $0.demand == .active })
        session.end()
    }

    /// The controller owns a real player, so its half is pinned in the source:
    /// an accepted commit begins the successor, and `begin` ends whatever was
    /// reporting before it does anything else.
    func testTheControllerBeginsTheSuccessorOnAnAcceptedCommit() throws {
        let sources = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../Sources", isDirectory: true).standardizedFileURL
        let controller = try String(
            contentsOf: sources.appendingPathComponent("PlayerController.swift"), encoding: .utf8
        )
        let delivered = try XCTUnwrap(controller.range(of: "onAcknowledgementDelivered: {"))
        let tail = controller[delivered.upperBound...]
        let end = try XCTUnwrap(tail.range(of: "onEffectiveSelection: {"))
        XCTAssertTrue(tail[..<end.lowerBound].contains(
            "self.startPlaybackControl(bootstrap: next.bootstrap, session: next.sessionId"
        ))
        let session = try String(
            contentsOf: sources.appendingPathComponent("PlaybackControlSession.swift"), encoding: .utf8
        )
        let begin = try XCTUnwrap(session.range(of: "onExchangeFailure: @escaping @MainActor @Sendable (String) -> Void = { _ in }\n    ) {\n"))
        XCTAssertTrue(session[begin.upperBound...].hasPrefix("        end()\n"))
    }

    func testTheNextExchangeCarriesWhereThePlayerMovedTo() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }

        player.positionMs = 9_000
        session.playerChanged()
        let moved = try await waitForExchange { $0.positionMs == 9_000 }
        session.end()

        XCTAssertGreaterThan(moved.sequence, 1)
    }

    func testEndingTheSessionStopsReporting() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        XCTAssertTrue(session.isReporting)
        session.end()
        XCTAssertFalse(session.isReporting)

        let settled = controlExchanges.all().count
        try await Task.sleep(nanoseconds: 600_000_000)
        XCTAssertLessThanOrEqual(controlExchanges.all().count, settled + 1)
    }

    func testABootstrapTheClientCannotAddressLeavesTheSessionSilent() async throws {
        controlExchanges.reset()
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        var unusable = sessionBootstrap()
        unusable.url = "/api/v1/hls/session-1/notcontrol"
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(bootstrap: unusable, transport: transport, observe: { player.observation() })

        XCTAssertFalse(session.isReporting)
        try await Task.sleep(nanoseconds: 400_000_000)
        XCTAssertTrue(controlExchanges.all().isEmpty)
        session.end()
    }


    // MARK: - Waiting for a prepared offer (M2)

    /// The bug this milestone exists for: the server spawns the candidate
    /// *after* it has built the response to the exchange that carried the ask,
    /// so a wait bounded to that one exchange could never see a `prepare`. This
    /// one waits across exchanges, and the incumbent keeps playing while it
    /// does.
    func testAPreparedOfferOnALaterExchangeIsTakenRatherThanMissed() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        controlAnswer.setPreparation("staging")
        defer {
            controlAnswer.set(ControlAction(type: "none"))
            controlAnswer.setPreparation(nil)
        }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        let dispatched = try await waitForExchange { $0.sequence == 1 }
        XCTAssertEqual(dispatched.sequence, 1)
        // The staging finishes two exchanges later, which is exactly what the
        // old 1.5-second single-exchange ask could not survive.
        let staging = Task.detached {
            try? await Task.sleep(nanoseconds: 600_000_000)
            controlAnswer.setPreparation("offered")
            controlAnswer.set(ControlAction(
                type: PlaybackControl.prepareActionType,
                actionId: "9f8e7d6c-5b4a-4938-8271-605f4e3d2c1b",
                sessionId: "0c1d2e3f-4a5b-4c7d-8e9f-0a1b2c3d4e5f",
                playlistUrl: "/api/v1/hls/0c1d2e3f-4a5b-4c7d-8e9f-0a1b2c3d4e5f/index.m3u8",
                mediaOriginMs: 0,
                effectiveSelection: EffectiveSelection(
                    qualityAuto: false,
                    height: 720,
                    audioTrack: nil,
                    subtitleBurn: nil,
                    audioOffsetMs: 0,
                    codec: "server_selected",
                    dynamicRange: "sdr"
                )
            ))
        }
        let step = await session.awaitPreparedOffer(
            tappedAt: PlaybackControlSession.monotonicMs(),
            isSuperseded: { false },
            publish: { session.reportEvidence() }
        )
        _ = await staging.value
        guard case .offered(let action, let sentAt) = step else {
            session.end()
            return XCTFail("the offer arrived on a later exchange and should have been taken, got \(step)")
        }
        XCTAssertEqual(action.actionId, "9f8e7d6c-5b4a-4938-8271-605f4e3d2c1b")
        XCTAssertNotNil(sentAt, "the waiter can win the race with onPreparedReplacement, so it carries the send instant itself")
        XCTAssertEqual(session.latestPreparation, "offered")
        session.end()
    }

    /// A server that has looked and says there will be no candidate is a
    /// decline, and the viewer gets their change now rather than at the bound.
    func testAServerThatKeepsSayingNoneDeclinesWellInsideTheBound() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        controlAnswer.setPreparation("none")
        defer {
            controlAnswer.set(ControlAction(type: "none"))
            controlAnswer.setPreparation(nil)
        }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        let started = Date()
        let step = await session.awaitPreparedOffer(
            tappedAt: PlaybackControlSession.monotonicMs(),
            isSuperseded: { false },
            publish: { session.reportEvidence() }
        )
        XCTAssertEqual(step, PreparedOfferWait.Step.reopen(reason: "declined"))
        XCTAssertLessThan(
            Date().timeIntervalSince(started),
            Double(PreparedOfferWait.boundMs) / 1_000,
            "a decline is an answer; it must not be waited out"
        )
        XCTAssertEqual(session.latestPreparation, "none")
        session.end()
    }

    /// The adopted owner has a new sequence space and did not answer this ask.
    func testAWaitForAPreparedOfferIsReleasedByAnOwnerChange() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlOwnerChange.reset()
        controlAnswer.setPreparation("staging")
        defer {
            controlOwnerChange.reset()
            controlAnswer.setPreparation(nil)
        }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        controlOwnerChange.arm()
        let started = Date()
        let step = await session.awaitPreparedOffer(
            tappedAt: PlaybackControlSession.monotonicMs(),
            isSuperseded: { false },
            publish: { session.reportEvidence() }
        )
        XCTAssertEqual(step, PreparedOfferWait.Step.reopen(reason: "owner_changed"))
        XCTAssertLessThan(Date().timeIntervalSince(started), 5,
                          "the wait is released while the reporter adopts the new owner")
        session.end()
    }

    /// A seek during the wait must land at once. Before M2 the viewer waited
    /// out the whole bound first, and then the quality change reopened at the
    /// position they had tapped twelve seconds earlier.
    func testAViewerActionDuringTheWaitEndsItImmediately() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        controlAnswer.setPreparation("staging")
        defer {
            controlAnswer.set(ControlAction(type: "none"))
            controlAnswer.setPreparation(nil)
        }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        let tappedAt = PlaybackControlSession.monotonicMs()
        var superseded = false
        let started = Date()
        let step = await session.awaitPreparedOffer(
            tappedAt: tappedAt,
            isSuperseded: {
                defer { superseded = true }
                return superseded
            },
            publish: { session.reportEvidence() }
        )
        XCTAssertEqual(step, PreparedOfferWait.Step.reopen(reason: "superseded"))
        XCTAssertLessThan(Date().timeIntervalSince(started), 2,
                          "the seek owns the position now and cannot wait out the bound")
        session.end()
    }

    /// The bound, end to end, on a server that answers nothing about
    /// preparation at all — an older node, or a relay that predates the field.
    /// Absence is never read as a decline, so only the bound can end this.
    func testAnOldServerThatSendsNoPreparationIsEndedByTheBound() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        controlAnswer.setPreparation(nil)
        defer { controlAnswer.set(ControlAction(type: "none")) }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        // The bound measured from a tap that already happened, so the test
        // costs a poll rather than twelve seconds of wall clock — the rule
        // under test is that nothing *else* ends this wait.
        let step = await session.awaitPreparedOffer(
            tappedAt: PlaybackControlSession.monotonicMs() - PreparedOfferWait.boundMs,
            isSuperseded: { false },
            publish: { session.reportEvidence() }
        )
        XCTAssertEqual(step, PreparedOfferWait.Step.reopen(reason: "timed_out"))
        XCTAssertNil(session.latestPreparation, "the field is absent, not none")
        session.end()
    }

    func testTheWordingForEveryWayAWaitCanEndIsAdvisoryAndNeverEmpty() {
        for reason in ["timed_out", "declined", "superseded", "owner_changed", "not_reporting"] {
            XCTAssertFalse(PlayerController.preparedOfferOutcome(reason).isEmpty)
        }
        XCTAssertEqual(PlayerController.preparedOfferOutcome("timed_out"), "timed out")
        XCTAssertEqual(PlayerController.preparedOfferOutcome("declined"), "declined")
    }

    /// A1 — the bound has to be winnable, and with `notify` it was not.
    ///
    /// `next_exchange_ms` is set once at bootstrap and the server sets it to
    /// five seconds. `notify` only restarts the pump when it has stopped;
    /// otherwise the pump sleeps out that five seconds, so a wait built on it
    /// gets the dispatch exchange plus two more inside the twelve-second bound
    /// — against a server whose priming budget is forty-five seconds and whose
    /// admission queue alone can hold for five. The staging would essentially
    /// never be seen, and the fleet counters would go on reading zero.
    ///
    /// `notifyUrgently` wakes the pump, which then paces on the reporter's own
    /// `minimumExchangeMs` of 250 ms. One nudge a second is well inside that,
    /// so the count here is roughly one per second of the bound.
    func testTheWaitSolicitsAnExchangeEachSecondWhileTheServerIsStaging() async throws {
        controlExchanges.reset()
        controlGate.reset()
        controlAnswer.set(ControlAction(type: "none"))
        controlAnswer.setPreparation("staging")
        defer {
            controlAnswer.set(ControlAction(type: "none"))
            controlAnswer.setPreparation(nil)
        }
        let player = PlayerStub()
        let (transport, urlSession) = makeTransport()
        let session = PlaybackControlSession()
        tearDownTransport(session, urlSession)

        session.begin(
            bootstrap: sessionBootstrap(nextExchangeMs: serverNextExchangeMs),
            transport: transport,
            observe: { player.observation() }
        )
        _ = try await waitForExchange { $0.sequence == 1 }
        let before = controlExchanges.all().count
        let started = Date()
        let step = await session.awaitPreparedOffer(
            tappedAt: PlaybackControlSession.monotonicMs(),
            isSuperseded: { false },
            publish: { session.reportEvidence() }
        )
        let elapsed = Date().timeIntervalSince(started)
        let solicited = controlExchanges.all().count - before

        XCTAssertEqual(step, PreparedOfferWait.Step.reopen(reason: "timed_out"))
        XCTAssertGreaterThan(elapsed, Double(PreparedOfferWait.boundMs) / 1_000 - 1)
        // The unsolicited floor: the bound divided by the server's cadence,
        // plus the dispatch exchange. Anything at or below it means the nudge
        // did nothing, which is what `notify` produced.
        let unsolicited = PreparedOfferWait.boundMs / serverNextExchangeMs + 1
        XCTAssertGreaterThan(
            solicited, unsolicited + 4,
            "the staging cadence has to solicit exchanges, not wait out next_exchange_ms"
        )
        XCTAssertGreaterThanOrEqual(solicited, 9, "about one per second of the bound")
        XCTAssertLessThanOrEqual(
            solicited, 16,
            "and never faster than the cadence it asked for"
        )
    }
}

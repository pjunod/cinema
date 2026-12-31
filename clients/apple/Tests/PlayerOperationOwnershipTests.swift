import AVFoundation
import Network
import XCTest
@testable import plurx

@MainActor
final class PlayerOperationOwnershipTests: XCTestCase {
    func testAutoCostRefreshRejectsLateRecipeDisplayAndAttachmentResponses() async {
        let target = PresentationTarget(widthPx: 1_920, heightPx: 1_080, revision: 1)
        let captured = AutoCostCatalogOwner(lifecycle: 1, viewerAction: 2, recipe: 3,
            file: 4, source: "local-source", session: "attached-session", candidate: "attached-candidate", target: target)
        var current = captured
        let pending = Task { @MainActor in
            await Task.yield()
            return captured.owns(current, sameItem: true)
        }
        current.recipe += 1
        let accepted = await pending.value
        XCTAssertFalse(accepted)
        current = captured
        current.target = PresentationTarget(widthPx: 1_920, heightPx: 1_080, revision: 2)
        XCTAssertFalse(captured.owns(current, sameItem: true))
        current = captured
        current.session = "successor-session"
        XCTAssertFalse(captured.owns(current, sameItem: true))
        current = captured
        current.source = "replacement-source"
        XCTAssertFalse(captured.owns(current, sameItem: true))
        current = captured
        current.viewerAction += 1
        XCTAssertFalse(captured.owns(current, sameItem: true))
        XCTAssertFalse(captured.owns(captured, sameItem: false))
        XCTAssertTrue(captured.owns(captured, sameItem: true))
    }

    func testAutoCostRefreshRequiresUniqueCompleteOutputRatherThanAdvertisedPeak() throws {
        let candidate = QualityCandidate(id: "0a7ba9bab6fbdd31bab5e5e362a3fac7", recipeDigest: Array(repeating: 0, count: 32),
            route: "encode", width: 1_920, height: 1_080, targetHeight: 1_080,
            averageBps: 3_000_000, peakBps: 4_000_000, grade: "sdr", decoderCompatible: true,
            completeCache: false, sustainable: false)
        let complete = MeasuredCandidateOutput(candidateId: candidate.id, recipeDigest: candidate.recipeDigest,
            route: candidate.route, artifactId: "00000000-0000-0000-0000-000000000001",
            outputIdentity: String(repeating: "0", count: 64), qualification: "complete_full_mux_rfc8216_v1",
            averageBps: 3_000_000, peakBps: 4_000_000)
        XCTAssertTrue(autoNeedsEncodedCostRefresh([candidate], outputs: nil, current: candidate.id))
        XCTAssertFalse(autoNeedsEncodedCostRefresh([candidate], outputs: [complete], current: candidate.id))
        XCTAssertTrue(autoNeedsEncodedCostRefresh([candidate], outputs: [complete, complete], current: candidate.id))
        let catalog = try XCTUnwrap(validatedAutoCostCatalog([candidate], outputs: [complete, complete], current: candidate.id))
        XCTAssertNil(measuredCandidatePeak(candidate, outputs: catalog.outputs))
        XCTAssertNil(validatedAutoCostCatalog([candidate], outputs: [complete], current: "different-attached-candidate"))
        XCTAssertNil(validatedAutoCostCatalog([candidate, candidate], outputs: [complete], current: candidate.id))
    }

    func testAccessLogSamplingRemainsSingleFlightAndRejectsReplacedOwners() async throws {
        let clock = AccessLogTestClock()
        let sampler = PlayerAccessLogSampler(now: { clock.read() })
        let oldItem = AVPlayerItem(url: URL(fileURLWithPath: "/old-access-log"))
        let newItem = AVPlayerItem(url: URL(fileURLWithPath: "/new-access-log"))
        let first = PlayerAccessLogOwner(item: ObjectIdentifier(oldItem), session: "first", lifecycle: 1)
        let second = PlayerAccessLogOwner(item: ObjectIdentifier(newItem), session: "second", lifecycle: 2)
        let entered = expectation(description: "worker entered")
        let returned = expectation(description: "worker returned")
        let release = DispatchSemaphore(value: 0)
        let facts = accessLogTestValues(rate: 8_000_000)
        XCTAssertNil(sampler.value(for: first) {
            entered.fulfill(); release.wait(); returned.fulfill(); return facts
        })
        await fulfillment(of: [entered], timeout: 3)
        // These publications must return while the native operation remains
        // blocked, and cannot create another worker for a replacement item.
        for owner in [first, second, PlayerAccessLogOwner(item: second.item, session: "third", lifecycle: 2)] {
            XCTAssertNil(sampler.value(for: owner) { XCTFail("overlapping native read"); return facts })
        }
        sampler.invalidate()
        release.signal()
        await fulfillment(of: [returned], timeout: 3)
        for _ in 0..<20 { await Task.yield() }
        let fresh = accessLogTestValues(rate: 4_000_000)
        var accepted: PlayerAccessLogSample?
        for _ in 0..<600 {
            accepted = sampler.value(for: second) { fresh }
            if accepted != nil { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(try XCTUnwrap(accepted).values.observedBitrate, 4_000_000)
    }

    func testAccessLogSamplingRejectsLateReadsAndExpiresRealFacts() async throws {
        let clock = AccessLogTestClock()
        let sampler = PlayerAccessLogSampler(now: { clock.read() })
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/bounded-access-log"))
        let owner = PlayerAccessLogOwner(item: ObjectIdentifier(item), session: "same", lifecycle: 1)
        let entered = expectation(description: "late worker entered")
        let returned = expectation(description: "late worker returned")
        let release = DispatchSemaphore(value: 0)
        let facts = accessLogTestValues(rate: 8_000_000)
        XCTAssertNil(sampler.value(for: owner) {
            entered.fulfill(); release.wait(); returned.fulfill(); return facts
        })
        await fulfillment(of: [entered], timeout: 3)
        clock.set(3_000)
        XCTAssertNil(sampler.value(for: owner) { XCTFail("timeout spawned duplicate read"); return facts })
        release.signal()
        await fulfillment(of: [returned], timeout: 3)
        for _ in 0..<20 { await Task.yield() }
        let fresh = accessLogTestValues(rate: 4_000_000)
        var actual: PlayerAccessLogSample?
        for _ in 0..<600 {
            actual = sampler.value(for: owner) { fresh }
            if actual != nil { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(try XCTUnwrap(actual).sampledAtMs, 3_000)
        XCTAssertEqual(actual?.values.observedBitrate, 4_000_000)
        clock.set(7_001)
        XCTAssertNil(sampler.value(for: owner) { nil })
        for _ in 0..<20 { await Task.yield() }
        XCTAssertNil(sampler.value(for: owner) { nil })
        sampler.invalidate()
    }

    private func accessLogTestValues(rate: Double) -> PlayerAccessLogValues {
        PlayerAccessLogValues(observedBitrate: rate, indicatedBitrate: 6_000_000,
            numberOfStalls: 0, numberOfDroppedVideoFrames: 0, numberOfMediaRequests: 1,
            segmentsDownloadedDuration: 6, numberOfBytesTransferred: 6_000_000, transferDuration: 1)
    }

    private let caps = DeviceCaps(
        client: ClientInfo(kind: "ios", build: "test", ua: "test"),
        video: [], audio: [], containers: [], transports: [], dvTransport: "none",
        display: DisplayCaps(hdr: false, dolbyVision: false)
    )

    private func start(_ controller: PlayerController, model: AppModel, file: Int = 1) {
        controller.start(model: model, itemId: file, fileId: file, startMs: 0,
                         durationMs: 600_000, title: "Title \(file)")
    }

    private var routeMediaSelection: PlayerController.MediaSelectionPreparation {
        // The silent origin never publishes native media selection groups.
        var selection = PlayerController.MediaSelectionPreparation()
        selection.audio = { _, _ in {} }
        selection.native = { _, _, _ in .init(hasSubtitleOptions: false, apply: { true }) }
        return selection
    }

    func testDirectAudioDecisionCannotPublishAfterANewerRouteEvent() async throws {
        // Keep AVPlayer from independently recovering an empty or failed item.
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        let base = "http://127.0.0.1:\(port)"
        Session.shared.setCredentials(origin: base, token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        let decisions = Decisions()
        let model = AppModel(startServices: false)
        let item = AVPlayerItem(url: try XCTUnwrap(URL(string: base + "/direct")))
        let controller = PlayerController(makePlayerItem: { _ in item },
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            }, mediaSelectionPreparation: routeMediaSelection, itemPreparation: .init(ready: { _, _ in }, seek: { _, _ in true }))
        defer { controller.stop(); decisions.cancelAll() }
        let initial = try JSONDecoder().decode(Decision.self, from: Data(
            #"{"fileId":1,"method":"direct_play","playUrl":"/direct"}"#.utf8))
        let stale = try JSONDecoder().decode(Decision.self, from: Data(
            #"{"fileId":1,"method":"direct_play","playUrl":"/stale"}"#.utf8))
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        let old = caps.withAudioClaim([])
        decisions.resolve(0, with: .success((initial, old)))
        try await waitUntil("direct attachment") { controller.player.currentItem === item }
        controller.handleAudioSessionEvent(.routeChange(revokesIntent: false))
        try await waitUntil("route decision") { decisions.requests.count == 2 }
        controller.handleAudioSessionEvent(.routeChange(revokesIntent: false))
        let current = caps.withAudioClaim(Caps.audioSinks(route: AudioRouteFacts.current()))
        decisions.resolve(1, with: .success((stale, current)))
        try await waitUntil("newest route decision") { decisions.requests.count == 3 }
        XCTAssertEqual(controller.decision?.playUrl, "/direct")
        XCTAssertTrue(controller.player.currentItem === item)
        decisions.resolve(2, with: .success((initial, current)))
    }

    func testStaleDirectAudioCreateReleasesTheNewSessionAndRetainsTheItem() async throws {
        try await checkStaleDirectAudioCreate(seek: false)
    }

    func testQueuedSeekUsesTheRestoredDirectDecisionAfterAStaleCreate() async throws {
        try await checkStaleDirectAudioCreate(seek: true)
    }

    private func checkStaleDirectAudioCreate(seek: Bool) async throws {
        // Keep AVPlayer from independently recovering an empty or failed item.
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        let base = "http://127.0.0.1:\(port)"
        Session.shared.setCredentials(origin: base, token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        let model = AppModel(startServices: false)
        let item = AVPlayerItem(url: try XCTUnwrap(URL(string: base + "/direct")))
        let initial = try JSONDecoder().decode(Decision.self, from: Data(
            #"{"fileId":1,"method":"direct_play","playUrl":"/direct"}"#.utf8))
        let next = try coldDecision()
        let session = try JSONDecoder().decode(HlsStart.self, from: Data(
            #"{"sessionId":"stale","playlistUrl":"/stale/index.m3u8","mediaOriginMs":0,"vod":true}"#.utf8))
        var pending: CheckedContinuation<HlsStart, Error>?
        var released: [String] = []
        var first = true
        var requests = 0, replacements = 0
        let controller = PlayerController(makePlayerItem: { url in
            if replacements == 0 { replacements += 1; return item }
            replacements += 1
            return AVPlayerItem(url: url)
        },
            requestPlaybackDecision: { _, _, _, _ in
                defer { first = false }
                let current = Caps.audioSinks(route: AudioRouteFacts.current())
                return first ? (initial, self.caps) : (next, self.caps.withAudioClaim(current))
            }, mediaSelectionPreparation: routeMediaSelection, itemPreparation: .init(ready: { _, _ in }, seek: { _, _ in true }),
            releaseHlsSession: { _, id in released.append(id) },
            requestHlsSession: { _, _, body in
                XCTAssertNil(body.previousSessionId)
                XCTAssertNil(body.reopenReason)
                requests += 1
                return try await withCheckedThrowingContinuation { pending = $0 }
            })
        defer { controller.stop(); pending?.resume(throwing: CancellationError()) }
        start(controller, model: model)
        try await waitUntil("direct attachment") { controller.player.currentItem === item }
        controller.handleAudioSessionEvent(.routeChange(revokesIntent: false))
        try await waitUntil("first HLS create") { pending != nil }
        controller.handleAudioSessionEvent(.routeChange(revokesIntent: false))
        if seek {
            controller.seek(toMs: 45_000)
            await controller.pendingTransportTasksForTesting.seek?.value
        }
        pending?.resume(returning: session)
        pending = nil
        try await waitUntil("release without adoption") { released == ["stale"] && !controller.isChangingStream }
        XCTAssertEqual(controller.decision?.method, "direct_play")
        XCTAssertEqual(requests, 1)
        if seek {
            try await waitUntil("queued local seek") { replacements == 2 }
            XCTAssertEqual(requests, 1)
        } else {
            XCTAssertTrue(controller.player.currentItem === item)
        }
    }

    func testDirectAudioCanPromoteToAnUnboundHLSItem() async throws {
        // Keep AVPlayer from independently recovering an empty or failed item.
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        let base = "http://127.0.0.1:\(port)"
        Session.shared.setCredentials(origin: base, token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        let model = AppModel(startServices: false)
        let initial = try JSONDecoder().decode(Decision.self, from: Data(
            #"{"fileId":1,"method":"direct_play","playUrl":"/direct"}"#.utf8))
        let next = try coldDecision()
        let session = try JSONDecoder().decode(HlsStart.self, from: Data(
            #"{"sessionId":"new","playlistUrl":"/new/index.m3u8","mediaOriginMs":0,"vod":false}"#.utf8))
        var items: [AVPlayerItem] = []
        var prepared = 0, requests = 0
        let controller = PlayerController(makePlayerItem: { url in
            let item = AVPlayerItem(url: url)
            items.append(item)
            return item
        }, requestPlaybackDecision: { _, _, _, _ in
            if items.isEmpty { return (initial, self.caps) }
            return (next, self.caps.withAudioClaim(Caps.audioSinks(route: AudioRouteFacts.current())))
        }, mediaSelectionPreparation: routeMediaSelection, itemPreparation: .init(ready: { _, _ in }, seek: { _, _ in true }),
        releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in prepared += 1 },
        requestHlsSession: { _, _, body in
            requests += 1
            XCTAssertNil(body.previousSessionId)
            XCTAssertNil(body.reopenReason)
            XCTAssertEqual(body.caps?.audioSinks, Caps.audioSinks(route: AudioRouteFacts.current()))
            return session
        }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) })
        defer { controller.stop() }
        start(controller, model: model)
        try await waitUntil("first item") { items.count == 1 }
        controller.handleAudioSessionEvent(.routeChange(revokesIntent: true))
        try await waitUntil("promoted item") { items.count == 2 && !controller.isChangingStream }
        XCTAssertTrue(controller.player.currentItem === items.last)
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(prepared, 1)
        XCTAssertEqual(requests, 1)
    }

    func testStagedSelectionsResolveBeforeTheIncumbentIsReplaced() async throws {
        let suspended = expectation(description: "staged audio resolution")
        var release: CheckedContinuation<Void, Never>?
        var audioApplied = 0, subtitleApplied = 0
        let incumbent = AVPlayerItem(url: URL(fileURLWithPath: "/synthetic-incumbent"))
        let staged = AVPlayerItem(url: URL(fileURLWithPath: "/synthetic-staged"))
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, item in
            XCTAssertTrue(item === staged)
            await withCheckedContinuation { release = $0; suspended.fulfill() }
            return { audioApplied += 1 }
        }
        preparation.native = { _, _, item in
            XCTAssertTrue(item === staged)
            return .init(hasSubtitleOptions: true, apply: { subtitleApplied += 1; return true })
        }
        let controller = PlayerController(mediaSelectionPreparation: preparation)
        controller.player.replaceCurrentItem(with: incumbent)
        let selection = Task { await controller.prepareStagedMediaSelections(to: staged) { true } }
        await fulfillment(of: [suspended], timeout: 3)
        XCTAssertTrue(controller.player.currentItem === incumbent)
        XCTAssertEqual(audioApplied + subtitleApplied, 0)
        try XCTUnwrap(release).resume()
        let ready = await selection.value
        XCTAssertTrue(ready)
        XCTAssertTrue(controller.player.currentItem === incumbent)
        XCTAssertEqual(audioApplied, 1)
        XCTAssertEqual(subtitleApplied, 1)
        controller.player.replaceCurrentItem(with: nil)
    }

    func testStagedSelectionResolutionCannotApplyAfterOwnerOrViewerChanges() async throws {
        for changedViewer in [false, true] {
            let suspended = expectation(description: "staged selection resolution")
            var release: CheckedContinuation<Void, Never>?
            var owned = true
            var applied = 0
            var preparation = PlayerController.MediaSelectionPreparation()
            preparation.audio = { _, _ in
                await withCheckedContinuation { release = $0; suspended.fulfill() }
                return { applied += 1 }
            }
            preparation.native = { _, _, _ in
                .init(hasSubtitleOptions: true, apply: { applied += 1; return true })
            }
            let controller = PlayerController(mediaSelectionPreparation: preparation)
            let staged = AVPlayerItem(url: URL(fileURLWithPath: "/synthetic-staged"))
            let selection = Task { await controller.prepareStagedMediaSelections(to: staged) { owned } }
            await fulfillment(of: [suspended], timeout: 3)
            if changedViewer { controller.selectAudio(7) } else { owned = false }
            try XCTUnwrap(release).resume()
            let ready = await selection.value
            XCTAssertFalse(ready)
            XCTAssertEqual(applied, 0)
            controller.stop()
        }
    }

    func testPreparedPrerollTimeoutCancelsNativeRequestAndIgnoresLateSuccess() async throws {
        try await checkPreparedPrerollInterruption(cancelTask: false, loseOwner: false)
    }

    func testPreparedPrerollTaskCancellationDisposesItsNativeRequest() async throws {
        try await checkPreparedPrerollInterruption(cancelTask: true, loseOwner: false)
    }

    func testPreparedPrerollSuccessCannotPublishAfterOwnerChanges() async throws {
        try await checkPreparedPrerollInterruption(cancelTask: false, loseOwner: true)
    }

    private func checkPreparedPrerollInterruption(cancelTask: Bool, loseOwner: Bool) async throws {
        let entered = expectation(description: "native preroll suspended")
        let deadlineEntered = expectation(description: "original overlap deadline suspended")
        let returned = expectation(description: "bounded preroll returned")
        var nativeCompletion: CheckedContinuation<Bool, Never>?
        var deadline: CheckedContinuation<Void, Error>?
        var owned = true
        var cancelledRequests = 0
        let operation = Task {
            let result = await PlayerSeekCompletion.runOwned(operation: {
                await withCheckedContinuation {
                    nativeCompletion = $0
                    entered.fulfill()
                }
            }, cancelOperation: {
                cancelledRequests += 1
            }, ownsOperation: { owned }, waitForDeadline: {
                try await withCheckedThrowingContinuation {
                    deadline = $0
                    deadlineEntered.fulfill()
                }
            })
            returned.fulfill()
            return result
        }
        await fulfillment(of: [entered, deadlineEntered], timeout: 3)
        if cancelTask {
            operation.cancel()
        } else if loseOwner {
            owned = false
            try XCTUnwrap(nativeCompletion).resume(returning: true)
            nativeCompletion = nil
        } else {
            try XCTUnwrap(deadline).resume()
            deadline = nil
        }
        await fulfillment(of: [returned], timeout: 3)
        let result = await operation.value
        XCTAssertEqual(result, cancelTask || loseOwner ? .cancelled : .timedOut)
        XCTAssertEqual(cancelledRequests, 1, "dispose the exact native preroll even when its adapter ignores cancellation")
        // A native completion may arrive after the original deadline. It must
        // not grant exposure or resume the already-returned owner a second time.
        nativeCompletion?.resume(returning: true)
        deadline?.resume()
        await Task.yield()
        XCTAssertEqual(cancelledRequests, 1)
    }

    func testStartStopStartRestoresOnlyTheNewTitlesPlaybackIntent() {
        let controller = PlayerController()
        let model = AppModel(startServices: false)
        start(controller, model: model)
        controller.stop()
        XCTAssertFalse(controller.wantsPlayback)
        start(controller, model: model, file: 2)
        XCTAssertTrue(controller.wantsPlayback)
        controller.togglePlayPause()
        XCTAssertFalse(controller.wantsPlayback, "only start, not later preparation, grants playback")
        controller.stop()
    }

    func testLateDecisionSuccessCannotPublishIntoANewerTitle() async throws {
        try await checkLateDecision(fails: false)
    }

    func testLateDecisionErrorCannotFailOrClearANewerTitlesIntent() async throws {
        try await checkLateDecision(fails: true)
    }

    func testDeliveryFallbackRecipeSurvivesASupersedingSeekAndPause() {
        for fallback in PlayerController.DeliveryFallback.allCases {
            let controller = PlayerController()
            let before = controller.recipeRevision.desired
            controller.requireDeliveryFallback(fallback)
            let required = controller.recipeRevision.desired
            XCTAssertGreaterThan(required, before)
            controller.requireDeliveryFallback(fallback)
            XCTAssertEqual(controller.recipeRevision.desired, required, "one fallback changes the recipe once")
            controller.seek(toMs: 90_000)
            controller.togglePlayPause()
            XCTAssertEqual(controller.recipeRevision.desired, required)
            XCTAssertTrue(controller.recipeRevision.needsReopen)
            controller.stop()
        }
    }

    func testPreparedResumeDoesNotAcceptAnInterruptedNativeSeek() async throws {
        let decisions = Decisions()
        var seeks: [Int] = []
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, itemPreparation: .init(ready: { _, _ in }, seek: { _, ms in
            seeks.append(ms)
            return false
        }))
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() }; decisions.cancelAll() }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Interrupted resume")
        try await waitUntil("held decision") { decisions.requests.count == 1 }
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/interrupted-resume"))
        controller.player.replaceCurrentItem(with: item)
        do {
            try await controller.seekWhenReady(item, ms: 90_000,
                                              owner: controller.seekPreparationOwner(at: 90_000))
            XCTFail("An interrupted resume must not be reported as a completed seek")
        } catch {
            XCTAssertEqual(error as? PlaybackPreparationError, .failed)
        }
        XCTAssertEqual(seeks, [90_000, 90_000], "Only one native retry is allowed")
        controller.makePeriodicPlaybackObservation()()
        XCTAssertEqual(controller.currentMs, 90_000, "The zero clock must not overwrite the failed resume target")
        XCTAssertEqual(controller.positionForPlaybackStop(), 90_000)
        XCTAssertFalse(controller.isPlaying)
    }

    func testPreparedResumeRetriesAnInterruptedNativeSeekAtTheSavedPosition() async throws {
        let decisions = Decisions()
        var seeks: [Int] = []
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, itemPreparation: .init(ready: { _, _ in }, seek: { _, ms in
            seeks.append(ms)
            return seeks.count == 2
        }))
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() }; decisions.cancelAll() }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Retried resume")
        try await waitUntil("held decision") { decisions.requests.count == 1 }
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/retried-resume"))
        controller.player.replaceCurrentItem(with: item)
        try await controller.seekWhenReady(item, ms: 90_000,
                                          owner: controller.seekPreparationOwner(at: 90_000))
        XCTAssertEqual(seeks, [90_000, 90_000])
        XCTAssertEqual(controller.currentMs, 90_000)
        XCTAssertFalse(controller.isPlaybackBlocked)
    }

    func testPreparedResumeDoesNotRetryOverANewerSeek() async throws {
        let decisions = Decisions()
        var seeks: [Int] = []
        var controller: PlayerController!
        controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, itemPreparation: .init(ready: { _, _ in }, seek: { _, ms in
            seeks.append(ms)
            controller.seek(toMs: 30_000)
            return false
        }))
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() }; decisions.cancelAll() }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Superseded resume")
        try await waitUntil("held decision") { decisions.requests.count == 1 }
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/superseded-resume"))
        controller.player.replaceCurrentItem(with: item)
        try await controller.seekWhenReady(item, ms: 90_000,
                                          owner: controller.seekPreparationOwner(at: 90_000))
        XCTAssertEqual(seeks, [90_000], "A new viewer destination revokes the native retry")
        XCTAssertEqual(controller.currentMs, 30_000)
        XCTAssertEqual(controller.positionForPlaybackStop(), 30_000)
    }

    func testFailedVODResumeStopsAndRetainsTheSavedPosition() async throws {
        // A refused connection fails the real item at an uncontrolled moment,
        // and an already failed item takes the compatibility ladder instead of
        // the seek-failure stop this test is about. A silent origin keeps the
        // item unresolved, so only the stubbed seek decides the outcome.
        let silentOrigin = try SilentLoopbackOrigin()
        let port = try await silentOrigin.start()
        defer { silentOrigin.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        // A silent video item supplies no native picture evidence to the sampler.
        let decision = try coldDecision(hasVideo: true)
        let hls = try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"resume-failure","playlistUrl":"/hls/resume-failure/index.m3u8","mediaOriginMs":0,"vod":true}
        """.utf8))
        var seeks: [Int] = []
        var requests: [Double] = []
        let controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            itemPreparation: .init(ready: { _, _ in }, seek: { _, ms in
                seeks.append(ms)
                return false
            }), releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
            requestHlsSession: { _, _, body in
                requests.append(body.start ?? -1)
                XCTAssertEqual(body.start, 90)
                return hls
            }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) })
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Failed VOD resume")
        await controller.loadingTask?.value
        XCTAssertEqual(seeks, [90_000, 90_000])
        XCTAssertTrue(controller.isPlaybackBlocked)
        XCTAssertFalse(controller.isPlaying)
        controller.makePeriodicPlaybackObservation()()
        XCTAssertEqual(controller.currentMs, 90_000)
        XCTAssertEqual(controller.positionForPlaybackStop(), 90_000)
        XCTAssertTrue(controller.isPlaybackBlocked, "The periodic sample must preserve the seek failure")
        controller.retryAfterPlaybackFailure()
        try await waitUntil("failed resume Retry") { seeks.count == 4 && controller.isPlaybackBlocked }
        XCTAssertEqual(requests, [90, 90])
        controller.makePeriodicPlaybackObservation()()
        XCTAssertEqual(seeks, [90_000, 90_000, 90_000, 90_000])
        XCTAssertEqual(controller.currentMs, 90_000, "The reopen error handler must retain the resume target too")
        XCTAssertEqual(controller.positionForPlaybackStop(), 90_000)
        XCTAssertFalse(controller.isPlaying)
    }

    /// Reads the film position its item was last seeked to: zero for a new item.
    private final class FilmClockPlayer: AVPlayer {
        var filmMs = 0
        private(set) var attachments = 0
        override func currentTime() -> CMTime { CMTime(value: Int64(filmMs), timescale: 1_000) }
        override func replaceCurrentItem(with item: AVPlayerItem?) {
            if item != nil { attachments += 1 }
            filmMs = 0
            super.replaceCurrentItem(with: item)
        }
    }

    /// A server restart ends the session. The playing item fails, the other
    /// node answers 410, and the reopen has to land where the viewer was. The
    /// recovery used to run in the failed item's event task, which attaching a
    /// replacement cancels: the second item never seeked, its zero clock became
    /// the film position, and the reopened stream was stopped by its own
    /// `CancellationError`.
    func testServerRestartReopensAtTheFilmPositionAfterEveryNodeRefusesTheSession() async throws {
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let restarted = try SilentLoopbackOrigin(
            answer: "HTTP/1.1 410 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        let restartedPort = try await restarted.start()
        defer { restarted.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer {
            Session.shared.configureNodeOrigins([], primary: prior.origin)
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }

        let decision = try coldDecision(hasVideo: true)
        let player = FilmClockPlayer()
        var starts: [Double?] = []
        var seeks: [Int] = []
        var selection = PlayerController.MediaSelectionPreparation()
        selection.audio = { _, _ in nil }
        selection.native = { _, _, _ in .init(hasSubtitleOptions: false, apply: { true }) }
        let controller = PlayerController(
            player: player, requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            mediaSelectionPreparation: selection,
            itemPreparation: .init(ready: { item, _ in
                try Task.checkCancellation()
                // Only the second item meets the node that answers 410.
                guard player.attachments == 2 else { return }
                while item.status == .unknown { try await Task.sleep(for: .milliseconds(5)) }
                throw item.error ?? PlaybackPreparationError.failed
            }, seek: { _, position in
                seeks.append(position)
                player.filmMs = position
                return true
            }),
            releaseHlsSession: { _, _ in },
            requestHlsSession: { _, _, body in
                starts.append(body.start)
                // The host app checks its own saved server while tests run and
                // points this shared session back at it when that fails.
                Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
                let id = "restart-\(starts.count)"
                return try JSONDecoder().decode(HlsStart.self, from: Data("""
                {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8","mediaOriginMs":0,
                 "vod":true,"deliveredDynamicRange":"dolby_vision"}
                """.utf8))
            }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Server restart")
        await controller.loadingTask?.value
        controller.observeAttachmentPlayback(positionMs: 95_000, playing: true)
        Session.shared.configureNodeOrigins(["http://127.0.0.1:\(restartedPort)"],
                                            primary: "http://127.0.0.1:\(port)")
        let observe = controller.makePeriodicPlaybackObservation()

        let failed = try XCTUnwrap(player.currentItem)
        NotificationCenter.default.post(
            name: .AVPlayerItemFailedToPlayToEndTime, object: failed,
            userInfo: [AVPlayerItemFailedToPlayToEndTimeErrorKey:
                NSError(domain: NSURLErrorDomain, code: NSURLErrorResourceUnavailable)]
        )
        // AVPlayer decides when the refused item fails, so this waits longer
        // than a stubbed step needs.
        let deadline = ContinuousClock.now + .seconds(30)
        while !(player.attachments == 3 && (seeks.count == 2 || controller.isPlaybackBlocked)),
              ContinuousClock.now < deadline {
            observe()
            try await Task.sleep(for: .milliseconds(10))
        }
        // Let the reopen finish, or fail.
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(starts, [90, 90], "The replacement must be asked for the film position")
        XCTAssertEqual(seeks, [90_000, 90_000], "The replacement must be seeked to the film position")
        XCTAssertFalse(controller.isPlaybackBlocked, "A healthy replacement must keep playing")
        XCTAssertTrue(controller.isPlaying)
        XCTAssertEqual(controller.currentMs, 90_000)
    }

    /// An item that failed before its seek reads zero, and recovery reopens at
    /// `currentMs`.
    func testAFailedItemsClockIsNotAFilmPosition() async throws {
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        let (controller, model, player) = try restartFixture { _, id in PlaybackSessionStatus(id: id) }
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Failed clock")
        await controller.loadingTask?.value
        let observe = controller.makePeriodicPlaybackObservation()
        player.filmMs = 91_000
        observe()
        XCTAssertEqual(controller.currentMs, 91_000)

        let item = FailedClockItem(url: URL(fileURLWithPath: "/failed-before-its-seek"))
        player.replaceCurrentItem(with: item)
        item.hasFailed = true
        XCTAssertTrue(player.currentItem === item)
        observe()
        XCTAssertEqual(controller.currentMs, 91_000)
    }

    func testStatusPollEndsWhenTheServerSaysTheSessionIsGone() async throws {
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        var polls = 0
        let (controller, model, _) = try restartFixture { _, _ in
            polls += 1
            // A restarting owner is worth asking again; a lost one is not.
            if polls == 1 { throw APIError.http(503) }
            throw APIError.refused(status: 410, code: "media_owner_lost", message: "gone", positionMs: 90_000)
        }
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Gone session")
        await controller.loadingTask?.value
        try await Task.sleep(for: .seconds(5))
        XCTAssertEqual(polls, 2, "The 503 is asked again and the 410 is final")
        XCTAssertFalse(controller.isPlaybackBlocked, "Buffered media keeps playing")
    }

    /// The recovery has its own task, so closing the player cannot cancel it.
    /// Its fences have to stop it from reviving a player nobody is watching.
    func testStopDuringAnItemRecoveryAttachesAndCreatesNothingMore() async throws {
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let other = try SilentLoopbackOrigin()
        let otherPort = try await other.start()
        defer { other.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer {
            Session.shared.configureNodeOrigins([], primary: prior.origin)
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }
        var creates = 0
        var preparations = 0
        var heldRecovery: CheckedContinuation<Void, Never>?
        let (controller, model, player) = try restartFixture(
            ready: { _, _ in
                preparations += 1
                guard preparations == 2 else { return }
                await withCheckedContinuation { heldRecovery = $0 }
                throw PlaybackPreparationError.failed
            },
            onCreate: { creates += 1 }
        ) { _, id in PlaybackSessionStatus(id: id) }
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Stop during recovery")
        await controller.loadingTask?.value
        Session.shared.configureNodeOrigins(["http://127.0.0.1:\(otherPort)"],
                                            primary: "http://127.0.0.1:\(port)")
        NotificationCenter.default.post(
            name: .AVPlayerItemFailedToPlayToEndTime, object: try XCTUnwrap(player.currentItem),
            userInfo: [AVPlayerItemFailedToPlayToEndTimeErrorKey:
                NSError(domain: NSURLErrorDomain, code: NSURLErrorResourceUnavailable)]
        )
        try await waitUntil("the recovery to hold on its replacement") { heldRecovery != nil }
        XCTAssertEqual(player.attachments, 2)

        controller.stop()
        heldRecovery?.resume()
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(player.attachments, 2, "A closed player must not be given another item")
        XCTAssertEqual(creates, 1, "A closed player must not open another session")
        XCTAssertNil(player.currentItem)
        XCTAssertFalse(controller.isPlaybackBlocked)
    }

    private func restartFixture(
        ready: @escaping @MainActor (AVPlayerItem, PlayerItemReadiness.Context) async throws -> Void = { _, _ in },
        onCreate: @escaping @MainActor () -> Void = {},
        status: @escaping @MainActor (AppModel, String) async throws -> PlaybackSessionStatus
    ) throws -> (PlayerController, AppModel, FilmClockPlayer) {
        let decision = try coldDecision(hasVideo: true)
        let player = FilmClockPlayer()
        var selection = PlayerController.MediaSelectionPreparation()
        selection.audio = { _, _ in nil }
        selection.native = { _, _, _ in .init(hasSubtitleOptions: false, apply: { true }) }
        let controller = PlayerController(
            player: player, requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            mediaSelectionPreparation: selection,
            itemPreparation: .init(ready: ready, seek: { _, position in
                player.filmMs = position
                return true
            }),
            releaseHlsSession: { _, _ in },
            requestHlsSession: { _, _, _ in
                onCreate()
                return try JSONDecoder().decode(HlsStart.self, from: Data("""
                {"sessionId":"gone-1","playlistUrl":"/hls/gone-1/index.m3u8","mediaOriginMs":0,"vod":true}
                """.utf8))
            }, requestHlsStatus: status
        )
        return (controller, AppModel(startServices: false), player)
    }

    #if os(tvOS)
    /// A stubbed seek never moves AVPlayer's clock, so a periodic position
    /// sample between the seek and the failure would restart the film at zero.
    private final class LandedSeekPlayer: AVPlayer {
        var landedMs = 0
        override func currentTime() -> CMTime { CMTime(value: Int64(landedMs), timescale: 1_000) }
    }

    func testObservedDisplaySwitchRetrySeeksAndReconcilesTracksOnTheReplacement() async throws {
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }

        let decision = try coldDecision(hasVideo: true)
        var displayCaps = caps
        displayCaps.display = DisplayCaps(hdr: true, dolbyVision: true)
        var seeks: [Int] = []
        var reconciledSubtitleItems: [AVPlayerItem] = []
        var preferredAudioPreparations = 0
        var requests = 0
        var selection = PlayerController.MediaSelectionPreparation()
        // HLS startup audio belongs to the server; native subtitle selection runs on both items.
        selection.audio = { _, _ in
            preferredAudioPreparations += 1
            return nil
        }
        selection.native = { _, _, item in
            .init(hasSubtitleOptions: false, apply: {
                reconciledSubtitleItems.append(item)
                return true
            })
        }
        let player = LandedSeekPlayer()
        let controller = PlayerController(
            player: player, requestPlaybackDecision: { _, _, _, _ in (decision, displayCaps) },
            mediaSelectionPreparation: selection,
            itemPreparation: .init(ready: { _, _ in }, seek: { _, position in
                seeks.append(position)
                player.landedMs = position
                return true
            }),
            releaseHlsSession: { _, _ in },
            requestHlsSession: { _, _, _ in
                requests += 1
                let id = "display-switch-\(requests)"
                return try JSONDecoder().decode(HlsStart.self, from: Data("""
                {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8","mediaOriginMs":0,
                 "vod":true,"deliveredDynamicRange":"dolby_vision"}
                """.utf8))
            }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.localVideoEvidenceForTesting = { _, _ in
            LocalVideoEvidence(bindingMatches: true, targetVisible: true, readyForDisplay: false)
        }
        let display = NSObject()
        var sampledSwitch = false
        controller.displaySwitchStateForTesting = {
            let switching = !sampledSwitch
            sampledSwitch = true
            return .init(manager: display, switching: switching, supportsDolbyVision: !switching)
        }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Display switch")
        await controller.loadingTask?.value
        let failed = try XCTUnwrap(controller.player.currentItem)
        let error = NSError(domain: AVFoundationErrorDomain,
                            code: AVError.Code.noCompatibleAlternatesForExternalDisplay.rawValue)
        NotificationCenter.default.post(name: .AVPlayerItemFailedToPlayToEndTime, object: failed,
                                        userInfo: [AVPlayerItemFailedToPlayToEndTimeErrorKey: error])
        try await waitUntil("display retry applied subtitle selection to the replacement") {
            reconciledSubtitleItems.count == 2
        }
        XCTAssertEqual(requests, 2)
        XCTAssertEqual(seeks, [90_000, 90_000])
        XCTAssertTrue(reconciledSubtitleItems.first === failed)
        XCTAssertTrue(reconciledSubtitleItems.last === controller.player.currentItem)
        XCTAssertEqual(preferredAudioPreparations, 0)
        XCTAssertFalse(controller.player.currentItem === failed)
    }
    #endif

    #if os(tvOS)
    /// A paused item never drives the Match Content switch it needs, so the
    /// display is matched while the predecessor is still attached. A playing
    /// open must not pay for that wait.
    func testPausedReopenMatchesTheDisplayBeforeItsItemAttaches() async throws {
        // An origin that never answers keeps the item from failing under the test.
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }

        let decision = try coldDecision(hasVideo: true)
        var matched: [(item: AVPlayerItem, attached: AVPlayerItem?)] = []
        var requests = 0
        weak var observed: PlayerController?
        var preparation = PlayerController.ItemPreparation(ready: { _, _ in }, seek: { _, _ in true })
        var stopDuringMatch = false
        var currentAfterStop: Bool?
        preparation.display = { item, isCurrent in
            matched.append((item, observed?.player.currentItem))
            XCTAssertTrue(isCurrent())
            guard stopDuringMatch else { return }
            observed?.stop()
            currentAfterStop = isCurrent()
        }
        // Track lookups would wait on the silent origin.
        var selection = PlayerController.MediaSelectionPreparation()
        selection.audio = { _, _ in nil }
        selection.native = { _, _, _ in .init(hasSubtitleOptions: false, apply: { true }) }
        let controller = PlayerController(
            requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            mediaSelectionPreparation: selection,
            itemPreparation: preparation,
            releaseHlsSession: { _, _ in },
            requestHlsSession: { _, _, _ in
                requests += 1
                return try JSONDecoder().decode(HlsStart.self, from: Data("""
                {"sessionId":"paused-\(requests)","playlistUrl":"/hls/paused-\(requests)/index.m3u8",
                 "mediaOriginMs":0,"vod":true,"deliveredDynamicRange":"dolby_vision"}
                """.utf8))
            }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        observed = controller
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 90_000,
                         durationMs: 600_000, title: "Paused display match")
        await controller.loadingTask?.value
        let incumbent = try XCTUnwrap(controller.player.currentItem)
        XCTAssertTrue(matched.isEmpty, "A playing start keeps AVPlayer's own wait")

        controller.setPlaybackRequested(false)
        controller.selectAudio(1)
        try await waitUntil("paused replacement attached") {
            controller.player.currentItem.map { $0 !== incumbent } ?? false
        }
        XCTAssertEqual(matched.count, 1)
        XCTAssertTrue(matched.first?.attached === incumbent, "The display is matched before the swap")
        XCTAssertTrue(matched.first?.item === controller.player.currentItem)
        XCTAssertFalse(controller.isPlaying)

        stopDuringMatch = true
        controller.selectAudio(2)
        try await waitUntil("stopped while matching") { currentAfterStop != nil }
        XCTAssertEqual(currentAfterStop, false, "A stopped open may not set the display mode")
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertNil(controller.player.currentItem, "A stopped open may not attach its item")
    }

    func testDisplayCriteriaLoadCannotOutlastItsBound() async {
        var stuck: CheckedContinuation<Int?, Never>?
        let began = ContinuousClock.now
        let late: Int? = await PlaybackDisplayCriteria.answer(within: .milliseconds(50)) {
            // Ignores cancellation, as a system load may.
            await withCheckedContinuation { stuck = $0 }
        }
        XCTAssertNil(late)
        XCTAssertLessThan(ContinuousClock.now - began, .seconds(2))
        stuck?.resume(returning: 1)
        let prompt = await PlaybackDisplayCriteria.answer(within: .seconds(5)) { 24 }
        XCTAssertEqual(prompt, 24)
    }

    /// A growing session that starts at zero never waits for readiness, so its
    /// open asks for the display mode while the item is still unknown.
    func testGrowingStartMatchesTheDisplayOnceItsItemIsReady() async throws {
        let origin = try SilentLoopbackOrigin()
        let port = try await origin.start()
        defer { origin.stop() }
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:\(port)", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }

        let decision = try coldDecision(hasVideo: true)
        var asked: [AVPlayerItem] = []
        var waits = 0
        var preparation = PlayerController.ItemPreparation(
            ready: { _, _ in waits += 1 }, seek: { _, _ in true }
        )
        weak var observed: PlayerController?
        var matching = false
        preparation.display = { _, _ in
            // The incumbent becomes ready while its paused successor prepares.
            guard let observed, let incumbent = observed.player.currentItem else { return }
            matching = true
            observed.installItemObserver(for: incumbent)
            try? await Task.sleep(for: .milliseconds(100))
        }
        preparation.applyDisplay = { item in
            asked.append(item)
            // `true` would log the asset's criteria, which blocks on the silent origin.
            return false
        }
        var selection = PlayerController.MediaSelectionPreparation()
        selection.audio = { _, _ in nil }
        selection.native = { _, _, _ in .init(hasSubtitleOptions: false, apply: { true }) }
        let controller = PlayerController(
            requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            mediaSelectionPreparation: selection,
            itemPreparation: preparation,
            releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in },
            requestHlsSession: { _, _, _ in
                try JSONDecoder().decode(HlsStart.self, from: Data("""
                {"sessionId":"growing-1","playlistUrl":"/hls/growing-1/index.m3u8",
                 "mediaOriginMs":0,"vod":false,"deliveredDynamicRange":"hdr10"}
                """.utf8))
            }, requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) }
        )
        observed = controller
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 0,
                         durationMs: 600_000, title: "Growing display match")
        await controller.loadingTask?.value
        let opened = try XCTUnwrap(controller.player.currentItem)
        XCTAssertEqual(waits, 0, "A growing start is not held behind readiness")
        XCTAssertTrue(asked.allSatisfy { $0 === opened && $0.status == .unknown })

        // The loopback item can never become ready; this one already is.
        let ready = ReadyDisplayItem(asset: opened.asset)
        controller.player.replaceCurrentItem(with: ready)
        controller.installItemObserver(for: ready)
        try await waitUntil("display matched at readiness") { asked.last === ready }

        // A late event for an item the viewer has left changes nothing.
        let left = ReadyDisplayItem(asset: opened.asset)
        controller.installItemObserver(for: left)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertFalse(asked.contains { $0 === left })

        let before = asked.filter { $0 === ready }.count
        controller.setPlaybackRequested(false)
        controller.selectAudio(1)
        try await waitUntil("paused successor attached") {
            controller.player.currentItem.map { $0 !== ready } ?? false
        }
        XCTAssertTrue(matching)
        XCTAssertEqual(asked.filter { $0 === ready }.count, before,
                       "The item being replaced may not take the display mode back")
    }
    #endif

    func testPreparedSeekDeadlineFailsWithoutWaitingForAVPlayer() async throws {
        let decisionEntered = expectation(description: "decision suspended")
        let seekEntered = expectation(description: "replacement seek suspended")
        let deadlineEntered = expectation(description: "replacement deadline suspended")
        let returned = expectation(description: "replacement preparation returned")
        var decision: CheckedContinuation<(decision: Decision, caps: DeviceCaps), Error>?
        var finishSeek: CheckedContinuation<Bool, Never>?
        var expire: CheckedContinuation<Void, Error>?
        let preparation = PlayerController.ItemPreparation(ready: { _, _ in }, seek: { _, _ in
            await withCheckedContinuation {
                finishSeek = $0
                seekEntered.fulfill()
            }
        })
        let controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in
            try await withCheckedThrowingContinuation {
                decision = $0
                decisionEntered.fulfill()
            }
        }, itemPreparation: preparation, waitNativeSeekDeadline: {
            try await withCheckedThrowingContinuation {
                expire = $0
                deadlineEntered.fulfill()
            }
        })
        let model = AppModel(startServices: false)
        start(controller, model: model)
        let load = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [decisionEntered], timeout: 3)
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/replacement-seek-timeout"))
        controller.player.replaceCurrentItem(with: item)
        let owner = controller.seekPreparationOwner(at: 90_000)
        var failure: Error?
        let operation = Task {
            do { try await controller.seekWhenReady(item, ms: 90_000, owner: owner) }
            catch { failure = error }
            returned.fulfill()
        }
        await fulfillment(of: [seekEntered, deadlineEntered], timeout: 3)
        try XCTUnwrap(expire).resume()
        await fulfillment(of: [returned], timeout: 3)
        await operation.value
        XCTAssertTrue(try XCTUnwrap(failure).localizedDescription.contains("took too long"))
        controller.stop()
        finishSeek?.resume(returning: true)
        decision?.resume(throwing: CancellationError())
        await load.value
    }

    func testPreparedSeekRejectsANewerDestinationBeforeMutatingThePlayer() async throws {
        try await checkPreparedSeek(change: "seek")
    }

    func testPreparedSeekRejectsANewerItemBeforeMutatingThePlayer() async throws {
        try await checkPreparedSeek(change: "item")
    }

    func testPreparedSeekIgnoresAStaleReadinessError() async throws {
        try await checkPreparedSeek(change: "error")
    }

    func testPauseDuringResumePreparationRetainsTheResumeDestination() async throws {
        try await checkPreparedSeek(change: "pause")
    }

    private func checkPreparedSeek(change: String) async throws {
        let decisionEntered = expectation(description: "decision suspended")
        var decision: CheckedContinuation<(decision: Decision, caps: DeviceCaps), Error>?
        let readyEntered = expectation(description: "item readiness suspended")
        var readiness: CheckedContinuation<Void, Error>?
        var seeks: [Int] = []
        let itemPreparation = PlayerController.ItemPreparation(ready: { _, _ in
            try await withCheckedThrowingContinuation {
                readiness = $0
                readyEntered.fulfill()
            }
        }, seek: { _, ms in seeks.append(ms); return true })
        let controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in
            try await withCheckedThrowingContinuation {
                decision = $0
                decisionEntered.fulfill()
            }
        }, itemPreparation: itemPreparation)
        let model = AppModel(startServices: false)
        start(controller, model: model)
        let load = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [decisionEntered], timeout: 3)
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/prepared-seek-owner"))
        controller.player.replaceCurrentItem(with: item)
        let owner = controller.seekPreparationOwner(at: 90_000)
        let operation = Task { try await controller.seekWhenReady(item, ms: 90_000, owner: owner) }
        await fulfillment(of: [readyEntered], timeout: 3)
        switch change {
        case "pause": controller.togglePlayPause()
        case "item": controller.player.replaceCurrentItem(with: AVPlayerItem(url: URL(fileURLWithPath: "/new-owner")))
        default: controller.seek(toMs: 30_000)
        }
        if change == "error" {
            try XCTUnwrap(readiness).resume(throwing: APIError.transport("old item failed"))
        } else {
            try XCTUnwrap(readiness).resume()
        }
        try await operation.value
        XCTAssertEqual(seeks, change == "pause" ? [90_000] : [])
        if change == "pause" { XCTAssertFalse(controller.wantsPlayback) }
        controller.stop()
        try XCTUnwrap(decision).resume(throwing: CancellationError())
        await load.value
    }

    private func checkLateDecision(fails: Bool) async throws {
        let enteredA = expectation(description: "decision A suspended")
        let enteredB = expectation(description: "decision B suspended")
        var requests: [Int: CheckedContinuation<(decision: Decision, caps: DeviceCaps), Error>] = [:]
        let controller = PlayerController(requestPlaybackDecision: { _, file, _, _ in
            try await withCheckedThrowingContinuation { continuation in
                requests[file] = continuation
                (file == 1 ? enteredA : enteredB).fulfill()
            }
        })
        let model = AppModel(startServices: false)
        start(controller, model: model)
        let loadA = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [enteredA], timeout: 3)
        controller.stop()
        start(controller, model: model, file: 2)
        let loadB = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [enteredB], timeout: 3)
        controller.seek(toMs: 90_000)
        controller.togglePlayPause()
        let before = controller.pendingPlaybackIntentForTesting
        if fails {
            try XCTUnwrap(requests.removeValue(forKey: 1)).resume(throwing: APIError.transport("old title"))
        } else {
            let decision = try JSONDecoder().decode(Decision.self, from: Data(
                #"{"fileId":1,"method":"direct_play","playUrl":"/old-title"}"#.utf8
            ))
            try XCTUnwrap(requests.removeValue(forKey: 1)).resume(returning: (decision, caps))
        }
        await loadA.value
        XCTAssertNil(controller.decision)
        XCTAssertFalse(controller.isPlaybackBlocked)
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(controller.pendingPlaybackIntentForTesting.targetMs, before.targetMs)
        XCTAssertEqual(controller.pendingPlaybackIntentForTesting.generation, before.generation)
        controller.stop()
        try XCTUnwrap(requests.removeValue(forKey: 2)).resume(throwing: CancellationError())
        await loadB.value
    }

    #if os(iOS)
    func testSameItemOpenOrFailoverReconcilesBInsteadOfCommittingDelayedA() async throws {
        let (path, url) = try makeOfflineAudio()
        defer { try? FileManager.default.removeItem(at: url) }
        let preparedA = expectation(description: "old native selection prepared")
        let committedB = expectation(description: "new selection committed")
        var releaseA: CheckedContinuation<Void, Never>?
        var preparedCount = 0
        var commits: [Int?] = []
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in nil }
        preparation.native = { index, _, _ in
            preparedCount += 1
            if preparedCount == 1 {
                await withCheckedContinuation { continuation in
                    releaseA = continuation
                    preparedA.fulfill()
                }
            }
            return .init(hasSubtitleOptions: true, apply: {
                commits.append(index)
                if commits.count == 1 { committedB.fulfill() }
                return true
            })
        }
        let controller = PlayerController(mediaSelectionPreparation: preparation, canPlayOffline: { _ in true })
        let model = AppModel(startServices: false)
        var offline = offlineItem(path: path)
        offline.subtitleIndex = 0
        controller.startOffline(model: model, item: offline)
        let opening = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [preparedA], timeout: 3)
        controller.selectSubtitle(nil)
        await fulfillment(of: [committedB], timeout: 3)
        try XCTUnwrap(releaseA).resume()
        await opening.value
        XCTAssertEqual(commits, [nil, nil], "the delayed selected-track preparation cannot overwrite Off; open reconciles afresh")
        XCTAssertNil(controller.selectedSubtitle)
        controller.stop()
    }
    #endif

    func testPreferredAudioPreparationCannotOverwriteANewerExplicitChoice() async throws {
        let decisionEntered = expectation(description: "decision suspended")
        var decisions: [CheckedContinuation<(decision: Decision, caps: DeviceCaps), Error>] = []
        let preparedAudio = expectation(description: "preferred audio suspended")
        var releaseAudio: CheckedContinuation<Void, Never>?
        var audioCommits = 0
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in
            await withCheckedContinuation {
                releaseAudio = $0
                preparedAudio.fulfill()
            }
            return { audioCommits += 1 }
        }
        preparation.native = { _, _, _ in .init(hasSubtitleOptions: true, apply: { true }) }
        let controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in
            try await withCheckedThrowingContinuation {
                decisions.append($0)
                if decisions.count == 1 { decisionEntered.fulfill() }
            }
        }, mediaSelectionPreparation: preparation)
        let model = AppModel(startServices: false)
        start(controller, model: model)
        let load = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [decisionEntered], timeout: 3)
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/not-loaded-by-this-selection-test"))
        controller.player.replaceCurrentItem(with: item)
        let opening = Task { await controller.reconcileNativeMediaSelections(to: item) }
        await fulfillment(of: [preparedAudio], timeout: 3)
        controller.selectAudio(7)
        try XCTUnwrap(releaseAudio).resume()
        await opening.value
        XCTAssertEqual(audioCommits, 0)
        XCTAssertEqual(controller.selectedAudio, 7)
        controller.stop()
        for decision in decisions { decision.resume(throwing: CancellationError()) }
        await load.value
    }

    func testCancelledMediaSelectionPreparationCannotApplyLateTracks() async throws {
        let decisionEntered = expectation(description: "decision suspended")
        var decision: CheckedContinuation<(decision: Decision, caps: DeviceCaps), Error>?
        let preparedAudio = expectation(description: "audio suspended")
        var releaseAudio: CheckedContinuation<Void, Never>?
        var audioCommits = 0
        var subtitlePreparations = 0
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in
            await withCheckedContinuation { releaseAudio = $0; preparedAudio.fulfill() }
            return { audioCommits += 1 }
        }
        preparation.native = { _, _, _ in
            subtitlePreparations += 1
            return .init(hasSubtitleOptions: true, apply: { true })
        }
        let controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in
            try await withCheckedThrowingContinuation { decision = $0; decisionEntered.fulfill() }
        }, mediaSelectionPreparation: preparation)
        let model = AppModel(startServices: false)
        start(controller, model: model)
        let load = try XCTUnwrap(controller.loadingTask)
        await fulfillment(of: [decisionEntered], timeout: 3)
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/cancelled-selection-test"))
        controller.player.replaceCurrentItem(with: item)
        let selection = Task { await controller.reconcileNativeMediaSelections(to: item) }
        await fulfillment(of: [preparedAudio], timeout: 3)
        selection.cancel()
        try XCTUnwrap(releaseAudio).resume()
        await selection.value
        XCTAssertEqual(audioCommits, 0)
        XCTAssertEqual(subtitlePreparations, 0)
        controller.stop()
        try XCTUnwrap(decision).resume(throwing: CancellationError())
        await load.value
    }

    // MARK: - M5: the create "not yet" retry sequence

    /// The create endpoint, scripted. Each attempt takes the next answer; a
    /// `nil` answer holds the create open until the test resolves it, which is
    /// how a server that never finishes is expressed.
    private final class Creates {
        struct Attempt {
            let file: Int
            let body: CreateSessionRequest
            var continuation: CheckedContinuation<HlsStart, Error>?
        }
        var attempts: [Attempt] = []
        var answers: [Result<HlsStart, Error>?] = []

        func request(file: Int, body: CreateSessionRequest) async throws -> HlsStart {
            let index = attempts.count
            let answer = index < answers.count ? answers[index] : answers.last ?? nil
            if let answer {
                attempts.append(Attempt(file: file, body: body, continuation: nil))
                return try answer.get()
            }
            return try await withCheckedThrowingContinuation {
                attempts.append(Attempt(file: file, body: body, continuation: $0))
            }
        }

        func resolve(_ index: Int, with result: Result<HlsStart, Error>) {
            let continuation = attempts[index].continuation
            attempts[index].continuation = nil
            continuation?.resume(with: result)
        }

        func cancelAll() {
            for index in attempts.indices { resolve(index, with: .failure(CancellationError())) }
        }
    }

    /// M5's one clock. Every wait the sequence takes arrives here with the
    /// milliseconds it asked for, and the test decides when it returns — so a
    /// sixty-second absolute deadline costs the suite nothing.
    private final class RetryWaits {
        struct Wait {
            let ms: Int
            var continuation: CheckedContinuation<Void, Error>?
        }
        var waits: [Wait] = []

        func wait(_ ms: Int) async throws {
            try await withCheckedThrowingContinuation { waits.append(Wait(ms: ms, continuation: $0)) }
        }

        func fire(_ index: Int) {
            let continuation = waits[index].continuation
            waits[index].continuation = nil
            continuation?.resume()
        }

        func cancelAll() {
            for index in waits.indices {
                let continuation = waits[index].continuation
                waits[index].continuation = nil
                continuation?.resume(throwing: CancellationError())
            }
        }
    }

    private func stillBuilding(_ code: String = "startup_timeout") -> Error {
        APIError.refused(status: 503, code: code, message: "the transcoder is still starting", positionMs: nil)
    }

    private func hlsStart(_ id: String) throws -> HlsStart {
        try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"\(id)","playlistUrl":"/hls/\(id)/index.m3u8"}
        """.utf8))
    }

    /// The property with a leaked transcode on the other side of it: a session
    /// the server produces AFTER the absolute deadline belongs to nobody, and
    /// an encoder nobody is watching is a hardware slot held for nobody.
    func testACreateThatLandsAfterTheDeadlineIsReleasedAndNeverAttached() async throws {
        let decisions = Decisions()
        let creates = Creates()
        let waits = RetryWaits()
        var released: [String] = []
        creates.answers = [nil]
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            },
            waitCreateRetry: { ms in try await waits.wait(ms) },
            releaseHlsSession: { _, sessionId in released.append(sessionId) },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in try await creates.request(file: file, body: body) }
        )
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); creates.cancelAll(); waits.cancelAll() }
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        try await waitUntil("the create is issued") { creates.attempts.count == 1 }
        // Exactly one wait is armed, and it is the ABSOLUTE deadline: the
        // backoff is only asked for after an attempt has failed.
        try await waitUntil("the deadline watchdog is armed") { waits.waits.count == 1 }
        XCTAssertEqual(waits.waits[0].ms, PlaybackCreateRetry.deadlineMs)
        XCTAssertTrue(released.isEmpty, "nothing is released before the deadline")
        waits.fire(0)
        try await waitUntil("the owner raises its prompt on the clock") {
            controller.surface.surface.cls == .exhausted
        }
        XCTAssertTrue(
            controller.surface.surface.playerStopped,
            "the owner stops the player before it raises a blocking fault"
        )
        XCTAssertEqual(controller.player.rate, 0)
        XCTAssertTrue(released.isEmpty, "the create is still in flight")
        // …and now the server finally answers.
        creates.resolve(0, with: .success(try hlsStart("late")))
        try await waitUntil("the late session is released") { released == ["late"] }
        XCTAssertNil(controller.player.currentItem, "a released session is never attached")
        XCTAssertEqual(
            controller.surface.surface.cls,
            .exhausted,
            "releasing it does not raise a second fault"
        )
    }

    func testStopReleasesTheAttachedSessionThroughItsConfiguredOwnerExactlyOnce() async throws {
        let model = AppModel(startServices: false)
        let decisions = Decisions()
        let creates = Creates()
        let waits = RetryWaits()
        var released: [String] = []
        creates.answers = [.success(try hlsStart("stopped-owned-session"))]
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            },
            waitCreateRetry: { ms in try await waits.wait(ms) },
            releaseHlsSession: { owner, sessionId in
                XCTAssertTrue(owner === model)
                released.append(sessionId)
            },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in try await creates.request(file: file, body: body) }
        )
        defer { controller.stop(); decisions.cancelAll(); creates.cancelAll(); waits.cancelAll() }
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        try await waitUntil("owned HLS item attached") { controller.player.currentItem != nil }
        controller.stop()
        try await waitUntil("captured session released through configured owner") { released == ["stopped-owned-session"] }
        controller.stop()
        await Task.yield()
        XCTAssertEqual(released, ["stopped-owned-session"])
        XCTAssertNil(controller.player.currentItem)
    }

    /// The ladder, through the shipped `open()`: the same identity on every
    /// rung, the review's three delays, and the prompt when it is spent.
    func testTheCreateLadderReplaysOneIdentityAndThenRaisesExhausted() async throws {
        let decisions = Decisions()
        let creates = Creates()
        let waits = RetryWaits()
        creates.answers = [.failure(stillBuilding())]
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            },
            waitCreateRetry: { ms in try await waits.wait(ms) },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in try await creates.request(file: file, body: body) }
        )
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); creates.cancelAll(); waits.cancelAll() }
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        try await waitUntil("the first attempt") { creates.attempts.count == 1 }
        try await waitUntil("one absolute deadline is armed") { waits.waits.contains { $0.ms == PlaybackCreateRetry.deadlineMs } }
        for (rung, delay) in [1_000, 2_000, 4_000].enumerated() {
            try await waitUntil("the backoff for rung \(rung)") { waits.waits.contains { $0.ms == delay && $0.continuation != nil } }
            let index = try XCTUnwrap(waits.waits.firstIndex { $0.ms == delay && $0.continuation != nil })
            XCTAssertEqual(waits.waits[index].ms, delay, "rung \(rung) of the ladder")
            waits.fire(index)
            try await waitUntil("attempt \(rung + 2)") { creates.attempts.count == rung + 2 }
        }
        XCTAssertEqual(waits.waits.filter { $0.ms == PlaybackCreateRetry.deadlineMs }.count, 1)
        XCTAssertEqual(waits.waits.filter { $0.ms != PlaybackCreateRetry.deadlineMs }.map(\.ms), [1_000, 2_000, 4_000])
        try await waitUntil("the ladder is spent") { controller.surface.surface.cls == .exhausted }
        XCTAssertEqual(creates.attempts.count, 4, "three retries, and then the owner gives up")
        let identities = Set(creates.attempts.compactMap { $0.body.requestId })
        XCTAssertEqual(identities.count, 1, "every rung replays ONE request identity")
        XCTAssertTrue(controller.surface.surface.playerStopped)
    }

    /// The Apple wiring for the pause ruling, end to end and behaviourally:
    /// the presenter's own clock raises the real wait from the real transport
    /// status, the reducer draws it after the real 350 ms debounce, and the
    /// viewer's own pause retires it.
    ///
    /// `AVPlayer` reports `.waitingToPlayAtSpecifiedRate` when it has been
    /// asked to play and has nothing to play, which is the one way a headless
    /// test reaches that status at all: an item over a playlist URL nothing
    /// serves never readies. The decision is left pending, so nothing is ever
    /// attached, nothing is changing, and the context is `attached` the moment
    /// a frame is declared.
    #if DEBUG
    func testTheViewersPauseRetiresTheWaitThePresentersClockRaised() async throws {
        let decisions = Decisions()
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            }
        )
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll() }
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        controller.noteFramePresentedForTesting()
        controller.player.play()
        try await waitUntil("the transport reports a wait") {
            controller.player.timeControlStatus == .waitingToPlayAtSpecifiedRate
        }
        try await waitUntil("the presenter's clock raises the wait and draws it") {
            controller.surface.surface.source == "media_waiting"
                && controller.surface.kind == .blocking
        }
        XCTAssertEqual(controller.surface.surface.cls, .buffering)
        XCTAssertEqual(controller.progressSurfaceRender, .blocking)
        XCTAssertFalse(controller.isPlaybackBlocked, "a spinner asks the viewer nothing")
        XCTAssertTrue(controller.wantsPlayback)

        // The viewer pauses. The wait was about a player that wanted media, so
        // it is now about nothing.
        controller.togglePlayPause()
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(
            controller.surface.kind, .none,
            "a buffer that fills while the viewer is paused must not leave a spinner behind"
        )
        XCTAssertTrue(controller.surface.faults.isEmpty)
    }
    #endif

    /// A6, closed. Two create sequences overlap by the ordinary route — the
    /// viewer leaves a cold start that is still waiting on its create and puts
    /// another title on — and the abandoned one's exit must retire only its
    /// OWN epoch. Retire the counter unconditionally and the survivor is left
    /// with no watchdog at all: its deadline fires into a guard that no longer
    /// matches, so a title that never starts sits on a spinner for ever with
    /// no prompt and no way back.
    ///
    /// Until now the only thing that held this was a source-shape assertion in
    /// `tests/playback/web-policy.test.js`, which reads the Swift as text.
    /// This runs it.
    func testAnAbandonedCreateSequenceRetiresOnlyItsOwnEpoch() async throws {
        let decisions = Decisions()
        let creates = Creates()
        let waits = RetryWaits()
        var released: [String] = []
        creates.answers = [nil, nil]
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            },
            waitCreateRetry: { ms in try await waits.wait(ms) },
            releaseHlsSession: { _, sessionId in released.append(sessionId) },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in try await creates.request(file: file, body: body) }
        )
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); creates.cancelAll(); waits.cancelAll() }

        // The sequence that is about to be abandoned.
        start(controller, model: model, file: 1)
        try await waitUntil("the first decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(file: 1), caps)))
        try await waitUntil("the first create") { creates.attempts.count == 1 }
        try await waitUntil("its deadline watchdog") { waits.waits.count == 1 }

        // The viewer moves on. The create above is still in flight.
        controller.stop()
        start(controller, model: model, file: 2)
        try await waitUntil("the second decision") { decisions.requests.count == 2 }
        decisions.resolve(1, with: .success((try coldDecision(file: 2), caps)))
        try await waitUntil("the second create") { creates.attempts.count == 2 }
        try await waitUntil("the survivor armed its own deadline") { waits.waits.count == 2 }
        XCTAssertEqual(waits.waits[1].ms, PlaybackCreateRetry.deadlineMs)

        // …and now the abandoned sequence finally gets its answer and exits.
        // The release is the proof it ran to the end, `defer` and all: a
        // session nobody is watching is handed straight back.
        creates.resolve(0, with: .success(try hlsStart("abandoned")))
        try await waitUntil("the abandoned sequence exited") { released == ["abandoned"] }

        // The survivor is still watched. Its deadline is the only thing that
        // can end a create that never answers, and it still ends it.
        waits.fire(1)
        try await waitUntil("the survivor's deadline still raises its prompt") {
            controller.surface.surface.cls == .exhausted
        }
        XCTAssertTrue(controller.surface.surface.playerStopped)
        XCTAssertEqual(controller.player.rate, 0)
    }

    /// The staged loading overlay, routed (§3.3 row 10). It is a
    /// `client_preparing` fault for as long as the open is in flight, it
    /// covers the picture without asking the viewer anything, and it is
    /// retired when the open settles — including when it settles by failing,
    /// which is the path a successful open's `intent_settled` never reaches.
    func testTheStagedOpenIsAPreparingFaultThatSettlesHoweverTheOpenEnds() async throws {
        let decisions = Decisions()
        let creates = Creates()
        let waits = RetryWaits()
        creates.answers = [nil]
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            },
            waitCreateRetry: { ms in try await waits.wait(ms) },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in try await creates.request(file: file, body: body) }
        )
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); creates.cancelAll(); waits.cancelAll() }
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        try await waitUntil("the create is issued") { creates.attempts.count == 1 }

        XCTAssertEqual(controller.surface.surface.source, "client_preparing")
        XCTAssertEqual(controller.surface.surface.cls, .preparing)
        XCTAssertEqual(
            controller.surface.kind, .blocking,
            "nothing is presenting yet, so the staged overlay covers the picture"
        )
        XCTAssertEqual(controller.progressSurfaceRender, .blocking)
        XCTAssertFalse(
            controller.isPlaybackBlocked,
            "a spinner covers pixels and asks nothing; it is not the input contract's `failed`"
        )
        XCTAssertNil(controller.surface.surface.title, "the overlay it replaces had no words")

        // The server refuses outright: no ladder, no retry, and `open` never
        // reaches the `intent_settled` a successful attach would emit.
        creates.resolve(0, with: .failure(
            APIError.refused(
                status: 503, code: "vod_disabled",
                message: "streaming is switched off on this server", positionMs: nil
            )
        ))
        try await waitUntil("the owner's terminal") {
            controller.surface.surface.cls == .stopped
        }
        XCTAssertTrue(
            controller.surface.faults.allSatisfy { $0.source != "client_preparing" },
            "the staged overlay is retired when the open settles, however it settled"
        )
        XCTAssertTrue(controller.surface.surface.playerStopped)
        XCTAssertTrue(controller.isPlaybackBlocked)
    }

    /// Row 6 is the `start` context. A create refused over a picture the viewer
    /// is watching is a refused CHANGE, and the sequence must not run there at
    /// all — no ladder, and no sixty-second watchdog stopping that player.
    #if DEBUG
    func testAChangeContextCreateIsNotRetriedAndArmsNoDeadline() async throws {
        let decisions = Decisions()
        let creates = Creates()
        let waits = RetryWaits()
        creates.answers = [.success(try hlsStart("first")), .failure(stillBuilding())]
        let controller = PlayerController(
            requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            },
            waitCreateRetry: { ms in try await waits.wait(ms) },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in try await creates.request(file: file, body: body) }
        )
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); creates.cancelAll(); waits.cancelAll() }
        start(controller, model: model)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        try await waitUntil("the first session") { creates.attempts.count == 1 }
        // The watchdog runs in its own Task; observing the create does not
        // guarantee that its injected deadline wait has been scheduled yet.
        try await waitUntil("the cold-start deadline") { !waits.waits.isEmpty }
        XCTAssertEqual(waits.waits.count, 1, "the cold start armed its deadline")
        // The picture the viewer is watching, which is what makes the next
        // create a CHANGE rather than a start. `surfaceContext` is `.start`
        // until a frame has presented, and a headless test cannot decode one:
        // the item over a playlist URL nothing serves never readies, so
        // `isChangingStream` never clears and the periodic observer — the one
        // producer of presentation evidence — returns before it samples.
        controller.noteFramePresentedForTesting()
        // A warm quality change is a PREPARED replacement: it reuses the
        // decision it already has and posts the successor create straight
        // away, so there is no second decision request to wait for here.
        controller.selectQuality(720)
        try await waitUntil("the change's create") { creates.attempts.count == 2 }
        // Nothing new is armed, and nothing is retried: the change keeps its
        // banner and the picture behind it keeps playing.
        XCTAssertEqual(waits.waits.count, 1, "a change context arms no deadline watchdog")
        XCTAssertNotEqual(controller.surface.surface.cls, .exhausted)
    }
    #endif

    private final class Decisions {
        struct Request {
            let file: Int
            let selection: PrePlaySelection
            let quality: PlaybackQuality
            var continuation: CheckedContinuation<(decision: Decision, caps: DeviceCaps), Error>?
        }
        var requests: [Request] = []

        func request(file: Int, selection: PrePlaySelection, quality: PlaybackQuality) async throws
            -> (decision: Decision, caps: DeviceCaps) {
            try await withCheckedThrowingContinuation {
                requests.append(Request(file: file, selection: selection, quality: quality, continuation: $0))
            }
        }

        func resolve(_ index: Int, with result: Result<(decision: Decision, caps: DeviceCaps), Error>) {
            let continuation = requests[index].continuation
            requests[index].continuation = nil
            continuation?.resume(with: result)
        }

        func cancelAll() {
            for index in requests.indices { resolve(index, with: .failure(CancellationError())) }
        }
    }

    private final class DecisionDeadlines {
        var waits: [CheckedContinuation<Void, Error>?] = []
        func wait() async throws {
            try await withCheckedThrowingContinuation { waits.append($0) }
        }
        func fire(_ index: Int) {
            let continuation = waits[index]
            waits[index] = nil
            continuation?.resume()
        }
        func cancelAll() {
            for index in waits.indices {
                let continuation = waits[index]
                waits[index] = nil
                continuation?.resume(throwing: CancellationError())
            }
        }
    }

    private func waitUntil(
        _ message: String, file: StaticString = #filePath, line: UInt = #line,
        _ condition: @MainActor () -> Bool
    ) async throws {
        for _ in 0..<300 {
            if condition() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTFail(message, file: file, line: line)
        throw APIError.transport(message)
    }

    func testGrowingPlaylistMustBePublishedBeforeNativeAttachment() async throws {
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:8769", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        let decision = try coldDecision()
        let hls = try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"growing","playlistUrl":"/hls/growing/index.m3u8","mediaOriginMs":813730,"vod":false}
        """.utf8))
        for stopBeforePublication in [false, true] {
            var publication: CheckedContinuation<Void, Error>?
            var seeks: [Int] = []
            var controller: PlayerController!
            controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
                itemPreparation: .init(ready: { _, _ in }, seek: { _, ms in
                    seeks.append(ms)
                    controller.stop()
                    return true
                }), releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in
                    try await withCheckedThrowingContinuation { publication = $0 }
                }, requestHlsSession: { _, _, _ in hls }, requestHlsStatus: { _, id in
                    PlaybackSessionStatus(id: id)
                })
            let model = AppModel(startServices: false)
            controller.start(model: model, itemId: 1, fileId: 1, startMs: 814_473,
                             durationMs: 900_000, title: "Unpublished growing fixture")
            let load = try XCTUnwrap(controller.loadingTask)
            try await waitUntil("playlist preparation entered") { publication != nil }
            XCTAssertNil(controller.player.currentItem, "AVPlayer must not own an unpublished resource")
            if stopBeforePublication { controller.stop() }
            publication?.resume()
            await load.value
            XCTAssertEqual(seeks, stopBeforePublication ? [] : [743])
            XCTAssertNil(controller.player.currentItem, "late preparation must not resurrect stopped playback")
            controller.stop()
        }
    }

    func testGrowingPreparationRecoversIngressAndCannotAttachAfterStop() async throws {
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:8769", token: nil)
        defer {
            Session.shared.configureNodeOrigins([], primary: prior.origin)
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }
        let decision = try coldDecision()
        let hls = try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"growing","playlistUrl":"/hls/growing/master.m3u8","mediaOriginMs":813730,"vod":false}
        """.utf8))
        for stopDuringRecovery in [false, true] {
            Session.shared.configureNodeOrigins(["http://127.0.0.1:8770"], primary: "http://127.0.0.1:8769")
            var recovery: CheckedContinuation<Void, Error>?
            var requests: [URL] = []
            var attached: [URL] = []
            var controller: PlayerController!
            controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
                itemPreparation: .init(ready: { item, _ in
                    attached.append(try XCTUnwrap((item.asset as? AVURLAsset)?.url))
                }, seek: { _, _ in controller.stop(); return true }), releaseHlsSession: { _, _ in },
                prepareGrowingPlaylist: { url in
                    requests.append(url)
                    if requests.count == 1 { throw URLError(.networkConnectionLost) }
                    try await withCheckedThrowingContinuation { recovery = $0 }
                }, requestHlsSession: { _, _, _ in hls }, requestHlsStatus: { _, id in
                    PlaybackSessionStatus(id: id)
                })
            let model = AppModel(startServices: false)
            controller.start(model: model, itemId: 1, fileId: 1, startMs: 814_473,
                             durationMs: 900_000, title: "Ingress preparation fixture")
            let load = try XCTUnwrap(controller.loadingTask)
            do { try await waitUntil("second ingress preparation entered") { recovery != nil } }
            catch { controller.stop(); await load.value; throw error }
            XCTAssertNil(controller.player.currentItem)
            if stopDuringRecovery { controller.stop() }
            recovery?.resume()
            await load.value
            XCTAssertEqual(requests.map(\.port), [8769, 8770])
            XCTAssertEqual(attached.map(\.port), stopDuringRecovery ? [] : [8770])
            XCTAssertNil(controller.player.currentItem)
            controller.stop()
        }
    }

    func testGrowingKeyframeCorrectionUsesSessionPreparationAndSeeksOnce() async throws {
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:8769", token: nil)
        defer { Session.shared.setCredentials(origin: prior.origin, token: prior.token) }
        let decision = try coldDecision()
        let hls = try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"growing","playlistUrl":"/hls/growing/index.m3u8","mediaOriginMs":813730,"vod":false}
        """.utf8))
        var now = 0
        var native: AVPlayerItem.Status = .unknown
        var seeks: [Int] = []
        var controller: PlayerController!
        let stream = AsyncStream<PlayerItemEvent>.makeStream()
        defer { stream.continuation.finish(); controller?.stop() }
        controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            itemPreparation: .init(ready: { _, context in
                XCTAssertEqual(context.growingSessionID, "growing")
                XCTAssertTrue(context.ownsItem())
                // Wait for the actual existing status poll to supply evidence.
                try await self.waitUntil("preparation evidence") { context.sample() != nil }
                let initial = try XCTUnwrap(context.sample())
                XCTAssertEqual(initial.status.outTimeMs, 27_527)
                try await PlayerItemReadiness.wait(
                    events: stream.stream, status: { native }, failure: { nil },
                    context: .init(growingSessionID: context.growingSessionID, ownsItem: context.ownsItem, sample: {
                        var status = initial.status
                        status.playlistReady = now >= 21_000
                        return .init(status: status, requestedAtMs: now, observedAtMs: now)
                    }), nowMs: { now }, sleep: { ms in
                        now += ms
                        if now >= 22_000 { native = .readyToPlay }
                        await Task.yield()
                    }
                )
            }, seek: { _, ms in
                seeks.append(ms)
                controller.stop()
                return true
            }), releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, _, _ in hls },
            requestHlsStatus: { _, id in
                var status = PlaybackSessionStatus(id: id)
                status.playlistReady = false; status.producerState = "running"
                status.producedEndMs = 27_527; status.outTimeMs = 27_527; status.progressIdleMs = 80
                return status
            })
        let model = AppModel(startServices: false)
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 814_473,
                         durationMs: 600_000, title: "Growing resume fixture")
        let load = try XCTUnwrap(controller.loadingTask)
        await load.value
        XCTAssertEqual(now, 22_000)
        XCTAssertEqual(seeks, [743])
    }

    func testFailoverAttachmentRetiresThePredecessorsPreparationError() async throws {
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:8769", token: nil)
        Session.shared.configureNodeOrigins(["http://127.0.0.1:8770"], primary: "http://127.0.0.1:8769")
        defer {
            Session.shared.configureNodeOrigins([], primary: prior.origin)
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }
        let decision = try coldDecision()
        let hls = try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"growing","playlistUrl":"/hls/growing/index.m3u8","mediaOriginMs":813730,"vod":false}
        """.utf8))
        var waits = 0
        var controller: PlayerController!
        controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            itemPreparation: .init(ready: { _, _ in
                waits += 1
                if waits == 1 { throw PlaybackPreparationError.timedOut }
                XCTAssertFalse(controller.surface.faults.contains {
                    $0.detail == PlaybackPreparationError.timedOut.localizedDescription
                }, "a successor must not inherit the failed native item's timeout")
            }, seek: { _, _ in controller.stop(); return true }), releaseHlsSession: { _, _ in },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, _, _ in hls },
            requestHlsStatus: { _, id in PlaybackSessionStatus(id: id) })
        defer { controller.stop() }
        let model = AppModel(startServices: false)
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 814_473,
                         durationMs: 900_000, title: "Failover error fixture")
        let load = try XCTUnwrap(controller.loadingTask)
        await load.value
        XCTAssertTrue(controller.surface.faults.contains {
            $0.detail == PlaybackPreparationError.timedOut.localizedDescription
        })
        let predecessor = try XCTUnwrap(controller.player.currentItem)
        let retried = await controller.retryMediaOnNextNode(predecessor)
        XCTAssertTrue(retried)
        XCTAssertEqual(waits, 2)
    }

    /// Direct media carries the account token, so an unknown node is asked who
    /// it is before it gets the URL. A viewer who leaves meanwhile must get
    /// neither that node's item nor the abandoned item's failure.
    func testStoppingWhileTheNextNodeIsVerifiedEndsTheFailureQuietly() async throws {
        // An origin that never answers keeps the item from failing under the test.
        let silent = try SilentLoopbackOrigin()
        let port = try await silent.start()
        defer { silent.stop() }
        let prior = Session.shared.credentials
        let origin = "http://127.0.0.1:\(port)", other = "http://127.0.0.1:8770"
        var asked: CheckedContinuation<ClusterProof?, Never>?
        Session.shared.setCredentials(origin: origin, token: "bearer")
        Session.shared.configureCluster(id: "cluster-a", probe: { @MainActor _ in
            await withCheckedContinuation { asked = $0 }
        })
        Session.shared.configureNodeOrigins([other], primary: origin)
        defer {
            Session.shared.configureCluster(id: nil)
            Session.shared.configureNodeOrigins([], primary: prior.origin)
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }
        let decision = try JSONDecoder().decode(Decision.self, from: Data(
            #"{"fileId":1,"method":"direct_play","playUrl":"/direct"}"#.utf8))
        let controller = PlayerController(
            requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            mediaSelectionPreparation: routeMediaSelection,
            itemPreparation: .init(ready: { _, _ in }, seek: { _, _ in true })
        )
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) { controller.stop() } }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 0,
                         durationMs: 600_000, title: "Verified failover")
        try await waitUntil("direct attachment") { controller.player.currentItem != nil }
        await controller.loadingTask?.value
        let failed = try XCTUnwrap(controller.player.currentItem)
        let error = NSError(domain: NSURLErrorDomain, code: NSURLErrorCannotConnectToHost)
        NotificationCenter.default.post(name: .AVPlayerItemFailedToPlayToEndTime, object: failed,
                                        userInfo: [AVPlayerItemFailedToPlayToEndTimeErrorKey: error])
        try await waitUntil("the next node is asked who it is") { asked != nil }

        controller.stop()
        let info = try JSONDecoder().decode(ServerInfo.self, from: Data(#"{"instanceId":"cluster-a"}"#.utf8))
        asked?.resume(returning: ClusterProof(origin: other, info: info))
        for _ in 0..<50 { await Task.yield() }

        XCTAssertNil(controller.player.currentItem, "a verified node attached after the viewer left")
        XCTAssertTrue(controller.surface.faults.isEmpty, "the abandoned item's failure was shown")
        XCTAssertEqual(controller.lastAttemptStaleDetail?.hasPrefix("fence=item_failure_after_node_retry scope=open"), true,
                       controller.lastAttemptStaleDetail ?? "no fence refused")
    }

    func testSameSessionFailoverRebindsPollAndRejectsDelayedPredecessorEvidence() async throws {
        let prior = Session.shared.credentials
        Session.shared.setCredentials(origin: "http://127.0.0.1:8769", token: nil)
        Session.shared.configureNodeOrigins(["http://127.0.0.1:8770"], primary: "http://127.0.0.1:8769")
        defer {
            Session.shared.configureNodeOrigins([], primary: prior.origin)
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }
        let decision = try coldDecision()
        let hls = try JSONDecoder().decode(HlsStart.self, from: Data("""
        {"sessionId":"growing","playlistUrl":"/hls/growing/index.m3u8","mediaOriginMs":813730,"vod":false}
        """.utf8))
        var contexts: [PlayerItemReadiness.Context] = []
        var waits: [CheckedContinuation<Void, Error>] = []
        var oldStatus: CheckedContinuation<PlaybackSessionStatus, Error>?
        var polls = 0
        var seeks: [Int] = []
        var controller: PlayerController!
        controller = PlayerController(requestPlaybackDecision: { _, _, _, _ in (decision, self.caps) },
            itemPreparation: .init(ready: { _, context in
                contexts.append(context)
                try await withCheckedThrowingContinuation { waits.append($0) }
            }, seek: { _, ms in seeks.append(ms); controller.stop(); return true }),
            releaseHlsSession: { _, _ in }, prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, _, _ in hls },
            requestHlsStatus: { _, id in
                polls += 1
                if polls == 1 { return try await withCheckedThrowingContinuation { oldStatus = $0 } }
                var status = PlaybackSessionStatus(id: id)
                status.outTimeMs = 42_000; status.playlistReady = false
                return status
            })
        defer { controller.stop() }
        let model = AppModel(startServices: false)
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 814_473,
                         durationMs: 600_000, title: "Failover fixture")
        let load = try XCTUnwrap(controller.loadingTask)
        try await waitUntil("initial wait and poll") { waits.count == 1 && oldStatus != nil }
        let predecessor = try XCTUnwrap(controller.player.currentItem)
        let failover = Task { await controller.retryMediaOnNextNode(predecessor) }
        try await waitUntil("replacement wait and rebound poll") {
            waits.count == 2 && contexts[1].sample()?.status.outTimeMs == 42_000
        }
        XCTAssertFalse(contexts[0].ownsItem())
        XCTAssertTrue(contexts[1].ownsItem())
        XCTAssertEqual(contexts[1].growingSessionID, "growing")
        var delayed = PlaybackSessionStatus(id: "growing")
        delayed.outTimeMs = 1; delayed.playlistReady = true
        oldStatus?.resume(returning: delayed)
        oldStatus = nil
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(contexts[1].sample()?.status.outTimeMs, 42_000)
        XCTAssertEqual(contexts[1].sample()?.status.playlistReady, false)
        waits[1].resume()
        let retried = await failover.value
        XCTAssertTrue(retried)
        waits[0].resume()
        await load.value
        XCTAssertEqual(seeks, [743], "only the replacement may perform the correction")
    }

    private func coldDecision(file: Int = 1, mode: String = "transcode", hasVideo: Bool = false) throws -> Decision {
        try JSONDecoder().decode(Decision.self, from: Data("""
        {"fileId":\(file),"method":"\(mode)","playUrl":"/not-fetched",
         "source":{"height":1080,"durationMs":600000,"videoCodec":\(hasVideo ? #""h264""# : "null")},
         "audio":[{"index":0,"codec":"aac","default":true},
                  {"index":7,"codec":"aac","default":false}],
         "subtitles":[],"ladder":[]}
        """.utf8))
    }

    func testColdCommandsComposeIntoTheActualSessionRequestAndRejectStaleDefaults() async throws {
        let decisions = Decisions()
        var creates: [(Int, CreateSessionRequest)] = []
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, body in
            creates.append((file, body))
            throw APIError.transport("fixture stops before network attachment")
        })
        let model = AppModel(startServices: false)
        let previousQuality = model.playbackQuality
        model.playbackQuality = .auto
        defer { controller.stop(); decisions.cancelAll(); model.playbackQuality = previousQuality }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 40_000,
                         durationMs: 600_000, title: "Cold commands")
        let originalLoad = try XCTUnwrap(controller.loadingTask)
        try await waitUntil("initial decision") { decisions.requests.count == 1 }
        controller.selectAudio(7)
        try await waitUntil("audio decision") { decisions.requests.count == 2 }
        controller.selectQuality(720)
        try await waitUntil("quality decision") { decisions.requests.count == 3 }
        controller.selectSubtitle(nil)
        try await waitUntil("explicit Off decision") { decisions.requests.count == 4 }
        controller.seek(toMs: 90_000)
        controller.togglePlayPause()
        let finalLoad = try XCTUnwrap(controller.loadingTask)
        let requested = decisions.requests[3]
        XCTAssertEqual(requested.selection, PrePlaySelection(audioIndex: 7, subtitleIndex: -1))
        XCTAssertEqual(requested.quality, .p720)
        XCTAssertEqual(controller.currentMs, 90_000)
        // Complete superseded requests in a different order, including a
        // cancellation-ignoring successful response with old default tracks.
        decisions.resolve(2, with: .failure(APIError.transport("stale quality error")))
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        decisions.resolve(1, with: .success((try coldDecision(), caps)))
        await originalLoad.value
        XCTAssertNil(controller.decision)
        XCTAssertFalse(controller.isPlaybackBlocked)
        XCTAssertTrue(creates.isEmpty)
        decisions.resolve(3, with: .success((try coldDecision(), caps)))
        await finalLoad.value
        XCTAssertEqual(creates.count, 1)
        let (file, body) = try XCTUnwrap(creates.first)
        XCTAssertEqual(file, 1)
        XCTAssertEqual(body.height, 720)
        XCTAssertEqual(body.audio, 7)
        XCTAssertEqual(body.start, 90)
        XCTAssertNil(body.subtitle)
        XCTAssertNil(body.subtitleBurn)
        XCTAssertEqual(controller.selectedAudio, 7)
        XCTAssertEqual(controller.selectedHeight, 720)
        XCTAssertNil(controller.selectedSubtitle)
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(controller.pendingPlaybackIntentForTesting.targetMs, 90_000)
    }

    func testColdOriginalAndAutoABARejectTheFirstIdenticalQualityResponse() async throws {
        for desired in [PlaybackQuality.original, .auto] {
            let decisions = Decisions()
            var creates: [CreateSessionRequest] = []
            let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
                try await decisions.request(file: file, selection: selection, quality: quality)
            }, prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, _, body in
                creates.append(body)
                throw APIError.transport("fixture stops before network attachment")
            })
            let model = AppModel(startServices: false)
            let previousQuality = model.playbackQuality
            model.playbackQuality = desired
            defer { controller.stop(); decisions.cancelAll(); model.playbackQuality = previousQuality }
            start(controller, model: model)
            let first = try XCTUnwrap(controller.loadingTask)
            try await waitUntil("initial ABA decision") { decisions.requests.count == 1 }
            controller.selectQuality(720)
            try await waitUntil("middle ABA decision") { decisions.requests.count == 2 }
            if desired == .original { controller.selectOriginalQuality() }
            else { controller.selectQuality(nil) }
            try await waitUntil("latest ABA decision") { decisions.requests.count == 3 }
            let latest = try XCTUnwrap(controller.loadingTask)
            XCTAssertEqual(decisions.requests[0].quality, desired)
            XCTAssertEqual(decisions.requests[2].quality, desired)
            decisions.resolve(0, with: .success((try coldDecision(mode: "remux"), caps)))
            await first.value
            XCTAssertNil(controller.decision)
            XCTAssertTrue(creates.isEmpty)
            decisions.resolve(2, with: .success((try coldDecision(mode: "remux"), caps)))
            await latest.value
            let body = try XCTUnwrap(creates.first)
            XCTAssertEqual(creates.count, 1)
            XCTAssertNil(body.height)
            XCTAssertEqual(body.copy, true)
            XCTAssertEqual(body.qualityAuto, desired == .auto)
            XCTAssertEqual(controller.selectedQualityIsOriginal, desired == .original)
        }
    }

    func testColdDecisionDeadlineAllowsRetryWithoutLosingSeekPauseOrRecipe() async throws {
        let decisions = Decisions()
        let deadlines = DecisionDeadlines()
        var creates: [CreateSessionRequest] = []
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, waitInitialDecisionDeadline: { try await deadlines.wait() }, prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, _, body in
            creates.append(body)
            throw APIError.transport("fixture stops before network attachment")
        })
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); deadlines.cancelAll() }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 40_000,
                         durationMs: 600_000, title: "Retry", initialHeight: 720)
        let timedOut = try XCTUnwrap(controller.loadingTask)
        try await waitUntil("decision and deadline") { decisions.requests.count == 1 && deadlines.waits.count == 1 }
        controller.seek(toMs: 90_000)
        controller.togglePlayPause()
        deadlines.fire(0)
        try await waitUntil("decision times out") { controller.isPlaybackBlocked }
        XCTAssertTrue(controller.canRetryPlaybackFailure)
        XCTAssertNil(controller.decision)
        XCTAssertEqual(controller.currentMs, 90_000)
        XCTAssertFalse(controller.wantsPlayback)
        controller.retryAfterPlaybackFailure()
        let retry = try XCTUnwrap(controller.loadingTask)
        try await waitUntil("retry request and deadline") { decisions.requests.count == 2 && deadlines.waits.count == 2 }
        XCTAssertFalse(controller.isPlaybackBlocked)
        XCTAssertEqual(decisions.requests[1].quality, .p720)
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        await timedOut.value
        XCTAssertNil(controller.decision, "an expired owner cannot return after Retry")
        XCTAssertTrue(creates.isEmpty)
        decisions.resolve(1, with: .success((try coldDecision(), caps)))
        await retry.value
        let body = try XCTUnwrap(creates.first)
        XCTAssertEqual(creates.count, 1)
        XCTAssertEqual(body.height, 720)
        XCTAssertEqual(body.start, 90)
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(controller.pendingPlaybackIntentForTesting.targetMs, 90_000)
    }

    func testSupersededDecisionDeadlineCannotFailTheNewRecipe() async throws {
        let decisions = Decisions()
        let deadlines = DecisionDeadlines()
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, waitInitialDecisionDeadline: { try await deadlines.wait() })
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); deadlines.cancelAll() }
        start(controller, model: model)
        try await waitUntil("first deadline") { decisions.requests.count == 1 && deadlines.waits.count == 1 }
        controller.selectAudio(7)
        try await waitUntil("replacement deadline") { decisions.requests.count == 2 && deadlines.waits.count == 2 }
        deadlines.fire(0)
        for _ in 0..<10 { await Task.yield() }
        XCTAssertFalse(controller.isPlaybackBlocked)
        XCTAssertEqual(controller.selectedAudio, 7)
        deadlines.fire(1)
        try await waitUntil("current deadline fails") { controller.isPlaybackBlocked }
        controller.stop()
        XCTAssertFalse(controller.canRetryPlaybackFailure)
    }

    func testRetryAfterFirstCreateFailurePreservesPauseAndResumeAcrossRepeatedFailures() async throws {
        var creates: [CreateSessionRequest] = []
        let answer = try coldDecision()
        let controller = PlayerController(requestPlaybackDecision: { [caps] _, _, _, _ in (answer, caps) },
            prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, _, body in
                creates.append(body)
                throw APIError.transport("first session unavailable")
            })
        let model = AppModel(startServices: false)
        defer { controller.stop() }
        controller.start(model: model, itemId: 1, fileId: 1, startMs: 40_000,
                         durationMs: 600_000, title: "Cold create retry", initialHeight: 720)
        controller.togglePlayPause()
        await controller.loadingTask?.value
        XCTAssertTrue(controller.isPlaybackBlocked)
        XCTAssertNotNil(controller.decision)
        XCTAssertNil(controller.player.currentItem)
        XCTAssertEqual(controller.currentMs, 40_000)
        for count in 2...3 {
            controller.retryAfterPlaybackFailure()
            try await waitUntil("retry create completes") { creates.count == count && controller.isPlaybackBlocked }
            XCTAssertFalse(controller.wantsPlayback)
            XCTAssertEqual(controller.currentMs, 40_000)
            XCTAssertEqual(creates.last?.start, 40)
            XCTAssertEqual(creates.last?.height, 720)
        }
    }

    func testStopStartWhileReadingControlSequenceCannotCreateOldRecipeForNewFile() async throws {
        let decisions = Decisions()
        let controlReads = DecisionDeadlines()
        var reads = 0
        var files: [Int] = []
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, prepareGrowingPlaylist: { _ in }, requestHlsSession: { _, file, _ in
            files.append(file)
            throw APIError.transport("fixture stops before network attachment")
        }, readControlSequence: { _ in
            reads += 1
            if reads == 1 { try? await controlReads.wait() }
            return nil
        })
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); controlReads.cancelAll() }
        start(controller, model: model)
        let old = try XCTUnwrap(controller.loadingTask)
        try await waitUntil("old decision") { decisions.requests.count == 1 }
        decisions.resolve(0, with: .success((try coldDecision(), caps)))
        try await waitUntil("old control read") { controlReads.waits.count == 1 }
        controller.stop()
        start(controller, model: model, file: 2)
        let latest = try XCTUnwrap(controller.loadingTask)
        try await waitUntil("new decision") { decisions.requests.count == 2 }
        controlReads.fire(0)
        await old.value
        XCTAssertTrue(files.isEmpty, "revoked recipe cannot issue a create, even against its original file")
        XCTAssertNil(controller.decision)
        XCTAssertFalse(controller.isPlaybackBlocked)
        decisions.resolve(1, with: .success((try coldDecision(file: 2), caps)))
        await latest.value
        XCTAssertEqual(files, [2])
    }

    func testNoItemAndOldTitleTimerCallbacksCannotOverwriteColdResumeOrRetry() async throws {
        let decisions = Decisions()
        let deadlines = DecisionDeadlines()
        let controller = PlayerController(requestPlaybackDecision: { _, file, selection, quality in
            try await decisions.request(file: file, selection: selection, quality: quality)
        }, waitInitialDecisionDeadline: { try await deadlines.wait() })
        let model = AppModel(startServices: false)
        defer { controller.stop(); decisions.cancelAll(); deadlines.cancelAll() }
        start(controller, model: model)
        let oldTimer = controller.makePeriodicPlaybackObservation()
        controller.stop()
        controller.start(model: model, itemId: 2, fileId: 2, startMs: 40_000,
                         durationMs: 600_000, title: "Retained resume")
        let timer = controller.makePeriodicPlaybackObservation()
        try await waitUntil("held resume decision") { decisions.requests.count == 1 && deadlines.waits.count == 1 }
        oldTimer()
        timer()
        XCTAssertEqual(controller.currentMs, 40_000)
        XCTAssertEqual(controller.positionForPlaybackStop(), 40_000, "Closing before attachment must retain Resume")
        controller.selectQuality(720)
        try await waitUntil("held quality decision") { decisions.requests.count == 2 && deadlines.waits.count == 2 }
        timer()
        deadlines.fire(1)
        try await waitUntil("resume decision timeout") { controller.isPlaybackBlocked }
        XCTAssertEqual(controller.currentMs, 40_000)
        controller.retryAfterPlaybackFailure()
        try await waitUntil("resume Retry decision") { decisions.requests.count == 3 }
        XCTAssertEqual(controller.currentMs, 40_000)
        // The predecessor callback must also be rejected once the new title
        // has an item; a no-item guard alone does not cover that lifecycle.
        controller.player.replaceCurrentItem(with: AVPlayerItem(url: URL(fileURLWithPath: "/not-loaded")))
        oldTimer()
        XCTAssertEqual(controller.currentMs, 40_000)
    }

    #if os(iOS)
    private func makeOfflineAudio() throws -> (String, URL) {
        let path = "tmp/\(UUID().uuidString).wav"
        let url = OfflineCatalog.localURL(for: path)
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 8_000, channels: 1))
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 80_000))
        buffer.frameLength = buffer.frameCapacity
        buffer.floatChannelData?[0].initialize(repeating: 0, count: Int(buffer.frameLength))
        let file = try AVAudioFile(forWriting: url, settings: format.settings)
        try file.write(from: buffer)
        return (path, url)
    }

    private func offlineItem(path: String) -> OfflineItem {
        OfflineItem(
            id: UUID().uuidString, requestId: "test", serverInstanceId: "test", userId: 1,
            itemId: 1, fileId: 1, packageId: nil, leaseToken: nil, manifestURL: nil,
            title: "Offline", context: nil, durationMs: 10_000, posterFile: nil,
            requestedHeight: 720, actualHeight: 720, audioLabel: nil, subtitleLabel: nil,
            subtitleIndex: nil, state: .downloaded, phase: nil, bytesDownloaded: 0,
            bytesTotal: nil, localAssetRelativePath: path, markers: [], positionMs: 0,
            recordedAt: nil, pendingProgress: false, errorMessage: nil, updatedAt: Date()
        )
    }

    /// The finite player's half of #818: the claim follows `decision` through
    /// an open and the player's own transport, so a film holds the display
    /// while it plays and lets go the moment the viewer pauses.
    func testTheFinitePlayerHoldsTheDisplayWhilePlayingAndLetsGoOnPause() async throws {
        let (path, url) = try makeOfflineAudio()
        defer { try? FileManager.default.removeItem(at: url) }
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in nil }
        preparation.native = { _, _, _ in .init(hasSubtitleOptions: true, apply: { true }) }
        let recorder = DisplayWakeRecorder()
        let owner = DisplayWakeOwner { recorder.applied.append($0) }
        let controller = PlayerController(
            mediaSelectionPreparation: preparation,
            canPlayOffline: { _ in true },
            displayWakeOwner: owner
        )
        let model = AppModel(startServices: false)
        defer { withExtendedLifetime(model) {} }
        controller.startOffline(model: model, item: offlineItem(path: path))
        for _ in 0..<100 where !owner.isHeld { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertTrue(owner.isHeld, "a playing film holds the screensaver and auto-lock off")
        controller.togglePlayPause()
        for _ in 0..<100 where owner.isHeld { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertFalse(owner.isHeld, "a paused film lets the display sleep")
        controller.stop()
    }

    func testOfflineAttachmentHonorsPauseAndSeeksWithoutAnOnlineRecipeReopen() async throws {
        let (path, url) = try makeOfflineAudio()
        defer { try? FileManager.default.removeItem(at: url) }
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in nil }
        preparation.native = { _, _, _ in .init(hasSubtitleOptions: true, apply: { true }) }
        var offlineLoads = 0
        let controller = PlayerController(mediaSelectionPreparation: preparation, canPlayOffline: { _ in
            offlineLoads += 1
            return true
        })
        let model = AppModel(startServices: false)
        controller.startOffline(model: model, item: offlineItem(path: path))
        controller.togglePlayPause()
        await controller.loadingTask?.value
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertFalse(controller.isPlaying)
        XCTAssertEqual(controller.player.rate, 0)
        XCTAssertFalse(controller.recipeRevision.needsReopen)
        let originalItem = try XCTUnwrap(controller.player.currentItem)
        controller.seek(toMs: 2_000)
        for _ in 0..<100 {
            if abs(controller.realPositionMs() - 2_000) < 100 { break }
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertTrue(controller.player.currentItem === originalItem)
        XCTAssertEqual(offlineLoads, 1)
        XCTAssertEqual(controller.realPositionMs(), 2_000, accuracy: 100)
        XCTAssertFalse(controller.wantsPlayback)
        controller.stop()
    }

    func testNativeSeekDeadlineRecoversASeekThatNeverCompletes() async throws {
        let (path, url) = try makeOfflineAudio()
        defer { try? FileManager.default.removeItem(at: url) }
        let seekEntered = expectation(description: "native seek suspended")
        let deadlineEntered = expectation(description: "seek deadline suspended")
        var finishSeek: CheckedContinuation<Bool, Never>?
        var armedInitialDeadline = false
        var fireDeadline: CheckedContinuation<Void, Error>?
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in nil }
        preparation.native = { _, _, _ in .init(hasSubtitleOptions: true, apply: { true }) }
        let controller = PlayerController(
            mediaSelectionPreparation: preparation,
            nativeSeek: { _, _ in
                await withCheckedContinuation {
                    finishSeek = $0
                    seekEntered.fulfill()
                }
            },
            waitNativeSeekDeadline: {
                // Recovery prepares a replacement item with its own bounded seek.
                // Only the initial stalled seek uses the manually fired deadline.
                guard !armedInitialDeadline else {
                    try await Task.sleep(for: .seconds(PlayerController.seekPresentationDeadlineSeconds))
                    return
                }
                armedInitialDeadline = true
                try await withCheckedThrowingContinuation {
                    fireDeadline = $0
                    deadlineEntered.fulfill()
                }
            },
            canPlayOffline: { _ in true }
        )
        defer {
            controller.stop()
            finishSeek?.resume(returning: false)
            fireDeadline?.resume(throwing: CancellationError())
        }
        let model = AppModel(startServices: false)
        controller.startOffline(model: model, item: offlineItem(path: path))
        await controller.loadingTask?.value
        let predecessor = try XCTUnwrap(controller.player.currentItem)
        controller.seek(toMs: 2_000)
        await fulfillment(of: [seekEntered, deadlineEntered], timeout: 3)
        let initialDeadline = try XCTUnwrap(fireDeadline)
        fireDeadline = nil
        initialDeadline.resume()
        try await waitUntil("native seek repair attached a fresh item") {
            controller.player.currentItem !== predecessor
        }
        XCTAssertEqual(controller.currentMs, 2_000)
    }

    func testSupersededNativeSeekDeadlineCannotReplaceTheNewerItem() async throws {
        let (path, url) = try makeOfflineAudio()
        defer { try? FileManager.default.removeItem(at: url) }
        var finishSeeks: [CheckedContinuation<Bool, Never>] = []
        var fireDeadlines: [CheckedContinuation<Void, Error>] = []
        var preparation = PlayerController.MediaSelectionPreparation()
        preparation.audio = { _, _ in nil }
        preparation.native = { _, _, _ in .init(hasSubtitleOptions: true, apply: { true }) }
        let controller = PlayerController(
            mediaSelectionPreparation: preparation,
            nativeSeek: { _, _ in
                await withCheckedContinuation { finishSeeks.append($0) }
            },
            waitNativeSeekDeadline: {
                try await withCheckedThrowingContinuation { fireDeadlines.append($0) }
            },
            canPlayOffline: { _ in true }
        )
        defer {
            controller.stop()
            for continuation in finishSeeks { continuation.resume(returning: false) }
            for continuation in fireDeadlines { continuation.resume() }
        }
        let model = AppModel(startServices: false)
        controller.startOffline(model: model, item: offlineItem(path: path))
        await controller.loadingTask?.value
        let item = try XCTUnwrap(controller.player.currentItem)
        let generation = controller.openGenerationForTesting
        controller.seek(toMs: 2_000)
        try await waitUntil("first native seek started") {
            finishSeeks.count == 1 && fireDeadlines.count == 1
        }
        controller.seek(toMs: 4_000)
        try await waitUntil("newer native seek started") {
            finishSeeks.count == 2 && fireDeadlines.count == 2
        }
        fireDeadlines.removeFirst().resume()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(controller.player.currentItem === item)
        XCTAssertEqual(controller.openGenerationForTesting, generation)
        XCTAssertEqual(controller.currentMs, 4_000)
    }

    func testCancelledOfflineStartCannotAttachIntoANewerOnlineTitle() async throws {
        var offlineLoads = 0
        let controller = PlayerController(canPlayOffline: { _ in offlineLoads += 1; return true })
        let model = AppModel(startServices: false)
        controller.startOffline(model: model, item: offlineItem(path: "tmp/not-used.wav"))
        let offlineLoad = try XCTUnwrap(controller.loadingTask)
        controller.stop()
        start(controller, model: model, file: 2)
        controller.stop()
        await offlineLoad.value
        XCTAssertEqual(offlineLoads, 0)
        XCTAssertNil(controller.player.currentItem)
    }
    #endif
}

private final class AccessLogTestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var value = 0
    func read() -> Int { lock.lock(); defer { lock.unlock() }; return value }
    func set(_ next: Int) { lock.lock(); defer { lock.unlock() }; value = next }
}

private final class ReadyDisplayItem: AVPlayerItem, @unchecked Sendable {
    override var status: AVPlayerItem.Status { .readyToPlay }
}

private final class FailedClockItem: AVPlayerItem, @unchecked Sendable {
    // AVPlayer does not keep an item that has already failed when it attaches.
    var hasFailed = false
    override var status: AVPlayerItem.Status { hasFailed ? .failed : super.status }
}

/// Loopback HTTP origin that accepts every connection and never answers, so an
/// AVPlayerItem pointed at it neither readies nor fails while a test runs. With
/// an `answer` it gives that one to every request instead.
private final class SilentLoopbackOrigin: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "cinema.player.silent-origin.fixture")
    private var connections: [NWConnection] = []
    private let answer: Data?
    init(answer: String? = nil) throws {
        // On every interface, another local process that opens this port on
        // 127.0.0.1 would be sent these connections and answer them.
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
        self.answer = answer.map { Data($0.utf8) }
    }
    func start() async throws -> UInt16 {
        try await withCheckedThrowingContinuation { continuation in
            let once = SilentLoopbackOnce()
            listener.stateUpdateHandler = { [weak self] state in
                switch state {
                case .ready:
                    if let port = self?.listener.port?.rawValue { once.finish { continuation.resume(returning: port) } }
                case .failed(let error): once.finish { continuation.resume(throwing: error) }
                case .cancelled: once.finish { continuation.resume(throwing: CancellationError()) }
                default: break
                }
            }
            // The handler runs on `queue`, which also serializes `stop()`.
            listener.newConnectionHandler = { [weak self] connection in
                guard let self else { connection.cancel(); return }
                self.connections.append(connection)
                connection.start(queue: self.queue)
                guard let answer = self.answer else { return }
                connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { _, _, _, _ in
                    connection.send(content: answer, isComplete: true, completion: .contentProcessed { _ in })
                }
            }
            listener.start(queue: queue)
        }
    }
    func stop() {
        listener.cancel()
        queue.sync {
            connections.forEach { $0.cancel() }
            connections.removeAll()
        }
    }
}

private final class SilentLoopbackOnce: @unchecked Sendable {
    private let lock = NSLock()
    private var finished = false
    func finish(_ action: () -> Void) {
        lock.lock()
        guard !finished else { lock.unlock(); return }
        finished = true; lock.unlock(); action()
    }
}

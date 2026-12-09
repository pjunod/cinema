import Foundation
import XCTest
@testable import plurx

private final class ControlHTTP: URLProtocol {
    static var answer: ((URLRequest) throws -> (Int, Data))!
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        do {
            let (status, body) = try Self.answer(request)
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: [:])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body); client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

/// Synthetic B answers through actual authenticated URLProtocol I/O. These are
/// client protocol contracts, not physical Source or device evidence.
@MainActor
final class SharedPlaybackControlTests: XCTestCase {
    private let ref = SharedPlaybackReference(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222", catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "7", itemId: "9007199254740993")
    private let session = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
    private let generation = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
    private let instance = "cccccccc-cccc-4ccc-8ccc-cccccccccccc"
    private var base: String { "/api/v1/shared/imports/\(ref.importId)/files/" + String(repeating: "L", count: 236) }
    private var configuration: URLSessionConfiguration { let value = URLSessionConfiguration.ephemeral; value.protocolClasses = [ControlHTTP.self]; return value }
    override func setUp() async throws { Session.shared.setCredentials(origin: "https://b.test", token: "control-bearer") }
    override func tearDown() async throws { ControlHTTP.answer = nil; Session.shared.setCredentials(origin: "", token: nil) }

    private func binding(_ file: String = "5") throws -> [String: Any] {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        return ["item": try JSONSerialization.jsonObject(with: encoder.encode(ref)), "file_id": file, "revision": String(repeating: "a", count: 64), "lifecycle_generation": 3]
    }
    private func context() async throws -> PlaybackFileContext {
        let detail: [String: Any] = ["lifecycle_generation": 3, "files": [["file_id": "5", "revision": String(repeating: "a", count: 64), "file_base": base, "reference": try binding()]]]
        let data = try JSONSerialization.data(withJSONObject: detail)
        ControlHTTP.answer = { _ in (200, data) }
        return try await PlaybackFileContext.authenticatedDetail(reference: ref, fileId: "5", testTransport: URLSession(configuration: configuration))
    }
    private func decision(method: String = "remux", change: (inout [String: Any]) -> Void = { _ in }) throws -> SharedDecision {
        let mode = method == "direct_play" ? "direct" : method
        var wire: [String: Any] = ["file_id": "5", "reference": try binding(), "method": method, "play_url": base + "/hls/sessions",
            "delivery": ["mode": mode, "sessions_url": base + "/hls/sessions"], "source": ["container": "mp4", "hdr": "sdr"],
            "audio": [["index": 1, "codec": "aac", "default": true], ["index": 2, "codec": "ac3", "default": false]],
            "subtitles": [["index": 3, "codec": "subrip", "default": false, "forced": false, "text": true, "native": true],
                          ["index": 4, "codec": "hdmv_pgs_subtitle", "default": false, "forced": false, "text": false]],
            "delivered_dynamic_range": "sdr"]
        change(&wire)
        return try SharedDecision.decode(JSONSerialization.data(withJSONObject: wire))
    }
    private func directDecision(change: (inout [String: Any]) -> Void = { _ in }) throws -> SharedDecision {
        try decision(method: "direct_play") { wire in
            wire["audio"] = [["index": 1, "codec": "aac", "default": true]]
            change(&wire)
        }
    }
    private func reply(_ id: String? = nil) throws -> Data {
        let id = id ?? session
        return try JSONSerialization.data(withJSONObject: ["session_id": id, "playlist_url": "/api/v1/hls/\(id)/master.m3u8", "vod": true,
            "start_seconds": 0.0, "duration_ms": 600_000, "control": ["protocol": "plurx-playback-control-v1", "url": "/api/v1/hls/\(id)/control",
            "generation": generation, "control_epoch": 4, "next_exchange_ms": 5_000, "lease_timeout_ms": 300_000]])
    }
    private func body(_ request: URLRequest) throws -> Data {
        if let body = request.httpBody { return body }
        guard let stream = request.httpBodyStream else { return Data() }; stream.open(); defer { stream.close() }
        var result = Data(), buffer = [UInt8](repeating: 0, count: 4096)
        while true { let count = stream.read(&buffer, maxLength: buffer.count); if count <= 0 { break }; result.append(contentsOf: buffer.prefix(count)) }
        return result
    }
    private func started(height: Int? = nil, auto: Bool? = nil, copy: Bool? = true) async throws -> (SharedStartedPlayback, SharedPlaybackPlan, SharedDecisionClient) {
        let context = try await context(), bytes = try reply()
        ControlHTTP.answer = { _ in (200, bytes) }
        let caps = Caps.snapshot(displayPeak: .auto).document
        let request = CreateSessionRequest(playbackId: "shared-player", requestId: "dddddddd-dddd-4ddd-8ddd-dddddddddddd", height: height, qualityAuto: auto, start: 0, copy: copy, caps: caps)
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let playback = try await client.start(context: context, request: request)
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 0, watchSequence: 7)
        let plan = try SharedPlaybackPlan(subject: subject, decision: try decision(method: copy == true ? "remux" : "transcode"), caps: caps, request: request)
        return (playback, plan, client)
    }
    func testBoundedSharedStartAtNinetyMinutesRequiresTheImplementedCapability() async throws {
        let context = try await context()
        var wire = try JSONSerialization.jsonObject(with: reply()) as! [String: Any]
        wire["vod"] = false
        wire["start_seconds"] = 5_398.0
        wire["media_origin_ms"] = 5_398_000
        let start = try SharedStart.decode(JSONSerialization.data(withJSONObject: wire))
        var request = CreateSessionRequest(playbackId: "bounded", requestId: "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
            start: 5_400, caps: Caps.snapshot(displayPeak: .auto).document)
        let bound = try start.bindInitial(context, request: request)
        let response = bound.start.response
        let timeline = SharedPlaybackTimeline(vod: response.vod, mediaOriginMs: response.mediaOriginMs,
            startSeconds: response.startSeconds, requestedStartMs: 5_400_000)
        XCTAssertEqual(timeline.itemPositionMs(filmPositionMs: 5_400_000), 2_000)
        XCTAssertEqual(timeline.filmPositionMs(itemPositionMs: 2_000), 5_400_000)
        request.caps = nil
        XCTAssertThrowsError(try start.bindInitial(context, request: request))
    }

    func testRejectedInitialRemoteStartAllowsFreshRequestAndExpiredRetryNeverDispatches() async throws {
        let (_, original, _) = try await started()
        let controller = SharedPlayerController(testConfiguration: configuration)
        var requestIDs: [String] = []
        ControlHTTP.answer = { request in
            if let json = try JSONSerialization.jsonObject(with: self.body(request)) as? [String: Any],
               let id = json["request_id"] as? String { requestIDs.append(id) }
            return (503, Data())
        }
        let rejected = await controller.startRemote(original, permit: { true })
        XCTAssertEqual(rejected, .unavailable)
        XCTAssertTrue(controller.remoteStartAvailable)
        XCTAssertTrue(controller.remoteRetryRequiresPreparation)
        XCTAssertNil(controller.playback)
        let fresh = try SharedPlaybackPlan.make(subject: original.subject, decision: original.decision, caps: original.caps, quality: .original)
        XCTAssertNotEqual(fresh.request.requestId, original.request.requestId)
        let count = requestIDs.count
        let expired = await controller.startRemote(fresh, permit: { false })
        XCTAssertEqual(expired, .unavailable)
        XCTAssertEqual(requestIDs.count, count)
        XCTAssertTrue(controller.remoteStartAvailable)
        let retried = await controller.startRemote(fresh, permit: { true })
        XCTAssertEqual(retried, .unavailable)
        XCTAssertEqual(requestIDs, [original.request.requestId!, fresh.request.requestId!])
        let first = controller.beginStop()
        XCTAssertFalse(controller.playing)
        XCTAssertTrue(controller.remoteStopAvailable)
        await first.value
        await controller.beginStop().value
    }

    func testLocalStopExitRemainsUsableWhileOwnedCleanupOutlivesCommandDeadline() async {
        var release: CheckedContinuation<Void, Never>?
        var cleanupFinished = false
        let controller = SharedPlayerController(testConfiguration: configuration, beforeStopCleanup: {
            await withCheckedContinuation { release = $0 }
            cleanupFinished = true
        })
        let first = controller.beginStop()
        XCTAssertFalse(controller.playing)
        XCTAssertTrue(controller.remoteStopAvailable)
        XCTAssertFalse(cleanupFinished)
        // Suspension stands for cleanup beyond the remote result deadline;
        // repeated exit and caller cancellation cannot create/cancel cleanup.
        let waiter = Task { await controller.beginStop().value }
        waiter.cancel()
        while release == nil { await Task.yield() }
        XCTAssertTrue(controller.remoteStopAvailable)
        XCTAssertFalse(cleanupFinished)
        release?.resume()
        await first.value
        await waiter.value
        XCTAssertTrue(cleanupFinished)
        XCTAssertTrue(controller.remoteStopAvailable)
    }

    private func channel(_ playback: SharedStartedPlayback) throws -> SharedControlChannel {
        var capabilities = Caps.controlCapabilities(); capabilities.dualPlayerPreparation = false
        return try SharedControlChannel(playback: playback, clientInstanceId: instance, capabilities: capabilities)
    }
    private func answer(sequence: Int, preparation: String? = "none", action: String = "none", generation: String? = nil, epoch: Int = 4) throws -> Data {
        var delivery: [String: Any] = ["presentation": "vod", "producer_state": "vod"]
        if let preparation { delivery["preparation"] = preparation }
        var actionBody: [String: Any] = ["type": action]
        if action == "terminal" { actionBody["code"] = "failed"; actionBody["message"] = "ended" }
        return try JSONSerialization.data(withJSONObject: ["protocol": "plurx-playback-control-v1", "generation": generation ?? self.generation,
            "control_epoch": epoch, "accepted_sequence": sequence, "server_time_unix_ms": 1, "delivery": delivery, "action": actionBody,
            "effective_selection": ["quality_auto": false, "height": 0, "audio_offset_ms": 0, "codec": "source"]])
    }
    private let sample = SharedRendererSample(positionMs: 30_000, bufferedFromMs: 20_000, bufferedThroughMs: 42_000, playing: true)

    func testControlRequestsCarryTheExactBTupleOrderedSequenceAndFrozenRawSelection() async throws {
        let (playback, plan, _) = try await started(height: 144, auto: false, copy: false)
        var lane = try channel(playback)
        let frozen = try plan.frozenControlSelection()
        XCTAssertEqual(frozen.object?["quality"], .object(["mode": .string("manual"), "height": .integer(144)]))
        let pause = try lane.request(.pause, sample: sample, selection: frozen)
        let seek = try lane.request(.seek(targetMs: 900_000), sample: sample, selection: frozen)
        let play = try lane.request(.play, sample: SharedRendererSample(positionMs: 60_000, bufferedFromMs: 70_000, bufferedThroughMs: 10, playing: false), selection: frozen)
        XCTAssertEqual([pause.sequence, seek.sequence, play.sequence], [1, 2, 3])
        for request in [pause, seek, play] {
            XCTAssertEqual(request.generation, generation); XCTAssertEqual(request.controlEpoch, 4)
            XCTAssertEqual(request.clientInstanceId, instance); XCTAssertEqual(request.selection, frozen)
            XCTAssertEqual(request.supportedActions, ["terminal"])
        }
        XCTAssertNotNil(pause.capabilities); XCTAssertNil(seek.capabilities); XCTAssertNil(play.capabilities)
        XCTAssertEqual(pause.demand, .hold); XCTAssertEqual(pause.playbackRate, 0); XCTAssertEqual(pause.renderState, .rendering); XCTAssertNil(pause.seekTargetMs)
        XCTAssertEqual(seek.demand, .active); XCTAssertEqual(seek.renderState, .seeking); XCTAssertEqual(seek.seekTargetMs, 600_000)
        XCTAssertEqual(play.demand, .active); XCTAssertEqual(play.playbackRate, 1)
        XCTAssertEqual(play.positionMs, 60_000); XCTAssertEqual(play.bufferedThroughMs, 60_000); XCTAssertNil(play.bufferedFromMs)
        let wire = try JSONSerialization.jsonObject(with: pause.encoded()) as! [String: Any]
        XCTAssertEqual(Set(wire.keys), ["protocol", "generation", "control_epoch", "client_instance_id", "sequence", "demand", "position_ms",
            "buffered_from_ms", "buffered_through_ms", "playback_rate", "render_state", "selection", "capabilities", "supported_actions"])
        XCTAssertEqual(try pause.encoded(), try pause.encoded())
        XCTAssertThrowsError(try lane.request(.play, sample: sample, selection: .object(["quality": .object(["mode": .string("manual"), "height": .integer(72)])])))
        let auto = try await started(height: 720, auto: true, copy: true)
        XCTAssertEqual(try auto.1.frozenControlSelection().object?["quality"], .object(["mode": .string("auto"), "height": .integer(720)]))
    }

    func testAnswersBindOnlyToTheSentSequenceOnBsTuple() async throws {
        let (playback, plan, _) = try await started()
        var lane = try channel(playback)
        let request = try lane.request(.pause, sample: sample, selection: try plan.frozenControlSelection())
        let decoded = { (data: Data) in try PlaybackControl.decoder.decode(ControlResponse.self, from: data) }
        XCTAssertEqual(try lane.accept(decoded(answer(sequence: 1)), for: request), .accepted(preparation: "none"))
        XCTAssertEqual(try lane.accept(decoded(answer(sequence: 1, preparation: nil)), for: request), .accepted(preparation: nil))
        XCTAssertEqual(try lane.accept(decoded(answer(sequence: 1, action: "terminal")), for: request), .ended)
        XCTAssertThrowsError(try lane.accept(decoded(answer(sequence: 2)), for: request))
        XCTAssertThrowsError(try lane.accept(decoded(answer(sequence: 0)), for: request))
        XCTAssertThrowsError(try lane.accept(decoded(answer(sequence: 1, generation: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee")), for: request))
        XCTAssertThrowsError(try lane.accept(decoded(answer(sequence: 1, epoch: 5)), for: request))
        XCTAssertThrowsError(try lane.accept(decoded(answer(sequence: 1, action: "prepare")), for: request))
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 410, code: "session_ended")), .ended)
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 410, code: "owner_lost")), .ended)
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 429, code: "control_rate_limited", retryAfterMs: 1_200)), .retry(afterMs: 1_200))
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 425, code: "owner_transition", retryAfterMs: 60_000)), .retry(afterMs: 5_000))
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 503, code: "control_unavailable")), .retry(afterMs: 500))
        XCTAssertEqual(SharedControlChannel.classify(.init(status: nil, code: nil)), .retry(afterMs: 500))
        // B's tuple never moves: a 409 naming a newer owner is not adopted.
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 409, code: "owner_changed", generation: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee", controlEpoch: 9)), .refused)
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 409, code: "stale_control")), .refused)
        XCTAssertEqual(SharedControlChannel.classify(.init(status: 422, code: "shared_control_unsupported")), .refused)
    }

    func testRendererMovesOnlyAfterAcceptanceAndDirectedChangeReopensOnNone() {
        let accepted = SharedControlOutcome.accepted(preparation: "none")
        for intent in [SharedControlIntent.play, .pause, .seek(targetMs: 5_000)] {
            XCTAssertEqual(SharedControlStep.after(intent, outcome: accepted, playing: true, restartAllowed: true), .apply)
            XCTAssertEqual(SharedControlStep.after(intent, outcome: .refused, playing: true, restartAllowed: true), .refused)
            XCTAssertEqual(SharedControlStep.after(intent, outcome: .retry(afterMs: 500), playing: true, restartAllowed: true), .refused)
        }
        XCTAssertEqual(SharedControlStep.after(.pause, outcome: .ended, playing: true, restartAllowed: true), .pauseEnded)
        XCTAssertEqual(SharedControlStep.after(.play, outcome: .ended, playing: false, restartAllowed: true), .reopen(play: true))
        XCTAssertEqual(SharedControlStep.after(.seek(targetMs: 1), outcome: .ended, playing: false, restartAllowed: true), .reopen(play: false))
        XCTAssertEqual(SharedControlStep.after(.play, outcome: .ended, playing: false, restartAllowed: false), .ended)
        XCTAssertEqual(SharedControlStep.afterChange(accepted, playing: true), .reopen(play: true))
        XCTAssertEqual(SharedControlStep.afterChange(.ended, playing: false), .reopen(play: false))
        XCTAssertEqual(SharedControlStep.afterChange(.accepted(preparation: nil), playing: true), .refused)
        XCTAssertEqual(SharedControlStep.afterChange(.accepted(preparation: "staging"), playing: true), .refused)
        XCTAssertEqual(SharedControlStep.afterChange(.refused, playing: true), .refused)
    }

    func testActualControlExchangeUsesBRouteAndClosedRefusals() async throws {
        let (playback, plan, client) = try await started()
        var lane = try channel(playback)
        var sent: [Data] = []
        ControlHTTP.answer = { request in
            XCTAssertEqual(request.httpMethod, "POST"); XCTAssertEqual(request.url?.path, "/api/v1/hls/\(self.session)/control")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer control-bearer")
            sent.append(try self.body(request)); return (200, try self.answer(sequence: 1))
        }
        let first = try lane.request(.seek(targetMs: 12_000), sample: sample, selection: try plan.frozenControlSelection())
        let outcome = try await client.control(playback: playback, channel: lane, request: first)
        XCTAssertEqual(outcome, .accepted(preparation: "none"))
        let echoed = try JSONSerialization.jsonObject(with: XCTUnwrap(sent.first)) as! [String: Any]
        XCTAssertEqual(echoed["seek_target_ms"] as? Int, 12_000); XCTAssertEqual(echoed["sequence"] as? Int, 1)
        for (status, body, expected) in [
            (429, #"{"code":"control_rate_limited","retry_after_ms":800}"#, SharedControlOutcome.retry(afterMs: 800)),
            (410, #"{"code":"session_ended"}"#, .ended),
            (409, #"{"code":"owner_changed","generation":"eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee","control_epoch":9}"#, .refused),
            (503, #"{"code":"control_unavailable"}"#, .retry(afterMs: 500)),
            (422, #"{"code":"shared_control_unsupported"}"#, .refused),
        ] {
            ControlHTTP.answer = { _ in (status, Data(body.utf8)) }
            let result = try await client.control(playback: playback, channel: lane, request: first)
            XCTAssertEqual(result, expected, "status \(status)")
        }
        ControlHTTP.answer = { _ in (200, try self.answer(sequence: 1, generation: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee")) }
        do { _ = try await client.control(playback: playback, channel: lane, request: first); XCTFail("accepted a foreign tuple") } catch {}
        ControlHTTP.answer = { _ in throw URLError(.networkConnectionLost) }
        let lost = try await client.control(playback: playback, channel: lane, request: first)
        XCTAssertEqual(lost, .retry(afterMs: 500))
        Session.shared.setCredentials(origin: "https://b.test", token: "replacement")
        var calls = 0; ControlHTTP.answer = { _ in calls += 1; return (200, Data()) }
        do { _ = try await client.control(playback: playback, channel: lane, request: first); XCTFail("sent control under a replaced login") } catch {}
        XCTAssertEqual(calls, 0)
    }

    func testDirectedSelectionReplacesOnlyTheChangedAxis() async throws {
        let (_, plan, _) = try await started(auto: false)
        let frozen = try plan.frozenControlSelection()
        XCTAssertEqual(plan.rawQuality, .original)
        XCTAssertEqual(try plan.directedSelection(SharedDirectedChange()), frozen)
        XCTAssertEqual(try plan.directedSelection(SharedDirectedChange(quality: .original)), frozen)
        let manual = try plan.directedSelection(SharedDirectedChange(quality: .p720))
        XCTAssertEqual(manual.object?["quality"], .object(["mode": .string("manual"), "height": .integer(720)]))
        XCTAssertEqual(manual.object?["subtitle"], frozen.object?["subtitle"])
        let audio = try plan.directedSelection(SharedDirectedChange(audioIndex: .some(2)))
        XCTAssertEqual(audio.object?["audio_track"], .integer(2)); XCTAssertEqual(audio.object?["quality"], frozen.object?["quality"])
        let subtitle = try plan.directedSelection(SharedDirectedChange(subtitleIndex: .some(3)))
        XCTAssertEqual(subtitle.object?["subtitle"], .object(["mode": .string("native"), "track": .integer(3)]))
        XCTAssertEqual(try plan.directedSelection(SharedDirectedChange(subtitleIndex: .some(nil))).object?["subtitle"], .object(["mode": .string("off")]))
        XCTAssertThrowsError(try plan.directedSelection(SharedDirectedChange(audioIndex: .some(2_000))))
    }

    func testSharedBurnAndHDRPlanUseSourceOwnedStartFields() async throws {
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 0, watchSequence: 1)
        let burn = try SharedPlaybackPlan.make(subject: subject, decision: try decision(method: "transcode"), caps: caps, quality: .auto, subtitleIndex: 4)
        XCTAssertEqual(burn.request.subtitleBurn, 4)
        XCTAssertEqual(burn.request.copy, false)
        XCTAssertNil(burn.request.nativeSubtitles)
        XCTAssertEqual(try burn.frozenControlSelection().object?["subtitle"], .object(["mode": .string("burn"), "track": .integer(4)]))
        let hdr = try SharedPlaybackPlan.make(subject: subject, decision: try decision(method: "transcode") { $0["delivered_dynamic_range"] = "hdr10" }, caps: caps, quality: .p720)
        XCTAssertEqual(hdr.request.hdr10, true)
        XCTAssertNil(hdr.request.preserveDolbyVision)
        // A copy of a Dolby Vision decision asks to preserve exactly as Local
        // does; a decision that does not preserve asks false, a burn nothing.
        let dvDecision = try decision { $0["source"] = ["container": "mkv", "hdr": "dolby_vision"]
            $0["delivery"] = ["mode": "remux", "sessions_url": self.base + "/hls/sessions", "preserve_dolby_vision": true]
            $0["delivered_dynamic_range"] = "dolby_vision"; $0["delivered_dolby_vision_profile"] = 8 }
        let dv = try SharedPlaybackPlan.make(subject: subject, decision: dvDecision, caps: caps, quality: .original)
        XCTAssertEqual(dv.request.copy, true); XCTAssertEqual(dv.request.preserveDolbyVision, true)
        XCTAssertEqual(try SharedPlaybackPlan.make(subject: subject, decision: try decision(), caps: caps, quality: .original).request.preserveDolbyVision, false)
        XCTAssertNil(try SharedPlaybackPlan.make(subject: subject, decision: dvDecision, caps: caps, quality: .original, subtitleIndex: 4).request.preserveDolbyVision)
        let projected = try SharedPreparedHandoff.successorRequest(hdr.request, selection: burn.frozenControlSelection(), positionMs: 5000)
        XCTAssertEqual(projected.subtitleBurn, 4)
        XCTAssertEqual(projected.hdr10, true)
        XCTAssertNil(projected.nativeSubtitles)
    }

    func testReopenPlanKeepsPlaybackIdHasNoLineageAndChoosesDirectOnlyWhenAVPlayerCanTakeTheBytes() async throws {
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 61_500, watchSequence: 7)
        let direct = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision(), caps: caps, quality: .auto, playbackId: "player-1")
        XCTAssertEqual(direct.request.presentation, "direct"); XCTAssertEqual(direct.request.playbackId, "player-1")
        XCTAssertEqual(direct.request.start, 61.5)
        var injected = direct.request
        injected.subtitleBurn = 4
        XCTAssertThrowsError(try SharedPlaybackPlan(subject: subject, decision: direct.decision, caps: caps, request: injected))
        injected = direct.request; injected.hdr10 = true
        XCTAssertThrowsError(try SharedPlaybackPlan(subject: subject, decision: direct.decision, caps: caps, request: injected))
        XCTAssertNil(direct.request.copy); XCTAssertNil(direct.request.height); XCTAssertNil(direct.request.aac); XCTAssertNil(direct.request.audio)
        XCTAssertNil(direct.request.previousSessionId); XCTAssertNil(direct.request.reopenReason); XCTAssertNil(direct.request.controlSequence); XCTAssertNil(direct.request.intent)
        let again = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision(), caps: caps, quality: .auto, playbackId: "player-1")
        XCTAssertNotEqual(again.request.requestId, direct.request.requestId)
        let dv = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision { $0["source"] = ["container": "mp4", "hdr": "dolby_vision"] }, caps: caps, quality: .auto)
        XCTAssertEqual(dv.request.presentation, "vod"); XCTAssertEqual(dv.request.copy, true)
        let multiAudio = try SharedPlaybackPlan.make(subject: subject, decision: try decision(method: "direct_play"), caps: caps, quality: .auto)
        XCTAssertEqual(multiAudio.request.presentation, "vod"); XCTAssertEqual(multiAudio.request.copy, true); XCTAssertEqual(multiAudio.request.audio, 1)
        let nonDefault = try SharedPlaybackPlan.make(subject: subject, decision: try decision(method: "direct_play") { $0["delivery"] = ["mode": "direct", "audio": 2] }, caps: caps, quality: .auto)
        XCTAssertEqual(nonDefault.request.presentation, "vod")
        let chosenAudio = try SharedPlaybackPlan.make(subject: subject, decision: try decision(method: "direct_play"), caps: caps, quality: .auto, audioIndex: 2)
        XCTAssertEqual(chosenAudio.request.presentation, "vod"); XCTAssertEqual(chosenAudio.request.audio, 2)
        let native = try SharedPlaybackPlan.make(subject: subject, decision: try decision(), caps: caps, quality: .original, subtitleIndex: 3)
        XCTAssertEqual(native.request.nativeSubtitles, true); XCTAssertEqual(native.request.subtitle, 3); XCTAssertEqual(native.rawSubtitleIndex, 3)
        XCTAssertEqual(try SharedPlaybackPlan.make(subject: subject, decision: try decision(), caps: caps, quality: .original, subtitleIndex: 4).request.subtitleBurn, 4)
        let rung = try SharedPlaybackPlan.make(subject: subject, decision: try decision(method: "transcode"), caps: caps, quality: .p480)
        XCTAssertEqual(rung.request.height, 480); XCTAssertNotEqual(rung.request.copy, true); XCTAssertEqual(rung.rawQuality, .p480)
        var smuggled = direct.request; smuggled.copy = true
        XCTAssertThrowsError(try SharedPlaybackPlan(subject: subject, decision: direct.decision, caps: caps, request: smuggled))
        XCTAssertThrowsError(try SharedPlaybackPlan(subject: subject, decision: try decision(), caps: caps, request: direct.request))
    }

    func testDirectStartPlaysTheBoundAliasWithoutAccountHeadersAndEndsThroughB() async throws {
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 0, watchSequence: 7)
        let plan = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision(), caps: caps, quality: .auto)
        let url = "\(base)/direct?session=\(session)"
        var good: [String: Any] = ["presentation": "direct", "session_id": session, "url": url, "length": 9_007_199_254_740_991, "mime": "video/mp4"]
        var sent: Data?
        ControlHTTP.answer = { request in
            XCTAssertEqual(request.url?.path, self.base + "/hls/sessions"); sent = try self.body(request)
            return (200, try JSONSerialization.data(withJSONObject: good))
        }
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let media = try await client.startMedia(context: context, request: plan.request)
        guard case .direct(let direct) = media else { return XCTFail("direct ask answered as HLS") }
        let raw = try JSONSerialization.jsonObject(with: XCTUnwrap(sent)) as! [String: Any]
        XCTAssertEqual(raw["presentation"] as? String, "direct")
        for absent in ["copy", "height", "native_subtitles", "subtitle", "aac", "previous_session_id", "control_sequence", "reopen_reason"] { XCTAssertNil(raw[absent], absent) }
        XCTAssertEqual(direct.context.sessionId, session); XCTAssertEqual(direct.start.length, 9_007_199_254_740_991)
        XCTAssertEqual(try client.directURL(direct).absoluteString, "https://b.test" + url)
        XCTAssertNil(media.durationMs)
        let changes: [(inout [String: Any]) -> Void] = [{ $0["future"] = 1 }, { $0["url"] = url + "&token=x" }, { $0["mime"] = "text/html" },
            { $0["length"] = -1 }, { $0["length"] = 1.5 }, { $0["presentation"] = "vod" }, { _ = $0.removeValue(forKey: "mime") }]
        for change in changes {
            var bad = good; change(&bad); let bytes = try JSONSerialization.data(withJSONObject: bad)
            XCTAssertThrowsError(try SharedDirectStart.decode(bytes, context: context))
        }
        let hlsBytes = try reply()
        ControlHTTP.answer = { _ in (200, hlsBytes) }
        do { _ = try await client.startMedia(context: context, request: plan.request); XCTFail("accepted HLS reply to a direct ask") } catch {}
        good["session_id"] = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"
        ControlHTTP.answer = { _ in (200, try JSONSerialization.data(withJSONObject: good)) }
        do { _ = try await client.startMedia(context: context, request: plan.request); XCTFail("accepted a URL for another session") } catch {}
        var heads: [String?] = []
        for status in [404, 410, 200] {
            ControlHTTP.answer = { request in
                XCTAssertEqual(request.httpMethod, "HEAD"); heads.append(request.value(forHTTPHeaderField: "Authorization"))
                XCTAssertEqual(request.url?.absoluteString, "https://b.test" + url); return (status, Data())
            }
            let gone = try await client.directSessionGone(direct)
            XCTAssertEqual(gone, status != 200)
        }
        XCTAssertEqual(heads, [nil, nil, nil])
        var deleted: String?
        ControlHTTP.answer = { request in
            XCTAssertEqual(request.httpMethod, "DELETE"); XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer control-bearer")
            deleted = request.url?.path; return (204, Data())
        }
        try await client.end(media: media)
        XCTAssertEqual(deleted, "/api/v1/hls/\(session)")
    }

    /// A Plex server's refusal of a direct Start is not final: the one
    /// re-decide asks `force=transcode` and starts that plan at the refused
    /// plan's place. A forced decision that still offers direct play, a
    /// refused HLS Start, and `sharing_plex_remote_not_allowed` never re-decide.
    func testPlexDirectRefusalReDecidesOnceWithForceTranscode() async throws {
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 61_500, watchSequence: 7)
        let direct = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision(), caps: caps, quality: .auto, playbackId: "player-1")
        let refused = APIError.refused(status: 422, code: "sharing_plex_direct_unavailable",
            message: "This Plex server will not play this file directly.", positionMs: nil)
        XCTAssertTrue(SharedPlexDirectRedecide.applies(refused, to: direct))
        XCTAssertFalse(SharedPlexDirectRedecide.applies(APIError.refused(status: 422, code: "sharing_plex_remote_not_allowed", message: "x", positionMs: nil), to: direct))
        XCTAssertFalse(SharedPlexDirectRedecide.applies(APIError.http(422), to: direct))
        let transcode = try decision(method: "transcode"), offered = try directDecision()
        var forces: [String] = [], asked: [PrePlaySelection] = []
        let next = try await SharedPlexDirectRedecide.plan(after: refused, replacing: direct, selection: PrePlaySelection(subtitleIndex: PrePlaySelection.subtitleOff)) { force, selection in
            forces.append(force); asked.append(selection); return (transcode, caps)
        }
        XCTAssertEqual(forces, ["transcode"])
        XCTAssertEqual(asked, [PrePlaySelection(subtitleIndex: PrePlaySelection.subtitleOff)], "the re-decide repeats the viewer's Off")
        XCTAssertNil(next.request.subtitle); XCTAssertNil(next.request.subtitleBurn); XCTAssertNil(next.request.nativeSubtitles)
        XCTAssertEqual(next.request.presentation, "vod"); XCTAssertEqual(next.request.copy, false)
        XCTAssertEqual(next.request.start, 61.5); XCTAssertEqual(next.request.playbackId, "player-1")
        XCTAssertNotEqual(next.request.requestId, direct.request.requestId)
        XCTAssertFalse(SharedPlexDirectRedecide.applies(refused, to: next), "the re-decided Start's refusal surfaces as it is")
        do {
            _ = try await SharedPlexDirectRedecide.plan(after: refused, replacing: direct, selection: .none) { _, _ in (offered, caps) }
            XCTFail("a forced decision that still offers direct play started")
        } catch let error as APIError {
            guard case .refused(let status, let code, let message, _) = error else { return XCTFail("\(error)") }
            XCTAssertEqual(status, 422); XCTAssertEqual(code, "sharing_plex_direct_unavailable")
            XCTAssertEqual(message, "This Plex server will not play this file directly.")
        }
    }

    /// The re-decided ask and its Start carry the viewer's audio and subtitle
    /// choice exactly as the refused ask did; only the force changes.
    func testPlexDirectReDecideCarriesTheOriginalAudioAndSubtitleChoice() async throws {
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 0, watchSequence: 7)
        let direct = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision(), caps: caps, quality: .auto, playbackId: "player-1")
        let refused = APIError.refused(status: 422, code: "sharing_plex_direct_unavailable",
            message: "This Plex server will not play this file directly.", positionMs: nil)
        let chosen = PrePlaySelection(audioIndex: 2, subtitleIndex: 3)
        var asked: [PrePlaySelection] = []
        let next = try await SharedPlexDirectRedecide.plan(after: refused, replacing: direct, selection: chosen) { force, selection in
            XCTAssertEqual(force, "transcode"); asked.append(selection); return (try self.decision(method: "transcode"), caps)
        }
        XCTAssertEqual(asked, [chosen])
        XCTAssertEqual(next.request.audio, 2); XCTAssertEqual(next.rawAudioIndex, 2)
        XCTAssertEqual(next.request.nativeSubtitles, true); XCTAssertEqual(next.request.subtitle, 3); XCTAssertEqual(next.rawSubtitleIndex, 3)
        XCTAssertEqual(next.request.playbackId, "player-1"); XCTAssertEqual(next.request.presentation, "vod")
        let burned = try await SharedPlexDirectRedecide.plan(after: refused, replacing: direct, selection: PrePlaySelection(audioIndex: 1, subtitleIndex: 4)) { _, _ in
            (try self.decision(method: "transcode"), caps)
        }
        XCTAssertEqual(burned.request.audio, 1); XCTAssertEqual(burned.request.subtitleBurn, 4)

        // On the wire: the forced ask repeats the selection's query items.
        let wire = try JSONSerialization.data(withJSONObject: ["file_id": "5", "reference": try binding(), "method": "transcode",
            "play_url": base + "/hls/sessions", "delivery": ["mode": "transcode", "sessions_url": base + "/hls/sessions"],
            "source": ["container": "mp4", "hdr": "sdr"], "audio": [["index": 1, "codec": "aac", "default": true]],
            "subtitles": [[String: Any]](), "delivered_dynamic_range": "sdr"])
        var queries: [String] = []
        ControlHTTP.answer = { request in queries.append(request.url?.query ?? ""); return (200, wire) }
        let client = try SharedDecisionClient(testConfiguration: configuration)
        _ = try await client.decision(context: context, selection: chosen, quality: .auto, force: "transcode", displayPeak: .auto)
        let query = try XCTUnwrap(queries.first)
        XCTAssertTrue(query.contains("force=transcode") && query.contains("audio=2") && query.contains("subtitle=3"), query)
    }

    /// The controller re-decides a refused direct Start exactly once: one
    /// `force=transcode` decision and one HLS Start. If that Start is refused
    /// too (the same code or any other), nothing more is posted and the
    /// refusal is the viewer's answer.
    /// A Plex direct Start re-decided for a transcode keeps the first
    /// Start's clock: the re-decided Start carries what is left of it, and a
    /// clock the first spent posts nothing.
    func testAReDecidedStartKeepsTheFirstStartsClock() async throws {
        let context = try await context()
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let notYet = try refusal("startup_timeout")
        var clocks: [String?] = []
        ControlHTTP.answer = { request in
            clocks.append(request.value(forHTTPHeaderField: "X-Plurx-Startup-Remaining-Ms"))
            return (503, notYet)
        }
        // The first Start began 7 s before the re-decided one's first post.
        var clock = 7_000
        _ = try? await SharedStartRetry.run(now: { clock }, began: 0, sleep: { clock += $0 }) {
            try await client.start(context: context, request: self.startRequest())
        }
        XCTAssertEqual(clocks.first ?? nil, String(PlaybackCreateRetry.deadlineMs - 7_000))
        // A clock the first Start spent: nothing is posted.
        clocks = []
        do {
            _ = try await SharedStartRetry.run(now: { PlaybackCreateRetry.deadlineMs }, began: 0, sleep: { _ in XCTFail("slept") }) {
                try await client.start(context: context, request: self.startRequest())
            }
            XCTFail("a spent clock started")
        } catch let error as SharedStartRetryError {
            XCTAssertEqual(error, .exhausted(reason: "deadline"))
        }
        XCTAssertTrue(clocks.isEmpty)
    }

    func testControllerReDecidesARefusedPlexDirectStartExactlyOnce() async throws {
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let subject = SharedPlaybackSubject(context: context, title: "Shared", resumeMs: 0, watchSequence: 7)
        let directRefusal = try refusal("sharing_plex_direct_unavailable"), unsupported = try refusal("sharing_start_unsupported")
        let transcode = try JSONSerialization.data(withJSONObject: ["file_id": "5", "reference": try binding(), "method": "transcode",
            "play_url": base + "/hls/sessions", "delivery": ["mode": "transcode", "sessions_url": base + "/hls/sessions"],
            "source": ["container": "mp4", "hdr": "sdr"], "audio": [["index": 1, "codec": "aac", "default": true]],
            "subtitles": [[String: Any]](), "delivered_dynamic_range": "sdr"])
        for (second, sentence) in [(directRefusal, "This Plex server will not play this file directly."),
                                   (unsupported, "This shared playback change is not available yet.")] {
            let plan = try SharedPlaybackPlan.make(subject: subject, decision: try directDecision(), caps: caps, quality: .auto, playbackId: "player-1")
            XCTAssertEqual(plan.request.presentation, "direct")
            var starts: [String] = [], decisions: [String] = []
            ControlHTTP.answer = { request in
                let path = request.url?.path ?? ""
                if path.hasSuffix("/decision") { decisions.append(request.url?.query ?? ""); return (200, transcode) }
                XCTAssertEqual(path, self.base + "/hls/sessions")
                let sent = try JSONSerialization.jsonObject(with: self.body(request)) as! [String: Any]
                starts.append(sent["presentation"] as? String ?? "")
                return (422, starts.count == 1 ? directRefusal : second)
            }
            let controller = SharedPlayerController(testConfiguration: configuration)
            await controller.start(plan)
            XCTAssertEqual(starts, ["direct", "vod"], "one direct Start, one re-decided Start, never a third")
            XCTAssertEqual(decisions.count, 1)
            XCTAssertTrue(decisions.first?.contains("force=transcode") == true, decisions.first ?? "")
            XCTAssertNil(controller.playback)
            XCTAssertEqual(controller.failure, sentence)
            await controller.beginStop().value
        }
    }

    /// The re-decide's ask carries `force=transcode` in place of the
    /// quality's own force, and nothing else changes on the wire.
    func testSharedDecisionForceReplacesTheQualityForceForOneAsk() async throws {
        let context = try await context()
        let wire = try JSONSerialization.data(withJSONObject: ["file_id": "5", "reference": try binding(), "method": "transcode",
            "play_url": base + "/hls/sessions", "delivery": ["mode": "transcode", "sessions_url": base + "/hls/sessions"],
            "source": ["container": "mp4", "hdr": "sdr"], "audio": [["index": 1, "codec": "aac", "default": true]],
            "subtitles": [[String: Any]](), "delivered_dynamic_range": "sdr"])
        var queries: [String] = []
        ControlHTTP.answer = { request in queries.append(request.url?.query ?? ""); return (200, wire) }
        let client = try SharedDecisionClient(testConfiguration: configuration)
        _ = try await client.decision(context: context, quality: .original, force: "transcode", displayPeak: .auto)
        _ = try await client.decision(context: context, quality: .original, displayPeak: .auto)
        XCTAssertEqual(queries.count, 2)
        XCTAssertTrue(queries[0].contains("force=transcode") && !queries[0].contains("force=original"), queries[0])
        XCTAssertTrue(queries[1].contains("force=original"), queries[1])
    }

    private func startRefusals() throws -> [String: Any] {
        let url = try XCTUnwrap(Bundle(for: SharedPlaybackControlTests.self).url(forResource: "protocol-cases", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return try XCTUnwrap(fixture["start_refusals"] as? [String: Any])
    }
    /// B's typed answer for `code`, in the fixture's sentence for it.
    private func refusal(_ code: String) throws -> Data {
        let sentence = try XCTUnwrap((try startRefusals()["sentences"] as? [String: String])?[code], code)
        return try JSONSerialization.data(withJSONObject: ["code": code, "message": sentence])
    }
    private func startRequest() -> CreateSessionRequest {
        CreateSessionRequest(playbackId: "shared-player", requestId: "dddddddd-dddd-4ddd-8ddd-dddddddddddd", start: 0, copy: true,
                             caps: Caps.snapshot(displayPeak: .auto).document)
    }

    /// `tests/sharing/protocol-cases.json` `start_refusals`, the rows web and
    /// Kotlin read too: B's typed answer on a shared decision or Start keeps
    /// its status, code and sentence; 401/403 and bare answers keep only the
    /// status; and only the web's shared retry class is a "not yet".
    func testFixtureStartRefusalsKeepBsTypedAnswerAndOnlyTheSharedClassRetries() async throws {
        let group = try startRefusals()
        XCTAssertEqual(SharedStartRetry.codes, Set(try XCTUnwrap(group["retry_codes"] as? [String])))
        let rows = try XCTUnwrap(group["rows"] as? [[String: Any]]).filter { $0["layer"] as? String == "client" }
        XCTAssertGreaterThanOrEqual(rows.count, 10)
        let context = try await context(), caps = Caps.snapshot(displayPeak: .auto).document
        let client = try SharedDecisionClient(testConfiguration: configuration)
        for row in rows {
            let id = row["id"] as! String, status = row["status"] as! Int
            let body: Data
            switch row["body"] {
            case let text as String: body = Data(text.utf8)
            case let object as [String: Any]: body = try JSONSerialization.data(withJSONObject: object)
            default: body = Data()
            }
            var posts = 0
            ControlHTTP.answer = { _ in posts += 1; return (status, body) }
            do {
                if row["route"] as? String == "decision" { _ = try await client.decisionForTest(context: context, caps: caps) }
                else { _ = try await client.start(context: context, request: startRequest()) }
                XCTFail("\(id) accepted")
            } catch {
                let api = try XCTUnwrap(error as? APIError, id)
                XCTAssertEqual(api.httpStatus, status, id)
                if let code = row["code"] as? String {
                    let message = try XCTUnwrap((row["body"] as? [String: Any])?["message"] as? String)
                    guard case .refused(let s, let c, let m, _) = api else { XCTFail("\(id): \(api)"); continue }
                    XCTAssertEqual(s, status, id); XCTAssertEqual(c, code, id); XCTAssertEqual(m, message, id)
                    XCTAssertEqual(api.errorDescription, message, id)
                } else {
                    guard case .http(let s) = api else { XCTFail("\(id): \(api)"); continue }
                    XCTAssertEqual(s, status, id)
                }
                XCTAssertEqual(SharedStartRetry.isNotYet(error), row["retry"] as? Bool, id)
            }
            XCTAssertEqual(posts, 1, "\(id): the client itself never re-posts")
        }
    }

    /// A Start B keeps answering "not yet" is re-posted on the fixed rungs
    /// only, with the same request and a shrinking clock, and then stops: it
    /// cannot loop. Anything else ends the sequence at once.
    func testSharedStartLadderIsBoundedAndReusesTheSameRequest() async throws {
        let context = try await context()
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let notYet = try refusal("startup_timeout")
        var clock = 0, sleeps: [Int] = [], clocks: [String?] = [], ids: Set<String> = []
        ControlHTTP.answer = { request in
            clocks.append(request.value(forHTTPHeaderField: "X-Plurx-Startup-Remaining-Ms"))
            let sent = try JSONSerialization.jsonObject(with: self.body(request)) as! [String: Any]
            ids.insert(sent["request_id"] as! String)
            return (503, notYet)
        }
        do {
            _ = try await SharedStartRetry.run(now: { clock }, sleep: { sleeps.append($0); clock += $0 }) {
                try await client.start(context: context, request: self.startRequest())
            }
            XCTFail("a permanent not-yet started")
        } catch let error as SharedStartRetryError {
            XCTAssertEqual(error, .exhausted(reason: "ladder_spent"))
            XCTAssertEqual(error.localizedDescription, "The sharing host took too long to prepare playback.")
        }
        XCTAssertEqual(sleeps, PlaybackCreateRetry.backoffMs)
        XCTAssertEqual(clocks, ["60000", "59000", "57000", "53000"], "one post per rung, each with the clock left")
        XCTAssertEqual(ids, ["dddddddd-dddd-4ddd-8ddd-dddddddddddd"], "every rung re-posts the same request")

        // A server that holds every answer: the absolute deadline ends it.
        clock = 0; clocks = []
        ControlHTTP.answer = { request in clocks.append(request.value(forHTTPHeaderField: "X-Plurx-Startup-Remaining-Ms")); clock += 40_000; return (503, notYet) }
        do {
            _ = try await SharedStartRetry.run(now: { clock }, sleep: { clock += $0 }) { try await client.start(context: context, request: self.startRequest()) }
            XCTFail("started past the deadline")
        } catch let error as SharedStartRetryError { XCTAssertEqual(error, .exhausted(reason: "deadline")) }
        XCTAssertEqual(clocks, ["60000", "19000"])

        // Not a "not yet": one post, and B's answer stands.
        var posts = 0
        let deadline = try refusal("sharing_start_deadline")
        ControlHTTP.answer = { _ in posts += 1; return (503, deadline) }
        do {
            _ = try await SharedStartRetry.run(now: { 0 }, sleep: { _ in XCTFail("slept") }) { try await client.start(context: context, request: self.startRequest()) }
            XCTFail("refusal started")
        } catch { XCTAssertEqual((error as? APIError)?.refusalCode, "sharing_start_deadline") }
        XCTAssertEqual(posts, 1)

        // A not-yet, then B's answer: the second post starts the session.
        posts = 0; let started = try reply()
        ControlHTTP.answer = { _ in posts += 1; return posts == 1 ? (503, notYet) : (200, started) }
        let playback = try await SharedStartRetry.run(now: { 0 }, sleep: { _ in }) { try await client.start(context: context, request: self.startRequest()) }
        XCTAssertEqual(playback.start.response.sessionId, session); XCTAssertEqual(posts, 2)
    }

    /// Backing out ends the ladder at once: a cancel during a rung's wait
    /// posts nothing more and surfaces as the cancel, never exhaustion; and a
    /// clock already spent posts nothing at all.
    func testSharedStartLadderStopsOnCancelAndPostsNothingOnASpentClock() async throws {
        let context = try await context()
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let notYet = try refusal("startup_timeout")
        var posts = 0
        ControlHTTP.answer = { _ in posts += 1; return (503, notYet) }
        do {
            _ = try await SharedStartRetry.run(now: { 0 }, sleep: { _ in throw CancellationError() }) {
                try await client.start(context: context, request: self.startRequest())
            }
            XCTFail("a cancelled start answered")
        } catch {
            XCTAssertTrue(error is CancellationError, "\(error)")
            XCTAssertNotEqual(error as? SharedStartRetryError, .exhausted(reason: "ladder_spent"))
        }
        XCTAssertEqual(posts, 1)

        posts = 0
        var reads = 0
        do {
            // The clock is read once to begin, then again with all 60 s gone.
            _ = try await SharedStartRetry.run(now: { reads += 1; return reads == 1 ? 0 : PlaybackCreateRetry.deadlineMs }, sleep: { _ in XCTFail("slept") }) {
                try await client.start(context: context, request: self.startRequest())
            }
            XCTFail("a spent clock posted")
        } catch let error as SharedStartRetryError { XCTAssertEqual(error, .exhausted(reason: "deadline")) }
        XCTAssertEqual(posts, 0)
    }

    /// The controller's initial Start runs the ladder: it carries the start
    /// clock, re-posts the same request on B's "not yet", and stops posting
    /// once the viewer's permit is gone.
    func testControllerInitialStartRetriesTheSameRequestAndStopsWhenTheViewerBacksOut() async throws {
        let (_, original, _) = try await started()
        let notYet = try refusal("startup_timeout"), unsupported = try refusal("sharing_start_unsupported")
        var clocks: [String?] = [], ids: [String] = []
        ControlHTTP.answer = { request in
            clocks.append(request.value(forHTTPHeaderField: "X-Plurx-Startup-Remaining-Ms"))
            let sent = try JSONSerialization.jsonObject(with: self.body(request)) as! [String: Any]
            ids.append(sent["request_id"] as! String)
            return (503, clocks.count == 1 ? notYet : unsupported)
        }
        let controller = SharedPlayerController(testConfiguration: configuration)
        let refused = await controller.startRemote(original, permit: { true })
        XCTAssertEqual(refused, .unavailable)
        XCTAssertEqual(clocks.count, 2)
        // The controller reads the real uptime clock: the first post carries
        // (nearly) all 60 s, the re-post what is left after its 1 s rung.
        let sent = clocks.compactMap { $0.flatMap(Int.init) }
        XCTAssertEqual(sent.count, 2)
        XCTAssertTrue((59_000...60_000).contains(sent.first ?? 0), "\(sent)")
        XCTAssertTrue((50_000...59_000).contains(sent.last ?? 0), "\(sent)")
        XCTAssertEqual(ids, [original.request.requestId!, original.request.requestId!])

        clocks = []
        let backedOut = await controller.startRemote(original, permit: { clocks.isEmpty })
        XCTAssertEqual(backedOut, .unavailable)
        XCTAssertEqual(clocks.count, 1, "no re-post once the viewer backed out")
        XCTAssertNotNil(clocks.first.flatMap { $0 })
        await controller.beginStop().value
    }

    func testOrderedProgressCarriesAcrossAReopenedSession() async throws {
        let (playback, _, client) = try await started()
        let context = playback.context
        var sequences: [Int] = [], sessions: [String] = []
        ControlHTTP.answer = { request in
            let object = try JSONSerialization.jsonObject(with: self.body(request)) as! [String: Any]
            sequences.append(object["sequence"] as! Int); sessions.append(object["session_id"] as! String)
            return (200, Data("{}".utf8))
        }
        _ = try await client.orderedProgress(media: .hls(playback), initialWatchSequence: 7, positionMs: 1_000, durationMs: 600_000)
        let second = "ffffffff-ffff-4fff-8fff-ffffffffffff"
        let unbound = try await self.context()
        let url = "\(base)/direct?session=\(second)"
        let bytes = try JSONSerialization.data(withJSONObject: ["presentation": "direct", "session_id": second, "url": url, "length": 10, "mime": "video/mp4"])
        let (start, bound) = try SharedDirectStart.decode(bytes, context: unbound)
        let reopened = SharedStartedMedia.direct(SharedStartedDirect(start: start, context: bound, request: playback.request))
        ControlHTTP.answer = { request in
            let object = try JSONSerialization.jsonObject(with: self.body(request)) as! [String: Any]
            sequences.append(object["sequence"] as! Int); sessions.append(object["session_id"] as! String)
            return (200, Data("{}".utf8))
        }
        _ = try await client.orderedProgress(media: reopened, initialWatchSequence: 0, positionMs: 2_000, durationMs: nil)
        XCTAssertEqual(sequences, [8, 9]); XCTAssertEqual(sessions, [session, second])
        XCTAssertEqual(context.sessionId, session)
    }

    func testStatusRendersOnlyValidatedTokensBoundToTheRetainedPlayback() async throws {
        let (playback, _, client) = try await started()
        var metrics: [String: Any] = Dictionary(uniqueKeysWithValues: SharedPlaybackStatus.requiredCounters.map { ($0, 0) })
        metrics["target_height"] = 720; metrics["encoder"] = "h264_videotoolbox"; metrics["playlist_shape"] = "vod"
        metrics["producer_state"] = "running"; metrics["server_ready_state"] = "ready"; metrics["ahead_seconds"] = 42
        metrics["admitted"] = true; metrics["suspended"] = false; metrics["final"] = false
        var wire: [String: Any] = ["subject": "shared", "reference": try binding(), "session_id": session, "incarnation_id": generation, "control_epoch": 4, "status": metrics]
        let bytes = try JSONSerialization.data(withJSONObject: wire)
        ControlHTTP.answer = { request in XCTAssertEqual(request.url?.path, "/api/v1/hls/\(self.session)/status"); return (200, bytes) }
        let status = try await client.status(playback: playback)
        XCTAssertEqual(status.summary, "Shared HLS · 720p · h264_videotoolbox · running · 42 s ahead")
        XCTAssertEqual(status.serverReadyState, "ready")
        for prose in ["copy encoder", "/srv/media/film.mkv", "x\u{1}", "café", String(repeating: "a", count: 33)] {
            var bad = metrics; bad["encoder"] = prose; wire["status"] = bad
            XCTAssertThrowsError(try SharedPlaybackStatus.decode(JSONSerialization.data(withJSONObject: wire), playback: playback), prose)
        }
        wire["status"] = metrics; wire["session_id"] = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"
        XCTAssertThrowsError(try SharedPlaybackStatus.decode(JSONSerialization.data(withJSONObject: wire), playback: playback))
        wire["session_id"] = session; wire["subject"] = "local"
        XCTAssertThrowsError(try SharedPlaybackStatus.decode(JSONSerialization.data(withJSONObject: wire), playback: playback))
    }
}


@MainActor
final class SharedBoundedRangeTimelineTests: XCTestCase {
    func testSignedBoundedOriginMapsInitialSeekAndPreparedReplacement() throws {
        let initial = SharedPlaybackTimeline(vod: false, mediaOriginMs: -83,
            startSeconds: nil, requestedStartMs: 0)
        XCTAssertEqual(initial.mediaOriginMs, -83)
        XCTAssertEqual(initial.itemPositionMs(filmPositionMs: 0), 83)
        XCTAssertEqual(initial.filmPositionMs(itemPositionMs: 83), 0)
        XCTAssertEqual(initial.filmPositionMs(itemPositionMs: 0), 0)
        XCTAssertTrue(PreparedSeekPolicy.originalTargetHasRunway(filmPositionMs: 0,
            mediaOriginMs: -83, ranges: [0...5]))
        let loadedRendezvous = try XCTUnwrap(PreparedCommitRendezvous.planLoaded(stagedFilmPositionMs: 0,
            incumbentFilmPositionMs: 0, mediaOriginMs: -83, playbackRate: 1,
            overlapRemainingMs: 12_000, loadedItemRanges: [0...10]))
        XCTAssertEqual(loadedRendezvous.itemPositionMs - loadedRendezvous.filmPositionMs, 83)
        XCTAssertNil(PreparedCommitRendezvous.planLoaded(stagedFilmPositionMs: 0,
            incumbentFilmPositionMs: 0, mediaOriginMs: -83, playbackRate: 1,
            overlapRemainingMs: 5_000, loadedItemRanges: [0...10]))
        let loaded = PreparedCommitRendezvous.planLoaded(stagedFilmPositionMs: 0,
            incumbentFilmPositionMs: 0, mediaOriginMs: -83, playbackRate: 1,
            overlapRemainingMs: 6_000, loadedItemRanges: [0...10])
        XCTAssertEqual(loaded?.filmPositionMs, 1_900)
        XCTAssertEqual(loaded?.itemPositionMs, 1_983)
        XCTAssertEqual(PlayerController.seekRoute(targetMs: 0, baseMs: -83,
            usesDirectTimeline: false, isVOD: false, isChangingStream: false,
            seekableRangesMs: [0...5_000]), .native(itemMs: 83))
        let replacement = SharedPlaybackTimeline(vod: false, mediaOriginMs: -41,
            startSeconds: nil, requestedStartMs: 0)
        let film = initial.filmPositionMs(itemPositionMs: 1_083)
        let rendezvous = PreparedCommitRendezvous.plan(stagedFilmPositionMs: 0,
            incumbentFilmPositionMs: film, mediaOriginMs: replacement.mediaOriginMs)
        XCTAssertEqual(rendezvous.itemPositionMs, 1_041)
        XCTAssertEqual(replacement.filmPositionMs(itemPositionMs: rendezvous.itemPositionMs), film)
    }

    func testBoundedSeekUsesTheExistingLocalWindowPolicy() {
        let range = SharedPlaybackTimeline(vod: false, mediaOriginMs: 5_398_000,
            startSeconds: 5_398, requestedStartMs: 5_400_000)
        XCTAssertEqual(PlayerController.seekRoute(targetMs: 5_405_000, baseMs: range.mediaOriginMs,
            usesDirectTimeline: false, isVOD: range.wholeTitle, isChangingStream: false,
            seekableRangesMs: [0...30_000]), .native(itemMs: 7_000))
        XCTAssertEqual(PlayerController.seekRoute(targetMs: 6_000_000, baseMs: range.mediaOriginMs,
            usesDirectTimeline: false, isVOD: range.wholeTitle, isChangingStream: false,
            seekableRangesMs: [0...30_000]), .reopen)
    }

    func testPreparedRangeAlignsFilmRendezvousThroughItsOwnOriginAndCompletionStaysBounded() {
        let range = SharedPlaybackTimeline(vod: false, mediaOriginMs: 5_398_000,
            startSeconds: nil, requestedStartMs: 5_400_000)
        let rendezvous = PreparedCommitRendezvous.plan(stagedFilmPositionMs: 5_400_000,
            incumbentFilmPositionMs: 5_401_000, mediaOriginMs: range.mediaOriginMs, leadMs: 1_000)
        XCTAssertEqual(rendezvous.filmPositionMs, 5_402_000)
        XCTAssertEqual(rendezvous.itemPositionMs, 4_000)
        let completedRange = SharedPlaybackTimeline(vod: true, mediaOriginMs: 5_398_000,
            startSeconds: nil, requestedStartMs: 5_400_000)
        XCTAssertFalse(completedRange.wholeTitle)
        XCTAssertEqual(completedRange.filmPositionMs(itemPositionMs: 4_000), 5_402_000)
        XCTAssertFalse(completedRange.reachedTitleEnd(filmPositionMs: 5_402_000, durationMs: 7_200_000))
        XCTAssertTrue(completedRange.reachedTitleEnd(filmPositionMs: 7_200_000, durationMs: 7_200_000))
        let whole = SharedPlaybackTimeline(vod: true, mediaOriginMs: 0, startSeconds: 0, requestedStartMs: 5_400_000)
        XCTAssertTrue(whole.wholeTitle)
        XCTAssertTrue(whole.reachedTitleEnd(filmPositionMs: 7_197_000, durationMs: 7_200_000))
        XCTAssertFalse(completedRange.reachedTitleEnd(filmPositionMs: 7_197_000, durationMs: nil))
        XCTAssertEqual(whole.itemPositionMs(filmPositionMs: 5_400_000), 5_400_000)
    }
}

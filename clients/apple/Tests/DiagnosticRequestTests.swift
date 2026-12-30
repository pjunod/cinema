import XCTest
@testable import plurx

private final class RefusingHTTP: URLProtocol {
    static var answer: ((URLRequest) throws -> (Int, Data))?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        do {
            guard let (status, body) = try Self.answer?(request) else { throw URLError(.badServerResponse) }
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                headerFields: ["Content-Type": "application/json"])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body); client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

/// Real requests through each client that can start playback, answered by a
/// stub transport, read back from the recorder a report is made from.
final class DiagnosticRequestTests: XCTestCase {
    private var saved: (origin: String, token: String?)!
    private var transport: URLSession!
    private var configuration: URLSessionConfiguration {
        let value = URLSessionConfiguration.ephemeral; value.protocolClasses = [RefusingHTTP.self]; return value
    }
    override func setUp() {
        let current = Session.shared.credentials; saved = (current.origin, current.token)
        Session.shared.setCredentials(origin: "https://media.test", token: UUID().uuidString)
        // A new sign-in starts an empty record.
        DiagnosticRecorder.shared.retireAuthorization(to: Session.shared.playbackAuthorization.generation)
        transport = URLSession(configuration: configuration)
    }
    override func tearDown() {
        RefusingHTTP.answer = nil; transport.invalidateAndCancel()
        Session.shared.setCredentials(origin: saved.origin, token: saved.token)
    }
    private func refuse(_ status: Int, _ body: String) { RefusingHTTP.answer = { _ in (status, Data(body.utf8)) } }
    /// The app can finish a background catalogue read while the stub is active.
    /// Validate every request. Exclude only successful browse reads from the stub assertions.
    private func requests() throws -> [[String: DiagnosticFact]] {
        let recorded = try DiagnosticRecorder.shared.freeze().events.filter { $0.domain == "network" && $0.kind == "request" }.map { event in
            let data = try JSONEncoder().encode(event)
            XCTAssertNoThrow(try DiagnosticWire.event(data))
            XCTAssertFalse(String(decoding: data, as: UTF8.self).contains("CANARY"))
            return event.facts
        }
        return recorded.filter { facts in
            !(facts["route"] == .text("browse") && facts["method"] == .text("GET") && facts["status"] == .number(200))
        }
    }
    private func expect(_ facts: [String: DiagnosticFact]?, _ route: String, _ method: String, _ status: UInt64, _ code: String?,
                        line: UInt = #line) {
        XCTAssertEqual(facts?["route"], .text(route), line: line); XCTAssertEqual(facts?["method"], .text(method), line: line)
        XCTAssertEqual(facts?["status"], .number(status), line: line); XCTAssertEqual(facts?["code"], code.map { .text($0) }, line: line)
    }
    private func startMovie() async throws {
        _ = try await PlurxAPI(origin: "https://media.test", testTransport: transport)
            .createHlsSession(fileId: 7, body: CreateSessionRequest(playbackId: "fixture"))
    }

    func testRefusedMovieStartNamesItsRouteAndTypedCode() async throws {
        refuse(409, #"{"code":"hevc_configuration_unverified","message":"CANARY_TITLE cannot play"}"#)
        do { try await startMovie(); XCTFail("the start was refused") } catch { XCTAssertEqual((error as? APIError)?.httpStatus, 409) }
        let recorded = try requests(); XCTAssertEqual(recorded.count, 1)
        expect(recorded.first, "playback", "POST", 409, "hevc_configuration_unverified")
    }

    func testRefusedLiveTvStartNamesItsRouteAndTypedCode() async throws {
        let api = LiveTvAPI(origin: "https://media.test", token: Session.shared.credentials.token, session: URLSession(configuration: configuration))
        // A successful browse request can precede the refusal in the same sign-in.
        DiagnosticRequest(URLRequest(url: URL(string: "https://media.test/api/v1/items/7")!),
                          generation: Session.shared.playbackAuthorization.generation).answered(200, body: nil)
        refuse(503, #"{"code":"drm_unsupported","message":"CANARY_CHANNEL is encrypted"}"#)
        do { _ = try await api.start("7.1", requestId: nil); XCTFail("the start was refused") }
        catch { XCTAssertEqual((error as? LiveTvFailure)?.code, "drm_unsupported") }
        RefusingHTTP.answer = { _ in throw URLError(.notConnectedToInternet) }
        try? await api.keepalive("capability")
        let recorded = try requests(); XCTAssertEqual(recorded.count, 2)
        expect(recorded.first, "live_tv", "POST", 503, "drm_unsupported")
        expect(recorded.last, "live_tv", "PUT", 0, nil); XCTAssertEqual(recorded.last?["failure"], .text("network"))
    }

    /// The two steps around a create that a server can also refuse.
    func testRefusedPreparationAndFirstPlaylistAreRecorded() async throws {
        refuse(409, #"{"code":"hevc_configuration_unverified","message":"CANARY_TITLE"}"#)
        try? await PlurxAPI(origin: "https://media.test", testTransport: transport)
            .prepareHlsStartup(fileId: 7, body: CreateSessionRequest(playbackId: "fixture"))
        refuse(503, #"{"code":"startup_timeout","message":"CANARY_TITLE"}"#)
        for host in ["media.test", "elsewhere.test"] {
            do { try await GrowingPlaylistPreparation.wait(for: URL(string: "https://\(host)/api/v1/hls/s1/master.m3u8")!, using: transport); XCTFail("refused") }
            catch { XCTAssertEqual((error as? APIError)?.httpStatus, 503) }
        }
        let recorded = try requests(); XCTAssertEqual(recorded.count, 2, "another server's playlist is not this sign-in's")
        expect(recorded.first, "playback", "POST", 409, "hevc_configuration_unverified")
        expect(recorded.last, "playback", "GET", 503, "startup_timeout")
    }

    func testUnlistedCodesAndMessagesNeverEnterTheRecord() async throws {
        for (body, code) in [
            (#"{"code":"a_code_this_build_has_never_heard_of","message":"m"}"#, "unlisted"),
            (#"{"code":"https://CANARY_HOST/?token=CANARY_SECRET","message":"m"}"#, "unlisted"),
            (#"{"error":"CANARY_SECRET"}"#, "untyped"), ("CANARY_SECRET", "untyped"), ("", "untyped"), (#"{"code":42}"#, "untyped"), (#"{"code":"untyped"}"#, "unlisted"),
        ] {
            refuse(409, body); try? await startMovie()
            expect(try requests().last, "playback", "POST", 409, code)
        }
        let recorder = DiagnosticRecorder(persistenceEnabled: false)
        recorder.record("network", "request", ["route": .text("playback"), "status": .number(409), "code": .text("CANARY_SECRET")])
        recorder.record("network", "request", ["route": .text("playback"), "status": .number(200), "code": .text("drm_unsupported")])
        recorder.record("playback", "error", ["state": .text("failed"), "code": .text("drm_unsupported")])
        let events = recorder.freeze().events
        XCTAssertEqual(events.count, 3); XCTAssertTrue(events.allSatisfy { $0.facts["code"] == nil && $0.valid })
    }

    func testAnswerSettlingAfterASignOutBelongsToNoReport() async throws {
        RefusingHTTP.answer = { _ in
            Session.shared.setCredentials(origin: "https://media.test", token: "next-viewer")
            return (409, Data(#"{"code":"drm_unsupported","message":"m"}"#.utf8))
        }
        try? await startMovie()
        XCTAssertTrue(try requests().isEmpty)
    }

    /// Until its account is known a sign-in shares the signed-out record's
    /// name, but neither may be read back as the other's.
    func testASignInWithNoAccountYetSharesNothingWithTheSignedOutRecord() async throws {
        let recorder = DiagnosticRecorder.shared, store = DiagnosticStore.shared
        func bind() async { await recorder.bind(namespace: "anonymous", generation: Session.shared.playbackAuthorization.generation) }
        await store.activate("anonymous"); await store.clearRing("anonymous")
        refuse(409, #"{"code":"drm_unsupported","message":"m"}"#); try? await startMovie()
        XCTAssertEqual(try requests().count, 1)
        await recorder.save(recorder.freeze())
        let kept = await store.recoverRing("anonymous").events
        XCTAssertFalse(kept.contains { $0.domain == "network" }, "a signed-in request was filed as signed out")

        Session.shared.setCredentials(origin: "https://media.test", token: nil)
        recorder.record("network", "request", ["route": .text("auth"), "method": .text("GET"), "status": .number(200)])
        await recorder.save(recorder.freeze())
        let signedOut = await store.recoverRing("anonymous").events
        XCTAssertTrue(signedOut.contains { $0.domain == "network" }, "the signed-out record is still saved")
        Session.shared.setCredentials(origin: "https://media.test", token: UUID().uuidString)
        await bind()
        XCTAssertTrue(try requests().isEmpty, "a new sign-in starts an empty record")
        await store.clearRing("anonymous")
    }

    func testRoutesMatchTheWebClassifier() {
        for (path, route) in Self.routes { XCTAssertEqual(DiagnosticRequest.route(for: "/api/v1" + path), route, path) }
    }
    private static let routes = [
        ("/files/7/decision", "playback"), ("/files/7/hls/sessions", "playback"), ("/files/7/hls/startup-decision", "playback"),
        ("/hls/s1/status", "playback"), ("/hls/s1", "playback"), ("/sessions", "playback"), ("/files/7/direct", "playback"),
        ("/files/7/stream.mp4", "playback"), ("/playback-handoffs/h", "playback"),
        ("/shared/imports/i/files/LOCATOR/decision", "playback"), ("/shared/imports/i/files/LOCATOR/hls/sessions", "playback"),
        ("/library-channels/9/sessions", "playback"), ("/library-channels/9/resolve", "playback"),
        ("/live-tv/channels/7.1/sessions", "live_tv"), ("/live-tv/sessions/cap/keepalive", "live_tv"), ("/live-tv", "live_tv"),
        ("/auth/login", "auth"), ("/me", "auth"), ("/diagnostics/reports", "diagnostics"), ("/settings", "settings"),
        ("/items/7", "browse"), ("/library-channels/9", "browse"), ("/files/7/decisions", "browse"), ("/shared/imports/i/items/7", "browse"),
    ]
}

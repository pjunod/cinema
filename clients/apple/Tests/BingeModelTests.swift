import Foundation
import XCTest
@testable import plurx

private final class BingeHTTP: URLProtocol {
    struct Answer { var status: Int; var body: String; var delay: TimeInterval = 0 }
    private static let lock = NSLock()
    private static var answers: [String: Answer] = [:]
    private static var seen: [(method: String, path: String, body: Data?)] = []

    static func configure(_ values: [String: Answer]) {
        lock.lock(); defer { lock.unlock() }
        answers = values; seen = []
    }
    static var requests: [(method: String, path: String, body: Data?)] {
        lock.lock(); defer { lock.unlock() }
        return seen
    }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let method = request.httpMethod ?? "GET"
        let path = request.url?.path ?? ""
        var body = request.httpBody
        if body == nil, let stream = request.httpBodyStream {
            stream.open(); defer { stream.close() }
            var data = Data()
            var buffer = [UInt8](repeating: 0, count: 4096)
            while stream.hasBytesAvailable {
                let n = stream.read(&buffer, maxLength: buffer.count)
                if n <= 0 { break }
                data.append(buffer, count: n)
            }
            body = data
        }
        Self.lock.lock()
        Self.seen.append((method, path, body))
        let answer = Self.answers[method + " " + path] ?? Answer(status: 200, body: "{}")
        Self.lock.unlock()
        let deliver = { [self] in
            let response = HTTPURLResponse(url: request.url!, statusCode: answer.status, httpVersion: nil,
                                           headerFields: ["Content-Type": "application/json"])!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(answer.body.utf8))
            client?.urlProtocolDidFinishLoading(self)
        }
        if answer.delay > 0 {
            DispatchQueue.global().asyncAfter(deadline: .now() + answer.delay, execute: deliver)
        } else {
            deliver()
        }
    }
    override func stopLoading() {}
}

/// The binge models' reads and writes against a stubbed server: what is
/// sent, what a refusal leaves on screen, and that answers for a page the
/// person has left never land on the next one.
@MainActor
final class BingeModelTests: XCTestCase {
    private var transport: URLSession!

    override func setUp() async throws {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [BingeHTTP.self]
        transport = URLSession(configuration: config)
        bingeResetCaches()
    }

    override func tearDown() async throws {
        transport.invalidateAndCancel()
        bingeResetCaches()
    }

    private func api() -> PlurxAPI {
        var api = PlurxAPI(origin: "https://binge.test")
        api.testTransport = transport
        return api
    }

    private func fixture(_ name: String) throws -> String {
        String(decoding: try BingeTests.fixtureData(name), as: UTF8.self)
    }

    private func model(_ showId: Int) -> BingeShowModel {
        let model = BingeShowModel(viewer: BingeViewer(id: 1))
        let api = self.api()
        model.bind(showId: showId, userId: 1, api: { api })
        return model
    }

    func testWritesSendTheServersShapes() async throws {
        BingeHTTP.configure([:])
        let api = self.api()
        try await api.bingeStart(showId: 7, from: BingeEpisodeRef(season: 1, episode: 3), invite: [3, 4])
        try await api.bingeJoin(showId: 7, from: nil)
        try await api.bingeAccept(invitation: "inv-3", from: BingeEpisodeRef(season: 2, episode: 1))
        try await api.bingeSkip(episodeId: 11)
        try await api.bingeUnskip(episodeId: 11)
        BingeHTTP.configure(["DELETE /api/v1/binge/invitations/inv-9": .init(status: 204, body: "")])
        try await api.bingeTakeBack(invitation: "inv-9")
        let seen = BingeHTTP.requests
        XCTAssertEqual(seen.map { "\($0.method) \($0.path)" }, ["DELETE /api/v1/binge/invitations/inv-9"])

        BingeHTTP.configure([:])
        try await api.bingeStart(showId: 7, from: BingeEpisodeRef(season: 1, episode: 3), invite: [3, 4])
        try await api.bingeAccept(invitation: "inv-3", from: nil)
        try await api.bingeLeave(showId: 7)
        try await api.bingeEnd(showId: 7)
        try await api.bingeDecline(invitation: "inv-3")
        let writes = BingeHTTP.requests
        XCTAssertEqual(writes.map { "\($0.method) \($0.path)" }, [
            "POST /api/v1/binge/shows/7/start", "POST /api/v1/binge/invitations/inv-3/accept",
            "POST /api/v1/binge/shows/7/leave", "POST /api/v1/binge/shows/7/end",
            "POST /api/v1/binge/invitations/inv-3/decline",
        ])
        let start = try XCTUnwrap(writes[0].body.flatMap { try JSONSerialization.jsonObject(with: $0) as? [String: Any] })
        XCTAssertEqual(start["invite"] as? [Int], [3, 4])
        XCTAssertEqual((start["from"] as? [String: Int])?["season"], 1)
        XCTAssertEqual((start["from"] as? [String: Int])?["episode"], 3)
    }

    func testAFailedReadKeepsTheLastAnswerOnScreen() async throws {
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active"))])
        let model = model(1)
        await model.refresh()
        XCTAssertEqual(model.status?.state, .active)
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 500, body: #"{"code":"internal","message":"boom"}"#)])
        await model.refresh()
        XCTAssertEqual(model.status?.state, .active, "a failed poll changes nothing")
        XCTAssertNil(model.notice, "a read never raises a message")
    }

    func testAShowWithNoExternalIdsTurnsTheStripQuietlyOff() async throws {
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 409, body: #"{"code":"no_external_ids","message":"x"}"#)])
        let model = model(1)
        await model.refresh()
        XCTAssertEqual(model.role, .off)
        XCTAssertTrue(BingeStripContent.make(model.status, viewer: model.viewer, people: [], showTitle: "S", now: 0).keys.isEmpty)
    }

    func testALateAnswerForTheShowThePersonLeftIsDropped() async throws {
        BingeHTTP.configure([
            "GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active"), delay: 0.4),
            "GET /api/v1/binge/shows/2": .init(status: 200, body: try fixture("show-none")),
        ])
        let model = model(1)
        let slow = Task { await model.refresh() }
        try await Task.sleep(for: .milliseconds(50))
        let api = self.api()
        model.bind(showId: 2, userId: 1, api: { api })
        await model.refresh()
        await slow.value
        XCTAssertEqual(model.showId, 2)
        XCTAssertEqual(model.status?.state, BingePlanState.none, "show 1's answer never lands on show 2")
    }

    func testASlowPollOvertakenByANewerReadIsNeitherCachedNorDrawn() async throws {
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active"), delay: 0.4)])
        let model = model(1)
        let slow = Task { await model.refresh() }
        try await Task.sleep(for: .milliseconds(50))
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-outsider"))])
        await model.refresh()
        await slow.value
        XCTAssertEqual(model.role, .outsider, "the older answer never replaces the newer one")
        XCTAssertEqual(BingeShowStore.cached(show: 1, user: 1).map { bingeRole($0, BingeViewer(id: 1)) }, .outsider)
    }

    func testAnotherPersonNeverSeesTheLastPersonsPlan() async throws {
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active"))])
        let model = model(1)
        await model.refresh()
        XCTAssertEqual(model.role, .member)
        let api = self.api()
        model.bind(showId: 1, userId: 2, api: { api })
        XCTAssertNil(model.status, "the next person's page starts empty")
        XCTAssertNil(BingeShowStore.cached(show: 1, user: 2))
        bingeResetCaches()
        XCTAssertNil(BingeShowStore.cached(show: 1, user: 1), "signing out forgets every answer")
    }

    func testASecondPressWhileAWriteRunsIsDropped() async throws {
        BingeHTTP.configure(["POST /api/v1/binge/shows/1/leave": .init(status: 200, body: "{}", delay: 0.2)])
        let model = model(1)
        let first = Task { await model.act(.leave) { try await $0.bingeLeave(showId: 1) } }
        try await Task.sleep(for: .milliseconds(50))
        await model.refresh()
        XCTAssertEqual(model.busy, .leave, "a poll's redraw keeps the write's controls disabled")
        await model.act(.leave) { try await $0.bingeLeave(showId: 1) }
        await first.value
        XCTAssertEqual(BingeHTTP.requests.filter { $0.method == "POST" }.count, 1)
    }

    func testAWriteIsPendingUntilItsAnswerAndARefusalIsSaidWhereThePersonIs() async throws {
        BingeHTTP.configure([
            "POST /api/v1/binge/shows/1/leave": .init(status: 502, body: #"{"code":"curator_unreachable","message":"down"}"#, delay: 0.2),
            "GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active")),
        ])
        let model = model(1)
        let write = Task { await model.act(.leave) { try await $0.bingeLeave(showId: 1) } }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(model.busy, .leave)
        await write.value
        XCTAssertNil(model.busy)
        XCTAssertEqual(model.notice?.text, BingeCopy.text("err.curator_unreachable"))
        XCTAssertEqual(model.notice?.isError, true)
    }

    func testAnUnchangedPollPublishesNothing() async throws {
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-outsider"))])
        let model = model(1)
        await model.refresh()
        var changes = 0
        let watch = model.objectWillChange.sink { changes += 1 }
        defer { watch.cancel() }
        await model.refresh()
        XCTAssertEqual(changes, 0)
    }
}

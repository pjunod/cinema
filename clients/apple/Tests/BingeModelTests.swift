import Foundation
import XCTest
@testable import plurx

private final class BingeHTTP: URLProtocol {
    /// A held answer stays on the way until `release()`: a test sees the
    /// request in flight for as long as it needs, on a machine of any speed.
    struct Answer { var status: Int; var body: String; var held = false }
    private static let lock = NSLock()
    private static var answers: [String: Answer] = [:]
    private static var seen: [(method: String, path: String, body: Data?)] = []
    private static var holding: [() -> Void] = []

    /// Deliver every held answer whose request has arrived.
    static func release() {
        lock.lock(); let ready = holding; holding = []; lock.unlock()
        for deliver in ready { DispatchQueue.global().async(execute: deliver) }
    }
    /// Wait until a request with a held answer is on the way.
    static func waitForHeldRequest(file: StaticString = #filePath, line: UInt = #line) async throws {
        let deadline = ContinuousClock.now + .seconds(30)
        while ContinuousClock.now < deadline {
            if isHolding { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("the held request never arrived", file: file, line: line)
    }
    private static var isHolding: Bool {
        lock.lock(); defer { lock.unlock() }
        return !holding.isEmpty
    }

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
        let deliver = { [self] in
            let response = HTTPURLResponse(url: request.url!, statusCode: answer.status, httpVersion: nil,
                                           headerFields: ["Content-Type": "application/json"])!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: Data(answer.body.utf8))
            client?.urlProtocolDidFinishLoading(self)
        }
        if answer.held { Self.holding.append(deliver) }
        Self.lock.unlock()
        if !answer.held { deliver() }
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
        BingeHTTP.release()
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
            "GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active"), held: true),
            "GET /api/v1/binge/shows/2": .init(status: 200, body: try fixture("show-none")),
        ])
        let model = model(1)
        let slow = Task { await model.refresh() }
        try await BingeHTTP.waitForHeldRequest()
        let api = self.api()
        model.bind(showId: 2, userId: 1, api: { api })
        await model.refresh()
        BingeHTTP.release()
        await slow.value
        XCTAssertEqual(model.showId, 2)
        XCTAssertEqual(model.status?.state, BingePlanState.none, "show 1's answer never lands on show 2")
    }

    func testASlowPollOvertakenByANewerReadIsNeitherCachedNorDrawn() async throws {
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active"), held: true)])
        let model = model(1)
        let slow = Task { await model.refresh() }
        try await BingeHTTP.waitForHeldRequest()
        BingeHTTP.configure(["GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-outsider"))])
        await model.refresh()
        BingeHTTP.release()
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
        BingeHTTP.configure(["POST /api/v1/binge/shows/1/leave": .init(status: 200, body: "{}", held: true)])
        let model = model(1)
        let first = Task { await model.act(.leave) { try await $0.bingeLeave(showId: 1) } }
        try await BingeHTTP.waitForHeldRequest()
        await model.refresh()
        XCTAssertEqual(model.busy, .leave, "a poll's redraw keeps the write's controls disabled")
        await model.act(.leave) { try await $0.bingeLeave(showId: 1) }
        BingeHTTP.release()
        await first.value
        XCTAssertEqual(BingeHTTP.requests.filter { $0.method == "POST" }.count, 1)
    }

    func testAWriteIsPendingUntilItsAnswerAndARefusalIsSaidWhereThePersonIs() async throws {
        BingeHTTP.configure([
            "POST /api/v1/binge/shows/1/leave": .init(status: 502, body: #"{"code":"curator_unreachable","message":"down"}"#, held: true),
            "GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active")),
        ])
        let model = model(1)
        let write = Task { await model.act(.leave) { try await $0.bingeLeave(showId: 1) } }
        try await BingeHTTP.waitForHeldRequest()
        XCTAssertEqual(model.busy, .leave)
        BingeHTTP.release()
        await write.value
        XCTAssertNil(model.busy)
        XCTAssertEqual(model.notice?.text, BingeCopy.text("err.curator_unreachable"))
        XCTAssertEqual(model.notice?.isError, true)
    }

    @MainActor
    private final class Settled {
        var outcomes: [BingeDialogOutcome] = []
        lazy var settle: BingeDialogSettle = { [unowned self] _, outcome in self.outcomes.append(outcome) }
    }

    private func startRequest() -> BingeDialogRequest {
        BingeDialogRequest(kind: .start, showId: 1, showTitle: "Show", status: nil, opener: "binge:start")
    }

    func testADialogsWriteOutlivesItsDialogAndIsSaidWhereItWasOpened() async throws {
        BingeHTTP.configure(["POST /api/v1/binge/shows/1/start": .init(status: 200, body: "{}", held: true)])
        let controller = BingeDialogController()
        let navigation = RemoteNavigationCoordinator()
        let settled = Settled()
        let request = startRequest()
        let api = self.api()
        controller.open(request, scope: "item:1:binge", navigation: navigation)
        let start: (PlurxAPI) async throws -> Void = { try await $0.bingeStart(showId: 1, from: BingeEpisodeRef(season: 1, episode: 1), invite: []) }
        let write = Task {
            await controller.write(request, op: .start, message: "Asked", api: api, authFailure: { _ in },
                                   settle: settled.settle, start)
        }
        try await BingeHTTP.waitForHeldRequest()
        XCTAssertTrue(controller.busy)
        // The person swipes the sheet away (or presses Back) mid-write.
        controller.request = nil
        let again = await controller.write(request, op: .start, message: "Asked", api: api, authFailure: { _ in },
                                           settle: settled.settle, start)
        XCTAssertNil(again, "a second activation sends nothing")
        controller.open(startRequest(), scope: "item:1:binge", navigation: navigation)
        XCTAssertNil(controller.request, "no second dialog opens until the first write and its re-read land")
        BingeHTTP.release()
        let plan = await write.value
        XCTAssertNil(plan)
        XCTAssertEqual(settled.outcomes, [.done(message: "Asked")], "the result is said where the dialog was opened")
        XCTAssertFalse(controller.busy)
        XCTAssertEqual(BingeHTTP.requests.filter { $0.method == "POST" }.count, 1)
    }

    func testAnInlineRefusalThatMayHaveChangedThePlanReReads() async throws {
        BingeHTTP.configure(["POST /api/v1/binge/shows/1/start": .init(status: 409, body: #"{"code":"upgrading","message":"x"}"#)])
        let controller = BingeDialogController()
        let settled = Settled()
        let request = startRequest()
        controller.open(request, scope: "item:1:binge", navigation: RemoteNavigationCoordinator())
        let plan = await controller.write(request, op: .start, message: nil, api: api(), authFailure: { _ in },
                                          settle: settled.settle) {
            try await $0.bingeStart(showId: 1, from: BingeEpisodeRef(season: 1, episode: 1), invite: [])
        }
        XCTAssertEqual(plan?.text, BingeCopy.text("err.upgrading"))
        XCTAssertNotNil(controller.request, "the refusal stays inside the open dialog")
        XCTAssertEqual(settled.outcomes, [.reread], "and the page re-reads, as the plan says")
    }

    func testAnEpisodeOnlyThePlanKnowsBecomesTheLibrarysWhenItLands() async throws {
        let show = #"{"id":1,"kind":"show","title":"Show"}"#, season = #"{"id":2,"kind":"season","title":"Season 1"}"#
        func ep(_ id: Int) -> String {
            #"{"id":\#(id),"kind":"episode","title":"Episode \#(id)","season_number":1,"episode_number":\#(id)}"#
        }
        func library(_ episodes: [Int]) throws {
            var answers: [String: BingeHTTP.Answer] = [
                "GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active")),
                "GET /api/v1/items/1": .init(status: 200, body: #"{"item":\#(show),"children":[\#(season)]}"#),
                "GET /api/v1/items/2": .init(status: 200, body: #"{"item":\#(season),"children":[\#(episodes.map(ep).joined(separator: ","))]}"#),
            ]
            for id in episodes {
                answers["GET /api/v1/items/\(id)"] = .init(status: 200, body: #"{"item":\#(ep(id)),"ancestors":[\#(show),\#(season)]}"#)
            }
            BingeHTTP.configure(answers)
        }
        let api = self.api()
        let app = AppModel(startServices: false, makeAPI: { _ in api })
        defer { app.discovery.stop() }
        try library([7])
        let found = try await app.findUpNext(after: 7)
        let target = try XCTUnwrap(found, "the library ends, but the plan is downloading episode 8")
        XCTAssertTrue(target.missing)
        XCTAssertEqual(target.item.episodeNumber, 8)
        let card = UpNextModel(target: target, autoplay: false, viewer: BingeViewer(id: app.userId))
        await card.refresh(app)
        XCTAssertTrue(card.target.missing, "not in the library yet")
        XCTAssertEqual(card.title, "S1 E8")
        try library([7, 8])
        await card.refresh(app)
        XCTAssertFalse(card.target.missing)
        XCTAssertEqual(card.target.item.id, 8)
    }

    func testASkipSentBeforeTheCardClosedStillLandsOnTheShowPage() async throws {
        BingeHTTP.configure([
            "POST /api/v1/binge/episodes/11/skip": .init(status: 200, body: "{}", held: true),
            "GET /api/v1/binge/shows/1": .init(status: 200, body: try fixture("show-member-active")),
        ])
        let page = model(1)
        let api = self.api()
        let app = AppModel(startServices: false, makeAPI: { _ in api })
        defer { app.discovery.stop() }
        let card = UpNextModel(target: UpNextTarget(item: Item(id: 11, kind: "episode", title: "Episode"), showId: 1,
                                                    context: nil, playable: false),
                               autoplay: false, viewer: BingeViewer(id: 1))
        let skip = Task { await card.skip(app) }
        try await BingeHTTP.waitForHeldRequest()
        // Back closes the card (and the player) while the write runs.
        skip.cancel()
        BingeHTTP.release()
        _ = await skip.value
        let paths = BingeHTTP.requests.map { "\($0.method) \($0.path)" }
        XCTAssertEqual(paths.filter { $0 == "POST /api/v1/binge/episodes/11/skip" }.count, 1)
        XCTAssertTrue(paths.contains("GET /api/v1/binge/shows/1"), "the skip's re-read still runs")
        XCTAssertEqual(page.status?.state, .active, "and lands on the show page the person returns to")
        XCTAssertFalse(paths.contains { $0.contains("/items/") }, "a closed card looks for no next episode")
    }

    func testASkipRefusedAfterTheCardClosedIsSaidOnTheShowPage() async throws {
        BingeHTTP.configure([
            "POST /api/v1/binge/episodes/11/skip": .init(status: 502, body: #"{"code":"curator_unreachable","message":"down"}"#, held: true),
        ])
        let page = model(1)
        let other = model(2)
        let api = self.api()
        let app = AppModel(startServices: false, makeAPI: { _ in api })
        defer { app.discovery.stop() }
        let card = UpNextModel(target: UpNextTarget(item: Item(id: 11, kind: "episode", title: "Episode"), showId: 1,
                                                    context: nil, playable: false),
                               autoplay: false, viewer: BingeViewer(id: 1))
        let skip = Task { await card.skip(app) }
        try await BingeHTTP.waitForHeldRequest()
        skip.cancel()
        BingeHTTP.release()
        _ = await skip.value
        XCTAssertEqual(page.notice?.text, BingeCopy.text("err.curator_unreachable"),
                       "the refusal is said where the person now is, not dropped with the card")
        XCTAssertEqual(page.notice?.isError, true)
        XCTAssertNil(other.notice, "a page for another show hears nothing")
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

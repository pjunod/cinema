import Foundation
import XCTest
@testable import plurx

private final class ReceiptHTTPFixture: @unchecked Sendable {
    enum Reply { case ok(Int, String?); case ingress([String]); case failure(URLError); case redirect(String) }
    private let lock = NSLock()
    private var replies: [(URLRequest) -> Reply] = []
    private var requests: [URLRequest] = []
    private var auth = ReadAfterHTTP.Authorization(origin: "https://a.test", token: "fixture-a", generation: 1)
    func authorization() -> ReadAfterHTTP.Authorization { lock.lock(); defer { lock.unlock() }; return auth }
    func changeAccount() { lock.lock(); auth = .init(origin: "https://a.test", token: "fixture-new", generation: 2); lock.unlock() }
    func enqueue(_ reply: Reply) { enqueue { _ in reply } }
    func enqueue(_ reply: @escaping (URLRequest) -> Reply) { lock.lock(); replies.append(reply); lock.unlock() }
    func answer(_ request: URLRequest) -> Reply {
        lock.lock(); requests.append(request)
        let next = replies.isEmpty ? nil : replies.removeFirst(); lock.unlock()
        return next?(request) ?? .failure(URLError(.badServerResponse))
    }
    var captured: [URLRequest] { lock.lock(); defer { lock.unlock() }; return requests }
}

private final class ReceiptHTTPProtocol: URLProtocol {
    static var fixture: ReceiptHTTPFixture?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        guard let fixture = Self.fixture else { client?.urlProtocol(self, didFailWithError: URLError(.cancelled)); return }
        switch fixture.answer(request) {
        case .ingress(let peers):
            let response = HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: try! JSONSerialization.data(withJSONObject: ["node_urls": peers]))
            client?.urlProtocolDidFinishLoading(self)
        case .ok(let status, let index):
            var headers = ["Content-Type": "application/json"]
            if let index { headers["X-Plurx-Commit-Index"] = index }
            let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: "HTTP/1.1", headerFields: headers)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            if status != 204 { client?.urlProtocol(self, didLoad: Data("{}".utf8)) }
            client?.urlProtocolDidFinishLoading(self)
        case .failure(let error): client?.urlProtocol(self, didFailWithError: error)
        case .redirect(let location):
            let response = HTTPURLResponse(url: request.url!, statusCode: 302, httpVersion: "HTTP/1.1", headerFields: ["Location": location])!
            var redirected = request; redirected.url = URL(string: location); redirected.httpMethod = "GET"
            client?.urlProtocol(self, wasRedirectedTo: redirected, redirectResponse: response)
        }
    }
    override func stopLoading() {}
}

/// Synthetic HTTP through the production receipt adapter, not a live server,
/// shipped API qualification, or a device/network-cost measurement.
final class ReadAfterHTTPTests: XCTestCase {
    private var fixture: ReceiptHTTPFixture!
    private var transport: ReadAfterHTTP!
    private var session: URLSession!
    override func setUp() {
        fixture = ReceiptHTTPFixture(); ReceiptHTTPProtocol.fixture = fixture
        transport = ReadAfterHTTP(authorization: { [fixture = fixture!] in fixture.authorization() })
        let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [ReceiptHTTPProtocol.self]
        session = URLSession(configuration: config)
    }
    override func tearDown() { session.invalidateAndCancel(); ReceiptHTTPProtocol.fixture = nil }
    private func request(_ path: String, method: String = "GET", bearer: String = "fixture-a") -> URLRequest {
        var request = URLRequest(url: URL(string: path.hasPrefix("https:") ? path : "https://a.test/api/v1/" + path)!)
        request.httpMethod = method
        request.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization")
        ReadAfterHTTP.bind(fixture.authorization(), to: &request)
        return request
    }
    private func establish() async throws {
        fixture.enqueue(.ok(204, "18446744073709551615"))
        let (_, response) = try await transport.data(for: request("items/7/progress", method: "POST"), using: session)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 204)
    }

    func testNoContentWriteEchoesExactFloorAndAbsentWriteClearsIt() async throws {
        try await establish()
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertEqual(fixture.captured[1].value(forHTTPHeaderField: "X-Plurx-Read-After"), "18446744073709551615")
        XCTAssertEqual(fixture.captured[1].value(forHTTPHeaderField: "Authorization"), "Bearer fixture-a")
        fixture.enqueue(.ok(204, nil)); _ = try await transport.data(for: request("publication/s1", method: "DELETE"), using: session)
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("items/7"), using: session)
        XCTAssertNil(fixture.captured[3].value(forHTTPHeaderField: "X-Plurx-Read-After"))
    }

    func testOriginalTransportErrorsSurviveAndOnlyWritesRetireTheFloor() async throws {
        try await establish()
        fixture.enqueue(.failure(URLError(.cancelled)))
        do { _ = try await transport.data(for: request("libraries"), using: session); XCTFail("expected read cancellation") }
        catch { XCTAssertEqual((error as? URLError)?.code, .cancelled) }
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertEqual(fixture.captured[2].value(forHTTPHeaderField: "X-Plurx-Read-After"), "18446744073709551615")
        fixture.enqueue(.failure(URLError(.timedOut)))
        do { _ = try await transport.data(for: request("items/7/progress", method: "POST"), using: session); XCTFail("expected write failure") }
        catch { XCTAssertEqual((error as? URLError)?.code, .timedOut) }
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertNil(fixture.captured[4].value(forHTTPHeaderField: "X-Plurx-Read-After"))
    }

    func testPublicForeignAndCapturedProfileRequestsNeverBorrowReceipts() async throws {
        try await establish()
        for candidate in [request("server"), request("server/"), request("%73erver"),
                          request("https://b.test/api/v1/libraries"), request("libraries", bearer: "captured-profile")] {
            fixture.enqueue(.ok(200, "7"))
            var supplied = candidate; supplied.setValue("999", forHTTPHeaderField: "X-Plurx-Read-After")
            _ = try await transport.data(for: supplied, using: session)
            XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"))
            XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "Authorization"), candidate.value(forHTTPHeaderField: "Authorization"))
        }
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "18446744073709551615")
    }

    func testChangedAuthRejectsInFlightReceiptBeforeTheNextRequest() async throws {
        try await establish()
        fixture.enqueue { [fixture = fixture!] _ in fixture.changeAccount(); return .ok(200, "99") }
        _ = try await transport.data(for: request("libraries"), using: session)
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries", bearer: "fixture-new"), using: session)
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"))
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "Authorization"), "Bearer fixture-new")
    }

    func testRedirectNeverForwardsOrLearnsTheAccountFloor() async throws {
        try await establish()
        fixture.enqueue(.redirect("https://b.test/api/v1/libraries")); fixture.enqueue(.ok(200, "19"))
        _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertEqual(fixture.captured.count, 3)
        XCTAssertNil(fixture.captured[2].value(forHTTPHeaderField: "X-Plurx-Read-After"))
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "18446744073709551615")
        fixture.enqueue(.redirect("https://b.test/api/v1/libraries")); fixture.enqueue(.ok(200, "19"))
        _ = try await transport.data(for: request("items/7/progress", method: "POST"), using: session)
        fixture.enqueue(.ok(200, nil)); _ = try await transport.data(for: request("libraries"), using: session)
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"))
    }

    func testActualSessionBridgeSharesTheFloorAndFencesChangedCredentials() async throws {
        let saved = Session.shared.credentials
        defer { Session.shared.setCredentials(origin: saved.origin, token: saved.token) }
        Session.shared.setCredentials(origin: "https://a.test", token: "fixture-a")
        var write = request("items/7/progress", method: "POST")
        Session.shared.authorize(&write)
        fixture.enqueue(.ok(204, "18446744073709551615"))
        _ = try await ReadAfterHTTP.shared.data(for: write, using: session)
        var read = request("libraries"); Session.shared.authorize(&read)
        fixture.enqueue(.ok(200, nil)); _ = try await ReadAfterHTTP.shared.data(for: read, using: session)
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "18446744073709551615")
        Session.shared.setCredentials(origin: "https://a.test", token: "fixture-new")
        fixture.enqueue(.ok(200, "99")); _ = try await ReadAfterHTTP.shared.data(for: read, using: session)
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "captured old bearer must not borrow the new profile floor")
        var fresh = request("libraries"); Session.shared.authorize(&fresh)
        fixture.enqueue(.ok(200, nil)); _ = try await ReadAfterHTTP.shared.data(for: fresh, using: session)
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"))
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "Authorization"), "Bearer fixture-new")
    }

    func testAuthorizationTimeGenerationFencesReusedBearerAndOpaqueLogout() async throws {
        let saved = Session.shared.credentials
        defer { Session.shared.setCredentials(origin: saved.origin, token: saved.token) }
        Session.shared.setCredentials(origin: "https://a.test", token: "fixture-a")
        var old = request("libraries"); Session.shared.authorize(&old)
        Session.shared.setCredentials(origin: "https://a.test", token: nil)
        Session.shared.setCredentials(origin: "https://a.test", token: "fixture-a")
        var write = request("items/7/progress", method: "POST"); Session.shared.authorize(&write)
        fixture.enqueue(.ok(204, "33")); _ = try await ReadAfterHTTP.shared.data(for: write, using: session)
        fixture.enqueue(.ok(200, "99")); _ = try await ReadAfterHTTP.shared.data(for: old, using: session)
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "same bearer text must not relabel an old generation")
        // Explicit captured logout bypasses Session.authorize on purpose.
        fixture.enqueue(.ok(204, "77"))
        var logout = URLRequest(url: URL(string: "https://a.test/api/v1/auth/logout")!)
        logout.httpMethod = "POST"; logout.setValue("Bearer fixture-a", forHTTPHeaderField: "Authorization")
        _ = try await ReadAfterHTTP.shared.data(for: logout, using: session)
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"))
        var fresh = request("libraries"); Session.shared.authorize(&fresh)
        fixture.enqueue(.ok(200, nil)); _ = try await ReadAfterHTTP.shared.data(for: fresh, using: session)
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "33", "old/unbound replies must not become the current floor")
    }

    func testAuthenticatedIngressSharesReceiptAcrossVotersAndUnknownPeerWriteClearsIt() async throws {
        let saved = Session.shared.credentials
        defer { Session.shared.setCredentials(origin: saved.origin, token: saved.token) }
        Session.shared.setCredentials(origin: "https://a.test", token: "fixture-cohort")
        func send(_ path: String, method: String = "GET") async throws -> Data {
            var req = request(path, method: method); Session.shared.authorize(&req)
            return try await ReadAfterHTTP.shared.data(for: req, using: session).0
        }
        fixture.enqueue(.ingress(["https://b.test:443", "http://downgrade.test", "https://bad.test/path"]))
        let body = try await send("cluster/ingress")
        XCTAssertTrue(String(decoding: body, as: UTF8.self).contains("node_urls"), "body remains available to the API decoder")
        XCTAssertEqual(Session.shared.readAfterAuthorization.peers, ["https://b.test"])
        // Being listed is not proof: the bearer needs the node's own answer.
        Session.shared.configureCluster(id: "cluster-a")
        defer { Session.shared.configureCluster(id: nil) }
        XCTAssertTrue(Session.shared.recordProof("https://b.test", instanceId: "cluster-a", clusterId: "cluster-a"))
        fixture.enqueue(.ok(204, "41")); _ = try await send("https://b.test/api/v1/items/7/progress", method: "POST")
        fixture.enqueue(.ok(200, nil)); _ = try await send("libraries")
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "41")
        fixture.enqueue(.ok(204, "42")); _ = try await send("items/7/progress", method: "POST")
        fixture.enqueue(.ok(200, nil)); _ = try await send("https://b.test/api/v1/libraries")
        XCTAssertEqual(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"), "42")
        fixture.enqueue(.ok(204, nil)); _ = try await send("https://b.test/api/v1/items/7/progress", method: "POST")
        fixture.enqueue(.ok(200, nil)); _ = try await send("libraries")
        XCTAssertNil(fixture.captured.last?.value(forHTTPHeaderField: "X-Plurx-Read-After"))
    }

    func testLateIngressCannotAdmitPeersIntoTheNextAuthorizationGeneration() async throws {
        let saved = Session.shared.credentials
        defer { Session.shared.setCredentials(origin: saved.origin, token: saved.token) }
        Session.shared.setCredentials(origin: "https://a.test", token: "fixture-cohort")
        var req = request("cluster/ingress"); Session.shared.authorize(&req)
        fixture.enqueue { _ in
            Session.shared.setCredentials(origin: "https://a.test", token: nil)
            Session.shared.setCredentials(origin: "https://a.test", token: "fixture-cohort")
            return .ingress(["https://b.test"])
        }
        _ = try await ReadAfterHTTP.shared.data(for: req, using: session)
        XCTAssertEqual(Session.shared.readAfterAuthorization.peers, [])
        // The older media registry is deliberately not receipt authority.
        Session.shared.configureNodeOrigins(["https://b.test"], primary: "https://a.test")
        XCTAssertEqual(Session.shared.readAfterAuthorization.peers, [])
    }

    private func properties(of request: URLRequest) -> [String: Any] {
        // The only request property the app sets.
        let key = "tv.plurx.read-after.authorization"
        return URLProtocol.property(forKey: key, in: request).map { [key: $0] } ?? [:]
    }

    func testABoundRequestCarriesAPropertyListValueWithoutTheToken() throws {
        let bound = properties(of: request("libraries"))
        XCTAssertEqual(bound.count, 1)
        XCTAssertTrue(PropertyListSerialization.propertyList(bound, isValidFor: .binary), "CFNetwork prints a property it cannot store")
        let stored = try PropertyListSerialization.data(fromPropertyList: bound, format: .xml, options: 0)
        for text in [String(decoding: stored, as: UTF8.self), String(describing: bound), String(reflecting: bound)] {
            XCTAssertFalse(text.contains("fixture-a"), "the token must not be readable from request properties")
            XCTAssertFalse(text.contains("a.test"))
        }
    }

    func testABindingKeepsTheAuthorizationOfItsOwnMoment() {
        let old = request("libraries"), before = fixture.authorization()
        fixture.changeAccount()
        let new = request("libraries", bearer: "fixture-new")
        XCTAssertEqual(ReadAfterHTTP.captured(by: old), before)
        XCTAssertEqual(ReadAfterHTTP.captured(by: new), fixture.authorization())
        var copy = old; copy.url = URL(string: "https://b.test/api/v1/libraries")
        XCTAssertEqual(ReadAfterHTTP.captured(by: copy), before, "a copied or redirected request keeps its binding")
        XCTAssertNil(ReadAfterHTTP.captured(by: URLRequest(url: old.url!)))
    }

    func testTheAuthorizationTableIsSharedPerSignInAndBounded() {
        let table = ReadAfterHTTP.AuthorizationTable(limit: 3)
        func auth(_ generation: UInt64, peers: [String] = []) -> ReadAfterHTTP.Authorization {
            .init(origin: "https://a.test", token: "fixture-a", generation: generation, peers: peers)
        }
        let first = table.identifier(for: auth(1))
        for _ in 0..<100 { XCTAssertEqual(table.identifier(for: auth(1)), first) }
        XCTAssertEqual(table.count, 1)
        let peered = table.identifier(for: auth(1, peers: ["https://b.test"]))
        XCTAssertNotEqual(peered, first, "different peers are a different authorization")
        _ = table.identifier(for: auth(2))
        XCTAssertEqual(table.authorization(for: first), auth(1))
        _ = table.identifier(for: auth(3))
        XCTAssertEqual(table.count, 3)
        XCTAssertNil(table.authorization(for: peered), "the least recently used entry goes first")
        XCTAssertEqual(table.authorization(for: first), auth(1))
    }

    func testPrintingAnAuthorizationNeverShowsItsToken() {
        let auth = fixture.authorization()
        var dumped = ""; dump(auth, to: &dumped)
        for text in [String(describing: auth), String(reflecting: auth), "\(Optional(auth) as Any)", "\([auth])", dumped] {
            XCTAssertFalse(text.contains("fixture-a"), text)
            XCTAssertTrue(text.contains("<redacted>"), text)
        }
    }
}

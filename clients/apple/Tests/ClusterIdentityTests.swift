import Foundation
import XCTest
@testable import plurx

#if DEBUG
/// Answers per host, so each node of a cluster can be up, down or someone else.
private final class ClusterHTTP: URLProtocol {
    static let lock = NSLock()
    private static var answers: [String: (Int, String)] = [:]
    private static var down: [String: URLError.Code] = [:]
    private static var seen: [URLRequest] = []
    private static var run = ""

    /// Starts a test and returns the only kind of session it answers. A model
    /// of an earlier test may still be asking, and is neither answered nor counted.
    static func reset() -> URLSessionConfiguration {
        let run = UUID().uuidString
        lock.withLock { answers = [:]; down = [:]; seen = []; Self.run = run }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ClusterHTTP.self]
        configuration.httpAdditionalHeaders = ["X-Test-Run": run]
        return configuration
    }
    static func answer(_ host: String, _ path: String, _ body: String, status: Int = 200) {
        lock.withLock { answers[host + " " + path] = (status, body) }
    }
    static func take(down host: String, _ code: URLError.Code = .cannotConnectToHost) { lock.withLock { down[host] = code } }
    static func bringUp(_ host: String) { lock.withLock { down[host] = nil } }
    static func forgetRequests() { lock.withLock { seen = [] } }
    static func requests(_ host: String? = nil, _ path: String? = nil) -> [URLRequest] {
        lock.withLock { seen }.filter { (host == nil || $0.url?.host == host) && (path == nil || $0.url?.path == path) }
    }
    static func tokenHosts() -> Set<String> {
        Set(requests().filter { $0.value(forHTTPHeaderField: "Authorization") != nil }.compactMap { $0.url?.host })
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}
    override func startLoading() {
        let host = request.url?.host ?? "", path = request.url?.path ?? ""
        let (failure, answer) = Self.lock.withLock { () -> (URLError.Code?, (Int, String)) in
            guard request.value(forHTTPHeaderField: "X-Test-Run") == Self.run else { return (.cancelled, (0, "")) }
            Self.seen.append(request)
            return (Self.down[host], Self.answers[host + " " + path] ?? (200, "{}"))
        }
        if let failure {
            client?.urlProtocol(self, didFailWithError: URLError(failure))
            return
        }
        let response = HTTPURLResponse(url: request.url!, statusCode: answer.0, httpVersion: "HTTP/1.1",
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(answer.1.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

@MainActor
final class ClusterIdentityTests: XCTestCase {
    private final class Vault: TokenStoring {
        var value: String?
        func read() -> String? { value }
        func write(_ token: String) -> Bool { value = token; return true }
        func clear() { value = nil }
    }
    private let a = "https://media1.lan:32443", b = "https://media2.lan:32443", c = "https://media3.lan:32443"
    private var suite = "", prior: (origin: String, token: String?) = ("", nil)
    private var defaults: UserDefaults!
    private var vault: Vault!
    private var settings: SettingsStore!
    private var transport: URLSession!

    override func setUp() async throws {
        transport = URLSession(configuration: ClusterHTTP.reset())
        suite = "plurx-cluster-\(UUID().uuidString)"
        defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        vault = Vault()
        settings = SettingsStore(defaults: defaults, tokenVault: vault, persistentDomainName: suite)
        prior = Session.shared.credentials
        for node in [a, b, c] { cluster(node) }
    }

    override func tearDown() async throws {
        Session.shared.configureCluster(id: nil)
        Session.shared.configureNodeOrigins([], primary: prior.origin)
        Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        // Not invalidated: a model may still be refreshing its node list, and
        // a task made in an invalidated session raises.
        defaults.removePersistentDomain(forName: suite)
    }

    private func host(_ origin: String) -> String { URL(string: origin)!.host! }

    /// One healthy node. The ingress list starts with the node that answers.
    private func cluster(_ origin: String, id: String = "cluster-a", name serverName: String = "Living Room", presents: Bool = false) {
        let nodes = [origin] + [a, b, c].filter { $0 != origin }
        let labels = [a: "lab1", b: "lab2", c: "lab3"]
        let entries = nodes.map { #"{"url":"\#($0)","label":"\#(labels[$0] ?? "x")"}"# }.joined(separator: ",")
        let name = host(origin)
        ClusterHTTP.answer(name, "/api/v1/server", #"{"instance_id":"\#(id)","name":"\#(serverName)","present_nodes":\#(presents)}"#)
        ClusterHTTP.answer(name, "/api/v1/me", #"{"id":1,"username":"viewer"}"#)
        ClusterHTTP.answer(name, "/api/v1/libraries", "[]")
        ClusterHTTP.answer(name, "/api/v1/auth/login", #"{"token":"bearer","user":{"id":1,"username":"viewer"}}"#)
        ClusterHTTP.answer(name, "/api/v1/cluster/ingress",
            #"{"node_urls":[\#(nodes.map { "\"\($0)\"" }.joined(separator: ","))],"nodes":[\#(entries)]}"#)
    }

    private func save(origin: String, nodes: [String] = []) {
        settings.setServer(origin: origin, instanceId: "cluster-a", token: "bearer")
        settings.userId = 1
        settings.clusterNodes = nodes.map { ClusterNode(url: $0, label: "") }
    }

    private func makeModel(found: [DiscoveredServer] = [], addresses: [String: String] = [:]) -> AppModel {
        let transport = transport!
        return AppModel(startServices: false, settings: settings, makeAPI: { origin in
            var api = PlurxAPI(origin: origin); api.testTransport = transport; return api
        }, findSavedServers: { found }, resolveServer: { server in
            guard let address = addresses[server.name] else { throw ServerDiscoveryError.resolutionFailed }
            return address
        })
    }

    private func signedIn() async -> AppModel {
        save(origin: a, nodes: [a, b, c])
        let model = makeModel()
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        XCTAssertEqual(model.origin, a)
        await forgetSignInRequests()
        return model
    }

    /// Home asks for `home/rows` beside its load and does not wait for it, so
    /// sign-in returns before that request is made. Forgotten too early, it is
    /// counted against the test's own request.
    private func forgetSignInRequests(line: UInt = #line) async {
        let deadline = ContinuousClock.now + .seconds(30)
        while ClusterHTTP.requests(nil, "/api/v1/home/rows").isEmpty, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(2))
        }
        XCTAssertFalse(ClusterHTTP.requests(nil, "/api/v1/home/rows").isEmpty, "Home never asked for its rows", line: line)
        ClusterHTTP.forgetRequests()
    }

    private func service(_ name: String, id: String?) -> DiscoveredServer {
        DiscoveredServer(name: name, txt: (id.map { ["id": $0] } ?? [:]).merging(["name": name]) { $1 })
    }

    private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: Data(json.utf8))
    }

    // MARK: Discovery

    func testServicesOfOneClusterAreOneRow() {
        let rows = DiscoveredCluster.group([
            service("lab1 · 10.42.0.1", id: "Cluster-A"), service("Other", id: "cluster-b"),
            service("lab2 · 10.42.0.2", id: "cluster-a"), service("Old one", id: nil),
            service("Old two", id: nil), service("Blank", id: "  "),
        ])
        XCTAssertEqual(rows.map(\.clusterId), ["cluster-a", "cluster-b", nil, nil, nil])
        XCTAssertEqual(rows.map(\.nodes.count), [2, 1, 1, 1, 1])
        XCTAssertEqual(rows[0].fallbackTitle, "lab1", "a row for a cluster carries no node address")
        XCTAssertEqual(rows[2].fallbackTitle, "Old one")
        XCTAssertEqual(DiscoveredServer.withoutAddress("Den · Upstairs"), "Den · Upstairs")
    }

    /// A model outlives its test while it refreshes its node list.
    func testARequestLeftByAnEarlierTestIsNotCounted() async throws {
        let earlier = transport!
        try await setUp()
        var late = URLRequest(url: URL(string: a + "/api/v1/cluster/ingress")!)
        late.setValue("Bearer bearer", forHTTPHeaderField: "Authorization")
        _ = try? await earlier.data(for: late)
        XCTAssertTrue(ClusterHTTP.requests().isEmpty)
        _ = try await transport.data(for: late)
        XCTAssertEqual(ClusterHTTP.tokenHosts(), [host(a)])
    }

    func testARowIsTitledByTheServerAndShowsNodesOnlyWhenItPresentsThem() async throws {
        for presents in [false, true] {
            cluster(b, presents: presents)
            ClusterHTTP.take(down: host(a))
            let model = makeModel(addresses: ["lab1": a, "lab2": b])
            let row = try XCTUnwrap(DiscoveredCluster.group([
                service("lab1", id: "cluster-a"), service("lab2", id: "cluster-a")]).first)
            await model.describe(row)
            XCTAssertEqual(model.discovery.title(of: row), "Living Room")
            XCTAssertEqual(model.discovery.presentsNodes(row), presents)
        }
        XCTAssertTrue(ClusterHTTP.tokenHosts().isEmpty)
    }

    /// Every server nobody named reports "plurx", so that answer must not
    /// replace the hostname each one announces, before or after it is chosen.
    func testServersOnTheDefaultNameAreListedByHostname() async throws {
        for reported in ["plurx", " PLURX ", ""] {
            cluster(a, name: reported); cluster(b, id: "cluster-b", name: reported)
            let model = makeModel(addresses: ["lab1 · 10.42.0.1": a, "lab2 · 10.42.0.2": b])
            let rows = DiscoveredCluster.group([
                service("lab1 · 10.42.0.1", id: "cluster-a"), service("lab2 · 10.42.0.2", id: "cluster-b")])
            for row in rows { await model.describe(row) }
            XCTAssertEqual(model.discovery.facts.count, 2, "both servers answered")
            XCTAssertEqual(rows.map { model.discovery.title(of: $0) }, ["lab1", "lab2"])
            await model.connect(to: rows[1])
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertEqual(model.serverName, "lab2", "the login screen names the row that was chosen")
            await model.connect(a)
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertNil(model.serverName, "a typed address is shown as it is")
        }
        let nameless = DiscoveredCluster.group([service("plurx · 10.42.0.3", id: "cluster-c")])
        XCTAssertEqual(nameless[0].fallbackTitle, "plurx · 10.42.0.3", "only the address tells it apart")
    }

    func testConnectingToARowTriesItsNodesAndSkipsAnotherServer() async throws {
        ClusterHTTP.take(down: host(a))
        cluster(b, id: "someone-else")
        let model = makeModel(addresses: ["lab1": a, "lab2": b, "lab3": c])
        let row = try XCTUnwrap(DiscoveredCluster.group(["lab1", "lab2", "lab3"].map { service($0, id: "cluster-a") }).first)
        await model.connect(to: row)
        XCTAssertEqual(model.phase, .needLogin)
        XCTAssertEqual(model.origin, c)
        XCTAssertEqual(settings.instanceId, "cluster-a")
        XCTAssertNil(settings.pinnedNode)
        XCTAssertNil(model.authError)
        XCTAssertFalse(model.busy)
    }

    func testChoosingANodePinsOnlyWhileNodesArePresentedAndTheRowUnpins() async throws {
        let nodes = ["lab1", "lab2"].map { service($0, id: "cluster-a") }
        let row = try XCTUnwrap(DiscoveredCluster.group(nodes).first)
        let model = makeModel(addresses: ["lab1": a, "lab2": b])
        await model.connect(to: row, node: nodes[1])
        XCTAssertEqual(model.origin, b)
        XCTAssertNil(settings.pinnedNode, "a server that hides its nodes cannot be pinned to one")
        cluster(a, presents: true); cluster(b, presents: true)
        await model.connect(to: row, node: nodes[1])
        XCTAssertEqual(settings.pinnedNode, ClusterNode(url: b, label: "lab2"))
        await model.connect(to: row)
        XCTAssertNil(settings.pinnedNode)
        XCTAssertEqual(settings.instanceId, "cluster-a")
    }

    // MARK: Wire and storage

    func testIngressDecodesWithAndWithoutLabels() throws {
        let labelled = try decode(ClusterIngress.self, """
        {"node_urls":["\(a)","\(b)"],"nodes":[{"url":"\(a)/","label":"lab1"},{"url":"\(b)","label":""}]}
        """)
        XCTAssertEqual(labelled.members, [ClusterNode(url: a, label: "lab1"), ClusterNode(url: b, label: "media2.lan")])
        let older = try decode(ClusterIngress.self, #"{"node_urls":["\#(a)","ftp://bad.lan","\#(a)"]}"#)
        XCTAssertEqual(older.members, [ClusterNode(url: a, label: "media1.lan")])
        XCTAssertEqual(try decode(ClusterIngress.self, #"{"node_urls":[],"nodes":[]}"#).members, [])
        let many = (1...12).map { "\"http://10.42.0.\($0):32400\"" }.joined(separator: ",")
        XCTAssertEqual(try decode(ClusterIngress.self, #"{"node_urls":[\#(many)]}"#).members.count, 8)
    }

    func testServerInfoDecodesWithAndWithoutPresentNodes() throws {
        let new = try decode(ServerInfo.self, #"{"instance_id":"cluster-a","node_id":"n1","present_nodes":true}"#)
        XCTAssertEqual(new.presentNodes, true)
        XCTAssertEqual(new.nodeId, "n1")
        XCTAssertNil(try decode(ServerInfo.self, #"{"instance_id":"cluster-a"}"#).presentNodes)
    }

    func testSavedServerRoundTripAndOldRecord() {
        // What an earlier build wrote: three facts and nothing else.
        defaults.set(a, forKey: "plurx.origin")
        defaults.set("cluster-a", forKey: "plurx.instanceId")
        vault.value = "bearer"
        XCTAssertEqual(settings.origin, a)
        XCTAssertEqual(settings.token, "bearer")
        XCTAssertEqual(settings.identityOrigin, a)
        XCTAssertEqual(settings.clusterNodes, [])
        XCTAssertNil(settings.pinnedNode)
        XCTAssertFalse(settings.presentNodes)

        settings.clusterNodes = [ClusterNode(url: a, label: "lab1"), ClusterNode(url: b, label: "lab2")]
        settings.pinnedNode = ClusterNode(url: b, label: "lab2")
        settings.presentNodes = true
        settings.setServer(origin: b, instanceId: "cluster-a", token: "bearer")
        let loaded = SettingsStore(defaults: defaults, tokenVault: vault, persistentDomainName: suite)
        XCTAssertEqual(loaded.origin, b)
        XCTAssertEqual(loaded.identityOrigin, a, "another node of the same cluster is a move")
        XCTAssertEqual(loaded.clusterNodes.map(\.label), ["lab1", "lab2"])
        XCTAssertEqual(loaded.pinInForce, ClusterNode(url: b, label: "lab2"))

        settings.setServer(origin: c, instanceId: "cluster-b", token: nil)
        XCTAssertEqual(settings.identityOrigin, c)
        XCTAssertEqual(settings.clusterNodes, [])
        XCTAssertNil(settings.pinnedNode)
    }

    // MARK: Trust and candidates

    func testTheTokenGoesOnlyToTheSignedInOrVerifiedOrigin() async {
        let session = Session()
        session.setCredentials(origin: a, token: "bearer")
        session.configureCluster(id: "cluster-a", probe: { origin in
            ClusterProof(origin: origin, info: ServerInfo(instanceId: origin == self.b ? "cluster-a" : "other"))
        })
        func authorization(_ origin: String) -> String? {
            var request = URLRequest(url: URL(string: origin + "/api/v1/hubs")!)
            session.authorize(&request)
            return request.value(forHTTPHeaderField: "Authorization")
        }
        XCTAssertEqual(authorization(a), "Bearer bearer")
        XCTAssertNil(authorization(b))
        XCTAssertNil(authorization("https://images.example"))
        let good = await ClusterFailover.prove(b, session: session)
        let wrong = await ClusterFailover.prove(c, session: session)
        XCTAssertNotNil(good)
        XCTAssertNil(wrong)
        XCTAssertEqual(authorization(b), "Bearer bearer")
        XCTAssertNil(authorization(c))
        XCTAssertFalse(session.moveOrigin(from: a, to: c, generation: session.playbackAuthorization.generation))

        // Media obeys it too: the foreign node is skipped, not merely stripped.
        session.configureNodeOrigins([c, b], primary: a)
        let media = await ClusterFailover.nextMediaURL("/x", authenticated: true, session: session)
        XCTAssertEqual(media?.absoluteString, b + "/x?token=bearer")

        session.configureCluster(id: "cluster-b")
        XCTAssertNil(authorization(b), "proof for one cluster is nothing to another")
    }

    func testLaunchTriesTheLastOriginThenSavedNodesThenMatchingBonjour() async {
        save(origin: a, nodes: [a, b, "http://10.42.0.9:32400"])
        ClusterHTTP.take(down: host(a))
        cluster(b, id: "someone-else")
        let model = makeModel(found: [service("old", id: nil), service("foreign", id: "cluster-z"), service("lab3", id: "cluster-a")],
                              addresses: ["old": "https://old.lan", "foreign": "https://foreign.lan", "lab3": c])
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        XCTAssertEqual(model.origin, c)
        XCTAssertEqual(settings.origin, c)
        XCTAssertEqual(settings.identityOrigin, a)
        XCTAssertEqual(vault.value, "bearer")
        XCTAssertEqual(settings.clusterNodes.map(\.url), [c, a, b], "the fresh list is saved")
        var hosts: [String] = []
        for host in ClusterHTTP.requests(nil, "/api/v1/server").compactMap({ $0.url?.host }) where !hosts.contains(host) { hosts.append(host) }
        XCTAssertEqual(hosts, [host(a), host(b), host(c)])
        XCTAssertTrue(ClusterHTTP.requests("10.42.0.9").isEmpty, "no cleartext node stands in for an HTTPS one")
        XCTAssertFalse(ClusterHTTP.tokenHosts().contains(host(b)))
    }

    // MARK: Read failover

    func testAFailedReadMovesTheSessionAndRetriesOnce() async throws {
        let model = await signedIn()
        let generation = Session.shared.playbackAuthorization.generation
        ClusterHTTP.answer(host(b), "/api/v1/libraries", #"[{"id":7,"name":"Movies","kind":"movie"}]"#)
        ClusterHTTP.take(down: host(a))
        let api = model.requireAPI()
        let libraries = try await api.libraries()
        XCTAssertEqual(libraries.map(\.id), [7])
        XCTAssertEqual(model.origin, b)
        XCTAssertEqual(settings.origin, b)
        XCTAssertEqual(Session.shared.credentials.origin, b)
        XCTAssertEqual(Session.shared.playbackAuthorization.generation, generation, "same account, same cluster")
        XCTAssertEqual(model.identityOrigin, a)
        // Work captured at the old origin follows the session, writes included.
        ClusterHTTP.forgetRequests()
        ClusterHTTP.answer(host(b), "/api/v1/items/7/scrobble", #"{"ok":true}"#)
        _ = try await api.setWatched(itemId: 7, watched: true)
        XCTAssertEqual(ClusterHTTP.requests(nil, "/api/v1/items/7/scrobble").map { $0.url?.host }, [host(b)])
    }

    func testAMutationIsNeverReplayed() async {
        let model = await signedIn()
        ClusterHTTP.take(down: host(a), .networkConnectionLost)
        do {
            _ = try await model.requireAPI().setWatched(itemId: 7, watched: true)
            XCTFail("the write must fail")
        } catch {}
        XCTAssertEqual(ClusterHTTP.requests(nil, "/api/v1/items/7/scrobble").map { $0.url?.host }, [host(a)])
        XCTAssertEqual(model.origin, a)
    }

    func testAnHTTPAnswerIsNotANodeFailure() async {
        let model = await signedIn()
        ClusterHTTP.answer(host(a), "/api/v1/libraries", "{}", status: 503)
        do { _ = try await model.requireAPI().libraries(); XCTFail("503 is the answer") } catch {}
        XCTAssertEqual(ClusterHTTP.requests().compactMap { $0.url?.host }, [host(a)])
        XCTAssertEqual(model.origin, a)
    }

    func testTheListIsWalkedOncePerRequestAndAForeignNodeNeverGetsTheToken() async {
        let model = await signedIn()
        ClusterHTTP.take(down: host(a), .timedOut)
        cluster(b, id: "someone-else")
        ClusterHTTP.take(down: host(c))
        do { _ = try await model.requireAPI().libraries(); XCTFail("no node is left") } catch {}
        XCTAssertEqual(ClusterHTTP.requests(host(a)).count, 1)
        XCTAssertEqual(ClusterHTTP.requests(host(b)).map { $0.url?.path }, ["/api/v1/server"])
        XCTAssertEqual(ClusterHTTP.requests(host(c)).map { $0.url?.path }, ["/api/v1/server"])
        XCTAssertEqual(ClusterHTTP.tokenHosts(), [host(a)])
        XCTAssertEqual(model.origin, a)
    }

    func testReadsThatFailTogetherShareOneMove() async throws {
        let model = await signedIn()
        ClusterHTTP.take(down: host(a))
        let api = model.requireAPI()
        async let one = api.libraries()
        async let two = api.libraries()
        async let three = api.libraries()
        _ = try await (one, two, three)
        XCTAssertEqual(ClusterHTTP.requests(host(b), "/api/v1/server").count, 1)
        XCTAssertEqual(model.origin, b)
    }

    func testAnOpenStreamHoldsTheOrigin() async throws {
        let model = await signedIn()
        ClusterHTTP.take(down: host(a))
        var hold: Session.OriginHold? = Session.shared.holdOrigin()
        do { _ = try await model.requireAPI().libraries(); XCTFail("held") } catch {}
        XCTAssertEqual(model.origin, a)
        XCTAssertNotNil(hold)
        hold = nil
        _ = try await model.requireAPI().libraries()
        XCTAssertEqual(model.origin, b)
    }

    // MARK: Pinning

    func testAPinnedServerNeverFailsOverAndNamesItsNode() async {
        for node in [a, b, c] { cluster(node, presents: true) }
        save(origin: a, nodes: [a, b, c])
        settings.pinnedNode = ClusterNode(url: a, label: "old label")
        settings.presentNodes = true
        let model = makeModel(found: [service("lab2", id: "cluster-a")], addresses: ["lab2": b])
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        XCTAssertEqual(settings.pinnedNode?.label, "lab1", "the cluster's own label replaces the discovered one")
        XCTAssertNil(Session.shared.nextMediaFailoverURL("/x", authenticated: false))
        await forgetSignInRequests()
        ClusterHTTP.take(down: host(a))
        do { _ = try await model.requireAPI().libraries(); XCTFail("pinned") }
        catch { XCTAssertTrue(error.localizedDescription.contains("lab1"), error.localizedDescription) }
        XCTAssertEqual(ClusterHTTP.tokenHosts(), [host(a)])
        XCTAssertEqual(ClusterHTTP.requests().compactMap { $0.url?.host }, [host(a), host(b)],
                       "one other node is asked, publicly, whether nodes are still presented")

        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .reconnectFailed)
        XCTAssertTrue(model.authError?.contains("lab1") == true)
        XCTAssertEqual(settings.pinInForce?.url, a)
        XCTAssertEqual(ClusterHTTP.tokenHosts(), [host(a)])
        XCTAssertEqual(vault.value, "bearer")
    }

    func testAPinIsIgnoredButKeptWhileNodesAreHidden() async throws {
        save(origin: a, nodes: [a, b, c])
        settings.pinnedNode = ClusterNode(url: b, label: "lab2")
        settings.presentNodes = true
        let model = makeModel()
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        XCTAssertFalse(settings.presentNodes)
        XCTAssertEqual(settings.pinnedNode?.url, b)
        ClusterHTTP.take(down: host(b))
        _ = try await model.requireAPI().libraries()
        XCTAssertEqual(model.origin, a, "a hidden pin does not stop failover")

        // Switched back on: the stored pin applies again.
        ClusterHTTP.bringUp(host(b))
        for node in [a, b, c] { cluster(node, presents: true) }
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        XCTAssertEqual(model.origin, b)
        XCTAssertEqual(settings.pinInForce?.url, b)
    }

    private func pinned(to node: String, at origin: String? = nil) async -> AppModel {
        for node in [a, b, c] { cluster(node, presents: true) }
        save(origin: origin ?? node, nodes: [a, b, c])
        settings.pinnedNode = ClusterNode(url: node, label: "")
        settings.presentNodes = true
        let model = makeModel()
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        await forgetSignInRequests()
        return model
    }

    func testAReadLearnsFromAnotherNodeThatADeadPinNoLongerApplies() async throws {
        let model = await pinned(to: a)
        ClusterHTTP.take(down: host(a))
        cluster(b, presents: false); cluster(c, presents: false)
        _ = try await model.requireAPI().libraries()
        XCTAssertEqual(model.origin, b)
        XCTAssertFalse(settings.presentNodes)
        XCTAssertEqual(settings.pinnedNode?.url, a, "kept for when nodes are presented again")
        XCTAssertNil(Session.shared.pinnedLabel(for: a))
        XCTAssertNil(ClusterHTTP.requests(host(b)).first?.value(forHTTPHeaderField: "Authorization"))
    }

    func testALaunchLearnsFromAnotherNodeThatADeadPinNoLongerApplies() async {
        let model = await pinned(to: a)
        ClusterHTTP.take(down: host(a))
        cluster(b, id: "someone-else", presents: false)
        cluster(c, presents: false)
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .ready)
        XCTAssertEqual(model.origin, c, "another cluster's word does not count")
        XCTAssertFalse(settings.presentNodes)
        XCTAssertEqual(settings.pinnedNode?.url, a)
        XCTAssertFalse(ClusterHTTP.tokenHosts().contains(host(b)))
    }

    func testAPinMovesTheSessionAtOnceOrWhenTheStreamCloses() async throws {
        let model = await signedIn()
        Session.shared.pin(ClusterNode(url: b, label: "lab2"))
        await ClusterFailover.followPin()
        XCTAssertEqual(model.origin, b)
        XCTAssertNil(Session.shared.nextMediaFailoverURL("/x", authenticated: false), "still pinned after the move")

        var hold: Session.OriginHold? = Session.shared.holdOrigin()
        XCTAssertNotNil(hold)
        Session.shared.pin(ClusterNode(url: c, label: "lab3"))
        await ClusterFailover.followPin()
        XCTAssertEqual(model.origin, b)
        hold = nil
        for _ in 0..<200 where model.origin != c { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(model.origin, c)

        // A pinned node that is someone else never gets the session.
        cluster(a, id: "someone-else")
        Session.shared.pin(ClusterNode(url: a, label: "lab1"))
        ClusterHTTP.forgetRequests()
        await ClusterFailover.followPin()
        XCTAssertEqual(model.origin, c)
        XCTAssertFalse(ClusterHTTP.tokenHosts().contains(host(a)))
    }

    // MARK: The recovery screen while the search runs

    /// Holds the network search open until the test lets it finish.
    private final class SearchGate: @unchecked Sendable {
        private let lock = NSLock()
        private var waiting: CheckedContinuation<Void, Never>?
        var reached: Bool { lock.withLock { waiting != nil } }
        func wait() async { await withCheckedContinuation { held in lock.withLock { waiting = held } } }
        func open() { lock.withLock { let held = waiting; waiting = nil; return held }?.resume() }
    }

    /// The saved node says who it is and then fails the signed-in request, so
    /// the bearer is on the session when the recovery screen goes up. A report
    /// opened from that screen is retired by any authorization change, so the
    /// search ending with nothing found must not be one.
    func testASearchThatFindsNothingChangesNoAuthorizationUnderTheRecoveryScreen() async throws {
        save(origin: a)
        ClusterHTTP.answer(host(a), "/api/v1/me", "{}", status: 503)
        let gate = SearchGate(), transport = transport!
        let model = AppModel(startServices: false, settings: settings, makeAPI: { origin in
            var api = PlurxAPI(origin: origin); api.testTransport = transport; return api
        }, findSavedServers: { await gate.wait(); return [] },
           resolveServer: { _ in throw ServerDiscoveryError.resolutionFailed })
        let attempt = Task { await model.retrySavedSession() }
        for _ in 0..<500 where !gate.reached { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(gate.reached)
        XCTAssertEqual(model.phase, .reconnectFailed, "the recovery controls are up while it searches")
        XCTAssertEqual(ClusterHTTP.tokenHosts(), [host(a)], "the bearer had been attached")
        let shown = Session.shared.playbackAuthorization
        XCTAssertNil(shown.token)
        gate.open()
        await attempt.value
        XCTAssertEqual(model.phase, .reconnectFailed)
        XCTAssertTrue(model.authError?.contains("I also searched") == true)
        let settled = Session.shared.playbackAuthorization
        XCTAssertEqual(settled.generation, shown.generation, "nothing the viewer opened meanwhile is retired")
        XCTAssertEqual(settled.origin, a)
        XCTAssertNil(settled.token)
        XCTAssertEqual(vault.value, "bearer", "the sign-in is still saved")
    }

    // MARK: Addresses that were only announced

    func testAnHTTPSServerIsNeverRecoveredOverHTTP() async {
        save(origin: a, nodes: [a])
        ClusterHTTP.take(down: host(a))
        let rogue = "http://10.42.0.66:32400"
        cluster(rogue)
        let model = makeModel(found: [service("lab1", id: "cluster-a")], addresses: ["lab1": rogue])
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .reconnectFailed)
        XCTAssertFalse(ClusterHTTP.requests("10.42.0.66", "/api/v1/server").isEmpty, "it answered with the right id")
        XCTAssertFalse(ClusterHTTP.tokenHosts().contains("10.42.0.66"))
        XCTAssertEqual(settings.origin, a)
        XCTAssertEqual(vault.value, "bearer")
    }

    func testOnlyAChosenHostMayEnrolACertificate() async throws {
        let listed = "https://listed-\(UUID().uuidString.lowercased()).lan", other = "https://other-\(UUID().uuidString.lowercased()).lan"
        cluster(listed); cluster(other, id: "someone-else")
        let model = makeModel(found: [service("other", id: "cluster-a")], addresses: ["listed": listed, "other": other])
        let row = try XCTUnwrap(DiscoveredCluster.group([service("other", id: "cluster-a"), service("listed", id: "cluster-a")]).first)
        await model.describe(row)
        XCTAssertEqual(model.discovery.title(of: row), "Living Room")
        XCTAssertFalse(ServerTrust.shared.allowsFirstUse(origin: listed), "showing the picker chooses nothing")
        await model.connect(to: row)
        XCTAssertEqual(model.origin, listed)
        XCTAssertTrue(ServerTrust.shared.allowsFirstUse(origin: listed))
        XCTAssertFalse(ServerTrust.shared.allowsFirstUse(origin: other), "asked, answered wrongly, not chosen")

        save(origin: a)
        ClusterHTTP.take(down: host(a))
        await model.retrySavedSession()
        XCTAssertEqual(model.phase, .reconnectFailed)
        XCTAssertFalse(ServerTrust.shared.allowsFirstUse(origin: other), "nor during recovery")
    }

    func testAddressesHeldForAClusterGoBeforeAnnouncedOnes() async throws {
        let model = await signedIn()
        model.changeServer()
        XCTAssertEqual(settings.clusterNodes, [])
        let rogue = "https://aaa.lan"
        cluster(rogue)
        ClusterHTTP.forgetRequests()
        ClusterHTTP.take(down: host(a))
        let row = try XCTUnwrap(DiscoveredCluster.group([service("aaa", id: "cluster-a"), service("lab2", id: "cluster-a")]).first)
        let resolving = makeModel(addresses: ["aaa": rogue, "lab2": b])
        await model.connect(to: row)
        XCTAssertEqual(model.phase, .needLogin)
        XCTAssertEqual(model.origin, b)
        XCTAssertTrue(ClusterHTTP.requests("aaa.lan").isEmpty)
        XCTAssertFalse(model.busy)
        // A model that never held an address has only the announcements.
        settings.clearServer()
        await resolving.connect(to: row)
        XCTAssertEqual(resolving.origin, rogue)
        model.discovery.stop()
    }

    func testANewcomerNeverSortsAheadOfANodeSeenEarlier() {
        let first = service("lab2", id: "cluster-a"), second = service("lab3", id: "cluster-a")
        let rogue = service("aaa", id: "cluster-a")
        let row = DiscoveredCluster.group([rogue, first, second], arrival: [first.id, second.id, rogue.id])
        XCTAssertEqual(row.first?.nodes.map(\.name), ["lab2", "lab3", "aaa"])
    }

    // MARK: Nobody answers

    func testReadsAfterAFruitlessWalkDoNotRepeatIt() async throws {
        let model = await signedIn()
        let prior = Session.shared.fruitlessWalkMemory
        defer { Session.shared.fruitlessWalkMemory = prior }
        let api = model.requireAPI()
        func fails() async { do { _ = try await api.libraries(); XCTFail("nobody is up") } catch {} }
        for node in [a, b, c] { ClusterHTTP.take(down: host(node)) }
        await fails()
        XCTAssertEqual(ClusterHTTP.requests(nil, "/api/v1/server").compactMap { $0.url?.host }, [host(b), host(c)])
        ClusterHTTP.forgetRequests()
        await fails()
        XCTAssertEqual(ClusterHTTP.requests().compactMap { $0.url?.path }, ["/api/v1/server"], "one short probe of its own node")
        XCTAssertEqual(ClusterHTTP.requests().compactMap { $0.url?.host }, [host(a)])

        // Its own node is back: noticed at once, and the memory is gone.
        ClusterHTTP.bringUp(host(a))
        _ = try await api.libraries()
        XCTAssertFalse(Session.shared.walkWasFruitless(from: a, generation: Session.shared.playbackAuthorization.generation))

        // A reconnect forgets it as well, and so does time.
        ClusterHTTP.take(down: host(a))
        await fails()
        let generation = Session.shared.playbackAuthorization.generation
        XCTAssertTrue(Session.shared.walkWasFruitless(from: a, generation: generation))
        Session.shared.setCredentials(origin: a, token: "bearer")
        XCTAssertFalse(Session.shared.walkWasFruitless(from: a, generation: generation))
        Session.shared.fruitlessWalkMemory = .zero
        await fails()
        ClusterHTTP.bringUp(host(b))
        _ = try await api.libraries()
        XCTAssertEqual(model.origin, b)
    }

    // MARK: Clients that carry their own origin and token

    func testSameServerComparesCanonicalOrigins() {
        let session = Session()
        session.setCredentials(origin: "HTTPS://Media1.lan:443/", token: "bearer")
        XCTAssertTrue(session.isSameServer("https://media1.lan"))
        XCTAssertFalse(session.isSameServer("http://media1.lan"))
        session.setCredentials(origin: "https://media1.lan", token: "bearer")
        XCTAssertTrue(session.isSameServer("https://MEDIA1.lan:443"))
    }

    func testDvrAndLiveTvFollowTheSessionAndObeyTheTrustRule() async throws {
        let model = await signedIn()
        // Each of these clients invalidates its URLSession when it goes.
        func own() -> URLSession { URLSession(configuration: transport.configuration) }
        func asked() -> [URLRequest] {
            ClusterHTTP.requests().filter { $0.url!.path.contains("/dvr/") || $0.url!.path.contains("/live-tv/") }
        }
        let dvr = DvrAPI(origin: a, token: "bearer", session: own())
        let live = LiveTvAPI(origin: a, token: "bearer", session: own())
        ClusterHTTP.take(down: host(a))
        _ = try await model.requireAPI().libraries()
        XCTAssertEqual(model.origin, b)
        // Captured before the move, and built late with the old address.
        ClusterHTTP.forgetRequests()
        _ = try? await dvr.reminders()
        _ = try? await live.lineup()
        _ = try? await DvrAPI(origin: a, token: "bearer", session: own()).reminders()
        XCTAssertEqual(asked().count, 3)
        XCTAssertEqual(Set(asked().compactMap { $0.url?.host }), [host(b)])
        XCTAssertEqual(ClusterHTTP.tokenHosts(), [host(b)])
        // This account's token at an origin nobody verified: not attached.
        ClusterHTTP.forgetRequests()
        _ = try? await DvrAPI(origin: "https://elsewhere.lan", token: "bearer", session: own()).reminders()
        _ = try? await LiveTvAPI(origin: "https://elsewhere.lan", token: "bearer", session: own()).lineup()
        XCTAssertEqual(ClusterHTTP.requests("elsewhere.lan").count, 2)
        XCTAssertFalse(ClusterHTTP.tokenHosts().contains("elsewhere.lan"))
    }

    func testAnAnswerFromTheNodeTheSessionMovedToIsTheAnswer() async throws {
        let model = await signedIn()
        let asked = try XCTUnwrap(URL(string: a + "/api/v1/shared-libraries?after=x%2By"))
        ClusterHTTP.take(down: host(a))
        _ = try await model.requireAPI().libraries()
        XCTAssertTrue(Session.shared.answered(URL(string: b + "/api/v1/shared-libraries?after=x%2By"), for: asked))
        XCTAssertFalse(Session.shared.answered(URL(string: b + "/api/v1/other"), for: asked))
        XCTAssertFalse(Session.shared.answered(URL(string: c + "/api/v1/shared-libraries?after=x%2By"), for: asked))
    }

    func testRemoteAndInvitationClientsStopAtTheOldOrigin() async throws {
        let model = await signedIn()
        let generation = Session.shared.playbackAuthorization.generation
        let remote = CinemaRemoteAPI(origin: a, token: "bearer", generation: generation, transport: transport)
        let invitation = HomeInvitationAPI(origin: a, token: "bearer", authorizationGeneration: generation, transport: transport)
        XCTAssertTrue(remote.isCurrent)
        XCTAssertTrue(invitation.isCurrent)
        ClusterHTTP.take(down: host(a))
        _ = try await model.requireAPI().libraries()
        XCTAssertFalse(remote.isCurrent)
        XCTAssertFalse(invitation.isCurrent)
        XCTAssertTrue(CinemaRemoteAPI(origin: model.origin, token: "bearer", generation: generation, transport: transport).isCurrent)
        XCTAssertTrue(HomeInvitationAPI(origin: model.origin, token: "bearer", authorizationGeneration: generation, transport: transport).isCurrent)
    }
}
#endif

#if os(tvOS)
import XCTest
@testable import plurx

final class TopShelfTests: XCTestCase {
    private final class Vault: TokenStoring, @unchecked Sendable {
        var value: String?
        func read() -> String? { value }
        func write(_ token: String) -> Bool { value = token; return true }
        func clear() { value = nil }
    }
    private final class Server: @unchecked Sendable {
        private let lock = NSLock()
        private var seen: [URLRequest] = []
        var answers: [String: (Data, Int)] = [:]
        var before: () -> Void = {}
        var requests: [URLRequest] { lock.withLock { seen } }
        func fetch(_ request: URLRequest) async throws -> (Data, Int) {
            lock.withLock { seen.append(request) }
            before()
            guard let answer = answers[request.url!.path] else { throw URLError(.cannotConnectToHost) }
            return answer
        }
    }
    private let home = """
    {"continue_watching":[
      {"id":1,"kind":"movie","title":"Metropolis","backdrop":"/api/v1/images/1-b.jpg?v=5","runtime_ms":9000000,"watch":{"position_ms":7140000,"watched":false}},
      {"id":2,"kind":"episode","title":"Pilot","show_title":"The Show","season_number":1,"episode_number":3,"poster":"/api/v1/images/2-p.jpg","watch":{"position_ms":600000,"duration_ms":1200000}}],
     "next_up":[{"id":2,"kind":"episode","title":"Pilot","poster":"/api/v1/images/2-p.jpg"},{"id":3,"kind":"episode","title":"No artwork"}],
     "recently_added":[{"id":4,"kind":"book","title":"A Book","poster":"/api/v1/images/4-p.jpg"},
      {"id":5,"kind":"movie","title":"Seen","poster":"/api/v1/images/5-p.jpg","runtime_ms":100000,"watch":{"position_ms":50000,"watched":true}}]}
    """
    private var folder: URL!
    private let access = TopShelfAccess(origin: "https://tv.invalid:8443", token: "bearer", instanceId: "Server", userId: 4, certificate: "pin")

    override func setUp() { folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString) }
    override func tearDown() { try? FileManager.default.removeItem(at: folder) }

    private func online() -> Server {
        let server = Server()
        server.answers = ["/api/v1/hubs": (Data(home.utf8), 200)]
        for name in ["1-b", "2-p", "4-p", "5-p"] { server.answers["/api/v1/images/\(name).jpg"] = (Data(name.utf8), 200) }
        return server
    }

    func testRowsPutUnfinishedTitlesFirstAndShowEachTitleOnce() throws {
        let rows = try TopShelfHome.decode(Data(home.utf8)).rows()
        XCTAssertEqual(rows.map(\.name), ["Continue Watching", "Recently Added"], "A row with nothing new to show is left out")
        XCTAssertEqual(rows[0].titles.map(\.name), ["Metropolis · 31 min left", "The Show · S1 E3 · 10 min left"])
        XCTAssertEqual(rows[0].titles[1].progress, 0.5)
        XCTAssertEqual(rows[1].titles.map(\.plays), [false, true], "A book opens but does not play")
        XCTAssertEqual(rows[1].titles[1].progress, 0, "A finished title has no progress bar")
    }

    func testARowIsBounded() throws {
        let titles = (1...30).map { #"{"id":\#($0),"kind":"movie","title":"T","poster":"/p"}"# }.joined(separator: ",")
        XCTAssertEqual(try TopShelfHome.decode(Data(#"{"recently_added":[\#(titles)]}"#.utf8)).rows()[0].titles.count, 10)
    }

    func testLinksRoundTripAndRejectAnythingElse() {
        for plays in [true, false] {
            let link = TopShelfLink(itemId: 42, plays: plays, account: "abc")
            XCTAssertEqual(TopShelfLink(link.url), link)
        }
        for raw in ["noirrcinema://title/0?account=a", "noirrcinema://title/x?account=a", "noirrcinema://title/4",
                    "noirrcinema://other/4?account=a", "https://title/4?account=a"] {
            XCTAssertNil(TopShelfLink(URL(string: raw)!), raw)
        }
    }

    func testAccountSeparatesViewersAndServersButNotTokensOrAddresses() {
        func account(_ origin: String, _ token: String, _ server: String?, _ user: Int) -> String {
            TopShelfAccess(origin: origin, token: token, instanceId: server, userId: user, certificate: nil).account
        }
        let base = account("http://a", "t", "s", 1)
        XCTAssertEqual(base, account("http://b", "u", "S", 1))
        XCTAssertNotEqual(base, account("http://a", "t", "s", 2))
        XCTAssertNotEqual(base, account("http://a", "t", "z", 1))
    }

    func testLoadSendsTheSignInAndSavesPictures() async throws {
        let server = online()
        let loaded = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: server.fetch).load()
        let shelf = try XCTUnwrap(loaded)
        XCTAssertEqual(shelf.account, access.account)
        XCTAssertEqual(shelf.rows.flatMap { $0.titles.map(\.id) }, [1, 2, 4, 5])
        XCTAssertEqual(try Data(contentsOf: XCTUnwrap(shelf.pictures["/api/v1/images/1-b.jpg?v=5"])), Data("1-b".utf8))
        XCTAssertTrue(server.requests.allSatisfy { $0.value(forHTTPHeaderField: "Authorization") == "Bearer bearer" })
        XCTAssertTrue(server.requests.contains { $0.url?.absoluteString == "https://tv.invalid:8443/api/v1/images/1-b.jpg?v=5&size=w780" })
        XCTAssertFalse(server.requests.contains { $0.url!.absoluteString.contains("bearer") })
    }

    func testAnUnreachableServerKeepsTheLastRows() async throws {
        _ = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: online().fetch).load()
        let kept = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: Server().fetch).load()
        XCTAssertEqual(kept?.rows.first?.titles.map(\.id), [1, 2])
        XCTAssertEqual(kept?.pictures.count, 4)
    }

    func testAMissingPictureLeavesOutOnlyItsTitle() async {
        let server = online()
        server.answers["/api/v1/images/1-b.jpg"] = (Data(), 404)
        let shelf = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: server.fetch).load()
        XCTAssertEqual(shelf?.rows.first?.titles.map(\.id), [2])
    }

    func testARefusedSignInRemovesWhatWasSaved() async {
        _ = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: online().fetch).load()
        let refused = Server()
        refused.answers["/api/v1/hubs"] = (Data(), 401)
        let shelf = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: refused.fetch).load()
        XCTAssertNil(shelf)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.appendingPathComponent(access.account).path))
    }

    func testSigningOutDuringALoadShowsAndKeepsNothing() async {
        let vault = Vault()
        access.write(to: vault)
        let server = online()
        server.before = { vault.clear() }
        let shelf = await TopShelfLoader(folder: folder, access: { TopShelfAccess.read(from: vault) }, fetch: server.fetch).load()
        XCTAssertNil(shelf)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.appendingPathComponent(access.account).path))
    }

    func testArtworkFromAnotherAddressNeverGetsTheSignIn() async {
        let server = Server()
        server.answers["/api/v1/hubs"] = (Data(#"{"recently_added":[{"id":1,"kind":"movie","title":"T","poster":"@evil.invalid/x.jpg"}]}"#.utf8), 200)
        let shelf = await TopShelfLoader(folder: folder, access: { [access] in access }, fetch: server.fetch).load()
        XCTAssertNil(shelf)
        XCTAssertEqual(server.requests.count, 1)
    }

    @MainActor
    func testTheAppSharesItsSignInAndTakesItBack() throws {
        let name = "top-shelf-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let settings = SettingsStore(defaults: defaults, tokenVault: Vault(), persistentDomainName: name)
        settings.setServer(origin: "http://tv.invalid", instanceId: "server", token: "bearer")
        settings.userId = 4
        let model = AppModel(startServices: false, settings: settings)
        defer { model.discovery.stop() }
        let shared = Vault()
        var changes = 0
        model.topShelf = TopShelfPublisher(vault: shared, folder: folder, changed: { changes += 1 })
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)

        let link = TopShelfLink(itemId: 9, plays: true, account: TopShelfAccess(origin: "", token: "", instanceId: "server", userId: 4, certificate: nil).account)
        model.openTopShelf(link.url)
        model.phase = .ready
        XCTAssertEqual(TopShelfAccess.read(from: shared)?.token, "bearer")
        XCTAssertEqual(changes, 1)
        XCTAssertEqual(model.takeTopShelfRequest(), link, "A title chosen before the app was ready still opens")
        XCTAssertNil(model.takeTopShelfRequest(), "Once")

        model.openTopShelf(TopShelfLink(itemId: 9, plays: true, account: "someone-else").url)
        XCTAssertNil(model.takeTopShelfRequest())

        model.phase = .reconnectFailed
        XCTAssertNotNil(shared.value, "A sleeping server is not a sign-out")

        model.phase = .needLogin
        XCTAssertNil(shared.value)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
    }

    @MainActor
    func testAChosenTitleOpensFromHome() {
        let navigation = RemoteNavigationCoordinator()
        navigation.selectedTab = .search
        navigation.paths[.home] = [.item(1), .item(2)]
        navigation.openFromHomeScreen(itemID: 9, plays: true)
        XCTAssertEqual(navigation.selectedTab, .home)
        XCTAssertEqual(navigation.paths[.home], [.item(9)])
        XCTAssertTrue(navigation.consumePlaybackRequest(9))
        navigation.openFromHomeScreen(itemID: 8, plays: false)
        XCTAssertFalse(navigation.consumePlaybackRequest(8))
    }
}
#endif

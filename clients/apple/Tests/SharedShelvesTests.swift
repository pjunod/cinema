import SwiftUI
import UIKit
import XCTest
@testable import plurx

/// Answers like a server with shared libraries behind it. Each request is
/// answered off the loading thread, so one that is slow holds up no other.
private final class SharedShelvesHTTP: URLProtocol {
    static let lock = NSLock()
    static var asked: [String] = []
    static var respond: ((URL) -> (Int, String, Data))?
    static var session: URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SharedShelvesHTTP.self]
        return URLSession(configuration: configuration)
    }
    static var requests: [String] { lock.withLock { asked } }
    private var stopped = false
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let url = request.url!
        Self.lock.withLock { Self.asked.append(url.path + (url.query.map { "?" + $0 } ?? "")) }
        DispatchQueue.global().async {
            let (status, type, body) = Self.respond?(url) ?? (404, "application/json", Data("{}".utf8))
            guard !Self.lock.withLock({ self.stopped }) else { return }
            self.client?.urlProtocol(self, didReceive: HTTPURLResponse(url: url, statusCode: status, httpVersion: nil,
                                                                       headerFields: ["Content-Type": type])!, cacheStoragePolicy: .notAllowed)
            self.client?.urlProtocol(self, didLoad: body)
            self.client?.urlProtocolDidFinishLoading(self)
        }
    }
    override func stopLoading() { Self.lock.withLock { stopped = true } }
}

/// One shared server as the stub plays it.
private struct Peer {
    enum State { case online, offline, busy, linkRequired }
    let name: String
    let digit: Int
    var state = State.online
    var delay: TimeInterval = 0
    /// Library id, name, kind, total and titles.
    var libraries: [(id: String, name: String, kind: String, total: Int, titles: [String])] = []
    /// Title, library, position, last watched (seconds).
    var recent: [(title: String, library: String, positionMs: Int, updatedAt: Int)] = []
    /// More of a `recent` title's own answer, by its title.
    var recentExtra: [String: [String: Any]] = [:]

    private func uuid(_ lead: Int) -> String {
        String(format: "%d%d%d%d%d%d%d%d-%d%d%d%d-4%d%d%d-8%d%d%d-%d%d%d%d%d%d%d%d%d%d%d%d",
               arguments: Array(repeating: lead, count: 8) + Array(repeating: digit, count: 22))
    }
    var importId: String { uuid(1) }
    var serverId: String { uuid(2) }
    var epoch: String { uuid(3) }
    var identity: [String: Any] { ["import_id": importId, "server_id": serverId, "catalogue_epoch": epoch] }

    func art(_ title: String) -> String {
        let letter = String(UnicodeScalar(UInt8(65 + title.unicodeScalars.reduce(0) { $0 + Int($1.value) } % 8)))
        return "/api/v1/shared/imports/\(importId)/art/" + String(repeating: letter, count: 272)
    }

    func item(_ title: String, library: String, kind: String = "movie", extra: [String: Any] = [:]) -> [String: Any] {
        let id = title.unicodeScalars.reduce(0) { $0 &* 31 &+ Int($1.value) } & 0xFFFFFF
        return ["source": "shared", "title": title, "kind": kind, "genres": [], "year": 2023,
                "overview": "A salvage crew finds a trawler adrift with its nets full and nobody aboard.",
                "reference": identity.merging(["library_id": library, "item_id": String(id)]) { $1 },
                "art": [["kind": "poster", "variant": "w300", "url": art(title)], ["kind": "backdrop", "variant": "w780", "url": art(title)]],
                "poster_url": art(title), "backdrop_url": art(title)].merging(extra) { $1 }
    }
}

private struct Servers {
    var peers: [Peer]
    var failAssignments = false

    private func json(_ value: [String: Any], status: Int = 200) -> (Int, String, Data) {
        (status, "application/json", try! JSONSerialization.data(withJSONObject: value))
    }

    func respond(_ url: URL) -> (Int, String, Data) {
        let path = url.path
        if path.contains("/art/") { return (200, "image/png", SharedShelvesTests.picture(path.last ?? "A")) }
        if path == "/api/v1/shared/libraries" {
            if failAssignments { return json(["code": "x", "message": "no"], status: 500) }
            return json(["libraries": peers.flatMap { peer in peer.libraries.map { library in
                peer.identity.merging(["library_id": library.id, "source_name": peer.name,
                                       "availability": peer.state == .linkRequired ? SharedPlexAccountLink.availability : "unverified"]) { $1 }
            } }])
        }
        if path == "/api/v1/shared/continue-watching" {
            return json(["groups": peers.filter { !$0.recent.isEmpty }.map { peer in
                peer.identity.merging(["source_name": peer.name, "count": peer.recent.count]) { $1 }
            }])
        }
        guard let peer = peers.first(where: { path.contains($0.importId) }) else { return json([:], status: 404) }
        Thread.sleep(forTimeInterval: peer.delay)
        if path.hasSuffix("/watched") {
            return json(["updated": 1, "watch": ["position_ms": 0, "watched": true, "sequence": 2, "updated_at_ms": 9_000_000_000]])
        }
        if path.hasSuffix("/continue-watching") {
            let items: [[String: Any]] = peer.state == .online ? peer.recent.map { entry in
                ["item": peer.item(entry.title, library: entry.library, extra: peer.recentExtra[entry.title] ?? [:]),
                 "watch": ["position_ms": entry.positionMs, "duration_ms": 7_200_000, "watched": false, "sequence": 1,
                           "updated_at_ms": entry.updatedAt * 1000]]
            } : []
            return json(peer.identity.merging(["source_name": peer.name, "count": peer.recent.count,
                                               "availability": peer.state == .online ? "online" : peer.state == .busy ? "busy" : "unavailable",
                                               "items": items]) { $1 })
        }
        if peer.state != .online {
            return json(["code": peer.state == .busy ? "source_busy" : "source_unavailable", "message": "no"],
                        status: peer.state == .busy ? 429 : 502)
        }
        if path.hasSuffix("/libraries") {
            return json(["import_id": peer.importId, "server_id": peer.serverId, "catalogue_epoch": peer.epoch,
                         "libraries": peer.libraries.map { ["library_id": $0.id, "name": $0.name, "kind": $0.kind, "anime": false] }])
        }
        // A title's own page, with the place it was left at.
        if path.contains("/items/"), let entry = peer.recent.first(where: {
            let id = (peer.item($0.title, library: $0.library)["reference"] as? [String: Any])?["item_id"] as? String
            return id == url.lastPathComponent
        }) {
            return json(["item": peer.item(entry.title, library: entry.library), "delivery_status": "available", "lifecycle_generation": 1, "files": [Any](),
                         "watch": ["position_ms": entry.positionMs, "duration_ms": 7_200_000, "watched": false, "sequence": 2,
                                   "updated_at_ms": entry.updatedAt * 1000]])
        }
        guard let library = peer.libraries.first(where: { path.contains("/libraries/\($0.id)/") }) else { return json([:], status: 404) }
        let q = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == "q" }?.value ?? ""
        let titles = library.titles.enumerated().filter { q.isEmpty || $0.element.localizedCaseInsensitiveContains(q) }
        return json(["items": titles.map { index, title in
            peer.item(title, library: library.id, extra: index % 3 == 1 ? [:] : ["resolution": 2160])
        }, "next_cursor": NSNull(), "total": library.total, "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1])
    }
}

@MainActor
final class SharedShelvesTests: XCTestCase {
    private var windows: [UIWindow] = []
    private let savedTheme = UserDefaults.standard.string(forKey: "plurx.theme")

    override func setUp() async throws {
        SharedShelvesHTTP.lock.withLock { SharedShelvesHTTP.asked = [] }
        Session.shared.setCredentials(origin: "https://b.test", token: "viewer-one")
    }
    override func tearDown() async throws {
        windows.forEach { $0.isHidden = true }
        windows = []
        SharedShelvesHTTP.respond = nil
        UserDefaults.standard.set(savedTheme, forKey: "plurx.theme")
        Session.shared.setCredentials(origin: "", token: nil)
    }

    nonisolated static func picture(_ letter: Character) -> Data {
        let colors: [UInt32] = [0x243F3A, 0x2C3A55, 0x3B3F2A, 0x3D2F2C, 0x3E2D47, 0x40372A, 0x47293A, 0x2A4150]
        let rgb = colors[Int(letter.asciiValue ?? 65) % colors.count]
        return UIGraphicsImageRenderer(size: CGSize(width: 160, height: 240)).image { context in
            UIColor(red: CGFloat(rgb >> 16 & 0xFF) / 255, green: CGFloat(rgb >> 8 & 0xFF) / 255, blue: CGFloat(rgb & 0xFF) / 255, alpha: 1).setFill()
            context.fill(CGRect(x: 0, y: 0, width: 160, height: 240))
            UIColor.white.withAlphaComponent(0.08).setFill()
            context.cgContext.fillEllipse(in: CGRect(x: 40, y: -90, width: 170, height: 170))
        }.pngData()!
    }

    // MARK: Fixtures

    private static func juniper() -> Peer {
        Peer(name: "Juniper", digit: 1,
             libraries: [("4", "Films", "movie", 312, ["Paper Lanterns", "Night Ferry", "Northfield", "Harbor Lights", "The Long Tide", "Blue Hour", "Sable", "Wintering", "Far Shore", "Copper Hill"]),
                         ("5", "Series", "show", 58, ["Slack Water", "Tidewater", "Marrow", "Ember", "Kestrel", "Open Water", "Tin Stars", "Undertow", "Vespers", "Yarrow"])],
             recent: [("The Long Tide", "4", 3_000_000, 190), ("Night Ferry", "4", 800_000, 150)])
    }
    private static func lakehouse() -> Peer {
        Peer(name: "Lakehouse", digit: 2,
             libraries: [("7", "Documentaries", "movie", 96, ["Low Tide Records", "Tide Tables", "Salt Flats", "Ice Road", "Rookery", "Fold Lines", "Cold Harvest", "Zephyr", "Driftwood", "Afterglow"])])
    }

    private func serve(_ servers: Servers) {
        SharedShelvesHTTP.respond = { servers.respond($0) }
    }

    private func local(_ id: Int, _ title: String, at updated: Int, position: Int = 900_000) -> Item {
        Item(id: id, kind: "movie", title: title, year: 2026, poster: "meridian-fixture:signal:poster",
             backdrop: "meridian-fixture:signal:backdrop", runtimeMs: 7_200_000,
             watch: Watch(updatedAt: updated, positionMs: position, durationMs: 7_200_000, watched: false))
    }

    private func model() -> AppModel {
        let model = AppModel(startServices: false, makeAPI: { PlurxAPI(origin: $0, testTransport: SharedShelvesHTTP.session) })
        model.sharedLibraryClient = { try SharedLibraryClient(testTransport: SharedShelvesHTTP.session) }
        model.phase = .ready
        model.homeLoading = false
        model.layout = .encore
        model.features = .all
        model.hasSharedLibraries = true
        model.appearance = .dark
        model.libraries = [Library(id: 1, name: "Movies", kind: "movie")]
        model.libraryPreviews = [1: ["Salt Road", "The Quiet Orbit", "Glasshouse", "Low Winter Sun", "Cartographers", "Ninth Bell", "Harvest Radio", "Open Water", "Tin Stars", "Kestrel"]
            .enumerated().map { Item(id: 90 + $0.offset, kind: "movie", title: $0.element, year: 2026 - $0.offset / 3, poster: "meridian-fixture:horizon:poster", resolution: 2160) }]
        model.libraryTotals = [1: 840]
        model.hubs = Hubs(continueWatching: [local(70, "Northfield", at: 200), local(71, "Paper Lanterns", at: 170, position: 4_000_000),
                                             local(72, "Salt Road", at: 100, position: 600_000)],
                          nextUp: [], recentlyAdded: model.libraryPreviews[1])
        return model
    }

    private func wait(_ what: String, timeout: TimeInterval = 30, until ready: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !ready(), Date() < deadline { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertTrue(ready(), what)
    }

    // MARK: Order

    func testContinueWatchingIsOneRowByTimeLastWatched() {
        let here = [local(1, "a", at: 300), local(2, "b", at: 200), local(3, "c", at: 100)]
        let there = [local(-5, "x", at: 50), local(-4, "y", at: 250)]
        XCTAssertEqual(SharedHomeMerge.merge(here, there).map(\.id), [1, -4, 2, 3, -5])
        XCTAssertEqual(SharedHomeMerge.merge(here, []).map(\.id), [1, 2, 3])
        XCTAssertEqual(SharedHomeMerge.merge([], there).map(\.id), [-4, -5])
    }

    func testCardsUpToFocusStayWhereTheyAre() {
        let here = [local(1, "a", at: 300), local(2, "b", at: 200), local(3, "c", at: 100)]
        let newest = [local(-4, "y", at: 900)]
        XCTAssertEqual(SharedHomeMerge.merge(here, newest, held: [1, 2]).map(\.id), [1, 2, -4, 3])
        XCTAssertEqual(SharedHomeMerge.merge(here, newest).map(\.id), [-4, 1, 2, 3])
        XCTAssertEqual(SharedHomeMerge.merge(here, newest, held: [9, 1]).map(\.id), [1, -4, 2, 3], "a card that left is let go")
    }

    func testTheWords() {
        XCTAssertEqual(SharedShelvesCopy.count(312, kind: "movie"), "312 movies")
        XCTAssertEqual(SharedShelvesCopy.count(1, kind: "show"), "1 show")
    }

    // MARK: Reading

    func testShelvesAndHistoryComeFromEveryServer() async throws {
        serve(Servers(peers: [Self.juniper(), Self.lakehouse()]))
        let model = model()
        model.loadShared()
        try await wait("both servers are read") { model.sharedServers.map(\.shelves.count) == [2, 1] && model.sharedContinue.count == 2 }
        XCTAssertEqual(model.sharedServers.map(\.name), ["Juniper", "Lakehouse"])
        XCTAssertEqual(model.sharedServers[0].shelves.map(\.total), [312, 58])
        XCTAssertEqual(model.sharedContinue.map(\.title), ["The Long Tide", "Night Ferry"])
        XCTAssertEqual(model.sharedContinue.map { $0.watch?.updatedAt }, [190, 150])
        XCTAssertEqual(SharedHomeMerge.merge(model.hubs.continueWatching!, model.sharedContinue).map(\.title),
                       ["Northfield", "The Long Tide", "Paper Lanterns", "Night Ferry", "Salt Road"])
        XCTAssertTrue(SharedShelvesHTTP.requests.contains { $0.contains("/libraries/4/items") && $0.contains("sort=added") })
    }

    func testAnOfflineOrBusyServerAddsNothingToHomeAndSaysSoOnLibraries() async throws {
        for state in [Peer.State.offline, .busy] {
            var down = Self.juniper(); down.state = state
            serve(Servers(peers: [down, Self.lakehouse()]))
            let model = model()
            model.loadShared()
            try await wait("both servers are answered") {
                model.sharedServers.first?.offline == true && model.sharedServers.last?.shelves.count == 1
            }
            XCTAssertEqual(model.sharedContinue, [])
            XCTAssertEqual(model.sharedServers[0].shelves, [])
            XCTAssertEqual(model.sharedServers[0].offlineTitle, "Shared libraries", "no name was ever answered")

            serve(Servers(peers: [Self.juniper(), Self.lakehouse()]))
            model.retryShared(model.sharedServers[0].id)
            try await wait("Try again reads it") { model.sharedServers[0].shelves.count == 2 && model.sharedContinue.count == 2 }
            XCTAssertFalse(model.sharedServers[0].offline)

            serve(Servers(peers: [down, Self.lakehouse()]))
            model.loadShared()
            try await wait("it goes again") { model.sharedServers[0].offline }
            XCTAssertEqual(model.sharedServers[0].offlineTitle, "Films and Series")
            XCTAssertEqual(model.sharedContinue, [])
        }
    }

    /// A Plex server the viewer has not linked an account for is not away, and is not asked.
    func testAServerThatWaitsForAPlexAccountSaysToLinkOneAndIsNotRead() async throws {
        var waiting = Self.juniper(); waiting.state = .linkRequired
        serve(Servers(peers: [waiting, Self.lakehouse()]))
        let screen = try show(.libraries, model: model())
        let model = screen.model
        try await wait("both servers are settled") {
            model.sharedServers.first?.linkRequired == true && model.sharedServers.last?.shelves.count == 1
        }
        XCTAssertFalse(model.sharedServers[0].offline)
        XCTAssertEqual(model.sharedServers[0].shelves, [])
        XCTAssertEqual(model.sharedContinue, [])
        let answers = await search("tide")
        XCTAssertEqual(answers.map(\.name), ["Lakehouse"])
        XCTAssertFalse(SharedShelvesHTTP.requests.contains { $0.contains(waiting.importId) })
        try await wait("its notice can be reached") {
            private_("orderedKeys", of: screen, as: [String: [String]].self)?["libraries"]?.contains { $0.hasPrefix("shared:source-refresh:") } == true
        }
        try snapshot(screen, "gtv-shared-link")

        serve(Servers(peers: [Self.juniper(), Self.lakehouse()]))
        model.retryShared(model.sharedServers[0].id)
        try await wait("once linked, Try again reads it") { model.sharedServers[0].shelves.count == 2 }
        XCTAssertFalse(model.sharedServers[0].linkRequired)
    }

    /// On Home its tile stays, under its server's name; its row holds nothing.
    func testHomeDoesNotReadAServerThatWaitsForAPlexAccount() async throws {
        var waiting = Self.juniper(); waiting.state = .linkRequired
        let linked = Self.lakehouse()
        serve(Servers(peers: [waiting, linked]))
        let model = model()
        func entry(_ peer: Peer) throws -> HomeLayoutEntry {
            let library = try XCTUnwrap(peer.libraries.first).id
            return HomeLayoutEntry(key: "shared:\(peer.importId):\(library)", importId: peer.importId, sharedLibraryId: library)
        }
        let entries = [try entry(waiting), try entry(linked)]
        await model.loadHomeShared(HomeRows(layout: entries, shortcuts: entries))
        let tile = try XCTUnwrap(model.homeShared[entries[0].key])
        XCTAssertFalse(tile.named)
        XCTAssertEqual(tile.items, [])
        XCTAssertEqual(model.homeShared[entries[1].key]?.named, true)
        XCTAssertFalse(SharedShelvesHTTP.requests.contains { $0.contains(waiting.importId) })
    }

    func testASlowServerHoldsUpNothingElse() async throws {
        var slow = Self.juniper(); slow.delay = 4
        serve(Servers(peers: [slow, Self.lakehouse()]))
        let model = model()
        let start = Date()
        model.loadShared()
        XCTAssertEqual(model.hubs.continueWatching?.count, 3, "nothing waited")
        try await wait("the quick server") { model.sharedServers.last?.shelves.count == 1 }
        XCTAssertLessThan(Date().timeIntervalSince(start), 4)
        XCTAssertEqual(model.sharedServers[0].shelves, [])
        XCTAssertFalse(model.sharedServers[0].offline, "not answered is not offline")
    }

    func testOtherLayoutsAndServersWithoutSharingAskNothing() async throws {
        serve(Servers(peers: [Self.juniper()]))
        let model = model()
        model.layout = .marquee
        model.loadShared()
        model.layout = .encore
        model.features.sharedLibraries = false
        model.loadShared()
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(SharedShelvesHTTP.requests, [])
        XCTAssertEqual(model.sharedServers, [])
    }

    func testMarkingASharedTitleRefreshesItsShelvesAndHome() async throws {
        serve(Servers(peers: [Self.juniper()]))
        let model = model()
        model.loadShared()
        try await wait("read") { model.sharedContinue.count == 2 && model.sharedServers.first?.shelves.count == 2 }
        let item = model.sharedContinue[0]
        var finished = item
        finished.watch = Watch(positionMs: 0, watched: true)
        model.publishTitleChange(finished)
        XCTAssertEqual(model.sharedContinue[0].watch?.watched, true)
        XCTAssertEqual(model.sharedServers[0].shelves[0].items.first { $0.id == item.id }?.watch?.watched, true)

        var after = Self.juniper(); after.recent.removeFirst()
        serve(Servers(peers: [after]))
        await model.markWatched(item, watched: true)
        try await wait("the history is read again") { model.sharedContinue.map(\.title) == ["Night Ferry"] }
    }

    /// The other server's history is a list of its own: a title that was not in
    /// it joins it, first, and nothing but reading it again can show that.
    func testStoppingASharedTitleReadsItsServersHistoryAgain() async throws {
        var before = Self.juniper()
        before.recent = [("Night Ferry", "4", 800_000, 150)]
        serve(Servers(peers: [before]))
        let model = model()
        model.loadShared()
        try await wait("read") { model.sharedContinue.map(\.title) == ["Night Ferry"] && model.sharedServers.first?.shelves.count == 2 }
        let film = try XCTUnwrap(model.sharedServers[0].shelves[0].items.first { $0.title == "The Long Tide" })

        serve(Servers(peers: [Self.juniper()]))
        await model.sharedPlaybackStopped(try XCTUnwrap(film.shared?.reference))
        try await wait("what was just watched leads the row") { model.sharedContinue.map(\.title) == ["The Long Tide", "Night Ferry"] }
        XCTAssertEqual(model.sharedContinue.first?.watch?.positionMs, 3_000_000)
    }

    // MARK: Search

    private static func watchingAnEpisode() -> Peer {
        var peer = juniper()
        peer.recent = [("Low Water", "5", 3_000_000, 210), ("The Ledger", "5", 800_000, 150)]
        peer.recentExtra = ["Low Water": ["kind": "episode", "season_number": 2, "episode_number": 4, "show_title": "Slack Water"],
                            "The Ledger": ["kind": "episode", "season_number": 1, "episode_number": 2]]
        return peer
    }

    func testASharedEpisodeIsNamedByItsSeriesOnlyWhenItsServerNamesIt() async throws {
        serve(Servers(peers: [Self.watchingAnEpisode()]))
        let model = model()
        model.loadShared()
        try await wait("read") { model.sharedContinue.count == 2 }
        let named = model.sharedContinue[0], bare = model.sharedContinue[1]
        XCTAssertEqual(named.showTitle, "Slack Water")
        XCTAssertEqual(EncoreTitleFacts.heading(named), "Slack Water")
        XCTAssertEqual(EncoreTitleFacts.episodeCode(named), "S2 · E4")
        XCTAssertEqual(EncoreTitleFacts.episodeLine(named), "S2 · E4 · Low Water")
        XCTAssertNil(bare.showTitle)
        XCTAssertEqual(EncoreTitleFacts.heading(bare), "The Ledger")
        XCTAssertEqual(EncoreTitleFacts.episodeLine(bare), "S1 · E2")

        // A change that does not name the series leaves the card's name.
        var changed = named
        changed.showTitle = nil
        changed.watch = Watch(positionMs: 4_000_000, durationMs: 7_200_000, watched: false)
        model.publishTitleChange(changed)
        XCTAssertEqual(model.sharedContinue[0].watch?.positionMs, 4_000_000)
        XCTAssertEqual(model.sharedContinue[0].showTitle, "Slack Water")
    }

    func testHomeShowsASharedEpisodeAsALocalOne() async throws {
        var peer = Self.watchingAnEpisode()
        #if os(tvOS)
        // Behind this server's newest, so it has a card in the row as well.
        peer.recent[0].updatedAt = 180
        #endif
        serve(Servers(peers: [peer]))
        let home = try show(.home, model: model())
        try await wait("read") { home.model.sharedContinue.count == 2 }
        try await Task.sleep(for: .seconds(3))
        #if os(tvOS)
        // In the row, so the card's own two lines are on screen.
        let id = home.model.sharedContinue[0].id
        XCTAssertEqual(home.model.sharedContinue[0].showTitle, "Slack Water")
        let keys = private_("orderedKeys", of: home, as: [String: [String]].self) ?? [:]
        let scope = home.navigation.activeScope
        let key = try XCTUnwrap(keys[scope]?.first { $0.hasSuffix(":item:\(id)") }, "\(keys)")
        XCTAssertTrue(home.navigation.focusControl(scope: scope, key: key))
        try await Task.sleep(for: .seconds(3))
        try snapshot(home, "atv-shared-home-episode")
        #else
        try snapshot(home, "shared-home-episode")
        #endif
    }

    func testWhatSearchSays() {
        XCTAssertEqual(SearchCopy.status(results: 12, shared: 4, failed: []), "12 results · 4 from shared libraries")
        XCTAssertEqual(SearchCopy.status(results: 8, shared: 2, failed: ["Juniper"]), "8 results · Juniper could not be searched")
        XCTAssertEqual(SearchCopy.status(results: 1, shared: 0, failed: []), "1 result")
        XCTAssertEqual(SearchCopy.nothingFound(searched: ["Juniper", "Lakehouse"], failed: []),
                       "Searched your libraries, Juniper and Lakehouse.")
        XCTAssertEqual(SearchCopy.nothingFound(searched: [], failed: ["Juniper"]),
                       "Searched your libraries. Juniper could not be searched.")
    }

    private func search(_ query: String) async -> [SharedSearch.Answer] {
        var answers: [SharedSearch.Answer] = []
        await SharedSearch.run(query, client: { try SharedLibraryClient(testTransport: SharedShelvesHTTP.session) }) { answers.append($0) }
        return answers.sorted { $0.name < $1.name }
    }

    func testSearchAsksEveryLibraryAndSaysWhichServerItCouldNot() async throws {
        var down = Self.lakehouse(); down.state = .offline
        serve(Servers(peers: [Self.juniper(), down]))
        let answers = await search("tide")
        XCTAssertEqual(answers.map(\.name), ["Juniper", "Lakehouse"])
        XCTAssertEqual(answers[0].items?.map(\.title), ["The Long Tide", "Tidewater"])
        XCTAssertNil(answers[1].items)
        XCTAssertEqual(SharedShelvesHTTP.requests.filter { $0.contains("q=tide") }.count, 2)
    }

    func testAChangedQueryCancelsTheOldRequests() async throws {
        var slow = Self.juniper(); slow.delay = 3
        serve(Servers(peers: [slow]))
        var answers = 0
        let task = Task {
            await SharedSearch.run("tide", client: { try SharedLibraryClient(testTransport: SharedShelvesHTTP.session) }) { _ in answers += 1 }
        }
        try await wait("the request is out") { SharedShelvesHTTP.requests.contains { $0.hasSuffix("/libraries") } }
        let start = Date()
        task.cancel()
        await task.value
        XCTAssertLessThan(Date().timeIntervalSince(start), 2, "it did not wait for the answer")
        XCTAssertEqual(answers, 0)
    }

    // MARK: Screens

    private struct Screen { let model: AppModel; let navigation: RemoteNavigationCoordinator; let window: UIWindow }

    private func show(_ tab: HomeTab, model: AppModel) throws -> Screen {
        UserDefaults.standard.set("marquee", forKey: "plurx.theme")
        model.theme = .marquee
        let navigation = RemoteNavigationCoordinator()
        let home = HomeView(initialTab: tab).environmentObject(model).environmentObject(navigation)
            .environmentObject(RemotePlaybackAdapter()).environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
            .environment(\.viewerTheme, .marquee)
        let controller = UIHostingController(rootView: home)
        controller.overrideUserInterfaceStyle = .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        window.windowLevel = .alert + 1
        window.overrideUserInterfaceStyle = .dark
        window.rootViewController = controller
        window.makeKeyAndVisible()
        windows.append(window)
        return Screen(model: model, navigation: navigation, window: window)
    }

    private func private_<T>(_ label: String, of screen: Screen, as type: T.Type) -> T? {
        Mirror(reflecting: screen.navigation).children.first { $0.label == label }?.value as? T
    }

    /// Set ENCORE_SNAPSHOT_DIR (TEST_RUNNER_ENCORE_SNAPSHOT_DIR for xcodebuild)
    /// to keep the picture, named for the drawing it answers.
    private func snapshot(_ screen: Screen, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["ENCORE_SNAPSHOT_DIR"], !directory.isEmpty else { return }
        let image = UIGraphicsImageRenderer(bounds: screen.window.bounds).image { _ in
            screen.window.drawHierarchy(in: screen.window.bounds, afterScreenUpdates: true)
        }
        #if os(tvOS)
        let file = name
        #else
        let file = (UIDevice.current.userInterfaceIdiom == .pad ? "ipad-" : "ios-") + name
        #endif
        try image.pngData()?.write(to: URL(fileURLWithPath: directory).appendingPathComponent(file + ".png"))
    }

    func testHomeAndLibrariesShowSharedTitlesAndNoEntryButton() async throws {
        serve(Servers(peers: [Self.juniper(), Self.lakehouse()]))
        let home = try show(.home, model: model())
        try await wait("read") { home.model.sharedContinue.count == 2 }
        try await Task.sleep(for: .seconds(3))
        try snapshot(home, "gtv-shared-home")
        home.window.isHidden = true

        let libraries = try show(.libraries, model: model())
        try await wait("read") { libraries.model.sharedServers.map(\.shelves.count) == [2, 1] }
        try await Task.sleep(for: .seconds(3))
        try snapshot(libraries, "gtv-shared-libraries")
        let order = private_("orderedKeys", of: libraries, as: [String: [String]].self)?["libraries"] ?? []
        XCTAssertFalse(order.contains("libraries:shared"))
        XCTAssertEqual(order.filter { $0.hasPrefix("collection:shared:") }.count, 3)
    }

    func testAnOfflineServerHasOneNoticeOnLibraries() async throws {
        var down = Self.juniper(); down.state = .offline
        serve(Servers(peers: [down, Self.lakehouse()]))
        let model = model()
        let screen = try show(.libraries, model: model)
        try await wait("answered") { model.sharedServers.first?.offline == true && model.sharedServers.last?.shelves.count == 1 }
        // The names it answered with the last time it was reachable.
        model.sharedServers[0].libraryNames = ["Films", "Series"]
        try await Task.sleep(for: .seconds(3))
        try snapshot(screen, "gtv-shared-offline")
        let order = private_("orderedKeys", of: screen, as: [String: [String]].self)?["libraries"] ?? []
        XCTAssertEqual(order.filter { $0.hasPrefix("shared:source-refresh:") }.count, 1)
    }

    func testSearchShowsLocalResultsFirstAndThenSharedOnes() async throws {
        var slow = Self.juniper(); slow.delay = 1.5
        let servers = Servers(peers: [slow, Self.lakehouse()])
        SharedShelvesHTTP.respond = { url in
            guard url.path.hasSuffix("/search") else { return servers.respond(url) }
            let results = ["Slack Tide", "Tidewater", "Riptide Summer", "Ebb Tide"].enumerated().map {
                ["id": 300 + $0.offset, "kind": "movie", "title": $0.element, "year": 2019,
                 "poster": "meridian-fixture:horizon:poster"] as [String: Any]
            }
            return (200, "application/json", try! JSONSerialization.data(withJSONObject: ["results": results]))
        }
        let model = model()
        let screen = try show(.search, model: model)
        typealias Contexts = [String: (UUID, (String) -> Void)]
        try await wait("the field is there") { self.private_("textContexts", of: screen, as: Contexts.self)?["search"] != nil }
        private_("textContexts", of: screen, as: Contexts.self)?["search"]?.1("tide")
        func shown() -> [String] { private_("orderedKeys", of: screen, as: [String: [String]].self)?["search"]?.filter { $0.hasPrefix("search:item:") } ?? [] }
        try await wait("this server's answer") { shown().count >= 4 }
        let first = shown()
        try await wait("the shared ones") { shown().count == 8 }
        XCTAssertEqual(Array(shown().prefix(first.count)), first, "nothing already shown moved")
        try await Task.sleep(for: .seconds(2))
        try snapshot(screen, "gtv-shared-search")
    }
}

import SwiftUI
import UIKit
import XCTest
@testable import plurx

/// Answers the shared routes, their artwork and this server's own API, and
/// remembers what was asked.
private final class SharedItemsHTTP: URLProtocol {
    static let lock = NSLock()
    static var asked: [String] = []
    static var respond: ((URLRequest) throws -> (Int, String, Data))?
    static var session: URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SharedItemsHTTP.self]
        return URLSession(configuration: configuration)
    }
    static var paths: [String] { lock.withLock { asked } }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let path = request.url?.path ?? ""
        Self.lock.withLock { Self.asked.append(path) }
        do {
            let (status, type, body) = try Self.respond?(request) ?? (404, "application/json", Data("{}".utf8))
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                                                                  headerFields: ["Content-Type": type])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body)
            client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

@MainActor
final class SharedItemsTests: XCTestCase {
    private let library = SharedLibraryRow(
        identity: SharedLibraryIdentity(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
                                        catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "4"),
        name: "Films", sourceName: "Juniper", kind: "movie")
    private var windows: [UIWindow] = []
    private let savedTheme = UserDefaults.standard.string(forKey: "plurx.theme")

    override func setUp() async throws {
        SharedItemsHTTP.lock.withLock { SharedItemsHTTP.asked = [] }
        Session.shared.setCredentials(origin: "https://b.test", token: "viewer-one")
    }
    override func tearDown() async throws {
        windows.forEach { $0.isHidden = true }
        windows = []
        SharedItemsHTTP.respond = nil
        UserDefaults.standard.set(savedTheme, forKey: "plurx.theme")
        Session.shared.setCredentials(origin: "", token: nil)
    }

    // MARK: Fixtures

    private func artURL(_ letter: String) -> String {
        "/api/v1/shared/imports/\(library.identity.importId)/art/" + String(repeating: letter, count: 272)
    }

    private func wire(_ id: Int, kind: String = "movie", _ extra: [String: Any] = [:]) throws -> [String: Any] {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let reference = try JSONSerialization.jsonObject(with: encoder.encode(library.identity.reference(String(id))))
        return ["source": "shared", "reference": reference, "title": "Title \(id)", "kind": kind, "genres": []].merging(extra) { $1 }
    }

    /// The titles as the shipping client reads them, so each carries the
    /// artwork subject only that client can make.
    private func titles(_ rows: [[String: Any]]) async throws -> [SharedLibraryItem] {
        let body = try JSONSerialization.data(withJSONObject: [
            "items": rows, "next_cursor": NSNull(), "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1])
        SharedItemsHTTP.respond = { _ in (200, "application/json", body) }
        return try await SharedLibraryClient(testTransport: SharedItemsHTTP.session).page(library.identity).items
    }

    private func shared(_ id: Int = 7, kind: String = "movie", _ extra: [String: Any] = [:]) async throws -> Item {
        let title = try await titles([wire(id, kind: kind, extra)])[0]
        return try XCTUnwrap(SharedItems.shared.item(title, in: library))
    }

    private func local(_ extra: [String: Any] = [:]) throws -> Item {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(Item.self, from: JSONSerialization.data(
            withJSONObject: ["id": 7, "kind": "movie", "title": "Title 7"].merging(extra) { $1 }))
    }

    // MARK: Ids

    func testAReferenceKeepsOneNegativeIdForTheSignIn() async throws {
        let first = try await titles([wire(7), wire(8)]).compactMap { SharedItems.shared.item($0, in: library) }
        let again = try await titles([wire(8), wire(7)]).compactMap { SharedItems.shared.item($0, in: library) }
        XCTAssertEqual(first.map(\.id), again.reversed().map(\.id))
        XCTAssertNotEqual(first[0].id, first[1].id)
        XCTAssertTrue(first.allSatisfy { $0.id <= SharedItems.firstID }, "clear of local ids and of rows' own -1")
        XCTAssertEqual(SharedItems.shared.link(first[0].id)?.reference, library.identity.reference("7"))
        XCTAssertEqual(SharedItems.shared.card(for: library.identity.reference("7")), again[1])
    }

    func testAnotherSignInKnowsNothingOfTheLast() async throws {
        let title = try await titles([wire(7, ["art": [["kind": "poster", "variant": "w300", "url": artURL("A")]], "poster_url": artURL("A")])])[0]
        let mine = try XCTUnwrap(SharedItems.shared.item(title, in: library))
        let poster = try XCTUnwrap(mine.poster)
        XCTAssertNotNil(SharedItems.shared.artwork(poster))

        Session.shared.setCredentials(origin: "https://b.test", token: "viewer-two")
        XCTAssertNil(SharedItems.shared.link(mine.id))
        XCTAssertNil(SharedItems.shared.card(for: library.identity.reference("7")))
        XCTAssertNil(SharedItems.shared.artwork(poster))
        XCTAssertNil(SharedItems.shared.item(title, in: library), "a reply from the last sign-in")

        let theirs = try await shared(7)
        XCTAssertLessThan(theirs.id, mine.id, "an id is never given to a second title")
        XCTAssertNil(SharedItems.shared.link(mine.id))
    }

    func testATitleOfAnotherLibraryIsRefused() async throws {
        let title = try await titles([wire(7)])[0]
        let other = SharedLibraryRow(
            identity: .init(importId: library.identity.importId, serverId: library.identity.serverId,
                            catalogueEpoch: library.identity.catalogueEpoch, libraryId: "5"),
            name: "Shows", sourceName: "Juniper", kind: "show")
        XCTAssertNil(SharedItems.shared.item(title, in: other))
    }

    // MARK: Fields

    func testAListTitleBecomesACard() async throws {
        let item = try await shared(7, kind: "episode", [
            "sort_title": "seven", "year": 2024, "overview": "About it.", "season_number": 1, "episode_number": 7, "resolution": 2160,
            "watch": ["position_ms": 1_800_000, "duration_ms": 3_600_000, "watched": false],
            "presentation": ["runtime_ms": 3_600_000, "air_date": "2024-06-10", "ratings": []],
            "art": [["kind": "poster", "variant": "w300", "url": artURL("A")], ["kind": "backdrop", "variant": "w780", "url": artURL("B")]],
            "poster_url": artURL("A"), "backdrop_url": artURL("B")])
        XCTAssertEqual([item.kind, item.title, item.sortTitle, item.overview, item.airDate],
                       ["episode", "Title 7", "seven", "About it.", "2024-06-10"])
        XCTAssertEqual([item.year, item.seasonNumber, item.episodeNumber, item.runtimeMs], [2024, 1, 7, 3_600_000])
        XCTAssertNil(item.libraryId)
        XCTAssertEqual(item.watch, Watch(positionMs: 1_800_000, durationMs: 3_600_000, watched: false))
        XCTAssertEqual(item.resumeMs, 1_800_000)
        XCTAssertEqual(EncoreTitleFacts.posterBadge(item), "4K")
        XCTAssertEqual(EncoreTitleFacts.caption(item), "S1 · E7")
        XCTAssertEqual(item.shared?.serverName, "Juniper")
        XCTAssertEqual(SharedItems.shared.artwork(try XCTUnwrap(item.poster))?.backdrop, false)
        XCTAssertEqual(SharedItems.shared.artwork(try XCTUnwrap(item.backdrop))?.backdrop, true)
    }

    func testAnEpisodesSeriesIsNamedWhenItsServerNamesItAndStaysOnItsCard() async throws {
        let named = try await shared(7, kind: "episode", ["show_title": "Harbor Lights"])
        XCTAssertEqual(named.showTitle, "Harbor Lights")
        let reference = library.identity.reference("7")
        // A season's list does not name it: that row is as sent, the card keeps the name.
        let listed = try await shared(7, kind: "episode")
        XCTAssertNil(listed.showTitle)
        XCTAssertEqual(SharedItems.shared.card(for: reference)?.showTitle, "Harbor Lights")
        // An older server sends nothing, and an empty name is no name.
        let older = try await shared(8, kind: "episode")
        XCTAssertNil(older.showTitle)
        let empty = try await shared(9, kind: "episode", ["show_title": ""])
        XCTAssertNil(empty.showTitle)
    }

    func testWhatIsNotSentIsNotGuessed() async throws {
        let item = try await shared(7, kind: "series")
        XCTAssertEqual(item.kind, "show")
        XCTAssertNil(item.poster); XCTAssertNil(item.backdrop); XCTAssertNil(item.watch)
        XCTAssertNil(EncoreTitleFacts.posterBadge(item))
    }

    func testTheContinueWatchingRecordAndAWriteReplaceTheListsOwn() async throws {
        let title = try await titles([wire(7, ["watch": ["position_ms": 1, "watched": false]])])[0]
        let started = SharedLibraryWatch(positionMs: 60_000, durationMs: 120_000, watched: false, sequence: 3, updatedAtMs: 1_700_000_000_999)
        let item = try XCTUnwrap(SharedItems.shared.item(title, in: library, watch: started))
        XCTAssertEqual(item.watch, Watch(updatedAt: 1_700_000_000, positionMs: 60_000, durationMs: 120_000, watched: false),
                       "seconds, as local titles are dated")
        let finished = SharedItems.shared.setting(
            SharedLibraryWatch(positionMs: 0, durationMs: nil, watched: true, sequence: 4, updatedAtMs: 2_000), on: item)
        XCTAssertEqual(finished.watch?.watched, true)
        XCTAssertEqual(SharedItems.shared.card(for: library.identity.reference("7")), finished)
    }

    func testNewArtworkChangesTheCardsPath() async throws {
        func art(_ letter: String) -> [String: Any] {
            ["art": [["kind": "poster", "variant": "w300", "url": artURL(letter)]], "poster_url": artURL(letter)]
        }
        let first = try await shared(7, art("A")), same = try await shared(7, art("A")), changed = try await shared(7, art("B"))
        XCTAssertEqual(first, same)
        XCTAssertNotEqual(first.poster, changed.poster)
        XCTAssertEqual(first.id, changed.id)
    }

    func testFilesKeepTheirFactsWithoutClaimingADefaultTrack() async throws {
        let revision = String(repeating: "a", count: 64)
        var row = try wire(7)
        row["presentation"] = NSNull()
        let file: [String: Any] = [
            "file_id": "9007199254740993", "revision": revision, "size": "1000", "container": "mkv", "video_codec": "hevc",
            "reference": ["item": row["reference"]!, "file_id": "9007199254740993", "revision": revision],
            "width": 3840, "height": 2160, "hdr": "hdr10", "hdr_format": "HDR10+", "duration_ms": 60_000,
            "audio_streams": [["index": 1, "codec": "eac3", "channels": 6, "language": "eng", "default": true, "object_audio": "eac3_joc"]],
            "subtitle_streams": [["index": 2, "codec": "subrip", "language": "eng", "default": true, "forced": false]]]
        let body = try JSONSerialization.data(withJSONObject: ["item": row, "files": [file], "delivery_status": "available"])
        SharedItemsHTTP.respond = { _ in (200, "application/json", body) }
        let detail = try await SharedLibraryClient(testTransport: SharedItemsHTTP.session).detail(library.identity.reference("7"))
        let facts = try XCTUnwrap(detail.mediaFiles.first)
        XCTAssertEqual(facts.id, -1, "names no file on any server")
        XCTAssertEqual([facts.width, facts.height, facts.durationMs, facts.size], [3840, 2160, 60_000, 1000])
        XCTAssertEqual(facts.hdrFormat, "HDR10+")
        XCTAssertEqual(facts.audioStreams?.map(\.default), [false])
        XCTAssertNil(facts.audioStreams?.first?.objectAudio)
        XCTAssertEqual(facts.subtitleStreams?.map(\.default), [false])
        let item = try XCTUnwrap(SharedItems.shared.item(detail.item, in: library))
        XCTAssertTrue(EncoreTitleFacts.pills(item, file: facts).contains("4K"))
    }

    // MARK: Item stays what it was

    func testEveryStoredFieldButTheLinkIsStillCoded() throws {
        let stored = Set(Mirror(reflecting: try local()).children.compactMap(\.label))
        XCTAssertEqual(stored.subtracting(Item.CodingKeys.allCases.map(\.stringValue)), ["shared"])
        XCTAssertEqual(Set(Item.CodingKeys.allCases.map(\.stringValue)).subtracting(stored), [])
    }

    func testALocalTitleIsCodedAndComparedAsBefore() throws {
        let wire: [String: Any] = [
            "parent_id": 3, "id": 7, "library_id": 1, "kind": "episode", "title": "Title 7", "sort_title": "seven", "year": 2024,
            "overview": "About it.", "poster": "/p", "backdrop": "/b", "logo": "/l", "season_number": 1, "episode_number": 7,
            "show_title": "Show", "runtime_ms": 60, "air_date": "2024-06-10", "recorded_at": "2024-06-11", "tags": ["a"],
            "author": "A", "book_work_id": "w", "book_edition_id": "e", "book_metadata_source": "s", "resolution": 1080,
            "media": ["height": 1080], "child_count": 2, "added_at": 4, "updated_at": 5, "watch": ["position_ms": 6, "watched": false],
            "rollup": ["leaves": 2, "watched": 1], "offloaded": true]
        let item = try local(wire)
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let coded = try JSONSerialization.jsonObject(with: encoder.encode(item)) as? NSDictionary
        XCTAssertEqual(coded, wire as NSDictionary)
        XCTAssertEqual(try local(wire), item)
        XCTAssertEqual(try local(wire).hashValue, item.hashValue)
        XCTAssertNotEqual(try local(wire.merging(["title": "Other"]) { $1 }), item)
        XCTAssertNil(try local(["shared": ["library": "x"]]).shared, "never read from a reply")
        XCTAssertEqual(item.route, .item(7))
        XCTAssertEqual(Route.item(7).resolved, .item(7))
    }

    // MARK: Guards

    func testNoRequestIsMadeForASharedId() async throws {
        let id = try await shared().id
        SharedItemsHTTP.lock.withLock { SharedItemsHTTP.asked = [] }
        let api = PlurxAPI(origin: "https://b.test", testTransport: SharedItemsHTTP.session)
        let calls: [(String, () async throws -> Void)] = [
            ("item", { _ = try await api.item(id) }),
            ("watched", { _ = try await api.setWatched(itemId: id, watched: true) }),
            ("watchlist on", { try await api.setListed(itemId: id, list: "watchlist", listed: true) }),
            ("watchlist off", { try await api.setListed(itemId: id, list: "watchlist", listed: false) }),
            ("annotations", { _ = try await api.annotations(itemId: id) }),
            ("get it back", { _ = try await api.getItBack(itemId: id) }),
            ("offload status", { _ = try await api.offloadStatus(itemId: id) }),
            ("reading", { _ = try await api.readingState(itemId: id, fileId: 1) }),
            ("binge", { _ = try await api.bingeShow(id) }),
            ("progress", { _ = try await api.progress(itemId: id, positionMs: 1, durationMs: 2) }),
            ("file", { let _: CaptionHTTPReply<CaptionOptions> = try await api.caption("files/-1/subtitle-translation/options") }),
        ]
        for (name, call) in calls {
            do { try await call(); XCTFail(name + " was sent") }
            catch { guard case APIError.badURL = error else { XCTFail("\(name): \(error)"); continue } }
        }
        XCTAssertEqual(SharedItemsHTTP.paths, [])
        XCTAssertThrowsError(try PlaybackFileContext.local(id))
    }

    func testTheHomeBandDoesNotAskForASharedTitleByNumber() async throws {
        let item = try await shared()
        let presentation = HomeFeaturePresentation()
        presentation.requestPlay(item.id, capabilities: nil)
        XCTAssertNil(presentation.request)
        presentation.requestPlay(7, capabilities: nil)
        XCTAssertEqual(presentation.requestedItemID, 7)
    }

    func testASharedCardOpensAndPlaysOnItsOwnPage() async throws {
        let item = try await shared()
        let reference = library.identity.reference("7")
        XCTAssertEqual(item.route, .sharedItem(reference, library))
        XCTAssertEqual(Route.item(item.id).resolved, item.route)

        let navigation = RemoteNavigationCoordinator()
        navigation.requestPlayback(itemID: item.id)
        XCTAssertNil(navigation.requestedPlaybackItem)
        XCTAssertNil(navigation.paths[.home])
        navigation.requestPlayback(item, fromStart: true)
        XCTAssertEqual(navigation.paths[.home], [item.route])
        XCTAssertNil(navigation.consumePlaybackRequest(library.identity.reference("8")))
        XCTAssertEqual(navigation.consumePlaybackRequest(reference), .init(reference: reference, fromStart: true))
        XCTAssertNil(navigation.consumePlaybackRequest(reference), "taken once")
        navigation.requestPlayback(item)
        navigation.resetIdentity()
        XCTAssertNil(navigation.consumePlaybackRequest(reference), "not for the next sign-in")
        navigation.requestPlayback(try local())
        XCTAssertTrue(navigation.consumePlaybackRequest(7))
    }

    func testARestoredPageKeepsItsReferenceAndAForgottenIdSaysSo() async throws {
        let item = try await shared()
        let route = item.route
        Session.shared.setCredentials(origin: "https://b.test", token: "viewer-two")
        XCTAssertEqual(route.resolved, route)
        XCTAssertEqual(Route.item(item.id).resolved, .item(item.id), "TitleDestination explains it")
    }

    func testTheCardMenuOffersOnlyWhatASharedTitleCanDo() async throws {
        let halfway = try await shared(7, ["watch": ["position_ms": 1_800_000, "duration_ms": 3_600_000, "watched": false]])
        XCTAssertEqual(TitleQuickAction.actions(for: halfway, onWatchlist: false), [.play(resumes: true), .details, .watched(true)])
        let show = try await shared(8, kind: "show")
        XCTAssertEqual(TitleQuickAction.actions(for: show, onWatchlist: false), [.details])
    }

    func testMarkingASharedCardWritesToTheSharedRouteOnly() async throws {
        let item = try await shared()
        let model = AppModel(startServices: false, makeAPI: { PlurxAPI(origin: $0, testTransport: SharedItemsHTTP.session) })
        model.sharedLibraryClient = { try SharedLibraryClient(testTransport: SharedItemsHTTP.session) }
        model.hubs.continueWatching = [item, try local()]
        SharedItemsHTTP.respond = { request in
            guard request.url!.path.hasSuffix("/watched") else { return (404, "application/json", Data("{}".utf8)) }
            return (200, "application/json", Data(#"{"updated":1,"watch":{"position_ms":0,"watched":true,"sequence":1,"updated_at_ms":1000}}"#.utf8))
        }
        SharedItemsHTTP.lock.withLock { SharedItemsHTTP.asked = [] }
        var published: [Item] = []
        let changes = model.titleChanges.sink { published.append($0) }
        await model.markWatched(item, watched: true)
        await model.setOnWatchlist(item, listed: true)
        changes.cancel()
        XCTAssertEqual(published.map(\.id), [item.id])
        XCTAssertEqual(published.first?.watch?.watched, true)
        XCTAssertNil(model.titleActionError)
        XCTAssertFalse(model.watchlistIDs.contains(item.id))
        XCTAssertEqual(SharedItemsHTTP.paths.filter { $0.contains("items/") },
                       ["/api/v1/shared/imports/\(library.identity.importId)/items/7/watched"])
    }

    // MARK: Drawing

    /// More cards than are read at once: every one gets its picture.
    func testEveryCardOfASharedRowIsDrawn() async throws {
        let picture = UIGraphicsImageRenderer(size: CGSize(width: 60, height: 90)).image {
            UIColor(red: 0.2, green: 0.4, blue: 0.38, alpha: 1).setFill(); $0.fill(CGRect(x: 0, y: 0, width: 60, height: 90))
        }.pngData()!
        let letters = ["A", "B", "C", "D", "E", "F", "G"]
        var items = try await titles(letters.enumerated().map { index, letter in
            try wire(index + 1, ["year": 2023, "resolution": 2160,
                                 "watch": ["position_ms": 1_800_000, "duration_ms": 3_600_000, "watched": index == 1],
                                 "art": [["kind": "poster", "variant": "w300", "url": artURL(letter)]], "poster_url": artURL(letter)])
        }).compactMap { SharedItems.shared.item($0, in: library) }
        items.insert(try local(["year": 2020, "resolution": 1080]), at: 2)
        SharedItemsHTTP.lock.withLock { SharedItemsHTTP.asked = [] }
        SharedItemsHTTP.respond = { request in
            Thread.sleep(forTimeInterval: 0.05)
            guard request.url!.path.contains("/art/") else { return (404, "application/json", Data("{}".utf8)) }
            return (200, "image/png", picture)
        }
        let window = try show(items: items)
        let deadline = Date().addingTimeInterval(20)
        while SharedItemsHTTP.paths.count < letters.count, Date() < deadline { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertEqual(Set(SharedItemsHTTP.paths), Set(letters.map(artURL)))
        try await Task.sleep(for: .milliseconds(500))
        try snapshot(window, "shared-cards")
    }

    private func show(items: [Item]) throws -> UIWindow {
        // Encore is drawn in Marquee's colours, so progress is amber here.
        UserDefaults.standard.set("marquee", forKey: "plurx.theme")
        let model = AppModel(startServices: false)
        model.theme = .marquee
        let page = VStack(alignment: .leading, spacing: 30) {
            EncoreFrom(serverName: "Juniper")
            EncoreFrom(serverName: "Juniper", quiet: true)
            LazyVGrid(columns: [GridItem(.adaptive(minimum: SharedLibraryMetrics.posterWidth), alignment: .top)], alignment: .leading, spacing: 20) {
                ForEach(items) { PosterCard(item: $0, width: SharedLibraryMetrics.posterWidth) }
            }
            Spacer()
        }
        .padding(20)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Palette.bg.ignoresSafeArea())
        .environment(\.encoreSharedMarks, true)
        .encoreEnvironment(true)
        .environmentObject(model).environmentObject(RemoteNavigationCoordinator())
        let controller = UIHostingController(rootView: page)
        controller.overrideUserInterfaceStyle = .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.rootViewController = controller
        window.makeKeyAndVisible()
        windows.append(window)
        return window
    }

    /// Set ENCORE_SNAPSHOT_DIR (TEST_RUNNER_ENCORE_SNAPSHOT_DIR for xcodebuild)
    /// to keep the picture.
    private func snapshot(_ window: UIWindow, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["ENCORE_SNAPSHOT_DIR"], !directory.isEmpty else { return }
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        #if os(tvOS)
        let device = "atv"
        #else
        let device = UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "ios"
        #endif
        try image.pngData()?.write(to: URL(fileURLWithPath: directory).appendingPathComponent("\(device)-\(name).png"))
    }
}

import XCTest
@testable import plurx

/// Home library placement and the Shortcuts row
/// (docs/features/HOME-LIBRARY-PLACEMENT.md).
final class HomeLayoutTests: XCTestCase {
    private let share = "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9"

    private func document() throws -> HomeLayoutDocument {
        let json = """
        {"entries":[{"key":"shortcuts","hidden":false},{"key":"continue_watching","hidden":false},
                    {"key":"library:1","hidden":false},{"key":"library:4","hidden":true},
                    {"key":"\(share)","hidden":true},{"key":"row:12","hidden":true}],
         "shortcuts":["library:4","\(share)","dest:live_tv"],
         "libraries":[
           {"key":"library:1","scope":"local","library_id":1,"name":"Movies","kind":"movies","place":"row"},
           {"key":"library:4","scope":"local","library_id":4,"name":"Home videos","kind":"homevideos","place":"shortcut"},
           {"key":"\(share)","scope":"shared","import_id":"6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01","library_id":"9",
            "source_name":"Lakehouse","place":"shortcut"}],
         "destinations":["dest:live_tv","dest:recordings","dest:channels"],
         "source":"user",
         "rows":[{"id":12,"title":"Date night","scope":"private","matching":3}],
         "can_manage_household":false,"is_admin":false}
        """
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(HomeLayoutDocument.self, from: Data(json.utf8))
    }

    private func draft() throws -> HomeLayoutDraft {
        let document = try document()
        return HomeLayoutDraft(entries: document.entries, shortcuts: document.shortcuts)
    }

    private func hidden(_ body: HomeLayoutBody, _ key: String) -> Bool? {
        body.entries.first { $0.key == key }?.hidden
    }

    func testLayoutDecodesAndNamesEverything() throws {
        let document = try document()
        XCTAssertEqual(document.status, "This is your own arrangement.")
        XCTAssertEqual(document.libraryGroups.map(\.title), ["On this server", "From Lakehouse"])
        XCTAssertEqual(document.libraries.last?.importId, "6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01")
        XCTAssertEqual(document.title(share, sharedNames: [:]), "Lakehouse")
        XCTAssertEqual(document.title(share, sharedNames: [share: "Documentaries"]), "Documentaries")
        XCTAssertEqual(document.title("row:12", sharedNames: [:]), "Date night")
        XCTAssertEqual(document.title("dest:channels", sharedNames: [:]), "Library channels")
        XCTAssertEqual(HomeKey.shared(share)?.importId, "6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01")
        XCTAssertEqual(HomeKey.shared(share)?.libraryId, "9")
    }

    func testPlacesFollowFromTheLayout() throws {
        let draft = try draft()
        XCTAssertEqual(draft.place("library:1"), .row)
        XCTAssertEqual(draft.place("library:4"), .shortcut)
        XCTAssertEqual(draft.place(share), .shortcut)
        XCTAssertEqual(draft.place("library:99"), .off)
        // Rows lists hidden rows, and of the libraries only those placed as rows.
        XCTAssertEqual(draft.rowKeys(libraryKeys: try document().libraryKeys),
                       ["shortcuts", "continue_watching", "library:1", "row:12"])
    }

    func testSavedBodyForEachPlace() throws {
        var draft = try draft()
        draft.setPlace(.row, for: "library:4")
        XCTAssertEqual(hidden(draft.body, "library:4"), false)
        XCTAssertFalse(draft.body.shortcuts.contains("library:4"))

        draft.setPlace(.shortcut, for: "library:1")
        XCTAssertEqual(hidden(draft.body, "library:1"), true)
        XCTAssertEqual(draft.body.shortcuts, [share, "dest:live_tv", "library:1"])

        draft.setPlace(.off, for: share)
        XCTAssertEqual(hidden(draft.body, share), true)
        XCTAssertEqual(draft.body.shortcuts, ["dest:live_tv", "library:1"])

        // Show off on a library's row turns the library off.
        draft.setShown(false, for: "library:4")
        XCTAssertEqual(draft.place("library:4"), .off)

        let encoded = try JSONSerialization.jsonObject(with: JSONEncoder().encode(draft.body)) as? [String: Any]
        XCTAssertEqual(encoded?.keys.sorted(), ["entries", "shortcuts"])
    }

    func testSetAllLibraries() throws {
        let keys = try document().libraries.map(\.key)
        var draft = try draft()
        draft.setPlace(.row, forAll: keys)
        XCTAssertEqual(keys.map { draft.place($0) }, [.row, .row, .row])
        XCTAssertEqual(draft.body.shortcuts, ["dest:live_tv"])
        draft.setPlace(.shortcut, forAll: keys)
        XCTAssertEqual(draft.body.shortcuts, ["dest:live_tv", "library:1", "library:4", share])
        XCTAssertEqual(keys.map { hidden(draft.body, $0) }, [true, true, true])
        draft.setPlace(.off, forAll: keys)
        XCTAssertEqual(keys.map { draft.place($0) }, [.off, .off, .off])
        XCTAssertEqual(draft.body.shortcuts, ["dest:live_tv"])
    }

    func testReorderingAndShortcutChoices() throws {
        let document = try document()
        var draft = try draft()
        // Entries that are not listed (libraries that are not rows) stay put.
        draft.moveRow("row:12", by: -1, libraryKeys: document.libraryKeys)
        XCTAssertEqual(draft.body.entries.map(\.key),
                       ["shortcuts", "continue_watching", "row:12", "library:4", share, "library:1"])
        draft.moveShortcut("dest:live_tv", by: -1)
        XCTAssertEqual(draft.shortcuts, ["library:4", "dest:live_tv", share])
        var features = ServerFeatures.all
        features.recordings = false
        XCTAssertEqual(draft.additions(destinations: document.destinations, rows: document.rows, features: features),
                       ["dest:channels", "row:12"])
    }

    func testTheCompatibilityEntryIsNeverSaved() {
        let draft = HomeLayoutDraft(entries: [.init(key: "libraries", hidden: false), .init(key: "next_up", hidden: false)])
        XCTAssertEqual(draft.body.entries.map(\.key), ["next_up"])
    }

    private let rows = """
    {"layout":[{"key":"shortcuts","kind":"shortcuts"},{"key":"library:1","kind":"library","library_id":1},
               {"key":"shared:abc:9","kind":"shared_library","import_id":"abc","library_id":"9","source_name":"Lakehouse"},
               {"key":"libraries","kind":"builtin"}],
     "shortcuts":[{"key":"library:4","kind":"library","library_id":4,"title":"Home videos","library_kind":"homevideos"},
                  {"key":"dest:live_tv","kind":"destination"},{"key":"dest:recordings","kind":"destination"},
                  {"key":"row:12","kind":"row","row_id":12,"title":"Date night"}],
     "rows":{}}
    """

    func testHomeRowsDrawLibrariesAndShortcutsAndIgnoreTheCompatibilityEntry() throws {
        let home = try HomeRows.decode(Data(rows.utf8))
        XCTAssertEqual(home.layout[2].shared, HomeSharedRef(key: "shared:abc:9", importId: "abc", libraryId: "9"))
        XCTAssertNil(home.layout[2].libraryId)
        XCTAssertEqual(home.shortcuts.map(\.key), ["library:4", "dest:live_tv", "dest:recordings", "row:12"])
        XCTAssertEqual(HomeSectionOrder.sections(rows: home),
                       [.shortcuts, .library(1), .shared(.init(key: "shared:abc:9", importId: "abc", libraryId: "9"))])
    }

    func testTilesSkipWhatThisViewerDoesNotHave() throws {
        let home = try HomeRows.decode(Data(rows.utf8))
        var features = ServerFeatures.all
        features.recordings = false
        let tiles = HomeTile.tiles(home.shortcuts, collections: [], shared: [:], features: features)
        // Library 4 is not one of this viewer's, and Recordings is off.
        XCTAssertEqual(tiles.map(\.key), ["dest:live_tv", "row:12"])
        XCTAssertEqual(tiles.map(\.title), ["Live TV", "Date night"])
        XCTAssertEqual(tiles.last?.target, .route(.customRow(12, title: "Date night")))
    }

    private func title(_ id: Int, _ kind: String, poster: String? = nil, backdrop: String? = nil) -> Item {
        Item(id: id, kind: kind, title: "Fixture \(id)", poster: poster, backdrop: backdrop)
    }

    func testATileShowsUpToThreePostersSkippingTitlesWithoutArtwork() {
        let items = [title(1, "movie"), title(2, "movie", poster: ""), title(3, "show", poster: "/a"),
                     title(4, "video", poster: "/v"), title(5, "book", backdrop: "/b"),
                     title(6, "audiobook", poster: "/c"), title(7, "movie", poster: "/d")]
        XCTAssertEqual(HomeTile.artwork(items).map(\.id), [3, 5, 6])
        XCTAssertEqual(HomeTile.picture(of: items[4], poster: true), "/b")
    }

    func testATileShowsOnePictureWhenItsNewestIsNotPosterArt() {
        for kind in ["video", "photo", "folder", "episode"] {
            let items = [title(1, "movie"), title(2, kind, poster: "/p", backdrop: "/w"), title(3, "movie", poster: "/a")]
            XCTAssertEqual(HomeTile.artwork(items).map(\.id), [2], kind)
            XCTAssertEqual(HomeTile.picture(of: items[1], poster: false), "/w")
        }
        XCTAssertEqual(HomeTile.artwork([title(1, "movie")]), [])
        XCTAssertEqual(HomeTile.artwork([]), [])
    }

    func testACustomRowTileCountsItsTitlesAndShowsTheirArtwork() {
        let entry = HomeLayoutEntry(key: "row:12", kind: "row", rowId: 12, title: "Date night")
        let tile = { (rows: [String: HomeRowBody]) in
            HomeTile.tiles([entry], collections: [], shared: [:], features: .all, rows: rows).first
        }
        let films = [title(1, "movie", poster: "/a")]
        XCTAssertEqual(tile(["12": HomeRowBody(total: 12, items: films)])?.detail, "12 titles")
        XCTAssertEqual(tile(["12": HomeRowBody(total: 12, items: films)])?.artwork, films)
        XCTAssertEqual(tile(["12": HomeRowBody(total: 1, items: films)])?.detail, "1 title")
        XCTAssertNil(tile([:])?.detail)
        XCTAssertEqual(tile([:])?.artwork, [])
    }

    @MainActor
    func testOnlyAFailedReadDrawsEveryLocalLibraryAsARow() {
        let model = AppModel(startServices: false)
        model.libraries = [Library(id: 1, name: "Movies", kind: "movie"), Library(id: 4, name: "Home videos", kind: "homevideos")]
        let items = [Item(id: 90, kind: "movie", title: "Fixture film")]
        model.libraryPreviews = [1: items, 4: items]

        // Still loading, with no earlier answer.
        XCTAssertEqual(model.homeSections, HomeSectionOrder.standard)

        model.homeRowsFailed = true
        XCTAssertEqual(model.homeSections, HomeSectionOrder.standard + [.library(1), .library(4)])

        // An answer already held outlives a failed refresh.
        model.homeRows = HomeRows(layout: [HomeLayoutEntry(key: "next_up", kind: "builtin", rowId: nil)], rows: [:])
        XCTAssertEqual(model.homeSections, [.nextUp])
    }
}

#if os(iOS)
import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// Answers by path: `/items/70` serves the item. Everything else is 404.
private final class EncoreTouchHTTP: URLProtocol {
    static var routes: [String: Data] = [:]
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let path = request.url?.path ?? ""
        let body = Self.routes.first { path.hasSuffix($0.key) }?.value
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: body == nil ? 404 : 200, httpVersion: nil,
                                                              headerFields: ["Content-Type": "application/json"])!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: body ?? Data("{}".utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

/// Encore's browse screens on iPhone and iPad, drawn by the shipping HomeView
/// with fixture titles and no server. Set ENCORE_SNAPSHOT_DIR
/// (TEST_RUNNER_ENCORE_SNAPSHOT_DIR for xcodebuild) to keep the pictures.
@MainActor
final class EncoreTouchScreensTests: XCTestCase {
    private var windows: [UIWindow] = []
    private var suites: [String] = []
    private let savedTheme = UserDefaults.standard.string(forKey: "plurx.theme")
    private let savedView = UserDefaults.standard.string(forKey: "plurx.libraryPresentation")
    private static let origin = "https://encore-touch.test"

    override func setUp() {
        super.setUp()
        Session.shared.setCredentials(origin: Self.origin, token: "fixture-bearer")
        UserDefaults.standard.set("marquee", forKey: "plurx.theme")
        UserDefaults.standard.removeObject(forKey: "plurx.libraryPresentation")
    }

    override func tearDown() {
        windows.forEach { $0.isHidden = true }
        windows = []
        EncoreTouchHTTP.routes = [:]
        Session.shared.setCredentials(origin: "", token: nil)
        suites.forEach { UserDefaults.standard.removePersistentDomain(forName: $0) }
        UserDefaults.standard.set(savedTheme, forKey: "plurx.theme")
        UserDefaults.standard.set(savedView, forKey: "plurx.libraryPresentation")
        UserDefaults.standard.removeObject(forKey: EncoreShellMetrics.sidebarKey)
    }

    // MARK: Fixture

    static let feature = Item(
        id: 70, kind: "episode", title: "The Crossing", year: 2024,
        overview: "The ferry strike strands Mara on the wrong side of the bay the night the harbor ledger goes missing.",
        poster: "meridian-fixture:night:poster", backdrop: "meridian-fixture:night:backdrop",
        seasonNumber: 2, episodeNumber: 4, showTitle: "Harbor Lights", runtimeMs: 3_120_000,
        watch: Watch(positionMs: 1_680_000, durationMs: 3_120_000, watched: false))

    static func film(_ id: Int, _ title: String, _ year: Int, _ resolution: Int?, art: String = "horizon", watch: Watch? = nil) -> Item {
        Item(id: id, kind: "movie", title: title, year: year, poster: "meridian-fixture:\(art):poster",
             backdrop: "meridian-fixture:\(art):backdrop", runtimeMs: 7_200_000, resolution: resolution, watch: watch)
    }

    static let films = [("Salt Road", 2026, 2160), ("The Quiet Orbit", 2026, 2160), ("Glasshouse", 2026, 1080),
                        ("Low Winter Sun", 2025, 2160), ("Cartographers", 2025, 1080), ("Ninth Bell", 2025, 2160),
                        ("Harvest Radio", 2024, 720), ("The Long Tide", 2024, 2160)].enumerated().map { index, film in
        EncoreTouchScreensTests.film(90 + index, film.0, film.1, film.2, art: ["horizon", "signal", "night"][index % 3])
    }

    private func serve<Body: Encodable>(_ body: Body, at path: String) {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        EncoreTouchHTTP.routes[path] = try? encoder.encode(body)
    }

    static func file(_ id: Int, height: Int = 2160, hdr: String? = "dolby_vision") -> MediaFile {
        MediaFile(id: id, filename: "fixture.mkv", size: 18_200_000_000, durationMs: 3_120_000, container: "mkv", videoCodec: "hevc",
                  width: height * 16 / 9, height: height, hdr: hdr, hdrFormat: hdr == nil ? nil : "Dolby Vision", bitrate: 46_000_000,
                  audioStreams: [AudioTrack(index: 1, codec: "eac3", channels: 6, language: "eng", title: "Atmos", default: true)],
                  subtitleStreams: [SubtitleStream(index: 3, codec: "subrip", language: "eng", title: nil, default: false, forced: false)])
    }

    private func fixtureModel(size: PosterSize = .medium) -> AppModel {
        serve(ItemDetail(item: Self.feature, files: [Self.file(700)]), at: "/items/70")
        let suite = "EncoreTouchScreensTests.\(UUID())"
        suites.append(suite)
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [EncoreTouchHTTP.self]
        let transport = URLSession(configuration: configuration)
        let model = AppModel(startServices: false, settings: SettingsStore(defaults: UserDefaults(suiteName: suite)!),
                             makeAPI: { _ in PlurxAPI(origin: Self.origin, testTransport: transport) })
        model.theme = .marquee
        model.phase = .ready
        model.homeLoading = false
        model.layout = .encore
        model.features = .all
        model.hasSharedLibraries = false
        model.appearance = .dark
        model.posterSize = size
        model.libraries = [Library(id: 1, name: "Movies", kind: "movie"), Library(id: 2, name: "Shows", kind: "show")]
        model.libraryPreviews = [1: Self.films]
        model.hubs = Hubs(
            continueWatching: [
                Self.feature,
                Item(id: 71, kind: "episode", title: "Ice Road", poster: "meridian-fixture:signal:poster", backdrop: "meridian-fixture:signal:backdrop",
                     seasonNumber: 1, episodeNumber: 7, showTitle: "Northfield", runtimeMs: 2_880_000,
                     watch: Watch(positionMs: 1_020_000, durationMs: 2_880_000, watched: false)),
                Self.film(72, "The Long Tide", 2024, 2160, watch: Watch(positionMs: 2_880_000, durationMs: 7_200_000, watched: false)),
                Self.film(73, "Night Ferry", 2023, 1080, art: "night", watch: Watch(positionMs: 4_080_000, durationMs: 7_200_000, watched: false)),
                Self.film(74, "Paper Lanterns", 2022, 2160, art: "signal", watch: Watch(positionMs: 6_120_000, durationMs: 7_200_000, watched: false))],
            recentlyAdded: Self.films)
        return model
    }

    // MARK: Drawing

    private struct Screen { let model: AppModel; let navigation: RemoteNavigationCoordinator; let window: UIWindow }

    private var isPad: Bool { UIDevice.current.userInterfaceIdiom == .pad }

    /// `size` is a window of its own size, for the other orientation of an iPad.
    private func show(_ tab: HomeTab = .home, model: AppModel, path: [Route] = [], size: CGSize? = nil,
                      text: DynamicTypeSize? = nil) throws -> Screen {
        let navigation = RemoteNavigationCoordinator()
        navigation.paths[tab] = path
        let home = HomeView(initialTab: tab).environmentObject(model)
            .environmentObject(navigation)
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
        let controller = UIHostingController(rootView: text.map { AnyView(home.dynamicTypeSize($0)) } ?? AnyView(home))
        controller.overrideUserInterfaceStyle = .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: size ?? scene.coordinateSpace.bounds.size)
        window.windowLevel = .alert + 1
        window.rootViewController = controller
        window.makeKeyAndVisible()
        windows.append(window)
        settle(2)
        return Screen(model: model, navigation: navigation, window: window)
    }

    private func settle(_ seconds: TimeInterval) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }

    /// Runs until `ready`; a loaded Mac can take many times the usual while.
    private func wait(_ what: String, timeout: TimeInterval = 30, until ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !ready(), Date() < deadline { settle(0.1) }
        XCTAssertTrue(ready(), what)
    }

    private func snapshot(_ screen: Screen, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["ENCORE_SNAPSHOT_DIR"], !directory.isEmpty else { return }
        let window = screen.window.rootViewController?.presentedViewController == nil ? screen.window : screen.window
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        let url = URL(fileURLWithPath: directory).appendingPathComponent("\(isPad ? "ipad" : "ios")-\(name).png")
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try image.pngData()?.write(to: url)
    }

    private static let landscape = CGSize(width: 1210, height: 834)
    private static let portrait = CGSize(width: 834, height: 1210)

    // MARK: Home

    func testHome() throws {
        let screen = try show(model: fixtureModel(), size: isPad ? Self.landscape : nil)
        try snapshot(screen, "home")
        if isPad {
            try snapshot(try show(model: fixtureModel(), size: Self.portrait), "home-portrait")
            try snapshot(try show(model: fixtureModel(), size: CGSize(width: 390, height: 834)), "home-narrow")
        } else {
            try snapshot(try show(model: fixtureModel(), text: .xxLarge), "home-large-text")
            try snapshot(try show(model: fixtureModel(), size: CGSize(width: 852, height: 393)), "home-landscape")
        }
    }

    // MARK: Library

    private static let library = LibraryCollection(id: "movie", title: "Movies", kind: "movie", libraries: [Library(id: 1, name: "Movies", kind: "movie")])

    private func serveLibrary() {
        let names = ["Afterglow", "Amber Station", "Backwater", "Cartographers", "Cold Harvest", "Driftwood", "Ember Season", "Fold Lines", "Glasshouse",
                     "Harvest Radio", "Ice Road", "Juniper", "Kestrel", "Low Winter Sun", "Marrow", "Ninth Bell", "Open Water", "Paper Lanterns",
                     "Quiet Orbit", "Rookery", "Salt Road", "Tin Stars", "Undertow", "Vespers", "Winterlong", "Yarrow", "Zephyr"]
        let titles = names.enumerated().map { index, name in
            Self.film(200 + index, name, 2026 - index % 8, [2160, 1080, 2160, 720][index % 4], art: ["night", "signal", "horizon"][index % 3])
        }
        serve(Page(items: titles, total: titles.count, offset: 0, limit: 200), at: "/libraries/1/items")
    }

    func testLibrary() throws {
        serveLibrary()
        let model = fixtureModel()
        let screen = try show(.libraries, model: model, path: [.collection(Self.library)], size: isPad ? Self.landscape : nil)
        settle(1.5)
        try snapshot(screen, "library")
        if isPad {
            try snapshot(try show(.libraries, model: model, path: [.collection(Self.library)], size: Self.portrait), "library-portrait")
        } else {
            try snapshot(try show(.libraries, model: model, path: [.collection(Self.library)], text: .xxLarge), "library-large-text")
        }
    }

    /// A page without a navigation bar still goes back from the left edge.
    func testAPageThatHidesItsBarStillSwipesBack() throws {
        serveLibrary()
        let screen = try show(.libraries, model: fixtureModel(), path: [.collection(Self.library)])
        var gesture: UIGestureRecognizer?
        wait("The page takes the swipe") {
            gesture = Self.navigation(under: screen.window.rootViewController, depth: 2)?.interactivePopGestureRecognizer
            return gesture?.delegate is SwipeBack.Controller
        }
        XCTAssertEqual(gesture?.isEnabled, true)
        XCTAssertEqual(gesture.flatMap { $0.delegate?.gestureRecognizerShouldBegin?($0) }, true)
    }

    private static func navigation(under controller: UIViewController?, depth: Int) -> UINavigationController? {
        guard let controller else { return nil }
        if let navigation = controller as? UINavigationController, navigation.viewControllers.count >= depth { return navigation }
        return controller.children.lazy.compactMap { navigation(under: $0, depth: depth) }.first
    }

    func testALetterGoesToItsTitlesOrTheNextAlong() {
        let groups = LibraryGroups.make([Self.film(1, "9 Days", 2020, nil), Self.film(2, "Backwater", 2020, nil), Self.film(3, "Marrow", 2020, nil)], sort: .title)
        XCTAssertEqual(EncoreLetterScrubber.group(for: "#", in: groups)?.items.first?.id, 1)
        XCTAssertEqual(EncoreLetterScrubber.group(for: "C", in: groups)?.items.first?.id, 3)
        XCTAssertEqual(EncoreLetterScrubber.group(for: "Z", in: groups)?.items.first?.id, 3)
        XCTAssertEqual(EncoreLetterScrubber.letter(at: 0, height: 270), "#")
        XCTAssertEqual(EncoreLetterScrubber.letter(at: 400, height: 270), "Z")
    }

    func testARowKeepsQualityOnTheArtworkAndProgressInTheLine() {
        XCTAssertEqual(EncoreTouchLandscape.line(Self.feature), "S2 · E4 · 24 min left")
        XCTAssertEqual(EncoreTouchLandscape.line(Item(id: 1, kind: "episode", title: "Ice Road", seasonNumber: 1, episodeNumber: 7, showTitle: "Northfield")),
                       "S1 · E7 · Ice Road")
        let film = Self.films[0]
        XCTAssertEqual(EncoreTitleFacts.caption(film), "2026")
        XCTAssertEqual(EncoreTitleFacts.posterBadge(film), "4K")
    }

    func testAPhoneHasThreeEvenColumnsAtMediumAndFillsItsWidth() {
        let expected: [(PosterSize, Int)] = [(.small, 4), (.medium, 3), (.large, 2), (.extraLarge, 2)]
        for (size, columns) in expected {
            let grid = EncoreGridMetrics(width: 353, wide: false, size: size)
            XCTAssertEqual(grid.columns, columns, size.label)
            XCTAssertEqual(grid.cardWidth * CGFloat(columns) + grid.spacing * CGFloat(columns - 1), 353, accuracy: CGFloat(columns))
        }
        for width: CGFloat in [770, 858, 1130, 1302] {
            for size in PosterSize.allCases {
                let grid = EncoreGridMetrics(width: width, wide: true, size: size)
                XCTAssertEqual(grid.cardWidth * CGFloat(grid.columns) + 20 * CGFloat(grid.columns - 1), width, accuracy: CGFloat(grid.columns))
                XCTAssertEqual(grid.cardWidth, size.posterWidth, accuracy: size.posterWidth * 0.35, "\(size.label) at \(width)")
            }
        }
        XCTAssertEqual(EncoreGridMetrics(width: 1130, wide: true, size: .medium).columns, 7, "As drawn")
    }
}
#endif

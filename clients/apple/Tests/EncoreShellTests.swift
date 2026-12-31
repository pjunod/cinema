import Combine
import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// The shipping HomeView under Encore, with fixture titles and no server. Set
/// ENCORE_SNAPSHOT_DIR (TEST_RUNNER_ENCORE_SNAPSHOT_DIR for xcodebuild) to keep
/// PNGs of every screen these tests draw.
@MainActor
final class EncoreShellTests: XCTestCase {
    private var windows: [UIWindow] = []

    private let savedLiveView = UserDefaults.standard.string(forKey: "plurx.liveTvView")

    override func tearDown() {
        windows.forEach { $0.isHidden = true }
        windows = []
        #if os(iOS)
        UserDefaults.standard.removeObject(forKey: EncoreShellMetrics.sidebarKey)
        #endif
        // Opening Recordings saves it as the Live TV view for the next launch.
        UserDefaults.standard.set(savedLiveView, forKey: "plurx.liveTvView")
    }

    #if os(tvOS)
    /// Holding a direction passes many cards. The band draws once, for the card
    /// focus rests on, and not for each one on the way.
    func testTheBandDrawsOnceForARunOfQuickMoves() async throws {
        let model = AppModel(startServices: false)
        // Below zero, so no details are asked for.
        let items = (1...14).map { Item(id: -$0, kind: "movie", title: "Film \($0)") }
        let row = EncoreTVHomeRow(id: "shelf:2", title: "Recently Added", content: .posters(items))
        let follower = EncoreTVFollower()
        var draws = 0
        let watching = follower.objectWillChange.sink { draws += 1 }
        defer { watching.cancel() }
        for item in items {
            if let card = follower.card { follower.leave(card) }
            follower.rest(on: .init(shelf: row.id, item: item.id), in: row, model: model)
        }
        XCTAssertEqual(draws, 0)
        try await Task.sleep(for: EncoreTVHomeMetrics.followDelay * 3)
        XCTAssertEqual(draws, 1)
        XCTAssertEqual(follower.followed?.subject.heading, "Film 14")
        XCTAssertEqual(follower.followed?.row, "Recently Added")
        // The next row reports its card before this one reports losing focus.
        follower.rest(on: .init(shelf: "shelf:4", item: -1), in: row, model: model)
        follower.leave(.init(shelf: row.id, item: -14))
        XCTAssertEqual(follower.card?.shelf, "shelf:4")
    }
    #endif

    #if os(tvOS)
    /// Rows build only the cards near the screen. A companion remote still
    /// reaches one far along, past titles that are not controls.
    func testACompanionReachesACardThatIsNotBuiltYet() throws {
        let model = fixtureModel()
        model.comingSoon = (0..<16).map { index in
            ComingSoonEntry(date: "2027-01-\(10 + index)", kind: "movie", title: "Release \(index)", detail: "Cinema",
                            hasFile: false, itemId: index == 0 || index == 14 ? 300 + index : nil)
        }
        let shell = try show(model: model)
        for index in [0, 14] {
            let key = EncoreTVHomeRow.key(model.comingSoon[index])
            XCTAssertTrue(shell.navigation.focusControl(scope: "home", key: key))
            settle(1.5)
            XCTAssertEqual(shell.navigation.focusedKey, key)
        }
    }
    #endif

    private struct Shell {
        let model: AppModel
        let navigation: RemoteNavigationCoordinator
        let window: UIWindow
        let controller: UIViewController
        #if os(tvOS)
        let probe: MarqueeFrameProbe
        #endif
    }

    private func fixtureModel() -> AppModel {
        let model = AppModel(startServices: false)
        model.phase = .ready
        model.homeLoading = false
        model.layout = .encore
        model.features = .all
        model.hasSharedLibraries = false
        model.appearance = .dark
        model.libraries = [Library(id: 1, name: "Fixture Movies", kind: "movie"), Library(id: 2, name: "Fixture Series", kind: "show")]
        let films = (0..<10).map { index in
            Item(id: 90 + index, kind: "movie", title: "Fixture film \(index + 1)", year: 2025, poster: "meridian-fixture:horizon:poster")
        }
        model.libraryPreviews = [1: films]
        model.hubs = Hubs(
            continueWatching: (0..<6).map { index in
                Item(id: 70 + index, kind: "movie", title: "Paper Lanterns \(index + 1)", year: 2026,
                     poster: "meridian-fixture:signal:poster", backdrop: "meridian-fixture:signal:backdrop",
                     runtimeMs: 7_200_000, watch: Watch(positionMs: 900_000 * (index + 1), watched: false))
            },
            nextUp: [Item(id: 8, kind: "episode", title: "After the Crossing", poster: "meridian-fixture:night:poster", showTitle: "Night Routes")],
            recentlyAdded: films)
        return model
    }

    private func show(_ tab: HomeTab = .home, model: AppModel? = nil, path: [Route] = []) throws -> Shell {
        let model = model ?? fixtureModel()
        let navigation = RemoteNavigationCoordinator()
        navigation.paths[tab] = path
        let home = HomeView(initialTab: tab).environmentObject(model)
            .environmentObject(navigation)
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
        #if os(tvOS)
        let probe = MarqueeFrameProbe()
        let controller = UIHostingController(rootView: home.environment(\.marqueeFrameProbe, probe))
        #else
        let controller = UIHostingController(rootView: home)
        #endif
        controller.overrideUserInterfaceStyle = .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        window.windowLevel = .alert + 1
        window.rootViewController = controller
        window.makeKeyAndVisible()
        windows.append(window)
        settle(2.5)
        #if os(tvOS)
        return Shell(model: model, navigation: navigation, window: window, controller: controller, probe: probe)
        #else
        return Shell(model: model, navigation: navigation, window: window, controller: controller)
        #endif
    }

    private func settle(_ seconds: TimeInterval) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }

    private func snapshot(_ shell: Shell, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["ENCORE_SNAPSHOT_DIR"], !directory.isEmpty else { return }
        let bounds = shell.window.bounds
        let image = UIGraphicsImageRenderer(bounds: bounds).image { _ in
            shell.window.drawHierarchy(in: bounds, afterScreenUpdates: true)
        }
        #if os(tvOS)
        let platform = "tv"
        #else
        let platform = UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "phone"
        #endif
        let url = URL(fileURLWithPath: directory).appendingPathComponent("encore-\(platform)-\(name).png")
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try image.pngData()?.write(to: url)
    }

    private func tabs(under controller: UIViewController) -> UITabBarController? {
        if let tabs = controller as? UITabBarController { return tabs }
        return controller.children.lazy.compactMap { self.tabs(under: $0) }.first
    }

    func testEveryRootIsDrawn() throws {
        #if os(tvOS)
        let roots: [HomeTab] = [.home, .movies, .libraries, .liveTv, .search, .settings]
        #else
        let roots: [HomeTab] = [.home, .libraries, .liveTv, .libraryChannels, .search, .settings]
        #endif
        for root in roots {
            let model = fixtureModel()
            if root == .libraries { model.hasSharedLibraries = true }
            let shell = try show(root, model: model)
            XCTAssertEqual(shell.navigation.selectedTab, root)
            try snapshot(shell, root.title.lowercased().replacingOccurrences(of: " ", with: "-"))
            shell.window.isHidden = true
        }
    }

    #if os(tvOS)
    /// One edge (ATV-03): on every screen the first thing drawn under the top
    /// bar starts 80 pt from the left. Read from the picture, so an inset added
    /// anywhere between the safe area and the content is caught.
    func testEveryScreenStartsEightyPointsFromTheLeft() throws {
        let screens: [(String, HomeTab, LiveTvBrowseView?)] = [
            ("home", .home, nil), ("movies", .movies, nil), ("libraries", .libraries, nil), ("search", .search, nil),
            ("settings", .settings, nil), ("live", .liveTv, nil), ("live-recordings", .liveTv, .recordings),
            ("live-channels", .liveTv, .channels)]
        for (name, tab, view) in screens {
            let model = fixtureModel()
            if tab == .libraries { model.hasSharedLibraries = true }
            let shell = try show(tab, model: model)
            if let view { shell.navigation.requestedLiveView = view; settle(1) }
            try snapshot(shell, "edge-" + name)
            if tab == .home {
                // Artwork fills the top of Home, so its edge is read from the
                // copy on it and from the first row's heading.
                let frames = shell.probe.frames()
                for part in ["home:eyebrow", "title:shelf:0"] {
                    XCTAssertEqual(try XCTUnwrap(frames[part], part).minX, 80, accuracy: 1, part)
                }
                let artwork = try XCTUnwrap(frames["home:artwork"])
                XCTAssertEqual(artwork, CGRect(x: 0, y: 0, width: 1920, height: EncoreTVHomeMetrics.fullArtwork))
            } else if let part = ["search": "search:line", "settings": "settings:categories"][name] {
                // Focus is on the control at the edge, and grows past it.
                XCTAssertEqual(try XCTUnwrap(shell.probe.frames()[part], part).minX, 80, accuracy: 1, part)
            } else {
                XCTAssertEqual(try leftEdge(of: shell.window, rows: 172..<960), 80, accuracy: 3, name)
            }
            shell.window.isHidden = true
        }
    }

    /// The first column in `rows` that differs from the page behind it.
    private func leftEdge(of window: UIWindow, rows: Range<Int>) throws -> CGFloat {
        let format = UIGraphicsImageRendererFormat(); format.scale = 1
        let image = UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        let picture = try XCTUnwrap(image.cgImage)
        let width = picture.width, height = picture.height
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        let context = try XCTUnwrap(CGContext(data: &bytes, width: width, height: height, bitsPerComponent: 8,
            bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(picture, in: CGRect(x: 0, y: 0, width: width, height: height))
        for x in 0..<width {
            for y in rows {
                let here = (y * width + x) * 4, page = (y * width) * 4
                // Search's field is a shade off the page, so the threshold is low.
                if (0..<3).contains(where: { abs(Int(bytes[here + $0]) - Int(bytes[page + $0])) > 1 }) { return CGFloat(x) }
            }
        }
        return .greatestFiniteMagnitude
    }
    #endif

    #if os(iOS)
    func testThePillGivesEveryPageItsRoomAndGivesItBackWithTheLayout() throws {
        guard #available(iOS 18.0, *) else { return }
        let shell = try show()
        let native = try XCTUnwrap(tabs(under: shell.controller))
        XCTAssertTrue(native.isTabBarHidden, "Encore draws its own bar")
        let pill = EncoreShellGeometry(phone: HomeTab.usesPhoneBar,
                                       compact: shell.controller.traitCollection.horizontalSizeClass == .compact,
                                       width: shell.window.bounds.width, sidebarOpen: false)
        XCTAssertEqual(native.additionalSafeAreaInsets, pill.contentInsets)
        shell.navigation.navigate(to: .item(7))
        settle(1)
        XCTAssertEqual(native.additionalSafeAreaInsets, pill.contentInsets, "The pill stays on a pushed page")
        try snapshot(shell, "pushed")
        shell.model.layout = .marquee
        settle(1)
        XCTAssertTrue(tabs(under: shell.controller) === native, "One tab view for every layout")
        XCTAssertFalse(native.isTabBarHidden)
        XCTAssertEqual(native.additionalSafeAreaInsets, .zero)
        XCTAssertEqual(shell.navigation.paths[.home], [.item(7)])
        shell.model.layout = .encore
        settle(1)
        XCTAssertTrue(native.isTabBarHidden)
        XCTAssertEqual(native.additionalSafeAreaInsets, pill.contentInsets)
        XCTAssertEqual(shell.navigation.paths[.home], [.item(7)])
    }

    func testAPageFromTheProfileButtonOpensOverTheTabItWasOpenedFrom() throws {
        let shell = try show()
        shell.navigation.navigate(to: .page(.settings))
        settle(1.5)
        XCTAssertEqual(shell.navigation.selectedTab, .home)
        XCTAssertEqual(shell.navigation.paths[.home], [.page(.settings)])
        try snapshot(shell, "settings-page")
        shell.navigation.paths[.home] = []
        shell.navigation.synchronizeRoute()
        settle(1)
        XCTAssertEqual(shell.navigation.selectedTab, .home)
    }

    func testTheSidebarStandsBesideThePage() throws {
        guard #available(iOS 18.0, *), UIDevice.current.userInterfaceIdiom == .pad else { return }
        UserDefaults.standard.set(true, forKey: EncoreShellMetrics.sidebarKey)
        let shell = try show()
        let native = try XCTUnwrap(tabs(under: shell.controller))
        let frame = native.view.convert(native.view.bounds, to: shell.window)
        XCTAssertEqual(frame.minX, EncoreShellMetrics.sidebarWidth, accuracy: 0.5)
        XCTAssertEqual(frame.maxX, shell.window.bounds.maxX, accuracy: 0.5)
        XCTAssertEqual(native.additionalSafeAreaInsets, .zero)
        try snapshot(shell, "sidebar")
    }

    /// A choice panel under Encore is a system presentation of this window,
    /// and closing it puts the remote back on the page.
    func testAChoiceIsASheetOnAPhoneAndAPopoverOnATablet() throws {
        let shell = try show(.libraries)
        shell.navigation.presentationBlocked = { false }
        shell.navigation.focusControl(scope: "libraries", key: "libraries:grouping")
        let presented = try openChoice(shell)
        XCTAssertEqual(shell.navigation.activeScope, "encore-test:choices")
        if HomeTab.usesPhoneBar {
            let sheet = try XCTUnwrap(presented.sheetPresentationController
                ?? presented.popoverPresentationController?.adaptiveSheetPresentationController)
            XCTAssertTrue(sheet.prefersGrabberVisible)
            XCTAssertEqual(presented.view.bounds.width, shell.window.bounds.width, accuracy: 0.5)
            let top = presented.view.convert(presented.view.bounds, to: nil).minY
            XCTAssertGreaterThan(top, shell.window.bounds.height / 2, "As tall as its rows, not the screen")
        } else {
            XCTAssertTrue(presented.presentationController is UIPopoverPresentationController)
            XCTAssertLessThanOrEqual(presented.view.bounds.width, EncoreChoicePresentationMetrics.popoverWidth + 0.5)
        }
        try snapshot(shell, "choice")
        shell.navigation.closeModal()
        settle(1.2)
        XCTAssertNil(shell.window.rootViewController?.presentedViewController)
        XCTAssertFalse(shell.navigation.hasOwnedModal)
        XCTAssertNotEqual(shell.navigation.activeScope, "encore-test:choices")
    }

    private func openChoice(_ shell: Shell) throws -> UIViewController {
        final class State: ObservableObject { @Published var open = false; @Published var value = "Title" }
        struct Page: View {
            @ObservedObject var state: State
            @EnvironmentObject var navigation: RemoteNavigationCoordinator
            var body: some View {
                VStack {
                    Button("Sort") {}.frame(width: 120, height: 44)
                        .remoteControl("encore-test:sort", label: "Sort") {}
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Palette.bg.ignoresSafeArea())
                .remoteScope("home")
                .remoteChoicePresentation(isPresented: $state.open, scope: "encore-test:choices") {
                    RemoteChoicePanel(scope: "encore-test:choices", title: "Sort by", choices: ["Title", "Year", "Date added", "Length"].map { name in
                        RemoteChoice(id: name, label: name, selected: name == state.value, detail: name == "Length" ? "Shortest first" : nil) { state.value = name }
                    })
                }
            }
        }
        let state = State()
        let controller = UIHostingController(rootView: Page(state: state)
            .environmentObject(shell.navigation).environmentObject(shell.model).encoreEnvironment(true))
        controller.overrideUserInterfaceStyle = .dark
        shell.navigation.selectedTab = .home
        shell.navigation.synchronizeRoute()
        shell.window.rootViewController = controller
        settle(1)
        shell.navigation.openModal(scope: "encore-test:choices", opener: "encore-test:sort") { state.open = false }
        state.open = true
        settle(1.5)
        return try XCTUnwrap(controller.presentedViewController, "The choice is a system presentation")
    }
    #endif
}

import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// The container the app uses on iOS 17 and tvOS 17, drawn on this system.
/// Each page and the bar has a hosting controller of its own there, and gets
/// only the environment it is handed.
@MainActor
final class OlderDestinationHostTests: XCTestCase {
    private final class Seen {
        var leaveRootPage: (() -> Void)?
        var marqueeTV = false
        var barIsEncore = false
        var frame = CGRect.zero
        var insets = EdgeInsets()
    }

    private struct Page: View {
        let seen: Seen
        #if os(tvOS)
        @Environment(\.leaveRootPage) private var leaveRootPage
        @Environment(\.marqueeTV) private var marqueeTV
        #endif
        var body: some View {
            GeometryReader { geometry in
                Color.clear
                    .onChange(of: geometry.frame(in: .global), initial: true) { _, frame in
                        seen.frame = frame
                        seen.insets = geometry.safeAreaInsets
                        #if os(tvOS)
                        seen.leaveRootPage = leaveRootPage
                        seen.marqueeTV = marqueeTV
                        #endif
                    }
            }
        }
    }

    private struct Bar: View {
        let seen: Seen
        @Environment(\.encoreLayout) private var encore
        var body: some View { Color.clear.onAppear { seen.barIsEncore = encore } }
    }

    private var windows: [UIWindow] = []

    override func setUp() {
        super.setUp()
        UserDefaults.standard.set(true, forKey: ViewerDestinationHost.olderContainerKey)
    }

    override func tearDown() {
        windows.forEach { $0.isHidden = true }
        windows = []
        UserDefaults.standard.removeObject(forKey: ViewerDestinationHost.olderContainerKey)
        #if os(iOS)
        UserDefaults.standard.removeObject(forKey: EncoreShellMetrics.sidebarKey)
        #endif
        super.tearDown()
    }

    private func settle(_ seconds: TimeInterval) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }

    @discardableResult
    private func show(_ layout: ViewerLayout, tab: HomeTab = .home, pushed: Bool = false,
                      navigation: RemoteNavigationCoordinator? = nil) throws -> Seen {
        let seen = Seen()
        let host = ViewerDestinationHost(
            selection: tab, layout: layout, expanded: false, chromeFocusRequested: false, accessibilityNavigation: false,
            visibleTabs: [.home, .search], recordingsAttention: 0, selectionChanged: { _ in }, standardNavigationIsPushed: pushed,
            panelDismissed: {}, root: { _ in AnyView(Page(seen: seen)) }, chrome: AnyView(Bar(seen: seen)), header: AnyView(EmptyView()))
            .environmentObject(navigation ?? RemoteNavigationCoordinator())
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        window.windowLevel = .alert + 1
        window.rootViewController = UIHostingController(rootView: host)
        window.makeKeyAndVisible()
        windows.append(window)
        settle(0.5)
        return seen
    }

    #if os(tvOS)
    /// Back on a tab's first page goes to the bar the viewer sees.
    func testAPageCanHandFocusToTheTopBar() throws {
        for layout in [ViewerLayout.marquee, .encore] {
            let navigation = RemoteNavigationCoordinator()
            let leave = try XCTUnwrap(try show(layout, tab: .search, navigation: navigation).leaveRootPage, "\(layout)")
            let before = navigation.tabFocusRevision
            leave()
            XCTAssertEqual(navigation.tabFocusRevision, before + 1, "\(layout)")
        }
        XCTAssertNil(try show(.standard, tab: .search).leaveRootPage, "The system's own bar takes it")
    }

    func testAPageKnowsItIsOnAMarqueeScreen() throws {
        XCTAssertTrue(try show(.marquee).marqueeTV)
        XCTAssertTrue(try show(.encore).marqueeTV)
        XCTAssertFalse(try show(.standard).marqueeTV)
    }

    #endif
}

#if os(tvOS)
import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// What a paired remote does to Live TV on a television, run through the
/// controls the page registers for it.
@MainActor
final class LiveTvRemoteViewTests: XCTestCase {
    private static let key = "plurx.liveTvView"

    /// The view a paired remote opens is the one Live TV opens on next time.
    func testAViewChosenFromAPairedRemoteIsRemembered() throws {
        let saved = UserDefaults.standard.string(forKey: Self.key)
        defer { UserDefaults.standard.set(saved, forKey: Self.key) }
        for layout in [ViewerLayout.standard, .encore] {
            LiveTvBrowseView.recordings.persist()
            let suite = "LiveTvRemoteViewTests.\(UUID())"
            defer { UserDefaults.standard.removePersistentDomain(forName: suite) }
            let model = AppModel(startServices: false, settings: SettingsStore(defaults: try XCTUnwrap(UserDefaults(suiteName: suite))))
            model.phase = .ready
            model.homeLoading = false
            model.layout = layout
            model.features = .all
            let navigation = RemoteNavigationCoordinator()
            let home = HomeView(initialTab: .liveTv).environmentObject(model).environmentObject(navigation)
                .environmentObject(RemotePlaybackAdapter()).environmentObject(RemoteClientModel()).environmentObject(InvitationClientModel())
            let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
            let window = UIWindow(windowScene: scene)
            window.frame = scene.coordinateSpace.bounds
            window.windowLevel = .alert + 1
            window.rootViewController = UIHostingController(rootView: home)
            window.makeKeyAndVisible()
            defer { window.isHidden = true }
            for (control, view) in [("live:guide", LiveTvBrowseView.guide), ("live:channels", .list)] {
                try press(control, navigation, "\(layout)")
                XCTAssertEqual(LiveTvBrowseView.persisted(), view, "\(control) in \(layout)")
            }
        }
    }

    private func press(_ key: String, _ navigation: RemoteNavigationCoordinator, _ context: String) throws {
        typealias Entries = [String: [String: RemoteNavigationCoordinator.Entry]]
        var entry: RemoteNavigationCoordinator.Entry?
        let deadline = Date().addingTimeInterval(20)
        while entry == nil, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.1))
            let entries = Mirror(reflecting: navigation).children.first { $0.label == "entries" }?.value as? Entries
            entry = entries?["live-tv"]?[key]
        }
        try XCTUnwrap(entry, "\(key) is not on the page in \(context)").activate()
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
    }
}
#endif

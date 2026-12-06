import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// Renders the shipping HomeView under Marquee with fixture titles, the way
/// MeridianTests renders Meridian. Set MARQUEE_SNAPSHOT_DIR
/// (TEST_RUNNER_MARQUEE_SNAPSHOT_DIR for xcodebuild) to keep PNGs.
@MainActor
final class MarqueeShellTests: XCTestCase {
    func testProductionShellRendersMarqueeHomeDark() throws { try renderHome(appearance: .dark) }
    func testProductionShellRendersMarqueeHomeLight() throws { try renderHome(appearance: .light) }

    private func renderHome(appearance: ViewerAppearance) throws {
        let model = AppModel(startServices: false)
        model.phase = .ready
        model.homeLoading = false
        model.layout = .marquee
        let previousTheme = model.theme
        defer { model.setTheme(previousTheme) }
        model.setTheme(.marquee)
        model.appearance = appearance
        model.libraries = [Library(id: 1, name: "Fixture Movies", kind: "movie"), Library(id: 2, name: "Fixture Series", kind: "show")]
        let watching = (0..<6).map { index in
            Item(id: 70 + index, kind: "movie", title: ["The Long Tide", "Night Ferry", "Paper Lanterns", "Northfield", "Harbor Lights", "Salt Road"][index],
                 year: 2026, poster: "meridian-fixture:signal:poster", backdrop: "meridian-fixture:signal:backdrop",
                 runtimeMs: 7_200_000, watch: Watch(positionMs: 900_000 * (index + 1), watched: false))
        }
        let recent = (0..<10).map { index in
            Item(id: 90 + index, kind: "movie", title: "Fixture film \(index + 1)", year: 2025, poster: "meridian-fixture:horizon:poster")
        }
        model.hubs = Hubs(
            continueWatching: watching,
            nextUp: [Item(id: 8, kind: "episode", title: "After the Crossing", poster: "meridian-fixture:night:poster", showTitle: "Night Routes")],
            recentlyAdded: recent
        )
        let root = HomeView().environmentObject(model)
            .environmentObject(RemoteNavigationCoordinator())
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
        let controller = UIHostingController(rootView: root)
        controller.overrideUserInterfaceStyle = appearance == .light ? .light : .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        window.windowLevel = .alert + 1
        window.rootViewController = controller
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        RunLoop.main.run(until: Date().addingTimeInterval(3))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        let attachment = XCTAttachment(image: image)
        attachment.name = "marquee home \(appearance.rawValue) — production shell — \(Int(window.bounds.width))x\(Int(window.bounds.height))"
        attachment.lifetime = .keepAlways
        add(attachment)
        if let directory = ProcessInfo.processInfo.environment["MARQUEE_SNAPSHOT_DIR"], !directory.isEmpty {
            #if os(tvOS)
            let platform = "tv"
            #else
            let platform = UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "phone"
            #endif
            let url = URL(fileURLWithPath: directory).appendingPathComponent("marquee-\(platform)-home-shell-\(appearance.rawValue).png")
            try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try image.pngData()?.write(to: url)
        }
    }
}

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

    #if os(tvOS)
    /// The real shell (HomeView → ViewerDestinationHost → native TabView), not
    /// a hand-composed bar plus shelves: the first row sits `barGap` below the
    /// pill, and no row's card copy is cut by the bottom of the safe area.
    func testRealShellPlacesFirstRowUnderThePillAndKeepsCopyInsideTheSafeArea() throws {
        let probe = MarqueeFrameProbe()
        try renderHome(appearance: .dark, probe: probe)
        let frames = probe.frames()
        let safe = CGRect(x: 80, y: 60, width: 1920 - 160, height: 1080 - 120)
        let pill = try XCTUnwrap(frames["pill"], "The Marquee top pill is on screen")
        let firstTitle = try XCTUnwrap(frames["title:shelf:0"], "Continue Watching is on screen")
        XCTAssertGreaterThanOrEqual(pill.minY, safe.minY - 0.5, "Pill inside the top safe inset")
        let gap = firstTitle.minY - pill.maxY
        XCTAssertGreaterThanOrEqual(gap, 16, "First row clears the pill (gap \(gap))")
        XCTAssertLessThanOrEqual(gap, MarqueeTVMetrics.barGap + 40, "No double inset between the pill and the first row (gap \(gap))")
        XCTAssertGreaterThanOrEqual(firstTitle.minX, safe.minX - 0.5, "Row title inside the side safe inset")
        var copies = 0
        for (name, copy) in frames where name.hasPrefix("copy:") && copy.minY < 1080 {
            copies += 1
            XCTAssertTrue(copy.maxY <= safe.maxY + 0.5 || copy.minY >= safe.maxY,
                          "\(name) card titles are cut by the bottom safe edge: \(copy)")
        }
        XCTAssertGreaterThan(copies, 0, "At least one row's card copy is visible")
    }
    #endif

    #if os(tvOS)
    private typealias Probe = MarqueeFrameProbe
    #else
    private typealias Probe = Never
    #endif

    private func renderHome(appearance: ViewerAppearance, probe: Probe? = nil) throws {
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
        let home = HomeView().environmentObject(model)
            .environmentObject(RemoteNavigationCoordinator())
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
        #if os(tvOS)
        let root = home.environment(\.marqueeFrameProbe, probe)
        #else
        let root = home
        #endif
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
        #if os(tvOS)
        if let probe, let directory = ProcessInfo.processInfo.environment["MARQUEE_SNAPSHOT_DIR"], !directory.isEmpty {
            let lines = probe.frames().sorted { $0.key < $1.key }.map { "\($0.key) \($0.value)" }
            try? lines.joined(separator: "\n").write(to: URL(fileURLWithPath: directory).appendingPathComponent("marquee-tv-shell-frames.txt"),
                                                  atomically: true, encoding: .utf8)
        }
        #endif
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

#if os(tvOS)
import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// Renders the Marquee tvOS Home and item-detail compositions at 1920×1080 and
/// checks that everything the first screen promises is inside the safe area.
/// Set MARQUEE_SNAPSHOT_DIR (TEST_RUNNER_MARQUEE_SNAPSHOT_DIR for xcodebuild)
/// to also write the renders as PNGs.
@MainActor
final class MarqueeLayoutTests: XCTestCase {
    private final class Frames: ObservableObject { var values: [String: CGRect] = [:] }
    private let frames = Frames()
    private var previousTheme: String?

    override func setUp() {
        super.setUp()
        previousTheme = UserDefaults.standard.string(forKey: "plurx.theme")
        UserDefaults.standard.set(ViewerTheme.marquee.rawValue, forKey: "plurx.theme")
    }

    override func tearDown() {
        if let previousTheme { UserDefaults.standard.set(previousTheme, forKey: "plurx.theme") }
        else { UserDefaults.standard.removeObject(forKey: "plurx.theme") }
        super.tearDown()
    }

    private static let safe = CGRect(x: 80, y: 60, width: 1920 - 160, height: 1080 - 120)

    private func measure(_ name: String) -> some ViewModifier { MeasureModifier(name: name, frames: frames) }

    private struct MeasureModifier: ViewModifier {
        let name: String
        let frames: Frames
        func body(content: Content) -> some View {
            content.background(GeometryReader { geometry in
                Color.clear
                    .onAppear { frames.values[name] = geometry.frame(in: .global) }
                    .onChange(of: geometry.frame(in: .global)) { _, frame in frames.values[name] = frame }
            })
        }
    }

    private func items(_ prefix: String, count: Int, progress: Bool) -> [Item] {
        (0..<count).map { index in
            Item(id: 1000 + index + (prefix == "poster" ? 100 : 0), kind: "movie",
                 title: "\(prefix.capitalized) title \(index + 1)", year: 2026,
                 runtimeMs: 6_000_000,
                 watch: progress ? Watch(positionMs: 1_000_000 * (index + 1), watched: false) : nil)
        }
    }

    private func render<V: View>(_ view: V, name: String) throws -> UIImage {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        window.windowLevel = .alert + 1
        let controller = UIHostingController(rootView: AnyView(view
            .environmentObject(RemoteNavigationCoordinator())
            .preferredColorScheme(.dark)))
        controller.overrideUserInterfaceStyle = .dark
        window.rootViewController = controller
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        RunLoop.main.run(until: Date().addingTimeInterval(1.0))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        if let directory = ProcessInfo.processInfo.environment["MARQUEE_SNAPSHOT_DIR"], !directory.isEmpty {
            let url = URL(fileURLWithPath: directory).appendingPathComponent(name + ".png")
            try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try image.pngData()?.write(to: url)
        }
        return image
    }

    private struct FocusHarness: View {
        @FocusState var focus: MarqueeCardFocus?
        let content: (FocusState<MarqueeCardFocus?>.Binding) -> AnyView
        var body: some View { content($focus) }
    }

    func testHomeShellAndRowsStayInsideTheSafeArea() throws {
        let landscape = items("landscape", count: 6, progress: true)
        let posters = items("poster", count: 9, progress: false)
        let view = FocusHarness { focus in
            AnyView(
                VStack(alignment: .leading, spacing: MarqueeTVMetrics.barGap) {
                    MarqueeTVTopBar(tabs: [.home, .libraries, .liveTv, .search, .settings],
                                    selected: .home, attention: 0, select: { _ in })
                        .frame(height: MarqueeTVMetrics.barHeight)
                        .modifier(self.measure("bar"))
                    VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
                        MarqueeTVShelf(title: "Continue Watching", shelf: "shelf:0", items: landscape,
                                       landscape: true, focus: focus, remembered: nil)
                            .modifier(self.measure("continue"))
                        MarqueeTVShelf(title: "Recently Added", shelf: "shelf:2", items: posters,
                                       focus: focus, remembered: nil)
                            .modifier(self.measure("recent"))
                    }
                    Spacer(minLength: 0)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(Palette.bg.ignoresSafeArea())
            )
        }
        _ = try render(view, name: "marquee-tv-home-dark")
        let bar = try XCTUnwrap(frames.values["bar"])
        let continueRow = try XCTUnwrap(frames.values["continue"])
        let recent = try XCTUnwrap(frames.values["recent"])
        XCTAssertGreaterThanOrEqual(bar.minY, Self.safe.minY - 0.5, "Top bar inside the top safe inset")
        XCTAssertLessThanOrEqual(continueRow.maxY, Self.safe.maxY, "Continue Watching fits on the first screen")
        XCTAssertGreaterThanOrEqual(continueRow.minX, Self.safe.minX - 0.5, "Row title inside the side safe inset")
        XCTAssertLessThan(recent.minY, 1080, "The next row is partly visible")
    }

    func testDetailFirstScreenHoldsEveryPrimaryControl() throws {
        let episodes = items("landscape", count: 8, progress: true)
        let view = FocusHarness { focus in
            AnyView(
                ScrollView {
                    MarqueeTVDetailLayout(
                        eyebrow: "Harbor Lights",
                        title: "The Crossing of the Long Night Ferry",
                        metadata: "Season 2, Episode 4 · 2024 · 52m",
                        pills: ["4K", "Dolby Vision", "Dolby Atmos 7.1"],
                        synopsis: String(repeating: "A harbour pilot returns to the port town she left twenty years ago and finds the night ferry still running. ", count: 4),
                        progress: MarqueeProgress(fraction: 0.55, label: "24m left"),
                        notice: nil,
                        background: { MarqueeTVDetailBackdrop(path: nil) },
                        actions: {
                            PrimaryButton(title: "▶  Resume · 27:14") {}
                            Button("Start over") {}.buttonStyle(TVReadableButtonStyle(prominent: false))
                            Button("Watchlist") {}.buttonStyle(TVReadableButtonStyle(prominent: false))
                            Button("More") {}.buttonStyle(TVReadableButtonStyle(prominent: false))
                        },
                        selection: {
                            MarqueeTVSelectionLine(parts: [
                                MarqueeSelectionPart(label: "Audio", value: "English · Atmos"),
                                MarqueeSelectionPart(label: "Subtitles", value: "English SDH"),
                                MarqueeSelectionPart(label: "Version", value: "4K · 1 of 2")
                            ]) {}
                            .modifier(self.measure("selection"))
                        },
                        rows: {
                            MarqueeTVShelf(title: "Season 2", shelf: "detail:children", items: episodes,
                                           landscape: true, focus: focus, remembered: nil)
                                .modifier(self.measure("episodes"))
                        },
                        info: {
                            MarqueeTVInfoSection {
                                Text("Video  HEVC Main 10 · 3840×2160 · Dolby Vision 8.1")
                                    .font(.system(size: MarqueeTVMetrics.secondary)).foregroundStyle(Palette.muted)
                            }
                        }
                    )
                    .padding(.top, 30)
                    .modifier(self.measure("page"))
                }
                .background(Palette.bg.ignoresSafeArea())
            )
        }
        _ = try render(view, name: "marquee-tv-detail-dark")
        let selection = try XCTUnwrap(frames.values["selection"])
        let episodeRow = try XCTUnwrap(frames.values["episodes"])
        XCTAssertLessThanOrEqual(selection.maxY, Self.safe.maxY, "Selection line on the first screen")
        XCTAssertGreaterThanOrEqual(selection.minX, Self.safe.minX - 0.5, "Selection line inside the side safe inset")
        XCTAssertGreaterThan(episodeRow.minY, selection.maxY, "Episodes follow the actions, reached with Down")
        XCTAssertLessThan(episodeRow.height, Self.safe.height, "An episode row fits fully on screen once scrolled to")
    }
}
#endif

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
            .environmentObject(AppModel(startServices: false))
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
        // The room kept for a logo must not push anything off the screen.
        for logo in [nil, "/api/v1/images/never-arrives.png"] {
            try assertDetailFirstScreen(logo: logo)
        }
    }

    private func assertDetailFirstScreen(logo: String?) throws {
        frames.values = [:]
        let episodes = items("landscape", count: 8, progress: true)
        let view = FocusHarness { focus in
            AnyView(
                ScrollView {
                    MarqueeTVDetailLayout(
                        eyebrow: "Harbor Lights",
                        title: "The Crossing of the Long Night Ferry",
                        logo: logo,
                        metadata: "Season 2, Episode 4 · 2024 · 52m",
                        pills: ["4K", "Dolby Vision", "Dolby Atmos 7.1"],
                        synopsis: String(repeating: "A harbour pilot returns to the port town she left twenty years ago and finds the night ferry still running. ", count: 4),
                        progress: MarqueeProgress(fraction: 0.55, label: "24m left"),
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
                        notice: {},
                        rows: {
                            MarqueeTVShelf(title: "Season 2", shelf: "detail:children", items: episodes,
                                           landscape: true, focus: focus, remembered: nil)
                                .modifier(self.measure("episodes"))
                        },
                        info: {
                            MarqueeTVInfoSection {
                                Text("Video  HEVC Main 10 · 3840×2160 · Dolby Vision 8.1")
                                    .font(.system(size: MarqueeTVMetrics.secondary)).foregroundStyle(Palette.muted)
                            } controls: {}
                        }
                    )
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

    // MARK: - Detail page in the production container

    /// The Marquee detail composition inside `DetailViewportFrame`, the scroll
    /// container the real page uses, with the shell's Marquee environment.
    private func detailPage(probe: MarqueeFrameProbe, ancestors: [Item] = []) -> some View {
        let episodes = items("landscape", count: 8, progress: true)
        return FocusHarness { focus in
            AnyView(
                DetailViewportFrame {
                    MarqueeTVDetailLayout(
                        ancestors: ancestors,
                        eyebrow: "Harbor Lights",
                        title: "The Crossing of the Long Night Ferry",
                        metadata: "Season 2, Episode 4 · 2024 · 52m",
                        pills: ["4K", "Dolby Vision", "Dolby Atmos 7.1"],
                        synopsis: String(repeating: "A harbour pilot returns to the port town she left twenty years ago and finds the night ferry still running. ", count: 4),
                        progress: MarqueeProgress(fraction: 0.55, label: "24m left"),
                        background: { MarqueeTVDetailBackdrop(path: nil).background(Color.orange) },
                        actions: {
                            // A series' Play has a caption under it, as here.
                            VStack(alignment: .leading, spacing: 8) {
                                PrimaryButton(title: "▶  Resume · 27:14") {}.marqueeProbe("detail:play")
                                Text("S2 E4").font(.system(size: MarqueeTVMetrics.secondary))
                            }
                            Button("Start over") {}.buttonStyle(TVReadableButtonStyle(prominent: false))
                                .marqueeProbe("detail:second-action")
                            Button("More") {}.buttonStyle(TVReadableButtonStyle(prominent: false))
                        },
                        selection: {
                            MarqueeTVSelectionLine(parts: [
                                MarqueeSelectionPart(label: "Audio", value: "English · Atmos"),
                                MarqueeSelectionPart(label: "Subtitles", value: "English (PGS)")
                            ]) {}
                        },
                        notice: {
                            Text("These subtitles are burned into the picture, so this title will be transcoded.")
                                .font(.system(size: MarqueeTVType.size(22, marquee: true)))
                                .foregroundStyle(Palette.muted)
                        },
                        rows: {
                            MarqueeTVShelf(title: "Season 2", shelf: "detail:children", items: episodes,
                                           landscape: true, focus: focus, remembered: nil)
                                .marqueeProbe("detail:row")
                                // The shared rows this page draws inset themselves.
                                .padding(.horizontal, screenHPad)
                        },
                        info: {
                            MarqueeTVInfoSection {
                                ForEach(["Video  HEVC Main 10 · 3840×2160 · Dolby Vision 8.1",
                                         "Audio  TrueHD Atmos 7.1 · English",
                                         "File  movie.mkv · 61.2 GB"], id: \.self) { line in
                                    Text(line).font(.system(size: MarqueeTVMetrics.secondary)).foregroundStyle(Palette.onBg)
                                }
                            } controls: {
                                Button("Tags…") {}.buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                            }
                        }
                    )
                    .padding(.bottom, 60)
                }
                .background(Palette.bg.ignoresSafeArea())
                .environment(\.marqueeTV, true)
                .environment(\.marqueeFrameProbe, probe)
            )
        }
    }

    private func capture(_ window: UIWindow, name: String) -> UIImage {
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        if let directory = ProcessInfo.processInfo.environment["MARQUEE_SNAPSHOT_DIR"], !directory.isEmpty {
            let url = URL(fileURLWithPath: directory).appendingPathComponent(name + ".png")
            try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? image.pngData()?.write(to: url)
        }
        return image
    }

    private func detailWindow(dark: Bool, probe: MarqueeFrameProbe, ancestors: [Item] = []) throws -> UIWindow {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        window.windowLevel = .alert + 1
        let controller = UIHostingController(rootView: AnyView(detailPage(probe: probe, ancestors: ancestors)
            .environmentObject(RemoteNavigationCoordinator())
            .environmentObject(AppModel(startServices: false))
            .preferredColorScheme(dark ? .dark : .light)))
        controller.overrideUserInterfaceStyle = dark ? .dark : .light
        window.rootViewController = controller
        window.makeKeyAndVisible()
        RunLoop.main.run(until: Date().addingTimeInterval(1.0))
        return window
    }

    /// Finding: the backdrop stopped 80 pt short of the right edge and 90 pt
    /// below the top. It is full-bleed now; the copy still keeps to the safe
    /// area, and what a viewer needs before Play is on the first screen.
    func testDetailBackdropIsFullBleedAndNoticeIsOnTheFirstScreen() throws {
        for dark in [true, false] {
            let probe = MarqueeFrameProbe()
            let window = try detailWindow(dark: dark, probe: probe)
            defer { window.isHidden = true }
            _ = capture(window, name: "marquee-tv-detail-page-\(dark ? "dark" : "light")")
            let frames = probe.frames()
            let backdrop = try XCTUnwrap(frames["detail:backdrop"])
            XCTAssertLessThanOrEqual(backdrop.minX, 0.5, "Backdrop reaches the left edge")
            XCTAssertGreaterThanOrEqual(backdrop.maxX, 1919.5, "Backdrop reaches the right edge")
            XCTAssertLessThanOrEqual(backdrop.minY, 0.5, "Backdrop reaches the top edge")
            let selection = try XCTUnwrap(frames["detail:selection"])
            XCTAssertGreaterThanOrEqual(selection.minX, Self.safe.minX - 0.5, "Copy keeps to the safe area")
            let notice = try XCTUnwrap(frames["detail:notice"])
            XCTAssertGreaterThan(notice.height, 0, "The cost notice is drawn")
            XCTAssertLessThanOrEqual(notice.maxY, Self.safe.maxY, "The cost notice is on the first screen")
        }
    }

    /// Finding: a season or episode page had no way to its show. The links take
    /// the eyebrow's place, and what a viewer needs before Play still fits.
    func testDetailBreadcrumbIsDrawnAndKeepsTheFirstScreen() throws {
        let probe = MarqueeFrameProbe()
        let window = try detailWindow(dark: true, probe: probe, ancestors: items("landscape", count: 2, progress: false))
        defer { window.isHidden = true }
        _ = capture(window, name: "marquee-tv-detail-breadcrumb-dark")
        let frames = probe.frames()
        let breadcrumb = try XCTUnwrap(frames["detail:breadcrumb"], "The show and season links are drawn")
        let selection = try XCTUnwrap(frames["detail:selection"])
        let notice = try XCTUnwrap(frames["detail:notice"])
        XCTAssertGreaterThan(breadcrumb.height, 0)
        XCTAssertGreaterThanOrEqual(breadcrumb.minY, Self.safe.minY - 0.5, "Links keep to the safe area")
        XCTAssertLessThan(breadcrumb.maxY, selection.minY, "Links sit above the actions")
        XCTAssertLessThanOrEqual(notice.maxY, Self.safe.maxY, "The cost notice is still on the first screen")
    }

    /// Finding: the rows started 64 pt right of the title, and Play sat higher
    /// than the buttons beside it when it had a caption.
    func testDetailRowsAndActionsLineUp() throws {
        let probe = MarqueeFrameProbe()
        let window = try detailWindow(dark: true, probe: probe)
        defer { window.isHidden = true }
        let frames = probe.frames()
        let selection = try XCTUnwrap(frames["detail:selection"])
        let row = try XCTUnwrap(frames["detail:row"])
        XCTAssertEqual(row.minX, selection.minX, accuracy: 0.5, "Rows share the header's left edge")
        let play = try XCTUnwrap(frames["detail:play"])
        let second = try XCTUnwrap(frames["detail:second-action"])
        XCTAssertEqual(play.midY, second.midY, accuracy: 2, "Buttons line up")
    }

    /// Finding: Info sat below the fold with nothing focusable. It is one
    /// focusable reading block now; moving focus to it scrolls it fully into
    /// view inside the safe area (simulated here with the same scroll call
    /// the focus engine makes).
    func testDetailInfoScrollsFullyIntoView() throws {
        let probe = MarqueeFrameProbe()
        let window = try detailWindow(dark: true, probe: probe)
        defer { window.isHidden = true }
        let initial = try XCTUnwrap(probe.frames()["detail:info"])
        XCTAssertGreaterThan(initial.maxY, Self.safe.maxY, "Info starts below the fold")
        XCTAssertLessThan(initial.height, Self.safe.height, "Info fits on one screen once scrolled to")
        // Scroll the page's own scroll view to the block, as focus would.
        func pageScrollView(_ view: UIView) -> UIScrollView? {
            if let scroll = view as? UIScrollView, scroll.contentSize.height > scroll.bounds.height + 1 { return scroll }
            for sub in view.subviews { if let found = pageScrollView(sub) { return found } }
            return nil
        }
        let scroll = try XCTUnwrap(pageScrollView(window), "The page scrolls vertically")
        let target = window.convert(initial, to: scroll)
        scroll.scrollRectToVisible(target.insetBy(dx: 0, dy: -40), animated: false)
        RunLoop.main.run(until: Date().addingTimeInterval(0.6))
        _ = capture(window, name: "marquee-tv-detail-info-dark")
        let scrolled = try XCTUnwrap(probe.frames()["detail:info"])
        XCTAssertGreaterThanOrEqual(scrolled.minY, Self.safe.minY - 0.5, "Info top inside the safe area")
        XCTAssertLessThanOrEqual(scrolled.maxY, Self.safe.maxY + 0.5, "Info bottom inside the safe area")
    }
}
#endif

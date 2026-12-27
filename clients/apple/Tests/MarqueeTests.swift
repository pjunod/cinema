import XCTest
import SwiftUI
import UIKit
@testable import plurx

@MainActor
final class MarqueeTests: XCTestCase {
    private func makeStore() throws -> (SettingsStore, UserDefaults, String) {
        let name = "MarqueeTests.\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        return (SettingsStore(defaults: defaults), defaults, name)
    }

    func testMarqueeIsSelectableInBothPickers() {
        XCTAssertTrue(ViewerLayout.allCases.contains(.marquee))
        XCTAssertTrue(ViewerTheme.allCases.contains(.marquee))
        XCTAssertEqual(ViewerLayout.marquee.rawValue, "marquee")
        XCTAssertEqual(ViewerTheme.marquee.rawValue, "marquee")
        XCTAssertEqual(ViewerLayout.marquee.label, "Marquee")
        XCTAssertEqual(ViewerTheme.marquee.label, "Marquee")
        // Existing entries keep their ids, labels and order ahead of Marquee.
        XCTAssertEqual(ViewerLayout.allCases.map(\.rawValue), ["standard", "meridian", "marquee", "encore"])
        XCTAssertEqual(ViewerTheme.allCases.prefix(4).map(\.rawValue), ["classic", "terminal", "noirr", "meridian"])
    }

    func testMarqueePersistsAndDefaultsAreUnchanged() throws {
        let (store, defaults, name) = try makeStore()
        defer { defaults.removePersistentDomain(forName: name) }
        XCTAssertEqual(store.layout, .standard, "A fresh install keeps the Standard layout")
        XCTAssertEqual(store.theme, .noirr, "A fresh install keeps the noirr theme")
        store.layout = .marquee
        store.theme = .marquee
        XCTAssertEqual(defaults.string(forKey: "plurx.layout"), "marquee")
        XCTAssertEqual(defaults.string(forKey: "plurx.theme"), "marquee")
        let restarted = SettingsStore(defaults: defaults)
        XCTAssertEqual(restarted.layout, .marquee)
        XCTAssertEqual(restarted.theme, .marquee)
        restarted.layout = .standard
        restarted.theme = .noirr
        let back = SettingsStore(defaults: defaults)
        XCTAssertEqual(back.layout, .standard, "Switching back restores Standard")
        XCTAssertEqual(back.theme, .noirr)
    }

    /// Marquee's Home has no hero, so the title a hero would hold stays on the
    /// shelf. It was dropped, and the latest thing watched was nowhere on Home.
    func testMarqueeHomeKeepsTheLatestTitleInContinueWatching() {
        let items = [1, 2, 3].map { Item(id: $0, kind: "movie", title: "Film \($0)") }
        XCTAssertEqual(HomeLayoutPolicy.continueWatchingShelfItems(items, layout: .marquee).map(\.id), [1, 2, 3])
        let besideAHero = HomeLayoutPolicy.usesFeaturedHero ? [2, 3] : [1, 2, 3]
        XCTAssertEqual(HomeLayoutPolicy.continueWatchingShelfItems(items, layout: .standard).map(\.id), besideAHero)
        XCTAssertEqual(HomeLayoutPolicy.continueWatchingShelfItems(items, layout: .meridian).map(\.id), besideAHero)
    }

    #if os(tvOS)
    /// Finding: a focused settings row's help and value were pale grey on white.
    func testAFocusedSettingsRowUsesDarkInkUnderMarqueeOnly() {
        let quiet = Color.gray
        XCTAssertEqual(TVSettingsSecondaryText.color(quiet, focused: true, marquee: true), MarqueeTVFocus.ink)
        XCTAssertEqual(TVSettingsSecondaryText.color(quiet, focused: false, marquee: true), quiet)
        XCTAssertEqual(TVSettingsSecondaryText.color(quiet, focused: true, marquee: false), quiet)
    }
    #endif

    /// A control compares its old tint with the new one. A tint that followed
    /// the stored theme made the two equal, and the old accent stayed on screen.
    func testATintTakenBeforeAThemeChangeKeepsItsOwnTheme() {
        let dark = UITraitCollection(userInterfaceStyle: .dark)
        func resolved(_ color: Color) -> UIColor { UIColor(color).resolvedColor(with: dark) }
        let before = withTheme(.noirr) { Palette.tint }
        let noirr = withTheme(.noirr) { resolved(before) }
        withTheme(.marquee) {
            XCTAssertEqual(resolved(before), noirr, "The old tint must still read as the old theme")
            XCTAssertNotEqual(resolved(Palette.tint), resolved(before), "The new tint must differ from the old one")
            XCTAssertEqual(resolved(Palette.tint), resolved(Palette.accent), "A tint is the accent")
        }
    }

    /// Home's cards are not evaluated again for a new theme, so the colours they
    /// already hold must follow it.
    func testAColourAlreadyOnScreenFollowsANewTheme() {
        let dark = UITraitCollection(userInterfaceStyle: .dark)
        func resolved(_ color: Color) -> UIColor { UIColor(color).resolvedColor(with: dark) }
        let held = withTheme(.noirr) { (Palette.accent, Palette.muted) }
        withTheme(.marquee) {
            XCTAssertEqual(resolved(held.0), resolved(Palette.accent))
            XCTAssertEqual(resolved(held.1), resolved(Palette.muted))
        }
    }

    private final class ShownTheme: ObservableObject { @Published var theme = ViewerTheme.classic }

    /// Without inputs, like a progress bar: nothing but its
    /// colour can cause it to be drawn again.
    private struct HeldBar: View {
        var body: some View { Rectangle().fill(Palette.accent).ignoresSafeArea() }
    }

    private struct ThemedRoot: View {
        @ObservedObject var shown: ShownTheme
        var body: some View { HeldBar().environment(\.viewerTheme, shown.theme) }
    }

    private func barAfterThemeChange() throws -> (before: [UInt8], after: [UInt8]) {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 200, height: 200)
        window.windowLevel = .alert + 1
        let shown = ShownTheme()
        let controller = UIHostingController(rootView: ThemedRoot(shown: shown))
        controller.overrideUserInterfaceStyle = .dark
        window.rootViewController = controller
        defer { window.isHidden = true }
        func centre() throws -> [UInt8] {
            RunLoop.main.run(until: Date().addingTimeInterval(0.4))
            let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            }
            let source = try XCTUnwrap(image.cgImage)
            var pixel = [UInt8](repeating: 0, count: 4)
            try pixel.withUnsafeMutableBytes { bytes in
                let context = try XCTUnwrap(CGContext(data: bytes.baseAddress, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                    space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
                context.draw(source, in: CGRect(x: -source.width / 2, y: -source.height / 2, width: source.width, height: source.height))
            }
            return pixel
        }
        let before = try withTheme(.classic) {
            window.makeKeyAndVisible()
            return try centre()
        }
        let after = try withTheme(.terminal) {
            shown.theme = .terminal
            return try centre()
        }
        return (before, after)
    }

    /// Finding: after a theme change, Home's progress bars and the Search glass
    /// kept the old colours until something else redrew them.
    func testAShapeAlreadyDrawnIsDrawnAgainForANewTheme() throws {
        let bar = try barAfterThemeChange()
        XCTAssertGreaterThan(bar.before[2], 200, "Classic's accent is blue")
        XCTAssertGreaterThan(bar.after[1], 200, "Terminal's accent is green")
        XCTAssertLessThan(bar.after[2], 150, "The bar kept Classic's blue")
    }

    func testUnknownStoredIdsFallBack() throws {
        let (store, defaults, name) = try makeStore()
        defer { defaults.removePersistentDomain(forName: name) }
        defaults.set("marquee-2", forKey: "plurx.layout")
        defaults.set("future-palette", forKey: "plurx.theme")
        XCTAssertEqual(store.layout, .standard)
        XCTAssertEqual(store.theme, .noirr)
    }

    func testLayoutAndThemeAreIndependent() throws {
        let (store, defaults, name) = try makeStore()
        defer { defaults.removePersistentDomain(forName: name) }
        store.layout = .marquee
        store.theme = .terminal
        store.appearance = .light
        store.tvHomeLayout = .theater
        XCTAssertEqual(store.layout, .marquee)
        XCTAssertEqual(store.theme, .terminal)
        store.theme = .marquee
        store.layout = .meridian
        XCTAssertEqual(store.theme, .marquee)
        XCTAssertEqual(store.layout, .meridian)
        XCTAssertEqual(store.appearance, .light)
        XCTAssertEqual(store.tvHomeLayout, .theater, "Marquee never overwrites the Standard Home choice")
    }

    // MARK: - Contrast (WCAG 2.2, contract §2)

    private func luminance(_ color: Color, dark: Bool) -> Double {
        let traits = UITraitCollection(userInterfaceStyle: dark ? .dark : .light)
        let resolved = UIColor(color).resolvedColor(with: traits)
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        resolved.getRed(&r, green: &g, blue: &b, alpha: &a)
        func channel(_ c: CGFloat) -> Double {
            let v = Double(c)
            return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    private func ratio(_ fg: Color, _ bg: Color, dark: Bool) -> Double {
        let a = luminance(fg, dark: dark), b = luminance(bg, dark: dark)
        return (max(a, b) + 0.05) / (min(a, b) + 0.05)
    }

    /// The colour as 0xRRGGBB in the given appearance.
    private func rgb(_ color: Color, dark: Bool) -> UInt32 {
        let traits = UITraitCollection(userInterfaceStyle: dark ? .dark : .light)
        let resolved = UIColor(color).resolvedColor(with: traits)
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        resolved.getRed(&r, green: &g, blue: &b, alpha: &a)
        func byte(_ c: CGFloat) -> UInt32 { UInt32((max(0, min(1, c)) * 255).rounded()) }
        return byte(r) << 16 | byte(g) << 8 | byte(b)
    }

    private func hex(_ value: UInt32) -> String { String(format: "#%06X", value) }

    /// Contract §2, exactly: Marquee's neutrals, Cinema's accent trio and the
    /// shared status colours in both appearances.
    func testMarqueePaletteIsTheContractsHexValues() {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        UserDefaults.standard.set(ViewerTheme.marquee.rawValue, forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        let expected: [(String, Color, UInt32, UInt32)] = [
            ("bg", Palette.bg, 0x0E0F13, 0xF7F8FA),
            ("surface", Palette.surface, 0x16181D, 0xFFFFFF),
            ("raised", Palette.surfaceHi, 0x1F2128, 0xECEEF2),
            ("border", Palette.outline, 0x2D3039, 0xDCDFE5),
            ("text", Palette.onBg, 0xEEEFF2, 0x1B1D23),
            ("text-2", Palette.muted, 0xB0B3BC, 0x555A66),
            ("accent", Palette.accentFill, 0xE8B04A, 0xE0A12E),
            ("on-accent", Palette.onAccent, 0x16181D, 0x16181D),
            ("accent-text", Palette.accent, 0xE8B04A, 0x7A4F00),
            ("ok", StatusPalette.color(.ok), 0x4CC38A, 0x18794E),
            ("warn", StatusPalette.color(.warn), 0xF0B429, 0x8A5A00),
            ("danger", StatusPalette.color(.danger), 0xF2766B, 0xC5312A),
            ("info", StatusPalette.color(.info), 0x6CA8F0, 0x1D5FBF)
        ]
        for (name, color, dark, light) in expected {
            XCTAssertEqual(hex(rgb(color, dark: true)), hex(dark), "dark \(name)")
            XCTAssertEqual(hex(rgb(color, dark: false)), hex(light), "light \(name)")
        }
    }

    /// Contract §5: TV focus is white in both appearances, never amber, and
    /// the ink drawn on it stays readable.
    func testMarqueeTVFocusIsWhiteInBothAppearances() {
        for dark in [true, false] {
            XCTAssertEqual(hex(rgb(MarqueeTVFocus.fill, dark: dark)), "#FFFFFF")
            XCTAssertGreaterThanOrEqual(ratio(MarqueeTVFocus.ink, MarqueeTVFocus.fill, dark: dark), 4.5)
            XCTAssertNotEqual(rgb(MarqueeTVFocus.fill, dark: dark), 0xE8B04A)
            XCTAssertNotEqual(rgb(MarqueeTVFocus.fill, dark: dark), 0xE0A12E)
        }
    }

    /// Reference §3: on a Marquee TV screen nothing is under 23 pt; elsewhere
    /// a shared component keeps the size it has always had.
    func testMarqueeTVTextIsNeverUnderTwentyThree() {
        // Every size the shared TV components ask for today, and a margin.
        for base in stride(from: CGFloat(10), through: 40, by: 1) {
            XCTAssertGreaterThanOrEqual(MarqueeTVType.size(base, marquee: true), 23, "Marquee TV text at \(base) pt")
            XCTAssertEqual(MarqueeTVType.size(base, marquee: false), base, "Other layouts keep \(base) pt")
        }
        for size in [MarqueeTVMetrics.title, MarqueeTVMetrics.section, MarqueeTVMetrics.body, MarqueeTVMetrics.secondary] {
            XCTAssertGreaterThanOrEqual(size, 23)
        }
        XCTAssertEqual(MarqueeTVMetrics.secondary, 23)
        XCTAssertEqual(MarqueeTVMetrics.body, 29)
        #if os(tvOS)
        // The fact labels were 19 pt; on Marquee they are raised with the rest.
        XCTAssertGreaterThanOrEqual(MarqueeTVType.size(FactMetrics.labelSize, marquee: true), 23)
        XCTAssertEqual(MarqueeTVType.size(FactMetrics.labelSize, marquee: false), 19)
        #endif
    }

    #if os(tvOS)
    /// Contract: player chrome on a dark scrim, nothing translucent, pills
    /// never on unscrimmed video. Over the worst case, pure white video, the
    /// band behind the header keeps every text and pill pair at 4.5:1.
    func testMarqueePlayerHeaderBandHoldsContrastOverWhiteVideo() {
        func linear(_ v: Double) -> Double { v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4) }
        func luminance(_ r: Double, _ g: Double, _ b: Double) -> Double {
            0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }
        func over(_ top: (Double, Double, Double), _ alpha: Double, _ under: (Double, Double, Double)) -> (Double, Double, Double) {
            (top.0 * alpha + under.0 * (1 - alpha), top.1 * alpha + under.1 * (1 - alpha), top.2 * alpha + under.2 * (1 - alpha))
        }
        func contrast(_ a: (Double, Double, Double), _ b: (Double, Double, Double)) -> Double {
            let la = luminance(a.0, a.1, a.2), lb = luminance(b.0, b.1, b.2)
            return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
        }
        func components(_ color: Color) -> (Double, Double, Double) {
            let v = rgb(color, dark: true)
            return (Double(v >> 16 & 0xFF) / 255, Double(v >> 8 & 0xFF) / 255, Double(v & 0xFF) / 255)
        }
        let white = (1.0, 1.0, 1.0)
        let band = over((0, 0, 0), MarqueePlayerScrim.bandOpacity, white)
        XCTAssertGreaterThanOrEqual(contrast(white, band), 4.5, "title and pills")
        XCTAssertGreaterThanOrEqual(contrast(over(white, TVPlayerChromeMetrics.subtitleOpacity, band), band), 4.5, "subtitle line")
        for role in [StatusPalette.Role.ok, .warn, .info, .danger] {
            let tint = components(StatusPalette.onScrim(role))
            // The badge draws its label on a 16 % tint of its own colour.
            let chip = over(tint, 0.16, band)
            XCTAssertGreaterThanOrEqual(contrast(tint, chip), 4.5, "\(role) badge")
        }
    }
    #endif

    func testMarqueeTextPairsMeetContrast() {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        UserDefaults.standard.set(ViewerTheme.marquee.rawValue, forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        let surfaces: [(String, Color)] = [("bg", Palette.bg), ("surface", Palette.surface), ("raised", Palette.surfaceHi)]
        let texts: [(String, Color)] = [
            ("text", Palette.onBg), ("text-2", Palette.muted), ("accent-text", Palette.accent),
            ("ok", StatusPalette.color(.ok)), ("warn", StatusPalette.color(.warn)),
            ("danger", StatusPalette.color(.danger)), ("info", StatusPalette.color(.info))
        ]
        for dark in [true, false] {
            let mode = dark ? "dark" : "light"
            for (textName, text) in texts {
                for (surfaceName, surface) in surfaces {
                    let value = ratio(text, surface, dark: dark)
                    XCTAssertGreaterThanOrEqual(value, 4.5, "\(mode) \(textName) on \(surfaceName): \(value)")
                }
            }
            // Fills and the ink drawn on them.
            XCTAssertGreaterThanOrEqual(ratio(Palette.onAccent, Palette.accentFill, dark: dark), 4.5, "\(mode) on-accent on accent")
            XCTAssertGreaterThanOrEqual(ratio(Palette.buttonInk, Palette.accent, dark: dark), 4.5, "\(mode) button ink on accent")
            // TV focus: bg ink on an onBg fill.
            XCTAssertGreaterThanOrEqual(ratio(Palette.bg, Palette.onBg, dark: dark), 4.5, "\(mode) focused ink")
            // Selected tab: accent-text on raised (contract §4).
            XCTAssertGreaterThanOrEqual(ratio(Palette.accent, Palette.surfaceHi, dark: dark), 4.5, "\(mode) selected tab")
        }
        // Player chrome sits on a dark scrim in every appearance.
        for (name, role) in [("ok", StatusPalette.Role.ok), ("warn", .warn), ("info", .info), ("danger", .danger)] {
            let value = ratio(StatusPalette.onScrim(role), Palette.playerChrome, dark: true)
            XCTAssertGreaterThanOrEqual(value, 4.5, "\(name) on player scrim: \(value)")
        }
    }

    /// `top` at `opacity` over an opaque ground, as the screen composites it.
    private func over(_ top: Color, _ opacity: Double, _ ground: Color, dark: Bool) -> Color {
        let a = rgb(top, dark: dark), b = rgb(ground, dark: dark)
        func mix(_ shift: UInt32) -> Double {
            (Double(a >> shift & 0xFF) * opacity + Double(b >> shift & 0xFF) * (1 - opacity)) / 255
        }
        return Color(red: mix(16), green: mix(8), blue: mix(0))
    }

    @discardableResult
    private func withTheme<T>(_ theme: ViewerTheme, _ body: () throws -> T) rethrows -> T {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        UserDefaults.standard.set(theme.rawValue, forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        return try body()
    }

    /// The palette passing on its own is not enough: shared screens also fade
    /// text and draw it on accent fills. Each is measured as composited.
    func testMarqueeFadedAndFilledTextMeetsContrast() {
        withTheme(.marquee) {
            for dark in [true, false] {
                let mode = dark ? "dark" : "light"
                for (name, ground) in [("bg", Palette.bg), ("surface", Palette.surface), ("raised", Palette.surfaceHi)] {
                    for asked in [0.5, 0.62, 0.68] {
                        XCTAssertGreaterThanOrEqual(ratio(Palette.quietText(asked), ground, dark: dark), 4.5, "\(mode) quiet text \(asked) on \(name)")
                    }
                    // A button's value, at rest: faded ink on the 12 % and 20 % fills.
                    for fill in [0.12, 0.2] {
                        let button = over(Palette.onBg, fill, ground, dark: dark)
                        let value = over(Palette.onBg, Palette.textOpacity(0.62), button, dark: dark)
                        XCTAssertGreaterThanOrEqual(ratio(value, button, dark: dark), 4.5, "\(mode) button value on \(name), fill \(fill)")
                    }
                    XCTAssertGreaterThanOrEqual(ratio(EnhancementPalette.goldText, ground, dark: dark), 4.5, "\(mode) Dolby Vision fact on \(name)")
                }
                let focused = over(MarqueeTVFocus.ink, Palette.textOpacity(0.62), MarqueeTVFocus.fill, dark: dark)
                XCTAssertGreaterThanOrEqual(ratio(focused, MarqueeTVFocus.fill, dark: dark), 4.5, "\(mode) focused button value")
                XCTAssertGreaterThanOrEqual(ratio(Palette.accentInk, Palette.accent, dark: dark), 4.5, "\(mode) label on an accent fill")
            }
            XCTAssertEqual(Palette.rowOpacity(available: false, faded: 0.55), 1)
        }
    }

    /// The strongest ink in the middle of a drawn control against its most
    /// common colour, read from the screen. Drawn, because the system chooses
    /// some of these colours and a palette sum cannot see that.
    private func drawnContrast<V: View>(dark: Bool, _ view: V) throws -> CGFloat {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.overrideUserInterfaceStyle = dark ? .dark : .light
        let host = UIHostingController(rootView: view.frame(maxWidth: .infinity, maxHeight: .infinity).background(Palette.bg).ignoresSafeArea())
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        window.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.4))
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let size = window.bounds.size
        let image = UIGraphicsImageRenderer(size: size, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        let source = try XCTUnwrap(image.cgImage)
        let box = CGRect(x: size.width / 2 - 40, y: size.height / 2 - 10, width: 80, height: 20)
        var pixels = [UInt8](repeating: 0, count: 80 * 20 * 4)
        let context = try XCTUnwrap(CGContext(data: &pixels, width: 80, height: 20, bitsPerComponent: 8, bytesPerRow: 320,
                                              space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(try XCTUnwrap(source.cropping(to: box)), in: CGRect(x: 0, y: 0, width: 80, height: 20))
        var counts: [Int: Int] = [:]
        for i in stride(from: 0, to: pixels.count, by: 4) { counts[Int(pixels[i]) << 16 | Int(pixels[i + 1]) << 8 | Int(pixels[i + 2]), default: 0] += 1 }
        func color(_ rgb: Int) -> Color {
            Color(.sRGB, red: Double(rgb >> 16) / 255, green: Double(rgb >> 8 & 255) / 255, blue: Double(rgb & 255) / 255)
        }
        let ground = color(try XCTUnwrap(counts.max { $0.value < $1.value }).key)
        return counts.keys.map { ratio(color($0), ground, dark: dark) }.max() ?? 1
    }

    /// Controls whose label sits on the gold, or used to be drawn in a
    /// viewer-chosen colour, as the app draws them.
    func testMarqueeControlsReadAsDrawn() throws {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        UserDefaults.standard.set(ViewerTheme.marquee.rawValue, forKey: key)
        for dark in [true, false] {
            var measured: [(String, CGFloat)] = []
            // Two buttons: a television focuses the first, so the second, in
            // the middle of the screen, is at rest.
            measured.append(("prominent", try drawnContrast(dark: dark, ZStack {
                VStack { Button("First") {}.buttonStyle(.accentProminent); Spacer() }
                Button("MMMMMMMM") {}.buttonStyle(.accentProminent)
            })))
            for tint in ["amber", "green"] {
                measured.append(("tag \(tint)", try drawnContrast(dark: dark, TagChip(tag: PlurxTag(id: 1, name: "MMMMMMMMMM", color: tint)))))
            }
            #if os(iOS)
            measured.append(("detail", try drawnContrast(dark: dark, Button("MMMMMMMM") {}.buttonStyle(IOSDetailPrimaryActionButtonStyle()))))
            #endif
            for (name, value) in measured {
                XCTAssertGreaterThanOrEqual(value, 4.5, "\(name), dark=\(dark)")
            }
        }
    }

    /// A menu opened from the player sits on the system's own background, so
    /// it must not keep the dark appearance its button was given.
    func testChromeMenusReturnToTheAppsAppearance() throws {
        final class Seen { var chrome: ColorScheme?; var menu: ColorScheme? }
        struct Probe: View {
            @Environment(\.colorScheme) private var scheme
            let report: (ColorScheme) -> Void
            var body: some View { report(scheme); return Color.clear }
        }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        for (theme, expected) in [(ViewerTheme.marquee, ColorScheme.dark), (.noirr, .light)] {
            let seen = Seen()
            withTheme(theme) {
                let window = UIWindow(windowScene: scene)
                window.rootViewController = UIHostingController(rootView: ZStack {
                    Probe { seen.chrome = $0 }
                    Probe { seen.menu = $0 }.ownGround()
                }.marqueeDarkGround().environment(\.colorScheme, .light))
                window.isHidden = false
                window.layoutIfNeeded()
                RunLoop.main.run(until: Date().addingTimeInterval(0.2))
                window.isHidden = true
            }
            XCTAssertEqual(seen.chrome, expected, theme.rawValue)
            XCTAssertEqual(seen.menu, .light, theme.rawValue)
        }
    }

    /// The helpers change nothing outside Marquee.
    func testOtherThemesKeepTheirFades() {
        for theme in ViewerTheme.allCases where theme != .marquee {
            withTheme(theme) {
                XCTAssertEqual(Palette.textOpacity(0.62), 0.62, theme.rawValue)
                XCTAssertEqual(Palette.rowOpacity(available: false, faded: 0.55), 0.55, theme.rawValue)
                XCTAssertEqual(Palette.rowOpacity(available: true, faded: 0.55), 1, theme.rawValue)
                XCTAssertEqual(Palette.accentInk, .white, theme.rawValue)
                XCTAssertEqual(EnhancementPalette.goldText, EnhancementPalette.gold, theme.rawValue)
                XCTAssertEqual(Palette.quietText(0.5), Palette.onBg.opacity(0.5), theme.rawValue)
            }
        }
    }

    func testOtherThemesKeepAccentAsFill() {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        for theme in ViewerTheme.allCases where theme != .marquee {
            UserDefaults.standard.set(theme.rawValue, forKey: key)
            for dark in [true, false] {
                let mode = dark ? "dark" : "light"
                XCTAssertEqual(rgb(Palette.accentFill, dark: dark), rgb(Palette.accent, dark: dark), "\(theme.rawValue) \(mode) accentFill is accent")
                XCTAssertEqual(rgb(Palette.onAccent, dark: dark), rgb(Palette.buttonInk, dark: dark), "\(theme.rawValue) \(mode) onAccent is buttonInk")
            }
        }
    }
    // MARK: - Shared components

    func testPlaybackMethodBadgeReadsTheControllerLabel() {
        XCTAssertEqual(MarqueePlaybackMethod.classify("Direct play").kind, .directPlay)
        XCTAssertEqual(MarqueePlaybackMethod.classify("Direct play · PGS overlay").kind, .directPlay)
        XCTAssertEqual(MarqueePlaybackMethod.classify("Remux · HLS").kind, .directStream)
        XCTAssertEqual(MarqueePlaybackMethod.classify("Remux · HLS").label, "Direct Stream")
        let burn = MarqueePlaybackMethod.classify("Transcode · subtitle burn-in")
        XCTAssertEqual(burn.kind, .transcode)
        XCTAssertEqual(burn.label, "Transcode · subtitle burn-in", "Transcode names its reason")
        XCTAssertEqual(burn.role, .info, "a transcode is delivery information, not a fault")
        XCTAssertEqual(burn.symbol, "info.circle.fill")
        XCTAssertEqual(burn.tone, .info, "Playback info draws the badge's tone")
        XCTAssertEqual(MarqueePlaybackMethod.classify("Transcode").label, "Transcode")
        XCTAssertEqual(MarqueePlaybackMethod.classify("Direct play").role, .ok)
        XCTAssertEqual(MarqueePlaybackMethod.classify("Remux · HLS").role, .info)
        // Every label the controller can produce maps to a badge.
        for label in ["Direct play", "Remux · HLS", "Transcode · cached", "Transcode · 1080p", "Offline · 720p · H.264 · AAC"] {
            XCTAssertFalse(MarqueePlaybackMethod.classify(label).label.isEmpty, label)
        }
    }

    func testQualityPillsAreOneFactEachAndSkipSDR() {
        let badges = [
            ItemMetadataBadge(kind: .year, symbol: "calendar", mark: "2024", accessibilityLabel: "2024"),
            ItemMetadataBadge(kind: .runtime, symbol: "clock.fill", mark: "1h 52m", accessibilityLabel: "1h 52m"),
            ItemMetadataBadge(kind: .resolution, symbol: "4k.tv.fill", mark: nil, accessibilityLabel: "4K"),
            ItemMetadataBadge(kind: .video, symbol: "film.fill", mark: "HEVC", accessibilityLabel: "HEVC"),
            ItemMetadataBadge(kind: .dynamicRange, symbol: "sun.max", mark: "DV", accessibilityLabel: "Dolby Vision"),
            ItemMetadataBadge(kind: .audio, symbol: "waveform", mark: "Atmos", accessibilityLabel: "Dolby Atmos 7.1"),
            ItemMetadataBadge(kind: .container, symbol: "archivebox", mark: "MKV", accessibilityLabel: "MKV")
        ]
        XCTAssertEqual(MarqueeQualityPills.pills(from: badges), ["4K", "Dolby Vision", "Dolby Atmos 7.1"])
        XCTAssertEqual(MarqueeQualityPills.metadataLine(from: badges), "2024 · 1h 52m")
        let sdr = [ItemMetadataBadge(kind: .dynamicRange, symbol: "sun.max", mark: "SDR", accessibilityLabel: "SDR")]
        XCTAssertEqual(MarqueeQualityPills.pills(from: sdr), [])
    }
}

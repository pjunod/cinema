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
        XCTAssertEqual(ViewerLayout.allCases.map(\.rawValue), ["standard", "meridian", "marquee"])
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
                XCTAssertEqual(luminance(Palette.accentFill, dark: dark), luminance(Palette.accent, dark: dark), accuracy: 0.0001, theme.rawValue)
                XCTAssertEqual(luminance(Palette.onAccent, dark: dark), luminance(Palette.buttonInk, dark: dark), accuracy: 0.0001, theme.rawValue)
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
        XCTAssertEqual(burn.role, .warn)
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

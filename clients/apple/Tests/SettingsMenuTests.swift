import SwiftUI
import XCTest
@testable import plurx

/// An open Apple TV settings menu is rebuilt by any SwiftUI update that
/// reaches it, and a remote press during the rebuild is lost. These two
/// comparisons are what keep an unrelated app update away from it.
@MainActor
final class SettingsMenuTests: XCTestCase {
    private func menu(selection: PlaybackQuality, value: String = "Auto") -> SettingsMenu<PlaybackQuality, Text> {
        SettingsMenu(title: "Quality", value: value, identifier: "settings-quality",
                     controlIdentifier: "settings-quality",
                     selection: Binding(get: { selection }, set: { _ in }), content: Text(value))
    }

    func testSettingsMenuIsRedrawnOnlyWhenWhatItShowsChanges() throws {
        let choices = PlaybackQuality.allCases
        let first = try XCTUnwrap(choices.first), other = try XCTUnwrap(choices.last)
        XCTAssertNotEqual(first, other)
        XCTAssertTrue(menu(selection: first) == menu(selection: first),
                      "A parent update with new closures must leave an open menu alone")
        XCTAssertFalse(menu(selection: first) == menu(selection: other), "A new selection must move the checkmark")
        XCTAssertFalse(menu(selection: first) == menu(selection: first, value: "Original"),
                       "A new value must be drawn")
    }

    func testSettingsMenuIsRedrawnForAnotherTheme() throws {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        let choice = try XCTUnwrap(PlaybackQuality.allCases.first)
        UserDefaults.standard.set(ViewerTheme.noirr.rawValue, forKey: key)
        let before = menu(selection: choice)
        UserDefaults.standard.set(ViewerTheme.meridian.rawValue, forKey: key)
        XCTAssertFalse(before == menu(selection: choice), "A theme change must recolor menus whose value stayed the same")
    }

    func testPaletteColorsAreStableWithinAThemeAndChangeWithIt() {
        let key = "plurx.theme"
        let previous = UserDefaults.standard.string(forKey: key)
        defer {
            if let previous { UserDefaults.standard.set(previous, forKey: key) }
            else { UserDefaults.standard.removeObject(forKey: key) }
        }
        UserDefaults.standard.set(ViewerTheme.noirr.rawValue, forKey: key)
        let accent = Palette.accent
        XCTAssertEqual(accent, Palette.accent, "Reading the tint again must not look like a new tint")
        XCTAssertEqual(Palette.accentFill, Palette.accentFill)
        XCTAssertNotEqual(accent, Palette.onBg)
        UserDefaults.standard.set(ViewerTheme.meridian.rawValue, forKey: key)
        XCTAssertNotEqual(accent, Palette.accent, "Another theme must redraw views that use the tint")
    }
}

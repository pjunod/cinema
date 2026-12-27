import XCTest
@testable import plurx

@MainActor
final class EncoreTests: XCTestCase {
    private func makeStore() throws -> (SettingsStore, UserDefaults, String) {
        let name = "EncoreTests.\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        return (SettingsStore(defaults: defaults), defaults, name)
    }

    func testEncoreIsOfferedInTheLayoutPicker() {
        XCTAssertTrue(ViewerLayout.allCases.contains(.encore))
        XCTAssertEqual(ViewerLayout.encore.rawValue, "encore")
        XCTAssertEqual(ViewerLayout.encore.label, "Encore")
    }

    func testEncorePersistsAndAnUnknownLayoutStillFallsBack() throws {
        let (store, defaults, name) = try makeStore()
        defer { defaults.removePersistentDomain(forName: name) }
        store.layout = .encore
        XCTAssertEqual(defaults.string(forKey: "plurx.layout"), "encore")
        XCTAssertEqual(SettingsStore(defaults: defaults).layout, .encore)
        defaults.set("a-layout-from-a-newer-build", forKey: "plurx.layout")
        XCTAssertEqual(SettingsStore(defaults: defaults).layout, .standard)
    }

    func testOnlyMarqueeAndEncoreShareTheMarqueeFamily() {
        XCTAssertEqual(ViewerLayout.allCases.filter(\.isMarqueeFamily), [.marquee, .encore])
    }

    /// Choosing a layout moves nobody: the tab, its history and the other tabs'
    /// histories are the coordinator's, which no layout replaces.
    func testChoosingAndLeavingEncoreKeepsRouteAndHistory() {
        let model = AppModel(startServices: false)
        let before = model.layout
        defer { model.setLayout(before) }
        let navigation = RemoteNavigationCoordinator()
        navigation.selectedTab = .home
        navigation.navigate(to: .item(7))
        navigation.navigate(to: .item(8))
        for layout in [ViewerLayout.encore, .standard, .encore, .marquee] {
            model.setLayout(layout)
            XCTAssertEqual(navigation.selectedTab, .home)
            XCTAssertEqual(navigation.paths[.home], [.item(7), .item(8)])
        }
    }
}

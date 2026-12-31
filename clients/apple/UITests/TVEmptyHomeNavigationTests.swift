#if os(tvOS)
import XCTest

/// Home with nothing on it: a new server, or a viewer who has watched nothing.
@MainActor
final class TVEmptyHomeNavigationTests: TVNavigationTestCase {
    /// Marquee's empty Home has nothing to focus and hides the system's tab
    /// bar, so a launch into it left the remote with nowhere to be.
    func testMarqueeLaunchOnAnEmptyHomeFocusesTheTopBar() throws { try launchOnEmptyHome(.marquee) }
    func testEncoreLaunchOnAnEmptyHomeFocusesTheScreen() throws { try launchOnEmptyHome(.encore) }

    private func launchOnEmptyHome(_ layout: ViewerLayoutChoice) throws {
        executionTimeAllowance = 240
        // A library with titles is a row on the standard Home, so this one has none.
        let server = try TVNavigationServer(itemCount: 0)
        let app = openSignIn(origin: try server.start(), layout: layout)
        defer { server.stop(); app.terminate() }
        signInToFixture(in: app)
        XCTAssertTrue(app.viewerTab("Home").waitForExistence(timeout: 45), app.debugDescription)
        app.terminate()
        app.launch()
        XCTAssertTrue(app.viewerTab("Home").waitForExistence(timeout: 45), app.debugDescription)
        let empty = app.staticTexts.matching(NSPredicate(format: "label IN %@", ["Nothing new yet", "Nothing here yet"])).firstMatch
        XCTAssertTrue(empty.waitForExistence(timeout: 20), app.debugDescription)
        let focused = app.buttons.matching(NSPredicate(format: "hasFocus == true")).firstMatch
        XCTAssertTrue(focused.waitForExistence(timeout: 5), "Nothing on screen has focus: \(app.debugDescription)")
        // And the remote reaches another tab from there.
        let live = app.viewerTab("Live TV")
        reachForSetup(live, in: app, limit: 8)
        assertFocus(live, in: app, context: "\(layout.rawValue) empty Home reaches Live TV")
    }
}
#endif

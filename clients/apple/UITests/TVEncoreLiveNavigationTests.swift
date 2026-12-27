#if os(tvOS)
import XCTest

/// Encore's Live TV with the remote: the switcher, the four views, Back.
@MainActor
final class TVEncoreLiveNavigationTests: TVNavigationTestCase {
    /// `view` fixes the view Live TV opens on; without it the saved one opens.
    private func openLiveTv(_ server: TVNavigationServer, view: String? = "list") throws -> XCUIApplication {
        var defaults = ["plurx.theme": "marquee"]
        defaults["plurx.liveTvView"] = view
        let app = openSignIn(origin: try server.start(), layout: .encore, defaults: defaults)
        signInToFixture(in: app)
        enterLiveTv(app)
        return app
    }

    private func enterLiveTv(_ app: XCUIApplication) {
        let live = app.viewerTab("Live TV")
        XCTAssertTrue(live.waitForExistence(timeout: 45), app.debugDescription)
        reachForSetup(live, in: app, limit: 8)
        remote.press(.select)
    }

    private func press(_ button: XCUIRemote.Button, reaches target: XCUIElement, _ context: String, in app: XCUIApplication) {
        remote.press(button)
        assertFocus(target, in: app, context: context)
    }

    /// Any control whose name begins so: a programme's cell, a filter.
    private func control(_ prefix: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@ AND hasFocus == true", prefix)).firstMatch
    }

    /// Recordings used to be the only view television remembered, so one visit
    /// to it made Live TV open there from then on.
    func testOnNowOpensNextTimeAfterReturningFromRecordings() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(homeTitles: true, liveLineup: true)
        let app = try openLiveTv(server, view: nil)
        defer { server.stop(); app.terminate() }
        let onNow = app.buttons["live-view-on-now"], recordings = app.buttons["live-view-recordings"]
        let row = app.buttons["live-tv-channel-4"], filter = app.buttons["chip:upcoming"]
        reachForSetup(recordings, in: app, limit: 12)
        remote.press(.select)
        XCTAssertTrue(filter.waitForExistence(timeout: 10), app.debugDescription)
        reachForSetup(onNow, in: app, limit: 8)
        remote.press(.select)
        assertFocus(row, in: app, context: "Encore On now after Recordings", timeout: 10)
        app.terminate()
        app.launch()
        enterLiveTv(app)
        assertFocus(row, in: app, context: "Encore On now opens after a restart", timeout: 15)
        XCTAssertFalse(filter.exists)
    }

    func testTheSwitcherReachesTheFourViewsAndBackLeavesThem() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(homeTitles: true, liveLineup: true)
        let app = try openLiveTv(server)
        defer { server.stop(); app.terminate() }
        let tab = app.viewerTab("Live TV")
        let row = app.buttons["live-tv-channel-4"]
        let onNow = app.buttons["live-view-on-now"], guide = app.buttons["live-view-guide"]
        let recordings = app.buttons["live-view-recordings"], channels = app.buttons["live-view-channels"]
        assertFocus(row, in: app, context: "Encore Live TV arrives on a channel", timeout: 15)
        XCTAssertFalse(app.staticTexts["Live TV"].firstMatch.exists && app.navigationBars["Live TV"].exists, "No second heading")
        press(.up, reaches: onNow, "Encore Up from the first channel", in: app)
        press(.right, reaches: guide, "Encore Guide segment", in: app)
        press(.right, reaches: recordings, "Encore Recordings segment", in: app)
        press(.right, reaches: channels, "Encore Channels segment", in: app)
        press(.right, reaches: app.buttons["live-search"], "Encore Search", in: app)
        let more = app.buttons["live-more"]
        press(.right, reaches: more, "Encore Live TV More", in: app)

        // More is a panel at the side; one Back closes it onto More.
        remote.press(.select)
        XCTAssertTrue(app.buttons["choice:favorites"].waitForExistence(timeout: 5), app.debugDescription)
        assertFocus(app.buttons["choice:favorites"], in: app, context: "Encore Live TV More opens on its first choice")
        press(.menu, reaches: more, "Encore Back restores More", in: app)
        for _ in 0..<2 { remote.press(.left) }
        for _ in 0..<2 where !guide.hasFocus { remote.press(.left) }
        assertFocus(guide, in: app, context: "Encore back to the Guide segment")

        // The guide, its time steps above it, and the cell it returns to.
        remote.press(.select)
        waitUntil("The guide takes focus", app: app, timeout: 10) { self.control("live-guide-programme:news:", in: app).exists }
        remote.press(.down)
        waitUntil("The guide moves down a channel", app: app, timeout: 5) { self.control("live-guide-programme:two:", in: app).exists }
        remote.press(.up)
        press(.up, reaches: app.buttons["live-guide-now"], "Encore time steps above the guide", in: app)
        press(.up, reaches: guide, "Encore Guide segment above the time steps", in: app)

        // Recordings lies over the guide; Back returns to the guide.
        press(.right, reaches: recordings, "Encore Recordings from the guide", in: app)
        remote.press(.select)
        XCTAssertTrue(app.buttons["chip:upcoming"].waitForExistence(timeout: 10), app.debugDescription)
        assertFocus(recordings, in: app, context: "Encore Recordings keeps its segment")
        remote.press(.down)
        waitUntil("Down enters Recordings", app: app, timeout: 5) { self.control("chip:", in: app).exists }
        remote.press(.menu)
        waitUntil("Back from Recordings returns to the guide", app: app, timeout: 10) { self.control("live-guide-programme:", in: app).exists }

        // From a root view: the tab, then Home.
        press(.menu, reaches: tab, "Encore Back from the guide reaches the tab", in: app)
        press(.down, reaches: guide, "Encore Down returns to the open view", in: app)
        press(.left, reaches: onNow, "Encore On now segment", in: app)
        remote.press(.select)
        assertFocus(row, in: app, context: "Encore On now opens on a channel")
        press(.menu, reaches: tab, "Encore Back from On now reaches the tab", in: app)
        press(.menu, reaches: app.viewerTab("Home"), "Encore Back from the tab reaches Home", in: app)
        XCTAssertTrue(app.viewerTab("Home").isSelected)
    }

    private func capture(_ name: String, _ app: XCUIApplication) {
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("PlurxNavigationCaptures")
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let path = directory.appendingPathComponent(name + ".png")
        try? app.screenshot().pngRepresentation.write(to: path)
        print("NAVIGATION_SCREENSHOT_PATH=\(path.path)")
    }
}
#endif

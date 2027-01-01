#if os(tvOS)
import XCTest

/// Home's Shortcuts row of picture tiles, driven with the remote
/// (docs/features/HOME-LIBRARY-PLACEMENT.md §2.1).
@MainActor
final class TVShortcutTilesNavigationTests: TVNavigationTestCase {
    private static let keys = ["library:1", "library:3", "dest:live_tv", "row:7"]

    func testStandardShortcutTilesFollowTheRemote() throws { try journey(.standard) }

    func testEncoreShortcutTilesFollowTheRemote() throws { try journey(.encore) }

    func testMarqueeShortcutTilesFollowTheRemote() throws { try journey(.marquee) }

    private func journey(_ layout: ViewerLayoutChoice) throws {
        let server = try TVNavigationServer(shortcutTiles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: layout)
        defer { app.terminate() }
        signInToFixture(in: app)

        let tiles = Self.keys.map { app.buttons["home-shortcut-" + $0] }
        for (key, tile) in zip(Self.keys, tiles) {
            XCTAssertTrue(tile.waitForExistence(timeout: 20), "home-shortcut-\(key): \(app.debugDescription)")
        }
        // A tile is drawn once its library's preview has arrived.
        waitUntil("Home reads the previews and their artwork", app: app, timeout: 15) {
            server.requestCount("/api/v1/images/showcase-5-backdrop.png") > 0
                && server.requestCount("/api/v1/images/showcase-1-poster.png") > 0
        }
        func resumeCard(_ title: String) -> XCUIElement {
            app.buttons.matching(NSPredicate(format: "label CONTAINS %@", title)).firstMatch
        }
        let resume = resumeCard("The Quiet Ferry"), other = resumeCard("Winter Radio")
        XCTAssertTrue(resume.waitForExistence(timeout: 15), app.debugDescription)

        // Sizes are read with focus below the row, so no tile is lifted.
        reachForSetup(resume, in: app, limit: 8)
        assertFocus(resume, in: app, context: "\(layout.rawValue) Continue watching")
        RunLoop.main.run(until: Date().addingTimeInterval(1))
        // A card's accessibility frame reaches to the outer edge of its focus
        // ring, drawn or not, on every side: this much outside the picture.
        let ring: CGFloat = layout == .standard ? 10 : 8
        let size = tiles[0].frame.size
        for (key, tile) in zip(Self.keys, tiles) {
            let frame = tile.frame, card = frame.insetBy(dx: ring, dy: ring)
            XCTAssertEqual(card.height, card.width * 9 / 16, accuracy: 2, "\(key) is 16:9: \(card)")
            XCTAssertEqual(frame.width, size.width, accuracy: 1, "\(key) width: \(frame)")
            XCTAssertEqual(frame.height, size.height, accuracy: 1, "\(key) height: \(frame)")
        }
        XCTAssertEqual(size.width, other.frame.width, accuracy: 2,
                       "A tile is as wide as a Continue watching card: tile \(size), card \(other.frame)")

        // Right across every tile, and no further.
        reachForSetup(tiles[0], in: app, limit: 8)
        for (index, key) in Self.keys.enumerated() {
            if index > 0 { remote.press(.right) }
            assertFocus(tiles[index], in: app, context: "\(layout.rawValue) tile \(key)")
            assertOnScreen(tiles[index], in: app, key)
        }
        remote.press(.right)
        RunLoop.main.run(until: Date().addingTimeInterval(1))
        assertFocus(tiles[3], in: app, context: "\(layout.rawValue) Right at the end of the row", captureOnSuccess: false)

        // Down and Up returns to the tile it left: from the end, then the second.
        // Standard's rows move by position, as its poster rows do, so straight
        // down and up. Marquee and Encore rows remember their card, so a step
        // along the row below must not change where Up lands.
        for index in [3, 1] {
            for _ in 0..<(3 - index) { remote.press(.left) }
            assertFocus(tiles[index], in: app, context: "\(layout.rawValue) before Down", captureOnSuccess: false)
            remote.press(.down)
            waitUntil("Down leaves the Shortcuts row", app: app, timeout: 5) { !tiles[index].hasFocus }
            if layout != .standard { remote.press(.left) }
            remote.press(.up)
            assertFocus(tiles[index], in: app, context: "\(layout.rawValue) Up returns to \(Self.keys[index])")
        }

        remote.press(.left)
        assertFocus(tiles[0], in: app, context: "\(layout.rawValue) library tile")
        RunLoop.main.run(until: Date().addingTimeInterval(1))
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = "shortcuts-\(layout.rawValue)"
        picture.lifetime = .keepAlways
        add(picture)

        remote.press(.select)
        let summary = app.staticTexts["library-loaded-summary"]
        XCTAssertTrue(summary.waitForExistence(timeout: 15), app.debugDescription)
        // The library keeps its own Back order; each press waits for the last.
        for _ in 0..<3 where summary.exists {
            remote.press(.menu)
            _ = summary.waitForNonExistence(timeout: 3)
        }
        XCTAssertTrue(summary.waitForNonExistence(timeout: 5), app.debugDescription)
        assertFocus(tiles[0], in: app, context: "\(layout.rawValue) Back returns to the library tile")
        assertOnScreen(tiles[0], in: app, Self.keys[0])
    }

    private func assertOnScreen(_ tile: XCUIElement, in app: XCUIApplication, _ key: String) {
        // The row may still be scrolling to the newly focused tile.
        let screen = app.windows.firstMatch.frame
        waitUntil("Focused \(key) is fully on screen, frame \(tile.frame)", app: app, timeout: 3) {
            screen.contains(tile.frame)
        }
    }
}
#endif

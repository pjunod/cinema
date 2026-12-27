#if os(tvOS)
import XCTest

/// Encore's top bar and Live TV views, driven with the remote.
@MainActor
final class TVEncoreNavigationTests: TVNavigationTestCase {
    /// One journey, one sign-in: every step starts where the last one ended.
    func testTheTopBarAndTheLiveTVViewsFollowTheRemote() throws {
        let server = try TVNavigationServer(homeTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: .encore, defaults: ["plurx.liveTvView": "list"])
        defer { app.terminate() }
        signInToFixture(in: app)
        let home = app.viewerTab("Home"), live = app.viewerTab("Live TV")
        XCTAssertTrue(home.waitForExistence(timeout: 20), app.debugDescription)
        // The fixture shares a library, so the two library tabs are one.
        XCTAssertTrue(app.viewerTab("Libraries").exists)
        for gone in ["Movies", "Shows", "Recordings", "Channels"] { XCTAssertFalse(app.viewerTab(gone).exists, gone) }

        // Up from anywhere in the page lands on the tab the viewer is on, not
        // on whichever tab is overhead.
        let card = app.buttons["A Movie 0"].firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 15), app.debugDescription)
        if home.hasFocus { remote.press(.down) }
        XCTAssertFalse(home.hasFocus)
        for _ in 0..<3 { remote.press(.right) }
        remote.press(.up)
        assertFocus(home, in: app, context: "Encore Up from the page")

        for _ in 0..<2 { remote.press(.right) }
        assertFocus(live, in: app, context: "Encore Live TV tab")
        remote.press(.select)
        let channels = app.buttons["live-view-channels"]
        XCTAssertTrue(channels.waitForExistence(timeout: 10), app.debugDescription)
        // Select already moved focus into the page, onto a channel.
        assertFocus(app.buttons["live-tv-channel-12.1"], in: app, context: "Encore Live TV content", timeout: 15)
        remote.press(.up)
        assertFocus(app.buttons["live-view-on-now"], in: app, context: "Encore Up reaches the open view")
        for _ in 0..<4 where !channels.hasFocus { remote.press(.right) }
        assertFocus(channels, in: app, context: "Encore Channels view")
        remote.press(.select)
        XCTAssertTrue(app.buttons["channel-layout"].waitForExistence(timeout: 10), app.debugDescription)
        assertFocus(channels, in: app, context: "Encore Channels keeps its segment")
        remote.press(.up)
        assertFocus(live, in: app, context: "Encore Up from the Live TV views")
        remote.press(.down)
        assertFocus(channels, in: app, context: "Encore Down returns to the open view")
        remote.press(.down)
        let entered = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in !channels.hasFocus }, object: nil)
        let result = XCTWaiter.wait(for: [entered], timeout: 5)
        XCTAssertEqual(result, .completed, "Down enters the Channels view: \(app.debugDescription)")
    }
}
#endif

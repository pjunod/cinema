#if os(tvOS)
import XCTest

/// Encore's browse screens, driven with the remote against titles that have
/// progress, a season and more than one file.
@MainActor
final class TVEncoreBrowseNavigationTests: TVNavigationTestCase {
    private func openHome(_ server: TVNavigationServer) throws -> XCUIApplication {
        let app = openSignIn(origin: try server.start(), layout: .encore, theme: "marquee")
        signInToFixture(in: app)
        return app
    }

    private func card(_ label: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", label)).firstMatch
    }

    /// Focus settles before the band follows it.
    private func waitForBand(_ text: String, in app: XCUIApplication) {
        waitUntil("The band follows focus to " + text, app: app, timeout: 5) {
            app.otherElements["home-band-browse"].staticTexts[text].exists
        }
    }

    func testHomeOpensOnResumeAndTheBandFollowsFocus() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        let resume = app.buttons["theater-play"]
        XCTAssertTrue(resume.waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(resume, in: app, context: "Encore Home arrival")
        XCTAssertEqual(server.requestCount("/api/v1/files/701/decision"), 0, "Nothing autoplays")
        remote.press(.right)
        assertFocus(app.buttons["theater-details"], in: app, context: "Encore Home Details", captureOnSuccess: false)
        remote.press(.right)
        assertFocus(app.buttons["theater-start-over"], in: app, context: "Encore Home Start over", captureOnSuccess: false)

        remote.press(.down)
        waitUntil("Down shrinks the band", app: app, timeout: 5) { !resume.exists }
        remote.press(.right)
        let second = card("The Ninth Orchard", in: app)
        assertFocus(second, in: app, context: "Encore Home second card", captureOnSuccess: false)
        waitForBand("The Ninth Orchard", in: app)
        assertFocus(second, in: app, context: "Encore Home browsing")
        remote.press(.down)
        waitUntil("Down reaches the next row", app: app, timeout: 5) { !second.hasFocus }
        waitForBand("Harbor of Glass", in: app)
        assertFocus(app.buttons.matching(NSPredicate(format: "label == %@", "4K, Harbor of Glass, 2025")).firstMatch,
                    in: app, context: "Encore Home posters")
        remote.press(.up)
        assertFocus(second, in: app, context: "Encore Home row remembers its card")
        remote.press(.up)
        assertFocus(resume, in: app, context: "Encore Home Up restores the full band")
        XCTAssertTrue(app.otherElements["home-band-full"].exists)
        remote.press(.up)
        assertFocus(app.viewerTab("Home"), in: app, context: "Encore Home tab above Resume")
        remote.press(.down)
        assertFocus(resume, in: app, context: "Encore Home Down from the tab", captureOnSuccess: false)
    }
}
#endif

#if os(tvOS)
import XCTest

@MainActor
final class TVHomeNavigationTests: TVNavigationTestCase {
    func testStandardNativeTabsReturnAfterLeavingLibrary() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        XCTAssertFalse(app.tabBars.firstMatch.exists, "Standard's pushed library replaces the tab shell")
        remote.press(.menu)
        XCTAssertTrue(app.viewerTab("Libraries").waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertTrue(app.tabBars.firstMatch.exists, "Back restores the system tab bar")
        for title in ["Home", "Settings", "Home", "Settings"] {
            let tab = app.viewerTab(title)
            reachForSetup(tab, in: app, limit: 8)
            assertFocus(tab, in: app, context: "Native \(title) tab")
            remote.press(.select)
            XCTAssertTrue(app.tabBars.firstMatch.exists, "Revisiting \(title) must retain native tabs")
        }
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "Restored Standard Apple TV native tabs after Back"
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    func testForegroundRefreshRetainsHomeContentAndRetryRecovers() throws {
        let server = try TVNavigationServer(homeTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        remote.press(.menu)
        let home = app.viewerTab("Home")
        reachForSetup(home, in: app, limit: 8)
        remote.press(.select)
        let title = app.staticTexts["A Movie 0"].firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 10), app.debugDescription)
        server.setHomeFailure(true)
        remote.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10))
        app.activate()
        let retry = app.buttons["home:retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(title.exists, "A failed refresh must retain the previous Home titles")
        reachForSetup(retry, in: app, limit: 4)
        assertFocus(retry, in: app, context: "Home Retry beside retained content")
        server.setHomeFailure(false)
        let before = server.requestCount("GET /api/v1/hubs")
        remote.press(.select)
        let recovered = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in !retry.exists }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [recovered], timeout: 10), .completed)
        XCTAssertGreaterThan(server.requestCount("GET /api/v1/hubs"), before)
        XCTAssertTrue(title.exists)
        assertFocus(app.buttons["A Movie 0"].firstMatch, in: app, context: "Home Retry returns to retained title")
    }

    /// The title page draws the title's logo where its text was, keeps the
    /// title as what is spoken, and leaves the text alone without a logo.
    func testTitlePageShowsTheLogoInPlaceOfTheTitle() throws {
        for logo in [true, false] {
            let server = try TVNavigationServer(playableTitles: true, homeTitles: true,
                                                titleBackdrop: true, titleLogo: logo)
            let origin = try server.start()
            defer { server.stop() }
            let app = openSignIn(origin: origin)
            defer { app.terminate() }
            signInToFixture(in: app)
            let card = app.buttons["A Movie 0"].firstMatch
            XCTAssertTrue(card.waitForExistence(timeout: 15), app.debugDescription)
            reachForSetup(card, in: app, limit: 8)
            remote.press(.select)
            let title = app.staticTexts[logo ? "detail-title-logo" : "detail-title-text"]
            XCTAssertTrue(title.waitForExistence(timeout: 15), app.debugDescription)
            XCTAssertEqual(title.label, "A Movie 0")
            XCTAssertEqual(server.requestCount("/api/v1/images/title-logo.png"), logo ? 1 : 0)
            // Let the page's own artwork and the fade settle for the picture.
            RunLoop.main.run(until: Date().addingTimeInterval(2))
            let attachment = XCTAttachment(screenshot: app.screenshot())
            attachment.name = logo ? "title-page-with-logo" : "title-page-without-logo"
            attachment.lifetime = .keepAlways
            add(attachment)
        }
    }
}
#endif

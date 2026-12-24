#if os(iOS)
import XCTest

/// Field freeze, iPhone 17 Air and iPhone 18 Pro, build 2426: tapping Info
/// on a playing video never returned from SwiftUI's update pass, and the app
/// was killed on close (0x8BADF00D). Drives the shipped login, detail
/// and player against the loopback fixture; no product test hooks.
@MainActor
final class PhonePlayerTapTests: XCTestCase {
    /// Touch and hold is a different system menu from the Apple TV one: its
    /// presentation can still be on screen when the chosen action runs.
    func testHoldMenuMarksWatchedAndPlays() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launch()
        defer { app.terminate() }
        signIn(app, origin: origin)
        let movie = reachPlayableMovie(app)

        movie.press(forDuration: 1.2)
        let watched = app.buttons["Mark as watched"]
        XCTAssertTrue(watched.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.buttons["Details"].exists && app.buttons["Add to Watchlist"].exists, app.debugDescription)
        keepScreenshot(app, "phone-hold-menu")
        watched.tap()
        let saved = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            server.requestCount("POST /api/v1/items/1/scrobble") == 1
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [saved], timeout: 10), .completed)
        let reachable = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == true AND hittable == true"), object: movie)
        XCTAssertEqual(XCTWaiter.wait(for: [reachable], timeout: 10), .completed, app.debugDescription)

        movie.press(forDuration: 1.2)
        XCTAssertTrue(app.buttons["Mark as unwatched"].waitForExistence(timeout: 10), app.debugDescription)
        app.buttons["Play"].firstMatch.tap()
        XCTAssertTrue(app.buttons["player-play-pause"].waitForExistence(timeout: 20), app.debugDescription)
    }

    func testOpeningPlaybackInfoKeepsThePlayerResponsive() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = XCUIApplication()
        app.launch()
        defer { app.terminate() }
        signIn(app, origin: origin)

        let movie = reachPlayableMovie(app)
        movie.tap()
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        play.tap()

        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        let requested = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in server.requestCount("/fixture.mp4") > 0 }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [requested], timeout: 15), .completed)

        // The field action: Info opens Playback info over the playing video.
        let info = app.buttons["player-playback-info"]
        // The tap surface is not a button: reach it by position, on the picture.
        let picture = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.12))
        if !info.exists { picture.tap() }
        XCTAssertTrue(info.waitForExistence(timeout: 5), app.debugDescription)
        info.tap()
        // A hung main thread fails here: XCUITest can neither quiesce the app
        // nor resolve a control while SwiftUI never finishes its update.
        XCTAssertTrue(info.waitForExistence(timeout: 10), app.debugDescription)
        keepScreenshot(app, "playback-info-portrait")
        // Over the bottom sheet the compact chrome keeps the transport live in
        // the picture strip: nothing the viewer needs sits under the sheet.
        XCTAssertTrue(pause.isHittable, app.debugDescription)
        XCTAssertTrue(info.isHittable, app.debugDescription)
        // Chrome beside an open panel does not hide (input contract §7): past
        // the auto-hide delay the transport is still there.
        Thread.sleep(forTimeInterval: 8)
        XCTAssertTrue(pause.isHittable, app.debugDescription)
        let health = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Playback health")).firstMatch
        XCTAssertTrue(health.exists, app.debugDescription)
        // Landscape gives the phone the side sheet; the panel stays open.
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(info.waitForExistence(timeout: 10), app.debugDescription)
        keepScreenshot(app, "playback-info-landscape")
        XCTAssertTrue(health.exists, app.debugDescription)
        XCUIDevice.shared.orientation = .portrait
        XCTAssertTrue(info.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(health.exists, app.debugDescription)
        info.tap()
        let closed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: health)
        XCTAssertEqual(XCTWaiter.wait(for: [closed], timeout: 10), .completed, app.debugDescription)
        XCTAssertTrue(pause.waitForExistence(timeout: 10), app.debugDescription)
        keepScreenshot(app, "playback-info-closed")
        // Closing brings the chrome back; pause there, so it stays for the rest.
        pause.tap()
        // A tap on the picture closes an open sheet (input contract: info ×
        // tap_surface = close_info).
        info.tap()
        XCTAssertTrue(health.waitForExistence(timeout: 10), app.debugDescription)
        picture.tap()
        let dismissed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: health)
        XCTAssertEqual(XCTWaiter.wait(for: [dismissed], timeout: 10), .completed, app.debugDescription)
        XCTAssertTrue(pause.waitForExistence(timeout: 10), app.debugDescription)
    }

    private func keepScreenshot(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func reachPlayableMovie(_ app: XCUIApplication) -> XCUIElement {
        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.waitForExistence(timeout: 20), app.debugDescription)
        let notNow = app.buttons["Not Now"]
        if notNow.waitForExistence(timeout: 3) { notNow.tap() }
        // Fixture item 1 carries the playable file. A tab tap can land while
        // the system's save-password sheet is still leaving, so retry it.
        let movie = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "A Movie 0,")).firstMatch
        // Home can list the same title off-screen, so wait for a row that
        // takes a tap, in Libraries.
        for _ in 0..<3 where !(movie.exists && movie.isHittable) {
            libraries.tap()
            let reachable = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == true AND hittable == true"), object: movie)
            _ = XCTWaiter.wait(for: [reachable], timeout: 8)
        }
        XCTAssertTrue(movie.isHittable, app.debugDescription)
        return movie
    }

    private func signIn(_ app: XCUIApplication, origin: String) {
        let manual = app.buttons["Add server manually"]
        let changeServer = app.buttons["Use a different server"]
        let libraries = app.viewerTab("Libraries")
        // A previous fixture's closed port may hold the app on its saved
        // server; leave it through the ordinary controls, as the library tests do.
        let initial = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            manual.exists || changeServer.exists || libraries.exists
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [initial], timeout: 45), .completed, app.debugDescription)
        if !manual.exists {
            if changeServer.exists {
                changeServer.tap()
            } else {
                let settings = app.viewerTab("Settings")
                // An iPhone's tab bar folds its last tabs into More.
                if !settings.exists { app.viewerTab("More").tap() }
                let entry = settings.exists ? settings : app.staticTexts["Settings"].firstMatch
                XCTAssertTrue(entry.waitForExistence(timeout: 10), app.debugDescription)
                entry.tap()
                let change = app.buttons["Change server"]
                for _ in 0..<12 where !(change.exists && change.isHittable) { app.swipeUp() }
                change.tap()
            }
        }
        XCTAssertTrue(manual.waitForExistence(timeout: 10), app.debugDescription)
        manual.tap()
        let address = app.textFields.firstMatch
        XCTAssertTrue(address.waitForExistence(timeout: 5), app.debugDescription)
        address.tap()
        let previous = address.value as? String ?? ""
        address.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: previous.count) + origin)
        app.buttons["Connect"].tap()
        let username = app.textFields["Username"]
        XCTAssertTrue(username.waitForExistence(timeout: 10), app.debugDescription)
        username.tap()
        username.typeText("fixture")
        app.secureTextFields["Password"].tap()
        app.secureTextFields["Password"].typeText("fixture")
        app.buttons["Sign in"].tap()
    }
}
#endif

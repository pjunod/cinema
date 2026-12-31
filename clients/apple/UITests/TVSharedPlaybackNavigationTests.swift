#if os(tvOS)
import XCTest

@MainActor
final class TVSharedPlaybackNavigationTests: TVNavigationTestCase {
    func testSharedPlaybackRevealQualityReportAndBackRetainSession() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(playableShared: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        remote.press(.menu)
        let entry = app.buttons["shared-libraries-entry"]
        reachForSetup(entry, in: app, limit: 8)
        remote.press(.select)
        let library = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Shared fixture movies")).firstMatch
        reachForSetup(library, in: app, limit: 8)
        remote.press(.select)
        let title = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Shared fixture title")).firstMatch
        reachForSetup(title, in: app, limit: 8)
        assertFocus(title, in: app, context: "Shared title opener")
        remote.press(.select)
        let about = app.buttons["shared:about"]
        reachForSetup(about, in: app, limit: 8)
        assertFocus(about, in: app, context: "Shared About opener")
        remote.press(.select)
        for index in 0..<4 {
            if index > 0 { remote.press(.down) }
            let paragraph = app.descendants(matching: .any).matching(identifier: "info:paragraph:\(index)").firstMatch
            assertFocus(paragraph, in: app, context: "Shared synopsis region \(index + 1)")
            if index == 3 { XCTAssertTrue(paragraph.label.contains("FINAL SHARED SYNOPSIS LINE")) }
        }
        remote.press(.menu)
        assertFocus(about, in: app, context: "Shared About Back restores opener")
        let play = app.buttons["shared-play"]
        reachForSetup(play, in: app, limit: 8)
        assertFocus(play, in: app, context: "Shared file Play")
        remote.press(.select)
        let pause = app.buttons["shared-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(pause, in: app, context: "Shared initial focus is Pause")
        let hidden = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in !pause.exists }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [hidden], timeout: 10), .completed, app.debugDescription)
        assertFocus(app.buttons["shared-player-reveal"], in: app, context: "Hidden shared video owns remote focus")
        assertHiddenFixtureVideoIsUnobstructed(in: app)
        remote.press(.right)
        assertFocus(pause, in: app, context: "Shared first Right reveals Pause")
        remote.press(.select)
        let quality = app.buttons["shared-quality"]
        reachForSetup(quality, in: app, limit: 8)
        assertFocus(quality, in: app, context: "Shared Quality opener")
        remote.press(.select)
        let selected = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:' AND selected == true")).firstMatch
        assertFocus(selected, in: app, context: "Shared selected quality")
        remote.press(.menu)
        assertFocus(quality, in: app, context: "Shared Quality Back restores opener")
        let more = app.buttons["shared-more"]
        reachForSetup(more, in: app, limit: 8)
        assertFocus(more, in: app, context: "Shared More")
        remote.press(.select)
        let report = app.buttons["diagnostics-open"]
        reachForSetup(report, in: app, limit: 8)
        assertFocus(report, in: app, context: "Shared Report opener")
        remote.press(.select)
        assertFocus(app.buttons["diagnostics-done"], in: app, context: "Shared Report safe entry")
        remote.press(.menu)
        assertFocus(report, in: app, context: "Shared Report Back restores opener")
        remote.press(.menu)
        assertFocus(more, in: app, context: "Shared More Back restores opener")
        remote.press(.menu)
        assertFocus(app.buttons["shared-player-reveal"], in: app, context: "Shared More returns to hidden picture")
        remote.press(.right)
        assertFocus(more, in: app, context: "Shared reveal restores the last More control")
        remote.press(.menu)
        assertFocus(app.buttons["shared-player-reveal"], in: app, context: "Shared picture before exit")
        remote.press(.menu)
        assertFocus(play, in: app, context: "Shared playback Back restores file")
        let start = "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/files/" + String(repeating: "L", count: 236) + "/hls/sessions"
        XCTAssertEqual(server.requestCount("POST " + start), 1)
    }

    private static let decision = "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/files/" + String(repeating: "L", count: 236) + "/decision"

    /// Encore's Libraries, on the first card of the shared library's shelf.
    /// The server's own library has no titles: one with titles is a row on
    /// the standard Home, and this arrives on an empty one.
    private func openEncoreShelf(_ server: TVNavigationServer) throws -> (app: XCUIApplication, first: XCUIElement) {
        let app = openSignIn(origin: try server.start(), layout: .encore, posterSize: "m", theme: "marquee")
        signInToFixture(in: app)
        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.waitForExistence(timeout: 20), app.debugDescription)
        // An empty Home takes focus once it has loaded; leave after that.
        assertFocus(app.buttons["home:retry"], in: app, context: "Encore empty Home arrival", timeout: 15, captureOnSuccess: false)
        remote.press(.up)
        remote.press(.right)
        assertFocus(libraries, in: app, context: "Encore Libraries tab", captureOnSuccess: false)
        remote.press(.select)
        let first = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Shared fixture title")).firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 15), app.debugDescription)
        reachForSetup(first, in: app, limit: 12)
        assertFocus(first, in: app, context: "Encore shared shelf card")
        return (app, first)
    }

    func testEncoreSharedTitleFollowsTheRemoteAndReturnsToItsCard() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(itemCount: 0, sharedFilms: true)
        defer { server.stop() }
        let (app, first) = try openEncoreShelf(server)
        defer { app.terminate() }
        remote.press(.select)
        let play = app.buttons["detail:play"]
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(play, in: app, context: "Encore shared title opens on Resume")
        for key in ["start-over", "watched", "more"] {
            remote.press(.right)
            assertFocus(app.buttons["detail:" + key], in: app, context: "Encore shared title " + key, captureOnSuccess: false)
        }
        for _ in 0..<3 { remote.press(.left) }
        assertFocus(play, in: app, context: "Encore shared title back on Resume", captureOnSuccess: false)
        remote.press(.up)
        assertFocus(play, in: app, context: "Encore shared title Up stays", captureOnSuccess: false)
        remote.press(.down)
        let selection = app.buttons["detail:selection"]
        assertFocus(selection, in: app, context: "Encore shared title selection line")
        remote.press(.down)
        // On whichever card is under the middle of the line.
        let related = app.buttons.matching(NSPredicate(format: "hasFocus == true AND label CONTAINS 'Shared film'")).firstMatch
        waitUntil("Down reaches More in", app: app, timeout: 5) { related.exists }
        remote.press(.up)
        assertFocus(selection, in: app, context: "Encore shared title Up from More in", captureOnSuccess: false)
        XCTAssertEqual(server.requestCount(Self.decision), 0, "Reading the page plays nothing")
        remote.press(.menu)
        assertFocus(first, in: app, context: "Encore shared title Back restores its card", timeout: 10)

        server.setSharedUnavailable(true)
        remote.press(.select)
        let retry = app.buttons["detail:retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(retry, in: app, context: "Encore shared title opens on Try again")
        remote.press(.right)
        assertFocus(app.buttons["detail:watched"], in: app, context: "Encore unavailable Mark watched", captureOnSuccess: false)
        remote.press(.right)
        assertFocus(app.buttons["detail:more"], in: app, context: "Encore unavailable More", captureOnSuccess: false)
        remote.press(.down)
        waitUntil("Down reaches More in", app: app, timeout: 5) { related.exists }
        for _ in 0..<3 where !retry.hasFocus { remote.press(towardActions(in: app)) }
        assertFocus(retry, in: app, context: "Encore unavailable back on Try again", captureOnSuccess: false)
        server.setSharedUnavailable(false)
        remote.press(.select)
        assertFocus(play, in: app, context: "Try again leaves focus on Resume", timeout: 10)
        remote.press(.menu)
        assertFocus(first, in: app, context: "Encore unavailable Back restores its card", timeout: 10)
    }

    private func towardActions(in app: XCUIApplication) -> XCUIRemote.Button {
        app.buttons.matching(NSPredicate(format: "hasFocus == true AND identifier BEGINSWITH 'detail:'")).firstMatch.exists ? .left : .up
    }

    func testEncoreSharedChoiceReachesTheStart() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(itemCount: 0, sharedFilms: true)
        defer { server.stop() }
        let (app, _) = try openEncoreShelf(server)
        defer { app.terminate() }
        remote.press(.select)
        let play = app.buttons["detail:play"]
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(play, in: app, context: "Encore shared title before a choice", captureOnSuccess: false)
        remote.press(.down)
        let selection = app.buttons["detail:selection"]
        // The version first: its tracks are chosen after it.
        for (tab, choice, said) in [("version", "file-6", "1080p"), ("audio", "2", "French"), ("subtitles", "3", "Subtitles English")] {
            assertFocus(selection, in: app, context: "Encore shared line before " + tab, timeout: 8, captureOnSuccess: false)
            remote.press(.select)
            let segment = app.buttons["choice:tab:" + tab]
            XCTAssertTrue(segment.waitForExistence(timeout: 5), app.debugDescription)
            for _ in 0..<4 where !app.buttons.matching(NSPredicate(format: "hasFocus == true AND identifier BEGINSWITH 'choice:tab:'")).firstMatch.exists { remote.press(.up) }
            for _ in 0..<2 where !segment.hasFocus { remote.press(.right) }
            assertFocus(segment, in: app, context: "Encore shared picker " + tab, captureOnSuccess: false)
            remote.press(.select)
            let row = app.buttons["choice:" + choice]
            XCTAssertTrue(row.waitForExistence(timeout: 5), app.debugDescription)
            for _ in 0..<3 where !row.hasFocus { remote.press(.down) }
            assertFocus(row, in: app, context: "Encore shared choice " + tab)
            remote.press(.select)
            assertFocus(selection, in: app, context: "Encore shared line after " + tab, timeout: 8)
            XCTAssertTrue(selection.label.contains(said), selection.label)
        }
        // The longer line now sits under other actions as well, so Up may land there.
        remote.press(.up)
        waitUntil("Up leaves the line", app: app, timeout: 5) { !selection.hasFocus }
        for _ in 0..<3 where !play.hasFocus { remote.press(.left) }
        assertFocus(play, in: app, context: "Encore shared Resume after a choice", captureOnSuccess: false)
        XCTAssertEqual(server.requests.filter { $0.hasSuffix("/decision") }, [], "Choosing plays nothing")
        remote.press(.select)
        waitUntil("The start carries the choice", app: app, timeout: 20) { !server.sharedChoice.start.isEmpty }
        let asked = server.sharedChoice
        XCTAssertEqual(asked.decision["audio"], "2")
        XCTAssertEqual(asked.decision["subtitle"], "3")
        XCTAssertEqual(asked.start["audio"] as? Int, 2)
        XCTAssertEqual(asked.start["subtitle"] as? Int, 3)
        // The other version was asked, and only it.
        XCTAssertEqual(server.requestCount(Self.decision), 0)
    }
}
#endif

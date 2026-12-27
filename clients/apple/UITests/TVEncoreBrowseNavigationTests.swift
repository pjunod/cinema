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

    func testTheLibraryOpensOnItsFirstTitleAndReturnsToTheOpenedOne() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 20), app.debugDescription)
        remote.press(.up)
        let movies = app.viewerTab("Movies")
        for _ in 0..<2 where !movies.hasFocus { remote.press(.right) }
        assertFocus(movies, in: app, context: "Encore Movies tab", captureOnSuccess: false)
        remote.press(.select)
        // Titles in name order: the film with id 810 is "Amber Tide".
        let first = app.buttons["item:810"]
        XCTAssertTrue(first.waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(first, in: app, context: "Encore Library arrival")
        XCTAssertEqual(app.staticTexts["library-loaded-summary"].label, "33 movies")

        // Two rows down and one across, opened and closed.
        for _ in 0..<2 { remote.press(.down) }
        remote.press(.right)
        let opened = app.buttons.matching(NSPredicate(format: "hasFocus == true")).firstMatch.identifier
        XCTAssertTrue(opened.hasPrefix("item:"), opened)
        assertFocus(app.buttons[opened], in: app, context: "Encore Library scrolled")
        XCTAssertTrue(app.staticTexts["library-loaded-summary"].isHittable || app.buttons["library:sort"].exists)
        remote.press(.select)
        waitUntil("The title opens", app: app, timeout: 10) { !app.buttons["library:sort"].exists }
        remote.press(.menu)
        assertFocus(app.buttons[opened], in: app, context: "Encore Library restores the opened title", timeout: 10)

        // Every chip's panel opens on what the chip says.
        remote.press(.up); remote.press(.up); remote.press(.up)
        let sort = app.buttons["library:sort"]
        reachForSetup(sort, in: app, limit: 8)
        assertFocus(sort, in: app, context: "Encore Library toolbar")
        remote.press(.select)
        assertFocus(app.buttons["choice:title"], in: app, context: "Encore Sort opens on its value")
        remote.press(.menu)
        assertFocus(sort, in: app, context: "Encore Sort returns to its chip", captureOnSuccess: false)
    }

    func testATitleOpensOnResumeAndItsPickerOnTheCurrentChoice() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(app.buttons["theater-play"], in: app, context: "Encore Home before a title", captureOnSuccess: false)
        remote.press(.right); remote.press(.select)
        let resume = app.buttons["detail:play"]
        XCTAssertTrue(resume.waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(resume, in: app, context: "Encore Title settled focus", captureOnSuccess: false)
        XCTAssertTrue(app.buttons["episode-card:704"].waitForExistence(timeout: 10), app.debugDescription)
        assertFocus(resume, in: app, context: "Encore Title arrival")

        remote.press(.down)
        let selection = app.buttons["detail:selection"]
        assertFocus(selection, in: app, context: "Encore Title selection line")
        remote.press(.select)
        assertFocus(app.buttons["choice:default"], in: app, context: "Encore Picker opens on the current choice")
        // The next track, chosen: the panel closes and its line says so.
        remote.press(.down); remote.press(.down)
        assertFocus(app.buttons["choice:1"], in: app, context: "Encore Picker second track", captureOnSuccess: false)
        remote.press(.select)
        assertFocus(selection, in: app, context: "Encore Picker returns to its line")
        XCTAssertTrue(selection.label.contains("Audio Spanish"), selection.label)
        remote.press(.select)
        assertFocus(app.buttons["choice:1"], in: app, context: "Encore Picker reopens on the new choice", captureOnSuccess: false)
        for _ in 0..<2 { remote.press(.up) }
        remote.press(.up)
        assertFocus(app.buttons["choice:tab:audio"], in: app, context: "Encore Picker segments", captureOnSuccess: false)
        remote.press(.right); remote.press(.right)
        assertFocus(app.buttons["choice:tab:version"], in: app, context: "Encore Picker Version segment", captureOnSuccess: false)
        remote.press(.select)
        XCTAssertTrue(app.buttons["choice:704"].waitForExistence(timeout: 5), app.debugDescription)
        assertFocus(app.buttons["choice:tab:version"], in: app, context: "Encore Picker versions")
        remote.press(.down)
        assertFocus(app.buttons["choice:704"], in: app, context: "Encore Picker Down to the versions", captureOnSuccess: false)
        remote.press(.menu)
        assertFocus(selection, in: app, context: "Encore Back closes the picker", captureOnSuccess: false)

        // The season's episodes, entered on this one; another opens its own page.
        remote.press(.down)
        assertFocus(app.buttons["episode-card:704"], in: app, context: "Encore Title episodes")
        remote.press(.right)
        assertFocus(app.buttons["episode-card:705"], in: app, context: "Encore Title next episode", captureOnSuccess: false)
        remote.press(.select)
        waitUntil("The next episode opens", app: app, timeout: 10) { app.staticTexts["S2 · E5 · Fog Signal · 2024 · 52 min"].exists }
        remote.press(.menu)
        assertFocus(app.buttons["episode-card:705"], in: app, context: "Encore Back restores the episode", timeout: 10)

        for _ in 0..<2 { remote.press(.up) }
        let more = app.buttons["detail:more"]
        reachForSetup(more, in: app, limit: 5)
        remote.press(.select)
        let facts = app.buttons["choice:facts"]
        XCTAssertTrue(facts.waitForExistence(timeout: 5), app.debugDescription)
        reachForSetup(facts, in: app, limit: 6)
        remote.press(.select)
        assertFocus(app.descendants(matching: .any)["info:facts:0"].firstMatch, in: app, context: "Encore Title technical details")
        remote.press(.menu)
        assertFocus(more, in: app, context: "Encore technical details return to More", captureOnSuccess: false)
    }
}
#endif

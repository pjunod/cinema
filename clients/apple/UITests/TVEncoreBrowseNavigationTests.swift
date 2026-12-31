#if os(tvOS)
import XCTest

/// Encore's browse screens, driven with the remote against titles that have
/// progress, a season and more than one file.
@MainActor
final class TVEncoreBrowseNavigationTests: TVNavigationTestCase {
    private func openHome(_ server: TVNavigationServer) throws -> XCUIApplication {
        let app = openSignIn(origin: try server.start(), layout: .encore, posterSize: "m", theme: "marquee")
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
        XCTAssertEqual(server.requestCount("/api/v1/files/704/decision"), 0, "Nothing autoplays")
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

    /// Home is the only tab whose page runs behind the bar. Its rows and its
    /// focus are the same after another tab as they were on arrival.
    func testHomeIsWholeAfterAnotherTab() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        let resume = app.buttons["theater-play"]
        XCTAssertTrue(resume.waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(resume, in: app, context: "Encore Home before another tab")

        remote.press(.up)
        let home = app.viewerTab("Home"), live = app.viewerTab("Live TV")
        assertFocus(home, in: app, context: "Encore Home tab", captureOnSuccess: false)
        for tab in [app.viewerTab("Movies"), live] {
            remote.press(.right)
            assertFocus(tab, in: app, context: "Encore walks to Live TV", captureOnSuccess: false)
        }
        remote.press(.select)
        // Select moves focus into the page, and Back returns it to the tab.
        waitUntil("Focus enters Live TV", app: app, timeout: 15) {
            app.buttons["live-view-on-now"].exists && !live.hasFocus
        }
        remote.press(.menu)
        assertFocus(live, in: app, context: "Encore Back to the Live TV tab", captureOnSuccess: false)
        for tab in [app.viewerTab("Movies"), home] {
            remote.press(.left)
            assertFocus(tab, in: app, context: "Encore walks back Home", captureOnSuccess: false)
        }
        assertFocus(home, in: app, context: "Encore back on the Home tab", captureOnSuccess: false)
        remote.press(.select)
        assertFocus(resume, in: app, context: "Encore Home after another tab", timeout: 10)

        // The page reaches the foot of the screen, so the first row is whole.
        XCTAssertGreaterThanOrEqual(app.otherElements["root-screen-Home"].frame.maxY, 1020)
        // Every row down, every row back up. The two Ups follow each other as
        // fast as the remote sends them.
        let second = card("The Ninth Orchard", in: app)
        let poster = app.buttons.matching(NSPredicate(format: "label == %@", "4K, Harbor of Glass, 2025")).firstMatch
        for lap in 1...4 {
            remote.press(.down)
            waitUntil("Down shrinks the band, lap \(lap)", app: app, timeout: 5) { !resume.exists }
            if lap == 1 { remote.press(.right) }
            assertFocus(second, in: app, context: "Encore Home first row, lap \(lap)")
            remote.press(.down)
            assertFocus(poster, in: app, context: "Encore Home second row, lap \(lap)")
            remote.press(.up)
            if lap == 1 { assertFocus(second, in: app, context: "Encore Home first row again", captureOnSuccess: false) }
            remote.press(.up)
            assertFocus(resume, in: app, context: "Encore Home Up to Resume, lap \(lap)")
        }
    }

    /// A Home that could not refresh keeps its titles and offers Retry above
    /// them; Resume is still the next Up.
    func testUpFromRetryReachesResume() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        let resume = app.buttons["theater-play"]
        XCTAssertTrue(resume.waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(resume, in: app, context: "Encore Home before it fails", captureOnSuccess: false)
        server.setHomeFailure(true)
        remote.press(.home)
        waitUntil("Home leaves", app: app, timeout: 10) { app.state != .runningForeground }
        app.activate()
        let retry = app.buttons["home:retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(resume, in: app, context: "Encore Home that could not refresh")
        remote.press(.down)
        assertFocus(retry, in: app, context: "Encore Home Down to Retry")
        remote.press(.down)
        waitUntil("Down shrinks the band", app: app, timeout: 5) { !resume.exists }
        XCTAssertFalse(retry.hasFocus)
        remote.press(.up)
        assertFocus(retry, in: app, context: "Encore Home Up to Retry")
        remote.press(.up)
        assertFocus(resume, in: app, context: "Encore Home Up from Retry")
    }

    /// Drawing all of Home for a press is what made it lag behind the remote.
    /// A refresh may draw it at any time, so one quiet move is the proof.
    func testAMoveAlongARowDoesNotDrawThePage() throws {
        let server = try TVNavigationServer(fullHome: true)
        defer { server.stop() }
        let app = openSignIn(origin: try server.start(), layout: .encore, posterSize: "m", theme: "marquee",
                             defaults: ["plurx.uiReportHomeDraws": "YES"])
        signInToFixture(in: app)
        defer { app.terminate() }
        assertFocus(app.buttons["theater-play"], in: app, context: "Home before its rows", captureOnSuccess: false)
        remote.press(.down)
        let band = app.otherElements["home-band-browse"]
        func draws() throws -> Int { try XCTUnwrap(Int(band.value as? String ?? ""), app.debugDescription) }
        waitForBand("Harbor of Glass", in: app)
        var before = try draws(), each: [Int] = []
        for title in ["The Ninth Orchard", "Paper Lanterns", "Cold Meridian", "Salt and Copper"] {
            remote.press(.right)
            waitForBand(title, in: app)
            let now = try draws()
            each.append(now - before)
            before = now
        }
        XCTAssertEqual(each.min(), 0, "Page draws for each move: \(each)")
    }

    /// Every heading on Libraries is one press from the titles beside it,
    /// wherever along the row the viewer is.
    func testLibrariesHeadingsAreReachedFromAnywhereInARow() throws {
        let server = try TVNavigationServer(includeShows: true, playableShared: true, fullHome: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(app.buttons["theater-play"], in: app, context: "Home before Libraries", captureOnSuccess: false)
        remote.press(.up)
        remote.press(.right)
        assertFocus(libraries, in: app, context: "Libraries tab", captureOnSuccess: false)
        remote.press(.select)
        let movies = app.buttons["library-open-category:movie"], shows = app.buttons["library-open-category:show"]
        let grouping = app.buttons["Group by"]
        assertFocus(movies, in: app, context: "Libraries arrival")
        remote.press(.up)
        assertFocus(grouping, in: app, context: "Up from the first See All reaches Group by")
        remote.press(.select)
        XCTAssertTrue(app.buttons["choice:share"].waitForExistence(timeout: 5), app.debugDescription)
        remote.press(.menu)
        assertFocus(grouping, in: app, context: "Closing Group by returns to it", captureOnSuccess: false)
        remote.press(.down)
        assertFocus(movies, in: app, context: "Down from Group by", captureOnSuccess: false)
        remote.press(.down)
        waitUntil("Down enters the movies", app: app, timeout: 5) { !movies.hasFocus }
        for _ in 0..<5 { remote.press(.right) }
        remote.press(.down)
        assertFocus(shows, in: app, context: "Down from far along the movies reaches the next See All")
        remote.press(.up)
        waitUntil("Up returns to the movies", app: app, timeout: 5) { !shows.hasFocus }
        remote.press(.up)
        assertFocus(movies, in: app, context: "Up from far along the movies reaches their See All")
        remote.press(.up)
        assertFocus(grouping, in: app, context: "Up again reaches Group by")
        remote.press(.up)
        assertFocus(libraries, in: app, context: "Up from Group by reaches the tab")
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
        XCTAssertTrue(app.buttons["library:sort"].exists, "The toolbar stays while the titles scroll")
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

        // The search chip opens the television's keyboard and says what was typed.
        remote.press(.left)
        let find = app.buttons["library:search"]
        assertFocus(find, in: app, context: "Encore Library search chip", captureOnSuccess: false)
        remote.press(.select)
        typeInSystemKeyboard("tide", in: app)
        dismissKeyboard(in: app)
        assertFocus(find, in: app, context: "Encore Library filtered", timeout: 10)
        waitUntil("The count follows the filter", app: app, timeout: 5) {
            app.staticTexts["library-loaded-summary"].label.hasSuffix("of 33 movies")
        }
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

        // The row of episodes on the same page follows what is marked here.
        let card = app.buttons["episode-card:704"]
        XCTAssertFalse(card.label.contains("watched"), card.label)
        remote.press(.select)
        let watched = app.buttons["choice:watched"]
        reachForSetup(watched, in: app, limit: 8)
        remote.press(.select)
        waitUntil("The episode's card says it is watched", app: app, timeout: 10) { card.label.contains("watched") }
    }

    func testSearchKeepsItsResultsAndClearReturnsToTheField() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 20), app.debugDescription)
        remote.press(.up)
        let search = app.viewerTab("Search")
        for _ in 0..<5 where !search.hasFocus { remote.press(.right) }
        assertFocus(search, in: app, context: "Encore Search tab", captureOnSuccess: false)
        remote.press(.select)
        let field = app.buttons["search:field"]
        assertFocus(field, in: app, context: "Encore Search arrival", timeout: 10)
        remote.press(.select)
        typeInSystemKeyboard("the", in: app)
        dismissKeyboard(in: app)
        assertFocus(field, in: app, context: "Encore Search returns to its field", timeout: 10)
        let results = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "search:item:"))
        XCTAssertTrue(results.firstMatch.waitForExistence(timeout: 10), app.debugDescription)
        let count = app.staticTexts["search:count"].label
        XCTAssertEqual(count, "\(results.count) results")

        remote.press(.down); remote.press(.right)
        let opened = app.buttons.matching(NSPredicate(format: "hasFocus == true")).firstMatch.identifier
        XCTAssertTrue(opened.hasPrefix("search:item:"), opened)
        assertFocus(app.buttons[opened], in: app, context: "Encore Search results")
        remote.press(.select)
        waitUntil("The result opens", app: app, timeout: 10) { !field.exists }
        remote.press(.menu)
        assertFocus(app.buttons[opened], in: app, context: "Encore Search restores the opened result", timeout: 10)
        XCTAssertEqual(app.staticTexts["search:count"].label, count)

        remote.press(.up)
        assertFocus(field, in: app, context: "Encore Search field from the results", captureOnSuccess: false)
        remote.press(.right)
        let clear = app.buttons["search:clear"]
        assertFocus(clear, in: app, context: "Encore Search Clear", captureOnSuccess: false)
        remote.press(.select)
        assertFocus(field, in: app, context: "Encore Clear hands focus to the field")
        waitUntil("Clear empties the page", app: app, timeout: 5) { !clear.exists && results.count == 0 }

        // Contract 4.2: a tab's root, then the tabs, then Home.
        remote.press(.menu)
        assertFocus(search, in: app, context: "Encore Back reaches the tabs", captureOnSuccess: false)
        remote.press(.menu)
        assertFocus(app.viewerTab("Home"), in: app, context: "Encore Back from the tabs opens Home")
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 10), app.debugDescription)
    }

    func testSettingsPanesFollowTheirCategoriesAndApplyAtOnce() throws {
        let server = try TVNavigationServer(showcase: true)
        defer { server.stop() }
        let app = try openHome(server)
        defer { app.terminate() }
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 20), app.debugDescription)
        remote.press(.up)
        let gear = app.viewerTab("Settings")
        for _ in 0..<6 where !gear.hasFocus { remote.press(.right) }
        assertFocus(gear, in: app, context: "Encore Settings button", captureOnSuccess: false)
        remote.press(.select)
        assertFocus(app.buttons["settings-category-Playback"], in: app, context: "Encore Settings arrival", timeout: 10)
        remote.press(.down); remote.press(.down)
        let appearance = app.buttons["settings-category-Appearance"]
        assertFocus(appearance, in: app, context: "Encore Appearance category", captureOnSuccess: false)
        remote.press(.right)
        assertFocus(app.buttons["settings-viewer-layout"], in: app, context: "Encore Settings pane starts on its first row")
        for _ in 0..<3 { remote.press(.down) }
        let size = app.buttons["settings-poster-size"]
        assertFocus(size, in: app, context: "Encore Settings pane")
        let before = size.value as? String ?? ""
        remote.press(.select)
        let ticked = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:' AND isSelected == true")).firstMatch
        assertFocus(ticked, in: app, context: "Encore setting opens on its value")
        remote.press(.down); remote.press(.select)
        assertFocus(size, in: app, context: "Encore setting returns to its row", timeout: 10, captureOnSuccess: false)
        waitUntil("The value applies when chosen", app: app, timeout: 5) { (size.value as? String ?? "") != before }
        remote.press(.left)
        assertFocus(appearance, in: app, context: "Encore Left returns to the category", captureOnSuccess: false)
        remote.press(.right)
        assertFocus(size, in: app, context: "Encore pane remembers its row", captureOnSuccess: false)
        remote.press(.menu)
        assertFocus(appearance, in: app, context: "Encore Back returns to the category", captureOnSuccess: false)

        // A page of its own comes back to the row that opened it.
        let help = app.buttons["settings-category-Help"]
        for _ in 0..<5 where !help.hasFocus { remote.press(.down) }
        remote.press(.right); remote.press(.down)
        let diagnostics = app.buttons["settings-diagnostics"]
        assertFocus(diagnostics, in: app, context: "Encore Diagnostics row")
        remote.press(.select)
        XCTAssertTrue(app.buttons["settings-device-captions"].waitForExistence(timeout: 10), app.debugDescription)
        assertFocus(app.descendants(matching: .any)["diagnostics:0"].firstMatch, in: app, context: "Encore Diagnostics page")
        remote.press(.menu)
        assertFocus(diagnostics, in: app, context: "Encore Diagnostics returns to its row", timeout: 10, captureOnSuccess: false)
        remote.press(.menu); remote.press(.menu)
        assertFocus(gear, in: app, context: "Encore Back from Settings reaches its button", captureOnSuccess: false)
    }
}
#endif

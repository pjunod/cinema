#if os(tvOS)
import XCTest

@MainActor
final class TVSecondaryNavigationTests: TVNavigationTestCase {
    func testMovieAboutReadsFinalRegionAndRestoresMovie() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.buttons["item:1"]
        reachForSetup(movie, in: app, limit: 8)
        assertFocus(movie, in: app, context: "Movie before detail")
        remote.press(.select)
        // About lives in More: the page row is Play, tracks, Watchlist, More.
        let more = app.buttons["detail:more"]
        XCTAssertTrue(more.waitForExistence(timeout: 10), app.debugDescription)
        reachForSetup(more, in: app, limit: 8)
        assertFocus(more, in: app, context: "More opener")
        remote.press(.select)
        let about = app.buttons["choice:about"]
        XCTAssertTrue(about.waitForExistence(timeout: 5), app.debugDescription)
        reachForSetup(about, in: app, limit: 6)
        assertFocus(about, in: app, context: "About choice in More")
        remote.press(.select)
        let readingViewport = app.scrollViews["info-reading-scroll"]
        XCTAssertTrue(readingViewport.waitForExistence(timeout: 5))
        for index in 0..<4 {
            if index > 0 { remote.press(.down) }
            let paragraph = app.descendants(matching: .any).matching(identifier: "info:paragraph:\(index)").firstMatch
            assertFocus(paragraph, in: app, context: "Synopsis region \(index + 1)")
            var lastGeometrySample = "No geometry sample recorded"
            let outlineFits = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
                let viewportFrame = readingViewport.frame
                let paragraphFrame = paragraph.frame
                let outlineFrame = paragraphFrame.insetBy(dx: -4, dy: -4)
                let fits = viewportFrame.contains(outlineFrame)
                lastGeometrySample = "region=\(index + 1), viewport=\(viewportFrame), paragraph=\(paragraphFrame), expandedOutline=\(outlineFrame)"
                return fits
            }, object: nil)
            XCTAssertEqual(XCTWaiter.wait(for: [outlineFits], timeout: 2), .completed,
                           "Synopsis focus outline fits inside the reading viewport; \(lastGeometrySample)")
            if index == 3 { XCTAssertTrue(paragraph.label.contains("FINAL SYNOPSIS LINE")) }
        }
        remote.press(.menu)
        assertFocus(more, in: app, context: "About Back restores More, its opener")
        remote.press(.menu)
        assertFocus(movie, in: app, context: "Detail Back restores original movie")
        XCTAssertEqual(server.requestCount("/api/v1/files/1/decision"), 0,
                       "Reading information must not prepare playback")
    }

    func testEpisodeDetailsDoNotStartPlayback() throws {
        let server = try TVNavigationServer(includeShows: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin, collectionID: "show")
        defer { app.terminate() }
        let show = app.buttons["item:10001"]
        reachForSetup(show, in: app, limit: 8)
        assertFocus(show, in: app, context: "Show fixture")
        remote.press(.select)
        let season = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Fixture season")).firstMatch
        reachForSetup(season, in: app, limit: 12)
        assertFocus(season, in: app, context: "Season fixture")
        remote.press(.select)
        // Select on an episode plays it; a long press opens its menu, and
        // "Episode details" there navigates without preparing playback.
        // With a context menu the identified element is the focus target
        // (an Other wrapping the card's button).
        let episode = app.descendants(matching: .any).matching(identifier: "episode-card:10003").firstMatch
        XCTAssertTrue(episode.waitForExistence(timeout: 10), app.debugDescription)
        reachForSetup(episode, in: app, limit: 8)
        assertFocus(episode, in: app, context: "Episode card")
        remote.press(.select, forDuration: 1.2)
        // tvOS hosts each menu action in a focusable cell around the item.
        let details = app.cells.containing(NSPredicate(format: "identifier == %@", "title-details:10003")).firstMatch
        assertFocus(details, in: app, context: "Episode details menu item")
        remote.press(.select)
        XCTAssertTrue(app.buttons["detail:more"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertGreaterThan(server.requestCount("/api/v1/items/10003"), 0)
        XCTAssertEqual(server.requestCount("/api/v1/files/1/decision"), 0)
        XCTAssertEqual(server.requestCount("/api/v1/library-channels/fixture-channel/sessions"), 0)
        XCTAssertFalse(app.buttons["player-play-pause"].exists)
        remote.press(.menu)
        assertFocus(episode, in: app, context: "Episode Back restores the episode card")
    }

    /// Hold Select on a library poster: change its watched state and watchlist
    /// without leaving the grid, then play it.
    func testHoldMenuActsOnPosterAndPlays() throws {
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.descendants(matching: .any).matching(identifier: "item:1").firstMatch
        reachForSetup(movie, in: app, limit: 8)
        assertFocus(movie, in: app, context: "Movie poster")
        func entry(_ key: String) -> XCUIElement {
            app.cells.containing(NSPredicate(format: "identifier == %@", "title-\(key):1")).firstMatch
        }
        func label(_ key: String) -> String {
            app.descendants(matching: .any).matching(identifier: "title-\(key):1").firstMatch.label
        }
        remote.press(.select, forDuration: 1.2)
        assertFocus(entry("play"), in: app, context: "Hold opens the menu on Play")
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "Poster hold menu"
        screenshot.lifetime = .keepAlways
        add(screenshot)
        XCTAssertFalse(app.buttons["detail:more"].exists, "Holding must not also open the title")
        remote.press(.down)
        remote.press(.down)
        assertFocus(entry("watched"), in: app, context: "Mark as watched")
        XCTAssertEqual(label("watched"), "Mark as watched", app.debugDescription)
        remote.press(.select)
        waitUntil("The title was marked watched", app: app, timeout: 10) {
            server.requestCount("POST /api/v1/items/1/scrobble") == 1
        }
        assertFocus(movie, in: app, context: "The poster keeps focus after a menu action")

        remote.press(.select, forDuration: 1.2)
        assertFocus(entry("play"), in: app, context: "Second hold")
        XCTAssertEqual(label("watched"), "Mark as unwatched", "The card must know its new state: \(app.debugDescription)")
        for _ in 0..<3 { remote.press(.down) }
        assertFocus(entry("watchlist"), in: app, context: "Add to Watchlist")
        remote.press(.select)
        waitUntil("The title was listed", app: app, timeout: 10) {
            server.requestCount("PUT /api/v1/items/1/watchlist") == 1
        }
        assertFocus(movie, in: app, context: "The poster keeps focus after listing")
        XCTAssertEqual(server.requestCount("/api/v1/files/1/decision"), 0)

        remote.press(.select, forDuration: 1.2)
        assertFocus(entry("play"), in: app, context: "Third hold")
        XCTAssertEqual(label("watchlist"), "Remove from Watchlist", app.debugDescription)
        remote.press(.select)
        XCTAssertTrue(app.buttons["player-play-pause"].waitForExistence(timeout: 20), app.debugDescription)
    }

    /// The home screen hands the app a title from the Top Shelf. It must open
    /// over whatever was on screen, a running player included.
    func testTopShelfTitleOpensOverAPlayer() throws {
        let server = try TVNavigationServer(includeShows: true, playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin)
        defer { app.terminate() }
        signInToFixture(in: app)
        XCTAssertTrue(app.viewerTab("Settings").waitForExistence(timeout: 15), app.debugDescription)
        // TopShelfAccess.account for the fixture server and its viewer.
        let account = "ba8c1f03e5f9f29e"
        func open(_ rest: String) { app.open(URL(string: "noirrcinema://title/" + rest)!) }

        open("1?account=someone-else&play=1")
        open("1?account=\(account)&play=1")
        XCTAssertTrue(app.buttons["player-play-pause"].waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertEqual(server.requestCount("GET /api/v1/items/1"), 1, "Another viewer's title must not open")

        // Back to the page the player was opened from, then Play it again.
        remote.press(.menu)
        waitUntil("The player closed onto its title page", app: app, timeout: 15) {
            !app.buttons["player-play-pause"].exists && app.buttons["detail:more"].exists
        }
        open("1?account=\(account)&play=1")
        XCTAssertTrue(app.buttons["player-play-pause"].waitForExistence(timeout: 20), "Play works on the page already open: \(app.debugDescription)")

        open("10001?account=\(account)")
        XCTAssertTrue(app.staticTexts["Fixture show"].waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertFalse(app.buttons["player-play-pause"].exists, "The player underneath must be gone")
        assertFocus(app.buttons["detail:more"], in: app, context: "A page without Play starts on More")
        remote.press(.menu)
        XCTAssertTrue(app.viewerTab("Settings").waitForExistence(timeout: 10), "Back leads to Home: \(app.debugDescription)")
    }

    func testSettingsPickerHelpReportAndExactReturn() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin)
        defer { app.terminate() }
        signInToFixture(in: app)
        let settings = app.viewerTab("Settings")
        XCTAssertTrue(settings.waitForExistence(timeout: 15), app.debugDescription)
        reachForSetup(settings, in: app, limit: 8)
        assertFocus(settings, in: app, context: "Settings tab setup")
        remote.press(.select)
        let playback = app.buttons["settings-category-Playback"]
        reachForSetup(playback, in: app, limit: 8)
        assertFocus(playback, in: app, context: "Playback category")
        remote.press(.right)
        let quality = app.descendants(matching: .any).matching(identifier: "settings-quality").firstMatch
        assertFocus(quality, in: app, context: "Quality opener")
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "Settings labels and selected values"
        screenshot.lifetime = .keepAlways
        add(screenshot)
        XCTAssertTrue(app.staticTexts["settings-quality-title"].exists, "The setting name must remain visible beside Auto")
        XCTAssertTrue(app.staticTexts["Audio language"].exists, "Language values must identify their setting")
        XCTAssertTrue(app.staticTexts["Subtitle switching"].exists, "Readiness values must identify their setting")
        remote.press(.select)
        let auto = app.cells.containing(NSPredicate(format: "label == %@", "Auto")).firstMatch
        assertFocus(auto, in: app, context: "Selected Auto quality")
        remote.press(.down)
        let original = app.cells.containing(NSPredicate(format: "label == %@", "Original")).firstMatch
        assertFocus(original, in: app, context: "Original quality choice")
        remote.press(.select)
        assertFocus(quality, in: app, context: "Choosing quality restores setting")
        XCTAssertTrue(app.staticTexts["settings-quality-title"].exists && app.staticTexts["Original"].exists,
                      "The row must keep its name and update its selected value")
        remote.press(.select)
        remote.press(.menu)
        assertFocus(quality, in: app, context: "Quality Back restores setting")
        remote.press(.menu)
        assertFocus(playback, in: app, context: "Playback Back restores category")

        let subtitles = app.buttons["settings-category-Subtitles"]
        reachForSetup(subtitles, in: app, limit: 8)
        assertFocus(subtitles, in: app, context: "Subtitles category")
        remote.press(.right)
        let subtitleSettings = app.descendants(matching: .any).matching(identifier: "settings-ai-subtitles").firstMatch
        assertFocus(subtitleSettings, in: app, context: "Subtitle preferences opener")
        remote.press(.select)
        let subtitleLanguage = app.staticTexts["Subtitle language-title"]
        XCTAssertTrue(subtitleLanguage.waitForExistence(timeout: 10), "The subtitle language must identify its setting")
        XCTAssertGreaterThan(server.requestCount("GET /api/v1/ai-subtitles/preferences"), 0)
        remote.press(.menu)
        assertFocus(subtitleSettings, in: app, context: "Subtitle preferences Back restores the opener")
        remote.press(.menu)
        assertFocus(subtitles, in: app, context: "Subtitles Back restores category")

        let appearance = app.buttons["settings-category-Appearance"]
        reachForSetup(appearance, in: app, limit: 8)
        assertFocus(appearance, in: app, context: "Appearance category")
        remote.press(.right)
        let layout = app.buttons["settings-viewer-layout"]
        assertFocus(layout, in: app, context: "Layout opener")
        for identifier in ["settings-viewer-layout", "Theme", "Appearance", "Poster size", "settings-tv-home-layout", "Library grouping"] {
            XCTAssertTrue(app.staticTexts[identifier + "-title"].exists,
                          "Appearance choices must retain their setting names: " + identifier)
        }
        remote.press(.menu)
        assertFocus(appearance, in: app, context: "Appearance Back restores category")
        let liveTv = app.buttons["settings-category-Live TV"]
        reachForSetup(liveTv, in: app, limit: 8)
        assertFocus(liveTv, in: app, context: "Live TV category")
        remote.press(.right)
        assertFocus(app.buttons["Live TV layout"], in: app, context: "Live TV layout opener")
        XCTAssertTrue(app.staticTexts["Live TV layout-title"].exists)
        remote.press(.menu)
        assertFocus(liveTv, in: app, context: "Live TV Back restores category")
        let help = app.buttons["settings-category-Help"]
        reachForSetup(help, in: app, limit: 8)
        assertFocus(help, in: app, context: "Help category")
        remote.press(.right)
        let report = app.buttons["diagnostics-open"]
        reachForSetup(report, in: app, limit: 8)
        assertFocus(report, in: app, context: "Report opener")
        remote.press(.select)
        let done = app.buttons["diagnostics-done"]
        XCTAssertTrue(done.waitForExistence(timeout: 10), app.debugDescription)
        assertFocus(done, in: app, context: "Report safe Done entry")
        let save = app.buttons["diagnostics-export-tv"]
        XCTAssertTrue(save.exists, "TV report must expose phone handoff")
        remote.press(.right)
        assertFocus(save, in: app, context: "Save on phone primary action")
        let enabled = NSPredicate(format: "enabled == true")
        expectation(for: enabled, evaluatedWith: save)
        waitForExpectations(timeout: 15)
        remote.press(.select)
        let localURL = app.staticTexts["diagnostics-export-url"]
        XCTAssertTrue(localURL.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(app.images["Scan to save this TV's diagnostic ZIP"].exists)
        assertFocus(save, in: app, context: "Explicit phone export shows QR")
        remote.press(.menu)
        assertFocus(report, in: app, context: "Report Back stops export and restores opener")
        remote.press(.select)
        assertFocus(done, in: app, context: "Reopened report safe Done")
        XCTAssertFalse(localURL.exists, "Closing report must stop the local export")
        let advanced = app.buttons["diagnostics-advanced"]
        reachForSetup(advanced, in: app, limit: 8)
        assertFocus(advanced, in: app, context: "Advanced diagnostics opener")
        remote.press(.select)
        XCTAssertTrue(app.navigationBars["Advanced diagnostics"].waitForExistence(timeout: 10), app.debugDescription)
        remote.press(.menu)
        assertFocus(advanced, in: app, context: "Advanced Back restores exact opener")
        reachForSetup(done, in: app, limit: 8)
        assertFocus(done, in: app, context: "Done before close")
        remote.press(.select)
        assertFocus(report, in: app, context: "Done restores exact Report opener")
        remote.press(.menu)
        assertFocus(help, in: app, context: "Help Back restores category")
    }

    func testSearchKeyboardBackRetrySameQueryAndResultReturn() throws {
        let server = try TVNavigationServer(failSearch: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        openRoot("Search", in: app)
        let query = app.textFields["Search movies, shows, and episodes"]
        reachForSetup(query, in: app, limit: 4)
        assertFocus(query, in: app, context: "Search query opener")
        remote.press(.select)
        typeInSystemKeyboard("movie", in: app)
        dismissKeyboard(in: app)
        assertFocus(query, in: app, context: "Keyboard Back restores search field")
        let retry = app.buttons["search:retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 10), app.debugDescription)
        let requests = server.requestCount("/api/v1/search")
        XCTAssertGreaterThan(requests, 0)
        reachForSetup(retry, in: app, limit: 4)
        assertFocus(retry, in: app, context: "Unchanged query Retry")
        server.allowSearchSuccess()
        remote.press(.select)
        let result = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "A Movie 0")).firstMatch
        XCTAssertTrue(result.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertGreaterThan(server.requestCount("/api/v1/search"), requests)
        XCTAssertEqual(query.value as? String, "movie", "Retry must not require a query edit")
        reachForSetup(query, in: app, limit: 4)
        assertFocus(query, in: app, context: "Query before Down into results")
        remote.press(.down)
        assertFocus(result, in: app, context: "Down reaches first search result")
        remote.press(.select)
        XCTAssertTrue(app.buttons["detail:more"].waitForExistence(timeout: 10), app.debugDescription)
        remote.press(.menu)
        assertFocus(result, in: app, context: "Detail Back restores same search result")
    }

    private func openRoot(_ label: String, in app: XCUIApplication) {
        remote.press(.menu)
        let tab = app.viewerTab(label)
        reachForSetup(tab, in: app, limit: 8)
        assertFocus(tab, in: app, context: label + " tab setup")
        remote.press(.select)
    }
}
#endif

#if os(tvOS)
import XCTest

/// Encore's player with the remote: the option panels and More.
@MainActor
final class TVEncorePlayerNavigationTests: TVNavigationTestCase {
    /// Down from the controls opens About; Up and Back each return to the
    /// control the viewer came from, and playback is left alone.
    func testDownOpensAboutAndUpOrBackReturnsToTheSameControl() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(playableEpisode: true)
        let app = openSignIn(origin: try server.start(), layout: .encore, defaults: ["plurx.theme": "marquee"])
        defer { server.stop(); app.terminate() }
        signInToFixture(in: app)
        XCTAssertTrue(app.viewerTab("Home", waiting: 45).exists, app.debugDescription)
        let card = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "The Crossing")).firstMatch
        reachForSetup(card, in: app, limit: 12)
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        reachForSetup(play, in: app, limit: 12)
        remote.press(.select)
        let pause = app.buttons["player-play-pause"], more = app.buttons["player-more"]
        let about = app.buttons["player-about"], words = app.descendants(matching: .any)["player-about-text"]
        XCTAssertTrue(pause.waitForExistence(timeout: 25), "\(server.requests) \(app.debugDescription)")
        assertFocus(pause, in: app, context: "Encore player opens on Pause", timeout: 10)
        XCTAssertTrue(about.exists, "The About handle is under the controls: \(app.debugDescription)")
        XCTAssertFalse(words.exists, "Nothing about the title shows until it is asked for")

        remote.press(.down)
        assertFocus(about, in: app, context: "Down from Pause reaches About")
        XCTAssertTrue(words.waitForExistence(timeout: 5), "About shows the title's words: \(app.debugDescription)")
        XCTAssertEqual(pause.label, "Pause", "Opening About leaves playback running")
        remote.press(.up)
        assertFocus(pause, in: app, context: "Up from About returns to Pause")
        waitUntil("About closes", app: app, timeout: 5) { !words.exists }

        // From the far end of the row, and out with Back.
        reachForSetup(more, in: app, limit: 8)
        remote.press(.down)
        assertFocus(about, in: app, context: "Down from More reaches About")
        XCTAssertTrue(words.waitForExistence(timeout: 5), app.debugDescription)
        remote.press(.menu)
        assertFocus(more, in: app, context: "Back from About returns to More")
        waitUntil("About closes on Back", app: app, timeout: 5) { !words.exists }
        XCTAssertTrue(pause.exists, "Back closed About, not the controls")

        // Up goes back to where the viewer was too, not to the nearest control.
        remote.press(.down)
        assertFocus(about, in: app, context: "Down from More reaches About again")
        remote.press(.up)
        assertFocus(more, in: app, context: "Up from About returns to More")
        waitUntil("About closes on Up", app: app, timeout: 5) { !words.exists }
    }

    func testMoreOpensOnTheCurrentChoiceAndBackRestoresIt() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(playableEpisode: true)
        let app = openSignIn(origin: try server.start(), layout: .encore, defaults: ["plurx.theme": "marquee"])
        defer { server.stop(); app.terminate() }
        signInToFixture(in: app)
        XCTAssertTrue(app.viewerTab("Home", waiting: 45).exists, app.debugDescription)
        let card = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "The Crossing")).firstMatch
        reachForSetup(card, in: app, limit: 12)
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        reachForSetup(play, in: app, limit: 12)
        remote.press(.select)
        let pause = app.buttons["player-play-pause"], more = app.buttons["player-more"]
        XCTAssertTrue(pause.waitForExistence(timeout: 25), "\(server.requests) \(app.debugDescription)")
        assertFocus(pause, in: app, context: "Encore player opens on Pause", timeout: 10)
        remote.press(.select)
        waitUntil("Playback paused", app: app, timeout: 5) { pause.label == "Play" }

        // Subtitles are Off, and that is where its panel opens.
        let subtitles = app.buttons["player-subtitles"]
        reachForSetup(subtitles, in: app, limit: 8)
        remote.press(.select)
        assertFocus(app.buttons["choice:off"], in: app, context: "Encore Subtitles opens on the current track", timeout: 10)
        remote.press(.menu)
        assertFocus(subtitles, in: app, context: "Encore Back restores Subtitles")

        reachForSetup(more, in: app, limit: 4)
        assertFocus(more, in: app, context: "Encore player More")
        XCTAssertFalse(app.buttons["player-playback-info"].exists, "Playback info is in More")
        remote.press(.select)
        let playNext = app.buttons["choice:next-play"], stop = app.buttons["choice:next-stop"]
        XCTAssertTrue(playNext.waitForExistence(timeout: 10), app.debugDescription)
        let current = playNext.isSelected ? playNext : stop, other = playNext.isSelected ? stop : playNext
        assertFocus(current, in: app, context: "Encore player More opens on the current choice")
        for heading in ["When this episode ends", "Help"] {
            XCTAssertTrue(app.staticTexts[heading].exists, "More has no heading \(heading): \(app.debugDescription)")
        }
        XCTAssertLessThanOrEqual(current.frame.maxX, app.frame.maxX - 80, "The panel ends on the safe edge")
        XCTAssertLessThan(more.frame.maxX, current.frame.minX, "The controls end before the panel, not under it")
        let keepCopy = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Keep a reusable copy")).firstMatch
        XCTAssertTrue(["On", "Off"].contains(keepCopy.value as? String ?? ""), "A row says what it is set to: \(keepCopy.debugDescription)")
        remote.press(.menu)
        assertFocus(more, in: app, context: "Encore player Back restores More")

        // The other choice becomes the one it opens on; then put it back.
        for choice in [other, current] {
            remote.press(.select)
            XCTAssertTrue(choice.waitForExistence(timeout: 10), app.debugDescription)
            waitUntil("More takes focus", app: app, timeout: 5) { playNext.hasFocus || stop.hasFocus }
            remote.press(choice == stop ? .down : .up)
            assertFocus(choice, in: app, context: "Encore player More chooses " + choice.label)
            remote.press(.select)
            assertFocus(more, in: app, context: "Encore player More closes on a choice")
        }

        // Playback info opens from More and returns there.
        remote.press(.select)
        let info = app.buttons["choice:info"]
        reachForSetup(info, in: app, limit: 8)
        remote.press(.select)
        // Overview, or the topic last read: Info remembers which.
        let panel = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH %@", "playback-info-")).firstMatch
        XCTAssertTrue(panel.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertLessThanOrEqual(more.frame.maxY, app.frame.maxY, "Playback info moved the controls off the screen")
        remote.press(.menu)
        assertFocus(more, in: app, context: "Encore Playback info returns to More", timeout: 10)
    }

    /// A title from another server has the same player: the same controls, the
    /// same panels, and Back closes a panel, then the controls, then the player.
    func testASharedTitlePlaysInTheSamePlayer() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(playableShared: true)
        let app = openSignIn(origin: try server.start(), layout: .encore, defaults: ["plurx.theme": "marquee"])
        defer { server.stop(); app.terminate() }
        signInToFixture(in: app)
        let play = openSharedTitle(in: app)

        // It never comes: what happened, and Try again, not a black picture.
        server.setSharedStartFailure(true)
        remote.press(.select)
        let first = app.buttons["shared-state-first"]
        waitUntil("The failure is said", app: app, timeout: 60) { first.exists && first.label == "Try again" }
        assertFocus(first, in: app, context: "Shared failure opens on Try again", timeout: 10)
        XCTAssertTrue(app.buttons["shared-state-close"].exists, app.debugDescription)
        server.setSharedStartFailure(false)
        remote.press(.select)

        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 30), "\(server.requests) \(app.debugDescription)")
        assertFocus(pause, in: app, context: "Shared player opens on Pause", timeout: 10)
        let asks = server.sharedAsks
        XCTAssertEqual(asks.decisions.count, 2, "One decision for each try: \(asks)")
        XCTAssertEqual(Set(asks.decisions).count, 1, "Try again asks for the same thing: \(asks)")
        XCTAssertEqual(asks.starts.count, 2, "One start for each try: \(asks)")
        XCTAssertEqual(Set(asks.starts).count, 1, "and from the same place: \(asks)")
        remote.press(.select)
        waitUntil("Playback paused", app: app, timeout: 5) { pause.label == "Play" }
        for old in ["shared-play-pause", "shared-more", "shared-published-captions"] {
            XCTAssertFalse(app.buttons[old].exists, "The old shared controls are gone: \(old)")
        }

        let position = app.staticTexts["player-position"]
        XCTAssertTrue(position.waitForExistence(timeout: 10), app.debugDescription)
        remote.press(.right)
        let forward = app.buttons["player-skip-forward"]
        assertFocus(forward, in: app, context: "Shared skip forward")
        let before = position.label
        remote.press(.select)
        waitUntil("Forward moves the clock", app: app, timeout: 10) { position.label != before }

        for (key, name) in [("player-subtitles", "Subtitles"), ("player-quality", "Quality"), ("player-more", "More")] {
            let opener = app.buttons[key]
            reachForSetup(opener, in: app, limit: 8)
            assertFocus(opener, in: app, context: "Shared \(name) opener")
            remote.press(.select)
            let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:'")).firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 10), app.debugDescription)
            waitUntil("\(name) takes focus", app: app, timeout: 10) {
                app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:' AND hasFocus == true")).count == 1
            }
            if name == "Subtitles" {
                XCTAssertTrue(app.staticTexts["In this title"].exists, app.debugDescription)
                XCTAssertFalse(app.staticTexts["Made from the soundtrack"].exists, "The other server has made none")
            }
            remote.press(.menu)
            assertFocus(opener, in: app, context: "Shared \(name) Back restores its control", timeout: 10)
        }

        // The clock moves before the picture does. A skip that never lands
        // leaves this message up until the player gives up, 30 s later.
        let waiting = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'Waiting for Fixture Source'"))
        waitUntil("The skip made while paused lands", app: app, timeout: 10) { waiting.count == 0 }

        // About is under these controls too, with the other server's words.
        let about = app.buttons["player-about"], words = app.descendants(matching: .any)["player-about-text"]
        XCTAssertFalse(words.exists, "Nothing about the title shows until it is asked for")
        remote.press(.down)
        assertFocus(about, in: app, context: "Down from shared More opens About", timeout: 10)
        XCTAssertTrue(words.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertTrue(words.label.contains("Shared synopsis part 1"), words.label)
        remote.press(.up)
        assertFocus(app.buttons["player-more"], in: app, context: "Up from shared About returns to More", timeout: 10)
        remote.press(.down)
        assertFocus(about, in: app, context: "Down opens shared About again", timeout: 10)
        remote.press(.menu)
        assertFocus(app.buttons["player-more"], in: app, context: "Back from shared About returns to More", timeout: 10)
        waitUntil("About closes when focus leaves it", app: app, timeout: 5) { !words.exists }

        remote.press(.menu)
        waitUntil("Back hides the controls", app: app, timeout: 5) { !pause.exists }
        remote.press(.right)
        assertFocus(app.buttons["player-more"], in: app, context: "Shared controls come back where they were left", timeout: 10)
        remote.press(.menu)
        waitUntil("Back hides the controls again", app: app, timeout: 5) { !pause.exists }
        remote.press(.menu)
        assertFocus(play, in: app, context: "Shared player Back returns to the title", timeout: 15)
    }

    private func openSharedTitle(in app: XCUIApplication) -> XCUIElement {
        let libraries = app.viewerTab("Libraries", waiting: 45)
        XCTAssertTrue(libraries.exists, app.debugDescription)
        let inBar = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'viewer-tab-' AND hasFocus == true"))
        for _ in 0..<4 where inBar.count == 0 { remote.press(.up) }
        reachForSetup(libraries, in: app, limit: 8)
        assertFocus(libraries, in: app, context: "Encore Libraries tab")
        remote.press(.select)
        // The shelf and its full library both contain the fixture title.
        // Open See All first, then select the card in the shared grid.
        let shared = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'library-open-shared:'")).firstMatch
        reachForSetup(shared, in: app, limit: 12)
        assertFocus(shared, in: app, context: "Encore shared library opener")
        remote.press(.select)
        let title = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'shared:item:' AND label CONTAINS %@", "Shared fixture title")).firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 20), app.debugDescription)
        reachForSetup(title, in: app, limit: 8)
        assertFocus(title, in: app, context: "Encore shared title opener")
        remote.press(.select)
        let play = app.buttons["detail:play"]
        XCTAssertTrue(play.waitForExistence(timeout: 20), app.debugDescription)
        reachForSetup(play, in: app, limit: 8)
        return play
    }
}
#endif

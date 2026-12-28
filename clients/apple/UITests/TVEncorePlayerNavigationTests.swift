#if os(tvOS)
import XCTest

/// Encore's player with the remote: the option panels and More.
@MainActor
final class TVEncorePlayerNavigationTests: TVNavigationTestCase {
    func testMoreOpensOnTheCurrentChoiceAndBackRestoresIt() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(playableEpisode: true)
        let app = openSignIn(origin: try server.start(), layout: .encore, defaults: ["plurx.theme": "marquee"])
        defer { server.stop(); app.terminate() }
        signInToFixture(in: app)
        XCTAssertTrue(app.viewerTab("Home").waitForExistence(timeout: 45), app.debugDescription)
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
}
#endif

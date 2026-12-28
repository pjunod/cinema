#if os(tvOS)
import XCTest

/// Encore's Live TV with the remote: the switcher, the four views, Back.
@MainActor
final class TVEncoreLiveNavigationTests: TVNavigationTestCase {
    /// `view` fixes the view Live TV opens on; without it the saved one opens.
    private func openLiveTv(_ server: TVNavigationServer, view: String? = "list") throws -> XCUIApplication {
        let app = openSignIn(origin: try server.start(), layout: .encore, liveTvView: view,
                             defaults: ["plurx.theme": "marquee"])
        signInToFixture(in: app)
        enterLiveTv(app)
        return app
    }

    private func enterLiveTv(_ app: XCUIApplication) {
        let live = app.viewerTab("Live TV")
        XCTAssertTrue(live.waitForExistence(timeout: 45), app.debugDescription)
        reachForSetup(live, in: app, limit: 8)
        remote.press(.select)
    }

    private func press(_ button: XCUIRemote.Button, reaches target: XCUIElement, _ context: String, in app: XCUIApplication) {
        remote.press(button)
        assertFocus(target, in: app, context: context)
    }

    /// Any control whose name begins so: a programme's cell, a filter.
    private func control(_ prefix: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@ AND hasFocus == true", prefix)).firstMatch
    }

    /// Recordings used to be the only view television remembered, so one visit
    /// to it made Live TV open there from then on.
    func testOnNowOpensNextTimeAfterReturningFromRecordings() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(homeTitles: true, liveLineup: true)
        let app = try openLiveTv(server, view: nil)
        defer { server.stop(); app.terminate() }
        let onNow = app.buttons["live-view-on-now"], recordings = app.buttons["live-view-recordings"]
        let row = app.buttons["live-tv-channel-4"], filter = app.buttons["chip:upcoming"]
        reachForSetup(recordings, in: app, limit: 12)
        remote.press(.select)
        XCTAssertTrue(filter.waitForExistence(timeout: 10), app.debugDescription)
        reachForSetup(onNow, in: app, limit: 8)
        remote.press(.select)
        assertFocus(row, in: app, context: "Encore On now after Recordings", timeout: 10)
        app.terminate()
        app.launch()
        enterLiveTv(app)
        assertFocus(row, in: app, context: "Encore On now opens after a restart", timeout: 15)
        XCTAssertFalse(filter.exists)
    }

    func testTheSwitcherReachesTheFourViewsAndBackLeavesThem() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(homeTitles: true, liveLineup: true)
        let app = try openLiveTv(server)
        defer { server.stop(); app.terminate() }
        let tab = app.viewerTab("Live TV")
        let row = app.buttons["live-tv-channel-4"]
        let onNow = app.buttons["live-view-on-now"], guide = app.buttons["live-view-guide"]
        let recordings = app.buttons["live-view-recordings"], channels = app.buttons["live-view-channels"]
        assertFocus(row, in: app, context: "Encore Live TV arrives on a channel", timeout: 15)
        capture("Encore On now", in: app)
        XCTAssertFalse(app.navigationBars["Live TV"].exists, "The tab says where the viewer is; the page has no title of its own")
        press(.up, reaches: onNow, "Encore Up from the first channel", in: app)
        press(.right, reaches: guide, "Encore Guide segment", in: app)
        press(.right, reaches: recordings, "Encore Recordings segment", in: app)
        press(.right, reaches: channels, "Encore Channels segment", in: app)
        press(.right, reaches: app.buttons["live-search"], "Encore Search", in: app)
        let more = app.buttons["live-more"]
        press(.right, reaches: more, "Encore Live TV More", in: app)

        // More is a panel at the side; one Back closes it onto More.
        remote.press(.select)
        XCTAssertTrue(app.buttons["choice:favorites"].waitForExistence(timeout: 5), app.debugDescription)
        assertFocus(app.buttons["choice:favorites"], in: app, context: "Encore Live TV More opens on its first choice")
        press(.menu, reaches: more, "Encore Back restores More", in: app)
        for _ in 0..<2 { remote.press(.left) }
        for _ in 0..<2 where !guide.hasFocus { remote.press(.left) }
        assertFocus(guide, in: app, context: "Encore back to the Guide segment")

        // The guide, its time steps above it, and the cell it returns to.
        remote.press(.select)
        waitUntil("The guide takes focus", app: app, timeout: 10) { self.control("live-guide-programme:news:", in: app).exists }
        capture("Encore guide", in: app)
        remote.press(.down)
        waitUntil("The guide moves down a channel", app: app, timeout: 5) { self.control("live-guide-programme:two:", in: app).exists }
        remote.press(.up)
        press(.up, reaches: app.buttons["live-guide-now"], "Encore time steps above the guide", in: app)
        press(.up, reaches: guide, "Encore Guide segment above the time steps", in: app)

        // Recordings lies over the guide; Back returns to the guide.
        press(.right, reaches: recordings, "Encore Recordings from the guide", in: app)
        remote.press(.select)
        XCTAssertTrue(app.buttons["chip:upcoming"].waitForExistence(timeout: 10), app.debugDescription)
        assertFocus(recordings, in: app, context: "Encore Recordings keeps its segment")
        remote.press(.down)
        waitUntil("Down enters Recordings", app: app, timeout: 5) { self.control("chip:", in: app).exists }
        remote.press(.menu)
        waitUntil("Back from Recordings returns to the guide", app: app, timeout: 10) { self.control("live-guide-programme:", in: app).exists }

        // From a root view: the tab, then Home.
        press(.menu, reaches: tab, "Encore Back from the guide reaches the tab", in: app)
        press(.down, reaches: guide, "Encore Down returns to the open view", in: app)
        press(.left, reaches: onNow, "Encore On now segment", in: app)
        remote.press(.select)
        assertFocus(row, in: app, context: "Encore On now opens on a channel")
        press(.menu, reaches: tab, "Encore Back from On now reaches the tab", in: app)
        press(.menu, reaches: app.viewerTab("Home"), "Encore Back from the tab reaches Home", in: app)
        XCTAssertTrue(app.viewerTab("Home").isSelected)
    }

    /// Full screen: the controls hide, any arrow brings them back, More is a
    /// side panel, and Back ends on the channel that was playing.
    func testFullScreenControlsHideOpenMoreAndReturnToTheChannel() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(homeTitles: true, liveLineup: true)
        let app = try openLiveTv(server)
        defer { server.stop(); app.terminate() }
        let row = app.buttons["live-tv-channel-4"]
        assertFocus(row, in: app, context: "Encore channel before full screen", timeout: 15)
        remote.press(.select)
        let pause = app.buttons["live-player-play"], more = app.buttons["live-player-more"]
        assertFocus(app.buttons["live-player-reveal"], in: app, context: "Encore full-screen controls hide", timeout: 25)
        XCTAssertFalse(pause.exists)
        press(.right, reaches: pause, "Encore full-screen controls return on Pause", in: app)
        capture("Encore full screen", in: app)
        press(.right, reaches: app.buttons["live-player-guide"], "Encore full-screen Guide", in: app)
        press(.right, reaches: app.buttons["live-player-channels"], "Encore full-screen Channels", in: app)
        press(.right, reaches: app.buttons["live-player-info"], "Encore full-screen Info", in: app)
        press(.right, reaches: more, "Encore full-screen More", in: app)
        remote.press(.select)
        assertFocus(app.buttons["choice:captions"], in: app, context: "Encore full-screen More panel", timeout: 10)
        // Captions is a panel of its own. It takes the remote as More gives it up.
        remote.press(.select)
        assertFocus(app.buttons["choice:auto"], in: app, context: "Encore full-screen Captions from More", timeout: 10)
        press(.down, reaches: app.buttons["choice:off"], "Encore full-screen Captions choices", in: app)
        press(.menu, reaches: more, "Encore full-screen Back closes Captions", in: app)
        remote.press(.select)
        assertFocus(app.buttons["choice:captions"], in: app, context: "Encore full-screen More opens again", timeout: 10)
        press(.menu, reaches: more, "Encore full-screen Back restores More", in: app)
        for _ in 0..<3 { remote.press(.left) }
        assertFocus(app.buttons["live-player-guide"], in: app, context: "Encore back to full-screen Guide")
        remote.press(.select)
        waitUntil("The guide opens over the picture", app: app, timeout: 10) { self.control("live-guide-programme:news:", in: app).exists }
        capture("Encore guide over the picture", in: app)
        press(.menu, reaches: app.buttons["live-player-guide"], "Encore full-screen Back closes the guide", in: app)
        remote.press(.menu)
        waitUntil("Back hides the controls", app: app, timeout: 5) { !pause.exists }
        press(.menu, reaches: row, "Encore Back returns to the channel", in: app)
        capture("Encore On now while watching", in: app)
        XCTAssertTrue(app.buttons["live-view-on-now"].isSelected)

        // The page's More hands over to Captions the same way.
        let pageMore = app.buttons["live-more"], captions = app.buttons["choice:captions"]
        press(.up, reaches: app.buttons["live-view-on-now"], "Encore toolbar with the picture playing", in: app)
        reachForSetup(pageMore, in: app, limit: 8)
        remote.press(.select)
        XCTAssertTrue(captions.waitForExistence(timeout: 5), app.debugDescription)
        reachForSetup(captions, in: app, limit: 8)
        remote.press(.select)
        assertFocus(app.buttons["choice:auto"], in: app, context: "Encore Captions from the page's More", timeout: 10)
        press(.menu, reaches: pageMore, "Encore Back closes Captions on the page", in: app)
    }

    /// Channels, from the switcher: its list, what is on beside it, and the
    /// rows that cannot be watched.
    func testChannelsOpensOnAChannelAndItsListAndButtonsLeadToEachOther() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(homeTitles: true, showcase: true, liveLineup: true, channelLineup: .full)
        let app = try openLiveTv(server)
        defer { server.stop(); app.terminate() }
        let segment = app.buttons["live-view-channels"], favourites = app.buttons["channels-favorites"], more = app.buttons["channels-more"]
        func row(_ id: String) -> XCUIElement { app.buttons["channel-row:" + id] }
        // Home has read some of these titles for itself.
        let items = [704, 701, 801, 806, 808, 811, 812, 813, 815, 821]
        let before = items.map { server.requestCount("/api/v1/items/\($0)") }
        openChannels(app)
        assertFocus(row("harbor"), in: app, context: "Encore Channels opens on its first channel", timeout: 15)
        Thread.sleep(forTimeInterval: 1)
        capture("Encore Channels on now", in: app)
        XCTAssertEqual(app.staticTexts["channels-count"].label, "12 channels")
        // Along the picture's buttons and back to the same channel.
        press(.down, reaches: row("northfield"), "Encore second channel", in: app)
        press(.right, reaches: app.buttons["channel-watch"], "Encore Right from a channel reaches Watch", in: app)
        press(.right, reaches: app.buttons["channel-from-start"], "Encore Watch from start", in: app)
        press(.right, reaches: app.buttons["channel-favorite"], "Encore channel Favorite", in: app)
        for _ in 0..<2 { remote.press(.left) }
        press(.left, reaches: row("northfield"), "Encore Left returns to the same channel", in: app)
        // Only the rows that have been on screen have asked for their titles.
        for item in [811, 812, 813] { XCTAssertEqual(server.requestCount("/api/v1/items/\(item)"), 0, "\(item) is below the screen") }
        // A channel that is not ready keeps focus and says why.
        reach(row("new"), pressing: .down, in: app)
        XCTAssertTrue(row("new").label.contains("Getting ready"), row("new").label)
        remote.press(.select)
        assertFocus(row("new"), in: app, context: "Encore channel that is not ready keeps focus")
        XCTAssertFalse(app.buttons["channel-watch"].exists)
        reach(row("winter"), pressing: .down, in: app)
        waitUntil("The last rows look their titles up", app: app, timeout: 5) { server.requestCount("/api/v1/items/813") == 1 }
        XCTAssertTrue(row("winter").label.contains("Switched off"), row("winter").label)
        capture("Encore Channels not ready", in: app)
        // The header, and Favorites.
        reach(row("harbor"), pressing: .up, in: app, limit: 14)
        for (item, earlier) in zip(items, before) {
            XCTAssertEqual(server.requestCount("/api/v1/items/\(item)") - earlier, 1, "\(item) is asked for once")
        }
        press(.up, reaches: segment, "Encore Up from the first channel reaches Channels", in: app)
        reachForSetup(favourites, in: app, limit: 6)
        remote.press(.select)
        waitUntil("Favorites leaves two channels", app: app, timeout: 5) { app.staticTexts["channels-count"].label == "2 channels" }
        remote.press(.select)
        press(.right, reaches: more, "Encore Channels More", in: app)
        remote.press(.select)
        assertFocus(app.buttons["choice:refresh"], in: app, context: "Encore Channels More panel", timeout: 10)
        press(.menu, reaches: more, "Encore Back restores Channels More", in: app)
    }

    func testNoChannelsYetStaysOnTheSwitcher() throws {
        let server = try TVNavigationServer(homeTitles: true, showcase: true, liveLineup: true, channelLineup: .empty)
        let app = try openLiveTv(server)
        defer { server.stop(); app.terminate() }
        openChannels(app)
        XCTAssertTrue(app.staticTexts["No channels yet"].waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(app.buttons["live-view-channels"], in: app, context: "Encore Channels with none yet")
        capture("Encore Channels none yet", in: app)
        XCTAssertFalse(app.buttons["channels-more"].exists)
    }

    /// From the On now list to Channels, through the switcher.
    private func openChannels(_ app: XCUIApplication) {
        assertFocus(app.buttons["live-tv-channel-4"], in: app, context: "Encore Live TV before Channels", timeout: 15)
        press(.up, reaches: app.buttons["live-view-on-now"], "Encore switcher before Channels", in: app)
        for _ in 0..<3 { remote.press(.right) }
        assertFocus(app.buttons["live-view-channels"], in: app, context: "Encore Channels segment")
        remote.press(.select)
    }

    private func reach(_ target: XCUIElement, pressing button: XCUIRemote.Button, in app: XCUIApplication, limit: Int = 12) {
        for _ in 0..<limit where !(target.exists && target.hasFocus) { remote.press(button) }
        assertFocus(target, in: app, context: "Reached \(target.identifier)")
    }

    private func capture(_ name: String, in app: XCUIApplication) {
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("PlurxNavigationCaptures")
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let path = directory.appendingPathComponent(name + ".png")
        try? app.screenshot().pngRepresentation.write(to: path)
        print("NAVIGATION_SCREENSHOT_PATH=\(path.path)")
    }
}
#endif

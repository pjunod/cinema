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

    /// The guide and the recordings are pages of Live TV, not panels over it:
    /// the picture stays on show through all three, at the size chosen, and
    /// one tuner session carries through to full screen and its guide.
    func testLiveTvKeepsThePictureAcrossOnNowGuideAndRecordings() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = XCUIApplication()
        app.launch()
        defer { app.terminate() }
        signIn(app, origin: origin)
        // The system's offer to save the fixture password can arrive late, and
        // it misses a tap that lands while it is still sliding in.
        let notNow = app.buttons["Not Now"]
        if notNow.waitForExistence(timeout: 8) {
            for _ in 0..<4 where notNow.exists {
                notNow.tap()
                _ = notNow.waitForNonExistence(timeout: 3)
            }
        }
        XCTAssertTrue(app.staticTexts["cinema"].waitForExistence(timeout: 20), app.debugDescription)
        let live = app.viewerTab("Live TV", waiting: 20)
        XCTAssertTrue(live.exists, app.debugDescription)
        // Live TV reopens on the view it was left on; start from On now.
        let onNow = app.buttons["live-view-on-now"]
        for _ in 0..<3 where !(onNow.exists && onNow.isHittable) {
            live.tap()
            _ = onNow.waitForExistence(timeout: 8)
        }
        XCTAssertTrue(onNow.isHittable, app.debugDescription)
        onNow.tap()
        let channel = app.buttons["live-tv-channel-12.1"]
        XCTAssertTrue(channel.waitForExistence(timeout: 10) && channel.isHittable, app.debugDescription)
        channel.tap()

        let full = app.buttons.matching(NSPredicate(format: "label == %@", "Full screen")).firstMatch
        XCTAssertTrue(full.waitForExistence(timeout: 25), "The picture and its size control appear\n\(app.debugDescription)")
        keepScreenshot(app, "live-on-now")
        for size in ["Small picture", "Large picture"] {
            app.buttons[size].firstMatch.tap()
            XCTAssertTrue(app.buttons[size].firstMatch.isSelected, "\(size) is chosen in place")
            keepScreenshot(app, "live-on-now-" + size.replacingOccurrences(of: " ", with: "-").lowercased())
        }

        app.buttons["live-view-guide"].tap()
        XCTAssertTrue(app.scrollViews["live-guide-grid"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(full.exists, "The picture stays above the guide")
        XCTAssertFalse(app.buttons["Close"].exists, "The guide is a page, not a panel to close")
        keepScreenshot(app, "live-guide")

        app.buttons["live-view-recordings"].tap()
        XCTAssertTrue(app.buttons["live-view-recordings"].isSelected, app.debugDescription)
        XCTAssertFalse(app.scrollViews["live-guide-grid"].exists, app.debugDescription)
        XCTAssertTrue(full.exists, "The picture stays above the recordings")
        keepScreenshot(app, "live-recordings")

        full.tap()
        let exit = app.buttons["Exit full screen"]
        XCTAssertTrue(exit.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.buttons["Stream information"].exists, "Full screen offers stream information")
        keepScreenshot(app, "live-full-screen")
        app.buttons["Guide"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Close"].waitForExistence(timeout: 5), app.debugDescription)
        keepScreenshot(app, "live-full-screen-guide")
        XCTAssertEqual(server.requestCount("POST /api/v1/live-tv/channels/news/sessions"), 1,
                       "Changing page, size or going full screen never retunes")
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

    /// About is a bar under the controls: a tap or a pull brings the words up
    /// with the controls still live above them, upright and on its side.
    func testEncorePlayerBringsUpWhatIsPlaying() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = launchEncore()
        defer { app.terminate() }
        signIn(app, origin: origin)
        reachPlayableMovie(app).tap()
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        play.tap()
        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        let about = app.buttons["player-about"], startOver = app.buttons["player-about-start-over"]
        if !about.exists { app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)).tap() }
        XCTAssertTrue(pause.waitForExistence(timeout: 5), app.debugDescription)
        // Paused, so the controls stay for the rest.
        pause.tap()
        XCTAssertTrue(about.waitForExistence(timeout: 5) && about.isHittable, app.debugDescription)
        XCTAssertFalse(startOver.exists, "Nothing about the title shows until it is asked for")
        let restingTransport = pause.frame.midY

        about.tap()
        XCTAssertTrue(startOver.waitForExistence(timeout: 5) && startOver.isHittable, app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-about-portrait")
        XCTAssertLessThan(pause.frame.midY, restingTransport, "The controls rise with the words")
        XCTAssertTrue(pause.isHittable && app.buttons["player-more"].isHittable, "The controls stay live above About")
        XCTAssertGreaterThan(startOver.frame.minY, app.buttons["player-more"].frame.maxY, startOver.debugDescription)
        XCTAssertLessThanOrEqual(startOver.frame.maxY, app.frame.maxY, startOver.debugDescription)

        XCUIDevice.shared.orientation = .landscapeLeft
        let turned = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in app.frame.width > app.frame.height && about.isHittable }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [turned], timeout: 10), .completed, app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-about-landscape")
        XCTAssertTrue(startOver.isHittable && pause.isHittable, app.debugDescription)
        XCUIDevice.shared.orientation = .portrait
        let upright = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in app.frame.height > app.frame.width && about.isHittable }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [upright], timeout: 10), .completed, app.debugDescription)

        // A pull down on the bar puts the words away.
        about.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            .press(forDuration: 0.1, thenDragTo: about.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 4)))
        let away = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: startOver)
        XCTAssertEqual(XCTWaiter.wait(for: [away], timeout: 5), .completed, app.debugDescription)
        XCTAssertTrue(pause.isHittable, app.debugDescription)
    }

    /// Encore's player on a phone: the choices open in its sheet and close
    /// back to the player, and More holds what the controls do not name.
    func testEncorePlayerOpensItsChoicesInASheet() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = launchEncore()
        defer { app.terminate() }
        signIn(app, origin: origin)
        reachPlayableMovie(app).tap()
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 15), app.debugDescription)
        play.tap()
        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        let more = app.buttons["player-more"]
        if !more.exists { app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)).tap() }
        XCTAssertTrue(pause.waitForExistence(timeout: 5), app.debugDescription)
        pause.tap()
        XCTAssertTrue(more.waitForExistence(timeout: 5), app.debugDescription)
        for control in [more, app.buttons["player-subtitles"], app.buttons["player-playback-info"], app.buttons["Close"]] {
            XCTAssertTrue(control.isHittable, app.debugDescription)
            XCTAssertGreaterThanOrEqual(control.frame.height, 44, control.debugDescription)
        }
        let transport = ["player-skip-back-30", "player-skip-back", "player-play-pause", "player-skip-forward", "player-skip-forward-30"]
            .map { app.buttons[$0] }
        for button in transport {
            XCTAssertTrue(button.isHittable, button.debugDescription)
            XCTAssertGreaterThan(button.frame.midY, app.frame.midY)
        }
        for (left, right) in zip(transport, transport.dropFirst()) {
            XCTAssertLessThan(left.frame.midX, right.frame.midX)
        }
        keepScreenshot(app, "encore-player-portrait")
        more.tap()
        let copy = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Keep a reusable copy")).firstMatch
        XCTAssertTrue(copy.waitForExistence(timeout: 5), app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-player-more-portrait")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1)).tap()
        let gone = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: copy)
        XCTAssertEqual(XCTWaiter.wait(for: [gone], timeout: 5), .completed, app.debugDescription)
        XCTAssertTrue(more.isHittable, app.debugDescription)

        XCUIDevice.shared.orientation = .landscapeLeft
        let turned = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in app.frame.width > app.frame.height && more.isHittable }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [turned], timeout: 10), .completed, app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-player-landscape")
        let subtitles = app.buttons["player-subtitles"], opener = subtitles.frame
        subtitles.tap()
        let off = app.buttons["choice:off"], closePicker = app.buttons["Close subtitles"]
        XCTAssertTrue(off.waitForExistence(timeout: 5) && closePicker.isHittable, app.debugDescription)
        XCTAssertLessThan(off.frame.maxY, opener.minY)
        keepScreenshot(app, "encore-player-subtitles-landscape")
        closePicker.tap()
        XCTAssertTrue(off.waitForNonExistence(timeout: 5))
        XCTAssertTrue(subtitles.isHittable)
    }

    /// Encore's Live TV on touch: every view from one switcher, one tuner
    /// session, and full screen opened and left again.
    func testEncoreLiveTvMovesBetweenItsViewsWithoutRetuning() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(liveLineup: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = launchEncore()
        defer { app.terminate(); XCUIDevice.shared.orientation = .portrait }
        signIn(app, origin: origin)
        let notNow = app.buttons["Not Now"]
        if notNow.waitForExistence(timeout: 8) { notNow.tap() }
        let phone = UIDevice.current.userInterfaceIdiom == .phone
        if !phone { XCUIDevice.shared.orientation = .landscapeLeft }
        let live = app.viewerTab("Live TV", waiting: 20), onNow = app.buttons["live-view-on-now"]
        XCTAssertTrue(live.exists, app.debugDescription)
        for _ in 0..<3 where !(onNow.exists && onNow.isHittable) {
            live.tap()
            _ = onNow.waitForExistence(timeout: 8)
        }
        XCTAssertTrue(onNow.isHittable, app.debugDescription)
        onNow.tap()
        let channel = app.buttons["live-tv-channel-4"]
        XCTAssertTrue(channel.waitForExistence(timeout: 10) && channel.isHittable, app.debugDescription)
        channel.tap()
        let watch = app.buttons["live-watch-programme"].firstMatch
        XCTAssertTrue(watch.waitForExistence(timeout: 10) && watch.isHittable, app.debugDescription)
        XCTAssertFalse(server.requests.contains { $0.contains("POST") && $0.hasSuffix("/sessions") && $0.contains("/live-tv/channels/") },
                       "Reading the listing must not request a tuner")
        keepScreenshot(app, "encore-live-on-now")
        watch.tap()
        // The channel opens in the page's picture; full screen is asked for.
        let full = app.buttons["live-full-screen"], exit = app.buttons["Exit full screen"]
        XCTAssertTrue(full.waitForExistence(timeout: 25), app.debugDescription)
        XCTAssertFalse(exit.exists, "Choosing a channel never forces full screen")
        XCTAssertTrue(onNow.waitForExistence(timeout: 10) && onNow.isHittable, app.debugDescription)
        if !phone { XCTAssertTrue(channel.isSelected, "Returning from live playback keeps the selected station") }
        let more = app.buttons["live-more"].firstMatch
        more.tap()
        let hide = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Hide protected channels")).firstMatch
        XCTAssertTrue(hide.waitForExistence(timeout: 5), app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-live-more")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.05, dy: 0.12)).tap()
        let closed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: hide)
        XCTAssertEqual(XCTWaiter.wait(for: [closed], timeout: 5), .completed, app.debugDescription)

        app.buttons["live-view-guide"].tap()
        XCTAssertTrue(app.scrollViews["live-guide-grid"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(full.exists, "The tuned programme remains available from the guide")
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-live-guide")
        app.buttons["live-view-recordings"].tap()
        XCTAssertTrue(app.buttons["live-view-recordings"].isSelected, app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-live-recordings")
        full.tap()
        XCTAssertTrue(exit.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(app.buttons["live-view-on-now"].isHittable, "Full screen covers the page and its bar")
        keepScreenshot(app, "encore-live-full")
        exit.tap()
        XCTAssertTrue(onNow.waitForExistence(timeout: 10), app.debugDescription)
        let sessions = server.requests.filter { $0.contains("POST") && $0.hasSuffix("/sessions") && $0.contains("/live-tv/channels/") }
        XCTAssertEqual(sessions.reduce(0) { $0 + server.requestCount($1) }, 1,
                       "Changing view or going full screen never retunes: \(server.requests)")
        if phone {
            let channels = app.buttons["live-view-channels"]
            XCTAssertTrue(channels.exists, app.debugDescription)
            if !channels.isHittable { app.buttons["live-view-recordings"].swipeLeft() }
            channels.tap()
            XCTAssertTrue(channels.isSelected, app.debugDescription)
            Thread.sleep(forTimeInterval: 1)
            keepScreenshot(app, "encore-live-channels")
        }
        onNow.tap()
    }

    /// Every state of Encore's Live TV: the picture over the guide, the guide
    /// expanded, full screen with the guide over it, and stopped. Each has its
    /// way out in words, and Stop, whatever the picture's size.
    func testEncoreLiveTvKeepsItsControlsInEveryLayout() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(liveLineup: true)
        let origin = try server.start()
        addTeardownBlock { @MainActor in XCUIDevice.shared.orientation = .portrait }
        defer { server.stop() }
        let phone = UIDevice.current.userInterfaceIdiom == .phone
        XCUIDevice.shared.orientation = .portrait
        let app = launchEncore()
        defer { app.terminate() }
        // Upright: on its side an iPad's keyboard covers Sign in.
        signIn(app, origin: origin)
        let notNow = app.buttons["Not Now"]
        if notNow.waitForExistence(timeout: 8) { notNow.tap() }
        if !phone { XCUIDevice.shared.orientation = .landscapeLeft }
        let live = app.viewerTab("Live TV"), guideView = app.buttons["live-view-guide"]
        XCTAssertTrue(live.waitForExistence(timeout: 20), app.debugDescription)
        for _ in 0..<3 where !(guideView.exists && guideView.isHittable) {
            live.tap()
            _ = guideView.waitForExistence(timeout: 8)
        }
        guideView.tap()
        let grid = app.scrollViews["live-guide-grid"], size = app.buttons["live-guide-size"]
        let stop = app.buttons["live-stop"].firstMatch, pause = app.buttons["live-play-pause"].firstMatch, full = app.buttons["live-full-screen"]
        let exit = app.buttons["live-exit-full-screen"], again = app.buttons["live-watch-again"]
        // Full screen covers the page without removing it, so a control can
        // exist twice; the one a finger reaches is the one that counts.
        func touchable(_ element: XCUIElement) -> XCUIElement? {
            guard element.waitForExistence(timeout: 10) else { return nil }
            let id = element.identifier.isEmpty ? nil : element.identifier
            guard let id else { return element.isHittable ? element : nil }
            return app.descendants(matching: element.elementType).matching(identifier: id).allElementsBoundByIndex.first { $0.isHittable }
        }
        func reachable(_ elements: [XCUIElement], _ state: String) {
            for wanted in elements {
                guard let element = touchable(wanted) else { return XCTFail("\(state): \(wanted) cannot be touched\n\(app.debugDescription)") }
                XCTAssertTrue(app.frame.contains(element.frame), "\(state): \(element.frame) is on the screen")
                XCTAssertGreaterThanOrEqual(element.frame.height, 43.5, "\(state): \(element) is a full target")
            }
            Thread.sleep(forTimeInterval: 1)
            keepScreenshot(app, "live-layout-" + state)
        }
        func cell(_ channel: String) -> XCUIElement {
            grid.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "live-guide-programme:\(channel):")).firstMatch
        }
        XCTAssertTrue(cell("news").waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertFalse(size.exists, "With no picture there is no size to choose")
        if !phone {
            XCTAssertTrue(app.descendants(matching: .any)["live-nothing-playing"].firstMatch.waitForExistence(timeout: 5), app.debugDescription)
            keepScreenshot(app, "live-layout-nothing")
        }

        // A programme is read, and its station is watched.
        cell("news").tap()
        XCTAssertTrue(app.buttons["live-watch-programme"].firstMatch.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(stop.exists, "Reading a programme never starts a channel")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.12)).tap()
        XCTAssertTrue(app.buttons["live-watch-programme"].firstMatch.waitForNonExistence(timeout: 5), app.debugDescription)
        grid.buttons["4, Harbor One"].tap()
        reachable([pause, stop, full, size], "watching")
        XCTAssertFalse(exit.exists, "Choosing a channel never forces full screen")
        XCTAssertEqual(size.label, "Expand guide")
        let shortGuide = grid.frame.height
        if !phone { XCTAssertLessThan(full.frame.maxY, grid.frame.minY, "The guide is under the picture") }

        size.tap()
        reachable([pause, stop, full, size], "expanded")
        XCTAssertEqual(size.label, "Show picture")
        XCTAssertGreaterThan(grid.frame.height, shortGuide + 60, "The guide takes the picture's room")

        full.tap()
        // The controls leave by themselves while a channel plays, and one tap
        // brings them all back. Paused, they stay.
        XCTAssertTrue(exit.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(exit.waitForNonExistence(timeout: 15), "The controls hide while the picture plays")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.4)).tap()
        XCTAssertTrue(exit.waitForExistence(timeout: 5), "A tap brings Exit full screen back")
        try XCTUnwrap(touchable(pause), app.debugDescription).tap()
        reachable([exit, pause, stop, app.buttons["live-player-guide"]], "full-screen")
        try XCTUnwrap(touchable(pause), app.debugDescription).tap()
        if !exit.exists { app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.4)).tap() }
        app.buttons["live-player-guide"].tap()
        let hide = app.buttons["Hide guide"]
        reachable([hide, exit, stop], "full-screen-guide")
        // Dragging the bar down closes the guide, and only the guide.
        let bar = hide.coordinate(withNormalizedOffset: CGVector(dx: -0.6, dy: 0.5))
        bar.press(forDuration: 0.05, thenDragTo: bar.withOffset(CGVector(dx: 0, dy: 200)))
        XCTAssertTrue(hide.waitForNonExistence(timeout: 5), "The bar hides the guide")
        Thread.sleep(forTimeInterval: 1)
        XCTAssertFalse(full.exists && full.isHittable, "Closing the guide does not leave full screen")
        if !exit.waitForExistence(timeout: 2) { app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.4)).tap() }
        exit.tap()
        XCTAssertTrue(size.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(size.label, "Show picture", "Full screen returns to the layout it was opened from")

        // The bar is a handle too: down shows the picture, up expands the guide.
        func drag(_ distance: CGFloat) {
            let bar = size.coordinate(withNormalizedOffset: CGVector(dx: -0.6, dy: 0.5))
            bar.press(forDuration: 0.05, thenDragTo: bar.withOffset(CGVector(dx: 0, dy: distance)))
        }
        drag(120)
        waitForLabel(size, "Expand guide")
        drag(-120)
        waitForLabel(size, "Show picture")
        size.tap()
        waitForLabel(size, "Expand guide")

        // Swiping down on the picture leaves full screen as well.
        full.tap()
        XCTAssertTrue(exit.waitForExistence(timeout: 10), app.debugDescription)
        let middle = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3))
        middle.press(forDuration: 0.05, thenDragTo: middle.withOffset(CGVector(dx: 0, dy: 260)))
        XCTAssertTrue(exit.waitForNonExistence(timeout: 5), "A swipe down leaves full screen")
        let started = server.requests.filter { $0.contains("POST") && $0.hasSuffix("/sessions") && $0.contains("/live-tv/channels/") }
        XCTAssertEqual(started.reduce(0) { $0 + server.requestCount($1) }, 1, "No layout retunes: \(server.requests)")

        if phone {
            XCUIDevice.shared.orientation = .landscapeLeft
            Thread.sleep(forTimeInterval: 2)
            app.buttons["live-view-on-now"].tap()
            reachable([pause, stop, full, app.buttons["live-tv-channel-4"]], "on-its-side")
            XCTAssertLessThanOrEqual(stop.frame.maxY, live.frame.minY, "The tab bar covers none of the controls")
            XCUIDevice.shared.orientation = .portrait
            Thread.sleep(forTimeInterval: 2)
            guideView.tap()
        } else {
            // Another channel's later programme is read beside the picture.
            cell("two").tap()
            reachable([app.buttons["live-show-playing"], app.buttons["live-watch-programme"], pause, stop, full], "reading-another")
            app.buttons["live-show-playing"].tap()
            XCTAssertTrue(app.buttons["live-watch-programme"].waitForNonExistence(timeout: 5), app.debugDescription)
            XCUIDevice.shared.orientation = .portrait
            Thread.sleep(forTimeInterval: 2)
            reachable([pause, stop, full, size], "portrait")
            XCUIDevice.shared.orientation = .landscapeLeft
            Thread.sleep(forTimeInterval: 2)
            app.buttons["live-view-on-now"].tap()
            reachable([pause, stop, full, size, app.buttons["live-tv-channel-4"]], "on-now")
            app.buttons["live-view-recordings"].tap()
            reachable([pause, stop, full], "recordings")
            guideView.tap()
        }

        stop.tap()
        XCTAssertTrue(stop.waitForNonExistence(timeout: 10), app.debugDescription)
        reachable([again], "stopped")
        XCTAssertFalse(size.exists, "With no picture there is no size to choose")
        again.tap()
        reachable([pause, stop, full, size], "watching-again")
        // Stop from full screen ends the channel and returns to the page.
        full.tap()
        XCTAssertTrue(exit.waitForExistence(timeout: 10), app.debugDescription)
        try XCTUnwrap(touchable(stop), app.debugDescription).tap()
        XCTAssertTrue(again.waitForExistence(timeout: 10) && !exit.exists, app.debugDescription)
    }

    private func waitForLabel(_ element: XCUIElement, _ label: String) {
        let matches = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", label), object: element)
        XCTAssertEqual(XCTWaiter.wait(for: [matches], timeout: 5), .completed, "Expected \(label), found \(element.label)")
    }

    /// Encore on a phone by touch: Home, a title and its track sheet, then a
    /// setting changed from its row.
    func testEncoreHomeTitleAndSettingsAnswerToTaps() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(showcase: true)
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        let app = launchEncore()
        defer { app.terminate() }
        signIn(app, origin: origin)
        // The system's offer to save the fixture password can arrive late, and
        // it misses a tap that lands while it is still sliding in.
        let notNow = app.buttons["Not Now"]
        if notNow.waitForExistence(timeout: 8) {
            for _ in 0..<4 where notNow.exists {
                notNow.tap()
                _ = notNow.waitForNonExistence(timeout: 3)
            }
        }
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 20), app.debugDescription)
        // Until that sheet has left, it takes the taps meant for the page.
        expect("The password sheet leaves", app) { !notNow.exists && app.buttons["theater-play"].isHittable }
        Thread.sleep(forTimeInterval: 1.5)
        keepScreenshot(app, "encore-home")
        // The card's picture opens the title; Resume, on the same card, plays.
        app.otherElements["home-feature"].firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)).tap()
        let selection = app.buttons["detail:selection"]
        XCTAssertTrue(selection.waitForExistence(timeout: 15), app.debugDescription)
        keepScreenshot(app, "encore-title")
        selection.tap()
        for (tab, name) in [("audio", "Audio"), ("subtitles", "Subtitles"), ("version", "Version")] {
            let segment = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:tab:' AND label == %@", name)).firstMatch
            XCTAssertTrue(segment.waitForExistence(timeout: 10), app.debugDescription)
            segment.tap()
            let ticked = app.buttons.matching(NSPredicate(
                format: "identifier BEGINSWITH 'choice:' AND NOT identifier BEGINSWITH 'choice:tab:' AND selected == true"))
            XCTAssertTrue(ticked.firstMatch.waitForExistence(timeout: 5), "\(name) ticks its current choice: \(app.debugDescription)")
            XCTAssertEqual(ticked.count, 1, "\(name) has one current choice")
            keepScreenshot(app, "encore-title-" + tab)
        }
        // Outside the sheet closes it, back on the title.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        expect("The sheet closes", app) { !app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:'")).firstMatch.exists && selection.isHittable }
        app.buttons["encore-back"].firstMatch.tap()

        let profile = app.buttons["encore-profile"].firstMatch
        XCTAssertTrue(profile.waitForExistence(timeout: 10), app.debugDescription)
        profile.tap()
        let settings = app.buttons["Settings"]
        XCTAssertTrue(settings.waitForExistence(timeout: 5), app.debugDescription)
        settings.tap()
        let category = app.buttons["settings-category-Playback"]
        XCTAssertTrue(category.waitForExistence(timeout: 10), app.debugDescription)
        keepScreenshot(app, "encore-settings")
        category.tap()
        let quality = app.buttons["settings-download-quality"]
        XCTAssertTrue(quality.waitForExistence(timeout: 10), app.debugDescription)
        for _ in 0..<4 where !quality.isHittable { app.swipeUp() }
        let before = quality.value as? String ?? ""
        XCTAssertFalse(before.isEmpty, "The row says its value: \(quality.debugDescription)")
        quality.tap()
        let picked = before == "High" ? "Standard" : "High"
        let other = app.buttons.matching(NSPredicate(format: "label == %@", picked)).firstMatch
        XCTAssertTrue(other.waitForExistence(timeout: 5), app.debugDescription)
        keepScreenshot(app, "encore-settings-choice")
        other.tap()
        expect("The row shows \(picked)", app) { quality.value as? String == picked }
        keepScreenshot(app, "encore-settings-applied")
        // Leave the simulator as it was found.
        quality.tap()
        let original = app.buttons.matching(NSPredicate(format: "label == %@", before)).firstMatch
        XCTAssertTrue(original.waitForExistence(timeout: 5), app.debugDescription)
        original.tap()
        expect("The row shows \(before) again", app) { quality.value as? String == before }
    }

    /// A title from another server has the same player by touch.
    func testASharedTitlePlaysInEncoresPlayer() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(playableShared: true)
        let origin = try server.start()
        defer { server.stop(); XCUIDevice.shared.orientation = .portrait }
        XCUIDevice.shared.orientation = .portrait
        let app = launchEncore()
        defer { app.terminate() }
        signIn(app, origin: origin)
        let notNow = app.buttons["Not Now"]
        if notNow.waitForExistence(timeout: 8) {
            for _ in 0..<4 where notNow.exists {
                notNow.tap()
                _ = notNow.waitForNonExistence(timeout: 3)
            }
        }
        let libraries = app.viewerTab("Libraries", waiting: 20)
        XCTAssertTrue(libraries.exists, app.debugDescription)
        expect("The password sheet leaves", app) { !notNow.exists && libraries.isHittable }
        Thread.sleep(forTimeInterval: 1.5)
        libraries.tap()
        let title = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Shared fixture title")).firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 15), app.debugDescription)
        title.tap()
        let play = app.buttons["detail:play"]
        XCTAssertTrue(play.waitForExistence(timeout: 20), app.debugDescription)

        server.setSharedStartFailure(true)
        play.tap()
        let again = app.buttons["shared-state-first"]
        let failed = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in again.exists && again.label == "Try again" }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [failed], timeout: 60), .completed, app.debugDescription)
        XCTAssertTrue(app.buttons["shared-state-close"].isHittable, app.debugDescription)
        keepScreenshot(app, "encore-shared-failed")
        server.setSharedStartFailure(false)
        again.tap()

        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 30), app.debugDescription)
        if !pause.isHittable { app.tap() }
        pause.tap()
        expect("Playback paused", app) { pause.label == "Play" }
        keepScreenshot(app, "encore-shared-player")
        for (key, name) in [("player-subtitles", "Subtitles"), ("player-quality", "Quality"), ("player-more", "More")] {
            if !app.buttons[key].exists { app.tap() }
            app.buttons[key].tap()
            let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:'")).firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 10), app.debugDescription)
            Thread.sleep(forTimeInterval: 1)
            keepScreenshot(app, "encore-shared-" + name.lowercased())
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
            expect("\(name) closes", app) { !row.exists }
        }
        // The bar under the controls brings up the other server's words.
        let about = app.buttons["player-about"], startOver = app.buttons["player-about-start-over"]
        if !about.exists { app.tap() }
        XCTAssertTrue(about.waitForExistence(timeout: 5) && about.isHittable, app.debugDescription)
        XCTAssertFalse(startOver.exists, "Nothing about the title shows until it is asked for")
        let resting = pause.frame.midY
        about.tap()
        XCTAssertTrue(startOver.waitForExistence(timeout: 5) && startOver.isHittable, app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        keepScreenshot(app, "encore-shared-about")
        XCTAssertLessThan(pause.frame.midY, resting, "The controls rise with the words")
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "Shared synopsis part 1")).firstMatch.exists, app.debugDescription)
        XCTAssertTrue(pause.isHittable, "The controls stay live above About")
        about.tap()
        expect("About closes", app) { !startOver.exists }
        // A tap on the picture puts it away too, and a panel takes its place.
        about.tap()
        XCTAssertTrue(startOver.waitForExistence(timeout: 5), app.debugDescription)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)).tap()
        expect("A tap on the picture closes About", app) { !startOver.exists }
        if !about.exists { app.tap() }
        about.tap()
        XCTAssertTrue(startOver.waitForExistence(timeout: 5), app.debugDescription)
        app.buttons["player-more"].tap()
        let moreRow = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:'")).firstMatch
        XCTAssertTrue(moreRow.waitForExistence(timeout: 10), app.debugDescription)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        expect("More closes with About put away", app) { !moreRow.exists && !startOver.exists }
        if !pause.exists { app.tap() }
        // Turning the phone keeps the player and its place.
        XCUIDevice.shared.orientation = .landscapeLeft
        Thread.sleep(forTimeInterval: 2)
        if !pause.exists { app.tap() }
        XCTAssertTrue(pause.waitForExistence(timeout: 5) && pause.isHittable, app.debugDescription)
        XCTAssertEqual(pause.label, "Play")
        keepScreenshot(app, "encore-shared-player-landscape")
        XCUIDevice.shared.orientation = .portrait
        Thread.sleep(forTimeInterval: 2)
        if !pause.exists { app.tap() }
        app.buttons["Close"].firstMatch.tap()
        expect("Close returns to the title", app) { play.exists && play.isHittable }
    }

    private func expect(_ what: String, _ app: XCUIApplication, _ holds: @escaping () -> Bool) {
        let met = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in holds() }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [met], timeout: 10), .completed, "\(what): \(app.debugDescription)")
    }

    /// Home's Shortcuts tiles are 16:9 cards as wide as a Continue watching
    /// card, in both layouts a phone offers and in the light appearance
    /// (docs/features/HOME-LIBRARY-PLACEMENT.md §2.1).
    func testShortcutTilesAreTheSizeOfContinueWatchingCards() throws {
        continueAfterFailure = false
        let server = try TVNavigationServer(shortcutTiles: true)
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        var signedIn = false
        for (layout, appearance) in [("standard", "dark"), ("standard", "light"), ("encore", "dark")] {
            let app = XCUIApplication()
            app.launchArguments = ["-plurx.layout", layout, "-plurx.appearance", appearance]
            app.launch()
            defer { app.terminate() }
            if !signedIn {
                signIn(app, origin: origin)
                signedIn = true
                // A device with password saving on offers to keep the fixture's
                // password over the whole app. Decline, as a person would.
                let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
                for offer in [system.buttons["Not Now"], app.buttons["Not Now"]] where offer.waitForExistence(timeout: 6) {
                    offer.tap()
                    break
                }
            }
            let name = "phone-\(layout)-\(appearance)"
            let tiles = ["library:1", "library:3", "dest:live_tv", "row:7"].map { app.buttons["home-shortcut-" + $0] }
            for tile in tiles { XCTAssertTrue(tile.waitForExistence(timeout: 20), "\(name): \(app.debugDescription)") }
            // Encore lifts the first title out of the row into its banner.
            let card = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Winter Radio")).firstMatch
            XCTAssertTrue(card.waitForExistence(timeout: 15), app.debugDescription)
            // Let the previews and their artwork land.
            RunLoop.main.run(until: Date().addingTimeInterval(3))
            let size = tiles[0].frame.size
            for tile in tiles {
                XCTAssertEqual(tile.frame.height, tile.frame.width * 9 / 16, accuracy: 2, "\(name) 16:9: \(tile.frame)")
                XCTAssertEqual(tile.frame.width, size.width, accuracy: 1, "\(name) width: \(tile.frame)")
                XCTAssertEqual(tile.frame.height, size.height, accuracy: 1, "\(name) height: \(tile.frame)")
            }
            XCTAssertEqual(size.width, card.frame.width, accuracy: 2, "\(name): tile \(size), card \(card.frame)")
            keepScreenshot(app, name)
            // A slow, held drag moves the icon tile to the leading margin.
            let from = app.coordinate(withNormalizedOffset: .zero)
                .withOffset(CGVector(dx: app.frame.maxX - 20, dy: tiles[0].frame.midY))
            let margin = tiles[0].frame.minX
            for _ in 0..<4 where !app.frame.contains(tiles[2].frame) {
                let travel = min(tiles[2].frame.minX - margin, app.frame.width - 40)
                from.press(forDuration: 0.05, thenDragTo: from.withOffset(CGVector(dx: -travel, dy: 0)),
                           withVelocity: .slow, thenHoldForDuration: 0.3)
                RunLoop.main.run(until: Date().addingTimeInterval(1))
            }
            XCTAssertTrue(app.frame.contains(tiles[2].frame), "\(name): the icon tile scrolls into view \(tiles[2].frame)")
            keepScreenshot(app, name + "-icon")
            for _ in 0..<3 where !app.frame.contains(tiles[3].frame) {
                let row = tiles[0].frame.midY
                let start = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: app.frame.maxX - 30, dy: row))
                let end = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 30, dy: row))
                start.press(forDuration: 0.05, thenDragTo: end)
                RunLoop.main.run(until: Date().addingTimeInterval(1))
            }
            XCTAssertTrue(app.frame.contains(tiles[3].frame), "\(name): the last tile scrolls into view \(tiles[3].frame)")
            keepScreenshot(app, name + "-scrolled")
        }
    }

    private func launchEncore() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments += ["-plurx.layout", "encore", "-plurx.theme", "marquee"]
        app.launch()
        return app
    }

    private func keepScreenshot(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func reachPlayableMovie(_ app: XCUIApplication) -> XCUIElement {
        let libraries = app.viewerTab("Libraries", waiting: 20)
        XCTAssertTrue(libraries.exists, app.debugDescription)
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
        // A previous fixture's closed port may hold the app on its saved
        // server; leave it through the ordinary controls, as the library tests do.
        let initial = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            manual.exists || changeServer.exists || app.viewerTab("Libraries").exists
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [initial], timeout: 45), .completed, app.debugDescription)
        if !manual.exists {
            // Encore keeps Settings behind the profile button.
            let profile = app.buttons["encore-profile"].firstMatch
            if changeServer.exists {
                changeServer.tap()
            } else if profile.waitForExistence(timeout: 5) {
                profile.tap()
                let settings = app.buttons["Settings"]
                XCTAssertTrue(settings.waitForExistence(timeout: 5), app.debugDescription)
                settings.tap()
                let account = app.buttons["settings-category-Account"]
                XCTAssertTrue(account.waitForExistence(timeout: 10), app.debugDescription)
                for _ in 0..<4 where !account.isHittable { app.swipeUp() }
                account.tap()
                let change = app.buttons["settings-change-server"]
                XCTAssertTrue(change.waitForExistence(timeout: 10), app.debugDescription)
                change.tap()
            } else {
                // On a phone Settings is behind the gear on Home and Libraries.
                let gear = app.buttons["phone-gear"]
                if gear.waitForExistence(timeout: 5) { gear.tap() }
                let entry = gear.exists ? app.buttons["Settings"] : app.viewerTab("Settings")
                let ready = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in entry.exists && entry.isHittable }, object: nil)
                XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 10), .completed, app.debugDescription)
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
        // The keyboard can still be moving the form when the button is found.
        let submit = app.buttons["Sign in"]
        for _ in 0..<3 where submit.exists {
            submit.tap()
            if submit.waitForNonExistence(timeout: 4) { break }
        }
    }
}
#endif

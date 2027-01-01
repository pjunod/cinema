#if os(tvOS)
import XCTest

/// Shipping authentication, channel controller, video surface and remote input.
/// All media and JSON come from the loopback fixture; no product entry hooks.
@MainActor
final class TVPlaybackNavigationTests: TVNavigationTestCase {
    func testLocalMovieHiddenRevealReportAndBackRetainPlayback() throws {
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.buttons["item:1"]
        reachForSetup(movie, in: app, limit: 8)
        assertFocus(movie, in: app, context: "Local movie opener")
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        reachForSetup(play, in: app, limit: 8)
        assertFocus(play, in: app, context: "Local movie Play")
        remote.press(.select)
        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        waitUntil("Local video was requested", app: app, timeout: 15) { server.requestCount("/fixture.mp4") > 0 }
        waitUntil("Local controls hide", app: app, timeout: 10) { !pause.exists }
        XCTAssertFalse(app.buttons["diagnostics-open"].exists)
        assertFocus(app.buttons["player-reveal"], in: app, context: "Hidden local video owns remote focus")
        assertHiddenFixtureVideoIsUnobstructed(in: app)
        remote.press(.right)
        assertFocus(pause, in: app, context: "Local first Right reveals Play Pause")
        let decisions = server.requestCount("/api/v1/files/1/decision")
        remote.press(.select)
        let more = app.buttons["player-more"]
        reachForSetup(more, in: app, limit: 10)
        assertFocus(more, in: app, context: "Local More")
        remote.press(.select)
        let report = app.buttons["diagnostics-open"]
        reachForSetup(report, in: app, limit: 10)
        assertFocus(report, in: app, context: "Local Report belongs to More")
        remote.press(.select)
        assertFocus(app.buttons["diagnostics-done"], in: app, context: "Local report safe entry")
        remote.press(.menu)
        assertFocus(report, in: app, context: "Local report Back restores opener")
        remote.press(.menu)
        assertFocus(more, in: app, context: "Local More Back restores More")
        XCTAssertEqual(server.requestCount("/api/v1/files/1/decision"), decisions)
        remote.press(.menu)
        XCTAssertFalse(pause.exists)
        remote.press(.menu)
        XCTAssertTrue(app.buttons["detail:more"].waitForExistence(timeout: 10), app.debugDescription)
    }

    func testAHeldSelectReplaysWithoutTheTapItWouldHaveBeen() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        reachForSetup(app.buttons["item:1"], in: app, limit: 8)
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        reachForSetup(play, in: app, limit: 8)
        remote.press(.select)
        let pause = app.buttons["player-play-pause"]
        let pill = app.descendants(matching: .any)["player-replay-pill"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        waitUntil("Controls hide", app: app, timeout: 15) { !pause.exists }

        // Hidden: the hold replays, and its release does not reveal.
        remote.press(.select, forDuration: 1.5)
        XCTAssertTrue(pill.waitForExistence(timeout: 3), app.debugDescription)
        Thread.sleep(forTimeInterval: 1)
        XCTAssertFalse(pause.exists, "a hold must not also reveal")
        XCTAssertTrue(pill.exists, "the pill stays while the controls are hidden")
        attach(app, "subtitle-replay-pill")
        // A press shorter than the hold is still the tap it always was.
        remote.press(.select)
        XCTAssertTrue(pause.waitForExistence(timeout: 3), app.debugDescription)
        assertFocus(pause, in: app, context: "A short Select reveals Play Pause")

        // On a transport button: the hold replays and the button does nothing,
        // even when the release comes while the row is still fading.
        for duration in [1.1, 1.5] {
            if !pause.exists { remote.press(.select) }
            assertFocus(pause, in: app, context: "Play Pause before the hold")
            XCTAssertEqual(pause.label, "Pause")
            remote.press(.select, forDuration: duration)
            waitUntil("The hold hides the row", app: app, timeout: 3) { !pause.exists }
            Thread.sleep(forTimeInterval: 1)
            XCTAssertFalse(pause.exists, "the release must not act on the button")
            remote.press(.select)
            XCTAssertTrue(pause.waitForExistence(timeout: 3), app.debugDescription)
            XCTAssertEqual(pause.label, "Pause", "a hold on Pause must not pause")
        }

        // A slow press is not a hold: the replay under way ends first, so
        // that a pill could only be a new one.
        waitUntil("The held replay ends", app: app, timeout: 60) { !pill.exists }
        if !pause.exists { remote.press(.select) }
        assertFocus(pause, in: app, context: "Play Pause before the slow press")
        for expected in ["Play", "Pause"] {
            remote.press(.select, forDuration: 0.6)
            waitUntil("A slow press reads \(expected)", app: app, timeout: 3) { pause.exists && pause.label == expected }
            XCTAssertFalse(pill.exists, "a slow press must not replay")
        }

        // The timeline owns Select the same way.
        remote.press(.up)
        let timeline = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == %@ AND hasFocus == true", "Playback position")).firstMatch
        assertFocus(timeline, in: app, context: "Timeline before the hold")
        remote.press(.select, forDuration: 1.5)
        waitUntil("The hold on the timeline hides the row", app: app, timeout: 3) { !pause.exists }
        remote.press(.select)
        XCTAssertTrue(pause.waitForExistence(timeout: 3), app.debugDescription)
        XCTAssertEqual(pause.label, "Pause", "a hold on the timeline must not pause")

        // The button is the row's first control.
        remote.press(.down)
        for _ in 0..<3 { remote.press(.left) }
        assertFocus(app.buttons["player-replay"], in: app, context: "What was that? leads the row")
        attach(app, "subtitle-replay-row")

        // Playback reaches where the viewer was, and the pill goes by itself.
        waitUntil("The replay ends", app: app, timeout: 60) { !pill.exists }
        if !pause.exists { remote.press(.select) }
        assertFocus(app.buttons["player-replay"], in: app, context: "Reveal returns to What was that?")
        remote.press(.right)
        remote.press(.select)
        let hint = app.descendants(matching: .any)["player-replay-hint"]
        XCTAssertTrue(hint.waitForExistence(timeout: 3), app.debugDescription)
        attach(app, "subtitle-replay-hint")
        remote.press(.left)
        remote.press(.select)
        XCTAssertTrue(pill.waitForExistence(timeout: 3), app.debugDescription)
        waitUntil("The button hides the row", app: app, timeout: 3) { !pause.exists }
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let capture = XCTAttachment(screenshot: app.screenshot())
        capture.name = name
        capture.lifetime = .keepAlways
        add(capture)
    }

    func testLocalMovieTimelineSelectCommitsForwardAndBackwardPreview() throws {
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.buttons["item:1"]
        reachForSetup(movie, in: app, limit: 8)
        assertFocus(movie, in: app, context: "Timeline movie opener")
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        reachForSetup(play, in: app, limit: 8)
        assertFocus(play, in: app, context: "Timeline movie Play")
        remote.press(.select)
        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        reachForSetup(pause, in: app, limit: 8)
        assertFocus(pause, in: app, context: "Pause before scrubbing")
        remote.press(.select)
        waitUntil("Playback paused", app: app, timeout: 5) { pause.label == "Play" }

        let timeline = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == %@ AND hasFocus == true", "Playback position")).firstMatch
        remote.press(.up)
        assertFocus(timeline, in: app, context: "Timeline receives Up from transport")
        let position = app.staticTexts["player-position"]
        let initial = try timelineSeconds(position)
        remote.press(.right)
        remote.press(.right)
        waitUntil("Forward preview", app: app, timeout: 5) {
            (timeline.value as? String)?.hasPrefix("Previewing ") == true
        }
        let forward = try timelineSeconds(position)
        XCTAssertGreaterThanOrEqual(forward, initial + 20)
        remote.press(.select)
        waitUntil("Select commits forward preview", app: app, timeout: 5) {
            timeline.value as? String == "Timeline"
        }
        XCTAssertEqual(try timelineSeconds(position), forward, accuracy: 1)
        XCTAssertEqual(pause.label, "Play", "Commit must preserve paused playback")

        remote.press(.left)
        waitUntil("Backward preview", app: app, timeout: 5) {
            (timeline.value as? String)?.hasPrefix("Previewing ") == true
        }
        let backward = try timelineSeconds(position)
        XCTAssertLessThanOrEqual(backward, forward - 10)
        remote.press(.select)
        waitUntil("Select commits backward preview", app: app, timeout: 5) {
            timeline.value as? String == "Timeline"
        }
        XCTAssertEqual(try timelineSeconds(position), backward, accuracy: 1)
        XCTAssertEqual(pause.label, "Play")
        remote.press(.right)
        remote.press(.menu)
        waitUntil("Menu cancels preview", app: app, timeout: 5) {
            timeline.value as? String == "Timeline"
        }
        XCTAssertEqual(try timelineSeconds(position), backward, accuracy: 1)
        remote.press(.playPause)
        waitUntil("Committed seek resumes advancing playback", app: app, timeout: 5) {
            guard position.exists else { return false }
            return (try? self.timelineSeconds(position)) ?? 0 >= backward + 2
        }
        XCTAssertEqual(pause.label, "Pause")
        remote.press(.right)
        let playingPreview = try timelineSeconds(position)
        remote.press(.select)
        waitUntil("Select commits while playing", app: app, timeout: 3) {
            timeline.value as? String == "Timeline"
        }
        XCTAssertEqual(pause.label, "Pause", "Commit must preserve playing playback")
        XCTAssertEqual(try timelineSeconds(position), playingPreview, accuracy: 2)
        let capture = XCTAttachment(screenshot: app.screenshot())
        capture.name = "timeline-select-forward-backward"
        capture.lifetime = .keepAlways
        add(capture)
    }

    func testLocalMovieTimelineHoldKeepsPreviewMovingUntilRelease() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.buttons["item:1"]
        reachForSetup(movie, in: app, limit: 8)
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        reachForSetup(play, in: app, limit: 8)
        remote.press(.select)
        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        reachForSetup(pause, in: app, limit: 8)
        remote.press(.select)
        waitUntil("Pause before held preview", app: app, timeout: 5) { pause.label == "Play" }
        remote.press(.up)
        let timeline = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == %@ AND hasFocus == true", "Playback position")).firstMatch
        assertFocus(timeline, in: app, context: "Held seek owns the timeline")
        let position = app.staticTexts["player-position"]
        let initial = try timelineSeconds(position)
        let decisions = server.requestCount("/api/v1/files/1/decision")

        // Slow focus setup can leave the paused position near the end of the
        // two-minute fixture. Hold toward the end with more preview room.
        let towardEnd = initial <= 60
        let holdDirection: XCUIRemote.Button = towardEnd ? .right : .left
        let reverseDirection: XCUIRemote.Button = towardEnd ? .left : .right
        let sign: Double = towardEnd ? 1 : -1
        remote.press(holdDirection, forDuration: 1.2)
        let held = try timelineSeconds(position)
        XCTAssertGreaterThanOrEqual((held - initial) * sign, 40, "a held direction keeps moving beyond one preview step")
        XCTAssertTrue((timeline.value as? String)?.hasPrefix("Previewing ") == true)
        let unexpectedAdvance = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            (try? self.timelineSeconds(position)) != held
        }, object: nil)
        unexpectedAdvance.isInverted = true
        wait(for: [unexpectedAdvance], timeout: 0.6)
        XCTAssertEqual(try timelineSeconds(position), held, accuracy: 1, "release stops the preview")
        XCTAssertEqual(server.requestCount("/api/v1/files/1/decision"), decisions, "a hold previews without opening another stream")

        remote.press(reverseDirection, forDuration: 1.2)
        let reversed = try timelineSeconds(position)
        XCTAssertGreaterThanOrEqual((held - reversed) * sign, 20)
        remote.press(.select)
        waitUntil("Select commits held preview", app: app, timeout: 5) { timeline.value as? String == "Timeline" }
        XCTAssertEqual(try timelineSeconds(position), reversed, accuracy: 1)
        XCTAssertEqual(pause.label, "Play", "held seek preserves paused playback")
        remote.press(holdDirection, forDuration: 0.5)
        remote.press(.menu)
        waitUntil("Back cancels held preview", app: app, timeout: 5) { timeline.value as? String == "Timeline" }
        XCTAssertEqual(try timelineSeconds(position), reversed, accuracy: 1)
    }

    /// The panel used to be as tall as the screen inside the page's safe area.
    /// It stretched the page, and the controls went off the bottom edge.
    func testPlaybackInfoLeavesTheControlsWhereTheyWere() throws {
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.buttons["item:1"]
        reachForSetup(movie, in: app, limit: 8)
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        reachForSetup(play, in: app, limit: 8)
        remote.press(.select)
        let pause = app.buttons["player-play-pause"], info = app.buttons["player-playback-info"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        reachForSetup(pause, in: app, limit: 8)
        remote.press(.select)
        waitUntil("Paused before Playback info", app: app, timeout: 5) { pause.label == "Play" }
        reachForSetup(info, in: app, limit: 10)
        assertFocus(info, in: app, context: "Playback info opener", captureOnSuccess: false)
        let before = info.frame
        remote.press(.select)
        let panel = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH %@", "playback-info-")).firstMatch
        XCTAssertTrue(panel.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(info.frame.midY, before.midY, accuracy: 2, "Playback info moved the controls")
        XCTAssertLessThanOrEqual(info.frame.maxY, app.frame.maxY)
        remote.press(.menu)
        assertFocus(info, in: app, context: "Playback info Back restores its opener")
    }

    /// Playback info (design §3, Apple TV): Select opens a topic, Left and
    /// Right step through every page, Up and Down page long content and land
    /// on the first group of the next screen or the last of the previous one,
    /// Left from the first topic returns to the Overview row it came from, and
    /// Back closes from any depth with focus back on Info. Asserted by the
    /// focused element alone, never by which view receives the command.
    func testPlaybackInfoTopicsPagingAndBackKeepNativeFocus() throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(playableTitles: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let movie = app.buttons["item:1"]
        reachForSetup(movie, in: app, limit: 8)
        assertFocus(movie, in: app, context: "Playback info movie opener")
        remote.press(.select)
        let play = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", "Play")).firstMatch
        reachForSetup(play, in: app, limit: 8)
        assertFocus(play, in: app, context: "Playback info movie Play")
        remote.press(.select)
        let pause = app.buttons["player-play-pause"]
        XCTAssertTrue(pause.waitForExistence(timeout: 20), app.debugDescription)
        // Paused, the transport stays up while setup reaches Info.
        reachForSetup(pause, in: app, limit: 8)
        remote.press(.select)
        waitUntil("Paused before Playback info", app: app, timeout: 5) { pause.label == "Play" }
        let info = app.buttons["player-playback-info"]
        reachForSetup(info, in: app, limit: 10)
        assertFocus(info, in: app, context: "Playback info opener")
        remote.press(.select)

        let rows = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH %@", "playback-info-topic:"))
        let position = app.staticTexts["playback-info-position"]
        waitUntil("A first open lands on Overview", app: app, timeout: 10) { rows.count > 0 }
        let rowIDs = orderedIdentifiers(rows)
        XCTAssertGreaterThanOrEqual(rowIDs.count, 2, "Overview lists its topics: \(rowIDs)")
        assertFocus(identified(rowIDs[0], in: app), in: app, context: "tv-sim-focus-overview-first-row")
        remote.press(.down)
        let opener = identified(rowIDs[1], in: app)
        assertFocus(opener, in: app, context: "Overview second row")
        remote.press(.select)
        waitUntil("Select opens the topic", app: app, timeout: 5) { position.exists }

        // Right through every page to the last, paging the first long one.
        var page = pagePosition(position).page
        let pages = pagePosition(position).pages
        let opened = page
        var paged = false
        var visited: [String] = []
        while true {
            let focused = focusedGroup(in: app, context: "tv-sim-focus-page-\(page)")
            visited.append("\(page): \(position.label) [\(focused ?? "nothing")]")
            if !paged && pagePosition(position).screens > 1 {
                assertPaging(in: app, position: position, page: page)
                paged = true
            }
            guard page < pages else { break }
            remote.press(.right)
            let next = page + 1
            waitUntil("Right steps to page \(next)", app: app, timeout: 5) {
                position.exists && self.pagePosition(position).page == next
            }
            page = next
        }
        XCTAssertTrue(paged, "A page long enough to split must be reached: \(visited)")
        remote.press(.right)
        XCTAssertEqual(pagePosition(position).page, pages, "Right at the last page stays there")

        // Left back through every page to Overview, landing on the row of the
        // page it leaves (the first topic page), not the row first opened.
        while page > 2 {
            remote.press(.left)
            let previous = page - 1
            waitUntil("Left steps to page \(previous)", app: app, timeout: 5) {
                position.exists && self.pagePosition(position).page == previous
            }
            page = previous
            _ = focusedGroup(in: app, context: "Left page \(page)")
        }
        XCTAssertGreaterThan(opened, 2, "The opener is past the first topic page, so the return row tells the two apart")
        remote.press(.left)
        waitUntil("Left from the first topic returns to Overview", app: app, timeout: 5) { !position.exists }
        assertFocus(identified(rowIDs[0], in: app), in: app, context: "tv-sim-focus-overview-return-row")

        // Back closes from any depth and gives focus back to Info.
        remote.press(.select)
        waitUntil("The topic opens again", app: app, timeout: 5) { position.exists }
        _ = focusedGroup(in: app, context: "Topic before Back")
        remote.press(.menu)
        waitUntil("Back closes the panel", app: app, timeout: 5) { !position.exists && rows.count == 0 }
        assertFocus(info, in: app, context: "tv-sim-focus-closed-returns-to-info")
    }

    private func identified(_ identifier: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    private func orderedIdentifiers(_ query: XCUIElementQuery) -> [String] {
        var seen = Set<String>()
        return query.allElementsBoundByIndex.map(\.identifier).filter { seen.insert($0).inserted }
    }

    /// "3 of 5 · page 1 of 2" as numbers; one screen when there is no page part.
    private func pagePosition(_ element: XCUIElement) -> (page: Int, pages: Int, screen: Int, screens: Int) {
        let numbers = element.label.split(whereSeparator: { !$0.isNumber }).compactMap { Int($0) }
        XCTAssertTrue(numbers.count == 2 || numbers.count == 4, "Unexpected position: \(element.label)")
        guard numbers.count >= 2 else { return (0, 0, 1, 1) }
        return numbers.count == 4
            ? (numbers[0], numbers[1], numbers[2], numbers[3])
            : (numbers[0], numbers[1], 1, 1)
    }

    /// The visible group holding native focus, as the panel's focus state
    /// reports it (a plain focusable view gives XCUITest no `hasFocus`);
    /// fails when the page has none. Keeps a screenshot under `context`.
    @discardableResult
    private func focusedGroup(in app: XCUIApplication, context: String) -> String? {
        var found: String?
        let focused = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            found = self.currentFocusedGroup(in: app)
            return found != nil
        }, object: nil)
        let result = XCTWaiter.wait(for: [focused], timeout: 5)
        capture(context, in: app)
        XCTAssertEqual(result, .completed, "\(context): a topic page must keep a visible group focused: \(app.debugDescription)")
        return found
    }

    private func currentFocusedGroup(in app: XCUIApplication) -> String? {
        let report = app.staticTexts["playback-info-focus-debug"]
        guard report.exists else { return nil }
        let id = "playback-info-group:" + report.label
        return identified(id, in: app).exists ? id : nil
    }

    private func capture(_ context: String, in app: XCUIApplication) {
        let screenshot = app.screenshot()
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("PlurxNavigationCaptures")
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let path = directory.appendingPathComponent(context.replacingOccurrences(of: "/", with: "-") + ".png")
        try? screenshot.pngRepresentation.write(to: path)
        print("NAVIGATION_SCREENSHOT_PATH=\(path.path)")
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = context
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// Down to the last group of the first screen and across, then Up back.
    private func assertPaging(in app: XCUIApplication, position: XCUIElement, page: Int) {
        let groups = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier BEGINSWITH %@", "playback-info-group:"))
        var lastOnFirst = focusedGroup(in: app, context: "Paging start, page \(page)")
        for _ in 0..<16 where pagePosition(position).screen == 1 {
            let before = lastOnFirst
            remote.press(.down)
            waitUntil("Down moves within or past the first screen", app: app, timeout: 5) {
                self.pagePosition(position).screen == 2
                    || self.currentFocusedGroup(in: app).map { $0 != before } == true
            }
            if pagePosition(position).screen == 1 {
                lastOnFirst = focusedGroup(in: app, context: "Down within the first screen, page \(page)")
            }
        }
        XCTAssertEqual(pagePosition(position).screen, 2, "Down past the last group pages: \(position.label)")
        let second = orderedIdentifiers(groups)
        XCTAssertFalse(second.contains(lastOnFirst ?? ""), "The second screen shows new groups")
        XCTAssertEqual(focusedGroup(in: app, context: "tv-sim-focus-page-\(page)-screen-2-first-group"), second.first,
                       "Down past the last group lands on the next screen's first group")
        remote.press(.up)
        waitUntil("Up from the first group pages back", app: app, timeout: 5) { self.pagePosition(position).screen == 1 }
        XCTAssertEqual(orderedIdentifiers(groups).last, lastOnFirst, "The first screen's last group is the one Down left")
        XCTAssertEqual(focusedGroup(in: app, context: "tv-sim-focus-page-\(page)-screen-1-last-group"), lastOnFirst,
                       "Up lands on the previous screen's last group")
    }

    private func timelineSeconds(_ element: XCUIElement) throws -> Double {
        let label = element.label
        let parts = label.split(separator: ":").compactMap { Double($0) }
        XCTAssertTrue(parts.count == 2 || parts.count == 3, "Unexpected timeline: \(label)")
        return parts.reduce(0) { $0 * 60 + $1 }
    }

    func testLibraryChannelHiddenRevealMoreReportAndCloseRetainSession() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openChannels(origin: origin)
        defer { app.terminate() }
        tuneAndOpenFullscreen(in: app, server: server)
        let more = app.buttons["channel-player-more"]
        XCTAssertTrue(more.waitForExistence(timeout: 5), app.debugDescription)
        let sessionPath = "/api/v1/library-channels/fixture-channel/sessions"
        let tunes = server.requestCount(sessionPath)
        XCTAssertEqual(tunes, 1)
        waitUntil("Idle hides every channel control", app: app, timeout: 8) {
            !more.exists && !app.buttons["Return to channels"].exists
        }
        XCTAssertFalse(app.buttons["diagnostics-open"].exists,
                       "Healthy hidden video must not expose Report")

        let reveal = app.descendants(matching: .any)["channel-player-reveal"]
        assertFocus(reveal, in: app, context: "Hidden channel surface owns the native remote")
        assertHiddenFixtureVideoIsUnobstructed(in: app)
        remote.press(.playPause)
        XCTAssertTrue(app.buttons["Resume live"].firstMatch.waitForExistence(timeout: 5),
                      "Play/Pause must reach the existing transport owner from native reveal")
        assertFocus(reveal, in: app, context: "Pause keeps the native hidden target")
        remote.press(.playPause)
        waitUntil("Play/Pause resumes without revealing controls", app: app, timeout: 5) {
            !app.buttons["Resume live"].exists
        }
        assertFocus(reveal, in: app, context: "Resume keeps the native hidden target")
        remote.press(.right)
        assertFocus(app.buttons["channel-player-play"], in: app, context: "First Right only reveals Pause")
        XCTAssertEqual(server.requestCount(sessionPath), tunes, "Reveal must not retune")
        remote.press(.right)
        assertFocus(more, in: app, context: "Second Right reaches channel More")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Channel options"].waitForExistence(timeout: 5), app.debugDescription)
        let report = app.buttons["diagnostics-open"]
        assertFocus(report, in: app, context: "Channel More initially focuses its Report action")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["diagnostics-status"].waitForExistence(timeout: 5), app.debugDescription)
        let reportClose = app.buttons["diagnostics-done"]
        reachForSetup(reportClose, in: app, limit: 8)
        assertFocus(reportClose, in: app, context: "Report Close")
        remote.press(.select)
        assertFocus(report, in: app, context: "Report Close restores Report opener inside More")
        let optionsClose = app.buttons["Close"].firstMatch
        reachForSetup(optionsClose, in: app, limit: 8)
        assertFocus(optionsClose, in: app, context: "Channel More Close")
        remote.press(.select)
        assertFocus(more, in: app, context: "Closing More restores exact channel opener")
        XCTAssertEqual(server.requestCount(sessionPath), tunes,
                       "Report and options must retain the same channel session")
        remote.press(.menu)
        assertFocus(reveal, in: app, context: "Controls Back returns to native reveal")
        remote.press(.menu)
        XCTAssertTrue(app.buttons["Fullscreen"].waitForExistence(timeout: 5),
                      "Hidden Back must reach the existing Return to channels owner")
        XCTAssertFalse(more.exists)
        XCTAssertEqual(server.requestCount(sessionPath), tunes)
    }

    func testLibraryChannelLayoutHasNamedChoicesAndRestoresOpener() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openChannels(origin: origin)
        defer { app.terminate() }
        let layout = app.buttons["channel-layout"]
        reachForSetup(layout, in: app, limit: 8)
        assertFocus(layout, in: app, context: "Channel Layout opener")
        remote.press(.select)
        assertFocus(app.buttons["choice:guide_preview"], in: app, context: "Selected Guide preview layout")
        remote.press(.down)
        assertFocus(app.buttons["choice:guide_over_picture"], in: app, context: "Named Guide over picture choice")
        remote.press(.select)
        assertFocus(layout, in: app, context: "Layout selection restores opener")
        XCTAssertTrue(layout.label.contains("Guide over picture"), layout.label)
        remote.press(.select)
        assertFocus(app.buttons["choice:guide_over_picture"], in: app, context: "Reopened layout retains selection")
        remote.press(.menu)
        assertFocus(layout, in: app, context: "Layout Back restores opener without changing selection")
        XCTAssertTrue(layout.label.contains("Guide over picture"), layout.label)

    }

    func testLibraryChannelFutureProgrammeExplainsAvailabilityAndCurrentSelectTunes() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openChannels(origin: origin)
        defer { app.terminate() }
        let sessionPath = "/api/v1/library-channels/fixture-channel/sessions"
        let future = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Future fixture")).firstMatch
        reachForSetup(future, in: app, limit: 8)
        assertFocus(future, in: app, context: "Future channel programme")
        remote.press(.select)
        let details = app.staticTexts["channel-programme-title"]
        XCTAssertTrue(details.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertEqual(details.label, "Future fixture")
        XCTAssertEqual(server.requestCount(sessionPath), 0, "Future programme details must not tune current content")
        let close = app.buttons["Close"]
        reachForSetup(close, in: app, limit: 8)
        assertFocus(close, in: app, context: "Future programme Close")
        remote.press(.select)
        assertFocus(future, in: app, context: "Programme Close restores exact future opener")
        let current = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "On now fixture")).firstMatch
        reachForSetup(current, in: app, limit: 8)
        assertFocus(current, in: app, context: "Current channel programme")
        remote.press(.select)
        XCTAssertTrue(app.buttons["Fullscreen"].waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertEqual(server.requestCount(sessionPath), 1, "Current programme Select must tune")
        XCTAssertFalse(details.exists, "Current programme Select must not open the unavailable-programme sheet")
    }

    func testSharedLibraryRouteAndBackRestoreActualOpener() throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        remote.press(.menu)
        let entry = app.buttons["shared-libraries-entry"]
        reachForSetup(entry, in: app, limit: 8)
        assertFocus(entry, in: app, context: "Shared libraries entry")
        remote.press(.select)
        let library = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Shared fixture movies")).firstMatch
        reachForSetup(library, in: app, limit: 8)
        assertFocus(library, in: app, context: "Shared library source row")
        // The library's card reads a few titles for its posters. Wait for that
        // read, so the count below is the list's own and not a race with it.
        let items = "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/libraries/1/items"
        let previewed = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in server.requestCount(items) >= 1 }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [previewed], timeout: 10), .completed, app.debugDescription)
        let before = server.requestCount(items)
        remote.press(.select)
        let refresh = app.buttons["Refresh list"]
        XCTAssertTrue(refresh.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(server.requestCount(items), before + 1, "Opening a Shared library reads its list once")
        remote.press(.menu)
        assertFocus(library, in: app, context: "Shared list Back restores library row")
        remote.press(.menu)
        assertFocus(entry, in: app, context: "Shared root Back restores Libraries entry")
    }

    private func openChannels(origin: String) -> XCUIApplication {
        let app = openLibrary(origin: origin)
        remote.press(.menu)
        let channels = app.viewerTab("Channels")
        reachForSetup(channels, in: app, limit: 8)
        assertFocus(channels, in: app, context: "Channels tab setup")
        remote.press(.select)
        XCTAssertTrue(app.buttons["Watch live"].waitForExistence(timeout: 10), app.debugDescription)
        return app
    }

    private func tuneAndOpenFullscreen(in app: XCUIApplication, server: TVNavigationServer) {
        let watch = app.buttons["Watch live"]
        let favourite = app.buttons["channel-favourite:fixture-channel"]
        // Enter the trailing action from the toolbar above it; steering Right
        // from the final programme cannot cross the empty part of its row.
        let layout = app.buttons["channel-layout"]
        reachForSetup(layout, in: app, limit: 8)
        assertFocus(layout, in: app, context: "Channel toolbar before Favorite")
        remote.press(.down)
        assertFocus(favourite, in: app, context: "Channel Favorite entry")
        remote.press(.down)
        assertFocus(watch, in: app, context: "Down from Favorite reaches Watch across a short programme row")
        remote.press(.select)
        let fullscreen = app.buttons["Fullscreen"]
        XCTAssertTrue(fullscreen.waitForExistence(timeout: 15), app.debugDescription)
        waitUntil("The shipping AVPlayer requests fixture video", app: app, timeout: 10) {
            server.requestCount("/fixture.mp4") > 0
        }
        // Cross to the preview column before steering down to its controls;
        // Down from the channel-list's final row cannot cross that column.
        remote.press(.left)
        reachForSetup(fullscreen, in: app, limit: 8)
        assertFocus(fullscreen, in: app, context: "Fullscreen setup")
        remote.press(.select)
    }
}
#endif

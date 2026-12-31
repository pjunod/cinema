#if os(iOS)
import Network
import UIKit
import XCTest

/// Drives the shipped screen through its ordinary login/library routes. The
/// fixture owns a loopback-only API; no server credentials or app test mode.
@MainActor
final class LibraryRowsNavigationTests: XCTestCase {
    func testPortraitLiveGuideShowsMultipleChannelsDespiteLegacySchedulePreference() throws {
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        let app = appAtLogin(origin: origin, launchArguments: [
            "-plurx.liveTvMobileGuide", "schedule", "-plurx.liveTvView", "list"
        ])
        defer { app.terminate() }
        signInToFixture(app)
        let live = app.viewerTab("Live TV")
        XCTAssertTrue(live.waitForExistence(timeout: 15), app.debugDescription)
        live.tap()
        // On now, Guide and Recordings are always on show: no menu to open.
        let guide = app.buttons["Guide"]
        XCTAssertTrue(guide.waitForExistence(timeout: 10), app.debugDescription)
        guide.tap()

        let grid = app.scrollViews["live-guide-grid"]
        XCTAssertTrue(grid.waitForExistence(timeout: 10), app.debugDescription)
        let news = grid.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "live-guide-programme:news:")).firstMatch
        let film = grid.buttons.matching(NSPredicate(format: "identifier BEGINSWITH %@", "live-guide-programme:film:")).firstMatch
        XCTAssertTrue(news.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(film.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(news.isHittable && film.isHittable,
                      "Portrait Guide must show programmes from multiple stations together; "
                      + "news=\(news.frame), film=\(film.frame), grid=\(grid.frame)\n\(app.debugDescription)")
        XCTAssertGreaterThan(film.frame.midY, news.frame.midY,
                             "Stations must occupy separate rows of the time grid")
        XCTAssertFalse(app.buttons["Grid"].exists, "Guide must open directly as a grid")
        XCTAssertFalse(app.buttons["Selected channel schedule"].exists)
        XCTAssertFalse(app.buttons["Channel"].exists, "The single-channel picker must be absent")
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "portrait-live-guide-grid-legacy-preference"
        attachment.lifetime = .keepAlways
        add(attachment)

        news.tap()
        XCTAssertTrue(app.buttons["Watch"].waitForExistence(timeout: 5),
                      "A grid programme must still open its programme actions")
    }

    /// A phone's tab bar holds five destinations and never a "More" list;
    /// Downloads, Recordings and Settings sit behind the gear on Home and
    /// Libraries, and the bar stays to leave them by.
    func testPhoneTabBarHasNoMoreListAndTheGearOpensSettings() throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .phone, "The gear is a phone arrangement")
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        let app = appAtLogin(origin: origin)
        defer { app.terminate() }
        signInToFixture(app)

        XCTAssertTrue(app.viewerTab("Home").waitForExistence(timeout: 15), app.debugDescription)
        let bar = app.tabBars.firstMatch
        XCTAssertFalse(bar.buttons["More"].exists, "The bar must not overflow into a More list\n\(app.debugDescription)")
        XCTAssertFalse(bar.buttons["Settings"].exists, "Settings is behind the gear, not in the bar")
        XCTAssertFalse(bar.buttons["Downloads"].exists, "Downloads is behind the gear, not in the bar")
        XCTAssertTrue(app.viewerTab("Search").exists, "Search keeps its own place in the bar")
        XCTAssertLessThanOrEqual(bar.buttons.count, 5)
        keep(app, "phone-home")

        openSettings(in: app)
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(bar.buttons["More"].exists, "Opening Settings must not add a More list")
        XCTAssertLessThanOrEqual(bar.buttons.count, 5, "Settings takes a place in the bar; it does not add one")
        XCTAssertTrue(app.viewerTab("Search").exists, "Search keeps its place while Settings is open")
        keep(app, "phone-settings")

        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.isHittable, "The bar stays to leave Settings by\n\(app.debugDescription)")
        libraries.tap()
        XCTAssertTrue(app.buttons["phone-gear"].waitForExistence(timeout: 10), "Libraries carries the gear too")
        keep(app, "phone-libraries")

        let live = app.viewerTab("Live TV")
        live.tap()
        XCTAssertTrue(app.buttons["Guide"].waitForExistence(timeout: 10), app.debugDescription)
        keep(app, "phone-live-on-now")
        app.buttons["Guide"].tap()
        XCTAssertTrue(app.scrollViews["live-guide-grid"].waitForExistence(timeout: 10), app.debugDescription)
        keep(app, "phone-live-guide")

        // Each gear destination in turn takes the fifth place and gives it
        // back, and the shell survives being torn down from one of them:
        // leaving the server from Settings is the ordinary way out.
        app.viewerTab("Home").tap()
        let gear = app.buttons["phone-gear"]
        XCTAssertTrue(gear.waitForExistence(timeout: 10), app.debugDescription)
        gear.tap()
        let downloads = app.buttons["Downloads"]
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in downloads.exists && downloads.isHittable }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 5), .completed, app.debugDescription)
        downloads.tap()
        XCTAssertTrue(app.viewerTab("Downloads").waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertLessThanOrEqual(bar.buttons.count, 5)
        keep(app, "phone-downloads")
        app.viewerTab("Home").tap()
        XCTAssertTrue(gear.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertFalse(bar.buttons["Downloads"].exists, "Leaving a gear destination gives its place back")
        XCTAssertTrue(app.viewerTab("Channels").exists, "Channels returns to the bar")
        openSettings(in: app)
        let change = app.buttons["Change server"]
        for _ in 0..<12 {
            if change.exists && change.isHittable { break }
            app.swipeUp()
        }
        XCTAssertTrue(change.isHittable, app.debugDescription)
        change.tap()
        XCTAssertTrue(app.buttons["Add server manually"].waitForExistence(timeout: 15),
                      "Leaving the server from a gear destination returns to setup\n\(app.debugDescription)")
        XCTAssertEqual(app.state, .runningForeground)
    }

    /// A poster cell filled with a wide picture draws only the middle of it.
    /// The hidden sides must not take the taps meant for the films next to it.
    func testTappingAPosterWithWideArtworkOpensThatFilm() throws {
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = appAtLogin(origin: origin)
        defer { app.terminate() }
        signInToFixture(app)
        let films = LibraryRowsServer.wideFilms
        let first = app.staticTexts["Wide film \(films[0])"].firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 15), app.debugDescription)
        // Only drawn artwork overflows, so wait for it and give it a moment.
        let drawn = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            server.count("/wide.png") >= films.count
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [drawn], timeout: 15), .completed)
        Thread.sleep(forTimeInterval: 2)
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "wide-posters"
        attachment.lifetime = .keepAlways
        add(attachment)

        var opened: [String] = []
        for id in films.prefix(2) {
            // The banner above the row names the first film too; the card's
            // title is the lower one.
            let titles = app.staticTexts.matching(NSPredicate(format: "label == %@", "Wide film \(id)"))
            XCTAssertTrue(titles.firstMatch.waitForExistence(timeout: 10), app.debugDescription)
            let title = try XCTUnwrap(titles.allElementsBoundByIndex.max { $0.frame.minY < $1.frame.minY })
            // The middle of the poster, above its title.
            title.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 60, dy: -100)).tap()
            let page = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "Page of film ")).firstMatch
            XCTAssertTrue(page.waitForExistence(timeout: 10), app.debugDescription)
            opened.append(page.label)
            app.buttons["Back"].firstMatch.tap()
            XCTAssertTrue(page.waitForNonExistence(timeout: 10), app.debugDescription)
        }
        XCTAssertEqual(opened, films.prefix(2).map { "Page of film \($0)" }, "Each poster must open its own film")
    }

    func testSignInCanReturnToServerPickerAndConnectAgain() throws {
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = appAtLogin(origin: origin)
        defer { app.terminate() }

        let changeServer = app.buttons["Use a different server"]
        XCTAssertTrue(changeServer.isHittable, app.debugDescription)
        changeServer.tap()
        XCTAssertTrue(app.buttons["Add server manually"].waitForExistence(timeout: 5), app.debugDescription)
        connectManually(origin: origin, in: app)
        signInToFixture(app)
        XCTAssertTrue(app.viewerTab("Libraries").waitForExistence(timeout: 15), app.debugDescription)
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "sign-in-server-picker-recovery"
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    func testLetterIndexScrollsToOffscreenRowAndRepeatsAfterManualScroll() throws {
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }

        let index = app.scrollViews["library-group-index"]
        let results = app.scrollViews["library-results"]
        reveal("M", in: index, forward: true)
        index.buttons["Jump to M"].tap()
        assertHeading("M", atTopOf: results, in: app)

        // Re-selecting the same letter must still execute a scroll command.
        results.swipeUp()
        index.buttons["Jump to M"].tap()
        assertHeading("M", atTopOf: results, in: app)

        reveal("A", in: index, forward: false)
        index.buttons["Jump to A"].tap()
        assertHeading("A", atTopOf: results, in: app)
    }

    /// Encore pins its own letters above the rows. Each one must bring its row
    /// to the top: near, far, back again, and after the viewer has scrolled.
    func testEncoreLettersScrollToTheirRows() throws {
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        XCUIDevice.shared.orientation = .portrait
        let app = appAtLogin(origin: origin, launchArguments: ["-plurx.layout", "encore", "-plurx.theme", "marquee"])
        defer { app.terminate() }
        signInToFixture(app)
        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.waitForExistence(timeout: 15), app.debugDescription)
        libraries.tap()
        let open = app.buttons["library-open-category:movie"]
        XCTAssertTrue(open.waitForExistence(timeout: 10), app.debugDescription)
        open.tap()
        let last = app.buttons["Jump to Z"]
        let loaded = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in last.exists && last.isEnabled }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [loaded], timeout: 15), .completed, app.debugDescription)
        keep(app, "encore-letters")

        let results = app.scrollViews["library-results"]
        // Rows that are not on screen yet, then back to one that is behind.
        for letter in ["M", "H", "A", "K"] {
            jump(to: letter, results: results, in: app)
        }
        results.swipeUp()
        jump(to: "K", results: results, in: app)

        // In landscape an iPad shows the whole alphabet at once.
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .pad, "A phone scrolls its letters")
        // A failure stops the test without running its defers.
        addTeardownBlock { @MainActor in XCUIDevice.shared.orientation = .portrait }
        XCUIDevice.shared.orientation = .landscapeLeft
        let whole = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in last.exists && last.isHittable }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [whole], timeout: 10), .completed, app.debugDescription)
        for letter in ["T", "C", "W"] {
            jump(to: letter, results: results, in: app)
        }
        keep(app, "encore-letters-landscape")
    }

    /// Taps a letter and waits for its row to reach the top of the results.
    private func jump(to letter: String, results: XCUIElement, in app: XCUIApplication) {
        let key = app.buttons["Jump to \(letter)"]
        key.tap()
        let heading = app.staticTexts["library-group-heading-\(letter)"]
        let aligned = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            heading.exists && abs(heading.frame.minY - results.frame.minY) < 16 && key.isSelected
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [aligned], timeout: 5), .completed,
                       "\(letter) must bring its row to the top\n\(app.debugDescription)")
    }

    func testYearIndexScrollsToItsRowInsteadOfItsOwnButton() throws {
        let server = try LibraryRowsServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }

        app.buttons["Sort"].tap()
        app.buttons["Year"].tap()
        let index = app.scrollViews["library-group-index"]
        XCTAssertTrue(index.buttons["Jump to 2025"].waitForExistence(timeout: 10))
        reveal("2012", in: index, forward: true)
        index.buttons["Jump to 2012"].tap()
        assertHeading("year-2012", atTopOf: app.scrollViews["library-results"], in: app)
    }

    private func openLibrary(origin: String) -> XCUIApplication {
        let app = appAtLogin(origin: origin)
        signInToFixture(app)
        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.waitForExistence(timeout: 15), app.debugDescription)
        libraries.tap()
        let open = app.buttons["library-open-category:movie"]
        XCTAssertTrue(open.waitForExistence(timeout: 10), app.debugDescription)
        open.tap()
        let summary = app.staticTexts["library-loaded-summary"]
        let loaded = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", "416 items"), object: summary)
        XCTAssertEqual(XCTWaiter.wait(for: [loaded], timeout: 15), .completed)
        return app
    }

    private func appAtLogin(origin: String, launchArguments: [String] = []) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments += ["-plurx.libraryPresentation", "rows",
                                "-plurx.libraryGrouping", "category"]
        app.launchArguments += launchArguments
        app.launch()
        let manual = app.buttons["Add server manually"]
        let changeServer = app.buttons["Use a different server"]
        let libraries = app.viewerTab("Libraries")
        // A previous fixture's closed port may spend the production 30 s
        // connectivity budget before recovery controls replace the spinner.
        let initialScreen = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            manual.exists || changeServer.exists || libraries.exists
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [initialScreen], timeout: 45), .completed, app.debugDescription)
        if !manual.exists {
            if changeServer.exists {
                changeServer.tap()
            } else {
                // A fixture from a preceding test may still be reachable at
                // this port. Leave it through the ordinary Account control.
                openSettings(in: app)
                let change = app.buttons["Change server"]
                for _ in 0..<12 {
                    if change.exists && change.isHittable { break }
                    app.swipeUp()
                }
                XCTAssertTrue(change.isHittable, app.debugDescription)
                change.tap()
            }
        }
        XCTAssertTrue(manual.waitForExistence(timeout: 5), app.debugDescription)
        connectManually(origin: origin, in: app)
        return app
    }

    /// Settings is behind the gear on a phone and in the bar or sidebar on a
    /// tablet; either way this is the route a person takes.
    private func openSettings(in app: XCUIApplication) {
        let gear = app.buttons["phone-gear"]
        if gear.waitForExistence(timeout: 5) {
            gear.tap()
            let entry = app.buttons["Settings"]
            let ready = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in entry.exists && entry.isHittable }, object: nil)
            XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 5), .completed, app.debugDescription)
            entry.tap()
        } else {
            let settings = app.viewerTab("Settings")
            XCTAssertTrue(settings.waitForExistence(timeout: 10), app.debugDescription)
            settings.tap()
        }
    }

    private func keep(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func connectManually(origin: String, in app: XCUIApplication) {
        app.buttons["Add server manually"].tap()
        let address = app.textFields.firstMatch
        XCTAssertTrue(address.waitForExistence(timeout: 5), app.debugDescription)
        address.tap()
        let previous = address.value as? String ?? ""
        address.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: previous.count) + origin)
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.exists && connect.isEnabled, app.debugDescription)
        // Servers found on the tester's own network can push it under the keyboard.
        if connect.isHittable { connect.tap() } else { address.typeText("\n") }
        XCTAssertTrue(app.textFields["Username"].waitForExistence(timeout: 10), app.debugDescription)
    }

    private func signInToFixture(_ app: XCUIApplication) {
        let username = app.textFields["Username"]
        username.tap()
        let previous = username.value as? String ?? ""
        username.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: previous.count) + "fixture")
        app.secureTextFields["Password"].tap()
        app.secureTextFields["Password"].typeText("fixture")
        app.buttons["Sign in"].tap()
        // A device with password saving switched on offers to keep the
        // fixture's password, over the whole app. Decline, as a person would.
        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        for offer in [app.buttons["Not Now"], system.buttons["Not Now"]] where offer.waitForExistence(timeout: 2) {
            offer.tap()
            break
        }
    }

    private func reveal(_ label: String, in index: XCUIElement, forward: Bool) {
        let button = index.buttons["Jump to \(label)"]
        for _ in 0..<20 {
            if button.exists && button.isHittable { return }
            // Slow, bounded drags avoid flinging past a narrow target letter.
            let movingForward = button.exists ? button.frame.midX > index.frame.midX : forward
            let start = index.coordinate(withNormalizedOffset: CGVector(dx: movingForward ? 0.8 : 0.2, dy: 0.5))
            let end = index.coordinate(withNormalizedOffset: CGVector(dx: movingForward ? 0.3 : 0.7, dy: 0.5))
            start.press(forDuration: 0.1, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0.2)
        }
        XCTFail("Could not reach index entry \(label): \(index.debugDescription)")
    }

    private func assertHeading(_ id: String, atTopOf results: XCUIElement, in app: XCUIApplication) {
        let header = app.staticTexts["library-group-heading-\(id)"]
        let aligned = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            header.exists && header.isHittable && abs(header.frame.minY - results.frame.minY) < 8
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [aligned], timeout: 5), .completed,
                       "Tapping the index must align row \(id) with the vertical viewport")
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "library-jump-\(id)"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

private final class LibraryRowsServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "library-rows-fixture")
    static let wideFilms = [901, 902, 903]
    private let lock = NSLock()
    private var requested: [String] = []

    func count(_ suffix: String) -> Int {
        lock.withLock { requested.filter { $0.hasSuffix(suffix) }.count }
    }

    private static let widePicture: Data = {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(size: CGSize(width: 500, height: 212), format: format).pngData { context in
            UIColor.systemTeal.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 500, height: 212))
        }
    }()

    init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: .any)
        listener = try NWListener(using: parameters)
    }

    func start() throws -> String {
        listener.newConnectionHandler = { [weak self] connection in
            guard let self else { connection.cancel(); return }
            connection.start(queue: self.queue)
            self.receive(connection, buffered: Data())
        }
        let ready = DispatchSemaphore(value: 0)
        listener.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready, .failed:
                self?.listener.stateUpdateHandler = nil
                ready.signal()
            default: break
            }
        }
        listener.start(queue: queue)
        guard ready.wait(timeout: .now() + 5) == .success, let port = listener.port else {
            listener.cancel()
            throw URLError(.cannotConnectToHost)
        }
        return "http://127.0.0.1:\(port.rawValue)"
    }

    func stop() { listener.cancel() }

    private func receive(_ connection: NWConnection, buffered: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] chunk, _, complete, error in
            guard let self else { connection.cancel(); return }
            var data = buffered
            data.append(chunk ?? Data())
            guard let request = String(data: data, encoding: .utf8), request.contains("\r\n\r\n") else {
                if complete || error != nil { connection.cancel() }
                else { self.receive(connection, buffered: data) }
                return
            }
            let path = request.split(separator: " ").dropFirst().first.map(String.init) ?? "/"
            let route = path.components(separatedBy: "?")[0]
            self.lock.withLock { self.requested.append(route) }
            let picture = route.hasSuffix("/wide.png")
            let body = picture ? Self.widePicture : self.response(path)
            var response = Data("HTTP/1.1 200 OK\r\nContent-Type: \(picture ? "image/png" : "application/json")\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8)
            response.append(body)
            connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
        }
    }

    private static func wideFilm(_ id: Int) -> [String: Any] {
        ["id": id, "library_id": 1, "kind": "movie", "title": "Wide film \(id)", "year": 2010,
         "overview": "Page of film \(id)", "poster": "/art/\(id)/wide.png"]
    }

    /// Each library's preview, from the same pages its own route serves.
    private func homePreviews() -> Data {
        func read(_ target: String) -> Any { try! JSONSerialization.jsonObject(with: response(target)) }
        let libraries = read("/api/v1/libraries") as? [[String: Any]] ?? []
        let previews = libraries.map { library -> [String: Any] in
            let page = read("/api/v1/libraries/\(library["id"]!)/items?sort=added&limit=24") as? [String: Any] ?? [:]
            return ["library": library, "items": page["items"] ?? [], "total": page["total"] ?? 0]
        }
        return try! JSONSerialization.data(withJSONObject: ["libraries": previews])
    }

    private func response(_ target: String) -> Data {
        if URLComponents(string: "http://fixture" + target)!.path == "/api/v1/home/previews" { return homePreviews() }
        let url = URLComponents(string: "http://fixture" + target)!
        let path = url.path
        let user: [String: Any] = ["id": 1, "username": "fixture"]
        let value: Any
        switch path {
        case "/api/v1/auth/login": value = ["token": "fixture-only", "user": user]
        case "/api/v1/me": value = user
        case "/api/v1/server": value = ["name": "Library fixture", "instance_id": "library-fixture"]
        case "/api/v1/hubs":
            value = ["recently_added": Self.wideFilms.map(Self.wideFilm)]
        case let item where item.hasPrefix("/api/v1/items/") && Int(item.dropFirst("/api/v1/items/".count)) != nil:
            value = ["item": Self.wideFilm(Int(item.dropFirst("/api/v1/items/".count))!)]
        case "/api/v1/libraries": value = [["id": 1, "name": "Movies", "kind": "movie"]]
        case "/api/v1/live-tv/channels":
            value = ["channels": [
                ["id": "news", "guide_number": "12.1", "guide_name": "Evening News", "favorite": false, "drm": false, "support": "ready"],
                ["id": "film", "guide_number": "27", "guide_name": "Film", "favorite": false, "drm": false, "support": "ready"]
            ], "freshness": "fresh", "age_seconds": 0]
        case "/api/v1/live-tv/guide":
            let now = Int(Date().timeIntervalSince1970)
            value = ["source": "fixture", "freshness": "fresh", "age_seconds": 0,
                     "window": ["start": now - 3600, "end": now + 7200],
                     "channels": [
                         ["id": "news", "guide_number": "12.1", "programmes": [
                             ["start": now - 300, "end": now + 3300, "title": "Fixture evening news"]
                         ]],
                         ["id": "film", "guide_number": "27", "programmes": [
                             ["start": now - 300, "end": now + 3300, "title": "Fixture film"]
                         ]]
                     ]]
        case "/api/v1/libraries/1/items":
            let query = Dictionary(uniqueKeysWithValues: (url.queryItems ?? []).map { ($0.name, $0.value ?? "") })
            let offset = Int(query["offset"] ?? "0") ?? 0
            let limit = Int(query["limit"] ?? "200") ?? 200
            var items: [[String: Any]] = (0..<416).map { id in
                let letter = String(UnicodeScalar(65 + id / 16)!)
                let title = "\(letter) Movie \(id)"
                return ["id": id + 1, "library_id": 1, "kind": "movie", "title": title,
                        "sort_title": title.lowercased(), "year": 2000 + id / 16]
            }
            if query["sort"] == "year" { items.reverse() }
            value = ["items": Array(items.dropFirst(offset).prefix(limit)), "total": items.count]
        default: value = [:]
        }
        return try! JSONSerialization.data(withJSONObject: value)
    }
}
#endif

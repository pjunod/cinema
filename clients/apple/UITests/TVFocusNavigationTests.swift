#if os(tvOS)
import XCTest

/// Where the remote starts on a screen and where Back goes (design reference
/// section 3, rules 1, 3 and 5).
@MainActor
final class TVFocusNavigationTests: TVNavigationTestCase {
    /// Libraries starts on the first library and Live TV on its first channel,
    /// then on the place last used.
    private func assertArrivals(_ layout: ViewerLayoutChoice) throws {
        executionTimeAllowance = 300
        let server = try TVNavigationServer(includeShows: true, homeTitles: true, guideChannelCount: 12)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: layout, liveTvView: "list")
        defer { app.terminate() }
        signInToFixture(in: app)
        let name = layout.rawValue
        let libraries = app.viewerTab("Libraries")
        XCTAssertTrue(libraries.waitForExistence(timeout: 15), app.debugDescription)
        reachForSetup(libraries, in: app, limit: 10)
        // The page is behind the bar while its tab has focus, and stays there.
        assertFocus(libraries, in: app, context: "\(name) Libraries tab keeps focus")
        remote.press(.select)
        let movies = app.buttons["library-open-category:movie"]
        assertFocus(movies, in: app, context: "\(name) Libraries starts on the first library")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["library-loaded-summary"].waitForExistence(timeout: 15), app.debugDescription)
        assertFocus(app.buttons["item:1"], in: app, context: "\(name) library starts on its first title")
        remote.press(.menu)
        assertFocus(app.buttons["library:view"], in: app, context: "\(name) Back reaches the toolbar")
        remote.press(.menu)
        assertFocus(movies, in: app, context: "\(name) leaving a library returns to it")

        let live = app.viewerTab("Live TV")
        reachForSetup(live, in: app, limit: 12)
        assertFocus(live, in: app, context: "\(name) Live TV tab keeps focus")
        remote.press(.select)
        assertFocus(app.buttons["live-tv-channel-100"], in: app, context: "\(name) Live TV starts on the first channel")
        remote.press(.down)
        assertFocus(app.buttons["live-tv-channel-101"], in: app, context: "\(name) Down moves to the next channel")
        let guide = app.buttons["Guide"]
        reachForSetup(guide, in: app, limit: 6)
        remote.press(.select)
        let first = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "100 · Guide station 0, Programme 0 slot 0,")).firstMatch
        assertFocus(first, in: app, context: "\(name) Guide opens on the first programme")
        // Meridian's rail is to the left, past the channel's own column; the
        // other layouts have a bar above the page.
        let bar = NSPredicate(format: "hasFocus == true")
        func leavePage() {
            for _ in 0..<8 where !(app.tabBars.buttons.matching(bar).firstMatch.exists
                || app.buttons.matching(identifier: "marquee-top-bar").matching(bar).firstMatch.exists
                || app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'viewer-tab-'")).matching(bar).firstMatch.exists) {
                remote.press(layout == .meridian ? .left : .up)
            }
        }
        leavePage()
        reachForSetup(libraries, in: app, limit: 12)
        assertFocus(libraries, in: app, context: "\(name) back on the Libraries tab")
        remote.press(.select)
        assertFocus(movies, in: app, context: "\(name) Libraries returns to the library last used")
        leavePage()
        reachForSetup(live, in: app, limit: 12)
        assertFocus(live, in: app, context: "\(name) back on the Live TV tab")
        remote.press(.select)
        let left = layout == .meridian ? app.buttons["100, Guide station 0"] : first
        assertFocus(left, in: app, context: "\(name) Live TV returns to the place last used in the guide")
    }
    func testArrivalsInStandard() throws { try assertArrivals(.standard) }
    func testArrivalsInMeridian() throws { try assertArrivals(.meridian) }

    /// Rows draws its titles later than the grid, after the page took focus.
    func testLibraryStartsOnATitleInRowsAndGrid() throws {
        let server = try TVNavigationServer(itemCount: 416)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin, presentation: "rows", layout: .meridian)
        defer { app.terminate() }
        let movies = app.buttons["library-open-category:movie"]
        for presentation in ["rows", "grid"] {
            if presentation == "grid" { establishPresentation(presentation, in: app) }
            remote.press(.menu)
            assertFocus(movies, in: app, context: "Leaving the library returns to it")
            remote.press(.select)
            assertFocus(app.buttons["item:1"], in: app, context: "The library starts on its first title in \(presentation)")
            remote.press(.menu)
            assertFocus(app.buttons["library:view"], in: app, context: "Back still reaches the toolbar")
        }
    }

    func testBackFromClearFiltersReachesTheToolbar() throws {
        let server = try TVNavigationServer(itemCount: 30)
        let origin = try server.start()
        defer { server.stop() }
        let app = openLibrary(origin: origin)
        defer { app.terminate() }
        let filter = app.buttons["library:filter"]
        reachForSetup(filter, in: app, limit: 6)
        remote.press(.select)
        XCTAssertTrue(app.buttons["choice:unwatched"].waitForExistence(timeout: 5), app.debugDescription)
        reachForSetup(app.buttons["choice:unwatched"], in: app, limit: 4)
        remote.press(.select)
        let clear = app.buttons["Clear filters"]
        XCTAssertTrue(clear.waitForExistence(timeout: 5), app.debugDescription)
        reachForSetup(clear, in: app, limit: 14)
        assertFocus(clear, in: app, context: "Clear filters")
        remote.press(.menu)
        assertFocus(app.buttons["library:view"], in: app, context: "Back from Clear filters reaches the toolbar")
    }

    /// Text contrast as drawn: the row's fill against the ink farthest from it.
    private func contrast(of element: XCUIElement, in app: XCUIApplication) throws -> Double {
        let screenshot = app.screenshot()
        let image = try XCTUnwrap(screenshot.image.cgImage)
        let scale = CGFloat(image.width) / app.windows.firstMatch.frame.width
        let frame = element.frame
        let crop = try XCTUnwrap(image.cropping(to: CGRect(x: frame.minX * scale, y: frame.minY * scale,
                                                           width: frame.width * scale, height: frame.height * scale).integral))
        var pixels = [UInt8](repeating: 0, count: crop.width * crop.height * 4)
        let context = try XCTUnwrap(CGContext(data: &pixels, width: crop.width, height: crop.height, bitsPerComponent: 8,
                                              bytesPerRow: crop.width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(crop, in: CGRect(x: 0, y: 0, width: crop.width, height: crop.height))
        func linear(_ byte: UInt8) -> Double {
            let value = Double(byte) / 255
            return value <= 0.04045 ? value / 12.92 : pow((value + 0.055) / 1.055, 2.4)
        }
        var luminances = [Double]()
        for index in stride(from: 0, to: pixels.count, by: 4) {
            luminances.append(0.2126 * linear(pixels[index]) + 0.7152 * linear(pixels[index + 1]) + 0.0722 * linear(pixels[index + 2]))
        }
        luminances.sort()
        // Text covers well under half of its own frame, so the median is the fill.
        let fill = luminances[luminances.count / 2]
        func ratio(_ ink: Double) -> Double { (max(ink, fill) + 0.05) / (min(ink, fill) + 0.05) }
        return max(ratio(luminances[0]), ratio(luminances[luminances.count - 1]))
    }

    private func focusedSettingsRow(_ layout: ViewerLayoutChoice) throws {
        let server = try TVNavigationServer()
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: layout)
        defer { app.terminate() }
        signInToFixture(in: app)
        let settings = app.viewerTab("Settings")
        XCTAssertTrue(settings.waitForExistence(timeout: 15), app.debugDescription)
        reachForSetup(settings, in: app, limit: 12)
        remote.press(.select)
        let playback = app.buttons["settings-category-Playback"]
        reachForSetup(playback, in: app, limit: 12)
        remote.press(.right)
        let quality = app.descendants(matching: .any).matching(identifier: "settings-quality").firstMatch
        assertFocus(quality, in: app, context: "\(layout.rawValue) focused Settings row")
        sleep(1)
        let texts = quality.staticTexts.allElementsBoundByIndex
        XCTAssertGreaterThanOrEqual(texts.count, 2, app.debugDescription)
        for text in texts {
            let measured = try contrast(of: text, in: app)
            XCTAssertGreaterThanOrEqual(measured, 4.5, "\(layout.rawValue): \(text.label)")
        }
    }
    func testFocusedSettingsRowIsReadableInStandard() throws { try focusedSettingsRow(.standard) }

    /// Opens a cover again and again and presses the remote as it finishes
    /// opening. For a few hundredths of a second focus is still on the page
    /// behind, and a press handled then can keep it there. Only some presses
    /// in that moment lose, so the rounds crowd around it.
    private func assertCoverTakesFocus(_ name: String, from opener: XCUIElement, press: XCUIRemote.Button, after sweep: [Int],
                                       in app: XCUIApplication, owned: @escaping () -> Bool) {
        for milliseconds in sweep {
            assertFocus(opener, in: app, context: "\(name) opener", timeout: 10, captureOnSuccess: false)
            // The page settles before the next round, so the moment stays put.
            Thread.sleep(forTimeInterval: 0.5)
            remote.press(.select)
            Thread.sleep(forTimeInterval: Double(milliseconds) / 1000)
            remote.press(press)
            // Focus lost to the page behind stays there; let it settle.
            Thread.sleep(forTimeInterval: 1)
            waitUntil("\(name) owns focus after a press at \(milliseconds) ms", app: app, timeout: 5, condition: owned)
            remote.press(.menu)
        }
        assertFocus(opener, in: app, context: "\(name) closes to its opener", timeout: 10)
    }

    func testEncoreSettingTakesFocusFromAPressMadeWhileItOpens() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(showcase: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: .encore)
        defer { app.terminate() }
        signInToFixture(in: app)
        XCTAssertTrue(app.buttons["theater-play"].waitForExistence(timeout: 20), app.debugDescription)
        remote.press(.up)
        let gear = app.viewerTab("Settings")
        for _ in 0..<6 where !gear.hasFocus { remote.press(.right) }
        remote.press(.select)
        assertFocus(app.buttons["settings-category-Playback"], in: app, context: "Encore Settings arrival", timeout: 10, captureOnSuccess: false)
        remote.press(.right)
        let choice = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'choice:' AND hasFocus == true")).firstMatch
        assertCoverTakesFocus("Encore setting", from: app.buttons["settings-quality"], press: .down,
                              after: [310, 315, 320, 325, 312, 318, 322, 310, 315, 320, 325, 330], in: app) { choice.exists }
    }

    func testCustomizeHomeTakesFocusFromAPressMadeWhileItOpens() throws {
        executionTimeAllowance = 240
        let server = try TVNavigationServer(showcase: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin)
        defer { app.terminate() }
        signInToFixture(in: app)
        let open = app.buttons.matching(NSPredicate(format: "label == 'Customize Home'")).firstMatch
        XCTAssertTrue(app.viewerTab("Home").waitForExistence(timeout: 20), app.debugDescription)
        for _ in 0..<16 where !(open.exists && open.hasFocus) { remote.press(.down) }
        let own = app.buttons.matching(NSPredicate(format: "label IN {'Rows', 'Libraries', 'Save'} AND hasFocus == true")).firstMatch
        let bar = app.tabBars.buttons.matching(NSPredicate(format: "hasFocus == true")).firstMatch
        assertCoverTakesFocus("Customize Home", from: open, press: .up,
                              after: [310, 315, 320, 325, 312, 318, 322, 310, 315, 320, 325, 330], in: app) { own.exists && !bar.exists }
    }
}
#endif

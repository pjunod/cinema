#if os(tvOS)
import XCTest
import UIKit

/// Shared shipping-route setup; measured assertions always observe native focus.
@MainActor
class TVNavigationTestCase: XCTestCase {
    let remote = XCUIRemote.shared

    func openLibrary(origin: String, presentation: String = "grid", collectionID: String = "movie", layout: ViewerLayoutChoice = .standard, posterSize: String? = nil, liveTvView: String? = nil) -> XCUIApplication {
        let app = openSignIn(origin: origin, layout: layout, posterSize: posterSize, liveTvView: liveTvView)
        signInToFixture(in: app)
        let libraries = app.viewerTab("Libraries", waiting: 15)
        XCTAssertTrue(libraries.exists, app.debugDescription)
        reachForSetup(libraries, in: app, limit: 8)
        assertFocus(libraries, in: app, context: "Libraries tab")
        remote.press(.select)
        let open = app.buttons["library-open-category:" + collectionID]
        XCTAssertTrue(open.waitForExistence(timeout: 10), app.debugDescription)
        reachForSetup(open, in: app, limit: 8)
        assertFocus(open, in: app, context: "Movies collection")
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["library-loaded-summary"].waitForExistence(timeout: 15),
                      app.debugDescription)
        establishPresentation(presentation, in: app)
        return app
    }

    /// Live TV remembers the view last opened, on the simulator too, so one
    /// journey's Guide would be the next one's arrival. A journey that starts
    /// from On now says so with `liveTvView`; without it the saved view opens.
    func openSignIn(origin: String, layout: ViewerLayoutChoice = .standard, posterSize: String? = nil, theme: String? = nil,
                    liveTvView: String? = nil, defaults: [String: String] = [:]) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments += ["-plurx.layout", layout.rawValue]
        if let posterSize { app.launchArguments += ["-plurx.posterSize", posterSize] }
        if let theme { app.launchArguments += ["-plurx.theme", theme] }
        if let liveTvView { app.launchArguments += ["-plurx.liveTvView", liveTvView] }
        for (key, value) in defaults { app.launchArguments += ["-" + key, value] }
        // The previous journey's server no longer answers, and the app would wait
        // 30 s for it. Only this launch forgets it: a journey that launches the
        // app again finds what it saved.
        let forget = ["-plurx.uiForgetServer", "YES"]
        app.launchArguments += forget
        app.launch()
        app.launchArguments.removeLast(forget.count)
        let manual = app.buttons["Add server manually"]
        let change = app.buttons["Use a different server"]
        let screen = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            manual.exists || change.exists || app.viewerTab("Libraries").exists
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [screen], timeout: 45), .completed, app.debugDescription)
        if !manual.exists {
            if change.exists {
                reachForSetup(change, in: app, limit: 8)
                assertFocus(change, in: app, context: "Choose another fixture server")
                remote.press(.select)
            } else {
                let settings = app.viewerTab("Settings")
                reachForSetup(settings, in: app, limit: 16)
                assertFocus(settings, in: app, context: "Settings before changing fixture server")
                remote.press(.select)
                let account = app.buttons["settings-category-Account"]
                reachForSetup(account, in: app, limit: 12)
                assertFocus(account, in: app, context: "Account before changing fixture server")
                remote.press(.right)
                let leave = app.buttons["Change server"]
                reachForSetup(leave, in: app, limit: 8)
                assertFocus(leave, in: app, context: "Leave previous fixture server")
                remote.press(.select)
            }
        }
        connectManually(origin: origin, in: app)
        return app
    }

    func connectManually(origin: String, in app: XCUIApplication) {
        let manual = app.buttons["Add server manually"]
        // Every server advertised on the runner's network has a row above
        // this button, so the walk is as long as that list, not a fixed one.
        let discovered = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", ", Cinema server")).count
        reachForSetup(manual, in: app, limit: discovered + 8)
        assertFocus(manual, in: app, context: "Manual fixture server setup")
        remote.press(.select)
        let address = app.textFields.firstMatch
        reachForSetup(address, in: app, limit: 8)
        assertFocus(address, in: app, context: "Fixture server address")
        enterForSetup(origin, in: address, app: app, context: "Fixture server address")
        let connect = app.buttons["Connect"]
        reachForSetup(connect, in: app, limit: 8)
        assertFocus(connect, in: app, context: "Connect to fixture server")
        remote.press(.select)
        XCTAssertTrue(app.textFields["Username"].waitForExistence(timeout: 10), app.debugDescription)
    }

    func signInToFixture(in app: XCUIApplication) {
        let username = app.textFields["Username"]
        reachForSetup(username, in: app, limit: 4)
        assertFocus(username, in: app, context: "Username setup")
        enterForSetup("fixture", in: username, app: app, context: "Username setup")
        let password = app.secureTextFields["Password"]
        reachForSetup(password, in: app, limit: 4)
        assertFocus(password, in: app, context: "Password setup")
        enterForSetup("fixture", in: password, app: app, context: "Password setup")
        let signIn = app.buttons["Sign in"]
        reachForSetup(signIn, in: app, limit: 4)
        assertFocus(signIn, in: app, context: "Sign in setup")
        remote.press(.select)
    }

    /// Preferences must remain writable. NSArgumentDomain launch overrides
    /// would defeat a later user choice, so setup uses the ordinary menu.
    func establishPresentation(_ presentation: String, in app: XCUIApplication) {
        let view = app.buttons["library:view"]
        let focusedResult = app.scrollViews["library-results"].descendants(matching: .any)
            .matching(NSPredicate(format: "hasFocus == true")).firstMatch
        if focusedResult.exists {
            // Library Back returns from a focused result to the toolbar.
            remote.press(.menu)
        } else {
            reachForSetup(view, in: app, limit: 8)
        }
        assertFocus(view, in: app, context: "Presentation setup opener")
        remote.press(.select)
        let desired = app.buttons["choice:" + presentation]
        XCTAssertTrue(desired.waitForExistence(timeout: 5), app.debugDescription)
        guard let selected = [app.buttons["choice:rows"], app.buttons["choice:grid"]].first(where: { $0.isSelected }) else {
            XCTFail("View must expose its current selected value: \(app.debugDescription)")
            return
        }
        assertFocus(selected, in: app, context: "Current presentation setup")
        if selected.identifier == "choice:" + presentation { remote.press(.menu) }
        else {
            remote.press(presentation == "rows" ? .up : .down)
            assertFocus(desired, in: app, context: "Desired presentation setup")
            remote.press(.select)
        }
        assertFocus(view, in: app, context: "Presentation setup restores opener")
    }

    private func waitForSystemKeyboard(in app: XCUIApplication) {
        let keyboard = app.keyboards.firstMatch
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            keyboard.exists && keyboard.hasFocus
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 5), .completed,
                       "System keyboard must own input")
    }

    func typeInSystemKeyboard(_ text: String, in app: XCUIApplication) {
        waitForSystemKeyboard(in: app)
        // tvOS may replace the labeled setup field with an unlabeled system
        // input when the keyboard opens. Type through the focused application.
        app.typeText(text)
    }

    /// Fills the focused field through the system keyboard, for setup only. A
    /// busy simulator can lose typed characters ("ht" was all that arrived of an
    /// address), so what the field holds afterwards decides: anything else is
    /// deleted and typed again, at most twice.
    func enterForSetup(_ text: String, in field: XCUIElement, app: XCUIApplication, context: String) {
        // An empty tvOS text field exposes its placeholder as its value, and a
        // password only as many bullets as it has characters.
        func entered() -> String {
            let value = field.value as? String ?? ""
            return value == field.placeholderValue ? "" : value
        }
        let secure = field.elementType == .secureTextField
        let expected = secure ? String(repeating: "•", count: text.count) : text
        for attempt in 1...3 {
            if attempt > 1 {
                reachForSetup(field, in: app, limit: 4)
                assertFocus(field, in: app, context: "\(context), typed again")
            }
            let previous = entered()
            remote.press(.select)
            typeInSystemKeyboard(String(repeating: XCUIKeyboardKey.delete.rawValue, count: previous.count) + text, in: app)
            dismissKeyboard(in: app)
            let committed = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in entered() == expected }, object: nil)
            if XCTWaiter.wait(for: [committed], timeout: 10) == .completed { return }
            print("\(context): \(entered().count) of \(expected.count) characters arrived, attempt \(attempt)")
        }
        XCTAssertEqual(entered(), expected, "\(context) must be committed")
    }

    func dismissKeyboard(in app: XCUIApplication) {
        waitForSystemKeyboard(in: app)
        let keyboard = app.keyboards.firstMatch
        remote.press(.menu)
        // Press once. On a stalled simulator the press arrives late rather than
        // never, and a second one would then leave the screen underneath.
        let closed = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            !keyboard.exists
        }, object: nil)
        let pressed = Date()
        XCTAssertEqual(XCTWaiter.wait(for: [closed], timeout: 30), .completed,
                       "Back must close the system keyboard: \(app.debugDescription)")
        let took = Date().timeIntervalSince(pressed)
        if took > 5 { print("SLOW_KEYBOARD_CLOSE seconds=\(String(format: "%.1f", took))") }
    }

    func waitUntil(_ context: String, app: XCUIApplication, timeout: TimeInterval,
                           condition: @escaping () -> Bool) {
        let expectation = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [expectation], timeout: timeout), .completed,
                       "\(context): \(app.debugDescription)")
    }

    /// Bounded setup steering only; never used to prove the measured journey.
    func reachForSetup(_ target: XCUIElement, in app: XCUIApplication, limit: Int) {
        guard target.exists || target.waitForExistence(timeout: 5) else {
            XCTFail("Setup control is missing: \(app.debugDescription)")
            return
        }
        let focused = NSPredicate(format: "hasFocus == true")
        let targetIsTab = app.tabBars.buttons.matching(
            NSPredicate(format: "identifier == %@ AND label == %@", target.identifier, target.label)
        ).firstMatch.exists
        var lastSideways: CGRect?
        for _ in 0..<limit {
            guard target.exists else { break }
            if hasNativeFocus(target, in: app) { return }
            let current = app.descendants(matching: .any)
                .matching(NSPredicate(format: "hasFocus == true")).firstMatch
            guard current.exists || current.waitForExistence(timeout: 3) else { break }
            let focusedTab = app.tabBars.buttons.matching(focused).firstMatch
            if !targetIsTab && focusedTab.exists { remote.press(.down); continue }
            if targetIsTab && !focusedTab.exists { remote.press(.up); continue }
            // Meridian owns a vertical semantic rail rather than a native
            // top tab bar. Enter or leave its content horizontally; geometry
            // alone otherwise walks Down at the rail's final destination.
            let targetIsRail = target.identifier.hasPrefix("viewer-tab-")
            let sourceIsRail = current.identifier.hasPrefix("viewer-tab-")
            let destination = target.frame
            let source = current.frame
            // Native focus scaling can overlap the rail and content frames.
            // Their semantic roles and center order still identify the move.
            if !targetIsRail && sourceIsRail && destination.midX > source.midX {
                remote.press(.right); continue
            }
            if targetIsRail && !sourceIsRail && source.midX > destination.midX {
                remote.press(.left); continue
            }
            // A sideways press that left focus where it was (the end of a
            // row under a right-aligned header) falls back to the vertical move.
            if let stalled = lastSideways, stalled == source,
               destination.maxY <= source.minY || destination.minY >= source.maxY {
                lastSideways = nil
                remote.press(destination.midY > source.midY ? .down : .up)
                continue
            }
            lastSideways = nil
            if abs(destination.midX - source.midX) < min(destination.width, source.width) / 2
                && abs(destination.midY - source.midY) > min(destination.height, source.height) / 2 {
                remote.press(destination.midY > source.midY ? .down : .up)
            }
            else if destination.minY >= source.maxY { remote.press(.down) }
            else if destination.maxX <= source.minX { lastSideways = source; remote.press(.left) }
            else if destination.minX >= source.maxX { lastSideways = source; remote.press(.right) }
            else if destination.maxY <= source.minY { remote.press(.up) }
            else { remote.press(destination.midX > source.midX ? .right : .left) }
        }
    }

    /// SwiftUI's native menu picker focuses an anonymous leaf inside its
    /// identified Button. Accept only that observed exact-frame descendant,
    /// never a nearby row, a larger ancestor, existence or hittability.
    func hasNativeFocus(_ target: XCUIElement, in app: XCUIApplication) -> Bool {
        guard target.exists else { return false }
        if target.hasFocus { return true }
        // Shared library identifiers include three UUIDs. XCTest limits the
        // string lookup to 128 characters, even for an exact identifier.
        let identity = NSPredicate(format: "identifier == %@", target.identifier)
        guard !target.identifier.isEmpty,
              app.descendants(matching: .any).matching(identity).count == 1 else { return false }
        let focused = NSPredicate(format: "hasFocus == true")
        let proxy = target.descendants(matching: .other).matching(focused).firstMatch
        guard proxy.exists, proxy.descendants(matching: .any).matching(focused).count == 0 else { return false }
        let expected = target.frame
        let actual = proxy.frame
        return expected.width > 0 && expected.height > 0
            && abs(expected.minX - actual.minX) <= 1 && abs(expected.minY - actual.minY) <= 1
            && abs(expected.width - actual.width) <= 1 && abs(expected.height - actual.height) <= 1
    }

    /// The navigation movie/HLS fixtures are solid black. Native focus must
    /// remain on the reveal target without painting a button over that video.
    func assertHiddenFixtureVideoIsUnobstructed(in app: XCUIApplication,
                                               file: StaticString = #filePath, line: UInt = #line) {
        let screenshot = app.screenshot()
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = "Hidden video must contain no visible focus control"
        attachment.lifetime = .keepAlways
        add(attachment)
        guard let image = screenshot.image.cgImage else {
            XCTFail("Missing screenshot pixels", file: file, line: line)
            return
        }
        let width = 128, height = 72
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let rendered = pixels.withUnsafeMutableBytes { bytes -> Bool in
            guard let context = CGContext(data: bytes.baseAddress, width: width, height: height,
                                          bitsPerComponent: 8, bytesPerRow: width * 4,
                                          space: CGColorSpaceCreateDeviceRGB(),
                                          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                                            | CGBitmapInfo.byteOrder32Big.rawValue) else { return false }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        XCTAssertTrue(rendered, "Could not inspect screenshot pixels", file: file, line: line)
        var brightPixels = 0
        for y in (height / 3)..<(height * 2 / 3) {
            for x in (width / 3)..<(width * 2 / 3) {
                let offset = (y * width + x) * 4
                if pixels[offset] > 32 || pixels[offset + 1] > 32 || pixels[offset + 2] > 32 {
                    brightPixels += 1
                }
            }
        }
        XCTAssertLessThanOrEqual(brightPixels, 1,
                                "Hidden video has \(brightPixels) bright center pixels; the focus target must not draw chrome",
                                file: file, line: line)
    }

    func assertFocus(_ target: XCUIElement, in app: XCUIApplication, context: String,
                             timeout: TimeInterval = 5,
                             captureOnSuccess: Bool = true,
                             file: StaticString = #filePath, line: UInt = #line) {
        // Observe completed native moves immediately. XCTest's first polling
        // interval otherwise spends a second of the player's four-second
        // idle allowance on every assertion without sending any remote input.
        let result: XCTWaiter.Result
        if hasNativeFocus(target, in: app) {
            result = .completed
        } else {
            let expectation = XCTNSPredicateExpectation(
                predicate: NSPredicate { _, _ in self.hasNativeFocus(target, in: app) }, object: nil)
            result = XCTWaiter.wait(for: [expectation], timeout: timeout)
        }
        if result != .completed || captureOnSuccess {
            let focusDebug = app.staticTexts["choice-focus-debug"]
            if focusDebug.exists { print("NATIVE_CHOICE_FOCUS_DEBUG=\(focusDebug.label)") }
            let screenshot = app.screenshot()
            let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("PlurxNavigationCaptures")
            try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let safeName = context.replacingOccurrences(of: "/", with: "-")
            let nativePath = directory.appendingPathComponent(safeName + ".png")
            try? screenshot.pngRepresentation.write(to: nativePath)
            print("NAVIGATION_SCREENSHOT_PATH=\(nativePath.path)")
            let capture = XCTAttachment(screenshot: screenshot)
            capture.name = context
            capture.lifetime = .keepAlways
            add(capture)
        }
        XCTAssertEqual(result, .completed, "\(context): \(app.debugDescription)", file: file, line: line)
    }
}
#endif

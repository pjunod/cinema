#if os(tvOS)
import XCTest

@MainActor
final class TVMarqueeNavigationTests: TVNavigationTestCase {
    /// A row keeps the card it was left on. The rows' default focus sat inside
    /// their focus sections, where a move from another row never asked for it,
    /// so Up and Down always landed on whichever card was nearest.
    func testAHomeRowIsReenteredOnTheCardItWasLeftOn() throws {
        let server = try TVNavigationServer(showcase: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: .marquee)
        defer { app.terminate() }
        signInToFixture(in: app)
        let first = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "The Lantern Keepers")).firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 20), app.debugDescription)
        assertFocus(first, in: app, context: "Marquee Home arrival")
        for _ in 0..<3 { remote.press(.right) }
        let left = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Paper Lanterns")).firstMatch
        assertFocus(left, in: app, context: "Marquee fourth card", captureOnSuccess: false)
        remote.press(.down)
        waitUntil("Down leaves the row", app: app, timeout: 5) { !left.hasFocus }
        remote.press(.left)
        remote.press(.up)
        assertFocus(left, in: app, context: "Marquee row remembers its card")
    }
}
#endif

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

    /// The focused pill is one white shape. Its label used to cast the pill's
    /// shadow on it, a grey smudge around the words.
    func testAFocusedTabIsEvenlyWhite() throws {
        let server = try TVNavigationServer(showcase: true)
        let origin = try server.start()
        defer { server.stop() }
        let app = openSignIn(origin: origin, layout: .marquee)
        defer { app.terminate() }
        signInToFixture(in: app)
        let first = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "The Lantern Keepers")).firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 20), app.debugDescription)
        remote.press(.up)
        let focused = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'viewer-tab-' AND hasFocus == true")).firstMatch
        assertFocus(focused, in: app, context: "Marquee focused tab")
        Thread.sleep(forTimeInterval: 0.5)
        // Just under the words, where the shadow fell hardest.
        let frame = focused.frame
        let level = try XCTUnwrap(brightness(of: app.screenshot().image, x: frame.midX, y: frame.minY + frame.height * 0.84, width: app.frame.width))
        XCTAssertGreaterThan(level, 252)
    }

    /// The darkest channel of one pixel, 0 to 255.
    private func brightness(of image: UIImage, x: CGFloat, y: CGFloat, width: CGFloat) -> UInt8? {
        guard let picture = image.cgImage else { return nil }
        let scale = CGFloat(picture.width) / width
        guard let pixel = picture.cropping(to: CGRect(x: (x * scale).rounded(), y: (y * scale).rounded(), width: 1, height: 1)) else { return nil }
        var bytes = [UInt8](repeating: 0, count: 4)
        guard let context = CGContext(data: &bytes, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return nil }
        context.draw(pixel, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        return bytes[0..<3].min()
    }
}
#endif

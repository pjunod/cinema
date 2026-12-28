import Darwin
import SwiftUI
import UIKit
import XCTest
@testable import plurx

/// Opening the player in a Debug iPhone build overflowed the 1 MiB main-thread
/// stack (EXC_BAD_ACCESS on the stack guard, last in `swift_getTypeByMangledName`
/// under `PlayerView.playbackControls`). Unoptimised Swift gives every opaque
/// `some View` value a dynamically sized stack slot, and a getter makes a new
/// copy of its value at every modifier, so a getter's frame grows with the size
/// of the view value it builds times its modifiers. `PlayerView.body` inlined
/// the whole chrome, with the touch transport and option rows built three times,
/// and its frame alone took ~280 KiB of the ~1.2 MiB the first frame used.
/// Optimised builds specialise all of that away, and the Simulator's main
/// thread has a macOS-sized stack, so neither showed the crash.
///
/// This draws the player's first frame and measures how much main-thread stack
/// it reached. A failure means some view the player draws inline has grown
/// large again: give it its own `View` struct, so its parent holds one small
/// value and SwiftUI evaluates its body on its own.
@MainActor
final class PlayerChromeStackTests: XCTestCase {
    /// Half of an iPhone app's main-thread stack. The other half belongs to
    /// UIKit, the run loop and SwiftUI's graph update above the first frame.
    static let budget = 512 * 1024

    func testThePlayersFirstFrameFitsHalfAnIPhoneMainThreadStack() throws {
        try assertFirstFrameFits(.standard)
    }

    func testEncoresPlayerFitsTheSameStack() throws {
        try assertFirstFrameFits(.encore)
    }

    private func assertFirstFrameFits(_ layout: ViewerLayout) throws {
        let model = AppModel(startServices: false)
        model.phase = .ready
        model.layout = layout
        let player = PlayerView(itemId: 1, fileId: 1, startMs: 0, durationMs: 7_200_000, title: "Stack budget")
            .environmentObject(model)
            .environmentObject(RemoteNavigationCoordinator())
            .environmentObject(RemotePlaybackAdapter())
        let controller = UIHostingController(rootView: player)
        for _ in 0..<50 where UIApplication.shared.connectedScenes.isEmpty {
            RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        }
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        defer {
            window.isHidden = true
            window.rootViewController = nil
        }

        // Installing the controller is inside the measurement, so no part of
        // the first graph update happens before it.
        let used = MainThreadStack.highWater {
            window.rootViewController = controller
            window.makeKeyAndVisible()
            controller.view.layoutIfNeeded()
        }

        // The scan starts 32 KiB below this frame, and drawing the player even
        // without its chrome reached ~190 KiB when this was written, so a
        // reading under 128 KiB means the first frame was not measured.
        XCTAssertGreaterThan(used, 128 * 1024, "the first frame was not measured")
        XCTAssertLessThan(
            used, Self.budget,
            "the player's first frame used \(used / 1024) KiB of main-thread stack"
        )
    }
}

/// Measures the deepest main-thread stack a closure reaches: paint the unused
/// stack below the caller with a pattern, run the closure, then find the lowest
/// word it overwrote.
private enum MainThreadStack {
    static let pattern: UInt64 = 0x5A5A_C3C3_5A5A_C3C3

    @inline(never)
    static func highWater(_ body: () -> Void) -> Int {
        var anchor: UInt8 = 0
        let base = withUnsafeMutablePointer(to: &anchor) { UInt(bitPattern: $0) }
        let thread = pthread_self()
        let top = UInt(bitPattern: pthread_get_stackaddr_np(thread))
        let size = UInt(pthread_get_stacksize_np(thread))
        // Stay clear of the guard page at the bottom and of the frames this
        // function and `paint` occupy at the top.
        let floor = top - size + 64 * 1024
        let paintTop = (base - 32 * 1024) & ~UInt(7)
        paint(from: floor, to: paintTop)
        body()
        var address = floor
        while address < paintTop, UnsafePointer<UInt64>(bitPattern: address)!.pointee == pattern {
            address += 8
        }
        return Int(base - address)
    }

    @inline(never)
    private static func paint(from floor: UInt, to top: UInt) {
        var address = floor
        while address < top {
            UnsafeMutablePointer<UInt64>(bitPattern: address)!.pointee = pattern
            address += 8
        }
    }
}

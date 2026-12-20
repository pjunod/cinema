import AVFoundation
import XCTest
@testable import plurx

/// A captured iOS screen cannot present PQ. AVPlayer refuses every
/// `VIDEO-RANGE=PQ` variant while `UIScreen.isCaptured` is true (-11868), so the
/// capability document must report SDR there, or the server sends an HDR10 or
/// Dolby Vision copy that never starts (iPhone Air, 2026-12-20).
final class ScreenCaptureHDRClaimTests: XCTestCase {
    func testUncapturedEligibleDisplayClaimsHDR() {
        XCTAssertTrue(Caps.presentsHDR(eligible: true, captured: false))
        XCTAssertFalse(Caps.presentsHDR(eligible: false, captured: false))
        XCTAssertFalse(Caps.presentsHDR(eligible: false, captured: true))
    }

    func testCapturedScreenClaimsSDROnIOSOnly() {
        let claim = Caps.presentsHDR(eligible: true, captured: true)
        #if os(iOS)
        XCTAssertFalse(claim, "a captured iOS screen refuses PQ variants")
        let document = Caps.capsDocument(hevc: true, av1: false, displayHDR: claim, dolbyVision: true)
        XCTAssertFalse(document.display.hdr)
        XCTAssertFalse(document.display.dolbyVision)
        let hevc = document.video.first { $0.codec == "hevc" }
        XCTAssertEqual(hevc?.present, ["sdr"])
        XCTAssertNil(hevc?.dvProfiles)
        #else
        XCTAssertTrue(claim, "tvOS keeps its claim; -11868 there is the Match Content wait")
        #endif
    }

    /// The live claim reads the capture cache, not only eligibility.
    @MainActor
    func testTheLiveClaimFollowsTheScreenCaptureState() {
        let capture = ScreenCapture.shared
        let original = capture.reader
        defer { capture.reader = original }
        capture.reader = { true }
        XCTAssertTrue(capture.isCaptured)
        XCTAssertEqual(Caps.displayIsHDR, Caps.presentsHDR(eligible: AVPlayer.eligibleForHDRPlayback, captured: true))
        #if os(iOS)
        XCTAssertFalse(Caps.displayIsHDR, "a captured iOS screen never claims HDR")
        #endif
        capture.reader = { false }
        XCTAssertFalse(capture.isCaptured)
        XCTAssertEqual(Caps.displayIsHDR, AVPlayer.eligibleForHDRPlayback)
    }
}

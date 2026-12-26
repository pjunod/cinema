import CryptoKit
import XCTest
@testable import plurx

/// The compatibility transcode is the player's one rescue for a source the
/// device would not play. On 2026-12-21 an Android TV box showed the rescue
/// itself refused: the reopen asked for a transcode while the standing Auto
/// candidate, seeded from the direct-play decision, still named a `remux`
/// identity, and session create answers that pair with 409
/// `candidate_copy_no_longer_compatible`. The Apple player seeded and sent the
/// same pair. Each test pins one decision the rescue makes, on the functions
/// the controller decides with.
final class CompatibilityTranscodeCandidatesTests: XCTestCase {
    private func candidate(_ height: Int, route: String, recipe: UInt8, peak: UInt64? = 3_000_000) -> QualityCandidate {
        let digest = Array(repeating: recipe, count: 32)
        var bytes = Data("plurx:auto-quality-candidate:v1\0".utf8)
        bytes.append(contentsOf: digest)
        let id = SHA256.hash(data: bytes).prefix(16).map { String(format: "%02x", $0) }.joined()
        return QualityCandidate(id: id, recipeDigest: digest, route: route,
            width: height * 16 / 9, height: height, targetHeight: height,
            averageBps: peak.map { $0 * 2 / 3 }, peakBps: peak, grade: "sdr", decoderCompatible: true,
            completeCache: false, sustainable: false)
    }

    private lazy var original = candidate(2_160, route: "original", recipe: 1, peak: 20_000_000)
    private lazy var remux = candidate(2_160, route: "remux", recipe: 2, peak: 20_000_000)
    private lazy var encode1080 = candidate(1_080, route: "encode", recipe: 3, peak: 6_000_000)
    private lazy var encode720 = candidate(720, route: "encode", recipe: 4)
    private lazy var catalog = [original, remux, encode1080, encode720]

    func testOnlyEncodeRowsRemainCandidatesOnceTheRescueIsForced() {
        XCTAssertEqual(autoCandidatesFor(catalog, compatibilityTranscode: false), catalog,
                       "an ordinary playback keeps every route")
        XCTAssertEqual(autoCandidatesFor(catalog, compatibilityTranscode: true), [encode1080, encode720])
        XCTAssertTrue(autoCandidatesFor([original, remux], compatibilityTranscode: true).isEmpty)
    }

    /// The field failure: desired and installed both name the direct-play
    /// decision's remux row when the rescue's create is composed.
    func testARescueCreateNeverNamesACopyRouteCandidate() {
        XCTAssertEqual(
            autoControlQualitySelection(desired: remux, installedId: remux.id, candidates: catalog),
            .autoCandidate(height: 2_160, candidateId: remux.id),
            "before the rescue the copy candidate is the right thing to name")

        let rescued = autoCandidatesFor(catalog, compatibilityTranscode: true)
        // Even an unwithdrawn desired candidate cannot be named once the
        // catalog is narrowed, and neither can the still-installed remux row.
        XCTAssertEqual(autoControlQualitySelection(desired: remux, installedId: remux.id, candidates: rescued), .auto)
        XCTAssertEqual(autoControlQualitySelection(desired: nil, installedId: original.id, candidates: rescued), .auto)
        // Once the encoded session is installed it is named as usual.
        XCTAssertEqual(autoControlQualitySelection(desired: nil, installedId: encode1080.id, candidates: rescued),
                       .autoCandidate(height: 1_080, candidateId: encode1080.id))
    }

    /// The selection the controller sends, composed as `playbackControlSelection`
    /// composes it, from the state the field failure had: the raw catalog, the
    /// remux row both desired and installed.
    func testTheRescueSelectionIsPlainAutoWhateverStateNamedTheCopyRoute() {
        func sent(retained: QualitySelection? = nil, desired: QualityCandidate?, installed: String?,
                  rescue: Bool) -> QualitySelection {
            sessionQualitySelection(retained: retained, selectedHeight: nil, original: false,
                namesCandidates: true, desired: desired, installedId: installed,
                catalog: catalog, compatibilityTranscode: rescue)
        }
        let copy = QualitySelection.autoCandidate(height: 2_160, candidateId: remux.id)
        XCTAssertEqual(sent(desired: remux, installed: remux.id, rescue: false), copy)
        XCTAssertEqual(sent(desired: remux, installed: remux.id, rescue: true), .auto)
        XCTAssertEqual(sent(desired: nil, installed: remux.id, rescue: true), .auto)
        XCTAssertEqual(sent(retained: copy, desired: nil, installed: nil, rescue: true), .auto,
                       "a retained incumbent is narrowed like any other identity")
        XCTAssertEqual(sent(desired: encode720, installed: remux.id, rescue: true),
                       .autoCandidate(height: 720, candidateId: encode720.id))
        XCTAssertEqual(sent(retained: .manual(height: 720), desired: remux, installed: remux.id, rescue: true),
                       .manual(height: 720))
    }

    /// The candidate the create takes its height from, and the one the rescue
    /// keeps standing: a copy route is withdrawn, an encoded one survives.
    func testTheRescueWithdrawsAStandingCopyCandidate() {
        XCTAssertEqual(standingAutoCandidate(remux, compatibilityTranscode: false), remux)
        XCTAssertNil(standingAutoCandidate(remux, compatibilityTranscode: true))
        XCTAssertNil(standingAutoCandidate(original, compatibilityTranscode: true))
        XCTAssertEqual(standingAutoCandidate(encode1080, compatibilityTranscode: true), encode1080)
        XCTAssertNil(standingAutoCandidate(nil, compatibilityTranscode: true))
    }

    /// A selection built elsewhere (a retained incumbent, for one) passes the
    /// same rule on its way out of the controller.
    func testASelectionLeavingTheControllerIsNarrowedToExecutableRoutes() {
        let copy = QualitySelection.autoCandidate(height: 2_160, candidateId: remux.id)
        let encoded = QualitySelection.autoCandidate(height: 1_080, candidateId: encode1080.id)
        let rescued = autoCandidatesFor(catalog, compatibilityTranscode: true)

        XCTAssertEqual(executableQuality(copy, candidates: catalog, compatibilityTranscode: false), copy)
        XCTAssertEqual(executableQuality(copy, candidates: rescued, compatibilityTranscode: true), .auto)
        XCTAssertEqual(executableQuality(copy, candidates: catalog, compatibilityTranscode: true), .auto,
                       "the route decides, not whether the caller narrowed the catalog first")
        XCTAssertEqual(executableQuality(copy, candidates: nil, compatibilityTranscode: true), .auto)
        XCTAssertEqual(executableQuality(encoded, candidates: rescued, compatibilityTranscode: true), encoded)
        for viewer in [QualitySelection.auto, .original, .manual(height: 720)] {
            XCTAssertEqual(executableQuality(viewer, candidates: rescued, compatibilityTranscode: true), viewer,
                           "only an Auto identity is rewritten")
        }
    }

    /// The upgrade tick and the viewer-boundary re-plan choose from the same
    /// narrowed catalog, so Auto cannot move back onto the refused bytes.
    func testAutoCannotMoveBackToACopyRouteAfterTheRescue() {
        let link = 100_000_000.0
        XCTAssertEqual(
            autoUpgradeCandidate(catalog, link: link, outputs: nil, neededWidth: 3_840, neededHeight: 2_160)?.route,
            "original", "with every route open, a fast link earns the original")
        XCTAssertEqual(
            autoBoundaryOriginalCandidate(catalog, current: encode1080, link: link, outputs: nil,
                                          rejected: [], blockedUntil: [:], nowMs: 0)?.id,
            remux.id)

        let rescued = autoCandidatesFor(catalog, compatibilityTranscode: true)
        XCTAssertEqual(
            autoUpgradeCandidate(rescued, link: link, outputs: nil, neededWidth: 3_840, neededHeight: 2_160)?.id,
            encode1080.id)
        XCTAssertNil(autoBoundaryOriginalCandidate(rescued, current: encode1080, link: link, outputs: nil,
                                                   rejected: [], blockedUntil: [:], nowMs: 0))
    }
}

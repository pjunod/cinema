import AVFoundation
import CryptoKit
import XCTest
@testable import plurx

/// Auto on an original or remux incumbent whose title has never been encoded
/// whole. Each test pins one decision point of the 2026-10-17 finding on the
/// shipping build 252 — Agent Zero, a 1080p H.264 title delivered as a 28.8 Mb/s
/// original, behind 10 / 25 Mb/s links: the catalog's declared costs were
/// discarded, the original was costed only by a body less than ten seconds
/// old, that body's verdict expired long before the next 40 MB body could
/// arrive, and the surface presenter kept reading a stationary clock as
/// presenting. The decisions are exercised on the functions the player
/// decides with, fed the evidence the player would feed them.
final class AutoDeclaredCostTests: XCTestCase {
    /// A distinct valid candidate identity per recipe byte.
    private func identity(_ byte: UInt8) -> (id: String, digest: [UInt8]) {
        let digest = Array(repeating: byte, count: 32)
        var bytes = Data("plurx:auto-quality-candidate:v1\0".utf8)
        bytes.append(contentsOf: digest)
        return (SHA256.hash(data: bytes).prefix(16).map { String(format: "%02x", $0) }.joined(), digest)
    }

    private func candidate(_ height: Int, route: String = "encode", peak: UInt64? = 3_000_000,
                           average: UInt64? = 2_000_000, grade: String = "sdr", recipe: UInt8 = 0) -> QualityCandidate {
        let who = identity(recipe)
        return QualityCandidate(id: who.id, recipeDigest: who.digest,
            route: route, width: height * 16 / 9, height: height, targetHeight: height,
            averageBps: average, peakBps: peak, grade: grade, decoderCompatible: true,
            completeCache: false, sustainable: false)
    }

    private func measured(_ candidate: QualityCandidate, average: UInt64, peak: UInt64) -> MeasuredCandidateOutput {
        MeasuredCandidateOutput(candidateId: candidate.id, recipeDigest: candidate.recipeDigest,
            route: candidate.route, artifactId: "00000000-0000-0000-0000-000000000001",
            outputIdentity: String(repeating: "0", count: 64), qualification: "complete_full_mux_rfc8216_v1",
            averageBps: average, peakBps: peak)
    }

    private func body(bodySeconds: Double, completedAt: Int = 0, bytes: Int64 = 40_000_000,
                      mediaSeconds: Double? = 11.5, receipt: String? = "00000000-0000-0000-0000-000000000007",
                      session: String? = "s", candidate: String? = "c") -> PlayerController.AutoCompletedTransfer {
        PlayerController.AutoCompletedTransfer(bodyBytes: bytes, bodyDurationSeconds: bodySeconds,
            completedAtMs: completedAt, origin: "https://node", networkLoad: true,
            fromLocalCache: false, producerPaced: false, statusCode: 200,
            segmentId: "https://node/api/v1/hls/s/seg00017.m4s", mediaDurationSeconds: mediaSeconds,
            receipt: receipt, etag: "object-17", installedSessionId: session, installedCandidateId: candidate)
    }

    /// The ladder the server declared for the title: a 28.8 Mb/s original
    /// and encode rungs costed by VBV cap plus audio, none encoded whole.
    private var original: QualityCandidate { candidate(1_080, route: "remux", peak: nil, average: 28_814_703, recipe: 1) }
    private var ladder: [QualityCandidate] {
        autoCostedCatalog([
            original,
            candidate(1_080, peak: 12_000_000, average: 8_000_000, recipe: 2),
            candidate(720, peak: 7_500_000, average: 5_000_000, recipe: 3),
            candidate(480, peak: 3_500_000, average: 2_300_000, recipe: 4),
            candidate(360, peak: 2_000_000, average: 1_300_000, recipe: 5),
        ], outputs: nil)
    }
    private var current: QualityCandidate { ladder[0] }

    func testAutoMethodLabelFollowsInstalledRemuxEncodeAndOriginalRoutes() {
        let encode = ladder[2]
        let direct = candidate(1_080, route: "original", recipe: 6)
        let catalog = ladder + [direct]
        func label(_ installed: QualityCandidate, height: Int, directPlayback: Bool = false) -> String {
            PlayerController.onlinePlaybackMethodLabel(selectedHeight: nil, subtitleBurned: false,
                fallbackMode: "remux", cachedTranscode: true, pgsOverlay: false,
                activeCandidateId: installed.id, candidates: catalog,
                sessionHeight: height, isDirectPlayback: directPlayback)
        }
        XCTAssertEqual(label(original, height: 1_080), "Remux · HLS")
        XCTAssertEqual(label(encode, height: 720), "Transcode · 720p")
        XCTAssertEqual(label(direct, height: 1_080, directPlayback: true), "Direct play")
        XCTAssertEqual(label(direct, height: 1_080), "Remux · HLS")
        // A refused promotion keeps the incumbent's installed identity and
        // height, even while the catalog still offers the encoded candidate.
        XCTAssertEqual(label(original, height: 1_080), "Remux · HLS")
    }

    func testAutoMethodLabelUsesInstalledHeightAndPreservesOverlay() {
        let encode = ladder[2]
        XCTAssertEqual(PlayerController.onlinePlaybackMethodLabel(selectedHeight: nil,
            subtitleBurned: false, fallbackMode: "remux", cachedTranscode: true, pgsOverlay: true,
            activeCandidateId: encode.id, candidates: ladder,
            sessionHeight: 540, isDirectPlayback: false), "Transcode · 540p · PGS overlay")
    }

    func testAutoMethodLabelRejectsUnboundAndInvalidCandidateIdentities() {
        let encode = ladder[2]
        let invalid = QualityCandidate(id: encode.id, recipeDigest: original.recipeDigest,
            route: encode.route, width: encode.width, height: encode.height,
            targetHeight: encode.targetHeight, averageBps: encode.averageBps, peakBps: encode.peakBps,
            grade: encode.grade, decoderCompatible: true, completeCache: false, sustainable: false)
        for (id, catalog) in [("unbound", ladder), (encode.id, [invalid])] {
            XCTAssertEqual(PlayerController.onlinePlaybackMethodLabel(selectedHeight: nil,
                subtitleBurned: false, fallbackMode: "remux", cachedTranscode: true, pgsOverlay: true,
                activeCandidateId: id, candidates: catalog,
                sessionHeight: 720, isDirectPlayback: false), "Remux · HLS · PGS overlay")
        }
        XCTAssertEqual(PlayerController.onlinePlaybackMethodLabel(selectedHeight: nil,
            subtitleBurned: false, fallbackMode: "transcode", cachedTranscode: true, pgsOverlay: true,
            activeCandidateId: nil, candidates: nil,
            sessionHeight: 720, isDirectPlayback: false), "Transcode · cached · PGS overlay")
    }

    func testAutoMethodLabelPreservesManualAndSubtitleBurnLabels() {
        let encode = ladder[2]
        func label(burned: Bool) -> String {
            PlayerController.onlinePlaybackMethodLabel(selectedHeight: 480,
                subtitleBurned: burned, fallbackMode: "remux", cachedTranscode: true, pgsOverlay: true,
                activeCandidateId: encode.id, candidates: ladder,
                sessionHeight: 720, isDirectPlayback: false)
        }
        XCTAssertEqual(label(burned: false), "Transcode · 480p")
        XCTAssertEqual(label(burned: true), "Transcode · subtitle burn-in")
    }

    private func pressureVerdict(transfer: PlayerController.AutoCompletedTransfer?, runway: Double?,
                                 mildSamples: Int = 0, producer: Bool = false, pressureOnly: Bool = true,
                                 nowMs: Int = 30_000) -> AutoLinkPressureVerdict? {
        autoLinkPressureVerdict(current: current, eligible: ladder, transfer: transfer, transferCurrent: true,
            sessionId: "s", candidateId: current.id, mildSamples: mildSamples, producerPressure: producer,
            runwaySeconds: runway, playbackRate: 1, rejected: [], pressureOnly: pressureOnly, nowMs: nowMs)
    }

    // MARK: Fix 1 — declared catalog costs stand until a measured output replaces them

    func testDeclaredCatalogCostsStandUntilAMeasuredOutputReplacesThem() {
        let rung = candidate(720, peak: 7_500_000, average: 5_000_000)
        // No complete full-mux measurement: the declared VBV cap plus audio
        // is the rung's cost. The old catalog overwrote it with nil.
        let declared = autoCostedCatalog([rung], outputs: nil)
        XCTAssertEqual(declared.first?.peakBps, 7_500_000)
        XCTAssertEqual(declared.first?.averageBps, 5_000_000)
        XCTAssertEqual(autoCostedCatalog([rung], outputs: []).first?.peakBps, 7_500_000)
        // A measured output is the exact cost and replaces both figures.
        let exact = autoCostedCatalog([rung], outputs: [measured(rung, average: 3_900_000, peak: 5_100_000)])
        XCTAssertEqual(exact.first?.peakBps, 5_100_000)
        XCTAssertEqual(exact.first?.averageBps, 3_900_000)
        // Two conflicting proofs are no proof; the declared cost stands.
        let conflicting = [measured(rung, average: 1, peak: 2), measured(rung, average: 3, peak: 4)]
        XCTAssertEqual(autoCostedCatalog([rung], outputs: conflicting).first?.peakBps, 7_500_000)
        // An original keeps its declared source rate and no peak.
        let costed = autoCostedCatalog([original], outputs: nil).first
        XCTAssertNil(costed?.peakBps)
        XCTAssertEqual(costed?.averageBps, 28_814_703)
    }

    func testOneCostHelperCostsEveryRungAndNothingElse() {
        // The one figure every path weighs by: a measured or declared peak,
        // an original's declared source rate, nothing for a rung the server
        // declared no rate for.
        XCTAssertEqual(autoDeclaredCostBps(candidate(720, peak: 7_500_000, average: 5_000_000)), 7_500_000)
        XCTAssertEqual(autoDeclaredCostBps(original), 28_814_703)
        XCTAssertNil(autoDeclaredCostBps(candidate(720, peak: nil, average: 5_000_000)),
                     "an encode rung's nominal target is not a link cost")
        XCTAssertNil(autoDeclaredCostBps(candidate(1_080, route: "remux", peak: nil, average: nil)))
        XCTAssertNil(autoDeclaredCostBps(candidate(720, peak: 0, average: 0)))
    }

    func testAnUnmeasuredEncodeRungIsCostedByTheServersSustainedFigureNotItsNominalTarget() {
        // The catalog's `peak_bps` for an encode rung is `vbv_maxrate_bps`
        // plus the soundtrack — the figure the continuous family publishes
        // as `sustained_bps` and the web and Android clients cost a rung by.
        // Its `average_bps` is the encoder's nominal target below that, and
        // costing by it would admit a rung the link cannot carry: at a
        // measured 6 Mb/s this 720p rung (7.5 Mb/s sustained, 5 Mb/s nominal)
        // must not fit.
        let rung = autoCostedCatalog([candidate(720, peak: 7_500_000, average: 5_000_000, recipe: 3)], outputs: nil)[0]
        XCTAssertEqual(autoDeclaredCostBps(rung), 7_500_000)
        XCTAssertEqual(autoDownsideCostBps(rung, sample: nil, sessionId: "s", nowMs: 0), 7_500_000)
        XCTAssertEqual(autoRecoveryCandidate([original, rung, candidate(480, peak: 3_500_000, recipe: 4)], current: original,
                                             rejected: [], linkCeiling: 6_000_000, currentCost: 28_814_703)?.height, 480)
        XCTAssertNil(autoUpgradeCandidate([rung], link: 13_000_000, outputs: nil, neededWidth: 1_920, neededHeight: 1_080),
                     "13 Mb/s is 1.8× the nominal target but not 1.8× the sustained cost")
        XCTAssertEqual(autoUpgradeCandidate([rung], link: 13_500_000, outputs: nil, neededWidth: 1_920, neededHeight: 1_080)?.height, 720)
    }

    func testARemuxUnderLinkPressureNowHasACostedLowerRungToRecoverTo() {
        // The link measured 8.69 Mb/s in the 10 Mb/s stage.
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 8_690_000, currentCost: 28_814_703)?.height, 720)
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 5_000_000, currentCost: 28_814_703)?.height, 480)
    }

    // MARK: Fix 2 — an original is costed by its declared source rate, and pressure does not wait for the runway

    func testAnOriginalIsCostedByItsDeclaredSourceRateWithoutAFreshBody() {
        // No body at all, a stale body, a body of another session: the
        // declared rate is the cost every time. The old rule answered nil to
        // all three and left the incumbent uncosted between bodies.
        XCTAssertEqual(autoDownsideCostBps(original, sample: nil, sessionId: "s", nowMs: 0), 28_814_703)
        XCTAssertEqual(autoDownsideCostBps(original, sample: body(bodySeconds: 1), sessionId: "s", nowMs: 60_000), 28_814_703)
        XCTAssertEqual(autoDownsideCostBps(original, sample: body(bodySeconds: 1), sessionId: "other", nowMs: 500), 28_814_703)
        // A fresh body does not raise the declared rate: one object's wire
        // rate is a peak, the catalog's figure is the title's sustained cost.
        XCTAssertEqual(autoDownsideCostBps(original, sample: body(bodySeconds: 1, mediaSeconds: 1), sessionId: "s", nowMs: 500), 28_814_703)
        // Only a title the server declared no rate for is costed by a body,
        // and then only a fresh unpaced one of its own session.
        let undeclared = candidate(1_080, route: "remux", peak: nil, average: nil)
        XCTAssertEqual(autoDownsideCostBps(undeclared, sample: body(bodySeconds: 1, bytes: 1_000_000, mediaSeconds: 1),
                                           sessionId: "s", nowMs: 500), 8_000_000)
        XCTAssertNil(autoDownsideCostBps(undeclared, sample: body(bodySeconds: 1), sessionId: "s", nowMs: 60_000))
        XCTAssertNil(autoDownsideCostBps(undeclared, sample: body(bodySeconds: 1), sessionId: "other", nowMs: 500))
        XCTAssertNil(autoDownsideCostBps(undeclared, sample: nil, sessionId: "s", nowMs: 0))
        // An encode rung is costed by its peak alone.
        XCTAssertEqual(autoDownsideCostBps(candidate(720, peak: 7_500_000), sample: nil, sessionId: "s", nowMs: 0), 7_500_000)
        XCTAssertNil(autoDownsideCostBps(candidate(720, peak: nil), sample: body(bodySeconds: 1), sessionId: "s", nowMs: 500))
    }

    func testLinkPressureOnACostedOriginalDoesNotWaitForTheRunwayToDrain() throws {
        // The 10 Mb/s stage as the player saw it: a 40 MB body that took
        // 37 s (8.65 Mb/s) against a 28.8 Mb/s original, with a minute of
        // runway still loaded. A pressure-only evaluation — the one a
        // completed body triggers at arrival — must move, not wait for the
        // runway to reach ten seconds.
        let arrival = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 37, completedAt: 30_000, candidate: current.id), runway: 60))
        XCTAssertTrue(arrival.severe)
        XCTAssertTrue(arrival.pressure)
        XCTAssertEqual(arrival.chosen?.height, 720)
        XCTAssertEqual(arrival.downsideCost, 28_814_703)
        // The same evidence on the five-second tick decides the same.
        let tick = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 37, completedAt: 30_000, candidate: current.id), runway: 60, pressureOnly: false))
        XCTAssertEqual(tick.chosen?.height, 720)
        // With under four seconds of runway the rescue minimises acquisition
        // cost instead: the cheapest costed rung, not the largest that fits.
        let starved = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 37, completedAt: 30_000, candidate: current.id), runway: 3))
        XCTAssertEqual(starved.chosen?.height, 360)
        // Healthy headroom is not pressure, and a pressure-only evaluation
        // then has no verdict at all.
        XCTAssertNil(pressureVerdict(transfer: body(bodySeconds: 5, completedAt: 30_000, bytes: 40_000_000, candidate: current.id), runway: 60))
        let healthy = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 5, completedAt: 30_000, candidate: current.id), runway: 60, pressureOnly: false))
        XCTAssertFalse(healthy.pressure)
        XCTAssertNil(healthy.chosen)
        // Two mild bodies are pressure too, whatever the runway: 40 MB in
        // 13.3 s is 24 Mb/s, the 25 Mb/s stage against the 28.8 Mb/s title.
        let mild = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 13.3, completedAt: 30_000, candidate: current.id), runway: 60, mildSamples: 2))
        XCTAssertFalse(mild.severe)
        XCTAssertTrue(mild.mild && mild.pressure)
        XCTAssertEqual(mild.chosen?.height, 1_080, "24 Mb/s carries the 12 Mb/s encode of the same geometry")
        XCTAssertNil(pressureVerdict(transfer: body(bodySeconds: 13.3, completedAt: 30_000, candidate: current.id), runway: 60, mildSamples: 1))
    }

    // MARK: Fix 3 — a completed body is evidence for as long as it took to arrive

    func testACompletedBodyStaysLinkEvidenceForAsLongAsItTookToArrive() {
        XCTAssertEqual(autoCompletedTransferValidityMs(body(bodySeconds: 37)), 37_000)
        XCTAssertEqual(autoCompletedTransferValidityMs(body(bodySeconds: 0.5)), 10_000)
        XCTAssertEqual(autoCompletedTransferValidityMs(body(bodySeconds: 12), maximumAgeMs: 15_000), 15_000)
        // A 40 MB object that took 37 s to cross the link is 37 s of
        // evidence; the old ten-second expiry discarded it at ten.
        XCTAssertNotNil(autoCompletedTransferBps(body(bodySeconds: 37), nowMs: 30_000))
        XCTAssertNotNil(autoCompletedTransferBps(body(bodySeconds: 37), nowMs: 37_000))
        XCTAssertNil(autoCompletedTransferBps(body(bodySeconds: 37), nowMs: 37_001))
        // A short body still earns the ordinary ten seconds and no more.
        XCTAssertNotNil(autoCompletedTransferBps(body(bodySeconds: 0.5), nowMs: 10_000))
        XCTAssertNil(autoCompletedTransferBps(body(bodySeconds: 0.5), nowMs: 10_001))
    }

    func testTheIncumbentLinkReadsTheSameBodyInTheTickAndInTheStallPath() throws {
        let transfer = body(bodySeconds: 37, candidate: current.id)
        XCTAssertEqual(autoIncumbentLinkBps(transfer, sessionId: "s", candidateId: current.id, nowMs: 30_000),
                       Double(40_000_000) * 8 / 37)
        XCTAssertNil(autoIncumbentLinkBps(transfer, sessionId: "s", candidateId: current.id, nowMs: 37_001))
        // Bound to the installed session and candidate, an actual 200 with
        // a receipt; nothing else is the incumbent's link.
        XCTAssertNil(autoIncumbentLinkBps(transfer, sessionId: "other", candidateId: current.id, nowMs: 1_000))
        XCTAssertNil(autoIncumbentLinkBps(transfer, sessionId: "s", candidateId: "other", nowMs: 1_000))
        XCTAssertNil(autoIncumbentLinkBps(transfer, sessionId: nil, candidateId: current.id, nowMs: 1_000))
        XCTAssertNil(autoIncumbentLinkBps(body(bodySeconds: 37, receipt: nil, candidate: current.id), sessionId: "s", candidateId: current.id, nowMs: 1_000))
        // The tick, thirty seconds after a 37 s body: still the link.
        let tick = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 37, completedAt: 0, candidate: current.id), runway: 60, pressureOnly: false))
        XCTAssertEqual(tick.link, Double(40_000_000) * 8 / 37)
        XCTAssertEqual(tick.chosen?.height, 720)
        // The stall path, thirty seconds after the same body: a cause and a
        // rung, rather than reopening the delivery the link cannot carry.
        let stalled = try XCTUnwrap(autoStallRecoveryVerdict(current: current, candidates: ladder,
            transfer: body(bodySeconds: 37, completedAt: 0, candidate: current.id), transferCurrent: true, sessionId: "s", candidateId: current.id,
            mildSamples: 0, producerPressure: false, rejected: [], switchBudgetOpen: false, nowMs: 30_000))
        XCTAssertTrue(stalled.severe)
        XCTAssertEqual(stalled.next?.height, 720)
        // Forty seconds on, that body is spent and the stall has no cause.
        XCTAssertNil(autoStallRecoveryVerdict(current: current, candidates: ladder,
            transfer: body(bodySeconds: 37, completedAt: 0, candidate: current.id), transferCurrent: true, sessionId: "s", candidateId: current.id,
            mildSamples: 0, producerPressure: false, rejected: [], switchBudgetOpen: true, nowMs: 40_000))
        // A body that is not the incumbent's is no link, in either path.
        XCTAssertNil(autoLinkPressureVerdict(current: current, eligible: ladder, transfer: body(bodySeconds: 37, completedAt: 0, candidate: current.id),
            transferCurrent: false, sessionId: "s", candidateId: current.id, mildSamples: 0, producerPressure: false,
            runwaySeconds: 60, playbackRate: 1, rejected: [], pressureOnly: true, nowMs: 30_000))
    }

    // MARK: A step-down the prepared path could not deliver

    private func refused(_ rung: QualityCandidate, cause: AutoRecoveryCause = .link, severe: Bool = true) -> AutoRefusedStepDown {
        AutoRefusedStepDown(session: "s", attachment: ObjectIdentifier(self), incumbentCandidate: current.id,
                            candidate: rung, cause: cause, severe: severe, askedAtMs: 1_000, viewerEpoch: 1)
    }

    private func action(_ refused: AutoRefusedStepDown, verdict: AutoLinkPressureVerdict?, runway: Double?,
                        rate: Double = 1, producer: Bool = false, rejected: Set<String> = [],
                        budget: Bool = true, needsFreshLink: Bool = false) -> AutoRefusedStepDownAction {
        autoRefusedStepDownAction(refused, current: current, candidates: ladder, verdict: verdict,
            producerPressure: producer, runwaySeconds: runway, playbackRate: rate, rejected: rejected,
            switchBudgetOpen: budget, needsFreshLink: needsFreshLink)
    }

    /// A seek out of a full buffer empties it, and the full buffer hid any
    /// recovery of the link: expired evidence alone must not interrupt.
    func testAfterASeekOnlyAFreshDeficitReopens() throws {
        XCTAssertEqual(action(refused(ladder[2]), verdict: nil, runway: 2, needsFreshLink: true), .keepPlaying)
        let deficit = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 37, candidate: current.id), runway: 2))
        guard case .reopen = action(refused(ladder[2]), verdict: deficit, runway: 2, needsFreshLink: true) else {
            return XCTFail("a fresh deficit still steps down")
        }
        // The producer's own evidence is always fresh.
        XCTAssertEqual(action(refused(ladder[2], cause: .encode), verdict: nil, runway: 2, producer: true, needsFreshLink: true),
                       .reopen(ladder[2]))
    }

    /// Gran Turismo, 2026-12-27: the server refused the prepared step-down,
    /// the client kept a 71 Mb/s copy on a 21 Mb/s link, stalled 12.5 s and
    /// reopened the same copy.
    func testARefusedStepDownReopensTheLowerRungBeforeTheBufferRunsOut() {
        let spent = pressureVerdict(transfer: body(bodySeconds: 37, candidate: current.id), runway: 8,
                                    pressureOnly: false, nowMs: 40_000)
        XCTAssertNil(spent?.link)
        XCTAssertEqual(action(refused(ladder[2]), verdict: spent, runway: 8), .reopen(ladder[2]))
        XCTAssertEqual(action(refused(ladder[2]), verdict: nil, runway: 0), .reopen(ladder[2]))
        // The buffer a prepared switch needs is still there.
        XCTAssertEqual(action(refused(ladder[2]), verdict: spent, runway: 10), .keepPlaying)
        XCTAssertEqual(action(refused(ladder[2]), verdict: spent, runway: nil), .keepPlaying)
        // Ten seconds of film last five at double speed.
        XCTAssertEqual(action(refused(ladder[2]), verdict: spent, runway: 15, rate: 2), .reopen(ladder[2]))
    }

    func testAFreshMeasurementPicksTheRungAgainAndAFittingOneEndsTheNeed() {
        // 40 MB in 37 s is 8.6 Mb/s: the 7.5 Mb/s rung fits, whatever lower
        // rung the last ask had come down to.
        let slow = pressureVerdict(transfer: body(bodySeconds: 37, candidate: current.id), runway: 8, pressureOnly: false)
        XCTAssertEqual(action(refused(ladder[4]), verdict: slow, runway: 8), .reopen(ladder[2]))
        let fast = pressureVerdict(transfer: body(bodySeconds: 5, candidate: current.id), runway: 8,
                                   pressureOnly: false, nowMs: 1_000)
        XCTAssertEqual(action(refused(ladder[2]), verdict: fast, runway: 8), .recovered)
    }

    func testARefusedStepDownKeepsTheSwitchBudgetAndTheRejectedDecoders() {
        XCTAssertEqual(action(refused(ladder[2], severe: false), verdict: nil, runway: 5, budget: false), .keepPlaying)
        XCTAssertEqual(action(refused(ladder[2], severe: true), verdict: nil, runway: 5, budget: false), .reopen(ladder[2]))
        XCTAssertEqual(action(refused(ladder[2]), verdict: nil, runway: 5, rejected: [ladder[2].id]), .keepPlaying)
        // A producer that caught up needs no lower rung.
        XCTAssertEqual(action(refused(ladder[2], cause: .encode, severe: false), verdict: nil, runway: 5), .keepPlaying)
        XCTAssertEqual(action(refused(ladder[2], cause: .encode, severe: false), verdict: nil, runway: 5, producer: true),
                       .reopen(ladder[2]))
    }

    /// Not to the viewer's last press: a pause or a seek changes nothing the
    /// link must carry, and the refused rung stays blocked through both.
    func testARefusedStepDownBelongsToTheExactStreamThatAsked() {
        let kept = refused(ladder[2])
        let other = NSObject()
        func isCurrent(session: String? = "s", attachment: ObjectIdentifier? = nil, candidate: String? = nil,
                       now: Int = 2_000) -> Bool {
            kept.isCurrent(session: session, attachment: attachment ?? ObjectIdentifier(self),
                           candidate: candidate ?? current.id, nowMs: now)
        }
        XCTAssertTrue(isCurrent())
        XCTAssertFalse(isCurrent(session: "other"))
        XCTAssertFalse(isCurrent(attachment: ObjectIdentifier(other)))
        XCTAssertFalse(isCurrent(candidate: ladder[1].id))
        XCTAssertFalse(isCurrent(now: 301_001))
        XCTAssertFalse(kept.viewerActed(since: 1))
        XCTAssertTrue(kept.viewerActed(since: 2))
    }

    /// A stall with film still loaded is not the step-down's: an unattributed
    /// presentation wait must not lower Auto.
    func testAStallWithFilmStillLoadedDoesNotSpendTheRefusedStepDown() {
        XCTAssertEqual(action(refused(ladder[2]), verdict: nil, runway: 40), .keepPlaying)
        XCTAssertEqual(action(refused(ladder[2]), verdict: nil, runway: 4.85), .reopen(ladder[2]))
    }

    func testOnlyARealDeficitIsWorthAnInterruption() throws {
        let severe = try XCTUnwrap(pressureVerdict(transfer: body(bodySeconds: 37, candidate: current.id), runway: 8))
        XCTAssertEqual(autoStepDownFallbackCause(severe, producerPressure: false), .link)
        let producer = try XCTUnwrap(pressureVerdict(transfer: nil, runway: 8, producer: true))
        XCTAssertEqual(autoStepDownFallbackCause(producer, producerPressure: true), .encode)
        // A 12 Mb/s rung on a 14 Mb/s link: inside the margin that asks for a
        // prepared switch, but the buffer still fills.
        let rung = ladder[1]
        let margin = try XCTUnwrap(autoLinkPressureVerdict(current: rung, eligible: ladder,
            transfer: body(bodySeconds: 10, bytes: 17_500_000, candidate: rung.id), transferCurrent: true,
            sessionId: "s", candidateId: rung.id, mildSamples: 2, producerPressure: false, runwaySeconds: 8,
            playbackRate: 1, rejected: [], pressureOnly: false, nowMs: 1_000))
        XCTAssertTrue(margin.pressure)
        XCTAssertNil(autoStepDownFallbackCause(margin, producerPressure: false))
    }

    func testAFailedVoluntaryUpgradeNeverReopensOnAnOlderAttemptsNeed() {
        let ask = refused(ladder[2])
        var ledger = AutoStepDownLedger()
        // The old ask left its attempt early; an upgrade begins and fails.
        ledger.began(ask)
        ledger.began(nil)
        XCTAssertNil(ledger.failed(voluntary: true, exposed: false) { _ in true })
        XCTAssertNil(ledger.refused)
        ledger.began(ask)
        XCTAssertNil(ledger.failed(voluntary: true, exposed: false) { _ in true })
        XCTAssertNil(ledger.refused)
        // An attempt that lost its owner withdraws only its own ask.
        ledger.began(ask)
        ledger.withdrew(refused(ladder[3]))
        XCTAssertEqual(ledger.ask, ask)
        ledger.withdrew(ask)
        XCTAssertNil(ledger.ask)
    }

    func testTheLedgerKeepsTheFirstCurrentRefusalUntilItIsActedOn() {
        let first = refused(ladder[2]), lower = refused(ladder[3])
        var ledger = AutoStepDownLedger()
        ledger.began(first)
        XCTAssertEqual(ledger.failed(voluntary: false, exposed: false) { _ in true }, first)
        XCTAssertNil(ledger.ask)
        ledger.began(lower)
        XCTAssertEqual(ledger.failed(voluntary: false, exposed: false) { _ in true }, lower)
        XCTAssertEqual(ledger.refused, first)
        // A presentation that is gone owes nothing, and its place is free.
        ledger.began(lower)
        XCTAssertEqual(ledger.failed(voluntary: false, exposed: false) { $0 == lower }, lower)
        XCTAssertEqual(ledger.refused, lower)
        ledger.settled()
        XCTAssertNil(ledger.refused)
        // A successor that reached the screen has its own fallback reopen.
        ledger.began(first)
        XCTAssertNil(ledger.failed(voluntary: false, exposed: true) { _ in true })
        XCTAssertNil(ledger.refused)
    }

    /// The decisions above only help if every way a forced step-down can end
    /// without a successor reaches them.
    func testEveryFailedStepDownIsKeptForTheTickAndForStallRecovery() throws {
        let source = try String(contentsOf: URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().appendingPathComponent("Sources/PlayerController.swift"), encoding: .utf8)
        func section(_ from: String, _ to: String) throws -> Substring {
            let start = try XCTUnwrap(source.range(of: from))
            let end = try XCTUnwrap(source.range(of: to, range: start.upperBound..<source.endIndex))
            return source[start.lowerBound..<end.lowerBound]
        }
        let tick = try section("private func tickDisplayAwareAuto(", "private func stepDownAsk(")
        // Urgent evidence runs the pressure-only tick, so the check may not
        // be fenced to the periodic one.
        let check = try XCTUnwrap(tick.range(of: "\n        if reopenForRefusedStepDown(current: current"))
        let asks = try XCTUnwrap(tick.range(of: "self.offerPreparedQualityChange()"))
        XCTAssertLessThan(check.lowerBound, asks.lowerBound)
        XCTAssertTrue(tick.contains("autoStepDown.began(ask)"))
        XCTAssertTrue(tick.contains("self.autoStepDown.withdrew(ask)"))
        XCTAssertTrue(try XCTUnwrap(tick.range(of: "if !offered {")
            .map { tick[$0.upperBound...] }).contains("self.keepRefusedStepDown()"))
        let boundary = try section("private func beginAutoBoundaryPreparation(", "private func withdrawAutoBoundary(")
        XCTAssertTrue(boundary.contains("autoStepDown.began(nil)"))
        let abandoned = try section("func notePreparedSuccessorAbandoned(", "if reason == .failed {\n            let itemError")
        XCTAssertTrue(abandoned.contains("if reason == .failed { keepRefusedStepDown() } else { autoStepDown.began(nil) }"))
        let stall = try section("private func selectRefusedStepDownForStall()", "private func stepDownAsk(")
        XCTAssertFalse(stall.contains("await "), "it runs behind the caller's fence, in the caller's turn")
        // Spent only where the reopen is certain: a recovery that stops, or an
        // offline reload, leaves it owed and the switch budget alone.
        XCTAssertEqual(source.components(separatedBy: "selectRefusedStepDownForStall()").count, 3)
        XCTAssertTrue(source.contains("            selectRefusedStepDownForStall()\n            await reopen("))
        XCTAssertTrue(stall.contains("stalled: true"), "a stall needs no fresh link")
        let choice = try section("private func resetAutoQualityBudgetForViewer(", "private func cancelAutoCostCatalogRefresh(")
        XCTAssertTrue(choice.contains("autoStepDown.reset()"), "a viewer's quality choice voids the need")
        let identity = try section("private func isCurrentStepDown(", "private func keepRefusedStepDown(")
        XCTAssertFalse(identity.contains("viewerActionEpoch"), "a pause or a seek must not discard the need")
        XCTAssertTrue(stall.contains("adoptRefusedStepDown(next)"))
        XCTAssertFalse(stall.contains("runwaySeconds:"), "the stall is decided on the real buffer")
        let adopt = try section("private func adoptRefusedStepDown(", "func playbackControlPlayerChanged()")
        XCTAssertTrue(adopt.contains("autoSwitchTimes.append(now)"))
        // The reopen changes nothing until its own guard has passed: an
        // interrupted hop must leave the step-down owed.
        let reopen = try section("private func reopenForRefusedStepDown(", "private func adoptRefusedStepDown(")
        let guarded = try XCTUnwrap(reopen.range(of: "self.preparedPlayer == nil else { return }"))
        XCTAssertFalse(reopen[..<guarded.lowerBound].contains("adoptRefusedStepDown("))
        for change in ["recipeRevision.change()", "autoDesiredCandidate =", "autoLastSwitchMs =", "autoSwitchTimes.append"] {
            XCTAssertFalse(reopen[..<guarded.lowerBound].contains(change), change)
        }
        XCTAssertTrue(reopen[guarded.upperBound...].contains("self.adoptRefusedStepDown(next)"))
    }

    func testTwoMildBodiesStayUrgentForAsLongAsTheLastOneTookToArrive() {
        let item = NSObject()
        let owner = AutoTransferPressureOwner(item: ObjectIdentifier(item), attempt: "attempt", viewerEpoch: 1,
                                              session: "s", candidate: "c", origin: "https://node")
        var evidence = AutoTransferPressureEvidence(); evidence.bind(owner)
        func mild(_ receipt: Int, completed: Int) -> PlayerController.AutoCompletedTransfer {
            body(bodySeconds: 13, completedAt: completed,
                 receipt: String(format: "00000000-0000-0000-0000-%012d", receipt))
        }
        // 40 MB in 13 s is 24.6 Mb/s against a 28.8 Mb/s title: mild twice.
        let first = evidence.observe(mild(1, completed: 1_000), owner: owner, canonicalOrigin: "https://node",
                                     downsideCost: 28_814_703, knownPeak: false, nowMs: 1_000)
        XCTAssertEqual(first?.urgent, false)
        let second = evidence.observe(mild(2, completed: 7_000), owner: owner, canonicalOrigin: "https://node",
                                      downsideCost: 28_814_703, knownPeak: false, nowMs: 7_000)
        XCTAssertEqual(second?.urgent, true)
        // Twelve seconds on, the second body is still the link's evidence;
        // the old ten-second window had already forgotten both.
        XCTAssertEqual(evidence.mildSamples(nowMs: 19_000), 2)
        XCTAssertEqual(evidence.mildSamples(nowMs: 20_000), 2)
        XCTAssertEqual(evidence.mildSamples(nowMs: 20_001), 0)
    }

    // MARK: F1 — Auto cannot climb back into a declared original the link cannot carry

    func testAutoDoesNotClimbBackIntoADeclaredOriginalWithoutHeadroom() {
        let encode720 = ladder[2]
        let others = ladder.filter { $0.id != encode720.id }
        // Playing 720p after fleeing the original: at 25 Mb/s the 28.8 Mb/s
        // original is nowhere near its 1.8× headroom and is not fitting.
        // The old upgrade admitted any unmeasured original on `link > 0`
        // and the display picker took the first non-encode rung.
        XCTAssertNil(autoUpgradeCandidate(others, link: 25_000_000, outputs: nil, neededWidth: 1_920, neededHeight: 1_080)
            .flatMap { $0.route == "remux" ? $0 : nil })
        XCTAssertEqual(autoUpgradeCandidate(others, link: 25_000_000, outputs: nil, neededWidth: 1_920, neededHeight: 1_080)?.height,
                       1_080, "the 12 Mb/s 1080p encode fits 25 Mb/s with headroom")
        XCTAssertEqual(autoUpgradeCandidate(others, link: 51_866_466, outputs: nil, neededWidth: 1_920, neededHeight: 1_080)?.route,
                       "remux", "1.8× the declared source rate reaches the original again")
        XCTAssertNil(autoUpgradeCandidate(others, link: 51_866_464, outputs: nil, neededWidth: 1_920, neededHeight: 1_080)
            .flatMap { $0.route == "remux" ? $0 : nil })
        // The viewer-boundary re-plan applies the same headroom to the same
        // original, where it used to take the unmeasured trial.
        XCTAssertNil(autoBoundaryOriginalCandidate(ladder, current: encode720, link: 25_000_000, outputs: nil,
                                                   rejected: [], blockedUntil: [:], nowMs: 0))
        XCTAssertEqual(autoBoundaryOriginalCandidate(ladder, current: encode720, link: 52_000_000, outputs: nil,
                                                     rejected: [], blockedUntil: [:], nowMs: 0)?.route, "remux")
        // Only an original the server declared no rate for is still tried
        // on the strength of a body, in both paths.
        let undeclared = candidate(2_160, route: "remux", peak: nil, average: nil, recipe: 9)
        XCTAssertTrue(autoUnknownOriginalTrial(undeclared, outputs: nil))
        XCTAssertFalse(autoUnknownOriginalTrial(original, outputs: nil))
        XCTAssertEqual(autoUpgradeCandidate([encode720, undeclared], link: 9_000_000, outputs: nil,
                                            neededWidth: 1_920, neededHeight: 1_080)?.height, 2_160)
        XCTAssertEqual(autoBoundaryOriginalCandidate([encode720, undeclared], current: encode720, link: 9_000_000,
                                                     outputs: nil, rejected: [], blockedUntil: [:], nowMs: 0)?.height, 2_160)
        XCTAssertNil(autoUpgradeCandidate([encode720, undeclared], link: nil, outputs: nil, neededWidth: 1_920, neededHeight: 1_080))
    }

    // MARK: F4 — the equal-area encode rung is a lower rung from an original

    func testAnOriginalMayRecoverToTheCheaperEncodeOfItsOwnGeometry() {
        // At 25 Mb/s the 12 Mb/s 1080p encode fits and keeps the picture;
        // the old lower-rung filter only ever looked below 1080p.
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 25_000_000, currentCost: 28_814_703)?.route, "encode")
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 25_000_000, currentCost: 28_814_703)?.height, 1_080)
        // Only when it is costed below the incumbent, and only for a link
        // cause: an unknown incumbent cost or a decode recovery looks below.
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 25_000_000, currentCost: nil)?.height, 720)
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 25_000_000, currentCost: 11_000_000)?.height, 720)
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [], decoderRecovery: true)?.height, 720)
        // An encode incumbent never trades for another encode of its size.
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: ladder[1], rejected: [],
                                             linkCeiling: 25_000_000, currentCost: 12_000_000)?.height, 720)
        // And the equal-area encode is not a lower rung the ceiling can
        // overlook: at 8.69 Mb/s it is 720p, as before.
        XCTAssertEqual(autoRecoveryCandidate(ladder, current: current, rejected: [],
                                             linkCeiling: 8_690_000, currentCost: 28_814_703)?.height, 720)
    }

    // MARK: Fix 4 — a stationary film clock is sampled as not presenting

    func testThePresenterClockSamplesOnlyOnceTheObserverHasBeenSilentForAnInterval() {
        XCTAssertTrue(PlayerController.surfaceClockSamplesPresentation(lastSampleAtMs: nil, nowMs: 0))
        XCTAssertFalse(PlayerController.surfaceClockSamplesPresentation(lastSampleAtMs: 10_000, nowMs: 10_499))
        XCTAssertTrue(PlayerController.surfaceClockSamplesPresentation(lastSampleAtMs: 10_000, nowMs: 10_500))
        XCTAssertTrue(PlayerController.surfaceClockSamplesPresentation(lastSampleAtMs: 10_000, nowMs: 22_000))
    }

    @MainActor
    func testThePresenterClockRecordsAStoppedFilmClockAsNotPresenting() {
        // The observer's last sample, over a clock that still moved: the
        // model says presenting. Then the clock stops and the observer goes
        // quiet. The presenter's clock, one interval later, must take the
        // sample the observer no longer can and tell the model the picture
        // stopped — or every wait raised after it is retired in the same
        // step by that stale sample, which is what shipped.
        let controller = PlayerController()
        controller.attachSurfaceForTesting(AVPlayerItem(url: URL(fileURLWithPath: "/nonexistent/title.m3u8")), generation: 1)
        controller.player.rate = 1
        let picture = LocalVideoEvidence(bindingMatches: true, targetVisible: true, readyForDisplay: true)
        controller.localVideoEvidenceForTesting = { _, _ in picture }
        controller.sampleObserverPresentationForTesting(positionMs: 0, atMs: 1_000, evidence: picture)
        XCTAssertTrue(controller.surface.presenting, "a moving clock with a picture at rate 1 is presenting")
        // Within an interval of the observer's sample the clock adds nothing.
        controller.surfaceClockTick(nowMs: 1_400)
        XCTAssertTrue(controller.surface.presenting)
        XCTAssertEqual(controller.surfaceLastSampleAtMsForTesting, 1_000)
        // One interval of silence: the clock samples the stationary
        // position, and the model learns the picture is not presenting.
        controller.surfaceClockTick(nowMs: 1_500)
        XCTAssertFalse(controller.surface.presenting, "a position that has not moved is not presentation")
        XCTAssertNotEqual(controller.surfaceLastSampleAtMsForTesting, 1_000, "the clock's sample is the sampler's sample")
    }

    func testAWaitRaisedOverAStationaryClockIsKeptAndOneOverAStaleSampleIsNot() {
        // The model half, for the record: a wait raised against a presenting
        // sample is retired in the same step; once the stopped clock has been
        // sampled, the same raise stands.
        var model = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        _ = model.apply(.attach(1), now: origin)
        _ = model.apply(.presenting(true, attached: 1), now: origin.advanced(by: .milliseconds(500)))
        let retired = model.apply(
            PlaybackSurfaceModel.raise(source: "media_waiting", context: .attached, attached: 1,
                                       playerStopped: false, title: "Buffering…", detail: nil),
            now: origin.advanced(by: .milliseconds(1_000)))
        XCTAssertTrue(retired.contains { $0.event == .cleared && $0.source == "media_waiting" })
        XCTAssertFalse(model.faults.contains { $0.source == "media_waiting" })
        _ = model.apply(.presenting(false, attached: 1), now: origin.advanced(by: .milliseconds(1_500)))
        let kept = model.apply(
            PlaybackSurfaceModel.raise(source: "media_waiting", context: .attached, attached: 1,
                                       playerStopped: false, title: "Buffering…", detail: nil),
            now: origin.advanced(by: .milliseconds(1_500)))
        XCTAssertFalse(kept.contains { $0.event == .cleared })
        XCTAssertTrue(model.faults.contains { $0.source == "media_waiting" })
    }
}

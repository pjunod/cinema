import XCTest
@testable import plurx

final class PictureLagTests: XCTestCase {
    private final class Item {}
    private let item = Item()

    private func attached() -> PictureLagMonitor {
        var monitor = PictureLagMonitor()
        monitor.attach(ObjectIdentifier(item))
        return monitor
    }

    private func feed(_ monitor: inout PictureLagMonitor, _ lags: [Int?], from start: Int = 0) -> [PictureLagMonitor.Report] {
        lags.enumerated().compactMap { index, lag in
            monitor.observe(PictureLagSample(lagMs: lag), nowMs: start + index * 2_000)
        }
    }

    func testAPictureThatKeepsUpSaysNothingUntilItsSummary() {
        var monitor = attached()
        XCTAssertEqual(feed(&monitor, Array(repeating: 12, count: 900)), [])
        let summary = monitor.finish()
        XCTAssertEqual(summary?.phase, .summary)
        XCTAssertEqual(summary?.samples, 900)
        XCTAssertEqual(summary?.maxLagMs, 12)
        XCTAssertNil(monitor.finish(), "one summary for one item")
    }

    /// The lags measured on an iPhone Air playing 8K60 (run4-times).
    func testAnOverloadedDecoderIsReportedOnceItStaysBehind() {
        var monitor = attached()
        let reports = feed(&monitor, [222, 626, 1_057, 1_489, 1_884, 2_282, 2_696])
        XCTAssertEqual(reports.map(\.phase), [.behind])
        XCTAssertEqual(reports.first?.last.lagMs, 1_057)
        XCTAssertTrue(monitor.isBehind)
    }

    func testOneLateReadingIsNotAPictureRunningLate() {
        var monitor = attached()
        XCTAssertEqual(feed(&monitor, [10, 900, 10, 900, 10]), [])
        XCTAssertFalse(monitor.isBehind)
    }

    func testStayingBehindReportsOnceAMinuteAndCatchingUpEndsIt() {
        var monitor = attached()
        let reports = feed(&monitor, Array(repeating: 2_000, count: 62) + [400, 100, 100])
        XCTAssertEqual(reports.map(\.phase), [.behind, .still_behind, .still_behind, .caught_up])
        XCTAssertFalse(monitor.isBehind)
    }

    func testOneEarlyReadingDoesNotEndASpellAndAModerateLagDoes() {
        var monitor = attached()
        XCTAssertEqual(feed(&monitor, [900, 900, 100, 900]).map(\.phase), [.behind])
        XCTAssertTrue(monitor.isBehind)
        XCTAssertEqual(feed(&monitor, [400, 400], from: 8_000).map(\.phase), [.caught_up])
    }

    func testAPictureCrossingTheThresholdDoesNotFloodTheLog() {
        var monitor = attached()
        let crossing = (0..<300).map { $0 % 4 < 2 ? 900 : 100 }
        // 75 spells in ten minutes: at most one logged pair a minute.
        let reports = feed(&monitor, crossing)
        XCTAssertLessThanOrEqual(reports.filter { $0.phase == .behind }.count, 10)
        XCTAssertGreaterThan(reports.count, 0)
        XCTAssertEqual(reports.filter { $0.phase == .behind }.count, reports.filter { $0.phase == .caught_up }.count)
        XCTAssertEqual(monitor.finish()?.spells, 75)
    }

    func testLagIsRealTimeAtAnySpeed() {
        XCTAssertEqual(PictureLagSample.lagMs(clockSeconds: 10.6, shownSeconds: 10, rate: 2), 300)
        XCTAssertEqual(PictureLagSample.lagMs(clockSeconds: 10.45, shownSeconds: 10, rate: 0.5), 900)
        XCTAssertNil(PictureLagSample.lagMs(clockSeconds: .nan, shownSeconds: 10, rate: 1))
        XCTAssertNil(PictureLagSample.lagMs(clockSeconds: 10, shownSeconds: 9, rate: 0))
    }

    func testAnOutputWithNoFrameIsUnreadAndNeverZeroLag() {
        var monitor = attached()
        XCTAssertEqual(feed(&monitor, Array(repeating: nil, count: 6)), [])
        let summary = monitor.finish()
        XCTAssertEqual(summary?.unread, 6)
        XCTAssertNil(summary?.maxLagMs)
        XCTAssertTrue(summary?.detail.contains("max_lag_ms=none") == true)
    }

    func testAReadingWaitsForPlaybackToSettleThenKeepsItsCadence() {
        var monitor = attached()
        XCTAssertFalse(monitor.isDue(nowMs: 0, eligible: true))
        XCTAssertFalse(monitor.isDue(nowMs: 3_999, eligible: true))
        XCTAssertTrue(monitor.isDue(nowMs: 4_000, eligible: true))
        _ = monitor.observe(PictureLagSample(lagMs: 0), nowMs: 4_000)
        XCTAssertFalse(monitor.isDue(nowMs: 5_000, eligible: true))
        XCTAssertTrue(monitor.isDue(nowMs: 6_000, eligible: true))
        XCTAssertFalse(monitor.isDue(nowMs: 6_500, eligible: false), "a seek owns the output")
        XCTAssertFalse(monitor.isDue(nowMs: 9_000, eligible: true))
        XCTAssertTrue(monitor.isDue(nowMs: 13_000, eligible: true))
    }

    func testLateReadingsOnEitherSideOfASeekAreNotConsecutive() {
        var monitor = attached()
        XCTAssertNil(monitor.observe(PictureLagSample(lagMs: 900), nowMs: 0))
        _ = monitor.isDue(nowMs: 500, eligible: false)
        XCTAssertNil(monitor.observe(PictureLagSample(lagMs: 900), nowMs: 9_000))
    }

    func testAnotherItemStartsOver() {
        var monitor = attached()
        _ = feed(&monitor, [2_000, 2_000])
        let next = Item()
        XCTAssertFalse(monitor.follows(ObjectIdentifier(next)))
        monitor.attach(ObjectIdentifier(next))
        XCTAssertFalse(monitor.isBehind)
        XCTAssertNil(monitor.finish(), "nothing was read from the new item")
    }

    func testTheLogLineFitsAndCarriesNoTitle() throws {
        let sample = PictureLagSample(lagMs: 604_800_000, framesPerSecond: 119.88, expectedFramesPerSecond: 119.88,
                                      droppedFrames: 1_000_000, rate: 1.25)
        let report = PictureLagMonitor.Report(phase: .still_behind, last: sample, maxLagMs: 604_800_000,
                                              samples: 100_000, unread: 100_000, spells: 1_000)
        XCTAssertLessThanOrEqual(report.detail.count, 200)
        let log = ApplePictureLagLog(report, context: PictureLagContext(method: "direct", fileId: 7, vcodec: "hevc",
            encoder: nil, sessionId: "s", attempt: "a"))
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(log)) as? [String: Any])
        XCTAssertEqual(json["event"] as? String, "picture_lag")
        XCTAssertEqual(json["reason"] as? String, "still_behind")
        XCTAssertEqual(json["file_id"] as? Int, 7)
        XCTAssertNil(json["title"])
        XCTAssertEqual(json["message"] as? String, "Picture behind the playback clock")
        var healthy = attached()
        _ = feed(&healthy, Array(repeating: 0, count: 5))
        let summary = ApplePictureLagLog(try XCTUnwrap(healthy.finish()), context: PictureLagContext(method: "direct",
            fileId: 7, vcodec: nil, encoder: nil, sessionId: nil, attempt: "a"))
        XCTAssertEqual(summary.message, "Picture lag summary")
    }
}

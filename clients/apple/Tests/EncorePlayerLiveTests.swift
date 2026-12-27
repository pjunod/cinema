import XCTest
@testable import plurx

/// The rules behind Encore's Live TV and player, apart from their drawing.
@MainActor
final class EncorePlayerLiveTests: XCTestCase {
    private func more(_ change: (inout EncorePlayerMore.State) -> Void = { _ in }) -> [RemoteChoice] {
        var state = EncorePlayerMore.State(hasNext: true, autoplay: true, keepsCopy: true, copyFailed: false, pictureInPicture: nil)
        change(&state)
        return EncorePlayerMore.choices(state) { _ in }
    }

    func testMoreOpensOnWhatHappensAtTheEndOfAnEpisode() {
        XCTAssertEqual(more().filter(\.selected).map(\.id), ["next-play"])
        XCTAssertEqual(more { $0.autoplay = false }.filter(\.selected).map(\.id), ["next-stop"])
        XCTAssertFalse(more { $0.hasNext = false }.contains { $0.id.hasPrefix("next-") }, "A film has nothing after it")
    }

    func testMoreHoldsOnlyWhatTheControlsDoNotName() {
        XCTAssertTrue(more().contains { $0.id == "info" })
        let touch = more { $0.infoOutside = true; $0.quality = "1080p"; $0.returnsToChannel = true }
        XCTAssertFalse(touch.contains { $0.id == "info" })
        XCTAssertEqual(touch.first { $0.id == "quality" }?.value, "1080p")
        XCTAssertTrue(touch.contains { $0.id == "channel" })
        XCTAssertFalse(more().contains { $0.id == "quality" || $0.id == "channel" })
    }

    func testAHeadingIsDrawnOncePerSection() {
        let choices = more()
        let headings = choices.compactMap { RemoteChoice.heading(before: $0, in: choices) }
        XCTAssertEqual(headings, ["When this episode ends", "This playback", "Help"])
        XCTAssertEqual(choices.filter { RemoteChoice.endsSection($0, in: choices) }.count, headings.count)
    }

    func testAnEpisodeLeadsWithItsShow() {
        let episode = EncorePlayerText.heading(title: "The Crossing", subtitle: "Harbor Lights  ·  S2 E4")
        XCTAssertEqual(episode.title, "Harbor Lights")
        XCTAssertEqual(episode.line, "S2 · E4 · The Crossing")
        let film = EncorePlayerText.heading(title: "Night Ferry", subtitle: "2019")
        XCTAssertEqual(film.title, "Night Ferry")
        XCTAssertEqual(film.line, "2019")
        XCTAssertNil(EncorePlayerText.heading(title: "Night Ferry", subtitle: " ").line)
    }

    func testTheTimeLeftIsInWholeMinutes() {
        XCTAssertTrue(EncorePlayerText.remaining(positionMs: 28 * 60_000, durationMs: 52 * 60_000).hasSuffix("24 min left"))
        XCTAssertTrue(EncorePlayerText.remaining(positionMs: 51 * 60_000 + 30_000, durationMs: 52 * 60_000).hasSuffix("under 1 min left"))
    }

    func testRecordingsAndChannelsLeaveForTheViewTheyWereOpenedFrom() {
        XCTAssertNil(EncoreLiveViews.back(from: .list, openedFrom: nil))
        XCTAssertNil(EncoreLiveViews.back(from: .guide, openedFrom: .list))
        XCTAssertEqual(EncoreLiveViews.back(from: .recordings, openedFrom: .guide), .guide)
        XCTAssertEqual(EncoreLiveViews.back(from: .channels, openedFrom: nil), .list)
    }

    #if os(tvOS)
    func testASmallerPictureGivesItsWidthToTheList() {
        let widths = [LiveTvPictureSize.small, .medium, .large].map { EncoreLiveMetrics.pictureWidth($0, contentWidth: 1760) }
        XCTAssertEqual(widths, widths.sorted())
        XCTAssertEqual(widths.last, 940)
    }
    #else
    func testTheTabletListKeepsItsDrawnWidthBesideALargePicture() {
        XCTAssertEqual(EncoreLiveTouchMetrics.pictureWidth(.large, contentWidth: 1130, guide: false), 746)
        for guide in [false, true] {
            let widths = [LiveTvPictureSize.small, .medium, .large].map { EncoreLiveTouchMetrics.pictureWidth($0, contentWidth: 1130, guide: guide) }
            XCTAssertEqual(widths, widths.sorted())
        }
    }

    func testAStationWithoutALogoIsItsInitials() {
        XCTAssertEqual(EncoreLiveInitials.text("Harbor One"), "HO")
        XCTAssertEqual(EncoreLiveInitials.text("KQED"), "KQ")
        XCTAssertEqual(EncoreLiveInitials.text(""), "")
    }
    #endif
}

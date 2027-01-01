import AVFoundation
import SwiftUI
import XCTest
@testable import plurx

@MainActor
final class EncorePlayerLayoutTests: XCTestCase {
    func testEndScreenPrefersSeriesLandscapeArtAndKeepsMissingEpisodeIdentifiable() {
        let show = Item(id: 1, kind: "show", title: "Show", poster: "poster", backdrop: "landscape")
        let after = UpNextTarget.After(itemId: 2, showId: show.id, episode: .init(season: 2, episode: 3), show: show)
        var target = UpNextTarget(item: .init(id: 3, kind: "episode", title: "Next", backdrop: "still",
                                              seasonNumber: 2, episodeNumber: 4),
                                  showId: show.id, context: nil, playable: false, after: after)
        XCTAssertEqual(target.artworkPath, "landscape")
        XCTAssertEqual(target.encoreHeading.show, "Show")
        XCTAssertEqual(target.encoreHeading.episode, "Season 2 · Episode 4")
        XCTAssertEqual(target.encoreHeading.title, "Next")
        target.after = nil
        XCTAssertEqual(target.artworkPath, "still")

        let missing = UpNextTarget(item: .init(id: -1, kind: "episode", title: "", seasonNumber: 2, episodeNumber: 4),
                                   showId: 1, context: nil, playable: false, missing: true)
        XCTAssertNil(missing.artworkPath)
        XCTAssertNil(missing.encoreHeading.episode)
        XCTAssertEqual(missing.encoreHeading.title, "Season 2 · Episode 4")
    }

    func testCancelReturnsToExistingSeriesOrReplacesTheEpisodeInItsOriginalTab() {
        let navigation = RemoteNavigationCoordinator()
        navigation.selectedTab = .search
        navigation.paths[.search] = [.item(12)]
        navigation.returnToSeries(2, replacing: 12)
        XCTAssertEqual(navigation.paths[.search], [.item(2)])
        navigation.paths[.search] = [.item(2), .item(11), .item(12)]
        navigation.returnToSeries(2, replacing: 12)
        XCTAssertEqual(navigation.paths[.search], [.item(2)])
        navigation.returnToSeries(2, replacing: 13)
        XCTAssertEqual(navigation.paths[.search], [.item(2)])
        navigation.selectedTab = .home
        navigation.returnToSeries(2)
        XCTAssertEqual(navigation.paths[.home], [.item(2)])
    }

    func testControlsUseLetterboxBeforeMovingNativeOrBitmapCaptions() {
        let video = CGRect(x: 0, y: 100, width: 960, height: 400)
        let spare = CaptionClearance.aboveControls(video, bottom: 510)
        XCTAssertEqual(spare, video)
        XCTAssertTrue(CaptionClearance.textStyleRules(visibleFraction: 1).isEmpty)
        let covered = CaptionClearance.aboveControls(video, bottom: 460)
        XCTAssertEqual(covered.height, 360)
        let bitmap = CaptionClearance.bitmapFrame(videoRect: video, region: covered)
        XCTAssertEqual(bitmap.midX, video.midX)
        XCTAssertEqual(bitmap.maxY, 460)
        XCTAssertEqual(bitmap.width / bitmap.height, video.width / video.height, accuracy: 0.0001)
        XCTAssertEqual(CaptionClearance.textStyleRules(visibleFraction: 1, visibleHeight: 0.9).count, 1)
        XCTAssertEqual(CaptionClearance.aboveControls(video, bottom: nil), video)
    }

    #if os(iOS)
    func testSubtitlePickerStaysAboveItsButtonAndCapsOnlyTheTrackViewport() {
        let anchor = CGRect(x: 40, y: 520, width: 103, height: 44)
        let bounds = CGSize(width: 810, height: 590)
        func frame(_ count: Int) -> CGRect {
            EncoreSubtitlePlacement.frame(anchor: anchor, bounds: bounds, rows: count, rowHeight: 44)
        }
        XCTAssertEqual(frame(30), frame(5))
        XCTAssertEqual(frame(2).height, frame(5).height - 3 * 44)
        XCTAssertEqual(frame(30).width, 312)
        XCTAssertEqual(frame(30).minX, anchor.minX)
        XCTAssertEqual(frame(30).maxY, anchor.minY - 12)
        let narrow = EncoreSubtitlePlacement.frame(anchor: .init(x: 70, y: 190, width: 80, height: 44),
                                                  bounds: .init(width: 300, height: 245), rows: 30, rowHeight: 44)
        XCTAssertGreaterThanOrEqual(narrow.minY, 0)
        XCTAssertLessThanOrEqual(narrow.maxX, 292)
        XCTAssertEqual(narrow.maxY, 178)
    }
    #endif
}

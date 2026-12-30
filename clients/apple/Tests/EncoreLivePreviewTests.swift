import XCTest
@testable import plurx

@MainActor
final class EncoreLivePreviewTests: XCTestCase {
    func testProgrammeArtworkUsesTheExistingStationsHTTPSOrigin() {
        let logo = "https://example.test/assets/station.png"
        let selected = "https://example.test/programme/123.jpg"
        XCTAssertEqual(LiveTvGuideReducer.programmeArtworkURL(selected, stationLogo: logo), selected)
        for candidate in ["http://example.test/art", "https://example.test:444/art",
                          "https://elsewhere.test/art", "https://name@example.test/art"] {
            XCTAssertNil(LiveTvGuideReducer.programmeArtworkURL(candidate, stationLogo: logo))
        }
        XCTAssertNil(LiveTvGuideReducer.programmeArtworkURL(selected, stationLogo: nil))
    }

    #if os(iOS)
    func testUpcomingPreviewSurvivesWatchingAnotherStationAndGuideRefresh() throws {
        let a = LiveTvChannel(id: "a", guideNumber: "2", guideName: "A", favorite: false, drm: false,
                              support: "supported", hd: true, videoCodec: nil, audioCodec: nil)
        let b = LiveTvChannel(id: "b", guideNumber: "5", guideName: "B", favorite: false, drm: false,
                              support: "supported", hd: true, videoCodec: nil, audioCodec: nil)
        let current = LiveTvProgramme(start: 0, end: 60, title: "On now")
        let future = LiveTvProgramme(start: 60, end: 120, title: "Later")
        let guide = LiveTvGuide(source: "guide", freshness: "fresh", ageSeconds: 0, fetchedAt: 0,
                                window: .init(start: 0, end: 120), refreshError: nil, matchedChannels: nil, lineupChannels: nil,
                                channels: [.init(id: "a", guideNumber: "2", affiliate: nil, imageUrl: nil, programmes: [current]),
                                           .init(id: "b", guideNumber: "5", affiliate: nil, imageUrl: nil, programmes: [current, future])])
        let selected = EncoreLiveSelection(channelId: b.id, start: future.start)
        let result = try XCTUnwrap(EncoreLiveSelection.resolve(selected, channels: [a, b], guide: guide, watching: a, now: 20))
        XCTAssertEqual(result.0.id, b.id)
        XCTAssertEqual(result.1, future)
        let filtered = try XCTUnwrap(EncoreLiveSelection.resolve(selected, channels: [a], guide: guide, watching: a, now: 20))
        XCTAssertEqual(filtered.0.id, a.id)
        XCTAssertEqual(filtered.1, current)
        XCTAssertNil(EncoreLiveSelection.resolve(selected, channels: [], guide: guide, watching: a, now: 20))
    }
    #endif
}

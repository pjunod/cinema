import XCTest
@testable import plurx

@MainActor
final class EncoreTitleFactsTests: XCTestCase {
    private let episode = Item(id: 1, kind: "episode", title: "The Crossing", year: 2024, seasonNumber: 2, episodeNumber: 4,
                               showTitle: "Harbor Lights", runtimeMs: 3_120_000, resolution: 2160,
                               watch: Watch(positionMs: 1_680_000, durationMs: 3_120_000, watched: false))

    func testAnEpisodeIsNamedByItsShowAndItsOwnLine() {
        XCTAssertEqual(EncoreTitleFacts.heading(episode), "Harbor Lights")
        XCTAssertEqual(EncoreTitleFacts.episodeLine(episode), "S2 · E4 · The Crossing")
        XCTAssertEqual(EncoreTitleFacts.metadata(episode, durationMs: 3_120_000), "2024 · 52 min")
        XCTAssertEqual(EncoreTitleFacts.timeLeft(episode), "24 min left")
        // Outside a show's own list, the title is the only name there is.
        var alone = episode; alone.showTitle = nil
        XCTAssertEqual(EncoreTitleFacts.heading(alone), "The Crossing")
        XCTAssertEqual(EncoreTitleFacts.episodeLine(alone), "S2 · E4")
    }

    func testAPosterSaysResolutionOnItsBadgeAndNeverInItsCaption() {
        let film = Item(id: 2, kind: "movie", title: "Salt Road", year: 2023, resolution: 2160)
        XCTAssertEqual(EncoreTitleFacts.posterBadge(film), "4K")
        XCTAssertEqual(EncoreTitleFacts.caption(film), "2023")
        XCTAssertEqual(EncoreTitleFacts.caption(episode), "S2 · E4")
        XCTAssertNil(EncoreTitleFacts.posterBadge(Item(id: 3, kind: "show", title: "No file")))
    }

    func testTimeLeftIsOnlyForATitlePartWayThrough() {
        var item = episode
        item.watch = Watch(positionMs: 0, durationMs: 3_120_000)
        XCTAssertNil(EncoreTitleFacts.timeLeft(item))
        item.watch = Watch(positionMs: 3_110_000, durationMs: 3_120_000)
        XCTAssertNil(EncoreTitleFacts.timeLeft(item))
    }

    func testStartOverIsTheSamePlaybackFromTheBeginning() throws {
        let file = MediaFile(id: 9, durationMs: 3_120_000)
        let detail = ItemDetail(item: episode, files: [file])
        let resume = try XCTUnwrap(TvHomeLayoutPolicy.playbackContext(detail))
        let again = try XCTUnwrap(TvHomeLayoutPolicy.playbackContext(detail, fromStart: true))
        XCTAssertEqual(resume.startMs, 1_680_000)
        XCTAssertEqual(again.startMs, 0)
        XCTAssertEqual([again.itemId, again.fileId, again.durationMs], [resume.itemId, resume.fileId, resume.durationMs])
    }
}

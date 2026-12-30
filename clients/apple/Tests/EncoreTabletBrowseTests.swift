#if os(iOS)
import XCTest
@testable import plurx

@MainActor
final class EncoreTabletBrowseTests: XCTestCase {
    private func movie(_ id: Int, _ title: String) -> Item {
        Item(id: id, kind: "movie", title: title)
    }

    func testHomeDeduplicatesTheFeatureFromEitherSourceAndScalesToShortWindows() throws {
        let titles = [movie(1, "Harbor"), movie(2, "Crossing")]
        for continuing in [true, false] {
            let feature = try XCTUnwrap(TvHomeLayoutPolicy.feature(
                layout: .theater, continueWatching: continuing ? titles : [], recentlyAdded: titles))
            XCTAssertEqual(EncorePadHome.withoutFeature(titles, feature: feature).map(\.id), [2])
        }
        XCTAssertEqual(EncorePadHome.withoutFeature(titles, feature: nil).map(\.id), [1, 2])
        XCTAssertEqual(EncorePadHome.topInset(height: 1024), 112)
        XCTAssertEqual(EncorePadHome.topInset(height: 780), 112, accuracy: 0.01)
        XCTAssertEqual(EncorePadHome.topInset(height: 480), 16)
    }

    func testRowsIndexesOnlyAvailableFilteredGroupsAndPreservesSortOrder() {
        let titles = [movie(1, "9 Days"), movie(2, "After Hours"), movie(3, "The Fall")]
        let letters = EncoreRowIndex.entries(LibraryGroups.make(titles, sort: .title), sort: .title)
        XCTAssertEqual(letters.count, 27)
        XCTAssertEqual(letters.filter(\.available).map(\.id), ["#", "A", "F"])
        let filtered = EncoreRowIndex.entries(LibraryGroups.make(Array(titles.suffix(1)), sort: .title), sort: .title)
        XCTAssertEqual(filtered.filter(\.available).map(\.id), ["F"])
        let years = [LibraryGroup(id: "year-2026", label: "2026", order: -2026, items: [titles[1]]),
                     LibraryGroup(id: "year-2020", label: "2020", order: -2020, items: [titles[2]])]
        let index = EncoreRowIndex.entries(years, sort: .year)
        XCTAssertEqual(index.map(\.label), ["2026", "2020"])
        XCTAssertEqual(index.map(\.id), years.map(\.id))
    }

    func testSeriesOpensOnThePlayTargetEvenWithEarlierUnwatchedEpisodes() {
        var episodes = (1...12).map { Item(id: $0, kind: "episode", title: "Episode \($0)") }
        XCTAssertEqual(EncoreEpisodes.firstVisible(in: episodes, target: 9), 8)
        XCTAssertEqual(EncoreEpisodes.firstVisible(in: episodes, target: 1), 0)
        XCTAssertEqual(EncoreEpisodes.firstVisible(in: episodes, target: 99), 0)
        episodes[8].watch = Watch(positionMs: 300_000, durationMs: 600_000, watched: true)
        XCTAssertEqual(EncoreEpisodes.firstVisible(in: episodes, target: nil), 8)
        XCTAssertEqual(EncoreEpisodes.watched(episodes), "1 of 12 watched")
    }

    func testRewatchHasOneStateAndKeepsHistoryAtCompletion() {
        var title = movie(20, "Glacier")
        title.watch = Watch(positionMs: 120_000, durationMs: 1_200_000, watched: true)
        let active = EncoreViewing(title)
        XCTAssertEqual(active.position, 120_000)
        XCTAssertEqual(active.fraction, 0.1, accuracy: 0.001)
        XCTAssertEqual(active.status, "Rewatching · 18 min left")
        title.watch?.positionMs = 1_190_000
        let complete = EncoreViewing(title)
        XCTAssertEqual(complete.position, 0)
        XCTAssertEqual(complete.status, "Watched")
        XCTAssertEqual(complete.fraction, 0)
        XCTAssertNil(complete.remaining)
        title.watch?.positionMs = 0
        XCTAssertEqual(EncoreViewing(title).status, "Watched")
    }
}
#endif

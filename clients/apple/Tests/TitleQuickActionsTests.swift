import XCTest
@testable import plurx

final class TitleQuickActionsTests: XCTestCase {
    private func item(_ kind: String, _ extra: [String: Any] = [:]) throws -> Item {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let row = ["id": 7, "kind": kind, "title": "Title", "runtime_ms": 6_000_000].merging(extra) { $1 }
        return try decoder.decode(Item.self, from: JSONSerialization.data(withJSONObject: row))
    }

    func testUnwatchedMovieOffersEverything() throws {
        XCTAssertEqual(TitleQuickAction.actions(for: try item("movie"), onWatchlist: false),
                       [.play(resumes: false), .details, .watched(true), .watchlist(true)])
    }

    func testStateDecidesTheWording() throws {
        let halfway = try item("movie", ["watch": ["position_ms": 3_000_000, "duration_ms": 6_000_000]])
        XCTAssertEqual(TitleQuickAction.actions(for: halfway, onWatchlist: true),
                       [.play(resumes: true), .details, .watched(true), .watchlist(false)])
        let finished = try item("movie", ["watch": ["position_ms": 5_900_000, "duration_ms": 6_000_000, "watched": true]])
        XCTAssertEqual(TitleQuickAction.actions(for: finished, onWatchlist: false),
                       [.play(resumes: false), .details, .watched(false), .watchlist(true)])
    }

    func testResumePointIgnoresAFinishedTitle() throws {
        XCTAssertEqual(try item("movie", ["watch": ["position_ms": 3_000_000]]).resumeMs, 3_000_000)
        XCTAssertEqual(try item("movie", ["watch": ["position_ms": 5_820_000]]).resumeMs, 0, "97% starts over")
    }

    @MainActor
    func testPlaybackRequestIsTakenOnce() {
        let navigation = RemoteNavigationCoordinator()
        navigation.requestPlayback(itemID: 7)
        XCTAssertFalse(navigation.consumePlaybackRequest(8))
        XCTAssertTrue(navigation.consumePlaybackRequest(7))
        XCTAssertFalse(navigation.consumePlaybackRequest(7))
    }

    func testSeriesIsWatchedOnlyWhenEveryEpisodeIs() throws {
        let partial = try item("show", ["rollup": ["leaves": 10, "watched": 9]])
        XCTAssertEqual(TitleQuickAction.actions(for: partial, onWatchlist: false),
                       [.play(resumes: false), .details, .watched(true), .watchlist(true)])
        let season = try item("season", ["rollup": ["leaves": 10, "watched": 10]])
        XCTAssertEqual(TitleQuickAction.actions(for: season, onWatchlist: false),
                       [.play(resumes: false), .details, .watched(false)],
                       "The server's watchlist takes movies and shows only")
        let finished = try item("show", ["rollup": ["leaves": 10, "watched": 10]])
        XCTAssertEqual(TitleQuickAction.actions(for: finished, onWatchlist: false),
                       [.play(resumes: false), .details, .watched(false)],
                       "The server never lists a finished show")
    }

    func testEpisodeCardDoesNotRepeatItsOwnPress() throws {
        XCTAssertEqual(TitleQuickAction.actions(for: try item("episode"), onWatchlist: false, pressPlays: true),
                       [.details, .watched(true)])
    }

    func testTitlesWithNothingToPlayDoNotOfferPlay() throws {
        XCTAssertEqual(TitleQuickAction.actions(for: try item("book"), onWatchlist: false), [.details])
        XCTAssertEqual(TitleQuickAction.actions(for: try item("movie", ["offloaded": true]), onWatchlist: false),
                       [.details, .watched(true), .watchlist(true)])
    }

    func testReaderStateReplacesOnlyThatTitle() throws {
        let other = try item("movie", ["id": 8])
        let fresh = try item("movie", ["title": "Renamed", "watch": ["watched": true]])
        let result = [try item("movie"), other].applyingReaderState(of: fresh)
        XCTAssertEqual(result.map(\.id), [7, 8])
        XCTAssertEqual(result[0].watch?.watched, true)
        XCTAssertEqual(result[0].title, "Title")
        XCTAssertEqual(result[1], other)
    }
}

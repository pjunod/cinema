import XCTest
@testable import plurx

final class EncoreBrowseTests: XCTestCase {
    /// Whole columns between the two edges at every poster size: the last one
    /// is never cut, and what is left over is less than a point a column.
    func testAGridFillsThePageAtEveryPosterSize() {
        for size in PosterSize.allCases {
            for (count, width) in [(EncoreTVGrid.columnCount(size), EncoreTVGrid.width(size)),
                                   (EncoreTVGrid.landscapeColumnCount(size), EncoreTVGrid.landscapeWidth(size))] {
                let used = width * CGFloat(count) + EncoreTVGrid.spacing * CGFloat(count - 1)
                XCTAssertLessThanOrEqual(used, EncoreTVGrid.pageWidth, "\(size)")
                XCTAssertGreaterThan(used, EncoreTVGrid.pageWidth - CGFloat(count), "\(size)")
            }
        }
        XCTAssertGreaterThan(EncoreTVGrid.width(.large), EncoreTVGrid.width(.small))
    }

    func testALibrarySaysWhatItHolds() {
        func text(_ kind: String, _ total: Int, shown: Int = 0, filtered: Bool = false, complete: Bool = true) -> String {
            EncoreLibraryCount.text(kind: kind, total: total, shown: shown, filtered: filtered, complete: complete)
        }
        XCTAssertEqual(text("movie", 840), "840 movies")
        XCTAssertEqual(text("movie", 1), "1 movie")
        XCTAssertEqual(text("show", 2), "2 shows")
        XCTAssertEqual(text("book", 3), "3 titles")
        // The whole library's count is known before its last page is in.
        XCTAssertEqual(text("movie", 840, shown: 100, complete: false), "840 movies")
        XCTAssertEqual(text("movie", 840, shown: 12, filtered: true), "12 of 840 movies")
        XCTAssertEqual(text("movie", 840, shown: 12, filtered: true, complete: false), "12 found so far")
    }
}

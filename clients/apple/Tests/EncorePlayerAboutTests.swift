import XCTest
@testable import plurx

final class EncorePlayerAboutTests: XCTestCase {
    func testAnEpisodeIsNamedByItsOwnTitleWithItsShowInTheFacts() {
        let words = EncorePlayerAbout.text(title: "The Crossing", subtitle: "Harbor Lights  ·  S2 E4", airDate: "2024-03-04",
                                           year: 2024, durationMs: 52 * 60_000 + 10_000, overview: "  Mara takes the last boat.\n")
        XCTAssertEqual(words.title, "The Crossing")
        XCTAssertEqual(words.facts, "Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min")
        XCTAssertEqual(words.synopsis, "Mara takes the last boat.")
    }

    func testAFilmKeepsItsYearAndLength() {
        let words = EncorePlayerAbout.text(title: "Night Ferry", subtitle: nil, airDate: nil, year: 1998,
                                           durationMs: 134 * 60_000, overview: "A crossing.")
        XCTAssertEqual(words.title, "Night Ferry")
        XCTAssertEqual(words.facts, "1998 · 2 hr 14 min")
    }

    func testATitleWithNothingKnownSaysSoAndShowsNoFacts() {
        let words = EncorePlayerAbout.text(title: "Home video", subtitle: " ", airDate: nil, year: nil, durationMs: 0, overview: " ")
        XCTAssertNil(words.facts)
        XCTAssertEqual(words.synopsis, EncorePlayerAbout.missing)
    }

    func testRuntimeRoundsToTheMinuteAndDropsAnEmptyRemainder() {
        XCTAssertNil(EncorePlayerAbout.runtime(20_000))
        XCTAssertEqual(EncorePlayerAbout.runtime(45_000), "1 min")
        XCTAssertEqual(EncorePlayerAbout.runtime(120 * 60_000), "2 hr")
    }

    func testTheSheetFollowsTheHandAndStaysWithinItsHeight() {
        XCTAssertEqual(EncorePlayerAbout.revealed(open: false, translation: -50, height: 132), 50)
        XCTAssertEqual(EncorePlayerAbout.revealed(open: false, translation: -500, height: 132), 132)
        XCTAssertEqual(EncorePlayerAbout.revealed(open: false, translation: 40, height: 132), 0)
        XCTAssertEqual(EncorePlayerAbout.revealed(open: true, translation: 32, height: 132), 100)
    }

    func testADragSettlesWithTheHandAndASmallOneChangesNothing() {
        XCTAssertTrue(EncorePlayerAbout.settles(open: false, translation: -40, predicted: -60))
        XCTAssertFalse(EncorePlayerAbout.settles(open: true, translation: 40, predicted: 90))
        // A short pull with a flick behind it still means it.
        XCTAssertTrue(EncorePlayerAbout.settles(open: false, translation: -10, predicted: -80))
        XCTAssertFalse(EncorePlayerAbout.settles(open: false, translation: -6, predicted: -9))
        XCTAssertTrue(EncorePlayerAbout.settles(open: true, translation: 6, predicted: 9))
    }

    func testTheAboutControlsAreNotPlacesFocusReturnsTo() {
        for control in [PlayerControl.about, .aboutStartOver] {
            XCTAssertTrue(control.isAboutControl)
            XCTAssertFalse(control.isChromeControl, "Reveal must come back to the transport, not to a closed shelf")
        }
        XCTAssertFalse(PlayerControl.playPause.isAboutControl)
    }
}

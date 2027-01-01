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

    #if os(iOS)
    func testTheWordsTakeTheirOwnHeightUpToALimit() {
        XCTAssertEqual(EncoreAboutSheetMetrics.height(natural: 90, compact: false), 90)
        XCTAssertEqual(EncoreAboutSheetMetrics.height(natural: 400, compact: false), 240)
        XCTAssertEqual(EncoreAboutSheetMetrics.height(natural: 400, compact: true), 132)
        // Before they are measured the drag still has somewhere to go.
        XCTAssertEqual(EncoreAboutSheetMetrics.height(natural: 0, compact: true), 132)
    }

    func testThePictureRisesWithTheWordsOnlyIntoEmptyScreen() {
        let upright = CGSize(width: 400, height: 870), side = CGSize(width: 870, height: 400)
        // A 16:9 picture upright is 225 tall with 322 empty above it.
        XCTAssertEqual(EncoreAboutSheetMetrics.lift(revealed: 150, bounds: upright, videoAspect: 16.0 / 9, top: 120), 150)
        XCTAssertEqual(EncoreAboutSheetMetrics.lift(revealed: 240, bounds: upright, videoAspect: 16.0 / 9, top: 120), 202.5)
        XCTAssertEqual(EncoreAboutSheetMetrics.lift(revealed: 132, bounds: side, videoAspect: 16.0 / 9, top: 64), 0)
        XCTAssertEqual(EncoreAboutSheetMetrics.lift(revealed: 0, bounds: upright, videoAspect: 16.0 / 9, top: 120), 0)
        XCTAssertEqual(EncoreAboutSheetMetrics.lift(revealed: 150, bounds: upright, videoAspect: nil, top: 120), 0)
    }
    #endif

    func testUpFromAboutGoesBackToTheControlItWasOpenedFrom() {
        XCTAssertEqual(EncorePlayerAbout.returning(from: .about, to: .playPause, opener: .settings), .settings)
        XCTAssertEqual(EncorePlayerAbout.returning(from: .aboutStartOver, to: .skipBack, opener: .playPause), .playPause)
        XCTAssertNil(EncorePlayerAbout.returning(from: .about, to: .settings, opener: .settings), "The engine already chose it")
        XCTAssertNil(EncorePlayerAbout.returning(from: .about, to: .aboutStartOver, opener: .settings), "Still inside About")
        XCTAssertNil(EncorePlayerAbout.returning(from: .playPause, to: .settings, opener: .playPause), "Not leaving About")
        XCTAssertNil(EncorePlayerAbout.returning(from: .about, to: nil, opener: .settings))
        XCTAssertNil(EncorePlayerAbout.returning(from: .about, to: .playPause, opener: .progress), "Only a control under the timeline opens it")
    }

    func testTheAboutControlsAreNotPlacesFocusReturnsTo() {
        for control in [PlayerControl.about, .aboutStartOver] {
            XCTAssertTrue(control.isAboutControl)
            XCTAssertFalse(control.isChromeControl, "Reveal must come back to the transport, not to a closed shelf")
        }
        XCTAssertFalse(PlayerControl.playPause.isAboutControl)
    }
}

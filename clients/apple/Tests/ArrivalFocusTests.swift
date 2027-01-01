#if os(tvOS)
import XCTest
@testable import plurx

/// When a page moves its first focus from the control the platform chose.
final class ArrivalFocusTests: XCTestCase {
    func testAnArrivalAboveTheContentIsMovedOnce() {
        var arrival = Arrival<String>()
        XCTAssertFalse(arrival.settle(landing: nil, inContent: false, ready: true), "Focus is still on the tab bar")
        XCTAssertTrue(arrival.settle(landing: "grouping", inContent: false, ready: true))
        XCTAssertFalse(arrival.settle(landing: "grouping", inContent: false, ready: true), "The viewer went back up")
    }

    func testAnArrivalWaitsForContentUnlessTheViewerMoves() {
        var waiting = Arrival<String>()
        XCTAssertFalse(waiting.settle(landing: "view", inContent: false, ready: false))
        XCTAssertTrue(waiting.settle(landing: "view", inContent: false, ready: true))

        var moved = Arrival<String>()
        XCTAssertFalse(moved.settle(landing: "view", inContent: false, ready: false))
        XCTAssertFalse(moved.settle(landing: "sort", inContent: false, ready: false))
        XCTAssertFalse(moved.settle(landing: "sort", inContent: false, ready: true))
    }

    func testAMoveThatDidNotHappenIsTriedAgain() {
        var arrival = Arrival<String>()
        XCTAssertTrue(arrival.settle(landing: "grouping", inContent: false, ready: true))
        arrival.reopen()
        XCTAssertTrue(arrival.settle(landing: "grouping", inContent: false, ready: true))
    }

    func testAnArrivalOnTheContentIsLeftAlone() {
        var arrival = Arrival<String>()
        XCTAssertFalse(arrival.settle(landing: nil, inContent: true, ready: true))
        XCTAssertFalse(arrival.settle(landing: "view", inContent: false, ready: true))
    }

    @MainActor
    func testTheSidePanelsChoiceHoldsUntilTheRouteChanges() {
        let navigation = RemoteNavigationCoordinator()
        navigation.selectedTab = .libraries
        navigation.synchronizeRoute()
        XCTAssertFalse(navigation.destinationFocusChosen, "A page opened with Select chooses its own start")
        navigation.realizeSelectedDestination()
        navigation.setOrder(scope: "libraries", keys: ["grouping"], columns: 1)
        navigation.synchronizeRoute()
        XCTAssertTrue(navigation.destinationFocusChosen)
        navigation.navigate(to: .item(1))
        XCTAssertFalse(navigation.destinationFocusChosen)
    }
}
#endif

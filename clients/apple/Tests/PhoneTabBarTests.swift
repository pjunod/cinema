import XCTest
@testable import plurx

/// A phone's tab bar never overflows into the system's "More" list.
final class PhoneTabBarTests: XCTestCase {
    private let everything: [HomeTab] = [.home, .libraries, .liveTv, .recordings, .libraryChannels, .search, .downloads, .settings]

    func testAFullServerShowsFiveAndPutsTheRestBehindTheGear() {
        XCTAssertEqual(HomeTab.phoneBar(visible: everything, selection: .home),
                       [.home, .libraries, .liveTv, .libraryChannels, .search])
        XCTAssertEqual(HomeTab.behindPhoneGear(visible: everything), [.recordings, .downloads, .settings])
    }

    func testADestinationOpenedFromTheGearIsShownWhileSelectedAndTheBarStaysAtFive() {
        for tab in [HomeTab.recordings, .downloads, .settings] {
            let bar = HomeTab.phoneBar(visible: everything, selection: tab)
            XCTAssertTrue(bar.contains(tab), "A tab with no entry cannot be selected")
            XCTAssertEqual(bar.count, HomeTab.phoneBarLimit)
            XCTAssertTrue(bar.contains(.search), "Search keeps its place")
        }
    }

    func testEverythingStaysInTheBarWhileItFits() {
        let small: [HomeTab] = [.home, .libraries, .search, .downloads, .settings]
        XCTAssertEqual(HomeTab.phoneBar(visible: small, selection: .home), small)
        XCTAssertTrue(HomeTab.behindPhoneGear(visible: small).isEmpty, "No gear when nothing is hidden")
    }
}

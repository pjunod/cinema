#if os(iOS)
import SwiftUI
import XCTest
@testable import plurx

/// The shared choice card is drawn over the page that opened it, on every
/// layout. It must fit the screen it is drawn on.
@MainActor
final class RemoteChoicePanelLayoutTests: XCTestCase {
    private func panelSize(rows: Int, in container: CGSize) -> CGSize {
        let choices = (0..<rows).map { index in
            RemoteChoice(id: "\(index)", label: "Choice \(index + 1)", selected: index == 0) {}
        }
        let panel = RemoteChoicePanel(scope: "test", title: "Sort", choices: choices)
            .environmentObject(RemoteNavigationCoordinator())
        return UIHostingController(rootView: panel).sizeThatFits(in: container)
    }

    func testAPanelIsNeverWiderThanTheScreen() {
        for width in [320, 375, 393, 430] as [CGFloat] {
            for rows in [3, 8, 24] {
                let size = panelSize(rows: rows, in: CGSize(width: width, height: 852))
                XCTAssertLessThanOrEqual(size.width, width - 2 * RemoteChoicePanelMetrics.screenMargin + 0.5,
                                         "\(rows) rows on a \(width) pt screen")
                XCTAssertGreaterThan(size.width, width * 0.8, "the card still uses the screen it has")
            }
        }
    }

    func testAPanelFitsAPhoneHeldSideways() {
        for rows in [3, 8, 24] {
            XCTAssertLessThanOrEqual(panelSize(rows: rows, in: CGSize(width: 852, height: 372)).height, 372.5)
        }
    }

    /// A tablet has the room the card asks for, so its size does not change.
    func testATabletKeepsThePreferredWidth() {
        XCTAssertEqual(panelSize(rows: 3, in: CGSize(width: 1024, height: 1366)).width,
                       RemoteChoicePanelMetrics.minimumWidth, accuracy: 0.5)
        XCTAssertEqual(RemoteChoicePanelMetrics.width(ideal: 900, available: 1024),
                       RemoteChoicePanelMetrics.maximumWidth)
    }
}
#endif

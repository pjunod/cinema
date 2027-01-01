import XCTest
import SwiftUI
@testable import plurx

/// UIKit reports the tab that took focus from a timer of its own. SwiftUI then
/// looks the tab up in its list and may read the list's environment outside an
/// update, where an environment transform that has yet to be read traps and
/// ends the app. `disabled` is such a transform; `environment(_:_:)` is not.
/// The timing cannot be forced from a test, so this checks what the host puts
/// around its tabs. It does not see inside a custom modifier, nor above the host.
@MainActor
final class NativeTabSelectionTests: XCTestCase {
    func testTheHostPutsNoEnvironmentTransformAroundTheNativeTabs() throws {
        guard #available(iOS 18.0, tvOS 18.0, *) else { throw XCTSkip("The older container has no native tabs") }
        let host = SwiftUIViewerDestinationHost(
            selection: .home, layout: .standard, expanded: false, chromeFocusRequested: false, accessibilityNavigation: false,
            visibleTabs: [.home, .search], recordingsAttention: 0, selectionChanged: { _ in }, standardNavigationIsPushed: false,
            panelDismissed: {}, root: { _ in AnyView(EmptyView()) }, chrome: AnyView(EmptyView()), header: AnyView(EmptyView()))
        let around = try modifiers(around: "TabView<", in: String(reflecting: type(of: host).Body.self))
        XCTAssertTrue(around.contains { $0.contains("_OffsetEffect") }, "The tab view's own modifiers were found: \(around)")
        XCTAssertEqual(around.filter { $0.contains("_EnvironmentKeyTransformModifier") }, [])
    }

    func testModifiersAreFoundThroughEveryEnclosingContainer() throws {
        let inner = Color.clear.disabled(true).background(Color.red).offset(x: 1)
        let view = VStack { inner; Text("").fontDesign(.serif) }.padding().disabled(false)
        let around = try modifiers(around: "_BackgroundStyleModifier<", in: String(reflecting: type(of: view)))
        XCTAssertEqual(around.count, 4, "\(around)")
        XCTAssertTrue(around[1].contains("_OffsetEffect"))
        XCTAssertTrue(around[2].contains("_PaddingLayout"))
        XCTAssertTrue(around[3].contains("_EnvironmentKeyTransformModifier<Swift.Bool>"))
    }

    /// The modifier of every `ModifiedContent` that encloses `name`, from the
    /// inside out. A view's siblings in a container are not around it.
    private func modifiers(around name: String, in type: String) throws -> [String] {
        // An arrow in a function type is not a closing bracket.
        let type = type.replacingOccurrences(of: "->", with: "to")
        let text = Array(type)
        let found = try XCTUnwrap(type.range(of: name), type)
        var open: [Int] = []
        for at in 0..<type.distance(from: type.startIndex, to: found.lowerBound) {
            if "<(".contains(text[at]) { open.append(at) } else if ">)".contains(text[at]) { open.removeLast() }
        }
        return open.reversed().compactMap { bracket in
            guard String(text[..<bracket]).hasSuffix("ModifiedContent") else { return nil }
            let comma = end(of: bracket + 1, in: text)
            return String(text[(comma + 1)..<end(of: comma + 1, in: text)]).trimmingCharacters(in: .whitespaces)
        }
    }

    /// Where the type name that begins at `start` ends.
    private func end(of start: Int, in text: [Character]) -> Int {
        var depth = 0, at = start
        while at < text.count {
            switch text[at] {
            case "<", "(": depth += 1
            case ">", ")": if depth == 0 { return at }; depth -= 1
            case ",": if depth == 0 { return at }
            default: break
            }
            at += 1
        }
        return at
    }
}

#if os(iOS)
import SwiftUI
import UIKit

/// Hiding the navigation bar also turns off the swipe from the left edge that
/// goes back. A page that draws its own Back asks for the swipe again with
/// this; it is given up when the page goes.
struct SwipeBack: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) {}

    final class Controller: UIViewController, UIGestureRecognizerDelegate {
        private weak var recognizer: UIGestureRecognizer?
        private weak var previous: UIGestureRecognizerDelegate?

        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            guard let gesture = navigationController?.interactivePopGestureRecognizer, gesture.delegate !== self else { return }
            recognizer = gesture
            previous = gesture.delegate
            gesture.delegate = self
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            if recognizer?.delegate === self { recognizer?.delegate = previous }
        }

        func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
            // Never on a root, where the system would wait for a pop that
            // cannot happen, and never into a push that is still running.
            guard let navigation = navigationController ?? (gesture.view?.next as? UINavigationController) else { return false }
            return navigation.viewControllers.count > 1 && navigation.transitionCoordinator == nil
        }
    }
}

extension View {
    /// Keeps swipe-to-go-back on a page that hides its navigation bar. Where
    /// `active` is false the system's own gesture is left alone.
    func swipeBack(_ active: Bool) -> some View {
        background { if active { SwipeBack().frame(width: 0, height: 0).accessibilityHidden(true) } }
    }
}
#endif

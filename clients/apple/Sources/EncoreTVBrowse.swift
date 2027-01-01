import SwiftUI

/// A poster grid that fills the page: whole columns between the two edges, at
/// every poster size. Shared by the library, a `View all` page and Search.
enum EncoreTVGrid {
    static let spacing: CGFloat = 32
    static let rowSpacing: CGFloat = 48
    /// The page inside the television's safe area.
    static let pageWidth: CGFloat = 1760

    static func columnCount(_ size: PosterSize) -> Int {
        switch size {
        case .small: return 8
        case .medium: return 7
        case .large: return 6
        case .extraLarge: return 5
        }
    }

    static func width(_ size: PosterSize) -> CGFloat {
        let count = CGFloat(columnCount(size))
        return ((pageWidth - spacing * (count - 1)) / count).rounded(.down)
    }

    /// Three across at Large and Extra large, four below that.
    static func landscapeColumnCount(_ size: PosterSize) -> Int { columnCount(size) >= 7 ? 4 : 3 }
    static func landscapeWidth(_ size: PosterSize) -> CGFloat {
        let count = CGFloat(landscapeColumnCount(size))
        return ((pageWidth - spacing * (count - 1)) / count).rounded(.down)
    }

    static func columns(_ size: PosterSize, landscape: Bool = false) -> [GridItem] {
        Array(repeating: GridItem(.fixed(landscape ? landscapeWidth(size) : width(size)), spacing: spacing, alignment: .top),
              count: landscape ? landscapeColumnCount(size) : columnCount(size))
    }
}

/// How a library says what it holds: `840 movies`, never `1 movies`.
enum EncoreLibraryCount {
    static func noun(kind: String, count: Int) -> String {
        switch kind {
        case "movie": return count == 1 ? "movie" : "movies"
        case "show": return count == 1 ? "show" : "shows"
        default: return count == 1 ? "title" : "titles"
        }
    }

    /// `total` is the server's answer and is known before every page is in, so
    /// an unfiltered count never creeps up while the viewer reads it.
    static func text(kind: String, total: Int, shown: Int, filtered: Bool, complete: Bool) -> String {
        guard filtered else { return "\(total) " + noun(kind: kind, count: total) }
        guard complete else { return "\(shown) found so far" }
        return "\(shown) of \(total) " + noun(kind: kind, count: total)
    }
}

#if os(tvOS)
enum EncoreTVBrowseMetrics {
    static let toolbarHeight: CGFloat = 64
    static let chipText: CGFloat = 25
    /// From the toolbar to the first row, enough for a focused card's ring.
    static let contentGap: CGFloat = 24
}

/// A page's one toolbar line: its name, how much it holds, then its controls.
/// It stays where it is while the page scrolls beneath it.
struct EncoreTVToolbar<Controls: View>: View {
    let title: String
    var count: String?
    /// The server a shared library comes from, said once beside the count.
    var from: String? = nil
    @ViewBuilder let controls: Controls

    var body: some View {
        HStack(spacing: 16) {
            HStack(alignment: .firstTextBaseline, spacing: 20) {
                Text(title)
                    .font(.system(size: 44, weight: .bold))
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                    .layoutPriority(1)
                    .marqueeProbe("toolbar:title")
                if let count {
                    Text(count)
                        .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                        .foregroundStyle(Palette.muted)
                        .accessibilityIdentifier("library-loaded-summary")
                }
                if let from { EncoreFrom(serverName: from, quiet: true) }
            }
            .lineLimit(1)
            Spacer(minLength: 16)
            controls
        }
        .frame(height: EncoreTVBrowseMetrics.toolbarHeight)
        // Titles scrolled out of view stop short of the controls.
        .padding(.bottom, 8)
        .focusSection()
    }
}

/// `Sort: Title` — a control that says what it holds.
struct EncoreTVValueLabel: View {
    let name: String
    let value: String
    var body: some View {
        HStack(spacing: 10) {
            Text(name + ":").fontWeight(.medium).opacity(0.72)
            Text(value).fontWeight(.semibold)
        }
        .lineLimit(1).fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name)
        .accessibilityValue(value)
    }
}

/// Encore's outlined toolbar control; round when it holds only a symbol.
struct EncoreTVChipStyle: ButtonStyle {
    var round = false
    var height: CGFloat = EncoreTVBrowseMetrics.toolbarHeight
    /// How much a focused control grows; a wide one needs less.
    var lift: CGFloat = 1.05
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration, round: round, height: height, lift: lift) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        let round: Bool
        let height: CGFloat
        let lift: CGFloat
        @Environment(\.isFocused) private var isFocused
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            configuration.label
                .font(.system(size: EncoreTVBrowseMetrics.chipText, weight: .semibold))
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : Palette.onBg)
                .padding(.horizontal, round ? 0 : 24)
                .frame(width: round ? height : nil, height: height)
                .background(isFocused ? MarqueeTVFocus.fill : Palette.surface, in: Capsule())
                .overlay { Capsule().strokeBorder(Palette.outline, lineWidth: 2).opacity(isFocused ? 0 : 1) }
                .contentShape(Capsule())
                .compositingGroup()
                .scaleEffect(reduceMotion ? 1 : (isFocused ? lift : (configuration.isPressed ? 0.98 : 1)))
                .shadow(color: .black.opacity(isFocused ? 0.5 : 0), radius: 16, y: 8)
                .opacity(isEnabled ? 1 : 0.45)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// One focus section around an Encore page. Entering it from the tabs, or from
/// anywhere outside, lands on `target`; another layout is left alone.
struct EncoreTVPageEntry<Value: Hashable>: ViewModifier {
    @Environment(\.encoreLayout) private var encoreLayout
    let focus: FocusState<Value?>.Binding
    let target: Value?
    func body(content: Content) -> some View {
        if encoreLayout {
            content.focusSection().defaultFocus(focus, target, priority: .userInitiated)
        } else { content }
    }
}

/// Opens the system keyboard for a control that is drawn as Encore draws it.
/// The television's own text field cannot be: it paints its own focus.
struct EncoreTVKeyboard: UIViewRepresentable {
    @Binding var isPresented: Bool
    @Binding var text: String
    let prompt: String

    final class Field: UITextField { override var canBecomeFocused: Bool { false } }

    @MainActor final class Coordinator: NSObject, UITextFieldDelegate {
        var parent: EncoreTVKeyboard
        /// The keyboard is the system's own page, so while it is up the field
        /// is not first responder and only this says it is being edited.
        private(set) var editing = false
        init(_ parent: EncoreTVKeyboard) { self.parent = parent }
        @objc func changed(_ field: UITextField) { commit(field) }
        func textFieldDidBeginEditing(_ field: UITextField) { editing = true }
        func textFieldShouldReturn(_ field: UITextField) -> Bool { field.resignFirstResponder(); return true }
        /// Every keystroke has been taken already. Back puts the field's old
        /// words back before it ends, and those are not what the page shows.
        func textFieldDidEndEditing(_ field: UITextField) { editing = false; parent.isPresented = false }
        private func commit(_ field: UITextField) {
            let value = field.text ?? ""
            if parent.text != value { parent.text = value }
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }
    func makeUIView(context: Context) -> Field {
        let field = Field()
        field.delegate = context.coordinator
        field.autocorrectionType = .no
        field.returnKeyType = .search
        field.clipsToBounds = true
        field.alpha = 0.01
        field.textColor = .clear
        field.isAccessibilityElement = false
        field.addTarget(context.coordinator, action: #selector(Coordinator.changed(_:)), for: .editingChanged)
        return field
    }
    func sizeThatFits(_ proposal: ProposedViewSize, uiView: Field, context: Context) -> CGSize? { CGSize(width: 1, height: 1) }
    func updateUIView(_ field: Field, context: Context) {
        context.coordinator.parent = self
        if !context.coordinator.editing, !field.isFirstResponder {
            if field.text != text { field.text = text }
            // Only the keyboard shows it; the control draws its own words.
            field.placeholder = isPresented ? prompt : nil
            // After this update: the responder change is itself a state change.
            if isPresented { Task { @MainActor in if !field.becomeFirstResponder() { isPresented = false } } }
        }
    }
}

extension View {
    /// The system keyboard for a control's text. Put it on what holds the
    /// control, never on the control: focus bound outside it finds the hidden
    /// field instead of the button.
    func encoreTVKeyboard(isPresented: Binding<Bool>, text: Binding<String>, prompt: String) -> some View {
        background { EncoreTVKeyboard(isPresented: isPresented, text: text, prompt: prompt).frame(width: 1, height: 1).allowsHitTesting(false) }
    }
}
#endif

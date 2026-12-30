import SwiftUI

/// The segments across the top of a side panel: one panel, several choices.
struct EncorePanelTabs {
    struct Tab: Identifiable, Equatable {
        let id: String
        let label: String
    }
    let tabs: [Tab]
    let selected: String
    /// Said instead of rows while the segment's own are being fetched.
    var waiting: String?
    let select: (String) -> Void

    static func key(_ id: String) -> String { "choice:tab:" + id }
}

#if os(tvOS)
enum EncoreSidePanelMetrics {
    static let width: CGFloat = 808
    static let cornerRadius: CGFloat = 24
    static let rowHeight: CGFloat = 84
    static let rowRadius: CGFloat = 12
    static let dim: Double = 0.7
}

/// Encore's side panel on Apple TV (rendering `gtv-picker`): a title, optional
/// segments, and rows, pinned to the trailing safe edge over the dimmed page.
/// `RemoteChoicePanel` draws every picker in it, so a screen that already opens
/// its choices with `remoteChoicePresentation` gets it without asking. Use it
/// directly only for a panel whose rows are not choices.
struct EncoreSidePanel<Tabs: View, Rows: View>: View {
    let title: String
    var note: String?
    @ViewBuilder let tabs: Tabs
    @ViewBuilder let rows: Rows

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: EncoreSidePanelMetrics.cornerRadius, style: .continuous)
        VStack(alignment: .leading, spacing: 24) {
            Text(title)
                .font(.system(size: MarqueeTVMetrics.section, weight: .bold))
                .foregroundStyle(Palette.onBg)
                .lineLimit(2)
                .accessibilityAddTraits(.isHeader)
                .padding(.horizontal, 20)
            if let note {
                Text(note).font(.system(size: 25)).foregroundStyle(Palette.muted).padding(.horizontal, 20)
            }
            tabs
            ScrollView {
                VStack(alignment: .leading, spacing: 8) { rows }
                    // Room for the focused row's lift inside the clip.
                    .padding(.horizontal, 12).padding(.vertical, 8)
            }
            .padding(.horizontal, -12)
            .focusSection()
        }
        .padding(.horizontal, 32).padding(.top, 40).padding(.bottom, 16)
        .frame(width: EncoreSidePanelMetrics.width, alignment: .topLeading)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Palette.surface, in: shape)
        .clipShape(shape)
        .overlay { shape.stroke(Palette.outline, lineWidth: 1) }
    }
}

extension EncoreSidePanel where Tabs == EmptyView {
    init(title: String, @ViewBuilder rows: () -> Rows) {
        self.init(title: title, tabs: { EmptyView() }, rows: rows)
    }
}

/// What the rows under it have in common. It takes no focus.
struct EncoreSidePanelHeading: View {
    let text: String
    var first = false

    var body: some View {
        Text(text)
            .font(.system(size: 25, weight: .semibold))
            .foregroundStyle(Palette.muted)
            .lineLimit(1)
            .accessibilityAddTraits(.isHeader)
            .padding(.horizontal, 20)
            .padding(.top, first ? 0 : 20).padding(.bottom, 4)
    }
}

/// A row of the side panel: what it chooses, a quieter line, and at the
/// trailing edge what it is set to and a tick on the current choice.
struct EncoreSidePanelRow: View {
    let label: String
    var detail: String?
    var value: String?
    var selected = false

    var body: some View {
        HStack(spacing: 20) {
            VStack(alignment: .leading, spacing: 4) {
                Text(label)
                    .font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                    .lineLimit(2)
                if let detail, !detail.isEmpty {
                    Text(detail)
                        .font(.system(size: 25))
                        .opacity(0.72)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            if let value { Text(value).font(.system(size: 25)).opacity(0.72).lineLimit(1) }
            if selected { Image(systemName: "checkmark").font(.system(size: 28, weight: .bold)).accessibilityHidden(true) }
        }
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// White on focus, plain at rest: the same focus as the rest of Encore.
struct EncoreSidePanelRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: EncoreSidePanelMetrics.rowRadius, style: .continuous)
            configuration.label
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : Palette.onBg)
                .padding(.horizontal, 20)
                .frame(maxWidth: .infinity, minHeight: EncoreSidePanelMetrics.rowHeight, alignment: .leading)
                .background(isFocused ? MarqueeTVFocus.fill : .clear, in: shape)
                .contentShape(shape)
                .compositingGroup()
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.02 : (configuration.isPressed ? 0.98 : 1)))
                .shadow(color: .black.opacity(isFocused ? 0.4 : 0), radius: 14, y: 6)
                .opacity(isEnabled ? 1 : 0.45)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// The panel's segments. Focus moves along them; Select shows one.
struct EncoreSidePanelTabs: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let tabs: EncorePanelTabs
    let focus: FocusState<String?>.Binding
    let admission: () -> RemoteNavigationCoordinator.Outcome?

    var body: some View {
        HStack(spacing: 4) {
            ForEach(tabs.tabs) { tab in
                let key = EncorePanelTabs.key(tab.id)
                let show = { if admission() == nil { tabs.select(tab.id) } }
                Button { navigation.performPhysicalAction(show) } label: { Text(tab.label).frame(maxWidth: .infinity) }
                    .buttonStyle(MarqueeTVPillButtonStyle(selected: tab.id == tabs.selected, height: 60, horizontalPadding: 8,
                                                          selectedInk: Palette.tint))
                    .focused(focus, equals: key)
                    .accessibilityIdentifier(key)
                    .accessibilityAddTraits(tab.id == tabs.selected ? .isSelected : [])
                    .remoteControl(key, label: tab.label, managesFocus: false, observesPhysicalActivation: false,
                                   admission: admission, activate: show)
            }
        }
        .padding(6)
        .background(Palette.bg, in: Capsule())
        .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
        .focusSection()
        .defaultFocus(focus, EncorePanelTabs.key(tabs.selected), priority: .userInitiated)
    }
}
#endif

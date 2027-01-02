import SwiftUI
import UIKit

private struct RemoteScopeKey: EnvironmentKey { static let defaultValue = "restricted" }
extension EnvironmentValues {
    var remoteNavigationScope: String {
        get { self[RemoteScopeKey.self] }
        set { self[RemoteScopeKey.self] = newValue }
    }
}

private struct RemoteNativeTarget: Equatable {
    let scope: String
    let key: String
}
private struct RemoteNativeTargetKey: EnvironmentKey {
    static let defaultValue: RemoteNativeTarget? = nil
}
private struct RemoteNativeObservation {
    let revision: String?
    let changed: (Bool) -> Void
}
private struct RemoteNativeObservationKey: EnvironmentKey {
    static let defaultValue: RemoteNativeObservation? = nil
}
private extension EnvironmentValues {
    var remoteNativeObservation: RemoteNativeObservation? {
        get { self[RemoteNativeObservationKey.self] }
        set { self[RemoteNativeObservationKey.self] = newValue }
    }
    var remoteNativeTarget: RemoteNativeTarget? {
        get { self[RemoteNativeTargetKey.self] }
        set { self[RemoteNativeTargetKey.self] = newValue }
    }
}

/// Installed inside a ButtonStyle, where isFocused is the native button's
/// environment. A background on the outside of Button cannot observe it.
private struct RemoteNativeFocusModifier: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNativeTarget) private var target
    @Environment(\.remoteNativeObservation) private var observation
    let focused: Bool
    private var requestRevision: UInt64 { target == nil ? 0 : navigation.focusRequestRevision }
    func body(content: Content) -> some View {
        content.task(id: ReportID(focused: focused, requestRevision: requestRevision, observationRevision: observation?.revision)) {
            guard !Task.isCancelled else { return }
            report(focused)
        }
    }
    private struct ReportID: Hashable {
        let focused: Bool
        let requestRevision: UInt64
        let observationRevision: String?
    }
    private func report(_ value: Bool) {
        observation?.changed(value)
        guard let target else { return }
        navigation.nativeControlFocus(scope: target.scope, key: target.key, focused: value)
    }
}
extension View {
    /// Observe physical-only controls without registering any companion action.
    func remoteNativeFocusObservation(revision: String? = nil, _ changed: @escaping (Bool) -> Void) -> some View {
        environment(\.remoteNativeObservation, RemoteNativeObservation(revision: revision, changed: changed))
    }
    func remoteNativeFocus(_ actuallyFocused: Bool) -> some View {
        modifier(RemoteNativeFocusModifier(focused: actuallyFocused))
    }
}

/// A root-owned probe checks presentation synchronously at dispatch, including
/// a system keyboard/menu opened by local input. SwiftUI overlays also require
/// explicit restriction tokens; this probe is deliberately not the only fence.
struct RemotePresentationProbe: UIViewRepresentable {
    let navigation: RemoteNavigationCoordinator
    final class Probe: UIView {}
    func makeUIView(context: Context) -> Probe {
        let probe = Probe()
        navigation.presentationBlocked = { [weak probe] in
            guard let window = probe?.window, let root = window.rootViewController else { return true }
            @MainActor func presented(_ controller: UIViewController) -> Bool {
                if let next = controller.presentedViewController {
                    guard navigation.ownsPresentation(ObjectIdentifier(next)) else { return true }
                    if presented(next) { return true }
                }
                return controller.children.contains(where: presented)
            }
            return presented(root)
        }
        navigation.presentsAnything = { [weak probe] in
            @MainActor func presents(_ controller: UIViewController) -> Bool {
                controller.presentedViewController != nil || controller.children.contains(where: presents)
            }
            return probe?.window?.rootViewController.map(presents) ?? false
        }
        return probe
    }
    func updateUIView(_ uiView: Probe, context: Context) {}
}

private struct RemoteRestrictedModifier: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @State private var token = UUID()
    let restricted: Bool
    func body(content: Content) -> some View {
        content
            .onAppear { navigation.setBlocked(token, restricted) }
            .onChange(of: restricted) { _, value in navigation.setBlocked(token, value) }
            .onDisappear { navigation.setBlocked(token, false) }
    }
}

/// Where a control is on screen. A reference, so that scrolling reports the new
/// place without drawing the control again on every frame.
private final class RemoteControlPlace { var frame = CGRect.zero }

private struct RemoteControlModifier: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNavigationScope) private var scope
    @FocusState private var focused: Bool
    @State private var registration = UUID()
    @State private var place = RemoteControlPlace()
    let key: String
    let label: String
    let activate: () -> Void
    let enabled: Bool
    let managesFocus: Bool
    let observesPhysicalActivation: Bool
    let admission: () -> RemoteNavigationCoordinator.Outcome?
    func body(content: Content) -> some View {
        content
            .modifier(RemoteControlFocusBinding(focused: $focused, managesFocus: managesFocus))
            .simultaneousGesture(TapGesture().onEnded { if observesPhysicalActivation { navigation.physicalControlActivation(scope: scope) } })
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { value in
                place.frame = value
                register()
            }
            .onChange(of: enabled) { _, _ in register() }
            .onAppear { register() }
            .task(id: navigation.focusRequestRevision) {
                guard managesFocus, navigation.requestedFocus == key, navigation.activeScope == scope else { return }
                let revision = navigation.focusRequestRevision
                // A request made under a native cover may leave the binding
                // true without granting focus. Dismissal must create an edge.
                focused = false
                await Task.yield()
                guard !Task.isCancelled, navigation.focusRequestRevision == revision,
                      navigation.requestedFocus == key, navigation.activeScope == scope else { return }
                focused = true
            }
            .background(RemoteActualFocusObserver(scope: scope, key: key).allowsHitTesting(false))
            .background(RemoteRegistrationUpdate(update: register).allowsHitTesting(false))
            .onDisappear { navigation.unregister(scope: scope, key: key, id: registration) }
            .environment(\.remoteNativeTarget, RemoteNativeTarget(scope: scope, key: key))
    }
    private func register() {
        guard enabled else { navigation.unregister(scope: scope, key: key, id: registration); return }
        navigation.register(scope: scope, key: key,
                            entry: .init(id: registration, label: label, frame: place.frame, admission: admission, activate: activate))
    }
}

private struct RemoteControlFocusBinding: ViewModifier {
    @FocusState.Binding var focused: Bool
    let managesFocus: Bool
    @ViewBuilder func body(content: Content) -> some View {
        if managesFocus { content.focused($focused) } else { content }
    }
}

/// SwiftUI can replace an action at identical geometry. Refresh the callback
/// on each native view update while retaining the same realization identity.
private struct RemoteRegistrationUpdate: UIViewRepresentable {
    let update: () -> Void
    func makeUIView(context: Context) -> UIView { let view = UIView(); update(); return view }
    func updateUIView(_ uiView: UIView, context: Context) { update() }
}

/// isFocused comes from the native focus environment, not the requested
/// FocusState binding. An unfulfilled request cannot authorize Select.
private struct RemoteActualFocusObserver: View {
    @Environment(\.isFocused) private var actuallyFocused
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let scope: String
    let key: String
    var body: some View {
        Color.clear
            .task(id: actuallyFocused) { if actuallyFocused { navigation.physicalFocus(scope: scope, key: key) } }
            .onChange(of: actuallyFocused) { _, value in
                if value { navigation.physicalFocus(scope: scope, key: key) }
                else if navigation.focusedKey == key { navigation.physicalFocus(scope: scope, key: nil) }
            }
    }
}

private struct RemoteScopeLifecycle: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let scope: String
    func body(content: Content) -> some View {
        content.onAppear { navigation.retainScope(scope) }
            .onDisappear { navigation.releaseScope(scope) }
            .remotePhysicalDirections()
    }
}

private struct RemoteScrollRealization: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNavigationScope) private var scope
    func body(content: Content) -> some View {
        ScrollViewReader { proxy in
            content.onChange(of: navigation.focusRequestRevision) { _, _ in
                guard navigation.activeScope == scope, let key = navigation.requestedFocus else { return }
                proxy.scrollTo(key, anchor: .center)
            }
        }
    }
}

/// Observe input bookkeeping at this modifier boundary. SwiftUI evaluates
/// onChange after a transition settles, rather than reentering a coordinator
/// mutation from @Published's willSet notification.
private struct RemoteFocusChangeModifier: ViewModifier {
    @ObservedObject var activity: RemoteNavigationActivity
    let changed: () -> Void
    func body(content: Content) -> some View {
        content.onChange(of: activity.focusRevision) { _, _ in changed() }
    }
}

#if os(tvOS)
/// Gives a page its deliberate first focus (design reference section 3, rule 1).
/// Opening a page with Select leaves the start to the platform, which takes the
/// top left control whatever `defaultFocus` names. Once per visit, focus found
/// on such a control moves to the page's own first item, when that has loaded
/// and only if the viewer has not moved in the meantime. Coming back from a
/// page pushed over this one is not a visit, so the opener keeps focus; coming
/// back from another tab is one for a page that names its `tab`. A page pushed
/// inside a tab also keeps the control the side panel chose for it.
struct ArrivalFocus<Control: Hashable>: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    /// The tab this page is the root of. Nil for a page pushed inside a tab,
    /// whose last control the coordinator restores by itself.
    var tab: HomeTab? = nil
    /// The control above the content that holds focus, if one does.
    let landing: Control?
    /// Focus is already on the content, so there is nothing to move.
    let inContent: Bool
    let ready: Bool
    /// Moves focus; false when the item cannot take it yet.
    let claim: () -> Bool
    @State private var arrival = Arrival<Control>()

    func body(content: Content) -> some View {
        content
            .onChange(of: landing) { _, _ in settle() }
            .onChange(of: inContent) { _, _ in settle() }
            .onChange(of: ready) { _, _ in settle() }
            .onDisappear { if let tab, navigation.selectedTab != tab { arrival = Arrival() } }
    }

    private func settle() {
        let chosen = tab == nil && navigation.destinationFocusChosen
        if arrival.settle(landing: landing, inContent: inContent || chosen, ready: ready), !claim() { arrival.reopen() }
    }
}

struct Arrival<Control: Hashable> {
    private(set) var pending = true
    private var landedOn: Control?

    /// The move did not happen, so the next change may try again.
    mutating func reopen() { pending = true }

    /// True once: when the page must take focus to its first item.
    mutating func settle(landing: Control?, inContent: Bool, ready: Bool) -> Bool {
        guard pending else { return false }
        if inContent { pending = false; return false }
        guard let landing else { return false }
        if let landedOn, landedOn != landing { pending = false; return false }
        landedOn = landing
        guard ready else { return false }
        pending = false
        return true
    }
}
#endif

private struct RemotePhysicalInputChangeModifier: ViewModifier {
    @ObservedObject var activity: RemoteNavigationActivity
    let changed: (UInt64) -> Void
    func body(content: Content) -> some View {
        content.onChange(of: activity.physicalInputRevision) { _, value in changed(value) }
    }
}

extension View {
    func onRemoteFocusChange(_ navigation: RemoteNavigationCoordinator, perform changed: @escaping () -> Void) -> some View {
        modifier(RemoteFocusChangeModifier(activity: navigation.activity, changed: changed))
    }
    func onRemotePhysicalInput(_ navigation: RemoteNavigationCoordinator, perform changed: @escaping (UInt64) -> Void) -> some View {
        modifier(RemotePhysicalInputChangeModifier(activity: navigation.activity, changed: changed))
    }
    func remoteScrollRealization() -> some View { modifier(RemoteScrollRealization()) }
    func remoteScope(_ scope: String) -> some View {
        environment(\.remoteNavigationScope, scope).modifier(RemoteScopeLifecycle(scope: scope))
    }
    func remoteRestricted(_ restricted: Bool = true) -> some View {
        modifier(RemoteRestrictedModifier(restricted: restricted))
    }
    func remoteControl(_ key: String, label: String, enabled: Bool = true, managesFocus: Bool = true, observesPhysicalActivation: Bool = true, admission: @escaping () -> RemoteNavigationCoordinator.Outcome? = { nil }, activate: @escaping () -> Void) -> some View {
        modifier(RemoteControlModifier(key: key, label: label, activate: activate, enabled: enabled, managesFocus: managesFocus, observesPhysicalActivation: observesPhysicalActivation, admission: admission))
    }
}

struct RemoteChoice: Identifiable {
    let id: String
    let label: String
    let selected: Bool
    var returnFocus: String? = nil
    /// A second, quieter line under the label (a version's Dolby Vision facts).
    var detail: String? = nil
    /// The heading this choice stands under. Choices that share one stay
    /// together; a panel of one kind of choice leaves it out.
    var section: String? = nil
    /// What the choice is set to now, at the end of its row: `On`, `Off`.
    var value: String? = nil
    /// The panel stays up: the choice is one step of several, or adds rows.
    var staysOpen = false
    let choose: () -> Void

    /// The heading to draw above `choice`: only where its section begins.
    static func heading(before choice: RemoteChoice, in choices: [RemoteChoice]) -> String? {
        guard let section = choice.section, let at = choices.firstIndex(where: { $0.id == choice.id }) else { return nil }
        return at > 0 && choices[at - 1].section == section ? nil : section
    }

    /// The last row of its section draws no line under it.
    static func endsSection(_ choice: RemoteChoice, in choices: [RemoteChoice]) -> Bool {
        guard let at = choices.firstIndex(where: { $0.id == choice.id }) else { return true }
        return at + 1 == choices.count || choices[at + 1].section != choice.section
    }
}

enum RemoteChoicePanelMetrics {
    #if os(tvOS)
    static let width: CGFloat = 640
    static let cornerRadius: CGFloat = 32
    static let edgeInset: CGFloat = 40
    static let rowHeight: CGFloat = 76
    static let rowFontSize: CGFloat = 25
    static let rowSpacing: CGFloat = 6
    static let coveredDim: Double = 0.6
    #else
    static let rowSpacing: CGFloat = 12
    static let minimumWidth: CGFloat = 460
    static let maximumWidth: CGFloat = 640
    /// Clear space either side of the card on a screen narrower than its
    /// preferred width.
    static let screenMargin: CGFloat = 16

    /// The card's width in `available`: as wide as its longest row between the
    /// two bounds, and never wider than the space it is drawn in.
    static func width(ideal: CGFloat, available: CGFloat?) -> CGFloat {
        let preferred = min(maximumWidth, max(minimumWidth, ideal))
        guard let available, available.isFinite else { return preferred }
        return min(preferred, max(0, available - 2 * screenMargin))
    }
    #endif
}

#if os(iOS)
/// Sizes the choice card to its content inside the container that holds it. A
/// frame with a minimum width ignores its container, so a 460 pt card ran off
/// both edges of a 393 pt phone.
private struct RemoteChoicePanelBounds: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let card = subviews.first else { return .zero }
        let width = RemoteChoicePanelMetrics.width(
            ideal: card.sizeThatFits(.unspecified).width, available: proposal.width)
        return CGSize(width: width, height: card.sizeThatFits(.init(width: width, height: proposal.height)).height)
    }
    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: .init(bounds.size))
    }
}
#endif

/// Content for the shared native presentation rather than a system Menu/Picker. Both input sources invoke
/// the same choice closures, and selected values remain accessible.
struct RemoteChoicePanel: View {
    @Namespace private var focusNamespace
    @FocusState private var nativeChoice: String?
    #if os(tvOS)
    @Environment(\.resetFocus) private var resetFocus
    #endif
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let scope: String
    let title: String
    let choices: [RemoteChoice]
    /// Encore on television: the segments this list is one of.
    var tabs: EncorePanelTabs? = nil
    /// Encore: one plain sentence under the title. It takes no focus.
    var note: String? = nil
    var admission: () -> RemoteNavigationCoordinator.Outcome? = { nil }
    /// Encore: what the choices are about, above them. It takes no focus.
    var heading: AnyView? = nil
    @Environment(\.remoteChoiceBackdrop) private var backdrop
    #if os(tvOS)
    /// The shared right-hand side panel: full height, 640 pt wide; a list
    /// longer than the panel scrolls inside it.
    private var visibleRows: Int { 10 }
    #else
    /// Over video the card stays clear of the transport row beneath it.
    private var visibleRows: Int { backdrop == .video ? 8 : 11 }
    #endif
    @Environment(\.encoreLayout) private var encoreLayout
    var body: some View {
        framedList
        .remoteChoiceFocusScope(focusNamespace)
        .defaultFocus($nativeChoice, choices.first(where: \.selected).map { "choice:" + $0.id } ?? choices.first.map { "choice:" + $0.id } ?? "choice:close", priority: .userInitiated)
        .remoteScope(scope)
        .onChange(of: navigation.focusRequestRevision) { _, _ in
            guard navigation.activeScope == scope, let key = navigation.requestedFocus else { return }
            nativeChoice = key
        }
        .task(id: navigation.focusRequestRevision) {
            guard !Task.isCancelled else { return }
            guard navigation.activeScope == scope, let key = navigation.requestedFocus else { return }
            nativeChoice = key
        }
        .onAppear(perform: enterPanel)
        // Rows can arrive while the panel is up.
        .onChange(of: panelKeys) { _, keys in navigation.setOrder(scope: scope, keys: keys, columns: 1) }
        .background(RemoteChoiceFocusReadiness(ready: nativePresentationReady).allowsHitTesting(false))
    }
    private var headingCount: Int { choices.filter { RemoteChoice.heading(before: $0, in: choices) != nil }.count }

    /// Sized to its content: a short menu is a short card, and only a list
    /// longer than the card may grow scrolls inside a fixed height.
    @ViewBuilder
    private var framedList: some View {
        #if os(tvOS)
        if encoreLayout { encorePanel } else { sidePanel }
        #else
        if encoreLayout {
            // The native sheet or popover is the card; this is its list.
            EncoreChoiceList(title: title, note: note, tabs: tabs) {
                heading
                if choices.isEmpty, let waiting = tabs?.waiting {
                    Text(waiting).foregroundStyle(Palette.muted).padding(20)
                }
                ForEach(choices) { choice in
                    if let heading = RemoteChoice.heading(before: choice, in: choices) { EncoreChoiceHeading(text: heading) }
                    choiceRow(choice)
                }
            }
        } else {
            card
        }
        #endif
    }

    #if os(tvOS)
    /// Encore has no Close row: Back closes the panel.
    @ViewBuilder private var encorePanel: some View {
        let panel = EncoreSidePanel(title: title, note: note) {
            if let tabs { EncoreSidePanelTabs(tabs: tabs, focus: $nativeChoice, admission: admission) }
        } rows: {
            heading
            if choices.isEmpty, let waiting = tabs?.waiting {
                Text(waiting).font(.system(size: MarqueeTVMetrics.body)).foregroundStyle(Palette.muted).padding(20)
            }
            ForEach(choices) { choice in
                if let heading = RemoteChoice.heading(before: choice, in: choices) {
                    EncoreSidePanelHeading(text: heading, first: choice.id == choices.first?.id)
                }
                Button { navigation.performPhysicalAction { commit(choice) } } label: {
                    EncoreSidePanelRow(label: choice.label, detail: choice.detail, value: choice.value, selected: choice.selected)
                }
                .buttonStyle(EncoreSidePanelRowStyle())
                .focused($nativeChoice, equals: "choice:" + choice.id)
                .remoteChoiceDefaultFocus(choice.selected || (!choices.contains(where: \.selected) && choice.id == choices.first?.id), in: focusNamespace)
                .id("choice:" + choice.id)
                .accessibilityIdentifier("choice:" + choice.id)
                .accessibilityAddTraits(choice.selected ? .isSelected : [])
                .accessibilityValue(choice.value ?? "")
                .remoteControl("choice:" + choice.id, label: choice.label, managesFocus: false, observesPhysicalActivation: false, admission: admission) {
                    commit(choice)
                }
            }
        }
        // Over a picture the panel is dark whatever the page's appearance is.
        if backdrop == .video { panel.environment(\.colorScheme, .dark) } else { panel }
    }

    private var sidePanel: some View {
        Group {
            if choices.count + headingCount + 1 > visibleRows {
                ScrollView { list }
            } else {
                list
            }
        }
        .frame(width: RemoteChoicePanelMetrics.width, alignment: .topLeading)
        .frame(maxHeight: .infinity, alignment: .top)
        .background {
            ZStack {
                RoundedRectangle(cornerRadius: RemoteChoicePanelMetrics.cornerRadius, style: .continuous).fill(.thickMaterial)
                RoundedRectangle(cornerRadius: RemoteChoicePanelMetrics.cornerRadius, style: .continuous).fill(Color.black.opacity(0.45))
            }
        }
        .overlay {
            RoundedRectangle(cornerRadius: RemoteChoicePanelMetrics.cornerRadius, style: .continuous).stroke(Color.white.opacity(0.08), lineWidth: 1)
        }
        .environment(\.colorScheme, .dark)
    }
    #endif

    #if os(iOS)
    private func choiceRow(_ choice: RemoteChoice) -> some View {
        EncoreChoiceRow(label: choice.label, detail: choice.detail, selected: choice.selected, isLast: RemoteChoice.endsSection(choice, in: choices), value: choice.value) {
            navigation.performPhysicalAction { commit(choice) }
        }
        .focused($nativeChoice, equals: "choice:" + choice.id)
        .id("choice:" + choice.id)
        .accessibilityIdentifier("choice:" + choice.id)
        .remoteControl("choice:" + choice.id, label: choice.label, managesFocus: false, observesPhysicalActivation: false, admission: admission) {
            commit(choice)
        }
    }

    private var card: some View {
        RemoteChoicePanelBounds {
            if choices.count + 1 > visibleRows {
                ScrollView { list }.frame(maxHeight: CGFloat(visibleRows) * 60 + 110)
            } else {
                // A short menu still outgrows a phone held sideways.
                ViewThatFits(in: .vertical) {
                    list
                    ScrollView { list }
                }
            }
        }
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 24, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 24, style: .continuous).stroke(Palette.outline, lineWidth: 1)
        }
    }
    #endif
    private var list: some View {
        VStack(alignment: .leading, spacing: RemoteChoicePanelMetrics.rowSpacing) {
            Text(title)
                #if os(tvOS)
                .font(.system(size: 34, weight: .bold))
                .padding(.horizontal, 12)
                .padding(.bottom, 14)
                #else
                .font(.title3.weight(.semibold))
                .padding(.bottom, 6)
                #endif
                .foregroundStyle(Palette.onBg)
                .accessibilityAddTraits(.isHeader)
            ForEach(choices) { choice in
                if let heading = RemoteChoice.heading(before: choice, in: choices) {
                    Text(heading)
                        #if os(tvOS)
                        .font(.system(size: 23, weight: .semibold))
                        .padding(.horizontal, 12)
                        .padding(.top, choice.id == choices.first?.id ? 0 : 18)
                        #else
                        .font(.footnote.weight(.semibold))
                        #endif
                        .foregroundStyle(Palette.muted)
                        .accessibilityAddTraits(.isHeader)
                }
                Button {
                    navigation.performPhysicalAction { commit(choice) }
                } label: {
                    #if os(tvOS)
                    HStack(spacing: 18) {
                        // Selection stays a checkmark, independent of focus.
                        Image(systemName: "checkmark")
                            .font(.system(size: 24, weight: .bold))
                            .frame(width: 28)
                            .opacity(choice.selected ? 1 : 0)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(choice.label).lineLimit(2)
                            if let detail = choice.detail {
                                Text(detail).font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(2)
                            }
                        }
                        if let value = choice.value {
                            Spacer(minLength: 12)
                            Text(value).font(.system(size: 23, weight: .medium)).opacity(0.7)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    #else
                    HStack(spacing: 20) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(choice.label).lineLimit(2)
                            if let detail = choice.detail {
                                Text(detail).font(.caption).foregroundStyle(Palette.muted).lineLimit(2)
                            }
                        }
                        Spacer(minLength: 24)
                        // Selection stays a checkmark, independent of focus.
                        Image(systemName: "checkmark").opacity(choice.selected ? 1 : 0)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    #endif
                }
                .focused($nativeChoice, equals: "choice:" + choice.id)
                .remoteChoiceDefaultFocus(choice.selected || (!choices.contains(where: \.selected) && choice.id == choices.first?.id), in: focusNamespace)
                .id("choice:" + choice.id)
                .buttonStyle(RemoteChoiceRowStyle())
                .accessibilityIdentifier("choice:" + choice.id)
                .accessibilityAddTraits(choice.selected ? .isSelected : [])
                .accessibilityValue(choice.value ?? "")
                .remoteControl("choice:" + choice.id, label: choice.label, managesFocus: false, observesPhysicalActivation: false, admission: admission) {
                    commit(choice)
                }
            }
            Button {
                navigation.performPhysicalAction { if admission() == nil { navigation.closeModal() } }
            } label: {
                #if os(tvOS)
                HStack(spacing: 18) {
                    Color.clear.frame(width: 28, height: 1)
                    Text("Close")
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                #else
                Text("Close").frame(maxWidth: .infinity, alignment: .leading)
                #endif
            }
                .focused($nativeChoice, equals: "choice:close")
                .remoteChoiceDefaultFocus(choices.isEmpty, in: focusNamespace)
                .buttonStyle(RemoteChoiceRowStyle())
                .accessibilityIdentifier("choice:close")
                .id("choice:close")
                .remoteControl("choice:close", label: "Close", managesFocus: false, observesPhysicalActivation: false, admission: admission) { navigation.closeModal() }
        }
        #if os(tvOS)
        .padding(.horizontal, 28)
        .padding(.vertical, 40)
        #else
        .padding(28)
        #endif
    }

    private func commit(_ choice: RemoteChoice) {
        guard admission() == nil else { return }
        #if os(tvOS)
        guard navigation.choiceActionAdmitted(scope: scope, key: "choice:" + choice.id) else { return }
        #endif
        choice.choose()
        if choice.staysOpen { return }
        navigation.closeModal(returnFocus: choice.returnFocus)
    }
    private func nativePresentationReady() {
        #if os(tvOS)
        resetFocus(in: focusNamespace)
        #endif
        enterPanel()
    }
    /// Encore's has no Close row; swiping, tapping outside or Back closes it.
    private var closeKeys: [String] { encoreLayout ? [] : ["choice:close"] }
    private var panelKeys: [String] {
        (tabs?.tabs.map { EncorePanelTabs.key($0.id) } ?? []) + choices.map { "choice:" + $0.id } + closeKeys
    }
    private func enterPanel() {
        navigation.enterChoicePanel(scope: scope,
                                    keys: panelKeys,
                                    selected: (choices.first(where: \.selected) ?? choices.first).map { "choice:" + $0.id })
    }
}

/// Native appearance completion is the realization acknowledgment. SwiftUI's
/// onAppear runs before a full-screen cover can receive focus.
struct RemoteChoiceFocusReadiness: UIViewControllerRepresentable {
    let ready: () -> Void
    final class Controller: UIViewController {
        var ready: () -> Void = {}
        override func loadView() { view = UIView(); view.backgroundColor = .clear }
        override func viewDidAppear(_ animated: Bool) { super.viewDidAppear(animated); ready() }
    }
    func makeUIViewController(context: Context) -> Controller {
        let controller = Controller(); controller.ready = ready; return controller
    }
    func updateUIViewController(_ uiViewController: Controller, context: Context) { uiViewController.ready = ready }
}

#if os(tvOS)
/// Moves native focus into a cover that opened without it. A remote press that
/// is waiting when the cover finishes opening is handled first: it moves focus
/// on the page behind, and UIKit drops its own move into the cover. Focus then
/// stays on the covered page, and the remote drives what nobody can see.
struct RemoteCoverFocusOwner: UIViewControllerRepresentable {
    final class Controller: UIViewController {
        private var observer: NSObjectProtocol?
        override func loadView() { view = UIView(); view.backgroundColor = .clear; view.isUserInteractionEnabled = false }
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            guard observer == nil else { return }
            observer = NotificationCenter.default.addObserver(
                forName: UIFocusSystem.didUpdateNotification, object: nil, queue: .main
            ) { [weak self] _ in
                // Ask once this update is over, not from inside its report.
                DispatchQueue.main.async { self?.reclaimFocus() }
            }
            // A waiting press that moves nothing reports no update to act on.
            DispatchQueue.main.async { [weak self] in self?.reclaimFocus() }
        }
        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            if let observer { NotificationCenter.default.removeObserver(observer) }
            observer = nil
        }
        /// Only focus on the presenting page is taken back. A keyboard, an
        /// alert or a sheet opened from the cover keeps the focus it was given.
        private func reclaimFocus() {
            guard observer != nil else { return }
            var cover: UIViewController = self
            while let parent = cover.parent { cover = parent }
            guard let page = cover.presentingViewController, !cover.isBeingDismissed,
                  cover.presentedViewController == nil,
                  let focused = UIFocusSystem.focusSystem(for: cover)?.focusedItem,
                  page.contains(focused), !cover.contains(focused) else { return }
            // UIKit ignores a request from an environment that does not hold
            // focus, so the cover cannot ask. The page can, and UIKit resolves
            // its preferred focus to the cover it is presenting.
            page.setNeedsFocusUpdate()
            page.updateFocusIfNeeded()
        }
    }
    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) {}
}

extension View {
    /// For the content of a full-screen cover that opens with an animation.
    /// tvOS keeps the page behind every such cover in the window, an opaque
    /// one included, so a press as it finishes opening can leave focus there.
    func ownsCoverFocus() -> some View {
        background(RemoteCoverFocusOwner().allowsHitTesting(false).accessibilityHidden(true))
    }
}
#endif

/// An explicit owner marker authorizes only its actual UIKit presentation
/// chain. An unrelated sheet inside that cover is still blocked by the root.
struct RemoteOwnedPresentationProbe: UIViewRepresentable {
    let navigation: RemoteNavigationCoordinator
    let token: UUID
    let scope: String
    /// A tab's own page rather than something shown over one.
    var isTabPage = false
    final class Probe: UIView {
        var attach: ((UIView) -> Void)?
        override func didMoveToWindow() { super.didMoveToWindow(); if window != nil { attach?(self) } }
    }
    func makeUIView(context: Context) -> Probe {
        let view = Probe()
        view.attach = { marker in
            var responder: UIResponder? = marker
            while let current = responder, !(current is UIViewController) { responder = current.next }
            var controller = responder as? UIViewController
            var identifiers: Set<ObjectIdentifier> = []
            while let current = controller {
                identifiers.insert(ObjectIdentifier(current))
                controller = current.parent
            }
            navigation.attachPresentation(token, scope: scope, controllers: identifiers, isTabPage: isTabPage)
        }
        return view
    }
    func updateUIView(_ uiView: Probe, context: Context) { if uiView.window != nil { uiView.attach?(uiView) } }
    static func dismantleUIView(_ uiView: Probe, coordinator: ()) { uiView.attach = nil }
}

/// What a choice card covers. On tvOS both a page and the video get the same
/// right-hand side panel over a dimmed screen; the value still sizes the
/// touch platforms' card.
enum RemoteChoiceBackdrop { case page, video }

private struct RemoteChoiceBackdropKey: EnvironmentKey {
    static let defaultValue = RemoteChoiceBackdrop.page
}

extension EnvironmentValues {
    var remoteChoiceBackdrop: RemoteChoiceBackdrop {
        get { self[RemoteChoiceBackdropKey.self] }
        set { self[RemoteChoiceBackdropKey.self] = newValue }
    }
}

/// Native presentation, not a focus section: UIKit excludes the covered screen
/// from its focus environment. The marker admits companion commands only to
/// this exact controller chain; nested unrelated presentations remain fenced.
private struct RemoteChoicePresentation<Panel: View>: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Binding var isPresented: Bool
    #if os(tvOS)
    @State private var token = UUID()
    @State private var presentedScope: String?
    @State private var modalIdentity: UUID?
    #endif
    @Environment(\.encoreLayout) private var encoreLayout
    let scope: String
    let backdrop: RemoteChoiceBackdrop
    let onDismiss: () -> Void
    let panel: () -> Panel

    @ViewBuilder
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.fullScreenCover(isPresented: $isPresented, onDismiss: {
            navigation.detachPresentation(token)
            navigation.modalPresentationDismissed(scope: presentedScope ?? scope, identity: modalIdentity)
            presentedScope = nil
            onDismiss()
        }) {
            // Still a native cover, so UIKit keeps the covered screen out of
            // the focus environment; only its painting is transparent.
            // One right-hand side panel for every choice, page or video: the
            // covered screen dims and the panel pins to the trailing edge.
            ZStack(alignment: .trailing) {
                Color.black.opacity(encoreLayout ? EncoreSidePanelMetrics.dim : RemoteChoicePanelMetrics.coveredDim).ignoresSafeArea()
                if encoreLayout {
                    panel()
                        .environment(\.remoteChoiceBackdrop, backdrop)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
                } else {
                    panel()
                        .environment(\.remoteChoiceBackdrop, backdrop)
                        .padding(RemoteChoicePanelMetrics.edgeInset)
                        .ignoresSafeArea()
                }
            }
            .presentationBackground(.clear)
            .background(RemoteOwnedPresentationProbe(navigation: navigation, token: token, scope: scope))
            .ownsCoverFocus()
            .interactiveDismissDisabled()
            .remotePhysicalDirections()
            .onAppear { presentedScope = scope; modalIdentity = navigation.ownedModalIdentity }
            .modifier(RemoteChoiceExitAdapter(navigation: navigation))
        }
        #else
        content
            .overlay { if isPresented && !encoreLayout { panel() } }
            .encoreChoicePresentation(
                isPresented: Binding(get: { isPresented && encoreLayout }, set: { if !$0 { isPresented = false } }),
                scope: scope, onDismiss: onDismiss, panel: panel)
        #endif
    }
}

extension View {
    func remoteChoicePresentation<Panel: View>(
        isPresented: Binding<Bool>, scope: String, backdrop: RemoteChoiceBackdrop = .page,
        onDismiss: @escaping () -> Void = {},
        @ViewBuilder content: @escaping () -> Panel
    ) -> some View {
        modifier(RemoteChoicePresentation(isPresented: isPresented, scope: scope, backdrop: backdrop, onDismiss: onDismiss, panel: content))
    }
}

/// The house button: the same accent ring, lift and surface as every other
/// TV sheet and playback panel, in its compact size. Selection is a
/// persistent checkmark in the label, so focus and selection never share one
/// signal; the house style reports actual native focus for admission.
private struct RemoteChoiceRowStyle: ButtonStyle {
    @ViewBuilder
    func makeBody(configuration: Configuration) -> some View {
        #if os(tvOS)
        RemoteChoiceTVRow(configuration: configuration)
        #else
        // iPhone/iPad keep a plain touch row; the TV house style is tvOS-only.
        configuration.label
            .foregroundStyle(Palette.onBg)
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
            .background(Palette.surfaceHi, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .opacity(configuration.isPressed ? 0.7 : 1)
        #endif
    }
}

#if os(tvOS)
/// A side-panel row: plain text at rest, solid `Palette.onBg` with
/// `Palette.bg` ink when focused. Reports actual native focus for admission.
private struct RemoteChoiceTVRow: View {
    let configuration: ButtonStyle.Configuration
    @Environment(\.isFocused) private var isFocused
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        configuration.label
            .font(.system(size: RemoteChoicePanelMetrics.rowFontSize, weight: .semibold))
            .foregroundStyle(isFocused ? Palette.bg : Palette.onBg)
            .padding(.horizontal, 12)
            .frame(maxWidth: .infinity, minHeight: RemoteChoicePanelMetrics.rowHeight, alignment: .leading)
            .background(
                isFocused ? Palette.onBg : Color.clear,
                in: RoundedRectangle(cornerRadius: 18, style: .continuous)
            )
            .contentShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
            .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.02 : (configuration.isPressed ? 0.98 : 1)))
            .shadow(color: .black.opacity(isFocused ? 0.35 : 0), radius: 12, y: 6)
            .opacity(isEnabled ? 1 : 0.45)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
            .remoteNativeFocus(isFocused)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.08), value: configuration.isPressed)
    }
}
#endif

private extension View {
    @ViewBuilder
    func remoteChoiceDefaultFocus(_ preferred: Bool, in namespace: Namespace.ID) -> some View {
        #if os(tvOS)
        prefersDefaultFocus(preferred, in: namespace)
        #else
        self
        #endif
    }
    @ViewBuilder
    func remoteChoiceFocusScope(_ namespace: Namespace.ID) -> some View {
        #if os(tvOS)
        focusScope(namespace)
        #else
        self
        #endif
    }
}

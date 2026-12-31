import SwiftUI

#if os(iOS)
// Encore's containers on iPhone and iPad: a bottom pill, a top pill and a
// sidebar, and the sheet or popover every choice opens in. On Apple TV Encore
// uses Marquee's top bar (MarqueeTVTopBar) with its own tabs.

enum EncoreShellMetrics {
    static let sidebarKey = "plurx.encoreSidebar"
    static let bottomBarHeight: CGFloat = 60
    static let bottomBarMaximumWidth: CGFloat = 480
    /// What the bottom pill takes from a page: itself and the gap above it.
    static let bottomInset: CGFloat = bottomBarHeight + 8
    static let topBarHeight: CGFloat = 48
    static let topInset: CGFloat = topBarHeight + 16
    static let sidebarWidth: CGFloat = 272
    /// Below this a sidebar would leave the page too narrow to use.
    static let sidebarMinimumWidth: CGFloat = 700
    static let controlSize: CGFloat = 44
    static let sideMargin: CGFloat = 16
}

/// Which container a window gets, and the room it takes. Pure geometry: the
/// tab view underneath only moves, it is never replaced.
struct EncoreShellGeometry: Equatable {
    enum Style { case bottomPill, topPill, sidebar }
    let style: Style
    let offersSidebar: Bool

    static func usesBottomPill(phone: Bool, compact: Bool) -> Bool { phone || compact }

    init(phone: Bool, compact: Bool, width: CGFloat, sidebarOpen: Bool) {
        let bottom = Self.usesBottomPill(phone: phone, compact: compact)
        offersSidebar = !bottom && width >= EncoreShellMetrics.sidebarMinimumWidth
        style = bottom ? .bottomPill : (offersSidebar && sidebarOpen ? .sidebar : .topPill)
    }

    /// Width beside the page.
    var leading: CGFloat { style == .sidebar ? EncoreShellMetrics.sidebarWidth : 0 }

    /// Room over the page's edges; content still scrolls behind it.
    var contentInsets: UIEdgeInsets {
        switch style {
        case .bottomPill: return UIEdgeInsets(top: 0, left: 0, bottom: EncoreShellMetrics.bottomInset, right: 0)
        case .topPill: return UIEdgeInsets(top: EncoreShellMetrics.topInset, left: 0, bottom: 0, right: 0)
        case .sidebar: return .zero
        }
    }
}

extension EncoreShellGeometry {
    /// Where the chrome itself is; everything else belongs to the page.
    func chromeFrame(in bounds: CGRect) -> CGRect {
        switch style {
        case .bottomPill: return bounds.divided(atDistance: EncoreShellMetrics.bottomBarHeight, from: .maxYEdge).slice
        case .topPill: return bounds.divided(atDistance: EncoreShellMetrics.topInset, from: .minYEdge).slice
        case .sidebar: return bounds.divided(atDistance: EncoreShellMetrics.sidebarWidth, from: .minXEdge).slice
        }
    }
}

/// iOS 17's container hosts the chrome in a view of its own, over the whole
/// window, and a hosting view takes every touch inside it. Touches off the
/// chrome go to the page. (From iOS 18 one SwiftUI tree holds both.)
final class EncorePageTouches: UIView {
    var page: (CGPoint) -> UIView? = { _ in nil }
    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        if let page = page(point) { return page.hitTest(convert(point, to: page), with: event) }
        return super.hitTest(point, with: event)
    }
}

struct EncoreNavigationChrome: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage(EncoreShellMetrics.sidebarKey) private var sidebarOpen = false
    let attention: Int
    let select: (HomeTab) -> Void
    let selectSource: (LibraryCollection) -> Void

    var body: some View {
        GeometryReader { geometry in
            let shell = EncoreShellGeometry(phone: HomeTab.usesPhoneBar, compact: horizontalSizeClass == .compact,
                                            width: geometry.size.width, sidebarOpen: sidebarOpen)
            switch shell.style {
            case .bottomPill:
                bottomPill.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                    .background(alignment: .bottom) { bottomFade }
            case .topPill: topBar(shell).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            case .sidebar: sidebar.frame(width: EncoreShellMetrics.sidebarWidth)
            }
        }
        .environment(\.remoteNavigationScope, navigation.rootScope)
        // The bar has a fixed height; past this its labels would be cut.
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
    }

    /// The tab the viewer is on goes back to its first page, as the system's
    /// tab bar does.
    private func open(_ tab: HomeTab) {
        if tab == navigation.selectedTab {
            guard !(navigation.paths[tab] ?? []).isEmpty else { return }
            navigation.paths[tab] = []
            navigation.synchronizeRoute()
        } else { select(tab) }
    }

    // MARK: iPhone

    private var bottomPill: some View {
        HStack(spacing: 0) {
            ForEach(EncoreNavigation.phoneTabs(model.features), id: \.self) { tab in
                let selected = navigation.selectedTab == tab
                Button { open(tab) } label: {
                    VStack(spacing: 3) {
                        Image(systemName: tab.symbol).font(.system(size: 19, weight: .medium)).frame(height: 22)
                        Text(tab.title).font(.caption2.weight(selected ? .semibold : .medium))
                            .lineLimit(1).minimumScaleFactor(0.7)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .foregroundStyle(selected ? Palette.tint : Palette.muted)
                    .background { if selected { Capsule().fill(Palette.surfaceHi) } }
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .modifier(EncoreTabTraits(tab: tab, selected: selected))
            }
        }
        .padding(5)
        .frame(height: EncoreShellMetrics.bottomBarHeight)
        .modifier(EncoreFloatingSurface())
        .frame(maxWidth: EncoreShellMetrics.bottomBarMaximumWidth)
        .padding(.horizontal, EncoreShellMetrics.sideMargin)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("encore-tab-pill")
    }

    /// The page goes dark under the pill, so a card passing behind it never
    /// reads as part of it.
    private var bottomFade: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 0)
            LinearGradient(stops: [.init(color: Palette.bg.opacity(0), location: 0), .init(color: Palette.bg.opacity(0.92), location: 0.7),
                                   .init(color: Palette.bg, location: 1)], startPoint: .top, endPoint: .bottom)
                .frame(height: 112)
        }
        .ignoresSafeArea(edges: .bottom)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    // MARK: iPad

    private func topBar(_ shell: EncoreShellGeometry) -> some View {
        ZStack {
            HStack(spacing: 12) {
                if shell.offersSidebar { sidebarToggle(opens: true) }
                Spacer()
                Button { open(.search) } label: { EncoreRoundLabel(symbol: "magnifyingglass", selected: navigation.selectedTab == .search) }
                    .buttonStyle(.plain)
                    .modifier(EncoreTabTraits(tab: .search, selected: navigation.selectedTab == .search))
                EncoreProfileMenu(attention: attention, open: select)
            }
            HStack(spacing: 2) {
                ForEach(EncoreNavigation.tabletTabs(model.features), id: \.self) { tab in
                    let selected = navigation.selectedTab == tab
                    Button { open(tab) } label: {
                        Text(tab.title).font(.callout.weight(selected ? .semibold : .medium)).lineLimit(1).fixedSize()
                            .padding(.horizontal, 18).frame(minWidth: 44, maxHeight: .infinity)
                            .foregroundStyle(selected ? Palette.tint : Palette.onBg)
                            .background { if selected { Capsule().fill(Palette.surfaceHi) } }
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                    .modifier(EncoreTabTraits(tab: tab, selected: selected))
                }
            }
            .padding(2)
            .frame(height: EncoreShellMetrics.topBarHeight)
            .modifier(EncoreFloatingSurface())
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("encore-tab-pill")
        }
        .padding(.horizontal, EncoreMetrics.widePageMargin)
        .padding(.top, 8)
    }

    private func sidebarToggle(opens: Bool) -> some View {
        Button { withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.2)) { sidebarOpen = opens } } label: {
            EncoreRoundLabel(symbol: "sidebar.leading", selected: false)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(opens ? "Show sidebar" : "Hide sidebar")
        .accessibilityIdentifier("encore-sidebar-toggle")
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("cinema").font(.title3.bold()).foregroundStyle(Palette.onBg)
                Spacer()
                sidebarToggle(opens: false)
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(EncoreNavigation.tabletTabs(model.features) + [.search], id: \.self) { row($0) }
                    let sources = model.libraryCollections(grouping: .share)
                    if !sources.isEmpty {
                        heading("Your libraries")
                        ForEach(sources) { source in
                            sidebarRow(source.title, symbol: Self.symbol(source.kind), selected: openSource == source.id) { selectSource(source) }
                                .accessibilityIdentifier("encore-source-" + source.id)
                        }
                    }
                    heading("Saved")
                    ForEach(EncoreNavigation.profileTabs(model.features).filter { $0 != .settings }, id: \.self) { row($0) }
                }
                .padding(.horizontal, 12).padding(.bottom, 12)
            }
            Divider().overlay(Palette.outline)
            row(.settings).padding(12)
        }
        .frame(maxHeight: .infinity)
        .background(Palette.surface.ignoresSafeArea())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("encore-sidebar")
    }

    /// The library whose page is open, so its own row is the marked one.
    private var openSource: String? {
        guard navigation.selectedTab == .libraries, case .collection(let library) = navigation.paths[.libraries]?.first,
              library.id.hasPrefix("share:") else { return nil }
        return library.id
    }

    private static func symbol(_ kind: String) -> String {
        switch kind {
        case "movie": return "film"
        case "show": return "tv.inset.filled"
        case "book": return "book"
        case "home": return "video"
        default: return "folder"
        }
    }

    private func heading(_ text: String) -> some View {
        Text(text).font(.footnote.weight(.semibold)).foregroundStyle(Palette.muted)
            .padding(.horizontal, 12).padding(.top, 18).padding(.bottom, 4)
            .accessibilityAddTraits(.isHeader)
    }

    private func row(_ tab: HomeTab) -> some View {
        let selected = navigation.selectedTab == tab && (tab != .libraries || openSource == nil)
        return sidebarRow(tab.title, symbol: tab.symbol, selected: selected,
                          badge: tab == .recordings ? attention : 0) { open(tab) }
            .modifier(EncoreTabTraits(tab: tab, selected: selected, attention: tab == .recordings ? attention : 0))
    }

    private func sidebarRow(_ title: String, symbol: String, selected: Bool, badge: Int = 0, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: symbol).frame(width: 24)
                Text(title).lineLimit(2).multilineTextAlignment(.leading)
                Spacer(minLength: 0)
                if badge > 0 { RecordingAttentionBadge(count: badge).frame(width: 28, height: 22) }
            }
            .font(.body.weight(selected ? .semibold : .regular))
            .foregroundStyle(selected ? Palette.tint : Palette.onBg)
            .padding(.horizontal, 12)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .background { if selected { RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Palette.surfaceHi) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

private struct EncoreTabTraits: ViewModifier {
    let tab: HomeTab
    let selected: Bool
    var attention = 0
    func body(content: Content) -> some View {
        content
            .accessibilityLabel(attention > 0 ? "\(tab.title), \(attention) need attention" : tab.title)
            .accessibilityIdentifier("viewer-tab-" + tab.title)
            .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

private struct EncoreFloatingSurface: ViewModifier {
    func body(content: Content) -> some View {
        content
            .background(Palette.surface, in: Capsule())
            .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
            .shadow(color: .black.opacity(0.28), radius: 14, y: 5)
    }
}

struct EncoreRoundLabel: View {
    let symbol: String
    let selected: Bool
    var body: some View {
        Image(systemName: symbol).font(.system(size: 17, weight: .semibold))
            .foregroundStyle(selected ? Palette.tint : Palette.onBg)
            .frame(width: EncoreShellMetrics.controlSize, height: EncoreShellMetrics.controlSize)
            .background(selected ? Palette.surfaceHi : Palette.surface, in: Circle())
            .overlay { Circle().stroke(Palette.outline, lineWidth: 1) }
            .contentShape(Circle())
    }
}

// MARK: - Profile

/// Recordings, Downloads and Settings.
struct EncoreProfileMenu: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let attention: Int
    /// In a navigation bar the system draws the button's surface.
    var inBar = false
    let open: (HomeTab) -> Void

    var body: some View {
        let tabs = EncoreNavigation.profileTabs(model.features)
        Menu {
            ForEach(tabs, id: \.self) { tab in
                Button { open(tab) } label: {
                    Label(tab == .recordings && attention > 0 ? "Recordings · \(attention)" : tab.title, systemImage: tab.symbol)
                }
            }
        } label: {
            Group {
                if inBar { Image(systemName: "person.fill") }
                else { EncoreRoundLabel(symbol: "person.fill", selected: tabs.contains(navigation.selectedTab)) }
            }
                .overlay(alignment: .topTrailing) {
                    if attention > 0 {
                        Circle().fill(StatusPalette.color(.danger)).frame(width: 10, height: 10).accessibilityHidden(true)
                    }
                }
        }
        .accessibilityLabel(attention > 0 ? "Profile, \(attention) recordings need attention" : "Profile")
        .accessibilityIdentifier("encore-profile")
    }
}

/// The profile button in a tab's own header, where the pill is at the bottom.
/// Its pages open over the tab, so Back returns and the pill stays as it is.
struct EncoreProfileButton: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject private var dvr = DvrController.shared
    let root: HomeTab
    var inBar = false

    var body: some View {
        if EncoreShellGeometry.usesBottomPill(phone: HomeTab.usesPhoneBar, compact: horizontalSizeClass == .compact) {
            EncoreProfileMenu(attention: model.features.recordings ? (dvr.overview?.counts.attention ?? 0) : 0, inBar: inBar) { tab in
                guard navigation.selectedTab == root else { return }
                navigation.navigate(to: .page(tab))
            }
        }
    }
}

/// The button in a root's navigation bar: Live TV, Channels and Search. Declare
/// it last, so it sits at the edge. Home and Libraries draw their own header.
struct EncoreProfileToolbarItem: ToolbarContent {
    let encore: Bool
    let root: HomeTab
    var body: some ToolbarContent {
        if encore { ToolbarItem(placement: .topBarTrailing) { EncoreProfileButton(root: root, inBar: true) } }
    }
}

// MARK: - Choices

private struct EncoreChoiceHeightKey: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// Encore's list of choices: a title, 44 pt rows and a tick on the current one.
struct EncoreChoiceList<Rows: View>: View {
    let title: String
    var note: String? = nil
    var tabs: EncorePanelTabs? = nil
    @ViewBuilder let rows: Rows

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Text(title).font(.headline).foregroundStyle(Palette.onBg)
                    .padding(.horizontal, 20).padding(.top, 22).padding(.bottom, 8)
                    .accessibilityAddTraits(.isHeader)
                if let note { Text(note).font(.subheadline).foregroundStyle(Palette.muted).padding(.horizontal, 20).padding(.bottom, 8) }
                if let tabs { EncoreChoiceSegments(tabs: tabs).padding(.horizontal, 20).padding(.bottom, 6) }
                rows
            }
            .padding(.bottom, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background {
                GeometryReader { Color.clear.preference(key: EncoreChoiceHeightKey.self, value: $0.size.height) }
            }
        }
        .scrollBounceBehavior(.basedOnSize)
    }
}

/// Names a group of choices in the sheet.
struct EncoreChoiceHeading: View {
    let text: String
    var body: some View {
        Text(text).font(.footnote.weight(.semibold)).foregroundStyle(Palette.muted)
            .padding(.horizontal, 20).padding(.top, 14).padding(.bottom, 2)
            .accessibilityAddTraits(.isHeader)
    }
}

/// The lists one sheet or popover holds: `Audio · Subtitles · Version`.
private struct EncoreChoiceSegments: View {
    let tabs: EncorePanelTabs
    var body: some View {
        HStack(spacing: 2) {
            ForEach(tabs.tabs) { tab in
                let selected = tab.id == tabs.selected
                Button { tabs.select(tab.id) } label: {
                    Text(tab.label).font(.subheadline.weight(selected ? .semibold : .medium))
                        .lineLimit(1).minimumScaleFactor(0.7)
                        .foregroundStyle(selected ? Palette.onBg : Palette.muted)
                        .frame(maxWidth: .infinity, minHeight: 40)
                        .background { if selected { RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Palette.surfaceHi) } }
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(selected ? .isSelected : [])
                .accessibilityIdentifier(EncorePanelTabs.key(tab.id))
                .remoteControl(EncorePanelTabs.key(tab.id), label: tab.label) { tabs.select(tab.id) }
            }
        }
        .padding(2)
        .background(Palette.bg, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

struct EncoreChoiceRow: View {
    let label: String
    var detail: String?
    let selected: Bool
    var isLast = false
    /// What the row is set to now: `On`, `Off`, `1080p`.
    var value: String? = nil
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(label).foregroundStyle(Palette.onBg)
                    if let detail { Text(detail).font(.footnote).foregroundStyle(Palette.muted) }
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: 12)
                if let value { Text(value).foregroundStyle(Palette.muted) }
                if selected {
                    Image(systemName: "checkmark").font(.body.weight(.semibold)).foregroundStyle(Palette.tint)
                        .accessibilityHidden(true)
                }
            }
            .padding(.horizontal, 20).padding(.vertical, 8)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .overlay(alignment: .bottom) { if !isLast { Palette.outline.frame(height: 0.5).padding(.leading, 20) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// How Encore presents a choice: a bottom sheet on iPhone and in a narrow
/// window, a popover on the control that opened it on iPad.
enum EncoreChoicePresentationMetrics {
    /// Narrower than every phone held upright.
    static let sheetMinimumWidth: CGFloat = 340
    static let popoverWidth: CGFloat = 320
    static let popoverMaximumHeight: CGFloat = 480

    static func isPopover(phone: Bool, compact: Bool) -> Bool { !phone && !compact }

    /// The opener in the presenter's own space; the middle of the page when
    /// the opener is not a control the page knows.
    static func anchor(opener: CGRect?, presenter: CGRect) -> CGRect {
        guard let opener, presenter.intersects(opener) || presenter.contains(opener) else {
            return CGRect(x: presenter.width / 2, y: presenter.height / 2, width: 1, height: 1)
        }
        return opener.offsetBy(dx: -presenter.minX, dy: -presenter.minY)
    }
}

private struct EncoreChoicePresentation<Panel: View>: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Binding var isPresented: Bool
    @State private var token = UUID()
    @State private var presentedScope: String?
    @State private var modalIdentity: UUID?
    @State private var presenter = CGRect.zero
    @State private var height: CGFloat = 0
    let scope: String
    let onDismiss: () -> Void
    let panel: () -> Panel

    private var popover: Bool {
        EncoreChoicePresentationMetrics.isPopover(phone: HomeTab.usesPhoneBar, compact: horizontalSizeClass == .compact)
    }

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { presenter = $0 }
            .popover(isPresented: $isPresented,
                     attachmentAnchor: .rect(.rect(EncoreChoicePresentationMetrics.anchor(
                        opener: navigation.modalOpenerFrame, presenter: presenter)))) {
                sized
                    .presentationCompactAdaptation(horizontal: .sheet, vertical: .sheet)
                    .presentationBackground(Palette.surface)
                    .background(RemoteOwnedPresentationProbe(navigation: navigation, token: token, scope: scope))
                    .onAppear { presentedScope = scope; modalIdentity = navigation.ownedModalIdentity }
                    .onDisappear {
                        navigation.detachPresentation(token)
                        navigation.modalPresentationDismissed(scope: presentedScope ?? scope, identity: modalIdentity)
                        presentedScope = nil
                        onDismiss()
                    }
            }
    }

    @ViewBuilder private var sized: some View {
        let measured = panel().onPreferenceChange(EncoreChoiceHeightKey.self) { height = $0 }
        if popover {
            measured.frame(width: EncoreChoicePresentationMetrics.popoverWidth,
                           height: height > 0 ? min(height, EncoreChoicePresentationMetrics.popoverMaximumHeight) : nil)
        } else {
            measured
                // A phone on its side fits the sheet to its content, so a short
                // list needs a width to ask for.
                .frame(minWidth: EncoreChoicePresentationMetrics.sheetMinimumWidth, maxWidth: .infinity,
                       maxHeight: .infinity, alignment: .top)
                // As tall as its rows; the system stops it at the top of the
                // screen, and a longer list scrolls. A panel of another kind
                // has no measured height and opens at half.
                .presentationDetents(height > 0 ? [.height(height)] : [.medium, .large])
                .presentationDragIndicator(.visible)
        }
    }
}

extension View {
    /// The one presenter for an Encore choice on iPhone and iPad. Pages reach
    /// it through `remoteChoicePresentation`; a control that has no remote
    /// scope of its own can call it directly.
    func encoreChoicePresentation<Panel: View>(
        isPresented: Binding<Bool>, scope: String, onDismiss: @escaping () -> Void = {},
        @ViewBuilder panel: @escaping () -> Panel
    ) -> some View {
        modifier(EncoreChoicePresentation(isPresented: isPresented, scope: scope, onDismiss: onDismiss, panel: panel))
    }
}
#endif

import SwiftUI
import UIKit

/// The presentation boundary is independent of chrome. Each visited root gets
/// one hosting controller for this profile's lifetime, including implicit pushes
/// and sheet presenters. Geometry changes only alter frames, never containment.
@MainActor
final class ViewerDestinationController: UIViewController {
    private(set) var hosts: [HomeTab: UIHostingController<AnyView>] = [:]
    private(set) var activeTab: HomeTab?
    private(set) var chrome: UIHostingController<AnyView>?
    private var header: UIHostingController<AnyView>?
    var layout: ViewerLayout = .standard
    var expanded = false
    var chromeFocusRequested = false
    var accessibilityNavigation = false
    /// The open tab is showing a page it was sent to.
    var navigationIsPushed = false
    /// Encore's sidebar on a tablet. The pages move over for it.
    var encoreSidebarOpen = false
    var makeRoot: ((HomeTab) -> AnyView)?

    override func loadView() {
        #if os(iOS)
        let root = EncorePageTouches()
        root.page = { [weak self] point in
            guard let self, self.layout == .encore, let encore = self.encoreGeometry,
                  !encore.chromeFrame(in: self.view.bounds.inset(by: self.view.safeAreaInsets)).contains(point) else { return nil }
            return self.activeHost?.view
        }
        view = root
        #else
        view = UIView()
        #endif
        view.backgroundColor = .clear
    }
    #if os(iOS)
    private var encoreGeometry: EncoreShellGeometry?
    #endif
    override var shouldAutomaticallyForwardAppearanceMethods: Bool { false }
    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        activeHost?.beginAppearanceTransition(true, animated: animated)
        chrome?.beginAppearanceTransition(true, animated: animated)
        header?.beginAppearanceTransition(true, animated: animated)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        activeHost?.endAppearanceTransition(); chrome?.endAppearanceTransition(); header?.endAppearanceTransition()
    }
    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        activeHost?.beginAppearanceTransition(false, animated: animated)
        chrome?.beginAppearanceTransition(false, animated: animated)
        header?.beginAppearanceTransition(false, animated: animated)
    }
    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        activeHost?.endAppearanceTransition(); chrome?.endAppearanceTransition(); header?.endAppearanceTransition()
    }
    private var activeHost: UIHostingController<AnyView>? { activeTab.flatMap { hosts[$0] } }

    func select(_ tab: HomeTab) {
        guard tab != activeTab else { return }
        let appearing = view.window != nil
        if let old = activeHost {
            if appearing { old.beginAppearanceTransition(false, animated: false) }
            old.willMove(toParent: nil)
            old.view.removeFromSuperview()
            old.removeFromParent()
            if appearing { old.endAppearanceTransition() }
        }
        let host: UIHostingController<AnyView>
        if let existing = hosts[tab] { host = existing }
        else {
            guard let root = makeRoot?(tab) else { return }
            host = UIHostingController(rootView: root)
            host.view.backgroundColor = .clear
            hosts[tab] = host
        }
        activeTab = tab
        addChild(host)
        if appearing { host.beginAppearanceTransition(true, animated: false) }
        view.insertSubview(host.view, at: 0)
        host.didMove(toParent: self)
        if appearing { host.endAppearanceTransition() }
        view.setNeedsLayout()
    }

    func updateChrome(_ content: AnyView, header headerContent: AnyView) {
        if let chrome { chrome.rootView = content }
        else { chrome = install(content) }
        if let header { header.rootView = headerContent }
        else { header = install(headerContent) }
        view.setNeedsLayout()
    }
    private func install(_ content: AnyView) -> UIHostingController<AnyView> {
        let host = UIHostingController(rootView: content)
        host.view.backgroundColor = .clear
        addChild(host); view.addSubview(host.view); host.didMove(toParent: self)
        return host
    }
    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let bounds = view.bounds.inset(by: view.safeAreaInsets)
        #if os(iOS)
        let owner = activeHost
        if layout == .encore {
            let encore = EncoreShellGeometry(phone: HomeTab.usesPhoneBar,
                                             compact: traitCollection.horizontalSizeClass == .compact, width: bounds.width,
                                             sidebarOpen: encoreSidebarOpen)
            encoreGeometry = encore
            header?.view.isHidden = true
            chrome?.view.frame = bounds
            owner?.additionalSafeAreaInsets = encore.contentInsets
            owner?.view.frame = CGRect(x: view.bounds.minX + encore.leading, y: view.bounds.minY,
                                       width: view.bounds.width - encore.leading, height: view.bounds.height)
            return
        }
        if owner?.additionalSafeAreaInsets != .zero { owner?.additionalSafeAreaInsets = .zero }
        #endif
        #if os(tvOS)
        chrome?.view.isHidden = layout == .encore && navigationIsPushed
        if layout == .encore {
            // The page has the whole screen, for its artwork and its rows, and
            // keeps its own content below the bar. Home's artwork is behind
            // the bar, and a page above a tab's first has no bar.
            header?.view.isHidden = true
            chrome?.view.frame = CGRect(x: bounds.minX, y: bounds.minY, width: bounds.width, height: MarqueeTVMetrics.barHeight)
            let covered = navigationIsPushed || activeTab == .home ? 0 : MarqueeTVMetrics.barHeight + MarqueeTVMetrics.barGap
            activeHost?.additionalSafeAreaInsets = UIEdgeInsets(top: covered, left: 0, bottom: 0, right: 0)
            activeHost?.view.frame = view.bounds
            return
        }
        if activeHost?.additionalSafeAreaInsets != .zero { activeHost?.additionalSafeAreaInsets = .zero }
        let rail = layout == .meridian
        let railWidth: CGFloat = expanded ? 232 : 88
        let barHeight: CGFloat = layout.isMarqueeFamily ? MarqueeTVMetrics.barHeight : 80
        #else
        let rail = bounds.width >= 600
        let railWidth: CGFloat = layout != .meridian ? 288 : (bounds.width >= 1100 ? 232 : 88)
        let barHeight: CGFloat = accessibilityNavigation ? 96 : 72
        #endif
        header?.view.isHidden = !rail || layout != .meridian
        header?.view.isUserInteractionEnabled = !expanded
        header?.view.accessibilityElementsHidden = expanded
        if rail {
            chrome?.view.frame = CGRect(x: bounds.minX, y: bounds.minY, width: railWidth, height: bounds.height)
            let headerHeight: CGFloat = layout == .meridian ? 64 : 0
            header?.view.frame = CGRect(x: bounds.minX + railWidth, y: bounds.minY, width: bounds.width - railWidth, height: headerHeight)
            activeHost?.view.frame = CGRect(x: bounds.minX + railWidth, y: bounds.minY + headerHeight, width: bounds.width - railWidth, height: bounds.height - headerHeight)
        } else {
            #if os(tvOS)
            chrome?.view.frame = CGRect(x: bounds.minX, y: bounds.minY, width: bounds.width, height: barHeight)
            activeHost?.view.frame = CGRect(x: bounds.minX, y: bounds.minY + barHeight, width: bounds.width, height: bounds.height - barHeight)
            #else
            chrome?.view.frame = CGRect(x: bounds.minX, y: bounds.maxY - barHeight, width: bounds.width, height: barHeight)
            activeHost?.view.frame = CGRect(x: bounds.minX, y: bounds.minY, width: bounds.width, height: bounds.height - barHeight)
            #endif
            header?.view.frame = .zero
        }
    }
    override var preferredFocusEnvironments: [UIFocusEnvironment] {
        if expanded || (layout == .meridian && chromeFocusRequested), let chrome { return [chrome] }
        return activeHost.map { [$0] } ?? []
    }
}

struct LegacyViewerDestinationHost: UIViewControllerRepresentable {
    let selection: HomeTab
    let layout: ViewerLayout
    let expanded: Bool
    let chromeFocusRequested: Bool
    let accessibilityNavigation: Bool
    let navigationIsPushed: Bool
    let panelDismissed: () -> Void
    let root: (HomeTab) -> AnyView
    let chrome: AnyView
    let header: AnyView
    #if os(iOS)
    // Read here, so that opening the sidebar lays the pages out again.
    @AppStorage(EncoreShellMetrics.sidebarKey) private var encoreSidebarOpen = false
    #endif
    func makeUIViewController(context: Context) -> ViewerDestinationController {
        let controller = ViewerDestinationController()
        controller.makeRoot = root
        return controller
    }
    func updateUIViewController(_ controller: ViewerDestinationController, context: Context) {
        controller.layout = layout
        controller.accessibilityNavigation = accessibilityNavigation
        controller.navigationIsPushed = navigationIsPushed
        #if os(iOS)
        controller.encoreSidebarOpen = encoreSidebarOpen
        #endif
        let changedExpansion = controller.expanded != expanded
        controller.expanded = expanded
        let changedFocusRequest = controller.chromeFocusRequested != chromeFocusRequested
        controller.chromeFocusRequested = chromeFocusRequested
        controller.hosts[selection]?.view.isUserInteractionEnabled = !expanded
        controller.hosts[selection]?.view.accessibilityElementsHidden = expanded
        controller.makeRoot = root
        for (tab, host) in controller.hosts { host.rootView = root(tab) }
        controller.select(selection)
        controller.hosts[selection]?.view.isUserInteractionEnabled = !expanded
        controller.hosts[selection]?.view.accessibilityElementsHidden = expanded
        controller.updateChrome(chrome, header: header)
        if changedExpansion && !expanded {
            Task { @MainActor in
                await Task.yield()
                panelDismissed()
            }
        }
        if changedExpansion || changedFocusRequest { controller.setNeedsFocusUpdate() }
    }
}

extension HomeTab {
    var title: String {
        switch self {
        case .home: return "Home"
        case .libraries: return "Libraries"
        case .movies: return "Movies"
        case .shows: return "Shows"
        case .liveTv: return "Live TV"
        case .recordings: return "Recordings"
        case .libraryChannels: return "Channels"
        case .search: return "Search"
        case .downloads: return "Downloads"
        case .settings: return "Settings"
        }
    }
    var symbol: String {
        switch self {
        case .home: return "house"
        case .libraries: return "rectangle.stack"
        case .movies: return "film"
        case .shows: return "tv.inset.filled"
        case .liveTv: return "tv"
        case .recordings: return "record.circle"
        case .libraryChannels: return "play.rectangle.on.rectangle"
        case .search: return "magnifyingglass"
        case .downloads: return "arrow.down.circle"
        case .settings: return "gearshape"
        }
    }
    /// A phone's tab bar holds five. Past that the system folds the rest into
    /// a "More" list, which buried Search and Settings two taps down.
    static let phoneBarLimit = 5

    @MainActor static var usesPhoneBar: Bool { UIDevice.current.userInterfaceIdiom == .phone }

    /// The destinations with no entry of their own in a phone's bar; the gear
    /// on Home and Libraries opens them. Empty while everything fits.
    static func behindPhoneGear(visible: [HomeTab]) -> [HomeTab] {
        guard visible.count > phoneBarLimit else { return [] }
        return visible.filter { [.recordings, .downloads, .settings].contains($0) }
    }

    /// What a phone's bar shows. A destination opened from the gear is shown
    /// while it is selected, because a tab with no entry cannot be selected;
    /// it takes Channels' place, so the bar stays at five and keeps Search.
    static func phoneBar(visible: [HomeTab], selection: HomeTab) -> [HomeTab] {
        let behind = behindPhoneGear(visible: visible)
        var bar = visible.filter { !behind.contains($0) || $0 == selection }
        if bar.count > phoneBarLimit { bar.removeAll { $0 == .libraryChannels } }
        return bar
    }

    static var viewerTabs: [HomeTab] {
        #if os(iOS)
        return [.home, .libraries, .liveTv, .recordings, .libraryChannels, .search, .downloads, .settings]
        #else
        return [.home, .libraries, .liveTv, .recordings, .libraryChannels, .search, .settings]
        #endif
    }
}

struct ViewerNavigationChrome: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let expanded: Bool
    let recordingsAttention: Int
    let togglePanel: () -> Void
    let select: (HomeTab) -> Void
    let selectSource: (LibraryCollection) -> Void

    private var attention: Int { model.features.recordings ? max(0, recordingsAttention) : 0 }
    private func menuTitle(_ tab: HomeTab) -> String {
        tab == .recordings && attention > 0 ? "Recordings · \(attention) need attention" : tab.title
    }
    private var tabs: [HomeTab] { HomeTab.viewerTabs.filter { $0.isVisible(model.features) } }
    @ViewBuilder var body: some View {
        #if os(tvOS)
        if model.layout.isMarqueeFamily {
            MarqueeTVTopBar(tabs: model.layout == .encore ? model.encoreTelevisionTabs : tabs,
                            selected: navigation.selectedTab, attention: attention, select: select,
                            focusRequest: navigation.tabFocusRevision, goHome: { navigation.selectedTab = .home })
                .environment(\.remoteNavigationScope, navigation.rootScope)
        } else { railOrBar }
        #else
        if model.layout == .encore {
            EncoreNavigationChrome(attention: attention, select: select, selectSource: selectSource)
        } else { railOrBar }
        #endif
    }

    private var railOrBar: some View {
        GeometryReader { geometry in
            #if os(tvOS)
            let rail = model.layout == .meridian
            #else
            let rail = geometry.size.height > geometry.size.width
            #endif
            Group {
                if rail {
                    if model.layout != .meridian {
                        List {
                            Section("Cinema") {
                                ForEach(tabs, id: \.self) { tab in
                                    Button { select(tab) } label: {
                                        HStack {
                                            Label(tab.title, systemImage: tab.symbol)
                                            Spacer()
                                            if tab == .recordings && attention > 0 { RecordingAttentionBadge(count: attention).frame(width: 28, height: 22) }
                                        }.frame(minHeight: 44)
                                    }
                                    .accessibilityIdentifier("viewer-tab-" + tab.title)
                                    .accessibilityAddTraits(navigation.selectedTab == tab ? .isSelected : [])
                                    .listRowBackground(navigation.selectedTab == tab ? Palette.accent.opacity(0.15) : Palette.surface)
                                }
                            }
                        }
                        #if os(iOS)
                        .listStyle(.sidebar)
                        .scrollContentBackground(.hidden)
                        #endif
                        .accessibilityIdentifier("standard-native-sidebar")
                    } else {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 12) {
                            #if os(tvOS)
                            Button(action: togglePanel) {
                                Label(expanded ? "Close navigation" : "Open navigation", systemImage: "sidebar.left")
                                    .labelStyle(.iconOnly).frame(minWidth: 48, minHeight: 48)
                            }
                            .accessibilityIdentifier("meridian-navigation-toggle")
                            .remoteControl(expanded ? "choice:close" : RemoteNavigationCoordinator.viewerNavigationOpener,
                                label: expanded ? "Close navigation" : "Open navigation", activate: togglePanel)
                            .environment(\.remoteNavigationScope, expanded ? RemoteNavigationCoordinator.viewerNavigationScope : navigation.rootScope)
                            .id(expanded ? RemoteNavigationCoordinator.viewerNavigationScope : navigation.rootScope)
                            #else
                            Text(geometry.size.width > 120 ? "cinema" : "C")
                                .font(.title2.bold()).foregroundStyle(Palette.accent).padding(.vertical, 16)
                            #endif
                            ForEach(tabs, id: \.self) { tab in
                                if expanded {
                                    destination(tab, labels: geometry.size.width > 120)
                                        .remoteControl("choice:tab:" + tab.title, label: tab.title) { select(tab) }
                                } else { destination(tab, labels: geometry.size.width > 120) }
                            }
                            if geometry.size.width > 120 {
                                Divider().overlay(Palette.outline)
                                Text("LIBRARIES").font(.caption.bold()).foregroundStyle(Palette.muted)
                                ForEach(model.libraryCollections(grouping: .share)) { source in
                                    Button { selectSource(source) } label: {
                                        Label(source.title, systemImage: "folder").lineLimit(2)
                                            .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
                                    }
                                    .accessibilityIdentifier("meridian-source-" + source.id)
                                    .remoteControl("choice:source:" + source.id, label: source.title) { selectSource(source) }
                                }
                            }
                        }.padding(12)
                    }
                    }
                } else {
                    HStack(spacing: 4) {
                        if model.layout == .meridian {
                            ForEach([HomeTab.home, .libraries, .search], id: \.self) { destination($0, labels: true, compact: true) }
                            Menu {
                                ForEach(tabs.filter { ![.home, .libraries, .search].contains($0) }, id: \.self) { tab in
                                    Button { select(tab) } label: { Label(menuTitle(tab), systemImage: tab.symbol) }
                                        .accessibilityLabel(menuTitle(tab))
                                }
                            } label: {
                                VStack(spacing: 4) {
                                    Image(systemName: "ellipsis").font(.system(size: 20))
                                    Text("More").font(.caption2.weight(.semibold)).lineLimit(1)
                                }
                                .frame(maxWidth: .infinity, minHeight: 56)
                            }
                            .overlay(alignment: .topTrailing) {
                                if attention > 0 { RecordingAttentionBadge(count: attention).frame(width: 24, height: 20) }
                            }
                            .accessibilityLabel(attention > 0 ? "More, \(attention) recordings need attention" : "More")
                            .accessibilityIdentifier("meridian-more")
                        } else {
                            #if os(tvOS)
                            ForEach(tabs, id: \.self) { destination($0, labels: true) }
                            #else
                            ForEach(tabs.prefix(4), id: \.self) { destination($0, labels: true) }
                            Menu {
                                ForEach(Array(tabs.dropFirst(4)), id: \.self) { tab in
                                    Button { select(tab) } label: { Label(menuTitle(tab), systemImage: tab.symbol) }
                                        .accessibilityLabel(menuTitle(tab))
                                }
                            } label: { Label("More", systemImage: "ellipsis").frame(minWidth: 48, minHeight: 48) }
                            #endif
                        }
                    }.padding(.horizontal, 8)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Palette.surface)
            .foregroundStyle(Palette.onBg)
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
            .environment(\.remoteNavigationScope, RemoteNavigationCoordinator.viewerNavigationScope)
            #if os(tvOS)
            .background {
                if expanded {
                    RemoteChoiceFocusReadiness {
                        enterPanel()
                    }
                }
            }
            .onChange(of: model.features) { _, _ in if expanded { enterPanel() } }
            .onChange(of: model.libraryCollections(grouping: .share)) { _, _ in if expanded { enterPanel() } }
            .tvViewerNavigationPanelExit { if expanded { togglePanel() } }
            #endif
        }
    }
    private func enterPanel() {
        navigation.enterChoicePanel(scope: RemoteNavigationCoordinator.viewerNavigationScope,
            keys: tabs.map { "choice:tab:" + $0.title } + model.libraryCollections(grouping: .share).map { "choice:source:" + $0.id } + ["choice:close"],
            selected: "choice:tab:" + navigation.selectedTab.title)
    }
    private func destination(_ tab: HomeTab, labels: Bool, compact: Bool = false) -> some View {
        Button { select(tab) } label: {
            Group {
                if compact {
                    VStack(spacing: 4) {
                        Image(systemName: tab.symbol).font(.system(size: 20))
                        Text(tab.title).font(.caption2.weight(.semibold)).lineLimit(1).minimumScaleFactor(0.5)
                    }
                } else if labels {
                    Label(tab.title, systemImage: tab.symbol).lineLimit(1)
                } else { Image(systemName: tab.symbol) }
            }
            #if os(tvOS)
            .font(.system(size: 22, weight: .semibold))
            #else
            .font(.callout.weight(.semibold))
            #endif
            .frame(maxWidth: .infinity, minHeight: compact ? 56 : 48, alignment: !compact && labels && model.layout == .meridian ? .leading : .center)
            .padding(.horizontal, compact ? 4 : 8)
            .foregroundStyle(navigation.selectedTab == tab ? Palette.selectedInk : Palette.onBg)
            .background(navigation.selectedTab == tab ? Palette.selectedFill : Palette.surface, in: RoundedRectangle(cornerRadius: 14))
            .overlay(alignment: .topTrailing) {
                if tab == .recordings && attention > 0 {
                    RecordingAttentionBadge(count: attention).frame(width: 24, height: 20)
                }
            }
        }
        .frame(maxWidth: compact ? .infinity : nil)
        .accessibilityLabel(tab.title)
        .accessibilityIdentifier("viewer-tab-" + tab.title)
        .accessibilityAddTraits(navigation.selectedTab == tab ? .isSelected : [])
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
        #else
        .buttonStyle(.plain)
        #endif
    }
}

struct ViewerNavigationHeader: View {
    let search: () -> Void
    let settings: () -> Void
    var body: some View {
        HStack {
            Button(action: search) { Label("Search your library", systemImage: "magnifyingglass") }
                .accessibilityIdentifier("meridian-header-search")
            Spacer()
            Button(action: settings) { Label("Account & Appearance", systemImage: "person.crop.circle") }
                .accessibilityIdentifier("meridian-header-account")
        }
        .padding(.horizontal, 24).frame(maxHeight: .infinity)
        .foregroundStyle(Palette.onBg).background(Palette.surface)
    }
}

/// A native badge keeps its visible count and VoiceOver announcement together
/// on the rail, native sidebar and compact More opener.
struct RecordingAttentionBadge: UIViewRepresentable {
    let count: Int
    func makeUIView(context: Context) -> UILabel {
        let label = UILabel()
        label.textAlignment = .center
        label.font = .preferredFont(forTextStyle: .caption2)
        label.adjustsFontForContentSizeCategory = true
        label.layer.cornerRadius = 10
        label.clipsToBounds = true
        label.accessibilityIdentifier = "viewer-recording-attention-badge"
        return label
    }
    func updateUIView(_ label: UILabel, context: Context) {
        label.text = String(count)
        label.accessibilityLabel = "\(count) recordings need attention"
        label.backgroundColor = UIColor(Palette.accent)
        label.textColor = UIColor(Palette.buttonInk)
    }
}

/// Native SwiftUI tabs own destination and presentation identity. Older systems
/// retain the existing custom container.
///
/// That container puts each root and the bar in a hosting controller of its
/// own, which takes none of the environment set around this host: whatever
/// they read must be set on them here or by the caller.
struct ViewerDestinationHost: View {
    let selection: HomeTab
    let layout: ViewerLayout
    let expanded: Bool
    let chromeFocusRequested: Bool
    let accessibilityNavigation: Bool
    let visibleTabs: [HomeTab]
    let recordingsAttention: Int
    let selectionChanged: (HomeTab) -> Void
    let standardNavigationIsPushed: Bool
    let panelDismissed: () -> Void
    let root: (HomeTab) -> AnyView
    let chrome: AnyView
    let header: AnyView
    #if os(tvOS)
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    #endif

    #if DEBUG
    /// Draws a current system in the older systems' container, for the tests:
    /// no simulator of those systems need be installed.
    static let olderContainerKey = "plurx.testOlderDestinationHost"
    #endif
    private var usesOlderContainer: Bool {
        #if DEBUG
        UserDefaults.standard.bool(forKey: Self.olderContainerKey)
        #else
        false
        #endif
    }

    var body: some View {
        if #available(iOS 18.0, tvOS 18.0, *), !usesOlderContainer {
            SwiftUIViewerDestinationHost(selection: selection, layout: layout,
                expanded: expanded, chromeFocusRequested: chromeFocusRequested,
                accessibilityNavigation: accessibilityNavigation,
                visibleTabs: visibleTabs, recordingsAttention: recordingsAttention,
                selectionChanged: selectionChanged, standardNavigationIsPushed: standardNavigationIsPushed,
                panelDismissed: panelDismissed, root: root, chrome: chrome, header: header)
        } else {
            LegacyViewerDestinationHost(selection: selection, layout: layout,
                expanded: expanded, chromeFocusRequested: chromeFocusRequested,
                accessibilityNavigation: accessibilityNavigation, navigationIsPushed: standardNavigationIsPushed,
                panelDismissed: panelDismissed, root: olderRoot,
                chrome: AnyView(chrome.encoreEnvironment(layout == .encore)), header: header)
                .ignoresSafeArea(edges: fillsScreen ? .all : [])
        }
    }

    #if os(tvOS)
    private func focusTopBar() { navigation.focusTabs() }
    #endif

    /// Encore's television pages reach the edges of the screen; the container
    /// keeps its bar and their content inside the safe area.
    private var fillsScreen: Bool {
        #if os(tvOS)
        layout == .encore
        #else
        false
        #endif
    }

    private func olderRoot(_ tab: HomeTab) -> AnyView {
        #if os(tvOS)
        AnyView(root(tab)
            .environment(\.marqueeTV, layout.isMarqueeFamily)
            .environment(\.leaveRootPage, layout.isMarqueeFamily && !standardNavigationIsPushed ? focusTopBar : nil))
        #else
        root(tab)
        #endif
    }
}

/// SwiftUI owns one tab and presentation graph across Standard and Meridian.
@available(iOS 18.0, tvOS 18.0, *)
struct SwiftUIViewerDestinationHost: View {
    let selection: HomeTab
    let layout: ViewerLayout
    let expanded: Bool
    let chromeFocusRequested: Bool
    let accessibilityNavigation: Bool
    let visibleTabs: [HomeTab]
    let recordingsAttention: Int
    let selectionChanged: (HomeTab) -> Void
    let standardNavigationIsPushed: Bool
    let panelDismissed: () -> Void
    let root: (HomeTab) -> AnyView
    let chrome: AnyView
    let header: AnyView

    @StateObject private var nativeChrome = SwiftUITabChromeState()
    #if os(tvOS)
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    #endif
    #if os(iOS)
    @AppStorage(EncoreShellMetrics.sidebarKey) private var encoreSidebarOpen = false
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    /// On a phone's native bar only five destinations have an entry. The
    /// other screens stay in the tab view and keep their state. The rule
    /// follows the device, not the width: a phone keeps its bottom bar in
    /// landscape too, and a tablet squeezed narrow keeps the system's tabs.
    private func offPhoneBar(_ tab: HomeTab) -> Bool {
        HomeTab.usesPhoneBar && layout != .meridian && layout != .encore
            && !HomeTab.phoneBar(visible: visibleTabs, selection: selection).contains(tab)
    }
    #endif

    private var configuration: SwiftUITabChromeConfiguration {
        SwiftUITabChromeConfiguration(layout: layout,
            hideBar: layout == .meridian || hidesStandardBar || marqueeOwnsBar, expanded: expanded,
            chromeFocusRequested: layout == .meridian && chromeFocusRequested,
            accent: Palette.tint)
    }
    /// Marquee and Encore draw their own top tab pill on tvOS; on iPhone and
    /// iPad Marquee uses
    /// the native tab container (`.sidebarAdaptable`), so it keeps that bar.
    private var marqueeOwnsBar: Bool {
        #if os(tvOS)
        layout.isMarqueeFamily
        #else
        // Encore draws its own pill and sidebar on iPhone and iPad.
        layout == .encore
        #endif
    }
    #if os(tvOS)
    /// Marquee's top bar is on a destination's root screen only; a pushed
    /// screen takes the full height, as Standard's tabs do.
    private var marqueeBar: Bool { marqueeOwnsBar && !standardNavigationIsPushed }

    /// Room a tab's page leaves for the bar. Encore's Home fills the top of
    /// the screen with artwork and keeps its own controls below the bar.
    /// The page takes this, never the tab view: a tab view that changes size
    /// as the selection changes leaves the arriving page at its old height,
    /// and Home came back from another tab with its bottom 180 pt empty.
    private func barInset(_ tab: HomeTab) -> CGFloat {
        guard marqueeBar, !(layout == .encore && tab == .home) else { return 0 }
        return MarqueeTVMetrics.barHeight + MarqueeTVMetrics.barGap
    }
    #endif
    private var hidesStandardBar: Bool {
        #if os(tvOS)
        standardNavigationIsPushed
        #else
        false
        #endif
    }

    var body: some View {
        GeometryReader { geometry in
            let meridian = layout == .meridian
            #if os(tvOS)
            let rail = meridian
            let railWidth: CGFloat = meridian ? (expanded ? 232 : 88) : 0
            let barHeight: CGFloat = 80
            #else
            let rail = meridian && geometry.size.width >= 600
            let encore = layout == .encore ? EncoreShellGeometry(
                phone: HomeTab.usesPhoneBar, compact: horizontalSizeClass == .compact,
                width: geometry.size.width, sidebarOpen: encoreSidebarOpen) : nil
            let railWidth: CGFloat = encore?.leading ?? (rail ? (geometry.size.width >= 1100 ? 232 : 88) : 0)
            let barHeight: CGFloat = accessibilityNavigation ? 96 : 72
            #endif
            let headerHeight: CGFloat = rail ? 64 : 0
            let bottomHeight: CGFloat = meridian && !rail ? barHeight : 0

            // The tab view always occupies the same structural position. Layout
            // changes alter its bounds, never its type, identity, or parent.
            ZStack(alignment: .topLeading) {
                nativeTabs
                    .frame(width: max(0, geometry.size.width - railWidth),
                           height: max(0, geometry.size.height - headerHeight - bottomHeight))
                    .offset(x: railWidth, y: headerHeight)
                    .allowsHitTesting(!expanded)
                    .accessibilityHidden(expanded)
                    #if os(tvOS)
                    // The native tab bar is hidden here, and Menu on a tab's
                    // first page handed focus to it: nothing on screen was
                    // focused and the remote was dead. The bar the viewer
                    // sees takes the press instead (`TVRootPageExit`).
                    .environment(\.leaveRootPage, marqueeBar ? focusTopBar : nil)
                    #endif

                #if os(tvOS)
                if marqueeBar {
                    chrome
                        .frame(width: geometry.size.width, height: MarqueeTVMetrics.barHeight)
                }
                #endif

                #if os(iOS)
                if encore != nil {
                    chrome
                        .frame(width: geometry.size.width, height: geometry.size.height)
                        // A keyboard covers the bar, as it does the system's.
                        .ignoresSafeArea(.keyboard)
                }
                #endif

                if meridian {
                    chrome
                        .frame(width: rail ? railWidth : geometry.size.width,
                               height: rail ? geometry.size.height : barHeight)
                        .offset(y: rail ? 0 : max(0, geometry.size.height - barHeight))
                }

                if rail {
                    header
                        .frame(width: max(0, geometry.size.width - railWidth), height: 64)
                        .offset(x: railWidth)
                        .disabled(expanded)
                        .allowsHitTesting(!expanded)
                        .accessibilityHidden(expanded)
                }
            }
            #if os(iOS)
            .onChange(of: encore?.contentInsets ?? .zero, initial: true) { _, insets in
                nativeChrome.setContentInsets(insets)
            }
            #endif
        }
        .onChange(of: configuration, initial: true) { _, value in nativeChrome.configure(value) }
        .onChange(of: expanded) { wasExpanded, isExpanded in
            if wasExpanded && !isExpanded {
                // Match the existing panel fence: release the old presentation
                // only after the collapsed chrome has reached the view graph.
                Task { @MainActor in
                    await Task.yield()
                    panelDismissed()
                }
            }
        }
    }

    #if os(tvOS)
    private func focusTopBar() { navigation.focusTabs() }
    #endif

    @ViewBuilder private var nativeTabs: some View {
        #if os(iOS)
        tabs.tabViewStyle(.sidebarAdaptable)
        #else
        tabs
        #endif
    }

    /// The tab on screen. A selected tab whose feature goes away leaves the tab
    /// view one update before the selection moves on. Encore and Meridian give
    /// no other tab an entry, and UIKit threw there, with no tabs left, that the
    /// next selection was not among them. Home stands in for that update.
    private var shown: HomeTab {
        #if os(iOS)
        visibleTabs.contains(selection) ? selection : .home
        #else
        selection
        #endif
    }

    private var tabs: some View {
        TabView(selection: Binding(get: { shown }, set: selectionChanged)) {
            ForEach(visibleTabs, id: \.self) { tab in
                Tab(tabTitle(tab), systemImage: tab.symbol, value: tab) {
                    root(tab)
                        .id(tab)
                        // On the page, never around the tab view. UIKit reports
                        // the tab that took focus from a timer, and SwiftUI then
                        // reads the tab list's environment outside an update. It
                        // traps there if `disabled` is still waiting to be read.
                        .disabled(expanded)
                        #if os(tvOS)
                        .padding(.top, barInset(tab))
                        #endif
                        .background(SwiftUITabChromeProbe(state: nativeChrome))
                        .toolbarVisibility(configuration.hideBar ? .hidden : .visible, for: .tabBar)
                }
                #if os(iOS)
                .badge(tab == .recordings ? recordingsAttention : 0)
                // Hide only native tab entries; SwiftUI retains their content
                // state while Meridian supplies its own destination controls.
                .hidden(((layout == .meridian || layout == .encore) && tab != shown) || offPhoneBar(tab))
                #endif
            }
        }
    }

    private func tabTitle(_ tab: HomeTab) -> String {
        #if os(tvOS)
        if tab == .recordings && recordingsAttention > 0 { return "Recordings · \(recordingsAttention)" }
        #endif
        return tab.title
    }
}

@available(iOS 18.0, tvOS 18.0, *)
private struct SwiftUITabChromeConfiguration: Equatable {
    let layout: ViewerLayout
    let hideBar: Bool
    let expanded: Bool
    let chromeFocusRequested: Bool
    /// Marquee paints the native bar itself, so a new theme must reach it.
    let accent: Color
}

/// This object does not own any controller or replace SwiftUI's delegate.
/// UIKit is used only for chrome controls without a matching SwiftUI setting.
@available(iOS 18.0, tvOS 18.0, *)
@MainActor
private final class SwiftUITabChromeState: ObservableObject {
    private weak var tabs: UITabBarController?
    private var configuration: SwiftUITabChromeConfiguration?
    private var appliedLayout: ViewerLayout?
    private var appliedExpanded: Bool?
    private var appliedFocusRequest: Bool?
    private var updateScheduled = false
    #if os(iOS)
    private var savedSidebarHidden = true
    private var capturedSidebar = false
    /// Room Encore's floating chrome takes from every page's safe area.
    private var contentInsets: UIEdgeInsets = .zero
    /// The accent last set on the native bar; nil until Marquee sets one.
    private var appliedTint: Color?
    #endif

    #if os(tvOS)
    private let pageEntry = TabPageEntry()
    /// Tabs whose tab-bar band this object cancelled, so leaving Marquee
    /// restores exactly those and touches nothing else.
    private var cancelledBands: Set<ObjectIdentifier> = []

    /// On tvOS, UITabBarController keeps reserving its tab bar's band (157 pt)
    /// at the top of every tab's safe area even while the bar is hidden.
    /// Marquee hides that bar for good, draws its own pill, and already
    /// insets each page below the pill, so the reserved band is a second top
    /// inset: rows started 204 pt under the pill instead of `barGap`. For
    /// Marquee only, cancel exactly the band UIKit reserved; any other layout
    /// gets its children's insets back untouched.
    private func cancelReservedTabBarBand(in tabs: UITabBarController, marquee: Bool) {
        for child in tabs.viewControllers ?? [] {
            let id = ObjectIdentifier(child)
            if marquee {
                guard child.isViewLoaded, child.view.window != nil else { continue }
                let band = child.view.safeAreaInsets.top - child.additionalSafeAreaInsets.top - tabs.view.safeAreaInsets.top
                let cancel = -max(0, band)
                if child.additionalSafeAreaInsets.top != cancel { child.additionalSafeAreaInsets.top = cancel }
                cancelledBands.insert(id)
            } else if cancelledBands.remove(id) != nil {
                child.additionalSafeAreaInsets.top = 0
            }
        }
    }
    #endif

    #if os(iOS)
    /// Marquee's selected tab reads in accent-text (contract §4). The native
    /// tab bar does not take its colour from SwiftUI's inherited tint in every
    /// appearance (a dark capture showed system blue), so Marquee sets it on
    /// the bar itself. Done here in UIKit so no modifier is added to the tab
    /// view for any other layout. The colour stays set after leaving Marquee, so
    /// from then on it follows the accent, which is what the bar shows anyway.
    private func tintSelectedTab(in tabs: UITabBarController, marquee: Bool, accent: Color) {
        guard marquee || appliedTint != nil, appliedTint != accent else { return }
        appliedTint = accent
        tabs.tabBar.tintColor = UIColor(accent)
        tabs.view.tintColor = UIColor(accent)
    }
    #endif

    #if os(iOS)
    /// Set on the tab controller, so pushed pages inherit it and content still
    /// scrolls behind the chrome. Zero for every other layout.
    func setContentInsets(_ insets: UIEdgeInsets) {
        contentInsets = insets
        scheduleUpdate()
    }
    /// Meridian and Encore draw their own sidebar; the system's stays closed.
    private func ownsSidebar(_ layout: ViewerLayout) -> Bool { layout == .meridian || layout == .encore }
    #endif

    func configure(_ value: SwiftUITabChromeConfiguration) {
        configuration = value
        scheduleUpdate()
    }

    func discover(from controller: UIViewController) {
        var ancestor: UIViewController? = controller
        while let candidate = ancestor {
            if let tabController = candidate as? UITabBarController {
                if tabs !== tabController {
                    tabs = tabController
                    appliedLayout = nil
                    appliedExpanded = nil
                    appliedFocusRequest = nil
                    #if os(iOS)
                    appliedTint = nil
                    #else
                    pageEntry.watch(tabController)
                    #endif
                }
                scheduleUpdate()
                return
            }
            ancestor = candidate.parent
        }
    }

    private func scheduleUpdate() {
        guard !updateScheduled else { return }
        updateScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.updateScheduled = false
            self.apply()
        }
    }

    private func apply() {
        guard let tabs, let configuration else { return }
        #if os(iOS)
        if ownsSidebar(configuration.layout) {
            // Only Standard's sidebar is the viewer's choice; a controller
            // rediscovered while Meridian already hid it keeps the saved one.
            if appliedLayout == .standard || !capturedSidebar {
                savedSidebarHidden = tabs.sidebar.isHidden
                capturedSidebar = true
            }
            if !tabs.sidebar.isHidden { tabs.sidebar.isHidden = true }
        } else if let appliedLayout, ownsSidebar(appliedLayout) {
            if tabs.sidebar.isHidden != savedSidebarHidden { tabs.sidebar.isHidden = savedSidebarHidden }
        }
        #endif
        #if os(iOS)
        if tabs.additionalSafeAreaInsets != contentInsets { tabs.additionalSafeAreaInsets = contentInsets }
        #endif
        if tabs.isTabBarHidden != configuration.hideBar {
            tabs.setTabBarHidden(configuration.hideBar, animated: false)
        }
        #if os(tvOS)
        cancelReservedTabBarBand(in: tabs, marquee: configuration.layout.isMarqueeFamily)
        #else
        tintSelectedTab(in: tabs, marquee: configuration.layout.isMarqueeFamily, accent: configuration.accent)
        #endif
        let changedExpansion = appliedExpanded.map { $0 != configuration.expanded } ?? false
        let changedFocusRequest = appliedFocusRequest.map { $0 != configuration.chromeFocusRequested } ?? false
        if changedExpansion || changedFocusRequest {
            // Existing chrome's RemoteChoiceFocusReadiness chooses the exact
            // panel row, and the opener's focus binding answers a Meridian
            // opener request. This requests reevaluation after either edge.
            var owner: UIViewController = tabs
            while let parent = owner.parent { owner = parent }
            owner.setNeedsFocusUpdate()
            owner.updateFocusIfNeeded()
        }
        appliedExpanded = configuration.expanded
        appliedFocusRequest = configuration.chromeFocusRequested
        appliedLayout = configuration.layout
    }
}

#if os(tvOS)
/// Select on a tab moves focus into its page. While the page is still being
/// put up it holds nothing to focus. The system keeps the press but does not
/// look again when the page is ready, and the remote stays on the tab. This
/// has it look again until the page takes focus.
@MainActor
private final class TabPageEntry: NSObject, UIGestureRecognizerDelegate {
    private weak var tabs: UITabBarController?
    private weak var watched: UITabBar?
    private var looking: Task<Void, Never>?
    private lazy var select: UITapGestureRecognizer = {
        let recognizer = UITapGestureRecognizer(target: self, action: #selector(selectPressed))
        recognizer.allowedPressTypes = [NSNumber(value: UIPress.PressType.select.rawValue)]
        recognizer.cancelsTouchesInView = false
        recognizer.delegate = self
        return recognizer
    }()

    func watch(_ controller: UITabBarController) {
        looking?.cancel()
        watched?.removeGestureRecognizer(select)
        tabs = controller
        watched = controller.tabBar
        controller.tabBar.addGestureRecognizer(select)
    }

    /// The tab bar answers the press itself; this only sees it pass.
    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool { true }

    @objc private func selectPressed() {
        looking?.cancel()
        guard let tabs, let tab = focusedTab(in: tabs) else { return }
        looking = Task { [weak self] in
            // Two seconds: a page with nothing to focus keeps the tab.
            let end = Date().addingTimeInterval(2)
            while true {
                do { try await Task.sleep(nanoseconds: 100_000_000) } catch { return }
                guard Date() < end else { return }
                // Focus is in the page, or the viewer went to another tab.
                guard let self, let tabs = self.tabs, self.focusedTab(in: tabs) === tab else { return }
                tabs.setNeedsFocusUpdate()
                tabs.updateFocusIfNeeded()
                // It is in: a Back right after belongs to the viewer.
                guard self.focusedTab(in: tabs) === tab else { return }
            }
        }
    }

    private func focusedTab(in tabs: UITabBarController) -> UIFocusItem? {
        guard let item = UIFocusSystem.focusSystem(for: tabs)?.focusedItem, tabs.tabBar.contains(item) else { return nil }
        return item
    }
}
#endif

@available(iOS 18.0, tvOS 18.0, *)
private struct SwiftUITabChromeProbe: UIViewControllerRepresentable {
    let state: SwiftUITabChromeState

    final class Controller: UIViewController {
        weak var state: SwiftUITabChromeState?
        override func loadView() {
            view = UIView()
            view.backgroundColor = .clear
            view.isUserInteractionEnabled = false
            view.accessibilityElementsHidden = true
        }
        override func didMove(toParent parent: UIViewController?) {
            super.didMove(toParent: parent)
            state?.discover(from: self)
        }
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            state?.discover(from: self)
        }
        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            state?.discover(from: self)
        }
    }

    func makeUIViewController(context: Context) -> Controller {
        let controller = Controller()
        controller.state = state
        return controller
    }
    func updateUIViewController(_ controller: Controller, context: Context) {
        controller.state = state
        state.discover(from: controller)
    }
}

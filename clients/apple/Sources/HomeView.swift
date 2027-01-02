import SwiftUI

enum HomeTab: Hashable {
    case home
    case libraries
    /// Encore on television: the server's one movie and one show library.
    case movies
    case shows
    case liveTv
    case recordings
    case libraryChannels
    case search
    case downloads
    case settings
}

extension HomeTab {
    /// The one rule for which tabs exist: Live TV, Recordings and Library
    /// channels are top-level tabs only while the server has them switched on.
    /// The screens themselves are not gated — reached any other way, they show
    /// their own disabled state.
    func isVisible(_ features: ServerFeatures) -> Bool {
        switch self {
        case .liveTv: return features.liveTv
        case .recordings: return features.recordings
        case .libraryChannels: return features.libraryChannels
        case .home, .libraries, .movies, .shows, .search, .downloads, .settings: return true
        }
    }

    /// Where selection lands when the selected tab is not shown: an admin
    /// switched it off, or a deep link or remote command asked for it.
    func visibleSelection(_ features: ServerFeatures) -> HomeTab {
        isVisible(features) ? self : .home
    }
}

#if os(iOS)
/// The gear on a phone's Home and Libraries: Downloads, Recordings and
/// Settings, which have no entry of their own in the five-tab bar.
struct PhoneGearMenu: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @ObservedObject private var dvr = DvrController.shared

    private var destinations: [HomeTab] {
        HomeTab.behindPhoneGear(visible: HomeTab.viewerTabs.filter { $0.isVisible(model.features) })
    }

    /// Whether this screen carries the gear: a phone whose bar is full.
    @MainActor static func isShown(model: AppModel) -> Bool {
        HomeTab.usesPhoneBar && model.layout != .meridian
            && !HomeTab.behindPhoneGear(visible: HomeTab.viewerTabs.filter { $0.isVisible(model.features) }).isEmpty
    }

    private var attention: Int {
        model.features.recordings ? (dvr.overview?.counts.attention ?? 0) : 0
    }

    var body: some View {
        if model.layout == .encore {
            EncoreProfileButton(root: remoteNavigation.selectedTab)
        } else if PhoneGearMenu.isShown(model: model) {
            Menu {
                ForEach(destinations, id: \.self) { tab in
                    Button {
                        remoteNavigation.selectedTab = tab
                        remoteNavigation.synchronizeRoute()
                    } label: {
                        Label(tab == .recordings && attention > 0 ? "Recordings · \(attention)" : tab.title,
                              systemImage: tab.symbol)
                    }
                }
            } label: {
                Image(systemName: "gearshape.fill")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(Palette.onBg)
                    .frame(width: 44, height: 44)
                    .background(Palette.surface, in: Circle())
                    .overlay(alignment: .topTrailing) {
                        if attention > 0 {
                            Circle().fill(StatusPalette.color(.danger)).frame(width: 10, height: 10)
                                .accessibilityHidden(true)
                        }
                    }
            }
            .accessibilityLabel(attention > 0 ? "Settings and more, \(attention) recordings need attention"
                                              : "Settings and more")
            .accessibilityIdentifier("phone-gear")
        }
    }
}
#endif

struct HomeView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var playback: RemotePlaybackAdapter
    @EnvironmentObject private var client: RemoteClientModel
    @EnvironmentObject private var invitations: InvitationClientModel
    @State private var navigationExpanded = false
    @State private var navigationPanelIdentity: UUID?
    @State private var destinationRootVisible: [HomeTab: Bool] = [:]
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    private var selectedTab: HomeTab {
        get { remoteNavigation.selectedTab }
        nonmutating set { remoteNavigation.selectedTab = newValue; remoteNavigation.synchronizeRoute() }
    }
    private let initialTab: HomeTab
    @State private var initializedShell = false
    @ObservedObject private var dvr = DvrController.shared

    init(initialTab: HomeTab = .home) {
        self.initialTab = initialTab
    }

    var body: some View {
        shell
            .onAppear {
                if !initializedShell { selectedTab = initialTab; initializedShell = true }
                keepSelectionVisible()
                remoteNavigation.synchronizeRoute()
                remoteNavigation.setViewerNavigationAvailable(model.layout == .meridian)
            }
            .onChange(of: remoteNavigation.selectedTab) { _, _ in
                keepSelectionVisible()
                remoteNavigation.synchronizeRoute()
            }
            .onChange(of: model.layout) { _, layout in
                if navigationExpanded { remoteNavigation.closeModal() }
                remoteNavigation.setViewerNavigationAvailable(layout == .meridian)
                keepSelectionVisible()
            }
            #if os(tvOS)
            .onChange(of: model.encoreTelevisionTabs) { _, _ in keepSelectionVisible() }
            .onChange(of: model.authenticationEpoch) { _, _ in model.hasSharedLibraries = nil }
            .task(id: SharedLibraryQuestion(
                asks: model.layout == .encore && model.phase == .ready && scenePhase == .active && model.features.sharedLibraries,
                epoch: model.authenticationEpoch, identity: model.identityOrigin)) { await learnSharedLibraries() }
            #endif
            .onChange(of: model.features) { _, _ in keepSelectionVisible() }
            .onChange(of: model.libraryCollections(grouping: .share)) { _, sources in
                if case .collection(let old) = remoteNavigation.paths[.libraries]?.first,
                   old.id.hasPrefix("share:"), !sources.contains(where: { $0.id == old.id }) {
                    remoteNavigation.paths[.libraries] = []
                    remoteNavigation.synchronizeRoute()
                }
            }
            .onChange(of: remoteNavigation.paths) { _, _ in remoteNavigation.synchronizeRoute() }
    }

    /// The single owner of "a hidden tab is never selected", for both shells.
    private func keepSelectionVisible() {
        let visible = selectedTab.visibleSelection(model.features)
        if visible != selectedTab { selectedTab = visible }
        place(selectedTab)
    }

    /// Encore keeps Channels inside Live TV, and on television Recordings too,
    /// with Movies and Shows where the other layouts have Libraries. Moves the
    /// viewer, with their history, to the tab that holds the page of `tab`.
    private func place(_ tab: HomeTab) {
        let old = EncoreNavigation.Placement(tab: tab, paths: remoteNavigation.paths)
        let new = EncoreNavigation.place(old, tabs: model.encoreTabs, collection: model.collection(kind:))
        if let view = new.liveView { remoteNavigation.requestedLiveView = view }
        if new.paths != old.paths { remoteNavigation.paths = new.paths }
        if new.tab != remoteNavigation.selectedTab { remoteNavigation.selectedTab = new.tab }
        // Also for the same tab: its first page may have changed, and the side
        // panel asks for focus on the page right after this.
        remoteNavigation.synchronizeRoute()
    }

    #if os(tvOS)
    private struct SharedLibraryQuestion: Equatable { let asks: Bool, epoch: UInt64, identity: String }

    private func learnSharedLibraries() async {
        guard model.layout == .encore, model.phase == .ready, scenePhase == .active else { return }
        guard model.features.sharedLibraries else { model.hasSharedLibraries = false; return }
        do {
            let client = try SharedLibraryClient()
            let rows = try await client.assignments()
            try client.requireCurrent()
            model.hasSharedLibraries = !rows.isEmpty
        } catch APIError.http(403), APIError.http(404) { model.hasSharedLibraries = false }
        catch APIError.refused(let status, _, _, _) where status == 403 || status == 404 { model.hasSharedLibraries = false }
        catch { /* Unknown stays unknown: the Libraries tab reaches everything. */ }
    }
    #endif

    /// Switches only to a tab that is shown; a request for a hidden one is
    /// ignored rather than flashed and then snapped back to Home.
    private func select(_ tab: HomeTab) {
        guard tab.isVisible(model.features) else { return }
        place(tab)
    }

    /// A title's "Make channel". The Channels page may not have been opened
    /// yet, so the request waits for it.
    private func makeChannel(_ note: Notification) {
        guard HomeTab.libraryChannels.isVisible(model.features), let seed = LibraryChannelCreationSeed(note) else { return }
        remoteNavigation.requestedChannelSeed = seed
        select(.libraryChannels)
        // The title may be open over Live TV, which now has to show Channels.
        if selectedTab == .liveTv, remoteNavigation.paths[.liveTv]?.isEmpty == false { remoteNavigation.paths[.liveTv] = [] }
    }

    /// Encore on iPhone and iPad has no Channels page beside Live TV's.
    private var shellTabs: [HomeTab] {
        let tabs = HomeTab.viewerTabs.filter { $0.isVisible(model.features) }
        #if os(iOS)
        if let encore = model.encoreTabs { return tabs.filter(encore.contains) }
        #endif
        return tabs + encoreLibraryTabs
    }

    private var encoreLibraryTabs: [HomeTab] {
        #if os(tvOS)
        model.layout == .encore ? model.encoreTelevisionTabs.filter { $0 == .movies || $0 == .shows } : []
        #else
        []
        #endif
    }

    /// Recordings on its own tab, or opened from Encore's profile button.
    private var showsRecordings: Bool {
        selectedTab == .recordings || remoteNavigation.paths[selectedTab]?.contains(.page(.recordings)) == true
    }

    /// The tab the host shows: always one of `shellTabs`. When the server
    /// switches the open tab off, the tabs lose it one update before
    /// `keepSelectionVisible` moves the selection. Encore hides every tab but
    /// the selected one, so that update had no tab at all, and iOS 27 ends the
    /// app when one is then selected.
    private var shownTab: HomeTab {
        let tabs = shellTabs
        if tabs.contains(selectedTab) { return selectedTab }
        let old = EncoreNavigation.Placement(tab: selectedTab.visibleSelection(model.features), paths: remoteNavigation.paths)
        let tab = EncoreNavigation.place(old, tabs: model.encoreTabs, collection: model.collection(kind:)).tab
        return tabs.contains(tab) ? tab : .home
    }

    private var shell: some View {
        ViewerDestinationHost(
            selection: shownTab, layout: model.layout, expanded: navigationExpanded,
            chromeFocusRequested: viewerNavigationFocusRequested,
            accessibilityNavigation: dynamicTypeSize.isAccessibilitySize,
            visibleTabs: shellTabs,
            recordingsAttention: model.features.recordings ? (dvr.overview?.counts.attention ?? 0) : 0,
            selectionChanged: select,
            standardNavigationIsPushed: !(remoteNavigation.paths[shownTab] ?? []).isEmpty || destinationRootVisible[shownTab] == false,
            panelDismissed: { [identity = navigationPanelIdentity] in remoteNavigation.modalPresentationDismissed(scope: RemoteNavigationCoordinator.viewerNavigationScope, identity: identity) },
            // On iOS 17 a hosting controller of its own holds each root, and
            // takes none of the environment set around this host.
            root: { tab in AnyView(destinationRoot(tab)
                .encoreEnvironment(model.layout == .encore)
                .environmentObject(model).environmentObject(remoteNavigation)
                .environmentObject(playback).environmentObject(client).environmentObject(invitations)
                .dynamicTypeSize(dynamicTypeSize)) },
            chrome: AnyView(ViewerNavigationChrome(
                expanded: navigationExpanded, recordingsAttention: dvr.overview?.counts.attention ?? 0,
                togglePanel: toggleNavigation,
                select: selectFromNavigation,
                selectSource: selectSource
            ).environmentObject(model).environmentObject(remoteNavigation).dynamicTypeSize(dynamicTypeSize)),
            header: AnyView(ViewerNavigationHeader(search: { select(.search) }, settings: { select(.settings) }))
        )
        .id(model.diagnosticNamespace)
        #if os(tvOS)
        // Marquee's TV rules for shared components (type floor, white focus);
        // false, the default, for every other layout.
        .environment(\.marqueeTV, model.layout.isMarqueeFamily)
        #endif
        .encoreEnvironment(model.layout == .encore)
        .background(Palette.bg.ignoresSafeArea())
        .task(id: dvrObservationIdentity) {
            guard scenePhase == .active, model.phase == .ready else { return }
            await dvr.observe(origin: model.origin, token: Session.shared.credentials.token,
                              highFrequency: selectedTab == .liveTv || showsRecordings)
        }
        .task { if model.phase == .ready && model.homeLoading { await model.loadHome() } }
        .onChange(of: scenePhase) { _, phase in
            guard phase == .active, model.phase == .ready else { return }
            Task { await model.loadHome() }
        }
        .onReceive(NotificationCenter.default.publisher(for: .makeLibraryChannelFromItem), perform: makeChannel)
        #if os(iOS)
        .onReceive(NotificationCenter.default.publisher(for: .plurxReminderWatch)) { _ in select(.liveTv) }
        #endif
    }

    @ViewBuilder
    private func destinationRoot(_ tab: HomeTab) -> some View {
        // A common stack exists in both layouts, including Settings' implicit
        // destination-based links and all DVR, reader and shared presenters.
        NavigationStack(path: pathBinding(tab)) {
            Group {
                switch tab {
                case .home:
                    if model.phase == .loading { ProgressView().tint(Palette.accent) }
                    else if model.phase == .reconnectFailed { ReconnectView() }
                    else { HomeDashboard() }
                case .libraries: LibrariesDashboard()
                case .movies, .shows: EncoreLibraryRoot(tab: tab)
                case .search: SearchView()
                case .liveTv: LiveTvView(onLeave: { select(.home) })
                case .recordings: DvrRecordingsRootView()
                case .libraryChannels: LibraryChannelsView()
                case .settings: SettingsView()
                case .downloads:
                    #if os(iOS)
                    DownloadsView()
                    #else
                    EmptyView()
                    #endif
                }
            }
            #if os(iOS)
            .toolbar { EncoreProfileToolbarItem(encore: model.layout == .encore && tab == .search, root: tab) }
            #else
            .tvRootPageExit()
            #endif
            .appDestinations()
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("root-screen-" + tab.title)
            #if os(tvOS)
            .onAppear { destinationRootVisible[tab] = true }
            .onDisappear {
                // A tab switch is not a push. Only the selected root can
                // hide Standard's tabs while its implicit destination is up.
                if selectedTab == tab { destinationRootVisible[tab] = false }
            }
            #endif
        }
        .preferredColorScheme(model.appearance.preferredColorScheme)
        .fontDesign(model.theme.fontDesign)
        .tint(Palette.tint)
    }

    private var viewerNavigationFocusRequested: Bool {
        #if os(tvOS)
        return model.layout == .meridian
            && remoteNavigation.viewerNavigationFocusRequested
        #else
        return false
        #endif
    }

    private func toggleNavigation() {
        if navigationExpanded { remoteNavigation.closeModal() }
        else {
            remoteNavigation.openModal(scope: RemoteNavigationCoordinator.viewerNavigationScope,
                opener: RemoteNavigationCoordinator.viewerNavigationOpener) { navigationExpanded = false }
            navigationPanelIdentity = remoteNavigation.ownedModalIdentity
            navigationExpanded = true
        }
    }

    private func selectFromNavigation(_ tab: HomeTab) {
        let changed = tab != selectedTab
        if navigationExpanded { remoteNavigation.closeModal() }
        select(tab)
        if changed { remoteNavigation.realizeSelectedDestination() }
    }

    private func selectSource(_ source: LibraryCollection) {
        var changedSource = false
        if case .collection(let current) = remoteNavigation.paths[.libraries]?.first, current.id == source.id {
            // Selecting the same semantic source retains every nested push.
        } else {
            remoteNavigation.paths[.libraries] = [.collection(source)]
            changedSource = true
        }
        selectFromNavigation(.libraries)
        if changedSource { remoteNavigation.realizeSelectedDestination() }
    }

    private func pathBinding(_ tab: HomeTab) -> Binding<[Route]> {
        Binding(get: { remoteNavigation.paths[tab] ?? [] }, set: { remoteNavigation.paths[tab] = $0; remoteNavigation.synchronizeRoute() })
    }

    private var dvrObservationIdentity: String {
        "\(model.identityOrigin)|\(Session.shared.credentials.token ?? "signed-out")|\(scenePhase == .active)|\(model.phase)|\(selectedTab)|\(showsRecordings)"
    }

    private var recordingsTabLabel: String {
        guard let count = dvr.overview?.counts.attention, count > 0 else { return "Recordings" }
        return "Recordings · \(count)"
    }
}

private struct AppDestinations: ViewModifier {
    func body(content: Content) -> some View {
        content.navigationDestination(for: Route.self) { route in
            // A different route at the same depth is a different screen. A
            // replaced path entry otherwise updates the existing destination in
            // place, keeping its state and its remote scope. The route scope is
            // the screen's stable identity, so refreshed route data never remounts.
            Group {
                switch route.resolved {
                case .collection(let collection): LibraryView(collection: collection).remoteScope(RemoteNavigationCoordinator.routeScope(route))
                case .item(let id): TitleDestination(id: id).remoteScope(RemoteNavigationCoordinator.routeScope(route))
                case .sharedLibraries: SharedLibrariesView().remoteScope(RemoteNavigationCoordinator.routeScope(route))
                case .sharedLibrary(let library, let parent, let title): SharedLibraryItemsView(library: library, parent: parent, title: title).remoteScope(RemoteNavigationCoordinator.routeScope(route))
                case .sharedItem(let reference, let library): SharedLibraryDetailView(reference: reference, library: library).remoteScope(RemoteNavigationCoordinator.routeScope(route))
                case .page(let tab): EncorePushedPage(tab: tab)
                case .customRow(let id, let title): CustomRowGrid(rowId: id, title: title).remoteScope(RemoteNavigationCoordinator.routeScope(route))
                }
            }
            .id(RemoteNavigationCoordinator.routeScope(route))
        }
    }
}

extension View {
    fileprivate func appDestinations() -> some View { modifier(AppDestinations()) }
}

private struct HomeRecoveryRow: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let error: String
    let scope: String
    var returnFocus: String?
    var body: some View {
        HStack(spacing: 24) {
            Text("Couldn't refresh: \(error)").foregroundStyle(Palette.muted)
                .lineLimit(nil).fixedSize(horizontal: false, vertical: true)
            Button("Retry") { navigation.performPhysicalAction(retry) }
                .shelfActionButtonStyle()
                .accessibilityIdentifier(scope + ":retry")
                .remoteControl(scope + ":retry", label: "Retry", observesPhysicalActivation: false, activate: retry)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .pageMargin()
        #if os(tvOS)
        .focusSection()
        #endif
    }
    private func retry() {
        // The recovery row is removed as soon as loading starts. Move its
        // focus to surviving content before that removal, not after the
        // network response when the viewer may have already moved elsewhere.
        if let returnFocus { navigation.focusControl(scope: scope, key: returnFocus) }
        Task { await model.loadHome() }
    }
}

private struct HomeDashboard: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @StateObject private var featurePresentation = HomeFeaturePresentation()
    @State private var seriesAfterPlayback: Int?
    @AppStorage("plurx.tvHomeLayout") private var tvHomeLayoutRaw = TvHomeLayout.classic.rawValue
    /// Other servers' Continue Watching as this page has taken it in, the cards
    /// that must not move for it, and whether the band must keep its title.
    @State private var sharedContinue: [Item] = []
    @State private var heldContinue: [Int] = []
    @State private var heldFeature = false
    @Environment(\.scenePhase) private var scenePhase
    #if os(tvOS)
    @Environment(\.leaveRootPage) private var leaveRootPage
    @State private var featureTarget: PresentationTarget?
    #else
    /// What the status bar and Encore's top pill take: its artwork runs under them.
    @State private var pageTop: CGFloat = 0
    @State private var pageHeight: CGFloat = 0
    @Environment(\.shelfStyle) private var shelfStyle
    #endif
    /// The "Binging" rail and the join card its invitation cards open.
    @StateObject private var bingeHome = BingeHomeModel()
    @StateObject private var bingeDialogs = BingeDialogController()
    @State private var customizing = false

    private var theaterFeature: TvTheaterFeature? {
        #if os(tvOS)
        // Marquee composes its own Home (Continue Watching first), so the
        // Standard Home choice stays stored and unused while it is selected.
        // Encore's Home opens on the feature.
        let activeLayout = model.layout == .meridian || model.layout == .encore ? TvHomeLayout.theater
            : model.layout.isMarqueeFamily ? TvHomeLayout.classic
            : (TvHomeLayout(rawValue: tvHomeLayoutRaw) ?? .classic)
        #else
        let activeLayout = model.layout == .meridian || model.layout == .encore ? TvHomeLayout.theater : .classic
        #endif
        return TvHomeLayoutPolicy.feature(
            layout: activeLayout,
            continueWatching: heldFeature ? model.hubs.continueWatching ?? [] : allContinueWatching,
            recentlyAdded: model.hubs.recentlyAdded ?? []
        )
    }

    /// This server's Continue Watching, with other servers' under Encore.
    private var allContinueWatching: [Item] {
        let local = model.hubs.continueWatching ?? []
        guard model.layout == .encore else { return local }
        return SharedHomeMerge.merge(local, sharedContinue, held: heldContinue)
    }

    /// Another server answered. Nothing under focus, or before it, moves for
    /// titles that were not on the page.
    private func takeIn(_ shared: [Item]) {
        let arrived = Set(shared.map(\.id)).subtracting(sharedContinue.map(\.id))
        if !arrived.isEmpty, remoteNavigation.activeScope == "home", let key = remoteNavigation.focusedKey {
            let row = allContinueWatching
            if key.hasPrefix("home-feature:") {
                if let feature = theaterFeature, feature.isContinueWatching { heldContinue = [feature.item.id] }
                else { heldFeature = true }
            } else if key.hasPrefix("shelf:0:item:"), let id = Int(key.dropFirst(13)),
                      let at = row.firstIndex(where: { $0.id == id }) {
                heldContinue = row[...at].map(\.id)
            }
        }
        sharedContinue = shared
    }

    private func releaseHeldCards() {
        heldContinue = []
        heldFeature = false
    }

    #if os(tvOS)
    /// What the theater feature's direct Resume depends on; a change re-offers
    /// preparation for the window that Resume will now request.
    private struct FeaturePreparationKey: Equatable {
        let itemId: Int
        let positionMs: Int
        let target: PresentationTarget?
        let quality: PlaybackQuality
        let authorizationGeneration: UInt64
        let routeV1: Bool
        let deviceSubtitlesOff: Bool
        let subtitleReadiness: SubtitleReadiness
        let active: Bool
        /// Play (or its detail fetch) has begun: the key changes, so SwiftUI
        /// cancels an in-flight preparation before the real HLS create.
        let playing: Bool
    }

    private func featurePreparationKey(_ feature: TvTheaterFeature) -> FeaturePreparationKey? {
        // Preparation asks this server for the title by number.
        guard feature.isContinueWatching, !feature.item.isShared else { return nil }
        return FeaturePreparationKey(
            itemId: feature.item.id, positionMs: feature.item.watch?.positionMs ?? 0,
            target: featureTarget, quality: model.playbackQuality,
            authorizationGeneration: Session.shared.playbackAuthorization.generation,
            routeV1: model.displayAwareAuto && model.displayAwareAutoProtocol == "route-v1",
            deviceSubtitlesOff: model.subLang == "off", subtitleReadiness: model.subtitleReadiness,
            active: scenePhase == .active,
            playing: featurePresentation.startsPlayback
        )
    }

    /// The theater feature plays Continue Watching without title detail, so it
    /// offers the same startup preparation title detail does for that Resume.
    private func prepareFeature(_ feature: TvTheaterFeature) async {
        guard let key = featurePreparationKey(feature), key.active, !key.playing,
              let detail = try? await model.itemDetail(feature.item.id),
              !Task.isCancelled,
              let context = TvHomeLayoutPolicy.playbackContext(detail),
              context.startMs > 0,
              let preparation = TVStartupPreparation.offer(
                for: context, model: model, presentationTarget: featureTarget
              ) else { return }
        await preparation.run(using: model)
    }
    #endif

    private var featured: Item? {
        allContinueWatching.first
            ?? (model.hubs.nextUp ?? []).first
            ?? (model.hubs.recentlyAdded ?? []).first
    }

    var body: some View {
        ScrollViewReader { proxy in
        page
        .background(Palette.bg.ignoresSafeArea())
        .task(id: featurePresentation.requestedItemID) {
            guard let request = featurePresentation.request else { return }
            defer { featurePresentation.finishRequest() }
            do {
                let detail = try await model.itemDetail(request.itemID)
                guard !Task.isCancelled else { return }
                if var context = TvHomeLayoutPolicy.playbackContext(detail, fromStart: request.fromStart) {
                    context.initialCapabilities = request.capabilities
                    featurePresentation.play = context
                } else {
                    featurePresentation.error = "This title has no playable video file."
                }
            } catch {
                if !Task.isCancelled { featurePresentation.error = error.localizedDescription }
            }
        }
        .alert("Unable to play", isPresented: Binding(
            get: { featurePresentation.error != nil }, set: { if !$0 { featurePresentation.error = nil } }
        )) { Button("OK", role: .cancel) { featurePresentation.error = nil } }
        message: { Text(featurePresentation.error ?? "") }
        .fullScreenCover(item: $featurePresentation.play, onDismiss: {
            if let show = seriesAfterPlayback {
                seriesAfterPlayback = nil
                remoteNavigation.returnToSeries(show)
            }
            Task { await model.loadHome() }
        }) { context in
            PlayerView(
                itemId: context.itemId, fileId: context.fileId, startMs: context.startMs,
                durationMs: context.durationMs, title: context.title, subtitle: context.subtitle,
                year: context.year, airDate: context.airDate, overview: context.overview,
                initialCapabilities: context.initialCapabilities,
                onPlayNext: { featurePresentation.play = $0 }, onReturnToSeries: { seriesAfterPlayback = $0 }
            ).id(context.id).environmentObject(model)
        }
        // The rail reads while Home is on screen and the app is in front.
        .task(id: scenePhase == .active) {
            guard scenePhase == .active else { return }
            await bingeHome.poll(api: { model.requireAPI() }, viewer: BingeViewer(id: model.userId))
        }
        // The rail opens no second join card until this re-read lands.
        .customizeHomePresentation(isPresented: $customizing, model: model)
        .bingeDialogHost(bingeDialogs) { [bingeHome, model] _, outcome in
            switch outcome {
            case .done(let message): if let message { bingeHome.say(message, isError: false) }
            case .refused(let text): bingeHome.say(text, isError: true)
            case .reread: break
            }
            await bingeHome.refresh(api: model.requireAPI(), viewer: BingeViewer(id: model.userId))
        }
        .environment(\.encoreSharedMarks, true)
        .remoteScope("home")
        .onReceive(model.$sharedContinue) { takeIn($0) }
        .onChange(of: model.hubs.continueWatching?.map(\.id)) { _, _ in releaseHeldCards() }
        // Coming back from a title: its place may have changed.
        .onAppear { releaseHeldCards(); model.loadShared(); updateRemoteOrder() }
        .onChange(of: [model.layout == .encore, model.features.sharedLibraries, model.phase == .ready]) { _, _ in model.loadShared() }
        .onChange(of: remoteKeys) { _, _ in updateRemoteOrder() }
        .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
            let key = remoteNavigation.requestedFocus
            guard remoteNavigation.activeScope == "home", let key, key.hasPrefix("shelf:"),
                  let shelf = key.split(separator: ":").dropFirst().first else { return }
            proxy.scrollTo("shelf:" + shelf, anchor: .center)
        }
        #if os(iOS)
        .toolbar(.hidden, for: .navigationBar)
        .refreshable { await model.loadHome() }
        #endif
        }
    }

    @ViewBuilder private var page: some View {
        #if os(tvOS)
        if model.layout == .encore { encorePage } else { shelvesPage }
        #else
        shelvesPage
        #endif
    }

    #if os(tvOS)
    @ViewBuilder private var encorePage: some View {
        let rows = encoreRows
        if theaterFeature != nil || !rows.isEmpty {
            preparingFeature(EncoreTVHome(feature: theaterFeature, rows: rows, presentation: featurePresentation,
                                          openBinge: openBingeCard, customize: { customizing = true }) {
                if let error = model.homeError {
                    HomeRecoveryRow(error: error, scope: "home", returnFocus: theaterFeature == nil ? nil : "home-feature:play")
                }
            })
        } else if model.homeLoading {
            ProgressView().tint(Palette.tint).frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            EncoreTVMessage(symbol: model.homeError == nil ? "house" : "wifi.exclamationmark",
                            title: model.homeError == nil ? "Nothing here yet" : "Couldn't load Home",
                            detail: model.homeError ?? "Titles you start, new additions and upcoming releases will appear here.",
                            button: model.homeError == nil ? "Refresh" : "Retry", key: "home:retry",
                            customize: CustomizeHomeButton { customizing = true }) {
                Task { await model.loadHome() }
            }
        }
    }

    /// Home's rows in the server's order, without the ones that hold nothing.
    private var encoreRows: [EncoreTVHomeRow] {
        model.homeSections.compactMap { section -> EncoreTVHomeRow? in
            switch section {
            case .continueWatching: return .init(id: "shelf:0", title: "Continue Watching", content: .landscape(continueWatchingItems))
            case .nextUp: return .init(id: "shelf:1", title: "Next Up", content: .landscape(model.hubs.nextUp ?? []))
            case .watchlist: return .init(id: "shelf:4", title: "Watchlist", content: .posters(model.watchlist))
            case .favorites: return .init(id: "shelf:5", title: "Favorites", content: .posters(model.favorites))
            case .recentlyAdded: return .init(id: "shelf:2", title: "Recently Added", content: .posters(model.hubs.recentlyAdded ?? []))
            case .comingSoon: return .init(id: "shelf:3", title: "Coming Soon", content: .comingSoon(model.comingSoon))
            case .binging:
                return .init(id: "binge-rail", title: BingeCopy.text("rail.title"), content: .binging(bingeHome.cards, notice: bingeHome.notice))
            case .row(let id):
                return model.homeRows?.rows[String(id)].map { .init(id: "row:\(id)", title: $0.title, content: .custom(rowId: id, $0)) }
            case .library, .shared:
                return model.homeShelf(section).map {
                    .init(id: $0.id, title: $0.title, content: .library($0))
                }
            case .shortcuts:
                return .init(id: "shelf:shortcuts", title: "Shortcuts", content: .shortcuts(model.homeTiles))
            }
        }
        .filter { !$0.focusIDs.isEmpty }
    }

    /// What lets the feature's own Resume start as fast as the title page's.
    @ViewBuilder private func preparingFeature(_ home: some View) -> some View {
        home
            .background {
                if theaterFeature != nil, model.displayAwareAuto, scenePhase == .active {
                    TVFullscreenTargetProbe { target in
                        if featureTarget != target { featureTarget = target }
                    }
                }
            }
            .task(id: theaterFeature.flatMap(featurePreparationKey)) {
                if let theaterFeature { await prepareFeature(theaterFeature) }
            }
    }
    #endif

    private var shelvesPage: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: dashboardSpacing) {
                #if os(iOS)
                homeHeader
                #endif
                // Libraries and Search are destinations of the app's own
                // navigation; Home no longer repeats them above the shelves.
                if let error = model.homeError {
                    #if os(tvOS)
                    HomeRecoveryRow(error: error, scope: "home",
                                    returnFocus: remoteKeys.first { $0.hasPrefix("shelf:") || $0.hasPrefix("home-feature:") })
                    #else
                    HomeRecoveryRow(error: error, scope: "home", returnFocus: remoteKeys.first { $0.hasPrefix("shelf:") } ?? "tab:libraries")
                    #endif
                }
                if model.homeLoading && featured == nil {
                    ProgressView().tint(Palette.accent)
                        .frame(maxWidth: .infinity).padding(.top, 80)
                } else {
                    homeContent
                }
            }
            .padding(.bottom, 36)
            #if os(iOS)
            // An iPad under Encore has no header of its own for the button.
            .overlay(alignment: .topTrailing) {
                if model.layout == .encore && shelfStyle.wide {
                    CustomizeHomeButton { customizing = true }.pageMargin().padding(.top, 8)
                }
            }
            #endif
        }
        #if os(tvOS)
        // Marquee rows run past the safe area to the screen edge.
        .scrollClipDisabled(model.layout.isMarqueeFamily)
        #else
        .onGeometryChange(for: CGFloat.self) { $0.safeAreaInsets.top } action: { pageTop = $0 }
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { pageHeight = $0 }
        #endif
    }

    private var remoteKeys: [String] {
        // Shelf ids are stable names, not positions: the list rows sit after
        // Next Up on screen but keep their own ids so Coming Soon stays shelf 3.
        var featureKeys = theaterFeature == nil ? [] : ["home-feature:play", "home-feature:details"]
        if encoreTelevision, (theaterFeature?.item.resumeMs ?? 0) > 0 { featureKeys.append("home-feature:restart") }
        let keys = { (shelf: String, items: [Item]) in items.map { "\(shelf):item:\($0.id)" } }
        let rows: [String] = model.homeSections.flatMap { section -> [String] in
            switch section {
            case .continueWatching:
                return keys("shelf:0", model.layout == .encore ? continueWatchingItems
                    : HomeLayoutPolicy.continueWatchingShelfItems(model.hubs.continueWatching ?? [], layout: model.layout))
            case .nextUp: return keys("shelf:1", model.hubs.nextUp ?? [])
            case .watchlist: return keys("shelf:4", model.watchlist)
            case .favorites: return keys("shelf:5", model.favorites)
            case .recentlyAdded: return keys("shelf:2", recentlyAddedItems)
            case .binging: return bingeHome.cards.map(BingeRail.key)
            case .comingSoon: return model.comingSoon.filter { $0.itemId != nil }.map { "shelf:3:comingsoon:" + $0.id }
            case .library, .shared:
                guard let shelf = model.homeShelf(section) else { return [] }
                // See all is the last card on Marquee television, and in the
                // row's heading elsewhere.
                return seeAllIsACard ? keys(shelf.id, shelf.items) + [shelf.seeAllKey]
                    : [shelf.seeAllKey] + keys(shelf.id, shelf.items)
            case .shortcuts: return model.homeTiles.map { "shortcut:" + $0.key }
            case .row: return []
            }
        }
        return featureKeys + (model.homeError == nil ? [] : ["home:retry"]) + rows
    }
    private var seeAllIsACard: Bool {
        #if os(tvOS)
        model.layout.isMarqueeFamily
        #else
        false
        #endif
    }
    private var encoreTelevision: Bool {
        #if os(tvOS)
        model.layout == .encore
        #else
        false
        #endif
    }
    private func updateRemoteOrder() { remoteNavigation.setOrder(scope: "home", keys: remoteKeys, columns: 1) }

    private var dashboardSpacing: CGFloat {
        #if os(tvOS)
        return 12
        #else
        return 6
        #endif
    }

    @ViewBuilder private var homeHeader: some View {
        #if os(iOS)
        if model.layout == .encore { EncorePhoneHomeHeader { customizing = true } } else { wordmarkHeader }
        #else
        wordmarkHeader
        #endif
    }

    private var wordmarkHeader: some View {
        HStack(alignment: .firstTextBaseline) {
            Text("cinema")
                .font(.system(size: 32, weight: .bold, design: .monospaced))
                .foregroundColor(Palette.accent)
            Spacer()
            if let username = model.username {
                Text(username)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundColor(Palette.muted)
            }
            #if os(iOS)
            CustomizeHomeButton { customizing = true }
                .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 10 }
            PhoneGearMenu().alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 10 }
            #endif
        }
        .pageMargin()
        .padding(.top, 16)
        .padding(.bottom, 8)
    }

    @ViewBuilder
    private var homeContent: some View {
        if let theaterFeature {
            #if os(tvOS)
            preparingFeature(TvTheaterHero(feature: theaterFeature, presentation: featurePresentation)
                .padding(.bottom, 12))
            #else
            if model.layout == .encore {
                EncoreHomeFeature(feature: theaterFeature, presentation: featurePresentation, safeTop: pageTop, pageHeight: pageHeight)
            } else {
                TvTheaterHero(feature: theaterFeature, presentation: featurePresentation)
                    .padding(.bottom, 12)
            }
            #endif
        }
        if model.layout == .standard && HomeLayoutPolicy.usesFeaturedHero, let featured {
            FeaturedHero(item: featured, compact: horizontalSizeClass == .compact)
                #if os(tvOS)
                .pageMargin()
                #endif
                .padding(.bottom, 12)
        }

        #if os(tvOS)
        if model.layout.isMarqueeFamily {
            MarqueeTVHomeRows(sections: model.homeSections,
                              continueWatching: continueWatchingItems) { section in
                homeSection(section)
            }
        } else {
            ForEach(model.homeSections, id: \.self) { section in
                homeSection(section)
            }
        }
        #else
        ForEach(model.homeSections, id: \.self) { section in
            homeSection(section)
        }
        #endif

        if featured == nil,
           (model.hubs.nextUp ?? []).isEmpty,
           model.comingSoon.isEmpty,
           !model.homeSections.contains(where: { model.homeShelf($0) != nil || $0 == .shortcuts }) {
            ContentUnavailableView(
                "Nothing new yet",
                systemImage: "house",
                description: Text("Continue watching, recently added titles, and upcoming releases will appear here.")
            )
            .frame(maxWidth: .infinity)
            .padding(.top, 80)
            #if os(tvOS)
            // Nothing here takes focus, and where the system's tab bar is
            // hidden (Marquee) it cannot either: go to the bar on screen.
            .task(id: leavesEmptyHome) { if leavesEmptyHome { leaveRootPage?() } }
            #endif
        }
        #if os(tvOS)
        // Out of the way, after the last row.
        CustomizeHomeButton { customizing = true }
            .pageMargin()
            .padding(.top, 24)
            .tvNavigationFocusSection()
        #endif
    }

    #if os(tvOS)
    /// Home is open on television and holds nothing the remote can reach.
    private var leavesEmptyHome: Bool {
        remoteKeys.isEmpty && !(model.homeRows?.rows.values.contains { !$0.items.isEmpty } ?? false)
            && remoteNavigation.selectedTab == .home && (remoteNavigation.paths[.home] ?? []).isEmpty
    }
    #endif

    @ViewBuilder
    private func homeSection(_ section: HomeSection) -> some View {
        switch section {
        case .continueWatching:
            MediaRow(
                title: "Continue Watching",
                remoteShelf: "shelf:0",
                items: continueWatchingItems,
                style: .landscape,
                landscapeCopyStyle: HomeLayoutPolicy.continueWatchingCopyStyle
            )
            .id("shelf:0")
        case .nextUp:
            MediaRow(title: "Next Up", remoteShelf: "shelf:1", items: model.hubs.nextUp ?? [], style: .landscape)
                .id("shelf:1")
        case .binging:
            BingeRail(home: bingeHome) { openBingeCard($0) }
                .id("binge-rail")
        case .watchlist:
            MediaRow(title: "Watchlist", remoteShelf: "shelf:4", items: model.watchlist)
                .id("shelf:4")
        case .favorites:
            MediaRow(title: "Favorites", remoteShelf: "shelf:5", items: model.favorites)
                .id("shelf:5")
        case .recentlyAdded:
            MediaRow(title: "Recently Added", remoteShelf: "shelf:2", items: recentlyAddedItems)
                .id("shelf:2")
        case .comingSoon:
            ComingSoonRow(entries: model.comingSoon)
                .id("shelf:3")
        case .row(let id):
            if let body = model.homeRows?.rows[String(id)] {
                CustomRowRail(rowId: id, body_: body)
                    .id("row:\(id)")
            }
        case .library, .shared:
            if let shelf = model.homeShelf(section) {
                MediaRow(title: shelf.title, remoteShelf: shelf.id, items: shelf.items,
                         destination: shelf.collection, sharedLibrary: shelf.shared)
                    .id(shelf.id)
            }
        case .shortcuts:
            HomeShortcutsRow(tiles: model.homeTiles)
        }
    }

    /// An invitation card opens the accept card; a plan the owner opened
    /// opens the join card with no invitation.
    private func openBingeCard(_ card: BingeRailCard) {
        let kind: BingeDialogRequest.Kind
        switch card.kind {
        case .invitation(let invitation): kind = .accept(invitation)
        case .open: kind = .open
        case .plan: return
        }
        bingeDialogs.open(.init(kind: kind, showId: card.item.id, showTitle: card.item.title, status: nil,
                                opener: BingeRail.key(card)),
                          scope: "home:binge", navigation: remoteNavigation)
    }

    private var recentlyAddedItems: [Item] {
        let items = model.hubs.recentlyAdded ?? []
        #if os(iOS)
        if shelfStyle.wide { return EncorePadHome.withoutFeature(items, feature: theaterFeature) }
        #endif
        return items
    }

    private var continueWatchingItems: [Item] {
        #if os(iOS)
        if shelfStyle.wide { return EncorePadHome.withoutFeature(allContinueWatching, feature: theaterFeature) }
        // Encore's feature is the first of them, drawn above the row.
        if model.layout == .encore {
            return TvHomeLayoutPolicy.shelfItems(allContinueWatching, feature: theaterFeature)
        }
        #endif
        #if os(tvOS)
        return TvHomeLayoutPolicy.shelfItems(allContinueWatching, feature: theaterFeature)
        #else
        return HomeLayoutPolicy.continueWatchingShelfItems(model.hubs.continueWatching ?? [], layout: model.layout)
        #endif
    }
}

#if os(tvOS)
/*
 Focus map — Marquee tvOS Home (Main.html)
   Top bar (shell)                                   ↑ from the first row
   Continue Watching  [card]* [card] [card] …        ← default focus: first card (*)
   Next Up / Watchlist / Favorites / Recently Added  ← each row one focus section
   Coming Soon, custom rows (existing components)
 • Up / Down move between rows; a row re-entered restores the card last focused
   in it (`defaultFocus` with user-initiated priority), else its first card.
 • Left / Right walk a row; the row scrolls to the screen edge while the row
   title and the focused card stay inside the safe area.
 • Select opens the item; Back from it returns to the same card.
 • The first card claims focus once, when Home first has content; later
   refreshes never move the viewer's focus. Rows drawn by the existing
   components (custom, Binging, Coming Soon) never claim it: when one is
   ordered first it is one Up from the default card.
 */
private struct MarqueeTVHomeRows<Fallback: View>: View {
    @EnvironmentObject private var model: AppModel
    let sections: [HomeSection]
    let continueWatching: [Item]
    @ViewBuilder let fallback: (HomeSection) -> Fallback
    @FocusState private var focus: MarqueeCardFocus?
    @State private var remembered: [String: Int] = [:]
    @State private var claimedFocus = false

    var body: some View {
        VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
            ForEach(sections, id: \.self) { section in
                switch section {
                case .continueWatching:
                    shelf("Continue Watching", "shelf:0", continueWatching, landscape: true)
                case .nextUp:
                    shelf("Next Up", "shelf:1", model.hubs.nextUp ?? [], landscape: true)
                case .watchlist:
                    shelf("Watchlist", "shelf:4", model.watchlist)
                case .favorites:
                    shelf("Favorites", "shelf:5", model.favorites)
                case .recentlyAdded:
                    shelf("Recently Added", "shelf:2", model.hubs.recentlyAdded ?? [])
                case .library, .shared:
                    if let library = model.homeShelf(section) {
                        shelf(library.title, library.id, library.items, seeAll: library)
                    }
                case .shortcuts:
                    MarqueeTVShortcutsShelf(tiles: model.homeTiles, focus: $focus, remembered: remembered["shelf:shortcuts"])
                        .id("shelf:shortcuts")
                default:
                    fallback(section)
                }
            }
        }
        .padding(.top, 8)
        .onChange(of: focus) { _, value in
            if let value { remembered[value.shelf] = value.item }
        }
        .task(id: firstCard) {
            guard !claimedFocus, let firstCard else { return }
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            if focus == nil { focus = firstCard }
            claimedFocus = true
        }
    }

    private var firstCard: MarqueeCardFocus? {
        for section in sections {
            let row: (String, [Item])?
            switch section {
            case .continueWatching: row = ("shelf:0", continueWatching)
            case .nextUp: row = ("shelf:1", model.hubs.nextUp ?? [])
            case .watchlist: row = ("shelf:4", model.watchlist)
            case .favorites: row = ("shelf:5", model.favorites)
            case .recentlyAdded: row = ("shelf:2", model.hubs.recentlyAdded ?? [])
            case .library, .shared: row = model.homeShelf(section).map { ($0.id, $0.items) }
            case .shortcuts: return MarqueeCardFocus(shelf: "shelf:shortcuts", item: 0)
            default: row = nil
            }
            if let (shelf, items) = row, let first = items.first {
                return MarqueeCardFocus(shelf: shelf, item: first.id)
            }
        }
        return nil
    }

    private func shelf(_ title: String, _ key: String, _ items: [Item], landscape: Bool = false,
                       seeAll: HomeShelf? = nil) -> some View {
        MarqueeTVShelf(title: title, shelf: key, items: items, landscape: landscape,
                       focus: $focus,
                       remembered: remembered[key].flatMap { id in
                           items.contains { $0.id == id } || (seeAll != nil && id == MarqueeTVSeeAllCard.focusID) ? id : nil
                       },
                       seeAll: seeAll)
            .id(key)
    }
}
#endif

enum HomeLayoutPolicy {
    static let continueWatchingCopyStyle: LandscapeCardCopyStyle = .accentPanel
    #if os(iOS)
    static let topLevelTabs = ["Home", "Libraries", "Search", "Downloads", "Settings"]
    static let offlineLaunchTab: HomeTab = .downloads
    #else
    static let topLevelTabs = ["Home", "Libraries", "Search", "Settings"]
    #endif

    /// The shelf leaves out only what is drawn above it. Marquee's Home starts
    /// with Continue Watching and has no hero, so there the shelf holds it all.
    static func continueWatchingShelfItems(_ items: [Item], layout: ViewerLayout) -> [Item] {
        guard !layout.isMarqueeFamily else { return items }
        return usesFeaturedHero ? Array(items.dropFirst()) : items
    }

    #if os(tvOS)
    static let usesFeaturedHero = false
    #else
    static let usesFeaturedHero = true
    #endif
}

private struct LibrariesDashboard: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @State private var groupingMenu = false
    #if os(tvOS)
    /// The library whose See All held focus last; the page starts on the first.
    @State private var lastLibrary: String?
    @State private var headingFocus: String?
    @State private var libraryFocused = false
    private var arrivalLibrary: String? {
        let shown = model.libraryCollections().map { "collection:" + $0.id }
        return lastLibrary.flatMap { shown.contains($0) ? $0 : nil } ?? shown.first
    }
    #endif

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                #if os(iOS)
                if phoneTitled {
                    HStack {
                        Text("Libraries").font(.largeTitle.bold()).foregroundStyle(Palette.onBg)
                        Spacer()
                        PhoneGearMenu()
                    }
                    .pageMargin().padding(.top, 8)
                }
                #endif
                // Encore shows shared libraries as shelves below instead.
                if model.features.sharedLibraries && model.layout != .encore {
                    SharedLibrariesEntry().pageMargin().padding(.top, 12)
                }
                if let error = model.homeError {
                    HomeRecoveryRow(error: error, scope: "libraries", returnFocus: "libraries:grouping")
                }
                if model.homeLoading && model.libraries.isEmpty {
                    ProgressView()
                        .tint(Palette.tint)
                        .frame(maxWidth: .infinity)
                        .padding(.top, 80)
                } else if model.libraries.isEmpty && !(model.layout == .encore && !model.sharedServers.isEmpty) {
                    ContentUnavailableView(
                        "Your library is empty",
                        systemImage: "rectangle.stack",
                        description: Text("Add a library in the Cinema web app, then refresh.")
                    )
                    .frame(maxWidth: .infinity)
                    .padding(.top, 80)
                    Button("Refresh") { Task { await model.loadHome() } }
                        .shelfActionButtonStyle()
                        .remoteControl("libraries:refresh", label: "Refresh libraries") { Task { await model.loadHome() } }
                } else {
                    if !model.libraries.isEmpty { libraryHeading }
                    ForEach(model.libraryCollections()) { collection in
                        MediaRow(
                            title: collection.title,
                            items: model.previewItems(for: collection),
                            collection: collection,
                            destination: collection,
                            count: countLine(collection)
                        )
                    }
                    if model.layout == .encore { SharedLibraryShelves() }
                }
            }
            .padding(.bottom, 36)
        }
        #if os(tvOS)
        .onRemoteFocusChange(remoteNavigation) {
            guard remoteNavigation.activeScope == "libraries" else { return }
            let key = remoteNavigation.focusedKey
            libraryFocused = key?.hasPrefix("collection:") == true
            headingFocus = libraryFocused ? nil : key
            if libraryFocused { lastLibrary = key }
        }
        .modifier(ArrivalFocus(tab: .libraries, landing: headingFocus, inContent: libraryFocused, ready: arrivalLibrary != nil) {
            guard let arrivalLibrary else { return false }
            // The rows may have loaded in this same update.
            updateRemoteOrder()
            return remoteNavigation.focusControl(scope: "libraries", key: arrivalLibrary)
        })
        #endif
        .background(Palette.bg.ignoresSafeArea())
        .remoteScope("libraries")
        .remoteChoicePresentation(isPresented: $groupingMenu, scope: "libraries:grouping") {
            if groupingMenu {
                RemoteChoicePanel(scope: "libraries:grouping", title: "Group by", choices: LibraryGrouping.allCases.map { grouping in
                    RemoteChoice(id: grouping.rawValue, label: grouping.label, selected: model.libraryGrouping == grouping) { model.setLibraryGrouping(grouping) }
                })
            }
        }
        .onAppear { model.loadShared(); updateRemoteOrder() }
        .onChange(of: [model.layout == .encore, model.features.sharedLibraries, model.phase == .ready]) { _, _ in model.loadShared() }
        .onChange(of: model.sharedServers) { _, _ in updateRemoteOrder() }
        .onChange(of: model.libraryCollections().map(\.id)) { _, _ in updateRemoteOrder() }
        .onChange(of: model.features.sharedLibraries) { _, _ in updateRemoteOrder() }
        .onChange(of: model.homeError) { _, _ in updateRemoteOrder() }
        #if os(iOS)
        .toolbar(.hidden, for: .navigationBar)
        .refreshable { await model.loadHome() }
        #endif
    }

    private func updateRemoteOrder() {
        #if os(tvOS)
        let grouping = ["libraries:grouping"]
        #else
        let grouping: [String] = []
        #endif
        // A Cinema remote must not be offered an entry that is not on screen.
        let shared = model.features.sharedLibraries && model.layout != .encore ? ["libraries:shared"] : []
        let servers = model.layout == .encore ? model.sharedServers.flatMap { server in
            server.offline ? ["shared:source-refresh:" + server.id] : server.shelves.map { "collection:shared:" + $0.id }
        } : []
        remoteNavigation.setOrder(scope: "libraries", keys: grouping + shared + (model.homeError == nil ? [] : ["libraries:retry"]) + (model.libraries.isEmpty ? ["libraries:refresh"] : []) + model.libraryCollections().map { "collection:" + $0.id } + servers, columns: 1)
    }
    /// Encore says how many titles each shelf stands for.
    private func countLine(_ collection: LibraryCollection) -> String? {
        guard model.layout == .encore else { return nil }
        let totals = collection.libraries.compactMap { model.libraryTotals[$0.id] }
        guard totals.count == collection.libraries.count else { return nil }
        return SharedShelvesCopy.count(totals.reduce(0, +), kind: collection.kind)
    }
    private func openGrouping() {
        remoteNavigation.openModal(scope: "libraries:grouping", opener: "libraries:grouping") { groupingMenu = false }
        groupingMenu = remoteNavigation.activeScope == "libraries:grouping"
    }

    #if os(iOS)
    /// A phone's Libraries has its own title row, which carries the gear.
    private var phoneTitled: Bool { model.layout == .encore || PhoneGearMenu.isShown(model: model) }
    private var headingTitle: String { phoneTitled ? "On this server" : "Libraries" }
    #else
    private let headingTitle = "Libraries"
    #endif

    private var libraryHeading: some View {
        HStack {
            Text(headingTitle)
                #if os(tvOS)
                .font(.system(size: 30, weight: .semibold))
                #else
                .font(.headline.weight(.semibold))
                #endif
                .foregroundColor(Palette.onBg)
            #if os(tvOS)
            Button("Group by") { openGrouping() }
                .shelfActionButtonStyle()
                .remoteControl("libraries:grouping", label: "Group by") { openGrouping() }
            Spacer()
            #else
            Spacer()
            Picker("Group by", selection: Binding(get: { model.libraryGrouping }, set: { model.setLibraryGrouping($0) })) {
                ForEach(LibraryGrouping.allCases) { grouping in Text(grouping.label).tag(grouping) }
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: 280)
            #endif

        }
        .pageMargin()
        .padding(.top, 18)
        // Group by is left of everything under it; the whole line leads to it.
        .tvNavigationFocusSection()
    }
}

private struct FeaturedHero: View {
    let item: Item
    let compact: Bool

    var body: some View {
        NavigationLink(value: item.route) {
            #if os(iOS)
            if compact {
                compactHero
            } else {
                expansiveHero
            }
            #else
            expansiveHero
            #endif
        }
        .marqueeDarkGround()
        .featuredButtonStyle()
        .titleQuickActions(item)
        .accessibilityLabel("\(heroAction) \(item.title)")
        #if os(iOS)
        // The outer inset is applied to the link. The card itself separately
        // accepts that finite width before its loaded artwork is clipped.
        .modifier(IOSHomeHeroLayout(compact: compact))
        #endif
    }

    #if os(iOS)
    private var compactHero: some View {
        ZStack(alignment: .bottomLeading) {
            AuthImage(
                path: item.backdrop ?? item.poster,
                targetSize: CGSize(
                    width: 430,
                    height: HomeHeroMetrics.compactHeight
                )
            )
            .modifier(IOSHomeHeroArtworkLayout())

            LinearGradient(
                stops: [
                    .init(color: .clear, location: 0.18),
                    .init(color: .black.opacity(0.24), location: 0.5),
                    .init(color: Palette.bg.opacity(0.92), location: 1)
                ],
                startPoint: .top,
                endPoint: .bottom
            )

            VStack(alignment: .leading, spacing: 7) {
                Text("CONTINUE")
                    .font(.system(size: 10, weight: .bold, design: .rounded))
                    .tracking(1.7)
                    .foregroundStyle(Palette.accent)

                Text(item.showTitle ?? item.title)
                    .font(.system(size: 25, weight: .heavy, design: .rounded))
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .shadow(color: .black.opacity(0.6), radius: 8, y: 2)

                if item.showTitle != nil {
                    Text(episodeSubtitleForHero(item))
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.white.opacity(0.78))
                        .lineLimit(1)
                }

                HStack(spacing: 12) {
                    ForEach(compactFacts, id: \.self) { fact in
                        Text(fact)
                    }
                    if let resolutionBadge {
                        IOSWebMediaBadge(badge: resolutionBadge)
                    }
                }
                .font(.system(size: 12, weight: .medium, design: .rounded))
                .foregroundStyle(.white.opacity(0.7))

                if heroProgress > 0 {
                    GeometryReader { geometry in
                        ZStack(alignment: .leading) {
                            Capsule().fill(.white.opacity(0.2))
                            Capsule()
                                .fill(Palette.accent)
                                .frame(width: geometry.size.width * heroProgress)
                        }
                    }
                    .frame(height: 3)
                }

                HStack(spacing: 10) {
                    Label(heroAction, systemImage: "play.fill")
                        .font(.system(size: 13, weight: .bold, design: .rounded))
                        .foregroundStyle(Palette.accentInk)
                        .padding(.horizontal, 14)
                        .frame(height: 38)
                        .background(Palette.accent, in: Capsule())

                    if let remaining = continueWatchingTimeRemaining(item) {
                        Text(remaining)
                            .font(.system(size: 11, weight: .medium, design: .rounded))
                            .foregroundStyle(.white.opacity(0.58))
                    }
                }
            }
            .padding(16)
        }
        .modifier(IOSHomeHeroCardLayout())
        // Clipping hides the rest of a filled picture but leaves it tappable,
        // over the rows above and below.
        .contentShape(Rectangle())
    }

    private var compactFacts: [String] {
        var facts: [String] = []
        if let year = item.year { facts.append(String(year)) }
        if let runtime = item.runtimeMs, runtime > 0 {
            facts.append(DetailView.compactRuntimeLabel(runtime))
        }
        return facts
    }

    private var resolutionBadge: ItemMetadataBadge? {
        guard let resolution = resolutionLabel(item.resolution) else { return nil }
        return ItemMetadataBadge(
            kind: .resolution,
            symbol: "",
            mark: resolution,
            accessibilityLabel: resolution
        )
    }

    private var heroProgress: CGFloat {
        CGFloat(progressFraction(item.watch, runtimeMs: item.runtimeMs))
    }
    #endif

    private var expansiveHero: some View {
        ZStack(alignment: .bottomLeading) {
            AuthImage(path: item.backdrop ?? item.poster)
                .frame(maxWidth: .infinity)
                .frame(height: heroHeight)
                .clipped()
            LinearGradient(
                colors: [.clear, Palette.bg.opacity(0.18), Palette.bg],
                startPoint: .top,
                endPoint: .bottom
            )
            VStack(alignment: .leading, spacing: 8) {
                Text(item.showTitle ?? item.title)
                    #if os(tvOS)
                    .font(.system(size: 78, weight: .bold))
                    #else
                    .font(compact ? .title.bold() : .largeTitle.bold())
                    #endif
                    .foregroundColor(.white)
                    .lineLimit(2)
                if item.showTitle != nil {
                    Text(episodeSubtitleForHero(item))
                        #if os(tvOS)
                        .font(.system(size: 26, weight: .medium))
                        #else
                        .font(.headline)
                        #endif
                        .foregroundColor(.white.opacity(0.82))
                        .lineLimit(1)
                }
                if !heroMetadata.isEmpty {
                    Text(heroMetadata)
                        #if os(tvOS)
                        .font(.system(size: 22, weight: .medium))
                        .foregroundColor(Palette.muted)
                        #else
                        .font(.system(.callout, design: .monospaced).weight(.semibold))
                        .foregroundColor(.white.opacity(0.72))
                        #endif
                        .lineLimit(1)
                }
                #if os(tvOS)
                Label(heroAction, systemImage: "play.fill")
                    .font(.system(size: 26, weight: .medium))
                    .foregroundColor(Palette.onBg)
                    .padding(.horizontal, 20).padding(.vertical, 10)
                    .background(Palette.surfaceHi, in: Capsule())
                #else
                Label(heroAction, systemImage: "play.fill")
                    .font(.system(.headline, design: .monospaced).weight(.bold))
                    .foregroundColor(Palette.accentInk)
                    .padding(.horizontal, 16).padding(.vertical, 10)
                    .background(Palette.accent, in: Capsule())
                #endif
            }
            .padding(.horizontal, screenHPad)
            .padding(.bottom, 24)
        }
        .clipShape(RoundedRectangle(cornerRadius: heroCornerRadius, style: .continuous))
        // Clipping hides the rest of a filled picture but leaves it tappable,
        // over the rows above and below.
        .contentShape(Rectangle())
    }

    private var heroHeight: CGFloat {
        #if os(tvOS)
        return 470
        #else
        return compact ? 290 : 430
        #endif
    }

    private var heroCornerRadius: CGFloat {
        #if os(tvOS)
        return 24
        #else
        return 0
        #endif
    }

    private var heroMetadata: String {
        var parts: [String] = []
        if let year = item.year { parts.append(String(year)) }
        if let runtime = item.runtimeMs, runtime > 0 {
            let totalMinutes = runtime / 60_000
            let hours = totalMinutes / 60
            let minutes = totalMinutes % 60
            parts.append(hours > 0 ? "\(hours)h \(minutes)m" : "\(minutes)m")
        }
        if let resolution = resolutionLabel(item.resolution) { parts.append(resolution) }
        return parts.joined(separator: "   ·   ")
    }

    private var heroAction: String {
        progressFraction(item.watch, runtimeMs: item.runtimeMs) > 0 ? "Resume" : "View details"
    }
}

#if os(iOS)
enum HomeHeroMetrics {
    static let compactHeight: CGFloat = 238
    static let cornerRadius: CGFloat = 18
    static let horizontalInset = screenHPad
}

/// Aspect-fill artwork must not enlarge the stack that also positions the
/// title and controls. Crop it inside the card's proposed width first.
struct IOSHomeHeroArtworkLayout: ViewModifier {
    func body(content: Content) -> some View {
        GeometryReader { geometry in
            content
                .frame(width: geometry.size.width, height: geometry.size.height)
                .clipped()
        }
        .frame(height: HomeHeroMetrics.compactHeight)
    }
}

struct IOSHomeHeroCardLayout: ViewModifier {
    func body(content: Content) -> some View {
        GeometryReader { geometry in
            content
                .frame(
                    width: geometry.size.width,
                    height: HomeHeroMetrics.compactHeight
                )
                .clipShape(RoundedRectangle(
                    cornerRadius: HomeHeroMetrics.cornerRadius,
                    style: .continuous
                ))
                .overlay {
                    RoundedRectangle(
                        cornerRadius: HomeHeroMetrics.cornerRadius,
                        style: .continuous
                    )
                    .stroke(.white.opacity(0.08), lineWidth: 0.5)
                }
        }
        .frame(height: HomeHeroMetrics.compactHeight)
    }
}

struct IOSHomeHeroLayout: ViewModifier {
    let compact: Bool

    func body(content: Content) -> some View {
        content.padding(.horizontal, compact ? HomeHeroMetrics.horizontalInset : 0)
    }
}
#endif

private struct EmptyLibraryCategory: View {
    let title: String
    var body: some View {
        ContentUnavailableView(
            "No \(title)",
            systemImage: "rectangle.stack",
            description: Text("No matching library shares are configured on this server.")
        )
        .background(Palette.bg.ignoresSafeArea())
        .navigationTitle(title)
    }
}

private func episodeSubtitleForHero(_ item: Item) -> String {
    var parts: [String] = []
    if let season = item.seasonNumber, let episode = item.episodeNumber {
        parts.append("S\(season) E\(episode)")
    }
    parts.append(item.title)
    return parts.joined(separator: "  ")
}

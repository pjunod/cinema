import SwiftUI

// Encore's shared vocabulary: which layout a view is drawn under, the page
// margin, and the destinations each device offers. Screens stay in their own
// files; Encore's containers are in EncoreShell.swift.

private struct EncoreLayoutKey: EnvironmentKey { static let defaultValue = false }
/// The horizontal margin a page adds inside the safe area.
private struct PageMarginKey: EnvironmentKey { static let defaultValue = screenHPad }

extension EnvironmentValues {
    /// Whether this view is drawn under the Encore layout.
    var encoreLayout: Bool {
        get { self[EncoreLayoutKey.self] }
        set { self[EncoreLayoutKey.self] = newValue }
    }
    /// The one page margin. Every page, row and heading reads it, so an Encore
    /// screen cannot have an edge of its own.
    ///
    /// On Apple TV the safe area already insets a page by 80 pt. The other
    /// layouts add `screenHPad` (64) to that and Live TV and library rows add
    /// more, which is why their edges fall at 108, 144 and 168. Encore adds
    /// nothing: its content starts at 80 on every screen.
    var pageMargin: CGFloat {
        get { self[PageMarginKey.self] }
        set { self[PageMarginKey.self] = newValue }
    }
}

enum EncoreMetrics {
    /// What a page adds to the safe area.
    static let pageMargin: CGFloat = {
        #if os(tvOS)
        0
        #else
        screenHPad
        #endif
    }()
    #if os(iOS)
    /// An iPad window with a regular width. A narrow one is drawn as a phone.
    static let widePageMargin: CGFloat = 32

    @MainActor static func isWide(_ sizeClass: UserInterfaceSizeClass?) -> Bool {
        !HomeTab.usesPhoneBar && sizeClass == .regular
    }
    #endif
}

private struct PageMarginModifier: ViewModifier {
    @Environment(\.pageMargin) private var margin
    func body(content: Content) -> some View { content.padding(.horizontal, margin) }
}

private struct EncoreEnvironment: ViewModifier {
    let active: Bool
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    #endif
    func body(content: Content) -> some View {
        #if os(iOS)
        let wide = active && EncoreMetrics.isWide(horizontalSizeClass)
        content
            .environment(\.encoreLayout, active)
            .environment(\.pageMargin, wide ? EncoreMetrics.widePageMargin : screenHPad)
            .environment(\.shelfStyle, ShelfStyle(encore: active, wide: wide))
        #else
        content
            .environment(\.encoreLayout, active)
            .environment(\.pageMargin, active ? EncoreMetrics.pageMargin : screenHPad)
        #endif
    }
}

/// Clips above the view only, or not at all: rows still run to the sides and
/// the bottom of the screen.
private struct HeaderEdge: Shape {
    let clips: Bool
    func path(in rect: CGRect) -> Path {
        let everywhere = rect.insetBy(dx: -4000, dy: -4000)
        guard clips else { return Path(everywhere) }
        return Path(CGRect(x: everywhere.minX, y: rect.minY, width: everywhere.width, height: everywhere.maxY - rect.minY))
    }
}

private struct EncoreRailModifier: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.scrollClipDisabled(encore)
        #else
        // A row inside a page's margin still runs to the edge of the screen.
        content.scrollClipDisabled(encore)
        #endif
    }
}

private struct EncorePageScrollModifier: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.scrollClipDisabled(encore).clipShape(HeaderEdge(clips: encore))
        #else
        content
        #endif
    }
}

private struct EncorePagePaddingModifier: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.padding(encore ? .vertical : .all)
        #else
        content.padding(encore ? .vertical : .all).padding(.horizontal, encore ? EncoreMetrics.pageMargin : 0)
        #endif
    }
}

private struct EncoreRailPadding: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    let length: CGFloat
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.padding(encore ? .vertical : .all, length)
        #else
        content.padding(length)
        #endif
    }
}

extension View {
    /// A rail's own padding, less the sides on an Encore television page.
    func encoreRailPadding(_ length: CGFloat) -> some View { modifier(EncoreRailPadding(length: length)) }
    /// Inset a page, row or heading by the layout's one page margin.
    func pageMargin() -> some View { modifier(PageMarginModifier()) }
    /// Everything below is drawn under Encore, or under another layout.
    func encoreEnvironment(_ active: Bool) -> some View { modifier(EncoreEnvironment(active: active)) }
    /// A horizontal rail that runs to the screen edge under Encore; on
    /// television a card at the page edge then keeps its whole focus ring.
    func encoreRail() -> some View { modifier(EncoreRailModifier()) }
    /// A page's vertical scroll under a fixed header: under Encore on
    /// television it clips at the header only, for the same reason.
    func encorePageScroll() -> some View { modifier(EncorePageScrollModifier()) }
    /// The system padding around a page, less the sides Encore already has.
    func encorePagePadding() -> some View { modifier(EncorePagePaddingModifier()) }
}

// MARK: - Destinations

/// Where Encore keeps each page. Pure, so the rules are tested as rules.
enum EncoreNavigation {
    /// The kind of library a television tab stands for.
    static func libraryKind(_ tab: HomeTab) -> String? {
        switch tab {
        case .movies: return "movie"
        case .shows: return "show"
        default: return nil
        }
    }

    static func tab(kind: String) -> HomeTab? {
        switch kind {
        case "movie": return .movies
        case "show": return .shows
        default: return nil
        }
    }

    /// The remote scope of a library tab's own page: the library's, exactly as
    /// when the same library is opened from Libraries.
    static func libraryScope(_ tab: HomeTab) -> String {
        libraryKind(tab).map { "library:category:" + $0 } ?? "restricted"
    }

    /// The television's tabs, at most five.
    ///
    /// Movies and Shows are the server's one movie library and one show
    /// library. Any other library, or any shared one, makes them one Libraries
    /// tab instead. `shared` is nil until the server has answered, which counts
    /// as "maybe": Libraries reaches everything.
    ///
    /// Recordings and Channels are views inside Live TV. A server without Live
    /// TV has nowhere to put them, so there they keep their own tabs.
    static func televisionTabs(libraryKinds: [String], shared: Bool?, features: ServerFeatures) -> [HomeTab] {
        let outside: [HomeTab] = features.liveTv ? [.liveTv]
            : [.recordings, .libraryChannels].filter { $0.isVisible(features) }
        let onePerKind = Set(libraryKinds).count == libraryKinds.count
            && !libraryKinds.isEmpty && libraryKinds.allSatisfy { tab(kind: $0) != nil }
        var libraries: [HomeTab] = [.libraries]
        if onePerKind, shared == false {
            let own = [HomeTab.movies, .shows].filter { libraryKinds.contains(libraryKind($0)!) }
            if 2 + own.count + outside.count <= HomeTab.phoneBarLimit { libraries = own }
        }
        return [.home] + libraries + outside + [.search]
    }

    /// A phone's tabs, less what the server has switched off. Which page is
    /// open never changes them.
    static func phoneTabs(_ features: ServerFeatures) -> [HomeTab] { tabletTabs(features) + [.search] }

    /// The tablet's pill. Search is the round button beside it. Channels is a
    /// view inside Live TV, with a tab only on a server that has no Live TV.
    static func tabletTabs(_ features: ServerFeatures) -> [HomeTab] {
        [.home, .libraries, features.liveTv ? .liveTv : .libraryChannels].filter { $0.isVisible(features) }
    }

    /// Every page iPhone and iPad have a way to.
    static func touchTabs(_ features: ServerFeatures) -> [HomeTab] { phoneTabs(features) + profileTabs(features) }

    /// Behind the profile button on iPhone and iPad.
    static func profileTabs(_ features: ServerFeatures) -> [HomeTab] {
        [.recordings, .downloads, .settings].filter { $0.isVisible(features) }
    }

    struct Placement: Equatable {
        var tab: HomeTab
        var paths: [HomeTab: [Route]]
        var liveView: LiveTvBrowseView?
    }

    /// The same page and history, in the tabs this device shows. `tabs` is
    /// nil when Encore is not the layout.
    static func place(_ old: Placement, tabs: [HomeTab]?, collection: (String) -> LibraryCollection?) -> Placement {
        var new = old
        let tabs = tabs ?? []
        // Out of Libraries, when Movies and Shows have taken its place.
        if !tabs.isEmpty, !tabs.contains(.libraries), let own = tabs.first(where: { libraryKind($0) != nil }) {
            var path = new.paths[.libraries] ?? []
            var target = own
            if case .collection(let library) = path.first, let match = tab(kind: library.kind), tabs.contains(match) {
                target = match
                path.removeFirst()
            }
            if !(new.paths[.libraries] ?? []).isEmpty {
                new.paths[.libraries] = []
                new.paths[target] = path
            }
            if new.tab == .libraries { new.tab = target }
        }
        // Back into Libraries, when they have not. The page the viewer is on
        // goes first; Libraries holds one history, and keeps its own if it has one.
        let gone = [HomeTab.movies, .shows].filter { !tabs.contains($0) }.sorted { a, _ in a == new.tab }
        for tab in gone {
            let path = new.paths[tab] ?? []
            if new.tab == tab || (!path.isEmpty && (new.paths[.libraries] ?? []).isEmpty) {
                new.paths[.libraries] = (libraryKind(tab).flatMap(collection).map { [.collection($0)] } ?? []) + path
            }
            if new.tab == tab { new.tab = .libraries }
            if new.paths[tab] != nil { new.paths[tab] = nil }
        }
        // Recordings and Channels are views of Live TV, where they have no page of their own.
        if tabs.contains(.liveTv), !tabs.contains(new.tab), new.tab == .recordings || new.tab == .libraryChannels {
            new.liveView = new.tab == .recordings ? .recordings : .channels
            new.tab = .liveTv
        }
        return new
    }
}

extension AppModel {
    /// Every page Encore has a way to on this device; nil in another layout.
    var encoreTabs: [HomeTab]? {
        guard layout == .encore else { return nil }
        #if os(tvOS)
        return encoreTelevisionTabs
        #else
        return EncoreNavigation.touchTabs(features)
        #endif
    }

    var encoreTelevisionTabs: [HomeTab] {
        EncoreNavigation.televisionTabs(libraryKinds: libraries.map { Self.canonicalLibraryKind($0.kind) },
                                        shared: features.sharedLibraries ? hasSharedLibraries : false,
                                        features: features)
    }
}

/// Encore's Movies or Shows tab: the library itself, with no list of libraries
/// in front of it.
struct EncoreLibraryRoot: View {
    @EnvironmentObject private var model: AppModel
    let tab: HomeTab
    var body: some View {
        if let library = EncoreNavigation.libraryKind(tab).flatMap(model.collection(kind:)) {
            LibraryView(collection: library)
                .remoteScope(EncoreNavigation.libraryScope(tab))
                .id(library.libraries.map(\.id))
        } else {
            ProgressView().tint(Palette.tint)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Palette.bg.ignoresSafeArea())
        }
    }
}

/// A top-level page opened over another one, so Back returns to it.
struct EncorePushedPage: View {
    let tab: HomeTab
    var body: some View {
        switch tab {
        case .recordings: DvrRecordingsRootView()
        case .settings: SettingsView()
        #if os(iOS)
        case .downloads: DownloadsView()
        #endif
        default: EmptyView()
        }
    }
}

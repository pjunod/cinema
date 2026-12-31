import SwiftUI

// The Home rows a layout adds for libraries, and its Shortcuts row
// (docs/features/HOME-LIBRARY-PLACEMENT.md).

/// Another server's library as Home holds it.
struct HomeSharedLibrary: Equatable {
    let row: SharedLibraryRow
    /// False while its Source has not told us what it is called.
    let named: Bool
    var items: [Item] = []
    var total: Int? = nil
}

/// One tile of the Shortcuts row.
struct HomeTile: Identifiable, Equatable {
    enum Target: Equatable {
        case route(Route)
        case tab(HomeTab)
    }
    let key: String
    let title: String
    var detail: String? = nil
    let symbol: String
    let target: Target
    var id: String { key }

    /// The tiles this app can draw, in the server's order. A library or screen
    /// this viewer does not have gets no tile.
    static func tiles(_ shortcuts: [HomeLayoutEntry], collections: [LibraryCollection],
                      shared: [String: HomeSharedLibrary], features: ServerFeatures) -> [HomeTile] {
        shortcuts.compactMap { entry in
            if entry.shared != nil {
                guard let library = shared[entry.key] else { return nil }
                let from = SharedLibraryCopy.sourceName(library.row.sourceName)
                return HomeTile(key: entry.key, title: library.named ? library.row.name : from,
                                detail: library.named ? "From \(from)" : nil, symbol: "rectangle.stack.badge.person.crop",
                                target: .route(.sharedLibrary(library.row, parent: nil, title: nil)))
            }
            if entry.key.hasPrefix("library:") {
                guard let collection = collections.first(where: { entry.key == "library:\($0.libraries.first?.id ?? 0)" })
                else { return nil }
                return HomeTile(key: entry.key, title: collection.title, detail: "On this server",
                                symbol: "rectangle.stack", target: .route(.collection(collection)))
            }
            if entry.key.hasPrefix("row:") {
                guard let id = entry.rowId, let title = entry.title else { return nil }
                return HomeTile(key: entry.key, title: title, symbol: "square.grid.2x2",
                                target: .route(.customRow(id, title: title)))
            }
            guard let tab = HomeKey.destination(entry.key), tab.isVisible(features) else { return nil }
            return HomeTile(key: entry.key, title: HomeKey.destinationTitles[entry.key] ?? tab.title,
                            symbol: tab.symbol, target: .tab(tab))
        }
    }
}

/// A library's Home row, this server's or another's.
struct HomeShelf: Equatable {
    /// The row's stable name for scrolling and the remote.
    let id: String
    let title: String
    let items: [Item]
    var total: Int? = nil
    /// Where "see all" goes, and its remote key.
    let route: Route
    let seeAllKey: String
    var collection: LibraryCollection? = nil
    var shared: SharedLibraryRow? = nil
}

extension AppModel {
    /// The row `section` draws; nil when it is not a library's, or holds nothing.
    func homeShelf(_ section: HomeSection) -> HomeShelf? {
        switch section {
        case .library(let id):
            guard let items = libraryPreviews[id], !items.isEmpty,
                  let collection = homeLibraryCollections.first(where: { $0.libraries.first?.id == id }) else { return nil }
            return HomeShelf(id: "shelf:library\(id)", title: collection.title, items: items, total: libraryTotals[id],
                             route: .collection(collection), seeAllKey: "collection:" + collection.id, collection: collection)
        case .shared(let ref):
            guard let library = homeShared[ref.key], !library.items.isEmpty else { return nil }
            return HomeShelf(id: "shelf:shared-\(ref.importId)-\(ref.libraryId)", title: library.row.name,
                             items: library.items, total: library.total,
                             route: .sharedLibrary(library.row, parent: nil, title: nil),
                             seeAllKey: "collection:shared:" + library.row.id, shared: library.row)
        default:
            return nil
        }
    }

    var homeTiles: [HomeTile] {
        HomeTile.tiles(homeRows?.shortcuts ?? [], collections: homeLibraryCollections,
                       shared: homeShared, features: features)
    }

    /// Home's sections in the server's order, without library rows and a
    /// Shortcuts row that have nothing to show.
    var homeSections: [HomeSection] {
        HomeSectionOrder.sections(rows: homeRows,
                                  fallbackLibraries: homeRowsFailed ? libraries.map(\.id) : []).filter { section in
            switch section {
            case .library, .shared: return homeShelf(section) != nil
            case .shortcuts: return !homeTiles.isEmpty
            default: return true
            }
        }
    }

    /// This server''s libraries one to a collection, which is what a Home row or
    /// tile for a library opens.
    var homeLibraryCollections: [LibraryCollection] { libraryCollections(grouping: .share) }

    /// Read the shared libraries `rows` names: what each is called, and the
    /// newest titles of those Home draws as rows. Servers are read side by
    /// side; one that is away leaves its rows out.
    func loadHomeShared(_ rows: HomeRows) async {
        let shown = rows.layout.compactMap(\.shared)
        let wanted = Set(shown + rows.shortcuts.compactMap(\.shared))
        guard !wanted.isEmpty else { homeShared = [:]; return }
        let client: SharedLibraryClient
        let assigned: [SharedLibraryAssignment]
        do {
            client = try sharedLibraryClient()
            assigned = try await client.assignments()
            try client.requireCurrent()
        } catch APIError.http(403), APIError.http(404) {
            if !Task.isCancelled { homeShared = [:] }
            return
        } catch {
            // This server could not be asked; what is shown stays.
            return
        }
        guard !Task.isCancelled else { return }
        homeShared = homeShared.filter { key, _ in wanted.contains { $0.key == key } }
        let sources = Dictionary(grouping: wanted, by: \.importId)
        await withTaskGroup(of: Void.self) { group in
            for (importId, refs) in sources {
                let here = assigned.filter { $0.importId == importId }
                group.addTask { @MainActor in
                    await self.readHomeSource(refs, assigned: here, shown: Set(shown), client: client)
                }
            }
        }
    }

    private func readHomeSource(_ refs: [HomeSharedRef], assigned: [SharedLibraryAssignment],
                                shown: Set<HomeSharedRef>, client: SharedLibraryClient) async {
        // A server that waits for a Plex account link is not read: its tile
        // opens the page that says so, and its rows are left out.
        let readable = SharedPlexAccountLink.split(assigned).readable
        let named: [SharedLibraryRow]? = readable.isEmpty ? [] : (try? await client.libraries(readable))
        for ref in refs {
            var library: HomeSharedLibrary?
            if let assignment = assigned.first(where: { $0.libraryId == ref.libraryId }) {
                if let row = named?.first(where: { $0.identity == assignment.identity }) {
                    library = HomeSharedLibrary(row: row, named: true)
                    if shown.contains(ref), let page = try? await Self.newest(row, client: client) {
                        library?.items = page.items.compactMap { SharedItems.shared.item($0, in: row) }
                        library?.total = page.total
                    }
                } else {
                    let source = SharedLibraryCopy.sourceName(assignment.sourceName)
                    library = HomeSharedLibrary(row: SharedLibraryRow(identity: assignment.identity, name: source,
                                                                      sourceName: assignment.sourceName, kind: ""),
                                                named: false)
                }
            }
            guard !Task.isCancelled, (try? client.requireCurrent()) != nil else { return }
            homeShared[ref.key] = library
        }
    }
}

/// Open what a tile stands for.
@MainActor
func openHomeTile(_ tile: HomeTile, navigation: RemoteNavigationCoordinator, encore: Bool, compact: Bool) {
    switch tile.target {
    case .route(let route):
        navigation.navigate(to: route)
    case .tab(let tab):
        #if os(iOS)
        // Encore's bottom pill has no Recordings tab; it is pushed, as the
        // profile button does.
        if encore, tab == .recordings,
           EncoreShellGeometry.usesBottomPill(phone: HomeTab.usesPhoneBar, compact: compact) {
            navigation.navigate(to: .page(tab))
            return
        }
        #endif
        navigation.selectedTab = tab
        navigation.synchronizeRoute()
    }
}

/// A tile's face: what it is, and whose.
struct HomeTileLabel: View {
    let tile: HomeTile

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: tile.symbol).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(tile.title)
                    #if os(tvOS)
                    .font(.system(size: 26, weight: .semibold))
                    #else
                    .font(.subheadline.weight(.semibold))
                    #endif
                    .lineLimit(1)
                if let detail = tile.detail {
                    Text(detail)
                        #if os(tvOS)
                        .font(.system(size: 20))
                        #else
                        .font(.caption)
                        #endif
                        .opacity(0.7)
                        .lineLimit(1)
                }
            }
        }
    }
}

/// The Shortcuts row, on touch screens and on Standard television.
struct HomeShortcutsRow: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let tiles: [HomeTile]
    #if os(iOS)
    @Environment(\.shelfStyle) private var shelfStyle
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Shortcuts")
                #if os(tvOS)
                .font(.system(size: 30, weight: .semibold))
                #else
                .font(shelfStyle.heading)
                #endif
                .foregroundStyle(Palette.onBg)
                .accessibilityAddTraits(.isHeader)
                .pageMargin()
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: spacing) {
                    ForEach(tiles) { tile in button(tile) }
                }
                .pageMargin()
                #if os(tvOS)
                .padding(.vertical, 10)
                #endif
            }
        }
        .padding(.vertical, 10)
        .tvNavigationFocusSection()
        .id("shelf:shortcuts")
    }

    private var spacing: CGFloat {
        #if os(tvOS)
        return 24
        #else
        return 10
        #endif
    }

    private func button(_ tile: HomeTile) -> some View {
        let open = {
            #if os(iOS)
            openHomeTile(tile, navigation: navigation, encore: model.layout == .encore, compact: sizeClass == .compact)
            #else
            openHomeTile(tile, navigation: navigation, encore: false, compact: false)
            #endif
        }
        return Button(action: open) {
            #if os(tvOS)
            HomeTileLabel(tile: tile).frame(minHeight: 72)
            #else
            HomeTileLabel(tile: tile)
                .foregroundStyle(Palette.onBg)
                .padding(.horizontal, 14)
                .frame(minWidth: 140, minHeight: 56, alignment: .leading)
                .background(Palette.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay { RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Palette.outline) }
            #endif
        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        #else
        .buttonStyle(.plain)
        #endif
        .accessibilityIdentifier("home-shortcut-" + tile.key)
        .remoteControl("shortcut:" + tile.key, label: tile.title, activate: open)
    }
}

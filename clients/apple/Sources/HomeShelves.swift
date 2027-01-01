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
    /// The pictures on the tile's face; empty draws the icon card.
    var artwork: [Item] = []
    var id: String { key }

    private static let posterKinds: Set<String> = ["movie", "show", "book", "audiobook"]

    /// What a tile shows of `items`, newest first: up to three posters when
    /// the first with artwork has one, else that one picture (§2.1).
    static func artwork(_ items: [Item]) -> [Item] {
        let drawable = items.filter { picture(of: $0, poster: true) != nil }
        guard let first = drawable.first else { return [] }
        guard showsPosters(first) else { return [first] }
        return Array(drawable.lazy.filter(showsPosters).prefix(3))
    }

    static func showsPosters(_ item: Item) -> Bool { posterKinds.contains(item.kind) }

    /// The picture a tile draws for a title: its poster, or for a single
    /// picture its backdrop, and the other where that one is missing.
    static func picture(of item: Item, poster: Bool) -> String? {
        let order = poster ? [item.poster, item.backdrop] : [item.backdrop, item.poster]
        return order.compactMap { $0 }.first { !$0.isEmpty }
    }

    /// The tiles this app can draw, in the server's order. A library or screen
    /// this viewer does not have gets no tile.
    static func tiles(_ shortcuts: [HomeLayoutEntry], collections: [LibraryCollection],
                      shared: [String: HomeSharedLibrary], features: ServerFeatures,
                      previews: [Int: [Item]] = [:], rows: [String: HomeRowBody] = [:]) -> [HomeTile] {
        shortcuts.compactMap { entry in
            if entry.shared != nil {
                guard let library = shared[entry.key] else { return nil }
                let from = SharedLibraryCopy.sourceName(library.row.sourceName)
                return HomeTile(key: entry.key, title: library.named ? library.row.name : from,
                                detail: library.named ? "From \(from)" : nil,
                                symbol: library.named ? librarySymbol(library.row.kind, otherwise: "rectangle.stack.badge.person.crop")
                                    : "rectangle.stack.badge.person.crop",
                                target: .route(.sharedLibrary(library.row, parent: nil, title: nil)),
                                artwork: artwork(library.items))
            }
            if entry.key.hasPrefix("library:") {
                guard let collection = collections.first(where: { entry.key == "library:\($0.libraries.first?.id ?? 0)" })
                else { return nil }
                return HomeTile(key: entry.key, title: collection.title, detail: "On this server",
                                symbol: librarySymbol(collection.kind, otherwise: "rectangle.stack"),
                                target: .route(.collection(collection)),
                                artwork: artwork(collection.libraries.first.flatMap { previews[$0.id] } ?? []))
            }
            if entry.key.hasPrefix("row:") {
                guard let id = entry.rowId, let title = entry.title else { return nil }
                let row = rows[String(id)]
                return HomeTile(key: entry.key, title: title,
                                detail: row.map { "\($0.total.formatted()) \($0.total == 1 ? "title" : "titles")" },
                                symbol: "square.grid.2x2", target: .route(.customRow(id, title: title)),
                                artwork: artwork(row?.items ?? []))
            }
            guard let tab = HomeKey.destination(entry.key), tab.isVisible(features) else { return nil }
            return HomeTile(key: entry.key, title: HomeKey.destinationTitles[entry.key] ?? tab.title,
                            symbol: tab.symbol, target: .tab(tab))
        }
    }

    private static func librarySymbol(_ kind: String, otherwise: String) -> String {
        if kind == "home" || kind == "homevideos" { return "video" }
        let symbol = SharedLibraryCopy.librarySymbol(kind)
        return symbol == SharedLibraryCopy.librarySymbol("") ? otherwise : symbol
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
                       shared: homeShared, features: features,
                       previews: libraryPreviews, rows: homeRows?.rows ?? [:])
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

    /// Read the shared libraries `rows` names: what each is called, and its
    /// newest titles, a few for one that is only a shortcut. Servers are read
    /// side by side; one that is away leaves its rows out and its tiles bare.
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
                    // A row draws a page; a tile only needs its pictures.
                    if let page = try? await Self.newest(row, client: client, limit: shown.contains(ref) ? 24 : 6) {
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

/// A tile's face, a 16:9 card: pictures of what it opens under its title, or
/// its icon where there are none. The button around it says where focus is.
struct HomeTileCard: View {
    let tile: HomeTile
    let width: CGFloat
    var cornerRadius: CGFloat = 12

    #if os(tvOS)
    private let inset: CGFloat = 18
    private let symbolSize: CGFloat = 56
    #else
    private let inset: CGFloat = 12
    private let symbolSize: CGFloat = 32
    #endif

    /// The seam between two pictures.
    private static let gap: CGFloat = 2

    static func height(width: CGFloat) -> CGFloat { (width * 9 / 16).rounded() }

    var body: some View {
        let height = Self.height(width: width)
        let pictured = !tile.artwork.isEmpty
        ZStack(alignment: .bottomLeading) {
            if pictured {
                pictures(height: height)
                LinearGradient(stops: [.init(color: .clear, location: 0.35),
                                       .init(color: .black.opacity(0.9), location: 1)],
                               startPoint: .top, endPoint: .bottom)
            } else {
                Palette.surfaceHi
                Image(systemName: tile.symbol)
                    .font(.system(size: symbolSize, weight: .semibold))
                    .foregroundStyle(Palette.accent)
                    .padding(inset)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                    .accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(tile.title)
                    #if os(tvOS)
                    .font(.system(size: 26, weight: .semibold))
                    #else
                    .font(.subheadline.weight(.semibold))
                    #endif
                    .foregroundStyle(pictured ? Color.white : Palette.onBg)
                if let detail = tile.detail {
                    Text(detail)
                        #if os(tvOS)
                        .font(.system(size: MarqueeTVMetrics.secondary))
                        #else
                        .font(.caption)
                        #endif
                        .foregroundStyle(pictured ? Color.white.opacity(0.75) : Palette.muted)
                }
            }
            .lineLimit(1)
            .padding(inset)
        }
        .frame(width: width, height: height)
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
        // A filled picture is wider or taller than its column.
        .contentShape(Rectangle())
    }

    private func pictures(height: CGFloat) -> some View {
        let count = CGFloat(max(1, tile.artwork.count))
        let column = (width - Self.gap * (count - 1)) / count
        let posters = tile.artwork.first.map(HomeTile.showsPosters) ?? false
        return HStack(spacing: Self.gap) {
            ForEach(tile.artwork) { item in
                AuthImage(path: HomeTile.picture(of: item, poster: posters),
                          // Sized to cover the column, so the crop stays sharp.
                          targetSize: CGSize(width: column, height: max(height, column * 1.5)))
                    .frame(width: column, height: height)
                    .clipped()
            }
        }
        // The seam is a dark line in every appearance.
        .background(Color.black)
        .accessibilityHidden(true)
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
        VStack(alignment: .leading, spacing: headingGap) {
            Text("Shortcuts")
                #if os(tvOS)
                .font(.system(size: 30, weight: .semibold))
                #else
                .font(shelfStyle.heading)
                #endif
                .foregroundStyle(Palette.onBg)
                .accessibilityAddTraits(.isHeader)
                #if os(iOS)
                .frame(minHeight: shelfStyle.headingHeight)
                #endif
                .pageMargin()
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: spacing) {
                    ForEach(tiles) { tile in button(tile) }
                }
                .pageMargin()
                #if os(tvOS)
                // Room for the focus ring, scale and shadow.
                .padding(.vertical, 28)
                #endif
            }
            .encoreRail()
        }
        .padding(.vertical, rowPadding)
        .tvNavigationFocusSection()
        .id("shelf:shortcuts")
    }

    #if os(tvOS)
    private let headingGap: CGFloat = 12
    private let rowPadding: CGFloat = 10
    private let spacing: CGFloat = 24
    private var cardWidth: CGFloat { model.posterSize.landscapeWidth }
    private let cornerRadius: CGFloat = 11
    #else
    private var headingGap: CGFloat { shelfStyle.headingGap }
    private var rowPadding: CGFloat { shelfStyle.rowPadding }
    private var spacing: CGFloat { shelfStyle.spacing }
    private var cardWidth: CGFloat { shelfStyle.landscapeWidth(model.posterSize) }
    private var cornerRadius: CGFloat { shelfStyle.encore ? 12 : 11 }
    #endif

    private func button(_ tile: HomeTile) -> some View {
        let open = {
            #if os(iOS)
            openHomeTile(tile, navigation: navigation, encore: model.layout == .encore, compact: sizeClass == .compact)
            #else
            openHomeTile(tile, navigation: navigation, encore: false, compact: false)
            #endif
        }
        return Button(action: open) {
            HomeTileCard(tile: tile, width: cardWidth, cornerRadius: cornerRadius)
        }
        .posterButtonStyle()
        .accessibilityIdentifier("home-shortcut-" + tile.key)
        .remoteControl("shortcut:" + tile.key, label: tile.title, activate: open)
    }
}

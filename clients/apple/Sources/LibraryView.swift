import SwiftUI

// The index ForEach also has group IDs. A row target must not resolve to
// that horizontal index before ScrollViewProxy reaches the vertical rows.
private enum LibraryScrollTarget: Hashable {
    case row(String)
}

enum TVLibraryNavigation {
    static func survivingBookmark(_ id: Int, previous: [Int], current: [Int]) -> Int? {
        if current.contains(id) { return id }
        guard let index = previous.firstIndex(of: id) else { return current.first }
        let available = Set(current)
        return previous.dropFirst(index + 1).first(where: available.contains)
            ?? previous.prefix(index).reversed().first(where: available.contains)
            ?? current.first
    }
}

struct LibraryView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    let collection: LibraryCollection

    @StateObject private var state = LibraryGridCoordinator()
    @State private var sort: LibrarySort = .title
    @State private var filter: WatchFilter = .all
    /// Which titles to list: on disk (default), offloaded, or everything.
    /// Remembered per signed-in user on this device: one "id=value" line each,
    /// so two people sharing an Apple TV keep their own choice.
    @AppStorage("plurx.libraryPresenceByUser") private var presenceByUser = ""
    @State private var query = ""
    /// Empty until the viewer chooses: each layout has its own first view.
    @AppStorage("plurx.libraryPresentation") private var chosenPresentation = ""
    @State private var expandedGroup: String?
    @State private var selectedGroup: String?
    @State private var choiceMenu: String?
    @State private var contentBookmark: String?
    @State private var toolbarReturn: String?
    @State private var contentOwnedFocus = false
    #if os(tvOS)
    @State private var toolbarFocus: String?
    @State private var titleFocused = false
    #endif
    @State private var preparingJump = false
    @State private var jumpGroups: [LibraryGroup] = []
    @State private var searchNonce = UUID()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.encoreLayout) private var encoreLayout

    init(collection: LibraryCollection) {
        self.collection = collection
        _sort = State(initialValue: collection.supportsRecordedSort ? .recorded : .title)
    }

    private var encoreTV: Bool {
        #if os(tvOS)
        encoreLayout
        #else
        false
        #endif
    }
    private var presentation: String { chosenPresentation.isEmpty ? (encoreLayout ? "grid" : "rows") : chosenPresentation }
    private var rows: Bool { presentation != "grid" }
    /// Encore's grid fills the page with whole columns; the other layouts fit
    /// what they can of a fixed width.
    #if os(tvOS)
    private var posterWidth: CGFloat { encoreTV ? EncoreTVGrid.width(model.posterSize) : model.posterSize.posterWidth }
    private var landscapeWidth: CGFloat { encoreTV ? EncoreTVGrid.landscapeWidth(model.posterSize) : model.posterSize.landscapeWidth }
    private var cardSpacing: CGFloat { encoreTV ? EncoreTVGrid.spacing : 18 }
    #else
    @Environment(\.shelfStyle) private var shelfStyle
    @Environment(\.pageMargin) private var margin
    @Environment(\.dismiss) private var dismissPage
    /// The width of the page, and so of Encore's columns.
    @State private var pageWidth: CGFloat = 0
    @State private var scrolledPastTitle = false
    /// What `jumpGroups` was made from.
    @State private var lettersOf: String?
    private var shownTitles: String { "\(loadKey):\(filter):\(query)" }
    private var offersLetters: Bool { sort == .title && !shelfStyle.wide && visibleItems.count > 24 }
    private var trailingMargin: CGFloat { offersLetters ? EncoreLetterScrubber.width : margin }
    private var grid: EncoreGridMetrics {
        EncoreGridMetrics(width: max(1, pageWidth - margin - (rows ? margin : trailingMargin)), wide: shelfStyle.wide, size: model.posterSize)
    }
    private var posterWidth: CGFloat { !encoreLayout ? model.posterSize.posterWidth : rows ? shelfStyle.posterWidth(model.posterSize) : grid.cardWidth }
    private var landscapeWidth: CGFloat { shelfStyle.landscapeWidth(model.posterSize) }
    private var cardSpacing: CGFloat { encoreLayout ? shelfStyle.spacing : 18 }
    #endif

    private var items: [Item] { state.items }
    private var visibleItems: [Item] { state.visibleItems }
    private var loading: Bool { state.loading }
    private var error: String? { state.error }
    private var loadedCount: Int { state.loadedCount }
    private var total: Int { state.total }
    private var complete: Bool { state.complete }
    @State private var gridColumns = 1
    @State private var visibleIndices: Set<Int> = []
    /// The open panel's segment, when it has more than one.
    @State private var panelPart: String?
    #if os(tvOS)
    @FocusState private var focusedItem: Int?
    @State private var arrived = false
    @State private var typing = false
    private var bookmarkedItem: Int? { contentBookmark.flatMap { Int($0.dropFirst(5)) } ?? visibleItems.first?.id }
    /// Opening a library lands on its first title. A viewer who has already
    /// moved, or is coming back to one, is left where they are.
    private func arrive() {
        guard encoreTV, !arrived, remoteNavigation.activeScope == remoteScope else { return }
        arrived = true
        updateRemoteOrder()
        if remoteNavigation.focusedKey?.hasPrefix("item:") != true, let id = bookmarkedItem {
            remoteNavigation.focusControl(scope: remoteScope, key: "item:\(id)")
        }
    }
    #endif

    private var sorts: [LibrarySort] {
        LibrarySort.allCases.filter { $0 != .recorded || collection.supportsRecordedSort }
    }

    private var columns: [GridItem] {
        #if os(iOS)
        if encoreLayout { return grid.items }
        #endif
        return encoreTV ? EncoreTVGrid.columns(model.posterSize) : [GridItem(.adaptive(minimum: model.posterSize.posterWidth), spacing: 18, alignment: .top)]
    }

    private var searchPrompt: Text? {
        #if os(tvOS)
        Text("Find a title in this library").foregroundColor(Palette.muted)
        #else
        nil
        #endif
    }

    private var presenceKey: String { String(model.userId ?? 0) }
    private var presence: LibraryPresence {
        let line = presenceByUser.split(separator: "\n").first { $0.hasPrefix(presenceKey + "=") }
        return line.flatMap { LibraryPresence(rawValue: String($0.dropFirst(presenceKey.count + 1))) } ?? .disk
    }
    private func setPresence(_ value: LibraryPresence) {
        var lines = presenceByUser.split(separator: "\n").map(String.init).filter { !$0.hasPrefix(presenceKey + "=") }
        lines.append("\(presenceKey)=\(value.rawValue)")
        presenceByUser = lines.joined(separator: "\n")
    }
    private var loadKey: String { "\(collection.id):\(sort.rawValue):\(presence.rawValue)" }

    var body: some View {
        ScrollViewReader { proxy in
            page(proxy)
            .background(Palette.bg.ignoresSafeArea())
            #if os(tvOS)
            // One section for the whole page: Down from the tabs returns to the
            // title the viewer was on, not to whichever control is overhead.
            .modifier(EncoreTVPageEntry(focus: $focusedItem, target: bookmarkedItem))
            .onChange(of: visibleItems.isEmpty, initial: true) { _, empty in if !empty { arrive() } }
            .navigationTitle("")
            #else
            .navigationTitle(collection.title)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            #if os(iOS)
            .toolbar { if !encoreLayout { libraryToolbar } }
            // Encore draws the title, count and Back itself.
            .toolbar(encoreLayout ? .hidden : .automatic, for: .navigationBar)
            .swipeBack(encoreLayout)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { pageWidth = $0 }
            #endif
            .remoteChoicePresentation(isPresented: Binding(get: { choiceMenu != nil }, set: { if !$0 { choiceMenu = nil } }), scope: remoteScope + ":" + (choiceMenu ?? "view")) {
                if let menu = choiceMenu {
                    RemoteChoicePanel(scope: remoteScope + ":" + menu, title: panelTitle(menu), choices: choices(for: panelPart ?? menu), tabs: panelTabs(menu))
                }
            }
            .onAppear {
                updateRemoteOrder()
                remoteNavigation.setSearch(scope: remoteScope, nonce: searchNonce) { query = $0 }
            }
            .onTitleChange { state.apply($0) }
            .onChange(of: visibleItems.map(\.id)) { previous, current in
                updateRemoteOrder()
                guard let key = contentBookmark, let id = Int(key.dropFirst(5)),
                      !current.contains(id) else { return }
                let survivor = TVLibraryNavigation.survivingBookmark(id, previous: previous, current: current)
                contentBookmark = survivor.map { "item:\($0)" }
                if remoteNavigation.activeScope == remoteScope, contentOwnedFocus {
                    remoteNavigation.focusControl(scope: remoteScope, key: contentBookmark ?? "library:view")
                }
            }
            .onChange(of: rows) { _, _ in updateRemoteOrder() }
            .onChange(of: gridColumns) { _, _ in updateRemoteOrder() }
            #if os(tvOS)
            // Rows shows its titles after the page has taken focus, so the
            // platform had already started on View. Encore arrives by itself.
            .modifier(ArrivalFocus(landing: toolbarFocus, inContent: titleFocused || encoreTV, ready: !visibleItems.isEmpty) {
                guard let key = contentBookmark ?? visibleItems.first.map({ "item:\($0.id)" }) else { return false }
                updateRemoteOrder()
                return remoteNavigation.focusControl(scope: remoteScope, key: key)
            })
            #endif
            .onRemoteFocusChange(remoteNavigation) {
                guard remoteNavigation.activeScope == remoteScope else { return }
                #if os(tvOS)
                // Also when nothing here holds focus, such as on the rail.
                titleFocused = remoteNavigation.focusedKey?.hasPrefix("item:") == true
                toolbarFocus = titleFocused ? nil : remoteNavigation.focusedKey
                #endif
                guard let key = remoteNavigation.focusedKey else { return }
                contentOwnedFocus = key.hasPrefix("item:")
                guard key.hasPrefix("item:"),
                      let id = Int(key.dropFirst(5)) else { return }
                contentBookmark = key
                selectedGroup = (rows ? state.groups : jumpGroups).first(where: { $0.items.contains(where: { $0.id == id }) })?.id
            }
            .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
                let key = remoteNavigation.requestedFocus
                guard remoteNavigation.activeScope == remoteScope, let key, key.hasPrefix("item:"),
                      let id = Int(key.dropFirst(5)) else { return }
                if rows, let group = state.groups.first(where: { $0.items.contains(where: { $0.id == id }) }) {
                    proxy.scrollTo(LibraryScrollTarget.row(group.id), anchor: .center)
                } else { proxy.scrollTo(id, anchor: .center) }
            }
            .task(id: loadKey) { await load() }
            .task(id: rows) { state.presentationChanged(rows: rows) }
            .task(id: query) { await state.queryChanged(query) }
            .task(id: filter) { state.filterChanged(filter) }
            .navigationDestination(item: $expandedGroup) { key in
                LibraryGroupView(state: state, groupID: key, title: state.groups.first { $0.id == key }?.label ?? key,
                                 landscape: collection.supportsRecordedSort, parentScope: remoteScope, dismiss: { expandedGroup = nil }, reload: load)
            }
            .onDisappear {
                if expandedGroup == nil { state.stop() }
                visibleIndices.removeAll()
                remoteNavigation.removeSearch(scope: remoteScope, nonce: searchNonce)
            }
        }
    }

    @ViewBuilder private func page(_ proxy: ScrollViewProxy) -> some View {
        #if os(iOS)
        if encoreLayout { encoreTouchPage(proxy) } else { standardPage(proxy) }
        #else
        standardPage(proxy)
        #endif
    }

    private func standardPage(_ proxy: ScrollViewProxy) -> some View {
        VStack(alignment: .leading, spacing: encoreTV ? 0 : 12) {
            #if !os(tvOS)
            libraryHeader(proxy: proxy)
            #endif
            #if os(tvOS)
            // One header line: title and count on the left, the tools
            // and the title filter on the right. It replaces the stacked
            // title, counter, field and letter index that cost about
            // 460 pt before the first poster.
            Group { if encoreTV { encoreToolbar } else { tvToolbar } }
                .remoteContentReturn(to: toolbarReturn ?? contentBookmark ?? visibleItems.first.map { "item:\($0.id)" }) { toolbarReturn = nil }
            #endif
            ScrollView {
                #if os(tvOS)
                // However deep the viewer is, one Back returns to the
                // toolbar. Back from the toolbar is outside this adapter
                // and leaves the library natively.
                VStack(alignment: .leading, spacing: 12) {
                    // Keep the preamble in the results scroll. Only the
                    // occasional lines (other libraries, clear filters,
                    // an incomplete load) remain; the one-line header
                    // above is short enough that a whole poster card,
                    // title and metadata still fit under it.
                    if encoreTV {
                        // Encore's Back leaves the page (contract §4.2).
                        encorePreamble
                        stateContent
                            .padding(.top, EncoreTVBrowseMetrics.contentGap)
                            .padding(.bottom, 60)
                    } else {
                        // Around the preamble too: Back on Clear filters or Retry
                        // left the library.
                        VStack(alignment: .leading, spacing: 12) {
                            tvPreamble
                            stateContent.padding(.bottom, 36)
                        }
                        .remoteContentBack(to: "library:view") {
                            // Where Back left the content; Down returns there.
                            toolbarReturn = contentBookmark
                        }
                    }
                }
                #else
                stateContent.padding(.bottom, 36)
                #endif
            }
            .encorePageScroll()
            .accessibilityIdentifier("library-results")
            #if os(tvOS)
            // Bound the results focus section to its viewport, so titles
            // scrolled above it cannot compete with the fixed toolbar.
            .focusSection()
            #endif
            #if os(iOS)
            .refreshable { await load() }
            #endif
        }
        .pageMargin()
    }

    #if os(tvOS)
    @ViewBuilder
    private var tvPreamble: some View {
        let others = collection.libraries.count > 1
        let filtered = filter != .all || !query.isEmpty
        if others || filtered {
            HStack(alignment: .firstTextBaseline, spacing: 24) {
                if others {
                    Text(collection.libraries.map(\.name).joined(separator: ", "))
                        .font(.system(size: 22, weight: .medium))
                        .foregroundStyle(Palette.muted)
                        .lineLimit(1)
                }
                Spacer(minLength: 0)
                if filtered {
                    Button("Clear filters") { filter = .all; query = "" }
                        .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                }
            }
            .padding(.horizontal, tvRowInset)
            .padding(.top, 8)
        }
        if let error {
            HStack(spacing: 24) {
                Text("Incomplete library: \(error)")
                    .font(.system(size: 22, weight: .medium))
                    .foregroundStyle(Palette.muted)
                Button("Retry") { Task { await state.retry() } }
                    .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
            }
            .padding(.horizontal, tvRowInset)
        }
    }
    #endif

    @ViewBuilder
    private func libraryHeader(proxy: ScrollViewProxy) -> some View {
        summary
        TextField("Find a title in this library", text: $query, prompt: searchPrompt)
            #if os(iOS)
            .textFieldStyle(.roundedBorder)
            #endif
            .accessibilityLabel("Find a title in this library")
            .remoteControl("library:search", label: "Find a title") {}
        if rows && !state.groups.isEmpty {
            ScrollView(.horizontal) {
                HStack(spacing: 8) {
                    ForEach(state.groups) { group in
                        Button(group.label) {
                            selectedGroup = group.id
                            withAnimation(reduceMotion ? nil : .default) { proxy.scrollTo(LibraryScrollTarget.row(group.id), anchor: .top) }
                            #if os(tvOS)
                            if let item = group.items.first {
                                remoteNavigation.focusControl(scope: remoteScope, key: "item:\(item.id)")
                            }
                            #endif
                        }
                        .shelfActionButtonStyle()
                        .tint(selectedGroup == group.id ? Palette.accent : Palette.muted)
                        .accessibilityLabel("Jump to \(group.label)")
                        .accessibilityAddTraits(selectedGroup == group.id ? .isSelected : [])
                    }
                }
                .padding(.vertical, 8)
            }
            .accessibilityIdentifier("library-group-index")
        }
        if let error {
            HStack {
                Text("Incomplete library: \(error)").foregroundColor(Palette.muted)
                Button("Retry") { Task { await state.retry() } }
            }
        }
    }

    private var summary: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 4) {
                Text(state.summary)
                    .font(.system(.subheadline, design: .monospaced))
                    .foregroundColor(Palette.muted)
                    .accessibilityIdentifier("library-loaded-summary")
                if collection.libraries.count > 1 {
                    Text(collection.libraries.map(\.name).joined(separator: ", "))
                        .font(.caption)
                        .foregroundColor(Palette.muted)
                        .lineLimit(2)
                }
            }
            Spacer()
            if filter != .all || !query.isEmpty {
                Button("Clear filters") { filter = .all; query = "" }
            }
        }
        .padding(.top, 8)
    }

    @ViewBuilder
    private var stateContent: some View {
        #if os(tvOS)
        if encoreTV && visibleItems.isEmpty { encoreEmpty } else { loadedContent }
        #else
        if encoreLayout && visibleItems.isEmpty { encoreTouchEmpty } else { loadedContent }
        #endif
    }

    @ViewBuilder
    private var loadedContent: some View {
        if loading && items.isEmpty {
            ProgressView().tint(Palette.accent)
                .frame(maxWidth: .infinity).padding(.top, 80)
        } else if let error, items.isEmpty {
            ContentUnavailableView(
                "Couldn't load \(collection.title)",
                systemImage: "exclamationmark.triangle",
                description: Text(error)
            )
            .frame(maxWidth: .infinity)
        } else if visibleItems.isEmpty {
            ContentUnavailableView(
                !complete ? "Still loading — \(loadedCount) of \(total) titles checked" :
                (filter == .all && query.isEmpty ? "This library is empty" : "No matching titles"),
                systemImage: "rectangle.stack",
                description: filter == .all && query.isEmpty ? nil : Text("Clear the title or watch filter to see more.")
            )
            .frame(maxWidth: .infinity)
        } else if rows {
            LazyVStack(alignment: .leading, spacing: 28) {
                ForEach(state.groups) { group in
                    #if os(iOS)
                    let tracksIndex = encoreLayout
                    let finalRow = group.id == state.groups.last?.id
                    #endif
                    VStack(alignment: .leading, spacing: rowHeadingSpacing) {
                        #if os(tvOS)
                        // A heading is text. Its action is the tile at the
                        // end of the row, so Down from a poster reaches the
                        // next row's posters instead of a right-hand button.
                        HStack(alignment: .firstTextBaseline, spacing: 14) {
                            Text(group.label)
                                .font(.system(size: encoreTV ? MarqueeTVMetrics.section : 30, weight: .semibold))
                                .foregroundStyle(Palette.onBg)
                                .accessibilityAddTraits(.isHeader)
                                .accessibilityIdentifier("library-group-heading-\(group.id)")
                            Text("\(group.items.count)\(complete ? "" : " loaded")")
                                .font(.system(size: MarqueeTVType.size(22, marquee: encoreTV), weight: .medium))
                                .foregroundStyle(Palette.muted)
                        }
                        .padding(.horizontal, tvRowInset)
                        #else
                        HStack {
                            Text(group.label).font(encoreLayout ? shelfStyle.heading : .title2.bold()).accessibilityAddTraits(.isHeader)
                                .accessibilityIdentifier("library-group-heading-\(group.id)")
                            Text("\(group.items.count)\(complete ? "" : " loaded")").foregroundColor(Palette.muted)
                            Spacer()
                            Button(encoreLayout ? "See all" : "View all") { expandedGroup = group.id }
                            .modifier(EncoreQuietLink())
                            .accessibilityLabel("View all \(group.label) items")
                            .remoteControl("group:\(group.id)", label: "View all \(group.label) items") { expandedGroup = group.id }
                        }
                        #endif
                        ScrollViewReader { rowProxy in
                        ScrollView(.horizontal) {
                            LazyHStack(alignment: .top, spacing: cardSpacing) {
                                ForEach(rowItems(group)) { item in
                                    NavigationLink(value: item.route) {
                                        if collection.supportsRecordedSort {
                                            LandscapeCard(item: item, width: landscapeWidth)
                                        } else {
                                            PosterCard(item: item, width: posterWidth)
                                        }
                                    }
                                    .posterButtonStyle()
                                    .titleQuickActions(item)
                                    .id(item.id)
                                    .accessibilityIdentifier("item:\(item.id)")
                                    #if os(tvOS)
                                    .focused($focusedItem, equals: item.id)
                                    #endif
                                    .remoteControl("item:\(item.id)", label: item.title) { remoteNavigation.navigate(to: item.route) }
                                }
                                #if os(tvOS)
                                if group.items.count > Self.tvRowCap {
                                Button { expandedGroup = group.id } label: {
                                    LibraryGroupAllTile(count: group.items.count,
                                                        width: collection.supportsRecordedSort ? landscapeWidth : posterWidth,
                                                        landscape: collection.supportsRecordedSort)
                                }
                                .posterButtonStyle()
                                .accessibilityLabel("View all \(group.label) items")
                                .remoteControl("group:\(group.id)", label: "View all \(group.label) items") { expandedGroup = group.id }
                                }
                                #endif
                            }
                            #if os(tvOS)
                            // Keep the lifted first/last card and its ring inside
                            // the horizontal viewport when focus restores to the last tile.
                            .padding(.leading, tvRowInset)
                            .padding(.trailing, 36)
                            .padding(.vertical, 16)
                            #else
                            .padding(.vertical, 12)
                            #endif
                        }
                        .encoreRail()
                        .accessibilityIdentifier("library-row-\(group.id)")
                        // Each row is its own focus section: Down from any
                        // poster lands in the next row in one press, even when
                        // that row is shorter and nothing sits directly below.
                        .tvNavigationFocusSection()
                        .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
                            let key = remoteNavigation.requestedFocus
                            guard remoteNavigation.activeScope == remoteScope, let key, key.hasPrefix("item:"), let id = Int(key.dropFirst(5)), rowItems(group).contains(where: { $0.id == id }) else { return }
                            rowProxy.scrollTo(id, anchor: .center)
                        }
                        }
                    }
                    #if os(iOS)
                    // The first row intersecting the viewport owns the pinned
                    // index. At the end the last row may never reach the top.
                    .onGeometryChange(for: Bool.self) { geometry in
                        guard tracksIndex else { return false }
                        let frame = geometry.frame(in: .scrollView(axis: .vertical))
                        let end = geometry.bounds(of: .scrollView(axis: .vertical))?.height ?? 0
                        if frame.maxY <= 0 || frame.minY >= end { return false }
                        if finalRow, frame.maxY <= end - 23 { return true }
                        return frame.minY <= 16
                    } action: { active in
                        if active, selectedGroup != group.id { selectedGroup = group.id }
                    }
                    #endif
                    // Outermost: a lazy stack finds a row it has not built yet
                    // only by the ID on the outside of it.
                    .id(LibraryScrollTarget.row(group.id))
                }
            }
        } else {
            LazyVGrid(columns: columns, alignment: .leading, spacing: encoreTV ? EncoreTVGrid.rowSpacing : 24) {
                ForEach(Array(visibleItems.enumerated()), id: \.element.id) { index, item in
                    NavigationLink(value: item.route) {
                        PosterCard(item: item, width: posterWidth)
                    }
                    .posterButtonStyle()
                    .titleQuickActions(item)
                    .id(item.id)
                    .accessibilityIdentifier("item:\(item.id)")
                    #if os(tvOS)
                    .focused($focusedItem, equals: item.id)
                    #endif
                    .remoteControl("item:\(item.id)", label: item.title) { remoteNavigation.navigate(to: item.route) }
                    .onAppear {
                        visibleIndices.insert(index)
                        Task { await state.fetchUntil(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: index, columns: gridColumns)) }
                    }
                    .onDisappear { visibleIndices.remove(index) }
                }
            }
            .onGeometryChange(for: Int.self) { geometry in
                LibraryGridPrefetch.columns(width: Double(geometry.size.width),
                                            minimumWidth: Double(posterWidth), spacing: Double(cardSpacing))
            } action: { measured in
                #if os(iOS)
                let columns = encoreLayout ? grid.columns : measured
                #else
                let columns = measured
                #endif
                gridColumns = columns
                if let last = visibleIndices.max() {
                    Task { await state.fetchUntil(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: last, columns: columns)) }
                }
            }
        }
    }

    private var remoteScope: String { "library:" + collection.id }
    #if os(tvOS)
    /// Clearance for the focused card's ring inside a clipped row. Encore's
    /// rows are not clipped at the sides, so they keep the page's one edge.
    private var tvRowInset: CGFloat { encoreLayout ? 0 : 24 }
    /// A row shows its first 20 titles; a longer group ends in an "All <n>"
    /// tile, so opening the group costs at most 20 Right presses.
    static let tvRowCap = 20
    private func rowItems(_ group: LibraryGroup) -> [Item] { Array(group.items.prefix(Self.tvRowCap)) }
    private var remoteKeys: [String] { ["library:view", "library:sort", "library:filter", "library:files", "library:jump", "library:search"] + (rows ? state.groups.flatMap { group in rowItems(group).map { "item:\($0.id)" } + (group.items.count > Self.tvRowCap ? ["group:\(group.id)"] : []) } : visibleItems.map { "item:\($0.id)" }) }
    #else
    private func rowItems(_ group: LibraryGroup) -> [Item] { group.items }
    private var remoteKeys: [String] { ["library:view", "library:sort", "library:filter", "library:files", "library:jump", "library:search"] + (rows ? state.groups.flatMap { ["group:\($0.id)"] + $0.items.map { "item:\($0.id)" } } : visibleItems.map { "item:\($0.id)" }) }
    #endif
    private func updateRemoteOrder() {
        #if os(tvOS)
        if encoreTV {
            // Titles first: the first key is where a switched-to page puts focus,
            // so nothing is offered until there is something worth landing on.
            let tools = ["library:search", "library:sort", "library:filter", "library:files", "library:view"]
            let titles = remoteKeys.filter { $0.hasPrefix("item:") || $0.hasPrefix("group:") }
            if titles.isEmpty && loading { return }
            let empty = titles.isEmpty ? ["library:recover"] : []
            remoteNavigation.setOrder(scope: remoteScope, keys: empty + titles + tools, columns: rows ? 1 : gridColumns)
            return
        }
        #endif
        remoteNavigation.setOrder(scope: remoteScope, keys: remoteKeys, columns: rows ? 1 : gridColumns)
    }
    private func openChoices(_ menu: String) {
        let scope = remoteScope + ":" + menu
        panelPart = nil
        remoteNavigation.openModal(scope: scope, opener: "library:" + menu) { choiceMenu = nil }
        if remoteNavigation.activeScope == scope { choiceMenu = menu }
    }
    private var rowHeadingSpacing: CGFloat {
        #if os(tvOS)
        return 4
        #else
        return 12
        #endif
    }

    #if os(tvOS)
    /// Encore's: what the library is, then controls that name what they hold.
    private var encoreToolbar: some View {
        EncoreTVToolbar(title: collection.title, count: encoreCount) {
            let search = { typing = true }
            Button(action: search) {
                HStack(spacing: 12) {
                    Image(systemName: "magnifyingglass")
                    if !query.isEmpty { Text(query).lineLimit(1).frame(maxWidth: 220).fixedSize() }
                }
            }
            .buttonStyle(EncoreTVChipStyle(round: query.isEmpty))
            .accessibilityLabel("Find a title in this library")
            .accessibilityValue(query)
            .accessibilityIdentifier("library:search")
            .remoteControl("library:search", label: "Find a title", activate: search)
            ForEach(["sort", "filter", "files", "view"], id: \.self) { menu in
                Button { openChoices(menu) } label: { EncoreTVValueLabel(name: menu == "filter" ? "Show" : menu.capitalized, value: encoreValue(menu)) }
                    .buttonStyle(EncoreTVChipStyle())
                    .accessibilityIdentifier("library:" + menu)
                    .remoteControl("library:" + menu, label: menu.capitalized) { openChoices(menu) }
            }
        }
        .encoreTVKeyboard(isPresented: $typing, text: $query, prompt: "Find a title in this library")
    }
    #endif
    private var encoreCount: String? {
        guard total > 0 || complete else { return nil }
        return EncoreLibraryCount.text(kind: collection.kind, total: complete ? items.count : total, shown: visibleItems.count,
                                       filtered: filter != .all || !query.isEmpty, complete: complete)
    }
    private func encoreValue(_ menu: String) -> String {
        switch menu {
        case "sort": return sort == .title ? "Title" : sort.label
        case "filter": return filter == .all ? "All" : filter.label
        case "files": return presence == .everything ? "All" : presence.label
        default: return presentation.capitalized
        }
    }
    #if os(tvOS)
    /// The page is short of titles: a failed or partial load, said once above
    /// whatever did arrive.
    @ViewBuilder private var encorePreamble: some View {
        if let error, !items.isEmpty {
            HStack(spacing: 24) {
                Text("Incomplete library: \(error)")
                    .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                    .foregroundStyle(Palette.muted)
                Button("Retry") { Task { await state.retry() } }.buttonStyle(EncoreTVChipStyle())
            }
            .padding(.top, 24)
        }
    }
    @ViewBuilder private var encoreEmpty: some View {
        let filtered = filter != .all || !query.isEmpty
        if loading && items.isEmpty || !complete && error == nil {
            ProgressView().tint(Palette.accent).frame(maxWidth: .infinity).padding(.top, 240)
        } else if let error, items.isEmpty {
            EncoreTVMessage(symbol: "exclamationmark.triangle", title: "Couldn't load \(collection.title)", detail: error,
                            button: "Try again", key: "library:recover") { Task { await state.retry() } }
                .padding(.top, 140)
        } else if filtered {
            EncoreTVMessage(symbol: "rectangle.stack", title: "No matching titles", detail: "Nothing here fits what you are showing.",
                            button: "Show everything", key: "library:recover") { filter = .all; query = "" }
                .padding(.top, 140)
        } else {
            EncoreTVMessage(symbol: "rectangle.stack", title: "This library is empty", detail: presence == .everything ? nil : "Some titles may not be \(presence.label.lowercased()).",
                            button: presence == .everything ? "Check again" : "Show all files", key: "library:recover") {
                if presence == .everything { Task { await load() } } else { setPresence(.everything) }
            }
            .padding(.top, 140)
        }
    }

    /// The page's one header line: title and count, then the compact tools
    /// (each naming its current value) and the in-library title filter.
    private var tvToolbar: some View {
        HStack(alignment: .center, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 20) {
                Text(collection.title)
                    .font(.system(size: 44, weight: .bold))
                    .foregroundStyle(Palette.onBg)
                    .lineLimit(1)
                    .accessibilityAddTraits(.isHeader)
                    .layoutPriority(1)
                Text(state.summary)
                    .font(.system(size: 24, weight: .medium))
                    .foregroundStyle(Palette.muted)
                    .lineLimit(1)
                    .accessibilityIdentifier("library-loaded-summary")
            }
            Spacer(minLength: 16)
            ForEach(["view", "sort", "filter", "files"], id: \.self) { menu in
                Button { openChoices(menu) } label: {
                    HStack(spacing: 12) {
                        Text(menu.capitalized)
                        Text(menu == "view" ? presentation.capitalized : menu == "sort" ? sort.label : menu == "files" ? presence.label : filter.label)
                            .opacity(Palette.textOpacity(0.62)).lineLimit(1)
                    }
                    .lineLimit(1)
                }
                .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                .accessibilityIdentifier("library:" + menu)
                .remoteControl("library:" + menu, label: menu.capitalized) { openChoices(menu) }
            }
            Button { prepareJump() } label: {
                Text(preparingJump ? "Loading index…" : "Jump to…")
            }
                .fixedSize()
                .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                .disabled(visibleItems.isEmpty)
                .accessibilityIdentifier("library:jump")
                .remoteControl("library:jump", label: "Jump to group", enabled: !visibleItems.isEmpty) { prepareJump() }
            TextField("Find a title in this library", text: $query, prompt: searchPrompt)
                .font(.system(size: 22, weight: .medium))
                .foregroundStyle(Palette.onBg)
                .frame(minWidth: 200, maxWidth: 320)
                .accessibilityLabel("Find a title in this library")
                .remoteControl("library:search", label: "Find a title") {}
        }
        .padding(.top, 8)
        .focusSection()
    }
    #endif
    private func panelTitle(_ menu: String) -> String {
        guard encoreLayout else { return menu.capitalized }
        return menu == "filter" ? "Show" : menu.capitalized
    }
    /// Encore folds the two choices without a chip of their own into the panel
    /// they belong to: jumping follows the sort, and poster size is a view.
    private func panelTabs(_ menu: String) -> EncorePanelTabs? {
        guard encoreLayout, menu == "sort" || menu == "view" else { return nil }
        let second = menu == "sort" ? EncorePanelTabs.Tab(id: "jump", label: "Jump to") : .init(id: "size", label: "Poster size")
        return EncorePanelTabs(tabs: [.init(id: menu, label: menu == "sort" ? "Sort by" : "Layout"), second],
                               selected: panelPart ?? menu,
                               waiting: preparingJump ? "Loading index…" : nil) { part in
            panelPart = part == menu ? nil : part
            if part == "jump" { loadJumpGroups() }
        }
    }
    private func loadJumpGroups() {
        guard !preparingJump else { return }
        preparingJump = true
        let identity = "\(loadKey):\(filter):\(query)"
        Task {
            let groups = await state.groupsForJump()
            preparingJump = false
            if identity == "\(loadKey):\(filter):\(query)" { jumpGroups = groups }
        }
    }
    private func prepareJump() {
        guard !preparingJump else { return }
        preparingJump = true
        let identity = "\(loadKey):\(filter):\(query)"
        Task {
            let groups = await state.groupsForJump()
            preparingJump = false
            guard remoteNavigation.activeScope == remoteScope,
                  identity == "\(loadKey):\(filter):\(query)" else { return }
            #if os(tvOS)
            // Loading must not disable the focused opener or present a late
            // menu after the viewer has moved to another control.
            guard remoteNavigation.focusedKey == "library:jump" else { return }
            #endif
            jumpGroups = groups
            updateRemoteOrder()
            openChoices("jump")
        }
    }
    private func choices(for menu: String) -> [RemoteChoice] {
        switch menu {
        case "jump": return jumpGroups.compactMap { group in
            guard let item = group.items.first else { return nil }
            return RemoteChoice(id: group.id, label: group.label, selected: selectedGroup == group.id, returnFocus: "item:\(item.id)") {
                selectedGroup = group.id
                contentBookmark = "item:\(item.id)"
            }
        }
        case "view": return ["rows", "grid"].map { value in
            RemoteChoice(id: value, label: value.capitalized, selected: presentation == value) { chosenPresentation = value }
        }
        case "sort": return sorts.map { option in
            RemoteChoice(id: option.rawValue, label: option.label, selected: sort == option) { sort = option }
        }
        case "size": return PosterSize.allCases.map { size in
            RemoteChoice(id: size.rawValue, label: size.label, selected: model.posterSize == size) { model.setPosterSize(size) }
        }
        case "files": return LibraryPresence.allCases.map { option in
            RemoteChoice(id: option.rawValue, label: option.label, selected: presence == option) { setPresence(option) }
        }
        default: return WatchFilter.allCases.map { option in
            RemoteChoice(id: option.rawValue, label: option.label, selected: filter == option) { filter = option }
        }
        }
    }
    #if os(iOS)
    // MARK: Encore on iPhone and iPad

    /// Back and Profile stay; the title, the field and the chips scroll away
    /// on a phone, and stay on a tablet, where they are two short lines.
    private func encoreTouchPage(_ proxy: ScrollViewProxy) -> some View {
        VStack(spacing: 0) {
            EncoreLibraryBar(title: collection.title, showsTitle: scrolledPastTitle && !shelfStyle.wide, wide: shelfStyle.wide,
                             count: encoreCount, back: { dismissPage() })
            if shelfStyle.wide { encoreTools }
            if rows, !state.groups.isEmpty {
                EncoreRowIndex(groups: state.groups, sort: sort, selected: selectedGroup) { id in
                    selectedGroup = id
                    proxy.scrollTo(LibraryScrollTarget.row(id), anchor: .top)
                }
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if !shelfStyle.wide {
                        EncoreLibraryTitle(title: collection.title, count: encoreCount).pageMargin()
                            .onGeometryChange(for: Bool.self) { $0.frame(in: .scrollView).maxY < 6 } action: { scrolledPastTitle = $0 }
                        encoreTools
                    }
                    if let error, !items.isEmpty {
                        HStack {
                            Text("Incomplete library: \(error)").font(.subheadline).foregroundStyle(Palette.muted)
                            Spacer()
                            Button("Retry") { Task { await state.retry() } }.frame(minHeight: 44)
                        }
                        .pageMargin()
                    }
                    stateContent
                        .padding(.leading, margin).padding(.trailing, rows ? 0 : trailingMargin)
                        .padding(.top, 8).padding(.bottom, 24)
                }
            }
            .accessibilityIdentifier("library-results")
            .refreshable { await load() }
            .overlay(alignment: .trailing) {
                if offersLetters, !rows {
                    EncoreLetterScrubber(letters: lettersOf == shownTitles ? jumpGroups.map(\.label) : [], jump: { jump(to: $0, proxy) })
                        .padding(.top, scrolledPastTitle ? 0 : 148)
                }
            }
        }
    }

    private var encoreTools: some View {
        let field = EncoreSearchField(prompt: "Search \(collection.title)", text: $query)
            .remoteControl("library:search", label: "Find a title") {}
        return Group {
            if shelfStyle.wide {
                HStack(spacing: 8) { encoreChips; Spacer(minLength: 12); field.frame(maxWidth: 260) }
                    .pageMargin().padding(.vertical, 8)
            } else {
                VStack(spacing: 0) {
                    field.pageMargin().padding(.top, 8)
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 8) { encoreChips }.pageMargin()
                    }
                    .padding(.top, 6)
                }
            }
        }
    }

    @ViewBuilder private var encoreChips: some View {
        ForEach(["sort", "filter", "view", "files"], id: \.self) { menu in
            EncoreValueChip(name: panelTitle(menu), value: encoreValue(menu),
                            active: menu == "filter" && filter != .all) { openChoices(menu) }
                .accessibilityIdentifier("library:" + menu)
                .remoteControl("library:" + menu, label: panelTitle(menu)) { openChoices(menu) }
        }
    }

    @ViewBuilder private var encoreTouchEmpty: some View {
        Group {
            if loading && items.isEmpty || !complete && error == nil {
                ProgressView().tint(Palette.tint).padding(.top, 80)
            } else if let error, items.isEmpty {
                EncoreTouchMessage(symbol: "exclamationmark.triangle", title: "Couldn't load \(collection.title)", detail: error, button: "Try again") {
                    Task { await state.retry() }
                }
            } else if filter != .all || !query.isEmpty {
                EncoreTouchMessage(symbol: "rectangle.stack", title: "No matching titles", detail: "Nothing here fits what you are showing.", button: "Show everything") {
                    filter = .all; query = ""
                }
            } else {
                EncoreTouchMessage(symbol: "rectangle.stack", title: "This library is empty",
                                   detail: presence == .everything ? nil : "Some titles may not be \(presence.label.lowercased()).",
                                   button: presence == .everything ? "Check again" : "Show all files") {
                    if presence == .everything { Task { await load() } } else { setPresence(.everything) }
                }
            }
        }
        .frame(maxWidth: .infinity)
    }

    /// To the first title at or after a letter. The index needs every title,
    /// so the first touch may have to wait for the rest of the library.
    private func jump(to letter: String, _ proxy: ScrollViewProxy) {
        let go = {
            guard let group = EncoreLetterScrubber.group(for: letter, in: jumpGroups), let item = group.items.first else { return }
            selectedGroup = group.id
            proxy.scrollTo(item.id, anchor: .top)
        }
        if lettersOf == shownTitles, complete { go(); return }
        guard !preparingJump else { return }
        preparingJump = true
        let identity = shownTitles
        Task {
            let groups = await state.groupsForJump()
            preparingJump = false
            guard identity == shownTitles else { return }
            jumpGroups = groups
            lettersOf = identity
            go()
        }
    }

    @ToolbarContentBuilder
    private var libraryToolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .automatic) {
            Button("View") { openChoices("view") }
                .remoteControl("library:view", label: "View") { openChoices("view") }
            Button("Sort") { openChoices("sort") }
                .remoteControl("library:sort", label: "Sort") { openChoices("sort") }
            Button("Filter") { openChoices("filter") }
                .remoteControl("library:filter", label: "Filter") { openChoices("filter") }
            Button("Files") { openChoices("files") }
                .remoteControl("library:files", label: "Files") { openChoices("files") }
        }
    }
    #endif

    @MainActor
    private func load() async {
        let apiModel = model
        let selectedCollection = collection
        let selectedPresence = presence
        state.configure(
            fetch: { id, sort, offset in try await apiModel.libraryPage(id, sort: sort, offset: offset, presence: selectedPresence) },
            legacy: { sort, publish in try await apiModel.libraryItems(selectedCollection, sort: sort, presence: selectedPresence, publish: publish) }
        )
        await state.load(libraryIds: collection.libraries.map(\.id), sort: sort)
    }
}

/// Uses the same coordinator so arriving pages update the expanded group.
/// Pushing a destination retains the rows' native scroll and focus state.
private struct LibraryGroupView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @ObservedObject var state: LibraryGridCoordinator
    let groupID: String
    let title: String
    let landscape: Bool
    let parentScope: String
    let dismiss: () -> Void
    let reload: () async -> Void
    @State private var destinationToken = UUID()
    @State private var ownsScope = false
    @State private var bookmark: Int?
    @State private var toolsOwnedFocus = false
    @State private var contentOwnedFocus = false
    @State private var returningToTools = false
    @Environment(\.encoreLayout) private var encoreLayout
    private var encoreTV: Bool {
        #if os(tvOS)
        encoreLayout
        #else
        false
        #endif
    }
    #if os(iOS)
    @Environment(\.shelfStyle) private var shelfStyle
    @Environment(\.pageMargin) private var margin
    @State private var pageWidth: CGFloat = 0
    private var grid: EncoreGridMetrics {
        EncoreGridMetrics(width: max(1, pageWidth - margin * 2), wide: shelfStyle.wide, size: model.posterSize, landscape: landscape)
    }
    private var columns: [GridItem] {
        encoreLayout ? grid.items
            : [GridItem(.adaptive(minimum: landscape ? model.posterSize.landscapeWidth : model.posterSize.posterWidth), spacing: 18)]
    }
    private var cardWidth: CGFloat {
        encoreLayout ? grid.cardWidth : landscape ? model.posterSize.landscapeWidth : model.posterSize.posterWidth
    }
    #else
    private var columns: [GridItem] {
        encoreTV ? EncoreTVGrid.columns(model.posterSize, landscape: landscape)
            : [GridItem(.adaptive(minimum: landscape ? model.posterSize.landscapeWidth : model.posterSize.posterWidth), spacing: 18)]
    }
    private var cardWidth: CGFloat {
        landscape ? (encoreTV ? EncoreTVGrid.landscapeWidth(model.posterSize) : model.posterSize.landscapeWidth)
            : (encoreTV ? EncoreTVGrid.width(model.posterSize) : model.posterSize.posterWidth)
    }
    #endif
    private var remoteScope: String { parentScope + ":group:" + groupID }
    private var items: [Item] { state.groups.first { $0.id == groupID }?.items ?? [] }
    private func updateOrder() {
        var keys: [String] = []
        #if os(tvOS)
        if !encoreLayout { keys.append("group:tools") }
        #endif
        keys += (state.error == nil ? [] : ["group:retry"]) + items.map { "item:\($0.id)" }
        navigation.setOrder(scope: remoteScope, keys: keys, columns: 1)
    }

    var body: some View {
        ScrollViewReader { proxy in
            HStack(alignment: .top, spacing: 32) {
                #if os(tvOS)
                if !encoreLayout {
                VStack(alignment: .leading, spacing: 22) {
                    Text("Library tools").font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.muted)
                    Button("Library tools") { returningToTools = true; dismiss() }
                        .buttonStyle(TVReadableButtonStyle(prominent: false))
                        .accessibilityIdentifier("group:tools")
                        .remoteControl("group:tools", label: "Library tools") { returningToTools = true; dismiss() }
                    Text("Left reaches tools. Right returns to your title.").font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.muted)
                    Spacer(minLength: 0)
                }
                .frame(width: 240)
                .frame(maxHeight: .infinity, alignment: .top)
                .focusSection()
                }
                #endif
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    #if os(tvOS)
                    Text(title).font(.system(size: 44, weight: .bold)).foregroundStyle(Palette.onBg)
                        .accessibilityAddTraits(.isHeader)
                    #endif
                    Text("\(items.count)\(state.complete ? " items" : " loaded · library still loading")")
                        .font(encoreTV ? .system(size: 23, weight: .medium) : nil)
                        .foregroundColor(Palette.muted)
                    if let error = state.error {
                        Text("Incomplete library: \(error)")
                        Button("Retry") { Task { await state.retry() } }
                            .remoteControl("group:retry", label: "Retry loading library") { Task { await state.retry() } }
                    }
                    LazyVGrid(columns: columns,
                              alignment: encoreTV ? .leading : .center, spacing: encoreTV ? EncoreTVGrid.rowSpacing : 24) {
                        ForEach(items) { item in
                            NavigationLink(value: item.route) {
                                if landscape {
                                    LandscapeCard(item: item, width: cardWidth)
                                } else {
                                    PosterCard(item: item, width: cardWidth)
                                }
                            }.posterButtonStyle()
                                .titleQuickActions(item)
                                .id(item.id)
                                .accessibilityIdentifier("item:\(item.id)")
                                .remoteControl("item:\(item.id)", label: item.title) { navigation.navigate(to: item.route) }
                        }
                    }
                }
                .modifier(LibraryGroupInset())
                .padding(.bottom, 36)
            }
            .encorePageScroll()
            }
            #if os(tvOS)
            .pageMargin()
            #endif
            .onChange(of: navigation.focusRequestRevision) { _, _ in
                let key = navigation.requestedFocus
                guard ownsScope, navigation.activeScope == remoteScope, let key,
                      key.hasPrefix("item:"), let id = Int(key.dropFirst(5)), items.contains(where: { $0.id == id }) else { return }
                proxy.scrollTo(id, anchor: .center)
            }
        }
        .background(Palette.bg.ignoresSafeArea())
        .remoteScope(remoteScope)
        .remoteRestricted(!ownsScope)
        #if os(tvOS)
        .navigationTitle("")
        #else
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { pageWidth = $0 }
        .navigationTitle(title)
        #endif
        .onAppear {
            ownsScope = navigation.attachDestination(token: destinationToken, parent: parentScope, scope: remoteScope, opener: "group:" + groupID, dismiss: dismiss)
            updateOrder()
        }
        .onChange(of: items.map(\.id)) { previous, current in
            updateOrder()
            #if os(tvOS)
            guard let saved = bookmark else { return }
            bookmark = TVLibraryNavigation.survivingBookmark(saved, previous: previous, current: current)
            if navigation.activeScope == remoteScope, contentOwnedFocus, !current.contains(saved) {
                navigation.focusControl(scope: remoteScope, key: bookmark.map { "item:\($0)" } ?? (encoreLayout ? "group:retry" : "group:tools"))
            }
            #endif
        }
        .onRemoteFocusChange(navigation) {
            guard navigation.activeScope == remoteScope, let key = navigation.focusedKey else { return }
            contentOwnedFocus = key.hasPrefix("item:")
            if key == "group:tools" { toolsOwnedFocus = true }
            guard key.hasPrefix("item:"), let id = Int(key.dropFirst(5)) else { return }
            if toolsOwnedFocus {
                toolsOwnedFocus = false
                if let saved = bookmark, saved != id, items.contains(where: { $0.id == saved }) {
                    navigation.focusControl(scope: remoteScope, key: "item:\(saved)")
                    return
                }
            }
            bookmark = id
        }
        .onChange(of: state.error) { _, _ in updateOrder() }
        .onDisappear {
            navigation.detachDestination(token: destinationToken)
            ownsScope = false
            if returningToTools { navigation.focusControl(scope: parentScope, key: "library:view") }
        }
        .task { await reload() }
    }
}

/// The opened group sits beside its tools on television, where the page has
/// already paid the margin once; the second inset is only the other layouts'.
private struct LibraryGroupInset: ViewModifier {
    @Environment(\.encoreLayout) private var encoreLayout
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.padding(.horizontal, encoreLayout ? 0 : screenHPad)
        #else
        content.pageMargin()
        #endif
    }
}

#if os(tvOS)
/// The last tile of a library row: the same size as the row's artwork, so
/// it is one more step to the right rather than a control above the row.
private struct LibraryGroupAllTile: View {
    let count: Int
    let width: CGFloat
    let landscape: Bool
    @Environment(\.encoreLayout) private var encoreLayout
    @ViewBuilder var body: some View {
        let height = landscape ? width * 9 / 16 : width * 1.5
        if encoreLayout {
            MarqueeTVArtwork(width: width, height: height, radius: landscape ? 12 : 8) { face }
        } else {
            RoundedRectangle(cornerRadius: landscape ? 11 : 10, style: .continuous)
                .fill(Palette.surfaceHi)
                .frame(width: width, height: height)
                .overlay { face }
        }
    }
    private var face: some View {
                HStack(spacing: 12) {
                    Text("All \(count)")
                    Image(systemName: "chevron.right")
                }
                .font(.system(size: 26, weight: .medium))
                .foregroundStyle(Palette.onBg)
    }
}
#endif

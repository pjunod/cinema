import SwiftUI

/*
 Focus map — Shared libraries on the TV
 Hub      Continue watching row → one row of libraries per server → Refresh.
          Left / Right walk a row, Up / Down move between rows. Select opens.
 Library  Find a title → poster grid (six across) → Load more → Refresh.
 Title    [Play or Resume] [Start over] [Mark watched] [About] [Seasons]
          → versions, when there is more than one → More in this library → Refresh.
          Play has focus when the page opens and again when playback closes.
 Back pops one screen; nothing here opens a panel over the page except About.
 */

/// The way into Shared libraries from the Libraries tab and from Settings.
struct SharedLibrariesEntry: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    /// A card on a page of shelves; a plain row inside a settings list.
    var card = true
    var body: some View {
        NavigationLink(value: Route.sharedLibraries) {
            #if os(tvOS)
            HStack(spacing: 20) {
                Image(systemName: "person.2.fill")
                VStack(alignment: .leading, spacing: 2) {
                    Text("Shared with you")
                    Text("Libraries from other servers")
                        .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                        .opacity(0.75)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right")
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            #else
            if card {
                HStack(spacing: 14) {
                    Image(systemName: "person.2.fill")
                        .font(.title3)
                        .foregroundStyle(Palette.accent)
                        .frame(width: 48, height: 48)
                        .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Palette.surfaceHi))
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Shared with you").font(.headline).foregroundStyle(Palette.onBg)
                        Text("Libraries from other servers").font(.subheadline).foregroundStyle(Palette.muted)
                    }
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Palette.muted)
                        .accessibilityHidden(true)
                }
                .padding(14)
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(Palette.surface))
                .contentShape(Rectangle())
            } else {
                Label("Shared with you", systemImage: "person.2.fill")
            }
            #endif
        }
        .accessibilityLabel("Shared with you, libraries from other servers")
        .accessibilityIdentifier("shared-libraries-entry")
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        #else
        .buttonStyle(.plain)
        #endif
        .remoteControl("libraries:shared", label: "Browse Shared libraries") { navigation.navigate(to: .sharedLibraries) }
    }
}

/// What the hub holds for one server.
private struct SharedSourceState {
    var rows: [SharedLibraryRow] = []
    var recent: SharedContinueItems?
    var loading = false
    var failed = false
    var historyFailed = false
    /// A shared Plex server that waits for the viewer's own Plex link (T4c).
    var linkRequired = false
    var generation = UUID()
}

/// One Continue watching card on the hub: the title, where it resumes and the
/// library it opens in.
private struct SharedHubContinue: Identifiable {
    let entry: SharedContinueEntry
    let row: SharedLibraryRow
    let sourceName: String
    var id: String { entry.id }
}

struct SharedLibrariesView: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @State private var assignments: [SharedLibraryAssignment] = []
    @State private var history: [SharedContinueGroup] = []
    @State private var historyUnavailable = false
    @State private var loading = false
    @State private var error: String?
    @State private var remoteLoadGeneration = UUID()
    @State private var sources: [String: SharedSourceState] = [:]
    @State private var reload = UUID()
    @State private var retry: [String: UUID] = [:]
    private var groups: [[SharedLibraryAssignment]] {
        Dictionary(grouping: assignments, by: { $0.identity.sourceId }).values
            .map { $0.sorted { $0.libraryId < $1.libraryId } }
            .sorted { $0[0].sourceName == $1[0].sourceName ? $0[0].identity.sourceId < $1[0].identity.sourceId : $0[0].sourceName < $1[0].sourceName }
    }
    private var continueEntries: [SharedHubContinue] {
        groups.flatMap { group -> [SharedHubContinue] in
            let state = sources[group[0].identity.sourceId]
            let name = SharedLibraryCopy.sourceName(group[0].sourceName)
            return (state?.recent?.items ?? []).map { entry in
                let reference = entry.item.reference
                let identity = SharedLibraryIdentity(importId: reference.importId, serverId: reference.serverId, catalogueEpoch: reference.catalogueEpoch, libraryId: reference.libraryId)
                let row = state?.rows.first { $0.identity == identity } ?? SharedLibraryRow(identity: identity, name: "Shared library", sourceName: name, kind: entry.item.kind)
                return SharedHubContinue(entry: entry, row: row, sourceName: name)
            }
        }
    }
    private var orderKeys: [String] {
        continueEntries.map { "shared:continue:" + $0.id } + groups.flatMap { group -> [String] in
            let id = group[0].identity.sourceId
            let state = sources[id]
            return (state?.rows ?? []).map { "shared:library:" + $0.id } + (state?.failed == true ? ["shared:source-refresh:" + id] : [])
        } + ["shared:refresh"]
    }
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: SharedLibraryMetrics.sectionSpacing) {
                VStack(alignment: .leading, spacing: 6) {
                    #if os(tvOS)
                    Text("Shared libraries").font(SharedLibraryType.title).foregroundStyle(Palette.onBg)
                    #endif
                    Text(SharedLibraryCopy.hubSubtitle(sources: groups.count))
                        .font(SharedLibraryType.body).foregroundStyle(Palette.muted)
                }
                if loading && assignments.isEmpty {
                    ProgressView().tint(Palette.accent).frame(maxWidth: .infinity).padding(.top, 60)
                }
                if let error {
                    SharedNotice(symbol: "exclamationmark.triangle", title: "Shared libraries didn't load", message: error)
                }
                if !loading && error == nil && assignments.isEmpty {
                    SharedNotice(symbol: "person.2", title: "Nothing is shared with you yet",
                                 message: "When another server shares a library with your account, it appears here.")
                }
                if !continueEntries.isEmpty { continueRow }
                if historyUnavailable && !assignments.isEmpty {
                    Text("Continue watching isn't available right now.")
                        .font(SharedLibraryType.secondary).foregroundStyle(Palette.muted)
                }
                ForEach(groups, id: \.first!.identity.sourceId) { group in
                    sourceSection(group)
                        .task(id: sourceTaskID(group)) { await loadSource(group) }
                }
                Button { Task { await load() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                    .sharedQuietButton()
                    .disabled(loading)
                    .accessibilityLabel("Refresh Shared libraries")
                    .id("shared:refresh")
                    .remoteControl("shared:refresh", label: "Refresh Shared libraries", enabled: !loading) { Task { await load() } }
            }
            .padding(.horizontal, SharedLibraryMetrics.pagePadding)
            .padding(.vertical, 20)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .remoteScrollRealization()
        .background(Palette.bg.ignoresSafeArea())
        .onAppear { navigation.setOrder(scope: "library:shared", keys: orderKeys, columns: 1) }
        .onChange(of: orderKeys) { _, keys in navigation.setOrder(scope: "library:shared", keys: keys, columns: 1) }
        #if os(tvOS)
        .navigationTitle("")
        #else
        .navigationTitle("Shared libraries")
        .refreshable { await load() }
        #endif
        .task { await load() }
        .onDisappear {
            remoteLoadGeneration = UUID()
            for id in sources.keys { sources[id]?.generation = UUID(); sources[id]?.loading = false }
        }
    }

    private var continueRow: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Continue watching").font(SharedLibraryType.section).foregroundStyle(Palette.onBg)
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: SharedLibraryMetrics.cardSpacing) {
                    ForEach(continueEntries) { card in continueLink(card) }
                }
                .padding(.vertical, 12)
            }
            .sharedCardRow()
        }
    }

    private func continueLink(_ card: SharedHubContinue) -> some View {
        let reference = card.entry.item.reference
        let left = SharedLibraryCopy.remaining(card.entry.watch, fileDurationMs: nil)
        let line = [left, card.sourceName].compactMap { $0 }.joined(separator: " · ")
        let subject = card.entry.item.artworkSubject
        return NavigationLink(value: Route.sharedItem(reference, card.row)) {
            VStack(alignment: .leading, spacing: SharedLibraryMetrics.copyGap) {
                SharedCardArtwork(width: SharedLibraryMetrics.landscapeWidth, aspect: 16 / 9) {
                    ZStack(alignment: .bottom) {
                        SharedArtworkImage(subject: subject, backdrop: subject?.hasBackdrop == true, fill: true)
                        SharedProgressBar(fraction: SharedLibraryCopy.fraction(card.entry.watch, fileDurationMs: nil))
                    }
                }
                Text(card.entry.item.title).font(SharedLibraryType.cardTitle).foregroundStyle(Palette.onBg).lineLimit(1)
                Text(line).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
            }
            .frame(width: SharedLibraryMetrics.landscapeWidth, alignment: .leading)
        }
        .buttonStyle(SharedCardButtonStyle())
        .accessibilityLabel([card.entry.item.title, left, "from " + card.sourceName].compactMap { $0 }.joined(separator: ", "))
        .id("shared:continue:" + card.id)
        .remoteControl("shared:continue:" + card.id, label: card.entry.item.title) { navigation.navigate(to: .sharedItem(reference, card.row)) }
    }

    @ViewBuilder
    private func sourceSection(_ group: [SharedLibraryAssignment]) -> some View {
        let id = group[0].identity.sourceId
        let state = sources[id] ?? SharedSourceState()
        let name = SharedLibraryCopy.sourceName(group[0].sourceName)
        let availability = group.contains { $0.availability == "online" } ? "online" : group[0].availability
        VStack(alignment: .leading, spacing: 16) {
            SharedSourceBadge(name: name, status: SharedLibraryCopy.status(availability: availability, failed: state.failed))
            if state.loading && state.rows.isEmpty { ProgressView().tint(Palette.accent) }
            if state.linkRequired {
                SharedNotice(symbol: "link", title: "Link a Plex account", message: SharedPlexAccountLink.message)
            }
            if state.failed {
                SharedNotice(symbol: "wifi.exclamationmark", title: "Can't reach \(name)",
                             message: "Its libraries come back when the server can be reached again.")
                Button { retry[id] = UUID() } label: { Label("Try again", systemImage: "arrow.clockwise") }
                    .sharedQuietButton()
                    .disabled(state.loading)
                    .id("shared:source-refresh:" + id)
                    .remoteControl("shared:source-refresh:" + id, label: "Try " + name + " again", enabled: !state.loading) { retry[id] = UUID() }
            } else if !state.loading && state.rows.isEmpty && !state.linkRequired {
                Text("\(name) isn't sharing any libraries right now.")
                    .font(SharedLibraryType.secondary).foregroundStyle(Palette.muted)
            }
            if state.historyFailed {
                Text("Continue watching isn't available for \(name) right now.")
                    .font(SharedLibraryType.secondary).foregroundStyle(Palette.muted)
            }
            if !state.rows.isEmpty {
                #if os(tvOS)
                ScrollView(.horizontal, showsIndicators: false) {
                    LazyHStack(alignment: .top, spacing: SharedLibraryMetrics.cardSpacing) {
                        ForEach(state.rows) { row in libraryLink(row) }
                    }
                    .padding(.vertical, 12)
                }
                .sharedCardRow()
                #else
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 156), spacing: SharedLibraryMetrics.cardSpacing, alignment: .top)],
                          alignment: .leading, spacing: 18) {
                    ForEach(state.rows) { row in libraryLink(row) }
                }
                #endif
            }
        }
    }

    private func libraryLink(_ row: SharedLibraryRow) -> some View {
        NavigationLink(value: Route.sharedLibrary(row, parent: nil, title: nil)) {
            SharedLibraryCard(row: row)
        }
        .buttonStyle(SharedCardButtonStyle())
        .accessibilityLabel("\(row.name), \(SharedLibraryCopy.libraryKind(row.kind)), from \(SharedLibraryCopy.sourceName(row.sourceName))")
        .id("shared:library:" + row.id)
        .remoteControl("shared:library:" + row.id, label: row.name) { navigation.navigate(to: .sharedLibrary(row, parent: nil, title: nil)) }
    }

    private func sourceTaskID(_ group: [SharedLibraryAssignment]) -> String {
        let id = group[0].identity.sourceId
        let historyGroup = history.first { $0.id == id }
        return [group.map(\.id).joined(separator: ","), historyGroup?.id ?? "", String(historyGroup?.count ?? 0),
                reload.uuidString, retry[id]?.uuidString ?? ""].joined(separator: "|")
    }

    private func load() async {
        remoteLoadGeneration = UUID()
        let generation = remoteLoadGeneration, epoch = navigation.epoch
        func current() -> Bool { generation == remoteLoadGeneration && epoch == navigation.epoch && !Task.isCancelled }
        loading = true; defer { if current() { loading = false } }
        do {
            let client = try SharedLibraryClient()
            let rows = try await client.assignments(); try client.requireCurrent(); guard current() else { return }
            // The continue groups first: each server's read starts once, from
            // one change, instead of starting and being restarted.
            let groups: [SharedContinueGroup]?
            do { let result = try await client.continueGroups(); try client.requireCurrent(); guard current() else { return }; groups = result }
            catch { guard current() else { return }; groups = nil }
            assignments = rows; error = nil
            history = groups ?? []; historyUnavailable = groups == nil
            sources = sources.filter { id, _ in rows.contains { $0.identity.sourceId == id } }
            reload = UUID()
        } catch { guard current() else { return }; self.error = error.localizedDescription }
    }

    /// One server's libraries and what its viewer was watching. A server that
    /// cannot be reached fails alone; the others still show.
    private func loadSource(_ group: [SharedLibraryAssignment]) async {
        let id = group[0].identity.sourceId
        let historyGroup = history.first { $0.id == id }
        let generation = UUID(), epoch = navigation.epoch
        var state = sources[id] ?? SharedSourceState()
        state.generation = generation; state.loading = true
        sources[id] = state
        func current() -> Bool { sources[id]?.generation == generation && epoch == navigation.epoch && !Task.isCancelled }
        defer { if current() { sources[id]?.loading = false } }
        do {
            let client = try SharedLibraryClient()
            // A shared Plex server the viewer has not linked a Plex account
            // for is not read: they are told where to link (T4c).
            let (readable, linkRequired) = SharedPlexAccountLink.split(group)
            sources[id]?.linkRequired = linkRequired
            if readable.isEmpty { sources[id]?.rows = []; sources[id]?.failed = false }
            else {
                do {
                    let result = try await client.libraries(readable); try client.requireCurrent(); guard current() else { return }
                    sources[id]?.rows = result; sources[id]?.failed = false
                } catch { guard current() else { return }; sources[id]?.rows = []; sources[id]?.failed = true }
            }
            if let historyGroup {
                do {
                    let result = try await client.continueItems(historyGroup, assigned: group); try client.requireCurrent(); guard current() else { return }
                    sources[id]?.recent = result; sources[id]?.historyFailed = result.availability != "online"
                } catch { guard current() else { return }; sources[id]?.recent = nil; sources[id]?.historyFailed = true }
            } else { sources[id]?.recent = nil; sources[id]?.historyFailed = false }
        } catch { guard current() else { return }; sources[id]?.rows = []; sources[id]?.recent = nil; sources[id]?.failed = true }
    }
}

/// A library as a card: a few of its posters, its name and what it holds.
private struct SharedLibraryCard: View {
    let row: SharedLibraryRow
    @State private var posters: [SharedArtworkSubject] = []
    #if os(tvOS)
    private let width: CGFloat? = SharedLibraryMetrics.landscapeWidth
    #else
    private let width: CGFloat? = nil
    #endif
    var body: some View {
        VStack(alignment: .leading, spacing: SharedLibraryMetrics.copyGap) {
            SharedCardArtwork(width: width, aspect: 16 / 9) {
                GeometryReader { geometry in
                    let height = geometry.size.height * 0.78, poster = height * 2 / 3
                    Group {
                        if posters.isEmpty {
                            Image(systemName: SharedLibraryCopy.librarySymbol(row.kind))
                                .font(.system(size: max(12, geometry.size.height * 0.3), weight: .regular))
                                .foregroundStyle(Palette.muted)
                        } else {
                            HStack(spacing: -poster * 0.28) {
                                ForEach(Array(posters.enumerated()), id: \.offset) { index, subject in
                                    SharedArtworkImage(subject: subject)
                                        .frame(width: poster, height: height)
                                        .background(Palette.surface)
                                        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                                        .shadow(color: .black.opacity(0.45), radius: 6, x: 2)
                                        .scaleEffect(index == 0 ? 1 : (index == 1 ? 0.92 : 0.84))
                                        .zIndex(Double(posters.count - index))
                                }
                            }
                        }
                    }
                    .frame(width: geometry.size.width, height: geometry.size.height)
                }
            }
            Text(row.name).font(SharedLibraryType.cardTitle).foregroundStyle(Palette.onBg).lineLimit(1)
            Text(SharedLibraryCopy.libraryKind(row.kind)).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
        }
        .frame(width: width, alignment: .leading)
        .task(id: row.id) { await loadPosters() }
    }
    /// The first few titles' posters. A library that cannot be read keeps its
    /// icon; the card still opens it.
    private func loadPosters() async {
        guard let client = try? SharedLibraryClient(),
              let page = try? await client.page(row.identity, limit: 8),
              (try? client.requireCurrent()) != nil, !Task.isCancelled else { return }
        posters = Array(page.items.compactMap(\.artworkSubject).filter(\.hasPoster).prefix(3))
    }
}

struct SharedLibraryItemsView: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    let library: SharedLibraryRow
    var parent: SharedPlaybackReference? = nil
    var title: String? = nil
    @State private var query = ""
    @State private var searchNonce = UUID()
    @State private var browse = SharedBrowseAccumulator()
    @State private var loading = false
    @State private var error: String?
    @State private var requestGeneration = UUID()
    /// A season's episodes and an album's tracks are wide pictures in a list;
    /// everything else is a poster in a grid.
    private var wide: Bool {
        parent != nil && !browse.items.isEmpty && browse.items.allSatisfy { ["episode", "track"].contains($0.kind.lowercased()) }
    }
    private var columnCount: Int {
        #if os(tvOS)
        return wide ? 4 : 6
        #else
        return wide ? 1 : (sizeClass == .regular ? 6 : 3)
        #endif
    }
    private var columns: [GridItem] {
        #if os(tvOS)
        let width = wide ? SharedLibraryMetrics.landscapeWidth : SharedLibraryMetrics.posterWidth
        return Array(repeating: GridItem(.fixed(width), spacing: SharedLibraryMetrics.cardSpacing, alignment: .top), count: columnCount)
        #else
        return Array(repeating: GridItem(.flexible(), spacing: 12, alignment: .top), count: columnCount)
        #endif
    }
    private var rowSpacing: CGFloat {
        #if os(tvOS)
        return 44
        #else
        return wide ? 12 : 18
        #endif
    }
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                #if os(tvOS)
                Text(title ?? library.name).font(SharedLibraryType.title).foregroundStyle(Palette.onBg).lineLimit(1)
                #endif
                SharedSourceBadge(name: library.sourceName, prefix: "From", compact: true)
                searchField
                if let error {
                    SharedNotice(symbol: "exclamationmark.triangle", title: "This library didn't load", message: error)
                }
                LazyVGrid(columns: columns, alignment: .leading, spacing: rowSpacing) {
                    ForEach(browse.items) { item in itemLink(item) }
                }
                if loading { ProgressView().tint(Palette.accent).frame(maxWidth: .infinity) }
                if !loading && error == nil && browse.items.isEmpty {
                    if query.isEmpty {
                        SharedNotice(symbol: "rectangle.stack", title: "Nothing here yet", message: "This library has no titles to show.")
                    } else {
                        SharedNotice(symbol: "magnifyingglass", title: "No titles match “\(query)”", message: "Try a different word.")
                    }
                }
                HStack(spacing: 16) {
                    if browse.nextCursor != nil {
                        Button("Load more") { Task { await load(reset: false) } }
                            .sharedQuietButton()
                            .disabled(loading)
                            .id("shared:more")
                            .remoteControl("shared:more", label: "Load more Shared titles", enabled: !loading) { Task { await load(reset: false) } }
                    }
                    Button { Task { await load(reset: true) } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                        .sharedQuietButton()
                        .disabled(loading)
                        .accessibilityLabel("Refresh list")
                        .id("shared:list-refresh")
                        .remoteControl("shared:list-refresh", label: "Refresh list", enabled: !loading) { Task { await load(reset: true) } }
                }
                #if os(tvOS)
                // Reachable with Down from every column of the grid.
                .frame(maxWidth: .infinity, alignment: .leading)
                .focusSection()
                #endif
            }
            .padding(.horizontal, SharedLibraryMetrics.pagePadding)
            .padding(.vertical, 20)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .remoteScrollRealization()
        .background(Palette.bg.ignoresSafeArea())
        .onAppear {
            updateRemoteOrder()
            navigation.setSearch(scope: remoteScope, nonce: searchNonce) { query = $0 }
        }
        .onDisappear {
            navigation.removeSearch(scope: remoteScope, nonce: searchNonce)
            searchNonce = UUID(); requestGeneration = UUID(); loading = false
        }
        .onChange(of: browse.items.map(\.id)) { _, _ in updateRemoteOrder() }
        .onChange(of: browse.nextCursor) { _, _ in updateRemoteOrder() }
        .onChange(of: columnCount) { _, _ in updateRemoteOrder() }
        #if os(tvOS)
        .navigationTitle("")
        #else
        .navigationTitle(title ?? library.name)
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load(reset: true) }
        #endif
        .task(id: query) { await load(reset: true) }
    }

    private var searchField: some View {
        #if os(tvOS)
        // Reachable with Up from every column of the grid.
        TextField("Find a title", text: $query)
            .frame(maxWidth: 760, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            .focusSection()
        #else
        HStack(spacing: 10) {
            Image(systemName: "magnifyingglass").foregroundStyle(Palette.muted).accessibilityHidden(true)
            TextField("Find a title", text: $query)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.search)
                .foregroundStyle(Palette.onBg)
            if !query.isEmpty {
                Button { query = "" } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(Palette.muted) }
                    .buttonStyle(.plain)
                    .frame(width: 44, height: 44)
                    .accessibilityLabel("Clear the search")
            }
        }
        .padding(.leading, 12)
        .padding(.trailing, query.isEmpty ? 12 : 0)
        .frame(minHeight: 44)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Palette.surface))
        #endif
    }

    private func itemLink(_ item: SharedLibraryItem) -> some View {
        let line = SharedLibraryCopy.itemLine(item)
        return NavigationLink(value: Route.sharedItem(item.reference, library)) {
            if wide { wideLabel(item, line: line) } else { posterLabel(item, line: line) }
        }
        .buttonStyle(SharedCardButtonStyle())
        .accessibilityLabel([item.title, line].filter { !$0.isEmpty }.joined(separator: ", "))
        .id("shared:item:" + item.id)
        .remoteControl("shared:item:" + item.id, label: item.title) { navigation.navigate(to: .sharedItem(item.reference, library)) }
    }

    private func posterLabel(_ item: SharedLibraryItem, line: String) -> some View {
        #if os(tvOS)
        let width: CGFloat? = SharedLibraryMetrics.posterWidth
        #else
        let width: CGFloat? = nil
        #endif
        return VStack(alignment: .leading, spacing: SharedLibraryMetrics.copyGap) {
            SharedCardArtwork(width: width, aspect: 2 / 3) { SharedArtworkImage(subject: item.artworkSubject) }
            Text(item.title).font(SharedLibraryType.posterTitle).foregroundStyle(Palette.onBg).lineLimit(1)
            if !line.isEmpty {
                Text(line).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
            }
        }
        .frame(width: width, alignment: .leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private func wideLabel(_ item: SharedLibraryItem, line: String) -> some View {
        let subject = item.artworkSubject
        #if os(tvOS)
        VStack(alignment: .leading, spacing: SharedLibraryMetrics.copyGap) {
            SharedCardArtwork(width: SharedLibraryMetrics.landscapeWidth, aspect: 16 / 9) {
                SharedArtworkImage(subject: subject, backdrop: subject?.hasBackdrop == true, fill: true)
            }
            Text(item.title).font(SharedLibraryType.cardTitle).foregroundStyle(Palette.onBg).lineLimit(1)
            if !line.isEmpty {
                Text(line).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
            }
        }
        .frame(width: SharedLibraryMetrics.landscapeWidth, alignment: .leading)
        #else
        HStack(alignment: .center, spacing: 12) {
            SharedCardArtwork(width: 132, aspect: 16 / 9) {
                SharedArtworkImage(subject: subject, backdrop: subject?.hasBackdrop == true, fill: true)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(item.title).font(SharedLibraryType.cardTitle).foregroundStyle(Palette.onBg).lineLimit(2)
                if !line.isEmpty {
                    Text(line).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                }
            }
            Spacer(minLength: 0)
            Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Palette.muted)
                .accessibilityHidden(true)
        }
        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
        .contentShape(Rectangle())
        #endif
    }

    private var remoteScope: String { RemoteNavigationCoordinator.routeScope(.sharedLibrary(library, parent: parent, title: title)) }
    private func updateRemoteOrder() {
        navigation.setOrder(scope: remoteScope, keys: browse.items.map { "shared:item:" + $0.id } + (browse.nextCursor == nil ? [] : ["shared:more"]) + ["shared:list-refresh"], columns: columnCount)
    }
    private func load(reset: Bool) async {
        if reset { requestGeneration = UUID(); browse = SharedBrowseAccumulator() }
        let generation = requestGeneration
        let cursor = reset ? nil : browse.nextCursor
        loading = true
        do {
            let client = try SharedLibraryClient()
            let page = try await client.page(library.identity, parent: parent, q: query, cursor: cursor)
            try client.requireCurrent(); guard generation == requestGeneration, !Task.isCancelled else { return }
            try browse.append(page, requestedCursor: cursor, library: library.identity); error = nil
        } catch { if generation == requestGeneration, !Task.isCancelled { self.error = error.localizedDescription } }
        if generation == requestGeneration { loading = false }
    }
}

struct SharedLibraryDetailView: View {
    let reference: SharedPlaybackReference
    let library: SharedLibraryRow
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @State private var remoteViewLifetime = UUID()
    @State private var remotePreplay = false
    @State private var preparingRemote = false
    @State private var preparationTask: Task<Void, Never>?
    @State private var playbackPlan: SharedPlaybackPlan?
    @State private var detail: SharedLibraryDetail?
    @State private var related: [SharedLibraryItem] = []
    @State private var selectedFileID: String?
    @State private var error: String?
    @State private var remoteLoadGeneration = UUID()
    @State private var loading = false
    @State private var aboutPresented = false
    #if os(tvOS)
    @FocusState private var focusedPlayFile: String?
    @State private var playbackFocusOpener: String?
    @State private var dismissedPlayback = false
    #else
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    private var detailScope: String { RemoteNavigationCoordinator.routeScope(.sharedItem(reference, library)) }
    /// The files this server can start now.
    private var playable: [SharedLibraryFile] {
        guard let detail, detail.deliveryStatus == "available" else { return [] }
        return detail.files.filter { $0.fileBase != nil }
    }
    /// The version Play starts: the one chosen, else the first.
    private var selectedFile: SharedLibraryFile? {
        playable.first { $0.fileId == selectedFileID } ?? playable.first
    }
    private var hasBackdrop: Bool { detail?.item.artworkSubject?.hasBackdrop == true }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                #if os(iOS)
                if let detail, hasBackdrop { phoneHeader(detail) }
                #endif
                VStack(alignment: .leading, spacing: SharedLibraryMetrics.sectionSpacing * 0.5) {
                    if detail == nil && loading { ProgressView().tint(Palette.accent).frame(maxWidth: .infinity).padding(.top, 60) }
                    if let error {
                        SharedNotice(symbol: "exclamationmark.triangle", title: "Something went wrong", message: error)
                    }
                    if let detail {
                        summary(detail)
                        actions(detail)
                        versions
                        synopsis(detail)
                        relatedRow
                    }
                    Button { Task { await load() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                        .sharedQuietButton()
                        .disabled(loading)
                        .accessibilityLabel("Refresh this title")
                    .id("shared:detail-refresh")
                        .remoteControl("shared:detail-refresh", label: "Refresh Shared title", enabled: !loading) { Task { await load() } }
                }
                .padding(.horizontal, SharedLibraryMetrics.pagePadding)
                .padding(.vertical, 20)
                #if os(tvOS)
                .padding(.top, 60)
                #endif
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .remoteScrollRealization()
        #if os(tvOS)
        .background { if hasBackdrop { SharedTVBackdrop(subject: detail?.item.artworkSubject).ignoresSafeArea() } }
        #endif
        .background(Palette.bg.ignoresSafeArea())
        #if os(tvOS)
        .remoteChoicePresentation(isPresented: $aboutPresented, scope: detailScope + ":about") {
            TVReadableInformation(scope: detailScope + ":about", title: detail?.item.title ?? "About", text: detail?.item.overview ?? "")
        }
        #endif
        .onAppear { updateRemoteDetailOrder() }
        .onChange(of: detail?.item.hasChildren) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: detail?.item.overview) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: detail?.files.map(\.id)) { _, _ in navigation.contextChanged(); updateRemoteDetailOrder() }
        .onChange(of: selectedFileID) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: related.map(\.id)) { _, _ in updateRemoteDetailOrder() }
        #if os(tvOS)
        .navigationTitle("")
        .fullScreenCover(
            isPresented: Binding(get: { playbackPlan != nil }, set: { if !$0 { playbackPlan = nil } }),
            // Play or Resume, Start over and the progress bar all depend on
            // where the viewer stopped.
            onDismiss: { dismissedPlayback = true; restorePlaybackFocus(); Task { await load(quiet: true) } }
        ) {
            if let playbackPlan { SharedPlayerView(plan: playbackPlan, requiresExplicitPlay: remotePreplay).environmentObject(model) }
        }
        .onChange(of: loading) { _, _ in restorePlaybackFocus() }
        #else
        .navigationTitle(detail?.item.title ?? "")
        .navigationBarTitleDisplayMode(.inline)
        // The player owns the whole screen, as it does for a title on this
        // server; a sheet left the page showing behind it.
        .fullScreenCover(isPresented: Binding(get: { playbackPlan != nil }, set: { if !$0 { playbackPlan = nil } }),
                         onDismiss: { Task { await load() } }) {
            if let playbackPlan { SharedPlayerView(plan: playbackPlan, requiresExplicitPlay: remotePreplay).environmentObject(model) }
        }
        #endif
        .task(id: reference) { await load() }
        .onDisappear { remoteLoadGeneration = UUID(); remoteViewLifetime = UUID(); preparationTask?.cancel(); preparationTask = nil }
    }

    // MARK: Parts

    #if os(iOS)
    private func phoneHeader(_ detail: SharedLibraryDetail) -> some View {
        Color.clear
            .frame(height: sizeClass == .regular ? 380 : 220)
            .overlay { SharedArtworkImage(subject: detail.item.artworkSubject, backdrop: true, fill: true) }
            .clipped()
            .overlay {
                LinearGradient(colors: [Palette.bg.opacity(0), Palette.bg], startPoint: .center, endPoint: .bottom)
            }
            .accessibilityHidden(true)
    }
    #endif

    @ViewBuilder
    private func summary(_ detail: SharedLibraryDetail) -> some View {
        let file = selectedFile ?? detail.files.first
        let facts: [String] = [
            SharedLibraryCopy.itemLine(detail.item),
            file?.durationMs.flatMap { $0 > 0 ? SharedLibraryCopy.duration(Int64($0)) : nil } ?? "",
            detail.item.genres.prefix(2).joined(separator: ", ")
        ].filter { !$0.isEmpty }
        VStack(alignment: .leading, spacing: 10) {
            SharedSourceBadge(name: library.sourceName, prefix: "From", compact: true)
            Text(detail.item.title)
                .font(SharedLibraryType.title).foregroundStyle(Palette.onBg)
                .lineLimit(2).minimumScaleFactor(0.7)
                .accessibilityAddTraits(.isHeader)
            if !facts.isEmpty {
                Text(facts.joined(separator: " · ")).font(SharedLibraryType.body).foregroundStyle(Palette.muted)
            }
            HStack(spacing: 14) {
                SharedPillRow(pills: SharedLibraryCopy.pills(file))
                if detail.watch?.watched == true {
                    Label("Watched", systemImage: "checkmark.circle.fill")
                        .font(SharedLibraryType.secondary)
                        .foregroundStyle(StatusPalette.color(.ok))
                }
            }
        }
    }

    @ViewBuilder
    private func actions(_ detail: SharedLibraryDetail) -> some View {
        let file = selectedFile
        let fraction = SharedLibraryCopy.fraction(detail.watch, fileDurationMs: file?.durationMs)
        VStack(alignment: .leading, spacing: 14) {
            if detail.deliveryStatus != "available" {
                Label("This title can't be played right now.", systemImage: "exclamationmark.triangle.fill")
                    .font(SharedLibraryType.secondary)
                    .foregroundStyle(StatusPalette.color(.warn))
                    .accessibilityIdentifier("shared-playback-unavailable")
            }
            #if os(tvOS)
            HStack(spacing: 24) {
                if let file { playButton(file, detail: detail); startOverButton(file, detail: detail) }
                watchedButton(detail)
                if detail.item.overview?.isEmpty == false {
                    Button("About", action: openAbout)
                        .sharedActionButton()
                        .accessibilityIdentifier("shared:about")
                        .remoteControl("shared:about", label: "About this Shared title", activate: openAbout)
                }
                childrenLink(detail)
                if loading || preparingRemote { ProgressView().tint(Palette.accent) }
            }
            .focusSection()
            #else
            if let file { playButton(file, detail: detail) }
            HStack(spacing: 10) {
                if let file { startOverButton(file, detail: detail) }
                watchedButton(detail)
                childrenLink(detail)
                if loading || preparingRemote { ProgressView().tint(Palette.accent) }
            }
            #endif
            if fraction > 0 {
                SharedProgressBar(fraction: fraction)
                    .frame(maxWidth: 420)
                    .clipShape(Capsule())
            }
        }
    }

    private func playButton(_ file: SharedLibraryFile, detail: SharedLibraryDetail) -> some View {
        let title = SharedLibraryCopy.playTitle(detail.watch, fileDurationMs: file.durationMs)
        return Button { remotePreplay = false; Task { await play(file.fileId) } } label: {
            Label(title, systemImage: "play.fill")
        }
        .sharedPrimaryButton()
        .disabled(loading)
        #if os(tvOS)
        .focused($focusedPlayFile, equals: file.fileId)
        #endif
        .accessibilityIdentifier("shared-play")
        .id("shared:preplay:" + file.id)
        .remoteControl("shared:preplay:" + file.id, label: "Prepare Shared file", enabled: !loading, admission: { admission(file) }) { prepareRemote(file) }
    }

    @ViewBuilder
    private func startOverButton(_ file: SharedLibraryFile, detail: SharedLibraryDetail) -> some View {
        if SharedLibraryCopy.canResume(detail.watch, fileDurationMs: file.durationMs) {
            Button { remotePreplay = false; Task { await play(file.fileId, fromStart: true) } } label: {
                Label("Start over", systemImage: "arrow.counterclockwise")
            }
            .sharedActionButton()
            .disabled(loading)
            .accessibilityIdentifier("shared-start-over")
        }
    }

    @ViewBuilder
    private func watchedButton(_ detail: SharedLibraryDetail) -> some View {
        if SharedWatchedAction.applies(to: detail.item) {
            let watched = detail.watch?.watched == true
            Button { Task { await setWatched(!watched) } } label: {
                Label(SharedWatchedAction.title(watched: watched), systemImage: watched ? "checkmark.circle.fill" : "checkmark.circle")
            }
            .sharedActionButton()
            .disabled(loading)
            .accessibilityIdentifier("shared-watched-toggle")
        }
    }

    @ViewBuilder
    private func childrenLink(_ detail: SharedLibraryDetail) -> some View {
        if detail.item.hasChildren {
            let title = SharedLibraryCopy.childrenTitle(detail.item.kind)
            NavigationLink(value: Route.sharedLibrary(library, parent: reference, title: detail.item.title)) {
                Label(title, systemImage: "list.bullet")
            }
            .sharedActionButton()
            .id("shared:children")
            .remoteControl("shared:children", label: title) { navigation.navigate(to: .sharedLibrary(library, parent: reference, title: detail.item.title)) }
        }
    }

    /// More than one file: each is a choice, and Play starts the chosen one.
    /// One file: its facts on a quiet line.
    @ViewBuilder
    private var versions: some View {
        if playable.count > 1 {
            VStack(alignment: .leading, spacing: 10) {
                Text("Version").font(SharedLibraryType.section).foregroundStyle(Palette.onBg)
                ForEach(playable) { file in
                    let chosen = file.fileId == selectedFile?.fileId
                    if chosen {
                        versionRow(file, chosen: true)
                    } else {
                        versionRow(file, chosen: false)
                            .id("shared:preplay:" + file.id)
                            .remoteControl("shared:preplay:" + file.id, label: "Prepare Shared file", enabled: !loading, admission: { admission(file) }) { prepareRemote(file) }
                    }
                }
            }
            #if os(tvOS)
            .focusSection()
            #endif
        } else if let only = playable.first {
            (Text("Version  ").foregroundStyle(Palette.muted) + Text(SharedLibraryCopy.version(only)).foregroundStyle(Palette.onBg))
                .font(SharedLibraryType.secondary)
        }
    }

    private func versionRow(_ file: SharedLibraryFile, chosen: Bool) -> some View {
        Button { selectedFileID = file.fileId } label: {
            Label(SharedLibraryCopy.version(file), systemImage: chosen ? "largecircle.fill.circle" : "circle")
        }
        .sharedQuietButton()
        .accessibilityAddTraits(chosen ? .isSelected : [])
    }

    @ViewBuilder
    private func synopsis(_ detail: SharedLibraryDetail) -> some View {
        if let overview = detail.item.overview, !overview.isEmpty {
            Text(overview)
                .font(SharedLibraryType.body).foregroundStyle(Palette.onBg)
                #if os(tvOS)
                .lineLimit(3)
                .frame(maxWidth: 960, alignment: .leading)
                #else
                .fixedSize(horizontal: false, vertical: true)
                #endif
        }
    }

    @ViewBuilder
    private var relatedRow: some View {
        if !related.isEmpty {
            VStack(alignment: .leading, spacing: 16) {
                Text("More in \(library.name)").font(SharedLibraryType.section).foregroundStyle(Palette.onBg)
                ScrollView(.horizontal, showsIndicators: false) {
                    LazyHStack(alignment: .top, spacing: SharedLibraryMetrics.cardSpacing) {
                        ForEach(related) { item in
                            let line = SharedLibraryCopy.itemLine(item)
                            NavigationLink(value: Route.sharedItem(item.reference, library)) {
                                VStack(alignment: .leading, spacing: SharedLibraryMetrics.copyGap) {
                                    SharedCardArtwork(width: SharedLibraryMetrics.posterWidth, aspect: 2 / 3) {
                                        SharedArtworkImage(subject: item.artworkSubject)
                                    }
                                    Text(item.title).font(SharedLibraryType.posterTitle).foregroundStyle(Palette.onBg).lineLimit(1)
                                    if !line.isEmpty {
                                        Text(line).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                                    }
                                }
                                .frame(width: SharedLibraryMetrics.posterWidth, alignment: .leading)
                            }
                            .buttonStyle(SharedCardButtonStyle())
                            .accessibilityLabel([item.title, line].filter { !$0.isEmpty }.joined(separator: ", "))
                            .id("shared:related:" + item.id)
                            .remoteControl("shared:related:" + item.id, label: item.title) { navigation.navigate(to: .sharedItem(item.reference, library)) }
                        }
                    }
                    .padding(.vertical, 12)
                }
                .sharedCardRow()
            }
        }
    }

    // MARK: Behaviour

    #if os(tvOS)
    private func restorePlaybackFocus() {
        guard dismissedPlayback, playbackPlan == nil, !loading else { return }
        dismissedPlayback = false
        guard let opener = playbackFocusOpener else { return }
        playbackFocusOpener = nil
        if detail?.deliveryStatus == "available", detail?.files.contains(where: {
            $0.fileId == opener && $0.fileBase != nil
        }) == true {
            selectedFileID = opener
            focusedPlayFile = opener
        }
    }
    #endif
    private func admission(_ file: SharedLibraryFile) -> RemoteNavigationCoordinator.Outcome? {
        !preparingRemote && detail?.deliveryStatus == "available" && detail?.files.contains(where: { $0.id == file.id && $0.fileBase == file.fileBase }) == true ? nil : .staleContext
    }
    private func updateRemoteDetailOrder() {
        var keys: [String] = []
        if let chosen = selectedFile { keys.append("shared:preplay:" + chosen.id) }
        #if os(tvOS)
        if detail?.item.overview?.isEmpty == false { keys.append("shared:about") }
        #endif
        if detail?.item.hasChildren == true { keys.append("shared:children") }
        keys += playable.filter { $0.id != selectedFile?.id }.map { "shared:preplay:" + $0.id }
        keys += related.map { "shared:related:" + $0.id }
        navigation.setOrder(scope: detailScope, keys: keys + ["shared:detail-refresh"], columns: 1)
    }
    private func openAbout() {
        navigation.openModal(scope: detailScope + ":about", opener: "shared:about") { aboutPresented = false }
        aboutPresented = true
    }
    @MainActor
    private func prepareRemote(_ file: SharedLibraryFile) {
        guard !loading, !preparingRemote else { return }
        preparationTask?.cancel()
        let lifetime = remoteViewLifetime
        let context = navigation.context
        let scope = RemoteNavigationCoordinator.routeScope(.sharedItem(reference, library))
        preparingRemote = true
        preparationTask = Task {
            @MainActor func current() -> Bool {
                !Task.isCancelled && remoteViewLifetime == lifetime && navigation.context == context && navigation.activeScope == scope &&
                detail?.deliveryStatus == "available" && detail?.files.contains(where: { $0.id == file.id && $0.fileBase == file.fileBase }) == true
            }
            do {
                let plan = try await model.prepareSharedPlayback(reference: reference, fileId: file.fileId, current: current)
                guard current() else { if remoteViewLifetime == lifetime { preparingRemote = false }; return }
                remotePreplay = true; playbackPlan = plan; error = nil
            } catch { if current() { self.error = "This title couldn't be prepared. Try again." } }
            if remoteViewLifetime == lifetime { preparingRemote = false }
        }
    }
    private func play(_ file: String, fromStart: Bool = false) async {
        let lifetime = remoteViewLifetime, epoch = navigation.epoch
        func current() -> Bool { lifetime == remoteViewLifetime && epoch == navigation.epoch && !Task.isCancelled }
        loading = true; defer { if current() { loading = false } }
        do {
            let plan = try await model.prepareSharedPlayback(reference: reference, fileId: file, fromStart: fromStart, current: current)
            guard current() else { return }
            #if os(tvOS)
            playbackFocusOpener = file
            #endif
            playbackPlan = plan; error = nil
        } catch { if current() { self.error = error.localizedDescription } }
    }
    /// `quiet` re-reads the title behind what is already on screen, without
    /// disabling its buttons: on Apple TV a disabled button drops focus.
    private func load(quiet: Bool = false) async {
        remoteLoadGeneration = UUID()
        let generation = remoteLoadGeneration, epoch = navigation.epoch
        func current() -> Bool { generation == remoteLoadGeneration && epoch == navigation.epoch && !Task.isCancelled }
        if !quiet { loading = true }
        defer { if current() { loading = false } }
        do {
            let client = try SharedLibraryClient()
            let result = try await client.detail(reference); try client.requireCurrent(); guard current() else { return }
            // The title is ready to play now; the row of others must not
            // hold Play back while it loads.
            detail = result; error = nil; loading = false
            // Others from the same library, for a title that is not itself
            // inside a series. A failure here leaves the row out.
            guard result.item.parent == nil, related.isEmpty,
                  let page = try? await client.page(library.identity, limit: 13),
                  (try? client.requireCurrent()) != nil, current() else { return }
            related = Array(page.items.filter { $0.reference != reference }.prefix(12))
        } catch { guard current() else { return }; self.error = error.localizedDescription }
    }
    /// B's own watched override, then a fresh detail read so the page shows
    /// what B now holds rather than what was asked.
    private func setWatched(_ watched: Bool) async {
        loading = true
        do {
            let client = try SharedLibraryClient()
            _ = try await client.setWatched(reference, watched: watched); try client.requireCurrent()
            loading = false
            await load()
        } catch { loading = false; self.error = error.localizedDescription }
    }
}

#if os(tvOS)
/// The title's wide picture on the right with two scrims, so the text on the
/// left always sits on the page colour.
private struct SharedTVBackdrop: View {
    let subject: SharedArtworkSubject?
    var body: some View {
        GeometryReader { geometry in
            ZStack {
                Color.clear
                    .frame(width: geometry.size.width * 0.7, height: geometry.size.height)
                    .overlay { SharedArtworkImage(subject: subject, backdrop: true, fill: true) }
                    .clipped()
                    .frame(maxWidth: .infinity, alignment: .trailing)
                LinearGradient(stops: [
                    .init(color: Palette.bg, location: 0),
                    .init(color: Palette.bg, location: 0.3),
                    .init(color: Palette.bg.opacity(0.88), location: 0.45),
                    .init(color: Palette.bg.opacity(0), location: 0.9)
                ], startPoint: .leading, endPoint: .trailing)
                LinearGradient(colors: [Palette.bg.opacity(0), Palette.bg], startPoint: .center, endPoint: .bottom)
            }
        }
        .accessibilityHidden(true)
        .allowsHitTesting(false)
    }
}
#endif

/// Where the manual watched control appears: B accepts it for a movie or an
/// episode only (`sharing_watch_unsupported` otherwise), as Local offers it.
enum SharedWatchedAction {
    static func applies(to item: SharedLibraryItem) -> Bool { item.kind == "movie" || item.kind == "episode" }
    static func title(watched: Bool) -> String { watched ? "Mark unwatched" : "Mark watched" }
}

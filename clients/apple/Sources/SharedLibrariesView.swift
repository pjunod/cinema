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
            if state.failed {
                SharedNotice(symbol: "wifi.exclamationmark", title: "Can't reach \(name)",
                             message: "Its libraries come back when the server can be reached again.")
                Button { retry[id] = UUID() } label: { Label("Try again", systemImage: "arrow.clockwise") }
                    .sharedQuietButton()
                    .disabled(state.loading)
                    .id("shared:source-refresh:" + id)
                    .remoteControl("shared:source-refresh:" + id, label: "Try " + name + " again", enabled: !state.loading) { retry[id] = UUID() }
            } else if !state.loading && state.rows.isEmpty {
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
            do {
                let result = try await client.libraries(group); try client.requireCurrent(); guard current() else { return }
                sources[id]?.rows = result; sources[id]?.failed = false
            } catch { guard current() else { return }; sources[id]?.rows = []; sources[id]?.failed = true }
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
    @Environment(\.encoreLayout) private var encoreLayout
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
    @ViewBuilder var body: some View {
        if encoreLayout { SharedEncoreLibraryView(library: library, parent: parent, title: title) }
        else { standardPage }
    }

    private var standardPage: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                #if os(tvOS)
                Text(title ?? library.name).font(SharedLibraryType.title).foregroundStyle(Palette.onBg).lineLimit(1)
                #endif
                SharedSourceBadge(name: library.sourceName, prefix: "From", compact: true)
                if let policy = library.playbackLimits {
                    Text(policy.summary + " on this share").font(.caption).foregroundStyle(Palette.muted)
                }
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
            Group {
                if wide { wideLabel(item, line: line) } else { posterLabel(item, line: line) }
            }.overlay(alignment: .topLeading) {
                if let label = (library.playbackLimits ?? .init()).badge(height: item.resolution, range: item.dynamicRange) {
                    SharedGridBadge(label: label)
                }
            }
        }
        .buttonStyle(SharedCardButtonStyle())
        .accessibilityLabel([item.title, line, library.playbackLimits?.badge(height: item.resolution, range: item.dynamicRange)]
            .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ", "))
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

// MARK: - Encore

/// The choices and pages of one shared list under Encore. The page that owns it
/// stays beneath the title it opens, so Sort, Show and the titles already read
/// are there on the way back.
@MainActor
final class SharedLibraryGridState: ObservableObject {
    @Published var query = ""
    @Published var sort: SharedLibrarySort = .title
    @Published var show: SharedLibraryShow = .all
    @Published private(set) var items: [Item] = []
    /// The server's count: only for the whole list, or a search of it.
    @Published private(set) var total: Int?
    @Published private(set) var badges = [Int: String]()
    @Published private(set) var offeredSorts: [SharedLibrarySort]?
    @Published private(set) var loading = false
    @Published private(set) var failure: Failure?

    struct Failure: Equatable {
        /// The other server did not answer, rather than refused.
        let unreachable: Bool
        let message: String
    }

    enum SortControl: Equatable {
        case chip
        /// One order only: said, with nothing to open.
        case text
        case none
    }

    let library: SharedLibraryRow
    let parent: SharedPlaybackReference?
    private var browse = SharedBrowseAccumulator()
    private var started = false
    private var listed: String?
    private var generation = UUID()
    private var client: () throws -> SharedLibraryClient = { try SharedLibraryClient() }

    init(library: SharedLibraryRow, parent: SharedPlaybackReference?) {
        self.library = library
        self.parent = parent
    }

    /// Seasons and episodes have one order and no filter.
    var choosable: Bool { parent == nil }
    /// What a request depends on; a change starts the list again.
    var key: String { [query, sort.rawValue, show.rawValue].joined(separator: "\u{1f}") }
    var hasMore: Bool { browse.nextCursor != nil }
    /// Nothing to show yet, and more may come.
    var pending: Bool { items.isEmpty && failure == nil && (loading || !started || hasMore) }
    var shownTotal: Int? { choosable && show == .all ? total : nil }
    var sortControl: SortControl {
        guard choosable, show == .all || show == .unwatched else { return .none }
        guard let offeredSorts else { return started ? .text : .chip }
        return offeredSorts.count > 1 ? .chip : .text
    }
    var sortChoices: [SharedLibrarySort] { offeredSorts ?? [] }

    /// Reads the list the choices name. The same list is left as it stands, so
    /// returning to the page keeps its place.
    func load(using client: @escaping () throws -> SharedLibraryClient) async {
        self.client = client
        // A read cancelled with the page may not have finished unwinding.
        generation = UUID()
        loading = false
        if listed != key { reset() }
        if !started || items.isEmpty && hasMore { await fill() }
    }

    func reload() async {
        listed = nil
        await load(using: client)
    }

    /// The next page, when the viewer nears the end of what is shown.
    func more() async {
        guard !loading, failure == nil, hasMore, listed == key else { return }
        await fill()
    }

    func retry() async {
        guard !loading else { return }
        failure = nil
        await fill()
    }

    /// A title marked or played elsewhere: only its watched state is newer.
    func apply(_ item: Item) { items = items.applyingReaderState(of: item) }

    private func reset() {
        listed = key
        browse = SharedBrowseAccumulator()
        started = false
        items = []
        badges = [:]
        total = nil
        failure = nil
    }

    /// Reads until there is another title to show or the list ends: an
    /// Unwatched page can be short or empty and still have more behind it.
    private func fill() async {
        let generation = generation
        func current() -> Bool { generation == self.generation && !Task.isCancelled }
        loading = true
        failure = nil
        defer { if generation == self.generation { loading = false } }
        let before = items.count
        do {
            let client = try client()
            repeat {
                let cursor = browse.nextCursor
                let page = try await client.page(library.identity, parent: parent, q: query,
                                                 sort: choosable && sort != .title ? sort : nil,
                                                 show: choosable && show != .all ? show : nil, cursor: cursor)
                try client.requireCurrent()
                guard current() else { return }
                let known = browse.items.count
                try browse.append(page, requestedCursor: cursor, library: library.identity)
                if !started {
                    started = true
                    total = browse.total
                    if choosable, show == .all || show == .unwatched { offeredSorts = browse.offeredSorts ?? [.title] }
                }
                var additions: [Item] = []
                var newBadges: [Int: String] = [:]
                for row in browse.items.dropFirst(known) {
                    guard let item = SharedItems.shared.item(row, in: library) else { continue }
                    newBadges[item.id] = (library.playbackLimits ?? .init()).badge(height: row.resolution, range: row.dynamicRange)
                    additions.append(item)
                }
                badges.merge(newBadges) { _, current in current }
                items += additions
            } while items.count == before && hasMore
        } catch {
            guard current() else { return }
            let status = (error as? APIError)?.httpStatus
            failure = Failure(unreachable: error is URLError || (status ?? 0) >= 500 || status == 429,
                              message: error.localizedDescription)
        }
    }
}

extension SharedLibrarySort {
    var encoreLabel: String {
        switch self {
        case .title: return "Title"
        case .added: return "Recently added"
        case .year: return "Year"
        case .resolution: return "Resolution"
        }
    }
}

extension SharedLibraryShow {
    var label: String {
        switch self {
        case .all: return "All"
        case .unwatched: return "Unwatched"
        case .inprogress: return "In progress"
        case .watched: return "Watched"
        }
    }
}

/// A shared library, or a shared show's seasons or episodes, on the grid and
/// toolbar of a local library. It has no letter strip: the titles arrive a page
/// at a time.
struct SharedEncoreLibraryView: View {
    let title: String
    @StateObject private var grid: SharedLibraryGridState
    private let route: Route
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @State private var choiceMenu: String?
    @State private var searchNonce = UUID()
    #if os(tvOS)
    @FocusState private var focusedItem: Int?
    @State private var arrived = false
    @State private var typing = false
    @State private var bookmark: Int?
    #else
    @Environment(\.shelfStyle) private var shelfStyle
    @Environment(\.pageMargin) private var margin
    @Environment(\.dismiss) private var dismissPage
    @State private var pageWidth: CGFloat = 0
    @State private var scrolledPastTitle = false
    #endif

    init(library: SharedLibraryRow, parent: SharedPlaybackReference? = nil, title: String? = nil) {
        self.title = title ?? library.name
        route = .sharedLibrary(library, parent: parent, title: title)
        _grid = StateObject(wrappedValue: SharedLibraryGridState(library: library, parent: parent))
    }

    private var serverName: String { SharedLibraryCopy.sourceName(grid.library.sourceName) }
    private var scope: String { RemoteNavigationCoordinator.routeScope(route) }
    /// Episodes and tracks are wide pictures; everything else is a poster.
    private var landscape: Bool {
        !grid.choosable && !grid.items.isEmpty && grid.items.allSatisfy { ["episode", "track"].contains($0.kind.lowercased()) }
    }
    private var count: String? {
        grid.shownTotal.map { "\($0) " + EncoreLibraryCount.noun(kind: grid.library.kind, count: $0) }
    }

    #if os(tvOS)
    private var columnCount: Int {
        landscape ? EncoreTVGrid.landscapeColumnCount(model.posterSize) : EncoreTVGrid.columnCount(model.posterSize)
    }
    private var cardWidth: CGFloat {
        landscape ? EncoreTVGrid.landscapeWidth(model.posterSize) : EncoreTVGrid.width(model.posterSize)
    }
    private var columns: [GridItem] { EncoreTVGrid.columns(model.posterSize, landscape: landscape) }
    private var rowSpacing: CGFloat { EncoreTVGrid.rowSpacing }
    #else
    private var metrics: EncoreGridMetrics {
        EncoreGridMetrics(width: max(1, pageWidth - margin * 2), wide: shelfStyle.wide, size: model.posterSize, landscape: landscape)
    }
    private var columnCount: Int { metrics.columns }
    private var cardWidth: CGFloat { metrics.cardWidth }
    private var columns: [GridItem] { metrics.items }
    private var rowSpacing: CGFloat { 24 }
    #endif

    var body: some View {
        page
            .background(Palette.bg.ignoresSafeArea())
            .remoteChoicePresentation(isPresented: Binding(get: { choiceMenu != nil }, set: { if !$0 { choiceMenu = nil } }),
                                      scope: scope + ":" + (choiceMenu ?? "view")) {
                if let menu = choiceMenu {
                    RemoteChoicePanel(scope: scope + ":" + menu, title: menuTitle(menu), choices: choices(menu))
                }
            }
            .onAppear {
                updateOrder()
                navigation.setSearch(scope: scope, nonce: searchNonce) { grid.query = $0 }
            }
            .onDisappear { navigation.removeSearch(scope: scope, nonce: searchNonce) }
            .onTitleChange { grid.apply($0) }
            .onChange(of: grid.items.map(\.id)) { _, _ in updateOrder() }
            .onChange(of: columnCount) { _, _ in updateOrder() }
            .task(id: grid.key) { await grid.load(using: model.sharedLibraryClient) }
    }

    private var cards: some View {
        LazyVGrid(columns: columns, alignment: .leading, spacing: rowSpacing) {
            ForEach(Array(grid.items.enumerated()), id: \.element.id) { index, item in
                NavigationLink(value: item.route) {
                    card(item).overlay(alignment: .topLeading) {
                        if let badge = grid.badges[item.id] { SharedGridBadge(label: badge) }
                    }
                }
                    .posterButtonStyle()
                    .titleQuickActions(item)
                    .id(item.id)
                    .accessibilityIdentifier("shared:item:\(item.id)")
                    #if os(tvOS)
                    .focused($focusedItem, equals: item.id)
                    #endif
                    .remoteControl("item:\(item.id)", label: item.title) { navigation.navigate(to: item.route) }
                    .onAppear {
                        if index >= grid.items.count - columnCount * 2 { Task { await grid.more() } }
                    }
            }
        }
    }

    @ViewBuilder private func card(_ item: Item) -> some View {
        if landscape {
            #if os(tvOS)
            MarqueeTVLandscapeCard(item: item, width: cardWidth)
            #else
            EncoreTouchLandscape(item: item, width: cardWidth)
            #endif
        } else {
            PosterCard(item: posterItem(item), width: cardWidth)
        }
    }

    // The share badge already includes the source height. Suppress only the
    // poster's duplicate chip, keeping the full catalogue item for navigation.
    private func posterItem(_ item: Item) -> Item {
        var poster = item
        if grid.badges[item.id] != nil { poster.resolution = nil }
        return poster
    }

    /// Where the posters will be.
    private var skeleton: some View {
        LazyVGrid(columns: columns, alignment: .leading, spacing: rowSpacing) {
            ForEach(0..<columnCount * 3, id: \.self) { _ in
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(Palette.surface)
                    .frame(width: cardWidth, height: cardWidth * 1.5)
                    // The room a card's two lines will take.
                    .padding(.bottom, Self.captionHeight)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading \(title)")
        .accessibilityIdentifier("shared:loading")
    }

    #if os(tvOS)
    private static let captionHeight: CGFloat = 76
    #else
    private static let captionHeight: CGFloat = 42
    #endif

    private struct Message {
        let symbol: String
        let title: String
        var detail: String?
        let button: String
        let action: () -> Void
    }

    /// What a page with no titles says, and the one thing to do about it.
    private var message: Message {
        if let failure = grid.failure {
            if failure.unreachable {
                return Message(symbol: "wifi.slash", title: "Can't reach \(serverName)",
                               detail: "Your place in every title is kept here.", button: "Try again") { Task { await grid.retry() } }
            }
            return Message(symbol: "exclamationmark.triangle", title: "Couldn't load \(title)", detail: failure.message,
                           button: "Try again") { Task { await grid.retry() } }
        }
        if !grid.query.isEmpty {
            return Message(symbol: "magnifyingglass", title: "No matching titles", detail: "Nothing here is called that.",
                           button: "Clear search") { grid.query = "" }
        }
        let showAll = { grid.show = .all }
        switch grid.choosable ? grid.show : .all {
        case .unwatched:
            return Message(symbol: "checkmark.circle", title: "Nothing left to watch here",
                           detail: "You have watched everything in \(title).", button: "Show all", action: showAll)
        case .inprogress:
            return Message(symbol: "rectangle.stack", title: "Nothing in progress",
                           detail: "You have not left anything part-way in \(title).", button: "Show all", action: showAll)
        case .watched:
            return Message(symbol: "rectangle.stack", title: "Nothing watched yet",
                           detail: "You have not finished anything in \(title).", button: "Show all", action: showAll)
        case .all:
            return Message(symbol: "rectangle.stack", title: "Nothing here yet", detail: "There are no titles to show.",
                           button: "Check again") { Task { await grid.reload() } }
        }
    }

    // MARK: Choices

    private func menuTitle(_ menu: String) -> String { menu == "filter" ? "Show" : menu.capitalized }

    private func value(_ menu: String) -> String {
        switch menu {
        case "sort": return grid.sort.encoreLabel
        case "filter": return grid.show.label
        default: return "Grid"
        }
    }

    private var menus: [String] {
        guard grid.choosable else { return [] }
        return (grid.sortControl == .none ? [] : ["sort"]) + ["filter", "view"]
    }

    private func opens(_ menu: String) -> Bool { menu != "sort" || grid.sortControl == .chip }

    private func openChoices(_ menu: String) {
        guard !choices(menu).isEmpty else { return }
        let panel = scope + ":" + menu
        navigation.openModal(scope: panel, opener: "library:" + menu) { choiceMenu = nil }
        if navigation.activeScope == panel { choiceMenu = menu }
    }

    private func choices(_ menu: String) -> [RemoteChoice] {
        switch menu {
        case "sort": return grid.sortChoices.map { option in
            RemoteChoice(id: option.rawValue, label: option.encoreLabel, selected: grid.sort == option) { grid.sort = option }
        }
        case "filter": return SharedLibraryShow.allCases.map { option in
            RemoteChoice(id: option.rawValue, label: option.label, selected: grid.show == option) { grid.show = option }
        }
        // A grid is the one layout a paged list has; its size is the choice.
        default: return PosterSize.allCases.map { size in
            RemoteChoice(id: size.rawValue, label: size.label, selected: model.posterSize == size) { model.setPosterSize(size) }
        }
        }
    }

    private func updateOrder() {
        let tools = ["library:search"] + menus.filter(opens).map { "library:" + $0 }
        let titles = grid.items.map { "item:\($0.id)" }
        if titles.isEmpty && grid.pending { return }
        navigation.setOrder(scope: scope, keys: (titles.isEmpty ? ["library:recover"] : []) + titles + tools, columns: columnCount)
        #if os(tvOS)
        arrive()
        #endif
    }

    #if os(tvOS)
    // MARK: Apple TV

    private var bookmarked: Int? { bookmark ?? grid.items.first?.id }

    /// Opening the page lands on its first title. A viewer who has already
    /// moved, or is coming back, is left where they are.
    private func arrive() {
        guard !arrived, navigation.activeScope == scope, let id = bookmarked else { return }
        arrived = true
        if navigation.focusedKey?.hasPrefix("item:") != true { navigation.focusControl(scope: scope, key: "item:\(id)") }
    }

    private var page: some View {
        ScrollViewReader { proxy in
            VStack(alignment: .leading, spacing: 0) {
                toolbar
                    .remoteContentReturn(to: bookmarked.map { "item:\($0)" }) { }
                ScrollView {
                    content
                        .padding(.top, EncoreTVBrowseMetrics.contentGap)
                        .padding(.bottom, 60)
                }
                .encorePageScroll()
                .accessibilityIdentifier("library-results")
                .focusSection()
            }
            .pageMargin()
            .modifier(EncoreTVPageEntry(focus: $focusedItem, target: bookmarked))
            .onChange(of: focusedItem) { _, id in if let id { bookmark = id } }
            .onChange(of: navigation.focusRequestRevision) { _, _ in
                guard navigation.activeScope == scope, let key = navigation.requestedFocus, key.hasPrefix("item:"),
                      let id = Int(key.dropFirst(5)) else { return }
                proxy.scrollTo(id, anchor: .center)
            }
            .navigationTitle("")
        }
    }

    private var toolbar: some View {
        EncoreTVToolbar(title: title, count: count, from: serverName) {
            let search = { typing = true }
            Button(action: search) {
                HStack(spacing: 12) {
                    Image(systemName: "magnifyingglass")
                    if !grid.query.isEmpty { Text(grid.query).lineLimit(1).frame(maxWidth: 220).fixedSize() }
                }
            }
            .buttonStyle(EncoreTVChipStyle(round: grid.query.isEmpty))
            .accessibilityLabel("Find a title")
            .accessibilityValue(grid.query)
            .accessibilityIdentifier("library:search")
            .remoteControl("library:search", label: "Find a title", activate: search)
            ForEach(menus, id: \.self) { menu in
                if opens(menu) {
                    Button { openChoices(menu) } label: { EncoreTVValueLabel(name: menuTitle(menu), value: value(menu)) }
                        .buttonStyle(EncoreTVChipStyle())
                        .accessibilityIdentifier("library:" + menu)
                        .remoteControl("library:" + menu, label: menuTitle(menu)) { openChoices(menu) }
                } else {
                    EncoreTVValueLabel(name: menuTitle(menu), value: value(menu))
                        .font(.system(size: EncoreTVBrowseMetrics.chipText))
                        .foregroundStyle(Palette.muted)
                        .padding(.horizontal, 12)
                        .accessibilityIdentifier("library:" + menu)
                }
            }
        }
        .encoreTVKeyboard(isPresented: $typing, text: $grid.query, prompt: "Find a title")
    }

    @ViewBuilder private var content: some View {
        if let policy = grid.library.playbackLimits {
            Text(policy.summary + " on this share").font(.caption).foregroundStyle(Palette.muted)
        }
        if grid.pending {
            skeleton
        } else if grid.items.isEmpty {
            let message = message
            EncoreTVMessage(symbol: message.symbol, title: message.title, detail: message.detail, button: message.button,
                            key: "library:recover", action: message.action)
                .padding(.top, 140)
        } else {
            VStack(alignment: .leading, spacing: 32) {
                cards
                if let failure = grid.failure {
                    HStack(spacing: 24) {
                        Text(failure.unreachable ? "Can't reach \(serverName)" : failure.message)
                            .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                            .foregroundStyle(Palette.muted)
                        Button("Try again") { Task { await grid.retry() } }.buttonStyle(EncoreTVChipStyle())
                    }
                    .focusSection()
                } else if grid.loading {
                    ProgressView().tint(Palette.accent).frame(maxWidth: .infinity)
                }
            }
        }
    }
    #else
    // MARK: iPhone and iPad

    private var page: some View {
        VStack(spacing: 0) {
            EncoreLibraryBar(title: title, showsTitle: scrolledPastTitle && !shelfStyle.wide, wide: shelfStyle.wide,
                             count: count, from: serverName, back: { dismissPage() })
            if shelfStyle.wide { tools }
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if !shelfStyle.wide {
                        EncoreLibraryTitle(title: title, count: count, from: serverName).pageMargin()
                            .onGeometryChange(for: Bool.self) { $0.frame(in: .scrollView).maxY < 6 } action: { scrolledPastTitle = $0 }
                        tools
                    }
                    content
                        .padding(.horizontal, margin)
                        .padding(.top, 8).padding(.bottom, 24)
                }
            }
            .accessibilityIdentifier("library-results")
            .refreshable { await grid.reload() }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { pageWidth = $0 }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        // Encore draws the title, count and Back itself.
        .toolbar(.hidden, for: .navigationBar)
        .swipeBack(true)
    }

    private var tools: some View {
        let field = EncoreSearchField(prompt: "Search \(title)", text: $grid.query)
            .remoteControl("library:search", label: "Find a title") {}
        return Group {
            if shelfStyle.wide {
                HStack(spacing: 8) { chips; Spacer(minLength: 12); field.frame(maxWidth: 260) }
                    .pageMargin().padding(.vertical, 8)
            } else {
                VStack(spacing: 0) {
                    field.pageMargin().padding(.top, 8)
                    if !menus.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) { chips }.pageMargin()
                        }
                        .padding(.top, 6)
                    }
                }
            }
        }
    }

    private var chips: some View {
        ForEach(menus, id: \.self) { menu in
            if opens(menu) {
                EncoreValueChip(name: menuTitle(menu), value: value(menu),
                                active: menu == "filter" && grid.show != .all) { openChoices(menu) }
                    .accessibilityIdentifier("library:" + menu)
                    .remoteControl("library:" + menu, label: menuTitle(menu)) { openChoices(menu) }
            } else {
                Text(menuTitle(menu) + " " + value(menu))
                    .font(.subheadline).foregroundStyle(Palette.muted)
                    .padding(.horizontal, 6)
                    .frame(minHeight: 44)
                    .accessibilityIdentifier("library:" + menu)
            }
        }
    }

    @ViewBuilder private var content: some View {
        if let policy = grid.library.playbackLimits {
            Text(policy.summary + " on this share").font(.caption).foregroundStyle(Palette.muted)
        }
        if grid.pending {
            skeleton
        } else if grid.items.isEmpty {
            let message = message
            EncoreTouchMessage(symbol: message.symbol, title: message.title, detail: message.detail, button: message.button,
                               action: message.action)
                .frame(maxWidth: .infinity)
        } else {
            VStack(alignment: .leading, spacing: 16) {
                cards
                if let failure = grid.failure {
                    HStack {
                        Text(failure.unreachable ? "Can't reach \(serverName)" : failure.message)
                            .font(.subheadline).foregroundStyle(Palette.muted)
                        Spacer()
                        Button("Try again") { Task { await grid.retry() } }.frame(minHeight: 44)
                    }
                } else if grid.loading {
                    ProgressView().tint(Palette.tint).frame(maxWidth: .infinity)
                }
            }
        }
    }
    #endif
}

/// The companion prepares a plan for a later Play. A physical action starts
/// its own plan immediately, even when the last cover was a preparation.
enum SharedTitlePlayback {
    case prepared(SharedPlaybackPlan)
    case play(SharedPlaybackPlan)

    @MainActor var player: SharedPlayerView {
        switch self {
        case .prepared(let plan): SharedPlayerView(plan: plan, requiresExplicitPlay: true)
        case .play(let plan): SharedPlayerView(plan: plan)
        }
    }
}

struct SharedLibraryDetailView: View {
    let reference: SharedPlaybackReference
    let library: SharedLibraryRow
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @State private var remoteViewLifetime = UUID()
    @State private var preparingRemote = false
    @State private var preparationTask: Task<Void, Never>?
    @State private var playback: SharedTitlePlayback?
    @State private var detail: SharedLibraryDetail?
    @State private var related: [SharedLibraryItem] = []
    @State private var selectedFileID: String?
    @State private var offerOriginal = false
    @State private var error: String?
    @State private var remoteLoadGeneration = UUID()
    @State private var loading = false
    @State private var aboutPresented = false
    @Environment(\.encoreLayout) private var encoreLayout
    /// What Encore's page draws, from the same answer.
    @State private var encore = EncoreSharedTitle.Answer()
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

    private var encorePage: some View {
        EncoreSharedTitle(reference: reference, library: library, scope: detailScope, detail: detail, answer: encore,
                          startError: encore.problem == nil ? error : nil, busy: loading || preparingRemote,
                          admission: { start in admission(start) },
                          prepare: { start in prepareRemote(start) },
                          play: { start in
                              guard !loading, !preparingRemote else { return }
                              Task { await play(start) }
                          },
                          reload: { quiet in
                              guard quiet || (!loading && !preparingRemote) else { return }
                              Task { await load(quiet: quiet) }
                          })
    }

    private var standardPage: some View {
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
    }

    var body: some View {
        Group { if encoreLayout { encorePage } else { standardPage } }
        .onAppear { updateRemoteDetailOrder() }
        .onChange(of: detail?.item.hasChildren) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: detail?.item.overview) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: detail?.files.map(\.id)) { _, _ in navigation.contextChanged(); updateRemoteDetailOrder() }
        .onChange(of: selectedFileID) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: offerOriginal) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: related.map(\.id)) { _, _ in updateRemoteDetailOrder() }
        #if os(tvOS)
        .navigationTitle("")
        .fullScreenCover(
            isPresented: Binding(get: { playback != nil }, set: { if !$0 { playback = nil } }),
            // Play or Resume, Start over and the progress bar all depend on
            // where the viewer stopped.
            onDismiss: { dismissedPlayback = true; restorePlaybackFocus(); Task { await load(quiet: true) } }
        ) {
            if let playback { playback.player.environmentObject(model) }
        }
        .onChange(of: loading) { _, _ in restorePlaybackFocus() }
        #else
        .navigationTitle(detail?.item.title ?? "")
        .navigationBarTitleDisplayMode(.inline)
        // The player owns the whole screen, as it does for a title on this
        // server; a sheet left the page showing behind it.
        .fullScreenCover(isPresented: Binding(get: { playback != nil }, set: { if !$0 { playback = nil } }),
                         onDismiss: { Task { await load(quiet: encoreLayout) } }) {
            if let playback { playback.player.environmentObject(model) }
        }
        #endif
        // Runs on every return to the page; Encore keeps what it shows meanwhile.
        .task(id: reference) { await load(quiet: encoreLayout && detail != nil) }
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
            if let file, detail.deliveryStatus == "available" {
                SharedPlaybackPreview(start: start(file), server: SharedLibraryCopy.sourceName(library.sourceName), policy: library.playbackLimits, offerOriginal: $offerOriginal,
                                      admission: { admission($0) }, prepare: { prepareRemote($0) }) { chosen in
                    Task { await play(chosen) }
                }
            }
            if fraction > 0 {
                SharedProgressBar(fraction: fraction)
                    .frame(maxWidth: 420)
                    .clipShape(Capsule())
            }
        }
    }

    private func playButton(_ file: SharedLibraryFile, detail: SharedLibraryDetail) -> some View {
        let title = SharedLibraryCopy.playTitle(detail.watch, fileDurationMs: file.durationMs)
        return Button { Task { await play(start(file)) } } label: {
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
            Button { Task { await play(start(file, fromStart: true)) } } label: {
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
        guard dismissedPlayback, playback == nil, !loading else { return }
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
    private func start(_ file: SharedLibraryFile, fromStart: Bool = false) -> SharedTitleStart {
        SharedTitleStart(reference: reference, file: file, fromStart: fromStart)
    }
    /// The page still offers what a start names: this title's own file, or an
    /// episode of it, whose file is read when it starts.
    private func offers(_ start: SharedTitleStart) -> Bool {
        guard start.reference == reference else { return detail?.item.hasChildren == true }
        return detail?.deliveryStatus == "available" && detail?.files.contains(where: { $0.id == start.file?.id && $0.fileBase == start.file?.fileBase }) == true
    }
    private func admission(_ file: SharedLibraryFile) -> RemoteNavigationCoordinator.Outcome? { admission(start(file)) }
    private func admission(_ start: SharedTitleStart) -> RemoteNavigationCoordinator.Outcome? {
        !preparingRemote && offers(start) ? nil : .staleContext
    }
    private func updateRemoteDetailOrder() {
        // Encore's page orders its own controls.
        guard !encoreLayout else { return }
        var keys: [String] = []
        if let chosen = selectedFile {
            keys.append("shared:preplay:" + chosen.id)
            if offerOriginal { keys.append("shared:original") }
        }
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
    private func prepareRemote(_ file: SharedLibraryFile) { prepareRemote(start(file)) }
    @MainActor
    private func prepareRemote(_ start: SharedTitleStart) {
        guard !loading, !preparingRemote else { return }
        preparationTask?.cancel()
        let lifetime = remoteViewLifetime
        let context = navigation.context
        let scope = RemoteNavigationCoordinator.routeScope(.sharedItem(reference, library))
        preparingRemote = true
        preparationTask = Task {
            @MainActor func current() -> Bool {
                !Task.isCancelled && remoteViewLifetime == lifetime && navigation.context == context && navigation.activeScope == scope && offers(start)
            }
            do {
                let plan = try await model.prepareSharedPlayback(reference: start.reference, fileId: start.file?.fileId,
                                                            fromStart: start.fromStart, selection: start.request,
                                                            qualityOverride: start.quality, current: current)
                guard current() else { if remoteViewLifetime == lifetime { preparingRemote = false }; return }
                playback = .prepared(plan); error = nil
            } catch { if current() { self.error = "This title couldn't be prepared. Try again." } }
            if remoteViewLifetime == lifetime { preparingRemote = false }
        }
    }
    private func play(_ start: SharedTitleStart) async {
        guard !loading, !preparingRemote else { return }
        let lifetime = remoteViewLifetime, epoch = navigation.epoch
        func current() -> Bool { lifetime == remoteViewLifetime && epoch == navigation.epoch && !Task.isCancelled }
        loading = true; defer { if current() { loading = false } }
        do {
            let plan = try await model.prepareSharedPlayback(reference: start.reference, fileId: start.file?.fileId,
                                                            fromStart: start.fromStart, selection: start.request,
                                                            qualityOverride: start.quality, current: current)
            guard current() else { return }
            #if os(tvOS)
            playbackFocusOpener = start.file?.fileId
            #endif
            playback = .play(plan); error = nil
        } catch { if current() { self.error = error.localizedDescription } }
    }
    /// `quiet` re-reads the title behind what is already on screen, without
    /// disabling its buttons: on Apple TV a disabled button drops focus.
    private func load(quiet: Bool = false) async {
        remoteLoadGeneration = UUID()
        let generation = remoteLoadGeneration, epoch = navigation.epoch
        func current() -> Bool { generation == remoteLoadGeneration && epoch == navigation.epoch && !Task.isCancelled }
        // Taken before anything can fail: a request that could not play now
        // must not play when the title is next opened.
        let playsOnArrival = navigation.consumePlaybackRequest(reference)
        if !quiet { loading = true }
        defer { if current() { loading = false } }
        do {
            let client = try model.sharedLibraryClient()
            let result = try await client.detail(reference); try client.requireCurrent(); guard current() else { return }
            if encoreLayout { encore.read(result, in: library) }
            // The title is ready to play now; the row of others must not
            // hold Play back while it loads.
            detail = result; error = nil; loading = false
            if let playsOnArrival, let file = selectedFile {
                Task { await play(start(file, fromStart: playsOnArrival.fromStart)) }
            }
            // Others from the same library, for a title that is not itself
            // inside a series. A failure here leaves the row out.
            guard result.item.parent == nil, related.isEmpty,
                  let page = try? await client.page(library.identity, limit: 13),
                  (try? client.requireCurrent()) != nil, current() else { return }
            related = Array(page.items.filter { $0.reference != reference }.prefix(12))
            if encoreLayout { encore.related = related.compactMap { SharedItems.shared.item($0, in: library) } }
        } catch {
            guard current() else { return }
            if encoreLayout, encore.keeps(error, quiet: quiet, library: library) { return }
            self.error = error.localizedDescription
        }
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

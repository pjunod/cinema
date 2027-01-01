import SwiftUI

// Other servers' libraries on Encore's Home and Libraries, which read what
// `AppModel.loadShared` holds. Every server is read on its own, so one that is
// slow or offline delays nothing else. Search is in SharedSearch.swift.

/// One shared library as a shelf: its newest titles.
struct SharedShelf: Identifiable, Equatable {
    let row: SharedLibraryRow
    var items: [Item]
    /// Every title in the library, when the server says.
    var total: Int?
    var id: String { row.id }
}

/// One server whose libraries this viewer may see.
struct SharedServer: Identifiable, Equatable {
    let id: String
    let name: String
    var shelves: [SharedShelf] = []
    var offline = false
    /// A Plex server this viewer must link an account for.
    var linkRequired = false
    /// Library names from the last answer, for the heading while offline.
    var libraryNames: [String] = []

    var offlineTitle: String {
        libraryNames.isEmpty ? "Shared libraries" : libraryNames.formatted(.list(type: .and).locale(Locale(identifier: "en_US")))
    }
}

/// What one run of reads has done so far; `AppModel` holds it.
struct SharedShelvesBook {
    var authorization: UInt64 = 0
    var listing = false, listAgain = false
    var reading = Set<String>(), readAgain = Set<String>()
    var assigned: [String: [SharedLibraryAssignment]] = [:]
    var history: [String: SharedContinueGroup] = [:]
    /// False when the list of history itself could not be read.
    var historyKnown = false
    var recent: [String: [Item]] = [:]
}

enum SharedShelvesCopy {
    static func count(_ total: Int, kind: String) -> String {
        let noun: (String, String)
        switch kind.lowercased() {
        case "movie", "movies": noun = ("movie", "movies")
        case "show", "shows", "series", "tv": noun = ("show", "shows")
        default: noun = ("title", "titles")
        }
        return "\(total) \(total == 1 ? noun.0 : noun.1)"
    }
}

/// The one Continue Watching row: this server's titles in the order it gave
/// them, with other servers' placed among them by when each was last watched.
enum SharedHomeMerge {
    /// `held` are the cards at the start of the row that must stay where they
    /// are, because focus is on one of them or past it.
    static func merge(_ local: [Item], _ shared: [Item], held: [Int] = []) -> [Item] {
        guard !shared.isEmpty else { return local }
        var waiting = shared.sorted { ($0.watch?.updatedAt ?? 0) > ($1.watch?.updatedAt ?? 0) }[...]
        var merged: [Item] = []
        for item in local {
            if let when = item.watch?.updatedAt {
                while let next = waiting.first, (next.watch?.updatedAt ?? 0) > when { merged.append(waiting.removeFirst()) }
            }
            merged.append(item)
        }
        merged += waiting
        guard !held.isEmpty else { return merged }
        let byID = Dictionary(merged.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let kept = Set(held)
        return held.compactMap { byID[$0] } + merged.filter { !kept.contains($0.id) }
    }
}

extension AppModel {
    /// Read other servers' libraries and history again. Returns at once; each
    /// server publishes when it answers.
    func loadShared() {
        guard layout == .encore, features.sharedLibraries else { clearShared(); return }
        guard phase == .ready else { return }
        let authorization = Session.shared.playbackAuthorization.generation
        if sharedBook.authorization != authorization {
            clearShared()
            sharedBook.authorization = authorization
        }
        guard !sharedBook.listing else { sharedBook.listAgain = true; return }
        sharedBook.listing = true
        Task { await readSharedServers(authorization) }
    }

    /// The notice's Try again.
    func retryShared(_ id: String) {
        // Whether an account is linked now is in the list, not in that server's own answer.
        if sharedServers.first(where: { $0.id == id })?.linkRequired == true { loadShared(); return }
        readSharedServer(id, sharedBook.authorization)
    }

    func clearShared() {
        sharedBook = SharedShelvesBook()
        if !sharedServers.isEmpty { sharedServers = [] }
        if !sharedContinue.isEmpty { sharedContinue = [] }
    }

    private func readSharedServers(_ authorization: UInt64) async {
        defer {
            if sharedBook.authorization == authorization {
                sharedBook.listing = false
                if sharedBook.listAgain { sharedBook.listAgain = false; loadShared() }
            }
        }
        do {
            let client = try sharedLibraryClient()
            let assigned = try await client.assignments()
            try client.requireCurrent()
            // The history list first, so each server's read starts once.
            let history = try? await client.continueGroups()
            try client.requireCurrent()
            guard sharedBook.authorization == authorization else { return }
            let grouped = Dictionary(grouping: assigned, by: { $0.identity.sourceId })
            sharedBook.assigned = grouped
            sharedBook.historyKnown = history != nil
            if let history { sharedBook.history = Dictionary(history.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first }) }
            let order = grouped.keys.sorted {
                let left = grouped[$0]![0].sourceName, right = grouped[$1]![0].sourceName
                return left == right ? $0 < $1 : left < right
            }
            sharedServers = order.map { id in
                sharedServers.first { $0.id == id }
                    ?? SharedServer(id: id, name: SharedLibraryCopy.sourceName(grouped[id]![0].sourceName))
            }
            sharedBook.recent = sharedBook.recent.filter { grouped[$0.key] != nil }
            publishSharedContinue()
            hasSharedLibraries = !assigned.isEmpty
            for id in order { readSharedServer(id, authorization) }
        } catch APIError.http(403), APIError.http(404) {
            if sharedBook.authorization == authorization { clearShared() }
        } catch {
            // This server could not be asked; what is shown stays.
        }
    }

    private func readSharedServer(_ id: String, _ authorization: UInt64) {
        guard sharedBook.authorization == authorization, sharedBook.assigned[id] != nil else { return }
        guard sharedBook.reading.insert(id).inserted else { sharedBook.readAgain.insert(id); return }
        Task {
            await readShared(id, authorization)
            guard sharedBook.authorization == authorization else { return }
            sharedBook.reading.remove(id)
            if sharedBook.readAgain.remove(id) != nil { readSharedServer(id, authorization) }
        }
    }

    private func readShared(_ id: String, _ authorization: UInt64) async {
        guard let all = sharedBook.assigned[id], let client = try? sharedLibraryClient() else { return }
        // Nothing is read of a server that waits for the viewer to link an account.
        let (assigned, linkRequired) = SharedPlexAccountLink.split(all)
        updateServer(id) { $0.linkRequired = linkRequired }
        guard !assigned.isEmpty else {
            updateServer(id) { $0.offline = false; $0.shelves = [] }
            showRecent([], of: id)
            return
        }
        func current() -> Bool { sharedBook.authorization == authorization && (try? client.requireCurrent()) != nil }
        let rows: [SharedLibraryRow]
        do { rows = try await client.libraries(assigned) } catch {
            if current() { showOffline(id) }
            return
        }
        guard current() else { return }
        let group = sharedBook.history[id]
        // History beside the shelves: Home must not wait for every library.
        let history = Task { @MainActor in
            guard let group else {
                if sharedBook.historyKnown, current() { showRecent([], of: id) }
                return
            }
            let reply = try? await client.continueItems(group, assigned: assigned)
            guard current() else { return }
            showRecent((reply?.items ?? []).compactMap { entry in
                let row = rows.first { $0.identity.contains(entry.item.reference) }
                    ?? assigned.first { $0.identity.contains(entry.item.reference) }.map {
                        SharedLibraryRow(identity: $0.identity, name: "Shared library", sourceName: $0.sourceName, kind: entry.item.kind)
                    }
                return row.flatMap { SharedItems.shared.item(entry.item, in: $0, watch: entry.watch) }
            }, of: id)
        }
        var shelves: [SharedShelf] = []
        var failed = 0
        for row in rows {
            do {
                let page = try await Self.newest(row, client: client)
                guard current() else { break }
                let shelf = SharedShelf(row: row, items: page.items.compactMap { SharedItems.shared.item($0, in: row) }, total: page.total)
                shelves.append(shelf)
                updateServer(id) { server in
                    server.offline = false
                    if let at = server.shelves.firstIndex(where: { $0.id == shelf.id }) { server.shelves[at] = shelf }
                    else { server.shelves.append(shelf) }
                }
            } catch { failed += 1 }
        }
        await history.value
        guard current() else { return }
        if failed > 0, shelves.isEmpty { showOffline(id); return }
        updateServer(id) { server in
            server.offline = false
            server.shelves = shelves
            server.libraryNames = rows.map(\.name)
        }
    }

    /// A library's newest titles. A server that does not know `sort` answers
    /// without it, in title order.
    static func newest(_ row: SharedLibraryRow, client: SharedLibraryClient,
                       limit: Int = 24) async throws -> SharedLibraryPage {
        do { return try await client.page(row.identity, sort: .added, limit: limit) }
        catch APIError.refused(400, _, _, _), APIError.http(400) { return try await client.page(row.identity, limit: limit) }
    }

    private func showOffline(_ id: String) {
        updateServer(id) { $0.offline = true; $0.shelves = [] }
        showRecent([], of: id)
    }

    private func updateServer(_ id: String, _ change: (inout SharedServer) -> Void) {
        guard let at = sharedServers.firstIndex(where: { $0.id == id }) else { return }
        var server = sharedServers[at]
        change(&server)
        if server != sharedServers[at] { sharedServers[at] = server }
    }

    private func showRecent(_ items: [Item], of id: String) {
        sharedBook.recent[id] = items
        publishSharedContinue()
    }

    private func publishSharedContinue() {
        let all = sharedServers.flatMap { sharedBook.recent[$0.id] ?? [] }
        if all != sharedContinue { sharedContinue = all }
    }

    /// A title's new watched state on the shared shelves and history held here.
    func applySharedTitleChange(_ changed: Item) {
        guard changed.isShared else { return }
        homeShared = homeShared.mapValues { library in
            var library = library
            library.items = library.items.applyingReaderState(of: changed)
            return library
        }
        sharedBook.recent = sharedBook.recent.mapValues { $0.applyingReaderState(of: changed) }
        publishSharedContinue()
        sharedServers = sharedServers.map { server in
            var server = server
            server.shelves = server.shelves.map { shelf in
                var shelf = shelf
                shelf.items = shelf.items.applyingReaderState(of: changed)
                return shelf
            }
            return server
        }
    }
}

// MARK: - Libraries

/// The shared shelves after this server's own, one server after another.
struct SharedLibraryShelves: View {
    @EnvironmentObject private var model: AppModel
    var body: some View {
        ForEach(model.sharedServers) { server in
            if server.offline {
                SharedServerNotice(server: server)
            } else {
                if server.linkRequired { SharedServerNotice(server: server) }
                ForEach(server.shelves) { shelf in
                    MediaRow(title: shelf.row.name, items: shelf.items,
                             count: shelf.total.map { SharedShelvesCopy.count($0, kind: shelf.row.kind) },
                             sharedLibrary: shelf.row)
                }
            }
        }
    }
}

/// The one thing said about a server that cannot be reached, or that waits for
/// the viewer to link a Plex account.
private struct SharedServerNotice: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let server: SharedServer

    private var linking: Bool { server.linkRequired && !server.offline }
    private var symbol: String { linking ? "link" : "wifi.slash" }
    private var title: String { linking ? "Link a Plex account" : "Can't reach \(server.name)" }
    private var detail: String {
        linking ? SharedPlexAccountLink.message : "Its libraries come back when \(server.name) is online again. Your place in every title is kept here."
    }
    private var key: String { "shared:source-refresh:" + server.id }
    private func retry() { model.retryShared(server.id) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 24) {
                Text(server.offlineTitle)
                    #if os(tvOS)
                    .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                    #else
                    .font(.headline.weight(.semibold))
                    #endif
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                EncoreFrom(serverName: server.name, quiet: true)
            }
            card
                .background(Palette.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(Palette.outline))
        }
        .pageMargin()
        .padding(.vertical, 10)
        #if os(tvOS)
        .focusSection()
        #endif
    }

    @ViewBuilder private var card: some View {
        #if os(tvOS)
        HStack(spacing: 32) {
            Image(systemName: symbol)
                .font(.system(size: 36))
                .foregroundStyle(Palette.muted)
                .frame(width: 88, height: 88)
                .background(Palette.surfaceHi, in: Circle())
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 8) {
                Text(title).font(.system(size: MarqueeTVMetrics.section, weight: .semibold)).foregroundStyle(Palette.onBg)
                Text(detail).font(.system(size: MarqueeTVMetrics.secondary)).foregroundStyle(Palette.muted)
            }
            Spacer(minLength: 0)
            Button { navigation.performPhysicalAction(retry) } label: {
                HStack(spacing: 14) { Image(systemName: "arrow.clockwise"); Text("Try again") }
            }
            .buttonStyle(MarqueeTVPillButtonStyle(height: 88, cornerRadius: 12, restingFill: true))
            .accessibilityIdentifier(key)
            .remoteControl(key, label: "Try \(server.name) again", observesPhysicalActivation: false, activate: retry)
        }
        .padding(36)
        #else
        VStack(alignment: .leading, spacing: 10) {
            Label(title, systemImage: symbol).font(.headline).foregroundStyle(Palette.onBg)
            Text(detail).font(.subheadline).foregroundStyle(Palette.muted)
                .fixedSize(horizontal: false, vertical: true)
            Button(action: retry) { Label("Try again", systemImage: "arrow.clockwise") }
                .buttonStyle(EncoreButtonStyle(fills: false))
                .accessibilityIdentifier(key)
                .remoteControl(key, label: "Try \(server.name) again", activate: retry)
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        #endif
    }
}

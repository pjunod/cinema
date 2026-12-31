import Foundation

// The stored Home layout as Customize Home edits it
// (docs/features/HOME-LIBRARY-PLACEMENT.md). No SwiftUI here: a library's
// place and the body a save sends are decided in this file and tested.

/// Where a library appears on Home.
enum HomePlace: String, CaseIterable, Identifiable {
    case off, shortcut, row

    var id: String { rawValue }
    var label: String {
        switch self {
        case .off: return "Off"
        case .shortcut: return "Shortcut"
        case .row: return "Row"
        }
    }

    /// The place one step to the right, or left, of this one; the ends stay.
    func stepped(by offset: Int) -> HomePlace {
        let all = Self.allCases
        let at = all.firstIndex(of: self)! + offset
        return all[min(max(at, 0), all.count - 1)]
    }
}

enum HomeKey {
    static func isLibrary(_ key: String) -> Bool { key.hasPrefix("library:") || key.hasPrefix("shared:") }

    /// The two ids of a `shared:<import>:<library>` key, split at its first and
    /// last colon. Both are opaque strings.
    static func shared(_ key: String) -> (importId: String, libraryId: String)? {
        guard key.hasPrefix("shared:"), let first = key.firstIndex(of: ":"),
              let last = key.lastIndex(of: ":"), first != last else { return nil }
        return (String(key[key.index(after: first)..<last]), String(key[key.index(after: last)...]))
    }

    static let builtinTitles: [String: String] = [
        "continue_watching": "Continue Watching", "next_up": "Next Up", "binging": "Binging",
        "watchlist": "Watchlist", "favorites": "Favorites", "recently_added": "Recently Added",
        "coming_soon": "Coming Soon", "shortcuts": "Shortcuts",
    ]

    static let destinationTitles: [String: String] = [
        "dest:live_tv": "Live TV", "dest:recordings": "Recordings", "dest:channels": "Library channels",
    ]

    /// The screen a destination opens; nil for one this app does not have.
    static func destination(_ key: String) -> HomeTab? {
        switch key {
        case "dest:live_tv": return .liveTv
        case "dest:recordings": return .recordings
        case "dest:channels": return .libraryChannels
        default: return nil
        }
    }
}

struct HomeLayoutItem: Codable, Equatable {
    let key: String
    var hidden: Bool
}

/// One library an editor lists. A shared one carries no name: the name is the
/// Source's and is read from it.
struct HomeLayoutLibrary: Decodable, Equatable, Identifiable {
    let key: String
    let scope: String
    var name: String? = nil
    var importId: String? = nil
    var sourceName: String? = nil
    var id: String { key }
    var isShared: Bool { scope == "shared" }
}

struct HomeLayoutRowName: Decodable, Equatable, Identifiable {
    let id: Int
    let title: String
    var scope: String? = nil
}

/// `GET /api/v1/home/layout`.
struct HomeLayoutDocument: Decodable, Equatable {
    var entries: [HomeLayoutItem] = []
    var shortcuts: [String] = []
    var libraries: [HomeLayoutLibrary] = []
    var destinations: [String] = []
    var source: String = "builtin"
    var rows: [HomeLayoutRowName] = []

    var status: String {
        switch source {
        case "user": return "This is your own arrangement."
        case "household": return "You are using the household default."
        default: return "This is the standard Home."
        }
    }

    var libraryKeys: Set<String> { Set(libraries.map(\.key)) }

    /// Libraries under their headings: this server's, then each Source's.
    var libraryGroups: [(title: String, libraries: [HomeLayoutLibrary])] {
        var groups: [(id: String, title: String, libraries: [HomeLayoutLibrary])] = []
        for library in libraries {
            let id = library.isShared ? library.importId ?? library.key : ""
            if let at = groups.firstIndex(where: { $0.id == id }) { groups[at].libraries.append(library) }
            else {
                groups.append((id, library.isShared ? "From \(library.sourceName ?? "another server")" : "On this server", [library]))
            }
        }
        return groups.map { ($0.title, $0.libraries) }
    }

    /// The name of anything a layout key stands for. `sharedNames` holds the
    /// names read from Sources so far; until then a share is its Source's name.
    func title(_ key: String, sharedNames: [String: String]) -> String {
        if let library = libraries.first(where: { $0.key == key }) {
            return library.name ?? sharedNames[key] ?? library.sourceName ?? "Shared library"
        }
        if let title = HomeKey.builtinTitles[key] ?? HomeKey.destinationTitles[key] { return title }
        return rows.first { "row:\($0.id)" == key }?.title ?? key
    }

    /// The quieter words under a title.
    func detail(_ key: String) -> String? {
        if let library = libraries.first(where: { $0.key == key }) {
            return library.isShared ? "From \(library.sourceName ?? "another server")" : "On this server"
        }
        if let row = rows.first(where: { "row:\($0.id)" == key }) {
            return row.scope == "household" ? "household row" : "my row"
        }
        return nil
    }
}

/// `PUT /api/v1/home/layout`.
struct HomeLayoutBody: Encodable, Equatable {
    let entries: [HomeLayoutItem]
    let shortcuts: [String]
}

/// The layout being edited.
struct HomeLayoutDraft: Equatable {
    private(set) var entries: [HomeLayoutItem]
    private(set) var shortcuts: [String]

    init(entries: [HomeLayoutItem] = [], shortcuts: [String] = []) {
        // "Library previews" is for apps that cannot place a library.
        self.entries = entries.filter { $0.key != "libraries" }
        self.shortcuts = shortcuts
    }

    var body: HomeLayoutBody { .init(entries: entries, shortcuts: shortcuts) }

    func place(_ key: String) -> HomePlace {
        if shortcuts.contains(key) { return .shortcut }
        return isShown(key) ? .row : .off
    }

    mutating func setPlace(_ place: HomePlace, for key: String) {
        if place == .shortcut { addShortcut(key) } else { removeShortcut(key) }
        setHidden(place != .row, key)
    }

    mutating func setPlace(_ place: HomePlace, forAll keys: [String]) {
        for key in keys { setPlace(place, for: key) }
    }

    func isShown(_ key: String) -> Bool { entries.first { $0.key == key }?.hidden == false }

    /// The Show switch. Hiding a library's row turns the library off.
    mutating func setShown(_ shown: Bool, for key: String) {
        if HomeKey.isLibrary(key) { setPlace(shown ? .row : .off, for: key) }
        else { setHidden(!shown, key) }
    }

    private mutating func setHidden(_ hidden: Bool, _ key: String) {
        if let at = entries.firstIndex(where: { $0.key == key }) { entries[at].hidden = hidden }
        else { entries.append(.init(key: key, hidden: hidden)) }
    }

    /// What the Rows section lists: every built-in and custom row, shown or
    /// not, and each library whose place is Row.
    func rowKeys(libraryKeys: Set<String>) -> [String] {
        entries.map(\.key).filter { !(libraryKeys.contains($0) && place($0) != .row) }
    }

    /// Trade places with the row above or below as listed; the entries that are
    /// not listed stay where they are.
    mutating func moveRow(_ key: String, by offset: Int, libraryKeys: Set<String>) {
        let listed = rowKeys(libraryKeys: libraryKeys)
        guard let from = listed.firstIndex(of: key), listed.indices.contains(from + offset),
              let a = entries.firstIndex(where: { $0.key == key }),
              let b = entries.firstIndex(where: { $0.key == listed[from + offset] }) else { return }
        entries.swapAt(a, b)
    }

    mutating func addShortcut(_ key: String) {
        if !shortcuts.contains(key) { shortcuts.append(key) }
    }

    mutating func removeShortcut(_ key: String) { shortcuts.removeAll { $0 == key } }

    mutating func moveShortcut(_ key: String, by offset: Int) {
        guard let from = shortcuts.firstIndex(of: key), shortcuts.indices.contains(from + offset) else { return }
        shortcuts.swapAt(from, from + offset)
    }

    /// What "Add a shortcut" offers: the destinations this viewer has and the
    /// custom rows not in the Shortcuts row yet.
    func additions(destinations: [String], rows: [HomeLayoutRowName], features: ServerFeatures) -> [String] {
        let usable = destinations.filter { HomeKey.destination($0)?.isVisible(features) == true }
        return (usable + rows.map { "row:\($0.id)" }).filter { !shortcuts.contains($0) }
    }
}

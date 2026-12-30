import Foundation

// Shared libraries in Encore's Search.

/// One query put to every shared library. A newer query cancels this task, and
/// with it every request it made.
enum SharedSearch {
    struct Answer: Equatable {
        let server: String
        let name: String
        /// Nil when the server could not be searched.
        let items: [Item]?
    }

    /// Calls `answered` once per server, in the order they answer.
    @MainActor
    static func run(_ query: String, client: () throws -> SharedLibraryClient, answered: (Answer) -> Void) async {
        guard query.utf8.count <= 512, let client = try? client(),
              let all = try? await client.assignments(), !Task.isCancelled else { return }
        // A server that waits for an account link is not searched; Libraries says so.
        let assigned = SharedPlexAccountLink.split(all).readable
        await withTaskGroup(of: Answer.self) { group in
            for (id, libraries) in Dictionary(grouping: assigned, by: { $0.identity.sourceId }) {
                group.addTask { await server(id, libraries, query: query, client: client) }
            }
            for await answer in group {
                guard !Task.isCancelled, (try? client.requireCurrent()) != nil else { return }
                answered(answer)
            }
        }
    }

    /// The first page of each of one server's libraries.
    private static func server(_ id: String, _ assigned: [SharedLibraryAssignment], query: String,
                               client: SharedLibraryClient) async -> Answer {
        let name = SharedLibraryCopy.sourceName(assigned[0].sourceName)
        guard let rows = try? await client.libraries(assigned) else { return Answer(server: id, name: name, items: nil) }
        let found = await withTaskGroup(of: [Item]?.self) { group -> [[Item]?] in
            for row in rows {
                group.addTask {
                    guard let page = try? await client.page(row.identity, q: query) else { return nil }
                    return page.items.compactMap { SharedItems.shared.item($0, in: row) }
                }
            }
            var pages: [[Item]?] = []
            for await page in group { pages.append(page) }
            return pages
        }
        if !rows.isEmpty, found.allSatisfy({ $0 == nil }) { return Answer(server: id, name: name, items: nil) }
        var seen = Set<Int>()
        return Answer(server: id, name: name, items: SearchOrder.sorted(found.compactMap { $0 }.flatMap { $0 }, query: query)
            .filter { seen.insert($0.id).inserted })
    }
}

/// Exact titles first, then by title.
enum SearchOrder {
    static func sorted(_ items: [Item], query: String) -> [Item] {
        items.sorted { left, right in
            let leftExact = left.title.localizedCaseInsensitiveCompare(query) == .orderedSame
            let rightExact = right.title.localizedCaseInsensitiveCompare(query) == .orderedSame
            if leftExact != rightExact { return leftExact }
            return left.title.localizedStandardCompare(right.title) == .orderedAscending
        }
    }
}

/// What the line beside Search's field says, and what an empty answer says.
enum SearchCopy {
    static func status(results: Int, shared: Int, failed: [String]) -> String {
        var parts = ["\(results) \(results == 1 ? "result" : "results")"]
        if !failed.isEmpty { parts.append("\(names(failed)) could not be searched") }
        else if shared > 0 { parts.append("\(shared) from shared libraries") }
        return parts.joined(separator: " · ")
    }

    static func nothingFound(searched: [String], failed: [String]) -> String {
        var text = "Searched " + names(["your libraries"] + searched) + "."
        if !failed.isEmpty { text += " \(names(failed)) could not be searched." }
        return text
    }

    private static func names(_ names: [String]) -> String {
        switch names.count {
        case 0: return ""
        case 1: return names[0]
        default: return names.dropLast().joined(separator: ", ") + " and " + names[names.count - 1]
        }
    }
}

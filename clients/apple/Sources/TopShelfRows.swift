#if os(tvOS)
import CryptoKit
import Foundation

/// The rows the home screen shows while Cinema is highlighted.
struct TopShelfRow: Equatable {
    struct Title: Equatable {
        let id: Int
        let name: String
        let progress: Double
        let plays: Bool
        let artwork: String
    }
    let name: String
    let titles: [Title]
}

/// Home as the server sends it, reduced to what a Top Shelf tile shows.
struct TopShelfHome: Decodable {
    struct Watch: Decodable { var positionMs: Int?; var durationMs: Int?; var watched: Bool? }
    struct Title: Decodable {
        let id: Int
        let kind: String
        let title: String
        var showTitle: String?
        var seasonNumber: Int?
        var episodeNumber: Int?
        var year: Int?
        var runtimeMs: Int?
        var poster: String?
        var backdrop: String?
        var watch: Watch?
        var offloaded: Bool?
    }
    var continueWatching: [Title]?
    var nextUp: [Title]?
    var recentlyAdded: [Title]?

    static func decode(_ data: Data) throws -> TopShelfHome {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(TopShelfHome.self, from: data)
    }

    /// Far enough to browse from the sofa; the rest is one press away in the app.
    static let titlesPerRow = 10

    /// What the viewer is partway through first. A title appears once, in the
    /// first row that has it. A title without artwork would be a blank tile.
    func rows() -> [TopShelfRow] {
        var seen = Set<Int>()
        return [("Continue Watching", continueWatching), ("Next Up", nextUp), ("Recently Added", recentlyAdded)]
            .compactMap { name, titles in
                var shown: [TopShelfRow.Title] = []
                for tile in (titles ?? []).compactMap(Self.tile) where shown.count < Self.titlesPerRow {
                    if seen.insert(tile.id).inserted { shown.append(tile) }
                }
                return shown.isEmpty ? nil : TopShelfRow(name: name, titles: shown)
            }
    }

    private static let playable: Set<String> = ["movie", "episode", "video", "show", "season"]

    private static func tile(_ title: Title) -> TopShelfRow.Title? {
        guard let artwork = [title.backdrop, title.poster].compactMap({ $0 }).first(where: { !$0.isEmpty }) else { return nil }
        let duration = title.watch?.durationMs.flatMap { $0 > 0 ? $0 : nil } ?? title.runtimeMs ?? 0
        let position = title.watch?.watched == true ? 0 : title.watch?.positionMs ?? 0
        let underway = position > 0 && duration > position
        var parts = [title.title]
        if let show = title.showTitle, !show.isEmpty {
            parts = [show]
            if let season = title.seasonNumber, let episode = title.episodeNumber { parts.append("S\(season) E\(episode)") }
            else { parts.append(title.title) }
        }
        if underway { parts.append("\(max(1, (duration - position) / 60_000)) min left") }
        return TopShelfRow.Title(
            id: title.id, name: parts.joined(separator: " · "),
            progress: underway ? Double(position) / Double(duration) : 0,
            plays: playable.contains(title.kind) && title.offloaded != true,
            artwork: artwork
        )
    }
}

/// Reads Home and its pictures for the extension. The last good answer stays
/// on disk, so a sleeping server leaves the rows up instead of blanking them.
struct TopShelfLoader {
    struct Shelf {
        let account: String
        let rows: [TopShelfRow]
        /// Artwork path to the file holding it.
        let pictures: [String: URL]
    }

    let folder: URL
    let access: () -> TopShelfAccess?
    let fetch: (URLRequest) async throws -> (Data, Int)

    /// The largest the server makes short of an original, which can be
    /// several megabytes for each of up to thirty tiles.
    private static let pictureSize = "w780"
    private static let unusedPictureLifetime: TimeInterval = 24 * 60 * 60

    func load() async -> Shelf? {
        guard let access = access() else { return nil }
        let mine = folder.appendingPathComponent(access.account, isDirectory: true)
        try? FileManager.default.createDirectory(at: mine, withIntermediateDirectories: true)
        let saved = mine.appendingPathComponent("home.json")

        var fresh: Data?
        if let url = URL(string: access.origin + "/api/v1/hubs"),
           let (data, status) = try? await fetch(request(url, access: access)) {
            if status == 401 || status == 403 {
                // Signed out elsewhere: nothing of this viewer's may stay up.
                try? FileManager.default.removeItem(at: mine)
                return nil
            }
            if status == 200, (try? TopShelfHome.decode(data)) != nil { fresh = data }
        }
        guard let data = fresh ?? (try? Data(contentsOf: saved)),
              let rows = try? TopShelfHome.decode(data).rows() else { return nil }

        let wanted = Set(rows.flatMap { $0.titles.map(\.artwork) })
        let pictures = await pictures(wanted, in: mine, access: access, online: fresh != nil)

        // The app may have signed out while this was loading, after it had
        // already cleared the folder.
        guard self.access()?.account == access.account else {
            try? FileManager.default.removeItem(at: mine)
            return nil
        }
        if let fresh { try? fresh.write(to: saved, options: .atomic) }
        prune(mine, keeping: Set(pictures.values.map(\.lastPathComponent) + [saved.lastPathComponent]))
        let shown = rows.compactMap { row -> TopShelfRow? in
            let titles = row.titles.filter { pictures[$0.artwork] != nil }
            return titles.isEmpty ? nil : TopShelfRow(name: row.name, titles: titles)
        }
        return shown.isEmpty ? nil : Shelf(account: access.account, rows: shown, pictures: pictures)
    }

    private func request(_ url: URL, access: TopShelfAccess) -> URLRequest {
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 5)
        request.setValue("Bearer \(access.token)", forHTTPHeaderField: "Authorization")
        return request
    }

    private func pictures(_ paths: Set<String>, in folder: URL, access: TopShelfAccess, online: Bool) async -> [String: URL] {
        await withTaskGroup(of: (String, URL)?.self) { group in
            for path in paths {
                group.addTask {
                    let name = SHA256.hash(data: Data(path.utf8)).prefix(12).map { String(format: "%02x", $0) }.joined()
                    let file = folder.appendingPathComponent(name + ".img")
                    if FileManager.default.fileExists(atPath: file.path) { return (path, file) }
                    // Only the server's own artwork route ever gets the bearer.
                    guard online, path.hasPrefix("/api/v1/images/"),
                          var parts = URLComponents(string: access.origin + path) else { return nil }
                    parts.queryItems = (parts.queryItems ?? []) + [URLQueryItem(name: "size", value: Self.pictureSize)]
                    guard let url = parts.url,
                          let (data, status) = try? await fetch(request(url, access: access)),
                          status == 200, !data.isEmpty,
                          (try? data.write(to: file, options: .atomic)) != nil else { return nil }
                    return (path, file)
                }
            }
            return await group.reduce(into: [:]) { found, next in
                if let next { found[next.0] = next.1 }
            }
        }
    }

    /// The home screen may still be drawing the previous rows, so a picture
    /// goes only once it has been out of use for a day.
    private func prune(_ folder: URL, keeping used: Set<String>) {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: [.contentModificationDateKey])) ?? []
        for file in files {
            if used.contains(file.lastPathComponent) {
                try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: file.path)
            } else if let changed = try? file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate,
                      changed < Date().addingTimeInterval(-Self.unusedPictureLifetime) {
                try? FileManager.default.removeItem(at: file)
            }
        }
    }
}
#endif

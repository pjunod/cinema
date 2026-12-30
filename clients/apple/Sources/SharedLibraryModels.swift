import Foundation

struct SharedLibraryIdentity: Codable, Hashable, Identifiable {
    let importId: String
    let serverId: String
    let catalogueEpoch: String
    let libraryId: String
    var id: String { [importId, serverId, catalogueEpoch, libraryId].joined(separator: "|") }
    var sourceId: String { [importId, serverId, catalogueEpoch].joined(separator: "|") }
    func reference(_ item: String) -> SharedPlaybackReference {
        SharedPlaybackReference(importId: importId, serverId: serverId, catalogueEpoch: catalogueEpoch,
                                libraryId: libraryId, itemId: item)
    }
    func validate() throws { try reference("0").validate() }
    func contains(_ reference: SharedPlaybackReference) -> Bool { self.reference(reference.itemId) == reference }
}

struct SharedLibraryAssignment: Decodable, Identifiable {
    let importId: String
    let serverId: String
    let catalogueEpoch: String
    let libraryId: String
    let sourceName: String
    let availability: String
    var identity: SharedLibraryIdentity { .init(importId: importId, serverId: serverId, catalogueEpoch: catalogueEpoch, libraryId: libraryId) }
    var id: String { identity.id }
}
/// A shared Plex server whose viewer must first link a Plex account it is
/// shared with (T4c): its rows say `account_link_required`, nothing of it is
/// read, and the viewer is told where to link.
enum SharedPlexAccountLink {
    static let availability = "account_link_required"
    static let message = "To watch from this Plex server, link a Plex account it is shared with under Settings → Account in the Cinema web app."
    /// The assignments a Source group may read, and whether any of them
    /// waits for a link.
    static func split(_ assignments: [SharedLibraryAssignment]) -> (readable: [SharedLibraryAssignment], linkRequired: Bool) {
        let readable = assignments.filter { $0.availability != availability }
        return (readable, readable.count != assignments.count)
    }
}
struct SharedLibraryMetadata: Decodable {
    let libraryId: String
    let name: String
    let kind: String
    let anime: Bool
}
struct SharedLibraryRow: Identifiable, Hashable {
    let identity: SharedLibraryIdentity
    let name: String
    let sourceName: String
    let kind: String
    var id: String { identity.id }
}
/// `sort` of the viewer list routes. The server's default is `title`; an older
/// Source silently keeps title order, so offer only what `offeredSorts` names.
enum SharedLibrarySort: String, Codable, Hashable, CaseIterable {
    case title, added, year, resolution
}
/// `show` of the viewer list routes; the server's default is `all`. It filters
/// root lists only. `watched` and `inprogress` are built from this server's own
/// history: newest first, one page (a cursor is refused) and no counters.
enum SharedLibraryShow: String, Codable, Hashable, CaseIterable {
    case all, unwatched, inprogress, watched
}
/// What one list reply answered. A cursor belongs to exactly this: the server
/// does not bind `show` into it, so the client has to.
struct SharedLibraryQuery: Hashable {
    let library: SharedLibraryIdentity
    let parent: SharedPlaybackReference?
    let q: String
    let sort: SharedLibrarySort?
    let show: SharedLibraryShow?
}
/// This viewer's history on a list row (not the detail `watch`, which also has
/// a sequence). Sent only for a movie or episode with history, in library,
/// children and watched / in-progress lists.
struct SharedLibraryItemWatch: Decodable, Hashable {
    let positionMs: Int64
    let durationMs: Int64?
    let watched: Bool
}
/// Cached public facts, sent only on the detail item and only when the Source
/// has them to send.
struct SharedLibraryItemPresentation: Decodable {
    let runtimeMs: Int64?
    let airDate: String?
    let tmdbId: String?
    let imdbId: String?
    let ratings: [Rating]
}
struct SharedLibraryItem: Decodable, Identifiable {
    let source: String
    let reference: SharedPlaybackReference
    let parent: SharedPlaybackReference?
    let title: String
    let kind: String
    let year: Int?
    let overview: String?
    let genres: [String]
    let seasonNumber: Int?
    let episodeNumber: Int?
    /// An episode's series, on Continue Watching and item detail only; absent
    /// when that server cannot say.
    let showTitle: String?
    let art: [SharedArtworkDescriptor]?
    let posterUrl: String?
    let backdropUrl: String?
    /// Sent with every item by current servers; absent from older ones.
    let sortTitle: String?
    /// Best stored file height. Only on a movie or episode in a library's root
    /// pages, from a Source that supports browse v2; not on children, detail,
    /// continue-watching or watched / in-progress rows.
    let resolution: Int?
    let watch: SharedLibraryItemWatch?
    let presentation: SharedLibraryItemPresentation?
    private(set) var artworkSubject: SharedArtworkSubject?
    private enum CodingKeys: String, CodingKey { case source, reference, parent, title, kind, year, overview, genres, seasonNumber, episodeNumber, showTitle, art, posterUrl, backdropUrl, sortTitle, resolution, watch, presentation }
    mutating func bindArtwork(_ subject: SharedArtworkSubject) throws {
        guard subject.reference == reference, subject.descriptors == (art ?? []) else { throw APIError.badURL }
        artworkSubject = subject
    }
    var id: String { [reference.importId, reference.serverId, reference.catalogueEpoch, reference.libraryId, reference.itemId].joined(separator: "|") }
    /// The server calls a series "show".
    var hasChildren: Bool { ["show", "series", "season", "album", "artist", "collection"].contains(kind) }
    func validate(in library: SharedLibraryIdentity) throws {
        try reference.validate()
        guard source == "shared", library.contains(reference), title.utf8.count <= 512, genres.count <= 64,
              (sortTitle?.utf8.count ?? 0) <= 512, resolution.map({ (1...65535).contains($0) }) ?? true,
              (presentation?.ratings.count ?? 0) <= 4 else { throw APIError.badURL }
        if let watch {
            guard (0...9_007_199_254_740_991).contains(watch.positionMs),
                  watch.durationMs.map({ (0...9_007_199_254_740_991).contains($0) }) ?? true else { throw APIError.badURL }
        }
        if let parent { try parent.validate(); guard library.contains(parent) else { throw APIError.badURL } }
        try SharedArtworkDescriptor.validate(art, poster: posterUrl, backdrop: backdropUrl, reference: reference)
    }
}
struct SharedLibraryPage: Decodable {
    var items: [SharedLibraryItem]
    let nextCursor: String?
    /// The three Source counters are absent only from a watched / in-progress list.
    let catalogueRevision: Int64?
    let scopeGeneration: Int64?
    let catalogueGeneration: Int64?
    /// Matching titles in the whole list. Only on the first page of a root list
    /// with `show` all, from a Source that supports browse v2.
    let total: Int?
    /// Orders on offer, on the first page of a root list: all four with a
    /// browse v2 Source, `title` otherwise, empty for watched / in-progress.
    /// Absent on later pages, children and from older servers.
    let sorts: [String]?
    /// Set by the client from the request it sent; never on the wire.
    private(set) var query: SharedLibraryQuery?
    private enum CodingKeys: String, CodingKey { case items, nextCursor, catalogueRevision, scopeGeneration, catalogueGeneration, total, sorts }
    /// `sorts` without any order a newer server names and this build does not.
    var offeredSorts: [SharedLibrarySort]? { sorts.map { $0.compactMap(SharedLibrarySort.init(rawValue:)) } }
    mutating func bind(_ query: SharedLibraryQuery) throws {
        // Only the history lists may omit the Source counters.
        let history = query.parent == nil && (query.show == .watched || query.show == .inprogress)
        guard history || catalogueRevision != nil else { throw APIError.badURL }
        self.query = query
    }
    func validate(in library: SharedLibraryIdentity) throws {
        let counters = [catalogueRevision, scopeGeneration, catalogueGeneration]
        let present = counters.compactMap { $0 }
        guard items.count <= 200, (nextCursor?.utf8.count ?? 0) <= 4096,
              present.count == counters.count || (present.isEmpty && nextCursor == nil),
              present.allSatisfy({ $0 >= 0 }), (total ?? 0) >= 0, (sorts?.count ?? 0) <= 16 else { throw APIError.badURL }
        try items.forEach { try $0.validate(in: library) }
    }
}
/// The Source's Dolby Vision record, for labels only. No client routes a shared
/// file from it: the Source plans every shared decision itself.
struct SharedLibraryDolbyVision: Decodable, Hashable {
    let profile: Int?
    let level: Int?
    let blCompatId: Int?
    let elPresent: Bool?
    let rpuPresent: Bool?
}
/// `kind` is `intro`, `recap`, `credits` or `preview`.
struct SharedLibrarySkipRegion: Decodable, Hashable {
    let kind: String
    let startMs: Int
    let endMs: Int
}
/// One file of the detail reply. The facts after `height` are the server's
/// closed list; all optional here so a reply without them still decodes. It
/// sends no filename, object-audio, Dolby Vision wording or EL kind, track
/// defaults or availability.
struct SharedLibraryFile: Decodable, Identifiable {
    let fileBase: String?
    let fileId: String
    let revision: String
    let reference: SharedPlaybackFileReference
    let size: String
    let durationMs: Int?
    let container: String?
    let videoCodec: String?
    let width: Int?
    let height: Int?
    let videoCodecTag: String?
    let videoProfile: String?
    let fieldOrder: String?
    let bitDepth: Int?
    /// `dolby_vision`, `hdr10` or `hlg`; `hdrFormat` is the display label.
    let hdr: String?
    let hdrFormat: String?
    let bitrate: Int?
    let maxCll: Int?
    let maxFall: Int?
    let masteringMaxLuminance: Int?
    let luminanceSource: String?
    let dolbyVision: SharedLibraryDolbyVision?
    let audioOffsetMs: Int?
    let probed: Bool?
    let audioStreams: [AudioTrack]?
    let subtitleStreams: [SubtitleStream]?
    let chapters: [BookChapter]?
    /// The current server always sends this empty.
    let skipRegions: [SharedLibrarySkipRegion]?
    var id: String { fileId + "|" + revision }
}
struct SharedLibraryWatch: Decodable {
    let positionMs: Int64
    let durationMs: Int64?
    let watched: Bool
    let sequence: Int64
    let updatedAtMs: Int64
}
struct SharedLibraryDetail: Decodable {
    var item: SharedLibraryItem
    let files: [SharedLibraryFile]
    let watch: SharedLibraryWatch?
    let deliveryStatus: String
    let lifecycleGeneration: Int64?
    func validate(expected: SharedPlaybackReference) throws {
        let library = SharedLibraryIdentity(importId: expected.importId, serverId: expected.serverId,
                                           catalogueEpoch: expected.catalogueEpoch, libraryId: expected.libraryId)
        try item.validate(in: library)
        guard item.reference == expected, files.count <= 64, Set(files.map(\.fileId)).count == files.count else { throw APIError.badURL }
        for file in files {
            guard PlaybackFileContext.canonicalID(file.fileId), PlaybackFileContext.canonicalID(file.size),
                  PlaybackFileContext.matches(file.revision, "^[0-9a-f]{64}$"),
                  file.reference.item == expected, file.reference.fileId == file.fileId,
                  file.reference.revision == file.revision,
                  (file.audioStreams?.count ?? 0) <= 64, (file.subtitleStreams?.count ?? 0) <= 128,
                  (file.chapters?.count ?? 0) <= 1024, (file.skipRegions?.count ?? 0) <= 32 else { throw APIError.badURL }
        }
        if let watch {
            guard watch.positionMs >= 0, watch.sequence >= 0, watch.updatedAtMs >= 0,
                  watch.durationMs == nil || watch.durationMs! >= 0 else { throw APIError.badURL }
        }
    }
}

/// Readiness never changes this editor or decides whether its Save is available.
struct SharedSharingDraft {
    private(set) var enabled = false
    private(set) var revision = 0
    mutating func choose(_ value: Bool) { enabled = value; revision += 1 }
    mutating func received(_ value: Bool, requestedAt: Int) {
        if revision == requestedAt { enabled = value }
    }
}

struct SharedBrowseAccumulator {
    private(set) var items: [SharedLibraryItem] = []
    private(set) var nextCursor: String?
    private var seen: Set<String> = []
    /// From the first page; later pages do not repeat them.
    private(set) var total: Int?
    private(set) var offeredSorts: [SharedLibrarySort]?
    private var query: SharedLibraryQuery?
    private var started = false
    /// A different search, order, filter or list needs a new accumulator.
    mutating func append(_ page: SharedLibraryPage, requestedCursor: String?, library: SharedLibraryIdentity) throws {
        try page.validate(in: library)
        guard requestedCursor == nextCursor, !started || page.query == query,
              page.nextCursor == nil || page.nextCursor != requestedCursor else { throw APIError.badURL }
        for item in page.items where seen.insert(item.id).inserted { items.append(item) }
        nextCursor = page.nextCursor
        if !started { total = page.total; offeredSorts = page.offeredSorts }
        query = page.query; started = true
    }
}


struct SharedContinueGroup: Decodable, Identifiable {
    let importId: String
    let serverId: String
    let catalogueEpoch: String
    let sourceName: String
    let count: Int
    var id: String { [importId, serverId, catalogueEpoch].joined(separator: "|") }
    func validate() throws {
        try SharedLibraryIdentity(importId: importId, serverId: serverId, catalogueEpoch: catalogueEpoch, libraryId: "0").validate()
        guard (0...200).contains(count), sourceName.utf8.count <= 512 else { throw APIError.badURL }
    }
}
struct SharedContinueEntry: Decodable, Identifiable {
    var item: SharedLibraryItem
    let watch: SharedLibraryWatch
    var id: String { item.id }
}
struct SharedContinueItems: Decodable {
    let importId: String
    let serverId: String
    let catalogueEpoch: String
    let sourceName: String
    let count: Int
    let availability: String
    var items: [SharedContinueEntry]
    func validate(group: SharedContinueGroup, assigned: [SharedLibraryAssignment]) throws {
        guard [importId, serverId, catalogueEpoch].joined(separator: "|") == group.id,
              (0...200).contains(count), items.count <= count, Set(items.map(\.id)).count == items.count,
              ["online", "unavailable", "busy"].contains(availability), availability == "online" || items.isEmpty else { throw APIError.badURL }
        for entry in items {
            guard let assignment = assigned.first(where: { $0.identity.contains(entry.item.reference) }) else { throw APIError.badURL }
            try entry.item.validate(in: assignment.identity)
            let watch = entry.watch
            guard !watch.watched, (0...9_007_199_254_740_991).contains(watch.positionMs),
                  (0...9_007_199_254_740_991).contains(watch.sequence), watch.updatedAtMs >= 0,
                  watch.durationMs.map({ (0...9_007_199_254_740_991).contains($0) }) ?? true else { throw APIError.badURL }
        }
    }
}

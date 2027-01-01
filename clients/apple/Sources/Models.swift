import CryptoKit
import CoreGraphics
import Foundation

/// Wire models — a subset of plurx's native `/api/v1` JSON (see crates/plurxd
/// http/dto.rs). Decoded with `.convertFromSnakeCase`, so `position_ms` →
/// `positionMs`, etc. Optional scalars decode to nil when absent; array fields
/// are optional and coalesced with `?? []` at use sites, so a server that omits
/// or adds a field still decodes.

struct ServerInfo: Codable {
    var setupRequired: Bool?
    var name: String?
    var version: String?
    var build: String?
    /// The cluster id: every committed voter answers with the same one.
    var instanceId: String?
    var nodeId: String?
    /// The server's switch for showing individual nodes. Absent on older
    /// servers, which reads as off.
    var presentNodes: Bool?
    var playbackDisplayAwareAuto: Bool?
    var playbackAutoAbr: Bool?
    var displayAwareAutoProtocol: String?
}

/// `GET /api/v1/server/node` (signed in): which machine this client is
/// talking to. `displayName` is the server's own label for itself — a chosen
/// name, else the hostname — so the client never re-derives it.
struct ServerNode: Codable {
    var hostname: String?
    var displayName: String?
}

/// The Settings "Server" value: the server's label, with the answering node's
/// hostname added when the label is a name an operator chose — so every node of
/// a custom-named cluster still says which machine this client is talking to.
func serverSettingsLabel(name: String?, hostname: String?) -> String? {
    guard let name, !name.isEmpty else { return hostname }
    guard let hostname, !hostname.isEmpty, hostname.caseInsensitiveCompare(name) != .orderedSame else { return name }
    return "\(name) · \(hostname)"
}

struct User: Codable {
    let id: Int
    let username: String
    var isAdmin: Bool?
}

/// `GET /api/v1/features`: which optional areas an administrator has switched
/// on, readable by any signed-in user (the switches themselves live behind the
/// admin-only `/settings`). The client only uses it to decide which top-level
/// navigation entries to show. A key an older server does not send decodes as
/// `true`, so a server that predates a switch never hides anything.
struct ServerFeatures: Codable, Equatable {
    var liveTv: Bool
    var recordings: Bool
    var sharedLibraries: Bool
    var libraryChannels: Bool

    static let all = ServerFeatures(liveTv: true, recordings: true, sharedLibraries: true, libraryChannels: true)

    init(liveTv: Bool, recordings: Bool, sharedLibraries: Bool, libraryChannels: Bool) {
        self.liveTv = liveTv
        self.recordings = recordings
        self.sharedLibraries = sharedLibraries
        self.libraryChannels = libraryChannels
    }

    // Decoded with `.convertFromSnakeCase`: `live_tv` → `liveTv`, etc.
    private enum CodingKeys: String, CodingKey { case liveTv, recordings, sharedLibraries, libraryChannels }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        liveTv = try values.decodeIfPresent(Bool.self, forKey: .liveTv) ?? true
        recordings = try values.decodeIfPresent(Bool.self, forKey: .recordings) ?? true
        sharedLibraries = try values.decodeIfPresent(Bool.self, forKey: .sharedLibraries) ?? true
        libraryChannels = try values.decodeIfPresent(Bool.self, forKey: .libraryChannels) ?? true
    }
}

struct LoginResponse: Codable {
    let token: String
    let user: User
}

struct Library: Codable, Identifiable, Hashable {
    let id: Int
    let name: String
    let kind: String
    var anime: Bool?
}

struct Watch: Codable, Hashable {
    var updatedAt: Int? = nil
    var positionMs: Int?
    var durationMs: Int?
    var watched: Bool?
}

struct WatchRollup: Codable, Hashable {
    var leaves: Int
    var watched: Int
    /// How many of the leaves Curator offloaded (files removed to free disk).
    /// Absent from servers that predate Offload.
    var offloaded: Int? = nil
}

/// Which titles a library page lists. The server's default, `disk`, is what
/// plays now; `offloaded` and `everything` bring back the titles whose files
/// Curator removed to free disk.
enum LibraryPresence: String, CaseIterable, Identifiable {
    case disk
    case offloaded
    case everything

    var id: String { rawValue }
    var label: String {
        switch self {
        case .disk: return "On disk"
        case .offloaded: return "Offloaded"
        case .everything: return "Everything"
        }
    }
}

/// What the server answers to Get it back and to the status read.
struct OffloadAnswer: Codable, Equatable {
    var matched: Bool
    var state: String
    var message: String
}

struct Item: Codable, Identifiable, Hashable {
    var parentId: Int? = nil
    let id: Int
    var libraryId: Int?
    let kind: String
    let title: String
    var sortTitle: String? = nil
    var year: Int?
    var overview: String?
    var poster: String?
    var backdrop: String?
    /// The title's own artwork logo, on a movie or show's detail response.
    var logo: String? = nil
    var seasonNumber: Int?
    var episodeNumber: Int?
    var showTitle: String?
    var runtimeMs: Int?
    var airDate: String?
    var recordedAt: String?
    var tags: [String]?
    var author: String? = nil
    var bookWorkId: String? = nil
    var bookEditionId: String? = nil
    var bookMetadataSource: String? = nil
    var resolution: Int?
    var media: ItemMedia?
    var childCount: Int?
    var addedAt: Int?
    var updatedAt: Int?
    var watch: Watch?
    var rollup: WatchRollup?
    /// Curator removed this title's files to free disk; the item, its
    /// metadata and its watch history stay. For a show or season, true only
    /// when every leaf is (`rollup.offloaded` counts a partial offload).
    var offloaded: Bool? = nil
    /// Set on a title from another server, and only by `SharedItems`. Not part
    /// of the JSON: a decoded title is always a local one.
    var shared: SharedItemLink? = nil

    /// Every stored property but `shared`. Add a new field here, or it is
    /// neither decoded nor encoded (`SharedItemsTests` fails if one is missing).
    enum CodingKeys: String, CodingKey, CaseIterable {
        case parentId, id, libraryId, kind, title, sortTitle, year, overview, poster, backdrop, logo
        case seasonNumber, episodeNumber, showTitle, runtimeMs, airDate, recordedAt, tags, author, bookWorkId
        case bookEditionId, bookMetadataSource, resolution, media, childCount, addedAt, updatedAt, watch
        case rollup, offloaded
    }

    var isOffloaded: Bool { offloaded == true }
    var hasOffloadedLeaves: Bool { isOffloaded || (rollup?.offloaded ?? 0) > 0 }

    var isMovieOrEpisode: Bool { kind == "movie" || kind == "episode" }
    var isPlayable: Bool { isMovieOrEpisode || kind == "video" || kind == "audiobook" }
    var isBook: Bool { kind == "book" }
    var isAudiobook: Bool { kind == "audiobook" }
}

/// A list-safe summary of the best file behind an item. Season detail uses
/// this block for episode cards so the client does not fan out into one detail
/// request per episode just to learn resolution and dynamic range.
struct ItemMedia: Codable, Hashable {
    var files: Int?
    var bytes: Int?
    var video: String?
    var height: Int?
    var hdr: String?
    var hdrFormat: String?
    var audio: String?
    var container: String?
}

struct Hubs: Codable {
    var continueWatching: [Item]?
    var nextUp: [Item]?
    var recentlyAdded: [Item]?
}

struct Page: Codable {
    var items: [Item]?
    var total: Int?
    var offset: Int?
    var limit: Int?
}

struct SearchResponse: Codable {
    var results: [Item]?
}

struct ComingSoonEntry: Codable, Identifiable, Hashable {
    var id: String { "\(date):\(kind):\(title):\(detail)" }
    let date: String
    let kind: String
    let title: String
    let detail: String
    let hasFile: Bool
    var poster: String?
    var itemId: Int?
}

struct ComingSoonResponse: Codable {
    var configured: Bool
    var entries: [ComingSoonEntry]
}

struct MutationResponse: Codable {
    var ok: Bool
    var updated: Int?
}

enum LibrarySort: String, CaseIterable, Identifiable {
    case title
    case added
    case year
    case resolution
    case recorded

    var id: String { rawValue }
    var label: String {
        switch self {
        case .title: return "Title (A–Z)"
        case .added: return "Recently added"
        case .year: return "Year"
        case .resolution: return "Resolution"
        case .recorded: return "Date recorded"
        }
    }
    var icon: String {
        switch self {
        case .title: return "textformat.abc"
        case .added: return "clock"
        case .year: return "calendar"
        case .resolution: return "4k.tv"
        case .recorded: return "camera"
        }
    }
}

enum WatchFilter: String, CaseIterable, Identifiable {
    case all
    case unwatched
    case inProgress
    case watched

    var id: String { rawValue }
    var label: String {
        switch self {
        case .all: return "Everything"
        case .unwatched: return "Unwatched"
        case .inProgress: return "In progress"
        case .watched: return "Watched"
        }
    }
}

/// Where one row of a library grid sits in the watch cycle. Leaves answer from
/// their own `watch` row; containers have none — the state lives on their
/// episodes, which are not in a library page at all — so they answer from the
/// `rollup` the server now attaches to them (`AppModel.watchState`).
enum WatchState: Equatable {
    case unwatched
    case inProgress
    case watched
}

enum LibraryGrouping: String, CaseIterable, Identifiable {
    case category
    case share

    var id: String { rawValue }
    var label: String { self == .category ? "Category" : "Library" }
}

/// Native themes shared with the Android viewer. Web-only catalogue themes can
/// be added here once their tokens and platform treatment have an Apple port.
enum ViewerLayout: String, CaseIterable, Identifiable {
    case standard, meridian, marquee, encore
    var id: String { rawValue }
    /// Marquee and Encore share one shell, one set of colours on accent and one
    /// television type floor. This is the only place that says so; ask for a
    /// layout by name only where the two differ.
    var isMarqueeFamily: Bool { self == .marquee || self == .encore }
    var label: String {
        switch self {
        case .standard: return "Standard"
        case .meridian: return "Meridian"
        case .marquee: return "Marquee"
        case .encore: return "Encore"
        }
    }
}

enum ViewerTheme: String, CaseIterable, Identifiable {
    case classic
    case terminal
    case noirr
    case meridian
    case marquee

    var id: String { rawValue }
    var label: String {
        switch self {
        case .classic: return "Classic"
        case .terminal: return "Terminal"
        case .noirr: return "noirr"
        case .meridian: return "Meridian"
        case .marquee: return "Marquee"
        }
    }
}

enum ViewerAppearance: String, CaseIterable, Identifiable {
    case system
    case light
    case dark

    var id: String { rawValue }
    var label: String {
        switch self {
        case .system: return "Auto (system)"
        case .light: return "Light"
        case .dark: return "Dark"
        }
    }
}

/// When a title's text subtitles are made switchable, which is really a choice
/// about who pays for a subtitle menu nobody may open.
///
/// - `.instant` — the v0.2 behaviour. A file carrying any native text track
///   opens through a copy-HLS session, so every track already exists as a
///   rendition and turning subtitles on, changing language, or turning them off
///   is an AVPlayer media selection on the item that is already playing. The
///   cost is a server session and a segmenter on every play, even for the
///   majority that never touch the menu.
/// - `.onDemand` — the default (Paul, 2026-08-02). Direct-play the raw file,
///   and rebuild it as a copy session at the same position the first time a
///   subtitle is chosen. The cost is one restart, and only for viewers who
///   actually use subtitles.
///
/// Recorded as a deliberate tradeoff in docs/clients/APPLE-CLIENT-PARITY.md §2.
enum SubtitleReadiness: String, CaseIterable, Identifiable {
    case instant
    case onDemand

    var id: String { rawValue }
    var label: String {
        switch self {
        case .instant: return "Instant"
        case .onDemand: return "After a short pause"
        }
    }
}

/// The viewer's standing quality choice, the same vocabulary and storage
/// values as the Android client's `PlaybackQuality`. It is the starting value
/// of the player's quality menu, not a replacement for it: a rung picked
/// mid-film still wins for that playback.
///
/// - `.auto` — the server chooses the verdict and the rung. The `/decision`
///   request is byte-for-byte what it was before this preference existed.
/// - `.original` — never re-encode video (`force=original`): direct play when
///   the device can take the file, otherwise a copy-video remux.
/// - a rung — ask for a transcode (`force=transcode`) and open the session at
///   the tallest advertised rung that does not exceed the choice, so a 1080p
///   title under "4K" plays at 1080p rather than being upscaled.
enum PlaybackQuality: String, CaseIterable, Identifiable {
    case auto
    case original
    case p2160 = "2160"
    case p1440 = "1440"
    case p1080 = "1080"
    case p720 = "720"
    case p480 = "480"
    case p360 = "360"
    case p240 = "240"
    case p144 = "144"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .auto: return "Auto"
        case .original: return "Original"
        case .p2160: return "4K · 2160p"
        case .p1440: return "1440p"
        case .p1080: return "1080p"
        case .p720: return "720p"
        case .p480: return "480p"
        case .p360: return "360p"
        case .p240: return "240p"
        case .p144: return "144p"
        }
    }

    /// The transcode rung this preference names, or nil for Auto/Original.
    var rungHeight: Int? { Int(rawValue) }

    /// The `force` value for `/decision`, or nil when the request should stay
    /// exactly as it was. The server parses anything outside
    /// `auto|original|transcode` as Auto, so a bare height would silently do
    /// nothing for a direct or remux verdict: a rung is a request to
    /// *transcode*, and how tall is the session create's business.
    var decisionForce: String? {
        switch self {
        case .auto: return nil
        case .original: return "original"
        default: return "transcode"
        }
    }

    var decisionQueryItems: [URLQueryItem] {
        guard let decisionForce else { return [] }
        return [URLQueryItem(name: "force", value: decisionForce)]
    }
}

/// The viewer's stated peak luminance for this device's display, with the
/// Android client's storage values and wording. Apple has no display report
/// to derive a number from (EDR headroom is a ratio, not nits), so `.auto`
/// means the peak is unknown and the server serves the unmapped master grade.
/// The choices are the server's display targets; a value it lacks would be
/// rounded down. A chosen value is sent as `display.max_nits` with `peak_source: "viewer"`.
enum HDRDisplayPeak: String, CaseIterable, Identifiable {
    case auto
    case nits400 = "400"
    case nits500 = "500"
    case nits600 = "600"
    case nits800 = "800"
    case nits1000 = "1000"
    case nits1400 = "1400"
    case nits1600 = "1600"
    case nits2000 = "2000"
    case nits2500 = "2500"
    case nits3000 = "3000"
    case nits4000 = "4000"
    case nits5000 = "5000"

    var id: String { rawValue }
    var storageValue: String { rawValue }
    var label: String {
        switch self {
        case .auto: return "Auto (unknown)"
        default: return "\(rawValue) nits"
        }
    }
    /// The peak to send, or nil when the viewer has not chosen one.
    var nits: Int? { Int(rawValue) }

    /// Missing or unreadable storage reads as Auto, like `playbackQuality`.
    static func fromStorage(_ value: String?) -> HDRDisplayPeak {
        value.flatMap(HDRDisplayPeak.init(rawValue:)) ?? .auto
    }
}

enum PosterSize: String, CaseIterable, Identifiable {
    case small = "s"
    case medium = "m"
    case large = "l"
    case extraLarge = "xl"

    var id: String { rawValue }
    var label: String {
        switch self {
        case .small: return "Small"
        case .medium: return "Medium"
        case .large: return "Large"
        case .extraLarge: return "Extra large"
        }
    }

    var posterWidth: CGFloat {
        #if os(tvOS)
        switch self {
        case .small: return 180
        case .medium: return 220
        case .large: return 260
        case .extraLarge: return 300
        }
        #else
        switch self {
        case .small: return 120
        case .medium: return 150
        case .large: return 186
        case .extraLarge: return 226
        }
        #endif
    }

    var landscapeWidth: CGFloat { posterWidth * 1.8 }
}

/// One browse destination. In category mode this merges several shares (and,
/// once Phase 4 lands, their replicated cluster storage) into one Movies or TV
/// grid while retaining each item's library provenance.
/// `GET /api/v1/home/previews`.
struct HomePreviews: Decodable {
    struct Preview: Decodable {
        let library: Library
        var items: [Item] = []
        var total = 0
    }
    var libraries: [Preview] = []
}

struct LibraryCollection: Identifiable, Hashable {
    let id: String
    let title: String
    let kind: String
    let libraries: [Library]

    var supportsRecordedSort: Bool { kind == "home" }
}

struct MediaFile: Codable, Identifiable {
    let id: Int
    var filename: String? = nil
    var size: Int? = nil
    var durationMs: Int? = nil
    var container: String? = nil
    var vodIndexStatus: String? = nil
    var vodIndexRefusal: String? = nil

    var preparationSummary: String {
        switch vodIndexStatus {
        case "indexed": return "VOD HLS ready · seekable timeline analyzed"
        case "partial": return "VOD HLS ready for some delivery routes"
        case "pending": return "VOD analysis pending"
        case "refused": return "VOD analysis refused · live recovery may be available"
        case "unsupported": return "VOD analysis unsupported for this codec"
        default: return "Preparation status not reported"
        }
    }
    var videoCodec: String? = nil
    var videoProfile: String? = nil
    var width: Int? = nil
    var height: Int? = nil
    var bitDepth: Int? = nil
    /// Coarse source grade — `"dolby_vision" | "hdr10" | "hlg"` — and the rich
    /// display label ("Dolby Vision · Profile 7 (HDR10-compatible)"). Both have
    /// always been on `FileDto`; the detail screen now shows them.
    var hdr: String? = nil
    var hdrFormat: String? = nil
    /// The version's Dolby Vision facts as the one line the server words for
    /// every client ("Profile 7 · FEL · full enhancement layer · level 6 ·
    /// HDR10 base"). Shown as sent; never rebuilt here. Absent without DV.
    var dvFacts: String? = nil
    /// The Dolby Vision record the labelled facts are built from. `dvFacts` is
    /// kept for the version rows, which show the server's one-line wording as
    /// sent; the item window lays these out as separate labelled values.
    var dvProfile: Int? = nil
    var dvLevel: Int? = nil
    var dvBlCompatId: Int? = nil
    var dvElPresent: Bool? = nil
    /// `"fel" | "mel"` once the complete-title scan found it; absent before.
    var dvElKind: String? = nil
    var bitrate: Int? = nil
    var audioStreams: [AudioTrack]? = nil
    var subtitleStreams: [SubtitleStream]? = nil
    var subtitleSearchEnabled: Bool? = nil
    /// The server's cold-start track outcome for this file. Absent from servers
    /// that predate the shared track-facts contract, in which case the detail
    /// screen shows the tracks without marking a default or a language status.
    var playbackDefaults: PlaybackDefaults? = nil
    var partOffsetMs: Int? = nil
    var chapters: [BookChapter]? = nil
    var available: Bool? = true
    /// The server's format/action registry for this exact file. Optional for
    /// compatibility with servers that predate the registry.
    var reader: ReaderCapability? = nil
    /// Exact edition identity required by a native document reader when it
    /// saves a locator. Older servers omit it and never advertise PDF Read.
    var readerRevision: ReadingRevision? = nil

    var isEpub: Bool {
        container?.lowercased() == "epub"
            || filename?.lowercased().hasSuffix(".epub") == true
    }
}

enum ReaderAction: String, Codable, Equatable {
    case read
    case openIn = "open_in"
    case unavailable
}

struct ReaderSurfaceCapability: Codable, Equatable {
    let online: ReaderAction
    let offline: ReaderAction
}

struct ReaderCapability: Codable, Equatable {
    let format: String
    let web: ReaderSurfaceCapability
    let apple: ReaderSurfaceCapability
    let android: ReaderSurfaceCapability
    let television: ReaderSurfaceCapability
}

enum BookReaderPolicy {
    static func canRead(_ file: MediaFile, onTelevision: Bool) -> Bool {
        guard !onTelevision, file.available != false else { return false }
        // PDFKit can open the file locally even when an older server's
        // registry still describes this client as external-reader-only.
        // An edition revision is needed for synced progress, not for reading.
        if file.reader?.format == "pdf" || file.container?.lowercased() == "pdf"
            || file.filename?.lowercased().hasSuffix(".pdf") == true {
            return (file.readerRevision?.size ?? file.size ?? 0) > 0
        }
        if let reader = file.reader {
            return reader.apple.online == .read
        }
        return file.isEpub
    }

    static func canDownload(_ file: MediaFile, onTelevision: Bool) -> Bool {
        guard !onTelevision, file.available != false else { return false }
        if let reader = file.reader { return reader.apple.offline == .read }
        return file.isEpub
    }
}

/// One subtitle stream exactly as item detail reports it (`FileDto`'s
/// `subtitle_streams`, i.e. plurx-core's `SubtitleStream`).
///
/// Deliberately *not* `SubtitleTrack`: that one is `/decision`'s playable track
/// and carries the HLS-rendition and overlay classifications a decision made.
/// A detail screen has no session to ask about, so it renders the container's
/// own facts and nothing more.
struct SubtitleStream: Codable, Identifiable, Hashable {
    var id: Int { index }
    let index: Int
    let codec: String
    var language: String?
    var title: String?
    var `default`: Bool
    var forced: Bool
    /// The container's `hearing_impaired` disposition — SDH. Optional because a
    /// server (or the shared contract fixture) that predates the field omits
    /// it, and because absence is not the same claim as `false`.
    var hearingImpaired: Bool?
    var ai: Bool? = nil
    var trackId: String? = nil
}

/// How the configured preferred language relates to one file's tracks and to
/// the track policy actually selected — the five states of
/// `playback_defaults.*.preferred_language_status` (docs/CLIENTS.md §1).
///
/// `unknown` is not `missing`. An untagged track means the server cannot claim
/// the preferred language is absent, so neither may this client; an
/// unrecognized future state decodes here for the same reason.
enum PreferredLanguageStatus: String, Codable, Hashable {
    case selected
    case available
    case missing
    case unknown
    case noTracks = "no_tracks"

    init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = PreferredLanguageStatus(rawValue: raw) ?? .unknown
    }
}

struct PlaybackTrackDefault: Codable, Hashable {
    var selectedIndex: Int?
    var preferredLanguage: String?
    var preferredLanguageStatus: PreferredLanguageStatus?
}

struct PlaybackDefaults: Codable, Hashable {
    var audio: PlaybackTrackDefault?
    var subtitle: PlaybackTrackDefault?
}

/// A viewer's pre-play audio/subtitle choice, made on the detail screen and
/// spent on exactly one playback.
///
/// `nil` on a side means "no explicit choice" — the server's own policy default
/// stands, and `/decision` is asked exactly as it was before this type existed.
/// Nothing here is ever written to the server's Playback defaults: the choice
/// belongs to one playback (docs/CLIENTS.md §1).
struct PrePlaySelection: Equatable {
    var audioIndex: Int?
    /// `subtitleOff` is Off. The wire spells it `-1`, and so does this, because
    /// "the viewer said no subtitles" and "the viewer said nothing" are
    /// different requests and the server answers them differently.
    var subtitleIndex: Int?

    static let subtitleOff = -1
    static let none = PrePlaySelection()

    var isEmpty: Bool { audioIndex == nil && subtitleIndex == nil }

    var queryItems: [URLQueryItem] {
        var items: [URLQueryItem] = []
        if let audioIndex {
            items.append(URLQueryItem(name: "audio", value: String(audioIndex)))
        }
        if let subtitleIndex {
            items.append(URLQueryItem(name: "subtitle", value: String(subtitleIndex)))
        }
        return items
    }
}

struct BookChapter: Codable, Hashable {
    let index: Int
    let title: String
    let startMs: Int
    let endMs: Int
}

struct ReadingRevision: Codable, Hashable {
    let size: Int
    let mtime: Int
}

struct ReadingLocations: Codable, Hashable {
    var fragments: [String]?
    var progression: Double?
    var totalProgression: Double?
    var position: Int?
}

struct ReadingText: Codable, Hashable {
    var before: String?
    var highlight: String?
    var after: String?
}

struct ReadingCinemaLocator: Codable, Hashable {
    var path: [Int]?
    var text: String?
}

struct ReadingLocator: Codable, Hashable {
    let version: Int
    let href: String
    var type: String?
    var title: String?
    var locations: ReadingLocations?
    var text: ReadingText?
    var cinema: ReadingCinemaLocator?
}

struct PublicationMetadata: Codable, Hashable {
    let title: String
    var author: String?
    var identifier: String?
    var language: String?
}

struct PublicationLink: Codable, Hashable {
    let href: String
    let type: String
    var title: String?
}

struct PublicationTocLink: Codable, Hashable {
    let href: String
    let title: String
    var children: [PublicationTocLink]
}

struct PublicationManifest: Codable, Hashable {
    let metadata: PublicationMetadata
    let readingOrder: [PublicationLink]
    let resources: [PublicationLink]
    let toc: [PublicationTocLink]
}

struct PublicationLimits: Codable, Hashable {
    let entries: Int
    let totalUncompressedBytes: Int64
    let resourceBytes: Int64
    let markupBytes: Int64
    let compressionRatio: Int64
    let concurrentResourceReads: Int
    let resourceChunkBytes: Int
}

struct OpenPublicationResponse: Codable, Hashable {
    let sessionId: String
    let resourceBase: String
    let expiresIn: Int
    let fileId: Int
    let revision: ReadingRevision
    let publication: PublicationManifest
    let limits: PublicationLimits
}

struct ReadingState: Codable, Hashable {
    let fileId: Int
    let revision: ReadingRevision
    let locator: ReadingLocator
    let progression: Double
    let completed: Bool
    let updatedAt: Int
}

struct ReadingStateResponse: Codable, Hashable {
    let state: ReadingState?
    let stale: Bool
}

struct PutReadingStateRequest: Codable, Hashable {
    let fileId: Int
    let revision: ReadingRevision
    let locator: ReadingLocator
    let progression: Double
    let completed: Bool
    var recordedAt: Int?
}

struct ItemDetail: Codable {
    let item: Item
    var files: [MediaFile]?
    var children: [Item]?
    var ancestors: [Item]?
    var reading: ReadingState?
    var editions: [Item]? = nil
}

struct Marker: Codable, Hashable {
    let kind: String
    let label: String
    let startMs: Int
    let endMs: Int
    var chapter: Bool?
    var provenance: String? = nil
    var confidence: Int? = nil
    var generation: String? = nil
    var detectorVersion: String? = nil

    /// M1-M4 deliberately has no configured detector confidence floor, so
    /// only exact authored/manual evidence is automatic. An older server's
    /// chapter bit preserves the pre-provenance behavior.
    ///
    /// A `preview` is never automatic whatever its provenance. The preference
    /// this gates is spelled "Auto-skip intro & credits" on every surface that
    /// offers it, and a preview is the one kind that is new footage every
    /// week: skipping it is a choice about this episode's ending, not a
    /// standing preference about repeated material. The button still appears.
    var isAutoSkipEligible: Bool {
        if kind == "preview" { return false }
        guard let provenance else { return chapter != false }
        return provenance == "authored" || provenance == "manual"
    }

    var isEstimated: Bool {
        guard let provenance else { return chapter == false }
        return provenance == "estimated"
    }
}

struct SourceSummary: Codable {
    var container: String?
    var videoCodec: String?
    var videoProfile: String?
    var width: Int?
    var height: Int?
    var bitDepth: Int?
    var hdr: String?
    var hdrFormat: String?
    var bitrate: Int?
    var durationMs: Int?
    /// The Dolby Vision profile from the configuration record (`dv_profile`);
    /// absent for a non-DV file and before the server's backfill reached it.
    var dvProfile: Int? = nil
}

struct AudioTrack: Codable, Identifiable {
    var id: Int { index }
    let index: Int
    let codec: String
    var channels: Int?
    var language: String?
    var title: String?
    var `default`: Bool
    /// What object audio the server's probe found (`object_audio`); nil when
    /// it does not know. A title is only what someone typed, never this fact.
    var objectAudio: String? = nil
    /// Sent by the shared-library detail; nil elsewhere.
    var sampleRate: Int? = nil

    /// "Dolby Atmos" or "DTS:X" for an `object_audio` value, else nil.
    static func objectAudioName(_ value: String?) -> String? {
        switch value {
        case "truehd_atmos", "eac3_joc": return "Dolby Atmos"
        case "dts_x": return "DTS:X"
        default: return nil
        }
    }

    var objectAudioName: String? { Self.objectAudioName(objectAudio) }
}

struct SubtitleTrack: Codable, Identifiable {
    var id: Int { index }
    let index: Int
    let codec: String
    var language: String?
    var title: String?
    var `default`: Bool
    var forced: Bool
    /// "Extractable text" — the server's `!is_bitmap_subtitle`. It is *not* the
    /// rendition test: `mov_text` and styled ASS/SSA are text and still cannot
    /// be published as WebVTT renditions. Read `isNativeHLS`, never this.
    var text: Bool
    /// The server's own answer to "can this become a native HLS WebVTT
    /// rendition?", computed by the same classifier the HLS master and the
    /// create-time rejection use. Absent from servers that predate the field.
    var native: Bool?
    /// Optional application-rendered bitmap protocol. It is deliberately
    /// separate from `native`, which continues to mean an HLS text rendition.
    var overlay: String?
    /// Stable acquired-caption identity; ordinary menu indices can move after
    /// another caption is removed or published.
    var downloadedSubtitleId: String? = nil
    var ai: Bool? = nil

    /// Formats the server can expose losslessly enough as an HLS WebVTT
    /// rendition. Styled ASS/SSA remains a burn even though it contains text.
    ///
    /// The server answers this directly now, so ask it rather than re-deriving
    /// it: one classifier means a client cannot request a session the server
    /// will refuse, and the natural recovery from that refusal is the burn
    /// this whole arc exists to avoid. The codec list survives only as the
    /// fallback for a server that omits the field, and it is deliberately the
    /// same list, so such a server degrades exactly as it does today.
    var isNativeHLS: Bool {
        native ?? ["subrip", "srt", "webvtt", "vtt"].contains(codec.lowercased())
    }

    var isPGSOverlay: Bool { overlay == PGSOverlayPolicy.protocolName }
}

/// Server-owned route catalog. Missing limits remain unknown.
struct QualityCandidate: Codable, Equatable, Identifiable {
    let id: String
    let recipeDigest: [UInt8]
    let route: String
    let width: Int
    let height: Int
    let targetHeight: Int
    var averageBps: UInt64?
    var peakBps: UInt64?
    let grade: String
    let decoderCompatible: Bool
    let completeCache: Bool
    let sustainable: Bool
    var plannedCodec: String? = nil
    var processedHdr10: Bool? = nil

    var hasValidIdentity: Bool {
        guard recipeDigest.count == 32, (1...16_384).contains(width), (1...16_384).contains(height),
              (0...16_384).contains(targetHeight), ["original", "remux", "encode"].contains(route),
              ["sdr", "hdr10"].contains(grade),
              processedHdr10 != true || (route == "encode" && plannedCodec == "hevc") else { return false }
        var bytes = Data("plurx:auto-quality-candidate:v1\0".utf8)
        bytes.append(contentsOf: recipeDigest)
        let expected = SHA256.hash(data: bytes).prefix(16).map { String(format: "%02x", $0) }.joined()
        return id == expected
    }
}

func manualCatalogHeights(_ candidates: [QualityCandidate]) -> [Int] {
    Set(candidates.filter { $0.hasValidIdentity && $0.decoderCompatible && $0.route == "encode" }
        .map(\.targetHeight)).sorted(by: >)
}

/// HTTP-only cost provenance. It is advisory and never worker authority.
struct MeasuredCandidateOutput: Codable {
    let candidateId: String
    let recipeDigest: [UInt8]
    let route: String
    let artifactId: String
    let outputIdentity: String
    let qualification: String
    let averageBps: UInt64
    let peakBps: UInt64
    func matches(_ candidate: QualityCandidate) -> Bool {
        candidate.hasValidIdentity && candidateId == candidate.id
            && recipeDigest == candidate.recipeDigest && route == candidate.route
            && UUID(uuidString: artifactId) != nil
            && outputIdentity.range(of: "^[0-9a-f]{64}$", options: .regularExpression) != nil
            && qualification == "complete_full_mux_rfc8216_v1"
            && averageBps > 0 && peakBps >= averageBps
    }
}

func measuredCandidatePeak(_ candidate: QualityCandidate, outputs: [MeasuredCandidateOutput]?) -> UInt64? {
    guard let outputs, outputs.count <= 64 else { return nil }
    let matched = outputs.filter { $0.matches(candidate) }
    return matched.count == 1 ? matched.first?.peakBps : nil
}

struct QualityRung: Codable, Identifiable {
    var id: Int { height }
    let height: Int
    let totalKbps: Int
    let peakKbps: Int
}

/// The server-owned execution plan for a verdict (`DecisionResponse.delivery`
/// in crates/plurxd http/stream.rs). The client *executes* this rather than
/// re-deriving policy from `method` — re-deriving is how this app came to
/// re-encode remux verdicts at a hardcoded 1080p.
struct Delivery: Codable {
    let mode: String            // "direct" | "remux" | "transcode"
    var url: String?            // direct: the file; remux: progressive fMP4
    var sessionsUrl: String?    // POST target for a copy or transcode session
    var aac: Bool?              // remux: the copy session must re-encode audio
    /// True means the progressive remux URL is not an executable alternative
    /// for this capability snapshot. Optional so old responses decode as the
    /// legacy false/default behavior.
    var requiresHls: Bool? = nil
    var preserveDolbyVision: Bool?
    /// The audio stream index this plan carries when the caller selected one.
    /// It is already applied to `url`; the HLS transport takes it in the
    /// session-create body instead, which is why the plan repeats it. A client
    /// executes this rather than re-adding its own index (docs/CLIENTS.md §1).
    var audio: Int?
}

/// `/decision`'s answer about a request-local track choice. Present only when
/// the request carried `audio=` or `subtitle=`, so an unselected request keeps
/// the response shape it has always had.
struct DecisionSelection: Codable {
    var audioIndex: Int?
    /// The effective subtitle. `nil` means Off — either because the caller
    /// asked for `-1` or because policy selected none.
    var subtitleIndex: Int?
    /// The selected subtitle is bitmap data with no application-overlay route,
    /// so showing it means drawing it into a video transcode.
    var subtitleRequiresBurnIn: Bool?
    /// The HDR guard refused that burn rather than silently replacing HDR or
    /// Dolby Vision with SDR — so the delivery is unchanged and the subtitle is
    /// *not* on. Reporting this as subtitles-on would be a lie.
    var subtitleBurnInBlockedByHdr: Bool?
}

struct Decision: Codable {
    let fileId: Int
    let method: String          // "direct_play" | "remux" | "transcode"
    let playUrl: String
    var delivery: Delivery?
    var reasons: [String]?
    var transcodeAudio: Bool?
    var preserveDolbyVision: Bool?
    var source: SourceSummary?
    var audio: [AudioTrack]?
    var subtitles: [SubtitleTrack]?
    var selection: DecisionSelection?
    var markers: [Marker]?
    var audioOffsetMs: Int?
    var declaredOffsetMs: Int?
    var ladder: [QualityRung]?
    var qualityCandidates: [QualityCandidate]?
    var measuredCandidateOutputs: [MeasuredCandidateOutput]?
    var qualityCandidateId: String?
    var displayAwareAutoProtocol: String?
    /// The dynamic range of the bytes this delivery plan would put on the wire
    /// — `"dolby_vision" | "hdr10" | "hlg" | "sdr"`, the same vocabulary as
    /// `SourceSummary.hdr` plus `"sdr"`, so source and delivered compare by
    /// string equality. Optional because an older server does not send it;
    /// absent means "unknown", and the badges stay source-only.
    var deliveredDynamicRange: String?
    /// Which Dolby Vision profile that grade is, when the delivery carries
    /// Dolby Vision at all.
    ///
    /// `deliveredDynamicRange` answers `"dolby_vision"` for both a Profile 7
    /// title preserved for a device that enumerates 7 and the same title
    /// converted to 8.1 for one that does not — the grade really is the same.
    /// What differs is that in the second case the profile on screen is not
    /// the profile on disk.
    ///
    /// **Absent means "no answer", not "not Dolby Vision".** A transcode, a
    /// strip, a source that never had any, and a row scanned before the
    /// profile columns existed all produce it; `deliveredDynamicRange` beside
    /// it is the field that answers "is this Dolby Vision".
    var deliveredDolbyVisionProfile: Int?
    /// Whether the delivered HDR10 carries per-picture HDR10+ metadata:
    /// `"copied" | "carried" | "generated" | "not_carried"`.
    ///
    /// A sibling of `deliveredDolbyVisionProfile`, for the same reason:
    /// `deliveredDynamicRange` answers `"hdr10"` for plain HDR10 and for HDR10+
    /// alike — HDR10+ is HDR10 plus dynamic metadata, and the control tokens
    /// branch on the grade. The grade is never widened; this says whether the
    /// metadata made it. `"generated"` is a Dolby Vision title delivered as
    /// HDR10+ (the source is not HDR10+); `"not_carried"` is an HDR10+ title
    /// whose delivery drops it.
    ///
    /// **Absent means "no answer"**: an older server, a re-encode whose
    /// carriage the node cannot know, or no HDR10+ involved at all. Unknown
    /// strings read as absent (`DynamicRange.hdr10PlusDelivery`). Spelled
    /// `deliveredHdr10Plus` because `.convertFromSnakeCase` reads
    /// `delivered_hdr10plus` as that, not `deliveredHdr10plus`.
    var deliveredHdr10Plus: String?
    /// A subtitle burned into an HDR10 **encode** on this server keeps HDR10.
    /// Absent (an older server too) means a burn costs HDR.
    var subtitleBurnKeepsHdr10: Bool?
    /// Whether that holds for this plan: a copied or original picture is not
    /// an encode, and a burn would replace it.
    var burnKeepsHDR10: Bool {
        subtitleBurnKeepsHdr10 == true && method == "transcode"
            && deliveredDynamicRange?.lowercased() == "hdr10"
    }
    /// Direct play only: `packaging: file`, keyed `direct_file` / the file id (§9.7).
    var sentStream: SentStream?
}

/// What plays on this device now, what an enhancement would add and what it
/// needs (`picture` in the answer of `POST /files/{id}/picture`, docs/API.md
/// section 7.2).
/// A readout: decoding or showing it never starts work.
///
/// Decoding never throws: a malformed row must not cost the viewer the whole
/// decision, so unreadable parts fall back to empty and `isShown` is false.
struct PictureOutlook: Codable, Equatable {
    var now: String = ""
    var next: String? = nil
    /// `enhanced` | `upgrades_in_play` | `can_prepare` | `preparing` |
    /// `off_in_settings` | `none`.
    var state: String = "none"
    /// `prepare` when the complete-title scan the enhancement needs is not
    /// queued.
    var action: String? = nil
    var setting: String? = nil
    var stages: [Stage] = []

    struct Stage: Codable, Equatable, Identifiable {
        /// `title_scan` | `qualify_fel` | `ready`.
        var id: String = ""
        var label: String = ""
        /// `done` | `current` | `todo`.
        var state: String = "todo"
        var detail: String? = nil
        var jobId: String? = nil

        private enum CodingKeys: String, CodingKey { case id, label, state, detail, jobId }
        init(id: String, label: String, state: String, detail: String? = nil, jobId: String? = nil) {
            self.id = id; self.label = label; self.state = state
            self.detail = detail; self.jobId = jobId
        }
        init(from decoder: Decoder) throws {
            let v = try? decoder.container(keyedBy: CodingKeys.self)
            id = (try? v?.decode(String.self, forKey: .id)) ?? ""
            label = (try? v?.decode(String.self, forKey: .label)) ?? ""
            state = (try? v?.decode(String.self, forKey: .state)) ?? "todo"
            detail = (try? v?.decode(String.self, forKey: .detail)) ?? nil
            jobId = (try? v?.decode(String.self, forKey: .jobId)) ?? nil
        }
    }

    private enum CodingKeys: String, CodingKey { case now, next, state, action, setting, stages }
    init(now: String, next: String? = nil, state: String = "none", action: String? = nil,
         setting: String? = nil, stages: [Stage] = []) {
        self.now = now; self.next = next; self.state = state
        self.action = action; self.setting = setting; self.stages = stages
    }
    init(from decoder: Decoder) throws {
        let v = try? decoder.container(keyedBy: CodingKeys.self)
        now = (try? v?.decode(String.self, forKey: .now)) ?? ""
        next = (try? v?.decode(String.self, forKey: .next)) ?? nil
        state = (try? v?.decode(String.self, forKey: .state)) ?? "none"
        action = (try? v?.decode(String.self, forKey: .action)) ?? nil
        setting = (try? v?.decode(String.self, forKey: .setting)) ?? nil
        stages = ((try? v?.decode([FailableStage].self, forKey: .stages)) ?? []).compactMap(\.stage)
    }
    /// One unreadable stage is dropped rather than failing the list.
    private struct FailableStage: Decodable {
        let stage: Stage?
        init(from decoder: Decoder) throws { stage = try? Stage(from: decoder) }
    }

    /// The row needs something to say about what plays now.
    var isShown: Bool { !now.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    var canPrepare: Bool { action == "prepare" }

    /// The small status dot before `next`: teal for an enhancement that is on
    /// or switches in on Play, amber (ring) when it needs a scan nobody asked
    /// for, amber filled while that scan runs, grey ring when settings keep it
    /// off. `none` and unknown states show no dot.
    enum Dot: Equatable { case enhanced, canPrepare, preparing, off }
    var dot: Dot? {
        switch state {
        case "enhanced", "upgrades_in_play": return .enhanced
        case "can_prepare": return .canPrepare
        case "preparing": return .preparing
        case "off_in_settings": return .off
        default: return nil
        }
    }
}

struct EffectiveProcessingReport: Equatable, Codable {
    var generation: String
    var hdr10Enhanced: Bool
    var sdrProcessed: Bool = false
    var mark: String { sdrProcessed ? "SDR-E" : "HDR10-E" }
    var felContributed: Bool
    var appliedOperations: [String]
    /// Some, but not every, served frame applied creative trims.
    var creativeTrimsPartial: Bool = false
    /// Server-written Playback info rows riding this report; they clear with it.
    var dvMetadata: DolbyVisionMetadataRows?
    var displayTarget: DisplayTargetRows?

    func matches(generation active: String?, delivered: String?) -> Bool {
        ((hdr10Enhanced && !sdrProcessed && delivered == "hdr10") || (!hdr10Enhanced && sdrProcessed && delivered == "sdr" && appliedOperations.contains("Bt709Gamma24Conversion") && appliedOperations.contains("DisplayTargetMapping:100"))) && active == generation
            && UUID(uuidString: generation) != nil
            && !appliedOperations.isEmpty && appliedOperations.count <= 16
            && appliedOperations.allSatisfy { !$0.isEmpty && $0.count <= 64 }
    }

    var detail: String {
        let names = ["PolynomialReshape": "RPU polynomial mapping", "MmrReshape": "RPU MMR mapping",
                     "RpuColorConversion": "RPU color conversion", "TargetMapping": "target mapping",
                     "CreativeTrimApplication": "creative trims"]
        let metadata = appliedOperations.compactMap { names[$0] }.joined(separator: ", ")
        let trims = appliedOperations.contains("CreativeTrimApplication") ? "creative trims applied" : creativeTrimsPartial ? "creative trims on some shots" : "L1 only"
        return "\(sdrProcessed ? "Dolby Vision–processed SDR (BT.709 gamma 2.4, \(trims))" : "Dolby Vision–enhanced HDR10") · FEL used: \(felContributed ? "yes" : "no")"
            + (metadata.isEmpty ? "" : " · Applied: \(metadata)")
    }

    private struct WireOperation: Decodable {
        var name: String
        private enum Keys: String, CodingKey { case target = "DisplayTargetMapping" }
        private struct Target: Decodable { var nits: Int }
        init(from decoder: Decoder) throws {
            if let string = try? decoder.singleValueContainer().decode(String.self) { name = string; return }
            let values = try decoder.container(keyedBy: Keys.self)
            let nits = try values.decode(Target.self, forKey: .target).nits
            guard nits == 100 || HDRDisplayPeak.allCases.contains(where: { $0.nits == nits }) else {
                throw DecodingError.dataCorruptedError(forKey: .target, in: values, debugDescription: "unsupported display target")
            }
            name = "DisplayTargetMapping:\(nits)"
        }
    }
    private enum CodingKeys: String, CodingKey { case generation, hdr10Enhanced, sdrProcessed, felContributed, appliedOperations, creativeTrimsPartial, dvMetadata, displayTarget }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        generation = (try? values?.decode(String.self, forKey: .generation)) ?? ""
        hdr10Enhanced = ((try? values?.decode(Bool.self, forKey: .hdr10Enhanced)) == true)
            && (try? values?.decode(Bool.self, forKey: .felContributed)) != nil
        sdrProcessed = ((try? values?.decode(Bool.self, forKey: .sdrProcessed)) == true) && (try? values?.decode(Bool.self, forKey: .hdr10Enhanced)) == false && (try? values?.decode(Bool.self, forKey: .felContributed)) != nil
        felContributed = (try? values?.decode(Bool.self, forKey: .felContributed)) ?? false
        appliedOperations = (try? values?.decode([WireOperation].self, forKey: .appliedOperations).map(\.name)) ?? []
        creativeTrimsPartial = (try? values?.decode(Bool.self, forKey: .creativeTrimsPartial)) == true
        dvMetadata = try? values?.decode(DolbyVisionMetadataRows.self, forKey: .dvMetadata)
        displayTarget = try? values?.decode(DisplayTargetRows.self, forKey: .displayTarget)
        if appliedOperations.contains(where: { $0.hasPrefix("DisplayTargetMapping:") && ($0 == "DisplayTargetMapping:100") != sdrProcessed }) { appliedOperations = [] }
    }

    init(generation: String, hdr10Enhanced: Bool, felContributed: Bool, appliedOperations: [String], sdrProcessed: Bool = false) {
        self.generation = generation
        self.hdr10Enhanced = hdr10Enhanced
        self.sdrProcessed = sdrProcessed
        self.felContributed = felContributed
        self.appliedOperations = appliedOperations
    }
}

/// The server-written text of one Playback info sub-row. Only the text is
/// read; the levels beside it are the server's own bookkeeping.
struct ServerRowText: Equatable, Codable {
    var text: String?
    private enum CodingKeys: String, CodingKey { case text }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        text = try? values?.decode(String.self, forKey: .text)
    }
    init(text: String?) { self.text = text }
}

/// `dv_metadata`: the three sub-rows of the Dolby Vision metadata row.
struct DolbyVisionMetadataRows: Equatable, Codable {
    var inFile: ServerRowText?
    var applied: ServerRowText?
    var leftForDisplay: ServerRowText?
    private enum CodingKeys: String, CodingKey { case inFile, applied, leftForDisplay }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        inFile = try? values?.decode(ServerRowText.self, forKey: .inFile)
        applied = try? values?.decode(ServerRowText.self, forKey: .applied)
        leftForDisplay = try? values?.decode(ServerRowText.self, forKey: .leftForDisplay)
    }
    init(inFile: String?, applied: String?, leftForDisplay: String?) {
        self.inFile = ServerRowText(text: inFile)
        self.applied = ServerRowText(text: applied)
        self.leftForDisplay = ServerRowText(text: leftForDisplay)
    }
    /// Sub-row texts in contract order: in the file, applied, left for the display.
    var texts: [String?] { [inFile?.text, applied?.text, leftForDisplay?.text] }
}

/// `hdr10plus`: the two sub-rows of the HDR10+ metadata row. Decoded
/// leniently, so a row this build cannot read never fails the start response.
struct Hdr10PlusRows: Equatable, Codable {
    var delivered: ServerRowText?
    var forDisplay: ServerRowText?
    private enum CodingKeys: String, CodingKey { case delivered, forDisplay }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        delivered = try? values?.decode(ServerRowText.self, forKey: .delivered)
        forDisplay = try? values?.decode(ServerRowText.self, forKey: .forDisplay)
    }
    init(delivered: String?, forDisplay: String?) {
        self.delivered = ServerRowText(text: delivered)
        self.forDisplay = ServerRowText(text: forDisplay)
    }
    /// Sub-row texts in contract order: delivered, for the display.
    var texts: [String?] { [delivered?.text, forDisplay?.text] }
}

/// `display_target`: the three sub-rows of the Display target row.
struct DisplayTargetRows: Equatable, Codable {
    var reportedPeakText: String?
    var mappedForText: String?
    var titlePeakText: String?
    private enum CodingKeys: String, CodingKey { case reportedPeakText, mappedForText, titlePeakText }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        reportedPeakText = try? values?.decode(String.self, forKey: .reportedPeakText)
        mappedForText = try? values?.decode(String.self, forKey: .mappedForText)
        titlePeakText = try? values?.decode(String.self, forKey: .titlePeakText)
    }
    init(reportedPeakText: String?, mappedForText: String?, titlePeakText: String?) {
        self.reportedPeakText = reportedPeakText
        self.mappedForText = mappedForText
        self.titlePeakText = titlePeakText
    }
    var texts: [String?] { [reportedPeakText, mappedForText, titlePeakText] }
}

/// A bounded owner-authored reason why this session's optional enhancement
/// upgrade was skipped. Invalid or stale explanations are informationally absent.
struct ProcessingSkip: Codable, Equatable {
    var generation: String
    var reason: String

    private enum CodingKeys: String, CodingKey { case generation, reason }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        generation = (try? values?.decode(String.self, forKey: .generation)) ?? ""
        reason = (try? values?.decode(String.self, forKey: .reason)) ?? ""
    }
    init(generation: String, reason: String) {
        self.generation = generation
        self.reason = reason
    }

    func matches(generation current: String?) -> Bool {
        generation == current && !generation.isEmpty && !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && reason.unicodeScalars.count <= 512 && !reason.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
    }
}

/// The pending optional upgrade's stage, from the control response's
/// `enhancement_status` (docs/API.md section 10): what the player's one chip
/// and its stage timeline show. Decoding never throws; a report this client
/// cannot render is `isRenderable == false` and shows nothing.
struct EnhancementStatus: Codable, Equatable {
    var generation: String = ""
    /// `first_frame` | `qualifying` | `preparing` | `declined`.
    var stage: String = ""
    var reasonCode: String? = nil
    var reason: String? = nil
    var blocking: Blocking? = nil

    struct Blocking: Codable, Equatable {
        /// `job` | `slot_trial` | `awaiting_first_frame`.
        var type: String = ""
        var kind: String? = nil
        var fileId: Int? = nil
        var jobId: String? = nil

        private enum CodingKeys: String, CodingKey { case type, kind, fileId, jobId }
        init(type: String, kind: String? = nil, fileId: Int? = nil, jobId: String? = nil) {
            self.type = type; self.kind = kind; self.fileId = fileId; self.jobId = jobId
        }
        init(from decoder: Decoder) throws {
            let v = try? decoder.container(keyedBy: CodingKeys.self)
            type = (try? v?.decode(String.self, forKey: .type)) ?? ""
            kind = (try? v?.decode(String.self, forKey: .kind)) ?? nil
            fileId = (try? v?.decode(Int.self, forKey: .fileId)) ?? nil
            jobId = (try? v?.decode(String.self, forKey: .jobId)) ?? nil
        }
    }

    private enum CodingKeys: String, CodingKey { case generation, stage, reasonCode, reason, blocking }
    init(generation: String, stage: String, reasonCode: String? = nil, reason: String? = nil,
         blocking: Blocking? = nil) {
        self.generation = generation; self.stage = stage; self.reasonCode = reasonCode
        self.reason = reason; self.blocking = blocking
    }
    init(from decoder: Decoder) throws {
        let v = try? decoder.container(keyedBy: CodingKeys.self)
        generation = (try? v?.decode(String.self, forKey: .generation)) ?? ""
        stage = (try? v?.decode(String.self, forKey: .stage)) ?? ""
        reasonCode = (try? v?.decode(String.self, forKey: .reasonCode)) ?? nil
        reason = (try? v?.decode(String.self, forKey: .reason)) ?? nil
        blocking = (try? v?.decode(Blocking.self, forKey: .blocking)) ?? nil
    }

    /// The word the chip carries; `declined` has none, because a declined
    /// upgrade is not pending (the Info panel keeps its reason).
    var chipWord: String? {
        switch stage {
        case "first_frame": return "starting"
        case "qualifying": return "qualifying"
        case "preparing": return "preparing"
        default: return nil
        }
    }

    /// Current generation only, a known stage, and a reason that is absent or
    /// a non-blank string of at most 512 characters without control
    /// characters. Anything else is dropped, never guessed.
    func matches(generation current: String?) -> Bool {
        guard !generation.isEmpty, generation == current, chipWord != nil else { return false }
        guard let reason else { return true }
        return !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && reason.unicodeScalars.count <= 512
            && !reason.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
    }

    /// The blocking job, when the wait is on one (the title scan).
    var blockingJob: Blocking? { blocking?.type == "job" ? blocking : nil }

    struct Step: Equatable, Identifiable {
        enum State: Equatable { case done, current, todo }
        let id: String
        let label: String
        let detail: String
        let state: State
        /// Set on Qualifying when the wait is on a job; "View job" would open it.
        let jobId: String?
    }

    /// First frame, Qualifying, Preparing, Active, in the order the server
    /// moves through them. Active is never current here: it is
    /// `effective_processing`, and the chip is gone once that is current.
    func timeline() -> [Step] {
        let order = ["first_frame", "qualifying", "preparing", "active"]
        let at = order.firstIndex(of: stage) ?? 0
        let job = blockingJob
        func state(_ i: Int) -> Step.State { i < at ? .done : i == at ? .current : .todo }
        return [
            Step(id: "first_frame", label: "First frame",
                 detail: at > 0 ? "Started on the ordinary picture" : "Waiting for the first frame",
                 state: state(0), jobId: nil),
            Step(id: "qualifying", label: "Qualifying",
                 detail: job != nil ? "Waiting for the title scan" : "Checks the title\u{2019}s measurement",
                 state: state(1), jobId: job?.jobId),
            Step(id: "preparing", label: "Preparing",
                 detail: blocking?.type == "slot_trial"
                    ? "A short trial in a processing slot, not a job"
                    : "A short trial in a processing slot",
                 state: state(2), jobId: nil),
            Step(id: "active", label: "Active",
                 detail: "Switches at a segment boundary", state: state(3), jobId: nil),
        ]
    }
}

/// What Dolby Vision enhancement the delivered picture carries, computed by
/// the server (`plurx_core::playback::enhancement`) so every client shows the
/// same thing: a pill per *active* enhancement (FEL, RPU, DYN) and one plain
/// line per enhancement that applies, active or not.
///
/// Absent for a non-DV source, for SDR, and from an older server. Additive
/// and never load-bearing: a malformed value decodes to an empty answer that
/// shows nothing, and never refuses the session it rides on.
struct PlaybackEnhancement: Equatable, Codable {
    /// The badges this client can draw. A badge it does not know is dropped
    /// from the pills rather than rendered under an invented label.
    enum Badge: String, Equatable, Codable, CaseIterable {
        case fel = "FEL"
        case rpu = "RPU"
        case dyn = "DYN"
    }

    struct Detail: Equatable, Codable {
        /// The raw badge name, kept even when this client does not know it:
        /// the line is server-authored text and stays readable either way.
        var badge: String
        var active: Bool
        var text: String

        private enum CodingKeys: String, CodingKey { case badge, active, text }
        init(from decoder: Decoder) throws {
            let values = try? decoder.container(keyedBy: CodingKeys.self)
            badge = (try? values?.decode(String.self, forKey: .badge)) ?? ""
            active = (try? values?.decode(Bool.self, forKey: .active)) ?? false
            text = (try? values?.decode(String.self, forKey: .text)) ?? ""
        }

        init(badge: String, active: Bool, text: String) {
            self.badge = badge
            self.active = active
            self.text = text
        }
    }

    /// Active enhancements only, in the server's display order.
    var active: [Badge]
    var details: [Detail]
    /// The pills (and the row) of a processed HDR10 delivery are shown only
    /// while the player holds a current, generation-matching
    /// `EffectiveProcessingReport`. Omitted by the server when false.
    var requiresEffectiveProcessing: Bool
    /// The Playback info `Dolby Vision metadata` row of an unprocessed delivery.
    var dvMetadata: DolbyVisionMetadataRows?

    private enum CodingKeys: String, CodingKey { case active, details, requiresEffectiveProcessing, dvMetadata }
    init(from decoder: Decoder) throws {
        let values = try? decoder.container(keyedBy: CodingKeys.self)
        var seen = Set<Badge>()
        active = ((try? values?.decode([String].self, forKey: .active)) ?? [])
            .compactMap(Badge.init(rawValue:))
            .filter { seen.insert($0).inserted }
        details = (try? values?.decode([Detail].self, forKey: .details)) ?? []
        requiresEffectiveProcessing = (try? values?.decode(Bool.self, forKey: .requiresEffectiveProcessing)) ?? false
        dvMetadata = try? values?.decode(DolbyVisionMetadataRows.self, forKey: .dvMetadata)
    }

    init(active: [Badge], details: [Detail], requiresEffectiveProcessing: Bool = false,
         dvMetadata: DolbyVisionMetadataRows? = nil) {
        self.active = active
        self.details = details
        self.requiresEffectiveProcessing = requiresEffectiveProcessing
        self.dvMetadata = dvMetadata
    }

    func explainingSkip(_ skip: ProcessingSkip?, generation: String?) -> PlaybackEnhancement {
        guard let skip, skip.matches(generation: generation) else { return self }
        var result = self
        result.details = details.map { detail in
            guard !detail.active, ["FEL", "RPU"].contains(detail.badge),
                  detail.text.hasPrefix("\(detail.badge): not used") else { return detail }
            var explained = detail
            explained.text = "\(detail.badge): not used for this play — \(skip.reason)"
            return explained
        }
        return result
    }

    /// One neutral line per enhancement, blank server lines dropped.
    var detailLines: [String] {
        details
            .map { $0.text.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    /// What the player may show right now, or nil for nothing at all — no
    /// pills and no info-panel row.
    ///
    /// A delivery that `requiresEffectiveProcessing` is shown only while the
    /// report is current for the active generation, by the same test the
    /// HDR10-E badge uses, so the pills clear on seek, fallback or
    /// replacement together with it.
    func presented(
        effectiveProcessing: EffectiveProcessingReport?,
        activeGeneration: String?,
        delivered: String?
    ) -> PlaybackEnhancement? {
        if requiresEffectiveProcessing {
            guard let report = effectiveProcessing,
                  report.matches(generation: activeGeneration, delivered: delivered)
            else { return nil }
        }
        guard !active.isEmpty || !detailLines.isEmpty else { return nil }
        return self
    }

    /// The accessibility text for one pill: the server's own line for it.
    func accessibilityLabel(for badge: Badge) -> String {
        details.first { $0.active && $0.badge == badge.rawValue && !$0.text.isEmpty }?.text
            ?? "Dolby Vision \(badge.rawValue) active"
    }
}

struct HlsStart: Codable {
    var effectiveProcessing: EffectiveProcessingReport?
    /// Server-computed Dolby Vision enhancement (FEL / RPU / DYN). Absent
    /// for a non-DV source and from an older server.
    var enhancement: PlaybackEnhancement?
    /// The HDR10+ metadata row of an HDR10+ title; absent for any other.
    var hdr10plus: Hdr10PlusRows?
    let sessionId: String
    let playlistUrl: String
    var durationMs: Int?
    var startSeconds: Double?
    /// Source-timeline timestamp represented by player-local time zero.
    /// Optional so this client remains compatible with older servers.
    var mediaOriginMs: Int?
    /// The source-timeline position covered by this create's VOD preparation.
    var startupSeekReadyMs: Int?
    var encoder: String?
    var vod: Bool?
    var ladder: [QualityRung]?
    var qualityCandidates: [QualityCandidate]?
    var measuredCandidateOutputs: [MeasuredCandidateOutput]?
    var qualityCandidateId: String?
    var displayAwareAutoProtocol: String?
    /// The normalized output height this session actually received — for a
    /// bound stall reopen, the persisted one-rung-down answer, repeated
    /// unchanged when the same `request_id` is replayed. Optional so an older
    /// server that never sent it still decodes; `0` is the server's own answer
    /// for a remux of an unprobed source, and both spellings of "unknown" are
    /// read the same way by `StallReopenBudget`.
    var height: Int?
    /// What the session that was actually created delivers. It overrides the
    /// decision's value the moment a session attaches, because a burn or a
    /// manually-picked rung forces a transcode the decision never promised.
    /// Nullable server-side too: a session whose source row could not be read
    /// omits it, and the client keeps whatever it had.
    var deliveredDynamicRange: String?
    /// This session's answer for the Dolby Vision profile.
    ///
    /// Read together with `deliveredDynamicRange` and never on its own: a
    /// session that reports a range must CLEAR a decision's profile when it
    /// omits this. The legacy single-ffmpeg copy path serves the HDR10 base
    /// for a title the decision said would be converted — the normal first
    /// watch of a converting title, before its fragment index exists — and a
    /// stale profile there paints `DV P7 → DV P8` over HDR10.
    var deliveredDolbyVisionProfile: Int?
    /// This session's answer for `Decision.deliveredHdr10Plus`. It overrides
    /// the decision's value the same way `deliveredDynamicRange` does, and a
    /// session that reports a range but omits this clears it: absent means
    /// "no answer", not "keep the decision's".
    var deliveredHdr10Plus: String?
    /// Where this session's playback-control exchange lives, and the exact
    /// generation and owner epoch it addresses. Absent from an older server,
    /// and absent from a session the server does not consider controllable —
    /// either way the client simply does not report, which is the passive
    /// M2 behaviour rather than a failure.
    var control: ControlBootstrap?
    /// The server's answer for the selected audio track's bytes: copied or
    /// encoded, codec, channels and why. Absent from an older server.
    var deliveredAudio: DeliveredAudio?

    func isStartupSeekReady(at positionMs: Int) -> Bool {
        positionMs > 0 && startupSeekReadyMs == positionMs
    }
}

/// `delivered_audio` from a session create (`AudioDelivery` on the server):
/// `{"action": {"kind": "copy"|"encode"|"none", …}, "downmix"?: …,
/// "reason": "…"}`. Read leniently: a malformed answer is an unavailable row,
/// never a failed session create.
struct DeliveredAudio: Codable, Equatable {
    var kind: String?
    var codec: String?
    var channels: Int?
    var bitrateKbps: Int?
    var layout: String?
    var reason: String?

    private enum Keys: String, CodingKey { case action, reason }
    private enum ActionKeys: String, CodingKey { case kind, codec, channels, bitrateKbps, layout }

    init(kind: String?, codec: String? = nil, channels: Int? = nil, bitrateKbps: Int? = nil,
         layout: String? = nil, reason: String? = nil) {
        self.kind = kind
        self.codec = codec
        self.channels = channels
        self.bitrateKbps = bitrateKbps
        self.layout = layout
        self.reason = reason
    }

    init(from decoder: Decoder) throws {
        guard let root = try? decoder.container(keyedBy: Keys.self) else { return }
        reason = try? root.decodeIfPresent(String.self, forKey: .reason)
        if let action = try? root.nestedContainer(keyedBy: ActionKeys.self, forKey: .action) {
            kind = try? action.decodeIfPresent(String.self, forKey: .kind)
            codec = try? action.decodeIfPresent(String.self, forKey: .codec)
            channels = try? action.decodeIfPresent(Int.self, forKey: .channels)
            bitrateKbps = try? action.decodeIfPresent(Int.self, forKey: .bitrateKbps)
            layout = try? action.decodeIfPresent(String.self, forKey: .layout)
        }
    }

    func encode(to encoder: Encoder) throws {
        var root = encoder.container(keyedBy: Keys.self)
        try root.encodeIfPresent(reason, forKey: .reason)
        var action = root.nestedContainer(keyedBy: ActionKeys.self, forKey: .action)
        try action.encodeIfPresent(kind, forKey: .kind)
        try action.encodeIfPresent(codec, forKey: .codec)
        try action.encodeIfPresent(channels, forKey: .channels)
        try action.encodeIfPresent(bitrateKbps, forKey: .bitrateKbps)
        try action.encodeIfPresent(layout, forKey: .layout)
    }

    /// The "Delivered audio" row value: `"Copy · EAC3 · 6 ch"`,
    /// `"Encode · AAC · 2 ch · 160 kb/s"`, `"None"`; nil when the action is
    /// not one this client can spell. The server's object render of TrueHD
    /// Atmos is named for what it is, never "Dolby Atmos": the objects are
    /// placed on 7.1.4 speakers by the server, not by a Dolby renderer.
    var displayValue: String? {
        if kind == "encode", codec == "pcm_s24le", layout == "7.1.4" {
            return "7.1.4 PCM (object render)"
        }
        func body(_ verb: String) -> String? {
            guard let codec, !codec.isEmpty else { return nil }
            var parts = [verb, codec.uppercased()]
            if let channels, channels > 0 { parts.append("\(channels) ch") }
            if verb == "Encode", let bitrateKbps, bitrateKbps > 0 { parts.append("\(bitrateKbps) kb/s") }
            return parts.joined(separator: " · ")
        }
        switch kind {
        case "copy": return body("Copy")
        case "encode": return body("Encode")
        case "none": return "None"
        default: return nil
        }
    }
}

/// The mapping actually carried by this served generation, not a new fit
/// published during playback. Gain is held-out squared code error removed.
struct DolbyVisionRefitPlaybackReport: Codable {
    var state: String
    var gain: Double?
    var reason: String?

    var label: String? {
        switch state {
        case "fitted":
            guard let gain, gain.isFinite, (0...1).contains(gain) else { return "fitted" }
            return String(format: "fitted, −%.1f%%", gain * 100)
        case "identity":
            return "identity (\(reason ?? "no fitted mapping in this generation"))"
        default: return nil
        }
    }
}

/// Live HLS telemetry used by the web client's playback-info panel and now by
/// the Apple client too. All changing measurements remain optional because a
/// session has not necessarily produced its first segment when first polled.
/// `sent_stream` (docs/API.md §9.7): what the server reports sending for one
/// playback session. Every leaf is optional and carries its basis; an absent
/// key is unknown and is never filled from the source or the player.
///
/// Decoding never throws: a malformed description must not cost the viewer
/// the status or decision that carries it. Unreadable parts decode as absent,
/// and a description without a readable `session` is never drawn.
struct SentStream: Codable, Equatable {
    enum Basis: String, Codable, Equatable { case planned, sampled }

    struct Value<T: Codable & Equatable>: Codable, Equatable {
        let value: T
        let basis: Basis
    }

    struct Session: Codable, Equatable {
        let kind: String
        let id: String
    }

    struct FrameRate: Codable, Equatable {
        let numerator: Int
        let denominator: Int
        var framesPerSecond: Double? {
            numerator > 0 && denominator > 0 ? Double(numerator) / Double(denominator) : nil
        }
    }

    struct Video: Codable, Equatable {
        var action: Value<String>?
        var codec: Value<String>?
        var profile: Value<String>?
        var width: Value<Int>?
        var height: Value<Int>?
        var dynamicRange: Value<String>?
        /// The Dolby Vision profile the sent bytes carry. A copy can still
        /// change it (Profile 7 to 8.1), so it replaces the source's.
        var dolbyVisionProfile: Value<Int>?
        /// Whether the sent HDR10 carries HDR10+ (`copied | carried | generated
        /// | not_carried`), beside `dynamicRange` the way
        /// `dolbyVisionProfile` sits beside a Dolby Vision range.
        var hdr10plus: Value<String>?
        var bitrateBps: Value<Int>?
        var frameRate: Value<FrameRate>?

        init(action: Value<String>? = nil, codec: Value<String>? = nil, profile: Value<String>? = nil,
             width: Value<Int>? = nil, height: Value<Int>? = nil, dynamicRange: Value<String>? = nil,
             dolbyVisionProfile: Value<Int>? = nil, hdr10plus: Value<String>? = nil,
             bitrateBps: Value<Int>? = nil, frameRate: Value<FrameRate>? = nil) {
            self.action = action; self.codec = codec; self.profile = profile
            self.width = width; self.height = height; self.dynamicRange = dynamicRange
            self.dolbyVisionProfile = dolbyVisionProfile; self.hdr10plus = hdr10plus
            self.bitrateBps = bitrateBps; self.frameRate = frameRate
        }

        private enum CodingKeys: String, CodingKey {
            case action, codec, profile, width, height, dynamicRange, dolbyVisionProfile, hdr10plus, bitrateBps, frameRate
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            action = try? c.decodeIfPresent(Value<String>.self, forKey: .action)
            codec = try? c.decodeIfPresent(Value<String>.self, forKey: .codec)
            profile = try? c.decodeIfPresent(Value<String>.self, forKey: .profile)
            width = try? c.decodeIfPresent(Value<Int>.self, forKey: .width)
            height = try? c.decodeIfPresent(Value<Int>.self, forKey: .height)
            dynamicRange = try? c.decodeIfPresent(Value<String>.self, forKey: .dynamicRange)
            dolbyVisionProfile = try? c.decodeIfPresent(Value<Int>.self, forKey: .dolbyVisionProfile)
            hdr10plus = try? c.decodeIfPresent(Value<String>.self, forKey: .hdr10plus)
            bitrateBps = try? c.decodeIfPresent(Value<Int>.self, forKey: .bitrateBps)
            frameRate = try? c.decodeIfPresent(Value<FrameRate>.self, forKey: .frameRate)
        }
    }

    struct Audio: Codable, Equatable {
        var action: Value<String>?
        var sourceIndex: Value<Int>?
        var codec: Value<String>?
        var channels: Value<Int>?
        var bitrateBps: Value<Int>?
        var language: Value<String>?
        /// Object audio the sent track carries; nil when none or unreported.
        var objectAudio: Value<String>?

        init(action: Value<String>? = nil, sourceIndex: Value<Int>? = nil, codec: Value<String>? = nil,
             channels: Value<Int>? = nil, bitrateBps: Value<Int>? = nil, language: Value<String>? = nil,
             objectAudio: Value<String>? = nil) {
            self.action = action; self.sourceIndex = sourceIndex; self.codec = codec
            self.channels = channels; self.bitrateBps = bitrateBps; self.language = language
            self.objectAudio = objectAudio
        }

        private enum CodingKeys: String, CodingKey {
            case action, sourceIndex, codec, channels, bitrateBps, language, objectAudio
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            action = try? c.decodeIfPresent(Value<String>.self, forKey: .action)
            sourceIndex = try? c.decodeIfPresent(Value<Int>.self, forKey: .sourceIndex)
            codec = try? c.decodeIfPresent(Value<String>.self, forKey: .codec)
            channels = try? c.decodeIfPresent(Value<Int>.self, forKey: .channels)
            bitrateBps = try? c.decodeIfPresent(Value<Int>.self, forKey: .bitrateBps)
            language = try? c.decodeIfPresent(Value<String>.self, forKey: .language)
            objectAudio = try? c.decodeIfPresent(Value<String>.self, forKey: .objectAudio)
        }
    }

    var session: Session?
    var rendition: String?
    var packaging: Value<String>?
    var container: Value<String>?
    var video: Video?
    var audio: Audio?

    init(session: Session?, rendition: String? = nil, packaging: Value<String>? = nil,
         container: Value<String>? = nil, video: Video? = nil, audio: Audio? = nil) {
        self.session = session; self.rendition = rendition; self.packaging = packaging
        self.container = container; self.video = video; self.audio = audio
    }

    private enum CodingKeys: String, CodingKey {
        case session, rendition, packaging, container, video, audio
    }

    init(from decoder: Decoder) throws {
        guard let c = try? decoder.container(keyedBy: CodingKeys.self) else { return }
        session = try? c.decodeIfPresent(Session.self, forKey: .session)
        rendition = try? c.decodeIfPresent(String.self, forKey: .rendition)
        packaging = try? c.decodeIfPresent(Value<String>.self, forKey: .packaging)
        container = try? c.decodeIfPresent(Value<String>.self, forKey: .container)
        video = try? c.decodeIfPresent(Video.self, forKey: .video)
        audio = try? c.decodeIfPresent(Audio.self, forKey: .audio)
    }

    /// Any value the server sampled from its own output. The comparison is
    /// labelled "Sent" when one exists and "Planned" otherwise.
    var hasSampledValue: Bool {
        let video: [Basis?] = [self.video?.action?.basis, self.video?.codec?.basis, self.video?.profile?.basis,
                               self.video?.width?.basis, self.video?.height?.basis, self.video?.dynamicRange?.basis,
                               self.video?.dolbyVisionProfile?.basis, self.video?.hdr10plus?.basis, self.video?.bitrateBps?.basis, self.video?.frameRate?.basis]
        let audio: [Basis?] = [self.audio?.action?.basis, self.audio?.codec?.basis, self.audio?.channels?.basis,
                               self.audio?.bitrateBps?.basis, self.audio?.language?.basis]
        return ([packaging?.basis, container?.basis] + video + audio).contains(.sampled)
    }
}

struct PlaybackSessionStatus: Codable {
    var dolbyVisionRefit: DolbyVisionRefitPlaybackReport?
    var activeEncodeMilliRealtime: Int?
    var activeEncodeAgeMs: Int?
    var activeEncodeActiveMs: Int?
    var activeEncodeSegments: Int?
    var activeEncodeCandidateId: String?
    let id: String
    var targetHeight: Int?
    var encoder: String?
    /// Whether the delivered video was tone-mapped from HDR to SDR.
    var toneMapped: Bool?
    /// Explicit CPU tone-map input. `default` provenance is policy, not source
    /// metadata; both stay optional for older servers and non-CPU routes.
    var toneMapPeakNits: Int?
    var toneMapPeakSource: String?
    var speed: Double?
    var recentSpeed: Double?
    var outTimeMs: Int?
    var playlistReady: Bool?
    var progressIdleMs: Int?
    var startupState: String?
    var startupRemainingMs: Int?
    var presentationProgressSeen: Bool?
    var producedEndMs: Int?
    var servedEndMs: Int?
    var stagedBytes: Int?
    var playlistTargetMs: Int?
    var servedRevision: Int?
    var lastSegmentAdvancedIdleMs: Int?
    var nextPublicationInMs: Int?
    var publicationDeadlineRemainingMs: Int?
    var maintenanceState: String?
    var rateEstimateSource: String?
    var estimateActiveSpeed: Double?
    var pauseGraceRemainingMs: Int?
    var retirementReason: String?
    var advertisedBytes: Int?
    var graceBytes: Int?
    var reservedBytes: Int?
    var liveBytes: Int?
    var publishedEndMs: Int?
    var fetchedEndMs: Int?
    var fetchedSegment: Int?
    var firstRetainedSegment: Int?
    var playlistShape: String?
    var controlDemand: String?
    var reportedPositionMs: Int?
    var clientRunwayMs: Int?
    var renderState: String?
    var serverReadyState: String?
    var serverReadyAnchorMs: Int?
    var serverReadyEndMs: Int?
    var serverReadySeconds: Double?
    var serverNextReadyStartMs: Int?
    var serverNextReadyEndMs: Int?
    var productionPolicy: String?
    var productionAheadSeconds: Int?
    var productionTargetSeconds: Int?
    var producerState: String?
    /// VOD arm: the session holds an admitted place in the title store (docs/API.md §9.5).
    var admitted: Bool?
    var aheadSeconds: Int?
    var aheadBytes: Int?
    var holdReason: String?
    var resumeBelowSeconds: Int?
    var resumeBelowBytes: Int?
    var deliveredBytes: Int?
    var deliveredBps: Int?
    var deliveredIdleMs: Int?
    var httpWaitCount: Int?
    var httpWaitOldestMs: Int?
    var httpWaitSegment: Int?
    var statusGeneratedUnixMs: Int?
    var readrate: Double?
    var suspended: Bool?
    var suspendCount: Int?
    var lastRequest: String?
    var idleSeconds: Int?
    /// What this session sends (§9.7). Matched to the attached session before use.
    var sentStream: SentStream?
}

// MARK: - Sign in with another device (docs/features/DEVICE-SIGN-IN.md)

struct DeviceSignInStartRequest: Codable {
    let device: String
    /// Offers the request to signed-in devices on the same home network.
    var nearby: Bool = true
}

struct DeviceSignInStart: Codable {
    let id: String
    let code: String
    /// Stays on this device: it alone redeems the approval.
    let secret: String
    let expiresIn: Int
    let interval: Int
    /// Present only when the server can prompt nearby devices for this
    /// request: the number a person picks there.
    var match: Int?
}

struct DeviceSignInPollRequest: Codable {
    let secret: String
}

struct DeviceSignInPoll: Codable {
    /// `pending`, `scanned`, `approved`, `denied` or `expired`.
    let status: String
    var expiresIn: Int?
    var token: String?
    var user: User?
}

struct DeviceSignInClaimRequest: Codable {
    let code: String
}

struct DeviceSignInClaim: Codable, Equatable, Identifiable {
    let id: String
    var device: String?
    var address: String?
    let sameNetwork: Bool
    let expiresIn: Int
}

/// A waiting device this one may be asked about. It names no address.
struct DeviceSignInNearbyRequest: Codable, Equatable {
    let id: String
    var device: String?
    let expiresIn: Int
    /// The new device's number and two decoys, ascending.
    let choices: [Int]
}

struct DeviceSignInNearbyList: Codable, Equatable {
    let requests: [DeviceSignInNearbyRequest]
    /// Seconds until the next look; nil means this address is never prompted.
    var pollAfter: Int?
}

struct DeviceSignInNumberRequest: Codable {
    let number: Int
}

// MARK: - Request bodies

struct LoginRequest: Codable {
    let username: String
    let password: String
    var device: String = "Apple"
}

/// Body for `POST /files/{id}/hls/sessions`. Optionals encode as absent
/// (synthesized Codable uses `encodeIfPresent`), which matters for `height`:
/// omitting it selects the server's Auto rung — the rung depends on which
/// encoder wins, and only the create response knows that — so this client
/// never names a height at all.
struct MediaIntentSelection: Codable, Equatable {
    var quality: QualitySelection
    var codec: CodecPolicy
    var dynamicRange: DynamicRangePolicy
    var audioTrack: Int?
    var audioOffsetMs: Int
    var subtitles: SubtitleSelection
}

struct MediaIntentEnvelope: Codable {
    var lifetimeId: String
    var recipeRevision: UInt64
    var destinationRevision: UInt64
    var transportRevision: UInt64
    var selection: MediaIntentSelection
}

/// Per-playback overrides of server settings. `retainOutput == false` means
/// this playback queues no complete-output preparation and keeps no rolling
/// output. Only ever sent as false; absent follows the server setting.
struct SessionOverrides: Codable, Equatable {
    var retainOutput: Bool?
}

/// Body for `POST /hls/{session_id}/retain-output` (off-only).
struct RetainOutputRequest: Codable, Equatable {
    var retainOutput: Bool = false
}

struct CreateSessionRequest: Codable {
    var intent: MediaIntentEnvelope? = nil
    /// Stable for one player instance; supersession is keyed by it.
    let playbackId: String
    /// Fresh per attempt: makes a replayed create return the same session
    /// instead of spawning a second encoder.
    var requestId: String? = UUID().uuidString
    /// Where this start sits in the control ordering. A seek storm asks for a
    /// session per destination; this is what orders those asks against the
    /// destination the client has since settled on, so the server can refuse
    /// to produce one the viewer has already scrolled past. Absent before the
    /// first exchange — there is no earlier ask to be stale against, and
    /// absent means *do the work*.
    var controlSequence: UInt64?
    /// The exact session a typed recovery steps down from. Required together
    /// with `reopenReason`; ordinary seeks and track changes omit both.
    var previousSessionId: String?
    /// Why this create replaces its predecessor. `"stall"` is the only value
    /// the server accepts, and an unknown one is a client error.
    var reopenReason: String?
    var height: Int?
    /// Whether the VIEWER chose Auto quality — a different question from
    /// "does this body carry a `height`". A subtitle burn posts the source
    /// height as a promise about the output with no opinion about the quality
    /// menu, and without this field the server would read that promise as a
    /// sticky manual pick and never step the session down.
    var qualityAuto: Bool?
    var start: Double?
    var audio: Int?
    /// A bitmap or styled-text subtitle the server must draw into the video.
    var subtitleBurn: Int?
    /// The viewer says picture subtitles are authored for HDR. Sent without a
    /// burn too: the server can switch this playback to one later.
    var subtitleBurnPq: Bool?
    /// True only when the selected plan already delivers SDR. This lets an
    /// HDR source keep a forced bitmap subtitle on an existing tone-map
    /// without authorizing an HDR delivery to be silently downgraded.
    var subtitleBurnSDR: Bool?
    /// Ask for an HLS master containing native WebVTT subtitle renditions.
    var nativeSubtitles: Bool?
    /// The initial native media-selection option. It does not alter video.
    var subtitle: Int?
    /// Copy the source video into HLS untouched (the remux plan).
    var copy: Bool?
    /// With `copy`: re-encode the audio the client can't take.
    var aac: Bool?
    /// Retain a source profile the server already decided this AVPlayer can
    /// decode. Omitted/false remains the safe legacy behavior.
    var preserveDolbyVision: Bool?
    /// Request the HDR10 transcode rung only when this title's decision chose
    /// it. The caps document is permission; it is not a per-title request.
    var hdr10: Bool?
    /// The exact capability snapshot used for `/decision`. Repeating it here
    /// lets the server derive the plan again instead of trusting the DV/HDR
    /// echo above.
    var caps: DeviceCaps?
    /// Immutable film-addressed HLS is the only supported presentation.
    /// Every request states it so an older server cannot silently choose the
    /// removed growing live playlist.
    var presentation: String = "vod"
    /// AVPlayer's device-specific first-byte measurement is still pending;
    /// the server's measured conservative default applies until then.
    var blockBudgetSecs: Double?
    /// Per-playback overrides; nil unless the viewer turned a switch off.
    var overrides: SessionOverrides?
}

struct ProgressRequest: Codable {
    let positionMs: Int
    var durationMs: Int?
    var recordedAt: Int? = nil
    var method: String? = nil

    init(positionMs: Int, durationMs: Int? = nil, recordedAt: Int? = nil, method: String? = nil) {
        self.positionMs = positionMs
        self.durationMs = durationMs
        self.recordedAt = recordedAt
        self.method = recordedAt == nil ? method : nil
    }
}

import Foundation

// The playback info contract as this client carries it: pages, session kinds,
// summary places and the field list of `tests/playback/playback-info-fields.json`
// (docs/clients/PLAYBACK-INFO-DESIGN.md §2 and §5). The list is hand-written;
// `testPlaybackInfoRowsMatchTheSharedFieldList` holds it to the fixture.

/// The six pages, in the order every client draws them.
enum PlaybackInfoPage: String, CaseIterable, Identifiable, Codable {
    case overview, picture, audio, health, live, diagnostics

    var id: Self { self }

    /// The contract's page label.
    var label: String {
        switch self {
        case .overview: return "Overview"
        case .picture: return "Picture"
        case .audio: return "Audio and subtitles"
        case .health: return "Playback health"
        case .live: return "Live TV"
        case .diagnostics: return "Diagnostics"
        }
    }

    /// The tab row's short name (design §3: Overview, Picture, Audio, Health, Live, Diagnostics).
    var tabLabel: String {
        switch self {
        case .overview: return "Overview"
        case .picture: return "Picture"
        case .audio: return "Audio"
        case .health: return "Health"
        case .live: return "Live"
        case .diagnostics: return "Diagnostics"
        }
    }

    /// A topic page holds readings of its own; Overview and Diagnostics do not.
    var isTopic: Bool { self != .overview && self != .diagnostics }
}

/// Session kinds of the contract's `applies_to`.
enum PlaybackSessionKind: String, CaseIterable, Codable {
    case directPlay = "D"
    case directStream = "R"
    case transcode = "T"
    case cachedTranscode = "C"
    case liveTv = "L"
    case offline = "O"

    /// Whether a server session (and its status) can exist for this kind.
    var hasServerSession: Bool { self != .directPlay && self != .offline }
}

/// Where a field may repeat outside its home page.
enum PlaybackSummaryPlace: String, Codable {
    case overview, strip
}

/// The Diagnostics groups, in page order.
enum PlaybackDiagnosticsGroup: String, CaseIterable, Codable {
    case session = "Session"
    case player = "Player"
    case production = "Production"
    case readyWindow = "Ready window"
    case requests = "Requests and delivery"
    case surface = "Surface"
    case preparedSwitch = "Prepared switch"
    case dataAvailability = "Data availability"
}

/// One contract field as this client carries it.
struct ApplePlaybackInfoField: Identifiable, Equatable {
    let id: String
    let label: String
    let home: PlaybackInfoPage
    let group: PlaybackDiagnosticsGroup?
    let appliesTo: Set<PlaybackSessionKind>
    let summary: Set<PlaybackSummaryPlace>
    let foldsInto: String?
    /// The contract's `sub_rows` labels, in order; empty for a plain row.
    let subRows: [String]
    /// False when the contract's `available_on` leaves Apple out: this
    /// client cannot measure the field, so it is never drawn and, where it
    /// would sit on a reading page, it is listed under Data availability.
    let measuredHere: Bool
    /// One of the contract's `planned_fields` (the Live TV readings).
    let planned: Bool

    init(
        _ id: String,
        _ label: String,
        _ home: PlaybackInfoPage,
        _ group: PlaybackDiagnosticsGroup? = nil,
        kinds: String,
        summary: Set<PlaybackSummaryPlace> = [],
        foldsInto: String? = nil,
        subRows: [String] = [],
        measuredHere: Bool = true,
        planned: Bool = false
    ) {
        self.id = id
        self.label = label
        self.home = home
        self.group = group
        self.appliesTo = Set(kinds.compactMap { PlaybackSessionKind(rawValue: String($0)) })
        self.summary = summary
        self.foldsInto = foldsInto
        self.subRows = subRows
        self.measuredHere = measuredHere
        self.planned = planned
    }

    func applies(to kind: PlaybackSessionKind) -> Bool { appliesTo.contains(kind) }
}

/// Every contract field, in fixture order, then the planned Live TV fields.
let applePlaybackInfoFields: [ApplePlaybackInfoField] = [
    .init("method", "Method", .overview, kinds: "DRTCLO", summary: [.strip]),
    .init("playback_mode", "Playback mode", .diagnostics, .session, kinds: "DRTCL", measuredHere: false),
    .init("position", "Position", .diagnostics, .session, kinds: "DRTCLO"),
    .init("reason", "Reason", .overview, kinds: "DRTCLO"),
    .init("build", "Build", .diagnostics, .session, kinds: "DRTCLO"),
    .init("transport", "Transport", .diagnostics, .session, kinds: "DRTCLO"),
    .init("file_id", "File ID", .diagnostics, .session, kinds: "DRTCO"),
    .init("session", "Session", .diagnostics, .session, kinds: "DRTCL"),
    .init("switched", "Switched", .diagnostics, .session, kinds: "TCL", measuredHere: false),
    .init("source_video", "Original video", .picture, kinds: "DRTCLO", summary: [.overview]),
    .init("source_resolution", "Source frame", .picture, kinds: "DRTCLO", summary: [.overview]),
    .init("source_pixel_aspect", "Source pixel aspect", .picture, kinds: "DRTCLO"),
    .init("source_display_aspect", "Source display aspect", .picture, kinds: "DRTCLO"),
    .init("source_bitrate", "Source bitrate", .picture, kinds: "DRTCLO"),
    .init("container", "Container", .picture, kinds: "DRTCLO"),
    .init("source_audio", "Source audio track", .audio, kinds: "DRTCLO", summary: [.overview]),
    .init("source_file", "File", .diagnostics, .session, kinds: "DRTC", measuredHere: false),
    .init("av_offset", "AV offset", .diagnostics, .player, kinds: "DRTCLO"),
    .init("decode_resolution", "Player display size", .picture, kinds: "DRTCLO", summary: [.overview, .strip]),
    .init("stream_frame", "Stream frame", .picture, kinds: "RTCL", summary: [.overview]),
    .init("stream_pixel_aspect", "Stream pixel aspect", .picture, kinds: "RTCL"),
    .init("frame_comparison", "Frame comparison", .picture, kinds: "RTCL"),
    .init("aspect_comparison", "Aspect comparison", .picture, kinds: "RTCL"),
    .init("stream_format", "Stream format", .picture, kinds: "RTCL", summary: [.overview]),
    .init("device_audio", "Device audio output", .audio, kinds: "DRTCLO"),
    .init("delivered_audio", "Delivered audio", .audio, kinds: "DRTCL", summary: [.overview, .strip]),
    .init("dynamic_range", "Dynamic range", .picture, kinds: "DRTCLO", summary: [.overview, .strip]),
    .init("enhancement", "Enhancement", .picture, kinds: "DRTC"),
    .init("dv_metadata", "Dolby Vision metadata", .picture, kinds: "DRTC",
          subRows: ["In the file", "Applied by Cinema", "Left for the display"]),
    .init("display_target", "Display target", .picture, kinds: "TC",
          subRows: ["Reported peak", "Mapped for", "Title peak"]),
    .init("hdr10plus_metadata", "HDR10+ metadata", .picture, kinds: "DRTC",
          subRows: ["Delivered", "For the display"]),
    .init("dv_refit", "F+ curves", .picture, kinds: "RTC"),
    .init("decode_audio", "Stream audio track", .audio, kinds: "DRTCLO", summary: [.overview]),
    .init("frames", "Frames", .health, kinds: "DRTCL", measuredHere: false),
    .init("frame_rate", "Frame rate", .picture, kinds: "DRTCL", measuredHere: false),
    .init("player_state", "Player state", .overview, kinds: "DRTCLO"),
    .init("waiting_reason", "Waiting reason", .diagnostics, .player, kinds: "DRTCLO"),
    .init("caption_placement", "Caption placement", .diagnostics, .player, kinds: "DRTC"),
    .init("decoder", "Decoder", .diagnostics, .player, kinds: "DRTCLO", measuredHere: false),
    .init("tunnelling", "Tunnelling", .diagnostics, .player, kinds: "DRTCLO", measuredHere: false),
    .init("display_output", "Display output", .diagnostics, .player, kinds: "DRTCLO", measuredHere: false),
    .init("display_hdr", "Display HDR support", .diagnostics, .player, kinds: "DRTCLO", measuredHere: false),
    .init("stalls", "Buffering interruptions", .health, kinds: "DRTCL", summary: [.overview]),
    .init("finding", "Playback finding", .health, kinds: "DRTC", summary: [.overview], measuredHere: false),
    .init("subtitles", "Subtitles", .audio, kinds: "DRTCLO", summary: [.overview]),
    .init("server_ready", "Ready on server", .health, kinds: "RTCL"),
    .init("ready_state", "Ready state", .health, kinds: "RTCL", foldsInto: "server_ready"),
    .init("ready_anchor", "Ready anchor", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("ready_end", "Ready end", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("later_ready", "Later ready", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("http_wait", "HTTP wait", .diagnostics, .requests, kinds: "RTCL"),
    .init("client_loaded", "Buffered on device", .health, kinds: "DRTCL", summary: [.overview, .strip]),
    .init("presentation", "Presentation", .diagnostics, .player, kinds: "DRTCLO", foldsInto: "player_state"),
    .init("presentation_age", "Last advance", .diagnostics, .player, kinds: "DRTCLO"),
    .init("delivery_rate", "Server response rate", .diagnostics, .requests, kinds: "RTCL"),
    .init("delivered", "Server responses completed", .diagnostics, .requests, kinds: "RTCL"),
    .init("delivery_idle", "Delivery idle", .diagnostics, .requests, kinds: "RTCL"),
    .init("status_age", "Status sample age", .diagnostics, .requests, kinds: "RTCL"),
    .init("observed_rate", "Observed download rate", .health, kinds: "DRTCL", summary: [.strip]),
    .init("stream_rate", "Stream rate", .health, kinds: "DRTCL"),
    .init("transferred", "Transferred", .diagnostics, .player, kinds: "DRTCL"),
    .init("requests", "Requests", .diagnostics, .player, kinds: "DRTCL"),
    .init("started_in", "Started in", .health, kinds: "DRTCL"),
    .init("status", "Server state", .health, kinds: "RTCL"),
    .init("encoder", "Encoder", .health, kinds: "TCL"),
    .init("encode_speed", "Encode speed", .health, kinds: "TCL"),
    .init("production_actual", "Production actual", .diagnostics, .production, kinds: "TL"),
    .init("production_target", "Production target", .diagnostics, .production, kinds: "TL"),
    .init("producer_state", "Producer", .diagnostics, .production, kinds: "TL"),
    .init("fetch_reserve", "Fetch reserve", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("ahead_bytes", "Fetch reserve bytes", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("produced", "Produced", .diagnostics, .production, kinds: "TL"),
    .init("pacing", "Pacing", .diagnostics, .production, kinds: "TL"),
    .init("held", "Held", .health, kinds: "RTCL", foldsInto: "status"),
    .init("hold_reason", "Hold reason", .health, kinds: "RTCL", foldsInto: "status"),
    .init("suspend_count", "Suspend count", .diagnostics, .production, kinds: "TL"),
    .init("demand_window", "Demand window", .diagnostics, .requests, kinds: "RTCL", measuredHere: false),
    .init("request_idle", "Request idle", .diagnostics, .requests, kinds: "RTCL"),
    .init("last_request", "Last request", .diagnostics, .requests, kinds: "RTCL"),
    .init("playlist", "Playlist", .diagnostics, .requests, kinds: "RTCL"),
    .init("published_end", "Published end", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("fetched_end", "Fetched end", .diagnostics, .readyWindow, kinds: "RTCL"),
    .init("control", "Control", .diagnostics, .session, kinds: "DRTCL"),
    .init("surface_kind", "Surface", .diagnostics, .surface, kinds: "DRTCLO"),
    .init("surface_class", "Fault", .diagnostics, .surface, kinds: "DRTCLO"),
    .init("surface_source", "Source", .diagnostics, .surface, kinds: "DRTCLO"),
    .init("surface_ids", "Attached/intent", .diagnostics, .surface, kinds: "DRTCLO"),
    .init("surface_history", "History", .diagnostics, .surface, kinds: "DRTCLO"),
    .init("switch_frames", "Frames at the switch", .diagnostics, .preparedSwitch, kinds: "DRTCL"),
    .init("switch_audio", "Audio at the switch", .diagnostics, .preparedSwitch, kinds: "DRTCL"),
    .init("switch_visible_in", "Tap to new quality", .diagnostics, .preparedSwitch, kinds: "DRTCL"),
    // planned_fields: the Live TV page's readings.
    .init("live_edge", "Live edge", .live, kinds: "L", summary: [.overview], planned: true),
    .init("reception_strength", "Signal strength", .live, kinds: "L", planned: true),
    .init("reception_quality", "Signal quality", .live, kinds: "L", summary: [.overview], planned: true),
    .init("reception_symbol_quality", "Symbol quality", .live, kinds: "L", planned: true),
]

extension ApplePlaybackInfoField {
    static func named(_ id: String) -> ApplePlaybackInfoField? {
        applePlaybackInfoFields.first { $0.id == id }
    }
}

// MARK: - Stored setting

/// The four stored values of PLAYER-INPUT-CONTRACT.md §7. They keep their raw
/// values; what each opens is design §3 "Stored setting".
enum PlaybackStatsMode: String, CaseIterable, Identifiable {
    case mini
    case standard
    case details
    case debug

    var id: Self { self }

    static let defaultsKey = "plurx.playbackInfoMode"
    /// The last topic page visited, for `details` ("Details opens the last
    /// topic visited"). An additive key beside the four stored values.
    static let topicDefaultsKey = "plurx.playbackInfoTopic"

    static func persisted(_ defaults: UserDefaults = .standard) -> Self {
        guard let raw = defaults.string(forKey: defaultsKey), let mode = Self(rawValue: raw) else { return .standard }
        return mode
    }

    static func persistedTopic(_ defaults: UserDefaults = .standard) -> PlaybackInfoPage? {
        defaults.string(forKey: topicDefaultsKey).flatMap(PlaybackInfoPage.init(rawValue:)).flatMap { $0.isTopic ? $0 : nil }
    }

    /// What the stored value opens. `pinsStrip` is true only where the strip
    /// may be pinned by a stored preference (pointer and touch surfaces).
    struct Opening: Equatable {
        let panelOpen: Bool
        let page: PlaybackInfoPage
        let pinsStrip: Bool
    }

    /// Design §3: Compact pins the strip on touch; on televisions it opens
    /// Overview and pins nothing. Overview opens Overview, Details the last
    /// topic visited (Overview if the session has no such page), Diagnostics
    /// opens Diagnostics. Live TV always opens on Overview.
    func opening(television: Bool, live: Bool, lastTopic: PlaybackInfoPage?,
                 available: [PlaybackInfoPage]) -> Opening {
        if live { return Opening(panelOpen: true, page: .overview, pinsStrip: false) }
        switch self {
        case .mini:
            return television
                ? Opening(panelOpen: true, page: .overview, pinsStrip: false)
                : Opening(panelOpen: false, page: .overview, pinsStrip: true)
        case .standard:
            return Opening(panelOpen: true, page: .overview, pinsStrip: false)
        case .details:
            let page = lastTopic.flatMap { available.contains($0) ? $0 : nil } ?? .overview
            return Opening(panelOpen: true, page: page, pinsStrip: false)
        case .debug:
            return Opening(panelOpen: true, page: .diagnostics, pinsStrip: false)
        }
    }

    /// Stores where the viewer now is, so the next open lands there: the
    /// mode for the page and, for a topic page, the topic. Returns the mode.
    @discardableResult
    static func remember(page: PlaybackInfoPage, defaults: UserDefaults = .standard) -> Self {
        let mode = stored(forPage: page)
        defaults.set(mode.rawValue, forKey: defaultsKey)
        if page.isTopic { defaults.set(page.rawValue, forKey: topicDefaultsKey) }
        return mode
    }

    /// Stores Compact: the viewer pinned the strip on a touch surface.
    /// Televisions never store it.
    @discardableResult
    static func rememberCompact(defaults: UserDefaults = .standard) -> Self {
        defaults.set(Self.mini.rawValue, forKey: defaultsKey)
        return .mini
    }

    /// The value that describes a page.
    static func stored(forPage page: PlaybackInfoPage) -> Self {
        switch page {
        case .overview: return .standard
        case .diagnostics: return .debug
        default: return .details
        }
    }
}

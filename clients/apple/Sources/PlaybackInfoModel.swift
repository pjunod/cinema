import Foundation

// The page model (docs/clients/PLAYBACK-INFO-DESIGN.md §2): one document built
// from the field list and a session's readings, shared by the on-demand
// player and Live TV and by every device class. A surface changes container
// and navigation, never content; nothing here knows which surface draws it.

/// A status told by glyph, word and colour role together (design §3.1).
enum PlaybackInfoTone: Equatable {
    case neutral, ok, info, warn, danger
}

/// One reading of one field.
struct PlaybackInfoReading: Equatable {
    var value: String
    var note: String? = nil
    /// Secondary lines under the value (sub-rows, per-enhancement lines).
    var lines: [String] = []
    var tone: PlaybackInfoTone = .neutral
    /// SF Symbol carried with a status word; status is never colour alone.
    var symbol: String? = nil
    /// Set when the sample is older than its refresh interval (stale).
    var ageSeconds: Int? = nil
    /// A completed producer keeps its last sample, labelled final.
    var final = false

    /// The value as a row draws it, with its age or final mark.
    var display: String {
        var text = value
        if final { text += " · final" }
        if let ageSeconds { text += " · \(ageSeconds) s ago" }
        return text
    }
}

/// Why a reading that should exist does not (Data availability).
enum PlaybackInfoAbsence: Equatable {
    /// Expected and not arrived yet: no row and nothing listed.
    case pending
    /// This client or the server cannot measure it.
    case unsupported(String)
    /// The request for it failed.
    case failed(String)

    var reason: String? {
        switch self {
        case .pending: return nil
        case .unsupported(let reason), .failed(let reason): return reason
        }
    }
}

/// The header's state (design §2.1, §4).
enum PlaybackInfoState: Equatable {
    case playing
    case paused
    case starting(elapsedSeconds: Int, awaiting: String?)
    case buffering
    case failed(String?)
    case ended

    var word: String {
        switch self {
        case .playing: return "Playing"
        case .paused: return "Paused"
        case .starting(let elapsed, _): return elapsed >= 1 ? "Starting · \(elapsed) s" : "Starting"
        case .buffering: return "Buffering"
        case .failed: return "Failed"
        case .ended: return "Ended"
        }
    }

    var symbol: String {
        switch self {
        case .playing: return "play.fill"
        case .paused: return "pause.fill"
        case .starting: return "clock"
        case .buffering: return "exclamationmark.triangle.fill"
        case .failed: return "xmark.octagon.fill"
        case .ended: return "stop.fill"
        }
    }

    var tone: PlaybackInfoTone {
        switch self {
        case .playing: return .ok
        case .paused, .ended: return .neutral
        case .starting, .buffering: return .warn
        case .failed: return .danger
        }
    }

    var isStarting: Bool { if case .starting = self { return true } else { return false } }
}

// MARK: - Source and Sent comparison

/// The typed source facts the comparison's Source column is drawn from.
struct PlaybackSourceFacts: Equatable {
    var width: Int?
    var height: Int?
    /// `dolby_vision | hdr10 | hlg | sdr` or the decision's `hdr` word.
    var dynamicRange: String?
    var dolbyVisionProfile: Int?
    /// The source file is HDR10+ (its rich label says so; the coarse
    /// `dynamicRange` is just `hdr10`).
    var hdr10Plus: Bool = false
    var videoCodec: String?
    var videoProfile: String?
    var bitrateBps: Int?
    var frameRate: Double?
    var container: String?
    var audioCodec: String?
    var audioChannels: Int?
    var audioBitrateBps: Int?
    var audioLanguage: String?
    var audioTitle: String?
    /// The selected track's `object_audio`.
    var audioObjects: String?
}

/// What identifies the session being played, so a description from any
/// other session, rendition or audio selection is discarded.
struct SentStreamKey: Equatable {
    let kind: String
    let id: String
    var rendition: String? = nil
    var audioSourceIndex: Int? = nil

    /// The description if it belongs to this session, else nil. A late answer
    /// from a previous session is never drawn (design §2.7). Its `audio` is
    /// dropped when it describes a track other than the selected one.
    func accept(_ description: SentStream?) -> SentStream? {
        guard let description, let session = description.session,
              session.kind == kind, session.id == id else { return nil }
        if let rendition, let theirs = description.rendition, theirs != rendition { return nil }
        // `audio` describes the master's default soundtrack; when the player
        // selected another track only the audio description is dropped.
        var accepted = description
        if let audioSourceIndex, let theirs = description.audio?.sourceIndex?.value,
           theirs != audioSourceIndex { accepted.audio = nil }
        return accepted
    }

    /// The rendition a split HLS presentation is playing, from the variant
    /// playlist the player last fetched: the master names each child
    /// `video/{rendition_id}/index.m3u8` with the id `sent_stream.rendition`
    /// carries. Nil for a single-rendition playlist, whose URI names none, so
    /// the check is skipped rather than guessed.
    static func rendition(fromVariantURI uri: String?) -> String? {
        guard let uri, let path = URLComponents(string: uri)?.path else { return nil }
        let parts = path.split(separator: "/")
        guard parts.count >= 3, parts[parts.count - 1] == "index.m3u8", parts[parts.count - 3] == "video" else { return nil }
        let id = parts[parts.count - 2]
        guard id.count == 64, id.allSatisfy({ $0.isHexDigit && !$0.isUppercase }) else { return nil }
        return String(id)
    }
}

/// One row of a comparison: label, the source value, the sent value.
struct PlaybackComparisonRow: Equatable, Identifiable {
    let label: String
    let source: String?
    let sent: String?
    /// Both sides are known and differ.
    var changed: Bool {
        guard let source, let sent else { return false }
        return source != sent
    }
    var id: String { label }
}

/// The Source and Sent (or Planned) comparison of one page (design §2.2, §2.3).
struct PlaybackComparison: Equatable {
    enum Provenance: Equatable {
        /// Direct play or download: the file itself, one column.
        case fileUnchanged
        /// No description of what is sent (before the first status, an older
        /// server, a failed poll with no earlier sample, another soundtrack):
        /// the source alone, one column, nothing claimed about the plan.
        case sourceOnly
        case planned
        case sent

        var columnTitle: String {
            switch self {
            case .fileUnchanged: return "File, sent unchanged"
            case .sourceOnly: return "Source"
            case .planned: return "Planned"
            case .sent: return "Sent"
            }
        }

        /// One column: there is nothing to compare the source with.
        var singleColumn: Bool { self == .fileUnchanged || self == .sourceOnly }

        /// The provenance line (design §2.2). None without a second column.
        var line: String? {
            switch self {
            case .fileUnchanged, .sourceOnly: return nil
            case .planned: return "Planned: the server's plan; no sample yet"
            case .sent: return "Sent: reported by the server for this session"
            }
        }
    }

    let provenance: Provenance
    let rows: [PlaybackComparisonRow]
    /// Audio only: the track is copied, so Sent reads "Original track".
    var originalTrack = false
    /// Picture only: the server copies the video track.
    var copied = false

    var changed: Bool { rows.contains(where: \.changed) }

    /// The source rows alone, or nil when there are none.
    fileprivate static func single(_ provenance: Provenance, _ sourceRows: [(String, String?)]) -> PlaybackComparison? {
        let rows = sourceRows.compactMap { label, value in
            value.map { PlaybackComparisonRow(label: label, source: $0, sent: nil) }
        }
        return rows.isEmpty ? nil : PlaybackComparison(provenance: provenance, rows: rows)
    }
}

enum PlaybackInfoFormat {
    static func bitrate(_ bits: Int) -> String {
        let megabits = Double(bits) / 1_000_000
        if megabits < 1 { return String(format: "%.0f kb/s", Double(bits) / 1_000) }
        if megabits < 10 { return String(format: "%.1f Mb/s", megabits) }
        return String(format: "%.0f Mb/s", megabits)
    }

    static func resolution(_ width: Int?, _ height: Int?) -> String? {
        guard let width, let height, (1...16_384).contains(width), (1...16_384).contains(height) else { return nil }
        return "\(width)×\(height)"
    }

    static func frameRate(_ fps: Double?) -> String? {
        guard let fps, fps.isFinite, fps > 0 else { return nil }
        let rounded = (fps * 1000).rounded() / 1000
        return rounded == rounded.rounded() ? String(format: "%.0f fps", rounded) : String(format: "%.3f fps", rounded)
    }

    static func channels(_ count: Int?) -> String? {
        switch count {
        case nil: return nil
        case 1: return "Mono"
        case 2: return "Stereo"
        case 6: return "5.1"
        case 8: return "7.1"
        case let count?: return count > 0 ? "\(count) ch" : nil
        }
    }

    /// ffmpeg codec names as viewers know them.
    static func codec(_ raw: String?) -> String? {
        guard let raw = raw?.trimmingCharacters(in: .whitespaces), !raw.isEmpty else { return nil }
        switch raw.lowercased() {
        case "h264", "avc", "avc1": return "H.264"
        case "hevc", "h265", "hvc1", "hev1": return "HEVC"
        case "av1": return "AV1"
        case "vp9": return "VP9"
        case "mpeg2video": return "MPEG-2"
        case "aac": return "AAC"
        case "ac3": return "AC-3"
        case "eac3": return "E-AC-3"
        case "truehd": return "TrueHD"
        case "dts": return "DTS"
        case "flac": return "FLAC"
        case "opus": return "Opus"
        case "mp3": return "MP3"
        default: return raw.uppercased()
        }
    }

    static func profile(_ raw: String?) -> String? {
        guard let raw = raw?.trimmingCharacters(in: .whitespaces), !raw.isEmpty else { return nil }
        switch raw.lowercased() {
        case "main10", "main 10": return "Main 10"
        case "main": return "Main"
        case "high": return "High"
        default: return raw
        }
    }

    static func dynamicRange(_ raw: String?, dolbyVisionProfile: Int? = nil) -> String? {
        guard let raw = raw?.lowercased(), !raw.isEmpty else { return nil }
        switch raw {
        case "dolby_vision", "dv", "dovi", "dolby vision":
            return dolbyVisionProfile.map { "Dolby Vision \($0 == 8 ? "8.1" : String($0))" } ?? "Dolby Vision"
        case "hdr10": return "HDR10"
        case "hdr10+", "hdr10plus": return "HDR10+"
        case "hlg": return "HLG"
        case "sdr": return "SDR"
        default: return raw.uppercased()
        }
    }

    static func container(_ raw: String?) -> String? {
        guard let raw = raw?.lowercased(), !raw.isEmpty else { return nil }
        switch raw {
        case "matroska", "mkv", "matroska,webm": return "Matroska"
        case "mp4", "mov,mp4,m4a,3gp,3g2,mj2", "mov": return "MP4"
        case "fmp4": return "fMP4"
        case "mpegts", "ts": return "MPEG-TS"
        case "webm": return "WebM"
        default: return raw.uppercased()
        }
    }

    static func language(_ raw: String?) -> String? {
        guard let raw = raw?.trimmingCharacters(in: .whitespaces), !raw.isEmpty else { return nil }
        if let name = Locale(identifier: "en").localizedString(forLanguageCode: raw) { return name }
        return raw.uppercased()
    }

    /// A short picture name: "4K Dolby Vision 7", "1080p HDR10".
    static func shortPicture(width: Int?, height: Int?, range: String?) -> String? {
        var parts = [String]()
        if let height, height > 0 {
            let w = width ?? 0
            if w >= 3_800 || height >= 2_100 { parts.append("4K") } else { parts.append("\(height)p") }
        }
        if let range { parts.append(range) }
        return parts.isEmpty ? nil : parts.joined(separator: " ")
    }
}

extension PlaybackComparison {
    /// The Picture comparison. `sent` must already be accepted for this
    /// session. A copied track draws the source's value for whatever the copy
    /// carries no value for, and its own where it carries one.
    static func picture(kind: PlaybackSessionKind, source: PlaybackSourceFacts,
                        sent: SentStream?) -> PlaybackComparison? {
        // `hdr10plus` sits beside `dynamic_range` as `dolby_vision_profile`
        // does: the grade stays HDR10 and the attribute decides the mark. The
        // source spells HDR10+ only beside an answer, so a description
        // without one (an older server, a shared session, a re-encode that
        // has not reported) compares HDR10 with HDR10, as it always did.
        let sentPlus = DynamicRange.hdr10PlusDelivery(sent?.video?.hdr10plus?.value)
        let sourceRange = PlaybackInfoFormat.dynamicRange(source.dynamicRange, dolbyVisionProfile: source.dolbyVisionProfile)
            .map { $0 == "HDR10" && source.hdr10Plus && sentPlus != nil ? "HDR10+" : $0 }
        let sourceCodec = [PlaybackInfoFormat.codec(source.videoCodec), PlaybackInfoFormat.profile(source.videoProfile)]
            .compactMap { $0 }.joined(separator: " ")
        let sourceRows: [(String, String?)] = [
            ("Resolution", PlaybackInfoFormat.resolution(source.width, source.height)),
            ("Range", sourceRange),
            ("Codec", sourceCodec.isEmpty ? nil : sourceCodec),
            ("Bitrate", source.bitrateBps.map(PlaybackInfoFormat.bitrate)),
            ("Frame rate", PlaybackInfoFormat.frameRate(source.frameRate)),
            ("Container", PlaybackInfoFormat.container(source.container)),
        ]
        let fileUnchanged = kind == .directPlay || kind == .offline || sent?.packaging?.value == "file"
        if fileUnchanged { return single(.fileUnchanged, sourceRows) }
        // No description for this session: the Sent column is absent, not
        // borrowed from the source or the player.
        guard let sent else { return single(.sourceOnly, sourceRows) }
        let video = sent.video
        let copy = video?.action?.value == "copy"
        func pick(_ own: String?, _ sourceValue: String?) -> String? { own ?? (copy ? sourceValue : nil) }
        let sentResolution = pick(PlaybackInfoFormat.resolution(video?.width?.value, video?.height?.value), sourceRows[0].1)
        // A copy can still change the range (Dolby Vision stripped to its HDR10
        // base, Profile 7 to 8.1): a sent range replaces the source's.
        // A profile is drawn only when the source's is known too: "Dolby
        // Vision" against "Dolby Vision 8.1" would mark a plain copy changed.
        let sourceIsDolbyVision = PlaybackInfoFormat.dynamicRange(source.dynamicRange) == "Dolby Vision"
        let sentProfile = sourceIsDolbyVision && source.dolbyVisionProfile == nil ? nil : video?.dolbyVisionProfile?.value
        let sentRange = pick(PlaybackInfoFormat.dynamicRange(video?.dynamicRange?.value, dolbyVisionProfile: sentProfile)
            .map { $0 == "HDR10" && sentPlus?.isCarried == true ? "HDR10+" : $0 },
                             sourceRange)
        let ownCodec = [PlaybackInfoFormat.codec(video?.codec?.value), PlaybackInfoFormat.profile(video?.profile?.value)]
            .compactMap { $0 }.joined(separator: " ")
        let sentCodec = pick(ownCodec.isEmpty ? nil : ownCodec, sourceRows[2].1)
        let sentBitrate = pick(video?.bitrateBps.map { PlaybackInfoFormat.bitrate($0.value) }, sourceRows[3].1)
        let sentRate = pick(PlaybackInfoFormat.frameRate(video?.frameRate?.value.framesPerSecond), sourceRows[4].1)
        let packaging: String? = {
            let pack = sent.packaging?.value
            let cont = PlaybackInfoFormat.container(sent.container?.value)
            switch pack {
            case "hls": return ["HLS", cont].compactMap { $0 }.joined(separator: " · ")
            case "progressive": return ["Progressive", cont].compactMap { $0 }.joined(separator: " · ")
            default: return cont
            }
        }()
        let sentValues = [sentResolution, sentRange, sentCodec, sentBitrate, sentRate, packaging]
        // A description that names nothing this page compares is no column.
        guard sentValues.contains(where: { $0 != nil }) else { return single(.sourceOnly, sourceRows) }
        let rows = zip(sourceRows, sentValues).compactMap { pair, sentValue -> PlaybackComparisonRow? in
            guard pair.1 != nil || sentValue != nil else { return nil }
            return PlaybackComparisonRow(label: pair.0, source: pair.1, sent: sentValue)
        }
        return PlaybackComparison(provenance: sent.hasSampledValue ? .sent : .planned, rows: rows, copied: copy)
    }

    /// The Audio comparison: codec, channels, bitrate, language, object audio.
    static func audio(kind: PlaybackSessionKind, source: PlaybackSourceFacts,
                      sent: SentStream?) -> PlaybackComparison? {
        let sourceRows: [(String, String?)] = [
            ("Codec", PlaybackInfoFormat.codec(source.audioCodec)),
            ("Channels", PlaybackInfoFormat.channels(source.audioChannels)),
            ("Bitrate", source.audioBitrateBps.map(PlaybackInfoFormat.bitrate)),
            ("Language", PlaybackInfoFormat.language(source.audioLanguage)),
            ("Object audio", AudioTrack.objectAudioName(source.audioObjects)),
        ]
        let fileUnchanged = kind == .directPlay || kind == .offline || sent?.packaging?.value == "file"
        let audio = sent?.audio
        if fileUnchanged { return single(.fileUnchanged, sourceRows) }
        // No audio description: none yet, or it describes another soundtrack.
        guard audio != nil else { return single(.sourceOnly, sourceRows) }
        // A copy that names another codec is a different track of the same
        // program sent in place of the selected one: its values, not the source's.
        let sentCodec = PlaybackInfoFormat.codec(audio?.codec?.value)
        let copy = audio?.action?.value == "copy"
            && (sentCodec == nil || sourceRows[0].1 == nil || sentCodec == sourceRows[0].1)
        func pick(_ own: String?, _ sourceValue: String?) -> String? { own ?? (copy ? sourceValue : nil) }
        let sentValues = [
            pick(sentCodec, sourceRows[0].1),
            pick(PlaybackInfoFormat.channels(audio?.channels?.value), sourceRows[1].1),
            pick(audio?.bitrateBps.map { PlaybackInfoFormat.bitrate($0.value) }, sourceRows[2].1),
            PlaybackInfoFormat.language(audio?.language?.value) ?? (copy ? sourceRows[3].1 : nil),
            // Silence on a copy is no answer; an encode carries none, and
            // another track says so itself.
            AudioTrack.objectAudioName(audio?.objectAudio?.value)
                ?? (!copy && sourceRows[4].1 != nil ? "Not carried" : nil),
        ]
        guard sentValues.contains(where: { $0 != nil }) else { return single(.sourceOnly, sourceRows) }
        let rows = zip(sourceRows, sentValues).compactMap { pair, sentValue -> PlaybackComparisonRow? in
            guard pair.1 != nil || sentValue != nil else { return nil }
            return PlaybackComparisonRow(label: pair.0, source: pair.1, sent: sentValue)
        }
        return PlaybackComparison(provenance: sent?.hasSampledValue == true ? .sent : .planned,
                                  rows: rows, originalTrack: copy)
    }

    func row(_ label: String) -> PlaybackComparisonRow? { rows.first { $0.label == label } }
    var hasSent: Bool { !provenance.singleColumn && rows.contains { $0.sent != nil } }
}

// MARK: - Snapshot: what a session reports

/// Everything one session reports, gathered by the player or Live TV adapter.
struct PlaybackInfoSnapshot: Equatable {
    var kind: PlaybackSessionKind
    var title: String
    var state: PlaybackInfoState
    var method: MarqueePlaybackMethod
    /// Readings keyed by contract field id.
    var readings: [String: PlaybackInfoReading] = [:]
    /// Known reasons a reading is absent (unsupported, failed).
    var absences: [String: PlaybackInfoAbsence] = [:]
    var source = PlaybackSourceFacts()
    /// The session's `sent_stream`, already matched to the attached session.
    var sent: SentStream?
    /// Whether a description was expected and none arrived for this session.
    var sentExpected: Bool { kind.hasServerSession }
}

// MARK: - Document: what the pages show

/// One drawn row.
struct PlaybackInfoRow: Equatable, Identifiable {
    let id: String
    let label: String
    let value: String
    var note: String? = nil
    var lines: [String] = []
    var tone: PlaybackInfoTone = .neutral
    var symbol: String? = nil

    /// The VoiceOver phrase (design §3.1): one phrase per row.
    var spokenPhrase: String {
        ([label, PlaybackInfoSpeech.spoken(value)] + lines.map(PlaybackInfoSpeech.spoken) + [note].compactMap { $0 })
            .joined(separator: ", ")
    }
}

/// A sentence that opens a page, with a suggestion when there is one.
struct PlaybackInfoStatement: Equatable {
    let text: String
    var suggestion: String? = nil

    var spokenPhrase: String {
        ["Warning, \(text.prefix(1).lowercased() + text.dropFirst())", suggestion].compactMap { $0 }.joined(separator: " ")
    }
}

/// One group of a page: a comparison, rows, or both.
struct PlaybackInfoGroup: Equatable, Identifiable {
    let id: String
    /// Nil for the comparison group, whose columns carry its heading.
    let title: String?
    /// Drawn above the heading, inside the group, so it adds no focus stop.
    var lead: PlaybackInfoStatement? = nil
    /// A television pages as if `lead` were there, so that a sentence coming or
    /// going never moves a group to another screen or takes focus with it.
    var leadSpace: PlaybackInfoStatement? = nil
    var comparison: PlaybackComparison? = nil
    var rows: [PlaybackInfoRow] = []
    /// A warning line under the group (the Shape warning).
    var warning: String? = nil
}

/// One Overview topic row (design §2.1).
struct PlaybackInfoTopic: Equatable, Identifiable {
    let page: PlaybackInfoPage
    let title: String
    /// Which group the row opens on its page ("Subtitles" opens the
    /// Subtitles group of Audio and subtitles).
    var group: String? = nil
    var line: String? = nil
    /// The second line: what changed between the file and what is sent.
    var changed: String? = nil
    var tone: PlaybackInfoTone = .neutral
    var symbol: String? = nil
    /// The sentence about playback, a line of its own with a warning glyph.
    var finding: String? = nil
    /// The line a television keeps room for, so that the sentence never moves
    /// another row.
    var findingSpace: String? = nil
    var id: String { group.map { "\(page.rawValue).\($0)" } ?? page.rawValue }

    var spokenPhrase: String {
        var parts = [title]
        if page == .health, tone == .warn { parts += ["warning", "buffering"] }
        if let line { parts.append(PlaybackInfoSpeech.spoken(line)) }
        if let changed {
            let pieces = changed.components(separatedBy: " → ")
            parts.append(pieces.count == 2 ? "changed from \(PlaybackInfoSpeech.spoken(pieces[0]))" : PlaybackInfoSpeech.spoken(changed))
        }
        if let finding { parts += ["warning", finding.prefix(1).lowercased() + finding.dropFirst()] }
        return parts.joined(separator: ", ")
    }
}

/// One line under Data availability.
struct PlaybackInfoAvailability: Equatable, Identifiable {
    let id: String
    let label: String
    let reason: String
    var text: String { "\(label) — \(reason)" }
}

/// One item of the stats strip, in priority order (narrow widths drop the tail).
struct PlaybackInfoStripItem: Equatable, Identifiable {
    let id: String
    let label: String?
    let value: String
    var symbol: String? = nil
    var tone: PlaybackInfoTone = .neutral
}

struct PlaybackInfoDocument: Equatable {
    let kind: PlaybackSessionKind
    let title: String
    let state: PlaybackInfoState
    let method: MarqueePlaybackMethod
    let reason: String?
    /// "Waiting for the first video frame" while starting; the cause once
    /// playback failed.
    let waiting: String?
    let topics: [PlaybackInfoTopic]
    /// Pages in order; a topic page is listed only once it has a reading.
    let pages: [PlaybackInfoPage]
    let content: [PlaybackInfoPage: [PlaybackInfoGroup]]
    let availability: [PlaybackInfoAvailability]
    let strip: [PlaybackInfoStripItem]
    /// Every field id drawn somewhere, for the tests and the report.
    let drawnFields: Set<String>

    func groups(_ page: PlaybackInfoPage) -> [PlaybackInfoGroup] { content[page] ?? [] }

    /// The Overview's one-sentence reason (design §2.1): the server's own
    /// reason when it gave one, else the badge's, never both. "cached" is
    /// the badge's qualifier, not a reason.
    var reasonSentence: String? {
        let text = [reason, method.reason == "cached" ? nil : method.reason]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }
        guard let text else { return nil }
        let first = text.prefix(1).uppercased() + text.dropFirst()
        return first.hasSuffix(".") ? first : first + "."
    }
}

// MARK: - Builder

enum PlaybackInfoModel {
    /// The fields this session may draw: those whose `applies_to` names its
    /// kind and which this client measures. Folded fields never get a row.
    static func offered(_ kind: PlaybackSessionKind) -> [ApplePlaybackInfoField] {
        applePlaybackInfoFields.filter { $0.applies(to: kind) && $0.measuredHere && $0.foldsInto == nil }
    }

    static func build(_ snapshot: PlaybackInfoSnapshot) -> PlaybackInfoDocument {
        let kind = snapshot.kind
        let allowed = Set(offered(kind).map(\.id))
        var drawn = Set<String>()
        func reading(_ id: String) -> PlaybackInfoReading? {
            guard allowed.contains(id), let value = snapshot.readings[id],
                  !value.value.trimmingCharacters(in: .whitespaces).isEmpty else { return nil }
            return value
        }
        func row(_ id: String, label: String? = nil, note: String? = nil) -> PlaybackInfoRow? {
            guard let value = reading(id), let field = ApplePlaybackInfoField.named(id) else { return nil }
            drawn.insert(id)
            return PlaybackInfoRow(id: id, label: label ?? field.label, value: value.display,
                                   note: value.note ?? note, lines: value.lines,
                                   tone: value.tone, symbol: value.symbol)
        }

        // Comparisons
        let picture = PlaybackComparison.picture(kind: kind, source: snapshot.source, sent: snapshot.sent)
        let audio = PlaybackComparison.audio(kind: kind, source: snapshot.source, sent: snapshot.sent)
        if picture != nil {
            ["source_resolution", "source_video", "source_bitrate", "container"].forEach { if allowed.contains($0) { drawn.insert($0) } }
            if picture?.hasSent == true { ["stream_frame", "stream_format"].forEach { if allowed.contains($0) { drawn.insert($0) } } }
        }
        if audio != nil, allowed.contains("source_audio") { drawn.insert("source_audio") }
        if audio?.hasSent == true, allowed.contains("delivered_audio") { drawn.insert("delivered_audio") }

        var content = [PlaybackInfoPage: [PlaybackInfoGroup]]()

        // Picture (§2.2)
        var pictureGroups = [PlaybackInfoGroup]()
        if let picture {
            pictureGroups.append(PlaybackInfoGroup(id: "picture.comparison", title: nil, comparison: picture))
        }
        // Under the Player heading the page uses design §2.2's short names; the
        // field labels stay for the report and Data availability.
        let pictureRows = [row("decode_resolution", label: "Display size"),
                           row("dynamic_range", label: "Rendered as")].compactMap { $0 }
        if !pictureRows.isEmpty { pictureGroups.append(PlaybackInfoGroup(id: "picture.player", title: "Player", rows: pictureRows)) }
        let hdrRows = [row("enhancement"), row("dv_metadata"), row("display_target"), row("hdr10plus_metadata"), row("dv_refit")]
            .compactMap { $0 }
        if !hdrRows.isEmpty {
            let isHdr10Plus = hdrRows.allSatisfy { $0.id == "hdr10plus_metadata" }
            pictureGroups.append(PlaybackInfoGroup(id: "picture.hdr", title: isHdr10Plus ? "HDR10+" : "Dolby Vision", rows: hdrRows))
        }
        var shape = [row("source_pixel_aspect"), row("source_display_aspect"), row("stream_pixel_aspect")].compactMap { $0 }
        // Shape is drawn only when pixels are not square.
        if !shape.contains(where: { $0.id != "source_display_aspect" && $0.value != "1:1" }) {
            shape.forEach { drawn.remove($0.id) }
            shape = []
        }
        let frame = row("frame_comparison")
        let aspectWarning = reading("aspect_comparison")
        if aspectWarning != nil { drawn.insert("aspect_comparison") }
        if let frame { shape.append(frame) }
        if !shape.isEmpty || aspectWarning != nil {
            pictureGroups.append(PlaybackInfoGroup(id: "picture.shape", title: "Shape", rows: shape, warning: aspectWarning?.display))
        }
        content[.picture] = pictureGroups

        // Audio and subtitles (§2.3)
        var audioGroups = [PlaybackInfoGroup]()
        if let audio {
            audioGroups.append(PlaybackInfoGroup(id: "audio.comparison", title: nil, comparison: audio))
        }
        // Delivered audio is the server's word, not the player's (§1 rule 3):
        // its own group, and only while no Sent column says the same.
        if audio?.hasSent != true, let delivered = row("delivered_audio") {
            audioGroups.append(PlaybackInfoGroup(id: "audio.server", title: "Server", rows: [delivered]))
        }
        let audioPlayer = [row("decode_audio", label: "Selected track"), row("device_audio", label: "Output route")].compactMap { $0 }
        if !audioPlayer.isEmpty { audioGroups.append(PlaybackInfoGroup(id: "audio.player", title: "Player", rows: audioPlayer)) }
        if let subtitles = row("subtitles", label: "Track") {
            audioGroups.append(PlaybackInfoGroup(id: "audio.subtitles", title: "Subtitles", rows: [subtitles]))
        }
        content[.audio] = audioGroups

        // Playback health (§2.4)
        var healthGroups = [PlaybackInfoGroup]()
        let healthPlayer = [row("client_loaded"), row("stalls"), row("started_in")].compactMap { $0 }
        // The sentence opens the page, inside its first group.
        let finding = reading("finding")
        if finding != nil { drawn.insert("finding") }
        if !healthPlayer.isEmpty || finding != nil {
            healthGroups.append(PlaybackInfoGroup(id: "health.player", title: "Player",
                                                  lead: finding.map { PlaybackInfoStatement(text: "\($0.value).", suggestion: $0.note) },
                                                  leadSpace: allowed.contains("finding") ? PictureLagSentence.space : nil,
                                                  rows: healthPlayer))
        }
        let network = [row("observed_rate"), row("stream_rate")].compactMap { $0 }
        if !network.isEmpty { healthGroups.append(PlaybackInfoGroup(id: "health.network", title: "Network", rows: network)) }
        let server = [row("status"), row("server_ready"), row("encoder"), row("encode_speed")].compactMap { $0 }
        if !server.isEmpty { healthGroups.append(PlaybackInfoGroup(id: "health.server", title: "Server", rows: server)) }
        content[.health] = healthGroups

        // Live TV (§2.5)
        var liveGroups = [PlaybackInfoGroup]()
        // Seekable end minus position: the distance to the newest media, not
        // the broadcast delay, which no one measures (web and Android say the same).
        if let edge = row("live_edge", label: "Behind the live edge",
                          note: "Distance to the newest media. Broadcast delay is unknown.") {
            liveGroups.append(PlaybackInfoGroup(id: "live.edge", title: "Live edge", rows: [edge]))
        }
        let reception = [row("reception_strength"), row("reception_quality"), row("reception_symbol_quality")].compactMap { $0 }
        if !reception.isEmpty { liveGroups.append(PlaybackInfoGroup(id: "live.reception", title: "Reception", rows: reception)) }
        content[.live] = liveGroups

        // Data availability (§2.6)
        var availability = [PlaybackInfoAvailability]()
        let receptionIds = ["reception_strength", "reception_quality", "reception_symbol_quality"]
        for field in applePlaybackInfoFields where field.applies(to: kind) && field.foldsInto == nil {
            if drawn.contains(field.id) { continue }
            if receptionIds.contains(field.id) { continue }
            if !field.measuredHere {
                // Unsupported here; listed when its home is a reading page.
                if field.home.isTopic {
                    availability.append(.init(id: field.id, label: field.label, reason: "not exposed by this player"))
                }
                continue
            }
            if let reason = snapshot.absences[field.id]?.reason {
                availability.append(.init(id: field.id, label: field.label, reason: reason))
            }
        }
        // Pending (no status yet) lists nothing.
        if kind == .liveTv, reception.isEmpty,
           let reason = (snapshot.absences["reception"] ?? .unsupported("this tuner reports no signal data")).reason {
            availability.append(.init(id: "reception", label: "Reception", reason: reason))
        }
        // A failed status poll is one reason for every server reading, the
        // missing Sent column included.
        if let reason = snapshot.absences["server_status"]?.reason {
            availability.append(.init(id: "server_status", label: "Server status", reason: reason))
        } else if snapshot.sentExpected, snapshot.sent == nil, !snapshot.state.isStarting {
            availability.append(.init(id: "sent_stream", label: "Sent",
                                      reason: snapshot.absences["sent_stream"]?.reason ?? "the server has not described this session"))
        }

        // Diagnostics (§2.6): groups of its home fields, then Data availability.
        var diagnostics = [PlaybackInfoGroup]()
        for group in PlaybackDiagnosticsGroup.allCases where group != .dataAvailability {
            let rows = applePlaybackInfoFields
                .filter { $0.home == .diagnostics && $0.group == group }
                .compactMap { row($0.id) }
            guard !rows.isEmpty else { continue }
            // At most nine rows, so a television page shows whole groups.
            let parts = stride(from: 0, to: rows.count, by: 9).map { Array(rows[$0..<min($0 + 9, rows.count)]) }
            for (index, part) in parts.enumerated() {
                let title = parts.count > 1 ? "\(group.rawValue), part \(index + 1) of \(parts.count)" : group.rawValue
                diagnostics.append(PlaybackInfoGroup(id: "diagnostics.\(group.rawValue).\(index)", title: title, rows: part))
            }
        }
        if !availability.isEmpty {
            let rows = availability.map { PlaybackInfoRow(id: "availability.\($0.id)", label: $0.label, value: $0.reason) }
            let parts = stride(from: 0, to: rows.count, by: 9).map { Array(rows[$0..<min($0 + 9, rows.count)]) }
            for (index, part) in parts.enumerated() {
                let base = PlaybackDiagnosticsGroup.dataAvailability.rawValue
                let title = parts.count > 1 ? "\(base), part \(index + 1) of \(parts.count)" : base
                diagnostics.append(PlaybackInfoGroup(id: "diagnostics.availability.\(index)", title: title, rows: part))
            }
        }
        content[.diagnostics] = diagnostics

        // Overview header and topics (§2.1)
        let reasonText = reading("reason")?.value
        if reasonText != nil { drawn.insert("reason") }
        if allowed.contains("method") { drawn.insert("method") }
        if allowed.contains("player_state") { drawn.insert("player_state") }
        var topics = [PlaybackInfoTopic]()
        // What the player itself reports: never the source's or the server's
        // values standing in for it.
        let playerSize = reading("decode_resolution")?.value
        let playerRange = reading("dynamic_range")?.value
        let pictureLine = [playerSize, playerRange].compactMap { $0 }.joined(separator: " · ")
        if !pictureLine.isEmpty || snapshot.state.isStarting || !pictureGroups.isEmpty {
            // The one sanctioned placeholder: Player picture while starting (§2.7).
            let line = pictureLine.isEmpty ? (snapshot.state.isStarting ? "Not reported" : nil) : pictureLine
            topics.append(PlaybackInfoTopic(page: .picture, title: "Player picture", line: line,
                                            changed: pictureChange(picture, kind: kind)))
        }
        let audioLine: String? = {
            if let audio, audio.hasSent {
                let parts = [audio.row("Language")?.sent, audio.row("Codec")?.sent, audio.row("Channels")?.sent].compactMap { $0 }
                if !parts.isEmpty { return parts.joined(separator: " · ") }
            }
            // Never the source track as what is sent: a TrueHD 7.1 file
            // transcoded to AAC must not read "TrueHD 7.1". Next is the
            // delivery reported for the track that is playing, then the
            // track the player chose; the source only for a file sent unchanged.
            if let delivered = reading("delivered_audio")?.value { return delivered }
            if let decoded = reading("decode_audio")?.value { return decoded }
            guard let audio, audio.provenance == .fileUnchanged else { return nil }
            let parts = [audio.row("Language")?.source, audio.row("Codec")?.source, audio.row("Channels")?.source].compactMap { $0 }
            return parts.isEmpty ? nil : parts.joined(separator: " · ")
        }()
        if audioLine != nil || !audioGroups.filter({ $0.id != "audio.subtitles" }).isEmpty {
            topics.append(PlaybackInfoTopic(page: .audio, title: "Audio", line: audioLine, changed: audioChange(audio)))
        }
        if let subtitles = reading("subtitles") {
            topics.append(PlaybackInfoTopic(page: .audio, title: "Subtitles", group: "Subtitles", line: subtitles.value))
        }
        if kind != .offline, !healthGroups.isEmpty {
            let buffered = reading("client_loaded").map { "\($0.value) buffered" }
            let stalls = reading("stalls").map { $0.value == "1" ? "1 interruption" : "\($0.value) interruptions" }
            let line = [buffered, stalls].compactMap { $0 }.joined(separator: " · ")
            let buffering = snapshot.state == .buffering
            topics.append(PlaybackInfoTopic(page: .health, title: "Playback health", line: line.isEmpty ? nil : line,
                                            tone: buffering ? .warn : .neutral,
                                            symbol: buffering ? "exclamationmark.triangle.fill" : nil,
                                            finding: finding?.value,
                                            findingSpace: allowed.contains("finding") ? PictureLagSentence.sentence : nil))
        }
        if kind == .liveTv, !liveGroups.isEmpty {
            let line = [reading("live_edge").map { "\($0.value) behind the live edge" },
                        reading("reception_quality").map { "quality \($0.value)" }].compactMap { $0 }.joined(separator: " · ")
            topics.append(PlaybackInfoTopic(page: .live, title: "Live edge and reception", line: line.isEmpty ? nil : line))
        }
        topics.append(PlaybackInfoTopic(page: .diagnostics, title: "Diagnostics"))

        var pages: [PlaybackInfoPage] = [.overview]
        for page in [PlaybackInfoPage.picture, .audio, .health, .live] where !(content[page] ?? []).isEmpty {
            pages.append(page)
        }
        pages.append(.diagnostics)

        // Strip: method, player picture, device buffer, audio, download rate.
        var strip = [PlaybackInfoStripItem(id: "method", label: nil, value: snapshot.method.shortLabel,
                                           symbol: snapshot.method.symbol, tone: snapshot.method.tone)]
        if !pictureLine.isEmpty { strip.append(.init(id: "picture", label: nil, value: pictureLine)) }
        if let buffer = reading("client_loaded")?.value { strip.append(.init(id: "buffer", label: "Buffer", value: buffer)) }
        if let audio = audioLine { strip.append(.init(id: "audio", label: nil, value: audio)) }
        if let rate = reading("observed_rate")?.value { strip.append(.init(id: "rate", label: nil, value: rate)) }

        let waiting: String? = {
            switch snapshot.state {
            case .starting(let elapsed, let awaiting):
                if elapsed >= 10, let awaiting { return "Waiting for \(awaiting)" }
                return "Waiting for the first video frame"
            case .failed(let why): return why
            default: return nil
            }
        }()

        return PlaybackInfoDocument(
            kind: kind, title: snapshot.title, state: snapshot.state, method: snapshot.method,
            reason: reasonText, waiting: waiting, topics: topics, pages: pages, content: content,
            availability: availability, strip: strip, drawnFields: drawn
        )
    }

    /// "4K Dolby Vision 7 → 1080p Dolby Vision 8.1", or "Original quality"
    /// when the picture is verified unchanged.
    static func pictureChange(_ comparison: PlaybackComparison?, kind: PlaybackSessionKind) -> String? {
        guard let comparison else { return nil }
        if comparison.provenance == .fileUnchanged { return "Original quality" }
        guard comparison.hasSent else { return nil }
        let resolution = comparison.row("Resolution"), range = comparison.row("Range")
        guard resolution?.changed == true || range?.changed == true else {
            // Unchanged only means something for a copy, and only when some
            // row was actually compared: a re-encode at the same size, or a
            // row with one side unknown, is no proof of original quality.
            let compared = comparison.rows.contains { $0.source != nil && $0.sent != nil }
            return comparison.copied && compared && !comparison.changed ? "Original quality" : nil
        }
        func dims(_ text: String?) -> (Int?, Int?) {
            let parts = text?.split(separator: "×").compactMap { Int($0) } ?? []
            return parts.count == 2 ? (parts[0], parts[1]) : (nil, nil)
        }
        let from = dims(resolution?.source), to = dims(resolution?.sent)
        guard let before = PlaybackInfoFormat.shortPicture(width: from.0, height: from.1, range: range?.source),
              let after = PlaybackInfoFormat.shortPicture(width: to.0, height: to.1, range: range?.sent)
        else { return nil }
        return "\(before) → \(after)"
    }

    /// "TrueHD 7.1 → E-AC-3 5.1" when the server converts the audio.
    static func audioChange(_ comparison: PlaybackComparison?) -> String? {
        guard let comparison, comparison.hasSent, !comparison.originalTrack else { return nil }
        let codec = comparison.row("Codec"), channels = comparison.row("Channels")
        guard codec?.changed == true || channels?.changed == true else { return nil }
        let before = [codec?.source, channels?.source].compactMap { $0 }.joined(separator: " ")
        let after = [codec?.sent, channels?.sent].compactMap { $0 }.joined(separator: " ")
        guard !before.isEmpty, !after.isEmpty else { return nil }
        return "\(before) → \(after)"
    }

    /// The server titles a downloaded subtitle "OpenSubtitles · <release name>",
    /// and a release name says which film it is. The panel shows it; a report
    /// must not.
    private static func reportedSubtitle(_ value: String) -> String {
        guard let marker = value.range(of: "OpenSubtitles · ") else { return value }
        return value[..<marker.lowerBound] + "OpenSubtitles"
    }

    /// Every reading as text, including those whose home is another page,
    /// for Share report (design §2.6). It never names what is playing: a
    /// report is sent to other people. Televisions have no such button.
    static func report(_ document: PlaybackInfoDocument) -> String {
        var lines = ["Playback info",
                     "\(document.state.word) · \(document.method.label)"]
        if let reason = document.reason { lines.append(reason) }
        for page in document.pages where page != .overview {
            let groups = document.groups(page)
            guard !groups.isEmpty else { continue }
            lines.append("")
            lines.append(page.label.uppercased())
            for group in groups {
                if let lead = group.lead {
                    lines.append("Playback finding: \(lead.text)" + (lead.suggestion.map { " (\($0))" } ?? ""))
                }
                if let comparison = group.comparison {
                    let single = comparison.provenance.singleColumn
                    lines.append(single ? comparison.provenance.columnTitle : "Source / \(comparison.provenance.columnTitle)")
                    for row in comparison.rows {
                        lines.append("\(row.label): \(row.source ?? "—")\(single ? "" : " → \(row.sent ?? "—")")")
                    }
                    if let line = comparison.provenance.line { lines.append(line) }
                }
                if let title = group.title { lines.append("[\(title)]") }
                for row in group.rows {
                    lines.append("\(row.label): \(row.id == "subtitles" ? reportedSubtitle(row.value) : row.value)")
                    lines.append(contentsOf: row.lines.map { "  \($0)" })
                }
                if let warning = group.warning { lines.append(warning) }
            }
        }
        return lines.joined(separator: "\n")
    }
}

extension MarqueePlaybackMethod {
    /// The badge's word without its reason, for the strip.
    var shortLabel: String {
        switch kind {
        case .directPlay: return "Direct Play"
        case .directStream: return "Direct Stream"
        case .offline: return "Offline"
        case .transcode: return "Transcode"
        case .pending: return "Waiting"
        }
    }

    var tone: PlaybackInfoTone {
        switch role {
        case .ok: return .ok
        case .info: return .info
        case .warn: return .warn
        case .danger: return .danger
        }
    }
}

/// Spoken forms (design §3.1): "1920 by 1080", no symbols read letter by letter.
enum PlaybackInfoSpeech {
    static func spoken(_ text: String) -> String {
        text.replacingOccurrences(of: "×", with: " by ")
            .replacingOccurrences(of: " → ", with: " to ")
            .replacingOccurrences(of: " · ", with: ", ")
    }

    /// The method block as one phrase: method, reason, then what it is
    /// waiting for, everything the block shows.
    static func methodPhrase(_ document: PlaybackInfoDocument) -> String {
        [document.method.shortLabel, document.reasonSentence, document.waiting].compactMap { $0 }.joined(separator: ". ")
    }

    /// "Resolution, source 3840 by 2160, sent 1920 by 1080, changed."
    static func comparisonPhrase(_ row: PlaybackComparisonRow, provenance: PlaybackComparison.Provenance) -> String {
        var parts = [row.label]
        if let source = row.source { parts.append("source \(spoken(source))") }
        if !provenance.singleColumn, let sent = row.sent {
            parts.append("\(provenance.columnTitle.lowercased()) \(spoken(sent))")
        }
        if row.changed { parts.append("changed") }
        return parts.joined(separator: ", ")
    }
}

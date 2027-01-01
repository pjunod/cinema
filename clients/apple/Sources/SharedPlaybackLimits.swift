import Foundation

struct SharedPlaybackLimits: Codable, Equatable, Hashable {
    var maxHeight: Int?
    var maxBitrateKbps: UInt32?
    var allowHdr: Bool?
    var allowDolbyVision: Bool?
    var allowDvProcessing: Bool?
    var whenOverLimit: String?
    var maxStreams: Int?

    static func height(_ value: Int) -> String { value >= 2160 ? "4K" : "\(value)p" }
    static func rate(_ value: UInt32) -> String {
        (Double(value) / 1000).formatted(.number.precision(.fractionLength(0...3))) + " Mb/s"
    }

    func facts(includingStreams: Bool = true) -> [String] {
        var result: [String] = []
        if let maxHeight { result.append("Up to " + Self.height(maxHeight)) }
        if let maxBitrateKbps { result.append(Self.rate(maxBitrateKbps)) }
        if let allowHdr { result.append(allowHdr ? "HDR" : "SDR only") }
        if let allowDolbyVision { result.append(allowDolbyVision ? "DV" : "No Dolby Vision") }
        if let allowDvProcessing { result.append(allowDvProcessing ? "DV processing" : "No DV processing") }
        if includingStreams, let maxStreams { result.append("\(maxStreams) at once") }
        if whenOverLimit == "dont_offer" { result.append("Don’t offer over-limit titles") }
        return result
    }

    var summary: String {
        let fields = facts()
        return fields.isEmpty ? "No limits" : fields.joined(separator: " · ")
    }

    func badge(height: Int?, range: String?) -> String? {
        guard let height else { return nil }
        let resolution = Self.height(height)
        var changes = [String]()
        if let maxHeight, height > maxHeight { changes.append(resolution + " → " + Self.height(maxHeight)) }
        if ["dv", "hdr10", "hlg"].contains(range), allowHdr == false {
            changes.append("HDR → SDR")
        } else if range == "dv", allowDolbyVision == false {
            changes.append("No DV")
        }
        if changes.isEmpty {
            return [resolution, ["dv": "Dolby Vision", "hdr10": "HDR10", "hlg": "HLG"][range ?? ""]]
                .compactMap { $0 }.joined(separator: " · ")
        }
        return whenOverLimit == "dont_offer" ? "Not offered" : changes.joined(separator: " · ")
    }

    func combined(with source: Self?) -> Self {
        guard let source else { return self }
        return Self(maxHeight: [maxHeight, source.maxHeight].compactMap { $0 }.min(),
                    maxBitrateKbps: [maxBitrateKbps, source.maxBitrateKbps].compactMap { $0 }.min(),
                    allowHdr: [allowHdr, source.allowHdr].compactMap { $0 }.allSatisfy { $0 },
                    allowDolbyVision: [allowDolbyVision, source.allowDolbyVision].compactMap { $0 }.allSatisfy { $0 },
                    allowDvProcessing: [allowDvProcessing, source.allowDvProcessing].compactMap { $0 }.allSatisfy { $0 },
                    whenOverLimit: source.whenOverLimit)
    }
}

struct SharedLimitDefaults: Codable, Equatable {
    var sourceDefault: SharedPlaybackLimits
    var receiverDefault: SharedPlaybackLimits
}

struct SharedLinkRate: Decodable {
    let downKbps: UInt32?
    let ageMs: UInt64?
    let samples: UInt32

    var description: String {
        guard let downKbps else { return "Not measured yet. It is measured the first time something plays." }
        let minutes = (ageMs ?? 0) / 60_000
        let age = minutes == 0 ? "just now" : minutes == 1 ? "1 minute ago" : "\(minutes) minutes ago"
        return "\(SharedPlaybackLimits.rate(downKbps)), measured \(age)"
    }
}

/// An older sharer reports "unknown". Treat it as no additional facts
/// for a badge. It is never evidence that the Source permits the original.
struct SharedSourcePolicy: Decodable {
    let value: SharedPlaybackLimits?

    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if (try? c.decode(String.self)) == "unknown" { value = nil }
        else { value = try c.decode(SharedPlaybackLimits.self) }
    }
}

struct SharedLimitSnapshot: Decodable {
    let limits: SharedPlaybackLimits?
    let effective: SharedPlaybackLimits
    let generation: UInt64
    let sourceLimits: SharedPlaybackLimits?
    let link: SharedLinkRate?

    enum CodingKeys: String, CodingKey { case limits, effective, generation, sourceLimits, link }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        limits = try c.decodeIfPresent(SharedPlaybackLimits.self, forKey: .limits)
        effective = try c.decode(SharedPlaybackLimits.self, forKey: .effective)
        generation = try c.decode(UInt64.self, forKey: .generation)
        link = try c.decodeIfPresent(SharedLinkRate.self, forKey: .link)
        sourceLimits = try c.decodeIfPresent(SharedSourcePolicy.self, forKey: .sourceLimits)?.value
    }
}

struct SharedLimitScope: Hashable {
    let id: String
    let source: Bool
}

struct SharedDecisionLimits: Decodable {
    let effective: SharedPlaybackLimits
    let boundBy: [String: String?]
    let reduced: [String]

    static let fields = [
        ("resolution", "max_height", "resolution"), ("bitrate", "max_bitrate_kbps", "bitrate"),
        ("hdr", "allow_hdr", "HDR"), ("dolby_vision", "allow_dolby_vision", "Dolby Vision"),
        ("dv_processing", "allow_dv_processing", "Dolby Vision processing")
    ]

    func reasons(_ party: String) -> [String] {
        Self.fields.compactMap { reduced.contains($0.0) && (boundBy[$0.1] ?? nil) == party ? $0.2 : nil }
    }

    func attribution(server: String) -> String {
        [("source", server), ("receiver", "This server"), ("device", "This device")].compactMap { party, name in
            let fields = reasons(party)
            return fields.isEmpty && party == "device" ? nil : "\(name) (\(fields.isEmpty ? "none" : fields.joined(separator: ", ")))"
        }.joined(separator: " · ")
    }
}

struct SharedLinkFit: Decodable {
    let measured: Bool
    let linkKbps: UInt32?
    let deliveredKbps: UInt32
    let originalKbps: UInt32?
    let linkBound: Bool
    let originalFits: Bool?

    var line: String {
        let speed = measured ? linkKbps.map(SharedPlaybackLimits.rate) : nil
        return "\(speed.map { $0 + " measured" } ?? "Not measured yet") · stream needs \(SharedPlaybackLimits.rate(deliveredKbps))"
    }
}

struct SharedPlayVerdict: Equatable {
    var title: String
    var pill: String?
    var route: String?
    var reason: String?
    var rate: String?
    var canTryOriginal = false
    var refused = false

    static func failure(_ code: String?, server: String) -> Self {
        switch code {
        case "sharing_limits_not_offered":
            return Self(title: "Can’t play on this share", pill: "Over \(server)’s limits",
                        reason: "\(server) doesn’t convert titles that are over its limits. Ask the sharer to raise the limit or allow conversion for your share.", refused: true)
        case "sharing_share_streams_full":
            return Self(title: "All streams on this share are in use",
                        reason: "Try again when a viewer stops, or ask \(server) to allow more streams at once.")
        case "sharing_limits_unsatisfiable":
            return Self(title: "Can’t play on this share", reason: "No version fits the playback limits. Ask \(server) and this server’s administrator to review the limits for this share.", refused: true)
        default: return Self(title: "Couldn’t check right now")
        }
    }

    static func make(_ decision: SharedDecision, server: String) -> Self {
        let presentation = decision.presentation
        let fit = presentation.fit
        let limits = presentation.limits
        let source = presentation.source
        let originalHeight = source?.height
        let original = fit?.originalKbps.map(SharedPlaybackLimits.rate)
        let delivered = fit.map { SharedPlaybackLimits.rate($0.deliveredKbps) }
        let link = fit?.measured == true ? fit?.linkKbps.map(SharedPlaybackLimits.rate) : nil
        let method = ["transcode": "Transcode", "remux": "Direct Stream", "direct_play": "Direct Play"][decision.method] ?? decision.method
        let originalRange = source?.hdr == "dolby_vision" ? "Dolby Vision" : source?.hdrFormat
        let range = ["dolby_vision": "Dolby Vision", "hdr10": "HDR10", "sdr": "SDR", "hlg": "HLG"][presentation.deliveredDynamicRange ?? ""]
        let changed = limits?.reduced.isEmpty == false
        let rateLine = delivered.map { "Needs \($0) · Link: \(link ?? "Not measured yet")" }
        let sourceFacts = [originalHeight.map(SharedPlaybackLimits.height), originalRange, original].compactMap { $0 }.joined(separator: " ")
        if fit?.linkBound == true && !changed {
            let format = [originalHeight.map(SharedPlaybackLimits.height), range].compactMap { $0 }.joined(separator: " ")
            let label = (delivered.map { " at \($0)" } ?? "")
            return Self(title: (format.isEmpty ? "Plays" : "Plays in \(format)") + label, pill: "Fitted to your link",
                        route: "\(original ?? "Unknown rate") original → \(delivered ?? "") · \(method)",
                        reason: "The original needs \(original ?? "an unknown rate") and the link to \(server) has been \(link ?? "unmeasured"). Auto picked a version that fits.",
                        rate: rateLine, canTryOriginal: fit?.originalFits == false)
        }
        if let limits, changed {
            let names = [("source", server), ("receiver", "this server"), ("device", "this device")]
            let parties = names.compactMap { party, name -> String? in
                let fields = limits.reasons(party)
                return fields.isEmpty ? nil : name + " (" + fields.joined(separator: ", ") + ")"
            }
            let reducedHeight = limits.reduced.contains("resolution") ? limits.effective.maxHeight : originalHeight
            let facts = [reducedHeight.map(SharedPlaybackLimits.height), range].compactMap { $0 }.joined(separator: " ")
            let by = names.compactMap { limits.reasons($0.0).isEmpty ? nil : $0.1 }.joined(separator: " and ")
            let policy = limits.effective.facts(includingStreams: false).joined(separator: ", ")
            let why = parties.isEmpty ? "This share" : parties.joined(separator: " · ")
            let action = decision.method == "transcode" ? " \(server) converts this title as you watch." : ""
            return Self(title: facts.isEmpty ? "Plays with limits" : "Plays in \(facts)", pill: by.isEmpty ? nil : "Limited by \(by)",
                        route: "\(sourceFacts) → \(facts) \(delivered ?? "") · \(method)",
                        reason: "\(why). \(policy).\(action)",
                        rate: rateLine)
        }
        if presentation.limits == nil && presentation.fit == nil {
            return Self(title: "How this will play", route: method,
                        reason: "This server didn’t report playback limits or a link estimate.")
        }
        if decision.method == "transcode" {
            return Self(title: "Plays with conversion", route: "\(sourceFacts) → \(delivered ?? method)", rate: rateLine)
        }
        return Self(title: "Plays as the original", pill: fit?.originalFits == true ? "Fits your link" : nil,
                    route: "\(sourceFacts) · \(method)", rate: rateLine ?? "Link: Not measured yet")
    }
}

@MainActor
extension SharedPlaybackPlan {
    var sharingServer: String {
        let name = subject.context.reference.flatMap { SharedItems.shared.library(containing: $0) }?.sourceName
        return SharedLibraryCopy.sourceName(name ?? "")
    }

    func restriction(_ quality: PlaybackQuality) -> String? {
        guard quality != .auto, let limits = decision.presentation.limits else { return nil }
        let source = decision.presentation.source
        let original = quality == .original
        let requested = quality.rungHeight
        let height = original ? source?.height : requested
        let bitrate = original ? decision.presentation.fit?.originalKbps : decision.presentation.ladder?.first(where: { $0.height == height }).map { UInt32(clamping: $0.totalKbps) }
        var fields: [String] = []
        if let height, let ceiling = limits.effective.maxHeight, height > ceiling { fields.append("max_height") }
        if let bitrate, let ceiling = limits.effective.maxBitrateKbps, bitrate > ceiling { fields.append("max_bitrate_kbps") }
        if original {
            if limits.reduced.contains("resolution") { fields.append("max_height") }
            if limits.reduced.contains("bitrate") { fields.append("max_bitrate_kbps") }
            if source?.hdr == "dolby_vision" && limits.effective.allowDolbyVision == false { fields.append("allow_dolby_vision") }
            if let hdr = source?.hdr, hdr != "sdr" && limits.effective.allowHdr == false { fields.append("allow_hdr") }
            if limits.reduced.contains("dolby_vision") { fields.append("allow_dolby_vision") }
            if limits.reduced.contains("hdr") { fields.append("allow_hdr") }
            if limits.reduced.contains("dv_processing") { fields.append("allow_dv_processing") }
        }
        guard !fields.isEmpty else { return nil }
        let by = Set(fields.compactMap { limits.boundBy[$0] ?? nil })
        let who = [("source", sharingServer), ("receiver", "This server"), ("device", "This device")]
            .compactMap { by.contains($0.0) ? $0.1 : nil }.joined(separator: " and ")
        return "\(who.isEmpty ? "This share" : who) allows \(limits.effective.summary)."
    }
}

@MainActor
extension SharedPlaybackPlan {
    func sharingInfo(server: String) -> [(String, String)] {
        let p = decision.presentation
        let limits = p.limits?.attribution(server: server) ?? "Limits weren’t reported by \(server)"
        return [("Limited by", limits), ("Served by", "\(server), through this server"),
                ("Link from sharer", p.fit?.line ?? "Not measured yet")]
    }

    func qualityLabel(_ quality: PlaybackQuality) -> String {
        guard let fit = decision.presentation.fit else { return quality.label }
        switch quality {
        case .auto: return quality.label + " · " + SharedPlaybackLimits.rate(fit.deliveredKbps)
        case .original:
            let height = decision.presentation.source?.height.map(SharedPlaybackLimits.height)
            return [quality.label, height, fit.originalKbps.map(SharedPlaybackLimits.rate)].compactMap { $0 }.joined(separator: " · ")
        default:
            let rate = decision.presentation.ladder?.first(where: { $0.height == quality.rungHeight })?.totalKbps
            return quality.label + (rate.map { " · " + SharedPlaybackLimits.rate(UInt32(clamping: $0)) } ?? "")
        }
    }
}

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

    func facts() -> [String] {
        var result: [String] = []
        if let maxHeight { result.append("Up to " + Self.height(maxHeight)) }
        if let maxBitrateKbps { result.append(Self.rate(maxBitrateKbps)) }
        if let allowHdr { result.append(allowHdr ? "HDR" : "SDR only") }
        if let allowDolbyVision { result.append(allowDolbyVision ? "DV" : "No Dolby Vision") }
        if let allowDvProcessing { result.append(allowDvProcessing ? "DV processing" : "No DV processing") }
        if let maxStreams { result.append(maxStreams == 1 ? "1 stream at once" : "\(maxStreams) streams at once") }
        if whenOverLimit == "dont_offer" { result.append("Don’t offer over-limit titles") }
        return result
    }

    var summary: String {
        let fields = facts()
        let known = fields.joined(separator: " · ")
        if sourceUnknown {
            return fields.isEmpty ? "Sharer’s limits unknown" : known + " · Sharer’s limits unknown"
        }
        return fields.isEmpty ? "No limits" : known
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
        return (notOffered || whenOverLimit == "dont_offer") ? "Not offered" : changes.joined(separator: " · ")
    }

    // Browse policy is viewer-safe. Neither administrative action nor
    // concurrency settings are facts about the title or its delivered format.
    private(set) var notOffered = false
    // The minimum is useful for the grid but cannot identify who refused.
    // Retain only the sharer’s own ceiling for the refusal message.
    private(set) var refusalHeight: Int?
    // Presentation state only. A missing sharer report is distinct from {}.
    private(set) var sourceUnknown = false

    private enum CodingKeys: String, CodingKey {
        case maxHeight, maxBitrateKbps, allowHdr, allowDolbyVision, allowDvProcessing, whenOverLimit, maxStreams
    }

    func combined(with source: Self?) -> Self {
        func merge(_ left: Bool?, _ right: Bool?) -> Bool? {
            switch (left, right) {
            case (nil, nil): return nil
            default: return left != false && right != false
            }
        }
        var result = Self(maxHeight: [maxHeight, source?.maxHeight].compactMap { $0 }.min(),
                          maxBitrateKbps: [maxBitrateKbps, source?.maxBitrateKbps].compactMap { $0 }.min(),
                          allowHdr: merge(allowHdr, source?.allowHdr),
                          allowDolbyVision: merge(allowDolbyVision, source?.allowDolbyVision),
                          allowDvProcessing: merge(allowDvProcessing, source?.allowDvProcessing))
        result.sourceUnknown = source == nil || source?.sourceUnknown == true || sourceUnknown
        result.notOffered = source?.whenOverLimit == "dont_offer" || source?.notOffered == true
        if result.notOffered {
            result.refusalHeight = source?.notOffered == true ? source?.refusalHeight : source?.maxHeight
        }
        return result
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

    func policy(_ party: String, quality: Bool) -> String {
        func owns(_ field: String) -> Bool { (boundBy[field] ?? nil) == party }
        var numbers = [String]()
        if owns("max_height"), let height = effective.maxHeight {
            numbers.append("up to " + SharedPlaybackLimits.height(height))
        }
        if owns("max_bitrate_kbps"), let rate = effective.maxBitrateKbps {
            numbers.append(SharedPlaybackLimits.rate(rate))
        }
        let restrictions = Self.fields.dropFirst(2).compactMap { code, field, name in
            owns(field) && reduced.contains(code) ? name : nil
        }
        let main = numbers.joined(separator: quality ? ", " : " and ")
        guard !restrictions.isEmpty, !quality || main.isEmpty else { return main }
        let omitted = "without " + restrictions.joined(separator: " or ")
        return main.isEmpty ? "playback " + omitted : main + ", " + omitted
    }

    func qualityReason(server: String, parties: Set<String>) -> String? {
        [("source", server), ("receiver", "This server")].compactMap { party, name -> String? in
            guard parties.contains(party) else { return nil }
            let description = policy(party, quality: true)
            return description.isEmpty ? "\(name) restricts this option." : "\(name) allows \(description)."
        }.first
    }

    func explanation(server: String, includeCeilings: Bool = false) -> String? {
        let clauses = [("source", server), ("receiver", "This server"), ("device", "This device")].compactMap { party, name -> String? in
            let description = policy(party, quality: false)
            guard !reasons(party).isEmpty || (includeCeilings && !description.isEmpty) else { return nil }
            return description.isEmpty ? "\(name) limits \(reasons(party).joined(separator: ", "))." : "\(name) allows \(description)."
        }
        return clauses.isEmpty ? nil : clauses.joined(separator: " ")
    }

    var playbackReason: String? {
        let names = [("source", "Sharer’s limit"), ("receiver", "This server’s limit"), ("device", "This device’s limit")]
        let list = names.compactMap { party, name -> String? in
            guard !reasons(party).isEmpty else { return nil }
            let height = (boundBy["max_height"] ?? nil) == party ? effective.maxHeight.map(SharedPlaybackLimits.height) : nil
            let dv = (boundBy["allow_dolby_vision"] ?? nil) == party && reduced.contains("dolby_vision") ? "no Dolby Vision" : nil
            let changes = [height, dv].compactMap { $0 }
            return name + ": " + (changes.isEmpty ? reasons(party) : changes).joined(separator: ", ")
        }
        return list.isEmpty ? nil : list.joined(separator: " · ")
    }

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

struct SharedLinkFit: Decodable, Equatable {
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

extension SharedDecision {
    /// Only a selected candidate or a uniquely identified delivered rung can
    /// describe an encode. An upper bound is not a selected rendition.
    var outputHeight: Int? {
        if method != "transcode", presentation.limits?.reduced.contains("resolution") != true {
            return presentation.source?.height
        }
        if let id = presentation.qualityCandidateId {
            return presentation.qualityCandidates?.first { $0.id == id && $0.hasValidIdentity }?.height
        }
        guard let fit = presentation.fit else { return nil }
        let heights = Set((presentation.ladder ?? []).filter {
            $0.height > 0 && $0.totalKbps > 0 && UInt32(exactly: $0.totalKbps) == fit.deliveredKbps
        }.map(\.height))
        return heights.count == 1 ? heights.first : nil
    }

    /// Start accepts a height. Different encodes of that height need not
    /// have the same rate, and the order of the ladder has no meaning.
    func rungRate(_ height: Int?) -> UInt32? {
        guard let height else { return nil }
        return presentation.ladder?.filter { $0.height == height && $0.totalKbps > 0 }
            .compactMap { UInt32(exactly: $0.totalKbps) }.min()
    }

    var deliveryLabel: String {
        ["transcode": "Transcode", "remux": "Direct Stream", "direct_play": "Direct Play"][method] ?? method
    }
}

struct SharedPlayVerdict: Equatable {
    var title: String
    var pill: String?
    var route: String?
    var formatChips: [String] = []
    var reason: String?
    var rate: String?
    var throughput: SharedLinkFit?
    var canTryOriginal = false
    var refused = false

    enum ChipRole: Equatable { case replaced, arrow, resolution, dynamicRange, bitrate, method, other }

    func role(at index: Int) -> ChipRole {
        guard formatChips.indices.contains(index) else { return .other }
        let text = formatChips[index]
        if text == "→" { return .arrow }
        if let transition = formatChips.firstIndex(of: "→"), index < transition { return .replaced }
        if index == formatChips.count - 1 { return .method }
        if text.hasSuffix("Mb/s") { return .bitrate }
        if text == "4K" || (text.hasSuffix("p") && Int(text.dropLast()) != nil) { return .resolution }
        return .dynamicRange
    }

    var comparison: (need: UInt32, link: UInt32)? {
        guard let throughput, throughput.measured, let link = throughput.linkKbps, link > 0 else { return nil }
        let required = canTryOriginal ? throughput.originalKbps ?? throughput.deliveredKbps : throughput.deliveredKbps
        return required == 0 ? nil : (required, link)
    }

    static func failure(_ code: String?, server: String, policy: SharedPlaybackLimits? = nil,
                        originalHeight: Int? = nil) -> Self {
        let sharer = server.hasSuffix("’s Cinema") || server.hasSuffix("'s Cinema")
            ? String(server.dropLast("’s Cinema".count)) : "the sharer"
        switch code {
        case "sharing_limits_not_offered":
            let ceiling = policy?.refusalHeight
            let exceedsHeight = ceiling.map { (originalHeight ?? 0) > $0 } ?? false
            let ask = exceedsHeight ? originalHeight.map(SharedPlaybackLimits.height) : nil
            let changes = ask.map { "allow \($0) or conversion" } ?? "raise the limit or allow conversion"
            let subject = server.isEmpty ? "The sharer" : server
            let constraint = exceedsHeight ? ceiling.map { "allows up to \(SharedPlaybackLimits.height($0)) and " } ?? "" : ""
            let owner = sharer == "the sharer" ? "the sharer’s" : sharer + "’s"
            return Self(title: "Can’t play on this share", pill: "Over \(owner) limits",
                        reason: "\(subject) \(constraint)does not convert titles that are over its limits. Ask \(sharer) to \(changes) for your share.", refused: true)
        case "sharing_share_streams_full":
            return Self(title: "All streams on this share are in use",
                        reason: "Try again when a viewer stops, or ask \(server) to allow more streams at once.")
        case "sharing_limits_unsatisfiable":
            return Self(title: "Can’t play on this share", reason: "No version fits the playback limits. Ask \(server) and this server’s administrator to review the limits for this share.", refused: true)
        default: return Self(title: "Couldn’t check right now")
        }
    }

    static func make(_ decision: SharedDecision, server: String, quality: PlaybackQuality = .auto) -> Self {
        if quality.rungHeight != nil {
            // Decision gets force=transcode. Start alone knows the requested rung.
            // The binding limits and link estimate remain useful independently.
            var reason = "Play requests this resolution. The server chooses the final version and bitrate at start."
            if let policy = decision.presentation.limits?.explanation(server: server, includeCeilings: true) {
                reason += " " + policy
            }
            let fit = decision.presentation.fit
            let link = fit?.measured == true ? fit?.linkKbps.map(SharedPlaybackLimits.rate) : nil
            return Self(title: "Quality set to " + quality.label, route: decision.deliveryLabel,
                        reason: reason, rate: fit == nil ? nil : "Link to \(server): \(link ?? "Not measured yet")")
        }
        var verdict = automatic(decision, server: server)
        verdict.throughput = decision.presentation.fit
        return verdict
    }

    private static func automatic(_ decision: SharedDecision, server: String) -> Self {
        let presentation = decision.presentation
        let fit = presentation.fit
        let limits = presentation.limits
        let source = presentation.source
        let originalHeight = source?.height
        let original = fit?.originalKbps.map(SharedPlaybackLimits.rate)
        let delivered = fit.map { SharedPlaybackLimits.rate($0.deliveredKbps) }
        let link = fit?.measured == true ? fit?.linkKbps.map(SharedPlaybackLimits.rate) : nil
        let method = decision.deliveryLabel
        let originalRange = source?.hdr == "dolby_vision" ? "Dolby Vision" : source?.hdrFormat
        let range = ["dolby_vision": "Dolby Vision", "hdr10": "HDR10", "sdr": "SDR", "hlg": "HLG"][presentation.deliveredDynamicRange ?? ""]
        let changed = limits?.reduced.isEmpty == false
        let rateLine = delivered.map { "Needs \($0)   Link: \(link ?? "Not measured yet")" }
        let originalFacts = [originalHeight.map(SharedPlaybackLimits.height), originalRange, original].compactMap { $0 }
        let sourceFacts = originalFacts.joined(separator: " ")
        let version = [decision.outputHeight.map(SharedPlaybackLimits.height), range].compactMap { $0 }
        if fit?.linkBound == true && !changed {
            let format = version.joined(separator: " ")
            let label = (delivered.map { " at \($0)" } ?? "")
            return Self(title: (format.isEmpty ? "Plays" : "Plays in \(format)") + label, pill: "Fitted to your link",
                        route: "\(original ?? "Unknown rate") original → \(delivered ?? "") · \(method)",
                        formatChips: [original.map { $0 + " original" } ?? "Original", "→"] + version + [delivered, method].compactMap { $0 },
                        reason: "The original needs \(original ?? "an unknown rate") and the link to \(server) has been \(link ?? "unmeasured"). Auto picked a version that fits.",
                        rate: original.flatMap { rate in link.map { "Original \(rate) · Link \($0)" } } ?? rateLine,
                        canTryOriginal: fit?.originalFits == false)
        }
        if let limits, changed {
            let names = [("source", server), ("receiver", "this server"), ("device", "this device")]
            let facts = version.joined(separator: " ")
            let by = names.compactMap { limits.reasons($0.0).isEmpty ? nil : $0.1 }.joined(separator: " and ")
            let why = limits.explanation(server: server) ?? "The limits on this share require a different version."
            let action = decision.method == "transcode" ? " It converts this title as you watch." : ""
            let left = originalFacts.map { $0 == "Dolby Vision" ? "DV" : $0 }
            let right = version + [delivered, method].compactMap { $0 }
            return Self(title: facts.isEmpty ? "Plays with limits" : "Plays in \(facts)", pill: by.isEmpty ? nil : "Limited by \(by)",
                        route: "\(sourceFacts) → \(facts) \(delivered ?? "") · \(method)",
                        formatChips: left + ["→"] + right, reason: why + action,
                        rate: rateLine)
        }
        if presentation.limits == nil && presentation.fit == nil {
            return Self(title: "How this will play", route: method,
                        reason: "This server didn’t report playback limits or a link estimate.")
        }
        if decision.method == "transcode" {
            let facts = version.joined(separator: " ")
            let target = version + [delivered, method].compactMap { $0 }
            return Self(title: facts.isEmpty ? "Plays with conversion" : "Plays in \(facts)",
                        route: "\(sourceFacts) → \(target.joined(separator: " · "))",
                        formatChips: originalFacts + ["→"] + target, rate: rateLine)
        }
        return Self(title: "Plays as the original", pill: fit?.originalFits == true ? "Fits your link" : nil,
                    route: "\(sourceFacts) · \(method)", formatChips: originalFacts + [method],
                    rate: delivered.map { "Needs \($0) · Link to \(server): \(link ?? "Not measured yet")" } ?? "Link: Not measured yet")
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
        let bitrate = original ? decision.presentation.fit?.originalKbps : decision.rungRate(requested)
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
            }
        let parties = Set(fields.compactMap { limits.boundBy[$0] ?? nil })
        // A device limit is the user's current Quality preference. Choosing a
        // different rung replaces that preference on the next decision.
        return limits.qualityReason(server: sharingServer, parties: parties)
    }
}

@MainActor
extension SharedPlaybackPlan {
    func sharedPlaybackInfo(server: String, status: String? = nil) -> String {
        if decision.presentation.limits == nil, decision.presentation.fit == nil, let status { return status }
        let facts = sharingInfo(server: server).map { "\($0.0)   \($0.1)" }.joined(separator: "\n")
        return [facts, status].compactMap { $0 }.joined(separator: "\n")
    }

    func sharingInfo(server: String) -> [(String, String)] {
        let p = decision.presentation
        let limits = p.limits?.attribution(server: server) ?? "Limits weren’t reported by \(server)"
        let why = p.limits?.playbackReason ?? p.reasons?.first ?? "No limit reported"
        return [("Method", decision.deliveryLabel), ("Reason", why), ("Limited by", limits), ("Served by", "\(server), through this server"),
                ("Link from sharer", p.fit?.line ?? "Not measured yet")]
    }

    func qualityLabel(_ quality: PlaybackQuality) -> String {
        let fit = decision.presentation.fit
        switch quality {
        case .auto:
            guard rawQuality == .auto, let fit else { return quality.label }
            let height = decision.outputHeight
            return [quality.label, height.map(SharedPlaybackLimits.height), SharedPlaybackLimits.rate(fit.deliveredKbps)]
                .compactMap { $0 }.joined(separator: " · ")
        case .original:
            let height = decision.presentation.source?.height.map(SharedPlaybackLimits.height)
            let range = decision.presentation.source?.hdr == "dolby_vision" ? "Dolby Vision" : decision.presentation.source?.hdrFormat
            let facts = [height, range, fit?.originalKbps.map(SharedPlaybackLimits.rate)].compactMap { $0 }
            return quality.label + (facts.isEmpty ? "" : " · " + facts.joined(separator: " "))
        default:
            let rate = decision.rungRate(quality.rungHeight)
            return quality.label + (rate.map { " · " + SharedPlaybackLimits.rate($0) } ?? "")
        }
    }
}

@MainActor
extension SharedPlaybackPlan {
    func sharedQualityChoices(choose: @escaping (PlaybackQuality) -> Void) -> [RemoteChoice] {
        PlaybackQuality.allCases.map { quality in
            let restriction = self.restriction(quality)
            return RemoteChoice(id: quality.rawValue, label: self.qualityLabel(quality), selected: self.rawQuality == quality,
                                detail: restriction, unavailable: restriction != nil) {
                if restriction == nil { choose(quality) }
            }
        }
    }
}

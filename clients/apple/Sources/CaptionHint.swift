import CoreGraphics
import Foundation

// The Dolby Vision Level 5 caption placement hint on Apple
// (docs/clients/DV-LEVEL5-CAPTION-HINT.md §6). The server's active-area
// timeline only makes generated captions move earlier — into a bar the
// picture has confirmed, or out of one the picture is about to fill. The
// luma detector in `CaptionBars` keeps running and has the last word.

/// The picture area captions are placed against, as fractions of the video
/// rect's height. Only `bottom` affects placement today, because
/// `CaptionPlacement.layout` reads only the bottom edge of the picture.
struct CaptionInsets: Equatable {
    var top: CGFloat
    var bottom: CGFloat

    static let zero = CaptionInsets(top: 0, bottom: 0)

    /// The detector measures symmetric bars.
    init(uniform inset: CGFloat) { top = inset; bottom = inset }
    init(top: CGFloat, bottom: CGFloat) { self.top = top; self.bottom = bottom }

    func picture(in video: CGRect) -> CGRect {
        CGRect(x: video.minX, y: video.minY + video.height * top,
               width: video.width, height: max(0, video.height * (1 - top - bottom)))
    }
}

/// `GET /api/v1/files/{id}/dv/active-area.json`, `dv-active-area-v1`.
/// Runs are ticks of `time_base` on the source timeline of `pgs-v1` cue
/// times, whose value at item zero is the session's media origin.
struct DVActiveAreaTimeline: Decodable, Equatable {
    static let format = "dv-active-area-v1"
    /// The server stores at most 256 KiB of timeline (`MAX_STORED_BODY`,
    /// else `too_variable`). Serving swaps `origin_us` for the generation
    /// and rebases run times, so the served body can be slightly larger.
    static let maximumBytes = 262_144 + 32_768

    struct Frame: Decodable, Equatable { let width: Int; let height: Int }
    struct TimeBase: Decodable, Equatable { let num: Int64; let den: Int64 }
    struct Area: Decodable, Equatable {
        let top: Double, bottom: Double, left: Double, right: Double
        /// Level 5 all zero: "no bar", usable only to withdraw (§3.2).
        var isZero: Bool { top == 0 && bottom == 0 && left == 0 && right == 0 }
    }
    struct Run: Decodable, Equatable {
        let start: Int64, end: Int64, step: Int64
        let area: Area?
    }

    let format: String
    let generation: String
    let frame: Frame
    let timeBase: TimeBase
    let runs: [Run]
    let malformed: UInt64

    var aspect: CGFloat { CGFloat(frame.width) / CGFloat(frame.height) }

    /// A body the S2 server could have produced, or nothing.
    func validated() throws -> Self {
        guard format == Self.format,
              generation.range(of: "^[0-9a-f]{64}$", options: .regularExpression) != nil,
              frame.width > 0, frame.height > 0, timeBase.num > 0, timeBase.den > 0,
              !runs.isEmpty else { throw DVActiveAreaError.invalid }
        var previousEnd = Int64.min
        for run in runs {
            let (duration, overflow) = run.end.subtractingReportingOverflow(run.start)
            guard !overflow, duration > 0, run.start >= previousEnd, run.step > 0,
                  run.step <= duration else { throw DVActiveAreaError.invalid }
            if let area = run.area {
                let edges = [area.top, area.bottom, area.left, area.right]
                guard edges.allSatisfy({ $0.isFinite && $0 >= 0 && $0 < 0.5 }) else { throw DVActiveAreaError.invalid }
            }
            previousEnd = run.end
        }
        return self
    }

    /// A tick on the source timeline as item seconds: `start · num / den − base`.
    func itemSeconds(_ ticks: Int64, baseMs: Int) -> Double {
        Double(ticks) * Double(timeBase.num) / Double(timeBase.den) - Double(baseMs) / 1_000
    }

    /// The run showing at an item time, if any.
    func run(atItemSeconds seconds: Double, baseMs: Int) -> Run? {
        let ticks = (seconds + Double(baseMs) / 1_000) * Double(timeBase.den) / Double(timeBase.num)
        guard ticks.isFinite else { return nil }
        var low = 0, high = runs.count
        while low < high {
            let mid = (low + high) / 2
            if Double(runs[mid].end) <= ticks { low = mid + 1 } else { high = mid }
        }
        guard low < runs.count, Double(runs[low].start) <= ticks else { return nil }
        return runs[low]
    }
}

enum DVActiveAreaError: Error { case invalid }

/// One answer of the active-area route.
enum DVActiveAreaFetch: Equatable {
    case timeline(DVActiveAreaTimeline)
    /// `304`: the generation sent in `If-None-Match` is still current.
    case notModified
    /// `202`: the levels job is reading the title. Asked again on the next bind.
    case preparing
    /// `404` with its typed code (`no_active_area`, `unreadable`,
    /// `too_variable`, `refused`): no hint for this source generation.
    case absent(code: String)

    private static var decoder: JSONDecoder {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }

    /// Reads one answer. A refusal other than a typed `404` throws.
    static func read(status: Int, data: Data, refusalCode: String? = nil) throws -> Self {
        switch status {
        case 200:
            guard data.count <= DVActiveAreaTimeline.maximumBytes else { throw DVActiveAreaError.invalid }
            return .timeline(try decoder.decode(DVActiveAreaTimeline.self, from: data).validated())
        case 202: return .preparing
        case 304: return .notModified
        case 404:
            guard let refusalCode, !refusalCode.isEmpty else { throw APIError.http(404) }
            return .absent(code: refusalCode)
        default: throw APIError.http(status)
        }
    }

    /// The `If-None-Match` value for a cached generation.
    static func entityTag(_ generation: String) -> String { "\"\(generation)\"" }
}

/// What this player has learnt per file, for its lifetime (§6.4, §6.3):
/// the last timeline read, a stable typed `404`, and every timeline
/// generation the picture contradicted. Distrust is per file and
/// generation, not per player item, so a reopen, a quality switch, a repair
/// or a prepared handoff never re-trusts a contradicted timeline.
@MainActor
final class DVActiveAreaCache {
    private enum Entry { case timeline(DVActiveAreaTimeline), absent(String) }
    private var entries: [String: Entry] = [:]
    private var distrusted: [String: String] = [:]

    func timeline(_ key: String) -> DVActiveAreaTimeline? {
        if case .timeline(let timeline)? = entries[key] { return timeline }
        return nil
    }
    /// The typed `404` code this player already received for the file.
    func absence(_ key: String) -> String? {
        if case .absent(let code)? = entries[key] { return code }
        return nil
    }
    func store(_ timeline: DVActiveAreaTimeline, for key: String) { entries[key] = .timeline(timeline) }
    func storeAbsence(_ code: String, for key: String) { entries[key] = .absent(code) }
    func forget(_ key: String) { entries[key] = nil }

    func distrust(_ key: String, generation: String, reason: String) {
        distrusted[key + "\u{0}" + generation] = reason
    }
    func distrustReason(_ key: String, generation: String) -> String? {
        distrusted[key + "\u{0}" + generation]
    }
}

/// The picture contradicted a timeline: logged once per transition (§6.5).
struct CaptionHintDistrust: Equatable {
    let key: String
    let generation: String
    let reason: String
    let itemSeconds: Double
}

/// Where the monitor reads the timeline of the item it binds: the file's
/// identity, the player's cache and the authenticated loader for this route.
struct CaptionHintSource {
    let key: String
    let cache: DVActiveAreaCache
    let fetch: @MainActor (_ ifNoneMatch: String?) async throws -> DVActiveAreaFetch
    /// Told when the picture distrusts a timeline (the player's client log).
    var distrusted: (@MainActor (CaptionHintDistrust) -> Void)? = nil

    /// What a revalidation means for the timeline already adopted.
    enum Revalidation: Equatable {
        /// `304`, or an error with a cached copy: keep what is adopted.
        case keep
        /// A `200`: this generation is current.
        case replace(DVActiveAreaTimeline)
        /// A `202`, a typed `404`, or an error without a cached copy:
        /// detector-only placement for the item.
        case drop
    }

    /// The cached copy a bind adopts at once, before any request.
    @MainActor var cached: DVActiveAreaTimeline? { cache.timeline(key) }
    /// A typed `404` is stable for the source generation: never asked again
    /// by this player. A `202` is asked again on the next bind.
    @MainActor var knownAbsent: Bool { cache.absence(key) != nil }

    /// One bind's revalidation, with `If-None-Match` on the cached generation.
    @MainActor
    func revalidate() async -> Revalidation {
        let cached = cache.timeline(key)
        do {
            switch try await fetch(cached.map { DVActiveAreaFetch.entityTag($0.generation) }) {
            case .timeline(let timeline):
                cache.store(timeline, for: key)
                return .replace(timeline)
            case .notModified:
                return cached == nil ? .drop : .keep
            case .preparing:
                cache.forget(key)
                return .drop
            case .absent(let code):
                cache.storeAbsence(code, for: key)
                return .drop
            }
        } catch {
            return cached == nil ? .drop : .keep
        }
    }
}

/// What Playback Info says about generated caption placement (§6.5).
struct CaptionPlacementReport: Equatable {
    enum Mode: Equatable { case detector, confirmed, distrusted }
    var mode: Mode
    /// The server's count of pictures whose Level 5 was malformed.
    var malformed: UInt64 = 0
    /// Why the timeline was distrusted, in words.
    var distrust: String?

    var value: String {
        switch mode {
        case .detector: return "Detector"
        case .confirmed: return "Level 5 confirmed"
        case .distrusted: return "Level 5 distrusted"
        }
    }

    var note: String? {
        var parts: [String] = []
        if let distrust { parts.append(distrust) }
        if malformed > 0 { parts.append("\(malformed) malformed Level 5 \(malformed == 1 ? "picture" : "pictures")") }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

// MARK: - Scheduling run boundaries (§6.2)

/// One hint animation: the bottom inset captions take over an item-time span.
struct CaptionHintSpan: Equatable {
    let start: Double
    let end: Double
    let bottom: CGFloat
}

enum CaptionHintSchedule {
    /// A contraction (a growing bar) animates only with this much of its run
    /// left when the cue starts showing.
    static let contractionMinimum = 1.0

    /// The spans a cue showing over `cue` (item seconds) takes from the
    /// timeline. Unknown runs and gaps get none, so the detector's model
    /// position shows through. Spans never overlap.
    ///
    /// Boundary timing is always the safe side of the frame edge:
    /// - an expansion (a smaller bar) and any zero run start half a frame
    ///   early, and the outgoing span hands over at that moment;
    /// - a contraction (a larger bar) and a known run after an unknown one
    ///   start half a frame late, the outgoing smaller-bar span (still clear
    ///   of the new picture) covering the half frame.
    ///
    /// A contraction is a bar growing from the adjacent known run, or from
    /// the default position for a run that begins while the cue shows. A run
    /// already showing when the cue starts, with nothing known before it,
    /// makes no jump, so it is not one. A contraction with less than a
    /// second left gets no span of its own: the adjacent smaller-bar span
    /// keeps going through it, so a short insert does not make captions
    /// jump down and back.
    static func spans(_ timeline: DVActiveAreaTimeline, baseMs: Int, cue: Range<Double>) -> [CaptionHintSpan] {
        guard !cue.isEmpty else { return [] }
        let seconds = { (ticks: Int64) in timeline.itemSeconds(ticks, baseMs: baseMs) }
        let half = { (run: DVActiveAreaTimeline.Run) in
            Double(run.step) * Double(timeline.timeBase.num) / Double(timeline.timeBase.den) / 2
        }
        let runs = timeline.runs
        // The first run ending after the cue starts; one run earlier gives
        // its boundary context.
        var low = 0, high = runs.count
        while low < high {
            let mid = (low + high) / 2
            if seconds(runs[mid].end) <= cue.lowerBound { low = mid + 1 } else { high = mid }
        }
        var result: [CaptionHintSpan] = []
        // The previous known, adjacent run: the bottom showing at its end,
        // where it ends, and its span.
        var previous: (bottom: CGFloat, end: Int64, spanIndex: Int?)?
        for run in runs[max(0, low - 1)...] {
            if seconds(run.start) - half(run) >= cue.upperBound { break }
            guard let area = run.area else { previous = nil; continue }
            let bottom = CGFloat(area.bottom)
            let adjacent = previous.map { $0.end == run.start } ?? false
            let before = adjacent ? previous?.bottom ?? 0 : 0
            let nominal = seconds(run.start)
            let end = seconds(run.end)
            let index = adjacent ? previous?.spanIndex : nil
            var start = nominal
            if bottom == 0 || (adjacent && bottom < before) {
                start = nominal - half(run)
                if let index {
                    let old = result[index]
                    let cut = max(old.start, min(old.end, start))
                    if cut <= old.start { result.remove(at: index) } else {
                        result[index] = CaptionHintSpan(start: old.start, end: cut, bottom: old.bottom)
                    }
                }
            } else {
                let growing = adjacent ? bottom > before : nominal > cue.lowerBound
                // A run already showing when the cue appears has no visible edge.
                if growing || (!adjacent && nominal > cue.lowerBound) { start = nominal + half(run) }
                if growing, end - max(start, cue.lowerBound) < contractionMinimum {
                    if let index, result[index].end >= min(nominal, cue.upperBound) {
                        let old = result[index]
                        result[index] = CaptionHintSpan(start: old.start, end: max(old.end, min(end, cue.upperBound)),
                                                        bottom: old.bottom)
                        previous = (before, run.end, index)
                    } else {
                        previous = (before, run.end, nil)
                    }
                    continue
                }
                if growing, let index, start > nominal {
                    // The smaller bar's position covers the half frame.
                    let old = result[index]
                    if old.end >= min(nominal, cue.upperBound) {
                        result[index] = CaptionHintSpan(start: old.start, end: min(start, cue.upperBound), bottom: old.bottom)
                    }
                }
            }
            let lower = max(start, cue.lowerBound), upper = min(end, cue.upperBound)
            if lower >= upper {
                previous = (bottom, run.end, nil)
            } else {
                result.append(CaptionHintSpan(start: lower, end: upper, bottom: bottom))
                previous = (bottom, run.end, result.count - 1)
            }
        }
        return result
    }
}

// MARK: - Trust and the cross-check (§6.3)

/// What one decoded frame shows about the run on screen.
struct CaptionHintProbe: Equatable {
    /// A bright row inside the claimed active area, within 5% of the picture
    /// height of a claimed band's edge.
    var pictureAtEdge: Bool
    /// A bright row inside a claimed band, 1% of the height or more away
    /// from its boundary.
    var pictureInBand: Bool

    static let empty = CaptionHintProbe(pictureAtEdge: false, pictureInBand: false)
}

struct CaptionHintTrust: Equatable {
    enum State: Equatable {
        /// No hint animations until the picture confirms a claimed bar.
        case unconfirmed
        case confirmed
        /// Confirmed, but the frames cannot be read: animations removed.
        case suspended
        /// The picture contradicted the hint: dropped for this generation.
        case distrusted(String)
    }

    static let window = 0.5
    /// Bright rows in the claimed band in this share of the readable
    /// claimed-bar frames of the last half second contradict the hint.
    static let brightShare = 0.75
    /// The detector's row quantisation and a correct Level 5 a few rows
    /// inside the matte.
    static let margin: CGFloat = 0.01

    private(set) var state = State.unconfirmed
    private var confirmingSince: Double?
    private var confirmingSawPicture = false
    /// Readable frames of claimed-bar runs in the last half second of item
    /// time, and whether each had a bright row in the band. Gaps only age
    /// it; unknown and zero runs and unreadable frames neither add nor clear.
    private var bandEvidence: [(time: Double, bright: Bool)] = []
    private var evidenceSince: Double?
    private var largerSince: Double?
    private var last = -Double.infinity

    init() {}
    /// A generation this player already distrusted.
    init(distrusted reason: String) { state = .distrusted(reason) }

    static func == (lhs: Self, rhs: Self) -> Bool { lhs.state == rhs.state }

    /// Whether hint animations belong on the captions now.
    var installs: Bool { state == .confirmed }
    var isDistrusted: Bool { if case .distrusted = state { return true }; return false }

    /// A seek, a discontinuity or a new video rect: the confirmation window
    /// and the detector comparison restart. Band evidence ages by item time
    /// and is cleared only when time runs backwards. The state is kept.
    mutating func restart() {
        confirmingSince = nil; confirmingSawPicture = false
        largerSince = nil
        last = -Double.infinity
    }

    /// One sampled frame at item `time`. `run` is the timeline's run there;
    /// `probe` is nil when the frame could not be read (an unsupported
    /// format, a clean-rect or aspect mismatch, too small). `detector` is the
    /// detector's stable inset (the 250 ms rule), 0 when it has none.
    mutating func observe(run: DVActiveAreaTimeline.Run?, probe: CaptionHintProbe?, detector: CGFloat, at time: Double) {
        guard !isDistrusted else { return }
        if time < last || time - last > 0.15 { restart() }
        if let newest = bandEvidence.last?.time, time < newest { bandEvidence = []; evidenceSince = nil }
        last = time
        bandEvidence.removeAll { $0.time <= time - Self.window }
        if bandEvidence.isEmpty { evidenceSince = nil }
        guard let probe else {
            // The detector reads nothing from such frames either.
            confirmingSince = nil; confirmingSawPicture = false; largerSince = nil
            if state == .confirmed { state = .suspended }
            return
        }
        if state == .suspended { state = .confirmed }
        guard let area = run?.area else {
            // Unknown: nothing to confirm or contradict; the detector is in charge.
            confirmingSince = nil; confirmingSawPicture = false; largerSince = nil
            return
        }
        // A stable detector bar larger than the hint's, zero runs included.
        if detector > CGFloat(area.bottom) + Self.margin {
            let since = largerSince ?? time
            largerSince = since
            if time - since >= Self.window {
                state = .distrusted("The picture showed a larger bar than Level 5")
                return
            }
        } else {
            largerSince = nil
        }
        guard !area.isZero, area.top > 0 || area.bottom > 0 else {
            confirmingSince = nil; confirmingSawPicture = false
            return
        }
        bandEvidence.append((time, probe.pictureInBand))
        let since = evidenceSince ?? time
        evidenceSince = since
        let bright = bandEvidence.filter(\.bright).count
        if bright > 0, time - since >= Self.window,
           Double(bright) >= Self.brightShare * Double(bandEvidence.count) {
            state = .distrusted("The picture showed content inside the Level 5 bar")
            return
        }
        if probe.pictureInBand {
            confirmingSince = nil; confirmingSawPicture = false
            return
        }
        // Confirmation stays strict: a contiguous half second of claimed-bar
        // frames with no band picture, and picture at the edge among them.
        guard state == .unconfirmed else { return }
        let start = confirmingSince ?? time
        confirmingSince = start
        if probe.pictureAtEdge { confirmingSawPicture = true }
        if confirmingSawPicture, time - start >= Self.window { state = .confirmed }
    }
}

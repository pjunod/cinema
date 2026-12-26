import Foundation

/// Pure scheduling and time mapping for captions recognized on this device
/// (docs/features/DEVICE-CAPTIONS.md). No Speech framework, no network, no
/// player: everything here is film-clock milliseconds in and out.

/// One audio window to fetch and transcribe.
struct DeviceCaptionWindow: Equatable {
    let fromMs: Int
    let durationMs: Int
    var endMs: Int { fromMs + durationMs }
}

/// What the device allows right now. Scheduling only: nothing is refused.
enum DeviceCaptionPressure: Equatable {
    case normal
    /// Serious thermal state or Low Power Mode: keep less audio ahead.
    case constrained
    /// Critical thermal state: wait until the device cools.
    case paused

    static func from(thermal: ProcessInfo.ThermalState, lowPower: Bool) -> DeviceCaptionPressure {
        if thermal == .critical { return .paused }
        return thermal == .serious || lowPower ? .constrained : .normal
    }
}

struct DeviceCaptionSchedule: Equatable {
    static let windowMs = 30_000
    static let overlapMs = 2_000
    static let seekPrerollMs = 5_000
    static let retainBehindMs = 120_000

    /// The contiguous film range whose audio has been transcribed.
    private(set) var covered: Range<Int>?

    /// Film time to keep transcribed ahead of the playhead.
    static func horizonMs(rate: Double, pressure: DeviceCaptionPressure) -> Int {
        let base: Int
        switch pressure {
        case .normal: base = 90_000
        case .constrained: base = 45_000
        case .paused: return 0
        }
        let speed = rate.isFinite ? min(2, max(1, rate)) : 1
        return Int(Double(base) * speed)
    }

    /// The next window wanted, or nil when enough is ahead (or nothing is left).
    func next(positionMs: Int, durationMs: Int, horizonMs: Int) -> DeviceCaptionWindow? {
        guard horizonMs > 0, durationMs > 0 else { return nil }
        let position = min(max(0, positionMs), durationMs - 1)
        let from: Int
        if let covered, position >= covered.lowerBound, position < covered.upperBound {
            guard covered.upperBound < durationMs, covered.upperBound - position < horizonMs else { return nil }
            from = max(0, covered.upperBound - Self.overlapMs)
        } else if let covered, covered.upperBound >= durationMs, position >= covered.lowerBound {
            return nil
        } else {
            // Start, a jump outside the covered range, or recognition that
            // fell behind: begin just before what the viewer is hearing.
            from = max(0, position - Self.seekPrerollMs)
        }
        return DeviceCaptionWindow(fromMs: from, durationMs: min(Self.windowMs, durationMs - from))
    }

    /// Record a transcribed window. Returns the seam that splits old cues from
    /// new ones, or nil when the window replaces everything held.
    mutating func completed(_ window: DeviceCaptionWindow) -> Int? {
        guard let old = covered, window.fromMs >= old.lowerBound, window.fromMs <= old.upperBound else {
            covered = window.fromMs ..< window.endMs
            return nil
        }
        covered = old.lowerBound ..< max(old.upperBound, window.endMs)
        return window.fromMs + (old.upperBound - window.fromMs) / 2
    }

    /// A viewer seek. True when the coverage and any in-flight window that
    /// does not reach the destination must be discarded.
    mutating func seek(to positionMs: Int, inFlight: DeviceCaptionWindow?) -> Bool {
        if let covered, covered.contains(positionMs) { return false }
        if let inFlight, positionMs >= inFlight.fromMs, positionMs < inFlight.endMs { return false }
        covered = nil
        return true
    }

    /// Forget coverage well behind the playhead, so memory stays bounded.
    mutating func prune(positionMs: Int) -> Int {
        let floor = max(0, positionMs - Self.retainBehindMs)
        if let old = covered, old.lowerBound < floor, floor < old.upperBound {
            covered = floor ..< old.upperBound
        }
        return floor
    }

    /// Cues from overlapping windows meet at the seam by their midpoints, so a
    /// sentence heard twice is shown once.
    static func merge(_ old: [CaptionCue], _ new: [CaptionCue], seamMs: Int?) -> [CaptionCue] {
        guard let seamMs else { return new }
        return old.filter { ($0.startMs + $0.endMs) / 2 < seamMs }
            + new.filter { ($0.startMs + $0.endMs) / 2 >= seamMs }
    }
}

/// One recognized run with its time inside the window's audio.
struct DeviceWord: Equatable {
    var startMs: Int
    var endMs: Int
    var text: String
}

enum DeviceCaptionCues {
    static let maximumCharacters = 84
    static let maximumDurationMs = 6_000
    static let breakGapMs = 800
    static let minimumShownMs = 1_000

    /// Group words into readable cues and move them onto the film clock:
    /// audio time zero is the window's `fromMs`.
    static func cues(words: [DeviceWord], window: DeviceCaptionWindow) -> [CaptionCue] {
        var groups: [[DeviceWord]] = []
        for word in words where word.endMs >= word.startMs {
            if var group = groups.last, let first = group.first, let last = group.last {
                let text = group.map(\.text).joined() + word.text
                let sentenceEnded = last.text.trimmingCharacters(in: .whitespaces).last.map { ".?!\u{3002}\u{FF1F}\u{FF01}".contains($0) } ?? false
                if !sentenceEnded, word.startMs - last.endMs <= breakGapMs,
                   word.endMs - first.startMs <= maximumDurationMs, text.count <= maximumCharacters {
                    group.append(word)
                    groups[groups.count - 1] = group
                    continue
                }
            }
            groups.append([word])
        }
        var cues: [CaptionCue] = []
        for (index, group) in groups.enumerated() {
            let text = group.map(\.text).joined().trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty, let first = group.first, let last = group.last else { continue }
            let start = min(max(0, first.startMs), window.durationMs)
            var end = max(last.endMs, start + minimumShownMs)
            if index + 1 < groups.count { end = min(end, max(last.endMs, groups[index + 1][0].startMs)) }
            end = min(end, window.durationMs)
            guard end > start else { continue }
            let film = window.fromMs + start
            cues.append(CaptionCue(cueId: "device-\(film)-\(index)", startMs: film,
                                   endMs: window.fromMs + end, text: text))
        }
        return cues
    }
}

enum DeviceCaptionLanguage {
    private static let threeLetter: [String: String] = [
        "ara": "ar", "cat": "ca", "ces": "cs", "cze": "cs", "chi": "zh", "zho": "zh", "dan": "da",
        "deu": "de", "ger": "de", "dut": "nl", "nld": "nl", "ell": "el", "gre": "el", "eng": "en",
        "fin": "fi", "fra": "fr", "fre": "fr", "heb": "he", "hin": "hi", "hrv": "hr", "hun": "hu",
        "ind": "id", "ita": "it", "jpn": "ja", "kor": "ko", "may": "ms", "msa": "ms", "nor": "no",
        "pol": "pl", "por": "pt", "ron": "ro", "rum": "ro", "rus": "ru", "slk": "sk", "slo": "sk",
        "spa": "es", "swe": "sv", "tha": "th", "tur": "tr", "ukr": "uk", "vie": "vi",
    ]

    /// The language codes behind the recognizer's locale identifiers.
    static func codes(_ locales: [String]) -> [String] {
        Set(locales.compactMap { Locale(identifier: $0).language.languageCode?.identifier }).sorted()
    }

    /// The language code a container tag names, or nil when it names none.
    static func normalized(_ tag: String?) -> String? {
        guard let primary = tag?.lowercased().split(whereSeparator: { $0 == "-" || $0 == "_" }).first
        else { return nil }
        let code = String(primary)
        if ["und", "mul", "mis", "zxx", "unk"].contains(code) { return nil }
        return threeLetter[code] ?? code
    }

    /// Whether a stored track already serves this viewer: full (not forced)
    /// captions in the spoken or preferred language, or untagged ones, which
    /// might be either.
    static func storedTrackFits(_ tracks: [SubtitleTrack], spoken: String?, preferred: String?) -> Bool {
        let wanted = Set([normalized(spoken), normalized(preferred)].compactMap { $0 })
        return tracks.contains { track in
            guard !track.forced else { return false }
            guard let language = normalized(track.language) else { return true }
            return wanted.isEmpty || wanted.contains(language)
        }
    }
}

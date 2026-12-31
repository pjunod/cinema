import Foundation

// "What was that?": rewind a little and show subtitles until playback is back
// where the viewer was. Pure logic only. The cases every native client must
// reproduce are in tests/playback/subtitle-replay-cases.json.

/// Cue timing in milliseconds. The end is exclusive.
struct SubtitleReplayCue: Equatable, Sendable {
    let startMs: Int
    let endMs: Int
}

struct SubtitleReplayTrack: Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        case text
        case overlay
        case burn
    }

    let index: Int
    let language: String?
    let forced: Bool
    let kind: Kind
}

enum SubtitleReplayRules {
    static let replayMs = 30_000
    static let maxSnapBackMs = 10_000
    static let minPositionMs = 1_000
    static let holdMs = 1_000
    static let chipMs = 5_000

    static let buttonLabel = "What was that?"
    static let temporaryPillLabel = "Replaying · subtitles on"
    static let alreadyOnPillLabel = "Replaying"
    static let unavailablePillLabel = "Replaying · no subtitles for this title"

    /// Moves a replay start back to the beginning of the cue on screen there,
    /// if that cue began recently enough. `cues` may be in any order.
    static func snap(targetMs: Int, cues: [SubtitleReplayCue]?) -> Int {
        let onScreen = (cues ?? []).filter {
            $0.startMs <= targetMs && targetMs < $0.endMs && targetMs - $0.startMs <= maxSnapBackMs
        }
        return onScreen.map(\.startMs).min() ?? targetMs
    }

    /// The cue timings of a WebVTT document, sorted by start.
    static func cueTimes(fromWebVTT text: String) -> [SubtitleReplayCue] {
        var document = text
            .replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
        if document.hasPrefix("\u{FEFF}") {
            document.removeFirst()
        }
        let lines = document.split(separator: "\n", omittingEmptySubsequences: false)
        guard let header = lines.first, isBlock(header, named: "WEBVTT") else { return [] }

        // The first block is the header; each later one is a cue or a comment.
        // Only an empty line ends a block: a line of spaces is cue text.
        let blocks = lines.split(whereSeparator: \.isEmpty).dropFirst()
        var cues: [SubtitleReplayCue] = []
        for block in blocks {
            guard let first = block.first,
                  !["NOTE", "STYLE", "REGION"].contains(where: { isBlock(first, named: $0) }),
                  // The timing line is first, or second after an identifier.
                  let timing = block.prefix(2).first(where: { $0.contains("-->") }),
                  let cue = cue(fromTimingLine: String(timing))
            else { continue }
            cues.append(cue)
        }
        // Equal starts keep the file's order, which `sorted` does not promise.
        return cues.enumerated()
            .sorted { ($0.element.startMs, $0.offset) < ($1.element.startMs, $1.offset) }
            .map(\.element)
    }

    /// The track to show for a temporary replay, or nil if none can be used.
    static func pick(tracks: [SubtitleReplayTrack], preferred: String?, audio: String?) -> Int? {
        var wanted = normalizedLanguage(preferred)
        if wanted == "off" {
            wanted = nil
        }
        let spoken = normalizedLanguage(audio)

        func rank(_ track: SubtitleReplayTrack) -> (Int, Int, Int) {
            let language = normalizedLanguage(track.language)
            let languageRank: Int
            if language != nil, language == wanted {
                languageRank = 0
            } else if language != nil, language == spoken {
                languageRank = 1
            } else {
                languageRank = 2
            }
            return (languageRank, track.kind == .text ? 0 : 1, track.index)
        }

        return tracks
            .filter { !$0.forced && $0.kind != .burn }
            .min { rank($0) < rank($1) }?
            .index
    }

    private static func normalizedLanguage(_ language: String?) -> String? {
        let value = language?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? ""
        return value.isEmpty ? nil : value
    }

    private static func isBlock(_ line: Substring, named name: String) -> Bool {
        guard line.hasPrefix(name) else { return false }
        let next = line.dropFirst(name.count).first
        return next == nil || next == " " || next == "\t"
    }

    private static func cue(fromTimingLine line: String) -> SubtitleReplayCue? {
        let isSpace = { (character: Character) in character == " " || character == "\t" }
        guard let arrow = line.range(of: "-->") else { return nil }
        let before = line[..<arrow.lowerBound], after = line[arrow.upperBound...]
        guard before.last.map(isSpace) == true, after.first.map(isSpace) == true,
              let start = milliseconds(before.trimmingCharacters(in: .init(charactersIn: " \t"))),
              // Anything after the end time is cue settings.
              let endToken = after.split(whereSeparator: isSpace).first,
              let end = milliseconds(String(endToken)),
              end > start
        else { return nil }
        return SubtitleReplayCue(startMs: start, endMs: end)
    }

    /// `[hours:]mm:ss.ttt`
    private static func milliseconds(_ timestamp: String) -> Int? {
        func number(_ text: Substring, digits: ClosedRange<Int>) -> Int? {
            guard digits.contains(text.utf8.count),
                  text.utf8.allSatisfy({ (UInt8(ascii: "0")...UInt8(ascii: "9")).contains($0) })
            else { return nil }
            return Int(text)
        }

        var fields = timestamp.split(separator: ":", omittingEmptySubsequences: false)
        var hours = 0
        if fields.count == 3 {
            guard let value = number(fields.removeFirst(), digits: 1...6) else { return nil }
            hours = value
        }
        guard fields.count == 2 else { return nil }
        let seconds = fields[1].split(separator: ".", omittingEmptySubsequences: false)
        guard seconds.count == 2,
              let minute = number(fields[0], digits: 2...2), minute < 60,
              let second = number(seconds[0], digits: 2...2), second < 60,
              let fraction = number(seconds[1], digits: 3...3)
        else { return nil }
        return ((hours * 60 + minute) * 60 + second) * 1_000 + fraction
    }
}

struct SubtitleReplaySession: Equatable, Sendable {
    enum Subtitles: Equatable, Sendable {
        /// The replay turned them on and turns them off when it ends.
        case temporary
        /// They are the viewer's, so the replay leaves them alone.
        case alreadyOn
        /// There is no track the replay can use.
        case unavailable
    }

    struct State: Equatable, Sendable {
        /// Where the viewer was; the replay ends on reaching it again.
        var originMs: Int
        var startMs: Int
        var subtitles: Subtitles
        /// A position below the origin has been seen since the latest begin.
        var armed: Bool
    }

    struct Begin: Equatable, Sendable {
        let seekToMs: Int?
        let enableTrack: Int?
    }

    struct PositionResult: Equatable, Sendable {
        let ended: Bool
        let disableSubtitles: Bool
    }

    private(set) var state: State?

    var isActive: Bool { state != nil }

    var pillLabel: String? {
        switch state?.subtitles {
        case .temporary: return SubtitleReplayRules.temporaryPillLabel
        case .alreadyOn: return SubtitleReplayRules.alreadyOnPillLabel
        case .unavailable: return SubtitleReplayRules.unavailablePillLabel
        case nil: return nil
        }
    }

    /// Starts a replay, or moves an active one further back. `candidate` is the
    /// track to enable if captions are off.
    mutating func begin(
        positionMs: Int,
        captionsOn: Bool,
        candidate: Int?,
        cues: [SubtitleReplayCue]?
    ) -> Begin {
        if state == nil, positionMs < SubtitleReplayRules.minPositionMs {
            return Begin(seekToMs: nil, enableTrack: nil)
        }
        let start = SubtitleReplayRules.snap(
            targetMs: max(0, positionMs - SubtitleReplayRules.replayMs),
            cues: cues
        )
        if var active = state {
            active.originMs = max(active.originMs, positionMs)
            active.startMs = start
            active.armed = false
            state = active
            return Begin(seekToMs: start, enableTrack: nil)
        }
        let subtitles: Subtitles = captionsOn ? .alreadyOn : candidate == nil ? .unavailable : .temporary
        state = State(originMs: positionMs, startMs: start, subtitles: subtitles, armed: false)
        return Begin(seekToMs: start, enableTrack: subtitles == .temporary ? candidate : nil)
    }

    /// Feed every playback position here while a replay is active.
    mutating func position(_ ms: Int) -> PositionResult {
        let playing = PositionResult(ended: false, disableSubtitles: false)
        guard let active = state else { return playing }
        if ms < active.originMs {
            state?.armed = true
            return playing
        }
        // Until the rewind lands, the old position is still being reported.
        guard active.armed else { return playing }
        state = nil
        return PositionResult(ended: true, disableSubtitles: active.subtitles == .temporary)
    }

    /// The viewer chose a subtitle setting, so it is theirs to keep.
    mutating func userChangedSubtitles() {
        state?.subtitles = .alreadyOn
    }

    /// The player could not turn the picked track on. The replay goes on
    /// without subtitles, and has none to turn off at the end.
    mutating func enableFailed() {
        if state?.subtitles == .temporary { state?.subtitles = .unavailable }
    }

    mutating func reset() {
        state = nil
    }
}

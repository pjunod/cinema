import Foundation

/// One reading of how far the picture runs behind the playback clock.
struct PictureLagSample: Equatable {
    /// Clock time minus the display time of the newest frame the player's
    /// video output holds, in real time. Nil when it had no new frame to give.
    var lagMs: Int?
    /// `AVPlayerItemTrack.currentVideoFrameRate`.
    var framesPerSecond: Double?
    /// What the server says it sends. Known only when it encodes the video.
    var expectedFramesPerSecond: Double?
    /// The access log's running total.
    var droppedFrames: Int?
    var rate: Double = 1

    /// Both times are positions in the film, which pass `rate` times faster
    /// than the viewer's own clock.
    static func lagMs(clockSeconds: Double, shownSeconds: Double, rate: Double) -> Int? {
        let lag = (clockSeconds - shownSeconds) / rate * 1_000
        guard rate > 0, lag.isFinite, abs(lag) < 604_800_000 else { return nil }
        return Int(lag.rounded())
    }
}

/// Follows the lag of one attached item, decides which readings are worth a log
/// line, and whether Playback info says that the picture keeps falling behind
/// (docs/clients/PLAYBACK-INFO-FINDING-AMENDMENT.md §8). Nothing here changes
/// playback.
///
/// An overloaded AVPlayer does not drop frames: it shows every frame, later and
/// later, and its dropped-frame count stays at 0. The lag is the evidence.
struct PictureLagMonitor {
    static let sampleEveryMs = 2_000
    /// A seek, resume or new item settles before the first reading. Those
    /// owners read the same video output, and a frame read here is one they
    /// would not see.
    static let settleMs = 4_000
    static let behindMs = 500
    /// While the picture stays behind, one line a minute shows whether the lag
    /// keeps growing.
    static let repeatEverySamples = 30
    /// A picture that keeps crossing the threshold is one finding. Later spells
    /// inside this time are counted in the summary and not logged.
    static let betweenSpellsMs = 60_000
    /// Playback without two late readings in a row that retires the sentence.
    static let clearMs = 30_000
    /// The most one interval between readings adds to that time.
    static let maxIntervalMs = 5_000
    /// A frame that is held on screen looks late although nothing is late. The
    /// sentence says nothing about a picture that changes less often than this.
    static let sentenceMinFramesPerSecond = 10.0

    enum Phase: String { case behind, still_behind, caught_up, summary }

    struct Report: Equatable {
        let phase: Phase
        let last: PictureLagSample
        let maxLagMs: Int?
        let samples: Int
        /// Readings for which the output had no new frame. A summary with only
        /// these means the lag could not be measured, not that it was zero.
        let unread: Int
        /// How many separate times the picture fell behind.
        let spells: Int

        /// The server keeps the first 200 characters.
        var detail: String {
            func text(_ value: Int?) -> String { value.map(String.init) ?? "none" }
            func text(_ value: Double?) -> String {
                value.flatMap { $0.isFinite && $0 > 0 ? String(format: "%.2f", $0) : nil } ?? "none"
            }
            return "phase=\(phase.rawValue) lag_ms=\(text(last.lagMs)) max_lag_ms=\(text(maxLagMs))"
                + " spells=\(spells) samples=\(samples) unread=\(unread) fps=\(text(last.framesPerSecond))"
                + " expected_fps=\(text(last.expectedFramesPerSecond)) dropped=\(text(last.droppedFrames))"
                + " rate=\(text(last.rate))"
        }
    }

    private weak var attachment: AnyObject?
    private var eligibleSinceMs: Int?
    private var lastSampleMs: Int?
    private var last: PictureLagSample?
    private var maxLagMs: Int?
    private var samples = 0
    private var unread = 0
    private var overThreshold = 0
    private var underThreshold = 0
    private var samplesBehind = 0
    private var spells = 0
    private var spellLoggedMs: Int?
    private var spellIsLogged = false
    private(set) var isBehind = false
    /// Whether Playback info draws the sentence. It outlasts `isBehind`, so a
    /// picture that keeps crossing the threshold does not make it flicker.
    private(set) var keepsFallingBehind = false
    private var lateForSentence = 0
    private var calmMs = 0
    /// The last reading of undisturbed playback, which the next one counts from.
    private var calmFromMs: Int?

    /// Whether a reading is due now. `eligible` is false while paused, seeking,
    /// resuming or changing stream.
    mutating func isDue(nowMs: Int, eligible: Bool) -> Bool {
        guard eligible else {
            eligibleSinceMs = nil
            overThreshold = 0
            underThreshold = 0
            pauseSentence()
            return false
        }
        guard let since = eligibleSinceMs, nowMs >= since else {
            eligibleSinceMs = nowMs
            return false
        }
        return nowMs - since >= Self.settleMs
            && (lastSampleMs.map { nowMs - $0 >= Self.sampleEveryMs } ?? true)
    }

    /// Starts over for another item. The caller takes the old item's summary
    /// with `finish()` first.
    func follows(_ item: AnyObject) -> Bool { attachment === item }

    /// Whether the panel draws the sentence for `item`. `held` is true while
    /// this device does not draw the picture alone, or is changing it.
    func showsSentence(for item: AnyObject?, held: Bool) -> Bool {
        guard let item, !held, follows(item) else { return false }
        return keepsFallingBehind
    }

    mutating func attach(_ item: AnyObject) {
        self = PictureLagMonitor()
        attachment = item
    }

    /// `alone` is false while a second player decodes beside this one: its load
    /// is not this stream's, so the reading is logged and not judged.
    mutating func observe(_ sample: PictureLagSample, nowMs: Int, alone: Bool = true) -> Report? {
        judgeSentence(sample, nowMs: nowMs, alone: alone)
        lastSampleMs = nowMs
        last = sample
        samples += 1
        guard let lag = sample.lagMs else {
            unread += 1
            return nil
        }
        maxLagMs = max(maxLagMs ?? lag, lag)
        // One reading either way is a hiccup. Two in a row change the state.
        let late = lag >= Self.behindMs
        overThreshold = late ? overThreshold + 1 : 0
        underThreshold = late ? 0 : underThreshold + 1
        if isBehind {
            if underThreshold >= 2 {
                isBehind = false
                return spellIsLogged ? report(.caught_up) : nil
            }
            samplesBehind += 1
            guard samplesBehind % Self.repeatEverySamples == 0 else { return nil }
            spellIsLogged = true
            return report(.still_behind)
        }
        guard overThreshold >= 2 else { return nil }
        isBehind = true
        samplesBehind = 0
        spells += 1
        spellIsLogged = spellLoggedMs.map { nowMs - $0 >= Self.betweenSpellsMs } ?? true
        guard spellIsLogged else { return nil }
        spellLoggedMs = nowMs
        return report(.behind)
    }

    private mutating func pauseSentence() {
        lateForSentence = 0
        calmFromMs = nil
    }

    /// Stricter than the log, because a false warning is worse than a missing
    /// one: a reading that cannot be judged breaks the pair.
    private mutating func judgeSentence(_ sample: PictureLagSample, nowMs: Int, alone: Bool) {
        guard alone, let lag = sample.lagMs, let fps = sample.framesPerSecond,
              fps >= Self.sentenceMinFramesPerSecond else {
            pauseSentence()
            return
        }
        lateForSentence = lag >= Self.behindMs ? lateForSentence + 1 : 0
        if lateForSentence >= 2 {
            keepsFallingBehind = true
            calmMs = 0
        } else {
            calmMs += calmFromMs.map { min(max(0, nowMs - $0), Self.maxIntervalMs) } ?? 0
            if calmMs >= Self.clearMs { keepsFallingBehind = false }
        }
        calmFromMs = nowMs
    }

    /// The last line for an item, or nil when too little was read to say anything.
    mutating func finish() -> Report? {
        defer { self = PictureLagMonitor() }
        return samples >= 5 ? report(.summary) : nil
    }

    private func report(_ phase: Phase) -> Report? {
        last.map { Report(phase: phase, last: $0, maxLagMs: maxLagMs, samples: samples, unread: unread, spells: spells) }
    }
}

/// What Playback info says when the picture keeps falling behind (amendment §8).
enum PictureLagSentence {
    /// Overview's line; the topic page and the report end it with a full stop.
    static let sentence = "The picture keeps falling behind during playback"
    static let suggestion = "Try a lower quality."
    /// The most the topic page can say, for a television's paging.
    static let space = PlaybackInfoStatement(text: "\(sentence).", suggestion: suggestion)

    /// Nil when there is nothing to say. The suggestion needs a rung in the
    /// quality menu below the picture playing now.
    static func reading(fallingBehind: Bool, rungs: [Int], pictureHeight: Int) -> PlaybackInfoReading? {
        guard fallingBehind else { return nil }
        let lower = pictureHeight > 0 && rungs.contains { $0 < pictureHeight }
        return PlaybackInfoReading(value: sentence, note: lower ? suggestion : nil, tone: .warn,
                                   symbol: "exclamationmark.triangle.fill")
    }
}

/// The facts that name one stream, taken while it plays. The summary is posted
/// after the next stream may already have replaced them.
struct PictureLagContext {
    let method: String
    let fileId: Int
    let vcodec: String?
    let encoder: String?
    let sessionId: String?
    let attempt: String
}

struct ApplePictureLagLog: Encodable {
    let level = "info"
    let event = "picture_lag"
    let message: String
    let ua = "Apple AVPlayer"
    let method: String
    let fileId: Int
    let vcodec: String?
    let encoder: String?
    let sessionId: String?
    let attempt: String
    let reason: String
    let detail: String
    let ms: Int?

    init(_ report: PictureLagMonitor.Report, context: PictureLagContext) {
        method = context.method
        fileId = context.fileId
        vcodec = context.vcodec
        encoder = context.encoder
        sessionId = context.sessionId
        attempt = context.attempt
        // The server logs every client report as a warning, so a summary of
        // healthy playback must not read like a fault.
        switch report.phase {
        case .behind, .still_behind: message = "Picture behind the playback clock"
        case .caught_up: message = "Picture caught up with the playback clock"
        case .summary: message = "Picture lag summary"
        }
        reason = report.phase.rawValue
        detail = report.detail
        ms = report.maxLagMs.map { max(0, $0) }
    }

    enum CodingKeys: String, CodingKey {
        case level, event, message, ua, method, vcodec, encoder, attempt, reason, detail, ms
        case fileId = "file_id"
        case sessionId = "session_id"
    }
}

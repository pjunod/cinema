import Foundation

/// Why an audio window could not be fetched.
enum DeviceCaptionFetchError: Error, Equatable {
    /// The server has no CPU thread free; ask again.
    case busy(seconds: Int)
    /// Sign-in no longer allows this read.
    case unauthorized
    case failed(status: Int)
}

/// What the session needs from the outside, so tests can stand in for the
/// recognizer and the server.
struct DeviceCaptionBackend {
    var support: (_ language: String) async -> DeviceSpeechSupport
    var install: (_ locale: Locale, _ progress: @escaping @MainActor (Double) -> Void) async throws -> Void
    var fetch: (_ fileId: Int, _ audioIndex: Int, _ window: DeviceCaptionWindow) async throws -> Data
    var transcribe: (_ wav: Data, _ locale: Locale) async throws -> [DeviceWord]
    var pressure: () -> DeviceCaptionPressure = {
        let process = ProcessInfo.processInfo
        return .from(thermal: process.thermalState, lowPower: process.isLowPowerModeEnabled)
    }
    var wait: (_ seconds: Double) async throws -> Void = { try await Task.sleep(for: .seconds($0)) }
    /// Spoken languages the recognizer offers, for a soundtrack that names none.
    var languages: () async -> [String] = {
        DeviceCaptionLanguage.codes(await DeviceSpeechEngine.inventory().supported)
    }

    static func live(api: PlurxAPI) -> DeviceCaptionBackend {
        DeviceCaptionBackend(
            support: { await DeviceSpeechEngine.support(language: $0) },
            install: { try await DeviceSpeechEngine.install($0, progress: $1) },
            fetch: { try await api.audioWindow(fileId: $0, audioIndex: $1, window: $2) },
            transcribe: { try await DeviceSpeechEngine.transcribe(wav: $0, locale: $1) })
    }
}

/// The last measured speed, for Settings → Developer. In memory only.
@MainActor
enum DeviceCaptionStats {
    /// Audio seconds transcribed per second of work; above 1 keeps up.
    static var lastRealtimeFactor: Double?

    static func record(audioMs: Int, elapsed: TimeInterval) {
        guard audioMs > 0, elapsed > 0 else { return }
        lastRealtimeFactor = Double(audioMs) / 1000 / elapsed
    }
}

/// Captions for one playback, recognized on this device from audio windows
/// fetched ahead of the playhead. It never touches the player, the playback
/// session or the server's caption work, and its cues stay in memory here.
@MainActor
final class DeviceCaptionSession: ObservableObject {
    struct Sample: Equatable {
        /// Where the viewer is: the destination while a seek is outstanding,
        /// the player's clock otherwise (`positionForPlaybackIntent`).
        var position: Int
        var base: Int
        var rate: Double
        /// The audio offset the playing delivery applies (positive = later).
        var audioOffsetMs: Int
    }

    struct Source {
        var fileId: Int
        var audioIndex: Int
        var language: String?
        var durationMs: () -> Int
        var sample: () -> Sample
        var current: () -> Bool
        var backend: DeviceCaptionBackend
    }

    @Published private(set) var selected = false
    @Published private(set) var window: CaptionRenderWindow?
    /// Why captions are not on screen right now, or nil while they are.
    @Published private(set) var notice: String?
    /// What this device can do for the playing soundtrack; nil until known or
    /// when the soundtrack names no language.
    @Published private(set) var support: DeviceSpeechSupport?
    /// The menu is asking which language the soundtrack speaks.
    @Published var choosingLanguage = false
    /// What that question offers.
    @Published private(set) var languages: [String] = []

    private(set) var source: Source?
    private(set) var schedule = DeviceCaptionSchedule()
    private(set) var inFlight: DeviceCaptionWindow?
    private var cues: [CaptionCue] = []
    private var chosenLanguage: String?
    /// Only the viewer's own choice may start a language model download.
    private var mayDownload = false
    private var loop: Task<Void, Never>?
    private var probe: Task<Void, Never>?
    private var generation = 0
    private var revision = 0

    var language: String? { chosenLanguage ?? source?.language }

    func configure(_ next: Source) {
        if let source, source.fileId == next.fileId, source.audioIndex == next.audioIndex {
            self.source = next
            mediaChanged()
            return
        }
        let wasSelected = selected && source?.fileId == next.fileId
        retire()
        source = next
        probe = Task { [weak self] in
            // With no language tag only a device-wide refusal is worth showing.
            let value = await next.backend.support(next.language ?? "en")
            guard !Task.isCancelled, let self, self.source?.audioIndex == next.audioIndex else { return }
            if next.language != nil { self.support = value }
            else if case .unavailable = value { self.support = value }
            guard next.language == nil else { return }
            let languages = await next.backend.languages()
            guard !Task.isCancelled, self.source?.audioIndex == next.audioIndex else { return }
            self.languages = languages
        }
        // A soundtrack change keeps captions on when the new one says what it
        // speaks; otherwise the viewer has to choose again.
        guard wasSelected else { return }
        if next.language != nil {
            select(mayDownload: false)
        } else {
            notice = "This soundtrack names no language. Choose Caption on this device again."
        }
    }

    /// The viewer's own choice to caption here. `language` is what they chose
    /// when the soundtrack names none.
    func start(language: String? = nil) {
        guard source != nil else { return }
        if let language { chosenLanguage = language }
        guard self.language != nil else {
            // Cleared first so that asking again is said again.
            notice = nil
            notice = "Choose the spoken language."
            return
        }
        select(mayDownload: true)
    }

    private func select(mayDownload: Bool) {
        self.mayDownload = mayDownload
        selected = true
        restart()
    }

    /// Captions cannot continue: stop showing them as selected and say why.
    private func stop(_ reason: String) {
        deselect()
        notice = reason
    }

    func deselect() {
        generation += 1
        loop?.cancel(); loop = nil
        selected = false; window = nil; notice = nil
        cues = []; schedule = DeviceCaptionSchedule(); inFlight = nil
    }

    func retire() {
        deselect()
        probe?.cancel(); probe = nil
        source = nil; support = nil; chosenLanguage = nil; choosingLanguage = false
        languages = []; mayDownload = false
    }

    /// Item attachments, rate and pause changes republish; a viewer seek also
    /// drops work that no longer reaches the destination.
    func mediaChanged(seek: Bool = false, positionMs: Int? = nil) {
        guard selected, let source else { return }
        if seek {
            let destination = positionMs ?? source.sample().position
            if schedule.seek(to: destination, inFlight: inFlight) {
                cues = []
                restart()
            }
        }
        publish()
    }

    private func restart() {
        generation += 1
        loop?.cancel()
        inFlight = nil
        let captured = generation
        loop = Task { [weak self] in await self?.run(captured) }
    }

    private func current(_ captured: Int) -> Bool {
        captured == generation && !Task.isCancelled && source?.current() == true
    }

    private func run(_ captured: Int) async {
        guard let source, let language else { return }
        notice = "Preparing captions on this device"
        var value = await source.backend.support(language)
        guard current(captured) else { return }
        support = value
        if case .downloadable(let locale) = value {
            guard mayDownload else {
                stop("This soundtrack's language needs a model download. Choose Caption on this device to start it.")
                return
            }
            notice = "Downloading the language model"
            do {
                try await source.backend.install(locale) { [weak self] fraction in
                    guard let self, self.generation == captured else { return }
                    self.notice = "Downloading the language model (\(Int(fraction * 100))%)"
                }
            } catch {
                guard current(captured) else { return }
                stop("The language model could not be downloaded: \(error.localizedDescription)")
                return
            }
            guard current(captured) else { return }
            value = .installed(locale)
            support = value
            notice = "Preparing captions on this device"
        }
        guard case .installed(let locale) = value else {
            if case .unavailable(let reason) = value { stop(reason) }
            return
        }
        var failures = 0
        while current(captured) {
            let sample = source.sample()
            let position = sample.position
            let pressure = source.backend.pressure()
            let horizon = DeviceCaptionSchedule.horizonMs(rate: sample.rate, pressure: pressure)
            guard let next = schedule.next(positionMs: position, durationMs: source.durationMs(),
                                           horizonMs: horizon) else {
                if pressure == .paused { notice = "Captions paused while this device cools." }
                publish()
                do { try await source.backend.wait(1) } catch { return }
                continue
            }
            inFlight = next
            if schedule.covered.map({ !$0.contains(position) }) ?? false {
                notice = "Catching up on this device"
            }
            do {
                let audio = try await source.backend.fetch(source.fileId, source.audioIndex, next)
                guard current(captured) else { return }
                let began = ProcessInfo.processInfo.systemUptime
                let words = try await source.backend.transcribe(audio, locale)
                guard current(captured) else { return }
                DeviceCaptionStats.record(audioMs: next.durationMs,
                                          elapsed: ProcessInfo.processInfo.systemUptime - began)
                let seam = schedule.completed(next)
                cues = DeviceCaptionSchedule.merge(cues, DeviceCaptionCues.cues(words: words, window: next), seamMs: seam)
                let floor = schedule.prune(positionMs: source.sample().position)
                cues.removeAll { $0.endMs < floor }
                inFlight = nil
                failures = 0
                notice = nil
                publish()
            } catch {
                guard current(captured) else { return }
                inFlight = nil
                switch error {
                case DeviceCaptionFetchError.busy(let seconds):
                    notice = "The server is busy. Captions will continue shortly."
                    do { try await source.backend.wait(Double(max(1, min(60, seconds)))) } catch { return }
                case DeviceCaptionFetchError.unauthorized:
                    retire()
                    return
                default:
                    failures += 1
                    // The playback create ladder: three retries, then say so.
                    guard failures <= PlaybackCreateRetry.backoffMs.count else {
                        stop("Captions on this device stopped: \(error.localizedDescription)")
                        return
                    }
                    let delayMs = PlaybackCreateRetry.backoffMs[failures - 1]
                    do { try await source.backend.wait(Double(delayMs) / 1000) } catch { return }
                }
            }
        }
    }

    private func publish() {
        guard selected, let source else { window = nil; return }
        let sample = source.sample()
        // Cue times are on the source's audio clock; the delivery's audio
        // offset moves what is heard, so it moves the captions with it.
        if window?.baseMs != sample.base || window?.offsetMs != sample.audioOffsetMs || window?.cues != cues {
            revision += 1
            window = CaptionRenderWindow(revision: revision, baseMs: sample.base,
                                         offsetMs: sample.audioOffsetMs, cues: cues)
        }
    }
}

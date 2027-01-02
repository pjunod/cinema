import AVKit
import Foundation
import SwiftUI

extension Notification.Name {
    static let makeLibraryChannelFromItem = Notification.Name("plurx.makeLibraryChannelFromItem")
}

struct LibraryChannelCreationSeed: Equatable {
    let itemId: Int
    let kind: String
    let title: String
}

extension LibraryChannelCreationSeed {
    init?(_ note: Notification) {
        guard let itemId = note.userInfo?["itemId"] as? Int, itemId > 0,
              let kind = note.userInfo?["kind"] as? String,
              let title = note.userInfo?["title"] as? String else { return nil }
        self.init(itemId: itemId, kind: kind, title: title)
    }
}

// MARK: - Wire contract

enum LibraryChannelVisibility: String, Codable, CaseIterable, Identifiable {
    case personal
    case shared

    var id: String { rawValue }
    var label: String { self == .shared ? "Shared" : "Personal" }
}

enum LibraryChannelOrdering: String, Codable, CaseIterable, Identifiable {
    case balancedShuffle = "balanced_shuffle"
    case releaseOrder = "release_order"

    var id: String { rawValue }
    var label: String { self == .balancedShuffle ? "Balanced shuffle" : "Release order" }
}

struct LibraryChannelRecipe: Codable, Equatable {
    var version = 1
    var subject: String?
    var libraryIds: [Int] = []
    var kinds: [String] = ["movie", "episode"]
    var genresAny: [String] = []
    var tagsAny: [String] = []
    var keywordsAny: [String] = []
    var yearMin: Int?
    var yearMax: Int?
    var includeItemIds: [Int] = []
    var includeShowIds: [Int] = []
    var excludeItemIds: [Int] = []
    var excludeShowIds: [Int] = []
    var ordering: LibraryChannelOrdering = .balancedShuffle
    var includeSpecials = false
    var autoRefresh = true
    var matchAllInScope = false
    enum CodingKeys: String, CodingKey { case version, subject, libraryIds, kinds, genresAny, tagsAny, keywordsAny, yearMin, yearMax, includeItemIds, includeShowIds, excludeItemIds, excludeShowIds, ordering, includeSpecials, autoRefresh, matchAllInScope }
    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(version, forKey: .version)
        try c.encode(subject, forKey: .subject)
        try c.encode(libraryIds, forKey: .libraryIds)
        try c.encode(kinds, forKey: .kinds)
        try c.encode(genresAny, forKey: .genresAny)
        try c.encode(tagsAny, forKey: .tagsAny)
        try c.encode(keywordsAny, forKey: .keywordsAny)
        try c.encode(yearMin, forKey: .yearMin)
        try c.encode(yearMax, forKey: .yearMax)
        try c.encode(includeItemIds, forKey: .includeItemIds)
        try c.encode(includeShowIds, forKey: .includeShowIds)
        try c.encode(excludeItemIds, forKey: .excludeItemIds)
        try c.encode(excludeShowIds, forKey: .excludeShowIds)
        try c.encode(ordering, forKey: .ordering)
        try c.encode(includeSpecials, forKey: .includeSpecials)
        try c.encode(autoRefresh, forKey: .autoRefresh)
        try c.encode(matchAllInScope, forKey: .matchAllInScope)
    }

}

struct LibraryChannelOccurrence: Codable, Equatable {
    let cycle: Int64
    let ordinal: UInt32
}

struct LibraryChannelProgramme: Codable, Identifiable, Equatable {
    let source: String
    let channelId: String
    let generationId: String
    let cycle: Int64
    let ordinal: UInt32
    let startsAtMs: Int64
    let endsAtMs: Int64
    let itemId: Int
    let fileId: Int
    let title: String

    var id: String { "\(channelId):\(generationId):\(cycle):\(ordinal)" }

    /// The schedule is half-open: the exact end belongs to the next programme.
    func isOnNow(atMs now: Int64) -> Bool { startsAtMs <= now && now < endsAtMs }
}

struct LibraryChannel: Codable, Identifiable, Equatable {
    let id: String
    let ownerUserId: Int
    var name: String
    var description: String
    var visibility: LibraryChannelVisibility
    var enabled: Bool
    var revision: Int64
    var recipe: LibraryChannelRecipe
    var seed: [UInt8]
    var activeGenerationId: String?
    var activeEpochMs: Int64?
    var pendingGenerationId: String?
    var pendingEpochMs: Int64?
    var favourite: Bool
    var createdAtMs: Int64
    var updatedAtMs: Int64
    var source: String?
    var canEdit: Bool?
    var canDelete: Bool?
    var canShare: Bool?
    var now: LibraryChannelProgramme?
    var next: LibraryChannelProgramme?
    var matching: SubjectMatchingSummary?
    /// How the schedule's build went, in a list answer.
    var buildState: String? = nil
}

struct LibraryChannelDefinition: Codable, Equatable {
    let requestId: String
    let name: String
    let description: String
    let visibility: LibraryChannelVisibility
    let enabled: Bool
    let recipe: LibraryChannelRecipe
    let previewSeed: String?
}

extension LibraryChannelDefinition {
    func sameAuthoredIntent(as other: Self) -> Bool {
        name == other.name && description == other.description && visibility == other.visibility && enabled == other.enabled && recipe == other.recipe
    }
}

struct LibraryChannelUpdateRequest: Codable {
    let expectedRevision: Int64
    let requestId: String
    let name: String
    let description: String
    let visibility: LibraryChannelVisibility
    let enabled: Bool
    let recipe: LibraryChannelRecipe
    let previewSeed: String?
}

struct LibraryChannelMutation: Codable {
    let channel: LibraryChannel
    let buildState: String
}

struct LibraryChannelPreviewRequest: Codable {
    let recipe: LibraryChannelRecipe
    let limit: Int
    let previewSeed: String?
}

struct LibraryChannelPreview: Codable {
    struct Match: Codable, Identifiable {
        let candidate: Candidate
        let reasons: [String]
        var id: Int { candidate.itemId }
    }

    struct Candidate: Codable {
        let itemId: Int
        let fileId: Int
        let title: String
        let durationMs: Int64
    }

    struct Entry: Codable, Identifiable {
        let ordinal: UInt32
        let itemId: Int
        let fileId: Int
        let durationMs: Int64
        var id: UInt32 { ordinal }
    }

    let eligibleCount: Int
    let uniqueDurationMs: Int64
    let repeatDescription: String
    let contentDigest: String
    let matches: [Match]
    let firstTen: [Entry]
    let previewSeed: String
    let excludedCount: Int
}

struct SubjectPreviewRequest: Codable {
    let recipe: LibraryChannelRecipe
    let requestId: String
    let previewSeed: String?
}
struct SubjectMatchingSummary: Codable, Equatable {
    let jobId: String
    let state: String
}

struct SubjectPreview: Codable {
    struct Row: Codable, Identifiable {
        let itemId: String
        let title: String
        let verdict: String
        let reason: String
        var id: String { itemId }
    }
    let jobId: String
    let state: String
    let total: Int
    let processed: Int
    let matched: Int
    let uncertain: Int
    let complete: Bool
    let error: String?
    let rows: [Row]
    let nextCursor: String?
    let previewSeed: String
}

struct LibraryChannelFavouriteRequest: Codable { let favourite: Bool }

struct LibraryChannelRebuildRequest: Codable {
    let expectedRevision: Int64
    let requestId: String
    let activation: String
    let reshuffle: Bool
}

struct LibraryChannelBuild: Codable {
    let matching: SubjectMatchingSummary?
    let state: String
    let activeGenerationId: String?
    let pendingGenerationId: String?
    let pendingActivationMs: Int64?
}

struct LibraryChannelCapabilities: Codable, Equatable {
    let joinSchedule: Bool
    let watchFromStart: Bool
    let seekWhileFollowing: Bool
    let record: Bool
}

struct LibraryChannelResolved: Codable, Equatable {
    let source: String
    let channelId: String
    let definitionRevision: Int64
    let generationId: String
    let occurrence: LibraryChannelOccurrence
    let serverNowMs: Int64
    let startsAtMs: Int64
    let endsAtMs: Int64
    let itemId: Int
    let fileId: Int
    let positionMs: Int64
    let capabilities: LibraryChannelCapabilities
}

struct LibraryChannelSessionRequest: Codable {
    let generationId: String
    let occurrence: LibraryChannelOccurrence
    let tuneSequence: UInt64
    let playback: CreateSessionRequest
}

struct LibraryChannelPlaybackPurpose: Codable {
    let channelId: String
    let generationId: String
    let cycle: Int64
    let ordinal: UInt32
    let tuneSequence: UInt64
    let startsAtMs: Int64
    let endsAtMs: Int64
}

struct LibraryChannelSession: Codable {
    let playback: HlsStart
    let libraryChannel: LibraryChannelPlaybackPurpose
}

struct DeveloperReadiness: Codable {
    struct Item: Codable, Identifiable {
        let id: String
        let title: String
        let enabled: Bool?
        let setting: String?
        let requirements: [Requirement]
    }

    struct Requirement: Codable, Identifiable {
        let id: String
        let title: String
        let status: String
        let evidence: String
    }

    let items: [Item]
}

// MARK: - Following player

/// What has gone wrong or moved, apart from the words in the controller's
/// `message`. The other layouts print the message; Encore says its own.
enum LibraryChannelProblem: Equatable {
    /// `reason` is nil where the server's code gives a viewer nothing to add.
    case joinFailed(LibraryChannel, reason: String?)
    case favouriteNotSaved, endedEarly, movedOnWhilePaused
}

@MainActor
final class LibraryChannelPlayerController: ObservableObject {
    static let shared = LibraryChannelPlayerController()

    static func testingAttached(to channel: LibraryChannel) -> LibraryChannelPlayerController {
        let controller = LibraryChannelPlayerController()
        controller.watching = channel
        return controller
    }

    @Published private(set) var problem: LibraryChannelProblem?

    #if DEBUG
    func testingProblem(_ problem: LibraryChannelProblem) { self.problem = problem }

    /// Stands a screen test on a playing channel without a server's session.
    /// No playback path runs; `stop()` clears it.
    func testingWatch(_ channel: LibraryChannel, resolved: LibraryChannelResolved, title: String) {
        watching = channel
        self.resolved = resolved
        self.title = title
        message = "Following live · seeking and watch history are off"
    }
    #endif

    @Published private(set) var channels: [LibraryChannel] = []
    @Published private(set) var programmes: [LibraryChannelProgramme] = []
    @Published private(set) var watching: LibraryChannel? {
        // The tuned session's lease and control calls name one origin.
        didSet { originHold = watching == nil ? nil : (originHold ?? Session.shared.holdOrigin()) }
    }
    private var originHold: Session.OriginHold?
    @Published private(set) var resolved: LibraryChannelResolved?
    @Published private(set) var title: String?
    @Published private(set) var message = "Choose a channel to join its schedule."
    @Published private(set) var busy = false
    @Published private(set) var paused = false {
        didSet { pausedSinceTune = paused }
    }
    /// Whether a pause came after the join now under way was asked for. That
    /// one waits for the new picture; an earlier one ends with it.
    private var pausedSinceTune = false
    @Published private(set) var systemPaused = false
    @Published private(set) var playbackError: String?

    let player = AVPlayer()
    private var api: PlurxAPI?
    private weak var model: AppModel?
    private var profileOrigin: String?
    private var tuneSequence: UInt64 = 0
    private var playbackId = UUID().uuidString
    private var sessionId: String?
    private var boundary: Task<Void, Never>?
    private var clockRefresh: Task<Void, Never>?
    private var serverBaseMs: Int64 = 0
    private var monotonicBaseMs: Int64 = 0
    private var itemObserver: AVPlayerItemObserver?
    private var itemEventTask: Task<Void, Never>?
    private let remoteCommands = LiveRemoteCommands()
    private let displayWake = PlaybackDisplayWake()
    private let audioSessionObserver = PlaybackAudioSessionObserver()
    private var progressObserver: Any?
    private let playbackControl = PlaybackControlSession()
    private var mediaOriginMs: Int64 = 0
    private var mediaDurationMs: Int = 0

    deinit {
        if let progressObserver { player.removeTimeObserver(progressObserver) }
    }

    func load(model: AppModel) async {
        self.model = model
        if profileOrigin != model.origin || api == nil {
            await stop()
            profileOrigin = model.origin
            playbackId = UUID().uuidString
        }
        api = model.requireAPI()
        await refresh()
    }

    func refresh() async {
        guard let api else { return }
        do {
            let loaded = try await api.libraryChannels()
            channels = loaded.sorted {
                if $0.favourite != $1.favourite { return $0.favourite }
                return $0.name.localizedStandardCompare($1.name) == .orderedAscending
            }
            let ids = channels.map(\.id)
            if !ids.isEmpty {
                let now = Int64(Date().timeIntervalSince1970 * 1_000)
                programmes = try await api.libraryChannelGuide(ids: ids, from: now, to: now + 4 * 60 * 60 * 1_000)
            } else {
                programmes = []
            }
            message = channels.isEmpty
                ? "No Library channels yet. An administrator can make the first one."
                : "\(channels.count) scheduled channels · guide times come from the server"
        } catch is CancellationError {
        } catch {
            message = error.localizedDescription
        }
    }

    func tune(_ channel: LibraryChannel) async {
        guard channel.enabled, let api, let model else { return }
        tuneSequence &+= 1
        let expected = tuneSequence
        pausedSinceTune = false
        let heldBefore = systemPaused
        busy = true
        playbackError = nil
        problem = nil
        message = "Joining \(channel.name)…"
        do {
            let resolveStarted = monotonicMs()
            let occurrence = try await api.resolveLibraryChannel(channel.id)
            recordServerClock(occurrence.serverNowMs, requestStartedMs: resolveStarted)
            guard expected == tuneSequence else { return }
            let plan = try await model.playbackDecision(fileId: occurrence.fileId)
            guard expected == tuneSequence, !Task.isCancelled else { return }
            let request = Self.playbackRequest(
                decision: plan.decision,
                caps: plan.caps,
                playbackId: playbackId,
                positionMs: occurrence.positionMs
            )
            let started = try await api.createLibraryChannelSession(
                channelId: channel.id,
                resolved: occurrence,
                tuneSequence: expected,
                playback: request
            )
            guard expected == tuneSequence,
                  started.libraryChannel.tuneSequence == expected
            else {
                await model.endHlsSession(started.playback.sessionId)
                return
            }
            let oldSession = sessionId
            sessionId = started.playback.sessionId
            if let oldSession { await model.endHlsSession(oldSession) }
            // Stopped or tuned again meanwhile, and that has the new session to end.
            guard expected == tuneSequence else { return }
            resolved = occurrence
            watching = channel
            title = programmes.first(where: {
                $0.channelId == channel.id && $0.generationId == occurrence.generationId
                    && $0.cycle == occurrence.occurrence.cycle && $0.ordinal == occurrence.occurrence.ordinal
            })?.title ?? channel.name
            paused = pausedSinceTune
            guard let playlistURL = Session.shared.url(started.playback.playlistUrl) else {
                throw APIError.badURL
            }
            let item = ServerTrust.playerItem(url: playlistURL)
            item.preferredForwardBufferDuration = 60
            #if os(iOS)
            try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
            try? AVAudioSession.sharedInstance().setActive(true)
            #endif
            startAudioSessionObservation()
            player.replaceCurrentItem(with: item)
            observeItem(item, channel: channel, sequence: expected)
            observeProgress(item, sequence: expected)
            // A call that came during the join has the sound until it ends.
            let held = systemPaused && !heldBefore
            if !paused, !held { player.play() }
            displayWake.track(player, hasVideo: true)
            remoteCommands.start(
                title: title ?? channel.name,
                playing: !paused && !held,
                play: { [weak self] in
                    guard let self else { return }
                    Task { await self.setPaused(false) }
                },
                pause: { [weak self] in
                    guard let self else { return }
                    Task { await self.setPaused(true) }
                },
                toggle: { [weak self] in
                    guard let self else { return }
                    Task { await self.togglePause() }
                }
            )
            mediaOriginMs = Int64(started.playback.mediaOriginMs ?? Int(occurrence.positionMs))
            mediaDurationMs = started.playback.durationMs ?? 0
            if let bootstrap = started.playback.control, bootstrap.isValid {
                playbackControl.begin(
                    bootstrap: bootstrap,
                    transport: PlaybackControlTransport(
                        origin: model.origin,
                        authorize: { request in Session.shared.authorize(&request) }
                    ),
                    observe: { [weak self] in self?.controlObservation() }
                )
            } else {
                playbackControl.end()
            }
            message = held ? "Paused — audio interrupted" : paused ? Self.pausedMessage : "Following live · seeking and watch history are off"
            scheduleBoundary(channel: channel, occurrence: occurrence, sequence: expected)
            scheduleClockRefresh(channel: channel, sequence: expected)
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                guard let self, self.tuneSequence == expected else { return }
                let origin = Int64(started.playback.mediaOriginMs ?? Int(occurrence.positionMs))
                let scheduled = max(0, self.serverNowMs() - occurrence.startsAtMs)
                let currentSeconds = self.player.currentTime().seconds
                guard self.player.currentItem === item, item.status == .readyToPlay,
                      currentSeconds.isFinite else { return }
                let playerPosition = origin + Int64(currentSeconds * 1_000)
                if scheduled - playerPosition > 2_000 {
                    await self.player.seek(to: CMTime(seconds: Double(max(0, scheduled - origin)) / 1_000, preferredTimescale: 1_000))
                }
            }
        } catch is CancellationError {
        } catch {
            if expected == tuneSequence {
                message = error.localizedDescription
                problem = .joinFailed(channel, reason: EncoreChannelText.failureReason(error))
            }
        }
        if expected == tuneSequence { busy = false }
    }

    /// Channels retain their scheduled-session endpoint, but execute the same
    /// per-file decision and capability snapshot as ordinary library playback.
    nonisolated static func playbackRequest(
        decision: Decision, caps: DeviceCaps, playbackId: String, positionMs: Int64
    ) -> CreateSessionRequest {
        let mode = PlayerController.playbackMode(decision)
        let copy = mode == "direct" || mode == "remux"
        let audio = decision.delivery?.audio ?? decision.selection?.audioIndex
            ?? decision.audio?.first(where: { $0.default })?.index
        return CreateSessionRequest(
            playbackId: playbackId,
            start: Double(positionMs) / 1_000,
            audio: audio,
            nativeSubtitles: true,
            copy: copy ? true : nil,
            aac: copy ? PlayerController.needsAAC(audioIndex: audio, decision: decision) : nil,
            preserveDolbyVision: copy ? PlayerController.shouldPreserveDolbyVision(decision) : nil,
            hdr10: PlayerController.sessionHDR10Request(
                copy: copy, deliveredRange: decision.deliveredDynamicRange, forcesSDR: false
            ),
            caps: caps
        )
    }

    private static let pausedMessage = "Paused. Resume rejoins server-now if the programme changes."

    func togglePause() async {
        await setPaused(!(paused || systemPaused))
    }

    /// The viewer's transport press. iOS does not promise an `.ended` for
    /// every `.began`, so under a system hold the press itself ends it, and
    /// takes the audio session back when it is a Play.
    func setPaused(_ pause: Bool) async {
        guard let channel = watching else { return }
        pausedSinceTune = pause
        let held = systemPaused
        if held { systemPaused = false }
        guard pause != paused || held else { return }
        if !pause {
            #if os(iOS)
            if held { try? AVAudioSession.sharedInstance().setActive(true) }
            #endif
            if let resolved,
               serverNowMs() >= resolved.endsAtMs {
                // Another channel being joined is not given up for this one.
                if !busy { await tune(channel) }
            } else {
                paused = false
                player.play()
                problem = nil
                message = "Following live · seeking and watch history are off"
            }
        } else {
            paused = true
            player.pause()
            message = Self.pausedMessage
        }
        playbackControl.playerChanged()
        remoteCommands.update(title: title ?? channel.name, playing: !paused && !systemPaused)
    }

    func stop() async {
        remoteCommands.stop()
        tuneSequence &+= 1
        boundary?.cancel()
        boundary = nil
        clockRefresh?.cancel()
        clockRefresh = nil
        itemObserver?.cancel()
        itemObserver = nil
        itemEventTask?.cancel()
        itemEventTask = nil
        if let progressObserver { player.removeTimeObserver(progressObserver) }
        progressObserver = nil
        playbackError = nil
        problem = nil
        audioSessionObserver.stop()
        systemPaused = false
        player.pause()
        playbackControl.end()
        player.replaceCurrentItem(with: nil)
        let ended = sessionId
        sessionId = nil
        watching = nil
        resolved = nil
        title = nil
        paused = false
        busy = false
        mediaOriginMs = 0
        mediaDurationMs = 0
        #if os(iOS)
        try? AVAudioSession.sharedInstance().setActive(
            false,
            options: .notifyOthersOnDeactivation
        )
        #endif
        // Last, with nothing written after it: a join asked for while the
        // server answers has the player to itself.
        if let ended, let model { await model.endHlsSession(ended) }
    }

    private func startAudioSessionObservation() {
        audioSessionObserver.start(
            wantsPlayback: { [weak self] in self?.paused == false && self?.watching != nil },
            receive: { [weak self] event in self?.handleAudioSessionEvent(event) }
        )
    }

    func handleAudioSessionEvent(_ event: PlaybackAudioSessionObserver.Event) {
        switch event {
        case .interruption(.suspend):
            systemPaused = true
            player.pause()
            message = "Paused — audio interrupted"
        case .interruption(.resume):
            systemPaused = false
            if !paused, watching != nil {
                player.play()
                message = "Following live · seeking and watch history are off"
            }
        case .interruption(.stay):
            let wasSystemPaused = systemPaused
            systemPaused = false
            if wasSystemPaused && watching != nil {
                paused = true
                player.pause()
                message = "Paused — press Play to resume"
                playbackControl.playerChanged()
            }
        case .routeChange(let revokesIntent):
            guard revokesIntent else { return }
            systemPaused = false
            paused = true
            player.pause()
            message = "Paused — audio route disconnected"
            playbackControl.playerChanged()
        case .interruption(.ignore):
            break
        }
    }

    func setFavourite(_ channel: LibraryChannel) async {
        guard let api else { return }
        do {
            try await api.setLibraryChannelFavourite(channel.id, favourite: !channel.favourite)
            if problem == .favouriteNotSaved { problem = nil }
            await refresh()
        } catch {
            message = error.localizedDescription
            problem = .favouriteNotSaved
        }
    }

    private func scheduleBoundary(channel: LibraryChannel, occurrence: LibraryChannelResolved, sequence: UInt64) {
        boundary?.cancel()
        let delayMs = max(0, occurrence.endsAtMs - serverNowMs())
        boundary = Task { @MainActor [weak self] in
            do { try await Task.sleep(nanoseconds: UInt64(delayMs) * 1_000_000) } catch { return }
            guard let self, self.tuneSequence == sequence else { return }
            if self.paused {
                self.message = "The programme changed while paused. Resume to rejoin live."
                self.problem = .movedOnWhilePaused
            } else {
                await self.tune(channel)
            }
        }
    }

    private func monotonicMs() -> Int64 {
        Int64(ProcessInfo.processInfo.systemUptime * 1_000)
    }

    private func recordServerClock(_ serverNowMs: Int64, requestStartedMs: Int64) {
        let received = monotonicMs()
        serverBaseMs = serverNowMs + max(0, received - requestStartedMs) / 2
        monotonicBaseMs = received
    }

    private func serverNowMs() -> Int64 {
        guard serverBaseMs != 0 else { return Int64(Date().timeIntervalSince1970 * 1_000) }
        return serverBaseMs + max(0, monotonicMs() - monotonicBaseMs)
    }

    private func scheduleClockRefresh(channel: LibraryChannel, sequence: UInt64) {
        clockRefresh?.cancel()
        guard let api else { return }
        clockRefresh = Task { @MainActor [weak self] in
            while let self, self.tuneSequence == sequence {
                do { try await Task.sleep(nanoseconds: 30_000_000_000) } catch { return }
                guard self.tuneSequence == sequence, !self.paused else { continue }
                let started = self.monotonicMs()
                guard let fresh = try? await api.resolveLibraryChannel(channel.id) else { continue }
                // Paused during the read: what is on next waits for Resume.
                guard self.tuneSequence == sequence, !self.paused else { continue }
                self.recordServerClock(fresh.serverNowMs, requestStartedMs: started)
                if self.resolved?.generationId != fresh.generationId || self.resolved?.occurrence != fresh.occurrence {
                    await self.tune(channel)
                    return
                }
                self.resolved = fresh
                self.scheduleBoundary(channel: channel, occurrence: fresh, sequence: sequence)
            }
        }
    }

    private func observeItem(_ item: AVPlayerItem, channel: LibraryChannel, sequence: UInt64) {
        itemObserver?.cancel()
        itemEventTask?.cancel()
        let observer = AVPlayerItemObserver(item: item, player: player)
        itemObserver = observer
        itemEventTask = Task { @MainActor [weak self, weak observer] in
            guard let observer else { return }
            for await event in observer.events {
                guard let self, self.tuneSequence == sequence,
                      self.itemObserver === observer, self.player.currentItem === item
                else { return }
                switch event {
                case .playedToEnd:
                    guard !self.paused else { continue }
                    self.playbackControl.playerChanged()
                    if let resolved = self.resolved, resolved.endsAtMs > self.serverNowMs() {
                        self.message = "This programme ended early. Waiting for its scheduled boundary."
                        self.problem = .endedEarly
                    } else {
                        await self.tune(channel)
                    }
                case .status(.failed):
                    self.handleItemFailure(item, sequence: sequence)
                case .failedToPlayToEnd(let error):
                    self.handleItemFailure(item, sequence: sequence, notificationError: error)
                case .timeControl(.playing, _) where self.systemPaused:
                    // AVKit's own Play button reaches the player directly. Film
                    // playing is the hold over even when iOS never says so;
                    // left set, the reporter would keep the producer on Hold.
                    self.systemPaused = false
                    self.paused = false
                    self.problem = nil
                    self.message = "Following live · seeking and watch history are off"
                    self.playbackControl.playerChanged()
                case .playbackStalled, .newErrorLogEntry, .timeControl,
                     .interruption, .routeLost, .status:
                    break
                }
            }
        }
    }

    private func observeProgress(_ item: AVPlayerItem, sequence: UInt64) {
        if let progressObserver { player.removeTimeObserver(progressObserver) }
        let capture = makeProgressObservation(item, sequence: sequence) { [weak self] in
            self?.playbackControl.playerChanged()
        }
        progressObserver = player.addPeriodicTimeObserver(
            forInterval: CMTime(seconds: 1, preferredTimescale: 2), queue: .main
        ) { _ in
            MainActor.assumeIsolated { capture() }
        }
    }

    /// The reporter reads an immutable snapshot; playback must keep publishing
    /// progress or the server keeps budgeting production from the join point.
    func makeProgressObservation(
        _ item: AVPlayerItem, sequence: UInt64, notify: @escaping @MainActor () -> Void
    ) -> @MainActor @Sendable () -> Void {
        { [weak self] in
            guard let self, self.tuneSequence == sequence, self.player.currentItem === item else { return }
            notify()
        }
    }

    func handleItemFailure(_ item: AVPlayerItem, sequence: UInt64, notificationError: NSError? = nil) {
        guard sequence == tuneSequence, player.currentItem === item else { return }
        let itemError = item.error as NSError?
        let error = notificationError ?? itemError
        let rawURI = (error?.userInfo[NSURLErrorFailingURLStringErrorKey] as? String)
            ?? (item.asset as? AVURLAsset)?.url.absoluteString
        let failedURI = rawURI.flatMap { URL(string: $0) }.map {
            (PlayerTrustProxy.shared.originalURL(for: $0) ?? $0).absoluteString
        } ?? rawURI
        let detail = PlayerItemFailure.classify(
            fatal: notificationError,
            item: itemError,
            log: item.errorLog()?.events.map { event in
                let uri = event.uri.flatMap { URL(string: $0) }.map {
                    (PlayerTrustProxy.shared.originalURL(for: $0) ?? $0).absoluteString
                } ?? event.uri
                return PlayerItemFailure.LogEntry(uri: uri, domain: event.errorDomain,
                                                  status: event.errorStatusCode, comment: event.errorComment)
            } ?? [],
            failedURI: failedURI
        )
        if playbackError == nil || detail != nil {
            playbackError = Self.playbackFailureDescription(
                detail?.error, eventDomain: detail?.eventDomain, eventStatus: detail?.eventStatus
            )
        }
        busy = false
        boundary?.cancel()
        clockRefresh?.cancel()
        playbackControl.playerChanged()
    }

    nonisolated static func playbackFailureDescription(
        _ error: Error?, eventDomain: String? = nil, eventStatus: Int? = nil
    ) -> String {
        guard let error = error as NSError? else {
            if let eventDomain, let eventStatus {
                return "The channel stream could not be played. (\(eventDomain) \(eventStatus))"
            }
            return "The channel stream could not be played. Try Watch live again."
        }
        // Keep capability URLs and userInfo out of the UI while retaining the
        // useful decoder/transport codes hidden by Apple's generic message.
        var codes = "\(error.domain) \(error.code)"
        if let underlying = error.userInfo[NSUnderlyingErrorKey] as? NSError {
            codes += "; \(underlying.domain) \(underlying.code)"
        }
        return "\(error.localizedDescription) (\(codes))"
    }

    func controlObservation() -> PlayerControlObservation? {
        guard let item = player.currentItem else { return nil }
        let local = player.currentTime().seconds
        let position = mediaOriginMs + Int64((local.isFinite ? max(0, local) : 0) * 1_000)
        return PlayerControlObservation(
            positionMs: Int(min(Int64(Int.max), max(0, position))),
            durationMs: mediaDurationMs,
            bufferedFromMs: nil,
            bufferedThroughMs: nil,
            rate: Double(player.rate),
            // A decoder waiting for bytes has zero rate too. Reporting that
            // as Hold stops the producer whose next segment would unblock it.
            isPaused: paused || systemPaused,
            isEnded: item.status == .failed || (resolved?.endsAtMs ?? Int64.max) <= serverNowMs(),
            isSeeking: false,
            hasStarted: player.timeControlStatus == .playing,
            waitingForMs: nil,
            isLikelyToKeepUp: item.isPlaybackLikelyToKeepUp,
            errorCode: item.error == nil ? nil : .media,
            errorDetail: item.error == nil ? nil : "library_channel_media_failed",
            droppedFrames: nil,
            observedDownloadBps: nil,
            selection: ClientSelection(
                quality: .auto,
                audioTrack: nil,
                subtitle: SubtitleSelection(mode: .off, track: nil),
                audioOffsetMs: 0,
                codec: .auto,
                dynamicRange: .auto
            ),
            capabilities: Caps.controlCapabilities()
        )
    }
}

// MARK: - Browse, guide, and authoring

/// The three arrangements of the Channels screen on television, outside Encore.
enum LibraryChannelLayout {
    static let key = "libraryChannelTVLayout"
    static let standard = "guide_preview"
    static func name(_ value: String) -> String {
        switch value {
        case "guide_over_picture": "Guide over picture"
        case "channel_browser": "Channel browser"
        default: "Guide + preview"
        }
    }
    static func choices(current: String, choose: @escaping (String) -> Void) -> [RemoteChoice] {
        ["guide_preview", "guide_over_picture", "channel_browser"].map { layout in
            RemoteChoice(id: layout, label: name(layout), selected: current == layout) { choose(layout) }
        }
    }
}

struct LibraryChannelsView: View {
    /// Raised by Live TV when this view should take focus as it opens.
    var focusRequest = 0
    /// Drawn as a view of Live TV, whose title and profile button it keeps.
    var embedded = false
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var channelNavigation: RemoteNavigationCoordinator
    @Environment(\.encoreLayout) private var encoreLayout
    @State private var channelOwner = UUID()
    @State private var channelCoverOwner = UUID()
    @StateObject private var controller = LibraryChannelPlayerController.shared
    @State private var editing: LibraryChannel?
    @State private var creating = false
    @State private var creationSeed: LibraryChannelCreationSeed?
    @State private var personalPlayback: PlayContext?
    @State private var seriesAfterPlayback: Int?
    @State private var returnChannel: LibraryChannel?
    @FocusState private var focusedProgrammeId: String?
    @State private var programmeDetails: LibraryChannelProgramme?
    @State private var programmeOpenerId: String?
    @State private var showingLayout = false
    @State private var channelChromeVisible = true
    @State private var channelMore = false
    @State private var chromeGeneration = 0
    @StateObject private var channelPictureInPicture = PictureInPictureController()
    /// Encore's page, whose header Live TV may already be drawing.
    var encoreState: EncoreChannelsState?
    @StateObject private var ownEncoreState = EncoreChannelsState()
    /// What the viewer asked for from full screen, which has to close first.
    @State private var afterFullscreen: (() -> Void)?
    @State private var returnsToFullscreen = false
    private var encore: EncoreChannelsState { encoreState ?? ownEncoreState }
    #if os(iOS)
    /// Live TV's views, which Encore's page draws in their place.
    var switcher: AnyView?
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var channelCaptions = LiveTvCaptions()
    @State private var channelMuted = false
    @State private var onScreen = false
    #endif
    #if os(tvOS)
    @State private var channelControl: String?
    /// An arrival asked for before the guide had loaded.
    @State private var arrivalPending = false
    var focusEncoreHeader: ((EncoreChannelsTool) -> Void)?
    @FocusState private var ownHeaderFocus: EncoreChannelsTool?
    @State private var encoreReturn = 0
    #endif
    @State private var fullscreen = false
    @AppStorage(LibraryChannelLayout.key) private var tvLayout = LibraryChannelLayout.standard

    /// Encore on iPhone and iPad draws a page of its own, edge to edge.
    @ViewBuilder private var page: some View {
        #if os(iOS)
        if encoreLayout { encoreTouchPage } else { arrangements }
        #else
        arrangements
        #endif
    }

    private var arrangements: some View {
        GeometryReader { proxy in
            let wide = proxy.size.width >= 900
            Group {
                #if os(tvOS)
                if encoreLayout { encorePage } else {
                VStack(alignment: .leading, spacing: 16) {
                    HStack {
                        Text("Library channels").font(.title2.bold())
                        Spacer()
                        Button("Layout · " + LibraryChannelLayout.name(tvLayout)) { openChannelLayout() }
                            .accessibilityIdentifier("channel-layout")
                            .remoteControl("channel:layout", label: "Layout") { openChannelLayout() }
                    }
                switch tvLayout {
                case "guide_over_picture":
                    ZStack(alignment: .leading) {
                        playerPane
                        channelList.frame(maxWidth: proxy.size.width * 0.42)
                            .padding().background(Palette.surface.opacity(0.92))
                    }
                case "channel_browser":
                    HStack(spacing: 24) {
                        channelList
                        playerPane.frame(width: proxy.size.width * 0.38)
                    }
                default:
                    HStack(spacing: 24) {
                        playerPane.frame(width: proxy.size.width * 0.58)
                        channelList
                    }
                }
                }
                }
                #else
                if wide {
                    HStack(spacing: 24) {
                        playerPane.frame(width: proxy.size.width * 0.58)
                        channelList
                    }
                } else {
                    VStack(spacing: 16) {
                        playerPane.frame(height: min(360, proxy.size.height * 0.42))
                        channelList
                    }
                }
                #endif
            }
            .encorePagePadding()
        }
    }

    var body: some View {
        page
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        #endif
        .navigationTitle(embedded ? "Live TV" : encoreLayout ? "Channels" : "Library channels")
        #if os(iOS)
        // An iPad's page has its own heading row, as Live TV's does.
        .toolbar(encoreLayout && !embedded && horizontalSizeClass == .regular ? .hidden : .automatic, for: .navigationBar)
        .navigationBarTitleDisplayMode(encoreLayout ? .inline : .automatic)
        #endif
        .toolbar {
            #if os(iOS)
            if !encoreLayout {
                ToolbarItem(placement: .primaryAction) {
                    Button { creating = true } label: { Label("Make a channel", systemImage: "plus") }
                }
            }
            EncoreProfileToolbarItem(encore: encoreLayout && !embedded, root: .libraryChannels)
            #endif
        }
        .sheet(isPresented: $creating, onDismiss: { creationSeed = nil }) {
            NavigationStack { LibraryChannelEditor(channel: nil, seed: creationSeed) { Task { await controller.refresh() } } }
        }
        .sheet(item: $editing) { channel in
            NavigationStack { LibraryChannelEditor(channel: channel, seed: nil) { Task { await controller.refresh() } } }
        }
        .onAppear(perform: takeRequestedSeed)
        .onChange(of: channelNavigation.requestedChannelSeed) { _, _ in takeRequestedSeed() }
        .fullScreenCover(item: $personalPlayback, onDismiss: {
            if let show = seriesAfterPlayback {
                seriesAfterPlayback = nil
                returnChannel = nil
                returnsToFullscreen = false
                channelNavigation.returnToSeries(show)
                return
            }
            if let channel = returnChannel {
                returnChannel = nil
                Task {
                    if encoreLayout {
                        if returnsToFullscreen { returnsToFullscreen = false; fullscreen = true }
                        await encore.watch(channel, controller: controller)
                        return
                    }
                    await controller.tune(channel)
                }
            }
            #if os(tvOS)
            encoreReturn += 1
            #endif
        }) { context in
            PlayerView(
                itemId: context.itemId, fileId: context.fileId, startMs: 0,
                durationMs: context.durationMs, title: context.title,
                overview: context.overview, selection: .none,
                returnToChannel: returnChannel == nil ? nil : { personalPlayback = nil },
                onPlayNext: { personalPlayback = $0 }, onReturnToSeries: { seriesAfterPlayback = $0 }, onPlaybackStopped: { _ in }
            ).environmentObject(model)
        }
        .fullScreenCover(isPresented: $fullscreen) {
            fullscreenSurface
                .remoteScope("library-channel-player")
                .background(RemoteOwnedPresentationProbe(navigation: channelNavigation, token: channelCoverOwner, scope: "library-channel-player"))
                .onDisappear {
                    channelNavigation.detachPresentation(channelCoverOwner)
                    #if os(tvOS)
                    if let next = afterFullscreen { afterFullscreen = nil; next() } else { encoreReturn += 1 }
                    #else
                    if let next = afterFullscreen { afterFullscreen = nil; next() }
                    // Still wanted, so it was not closed: its page was taken
                    // away under it, and nothing is left to stop the channel.
                    else if fullscreen { Task { await encore.stop(controller: controller) } }
                    #endif
                }
                .diagnosticReportHost(owner: "channel-player")
                #if os(tvOS)
                .ownsCoverFocus()
                #endif
                #if os(iOS)
                // Channels switched off on the server. A tab that goes keeps
                // its page for as long as full screen covers it.
                .onChange(of: model.features.libraryChannels) { _, offered in
                    guard !offered else { return }
                    fullscreen = false
                    Task { await encore.stop(controller: controller) }
                }
                #endif

        }
        .onAppear { channelNavigation.setOrder(scope: "library-channels", keys: encoreLayout ? [] : ["channel:layout"], columns: 1) }
        .remoteScope("library-channels")
        .background(RemoteOwnedPresentationProbe(navigation: channelNavigation, token: channelOwner, scope: "library-channels", isTabPage: true))
        .remoteChoicePresentation(isPresented: $showingLayout, scope: "library-channels:layout") {
            RemoteChoicePanel(scope: "library-channels:layout", title: "Layout",
                              choices: LibraryChannelLayout.choices(current: tvLayout) { tvLayout = $0 })
        }
        .sheet(item: $programmeDetails, onDismiss: {
            focusedProgrammeId = controller.programmes.contains(where: { $0.id == programmeOpenerId })
                ? programmeOpenerId : controller.programmes.first?.id
        }) { programme in
            VStack(alignment: .leading, spacing: 20) {
                Text(programme.title).font(.title).accessibilityIdentifier("channel-programme-title")
                Text(Date(timeIntervalSince1970: Double(programme.startsAtMs) / 1_000), style: .date)
                Text(Date(timeIntervalSince1970: Double(programme.startsAtMs) / 1_000), style: .time)
                Text(programme.startsAtMs > Int64(Date().timeIntervalSince1970 * 1_000)
                     ? "This programme has not started. Watch the channel to join the current programme."
                     : "This programme has ended. Watch the channel to join the current programme.")
                Text("Ends at \(Date(timeIntervalSince1970: Double(programme.endsAtMs) / 1_000).formatted(date: .omitted, time: .shortened))")
                if let channel = controller.channels.first(where: { $0.id == programme.channelId }) {
                    Button("Watch channel") { programmeDetails = nil; Task { await controller.tune(channel) } }
                        .disabled(!channel.enabled || controller.busy)
                }
                Button("Close") { programmeDetails = nil }
            }.padding(48)
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                #endif
        }
        #if os(tvOS)
        .onChange(of: focusRequest, initial: true) { _, request in if request > 0 { arrivalPending = true; arrive() } }
        .onChange(of: controller.programmes.map(\.id)) { _, _ in arrive() }
        #endif
        .task {
            encore.titles.connect { [model] itemId in try await model.itemDetail(itemId) }
            encore.titles.refresh()
            encore.schedule.connect { [model] ids, from, to in
                try await model.requireAPI().libraryChannelGuide(ids: ids, from: from, to: to)
            }
            await controller.load(model: model)
            encore.finishedLoading()
            while !Task.isCancelled {
                do { try await Task.sleep(nanoseconds: 30_000_000_000) } catch { return }
                await controller.refresh()
            }
        }
        .onDisappear {
            channelNavigation.detachPresentation(channelOwner)
            #if os(tvOS)
            if !fullscreen { Task { await encore.stop(controller: controller) } }
            #else
            onScreen = false
            if !encoreLayout { if !fullscreen { Task { await controller.stop() } } }
            else if !fullscreen && mayRelease { Task { await encore.stop(controller: controller) } }
            #endif
        }
        #if os(iOS)
        .onAppear { onScreen = true; channelMuted = controller.player.isMuted }
        // Encore leaves the app as Live TV does: a channel stops unless
        // picture in picture is carrying it.
        .onChange(of: scenePhase) { _, phase in
            // A page left in another tab shares the player, not this decision.
            guard encoreLayout, onScreen || fullscreen, phase == .background, mayRelease, controller.watching != nil || controller.busy else { return }
            Task { await encore.stop(controller: controller) }
        }
        .onChange(of: channelPictureInPicture.isActive) { _, active in
            guard encoreLayout, !active, !onScreen, controller.watching != nil else { return }
            Task { await encore.stop(controller: controller) }
        }
        .onChange(of: controller.player.currentItem.map(ObjectIdentifier.init), initial: true) { _, _ in
            guard encoreLayout else { return }
            if let item = controller.player.currentItem {
                channelCaptions.attach(item: item, player: controller.player, captionsAdvertised: false)
            } else { channelCaptions.detach() }
        }
        #endif
    }

    #if os(tvOS)
    /// Encore's page. Live TV draws the header over it; opened by itself, as it
    /// is where Live TV is switched off, the page has one of its own.
    private var encorePage: some View {
        VStack(alignment: .leading, spacing: EncoreLiveMetrics.headerGap) {
            if encoreState == nil {
                HStack(spacing: 16) {
                    Text("Channels").font(.system(size: 44, weight: .bold)).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                    EncoreChannelsTools(state: encore, focus: $ownHeaderFocus, key: { $0 }, input: { _ in
                        LiveTvRemoteAdapter(scope: .guide, state: { .browser }) { _, _ in false }
                    })
                }
                .frame(height: EncoreLiveMetrics.headerHeight)
                .focusSection()
            }
            EncoreChannelsPage(state: encore, controller: controller, focusRequest: focusRequest + encoreReturn, fullscreen: $fullscreen,
                               pictureInPicture: channelPictureInPicture, watchFromStart: watchFromStart, openTitle: openTitle,
                               focusHeader: focusEncoreHeader ?? { ownHeaderFocus = $0 == .segment ? .favourites : $0 })
        }
    }

    /// The programme that is on, on the channel being watched or the first one.
    private func arrive() {
        guard arrivalPending, let channel = controller.watching ?? controller.channels.first else { return }
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        let guide = controller.programmes.filter { $0.channelId == channel.id }
        guard let target = guide.first(where: { $0.isOnNow(atMs: now) }) ?? guide.first else { return }
        arrivalPending = false
        focusedProgrammeId = target.id
    }
    #endif

    /// The local title from its beginning, in the ordinary player. A channel
    /// that was playing is joined again afterwards, where it has got to.
    private func watchFromStart(_ programme: LibraryChannelProgramme, on channel: LibraryChannel) {
        if fullscreen {
            returnsToFullscreen = controller.watching != nil
            afterFullscreen = { watchFromStart(programme, on: channel) }
            fullscreen = false
            return
        }
        returnChannel = controller.watching
        let title = encore.titles[programme.itemId]
        personalPlayback = PlayContext(itemId: programme.itemId, fileId: programme.fileId, startMs: 0,
                                       durationMs: Int(programme.endsAtMs - programme.startsAtMs), title: encore.name(programme),
                                       overview: title?.item.overview ?? "Started from \(channel.name).")
        Task { await encore.stop(controller: controller) }
    }

    /// The title's own page. Channels stops as the page takes its place.
    private func openTitle(_ itemId: Int) {
        leavingFullscreen { channelNavigation.navigate(to: .item(itemId)) }
    }

    /// Nothing opens under full screen, so it closes first.
    private func leavingFullscreen(_ open: @escaping () -> Void) {
        if fullscreen { afterFullscreen = open; fullscreen = false } else { open() }
    }

    #if os(iOS)
    private var mayRelease: Bool { !channelPictureInPicture.isActive && !channelPictureInPicture.isStarting }

    private var touchPlayer: EncoreChannelTouchPlayer {
        EncoreChannelTouchPlayer(
            pictureInPicture: channelPictureInPicture, captions: channelCaptions, muted: channelMuted,
            toggleMute: { channelMuted.toggle(); controller.player.isMuted = channelMuted },
            watchFromStart: watchFromStart, openTitle: openTitle, edit: { channel in leavingFullscreen { editing = channel } })
    }

    private var encoreTouchPage: some View {
        EncoreChannelsTouchPage(state: encore, controller: controller, captions: channelCaptions,
                                pictureInPicture: channelPictureInPicture, fullscreen: $fullscreen, player: touchPlayer,
                                embedded: embedded, switcher: switcher, newChannel: { creating = true })
    }
    #endif

    /// Only the page on show takes it: another layout's may still be alive.
    private func takeRequestedSeed() {
        guard channelNavigation.selectedTab == (embedded ? .liveTv : .libraryChannels),
              let seed = channelNavigation.requestedChannelSeed else { return }
        channelNavigation.requestedChannelSeed = nil
        creationSeed = seed
        creating = true
    }

    private func openChannelLayout() {
        channelNavigation.openModal(scope: "library-channels:layout", opener: "channel:layout") { showingLayout = false }
        showingLayout = true
    }

    private var playerPane: some View {
        VStack(alignment: .leading, spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 18).fill(Color.black)
                if controller.watching != nil && !fullscreen {
                    VideoPlayer(player: controller.player).clipShape(RoundedRectangle(cornerRadius: 18))
                } else if controller.watching != nil {
                    Color.black
                } else {
                    ContentUnavailableView("Choose a channel", systemImage: "play.tv", description: Text("Join the programme already in progress."))
                        .foregroundStyle(.white)
                }
            }
            .aspectRatio(16 / 9, contentMode: .fit)
            if let channel = controller.watching, let resolved = controller.resolved {
                Text(channel.name).font(.title2.bold())
                Text(controller.title ?? "On now").font(.headline)
                HStack {
                    #if os(tvOS)
                    Button("Fullscreen") { fullscreen = true }
                    #endif
                    Button(controller.paused || controller.systemPaused ? "Resume live" : "Pause") { Task { await controller.togglePause() } }
                    Button("Watch from start") {
                        returnChannel = channel
                        personalPlayback = PlayContext(
                            itemId: resolved.itemId,
                            fileId: resolved.fileId,
                            startMs: 0,
                            durationMs: Int(resolved.endsAtMs - resolved.startsAtMs),
                            title: controller.title ?? channel.name,
                            overview: "Started from \(channel.name)."
                        )
                        Task { await controller.stop() }
                    }
                    Button("Stop") { Task { await controller.stop() } }
                }
            }
            if let error = controller.playbackError {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout).foregroundStyle(Palette.onBg)
                    .padding().frame(maxWidth: .infinity, alignment: .leading)
                    .background(Palette.surfaceHi, in: RoundedRectangle(cornerRadius: 12))
                    .accessibilityIdentifier("library-channel-playback-error")
            }
            Text(controller.message).font(.caption).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder private var fullscreenSurface: some View {
        #if os(tvOS)
        if encoreLayout {
            EncoreChannelFullScreen(state: encore, controller: controller, pictureInPicture: channelPictureInPicture,
                                    close: { fullscreen = false }, play: watchFromStart, openTitle: openTitle)
                .marqueeDarkGround()
        } else { channelFullscreenSurface }
        #else
        if encoreLayout {
            EncoreChannelTouchFullScreen(state: encore, controller: controller, captions: channelCaptions,
                                         pictureInPicture: channelPictureInPicture, player: touchPlayer, close: { fullscreen = false })
                .marqueeDarkGround()
        } else { channelFullscreenSurface }
        #endif
    }

    private var channelFullscreenSurface: some View {
        ZStack(alignment: .bottom) {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: controller.player, pictureInPicture: channelPictureInPicture,
                          pgsOverlay: nil, allowsPictureInPicture: false).ignoresSafeArea()
            #if os(tvOS)
            if !channelChromeVisible {
                LiveTvRevealSurface(state: channelInputState, apply: applyChannelInput,
                                    identifier: "channel-player-reveal")
                    .ignoresSafeArea()
            }
            #endif
            if channelChromeVisible {
                #if os(tvOS)
                NativePlaybackFocusRegion(preferred: "play", requested: channelControl, changed: { chromeGeneration += 1 }) { channelFocus in
                    channelControls(focus: channelFocus)
                }
                #else
                channelControls()
                #endif
            }

        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        .liveTvRemoteAdapter(.root, state: channelInputState, apply: applyChannelInput)
        .onChange(of: channelChromeVisible) { _, visible in
            channelControl = nil
            Task { @MainActor in
                await Task.yield()
                guard fullscreen, channelChromeVisible == visible, !channelMore else { return }
                channelControl = visible ? "play" : "reveal"
            }
        }
        .onChange(of: channelControl) { _, _ in chromeGeneration += 1 }
        #endif
        .onAppear { channelChromeVisible = true; chromeGeneration += 1 }
        #if os(tvOS)
        .task(id: chromeGeneration) {
            if await PlaybackControlAutoHide.afterDelay(while: {
                channelChromeVisible && !channelMore && !controller.paused
                    && !controller.systemPaused && controller.playbackError == nil
            }) { channelChromeVisible = false }
        }
        #endif
        .sheet(isPresented: $channelMore, onDismiss: {
            chromeGeneration += 1
            #if os(tvOS)
            channelControl = "more"
            #endif
        }) {
            VStack(spacing: 24) {
                Text("Channel options").font(.title)
                DiagnosticReportButton(category: "playback", owner: "channel-player-more")
                Button("Stop channel") { channelMore = false; fullscreen = false; Task { await controller.stop() } }
                Button("Close") { channelMore = false }
            }.padding(48)
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                #endif
                .diagnosticReportHost(owner: "channel-player-more")
        }
        .onChange(of: controller.paused) { _, _ in chromeGeneration += 1 }
        .onChange(of: controller.systemPaused) { _, _ in chromeGeneration += 1 }
        .onChange(of: controller.playbackError) { _, error in
            chromeGeneration += 1
            if error != nil { channelChromeVisible = true }
        }
    }

    private func channelControls(focus: FocusState<String?>.Binding? = nil) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            Text(controller.title ?? controller.watching?.name ?? "Library channel").font(.title2)
            if let error = controller.playbackError { Text(error).foregroundStyle(.white) }
            HStack(spacing: 20) {
                Button("Return to channels") { fullscreen = false }
                    .playbackControlFocus(focus, equals: "return")
                Button(controller.paused || controller.systemPaused ? "Resume live" : "Pause") {
                    chromeGeneration += 1
                    Task { await controller.togglePause() }
                }
                .accessibilityIdentifier("channel-player-play")
                    .playbackControlFocus(focus, equals: "play")
                Button("More") { channelMore = true }.accessibilityIdentifier("channel-player-more")
                    .playbackControlFocus(focus, equals: "more")
            }
        }
        .padding(32).frame(maxWidth: .infinity, alignment: .leading)
        .background(.ultraThinMaterial)
    }

    private func channelInputState() -> LiveTvInputState {
        channelMore ? .menu : (channelChromeVisible ? .fullscreenControls : .fullscreenHidden)
    }

    private func applyChannelInput(_ outcome: LiveTvInputOutcome, _ input: LiveTvContractInput) -> Bool {
        chromeGeneration += 1
        switch outcome {
        case .reveal: channelChromeVisible = true
        case .hide: channelChromeVisible = false
        case .toggleChrome: channelChromeVisible.toggle()
        case .closePanel: channelMore = false
        case .returnBrowser: fullscreen = false
        case .togglePlay: Task { await controller.togglePause() }
        default: return false
        }
        return true
    }

    private var channelList: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 12) {
                ForEach(controller.channels) { channel in
                    let guide = controller.programmes.filter { $0.channelId == channel.id }
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            VStack(alignment: .leading) {
                                Text(channel.name).font(.headline)
                                Text(channel.description).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                            }
                            Spacer()
                            Button { Task { await controller.setFavourite(channel) } } label: {
                                Image(systemName: channel.favourite ? "star.fill" : "star")
                            }
                            .accessibilityIdentifier("channel-favourite:" + channel.id)
                        }
                        ScrollView(.horizontal) {
                            HStack(spacing: 6) {
                                ForEach(guide) { programme in
                                    let isPlaying = controller.watching?.id == channel.id
                                        && controller.resolved?.generationId == programme.generationId
                                        && controller.resolved?.occurrence.ordinal == programme.ordinal
                                        && controller.resolved?.occurrence.cycle == programme.cycle
                                    Button {
                                        if programme.isOnNow(atMs: Int64(Date().timeIntervalSince1970 * 1_000)) {
                                            Task { await controller.tune(channel) }
                                        } else {
                                            programmeOpenerId = programme.id
                                            programmeDetails = programme
                                        }
                                    } label: {
                                        VStack(alignment: .leading) {
                                            Text(programme.title).lineLimit(1)
                                            Text(Date(timeIntervalSince1970: Double(programme.startsAtMs) / 1_000), style: .time)
                                                .font(.caption.monospacedDigit())
                                            if isPlaying { Label("Watching", systemImage: "play.fill").font(.caption2) }
                                        }
                                        .frame(width: min(360, max(120, CGFloat(programme.endsAtMs - programme.startsAtMs) / 300_000 * 80)), alignment: .leading)
                                    }
                                    #if os(tvOS)
                                    .buttonStyle(TVReadableButtonStyle(prominent: isPlaying))
                                    #else
                                    .buttonStyle(.bordered)
                                    .tint(isPlaying ? Palette.accent : nil)
                                    #endif
                                    .focused($focusedProgrammeId, equals: programme.id)
                                    .accessibilityValue(focusedProgrammeId == programme.id ? "Focused programme" : "")
                                }
                            }
                        }
                        HStack {
                            Button { Task { await controller.tune(channel) } } label: {
                                Text(channel.enabled ? "Watch live" : "Disabled")
                                    #if os(tvOS)
                                    // Down from Favorite must have a destination
                                    // even when a short guide leaves space below it.
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    #endif
                            }
                            .disabled(!channel.enabled || controller.busy)
                            #if os(tvOS)
                            .buttonStyle(TVReadableButtonStyle(prominent: false))
                            #endif
                            #if os(iOS)
                            if channel.canEdit == true {
                                Button("Edit") { editing = channel }
                            }
                            #endif
                        }
                    }
                    .padding()
                    .background(Palette.surface, in: RoundedRectangle(cornerRadius: 14))
                }
            }
        }
    }
}

/// Deleting a channel cannot be undone, so Encore's editor asks first.
struct EncoreDeleteChannelButton: View {
    let channel: LibraryChannel
    @Binding var asking: Bool
    let delete: () -> Void

    func press() { asking = true }

    var body: some View {
        Button("Delete channel", role: .destructive, action: press)
            .alert("Delete \(channel.name)?", isPresented: $asking) {
                Button("Delete channel", role: .destructive, action: delete)
                Button("Keep", role: .cancel) {}
            } message: {
                Text("The channel and its schedule are removed\(channel.visibility == .shared ? " for every viewer" : ""). Its titles stay in your library. This cannot be undone.")
            }
    }
}

struct LibraryChannelEditor: View {
    @Environment(\.encoreLayout) private var encoreLayout
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    let channel: LibraryChannel?
    let seed: LibraryChannelCreationSeed?
    let saved: () -> Void

    init(channel: LibraryChannel?, seed: LibraryChannelCreationSeed?, step: Int = 0, confirmingDelete: Bool = false, saved: @escaping () -> Void) {
        self.channel = channel; self.seed = seed; self.saved = saved
        _step = State(initialValue: step)
        _confirmingDelete = State(initialValue: confirmingDelete)
    }

    @State private var confirmingDelete: Bool
    @State private var name = ""
    @State private var description = ""
    @State private var visibility: LibraryChannelVisibility = .personal
    @State private var enabled = true
    @State private var movies = true
    @State private var episodes = true
    @State private var genres = ""
    @State private var tags = ""
    @State private var keywords = ""
    @State private var yearMin = ""
    @State private var yearMax = ""
    @State private var ordering: LibraryChannelOrdering = .balancedShuffle
    @State private var includeSpecials = false
    @State private var autoRefresh = true
    @State private var matchAllInScope = false
    @State private var libraryIds: [Int] = []
    @State private var includeItemIds: [Int] = []
    @State private var includeShowIds: [Int] = []
    @State private var excludeItemIds: [Int] = []
    @State private var excludeShowIds: [Int] = []
    @State private var searchText = ""
    @State private var searchResults: [Item] = []
    @State private var subject = ""
    @State private var subjectPreview: SubjectPreview?
    @State private var subjectRecipe: LibraryChannelRecipe?
    @State private var subjectJobId: String?
    @State private var subjectFilter = "match"
    @State private var subjectCursor: String?
    @State private var subjectPollRequest = 0
    @State private var showAdvanced = false
    @State private var requestId = UUID().uuidString
    @State private var saveAttempt: LibraryChannelDefinition?
    @State private var finished = false
    @State private var preview: LibraryChannelPreview?
    @State private var previewSeed: String?
    @State private var busy = false
    @State private var message: String?
    @State private var canShare = false
    @State private var step: Int

    private var editorForm: some View {
        Form {
            if step == 0 { Section("1 · Content") {
                TextField("Subject — describe what belongs and what to exclude", text: $subject, axis: .vertical)
                Text("Save at any time. Matching continues in the background.").font(.caption)
                Button("Stand-up comedy") { setSubject("Stand-up comedy performances and specials. Exclude sitcoms, comedy movies, talk shows, and documentaries about comedians.") }

                HStack {
                    Button("Space docs") { setSubject("Documentaries about space exploration and astronomy.") }
                    Button("’90s comedy") { setSubject("Comedy films and television episodes released between 1990 and 1999.") }
                    Button("Film noir") { setSubject("Film noir crime stories with morally ambiguous characters and a dark, fatalistic style.") }
                    Button("All in scope") { subject = ""; genres = ""; tags = ""; keywords = ""; yearMin = ""; yearMax = ""; matchAllInScope = true }
                }
                Toggle("Movies", isOn: $movies)
                Toggle("Episodes", isOn: $episodes)
                ForEach(model.libraries.filter { $0.kind == "movies" || $0.kind == "shows" }) { library in
                    Toggle(library.name, isOn: Binding(
                        get: { libraryIds.contains(library.id) },
                        set: { selected in
                            if selected { libraryIds = Array(Set(libraryIds + [library.id])).sorted() }
                            else { libraryIds.removeAll { $0 == library.id } }
                        }
                    ))
                }
                Button(showAdvanced ? "Hide advanced metadata filters" : "Advanced metadata filters") { showAdvanced.toggle() }
                if showAdvanced {
                TextField("Genres, comma separated", text: $genres)
                TextField("Tags, comma separated", text: $tags)
                TextField("Title keywords, comma separated", text: $keywords)
                HStack { TextField("From year", text: $yearMin); TextField("Through year", text: $yearMax) }
                }
                TextField("Search movies, series, episodes", text: $searchText)
                Button("Search titles") { Task { await searchTitles() } }
                    .disabled(busy || searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                ForEach(searchResults.prefix(12)) { item in
                    HStack {
                        Text(item.title).lineLimit(1)
                        Spacer()
                        Button("Include") { include(item) }
                        Button("Exclude") { exclude(item) }
                    }
                }
                if !includeItemIds.isEmpty || !includeShowIds.isEmpty || !excludeItemIds.isEmpty || !excludeShowIds.isEmpty {
                    Text("Included items \(includeItemIds.map(String.init).joined(separator: ", ")) · series \(includeShowIds.map(String.init).joined(separator: ", "))")
                        .font(.caption).foregroundStyle(.secondary)
                    Text("Excluded items \(excludeItemIds.map(String.init).joined(separator: ", ")) · series \(excludeShowIds.map(String.init).joined(separator: ", "))")
                        .font(.caption).foregroundStyle(.secondary)
                    ForEach(includeItemIds, id: \.self) { id in Button("Remove included item \(id)") { includeItemIds.removeAll { $0 == id } } }
                    ForEach(includeShowIds, id: \.self) { id in Button("Remove included series \(id)") { includeShowIds.removeAll { $0 == id } } }
                    ForEach(excludeItemIds, id: \.self) { id in Button("Remove excluded item \(id)") { excludeItemIds.removeAll { $0 == id } } }
                    ForEach(excludeShowIds, id: \.self) { id in Button("Remove excluded series \(id)") { excludeShowIds.removeAll { $0 == id } } }
                }
                Button("Preview matches") { Task { await loadPreview() } }.disabled(busy || (!movies && !episodes))
                subjectResults
                if let preview {
                    Text("\(preview.eligibleCount) titles · \(preview.repeatDescription)")
                    ForEach(preview.matches) { match in
                        VStack(alignment: .leading) {
                            Text(match.candidate.title)
                            Text(match.reasons.joined(separator: " · ")).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
            } }
            if step == 1 { Section("2 · Playback") {
                Picker("Order", selection: $ordering) {
                    ForEach(LibraryChannelOrdering.allCases) { Text($0.label).tag($0) }
                }
                Toggle("Include specials", isOn: $includeSpecials)
                Toggle("Refresh future rotations automatically", isOn: $autoRefresh)
                if let preview { Text("\(preview.eligibleCount) titles · \(preview.repeatDescription)") }
            } }
            if step == 2 { Section("3 · Channel") {
                TextField("Name", text: $name)
                TextField("Description", text: $description, axis: .vertical)
                if canShare {
                    Picker("Visibility", selection: $visibility) {
                        ForEach(LibraryChannelVisibility.allCases) { Text($0.label).tag($0) }
                    }
                } else {
                    Text("Personal channel · an administrator can make it shared")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Toggle("Enabled", isOn: $enabled)
            } }
            if let message { Text(message).foregroundStyle(.secondary) }
            if step == 2, channel != nil {
                Section {
                    Button("Apply after this programme") { Task { await rebuild(afterProgramme: true, reshuffle: false) } }
                    Button("Reshuffle next rotation") { Task { await rebuild(afterProgramme: false, reshuffle: true) } }
                    if let channel, encoreLayout {
                        EncoreDeleteChannelButton(channel: channel, asking: $confirmingDelete) { Task { await deleteChannel() } }
                    } else {
                        Button("Delete channel", role: .destructive) { Task { await deleteChannel() } }
                    }
                }
            }
        }
    }

    var body: some View {
        editorForm
        .navigationTitle(channel == nil ? "Make a channel" : "Edit channel")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button(step == 0 ? "Cancel" : "Back") { if step == 0 { persistDraft(); dismiss() } else { step -= 1 } }
            }
            ToolbarItem(placement: .confirmationAction) {
                if step < 2 { HStack { Button("Next") { step += 1 }.disabled(busy || (step == 0 && !movies && !episodes)); Button("Save") { Task { await save() } }.disabled(busy || !valid) } }
                else { Button("Save") { Task { await save() } }.disabled(busy || !valid) }
            }
        }
        .onAppear { loadChannel(); restoreDraft(); applySeed() }
        .onDisappear { persistDraft() }
        .onChange(of: recipe) { _, _ in if recipe != subjectRecipe { subjectJobId = nil; subjectPreview = nil }; persistDraft() }
        .onChange(of: subjectFilter) { _, _ in subjectCursor = nil }
        .task(id: "\(subjectJobId ?? ""): \(subjectFilter): \(subjectCursor ?? ""): \(scenePhase)") {
            guard subjectJobId != nil, scenePhase == .active else { return }
            let captured = recipe
            repeat {
                await pollSubject(cursor: subjectCursor)
                if captured != recipe || subjectPreview?.complete == true || ["cancelled", "failed", "superseded"].contains(subjectPreview?.state ?? "") { return }
                try? await Task.sleep(for: .seconds(subjectPreview?.state == "waiting_for_provider" ? 10 : 2))
            } while !Task.isCancelled
        }
        .onChange(of: scenePhase) { (_: ScenePhase, phase: ScenePhase) in if phase != ScenePhase.active { persistDraft() } }
        .task {
            if let channel, subjectJobId == nil, let fresh = try? await model.requireAPI().libraryChannel(channel.id), fresh.recipe == recipe {
                subjectRecipe = fresh.recipe; subjectJobId = fresh.matching?.jobId
            }
            if let user = try? await model.requireAPI().me() {
                canShare = user.isAdmin == true
            }
            if !canShare { visibility = .personal }
        }
        .interactiveDismissDisabled(dirty)
    }

    @ViewBuilder private var subjectResults: some View {
                if let result = subjectPreview {
                    Text("\(result.matched) matches; checked \(result.processed) of \(result.total)")
                    Text(result.complete ? "Scan complete" : encoreLayout ? "Still looking for matches" : "Partial selection · \(result.state)")
                        .font(.caption)
                    if let error = result.error { Text(encoreLayout ? "Matching stopped. Preview the matches again." : error).font(.caption) }
                    Picker("Results", selection: $subjectFilter) {
                        Text("Matched").tag("match"); Text("Uncertain").tag("uncertain"); Text("Excluded").tag("no_match")
                    }
                    ForEach(result.rows) { row in subjectRow(row) }
                    if let cursor = result.nextCursor { Button("More results") { subjectCursor = cursor } }
                }
    }

    private func subjectRow(_ row: SubjectPreview.Row) -> some View {
        VStack(alignment: .leading) {
            Text(row.title)
            Text(row.reason).font(.caption)
            HStack {
                Button("Include") { includeSubjectItem(row.itemId) }
                Button("Exclude") { excludeSubjectItem(row.itemId) }
            }
        }
    }
    private func includeSubjectItem(_ value: String) {
        guard let id = Int(value) else { return }
        excludeItemIds.removeAll { $0 == id }; if !includeItemIds.contains(id) { includeItemIds.append(id) }
        excludeItemIds.removeAll { $0 == id }
    }
    private func excludeSubjectItem(_ value: String) {
        guard let id = Int(value) else { return }
        includeItemIds.removeAll { $0 == id }; if !excludeItemIds.contains(id) { excludeItemIds.append(id) }
    }

    private var effectiveName: String {
        let authored = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return authored.isEmpty && channel == nil ? String(subject.trimmingCharacters(in: .whitespacesAndNewlines).unicodeScalars.prefix(80)) : authored
    }
    private var valid: Bool {
        !effectiveName.isEmpty
            && effectiveName.unicodeScalars.count <= 80 && description.count <= 500 && subject.unicodeScalars.count <= 500 && (movies || episodes)
    }

    private var dirty: Bool {
        channel == nil ? !name.isEmpty || !description.isEmpty || preview != nil
            : definition.name != channel?.name || definition.description != channel?.description
                || definition.visibility != channel?.visibility || definition.enabled != channel?.enabled
                || definition.recipe != channel?.recipe
    }

    private var recipe: LibraryChannelRecipe {
        var value = channel?.recipe ?? LibraryChannelRecipe()
        value.subject = subject.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : subject.precomposedStringWithCanonicalMapping
        value.libraryIds = libraryIds
        value.kinds = (movies ? ["movie"] : []) + (episodes ? ["episode"] : [])
        value.genresAny = list(genres)
        value.tagsAny = list(tags)
        value.keywordsAny = list(keywords)
        value.yearMin = Int(yearMin)
        value.yearMax = Int(yearMax)
        value.ordering = ordering
        value.includeSpecials = includeSpecials
        value.autoRefresh = autoRefresh
        value.includeItemIds = includeItemIds
        value.includeShowIds = includeShowIds
        value.excludeItemIds = excludeItemIds
        value.excludeShowIds = excludeShowIds
        // Empty criteria remain an editable draft. Only a previously explicit
        // all-in-scope preset retains that affirmative selection.
        value.matchAllInScope = matchAllInScope
        return value
    }

    private var definition: LibraryChannelDefinition {
        LibraryChannelDefinition(
            requestId: requestId,
            name: effectiveName,
            description: description.trimmingCharacters(in: .whitespacesAndNewlines),
            visibility: canShare ? visibility : .personal,
            enabled: enabled,
            recipe: recipe,
            previewSeed: previewSeed
        )
    }

    private struct StoredDraft: Codable {
        let channelId: String?
        let expectedRevision: Int64?
        let step: Int
        let definition: LibraryChannelDefinition
        var subjectJobId: String?
        var subjectRecipe: LibraryChannelRecipe?
        var saveAttempt: LibraryChannelDefinition?
    }

    private var draftKey: String {
        "library-channel-draft-v2:\(model.identityOrigin):\(model.userId ?? 0):\(channel?.id ?? "new")"
    }

    private func persistDraft() {
        guard !finished else { return }
        guard dirty, let data = try? JSONEncoder().encode(StoredDraft(
            channelId: channel?.id, expectedRevision: channel?.revision,
            step: step, definition: definition, subjectJobId: subjectJobId, subjectRecipe: subjectRecipe, saveAttempt: saveAttempt
        )) else { return }
        UserDefaults.standard.set(data, forKey: draftKey)
    }

    private func clearDraft() { finished = true; UserDefaults.standard.removeObject(forKey: draftKey) }

    private func restoreDraft() {
        guard let data = UserDefaults.standard.data(forKey: draftKey),
              let stored = try? JSONDecoder().decode(StoredDraft.self, from: data),
              stored.channelId == channel?.id,
              stored.expectedRevision == channel?.revision
        else { return }
        let value = stored.definition
        saveAttempt = stored.saveAttempt
        subject = value.recipe.subject ?? ""; subjectJobId = stored.subjectJobId; subjectRecipe = stored.subjectRecipe; requestId = value.requestId
        name = value.name; description = value.description; visibility = value.visibility
        enabled = value.enabled; movies = value.recipe.kinds.contains("movie")
        episodes = value.recipe.kinds.contains("episode"); genres = value.recipe.genresAny.joined(separator: ", ")
        tags = value.recipe.tagsAny.joined(separator: ", "); keywords = value.recipe.keywordsAny.joined(separator: ", ")
        yearMin = value.recipe.yearMin.map(String.init) ?? ""; yearMax = value.recipe.yearMax.map(String.init) ?? ""
        ordering = value.recipe.ordering; includeSpecials = value.recipe.includeSpecials
        autoRefresh = value.recipe.autoRefresh; matchAllInScope = value.recipe.matchAllInScope
        libraryIds = value.recipe.libraryIds; includeItemIds = value.recipe.includeItemIds
        includeShowIds = value.recipe.includeShowIds; excludeItemIds = value.recipe.excludeItemIds
        excludeShowIds = value.recipe.excludeShowIds; previewSeed = value.previewSeed; step = stored.step
    }

    private func list(_ value: String) -> [String] {
        value.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    private func loadChannel() {
        guard let channel else { return }
        name = channel.name
        description = channel.description
        visibility = channel.visibility
        enabled = channel.enabled
        subject = channel.recipe.subject ?? ""
        subjectJobId = channel.matching?.jobId; subjectRecipe = channel.recipe
        movies = channel.recipe.kinds.contains("movie")
        episodes = channel.recipe.kinds.contains("episode")
        genres = channel.recipe.genresAny.joined(separator: ", ")
        tags = channel.recipe.tagsAny.joined(separator: ", ")
        keywords = channel.recipe.keywordsAny.joined(separator: ", ")
        yearMin = channel.recipe.yearMin.map(String.init) ?? ""
        yearMax = channel.recipe.yearMax.map(String.init) ?? ""
        ordering = channel.recipe.ordering
        includeSpecials = channel.recipe.includeSpecials
        autoRefresh = channel.recipe.autoRefresh
        matchAllInScope = channel.recipe.matchAllInScope
        libraryIds = channel.recipe.libraryIds
        includeItemIds = channel.recipe.includeItemIds
        includeShowIds = channel.recipe.includeShowIds
        excludeItemIds = channel.recipe.excludeItemIds
        excludeShowIds = channel.recipe.excludeShowIds
        previewSeed = channel.seed.map { String(format: "%02x", $0) }.joined()
    }

    private func applySeed() {
        guard channel == nil, let seed else { return }
        if name.isEmpty { name = "\(seed.title) channel" }
        if seed.kind == "show" {
            includeShowIds = Array(Set(includeShowIds + [seed.itemId])).sorted()
        } else {
            includeItemIds = Array(Set(includeItemIds + [seed.itemId])).sorted()
        }
    }

    /// The other layouts print what was thrown; Encore says it in plain words.
    private func said(_ error: Error, _ plain: String) -> String {
        encoreLayout ? EncoreChannelText.editorFailure(error, plain) : error.localizedDescription
    }

    private func searchTitles() async {
        busy = true
        do {
            let response = try await model.requireAPI().search(searchText, limit: 30)
            searchResults = (response.results ?? []).filter { ["movie", "show", "episode"].contains($0.kind) }
            message = nil
        } catch { message = said(error, "Couldn't search your library. Try again.") }
        busy = false
    }

    private func include(_ item: Item) {
        if item.kind == "show" { includeShowIds = Array(Set(includeShowIds + [item.id])).sorted() }
        else { includeItemIds = Array(Set(includeItemIds + [item.id])).sorted() }
    }

    private func exclude(_ item: Item) {
        if item.kind == "show" { excludeShowIds = Array(Set(excludeShowIds + [item.id])).sorted() }
        else { excludeItemIds = Array(Set(excludeItemIds + [item.id])).sorted() }
    }

    private func setSubject(_ value: String) {
        subject = value; genres = ""; tags = ""; keywords = ""; yearMin = ""; yearMax = ""; matchAllInScope = false
    }
    private func pollSubject(cursor: String? = nil) async {
        guard let id = subjectJobId, recipe == subjectRecipe else { return }
        let captured = recipe, filter = subjectFilter
        subjectPollRequest += 1; let request = subjectPollRequest
        do {
            let result = try await model.requireAPI().subjectPreview(id, verdict: filter, cursor: cursor)
            guard !Task.isCancelled, request == subjectPollRequest, filter == subjectFilter, id == subjectJobId, captured == recipe else { return }
            subjectPreview = result; previewSeed = result.previewSeed
        } catch { if !Task.isCancelled, request == subjectPollRequest { if cursor != nil { subjectCursor = nil }; message = said(error, "Couldn't check for matches. Trying again.") } }
    }
    private func loadPreview() async {
        busy = true
        let captured = recipe
        do {
            if captured.subject != nil {
                let result = try await model.requireAPI().createSubjectPreview(captured, seed: previewSeed)
                guard captured == recipe else { busy = false; return }
                subjectRecipe = captured; subjectPreview = result; subjectJobId = result.jobId; previewSeed = result.previewSeed; preview = nil; persistDraft()
            } else {
                let result = try await model.requireAPI().previewLibraryChannel(captured, seed: previewSeed)
                if captured == recipe { preview = result; previewSeed = result.previewSeed; subjectPreview = nil; subjectJobId = nil }
            }
            message = nil
        } catch { message = said(error, "Couldn't preview the matches. Try again.") }
        busy = false
    }

    private func save() async {
        busy = true
        let current = definition
        let attempted: LibraryChannelDefinition
        if let previous = saveAttempt, previous.sameAuthoredIntent(as: current) { attempted = previous }
        else { attempted = LibraryChannelDefinition(requestId: UUID().uuidString, name: current.name, description: current.description, visibility: current.visibility, enabled: current.enabled, recipe: current.recipe, previewSeed: current.previewSeed) }
        saveAttempt = attempted; persistDraft()
        do {
            if let channel { _ = try await model.requireAPI().updateLibraryChannel(channel, definition: attempted) }
            else { _ = try await model.requireAPI().createLibraryChannel(attempted) }
            clearDraft(); saved(); dismiss()
        } catch { message = said(error, "Couldn't save this channel. Check that your server is on, then try again.") }
        busy = false
    }

    private func rebuild(afterProgramme: Bool, reshuffle: Bool) async {
        guard let channel else { return }
        busy = true
        do {
            _ = try await model.requireAPI().rebuildLibraryChannel(
                channel,
                activation: afterProgramme ? "next_programme" : "next_rotation",
                reshuffle: reshuffle
            )
            message = afterProgramme ? "The new schedule will begin after this programme." : "The next rotation was rebuilt."
        } catch { message = said(error, reshuffle ? "Couldn't reshuffle. Try again." : "Couldn't change the schedule. Try again.") }
        busy = false
    }

    private func deleteChannel() async {
        guard let channel else { return }
        busy = true
        do { try await model.requireAPI().deleteLibraryChannel(channel); clearDraft(); saved(); dismiss() }
        catch { message = said(error, "Couldn't delete this channel. Try again."); busy = false }
    }
}

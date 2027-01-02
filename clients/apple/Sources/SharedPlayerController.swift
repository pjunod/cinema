import AVKit
import Combine
import Foundation
import MediaPlayer

/// The subtitle track a replay put on, and what it has to put back. `nil`
/// for `replaced` is subtitles off.
struct SharedSubtitleLoan: Equatable {
    let track: Int
    let replaced: Int?
}

/// What a subtitle replay on another server's title decides from the plan.
@MainActor
enum SharedSubtitleReplay {
    /// The subtitle on the picture: a native rendition, or one burned into it.
    static func selected(_ plan: SharedPlaybackPlan) -> Int? { plan.rawSubtitleIndex ?? plan.request.subtitleBurn }

    /// A forced track translates signs and foreign lines, so what was missed
    /// is not in it. A track the plan does not describe is taken as dialogue.
    static func showsDialogue(_ index: Int?, in subtitles: [SubtitleTrack]) -> Bool {
        guard let index else { return false }
        return !subtitles.contains { $0.index == index && PlayerController.isForcedSubtitle($0) }
    }

    /// The tracks the panel offers, which are the ones this player can draw.
    static func tracks(_ subtitles: [SubtitleTrack]) -> [SubtitleReplayTrack] {
        subtitles.filter(\.isNativeHLS).map {
            SubtitleReplayTrack(index: $0.index, language: PlayerController.languageCode($0.language),
                                forced: PlayerController.isForcedSubtitle($0), kind: .text)
        }
    }

    static func candidate(_ plan: SharedPlaybackPlan, preferredLanguage: String?) -> Int? {
        let facts = plan.decision.presentation
        let audio = facts.audio ?? []
        let chosen = plan.rawAudioIndex ?? facts.delivery?.audio
        let spoken = audio.first { $0.index == chosen } ?? audio.first(where: \.default)
        return SubtitleReplayRules.pick(tracks: tracks(facts.subtitles ?? []),
                                        preferred: PlayerController.languageCode(preferredLanguage),
                                        audio: PlayerController.languageCode(spoken?.language))
    }

    /// What to ask for when the replay's track goes. If the server will not
    /// put the old one back, the replay's own still has to go.
    static func restores(to replaced: Int?) -> [Int?] { replaced == nil ? [nil] : [replaced, nil] }
}

/// Shared delivery adapter. PlayerController owns the player, buffering and
/// recovery. Only shared decision, Start, progress and tuple binding live here.
///
/// One owned operation holds the player at a time — the Start, a control
/// exchange, a reopen — so a viewer action never races the attachment it acts
/// on, and `stop()` joins whatever is in flight before it releases B sessions.
/// Every B session this controller started and no longer plays is listed in
/// `unreleased` until its DELETE has been sent, including one whose release
/// was interrupted by `stop()` cancelling the operation.
@MainActor
final class SharedPlayerController: ObservableObject {
    private enum Operation {
        case start
        case remoteStart(SharedPlaybackPlan, () -> Bool, (CinemaRemoteOutcome) -> Void)
        case control(SharedControlIntent)
        case remoteControl(SharedControlIntent, () -> Bool, (CinemaRemoteOutcome) -> Void)
        case change(SharedDirectedChange, automatic: Bool = false)
        case recover(AVPlayerItem, PlaybackStallKind)
        case caption(SharedCaptionAsset, Int)
    }
    private let delivery: PlayerController
    var player: AVPlayer { delivery.player }
    private var source: SharedControlSource?
    @Published private(set) var reconnecting = false
    private weak var pressureItem: AVPlayerItem?
    private var previousRunwayMs: Int?
    private var reopenAfter: ContinuousClock.Instant?
    // A seek may move the incumbent during a replacement. Only the owner
    // of that replacement may start the next range, with the same selection.
    private struct Reopen {
        var seekMs: Int?
        var installed = false
    }
    private var replacement: Reopen?
    private var automatic = false
    private var steppedDown = false
    private weak var recoveryItem: AVPlayerItem?
    private var pendingRecovery: Task<Void, Never>?
    private var captionIntentSerial = 0
    let captions = SharedCaptionReadSession()
    /// Timelines read for this player's Source files, for its lifetime.
    private let dvActiveAreaCache = DVActiveAreaCache()
    /// The Source file's Level 5 timeline route through B, read under the
    /// same signed subject as its published captions.
    var captionHintSource: CaptionHintSource? {
        guard timeline.originExact, let client, let context = plan?.subject.context, context.reference != nil else { return nil }
        return CaptionHintSource(key: "shared:\(context.sourceKey)", cache: dvActiveAreaCache) { tag in
            try await client.dvActiveArea(context: context, ifNoneMatch: tag)
        }
    }
    private var captionObservation: AnyCancellable?
    private func observeCaptions() { captionObservation = captions.objectWillChange.sink { [weak self] in self?.objectWillChange.send() } }
    private let makeClient: () throws -> SharedDecisionClient
    init() { delivery = PlayerController(); makeClient = { try SharedDecisionClient() }; observeCaptions() }
    #if DEBUG
    private var beforeStopCleanup: (() async -> Void)?
    init(testConfiguration: URLSessionConfiguration, player: AVPlayer = AVPlayer(),
         beforeStopCleanup: (() async -> Void)? = nil) {
        delivery = PlayerController(player: player)
        makeClient = { try SharedDecisionClient(testConfiguration: testConfiguration) }
        self.beforeStopCleanup = beforeStopCleanup
        observeCaptions()
    }
    func waitForReplayWorkForTesting() async { await subtitleReplayWork?.value }

    // Exercise the post-commit path without constructing a second video decoder.
    func adoptForTesting(_ adoption: (plan: SharedPlaybackPlan, playback: SharedStartedPlayback), automatic: Bool) {
        self.automatic = automatic
        defer { self.automatic = false }
        adopt(adoption)
    }
    /// Inject only an already authenticated Start and its attached item. The
    /// caption/change operation and B control exchange remain production code.
    func seedCaptionPlaybackForTesting(plan: SharedPlaybackPlan, playback: SharedStartedPlayback,
                                       client: SharedDecisionClient, item: AVPlayerItem, observeItem: Bool = false) throws {
        self.plan=plan;self.playback = .hls(playback);self.client=client
        timeline = SharedPlaybackTimeline(vod: playback.start.response.vod,
            mediaOriginMs: playback.start.response.mediaOriginMs,
            startSeconds: playback.start.response.startSeconds, requestedStartMs: Int(plan.subject.resumeMs))
        var capabilities=Caps.controlCapabilities();capabilities.dualPlayerPreparation=false
        channel=try SharedControlChannel(playback:playback,clientInstanceId:clientInstanceId,capabilities:capabilities)
        lastPositionMs = Int(plan.subject.resumeMs)
        if observeItem { install(item, at: lastPositionMs) }
        else { player.replaceCurrentItem(with: item) }
        configureCaptions(plan,client:client)
        try beginReporting()
    }
    #endif
    @Published private(set) var playback: SharedStartedMedia?
    @Published private(set) var plan: SharedPlaybackPlan? {
        // The plan, its B control channel and its progress name one origin.
        didSet { originHold = plan == nil ? nil : (originHold ?? Session.shared.holdOrigin()) }
    }
    private var originHold: Session.OriginHold?
    @Published private(set) var failure: String?
    @Published private(set) var notice: String?
    @Published private(set) var starting = false
    @Published private(set) var busy = false
    @Published private(set) var playing = false
    @Published private(set) var statusSummary: String?
    private var client: SharedDecisionClient?
    private var channel: SharedControlChannel?
    /// Stable for this player; B's tuple is per session, this is per viewer.
    private let clientInstanceId = UUID().uuidString.lowercased()
    private var operation: Task<Void, Never>?
    private var operationSerial = 0
    private var networkOperationSerial: Int?
    private var stopCleanup: Task<Void, Never>?
    private var progressTask: Task<Void, Never>?
    private var unreleased: [SharedStartedMedia] = []
    private var timeObserver: Any?
    private var ticks = 0
    private var lastPositionMs = 0
    private var timeline = SharedPlaybackTimeline(vod: true, mediaOriginMs: 0, startSeconds: 0, requestedStartMs: 0)
    private var preparedTimeline = SharedPlaybackTimeline(vod: false, mediaOriginMs: 0, startSeconds: 0, requestedStartMs: 0)
    private var historyFrameObserved = false
    private var historyOutput: AVPlayerItemVideoOutput?
    private var authorizationObserver: UUID?
    private var closing = false
    /// Called once the title played to its natural end and its final watched
    /// beat and B release are done. The view decides whether a next Shared
    /// episode follows; this controller never starts another title itself.
    var onNaturalEnd: (() -> Void)?
    /// A prepared change is waiting for B's offer or priming B's successor
    /// beside the incumbent. A viewer action may still take the player back
    /// (the preparation settles `aborted`); never during the switch itself or
    /// its settlement.
    @Published private(set) var preparing = false
    private var preemptRequested = false
    private var preempting = false
    /// The Local M6 coordinator for the one live preparation.
    private var preparation: PreparedReplacementCoordinator?
    private var preparedPlayer: AVPlayer?
    private var preparedItem: AVPlayerItem?
    private var preparedOutput: AVPlayerItemVideoOutput?
    private var preparedFilmPositionMs = 0
    private var preparedSeekPending = false
    /// B's staged successor, bound to this player before it is primed. Until
    /// adopted it is not this player's session; `stop()` still ends it.
    private var preparedAdoption: (plan: SharedPlaybackPlan, playback: SharedStartedPlayback)?
    private var preparedFallbackOwed = false
    private var preparedSwapped = false
    private var preparedAlignment: (generation: Int, landed: Bool?) = (0, nil)

    var isDirect: Bool { playback?.isDirect == true }

    /// Held here, not in the view: a replay ends on the position and at the
    /// title's end whether or not anything is drawing it.
    @Published private(set) var subtitleReplay = SubtitleReplaySession()
    /// Where a replay's rewind is going, until the player has been moved.
    @Published private(set) var subtitleReplaySeekMs: Int?
    /// Outlives the replay until the track has been taken back.
    private var subtitleReplayLoan: SharedSubtitleLoan?
    /// The replay's subtitle changes, one after another.
    private var subtitleReplayWork: Task<Void, Never>?
    /// A viewer action or item recovery interrupted an unsettled change.
    private var preemptions = 0

    func start(_ plan: SharedPlaybackPlan) async {
        guard self.plan == nil, !closing else { return }
        self.plan = plan; starting = true
        player.appliesMediaSelectionCriteriaAutomatically = false
        authorizationObserver = Session.shared.observeAuthorizationChanges { [weak self] _ in
            Task { @MainActor in await self?.stop() }
        }.id
        await run(.start)
    }

    private func interruptChange() {
        preemptRequested = true
        preemptions += 1
        source?.interruptChange()
    }

    /// Apply the command first. The reporter coalesces demand independently.
    func control(_ intent: SharedControlIntent) async {
        if replacement != nil {
            _ = await performControl(intent)
            return
        }
        if preparing || source?.waitingForChange == true && preparation == nil {
            interruptChange()
            _ = await performControl(intent)
            return
        }
        await retireNetworkBeforePhysicalOperation()
        await run(.control(intent))
    }
    private(set) var remoteRetryRequiresPreparation = false
    var remoteStartAvailable: Bool { !closing && !busy && plan == nil }
    // A visible stopped/ended owner still admits idempotent Stop and exit.
    var remoteStopAvailable: Bool { true }
    func startRemote(_ plan: SharedPlaybackPlan, permit: @escaping () -> Bool) async -> CinemaRemoteOutcome {
        guard remoteStartAvailable, permit() else { return .unavailable }
        self.plan = plan; starting = true
        player.appliesMediaSelectionCriteriaAutomatically = false
        authorizationObserver = Session.shared.observeAuthorizationChanges { [weak self] _ in Task { @MainActor in await self?.stop() } }.id
        var result: CinemaRemoteOutcome = .unavailable
        await run(.remoteStart(plan, permit, { result = $0 }), network: true)
        starting = false
        if result != .applied, !closing, playback == nil,
           self.plan?.request.requestId == plan.request.requestId {
            self.plan = nil
            remoteRetryRequiresPreparation = true
            failure = "Shared playback could not be confirmed. Press Play to prepare this file again."
            if let authorizationObserver { Session.shared.removeAuthorizationObserver(authorizationObserver); self.authorizationObserver = nil }
        } else if result == .applied {
            remoteRetryRequiresPreparation = false
            failure = nil
        }
        return result
    }
    var remoteTransportAvailable: Bool { !closing && playback != nil && !busy && failure == nil }
    func cancelNetworkControl() {
        guard networkOperationSerial == operationSerial else { return }
        operation?.cancel()
    }
    private func retireNetworkBeforePhysicalOperation() async {
        guard networkOperationSerial == operationSerial, let pending = operation else { return }
        pending.cancel()
        await pending.value
    }
    /// Uses the incumbent operation owner and B control channel. A network
    /// request never preempts unrelated preparation or creates another renderer.
    func controlRemote(_ intent: SharedControlIntent, permit: @escaping () -> Bool) async -> CinemaRemoteOutcome {
        guard intent == .play || intent == .pause, remoteTransportAvailable, permit() else { return .unavailable }
        var result: CinemaRemoteOutcome = .unavailable
        await run(.remoteControl(intent, permit, { result = $0 }), network: true)
        return result
    }

    /// Quality, audio or subtitle. B declines a directed change on a shared
    /// session with `preparation: "none"`, and the answer is a fresh Start.
    func change(_ change: SharedDirectedChange) async {
        if change.subtitleIndex != nil || change.audioIndex != nil { captionIntentSerial += 1 }
        await retireNetworkBeforePhysicalOperation(); await run(.change(change))
    }

    func selectCaption(_ asset: SharedCaptionAsset) async {
        captionIntentSerial += 1
        let intent = captionIntentSerial
        await retireNetworkBeforePhysicalOperation()
        guard intent == captionIntentSerial else { return }
        await run(.caption(asset, intent))
    }
    func useLocalCaptionOutput() { player.allowsExternalPlayback=false }
    private func performCaptionSelection(_ asset: SharedCaptionAsset, intent: Int) async {
        guard intent == captionIntentSerial, let initialPlan = plan else { return }
        let owner = operationSerial, source = initialPlan.subject.context.sourceKey
        let burned = initialPlan.request.subtitleBurn != nil
        let incumbent = player.currentItem
        guard !player.isExternalPlaybackActive else { notice="Return playback to this device to display published captions.";return }
        if plan?.request.subtitleBurn != nil { await performChange(SharedDirectedChange(subtitleIndex:.some(nil))) }
        guard !closing,!Task.isCancelled,intent == captionIntentSerial,owner == operationSerial,!preemptRequested,
              let acceptedPlan=plan,acceptedPlan.subject.context.sourceKey == source,let item=player.currentItem else { return }
        guard acceptedPlan.request.subtitleBurn == nil,
              !burned || (item !== incumbent && acceptedPlan.rawSubtitleIndex == nil) else {
            notice="Captions were not selected because subtitle removal did not attach. Try again after the stream change finishes."
            return
        }
        if let group=try? await item.asset.loadMediaSelectionGroup(for:.legible) {
            guard !closing,!Task.isCancelled,intent == captionIntentSerial,owner == operationSerial,!preemptRequested,player.currentItem===item else { return }
            item.select(nil,in:group)
        }
        guard intent == captionIntentSerial,!closing,!Task.isCancelled,!preemptRequested,player.currentItem===item else { return }
        captions.choose(asset)
        if captions.selected != nil { player.allowsExternalPlayback=false }
    }
    private func configureCaptions(_ plan: SharedPlaybackPlan,client: SharedDecisionClient) {
        let key=plan.subject.context.sourceKey
        let tracks=plan.decision.presentation.audio ?? []
        let ordinal=plan.rawAudioIndex ?? plan.decision.presentation.delivery?.audio ?? tracks.first(where: { $0.default })?.index ?? (tracks.count==1 ? tracks.first?.index : nil)
        captions.configure(client:client,context:plan.subject.context,audio:ordinal,
            clock:{ [weak self] in self?.currentPositionMs() ?? 0 },
            base:{ [weak self] in self?.timeline.mediaOriginMs ?? 0 },
            current:{ [weak self] in self?.closing==false && self?.plan?.subject.context.sourceKey==key })
    }

    func currentPositionMs() -> Int { positionMs().map { Int($0) } ?? lastPositionMs }

    private func run(_ op: Operation, network: Bool = false) async {
        guard !closing else { return }
        if network && operation != nil { return }
        if let current = operation {
            // Only a preparation that has not reached its switch yields, and
            // only to one waiting action: it settles `aborted` and returns.
            guard preparing, !preempting else { return }
            preempting = true
            interruptChange()
            await current.value
            preempting = false
            guard operation == nil, !closing else { return }
        }
        operationSerial += 1
        let serial = operationSerial
        networkOperationSerial = network ? serial : nil
        busy = true; preemptRequested = false
        let task = Task {
            await self.perform(op)
            if self.operationSerial == serial, !self.closing { self.operation = nil; self.busy = false; self.networkOperationSerial = nil }
        }
        operation = task
        await task.value
    }

    private func perform(_ op: Operation) async {
        switch op {
        case .start: await performStart()
        case .remoteStart(let plan, let permit, let complete):
            do {
                guard permit(), !closing, !Task.isCancelled else { complete(.unavailable); return }
                let client = try makeClient(); self.client = client
                try await attach(plan, client: client, predecessor: nil, permit: permit)
                complete(playing ? .applied : .unavailable)
            } catch { complete(.unavailable) }
        case .control(let intent): _ = await performControl(intent)
        case .remoteControl(let intent, let permit, let complete): complete(await performControl(intent, permit: permit))
        case .change(let change, let automatic):
            self.automatic = automatic
            defer { self.automatic = false }
            await performChange(change)
        case .recover(let item, let kind):
            guard player.currentItem === item, !closing else { return }
            let position = lastPositionMs
            switch delivery.deliveryRecovery(for: kind, at: position) {
            case .reopen:
                await reopen(at: position, change: nil)
                guard !closing else { return }
                let attached = player.currentItem !== item
                delivery.resolvedSharedReopen(at: position, attached: attached)
                if !attached { recoveryItem = nil }
            case .stop: recoveryExhausted()
            }
        case .caption(let asset, let intent): await performCaptionSelection(asset, intent: intent)
        }
    }

    private func performStart() async {
        guard let plan else { return }
        do {
            let client = try makeClient(); self.client = client
            try await attach(plan, client: client, predecessor: nil)
        } catch {
            if !closing, !(error is CancellationError) { failure = error.localizedDescription }
        }
        starting = false
    }

    /// Start `plan`, put its media on the renderer at the plan's position, and
    /// only then release `predecessor`. A failed successor leaves the
    /// predecessor attached and serving.
    private func attach(_ plan: SharedPlaybackPlan, client: SharedDecisionClient,
                        predecessor: SharedStartedMedia?, permit: (() -> Bool)? = nil) async throws {
        if closing || Task.isCancelled || permit?() == false { throw CancellationError() }
        // The initial Start carries the viewer's start clock and re-posts the
        // same request on B's typed "not yet", as Local's create does. A
        // reopen or change keeps one attempt: its predecessor still plays.
        let media: SharedStartedMedia
        if predecessor == nil {
            media = try await SharedStartRetry.run {
                if closing || Task.isCancelled || permit?() == false { throw CancellationError() }
                return try await client.startMedia(context: plan.subject.context, request: plan.request)
            }
        } else {
            media = try await client.startMedia(context: plan.subject.context, request: plan.request)
        }
        let url: URL
        var nextChannel: SharedControlChannel?
        do {
            try Task.checkCancellation()
            guard !closing, permit?() ?? true else { throw CancellationError() }
            switch media {
            case .hls(let started):
                url = try client.playlistURL(playback: started)
                let measured = Caps.controlCapabilities()
                var capabilities = Caps.controlCapabilities(
                    hevc: plan.caps.video.contains { $0.codec == "hevc" },
                    av1: plan.caps.video.contains { $0.codec == "av1" },
                    displayHDR: plan.caps.display.hdr,
                    dolbyVision: plan.caps.display.dolbyVision,
                    dualPlayerPreparation: measured.dualPlayerPreparation)
                // The same Developer switch Local reads. A source without video
                // has no frame to prove a switch with, so it keeps the reopen.
                capabilities.dualPlayerPreparation = capabilities.dualPlayerPreparation
                    && plan.decision.presentation.source?.videoCodec != nil
                nextChannel = try SharedControlChannel(playback: started, clientInstanceId: clientInstanceId,
                                                       capabilities: capabilities)
            case .direct(let direct):
                url = try client.directURL(direct)
            }
        } catch {
            unreleased.append(media)
            let cleanup = Task { await self.releaseUnreleased(client) }
            await cleanup.value
            throw error
        }
        // The returned B session must be released if its exact permit retired;
        // it must never attach to a replacement native renderer owner.
        if let permit, !permit() || closing || Task.isCancelled {
            let cleanup = Task { try? await client.end(media: media) }
            await cleanup.value
            throw CancellationError()
        }
        let nextTimeline: SharedPlaybackTimeline
        if case .hls(let started) = media {
            let response = started.start.response
            nextTimeline = SharedPlaybackTimeline(vod: response.vod, mediaOriginMs: response.mediaOriginMs,
                startSeconds: response.startSeconds, requestedStartMs: Int(plan.subject.resumeMs))
        } else {
            nextTimeline = SharedPlaybackTimeline(vod: true, mediaOriginMs: 0, startSeconds: 0, requestedStartMs: 0)
        }
        let resume = replacement?.seekMs ?? Int(plan.subject.resumeMs)
        if !nextTimeline.wholeTitle, resume != Int(plan.subject.resumeMs) {
            // No seekable window has been established for this range. Retire
            // the obsolete Start without ever displaying it or reporting on it.
            unreleased.append(media)
            await releaseUnreleased(client)
            return
        }
        replacement?.seekMs = nil
        replacement?.installed = true
        // Direct play reads the signed alias with no account header.
        let item = ServerTrust.playerItem(url: url)
        historyFrameObserved = false
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: nil)
        item.add(output); historyOutput = output
        source?.stop()
        source = nil
        self.plan = plan; playback = media; channel = nextChannel
        timeline = nextTimeline
        install(item, at: resume)
        configureCaptions(plan,client:client)
        statusSummary = nil; reconnecting = false; notice = nil
        if let predecessor { unreleased.append(predecessor) }
        lastPositionMs = resume
        let attachMs = timeline.itemPositionMs(filmPositionMs: resume)
        if attachMs > 0 {
            await player.seek(to: CMTime(seconds: Double(attachMs) / 1000, preferredTimescale: 1000),
                              toleranceBefore: .zero, toleranceAfter: .zero)
        }
        await applySubtitle(plan, item: item, permit: permit)
        let release = Task { await self.releaseUnreleased(client) }
        await release.value
        guard !closing, player.currentItem === item else { return }
        if let permit, !permit() || Task.isCancelled {
            player.pause(); playing = false
            // This session is owned but was never allowed to start rendering.
            let cleanup = Task { try? await client.end(media: media) }
            await cleanup.value
            if player.currentItem === item { player.replaceCurrentItem(with: nil); playback = nil; channel = nil }
            throw CancellationError()
        }
        // Only an initial Start implies Play. A replacement inherits the
        // latest demand, including a Pause during the decision or Start.
        if predecessor == nil { playing = true }
        delivery.setSharedPlaying(playing)
        try beginReporting()
        installTimeObserver()
    }

    /// DELETE every B session this controller holds but no longer plays. An
    /// interrupted DELETE stays listed for `stop()`.
    private func releaseUnreleased(_ client: SharedDecisionClient) async {
        while let media = unreleased.first {
            try? await client.end(media: media)
            if Task.isCancelled { return }
            unreleased.removeFirst()
        }
    }

    private func applySubtitle(_ plan: SharedPlaybackPlan, item: AVPlayerItem, permit: (() -> Bool)? = nil) async {
        guard let group = try? await item.asset.loadMediaSelectionGroup(for: .legible),
              !closing, permit?() ?? true, player.currentItem === item else { return }
        _ = PlayerController.selectNativeSubtitle(captions.selected == nil ? plan.rawSubtitleIndex : nil, tracks: plan.decision.presentation.subtitles ?? [],
                                              in: group, of: item)
    }

    private func beginReporting() throws {
        source?.stop()
        source = nil
        guard case .hls(let started)? = playback, let channel, let client, let plan else { return }
        source = try SharedControlSource(channel: channel, playback: started, client: client, plan: plan,
            observe: { [weak self] in self?.sample() },
            connection: { [weak self] reconnecting in self?.reconnecting = reconnecting },
            terminal: { [weak self] in self?.recoveryExhausted() })
    }

    func recoveryExhausted() {
        guard !closing else { return }
        failure = "This Shared session ended."
        reconnecting = false
        _ = beginStop()
    }

    private func performControl(_ intent: SharedControlIntent, permit: (() -> Bool)? = nil) async -> CinemaRemoteOutcome {
        guard !closing, !Task.isCancelled, permit?() ?? true, playback != nil else { return .unavailable }
        notice = nil
        let incumbent = source
        await applyRenderer(intent)
        guard !closing, !Task.isCancelled, permit?() ?? true else { return .unavailable }
        // A replacement already published its own current position on attach.
        if source === incumbent { source?.transportChanged(intent) }
        return .applied
    }

    private func performChange(_ change: SharedDirectedChange) async {
        guard let media = playback, let client, let plan else { return }
        if !automatic, change.quality != nil { steppedDown = false }
        let captionWasSelected = captions.selected != nil
        if change.subtitleIndex != nil || change.audioIndex != nil {
            captions.deselect(); player.allowsExternalPlayback = true
        }
        notice = nil
        switch media {
        case .direct:
            // Raw bytes have no rendition to change: any real change is a
            // fresh session, which leaves direct play for copy or encoded HLS.
            guard (change.quality ?? plan.rawQuality) != plan.rawQuality
                    || (change.audioIndex ?? plan.rawAudioIndex) != plan.rawAudioIndex
                    || (change.subtitleIndex ?? plan.rawSubtitleIndex) != plan.rawSubtitleIndex else {
                if captionWasSelected,let item=player.currentItem { await applySubtitle(plan,item:item) }
                return
            }
            await reopen(at: currentPositionMs(), change: change)
        case .hls(let started):
            guard let channel, let source else { return }
            do {
                let selection = try plan.directedSelection(change)
                let frozen = try plan.frozenControlSelection()
                guard selection != frozen else {
                    if captionWasSelected,let item=player.currentItem { await applySubtitle(plan,item:item) }
                    return
                }
                if channel.prepares {
                    try await prepareChange(change, selection: selection, frozen: frozen, playback: started, client: client)
                    return
                }
                defer { source.restore() }
                let outcome = try await source.exchange(selection).outcome
                // B never carries a Source successor, so an evaluated answer is
                // a decline: reopen at once, at the position sampled when it
                // arrived. Absence is never a decline.
                switch SharedControlStep.afterChange(outcome, playing: playing) {
                case .reopen: await reopen(at: currentPositionMs(), change: change)
                default:
                    if case .accepted = outcome { notice = "This change is not available for this Shared title." }
                    else { notice = "The Shared server did not accept this change. Try again." }
                }
            } catch is CancellationError {
            } catch {
                notice = error.localizedDescription
            }
        }
    }

    private func applyRenderer(_ intent: SharedControlIntent) async {
        switch intent {
        case .play: delivery.setSharedPlaying(true); playing = true
        case .pause: delivery.setSharedPlaying(false); playing = false; lastPositionMs = currentPositionMs()
        case .seek(let ms):
            replacement?.seekMs = max(0, ms)
            captions.mediaChanged(seekTo: max(0,ms))
            let ranges = player.currentItem?.seekableTimeRanges.compactMap { value -> ClosedRange<Int>? in
                let range = value.timeRangeValue
                let start = range.start.seconds * 1000, end = CMTimeRangeGetEnd(range).seconds * 1000
                guard start.isFinite, end.isFinite, start >= 0, end >= start else { return nil }
                return Int(start)...Int(end)
            } ?? []
            switch PlayerController.seekRoute(targetMs: max(0, ms), baseMs: timeline.mediaOriginMs,
                usesDirectTimeline: playback?.isDirect == true, isVOD: timeline.wholeTitle,
                isChangingStream: false, seekableRangesMs: ranges) {
            case .native(let itemMs):
                // Once installed, this is already the destination player.
                if replacement?.installed == true { replacement?.seekMs = nil }
                let target = CMTime(value: CMTimeValue(itemMs), timescale: 1000)
                if subtitleReplaySeekMs == ms {
                    // Replay samples the landed position before borrowing a track.
                    // Wait for the local seek only, never for a control reply.
                    await player.seek(to: target, toleranceBefore: .zero, toleranceAfter: .zero)
                } else {
                    player.seek(to: target, toleranceBefore: .zero, toleranceAfter: .zero) { _ in }
                }
            case .reopen:
                guard replacement == nil else { return }
                await reopen(at: max(0, ms), change: nil)
            }
            lastPositionMs = currentPositionMs()
            observeSubtitleReplayPosition()
        }
    }

    /// A fresh shared Start of the same file at `positionMs` with no lineage
    /// fields, under the same playback id. The ordered watch order is keyed by
    /// the Source item, so the next beat continues the sequence on the new B
    /// session. The predecessor is released once the new one is attached; B
    /// also supersedes it when the new session publishes.
    private func reopen(at positionMs: Int, change: SharedDirectedChange?) async {
        guard let plan, let client, playback != nil, replacement == nil else { return }
        replacement = Reopen()
        defer { replacement = nil }
        await progressTask?.value
        do {
            let quality = change?.quality ?? plan.rawQuality
            let audio = change?.audioIndex ?? plan.rawAudioIndex
            let subtitle = change?.subtitleIndex ?? plan.request.subtitleBurn ?? plan.rawSubtitleIndex
            // A reopen always carries the admitted display, which supplies the peak
            // (even an unknown one), so the setting is never consulted here.
            let decided = try await client.decision(context: plan.subject.context,
                selection: PrePlaySelection(audioIndex: audio, subtitleIndex: subtitle ?? PrePlaySelection.subtitleOff),
                quality: quality, displayPeak: .auto, admittedDisplay: plan.caps.display)
            // A new Start is needed only for a newer seek outside the
            // available range. Coalesce presses across each server await.
            repeat {
                guard !closing, !Task.isCancelled, let predecessor = playback else { return }
                let target = replacement?.seekMs ?? max(0, positionMs)
                replacement = Reopen()
                let subject = SharedPlaybackSubject(context: plan.subject.context, title: plan.subject.title,
                                                    resumeMs: Int64(target), watchSequence: plan.subject.watchSequence)
                let next = try SharedPlaybackPlan.make(subject: subject, decision: decided.decision, caps: decided.caps,
                    quality: quality, audioIndex: audio, subtitleIndex: subtitle, playbackId: plan.request.playbackId)
                try await attach(next, client: client, predecessor: predecessor)
            } while replacement?.seekMs != nil
        } catch is CancellationError {
        } catch APIError.http(let status) where [401, 403, 410].contains(status) {
            recoveryExhausted()
        } catch APIError.refused(let status, _, _, _) where status == 410 {
            recoveryExhausted()
        } catch let failure as ControlTransportError where failure.code == "sharing_source_reconnecting" {
            reconnecting = true
            if case .retry(let delay) = SharedControlChannel.classify(failure) {
                reopenAfter = .now.advanced(by: .milliseconds(delay))
            }
        } catch {
            notice = "This Shared change could not start: \(error.localizedDescription)"
        }
    }

    private var downloadBps: Int64? {
        guard let event = player.currentItem?.accessLog()?.events.last else { return nil }
        return PlayerController.observedDownloadBps(fromObservedBitrate: event.observedBitrate)
    }

    /// Only Auto can ask for a voluntary step. A failed preparation leaves
    /// the incumbent playing. A manual change always supersedes this one.
    private func considerStepDown() {
        guard !busy, !closing, !reconnecting, playing, channel?.prepares == true,
              let plan,
              case .hls(let started)? = playback, let item = player.currentItem,
              pressureItem !== item, let event = item.accessLog()?.events.last else { return }
        let start = started.start.response
        let source = plan.decision.presentation.source
        let current = [start.height, plan.request.height, source?.height].compactMap { $0 }.first { $0 > 0 }
        guard let current else { return }
        let ladder = start.ladder ?? plan.decision.presentation.ladder ?? []
        let average = plan.request.copy == true ? Double(source?.bitrate ?? 0)
            : Double(ladder.first { $0.height == current }?.totalKbps ?? 0) * 1_000
        let sample = sample()
        let runway = sample.bufferedThroughMs - sample.positionMs
        defer { previousRunwayMs = runway }
        guard let quality = automaticStepDown(height: current, streamBps: average, peakBps: event.indicatedBitrate,
            downloadBps: sample.downloadBps, runwayMs: runway,
            ladder: ladder) else { return }
        pressureItem = item
        Task { [weak self, weak item] in
            guard let self, let item, self.player.currentItem === item, self.playing, !self.busy,
                  self.allowsAutomaticStepDown else { return }
            await self.run(.change(SharedDirectedChange(quality: quality), automatic: true))
        }
    }

    private var allowsAutomaticStepDown: Bool { plan?.rawQuality == .auto || steppedDown }

    func automaticStepDown(height: Int, streamBps: Double, peakBps: Double, downloadBps: Int64?,
                           runwayMs: Int, ladder: [QualityRung]) -> PlaybackQuality? {
        guard allowsAutomaticStepDown else { return nil }
        return Self.stepDown(height: height, streamBps: streamBps, peakBps: peakBps, downloadBps: downloadBps,
                             runwayMs: runwayMs, previousRunwayMs: previousRunwayMs, ladder: ladder)
    }

    static func stepDown(height: Int, streamBps: Double, peakBps: Double = 0, downloadBps: Int64?,
                         runwayMs: Int, previousRunwayMs: Int? = nil, ladder: [QualityRung]) -> PlaybackQuality? {
        guard runwayMs > 0, let downloadBps, downloadBps > 0 else { return nil }
        // BANDWIDTH can be a peak well above the sustained rate. Only use
        // it without an average when the incumbent is losing runway too.
        if streamBps.isFinite && streamBps > 0 {
            guard Double(downloadBps) < streamBps else { return nil }
        } else {
            guard peakBps.isFinite, Double(downloadBps) < peakBps,
                  let previousRunwayMs, runwayMs < previousRunwayMs else { return nil }
        }
        let lower = ladder.filter { $0.height < height && $0.totalKbps > 0 &&
            PlaybackQuality(rawValue: String($0.height)) != nil }.sorted { $0.height > $1.height }
        if let rung = lower.first(where: { $0.totalKbps <= downloadBps / 1_000 }) ?? lower.last {
            return PlaybackQuality(rawValue: String(rung.height))
        }
        guard ladder.isEmpty else { return nil }
        return PlaybackQuality.allCases.first { ($0.rungHeight ?? .max) < height }
    }

    private func sample() -> SharedRendererSample {
        let position = currentPositionMs()
        var from: Int?, through = position
        if let item = player.currentItem {
            for value in item.loadedTimeRanges {
                let range = value.timeRangeValue
                let start = Double(timeline.mediaOriginMs) + range.start.seconds * 1000
                let end = Double(timeline.mediaOriginMs) + CMTimeRangeGetEnd(range).seconds * 1000
                guard start.isFinite, end.isFinite, start <= Double(position), end >= Double(position) else { continue }
                from = max(0, Int(start.rounded(.down))); through = max(position, Int(end.rounded(.down)))
            }
        }
        return SharedRendererSample(positionMs: position, bufferedFromMs: from, bufferedThroughMs: through,
                                    playing: playing, downloadBps: downloadBps)
    }

    private func install(_ item: AVPlayerItem, at position: Int) {
        recoveryItem = nil
        pressureItem = nil
        previousRunwayMs = nil
        reopenAfter = nil
        delivery.attachShared(item, position: position, growing: !timeline.wholeTitle,
                              poll: { [weak self] in self?.observeSupply() }, onEnd: { [weak self, weak item] in
            guard let self, let item else { return }
            let duration = self.playback.flatMap { self.durationMs($0) }.map(Int.init)
            if self.timeline.reachedTitleEnd(filmPositionMs: self.currentPositionMs(), durationMs: duration) {
                let cleanup = self.beginStop(watched: true)
                Task { await cleanup.value; self.onNaturalEnd?() }
            } else {
                self.recover(item, kind: .delivery)
            }
        }, onFailure: { [weak self, weak item] in
            if let item { self?.recover(item, kind: .delivery) }
        })
    }

    private func recover(_ item: AVPlayerItem, kind: PlaybackStallKind) {
        guard !closing, player.currentItem === item, recoveryItem !== item else { return }
        if let reopenAfter, ContinuousClock.now < reopenAfter { return }
        recoveryItem = item
        if preparing || source?.waitingForChange == true && preparation == nil { interruptChange() }
        pendingRecovery = Task { [weak self] in
            guard let self else { return }
            while let current = self.operation, !self.closing { await current.value }
            guard !self.closing, self.player.currentItem === item else { return }
            await self.run(.recover(item, kind))
        }
    }

    private func observeSupply() {
        observeSupply(position: currentPositionMs(), status: player.timeControlStatus, now: ProcessInfo.processInfo.systemUptime)
    }

    func observeSupply(position: Int, status: AVPlayer.TimeControlStatus, now: TimeInterval) {
        guard !closing, let item = player.currentItem else { return }
        if let event = delivery.sampleSharedSupply(position: position, playing: playing && (!busy || preparing),
                                                   status: status, now: now) {
            switch event.action {
            case .nudge: delivery.applyStallRecoveryNudge()
            case .reopen: recover(item, kind: event.kind)
            case .none: break
            }
        }
    }

    private func installTimeObserver() {
        guard timeObserver == nil else { return }
        timeObserver = player.addPeriodicTimeObserver(forInterval: CMTime(seconds: 1, preferredTimescale: 1000), queue: .main) { [weak self] _ in
            Task { @MainActor in
                guard let self, let position = self.positionMs() else { return }
                if !self.historyFrameObserved, let output = self.historyOutput {
                    let time = output.itemTime(forHostTime: ProcessInfo.processInfo.systemUptime)
                    if time.isValid, output.hasNewPixelBuffer(forItemTime: time),
                       output.copyPixelBuffer(forItemTime: time, itemTimeForDisplay: nil) != nil {
                        self.historyFrameObserved = true
                    }
                }
                guard !self.closing, self.player.currentItem?.status != .failed else { return }
                self.lastPositionMs = Int(position)
                self.source?.publish()
                self.considerStepDown()
                self.captions.mediaChanged()
                self.observeSubtitleReplayPosition()
                self.ticks += 1
                if self.ticks % 10 == 0 { self.reportProgress() }
            }
        }
    }

    private func positionMs() -> Int64? {
        let value = player.currentTime().seconds * 1000
        guard value.isFinite, value >= 0, value <= 9_007_199_254_740_991 else { return nil }
        return Int64(timeline.filmPositionMs(itemPositionMs: Int(value.rounded(.down))))
    }

    private func durationMs(_ media: SharedStartedMedia) -> Int64? {
        if let duration = media.durationMs { return duration }
        let seconds = player.currentItem?.duration.seconds ?? .nan
        guard seconds.isFinite, seconds >= 0 else { return nil }
        return Int64((seconds * 1000).rounded(.down))
    }

    private func reportProgress() {
        guard !closing, historyFrameObserved, progressTask == nil, operation == nil, let client, let media = playback, let plan,
              let position = positionMs() else { return }
        let duration = durationMs(media)
        progressTask = Task { [weak self] in
            _ = try? await client.orderedProgress(media: media, initialWatchSequence: plan.subject.watchSequence,
                                                  positionMs: position, durationMs: duration)
            // Status belongs to the playback it was read for: a reopen in
            // between makes the answer stale, and direct play has none.
            if case .hls(let started) = media, self?.closing == false {
                do {
                    let status = try await client.status(playback: started)
                    if self?.playback?.sessionId == started.start.response.sessionId { self?.statusSummary = status.summary }
                } catch let error as ControlTransportError where self?.playback?.sessionId == started.start.response.sessionId {
                    if case .ended = SharedControlChannel.classify(error) { self?.recoveryExhausted() }
                    else if error.code == "sharing_source_reconnecting" { self?.reconnecting = true }
                } catch {}
            }
            self?.progressTask = nil
        }
    }

    /// Local stop is synchronous; owned resource cleanup survives dismissal,
    /// command-credit expiry and cancellation of the caller awaiting its result.
    @discardableResult
    func beginStop(watched: Bool = false) -> Task<Void, Never> {
        if let stopCleanup { return stopCleanup }
        closing = true
        // The session goes with the title. A track still on loan is remembered
        // so that a retried start does not ask for it.
        subtitleReplayWork?.cancel()
        subtitleReplay.reset(); subtitleReplaySeekMs = nil
        captions.retire()
        player.pause(); playing = false
        if let timeObserver { player.removeTimeObserver(timeObserver); self.timeObserver = nil }
        source?.stop()
        source = nil
        delivery.detachShared()
        if let authorizationObserver { Session.shared.removeAuthorizationObserver(authorizationObserver); self.authorizationObserver = nil }
        operation?.cancel()
        let cleanup = Task { @MainActor in await self.finishStop(watched: watched) }
        stopCleanup = cleanup
        return cleanup
    }

    func stop(watched: Bool = false) async { await beginStop(watched: watched).value }

    private func finishStop(watched: Bool) async {
        #if DEBUG
        await beforeStopCleanup?()
        #endif
        if let operation { await operation.value }
        operation = nil; busy = false; preparing = false
        discardPreparedSuccessor(); preparation = nil
        await progressTask?.value
        if let client, let media = playback, let plan {
            if historyFrameObserved, let position = positionMs() {
                let duration = durationMs(media)
                let result = try? await client.orderedProgress(media: media, initialWatchSequence: plan.subject.watchSequence,
                    positionMs: position, durationMs: duration, watched: watched)
                if result == .previousBeatAcknowledged {
                    _ = try? await client.orderedProgress(media: media, initialWatchSequence: plan.subject.watchSequence,
                        positionMs: position, durationMs: duration, watched: watched)
                }
            }
            player.replaceCurrentItem(with: nil)
            unreleased.append(media)
        }
        // A staged successor this player never adopted is ended too: after a
        // commit whose answer was lost, it may be the session B now serves.
        if let staged = preparedAdoption?.playback { unreleased.append(.hls(staged)); preparedAdoption = nil }
        if let client { await releaseUnreleased(client) }
        player.replaceCurrentItem(with: nil); historyOutput = nil; playback = nil; channel = nil; statusSummary = nil
        originHold = nil
    }
}

// MARK: - Subtitle replay ("What was that?")

extension SharedPlayerController {
    /// Go back about 30 seconds from `positionMs` and show subtitles until
    /// playback is back there. False when there is nothing to replay.
    /// `choosingSubtitles` is a choice of the viewer's that has not landed yet.
    func startSubtitleReplay(positionMs: Int, preferredLanguage: String?, choosingSubtitles: Bool = false) -> Bool {
        guard !closing, playback != nil, failure == nil, let plan else { return false }
        // A track still on loan is not the viewer's: what they have is what it replaced.
        let theirs: Int? = subtitleReplayLoan.map { $0.replaced } ?? SharedSubtitleReplay.selected(plan)
        let begin = subtitleReplay.begin(
            positionMs: positionMs,
            captionsOn: choosingSubtitles || captions.selected != nil
                || SharedSubtitleReplay.showsDialogue(theirs, in: plan.decision.presentation.subtitles ?? []),
            candidate: SharedSubtitleReplay.candidate(plan, preferredLanguage: preferredLanguage),
            // There is no cue file for another server's track, so no snap.
            cues: nil)
        guard let start = begin.seekToMs, let origin = subtitleReplay.state?.originMs else { return false }
        subtitleReplaySeekMs = start
        if let track = begin.enableTrack { subtitleReplayLoan = SharedSubtitleLoan(track: track, replaced: theirs) }
        // The rewind is a press like any other and takes the player back from a
        // preparation. The subtitle change that follows it does not.
        let rewind = Task { await self.rewindForSubtitleReplay(to: start, origin: origin) }
        queueSubtitleReplayWork {
            await rewind.value
            await self.lendSubtitleReplayTrack()
        }
        return true
    }

    /// The viewer chose a subtitle setting. Call it as they choose, before the
    /// change is made: from here on the subtitles are theirs.
    func viewerChoseSubtitles() {
        subtitleReplay.userChangedSubtitles()
        subtitleReplayLoan = nil
    }

    /// The viewer chose captions made from the soundtrack. Those are drawn over
    /// the picture and leave the plan as it is, so a track still on loan goes
    /// first, to Off: left in the plan, the next reopen would put it on again.
    func viewerChoseMadeCaptions() async {
        subtitleReplay.userChangedSubtitles()
        guard let loan = subtitleReplayLoan else { return }
        subtitleReplayLoan = SharedSubtitleLoan(track: loan.track, replaced: nil)
        queueSubtitleReplayWork { await self.takeBackSubtitleReplayTrack() }
        await subtitleReplayWork?.value
    }

    /// A retried start asks for the plan's tracks, which may include one a
    /// replay only borrowed.
    func keepingViewerSubtitles(_ from: SharedPlaybackContinuation) -> SharedPlaybackContinuation {
        guard let loan = subtitleReplayLoan, let plan, SharedSubtitleReplay.selected(plan) == loan.track else { return from }
        var kept = from
        kept.ask = SharedPlaybackAsk(selection: PrePlaySelection(audioIndex: from.ask.selection.audioIndex,
                                                                 subtitleIndex: loan.replaced ?? PrePlaySelection.subtitleOff),
                                     quality: from.ask.quality)
        return kept
    }

    private func rewindForSubtitleReplay(to start: Int, origin: Int) async {
        await EncoreSharedIntents.ready(self)
        guard !closing else { return }
        await control(.seek(targetMs: start))
        guard !closing, subtitleReplaySeekMs == start else { return }
        subtitleReplaySeekMs = nil
        // A rewind that did not move the player leaves nothing to replay.
        if currentPositionMs() >= origin { endSubtitleReplay(); return }
        if !playing {
            await EncoreSharedIntents.ready(self)
            if !closing { await control(.play) }
        }
    }

    /// The position moved. While the title plays, that alone ends a replay.
    private func observeSubtitleReplayPosition() {
        guard !closing, subtitleReplay.isActive, let position = positionMs() else { return }
        var session = subtitleReplay
        let result = session.position(Int(position))
        if session != subtitleReplay { subtitleReplay = session }
        if result.disableSubtitles { queueSubtitleReplayWork { await self.takeBackSubtitleReplayTrack() } }
    }

    private func endSubtitleReplay() {
        subtitleReplay.reset()
        queueSubtitleReplayWork { await self.takeBackSubtitleReplayTrack() }
    }

    private func queueSubtitleReplayWork(_ work: @escaping @MainActor () async -> Void) {
        let earlier = subtitleReplayWork
        subtitleReplayWork = Task {
            await earlier?.value
            if !Task.isCancelled { await work() }
        }
    }

    private func lendSubtitleReplayTrack() async {
        guard let loan = subtitleReplayLoan else { return }
        func owed() -> Bool { subtitleReplayLoan == loan && subtitleReplay.state?.subtitles == .temporary }
        guard owed() else { return }
        if await changeSubtitlesForReplay(to: loan.track, while: owed) { return }
        guard owed() else { return }
        subtitleReplay.enableFailed()
        subtitleReplayLoan = nil
    }

    private func takeBackSubtitleReplayTrack() async {
        guard let loan = subtitleReplayLoan else { return }
        // A newer replay may want the same track, and the viewer may have chosen.
        func owed() -> Bool { subtitleReplayLoan == loan && subtitleReplay.state?.subtitles != .temporary }
        for index in SharedSubtitleReplay.restores(to: loan.replaced) {
            guard owed(), let plan, SharedSubtitleReplay.selected(plan) == loan.track else { break }
            if await changeSubtitlesForReplay(to: index, while: owed) { break }
        }
        // Still on the picture after all that, it stays on loan: the next
        // replay must not mistake it for the viewer's.
        if owed(), let plan, SharedSubtitleReplay.selected(plan) != loan.track { subtitleReplayLoan = nil }
    }

    /// True when the plan asks for `index`. A change B refused, or a reopen
    /// that did not start, leaves the plan as it was.
    private func changeSubtitlesForReplay(to index: Int?, while wanted: () -> Bool) async -> Bool {
        while true {
            // Never takes a preparation away from the viewer's own change.
            while busy, !Task.isCancelled {
                for await busy in $busy.values where !busy { break }
            }
            // A press that waited for the same moment goes first: taking the
            // player here would drop it.
            await Task.yield()
            if busy { continue }
            guard !closing, !Task.isCancelled, wanted(), let plan else { return false }
            if SharedSubtitleReplay.selected(plan) == index { return true }
            let before = preemptions
            await change(SharedDirectedChange(subtitleIndex: .some(index)))
            if let now = self.plan, SharedSubtitleReplay.selected(now) == index { return true }
            guard preemptions != before else { return false }
            // Do not race recovery for the operation slot. After the new
            // attachment, recheck the loan and any newer viewer selection.
            await pendingRecovery?.value
        }
    }
}

// MARK: - Shared prepared successor

/// The Shared half of a prepared quality handoff, on the Local M6 machinery:
/// `PreparedOfferWait` decides when an offer, a decline or the bound has
/// arrived; `PreparedReplacementCoordinator` owns the ledger (build once,
/// abandon exactly once, commit only after a frame, always settle); the commit
/// uses the same rendezvous, alignment bound and first-frame rule as Local.
/// What is Shared: the offer names only B's successor session and control
/// bootstrap, every acknowledgement rides the predecessor's B channel, and a
/// committed successor becomes this player's session (control, status and
/// shared progress) without a DELETE of the predecessor, which B retires.
/// `none`, the wait's bound, and a failed or refused successor take the P0
/// reopen.
extension SharedPlayerController {
    func prepareChange(_ change: SharedDirectedChange, selection: SharedPlaybackJSON, frozen: SharedPlaybackJSON,
                       playback started: SharedStartedPlayback, client: SharedDecisionClient) async throws {
        guard let source else { return }
        preparing = true
        defer { source.restore() }
        defer { preparing = false; preparedFallbackOwed = false; preparedSwapped = false }
        // B records a session's first exchange as the ask it was started for
        // and stages only a different one, so a silent session states its own
        // ask before the change.
        if !source.established {
            let (_, first, _) = try await send(selection: frozen, playback: started, client: client)
            guard SharedPreparedHandoff.settled(first) else { return }
        }
        var (sequence, outcome, sentAt) = try await send(selection: selection, playback: started, client: client)
        var wait = PreparedOfferWait(tappedAtMs: PlaybackControlSession.monotonicMs(), floorSequence: sequence)
        while true {
            // A newer viewer action carries the frozen ask, which withdraws
            // anything B staged for this one.
            if preemptRequested { return }
            if case .ended = outcome { return }
            let answer = SharedPreparedHandoff.answer(outcome, sequence: sequence)
            switch wait.observe(answer: answer, nowMs: PlaybackControlSession.monotonicMs()) {
            case .reopen:
                guard !automatic else { return }
                await reopen(at: currentPositionMs(), change: change)
                return
            case .keepWaiting(let delay):
                try await Task.sleep(nanoseconds: UInt64(max(1, delay)) * 1_000_000)
                if preemptRequested { continue }
                (sequence, outcome, sentAt) = try await send(selection: selection, playback: started, client: client)
            case .offered:
                guard case .offered(let offer, _) = outcome else { return }
                do { try await prime(offer, sentAt: sentAt, change: change, selection: selection, playback: started, client: client) }
                catch is CancellationError { throw CancellationError() }
                catch {
                    // The viewer may already be on the successor's item while
                    // B never took the commit: a fresh Start puts them back on
                    // a session B serves.
                    if preparedSwapped { await reopen(at: currentPositionMs(), change: change) }
                    throw error
                }
                return
            }
        }
    }

    private func send(selection: SharedPlaybackJSON, playback: SharedStartedPlayback,
                      client: SharedDecisionClient) async throws -> SharedControlSource.Answer {
        guard let source, self.playback?.sessionId == playback.start.response.sessionId else { throw CancellationError() }
        return try await source.exchange(selection)
    }

    private func acknowledge(_ acknowledgement: ActionAcknowledgement, selection: SharedPlaybackJSON,
                             playback: SharedStartedPlayback, client: SharedDecisionClient) async throws -> SharedControlOutcome {
        try await timedAcknowledge(acknowledgement, selection: selection, playback: playback, client: client).outcome
    }

    private func timedAcknowledge(_ acknowledgement: ActionAcknowledgement, selection: SharedPlaybackJSON,
                                  playback: SharedStartedPlayback,
                                  client: SharedDecisionClient) async throws -> SharedControlSource.Answer {
        guard let source, self.playback?.sessionId == playback.start.response.sessionId else { throw CancellationError() }
        let remaining = preparation?.sharedRemainingMs(fallback: PreparedOfferWait.boundMs, exposed: acknowledgement.state.isTerminal)
        return try await source.exchange(selection, ack: acknowledgement, boundMs: remaining ?? PreparedOfferWait.boundMs)
    }

    private func prime(_ offer: SharedPreparedOffer, sentAt: ContinuousClock.Instant, change: SharedDirectedChange,
                       selection: SharedPlaybackJSON,
                       playback started: SharedStartedPlayback, client: SharedDecisionClient) async throws {
        guard let plan else { return }
        let position = currentPositionMs()
        // Bound to this player before anything is primed: an offer that does
        // not bind to this context is a failed preparation, never a played one.
        let adoption: (plan: SharedPlaybackPlan, playback: SharedStartedPlayback)
        do { adoption = try plan.adopting(offer, change: change, predecessor: started, positionMs: position) }
        catch {
            _ = try await acknowledge(ActionAcknowledgement(actionId: offer.action.actionId, state: .failed),
                                      selection: selection, playback: started, client: client)
            if !automatic { await reopen(at: currentPositionMs(), change: change) }
            return
        }
        preparedAdoption = adoption
        let coordinator = PreparedReplacementCoordinator(host: self, deadlineNow: { ContinuousClock.now })
        preparation = coordinator
        defer { preparation = nil; discardPreparedSuccessor() }
        coordinator.offer(offer.action, filmPositionMs: position, sentAt: sentAt)
        var lastProgressMs = PlaybackControlSession.monotonicMs()
        while coordinator.hasActivePreparation, !coordinator.ledger.isSwitching {
            if preemptRequested || closing || Task.isCancelled { coordinator.abandonWithoutFallback(.aborted); break }
            // Each step rechecks the offer deadline on the sleep-inclusive
            // clock before it is dispatched, including the first after a wake.
            if coordinator.expireIfDeadlineElapsed() { break }
            guard let item = preparedItem else { coordinator.abandon(.failed); break }
            if item.status == .failed || coordinator.sharedRemainingMs() == 0 { coordinator.abandon(.failed); break }
            if item.status == .readyToPlay {
                coordinator.successorIsMetadataReady()
                if preparedSeekPending {
                    // Issued once, and only once the item can honour it.
                    preparedSeekPending = false
                    let remaining = coordinator.sharedRemainingMs()
                    guard await alignPrepared(item, to: preparedTimeline.itemPositionMs(filmPositionMs: preparedFilmPositionMs), boundMs: remaining) else {
                        if preemptRequested || closing || Task.isCancelled {
                            coordinator.abandonWithoutFallback(.aborted)
                        } else if !coordinator.expireIfDeadlineElapsed() {
                            coordinator.abandon(.failed)
                        }
                        break
                    }
                    continue
                }
                if let through = preparedBufferedThroughMs(item),
                   through >= preparedFilmPositionMs + PreparedReplacementBounds.switchRunwayMs {
                    coordinator.successorIsBuffered(throughMs: through)
                    preparing = false
                    await coordinator.commit()
                    break
                }
            }
            // Queue at most one progress state a second. The ordered
            // reporter owns a lost exchange until it is answered.
            if let ack = coordinator.pendingAcknowledgement, !ack.state.isTerminal,
               PlaybackControlSession.monotonicMs() - lastProgressMs >= 1_000 {
                let answered = try await timedAcknowledge(ack, selection: selection, playback: started, client: client)
                coordinator.acknowledgementDelivered(ack)
                SharedPreparedHandoff.routeProgressAnswer(answered.outcome, sentAt: answered.sentAt, to: coordinator)
                lastProgressMs = PlaybackControlSession.monotonicMs()
            }
            try await Task.sleep(nanoseconds: UInt64(PreparedReplacementBounds.pollMs) * 1_000_000)
        }
        preparing = false
        // Everything still owed goes out in order; only a commit's answer
        // decides what this player plays next.
        var committed = false
        while let ack = coordinator.pendingAcknowledgement {
            let outcome = try await acknowledge(ack, selection: selection, playback: started, client: client)
            coordinator.acknowledgementDelivered(ack)
            if ack.state == .committed { committed = SharedPreparedHandoff.settled(outcome) }
        }
        if committed {
            adopt(adoption)
            return
        }
        if preparedSwapped && !preparedFallbackOwed {
            // The viewer is on the successor's item but B did not accept the
            // commit: end it with the predecessor once a fresh Start attaches.
            unreleased.append(.hls(adoption.playback))
            preparedFallbackOwed = true
        }
        preparedAdoption = nil
        if preparedFallbackOwed && (!automatic || preparedSwapped) { await reopen(at: currentPositionMs(), change: change) }
    }

    /// The committed successor becomes this player's session: its own B tuple
    /// on a fresh ordered channel, its status, and the shared progress beat
    /// (which names it from the next beat on, continuing the item's order).
    private func adopt(_ adoption: (plan: SharedPlaybackPlan, playback: SharedStartedPlayback)) {
        preparedAdoption = nil
        guard let capabilities = channel?.capabilities,
              let next = try? SharedControlChannel(playback: adoption.playback, clientInstanceId: clientInstanceId,
                                                   capabilities: capabilities)
        else { failure = "This Shared change could not continue."; return }
        plan = adoption.plan; playback = .hls(adoption.playback); channel = next
        let response = adoption.playback.start.response
        timeline = SharedPlaybackTimeline(vod: response.vod, mediaOriginMs: response.mediaOriginMs,
            startSeconds: response.startSeconds, requestedStartMs: currentPositionMs())
        if let client { configureCaptions(adoption.plan,client:client) }
        // The prepared commit already proved its successor frame.
        historyFrameObserved = true; historyOutput = nil
        statusSummary = nil
        reconnecting = false
        // A step-down uses a manual height on the wire. A subtitle or
        // audio commit inherits it without changing the viewer's Auto intent.
        if automatic { steppedDown = true }
        do { try beginReporting() } catch { recoveryExhausted() }
    }

    private func preparedBufferedThroughMs(_ item: AVPlayerItem) -> Int? {
        let playhead = item.currentTime().seconds
        guard playhead.isFinite else { return nil }
        for value in item.loadedTimeRanges {
            let range = value.timeRangeValue
            let start = range.start.seconds, end = CMTimeRangeGetEnd(range).seconds
            guard start.isFinite, end.isFinite, start <= playhead + 0.5, end > playhead else { continue }
            return preparedTimeline.filmPositionMs(itemPositionMs: Int((end * 1_000).rounded(.down)))
        }
        return nil
    }

    /// Local's alignment: the seek runs in its own task so giving up on it at
    /// `alignmentMs` is possible at all (`AVPlayerItem.seek` ignores
    /// cancellation); the generation stops a late landing reporting in.
    private func alignPrepared(_ item: AVPlayerItem, to itemMs: Int, boundMs: Int = PreparedReplacementBounds.alignmentMs) async -> Bool {
        guard boundMs > 0, !preemptRequested, !closing, !Task.isCancelled else { return false }
        preparedAlignment = (preparedAlignment.generation &+ 1, nil)
        let generation = preparedAlignment.generation
        let seek = Task { @MainActor [weak self] in
            let landed = await item.seek(to: CMTime(value: CMTimeValue(max(0, itemMs)), timescale: 1_000),
                                         toleranceBefore: .zero, toleranceAfter: .zero)
            guard let self, self.preparedAlignment.generation == generation else { return }
            self.preparedAlignment.landed = landed
        }
        defer {
            // AVFoundation can ignore task cancellation. Invalidate the result
            // before cancelling the actual item seek, so a late callback cannot
            // satisfy this preparation or its successor generation.
            preparedAlignment.generation &+= 1
            seek.cancel()
            item.cancelPendingSeeks()
        }
        let landed = await awaitBoundedValue(
            boundMs: boundMs, pollMs: PreparedReplacementBounds.pollMs,
            now: { Int(ProcessInfo.processInfo.systemUptime * 1_000) },
            sleep: { try? await Task.sleep(nanoseconds: UInt64($0) * 1_000_000) },
            read: { [weak self] in
                guard let self, !self.preemptRequested, !self.closing, !Task.isCancelled,
                      self.preparedItem === item else { return false }
                return self.preparedAlignment.landed
            })
        return landed ?? false
    }

    private func sharedSwitchRemaining() -> Int {
        preparation?.sharedRemainingMs(fallback: PreparedReplacementBounds.alignmentMs) ?? 0
    }

    /// Wall clock at the successor's own first frame at or past the switch.
    private func awaitPreparedFirstFrame(_ output: AVPlayerItemVideoOutput, boundaryMs: Int, frameDurationSeconds: Double) async -> Int? {
        let deadline = ProcessInfo.processInfo.systemUptime + Double(preparation?.sharedRemainingMs(fallback: PreparedReplacementBounds.firstFrameMs, exposed: true) ?? 0) / 1_000
        while ProcessInfo.processInfo.systemUptime < deadline {
            if Task.isCancelled || closing { return nil }
            let itemTime = output.itemTime(forHostTime: ProcessInfo.processInfo.systemUptime)
            var displayTime = CMTime.invalid
            if itemTime.isValid, itemTime.seconds.isFinite, output.hasNewPixelBuffer(forItemTime: itemTime),
               output.copyPixelBuffer(forItemTime: itemTime, itemTimeForDisplay: &displayTime) != nil,
               displayTime.isValid, displayTime.seconds.isFinite,
               PreparedCommitRendezvous.frameHasReachedBoundary(displayMs: Double(timeline.mediaOriginMs) + max(0, displayTime.seconds * 1_000), boundaryMs: boundaryMs, frameDurationSeconds: frameDurationSeconds) {
                return Int(Date().timeIntervalSince1970 * 1_000)
            }
            try? await Task.sleep(nanoseconds: UInt64(PreparedReplacementBounds.pollMs) * 1_000_000)
        }
        return nil
    }
}

extension SharedPlayerController: PreparedSuccessorHost {
    /// The muted, layer-less second pipeline on B's successor playlist. A
    /// shared session is VOD, so its timeline zero is the film's (Local's
    /// `sessionMediaOriginMs`) and the successor is primed at the film
    /// position itself, once its item can honour a seek.
    func startPreparedSuccessor(_ action: PreparedReplacementAction, filmPositionMs: Int) -> Bool {
        discardPreparedSuccessor()
        guard !closing, player.currentItem != nil, let client, let adoption = preparedAdoption,
              adoption.playback.start.response.sessionId == action.sessionId,
              let url = try? client.playlistURL(playback: adoption.playback) else { return false }
        let item = ServerTrust.playerItem(url: url)
        PlayerController.configureBuffering(item, growingHLS: adoption.playback.start.response.vod != true)
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: nil)
        item.add(output)
        let successor = AVPlayer(playerItem: item)
        successor.isMuted = true; successor.volume = 0
        successor.appliesMediaSelectionCriteriaAutomatically = false
        preparedPlayer = successor; preparedItem = item; preparedOutput = output
        let response = adoption.playback.start.response
        preparedTimeline = SharedPlaybackTimeline(vod: response.vod, mediaOriginMs: action.mediaOriginMs,
            startSeconds: response.startSeconds, requestedStartMs: filmPositionMs)
        preparedFilmPositionMs = max(0, filmPositionMs)
        preparedSeekPending = preparedTimeline.itemPositionMs(filmPositionMs: filmPositionMs) > 0
        return true
    }

    func discardPreparedSuccessor() {
        preparedPlayer?.replaceCurrentItem(with: nil)
        preparedPlayer = nil; preparedItem = nil; preparedOutput = nil
        preparedFilmPositionMs = 0; preparedSeekPending = false
    }

    /// Local's commit, for one AVPlayer the view owns: align the successor to
    /// where the incumbent is, move its item onto the viewer's player, and
    /// report its own first qualifying frame. The predecessor is not DELETEd;
    /// the committed exchange is what retires it on B.
    func commitPreparedSuccessor(_ action: PreparedReplacementAction) async -> PreparedCommitOutcome {
        // A paused viewer renders no new frame, so a paused switch could only
        // time out: it takes the reopen instead, as Local does.
        guard !closing, playing, let successor = preparedPlayer, let item = preparedItem, let output = preparedOutput,
              player.currentItem != nil, let adoption = preparedAdoption,
              adoption.playback.start.response.sessionId == action.sessionId
        else { return .refused }
        // One future switch point, chosen before either bounded suspension,
        // exactly as Local does: inspection and alignment can each take up to
        // `alignmentMs`, and a point taken from the playhead after inspecting
        // routinely lands in the next fragment, refusing a healthy handoff.
        let rate = Double(player.rate)
        guard rate.isFinite, rate > 0,
              let leadWallMs = PreparedCommitRendezvous.commitLeadWallMs(overlapRemainingMs: .max) else { return .refused }
        let rendezvous = PreparedCommitRendezvous.plan(stagedFilmPositionMs: preparedFilmPositionMs,
                                                       incumbentFilmPositionMs: currentPositionMs(), mediaOriginMs: preparedTimeline.mediaOriginMs,
                                                       leadMs: Int(min(16, rate) * Double(leadWallMs)))
        guard let cadence = await preparedDecodedFrameDuration(of: item, boundMs: sharedSwitchRemaining(),
                targetItemSeconds: Double(rendezvous.itemPositionMs) / 1000),
              !closing, playing, preparedItem === item, preparedPlayer === successor else { return .refused }
        guard cadence.covers(itemPositionMs: rendezvous.itemPositionMs) else { return .refused }
        let frameDurationSeconds = cadence.frameDurationSeconds
        // The switch point's lead covers two bounded suspensions, inspection
        // and alignment (`commitLeadWallMs`). The alignment seek and the
        // decoded frame that proves it share the second one's budget rather
        // than each taking a full `alignmentMs`: a third suspension would
        // routinely carry the incumbent past the point (review 3 S5).
        let alignmentDeadlineMs = Int(ProcessInfo.processInfo.systemUptime * 1_000)
            + sharedSwitchRemaining()
        guard await alignPrepared(item, to: rendezvous.itemPositionMs, boundMs: sharedSwitchRemaining()), !closing,
              preparedItem === item, preparedPlayer === successor else {
            discardPreparedSuccessor()
            return PreparedCommitRendezvous.outcomeWhenAlignmentCannotLand
        }
        // A landed seek says where the item's clock is, not that a picture
        // exists there: a seek into a buffer hole lands and decodes nothing.
        // The parked successor shows a decoded frame at the aligned position
        // before it is exposed, inside what remains of the same alignment
        // bound, or the incumbent stays and the change takes its ordinary
        // reopen.
        guard await awaitSharedDecodedAlignment(item, output: output, rendezvous: rendezvous,
                                                frameDurationSeconds: frameDurationSeconds,
                                                boundMs: alignmentDeadlineMs
                                                    - Int(ProcessInfo.processInfo.systemUptime * 1_000)),
              !closing, preparedItem === item, preparedPlayer === successor else {
            discardPreparedSuccessor()
            return PreparedCommitRendezvous.outcomeWhenAlignmentCannotLand
        }
        // The parked successor waits at the switch point for the incumbent,
        // so the swap neither skips nor repeats film.
        guard await awaitSharedRendezvous(rendezvous, frameDurationSeconds: frameDurationSeconds,
                                          boundMs: min(leadWallMs + PreparedReplacementBounds.alignmentMs, sharedSwitchRemaining())),
              !closing, playing, preparedItem === item, preparedPlayer === successor else {
            discardPreparedSuccessor()
            return PreparedCommitRendezvous.outcomeWhenAlignmentCannotLand
        }
        // The last reversible point: the incumbent is still the picture. Past
        // the offer deadline nothing is exposed and the staging is `failed`.
        if preparation?.reversibleDeadlineElapsed(for: action) == true {
            discardPreparedSuccessor()
            return .expiredBeforeExposure
        }
        preparation?.noteExposing(action)
        successor.replaceCurrentItem(with: nil)
        guard successor.currentItem == nil else { discardPreparedSuccessor(); return .refused }
        preparedPlayer = nil; preparedItem = nil; preparedOutput = nil
        timeline = preparedTimeline
        install(item, at: rendezvous.filmPositionMs)
        // Cue times are source times: the window maps them by the new origin.
        captions.mediaChanged()
        preparedSwapped = true
        await applySubtitle(adoption.plan, item: item)
        player.play()
        guard let frame = await awaitPreparedFirstFrame(output, boundaryMs: rendezvous.filmPositionMs, frameDurationSeconds: frameDurationSeconds) else {
            return .switchedWithoutAFrame
        }
        return .committed(firstFrameUnixMs: frame)
    }

    /// The aligned successor's own decoded frame, at the item position the
    /// rendezvous froze, read off the output the commit already installed.
    /// Bounded by `boundMs`, what the alignment seek left of its one
    /// `alignmentMs` budget; nothing left means no proof and no exposure.
    private func awaitSharedDecodedAlignment(_ item: AVPlayerItem, output: AVPlayerItemVideoOutput,
                                             rendezvous: PreparedCommitRendezvous,
                                             frameDurationSeconds: Double, boundMs: Int) async -> Bool {
        let began = Int(ProcessInfo.processInfo.systemUptime * 1_000)
        while Int(ProcessInfo.processInfo.systemUptime * 1_000) - began < boundMs {
            guard !Task.isCancelled, !closing, playing, preparedItem === item, preparedOutput === output,
                  item.status == .readyToPlay else { return false }
            let itemTime = item.currentTime()
            var displayTime = CMTime.invalid
            if itemTime.isValid, itemTime.seconds.isFinite,
               output.hasNewPixelBuffer(forItemTime: itemTime),
               let pixels = output.copyPixelBuffer(forItemTime: itemTime, itemTimeForDisplay: &displayTime),
               displayTime.isValid,
               rendezvous.acceptsDecodedAlignment(
                   displaySeconds: displayTime.seconds,
                   width: CVPixelBufferGetWidth(pixels), height: CVPixelBufferGetHeight(pixels),
                   frameDurationSeconds: frameDurationSeconds) {
                return true
            }
            try? await Task.sleep(nanoseconds: UInt64(PreparedReplacementBounds.pollMs) * 1_000_000)
        }
        return false
    }

    /// Wait for the incumbent to reach the planned switch point. Arriving
    /// within one frame is the meeting; passing it means the point was missed.
    private func awaitSharedRendezvous(_ rendezvous: PreparedCommitRendezvous,
                                       frameDurationSeconds: Double, boundMs: Int) async -> Bool {
        let began = Int(ProcessInfo.processInfo.systemUptime * 1_000)
        while Int(ProcessInfo.processInfo.systemUptime * 1_000) - began < boundMs {
            guard !Task.isCancelled, !closing, playing, player.rate > 0 else { return false }
            let drift = Double(currentPositionMs()) - Double(rendezvous.filmPositionMs)
            if abs(drift) <= frameDurationSeconds * 1_000 { return true }
            if drift > 0 { return false }
            try? await Task.sleep(nanoseconds: 8_000_000)
        }
        return false
    }

    /// The P0 reopen, run by the preparation once its settlement is sent.
    func fallBackToInPlaceReplacement(_ action: PreparedReplacementAction) { preparedFallbackOwed = true }
    /// The preparation loop delivers whatever the ledger owes, in order.
    func preparedSuccessorOwesAnExchange() {}
    func notePreparedSuccessorAbandoned(_ reason: PreparedReplacementAbandonment) {}
    func recordPreparedFallbackInterruption(ms: Int) {}
}

/// Actual successor cadence, bounded by its caller's existing preparation budget.
/// Both Local and Shared use the track's sample grid; absence never invents fps.
@MainActor
func preparedDecodedFrameDuration(
    of item: AVPlayerItem, boundMs remaining: Int, targetItemSeconds: Double,
    report: (@MainActor (String) -> Void)? = nil
) async -> PreparedDecodedCadence? {
        guard remaining > 0 else { return nil }
        var result: PreparedDecodedCadence?
        var finished = false
        let began = ProcessInfo.processInfo.systemUptime
        let task = Task { @MainActor in
            defer { finished = true }
            do {
                let tracks = try await item.asset.loadTracks(withMediaType: .video)
                guard !Task.isCancelled else { return }
                report?("tracks=\(tracks.count)")
                // Inspect ready-item track presence without substituting
                // nominal cadence for the required minimum sample duration.
                let presentationTracks = item.tracks.filter { $0.isEnabled }.compactMap(\.assetTrack).filter { $0.mediaType == .video }
                report?("item_tracks=\(item.tracks.count):video_tracks=\(presentationTracks.count)")
                let duration = try await tracks.first?.load(.minFrameDuration)
                guard !Task.isCancelled else { return }
                let seconds = duration?.seconds ?? 0
                let valid = seconds.isFinite && seconds > 0 && seconds <= 1
                report?("duration_valid=\(valid):timescale=\(duration?.timescale ?? 0):value=\(duration?.value ?? 0)")
                if valid {
                    result = PreparedDecodedCadence(frameDurationSeconds: seconds)
                    return
                }
            } catch {
                if !Task.isCancelled { report?("metadata_error_code=\((error as NSError).code)") }
            }
            guard !Task.isCancelled, let asset = item.asset as? AVURLAsset else { return }
            let left = remaining - Int((ProcessInfo.processInfo.systemUptime - began) * 1000)
            let inspected = await HLSFragmentCadence.inspect(url: asset.url, itemSeconds: targetItemSeconds, boundMs: left)
            guard !Task.isCancelled else { return }
            result = inspected
            report?("fragment_verified=\(inspected != nil)")
        }
        let cadence = await awaitBoundedValue(
            boundMs: remaining, pollMs: PreparedReplacementBounds.pollMs,
            now: { Int(ProcessInfo.processInfo.systemUptime * 1_000) },
            sleep: { try? await Task.sleep(nanoseconds: UInt64($0) * 1_000_000) },
            read: { Task.isCancelled ? PreparedDecodedCadence(frameDurationSeconds: 0)
                : finished ? (result ?? PreparedDecodedCadence(frameDurationSeconds: 0)) : nil }
        )
        task.cancel()
        if cadence == nil { report?("deadline_exhausted=true") }
        return cadence.flatMap { $0.frameDurationSeconds > 0 ? $0 : nil }
}

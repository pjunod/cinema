import AVKit
import Combine
import SwiftUI

/// Kept for the app lifetime: leaving and reopening a tab cannot forget an
/// unconfirmed cleanup or a lost start response's expiry barrier.
@MainActor
final class LiveTvPlayerController: ObservableObject {
    static let shared = LiveTvPlayerController()

    /// A controller wired to stub requests, for tests that need to count what
    /// actually reached the server rather than assert a constant.
    static func testing(
        requests: LiveTvRequests,
        channels: [LiveTvChannel] = [],
        activateAudioSession: @escaping () -> Void = {},
        deactivateAudioSession: @escaping () -> Void = {},
        displayWake: DisplayWakeOwner? = nil
    ) -> LiveTvPlayerController {
        let controller = LiveTvPlayerController(displayWakeOwner: displayWake)
        controller.lease = LiveTvLease(requests: requests)
        controller.activateAudioSession = activateAudioSession
        controller.deactivateAudioSession = deactivateAudioSession
        // A real client only so `watch` gets past its own guard; it is never
        // asked for the network, because the stub lease answers first.
        controller.api = LiveTvAPI(origin: "http://127.0.0.1:1", token: nil)
        controller.channels = channels
        return controller
    }
    @Published private(set) var channels: [LiveTvChannel] = []
    @Published private(set) var capacityOffers: [LiveTvCapacityOffer] = []
    @Published private(set) var message = "Choose a channel to watch live."
    @Published private(set) var title: String?
    @Published private(set) var busy = false
    @Published private(set) var playing = false
    /// A channel change from a playing picture: the page keeps the
    /// picture's place until the new channel plays or the change fails.
    @Published private(set) var retuning = false
    /// The channel on its way to the picture; nil once it plays or fails.
    @Published private(set) var tuning: LiveTvChannel?
    /// What became of the last session's tuner. `message` cannot say: a pause,
    /// a refresh or a refused start writes over it.
    @Published private(set) var release = LiveTvRelease.none
    @Published private(set) var paused = false
    @Published private(set) var systemPaused = false
    /// True only for a sustained mid-stream stall. AVPlayer's ordinary
    /// buffering-rate evaluation at startup is not something the viewer
    /// should be told about.
    @Published private(set) var waiting = false
    /// Distance from the playhead to the edge the current playlist offers.
    /// This is not end-to-end broadcast latency.
    @Published private(set) var behindEdgeSeconds: Double?
    /// Media available after the playhead in the loaded range that contains it.
    @Published private(set) var bufferedSeconds: Double?
    @Published private(set) var pausedAt: Date?
    @Published private(set) var attachedAt: Date?
    /// Fullscreen copy only. Lineup status in `message` never reaches the
    /// picture merely because the browser loaded or refreshed.
    @Published private(set) var surfaceMessage: String?
    /// The guide is a second, independent read. It never gates the lineup and
    /// never gates a start: a page that waited on it would be a page that
    /// cannot tune while a guide host is slow.
    @Published private(set) var guide: LiveTvGuide?
    @Published private(set) var watching: LiveTvChannel? {
        // The tuned session's lease and control calls name one origin.
        didSet { originHold = watching == nil ? nil : (originHold ?? Session.shared.holdOrigin()) }
    }
    private var originHold: Session.OriginHold?
    @Published private(set) var status: LiveTvStatus?
    @Published private(set) var delivery: LiveTvDelivery?
    /// The attached session: the key a `sent_stream` must carry to be drawn.
    @Published private(set) var sessionId: String?
    let player = AVPlayer()
    let captions = LiveTvCaptions()
    private var api: LiveTvAPI?
    private var lease: LiveTvLease?
    private var profileOrigin: String?
    private var profileToken: String?
    private var serial = 0
    private var loadId = UUID()
    private var heartbeat: Task<Void, Never>?
    private var guideRefresh: Task<Void, Never>?
    private var channelChange: Task<Void, Never>?
    private var itemObserver: AVPlayerItemObserver?
    private var itemEventTask: Task<Void, Never>?
    private var itemFailure: NSError?
    private var itemDidFail = false
    private let remoteCommands = LiveRemoteCommands()
    private let displayWake: PlaybackDisplayWake
    #if os(tvOS)
    private var displayCriteriaObservation: NSKeyValueObservation?
    #endif
    private var waitingDebounce: Task<Void, Never>?
    private let audioSessionObserver = PlaybackAudioSessionObserver()
    private var ownsAudioSession = false
    private var activateAudioSession: () -> Void = {
#if os(iOS)
        try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
        try? AVAudioSession.sharedInstance().setActive(true)
#endif
    }
    private var deactivateAudioSession: () -> Void = {
#if os(iOS)
        try? AVAudioSession.sharedInstance().setActive(
            false,
            options: .notifyOthersOnDeactivation
        )
#endif
    }

    init(displayWakeOwner: DisplayWakeOwner? = nil) {
        displayWake = PlaybackDisplayWake(owner: displayWakeOwner)
    }

    func load(origin: String, token: String?) async {
        let loading = UUID()
        loadId = loading
        do {
            if profileOrigin != origin || profileToken != token || api == nil {
                channels = []
                try await stopChecked()
                guard loadId == loading else { return }
                let client = LiveTvAPI(origin: origin, token: token)
                api = client
                lease = LiveTvLease(requests: client)
                profileOrigin = origin
                profileToken = token
            }
            guard let api else { return }
            let lineup = try await api.lineup()
            guard loadId == loading else { return }
            channels = lineup.channels.map { channel in
                watching?.id == channel.id ? (watching ?? channel) : channel
            }
            capacityOffers = capacityOffers.filter { offer in
                channels.contains { $0.id == offer.channel.id && $0.watchable }
            }
            expireSourceFormats(now: Int(Date().timeIntervalSince1970))
            startGuideRefresh(loading)
            message = lineup.freshness == "stale"
                ? "Cached lineup (\(lineup.ageSeconds)s old). Starting a channel requires a fresh tuner check."
                : LiveTvView.lineupMessage(channels.count)
            await resumeIfRecent(loading)
        } catch {
            if loadId == loading { message = error.localizedDescription }
        }
    }

    /// The open-time step of the start contract: a session an unclean end left
    /// running comes back with no press at all. It is not an auto-tune — the
    /// owner only ever answers `live` for a session this viewer already owns,
    /// and every other answer leaves the channel list on screen.
    private func resumeIfRecent(_ loading: UUID) async {
        guard !playing, watching == nil, let lease, let api else { return }
        guard let resumed = await lease.resumeIfRecent(), loadId == loading else { return }
        serial += 1
        let expected = serial
        do {
            try attach(resumed, channel: resumed.channel, api: api,
                       expected: expected, compatibilityRetry: false)
        } catch {
            message = error.localizedDescription
            do { try await lease.stop(); release = .confirmed }
            catch { release = .unconfirmed; message += " Cleanup is unconfirmed; use Stop to retry." }
            endAudioSession()
        }
    }

    func watch(_ channel: LiveTvChannel, compatibilityRetry: Bool = false) async {
        guard channel.watchable, let lease, let api else { return }
        // A second tune while the first is starting used to be dropped in
        // silence — the viewer pressed a channel and nothing happened at all.
        // Bumping the serial supersedes the in-flight start instead: the lease
        // serialises the release, so this is still exactly one live session.
        if busy { serial += 1 }
        serial += 1
        let expected = serial
        let held = playing || retuning
        detach()
        tuning = channel
        release = .none
        busy = true
        retuning = held
        message = "Starting \(channel.title)…"
        do {
            let info = try await lease.start(channel.id)
            guard serial == expected, let info else { return }
            try attach(info, channel: channel, api: api,
                       expected: expected, compatibilityRetry: compatibilityRetry)
        } catch {
            guard serial == expected else { return }
            message = error.localizedDescription
            // The start is over, as in `stopChecked`: the release below can take
            // a while, and a new press on this channel must start it again meanwhile.
            busy = false; retuning = false; tuning = nil
            release = .pending
            // A URL/attachment failure after acquiring a capability must also
            // release it. The lease retains ownership if cleanup cannot finish.
            do {
                try await lease.stop()
                guard serial == expected else { return }
                release = .confirmed
                if let failure = error as? LiveTvFailure {
                    capacityOffers = LiveTvCapacityOffer.resolve(failure, lineup: channels, generation: expected)
                }
            } catch {
                guard serial == expected else { return }
                release = .unconfirmed
                message += " Cleanup is unconfirmed; use Stop to retry."
            }
            endAudioSession()
        }
        if serial == expected { busy = false; retuning = false; tuning = nil }
    }

    /// Only a current, explicit offer can invoke the normal start path. The
    /// lease releases this viewer's prior session; no shared stop or tuner
    /// reclamation endpoint exists on this action.
    func watchOffer(_ offer: LiveTvCapacityOffer) async {
        guard !busy, offer.generation == serial, capacityOffers.contains(offer),
              let channel = channels.first(where: { $0.id == offer.channel.id && $0.watchable })
        else { return }
        await watch(channel)
    }

    /// Everything a granted session does after the POST answers: the player
    /// item, the audio session, the published state and the heartbeat. A
    /// resume enters playback through this exact path, so a session recovered
    /// at open time is indistinguishable from one the viewer just pressed for.
    private func attach(
        _ info: LiveTvStarted,
        channel: LiveTvChannel,
        api: LiveTvAPI,
        expected: Int,
        compatibilityRetry: Bool
    ) throws {
        let item = ServerTrust.playerItem(url: try api.playlistURL(info.playlistUrl, sessionId: info.sessionId))
        item.preferredForwardBufferDuration = 12
        player.replaceCurrentItem(with: item)
        #if os(tvOS)
        observeDisplayCriteriaReadiness(of: item, expected: expected)
        #endif
        // Live TV owns a separate AVPlayer from finite-media playback, so
        // it must establish the same playback audio session itself. The
        // default category follows the iPhone silent switch: video moves,
        // but the AAC track is inaudible.
        beginAudioSession()
        startAudioSessionObservation()
        title = channel.title
        watching = info.channel
        tuning = nil
        release = .none
        delivery = info.delivery
        sessionId = info.sessionId
        captions.attach(item: item, player: player,
                        captionsAdvertised: info.delivery?.reasons?.contains { $0.code == "captions_advertised" } == true)
        attachedAt = Date()
        playing = true
        player.play()
        displayWake.track(player, hasVideo: true)
        remoteCommands.start(
            title: channel.title,
            playing: true,
            play: { [weak self] in self?.setPaused(false) },
            pause: { [weak self] in self?.setPaused(true) },
            toggle: { [weak self] in self?.togglePause() }
        )
        surfaceMessage = nil
        message = "Playing live"
        let observer = AVPlayerItemObserver(item: item, player: player)
        itemObserver = observer
        itemEventTask = Task { @MainActor [weak self, weak observer] in
            guard let observer else { return }
            for await event in observer.events {
                guard let self, self.serial == expected,
                      self.itemObserver === observer, self.player.currentItem === item
                else { return }
                switch event {
                case .timeControl(let status, let reason):
                    self.applyTimeControl(status: status, reason: reason)
                case .status(.readyToPlay):
                    self.captions.refresh()
                case .status(.failed):
                    self.itemDidFail = true
                    self.itemFailure = item.error as NSError?
                case .failedToPlayToEnd(let error):
                    self.itemDidFail = true
                    self.itemFailure = error ?? (item.error as NSError?)
                case .playbackStalled, .newErrorLogEntry, .playedToEnd,
                     .interruption, .routeLost, .status:
                    break
                }
            }
        }
        heartbeat = Task { @MainActor [weak self] in
            var progress = LiveTvPlaybackWatchdog()
            while !Task.isCancelled {
                do { try await Task.sleep(nanoseconds: 5_000_000_000) } catch { return }
                guard let self, self.serial == expected else { return }
                do {
                    if self.itemDidFail || item.status == .failed {
                        throw Self.playerFailure(self.itemFailure ?? (item.error as NSError?))
                    }
                    let position = self.player.currentTime().seconds
                    self.sampleLiveEdge(item: item, position: position)
                    if !self.paused && !self.systemPaused && progress.observe(position: position) {
                        try await api.keepalive(info.sessionId)
                        guard self.serial == expected else { return }
                        // The other half of the keepalive: the hint's
                        // `touched_at` is what tells a later press how long
                        // ago something was really watching this start.
                        self.lease?.touchHint()
                        let status = try await api.status(info.sessionId)
                        guard self.serial == expected else { return }
                        if status.state != "active" { throw LiveTvFailure(code: "stream_failed") }
                        if let observed = status.channel,
                           observed.id == self.watching?.id {
                            self.watching = observed
                            self.channels = self.channels.map {
                                $0.id == observed.id ? observed : $0
                            }
                        }
                        self.status = status
                        self.delivery = status.delivery ?? info.delivery
                        self.expireSourceFormats(now: Int(Date().timeIntervalSince1970))
                    } else if progress.expired {
                        if self.paused {
                            self.message = "Paused for 30 seconds. The tuner was released; select a channel to resume live."
                            self.surfaceMessage = self.message
                            await self.stop()
                            return
                        }
                        throw LiveTvFailure(code: "stream_failed")
                    }
                } catch {
                    guard self.serial == expected else { return }
                    let failureCode = (error as? LiveTvFailure)?.code ?? ""
                    if ["codec_unsupported", "source_format_changed"].contains(failureCode),
                       !compatibilityRetry {
                        self.message = failureCode == "source_format_changed"
                            ? "The broadcast changed format. Selecting a fresh route once…"
                            : "The original route was rejected. Retrying once with a compatible conversion…"
                        self.surfaceMessage = self.message
                        do { try await self.stopChecked() }
                        catch {
                            self.message = "Cleanup is unconfirmed; retry Stop before opening another channel."
                            self.surfaceMessage = self.message
                            return
                        }
                        if failureCode == "codec_unsupported" {
                            api.retryCompatibility(LiveTvCompatibility(
                                failedVideo: true, failedAudio: true, failedContainer: true
                            ))
                        }
                        await self.watch(channel, compatibilityRetry: true)
                        return
                    }
                    self.message = error.localizedDescription
                    self.surfaceMessage = self.message
                    await self.stop()
                    return
                }
            }
        }
    }

    /// Where the next guide poll lands, in seconds from now.
    ///
    /// **The owner's clock wins whenever it exists.** A document that carries
    /// `next_refresh_at` is polled on that — `unavailable` ones included. The
    /// plan specified a flat `guide_poll_unavailable_s` for an unavailable
    /// guide; now that the owner serves `next_refresh_at` on unavailable
    /// answers too, an owner that knows when it comes back is a better answer
    /// than a constant, and that constant is the fallback for a document that
    /// says nothing. (A deliberate, recorded deviation from §3.16, shared with
    /// the web and Android reducers.)
    ///
    /// **The clamp guards the wire, not the contract.** Only the
    /// `next_refresh_at` branch is clamped, because only it reads a number off
    /// the network: a far-future answer must not park the grid for hours, and
    /// one far in the past must not spin the loop. The two early returns are
    /// contract constants handed back verbatim — clamping those would make the
    /// client disagree with the value the shared fixture pins, which is a worse
    /// failure than the one it would prevent.
    ///
    /// **The floor is applied last, so the floor wins.** If `guide_poll_min_s`
    /// and `guide_poll_ceiling_s` ever crossed, clamping ceiling-last would
    /// return a delay *below* the floor and poll a struggling owner harder than
    /// the contract allows — the dangerous direction. Every number comes from
    /// `tests/playback/player-input-contract.json` `live.timings`.
    static func guidePollSeconds(nextRefreshAt: Int?, freshness: String, now: Int) -> Int {
        let ceiling = LiveTvInputRouting.guidePollCeilingSeconds
        let floor = LiveTvInputRouting.guidePollMinSeconds
        guard let next = nextRefreshAt else {
            return freshness == "unavailable" ? LiveTvInputRouting.guidePollUnavailableSeconds : floor
        }
        // Bound the gap before adding to it: `next` is off the wire and
        // `gap + after` would otherwise overflow on a value near `Int.max`.
        let difference = next.subtractingReportingOverflow(now)
        let gap = difference.overflow ? 0 : min(max(difference.partialValue, -ceiling), ceiling)
        return max(min(gap + LiveTvInputRouting.guidePollAfterNextRefreshSeconds, ceiling), floor)
    }

    private func startGuideRefresh(_ loading: UUID) {
        guideRefresh?.cancel()
        guideRefresh = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                guard let self, self.loadId == loading, let api = self.api else { return }
                // A guide that will not load leaves a working page: the rows
                // fall back to number and callsign and nothing else changes.
                // Ask for at least what the grid draws. The default window is
                // `now - 3600 … now - 3600 + guide_hours`, so with the common
                // 4-hour setting the right-hand columns were permanently empty
                // even where the owner had data.
                let current = Int(Date().timeIntervalSince1970)
                let from = current - current % LiveTvGridMetrics.slotSeconds
                // A read that failed carries exactly the information an
                // `unavailable` document with no `next_refresh_at` carries —
                // the owner has nothing to give and has not said when it will
                // — so it is paced the same way, and all three clients agree.
                // The floor would poll a struggling owner twice as hard for no
                // extra information.
                var seconds = LiveTvInputRouting.guidePollUnavailableSeconds
                if let fetched = try? await api.guide(
                    from: from, hours: LiveTvGridMetrics.requestedHours) {
                    guard self.loadId == loading else { return }
                    self.guide = fetched
                    seconds = Self.guidePollSeconds(
                        nextRefreshAt: fetched.nextRefreshAt,
                        freshness: fetched.freshness,
                        now: Int(Date().timeIntervalSince1970))
                }
                do { try await Task.sleep(nanoseconds: UInt64(seconds) * 1_000_000_000) } catch { return }
            }
        }
    }

    func airing(_ channel: LiveTvChannel, now: Int = Int(Date().timeIntervalSince1970)) -> LiveTvAiring {
        LiveTvGuideReducer.airing(guide, channelId: channel.id, now: now)
    }

    /// The station's logo address from the guide, or nil for the callsign.
    func stationLogo(_ channel: LiveTvChannel) -> String? {
        LiveTvGuideReducer.stationLogoURL(guide, channelId: channel.id)
    }

    func expireSourceFormats(now: Int) {
        func fresh(_ channel: LiveTvChannel) -> LiveTvChannel {
            guard let observed = channel.sourceFormat?.observedAt else { return channel }
            let observedSeconds = Int(observed)
            let programmeEnd = guide?.channels.first(where: { $0.id == channel.id })?
                .programmes.first(where: {
                    $0.start <= observedSeconds && $0.end > observedSeconds
                })?.end
            let ttlEnd = observedSeconds > Int.max - 20 * 60
                ? Int.max : observedSeconds + 20 * 60
            let expiry = programmeEnd.map { min(ttlEnd, $0) } ?? ttlEnd
            return now < expiry ? channel : channel.removingSourceFormat()
        }
        channels = channels.map(fresh)
        if let watching { self.watching = fresh(watching) }
    }

    /// A held channel key is one tuner start, not ten. The contract's 350 ms of
    /// stillness is the whole guardrail against a channel-surf storm.
    /// A coalesced tune. Every repeat inside the contract's window replaces
    /// the last, so a held direction or a fast run along the neighbour strip
    /// costs one tuner start rather than one per press.
    @discardableResult
    func requestChannel(_ channel: LiveTvChannel) -> Task<Void, Never> {
        channelChange?.cancel()
        let change = Task { @MainActor [weak self] in
            let delay = UInt64(LiveTvInputRouting.channelCoalesceMilliseconds) * 1_000_000
            do { try await Task.sleep(nanoseconds: delay) } catch { return }
            guard let self, !Task.isCancelled else { return }
            await self.watch(channel)
        }
        channelChange = change
        return change
    }

    static func playerFailure(_ error: Error?) -> LiveTvFailure {
        let error = error as NSError?
        let decodeCodes = [AVError.Code.decodeFailed.rawValue, AVError.Code.decoderNotFound.rawValue]
        return LiveTvFailure(code: error?.domain == AVFoundationErrorDomain && decodeCodes.contains(error?.code ?? 0)
                             ? "codec_unsupported" : "stream_failed")
    }

    /// Pure classification kept separate from the debounce so tests can cover
    /// every AVPlayer reason without constructing a player item.
    static func waitingDecision(
        status: AVPlayer.TimeControlStatus,
        reason: AVPlayer.WaitingReason?
    ) -> Bool {
        status == .waitingToPlayAtSpecifiedRate && reason == .toMinimizeStalls
    }

    /// The observation seam: production KVO and tests enter through the same
    /// debounce, while neither needs to manufacture a fake AVPlayer.
    func applyTimeControl(
        status: AVPlayer.TimeControlStatus,
        reason: AVPlayer.WaitingReason?
    ) {
        let expected = serial
        waitingDebounce?.cancel()
        waitingDebounce = nil
        if status == .playing, systemPaused {
            // Film playing is the hold over even when iOS never says so.
            systemPaused = false
            surfaceMessage = nil
        }
        guard !systemPaused else {
            waiting = false
            return
        }
        guard Self.waitingDecision(status: status, reason: reason) else {
            waiting = false
            return
        }
        waitingDebounce = Task { @MainActor [weak self] in
            do { try await Task.sleep(nanoseconds: 350_000_000) } catch { return }
            guard !Task.isCancelled, let self, self.serial == expected else { return }
            self.waiting = true
        }
    }

    private func sampleLiveEdge(item: AVPlayerItem, position: Double) {
        guard position.isFinite else {
            behindEdgeSeconds = nil
            bufferedSeconds = nil
            return
        }
        let seekable = item.seekableTimeRanges.compactMap { value -> Double? in
            let range = value.timeRangeValue
            let end = CMTimeGetSeconds(CMTimeRangeGetEnd(range))
            return end.isFinite ? end : nil
        }
        behindEdgeSeconds = seekable.max().map { max(0, $0 - position) }

        let loaded = item.loadedTimeRanges.compactMap { value -> (Double, Double)? in
            let range = value.timeRangeValue
            let start = CMTimeGetSeconds(range.start)
            let end = CMTimeGetSeconds(CMTimeRangeGetEnd(range))
            guard start.isFinite, end.isFinite else { return nil }
            return (start, end)
        }
        guard !loaded.isEmpty else {
            bufferedSeconds = nil
            return
        }
        if profileToken == Session.shared.credentials.token, profileOrigin == Session.shared.credentials.origin {
            var facts: [String: DiagnosticFact] = ["state": .text(paused ? "paused" : waiting ? "waiting" : "playing"), "playhead_ms": .number(UInt64(min(604_800_000, max(0, position * 1000))))]
            if let event = item.accessLog()?.events.last, event.numberOfDroppedVideoFrames >= 0 { facts["dropped_frames"] = .text(String(event.numberOfDroppedVideoFrames)) }
            DiagnosticRecorder.shared.record("playback", "sample", facts, generation: Session.shared.playbackAuthorization.generation)
        }
        bufferedSeconds = loaded.first(where: { $0.0 <= position && position < $0.1 })
            .map { max(0, $0.1 - position) } ?? 0
    }

    func togglePause() {
        setPaused(!(paused || systemPaused))
    }

    /// The viewer's transport press. Under a system hold the player is paused
    /// whatever `paused` says, and iOS does not promise an `.ended` for every
    /// `.began`, so the press itself ends the hold — otherwise the banner and
    /// the keepalive gate outlive the interruption and the tuner is released
    /// under a picture the viewer resumed.
    func setPaused(_ pause: Bool) {
        guard playing else { return }
        let held = systemPaused
        if held {
            systemPaused = false
            surfaceMessage = nil
        }
        guard pause != paused || held else { return }
        paused = pause
        if paused {
            player.pause()
            pausedAt = Date()
            message = "Paused. The tuner is released after 30 seconds without playback; resuming has no rewind guarantee."
            surfaceMessage = message
        } else {
            if held { activateAudioSession() }
            player.play()
            pausedAt = nil
            message = "Playing live"
            surfaceMessage = nil
        }
        remoteCommands.update(title: title ?? "", playing: !paused && !systemPaused)
    }

    #if os(tvOS)
    private func observeDisplayCriteriaReadiness(of item: AVPlayerItem, expected: Int) {
        displayCriteriaObservation?.invalidate()
        displayCriteriaObservation = item.observe(\.status, options: [.initial, .new]) {
            [weak self, weak item] observed, _ in
            guard observed.status == .readyToPlay, let item else { return }
            Task { @MainActor [weak self] in
                guard let self,
                      self.serial == expected,
                      self.player.currentItem === item
                else { return }
                _ = PlaybackDisplayCriteria.apply(
                    item: item,
                    itemIsCurrent: true,
                    openIsCurrent: true
                )
                self.displayCriteriaObservation?.invalidate()
                self.displayCriteriaObservation = nil
            }
        }
    }
    #endif

    /// Remote Stop settles the visible owner synchronously; cleanup follows
    /// with the same serial ownership fence as ordinary tuning.
    func stopFromRemote() {
        if profileToken == Session.shared.credentials.token { DiagnosticRecorder.shared.record("playback", "terminal", ["action": .text("stop"), "state": .text("stopped")]) }
        serial += 1
        let expected = serial
        detach()
        busy = false; retuning = false
        endAudioSession()
        release = .pending
        Task {
            guard serial == expected else { return }
            do { try await lease?.stop(); if serial == expected { release = .confirmed } }
            catch { if serial == expected { release = .unconfirmed; message = "Cleanup is unconfirmed. Retry Stop before starting another channel." } }
        }
    }

    /// `saying` replaces a message about the channel that is being stopped;
    /// without it the reason the caller gave stands.
    func stop(clearProfile: Bool = false, saying: String? = nil) async {
        if let saying { message = saying }
        if clearProfile { loadId = UUID(); channels = [] }
        do { try await stopChecked() }
        catch { message = "Cleanup is unconfirmed. Retry Stop before starting another channel." }
    }

    private func stopChecked() async throws {
        serial += 1
        let expected = serial
        detach()
        busy = false; retuning = false
        endAudioSession()
        release = .pending
        do {
            try await lease?.stop()
            if serial == expected { release = .confirmed }
        } catch {
            if serial == expected { release = .unconfirmed }
            throw error
        }
    }

    private func beginAudioSession() {
        guard !ownsAudioSession else { return }
        activateAudioSession()
        ownsAudioSession = true
    }

    private func startAudioSessionObservation() {
        audioSessionObserver.start(
            wantsPlayback: { [weak self] in self?.playing == true && self?.paused == false },
            receive: { [weak self] event in self?.handleAudioSessionEvent(event) }
        )
    }

    func handleAudioSessionEvent(_ event: PlaybackAudioSessionObserver.Event) {
        switch event {
        case .interruption(.suspend):
            systemPaused = true
            waitingDebounce?.cancel()
            waiting = false
            player.pause()
            surfaceMessage = "Paused — audio interrupted"
        case .interruption(.resume):
            systemPaused = false
            surfaceMessage = nil
            if playing && !paused { player.play() }
        case .interruption(.stay):
            let wasSystemPaused = systemPaused
            systemPaused = false
            if wasSystemPaused { surfaceMessage = nil }
            if wasSystemPaused && playing {
                paused = true
                player.pause()
                message = "Paused — press Play to resume"
            }
        case .routeChange(let revokesIntent):
            guard revokesIntent else { return }
            systemPaused = false
            paused = true
            player.pause()
            message = "Paused — audio route disconnected"
            surfaceMessage = "Paused — audio route disconnected"
        case .interruption(.ignore):
            break
        }
    }

    private func endAudioSession() {
        guard ownsAudioSession else { return }
        ownsAudioSession = false
        deactivateAudioSession()
    }

    private func detach() {
        capacityOffers = []
        captions.detach()
        remoteCommands.stop()
        heartbeat?.cancel()
        heartbeat = nil
        channelChange?.cancel()
        channelChange = nil
        itemObserver?.cancel()
        itemObserver = nil
        itemEventTask?.cancel()
        itemEventTask = nil
        itemFailure = nil
        itemDidFail = false
        #if os(tvOS)
        displayCriteriaObservation?.invalidate()
        displayCriteriaObservation = nil
        #endif
        waitingDebounce?.cancel()
        waitingDebounce = nil
        waiting = false
        audioSessionObserver.stop()
        systemPaused = false
        behindEdgeSeconds = nil
        bufferedSeconds = nil
        pausedAt = nil
        attachedAt = nil
        watching = nil
        tuning = nil
        status = nil
        delivery = nil
        sessionId = nil
        player.pause()
        player.replaceCurrentItem(with: nil)
        #if os(tvOS)
        PlaybackDisplayCriteria.activeManager()?.preferredDisplayCriteria = nil
        #endif
        title = nil
        playing = false
        paused = false
    }
}

/// Whether the server took the last session's tuner back.
enum LiveTvRelease { case none, pending, confirmed, unconfirmed }

/// How the browse region is drawn. Persisted, because the choice between
/// surfing a list and planning off a grid is a habit rather than a mode.
enum LiveTvBrowseView: String, CaseIterable, Identifiable {
    case list
    case guide
    case recordings
    /// The library channels. Encore keeps them inside Live TV;
    /// every other layout has a tab for them and never shows this view.
    case channels

    var id: Self { self }
    var label: String {
        switch self {
        case .list: return "On now"
        case .guide: return "Guide"
        case .recordings: return "Recordings"
        case .channels: return "Channels"
        }
    }

    /// Encore's views on iPhone and iPad, whatever the width: no other page
    /// leads to Channels.
    static func offered(_ features: ServerFeatures) -> [Self] {
        allCases.filter { view in
            switch view {
            case .list, .guide: true
            case .recordings: features.recordings
            case .channels: features.libraryChannels
            }
        }
    }

    // `plurx.`-prefixed, like every other key in SettingsStore. (The plan
    // wrote this as a bare `liveTvView`; that would have been the only
    // unprefixed key in the client, so it is spelled the house way here.)
    private static let defaultsKey = "plurx.liveTvView"

    #if DEBUG
    /// Opens a screen test's page on a view that is never the saved one.
    static var testingStart: Self?
    #endif

    static func persisted(_ defaults: UserDefaults = .standard) -> Self {
        #if DEBUG
        if let testingStart { return testingStart }
        #endif
        guard let raw = defaults.string(forKey: defaultsKey), let view = Self(rawValue: raw),
              view != .channels
        else { return .list }
        return view
    }

    func persist(_ defaults: UserDefaults = .standard) {
        // Another layout could not draw it, so it is never the saved view.
        guard self != .channels else { return }
        defaults.set(rawValue, forKey: Self.defaultsKey)
    }
}

/// One grid's drawn geometry. Passed in rather than read from the statics, so
/// the slot width can follow the screen on a television without the phone's
/// fixed columns moving.
struct LiveTvGridDimensions: Equatable {
    let slotWidth: Double
    let rowHeight: Double
    let channelColumnWidth: Double
}

/// Half-hour geometry, shared by the phone grid and the tests.
enum LiveTvGridMetrics {
    static let slotSeconds = 1800
    #if os(iOS)
    static let rowHeight: Double = 56
    static let channelColumnWidth: Double = 128
    /// The station tile at the head of each row: logo, or callsign until one
    /// decodes. Inside the fixed column, so no slot geometry moves for it.
    static let stationChipWidth: CGFloat = 44
    static let stationChipHeight: CGFloat = 30
    static let stationChipGap: CGFloat = 5
    static let visibleSlots = 8
    static let horizontalInset: Double = 16
    /// The phone grid scrolls horizontally, so its column is a fixed size
    /// rather than a share of a width it does not have.
    static func pxPerSlot(contentWidth: Double) -> Double { 160 }
    #else
    static let rowHeight: Double = 74
    static let channelColumnWidth: Double = 200
    static let stationChipWidth: CGFloat = 72
    static let stationChipHeight: CGFloat = 44
    static let stationChipGap: CGFloat = 8
    static let visibleSlots = 4
    /// The grid draws 8 pt of padding on each side of its own content, so the
    /// slots have `contentWidth - 16` to share with the channel column.
    static let horizontalInset: Double = 16
    /// Slot width follows the screen: a hard-coded 300 left 35% of a 1920 pt
    /// screen empty and could never fit two hours.
    static func pxPerSlot(contentWidth: Double) -> Double {
        max(120, (contentWidth - horizontalInset - channelColumnWidth) / Double(visibleSlots))
    }
    #endif

    /// The TV grid owns its cell binding; touch retains companion-remote focus.
    static var remoteControlsManageFocus: Bool {
        #if os(tvOS)
        false
        #else
        true
        #endif
    }

    static func dimensions(contentWidth: Double) -> LiveTvGridDimensions {
        LiveTvGridDimensions(
            slotWidth: pxPerSlot(contentWidth: contentWidth),
            rowHeight: rowHeight,
            channelColumnWidth: channelColumnWidth
        )
    }

    /// The hours the client must ask for to fill `visibleSlots`, plus the
    /// hour of backfill the server prepends and one for the partial slot.
    static var requestedHours: Int { 6 }

    static func window(now: Int) -> LiveTvGuideWindow {
        let start = now - now % slotSeconds
        return window(start: start)
    }

    static func followingWindowStart(current: Int, now: Int, followsNow: Bool,
                                     available: LiveTvGuideWindow?) -> Int {
        guard followsNow else { return current }
        let start = window(now: now).start
        guard let available else { return start }
        return min(max(start, available.start), max(available.start, available.end - visibleSlots * slotSeconds))
    }

    static func window(start: Int) -> LiveTvGuideWindow {
        return LiveTvGuideWindow(start: start, end: start + visibleSlots * slotSeconds)
    }
}

/// One explicit scale for the whole screen. tvOS resolves the semantic styles
/// two to two and a half times larger than iOS does — `.subheadline` is 38 pt
/// and `.title2` 57 pt there — which is what made channel rows three feet
/// long. The iOS values below are exactly what the phone drew before, so the
/// phone does not move.
enum LiveTvType {
    #if os(tvOS)
    // Nothing a viewer reads from the couch is under 23 pt, the television
    // floor the rest of the app keeps. Only the capital-letter tags (badge,
    // eyebrow, station chip) sit just below it.
    static let title = Font.system(size: 30, weight: .semibold)
    static let primary = Font.system(size: 25, weight: .semibold)
    static let cell = Font.system(size: 24)
    static let secondary = Font.system(size: 23)
    static let tertiary = Font.system(size: 23)
    static let badge = Font.system(size: 19, weight: .bold)
    static let eyebrow = Font.system(size: 19, weight: .bold)
    static let chip = Font.system(size: 20, weight: .bold)
    static let surfaceTitle = Font.system(size: 46, weight: .semibold)
    static let surfaceBody = Font.system(size: 24)
    static let surfaceButton = Font.system(size: 24, weight: .semibold)
    static let surfaceMono = Font.system(size: 20, weight: .medium, design: .monospaced)
    static let surfaceEyebrow = Font.system(size: 22, weight: .medium, design: .monospaced)
    static let surfaceHint = Font.system(size: 18, design: .monospaced)
    #else
    static let title = Font.headline
    static let primary = Font.subheadline.weight(.semibold)
    static let cell = Font.caption
    static let secondary = Font.caption
    static let tertiary = Font.caption2
    static let badge = Font.system(size: 9, weight: .bold)
    static let eyebrow = Font.caption2.weight(.bold)
    static let chip = Font.system(size: 10.5, weight: .bold)
    #endif
}

struct LiveSurfaceChip: Equatable, Identifiable {
    enum Kind: String {
        case live, behind, signal, method, audio, clock
    }

    let kind: Kind
    let text: String
    var id: Kind { kind }
}

struct LiveTvAccessEventFacts: Equatable {
    let observedBitrate: Double
    let droppedFrames: Int
    let stalls: Int
}

struct LiveTvPlayerFacts: Equatable {
    let behindEdgeSeconds: Double?
    let bufferedSeconds: Double?
    let observedBitrate: Double?
    let droppedFrames: Int?
    let stalls: Int?
    let hasAccessEvents: Bool
    let attachedAt: Date?
    let asOf: Date
    var resolution: String? = nil
    /// The caption selection as the captions model words it; nil when it has
    /// nothing to say.
    var captionStatus: String? = nil

    static func capture(
        item: AVPlayerItem?,
        behindEdgeSeconds: Double?,
        bufferedSeconds: Double?,
        attachedAt: Date?,
        asOf: Date = Date(),
        captionStatus: String? = nil
    ) -> Self {
        let events = item?.accessLog()?.events.map {
            LiveTvAccessEventFacts(
                observedBitrate: $0.observedBitrate,
                droppedFrames: $0.numberOfDroppedVideoFrames,
                stalls: $0.numberOfStalls
            )
        } ?? []
        var facts = from(
            events: events,
            behindEdgeSeconds: behindEdgeSeconds,
            bufferedSeconds: bufferedSeconds,
            attachedAt: attachedAt,
            asOf: asOf
        )
        if let size = item?.presentationSize, size.width > 0, size.height > 0 {
            facts.resolution = "\(Int(size.width))×\(Int(size.height))"
        }
        facts.captionStatus = captionStatus
        return facts
    }

    static func from(
        events: [LiveTvAccessEventFacts],
        behindEdgeSeconds: Double?,
        bufferedSeconds: Double?,
        attachedAt: Date?,
        asOf: Date
    ) -> Self {
        func sumKnown(_ values: [Int]) -> Int? {
            let known = values.filter { $0 >= 0 }
            return known.isEmpty ? nil : known.reduce(0, +)
        }
        let rate = events.last?.observedBitrate
        return Self(
            behindEdgeSeconds: behindEdgeSeconds,
            bufferedSeconds: bufferedSeconds,
            observedBitrate: rate.flatMap { $0 >= 0 && $0.isFinite ? $0 : nil },
            droppedFrames: sumKnown(events.map(\.droppedFrames)),
            stalls: sumKnown(events.map(\.stalls)),
            hasAccessEvents: !events.isEmpty,
            attachedAt: attachedAt,
            asOf: asOf
        )
    }
}

private let liveTvClock: DateFormatter = {
    let formatter = DateFormatter()
    formatter.timeStyle = .short
    formatter.dateStyle = .none
    return formatter
}()

func liveTvTime(_ unix: Int) -> String {
    liveTvClock.string(from: Date(timeIntervalSince1970: TimeInterval(unix)))
}

func liveTvTechnicalSummary(_ channel: LiveTvChannel, status: LiveTvStatus?, delivery: LiveTvDelivery? = nil) -> String {
    var facts = [String]()
    facts.append((status?.delivery ?? delivery)?.playbackMethod ?? "Playback method unavailable")
    if let source = channel.sourceFormatDescription { facts.append("Source: \(source)") }
    if let value = status?.signal?.strengthPercent { facts.append("strength \(value)%") }
    if let value = status?.signal?.qualityPercent { facts.append("quality \(value)%") }
    if let value = status?.signal?.symbolQualityPercent { facts.append("symbol \(value)%") }
    return facts.joined(separator: " · ")
}

struct LiveTvFormatBadges: View {
    let channel: LiveTvChannel
    /// Over the full-screen picture: readable from the couch, white on video.
    var large = false

    var body: some View {
        if !channel.formatBadges.isEmpty {
            HStack(spacing: large ? 10 : 4) {
                ForEach(channel.formatBadges, id: \.self) { badge in
                    if large {
                        Text(badge)
                            .font(.system(size: 21, weight: .bold))
                            .foregroundStyle(.white.opacity(0.9))
                            .padding(.horizontal, 14).padding(.vertical, 5)
                            .overlay(Capsule().stroke(.white.opacity(0.45), lineWidth: 1.5))
                    } else {
                        Text(badge)
                            .font(LiveTvType.badge)
                            .foregroundStyle(Palette.muted)
                            .padding(.horizontal, 5).padding(.vertical, 2)
                            .overlay(Capsule().stroke(Palette.outline))
                    }
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Source format: \(channel.formatBadges.joined(separator: ", "))")
        }
    }
}

/// One channel row: chip, number and callsign, what is on with a bar to its
/// end, and when it ends. A protected channel is dimmed, never hidden.
///
/// Lists are tall and narrow. The row is a fixed three-column grid —
/// chip · text · trailing — with no `Spacer` pushing glyphs to a far edge,
/// because in a 620 pt column that edge is three feet away on a television.
struct LiveTvChannelRow: View {
    let channel: LiveTvChannel
    /// The guide's station artwork (`LiveTvPlayerController.stationLogo`). Required,
    /// not defaulted: a row built without it is how the native guides went
    /// without logos while the web had them.
    let logo: String?
    let airing: LiveTvAiring
    let selected: Bool

    #if os(tvOS)
    private let chipWidth: CGFloat = 84
    private let chipHeight: CGFloat = 34
    private let rowHeight: CGFloat = 72
    private let columnGap: CGFloat = 14
    private let barHeight: CGFloat = 3
    private let cornerRadius: CGFloat = 10
    private var stationName: String { channel.guideName }
    #else
    private let chipWidth: CGFloat = 52
    private let chipHeight: CGFloat = 32
    private let rowHeight: CGFloat = 78
    private let columnGap: CGFloat = 10
    private let barHeight: CGFloat = 3
    private let cornerRadius: CGFloat = 8
    private var stationName: String { String(channel.guideName.prefix(5)) }
    #endif

    private var endsAt: String? { airing.now.map { "until \(liveTvTime($0.end))" } }

    #if os(tvOS)
    /// Set by `LiveTvChannelButtonStyle`: a focused row is a solid white
    /// plate, so every colour inside it inverts with it.
    @Environment(\.liveTvRowFocused) private var focused

    var body: some View {
        let ink = focused ? Palette.bg : Palette.onBg
        let quiet = focused ? Palette.bg.opacity(0.68) : Palette.muted
        HStack(alignment: .center, spacing: 22) {
            // Number and callsign; the station's logo stands in for the
            // callsign where the guide has artwork for it.
            VStack(alignment: .leading, spacing: 4) {
                Text(channel.guideNumber)
                    .font(.system(size: 26, weight: .semibold))
                    .foregroundStyle(ink)
                    .lineLimit(1)
                if logo != nil {
                    LiveTvStationChip(name: channel.guideName, logo: logo, width: chipWidth, height: chipHeight,
                                      background: focused ? Palette.bg.opacity(0.08) : Palette.surfaceHi,
                                      foreground: quiet)
                } else {
                    Text(channel.guideName)
                        .font(.system(size: 22, weight: .medium))
                        .foregroundStyle(quiet)
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                }
            }
            .frame(width: 96, alignment: .leading)
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(channel.watchable ? (airing.now?.title ?? channel.guideName) : channel.guideName)
                        .font(.system(size: 27, weight: .semibold))
                        .foregroundStyle(ink)
                        .lineLimit(1)
                    Spacer(minLength: 8)
                    if selected {
                        HStack(spacing: 8) {
                            Circle().fill(Palette.accent).frame(width: 10, height: 10)
                            Text("WATCHING").font(.system(size: 22, weight: .bold))
                        }
                        .foregroundStyle(Palette.accent)
                        .fixedSize()
                    }
                    if channel.favorite {
                        Image(systemName: "star.fill").font(.system(size: 22, weight: .medium))
                            .foregroundStyle(quiet)
                    }
                    if !channel.watchable {
                        Image(systemName: "lock").font(.system(size: 22, weight: .medium))
                            .foregroundStyle(quiet)
                    }
                }
                if !channel.watchable {
                    Text("Protected · not playable")
                        .font(.system(size: 21, weight: .medium)).foregroundStyle(quiet).lineLimit(1)
                } else if let now = airing.now {
                    Text(["Until \(liveTvTime(now.end))", airing.next.map { "Next: \($0.title)" }]
                        .compactMap { $0 }.joined(separator: " · "))
                        .font(.system(size: 21, weight: .medium)).foregroundStyle(quiet).lineLimit(1)
                    LiveTvProgressLine(value: airing.progress ?? 0, height: 4,
                                       track: focused ? Palette.bg.opacity(0.16) : Palette.outline)
                } else {
                    Text("No programme information")
                        .font(.system(size: 21, weight: .medium)).foregroundStyle(quiet).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 14)
        .frame(minHeight: 100)
        .opacity(Palette.rowOpacity(available: channel.watchable, faded: 0.55))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }
    #else
    var body: some View {
        HStack(alignment: .center, spacing: columnGap) {
            LiveTvStationChip(name: stationName, logo: logo, width: chipWidth, height: chipHeight)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(channel.title).font(LiveTvType.primary).lineLimit(1)
                    if selected {
                        Text("● LIVE")
                            .font(LiveTvType.eyebrow)
                            .foregroundStyle(Palette.accent)
                    }
                    LiveTvFormatBadges(channel: channel)
                }
                if !channel.watchable {
                    Text("Protected · not playable")
                        .font(LiveTvType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                } else if let now = airing.now {
                    Text(now.title).font(LiveTvType.secondary).lineLimit(1)
                    LiveTvProgressLine(value: airing.progress ?? 0, height: barHeight)
                    #if os(iOS)
                    Text([endsAt, airing.next.map { "Next: \($0.title)" }]
                        .compactMap { $0 }.joined(separator: " · "))
                        .font(LiveTvType.tertiary).foregroundStyle(Palette.muted).lineLimit(1)
                    #endif
                } else {
                    Text("No programme information")
                        .font(LiveTvType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            VStack(alignment: .trailing, spacing: 2) {
                if channel.favorite {
                    Image(systemName: "star.fill").foregroundStyle(Palette.accent)
                }
                if !channel.watchable {
                    Image(systemName: "lock").foregroundStyle(Palette.muted)
                }
                #if os(tvOS)
                if let endsAt {
                    Text(endsAt).font(LiveTvType.tertiary).foregroundStyle(Palette.muted)
                }
                #endif
            }
            .fixedSize()
        }
        .padding(.horizontal, columnGap)
        .frame(minHeight: rowHeight)
        .background(selected ? Palette.surfaceHi : Color.clear,
                    in: RoundedRectangle(cornerRadius: cornerRadius))
        .overlay {
            if selected {
                RoundedRectangle(cornerRadius: cornerRadius).stroke(Palette.accent, lineWidth: 1)
            }
        }
        .opacity(Palette.rowOpacity(available: channel.watchable, faded: 0.55))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }
    #endif
}

#if os(tvOS)
private struct LiveTvRowFocusedKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    /// Whether the channel row's button has focus, handed down by
    /// `LiveTvChannelButtonStyle` so the row can invert its ink.
    var liveTvRowFocused: Bool {
        get { self[LiveTvRowFocusedKey.self] }
        set { self[LiveTvRowFocusedKey.self] = newValue }
    }
}
#endif

/// A flat progress line. `ProgressView` on tvOS draws a inset capsule with its
/// own generous padding, which is a bar in a row that has 72 pt to spend.
struct LiveTvProgressLine: View {
    let value: Double
    var height: CGFloat = 3
    var track: Color = Palette.outline

    var body: some View {
        GeometryReader { proxy in
            ZStack(alignment: .leading) {
                Capsule().fill(track)
                Capsule().fill(Palette.accent)
                    .frame(width: proxy.size.width * min(max(value, 0), 1))
            }
        }
        .frame(height: height)
    }
}

#if os(tvOS)
/// A television list row owns its focus contrast. The platform's default
/// white plate hid the channel text and stretched across the full List while
/// the accent tint turned the page actions into blank red capsules.
private struct LiveTvChannelButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body {
        Body(configuration: configuration)
    }

    fileprivate struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            // The row owns its own padding and its watching mark; the style
            // owns focus alone, so a 620 pt column stays a 620 pt column.
            // White means focus: a solid plate with dark ink, no stroke.
            configuration.label
                .environment(\.liveTvRowFocused, isFocused)
                .foregroundStyle(isFocused ? Palette.bg : Palette.onBg)
                .background(
                    isFocused ? Palette.onBg : Color.clear,
                    in: RoundedRectangle(cornerRadius: 14, style: .continuous)
                )
                .shadow(color: .black.opacity(isFocused ? 0.35 : 0), radius: 14, y: 6)
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.012 : (configuration.isPressed ? 0.99 : 1)))
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// Programme cells need an explicit focus ring. A plain tvOS button still
/// participates in focus, but gives the viewer no stable visual target; the
/// details pane changing somewhere else then makes a correct move look random.
private struct LiveTvGuideButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body {
        Body(configuration: configuration)
    }

    fileprivate struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .foregroundStyle(Palette.onBg)
                .overlay {
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .stroke(isFocused ? Palette.onBg : .clear,
                                lineWidth: isFocused ? 4 : 0)
                }
                .scaleEffect(reduceMotion ? 1 : (configuration.isPressed ? 0.99 : 1))
                .shadow(color: Palette.onBg.opacity(isFocused ? 0.18 : 0), radius: 10)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.1), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}
#endif

#if os(tvOS)
/// The picture is a focus target now — Select on it is Fullscreen, which is
/// what let "Return to live" leave the toolbar. It needs a ring of its own:
/// a plain button around an AVPlayerLayer shows no focus at all.
private struct LiveTvPictureButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body {
        Body(configuration: configuration)
    }

    fileprivate struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .overlay {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .stroke(isFocused ? Palette.accent : .clear, lineWidth: isFocused ? 4 : 0)
                }
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}
#endif

private struct LiveTvGuideScrollOriginKey: PreferenceKey {
    static var defaultValue: CGPoint = .zero
    static func reduce(value: inout CGPoint, nextValue: () -> CGPoint) {
        value = nextValue()
    }
}

/// Earlier / Now / Later. Three chips in the grid's own header rather than
/// three more full-height buttons in the page toolbar.
struct LiveTvGuidePaging {
    let canEarlier: Bool
    let canLater: Bool
    let earlier: () -> Void
    let now: () -> Void
    let later: () -> Void
    /// Encore names the day beside them and marks Now while the grid follows it.
    var followsNow = false
    var day: String? = nil
}

/// Which part of the grid Up left from, so the page can put focus on what
/// sits directly above it rather than on one fixed control. Cells are under
/// the stage's actions; the paging chips (and the header column beneath them)
/// are under the picture.
enum LiveTvGuideTopEdge: Equatable {
    case cells
    case pagingChips
}

/// The half-hour grid. One horizontal offset shared by every row, so the
/// channel column and the times cannot drift apart from the cells.
struct LiveTvGuideGrid: View {
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    var onRemoteProgramme: ((LiveTvChannel, LiveTvProgramme) -> Void)? = nil
    private struct FocusKey: Hashable {
        let channelId: String
        let programmeStart: Int?
        let channelHeader: Bool
        /// The header's paging chips. They live inside the grid, so they live
        /// inside the remote adapter, and `onMoveCommand` swallows every
        /// direction it receives — a focusable in here with no key of its own
        /// is a focus trap with no way out.
        var paging: Int? = nil
    }

    let layout: LiveTvGridLayout
    /// Drawn geometry. On a television the slot width is derived from the
    /// space the grid actually got, so two hours always fit the screen.
    let dimensions: LiveTvGridDimensions
    let slots: [Int]
    let playingChannelId: String?
    /// What the DVR knows about each airing, from the one read of the schedule
    /// and the reminders that each guide load makes. Empty while recording is
    /// off or before that read lands, which draws exactly the grid that
    /// existed before any of this — every mark is an overlay, so no row, slot
    /// or type size moves to make room for one.
    var marks = DvrMarks()
    /// Only the running-capture underline uses it; nothing in the geometry
    /// depends on the clock.
    var now = 0
    let onAiring: (LiveTvChannel) -> Void
    let onFuture: (LiveTvChannel, LiveTvProgramme) -> Void
    let restoreChannelId: String?
    let restoreProgrammeStart: Int?
    let restoreChannelHeader: Bool
    let restoreAnchorTime: Int?
    let onFocus: (LiveTvChannel, LiveTvProgramme?, Bool, Int?) -> Void
    /// Up from the first row. The grid has already released focus; the page
    /// names what is directly above the edge the press left from.
    let onTopBoundary: (LiveTvGuideTopEdge) -> Void
    let restoreRequest: Int
    let restoreAllowed: Bool
    let onFocusOwnershipChanged: (Bool) -> Void
    /// Earlier / Now / Later, drawn as chips in the header's channel column
    /// instead of three more buttons in the page toolbar.
    var paging: LiveTvGuidePaging? = nil
    /// Encore's grid: taller rows, white focus, the day and its three time
    /// steps in a row of their own above the times. The focus rules are shared.
    var encore = false
    /// Encore on touch: the same grid, on the page edge, without codec names.
    var encoreTouch = false
    /// A fuller name for a programme than the guide's own. It changes the words
    /// in the cell and never which cell it is, so focus stays through it.
    var cellTitle: ((String, LiveTvProgramme) -> String?)? = nil
    /// What a row with no programmes says, where that is not Live TV's answer.
    var emptyCell: ((LiveTvChannel) -> (title: String, detail: String?)?)? = nil
    /// The programme whose panel is open keeps an outline.
    var openCell: (channelId: String, start: Int)? = nil
    @State private var scrollOrigin = CGPoint.zero
    @State private var anchorTime: Int?
    @State private var focusCoordinator = LiveTvGuideFocusCoordinator()
    /// A restore the coordinator has permitted. Bumped by the yielded task and
    /// applied by `onChange`, because the task body holds the view value it
    /// was created with: after a window change its `layout` and `restore*`
    /// inputs are the OLD ones, and a restore written from there put focus on
    /// a cell that no longer existed — or on the header the press had just
    /// left. `onChange` runs against the current view, so it sees the layout
    /// the restore is meant for.
    @State private var restoreTick = 0
    /// The position an explicit request asked for, copied when the request
    /// arrives and held until the restore lands. The parent's `restore*`
    /// inputs cannot be read for this at restore time: an engine-driven
    /// arrival on some cell in between — the Guide pill removed under the
    /// finger that pressed it — runs `onFocus`, and the parent then
    /// remembers THAT cell. Restoring from the parent would write the
    /// accident back and call it a success.
    @State private var requestedTarget: LiveTvGuideFocusPosition?
    @State private var lastRequestSeen = 0
    /// Right past the last cell / left past the header asked for the next
    /// window; when the new layout arrives, land on this row's edge cell.
    @State private var pendingLanding: (channelId: String, edge: LiveTvGuidePageLanding)?
    @FocusState private var focusedCell: FocusKey?
    @State private var focusDestination: FocusKey?
    @State private var focusDestinationRevision = 0
    private var headerHeight: CGFloat {
        #if os(tvOS)
        if encore { return EncoreLiveMetrics.guideHeaderHeight }
        #endif
        return 42
    }
    /// The space either side of the rows. Encore's start on the page edge.
    private var gutter: CGFloat { encore || encoreTouch ? 0 : 8 }
    private var scrollAxes: Axis.Set {
        #if os(tvOS)
        .vertical
        #else
        [.horizontal, .vertical]
        #endif
    }

    var body: some View {
        ScrollViewReader { scroll in guideScroll(scroll) }
    }

    private func guideScroll(_ scroll: ScrollViewProxy) -> some View {
        ScrollView(scrollAxes) {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(layout.rows, id: \.channel.id) { row in
                    HStack(spacing: 0) {
                        Button { onAiring(row.channel) } label: {
                            #if os(tvOS)
                            if encore {
                                EncoreGuideChannel(channel: row.channel, watching: row.channel.id == playingChannelId)
                            } else { stationHeader(row) }
                            #else
                            stationHeader(row)
                            #endif
                        }
                        #if os(tvOS)
                        .modifier(GuideButton(encore: encore, plain: true))
                        .frame(width: dimensions.channelColumnWidth, height: dimensions.rowHeight, alignment: .leading)
                        .focused(
                            $focusedCell,
                            equals: FocusKey(
                                channelId: row.channel.id,
                                programmeStart: nil,
                                channelHeader: true
                            )
                        )
                        .modifier(cellInput(for: FocusKey(
                                channelId: row.channel.id,
                                programmeStart: nil,
                                channelHeader: true
                            )))
                        #else
                        .buttonStyle(.plain)
                        #endif
                        .remoteControl("live:channel:" + row.channel.id, label: row.channel.title, enabled: row.channel.watchable, managesFocus: LiveTvGridMetrics.remoteControlsManageFocus) { onAiring(row.channel) }
                        .background(Palette.bg)
                        // The header is part of the vertical scroll content,
                        // so focus can reveal every row. Cancel only the
                        // horizontal content offset to keep the column pinned.
                        .offset(x: -scrollOrigin.x)
                        .zIndex(2)
                        ZStack(alignment: .topLeading) {
                            // An empty row is a channel with no guide data, not
                            // a channel that went away.
                            Color.clear.frame(width: layout.totalWidth,
                                              height: dimensions.rowHeight)
                            ForEach(row.cells, id: \.programme.id) { cell in programmeButton(row, cell) }
                            if row.cells.isEmpty { emptyButton(row) }
                        }
                    }
                    #if os(tvOS)
                    .onAppear { realizeFocusDestination(in: row.channel.id) }
                    #endif
                    .frame(height: dimensions.rowHeight)
                    .id(row.channel.id)
                }
            }
            .frame(width: dimensions.channelColumnWidth + layout.totalWidth)
            .padding(.horizontal, gutter)
            #if os(iOS)
            .background {
                GeometryReader { proxy in
                    Color.clear.preference(
                        key: LiveTvGuideScrollOriginKey.self,
                        value: proxy.frame(in: .named("live-tv-guide-scroll")).origin
                    )
                }
            }
            #endif
            .overlay(alignment: .topLeading) {
                if let nowX = layout.nowX {
                    Rectangle().fill(encore || encoreTouch ? Palette.accent : .red).frame(width: 2)
                        .offset(x: dimensions.channelColumnWidth + nowX + gutter)
                        .accessibilityHidden(true)
                }
            }
        }
        #if os(tvOS)
        .task(id: focusDestinationRevision) {
            guard let target = focusDestination else { return }
            let revision = focusDestinationRevision
            if target.paging == nil { scroll.scrollTo(target.channelId, anchor: encore ? nil : .center) }
            await Task.yield()
            guard !Task.isCancelled, revision == focusDestinationRevision else { return }
            // Armed until native focus confirms it (onChange(of: focusedCell)).
            // A lazy row that is not realized yet takes it on appearance.
            focusedCell = target
        }
        .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
            guard remoteNavigation.activeScope == "live-tv",
                  let key = remoteNavigation.requestedFocus else { return }
            for row in layout.rows {
                if key == "live:channel:" + row.channel.id {
                    requestCellFocus(FocusKey(channelId: row.channel.id, programmeStart: nil, channelHeader: true))
                    return
                }
                if let cell = row.cells.first(where: { key == "live:programme:" + row.channel.id + ":" + String($0.programme.start) }) {
                    anchorTime = cell.programme.start + (cell.programme.end - cell.programme.start) / 2
                    requestCellFocus(FocusKey(channelId: row.channel.id, programmeStart: cell.programme.start, channelHeader: false))
                    return
                }
            }
        }
        .onAppear { updateRemoteGuideOrder() }
        .onChange(of: remoteGuideKeys) { _, _ in updateRemoteGuideOrder() }
        #endif
        .accessibilityIdentifier("live-guide-grid")
        .coordinateSpace(name: "live-tv-guide-scroll")
        #if os(iOS)
        // A lineup shorter than the page starts at the top, under its time
        // heading, instead of floating in the middle of the space.
        .defaultScrollAnchor(.topLeading)
        .onPreferenceChange(LiveTvGuideScrollOriginKey.self) { scrollOrigin = $0 }
        #endif
        .safeAreaInset(edge: .top, spacing: 0) {
            // The time strip is wider than a phone. Measure the viewport
            // instead of letting its intrinsic width push the scroll view
            // (and every station row) off the side of the screen.
            GeometryReader { geometry in
                ZStack(alignment: .topLeading) {
                    Palette.bg.frame(height: headerHeight)
                    #if os(tvOS)
                    if encore { encoreHeader }
                    #endif
                    if !encore {
                    HStack(spacing: 0) {
                        ForEach(slots, id: \.self) { at in
                            Text(liveTvTime(at))
                                .font(LiveTvType.tertiary).foregroundStyle(Palette.muted)
                                .padding(.leading, 6)
                                .frame(width: dimensions.slotWidth, height: headerHeight,
                                       alignment: .leading)
                                .overlay(alignment: .leading) {
                                    Rectangle().fill(Palette.outline).frame(width: 1)
                                }
                        }
                    }
                    .offset(x: dimensions.channelColumnWidth + gutter + scrollOrigin.x)
                    .frame(height: headerHeight)
                    .clipped()
                    if let paging {
                        HStack(spacing: 6) {
                            pagingChip("‹", index: 0, enabled: paging.canEarlier, action: paging.earlier)
                            pagingChip("Now", index: 1, enabled: true, action: paging.now)
                            pagingChip("›", index: 2, enabled: paging.canLater, action: paging.later)
                        }
                        .padding(.leading, 8)
                        .frame(width: dimensions.channelColumnWidth + 8, height: headerHeight,
                               alignment: .leading)
                    }
                    }
                }
                .frame(width: geometry.size.width, height: headerHeight, alignment: .topLeading)
                .clipShape(Rectangle().inset(by: encore ? -8 : 0))
            }
            .frame(height: headerHeight)
        }
        #if os(tvOS)
        .onChange(of: focusedCell) { _, target in
            if target == focusDestination { focusDestination = nil }
            // A focused paging chip is inside the grid but is not the grid
            // owning a cell: claiming ownership here would arm the restore
            // pass, which would then take the focus straight back off the chip.
            guard let target, target.paging == nil else {
                // A landing is for the row it left from; leaving the cells
                // (to the chips, the stage, or nothing) ends it.
                pendingLanding = nil
                // While a requested restore is outstanding, an arrival on a
                // chip is the engine's accident, not the viewer leaving:
                // reporting it would drop `restoreAllowed` and deny the
                // restore that is about to correct it.
                guard requestedTarget == nil else { return }
                focusCoordinator.focusChanged(active: false)
                onFocusOwnershipChanged(false)
                return
            }
            focusCoordinator.focusChanged(active: true)
            onFocusOwnershipChanged(true)
            // Once focus is on a programme cell again — the landing itself,
            // or a press the viewer made in the meantime — a landing has
            // nothing left to do.
            if !target.channelHeader { pendingLanding = nil }
            guard
                  let row = layout.rows.first(where: { $0.channel.id == target.channelId })
            else { return }
            let programme = target.programmeStart.flatMap { start in
                row.cells.first(where: { $0.programme.start == start })?.programme
            }
            // Native spatial focus may briefly choose another programme in
            // the row. Only explicit horizontal navigation/restore changes
            // the time anchor; vertical browsing must stay at the same time.
            if anchorTime == nil { anchorTime = now }
            onFocus(row.channel, programme, target.channelHeader, anchorTime)
        }
        .onChange(of: anchorTime) { _, _ in
            guard let target = focusedCell, target.paging == nil,
                  let row = layout.rows.first(where: { $0.channel.id == target.channelId }) else { return }
            let programme = row.cells.first(where: { $0.programme.start == target.programmeStart })?.programme
            onFocus(row.channel, programme, target.channelHeader, anchorTime)
        }
        .onChange(of: restoreAllowed) { _, allowed in
            if !allowed {
                focusCoordinator.leave()
                pendingLanding = nil
                requestedTarget = nil
            }
        }
        // Content changes may reconcile the currently focused cell, but they
        // cannot create focus ownership. Only a new explicit request or a
        // grid that still owns focus receives a valid post-yield ticket.
        .task(id: gridRestoreIdentity) {
            // The task starts in the render that carried the new request, so
            // the parent's inputs are the requested position right now — and
            // only right now. Copy them (see `requestedTarget`).
            if restoreRequest > lastRequestSeen {
                lastRequestSeen = restoreRequest
                requestedTarget = LiveTvGuideFocusPosition(
                    channelId: restoreChannelId ?? "",
                    programmeStart: restoreProgrammeStart,
                    channelHeader: restoreChannelHeader,
                    anchorTime: restoreAnchorTime
                )
            }
            guard let ticket = focusCoordinator.beginRestore(
                request: restoreRequest,
                ownerRequested: restoreAllowed
            ) else { return }
            await Task.yield()
            guard !Task.isCancelled else { return }
            guard focusCoordinator.permits(ticket, ownerRequested: restoreAllowed) else {
                // A press or a departure overtook the request; it is done.
                requestedTarget = nil
                return
            }
            // Not the restore itself from here: see `restoreTick`.
            restoreTick &+= 1
        }
        .onChange(of: restoreTick) { _, _ in restoreFocus() }
        #endif
    }

    private func programmeButton(_ row: LiveTvGridRow, _ cell: LiveTvGridCell) -> some View {
        let mark = marks.mark(channelId: row.channel.id,
                              airingStart: cell.programme.start)
        return Button {
            // A cell's actions live in the programme
            // sheet, so every cell opens it — including
            // the one on air, which is otherwise the
            // only cell a viewer cannot record. The On
            // now list keeps the one-tap path to the
            // picture, and the sheet puts Watch first.
            //
            // This was `#if os(iOS)` and tvOS took the
            // other branch, so the television — the
            // surface the DVR acceptance starts from —
            // was the one place a viewer could not
            // record what they were watching.
            onFuture(row.channel, cell.programme)
        } label: {
            #if os(tvOS)
            if encore { encoreCell(cell, channelId: row.channel.id).dvrCellMark(mark, now: now) }
            else { programmeCell(cell, channelId: row.channel.id).dvrCellMark(mark, now: now) }
            #else
            programmeCell(cell, channelId: row.channel.id).dvrCellMark(mark, now: now)
            #endif
        }
        #if os(tvOS)
        .modifier(GuideButton(encore: encore, airing: cell.airing))
        .focused(
            $focusedCell,
            equals: FocusKey(
                channelId: row.channel.id,
                programmeStart: cell.programme.start,
                channelHeader: false
            )
        )
        .modifier(cellInput(for: FocusKey(
                channelId: row.channel.id,
                programmeStart: cell.programme.start,
                channelHeader: false
            )))
        #else
        .buttonStyle(.plain)
        #endif
        .modifier(LiveRemoteProgrammeControl(channel: row.channel, programme: cell.programme, activate: onRemoteProgramme))
        .offset(x: cell.left + (encore ? 0 : 3), y: encore ? 4 : 5)
        .accessibilityIdentifier("live-guide-programme:" + row.channel.id + ":" + String(cell.programme.start))
        .accessibilityLabel(
            "\(row.channel.title), \(cell.programme.title), "
            + "\(liveTvTime(cell.programme.start)) to \(liveTvTime(cell.programme.end))"
            + (mark.map { ", \($0.accessibilityDescription)" } ?? ""))
    }

    private func emptyButton(_ row: LiveTvGridRow) -> some View {
        Button { onAiring(row.channel) } label: {
            #if os(tvOS)
            if encore {
                let words = emptyCell?(row.channel) ?? ("No programme information", "Watch live")
                EncoreGuideCell(title: words.title, detail: words.detail,
                                width: max(layout.totalWidth - 6, 120), airing: false, progress: nil)
            } else { plainEmptyCell(row.channel) }
            #else
            plainEmptyCell(row.channel)
            #endif
        }
        #if os(tvOS)
        .modifier(GuideButton(encore: encore))
        .focused(
            $focusedCell,
            equals: FocusKey(
                channelId: row.channel.id,
                programmeStart: nil,
                channelHeader: false
            )
        )
        .modifier(cellInput(for: FocusKey(
                channelId: row.channel.id,
                programmeStart: nil,
                channelHeader: false
            )))
        #else
        .buttonStyle(.plain)
        #endif
        .offset(x: encore ? 0 : 3, y: encore ? 4 : 5)
        .accessibilityIdentifier("live-guide-empty:" + row.channel.id)
    }

    private func programmeCell(_ cell: LiveTvGridCell, channelId: String) -> some View {
        Text(cellTitle?(channelId, cell.programme) ?? cell.programme.title)
            .font(LiveTvType.cell).lineLimit(1)
            .padding(.horizontal, 8)
            .frame(width: max(cell.width - 6, 24),
                   height: dimensions.rowHeight - 10,
                   alignment: .leading)
            .background(cell.airing ? Palette.surfaceHi : Palette.surface)
            .overlay(
                RoundedRectangle(cornerRadius: 6).stroke(
                    (openCell?.channelId == channelId && openCell?.start == cell.programme.start) || (cell.airing && channelId == playingChannelId)
                        ? Palette.accent : Palette.outline,
                    lineWidth: 1)
            )
            .clipShape(RoundedRectangle(cornerRadius: 6))
    }

    private func plainEmptyCell(_ channel: LiveTvChannel) -> some View {
        let words = emptyCell?(channel)
        return Text(words.map { [$0.title, $0.detail].compactMap { $0 }.joined(separator: " · ") }
             ?? "No programme information · Watch live")
            .font(LiveTvType.cell).lineLimit(1)
            .padding(.horizontal, 8)
            .frame(width: max(layout.totalWidth - 6, 120),
                   height: dimensions.rowHeight - 10,
                   alignment: .leading)
            .background(Palette.surface)
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(Palette.outline))
            .clipShape(RoundedRectangle(cornerRadius: 6))
    }

    private func stationHeader(_ row: LiveTvGridRow) -> some View {
        HStack(spacing: LiveTvGridMetrics.stationChipGap) {
            // Only a station with artwork gives up header width
            // to a tile — the name column already says the
            // callsign, and the layout knows before any load.
            if let logo = row.logo {
                LiveTvStationChip(
                    name: row.channel.guideName,
                    logo: logo,
                    width: LiveTvGridMetrics.stationChipWidth,
                    height: LiveTvGridMetrics.stationChipHeight,
                    font: LiveTvType.badge
                )
            }
            VStack(alignment: .leading, spacing: 1) {
                // A channel made from the library has a name and no number.
                if !row.channel.guideNumber.isEmpty {
                    Text(row.channel.guideNumber).font(LiveTvType.secondary.weight(.semibold))
                        .foregroundStyle(encoreTouch && row.channel.id == playingChannelId ? AnyShapeStyle(Palette.tint) : AnyShapeStyle(.primary))
                }
                Text(row.channel.guideName).font(LiveTvType.badge)
                    .foregroundStyle(row.channel.guideNumber.isEmpty
                                     ? AnyShapeStyle(encoreTouch && row.channel.id == playingChannelId ? Palette.tint : Palette.onBg)
                                     : AnyShapeStyle(Palette.muted))
                    .lineLimit(row.channel.guideNumber.isEmpty ? 2 : 1)
                #if !os(tvOS)
                if !encoreTouch { LiveTvFormatBadges(channel: row.channel).fixedSize() }
                #endif
            }
            .frame(width: max(1, dimensions.channelColumnWidth - 12
                - (row.logo == nil ? 0 : Double(LiveTvGridMetrics.stationChipWidth + LiveTvGridMetrics.stationChipGap))),
                   alignment: .leading)
            .clipped()
        }
        .padding(.horizontal, encoreTouch ? 0 : 6)
        .frame(width: dimensions.channelColumnWidth,
               height: dimensions.rowHeight,
               alignment: .leading)
    }

    @ViewBuilder private func pagingChip(
        _ label: String, index: Int, enabled: Bool, action: @escaping () -> Void
    ) -> some View {
        // Dimmed and inert at the limit, never `.disabled`: a focused chip
        // that becomes disabled — which is exactly what pressing ‹ does when
        // it reaches the guide's first hour — loses focus, and the engine
        // puts it somewhere the viewer did not ask for.
        Button(action: { if enabled { action() } }) {
            Text(label)
                .font(LiveTvType.secondary)
                .padding(.horizontal, 8)
                .frame(height: 34)
                .background(Palette.surfaceHi, in: RoundedRectangle(cornerRadius: 6))
        }
        #if os(tvOS)
        .buttonStyle(LiveTvGuideButtonStyle())
        .focusEffectDisabled()
        .focused($focusedCell, equals: pagingKey(index))
        .modifier(cellInput(for: pagingKey(index)))
        #else
        .buttonStyle(.plain)
        .disabled(!enabled)
        #endif
        .opacity(enabled ? 1 : 0.4)
        .accessibilityHint(enabled ? "" : "No more guide in this direction")
    }

    #if os(tvOS)
    /// The house guide button, or Encore's white plate.
    private struct GuideButton: ViewModifier {
        let encore: Bool
        var airing = false
        var plain = false
        @ViewBuilder func body(content: Content) -> some View {
            if encore {
                content.buttonStyle(EncoreGuideCellStyle(airing: airing, plain: plain)).focusEffectDisabled()
            } else {
                content.buttonStyle(LiveTvGuideButtonStyle()).focusEffectDisabled()
            }
        }
    }

    private func encoreCell(_ cell: LiveTvGridCell, channelId: String) -> some View {
        let width = max(cell.width - 8, 24)
        return EncoreGuideCell(
            title: cellTitle?(channelId, cell.programme) ?? cell.programme.title,
            detail: "\(liveTvTime(cell.programme.start)) – \(liveTvTime(cell.programme.end))",
            width: width, airing: cell.airing,
            // Ends where the now line crosses the cell.
            progress: cell.airing ? layout.nowX.map { ($0 - cell.left) / width } : nil)
            .overlay {
                if let openCell, openCell == (channelId, cell.programme.start) {
                    RoundedRectangle(cornerRadius: EncoreLiveMetrics.radius, style: .continuous).strokeBorder(MarqueeTVFocus.fill, lineWidth: 4)
                }
            }
    }

    /// Earlier · Now · Later and the day, then the times.
    private var encoreHeader: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 16) {
                if let paging {
                    encorePagingChip("Earlier", index: 0, enabled: paging.canEarlier, action: paging.earlier)
                    encorePagingChip("Now", index: 1, enabled: true, active: paging.followsNow, action: paging.now)
                    encorePagingChip("Later", index: 2, enabled: paging.canLater, action: paging.later)
                    if let day = paging.day {
                        Text(day).font(EncoreLiveMetrics.headerFont).foregroundStyle(Palette.muted).padding(.leading, 12)
                    }
                }
            }
            .frame(height: EncoreLiveMetrics.guidePagingHeight)
            HStack(spacing: 0) {
                ForEach(slots, id: \.self) { at in
                    Text(liveTvTime(at)).font(EncoreLiveMetrics.headerFont).foregroundStyle(Palette.onBg)
                        .frame(width: dimensions.slotWidth, alignment: .leading)
                }
            }
            .padding(.leading, dimensions.channelColumnWidth)
            .frame(height: EncoreLiveMetrics.guideTimeHeight, alignment: .top)
        }
    }

    private func encorePagingChip(_ label: String, index: Int, enabled: Bool, active: Bool = false,
                                  action: @escaping () -> Void) -> some View {
        Button(label) { if enabled { action() } }
            .encoreLiveTool(active: active, height: EncoreLiveMetrics.guidePagingHeight)
            .focused($focusedCell, equals: pagingKey(index))
            .modifier(cellInput(for: pagingKey(index)))
            .opacity(enabled ? 1 : 0.4)
            .accessibilityIdentifier("live-guide-" + label.lowercased())
            .accessibilityHint(enabled ? "" : "No more guide in this direction")
    }

    /// Returns whether the press was used. `onMoveCommand` consumes every
    /// direction it is given, so anything this declines is a dead press —
    /// which is why the chips are handled here rather than left to the engine.
    private var remoteGuideKeys: [String] {
        RemoteGuideOrder.keys(layout.rows.map { row in (channelID: row.channel.id, programmeStarts: row.cells.map { $0.programme.start }) },
                              tool: encore ? "live:more" : "live:guide-time")
    }
    private func updateRemoteGuideOrder() {
        guard onRemoteProgramme != nil else { return }
        remoteNavigation.setOrder(scope: "live-tv", keys: remoteGuideKeys, columns: 1)
    }

    #if os(tvOS)
    /// A destination in a row the lazy stack had not built is applied when
    /// that row exists; native focus acknowledgment still clears it.
    private func realizeFocusDestination(in channelId: String) {
        guard let target = focusDestination, target.channelId == channelId else { return }
        focusedCell = target
    }
    #endif

    private func requestCellFocus(_ target: FocusKey?) {
        focusDestinationRevision &+= 1
        if target == focusedCell {
            focusDestination = nil
            return
        }
        focusDestination = target
        if target == nil { focusedCell = nil }
    }

    /// Native focus can move before onMoveCommand runs. Route from the
    /// receiving control, never the binding that may already name its neighbour.
    private func cellInput(for source: FocusKey) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .guide, state: { .temporaryGuide }) { outcome, input in
            guard outcome == .focusCell else { return false }
            return moveFocus(input, from: source)
        }
    }

    private func moveFocus(_ direction: LiveTvContractInput, from source: FocusKey) -> Bool {
        let current = source
        if let chip = current.paging { return movePagingFocus(chip, direction) }
        let position = LiveTvGuideFocusPosition(
            channelId: current.channelId,
            programmeStart: current.programmeStart,
            channelHeader: current.channelHeader,
            anchorTime: anchorTime
        )
        let effects = focusCoordinator.move(
            layout: layout,
            current: position,
            direction: direction,
            fallbackAnchor: slots.first ?? 0
        )
        for effect in effects {
            switch effect {
            case .focus(let next):
                anchorTime = next.anchorTime
                requestCellFocus(FocusKey(
                    channelId: next.channelId,
                    programmeStart: next.programmeStart,
                    channelHeader: next.channelHeader
                ))
            case .clearGrid:
                requestCellFocus(nil)
            case .focusToolbar:
                // Encore draws the time steps over the whole grid, so they
                // are what is above every column of it.
                if encore { requestCellFocus(pagingKey(1)) } else { onTopBoundary(.cells) }
            case .focusPagingChips:
                requestCellFocus(pagingKey(1))
            case .pageLater(let channelId):
                guard let paging, paging.canLater else { break }
                // The header survives the window change; the cells do not.
                // Park focus there so the engine never gets to choose, and
                // land on the new first cell when the layout arrives.
                requestCellFocus(FocusKey(channelId: channelId, programmeStart: nil, channelHeader: true))
                pendingLanding = (channelId, .first)
                paging.later()
            case .pageEarlier(let channelId):
                guard let paging, paging.canEarlier else { break }
                pendingLanding = (channelId, .last)
                paging.earlier()
            }
        }
        return true
    }

    private func pagingKey(_ index: Int) -> FocusKey {
        FocusKey(channelId: "", programmeStart: nil, channelHeader: false, paging: index)
    }

    private func pagingChipEnabled(_ index: Int) -> Bool {
        guard let paging else { return false }
        switch index {
        case 0: return paging.canEarlier
        case 2: return paging.canLater
        default: return true
        }
    }

    /// Left and right walk the three chips, stepping over one that is at its
    /// limit; up leaves the grid by the chips' edge and down re-enters the
    /// grid at the position it last held, so up-then-down is a round trip.
    private func movePagingFocus(_ index: Int, _ direction: LiveTvContractInput) -> Bool {
        switch direction {
        case .left where index > 0:
            let target = (0..<index).reversed().first(where: pagingChipEnabled)
            if let target { requestCellFocus(pagingKey(target)) }
        case .right where index < 2:
            let target = ((index + 1)...2).first(where: pagingChipEnabled)
            if let target { requestCellFocus(pagingKey(target)) } else { focusGridCandidate() }
        case .up:
            onTopBoundary(.pagingChips)
        case .down, .right:
            focusGridCandidate()
        case .left:
            // Already on the first chip: the channel column's left edge is the
            // page edge, so there is nowhere to go and nothing to hand back.
            break
        default:
            return false
        }
        return true
    }

    private var gridContentIdentity: String {
        let rows = layout.rows.map { row in
            "\(row.channel.id):\(row.cells.map { String($0.programme.start) }.joined(separator: ","))"
        }.joined(separator: "|")
        return "\(rows)#\(slots.map(String.init).joined(separator: ","))"
    }

    private var gridRestoreIdentity: String {
        "\(restoreRequest)#\(restoreAllowed)#\(gridContentIdentity)"
    }

    private func restoreFocus() {
        guard restoreAllowed else { return }
        focusGridCandidate()
    }

    private func focusGridCandidate() {
        if let requested = requestedTarget {
            requestedTarget = nil
            pendingLanding = nil
            if let row = layout.rows.first(where: { $0.channel.id == requested.channelId }) {
                anchorTime = requested.anchorTime
                if requested.channelHeader {
                    requestCellFocus(FocusKey(channelId: row.channel.id, programmeStart: nil, channelHeader: true))
                    return
                }
                let candidate = requested.programmeStart.flatMap { start in
                    row.cells.first(where: { $0.programme.start == start })
                } ?? requested.anchorTime.flatMap { anchor in
                    row.cells.first(where: { $0.programme.start <= anchor && anchor < $0.programme.end })
                        ?? row.cells.min {
                            abs(($0.programme.start + $0.programme.end) / 2 - anchor)
                                < abs(($1.programme.start + $1.programme.end) / 2 - anchor)
                        }
                } ?? row.cells.first(where: { $0.airing }) ?? row.cells.first
                requestCellFocus(FocusKey(
                    channelId: row.channel.id,
                    programmeStart: candidate?.programme.start,
                    channelHeader: false
                ))
                return
            }
            // The requested channel is not in this layout (filtered away):
            // fall through to the parent's memory, then the first row.
        }
        if let landing = pendingLanding {
            pendingLanding = nil
            if let position = LiveTvGuideFocusNavigator.landing(
                layout: layout, channelId: landing.channelId, edge: landing.edge
            ) {
                anchorTime = position.anchorTime
                requestCellFocus(FocusKey(
                    channelId: position.channelId,
                    programmeStart: position.programmeStart,
                    channelHeader: false
                ))
                return
            }
        }
        guard let row = restoreChannelId.flatMap({ id in
            layout.rows.first(where: { $0.channel.id == id })
        }) ?? layout.rows.first else { return }
        anchorTime = restoreAnchorTime
        if restoreChannelHeader {
            requestCellFocus(FocusKey(channelId: row.channel.id, programmeStart: nil, channelHeader: true))
            return
        }
        let candidate = restoreProgrammeStart.flatMap { start in
            row.cells.first(where: { $0.programme.start == start })
        } ?? restoreAnchorTime.flatMap { anchor in
            row.cells.first(where: { $0.programme.start <= anchor && anchor < $0.programme.end })
                ?? row.cells.min {
                    abs(($0.programme.start + $0.programme.end) / 2 - anchor)
                        < abs(($1.programme.start + $1.programme.end) / 2 - anchor)
                }
        } ?? row.cells.first(where: { $0.airing }) ?? row.cells.first
        requestCellFocus(FocusKey(
            channelId: row.channel.id,
            programmeStart: candidate?.programme.start,
            channelHeader: false
        ))
    }
    #endif
}

struct LiveTvView: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @EnvironmentObject private var remotePlayback: RemotePlaybackAdapter
    @State private var remoteOwner = UUID()
    @State private var remoteMenu: String?
    /// What a choice in Encore's More opens once that panel has gone: a second
    /// panel, a report. Two covers cannot be up at once.
    @State private var afterRemoteMenu: (() -> Void)?
    /// The view Recordings or Channels was opened from; Back returns to it.
    @State private var viewBeforePage: LiveTvBrowseView?
    @State private var remoteProgramme: LiveTvProgramme?
    @State private var remoteProgrammeChannel: LiveTvChannel?
    @Environment(\.scenePhase) private var scenePhase
    let onLeave: () -> Void
    @ObservedObject private var live = LiveTvPlayerController.shared
    /// One authenticated profile cache shared with root Recordings. The app
    /// shell owns its foreground polling lifecycle.
    @ObservedObject private var dvr = DvrController.shared
    @StateObject private var pictureInPicture = PictureInPictureController()
    @State private var query = ""
    @State private var fullscreen = false
    @State private var muted = false
    @State private var browse = LiveTvBrowseView.persisted()
    @AppStorage("plurx.liveTvLayout") private var tvLayoutRaw = TvLiveLayout.guidePreview.rawValue
    @AppStorage(LiveTvPictureSize.onNowKey) private var onNowPictureRaw = LiveTvPictureSize.onNowDefault.rawValue
    @AppStorage(LiveTvPictureSize.guideKey) private var guidePictureRaw = LiveTvPictureSize.guideDefault.rawValue
    @State private var favoritesOnly = false
    @State private var hideProtected = false
    @State private var showingSearch = false
    #if os(iOS)
    @FocusState private var findFocused: Bool
    /// The page is wide enough for the programme beside its picture.
    @State private var encoreBeside = false
    @State private var encoreSelection: EncoreLiveSelection?
    /// Whether the guide has the room the picture had. Kept on this device.
    @AppStorage("plurx.liveTvGuideExpanded") private var guideExpanded = false
    /// The swipe under way, and whether it began where it may leave full screen.
    @State private var encoreExitDrag: (start: CGPoint, allowed: Bool)?
    @State private var encoreLast: EncoreLiveLast?
    @State private var watchAfterProgrammeSheet: String?
    #endif
    @State private var detail: LiveTvProgramme?
    @State private var detailChannel: LiveTvChannel?
    @State private var overlayVisible = true
    @State private var temporaryGuide = false
    @State private var showingInfo = false
    /// Where the viewer is inside the Playback info panel. Live TV always
    /// opens on Overview and never stores where it was.
    @State private var liveInfoNavigation = PlaybackInfoNavigation()
    /// The full-screen picture's size and top inset, for the panel layout.
    @State private var liveFrame = PlayerFrame()
    @State private var showingDvrActivity = false
    @State private var showingMore = false
    @State private var showingReminderActions = false
    @FocusState private var morePanelFocus: String?
    @State private var showingLayout = false
    @State private var guideWindowStart = {
        let current = Int(Date().timeIntervalSince1970)
        return current - current % LiveTvGridMetrics.slotSeconds
    }()
    @State private var guideFollowsNow = true
    @State private var focusedGuideChannelId: String?
    @State private var focusedGuideProgrammeStart: Int?
    @State private var focusedGuideChannelHeader = false
    @State private var guideAnchorTime: Int?
    @State private var tvFocusedChannelId: String?
    @State private var overlayGeneration = 0
    @State private var onScreen = false
    @Environment(\.encoreLayout) private var encoreLayout
    /// A channel a local reminder's *Watch* action named while the app was
    /// elsewhere. Held until the lineup has loaded, because tuning a channel
    /// the page has never heard of does nothing at all.
    @State private var pendingReminderChannelId: String?
    #if os(iOS)
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.pageMargin) private var encorePageMargin
    #endif
    #if os(tvOS)
    /// Every keyed focusable on the television page and on its fullscreen
    /// cover. One key per view: the page toolbar and the cover's pills used to
    /// share `.guide`/`.channels`/`.more`, so a write meant for a pill could
    /// land on a segment under the cover (and be dropped), and a pill taking
    /// focus ran the page's toolbar bookkeeping.
    private enum FocusTarget: Hashable {
        // Page toolbar.
        case channels, guide, recordings, libraryChannels, favorites, search, layout, more, guideTime, captions
        // The toolbar's picture sizes, and Full screen beside them.
        case pictureSmall, pictureMedium, pictureLarge, pictureFull
        // The detail region — the picture and the programme actions beside
        // the On now list, or in the stage above the guide grid. Reached and
        // left by explicit moves (`moveDetailFocus`), so a viewer who goes
        // right from a channel row and then left lands on that same row.
        case picture, watch, record, recordSeries, remind
        // Encore's third action under the picture: the guide at this channel.
        case schedule
        // The Over picture layout's panel header.
        case overFavorites, overClose
        // The cover. `reveal` is the one focusable thing on the ten-foot
        // surface while the overlay is hidden: its only job is to exist, so
        // the remote has somewhere to send a press the routing table decides.
        case reveal, pillPlay, pillGuide, pillChannels, pillInfo, pillMore, pillActivity
        // The temporary guide's Close, the only thing above its grid.
        case guideClose

        var isToolbar: Bool {
            switch self {
            case .channels, .guide, .recordings, .libraryChannels, .favorites, .search, .layout, .more, .guideTime, .captions,
                 .pictureSmall, .pictureMedium, .pictureLarge, .pictureFull: true
            default: false
            }
        }

        var isDetailAction: Bool {
            switch self {
            case .watch, .record, .recordSeries, .remind, .schedule: true
            default: false
            }
        }

        var isOnCover: Bool {
            switch self {
            case .reveal, .pillPlay, .pillGuide, .pillChannels, .pillInfo, .pillMore,
                 .pillActivity, .guideClose: true
            default: false
            }
        }
    }
    @FocusState private var focusedControl: FocusTarget?
    @FocusState private var focusedChannelId: String?
    @State private var guideFocusRequest = 0
    /// The tab has just opened and its channels may still be loading. Until the
    /// viewer presses something, focus on the switcher is the engine waiting,
    /// not a choice.
    @State private var arriving = false
    @State private var gridOwnsFocus = false
    /// Asks Recordings or Channels, which own their focus, to take it.
    @State private var pageFocusRequest = 0
    @StateObject private var channelsPage = EncoreChannelsState()
    @State private var guideFocusRequested = false
    @State private var channelFocusRequest = 0
    @State private var channelFocusRequested = false
    @State private var channelFocusCoordinator = LiveTvFocusRestoreCoordinator()
    /// Set by a toolbar press, never by transient native focus arrivals.
    @State private var lastToolbarFocus: FocusTarget?
    /// The pill that opened Info, More or Layout over fullscreen, so closing
    /// the sheet puts focus back on its opener.
    @State private var coverSheetOpener: FocusTarget?
    /// The mounted cover owns its focus; the browser FocusState is covered.
    @State private var coverControl: FocusTarget?
    /// The browse view the page showed before the temporary guide switched it
    /// to Guide, restored when the guide closes so "return to browser" returns
    /// to the page the viewer actually left.
    @State private var browseBeforeTemporaryGuide: LiveTvBrowseView?
    /// When the page last asked the list or the grid to take focus; see
    /// `onChange(of: focusedControl)`.
    @State private var browseFocusRequestedAt: Date?
    #endif
    @State private var now = Int(Date().timeIntervalSince1970)

    /// State, so a redraw of the page's parent does not start the wait again:
    /// as a plain constant it could be replaced before it ever fired.
    @State private var tick = Timer.publish(every: 30, on: .main, in: .common).autoconnect()

    private func updateLiveRemoteOrder() {
        let channels = visibleChannels.filter(\.watchable).map { "live:channel:" + $0.id }
        remoteNavigation.setOrder(scope: "live-tv", keys: ["live:channels", "live:guide", remoteToolKey, "live:captions", "live:play"] + channels, columns: 1)
    }
    /// The toolbar menu a companion can open. Encore's guide has its time steps
    /// on the page and its other tools in More.
    private var remoteToolKey: String { encoreLayout ? "live:more" : "live:guide-time" }
    private func openLiveRemoteMenu(_ name: String, opener: String) {
        remoteNavigation.openModal(scope: "live-tv:" + name, opener: opener) { remoteMenu = nil }
        remoteMenu = name
    }
    private func openRemoteProgramme(_ channel: LiveTvChannel, _ programme: LiveTvProgramme) {
        remoteProgramme = programme
        remoteProgrammeChannel = channel
        openLiveRemoteMenu("programme", opener: "live:programme:" + channel.id + ":" + String(programme.start))
    }
    @ViewBuilder
    private var liveRemoteMenu: some View {
        if let menu = remoteMenu {
            RemoteChoicePanel(scope: "live-tv:" + menu, title: menu == "programme" ? (remoteProgramme?.title ?? "Programme") : menu == "guide-time" ? "Guide time" : menu == "tracks" && encoreLayout ? "Captions" : menu == "picture" ? "Picture size" : menu.capitalized,
                              choices: liveRemoteChoices(menu))
        }
    }
    private func liveRemoteChoices(_ menu: String) -> [RemoteChoice] {
        switch menu {
        case "guide-time":
            var choices = [RemoteChoice(id: "now", label: "Now", selected: false) { returnGuideToNow() }]
            if canPageGuide(by: -1) { choices.insert(RemoteChoice(id: "earlier", label: "Earlier", selected: false) { pageGuide(by: -1) }, at: 0) }
            if canPageGuide(by: 1) { choices.append(RemoteChoice(id: "later", label: "Later", selected: false) { pageGuide(by: 1) }) }
            return choices
        case "tracks":
            return [RemoteChoice(id: "auto", label: "Automatic", selected: live.captions.selection == .automatic, choose: live.captions.makeSelectionAction(.automatic)),
                    RemoteChoice(id: "off", label: "Off", selected: live.captions.selection == .off, choose: live.captions.makeSelectionAction(.off))] + live.captions.choices.map { choice in
                RemoteChoice(id: String(choice.id), label: choice.label, selected: live.captions.selection == .track(choice.id), choose: live.captions.makeSelectionAction(.track(choice.id)))
            }
        case "programme":
            guard let channel = remoteProgrammeChannel, channel.watchable, let programme = remoteProgramme, programme.start <= now, programme.end > now else { return [] }
            return [RemoteChoice(id: "watch", label: "Watch live", selected: false) { selectAiring(channel) }]
        case "more": return encoreMoreChoices
        #if os(tvOS)
        case "picture": return pictureSizeChoices(section: nil)
        #endif
        default: return []
        }
    }

    /// Everything the toolbar and the player do not show, in one panel.
    private var encoreMoreChoices: [RemoteChoice] {
        let opener = "live:more"
        var choices: [RemoteChoice] = []
        #if os(tvOS)
        // Only On now draws the picture beside its content. Touch has the
        // guide's own Expand guide and Show picture instead.
        if !fullscreen, browse == .list, holdsPicture { choices += pictureSizeChoices(section: "Picture size") }
        #endif
        if fullscreen || !television, let label = dvr.indicatorLabel {
            choices.append(RemoteChoice(id: "recording", label: "Recording activity", selected: false, detail: label, section: "This channel") {
                afterRemoteMenu = {
                    #if os(tvOS)
                    coverSheetOpener = .pillMore
                    #endif
                    showingDvrActivity = true
                }
            })
        }
        if live.playing {
            choices.append(RemoteChoice(id: "captions", label: "Captions", selected: false, section: "This channel",
                                        value: live.captions.selection == .off ? "Off" : live.captions.selection == .automatic ? "Automatic" : "On") {
                afterRemoteMenu = { openLiveRemoteMenu("tracks", opener: opener) }
            })
            choices.append(RemoteChoice(id: "mute", label: "Mute", selected: false, section: "This channel", value: muted ? "On" : "Off") {
                muted.toggle()
                live.player.isMuted = muted
            })
            #if os(iOS)
            if model.features.recordings, let channel = live.watching, let programme = live.airing(channel, now: now).now,
               horizontalSizeClass != .regular || fullscreen {
                choices.append(RemoteChoice(id: "record", label: recordingIsPlanned(channel, programme) ? "Don't record" : "Record", selected: false,
                                            detail: programme.title, section: "This channel") { toggleRecording(channel, programme) })
            }
            if pictureInPicture.isSupported {
                choices.append(RemoteChoice(id: "pip", label: "Picture in picture", selected: false, section: "This channel") {
                    afterRemoteMenu = { pictureInPicture.toggle() }
                })
            }
            if !fullscreen {
                choices.append(RemoteChoice(id: "info", label: "Stream information", selected: false, section: "This channel") {
                    afterRemoteMenu = { showingInfo = true }
                })
            }
            #endif
            choices.append(RemoteChoice(id: "stop", label: "Stop watching", selected: false, section: "This channel") {
                #if os(iOS)
                stopWatching()
                #else
                Task { await live.stop() }
                #endif
            })
        }
        if !fullscreen {
            choices.append(RemoteChoice(id: "favorites", label: "Favorites only", selected: false, section: "Channel list", value: favoritesOnly ? "On" : "Off") { favoritesOnly.toggle() })
            choices.append(RemoteChoice(id: "protected", label: "Hide protected channels", selected: false, section: "Channel list", value: hideProtected ? "On" : "Off") { hideProtected.toggle() })
            choices.append(RemoteChoice(id: "refresh", label: "Refresh channels", selected: false, section: "Channel list") {
                Task { await live.load(origin: model.origin, token: Session.shared.credentials.token) }
            })
        }
        if let reminder = dvr.current {
            let section = "Reminder · " + reminder.title
            choices.append(RemoteChoice(id: "reminder-watch", label: "Watch", selected: false, section: section) {
                Task { await dvr.ack(reminder) }
                if let channel = live.channels.first(where: { $0.id == reminder.channelId }) { selectAiring(channel) }
            })
            if !reminder.covered {
                choices.append(RemoteChoice(id: "reminder-record", label: "Record", selected: false, section: section) {
                    Task {
                        await dvr.record(channelId: reminder.channelId, airingStart: reminder.airingStart)
                        await dvr.ack(reminder)
                    }
                })
            }
            choices.append(RemoteChoice(id: "reminder-dismiss", label: "Dismiss reminder", selected: false, section: section) { Task { await dvr.ack(reminder) } })
        }
        choices.append(RemoteChoice(id: "report", label: "Report a problem", selected: false, section: "Help") {
            afterRemoteMenu = openEncoreReport
        })
        return choices
    }

    private var television: Bool {
        #if os(tvOS)
        true
        #else
        false
        #endif
    }

    #if os(tvOS)
    private func pictureSizeChoices(section: String?) -> [RemoteChoice] {
        LiveTvPictureSize.allCases.map { size in
            RemoteChoice(id: "picture-" + size.rawValue, label: size.label, selected: pictureSize == size,
                         section: section) { pictureSize = size }
        }
    }
    #endif

    private func openEncoreReport() {
        DiagnosticReportModel.shared.open(category: "playback", owner: fullscreen ? "live-player" : "root")
        #if os(tvOS)
        DiagnosticReportModel.shared.prepareFocusReturn = {
            let revision = remoteNavigation.physicalInputRevision
            return {
                guard remoteNavigation.physicalInputRevision == revision, !remoteNavigation.hasOwnedModal else { return }
                if fullscreen { coverControl = .pillMore } else { focusedControl = .more }
            }
        }
        #endif
    }

    private func runAfterRemoteMenu() {
        guard let next = afterRemoteMenu else { return }
        afterRemoteMenu = nil
        next()
    }

    private func attachLiveRemote() {
        remotePlayback.attach(.init(token: remoteOwner, scope: "live-tv", actions: [.navigate, .select, .back, .setPlaying, .stop, .openTracks, .chooseTrack], snapshot: {
            guard let channel = live.watching, live.playing else { return nil }
            let tracks = liveRemoteChoices("tracks").map { CinemaRemoteTrackOption(kind: .subtitles, optionID: $0.id, label: RemoteTextBounds.label($0.label)) }
            return .init(media: .liveChannel(channel.id), title: RemoteTextBounds.label(channel.title), playing: !live.paused && !live.systemPaused,
                         positionMs: 0, durationMs: 0, tracks: Array(tracks.prefix(64)))
        }, dispatch: dispatchLiveRemote, cancelNetworkGesture: {}))
    }
    private func dispatchLiveRemote(_ action: CinemaRemoteAction) -> CinemaRemoteOutcome {
        switch action.type {
        case .setPlaying:
            guard live.playing, let requested = action.playing else { return .unavailable }
            live.setPaused(!requested)
            return .applied
        case .stop:
            guard live.playing || live.busy else { return .unavailable }
            live.stopFromRemote()
            fullscreen = false
            return .applied
        case .openTracks:
            guard live.playing, action.kind == .subtitles else { return .unsupported }
            openLiveRemoteMenu("tracks", opener: "live:captions")
            return .applied
        case .chooseTrack:
            guard remoteMenu == "tracks", action.kind == .subtitles, let choice = liveRemoteChoices("tracks").first(where: { $0.id == action.optionID }) else { return .staleContext }
            choice.choose(); remoteNavigation.closeModal()
            return .applied
        case .navigate, .select, .back:
            guard fullscreen, !remoteNavigation.hasOwnedModal else { return .unsupported }
            let input: LiveTvContractInput
            switch action.type {
            case .back: input = .back
            case .select: input = .select
            default:
                switch action.direction { case .up: input = .up; case .down: input = .down; case .left: input = .left; case .right: input = .right; case nil: return .invalid }
            }
            return applyLiveOutcome(LiveTvInputRouting.route(surface: .tenFoot, state: liveInputState, input: input)) ? .applied : .unsupported
        default: return .unsupported
        }
    }

    init(onLeave: @escaping () -> Void = {}) {
        self.onLeave = onLeave
    }

    private var visibleChannels: [LiveTvChannel] {
        LiveTvGuideReducer.filter(
            channels: live.channels,
            guide: live.guide,
            options: LiveTvChannelFilter(query: query, favoritesOnly: favoritesOnly,
                                         hideProtected: hideProtected),
            now: now)
    }

    private var tvLayout: TvLiveLayout {
        get { TvLiveLayout(rawValue: tvLayoutRaw) ?? .guidePreview }
        nonmutating set { tvLayoutRaw = newValue.rawValue }
    }

    /// The page lays itself out around a picture: one is playing, or a
    /// channel change is about to put one back. Nothing jumps in between.
    private var holdsPicture: Bool { live.playing || live.retuning }

    /// The picture size of the page on show: On now and Guide keep their own.
    private var pictureSize: LiveTvPictureSize {
        get {
            browse == .guide
                ? LiveTvPictureSize(rawValue: guidePictureRaw) ?? LiveTvPictureSize.guideDefault
                : LiveTvPictureSize(rawValue: onNowPictureRaw) ?? LiveTvPictureSize.onNowDefault
        }
        nonmutating set {
            if browse == .guide { guidePictureRaw = newValue.rawValue } else { onNowPictureRaw = newValue.rawValue }
        }
    }

    static func liveSurfaceChips(
        status: LiveTvStatus?,
        delivery: LiveTvDelivery?,
        behindEdge: Double?,
        paused: Date?,
        now: Date = Date()
    ) -> [LiveSurfaceChip] {
        var chips = [LiveSurfaceChip(kind: .live, text: "LIVE")]
        if let behindEdge {
            let behind = if let paused {
                "paused · \(Self.livePauseDuration(from: paused, to: now))"
            } else {
                String(format: "%.1f s behind the edge", max(0, behindEdge))
            }
            chips.append(LiveSurfaceChip(kind: .behind, text: behind))
        }
        if let signal = status?.signal {
            var facts = [String]()
            if let strength = signal.strengthPercent {
                let bars = String(repeating: "▮", count: min(5, max(0, strength / 20)))
                facts.append([bars, "\(strength)% signal"].filter { !$0.isEmpty }.joined(separator: " "))
            }
            if let quality = signal.qualityPercent { facts.append("\(quality)% quality") }
            if !facts.isEmpty {
                chips.append(LiveSurfaceChip(kind: .signal, text: facts.joined(separator: " · ")))
            }
        }
        if let delivery {
            let output = delivery.output
            let method = delivery.videoAction == "copy"
                ? "direct \(output.videoCodec)"
                : "transcode \(output.height)p \(output.videoCodec)"
            chips.append(LiveSurfaceChip(kind: .method, text: method))
            let channels = switch output.audioChannels {
            case 1: "mono"
            case 2: "stereo"
            case 6: "5.1"
            default: "\(output.audioChannels) ch"
            }
            let action = delivery.audioAction == "copy" ? "copied" : "transcoded"
            chips.append(LiveSurfaceChip(
                kind: .audio,
                text: "\(output.audioCodec) \(channels) \(action)"
            ))
        }
        chips.append(LiveSurfaceChip(
            kind: .clock,
            text: now.formatted(date: .omitted, time: .shortened)
        ))
        return chips
    }

    private static func livePauseDuration(from start: Date, to end: Date) -> String {
        let seconds = max(0, Int(end.timeIntervalSince(start)))
        return String(format: "%d:%02d", seconds / 60, seconds % 60)
    }

    static func liveProgressText(airing: LiveTvAiring, now: Int) -> [String] {
        guard let programme = airing.now else { return [] }
        var values = [
            liveTvTime(programme.start),
            liveTvTime(programme.end),
            "\(max(0, (programme.end - now) / 60)) min left",
        ]
        if let next = airing.next {
            values.append("Next \(liveTvTime(next.start)) · \(next.title)")
        }
        return values
    }

    /// Leaving the tab or backgrounding the app releases the tuner — unless
    /// picture-in-picture is running or about to be, which is the one case
    /// where the video is still on screen and its tuner is still in use.
    ///
    /// `isActive` alone is not enough on either side of that question.
    /// Automatic PiP starts on *background*, and iOS publishes `.inactive`
    /// first, so at the `.inactive` edge the flag is still false and the old
    /// test released the tuner before PiP could ever start — killing the exact
    /// case the milestone exists for. `isStarting` covers that gap.
    private var mayRelease: Bool { !pictureInPicture.isActive && !pictureInPicture.isStarting }

    private func showStreamInfo() { showingInfo = true }

    /// The page and the fullscreen cover both present the menu. Encore's is a
    /// native sheet, which only the cover can show while it is up.
    private var coverOwnsMenu: Bool {
        encoreLayout && fullscreen
    }

    var body: some View {
        GeometryReader { geometry in
          VStack(spacing: 0) {
            #if os(tvOS)
            liveToolbar
            tvBrowseRegion(in: geometry)
            #else
            if encoreLayout {
                encoreTouchPage(in: geometry)
                    .onChange(of: horizontalSizeClass == .regular && EncoreLiveTouchMetrics.beside(geometry.size) && !EncoreLiveTouchMetrics.low(geometry.size), initial: true) { _, beside in
                        encoreBeside = beside
                    }
                    .onChange(of: encoreCurrent, initial: true) { _, current in
                        if let current { encoreLast = EncoreLiveLast(channel: current) }
                    }
            } else if horizontalSizeClass == .regular {
                liveToolbar
                tabletBrowseRegion(in: geometry)
                    .padding(.horizontal, 16)
                    .searchable(text: $query, isPresented: $showingSearch,
                                prompt: "Number, name, or what is on")
            } else {
                // A fullscreen cover owns the only attached player surface.
                if live.playing && !fullscreen {
                    if pictureSize.phoneFullWidth {
                        phonePicture(in: geometry)
                        phoneCaption
                    } else {
                        phoneCompactPlayer
                    }
                }
                liveToolbar
                browseRegion
            }
            #endif
        }
        .padding(.horizontal, liveContentInset)
        .padding(.bottom, liveBottomInset)
        #if os(tvOS)
        .modifier(EncorePageEntry(encore: encoreLayout, focus: $focusedControl, view: currentViewTarget))
        #endif
        // The status banner used to own a whole band above the content: a
        // three-line centred card, roughly 90 pt of the page. What is durable
        // about it — the channel count — is in the toolbar now, and the rest
        // is one muted line along the bottom of the content it describes.
        .safeAreaInset(edge: .bottom, spacing: 0) { statusLine }
        .overlay(alignment: .bottomLeading) { reminderOverlay }
        }
        .navigationTitle("Live TV")
        #if os(tvOS)
        // The top bar and the switcher already say where this is.
        .toolbar(encoreLayout ? .hidden : .automatic, for: .navigationBar)
        .tvPageExit(encoreLeavePage)
        #endif
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        // Encore's iPad page has its own heading and one search field.
        .toolbar(encoreLayout && horizontalSizeClass == .regular ? .hidden : .automatic, for: .navigationBar)
        .toolbar { phoneNavigationActions }
        #endif
        .background(Palette.bg)
        .remoteScope("live-tv")
        .remoteRestricted(showingSearch || showingInfo || showingMore || showingLayout || detail != nil || showingDvrActivity)
        .remoteChoicePresentation(isPresented: Binding(get: { remoteMenu != nil && !coverOwnsMenu }, set: { if !$0 { remoteMenu = nil } }), scope: "live-tv:" + (remoteMenu ?? "menu"), onDismiss: runAfterRemoteMenu) { liveRemoteMenu }
        .onAppear { attachLiveRemote(); updateLiveRemoteOrder() }
        .onAppear(perform: takeRequestedView)
        .onChange(of: remoteNavigation.requestedLiveView) { _, _ in takeRequestedView() }
        #if os(tvOS)
        .task(id: arriving) { await settleArrival() }
        .onChange(of: remoteNavigation.selectedTab, initial: true) { _, tab in if tab == .liveTv { arriveInEncore() } }
        .task(id: remoteNavigation.focusRequestRevision) {
            guard remoteNavigation.activeScope == "live-tv" else { return }
            let target: FocusTarget
            switch remoteNavigation.requestedFocus {
            case "live:channels": target = fullscreen ? .pillChannels : .channels
            case "live:guide": target = fullscreen ? .pillGuide : .guide
            case "live:play" where fullscreen: target = .pillPlay
            case "live:guide-close" where temporaryGuide: target = .guideClose
            case "live:guide-time": target = .guideTime
            case "live:more" where encoreLayout: target = fullscreen ? .pillMore : .more
            default: return
            }
            let revision = remoteNavigation.focusRequestRevision
            focusedControl = nil
            await Task.yield()
            guard !Task.isCancelled, remoteNavigation.activeScope == "live-tv",
                  remoteNavigation.focusRequestRevision == revision else { return }
            if fullscreen { coverControl = target }
            else { focusedControl = target }
        }
        #endif
        .onChange(of: encoreLayout && model.features.libraryChannels) { _, offered in if !offered && browse == .channels { browse = .list } }
        .onChange(of: browse) { _, _ in remoteNavigation.contextChanged(); updateLiveRemoteOrder() }
        .onChange(of: visibleChannels.map(\.id)) { _, _ in updateLiveRemoteOrder() }
        .onChange(of: live.watching?.id) { _, _ in remoteNavigation.contextChanged(); attachLiveRemote() }
        .task { await live.load(origin: model.origin, token: Session.shared.credentials.token) }
        .task { await dvr.load(origin: model.origin, token: Session.shared.credentials.token) }
        // One read of the schedule and the reminders per guide load, and none
        // in between. A plan changes when somebody changes it — every mutation
        // re-reads for itself — so a page that polled would spend a
        // household's evening asking a question it already had the answer to.
        .onChange(of: live.guide?.fetchedAt) { _, _ in
            synchronizeGuideWindow()
            Task { await dvr.refresh() }
        }
        .onChange(of: browse) { _, _ in dvr.clearMessage() }
        .onChange(of: detail) { _, _ in dvr.clearMessage() }
        .onReceive(tick) { _ in
            now = Int(Date().timeIntervalSince1970)
            synchronizeGuideWindow()
            live.expireSourceFormats(now: now)
            Task { await dvr.refreshDue() }
        }
        .onDisappear {
            if !fullscreen { remotePlayback.detach(remoteOwner) }
            onScreen = false
            if !fullscreen && mayRelease { Task { await live.stop() } }
        }
        // Dismissing the cover is `exit` — leave the presentation. It is not
        // `stop`. Releasing here meant "Exit" cost a full tuner re-acquisition
        // to get back to the channel you were on two seconds earlier, and made
        // the tvOS `back → exit` row destructive.
        .fullScreenCover(isPresented: $fullscreen, onDismiss: {
            #if os(tvOS)
            restoreBrowseFocusAfterCover()
            #endif
        }) {
            // Every sheet the cover can open hangs off the cover. A view that
            // is presenting the cover cannot present a second thing, so the
            // root copies below are inert while `fullscreen` is up — Info and
            // More on the ten-foot pills did nothing at all until these three
            // joined `detail` and the DVR activity here.
            //
            // Focus returns through each sheet's `onDismiss` — after the sheet
            // has gone — because a write made while it is still animating out
            // targets a covered presentation and is dropped.
            fullscreenSurface
                .marqueeDarkGround()
                .background(RemoteOwnedPresentationProbe(navigation: remoteNavigation, token: remoteOwner, scope: "live-tv"))
                .diagnosticReportHost(owner: "live-player")
                .remoteScope("live-tv")
                .remoteChoicePresentation(isPresented: Binding(get: { remoteMenu != nil }, set: { if !$0 { remoteMenu = nil } }), scope: "live-tv:" + (remoteMenu ?? "menu"), backdrop: .video, onDismiss: runAfterRemoteMenu) { liveRemoteMenu }
                .remoteRestricted(showingSearch || showingInfo || showingMore || showingLayout || detail != nil || showingDvrActivity)
                .onDisappear { remoteNavigation.detachPresentation(remoteOwner); attachLiveRemote() }
                .sheet(item: $detail, onDismiss: { returnGuideFocusAfterProgrammeSheet() }) {
                    programme in programmeDetail(programme)
                }
                .sheet(isPresented: $showingDvrActivity,
                       onDismiss: { returnFocusToCoverSheetOpener() }) {
                    NavigationStack { DvrCaptureActivityView() }
                }
                .sheet(isPresented: coverSheet($showingLayout),
                       onDismiss: { returnFocusToCoverSheetOpener() }) { layoutPanel }
                .sheet(isPresented: coverSheet($showingMore),
                       onDismiss: { returnFocusToCoverSheetOpener() }) { morePanel }
        }
        .sheet(item: rootProgrammeDetail, onDismiss: { returnGuideFocusAfterProgrammeSheet() }) { programme in
            #if os(iOS)
            if encoreLayout {
                ScrollView { programmeDetail(programme) }
                    .presentationDetents([.medium, .large]).presentationDragIndicator(.visible)
            } else { programmeDetail(programme) }
            #else
            programmeDetail(programme)
            #endif
        }
        .sheet(isPresented: rootDvrActivity) {
            NavigationStack { DvrCaptureActivityView() }
        }
        .sheet(isPresented: rootSheet($showingInfo)) { streamInfoSheet }
        .sheet(isPresented: rootSheet($showingLayout)) { layoutPanel }
        .sheet(isPresented: rootSheet($showingMore)) { morePanel }
        #if os(tvOS)
        .sheet(isPresented: $showingSearch) {
            VStack(alignment: .leading, spacing: 28) {
                Text("Find a channel").font(LiveTvType.title)
                TextField("Number, name, or what is on", text: $query)
                Button("Done") { showingSearch = false }
                    .buttonStyle(TVReadableButtonStyle(prominent: true))
                    .focusEffectDisabled()
            }
            .padding(70)
            .background(Palette.bg)
        }
        #endif
        .onChange(of: scenePhase) { _, phase in
            // Narrowed, not removed: entering PiP backgrounds the app, and the
            // old rule would have killed the exact case PiP exists for. Only
            // a full background decides — `.inactive` is a notification banner
            // or an app-switcher peek, and it is also the edge automatic PiP
            // has not yet crossed.
            if phase == .background && mayRelease { Task { await live.stop() } }
        }
        // The other half of the PiP rule, and the one that was missing: when
        // PiP ends and this screen is no longer on show, nothing else will ever
        // release the tuner. Without this the lease was renewed forever by the
        // heartbeat and the household's only tuner was held by an app
        // displaying nothing.
        .onChange(of: pictureInPicture.isActive) { _, active in
            if !active && !onScreen && live.playing { Task { await live.stop() } }
            // Channels is on this page but has a picture of its own.
            if !active && onScreen && browse == .channels && live.playing { Task { await live.stop() } }
        }
        #if os(tvOS)
        // Encore starts on its view selector (EncorePageEntry).
        .modifier(ArrivalFocus(tab: .liveTv, landing: focusedControl,
                                  inContent: encoreLayout || focusedChannelId != nil || (browse == .guide && guideFocusRequested),
                                  ready: arrivalReady) {
            switch browse {
            case .list: requestChannelFocus()
            case .guide: requestGuideFocus()
            case .recordings: focusedControl = .recordings
            case .channels: return false
            }
            return true
        })
        .onChange(of: focusedControl) { _, target in
            // Page keys only: a pill taking focus on the cover is not the
            // viewer leaving the list or the grid.
            guard let target, !target.isOnCover else { return }
            if arriving { return }
            // An arrival in the second after a request is the engine, not the
            // viewer: the cover's dismissal hands focus back to the picture
            // that opened it, and a Close button that just vanished sends it
            // to whatever is nearest. Cancelling then would defeat the very
            // restore the press asked for. A viewer's own move to the toolbar
            // comes later, or leaves through a boundary that clears the flags
            // itself.
            if let at = browseFocusRequestedAt, Date().timeIntervalSince(at) < 1 { return }
            cancelBrowseFocusRestoration()
        }
        #endif
        #if os(iOS)
        // A reminder's *Watch* action arrives while this page may not yet have
        // a lineup, so the channel is held rather than tuned straight away.
        .onReceive(NotificationCenter.default.publisher(for: .plurxReminderWatch)) { _ in
            claimReminderChannel()
        }
        .onChange(of: live.channels.map(\.id)) { _, _ in tuneReminderChannel() }
        .onChange(of: pendingReminderChannelId) { _, _ in tuneReminderChannel() }
        #endif
        .onChange(of: fullscreen) { _, presented in
            guard !presented else { return }
            #if os(tvOS)
            closeTemporaryGuide()
            // A sheet still open when the session ended would otherwise
            // re-present on the page — an Info panel with nothing to show —
            // and a stale opener would send the next Info close to More.
            showingInfo = false
            showingMore = false
            showingLayout = false
            coverSheetOpener = nil
            #else
            temporaryGuide = false
            // A panel opened over the picture must not re-present on the page.
            showingInfo = false
            #endif
        }
        .onAppear {
            now = Int(Date().timeIntervalSince1970)
            synchronizeGuideWindow()
            onScreen = true
            #if os(iOS)
            // The action may have arrived before this page existed to hear it.
            claimReminderChannel()
            #endif
        }
    }

    #if os(iOS)
    private func claimReminderChannel() {
        guard let channelId = ReminderWatchRequest.take() else { return }
        pendingReminderChannelId = channelId
    }

    private func tuneReminderChannel() {
        guard let wanted = pendingReminderChannelId,
              let channel = live.channels.first(where: { $0.id == wanted })
        else { return }
        pendingReminderChannelId = nil
        selectAiring(channel)
    }
    #endif

    private var rootProgrammeDetail: Binding<LiveTvProgramme?> {
        Binding(
            get: { fullscreen ? nil : detail },
            set: { detail = $0 }
        )
    }

    private var rootDvrActivity: Binding<Bool> {
        Binding(get: { !fullscreen && showingDvrActivity }, set: { showingDvrActivity = $0 })
    }

    /// The root's copy of a sheet that the cover also presents: shown only
    /// while the cover is down, so the two never both claim it.
    private func rootSheet(_ flag: Binding<Bool>) -> Binding<Bool> {
        Binding(get: { !fullscreen && flag.wrappedValue }, set: { flag.wrappedValue = $0 })
    }

    private func coverSheet(_ flag: Binding<Bool>) -> Binding<Bool> {
        Binding(get: { fullscreen && flag.wrappedValue }, set: { flag.wrappedValue = $0 })
    }

    /// The shared Playback info model for the attached session.
    private func liveInfoDocument(at date: Date) -> PlaybackInfoDocument? {
        guard let channel = live.watching else { return nil }
        let item = live.player.currentItem
        let state: PlaybackInfoState
        if item?.status == .failed {
            state = .failed(item?.error?.localizedDescription)
        } else if item?.status != .readyToPlay {
            let elapsed = live.attachedAt.map { max(0, Int(date.timeIntervalSince($0))) } ?? 0
            state = .starting(elapsedSeconds: elapsed, awaiting: nil)
        } else if live.player.timeControlStatus == .waitingToPlayAtSpecifiedRate {
            state = .buffering
        } else {
            state = live.player.timeControlStatus == .playing ? .playing : .paused
        }
        let player = LiveTvPlayerFacts.capture(
            item: item,
            behindEdgeSeconds: live.behindEdgeSeconds,
            bufferedSeconds: live.bufferedSeconds,
            attachedAt: live.attachedAt, asOf: date,
            captionStatus: live.captions.summary
        )
        let source = LiveTvPlaybackInfoSource(
            channel: channel,
            programmeTitle: live.airing(channel, now: Int(date.timeIntervalSince1970)).now?.title,
            sessionId: live.sessionId, status: live.status, delivery: live.delivery,
            player: player, state: state
        )
        return PlaybackInfoModel.build(source.snapshot())
    }

    private var liveInfoLayout: PlaybackInfoLayout {
        let size = live.player.currentItem?.presentationSize ?? .zero
        let aspect: CGFloat? = size.width > 0 && size.height > 0 ? size.width / size.height : nil
        #if os(tvOS)
        return PlaybackInfoLayout.resolve(size: liveFrame.size, safeTop: 0, regularWidth: true, compactHeight: false,
                                          television: true, videoAspect: aspect)
        #else
        return PlaybackInfoLayout.resolve(size: liveFrame.size, safeTop: liveFrame.safeTop,
                                          regularWidth: horizontalSizeClass == .regular,
                                          compactHeight: verticalSizeClass == .compact,
                                          television: false, videoAspect: aspect)
        #endif
    }

    private var liveInfoRefit: PlaybackInfoRefit {
        guard showingInfo, fullscreen else { return .identity }
        let size = live.player.currentItem?.presentationSize ?? .zero
        let aspect: CGFloat? = size.width > 0 && size.height > 0 ? size.width / size.height : nil
        return PlaybackInfoRefit.fit(bounds: liveFrame.size, videoAspect: aspect, into: liveInfoLayout.pictureRegion)
    }

    private var liveInfoCaptionClearance: CGFloat {
        #if os(tvOS)
        showingInfo ? PlaybackInfoLayout.televisionShare : 0
        #else
        0
        #endif
    }

    /// The panel over the full-screen picture: the same container the player
    /// uses, while the channel keeps playing.
    private var streamInfoOverlay: some View {
        let layout = liveInfoLayout
        return TimelineView(.periodic(from: .now, by: 1)) { context in
            if let document = liveInfoDocument(at: context.date) {
                PlaybackInfoHost(layout: layout, document: document, navigation: $liveInfoNavigation,
                                 onClose: { showingInfo = false })
            }
        }
        .transition(.opacity)
    }

    /// The same panel in a sheet, for the page's own Info control.
    private var streamInfoSheet: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            if let document = liveInfoDocument(at: context.date) {
                #if os(tvOS)
                PlaybackInfoPanel(document: document, navigation: $liveInfoNavigation, surface: .television,
                                  onClose: { showingInfo = false })
                    .padding(.horizontal, 80).padding(.vertical, 60)
                #else
                PlaybackInfoPanel(document: document, navigation: $liveInfoNavigation, surface: .sideSheet,
                                  onClose: { showingInfo = false })
                #endif
            }
        }
        .background(PlaybackInfoStyle.bg)
    }

    private var liveInputState: LiveTvInputState {
        if temporaryGuide { return .temporaryGuide }
        if showingMore || showingLayout { return .menu }
        if showingInfo { return .streamInfo }
        if detail != nil { return .programmeDetails }
        return overlayVisible ? .fullscreenControls : .fullscreenHidden
    }

    /// The one message that is a standing fact rather than something to read:
    /// while a channel is playing normally there is nothing to say. Everything
    /// else — including every cleanup and every failure — stays on screen for
    /// as long as it is true, because a four-second toast cannot repeat itself
    /// when the same failure happens twice.
    static func isSteadyStateMessage(_ message: String) -> Bool {
        message == "Playing live" || message == "Playing live · no recording or rewind"
    }

    static func lineupMessage(_ count: Int) -> String { "\(count) channels. DRM-protected channels cannot be played." }

    /// Controls that leave by themselves cannot be found again without sight.
    private var keepsControlsForVoiceOver: Bool {
        #if os(iOS)
        return encoreLayout && UIAccessibility.isVoiceOverRunning
        #else
        return false
        #endif
    }

    /// Both lines when both are true. A recording refusal and an unconfirmed
    /// tuner cleanup are different facts about different things, and hiding
    /// either behind the other is how a viewer ends up acting on neither.
    private var statusText: String? {
        let tuner = live.message
        // Encore's header counts the channels and each protected one is
        // marked, so the loaded line only covered the last row.
        let said = LiveTvView.isSteadyStateMessage(tuner)
            || (encoreLayout && tuner == LiveTvView.lineupMessage(live.channels.count))
        let tunerText = tuner.isEmpty || said ? nil : tuner
        let parts = [dvr.message, tunerText].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// The phone's picture is full-bleed, so the page cannot own a horizontal
    /// inset; every other band pays for its own. A television keeps the
    /// platform padding it always had.
    private var liveContentInset: CGFloat {
        #if os(tvOS)
        // Encore's page starts at the safe area, like every other Encore page.
        return encoreLayout ? 0 : 28
        #else
        return 0
        #endif
    }

    private var statusInset: CGFloat {
        #if os(tvOS)
        return encoreLayout ? 0 : 12
        #else
        return 12
        #endif
    }

    private var liveBottomInset: CGFloat {
        #if os(tvOS)
        return encoreLayout ? 0 : 28
        #else
        return 0
        #endif
    }

    /// The due reminder, lower-left, on the page and on the fullscreen cover
    /// alike. Only the buttons are interactive: it claims no key, so the
    /// remote means exactly what the routing table says it means whether or
    /// not a reminder happens to be showing.
    @ViewBuilder private var reminderOverlay: some View {
        if let reminder = dvr.current {
            ReminderOverlay(
                reminder: reminder,
                now: now,
                interactive: !fullscreen,
                watch: {
                    Task { await dvr.ack(reminder) }
                    guard let channel = live.channels.first(where: { $0.id == reminder.channelId })
                    else { return }
                    selectAiring(channel)
                },
                record: {
                    Task {
                        await dvr.record(channelId: reminder.channelId,
                                         airingStart: reminder.airingStart)
                        await dvr.ack(reminder)
                    }
                },
                dismiss: { Task { await dvr.ack(reminder) } },
                expire: { dvr.silence(reminder) }
            )
            .padding(16)
        }
    }

    @ViewBuilder private var statusLine: some View {
        if let statusText, browse != .channels {
            Text(statusText)
                .font(LiveTvType.tertiary)
                .foregroundStyle(Palette.muted)
                .lineLimit(2)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, statusInset).padding(.vertical, 6)
                .background(Palette.surface.opacity(0.94))
                .accessibilityIdentifier("live-tv-status")
        }
        if !live.capacityOffers.isEmpty {
            LiveTvCapacityOfferActions(live: live)
        }
    }

    private var toolbarSummary: String {
        let shown = visibleChannels.count
        let total = live.channels.count
        var parts = [shown == total ? "\(total) channels" : "\(shown) of \(total) channels"]
        if live.playing { parts.append("1 tuner in use") }
        if let recordings = dvr.indicatorLabel { parts.append(recordings) }
        if let guide = live.guide, guide.freshness != "fresh" {
            parts.append(guide.freshness == "stale" ? "guide is stale" : "no guide data")
        }
        return parts.joined(separator: " · ")
    }

    private var layoutPanel: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Live TV layout").font(LiveTvType.title)
            // Two entries, three stored values: `channel_browser` still
            // decodes and still round-trips, it just renders as Preview.
            ForEach(TvLiveLayout.offered) { layout in
                Button {
                    tvLayout = layout
                    showingLayout = false
                } label: {
                    HStack {
                        Text(layout.label)
                        Spacer()
                        if layout == tvLayout.presented { Image(systemName: "checkmark") }
                    }
                }
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: layout == tvLayout.presented))
                .focusEffectDisabled()
                #endif
            }
            Button("Close") { showingLayout = false }
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                .focusEffectDisabled()
                #endif
        }
        .padding(48)
        .frame(minWidth: 420, minHeight: 300, alignment: .topLeading)
        .background(Palette.bg)
    }

    private var morePanel: some View {
        ScrollView {
        VStack(alignment: .leading, spacing: 18) {
            Text("Live TV").font(LiveTvType.title)
            Button(favoritesOnly ? "Show all channels" : "Favorites only") { favoritesOnly.toggle() }
            Button("Layout") {
                showingMore = false
                showingLayout = true
            }
            #if os(tvOS)
            .buttonStyle(TVReadableButtonStyle(prominent: false))
            .focusEffectDisabled()
            #endif
            Button("Refresh channels") {
                showingMore = false
                Task { await live.load(origin: model.origin, token: Session.shared.credentials.token) }
            }
            #if os(tvOS)
            .buttonStyle(TVReadableButtonStyle(prominent: false))
            .focusEffectDisabled()
            #endif
            Button(hideProtected ? "Show protected" : "Hide protected") {
                hideProtected.toggle()
                showingMore = false
            }
            #if os(tvOS)
            .buttonStyle(TVReadableButtonStyle(prominent: hideProtected))
            .focusEffectDisabled()
            #endif
            if live.playing {
                LiveTvCaptionMenu(captions: live.captions)
                Button(muted ? "Unmute" : "Mute") {
                    muted.toggle()
                    live.player.isMuted = muted
                    showingMore = false
                }
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: muted))
                .focusEffectDisabled()
                #endif
                Button("Stop") { showingMore = false; Task { await live.stop() } }
                    #if os(tvOS)
                    .buttonStyle(TVReadableButtonStyle(prominent: false))
                    .focusEffectDisabled()
                    #endif
                Button("Return to browser") { showingMore = false; fullscreen = false }
                    #if os(tvOS)
                    .buttonStyle(TVReadableButtonStyle(prominent: false))
                    .focusEffectDisabled()
                    #endif
            }
            Button("Reminder actions") { showingReminderActions = true }
                .disabled(dvr.current == nil)
            DiagnosticReportButton(category: "playback", owner: "live-player-more")
            Button("Leave Live TV") {
                showingMore = false
                Task { await live.stop(); onLeave() }
            }
            #if os(tvOS)
            .buttonStyle(TVReadableButtonStyle(prominent: false))
            .focusEffectDisabled()
            #endif
            Button("Close") { showingMore = false }
                .focused($morePanelFocus, equals: "close")
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: true))
                .focusEffectDisabled()
                #endif
        }
        #if os(tvOS)
        // The focus lift and outline belong inside the scrolling viewport.
        .padding(18)
        #endif
        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        .liveTvRemoteAdapter(
            .root,
            state: { .menu },
            apply: { outcome, _ in applyLiveOutcome(outcome) }
        )
        #endif
        .padding(48)
        .frame(minWidth: 420, minHeight: 360, alignment: .topLeading)
        .background(Palette.bg)
        .diagnosticReportHost(owner: "live-player-more")
        .sheet(isPresented: $showingReminderActions, onDismiss: { morePanelFocus = "close" }) {
            VStack(alignment: .leading, spacing: 24) {
                if let reminder = dvr.current {
                    Text(reminder.title).font(LiveTvType.title)
                    Button("Watch") {
                        Task { await dvr.ack(reminder) }
                        if let channel = live.channels.first(where: { $0.id == reminder.channelId }) { selectAiring(channel) }
                        showingReminderActions = false
                        showingMore = false
                    }
                    if !reminder.covered {
                        Button("Record") {
                            Task {
                                await dvr.record(channelId: reminder.channelId, airingStart: reminder.airingStart)
                                await dvr.ack(reminder)
                            }
                            showingReminderActions = false
                        }
                    }
                    Button("Dismiss reminder") {
                        Task { await dvr.ack(reminder) }
                        showingReminderActions = false
                    }
                }
                Button("Close") { showingReminderActions = false }
            }.padding(48)
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                #endif
        }
        .onChange(of: dvr.current?.id) { _, _ in
            if showingReminderActions { showingReminderActions = false }
        }
    }

    /// Television keeps its remote toolbar; touch gives the view selector and
    /// status separate rows so neither compresses the other on narrow screens.
    private var liveToolbar: some View {
        #if os(tvOS)
        Group { if encoreLayout { encoreHeader } else { televisionToolbar } }
        #else
        // The three views are always on show, as on the television: the guide
        // and the recordings are pages of this screen, not panels over it.
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                HStack(spacing: 0) {
                    segment("On now", active: browse == .list) { setTouchBrowse(.list) }
                        .accessibilityIdentifier("live-view-on-now")
                        .accessibilityAddTraits(browse == .list ? .isSelected : [])
                    segment("Guide", active: browse == .guide) { setTouchBrowse(.guide) }
                        .accessibilityIdentifier("live-view-guide")
                        .accessibilityAddTraits(browse == .guide ? .isSelected : [])
                    segment(recordingsLabel, active: browse == .recordings) { showRecordings() }
                        .accessibilityIdentifier("live-view-recordings")
                        .accessibilityAddTraits(browse == .recordings ? .isSelected : [])
                }
                .padding(2)
                .background(Palette.surface, in: RoundedRectangle(cornerRadius: 10))
                Spacer(minLength: 4)
                Button { favoritesOnly.toggle() } label: {
                    Image(systemName: favoritesOnly ? "star.fill" : "star")
                        .foregroundStyle(favoritesOnly ? Palette.accent : Palette.onBg)
                        .frame(width: 44, height: 44)
                }
                .accessibilityLabel("Favorites only")
                .accessibilityAddTraits(favoritesOnly ? .isSelected : [])
                if horizontalSizeClass == .regular {
                    Button { showingDvrActivity = true } label: {
                        Image(systemName: "record.circle").frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Recording activity")
                }
            }
            .buttonStyle(.plain)
            if holdsPicture || browse == .guide {
                HStack(spacing: 8) {
                    if holdsPicture && !fullscreen { touchPictureSizes }
                    Spacer(minLength: 4)
                    if browse == .guide { touchGuideTime }
                }
            }
            Text(toolbarSummary)
                .font(.footnote).foregroundStyle(Palette.muted)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 12).padding(.vertical, 6)
        #endif
    }

    #if os(tvOS)
    private var televisionToolbar: some View {
        HStack(spacing: 12) {
            HStack(spacing: 0) {
                segment("On now", active: browse == .list) { openView(.list) }
                    .focused($focusedControl, equals: .channels)
                .modifier(toolbarInput(from: .channels))
                    .remoteControl("live:channels", label: "Channels", managesFocus: false) { showView(.list) }
                segment("Guide", active: browse == .guide) { openView(.guide) }
                    .focused($focusedControl, equals: .guide)
                .modifier(toolbarInput(from: .guide))
                    .remoteControl("live:guide", label: "Guide", managesFocus: false) { showView(.guide) }
                segment(recordingsLabel, active: browse == .recordings) { showRecordings() }
                    .focused($focusedControl, equals: .recordings)
                .modifier(toolbarInput(from: .recordings))
            }
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(Palette.outline, lineWidth: 1))
            Text(toolbarSummary).font(LiveTvType.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                .layoutPriority(-1)
            Spacer(minLength: 8)
            if showsPictureSizes { tvPictureSizes }
            Button { showingSearch = true } label: {
                Label("Search", systemImage: "magnifyingglass")
            }
            .buttonStyle(TVReadableButtonStyle(prominent: !query.isEmpty, compact: true))
            .focusEffectDisabled()
            .focused($focusedControl, equals: .search)
                .modifier(toolbarInput(from: .search))
            Button("Guide time") { openLiveRemoteMenu("guide-time", opener: "live:guide-time") }
                .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                .focused($focusedControl, equals: .guideTime)
                .modifier(toolbarInput(from: .guideTime))
                .remoteControl("live:guide-time", label: "Guide time", managesFocus: false) { openLiveRemoteMenu("guide-time", opener: "live:guide-time") }
            Button { showingMore = true } label: {
                Label("More", systemImage: "ellipsis")
            }
            .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
            .focusEffectDisabled()
            .focused($focusedControl, equals: .more)
                .modifier(toolbarInput(from: .more))
        }
        .frame(height: 48)
        .padding(.horizontal, 12)
    }

    // MARK: Encore on television

    /// One line on the page edge: the four views, then the tools of the view
    /// that is open.
    private var encoreHeader: some View {
        HStack(spacing: 16) {
            EncoreLiveSwitcher {
                encoreSegment("On now", .list, target: .channels) { openView(.list) }
                    .remoteControl("live:channels", label: "On now", managesFocus: false) { showView(.list) }
                    .accessibilityIdentifier("live-view-on-now")
                encoreSegment("Guide", .guide, target: .guide) { openView(.guide) }
                    .remoteControl("live:guide", label: "Guide", managesFocus: false) { showView(.guide) }
                    .accessibilityIdentifier("live-view-guide")
                if model.features.recordings {
                    encoreSegment(recordingsLabel, .recordings, target: .recordings) { lastToolbarFocus = .recordings; showRecordings() }
                        .accessibilityIdentifier("live-view-recordings")
                }
                if model.features.libraryChannels {
                    encoreSegment(LiveTvBrowseView.channels.label, .channels, target: .libraryChannels) { showLibraryChannels() }
                        .accessibilityIdentifier("live-view-channels")
                }
            }
            // The rest acts on the tuner's channels and guide.
            if browse == .list || browse == .guide {
                Text(toolbarSummary).font(EncoreLiveMetrics.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                    .padding(.leading, 12).layoutPriority(-1)
                Spacer(minLength: 8)
                Button { showingSearch = true } label: {
                    Label(query.isEmpty ? "Search" : query, systemImage: "magnifyingglass").frame(maxWidth: 320)
                }
                .encoreLiveTool(active: !query.isEmpty)
                .focused($focusedControl, equals: .search)
                .modifier(toolbarInput(from: .search))
                .accessibilityIdentifier("live-search")
                Button { openLiveRemoteMenu("more", opener: "live:more") } label: { Label("More", systemImage: "ellipsis") }
                    .encoreLiveTool()
                    .focused($focusedControl, equals: .more)
                    .modifier(toolbarInput(from: .more))
                    .remoteControl("live:more", label: "More", managesFocus: false) { openLiveRemoteMenu("more", opener: "live:more") }
                    .accessibilityIdentifier("live-more")
            } else if browse == .channels {
                EncoreChannelsTools(state: channelsPage, focus: $focusedControl, key: Self.channelsTarget,
                                    input: { toolbarInput(from: Self.channelsTarget($0)) })
            } else {
                Spacer(minLength: 0)
            }
        }
        .frame(height: EncoreLiveMetrics.headerHeight)
        .padding(.bottom, EncoreLiveMetrics.headerGap)
        .focusSection()
    }

    private static func channelsTarget(_ tool: EncoreChannelsTool) -> FocusTarget {
        switch tool {
        case .segment: .libraryChannels
        case .view: .layout
        case .favourites: .favorites
        case .more: .more
        }
    }

    private func encoreSegment(_ label: String, _ view: LiveTvBrowseView, target: FocusTarget,
                               action: @escaping () -> Void) -> some View {
        Button(action: action) { Text(label).font(EncoreLiveMetrics.headerFont).lineLimit(1).fixedSize() }
            .encoreLiveSegment(active: browse == view)
            .focused($focusedControl, equals: target)
            .modifier(toolbarInput(from: target))
    }

    /// Opening the Live TV tab puts focus on what the open view is about: the
    /// channel being watched, its programme, the filter in use.
    private func arriveInEncore() {
        guard encoreLayout else { return }
        arriving = true
        switch browse {
        case .list:
            if let watching = live.watching?.id { tvFocusedChannelId = watching }
            requestChannelFocus()
        case .guide: requestGuideFocus()
        case .recordings, .channels: pageFocusRequest &+= 1
        }
    }

    /// Opening a tab moves focus twice: the engine enters the page at the
    /// switcher, and may do so again after a row has taken focus. Ask until
    /// the content holds it, and stop at the viewer's first press.
    private func settleArrival() async {
        var held = 0
        for _ in 0..<60 where arriving {
            do { try await Task.sleep(nanoseconds: 150_000_000) } catch { return }
            guard arriving else { return }
            // Recordings and Channels keep their own focus, so for them the
            // page only knows that the switcher has let go.
            let holds = switch browse {
            case .list: focusedChannelId != nil
            case .guide: gridOwnsFocus
            case .recordings, .channels: focusedControl == nil
            }
            held = holds ? held + 1 : 0
            if held == 6 { break }
            guard focusedControl?.isToolbar == true else { continue }
            switch browse {
            case .list where !visibleChannels.isEmpty: requestChannelFocus()
            case .guide where !visibleChannels.isEmpty: requestGuideFocus()
            case .recordings, .channels: pageFocusRequest &+= 1
            default: break
            }
        }
        arriving = false
    }

    /// Back from Recordings or Channels: the view they were opened from. On
    /// now and Guide are the root of the tab, so there the press is the shell's.
    private var encoreLeavePage: (() -> Void)? {
        guard encoreLayout, let target = EncoreLiveViews.back(from: browse, openedFrom: viewBeforePage) else { return nil }
        return {
            viewBeforePage = nil
            openView(target)
        }
    }

    @ViewBuilder private func encoreBrowseRegion(contentWidth: Double) -> some View {
        switch browse {
        case .channels:
            LibraryChannelsView(focusRequest: pageFocusRequest, encoreState: channelsPage,
                                focusEncoreHeader: { focusedControl = Self.channelsTarget($0) })
        case .recordings:
            DvrRecordingsPanel(focusRequest: pageFocusRequest, dvr: dvr, now: now)
        case .list, .guide:
            if visibleChannels.isEmpty {
                encoreEmptyLineup
            } else if browse == .guide {
                tvBrowseContent(contentWidth: contentWidth)
            } else {
                let pictureWidth = EncoreLiveMetrics.pictureWidth(pictureSize, contentWidth: contentWidth)
                EncoreTVOnScreen {
                    HStack(alignment: .top, spacing: EncoreLiveMetrics.columnGap) {
                        tvChannelList.frame(width: contentWidth - pictureWidth - EncoreLiveMetrics.columnGap)
                        encoreNowPlaying(pictureWidth: pictureWidth)
                    }
                }
            }
        }
    }

    /// No channels: loading, a failure that can be tried again, or a filter
    /// that hides them all. Each says which, and focus has somewhere to be.
    private var encoreEmptyLineup: some View {
        VStack(alignment: .leading, spacing: 20) {
            if live.channels.isEmpty {
                Text(live.message).font(.system(size: MarqueeTVMetrics.body, weight: .medium)).foregroundStyle(Palette.onBg)
                Button("Refresh channels") {
                    Task { await live.load(origin: model.origin, token: Session.shared.credentials.token) }
                }
                .encoreLiveAction()
            } else {
                Text("No channels match").font(.system(size: MarqueeTVMetrics.body, weight: .medium)).foregroundStyle(Palette.onBg)
                Button("Show all channels") { query = ""; favoritesOnly = false; hideProtected = false; requestChannelFocus() }
                    .encoreLiveAction()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .focusSection()
    }

    /// The channel the picture column is about: the one being watched while
    /// there is a picture, the one under focus while there is not.
    private var encoreDetailChannel: LiveTvChannel? { holdsPicture ? live.watching ?? focusedTvChannel : focusedTvChannel }

    private func encoreNowPlaying(pictureWidth: Double) -> some View {
        let channel = encoreDetailChannel
        let programme = channel.flatMap { live.airing($0, now: now).now }
        let watching = live.playing && channel?.id == live.watching?.id
        return VStack(alignment: .leading, spacing: 20) {
            Button { fullscreen = true } label: {
                livePictureSurface(width: pictureWidth, height: pictureWidth * 9 / 16)
            }
            .buttonStyle(EncoreLivePictureStyle())
            .focusEffectDisabled()
            .focused($focusedControl, equals: .picture)
            .disabled(!live.playing)
            .accessibilityLabel("Full screen")
            .accessibilityIdentifier("live-picture")
            .modifier(detailInput(from: .picture, region: .onNow))
            EncoreLiveProgramme(title: programme?.title ?? channel?.guideName ?? "Live TV",
                                pills: channel.map { (watching ? ["LIVE"] : []) + EncoreLiveFormat.pills($0) } ?? [],
                                timeLeft: programme.flatMap { EncoreLiveText.minutesLeft($0, now: now) },
                                recording: channel.flatMap { recordingContext(channel: $0, programme: programme) },
                                line: programme?.synopsis.map { Text($0).foregroundStyle(Palette.onBg.opacity(0.85)) }) {
                if let channel {
                    if channel.watchable {
                        Button { watchFullScreen(channel) } label: { Label(watching ? "Full screen" : "Watch", systemImage: "play.fill") }
                            .encoreLiveAction(primary: true)
                            .focused($focusedControl, equals: .watch)
                            .modifier(detailInput(from: .watch, region: .onNow))
                            .accessibilityIdentifier("live-watch")
                    }
                    if let programme, model.features.recordings {
                        Button { toggleRecording(channel, programme) } label: {
                            Label(recordingIsPlanned(channel, programme) ? "Don't record" : "Record", systemImage: "record.circle")
                        }
                            .encoreLiveAction()
                            .focused($focusedControl, equals: .record)
                            .modifier(detailInput(from: .record, region: .onNow))
                    }
                    Button { showSchedule(channel) } label: { Label("Channel schedule", systemImage: "calendar") }
                        .encoreLiveAction()
                        .focused($focusedControl, equals: .schedule)
                        .modifier(detailInput(from: .schedule, region: .onNow))
                }
            }
        }
        .frame(width: pictureWidth, alignment: .topLeading)
    }

    /// The guide, at this channel's current programme.
    private func showSchedule(_ channel: LiveTvChannel) {
        rememberSchedulePosition(channel)
        returnGuideToNow()
        openView(.guide)
    }

    private func rememberSchedulePosition(_ channel: LiveTvChannel) {
        focusedGuideChannelId = channel.id
        focusedGuideProgrammeStart = live.airing(channel, now: now).now?.start
        focusedGuideChannelHeader = false
        guideAnchorTime = now
    }

    /// The segment of the view on show.
    private var currentViewTarget: FocusTarget {
        switch browse {
        case .list: return .channels
        case .guide: return .guide
        case .recordings: return .recordings
        case .channels: return .libraryChannels
        }
    }

    /// Under Encore, coming down from the top bar lands on the view that is
    /// open, even where no button is straight below the tab.
    private struct EncorePageEntry: ViewModifier {
        let encore: Bool
        let focus: FocusState<FocusTarget?>.Binding
        let view: FocusTarget
        func body(content: Content) -> some View {
            if encore { content.focusSection().defaultFocus(focus, view, priority: .userInitiated) } else { content }
        }
    }

    /// The picture has a size only while there is one and the page draws it
    /// beside its content: not on Recordings, nor where the guide lies over it.
    private var showsPictureSizes: Bool {
        holdsPicture && browse != .recordings && browse != .channels && tvLayout.presented != .guideOverlay
    }

    /// Small, Medium and Large resize the picture where it is; Full is the
    /// same press as selecting the picture. One outlined group, like the
    /// browse segments at the other end of the toolbar.
    private var tvPictureSizes: some View {
        HStack(spacing: 0) {
            Text("Picture").font(LiveTvType.secondary).foregroundStyle(Palette.muted)
                .lineLimit(1).fixedSize()
                .padding(.leading, 16).padding(.trailing, 10)
                .accessibilityHidden(true)
            pictureSegment(.small, target: .pictureSmall)
            pictureSegment(.medium, target: .pictureMedium)
            pictureSegment(.large, target: .pictureLarge)
            segment("Full", active: false) { fullscreen = true }
                .focused($focusedControl, equals: .pictureFull)
                .modifier(toolbarInput(from: .pictureFull))
                .accessibilityLabel("Full screen")
                .accessibilityIdentifier("live-picture-full")
        }
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Palette.outline, lineWidth: 1))
    }

    private func pictureSegment(_ size: LiveTvPictureSize, target: FocusTarget) -> some View {
        segment(size.label, active: pictureSize == size) { pictureSize = size }
            .focused($focusedControl, equals: target)
            .modifier(toolbarInput(from: target))
            .accessibilityLabel("\(size.label) picture")
            .accessibilityAddTraits(pictureSize == size ? .isSelected : [])
            .accessibilityIdentifier("live-picture-" + size.rawValue)
    }
    #endif

    #if os(iOS)
    private func setTouchBrowse(_ view: LiveTvBrowseView) {
        browse = view
        browse.persist()
    }

    /// The picture's size where it sits, and Full screen beside it. A phone
    /// has two sizes; a tablet has the television's three.
    private var touchPictureSizes: some View {
        let tablet = horizontalSizeClass == .regular
        let sizes: [LiveTvPictureSize] = tablet ? LiveTvPictureSize.allCases : [.small, .large]
        return HStack(spacing: 0) {
            ForEach(sizes) { size in
                let active = tablet ? pictureSize == size : pictureSize.phoneFullWidth == size.phoneFullWidth
                segment(size.label, active: active) { pictureSize = size }
                    .accessibilityLabel("\(size.label) picture")
                    .accessibilityAddTraits(active ? .isSelected : [])
            }
            segment("Full", active: false) { fullscreen = true; overlayVisible = true }
                .accessibilityLabel("Full screen")
        }
        .padding(2)
        .background(Palette.surface, in: RoundedRectangle(cornerRadius: 10))
    }

    /// Earlier, Now and Later for the guide in the page.
    private var touchGuideTime: some View {
        EncoreTouchGuideTime(canEarlier: canPageGuide(by: -1), canLater: canPageGuide(by: 1),
                             earlier: { pageGuide(by: -1) }, now: { returnGuideToNow() }, later: { pageGuide(by: 1) })
    }
    #endif

    /// The conflict count rides on the chip. A viewer whose Thursday has two
    /// programmes and one tuner should learn that from the toolbar, not from
    /// an empty file the next morning.
    private var recordingsLabel: String {
        if let label = dvr.indicatorLabel { return label }
        return dvr.conflicts > 0 ? "Recordings · \(dvr.conflicts)" : "Recordings"
    }

    /// Exact-airing state wins. A different airing on the watched channel is
    /// only described as channel context (head/tail padding); it never lends
    /// its red badge or title to the programme currently on screen.
    private func recordingContext(channel: LiveTvChannel,
                                  programme: LiveTvProgramme?) -> String? {
        if let programme,
           let active = dvr.activeRecording(channelId: channel.id, airingStart: programme.start) {
            return active.displayState
        }
        if let programme,
           let planned = dvr.recording(channelId: channel.id, airingStart: programme.start) {
            return planned.stopping ? "Stopping" : planned.state.label
        }
        guard let active = dvr.overview?.active.first(where: {
            $0.channelId == channel.id && $0.captureStart <= now && now < $0.captureEnd
        }) else { return nil }
        if now < active.airingStart {
            return "Recording early padding for \(active.title)"
        }
        if now >= active.airingEnd {
            return "Recording \(active.title) · end padding · until \(liveTvTime(active.captureEnd))"
        }
        return nil
    }

    /// Library channels have a player of their own, so opening them gives the
    /// tuner back exactly as leaving the Live TV tab does.
    private func showLibraryChannels() {
        guard browse != .channels else { return }
        rememberViewBeforePage()
        if mayRelease { Task { await live.stop() } }
        browse = .channels
        #if os(tvOS)
        lastToolbarFocus = .libraryChannels
        cancelBrowseFocusRestoration()
        focusedChannelId = nil
        if encoreLayout { pageFocusRequest &+= 1 }
        #endif
    }

    /// Recordings or Channels asked for from outside this page.
    private func takeRequestedView() {
        guard encoreLayout, let requested = remoteNavigation.requestedLiveView else { return }
        remoteNavigation.requestedLiveView = nil
        switch requested {
        case .recordings: showRecordings()
        case .channels: showLibraryChannels()
        case .list, .guide: browse = requested
        }
    }

    /// Recordings and Channels lie over the view they were opened from.
    private func rememberViewBeforePage() {
        if browse == .list || browse == .guide { viewBeforePage = browse }
    }

    private func showRecordings() {
        rememberViewBeforePage()
        browse = .recordings
        browse.persist()
        #if os(tvOS)
        // The grid and the list both restore focus when they believe they own
        // it. Leaving either armed would take the focus straight back off the
        // page that just opened.
        guideFocusRequested = false
        channelFocusRequested = false
        channelFocusCoordinator.leave()
        focusedChannelId = nil
        #endif
    }

    private func segment(_ label: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(label)
                #if os(tvOS)
                .font(LiveTvType.primary)
                // A segment is one word and never shortens; the summary
                // beside the segments gives way instead.
                .lineLimit(1)
                .fixedSize()
                .padding(.horizontal, 16)
                .frame(height: 48)
                #else
                .font(.system(size: 13, weight: .semibold))
                .lineLimit(1)
                .padding(.horizontal, 12)
                .frame(height: 40)
                #endif
                .background(active ? Palette.surfaceHi : Color.clear, in: RoundedRectangle(cornerRadius: 8))
        }
        #if os(tvOS)
        .buttonStyle(LiveTvGuideButtonStyle())
        .focusEffectDisabled()
        #else
        .buttonStyle(.plain)
        .foregroundStyle(active ? Palette.onBg : Palette.muted)
        #endif
    }

    #if os(iOS)
    /// Full-bleed 16:9, with the chips and the two actions on the picture
    /// rather than in a six-line bar underneath it.
    @ViewBuilder private func phonePicture(in geometry: GeometryProxy) -> some View {
        let airing = live.watching.map { live.airing($0, now: now) } ?? .none
        PlayerSurface(player: live.player, pictureInPicture: pictureInPicture,
                      pgsOverlay: nil, allowsPictureInPicture: true)
            .frame(maxWidth: .infinity)
            .frame(height: min(geometry.size.width * 9 / 16, geometry.size.height * 0.4))
            .overlay(alignment: .topLeading) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("● LIVE · \(live.watching?.guideNumber ?? "") \(live.watching?.guideName ?? "")")
                    if let channel = live.watching,
                       let context = recordingContext(channel: channel, programme: airing.now) {
                        Label(context, systemImage: "record.circle.fill")
                    }
                }
                .font(.system(size: 11, weight: .bold))
                .foregroundStyle(.white)
                .padding(.horizontal, 8).padding(.vertical, 4)
                .background(.black.opacity(0.6), in: RoundedRectangle(cornerRadius: 7))
                .padding(10)
            }
            .overlay(alignment: .topTrailing) {
                HStack(spacing: 0) {
                    if pictureInPicture.isSupported {
                        Button { pictureInPicture.toggle() } label: {
                            Image(systemName: "pip").frame(width: 44, height: 44)
                        }
                        .accessibilityLabel("Picture in picture")
                    }
                    Button { fullscreen = true } label: {
                        Image(systemName: "arrow.up.left.and.arrow.down.right")
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Full screen")
                }
                .buttonStyle(.plain)
                .foregroundStyle(.white)
                .shadow(color: .black.opacity(0.6), radius: 3)
                .padding(2)
            }
            .overlay(alignment: .bottom) {
                LiveTvProgressLine(value: airing.progress ?? 0, height: 3)
            }
    }

    /// What is on, in two lines: the title, then its times and what follows.
    private var phoneCaptionText: some View {
        let channel = live.watching
        let airing = channel.map { live.airing($0, now: now) } ?? .none
        let detail = [
            airing.now.map { "\(liveTvTime($0.start))–\(liveTvTime($0.end))" },
            airing.now.flatMap { $0.end > now ? "\(max(0, ($0.end - now) / 60)) min left" : nil },
            channel.flatMap { recordingContext(channel: $0, programme: airing.now) },
            airing.next.map { "Next: \($0.title)" }
        ].compactMap { $0 }.joined(separator: " · ")
        return VStack(alignment: .leading, spacing: 2) {
            Text(airing.now?.title ?? live.title ?? "Live television")
                .font(.system(size: 15, weight: .semibold)).lineLimit(1)
            Text(detail).font(.system(size: 12)).foregroundStyle(Palette.muted).lineLimit(1)
        }
    }

    /// Captions, sound, stream information and stop, each a 44 pt target.
    private var phoneCaptionButtons: some View {
        HStack(spacing: 0) {
            LiveTvCaptionMenu(captions: live.captions).labelStyle(.iconOnly)
                .frame(minWidth: 44, minHeight: 44)
            Button { muted.toggle(); live.player.isMuted = muted } label: {
                Image(systemName: muted ? "speaker.slash" : "speaker.wave.2")
                    .frame(width: 44, height: 44)
            }
            .accessibilityLabel(muted ? "Unmute" : "Mute")
            Button { showingInfo = true } label: {
                Image(systemName: "info.circle").frame(width: 44, height: 44)
            }
            .accessibilityLabel("Stream information")
            Button { Task { await live.stop() } } label: {
                Image(systemName: "stop.circle").frame(width: 44, height: 44)
            }
            .accessibilityLabel("Stop")
        }
        .buttonStyle(.plain)
    }

    /// One 56 pt caption line where the six-line `nowBar` used to be.
    private var phoneCaption: some View {
        HStack(spacing: 4) {
            phoneCaptionText
            Spacer(minLength: 4)
            phoneCaptionButtons
        }
        .frame(height: 56)
        .padding(.leading, 12).padding(.trailing, 4)
    }

    /// The Small picture on a phone: a strip beside the title, so the list
    /// or the guide keeps most of the screen. Tapping the picture makes it
    /// full width again.
    private var phoneCompactPlayer: some View {
        let airing = live.watching.map { live.airing($0, now: now) } ?? .none
        return VStack(spacing: 0) {
            HStack(alignment: .center, spacing: 12) {
                PlayerSurface(player: live.player, pictureInPicture: pictureInPicture,
                              pgsOverlay: nil, allowsPictureInPicture: true)
                    .frame(width: 160, height: 90)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                    .overlay(alignment: .bottom) {
                        LiveTvProgressLine(value: airing.progress ?? 0, height: 3)
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                    }
                    .contentShape(Rectangle())
                    .onTapGesture { pictureSize = .large }
                    .accessibilityLabel("Live picture")
                    .accessibilityHint("Makes the picture full width")
                    .accessibilityAddTraits(.isButton)
                VStack(alignment: .leading, spacing: 4) {
                    Text("● LIVE · \(live.watching?.guideNumber ?? "") \(live.watching?.guideName ?? "")")
                        .font(.system(size: 11, weight: .bold)).foregroundStyle(Palette.accent).lineLimit(1)
                    phoneCaptionText
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12).padding(.top, 8)
            HStack(spacing: 0) {
                Spacer(minLength: 0)
                if pictureInPicture.isSupported {
                    Button { pictureInPicture.toggle() } label: {
                        Image(systemName: "pip").frame(width: 44, height: 44)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Picture in picture")
                }
                phoneCaptionButtons
            }
            .padding(.trailing, 4)
        }
    }

    @ToolbarContentBuilder private var phoneNavigationActions: some ToolbarContent {
        if browse != .channels {
        ToolbarItem(placement: .topBarTrailing) {
            Button { showingSearch = true } label: { Image(systemName: "magnifyingglass") }
                .accessibilityLabel("Find a channel")
        }
        }
        if encoreLayout {
            // With a picture, More is beside its other controls.
            if !holdsPicture, browse != .channels {
                ToolbarItem(placement: .topBarTrailing) { encoreMoreButton { Image(systemName: "ellipsis.circle") } }
            }
        } else {
        ToolbarItem(placement: .topBarTrailing) {
            Menu {
                Button("Refresh channels") {
                    Task { await live.load(origin: model.origin, token: Session.shared.credentials.token) }
                }
                Button(hideProtected ? "Show protected" : "Hide protected") { hideProtected.toggle() }
                Button("Recording activity") { showingDvrActivity = true }
                if live.message.contains("Cleanup is unconfirmed") {
                    Button("Retry cleanup") { Task { await live.stop() } }
                }
                Button("Leave Live TV") { Task { await live.stop(); onLeave() } }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
        }
        }
        EncoreProfileToolbarItem(encore: encoreLayout, root: .liveTv)
    }
    #endif

    #if os(iOS)
    /// The touch browse region. Television routes to `tvBrowseRegion`, so this
    /// is compiled for iOS alone rather than kept alive with tvOS branches
    /// nothing reaches.
    @ViewBuilder private var browseRegion: some View {
        browseContent
            // On the whole region, not on the On now list: the nav-bar icon
            // sets `showingSearch` from either tab, and a `.searchable` that
            // exists in only one of them leaves the flag stuck true and the
            // field silently absent.
            .searchable(text: $query, isPresented: $showingSearch,
                        prompt: "Number, name, or what is on")
    }

    @ViewBuilder private var browseContent: some View {
        switch browse {
        case .recordings, .channels:
            DvrRecordingsPanel(dvr: dvr, now: now)
                .padding(.horizontal, 12)
        case .list:
            touchChannelList
        case .guide:
            guideGrid
        }
    }

    // MARK: Encore on touch

    /// iPhone: the picture and its controls over one switcher and the open
    /// view. iPad: a heading, then the picture beside the list or the guide.
    @ViewBuilder private func encoreTouchPage(in geometry: GeometryProxy) -> some View {
        if browse == .channels {
            // One place for Channels whatever the width, so a phone turning
            // or a window resizing never rebuilds it and stops its channel.
            VStack(spacing: horizontalSizeClass == .regular ? 20 : 0) {
                if horizontalSizeClass == .regular {
                    encoreTabletHeader(width: geometry.size.width).pageMargin().padding(.top, 8)
                }
                // It has a picture of its own, and a phone's views go under it.
                LibraryChannelsView(embedded: true,
                                    switcher: horizontalSizeClass == .regular ? nil : AnyView(encoreTouchSwitcher))
            }
        } else if encoreHoldsPicture, EncoreLiveTouchMetrics.beside(geometry.size),
                  horizontalSizeClass != .regular || EncoreLiveTouchMetrics.low(geometry.size) {
            // A phone on its side: under the picture there is no room for a list.
            HStack(alignment: .top, spacing: 16) {
                encorePhonePicture(strip: false).frame(width: EncoreLiveTouchMetrics.sidewaysPicture(in: geometry.size))
                VStack(spacing: 10) {
                    if showingSearch { encorePhoneFind } else { encoreTouchSwitcher }
                    encorePhoneContent(size: nil)
                }
            }
        } else if horizontalSizeClass == .regular {
            VStack(spacing: 20) {
                encoreTabletHeader(width: geometry.size.width)
                encoreTabletContent(in: CGSize(width: geometry.size.width - 2 * encorePageMargin, height: geometry.size.height))
            }
            .pageMargin()
            .padding(.top, 8)
        } else {
            VStack(spacing: 0) {
                if encoreHoldsPicture {
                    encorePhonePicture(strip: guideExpanded)
                } else if live.release == .unconfirmed || encoreLast?.stoppedAt != nil && browse != .recordings {
                    encoreStoppedStrip.pageMargin().padding(.top, 8)
                }
                Group { if showingSearch { encorePhoneFind } else { encoreTouchSwitcher } }
                    .pageMargin().padding(.vertical, 10)
                encorePhoneContent(size: encoreGuideSize)
            }
        }
    }

    private var encoreTouchSwitcher: some View {
        EncoreLiveTouchSwitcher(selected: browse) {
            ForEach(LiveTvBrowseView.offered(model.features)) { view in
                switch view {
                case .list: encoreTouchSegment(.list, "On now", id: "live-view-on-now") { setTouchBrowse(.list) }
                case .guide: encoreTouchSegment(.guide, "Guide", id: "live-view-guide") { setTouchBrowse(.guide) }
                case .recordings: encoreTouchSegment(.recordings, recordingsLabel, id: "live-view-recordings", action: showRecordings)
                case .channels: encoreTouchSegment(.channels, "Channels", id: "live-view-channels", action: showLibraryChannels)
                }
            }
        }
    }

    private func encoreTouchSegment(_ view: LiveTvBrowseView, _ label: String, id: String, action: @escaping () -> Void) -> some View {
        Button(label, action: action)
            .buttonStyle(EncoreLiveTouchSegmentStyle(active: browse == view, compact: horizontalSizeClass != .regular))
            .accessibilityIdentifier(id)
            .accessibilityAddTraits(browse == view ? .isSelected : [])
            .id(view)
    }

    private func encoreMoreButton<Content: View>(@ViewBuilder label: () -> Content) -> some View {
        Button { openLiveRemoteMenu("more", opener: "live:more") } label: { label() }
            .accessibilityLabel("More")
            .accessibilityIdentifier("live-more")
            .remoteControl("live:more", label: "More") { openLiveRemoteMenu("more", opener: "live:more") }
    }

    /// Ends the channel and gives the tuner back; Pause does neither.
    private func encoreStopButton<Style: ButtonStyle>(_ style: Style) -> some View {
        Button(action: stopWatching) { Label("Stop", systemImage: "stop.fill") }
            .buttonStyle(style)
            .accessibilityHint("Ends the channel and frees the tuner")
            .accessibilityIdentifier("live-stop")
    }

    private func encoreCaptionsButton<Style: ButtonStyle>(_ style: Style) -> some View {
        Button { openLiveRemoteMenu("tracks", opener: "live:captions") } label: { Label("Captions", systemImage: "captions.bubble") }
            .buttonStyle(style)
            .disabled(!live.playing)
            .accessibilityIdentifier("live-tv-captions")
            .remoteControl("live:captions", label: "Captions") { openLiveRemoteMenu("tracks", opener: "live:captions") }
    }

    private func encoreFullScreenButton<Style: ButtonStyle>(_ style: Style) -> some View {
        Button(action: enterFullScreen) { Label("Full screen", systemImage: "arrow.up.left.and.arrow.down.right") }
            .buttonStyle(style)
            .disabled(!live.playing)
            .accessibilityIdentifier("live-full-screen")
    }

    private func enterFullScreen() {
        guard live.playing else { return }
        overlayVisible = true
        fullscreen = true
    }

    private func leaveFullScreen() {
        temporaryGuide = false
        fullscreen = false
    }

    private func stopWatching() {
        encoreLast = encoreCurrent.map { EncoreLiveLast(channel: $0, stoppedAt: Int(Date().timeIntervalSince1970)) }
        encoreSelection = nil
        leaveFullScreen()
        // The strip says what was stopped; "Paused" or "Starting" no longer holds.
        Task { await live.stop(saying: "") }
    }

    /// The channel in the picture, or the one on its way there.
    private var encoreCurrent: LiveTvChannel? { live.watching ?? live.tuning }

    /// The page keeps the picture's place from the press that starts a channel.
    private var encoreHoldsPicture: Bool { holdsPicture || live.busy }

    /// A programme is read beside the picture where there is a column for it.
    private var encoreInlineDetails: Bool {
        encoreBeside && !guideExpanded && encoreHoldsPicture && (browse == .list || browse == .guide)
    }

    /// The listing the viewer opened, unless it is simply what is playing.
    private var encoreInspected: (LiveTvChannel, LiveTvProgramme?)? {
        guard encoreInlineDetails, let selection = encoreSelection,
              let found = EncoreLiveSelection.resolve(selection, channels: live.channels, guide: live.guide, watching: live.watching, now: now),
              found.0.id == selection.channelId else { return nil }
        let airing = found.1.map { $0.start <= now && now < $0.end } ?? true
        return found.0.id == encoreCurrent?.id && airing ? nil : found
    }

    private var encoreGuideSize: EncoreLiveGuideSize? {
        guard encoreHoldsPicture, browse == .list || browse == .guide else { return nil }
        return guideExpanded
            ? EncoreLiveGuideSize(label: "Show picture", symbol: "chevron.down", direction: 1) { guideExpanded = false }
            : EncoreLiveGuideSize(label: browse == .guide ? "Expand guide" : "Expand list", symbol: "chevron.up", direction: -1) { guideExpanded = true }
    }

    private func encoreMuteButton<Style: ButtonStyle>(_ style: Style) -> some View {
        Button { muted.toggle(); live.player.isMuted = muted } label: {
            Label(muted ? "Unmute" : "Mute", systemImage: muted ? "speaker.slash" : "speaker.wave.2")
        }
        .buttonStyle(style)
    }

    private func encorePauseButton<Style: ButtonStyle>(_ style: Style) -> some View {
        Button { live.setPaused(!live.paused) } label: {
            Label(live.paused ? "Play" : "Pause", systemImage: live.paused ? "play.fill" : "pause.fill")
        }
        .buttonStyle(style)
        .disabled(!live.playing)
        .accessibilityIdentifier("live-play-pause")
        .remoteControl("live:play", label: live.paused ? "Play" : "Pause") { live.setPaused(!live.paused) }
    }

    /// The picture or what stands in for it. Changing channel keeps its place.
    @ViewBuilder private var encoreTouchSurface: some View {
        if live.playing && !fullscreen {
            PlayerSurface(player: live.player, pictureInPicture: pictureInPicture, pgsOverlay: nil, allowsPictureInPicture: true)
        } else {
            ZStack {
                Palette.surface
                if live.retuning || live.busy { ProgressView().tint(.white).accessibilityLabel("Changing channel") }
                else if !live.playing {
                    VStack(spacing: 8) {
                        Image(systemName: "tv").font(.system(size: 28))
                        Text("Choose a channel").font(.system(size: 17, weight: .semibold))
                    }
                    .foregroundStyle(Palette.muted)
                }
            }
        }
    }

    @ViewBuilder private func encorePhonePicture(strip: Bool) -> some View {
        let channel = encoreCurrent
        let programme = channel.flatMap { live.airing($0, now: now).now }
        let title = programme?.title ?? live.title ?? "Live television"
        let line = channel.map { $0.guideNumber + " " + EncoreLiveText.line($0, programme) } ?? ""
        VStack(spacing: 12) {
            // One picture for both sizes, so the player's view is never made again.
            let layout = strip ? AnyLayout(HStackLayout(spacing: 12)) : AnyLayout(ZStackLayout(alignment: .bottomLeading))
            layout {
                encoreTouchSurface
                    .aspectRatio(16 / 9, contentMode: .fit)
                    .frame(width: strip ? 160 : nil)
                    .fixedSize(horizontal: false, vertical: true)
                    .clipShape(RoundedRectangle(cornerRadius: strip ? 10 : 0, style: .continuous))
                    .overlay(alignment: .topLeading) { if live.playing, !strip { EncoreLiveTouchBadge(paused: live.paused).padding(16) } }
                    .contentShape(Rectangle())
                    .onTapGesture(perform: enterFullScreen)
                encorePictureCaption(title, line)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, strip ? 0 : EncoreMetrics.pageMargin).padding(.top, strip ? 0 : 40).padding(.bottom, strip ? 0 : 12)
                    .background { if !strip { LinearGradient(colors: [.clear, .black.opacity(0.8)], startPoint: .top, endPoint: .bottom) } }
                    .foregroundStyle(strip ? Palette.onBg : .white)
                    .allowsHitTesting(false)
            }
            .padding(.horizontal, strip ? EncoreMetrics.pageMargin : 0).padding(.top, strip ? 8 : 0)
            let style = EncoreLiveTouchActionStyle(stacked: true)
            HStack(spacing: 8) {
                encorePauseButton(style)
                encoreStopButton(style)
                encoreMuteButton(style)
                encoreFullScreenButton(style)
                encoreMoreButton { Label("More", systemImage: "ellipsis") }.buttonStyle(style)
            }
            .pageMargin()
        }
    }

    private func encorePictureCaption(_ title: String, _ line: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.system(size: 22, weight: .bold)).lineLimit(1).minimumScaleFactor(0.7)
            Text(line).font(.system(size: 14, weight: .medium)).lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private func encorePhoneContent(size: EncoreLiveGuideSize?) -> some View {
        switch browse {
        case .list:
            VStack(spacing: 0) {
                if let size { EncoreLiveGuideBar(title: "On now", size: size) {}.pageMargin() }
                encoreChannelList(tile: false)
            }
        case .guide:
            VStack(alignment: .leading, spacing: 4) {
                EncoreLiveGuideBar(title: nil, size: size) { touchGuideTime }.pageMargin()
                guideGrid.padding(.leading, EncoreMetrics.pageMargin)
            }
        case .recordings: DvrRecordingsPanel(dvr: dvr, now: now).pageMargin()
        // Beside a picture that is on its side there is no room; the portrait
        // page draws Channels itself.
        case .channels: EmptyView()
        }
    }

    /// The time steps, and the hours they have reached where there is room.
    private var encoreGuideTools: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) { touchGuideTime; Text(encoreGuideRange).fixedSize() }
            touchGuideTime
        }
        .font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
    }

    private var encoreGuideRange: String {
        let start = Date(timeIntervalSince1970: TimeInterval(guideWindowStart))
        let day = Calendar.current.isDateInToday(start) ? "Today" : Calendar.current.isDateInTomorrow(start) ? "Tomorrow"
            : start.formatted(.dateTime.weekday(.wide))
        return day + " · " + EncoreLiveText.times(guideWindowStart, guideWindowStart + guidePageSpan)
    }

    private func inspectAiring(_ channel: LiveTvChannel, _ programme: LiveTvProgramme?) {
        if encoreLayout, !fullscreen, encoreInlineDetails {
            encoreSelection = EncoreLiveSelection(channelId: channel.id, start: programme?.start)
        } else if let programme {
            detailChannel = channel
            detail = programme
        }
    }

    /// Plays the channel where the viewer already is: in the page's picture, or
    /// in the full screen that is up. Full screen is only ever asked for.
    private func watchEncoreStation(_ channel: LiveTvChannel) {
        guard channel.watchable else { return }
        encoreSelection = nil
        if fullscreen { temporaryGuide = false; overlayVisible = true; overlayGeneration &+= 1 }
        // Playing, or already on its way: a second press must not tune it again.
        guard encoreCurrent?.id != channel.id else { return }
        Task { await live.watch(channel) }
    }

    @ViewBuilder private func encoreChannelList(tile: Bool, selected: String? = nil) -> some View {
        if visibleChannels.isEmpty {
            ContentUnavailableView {
                Label(live.channels.isEmpty ? "No channels yet" : "No channels match", systemImage: "tv")
            } description: {
                if live.channels.isEmpty { Text(live.message) }
            } actions: {
                if live.channels.isEmpty {
                    Button("Refresh channels") { Task { await live.load(origin: model.origin, token: Session.shared.credentials.token) } }
                        .buttonStyle(EncoreLiveTouchActionStyle())
                } else {
                    Button("Show all channels") { query = ""; favoritesOnly = false; hideProtected = false }
                        .buttonStyle(EncoreLiveTouchActionStyle())
                }
            }
        } else {
            ScrollView {
                LazyVStack(spacing: tile ? 0 : 4) {
                    ForEach(visibleChannels) { channel in
                        let airing = live.airing(channel, now: now)
                        HStack(spacing: 0) {
                            Button { inspectAiring(channel, airing.now) } label: {
                                EncoreLiveTouchRow(model: EncoreChannelRowModel(
                                    live: channel, airing: airing, now: now,
                                    watching: live.watching?.id == channel.id, logo: live.stationLogo(channel),
                                    noProgramme: "No guide data"), tile: tile)
                            }
                            .disabled(!encoreInlineDetails && airing.now == nil)
                            .accessibilityAddTraits(channel.id == selected ? .isSelected : [])
                            .accessibilityIdentifier("live-tv-channel-\(channel.guideNumber)")
                            Button { watchEncoreStation(channel) } label: {
                                Image(systemName: "play.fill").frame(width: 44, height: 44)
                            }
                            .foregroundStyle(channel.id == selected ? Palette.accent : Palette.onBg)
                            .accessibilityLabel("Watch \(channel.title) live")
                            .disabled(!channel.watchable || live.busy)
                        }
                        .buttonStyle(.plain)
                        .background(channel.id == selected ? Palette.accent.opacity(0.08) : .clear, in: RoundedRectangle(cornerRadius: 10))
                        .overlay {
                            if channel.id == selected {
                                RoundedRectangle(cornerRadius: 10).stroke(Palette.accent.opacity(0.7)).allowsHitTesting(false)
                            }
                        }
                    }
                }
                // The raised row reaches past the margin; its text keeps it.
                .padding(.horizontal, tile ? 0 : EncoreMetrics.pageMargin - 12)
                .padding(.bottom, 16)
            }
        }
    }

    // MARK: Encore on iPad

    private func encoreTabletHeader(width: CGFloat) -> some View {
        let wide = width >= 1000
        return VStack(spacing: 12) {
            ZStack {
                HStack(spacing: 12) {
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        Text("Live TV").font(.system(size: 28, weight: .bold)).foregroundStyle(Palette.onBg)
                            .accessibilityAddTraits(.isHeader)
                        if browse != .channels {
                            Text(encoreChannelCount).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
                        }
                    }
                    .lineLimit(1).fixedSize()
                    Spacer(minLength: 0)
                    if browse != .channels {
                    Button { favoritesOnly.toggle() } label: {
                        Image(systemName: favoritesOnly ? "star.fill" : "star").font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(favoritesOnly ? Palette.tint : Palette.onBg)
                            .frame(width: 44, height: 44)
                            .background(Palette.surface, in: Circle())
                            .overlay { Circle().stroke(Palette.outline, lineWidth: 1) }
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Favorites only")
                    .accessibilityAddTraits(favoritesOnly ? .isSelected : [])
                    encoreFindField(width: 196)
                    encoreMoreButton { Image(systemName: "ellipsis") }.buttonStyle(EncoreLiveTouchActionStyle(round: true, height: 44))
                    }
                }
                if wide { encoreTouchSwitcher.fixedSize() }
            }
            if !wide { encoreTouchSwitcher }
        }
    }

    private var encoreChannelCount: String {
        let shown = visibleChannels.count, total = live.channels.count
        var text = shown == total ? "\(total) channels" : "\(shown) of \(total) channels"
        if live.guide?.freshness == "stale" { text += " · guide is stale" }
        return text
    }

    /// The phone's search takes the switcher's place while it is open.
    private var encorePhoneFind: some View {
        HStack(spacing: 12) {
            encoreFindField(width: nil).focused($findFocused).onAppear { findFocused = true }
            Button("Cancel") { query = ""; showingSearch = false }
                .font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.tint)
                .buttonStyle(.plain).frame(minHeight: 44)
        }
        .frame(height: 50)
    }

    private func encoreFindField(width: CGFloat?) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").foregroundStyle(Palette.muted).accessibilityHidden(true)
            TextField("Find a channel", text: $query)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .foregroundStyle(Palette.onBg)
            if !query.isEmpty {
                Button { query = "" } label: { Image(systemName: "xmark.circle.fill").foregroundStyle(Palette.muted).frame(width: 32, height: 44) }
                    .buttonStyle(.plain).accessibilityLabel("Clear search")
            }
        }
        .font(.system(size: 15, weight: .medium))
        .padding(.leading, 16).padding(.trailing, 8)
        .frame(width: width, height: 44)
        .frame(maxWidth: width == nil ? .infinity : nil)
        .background(Palette.surface, in: Capsule())
        .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
    }

    /// The picture on top and the guide, or the channel list, under it.
    private func encoreTabletContent(in page: CGSize) -> some View {
        VStack(spacing: 16) {
            if encoreHoldsPicture {
                encoreTabletStage(in: page, strip: guideExpanded || browse == .recordings)
            } else if browse != .recordings || live.release == .unconfirmed {
                encoreStoppedStrip
            }
            switch browse {
            // Drawn by the page itself.
            case .channels: EmptyView()
            case .recordings: DvrRecordingsPanel(dvr: dvr, now: now)
            case .guide:
                encoreTabletPanel("Guide") { encoreGuideTools } content: { guideGrid }
            case .list:
                encoreTabletPanel("On now") {
                    Text(liveTvTime(now)).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
                } content: {
                    encoreChannelList(tile: true, selected: (encoreInspected?.0 ?? encoreCurrent)?.id)
                }
            }
        }
        .animation(.easeInOut(duration: 0.25), value: guideExpanded)
    }

    private func encoreTabletPanel<Tools: View, Content: View>(
        _ title: String, @ViewBuilder tools: () -> Tools, @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(spacing: 0) {
            EncoreLiveGuideBar(title: title, size: encoreGuideSize, tools: tools)
                .padding(.leading, 16).padding(.trailing, 6)
                .background(Palette.surface)
            Divider().overlay(Palette.outline)
            content().padding(.leading, 12)
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .clipShape(UnevenRoundedRectangle(topLeadingRadius: EncoreLiveTouchMetrics.radius, topTrailingRadius: EncoreLiveTouchMetrics.radius, style: .continuous))
        .overlay {
            UnevenRoundedRectangle(topLeadingRadius: EncoreLiveTouchMetrics.radius, topTrailingRadius: EncoreLiveTouchMetrics.radius, style: .continuous)
                .stroke(Palette.outline, lineWidth: 1).allowsHitTesting(false)
        }
    }

    /// The picture with its programme beside or beneath it, or the strip that
    /// is left of both. One picture throughout: changing the layout moves it.
    private func encoreTabletStage(in page: CGSize, strip: Bool) -> some View {
        let picture = strip ? EncoreLiveTouchMetrics.strip : EncoreLiveTouchMetrics.picture(in: page)
        let beside = EncoreLiveTouchMetrics.beside(page)
        let layout = strip ? AnyLayout(HStackLayout(spacing: 16))
            : beside ? AnyLayout(HStackLayout(alignment: .top, spacing: EncoreLiveTouchMetrics.gap))
            : AnyLayout(VStackLayout(spacing: 14))
        let outline = RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous)
        return layout {
            encoreTouchSurface
                .frame(width: picture.width, height: picture.height)
                .overlay(alignment: .topLeading) { if live.playing { EncoreLiveTouchBadge(paused: live.paused).padding(strip ? 6 : 12) } }
                .clipShape(RoundedRectangle(cornerRadius: strip ? 0 : EncoreLiveTouchMetrics.radius, style: .continuous))
                .contentShape(Rectangle())
                .onTapGesture(perform: enterFullScreen)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("live-page-picture")
            if strip { encoreStripControls.padding(.trailing, 14) }
            else if beside { encoreDetailsColumn.frame(height: picture.height) }
            else { encoreUnderPicture }
        }
        .background { if strip { outline.fill(Palette.surface) } }
        .overlay { if strip { outline.stroke(Palette.outline, lineWidth: 1).allowsHitTesting(false) } }
        .clipShape(outline)
    }

    private var encoreDetailsColumn: some View {
        VStack(alignment: .leading, spacing: 10) {
            ScrollView {
                Group {
                    if let (channel, programme) = encoreInspected { encoreInspectedDetails(channel, programme) }
                    else { encorePlayingDetails }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrollBounceBehavior(.basedOnSize)
            .accessibilityIdentifier("live-programme-preview")
            ViewThatFits(in: .horizontal) {
                VStack(spacing: 10) {
                    HStack(spacing: 10) { encoreStageButtons; Spacer(minLength: 0); encoreRecordButton(EncoreLiveTouchActionStyle()) }
                    encoreFullScreenButton(EncoreLiveTouchActionStyle(primary: true, fill: true))
                }
                // Too narrow for five across: Record shares the second row.
                VStack(alignment: .leading, spacing: 10) {
                    HStack(spacing: 8) { encoreStageButtons }
                    HStack(spacing: 8) {
                        encoreRecordButton(EncoreLiveTouchActionStyle(fill: true))
                        encoreFullScreenButton(EncoreLiveTouchActionStyle(primary: true, fill: true))
                    }
                }
            }
        }
    }

    @ViewBuilder private var encoreStageButtons: some View {
        encorePauseButton(EncoreLiveTouchActionStyle())
        encoreStopButton(EncoreLiveTouchActionStyle())
        encoreMuteButton(EncoreLiveTouchActionStyle(round: true))
        encoreCaptionsButton(EncoreLiveTouchActionStyle(round: true))
    }

    /// Records what is playing; another listing brings its own.
    @ViewBuilder private func encoreRecordButton(_ style: EncoreLiveTouchActionStyle) -> some View {
        if encoreInspected == nil, model.features.recordings, let channel = live.watching, let programme = live.airing(channel, now: now).now {
            let planned = recordingIsPlanned(channel, programme)
            Button { toggleRecording(channel, programme) } label: { Label(planned ? "Don't record" : "Record", systemImage: planned ? "stop.circle" : "record.circle") }
                .buttonStyle(style)
        }
    }

    private func encoreEyebrow(_ words: String, _ channel: LiveTvChannel?) -> some View {
        Text([words, channel.map(EncoreLiveText.station)].compactMap { $0 }.joined(separator: " · ").uppercased())
            .font(.system(size: 13, weight: .bold)).kerning(1).foregroundStyle(Palette.tint).lineLimit(1)
    }

    /// Times, kind and picture class, whatever the guide knows.
    private func encoreFacts(_ channel: LiveTvChannel, _ programme: LiveTvProgramme?) -> String {
        ([programme.map { EncoreLiveText.times($0.start, $0.end) }, programme?.episode, programme?.filters?.first].compactMap { $0 }
            + EncoreLiveFormat.pills(channel).prefix(1)).joined(separator: " · ")
    }

    private func encoreProgress(_ airing: LiveTvAiring) -> some View {
        HStack(spacing: 12) {
            LiveTvProgressLine(value: airing.progress ?? 0, height: 4).frame(maxWidth: 260)
            if let left = airing.now.flatMap({ EncoreLiveText.minutesLeft($0, now: now) }) {
                Text(left).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg).fixedSize()
            }
        }
    }

    @ViewBuilder private var encorePlayingDetails: some View {
        let channel = encoreCurrent
        let airing = channel.map { live.airing($0, now: now) } ?? .none
        VStack(alignment: .leading, spacing: 8) {
            encoreEyebrow(live.playing ? "On now" : "Starting", channel)
            Text(airing.now?.title ?? live.title ?? channel?.guideName ?? "Live television")
                .font(.system(size: 26, weight: .bold)).foregroundStyle(Palette.onBg).lineLimit(2)
                .accessibilityAddTraits(.isHeader)
            if let channel {
                Text(encoreFacts(channel, airing.now)).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            }
            if airing.now != nil { encoreProgress(airing) }
            if let synopsis = airing.now?.synopsis ?? airing.now?.episodeTitle {
                Text(synopsis).font(.system(size: 15)).foregroundStyle(Palette.onBg).padding(.top, 2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let next = airing.next {
                (Text("Next at \(liveTvTime(next.start)) · ").foregroundStyle(Palette.muted) + Text(next.title).fontWeight(.semibold).foregroundStyle(Palette.onBg))
                    .font(.system(size: 15)).lineLimit(1)
            }
            if let channel { encoreRecordingContext(channel, airing.now) }
        }
    }

    @ViewBuilder private func encoreRecordingContext(_ channel: LiveTvChannel, _ programme: LiveTvProgramme?) -> some View {
        if let context = recordingContext(channel: channel, programme: programme) {
            Button { showingDvrActivity = true } label: { Label(context, systemImage: "record.circle.fill") }
                .font(.system(size: 14, weight: .medium)).buttonStyle(.plain).frame(minHeight: 44)
        }
    }

    /// Another listing, read while the picture plays on.
    private func encoreInspectedDetails(_ channel: LiveTvChannel, _ programme: LiveTvProgramme?) -> some View {
        let onAir = programme.map { $0.start <= now && now < $0.end } ?? true
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                encoreEyebrow(onAir ? "On now" : (programme?.start ?? 0) > now ? "Upcoming" : "Previously", channel)
                Spacer(minLength: 8)
                Button("What's playing") { encoreSelection = nil }
                    .font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.tint).buttonStyle(.plain)
                    .frame(minHeight: 44).contentShape(Rectangle())
                    .accessibilityIdentifier("live-show-playing")
            }
            Text(programme?.title ?? channel.guideName).font(.system(size: 26, weight: .bold)).foregroundStyle(Palette.onBg).lineLimit(2)
                .accessibilityAddTraits(.isHeader)
            Text(encoreFacts(channel, programme)).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) { encoreInspectedActions(channel, programme, onAir: onAir) }
                VStack(alignment: .leading, spacing: 8) { encoreInspectedActions(channel, programme, onAir: onAir) }
            }
            if let episode = programme?.episodeTitle { Text(episode).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg) }
            if let synopsis = programme?.synopsis {
                Text(synopsis).font(.system(size: 15)).foregroundStyle(Palette.onBg).fixedSize(horizontal: false, vertical: true)
            }
            encoreRecordingContext(channel, programme)
        }
    }

    @ViewBuilder private func encoreInspectedActions(_ channel: LiveTvChannel, _ programme: LiveTvProgramme?, onAir: Bool) -> some View {
        if onAir {
            Button { watchEncoreStation(channel) } label: { Label("Watch live", systemImage: "play.fill") }
                .buttonStyle(EncoreLiveTouchActionStyle(primary: true, height: 44))
                .accessibilityIdentifier("live-watch-programme")
                .disabled(!channel.watchable || live.busy)
        }
        if let programme, model.features.recordings, programme.end > now {
            Group {
                recordAction(channel, programme)
                recordSeriesAction(channel, programme)
                if programme.start > now { remindAction(channel, programme) }
            }
            .frame(minHeight: 44)
        }
    }

    /// A tall page: what is on and every control in one row under the picture.
    private var encoreUnderPicture: some View {
        let channel = encoreCurrent
        let airing = channel.map { live.airing($0, now: now) } ?? .none
        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .center, spacing: 16) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(airing.now?.title ?? live.title ?? channel?.guideName ?? "Live television")
                        .font(.system(size: 22, weight: .bold)).foregroundStyle(Palette.onBg)
                    if let channel {
                        Text(EncoreLiveText.station(channel) + " · " + encoreFacts(channel, airing.now)).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
                    }
                }
                .lineLimit(1)
                .accessibilityElement(children: .combine)
                Spacer(minLength: 0)
                if airing.now != nil { encoreProgress(airing).frame(maxWidth: 260) }
            }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    encoreStageButtons
                    encoreRecordButton(EncoreLiveTouchActionStyle())
                    Spacer(minLength: 0)
                    encoreFullScreenButton(EncoreLiveTouchActionStyle(primary: true))
                }
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) { encoreStageButtons }
                    HStack(spacing: 8) {
                        encoreRecordButton(EncoreLiveTouchActionStyle(fill: true))
                        encoreFullScreenButton(EncoreLiveTouchActionStyle(primary: true, fill: true))
                    }
                }
            }
        }
    }

    /// Beside the strip's small picture: what is on, and the same controls.
    private var encoreStripControls: some View {
        let channel = encoreCurrent
        let airing = channel.map { live.airing($0, now: now) } ?? .none
        return HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 5) {
                Text(airing.now?.title ?? live.title ?? channel?.guideName ?? "Live television")
                    .font(.system(size: 17, weight: .bold)).foregroundStyle(Palette.onBg)
                Text([channel.map(EncoreLiveText.station), airing.now.map { EncoreLiveText.times($0.start, $0.end) }, airing.now.flatMap { EncoreLiveText.minutesLeft($0, now: now) }]
                    .compactMap { $0 }.joined(separator: " · "))
                    .font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted)
                if airing.now != nil { LiveTvProgressLine(value: airing.progress ?? 0, height: 4).frame(maxWidth: 260) }
            }
            .lineLimit(1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .layoutPriority(-1)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    encorePauseButton(EncoreLiveTouchActionStyle())
                    encoreStopButton(EncoreLiveTouchActionStyle())
                    encoreMuteButton(EncoreLiveTouchActionStyle(round: true))
                    encoreFullScreenButton(EncoreLiveTouchActionStyle(primary: true))
                }
                HStack(spacing: 8) {
                    encorePauseButton(EncoreLiveTouchActionStyle(round: true))
                    encoreStopButton(EncoreLiveTouchActionStyle())
                    encoreMuteButton(EncoreLiveTouchActionStyle(round: true))
                    encoreFullScreenButton(EncoreLiveTouchActionStyle(primary: true, round: true))
                }
            }
        }
    }

    /// In the picture's place once nothing plays. It says so, and offers the
    /// channel that was on.
    private var encoreStoppedStrip: some View {
        // A phone has room for what happened, or for what to do.
        let wide = horizontalSizeClass == .regular
        let unconfirmed = live.release == .unconfirmed
        let hint = !wide && encoreLast?.stoppedAt != nil ? "" : browse == .guide ? "Pick any channel below to watch." : "Press play beside any channel to watch."
        return HStack(spacing: 14) {
            if wide {
                Image(systemName: "tv").font(.system(size: 20, weight: .semibold)).foregroundStyle(Palette.onBg)
                    .frame(width: 48, height: 48).background(Palette.surfaceHi, in: Circle()).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text("Nothing is playing").font(.system(size: 17, weight: .bold)).foregroundStyle(Palette.onBg)
                Text(EncoreLiveLast.line(encoreLast, release: live.release, hint: hint))
                    .font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("live-nothing-playing")
            Spacer(minLength: 0)
            if unconfirmed {
                Button("Retry stop") { Task { await live.stop(saying: "") } }
                    .buttonStyle(EncoreLiveTouchActionStyle())
                    .accessibilityIdentifier("live-retry-stop")
            } else if let last = encoreLast {
                Button { watchEncoreStation(last.channel) } label: {
                    Label(wide ? "Watch \(last.channel.guideName) again" : "Watch again", systemImage: "play.fill")
                }
                .buttonStyle(EncoreLiveTouchActionStyle(primary: true))
                .layoutPriority(1)
                .accessibilityLabel("Watch \(last.channel.guideName) again")
                .accessibilityIdentifier("live-watch-again")
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
        .frame(minHeight: EncoreLiveTouchMetrics.strip.height)
        .background(Palette.surface, in: RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous))
        .overlay { RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous).stroke(Palette.outline, lineWidth: 1).allowsHitTesting(false) }
    }

    /// Full screen: the player's own controls, for a channel.
    private func encoreTouchOverlay(channel: LiveTvChannel?, airing: LiveTvAiring) -> some View {
        let programme = airing.now
        // A phone held upright has no room for every control in one row.
        let upright = horizontalSizeClass == .compact && verticalSizeClass == .regular
        return EncoreTouchChrome(
            title: programme?.title ?? live.title ?? "Live television",
            line: channel.map { (live.paused ? "Paused" : "Live") + " · " + EncoreLiveText.station($0) },
            pills: channel.map(EncoreLiveFormat.pills) ?? [], method: nil, onMethod: {},
            time: programme.map { (liveTvTime($0.start), [liveTvTime($0.end), EncoreLiveText.minutesLeft($0, now: now)].compactMap { $0 }.joined(separator: " · ")) },
            aside: horizontalSizeClass != .regular ? nil : airing.next.map {
                Text("Next at \(liveTvTime($0.start))  ").foregroundStyle(.white.opacity(0.75)) + Text($0.title).fontWeight(.semibold)
            },
            subtitles: upright ? nil : AnyView(HStack(spacing: 14) { encoreSurfaceButtons })
        ) {
            encoreExitButton
        } transport: {
            if upright { HStack(spacing: 14) { encoreSurfaceButtons } }
        } marker: {
            EmptyView()
        } timeline: {
            if programme != nil { LiveTvProgressLine(value: airing.progress ?? 0, height: 4, track: .white.opacity(0.3)) }
        } options: {
            HStack(spacing: 18) {
                Button { temporaryGuide = true; overlayGeneration &+= 1 } label: { Label("Guide", systemImage: "rectangle.split.3x3") }
                    .accessibilityIdentifier("live-player-guide")
                Button { showingInfo = true; overlayGeneration &+= 1 } label: { Label("Info", systemImage: "info.circle") }
                    .accessibilityLabel("Stream information")
                encoreMoreButton { Label("More", systemImage: "ellipsis") }
            }
            .buttonStyle(EncoreTouchLabelStyle())
        }
        .background { LinearGradient(colors: [.black.opacity(0.6), .clear, .clear, .black.opacity(0.75)], startPoint: .top, endPoint: .bottom).ignoresSafeArea().allowsHitTesting(false) }
    }

    private var encoreExitButton: some View {
        Button(action: leaveFullScreen) { Label("Exit full screen", systemImage: "arrow.down.right.and.arrow.up.left") }
            .buttonStyle(EncoreTouchPillStyle())
            .accessibilityIdentifier("live-exit-full-screen")
    }

    /// Over the guide in full screen: the way out and Stop stay where they can be seen.
    private var encoreGuideTopBar: some View {
        HStack {
            encoreExitButton
            Spacer(minLength: 12)
            encoreStopButton(EncoreTouchPillStyle())
        }
        .padding(.horizontal, 16).padding(.vertical, 6)
        .frame(maxHeight: .infinity, alignment: .top)
    }

    @ViewBuilder private var encoreSurfaceButtons: some View {
        encorePauseButton(EncoreTouchRoundStyle(size: 64, primary: true)).labelStyle(.iconOnly)
        encoreStopButton(EncoreTouchLabelStyle())
        encoreMuteButton(EncoreTouchRoundStyle(size: 44)).labelStyle(.iconOnly)
        encoreCaptionsButton(EncoreTouchRoundStyle(size: 44)).labelStyle(.iconOnly)
    }

    /// The page's guide over the lower half of the picture, which plays on.
    private var encoreGuideOverPicture: some View {
        VStack(spacing: 0) {
            EncoreLiveGuideBar(title: "Guide", size: EncoreLiveGuideSize(label: "Hide guide", symbol: "chevron.down", direction: 1) {
                temporaryGuide = false
                overlayGeneration &+= 1
            }) { encoreGuideTools }
                .padding(.leading, 16).padding(.trailing, 6)
                .background(Palette.surface)
            guideGrid.padding(.leading, 12)
        }
        .background(Palette.bg.opacity(0.92))
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    /// Pinching in, or a swipe down that is plainly vertical, leaves full screen.
    private var leavesFullScreen: some Gesture {
        SimultaneousGesture(
            DragGesture(minimumDistance: 40).onChanged { drag in
                // Asked as the swipe begins: one that closes the guide ends with it closed.
                if encoreExitDrag?.start != drag.startLocation { encoreExitDrag = (drag.startLocation, encoreMayExitByGesture) }
            }.onEnded { drag in
                defer { encoreExitDrag = nil }
                guard encoreExitDrag?.allowed == true, drag.translation.height > 120, drag.translation.height > 2 * abs(drag.translation.width) else { return }
                leaveFullScreen()
            },
            MagnifyGesture().onEnded { if $0.magnification < 0.8, encoreMayExitByGesture { leaveFullScreen() } })
    }

    private var encoreMayExitByGesture: Bool { encoreLayout && !temporaryGuide && !showingInfo }

    private var touchChannelList: some View {
        List(visibleChannels) { channel in
                Button {
                    selectAiring(channel)
                } label: {
                    LiveTvChannelRow(channel: channel, logo: live.stationLogo(channel),
                                     airing: live.airing(channel, now: now),
                                     selected: live.watching?.id == channel.id)
                }
                .disabled(!channel.watchable || live.busy)
                .buttonStyle(.plain)
                .accessibilityIdentifier("live-tv-channel-\(channel.guideNumber)")
                .listRowInsets(EdgeInsets(top: 0, leading: 8, bottom: 0, trailing: 8))
                .listRowBackground(Color.clear)
            }
            .listStyle(.plain)
    }

    /// The tablet page under the toolbar. On now keeps the picture beside the
    /// list; Guide and Recordings put it in a stage above their full-width
    /// content. Nothing here is a sheet.
    @ViewBuilder private func tabletBrowseRegion(in geometry: GeometryProxy) -> some View {
        switch browse {
        case .recordings, .channels:
            // The picture stays while a channel plays: taking it away left
            // the sound and the tuner running with nothing to look at.
            VStack(spacing: 12) {
                if holdsPicture && !fullscreen { tabletGuideStage(in: geometry) }
                DvrRecordingsPanel(dvr: dvr, now: now)
            }
        case .guide:
            VStack(spacing: 12) {
                if holdsPicture && !fullscreen { tabletGuideStage(in: geometry) }
                guideGrid
            }
        case .list:
            if geometry.size.width >= 850 {
                HStack(alignment: .top, spacing: 20) {
                    tabletWatchPanel
                        .frame(width: geometry.size.width * pictureSize.tabletOnNowShare)
                    touchChannelList
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                // Too narrow for a list beside the picture: the same stage
                // as the guide, so the three sizes mean the same thing.
                VStack(spacing: 12) {
                    if holdsPicture && !fullscreen { tabletGuideStage(in: geometry) }
                    touchChannelList
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
    }

    /// The picture and what is on it, above the page's own content. The
    /// stage is exactly as tall as the picture, and the picture never takes
    /// more than two fifths of the height, so the content below always has
    /// room and a smaller picture always buys it rows.
    private func tabletGuideStage(in geometry: GeometryProxy) -> some View {
        let contentWidth = Double(geometry.size.width) - 32
        let tallest = max(110, Double(geometry.size.height) * 0.4)
        let width = min(pictureSize.tabletGuidePictureWidth(contentWidth: contentWidth), (tallest * 16 / 9).rounded())
        let height = (width * 9 / 16).rounded()
        return HStack(alignment: .top, spacing: 20) {
            tabletPicture
                .frame(width: width, height: height)
            ViewThatFits(in: .vertical) {
                VStack(alignment: .leading, spacing: 8) { tabletNowDetails(upNext: false) }
                VStack(alignment: .leading, spacing: 6) { tabletNowDetails(upNext: false, compact: true) }
            }
            .frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .frame(height: height, alignment: .top)
        .clipped()
    }

    @ViewBuilder private var tabletPicture: some View {
        if live.playing && !fullscreen {
            PlayerSurface(player: live.player, pictureInPicture: pictureInPicture,
                          pgsOverlay: nil, allowsPictureInPicture: true)
                .aspectRatio(16 / 9, contentMode: .fit)
                .clipShape(RoundedRectangle(cornerRadius: 14))
        } else if live.retuning {
            RoundedRectangle(cornerRadius: 14).fill(Color.black)
                .aspectRatio(16 / 9, contentMode: .fit)
                .overlay { ProgressView().tint(.white) }
                .accessibilityLabel("Changing channel")
        } else if !live.playing {
            ContentUnavailableView("Choose a channel", systemImage: "tv",
                description: Text("Watch live television and browse what is on alongside the picture."))
                .frame(maxWidth: .infinity)
                .aspectRatio(16 / 9, contentMode: .fit)
                .background(Palette.surface, in: RoundedRectangle(cornerRadius: 14))
        }
    }

    /// `compact` is what fits beside a small picture: what is on, when, and
    /// the picture's own controls. Record and Remind stay one tap away on
    /// the programme itself.
    @ViewBuilder private func tabletNowDetails(upNext: Bool, compact: Bool = false) -> some View {
        if let channel = live.watching {
            let airing = live.airing(channel, now: now)
            HStack(spacing: 10) {
                LiveTvStationChip(name: channel.guideName, logo: live.stationLogo(channel),
                                  width: LiveTvStationChipMetrics.detail.width,
                                  height: LiveTvStationChipMetrics.detail.height)
                Text("LIVE · \(channel.title)").font(.subheadline.weight(.semibold))
                    .foregroundStyle(Palette.accent).lineLimit(1)
            }
            if compact {
                Text(airing.now?.title ?? live.title ?? "Live television")
                    .font(.headline).lineLimit(1)
            } else {
                Text(airing.now?.title ?? live.title ?? "Live television")
                    .font(.title2.bold()).fixedSize(horizontal: false, vertical: true)
                LiveTvFormatBadges(channel: channel)
            }
            if let programme = airing.now, compact {
                Text("\(liveTvTime(programme.start))–\(liveTvTime(programme.end))")
                    .font(.subheadline).foregroundStyle(Palette.muted)
                LiveTvProgressLine(value: airing.progress ?? 0, height: 3)
            } else if let programme = airing.now {
                Text("\(liveTvTime(programme.start))–\(liveTvTime(programme.end))")
                    .font(.subheadline).foregroundStyle(Palette.muted)
                LiveTvProgressLine(value: airing.progress ?? 0, height: 3)
                if let context = recordingContext(channel: channel, programme: programme) {
                    Button { showingDvrActivity = true } label: {
                        Label(context, systemImage: "record.circle.fill")
                    }
                }
                programmeActions(channel, programme)
            }
            HStack {
                Button { fullscreen = true; overlayVisible = true } label: {
                    Label("Full screen", systemImage: "arrow.up.left.and.arrow.down.right")
                }
                LiveTvCaptionMenu(captions: live.captions)
                Menu("More") {
                    Button(muted ? "Unmute" : "Mute") { muted.toggle(); live.player.isMuted = muted }
                    if pictureInPicture.isSupported {
                        Button("Picture in picture") { pictureInPicture.toggle() }
                    }
                    Button("Stream information") { showingInfo = true }
                    Button("Stop") { Task { await live.stop() } }
                }
            }.buttonStyle(.bordered)
            if upNext, let next = airing.next {
                Button { detailChannel = channel; detail = next } label: {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("UP NEXT · \(liveTvTime(next.start))").font(.caption.bold())
                        Text(next.title).font(.headline)
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(16)
                        .background(Palette.surface, in: RoundedRectangle(cornerRadius: 12))
                }.buttonStyle(.plain)
            }
        }
    }

    private var tabletWatchPanel: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                tabletPicture
                tabletNowDetails(upNext: true)
            }.padding(.bottom, 24)
        }
    }

    private func touchGuidePanel(onClose: @escaping () -> Void) -> some View {
        VStack(spacing: 12) {
            HStack {
                Text("Guide").font(.headline)
                Spacer()
                Menu("Guide time") {
                    Button("Earlier") { pageGuide(by: -1) }.disabled(!canPageGuide(by: -1))
                    Button("Now") { returnGuideToNow() }
                    Button("Later") { pageGuide(by: 1) }.disabled(!canPageGuide(by: 1))
                }
                Button("Close", action: onClose)
            }
            guideGrid
        }.padding(16).background(Palette.bg.opacity(0.88))
    }

    /// A 44 pt glyph over the full-screen picture, named for VoiceOver.
    private func fullscreenButton(_ name: String, symbol: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(.system(size: 18, weight: .semibold)).frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(name)
    }

    private var guideGrid: some View {
        GeometryReader { geometry in
            LiveTvGuideGrid(
                onRemoteProgramme: openRemoteProgramme,
                layout: LiveTvGuideReducer.gridLayout(
                    guide: live.guide, channels: visibleChannels,
                    window: LiveTvGridMetrics.window(start: guideWindowStart), now: now,
                    slotSeconds: LiveTvGridMetrics.slotSeconds,
                    pxPerSlot: LiveTvGridMetrics.pxPerSlot(contentWidth: Double(geometry.size.width))),
                dimensions: LiveTvGridMetrics.dimensions(contentWidth: Double(geometry.size.width)),
                slots: LiveTvGuideReducer.gridSlots(
                    window: LiveTvGridMetrics.window(start: guideWindowStart),
                    slotSeconds: LiveTvGridMetrics.slotSeconds),
                playingChannelId: live.watching?.id,
                marks: dvr.marks,
                now: now,
                onAiring: { channel in
                    if encoreLayout { watchEncoreStation(channel) } else { selectAiring(channel) }
                },
                onFuture: { channel, programme in inspectAiring(channel, programme) },
                restoreChannelId: focusedGuideChannelId,
                restoreProgrammeStart: focusedGuideProgrammeStart,
                restoreChannelHeader: focusedGuideChannelHeader,
                restoreAnchorTime: guideAnchorTime,
                onFocus: rememberGuideFocus,
                onTopBoundary: { _ in },
                restoreRequest: 0,
                restoreAllowed: false,
                onFocusOwnershipChanged: { _ in },
                encoreTouch: encoreLayout,
                openCell: encoreLayout && encoreInlineDetails && !fullscreen
                    ? encoreSelection.flatMap { selection in selection.start.map { (selection.channelId, $0) } } : nil)
        }
    }

    #endif

    #if os(tvOS)
    private var focusedTvChannel: LiveTvChannel? {
        tvFocusedChannelId.flatMap { id in visibleChannels.first { $0.id == id } }
            ?? live.watching
            ?? visibleChannels.first
    }

    /// Lists are tall and narrow; grids are wide. On now is a 620 pt column
    /// beside a large picture; Guide is a short stage over a full-width grid.
    @ViewBuilder private func tvBrowseRegion(in geometry: GeometryProxy) -> some View {
        let contentWidth = max(640, Double(geometry.size.width) - 2 * Double(liveContentInset))
        let contentHeight = max(320, Double(geometry.size.height) - 48 - 20)
        switch tvLayout.presented {
        case _ where encoreLayout:
            encoreBrowseRegion(contentWidth: contentWidth)
        case _ where browse == .recordings:
            // Full width, and under the toolbar rather than beside a picture:
            // a schedule is a list of rows with long titles and long reasons,
            // and the 620 pt column the channel list wants would cut them.
            DvrRecordingsPanel(dvr: dvr, now: now)
        case .guideOverlay:
            overPicturePanel(contentWidth: contentWidth, contentHeight: contentHeight, rows: 5)
        case .guidePreview, .channelBrowser:
            if browse == .guide {
                VStack(spacing: 14) {
                    guideStage(contentWidth: contentWidth)
                    tvBrowseContent(contentWidth: contentWidth)
                }
            } else {
                let pictureWidth = pictureSize.tvOnNowPictureWidth(contentWidth: contentWidth)
                // The column never gets narrower than its row of actions,
                // however small the picture in it.
                let columnWidth = max(pictureWidth, min(LiveTvView.tvDetailColumnFloor, contentWidth - LiveTvView.tvListColumnWidth - 24))
                HStack(alignment: .top, spacing: 24) {
                    tvChannelList.frame(width: max(LiveTvView.tvListColumnWidth, contentWidth - columnWidth - 24))
                    onNowDetail(pictureWidth: pictureWidth, columnWidth: columnWidth, contentHeight: contentHeight)
                }
            }
        }
    }

    static let tvListColumnWidth: CGFloat = 620
    /// Room for Watch, Don't record, Record series and Forget reminder on one line.
    static let tvDetailColumnFloor: Double = 820
    /// The full-screen guide shows this many channels: enough to change
    /// channel by, few enough that the picture keeps two thirds of the screen.
    static let miniGuideRows = 3
    static let miniGuideHeight = CGFloat(miniGuideRows) * LiveTvGridMetrics.rowHeight + 34 + 110

    /// The picture and everything known about what is on it, to the right of
    /// the list. The picture takes the width the list does not.
    private func onNowDetail(pictureWidth: Double, columnWidth: Double, contentHeight: Double) -> some View {
        let pictureHeight = min(pictureWidth * 9 / 16, max(220, contentHeight - 120))
        return VStack(alignment: .leading, spacing: 12) {
            livePicture(width: pictureWidth, height: pictureHeight)
                .modifier(detailInput(from: .picture, region: .onNow))
            focusedProgrammeDetails(synopsisLines: 2, eyebrow: false)
            if let channel = focusedTvChannel { channelSchedule(channel) }
            Spacer(minLength: 0)
        }
        .frame(width: columnWidth, alignment: .topLeading)
    }

    /// Reserve guide height for programmes; an idle preview has no action.
    /// The stage is as tall as the chosen picture, so a larger picture costs
    /// grid rows and nothing else moves.
    private func guideStage(contentWidth: Double) -> some View {
        let picture = pictureSize.tvGuidePicture
        return HStack(alignment: .top, spacing: 24) {
            if holdsPicture {
                livePicture(width: picture.width, height: picture.height)
                    .modifier(detailInput(from: .picture, region: .guideStage))
            }
            focusedProgrammeDetails(synopsisLines: holdsPicture ? pictureSize.tvGuideSynopsisLines : 1,
                                    eyebrow: true, showFormats: holdsPicture && pictureSize != .small)
                .frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .frame(height: holdsPicture ? picture.height + 16 : 176)
    }

    private enum DetailRegion { case onNow, guideStage }

    /// The detail region's actions that can take focus, in row order. Watch
    /// is disabled on a channel that cannot be watched and Remind me on a
    /// programme that has begun; a move that lands on a disabled button is
    /// dropped by the platform, so those are simply not in the row.
    private var detailActionTargets: [FocusTarget] {
        if encoreLayout {
            guard let channel = encoreDetailChannel else { return [] }
            let records = model.features.recordings && live.airing(channel, now: now).now != nil
            return (channel.watchable ? [.watch] : []) + (records ? [.record] : []) + [.schedule]
        }
        guard let channel = focusedTvChannel, let programme = detailProgramme else { return [] }
        var targets: [FocusTarget] = []
        if channel.watchable { targets.append(.watch) }
        targets.append(.record)
        targets.append(.recordSeries)
        if programme.start > now { targets.append(.remind) }
        return targets
    }

    /// The programme the detail region describes and acts on: the focused
    /// guide cell's on the Guide page, what is on now otherwise.
    private var detailProgramme: LiveTvProgramme? {
        guard let channel = focusedTvChannel else { return nil }
        let airing = live.airing(channel, now: now)
        if browse == .guide, channel.id == focusedGuideChannelId,
           let start = focusedGuideProgrammeStart {
            return live.guide?.channels.first(where: { $0.id == channel.id })?
                .programmes.first(where: { $0.start == start }) ?? airing.now
        }
        return airing.now
    }

    /// The detail region under the routing table's `browser` row: the page's
    /// own navigator performs the move, because the engine's geometric answer
    /// to "left from the picture" is whichever list row happens to sit at the
    /// picture's height, never the row the viewer came from. Every focusable
    /// in the region has a key; a direction that has nowhere to go is a dead
    /// press rather than an escape into the engine's guesswork.
    ///
    /// Returns whether the press was used — the adapter consumes it either way.
    private func detailInput(from source: FocusTarget, region: DetailRegion) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .guide, state: { .browser }) { outcome, input in
            guard outcome == .delegate else { return false }
            return moveDetailFocus(input, from: source, region: region)
        }
    }

    private func moveDetailFocus(_ input: LiveTvContractInput, from current: FocusTarget,
                                 region: DetailRegion) -> Bool {
        let actions = detailActionTargets
        let pictureFocusable = live.playing
        switch (current, input) {
        case (.picture, .left):
            if region == .onNow { requestChannelFocus() }
        case (.picture, .right):
            if let first = actions.first { focusedControl = first }
        case (.picture, .up):
            returnToToolbar()
        case (.picture, .down):
            switch region {
            case .onNow:
                if let first = actions.first { focusedControl = first }
            case .guideStage:
                requestGuideFocus()
            }
        case (let action, .left) where action.isDetailAction:
            if let at = actions.firstIndex(of: action), at > 0 {
                focusedControl = actions[at - 1]
            } else if pictureFocusable {
                focusedControl = .picture
            } else if region == .onNow {
                requestChannelFocus()
            }
        case (let action, .right) where action.isDetailAction:
            if let at = actions.firstIndex(of: action), at + 1 < actions.count {
                focusedControl = actions[at + 1]
            }
        case (let action, .up) where action.isDetailAction:
            if region == .onNow, pictureFocusable {
                focusedControl = .picture
            } else {
                returnToToolbar()
            }
        case (let action, .down) where action.isDetailAction:
            if region == .guideStage { requestGuideFocus() }
        default:
            return false
        }
        return true
    }

    /// Toolbar input records intent before any later return. Native spatial
    /// arrivals during an Up press cannot overwrite this bookmark.
    private func toolbarInput(from source: FocusTarget) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .guide, state: { .browser }) { _, input in
            arriving = false
            if input == .down { lastToolbarFocus = source }
            return false
        }
    }

    private func returnToToolbar() {
        let fallback: FocusTarget = browse == .guide ? .guide : .channels
        // The picture sizes leave the toolbar when the picture does.
        let sizes: [FocusTarget] = [.pictureSmall, .pictureMedium, .pictureLarge, .pictureFull]
        if let last = lastToolbarFocus, !sizes.contains(last) || showsPictureSizes {
            focusedControl = last
        } else {
            focusedControl = fallback
        }
    }

    /// Up from the first row of the grid on the Guide page. Cells sit under
    /// the stage's actions; the chips and header column sit under the picture.
    /// Whatever is absent falls through to the next thing up, ending at the
    /// toolbar.
    private func guidePageTopBoundary(_ edge: LiveTvGuideTopEdge) {
        let actions = detailActionTargets
        let pictureFocusable = live.playing
        switch edge {
        case .cells:
            if let first = actions.first { focusedControl = first }
            else if pictureFocusable { focusedControl = .picture }
            else { returnToToolbar() }
        case .pagingChips:
            if pictureFocusable { focusedControl = .picture }
            else if let first = actions.first { focusedControl = first }
            else { returnToToolbar() }
        }
    }

    /// Fullscreen video with one opaque panel along the bottom. The panel
    /// never auto-hides: it is the layout, not the overlay.
    private func overPicturePanel(
        contentWidth: Double, contentHeight: Double, rows: Int
    ) -> some View {
        let height = min(contentWidth * 9 / 16, contentHeight)
        return ZStack(alignment: .bottom) {
            livePicture(width: height * 16 / 9, height: height)
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 12) {
                    Text(overPictureHeadline).font(LiveTvType.primary).lineLimit(1)
                    Spacer(minLength: 8)
                    Button { favoritesOnly.toggle() } label: {
                        Label("Favorites", systemImage: favoritesOnly ? "star.fill" : "star")
                    }
                    .buttonStyle(TVReadableButtonStyle(prominent: favoritesOnly, compact: true))
                    .focusEffectDisabled()
                    .focused($focusedControl, equals: .overFavorites)
                    Button("Close") {
                        // The panel this button lives in is about to go; put
                        // focus into the layout that replaces it rather than
                        // leaving the engine to pick.
                        tvLayout = .guidePreview
                        if browse == .guide { requestGuideFocus() } else { requestChannelFocus() }
                    }
                    .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                    .focusEffectDisabled()
                    .focused($focusedControl, equals: .overClose)
                }
                tvBrowseContent(contentWidth: max(640, contentWidth - 40), rows: rows)
            }
            .padding(20)
            .frame(maxWidth: .infinity, alignment: .leading)
            .frame(height: 520)
            .background(Palette.bg)
        }
    }

    private var overPictureHeadline: String {
        let channel = focusedTvChannel
        let airing = channel.map { live.airing($0, now: now) } ?? .none
        return [
            "Guide",
            channel.map { "Focused: \($0.guideNumber) \($0.guideName)" },
            airing.now?.title,
            airing.now.map { liveTvTime($0.start) }
        ].compactMap { $0 }.joined(separator: " · ")
    }

    private func livePictureSurface(width: Double, height: Double) -> some View {
        ZStack {
            if live.playing && !fullscreen {
                PlayerSurface(
                    player: live.player,
                    pictureInPicture: pictureInPicture,
                    pgsOverlay: nil,
                    allowsPictureInPicture: true
                )
            } else {
                ZStack {
                    Palette.surface
                    VStack(spacing: 8) {
                        Image(systemName: "tv")
                        Text("Select a channel to watch live").font(LiveTvType.secondary)
                    }
                    .foregroundStyle(Palette.muted)
                }
            }
        }
        .frame(width: width, height: height)
        .clipped()
    }

    @ViewBuilder private func livePicture(width: Double, height: Double) -> some View {
        Button { fullscreen = true } label: {
            livePictureSurface(width: width, height: height)
            .overlay(alignment: .topLeading) {
                if let watching = live.watching, live.playing {
                    HStack(spacing: 8) {
                        LiveTvStationChip(name: watching.guideName, logo: live.stationLogo(watching),
                                          width: LiveTvStationChipMetrics.pictureBadge.width,
                                          height: LiveTvStationChipMetrics.pictureBadge.height,
                                          font: LiveTvType.badge, foreground: Palette.onBg, padding: 3)
                        Text(watching.title).font(LiveTvType.secondary)
                        Text("LIVE").font(LiveTvType.eyebrow).foregroundStyle(.white)
                            .padding(.horizontal, 7).padding(.vertical, 2)
                            .background(.red, in: Capsule())
                    }
                    .padding(12)
                    if let context = recordingContext(channel: watching,
                                                      programme: live.airing(watching, now: now).now) {
                        Label(context, systemImage: "record.circle.fill")
                            .font(LiveTvType.secondary)
                            .foregroundStyle(.white)
                            .padding(.horizontal, 8).padding(.vertical, 4)
                            .background(.black.opacity(0.65), in: Capsule())
                            .padding(.leading, 12).padding(.top, 48)
                    }
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if live.playing {
                    Text("Select · Fullscreen")
                        .font(LiveTvType.tertiary)
                        .foregroundStyle(.white.opacity(0.75))
                        .padding(12)
                }
            }
            .overlay(alignment: .bottom) {
                if live.playing, let channel = live.watching {
                    LiveTvProgressLine(value: live.airing(channel, now: now).progress ?? 0, height: 4)
                }
            }
        }
        .buttonStyle(LiveTvPictureButtonStyle())
        .focusEffectDisabled()
        .focused($focusedControl, equals: .picture)
        .disabled(!live.playing)
        .accessibilityIdentifier("live-picture")
    }

    private func focusedProgrammeDetails(synopsisLines: Int, eyebrow: Bool, showFormats: Bool = true) -> some View {
        let channel = focusedTvChannel
        let programme = detailProgramme
        let meta = [
            programme.map { "\(liveTvTime($0.start))–\(liveTvTime($0.end))" },
            programme.flatMap { $0.end > now ? "\(max(0, ($0.end - now) / 60)) min left" : nil }
        ].compactMap { $0 }.joined(separator: " · ")
        return VStack(alignment: .leading, spacing: 6) {
            if eyebrow, let channel {
                Text("\(channel.guideNumber) \(channel.guideName)"
                     + (programme.map { " · \(liveTvTime($0.start))–\(liveTvTime($0.end))" } ?? ""))
                    .font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            }
            HStack(alignment: .center, spacing: 12) {
                if let channel {
                    LiveTvStationChip(name: channel.guideName, logo: live.stationLogo(channel),
                                      width: LiveTvStationChipMetrics.detail.width,
                                      height: LiveTvStationChipMetrics.detail.height)
                }
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(programme?.title ?? channel?.guideName ?? "Live TV")
                        .font(LiveTvType.title).lineLimit(1)
                    if !eyebrow && !meta.isEmpty {
                        Text(meta).font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
                    }
                }
            }
            if let synopsis = programme?.synopsis {
                Text(synopsis).font(.system(size: 22, weight: .medium)).lineLimit(synopsisLines)
            }
            if let channel, let context = recordingContext(channel: channel, programme: programme) {
                Label(context, systemImage: "record.circle.fill")
                    .font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.accent)
            }
            if showFormats, let channel { LiveTvFormatBadges(channel: channel) }
            // Up from the grid's first row lands on Watch; down from any of
            // these returns to the cell the grid last held.
            if let channel, let programme { programmeActions(channel, programme, keyed: true) }
            if eyebrow, let footer = guideStageFooter {
                Text(footer).font(.system(size: 22, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }

    private var guideStageFooter: String? {
        guard let watching = live.watching else { return nil }
        let airing = live.airing(watching, now: now)
        return [
            "Now playing: \(airing.now?.title ?? watching.title)",
            airing.now.flatMap { $0.end > now ? "\(max(0, ($0.end - now) / 60)) min left" : nil },
            "Select the picture to watch fullscreen"
        ].compactMap { $0 }.joined(separator: " · ")
    }

    @ViewBuilder private func tvBrowseContent(contentWidth: Double, rows: Int? = nil) -> some View {
        if visibleChannels.isEmpty {
            Button("Clear filters") { query = ""; favoritesOnly = false; hideProtected = false }
                .buttonStyle(TVReadableButtonStyle(prominent: true, compact: true))
                .focusEffectDisabled()
        } else if browse == .guide {
            LiveTvGuideGrid(
                onRemoteProgramme: openRemoteProgramme,
                layout: LiveTvGuideReducer.gridLayout(
                    guide: live.guide,
                    channels: visibleChannels,
                    window: LiveTvGridMetrics.window(start: guideWindowStart),
                    now: now,
                    slotSeconds: LiveTvGridMetrics.slotSeconds,
                    pxPerSlot: guideDimensions(contentWidth: contentWidth).slotWidth
                ),
                dimensions: guideDimensions(contentWidth: contentWidth),
                slots: LiveTvGuideReducer.gridSlots(
                    window: LiveTvGridMetrics.window(start: guideWindowStart),
                    slotSeconds: LiveTvGridMetrics.slotSeconds
                ),
                playingChannelId: live.watching?.id,
                marks: dvr.marks,
                now: now,
                onAiring: selectAiring,
                onFuture: { channel, programme in detailChannel = channel; detail = programme },
                restoreChannelId: focusedGuideChannelId,
                restoreProgrammeStart: focusedGuideProgrammeStart,
                restoreChannelHeader: focusedGuideChannelHeader,
                restoreAnchorTime: guideAnchorTime,
                onFocus: rememberGuideFocus,
                onTopBoundary: { edge in
                    guideFocusRequested = false
                    if fullscreen {
                        // The temporary guide: nothing above the grid but the
                        // panel's Close, and the pills are not drawn.
                        coverControl = .guideClose
                    } else if tvLayout.presented == .guideOverlay {
                        focusedControl = .overClose
                    } else {
                        guidePageTopBoundary(edge)
                    }
                },
                restoreRequest: guideFocusRequest,
                restoreAllowed: guideFocusRequested && browse == .guide,
                onFocusOwnershipChanged: { active in
                    guideFocusRequested = active
                    gridOwnsFocus = active
                },
                paging: LiveTvGuidePaging(
                    canEarlier: canPageGuide(by: -1),
                    canLater: canPageGuide(by: 1),
                    earlier: { pageGuide(by: -1) },
                    now: { returnGuideToNow() },
                    later: { pageGuide(by: 1) },
                    followsNow: guideFollowsNow,
                    day: Date(timeIntervalSince1970: TimeInterval(guideWindowStart))
                        .formatted(.dateTime.weekday(.wide).day().month(.wide))
                ),
                encore: encoreLayout
            )
            // No fixed frame: the grid takes the height it is given. A frame
            // of `rows * rowHeight + 54` overflowed whatever was left and put
            // the last rows off the bottom of the screen.
            .frame(maxHeight: rows.map {
                encoreLayout ? EncoreLiveMetrics.guideGridHeight(rows: $0) : CGFloat($0) * LiveTvGridMetrics.rowHeight + 34
            } ?? .infinity)
        } else {
            tvChannelList
        }
    }

    private func guideDimensions(contentWidth: Double) -> LiveTvGridDimensions {
        encoreLayout ? EncoreLiveMetrics.guideDimensions(contentWidth: contentWidth)
            : LiveTvGridMetrics.dimensions(contentWidth: contentWidth)
    }

    @ViewBuilder private func tvChannelRow(_ channel: LiveTvChannel) -> some View {
        let watching = live.watching?.id == channel.id
        let press = { if !live.busy { watchFullScreen(channel) } }
        if encoreLayout {
            Button(action: press) {
                EncoreLiveChannelRow(model: EncoreChannelRowModel(live: channel, airing: live.airing(channel, now: now), now: now, watching: watching))
            }
            .buttonStyle(EncoreLiveRowStyle())
            // The first press ends the page's arrival, or an Up made right
            // away would be handed straight back to the row.
            .modifier(LiveTvRemoteAdapter(scope: .guide, state: { .browser }) { _, input in
                arriving = false
                // Up from the top is the open view, not whichever is overhead.
                guard input == .up, channel.id == visibleChannels.first?.id else { return false }
                cancelBrowseFocusRestoration()
                focusedControl = .channels
                return true
            })
        } else {
            Button(action: press) {
                LiveTvChannelRow(
                    channel: channel,
                    logo: live.stationLogo(channel),
                    airing: live.airing(channel, now: now),
                    selected: watching
                )
            }
            .buttonStyle(LiveTvChannelButtonStyle())
        }
    }

    private var tvChannelList: some View {
        // `ScrollView` + `LazyVStack` rather than `List`: a tvOS List row
        // stretches to the container and fights a fixed-width column, and the
        // 620 pt width is the whole point of the arrangement.
        ScrollViewReader { scroll in
        ScrollView {
            LazyVStack(spacing: encoreLayout ? EncoreLiveMetrics.rowGap : 4) {
                ForEach(visibleChannels) { channel in
                    // `busy` is checked in the action, not in `.disabled`:
                    // disabling every row while a tune ran took focus off
                    // the row that was just selected and dropped it on the
                    // toolbar, where it stayed after the picture came up.
                    // Select watches full screen in one press: it tunes the
                    // row (or keeps what is playing) and raises the cover.
                    tvChannelRow(channel)
                    .accessibilityIdentifier("live-tv-channel-\(channel.guideNumber)")
                    .focusEffectDisabled()
                    .focused($focusedChannelId, equals: channel.id)
                    .disabled(!channel.watchable)
                    .id(channel.id)
                    .remoteControl("live:channel:" + channel.id, label: channel.title, enabled: channel.watchable && !live.busy) {
                        if channel.watchable && !live.busy { watchFullScreen(channel) }
                    }
                }
            }
            // A focused Encore row grows past its column.
            .padding(encoreLayout ? EncoreLiveMetrics.focusRoom : 0)
            // The last row ends above the edge a television may crop.
            .padding(.bottom, encoreLayout ? MarqueeTVMetrics.safeArea.bottom : 0)
        }
        .padding(encoreLayout ? -EncoreLiveMetrics.focusRoom : 0)
        .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
            guard remoteNavigation.activeScope == "live-tv",
                  let key = remoteNavigation.requestedFocus, key.hasPrefix("live:channel:") else { return }
            scroll.scrollTo(String(key.dropFirst(13)), anchor: .center)
        }
        .onChange(of: focusedChannelId) { _, channelId in
            channelFocusCoordinator.focusChanged(active: channelId != nil)
            channelFocusRequested = channelId != nil
            if let channelId { tvFocusedChannelId = channelId }
        }
        .task(id: channelFocusIdentity) {
            guard let ticket = channelFocusCoordinator.beginRestore(
                request: channelFocusRequest,
                ownerRequested: channelFocusRequested && browse == .list
            ), let target = nearestVisibleChannel(to: tvFocusedChannelId) else { return }
            tvFocusedChannelId = target.id
            // A `LazyVStack` only registers `.focused` for rows it has built,
            // so setting the binding to a row outside the built window leaves
            // the page with nothing focused at all. `List` did this for us.
            scroll.scrollTo(target.id, anchor: .center)
            await Task.yield()
            guard !Task.isCancelled,
                  browse == .list,
                  channelFocusCoordinator.permits(
                    ticket,
                    ownerRequested: channelFocusRequested
                  )
            else { return }
            focusedChannelId = target.id
        }
        }
    }

    private var channelFocusIdentity: String {
        "\(channelFocusRequest)#\(channelFocusRequested)#\(browse.rawValue)"
            + "#\(tvLayout.rawValue)#\(visibleChannels.map(\.id).joined(separator: ","))"
    }

    /// The viewer chose On now or Guide: go there, and open there next time.
    /// Only Recordings used to be remembered on television, so one visit to it
    /// made it the view Live TV opened on from then on.
    private func openView(_ view: LiveTvBrowseView) {
        lastToolbarFocus = view == .guide ? .guide : .channels
        if view == .guide { requestGuideFocus() } else { requestChannelFocus() }
        showView(view)
    }

    /// The one way to change to On now or Guide by choice, from this remote or
    /// a paired one: Live TV opens there next time.
    private func showView(_ view: LiveTvBrowseView) { browse = view; view.persist() }

    // Neither request clears `focusedControl`. Resigning the toolbar's focus
    // first handed the engine a moment to pick some other keyed control, and
    // that arrival cancelled the very restore the press had just requested.
    // The restore's own write moves focus; nothing needs to give it up first.
    private func requestGuideFocus() {
        if browse != .guide {
            now = Int(Date().timeIntervalSince1970)
            synchronizeGuideWindow()
        }
        // The first visit opens on what is being watched; later ones on the
        // cell that was left.
        if encoreLayout, focusedGuideChannelId == nil, let watching = live.watching { rememberSchedulePosition(watching) }
        browse = .guide
        channelFocusRequested = false
        channelFocusCoordinator.leave()
        focusedChannelId = nil
        guideFocusRequest &+= 1
        guideFocusRequested = true
        browseFocusRequestedAt = Date()
    }

    /// The page starts on a channel or a programme, once there is one.
    private var arrivalReady: Bool {
        switch browse {
        case .list: return nearestVisibleChannel(to: tvFocusedChannelId) != nil
        case .guide: return !visibleChannels.isEmpty
        case .recordings: return true
        case .channels: return false
        }
    }

    private func requestChannelFocus() {
        browse = .list
        guideFocusRequested = false
        channelFocusRequest &+= 1
        channelFocusRequested = true
        browseFocusRequestedAt = Date()
    }

    private func cancelBrowseFocusRestoration() {
        guideFocusRequested = false
        channelFocusRequested = false
        channelFocusCoordinator.leave()
    }

    /// The cover is gone: put focus back where the viewer was. On the list,
    /// that is the channel now playing — the reason they went fullscreen — and
    /// on the guide, the cell the grid last held. Requested from `onDismiss`
    /// rather than before `fullscreen = false`, because a write made while
    /// the cover is still on screen targets a covered presentation and is
    /// dropped.
    private func restoreBrowseFocusAfterCover() {
        closeTemporaryGuide()
        switch browse {
        case .guide:
            guideFocusRequest &+= 1
            guideFocusRequested = true
            browseFocusRequestedAt = Date()
        case .list:
            if let watching = live.watching?.id { tvFocusedChannelId = watching }
            requestChannelFocus()
        case .channels:
            break // Its own player, its own way back.
        case .recordings:
            // A schedule page has no row to return to; the engine's own
            // restoration is as good as anything the page could name.
            break
        }
    }

    /// Opening the temporary guide switches the page under the cover to Guide
    /// so the one grid serves both; closing it puts the page back, so leaving
    /// the cover later returns to the view the viewer actually left.
    private func openTemporaryGuide() {
        if browseBeforeTemporaryGuide == nil { browseBeforeTemporaryGuide = browse }
        // Open on what is playing, not on whichever cell the page's grid last
        // held — that could be any channel, or none.
        if let watching = live.watching {
            focusedGuideChannelId = watching.id
            focusedGuideProgrammeStart = live.airing(watching, now: now).now?.start
            focusedGuideChannelHeader = false
            guideAnchorTime = now
        }
        // The window is shared with the page's grid, which may have been
        // paged into the evening; what is playing is on now.
        returnGuideToNow()
        temporaryGuide = true
        overlayGeneration &+= 1
        requestGuideFocus()
    }

    private func closeTemporaryGuide() {
        guard temporaryGuide || browseBeforeTemporaryGuide != nil else { return }
        coverControl = .pillGuide
        temporaryGuide = false
        guideFocusRequested = false
        if let before = browseBeforeTemporaryGuide {
            browse = before
            browseBeforeTemporaryGuide = nil
        }
    }

    /// The row a restore lands on. Never a row that cannot be watched: those
    /// are disabled, and a write aimed at a disabled row is dropped, leaving
    /// the page with nothing focused.
    private func nearestVisibleChannel(to previousId: String?) -> LiveTvChannel? {
        let candidates = visibleChannels.filter(\.watchable)
        if let previousId, let retained = candidates.first(where: { $0.id == previousId }) {
            return retained
        }
        guard let first = candidates.first else { return nil }
        guard let previousId,
              let oldIndex = live.channels.firstIndex(where: { $0.id == previousId })
        else { return first }
        return candidates.min { left, right in
            let leftIndex = live.channels.firstIndex(where: { $0.id == left.id }) ?? 0
            let rightIndex = live.channels.firstIndex(where: { $0.id == right.id }) ?? 0
            return abs(leftIndex - oldIndex) < abs(rightIndex - oldIndex)
        }
    }

    private func channelSchedule(_ channel: LiveTvChannel) -> some View {
        let programmes = live.guide?.channels.first { $0.id == channel.id }?.programmes ?? []
        return VStack(alignment: .leading, spacing: 4) {
            Text("UP NEXT").font(LiveTvType.badge).foregroundStyle(Palette.muted)
            ForEach(programmes.filter { $0.end > now }.prefix(3)) { programme in
                HStack(spacing: 8) {
                    Text(liveTvTime(programme.start)).foregroundStyle(Palette.muted)
                    Text(programme.title).lineLimit(1)
                }
                .font(LiveTvType.tertiary)
            }
        }
    }
    #endif

    private func rememberGuideFocus(
        _ channel: LiveTvChannel,
        _ programme: LiveTvProgramme?,
        _ channelHeader: Bool,
        _ anchor: Int?
    ) {
        focusedGuideChannelId = channel.id
        focusedGuideProgrammeStart = programme?.start
        focusedGuideChannelHeader = channelHeader
        guideAnchorTime = anchor
        #if os(tvOS)
        tvFocusedChannelId = channel.id
        #endif
    }

    private var guidePageSpan: Int {
        LiveTvGridMetrics.visibleSlots * LiveTvGridMetrics.slotSeconds
    }

    private func guidePageStart(by delta: Int) -> Int {
        let proposed = guideWindowStart + delta * guidePageSpan
        guard let available = live.guide?.window else { return guideWindowStart }
        let latest = max(available.start, available.end - guidePageSpan)
        return min(max(proposed, available.start), latest)
    }

    private func canPageGuide(by delta: Int) -> Bool {
        guidePageStart(by: delta) != guideWindowStart
    }

    private func pageGuide(by delta: Int) {
        guideFollowsNow = false
        guideWindowStart = guidePageStart(by: delta)
    }

    private func synchronizeGuideWindow() {
        guideWindowStart = LiveTvGridMetrics.followingWindowStart(
            current: guideWindowStart, now: now, followsNow: guideFollowsNow, available: live.guide?.window)
    }

    private func returnGuideToNow() {
        guideFollowsNow = true
        now = Int(Date().timeIntervalSince1970)
        synchronizeGuideWindow()
    }

    /// Watch · Record · Record series · Remind me, for one guide cell.
    ///
    /// The same four wherever a programme can be acted on, so a viewer who
    /// learns them from the sofa does not have to learn different ones on the
    /// phone. Each of the last three reads the state the marks are already
    /// drawn from, which is why Record can offer to take a scheduled airing
    /// back off the plan without another read.
    ///
    /// `keyed` is the television detail region, whose navigator moves among
    /// these by name. The programme sheet draws the same four unkeyed: it is a
    /// separate presentation with the engine in charge, and a second view
    /// answering to `.watch` would make the page's writes ambiguous.
    @ViewBuilder private func programmeActions(
        _ channel: LiveTvChannel, _ programme: LiveTvProgramme, keyed: Bool = false
    ) -> some View {
        #if os(iOS)
        // Two rows on the phone. Four controls and a "Watch at 10:30 PM" label
        // do not fit one 320 pt line, and a row that overflows silently loses
        // its last button off the edge of the sheet.
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                watchAction(channel, programme)
                recordAction(channel, programme)
            }
            HStack(spacing: 8) {
                recordSeriesAction(channel, programme)
                remindAction(channel, programme)
            }
        }
        #else
        if keyed {
            HStack(spacing: 8) {
                watchAction(channel, programme).focused($focusedControl, equals: .watch)
                    .modifier(detailInput(from: .watch, region: browse == .guide ? .guideStage : .onNow))
                recordAction(channel, programme).focused($focusedControl, equals: .record)
                    .modifier(detailInput(from: .record, region: browse == .guide ? .guideStage : .onNow))
                recordSeriesAction(channel, programme).focused($focusedControl, equals: .recordSeries)
                    .modifier(detailInput(from: .recordSeries, region: browse == .guide ? .guideStage : .onNow))
                remindAction(channel, programme).focused($focusedControl, equals: .remind)
                    .modifier(detailInput(from: .remind, region: browse == .guide ? .guideStage : .onNow))
            }
        } else {
            HStack(spacing: 8) {
                watchAction(channel, programme)
                recordAction(channel, programme)
                recordSeriesAction(channel, programme)
                remindAction(channel, programme)
            }
        }
        #endif
    }

    private func watchAction(
        _ channel: LiveTvChannel, _ programme: LiveTvProgramme
    ) -> some View {
        let future = programme.start > now
        return DvrActionButton(
            label: future ? "Watch at \(liveTvTime(programme.start))" : "Watch",
            prominent: true
        ) {
            // Watching something that has not started is a promise to come
            // back, and a promise to come back is exactly a reminder.
            if future {
                Task { await dvr.remind(channelId: channel.id, airingStart: programme.start) }
            } else {
                #if os(iOS)
                if encoreLayout {
                    // The page's sheet starts the channel once it has gone.
                    if !fullscreen && detail != nil { watchAfterProgrammeSheet = channel.id; detail = nil; return }
                    detail = nil
                    watchEncoreStation(channel)
                    return
                }
                #endif
                detail = nil
                selectAiring(channel)
            }
        }
        .accessibilityIdentifier("live-watch-programme")
        .disabled(!channel.watchable)
    }

    private func recordAction(
        _ channel: LiveTvChannel, _ programme: LiveTvProgramme
    ) -> some View {
        DvrActionButton(label: recordingIsPlanned(channel, programme) ? "Don't record" : "Record") {
            toggleRecording(channel, programme)
        }
    }

    private func recordingIsPlanned(_ channel: LiveTvChannel, _ programme: LiveTvProgramme) -> Bool {
        dvr.recording(channelId: channel.id, airingStart: programme.start).map { $0.state.pending } ?? false
    }

    private func toggleRecording(_ channel: LiveTvChannel, _ programme: LiveTvProgramme) {
        let scheduled = dvr.recording(channelId: channel.id, airingStart: programme.start)
        Task {
            if let scheduled, scheduled.state.pending { await dvr.delete(scheduled) }
            else { await dvr.record(channelId: channel.id, airingStart: programme.start) }
        }
    }

    private func recordSeriesAction(
        _ channel: LiveTvChannel, _ programme: LiveTvProgramme
    ) -> some View {
        DvrActionButton(label: "Record series") {
            Task { await dvr.recordSeries(channelId: channel.id, airingStart: programme.start) }
        }
    }

    private func remindAction(
        _ channel: LiveTvChannel, _ programme: LiveTvProgramme
    ) -> some View {
        let reminder = dvr.reminder(channelId: channel.id, airingStart: programme.start)
        return DvrActionButton(label: reminder == nil ? "Remind me" : "Forget reminder") {
            Task {
                if let reminder { await dvr.forget(reminder) }
                else { await dvr.remind(channelId: channel.id, airingStart: programme.start) }
            }
        }
        .disabled(programme.start <= now)
    }

    /// Select on an On now row: watch that channel full screen in the same
    /// press. One tune path (`selectAiring` → `live.watch`) and one
    /// presentation flag (`fullscreen`); the cover's `onDismiss` puts focus
    /// back on the row being watched (`restoreBrowseFocusAfterCover`).
    ///
    /// The cover may rise before the session is granted. That is safe:
    /// `watch` raises `busy` in the same main-actor step that detaches the old
    /// player, and `closeSurfaceIfSessionFinished` closes the cover only when
    /// both `playing` and `busy` are false — a refused tune therefore returns
    /// to the list with its message, exactly as a stop does.
    private func watchFullScreen(_ channel: LiveTvChannel) {
        guard channel.watchable else { return }
        // Already on the cover (the temporary guide): the existing answer.
        guard !fullscreen else { selectAiring(channel); return }
        if !(live.playing && live.watching?.id == channel.id) {
            // `watch` can return without ever raising `busy` (no lease yet),
            // so no observer would fire; settle the cover once it returns.
            Task {
                await live.watch(channel)
                closeSurfaceIfSessionFinished()
            }
        }
        #if os(tvOS)
        tvFocusedChannelId = channel.id
        #endif
        fullscreen = true
    }

    private func selectAiring(_ channel: LiveTvChannel) {
        #if os(iOS)
        // A reminder or the companion remote chooses a channel like the page does.
        if encoreLayout { watchEncoreStation(channel); return }
        #endif
        if live.playing && live.watching?.id == channel.id {
            #if os(tvOS)
            // Selecting the playing channel in the temporary guide: the
            // picture is already fullscreen behind it, so the answer is to
            // get out of the way. `fullscreen = true` was a dead press here.
            if fullscreen && temporaryGuide {
                closeTemporaryGuide()
                return
            }
            #endif
            fullscreen = true
        } else {
            Task { await live.watch(channel) }
        }
    }

    #if os(tvOS)
    private var liveTelemetryStrip: some View {
        let chips = Self.liveSurfaceChips(
            status: live.status,
            delivery: live.status?.delivery ?? live.delivery,
            behindEdge: live.behindEdgeSeconds,
            paused: live.pausedAt
        )
        return HStack(spacing: 12) {
            ForEach(chips.filter { [.live, .behind].contains($0.kind) }) {
                liveSurfaceChip($0)
            }
            Spacer()
            ForEach(chips.filter { ![.live, .behind].contains($0.kind) }) {
                liveSurfaceChip($0)
            }
        }
        .padding(.horizontal, 80)
        .padding(.top, 48)
    }

    private func liveSurfaceChip(_ chip: LiveSurfaceChip) -> some View {
        HStack(spacing: 8) {
            if chip.kind == .live {
                Circle()
                    .fill(live.paused ? .white.opacity(0.36) : Palette.accent)
                    .frame(width: 10, height: 10)
                    .shadow(
                        color: Palette.accent.opacity(live.paused ? 0 : 0.65),
                        radius: 7
                    )
            }
            Text(chip.text).font(LiveTvType.surfaceMono)
        }
        .foregroundStyle(chip.kind == .live && !live.paused ? Palette.accent : .white.opacity(0.72))
        .padding(.horizontal, 16)
        .frame(height: 42)
        .background(
            Palette.playerChrome.opacity(0.62),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
        )
    }

    @ViewBuilder
    private var liveWaitingTile: some View {
        if live.waiting && !live.paused {
            VStack(spacing: 20) {
                ProgressView().controlSize(.large)
                Text("Catching up to live")
                    .font(.system(size: 28, weight: .semibold))
                if let behind = live.behindEdgeSeconds {
                    Text(String(format: "%.1f s behind the edge", behind))
                        .font(LiveTvType.surfaceMono)
                        .foregroundStyle(.white.opacity(0.6))
                }
            }
            .foregroundStyle(.white)
            .padding(.horizontal, 44)
            .padding(.vertical, 34)
            .background(
                .ultraThinMaterial,
                in: RoundedRectangle(cornerRadius: 20, style: .continuous)
            )
        }
    }

    @ViewBuilder
    private var livePausedGlyph: some View {
        if live.paused {
            Circle()
                .fill(Palette.playerChrome.opacity(0.72))
                .frame(width: 132, height: 132)
                .overlay {
                    Image(systemName: "pause.fill")
                        .font(.system(size: 64, weight: .semibold))
                        .foregroundStyle(.white)
                }
        }
    }

    /// What is on, over the picture: the LIVE mark with number and callsign,
    /// the programme title, the channel's source formats (quality stays
    /// visible at playback), and recording context. The station's logo sits
    /// beside the callsign where the guide has artwork for it.
    private func liveIdentityRow(
        channel: LiveTvChannel?,
        airing: LiveTvAiring
    ) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Circle()
                    .fill(live.paused ? .white.opacity(0.36) : Palette.accent)
                    .frame(width: 12, height: 12)
                Text("LIVE")
                    .font(.system(size: 26, weight: .bold))
                    .foregroundStyle(live.paused ? .white.opacity(0.6) : Palette.accent)
                if let channel {
                    Text("\(channel.guideNumber) \(channel.guideName)")
                        .font(.system(size: 26, weight: .medium))
                        .foregroundStyle(.white.opacity(0.78))
                        .lineLimit(1)
                    if live.stationLogo(channel) != nil {
                        LiveTvStationChip(
                            name: channel.guideName,
                            logo: live.stationLogo(channel),
                            width: LiveTvStationChipMetrics.pictureBadge.width,
                            height: LiveTvStationChipMetrics.pictureBadge.height,
                            background: .clear,
                            foreground: .white,
                            padding: 2
                        )
                    }
                }
            }
            Text(airing.now?.title ?? live.title ?? "Live television")
                .font(.system(size: 56, weight: .bold))
                .lineLimit(1)
            if let channel { LiveTvFormatBadges(channel: channel, large: true) }
            if let channel,
               let context = recordingContext(channel: channel, programme: airing.now) {
                Label(context, systemImage: "record.circle.fill")
                    .font(.system(size: 26, weight: .medium))
                    .foregroundStyle(Palette.accent)
            }
            let detail = [
                airing.now?.episode,
                airing.now?.episodeTitle,
                airing.now?.synopsis,
            ].compactMap { $0 }.joined(separator: " · ")
            if !detail.isEmpty {
                Text(detail)
                    .font(.system(size: 22, weight: .medium))
                    .foregroundStyle(.white.opacity(0.6))
                    .lineLimit(1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// Start · a white progress bar · end, then what is next in quiet text.
    @ViewBuilder
    private func liveProgressRow(_ airing: LiveTvAiring) -> some View {
        if airing.now != nil {
            let values = Self.liveProgressText(airing: airing, now: now)
            HStack(spacing: 22) {
                Text(values[0])
                GeometryReader { geometry in
                    ZStack(alignment: .leading) {
                        Capsule().fill(.white.opacity(0.24))
                        Capsule()
                            .fill(.white)
                            .frame(width: geometry.size.width * min(max(airing.progress ?? 0, 0), 1))
                    }
                }
                .frame(width: 620, height: 6)
                Text(values[1])
                Text(values[2])
                    .foregroundStyle(.white.opacity(0.6))
                if let next = airing.next {
                    Text("Next · \(next.title)")
                        .foregroundStyle(.white.opacity(0.6))
                        .lineLimit(1)
                }
            }
            .font(.system(size: 26, weight: .medium))
        }
    }

    private func liveBottomBand(
        channel: LiveTvChannel?,
        airing: LiveTvAiring,
        focus: FocusState<FocusTarget?>.Binding
    ) -> some View {
        VStack(alignment: .leading, spacing: 28) {
            VStack(alignment: .leading, spacing: 18) {
                liveIdentityRow(channel: channel, airing: airing)
                liveProgressRow(airing)
            }
            if let message = live.surfaceMessage {
                Text(message)
                    .font(.system(size: 22, weight: .medium))
                    .foregroundStyle(.white.opacity(0.6))
                    .lineLimit(2)
            }
            if dvr.indicatorLabel != nil {
                Button {
                    coverSheetOpener = .pillActivity
                    showingDvrActivity = true
                } label: {
                    Label("Recording activity", systemImage: "record.circle")
                }
                .accessibilityIdentifier("live-player-recording-activity")
                .buttonStyle(LiveSurfacePillStyle())
                .focusEffectDisabled()
                .focused(focus, equals: .pillActivity)
                .modifier(coverControlInput(from: .pillActivity, focus: focus))
            }
            liveSurfaceButtons(focus: focus)
        }
        .padding(.horizontal, 80)
        .padding(.bottom, 64)
        .foregroundStyle(.white)
    }

    private func coverControlInput(from source: FocusTarget,
                                   focus: FocusState<FocusTarget?>.Binding) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .controls, state: { liveInputState }) { outcome, input in
            guard outcome == .focusControl else { return applyLiveOutcome(outcome) }
            // Route from the button receiving the press. Native focus may
            // already name its neighbour when the move callback is delivered.
            let row: [FocusTarget] = [.pillPlay, .pillGuide, .pillChannels, .pillInfo, .pillMore]
            var target = source
            switch input {
            case .left:
                if let index = row.firstIndex(of: source), index > 0 { target = row[index - 1] }
            case .right:
                if let index = row.firstIndex(of: source), index + 1 < row.count { target = row[index + 1] }
            case .up:
                if !encoreLayout, dvr.indicatorLabel != nil { target = .pillActivity }
            case .down:
                if source == .pillActivity { target = .pillPlay }
            default: return false
            }
            overlayGeneration &+= 1
            focus.wrappedValue = target
            return true
        }
    }

    private func liveSurfaceButtons(focus: FocusState<FocusTarget?>.Binding) -> some View {
        HStack(spacing: encoreLayout ? 20 : 16) {
            Button { live.togglePause() } label: {
                Label(
                    live.paused || live.systemPaused ? "Play live" : "Pause",
                    systemImage: live.paused || live.systemPaused ? "play.fill" : "pause.fill"
                )
            }
            .focused(focus, equals: .pillPlay)
            .accessibilityIdentifier("live-player-play")
            .modifier(coverControlInput(from: .pillPlay, focus: focus))
            .remoteControl("live:play", label: live.paused ? "Play live" : "Pause", managesFocus: false) { live.togglePause() }
            Button { openTemporaryGuide() } label: {
                Label("Guide", systemImage: "rectangle.grid.3x2")
            }
            .focused(focus, equals: .pillGuide)
            .accessibilityIdentifier("live-player-guide")
            .modifier(coverControlInput(from: .pillGuide, focus: focus))
            .remoteControl("live:guide", label: "Guide", managesFocus: false) { openTemporaryGuide() }
            // Focus on the list is requested when the cover has gone
            // (`restoreBrowseFocusAfterCover`), not here while it is still up.
            Button { showView(.list); fullscreen = false } label: {
                Label("Channels", systemImage: "list.bullet")
            }
            .focused(focus, equals: .pillChannels)
            .accessibilityIdentifier("live-player-channels")
            .modifier(coverControlInput(from: .pillChannels, focus: focus))
            .remoteControl("live:channels", label: "Channels", managesFocus: false) { showView(.list); fullscreen = false }
            Button { coverSheetOpener = .pillInfo; showStreamInfo() } label: {
                Label("Info", systemImage: "info.circle")
            }
            .focused(focus, equals: .pillInfo)
            .accessibilityIdentifier("live-player-info")
            .modifier(coverControlInput(from: .pillInfo, focus: focus))
            Button {
                if encoreLayout { openLiveRemoteMenu("more", opener: "live:more") }
                else { coverSheetOpener = .pillMore; showingMore = true }
            } label: {
                Label("More", systemImage: "ellipsis")
            }
            .focused(focus, equals: .pillMore)
            .accessibilityIdentifier("live-player-more")
            .modifier(coverControlInput(from: .pillMore, focus: focus))
            if !encoreLayout {
                Spacer()
                Text("Back hides · Play/Pause \(live.paused ? "resumes" : "pauses")")
                    .font(.system(size: 22, weight: .medium))
                    .foregroundStyle(.white.opacity(0.5))
            }
        }
        .modifier(LiveSurfaceControlStyle(encore: encoreLayout))
        .focusEffectDisabled()
    }

    private func encoreOverlay(channel: LiveTvChannel?, airing: LiveTvAiring) -> some View {
        let behind = live.behindEdgeSeconds.flatMap { $0 >= 10 ? "\(Int($0)) s behind" : nil }
        return ZStack(alignment: .bottom) {
            LinearGradient(colors: [.clear, .black.opacity(0.92)], startPoint: .top, endPoint: .bottom)
                .frame(height: EncoreLiveMetrics.surfaceShade)
                .ignoresSafeArea()
                .allowsHitTesting(false)
            NativePlaybackFocusRegion(preferred: coverControl ?? .pillPlay, requested: coverControl,
                                      changed: { overlayGeneration &+= 1 }) { focus in
                EncoreLiveOverlay(channel: channel, airing: airing,
                                  title: airing.now?.title ?? live.title ?? channel?.guideName ?? "Live TV",
                                  paused: live.paused, behind: behind,
                                  recording: channel.flatMap { recordingContext(channel: $0, programme: airing.now) },
                                  message: live.surfaceMessage) { liveSurfaceButtons(focus: focus) }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        // The panel is modal on the television: focus stays inside it.
        .disabled(showingInfo)
    }
    #endif

    /// Fullscreen is a surface, not a bare element: channel and programme in
    /// the corner, a strip of neighbours along the bottom, and a progress bar —
    /// all auto-hiding after the contract's four seconds while playing.
    private var fullscreenSurface: some View {
        let channel = live.watching
        let airing = channel.map { live.airing($0, now: now) } ?? .none
        let visible = visibleChannels
        return ZStack {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: live.player, pictureInPicture: pictureInPicture,
                          pgsOverlay: nil, allowsPictureInPicture: true,
                          captionClearance: liveInfoCaptionClearance)
                .ignoresSafeArea()
                .playbackInfoRefit(liveInfoRefit)
            #if os(tvOS)
            if !overlayVisible && !temporaryGuide {
                LiveTvRevealSurface(state: { liveInputState }, apply: { outcome, _ in applyLiveOutcome(outcome) })
            }
            #endif
            #if os(tvOS)
            liveWaitingTile
            livePausedGlyph
            if overlayVisible && !temporaryGuide && encoreLayout {
                encoreOverlay(channel: channel, airing: airing)
            } else if overlayVisible && !temporaryGuide {
                ZStack(alignment: .top) {
                    LinearGradient(
                        colors: [.black.opacity(0.76), .clear],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .frame(height: 190)
                    liveTelemetryStrip
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)

                ZStack(alignment: .bottom) {
                    LinearGradient(
                        colors: [.clear, .black.opacity(0.92)],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                    .frame(height: 520)
                    NativePlaybackFocusRegion(preferred: coverControl ?? .pillPlay, requested: coverControl,
                                              changed: { overlayGeneration &+= 1 }) { focus in
                        liveBottomBand(channel: channel, airing: airing, focus: focus)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
                // The panel is modal on the television: focus stays inside it.
                .disabled(showingInfo)
            }
            #else
            if encoreLayout, temporaryGuide {
                encoreGuideTopBar
            } else if overlayVisible && encoreLayout {
                encoreTouchOverlay(channel: channel, airing: airing)
            } else if overlayVisible {
                VStack {
                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(airing.now?.title ?? live.title ?? "Live television")
                                .font(LiveTvType.title)
                            Text(channel?.title ?? "").font(.caption)
                            if let channel {
                                Text(liveTvTechnicalSummary(channel, status: live.status, delivery: live.delivery))
                                    .font(.caption2).opacity(0.78)
                            }
                            if let now = airing.now {
                                Text("\(liveTvTime(now.start))–\(liveTvTime(now.end))"
                                     + (airing.next.map { " · Next: \($0.title)" } ?? ""))
                                    .font(.caption2).opacity(0.85)
                            }
                            if let channel,
                               let context = recordingContext(channel: channel, programme: airing.now) {
                                Button { showingDvrActivity = true } label: {
                                    Label(context, systemImage: "record.circle.fill")
                                }
                                .font(.caption.weight(.semibold))
                            }
                        }
                        Spacer()
                        HStack(spacing: 0) {
                            LiveTvCaptionMenu(captions: live.captions).labelStyle(.iconOnly)
                                .frame(minWidth: 44, minHeight: 44)
                            fullscreenButton(muted ? "Unmute" : "Mute",
                                             symbol: muted ? "speaker.slash" : "speaker.wave.2") {
                                muted.toggle(); live.player.isMuted = muted
                            }
                            if pictureInPicture.isSupported {
                                fullscreenButton("Picture in picture", symbol: "pip") { pictureInPicture.toggle() }
                            }
                            fullscreenButton("Stream information", symbol: "info.circle") {
                                showingInfo = true; overlayGeneration &+= 1
                            }
                            fullscreenButton("Guide", symbol: "rectangle.split.3x3") {
                                temporaryGuide = true; overlayGeneration &+= 1
                            }
                            fullscreenButton("Exit full screen", symbol: "arrow.down.right.and.arrow.up.left") {
                                temporaryGuide = false; fullscreen = false
                            }
                        }
                    }
                    Spacer()
                    VStack(alignment: .leading, spacing: 8) {
                        ProgressView(value: airing.progress ?? 0).tint(.white)
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(visible) { entry in
                                    // Through the coalescer, not straight to
                                    // `watch`: running along the strip must be
                                    // one tuner start, not one per card.
                                    Button { live.requestChannel(entry) } label: {
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(entry.title).font(.caption.weight(.semibold))
                                            Text(live.airing(entry, now: now).now?.title ?? "—")
                                                .font(.caption2).opacity(0.8).lineLimit(1)
                                        }
                                        .frame(width: 150, alignment: .leading)
                                        .padding(8)
                                        .background(entry.id == channel?.id ? .white.opacity(0.18) : .black.opacity(0.5))
                                        .clipShape(RoundedRectangle(cornerRadius: 6))
                                    }
                                    .buttonStyle(.plain)
                                    .disabled(!entry.watchable)
                                }
                            }
                        }
                    }
                }
                .padding()
                .foregroundStyle(.white)
            }
            #endif
            #if os(tvOS)
            if temporaryGuide {
                // A lower third, not a page: three rows of the grid the viewer
                // knows, on a scrim, with the picture still running above and
                // showing through it.
                GeometryReader { geometry in
                    VStack {
                        Spacer()
                        VStack(alignment: .leading, spacing: 10) {
                            HStack(spacing: 12) {
                                Text(overPictureHeadline).font(LiveTvType.primary).lineLimit(1)
                                Spacer(minLength: 8)
                                // Focus returns to the Guide pill through
                                // `onChange(of: temporaryGuide)`, deferred past
                                // the update that re-inserts the pills.
                                LiveTvGuideCloseButton(
                                    focusRequested: coverControl == .guideClose,
                                    focusChanged: { active in
                                        if active { coverControl = .guideClose }
                                        else if coverControl == .guideClose { coverControl = nil }
                                    },
                                    close: closeTemporaryGuide
                                )
                            }
                            tvBrowseContent(
                                contentWidth: max(640, Double(geometry.size.width) - (encoreLayout ? 0 : 40)),
                                rows: LiveTvView.miniGuideRows
                            )
                        }
                        // The guide's scroll/focus subtree must own Back.
                        // Otherwise the cover's native dismissal can win
                        // before its outer playback adapter receives it.
                        .liveTvRemoteAdapter(
                            .root,
                            state: { .temporaryGuide },
                            apply: { outcome, _ in applyLiveOutcome(outcome) }
                        )
                        .padding(.vertical, 20)
                        .padding(.horizontal, encoreLayout ? 0 : 20)
                        .frame(height: encoreLayout ? EncoreLiveMetrics.guideOverPictureHeight(rows: LiveTvView.miniGuideRows)
                               : LiveTvView.miniGuideHeight)
                        .background(Palette.bg.opacity(0.86))
                    }
                }
                .transition(.move(edge: .bottom))
            }
            #else
            if temporaryGuide {
                GeometryReader { geometry in
                    VStack {
                        Spacer(minLength: 0)
                        if encoreLayout {
                            encoreGuideOverPicture.frame(height: max(220, geometry.size.height * 0.5))
                        } else {
                            // A lower third: the picture keeps most of the screen.
                            touchGuidePanel {
                                temporaryGuide = false
                                overlayGeneration &+= 1
                            }
                            .frame(height: max(220, geometry.size.height * 0.42))
                            .clipShape(RoundedRectangle(cornerRadius: 16))
                        }
                    }.padding(12)
                }
                .transition(.move(edge: .bottom))
            }
            #endif
            if showingInfo && fullscreen {
                streamInfoOverlay
                    #if os(tvOS)
                    // The panel's subtree owns Back, so it closes the panel
                    // (`stream_info × back → close_panel`) and never reaches
                    // the cover's own dismissal.
                    .liveTvRemoteAdapter(.root, state: { .streamInfo },
                                         apply: { outcome, _ in applyLiveOutcome(outcome) })
                    #endif
            }
        }
        .contentShape(Rectangle())
        .reportsPlayerFrame { liveFrame = $0 }
        #if os(tvOS)
        .liveTvRemoteAdapter(
            .root,
            state: { liveInputState },
            apply: { outcome, _ in applyLiveOutcome(outcome) }
        )
        #else
        .onTapGesture {
            // The touch surface's whole contract: a tap toggles the chrome.
            guard !temporaryGuide else { return }
            overlayVisible.toggle()
            overlayGeneration &+= 1
        }
        .simultaneousGesture(leavesFullScreen)
        .accessibilityAction(.escape) { if encoreLayout { leaveFullScreen() } else { fullscreen = false } }
        .animation(encoreLayout ? .easeOut(duration: 0.25) : nil, value: temporaryGuide)
        #endif
        .task(id: overlayGeneration) {
            if await PlaybackControlAutoHide.afterDelay(while: {
                overlayVisible && !temporaryGuide && !showingInfo && !showingMore
                    && !showingLayout && !showingDvrActivity && detail == nil
                    && (remoteMenu == nil || !encoreLayout) && live.playing && !live.paused && !keepsControlsForVoiceOver
            }) { overlayVisible = false }
        }
        #if os(tvOS)
        .onAppear { coverControl = overlayVisible ? .pillPlay : .reveal }
        .onChange(of: overlayVisible) { _, visible in
            if visible {
                // Deferred like the hide direction below, and for the same
                // reason: the buttons are inserted by this very update, and
                // tvOS drops a `@FocusState` aimed at a view that does not
                // exist yet. Undeferred, the assignment was dropped, focus
                // stayed on the reveal layer, and because it had not changed
                // the bounce in `onChange(of: coverControl)` never ran.
                coverControl = nil
                Task { @MainActor in
                    await Task.yield()
                    guard fullscreen, overlayVisible else { return }
                    coverControl = .pillPlay
                }
            } else {
                coverControl = nil
                Task { @MainActor in
                    await Task.yield()
                    guard fullscreen, !overlayVisible, !temporaryGuide,
                          !showingInfo, !showingMore, !showingLayout, detail == nil
                    else { return }
                    coverControl = .reveal
                }
            }
        }
        .onChange(of: coverControl) { _, target in
            if overlayVisible { overlayGeneration &+= 1 }
            if overlayVisible, target == .reveal { coverControl = .pillPlay }
        }
        .onChange(of: temporaryGuide) { _, up in
            overlayGeneration &+= 1
            // Closing the guide returns to the pill that opened it. The pills
            // are re-inserted by this same update, so the write is deferred
            // like every other write aimed at a view that is being inserted.
            guard !up, fullscreen else { return }
            coverControl = nil
            Task { @MainActor in
                await Task.yield()
                guard fullscreen, !temporaryGuide else { return }
                coverControl = overlayVisible ? .pillGuide : .reveal
            }
        }
        #endif
        // Focus after a cover sheet closes is the sheet's `onDismiss`, above.
        .onChange(of: showingInfo) { _, open in
            overlayGeneration &+= 1
            if open {
                liveInfoNavigation = PlaybackInfoNavigation()
            } else if fullscreen {
                // The panel is drawn over the cover, not presented, so focus
                // goes back to the Info pill here once it has gone.
                returnFocusToCoverSheetOpener()
            }
        }
        .onChange(of: showingMore) { _, _ in overlayGeneration &+= 1 }
        .onChange(of: remoteMenu) { _, _ in if encoreLayout { overlayGeneration &+= 1 } }
        .onChange(of: showingLayout) { _, _ in overlayGeneration &+= 1 }
        .onChange(of: showingDvrActivity) { _, _ in overlayGeneration &+= 1 }
        .onChange(of: live.paused) { _, _ in overlayGeneration &+= 1 }
        // Only a session that has actually finished closes the surface, and
        // it can finish on either edge. `watch()` detaches before it awaits
        // the new lease, so `playing` goes false mid-tune while `busy` is
        // true — closing on `playing` alone dismissed the cover, ran
        // `onDismiss` and released the tuner being granted. A stop ends with
        // `playing` falling while `busy` stays false; a tune that fails ends
        // with `busy` falling while `playing` is already false. Observing only
        // one of the two leaves the other stranded on a black cover.
        .onChange(of: live.playing) { _, _ in closeSurfaceIfSessionFinished() }
        .onChange(of: live.busy) { _, _ in closeSurfaceIfSessionFinished() }
        // Outside the remote adapter on purpose: a press that lands on one of
        // the reminder's buttons is the button's, and the routing table never
        // sees it. Back and Menu still leave the cover through the platform.
        .overlay(alignment: .bottomLeading) { reminderOverlay }
    }

    private func closeSurfaceIfSessionFinished() {
        guard !live.playing && !live.busy else { return }
        fullscreen = false
        temporaryGuide = false
    }

    /// A sheet over the cover has closed: focus goes back to the pill that
    /// opened it (Pause/Play if nothing recorded one), deferred past the
    /// dismissal for the same reason every other cover write is. Called from
    /// the sheets' `onDismiss`, which is shared code; touch has no focus to
    /// return, so it is a no-op there.
    private func returnFocusToCoverSheetOpener() {
        #if os(tvOS)
        // More → Layout: More's dismissal arrives with Layout already open.
        // The opener is Layout's to restore, so it is kept.
        guard fullscreen, overlayVisible, !temporaryGuide,
              !showingInfo, !showingMore, !showingLayout, !showingDvrActivity, detail == nil
        else { return }
        let requestedOpener = coverSheetOpener ?? .pillPlay
        coverSheetOpener = nil
        coverControl = nil
        Task { @MainActor in
            await Task.yield()
            guard fullscreen, overlayVisible, !temporaryGuide,
                  !showingInfo, !showingMore, !showingLayout, !showingDvrActivity, detail == nil
            else { return }
            coverControl = requestedOpener == .pillActivity && dvr.indicatorLabel == nil
                ? .pillPlay : requestedOpener
        }
        #endif
    }

    /// A programme sheet opened from a grid cell hands focus back to that
    /// cell once the sheet has gone — the cell the sheet was about, which the
    /// page remembered as it was focused. Left to the engine, the dismissal
    /// put focus at the top of the page.
    private func returnGuideFocusAfterProgrammeSheet() {
        #if os(iOS)
        if let wanted = watchAfterProgrammeSheet {
            watchAfterProgrammeSheet = nil
            if let channel = live.channels.first(where: { $0.id == wanted }) { watchEncoreStation(channel) }
        }
        #else
        guard browse == .guide, focusedGuideChannelId != nil else { return }
        guideFocusRequest &+= 1
        guideFocusRequested = true
        browseFocusRequestedAt = Date()
        #endif
    }

    /// Every ten-foot press lands here, already decided by the shared table.
    /// The one ruling this must preserve: a direction on a hidden overlay only
    /// reveals it — it never changes channel behind a picture nobody can see.
    private func applyLiveOutcome(_ outcome: LiveTvInputOutcome) -> Bool {
        switch outcome {
        case .reveal:
            overlayVisible = true
            overlayGeneration &+= 1
            return true
        case .hide:
            overlayVisible = false
            return true
        case .toggleChrome:
            overlayVisible.toggle()
            overlayGeneration &+= 1
            return true
        case .togglePlay:
            live.togglePause()
            return true
        case .returnBrowser:
            // Focus on the page is restored by the cover's `onDismiss`.
            fullscreen = false
            #if os(tvOS)
            closeTemporaryGuide()
            #else
            temporaryGuide = false
            #endif
            return true
        case .closePanel:
            // Each panel's own `onChange` returns focus to its opener once the
            // panel has actually gone; a write here would race the dismissal.
            #if os(tvOS)
            closeTemporaryGuide()
            #else
            temporaryGuide = false
            #endif
            showingInfo = false
            showingMore = false
            showingLayout = false
            detail = nil
            return true
        case .exit:
            Task { await live.stop(); onLeave() }
            return true
        case .activate, .delegate, .focusControl, .focusCell, .focusPanel,
             .channelUp, .channelDown, .stripPrev, .stripNext, .tune, .ignore:
            // Not reachable on the ten-foot surface; the table says so and the
            // framework owns delegated focus and button activation exactly once.
            return false
        }
    }

    /// A programme, and what can be done about it. On the phone this is where
    /// a guide cell's actions live, which is why the cell on air opens it too:
    /// otherwise the one programme a viewer most wants to keep would be the
    /// one cell with no way to record it.
    private func programmeDetail(_ programme: LiveTvProgramme) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(programme.title).font(LiveTvType.title)
            HStack(spacing: 10) {
                if let channel = detailChannel {
                    LiveTvStationChip(name: channel.guideName, logo: live.stationLogo(channel),
                                      width: LiveTvStationChipMetrics.detail.width,
                                      height: LiveTvStationChipMetrics.detail.height)
                }
                Text("\(detailChannel?.title ?? "") · \(liveTvTime(programme.start))–\(liveTvTime(programme.end))"
                     + (programme.episode.map { " · \($0)" } ?? ""))
                    .font(.caption).foregroundStyle(Palette.muted)
            }
            if let episodeTitle = programme.episodeTitle {
                Text(episodeTitle).font(LiveTvType.primary)
            }
            if let synopsis = programme.synopsis { Text(synopsis).font(LiveTvType.secondary) }
            if let filters = programme.filters, !filters.isEmpty {
                Text(filters.joined(separator: " · ")).font(.caption2).foregroundStyle(Palette.muted)
            }
            if let channel = detailChannel {
                if let context = recordingContext(channel: channel, programme: programme) {
                    Label(context, systemImage: "record.circle.fill")
                        .font(.caption.weight(.semibold)).foregroundStyle(Palette.accent)
                }
                programmeActions(channel, programme)
            }
            if let message = dvr.message {
                Text(message).font(.caption2).foregroundStyle(Palette.muted).lineLimit(3)
            }
            Spacer()
        }
        .padding()
        .background(Palette.bg)
    }
}

private struct LiveRemoteProgrammeControl: ViewModifier {
    let channel: LiveTvChannel
    let programme: LiveTvProgramme
    let activate: ((LiveTvChannel, LiveTvProgramme) -> Void)?
    func body(content: Content) -> some View {
        content.remoteControl("live:programme:" + channel.id + ":" + String(programme.start), label: programme.title, enabled: activate != nil, managesFocus: LiveTvGridMetrics.remoteControlsManageFocus) {
            activate?(channel, programme)
        }
    }
}

#if os(tvOS)
/// The temporary guide's Close owns focus inside the mounted player cover.
private struct LiveSurfaceControlStyle: ViewModifier {
    let encore: Bool
    @ViewBuilder func body(content: Content) -> some View {
        if encore {
            content.buttonStyle(EncoreLiveActionStyle(height: EncoreLiveMetrics.surfaceActionHeight,
                                                      font: .system(size: MarqueeTVMetrics.body, weight: .semibold)))
        } else {
            content.buttonStyle(LiveSurfacePillStyle())
        }
    }
}

private struct LiveTvGuideCloseButton: View {
    @FocusState private var focused: Bool
    let focusRequested: Bool
    let focusChanged: (Bool) -> Void
    let close: () -> Void

    var body: some View {
        Button("Close", action: close)
            .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
            .focusEffectDisabled()
            .focused($focused)
            .remoteControl("live:guide-close", label: "Close guide", managesFocus: false, activate: close)
            .task(id: focusRequested) { focused = focusRequested }
            .onChange(of: focused) { _, active in focusChanged(active) }
    }
}
#endif

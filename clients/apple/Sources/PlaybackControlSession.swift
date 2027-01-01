import Foundation

/// The playback-control exchange, over HTTP.
///
/// Separate from `PlaybackControlReporter` because the reporter's rules are
/// about ordering and the transport's are about what a server's refusal means.
/// The reporter classifies a failure by `status`, `code` and `retry_after_ms`;
/// producing those and Retry-After faithfully from an HTTP response is this file's whole job,
/// and getting it wrong would make a retryable refusal look terminal.
struct PlaybackControlTransport {
    /// Absolute origin of the server this session belongs to. The bootstrap's
    /// `url` is server-relative and already shape-checked, so joining them
    /// cannot reach another host.
    var origin: String
    var authorize: (inout URLRequest) -> Void
    var session: URLSession

    init(
        origin: String,
        authorize: @escaping (inout URLRequest) -> Void,
        session: URLSession = PlaybackControlTransport.defaultSession
    ) {
        self.origin = origin
        self.authorize = authorize
        self.session = session
    }

    /// The exchange is bounded by the reporter's own deadline, so this session
    /// only needs a ceiling that cannot outlive it by much. `waitsForConnectivity`
    /// is deliberately off: a control exchange that waits for the network to
    /// come back is a stale exchange by the time it lands, and the reporter
    /// would rather send the newest snapshot than an old one.
    static let defaultSession: URLSession = {
        let configuration = URLSessionConfiguration.default
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = 10
        configuration.timeoutIntervalForResource = 10
        return ServerTrust.session(configuration: configuration)
    }()

    func send(_ path: String, _ request: ControlRequest, linkReceipt: String? = nil) async throws -> ControlResponse {
        guard ControlBootstrap.isSessionControlPath(path),
              let url = URL(string: origin.hasSuffix("/")
                  ? String(origin.dropLast()) + path
                  : origin + path)
        else {
            // Not retryable and not a server refusal: the reporter must stop
            // rather than hammer an address it cannot form.
            throw ControlProtocolError(reason: "url")
        }
        var urlRequest = URLRequest(url: url)
        urlRequest.httpMethod = "POST"
        urlRequest.setValue("application/json", forHTTPHeaderField: "Content-Type")
        urlRequest.httpBody = try PlaybackControl.encoder.encode(request)
        authorize(&urlRequest)
        if let linkReceipt, UUID(uuidString: linkReceipt)?.uuidString.lowercased() == linkReceipt {
            urlRequest.setValue(linkReceipt, forHTTPHeaderField: "X-Plurx-Link-Receipt")
        }

        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await ReadAfterHTTP.shared.data(for: urlRequest, using: session)
        } catch {
            // No status at all — the reporter treats that as retryable
            // transport, which is right: the server never saw this exchange.
            throw ControlTransportError(
                status: nil,
                code: nil,
                canceled: (error as? URLError)?.code == .cancelled
            )
        }
        guard let http = response as? HTTPURLResponse else {
            throw ControlTransportError(status: nil, code: nil)
        }
        guard (200..<300).contains(http.statusCode) else {
            throw Self.failure(response: http, body: data)
        }
        do {
            return try PlaybackControl.decoder.decode(ControlResponse.self, from: data)
        } catch {
            // A 200 that is not a control response is not a transport problem
            // to retry; it is something other than this server's control route
            // answering.
            throw ControlProtocolError(reason: "body")
        }
    }

    /// A refusal carries the fields the reporter classifies on. Every one is
    /// optional on the wire, and a body that is missing or unparseable still
    /// yields the status, which is enough to decide retryable from terminal.
    static func failure(response: HTTPURLResponse, body: Data) -> ControlTransportError {
        failure(status: response.statusCode, body: body,
                retryAfterHeader: response.value(forHTTPHeaderField: "Retry-After"))
    }

    static func failure(status: Int, body: Data, retryAfterHeader: String? = nil) -> ControlTransportError {
        let headerDelay = retryAfterHeaderMs(retryAfterHeader)
        var failure = ControlTransportError(status: status, code: nil, retryAfterMs: headerDelay)
        guard let object = try? JSONSerialization.jsonObject(with: body),
              let fields = object as? [String: Any]
        else { return failure }
        failure.code = fields["code"] as? String
        if let generation = fields["generation"] as? String { failure.generation = generation }
        if let epoch = fields["control_epoch"] as? Int { failure.controlEpoch = epoch }
        if let retryAfter = fields["retry_after_ms"] as? Int {
            // Honor both server signals without shortening either valid
            // delay. Keep legacy body-only errors unchanged.
            if let headerDelay {
                if (0...PlaybackControl.maximumExchangeMs).contains(retryAfter) {
                    failure.retryAfterMs = max(headerDelay, retryAfter)
                }
            } else { failure.retryAfterMs = retryAfter }
        }
        if let invalidField = fields["invalid_field"] as? String {
            failure.invalidField = invalidField
        }
        return failure
    }

    // Local control routes advertise delta-seconds. Reject malformed,
    // overflowing and over-budget values; the reporter owns the bounds.
    private static func retryAfterHeaderMs(_ header: String?) -> Int? {
        guard let value = header?.trimmingCharacters(in: .whitespacesAndNewlines),
              !value.isEmpty, value.utf8.allSatisfy({ (48...57).contains($0) }),
              let seconds = Int(value), seconds <= PlaybackControl.maximumExchangeMs / 1_000
        else { return nil }
        return seconds * 1_000
    }
}

/// One player's control reporting, from the bootstrap the server handed back
/// with the session to the last exchange before teardown.
///
/// This is the piece `PlayerController` holds. It exists so the controller
/// deals in "the player changed" rather than in actors, transports, identities
/// and deadlines.
@MainActor
final class PlaybackControlSession {
    private var reporter: PlaybackControlReporter?
    /// Detached reporters still completing their bounded final exchange.
    ///
    /// The player does not wait for them, but an owner of an injected
    /// transport can call `endAndWait()` before invalidating that transport.
    /// Entries remove themselves so ordinary reopen cycles do not retain a
    /// history of completed tasks.
    private var finalizations: [UUID: Task<Void, Never>] = [:]
    private var observe: (() -> PlayerControlObservation?)?
    private var activeGeneration: Int?
    /// How a value the reporter's actor produced reaches `@MainActor`.
    ///
    /// Named for its first caller and now shared by every return-path
    /// callback, because they all need exactly the same thing: a hop that a
    /// test can hold still. Nothing here assumes main-actor isolation — see
    /// `PlaybackControlLatestCapture` for what that assumption cost.
    private let scheduleSubtitleReady: @Sendable (
        @escaping @MainActor @Sendable () -> Void
    ) -> Void

    init(
        scheduleSubtitleReady: @escaping @Sendable (
            @escaping @MainActor @Sendable () -> Void
        ) -> Void = { callback in Task { @MainActor in callback() } }
    ) {
        self.scheduleSubtitleReady = scheduleSubtitleReady
    }

    /// What the reporter reads. See `PlaybackControlLatestCapture`: the
    /// player pushes here, the reporter never pulls from the player.
    private let latest = PlaybackControlLatestCapture()
    private var captureRevision = 0

    /// What the reporter writes. The mirror of `latest`, and it exists for the
    /// same reason: the reporter is an actor and the player is `@MainActor`,
    /// so the two never call each other. A lock-guarded slot is the whole
    /// bridge.
    ///
    /// `MainActor.assumeIsolated` inside a closure an actor pulls
    /// synchronously is an assertion, not a bridge, and it killed every play
    /// on build 90. Nothing here hops.
    private let verdicts = PlaybackControlLatestVerdict()

    /// Every exchange's action, counted. The ask reads the count, waits for it
    /// to move, and takes whatever the exchange that moved it carried.
    private let answers = PlaybackControlAnswers()

    /// A viewer action can supersede a prepared ask without a server reply.
    /// Wake its stream waiter so it checks ownership immediately.
    func viewerActionChanged() { answers.signal() }

    /// The last terminal verdict this session was given, if any.
    ///
    /// It deliberately outlives the reporter. A terminal verdict stops
    /// reporting — correctly, since the reporter owns no recovery — so a
    /// verdict that died with it would be discarded exactly when it mattered:
    /// at the failure it explains, minutes later.
    var terminalVerdict: ControlAction? { verdicts.load() }

    /// One identity per player instance, not per session: a reopen is the same
    /// viewer on the same device continuing, and the server reads a new
    /// `client_instance_id` as a different client.
    private let clientInstanceId = UUID().uuidString.lowercased()

    var isReporting: Bool { reporter != nil }

    /// A reporter that exists *and* will exchange again.
    ///
    /// `askForAction` returns immediately on a stopped reporter without
    /// publishing anything, which is right for the ask and wrong for a caller
    /// that was relying on it to report the viewer's intent. A caller that
    /// checks this first knows whether the ask is a substitute for
    /// `reportIntent` or merely a wait that will never publish.
    var isActivelyReporting: Bool {
        get async {
            guard let reporter else { return false }
            return await !reporter.stopped
        }
    }

    /// Where this playback sits in the control ordering, for a create that
    /// wants to be ordered against the settled destination.
    ///
    /// The reporter's own counter rather than the accepted sequence: a create
    /// can reach the server before the snapshot that justifies it, and a
    /// client that reports a *higher* sequence can only look less superseded,
    /// which is the safe direction. `nil` before the first exchange.
    var controlSequence: UInt64? {
        get async {
            guard let reporter else { return nil }
            let sequence = await reporter.sequence
            return sequence > 0 ? UInt64(sequence) : nil
        }
    }

    /// Begin reporting for a session the server said is controllable. A
    /// bootstrap the client cannot address leaves this silent, which is the
    /// passive behaviour rather than a playback failure.
    func begin(
        bootstrap: ControlBootstrap,
        transport: PlaybackControlTransport,
        observe: @escaping () -> PlayerControlObservation?,
        linkReceipt: @escaping @MainActor @Sendable () -> String? = { nil },
        onSubtitleReady: @escaping @MainActor @Sendable () -> Void = {},
        onSubtitleUnavailable: @escaping @MainActor @Sendable () -> Void = {},
        onProcessingGeneration: @escaping @MainActor @Sendable (String?, EffectiveProcessingReport?, ProcessingSkip?, EnhancementStatus?) -> Void = { _, _, _, _ in },

        // The prepared-handoff return path. A `prepare` reaches the player
        // already proven whole — the reporter refuses a malformed one as a
        // protocol violation before this is called — so the player never has
        // to ask whether a field is present. Every response carrying one
        // arrives here, replays included, with the sleep-inclusive instant its
        // request was sent at: that is the origin of the offer's deadline, and
        // a replay's smaller `expires_in_ms` is how that deadline shortens.
        onPreparedReplacement: @escaping @MainActor @Sendable (PreparedReplacementAction, ContinuousClock.Instant)
            -> Void = { _, _ in },
        // An exchange carrying this settlement came back. Until it does, the
        // player keeps the same acknowledgement on every snapshot, which is
        // what makes a commit impossible to lose to coalescing.
        onAcknowledgementDelivered: @escaping @MainActor @Sendable (ActionAcknowledgement)
            -> Void = { _ in },
        // The surface contract's row 18. A control exchange that came back
        // with nothing — a transport loss, a refusal, a `404 session_gone` on
        // a successor's first exchange — says nothing about the picture the
        // viewer is watching, and the reporter already owns whether to retry.
        // The player is told so it can leave a trace, and for no other reason.
        onEffectiveSelection: @escaping @MainActor @Sendable (EffectiveSelection) -> Void = { _ in },
        onExchangeFailure: @escaping @MainActor @Sendable (String) -> Void = { _ in }
    ) {
        end()
        // A generation, not a reset. A verdict outlives the session it was
        // given in, because the failure it explains usually arrives after a
        // reopen; `clearVerdict()` is how a new title starts clean.
        let generation = verdicts.beginGeneration()
        let owner = PlaybackControlCaptureOwner(
            lifecycleId: clientInstanceId, attachmentGeneration: generation
        )
        activeGeneration = generation
        answers.begin(generation: generation)
        let lease = TimeInterval(bootstrap.leaseTimeoutMs) / 1_000
        let subtitleReadiness = SubtitleReadinessRetryState()
        let subtitleUnavailable = SubtitleUnavailableNoticeState()
        self.observe = observe
        // The reporter takes its first snapshot the moment it starts, so the
        // first one has to be there before it does.
        publish()
        reporter = PlaybackControlReporter(
            bootstrap: bootstrap,
            clientInstanceId: clientInstanceId,
            owner: owner,
            capture: { [latest] in
                guard let value = latest.load(), value.owner == owner else { return nil }
                return value
            },
            send: { path, request in
                let receipt = await linkReceipt()
                return try await transport.send(path, request, linkReceipt: receipt)
            },
            sleep: { milliseconds, _ in
                try await Task.sleep(nanoseconds: UInt64(max(0, milliseconds)) * 1_000_000)
            },
            now: { Int(Date().timeIntervalSince1970 * 1_000) },
            // The return path. Until now this defaulted to a no-op, so the
            // server could send a verdict the player would never see.
            //
            // Only `terminal` is retained, and it is retained rather than
            // acted on: ruling D1 in the M5 handoff. `hold` and
            // `retry_resource` are exchange-level and the reporter already
            // honours them; a player that acted on them here would be
            // deciding, which is M5e.
            onExchange: { [weak self, latest, verdicts, answers, scheduleSubtitleReady] exchange in
                guard exchange.capture.owner == owner,
                      latest.load()?.owner == owner
                else { return }
                // Every exchange advances the counter, including a failed one:
                // an owner that asked must not wait out its whole bound for an
                // exchange that has already come back with nothing.
                answers.record(
                    exchange.response?.action,
                    requestSequence: exchange.request.sequence,
                    generation: generation,
                    ownerChanged: exchange.failure == "transport:409:owner_changed",
                    preparation: exchange.response?.delivery?.preparation,
                    sentAt: exchange.sentAt
                )
                scheduleSubtitleReady { [weak self] in
                    guard self?.activeGeneration == generation,
                          exchange.capture.hasSameIntent(as: latest.load()) else { return }
                    onProcessingGeneration(exchange.response == nil ? nil : exchange.request.generation,
                                           exchange.response?.effectiveProcessing, exchange.response?.processingSkip,
                                           exchange.response?.enhancementStatus)
                }
                if let failure = exchange.failure {
                    scheduleSubtitleReady {
                        guard self?.activeGeneration == generation else { return }
                        onExchangeFailure(failure)
                    }
                }
                if exchange.capture.hasSameIntent(as: latest.load()), subtitleUnavailable.record(
                    exchange.response?.delivery?.subtitleReadiness, commitUnavailable: false,
                    intent: exchange.capture.intentGeneration
                ) {
                    scheduleSubtitleReady { [weak self] in
                        guard self?.activeGeneration == generation,
                              exchange.capture.hasSameIntent(as: latest.load()),
                              subtitleUnavailable.record(exchange.response?.delivery?.subtitleReadiness,
                                                         intent: exchange.capture.intentGeneration)
                        else { return }
                        onSubtitleUnavailable()
                    }
                }
                if exchange.capture.hasSameIntent(as: latest.load()), subtitleReadiness.record(
                    exchange.response?.delivery?.subtitleReadiness, commitReady: false,
                    intent: exchange.capture.intentGeneration,
                    revision: exchange.response?.delivery?.subtitleRevision
                ) {
                    scheduleSubtitleReady { [weak self] in
                        // A ready edge can wait for MainActor while a new
                        // session begins or playback ends. Validate when the
                        // callback executes, not when it was enqueued.
                        guard self?.activeGeneration == generation,
                              exchange.capture.hasSameIntent(as: latest.load()),
                              subtitleReadiness.record(exchange.response?.delivery?.subtitleReadiness,
                                                       intent: exchange.capture.intentGeneration,
                                                       revision: exchange.response?.delivery?.subtitleRevision)
                        else { return }
                        onSubtitleReady()
                    }
                }
                if let effective = exchange.response?.effectiveSelection {
                    scheduleSubtitleReady { [weak self] in
                        guard self?.activeGeneration == generation,
                              exchange.capture.hasSameIntent(as: latest.load()) else { return }
                        onEffectiveSelection(effective)
                    }
                }
                if let delivered = exchange.request.acknowledgement,
                   exchange.response != nil {
                    scheduleSubtitleReady { [weak self] in
                        guard self?.activeGeneration == generation else { return }
                        onAcknowledgementDelivered(delivered)
                    }
                }
                if let action = exchange.response?.action,
                   let prepared = PreparedReplacementAction(action) {
                    scheduleSubtitleReady { [weak self] in
                        // The staging may have become irrelevant while this
                        // hop was queued — a reopen, a new title, an end. The
                        // generation check is the same one every other
                        // callback in this closure makes, for the same reason.
                        guard self?.activeGeneration == generation,
                              exchange.capture.hasSameIntent(as: latest.load())
                        else { return }
                        onPreparedReplacement(prepared, exchange.sentAt)
                    }
                }
                guard let action = exchange.response?.action,
                      action.type == "terminal",
                      action.message?.isEmpty == false
                else { return }
                verdicts.store(
                    action,
                    generation: generation,
                    intentGeneration: exchange.intentGeneration,
                    lease: lease
                )
            }
        )
        guard let reporter else {
            latest.store(nil)
            return
        }
        Task { await reporter.start() }
    }

    /// The player changed. Cheap enough to call from a time observer: the
    /// reporter coalesces, so a notification between exchanges costs nothing
    /// but replaces what the next exchange will carry.
    func playerChanged() {
        guard let capture = publish(), let reporter else { return }
        Task { await reporter.notify(capture) }
    }

    /// A recovery owner published evidence and is about to act on it.
    ///
    /// Coalescing is right for a position update and wrong for this. The pump
    /// sleeps for `next_exchange_ms` — up to a minute — and the owner's own
    /// reopen normally ends this reporter before it wakes, so the evidence
    /// would be discarded rather than sent late. The web reporter has always
    /// drained inline at exactly this call site, for exactly this reason.
    ///
    /// Restricted to callers that have evidence rather than a position, so the
    /// ordinary cadence is unchanged.
    func reportEvidence() {
        guard let capture = publish(), let reporter else { return }
        Task { await reporter.notifyUrgently(capture) }
    }

    /// Publish an interactive intent before the media mutation it authorizes.
    /// Snapshot capture happens synchronously on MainActor; awaiting only
    /// queues that immutable value and returns the request-ordering floor.
    func reportIntent() async -> UInt64? {
        guard let capture = publish(), let reporter,
              let floor = await reporter.notifyUrgently(capture)
        else { return nil }
        return UInt64(floor)
    }

    /// Publish what a recovery owner is about to act on, then wait — briefly —
    /// for the verdict that evidence earns.
    ///
    /// `reportEvidence` tells the server. This tells the server and listens.
    /// The difference is the whole milestone: an owner that only reports still
    /// decides for itself, and every one of them decides by guessing toward
    /// retry.
    ///
    /// Returns `nil` when the reporter is gone, the exchange failed, or nothing
    /// arrived in time — and every caller must fall through to its existing
    /// behaviour on it. That fallback is not a hedge: a server that has not yet
    /// decided must not strand a stalled viewer.
    ///
    /// Polled rather than continuation-based on purpose. A continuation resumed
    /// twice traps and one never resumed hangs the caller forever, and this is
    /// resumed from an actor's closure on one side and a deadline on the other.
    /// A counter and a sleep cannot do either.
    func askForAction(
        bound: TimeInterval,
        cap: TimeInterval,
        publish: () -> Void
    ) async -> ControlAction? {
        guard let reporter else { return nil }
        // A reporter that has stopped will never exchange again — a terminal
        // verdict or a non-retryable failure ends it — and the session keeps
        // holding it. Waiting out the bound for one is pure frozen picture.
        if await reporter.stopped { return nil }
        // The floor is read BEFORE the evidence is published, and the caller
        // hands the publish in for exactly that reason. Publishing first lets
        // the pump reach `nextRequest()` — and increment `sequence` — before
        // this hop lands, which makes the floor one too high and rejects the
        // very exchange that carried this stall's evidence.
        let floor = await reporter.sequence + 1
        let seenAtStart = answers.count()
        let ownerChangesAtStart = answers.ownerChangeCount()
        var seen = seenAtStart
        publish()
        // Monotonic, because this file's own stall policy is monotonic: a
        // wall-clock adjustment mid-ask would lengthen or truncate the bound.
        let startedAt = ProcessInfo.processInfo.systemUptime
        var deadline = startedAt + bound
        let hardDeadline = startedAt + cap
        var extended = false
        // Both conditions, not just the floor. `adoptNewOwner` resets the
        // reporter's sequence on a 409, so a floor read after one can sit
        // BELOW an answer already in the slot from before this ask — and an
        // answer that arrived before the ask cannot be its answer.
        func settled() -> ControlAction? {
            guard answers.count() > seenAtStart,
                  let answer = answers.answer(atOrAfter: floor)
            else { return nil }
            return answer.action
        }
        while ProcessInfo.processInfo.systemUptime < deadline {
            let (changes, listenerId) = answers.changes()
            defer { answers.cancelChanges(listenerId) }
            // The adopted owner has a new sequence space and did not answer
            // this observation. Let it continue independently, but release the
            // current recovery owner instead of extending a frozen wait.
            if answers.ownerChangeCount() > ownerChangesAtStart { return nil }
            if let answer = settled() { return answer }
            let count = answers.count()
            if count > seen {
                seen = count
                // An exchange finished and it was not ours, which means the
                // reporter could not have started ours until now: `drain`
                // returns immediately while one is in flight. One window from
                // this instant, once, or the bound would expire at the moment
                // an answer first became possible.
                if !extended {
                    extended = true
                    deadline = min(ProcessInfo.processInfo.systemUptime + bound, hardDeadline)
                }
            }
            await Self.waitForAnswerChange(changes, until: deadline)
            // A reporter that went away or stopped mid-ask will never exchange
            // again, so waiting out the rest of the bound would add it to a
            // stall for nothing — but read the slot one more time first.
            //
            // A terminal verdict is answered and then stops the reporter in the
            // same instant. Bailing on `stopped` without re-reading discards
            // the one verdict this ask most needed to see, and the client falls
            // through to its own guess for the exact case where the server was
            // certain. The Android mirror's terminal test caught this.
            guard let current = self.reporter else {
                return settled()
            }
            if await current.stopped {
                return settled()
            }
        }
        return settled()
    }

    /// Publish the viewer's new selection, then wait — across exchanges, with
    /// the incumbent still playing — for the `prepare` the server spawns
    /// *after* it has answered the exchange that carried the ask.
    ///
    /// Deliberately beside `askForAction` rather than a wider bound on it.
    /// That one's 1.5 seconds is stall policy: how long a viewer whose picture
    /// is already frozen waits before this client guesses for itself. This
    /// one's twelve is a picture that is still playing waiting for a better
    /// one. One number cannot answer both questions, and the frozen viewer is
    /// the one who would pay for trying.
    ///
    /// Returns the step the caller must take. Every early exit is a `.reopen`,
    /// because a wait that ends without an offer still owes the viewer the
    /// change they asked for — except a supersede, where the command that
    /// ended this wait is itself the change now being made.
    func awaitPreparedOffer(
        tappedAt tappedAtMs: Int,
        isSuperseded: () -> Bool,
        publish: () -> Void
    ) async -> PreparedOfferWait.Step {
        guard let reporter else { return .reopen(reason: "not_reporting") }
        // A stopped reporter will never exchange again, so the whole bound
        // would be spent on a picture nobody is going to improve.
        if await reporter.stopped { return .reopen(reason: "not_reporting") }
        // Read BEFORE the publish, for the reason `askForAction` sets out at
        // length: publishing first lets the pump reach `nextRequest()` — and
        // increment `sequence` — before this hop lands, which puts the floor
        // one above the very exchange that carried this ask.
        let floor = await reporter.sequence + 1
        let ownerChangesAtStart = answers.ownerChangeCount()
        publish()
        var wait = PreparedOfferWait(tappedAtMs: tappedAtMs, floorSequence: floor)
        var lastNudgeMs = tappedAtMs
        while true {
            let (changes, listenerId) = answers.changes()
            defer { answers.cancelChanges(listenerId) }
            // The adopted owner has a new sequence space and did not answer
            // this ask: the same bail-out, for the same reason, as the stall
            // ask makes on a 409.
            if answers.ownerChangeCount() > ownerChangesAtStart {
                return .reopen(reason: "owner_changed")
            }
            // A seek, a second quality change, a dismiss. The viewer owns the
            // position now and their command already carries the new
            // selection, so this ends here rather than at the bound — which is
            // the difference between a seek that lands at once and one that
            // lands twelve seconds later.
            if isSuperseded() { return .reopen(reason: "superseded") }
            let step = wait.observe(answer: answers.newest(), nowMs: Self.monotonicMs())
            var nextNudgeMs = tappedAtMs + PreparedOfferWait.boundMs
            switch step {
            case .offered, .reopen:
                return step
            case .keepWaiting(let nextExchangeMs):
                // Only while the server says it is staging, and never faster
                // than that cadence.
                //
                // `notifyUrgently`, and the distinction is the whole milestone.
                // `notify` leaves the pump asleep in `next_exchange_ms`, which
                // the server sets once at bootstrap and sets to five seconds —
                // so a "1 Hz cadence while staging" built on it is not a
                // cadence at all, and a twelve-second bound buys two or three
                // exchanges against a forty-five-second priming budget. The
                // fleet counters would have gone on reading zero, which is the
                // condition this effort exists to end.
                //
                // This does not redefine `next_exchange_ms`. The cadence stays
                // client-initiated and is floored by the reporter's own
                // `minimumExchangeMs` of 250 ms, well under the once-a-second
                // this asks for, and it lasts only as long as the server keeps
                // saying `staging`.
                let nowMs = Self.monotonicMs()
                if wait.lastSaidStaging, nowMs - lastNudgeMs >= nextExchangeMs {
                    lastNudgeMs = nowMs
                    if let live = self.reporter {
                        let capture = self.publish()
                        _ = await live.notifyUrgently(capture)
                    }
                }
                if wait.lastSaidStaging { nextNudgeMs = lastNudgeMs + nextExchangeMs }
            }
            let offerDeadlineMs = tappedAtMs + PreparedOfferWait.boundMs
            await Self.waitForAnswerChange(
                changes,
                until: Double(min(offerDeadlineMs, nextNudgeMs)) / 1_000
            )
            guard let current = self.reporter else { return .reopen(reason: "not_reporting") }
            if await current.stopped {
                // Read the slot one more time first. A reporter can answer and
                // then stop in the same instant, and the answer it stopped on
                // is the one this wait most needed to see.
                let last = wait.observe(answer: answers.newest(), nowMs: Self.monotonicMs())
                if case .offered = last { return last }
                return .reopen(reason: "not_reporting")
            }
        }
    }

    /// The newest `delivery.preparation` this session has been told about.
    /// Advisory: the developer tab shows it and nothing reads it back.
    var latestPreparation: String? { answers.newest()?.preparation }

    /// Monotonic milliseconds — the clock every bound in this file is measured
    /// on, because a wall-clock adjustment mid-wait would lengthen or truncate
    /// one.
    static func monotonicMs() -> Int {
        Int(ProcessInfo.processInfo.systemUptime * 1_000)
    }

    /// Wake on an exchange or an absolute deadline. A cancelled loser exits
    /// without extending the caller's original clock.
    private static func waitForAnswerChange(
        _ changes: AsyncStream<Void>, until deadline: TimeInterval
    ) async {
        let remaining = max(0, deadline - ProcessInfo.processInfo.systemUptime)
        await withTaskGroup(of: Void.self) { group in
            group.addTask {
                for await _ in changes { break }
            }
            group.addTask {
                try? await Task.sleep(nanoseconds: UInt64(remaining * 1_000_000_000))
            }
            _ = await group.next()
            group.cancelAll()
        }
    }

    /// A new title. The old verdict described a source that is no longer
    /// playing, so keeping it would show a confident sentence about the wrong
    /// film.
    func clearVerdict() {
        verdicts.clearAndAdvanceIntent()
        latest.store(nil)
    }

    func end() {
        // Capture before revoking publication. `PlayerController.stop` has
        // already mapped this player to end and queued any prepared settlement.
        // The reporter owns the two-exchange committed-then-end sequence even
        // after the live source slot is gone.
        let final = publish().map { captured in
            var snapshot = captured.snapshot
            snapshot.demand = .end
            snapshot.playbackRate = 0
            return PlaybackControlCapture(
                snapshot: snapshot,
                intentGeneration: captured.intentGeneration,
                owner: captured.owner,
                sourceRevision: captured.sourceRevision
            )
        }
        activeGeneration = nil
        // A callback may already have passed the capture-slot guard on the
        // reporter actor. Revoke publication under the verdict slot's lock;
        // preserve any verdict armed before End, but reject later writes.
        let generation = verdicts.beginGeneration()
        answers.begin(generation: generation)
        latest.store(nil)
        observe = nil
        guard let reporter else { return }
        self.reporter = nil
        let id = UUID()
        finalizations[id] = Task { [weak self] in
            await reporter.finishAndWait(final)
            self?.finalizations[id] = nil
        }
    }

    /// End this session and join every reporter detached by this player.
    ///
    /// Normal player teardown uses `end()` and remains non-blocking. This is
    /// the ownership boundary for injected transports whose lifetime is
    /// shorter than the process-wide production session.
    func endAndWait() async {
        end()
        let pending = Array(finalizations.values)
        for task in pending { await task.value }
    }

    /// Read the player once, on the actor that owns it, and publish what the
    /// reporter will read. The mapping runs here rather than in the reporter's
    /// closure for the same reason: everything that touches the player belongs
    /// on the player's actor.
    @discardableResult
    private func publish() -> PlaybackControlCapture? {
        guard let generation = activeGeneration, let observation = observe?() else {
            latest.store(nil)
            return nil
        }
        captureRevision += 1
        let capture = PlaybackControlCapture(
            snapshot: PlaybackControlMapping.snapshot(from: observation),
            intentGeneration: verdicts.intentGeneration(),
            owner: PlaybackControlCaptureOwner(
                lifecycleId: clientInstanceId, attachmentGeneration: generation
            ),
            sourceRevision: captureRevision
        )
        latest.store(capture)
        return capture
    }
}


/// One slot per exchange outcome, counted so an ask can tell "the answer I was
/// waiting for" from "an answer that was already there".
///
/// The generation is checked on write for the same reason the verdict slot
/// checks it: `end()` stops the old reporter in an unstructured task, so an old
/// exchange can land after the next session has begun.
/// One exchange's answer, as both the stall ask and the prepared-offer wait
/// read it.
///
/// Lifted out of `PlaybackControlAnswers` rather than nested in it so that
/// `PreparedOfferWait` — which is deliberately in the AVFoundation-free file —
/// can be handed one in a unit test without a reporter, a transport or a
/// player anywhere in sight.
struct PlaybackControlAnswer: Equatable {
    /// The sequence of the REQUEST this answered, not a count of answers.
    var requestSequence: Int
    var action: ControlAction?
    /// `delivery.preparation` off the same response: `staging`, `offered`,
    /// `none`, or nil on a server or relay that does not send it.
    var preparation: String?
    /// The sleep-inclusive instant that request was sent. An offer's time left
    /// is counted from it, so it travels with the answer: a waiter can be woken
    /// before the reporter's own `onPreparedReplacement` callback runs.
    var sentAt: ContinuousClock.Instant? = nil
}

private final class PlaybackControlAnswers: @unchecked Sendable {
    typealias Answer = PlaybackControlAnswer

    private let lock = NSLock()
    private var latest: Answer?
    private var answered = 0
    private var ownerChanges = 0
    private var generation = 0
    private var listeners: [UUID: AsyncStream<Void>.Continuation] = [:]

    func changes() -> (AsyncStream<Void>, UUID) {
        let id = UUID()
        let stream = AsyncStream<Void>(bufferingPolicy: .bufferingNewest(1)) { continuation in
            lock.lock()
            listeners[id] = continuation
            lock.unlock()
            continuation.onTermination = { [weak self] _ in self?.removeListener(id) }
        }
        return (stream, id)
    }

    func cancelChanges(_ id: UUID) {
        lock.lock()
        let listener = listeners.removeValue(forKey: id)
        lock.unlock()
        listener?.finish()
    }

    private func removeListener(_ id: UUID) {
        lock.lock()
        listeners.removeValue(forKey: id)
        lock.unlock()
    }

    func signal() {
        lock.lock()
        let active = Array(listeners.values)
        lock.unlock()
        for listener in active { listener.yield(()) }
    }

    /// Adopt the verdict slot's generation rather than keeping a second one.
    /// Two counters that must agree are a bug waiting for a reason.
    func begin(generation: Int) {
        lock.lock()
        self.generation = generation
        latest = nil
        answered = 0
        ownerChanges = 0
        let active = Array(listeners.values)
        lock.unlock()
        for listener in active { listener.yield(()) }
    }

    func record(
        _ action: ControlAction?,
        requestSequence: Int,
        generation: Int,
        ownerChanged: Bool = false,
        preparation: String? = nil,
        sentAt: ContinuousClock.Instant? = nil
    ) {
        lock.lock()
        guard generation == self.generation else {
            lock.unlock()
            return
        }
        answered += 1
        if ownerChanged { ownerChanges += 1 }
        latest = Answer(
            requestSequence: requestSequence, action: action, preparation: preparation,
            sentAt: sentAt
        )
        let active = Array(listeners.values)
        lock.unlock()
        for listener in active { listener.yield(()) }
    }

    /// How many exchanges have come back at all, ours or not.
    func count() -> Int {
        lock.lock()
        defer { lock.unlock() }
        return answered
    }

    func ownerChangeCount() -> Int {
        lock.lock()
        defer { lock.unlock() }
        return ownerChanges
    }

    /// The newest answer, floor or no floor. `PreparedOfferWait` applies its
    /// own floor and needs to see an answer from below it to know one arrived
    /// at all.
    func newest() -> Answer? {
        lock.lock()
        defer { lock.unlock() }
        return latest
    }

    func answer(atOrAfter sequence: Int) -> Answer? {
        lock.lock()
        defer { lock.unlock() }
        guard let latest, latest.requestSequence >= sequence else { return nil }
        return latest
    }
}

/// The reporter's half of the bridge: one verdict, written from an actor and
/// read from `@MainActor`, with a lock rather than an isolation assertion.
///
/// The token is not decoration. `end()` stops the old reporter with an
/// unstructured `Task`, so a reopen can begin the next session before that
/// stop lands, and an old in-flight exchange completing in that window would
/// carry a previous generation's verdict into the new one.
private final class PlaybackControlLatestVerdict: @unchecked Sendable {
    private let lock = NSLock()
    private var value: ControlAction?
    private var armedAt: TimeInterval = 0
    private var lease: TimeInterval = 0
    private var generation = 0
    private var viewerIntentGeneration = 0

    /// Claim the next generation. Deliberately does not clear the verdict: a
    /// reopen is the same viewer on the same title, and the failure a verdict
    /// explains usually arrives on the far side of one.
    func beginGeneration() -> Int {
        lock.lock()
        defer { lock.unlock() }
        generation += 1
        return generation
    }

    func store(
        _ action: ControlAction,
        generation: Int,
        intentGeneration: Int,
        lease: TimeInterval
    ) {
        lock.lock()
        defer { lock.unlock() }
        guard generation == self.generation,
              intentGeneration == viewerIntentGeneration
        else { return }
        value = action
        armedAt = ProcessInfo.processInfo.systemUptime
        self.lease = lease
    }

    func clearAndAdvanceIntent() {
        lock.lock()
        defer { lock.unlock() }
        viewerIntentGeneration += 1
        value = nil
    }

    func intentGeneration() -> Int {
        lock.lock()
        defer { lock.unlock() }
        return viewerIntentGeneration
    }

    /// A verdict outlives its reporter and its session, but not the lease the
    /// server gave that session. Past it the session the verdict described is
    /// gone, and a sentence delivered an hour ago would caption an unrelated
    /// failure with total confidence. The bound is the server's own number.
    func load() -> ControlAction? {
        lock.lock()
        defer { lock.unlock() }
        guard value != nil else { return nil }
        if ProcessInfo.processInfo.systemUptime - armedAt > lease {
            value = nil
            return nil
        }
        return value
    }
}

/// The newest snapshot the player has produced, written by the main actor and
/// read by the reporter's.
///
/// `PlaybackControlReporter` is an actor and pulls its snapshot synchronously
/// from inside itself, so the closure it holds runs on the reporter's
/// executor — never the main actor's. A closure cannot *assume* main-actor
/// isolation there: `MainActor.assumeIsolated` traps rather than falling back,
/// and doing it here crashed the app on the first exchange of every session
/// the server considered controllable (build 90). Sending the snapshot the
/// other way removes the assumption instead of checking it.
///
/// The staleness this admits is bounded by how often the player reports that
/// it changed — once a second from the periodic time observer, plus every
/// rate change — against an exchange cadence the server never sets faster.
private final class PlaybackControlLatestCapture: @unchecked Sendable {
    private let lock = NSLock()
    private var value: PlaybackControlCapture?

    func store(_ snapshot: PlaybackControlCapture?) {
        lock.lock()
        defer { lock.unlock() }
        value = snapshot
    }

    func load() -> PlaybackControlCapture? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

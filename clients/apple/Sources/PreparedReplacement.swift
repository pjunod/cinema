import Foundation

/// Pin acquisition to the same film position used to prime this prepared item.
/// Keep unrelated query bytes intact, including credentials and media options.
func preparedAcquisitionURL(_ url: URL, filmPositionMs: Int) -> URL? {
    guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
    let key = "acquisition_start_ms"
    var fields = components.percentEncodedQuery?.components(separatedBy: "&") ?? []
    fields.removeAll { field in
        let encodedKey = field.components(separatedBy: "=")[0]
        return encodedKey.removingPercentEncoding == key
    }
    fields.append("\(key)=\(max(0, filmPositionMs))")
    components.percentEncodedQuery = fields.joined(separator: "&")
    return components.url
}

/// Preserve viewer intent separately from a fixed, bounded acquisition point.
/// The visible incumbent must reach that point naturally before exposure.
struct PreparedAcquisitionAnchors: Equatable {
    let observedIntentFilmMs: Int
    let acquisitionFilmMs: Int

    init(observedIntentFilmMs: Int, allowsAdvance: Bool, actualRunwaySeconds: Double?,
         playbackRate: Double, overlapRemainingMs: Int, durationMs: Int?) {
        let observed = max(0, observedIntentFilmMs)
        self.observedIntentFilmMs = observed
        var acquisition = observed
        if allowsAdvance, playbackRate.isFinite, playbackRate > 0, playbackRate <= 16,
           let runway = actualRunwaySeconds, runway.isFinite,
           runway >= Double(PreparedReplacementBounds.overlapMs
                + PreparedCommitRendezvous.postSwapReserveMs) / 1_000 * max(1, playbackRate),
           let maximumLead = PreparedCommitRendezvous.commitLeadWallMs(overlapRemainingMs: overlapRemainingMs),
           let durationMs, durationMs > PreparedReplacementBounds.switchRunwayMs {
            let lead = min(PreparedReplacementBounds.metadataMs, maximumLead)
            let maximum = Double(observed) + playbackRate * Double(lead)
            let ceiling = durationMs - PreparedReplacementBounds.switchRunwayMs
            let candidate = min(maximum, Double(ceiling)).rounded(.down)
            if lead >= 1_000, candidate.isFinite, candidate >= Double(observed),
               candidate - Double(observed) >= playbackRate * 1_000,
               candidate < Double(Int.max), let value = Int(exactly: candidate) {
                acquisition = value
            }
        }
        acquisitionFilmMs = acquisition
    }
}

/// Resource URLs and NSError descriptions may contain playback credentials.
/// Preserve only the typed framework domain and code for retained failures.
func preparedSuccessorErrorDetail(_ error: NSError?) -> String {
    guard let error else { return "unreported" }
    var cursor: NSError? = error
    var parts: [String] = []
    // A bounded cause chain retains the decoder/HTTP code behind a framework
    // wrapper without serializing resource context or following arbitrary chains.
    for _ in 0..<2 {
        guard let current = cursor else { break }
        let domain: String
        switch current.domain {
        case NSURLErrorDomain, NSOSStatusErrorDomain, "AVFoundationErrorDomain", "CoreMediaErrorDomain":
            domain = current.domain
        default:
            domain = "other"
        }
        parts.append("\(domain):\(current.code)")
        cursor = current.userInfo[NSUnderlyingErrorKey] as? NSError
    }
    return parts.joined(separator: ">")
}

/// One optional manual choice, separate from the standing media recipe.
/// A stale failure cannot restore a recipe over a newer viewer command.
struct ManualQualityRetention: Equatable {
    struct Attempt: Equatable {
        var viewerEpoch: Int
        let incumbent: QualitySelection
        let seekGeneration: Int
        let carryingSeek: Bool
        let incumbentRecipeAttached: Bool
    }
    private(set) var pending: Attempt?
    private(set) var retained: Attempt?

    mutating func begin(_ attempt: Attempt) {
        pending = attempt
        retained = nil
    }

    /// Only the transport owner can advance this fence. A seek or recipe
    /// choice keeps the old attempt stale and cannot inherit its incumbent.
    mutating func transportChanged(from oldEpoch: Int, to newEpoch: Int) {
        if pending?.viewerEpoch == oldEpoch { pending?.viewerEpoch = newEpoch }
        if retained?.viewerEpoch == oldEpoch { retained?.viewerEpoch = newEpoch }
    }

    mutating func retain(viewerEpoch: Int, incumbentHealthy: Bool) -> Attempt? {
        guard let pending, pending.viewerEpoch == viewerEpoch,
              pending.incumbentRecipeAttached, incumbentHealthy else { return nil }
        self.pending = nil
        retained = pending
        return pending
    }

    /// Consume only this viewer's frame-proved handoff. The returned attempt
    /// distinguishes a progress pin made by quality selection from a seek
    /// that the viewer already had in flight and still owns.
    mutating func finishCommitted(viewerEpoch: Int, firstFrameUnixMs: Int) -> Attempt? {
        guard firstFrameUnixMs > 0, let pending, pending.viewerEpoch == viewerEpoch else { return nil }
        self.pending = nil
        retained = nil
        return pending
    }

    mutating func didAttach() { pending = nil }
    mutating func clear() { pending = nil; retained = nil }
}

/// The client half of a prepared quality handoff.
///
/// The server stages a whole second session — an incarnation, a durable row,
/// the actor's one preparation slot — and then waits to be told what happened
/// to it. Everything in this file except `PreparedSuccessorHost` is
/// deliberately free of AVFoundation, because the rules that decide a viewer's
/// picture are the ones that must be provable in a unit test: which
/// acknowledgement is owed, in what order, whether a repeated action is a
/// second preparation, and whether a settlement can be lost.
///
/// `docs/playback-control/M6-CLIENT-REPLACEMENT-CONTRACT.md` is the contract
/// these rules implement; the §C-numbers in the comments point into it.

// MARK: - What the client owes the server

/// The acknowledgements waiting to go out, oldest first.
///
/// A queue rather than a slot for one reason: a new `action_id` arriving while
/// an older preparation is still live owes the older one `aborted` *and* owes
/// the newer one its progress, and exactly one acknowledgement rides each
/// exchange (§C6 — there is no array). A slot would drop one of them, and the
/// one it would drop is the terminal settlement that frees the server's
/// preparation slot for the rest of the session (§C7).
///
/// At most one entry per `action_id`, because progress is monotonic and the
/// server accepts a repeat of any state: a newer state for a staging already
/// queued replaces it rather than queueing behind it. A terminal state is
/// final and is never replaced.
struct PreparedAcknowledgementLedger: Equatable {
    /// A ceiling that can only be reached by a server staging faster than this
    /// client can settle, which is not a thing that happens; it exists so a
    /// pathological peer cannot grow this without bound.
    static let capacity = 8

    private(set) var entries: [ActionAcknowledgement] = []

    var head: ActionAcknowledgement? { entries.first }
    var isEmpty: Bool { entries.isEmpty }

    /// Record what a staging is owed now. Ignores anything the server would
    /// refuse, because a malformed acknowledgement costs the whole exchange
    /// rather than itself (§C7).
    mutating func record(_ value: ActionAcknowledgement) {
        guard value.isValid else { return }
        if let index = entries.firstIndex(where: { $0.actionId == value.actionId }) {
            guard !entries[index].state.isTerminal else { return }
            entries[index] = value
            return
        }
        // At the ceiling, the *incoming* value is the one worth keeping: it is
        // the newest thing this client knows, and if it is a settlement it is
        // the one holding a server slot open right now. So a progress report
        // goes first, and only if there is none does the oldest settlement go
        // — never the value being recorded, which is what an early `return`
        // here would have discarded.
        if entries.count >= Self.capacity {
            let victim = entries.firstIndex { !$0.state.isTerminal } ?? entries.startIndex
            entries.remove(at: victim)
        }
        entries.append(value)
    }

    /// An exchange carrying this acknowledgement came back. Until it does the
    /// same value rides every snapshot, which is what makes a settlement
    /// impossible to lose to the reporter's coalescing.
    ///
    /// A `200` is not proof the server bound it — an acknowledgement whose
    /// `action_id` belongs to an older staging is silently ignored (§C7) — but
    /// resending one forever would be worse than sending it once into a
    /// staging that has already been reaped.
    mutating func delivered(_ value: ActionAcknowledgement) {
        guard entries.first == value else { return }
        entries.removeFirst()
    }
}

// MARK: - The state machine

/// How far this client has got with the successor it was offered.
enum PreparedReplacementPhase: Equatable {
    /// Building the second pipeline; nothing is known about it yet.
    case building
    /// The successor's item is playable and its tracks are known.
    case metadataReady
    /// The successor is buffered past the switch point.
    case bufferReady
    /// The switch is in flight. A critical section: nothing may build,
    /// supersede or abandon a staging while its own commit is running, because
    /// the commit's outcome is about *this* staging and arrives after an await.
    case switching
}

/// What to do with an offered `prepare`.
enum PreparedReplacementOffer: Equatable {
    /// Build the second pipeline.
    case build(PreparedReplacementAction)
    /// The same staging, replayed. The server repeats a `prepare` on every
    /// exchange until it settles, so this is the ordinary case once one is
    /// live — and building twice would put two successors on one viewer's
    /// device for one staging.
    case alreadyOpen
    /// A staging this client has already settled. Its replay is in flight or
    /// was ignored; either way there is nothing left to build, and **nothing
    /// is going to change the stream**, so the caller still owes the viewer
    /// the in-place change they asked for.
    case alreadySettled
    /// A different staging arrived while one was live. The old one is owed
    /// `aborted` and its pipeline freed before the new one is built.
    case supersede(previous: PreparedReplacementAction, next: PreparedReplacementAction)
    /// A switch is in flight. Nothing may be built on top of one.
    case busy
    /// This playback has already proved it cannot prime a successor. The
    /// staging is settled immediately rather than left to the server's
    /// 330-second deadline, and nothing is built.
    case declined

    /// Whether the prepared path has taken ownership of the change that
    /// produced this offer. When false the caller must make the change itself,
    /// or the viewer's tap does nothing at all.
    var ownsTheChange: Bool {
        switch self {
        case .build, .alreadyOpen, .supersede: return true
        case .alreadySettled, .busy, .declined: return false
        }
    }
}

/// Why a preparation was given up on. The distinction is the server's: a
/// `failed` is this client saying the successor could not be made ready, and
/// an `aborted` is this client saying the viewer moved on. Both free the
/// server's slot; only the pair of them tells an operator which happened.
enum PreparedReplacementAbandonment: Equatable {
    /// The successor's item failed, or a readiness bound elapsed.
    case failed
    /// The viewer seeked, changed quality again, dismissed, or the session
    /// ended.
    case aborted

    var state: AcknowledgementState { self == .failed ? .failed : .aborted }
}

/// How a switch ended.
enum PreparedCommitOutcome: Equatable {
    /// The switch happened and the successor's own first qualifying frame
    /// rendered at this wall clock.
    case committed(firstFrameUnixMs: Int)
    /// **Nothing was switched.** The incumbent's item, session and pointer are
    /// exactly as they were, so the ordinary in-place change still applies and
    /// this says nothing about whether a successor could have been primed.
    case refused
    /// The switch happened and no qualifying frame arrived inside the bound.
    /// There is no incumbent to put back — its item is gone and its session
    /// released — so this is both a settlement and a reopen, and the picture
    /// the viewer is looking at is frozen until that reopen lands.
    case switchedWithoutAFrame
    /// A voluntary trial failed; its retained incumbent was restored, or a
    /// newer owner already superseded it. Never reopen for the abandoned trial.
    case failedWithoutReopen
    /// **Nothing was switched**: the server's offer deadline lapsed at the
    /// last reversible point before exposure. Settled exactly as a lapse
    /// earlier in the reversible phase is — `failed`, the successor freed,
    /// the ordinary fallback — because that is what it is.
    case expiredBeforeExposure
}

/// One preparation at a time, and everything owed about it.
///
/// Deliberately not `@MainActor` and deliberately free of AVFoundation: this
/// is the half of a prepared handoff that a test can drive end to end.
struct PreparedReplacementLedger: Equatable {
    /// How many settled stagings are remembered, so their replays are ignored
    /// rather than rebuilt. The server replays a `prepare` until the
    /// settlement lands, and a client that rebuilt on the replay of a
    /// preparation it had just committed would build a successor for a session
    /// it is already playing.
    static let settledMemory = 8

    private(set) var active: PreparedReplacementAction?
    private(set) var phase: PreparedReplacementPhase = .building
    private(set) var acknowledgements = PreparedAcknowledgementLedger()
    private var settled: [String] = []

    var pendingAcknowledgement: ActionAcknowledgement? { acknowledgements.head }
    var hasActivePreparation: Bool { active != nil }
    /// A switch is in flight, and nothing may disturb it.
    var isSwitching: Bool { active != nil && phase == .switching }

    init() {}

    /// What an offered `prepare` means here. Pure: it decides nothing about
    /// pipelines, so a caller can consult it before spending anything.
    func offer(_ action: PreparedReplacementAction, canPrepare: Bool = true) -> PreparedReplacementOffer {
        if isSwitching { return .busy }
        // A rejected supersede stays retired even while another staging lives.
        // Checking active first would re-queue its abort on every replay.
        if settled.contains(action.actionId) { return .alreadySettled }
        if let active {
            if active.actionId == action.actionId { return .alreadyOpen }
            return .supersede(previous: active, next: action)
        }
        guard canPrepare else { return .declined }
        return .build(action)
    }

    /// Take the offered staging as this ledger's live one. The caller has
    /// already dealt with whatever `offer` told it about.
    mutating func open(_ action: PreparedReplacementAction) {
        active = action
        phase = .building
    }

    /// The successor's item is playable and its tracks are known.
    mutating func noteMetadataReady() {
        guard let active, phase == .building else { return }
        phase = .metadataReady
        acknowledgements.record(
            ActionAcknowledgement(actionId: active.actionId, state: .metadataReady)
        )
    }

    /// The successor is buffered past the switch point. Monotonic: a later
    /// reading replaces an earlier one, and it can be reported before
    /// `metadata_ready` has been sent because progress states are optional.
    mutating func noteBufferReady(bufferedThroughMs: Int) {
        guard let active, phase == .building || phase == .metadataReady || phase == .bufferReady
        else { return }
        phase = .bufferReady
        acknowledgements.record(
            ActionAcknowledgement(
                actionId: active.actionId,
                state: .bufferReady,
                bufferedThroughMs: max(0, bufferedThroughMs)
            )
        )
    }

    /// The switch is under way. Nothing is sent yet: a commit is a claim that
    /// the viewer is already watching the successor, and the server's CAS
    /// moves the playback pointer on it.
    @discardableResult
    mutating func noteSwitching(_ action: PreparedReplacementAction) -> Bool {
        guard active?.actionId == action.actionId,
              phase == .metadataReady || phase == .bufferReady
        else { return false }
        phase = .switching
        return true
    }

    /// The successor's own first qualifying frame rendered. This is the only
    /// thing that may produce a `committed`.
    ///
    /// Named rather than implied: a commit takes minutes of wall clock in the
    /// worst case and the ledger's `active` can have moved on, so settling
    /// "whatever is current" would stamp one staging's frame with another
    /// staging's identity — and the server's `bound_preparation_acknowledgement`
    /// would accept it and move the pointer to a session nothing displayed.
    mutating func noteCommitted(_ action: PreparedReplacementAction, firstFrameUnixMs: Int) {
        guard firstFrameUnixMs > 0 else { return }
        acknowledgements.record(
            ActionAcknowledgement(
                actionId: action.actionId,
                state: .committed,
                // Echoed from the offer, never recomputed from the player: the
                // server compares it against the staged successor's own origin
                // and refuses a mismatch, so a value derived here would turn a
                // rounding difference into a refused commit.
                committedMediaOriginMs: action.mediaOriginMs,
                firstFrameUnixMs: firstFrameUnixMs
            )
        )
        retire(action.actionId)
    }

    /// This client is giving the live staging up. Always owed; leaving it to
    /// the 330-second deadline holds the session's only preparation slot for
    /// the rest of its life (§C7).
    mutating func noteAbandoned(_ reason: PreparedReplacementAbandonment) {
        guard let active else { return }
        noteAbandoned(active, reason)
    }

    /// The same, for a named staging — one that has been superseded, declined,
    /// or whose commit resolved after the ledger moved on.
    mutating func noteAbandoned(
        _ action: PreparedReplacementAction,
        _ reason: PreparedReplacementAbandonment
    ) {
        acknowledgements.record(
            ActionAcknowledgement(actionId: action.actionId, state: reason.state)
        )
        retire(action.actionId)
    }

    private mutating func retire(_ actionId: String) {
        if active?.actionId == actionId {
            active = nil
            phase = .building
        }
        guard !settled.contains(actionId) else { return }
        settled.append(actionId)
        if settled.count > Self.settledMemory { settled.removeFirst() }
    }

    /// An exchange carrying this acknowledgement came back.
    mutating func acknowledgementDelivered(_ value: ActionAcknowledgement) {
        acknowledgements.delivered(value)
    }
}

// MARK: - Bounds

/// Initial parking loads media near the requested film position while hidden.
/// Its backward ceiling is a seek policy, not a claim about segment duration.
/// Final rendezvous alignment never inherits this tolerance.
enum PreparedSeekPolicy: Equatable {
    case initialParking
    case exactAlignment

    var toleranceBeforeMs: Int { self == .initialParking ? 2_000 : 0 }
    var toleranceAfterMs: Int { 0 }

    /// Merge only overlapping or exactly touching finite intervals. An
    /// intervening positive gap is never playable media, however short it is.
    static func contiguousRanges(_ ranges: [ClosedRange<Double>]) -> [ClosedRange<Double>] {
        let valid = ranges.filter { $0.lowerBound.isFinite && $0.lowerBound >= 0
            && $0.upperBound.isFinite && $0.upperBound >= $0.lowerBound }
            .sorted { $0.lowerBound < $1.lowerBound }
        var merged: [ClosedRange<Double>] = []
        for range in valid {
            if let last = merged.last, range.lowerBound <= last.upperBound {
                merged[merged.count - 1] = last.lowerBound...max(last.upperBound, range.upperBound)
            } else {
                merged.append(range)
            }
        }
        return merged
    }

    static func originalTargetHasRunway(
        filmPositionMs: Int, mediaOriginMs: Int, ranges: [ClosedRange<Double>]
    ) -> Bool {
        guard filmPositionMs >= 0,
              (-PlaybackControl.maximumMediaMs...PlaybackControl.maximumMediaMs).contains(mediaOriginMs) else { return false }
        let (targetMs, overflow) = filmPositionMs.subtractingReportingOverflow(mediaOriginMs)
        guard !overflow else { return false }
        let targetSeconds = Double(max(0, targetMs)) / 1_000
        let covering = contiguousRanges(ranges).first {
            $0.lowerBound <= targetSeconds && $0.upperBound >= targetSeconds
        }
        guard let covering else { return false }
        return covering.upperBound >= targetSeconds
            + Double(PreparedReplacementBounds.switchRunwayMs) / 1_000
    }
}

/// How long a successor may take, and how much runway makes it worth
/// switching to.
///
/// These are this platform's answer to an open question the contract records
/// rather than settles (§C14: "how long a client may wait for an action before
/// falling back"). Every one of them is short on purpose: the fallback is an
/// ordinary outcome, not an error branch (§4), and a viewer waiting on a
/// second pipeline that will not come is worse off than one who took the
/// in-place change immediately.
enum PreparedReplacementBounds {
    /// From building to `.readyToPlay`. Past it the successor is `failed`.
    static let metadataMs = 6_000
    /// From building to enough runway to switch. Past it the successor is
    /// `failed` even if its metadata arrived.
    static let readinessMs = 12_000
    /// How much runway past the switch point counts as buffered. Below a
    /// couple of seconds the switch trades a quality change for a stall.
    static let switchRunwayMs = 2_000
    /// From the switch to the successor's own first qualifying frame. Past it
    /// the picture is frozen and the only way out is a reopen, so this is
    /// generous where the readiness bounds are mean.
    static let firstFrameMs = 6_000
    /// Absolute dual-pipeline lifetime; Pause parks frame observation, not resources.
    static let overlapMs = 12_000
    /// From the commit's alignment seek to the seek coming back.
    ///
    /// The successor is already playable and buffered past the point it was
    /// staged at, so the ordinary alignment is a seek inside loaded media and
    /// costs tens of milliseconds. What this bound is really for is the case
    /// where it is not: priming ran long, the incumbent outran the successor's
    /// buffered runway, and the alignment has to fetch. Four seconds is one
    /// segment fetch's worth of patience on a link that is already streaming,
    /// and it is spent while the incumbent is still on the layer — so the cost
    /// of being wrong is a late in-place change, never a frozen picture.
    ///
    /// It is deliberately below `firstFrameMs`: a switch that has already
    /// happened has no incumbent to go back to, and that is worth waiting
    /// longer for than one that has not happened yet.
    static let alignmentMs = 4_000
    /// How often the readiness and first-frame monitors look.
    static let pollMs = 100
}

/// The server's deadline for an offered staging, as a local bound on the
/// reversible phase (`PREPARATION-DEADLINE-ON-THE-WIRE.md`, "Client deadline").
///
/// `local = sent_at(request this response answered) + expires_in_ms - commitReserve`
///
/// On `ContinuousClock`, which keeps counting while the device sleeps. The
/// uptime clock every other bound in this file uses pauses in sleep, and the
/// server's deadline does not: a paused clock would still see budget after the
/// server had reaped the successor.
enum PreparedReversibleDeadline {
    /// Kept back from the server's remaining time for the commit itself: the
    /// alignment, the exposure and the `committed` exchange all have to land
    /// before the server's compare-and-swap refuses an expired preparation.
    /// A tunable heuristic — one alignment bound's worth of slack less a
    /// second — not a protocol constant; the server subtracts nothing.
    static let commitReserveMs: UInt64 = 3_000
    /// A defensive ceiling, so a hostile or corrupt value cannot overflow the
    /// clock arithmetic. Far past the server's own 330-second deadline.
    static let maximumExpiresInMs: UInt64 = 86_400_000

    /// Nil when the response carried no deadline, which never lengthens or
    /// clears one already held. A value at or below the reserve yields an
    /// instant at or before `sentAt`, which is already exhausted.
    static func localDeadline(
        sentAt: ContinuousClock.Instant, expiresInMs: UInt64?
    ) -> ContinuousClock.Instant? {
        guard let expiresInMs else { return nil }
        let budget = Int64(min(expiresInMs, maximumExpiresInMs)) - Int64(commitReserveMs)
        return sentAt.advanced(by: .milliseconds(budget))
    }

    /// Shorten, never lengthen.
    static func earlier(
        _ held: ContinuousClock.Instant?, _ offered: ContinuousClock.Instant?
    ) -> ContinuousClock.Instant? {
        switch (held, offered) {
        case let (held?, offered?): return min(held, offered)
        case let (held?, nil): return held
        case let (nil, offered): return offered
        }
    }

    /// Whole milliseconds left, floored at zero.
    static func remainingMs(
        until deadline: ContinuousClock.Instant, now: ContinuousClock.Instant
    ) -> Int {
        let left = now.duration(to: deadline)
        guard left > .zero else { return 0 }
        let (seconds, attoseconds) = left.components
        return Int(min(seconds, Int64(Int.max / 1_000 - 1))) * 1_000 + Int(attoseconds / 1_000_000_000_000_000)
    }
}

// MARK: - The commit's rendezvous

/// Where the successor has to be standing before the viewer is allowed to see
/// it, and what it means when it cannot get there.
///
/// The successor is seeked exactly once, when its item first becomes playable,
/// to the film position the offer named — and it is never played. The
/// incumbent meanwhile keeps running, for the whole of the viewer's wait and
/// the whole of priming. Exposing the item where it was staged rewinds the film
/// by that difference, and the commit boundary then rejects every frame until
/// playback catches back up.
struct PreparedCommitRendezvous: Equatable {
    /// The film position the switch happens at.
    let filmPositionMs: Int
    /// Where that falls in the successor's own timeline, whose zero is the
    /// staging's `media_origin_ms`.
    let itemPositionMs: Int

    /// Selection reconciliation and the first-frame proof after the swap
    /// draw on the same overlap; this much of it is kept for them.
    static let postSwapReserveMs = PreparedReplacementBounds.alignmentMs

    /// How far ahead of the incumbent to put the switch point, in wall time.
    /// It covers inspection and alignment, each bounded by `alignmentMs`, and
    /// leaves the post-swap reserve of the overlap untouched. Nil when the
    /// overlap that remains cannot afford a switch at all.
    static func commitLeadWallMs(overlapRemainingMs: Int) -> Int? {
        guard overlapRemainingMs > postSwapReserveMs + 1_000 else { return nil }
        // Leave one existing poll interval for wall/media clock sampling and
        // bounded startup lag. The anchor's exact reserve check stays unchanged.
        return min(PreparedReplacementBounds.alignmentMs * 2,
                   overlapRemainingMs - postSwapReserveMs - PreparedReplacementBounds.pollMs)
    }

    /// Choose one future point whose exact seek and post-target runway are
    /// already loaded. The ordinary lead remains an upper bound, not a reason
    /// to seek beyond those bytes and fetch while the overlap expires.
    static func planLoaded(
        stagedFilmPositionMs: Int,
        incumbentFilmPositionMs: Int,
        mediaOriginMs: Int,
        playbackRate: Double,
        overlapRemainingMs: Int,
        loadedItemRanges: [ClosedRange<Double>]
    ) -> PreparedCommitRendezvous? {
        guard stagedFilmPositionMs >= 0, incumbentFilmPositionMs >= 0,
              (-PlaybackControl.maximumMediaMs...PlaybackControl.maximumMediaMs).contains(mediaOriginMs),
              playbackRate.isFinite, playbackRate > 0,
              let maximumLeadWallMs = commitLeadWallMs(overlapRemainingMs: overlapRemainingMs)
        else { return nil }
        let current = Double(incumbentFilmPositionMs)
        // One second of actual wall lead leaves the incumbent moving toward
        // a fixed target. Both cadence inspection and seeking keep their
        // existing bounds; consuming this lead later still refuses exposure.
        let minimumFilmMs = max(max(Double(stagedFilmPositionMs), Double(mediaOriginMs)),
            current + playbackRate * 1_000)
        let maximumFilmMs = current + min(16, playbackRate) * Double(maximumLeadWallMs)
        guard minimumFilmMs.isFinite, maximumFilmMs.isFinite,
              minimumFilmMs <= maximumFilmMs, maximumFilmMs < Double(Int.max) else { return nil }
        let runwaySeconds = Double(PreparedReplacementBounds.switchRunwayMs) / 1_000
        let (originalItemMs, originalOverflow) = stagedFilmPositionMs.subtractingReportingOverflow(mediaOriginMs)
        guard !originalOverflow else { return nil }
        let originalTargetSeconds = Double(max(0, originalItemMs)) / 1_000
        // Readiness admitted the interval containing the original target. A
        // disconnected future island cannot stand in for that interval.
        guard let range = PreparedSeekPolicy.contiguousRanges(loadedItemRanges).first(where: {
            $0.lowerBound <= originalTargetSeconds && $0.upperBound >= originalTargetSeconds
        }) else { return nil }
        let loadedCeilingMs = Double(mediaOriginMs) + (range.upperBound - runwaySeconds) * 1_000
        let candidateMs = min(maximumFilmMs, loadedCeilingMs).rounded(.down)
        guard candidateMs.isFinite, candidateMs >= minimumFilmMs,
              candidateMs >= 0, candidateMs < Double(Int.max),
              let filmMs = Int(exactly: candidateMs), filmMs >= mediaOriginMs else { return nil }
        let (itemMs, itemOverflow) = filmMs.subtractingReportingOverflow(mediaOriginMs)
        guard !itemOverflow else { return nil }
        let itemSeconds = Double(itemMs) / 1_000
        guard itemSeconds >= range.lowerBound,
              itemSeconds + runwaySeconds <= range.upperBound else { return nil }
        return PreparedCommitRendezvous(filmPositionMs: filmMs, itemPositionMs: itemMs)
    }

    /// Never behind the staged position: a successor asked to seek backwards
    /// from where it was primed would fetch media the switch does not need.
    static func plan(
        stagedFilmPositionMs: Int,
        incumbentFilmPositionMs: Int,
        mediaOriginMs: Int,
        leadMs: Int = 0
    ) -> PreparedCommitRendezvous {
        let (future, overflow) = max(0, incumbentFilmPositionMs).addingReportingOverflow(max(0, leadMs))
        let film = max(max(0, stagedFilmPositionMs), overflow ? Int.max : future)
        let (item, itemOverflow) = film.subtractingReportingOverflow(mediaOriginMs)
        return PreparedCommitRendezvous(
            filmPositionMs: film,
            itemPositionMs: itemOverflow ? Int.max : max(0, item)
        )
    }

    struct ClockAnchor: Equatable {
        let hostSeconds: Double
        let earliestItemMs: Double
    }

    /// Bind the already aligned successor to the incumbent's current film
    /// clock. Reject a consumed lead rather than inventing another rendezvous.
    func clockAnchor(
        incumbentFilmMs: Double, hostSeconds: Double, rate: Double,
        frameDurationSeconds: Double, overlapRemainingMs: Int
    ) -> ClockAnchor? {
        guard incumbentFilmMs.isFinite, incumbentFilmMs >= 0,
              hostSeconds.isFinite, hostSeconds >= 0,
              rate.isFinite, rate > 0,
              frameDurationSeconds.isFinite, frameDurationSeconds > 0,
              frameDurationSeconds <= 1, overlapRemainingMs > 0 else { return nil }
        let leadFilmMs = Double(filmPositionMs) - incumbentFilmMs
        let leadWallMs = leadFilmMs / rate
        let anchor = hostSeconds + leadWallMs / 1_000
        let earliestItemMs = Double(itemPositionMs) - leadFilmMs
        guard leadFilmMs > frameDurationSeconds * 1_000,
              leadWallMs + Double(Self.postSwapReserveMs) <= Double(overlapRemainingMs),
              earliestItemMs.isFinite, earliestItemMs >= 0,
              anchor.isFinite, anchor > hostSeconds,
              anchor < Double(Int64.max) / 1_000_000_000 else { return nil }
        return ClockAnchor(hostSeconds: anchor, earliestItemMs: earliestItemMs)
    }

    func clocksMatch(
        incumbentFilmMs: Double, successorItemMs: Double,
        frameDurationSeconds: Double
    ) -> Bool {
        guard incumbentFilmMs.isFinite, incumbentFilmMs >= 0,
              successorItemMs.isFinite, successorItemMs >= 0,
              frameDurationSeconds.isFinite, frameDurationSeconds > 0,
              frameDurationSeconds <= 1 else { return false }
        let successorFilmMs = successorItemMs + Double(filmPositionMs) - Double(itemPositionMs)
        let toleranceMs = frameDurationSeconds * 1_000
        return abs(incumbentFilmMs - Double(filmPositionMs)) <= toleranceMs
            && abs(successorFilmMs - incumbentFilmMs) <= toleranceMs
    }

    /// A completed seek and a layer's old ready bit do not identify its new
    /// decoded sample. Require finite item-local time and an actual raster.
    /// A decoded frame covers its timestamp through its actual sample duration.
    /// The first frame may start just before the rendezvous on that sample grid.
    static func frameHasReachedBoundary(displayMs: Double, boundaryMs: Int, frameDurationSeconds: Double) -> Bool {
        displayMs.isFinite && displayMs >= 0 && boundaryMs >= 0
            && frameDurationSeconds.isFinite && frameDurationSeconds > 0 && frameDurationSeconds <= 1
            && displayMs + frameDurationSeconds * 1_000 >= Double(boundaryMs)
    }

    func acceptsDecodedAlignment(displaySeconds: Double, width: Int, height: Int, frameDurationSeconds: Double) -> Bool {
        displaySeconds.isFinite && displaySeconds >= 0
            && width > 0 && height > 0
            && frameDurationSeconds.isFinite && frameDurationSeconds > 0 && frameDurationSeconds <= 1
            && abs(displaySeconds - Double(itemPositionMs) / 1_000) <= frameDurationSeconds + 1e-9
    }

    /// What a commit owes when the alignment does not land inside its bound.
    ///
    /// `refused`, not `failed`, because **nothing was switched**: the
    /// incumbent's item, session and pointer are exactly as they were. That
    /// makes this an ordinary in-place change — one reopen at the position the
    /// viewer has actually reached, one `aborted` freeing the server's single
    /// preparation slot, and a coordinator out of `.switching` and able to take
    /// the next change. Leaving the commit suspended instead lost all four: the
    /// tap produced nothing at all, because the prepared path had already
    /// claimed it.
    static let outcomeWhenAlignmentCannotLand = PreparedCommitOutcome.refused
}

/// Wait for a value another task will produce, and give up on it.
///
/// Deliberately not `withTaskGroup`. A task group waits for every child at
/// scope exit, and the thing this bounds — an AVFoundation seek — does not
/// observe cancellation, so the group would wait out the exact hang the bound
/// exists to escape. The producer is left to resolve, or not, on its own, and
/// nothing after the bound reads it.
///
/// Takes its clock and its sleep rather than owning them, so a test can drive
/// it to its deadline instead of spending four seconds of wall clock there.
@MainActor
func awaitBoundedValue<Value>(
    boundMs: Int,
    pollMs: Int,
    now: () -> Int,
    sleep: (Int) async -> Void,
    read: () -> Value?
) async -> Value? {
    let deadline = now() + max(0, boundMs)
    while true {
        if let value = read() { return value }
        // Read before the deadline test and once more after it: a value that
        // lands in the final poll interval is still the answer.
        if now() >= deadline { return read() }
        await sleep(max(1, pollMs))
    }
}

/// Monotonic presentation time spent while the viewer requests Play.
/// A decoder stall does not pause this clock; explicit transport intent does.
struct PreparedActiveWallBudget: Equatable {
    private(set) var remainingMs: Int
    private(set) var remainingOverlapMs: Int?
    private var lastUpdateMs: Int
    private var playbackRequested: Bool

    init(boundMs: Int, nowMs: Int, playbackRequested: Bool,
         overlapBoundMs: Int? = nil, overlapStartedAtMs: Int? = nil) {
        remainingMs = max(0, boundMs)
        remainingOverlapMs = overlapBoundMs.map { bound in
            let limit = max(0, bound)
            let spent = max(0, nowMs - (overlapStartedAtMs ?? nowMs))
            return limit - min(limit, spent)
        }
        lastUpdateMs = max(0, nowMs)
        self.playbackRequested = playbackRequested
    }

    @discardableResult
    mutating func update(nowMs: Int, playbackRequested: Bool) -> Bool {
        let current = max(lastUpdateMs, nowMs)
        if self.playbackRequested {
            remainingMs -= min(remainingMs, current - lastUpdateMs)
        }
        if let remaining = remainingOverlapMs {
            remainingOverlapMs = remaining - min(remaining, current - lastUpdateMs)
        }
        lastUpdateMs = current
        self.playbackRequested = playbackRequested
        return remainingMs == 0 || remainingOverlapMs == 0
    }
}

// MARK: - Waiting for the offer with the picture up

/// What a directed selection change is waiting for after it has been
/// published, read off each exchange's answer.
///
/// Pure, and in this file for the reason the file gives at the top: the rules
/// that decide a viewer's picture are the ones that must be provable in a unit
/// test. The controller feeds it answers and the clock; it says what to do,
/// and it touches no player.
///
/// What it replaces is a 1.5-second `askForAction`, which could only ever see
/// the answer to the exchange that carried the ask — and the server spawns the
/// candidate *after* building that response, so a `prepare` is never on it.
/// This waits across exchanges instead, with the incumbent still playing.
struct PreparedOfferWait: Equatable {
    enum Step: Equatable {
        /// Keep the incumbent playing; exchange again after `nextExchangeMs`.
        case keepWaiting(nextExchangeMs: Int)
        /// A `prepare` for this ask arrived — hand it to the coordinator with
        /// the instant its request was sent, which starts its deadline.
        case offered(PreparedReplacementAction, sentAt: ContinuousClock.Instant?)
        /// The server said `none` after accepting the ask, or the bound
        /// expired: reopen in place now, at the CURRENT film position.
        case reopen(reason: String)
    }

    /// D1: twelve seconds from the tap. Long enough for a server to stage a
    /// whole second session; short enough that a viewer whose change is never
    /// going to be prepared is not left tapping at a picture that will not
    /// change.
    static let boundMs = 12_000
    /// 1 Hz while the server says `staging`.
    static let stagingCadenceMs = 1_000

    /// What a server that is building a candidate for this ask answers with.
    static let stagingPreparation = "staging"
    /// What a server that has decided there will be no candidate answers with.
    /// **Absence is not this value** — see `observe`.
    static let declinedPreparation = "none"

    /// Monotonic milliseconds at the viewer's tap.
    let tappedAtMs: Int
    /// The first request sequence that could carry this ask's answer.
    let floorSequence: Int
    /// Whether any exchange at or past the floor has answered yet.
    ///
    /// The exchange that carried the ask is answered by a server that has only
    /// just accepted it: a new server says `staging` on it, an old one says
    /// nothing at all. A `none` on *that* exchange is therefore not a decline,
    /// and reading it as one would reopen immediately on every server whose
    /// ordering differs by a single hop.
    private(set) var sawAcceptedAnswer = false
    /// The sequence of the exchange that carried the ask — the first one at or
    /// past the floor to come back.
    ///
    /// A sequence, not a flag, and that is the whole of the rule. The caller
    /// can inspect the same answer after a timer wake before the next exchange
    /// lands, so "have I observed an accepted answer before" can become true
    /// for that same response. Keyed that way this rule declined after the
    /// dispatch exchange instead of one exchange later — precisely
    /// the behaviour it was written to prevent, and invisible to any test whose
    /// only timing assertion is "inside the bound".
    ///
    /// It matters because a dispatch-exchange `none` is not final: the server
    /// withholds a purpose while the incumbent is waiting for capacity, and
    /// that is transient. A viewer who taps quality in that window would be
    /// reopened before the exchange that would have said `staging`.
    private(set) var dispatchSequence: Int?
    /// Whether the newest accepted answer said `staging` — the only thing that
    /// earns an extra exchange at `stagingCadenceMs`. Absent is not staging:
    /// an old server is waited out by the bound rather than nudged.
    private(set) var lastSaidStaging = false

    init(tappedAtMs: Int, floorSequence: Int) {
        self.tappedAtMs = tappedAtMs
        self.floorSequence = floorSequence
    }

    mutating func observe(answer: PlaybackControlAnswer?, nowMs: Int) -> Step {
        // First, and before an exchange has been accepted at all. A server
        // that never answers this ask is exactly what the bound exists for,
        // and a bound checked after the answer branches would never fire on
        // one.
        if nowMs - tappedAtMs >= Self.boundMs { return .reopen(reason: "timed_out") }
        guard let answer, answer.requestSequence >= floorSequence else {
            // Nothing yet, or an answer from before the ask — including a
            // replayed `prepare` for an older staging, which is why this test
            // comes before the one below it. Not evidence about this change in
            // either direction.
            return .keepWaiting(nextExchangeMs: Self.stagingCadenceMs)
        }
        // An offer in hand outranks any hint about one: `preparation` is
        // progress reporting, and a `prepare` is the thing it was reporting
        // progress towards.
        if let action = answer.action, let prepared = PreparedReplacementAction(action) {
            return .offered(prepared, sentAt: answer.sentAt)
        }
        let dispatch = dispatchSequence ?? answer.requestSequence
        dispatchSequence = dispatch
        sawAcceptedAnswer = true
        lastSaidStaging = answer.preparation == Self.stagingPreparation
        // Absence is never a decline. Older servers and relays do not send
        // this field at all, and reading a missing field as `none` would turn
        // every one of them into an instant reopen — the exact regression this
        // milestone exists to remove.
        //
        // Nor is the dispatch exchange's own answer one, however many times it
        // is observed: only a *later* exchange has looked.
        if answer.preparation == Self.declinedPreparation,
           answer.requestSequence > dispatch {
            return .reopen(reason: "declined")
        }
        return .keepWaiting(nextExchangeMs: Self.stagingCadenceMs)
    }
}

/// Where a quality-only change reopens when the prepared path hands it back.
///
/// A quality change changes what is delivered, not where the film is — but it
/// still creates a presentation destination at the tap, because the progress
/// bar, the presentation monitor and the stall-recovery suppression are all
/// built on one. Resuming *at* that destination was harmless while the wait
/// was 1.5 seconds and could not succeed; at twelve seconds it rewinds the
/// film by the whole wait. So the destination is kept and the position is read
/// again when the fallback actually runs.
enum QualityChangeReopen {
    /// Where the film is now, for a change whose own pin says where it was.
    ///
    /// `livePositionMs` is the incumbent's own clock, or nil when it cannot
    /// honestly be read — nothing attached, or a replacement already in flight
    /// — in which case the pin is the best reading anyone has.
    ///
    /// `carryingASeek` is the one case where the pin is NOT this change's own:
    /// a quality change made on top of a seek that had not landed inherits the
    /// viewer's destination, and the live clock is the position they were
    /// leaving. The live clock is never taken out from under a seek.
    static func positionNowMs(
        pinnedAtTapMs: Int,
        livePositionMs: Int?,
        carryingASeek: Bool
    ) -> Int {
        guard !carryingASeek, let livePositionMs else { return pinnedAtTapMs }
        // Never backwards. A clock read during a rebase, or one that has not
        // caught up, must not send the viewer behind where they tapped.
        return max(pinnedAtTapMs, livePositionMs)
    }

    /// `nil` when a viewer seek has taken the position since the tap: the seek
    /// owns where the film is, and it already carries the new selection
    /// because `recipeRevision.change()` ran at the tap. Reopening here as
    /// well would change the stream twice for one tap, and land the second one
    /// in the wrong place.
    static func target(
        seekGenerationAtTap: Int,
        seekGenerationNow: Int,
        positionNowMs: Int
    ) -> Int? {
        guard seekGenerationAtTap == seekGenerationNow else { return nil }
        return max(0, positionNowMs)
    }
}

// MARK: - The pipeline this client drives

/// The AVFoundation half, behind a protocol so the ledger above can be driven
/// end to end without one.
///
/// Everything here is `@MainActor` because `PlayerController` is, and because
/// a second `AVPlayer` whose lifetime is decided on two actors is exactly the
/// leak that survives a tvOS screensaver.
@MainActor
protocol PreparedSuccessorHost: AnyObject {
    /// A superseded offer is aborted before it can discard a current pipeline.
    func acceptsPreparedSuccessor(_ action: PreparedReplacementAction) -> Bool

    /// Build the muted, layer-less second pipeline for this staging and prime
    /// it to `filmPositionMs`. `false` means it could not be started at all —
    /// an address that will not resolve, or no player to replace — which is a
    /// `failed`, not a crash.
    func startPreparedSuccessor(
        _ action: PreparedReplacementAction,
        filmPositionMs: Int
    ) -> Bool

    /// Release the second pipeline. Idempotent, and called on every exit.
    func discardPreparedSuccessor()

    /// Put the primed successor in front of the viewer. The committed control
    /// exchange, not an eager DELETE from the client, retires the incumbent.
    /// See `PreparedCommitOutcome` — the three answers differ in whether
    /// anything was switched, which decides the settlement and fallback.
    func commitPreparedSuccessor(_ action: PreparedReplacementAction) async -> PreparedCommitOutcome

    /// The in-place quality change this platform has always done. The
    /// fallback, and an ordinary outcome rather than an error branch.
    func fallBackToInPlaceReplacement(_ action: PreparedReplacementAction)

    /// One exchange, now, rather than at the next cadence: a settlement the
    /// server is holding a slot for should not wait out `next_exchange_ms`.
    func preparedSuccessorOwesAnExchange()

    /// A live staging was given up. Contract §3.3 row 18: the incumbent is
    /// untouched — nothing was ever switched to — so this draws nothing and
    /// the event is the only trace it happened at all.
    func notePreparedSuccessorAbandoned(_ reason: PreparedReplacementAbandonment)

    /// Record how long the viewer's picture was interrupted by a fallback.
    /// Apple's fallback interruption is unmeasured because Apple passed dual
    /// preparation and never exercised it; this is the instrument that closes
    /// that residual.
    func recordPreparedFallbackInterruption(ms: Int)

    /// How the commit ended at its seam, for the `prepared_seam` report. Only
    /// an observation: nothing reads it back.
    func reportPreparedSeam(_ outcome: PreparedCommitOutcome)

    /// The offer deadline lapsed in the reversible phase, and the staging is
    /// about to be withdrawn as `failed`. Called before the abandonment.
    func notePreparedDeadlineExpired(_ action: PreparedReplacementAction, overdueMs: Int)
}

extension PreparedSuccessorHost {
    /// A host without seam instruments reports nothing.
    func reportPreparedSeam(_ outcome: PreparedCommitOutcome) {}
    /// The staging named here is being withdrawn because its offer deadline
    /// lapsed in the reversible phase. Local trace only: the wire carries the
    /// ordinary `failed`, because `ActionAcknowledgement` has no reason field.
    func notePreparedDeadlineExpired(_ action: PreparedReplacementAction, overdueMs: Int) {}
}

extension PreparedSuccessorHost {
    func acceptsPreparedSuccessor(_ action: PreparedReplacementAction) -> Bool { true }
}

// MARK: - The coordinator

/// One preparation, from the action arriving to the settlement going out.
///
/// It owns the ledger and drives the host; it owns no AVFoundation state, so
/// every rule it applies — build once, abandon exactly once, never commit
/// before a frame, always settle — is testable against a host that records
/// what it was asked to do.
@MainActor
final class PreparedReplacementCoordinator {
    private weak var host: PreparedSuccessorHost?
    private(set) var ledger = PreparedReplacementLedger()
    private let now: () -> Int
    /// Sleep-inclusive, and separate from `now` on purpose: `now` is the
    /// uptime clock the readiness bounds use, which pauses while the device
    /// sleeps. The server's offer deadline does not pause, so neither may the
    /// clock it is measured on.
    private let deadlineNow: () -> ContinuousClock.Instant
    /// The wall clock at which the live staging was opened, for the readiness
    /// bounds.
    private(set) var openedAtMs: Int?
    /// The live staging's local offer deadline, or nil when no response for it
    /// carried one. Only ever moves earlier while the same staging is live,
    /// and governs only the reversible phase.
    private(set) var reversibleDeadline: ContinuousClock.Instant?
    /// The running commit has passed its last reversible point. From here the
    /// offer deadline neither moves nor decides anything.
    private var exposing = false
    init(host: PreparedSuccessorHost?, now: @escaping () -> Int = {
        Int(Date().timeIntervalSince1970 * 1_000)
    }, deadlineNow: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }) {
        self.host = host
        self.now = now
        self.deadlineNow = deadlineNow
    }

    var pendingAcknowledgement: ActionAcknowledgement? { ledger.pendingAcknowledgement }
    var hasActivePreparation: Bool { ledger.hasActivePreparation }
    var activeAction: PreparedReplacementAction? { ledger.active }
    var phase: PreparedReplacementPhase { ledger.phase }

    /// Whether a viewer-initiated change should wait for an offer at all.
    var shouldAskForPreparation: Bool {
        !ledger.hasActivePreparation
    }

    /// A `prepare` arrived. The whole of §5.2's "one successor at a time" rule
    /// lives here: a replay builds nothing, a settled staging builds nothing, a
    /// switch in flight is never disturbed, and a genuinely new staging first
    /// settles and frees the old one.
    ///
    /// `filmPositionMs` is read lazily because the four branches that do not
    /// build must not ask the player anything.
    ///
    /// `sentAt` is the sleep-inclusive instant the request this response
    /// answers was sent. With the action's `expiresInMs` it sets the staging's
    /// reversible deadline, and on a replay of the live staging it shortens
    /// it — before the replay returns `.alreadyOpen`. Nil (a caller that does
    /// not know the send instant) never sets or moves a deadline.
    @discardableResult
    func offer(
        _ action: PreparedReplacementAction,
        filmPositionMs: @autoclosure () -> Int,
        sentAt: ContinuousClock.Instant? = nil
    ) -> PreparedReplacementOffer {
        let offer = ledger.offer(action, canPrepare: true)
        switch offer {
        case .build, .supersede:
            guard host?.acceptsPreparedSuccessor(action) != false else {
                ledger.noteAbandoned(action, .aborted)
                host?.preparedSuccessorOwesAnExchange()
                return .declined
            }
        default: break
        }
        let deadline = sentAt.flatMap {
            PreparedReversibleDeadline.localDeadline(sentAt: $0, expiresInMs: action.expiresInMs)
        }
        switch offer {
        case .alreadyOpen:
            noteOfferDeadline(action, deadline: deadline)
            return offer
        case .busy:
            // The switch is not disturbed, but until it exposes the successor
            // a replay of its own offer still tightens the deadline the host
            // checks at its last reversible point.
            noteOfferDeadline(action, deadline: deadline)
            return offer
        case .alreadySettled:
            return offer
        case .declined:
            // Nothing is built, and the staging is settled at once rather than
            // left to the deadline: a server slot held for 330 seconds costs
            // this session every later preparation, including the one that
            // would work if the priming phase landed mid-film.
            ledger.noteAbandoned(action, .aborted)
            host?.preparedSuccessorOwesAnExchange()
            return offer
        case .supersede(let previous, let next):
            host?.discardPreparedSuccessor()
            ledger.noteAbandoned(previous, .aborted)
            start(next, filmPositionMs: filmPositionMs(), deadline: deadline)
        case .build(let next):
            start(next, filmPositionMs: filmPositionMs(), deadline: deadline)
        }
        return offer
    }

    /// A later answer for the live staging, carrying its own rendered
    /// `expires_in_ms`, and the instant its request was sent. Shortens the
    /// deadline, never lengthens it; an answer without one changes nothing.
    /// For a host whose later answers do not come back through `offer` — the
    /// Shared progress acknowledgements — so the same rule applies there.
    func noteOfferDeadline(_ action: PreparedReplacementAction, sentAt: ContinuousClock.Instant) {
        noteOfferDeadline(action, deadline: PreparedReversibleDeadline.localDeadline(
            sentAt: sentAt, expiresInMs: action.expiresInMs))
    }

    private func noteOfferDeadline(_ action: PreparedReplacementAction, deadline: ContinuousClock.Instant?) {
        // Same staging, still reversible — which includes the hidden alignment
        // of a switch that has exposed nothing yet. A deadline for another
        // `action_id`, or for a staging already exposed, is not this one's.
        guard let deadline, ledger.active?.actionId == action.actionId, !exposing else { return }
        reversibleDeadline = PreparedReversibleDeadline.earlier(reversibleDeadline, deadline)
    }

    /// Whether the live staging's offer deadline has lapsed while it is still
    /// reversible. Pure: the caller decides what to do.
    func reversibleDeadlineElapsed() -> Bool {
        guard ledger.hasActivePreparation, !ledger.isSwitching, let reversibleDeadline else { return false }
        return deadlineNow() >= reversibleDeadline
    }

    /// The same question for a named staging whose commit is running but has
    /// not yet exposed anything — the host's last reversible point. Keyed by
    /// `action_id`, so a stale check for an older staging answers false.
    func reversibleDeadlineElapsed(for action: PreparedReplacementAction) -> Bool {
        guard ledger.active?.actionId == action.actionId, let reversibleDeadline else { return false }
        return deadlineNow() >= reversibleDeadline
    }

    /// The host is about to expose this staging: its last reversible check has
    /// passed, and nothing suspends between the two.
    func noteExposing(_ action: PreparedReplacementAction) {
        guard ledger.isSwitching, ledger.active?.actionId == action.actionId else { return }
        exposing = true
    }

    /// Milliseconds left on the live staging's offer deadline, or nil when it
    /// has none or is no longer reversible. A wait in the reversible phase is
    /// bounded by this as well as by its own bound.
    func reversibleDeadlineRemainingMs() -> Int? {
        guard ledger.hasActivePreparation, !ledger.isSwitching, let reversibleDeadline else { return nil }
        return PreparedReversibleDeadline.remainingMs(until: reversibleDeadline, now: deadlineNow())
    }

    /// The recheck every staging step makes before it is dispatched, and the
    /// one a resume makes: if the offer deadline has lapsed while the staging
    /// is still reversible, withdraw it as `failed` and take the ordinary
    /// fallback, exactly as a readiness bound does. Re-reads the phase and the
    /// active staging when it runs, so a check queued before a switch began,
    /// or for a staging since replaced, does nothing.
    @discardableResult
    func expireIfDeadlineElapsed() -> Bool {
        guard let action = ledger.active, reversibleDeadlineElapsed(), let reversibleDeadline else { return false }
        host?.notePreparedDeadlineExpired(action, overdueMs: PreparedReversibleDeadline.remainingMs(
            until: deadlineNow(), now: reversibleDeadline))
        abandon(.failed, settling: action)
        return true
    }

    private func start(_ action: PreparedReplacementAction, filmPositionMs: Int,
                       deadline: ContinuousClock.Instant?) {
        ledger.open(action)
        openedAtMs = now()
        reversibleDeadline = deadline
        // An offer whose budget is already spent — `expires_in_ms: 0` on the
        // replay of a reaped staging, or an answer that arrived late — builds
        // nothing. It is settled `failed` at once.
        if expireIfDeadlineElapsed() { return }
        guard host?.startPreparedSuccessor(action, filmPositionMs: filmPositionMs) == true else {
            // Not being able to start one is the ordinary one-slot outcome, so
            // it takes the ordinary path: settle, free, and change in place.
            abandon(.failed, settling: action)
            return
        }
        host?.preparedSuccessorOwesAnExchange()
    }

    func successorIsMetadataReady() {
        guard ledger.hasActivePreparation, !ledger.isSwitching else { return }
        ledger.noteMetadataReady()
        host?.preparedSuccessorOwesAnExchange()
    }

    func successorIsBuffered(throughMs: Int) {
        guard ledger.hasActivePreparation, !ledger.isSwitching else { return }
        ledger.noteBufferReady(bufferedThroughMs: throughMs)
        host?.preparedSuccessorOwesAnExchange()
    }

    /// A shared offer already paid for the WAN crossing. Its remaining
    /// lease governs metadata, runway and alignment, including while switching.
    /// After exposure the commit can use the reserved part of that same lease.
    /// A legacy peer without expires_in_ms retains the local stage limits.
    func sharedRemainingMs(fallback: Int? = nil, exposed: Bool = false) -> Int {
        guard let reversibleDeadline else { return fallback ?? readinessRemainingMs() ?? 0 }
        let deadline = exposed
            ? reversibleDeadline.advanced(by: .milliseconds(Int64(PreparedReversibleDeadline.commitReserveMs)))
            : reversibleDeadline
        return PreparedReversibleDeadline.remainingMs(until: deadline, now: deadlineNow())
    }

    /// Has the live staging outlived one of its bounds?
    func readinessBoundElapsed() -> Bool {
        guard let openedAtMs, ledger.hasActivePreparation else { return false }
        let elapsed = now() - openedAtMs
        switch ledger.phase {
        case .building:
            return elapsed >= PreparedReplacementBounds.metadataMs
        case .metadataReady, .bufferReady:
            return elapsed >= PreparedReplacementBounds.readinessMs
        case .switching:
            return false
        }
    }

    /// Remaining time on the current stage's original monotonic deadline.
    /// Observation may wake earlier, but it must not restart the 6 s or 12 s
    /// clock when the item publishes another status value.
    func readinessRemainingMs() -> Int? {
        guard let openedAtMs, ledger.hasActivePreparation else { return nil }
        let bound: Int
        switch ledger.phase {
        case .building: bound = PreparedReplacementBounds.metadataMs
        case .metadataReady, .bufferReady: bound = PreparedReplacementBounds.readinessMs
        case .switching: return nil
        }
        return max(0, bound - (now() - openedAtMs))
    }

    /// Give the staging up and take the in-place path instead.
    func abandon(_ reason: PreparedReplacementAbandonment) {
        guard let action = ledger.active, !ledger.isSwitching else { return }
        abandon(reason, settling: action)
    }

    /// Give the staging up without falling back — the viewer already moved on,
    /// so there is nothing left to change to.
    ///
    /// Never during a switch: the commit's own outcome is what settles that
    /// staging, and a viewer command landing mid-switch is applied by the
    /// ordinary path once the switch has resolved.
    func abandonWithoutFallback(_ reason: PreparedReplacementAbandonment) {
        guard let action = ledger.active, !ledger.isSwitching else { return }
        host?.notePreparedSuccessorAbandoned(reason)
        host?.discardPreparedSuccessor()
        ledger.noteAbandoned(action, reason)
        openedAtMs = nil
        reversibleDeadline = nil
        host?.preparedSuccessorOwesAnExchange()
    }

    private func abandon(
        _ reason: PreparedReplacementAbandonment,
        settling action: PreparedReplacementAction
    ) {
        host?.notePreparedSuccessorAbandoned(reason)
        host?.discardPreparedSuccessor()
        ledger.noteAbandoned(action, reason)
        openedAtMs = nil
        reversibleDeadline = nil
        host?.preparedSuccessorOwesAnExchange()
        host?.fallBackToInPlaceReplacement(action)
    }

    /// Switch to the successor and settle it.
    ///
    /// The commit is sent only after the successor's own first qualifying
    /// frame, because the server's CAS moves the playback pointer on it: a
    /// premature commit points the pointer at a session the viewer is not
    /// watching. Three outcomes, and they are genuinely different:
    ///
    /// - **committed** — the switch happened and a frame proved it.
    /// - **refused** — nothing was switched, so the incumbent is untouched and
    ///   this is an `aborted` plus the ordinary in-place change. It says
    ///   nothing about whether a successor could have been primed, so it does
    ///   not stop this playback asking again.
    /// - **switchedWithoutAFrame** — the local item was replaced, but the
    ///   predecessor remains the server's authority because no commit was
    ///   sent. This is a `failed` *and* an ordinary reopen, and the
    ///   interruption is measured.
    ///
    /// The staging is named through every branch. `ledger.active` cannot be
    /// trusted across the await — `.switching` stops anything else opening
    /// one, but the ledger is settled by id either way.
    ///
    /// The offer deadline is checked once more before `.switching` begins —
    /// the coordinator's last reversible point. Past it, the host's own
    /// pre-exposure check may answer `.expiredBeforeExposure`; past exposure,
    /// the deadline no longer applies and settlement decides.
    func commit() async {
        if expireIfDeadlineElapsed() { return }
        guard let action = ledger.active, ledger.noteSwitching(action) else { return }
        let startedAt = now()
        exposing = false
        let outcome = await host?.commitPreparedSuccessor(action) ?? .refused
        exposing = false
        openedAtMs = nil
        let expiredDeadline = reversibleDeadline
        reversibleDeadline = nil
        host?.reportPreparedSeam(outcome)
        switch outcome {
        case .committed(let firstFrameUnixMs):
            ledger.noteCommitted(action, firstFrameUnixMs: firstFrameUnixMs)
            host?.preparedSuccessorOwesAnExchange()
        case .refused:
            host?.notePreparedSuccessorAbandoned(.aborted)
            host?.discardPreparedSuccessor()
            ledger.noteAbandoned(action, .aborted)
            host?.preparedSuccessorOwesAnExchange()
            host?.fallBackToInPlaceReplacement(action)
        case .failedWithoutReopen:
            host?.notePreparedSuccessorAbandoned(.failed)
            host?.discardPreparedSuccessor()
            ledger.noteAbandoned(action, .failed)
            host?.preparedSuccessorOwesAnExchange()
        case .expiredBeforeExposure:
            host?.notePreparedDeadlineExpired(action, overdueMs: expiredDeadline.map {
                PreparedReversibleDeadline.remainingMs(until: deadlineNow(), now: $0)
            } ?? 0)
            host?.notePreparedSuccessorAbandoned(.failed)
            host?.discardPreparedSuccessor()
            ledger.noteAbandoned(action, .failed)
            host?.preparedSuccessorOwesAnExchange()
            host?.fallBackToInPlaceReplacement(action)
        case .switchedWithoutAFrame:
            host?.recordPreparedFallbackInterruption(ms: max(0, now() - startedAt))
            host?.notePreparedSuccessorAbandoned(.failed)
            host?.discardPreparedSuccessor()
            ledger.noteAbandoned(action, .failed)
            host?.preparedSuccessorOwesAnExchange()
            host?.fallBackToInPlaceReplacement(action)
        }
    }

    func acknowledgementDelivered(_ value: ActionAcknowledgement) {
        ledger.acknowledgementDelivered(value)
    }

    /// The player is going away. Anything still live is owed `aborted` before
    /// the reporter stops, and the pipeline is freed either way.
    func playerIsEnding() {
        host?.discardPreparedSuccessor()
        guard ledger.hasActivePreparation else { return }
        ledger.noteAbandoned(.aborted)
        openedAtMs = nil
        reversibleDeadline = nil
        host?.preparedSuccessorOwesAnExchange()
    }
}

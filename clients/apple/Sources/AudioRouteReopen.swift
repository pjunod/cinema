import Foundation

/// The client half of a route change (AUDIO-TRANSPORT-PARITY-PLAN.md §3.5,
/// "Mechanism (decided 2026-12-06)").
///
/// A route change replaces the running session with a typed reopen,
/// `reopen_reason = "route"`, whose `caps` carry the new canonical claim. It
/// is not a failure. Ordering is client-local and lives here, as plain state
/// the controller drives and tests read:
///
/// * Every route notification bumps a monotonic generation; only the
///   generation that is still the newest once the route has been quiet for
///   `quietMs` is evaluated, so an HDMI or Bluetooth burst is one decision.
/// * A decision compares the canonical claim (`Caps.audioSinks(route:)`) with
///   the claim the installed session was created with. Facts that differ only
///   in what the claim does not say never reopen anything.
/// * At most one route reopen is in flight. When it settles — attached, or
///   refused (a lost predecessor CAS answers 409) — the claims are compared
///   again, and a reopen follows only if they still differ.
/// * A refused attempt is not retried for the same installed session and the
///   same claim: only a new session or a new claim can make a second attempt
///   answer differently, and anything else would be a hot loop.
struct AudioRouteReopenState: Equatable {
    /// How long the route has to be quiet before it is read.
    static let quietMs = 750

    private(set) var generation: UInt64 = 0
    private(set) var inFlight: Attempt?
    private var refused: Attempt?

    struct Attempt: Equatable {
        let session: String
        let claim: [AudioSinkClaim]
    }

    /// A route notification arrived; returns the generation a quiet-period
    /// timer must still hold to be evaluated.
    mutating func noteRouteChange() -> UInt64 {
        generation &+= 1
        return generation
    }

    /// Whether a timer armed for `generation` is the newest one: older timers
    /// belong to a burst that has since moved on.
    func isCurrent(_ generation: UInt64) -> Bool { generation == self.generation }

    /// Decide whether to reopen now. Returns the attempt to start (and marks
    /// it in flight), or nil when nothing should happen: no server session,
    /// claims equal, an attempt already running, or this exact attempt was
    /// just refused.
    mutating func decide(
        session: String?,
        installed: [AudioSinkClaim]?,
        current: [AudioSinkClaim]
    ) -> Attempt? {
        guard inFlight == nil,
              let session, let installed,
              Self.differs(installed: installed, current: current)
        else { return nil }
        let attempt = Attempt(session: session, claim: current)
        guard attempt != refused else { return nil }
        inFlight = attempt
        return attempt
    }

    /// The in-flight attempt settled. Returns the follow-up attempt when the
    /// now-current claim still differs from the installed session's.
    mutating func settle(
        attached: Bool,
        session: String?,
        installed: [AudioSinkClaim]?,
        current: [AudioSinkClaim]
    ) -> Attempt? {
        guard let attempt = inFlight else { return nil }
        inFlight = nil
        refused = attached ? nil : attempt
        return decide(session: session, installed: installed, current: current)
    }

    /// Playback ended or moved to another title: nothing in flight survives.
    mutating func reset() {
        inFlight = nil
        refused = nil
    }

    /// The rule a route reopen exists for: the installed session was created
    /// for a different canonical claim than the route now makes.
    static func differs(installed: [AudioSinkClaim], current: [AudioSinkClaim]) -> Bool {
        installed != current
    }
}

/// A direct item has no server predecessor. Its identity lives entirely on
/// the client, including the refusal key. A later attachment can retry.
struct DirectAudioRouteState {
    private var installed: [AudioSinkClaim]?
    private var refused: [AudioSinkClaim]?
    private(set) var inFlight: [AudioSinkClaim]?

    mutating func install(_ claim: [AudioSinkClaim]?) {
        installed = claim
        refused = nil
        inFlight = nil
    }

    mutating func begin(_ claim: [AudioSinkClaim]) -> Bool {
        guard let installed, installed != claim, refused != claim, inFlight == nil else { return false }
        inFlight = claim
        return true
    }

    mutating func finish(refusal: Bool) {
        if refusal { refused = inFlight }
        inFlight = nil
    }
}

/// Only a server-backed predecessor can bind the route request on the wire.
struct RouteReopenTicket: Equatable {
    let previousSessionId: String?
    let requestId: String
    let claim: [AudioSinkClaim]
}

extension DeviceCaps {
    /// This document with its audio claim replaced by `claim`, spelled as the
    /// versioned claim. Video, display and everything else stay as decided.
    func withAudioClaim(_ claim: [AudioSinkClaim]) -> DeviceCaps {
        var caps = self
        caps.audioSinks = claim
        caps.audioSinkVersion = Caps.audioSinkVersion
        return caps
    }
}

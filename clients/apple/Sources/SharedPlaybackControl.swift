import Foundation
import os

/// A local transport command. HLS reports its effect to B afterwards.
enum SharedControlIntent: Equatable {
    case play
    case pause
    case seek(targetMs: Int)
}

/// The renderer facts one exchange reports, read from AVPlayer at send time.
struct SharedRendererSample: Equatable {
    var positionMs: Int
    var bufferedFromMs: Int?
    var bufferedThroughMs: Int
    var playing: Bool
    var downloadBps: Int64? = nil
}

/// The exact control body. `selection` is the frozen raw ask the session was
/// started with (or, for a directed change, the new raw ask) — never the
/// delivered encoder dimensions.
struct SharedControlRequest: Encodable, Equatable {
    let proto: String
    let generation: String
    let controlEpoch: Int
    let clientInstanceId: String
    let sequence: Int
    let demand: PlaybackDemand
    let positionMs: Int
    let bufferedFromMs: Int?
    let bufferedThroughMs: Int
    let playbackRate: Double
    let renderState: RenderState
    let seekTargetMs: Int?
    let selection: SharedPlaybackJSON
    let capabilities: DynamicCapabilities?
    /// The settlement owed a prepared successor, on the predecessor's own
    /// channel. Omitted when nil.
    let acknowledgement: ActionAcknowledgement?
    let supportedActions: [String]

    enum CodingKeys: String, CodingKey {
        case proto = "protocol"
        case generation, controlEpoch, clientInstanceId, sequence, demand, positionMs
        case bufferedFromMs, bufferedThroughMs, playbackRate, renderState, seekTargetMs
        case selection, capabilities, acknowledgement, supportedActions
    }

    /// Sorted keys keep a replay of the same sequence byte-identical.
    func encoded() throws -> Data {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(self)
        guard data.count <= 16_384 else { throw APIError.badURL }
        return data
    }
}

/// What one exchange means for the player.
enum SharedControlOutcome: Equatable {
    /// B accepted exactly this sequence. `preparation` is relayed verbatim;
    /// only a directed change reads it, and absence is never a decline.
    case accepted(preparation: String?)
    /// B accepted exactly this sequence and offers its prepared successor.
    /// Only a channel that declared `shared_prepare_replacement` gets one.
    case offered(SharedPreparedOffer, preparation: String?)
    /// The B session is gone (410, or a terminal answer).
    case ended
    /// A transition or rate refusal the server asked to be retried.
    case retry(afterMs: Int)
    /// Anything else: the change does not happen.
    case refused
}

/// One started shared HLS playback's control lane: B's exact tuple, one stable
/// client identity and one strictly ordered sequence. B's tuple never moves
/// for a shared session, so a refusal naming another owner is not adopted.
///
/// A channel whose capabilities declare dual-player preparation also
/// declares `prepare_replacement` and `shared_prepare_replacement`: it will
/// prime B's successor, settle it on this channel and move its control,
/// status and progress to the successor's B session at commit.
struct SharedControlChannel {
    static let supportedActions = ["terminal"]
    static let sharedPrepareReplacementAction = "shared_prepare_replacement"
    static let preparedActions = ["terminal", PlaybackControl.prepareReplacementAction, sharedPrepareReplacementAction]
    let sessionId: String
    let path: String
    let generation: String
    let controlEpoch: Int
    let clientInstanceId: String
    let capabilities: DynamicCapabilities
    let durationMs: Int?

    init(playback: SharedStartedPlayback, clientInstanceId: String, capabilities: DynamicCapabilities) throws {
        let start = playback.start.response
        _ = try playback.start.validated(playback.context)
        guard let control = start.control, control.isValid,
              control.url == "/api/v1/hls/\(start.sessionId)/control",
              playback.context.sessionId == start.sessionId,
              PlaybackFileContext.canonicalV4(clientInstanceId),
              capabilities.isValid
        else { throw APIError.badURL }
        sessionId = start.sessionId; path = control.url
        generation = control.generation; controlEpoch = control.controlEpoch
        self.clientInstanceId = clientInstanceId; self.capabilities = capabilities
        durationMs = start.durationMs
    }

    /// Whether this channel takes B's prepared successor.
    var prepares: Bool { capabilities.dualPlayerPreparation }

    /// The reporter owns sequencing and replay. B's wire format keeps the
    /// exact raw selection and the narrower list of supported actions.
    func request(_ intent: SharedControlIntent?, sample: SharedRendererSample,
                 selection: SharedPlaybackJSON, sequence: Int = 1, advertise: Bool? = nil,
                 acknowledgement: ActionAcknowledgement? = nil) throws -> SharedControlRequest {
        try SharedPlaybackPlan.validateControlSelection(selection)
        if let acknowledgement { guard prepares, acknowledgement.isValid else { throw APIError.badURL } }
        guard (1...9_007_199_254_740_991).contains(sequence) else { throw APIError.badURL }
        let ceiling = durationMs.map { max(0, min($0, PlaybackControl.maximumMediaMs)) } ?? PlaybackControl.maximumMediaMs
        let position = max(0, min(sample.positionMs, ceiling))
        let through = max(position, min(sample.bufferedThroughMs, ceiling))
        let from = sample.bufferedFromMs.flatMap { value in value >= 0 && value <= position ? value : nil }
        var demand: PlaybackDemand = sample.playing ? .active : .hold
        var render: RenderState = .rendering
        var target: Int?
        switch intent {
        case .play?: demand = .active
        case .pause?: demand = .hold
        case .seek(let ms)?: render = .seeking; target = max(0, min(ms, ceiling))
        case nil: break
        }
        return SharedControlRequest(
            proto: PlaybackControl.protocolName, generation: generation, controlEpoch: controlEpoch,
            clientInstanceId: clientInstanceId, sequence: sequence, demand: demand,
            positionMs: position, bufferedFromMs: from, bufferedThroughMs: through,
            playbackRate: demand == .active ? 1 : 0, renderState: render, seekTargetMs: target,
            selection: selection, capabilities: (advertise ?? (sequence == 1)) ? capabilities : nil,
            acknowledgement: acknowledgement,
            supportedActions: prepares ? Self.preparedActions : Self.supportedActions)
    }

    /// An answer binds only to the request that was sent on this tuple. A
    /// `prepare` binds only on a channel that declared it, and only as the
    /// whole offer decoded from the same answer.
    func accept(_ response: ControlResponse, offer: SharedPreparedOffer? = nil,
                for request: SharedControlRequest) throws -> SharedControlOutcome {
        guard request.generation == generation, request.controlEpoch == controlEpoch,
              response.proto == PlaybackControl.protocolName,
              response.generation == generation,
              response.controlEpoch == controlEpoch,
              response.acceptedSequence == request.sequence
        else { throw ControlProtocolError(reason: "tuple") }
        switch response.action.type {
        case "none", "hold", "retry_resource": return .accepted(preparation: response.delivery?.preparation)
        case "terminal": return .ended
        case PlaybackControl.prepareActionType:
            guard prepares, request.supportedActions == Self.preparedActions, let offer,
                  PreparedReplacementAction(response.action) == offer.action
            else { throw ControlProtocolError(reason: "action") }
            return .offered(offer, preparation: response.delivery?.preparation)
        default: throw ControlProtocolError(reason: "action")
        }
    }

    /// B's closed refusal vocabulary. A transport loss replays the same bytes,
    /// which B answers exactly once accepted.
    static func classify(_ failure: ControlTransportError) -> SharedControlOutcome {
        let delay = max(250, min(failure.retryAfterMs ?? 500, 5_000))
        switch (failure.status, failure.code) {
        case (401?, _), (403?, _), (410?, _): return .ended
        case (503?, "sharing_source_reconnecting"?):
            return .retry(afterMs: max(PlaybackControl.minimumExchangeMs,
                min(failure.retryAfterMs ?? 500, PlaybackControl.maximumExchangeMs)))
        case (425?, "owner_transition"?), (429?, "control_rate_limited"?), (503?, "control_unavailable"?): return .retry(afterMs: delay)
        case (nil, _): return failure.canceled ? .refused : .retry(afterMs: 500)
        default: return .refused
        }
    }
}

/// B's complete direct Start reply: exactly five fields, no control route, no
/// playlist, and a byte URL that is this context's own file alias bound to the
/// returned B session.
struct SharedDirectStart: Equatable {
    static let mimes: Set<String> = ["video/mp4", "video/webm", "video/x-matroska", "video/mp2t",
        "video/x-msvideo", "audio/mp4", "audio/aac", "audio/mpeg", "audio/flac", "audio/ogg", "audio/wav",
        "audio/x-ms-wma", "application/octet-stream"]
    let sessionId: String
    let url: String
    let length: Int64
    let mime: String

    static func decode(_ data: Data, context: PlaybackFileContext) throws -> (start: Self, context: PlaybackFileContext) {
        guard data.count <= 16_384, context.reference != nil, context.sessionId == nil,
              let object = try JSONSerialization.jsonObject(with: data) as? [String: Any],
              Set(object.keys) == ["presentation", "session_id", "url", "length", "mime"],
              object["presentation"] as? String == "direct",
              let session = object["session_id"] as? String, PlaybackFileContext.canonicalV4(session),
              let length = object["length"] as? NSNumber,
              ["s", "i", "l", "q", "Q"].contains(String(cString: length.objCType)),
              (0...9_007_199_254_740_991).contains(length.int64Value),
              let mime = object["mime"] as? String, mimes.contains(mime),
              let url = object["url"] as? String
        else { throw APIError.badURL }
        let bound = try context.withSession(session)
        guard url == (try bound.path("direct")) else { throw APIError.badURL }
        return (Self(sessionId: session, url: url, length: length.int64Value, mime: mime), bound)
    }
}

/// A started shared direct play: the B session owns the byte route; there is
/// no status or control for it, Local or shared.
struct SharedStartedDirect {
    let start: SharedDirectStart
    let context: PlaybackFileContext
    let request: CreateSessionRequest
    func validated() throws -> Self {
        guard context.reference != nil, context.sessionId == start.sessionId,
              start.url == (try context.path("direct")) else { throw APIError.badURL }
        return self
    }
}

/// Either started shared media. Both are B sessions that DELETE ends; only HLS
/// has a playlist, status and control.
enum SharedStartedMedia {
    case hls(SharedStartedPlayback)
    case direct(SharedStartedDirect)
    var sessionId: String {
        switch self { case .hls(let p): return p.start.response.sessionId; case .direct(let d): return d.start.sessionId }
    }
    var context: PlaybackFileContext {
        switch self { case .hls(let p): return p.context; case .direct(let d): return d.context }
    }
    var request: CreateSessionRequest {
        switch self { case .hls(let p): return p.request; case .direct(let d): return d.request }
    }
    var durationMs: Int64? {
        if case .hls(let p) = self { return p.start.response.durationMs.map(Int64.init) }
        return nil
    }
    var isDirect: Bool { if case .direct = self { return true }; return false }
    func validated() throws {
        switch self {
        case .hls(let p):
            _ = try p.start.validated(p.context)
            guard p.context.sessionId == p.start.response.sessionId else { throw APIError.badURL }
        case .direct(let d): _ = try d.validated()
        }
    }
}

/// The viewer's raw ask for a directed change. Nil fields keep the current ask.
struct SharedDirectedChange: Equatable {
    var quality: PlaybackQuality?
    var audioIndex: Int??
    var subtitleIndex: Int??
}

extension SharedPlaybackPlan {
    /// The raw ask this plan's Start carried, in the vocabulary a reopen uses.
    var rawQuality: PlaybackQuality {
        // The same reading `frozenControlSelection` gives the Start's raw ask.
        if request.presentation == "direct" { return .original }
        if request.qualityAuto ?? (request.height == nil) { return .auto }
        if request.copy == true { return .original }
        if let height = request.height, let rung = PlaybackQuality(rawValue: String(height)) { return rung }
        return .auto
    }
    var rawAudioIndex: Int? { request.audio }
    var rawSubtitleIndex: Int? { request.nativeSubtitles == true ? request.subtitle : nil }

    /// The selection the server is asked for on a directed change: the frozen
    /// raw selection with only the changed axes replaced, so an unchanged axis
    /// (an Auto raw height, say) keeps exactly the ask the Start carried.
    func directedSelection(_ change: SharedDirectedChange) throws -> SharedPlaybackJSON {
        guard var object = try frozenControlSelection().object else { throw APIError.badURL }
        if let quality = change.quality, quality != rawQuality {
            switch quality {
            case .auto: object["quality"] = .object(["mode": .string("auto")])
            case .original: object["quality"] = .object(["mode": .string("original")])
            case let rung:
                guard let height = rung.rungHeight, (PlaybackControl.minimumHeight...PlaybackControl.maximumHeight).contains(height)
                else { throw APIError.transport("This Shared quality is outside the control grammar.") }
                object["quality"] = .object(["mode": .string("manual"), "height": .integer(Int64(height))])
            }
        }
        if let audio = change.audioIndex {
            if let audio { guard (0...1024).contains(audio) else { throw APIError.badURL } }
            object["audio_track"] = audio.map { .integer(Int64($0)) } ?? .null
        }
        if let subtitle = change.subtitleIndex {
            if let subtitle, subtitle >= 0 {
                guard (0...1024).contains(subtitle) else { throw APIError.badURL }
                let burn = decision.presentation.subtitles?.first(where: { $0.index == subtitle })?.isNativeHLS == false
                object["subtitle"] = .object(["mode": .string(burn ? "burn" : "native"), "track": .integer(Int64(subtitle))])
            } else {
                object["subtitle"] = .object(["mode": .string("off")])
            }
        }
        let selection = SharedPlaybackJSON.object(object)
        try Self.validateControlSelection(selection)
        return selection
    }

    /// The control grammar's selection: closed keys, bounded values.
    static func validateControlSelection(_ selection: SharedPlaybackJSON) throws {
        guard let object = selection.object,
              Set(object.keys) == ["quality", "audio_track", "audio_offset_ms", "subtitle", "codec", "dynamic_range"],
              let quality = object["quality"]?.object, let mode = quality["mode"]?.string,
              object["audio_offset_ms"] == .integer(0),
              object["codec"] == .string("auto"), object["dynamic_range"] == .string("auto"),
              let subtitle = object["subtitle"]?.object, let subtitleMode = subtitle["mode"]?.string
        else { throw APIError.badURL }
        func bounded(_ value: SharedPlaybackJSON?, _ range: ClosedRange<Int64>) -> Bool {
            if case .integer(let n)? = value { return range.contains(n) }; return false
        }
        let height = Int64(PlaybackControl.minimumHeight)...Int64(PlaybackControl.maximumHeight)
        switch mode {
        case "auto": guard Set(quality.keys).isSubset(of: ["mode", "height"]), quality["height"].map({ bounded($0, height) }) ?? true else { throw APIError.badURL }
        case "original": guard quality.keys.count == 1 else { throw APIError.badURL }
        case "manual": guard quality.keys.count == 2, bounded(quality["height"], height) else { throw APIError.badURL }
        default: throw APIError.badURL
        }
        switch object["audio_track"] { case .null?: break; case let value? where bounded(value, 0...1024): break; default: throw APIError.badURL }
        switch subtitleMode {
        case "off": guard subtitle.keys.count == 1 else { throw APIError.badURL }
        case "native", "burn": guard subtitle.keys.count == 2, bounded(subtitle["track"], 0...1024) else { throw APIError.badURL }
        default: throw APIError.badURL
        }
    }
}

/// Only changes to the delivered recipe need a Receiver answer.
enum SharedControlStep: Equatable {
    case reopen(play: Bool)
    case refused

    /// A directed change never moves the renderer in place: an evaluated
    /// `none` reopens; absence or a refusal changes nothing.
    static func afterChange(_ outcome: SharedControlOutcome, playing: Bool) -> Self {
        switch outcome {
        case .accepted(let preparation): return preparation == "none" ? .reopen(play: playing) : .refused
        case .offered: return .refused
        case .ended: return .refused
        case .retry, .refused: return .refused
        }
    }
}

// MARK: - Prepared successor (B P1/P2)

/// B's prepared successor for a directed change on a shared HLS session: a
/// `prepare` naming only B's successor session, its `/api/v1/hls/{B}/…`
/// playlist and its control bootstrap. Offered only to a channel that declared
/// `shared_prepare_replacement` with dual-player preparation.
struct SharedPreparedOffer: Equatable {
    let action: PreparedReplacementAction
    let control: ControlBootstrap

    /// The same `prepare` in the Local vocabulary, for the reused offer wait.
    /// It carries this answer's `expires_in_ms` too: a projection that copied
    /// selected fields and dropped it would silently remove the deadline.
    var controlAction: ControlAction {
        ControlAction(type: PlaybackControl.prepareActionType, actionId: action.actionId, sessionId: action.sessionId,
                      playlistUrl: action.playlistUrl, mediaOriginMs: action.mediaOriginMs,
                      effectiveSelection: action.effectiveSelection, enhancement: action.enhancement,
                      expiresInMs: action.expiresInMs)
    }

    /// The whole offer, or a protocol error. The successor must be another
    /// canonical B session whose control route is its own, with the shared
    /// VOD cadence and lease every B Start carries.
    static func decode(_ action: ControlAction, raw: Data, predecessor: String) throws -> Self {
        struct Wire: Decodable { struct Action: Decodable { let control: ControlBootstrap? }; let action: Action }
        guard let prepared = PreparedReplacementAction(action),
              PlaybackFileContext.canonicalV4(prepared.sessionId), prepared.sessionId != predecessor,
              PlaybackFileContext.canonicalV4(prepared.actionId),
              let control = (try? PlaybackControl.decoder.decode(Wire.self, from: raw))?.action.control,
              control.isValid, control.url == "/api/v1/hls/\(prepared.sessionId)/control",
              PlaybackFileContext.canonicalV4(control.generation),
              control.nextExchangeMs == 5_000, control.leaseTimeoutMs == 300_000
        else { throw ControlProtocolError(reason: "prepare") }
        return Self(action: prepared, control: control)
    }
}

/// The pure half of the Shared prepared handoff.
enum SharedPreparedHandoff {
    /// What the reused Local offer wait reads off one shared exchange. `nil`
    /// is "nothing yet": a refusal or a retry is not evidence about the change
    /// in either direction, and the wait's own bound handles it.
    static func answer(_ outcome: SharedControlOutcome, sequence: Int) -> PlaybackControlAnswer? {
        switch outcome {
        case .accepted(let preparation):
            return PlaybackControlAnswer(requestSequence: sequence, action: nil, preparation: preparation)
        case .offered(let offer, let preparation):
            return PlaybackControlAnswer(requestSequence: sequence, action: offer.controlAction, preparation: preparation)
        case .ended, .retry, .refused:
            return nil
        }
    }

    /// A progress acknowledgement's answer, routed back to the coordinator
    /// with the instant its request was sent (review F-10). B re-renders the
    /// live staging's `prepare` on that answer with a fresh `expires_in_ms`;
    /// dropping it would leave the first offer's deadline as the only one,
    /// and the same-action shortening rule would never apply on Shared. The
    /// coordinator itself refuses another `action_id`, a staging already
    /// switching, and an answer without the field.
    @MainActor
    static func routeProgressAnswer(_ outcome: SharedControlOutcome, sentAt: ContinuousClock.Instant,
                                    to coordinator: PreparedReplacementCoordinator) {
        guard case .offered(let later, _) = outcome else { return }
        coordinator.noteOfferDeadline(later.action, sentAt: sentAt)
    }

    /// Whether an acknowledgement exchange's answer settled it: B accepted
    /// that exact sequence (a replay of an answered sequence is byte-identical).
    static func settled(_ outcome: SharedControlOutcome) -> Bool {
        switch outcome {
        case .accepted, .offered: return true
        case .ended, .retry, .refused: return false
        }
    }

    /// The create request B built the successor from, mirrored client side:
    /// the predecessor's request with the new selection, a fresh request id,
    /// the sampled position and no lineage fields.
    static func successorRequest(_ base: CreateSessionRequest, selection: SharedPlaybackJSON, positionMs: Int) throws -> CreateSessionRequest {
        try SharedPlaybackPlan.validateControlSelection(selection)
        guard let object = selection.object, let quality = object["quality"]?.object, let mode = quality["mode"]?.string,
              let subtitle = object["subtitle"]?.object else { throw APIError.badURL }
        var request = base
        request.requestId = UUID().uuidString.lowercased()
        request.start = Double(max(0, positionMs)) / 1000
        request.previousSessionId = nil; request.controlSequence = nil; request.reopenReason = nil
        request.intent = nil; request.subtitleBurn = nil
        func integer(_ value: SharedPlaybackJSON?) -> Int? { if case .integer(let n)? = value { return Int(n) }; return nil }
        switch mode {
        case "auto": request.qualityAuto = true; request.copy = nil; request.height = integer(quality["height"])
        case "original": request.qualityAuto = false; request.copy = true; request.height = nil
        default: request.qualityAuto = false; request.copy = false; request.height = integer(quality["height"])
        }
        request.audio = integer(object["audio_track"])
        request.nativeSubtitles = nil; request.subtitle = nil
        if subtitle["mode"]?.string == "burn" { request.subtitleBurn = integer(subtitle["track"]); request.copy = false }
        else if subtitle["mode"]?.string == "native" { request.nativeSubtitles = true; request.subtitle = integer(subtitle["track"]) }
        return request
    }
}

extension SharedPlaybackPlan {
    /// The plan and started playback a committed prepared successor becomes.
    /// Its ask is the directed selection, so the next exchange on the
    /// successor carries exactly the ask B staged it for. Built only from the
    /// offer's own B identities and this player's bound context.
    func adopting(_ offer: SharedPreparedOffer, change: SharedDirectedChange, predecessor: SharedStartedPlayback,
                  positionMs: Int) throws -> (plan: SharedPlaybackPlan, playback: SharedStartedPlayback) {
        let selection = try directedSelection(change)
        let request = try SharedPreparedHandoff.successorRequest(self.request, selection: selection, positionMs: positionMs)
        let session = offer.action.sessionId
        var wire: [String: Any] = [
            "session_id": session, "playlist_url": offer.action.playlistUrl, "vod": false,
            "start_seconds": request.start ?? 0, "media_origin_ms": offer.action.mediaOriginMs,
            "control": ["protocol": offer.control.proto, "url": offer.control.url, "generation": offer.control.generation,
                        "control_epoch": offer.control.controlEpoch, "next_exchange_ms": offer.control.nextExchangeMs,
                        "lease_timeout_ms": offer.control.leaseTimeoutMs],
        ]
        if let duration = predecessor.start.response.durationMs { wire["duration_ms"] = duration }
        if offer.action.effectiveSelection.height > 0 { wire["height"] = offer.action.effectiveSelection.height }
        let start = try SharedStart.decode(JSONSerialization.data(withJSONObject: wire))
        let context = try predecessor.context.withSession(session)
        _ = try start.validated(context)
        let playback = SharedStartedPlayback(start: start, context: context, request: request)
        let subject = SharedPlaybackSubject(context: self.subject.context, title: self.subject.title,
                                            resumeMs: Int64(max(0, positionMs)), watchSequence: self.subject.watchSequence)
        return (try SharedPlaybackPlan(adopting: self, subject: subject, request: request), playback)
    }

    /// A successor B already planned: the decision and caps stay the
    /// predecessor's (the same file and device), the request is the one B
    /// started. The Start guards still hold: VOD, no lineage, no burn, the
    /// same caps, context and player playback id.
    init(adopting predecessor: SharedPlaybackPlan, subject: SharedPlaybackSubject, request: CreateSessionRequest) throws {
        try subject.validate()
        guard request.presentation == "vod", request.intent == nil, request.previousSessionId == nil,
              request.controlSequence == nil, request.reopenReason == nil,
              request.caps == predecessor.caps,
              request.playbackId == predecessor.request.playbackId, subject.context == predecessor.subject.context
        else { throw APIError.transport("This Shared successor does not match its player.") }
        self.subject = subject; decision = predecessor.decision; caps = predecessor.caps; self.request = request
    }
}

/// The receiver's control channel is an adapter for the same ordered reporter
/// that drives local titles. Regular snapshots, directed changes and settlement
/// all occupy one sequence space. Only B can supply the signed successor tuple.
@MainActor
final class SharedControlSource {
    typealias Answer = (sequence: Int, outcome: SharedControlOutcome, sentAt: ContinuousClock.Instant)

    private let channel: SharedControlChannel
    private let playback: SharedStartedPlayback
    private let client: SharedDecisionClient
    private let frozen: SharedPlaybackJSON
    private let frozenTyped: ClientSelection
    private let owner: PlaybackControlCaptureOwner
    private let latest = OSAllocatedUnfairLock<PlaybackControlCapture?>(initialState: nil)
    private var reporter: PlaybackControlReporter?
    private var revision = 0
    private var intent = 0
    private var selection: SharedPlaybackJSON
    private var acknowledgement: ActionAcknowledgement?
    private var sent: SharedControlRequest?
    private var answer: (Int, SharedControlOutcome)?
    private var awaiting: AsyncStream<Answer>.Continuation?
    var waitingForChange: Bool { awaiting != nil }
    private var seekTarget: Int?
    private let observe: () -> SharedRendererSample?
    private let connection: (Bool) -> Void
    private let terminal: () -> Void
    private(set) var established = false

    init(channel: SharedControlChannel, playback: SharedStartedPlayback, client: SharedDecisionClient,
         plan: SharedPlaybackPlan, observe: @escaping () -> SharedRendererSample?,
         connection: @escaping (Bool) -> Void, terminal: @escaping () -> Void) throws {
        self.channel = channel
        self.playback = playback
        self.client = client
        self.observe = observe
        self.connection = connection
        self.terminal = terminal
        frozen = try plan.frozenControlSelection()
        selection = frozen
        frozenTyped = try PlaybackControl.decoder.decode(ClientSelection.self, from: JSONEncoder().encode(frozen))
        owner = PlaybackControlCaptureOwner(lifecycleId: channel.clientInstanceId, attachmentGeneration: 1)
        guard let bootstrap = playback.start.response.control,
              let reporter = PlaybackControlReporter(
                bootstrap: bootstrap, clientInstanceId: channel.clientInstanceId, owner: owner,
                capture: { [latest] in latest.withLock { $0 } },
                send: { [weak self] path, request in
                    guard let self else { throw CancellationError() }
                    return try await self.send(path, request)
                },
                sleep: { ms, _ in try await Task.sleep(for: .milliseconds(ms)) },
                now: { Int(ProcessInfo.processInfo.systemUptime * 1_000) },
                onExchange: { [weak self] exchange in
                    Task { @MainActor in self?.received(exchange) }
                }) else { throw APIError.badURL }
        self.reporter = reporter
        publish()
        Task { await reporter.start() }
    }

    func stop() {
        awaiting?.finish()
        awaiting = nil
        latest.withLock { $0 = nil }
        if let reporter { Task { await reporter.stop() } }
        reporter = nil
    }

    func transportChanged(_ command: SharedControlIntent) {
        if case .seek(let target) = command { seekTarget = max(0, target) }
        else { seekTarget = nil }
        intent += 1
        publish(urgent: true)
    }

    func publish(urgent: Bool = false) {
        guard let reporter, let sample = observe() else { return }
        let typed: ClientSelection
        if selection == frozen { typed = frozenTyped }
        else {
            guard let changed = try? PlaybackControl.decoder.decode(ClientSelection.self, from: JSONEncoder().encode(selection))
            else { return }
            typed = changed
        }
        let ceiling = channel.durationMs ?? PlaybackControl.maximumMediaMs
        let position = min(ceiling, max(0, sample.positionMs))
        let snapshot = PlaybackControlSnapshot(
            demand: sample.playing ? .active : .hold, positionMs: position,
            bufferedFromMs: sample.bufferedFromMs.map { min(position, $0) },
            bufferedThroughMs: max(position, min(ceiling, sample.bufferedThroughMs)),
            playbackRate: sample.playing ? 1 : 0, renderState: seekTarget == nil ? .rendering : .seeking,
            seekTargetMs: seekTarget.map { min(ceiling, $0) }, observedDownloadBps: sample.downloadBps,
            selection: typed, capabilities: channel.capabilities, observation: nil, acknowledgement: acknowledgement)
        guard snapshot.isValid else { awaiting?.finish(); return }
        revision += 1
        let capture = PlaybackControlCapture(snapshot: snapshot, intentGeneration: intent, owner: owner, sourceRevision: revision)
        latest.withLock { $0 = capture }
        if urgent { Task { await reporter.notifyUrgently(capture) } }
    }

    /// The one operation owner waits for its own answer, never a heartbeat
    /// already in flight or the replay of an earlier request.
    func exchange(_ selection: SharedPlaybackJSON, ack: ActionAcknowledgement? = nil,
                  boundMs: Int = PreparedOfferWait.boundMs) async throws -> Answer {
        guard let reporter, !(await reporter.stopped), self.reporter === reporter, awaiting == nil else { throw CancellationError() }
        try SharedPlaybackPlan.validateControlSelection(selection)
        self.selection = selection
        acknowledgement = ack
        intent += 1
        let (answers, continuation) = AsyncStream<Answer>.makeStream()
        awaiting = continuation
        // Bound only the viewer's wait. The reporter retains its immutable
        // replay and pacing if the connection outlives this preparation.
        let expiry = Task {
            do { try await Task.sleep(for: .milliseconds(max(0, boundMs))) }
            catch { return }
            continuation.finish()
        }
        defer {
            expiry.cancel()
            continuation.finish()
            awaiting = nil
            acknowledgement = nil
            publish()
        }
        publish(urgent: true)
        for await answer in answers { return answer }
        if !Task.isCancelled, self.reporter != nil, self.selection == selection {
            throw URLError(.timedOut)
        }
        throw CancellationError()
    }

    func interruptChange() {
        awaiting?.finish()
        selection = frozen
        acknowledgement = nil
    }

    func restore() {
        selection = frozen
        acknowledgement = nil
        intent += 1
        publish(urgent: true)
    }

    /// Use the captured ask, including when an older command reaches the
    /// sender after a newer viewer action. Never relabel a queued snapshot.
    private func wireSelection(_ captured: ClientSelection) throws -> SharedPlaybackJSON {
        if captured == frozenTyped { return frozen }
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        var fields = try JSONDecoder().decode(SharedPlaybackJSON.self, from: encoder.encode(captured)).object ?? [:]
        if captured.audioTrack == nil { fields["audio_track"] = .null }
        if captured.quality == frozenTyped.quality { fields["quality"] = frozen.object?["quality"] }
        let value = SharedPlaybackJSON.object(fields)
        try SharedPlaybackPlan.validateControlSelection(value)
        return value
    }

    private func send(_ path: String, _ request: ControlRequest) async throws -> ControlResponse {
        guard reporter != nil, path == channel.path else { throw CancellationError() }
        let wire: SharedControlRequest
        if let sent, sent.sequence == request.sequence {
            wire = sent
        } else {
            // Auto may carry a raw height, and audio_track:null is significant.
            // Local's typed selection alone cannot round-trip those two fields.
            let sample = SharedRendererSample(positionMs: request.positionMs,
                bufferedFromMs: request.bufferedFromMs, bufferedThroughMs: request.bufferedThroughMs,
                playing: request.demand == .active, downloadBps: request.observedDownloadBps)
            wire = try channel.request(request.seekTargetMs.map { .seek(targetMs: $0) }, sample: sample,
                selection: wireSelection(request.selection), sequence: request.sequence,
                advertise: request.capabilities != nil, acknowledgement: request.acknowledgement)
            sent = wire
        }
        do {
            let result = try await client.report(playback: playback, channel: channel, request: wire)
            guard reporter != nil else { throw CancellationError() }
            answer = (request.sequence, result.outcome)
            return result.response
        } catch let failure as ControlTransportError {
            guard reporter != nil else { throw CancellationError() }
            let outcome = SharedControlChannel.classify(failure)
            answer = (request.sequence, outcome)
            if case .ended = outcome { terminal(); throw failure }
            if failure.code == "sharing_source_reconnecting" { connection(true) }
            // B owns the tuple permanently. Never let the local reporter
            // adopt a Source owner or retire the cadence on a refused change.
            if case .retry(let delay) = outcome {
                throw ControlTransportError(status: 503, code: "control_unavailable", retryAfterMs: delay)
            }
            // A refusal is definitive for this particular ask, not for
            // the media. Surface it to the caller, never adopt another B.
            throw ControlAskDeclined()
        }
    }

    private func received(_ exchange: PlaybackControlReporter.Exchange) {
        guard reporter != nil else { return }
        let seq = exchange.request.sequence
        let outcome = answer.flatMap { $0.0 == seq ? $0.1 : nil } ?? .refused
        if exchange.response != nil {
            established = true
            connection(false)
            if case .ended = outcome { terminal(); return }
        }
        if exchange.failure?.hasPrefix("protocol:") == true { awaiting?.finish(); return }
        // A lost reply belongs to the reporter. It replays the exact bytes
        // and honours Retry-After before signalling completion to this ask.
        if exchange.response == nil, exchange.failure != "declined" { return }
        guard exchange.intentGeneration == intent else { return }
        if exchange.response != nil, seekTarget != nil { seekTarget = nil; publish() }
        awaiting?.yield((seq, outcome, exchange.sentAt))
    }
}

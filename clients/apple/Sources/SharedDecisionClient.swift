import Foundation

/// Authenticated B decisions preserve Source identity and never acquire media authority.
struct SharedDecisionClient {
    private let origin: String
    private let token: String
    private let generation: UInt64
    private let configuration: URLSessionConfiguration
    init() throws { try self.init(configuration: .ephemeral) }
    #if DEBUG
    init(testConfiguration: URLSessionConfiguration) throws { try self.init(configuration: testConfiguration) }
    #endif
    private init(configuration: URLSessionConfiguration) throws {
        let auth = Session.shared.playbackAuthorization
        guard Session.canonicalOrigin(auth.origin) != nil, let token = auth.token, !token.isEmpty else { throw APIError.badURL }
        origin = auth.origin; self.token = token; generation = auth.generation; self.configuration = configuration.copy() as! URLSessionConfiguration
    }
    private func requireCurrent() throws {
        let current = Session.shared.playbackAuthorization
        guard Session.shared.isSameServer(origin), current.token == token, current.generation == generation else { throw APIError.badURL }
    }
    private func authorize(_ request: inout URLRequest) throws {
        let current = Session.shared.readAfterAuthorization
        guard Session.shared.isSameServer(origin), current.token == token, current.generation == generation else { throw APIError.badURL }
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        ReadAfterHTTP.bind(current, to: &request)
    }
    /// The committed-caption adapter can issue only GETs under the signed
    /// Shared subject. It cannot enter a Local file or produce Source work.
    func captions(context: PlaybackFileContext, resource: String, query: [URLQueryItem] = [], maximumBytes: Int = 65_536) async throws -> Data {
        try requireCurrent()
        guard context.reference != nil, resource == "captions" || resource.hasPrefix("captions/"),
              (1...65_536).contains(maximumBytes), let url = URL(string: origin + (try context.path(resource,query: query))) else { throw APIError.badURL }
        var request = URLRequest(url:url); request.httpMethod = "GET"; request.timeoutInterval = 30
        request.cachePolicy = .reloadIgnoringLocalCacheData
        try authorize(&request)
        let data = try await SharedDecisionReadOperation(request: request, configuration: configuration,
            maxBytes: maximumBytes, current: { try requireCurrent(); _ = try context.path(resource,query: query) }).read()
        try requireCurrent(); try Task.checkCancellation()
        return data
    }

    /// The Source's Level 5 active-area timeline through B, under the same
    /// signed subject as published captions. B applies `If-None-Match`
    /// itself and relays the Source's `202` and typed `404`.
    func dvActiveArea(context: PlaybackFileContext, ifNoneMatch: String?) async throws -> DVActiveAreaFetch {
        try requireCurrent()
        let resource = "dv/active-area.json"
        guard context.reference != nil, let url = URL(string: origin + (try context.path(resource))) else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = "GET"; request.timeoutInterval = 30
        request.cachePolicy = .reloadIgnoringLocalCacheData
        if let ifNoneMatch { request.setValue(ifNoneMatch, forHTTPHeaderField: "If-None-Match") }
        try authorize(&request)
        let response: SharedDecisionHTTPResponse
        do {
            response = try await SharedDecisionReadOperation(request: request, configuration: configuration,
                statuses: [200, 202, 304], maxBytes: DVActiveAreaTimeline.maximumBytes, allowEmpty: true, typedRefusals: true,
                current: { try requireCurrent(); _ = try context.path(resource) }).readResponse()
        } catch let error as APIError where error.httpStatus == 404 && error.refusalCode != nil {
            try requireCurrent()
            return try DVActiveAreaFetch.read(status: 404, data: Data(), refusalCode: error.refusalCode)
        }
        try requireCurrent(); try Task.checkCancellation()
        return try DVActiveAreaFetch.read(status: response.status, data: response.data)
    }

    func decision(context: PlaybackFileContext, selection: PrePlaySelection = .none,
                  quality: PlaybackQuality = .auto, audioOffsetMs: Int = 0,
                  presentationTarget: PresentationTarget? = nil,
                  displayPeak: HDRDisplayPeak,
                  admittedDisplay: DisplayCaps? = nil) async throws -> (decision: SharedDecision, caps: DeviceCaps) {
        var document = Caps.snapshot(displayPeak: displayPeak).document
        document.display.presentationTarget = presentationTarget
        // A reopen of the same playback keeps the peak its first decision admitted.
        document.display = document.display.withPeak(from: admittedDisplay)
        return try await execute(context: context, caps: document,
            query: quality.decisionQueryItems + selection.queryItems + [URLQueryItem(name: "audio_offset_ms", value: String(audioOffsetMs))])
    }
    /// Authenticated initial Start only. Local recovery/control fields are never
    /// erased or forwarded to Source as a guessed predecessor identity.
    func start(context: PlaybackFileContext, request body: CreateSessionRequest) async throws -> SharedStartedPlayback {
        guard body.presentation == "vod", case .hls(let playback) = try await startMedia(context: context, request: body)
        else { throw APIError.badURL }
        return playback
    }
    /// The same initial Start for either presentation. `direct` answers B's
    /// closed five-field direct reply; `vod` the ordinary HLS envelope. A reply
    /// of the other kind is refused.
    func startMedia(context: PlaybackFileContext, request body: CreateSessionRequest) async throws -> SharedStartedMedia {
        try Task.checkCancellation(); try requireCurrent()
        guard let reference = context.reference, let revision = context.revision,
              context.sessionId == nil, (context.lifecycleGeneration ?? 0) > 0
        else { throw APIError.badURL }
        try context.validateSharedReference(reference, file: context.sourceFileId, revision: revision)
        guard body.intent == nil, body.previousSessionId == nil, body.controlSequence == nil,
              body.reopenReason == nil
        else { throw APIError.transport("This Shared playback change is not available yet.") }
        let direct = body.presentation == "direct"
        if direct {
            guard body.copy == nil, body.height == nil, body.nativeSubtitles == nil, body.subtitle == nil,
                  body.aac == nil, body.blockBudgetSecs == nil, body.subtitleBurn == nil, body.hdr10 != true
            else { throw APIError.transport("This Shared direct play is not available.") }
        }
        guard body.caps?.v == 2, body.presentation == "vod" || direct, !body.playbackId.isEmpty,
              body.playbackId.utf8.count <= 128,
              !body.playbackId.unicodeScalars.contains(where: { $0.value < 32 || $0.value == 127 }),
              let requestID = body.requestId,
              PlaybackFileContext.matches(requestID, "^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
        else { throw APIError.badURL }
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let encoded = try encoder.encode(body); guard encoded.count <= 24_576 else { throw APIError.badURL }
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let retained = try decoder.decode(CreateSessionRequest.self, from: encoded)
        guard let url = URL(string: origin + (try context.path("hls/sessions"))) else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = "POST"; request.httpBody = encoded; request.timeoutInterval = 310
        try authorize(&request); request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if let remaining = PlaybackStartupRequestContext.remainingMs {
            request.setValue(String(max(0, remaining)), forHTTPHeaderField: "X-Plurx-Startup-Remaining-Ms")
        }
        let data = try await SharedDecisionReadOperation(request: request, configuration: configuration, typedRefusals: true,
                                                         observed: DiagnosticRequest(request, generation: generation)) {
            try requireCurrent(); _ = try context.path("hls/sessions")
        }.read()
        try Task.checkCancellation(); try requireCurrent()
        if direct {
            let (start, bound) = try SharedDirectStart.decode(data, context: context)
            return .direct(try SharedStartedDirect(start: start, context: bound, request: retained).validated())
        }
        return .hls(try SharedStart.decode(data).bindInitial(context, request: retained))
    }
    /// The B byte route for a direct play. It carries no account header: the
    /// signed file alias and the bound B session are the whole authority.
    func directURL(_ direct: SharedStartedDirect) throws -> URL {
        try requireCurrent(); _ = try direct.validated()
        guard let reference = direct.context.reference, let revision = direct.context.revision,
              let url = URL(string: origin + direct.start.url) else { throw APIError.badURL }
        try direct.context.validateSharedReference(reference, file: direct.context.sourceFileId, revision: revision)
        return url
    }
    /// Whether B no longer knows this direct session (404, or 410). Asked only
    /// after the renderer failed to read it; a HEAD opens no body.
    func directSessionGone(_ direct: SharedStartedDirect) async throws -> Bool {
        var request = URLRequest(url: try directURL(direct)); request.httpMethod = "HEAD"; request.timeoutInterval = 10
        let response = try await SharedDecisionReadOperation(request: request, configuration: configuration,
            statuses: [200, 206, 404, 410, 416], maxBytes: 16_384, allowEmpty: true, current: requireCurrent).readResponse()
        try requireCurrent()
        return response.status == 404 || response.status == 410
    }
    /// One current-rendition exchange on B's exact tuple. A refusal is
    /// classified from B's closed body; nothing here adopts another owner.
    func control(playback: SharedStartedPlayback, channel: SharedControlChannel,
                 request control: SharedControlRequest) async throws -> SharedControlOutcome {
        do {
            return try await report(playback: playback, channel: channel, request: control).outcome
        } catch let failure as ControlTransportError {
            return SharedControlChannel.classify(failure)
        }
    }

    /// Keep both the normal reporter's validated response and the shared
    /// successor bootstrap from the same bytes. B never changes owner.
    func report(playback: SharedStartedPlayback, channel: SharedControlChannel,
                request control: SharedControlRequest) async throws -> (response: ControlResponse, outcome: SharedControlOutcome) {
        _ = try playlistURL(playback: playback)
        guard channel.sessionId == playback.start.response.sessionId, control.generation == channel.generation,
              control.controlEpoch == channel.controlEpoch, control.clientInstanceId == channel.clientInstanceId,
              let url = URL(string: origin + channel.path) else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = "POST"; request.httpBody = try control.encoded(); request.timeoutInterval = 10
        try authorize(&request); request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let response: SharedDecisionHTTPResponse
        do {
            response = try await SharedDecisionReadOperation(request: request, configuration: configuration,
                statuses: [200, 400, 404, 409, 410, 422, 425, 429, 503], maxBytes: 16_384, allowEmpty: true) {
                _ = try playlistURL(playback: playback)
            }.readResponse()
        } catch APIError.http(let status) {
            throw ControlTransportError(status: status, code: nil)
        } catch is CancellationError {
            throw CancellationError()
        } catch let error as URLError {
            throw ControlTransportError(status: nil, code: nil, canceled: error.code == .cancelled)
        }
        try requireCurrent(); try Task.checkCancellation()
        guard response.status == 200 else {
            throw response.controlFailure
        }
        let answer: ControlResponse
        do { answer = try PlaybackControl.decoder.decode(ControlResponse.self, from: response.data) }
        catch { throw ControlProtocolError(reason: "body") }
        // A `prepare` is the whole offer from this same answer, including the
        // successor's control bootstrap the Local action type does not model.
        let offer = answer.action.type == PlaybackControl.prepareActionType && channel.prepares
            ? try SharedPreparedOffer.decode(answer.action, raw: response.data, predecessor: channel.sessionId) : nil
        return (answer, try channel.accept(answer, offer: offer, for: control))
    }
    func playlistURL(playback: SharedStartedPlayback) throws -> URL {
        try requireCurrent(); _ = try playback.start.validated(playback.context)
        guard let reference = playback.context.reference, let revision = playback.context.revision,
              playback.context.sessionId == playback.start.response.sessionId else { throw APIError.badURL }
        try playback.context.validateSharedReference(reference, file: playback.context.sourceFileId, revision: revision)
        guard let url = URL(string: origin + playback.start.response.playlistUrl) else { throw APIError.badURL }
        return url
    }
    func status(playback: SharedStartedPlayback) async throws -> SharedPlaybackStatus {
        _ = try playlistURL(playback: playback)
        guard let url = URL(string: origin + "/api/v1/hls/\(playback.start.response.sessionId)/status") else { throw APIError.badURL }
        var request = URLRequest(url: url); request.timeoutInterval = 10
        try authorize(&request)
        let response: SharedDecisionHTTPResponse
        do {
            response = try await SharedDecisionReadOperation(request: request, configuration: configuration,
                statuses: [200, 404, 410, 429, 503], maxBytes: 65_536, allowEmpty: true) {
                _ = try playlistURL(playback: playback)
            }.readResponse()
        } catch APIError.http(let status) {
            throw ControlTransportError(status: status, code: nil)
        }
        try requireCurrent()
        guard response.status == 200 else { throw response.controlFailure }
        return try SharedPlaybackStatus.decode(response.data, playback: playback)
    }
    /// Best-effort B End. A successful HTTP reply is never physical settlement
    /// evidence; the server's actual owner retains that obligation.
    func end(playback: SharedStartedPlayback) async throws { try await end(media: .hls(playback)) }
    /// DELETE ends either shared presentation through B's one retirement owner.
    func end(media: SharedStartedMedia) async throws {
        try requireCurrent(); try media.validated()
        if case .hls(let playback) = media { _ = try playlistURL(playback: playback) }
        guard let url = URL(string: origin + "/api/v1/hls/\(media.sessionId)") else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = "DELETE"; request.timeoutInterval = 10
        try authorize(&request)
        _ = try await SharedDecisionReadOperation(request: request, configuration: configuration, statuses: [200, 202, 204], maxBytes: 16_384, allowEmpty: true, current: requireCurrent).readResponse()
    }
    /// One bounded account/Source/epoch/item watch order across imports.
    /// Busy callers skip a beat; a conflict always triggers a fresh read before
    /// a later new beat, never a replay of the stale position with a new number.
    @MainActor
    func orderedProgress(playback: SharedStartedPlayback, initialWatchSequence: Int64,
                         positionMs: Int64, durationMs: Int64?, watched: Bool = false) async throws -> SharedProgressResult? {
        try await orderedProgress(media: .hls(playback), initialWatchSequence: initialWatchSequence,
                                  positionMs: positionMs, durationMs: durationMs, watched: watched)
    }
    /// The same ordered watch order for either presentation. It is keyed by
    /// the Source item, so a reopen's new B session continues the sequence.
    @MainActor
    func orderedProgress(media playback: SharedStartedMedia, initialWatchSequence: Int64,
                         positionMs: Int64, durationMs: Int64?, watched: Bool = false) async throws -> SharedProgressResult? {
        try requireCurrent()
        guard let reference = playback.context.reference, let revision = playback.context.revision else { throw APIError.badURL }
        try playback.context.validateSharedReference(reference, file: playback.context.sourceFileId, revision: revision)
        try playback.validated()
        let account = SharedProgressAccount(origin: origin, token: token, generation: generation)
        let key = SharedProgressKey(server: reference.serverId, epoch: reference.catalogueEpoch, item: reference.itemId)
        let registry = Self.progressRegistry
        if registry.account != account { registry.account = account; registry.entries.removeAll() }
        guard registry.active < 4 else { return nil }
        if registry.entries[key] == nil {
            if registry.entries.count >= 256 {
                guard let victim = registry.entries.filter({ !$0.value.busy && $0.value.order.pending == nil }).min(by: { $0.value.lastUse < $1.value.lastUse })?.key else { return nil }
                registry.entries.removeValue(forKey: victim)
            }
            registry.entries[key] = SharedProgressEntry(order: try SharedProgressOrder(sequence: initialWatchSequence))
        }
        let entry = registry.entries[key]!
        guard !entry.busy else { return nil }
        entry.busy = true; registry.active += 1; registry.serial += 1; entry.lastUse = registry.serial
        defer { entry.busy = false; registry.active -= 1 }
        if entry.order.needsResync || entry.order.pending.map({ $0.sessionId != playback.context.sessionId }) == true {
            let expected = Session.shared.playbackAuthorization
            let data = try await Self.detail(reference: reference, transport: ServerTrust.session(configuration: configuration), expected: expected)
            try requireCurrent()
            let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
            let detail = try decoder.decode(SharedLibraryDetail.self, from: data); try detail.validate(expected: reference)
            guard detail.lifecycleGeneration == playback.context.lifecycleGeneration else { throw APIError.badURL }
            let fresh = detail.watch?.sequence ?? 0
            if !entry.order.needsResync { entry.order = try SharedProgressOrder(sequence: max(entry.order.sequence, fresh)) }
            else { try entry.order.resync(freshAuthorizedSequence: fresh) }
        }
        let beat = try entry.order.beat(sessionId: playback.sessionId, positionMs: positionMs, durationMs: durationMs, watched: watched)
        let result = try await progress(media: playback, beat: beat)
        try requireCurrent(); try entry.order.complete(beat, result: result)
        if result == .acknowledged && (beat.positionMs != positionMs || beat.durationMs != durationMs || beat.watched != watched) { return .previousBeatAcknowledged }
        return result
    }
    @MainActor private static let progressRegistry = SharedProgressRegistry()
    /// Exact B session beat only. The caller retains it on an uncertain send
    /// and obtains fresh authorized detail/watch state after a typed conflict.
    func progress(playback: SharedStartedPlayback, beat: SharedProgressBeat) async throws -> SharedProgressResult {
        try await progress(media: .hls(playback), beat: beat)
    }
    func progress(media playback: SharedStartedMedia, beat: SharedProgressBeat) async throws -> SharedProgressResult {
        try Task.checkCancellation(); try requireCurrent(); try beat.validate()
        let context = playback.context
        guard let reference = context.reference, context.sessionId == beat.sessionId,
              playback.sessionId == beat.sessionId,
              let revision = context.revision else { throw APIError.badURL }
        try context.validateSharedReference(reference, file: context.sourceFileId, revision: revision)
        try playback.validated()
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase; encoder.outputFormatting = [.sortedKeys]
        let bytes = try encoder.encode(beat)
        guard bytes.count <= 1024, let url = URL(string: origin + "/api/v1/shared/imports/\(reference.importId)/items/\(reference.itemId)/progress") else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = "POST"; request.httpBody = bytes; request.timeoutInterval = 10
        try authorize(&request); request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let response = try await SharedDecisionReadOperation(request: request, configuration: configuration, statuses: [200, 409], maxBytes: 16_384, current: requireCurrent).readResponse()
        try requireCurrent(); try Task.checkCancellation()
        if response.status == 200 {
            guard try JSONDecoder().decode(SharedPlaybackJSON.self, from: response.data).object != nil else { throw APIError.badURL }
            return .acknowledged
        }
        struct Refusal: Decodable { let code: String; let currentSequence: Int64? }
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let refusal = try decoder.decode(Refusal.self, from: response.data)
        guard ["sharing_progress_stale", "sharing_progress_conflict"].contains(refusal.code),
              refusal.currentSequence.map({ (0...9_007_199_254_740_991).contains($0) }) ?? true else { throw APIError.badURL }
        return .resyncRequired(currentSequence: refusal.currentSequence)
    }
    #if DEBUG
    func decisionForTest(context: PlaybackFileContext, caps: DeviceCaps, query: [URLQueryItem] = []) async throws -> (decision: SharedDecision, caps: DeviceCaps) {
        try await execute(context: context, caps: caps, query: query)
    }
    #endif
    private func execute(context: PlaybackFileContext, caps: DeviceCaps, query: [URLQueryItem]) async throws -> (decision: SharedDecision, caps: DeviceCaps) {
        try Task.checkCancellation(); try requireCurrent()
        guard let reference = context.reference, let revision = context.revision,
              let lifecycle = context.lifecycleGeneration, lifecycle > 0, caps.v == 2 else { throw APIError.badURL }
        try context.validateSharedReference(reference, file: context.sourceFileId, revision: revision)
        guard Set(query.map(\.name)).count == query.count else { throw APIError.badURL }
        for field in query {
            guard let text = field.value else { throw APIError.badURL }
            let integer = Int(text)
            let canonical = integer.map { String($0) == text } ?? false
            switch field.name {
            case "force": guard ["auto", "original", "transcode"].contains(text) else { throw APIError.badURL }
            case "audio": guard canonical, (0...4095).contains(integer!) else { throw APIError.badURL }
            case "subtitle": guard canonical, (-1...4095).contains(integer!) else { throw APIError.badURL }
            case "audio_offset_ms": guard canonical, (-15000...15000).contains(integer!) else { throw APIError.badURL }
            default: throw APIError.badURL
            }
        }
        struct Body: Encodable { let caps: DeviceCaps }
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let body = try encoder.encode(Body(caps: caps)); guard body.count <= 131_072 else { throw APIError.badURL }
        guard let url = URL(string: origin + (try context.path("decision", query: query))) else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = "POST"; request.httpBody = body; request.timeoutInterval = 30
        try authorize(&request); request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let data = try await SharedDecisionReadOperation(request: request, configuration: configuration, typedRefusals: true,
                                                         observed: DiagnosticRequest(request, generation: generation)) {
            try requireCurrent(); _ = try context.path("decision")
        }.read()
        try Task.checkCancellation(); try requireCurrent()
        let decision = try SharedDecision.decode(data).validated(context); try requireCurrent()
        return (decision, caps)
    }
    /// The context factory still validates every returned field before constructing authority.
    static func detail(reference: SharedPlaybackReference, transport: URLSession, expected: (origin: String, token: String?, generation: UInt64)) async throws -> Data {
        try reference.validate()
        let client = try Self(configuration: transport.configuration); try client.requireCurrent()
        guard client.origin == expected.origin, client.token == expected.token, client.generation == expected.generation else { throw APIError.badURL }
        guard let url = URL(string: client.origin + "/api/v1/shared/imports/\(reference.importId)/items/\(reference.itemId)") else { throw APIError.badURL }
        var request = URLRequest(url: url); request.timeoutInterval = 30
        try client.authorize(&request)
        return try await SharedDecisionReadOperation(request: request, configuration: client.configuration, current: client.requireCurrent).read()
    }
}

private struct SharedDecisionHTTPResponse {
    let data: Data
    let status: Int
    let retryAfter: String?

    var controlFailure: ControlTransportError {
        PlaybackControlTransport.failure(status: status, body: data, retryAfterHeader: retryAfter)
    }
}

/// B's typed refusal on a shared decision or Start, kept instead of being
/// reduced to "Server returned N". B writes these sentences itself (a
/// Source's own refusal of a title reaches the viewer as a code only), so
/// the viewer reads B's answer and the code reaches the owners that classify
/// on it (`SharedStartRetry`). 401 and 403 stay status-based, as everywhere.
enum SharedRefusal {
    static let maximumBytes = 16_384
    static func error(status: Int, body: Data) -> APIError {
        struct Body: Decodable { let code: String; let message: String; let filmPositionMs: Int? }
        guard status != 401, status != 403, body.count <= maximumBytes else { return .http(status) }
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        guard let refusal = try? decoder.decode(Body.self, from: body) else { return .http(status) }
        let code = refusal.code.trimmingCharacters(in: .whitespacesAndNewlines)
        let message = refusal.message.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty, !message.isEmpty else { return .http(status) }
        return .refused(status: status, code: String(code.prefix(80)), message: String(message.prefix(512)),
                        positionMs: refusal.filmPositionMs)
    }
}

/// A shared initial Start's "not yet" ladder. B answers a retryable code
/// only to a Start that sent the viewer's start clock, and keeps the attempt
/// for a re-post of the same `request_id` to rejoin. This is the Local create
/// ladder (`PlaybackCreateRetry`: 1, 2, 4 s inside one absolute 60 s) with
/// the web's shared retry class (`shared-decision.js` `refusal`), which is
/// narrower than Local's because B relays no other "not yet" code.
enum SharedStartRetry {
    static let codes: Set<String> = ["startup_timeout", "media_session_overloaded"]

    static func isNotYet(_ error: Error) -> Bool {
        guard let code = (error as? APIError)?.refusalCode else { return false }
        return codes.contains(code)
    }

    /// Run `attempt` until it answers, fails with anything but a "not yet",
    /// or the ladder is spent. Every attempt carries the remaining clock. The
    /// backoff is the fixed rungs, never B's `Retry-After`, so no answer can
    /// stretch or tighten the sequence.
    static func run<T>(now: () -> Int = { Int(ProcessInfo.processInfo.systemUptime * 1_000) },
                       sleep: (Int) async throws -> Void = { try await Task.sleep(nanoseconds: UInt64($0) * 1_000_000) },
                       _ attempt: () async throws -> T) async throws -> T {
        let began = now()
        var retries = 0
        while true {
            try Task.checkCancellation()
            let remainingMs = max(0, PlaybackCreateRetry.deadlineMs - (now() - began))
            // A spent clock posts nothing: B would only answer "not yet" at
            // once and hold the attempt for a rejoin that never comes.
            guard remainingMs > 0 else { throw SharedStartRetryError.exhausted(reason: "deadline") }
            do {
                return try await PlaybackStartupRequestContext.$remainingMs.withValue(remainingMs) { try await attempt() }
            } catch is CancellationError {
                throw CancellationError()
            } catch {
                switch PlaybackCreateRetry.step(attempt: retries, elapsedMs: now() - began, isNotYet: isNotYet(error)) {
                case .fail: throw error
                case .exhausted(let reason): throw SharedStartRetryError.exhausted(reason: reason)
                case .retry(let delayMs): try await sleep(delayMs); retries += 1
                }
            }
        }
    }
}

/// The ladder is spent: B kept answering "not yet" for the whole start.
enum SharedStartRetryError: Error, Equatable, LocalizedError {
    case exhausted(reason: String)
    var errorDescription: String? { "The sharing host took too long to prepare playback." }
}

private final class SharedDecisionReadOperation: NSObject, URLSessionDataDelegate {
    func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        let decision = ServerTrust.shared.disposition(for: challenge)
        completionHandler(decision.0, decision.1)
    }

    private let request: URLRequest
    private let receiptExchange: ReadAfterHTTP.Exchange
    private let configuration: URLSessionConfiguration
    private let current: () throws -> Void
    private let lock = NSLock()
    private var data = Data()
    private var completed = false
    private var continuation: CheckedContinuation<SharedDecisionHTTPResponse, Error>?
    private let statuses: Set<Int>
    private let maxBytes: Int
    private let allowEmpty: Bool
    private let typedRefusals: Bool
    /// The status of a refusal whose bounded body is being read for its
    /// typed `{code, message}`; nil while the answer is an accepted one.
    private var refusalStatus: Int?
    /// The answer's status, accepted or not; 0 until one arrives.
    private var responseStatus = 0
    private var retryAfter: String?
    /// Records a decision or Start, whose transport this is. The answer itself
    /// is recorded, so one this client cannot use never reads as no answer.
    private let observed: DiagnosticRequest?
    private var session: URLSession?
    private var task: URLSessionDataTask?
    private var observer: UUID?
    init(request: URLRequest, configuration: URLSessionConfiguration, statuses: Set<Int> = [200], maxBytes: Int = 4_194_304, allowEmpty: Bool = false, typedRefusals: Bool = false, observed: DiagnosticRequest? = nil, current: @escaping () throws -> Void) {
        // Preserve the custom bounded delegate, not URLSession's unbounded
        // data convenience. Account metadata was bound by the captured client.
        let exchange = ReadAfterHTTP.shared.prepare(for: request)
        self.receiptExchange = exchange; self.request = exchange.request
        self.configuration = configuration; self.current = current
        self.statuses = statuses; self.maxBytes = maxBytes; self.allowEmpty = allowEmpty; self.typedRefusals = typedRefusals; self.observed = observed
        super.init(); data.reserveCapacity(maxBytes)
    }
    func read() async throws -> Data { try await readResponse().data }
    func readResponse() async throws -> SharedDecisionHTTPResponse {
        try await withTaskCancellationHandler(operation: {
            try await withCheckedThrowingContinuation { continuation in start(continuation) }
        }, onCancel: { [weak self] in self?.finish(.failure(CancellationError())) })
    }
    private func start(_ continuation: CheckedContinuation<SharedDecisionHTTPResponse, Error>) {
        lock.lock()
        if completed { lock.unlock(); continuation.resume(throwing: CancellationError()); return }
        self.continuation = continuation; lock.unlock()
        do { try current() } catch { finish(.failure(error)); return }
        let config = configuration.copy() as! URLSessionConfiguration
        config.urlCache = nil; config.urlCredentialStorage = nil; config.httpCookieStorage = nil; config.httpShouldSetCookies = false
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        let queue = OperationQueue(); queue.maxConcurrentOperationCount = 1
        let session = URLSession(configuration: config, delegate: self, delegateQueue: queue)
        let task = session.dataTask(with: request)
        let registration = Session.shared.observeAuthorizationChanges { [weak self] _ in self?.finish(.failure(APIError.badURL)) }
        lock.lock()
        if completed { lock.unlock(); Session.shared.removeAuthorizationObserver(registration.id); session.invalidateAndCancel(); return }
        self.session = session; self.task = task; observer = registration.id; lock.unlock()
        do { try current(); task.resume() } catch { finish(.failure(error)) }
    }
    private func finish(_ result: Result<SharedDecisionHTTPResponse, Error>) {
        lock.lock()
        guard !completed else { lock.unlock(); return }
        completed = true
        let continuation = self.continuation; self.continuation = nil
        let task = self.task; self.task = nil
        let session = self.session; self.session = nil
        let observer = self.observer; self.observer = nil
        let status = responseStatus, body = data
        data = Data(); lock.unlock()
        if status > 0 { observed?.answered(status, body: body) }
        else if task != nil, case .failure(let error) = result { observed?.unanswered(error) }
        if case .failure = result { ReadAfterHTTP.shared.failed(receiptExchange) }
        if let observer { Session.shared.removeAuthorizationObserver(observer) }
        task?.cancel(); session?.invalidateAndCancel(); continuation?.resume(with: result)
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        lock.lock(); responseStatus = response.statusCode; lock.unlock()
        completionHandler(nil); finish(.failure(APIError.badURL))
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
                    completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        if let http = response as? HTTPURLResponse {
            lock.lock()
            responseStatus = http.statusCode
            retryAfter = http.value(forHTTPHeaderField: "Retry-After")
            lock.unlock()
        }
        do {
            try current()
            guard let response = response as? HTTPURLResponse, response.url == request.url else { throw APIError.badURL }
            ReadAfterHTTP.shared.received(response, exchange: receiptExchange)
            let status = response.statusCode
            if !statuses.contains(status) {
                // A refusal: read at most a typed body's worth, then answer
                // B's `{code, message}`. 401/403 never read a body.
                guard typedRefusals, (400...599).contains(status), status != 401, status != 403,
                      response.expectedContentLength <= SharedRefusal.maximumBytes else { throw APIError.http(status) }
                lock.lock(); let done = completed; refusalStatus = status; lock.unlock()
                completionHandler(done ? .cancel : .allow); return
            }
            guard response.expectedContentLength < 0 || response.expectedContentLength <= maxBytes else { throw APIError.badURL }
            lock.lock(); let done = completed; lock.unlock()
            completionHandler(done ? .cancel : .allow)
        } catch { completionHandler(.cancel); finish(.failure(error)) }
    }
    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive bytes: Data) {
        do { try current() } catch { finish(.failure(error)); return }
        lock.lock(); guard !completed else { lock.unlock(); return }
        if let refused = refusalStatus {
            // An overlong refusal body is no typed answer: the status stands.
            guard bytes.count <= SharedRefusal.maximumBytes - data.count else { lock.unlock(); finish(.failure(APIError.http(refused))); return }
            data.append(bytes); lock.unlock(); return
        }
        guard bytes.count <= maxBytes - data.count else { lock.unlock(); finish(.failure(APIError.badURL)); return }
        data.append(bytes); lock.unlock()
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error { finish(.failure(error)); return }
        do { try current() } catch { finish(.failure(error)); return }
        lock.lock(); let result = SharedDecisionHTTPResponse(data: data, status: responseStatus, retryAfter: retryAfter); let valid = allowEmpty || !data.isEmpty
        let refused = refusalStatus; lock.unlock()
        if let refused {
            // C1 can omit the human-readable message. Preserve the delay
            // from both the header and body on a decision or Start retry.
            if refused == 503, result.controlFailure.code == "sharing_source_reconnecting" {
                finish(.failure(result.controlFailure))
            } else {
                finish(.failure(SharedRefusal.error(status: refused, body: result.data)))
            }
            return
        }
        if valid { finish(.success(result)) } else { finish(.failure(APIError.badURL)) }
    }
}

private struct SharedProgressAccount: Equatable { let origin: String; let token: String; let generation: UInt64 }
private struct SharedProgressKey: Hashable { let server: String; let epoch: String; let item: String }
@MainActor private final class SharedProgressEntry {
    var order: SharedProgressOrder; var busy = false; var lastUse: UInt64 = 0
    init(order: SharedProgressOrder) { self.order = order }
}
@MainActor private final class SharedProgressRegistry {
    var account: SharedProgressAccount?
    var entries: [SharedProgressKey: SharedProgressEntry] = [:]
    var active = 0
    var serial: UInt64 = 0
}

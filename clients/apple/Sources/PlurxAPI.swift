import Foundation

/// One requesting controller's incumbent proof; never an app-global latest header.
enum PlaybackLinkRequestContext {
    @TaskLocal static var receipt: String?
}

/// What the current start sequence has left of its own deadline, sent on a
/// session create as `X-Plurx-Startup-Remaining-Ms` so the server answers
/// inside it (and never waits past its own 10 s clamp) instead of guessing.
enum PlaybackStartupRequestContext {
    @TaskLocal static var remainingMs: Int?
}

enum APIError: Error, LocalizedError {
    case badURL
    /// A non-2xx answer with no legible `{code, message}` body — and every
    /// 401/403, whose match stays status-based (`AppModel.isSessionExpired`).
    case http(Int)
    case conflict(code: String, message: String)
    /// A refusal the server explained. The playback surface adapter classifies
    /// on `code` (PLAYBACK-SURFACE-CONTRACT.md §3.3) and shows `message`; a
    /// `media_owner_lost` also carries the film position to reopen at.
    case refused(status: Int, code: String, message: String, positionMs: Int?)
    case transport(String)

    var errorDescription: String? {
        switch self {
        case .badURL: return "Invalid server address"
        case .http(let code): return "Server returned \(code)"
        case .conflict(let code, let message): return "\(message) (\(code), HTTP 409)"
        // The server's own sentence, unadorned: it is the answer, and the
        // code and status travel in the surface ledger rather than in the
        // line the viewer reads.
        case .refused(_, _, let message, _): return message
        case .transport(let message): return message
        }
    }

    /// The refusal code a typed answer carried, for the callers that classify
    /// on it. `.conflict` keeps its own shape for the matchers that predate
    /// the surface contract.
    var refusalCode: String? {
        switch self {
        case .conflict(let code, _): return code
        case .refused(_, let code, _, _): return code
        case .badURL, .http, .transport: return nil
        }
    }

    /// The HTTP status behind this error, when there was one.
    var httpStatus: Int? {
        switch self {
        case .http(let code): return code
        case .conflict: return 409
        case .refused(let status, _, _, _): return status
        case .badURL, .transport: return nil
        }
    }
}

/// The server's typed refusal body: `{code, message}` plus whatever recovery
/// data the code carries (`ApiError::TypedDetail`).
private struct Refusal: Decodable {
    let code: String
    let message: String
    let filmPositionMs: Int?

    enum CodingKeys: String, CodingKey {
        case code
        case message
        case filmPositionMs = "film_position_ms"
    }
}

/// Async `/api/v1` client over URLSession. The bearer token is added per-request
/// from `Session`; JSON uses snake_case ⇄ camelCase conversion so the Swift
/// models stay idiomatic.
struct PlurxAPI {
    let origin: String
    /// Caption owners pin a principal across detached demand releases/retries.
    var captionAuthorizationGeneration: UInt64? = nil
    #if DEBUG
    var testTransport: URLSession? = nil
    #endif
    /// A cold embedded-subtitle extraction can require one full sequential
    /// read of a large MKV before the HLS session exists. Keep ordinary API
    /// calls brisk, but let this explicit playback-preparation action finish.
    static let playbackPreparationTimeout: TimeInterval = 180
    /// A local-network request may be the operation that causes iOS to show
    /// its permission sheet. The first request must wait for that choice,
    /// rather than failing underneath the sheet and making login work only on
    /// the second attempt.
    private static let waitingSession: URLSession = {
        let configuration = URLSessionConfiguration.default
        configuration.waitsForConnectivity = true
        configuration.timeoutIntervalForRequest = 30
        configuration.timeoutIntervalForResource = 30
        return ServerTrust.session(configuration: configuration)
    }()
    private static let playbackPreparationSession: URLSession = {
        let configuration = URLSessionConfiguration.default
        configuration.waitsForConnectivity = true
        configuration.timeoutIntervalForRequest = playbackPreparationTimeout
        configuration.timeoutIntervalForResource = playbackPreparationTimeout
        return ServerTrust.session(configuration: configuration)
    }()
    /// Sign Out is best effort, but never unbounded: a dead server must not
    /// keep the viewer trapped in a session they are trying to leave.
    private static let logoutSession: URLSession = {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = 5
        configuration.timeoutIntervalForResource = 5
        return ServerTrust.session(configuration: configuration)
    }()
    /// Asking a node whether it is there. Short, because the caller has other
    /// nodes to ask, and never waiting for connectivity that would not come.
    private static let probeSession: URLSession = {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = 4
        configuration.timeoutIntervalForResource = 4
        return ServerTrust.session(configuration: configuration)
    }()
    private var session: URLSession {
        #if DEBUG
        if let testTransport { return testTransport }
        #endif
        return Self.waitingSession
    }
    private var preparationSession: URLSession {
        #if DEBUG
        if let testTransport { return testTransport }
        #endif
        return Self.playbackPreparationSession
    }

    private static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()
    private static let encoder: JSONEncoder = {
        let e = JSONEncoder()
        e.keyEncodingStrategy = .convertToSnakeCase
        return e
    }()

    private func makeURL(_ path: String, query: [URLQueryItem] = []) -> URL? {
        // A shared title's id means nothing to a server; see `SharedItems`.
        guard !path.split(separator: "/").contains(where: { (Int($0) ?? 0) < 0 }) else { return nil }
        ServerTrust.allowFirstUse(origin: origin)
        guard var comps = URLComponents(string: origin + "/api/v1/" + path) else { return nil }
        if !query.isEmpty { comps.queryItems = query }
        return comps.url
    }

    // Thin same-file seams for CustomTags.swift's extension.
    func getTagsJSON<T: Decodable>(_ path: String, query: [URLQueryItem] = []) async throws -> T { try await get(path, query: query) }
    func putTagsJSON<B: Encodable, T: Decodable>(_ path: String, body: B) async throws -> T { try await put(path, body: body) }
    func postTagsJSON<B: Encodable, T: Decodable>(_ path: String, body: B) async throws -> T { try await post(path, body: body) }
    func putBridgeNoContent<B: Encodable>(_ path: String, body: B) async throws { try await putNoContent(path, body: body) }
    // Binge.swift's extension reads and writes through the seams above, and
    // deletes through these two: a decoding one, so a refusal keeps its typed
    // code, and a bodiless one for a 204 answer.
    func deleteBridgeJSON<T: Decodable>(_ path: String) async throws -> T { try await delete(path) }
    func deleteBridgeNoContent(_ path: String) async throws { try await deleteNoContent(path) }

    private func get<T: Decodable>(_ path: String, query: [URLQueryItem] = []) async throws -> T {
        guard let url = makeURL(path, query: query) else { throw APIError.badURL }
        var req = URLRequest(url: url)
        Session.shared.authorize(&req)
        return try await run(req)
    }

    private func post<B: Encodable, T: Decodable>(
        _ path: String,
        query: [URLQueryItem] = [],
        body: B,
        using session: URLSession? = nil
    ) async throws -> T {
        var req = try jsonRequest(path, query: query, body: body)
        if path.hasPrefix("files/"),
           path.hasSuffix("/decision") || path.hasSuffix("/hls/sessions"),
           let receipt = PlaybackLinkRequestContext.receipt,
           UUID(uuidString: receipt)?.uuidString.lowercased() == receipt {
            req.setValue(receipt, forHTTPHeaderField: "X-Plurx-Link-Receipt")
        }
        // Every create carries the viewer's remaining start, a shared import's
        // (`shared/imports/<id>/files/<fid>/hls/sessions`) as much as a local
        // file's: the server bounds its owner's work by it.
        if path.hasSuffix("/hls/sessions"),
           let remaining = PlaybackStartupRequestContext.remainingMs {
            req.setValue(String(max(0, remaining)), forHTTPHeaderField: "X-Plurx-Startup-Remaining-Ms")
        }
        Session.shared.authorize(&req)
        return try await run(req, using: session)
    }

    private func post<T: Decodable>(_ path: String) async throws -> T {
        guard let url = makeURL(path) else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        Session.shared.authorize(&req)
        return try await run(req)
    }

    private func put<B: Encodable, T: Decodable>(_ path: String, body: B) async throws -> T {
        var req = try jsonRequest(path, body: body)
        req.httpMethod = "PUT"
        Session.shared.authorize(&req)
        return try await run(req)
    }

    private func putNoContent<B: Encodable>(_ path: String, body: B) async throws {
        var req = try jsonRequest(path, body: body)
        req.httpMethod = "PUT"
        Session.shared.authorize(&req)
        let (_, resp) = try await ReadAfterHTTP.shared.data(for: req, using: session)
        try Self.check(resp)
    }

    private func delete<T: Decodable>(_ path: String) async throws -> T {
        guard let url = makeURL(path) else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "DELETE"
        Session.shared.authorize(&req)
        return try await run(req)
    }

    private func deleteNoContent(_ path: String, query: [URLQueryItem] = []) async throws {
        guard let url = makeURL(path, query: query) else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "DELETE"
        Session.shared.authorize(&req)
        let (_, resp) = try await ReadAfterHTTP.shared.data(for: req, using: session)
        try Self.check(resp)
    }

    private func postNoContent(_ path: String) async throws {
        guard let url = makeURL(path) else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        Session.shared.authorize(&req)
        let (_, resp) = try await ReadAfterHTTP.shared.data(for: req, using: session)
        try Self.check(resp)
    }

    /// Revoke one captured bearer at this API's captured origin.
    ///
    /// This deliberately bypasses `Session.authorize`: a late request must not
    /// borrow a newer login's token or send the old token to a newly selected
    /// server.
    func logout(token: String) async throws {
        guard let url = makeURL("auth/logout") else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        let (_, resp) = try await ReadAfterHTTP.shared.data(for: req, using: Self.logoutSession)
        try Self.check(resp)
    }

    private func postNoContent<B: Encodable>(_ path: String, body: B) async throws {
        var req = try jsonRequest(path, body: body)
        Session.shared.authorize(&req)
        let (_, resp) = try await ReadAfterHTTP.shared.data(for: req, using: session)
        try Self.check(resp)
    }

    private func jsonRequest<B: Encodable>(
        _ path: String,
        query: [URLQueryItem] = [],
        body: B
    ) throws -> URLRequest {
        guard let url = makeURL(path, query: query) else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try Self.encoder.encode(body)
        return req
    }

    private func run<T: Decodable>(
        _ req: URLRequest,
        using session: URLSession? = nil
    ) async throws -> T {
        let authorization = Session.shared.playbackAuthorization
        let owned = req.value(forHTTPHeaderField: "Authorization") == authorization.token.map { "Bearer " + $0 }
        let observed = DiagnosticRequest(req, generation: owned ? authorization.generation : nil)
        let data: Data
        let resp: URLResponse
        do { (data, resp) = try await ReadAfterHTTP.shared.data(for: req, using: session ?? self.session) }
        catch { observed.unanswered(error); throw Self.transportError(from: error, origin: origin) }
        observed.answered((resp as? HTTPURLResponse)?.statusCode ?? 0, body: data)
        try Self.check(resp, data: data)
        return try Self.decoder.decode(T.self, from: data)
    }

    /// Cancellation is control flow, not a server failure. Keeping it typed
    /// lets view models distinguish SwiftUI replacing a task from the server
    /// actually becoming unreachable. URLSession reports cancellation as
    /// either Swift's CancellationError or NSURLErrorCancelled depending on
    /// which layer observes it first.
    static func transportError(from error: Error, origin: String? = nil) -> Error {
        if let origin, let message = ServerTrust.shared.failureMessage(for: origin) {
            return APIError.transport(message)
        }
        if error is CancellationError { return CancellationError() }
        if let urlError = error as? URLError, urlError.code == .cancelled {
            return CancellationError()
        }
        // A pinned server has no other node to fall back to, so say which one
        // did not answer.
        if let origin, let label = Session.shared.pinnedLabel(for: origin) {
            return APIError.transport("\(label) didn't answer. \(error.localizedDescription)")
        }
        return APIError.transport(error.localizedDescription)
    }

    /// Every refusal the server explained, kept instead of thrown away.
    ///
    /// The playback surface contract classifies on the server's `code`
    /// (PLAYBACK-SURFACE-CONTRACT.md §3.3), so a 503 `startup_timeout` can be
    /// "still building" rather than "Server returned 503". Two shapes are
    /// preserved deliberately:
    ///
    /// * `401`/`403` short-circuit to `.http(status)` before the body is read
    ///   at all, because `AppModel.isSessionExpired` matches on the status and
    ///   a server that starts explaining its 401 must not log the viewer out
    ///   any less reliably.
    /// * `409` keeps `.conflict(code:message:)` for the matchers that predate
    ///   this, so nothing that reads a session-create conflict changes.
    ///
    /// Everything else with a legible `{code, message}` body becomes
    /// `.refused`; anything bodiless or unparseable stays `.http(status)`.
    /// The server's sentence when a 401 is an idle-expired sign-in
    /// (`session_expired`: "Signed out after 90 days of inactivity."), nil
    /// for every other answer.
    static func sessionExpiryMessage(status: Int, data: Data?) -> String? {
        guard status == 401, let data, data.count <= 16_384,
              let detail = try? JSONDecoder().decode(Refusal.self, from: data),
              detail.code == "session_expired", !detail.message.isEmpty
        else { return nil }
        return String(detail.message.prefix(512))
    }

    static func check(_ resp: URLResponse, data: Data? = nil) throws {
        guard let http = resp as? HTTPURLResponse,
              !(200..<300).contains(http.statusCode) else { return }
        if http.statusCode == 401 || http.statusCode == 403 {
            if let message = sessionExpiryMessage(status: http.statusCode, data: data) {
                Session.shared.noteSessionExpiry(message)
            }
            throw APIError.http(http.statusCode)
        }
        if let data, data.count <= 16_384,
           let detail = try? JSONDecoder().decode(Refusal.self, from: data),
           !detail.code.isEmpty, !detail.message.isEmpty {
            let code = String(detail.code.prefix(80))
            let message = String(detail.message.prefix(512))
            if http.statusCode == 409 {
                throw APIError.conflict(code: code, message: message)
            }
            throw APIError.refused(
                status: http.statusCode,
                code: code,
                message: message,
                positionMs: detail.filmPositionMs
            )
        }
        throw APIError.http(http.statusCode)
    }

    // MARK: - Endpoints

    /// Resolve an HTTP discovery address before sending a password or saved
    /// bearer. The public identity endpoint intentionally never redirects;
    /// this credential-free HEAD follows the app listener's HTTPS upgrade.
    func connectionOrigin(using transport: URLSession? = nil) async throws -> String {
        guard let selected = URL(string: origin), selected.scheme?.lowercased() == "http" else { return origin }
        guard let url = makeURL("me") else { throw APIError.badURL }
        var request = URLRequest(url: url)
        request.httpMethod = "HEAD"
        let (_, response) = try await (transport ?? session).data(for: request)
        guard let actual = response.url,
              actual.host?.lowercased() == selected.host?.lowercased(),
              ["http", "https"].contains(actual.scheme?.lowercased() ?? ""),
              var components = URLComponents(url: actual, resolvingAgainstBaseURL: false) else {
            throw APIError.transport("The server redirected to a different address. Connect to that server explicitly.")
        }
        components.path = ""; components.query = nil; components.fragment = nil
        guard let resolved = components.string.flatMap(Session.canonicalOrigin) else { throw APIError.badURL }
        return resolved
    }

    /// Server identity is public and is also used to verify a rediscovered
    /// endpoint. Never attach a saved bearer token while probing candidates.
    func serverInfo() async throws -> ServerInfo {
        guard let url = makeURL("server") else { throw APIError.badURL }
        return try await run(URLRequest(url: url))
    }
    private var probeTransport: URLSession {
        #if DEBUG
        if let testTransport { return testTransport }
        #endif
        return Self.probeSession
    }
    /// Who is at an address that nobody has chosen? The public identity route
    /// itself, exactly as announced: it never redirects, so nothing here
    /// follows one, and unlike every other request it does not let the host
    /// enrol a private certificate (`ServerTrust.allowFirstUse`).
    func publicIdentity() async -> ServerInfo? {
        guard let url = URL(string: origin + "/api/v1/server"),
              let (data, response) = try? await ReadAfterHTTP.shared.data(
                for: URLRequest(url: url), using: probeTransport, refuseRedirects: true),
              (response as? HTTPURLResponse)?.statusCode == 200, data.count <= 65_536 else { return nil }
        return try? Self.decoder.decode(ServerInfo.self, from: data)
    }
    /// Which cluster does this address belong to? Asked only of an address the
    /// person chose or a node of the saved cluster, because it may enrol the
    /// host's private certificate. Both requests are public and
    /// carry no credential; nil means it did not answer.
    func clusterProof() async -> ClusterProof? {
        let transport = probeTransport
        guard let resolved = try? await connectionOrigin(using: transport) else { return nil }
        var api = self
        if resolved != origin {
            api = PlurxAPI(origin: resolved)
            #if DEBUG
            api.testTransport = testTransport
            #endif
        }
        guard let url = api.makeURL("server"),
              let info: ServerInfo = try? await api.run(URLRequest(url: url), using: transport) else { return nil }
        return ClusterProof(origin: resolved, info: info)
    }
    /// The nodes that may serve this session, this one first.
    /// Signed-in only, and deliberately not part of `serverInfo()`: that call
    /// probes candidates that have not been trusted yet, so it carries no
    /// credential and must not receive the cluster's addresses either.
    func clusterIngress() async throws -> ClusterIngress { try await get("cluster/ingress") }

    func login(_ body: LoginRequest) async throws -> LoginResponse { try await post("auth/login", body: body) }

    // Sign in with another device. Start and poll are the new device's and
    // carry no bearer; claim, approve and deny are the signed-in approver's.
    func startDeviceSignIn(device: String) async throws -> DeviceSignInStart {
        try await run(try jsonRequest("auth/device-sign-ins", body: DeviceSignInStartRequest(device: device)))
    }
    func pollDeviceSignIn(id: String, secret: String) async throws -> DeviceSignInPoll {
        try await run(try jsonRequest("auth/device-sign-ins/\(id)/poll", body: DeviceSignInPollRequest(secret: secret)))
    }
    func claimDeviceSignIn(code: String) async throws -> DeviceSignInClaim {
        try await post("auth/device-sign-ins/claim", body: DeviceSignInClaimRequest(code: code))
    }
    #if !os(tvOS)
    // The nearby prompt. A television shows the number and never the card.
    func nearbyDeviceSignIns() async throws -> DeviceSignInNearbyList {
        try await get("auth/device-sign-ins/nearby")
    }
    func claimNearbyDeviceSignIn(id: String, number: Int) async throws -> DeviceSignInClaim {
        try await post("auth/device-sign-ins/\(id)/claim", body: DeviceSignInNumberRequest(number: number))
    }
    #endif
    func approveDeviceSignIn(id: String) async throws { try await postNoContent("auth/device-sign-ins/\(id)/approve") }
    func denyDeviceSignIn(id: String) async throws { try await postNoContent("auth/device-sign-ins/\(id)/deny") }
    func me() async throws -> User { try await get("me") }
    /// Which optional areas (Live TV, Recordings, Shared libraries, Library
    /// channels) are switched on. Any signed-in user may read it.
    func features() async throws -> ServerFeatures { try await get("features") }
    func libraries() async throws -> [Library] { try await get("libraries") }

    func libraryItems(
        _ id: Int,
        sort: LibrarySort = .title,
        offset: Int = 0,
        limit: Int = 200,
        presence: LibraryPresence = .disk
    ) async throws -> Page {
        var query = [
            URLQueryItem(name: "limit", value: String(limit)),
            URLQueryItem(name: "offset", value: String(offset)),
            URLQueryItem(name: "sort", value: sort.rawValue),
        ]
        // The server's default is what is on disk, so an older server that
        // does not know the parameter is only ever asked for the default.
        if presence != .disk { query.append(URLQueryItem(name: "presence", value: presence.rawValue)) }
        return try await get("libraries/\(id)/items", query: query)
    }

    /// Admin: ask Curator to download an offloaded title again.
    func getItBack(itemId: Int) async throws -> OffloadAnswer {
        try await post("items/\(itemId)/get-it-back", body: [String: String]())
    }
    /// What Curator reports for an offloaded title right now (never stored).
    func offloadStatus(itemId: Int) async throws -> OffloadAnswer { try await get("items/\(itemId)/offload-status") }

    /// Signed in: the answering node's hostname and the server's label.
    func serverNode() async throws -> ServerNode { try await get("server/node") }
    func hubs() async throws -> Hubs { try await get("hubs") }
    /// Every library's newest titles and title count, in one read.
    func homePreviews() async throws -> HomePreviews { try await get("home/previews") }
    /// Scores and list flags, read beside the item page rather than inside it.
    func annotations(itemId: Int) async throws -> ItemAnnotations { try await get("items/\(itemId)/annotations") }
    /// `list` is `watchlist` or `favorite`.
    func setListed(itemId: Int, list: String, listed: Bool) async throws {
        if listed {
            try await putNoContent("items/\(itemId)/\(list)", body: [String: String]())
        } else {
            try await deleteNoContent("items/\(itemId)/\(list)")
        }
    }
    func list(_ list: String, limit: Int = 20) async throws -> [Item] {
        let response: ItemListResponse = try await get("lists/\(list)", query: [URLQueryItem(name: "limit", value: String(limit))])
        return response.items ?? []
    }
    func comingSoon() async throws -> ComingSoonResponse { try await get("coming-soon") }
    func item(_ id: Int) async throws -> ItemDetail { try await get("items/\(id)") }

    func readingState(itemId: Int, fileId: Int) async throws -> ReadingStateResponse {
        try await get("items/\(itemId)/reading-state", query: [
            URLQueryItem(name: "file_id", value: String(fileId)),
        ])
    }

    func openPublication(fileId: Int) async throws -> OpenPublicationResponse {
        try await post("files/\(fileId)/publication")
    }

    func closePublication(sessionId: String) async throws {
        try await deleteNoContent("publication/\(sessionId)")
    }

    func bookContentRequest(
        fileId: Int,
        accept: String = "application/epub+zip"
    ) throws -> URLRequest {
        guard let url = makeURL("files/\(fileId)/content") else { throw APIError.badURL }
        var request = URLRequest(url: url)
        Session.shared.authorize(&request)
        request.setValue(accept, forHTTPHeaderField: "Accept")
        return request
    }

    func publicationResourceRequest(base: String, path: String) throws -> URLRequest {
        guard let root = URL(string: origin),
              let baseURL = URL(string: base, relativeTo: root),
              let url = URL(string: path, relativeTo: baseURL)?.absoluteURL,
              url.scheme == root.scheme, url.host == root.host, url.port == root.port
        else { throw APIError.badURL }
        var request = URLRequest(url: url)
        request.setValue("no-referrer", forHTTPHeaderField: "Referrer-Policy")
        return request
    }

    func putReadingState(itemId: Int, state: PutReadingStateRequest) async throws -> ReadingState {
        try await put("items/\(itemId)/reading-state", body: state)
    }

    func deleteReadingState(itemId: Int, fileId: Int) async throws {
        try await deleteNoContent("items/\(itemId)/reading-state", query: [
            URLQueryItem(name: "file_id", value: String(fileId)),
        ])
    }

    func setWatched(itemId: Int, watched: Bool) async throws -> MutationResponse {
        try await post("items/\(itemId)/\(watched ? "scrobble" : "unscrobble")")
    }

    func search(_ query: String, limit: Int = 200) async throws -> SearchResponse {
        try await get("search", query: [
            URLQueryItem(name: "q", value: query),
            URLQueryItem(name: "limit", value: String(limit)),
        ])
    }

    private struct DecisionBody: Encodable {
        let caps: DeviceCaps
    }

    /// Ask with caps v2, then use the unchanged query only when the peer is
    /// old enough not to know the route or the document version. Other errors
    /// are real failures; hiding a 401 or 500 behind a second request makes the
    /// viewer's error both slower and less truthful.
    func decision(
        fileId: Int,
        caps: DeviceCaps,
        query: [URLQueryItem],
        legacyQuery: () -> [URLQueryItem],
        fileContext: PlaybackFileContext? = nil,
        speculative: Bool = false
    ) async throws -> Decision {
        let context = try PlaybackFileContext.localCall(fileId, context: fileContext)
        if speculative {
            return try await post(try context.apiPath("hls/startup-decision"),
                                  query: query, body: DecisionBody(caps: caps))
        }
        do {
            return try await post(
                try context.apiPath("decision"),
                query: query,
                body: DecisionBody(caps: caps)
            )
        } catch {
            guard Self.shouldFallBackToLegacyDecision(after: error, caps: caps) else { throw error }
            return try await get(try context.apiPath("decision"), query: legacyQuery())
        }
    }

    private struct EmptyBody: Encodable {}

    /// Ask the server to run the complete-title scan this file's enhancement
    /// needs (`POST /files/{id}/enhancements/prepare`, docs/API.md section 7.2).
    /// A one-time analysis request, not a playback dependency: Play never waits
    /// on it. 200 and 202 are both success; the caller asks `/decision` again.
    func prepareEnhancements(fileId: Int) async throws {
        // Read the body: a 429 `prepare_rate_limited` carries the message the
        // viewer is shown.
        var req = try jsonRequest("files/\(fileId)/enhancements/prepare", body: EmptyBody())
        Session.shared.authorize(&req)
        let (data, resp) = try await ReadAfterHTTP.shared.data(for: req, using: session)
        try Self.check(resp, data: data)
    }

    struct PictureResponse: Decodable {
        let fileId: Int
        /// Null for a file without video; never fails the decode.
        let picture: PictureOutlook?
    }

    /// This device's Picture row (`POST /files/{id}/picture`, docs/API.md
    /// section 7.2): planned from stored evidence, so opening an item never
    /// launches a probe. `caps` is the document `/decision` takes.
    func picture(fileId: Int, caps: DeviceCaps) async throws -> PictureOutlook? {
        let response: PictureResponse = try await post("files/\(fileId)/picture", body: DecisionBody(caps: caps))
        return response.fileId == fileId ? response.picture : nil
    }

    /// The viewer-safe job view behind "View job" (docs/API.md,
    /// `GET /enhancement-work/{job_id}`); 404 for any other kind of job.
    func enhancementWork(jobId: String) async throws -> EnhancementWork {
        let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
        let encoded = jobId.addingPercentEncoding(withAllowedCharacters: allowed) ?? jobId
        return try await get("enhancement-work/\(encoded)")
    }

    /// Admin only: move a queued enhancement ahead of ordinary analysis.
    func prioritizeClusterJob(id: String) async throws {
        let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
        let encoded = id.addingPercentEncoding(withAllowedCharacters: allowed) ?? id
        try await postNoContent("cluster/jobs/\(encoded)/prioritize", body: EmptyBody())
    }

    /// Admin only: idempotent cooperative cancellation.
    func cancelClusterJob(id: String) async throws {
        let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
        let encoded = id.addingPercentEncoding(withAllowedCharacters: allowed) ?? id
        try await postNoContent("cluster/jobs/\(encoded)/cancel", body: EmptyBody())
    }

    /// Behaviour-preserving across the `.refused` split: a server that now
    /// explains its 400/404/405 in a typed body answers `.refused` rather than
    /// `.http`, and the legacy decision fallback has to keep firing for it or
    /// an older server becomes unreachable the day it grows a code.
    static func shouldFallBackToLegacyDecision(after error: Error, caps: DeviceCaps) -> Bool {
        // Never erase an explicit packaging constraint, including an empty
        // list. That would turn a refused request into the unrestricted legacy
        // query. All serving nodes roll before clients publish this field.
        guard caps.progressiveHevcSampleEntries == nil,
              caps.hlsHevcSampleEntries == nil else { return false }
        if let code = (error as? APIError)?.refusalCode,
           code == "invalid_capabilities" || code == "unsupported_hevc_delivery" {
            return false
        }
        guard let status = (error as? APIError)?.httpStatus else { return false }
        return status == 400 || status == 404 || status == 405
    }

    func pgsOverlayManifest(
        fileId: Int,
        trackIndex: Int,
        hdrColors: Bool = false,
        fileContext: PlaybackFileContext? = nil
    ) async throws -> PGSOverlayManifestFetch {
        let context = try PlaybackFileContext.localCall(fileId, context: fileContext)
        guard let url = makeURL(try context.apiPath("subs/\(trackIndex)/overlay.json"),
                                query: hdrColors ? [URLQueryItem(name: "colors", value: "pq")] : []) else {
            throw APIError.badURL
        }
        var request = URLRequest(url: url)
        Session.shared.authorize(&request)
        let data: Data
        let response: URLResponse
        do { (data, response) = try await ReadAfterHTTP.shared.data(for: request, using: session) }
        catch { throw Self.transportError(from: error) }
        guard let http = response as? HTTPURLResponse else {
            throw APIError.transport("The PGS overlay response was not HTTP.")
        }
        return try Self.pgsOverlayManifestFetch(http, data: data)
    }

    /// One manifest answer, read. Held to `tests/playback/pgs-overlay-cases.json`
    /// `manifest_responses`, the rows Android reads too.
    ///
    /// A refusal goes through `check(_:data:)`, so a typed body becomes
    /// `.refused` with its code instead of a bare `.http(status)`: that code is
    /// what tells a failed preparation (stop, and say so) from full capacity
    /// (wait on the server's cadence).
    static func pgsOverlayManifestFetch(
        _ http: HTTPURLResponse,
        data: Data
    ) throws -> PGSOverlayManifestFetch {
        if !(200..<300).contains(http.statusCode) {
            do {
                try check(http, data: data)
            } catch let error as APIError {
                guard PGSOverlayPolicy.manifestDisposition(
                    http.statusCode,
                    code: error.refusalCode
                ) == .preparing else { throw error }
                return .preparing(retryAfterMs: PGSOverlayPolicy.retryAfterMs(
                    http.value(forHTTPHeaderField: "Retry-After")
                ))
            }
        }
        switch PGSOverlayPolicy.manifestDisposition(http.statusCode) {
        case .ready:
            return .ready(try decoder.decode(PGSOverlayManifest.self, from: data))
        case .preparing where http.statusCode == 202:
            let state = try decoder.decode(PGSOverlayPreparing.self, from: data)
            guard state.state == "preparing" else { throw PGSOverlayError.invalidManifest }
            return .preparing(retryAfterMs: min(max(250, state.retryAfterMs), 5_000))
        case .preparing:
            return .preparing(retryAfterMs: PGSOverlayPolicy.retryAfterMs(
                http.value(forHTTPHeaderField: "Retry-After")
            ))
        case .terminal:
            throw APIError.http(http.statusCode)
        }
    }

    /// One text subtitle track of a file as WebVTT.
    func subtitleText(context: PlaybackFileContext, trackIndex: Int) async throws -> String {
        guard let url = makeURL(try context.apiPath("subs/\(trackIndex).vtt")) else { throw APIError.badURL }
        var request = URLRequest(url: url)
        Session.shared.authorize(&request)
        let data: Data
        let response: URLResponse
        do { (data, response) = try await session.data(for: request) }
        catch { throw Self.transportError(from: error) }
        try Self.check(response, data: data)
        return String(decoding: data, as: UTF8.self)
    }

    /// Which scrub preview tiles this server has for a file.
    func scrubManifest(context: PlaybackFileContext) async throws -> ScrubManifest {
        try await get(try context.apiPath("scrub-previews"))
    }

    /// One sheet of tiles, a JPEG. Its address never changes meaning.
    func scrubSheet(context: PlaybackFileContext, generation: String, index: Int) async throws -> Data {
        guard let url = makeURL(try context.apiPath("scrub-previews/\(generation)/\(index)"))
        else { throw APIError.badURL }
        var request = URLRequest(url: url)
        Session.shared.authorize(&request)
        let data: Data
        let response: URLResponse
        do { (data, response) = try await session.data(for: request) }
        catch { throw Self.transportError(from: error) }
        try Self.check(response, data: data)
        return data
    }

    /// The Dolby Vision Level 5 active-area timeline, the caption placement
    /// hint (docs/clients/DV-LEVEL5-CAPTION-HINT.md §4, §6.4). `ifNoneMatch`
    /// is the cached generation's entity tag; a `304` keeps that copy.
    func dvActiveArea(
        fileId: Int,
        fileContext: PlaybackFileContext? = nil,
        ifNoneMatch: String?
    ) async throws -> DVActiveAreaFetch {
        let context = try PlaybackFileContext.localCall(fileId, context: fileContext)
        guard let url = makeURL(try context.apiPath("dv/active-area.json")) else { throw APIError.badURL }
        var request = URLRequest(url: url)
        // The conditional request is ours; URLCache must not answer it.
        request.cachePolicy = .reloadIgnoringLocalCacheData
        if let ifNoneMatch { request.setValue(ifNoneMatch, forHTTPHeaderField: "If-None-Match") }
        Session.shared.authorize(&request)
        let data: Data
        let response: URLResponse
        do { (data, response) = try await ReadAfterHTTP.shared.data(for: request, using: session) }
        catch { throw Self.transportError(from: error) }
        guard let http = response as? HTTPURLResponse else {
            throw APIError.transport("The active-area response was not HTTP.")
        }
        var code: String?
        if http.statusCode == 404 {
            do { try Self.check(http, data: data) } catch let error as APIError { code = error.refusalCode }
        } else if ![200, 202, 304].contains(http.statusCode) {
            try Self.check(http, data: data)
        }
        return try DVActiveAreaFetch.read(status: http.statusCode, data: data, refusalCode: code)
    }

    func pgsOverlayObject(
        fileId: Int,
        trackIndex: Int,
        generation: String,
        path: String,
        fileContext: PlaybackFileContext? = nil
    ) async throws -> Data {
        let context = try PlaybackFileContext.localCall(fileId, context: fileContext)
        guard PGSOverlayManifest.objectHash(from: path, generation: generation) != nil,
              let url = makeURL(try context.apiPath("subs/\(trackIndex)/\(path)"))
        else { throw PGSOverlayError.invalidManifest }
        var request = URLRequest(url: url)
        Session.shared.authorize(&request)
        let data: Data
        let response: URLResponse
        do { (data, response) = try await ReadAfterHTTP.shared.data(for: request, using: session) }
        catch { throw Self.transportError(from: error) }
        try Self.check(response, data: data)
        guard let http = response as? HTTPURLResponse,
              http.value(forHTTPHeaderField: "Content-Type")?
                .lowercased().hasPrefix("image/png") == true
        else { throw PGSOverlayError.invalidImage }
        return data
    }

    /// POST rather than the deprecated GET bridge: creating a session spawns a
    /// process and kills its predecessor, and anything entitled to replay a
    /// GET could spawn a second encoder. The body carries this player's
    /// `playback_id` and a per-attempt `request_id` so a replay recovers the
    /// same session instead.
    func createHlsSession(fileId: Int, body: CreateSessionRequest, fileContext: PlaybackFileContext? = nil) async throws -> HlsStart {
        let context = try PlaybackFileContext.localCall(fileId, context: fileContext)
        let started: HlsStart = try await post(
            try context.apiPath("hls/sessions"),
            body: body,
            using: preparationSession
        )
        return Self.acceptHlsSessionPresentation(started)
    }

    func prepareHlsStartup(fileId: Int, body: CreateSessionRequest) async throws {
        let context = try PlaybackFileContext.local(fileId)
        var request = try jsonRequest(try context.apiPath("hls/prepare-startup"), body: body)
        let generation = Session.shared.playbackAuthorization.generation
        Session.shared.authorize(&request)
        let observed = DiagnosticRequest(request, generation: generation)
        let data: Data
        let response: URLResponse
        do { (data, response) = try await ReadAfterHTTP.shared.data(for: request, using: preparationSession) }
        catch { observed.unanswered(error); throw error }
        observed.answered((response as? HTTPURLResponse)?.statusCode ?? 0, body: data)
        try Self.check(response, data: data)
    }

    // MARK: - Library channels

    func libraryChannels(management: Bool = false) async throws -> [LibraryChannel] {
        var result: [LibraryChannel] = []
        var after: String?
        repeat {
            var query = [URLQueryItem(name: "limit", value: "100")]
            if management { query.append(URLQueryItem(name: "management", value: "true")) }
            if let after { query.append(URLQueryItem(name: "after", value: after)) }
            let page: [LibraryChannel] = try await get("library-channels", query: query)
            result += page
            after = page.count == 100 ? page.last?.id : nil
        } while after != nil
        return result
    }

    func libraryChannel(_ id: String) async throws -> LibraryChannel {
        try await get("library-channels/\(id)")
    }

    func libraryChannelGuide(ids: [String], from: Int64, to: Int64) async throws -> [LibraryChannelProgramme] {
        var programmes: [LibraryChannelProgramme] = []
        for start in stride(from: 0, to: ids.count, by: 20) {
            let group = Array(ids[start..<min(ids.count, start + 20)])
            var cursor: String?
            repeat {
                var query = [
                    URLQueryItem(name: "channel_ids", value: group.joined(separator: ",")),
                    URLQueryItem(name: "start_ms", value: String(from)),
                    URLQueryItem(name: "end_ms", value: String(to)),
                ]
                if let cursor { query.append(URLQueryItem(name: "cursor", value: cursor)) }
                guard let url = makeURL("library-channels/guide", query: query) else { throw APIError.badURL }
                var request = URLRequest(url: url)
                Session.shared.authorize(&request)
                let (data, response) = try await ReadAfterHTTP.shared.data(for: request, using: session)
                try Self.check(response)
                programmes += try Self.decoder.decode([LibraryChannelProgramme].self, from: data)
                cursor = (response as? HTTPURLResponse)?.value(forHTTPHeaderField: "X-Plurx-Next-Cursor")
            } while cursor != nil
        }
        return programmes.sorted {
            ($0.startsAtMs, $0.channelId) < ($1.startsAtMs, $1.channelId)
        }
    }

    func createSubjectPreview(_ recipe: LibraryChannelRecipe, seed: String?) async throws -> SubjectPreview {
        try await post("library-channels/subject-previews", body: SubjectPreviewRequest(recipe: recipe, requestId: UUID().uuidString, previewSeed: seed))
    }
    func subjectPreview(_ id: String, verdict: String, cursor: String? = nil) async throws -> SubjectPreview {
        let suffix = cursor.map { "&cursor=\($0.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? "")" } ?? ""
        return try await get("library-channels/subject-previews/\(id)?verdict=\(verdict)\(suffix)")
    }

    func previewLibraryChannel(_ recipe: LibraryChannelRecipe, seed: String?) async throws -> LibraryChannelPreview {
        try await post("library-channels/preview", body: LibraryChannelPreviewRequest(recipe: recipe, limit: 50, previewSeed: seed))
    }

    func createLibraryChannel(_ definition: LibraryChannelDefinition) async throws -> LibraryChannelMutation {
        try await post("library-channels", body: definition)
    }

    func updateLibraryChannel(_ channel: LibraryChannel, definition: LibraryChannelDefinition) async throws -> LibraryChannelMutation {
        try await put("library-channels/\(channel.id)", body: LibraryChannelUpdateRequest(
            expectedRevision: channel.revision,
            requestId: definition.requestId,
            name: definition.name,
            description: definition.description,
            visibility: definition.visibility,
            enabled: definition.enabled,
            recipe: definition.recipe,
            previewSeed: definition.previewSeed
        ))
    }

    func deleteLibraryChannel(_ channel: LibraryChannel) async throws {
        try await deleteNoContent("library-channels/\(channel.id)", query: [
            URLQueryItem(name: "expected_revision", value: String(channel.revision)),
            URLQueryItem(name: "request_id", value: UUID().uuidString),
        ])
    }

    func setLibraryChannelFavourite(_ id: String, favourite: Bool) async throws {
        try await putNoContent("library-channels/\(id)/favourite", body: LibraryChannelFavouriteRequest(favourite: favourite))
    }

    func rebuildLibraryChannel(_ channel: LibraryChannel, activation: String, reshuffle: Bool) async throws -> LibraryChannelBuild {
        try await post("library-channels/\(channel.id)/rebuild", body: LibraryChannelRebuildRequest(
            expectedRevision: channel.revision,
            requestId: UUID().uuidString,
            activation: activation,
            reshuffle: reshuffle
        ))
    }

    func resolveLibraryChannel(_ id: String) async throws -> LibraryChannelResolved {
        try await post("library-channels/\(id)/resolve")
    }

    func createLibraryChannelSession(
        channelId: String,
        resolved: LibraryChannelResolved,
        tuneSequence: UInt64,
        playback: CreateSessionRequest
    ) async throws -> LibraryChannelSession {
        try await post(
            "library-channels/\(channelId)/sessions",
            body: LibraryChannelSessionRequest(
                generationId: resolved.generationId,
                occurrence: resolved.occurrence,
                tuneSequence: tuneSequence,
                playback: playback
            ),
            using: preparationSession
        )
    }

    func developerReadiness() async throws -> DeveloperReadiness {
        try await get("developer/readiness")
    }

    /// A Developer switch is a named `PUT /settings` field (the readiness
    /// item's `setting`); the server answers with the saved settings.
    func setDeveloperSwitch(field: String, enabled: Bool) async throws {
        struct Saved: Decodable {}
        let _: Saved = try await put("settings", body: [field: enabled])
    }

    /// `DELETE /developer/dv-refit/spool`: this node's F+ statistics spool.
    func clearDolbyVisionRefitSpool() async throws -> Int {
        struct Cleared: Decodable { let removed: Int }
        guard let url = makeURL("developer/dv-refit/spool") else { throw APIError.badURL }
        var req = URLRequest(url: url)
        req.httpMethod = "DELETE"
        Session.shared.authorize(&req)
        let cleared: Cleared = try await run(req)
        return cleared.removed
    }

    /// `vod` describes the presentation the server selected; it is not a
    /// client compatibility gate. During index recovery the same HLS contract
    /// is served by the retained live engine and arrives as `vod: false`.
    static func acceptHlsSessionPresentation(_ started: HlsStart) -> HlsStart {
        started
    }

    func hlsStatus(sessionId: String) async throws -> PlaybackSessionStatus {
        try await get("hls/\(sessionId)/status")
    }

    /// Off-only: tell a running session to stop keeping a reusable copy (204).
    func retainHlsOutputOff(sessionId: String) async throws {
        let req = try jsonRequest("hls/\(sessionId)/retain-output", body: RetainOutputRequest())
        var authorized = req
        Session.shared.authorize(&authorized)
        let (_, resp) = try await ReadAfterHTTP.shared.data(for: authorized, using: session)
        try Self.check(resp)
    }

    /// DELETE the session the moment playback ends. Without it the encoder
    /// lives on for the idle timeout plus a reaper tick — a hardware slot
    /// held for over a minute for nobody. Best-effort by design: the route is
    /// idempotent and capability-authed, and a failure to say goodbye is not
    /// worth surfacing to a viewer who has already left.
    func endHlsSession(_ sessionId: String) async {
        guard let url = makeURL("hls/\(sessionId)") else { return }
        var req = URLRequest(url: url)
        req.httpMethod = "DELETE"
        Session.shared.authorize(&req)
        _ = try? await ReadAfterHTTP.shared.data(for: req, using: session)
    }

    func offlineOptions(
        fileId: Int,
        audioLanguage: String,
        subtitleLanguage: String,
        subtitleMode: String = "auto"
    ) async throws -> OfflineOptions {
        try await get("files/\(fileId)/offline-options", query: [
            URLQueryItem(name: "audio_lang", value: audioLanguage),
            URLQueryItem(name: "subtitle_lang", value: subtitleLanguage),
            URLQueryItem(name: "subtitle_mode", value: subtitleMode),
        ])
    }

    func createOfflinePackage(
        fileId: Int,
        body: CreateOfflinePackageRequest
    ) async throws -> OfflinePackageStatus {
        try await post("files/\(fileId)/offline-packages", body: body)
    }

    func offlinePackage(_ packageId: String) async throws -> OfflinePackageStatus {
        try await get("offline/packages/\(packageId)")
    }

    func putOfflineLease(
        packageId: String,
        token: String
    ) async throws -> OfflineLeaseResponse {
        try await put(
            "offline/packages/\(packageId)/lease",
            body: OfflineLeaseRequest(token: token)
        )
    }

    func deleteOfflinePackage(_ packageId: String) async throws {
        try await deleteNoContent("offline/packages/\(packageId)")
    }

    func completeOfflinePackage(_ packageId: String) async throws {
        try await postNoContent("offline/packages/\(packageId)/complete")
    }

    func absoluteOfflineManifest(_ path: String) -> URL? {
        guard let base = URL(string: origin) else { return nil }
        return URL(string: path, relativeTo: base)?.absoluteURL
    }

    func progress(
        itemId: Int,
        positionMs: Int,
        durationMs: Int?,
        recordedAt: Int? = nil,
        method: String? = nil
    ) async throws {
        try await postNoContent(
            "items/\(itemId)/progress",
            body: ProgressRequest(
                positionMs: positionMs,
                durationMs: durationMs,
                recordedAt: recordedAt,
                method: recordedAt == nil ? method : nil
            )
        )
    }
}


struct CaptionHTTPReply<T> {
    let value: T
    let response: HTTPURLResponse
    let elapsedMs: Int
}

struct CaptionServiceError: LocalizedError {
    let status: Int
    let code: String
    var operationId: String? = nil
    var ambiguous: Bool { status == 408 || status >= 500 }
    var endsAISubtitleOperation: Bool {
        [401, 403, 404].contains(status) || (status == 409 && code == "source_changed")
    }
    var errorDescription: String? { Self.message(code) }
    static func message(_ code: String?) -> String {
        switch code {
        case "disabled": return "Enable progressive captions in Settings → Playback."
        case "model_missing", "missing_model", "model_not_installed": return "Download and test the selected model in Settings → Playback."
        case "translation_unverified", "model_unverified": return "Test the selected model in Settings → Playback."
        case "waiting_for_capacity", "waiting_for_playback_capacity": return "Waiting for server capacity while playback continues."
        case "waiting_for_worker", "worker_source_unavailable": return "Waiting for a qualified worker with access to this movie."
        case "source_changed": return "The movie source changed. Reopen the title before requesting captions."
        case "source_clock_unsupported": return "This source timeline cannot currently produce progressive captions."
        case "delivery_unsupported": return "This playback route cannot currently produce progressive captions."
        case "direct_audio_selection_unverified": return "Choose the actual spoken audio track before requesting captions."
        case "operation_stopped": return "Caption generation is stopped. Published captions remain available."
        case "epoch_conflict", "demand_conflict": return "Caption work changed elsewhere. Refresh status before an explicit retry."
        case "permission_denied": return "You do not have permission to request caption work. Published captions remain readable."
        case "output_invalid": return "The caption output failed validation. Check the job and retry explicitly."
        case "translation_snapshot_expired": return "Caption coverage changed. Refreshing this window."
        case "inference_failed", "worker_interrupted": return "Caption generation failed for this range. Retry when available."
        case "quota_exceeded": return "The server caption storage or request limit has been reached."
        case "configuration_conflict": return "Settings changed elsewhere. Refresh the saved revision; your controls were kept."
        case "source_language_unsupported": return "Choose one of this model's advertised source languages."
        case "subtitle_not_text": return "Choose a complete text subtitle. Bitmap subtitles can use speech generation instead."
        case "subtitle_too_large": return "This subtitle exceeds the translation model's input limit."
        case "insufficient_disk": return "The selected worker needs more free disk space for the model."
        case "model_download_failed": return "The model download failed. Refresh its job before retrying."
        case "model_verification_failed": return "The model test failed. Check the worker job before retrying."
        case "engine_unavailable": return "The packaged caption engine is unavailable on this worker."
        default: return "Caption status is unavailable. Refresh status; playback continues."
        }
    }
}

extension PlurxAPI {
    /// One bounded window of a soundtrack as 16 kHz mono WAV, for captions
    /// recognized on this device.
    func audioWindow(fileId: Int, audioIndex: Int, window: DeviceCaptionWindow) async throws -> Data {
        guard let url = makeURL("files/\(fileId)/audio-window", query: [
            URLQueryItem(name: "audio", value: String(audioIndex)),
            URLQueryItem(name: "from_ms", value: String(window.fromMs)),
            URLQueryItem(name: "duration_ms", value: String(window.durationMs)),
        ]) else { throw APIError.badURL }
        var request = URLRequest(url: url)
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.timeoutInterval = 90
        Session.shared.authorize(&request)
        let (data, response) = try await preparationSession.data(for: request)
        guard let http = response as? HTTPURLResponse else { throw DeviceCaptionFetchError.failed(status: 0) }
        switch http.statusCode {
        case 200 where data.count <= window.durationMs * 32 + 4_096: return data
        case 401, 403: throw DeviceCaptionFetchError.unauthorized
        case 503:
            throw DeviceCaptionFetchError.busy(
                seconds: http.value(forHTTPHeaderField: "Retry-After").flatMap(Int.init) ?? 5)
        default: throw DeviceCaptionFetchError.failed(status: http.statusCode)
        }
    }

    func captionOwner(generation: UInt64) -> PlurxAPI {
        var copy = self
        copy.captionAuthorizationGeneration = generation
        return copy
    }

    /// Typed caption endpoints share the normal bearer and read-after boundary.
    func caption<T: Decodable>(_ path: String, method: String = "GET",
                               body: [String: CaptionValue]? = nil,
                               query: [URLQueryItem] = [], headers: [String: String] = [:],
                               maximumBytes: Int = 65_536) async throws -> CaptionHTTPReply<T> {
        let raw = try await captionBytes(path, method: method, body: body, query: query,
                                         headers: headers, maximumBytes: maximumBytes)
        return CaptionHTTPReply(value: try Self.decoder.decode(T.self, from: raw.value),
                                response: raw.response, elapsedMs: raw.elapsedMs)
    }

    /// HLS uses the session capability in the asset URL. A response from a
    /// redirect, cache, or different session cannot attest its rendition names.
    func attachedSubtitleMaster(at url: URL) async throws -> String {
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 3)
        request.setValue("application/vnd.apple.mpegurl", forHTTPHeaderField: "Accept")
        let (bytes, response) = try await ReadAfterHTTP.shared.boundedData(
            for: request, using: session, maximumBytes: 256 * 1024)
        guard let http = response as? HTTPURLResponse, http.url == url, http.statusCode == 200,
              let master = String(data: bytes, encoding: .utf8) else { throw CaptionProtocolError.invalid }
        return master
    }

    func captionBytes(_ path: String, method: String = "GET",
                      body: [String: CaptionValue]? = nil, query: [URLQueryItem] = [],
                      headers: [String: String] = [:], maximumBytes: Int = 65_536) async throws -> CaptionHTTPReply<Data> {
        guard let url = makeURL(path, query: query) else { throw APIError.badURL }
        let authorization = Session.shared.playbackAuthorization
        guard captionAuthorizationGeneration == nil || captionAuthorizationGeneration == authorization.generation else { throw CancellationError() }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = 30
        request.cachePolicy = .reloadIgnoringLocalCacheData
        for (name, value) in headers { request.setValue(value, forHTTPHeaderField: name) }
        if let body {
            request.httpBody = try JSONEncoder().encode(body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        Session.shared.authorize(&request)
        guard authorization.generation == Session.shared.playbackAuthorization.generation else { throw CancellationError() }
        let start = ProcessInfo.processInfo.systemUptime
        let (data, response) = try await ReadAfterHTTP.shared.boundedData(for: request, using: session, maximumBytes: maximumBytes)
        guard authorization.generation == Session.shared.playbackAuthorization.generation else { throw CancellationError() }
        guard let http = response as? HTTPURLResponse else { throw CaptionProtocolError.invalid }
        guard (200..<300).contains(http.statusCode) else {
            struct Failure: Decodable { let code: String?; let operationId: String? }
            let failure = try? Self.decoder.decode(Failure.self, from: data)
            throw CaptionServiceError(status: http.statusCode, code: failure?.code ?? "network_error", operationId: http.statusCode == 409 && failure?.code == "operation_stopped" ? failure?.operationId : nil)
        }
        guard http.statusCode == 204 || http.value(forHTTPHeaderField: "Content-Type")?.lowercased().contains("application/json") == true else {
            throw CaptionProtocolError.invalid
        }
        return CaptionHTTPReply(value: data, response: http,
                                elapsedMs: Int(max(0, ProcessInfo.processInfo.systemUptime - start) * 1000))
    }
}

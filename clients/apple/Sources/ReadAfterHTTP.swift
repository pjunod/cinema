import Foundation

/// Receipt handling around an actual URLSession exchange. It neither creates
/// bearer authority nor changes the caller's HTTP/status/cancellation policy.
final class ReadAfterHTTP: @unchecked Sendable {
    struct Authorization: Equatable {
        let origin: String
        let token: String?
        let generation: UInt64
        var peers: [String] = []
    }

    /// What a bound request carries instead of its authorization. CFNetwork
    /// prints request properties to the console and the system log, and writes
    /// them to its disk cache, so the property is only a random identifier and
    /// the token stays in this table. Equal authorizations share one entry:
    /// the table grows per sign-in, move or peer change, not per request. A
    /// request whose entry was dropped is treated as unbound, so it gets no
    /// receipt and no failover.
    final class AuthorizationTable: @unchecked Sendable {
        private let lock = NSLock()
        private let limit: Int
        /// Least recently used first.
        private var entries: [(id: String, authorization: Authorization)] = []

        init(limit: Int = 64) { self.limit = max(1, limit) }

        var count: Int { lock.lock(); defer { lock.unlock() }; return entries.count }

        func identifier(for authorization: Authorization) -> String {
            lock.lock(); defer { lock.unlock() }
            if let index = entries.lastIndex(where: { $0.authorization == authorization }) {
                return use(index).id
            }
            let id = UUID().uuidString
            entries.append((id, authorization))
            if entries.count > limit { entries.removeFirst(entries.count - limit) }
            return id
        }

        func authorization(for id: String) -> Authorization? {
            lock.lock(); defer { lock.unlock() }
            return entries.lastIndex(where: { $0.id == id }).map { use($0).authorization }
        }

        private func use(_ index: Int) -> (id: String, authorization: Authorization) {
            let entry = entries.remove(at: index)
            entries.append(entry)
            return entry
        }
    }

    private let authorization: () -> Authorization
    private let receipts: ReadAfterReceipt
    private let recordPeers: ([String], Authorization) -> Void
    /// Set only for the app's shared transport: follow a session that moved to
    /// another node, and find the next node for a read that could not connect.
    private let relocate: ((URL, Authorization) -> URL?)?
    private static let authorizationKey = "tv.plurx.read-after.authorization"
    private static let authorizations = AuthorizationTable()

    init(authorization: @escaping () -> Authorization, receipts: ReadAfterReceipt = ReadAfterReceipt(),
         recordPeers: @escaping ([String], Authorization) -> Void = { _, _ in },
         relocate: ((URL, Authorization) -> URL?)? = nil) {
        self.authorization = authorization
        self.receipts = receipts
        self.recordPeers = recordPeers
        self.relocate = relocate
    }

    /// Local request metadata, never a header. Bind at the same instant as
    /// bearer authorization, before an async executor hop can change login.
    static func bind(_ authorization: Authorization, to request: inout URLRequest) {
        let mutable = (request as NSURLRequest).mutableCopy() as! NSMutableURLRequest
        URLProtocol.setProperty(authorizations.identifier(for: authorization), forKey: authorizationKey, in: mutable)
        request = mutable as URLRequest
    }

    /// The authorization captured by `bind`, whatever headers the request has.
    static func captured(by request: URLRequest) -> Authorization? {
        (URLProtocol.property(forKey: authorizationKey, in: request) as? String)
            .flatMap(authorizations.authorization(for:))
    }

    struct Exchange {
        let request: URLRequest
        fileprivate let captured: Authorization?
        fileprivate let ticket: ReadAfterReceipt.Request?
        fileprivate let mutating: Bool
    }

    /// Custom bounded-body delegates use the same transaction without giving
    /// up their body ceilings, cancellation or redirect policy.
    func prepare(for requested: URLRequest) -> Exchange {
        let original = relocated(requested)
        let captured = Self.captured(by: original)
        var request = original
        // Only this adapter's current, proven floor may leave the client.
        request.setValue(nil, forHTTPHeaderField: "X-Plurx-Read-After")
        let ticket: ReadAfterReceipt.Request?
        if let captured, let token = captured.token, !token.isEmpty,
           request.value(forHTTPHeaderField: "Authorization") == "Bearer \(token)",
           let url = request.url, Self.isAccountAPI(url, authorization: captured),
           Self.isAccountAPI(url, authorization: authorization()) {
            ticket = receipts.request(generation: captured.generation,
                                      currentGeneration: { self.authorization().generation })
        } else {
            ticket = nil
        }
        if let index = ticket?.index { request.setValue(index, forHTTPHeaderField: "X-Plurx-Read-After") }
        let method = request.httpMethod?.uppercased() ?? "GET"
        let mutating = method != "GET" && method != "HEAD"
        return Exchange(request: request, captured: captured, ticket: ticket, mutating: mutating)
    }

    func failed(_ exchange: Exchange) {
        if let ticket = exchange.ticket {
            receipts.transportFailed(mutating: exchange.mutating, request: ticket,
                                     currentGeneration: { self.authorization().generation })
        }
    }

    func received(_ response: URLResponse, data: Data = Data(), exchange: Exchange, redirected: Bool = false) {
        let original = exchange.request
        if let ticket = exchange.ticket {
            // A redirected answer cannot attest the original write. The
            // delegate stripped its receipt before any redirected request.
            if redirected || response.url != original.url {
                failed(exchange)
            } else {
                if original.httpMethod?.uppercased() == "GET", original.url?.path == "/api/v1/cluster/ingress",
                   let captured = exchange.captured, let response = response as? HTTPURLResponse,
                   (200..<300).contains(response.statusCode), data.count <= 1_048_576,
                   let ingress = try? JSONDecoder().decode(Ingress.self, from: data) {
                    recordPeers(ingress.node_urls, captured)
                }
                receipts.observe((response as? HTTPURLResponse)?.value(forHTTPHeaderField: "X-Plurx-Commit-Index"),
                                 mutating: exchange.mutating, request: ticket,
                                 currentGeneration: { self.authorization().generation })
            }
        }
    }

    /// The request as this session's current node should receive it.
    private func relocated(_ request: URLRequest) -> URLRequest {
        guard let relocate, let captured = Self.boundAuthorization(of: request),
              let url = request.url, let target = relocate(url, captured) else { return request }
        return rebound(request, to: target)
    }

    private func rebound(_ request: URLRequest, to url: URL) -> URLRequest {
        var moved = request
        moved.url = url
        Self.bind(authorization(), to: &moved)
        return moved
    }

    /// The account a request was authorized for, when it really carries it.
    private static func boundAuthorization(of request: URLRequest) -> Authorization? {
        guard let captured = captured(by: request),
              let token = captured.token, !token.isEmpty,
              request.value(forHTTPHeaderField: "Authorization") == "Bearer \(token)" else { return nil }
        return captured
    }

    /// A GET or HEAD that could not reach its node is retried at the next
    /// verified one, each node at most once. A mutation is never replayed: the
    /// node may have applied it before the connection died. For a short while
    /// after no node answered, a read fails as soon as its own node has failed
    /// a quick probe.
    func data(for original: URLRequest, using session: URLSession, refuseRedirects: Bool = false) async throws -> (Data, URLResponse) {
        var request = relocated(original)
        var tried = Set<String>()
        var firstFailure: Error?
        request = try await afterFruitlessWalk(request)
        while true {
            do {
                let result = try await exchangeOnce(request, using: session, refuseRedirects: refuseRedirects)
                if relocate != nil, Self.boundAuthorization(of: request) != nil { Session.shared.forgetFruitlessWalk() }
                return result
            } catch {
                guard Self.isNodeFailure(error) else { throw error }
                let failure = firstFailure ?? error
                firstFailure = failure
                guard relocate != nil, Self.isRead(request),
                      let captured = Self.boundAuthorization(of: request), let url = request.url,
                      let failed = Session.origin(of: url),
                      let next = await ClusterFailover.successor(after: failed, generation: captured.generation, tried: &tried),
                      authorization().generation == captured.generation, !Task.isCancelled,
                      let target = Session.rebase(url, onto: next) else { throw failure }
                request = rebound(request, to: target)
            }
        }
    }

    /// For a short while after no node answered, a read first asks its own
    /// node whether it is back. Kept out of `data(for:)`: with this inline,
    /// the Swift 6.4 optimizer crashes on that function in Release builds.
    private func afterFruitlessWalk(_ request: URLRequest) async throws -> URLRequest {
        guard relocate != nil, Self.isRead(request), let captured = Self.boundAuthorization(of: request),
              let origin = request.url.flatMap(Session.origin(of:)),
              Session.shared.walkWasFruitless(from: origin, generation: captured.generation) else { return request }
        guard await ClusterFailover.worthAsking(origin, generation: captured.generation) else {
            try Task.checkCancellation()
            throw URLError(.cannotConnectToHost)
        }
        return relocated(request)
    }

    private static func isRead(_ request: URLRequest) -> Bool {
        ["GET", "HEAD"].contains(request.httpMethod?.uppercased() ?? "GET")
    }

    private func exchangeOnce(_ original: URLRequest, using session: URLSession, refuseRedirects: Bool) async throws -> (Data, URLResponse) {
        let exchange = prepare(for: original)
        let redirect = ReadAfterRedirect(refuse: refuseRedirects)
        let result: (Data, URLResponse)
        do { result = try await session.data(for: exchange.request, delegate: redirect) }
        catch { failed(exchange); throw error }
        received(result.1, data: result.0, exchange: exchange, redirected: redirect.wasRedirected)
        return result
    }

    static let maximumCaptionWindowBytes = 256 * 1024

    /// Stream caption responses under the ceiling chosen for the endpoint.
    func boundedData(for original: URLRequest, using session: URLSession, maximumBytes: Int) async throws -> (Data, URLResponse) {
        guard (1...Self.maximumCaptionWindowBytes).contains(maximumBytes) else { throw CaptionProtocolError.budget }
        let exchange = prepare(for: original)
        let redirect = ReadAfterRedirect(refuse: true)
        do {
            let (bytes, response) = try await session.bytes(for: exchange.request, delegate: redirect)
            guard response.expectedContentLength <= Int64(maximumBytes) else {
                bytes.task.cancel()
                throw CaptionProtocolError.budget
            }
            var data = Data()
            for try await byte in bytes {
                if data.count >= maximumBytes { bytes.task.cancel(); throw CaptionProtocolError.budget }
                data.append(byte)
            }
            received(response, data: data, exchange: exchange, redirected: redirect.wasRedirected)
            return (data, response)
        } catch { failed(exchange); throw error }
    }

    private struct Ingress: Decodable { let node_urls: [String] }

    private static func isAccountAPI(_ url: URL, authorization: Authorization) -> Bool {
        ([authorization.origin] + authorization.peers).contains { isAccountAPI(url, origin: $0) }
    }

    private static func isAccountAPI(_ url: URL, origin: String) -> Bool {
        guard let canonical = Session.canonicalOrigin(origin),
              let primary = URLComponents(string: canonical),
              let target = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let scheme = primary.scheme?.lowercased(), scheme == "http" || scheme == "https",
              primary.user == nil, primary.password == nil,
              primary.query == nil, primary.fragment == nil,
              primary.path.isEmpty || primary.path == "/",
              target.user == nil, target.password == nil,
              target.scheme?.lowercased() == scheme,
              let host = primary.host?.lowercased(), target.host?.lowercased() == host,
              (primary.port ?? (scheme == "https" ? 443 : 80)) ==
                  (target.port ?? (scheme == "https" ? 443 : 80))
        else { return false }
        return target.path.hasPrefix("/api/v1/") &&
            target.path.split(separator: "/").dropFirst(2).first != "server"
    }
}

/// Printing, interpolating or dumping an authorization never shows its token.
extension ReadAfterHTTP.Authorization: CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    var description: String {
        "Authorization(origin: \(origin), token: \(token == nil ? "none" : "<redacted>"), generation: \(generation), peers: \(peers))"
    }
    var debugDescription: String { description }
    var customMirror: Mirror {
        Mirror(self, children: ["origin": origin, "token": token == nil ? "none" : "<redacted>",
                                "generation": generation, "peers": peers], displayStyle: .struct)
    }
}

/// URLSession ordinarily forwards custom headers on redirects. Never forward
/// this per-account floor, even if the destination happens to share a host.
private final class ReadAfterRedirect: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        let decision = ServerTrust.shared.disposition(for: challenge)
        completionHandler(decision.0, decision.1)
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        let decision = ServerTrust.shared.disposition(for: challenge)
        completionHandler(decision.0, decision.1)
    }

    private let refuse: Bool
    init(refuse: Bool) { self.refuse = refuse; super.init() }
    private let lock = NSLock()
    private var redirected = false
    var wasRedirected: Bool { lock.lock(); defer { lock.unlock() }; return redirected }

    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        lock.lock(); redirected = true; lock.unlock()
        var redirectedRequest = request
        redirectedRequest.setValue(nil, forHTTPHeaderField: "X-Plurx-Read-After")
        completionHandler(refuse ? nil : redirectedRequest)
    }
}

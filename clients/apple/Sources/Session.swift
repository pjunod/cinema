import Foundation

/// Live connection state. The origin + token are set at connect/login and read
/// wherever a request, image, or media URL is built. The origin is whichever
/// node of the signed-in cluster serves this session now; a verified node can
/// take over (`moveOrigin`) without changing the account or the server. Two auth shapes:
/// API/image requests carry `Authorization: Bearer`, while AVPlayer URLs (which
/// can't set headers) carry the token inline as `?token=` — both accepted by
/// the server's `AuthUser` extractor.
final class Session: @unchecked Sendable {
    static let shared = Session()

    private let nodeLock = NSLock()
    /// Read and write these together: a bearer must never be paired with the
    /// origin of another account while a background image or media load reads.
    private var credentialOrigin = ""
    private var credentialToken: String?
    private var credentialGeneration: UInt64 = 0
    private var readAfterPeers: [String] = []
    private var authorizationObservers: [UUID: (UInt64) -> Void] = [:]
    private var mediaFailoverOrigins: [String] = []
    private var mediaFailoverIndex = 0

    /// Asks one origin's public identity endpoint, without credentials.
    typealias Probe = (String) async -> ClusterProof?
    private var clusterId: String?
    private var probe: Probe?
    private var identity: String?
    private var pinned: ClusterNode?
    private var failoverEnabled = false
    private var nodeOrigins: [String] = []
    /// Origins whose public `/api/v1/server` answered with `clusterId` in this
    /// app run, and those that answered with something else.
    private var verifiedOrigins = Set<String>()
    private var foreignOrigins = Set<String>()
    /// Where this same sign-in was served before it moved. Work captured at
    /// one of these follows the session instead of asking a dead node.
    private var movedFrom = Set<String>()
    private var originHolds = 0
    /// A walk of the node list that found nobody, so the reads right behind it
    /// do not each repeat it. See `ClusterFailover.successor`.
    private var fruitless: (failed: String, generation: UInt64, until: ContinuousClock.Instant)?
    var fruitlessWalkMemory: Duration = .seconds(20)
    private var pinReleased: (@MainActor () -> Void)?
    private var moveObservers: [UUID: @MainActor (String, String) -> Void] = [:]

    var credentials: (origin: String, token: String?) {
        nodeLock.lock()
        defer { nodeLock.unlock() }
        return (credentialOrigin, credentialToken)
    }

    var playbackAuthorization: (origin: String, token: String?, generation: UInt64) {
        nodeLock.lock()
        defer { nodeLock.unlock() }
        return (credentialOrigin, credentialToken, credentialGeneration)
    }

    var readAfterAuthorization: ReadAfterHTTP.Authorization {
        nodeLock.lock(); defer { nodeLock.unlock() }
        return .init(origin: credentialOrigin, token: credentialToken,
                     generation: credentialGeneration, peers: readAfterPeers)
    }

    /// Only an authenticated, non-redirected ingress reply may install peers.
    /// Keep this separate from the media list, whose asynchronous refresh is
    /// not an authorization-generation receipt.
    func recordReadAfterPeers(_ peers: [String], authorization: ReadAfterHTTP.Authorization) {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard authorization.generation == credentialGeneration,
              authorization.token == credentialToken, credentialToken != nil,
              let primary = Self.canonicalOrigin(credentialOrigin),
              Self.canonicalOrigin(authorization.origin) == primary else { return }
        readAfterPeers = Array(Set(peers.compactMap(Self.canonicalOrigin).filter {
            $0 != primary && (!primary.hasPrefix("https://") || $0.hasPrefix("https://"))
        })).sorted()
    }

    /// Registration returns the generation under the same lock as the listener install.
    /// A caller that captured authorization earlier must compare this and recheck afterward.
    func observeAuthorizationChanges(_ observer: @escaping (UInt64) -> Void) -> (id: UUID, generation: UInt64) {
        nodeLock.lock(); defer { nodeLock.unlock() }
        let id = UUID(); authorizationObservers[id] = observer
        return (id, credentialGeneration)
    }
    func removeAuthorizationObserver(_ id: UUID) {
        nodeLock.lock(); defer { nodeLock.unlock() }
        authorizationObservers.removeValue(forKey: id)
    }
    func setCredentials(origin: String, token: String?) {
        ServerTrust.allowFirstUse(origin: origin)
        nodeLock.lock()
        let changed = credentialOrigin != origin || credentialToken != token
        if changed { credentialGeneration += 1; readAfterPeers = [] }
        if credentialOrigin != origin { movedFrom = [] }
        fruitless = nil
        credentialOrigin = origin; credentialToken = token
        let generation = credentialGeneration
        let observers = changed ? Array(authorizationObservers.values) : []
        nodeLock.unlock()
        if changed { DiagnosticRecorder.shared.retireAuthorization(to: generation) }
        // Observers may inspect current authorization or unregister themselves.
        observers.forEach { $0(generation) }
    }

    private let noticeLock = NSLock()
    private var sessionExpiryNotice: String?

    /// Remember the server's sentence for a sign-in it refused as idle-expired
    /// (`session_expired`). The 401 itself stays `.http(401)` so every status
    /// matcher keeps signing the viewer out; this only carries the reason to
    /// the login screen that sign-out lands on.
    func noteSessionExpiry(_ message: String) {
        noticeLock.lock()
        sessionExpiryNotice = message
        noticeLock.unlock()
    }

    /// The pending reason, once. Nil when the last refusal was not an expiry.
    func takeSessionExpiryNotice() -> String? {
        noticeLock.lock()
        defer { noticeLock.unlock() }
        let notice = sessionExpiryNotice
        sessionExpiryNotice = nil
        return notice
    }

    /// Install the server-advertised alternatives for this exact instance.
    ///
    /// Every candidate is validated again here because it becomes a request
    /// authority. A candidate whose scheme is weaker than the one this session
    /// is already using is refused: a direct-play failover carries the account
    /// token in the query string, and an `http` sibling in an `https`
    /// household would put it on the wire in cleartext.
    ///
    /// A pinned session installs none: it has one origin for API and media.
    func configureNodeOrigins(_ peers: [String], primary: String) {
        let primary = Self.canonicalOrigin(primary)
        let requiresTLS = primary?.hasPrefix("https://") ?? false
        var seen = Set<String>()
        let origins = peers.compactMap(Self.canonicalOrigin).filter { candidate in
            candidate != primary
                && (!requiresTLS || candidate.hasPrefix("https://"))
                && seen.insert(candidate).inserted
        }
        origins.forEach { ServerTrust.allowFirstUse(origin: $0) }
        nodeLock.lock()
        nodeOrigins = [primary].compactMap { $0 } + origins
        mediaFailoverOrigins = pinned == nil ? origins : []
        mediaFailoverIndex = 0
        nodeLock.unlock()
    }

    func resetMediaFailover() {
        nodeLock.lock()
        mediaFailoverIndex = 0
        nodeLock.unlock()
    }

    /// Rebind one server-relative media capability to the next advertised
    /// ingress, for one stream. It never moves the account/API origin.
    ///
    /// The trust rule, which every credential path here obeys: the token goes
    /// to an origin only if (a) it is the origin the person signed in to, or
    /// (b) that origin's public `/api/v1/server` has answered, in this app
    /// run, with the saved cluster id. An origin that answered with another id
    /// is never used at all. So neither a media retry nor a moved API origin
    /// can become a login at a different server. Nil here for an unverified
    /// node; `ClusterFailover.nextMediaURL` verifies it first.
    func nextMediaFailoverURL(_ path: String, authenticated: Bool) -> URL? {
        nextMediaFailoverOrigin(for: path).flatMap {
            mediaFailoverURL(path, at: $0, authenticated: authenticated)
        }
    }

    func nextMediaFailoverOrigin(for path: String) -> String? {
        guard path.hasPrefix("/"), !path.hasPrefix("//") else { return nil }
        nodeLock.lock(); defer { nodeLock.unlock() }
        while mediaFailoverIndex < mediaFailoverOrigins.count {
            let candidate = mediaFailoverOrigins[mediaFailoverIndex]
            mediaFailoverIndex += 1
            if !foreignOrigins.contains(candidate) { return candidate }
        }
        return nil
    }

    func mediaFailoverURL(_ path: String, at origin: String, authenticated: Bool) -> URL? {
        guard let base = URL(string: origin + path) else { return nil }
        guard authenticated, let token = credentials.token else { return base }
        guard mayReceiveToken(origin) else { return nil }
        var components = URLComponents(url: base, resolvingAgainstBaseURL: false)
        var items = components?.queryItems ?? []
        items.append(URLQueryItem(name: "token", value: token))
        components?.queryItems = items
        return components?.url ?? base
    }

    // MARK: - The cluster behind the sign-in

    /// Name the cluster this session belongs to. Proof gathered for another
    /// cluster id does not survive the change. `failover` is off for a launch
    /// that must stay on the address it was given.
    /// `pinReleased` hears that the cluster stopped presenting its nodes while
    /// the pinned one was down.
    func configureCluster(id: String?, identity: String? = nil, failover: Bool = true, probe: Probe? = nil,
                          pinReleased: (@MainActor () -> Void)? = nil) {
        let id = id.flatMap { $0.isEmpty ? nil : $0.lowercased() }
        nodeLock.lock(); defer { nodeLock.unlock() }
        if clusterId != id {
            verifiedOrigins = []; foreignOrigins = []; nodeOrigins = []
            mediaFailoverOrigins = []; mediaFailoverIndex = 0; pinned = nil
        }
        clusterId = id
        self.identity = identity
        self.probe = probe
        self.pinReleased = pinReleased
        failoverEnabled = failover
        fruitless = nil
    }

    /// The pin in force, or nil for ordinary cluster behaviour. The caller
    /// applies the server's `present_nodes` switch, and then
    /// `ClusterFailover.followPin` to take the session to that node.
    func pin(_ node: ClusterNode?) {
        nodeLock.lock(); defer { nodeLock.unlock() }
        if pinned?.url != node?.url { fruitless = nil }
        pinned = node
        let primary = Self.canonicalOrigin(credentialOrigin)
        mediaFailoverOrigins = node == nil ? nodeOrigins.filter { $0 != primary } : []
        mediaFailoverIndex = 0
    }

    /// The move a pin asks for: from here to the pinned node. Nil when there is
    /// no pin, the session is already there, or something holds the origin.
    var pinMove: (from: String, to: String, generation: UInt64)? {
        nodeLock.lock(); defer { nodeLock.unlock() }
        return originHolds == 0 ? wantedPinMove : nil
    }

    /// Caller holds `nodeLock`.
    private var wantedPinMove: (from: String, to: String, generation: UInt64)? {
        guard failoverEnabled, clusterId != nil, credentialToken != nil,
              let target = pinned.flatMap({ Self.canonicalOrigin($0.url) }),
              let primary = Self.canonicalOrigin(credentialOrigin), primary != target else { return nil }
        return (primary, target, credentialGeneration)
    }

    /// The nodes to ask whether the pin still applies, once the pinned one did
    /// not answer. Nil when there is no pin or the session may not move.
    func pinnedFailureCandidates(after failed: String, generation: UInt64) -> [String]? {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard pinned != nil, mayMove(generation: generation, pinned: true),
              failed == Self.canonicalOrigin(credentialOrigin) else { return nil }
        return nodeOrigins.filter { $0 != failed }
    }

    /// The cluster no longer presents its nodes: the pin stays stored, and is
    /// not in force.
    @MainActor
    func releasePin() {
        pin(nil)
        nodeLock.lock(); let released = pinReleased; nodeLock.unlock()
        released?()
    }

    func recordFruitlessWalk(from failed: String, generation: UInt64) {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard generation == credentialGeneration, failed == Self.canonicalOrigin(credentialOrigin) else { return }
        fruitless = (failed, generation, .now + fruitlessWalkMemory)
    }
    func walkWasFruitless(from origin: String, generation: UInt64) -> Bool {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard let fruitless else { return false }
        return fruitless.failed == origin && fruitless.generation == generation && fruitless.until > .now
    }
    /// A node answered.
    func forgetFruitlessWalk() {
        nodeLock.lock(); fruitless = nil; nodeLock.unlock()
    }

    /// The label a failure at this origin is reported by, when it is pinned.
    func pinnedLabel(for origin: String) -> String? {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard let pinned, let origin = Self.canonicalOrigin(origin),
              origin == Self.canonicalOrigin(pinned.url) else { return nil }
        return pinned.label
    }

    /// Keys anything stored per account (artwork, remote pairings). It is the
    /// address first signed in to and does not change when a node takes over.
    var identityOrigin: String {
        nodeLock.lock(); defer { nodeLock.unlock() }
        return identity ?? credentialOrigin
    }

    var probePlan: (clusterId: String, probe: Probe)? {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard let clusterId, let probe else { return nil }
        return (clusterId, probe)
    }

    /// Record what an origin's public identity endpoint said. True only when it
    /// named this session's cluster.
    @discardableResult
    func recordProof(_ origin: String, instanceId: String?, clusterId expected: String) -> Bool {
        guard let origin = Self.canonicalOrigin(origin) else { return false }
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard let clusterId, clusterId == expected.lowercased() else { return false }
        guard instanceId?.lowercased() == clusterId else {
            verifiedOrigins.remove(origin); foreignOrigins.insert(origin)
            return false
        }
        foreignOrigins.remove(origin); verifiedOrigins.insert(origin)
        return true
    }

    /// The trust rule itself (see `nextMediaFailoverURL`).
    func mayReceiveToken(_ origin: String) -> Bool {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard let origin = Self.canonicalOrigin(origin) else { return false }
        return origin == Self.canonicalOrigin(credentialOrigin)
            || movedFrom.contains(origin) || verifiedOrigins.contains(origin)
    }

    /// The same rule for a client that carries its own origin and token. A token
    /// that is not this session's belongs to the address it was captured with.
    func mayReceive(_ token: String, at origin: String) -> Bool {
        credentials.token != token || mayReceiveToken(origin)
    }

    /// Whether `response` answers a request made for `url`: the same address,
    /// or the same path at the node this sign-in moved to while it was asked.
    func answered(_ response: URL?, for url: URL) -> Bool {
        guard let response else { return false }
        if response == url { return true }
        guard let origin = Self.origin(of: response), isSameServer(origin),
              let asked = Self.origin(of: url), isSameServer(asked) else { return false }
        return Self.rebase(url, onto: origin) == Self.rebase(response, onto: origin)
    }

    /// Whether `origin` is where this sign-in is, or was, served. Compare the
    /// credential generation as well: it changes with the account or server.
    func isSameServer(_ origin: String) -> Bool {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard let canonical = Self.canonicalOrigin(origin) else { return origin == credentialOrigin }
        return canonical == Self.canonicalOrigin(credentialOrigin) || movedFrom.contains(canonical)
    }

    /// The nodes a read that failed at `failed` may move to, in the server's
    /// order. Nil when this session may not move: pinned, held by an open
    /// stream, signed out, or no longer the session that sent the read.
    func failoverCandidates(after failed: String, generation: UInt64) -> [String]? {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard mayMove(generation: generation) else { return nil }
        let primary = Self.canonicalOrigin(credentialOrigin)
        guard failed == primary || movedFrom.contains(failed) else { return nil }
        return nodeOrigins.filter { $0 != primary }
    }

    /// Caller holds `nodeLock`.
    private func mayMove(generation: UInt64, pinned toPin: Bool = false) -> Bool {
        failoverEnabled && (pinned == nil || toPin) && originHolds == 0 && clusterId != nil
            && credentialToken != nil && generation == credentialGeneration
    }

    /// Make a verified node this session's API origin. The credential
    /// generation stays: same account, same cluster, same token. So do the
    /// read-after receipts, whose index is the cluster's commit index and
    /// means the same thing at every voter.
    @MainActor
    func moveOrigin(from failed: String, to origin: String, generation: UInt64, toPin: Bool = false) -> Bool {
        guard let target = Self.canonicalOrigin(origin) else { return false }
        nodeLock.lock()
        guard mayMove(generation: generation, pinned: toPin), let primary = Self.canonicalOrigin(credentialOrigin),
              primary == failed, target != primary,
              verifiedOrigins.contains(target), ClusterNode.mayReplace(primary, with: target) else {
            nodeLock.unlock()
            return false
        }
        movedFrom.insert(primary)
        movedFrom.remove(target)
        credentialOrigin = target
        readAfterPeers = Array(Set(readAfterPeers + [primary]).subtracting([target])).sorted()
        mediaFailoverOrigins = pinned == nil ? nodeOrigins.filter { $0 != target } : []
        mediaFailoverIndex = 0
        fruitless = nil
        let observers = Array(moveObservers.values)
        nodeLock.unlock()
        // Same main-actor turn, so no screen can see the two halves disagree.
        observers.forEach { $0(primary, target) }
        return true
    }

    func observeOriginMoves(_ observer: @escaping @MainActor (String, String) -> Void) -> UUID {
        nodeLock.lock(); defer { nodeLock.unlock() }
        let id = UUID(); moveObservers[id] = observer
        return id
    }
    func removeOriginMoveObserver(_ id: UUID) {
        nodeLock.lock(); defer { nodeLock.unlock() }
        moveObservers.removeValue(forKey: id)
    }

    /// Follow the session: a request captured at an origin it has since left
    /// goes to the current one. Nil when the request is already right, or
    /// belongs to another sign-in.
    func relocated(_ url: URL, authorization: ReadAfterHTTP.Authorization) -> URL? {
        nodeLock.lock(); defer { nodeLock.unlock() }
        guard authorization.generation == credentialGeneration, authorization.token == credentialToken,
              let origin = Self.origin(of: url), movedFrom.contains(origin) else { return nil }
        return Self.rebase(url, onto: credentialOrigin)
    }

    static func rebase(_ url: URL, onto origin: String) -> URL? {
        guard var target = URLComponents(string: origin),
              let source = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        target.percentEncodedPath = source.percentEncodedPath
        target.percentEncodedQuery = source.percentEncodedQuery
        return target.url
    }

    /// The canonical origin of any absolute HTTP URL.
    static func origin(of url: URL) -> String? {
        guard var parts = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        parts.path = ""; parts.query = nil; parts.fragment = nil
        return parts.string.flatMap(canonicalOrigin)
    }

    /// Keeps the API origin where it is while something bound to it is open: a
    /// stream's control channel, its session and its measurements all name one
    /// origin. Released when the holder lets go of it.
    final class OriginHold {
        private let session: Session
        fileprivate init(_ session: Session) {
            self.session = session
            session.nodeLock.lock(); session.originHolds += 1; session.nodeLock.unlock()
        }
        deinit {
            session.nodeLock.lock()
            session.originHolds -= 1
            let pinWaits = session.originHolds == 0 && session.wantedPinMove != nil
            session.nodeLock.unlock()
            // A pin made while this was open could not move the session then.
            if pinWaits { Task { @MainActor [session] in await ClusterFailover.followPin(session: session) } }
        }
    }
    func holdOrigin() -> OriginHold { OriginHold(self) }

    /// This session's own origin in the same canonical form the failover list
    /// uses, so `https://h` and `https://h:443` do not read as two servers.
    var canonicalPrimaryOrigin: String? { Self.canonicalOrigin(credentials.origin) }

    /// Scheme and host lowercased, a default port removed, an IPv6 literal
    /// re-bracketed — so two spellings of one address compare equal. Userinfo,
    /// a path, a query, a fragment, an out-of-range port, or a non-HTTP scheme
    /// make it unusable: this string becomes a request authority.
    ///
    /// `internal` rather than `private` so the tests can state the rules
    /// directly; the Android client's `Session.canonicalOrigin` must agree
    /// case for case, and there is no shared implementation to lean on.
    static func canonicalOrigin(_ raw: String) -> String? {
        guard let components = URLComponents(string: raw),
              let scheme = components.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = components.host?
                  .lowercased()
                  .trimmingCharacters(in: CharacterSet(charactersIn: "[]")),
              !host.isEmpty,
              components.user == nil,
              components.password == nil,
              components.query == nil,
              components.fragment == nil,
              components.path.isEmpty || components.path == "/"
        else { return nil }
        let defaultPort = scheme == "https" ? 443 : 80
        var port = ""
        if let explicit = components.port {
            guard explicit > 0, explicit <= 65_535 else { return nil }
            if explicit != defaultPort { port = ":\(explicit)" }
        }
        // Foundation has returned an IPv6 literal both with and without its
        // brackets depending on OS version, so they are stripped above and
        // put back exactly once here — an origin missing them is
        // unparseable, and one with two sets is a different string.
        let authority = host.contains(":") ? "[\(host)]" : host
        return "\(scheme)://\(authority)\(port)"
    }

    /// Absolute URL for a server-relative path.
    func url(_ path: String) -> URL? {
        if path.hasPrefix("http") { return URL(string: path) }
        return URL(string: credentials.origin + path)
    }

    /// Absolute URL with the token inline — for Plurx-owned AVPlayer /
    /// `<img>`-style loads that cannot set an Authorization header. Never pass
    /// this URL to another app: its query grants full account authority.
    /// Capability-authed HLS playlists don't need this.
    func mediaURL(_ path: String) -> URL? {
        let pair = credentials
        guard let base = URL(string: path.hasPrefix("http") ? path : pair.origin + path) else { return nil }
        guard let token = pair.token, !path.hasPrefix("http") else { return base }
        var comps = URLComponents(url: base, resolvingAgainstBaseURL: false)
        var items = comps?.queryItems ?? []
        items.append(URLQueryItem(name: "token", value: token))
        comps?.queryItems = items
        return comps?.url ?? base
    }

    /// Add the bearer header to an API/image request, if its origin satisfies
    /// the trust rule. An absolute artwork URL at a provider gets none.
    func authorize(_ request: inout URLRequest) {
        let captured = readAfterAuthorization
        if let token = captured.token, let origin = request.url.flatMap(Self.origin(of:)), mayReceiveToken(origin) {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        ReadAfterHTTP.bind(captured, to: &request)
    }
}

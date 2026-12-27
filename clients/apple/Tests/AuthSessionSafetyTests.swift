import Foundation
import XCTest
@testable import plurx

#if DEBUG
private final class AuthSessionHTTP: URLProtocol {
    enum Answer {
        case http(Int, String)
        case upgraded(String)
        case failed(URLError.Code)
        case held
    }
    private static let lock = NSLock()
    private static var answers: [String: Answer] = [:]
    private static var seen: [URLRequest] = []
    private static var held: [AuthSessionHTTP] = []
    private static var entered: (() -> Void)?
    private let stateLock = NSLock()
    private var stopped = false

    static func configure(_ values: [String: Answer], entered: (() -> Void)? = nil) {
        lock.lock(); defer { lock.unlock() }
        answers = values; seen = []; held = []; self.entered = entered
    }
    static var requests: [URLRequest] {
        lock.lock(); defer { lock.unlock() }
        return seen
    }
    static func replaceAnswers(_ values: [String: Answer], entered: (() -> Void)? = nil) {
        lock.lock(); defer { lock.unlock() }
        answers = values; self.entered = entered
    }
    static func releaseHeld(status: Int, body: String) {
        lock.lock(); let pending = held; held = []; lock.unlock()
        for request in pending { request.deliver(status: status, body: body) }
    }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        Self.lock.lock()
        Self.seen.append(request)
        let path = request.url?.path ?? ""
        let answer = Self.answers[(request.httpMethod ?? "GET") + " " + path] ?? Self.answers[path] ?? .http(200, "{}")
        let entered = Self.entered
        if case .held = answer { Self.held.append(self) }
        Self.lock.unlock()
        switch answer {
        case .http(let status, let body): deliver(status: status, body: body)
        case .upgraded(let finalURL): deliver(status: 401, body: "{}", responseURL: URL(string: finalURL))
        case .failed(let code): client?.urlProtocol(self, didFailWithError: URLError(code))
        case .held: entered?()
        }
    }
    override func stopLoading() {
        stateLock.lock(); stopped = true; stateLock.unlock()
    }
    private func deliver(status: Int, body: String, responseURL: URL? = nil) {
        stateLock.lock(); let cancelled = stopped; stateLock.unlock()
        guard !cancelled else { return }
        let response = HTTPURLResponse(url: responseURL ?? request.url!, statusCode: status,
            httpVersion: "HTTP/1.1", headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data(body.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
}

@MainActor
final class AuthSessionSafetyTests: XCTestCase {
    private actor LogoutGate {
        private var continuation: CheckedContinuation<Void, Never>?
        private var finished = false
        func wait() async {
            guard !finished else { return }
            await withCheckedContinuation { continuation = $0 }
        }
        func finish() { finished = true; continuation?.resume(); continuation = nil }
    }
    private final class Vault: TokenStoring {
        var value: String? = "saved-bearer"
        func read() -> String? { value }
        func write(_ token: String) -> Bool { value = token; return true }
        func clear() { value = nil }
    }
    private let server = #"{"instance_id":"saved-instance","name":"Test Cinema"}"#
    /// When to give up on something that must happen, never how fast it should
    /// be: a wait returns the moment it does. A saved session asks five things
    /// in turn before it asks for Home, and on the CI simulator each stubbed
    /// request costs about 0.45 s, so 3 s failed there about one run in three.
    private let patience: TimeInterval = 30

    private func withModel(findSavedServers: @escaping () async -> [DiscoveredServer] = { [] },
                           logoutRequest: ((String, String) async throws -> Void)? = nil,
                           _ body: (AppModel, SettingsStore, Vault, UserDefaults, String) async throws -> Void) async throws {
        let name = "plurx-auth-safety-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        let arguments = defaults.volatileDomain(forName: UserDefaults.argumentDomain)
        let prior = Session.shared.credentials
        let vault = Vault()
        let settings = SettingsStore(defaults: defaults, tokenVault: vault, persistentDomainName: name)
        settings.setServer(origin: "https://saved.invalid", instanceId: "saved-instance", token: "saved-bearer")
        settings.username = "saved-viewer"
        settings.userId = 1
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AuthSessionHTTP.self]
        let transport = URLSession(configuration: config)
        defer {
            defaults.setVolatileDomain(arguments, forName: UserDefaults.argumentDomain)
            defaults.removePersistentDomain(forName: name)
            transport.invalidateAndCancel()
            Session.shared.setCredentials(origin: prior.origin, token: prior.token)
        }
        let model = AppModel(startServices: false, settings: settings, makeAPI: { origin in
            var api = PlurxAPI(origin: origin); api.testTransport = transport; return api
        }, findSavedServers: findSavedServers, logoutRequest: logoutRequest)
        defer { model.discovery.stop() }
        try await body(model, settings, vault, defaults, name)
    }

    // MARK: Changes made from a title card's menu

    private let listed = #"{"items":[{"id":7,"kind":"movie","title":"Listed"}]}"#
    private let unlisted = #"{"items":[]}"#
    private var card: Item { get throws { try JSONDecoder().decode(Item.self, from: Data(#"{"id":7,"kind":"movie","title":"Listed"}"#.utf8)) } }

    private func requestCount(_ path: String) -> Int { AuthSessionHTTP.requests.filter { $0.url?.path == path }.count }
    private func waitForRequests(_ path: String, _ count: Int = 1) async {
        let deadline = Date(timeIntervalSinceNow: patience)
        while requestCount(path) < count, Date() < deadline { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertGreaterThanOrEqual(requestCount(path), count, path)
    }

    func testMarkingATitleReadsHomeAgainAfterALoadAlreadyRunning() async throws {
        let answers: [String: AuthSessionHTTP.Answer] = [
            "/api/v1/hubs": .http(200, "{}"), "/api/v1/libraries": .http(200, "[]"),
            "POST /api/v1/items/7/scrobble": .http(200, #"{"ok":true}"#),
            "/api/v1/items/7": .http(200, #"{"item":{"id":7,"kind":"movie","title":"Listed","watch":{"watched":true}}}"#),
        ]
        AuthSessionHTTP.configure(answers.merging(["/api/v1/hubs": .held]) { $1 })
        try await withModel { model, _, _, _, _ in
            model.phase = .ready
            Session.shared.setCredentials(origin: model.origin, token: "saved-bearer")
            var changes: [Item] = []
            let observer = model.titleChanges.sink { changes.append($0) }
            defer { observer.cancel() }
            let running = Task { await model.loadHome() }
            await waitForRequests("/api/v1/hubs")
            AuthSessionHTTP.replaceAnswers(answers)
            let item = try card
            let marking = Task { await model.markWatched(item, watched: true) }
            await waitForRequests("/api/v1/items/7")
            try await Task.sleep(for: .milliseconds(50))
            XCTAssertEqual(requestCount("/api/v1/hubs"), 1)
            AuthSessionHTTP.releaseHeld(status: 200, body: "{}")
            await running.value
            await marking.value
            XCTAssertEqual(requestCount("/api/v1/hubs"), 2, "The running load read Home before the change")
            XCTAssertEqual(changes.map(\.id), [7])
            XCTAssertEqual(changes.first?.watch?.watched, true)
            XCTAssertNil(model.titleActionError)
        }
    }

    func testAChangedTitleUpdatesEveryShelfTheAppHolds() async throws {
        try await withModel { model, _, _, _, _ in
            let stale = try card
            model.hubs.continueWatching = [stale]
            model.hubs.recentlyAdded = [stale]
            model.libraryPreviews = [1: [stale]]
            model.watchlist = [stale]
            model.favorites = [stale]
            model.publishTitleChange(try JSONDecoder().decode(Item.self, from: Data(
                #"{"id":7,"kind":"movie","title":"Listed","watch":{"watched":true}}"#.utf8)))
            let shown = [model.hubs.continueWatching, model.hubs.recentlyAdded, model.libraryPreviews[1],
                         model.watchlist, model.favorites]
            XCTAssertEqual(shown.map { $0?.first?.isFullyWatched }, Array(repeating: true, count: 5))
        }
    }

    func testAnOlderHomeLoadCannotUndoAWatchlistChange() async throws {
        AuthSessionHTTP.configure(["/api/v1/hubs": .held, "/api/v1/libraries": .http(200, "[]"),
                                   "/api/v1/lists/watchlist": .http(200, unlisted)])
        try await withModel { model, _, _, _, _ in
            model.phase = .ready
            Session.shared.setCredentials(origin: model.origin, token: "saved-bearer")
            let running = Task { await model.loadHome() }
            await waitForRequests("/api/v1/hubs")
            await waitForRequests("/api/v1/lists/watchlist")
            try await Task.sleep(for: .milliseconds(50))
            AuthSessionHTTP.replaceAnswers(["/api/v1/lists/watchlist": .http(200, listed)])
            await model.setOnWatchlist(try card, listed: true)
            XCTAssertEqual(model.watchlistIDs, [7])
            AuthSessionHTTP.releaseHeld(status: 200, body: "{}")
            await running.value
            XCTAssertEqual(model.watchlistIDs, [7])
            XCTAssertEqual(model.watchlist.map(\.id), [7])
        }
    }

    func testAFailedWatchlistChangeIsPutBackAndExplained() async throws {
        AuthSessionHTTP.configure(["/api/v1/lists/watchlist": .http(200, listed),
                                   "DELETE /api/v1/items/7/watchlist": .http(500, "{}")])
        try await withModel { model, _, _, _, _ in
            model.phase = .ready
            Session.shared.setCredentials(origin: model.origin, token: "saved-bearer")
            await model.refreshLists()
            await model.setOnWatchlist(try card, listed: false)
            XCTAssertEqual(model.watchlistIDs, [7])
            XCTAssertNotNil(model.titleActionError)
        }
    }

    func testAnExpiredSessionDuringAWatchlistChangeLeavesNothingBehind() async throws {
        AuthSessionHTTP.configure(["/api/v1/lists/watchlist": .http(200, listed),
                                   "DELETE /api/v1/items/7/watchlist": .http(401, "{}")])
        try await withModel { model, _, _, _, _ in
            model.phase = .ready
            Session.shared.setCredentials(origin: model.origin, token: "saved-bearer")
            await model.refreshLists()
            XCTAssertEqual(model.watchlistIDs, [7])
            await model.setOnWatchlist(try card, listed: false)
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertTrue(model.watchlistIDs.isEmpty)
            XCTAssertNil(model.titleActionError)
        }
    }

    func testConnectPromotesHTTPBeforeLoginAndNoRedirectAPIReads() async throws {
        let promoted = "https://saved.invalid:32443"
        AuthSessionHTTP.configure([
            "HEAD /api/v1/me": .upgraded(promoted + "/api/v1/me"),
            "/api/v1/server": .http(200, server),
            "/api/v1/auth/login": .http(200, #"{"token":"new-bearer","user":{"id":7,"username":"viewer"}}"#),
            "/api/v1/hubs": .http(200, "{}"), "/api/v1/libraries": .http(200, "[]"),
            "/api/v1/live-tv/channels": .http(200, #"{"channels":[],"freshness":"fresh","age_seconds":0}"#)
        ])
        try await withModel { model, settings, vault, _, _ in
            await model.connect("http://saved.invalid:32400")
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertEqual(model.origin, promoted)
            XCTAssertEqual(model.requireAPI().origin, promoted)
            XCTAssertEqual(settings.origin, promoted)
            XCTAssertEqual(Session.shared.credentials.origin, promoted)
            XCTAssertNil(vault.value)
            XCTAssertEqual(AuthSessionHTTP.requests.first?.httpMethod, "HEAD")
            XCTAssertEqual(AuthSessionHTTP.requests.first?.url?.absoluteString, "http://saved.invalid:32400/api/v1/me")
            XCTAssertTrue(AuthSessionHTTP.requests.allSatisfy { $0.value(forHTTPHeaderField: "Authorization") == nil })
            let identity = try XCTUnwrap(AuthSessionHTTP.requests.first { $0.url?.path == "/api/v1/server" })
            XCTAssertEqual(identity.url?.scheme, "https")
            XCTAssertEqual(identity.url?.port, 32443)

            await model.login("viewer", "disposable")
            XCTAssertEqual(model.phase, .ready)
            XCTAssertEqual(vault.value, "new-bearer")
            let login = try XCTUnwrap(AuthSessionHTTP.requests.first { $0.url?.path == "/api/v1/auth/login" })
            XCTAssertEqual(login.url?.scheme, "https")
            XCTAssertEqual(login.url?.port, 32443)
            XCTAssertNil(login.value(forHTTPHeaderField: "Authorization"))

            let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [AuthSessionHTTP.self]
            let noRedirectTransport = URLSession(configuration: config, delegate: LiveTvNoRedirects(), delegateQueue: nil)
            let liveTV = LiveTvAPI(origin: model.requireAPI().origin,
                                   token: Session.shared.credentials.token, session: noRedirectTransport)
            let lineup = try await liveTV.lineup()
            XCTAssertTrue(lineup.channels.isEmpty)
            let read = try XCTUnwrap(AuthSessionHTTP.requests.last { $0.url?.path == "/api/v1/live-tv/channels" })
            XCTAssertEqual(read.url?.scheme, "https")
            XCTAssertEqual(read.url?.port, 32443)
            XCTAssertEqual(read.value(forHTTPHeaderField: "Authorization"), "Bearer new-bearer")
            XCTAssertTrue(AuthSessionHTTP.requests.filter { $0.value(forHTTPHeaderField: "Authorization") != nil }
                .allSatisfy { $0.url?.scheme == "https" && $0.url?.host == "saved.invalid" && $0.url?.port == 32443 })
        }
    }

    func testSavedHTTPBootstrapPromotesBeforeSendingBearerAndPersistsHTTPS() async throws {
        let original = "http://saved.invalid:32400"
        let promoted = "https://saved.invalid:32443"
        AuthSessionHTTP.configure([
            "HEAD /api/v1/me": .upgraded(promoted + "/api/v1/me"),
            "/api/v1/server": .http(200, server),
            "/api/v1/me": .http(200, #"{"id":1,"username":"saved-viewer"}"#),
            "/api/v1/hubs": .http(200, "{}"), "/api/v1/libraries": .http(200, "[]")
        ])
        try await withModel { model, settings, vault, _, _ in
            settings.setServer(origin: original, instanceId: "saved-instance", token: "saved-bearer")
            await model.retrySavedSession()
            XCTAssertEqual(model.phase, .ready)
            XCTAssertEqual(model.origin, promoted)
            XCTAssertEqual(model.requireAPI().origin, promoted)
            XCTAssertEqual(Session.shared.credentials.origin, promoted)
            XCTAssertEqual(settings.origin, promoted)
            XCTAssertEqual(settings.instanceId, "saved-instance")
            XCTAssertEqual(vault.value, "saved-bearer")
            let requests = AuthSessionHTTP.requests
            XCTAssertEqual(requests.first?.httpMethod, "HEAD")
            XCTAssertEqual(requests.first?.url?.absoluteString, original + "/api/v1/me")
            XCTAssertNil(requests.first?.value(forHTTPHeaderField: "Authorization"))
            let identity = try XCTUnwrap(requests.first { $0.url?.path == "/api/v1/server" })
            XCTAssertEqual(identity.url?.scheme, "https")
            XCTAssertNil(identity.value(forHTTPHeaderField: "Authorization"))
            let me = try XCTUnwrap(requests.first { $0.httpMethod == "GET" && $0.url?.path == "/api/v1/me" })
            XCTAssertEqual(me.url?.scheme, "https")
            XCTAssertEqual(me.url?.port, 32443)
            XCTAssertEqual(me.value(forHTTPHeaderField: "Authorization"), "Bearer saved-bearer")
            XCTAssertTrue(requests.filter { $0.url?.scheme == "http" }
                .allSatisfy { $0.httpMethod == "HEAD" && $0.value(forHTTPHeaderField: "Authorization") == nil })
        }
    }

    func testCrossHostHTTPSUpgradeCannotReachLoginOrReceiveSavedBearer() async throws {
        AuthSessionHTTP.configure([
            "HEAD /api/v1/me": .upgraded("https://other.invalid:32443/api/v1/me"),
            "/api/v1/server": .http(200, server)
        ])
        try await withModel { model, settings, vault, _, _ in
            await model.connect("http://saved.invalid:32400")
            XCTAssertNotNil(model.authError)
            XCTAssertNotEqual(model.phase, .needLogin)
            XCTAssertEqual(settings.origin, "https://saved.invalid")
            XCTAssertEqual(vault.value, "saved-bearer")
            XCTAssertNil(Session.shared.credentials.token)
            XCTAssertEqual(AuthSessionHTTP.requests.map { $0.url?.path }, ["/api/v1/me"])
            XCTAssertTrue(AuthSessionHTTP.requests.allSatisfy {
                $0.url?.host == "saved.invalid" && $0.value(forHTTPHeaderField: "Authorization") == nil
            })
        }
    }

    func testSavedHTTPBootstrapRejectsCrossHostUpgradeWithoutSendingItsBearer() async throws {
        AuthSessionHTTP.configure([
            "HEAD /api/v1/me": .upgraded("https://other.invalid:32443/api/v1/me"),
            "/api/v1/server": .http(200, server)
        ])
        try await withModel { model, settings, vault, _, _ in
            settings.setServer(origin: "http://saved.invalid:32400", instanceId: "saved-instance", token: "saved-bearer")
            await model.retrySavedSession()
            XCTAssertEqual(model.phase, .reconnectFailed)
            XCTAssertEqual(settings.origin, "http://saved.invalid:32400")
            XCTAssertEqual(vault.value, "saved-bearer")
            XCTAssertNil(Session.shared.credentials.token)
            XCTAssertFalse(AuthSessionHTTP.requests.isEmpty)
            XCTAssertTrue(AuthSessionHTTP.requests.allSatisfy {
                $0.httpMethod == "HEAD" && $0.url?.path == "/api/v1/me"
                    && $0.url?.host == "saved.invalid" && $0.value(forHTTPHeaderField: "Authorization") == nil
            })
        }
    }

    func testHTTPSConnectUsesSelectedOriginWithoutAnHTTPResolutionProbe() async throws {
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server)])
        try await withModel { model, settings, _, _, _ in
            await model.connect("https://saved.invalid:32443")
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertEqual(settings.origin, "https://saved.invalid:32443")
            XCTAssertEqual(AuthSessionHTTP.requests.map { $0.url?.path }, ["/api/v1/server"])
            XCTAssertTrue(AuthSessionHTTP.requests.allSatisfy { $0.url?.scheme == "https" })
        }
    }

    func testLaunchArgumentsCannotRePairSavedOriginIdentityOrLegacyBearer() async throws {
        try await withModel { _, settings, vault, defaults, _ in
            vault.value = nil
            defaults.set("legacy-saved-bearer", forKey: "plurx.token")
            defaults.setVolatileDomain(["plurx.origin": "https://override.invalid",
                "plurx.instanceId": "other-instance", "plurx.token": "argument-bearer"],
                forName: UserDefaults.argumentDomain)
            XCTAssertEqual(defaults.string(forKey: "plurx.origin"), "https://override.invalid",
                "Reproduce Foundation's merged launch-argument override")
            XCTAssertEqual(settings.origin, "https://saved.invalid")
            XCTAssertEqual(settings.instanceId, "saved-instance")
            XCTAssertEqual(settings.token, "legacy-saved-bearer")
            XCTAssertEqual(vault.value, "legacy-saved-bearer")
        }
    }

    func testAnonymousBootstrap401And403DoNotClearOrRedirectSavedSession() async throws {
        for status in [401, 403] {
            AuthSessionHTTP.configure(["/api/v1/server": .http(status, "{}")])
            try await withModel { model, settings, vault, defaults, _ in
                defaults.setVolatileDomain(["plurx.origin": "https://override.invalid"],
                    forName: UserDefaults.argumentDomain)
                await model.retrySavedSession()
                XCTAssertEqual(model.phase, .reconnectFailed)
                XCTAssertEqual(settings.origin, "https://saved.invalid")
                XCTAssertEqual(settings.instanceId, "saved-instance")
                XCTAssertEqual(vault.value, "saved-bearer")
                XCTAssertFalse(AuthSessionHTTP.requests.isEmpty)
                XCTAssertTrue(AuthSessionHTTP.requests.allSatisfy {
                    $0.url?.host == "saved.invalid" && $0.value(forHTTPHeaderField: "Authorization") == nil
                })
            }
        }
    }

    func testBootstrapTimeoutPreservesSavedOriginIdentityAndToken() async throws {
        AuthSessionHTTP.configure(["/api/v1/server": .failed(.timedOut)])
        try await withModel { model, settings, vault, _, _ in
            await model.retrySavedSession()
            XCTAssertEqual(model.phase, .reconnectFailed)
            XCTAssertEqual(settings.origin, "https://saved.invalid")
            XCTAssertEqual(settings.instanceId, "saved-instance")
            XCTAssertEqual(vault.value, "saved-bearer")
            XCTAssertTrue(AuthSessionHTTP.requests.allSatisfy { $0.value(forHTTPHeaderField: "Authorization") == nil })
        }
    }

    func testWrongInstanceNeverReceivesTheSavedBearer() async throws {
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, #"{"instance_id":"other-instance"}"#)])
        try await withModel { model, settings, vault, _, _ in
            await model.retrySavedSession()
            XCTAssertEqual(model.phase, .reconnectFailed)
            XCTAssertEqual(settings.origin, "https://saved.invalid")
            XCTAssertEqual(settings.instanceId, "saved-instance")
            XCTAssertEqual(vault.value, "saved-bearer")
            XCTAssertEqual(AuthSessionHTTP.requests.map { $0.url?.path }, ["/api/v1/server"])
            XCTAssertNil(AuthSessionHTTP.requests.first?.value(forHTTPHeaderField: "Authorization"))
            XCTAssertNil(Session.shared.credentials.token)
        }
    }

    func testAuthenticatedBootstrapTimeoutDoesNotDiscardSavedPairing() async throws {
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server), "/api/v1/me": .failed(.timedOut)])
        try await withModel { model, settings, vault, _, _ in
            await model.retrySavedSession()
            XCTAssertEqual(model.phase, .reconnectFailed)
            XCTAssertEqual(settings.origin, "https://saved.invalid")
            XCTAssertEqual(settings.instanceId, "saved-instance")
            XCTAssertEqual(vault.value, "saved-bearer")
            XCTAssertEqual(AuthSessionHTTP.requests.last?.value(forHTTPHeaderField: "Authorization"), "Bearer saved-bearer")
        }
    }

    func testVerifiedSavedServerCanRejectAnExpiredToken() async throws {
        for status in [401, 403] {
            AuthSessionHTTP.configure(["/api/v1/server": .http(200, server), "/api/v1/me": .http(status, "{}")])
            try await withModel { model, settings, vault, _, _ in
                await model.retrySavedSession()
                XCTAssertEqual(model.phase, .needLogin)
                XCTAssertNil(vault.value)
                XCTAssertEqual(settings.origin, "https://saved.invalid")
                XCTAssertEqual(AuthSessionHTTP.requests.last?.value(forHTTPHeaderField: "Authorization"), "Bearer saved-bearer")
            }
        }
    }

    func testChangeServerWinsAgainstLateBootstrapResponse() async throws {
        let entered = expectation(description: "identity request pending")
        AuthSessionHTTP.configure(["/api/v1/server": .held], entered: { entered.fulfill() })
        try await withModel { model, settings, vault, _, _ in
            let pending = Task { await model.retrySavedSession() }
            await fulfillment(of: [entered], timeout: patience)
            model.changeServer()
            AuthSessionHTTP.releaseHeld(status: 200, body: server)
            await pending.value
            XCTAssertEqual(model.phase, .needServer)
            XCTAssertFalse(model.busy)
            XCTAssertEqual(settings.origin, "")
            XCTAssertNil(vault.value)
            XCTAssertNil(Session.shared.credentials.token)
            XCTAssertEqual(AuthSessionHTTP.requests.count, 1, "The superseded bootstrap must not send /me")
        }
    }

    func testChangeServerWinsAgainstLateLoginSuccess() async throws {
        let entered = expectation(description: "login request pending")
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server), "/api/v1/auth/login": .held],
            entered: { entered.fulfill() })
        try await withModel { model, settings, vault, _, _ in
            await model.connect("https://saved.invalid")
            let pending = Task { await model.login("viewer", "disposable") }
            await fulfillment(of: [entered], timeout: patience)
            model.changeServer()
            AuthSessionHTTP.releaseHeld(status: 200, body: #"{"token":"late-bearer","user":{"id":7,"username":"viewer"}}"#)
            await pending.value
            XCTAssertEqual(model.phase, .needServer)
            XCTAssertFalse(model.busy)
            XCTAssertEqual(settings.origin, "")
            XCTAssertNil(vault.value)
            XCTAssertNil(Session.shared.credentials.token)
        }
    }

    private let deviceStart = #"{"id":"request-1","code":"K7QM-2XRD","secret":"poll-secret","expires_in":300,"interval":2}"#

    func testAnApprovedDeviceSignInIsAdoptedLikeAPasswordSignIn() async throws {
        AuthSessionHTTP.configure([
            "/api/v1/server": .http(200, server),
            "/api/v1/auth/device-sign-ins": .http(201, deviceStart),
            "/api/v1/auth/device-sign-ins/request-1/poll":
                .http(200, #"{"status":"approved","token":"device-bearer","user":{"id":7,"username":"viewer"}}"#)
        ])
        try await withModel { model, settings, vault, _, _ in
            await model.connect("https://saved.invalid")
            let controller = DeviceSignInController(sleep: { _ in })
            await controller.run(model: model)
            XCTAssertEqual(model.phase, .ready)
            XCTAssertFalse(model.busy)
            XCTAssertEqual(model.username, "viewer")
            XCTAssertEqual(settings.userId, 7)
            XCTAssertEqual(vault.value, "device-bearer")
            XCTAssertEqual(Session.shared.credentials.token, "device-bearer")
            let unauthenticated = AuthSessionHTTP.requests.filter { $0.url?.path.hasPrefix("/api/v1/auth/device-sign-ins") == true }
            XCTAssertEqual(unauthenticated.count, 2)
            XCTAssertTrue(unauthenticated.allSatisfy { $0.value(forHTTPHeaderField: "Authorization") == nil })
        }
    }

    func testAServerWithoutDeviceSignInLeavesThePasswordForm() async throws {
        AuthSessionHTTP.configure([
            "/api/v1/server": .http(200, server),
            "/api/v1/auth/device-sign-ins": .http(404, "{}")
        ])
        try await withModel { model, _, vault, _, _ in
            await model.connect("https://saved.invalid")
            let controller = DeviceSignInController(sleep: { _ in })
            await controller.run(model: model)
            XCTAssertEqual(controller.state, .hidden)
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertNil(model.authError)
            XCTAssertNil(vault.value)
        }
    }

    func testAPassingStartFailureIsRetriedWithBackoffUntilACodeArrives() async throws {
        let unreachable: [AuthSessionHTTP.Answer] = [.http(429, "{}"), .failed(.notConnectedToInternet), .http(503, "{}")]
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server), "/api/v1/auth/device-sign-ins": unreachable[0]])
        try await withModel { model, _, _, _, _ in
            await model.connect("https://saved.invalid")
            var waits: [Int] = []
            var states: [DeviceSignInController.State] = []
            var controller: DeviceSignInController!
            controller = DeviceSignInController(sleep: { [server, deviceStart] seconds in
                waits.append(seconds)
                states.append(controller.state)
                guard seconds >= 30 else { return }
                let next: AuthSessionHTTP.Answer = waits.count < unreachable.count
                    ? unreachable[waits.count] : .http(201, deviceStart)
                AuthSessionHTTP.replaceAnswers([
                    "/api/v1/server": .http(200, server),
                    "/api/v1/auth/device-sign-ins": next,
                    "/api/v1/auth/device-sign-ins/request-1/poll": .http(200, #"{"status":"denied"}"#)
                ])
            })
            await controller.run(model: model)
            XCTAssertEqual(waits, [30, 60, 60, 2])
            XCTAssertEqual(Array(states.prefix(3)), [.retrying, .retrying, .retrying])
            XCTAssertEqual(controller.state, .denied)
        }
    }

    func testLeavingDuringTheBackoffStopsAsking() async throws {
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server), "/api/v1/auth/device-sign-ins": .http(500, "{}")])
        try await withModel { model, _, _, _, _ in
            await model.connect("https://saved.invalid")
            let controller = DeviceSignInController(sleep: { _ in throw CancellationError() })
            await controller.run(model: model)
            XCTAssertEqual(controller.state, .retrying)
            XCTAssertEqual(requestCount("/api/v1/auth/device-sign-ins"), 1)
        }
    }

    func testADeclinedDeviceSignInStopsUntilANewCodeIsAsked() async throws {
        AuthSessionHTTP.configure([
            "/api/v1/server": .http(200, server),
            "/api/v1/auth/device-sign-ins": .http(201, deviceStart),
            "/api/v1/auth/device-sign-ins/request-1/poll": .http(200, #"{"status":"denied"}"#)
        ])
        try await withModel { model, _, vault, _, _ in
            await model.connect("https://saved.invalid")
            let controller = DeviceSignInController(sleep: { _ in })
            await controller.run(model: model)
            await controller.run(model: model)
            XCTAssertEqual(controller.state, .denied)
            XCTAssertEqual(requestCount("/api/v1/auth/device-sign-ins"), 1)
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertNil(vault.value)
        }
    }

    #if !os(tvOS)
    private let nearbyPath = "/api/v1/auth/device-sign-ins/nearby"
    private let nearbyClaimPath = "/api/v1/auth/device-sign-ins/a/claim"
    private let nearbyBoth = #"{"requests":[{"id":"a","device":"Apple TV","expires_in":120,"choices":[12,47,83]},{"id":"b","device":"iPad","expires_in":200,"choices":[21,54,90]}],"poll_after":10}"#
    private let nearbyLast = #"{"requests":[],"poll_after":null}"#

    private func signedIn(_ model: AppModel) {
        model.phase = .ready
        Session.shared.setCredentials(origin: model.origin, token: "saved-bearer")
    }

    func testNearbyPollingStopsWhenToldNotToAskAgain() async throws {
        AuthSessionHTTP.configure([nearbyPath: .http(200, nearbyBoth)])
        try await withModel { model, _, _, defaults, _ in
            signedIn(model)
            var waits: [Int] = []
            var offers: [String?] = []
            var controller: DeviceSignInNearbyController!
            controller = DeviceSignInNearbyController(defaults: defaults, sleep: { [nearbyPath, nearbyLast] seconds in
                waits.append(seconds)
                offers.append(controller.offer?.id)
                AuthSessionHTTP.replaceAnswers([nearbyPath: .http(200, nearbyLast)])
            })
            await controller.run(model: model, active: true)
            XCTAssertEqual(waits, [10])
            XCTAssertEqual(offers, ["a"])
            XCTAssertNil(controller.offer)
            XCTAssertEqual(requestCount(nearbyPath), 2)
        }
    }

    func testNearbyPollingStopsOnARefusalAndStaysOffWhenTurnedOff() async throws {
        for status in [401, 404] {
            AuthSessionHTTP.configure([nearbyPath: .http(status, "{}")])
            try await withModel { model, _, _, defaults, _ in
                signedIn(model)
                let controller = DeviceSignInNearbyController(defaults: defaults, sleep: { _ in
                    XCTFail("kept polling after \(status)")
                    throw CancellationError()
                })
                await controller.run(model: model, active: true)
                XCTAssertEqual(requestCount(nearbyPath), 1)
                XCTAssertEqual(model.phase, .ready)
            }
        }
        AuthSessionHTTP.configure([nearbyPath: .http(200, nearbyBoth)])
        try await withModel { model, _, _, defaults, _ in
            signedIn(model)
            let controller = DeviceSignInNearbyController(defaults: defaults, sleep: { _ in throw CancellationError() })
            await controller.run(model: model, active: false)
            defaults.set(false, forKey: DeviceSignInNearbyController.enabledKey)
            await controller.run(model: model, active: true)
            XCTAssertEqual(requestCount(nearbyPath), 0)
            XCTAssertNil(controller.offer)
        }
    }

    func testAWrongNearbyNumberIsNeverOfferedAgain() async throws {
        AuthSessionHTTP.configure([
            nearbyPath: .http(200, nearbyBoth),
            nearbyClaimPath: .http(409, #"{"code":"sign_in_match_wrong","message":"wrong"}"#)
        ])
        try await withModel { model, _, _, defaults, _ in
            signedIn(model)
            let controller = DeviceSignInNearbyController(defaults: defaults, sleep: { _ in throw CancellationError() })
            await controller.run(model: model, active: true)
            XCTAssertEqual(controller.offer?.id, "a")
            await controller.pick(12, model: model)
            XCTAssertEqual(controller.notice, DeviceSignInNearbyController.wrongNumber)
            XCTAssertNil(controller.offer)
            XCTAssertNil(controller.claim)
            // The next one follows the message, without waiting for a poll.
            controller.dismissNotice()
            XCTAssertEqual(controller.offer?.id, "b")
            XCTAssertEqual(requestCount(nearbyPath), 1)
            // The server still listing the wrong one changes nothing.
            await controller.run(model: model, active: true)
            XCTAssertEqual(controller.offer?.id, "b")
        }
    }

    func testNotMeRetiresOneRequestAndMutesOnlyAfterTheLast() async throws {
        AuthSessionHTTP.configure([nearbyPath: .http(200, nearbyBoth)])
        try await withModel { model, _, _, defaults, _ in
            signedIn(model)
            let controller = DeviceSignInNearbyController(defaults: defaults, sleep: { _ in throw CancellationError() })
            await controller.run(model: model, active: true)
            controller.notMe()
            XCTAssertEqual(controller.offer?.id, "b")
            XCTAssertEqual(controller.muteRemaining, 0)
            await controller.run(model: model, active: true)
            XCTAssertEqual(controller.offer?.id, "b")
            controller.notMe()
            XCTAssertNil(controller.offer)
            XCTAssertGreaterThan(controller.muteRemaining, 590)
            // Neither comes back once the quiet is over.
            defaults.removeObject(forKey: DeviceSignInNearbyController.mutedUntilKey)
            await controller.run(model: model, active: true)
            XCTAssertNil(controller.offer)
        }
    }

    func testARightNearbyNumberOpensTheApprovalAndSignOutDropsIt() async throws {
        AuthSessionHTTP.configure([
            nearbyPath: .http(200, nearbyBoth),
            nearbyClaimPath: .http(200, #"{"id":"a","device":"Apple TV","address":"192.168.1.9","same_network":true,"expires_in":100}"#)
        ])
        try await withModel { model, _, _, defaults, _ in
            signedIn(model)
            let controller = DeviceSignInNearbyController(defaults: defaults, sleep: { _ in throw CancellationError() })
            await controller.run(model: model, active: true)
            await controller.pick(47, model: model)
            XCTAssertEqual(controller.claim?.id, "a")
            XCTAssertNil(controller.offer)
            // Going inactive under the approval sheet keeps it.
            await controller.run(model: model, active: false)
            XCTAssertEqual(controller.claim?.id, "a")
            model.changeServer()
            await controller.run(model: model, active: true)
            XCTAssertNil(controller.claim)
            XCTAssertNil(controller.offer)
        }
    }
    #endif

    func testChangeServerWinsAgainstLateConnectSuccess() async throws {
        let entered = expectation(description: "candidate identity request pending")
        AuthSessionHTTP.configure(["/api/v1/server": .held], entered: { entered.fulfill() })
        try await withModel { model, settings, vault, _, _ in
            let pending = Task { await model.connect("https://candidate.invalid") }
            await fulfillment(of: [entered], timeout: patience)
            model.changeServer()
            AuthSessionHTTP.releaseHeld(status: 200, body: server)
            await pending.value
            XCTAssertEqual(model.phase, .needServer)
            XCTAssertFalse(model.busy)
            XCTAssertEqual(settings.origin, "")
            XCTAssertNil(vault.value)
            XCTAssertNil(Session.shared.credentials.token)
        }
    }

    func testOldHome401CannotSignOutANewLoginOrBlockItsHomeLoad() async throws {
        let entered = expectation(description: "old home request pending")
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server),
            "/api/v1/me": .http(200, #"{"id":1,"username":"saved-viewer"}"#),
            "/api/v1/hubs": .held, "/api/v1/libraries": .http(200, "[]")],
            entered: { entered.fulfill() })
        try await withModel { model, settings, vault, _, _ in
            let oldBootstrap = Task { await model.retrySavedSession() }
            await fulfillment(of: [entered], timeout: patience)
            model.changeServer()
            AuthSessionHTTP.replaceAnswers(["/api/v1/server": .http(200, server),
                "/api/v1/auth/login": .http(200, #"{"token":"new-bearer","user":{"id":7,"username":"new-viewer"}}"#),
                "/api/v1/hubs": .http(200, "{}"), "/api/v1/libraries": .http(200, "[]")])
            await model.connect("https://new.invalid")
            let newHomeCompleted = expectation(description: "new login and home finish independently")
            let newLogin = Task {
                await model.login("new-viewer", "disposable")
                newHomeCompleted.fulfill()
            }
            // Returning from the new Home request before the old response is
            // released proves it did not coalesce behind the old task.
            await fulfillment(of: [newHomeCompleted], timeout: patience)
            XCTAssertEqual(model.phase, .ready)
            XCTAssertFalse(model.homeLoading)
            AuthSessionHTTP.releaseHeld(status: 401, body: "{}")
            await oldBootstrap.value
            await newLogin.value
            XCTAssertEqual(model.phase, .ready)
            XCTAssertEqual(settings.origin, "https://new.invalid")
            XCTAssertEqual(vault.value, "new-bearer")
            XCTAssertEqual(Session.shared.credentials.token, "new-bearer")
            XCTAssertNil(model.homeError)
            XCTAssertTrue(AuthSessionHTTP.requests.contains { $0.url?.host == "new.invalid" && $0.url?.path == "/api/v1/hubs" })
        }
    }

    func testTemporaryAcceptanceHome401PreservesSavedAccount() async throws {
        AuthSessionHTTP.configure(["/api/v1/server": .http(200, server),
            "/api/v1/me": .http(200, #"{"id":7,"username":"temporary-viewer"}"#),
            "/api/v1/hubs": .http(401, "{}"), "/api/v1/libraries": .http(200, "[]")])
        try await withModel { model, settings, vault, defaults, _ in
            defaults.setVolatileDomain(["plurx.token": "temporary-bearer"], forName: UserDefaults.argumentDomain)
            model.testAcceptanceLaunch = PlaybackAcceptanceLaunch(requestedOrigin: "https://temporary.invalid",
                itemId: 1, fileId: 2, startMs: 0, durationMs: 1_000, title: "Disposable", height: nil, probesEnabled: false)
            await model.retrySavedSession()
            XCTAssertEqual(model.phase, .reconnectFailed)
            XCTAssertEqual(settings.origin, "https://saved.invalid")
            XCTAssertEqual(settings.instanceId, "saved-instance")
            XCTAssertEqual(settings.username, "saved-viewer")
            XCTAssertEqual(settings.userId, 1)
            XCTAssertEqual(vault.value, "saved-bearer")
            XCTAssertNil(Session.shared.credentials.token)
        }
    }

    func testPartialAcceptanceCredentialsDoNotSendSavedBearerToTheLab() async throws {
        for environment in [
            ["PLURX_LAB_INSTANCE_ID": "lab-instance"],
            ["PLURX_LAB_BEARER": "lab-bearer"],
            ["PLURX_LAB_INSTANCE_ID": "lab-instance", "PLURX_LAB_BEARER": ""],
        ] {
            AuthSessionHTTP.configure(["/api/v1/server": .http(200, #"{"instance_id":"lab-instance"}"#),
                "/api/v1/me": .http(200, #"{"id":7,"username":"lab-viewer"}"#)])
            try await withModel { model, settings, vault, _, _ in
                model.testAcceptanceLaunch = PlaybackAcceptanceLaunch(requestedOrigin: "https://temporary.invalid",
                    itemId: 1, fileId: 2, startMs: 0, durationMs: 1_000, title: "Disposable", height: nil, probesEnabled: false)
                model.testAcceptanceEnvironment = environment
                await model.retrySavedSession()
                XCTAssertEqual(model.phase, .reconnectFailed)
                XCTAssertTrue(AuthSessionHTTP.requests.isEmpty)
                XCTAssertEqual(settings.origin, "https://saved.invalid")
                XCTAssertEqual(settings.instanceId, "saved-instance")
                XCTAssertEqual(vault.value, "saved-bearer")
                XCTAssertNil(Session.shared.credentials.token)
            }
        }
    }

    func testOldLogoutCannotClearANewerConnectBusyState() async throws {
        let entered = expectation(description: "logout pending")
        let gate = LogoutGate()
        try await withModel(logoutRequest: { _, _ in entered.fulfill(); await gate.wait() }) { model, _, _, _, _ in
            Session.shared.setCredentials(origin: "https://saved.invalid", token: "saved-bearer")
            model.logout()
            await fulfillment(of: [entered], timeout: patience)
            model.changeServer()
            let connecting = expectation(description: "new connect pending")
            AuthSessionHTTP.configure(["/api/v1/server": .held], entered: { connecting.fulfill() })
            let newConnect = Task { await model.connect("https://new.invalid") }
            await fulfillment(of: [connecting], timeout: patience)
            XCTAssertTrue(model.busy)
            await gate.finish()
            await model.waitForLogoutForTesting()
            XCTAssertTrue(model.busy, "The stale logout must leave the new connect's spinner alone")
            AuthSessionHTTP.releaseHeld(status: 200, body: server)
            await newConnect.value
            XCTAssertEqual(model.phase, .needLogin)
            XCTAssertFalse(model.busy)
        }
    }

    func testRecoveryActionsStayAvailableDuringDiscoveryAndChangeServerWins() async throws {
        let entered = expectation(description: "saved-server discovery pending")
        let gate = LogoutGate()
        AuthSessionHTTP.configure(["/api/v1/server": .failed(.timedOut)])
        try await withModel(findSavedServers: {
            entered.fulfill()
            await gate.wait()
            return []
        }) { model, _, vault, _, _ in
            let pending = Task { await model.retrySavedSession() }
            await fulfillment(of: [entered], timeout: patience)
            XCTAssertEqual(model.phase, .reconnectFailed,
                "ReconnectView must expose retry and server choice before discovery finishes")
            XCTAssertTrue(model.authError?.contains("Searching this network") == true)
            XCTAssertEqual(vault.value, "saved-bearer")
            model.changeServer()
            await gate.finish()
            await pending.value
            XCTAssertEqual(model.phase, .needServer)
            XCTAssertNil(model.authError)
        }
    }
}
#endif

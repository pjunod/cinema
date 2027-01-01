import Combine
import Foundation

enum Phase: Equatable {
    case loading      // checking a saved session on launch
    case needServer   // no server yet, or the saved one is gone
    case needLogin    // server reachable, needs credentials
    case reconnectFailed // saved credentials are intact; the server is temporarily unreachable
    case ready        // authenticated
}

/// Single source of truth for the app: session lifecycle (silent reconnect,
/// connect, login, logout) plus the home hubs/libraries and async loaders the
/// screens call. Setting `Session.shared` here changes auth for every following
/// request, image, and media URL at once.
@MainActor
final class AppModel: ObservableObject {
    @Published var phase: Phase = .loading {
        didSet {
            #if os(tvOS)
            shareSignInWithTopShelf()
            #endif
        }
    }
    @Published var busy = false
    @Published var authError: String?

    @Published var hubs = Hubs()
    /// The reader's Home order and custom rows; nil is the standard Home.
    @Published var homeRows: HomeRows?
    /// The last read of them failed. With none held, every local library is a
    /// row; a read still in flight draws none, so an Off library never flashes.
    @Published var homeRowsFailed = false
    private var homeRowsTask: Task<Void, Never>?
    /// The reader's lists, newest first; empty hides their Home rows.
    @Published var watchlist: [Item] = []
    @Published var favorites: [Item] = []
    /// Everything on the reader's watchlist, not only what its Home row shows.
    @Published private(set) var watchlistIDs: Set<Int> = []
    private var watchlistBusy: Set<Int> = []
    /// Bumped by every list change and read; an answer older than the latest is dropped.
    private var listRevision = 0
    /// A title's watched state changed here. Screens that hold their own copy
    /// of the title take the new state from it instead of waiting for a reload.
    let titleChanges = PassthroughSubject<Item, Never>()
    /// Why the last long-press action did not happen; shown once at the root.
    @Published var titleActionError: String?
    @Published var comingSoon: [ComingSoonEntry] = []
    @Published var libraries: [Library] = []
    /// Whether another server's libraries are shared with this viewer. Nil
    /// until the server has answered; Encore on television then keeps one
    /// Libraries tab, so nothing is out of reach meanwhile.
    @Published var hasSharedLibraries: Bool?
    @Published var libraryPreviews: [Int: [Item]] = [:]
    /// Each library's title count, from the read behind its preview.
    @Published var libraryTotals: [Int: Int] = [:]
    /// Other servers' libraries and history, under Encore. See `loadShared`.
    @Published var sharedServers: [SharedServer] = []
    @Published var sharedContinue: [Item] = []
    var sharedBook = SharedShelvesBook()
    /// The other servers' libraries Home shows, by layout key. See `loadHomeShared`.
    @Published var homeShared: [String: HomeSharedLibrary] = [:]
    @Published var homeLoading = true
    @Published var homeError: String?
    @Published var libraryGrouping: LibraryGrouping
    /// Which optional areas the server has switched on; drives which top-level
    /// tabs and entries HomeView shows. Starts (and resets) to `.all` so an
    /// unknown or older server never hides anything, and a failed refresh keeps
    /// the last answer rather than flapping tabs in and out.
    @Published var features: ServerFeatures = .all

    @Published var audioLang: String
    @Published var subLang: String
    @Published var autoplay: Bool
    @Published var layout: ViewerLayout
    @Published var theme: ViewerTheme
    @Published var appearance: ViewerAppearance
    @Published var posterSize: PosterSize
    @Published var subtitleReadiness: SubtitleReadiness
    @Published var playbackQuality: PlaybackQuality
    @Published var hdrDisplayPeak: HDRDisplayPeak
    @Published var autoSkip: Bool
    @Published var offlineQuality: OfflineQuality
    @Published var offlineNetwork: OfflineNetworkPolicy

    /// Starts as the app launches so iOS asks for local-network access before
    /// a person reaches Connect or Sign in. ConnectView observes this object
    /// directly so browser changes redraw without being relayed through the
    /// rest of AppModel.
    let discovery: ServerDiscovery

    /// The node serving this session. It moves when another node of the same
    /// cluster takes over; `identityOrigin` does not.
    private(set) var origin: String
    private(set) var username: String?
    private(set) var userId: Int?
    private(set) var serverName: String?
    private(set) var serverHostname: String?
    private(set) var displayAwareAuto = false
    private(set) var autoAbr = false
    private(set) var displayAwareAutoProtocol: String?

    private let settings: SettingsStore
    private let makeAPI: (String) -> PlurxAPI
    private let findSavedServers: (() async -> [DiscoveredServer])?
    private let resolveServer: ((DiscoveredServer) async throws -> String)?
    /// Node labels learned while signed in, kept for the picker after leaving
    /// a server. In memory only: the saved copy goes with the server.
    private var knownNodes: [String: [ClusterNode]] = [:]
    private var originMoveObserver: UUID?
    private let logoutRequest: ((String, String) async throws -> Void)?
    #if os(tvOS)
    var topShelf = TopShelfPublisher()
    /// A title chosen on the home screen, held until the app can open it.
    @Published private(set) var topShelfRequest: TopShelfLink?
    #endif
    private var authenticationGeneration: UInt64 = 0
    /// Changes with every sign-in and sign-out, so an owner outside this class
    /// can tell that an answer belongs to a session that has ended.
    var authenticationEpoch: UInt64 { authenticationGeneration }
    private var transientAuthentication = false
    #if DEBUG
    var testAcceptanceLaunch: PlaybackAcceptanceLaunch?
    var testAcceptanceEnvironment: [String: String]?
    #endif
    private var api: PlurxAPI?
    private var homeLoadTask: Task<Void, Never>?
    private var logoutTask: Task<Void, Never>?
    private struct HomeLoadOwner: Equatable {
        let generation: UInt64
        /// Changes with the account or server, not with the node serving it.
        let authorization: UInt64
    }
    private var homeLoadOwner: HomeLoadOwner?

    /// `startServices` browses the LAN and restores the saved session. It has no
    /// default: every browser resolves each server on the network in turn on the
    /// queue all connections share, so tests that started one delayed each other.
    init(startServices: Bool, settings: SettingsStore = SettingsStore(),
         makeAPI: @escaping (String) -> PlurxAPI = { PlurxAPI(origin: $0) },
         findSavedServers: (() async -> [DiscoveredServer])? = nil,
         resolveServer: ((DiscoveredServer) async throws -> String)? = nil,
         logoutRequest: ((String, String) async throws -> Void)? = nil) {
        self.settings = settings
        self.makeAPI = makeAPI
        self.findSavedServers = findSavedServers
        self.resolveServer = resolveServer
        self.logoutRequest = logoutRequest
        discovery = ServerDiscovery()
        #if os(tvOS) && DEBUG && targetEnvironment(simulator)
        // A UI journey's fixture server is gone when the next journey starts.
        // Waiting for that saved address costs the whole 30 s request timeout.
        // Neither Release nor a real Apple TV has this seam.
        if ProcessInfo.processInfo.arguments.contains("-plurx.uiForgetServer") { settings.clearServer() }
        #endif
        origin = settings.origin
        username = settings.username
        userId = settings.userId
        audioLang = settings.audioLang
        subLang = settings.subLang
        autoplay = settings.autoplay
        layout = settings.layout
        theme = settings.theme
        appearance = settings.appearance
        posterSize = settings.posterSize
        subtitleReadiness = settings.subtitleReadiness
        playbackQuality = settings.playbackQuality
        hdrDisplayPeak = settings.hdrDisplayPeak
        autoSkip = settings.autoSkip
        libraryGrouping = settings.libraryGrouping
        offlineQuality = settings.offlineQuality
        offlineNetwork = settings.offlineNetwork
        originMoveObserver = Session.shared.observeOriginMoves { [weak self] previous, current in
            self?.followOrigin(from: previous, to: current)
        }
        #if DEBUG
        // Simulator visual evidence uses the shipping shell and owners without
        // contacting a server or touching a viewer's media. Release has no seam.
        if ProcessInfo.processInfo.arguments.contains("-meridian-ui-fixture") {
            layout = .meridian
            theme = .meridian
            appearance = .dark
            settings.theme = .meridian
            phase = .ready
            homeLoading = false
            libraries = [Library(id: 1, name: "Movies", kind: "movie"), Library(id: 2, name: "Series", kind: "show")]
            hubs = Hubs(
                continueWatching: [Item(id: 7, kind: "movie", title: "The Meridian Signal", year: 2026,
                    overview: "An engineer follows a mysterious transmission across the midnight city, finding an unlikely ally at the last station before dawn.",
                    poster: "meridian-fixture:signal:poster", backdrop: "meridian-fixture:signal:backdrop", runtimeMs: 7_200_000, watch: Watch(positionMs: 900_000, watched: false))],
                nextUp: [Item(id: 8, kind: "episode", title: "After the Crossing", poster: "meridian-fixture:night:poster", showTitle: "Night Routes")],
                recentlyAdded: [Item(id: 9, kind: "movie", title: "Beyond the Horizon", poster: "meridian-fixture:horizon:poster")]
            )
            return
        }
        #endif
        guard startServices else { return }
        discovery.start()
        let generation = authenticationGeneration
        Task {
            // Give NWBrowser a turn to enter its permission-gated operation
            // before a saved-session request starts.
            await Task.yield()
            guard generation == authenticationGeneration else { return }
            await bootstrap()
        }
    }

    deinit { if let originMoveObserver { Session.shared.removeOriginMoveObserver(originMoveObserver) } }

    /// Keys what is stored for this account, and the identity of the screens
    /// that show it, so a change of node neither loses nor rebuilds them.
    var identityOrigin: String {
        let saved = transientAuthentication ? "" : settings.identityOrigin
        return saved.isEmpty ? origin : saved
    }

    var diagnosticNamespace: String {
        guard let userId, let instance = settings.instanceId,
              let identity = RemoteSecretStorage.scopedIdentity(origin: identityOrigin, instance: instance, userID: userId) else { return "anonymous" }
        return String(identity.dropFirst("origin-v1:".count))
    }

    func requireAPI() -> PlurxAPI {
        if let api { return api }
        let a = makeAPI(origin)
        api = a
        return a
    }

    /// Read live for every decision. In particular, Apple TV output format can
    /// change in Settings without the app relaunching.
    func caps() -> DeviceCaps { Caps.capsDocument(displayPeak: hdrDisplayPeak) }

    // MARK: - Session lifecycle

    private func bootstrap() async {
        let generation = authenticationGeneration
        #if DEBUG
        // Physical acceptance must use the argument the lab supplied, not a
        // previously saved server. Never rediscover another ingress when that
        // proxy cannot be reached: the resulting playback would be unshaped.
        let acceptance = testAcceptanceLaunch ?? PlaybackAcceptanceLaunch.current()
        transientAuthentication = acceptance != nil
        let pin = acceptance == nil ? settings.pinInForce : nil
        let savedOrigin = acceptance?.requestedOrigin ?? pin?.url ?? settings.origin
        let savedToken: String?
        let expectedInstance: String?
        if acceptance != nil {
            guard let credentials = settings.acceptanceBootstrapCredentials(
                environment: testAcceptanceEnvironment ?? ProcessInfo.processInfo.environment
            ) else {
                authError = "Acceptance launch requires both the lab bearer and server identity."
                phase = .reconnectFailed
                return
            }
            savedToken = credentials.token
            expectedInstance = credentials.instanceId
        } else {
            savedToken = settings.token
            expectedInstance = settings.instanceId
        }
        #else
        let pin = settings.pinInForce
        let savedOrigin = pin?.url ?? settings.origin
        let savedToken = settings.token
        let expectedInstance = settings.instanceId
        #endif
        guard !savedOrigin.isEmpty else {
            #if DEBUG
            if acceptance != nil {
                authError = "Acceptance launch has no valid shaping proxy origin."
                phase = .reconnectFailed
                return
            }
            #endif
            phase = .needServer
            return
        }

        #if DEBUG
        if acceptance != nil {
            // A saved bearer belongs to the original server instance. Probe
            // the proxy without credentials on the device before attaching
            // that bearer, and refuse a proxy that is unreachable or points
            // at another server. This is also an on-device route readback:
            // the proxy must observe this API request before any media starts.
            do {
                let server = try await makeAPI(savedOrigin).serverInfo()
                guard generation == authenticationGeneration else { return }
                guard let actual = server.instanceId,
                      let expected = expectedInstance,
                      !expected.isEmpty,
                      actual.caseInsensitiveCompare(expected) == .orderedSame
                else {
                    authError = "Acceptance proxy did not match the saved server identity."
                    phase = .reconnectFailed
                    return
                }
            } catch {
                guard generation == authenticationGeneration else { return }
                authError = "Acceptance proxy API was unreachable on this device."
                phase = .reconnectFailed
                return
            }
        }
        #endif

        guard generation == authenticationGeneration else { return }
        Session.shared.setCredentials(origin: savedOrigin, token: nil)
        configureCluster(id: expectedInstance)
        Session.shared.pin(pin)
        origin = savedOrigin
        api = makeAPI(savedOrigin)

        guard let savedToken else {
            do {
                let resolved = try await requireAPI().connectionOrigin()
                guard generation == authenticationGeneration else { return }
                origin = resolved
                api = makeAPI(resolved)
                Session.shared.setCredentials(origin: resolved, token: nil)
                if !transientAuthentication {
                    settings.setServer(origin: resolved, instanceId: settings.instanceId, token: nil)
                }
                phase = .needLogin
            } catch {
                guard generation == authenticationGeneration else { return }
                let changed = ServerTrust.shared.failureMessage(for: savedOrigin)
                if !transientAuthentication, await mayUseAnyNode(generation: generation) {
                    standDown(to: savedOrigin)
                    showReconnectFailure(searching: true)
                    if await recoverSavedSession(from: savedOrigin, token: nil, generation: generation) { return }
                    guard ownsRecovery(generation) else { return }
                }
                guard generation == authenticationGeneration else { return }
                if changed == nil, !transientAuthentication, settings.pinInForce != nil { return showPinnedFailure() }
                authError = changed ?? error.localizedDescription
                phase = .reconnectFailed
            }
            return
        }
        var verifiedSavedOrigin = false
        do {
            let resolved = try await requireAPI().connectionOrigin()
            guard generation == authenticationGeneration else { return }
            origin = resolved
            api = makeAPI(resolved)
            Session.shared.setCredentials(origin: resolved, token: nil)
            var serving = resolved
            // A saved address can now name another server. Prove the saved
            // instance without credentials before sending its bearer there.
            if let expected = expectedInstance, !expected.isEmpty {
                let server = try await requireAPI().serverInfo()
                guard generation == authenticationGeneration else { return }
                guard Session.shared.recordProof(resolved, instanceId: server.instanceId, clusterId: expected) else {
                    // The address was given to something else. The cluster may
                    // still be answering at its other nodes.
                    if !transientAuthentication, await mayUseAnyNode(generation: generation) {
                        standDown(to: savedOrigin)
                        showReconnectFailure(searching: true)
                        if await recoverSavedSession(from: savedOrigin, token: savedToken, generation: generation) { return }
                        guard ownsRecovery(generation) else { return }
                    }
                    guard generation == authenticationGeneration else { return }
                    authError = "This address no longer identifies your saved server. Your sign-in is still saved."
                    phase = .reconnectFailed
                    return
                }
                if !transientAuthentication {
                    guard let allowed = await honourPin(server, at: resolved) else {
                        guard generation == authenticationGeneration else { return }
                        showPinnedFailure()
                        return
                    }
                    guard generation == authenticationGeneration else { return }
                    serving = allowed
                }
            }
            verifiedSavedOrigin = true
            if !transientAuthentication && serving != settings.origin {
                settings.setServer(origin: serving, instanceId: settings.instanceId, token: savedToken)
            }
            origin = serving
            api = makeAPI(serving)
            Session.shared.setCredentials(origin: serving, token: savedToken)
            installSavedNodes()
            let me = try await requireAPI().me()
            guard generation == authenticationGeneration else { return }
            username = me.username
            userId = me.id
            if !transientAuthentication {
                settings.username = me.username
                settings.userId = me.id
            }
            await backfillServerIdentityIfNeeded(generation: generation)
            guard generation == authenticationGeneration else { return }
            phase = .ready
            discovery.stop()
            await loadHome()
        } catch APIError.http(let code) where code == 401 || code == 403 {
            guard generation == authenticationGeneration else { return }
            #if DEBUG
            if acceptance != nil {
                authError = "Acceptance proxy refused the saved session (HTTP \(code))."
                phase = .reconnectFailed
                return
            }
            #endif
            guard verifiedSavedOrigin else {
                authError = "Couldn't verify the saved server. Your sign-in is still saved."
                phase = .reconnectFailed
                return
            }
            Session.shared.setCredentials(origin: origin, token: nil) // token rotated / server reset
            settings.clearToken()
            // "Signed out after 90 days of inactivity." when that is why.
            authError = Session.shared.takeSessionExpiryNotice()
            phase = .needLogin
        } catch {
            guard generation == authenticationGeneration else { return }
            #if DEBUG
            if acceptance != nil {
                authError = "Acceptance proxy could not be reached. Playback did not start."
                phase = .reconnectFailed
                return
            }
            #endif
            // A pinned server has one node, and it did not answer.
            guard await mayUseAnyNode(generation: generation) else { return }
            // This may probe several unavailable hosts. Keep recovery
            // controls on screen while it searches the network.
            standDown(to: savedOrigin)
            showReconnectFailure(searching: true)
            if await recoverSavedSession(from: savedOrigin, token: savedToken, generation: generation) { return }
            guard ownsRecovery(generation) else { return }
            showReconnectFailure()
        }
    }

    func retrySavedSession() async {
        beginAuthentication()
        authError = nil
        phase = .loading
        await bootstrap()
    }

    /// Connect to a picker row. The row is the cluster, so any of its nodes
    /// will do: each is asked, without credentials, until one answers with the
    /// row's cluster id. Naming a node instead pins the saved server to it, and
    /// choosing the row again unpins it. Returns the last address tried.
    ///
    /// Anyone on the network can announce a cluster id. Addresses this app got
    /// from the cluster itself therefore go before any that were only
    /// announced, and an announced one is asked who it is before it is treated
    /// as chosen (`connect`, which may enrol its certificate).
    @discardableResult
    func connect(to cluster: DiscoveredCluster, node: DiscoveredServer? = nil) async -> String? {
        var generation = beginAuthentication()
        authError = nil
        busy = true
        defer { if generation == authenticationGeneration { busy = false } }
        var tried: String?
        /// Nil when a newer sign-in took over.
        func attempt(_ address: String) async -> Bool? {
            tried = address
            let connected = await connect(address, expecting: cluster.clusterId, pinLabel: node.map { discovery.label(of: $0) },
                                          title: discovery.title(of: cluster))
            // `connect` is an authentication of its own; adopt it unless
            // another one began meanwhile.
            guard authenticationGeneration == generation &+ 1 else { return nil }
            generation = authenticationGeneration
            busy = !connected
            return connected
        }
        if node == nil, let clusterId = cluster.clusterId {
            for held in heldNodes(of: clusterId) {
                // The short probe first, so a dead one does not cost a full timeout.
                let proof = await makeAPI(held.url).clusterProof()
                guard generation == authenticationGeneration else { return tried }
                guard proof?.info.instanceId?.lowercased() == clusterId else { continue }
                guard let connected = await attempt(held.url) else { return tried }
                if connected { return tried }
            }
        }
        for candidate in node.map({ [$0] }) ?? cluster.nodes {
            let address: String
            do { address = try await resolve(candidate) }
            catch {
                guard generation == authenticationGeneration else { return tried }
                authError = error.localizedDescription
                continue
            }
            guard generation == authenticationGeneration else { return tried }
            tried = address
            if let clusterId = cluster.clusterId {
                let info = await makeAPI(address).publicIdentity()
                guard generation == authenticationGeneration else { return address }
                guard info?.instanceId?.lowercased() == clusterId else {
                    authError = "Couldn't reach \(node.map { discovery.label(of: $0) } ?? discovery.title(of: cluster))"
                    continue
                }
            }
            guard let connected = await attempt(address) else { return tried }
            if connected { return tried }
        }
        return tried
    }

    /// The nodes a signed-in session learned from this cluster itself.
    private func heldNodes(of clusterId: String) -> [ClusterNode] {
        if settings.instanceId?.lowercased() == clusterId, !settings.clusterNodes.isEmpty { return settings.clusterNodes }
        return knownNodes[clusterId] ?? []
    }

    /// Learn a row's server name and whether its nodes may be shown: one public
    /// request per cluster, to the first node that answers. Nobody has chosen
    /// these hosts, so none of them may enrol a certificate by being listed.
    func describe(_ cluster: DiscoveredCluster) async {
        guard let clusterId = cluster.clusterId, discovery.facts[clusterId] == nil else { return }
        for node in cluster.nodes {
            guard let address = try? await resolve(node), !Task.isCancelled else { continue }
            guard let info = await makeAPI(address).publicIdentity(),
                  info.instanceId?.lowercased() == clusterId else { continue }
            discovery.describe(clusterId, name: info.name, presentsNodes: info.presentNodes == true)
            return
        }
    }

    /// Prefer the cluster's own label for a node over its Bonjour name, when an
    /// earlier sign-in learned one for that address.
    func labelNodes(of cluster: DiscoveredCluster) async {
        guard let clusterId = cluster.clusterId, let known = knownNodes[clusterId] else { return }
        for node in cluster.nodes {
            guard let address = try? await resolve(node), !Task.isCancelled else { continue }
            let host = ClusterNode.hostLabel(address)
            if let match = known.first(where: { ClusterNode.hostLabel($0.url) == host }) {
                discovery.setLabel(match.label, of: node)
            }
        }
    }

    private func resolve(_ server: DiscoveredServer) async throws -> String {
        if let resolveServer { return try await resolveServer(server) }
        return try await discovery.resolve(server)
    }

    /// Returns whether the login screen for that server is up. `title` is what
    /// the picker called it, for a server that reports no chosen name.
    @discardableResult
    func connect(_ raw: String, expecting clusterId: String? = nil, pinLabel: String? = nil,
                 title: String? = nil) async -> Bool {
        let normalized = Self.normalizeOrigin(raw)
        guard !normalized.isEmpty else { return false }
        let generation = beginAuthentication()
        transientAuthentication = false
        authError = nil
        busy = true
        defer { if generation == authenticationGeneration { busy = false } }

        // Point the shared session at the candidate before probing it, and drop
        // any in-memory bearer in the same breath: a token belongs to exactly
        // one origin, so not even a failed probe may leave the previous
        // server's credential attached to this address.
        Session.shared.setCredentials(origin: normalized, token: nil)
        configureCluster(id: nil)
        displayAwareAuto = false
        autoAbr = false
        displayAwareAutoProtocol = nil
        let a = makeAPI(normalized)
        do {
            let resolved = try await a.connectionOrigin()
            guard generation == authenticationGeneration else { return false }
            let connectedAPI = makeAPI(resolved)
            let info = try await connectedAPI.serverInfo()
            guard generation == authenticationGeneration else { return false }
            if let clusterId, info.instanceId?.lowercased() != clusterId.lowercased() {
                throw APIError.transport("Another server answered")
            }
            origin = resolved
            api = connectedAPI
            Session.shared.setCredentials(origin: resolved, token: nil)
            adoptFacts(info)
            serverName = serverName ?? title
            userId = nil
            // The persisted half of the same invariant. A relaunch between here
            // and the login below must not be able to hand server A's bearer to
            // server B — one write, both facts.
            settings.setServer(origin: resolved, instanceId: info.instanceId, token: nil)
            settings.presentNodes = info.presentNodes == true
            // Only a server that presents its nodes can be pinned to one.
            settings.pinnedNode = info.presentNodes == true
                ? pinLabel.map { ClusterNode(url: resolved, label: $0) } : nil
            configureCluster(id: info.instanceId)
            Session.shared.pin(settings.pinInForce)
            phase = .needLogin
            return true
        } catch {
            guard generation == authenticationGeneration else { return false }
            authError = ServerTrust.shared.failureMessage(for: normalized)
                ?? "Couldn't reach a Cinema server at \(normalized)"
            return false
        }
    }

    func login(_ user: String, _ pass: String) async {
        let generation = beginAuthentication()
        transientAuthentication = false
        authError = nil
        busy = true
        defer { if generation == authenticationGeneration { busy = false } }
        do {
            let resp = try await requireAPI().login(
                LoginRequest(username: user.trimmingCharacters(in: .whitespaces), password: pass)
            )
            guard generation == authenticationGeneration else { return }
            await finishSignIn(resp, generation: generation)
        } catch APIError.http(let code) where code == 401 || code == 403 {
            guard generation == authenticationGeneration else { return }
            authError = "Wrong username or password"
        } catch {
            guard generation == authenticationGeneration else { return }
            authError = ServerTrust.shared.failureMessage(for: origin)
                ?? "Couldn't reach \(Session.shared.pinnedLabel(for: origin) ?? serverName ?? origin). Check Local Network access and the server."
        }
    }

    /// Another device approved this one's request: the same answer a password
    /// sign-in gets, so it is adopted the same way.
    func completeDeviceSignIn(_ resp: LoginResponse) async {
        let generation = beginAuthentication()
        transientAuthentication = false
        authError = nil
        // A password sign-in still in flight is superseded; its own cleanup
        // no longer owns `busy`.
        busy = true
        defer { if generation == authenticationGeneration { busy = false } }
        await finishSignIn(resp, generation: generation)
    }

    /// Everything that follows the server answering with a token and its user.
    private func finishSignIn(_ resp: LoginResponse, generation: UInt64) async {
        Session.shared.setCredentials(origin: origin, token: resp.token)
        // A reason left over from the credential this one replaces
        // belongs to no future sign-out.
        _ = Session.shared.takeSessionExpiryNotice()
        username = resp.user.username
        userId = resp.user.id
        settings.token = resp.token
        settings.username = resp.user.username
        settings.userId = resp.user.id
        phase = .ready
        discovery.stop()
        // Now, not at connect: the ingress list is signed-in only.
        await refreshClusterIngress()
        guard generation == authenticationGeneration else { return }
        await loadHome()
    }

    /// The connected server's `instance_id`, which a sign-in QR code carries.
    var serverInstanceID: String? { settings.instanceId }

    func loadHome() async {
        // `.refreshable` belongs to a view task that SwiftUI may cancel while
        // reconstructing the iPad tab/sidebar hierarchy. Run one shared,
        // unstructured refresh so that lifecycle churn cannot cancel the
        // underlying requests, and coalesce overlapping launch/manual loads.
        let owner = HomeLoadOwner(generation: authenticationGeneration,
            authorization: Session.shared.playbackAuthorization.generation)
        if let homeLoadTask, homeLoadOwner == owner {
            await homeLoadTask.value
            return
        }

        homeLoadTask?.cancel()
        let capturedAPI = requireAPI()
        let task = Task<Void, Never> { [weak self] in
            guard let self else { return }
            await self.performHomeLoad(api: capturedAPI, owner: owner)
            // Cleared here, before any waiter resumes, so a caller that waited
            // for this load can start the next one instead of rejoining it.
            if self.homeLoadOwner == owner {
                self.homeLoadTask = nil
                self.homeLoadOwner = nil
            }
        }
        homeLoadOwner = owner
        homeLoadTask = task
        await task.value
    }

    @discardableResult
    private func beginAuthentication() -> UInt64 {
        authenticationGeneration &+= 1
        // Binge answers belong to one person on one server.
        bingeResetCaches()
        clearShared()
        homeLoadTask?.cancel()
        homeLoadTask = nil
        homeLoadOwner = nil
        titleActionError = nil
        return authenticationGeneration
    }

    /// Read Home again after its layout changed. A load already running may
    /// have read the old one, and `loadHome` would only join it.
    func reloadHome() async {
        await homeLoadTask?.value
        await loadHome()
    }

    private func ownsHomeLoadIgnoringCancel(_ owner: HomeLoadOwner) -> Bool {
        authenticationGeneration == owner.generation
            && Session.shared.playbackAuthorization.generation == owner.authorization
    }

    private func ownsHomeLoad(_ owner: HomeLoadOwner) -> Bool {
        !Task.isCancelled && ownsHomeLoadIgnoringCancel(owner)
    }

    private func performHomeLoad(api: PlurxAPI, owner: HomeLoadOwner) async {
        guard ownsHomeLoad(owner) else { return }
        // The spinner belongs to a dashboard that has never held anything
        // useful. Raising it for every refresh is what let pull-to-refresh —
        // and, now, returning from the player or from the background — blank a
        // populated screen for the length of a round trip. Both dashboards key
        // their `ProgressView` off this flag, so the policy lives here once.
        homeLoading = !hasHomeContent
        homeError = nil
        do {
            // Three independent requests, one round trip. Coming Soon is
            // started with the other two rather than after them: it is never
            // required for first paint, and waiting for it delayed the shelves.
            // home/rows runs beside them and applies when it lands; it never
            // gates the first paint, and a failure keeps the rows already shown,
            // or falls back to the standard Home.
            homeRowsTask?.cancel()
            homeRowsTask = Task { [weak self] in
                let rows = try? await api.homeRows()
                guard let self, !Task.isCancelled, self.ownsHomeLoadIgnoringCancel(owner) else { return }
                // A failed refresh keeps the order already shown; only a
                // Home that never loaded one stays on the default.
                self.homeRowsFailed = rows == nil
                if let rows {
                    self.homeRows = rows
                    await self.loadHomeShared(rows)
                }
            }
            async let h = api.hubs()
            async let l = api.libraries()
            async let soon = api.comingSoon()
            // Started with the others; an admin's change to Live TV, DVR,
            // Shared libraries or Library channels reaches the tab bar on the
            // next launch, sign-in, foreground or pull-to-refresh.
            async let loadedFeatures = api.features()
            // The reader's lists never cost Home its load.
            let listRead = beginListRead()
            async let loadedWatchlist = try? api.list("watchlist")
            async let loadedFavorites = try? api.list("favorite")
            let loadedHubs = try await h
            let loadedLibraries = try await l
            // Awaited before the ownership check so nothing suspends between
            // the check and publishing: a late answer for another sign-in
            // never lands.
            let (ownWatchlist, ownFavorites) = await (loadedWatchlist, loadedFavorites)
            guard ownsHomeLoad(owner) else { return }
            hubs = loadedHubs
            libraries = loadedLibraries
            showLists(watchlist: ownWatchlist, favorites: ownFavorites, revision: listRead)
            #if os(tvOS)
            refreshTopShelf()
            #endif
            // Paint as soon as the responses that make a home screen useful
            // have arrived, not once the last shelf preview has.
            homeLoading = false

            let loadedSoon = try? await soon
            guard ownsHomeLoad(owner) else { return }
            comingSoon = loadedSoon?.entries ?? []
            let featuresResult = try? await loadedFeatures
            guard ownsHomeLoad(owner) else { return }
            if let loaded = featuresResult { features = loaded }
            // Returns at once: another server never holds up this one.
            loadShared()

            // Prime the library shelves after the useful first paint. A failed
            // preview must not hide hubs or make the whole home screen look
            // offline; the shelves already held stay.
            let previews = try? await api.homePreviews()
            guard ownsHomeLoad(owner) else { return }
            if let previews {
                libraryPreviews = Dictionary(uniqueKeysWithValues: previews.libraries.map { ($0.library.id, $0.items) })
                libraryTotals = Dictionary(uniqueKeysWithValues: previews.libraries.map { ($0.library.id, $0.total) })
            }
        } catch {
            guard ownsHomeLoad(owner) else { return }
            if noteAuthFailure(error) { return }
            homeError = Self.homeErrorMessage(for: error, hasCachedContent: hasHomeContent)
            homeLoading = false
        }
    }

    private var hasHomeContent: Bool {
        !libraries.isEmpty
            || !(hubs.continueWatching ?? []).isEmpty
            || !(hubs.nextUp ?? []).isEmpty
            || !(hubs.recentlyAdded ?? []).isEmpty
            || !comingSoon.isEmpty
    }

    /// A failed refresh keeps cached titles but exposes the inline Retry row.
    /// Cancellation alone is silent; it is not a failed user-visible refresh.
    nonisolated static func homeErrorMessage(for error: Error, hasCachedContent: Bool) -> String? {
        if error is CancellationError { return nil }
        if let urlError = error as? URLError, urlError.code == .cancelled { return nil }
        return (error as? LocalizedError)?.errorDescription
            ?? (hasCachedContent ? "Refresh failed" : "Failed to load")
    }

    /// Is this the answer a server gives to a bearer it no longer honors?
    /// Rotating the signing secret, a server reset, or an administrator
    /// revoking a session all land here.
    nonisolated static func isSessionExpired(_ error: Error) -> Bool {
        guard let api = error as? APIError, case .http(let code) = api else { return false }
        return code == 401 || code == 403
    }

    /// One place where a signed-in session discovers it is no longer signed in.
    /// Bootstrap already handled its own 401/403; every screen after it turned
    /// a rotated token into a per-screen error string instead, so a viewer got
    /// "Server returned 401" on Home, on every library, and on every detail
    /// page while still appearing to be logged in. Returns whether it acted, so
    /// callers can skip an error message that is about to be replaced by the
    /// login screen.
    @discardableResult
    func noteAuthFailure(_ error: Error) -> Bool {
        // Only after bootstrap: the launch paths clear their own token and
        // choose between `.needLogin` and `.reconnectFailed` themselves.
        guard case .ready = phase, Self.isSessionExpired(error) else { return false }
        if transientAuthentication {
            beginAuthentication()
            Session.shared.setCredentials(origin: origin, token: nil)
            busy = false
            authError = "Acceptance session was refused. Your saved sign-in was kept."
            phase = .reconnectFailed
            return true
        }
        signOutLocally(message: Session.shared.takeSessionExpiryNotice())
        return true
    }

    func logout() {
        guard !busy else { return }
        guard let token = Session.shared.credentials.token else {
            signOutLocally(message: "Signed out on this device.")
            return
        }
        let generation = beginAuthentication()
        let capturedOrigin = origin
        let diagnostics = logoutRequest == nil ? DiagnosticTransport(scope: diagnosticNamespace) : nil
        busy = true
        logoutTask = Task { @MainActor [weak self] in
            guard let self else { return }
            let confirmed: Bool
            do {
                if let logoutRequest = self.logoutRequest {
                    try await logoutRequest(capturedOrigin, token)
                } else {
                    if let diagnostics { await diagnostics.revokeEnrollment(); diagnostics.cancel() }
                    try await PlurxAPI(origin: capturedOrigin).logout(token: token)
                }
                confirmed = true
            } catch APIError.http(let code) where code == 401 {
                confirmed = true
            } catch {
                confirmed = false
            }
            // The result belongs only to the session that launched it. A login
            // or server change while the request was in flight wins.
            guard self.authenticationGeneration == generation,
                  Session.shared.isSameServer(capturedOrigin), Session.shared.credentials.token == token else { return }
            self.busy = false
            self.signOutLocally(
                message: confirmed
                    ? "Sign-out was confirmed by the server."
                    : "Signed out on this device. The server could not confirm revocation."
            )
        }
    }

    #if DEBUG
    func waitForLogoutForTesting() async { await logoutTask?.value }
    #endif

    private func signOutLocally(message: String? = nil) {
        beginAuthentication()
        busy = false
        DiagnosticReportModel.shared.signOut()
        if !transientAuthentication { settings.clearToken() }
        Session.shared.setCredentials(origin: origin, token: nil)
        userId = nil
        if !transientAuthentication { settings.userId = nil }
        AuthImageCache.shared.clear()
        hubs = Hubs()
        homeRowsTask?.cancel(); homeRowsTask = nil
        homeRows = nil
        homeRowsFailed = false
        homeShared = [:]
        // A person's lists are theirs: never shown to whoever signs in next.
        showWatchlist([])
        favorites = []
        comingSoon = []
        libraries = []
        libraryPreviews = [:]
        features = .all
        homeLoading = true
        homeError = nil
        authError = message
        phase = .needLogin
    }

    #if os(tvOS)
    /// Every sign-in settles in `.ready` with its address and bearer saved,
    /// and every sign-out in one of the two sign-in screens. A launch still
    /// connecting, or one that cannot reach the server, changes nothing.
    private func shareSignInWithTopShelf() {
        guard !transientAuthentication else { return }
        switch phase {
        case .ready:
            if let access = topShelfAccess { topShelf.signedIn(access) }
        case .needLogin, .needServer:
            topShelfRequest = nil
            topShelf.signedOut()
        case .loading, .reconnectFailed:
            break
        }
    }

    private var topShelfAccess: TopShelfAccess? {
        guard !settings.origin.isEmpty, let token = settings.token else { return nil }
        return TopShelfAccess(origin: settings.origin, token: token, instanceId: settings.instanceId,
                              userId: settings.userId, certificate: ServerTrust.shared.rememberedIdentity(for: settings.origin))
    }

    /// Titles or progress may have changed, so the home screen should ask again.
    func refreshTopShelf() {
        guard phase == .ready, !transientAuthentication else { return }
        topShelf.changed()
    }

    func openTopShelf(_ url: URL) {
        if let link = TopShelfLink(url) { topShelfRequest = link }
    }

    /// The waiting title, once. Nil when it was chosen under another sign-in,
    /// whose numbers name different titles here.
    func takeTopShelfRequest() -> TopShelfLink? {
        defer { topShelfRequest = nil }
        guard let topShelfRequest, topShelfRequest.account == topShelfAccess?.account else { return nil }
        return topShelfRequest
    }
    #endif

    /// The server's own ceiling for one list.
    private static let watchlistLimit = 500
    private static let watchlistRowLimit = 20

    /// `row` is the start of the list. When it is all of it, it also answers
    /// what the hold menu asks; a longer list is read in full on the side, so
    /// its length never holds up Home.
    private func showWatchlist(_ row: [Item]) {
        watchlist = row
        guard row.count >= Self.watchlistRowLimit else {
            watchlistIDs = Set(row.map(\.id))
            return
        }
        watchlistIDs.formUnion(row.map(\.id))
        let generation = authenticationGeneration
        let revision = listRevision
        let api = requireAPI()
        Task {
            guard let all = try? await api.list("watchlist", limit: Self.watchlistLimit),
                  generation == authenticationGeneration, revision == listRevision else { return }
            watchlistIDs = Set(all.map(\.id))
        }
    }

    /// Publish one read of the lists unless a change or a newer read began
    /// after it. A list that could not be read keeps what is shown.
    private func showLists(watchlist row: [Item]?, favorites newFavorites: [Item]?, revision: Int) {
        guard revision == listRevision else { return }
        if let row { showWatchlist(row) }
        if let newFavorites { favorites = newFavorites }
    }

    private func beginListRead() -> Int {
        listRevision += 1
        return listRevision
    }

    /// Show a title's new watched state on the shelves held here and on every
    /// open screen that holds its own copy.
    func publishTitleChange(_ changed: Item) {
        hubs.continueWatching = hubs.continueWatching?.applyingReaderState(of: changed)
        hubs.nextUp = hubs.nextUp?.applyingReaderState(of: changed)
        hubs.recentlyAdded = hubs.recentlyAdded?.applyingReaderState(of: changed)
        libraryPreviews = libraryPreviews.mapValues { $0.applyingReaderState(of: changed) }
        watchlist = watchlist.applyingReaderState(of: changed)
        favorites = favorites.applyingReaderState(of: changed)
        applySharedTitleChange(changed)
        titleChanges.send(changed)
    }

    /// Replaced by a test's own transport.
    var sharedLibraryClient: () throws -> SharedLibraryClient = { try SharedLibraryClient() }
    /// The other two a shared start reads through; a test answers for them.
    var sharedDecisionClient: () throws -> SharedDecisionClient = { try SharedDecisionClient() }
    var sharedFileContext: (SharedPlaybackReference, String) async throws -> PlaybackFileContext = {
        try await PlaybackFileContext.authenticatedDetail(reference: $0, fileId: $1)
    }

    /// Mark a title from its card: save it, show it on every open screen, then
    /// refresh Home, where Continue Watching and Next Up depend on it.
    func markWatched(_ item: Item, watched: Bool) async {
        let generation = authenticationGeneration
        do {
            let fresh: Item?
            if let shared = item.shared {
                // Its watch state is kept on this server, which answers with it.
                let watch = try await sharedLibraryClient().setWatched(shared.reference, watched: watched)
                fresh = SharedItems.shared.setting(watch, on: item)
                // Its history is not in the Home load below.
                loadShared()
            } else {
                try await setWatched(itemId: item.id, watched: watched)
                // Saved either way: a failed read only leaves cards to the reload.
                fresh = try? await itemDetail(item.id).item
            }
            guard generation == authenticationGeneration else { return }
            if let fresh { publishTitleChange(fresh) }
        } catch {
            guard generation == authenticationGeneration else { return }
            titleActionError = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
        }
        // A load already running may have read Home before this change, and
        // `loadHome` would only join it.
        await homeLoadTask?.value
        guard generation == authenticationGeneration else { return }
        await loadHome()
    }

    /// A shared title has stopped and its place is saved here: show it on
    /// every open Encore screen that has the title.
    func sharedPlaybackStopped(_ reference: SharedPlaybackReference?) async {
        let generation = authenticationGeneration
        guard layout == .encore, let reference, let library = SharedItems.shared.card(for: reference)?.shared?.library,
              let answer = try? await sharedLibraryClient().detail(reference), generation == authenticationGeneration,
              let fresh = SharedItems.shared.item(answer.item, in: library, watch: answer.watch) else { return }
        // Its history is not in the Home load below.
        loadShared()
        publishTitleChange(fresh)
        await loadHome()
    }

    /// Add or remove a title from its card. The menu shows the change at once;
    /// a failure puts it back and says why.
    func setOnWatchlist(_ item: Item, listed: Bool) async {
        // The list is this server's; another server's title has no place on it.
        guard !item.isShared, watchlistBusy.insert(item.id).inserted else { return }
        defer { watchlistBusy.remove(item.id) }
        let generation = authenticationGeneration
        // A read already under way may not include this change.
        listRevision += 1
        if listed { watchlistIDs.insert(item.id) } else { watchlistIDs.remove(item.id) }
        do {
            try await requireAPI().setListed(itemId: item.id, list: "watchlist", listed: listed)
        } catch {
            guard generation == authenticationGeneration, !noteAuthFailure(error) else { return }
            if listed { watchlistIDs.remove(item.id) } else { watchlistIDs.insert(item.id) }
            titleActionError = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
        }
        guard generation == authenticationGeneration else { return }
        await refreshLists()
    }

    /// Re-read the reader's lists after a toggle so Home matches on return.
    func refreshLists() async {
        let generation = authenticationGeneration
        let revision = beginListRead()
        let api = requireAPI()
        async let w = try? api.list("watchlist")
        async let f = try? api.list("favorite")
        let (newWatchlist, newFavorites) = await (w, f)
        guard generation == authenticationGeneration else { return }
        showLists(watchlist: newWatchlist, favorites: newFavorites, revision: revision)
    }

    func trustReplacementServer(_ raw: String) async {
        let normalized = Self.normalizeOrigin(raw)
        guard let changed = ServerTrust.shared.changedOrigin(for: normalized) else { return }
        // Never send the old server's bearer to a replacement identity.
        changeServer()
        guard ServerTrust.shared.forgetChangedIdentity(origin: changed) else { return }
        await connect(normalized)
    }

    func changeServer() {
        beginAuthentication()
        showWatchlist([])
        favorites = []
        transientAuthentication = false
        busy = false
        authError = nil
        DiagnosticReportModel.shared.signOut()
        // Clearing the origin clears the persisted bearer in the same write:
        // abandoning a server must not leave its credential on disk where the
        // next one could be handed it, whether or not this process survives to
        // reach the login screen. The in-memory `origin` deliberately stays as
        // the connect screen's manual-entry prefill — it is an address, not a
        // credential, and both copies of the credential are gone.
        if let clusterId = settings.instanceId?.lowercased(), !settings.clusterNodes.isEmpty {
            knownNodes[clusterId] = settings.clusterNodes
        }
        settings.clearServer()
        Session.shared.setCredentials(origin: origin, token: nil)
        configureCluster(id: nil)
        userId = nil
        features = .all
        // Artwork is cached per origin, but the bytes belong to the server that
        // served them; leaving them behind wastes memory the next server will
        // want for its own.
        AuthImageCache.shared.clear()
        phase = .needServer
        discovery.restart()
    }

    // MARK: - Reaching the saved cluster

    private func configureCluster(id: String?) {
        let makeAPI = makeAPI
        Session.shared.configureCluster(
            id: id,
            identity: id == nil || transientAuthentication ? nil : settings.identityOrigin,
            // An acceptance launch must stay on the proxy it was given.
            failover: !transientAuthentication,
            probe: { await makeAPI($0).clusterProof() },
            pinReleased: { [weak self] in self?.settings.presentNodes = false }
        )
    }

    /// Until this launch has read the list itself, the saved one stands in.
    private func installSavedNodes() {
        guard !transientAuthentication else { return }
        Session.shared.configureNodeOrigins(settings.clusterNodes.map(\.url), primary: origin)
    }

    private func adoptFacts(_ info: ServerInfo) {
        serverName = PlurxClientDefaults.chosenServerName(info.name)
        serverHostname = nil
        displayAwareAuto = info.playbackDisplayAwareAuto == true
        autoAbr = info.playbackAutoAbr == true
        displayAwareAutoProtocol = info.displayAwareAutoProtocol
    }

    /// Record the server's `present_nodes` switch and return the origin this
    /// sign-in may use: the pinned node's while nodes are presented, otherwise
    /// the one that answered. Nil when the pinned node cannot be verified.
    private func honourPin(_ info: ServerInfo, at answered: String) async -> String? {
        settings.presentNodes = info.presentNodes == true
        let pin = settings.pinInForce
        Session.shared.pin(pin)
        guard let pin, Session.canonicalOrigin(pin.url) != Session.canonicalOrigin(answered) else { return answered }
        guard let origin = await ClusterFailover.prove(pin.url)?.origin,
              ClusterNode.mayReplace(answered, with: origin) else { return nil }
        return origin
    }

    /// The saved origin failed. Without a pin in force any node will do. With
    /// one, only the pinned node was asked, and it cannot say that the cluster
    /// stopped presenting its nodes, so the other saved nodes are asked that
    /// (publicly, without credentials) while the screen names the pinned one.
    private func mayUseAnyNode(generation: UInt64) async -> Bool {
        guard let pin = settings.pinInForce else { return true }
        showPinnedFailure()
        let others = ClusterNode.recoveryOrder(after: pin.url, nodes: settings.clusterNodes)
        guard await ClusterFailover.nodesAreHidden(accordingTo: others), ownsRecovery(generation) else { return false }
        settings.presentNodes = false
        Session.shared.pin(nil)
        return true
    }

    private func ownsRecovery(_ generation: UInt64) -> Bool {
        generation == authenticationGeneration && phase == .reconnectFailed && !Task.isCancelled
    }

    /// The last origin that worked did not answer. Try the nodes the cluster
    /// last listed, then what Bonjour finds of it. Each has to answer with the
    /// saved cluster id before it is used, and none may be cleartext when the
    /// saved origin was not. Something only announced is asked who it is before
    /// any request that could enrol its certificate. Returns whether the attempt is
    /// settled: signed in, at the login screen, or no longer this one's.
    private func recoverSavedSession(from savedOrigin: String, token: String?, generation: UInt64) async -> Bool {
        let expected = settings.instanceId
        for candidate in ClusterNode.recoveryOrder(after: savedOrigin, nodes: settings.clusterNodes) {
            guard ownsRecovery(generation) else { return true }
            if await resumeSavedSession(at: candidate, savedOrigin: savedOrigin, token: token, generation: generation) {
                return true
            }
        }
        guard ownsRecovery(generation) else { return true }
        let found: [DiscoveredServer]
        if let findSavedServers { found = await findSavedServers() }
        else { found = await discovery.availableServers(clusterId: expected) }
        for service in DiscoveredCluster.recoveryOrder(found, clusterId: expected) {
            guard ownsRecovery(generation) else { return true }
            guard let address = try? await resolve(service) else { continue }
            guard ownsRecovery(generation) else { return true }
            let info = await makeAPI(address).publicIdentity()
            guard ownsRecovery(generation) else { return true }
            guard Self.matchesSavedServer(candidateInstanceId: info?.instanceId, expectedInstanceId: expected,
                                          savedOrigin: savedOrigin) else { continue }
            if await resumeSavedSession(at: address, savedOrigin: savedOrigin, token: token, generation: generation) {
                return true
            }
        }
        guard ownsRecovery(generation) else { return true }
        // Nothing answered: leave the screens naming the saved address.
        standDown(to: savedOrigin)
        return false
    }

    /// Put the session back on the saved address with no bearer attached.
    ///
    /// The failed attempt does this before the recovery screen appears, not
    /// when its network search ends: dropping the bearer is an authorization
    /// change, which retires whatever was opened under the previous one, and a
    /// report the viewer opened from that screen must not close because a
    /// search they cannot see finished. The search repeats it only to undo a
    /// candidate it gave the session to; otherwise nothing changes.
    private func standDown(to savedOrigin: String) {
        origin = savedOrigin
        api = makeAPI(savedOrigin)
        Session.shared.setCredentials(origin: savedOrigin, token: nil)
    }

    /// One candidate. False only when it is not this cluster or did not answer.
    private func resumeSavedSession(at candidate: String, savedOrigin: String, token: String?,
                                    generation: UInt64) async -> Bool {
        let expected = settings.instanceId
        guard let proof = await makeAPI(candidate).clusterProof() else { return !ownsRecovery(generation) }
        guard ownsRecovery(generation) else { return true }
        guard let instanceId = proof.info.instanceId,
              Self.matchesSavedServer(candidateInstanceId: instanceId, expectedInstanceId: expected,
                                      savedOrigin: savedOrigin) else {
            if let expected {
                Session.shared.recordProof(proof.origin, instanceId: proof.info.instanceId, clusterId: expected)
            }
            return false
        }
        // Checked on the address that would be used: Bonjour names an HTTP one,
        // which an HTTPS server has upgraded by now. This id proves nothing
        // about who sent it, so it must not bring the token onto cleartext.
        guard ClusterNode.mayReplace(savedOrigin, with: proof.origin),
              ClusterNode.mayReplace(settings.origin, with: proof.origin) else { return false }
        if expected?.isEmpty != false { configureCluster(id: instanceId) }
        Session.shared.recordProof(proof.origin, instanceId: instanceId, clusterId: instanceId)
        guard let serving = await honourPin(proof.info, at: proof.origin) else {
            guard ownsRecovery(generation) else { return true }
            showPinnedFailure()
            return true
        }
        guard ownsRecovery(generation) else { return true }

        adoptFacts(proof.info)
        origin = serving
        api = makeAPI(serving)
        guard let token else {
            Session.shared.setCredentials(origin: serving, token: nil)
            settings.setServer(origin: serving, instanceId: instanceId, token: nil)
            authError = nil
            phase = .needLogin
            return true
        }
        Session.shared.setCredentials(origin: serving, token: token)
        installSavedNodes()
        do {
            let me = try await requireAPI().me()
            guard generation == authenticationGeneration else { return true }
            // Persist a move only after this matching instance accepts its
            // token. A failed retry must leave the saved pairing intact.
            settings.setServer(origin: origin, instanceId: instanceId, token: token)
            username = me.username
            userId = me.id
            settings.username = me.username
            settings.userId = me.id
            authError = nil
            phase = .ready
            discovery.stop()
            await refreshClusterIngress()
            guard generation == authenticationGeneration else { return true }
            await loadHome()
            return true
        } catch APIError.http(let code) where code == 401 || code == 403 {
            guard generation == authenticationGeneration else { return true }
            Session.shared.setCredentials(origin: origin, token: nil)
            settings.setServer(origin: origin, instanceId: instanceId, token: nil)
            authError = Session.shared.takeSessionExpiryNotice()
            phase = .needLogin
            return true
        } catch {
            guard generation == authenticationGeneration else { return true }
            Session.shared.setCredentials(origin: origin, token: nil)
            return false
        }
    }

    /// Another verified node took over this session (`Session.moveOrigin`).
    private func followOrigin(from previous: String, to current: String) {
        guard Session.canonicalOrigin(origin) == previous else { return }
        objectWillChange.send()
        origin = current
        api = makeAPI(current)
        guard !transientAuthentication else { return }
        settings.recordWorkingOrigin(current)
        let generation = authenticationGeneration
        Task { [weak self] in
            guard let self, generation == self.authenticationGeneration else { return }
            if let node = try? await self.requireAPI().serverNode(), generation == self.authenticationGeneration {
                self.serverName = PlurxClientDefaults.chosenServerName(node.displayName) ?? self.serverName
                self.serverHostname = node.hostname
            }
            guard generation == self.authenticationGeneration else { return }
            await self.refreshClusterIngress()
        }
    }

    private func backfillServerIdentityIfNeeded(generation: UInt64) async {
        guard let info = try? await requireAPI().serverInfo() else { return }
        guard generation == authenticationGeneration else { return }
        if !transientAuthentication {
            if settings.instanceId == nil {
                settings.instanceId = info.instanceId
                configureCluster(id: info.instanceId)
            }
            settings.presentNodes = info.presentNodes == true
            Session.shared.pin(settings.pinInForce)
            await ClusterFailover.followPin()
            guard generation == authenticationGeneration else { return }
        }
        adoptFacts(info)
        if let node = try? await requireAPI().serverNode(), generation == authenticationGeneration {
            serverName = PlurxClientDefaults.chosenServerName(node.displayName) ?? serverName
            serverHostname = node.hostname
        }
        await refreshClusterIngress()
    }

    /// Ask the server which nodes may serve this session, and remember them for
    /// a launch when this one is down.
    ///
    /// The request carries the token, so it can only have gone to an origin
    /// that satisfies the trust rule (`Session.authorize`). A standalone
    /// server answers with an empty list and nothing downstream ever fires. A
    /// failure is not worth surfacing: the last list stays.
    private func refreshClusterIngress() async {
        let generation = authenticationGeneration
        let capturedOrigin = origin
        guard let ingress = try? await requireAPI().clusterIngress() else { return }
        guard generation == authenticationGeneration, origin == capturedOrigin else { return }
        let members = ingress.members
        if !transientAuthentication {
            settings.clusterNodes = members
            if let clusterId = settings.instanceId?.lowercased() { knownNodes[clusterId] = members }
            if var pin = settings.pinInForce,
               let member = members.first(where: { $0.url == Session.canonicalOrigin(pin.url) }) {
                pin.label = member.label
                settings.pinnedNode = pin
                Session.shared.pin(pin)
            }
        }
        Session.shared.configureNodeOrigins(members.map(\.url), primary: origin)
    }

    private func showPinnedFailure() {
        let label = settings.pinnedNode?.label ?? origin
        authError = "Couldn't reach \(label), the node this server is pinned to. Try again, or choose the server itself to use any node."
        phase = .reconnectFailed
    }

    private func showReconnectFailure(searching: Bool = false) {
        let discoveryMessage = searching
            ? "Searching this network for the saved server. You can retry or choose another server."
            : "I also searched this network for the saved server."
        authError = "Couldn't reconnect to \(serverName ?? origin). \(discoveryMessage)"
        phase = .reconnectFailed
    }

    nonisolated static func matchesSavedServer(
        candidateInstanceId: String?,
        expectedInstanceId: String?,
        savedOrigin: String
    ) -> Bool {
        guard let candidate = candidateInstanceId?.lowercased(), !candidate.isEmpty else {
            return false
        }
        if let expected = expectedInstanceId?.lowercased(), !expected.isEmpty {
            return candidate == expected
        }

        // Migration for builds that saved `plurx-<first 12 id chars>.local`
        // before the stable instance id was persisted separately.
        guard let host = URLComponents(string: savedOrigin)?.host?.lowercased(),
              host.hasPrefix("plurx-"), host.hasSuffix(".local") else { return false }
        let start = host.index(host.startIndex, offsetBy: "plurx-".count)
        let end = host.index(host.endIndex, offsetBy: -".local".count)
        let savedPrefix = String(host[start..<end])
        let candidatePrefix = candidate
            .filter { $0.isASCII && ($0.isLetter || $0.isNumber) }
            .prefix(12)
        return !savedPrefix.isEmpty && savedPrefix == String(candidatePrefix)
    }

    func setLanguages(audio: String, sub: String) {
        audioLang = audio
        subLang = sub
        settings.audioLang = audio
        settings.subLang = sub
    }

    func setAutoplay(_ enabled: Bool) {
        autoplay = enabled
        settings.autoplay = enabled
    }

    /// A change takes effect on the next title. `PlayerController` reads this
    /// once, when playback starts, so flipping the setting mid-film never
    /// rebuilds the stream under the person watching it.
    func setSubtitleReadiness(_ readiness: SubtitleReadiness) {
        subtitleReadiness = readiness
        settings.subtitleReadiness = readiness
    }

    /// Like `subtitleReadiness`, read once by `PlayerController.start`: it is
    /// the rung a title *starts* on, and the player's own quality menu owns
    /// every change after that.
    func setPlaybackQuality(_ quality: PlaybackQuality) {
        playbackQuality = quality
        settings.playbackQuality = quality
    }

    /// A change takes effect on the next playback: a playing title keeps the
    /// peak admitted at its first decision (`DisplayCaps.withPeak(from:)`).
    func setHdrDisplayPeak(_ peak: HDRDisplayPeak) {
        hdrDisplayPeak = peak
        settings.hdrDisplayPeak = peak
    }

    /// Read live by the player on every clock tick, like the Android and web
    /// clients: nothing about the stream depends on it, so a change mid-film
    /// is safe to honor immediately.
    func setAutoSkip(_ enabled: Bool) {
        autoSkip = enabled
        settings.autoSkip = enabled
    }

    func setLayout(_ layout: ViewerLayout) {
        settings.layout = layout
        self.layout = layout
    }

    func setTheme(_ theme: ViewerTheme) {
        // Write before publishing so adaptive UIKit colors resolve the new
        // palette during the SwiftUI redraw triggered by this assignment.
        settings.theme = theme
        self.theme = theme
    }

    func setAppearance(_ appearance: ViewerAppearance) {
        settings.appearance = appearance
        self.appearance = appearance
    }

    func setLibraryGrouping(_ grouping: LibraryGrouping) {
        libraryGrouping = grouping
        settings.libraryGrouping = grouping
    }

    func setPosterSize(_ size: PosterSize) {
        posterSize = size
        settings.posterSize = size
    }

    func setOfflineQuality(_ quality: OfflineQuality) {
        offlineQuality = quality
        settings.offlineQuality = quality
    }

    func setOfflineNetwork(_ policy: OfflineNetworkPolicy) {
        offlineNetwork = policy
        settings.offlineNetwork = policy
    }

    // MARK: - Screen loaders

    func libraryCollections(grouping: LibraryGrouping? = nil) -> [LibraryCollection] {
        let grouping = grouping ?? libraryGrouping
        if grouping == .share {
            return libraries.map {
                LibraryCollection(
                    id: "share:\($0.id)",
                    title: $0.name,
                    kind: Self.canonicalLibraryKind($0.kind),
                    libraries: [$0]
                )
            }
        }

        let orderedKinds = ["movie", "show", "book", "home"]
        let grouped = Dictionary(grouping: libraries) { Self.canonicalLibraryKind($0.kind) }
        let kinds = orderedKinds + grouped.keys.filter { !orderedKinds.contains($0) }.sorted()
        return kinds.compactMap { kind in
            guard let shares = grouped[kind], !shares.isEmpty else { return nil }
            let title: String
            switch kind {
            case "movie": title = "Movies"
            case "show": title = "TV Shows"
            case "book": title = "Books"
            case "home": title = "Home Videos"
            default: title = kind.prefix(1).uppercased() + kind.dropFirst()
            }
            return LibraryCollection(
                id: "category:\(kind)",
                title: title,
                kind: kind,
                libraries: shares.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
            )
        }
    }

    func collection(kind: String) -> LibraryCollection? {
        libraryCollections(grouping: .category).first { $0.kind == kind }
    }

    func previewItems(for collection: LibraryCollection) -> [Item] {
        let ids = Set(collection.libraries.map(\.id))
        return libraryPreviews
            .filter { ids.contains($0.key) }
            .flatMap(\.value)
            .sorted(by: Self.addedFirst)
            .prefix(24)
            .map { $0 }
    }

    func libraryName(for item: Item, in collection: LibraryCollection? = nil) -> String? {
        let candidates = collection?.libraries ?? libraries
        guard candidates.count > 1, let id = item.libraryId else { return nil }
        return candidates.first(where: { $0.id == id })?.name
    }

    func libraryPage(_ libraryId: Int, sort: LibrarySort, offset: Int, presence: LibraryPresence = .disk) async throws -> Page {
        do {
            return try await requireAPI().libraryItems(libraryId, sort: sort, offset: offset, limit: 200, presence: presence)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    /// Page a collection, handing the caller everything received so far — in
    /// the requested order — as each page lands. A thousand-item library used
    /// to sit behind a spinner for five sequential round trips before showing
    /// anything; now the first page paints after the first one. `publish` is
    /// never called with an empty list while pages are still arriving, so a
    /// refresh over a populated grid replaces it rather than blanking it.
    func libraryItems(
        _ collection: LibraryCollection,
        sort: LibrarySort,
        presence: LibraryPresence = .disk,
        publish: ([Item]) -> Void
    ) async throws {
        var merged: [Item] = []
        do {
            for library in collection.libraries {
                var offset = 0
                let limit = 200
                while true {
                    let page = try await requireAPI().libraryItems(
                        library.id,
                        sort: sort,
                        offset: offset,
                        limit: limit,
                        presence: presence
                    )
                    let batch = page.items ?? []
                    merged.append(contentsOf: batch)
                    offset += batch.count
                    if !batch.isEmpty {
                        publish(merged.sorted { Self.compare($0, $1, sort: sort) })
                    }
                    let total = page.total ?? batch.count
                    if batch.isEmpty || offset >= total || batch.count < limit { break }
                }
            }
        } catch {
            noteAuthFailure(error)
            throw error
        }
        // An empty collection still has to clear whatever was on screen.
        if merged.isEmpty { publish([]) }
    }

    func search(_ query: String) async throws -> [Item] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return [] }
        do {
            return try await requireAPI().search(trimmed).results ?? []
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    func itemDetail(_ id: Int) async throws -> ItemDetail {
        do {
            return try await requireAPI().item(id)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    /// Prefer the current in-progress episode across the whole series before
    /// searching unwatched episodes. A season's watched count cannot establish
    /// that it contains the viewer's most recently played episode.
    func seriesPlayback(_ detail: ItemDetail) async -> PlayContext? {
        guard ["show", "season"].contains(detail.item.kind) else { return nil }
        let children = detail.children ?? []
        let seasons = Self.orderedSeasonCandidates(children)
        let parentIDs = Set([detail.item.id] + seasons.map(\.id))
        let recent = (try? await requireAPI().hubs()) ?? hubs
        guard !Task.isCancelled else { return nil }
        let current: [Item] = (recent.continueWatching ?? []).filter { candidate in
            guard candidate.kind == "episode", let parentID = candidate.parentId,
                  parentIDs.contains(parentID) else { return false }
            return candidate.watch?.watched != true && (candidate.watch?.positionMs ?? 0) > 3_000
        }
        if let target = await playableEpisode(from: Self.orderedEpisodeCandidates(current)) { return target }

        // The hub is bounded; titles outside it still need the newest in-progress
        // episode, including one in a season with zero completed episodes.
        var episodes = children.filter { $0.kind == "episode" }
        for season in seasons {
            guard !Task.isCancelled else { return nil }
            guard let seasonDetail = try? await itemDetail(season.id) else { continue }
            episodes.append(contentsOf: seasonDetail.children ?? [])
        }
        guard !Task.isCancelled else { return nil }
        return await playableEpisode(from: Self.orderedEpisodeCandidates(episodes))
    }

    static func orderedEpisodeCandidates(_ items: [Item]) -> [Item] {
        let episodes = items.filter { $0.kind == "episode" }
        let inProgress = episodes.filter {
            $0.watch?.watched != true && ($0.watch?.positionMs ?? 0) > 3_000
        }.sorted { ($0.watch?.updatedAt ?? 0) > ($1.watch?.updatedAt ?? 0) }
        let unwatched = episodes.filter {
            $0.watch?.watched != true && ($0.watch?.positionMs ?? 0) <= 3_000
        }
        let watched = episodes.filter { $0.watch?.watched == true }
        return inProgress + unwatched + watched
    }

    static func orderedSeasonCandidates(_ items: [Item]) -> [Item] {
        let seasons = items.filter { $0.kind == "season" }
        let inProgress = seasons.filter {
            guard let rollup = $0.rollup, rollup.leaves > 0 else { return false }
            return rollup.watched > 0 && rollup.watched < rollup.leaves
        }
        let notStarted = seasons.filter { ($0.rollup?.watched ?? 0) == 0 }
        let completed = seasons.filter { !inProgress.contains($0) && !notStarted.contains($0) }
        return inProgress + notStarted + completed
    }

    nonisolated static func resumableStartMs(positionMs: Int, durationMs: Int?) -> Int {
        guard positionMs > 3_000 else { return 0 }
        if let durationMs, durationMs > 0, Double(positionMs) > Double(durationMs) * 0.95 {
            return 0
        }
        return positionMs
    }

    private func playableEpisode(from episodes: [Item]) async -> PlayContext? {
        for episode in episodes {
            guard !Task.isCancelled else { return nil }
            guard let detail = try? await itemDetail(episode.id),
                  let file = detail.files?.first(where: { $0.available != false }) else { continue }
            guard !Task.isCancelled else { return nil }
            let playable = detail.item
            let durationMs = file.durationMs ?? playable.runtimeMs ?? episode.runtimeMs ?? 0
            let positionMs = playable.watch?.positionMs ?? episode.watch?.positionMs ?? 0
            return PlayContext(
                itemId: playable.id,
                fileId: file.id,
                startMs: Self.resumableStartMs(positionMs: positionMs, durationMs: durationMs),
                durationMs: durationMs,
                title: playable.title,
                subtitle: nextEpisodeSubtitle(playable),
                year: playable.year,
                airDate: playable.airDate,
                overview: playable.overview
            )
        }
        return nil
    }

    func setWatched(itemId: Int, watched: Bool) async throws {
        do {
            _ = try await requireAPI().setWatched(itemId: itemId, watched: watched)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    /// The episode after `itemId`, by the web client's next-episode rule: next
    /// child in this season, then the first episode of the next season. Movies
    /// and series finales return nil. It is found whether or not it can play
    /// yet: the Up next card names an episode Curator is still fetching (or
    /// removed) and says why it is not playable.
    func upNextTarget(after itemId: Int) async -> UpNextTarget? {
        try? await findUpNext(after: itemId)
    }

    /// As `upNextTarget(after:)`, but a failed read throws instead of
    /// looking like the end of the series. The library's next episode, or one
    /// before it (or after its last) that the show's binge plan is still
    /// fetching (`bingeUpNextMissing`).
    func findUpNext(after itemId: Int) async throws -> UpNextTarget? {
        let found = try await libraryNext(after: itemId)
        guard let after = found.after else { return nil }
        var status: BingeStatus?
        if let showId = after.showId {
            // With an episode to show, the card reads the plan itself: it
            // never waits. With none there is nothing else to draw, so this
            // one read is worth a short wait.
            status = found.target == nil ? await upNextStatus(showId: showId)
                : BingeShowStore.cached(show: showId, user: userId)
        }
        return UpNextTarget.place(status, BingeViewer(id: userId), after: after, library: found.target)
    }

    /// The show's plan, or nil when it takes longer than the card may wait.
    private func upNextStatus(showId: Int) async -> BingeStatus? {
        let api = requireAPI(), user = userId
        let read = Task { @MainActor in try? await BingeShowStore.read(api, show: showId, user: user) }
        let limit = Task { try? await Task.sleep(for: .seconds(3)); read.cancel() }
        defer { limit.cancel() }
        return await withTaskCancellationHandler { await read.value } onCancel: { read.cancel() }
    }

    /// The episode after `itemId` in the library, and where `itemId` sits.
    func libraryNext(after itemId: Int) async throws -> (after: UpNextTarget.After?, target: UpNextTarget?) {
        let current = try await itemDetail(itemId)
        guard current.item.kind == "episode" else { return (nil, nil) }
        let ancestors = current.ancestors ?? []
        guard let season = ancestors.last else { return (nil, nil) }
        let show = ancestors.dropLast().last
        let after = UpNextTarget.After(itemId: itemId, showId: show?.id,
                                       episode: BingeEpisodeRef(season: current.item.seasonNumber ?? 0,
                                                                episode: current.item.episodeNumber ?? 0), show: show)
        var next: Item?

        do {
            let seasonDetail = try await itemDetail(season.id)
            let episodes = (seasonDetail.children ?? []).filter { $0.kind == "episode" }
            if let index = episodes.firstIndex(where: { $0.id == itemId }),
               episodes.indices.contains(index + 1) {
                next = episodes[index + 1]
            }
        }

        if next == nil, let show {
            let showDetail = try await itemDetail(show.id)
            let seasons = (showDetail.children ?? []).filter { $0.kind == "season" }
            if let index = seasons.firstIndex(where: { $0.id == season.id }),
               seasons.indices.contains(index + 1) {
                let nextSeason = try await itemDetail(seasons[index + 1].id)
                next = (nextSeason.children ?? []).first(where: { $0.kind == "episode" })
            }
        }

        guard let next else { return (after, nil) }
        guard var target = await upNextTarget(item: next.id, showId: show?.id) else {
            throw APIError.transport("The next episode could not be read.")
        }
        target.after = after
        return (after, target)
    }

    /// The episode `id` as the Up next card needs it, read fresh.
    func upNextTarget(item id: Int, showId: Int?) async -> UpNextTarget? {
        guard let detail = try? await itemDetail(id) else { return nil }
        let playable = detail.item
        let file = detail.files?.first
        let context = file.map { file in
            PlayContext(
                itemId: playable.id,
                fileId: file.id,
                startMs: 0,
                durationMs: file.durationMs ?? playable.runtimeMs ?? 0,
                title: playable.title,
                subtitle: nextEpisodeSubtitle(playable),
                year: playable.year,
                airDate: playable.airDate,
                overview: playable.overview
            )
        }
        return UpNextTarget(item: playable, showId: showId, context: context,
                            playable: file != nil && file?.available != false && !playable.isOffloaded)
    }

    /// Continue the next physical file of one logical audiobook timeline.
    func nextAudiobookPart(itemId: Int, after fileId: Int) async -> PlayContext? {
        guard let detail = try? await itemDetail(itemId), detail.item.isAudiobook else { return nil }
        guard let next = AudiobookTimeline.nextFile(after: fileId, in: detail.files ?? []) else {
            return nil
        }
        return PlayContext(
            itemId: itemId,
            fileId: next.id,
            startMs: 0,
            durationMs: next.durationMs ?? 0,
            progressOffsetMs: next.partOffsetMs ?? 0,
            itemDurationMs: detail.item.runtimeMs,
            title: detail.item.title,
            year: detail.item.year,
            overview: detail.item.overview
        )
    }

    private func nextEpisodeSubtitle(_ item: Item) -> String? {
        var parts: [String] = []
        if let show = item.showTitle, !show.isEmpty { parts.append(show) }
        if let season = item.seasonNumber, let episode = item.episodeNumber {
            parts.append("S\(season) E\(episode)")
        }
        return parts.isEmpty ? nil : parts.joined(separator: "  ·  ")
    }

    /// `selection` is the viewer's pre-play track choice and is empty for every
    /// ordinary play, which keeps that request byte-for-byte what it was.
    func decision(fileId: Int, selection: PrePlaySelection = .none) async throws -> Decision {
        try await playbackDecision(fileId: fileId, selection: selection).decision
    }

    /// The player owns the capability facts that produced its decision. Other
    /// detail screens may request decisions concurrently, so an app-global
    /// "latest" document cannot safely identify a later session create.
    ///
    /// `quality` is the viewer's standing Quality preference, spelled as the
    /// request-local `force` override (`PlaybackQuality.decisionForce`). It is
    /// request-local only — the server never writes a Playback setting from it
    /// — and `.auto` adds nothing, so an ordinary play keeps its request.
    func playbackDecision(
        fileId: Int,
        selection: PrePlaySelection = .none,
        quality: PlaybackQuality = .auto,
        audioOffsetMs: Int = 0,
        fileContext: PlaybackFileContext? = nil,
        speculative: Bool = false,
        initialCapabilities: CapabilitySnapshot? = nil
    ) async throws -> (decision: Decision, caps: DeviceCaps) {
        let snapshot = initialCapabilities ?? Caps.snapshot(displayPeak: hdrDisplayPeak)
        var document = snapshot.document
        document.display.presentationTarget = displayAwareAuto ? Caps.PresentationContext.target : nil
        // A re-decision of a playing title keeps the peak it was admitted with.
        document.display = document.display.withPeak(from: Caps.PresentationContext.admittedDisplay)
        let query = quality.decisionQueryItems + selection.queryItems +
            (displayAwareAuto && displayAwareAutoProtocol == "route-v1"
                ? [URLQueryItem(name: "audio_offset_ms", value: String(audioOffsetMs))] : [])
        do {
            let decision = try await requireAPI().decision(
                fileId: fileId,
                caps: document,
                query: query,
                legacyQuery: { snapshot.legacyQuery + query },
                fileContext: fileContext,
                speculative: speculative
            )
            return (decision, document)
        } catch {
            if !speculative { noteAuthFailure(error) }
            throw error
        }
    }

    /// The item window's Picture row for this device: the same capability
    /// document a decision carries, sent to the picture route.
    func pictureOutlook(fileId: Int) async throws -> PictureOutlook? {
        var document = Caps.snapshot(displayPeak: hdrDisplayPeak).document
        document.display.presentationTarget = displayAwareAuto ? Caps.PresentationContext.target : nil
        document.display = document.display.withPeak(from: Caps.PresentationContext.admittedDisplay)
        do {
            return try await requireAPI().picture(fileId: fileId, caps: document)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    func pgsOverlayManifest(
        fileId: Int,
        trackIndex: Int,
        fileContext: PlaybackFileContext? = nil
    ) async throws -> PGSOverlayManifestFetch {
        do {
            return try await requireAPI().pgsOverlayManifest(
                fileId: fileId,
                trackIndex: trackIndex,
                fileContext: fileContext
            )
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    // Previews are decoration: a refusal here says nothing about the login.
    func scrubManifest(context: PlaybackFileContext) async throws -> ScrubManifest {
        try await requireAPI().scrubManifest(context: context)
    }

    func scrubSheet(context: PlaybackFileContext, generation: String, index: Int) async throws -> Data {
        try await requireAPI().scrubSheet(context: context, generation: generation, index: index)
    }

    func dvActiveArea(
        fileId: Int,
        fileContext: PlaybackFileContext?,
        ifNoneMatch: String?
    ) async throws -> DVActiveAreaFetch {
        do {
            return try await requireAPI().dvActiveArea(fileId: fileId, fileContext: fileContext,
                                                       ifNoneMatch: ifNoneMatch)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    func pgsOverlayObject(
        fileId: Int,
        trackIndex: Int,
        generation: String,
        path: String,
        fileContext: PlaybackFileContext? = nil
    ) async throws -> Data {
        do {
            return try await requireAPI().pgsOverlayObject(
                fileId: fileId,
                trackIndex: trackIndex,
                generation: generation,
                path: path,
                fileContext: fileContext
            )
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    /// Shared preparation is a distinct typed path; it never calls Local
    /// decision/session/history helpers with a Source identifier.
    /// A fresh authorized Shared plan from fresh B details. `fileId` nil takes
    /// the first deliverable file of those details (the next episode, which
    /// inherits nothing from the episode that ended).
    /// `fromStart` ignores this server's saved position, for Start over.
    /// `selection` is what the title page chose; with nothing chosen the
    /// request is the same as without it.
    /// `continuing` starts a playback that failed or dropped out again, from
    /// its place and with the choices the viewer had made in it.
    func prepareSharedPlayback(reference: SharedPlaybackReference, fileId requested: String?, fromStart: Bool = false, selection: PrePlaySelection = .none, qualityOverride: PlaybackQuality? = nil, continuing: SharedPlaybackContinuation? = nil, current: (@MainActor () -> Bool)? = nil) async throws -> SharedPlaybackPlan {
        do {
            guard current?() ?? true else { throw CancellationError() }
            let catalogue = try sharedLibraryClient()
            let detail = try await catalogue.detail(reference); try catalogue.requireCurrent()
            guard !Task.isCancelled, current?() ?? true else { throw CancellationError() }
            let chosen: SharedLibraryFile?
            if let requested { chosen = detail.files.first { $0.fileId == requested } }
            else { chosen = detail.files.first { $0.fileBase != nil } }
            guard detail.deliveryStatus == "available", let fileId = chosen?.fileId, chosen?.fileBase != nil else {
                throw APIError.transport("Playback is unavailable for this Shared title.")
            }
            let context = try await sharedFileContext(reference, fileId)
            guard !Task.isCancelled, current?() ?? true, context.lifecycleGeneration == detail.lifecycleGeneration else { throw APIError.badURL }
            let client = try sharedDecisionClient()
            let ask = continuing.flatMap { $0.applies(to: context) ? $0.ask : nil } ?? SharedPlaybackAsk(selection: selection, quality: qualityOverride ?? playbackQuality)
            let result = try await client.decision(context: context, selection: ask.selection, quality: ask.quality, displayPeak: hdrDisplayPeak)
            guard !Task.isCancelled, current?() ?? true else { throw CancellationError() }
            let position = fromStart ? 0 : continuing.map { Int64($0.positionMs) } ?? (detail.watch.map { $0.watched ? 0 : $0.positionMs } ?? 0)
            let subject = SharedPlaybackSubject(context: context, title: detail.item.title, resumeMs: position, watchSequence: detail.watch?.sequence ?? 0, asked: ask)
            return try SharedPlaybackPlan.make(subject: subject, decision: result.decision, caps: result.caps, quality: ask.quality,
                                               audioIndex: ask.selection.audioIndex, subtitleIndex: ask.selection.subtitleIndex)
        } catch { noteAuthFailure(error); throw error }
    }

    /// The Shared episode after `reference` in Source order, started from
    /// fresh details, or nil at the end of the series, for a movie, or with
    /// autoplay off.
    func prepareSharedNextEpisode(after reference: SharedPlaybackReference) async throws -> SharedPlaybackPlan? {
        guard autoplay else { return nil }
        do {
            let catalogue = try SharedLibraryClient()
            guard let next = try await catalogue.nextEpisode(after: reference) else { return nil }
            try catalogue.requireCurrent()
            return try await prepareSharedPlayback(reference: next, fileId: nil)
        } catch { noteAuthFailure(error); throw error }
    }

    func createHlsSession(fileId: Int, body: CreateSessionRequest, fileContext: PlaybackFileContext? = nil) async throws -> HlsStart {
        guard body.caps != nil else {
            throw APIError.transport("Playback session is missing its decision capabilities.")
        }
        do {
            return try await requireAPI().createHlsSession(fileId: fileId, body: body, fileContext: fileContext)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    func prepareHlsStartup(fileId: Int, body: CreateSessionRequest) async throws {
        try await requireAPI().prepareHlsStartup(fileId: fileId, body: body)
    }

    func hlsStatus(_ sessionId: String) async throws -> PlaybackSessionStatus {
        do {
            return try await requireAPI().hlsStatus(sessionId: sessionId)
        } catch {
            noteAuthFailure(error)
            throw error
        }
    }

    /// Throws on failure; the caller keeps playback going and shows a small notice.
    func retainHlsOutputOff(_ sessionId: String) async throws {
        do { try await requireAPI().retainHlsOutputOff(sessionId: sessionId) }
        catch { noteAuthFailure(error); throw error }
    }

    /// Best-effort — the stream is over either way.
    func endHlsSession(_ sessionId: String) async {
        await requireAPI().endHlsSession(sessionId)
    }

    /// Best-effort — a dropped progress beat shouldn't surface an error.
    func reportProgress(itemId: Int, positionMs: Int, durationMs: Int?, method: String? = nil) async {
        try? await requireAPI().progress(itemId: itemId, positionMs: positionMs,
                                         durationMs: durationMs, method: method)
    }

    nonisolated static func normalizeOrigin(_ raw: String) -> String {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty else { return s }
        let suppliedScheme = s.hasPrefix("http://") || s.hasPrefix("https://")
        if !suppliedScheme { s = "http://" + s }
        guard var components = URLComponents(string: s) else { return s }
        // A bare host or an explicit HTTP URL with no port means the standard
        // plurx/Plex port. HTTPS keeps 443 for reverse-proxy deployments, and
        // an explicit port always wins.
        if components.port == nil && (!suppliedScheme || components.scheme == "http") {
            components.port = PlurxClientDefaults.port
        }
        if components.path == "/" { components.path = "" }
        while components.path.hasSuffix("/") { components.path.removeLast() }
        return components.string ?? s
    }

    nonisolated static func canonicalLibraryKind(_ raw: String) -> String {
        switch raw.lowercased() {
        case "movie", "movies": return "movie"
        case "show", "shows", "tv": return "show"
        case "book", "books": return "book"
        case "home", "home_video", "home_videos": return "home"
        default: return raw.lowercased()
        }
    }

    /// A show has no watch row of its own — the state lives on its episodes,
    /// which are not in a library page — so filtering a TV grid on `watch`
    /// alone left "Watched" and "In progress" empty and listed finished series
    /// under "Unwatched". `list_items` now attaches the same `rollup`
    /// (`leaves` / `watched`) the detail endpoint has always returned for
    /// containers, and a container answers from it, exactly as
    /// `orderedSeasonCandidates` already reasons about seasons. Leaves keep a
    /// rollup-free `watch` row and are unaffected.
    nonisolated static func watchState(of item: Item) -> WatchState {
        if let rollup = item.rollup, rollup.leaves > 0 {
            if rollup.watched >= rollup.leaves { return .watched }
            return rollup.watched > 0 ? .inProgress : .unwatched
        }
        if item.watch?.watched == true { return .watched }
        return (item.watch?.positionMs ?? 0) > 3_000 ? .inProgress : .unwatched
    }

    nonisolated static func matches(_ item: Item, filter: WatchFilter) -> Bool {
        switch filter {
        case .all: return true
        case .unwatched: return watchState(of: item) == .unwatched
        case .inProgress: return watchState(of: item) == .inProgress
        case .watched: return watchState(of: item) == .watched
        }
    }

    private nonisolated static func compare(_ lhs: Item, _ rhs: Item, sort: LibrarySort) -> Bool {
        let primary: ComparisonResult
        switch sort {
        case .title:
            primary = sortTitle(lhs.title).localizedCaseInsensitiveCompare(sortTitle(rhs.title))
        case .added:
            primary = compareDescending(lhs.addedAt ?? 0, rhs.addedAt ?? 0)
        case .year:
            primary = compareDescending(lhs.year ?? 0, rhs.year ?? 0)
        case .resolution:
            primary = compareDescending(lhs.resolution ?? 0, rhs.resolution ?? 0)
        case .recorded:
            primary = (rhs.recordedAt ?? "").localizedCaseInsensitiveCompare(lhs.recordedAt ?? "")
        }
        if primary != .orderedSame { return primary == .orderedAscending }
        return lhs.title.localizedCaseInsensitiveCompare(rhs.title) == .orderedAscending
    }

    private nonisolated static func addedFirst(_ lhs: Item, _ rhs: Item) -> Bool {
        compare(lhs, rhs, sort: .added)
    }

    private nonisolated static func compareDescending<T: Comparable>(_ lhs: T, _ rhs: T) -> ComparisonResult {
        if lhs == rhs { return .orderedSame }
        return lhs > rhs ? .orderedAscending : .orderedDescending
    }

    private nonisolated static func sortTitle(_ title: String) -> String {
        let lower = title.lowercased()
        for prefix in ["the ", "an ", "a "] where lower.hasPrefix(prefix) {
            return String(title.dropFirst(prefix.count))
        }
        return title
    }
}

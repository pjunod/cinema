import Foundation

/// Persisted server, secure session token, and playback preferences. Ordinary
/// preferences live in UserDefaults; the bearer token lives in Keychain so a
/// development app replacement cannot silently sign the viewer out.
struct SettingsStore {
    private let defaults: UserDefaults
    private let tokenVault: any TokenStoring
    private let persistentDomainName: String?

    init(
        defaults: UserDefaults = .standard,
        tokenVault: any TokenStoring = TokenVault(),
        persistentDomainName: String? = Bundle.main.bundleIdentifier
    ) {
        self.defaults = defaults
        self.tokenVault = tokenVault
        self.persistentDomainName = persistentDomainName
    }

    private enum Key {
        static let origin = "plurx.origin"
        static let instanceId = "plurx.instanceId"
        static let identityOrigin = "plurx.identityOrigin"
        static let clusterNodes = "plurx.clusterNodes"
        static let pinnedNode = "plurx.pinnedNode"
        static let presentNodes = "plurx.presentNodes"
        static let token = "plurx.token"
        static let username = "plurx.username"
        static let userId = "plurx.userId"
        static let audioLang = "plurx.audioLang"
        static let subLang = "plurx.subLang"
        static let autoplay = "plurx.autoplay"
        static let subtitleReadiness = "plurx.subtitleReadiness"
        static let playbackQuality = "plurx.playbackQuality"
        static let hdrDisplayPeak = "plurx.hdrDisplayPeak"
        static let autoSkip = "plurx.autoSkip"
        static let layout = "plurx.layout"
        static let theme = "plurx.theme"
        static let appearance = "plurx.appearance"
        static let libraryGrouping = "plurx.libraryGrouping"
        static let posterSize = "plurx.posterSize"
        static let offlineQuality = "plurx.offlineQuality"
        static let offlineNetwork = "plurx.offlineNetwork"
        static let preparedHandoff = "plurx.preparedHandoff"
        static let boundedResume = "plurx.boundedResume"
        static let liveTvLayout = "plurx.liveTvLayout"
        static let tvHomeLayout = "plurx.tvHomeLayout"
    }

    /// Read-only on purpose. Every write goes through `setServer`, which is
    /// what keeps the origin and the bearer token from drifting apart.
    /// Launch arguments are preferences, not authority to re-pair a saved
    /// bearer with another origin or identity. Explicit DEBUG acceptance has
    /// its own verified, transient launch path.
    private func savedObject(forKey key: String) -> Any? {
        guard defaults.volatileDomain(forName: UserDefaults.argumentDomain)[key] != nil else {
            return defaults.object(forKey: key)
        }
        guard let persistentDomainName else { return nil }
        return defaults.persistentDomain(forName: persistentDomainName)?[key]
    }

    var origin: String { savedObject(forKey: Key.origin) as? String ?? "" }
    var instanceId: String? {
        get { savedObject(forKey: Key.instanceId) as? String }
        nonmutating set { defaults.set(newValue, forKey: Key.instanceId) }
    }

    // The saved server is the cluster (`instanceId`). `origin` is the node
    // that last served it. Everything below is optional: a server saved by an
    // earlier build has none of it and loads unchanged.

    /// The address first signed in to, which keys per-account storage. It
    /// stays when another node of the same cluster becomes `origin`.
    var identityOrigin: String { savedObject(forKey: Key.identityOrigin) as? String ?? origin }

    /// The nodes the cluster last listed, for a launch when `origin` is down.
    var clusterNodes: [ClusterNode] {
        get { ClusterNode.canonical(decoded([ClusterNode].self, forKey: Key.clusterNodes) ?? []) }
        nonmutating set { encode(newValue.isEmpty ? nil : ClusterNode.canonical(newValue), forKey: Key.clusterNodes) }
    }
    /// The one node this server was pinned to. Stored while the server hides
    /// its nodes, but in force only while it presents them.
    var pinnedNode: ClusterNode? {
        get { decoded(ClusterNode.self, forKey: Key.pinnedNode) }
        nonmutating set { encode(newValue, forKey: Key.pinnedNode) }
    }
    /// What the server last said about `present_nodes`.
    var presentNodes: Bool {
        get { savedObject(forKey: Key.presentNodes) as? Bool ?? false }
        nonmutating set { defaults.set(newValue, forKey: Key.presentNodes) }
    }
    var pinInForce: ClusterNode? { presentNodes ? pinnedNode : nil }

    private func decoded<T: Decodable>(_ type: T.Type, forKey key: String) -> T? {
        (savedObject(forKey: key) as? Data).flatMap { try? JSONDecoder().decode(type, from: $0) }
    }
    private func encode<T: Encodable>(_ value: T?, forKey key: String) {
        guard let value, let data = try? JSONEncoder().encode(value) else {
            defaults.removeObject(forKey: key)
            return
        }
        defaults.set(data, forKey: key)
    }

    var token: String? {
        get {
            if let secured = tokenVault.read() { return secured }

            // One-time migration for existing installs. Keep the legacy copy
            // only if Keychain is unavailable, so a working session is never
            // discarded while improving its storage.
            guard let legacy = savedObject(forKey: Key.token) as? String else { return nil }
            if tokenVault.write(legacy) {
                defaults.removeObject(forKey: Key.token)
            }
            return legacy
        }
        nonmutating set {
            guard let newValue else {
                clearToken()
                return
            }
            if tokenVault.write(newValue) {
                defaults.removeObject(forKey: Key.token)
            } else {
                defaults.set(newValue, forKey: Key.token)
            }
        }
    }
    #if DEBUG
    /// A disposable environment credential must carry its own server identity.
    /// Legacy argument launches use the saved instance and may supply a bearer.
    func acceptanceBootstrapCredentials(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        argumentDomain: [String: Any]? = nil
    ) -> (token: String?, instanceId: String?)? {
        let labBearer = environment["PLURX_LAB_BEARER"]
        let labInstance = environment["PLURX_LAB_INSTANCE_ID"]
        if labBearer != nil || labInstance != nil {
            guard let labBearer, !labBearer.isEmpty,
                  let labInstance, !labInstance.isEmpty else { return nil }
            return (labBearer, labInstance)
        }

        let launchArguments = argumentDomain ?? defaults.volatileDomain(forName: UserDefaults.argumentDomain)
        if let supplied = launchArguments[Key.token] as? String, !supplied.isEmpty {
            return (supplied, instanceId)
        }
        return (token, instanceId)
    }
    #endif

    var username: String? {
        get { savedObject(forKey: Key.username) as? String }
        nonmutating set { defaults.set(newValue, forKey: Key.username) }
    }
    var userId: Int? {
        get {
            (savedObject(forKey: Key.userId) as? NSNumber)?.intValue
        }
        nonmutating set {
            if let newValue { defaults.set(newValue, forKey: Key.userId) }
            else { defaults.removeObject(forKey: Key.userId) }
        }
    }
    var audioLang: String {
        get { defaults.string(forKey: Key.audioLang) ?? "eng" }
        nonmutating set { defaults.set(newValue, forKey: Key.audioLang) }
    }
    var subLang: String {
        get { defaults.string(forKey: Key.subLang) ?? "eng" }
        nonmutating set { defaults.set(newValue, forKey: Key.subLang) }
    }
    /// Match the web client: autoplay next is on until explicitly disabled.
    var autoplay: Bool {
        get { defaults.object(forKey: Key.autoplay) as? Bool ?? true }
        nonmutating set { defaults.set(newValue, forKey: Key.autoplay) }
    }
    /// Defaults to `.onDemand` (Paul, 2026-08-02): a title direct-plays until a
    /// subtitle is actually chosen, so the majority of plays that never open the
    /// menu cost no server session at all. `.instant` remains available for
    /// viewers who would rather pay that up front than take one restart.
    var subtitleReadiness: SubtitleReadiness {
        get {
            SubtitleReadiness(rawValue: defaults.string(forKey: Key.subtitleReadiness) ?? "")
                ?? .onDemand
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.subtitleReadiness) }
    }
    /// Auto until a person chooses otherwise, like the Android and web
    /// viewers; an unreadable or future value reads as Auto rather than as a
    /// rung this build does not know.
    var playbackQuality: PlaybackQuality {
        get {
            PlaybackQuality(rawValue: defaults.string(forKey: Key.playbackQuality) ?? "")
                ?? .auto
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.playbackQuality) }
    }
    /// Auto (peak unknown) until a person chooses a value; unreadable storage
    /// reads as Auto. `AppModel` passes it to `Caps.snapshot(displayPeak:)` for each decision.
    var hdrDisplayPeak: HDRDisplayPeak {
        get { HDRDisplayPeak.fromStorage(defaults.string(forKey: Key.hdrDisplayPeak)) }
        nonmutating set { defaults.set(newValue.storageValue, forKey: Key.hdrDisplayPeak) }
    }
    /// Off by default, matching the Android client: the seek nobody asked for
    /// is opt-in on every surface that offers it.
    var autoSkip: Bool {
        get { defaults.object(forKey: Key.autoSkip) as? Bool ?? false }
        nonmutating set { defaults.set(newValue, forKey: Key.autoSkip) }
    }
    /// Preserve the native client's established noirr-dark presentation until
    /// a person chooses otherwise. New choices are remembered per device, like
    /// the web and Android viewer preferences.
    var layout: ViewerLayout {
        get { ViewerLayout(rawValue: defaults.string(forKey: Key.layout) ?? "") ?? .standard }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.layout) }
    }
    var theme: ViewerTheme {
        get {
            ViewerTheme(rawValue: defaults.string(forKey: Key.theme) ?? "") ?? .noirr
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.theme) }
    }
    var appearance: ViewerAppearance {
        get {
            ViewerAppearance(rawValue: defaults.string(forKey: Key.appearance) ?? "") ?? .dark
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.appearance) }
    }
    var libraryGrouping: LibraryGrouping {
        get {
            LibraryGrouping(rawValue: defaults.string(forKey: Key.libraryGrouping) ?? "")
                ?? .category
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.libraryGrouping) }
    }
    var posterSize: PosterSize {
        get { PosterSize(rawValue: defaults.string(forKey: Key.posterSize) ?? "") ?? .medium }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.posterSize) }
    }
    var offlineQuality: OfflineQuality {
        get {
            OfflineQuality(rawValue: defaults.string(forKey: Key.offlineQuality) ?? "")
                ?? .standard
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.offlineQuality) }
    }
    var offlineNetwork: OfflineNetworkPolicy {
        get {
            OfflineNetworkPolicy(rawValue: defaults.string(forKey: Key.offlineNetwork) ?? "")
                ?? .wifiOnly
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.offlineNetwork) }
    }
    /// Operator control for the measured two-player handoff. New installs
    /// default on; readiness shown in Developer settings is advisory and none
    /// of it disables or overrides this preference.
    var preparedHandoffEnabled: Bool {
        get { defaults.object(forKey: Key.preparedHandoff) as? Bool ?? true }
        nonmutating set { defaults.set(newValue, forKey: Key.preparedHandoff) }
    }

    /// Operator control for the bounded Apple pause/resume path. It defaults
    /// on. Developer-settings readiness is explanatory only: no requirement
    /// below that switch can disable it or rewrite this value.
    var boundedResumeEnabled: Bool {
        get { defaults.object(forKey: Key.boundedResume) as? Bool ?? true }
        nonmutating set { defaults.set(newValue, forKey: Key.boundedResume) }
    }

    /// Television presentation only. The phone's list/grid preference remains
    /// independent, so opening the same profile on a phone cannot rewrite the
    /// layout someone chose for the sofa.
    var liveTvLayout: TvLiveLayout {
        get {
            TvLiveLayout(rawValue: defaults.string(forKey: Key.liveTvLayout) ?? "")
                ?? .guidePreview
        }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.liveTvLayout) }
    }

    var tvHomeLayout: TvHomeLayout {
        get { TvHomeLayout(rawValue: defaults.string(forKey: Key.tvHomeLayout) ?? "") ?? .classic }
        nonmutating set { defaults.set(newValue.rawValue, forKey: Key.tvHomeLayout) }
    }

    /// Drop the token (sign out) but keep the origin so login stays pre-filled.
    func clearToken() {
        tokenVault.clear()
        defaults.removeObject(forKey: Key.token)
    }

    /// The single owner of the "origin and token are written together or not at
    /// all" invariant. A bearer is issued by one server and is meaningless — and
    /// dangerous — at another: without this, a kill-and-relaunch between
    /// `connect(B)` and signing in sent server A's bearer to server B in
    /// cleartext, and A's still-valid session was destroyed the moment B
    /// answered 401.
    ///
    /// Callers must name the token that belongs with the address, so no path can
    /// write one without deciding the other. Pass `token: nil` for a new or
    /// changed server; pass the existing token only when the *same* server
    /// instance was rediscovered at a new address, which is a move, not a
    /// change of identity.
    ///
    /// Another node of the same cluster is a move: the node list, the pin and
    /// the identity origin stay. Any other server starts without them.
    func setServer(origin: String, instanceId: String?, token: String?) {
        if let instanceId, let saved = self.instanceId, !self.origin.isEmpty,
           saved.caseInsensitiveCompare(instanceId) == .orderedSame {
            defaults.set(identityOrigin, forKey: Key.identityOrigin)
        } else {
            for key in [Key.identityOrigin, Key.clusterNodes, Key.pinnedNode, Key.presentNodes] {
                defaults.removeObject(forKey: key)
            }
        }
        defaults.set(origin, forKey: Key.origin)
        if let instanceId {
            defaults.set(instanceId, forKey: Key.instanceId)
        } else {
            defaults.removeObject(forKey: Key.instanceId)
        }
        guard let token else {
            clearToken()
            userId = nil
            return
        }
        self.token = token
    }

    /// The session moved to another verified node of the same cluster.
    func recordWorkingOrigin(_ origin: String) {
        defaults.set(identityOrigin, forKey: Key.identityOrigin)
        defaults.set(origin, forKey: Key.origin)
    }

    /// Leaving a server entirely (the "Change server" action). Address,
    /// identity, and bearer go together.
    func clearServer() {
        setServer(origin: "", instanceId: nil, token: nil)
        username = nil
        userId = nil
    }
}

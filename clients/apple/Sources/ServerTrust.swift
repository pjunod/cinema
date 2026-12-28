import AVFoundation
import Foundation
import Security

/// Trust on first use for an explicitly selected Cinema server. A private
/// identity is remembered per HTTPS origin; it is never a global TLS exception.
/// Publicly trusted servers keep the system's normal certificate validation.
final class ServerTrust: NSObject, URLSessionTaskDelegate, AVAssetResourceLoaderDelegate, @unchecked Sendable {
    static let shared = ServerTrust()
    private let lock = NSLock()
    private var selectedHosts = Set<String>()
    private var privateHosts = Set<String>()
    private var changedIdentities: [String: String] = [:]
    private let vault: (String) -> any TokenStoring
    private let now: () -> Date
    private let mediaQueue = DispatchQueue(label: "tv.plurx.server-trust")

    init(vault: @escaping (String) -> any TokenStoring = {
        TokenVault(service: "tv.plurx.server-trust", account: $0)
    }, now: @escaping () -> Date = Date.init) {
        self.vault = vault
        self.now = now
        super.init()
    }

    /// HTTP discovery may redirect to the same host's configured HTTPS port.
    /// Only selected API hosts and their authenticated cluster peers enroll;
    /// arbitrary image/media URLs cannot enroll a new private identity.
    static func allowFirstUse(origin: String) { shared.allowFirstUse(origin: origin) }

    func allowFirstUse(origin: String) {
        guard let url = URL(string: origin),
              ["http", "https"].contains(url.scheme?.lowercased() ?? ""),
              url.user == nil, url.password == nil,
              let host = url.host?.lowercased(), !host.isEmpty else { return }
        lock.lock(); defer { lock.unlock() }
        selectedHosts.insert(host)
    }

    /// Whether an unknown private certificate at this host would be enrolled.
    func allowsFirstUse(origin: String) -> Bool {
        guard let host = URL(string: origin)?.host?.lowercased() else { return false }
        lock.lock(); defer { lock.unlock() }
        return selectedHosts.contains(host)
    }

    func changedOrigin(for origin: String) -> String? {
        guard let host = URL(string: origin)?.host?.lowercased() else { return nil }
        lock.lock(); defer { lock.unlock() }
        return changedIdentities.keys.sorted().first { URL(string: $0)?.host?.lowercased() == host }
    }

    /// The private identity remembered for this address, if it has one.
    func rememberedIdentity(for origin: String) -> String? {
        guard let url = URL(string: origin), url.scheme?.lowercased() == "https",
              let host = url.host?.lowercased() else { return nil }
        return vault("https://\(host.contains(":") ? "[\(host)]" : host):\(url.port ?? 443)").read()
    }

    func failureMessage(for origin: String) -> String? {
        guard changedOrigin(for: origin) != nil else { return nil }
        return "This server's certificate has changed. Verify that you are connecting to your server before trusting its replacement identity."
    }

    /// An explicit recovery action, after discarding the previous login. A
    /// routine retry, sign-out or new API object never replaces a stored pin.
    @discardableResult
    func forgetChangedIdentity(origin: String) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard let remembered = changedIdentities[origin] else { return false }
        let storage = vault(origin)
        guard storage.read() == remembered else { return false }
        storage.clear()
        guard storage.read() == nil else { return false }
        changedIdentities.removeValue(forKey: origin)
        return true
    }

    static var session: URLSession { defaultSession }
    private static let defaultSession = session(configuration: .default)

    /// CFNetwork stores a cached response together with its whole request,
    /// bearer header included, so these sessions must never cache to disk. They
    /// share one memory cache, as they shared `URLCache.shared` before.
    private static let memoryCache: URLCache = {
        // An earlier build may have left such requests in the default cache.
        URLCache.shared.removeAllCachedResponses()
        return URLCache(memoryCapacity: URLCache.shared.memoryCapacity, diskCapacity: 0, directory: nil)
    }()

    static func session(configuration: URLSessionConfiguration) -> URLSession {
        if let cache = configuration.urlCache, cache.diskCapacity > 0 { configuration.urlCache = memoryCache }
        return URLSession(configuration: configuration, delegate: shared, delegateQueue: nil)
    }

    static func asset(url: URL) -> AVURLAsset {
        // AVFoundation's HLS fragment loader does not consult the resource
        // loader's server-trust delegate. Fetch remote media through the same
        // pinned transport as the API, behind an app-private loopback bridge.
        let playbackURL = shared.requiresMediaProxy(for: url)
            ? (PlayerTrustProxy.shared.url(for: url) ?? url) : url
        let asset = AVURLAsset(url: playbackURL)
        asset.resourceLoader.setDelegate(shared, queue: shared.mediaQueue)
        return asset
    }

    static func playerItem(url: URL) -> AVPlayerItem { AVPlayerItem(asset: asset(url: url)) }

    func requiresMediaProxy(for url: URL) -> Bool {
        guard let host = url.host?.lowercased() else { return false }
        lock.lock(); defer { lock.unlock() }
        if privateHosts.contains(host) { return true }
        guard url.scheme?.lowercased() == "https" else { return false }
        let origin = "https://\(host.contains(":") ? "[\(host)]" : host):\(url.port ?? 443)"
        return vault(origin).read() != nil
    }

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        let result = disposition(for: challenge)
        completionHandler(result.0, result.1)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge,
                    completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        let result = disposition(for: challenge)
        completionHandler(result.0, result.1)
    }

    func resourceLoader(_ resourceLoader: AVAssetResourceLoader,
                        shouldWaitForResponseTo authenticationChallenge: URLAuthenticationChallenge) -> Bool {
        guard authenticationChallenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust else {
            return false
        }
        let result = disposition(for: authenticationChallenge)
        switch result.0 {
        case .useCredential:
            if let credential = result.1 {
                authenticationChallenge.sender?.use(credential, for: authenticationChallenge)
            } else {
                authenticationChallenge.sender?.cancel(authenticationChallenge)
            }
        case .performDefaultHandling:
            authenticationChallenge.sender?.performDefaultHandling?(for: authenticationChallenge)
        default:
            authenticationChallenge.sender?.cancel(authenticationChallenge)
        }
        return true
    }

    func disposition(for challenge: URLAuthenticationChallenge) -> (URLSession.AuthChallengeDisposition, URLCredential?) {
        let space = challenge.protectionSpace
        guard space.authenticationMethod == NSURLAuthenticationMethodServerTrust else {
            return (.performDefaultHandling, nil)
        }
        guard space.protocol?.lowercased() == "https", let trust = space.serverTrust,
              case let certificates = PrivateServerCertificate.chain(trust),
              let leaf = certificates.first else { return (.cancelAuthenticationChallenge, nil) }
        let host = space.host.lowercased()
        let origin = "https://\(host.contains(":") ? "[\(host)]" : host):\(space.port)"
        let fingerprint = PrivateServerCertificate.fingerprint(leaf)

        // Serialize enrollment with comparison and durable publication, so two
        // racing first connections cannot replace one another's identity.
        lock.lock(); defer { lock.unlock() }
        let storage = vault(origin)
        let remembered = storage.read()
        if let remembered, remembered != fingerprint {
            changedIdentities[origin] = remembered
            return (.cancelAuthenticationChallenge, nil)
        }
        if remembered == nil && SecTrustEvaluateWithError(trust, nil) {
            return (.performDefaultHandling, nil)
        }
        guard remembered != nil || selectedHosts.contains(host),
              let privateTrust = PrivateServerCertificate.trust(certificates, at: now()),
              remembered != nil || storage.write(fingerprint) else {
            return (.cancelAuthenticationChallenge, nil)
        }
        changedIdentities.removeValue(forKey: origin)
        privateHosts.insert(host)
        return (.useCredential, URLCredential(trust: privateTrust))
    }
}

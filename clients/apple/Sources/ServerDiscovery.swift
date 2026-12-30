import Combine
import Darwin
import Foundation
import Network

enum PlurxClientDefaults {
    static let port = 32400
    static let bonjourServiceType = "_plurx._tcp"

    /// The name an operator gave a server, or nil when `/api/v1/server` only
    /// reported the shipped default. Every unnamed server reports that one, so
    /// it names none of them (`is_default_server_name` in plurx-core).
    static func chosenServerName(_ name: String?) -> String? {
        guard let name = name?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty,
              name.caseInsensitiveCompare("plurx") != .orderedSame else { return nil }
        return name
    }
}

/// One service returned by Bonjour: one node, with the TXT record it
/// announces. Browsing used to stop at the service name. That made every node
/// of a cluster look like a server of its own, and the name alone cannot say
/// which of them belong together. The TXT record can (`id` is the cluster id),
/// and it arrives with the browse, so reading it still contacts no host.
struct DiscoveredServer: Identifiable {
    let id: String
    let name: String
    let clusterId: String?
    let pickerLabel: String?
    fileprivate let type: String
    fileprivate let domain: String

    fileprivate init?(_ result: NWBrowser.Result) {
        guard case .service(let name, let type, let domain, _) = result.endpoint else { return nil }
        var txt: [String: String] = [:]
        if case .bonjour(let record) = result.metadata { txt = record.dictionary }
        self.init(name: name, type: type, domain: domain, txt: txt)
    }

    init(name: String, type: String = PlurxClientDefaults.bonjourServiceType, domain: String = "local.",
         txt: [String: String] = [:]) {
        func value(_ key: String) -> String? {
            let value = txt.first { $0.key.lowercased() == key }?.value.trimmingCharacters(in: .whitespacesAndNewlines)
            return value?.isEmpty == false && value!.utf8.count <= 128 ? value : nil
        }
        id = "\(name).\(type).\(domain)"
        self.name = name
        self.type = type
        self.domain = domain
        clusterId = value("id")?.lowercased()
        pickerLabel = value("name")
    }

    /// What to call this one node until the cluster's own list names it.
    var nodeLabel: String { Self.withoutAddress(name) }

    /// Servers add " · <address>" so that rows with one name can be told apart.
    /// A row for a whole cluster has no one address.
    static func withoutAddress(_ label: String) -> String {
        guard let separator = label.range(of: " · ", options: .backwards) else { return label }
        let address = String(label[separator.upperBound...])
        guard IPv4Address(address) != nil || IPv6Address(address) != nil else { return label }
        return String(label[..<separator.lowerBound])
    }
}

/// One picker row: the server a person signs in to, and the nodes that
/// announce it. A service without a usable TXT `id` is a row of its own.
struct DiscoveredCluster: Identifiable {
    let id: String
    let clusterId: String?
    let nodes: [DiscoveredServer]

    /// The announced name, which carries the hostname of a server nobody named.
    /// Shown until, and unless, the server reports a chosen name.
    var fallbackTitle: String {
        guard clusterId != nil, let first = nodes.first else { return nodes.first?.name ?? "" }
        let label = first.pickerLabel ?? first.name, name = DiscoveredServer.withoutAddress(label)
        // A machine with no hostname announces the default; its address is all
        // that tells it from another.
        return PlurxClientDefaults.chosenServerName(name) ?? label
    }

    /// Rows keep the order of `servers`. Inside a row the nodes go by
    /// `arrival`, when each was first seen: names are the advertiser's to
    /// choose, so a name must not put a newcomer in front.
    static func group(_ servers: [DiscoveredServer], arrival: [String] = []) -> [DiscoveredCluster] {
        var order: [String] = []
        var members: [String: [DiscoveredServer]] = [:]
        for server in servers {
            let key = server.clusterId.map { "cluster:" + $0 } ?? "service:" + server.id
            if members[key] == nil { order.append(key) }
            members[key, default: []].append(server)
        }
        return order.map {
            DiscoveredCluster(id: $0, clusterId: members[$0]?.first?.clusterId, nodes: sorted(members[$0] ?? [], by: arrival))
        }
    }

    static func sorted(_ servers: [DiscoveredServer], by arrival: [String]) -> [DiscoveredServer] {
        let rank = Dictionary(arrival.enumerated().map { ($1, $0) }, uniquingKeysWith: min)
        return servers.enumerated().sorted {
            (rank[$0.element.id] ?? .max, $0.offset) < (rank[$1.element.id] ?? .max, $1.offset)
        }.map(\.element)
    }

    /// Discovered services that may be the saved cluster: those announcing its
    /// id, then those too old to announce one. A service announcing another id
    /// is another server.
    static func recoveryOrder(_ servers: [DiscoveredServer], clusterId: String?) -> [DiscoveredServer] {
        guard let clusterId = clusterId?.lowercased(), !clusterId.isEmpty else { return servers }
        return servers.filter { $0.clusterId == clusterId } + servers.filter { $0.clusterId == nil }
    }
}

enum ServerDiscoveryError: Error, LocalizedError {
    case invalidService
    case resolutionFailed

    var errorDescription: String? {
        switch self {
        case .invalidService:
            return "The discovered server did not publish a usable address."
        case .resolutionFailed:
            return "The discovered server stopped responding. Try scanning again or add it manually."
        }
    }
}

/// Browses the LAN for plurx's `_plurx._tcp` DNS-SD service. The browser is
/// the default setup path; manual host entry remains available when multicast
/// is blocked by a guest network, VLAN, VPN, or container bridge.
@MainActor
final class ServerDiscovery: ObservableObject {
    @Published private(set) var servers: [DiscoveredServer] = []
    /// Service ids in the order this app run first saw them. A rescan keeps it.
    private var arrival: [String] = []
    var clusters: [DiscoveredCluster] { DiscoveredCluster.group(servers, arrival: arrival) }
    @Published private(set) var isSearching = false
    @Published private(set) var errorMessage: String?

    private var browser: NWBrowser?
    private var resolvers: [String: BonjourResolver] = [:]

    func start() {
        guard browser == nil else { return }
        errorMessage = nil
        isSearching = true

        let parameters = NWParameters.tcp
        parameters.includePeerToPeer = true
        let browser = NWBrowser(
            for: .bonjourWithTXTRecord(type: PlurxClientDefaults.bonjourServiceType, domain: nil),
            using: parameters
        )
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            Task { @MainActor in self?.update(results) }
        }
        browser.stateUpdateHandler = { [weak self] state in
            Task { @MainActor in self?.update(state) }
        }
        self.browser = browser
        browser.start(queue: .main)
    }

    /// What a cluster's public identity endpoint said about its picker row.
    struct Facts: Equatable {
        let name: String?
        let presentsNodes: Bool
    }
    @Published private(set) var facts: [String: Facts] = [:]
    @Published private var nodeLabels: [String: String] = [:]

    func describe(_ clusterId: String, name: String?, presentsNodes: Bool) {
        facts[clusterId] = Facts(name: name, presentsNodes: presentsNodes)
    }
    func setLabel(_ label: String, of node: DiscoveredServer) { nodeLabels[node.id] = label }

    func title(of cluster: DiscoveredCluster) -> String {
        PlurxClientDefaults.chosenServerName(cluster.clusterId.flatMap { facts[$0]?.name }) ?? cluster.fallbackTitle
    }
    func label(of node: DiscoveredServer) -> String { nodeLabels[node.id] ?? node.nodeLabel }
    /// Nodes are shown, and can be pinned, only while the server presents them.
    func presentsNodes(_ cluster: DiscoveredCluster) -> Bool {
        cluster.clusterId.flatMap { facts[$0] }?.presentsNodes == true
    }

    func restart() {
        stop()
        servers = []
        facts = [:]
        nodeLabels = [:]
        start()
    }

    func stop() {
        browser?.cancel()
        browser = nil
        isSearching = false
    }

    func resolve(_ server: DiscoveredServer) async throws -> String {
        let resolver = BonjourResolver(server: server)
        resolvers[server.id] = resolver
        defer { resolvers.removeValue(forKey: server.id) }
        return try await resolver.resolve()
    }

    /// Give Bonjour a short window to populate after app launch or a network
    /// handoff. Saved-session recovery uses these candidates to find the same
    /// stable server instance at its current address, so another server on the
    /// same network does not end the wait.
    func availableServers(clusterId: String?, timeoutMs: UInt64 = 3_000) async -> [DiscoveredServer] {
        let clusterId = clusterId?.lowercased()
        start()
        let intervalMs: UInt64 = 150
        var waitedMs: UInt64 = 0
        while !servers.contains(where: { clusterId == nil || $0.clusterId == clusterId }) && waitedMs < timeoutMs && !Task.isCancelled {
            try? await Task.sleep(nanoseconds: intervalMs * 1_000_000)
            waitedMs += intervalMs
        }
        return DiscoveredCluster.sorted(servers, by: arrival)
    }

    private func update(_ results: Set<NWBrowser.Result>) {
        let found = results
            .compactMap(DiscoveredServer.init)
            .sorted {
                let byName = $0.name.localizedCaseInsensitiveCompare($1.name)
                return byName == .orderedSame ? $0.id < $1.id : byName == .orderedAscending
            }
        arrival += found.map(\.id).filter { !arrival.contains($0) }
        servers = found
    }

    private func update(_ state: NWBrowser.State) {
        switch state {
        case .setup, .ready:
            errorMessage = nil
        case .waiting:
            errorMessage = "Discovery is waiting for local-network access. You can still add a server manually."
        case .failed(let error):
            isSearching = false
            errorMessage = "Local-network discovery failed: \(error.localizedDescription)"
        case .cancelled:
            isSearching = false
        @unknown default:
            break
        }
    }
}

/// `NWBrowser` deliberately returns a Bonjour service rather than resolving
/// every result. Foundation's resolver supplies fresh addresses only after a
/// person chooses one server. Prefer that numeric address so reconnecting also
/// escapes a stale `.local` DNS cache.
///
/// `@MainActor` is load-bearing, not decoration. `NetService` delivers every
/// outcome — success, failure, and its own `withTimeout:` expiry — through
/// run-loop sources. A `nonisolated` `async` method runs on a cooperative-pool
/// thread whose run loop is never spun, so no delegate callback could ever
/// fire: the continuation leaked and `await` never returned, wedging both the
/// connect screen and saved-session recovery. Being main-actor isolated puts
/// the resolve on the main run loop, which SwiftUI already spins.
@MainActor
final class BonjourResolver: NSObject, @preconcurrency NetServiceDelegate {
    private let service: NetService
    private var continuation: CheckedContinuation<String, Error>?
    private var timeoutTask: Task<Void, Never>?
    private var finished = false

    init(name: String, type: String, domain: String) {
        let type = type.hasSuffix(".") ? type : type + "."
        let domain = domain.hasSuffix(".") ? domain : domain + "."
        service = NetService(domain: domain, type: type, name: name)
        super.init()
    }

    convenience init(server: DiscoveredServer) {
        self.init(name: server.name, type: server.type, domain: server.domain)
    }

    /// Resolves to an `http://host:port` origin, or throws. It always returns:
    /// the explicit main-run-loop scheduling is what makes `NetService`'s own
    /// callbacks reachable, and the Task-side deadline one second past the
    /// service timeout is belt and braces so no future scheduling regression
    /// can strand a caller again.
    func resolve(timeout: TimeInterval = 5) async throws -> String {
        try await withCheckedThrowingContinuation { continuation in
            self.continuation = continuation
            service.delegate = self
            service.schedule(in: .main, forMode: .common)
            service.resolve(withTimeout: timeout)
            timeoutTask = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(timeout + 1))
                guard !Task.isCancelled else { return }
                self?.finish(.failure(ServerDiscoveryError.resolutionFailed))
            }
        }
    }

    func netServiceDidResolveAddress(_ sender: NetService) {
        guard sender.port > 0,
              let host = BonjourAddress.numericHost(from: sender.addresses ?? [])
                ?? sender.hostName else {
            finish(.failure(ServerDiscoveryError.invalidService))
            return
        }
        finish(.success(BonjourAddress.origin(host: host, port: sender.port)))
    }

    func netService(_ sender: NetService, didNotResolve errorDict: [String: NSNumber]) {
        finish(.failure(ServerDiscoveryError.resolutionFailed))
    }

    private func finish(_ result: Result<String, Error>) {
        guard !finished else { return }
        finished = true
        timeoutTask?.cancel()
        timeoutTask = nil
        service.delegate = nil
        service.stop()
        continuation?.resume(with: result)
        continuation = nil
    }

}

/// Pure URL formatting kept outside the Foundation delegate so both IPv4/DNS
/// and IPv6 service resolutions can be covered without a live Bonjour lookup.
enum BonjourAddress {
    static func origin(host: String, port: Int) -> String {
        let host = host.trimmingCharacters(in: CharacterSet(charactersIn: "."))
        let escapedHost = host.replacingOccurrences(of: "%", with: "%25")
        let formattedHost = escapedHost.contains(":") && !escapedHost.hasPrefix("[")
            ? "[\(escapedHost)]"
            : escapedHost
        return "http://\(formattedHost):\(port)"
    }

    static func numericHost(from addresses: [Data]) -> String? {
        let ordered = addresses.sorted { lhs, rhs in
            addressFamily(lhs) == AF_INET && addressFamily(rhs) != AF_INET
        }
        for address in ordered {
            let host = address.withUnsafeBytes { bytes -> String? in
                guard address.count >= MemoryLayout<sockaddr>.size,
                      let base = bytes.baseAddress?.assumingMemoryBound(to: sockaddr.self) else {
                    return nil
                }
                var buffer = [CChar](repeating: 0, count: Int(NI_MAXHOST))
                let result = getnameinfo(
                    base,
                    socklen_t(address.count),
                    &buffer,
                    socklen_t(buffer.count),
                    nil,
                    0,
                    NI_NUMERICHOST
                )
                guard result == 0 else { return nil }
                return String(cString: buffer)
            }
            if let host, !host.isEmpty { return host }
        }
        return nil
    }

    private static func addressFamily(_ address: Data) -> Int32? {
        address.withUnsafeBytes { bytes in
            guard address.count >= MemoryLayout<sockaddr>.size,
                  let base = bytes.baseAddress?.assumingMemoryBound(to: sockaddr.self) else {
                return nil
            }
            return Int32(base.pointee.sa_family)
        }
    }
}

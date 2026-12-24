import Foundation

/// One node of the cluster a person signed in to: an address and a label.
/// It is never an identity of its own — that is the cluster id
/// (`instance_id`), which every committed voter answers with.
struct ClusterNode: Codable, Equatable, Hashable {
    var url: String
    var label: String

    /// The server's own ceiling for the list; anything longer is not one.
    static let maximumCount = 8

    /// Canonical, de-duplicated and bounded, in the server's order. An entry
    /// that could not become a request authority is dropped.
    static func canonical(_ nodes: [ClusterNode]) -> [ClusterNode] {
        var seen = Set<String>()
        return Array(nodes.compactMap { node -> ClusterNode? in
            guard let origin = Session.canonicalOrigin(node.url), seen.insert(origin).inserted else { return nil }
            let label = node.label.trimmingCharacters(in: .whitespacesAndNewlines)
            return ClusterNode(url: origin, label: label.isEmpty ? hostLabel(origin) : label)
        }.prefix(maximumCount))
    }

    static func hostLabel(_ url: String) -> String { URL(string: url)?.host ?? url }

    /// A cleartext peer never stands in for an HTTPS origin: it would put the
    /// account token on the wire.
    static func mayReplace(_ primary: String, with candidate: String) -> Bool {
        Session.canonicalOrigin(primary)?.hasPrefix("https://") != true
            || Session.canonicalOrigin(candidate)?.hasPrefix("https://") == true
    }

    /// The saved nodes to try when `origin`, the last one that worked, did not
    /// answer. Discovery comes after these.
    static func recoveryOrder(after origin: String, nodes: [ClusterNode]) -> [String] {
        let failed = Session.canonicalOrigin(origin)
        return canonical(nodes).map(\.url).filter { $0 != failed && mayReplace(origin, with: $0) }
    }
}

/// `GET /api/v1/cluster/ingress` (signed in). `nodes` is absent on servers that
/// predate labels; the URL's host stands in for the label there.
struct ClusterIngress: Codable {
    struct Node: Codable {
        var url: String?
        var label: String?
    }
    var nodeUrls: [String]?
    var nodes: [Node]?

    var members: [ClusterNode] {
        let labelled = (nodes ?? []).compactMap { node in
            node.url.map { ClusterNode(url: $0, label: node.label ?? "") }
        }
        return ClusterNode.canonical(labelled.isEmpty
            ? (nodeUrls ?? []).map { ClusterNode(url: $0, label: "") }
            : labelled)
    }
}

/// What an origin's public `/api/v1/server` said, and the origin that said it
/// (HTTP discovery addresses are upgraded to the listener's HTTPS port first).
struct ClusterProof {
    let origin: String
    let info: ServerInfo
}

/// Verifies nodes and moves the session between them.
///
/// The trust rule lives in `Session`; this only gathers the proof it needs and
/// serializes the moves, so ten reads that fail together cost one walk.
@MainActor
enum ClusterFailover {
    private struct Walk {
        let failed: String
        let generation: UInt64
        let task: Task<(origin: String?, refused: Set<String>), Never>
    }
    private static var walk: Walk?

    /// Ask one origin, without credentials, which cluster it belongs to. Only
    /// the saved cluster id makes it usable; any other answer bars it.
    static func prove(_ origin: String, session: Session = .shared) async -> ClusterProof? {
        guard let plan = session.probePlan, let proof = await plan.probe(origin) else { return nil }
        guard session.recordProof(proof.origin, instanceId: proof.info.instanceId, clusterId: plan.clusterId) else {
            session.recordProof(origin, instanceId: proof.info.instanceId, clusterId: plan.clusterId)
            return nil
        }
        return proof
    }

    /// The origin a failed read should be sent to next, or nil to let it fail.
    /// `tried` is this request's own memory, which bounds it to one pass.
    static func successor(after failed: String, generation: UInt64, tried: inout Set<String>,
                          session: Session = .shared) async -> String? {
        tried.insert(failed)
        // Another read is already looking for this node's replacement.
        if let running = walk, running.failed == failed, running.generation == generation {
            let result = await running.task.value
            tried.formUnion(result.refused)
            return result.origin.flatMap { tried.contains($0) ? nil : $0 }
        }
        guard let candidates = session.failoverCandidates(after: failed, generation: generation),
              let current = session.canonicalPrimaryOrigin else { return nil }
        // Another read already moved the session.
        if current != failed { return tried.contains(current) ? nil : current }
        let remaining = candidates.filter { !tried.contains($0) }
        let task = Task { @MainActor () -> (origin: String?, refused: Set<String>) in
            var refused = Set<String>()
            for candidate in remaining {
                guard let proof = await prove(candidate, session: session),
                      session.moveOrigin(from: failed, to: proof.origin, generation: generation) else {
                    refused.insert(candidate)
                    continue
                }
                return (session.canonicalPrimaryOrigin, refused)
            }
            return (nil, refused)
        }
        walk = Walk(failed: failed, generation: generation, task: task)
        let result = await task.value
        if walk?.task == task { walk = nil }
        tried.formUnion(result.refused)
        return result.origin
    }

    /// The next node for one media path. A URL that carries the account token
    /// is only built for an origin that satisfies the trust rule, so an
    /// unverified node is asked first and skipped when it does not answer with
    /// this cluster's id. Capability URLs carry no token and are not delayed.
    static func nextMediaURL(_ path: String, authenticated: Bool, session: Session = .shared) async -> URL? {
        while let candidate = session.nextMediaFailoverOrigin(for: path) {
            if let url = session.mediaFailoverURL(path, at: candidate, authenticated: authenticated) { return url }
            if let proof = await prove(candidate, session: session),
               ClusterNode.mayReplace(session.credentials.origin, with: proof.origin),
               let url = session.mediaFailoverURL(path, at: proof.origin, authenticated: authenticated) { return url }
        }
        return nil
    }
}

extension ReadAfterHTTP {
    /// Failures of the transport, not answers and not a device without a
    /// network: only these say that this node, rather than the cluster, is
    /// the problem.
    static func isNodeFailure(_ error: Error) -> Bool {
        guard let code = (error as? URLError)?.code else { return false }
        switch code {
        case .cannotConnectToHost, .networkConnectionLost, .timedOut, .cannotFindHost, .dnsLookupFailed: return true
        default: return false
        }
    }
}

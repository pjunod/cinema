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
        guard !session.walkWasFruitless(from: failed, generation: generation) else { return nil }
        // Another read is already looking for this node's replacement.
        if let running = walk, running.failed == failed, running.generation == generation {
            let result = await running.task.value
            tried.formUnion(result.refused)
            return result.origin.flatMap { tried.contains($0) ? nil : $0 }
        }
        let pinned = session.pinnedFailureCandidates(after: failed, generation: generation)
        guard let candidates = pinned ?? session.failoverCandidates(after: failed, generation: generation),
              let current = session.canonicalPrimaryOrigin else { return nil }
        // Another read already moved the session.
        if current != failed { return tried.contains(current) ? nil : current }
        let remaining = candidates.filter { !tried.contains($0) }
        let task = Task { @MainActor () -> (origin: String?, refused: Set<String>) in
            var refused = Set<String>(), answered = false
            if pinned != nil {
                // Pinned, but not there yet: the pinned node is the one to use.
                if session.pinMove != nil {
                    await followPin(session: session)
                    if let moved = session.canonicalPrimaryOrigin, moved != failed { return (moved, refused) }
                }
                // The pinned node cannot say that the pin stopped applying.
                guard await nodesAreHidden(accordingTo: remaining, session: session) else {
                    if !remaining.isEmpty { session.recordFruitlessWalk(from: failed, generation: generation) }
                    return (nil, Set(remaining))
                }
                session.releasePin()
            }
            for candidate in remaining {
                guard let proof = await prove(candidate, session: session) else {
                    refused.insert(candidate)
                    continue
                }
                answered = true
                if session.moveOrigin(from: failed, to: proof.origin, generation: generation) {
                    return (session.canonicalPrimaryOrigin, refused)
                }
                refused.insert(candidate)
            }
            if !answered, !remaining.isEmpty { session.recordFruitlessWalk(from: failed, generation: generation) }
            return (nil, refused)
        }
        walk = Walk(failed: failed, generation: generation, task: task)
        let result = await task.value
        if walk?.task == task { walk = nil }
        tried.formUnion(result.refused)
        return result.origin
    }

    /// Ask the other nodes, without credentials, whether the cluster stopped
    /// presenting its nodes. The first of them that knows decides.
    static func nodesAreHidden(accordingTo nodes: [String], session: Session = .shared) async -> Bool {
        for node in nodes {
            if let presents = await prove(node, session: session)?.info.presentNodes { return !presents }
        }
        return false
    }

    /// Take the session to the node it is pinned to, now if nothing holds the
    /// origin and otherwise when the last holder lets go. A pinned node that
    /// cannot be verified leaves the session where it is.
    static func followPin(session: Session = .shared) async {
        guard let move = session.pinMove, let proof = await prove(move.to, session: session) else { return }
        _ = session.moveOrigin(from: move.from, to: proof.origin, generation: move.generation, toPin: true)
    }

    private static var recheck: (origin: String, generation: UInt64, task: Task<Bool, Never>)?

    /// Shortly after a walk found no node, a read asks its own node whether it
    /// is back, once for all the reads waiting, before it commits to a full
    /// request timeout. True when the read should go ahead.
    static func worthAsking(_ origin: String, generation: UInt64, session: Session = .shared) async -> Bool {
        guard session.walkWasFruitless(from: origin, generation: generation) else { return true }
        if let recheck, recheck.origin == origin, recheck.generation == generation { return await recheck.task.value }
        let task = Task { @MainActor in await prove(origin, session: session) != nil }
        recheck = (origin, generation, task)
        let back = await task.value
        if recheck?.task == task { recheck = nil }
        if back { session.forgetFruitlessWalk() }
        return back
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

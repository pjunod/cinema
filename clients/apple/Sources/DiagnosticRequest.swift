import Foundation

/// One API request's line in the incident report: which part of the product it
/// served, how it was answered and, when it was refused, the server's typed
/// code. The status alone cannot tell a 409 `vod_reopen_required` from a 409
/// `hevc_configuration_unverified`. The Swift side of `diagnosticRouteFor` and
/// `observeDiagnosticResponse` in `crates/plurxd/src/web/core/api.js`.
struct DiagnosticRequest {
    /// A refusal body longer than this names no typed code.
    static let maximumRefusalBytes = 16_384
    private let route: String
    private let method: String
    private let started = ProcessInfo.processInfo.systemUptime
    /// The sign-in that sent the request; nil when it was not this session's.
    private let generation: UInt64?

    /// `generation` is the sign-in the request was made under. An answer that
    /// settles after it ended belongs to no report.
    init(_ request: URLRequest, generation: UInt64?) {
        let path = request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false)?.percentEncodedPath } ?? ""
        route = Self.route(for: path)
        method = request.httpMethod ?? "GET"
        self.generation = generation
    }

    /// A movie start is `/files/{id}/decision` then `/files/{id}/hls/sessions`
    /// (local or shared file base alike), then `/hls/...` for the session; none
    /// of those may read as `browse`, or a failed start looks like a failed
    /// catalogue read. Live TV is its own class: a tuner start is not a file
    /// start.
    static func route(for path: String) -> String {
        let prefix = "/api/v1"
        let p = path.hasPrefix(prefix + "/") ? String(path.dropFirst(prefix.count)) : path
        if p.hasPrefix("/auth") || p == "/me" { return "auth" }
        if p.hasPrefix("/diagnostics") { return "diagnostics" }
        if p.hasPrefix("/live-tv/") || p == "/live-tv" { return "live_tv" }
        if ["/sessions", "/stream", "/hls/", "/playback-handoffs"].contains(where: p.hasPrefix)
            || DiagnosticWire.matches(p, "^/library-channels/[^/]+/(resolve|sessions)(/|$)")
            || DiagnosticWire.matches(p, "/files/[^/]+/(decision|direct|stream\\.mp4|hls)(/|$)") { return "playback" }
        if p.hasPrefix("/settings") { return "settings" }
        return "browse"
    }

    /// The closed value for a refusal's code: never the server's text.
    static func code(_ value: String?) -> String {
        guard let value, !value.isEmpty else { return "untyped" }
        return DiagnosticCodes.codes.contains(value) ? value : "unlisted"
    }
    static func code(body: Data?) -> String {
        guard let body, body.count <= maximumRefusalBytes,
              let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else { return code(nil) }
        return code(object["code"] as? String)
    }

    /// Names why a start was refused; the code alone covers many causes.
    static let startCauseHeader = "x-plurx-start-cause"

    func answered(_ response: URLResponse?, body: Data?) {
        let http = response as? HTTPURLResponse
        answered(http?.statusCode ?? 0, body: body, cause: http?.value(forHTTPHeaderField: Self.startCauseHeader))
    }
    /// The recorder keeps only a `cause` from the closed list.
    func answered(_ status: Int, body: Data?, cause: String? = nil) {
        guard status >= 400 else { return record(status, [:]) }
        var facts: [String: DiagnosticFact] = ["code": .text(Self.code(body: body))]
        if let cause { facts["start_cause"] = .text(cause) }
        record(status, facts)
    }

    /// A request that never came back, or was given up on.
    func unanswered(_ error: Error) {
        let cancelled = error is CancellationError || (error as? URLError)?.code == .cancelled
        record(0, ["failure": .text(cancelled ? "cancelled" : "network")])
    }

    private func record(_ status: Int, _ extra: [String: DiagnosticFact]) {
        guard let generation, Session.shared.playbackAuthorization.generation == generation else { return }
        let elapsed = (ProcessInfo.processInfo.systemUptime - started) * 1000
        var facts: [String: DiagnosticFact] = ["route": .text(route), "method": .text(method), "status": .number(UInt64(max(0, status))),
            "duration_ms": .number(UInt64(min(604_800_000, max(0, elapsed))))]
        facts.merge(extra) { _, new in new }
        DiagnosticRecorder.shared.record("network", "request", facts, generation: generation)
    }
}

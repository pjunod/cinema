import Foundation

private final class SharedManagementRedirectFence: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession,
        didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        let decision = ServerTrust.shared.disposition(for: challenge)
        completionHandler(decision.0, decision.1)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) { completionHandler(nil) }
}
struct SharedSharingManagementClient {
    private let auth: (origin: String, token: String?, generation: UInt64)
    private let transport: URLSession
    private static let session = URLSession(configuration: .ephemeral, delegate: SharedManagementRedirectFence(), delegateQueue: nil)
    init() throws { try self.init(transport: Self.session) }
    #if DEBUG
    init(testTransport: URLSession) throws { try self.init(transport: testTransport) }
    #endif
    private init(transport: URLSession) throws {
        let value = Session.shared.playbackAuthorization
        guard Session.canonicalOrigin(value.origin) != nil, value.token?.isEmpty == false else { throw APIError.badURL }
        auth = value; self.transport = transport
    }
    func requireCurrent() throws {
        let current = Session.shared.playbackAuthorization
        guard Session.shared.isSameServer(auth.origin), current.token == auth.token, current.generation == auth.generation else { throw APIError.badURL }
    }
    private func id(_ value: String) throws -> String {
        guard PlaybackFileContext.canonicalUUID(value) else { throw APIError.badURL }; return value
    }
    private func request(_ path: String, method: String = "GET", body: [String: SharedPlaybackJSON]? = nil, after: String? = nil, timeout: TimeInterval = 30) async throws -> Data {
        try requireCurrent()
        var components = URLComponents(string: auth.origin + "/api/v1/" + path)!
        if let after { components.queryItems = [URLQueryItem(name: "after", value: try id(after))] }
        guard let url = components.url else { throw APIError.badURL }
        var request = URLRequest(url: url); request.httpMethod = method; request.timeoutInterval = timeout
        request.setValue("Bearer \(auth.token!)", forHTTPHeaderField: "Authorization")
        ReadAfterHTTP.bindCaptured(origin: auth.origin, token: auth.token, generation: auth.generation, to: &request)
        if let body {
            let data = try JSONEncoder().encode(body)
            guard data.count <= 131_072 else { throw SharedSharingManagementError.invalid("Sharing update exceeds the server’s 128 KiB mutation limit. No request was sent.") }
            request.httpBody = data; request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let (data, response) = try await ReadAfterHTTP.shared.data(for: request, using: transport, refuseRedirects: true); try requireCurrent()
        guard let http = response as? HTTPURLResponse, Session.shared.answered(http.url, for: url) else { throw APIError.badURL }
        if http.statusCode == 401 || http.statusCode == 403 { SharedSharingSecretDraft.retireAuthorization(generation: auth.generation) }
        guard data.count <= ((path == "libraries" || path == "users" || path == "sharing/imports" || path.hasSuffix("/assignments")) ? 4_194_304 : 131_072) else { throw APIError.badURL }
        guard (200...299).contains(http.statusCode) else {
            struct Refusal: Decodable { let code: String; let message: String }
            if let refusal = try? JSONDecoder().decode(Refusal.self, from: data) { throw APIError.refused(status: http.statusCode, code: refusal.code, message: refusal.message, positionMs: nil) }
            throw APIError.http(http.statusCode)
        }
        return data
    }
    private func decode<T: Decodable>(_ type: T.Type, _ data: Data) throws -> T {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: data)
    }
    func libraries() async throws -> [SharedSharingLocalLibrary] {
        let rows = try decode([SharedSharingLocalLibrary].self, await request("libraries"))
        guard rows.count <= 4096, Set(rows.map(\.id)).count == rows.count, rows.allSatisfy({ $0.id >= 0 }) else { throw APIError.badURL }
        return rows.filter { ["movies", "shows"].contains($0.kind) }
    }
    func viewers() async throws -> [SharedSharingViewer] {
        let rows = try decode([SharedSharingViewer].self, await request("users"))
        guard rows.count <= 4096, Set(rows.map(\.id)).count == rows.count, rows.allSatisfy({ $0.id >= 0 }) else { throw APIError.badURL }; return rows
    }
    /// A row of an import kind the app does not manage (null pairing code)
    /// is kept read-only; any other row that fails its shape fails the list.
    func imports() async throws -> SharedSharingImports {
        struct Reply: Decodable { let imports: [SharedSharingImportRow] }
        let rows = try decode(Reply.self, await request("sharing/imports")).imports
        var list = SharedSharingImports(managed: [], unmanaged: [])
        for row in rows {
            switch row {
            case .managed(let value): list.managed.append(value)
            case .unmanaged(let value): list.unmanaged.append(value)
            }
        }
        let ids = list.managed.map(\.id) + list.unmanaged.map(\.id)
        guard rows.count <= 32, Set(ids).count == ids.count else { throw APIError.badURL }
        return list
    }
    func exports(after: String? = nil) async throws -> (rows: [SharedSharingExport], next: String?) {
        struct Reply: Decodable { let exports: [SharedSharingExport]; let next: String? }
        let reply = try decode(Reply.self, await request("sharing/exports", after: after))
        guard reply.exports.count <= 32, Set(reply.exports.map(\.id)).count == reply.exports.count,
              reply.next.map({ PlaybackFileContext.canonicalUUID($0) && $0 != after }) ?? true else { throw APIError.badURL }
        try reply.exports.forEach { try $0.validate() }; return (reply.exports, reply.next)
    }
    /// `olderRecipient`: the other Cinema refuses an invitation with more than four servers.
    func invite(libraries: [String], ttlSeconds: Int64 = 86400, olderRecipient: Bool = false) async throws -> SharedSharingInvitation {
        try SharedSharingValidation.ids(libraries)
        guard !libraries.isEmpty, (1...604800).contains(ttlSeconds) else { throw APIError.badURL }
        var body: [String: SharedPlaybackJSON] = ["library_ids": .array(libraries.map(SharedPlaybackJSON.string)), "ttl_seconds": .integer(ttlSeconds)]
        if olderRecipient { body["older_recipient"] = .bool(true) }
        let row = try decode(SharedSharingInvitation.self, await request("sharing/invitations", method: "POST", body: body))
        guard PlaybackFileContext.canonicalUUID(row.id), Self.validInvitation(row.invitation) else { throw APIError.badURL }; return row
    }
    private static func validInvitation(_ value: String) -> Bool {
        PlaybackFileContext.matches(value, "^(cinema-share-v1:[A-Za-z0-9_-]{1,32768}|cinema-connect-v1:[A-Za-z0-9_-]{1,65535})$")
    }
    private func invitation(_ value: String) throws -> SharedPlaybackJSON {
        guard Self.validInvitation(value) else { throw SharedSharingManagementError.invalid("Paste a valid Cinema invitation.") }; return .string(value)
    }
    struct NetworkShare: Decodable { let tsFqdn: String; let inviteUrl: String }
    /// What Cinema did with one Tailscale share and its saved API key.
    struct ShareOutcome: Decodable, Equatable {
        let tsFqdn: String; let outcome: String
        var accepted: Bool { ["accepted", "already_shared"].contains(outcome) }
        var reason: String {
            switch outcome {
            case "accepted": return "Cinema authorized this Tailscale connection, but the other Cinema still does not answer. Check that it is running with sharing turned on."
            case "already_shared": return "This Tailscale share was already accepted, but the other Cinema still does not answer. Check that it is running. If another person in your tailnet accepted the share, ask for a fresh invitation."
            case "no_key": return "No Tailscale API key is saved, so Cinema can’t authorize this connection for you."
            case "key_refused": return "Tailscale refused the saved API key. It may have expired. Replace it, or use the link."
            case "different_account": return "The saved API key belongs to a different Tailscale account than the one this Cinema connects with, so Cinema did not use it."
            case "account_unconfirmed": return "Cinema couldn’t confirm that the saved API key and this Cinema’s Tailscale device belong to the same user, so it did not use the key."
            case "not_connected": return "This Cinema isn’t connected to Tailscale yet, so it can’t authorize the connection."
            case "refused": return "Tailscale refused this share. It may have expired, been used already, or be meant for someone else. If the link doesn’t work either, ask for a fresh invitation."
            case "unexpected_device": return "The invitation’s link added a different device to your Tailscale network than the one it names. Check with the other owner, and remove that device in Tailscale if you don’t recognize it."
            case "holder_unreachable": return "The server that keeps your Tailscale API key did not answer, so Cinema couldn’t authorize this connection."
            case "holder_outdated": return "The server that keeps your Tailscale API key runs an older Cinema version. Update it so Cinema can authorize connections for you."
            case "rate_limited": return "Tailscale or the server that keeps the key is limiting requests. Wait a minute and try again, or use the link."
            case "unavailable": return "Cinema couldn’t reach Tailscale to authorize this connection."
            case "outcome_unknown": return "Tailscale did not confirm whether it authorized this connection."
            default: return "Cinema couldn’t authorize this connection for you."
            }
        }
    }
    struct Connection: Decodable {
        let network: [NetworkShare]; let connected: Bool; let acceptance: [ShareOutcome]?
        /// The shares whose link may still work. A link Tailscale accepted,
        /// even for another device, works only once.
        var links: [NetworkShare] {
            network.filter { share in !(acceptance ?? []).contains { $0.tsFqdn == share.tsFqdn && ($0.accepted || $0.outcome == "unexpected_device") } }
        }
        /// Why shares are not connected, each reason once. An accepted share
        /// has one only when the other Cinema is `late` to answer.
        func reasons(late: Bool) -> [String] {
            var seen = Set<String>()
            return (acceptance ?? []).filter { late || !$0.accepted }.map(\.reason).filter { seen.insert($0).inserted }
        }
    }
    /// Check an invitation the administrator just accepted, letting Cinema
    /// authorize its Tailscale shares. A server from before that refuses the
    /// request; it is then asked as before and the links are used.
    func acceptConnection(_ value: String) async throws -> Connection {
        do {
            return try checked(await request("sharing/connection", method: "POST", body: ["invitation": try invitation(value), "probe": .bool(true), "accept": .bool(true)], timeout: 60))
        } catch APIError.refused(status: 400, _, _, _) {
            return try await connection(value)
        } catch APIError.http(400) {
            return try await connection(value)
        }
    }
    func connection(_ value: String, probe: Bool = false) async throws -> Connection {
        try checked(await request("sharing/connection", method: "POST", body: ["invitation": try invitation(value), "probe": .bool(probe)]))
    }
    private func checked(_ data: Data) throws -> Connection {
        let row = try decode(Connection.self, data)
        guard Set(row.network.map(\.tsFqdn)).count == row.network.count,
              row.network.allSatisfy({ PlaybackFileContext.matches($0.inviteUrl, "^https://login\\.tailscale\\.com/admin/invite/[A-Za-z0-9_-]{1,256}$") }) else { throw APIError.badURL }
        return row
    }
    func authorizeNetwork(_ token: String) async throws {
        let data = try await request("sharing/network-authorization", method: "PUT", body: ["token": .string(token)])
        struct Reply: Decodable { let configured: Bool }
        guard try decode(Reply.self, data).configured else { throw APIError.badURL }
    }
    func importSource(invitation value: String) async throws -> SharedSharingImport {
        let row = try decode(SharedSharingImport.self, await request("sharing/imports", method: "POST", body: ["invitation": try invitation(value)])); try row.validate(); return row
    }
    func rePair(_ row: SharedSharingImportSummary, invitation value: String) async throws -> SharedSharingImport {
        guard row.lifecycleGeneration >= 1 else { throw APIError.badURL }
        let result = try decode(SharedSharingImport.self, await request("sharing/imports/\(id(row.id))/re-pair", method: "POST", body: ["expected_lifecycle_generation": .integer(row.lifecycleGeneration), "invitation": try invitation(value)]))
        try result.validate(); guard result.id == row.id, result.import.sourceServerId == row.sourceServerId, result.import.catalogueEpoch == row.catalogueEpoch else { throw APIError.badURL }; return result
    }
    func rotate(_ row: SharedSharingImportSummary) async throws -> SharedSharingImport {
        guard row.state == "active" else { throw SharedSharingManagementError.invalid("Source must be active to rotate its credential.") }
        let result = try decode(SharedSharingImport.self, await request("sharing/imports/\(id(row.id))/rotate", method: "POST", body: [:]))
        try result.validate(); guard result.id == row.id, result.import.sourceServerId == row.sourceServerId, result.import.catalogueEpoch == row.catalogueEpoch else { throw APIError.badURL }; return result
    }
    private func mutation(_ path: String, method: String, body: [String: SharedPlaybackJSON]? = nil, resultKey: String = "updated") async throws {
        let wire = try JSONDecoder().decode([String: SharedPlaybackJSON].self, from: await request(path, method: method, body: body))
        guard wire[resultKey] == .bool(true) else { throw APIError.badURL }
    }
    func approve(_ row: SharedSharingExport, enteredCode: String) async throws {
        try row.validate(); guard SharedSharingValidation.code(enteredCode), enteredCode == row.pairingCode else { throw SharedSharingManagementError.invalid("Enter the matching 16-character pairing code shown on the importing server.") }
        try await mutation("sharing/exports/\(id(row.id))/approve", method: "POST", body: ["expected_mutation_generation": .integer(row.grant.mutationGeneration), "pairing_code": .string(enteredCode)])
    }
    func scope(_ row: SharedSharingExport, libraries: [String]) async throws {
        try row.validate(); try SharedSharingValidation.ids(libraries)
        try await mutation("sharing/exports/\(id(row.id))/libraries", method: "PUT", body: ["expected_mutation_generation": .integer(row.grant.mutationGeneration), "library_ids": .array(libraries.map(SharedPlaybackJSON.string))])
    }
    func cancelInvitation(_ value: String) async throws { try await mutation("sharing/invitations/\(id(value))", method: "DELETE", resultKey: "cancelled") }
    func revoke(_ value: String) async throws { try await mutation("sharing/exports/\(id(value))", method: "DELETE", resultKey: "revoked") }
    func disconnect(_ value: String) async throws { try await mutation("sharing/imports/\(id(value))", method: "DELETE", resultKey: "disabled") }
    func endpoints() async throws -> SharedSharingEndpointManifest? {
        struct Reply: Decodable { let manifest: SharedSharingEndpointManifest? }
        let value = try decode(Reply.self, await request("sharing/endpoints")).manifest
        if let value {
            guard value.revision >= 0, !value.endpoints.isEmpty else { throw APIError.badURL }
            try value.endpoints.forEach { try $0.validate() }
        }
        return value
    }
    private func endpointBody(_ endpoints: [SharedSharingEndpoint]) throws -> SharedPlaybackJSON {
        guard !endpoints.isEmpty else { throw APIError.badURL }
        try endpoints.forEach { try $0.validate() }
        return .array(endpoints.map { endpoint in .object([
            "ipv4": .string(endpoint.ipv4), "ipv6": endpoint.ipv6.map(SharedPlaybackJSON.string) ?? .null,
            "ts_fqdn": .string(endpoint.tsFqdn), "port": .integer(Int64(endpoint.port)), "spki_sha256": .string(endpoint.spkiSha256)
        ]) })
    }
    func saveManifest(expectedRevision: Int64, endpoints: [SharedSharingEndpoint]) async throws {
        guard (0..<Int64.max).contains(expectedRevision) else { throw APIError.badURL }
        try await mutation("sharing/endpoints", method: "PUT", body: ["expected_revision": .integer(expectedRevision), "endpoints": try endpointBody(endpoints)])
    }
    func saveSourceEndpoints(_ row: SharedSharingImportSummary, endpoints: [SharedSharingEndpoint], confirmNewPins: Bool) async throws {
        guard (1..<Int64.max).contains(row.endpointGeneration), ["claiming", "pending", "active"].contains(row.state) else { throw APIError.badURL }
        let oldPins = Set(row.endpoints.map(\.spkiSha256))
        guard confirmNewPins || endpoints.allSatisfy({ oldPins.contains($0.spkiSha256) }) else { throw SharedSharingManagementError.invalid("Review and explicitly confirm every new TLS pin before saving.") }
        try await mutation("sharing/imports/\(id(row.id))/endpoints", method: "PUT", body: ["expected_endpoint_generation": .integer(row.endpointGeneration), "endpoints": try endpointBody(endpoints), "confirm_new_pins": .bool(confirmNewPins)])
    }
    func assignments(_ row: SharedSharingImportSummary) async throws -> SharedSharingAssignmentSnapshot {
        let result = try decode(SharedSharingAssignmentSnapshot.self, await request("sharing/imports/\(id(row.id))/assignments"))
        try result.validate(for: row); return result
    }
    func sourceLibraries(_ row: SharedSharingImportSummary) async throws -> SharedSharingSourceLibrariesSnapshot {
        guard row.state == "active" else { throw APIError.badURL }
        let result = try decode(SharedSharingSourceLibrariesSnapshot.self, await request("sharing/imports/\(id(row.id))/libraries"))
        try result.validate(for: row); return result
    }
    func saveAssignments(_ snapshot: SharedSharingAssignmentSnapshot, for row: SharedSharingImportSummary, groups: [SharedSharingAssignmentGroup]) async throws {
        try snapshot.validate(for: row); try SharedSharingValidation.assignments(groups)
        let values = groups.map { group in SharedPlaybackJSON.object(["library_id": .string(group.libraryId), "user_ids": .array(group.userIds.map(SharedPlaybackJSON.integer))]) }
        try await mutation("sharing/imports/\(id(row.id))/assignments", method: "PUT", body: ["expected_assignment_generation": .integer(snapshot.expectedAssignmentGeneration), "assignments": .array(values)])
    }

}

extension SharedSharingManagementClient {
    func renameShare(_ scope: SharedLimitScope, from current: String, to name: String) async throws {
        let value = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty, value.utf8.count <= 128, SharedSharingUnmanagedImport.displayable(value) != nil else {
            throw SharedSharingManagementError.invalid("Enter a name of up to 128 bytes.")
        }
        let kind = scope.source ? "exports" : "imports"
        try await mutation("sharing/\(kind)/\(id(scope.id))/name", method: "PUT",
                           body: ["expected_name": .string(current), "name": .string(value)])
    }

    private func limitsPath(_ scope: SharedLimitScope) throws -> String {
        let kind = scope.source ? "exports" : "imports"
        return "sharing/\(kind)/\(try id(scope.id))/limits"
    }

    private func encodedLimits<T: Encodable>(_ value: T) throws -> SharedPlaybackJSON {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        return try JSONDecoder().decode(SharedPlaybackJSON.self, from: encoder.encode(value))
    }

    func playbackDefaults() async throws -> SharedLimitDefaults {
        try decode(SharedLimitDefaults.self, await request("sharing/limits"))
    }

    func savePlaybackDefaults(_ defaults: SharedLimitDefaults) async throws -> SharedLimitDefaults {
        guard let body = try encodedLimits(defaults).object else { throw APIError.badURL }
        return try decode(SharedLimitDefaults.self, await request("sharing/limits", method: "PUT", body: body))
    }

    func playbackLimits(_ scope: SharedLimitScope) async throws -> SharedLimitSnapshot {
        try decode(SharedLimitSnapshot.self, await request(limitsPath(scope)))
    }

    func savePlaybackLimits(_ limits: SharedPlaybackLimits?, for scope: SharedLimitScope,
                            generation: UInt64) async throws -> SharedLimitSnapshot {
        let body: [String: SharedPlaybackJSON] = ["limits": try encodedLimits(limits), "generation": .unsigned(generation)]
        return try decode(SharedLimitSnapshot.self, await request(limitsPath(scope), method: "PUT", body: body))
    }
}

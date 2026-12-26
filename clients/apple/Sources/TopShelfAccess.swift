#if os(tvOS)
import CryptoKit
import Foundation
import Security

/// What the Top Shelf extension needs to read Home for the signed-in viewer.
/// The extension is a separate process that cannot see the app's preferences
/// or keychain, so the app keeps this one record in their shared app group.
struct TopShelfAccess: Codable, Equatable {
    static let group = "group.tv.plurx.app"

    let origin: String
    let token: String
    /// Names the server and viewer without revealing either. Links and cached
    /// rows carry it, so neither can outlive a change of account.
    let account: String
    /// The remembered identity of a server with a private certificate. Nil
    /// means the system's ordinary certificate check applies.
    let certificate: String?

    init(origin: String, token: String, instanceId: String?, userId: Int?, certificate: String?) {
        self.origin = origin
        self.token = token
        self.certificate = certificate
        let server = instanceId.flatMap { $0.isEmpty ? nil : $0.lowercased() } ?? origin
        let digest = SHA256.hash(data: Data("\(server)|\(userId ?? 0)".utf8))
        account = digest.prefix(8).map { String(format: "%02x", $0) }.joined()
    }

    static func read(from vault: any TokenStoring = sharedVault) -> TopShelfAccess? {
        guard let saved = vault.read() else { return nil }
        return try? JSONDecoder().decode(TopShelfAccess.self, from: Data(saved.utf8))
    }

    func write(to vault: any TokenStoring = sharedVault) {
        guard let data = try? JSONEncoder().encode(self) else { return }
        vault.write(String(decoding: data, as: UTF8.self))
    }

    static var sharedVault: TokenVault {
        TokenVault(service: "tv.plurx.app.top-shelf", account: "access", accessGroup: group)
    }

    /// The only shared folder tvOS lets both processes write, and the only
    /// place outside a bundle from which the home screen shows pictures.
    static var cacheFolder: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)?
            .appendingPathComponent("Library/Caches/TopShelf", isDirectory: true)
    }
}

/// The address a Top Shelf title opens.
struct TopShelfLink: Equatable {
    static let scheme = "noirrcinema"
    let itemId: Int
    let plays: Bool
    let account: String

    init(itemId: Int, plays: Bool, account: String) {
        self.itemId = itemId
        self.plays = plays
        self.account = account
    }

    init?(_ url: URL) {
        guard url.scheme?.lowercased() == Self.scheme, url.host == "title",
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let id = Int(parts.path.dropFirst()), id > 0,
              let account = parts.queryItems?.first(where: { $0.name == "account" })?.value,
              !account.isEmpty else { return nil }
        itemId = id
        plays = parts.queryItems?.contains { $0.name == "play" && $0.value == "1" } == true
        self.account = account
    }

    var url: URL {
        var parts = URLComponents()
        parts.scheme = Self.scheme
        parts.host = "title"
        parts.path = "/\(itemId)"
        parts.queryItems = [URLQueryItem(name: "account", value: account)]
            + (plays ? [URLQueryItem(name: "play", value: "1")] : [])
        return parts.url!
    }
}
#endif

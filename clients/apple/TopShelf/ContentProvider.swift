import Foundation
import Security
import TVServices

/// Fills the area above the apps while Cinema is highlighted in the top row.
final class ContentProvider: TVTopShelfContentProvider {
    /// Nil shows the still banner from the app's own artwork.
    override func loadTopShelfContent() async -> (any TVTopShelfContent)? {
        guard let folder = TopShelfAccess.cacheFolder else { return nil }
        // The home screen waits on this answer, so a sleeping server or one
        // slow picture must not hold the rows back for long.
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForResource = 6
        let session = URLSession(configuration: configuration, delegate: PinnedServer(), delegateQueue: nil)
        defer { session.finishTasksAndInvalidate() }
        let loader = TopShelfLoader(folder: folder, access: { TopShelfAccess.read() }) { request in
            let (data, response) = try await session.data(for: request)
            return (data, (response as? HTTPURLResponse)?.statusCode ?? 0)
        }
        guard let shelf = await loader.load() else { return nil }
        return TVTopShelfSectionedContent(sections: shelf.rows.map { row in
            let section = TVTopShelfItemCollection(items: row.titles.map { item($0, shelf: shelf) })
            section.title = row.name
            return section
        })
    }

    private func item(_ title: TopShelfRow.Title, shelf: TopShelfLoader.Shelf) -> TVTopShelfSectionedItem {
        let item = TVTopShelfSectionedItem(identifier: "\(shelf.account)/\(title.id)")
        item.title = title.name
        item.imageShape = .hdtv
        item.playbackProgress = title.progress
        if let picture = shelf.pictures[title.artwork] {
            item.setImageURL(picture, for: .screenScale1x)
            item.setImageURL(picture, for: .screenScale2x)
        }
        item.displayAction = TVTopShelfAction(url: TopShelfLink(itemId: title.id, plays: false, account: shelf.account).url)
        if title.plays {
            item.playAction = TVTopShelfAction(url: TopShelfLink(itemId: title.id, plays: true, account: shelf.account).url)
        }
        return item
    }
}

/// Accepts the private certificate the viewer already trusted in the app, on
/// the app's own terms, and otherwise leaves the decision to the system. It
/// never enrolls one.
private final class PinnedServer: NSObject, URLSessionTaskDelegate {
    private let access = TopShelfAccess.read()

    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge) async -> (URLSession.AuthChallengeDisposition, URLCredential?) {
        let space = challenge.protectionSpace
        guard space.authenticationMethod == NSURLAuthenticationMethodServerTrust, let pin = access?.certificate else {
            return (.performDefaultHandling, nil)
        }
        let certificates = space.serverTrust.map(PrivateServerCertificate.chain) ?? []
        guard certificates.first.map(PrivateServerCertificate.fingerprint) == pin,
              let trust = PrivateServerCertificate.trust(certificates, at: Date()) else {
            return (.cancelAuthenticationChallenge, nil)
        }
        return (.useCredential, URLCredential(trust: trust))
    }

    /// A redirect could carry the bearer to another host.
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest) async -> URLRequest? { nil }
}

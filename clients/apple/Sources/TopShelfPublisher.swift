#if os(tvOS)
import Foundation
import TVServices

/// The app's side of the Top Shelf: hand the extension the current sign-in,
/// take it away again, and say when Home has changed.
struct TopShelfPublisher {
    var vault: any TokenStoring = TopShelfAccess.sharedVault
    var folder: URL? = TopShelfAccess.cacheFolder
    var changed: () -> Void = { TVTopShelfContentProvider.topShelfContentDidChange() }

    func signedIn(_ access: TopShelfAccess) {
        if TopShelfAccess.read(from: vault) != access { access.write(to: vault) }
        changed()
    }

    func signedOut() {
        vault.clear()
        if let folder { try? FileManager.default.removeItem(at: folder) }
        changed()
    }
}
#endif

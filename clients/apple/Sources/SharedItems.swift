import Foundation
import SwiftUI

// A title from another server, as the same `Item` every card, row and band
// already draws. The registry gives it a number for this sign-in and holds the
// artwork behind it.
//
// Local ids are positive and a shared title's are negative, so the two never
// meet in a list, a focus key or a cache. A negative id names a title on this
// device only: `PlurxAPI` refuses to put one in a request, and a caller that
// can act on a shared title uses `Item.shared`.

/// Where a shared title lives. Set on every `Item` that `SharedItems` makes and
/// on no other; never read from or written to JSON.
struct SharedItemLink: Hashable {
    let reference: SharedPlaybackReference
    let library: SharedLibraryRow
    /// The other server's name, as the viewer reads it.
    var serverName: String { SharedLibraryCopy.sourceName(library.sourceName) }
}

extension Item {
    var isShared: Bool { shared != nil }

    /// The page this title opens. A shared one carries its whole reference, so
    /// a restored page does not depend on `SharedItems` still knowing its id.
    var route: Route {
        guard let shared else { return .item(id) }
        return .sharedItem(shared.reference, shared.library)
    }
}

extension Route {
    /// `.item` with a shared title's id, as the page that can show it. An id
    /// this sign-in does not know stays `.item`; `TitleDestination` says so.
    var resolved: Route {
        guard case .item(let id) = self, id < 0, let link = SharedItems.shared.link(id) else { return self }
        return .sharedItem(link.reference, link.library)
    }
}

/// The shared titles seen since this sign-in. One reference keeps one id until
/// the account or server changes; then everything is forgotten, and an id is
/// never given out twice, so an old one cannot name another account's title.
final class SharedItems: @unchecked Sendable {
    static let shared = SharedItems()

    /// Far from the small negative numbers rows use for their own cards
    /// (`EncoreTVHomeRow.seeAll`).
    static let firstID = -1_000_000
    static let artworkScheme = "plurx-shared-art:"

    private struct Entry {
        let link: SharedItemLink
        var item: Item
        var subject: SharedArtworkSubject
        /// Part of the artwork paths, so new pictures redraw a card.
        var artwork = 0
    }

    private let lock = NSLock()
    private var generation: UInt64 = 0
    private var nextID = SharedItems.firstID
    private var ids: [SharedPlaybackReference: Int] = [:]
    private var entries: [Int: Entry] = [:]

    private init() {
        let registration = Session.shared.observeAuthorizationChanges { [weak self] generation in
            self?.locked(generation) { }
        }
        locked(registration.generation) { }
    }

    /// The title as an `Item`, or nil when the reply belongs to an earlier
    /// sign-in or another library. `watch` is the fuller record that Continue
    /// Watching and the title page send beside the item.
    func item(_ title: SharedLibraryItem, in library: SharedLibraryRow, watch: SharedLibraryWatch? = nil) -> Item? {
        guard library.identity.contains(title.reference), let subject = title.artworkSubject,
              (try? subject.requireCurrent()) != nil else { return nil }
        return locked { () -> Item? in
            // Signed out since the check above.
            guard subject.generation == generation else { return nil }
            let id = ids[title.reference] ?? nextID
            var artwork = 0
            if let known = entries[id] {
                let same = known.subject.poster == subject.poster && known.subject.backdrop == subject.backdrop
                artwork = same ? known.artwork : known.artwork + 1
            } else {
                nextID -= 1
                ids[title.reference] = id
            }
            func path(_ kind: String, _ present: String?) -> String? {
                present.map { _ in "\(Self.artworkScheme)\(kind):\(id):\(artwork)" }
            }
            let link = SharedItemLink(reference: title.reference, library: library)
            let item = Item(
                id: id, kind: title.kind == "series" ? "show" : title.kind, title: title.title, sortTitle: title.sortTitle,
                year: title.year, overview: title.overview,
                poster: path("poster", subject.poster), backdrop: path("backdrop", subject.backdrop),
                seasonNumber: title.seasonNumber, episodeNumber: title.episodeNumber,
                // An empty name is no name: cards fall back to the title.
                showTitle: title.showTitle.flatMap { $0.isEmpty ? nil : $0 },
                runtimeMs: title.presentation?.runtimeMs.map { Int(clamping: $0) }, airDate: title.presentation?.airDate,
                // Sent in lists only; a title page's own answer leaves it out.
                resolution: title.resolution ?? entries[id]?.item.resolution,
                watch: watch.map(Watch.init) ?? title.watch.map(Watch.init),
                shared: link
            )
            // A season's list does not name the series: the card keeps what it knew.
            var card = item
            card.showTitle = item.showTitle ?? entries[id]?.item.showTitle
            entries[id] = Entry(link: link, item: card, subject: subject, artwork: artwork)
            return item
        }
    }

    /// Where the title with this id lives; nil for a local id and for one from
    /// an earlier sign-in.
    func link(_ id: Int) -> SharedItemLink? { locked { entries[id]?.link } }

    /// The newest card made for a title: what its page can draw before, or
    /// without, an answer from the other server. Nil when the page was opened
    /// cold, or restored after the sign-in changed.
    func card(for reference: SharedPlaybackReference) -> Item? {
        locked { ids[reference].flatMap { entries[$0]?.item } }
    }

    /// The library a title belongs to, where any title of it has been seen.
    func library(containing reference: SharedPlaybackReference) -> SharedLibraryRow? {
        locked { entries.values.first { $0.link.library.identity.contains(reference) }?.link.library }
    }

    /// `item` with what a watch write on this server answered.
    func setting(_ watch: SharedLibraryWatch, on item: Item) -> Item {
        var item = item
        item.watch = Watch(watch)
        locked {
            guard entries[item.id]?.link.reference == item.shared?.reference else { return }
            entries[item.id]?.item.watch = item.watch
        }
        return item
    }

    /// The picture behind a shared title's `poster` or `backdrop`. `AuthImage`
    /// is the only caller: every artwork view takes a path and ends there.
    func artwork(_ path: String) -> (subject: SharedArtworkSubject, backdrop: Bool)? {
        guard Self.isArtwork(path) else { return nil }
        let parts = path.dropFirst(Self.artworkScheme.count).split(separator: ":")
        guard parts.count == 3, let id = Int(parts[1]) else { return nil }
        return locked { entries[id].map { ($0.subject, parts[0] == "backdrop") } }
    }

    static func isArtwork(_ path: String?) -> Bool { path?.hasPrefix(artworkScheme) == true }

    /// Everything read or written here belongs to the current sign-in: a newer
    /// one empties the registry first, whether or not its notice has arrived.
    private func locked<T>(_ observed: UInt64? = nil, _ body: () -> T) -> T {
        let current = observed ?? Session.shared.playbackAuthorization.generation
        lock.lock()
        defer { lock.unlock() }
        if current > generation {
            generation = current
            ids = [:]
            entries = [:]
        }
        return body()
    }
}

private extension Watch {
    init(_ watch: SharedLibraryWatch) {
        self.init(updatedAt: Int(clamping: watch.updatedAtMs / 1000), positionMs: Int(clamping: watch.positionMs),
                  durationMs: watch.durationMs.map { Int(clamping: $0) }, watched: watch.watched)
    }
    init(_ watch: SharedLibraryItemWatch) {
        self.init(positionMs: Int(clamping: watch.positionMs), durationMs: watch.durationMs.map { Int(clamping: $0) },
                  watched: watch.watched)
    }
}

extension SharedLibraryDetail {
    /// The title's files as the type Encore's pills and track lists read, in
    /// `files` order. The ids are positions, `-1` first, and name nothing on
    /// any server: a start takes `files[n].fileId`. No track is marked default
    /// and object audio is unknown, because the other server sends neither.
    var mediaFiles: [MediaFile] {
        files.enumerated().map { index, file in
            MediaFile(
                id: -1 - index, size: Int(file.size), durationMs: file.durationMs, container: file.container,
                videoCodec: file.videoCodec, videoProfile: file.videoProfile, width: file.width, height: file.height,
                bitDepth: file.bitDepth, hdr: file.hdr, hdrFormat: file.hdrFormat,
                dvProfile: file.dolbyVision?.profile, dvLevel: file.dolbyVision?.level,
                dvBlCompatId: file.dolbyVision?.blCompatId, dvElPresent: file.dolbyVision?.elPresent,
                bitrate: file.bitrate,
                audioStreams: file.audioStreams?.map { track in
                    var track = track
                    track.default = false
                    track.objectAudio = nil
                    return track
                },
                subtitleStreams: file.subtitleStreams?.map { track in
                    var track = track
                    track.default = false
                    return track
                },
                chapters: file.chapters
            )
        }
    }
}

/// A title's page, for a pushed `.item`. Cards push `Item.route`, so a shared
/// id reaches this only from a page restored after the sign-in changed.
struct TitleDestination: View {
    let id: Int
    var body: some View {
        if id < 0 {
            ContentUnavailableView("This title is no longer open", systemImage: "person.2",
                                   description: Text("Find it again in Libraries."))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Palette.bg.ignoresSafeArea())
        } else {
            DetailView(itemId: id)
        }
    }
}

// MARK: - The mark

private struct EncoreSharedMarksKey: EnvironmentKey { static let defaultValue = false }

extension EnvironmentValues {
    /// Set by a page that shows shared titles among local ones (Home, Search).
    /// A shared library's own pages say it once, in their heading.
    var encoreSharedMarks: Bool {
        get { self[EncoreSharedMarksKey.self] }
        set { self[EncoreSharedMarksKey.self] = newValue }
    }
}

/// "From Juniper": whose title this is, on a line of facts or a heading.
struct EncoreFrom: View {
    let serverName: String
    /// Beside a heading's count, where the line is secondary.
    var quiet = false

    var body: some View {
        HStack(spacing: Self.gap) {
            Image(systemName: "person.2").accessibilityHidden(true)
            Text("From \(serverName)")
        }
        .font(Self.font)
        .lineLimit(1)
        .foregroundStyle(quiet ? Palette.muted : Palette.onBg)
        .accessibilityElement(children: .combine)
    }

    #if os(tvOS)
    private static let gap: CGFloat = 8
    private static let font = Font.system(size: MarqueeTVMetrics.secondary, weight: .semibold)
    #else
    private static let gap: CGFloat = 5
    private static let font = Font.footnote.weight(.semibold)
    #endif
}

/// The same mark on a card's artwork, at the bottom leading corner: the top
/// corners hold the watched tick and the resolution.
private struct EncoreSharedMarkModifier: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    @Environment(\.encoreSharedMarks) private var marks
    let link: SharedItemLink?
    #if os(tvOS)
    private let size: CGFloat = 44
    private let inset: CGFloat = 12
    private let symbol: CGFloat = 20
    #else
    private let size: CGFloat = 26
    private let inset: CGFloat = 6
    private let symbol: CGFloat = 11
    #endif

    func body(content: Content) -> some View {
        content.overlay(alignment: .bottomLeading) {
            if encore, marks, let link {
                Image(systemName: "person.2")
                    .font(.system(size: symbol, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: size, height: size)
                    .background(.black.opacity(0.76), in: Circle())
                    // Clear of the progress line along the foot.
                    .padding(.leading, inset).padding(.bottom, inset + 6)
                    .accessibilityLabel("From \(link.serverName)")
            }
        }
    }
}

extension View {
    /// Marks a shared title's artwork on Encore pages that mix it with local
    /// titles; nothing on a local title or under another layout.
    func encoreSharedMark(_ item: Item?) -> some View { modifier(EncoreSharedMarkModifier(link: item?.shared)) }
}

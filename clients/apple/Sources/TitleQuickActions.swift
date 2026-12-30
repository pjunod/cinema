import SwiftUI

/// One entry in the menu a title card opens on a long press (hold Select on
/// the Siri Remote, touch and hold on iPhone and iPad).
enum TitleQuickAction: Hashable {
    case play(resumes: Bool)
    case details
    /// `true` marks the title watched, `false` marks it unwatched.
    case watched(Bool)
    /// `true` adds the title to the watchlist, `false` removes it.
    case watchlist(Bool)

    var label: String {
        switch self {
        case .play(let resumes): return resumes ? "Resume" : "Play"
        case .details: return "Details"
        case .watched(let on): return on ? "Mark as watched" : "Mark as unwatched"
        case .watchlist(let on): return on ? "Add to Watchlist" : "Remove from Watchlist"
        }
    }

    var symbol: String {
        switch self {
        case .play: return "play.fill"
        case .details: return "info.circle"
        case .watched(let on): return on ? "checkmark.circle" : "arrow.uturn.backward.circle"
        case .watchlist(let on): return on ? "bookmark" : "bookmark.slash"
        }
    }

    var key: String {
        switch self {
        case .play: return "play"
        case .details: return "details"
        case .watched: return "watched"
        case .watchlist: return "watchlist"
        }
    }

    /// The same rules the title's own page follows. A card whose press already
    /// plays (an episode in its season) does not repeat Play in the menu.
    /// Another server's title keeps its place here but takes no list, and only
    /// a movie or an episode of it can be played or marked from a card.
    static func actions(for item: Item, onWatchlist: Bool, pressPlays: Bool = false) -> [TitleQuickAction] {
        var actions: [TitleQuickAction] = []
        let isSeries = item.kind == "show" || item.kind == "season"
        if item.isShared, !item.isMovieOrEpisode { return [.details] }
        if !pressPlays, !item.isOffloaded, item.isPlayable || isSeries {
            actions.append(.play(resumes: !isSeries && item.resumeMs > 0))
        }
        actions.append(.details)
        if !item.isBook { actions.append(.watched(!item.isFullyWatched)) }
        // The server leaves a finished show off the list however late it is
        // added, so there is nothing to offer. A movie can be listed again.
        guard !item.isShared else { return actions }
        let neverStays = item.kind == "show" && item.isFullyWatched && !onWatchlist
        if item.kind == "movie" || item.kind == "show", !neverStays { actions.append(.watchlist(!onWatchlist)) }
        return actions
    }
}

extension Item {
    /// Where Resume starts, or 0 when Play starts from the beginning.
    var resumeMs: Int {
        AppModel.resumableStartMs(positionMs: watch?.positionMs ?? 0, durationMs: watch?.durationMs ?? runtimeMs)
    }

    /// A show or season is watched when every episode under it is.
    var isFullyWatched: Bool {
        if let rollup, rollup.leaves > 0 { return rollup.watched >= rollup.leaves }
        return watch?.watched == true
    }
}

extension Array where Element == Item {
    /// Take the reader's state from a fresh copy of one title, leaving the
    /// order and everything else a list knows about it alone.
    func applyingReaderState(of changed: Item) -> [Item] {
        guard contains(where: { $0.id == changed.id }) else { return self }
        return map { item in
            guard item.id == changed.id else { return item }
            var item = item
            item.watch = changed.watch
            item.rollup = changed.rollup
            return item
        }
    }
}

private struct TitleQuickActionsModifier: ViewModifier {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let item: Item
    let pressPlays: Bool

    func body(content: Content) -> some View {
        content.contextMenu {
            ForEach(TitleQuickAction.actions(
                for: item, onWatchlist: model.watchlistIDs.contains(item.id), pressPlays: pressPlays
            ), id: \.self) { action in
                Button { perform(action) } label: { Label(action.label, systemImage: action.symbol) }
                    .accessibilityIdentifier("title-\(action.key):\(item.id)")
            }
        }
    }

    private func perform(_ action: TitleQuickAction) {
        switch action {
        case .play: navigation.requestPlayback(item)
        case .details: navigation.navigate(to: item.route)
        case .watched(let on): Task { await model.markWatched(item, watched: on) }
        case .watchlist(let on): Task { await model.setOnWatchlist(item, listed: on) }
        }
    }
}

private struct TitleChangeModifier: ViewModifier {
    @EnvironmentObject private var model: AppModel
    let apply: (Item) -> Void

    func body(content: Content) -> some View { content.onReceive(model.titleChanges, perform: apply) }
}

extension View {
    /// Runs when a title's watched state changes anywhere in the app, for a
    /// screen that holds its own copy of the titles it shows.
    func onTitleChange(_ apply: @escaping (Item) -> Void) -> some View {
        modifier(TitleChangeModifier(apply: apply))
    }

    /// The long-press menu every title card shares.
    func titleQuickActions(_ item: Item, pressPlays: Bool = false) -> some View {
        modifier(TitleQuickActionsModifier(item: item, pressPlays: pressPlays))
    }
}

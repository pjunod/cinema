import SwiftUI

// A title from another server on Encore's title page.
//
// `SharedLibraryDetailView` still reads the title, prepares and starts it and
// owns the player. The page may preview a decision. Only an explicit
// viewer action asks the owner to start playback.

/// What the page asks to be started.
struct SharedTitleStart {
    let reference: SharedPlaybackReference
    /// Nil for an episode started from its show or season: the first file it
    /// has when it starts.
    var file: SharedLibraryFile?
    var fromStart = false
    var selection = PrePlaySelection.none
    var quality: PlaybackQuality?

    /// The choice as the decision takes it. Off is what plays when nothing is
    /// chosen, so choosing it alone changes no request; beside a chosen
    /// soundtrack it is said, as the player says it when it reopens.
    var request: PrePlaySelection {
        let subtitle = selection.subtitleIndex.flatMap { $0 == PrePlaySelection.subtitleOff ? nil : $0 }
        guard selection.audioIndex != nil || subtitle != nil else { return .none }
        return PrePlaySelection(audioIndex: selection.audioIndex, subtitleIndex: subtitle ?? PrePlaySelection.subtitleOff)
    }
}

/// Why a title cannot be shown or played, and what to do about it.
struct EncoreTitleProblem: Equatable {
    let symbol: String
    let title: String
    var detail: String?
    /// The title has left the library: nothing to try again.
    var gone = false

    static let offline = "wifi.slash"

    init(symbol: String, title: String, detail: String? = nil) {
        self.symbol = symbol
        self.title = title
        self.detail = detail
    }

    /// The title could not be read.
    init(_ error: Error, server: String) {
        let kept = "Your place in every title is kept here."
        if let error = error as? URLError, error.code != .timedOut {
            self.init(symbol: Self.offline, title: "Can't reach your server", detail: "Check the connection and try again.")
            return
        }
        switch (error as? APIError)?.httpStatus {
        case 404:
            self.init(symbol: "exclamationmark.triangle", title: "This title is no longer shared by \(server)")
            gone = true
        case 429: self.init(symbol: Self.offline, title: "\(server) is busy right now", detail: kept)
        case let status? where status < 500: self.init(symbol: "exclamationmark.triangle", title: "Couldn't load this title from \(server)")
        case nil where !(error is URLError): self.init(symbol: "exclamationmark.triangle", title: "Couldn't load this title from \(server)")
        default: self.init(symbol: Self.offline, title: "Can't reach \(server)", detail: kept)
        }
    }

    /// The title was read, and its server will not start it now.
    static func cannotStart(server: String, watch: SharedLibraryWatch?) -> Self {
        var detail = "It may be offline or busy."
        if let watch, !watch.watched, watch.positionMs > 3000 { detail += " Your place, \(place(watch.positionMs)) in, is kept here." }
        return Self(symbol: offline, title: "\(server) can't play this right now", detail: detail)
    }

    private static func place(_ milliseconds: Int64) -> String {
        let minutes = Int(max(1, milliseconds / 60_000))
        func count(_ value: Int, _ unit: String) -> String { "\(value) \(unit)\(value == 1 ? "" : "s")" }
        guard minutes >= 60 else { return count(minutes, "minute") }
        return minutes % 60 == 0 ? count(minutes / 60, "hour") : count(minutes / 60, "hour") + " " + count(minutes % 60, "minute")
    }
}

/// The problem where the page's progress would be.
struct EncoreProblemLine: View {
    let problem: EncoreTitleProblem
    #if os(tvOS)
    private let gap: CGFloat = 16
    private let title = Font.system(size: MarqueeTVMetrics.body, weight: .semibold)
    private let detail = Font.system(size: 25)
    #else
    private let gap: CGFloat = 10
    private let title = Font.headline
    private let detail = Font.subheadline
    #endif

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: gap) {
                Image(systemName: problem.symbol).accessibilityHidden(true)
                Text(problem.title)
            }
            .font(title).foregroundStyle(Palette.onBg)
            if let text = problem.detail { Text(text).font(detail).foregroundStyle(Palette.muted) }
        }
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("shared-playback-unavailable")
    }
}

/// What the page says about a shared title's files. The other server names no
/// default track, no object audio and no Dolby Vision layer, so neither does
/// this.
enum SharedTitleFacts {
    /// Resolution and dynamic range. A shared title has no sound pill.
    static func pills(_ item: Item, file: MediaFile?) -> [String] {
        DetailView.itemMetadataBadges(item, file: file, durationMs: nil, includeSeries: false).filter {
            $0.kind == .resolution || ($0.kind == .dynamicRange && $0.accessibilityLabel != "SDR")
        }.map { EncoreTitleFacts.compact($0.accessibilityLabel, file: file) }
    }

    /// `4K HDR10+`
    static func version(_ item: Item, file: MediaFile) -> String {
        let pills = EncoreTitleFacts.versionPills(item, file: file, shared: true)
        return pills.isEmpty ? "Original" : pills.joined(separator: " ")
    }

    /// The one track's name, the chosen one's, or how many there are. Nil when
    /// the other server listed none.
    static func audio(_ file: MediaFile, chosen: Int?) -> String? {
        guard let tracks = file.audioStreams, !tracks.isEmpty else { return nil }
        guard let index = chosen ?? (tracks.count == 1 ? tracks[0].index : nil) else { return "\(tracks.count) audio tracks" }
        return TrackFacts.audioButtonValue(file, chosen: index)
    }

    /// Off until one is chosen: a shared start with none plays without.
    static func subtitles(_ file: MediaFile, chosen: Int?) -> String {
        TrackFacts.subtitleButtonValue(file, chosen: chosen ?? PrePlaySelection.subtitleOff)
    }

    static func parts(_ item: Item, file: MediaFile, chosen: PrePlaySelection) -> [MarqueeSelectionPart] {
        [audio(file, chosen: chosen.audioIndex).map { MarqueeSelectionPart(label: "Audio", value: $0) },
         MarqueeSelectionPart(label: "Subtitles", value: subtitles(file, chosen: chosen.subtitleIndex)),
         MarqueeSelectionPart(label: "Version", value: version(item, file: file))].compactMap { $0 }
    }

    #if os(iOS)
    /// `English 5.1 · Subtitles off · 4K`; the version in full where two would
    /// read the same.
    static func line(_ item: Item, file: MediaFile, files: [MediaFile], chosen: PrePlaySelection) -> String {
        let own = resolutionLabel(width: file.width, height: file.height)
        let alone = files.filter { resolutionLabel(width: $0.width, height: $0.height) == own }.count == 1
        return EncoreSelectionText.line(audio: audio(file, chosen: chosen.audioIndex), subtitles: subtitles(file, chosen: chosen.subtitleIndex),
                                        version: alone ? own ?? version(item, file: file) : version(item, file: file))
    }
    #endif

    static func tabs(_ file: MediaFile, files: [MediaFile]) -> [EncorePanelTabs.Tab] {
        var tabs: [EncorePanelTabs.Tab] = []
        if TrackFacts.audioRows(file).count > 1 { tabs.append(.init(id: "audio", label: "Audio")) }
        if !TrackFacts.subtitleRows(file).isEmpty { tabs.append(.init(id: "subtitles", label: "Subtitles")) }
        if files.count > 1 { tabs.append(.init(id: "version", label: "Version")) }
        return tabs
    }
}

/// The show around a season or an episode, and what is in it. Every read is of
/// the other server's catalogue.
@MainActor
final class SharedSeries: ObservableObject {
    @Published private(set) var show: Item?
    @Published private(set) var genres: [String] = []
    @Published private(set) var seasons: [Item] = []
    /// A season's episodes by its id; a show with no seasons keeps its own here.
    @Published private(set) var episodes: [Int: [Item]] = [:]
    /// The season the page is about, or the episode belongs to.
    @Published private(set) var own: Item?
    @Published private(set) var failed: Set<Int> = []
    /// A show or season knows what plays next, or that nothing does.
    @Published private(set) var resolved = false

    private static let readsAtOnce = 3

    /// What Play starts on a show or season: by the local rule, over the
    /// season for a season and all of them for a show.
    func next(for title: Item) -> Item? {
        guard resolved else { return nil }
        let candidates = title.kind == "season" ? episodes[title.id] ?? []
            : (episodes[title.id] ?? []) + seasons.flatMap { episodes[$0.id] ?? [] }
        return AppModel.orderedEpisodeCandidates(candidates).first
    }

    func apply(_ changed: Item) { episodes = episodes.mapValues { $0.applyingReaderState(of: changed) } }

    func load(_ title: Item, parent: SharedPlaybackReference?, genres own: [String], using client: SharedLibraryClient) async {
        guard let library = title.shared?.library, ["show", "season", "episode"].contains(title.kind) else { return }
        func card(_ item: SharedLibraryItem) -> Item? { SharedItems.shared.item(item, in: library) }
        var series: SharedPlaybackReference?
        switch title.kind {
        case "show":
            show = title
            genres = own
            series = title.shared?.reference
        case "season":
            self.own = title
            await read(title, using: client)
            resolved = true
            series = parent
        default:
            guard let parent, let answer = try? await client.detail(parent), let season = card(answer.item) else { return }
            guard !Task.isCancelled else { return }
            self.own = season
            await read(season, using: client)
            series = answer.item.parent
        }
        guard let series, !Task.isCancelled else { return }
        if title.kind != "show" {
            guard let answer = try? await client.detail(series), !Task.isCancelled else { return }
            show = card(answer.item)
            genres = answer.item.genres
        }
        guard let listed = try? await client.children(of: series, kind: "season", in: library.identity), !Task.isCancelled else {
            if title.kind == "show", !Task.isCancelled { failed.insert(title.id); resolved = true }
            return
        }
        seasons = listed.compactMap(card)
        guard title.kind == "show" else { return }
        if seasons.isEmpty { await read(title, using: client) }
        // Its Resume needs every season's episodes: a list row says where the
        // viewer is, and a season does not.
        await withTaskGroup(of: Void.self) { group in
            for (index, season) in seasons.enumerated() {
                if index >= Self.readsAtOnce { await group.next() }
                group.addTask { await self.read(season, using: client) }
            }
        }
        if !Task.isCancelled { resolved = true }
    }

    /// One season's episodes; a list already shown stays if this fails.
    func read(_ season: Item, using client: SharedLibraryClient) async {
        guard let link = season.shared else { return }
        do {
            let rows = try await client.children(of: link.reference, kind: "episode", in: link.library.identity)
            guard !Task.isCancelled else { return }
            failed.remove(season.id)
            episodes[season.id] = rows.compactMap { SharedItems.shared.item($0, in: link.library) }
        } catch {
            if !Task.isCancelled, episodes[season.id] == nil { failed.insert(season.id) }
        }
    }

    func retrying(_ id: Int) { failed.remove(id) }
}

struct EncoreSharedTitle: View {
    /// The owner's newest answer about the title, as this page draws it.
    struct Answer {
        var title: Item?
        var related: [Item] = []
        var problem: EncoreTitleProblem?
        /// Changes with every answer.
        var revision = UUID()

        mutating func read(_ detail: SharedLibraryDetail, in library: SharedLibraryRow) {
            title = SharedItems.shared.item(detail.item, in: library, watch: detail.watch)
            problem = nil
            revision = UUID()
        }

        /// Whether the page stands as it is after a failed read. A quiet one
        /// says nothing: what is shown is still true, unless the title is gone.
        mutating func keeps(_ error: Error, quiet: Bool, library: SharedLibraryRow) -> Bool {
            let problem = EncoreTitleProblem(error, server: SharedLibraryCopy.sourceName(library.sourceName))
            if quiet, title != nil, !problem.gone { return true }
            self.problem = problem
            return false
        }
    }

    let reference: SharedPlaybackReference
    let library: SharedLibraryRow
    let scope: String
    let detail: SharedLibraryDetail?
    let answer: Answer
    let startError: String?
    let busy: Bool
    let admission: (SharedTitleStart) -> RemoteNavigationCoordinator.Outcome?
    /// A companion remote's Select: ready to play, once the viewer confirms.
    let prepare: (SharedTitleStart) -> Void
    let play: (SharedTitleStart) -> Void
    let reload: (_ quiet: Bool) -> Void

    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @StateObject private var series = SharedSeries()
    @State private var pickedFile: String?
    @State private var offerOriginal = false
    /// For `pickedFile`, and forgotten when another version is picked.
    @State private var selection = PrePlaySelection.none
    @State private var pickedSeason: Int?
    @State private var marking = false

    @State private var panel: Panel?
    @State private var tab: String?
    @State private var pending: Pending?
    @State private var about = false
    @State private var facts = false
    private enum Panel: String { case more, tracks, season }
    private enum Pending { case about, facts, open(Route) }

    #if os(tvOS)
    private enum Focus: Hashable { case primary }
    @FocusState private var focused: Focus?
    @State private var claimed = false
    @State private var linksTakeFocus = false
    #else
    @Environment(\.shelfStyle) private var shelfStyle
    #endif
    @Environment(\.dismiss) private var dismiss

    // MARK: What is shown

    /// The title as read, else as its card had it. A card is only stood in for
    /// a read that failed.
    private var title: Item? {
        guard answer.problem?.gone != true else { return nil }
        guard var title = answer.title ?? (answer.problem == nil ? nil : SharedItems.shared.card(for: reference)) else { return nil }
        return Self.named(title, by: series.show)
    }
    /// An episode headed by its series: the one the page has read, else the
    /// name its own server sent with it.
    static func named(_ title: Item, by show: Item?) -> Item {
        guard title.kind == "episode" else { return title }
        var title = title
        title.showTitle = show?.title ?? title.showTitle
        return title
    }
    private var server: String { SharedLibraryCopy.sourceName(library.sourceName) }
    private func isSeries(_ title: Item) -> Bool { title.kind == "show" || title.kind == "season" }

    /// The files this server can start now, or all of them for their facts
    /// when it can start none.
    private var files: [(source: SharedLibraryFile, media: MediaFile)] {
        guard let detail else { return [] }
        let all = Array(zip(detail.files, detail.mediaFiles))
        let ready = all.filter { $0.0.fileBase != nil }
        return (ready.isEmpty ? all : ready).map { (source: $0.0, media: $0.1) }
    }
    private var file: (source: SharedLibraryFile, media: MediaFile)? { files.first { $0.source.fileId == pickedFile } ?? files.first }

    private var problem: EncoreTitleProblem? {
        if let problem = answer.problem { return problem }
        guard let title, title.isMovieOrEpisode, let detail else { return nil }
        guard detail.deliveryStatus == "available", file?.source.fileBase != nil else { return .cannotStart(server: server, watch: detail.watch) }
        return nil
    }

    private var canResume: Bool { SharedLibraryCopy.canResume(detail?.watch, fileDurationMs: file?.source.durationMs) }
    private func duration(_ title: Item) -> Int? { file?.media.durationMs ?? title.runtimeMs }

    private func start(_ title: Item, fromStart: Bool = false) -> SharedTitleStart? {
        guard problem == nil else { return nil }
        if isSeries(title) {
            return series.next(for: title)?.shared.map { SharedTitleStart(reference: $0.reference, fromStart: fromStart) }
        }
        return file.map { SharedTitleStart(reference: reference, file: $0.source, fromStart: fromStart, selection: selection) }
    }
    private func resumes(_ title: Item) -> Bool { isSeries(title) ? (series.next(for: title)?.resumeMs ?? 0) > 0 : canResume }

    private func metadata(_ title: Item, genre: Bool) -> String {
        let own = detail?.item.genres.first ?? series.genres.first
        var parts: [String] = []
        if title.kind == "season" { parts.append(title.title) }
        parts.append(EncoreTitleFacts.episodeLine(title) ?? "")
        parts.append(EncoreTitleFacts.metadata(title, genre: genre ? own : nil, durationMs: isSeries(title) ? nil : duration(title)))
        if title.kind == "show", !series.seasons.isEmpty { parts.append("\(series.seasons.count) \(series.seasons.count == 1 ? "season" : "seasons")") }
        if title.kind == "season", let count = series.episodes[title.id]?.count, count > 0 { parts.append("\(count) \(count == 1 ? "episode" : "episodes")") }
        return parts.filter { !$0.isEmpty }.joined(separator: " · ")
    }
    private func heading(_ title: Item) -> String { title.kind == "season" ? series.show?.title ?? title.title : EncoreTitleFacts.heading(title) }
    private func pills(_ title: Item) -> [String] { isSeries(title) ? [] : SharedTitleFacts.pills(title, file: file?.media) }
    private func hasChoices(_ title: Item) -> Bool {
        problem == nil && title.isMovieOrEpisode && file.map { !SharedTitleFacts.tabs($0.media, files: files.map(\.media)).isEmpty } == true
    }

    // MARK: Page

    var body: some View {
        page
            .background(Palette.bg.ignoresSafeArea())
            .remoteChoicePresentation(isPresented: Binding(get: { panel != nil }, set: { if !$0 { panel = nil } }),
                                      scope: scope + ":choices", onDismiss: openPending) {
                if let panel { RemoteChoicePanel(scope: scope + ":choices", title: panelTitle(panel), choices: choices(panel), tabs: tabs(panel)) }
            }
            .remoteChoicePresentation(isPresented: $about, scope: scope + ":about") {
                TVReadableInformation(scope: scope + ":about", title: title?.title ?? "About", text: title?.overview ?? "")
            }
            #if os(tvOS)
            .remoteChoicePresentation(isPresented: $facts, scope: scope + ":facts") {
                EncoreTVFactsPanel(scope: scope + ":facts", rows: file.map { TrackFacts.mediaFactRows($0.media) } ?? []) { EmptyView() }
            }
            .task(id: primary) { await placeFocus() }
            #else
            .sheet(isPresented: $facts) { factsSheet }
            .toolbar(.hidden, for: .navigationBar)
            .swipeBack(true)
            #endif
            .onAppear { updateOrder() }
            .onChange(of: keys) { _, _ in updateOrder() }
            .onChange(of: file?.source.id) { _, _ in
                // Its tracks are another file's now.
                selection = .none
                navigation.contextChanged()
            }
            .onChange(of: selection) { _, _ in navigation.contextChanged() }
            .onTitleChange { changed in
                series.apply(changed)
                if changed.id == answer.title?.id { reload(true) }
            }
            .task(id: answer.revision) {
                guard let title = answer.title, let detail, let client = try? model.sharedLibraryClient() else { return }
                await series.load(title, parent: detail.item.parent, genres: detail.item.genres, using: client)
            }
    }

    // MARK: Actions

    private func mark(_ title: Item) {
        guard !marking, title.isMovieOrEpisode else { return }
        marking = true
        Task {
            // Says so on every open screen, this one included.
            await model.markWatched(title, watched: title.watch?.watched != true)
            marking = false
        }
    }
    /// Whether the page is busy is its owner's to say when this runs: the
    /// companion remote may hold this action from an earlier drawing.
    private func retry() { reload(false) }

    private var primary: String? {
        guard let title else { return nil }
        if answer.problem != nil || problem != nil { return "detail:retry" }
        if isSeries(title) { return series.next(for: title) != nil ? "detail:play" : series.resolved ? "detail:more" : nil }
        return "detail:play"
    }

    private var keys: [String] {
        guard let title else { return answer.problem == nil ? [] : [Self.messageKey] }
        var keys: [String] = []
        if let primary, primary != "detail:more" { keys.append(primary) }
        if offerOriginal { keys.append("shared:original") }
        if start(title) != nil, resumes(title) { keys.append("detail:start-over") }
        if answer.problem == nil, title.isMovieOrEpisode { keys.append("detail:watched") }
        keys.append("detail:more")
        #if os(iOS)
        keys += touchSelection(title)?.remoteKeys ?? []
        if answer.problem == nil, let browser = seasonsOffered(title) {
            if shelfStyle.wide ? browser.count > 1 : browser.count > EncoreSeasonBrowser.chipLimit { keys.append("detail:season") }
            else if browser.count > 1 { keys += browser.map { "detail:season:\($0.id)" } }
        }
        keys += (shownEpisodes(title) ?? []).filter { $0.id != title.id }.map { "detail:children:item:\($0.id)" }
        #else
        if hasChoices(title) { keys.append("detail:selection") }
        if title.kind == "show", !series.seasons.isEmpty { keys += series.seasons.map { "detail:children:item:\($0.id)" } }
        else { keys += (railEpisodes(title) ?? []).map { "detail:children:item:\($0.id)" } }
        #endif
        return keys + answer.related.map { "\(Self.relatedShelf):item:\($0.id)" }
    }
    private static let relatedShelf = "shared:related"
    #if os(tvOS)
    private static let messageKey = "detail:retry"
    #else
    private static let messageKey = "message:action"
    #endif

    private func updateOrder() {
        if !keys.isEmpty { navigation.setOrder(scope: scope, keys: keys, columns: 1) }
    }

    private var relatedRow: some View { MediaRow(title: "More in \(library.name)", remoteShelf: Self.relatedShelf, items: answer.related) }

    // MARK: Panels

    private func open(_ panel: Panel, from opener: String) {
        guard navigation.activeScope == scope, !navigation.hasOwnedModal else { return }
        navigation.openModal(scope: scope + ":choices", opener: opener) { self.panel = nil }
        self.panel = panel
    }
    private func openMore() { open(.more, from: "detail:more") }
    private func openTracks() { openTracks(initial: nil) }

    private func openTracks(initial: String?) {
        tab = initial ?? file.flatMap { SharedTitleFacts.tabs($0.media, files: files.map(\.media)).first?.id }
        if tab != nil { open(.tracks, from: "detail:selection") }
    }

    /// A second panel or page waits until the first has gone.
    private func openPending() {
        guard let pending else { return }
        self.pending = nil
        guard navigation.activeScope == scope, !navigation.hasOwnedModal else { return }
        switch pending {
        case .about:
            navigation.openModal(scope: scope + ":about", opener: "detail:more") { about = false }
            about = true
        case .facts:
            #if os(tvOS)
            navigation.openModal(scope: scope + ":facts", opener: "detail:more") { facts = false }
            #endif
            facts = true
        case .open(let route): navigation.navigate(to: route)
        }
    }

    private func panelTitle(_ panel: Panel) -> String {
        switch panel {
        case .more: return "More"
        case .season: return "Season"
        case .tracks:
            let tabs = file.map { SharedTitleFacts.tabs($0.media, files: files.map(\.media)) } ?? []
            return tabs.count == 1 ? tabs[0].label : "Audio and subtitles"
        }
    }

    private func tabs(_ panel: Panel) -> EncorePanelTabs? {
        guard panel == .tracks, let file, let tab else { return nil }
        let tabs = SharedTitleFacts.tabs(file.media, files: files.map(\.media))
        return tabs.count > 1 ? EncorePanelTabs(tabs: tabs, selected: tab) { self.tab = $0 } : nil
    }

    private func choices(_ panel: Panel) -> [RemoteChoice] {
        guard let title else { return [] }
        switch panel {
        case .season:
            return series.seasons.map { season in
                RemoteChoice(id: String(season.id), label: season.title, selected: season.id == shownSeason(title)) { pickedSeason = season.id }
            }
        case .tracks: return trackChoices(title)
        case .more:
            var choices: [RemoteChoice] = []
            #if os(tvOS)
            let readsInPlace = false
            #else
            let readsInPlace = !isSeries(title) || shelfStyle.wide
            #endif
            if !readsInPlace, title.overview?.isEmpty == false {
                choices.append(RemoteChoice(id: "about", label: "About", selected: false) { pending = .about })
            }
            if answer.problem == nil, !isSeries(title), file.map({ !TrackFacts.mediaFactRows($0.media).isEmpty }) == true {
                choices.append(RemoteChoice(id: "facts", label: "Technical details", selected: false) { pending = .facts })
            }
            if title.kind == "episode", let season = series.own {
                choices.append(RemoteChoice(id: "season", label: "Go to season", selected: false, detail: season.title) { pending = .open(season.route) })
            }
            if title.kind != "show", let show = series.show {
                choices.append(RemoteChoice(id: "show", label: "Go to show", selected: false, detail: show.title) { pending = .open(show.route) })
            }
            choices.append(RemoteChoice(id: "library", label: "Go to \(library.name)", selected: false, detail: "From \(server)") {
                pending = .open(.sharedLibrary(library, parent: nil, title: nil))
            })
            return choices
        }
    }

    private func trackChoices(_ title: Item) -> [RemoteChoice] {
        guard let file else { return [] }
        /// Named on one line and described on the next.
        func track(_ row: TrackFacts.Row, selected: Bool, choose: @escaping () -> Void) -> RemoteChoice {
            let parts = row.summary.components(separatedBy: " · ")
            return RemoteChoice(id: String(row.index), label: parts[0], selected: selected,
                                detail: parts.count > 1 ? parts.dropFirst().joined(separator: " · ") : nil, choose: choose)
        }
        switch tab {
        case "audio":
            return TrackFacts.audioRows(file.media).map { row in
                track(row, selected: selection.audioIndex == row.index) { selection.audioIndex = row.index }
            }
        case "subtitles":
            let chosen = selection.subtitleIndex ?? PrePlaySelection.subtitleOff
            return [RemoteChoice(id: "off", label: "Off", selected: chosen == PrePlaySelection.subtitleOff) { selection.subtitleIndex = nil }]
                + TrackFacts.subtitleRows(file.media).map { row in
                    track(row, selected: chosen == row.index) { selection.subtitleIndex = row.index }
                }
        default:
            return files.map { version in
                RemoteChoice(id: "file-" + version.source.fileId, label: SharedTitleFacts.version(title, file: version.media),
                             selected: version.source.fileId == file.source.fileId, detail: EncoreTitleFacts.versionDetail(version.media)) {
                    pickedFile = version.source.fileId
                }
            }
        }
    }

    private func shownSeason(_ title: Item) -> Int? {
        if let pickedSeason { return pickedSeason }
        guard title.kind == "show" else { return series.own?.id }
        if series.seasons.isEmpty { return title.id }
        let next = series.next(for: title)?.id
        return (series.seasons.first { season in series.episodes[season.id]?.contains { $0.id == next } == true }
            ?? (series.resolved ? series.seasons.first : nil))?.id
    }

    // MARK: Apple TV

    #if os(tvOS)
    private var page: some View {
        DetailViewportFrame {
            if let title {
                television(title).padding(.bottom, 60)
            } else if let problem = answer.problem {
                EncoreTVMessage(symbol: problem.symbol, title: problem.title, detail: problem.detail,
                                button: problem.gone ? "Go back" : "Try again", key: "detail:retry") {
                    if problem.gone { dismiss() } else { retry() }
                }
                .padding(.top, 240)
            } else {
                ProgressView().tint(Palette.accent).frame(maxWidth: .infinity).padding(.top, 80)
            }
        }
    }

    private func television(_ title: Item) -> some View {
        let watch = title.watch
        let left = canResume && problem == nil ? EncoreTitleFacts.timeLeft(title) : nil
        return EncoreTVDetailLayout(
            ancestors: title.kind == "episode" ? [series.show, series.own].compactMap { $0 } : title.kind == "season" ? [series.show].compactMap { $0 } : [],
            place: ["Libraries", library.name],
            ancestorsTakeFocus: linksTakeFocus,
            title: heading(title),
            metadata: metadata(title, genre: true),
            pills: pills(title), sourceFormat: file?.media.hdrFormat,
            from: server,
            synopsis: title.overview,
            progress: left.map { MarqueeProgress(fraction: progressFraction(watch, runtimeMs: title.runtimeMs), label: $0) },
            problem: problem,
            artwork: title.backdrop ?? series.show?.backdrop,
            actions: { televisionActions(title) },
            selection: {
                if hasChoices(title), let file {
                    EncoreTVSelectionLine(parts: SharedTitleFacts.parts(title, file: file.media, chosen: selection), action: openTracks)
                        .remoteControl("detail:selection", label: "Choose audio, subtitles and version", activate: openTracks)
                }
            },
            notice: {
                if let startError { Text(startError).font(.system(size: MarqueeTVMetrics.secondary)).foregroundStyle(Palette.accent).lineLimit(2) }
                if let start = start(title), start.file?.fileBase != nil {
                    SharedPlaybackPreview(start: start, server: server, policy: library.playbackLimits, offerOriginal: $offerOriginal,
                                          admission: admission, prepare: prepare, play: play)
                }
                if problem == nil, let file { TrackChoiceCostNotice(file: file.media, selection: selection) }
            },
            rows: {
                if title.kind == "show", !series.seasons.isEmpty {
                    MediaRow(title: "Seasons", remoteShelf: "detail:children", items: series.seasons)
                } else if let episodes = railEpisodes(title), !episodes.isEmpty {
                    EncoreTVEpisodeRail(episodes: episodes, season: title.kind == "episode" ? series.own?.title : nil,
                                        current: title.kind == "episode" ? title.id : series.next(for: title)?.id,
                                        openCurrent: title.kind == "episode" ? { navigation.focusControl(scope: scope, key: primary ?? "detail:more") } : nil)
                }
                if !answer.related.isEmpty { relatedRow.focusSection() }
            })
    }

    private func railEpisodes(_ title: Item) -> [Item]? { series.episodes[title.kind == "episode" ? series.own?.id ?? 0 : title.id] }

    @ViewBuilder private func televisionActions(_ title: Item) -> some View {
        if primary == "detail:retry" {
            Button(action: retry) { EncoreTVActionLabel(symbol: "arrow.clockwise", title: "Try again", busy: busy) }
                .tvDetailAction(encore: true).fixedSize()
                .focused($focused, equals: .primary)
                .accessibilityIdentifier("detail:retry")
                .remoteControl("detail:retry", label: "Try again", activate: retry)
        } else if let start = start(title) {
            let next = isSeries(title) ? series.next(for: title) : nil
            VStack(alignment: .leading, spacing: 8) {
                Button { play(start) } label: {
                    EncoreTVActionLabel(symbol: "play.fill", title: resumes(title) ? "Resume" : next == nil ? "Play" : "Play episode", busy: busy)
                }
                .tvDetailAction(encore: true)
                .focused($focused, equals: .primary)
                .accessibilityIdentifier("detail:play")
                .remoteControl("detail:play", label: "Prepare Shared file", admission: { admission(start) }) { prepare(start) }
                if let next {
                    Text([EncoreTitleFacts.episodeCode(next), next.title].compactMap { $0 }.joined(separator: " · "))
                        .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium)).lineLimit(1).foregroundStyle(Palette.muted)
                }
            }
            .fixedSize()
            if resumes(title), let over = self.start(title, fromStart: true) {
                Button { play(over) } label: { EncoreTVActionLabel(symbol: nil, title: "Start over") }
                    .tvDetailAction(encore: true).fixedSize()
                    .accessibilityIdentifier("detail:start-over")
                    .remoteControl("detail:start-over", label: "Start over", admission: { admission(over) }) { prepare(over) }
            }
        } else if isSeries(title), !series.resolved {
            ProgressView().tint(Palette.accent).frame(height: EncoreTVDetailMetrics.buttonHeight)
        }
        if answer.problem == nil, title.isMovieOrEpisode {
            let label = SharedWatchedAction.title(watched: title.watch?.watched == true)
            Button { mark(title) } label: { EncoreTVActionLabel(symbol: "checkmark", title: label) }
                .tvDetailAction(encore: true).fixedSize()
                .accessibilityIdentifier("detail:watched")
                .remoteControl("detail:watched", label: label) { mark(title) }
        }
        Button(action: openMore) { EncoreTVActionLabel(symbol: "ellipsis", title: "More") }
            .tvDetailAction(encore: true).fixedSize()
            .accessibilityIdentifier("detail:more")
            .remoteControl("detail:more", label: "More", activate: openMore)
    }

    /// The page opens on its first action, once. A viewer who has moved, or is
    /// coming back, is left where they are; one whose button became another
    /// (Try again, then Resume) is not left on nothing.
    private func placeFocus() async {
        guard let primary else { return }
        let input = navigation.physicalInputRevision
        try? await Task.sleep(for: .milliseconds(120))
        guard !Task.isCancelled else { return }
        if primary == "detail:more" {
            if !claimed, navigation.physicalInputRevision == input { navigation.focusControl(scope: scope, key: primary) }
        } else if !claimed || focused == nil && navigation.focusedKey.map({ !keys.contains($0) }) ?? true {
            focused = .primary
        }
        claimed = true
        guard !linksTakeFocus else { return }
        // tvOS takes the topmost control when the push finishes: that must be
        // Play, not the show's link.
        for _ in 0..<20 where focused == nil { try? await Task.sleep(for: .milliseconds(50)) }
        if !Task.isCancelled { linksTakeFocus = true }
    }
    #else

    // MARK: iPhone and iPad

    private var page: some View {
        ZStack(alignment: .top) {
            DetailViewportFrame {
                if let title { touch(title) }
                else if let problem = answer.problem {
                    EncoreTouchMessage(symbol: problem.symbol, title: problem.title, detail: problem.detail,
                                       button: problem.gone ? "Go back" : "Try again") { if problem.gone { dismiss() } else { retry() } }
                        .frame(maxWidth: .infinity)
                } else { ProgressView().tint(Palette.accent).frame(maxWidth: .infinity).padding(.top, 80) }
            }
            pinned(more: !shelfStyle.wide && title != nil)
        }
    }

    private func pinned(more: Bool) -> some View {
        HStack {
            Button { dismiss() } label: { EncoreRoundLabel(symbol: "chevron.left", selected: false) }
                .buttonStyle(.plain)
                .accessibilityLabel("Back")
                .accessibilityIdentifier("encore-back")
            Spacer()
            if more { EncoreMoreButton(action: openMore, round: true) }
        }
        .pageMargin()
        .padding(.top, 4)
    }

    private func touch(_ title: Item) -> some View {
        EncoreTouchDetailPage(
            title: heading(title), logo: nil,
            metadata: metadata(title, genre: shelfStyle.wide),
            pills: pills(title), sourceFormat: file?.media.hdrFormat, from: server, synopsis: title.overview,
            artwork: title.backdrop ?? series.show?.backdrop,
            poster: title.kind == "episode" ? series.show?.poster ?? title.poster : title.poster,
            series: isSeries(title), progress: canResume ? EncoreViewing(title) : nil,
            actions: touchActions(title), selection: touchSelection(title), problem: problem, more: openMore,
            primary: { touchPrimary(title) },
            notice: {
                if let startError {
                    Text(startError).font(.callout).foregroundStyle(StatusPalette.color(.danger)).fixedSize(horizontal: false, vertical: true)
                }
                if let start = start(title), start.file?.fileBase != nil {
                    SharedPlaybackPreview(start: start, server: server, policy: library.playbackLimits, offerOriginal: $offerOriginal,
                                          admission: admission, prepare: prepare, play: play)
                }
                if problem == nil, let file { TrackChoiceCostNotice(file: file.media, selection: selection) }
            },
            ratings: { EmptyView() },
            rows: {
                if answer.problem == nil {
                    VStack(alignment: .leading, spacing: 12) {
                        if isSeries(title) || series.own != nil { browser(title, thumbnail: 128) }
                        if !answer.related.isEmpty { relatedRow }
                    }
                }
            })
    }

    @ViewBuilder private func touchPrimary(_ title: Item) -> some View {
        if problem != nil {
            Button(action: retry) {
                HStack(spacing: 10) {
                    if busy { ProgressView().tint(Palette.onAccent) } else { Image(systemName: "arrow.clockwise").font(.subheadline) }
                    Text("Try again")
                }
            }
            .buttonStyle(EncoreButtonStyle(primary: true, height: 48))
            .accessibilityIdentifier("detail:retry")
            .remoteControl("detail:retry", label: "Try again", activate: retry)
        } else if let start = start(title) {
            Button { play(start) } label: { EncorePlayLabel(text: playLabel(title), loading: busy) }
                .buttonStyle(EncoreButtonStyle(primary: true, height: 48))
                .accessibilityIdentifier("detail:play")
                .remoteControl("detail:play", label: playLabel(title), admission: { admission(start) }) { prepare(start) }
        } else if isSeries(title) {
            if series.resolved { Text("Nothing here can be played yet.").font(.subheadline).foregroundStyle(Palette.muted) }
            else { ProgressView().tint(Palette.muted).frame(maxWidth: .infinity, minHeight: 48) }
        }
    }

    /// `Resume · 24 min left`, or `Resume S2 · E4` on a show.
    private func playLabel(_ title: Item) -> String {
        let verb = resumes(title) ? "Resume" : "Play"
        if isSeries(title) { return [verb, series.next(for: title).flatMap(EncoreTitleFacts.episodeCode)].compactMap { $0 }.joined(separator: " ") }
        if shelfStyle.wide { return verb }
        return [verb, canResume ? EncoreTitleFacts.timeLeft(title) : nil].compactMap { $0 }.joined(separator: " · ")
    }

    private func touchActions(_ title: Item) -> [EncoreDetailAction] {
        var actions: [EncoreDetailAction] = []
        if resumes(title), let over = start(title, fromStart: true) {
            actions.append(EncoreDetailAction(id: "start-over", label: "Start over", full: isSeries(title) ? "Start the episode over" : nil,
                                              symbol: "arrow.counterclockwise", remote: { if admission(over) == nil { prepare(over) } }) { play(over) })
        }
        if answer.problem == nil, title.isMovieOrEpisode {
            let watched = title.watch?.watched == true
            actions.append(EncoreDetailAction(id: "watched", label: watched ? "Watched" : "Mark watched", tight: watched ? "Watched" : "Unwatched",
                                              full: SharedWatchedAction.title(watched: watched), symbol: watched ? "checkmark.circle.fill" : "checkmark",
                                              enabled: !marking) { mark(title) })
        }
        return actions
    }

    private func touchSelection(_ title: Item) -> EncoreSelectionText? {
        guard problem == nil, title.isMovieOrEpisode, let file else { return nil }
        let media = file.media
        let all = files.map(\.media)
        var line = EncoreSelectionText(text: SharedTitleFacts.line(title, file: media, files: all, chosen: selection),
                                       open: hasChoices(title) ? openTracks : nil)
        if shelfStyle.wide {
            let tabs = SharedTitleFacts.tabs(media, files: all)
            func action(_ id: String) -> (() -> Void)? {
                guard tabs.contains(where: { $0.id == id }) else { return nil }
                return { openTracks(initial: id) }
            }
            let value = SharedTitleFacts.version(title, file: media) + " · " + EncoreTitleFacts.fileStats(media)
            line.options = [
                .init(id: files.count > 1 ? "version" : "file-info", label: files.count > 1 ? "Versions" : "File info", value: value,
                      action: action("version") ?? { facts = true }),
                .init(id: "audio", label: "Audio", value: SharedTitleFacts.audio(media, chosen: selection.audioIndex) ?? "—",
                      action: action("audio")),
                .init(id: "subtitles", label: "Subtitles", value: SharedTitleFacts.subtitles(media, chosen: selection.subtitleIndex),
                      action: action("subtitles"))
            ]
        }
        return line
    }

    // MARK: Seasons

    /// The seasons the page lets the viewer move between. An episode on a
    /// phone shows its own; the show has the rest.
    private func seasonsOffered(_ title: Item) -> [Item]? {
        if title.kind == "episode", !shelfStyle.wide { return nil }
        if title.kind == "movie" { return nil }
        return series.seasons.isEmpty ? [series.own].compactMap { $0 } : series.seasons
    }
    private func shownEpisodes(_ title: Item) -> [Item]? {
        title.kind == "movie" ? nil : shownSeason(title).flatMap { series.episodes[$0] }
    }

    private func browser(_ title: Item, thumbnail: CGFloat) -> some View {
        let seasons = seasonsOffered(title) ?? []
        let shown = shownSeason(title)
        return EncoreSeasonBrowser(
            seasons: seasons, selected: shown, episodes: shownEpisodes(title), failed: shown.map(series.failed.contains) ?? series.failed.contains(title.id),
            badge: { _ in nil }, pick: { pickedSeason = $0 },
            openPicker: { open(.season, from: "detail:season") }, retry: { shown.map(readSeason) ?? reload(true) },
            heading: seasons.count > 1 ? nil : (series.own ?? series.seasons.first)?.title ?? "Episodes",
            current: title.kind == "episode" ? title.id : nil, target: series.next(for: title)?.id, thumbnail: thumbnail)
            .onChange(of: pickedSeason) { _, id in if let id, series.episodes[id] == nil { readSeason(id) } }
    }

    private func readSeason(_ id: Int) {
        guard let season = ([series.show, series.own].compactMap { $0 } + series.seasons).first(where: { $0.id == id }) else { return }
        series.retrying(id)
        Task { if let client = try? model.sharedLibraryClient() { await series.read(season, using: client) } }
    }

    private var factsSheet: some View {
        NavigationStack {
            ScrollView {
                if let file {
                    FactRowsView(rows: TrackFacts.mediaFactRows(file.media))
                        .foregroundStyle(Palette.onBg).frame(maxWidth: .infinity, alignment: .leading).padding(20)
                }
            }
            .background(Palette.bg.ignoresSafeArea())
            .navigationTitle("Technical details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { facts = false }.tint(Palette.onBg) } }
        }
    }
    #endif
}

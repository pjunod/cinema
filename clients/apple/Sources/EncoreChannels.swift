import AVFoundation
import Combine
import SwiftUI

// Encore's Channels: channels made from the library, drawn as Live TV draws a
// station. `LibraryChannelPlayerController` keeps every playback path and
// `LibraryChannelsView` presents the players; these pieces say what is on.
// Everything above the television page is shared with the touch screens.

/// What a channel can offer right now.
enum EncoreChannelStatus: Equatable {
    case ready
    /// Its schedule is still being made.
    case preparing
    case failed
    case switchedOff
    /// It has a schedule, and the guide has nothing for this moment.
    case noInformation

    init(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) {
        if !channel.enabled { self = .switchedOff }
        else if programme != nil { self = .ready }
        else if channel.activeGenerationId != nil { self = .noInformation }
        else { self = channel.buildState == "failed" ? .failed : .preparing }
    }

    /// Whether selecting the channel can lead to a picture.
    var joinable: Bool { self == .ready || self == .noInformation }

    var words: String? {
        switch self {
        case .ready: nil
        case .preparing: "Getting ready"
        case .failed: "Its schedule could not be made"
        case .switchedOff: "Switched off"
        case .noInformation: "No programme information"
        }
    }
}

enum EncoreChannelText {
    /// `9 min left`, `1 h 12 min left`.
    static func timeLeft(endsAtMs: Int64, nowMs: Int64) -> String? {
        guard endsAtMs > nowMs else { return nil }
        let minutes = max(1, Int((endsAtMs - nowMs + 59_999) / 60_000))
        if minutes < 60 { return "\(minutes) min left" }
        return minutes % 60 == 0 ? "\(minutes / 60) h left" : "\(minutes / 60) h \(minutes % 60) min left"
    }

    static func times(_ programme: LibraryChannelProgramme) -> String {
        EncoreLiveText.times(Int(programme.startsAtMs / 1_000), Int(programme.endsAtMs / 1_000))
    }

    static func count(_ count: Int) -> String {
        switch count {
        case 0: "No channels"
        case 1: "1 channel"
        default: "\(count) channels"
        }
    }

    static func progress(_ programme: LibraryChannelProgramme, nowMs: Int64) -> Double {
        let length = Double(programme.endsAtMs - programme.startsAtMs)
        return length > 0 ? min(max(Double(nowMs - programme.startsAtMs) / length, 0), 1) : 0
    }

    /// Why a programme did not play and what the channel does next.
    static func failure(channel: String, reason why: String? = nil, fileMissing: Bool, next: String?, at: Int64?) -> String {
        let reason = why ?? (fileMissing ? "Its file is missing." : nil)
        guard let next, let at else { return reason ?? "" }
        return [reason, "\(channel) moves on to \(next) at \(liveTvTime(Int(at / 1_000)))."].compactMap { $0 }.joined(separator: " ")
    }
}

/// What the library knows about a scheduled title. The schedule itself carries
/// only its name, which for an episode leaves out the show.
struct EncoreChannelTitle {
    let detail: ItemDetail
    let fileId: Int

    var item: Item { detail.item }
    private var file: MediaFile? { detail.files?.first { $0.id == fileId } }
    private var show: Item? { detail.ancestors?.first { $0.kind == "show" } }
    private var showName: String? { item.showTitle.flatMap { $0.isEmpty ? nil : $0 } ?? show?.title }

    /// `The Long Tide`, `Northfield · S1 · E7`.
    var name: String {
        guard item.kind == "episode", let showName else { return item.title }
        return [showName, EncoreTitleFacts.episodeCode(item)].compactMap { $0 }.joined(separator: " · ")
    }
    /// The guide has the channel's name beside it and less room: `S1 · E7 · Frost Line`.
    var guideName: String {
        [EncoreTitleFacts.episodeCode(item), item.title].compactMap { $0 }.joined(separator: " · ")
    }
    /// An episode's own picture is a still, which a portrait frame would cut.
    var poster: String? { item.kind == "episode" ? show?.poster ?? item.poster : item.poster }
    var backdrop: String? { item.backdrop ?? show?.backdrop }
    /// As a station's are: `4K` and `5.1`, without the sound's codec.
    var pills: [String] {
        EncoreTitleFacts.pills(item, file: file).map { pill in
            pill.range(of: #"(?<!\w)\d\.\d$"#, options: .regularExpression).map { String(pill[$0]) } ?? pill
        }
    }
    var facts: String { EncoreTitleFacts.metadata(item, durationMs: file?.durationMs ?? item.runtimeMs) }
    var fileMissing: Bool { file.map { $0.available == false } ?? true }
}

extension EncoreChannelRowModel {
    init(library channel: LibraryChannel, programme: LibraryChannelProgramme?, title: EncoreChannelTitle?,
         nowMs: Int64, watching: Bool) {
        let status = EncoreChannelStatus(channel, programme: programme)
        let shown = status == .ready ? programme : nil
        self.init(leading: .artwork(shown == nil ? nil : title?.poster), channel: channel.name,
                  programme: shown.map { title?.name ?? $0.title },
                  times: shown.map(EncoreChannelText.times), note: status.words,
                  timeLeft: shown.flatMap { EncoreChannelText.timeLeft(endsAtMs: $0.endsAtMs, nowMs: nowMs) },
                  progress: shown.map { EncoreChannelText.progress($0, nowMs: nowMs) },
                  watching: watching, favourite: channel.favourite, enabled: status.joinable)
    }
}

/// A portrait picture in a row; a plain dark frame where there is none.
struct EncoreChannelArtwork: View {
    let path: String?
    let size: CGSize
    let radius: CGFloat
    var body: some View {
        Group {
            if let path { AuthImage(path: path, targetSize: size).id(path) } else { Palette.surfaceHi }
        }
        .frame(width: size.width, height: size.height)
        .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
        .accessibilityHidden(true)
    }
}

/// Looks up the titles the rows on screen are showing, for the life of a page.
/// A row holds its title while it is on screen: a look-up that has not started
/// when the row leaves is dropped, no title is asked for twice, and one that
/// failed is left alone until the page is refreshed.
@MainActor
final class EncoreChannelTitles: ObservableObject {
    static let limit = 3
    @Published private(set) var known: [Int: EncoreChannelTitle] = [:]
    private var holders: [Int: Int] = [:]
    private var waiting: [(itemId: Int, fileId: Int)] = []
    private var running: Set<Int> = []
    private var failed: Set<Int> = []
    private var read: ((Int) async throws -> ItemDetail)?

    subscript(_ itemId: Int?) -> EncoreChannelTitle? { itemId.flatMap { known[$0] } }

    func connect(_ read: @escaping (Int) async throws -> ItemDetail) { self.read = read }

    /// The page was refreshed: a title that failed may be asked for again.
    func refresh() { failed = [] }

    /// Holds the title for as long as the calling view's task lives. Give it to
    /// `.task(id: programme?.itemId)` on the row.
    func hold(_ programme: LibraryChannelProgramme?) async {
        guard let programme else { return }
        enter(itemId: programme.itemId, fileId: programme.fileId)
        while !Task.isCancelled { try? await Task.sleep(nanoseconds: 3_600_000_000_000) }
        leave(itemId: programme.itemId)
    }

    func enter(itemId: Int, fileId: Int) {
        holders[itemId, default: 0] += 1
        guard known[itemId] == nil, !running.contains(itemId), !failed.contains(itemId),
              !waiting.contains(where: { $0.itemId == itemId }) else { return }
        waiting.append((itemId, fileId))
        startWaiting()
    }

    func leave(itemId: Int) {
        let left = (holders[itemId] ?? 1) - 1
        holders[itemId] = left > 0 ? left : nil
        if left <= 0 { waiting.removeAll { $0.itemId == itemId } }
    }

    private func startWaiting() {
        guard let read else { return }
        while running.count < Self.limit, !waiting.isEmpty {
            let next = waiting.removeFirst()
            running.insert(next.itemId)
            Task {
                do { known[next.itemId] = EncoreChannelTitle(detail: try await read(next.itemId), fileId: next.fileId) }
                catch { failed.insert(next.itemId) }
                running.remove(next.itemId)
                startWaiting()
            }
        }
    }
}

/// What the Channels page is showing, shared by its header, its list and its
/// players. It asks the controller to play and remembers what came of it.
@MainActor
final class EncoreChannelsState: ObservableObject {
    /// The two ways the page shows its channels.
    enum Showing: String, CaseIterable {
        case onNow = "on_now", guide
        var label: String { self == .onNow ? "On now" : "Guide" }
    }
    enum Panel: Equatable {
        case view, more, later(LibraryChannelProgramme)
        #if os(iOS)
        case captions
        #endif
    }
    /// The page in the order it is judged: nothing is empty until it has loaded.
    enum Phase: Equatable { case loading, unavailable, empty, ready }
    struct Failure: Equatable {
        let channel: LibraryChannel
        let itemId: Int?
        let title: String
        /// From the server's code, where it gives one a viewer can use.
        var reason: String? = nil
    }

    @Published var showing = Showing(rawValue: UserDefaults.standard.string(forKey: showingKey) ?? "") ?? .onNow {
        didSet { UserDefaults.standard.set(showing.rawValue, forKey: Self.showingKey) }
    }
    static let showingKey = "plurx.channelsView"
    @Published var favouritesOnly = false
    @Published private(set) var panel: Panel?
    /// The panel that is open or was last, so focus can go back where it came from.
    private(set) var lastPanel: Panel?
    @Published private(set) var loaded = false
    @Published private(set) var failure: Failure?
    /// The channel the list was last on.
    @Published var heldChannelId: String?
    /// The channel a viewer asked for, until its picture is up or it failed.
    @Published private(set) var joining: LibraryChannel?
    /// What the viewer last stopped, until something plays again.
    @Published private(set) var stopped: (channelId: String, at: Int)?
    #if os(iOS)
    /// A programme that is not on now, read in the place of what is.
    @Published var reading: LibraryChannelProgramme?

    /// Shows a programme beside the picture, or in a panel where the page has
    /// no column for it.
    func read(_ programme: LibraryChannelProgramme, onPage: Bool, navigation: RemoteNavigationCoordinator) {
        if onPage { reading = programme } else { open(.later(programme), navigation: navigation) }
    }
    #endif
    let titles = EncoreChannelTitles()
    let schedule = EncoreChannelsSchedule()
    #if os(tvOS)
    @Published var guidePosition = EncoreChannelsGuidePosition()
    #endif
    private var titleChanges: AnyCancellable?
    private var attempt = 0
    static let panelScope = "library-channels:panel"

    init() {
        titleChanges = titles.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
    }

    func finishedLoading() { loaded = true }

    nonisolated static func phase(loaded: Bool, channels: Int, message: String) -> Phase {
        if channels > 0 { return .ready }
        guard loaded else { return .loading }
        // The controller reports a failed read only in its message; an empty
        // list has a sentence of its own.
        return message.hasPrefix("No Library channels yet") ? .empty : .unavailable
    }

    func shown(_ channels: [LibraryChannel]) -> [LibraryChannel] {
        favouritesOnly ? channels.filter(\.favourite) : channels
    }

    func open(_ panel: Panel, navigation: RemoteNavigationCoordinator) {
        navigation.openModal(scope: Self.panelScope, opener: "channels:panel") { [weak self] in self?.panel = nil }
        lastPanel = panel
        self.panel = panel
    }
    func closePanel() { panel = nil }

    func name(_ programme: LibraryChannelProgramme) -> String { titles[programme.itemId]?.name ?? programme.title }

    /// Joins the channel where it is now. The controller keeps the last channel
    /// when a new one cannot start, so the player's item says whether it did.
    func watch(_ channel: LibraryChannel, controller: LibraryChannelPlayerController) async {
        attempt &+= 1
        let mine = attempt
        failure = nil
        let before = controller.player.currentItem
        let programme = Self.onNow(channel, in: controller.programmes, nowMs: Self.nowMs())
        joining = channel
        stopped = nil
        await controller.tune(channel)
        if mine == attempt { joining = nil }
        guard mine == attempt, !controller.busy else { return }
        if controller.watching?.id == channel.id, let item = controller.player.currentItem, item !== before { return }
        var reason: String?
        if case .joinFailed(_, let why) = controller.problem { reason = why }
        failure = Failure(channel: channel, itemId: programme?.itemId, title: programme.map(name) ?? channel.name, reason: reason)
        // Nothing may go on playing under the reason it did not.
        await controller.stop()
    }

    /// A join the player made by itself, at the end of a programme or on
    /// resuming, fails in the same place as one the viewer asked for. The phone
    /// can hold two of these pages on one player, so each takes the problem it
    /// was handed, before either stops it.
    func adoptFailedJoin(_ problem: LibraryChannelProblem?, controller: LibraryChannelPlayerController) {
        guard joining == nil, failure == nil, case .joinFailed(let channel, let reason) = problem else { return }
        let programme = Self.onNow(channel, in: controller.programmes, nowMs: Self.nowMs())
        failure = Failure(channel: channel, itemId: programme?.itemId, title: programme.map(name) ?? channel.name, reason: reason)
        Task { await controller.stop() }
    }

    /// Another join is under way, so the last failure is over.
    func joinStarted(_ busy: Bool) { if busy && joining == nil { failure = nil; stopped = nil } }

    /// `EncoreChannelText.note` for the channel being watched.
    func note(controller: LibraryChannelPlayerController, nowMs: Int64) -> String? {
        let channel = controller.watching
        let next = channel.flatMap { Self.next($0, in: controller.programmes, afterMs: nowMs) }
        return EncoreChannelText.note(controller.problem, paused: controller.paused || controller.systemPaused,
                                      channel: channel?.name ?? "", next: next.map { (title: name($0), atMs: $0.startsAtMs) })
    }

    /// The viewer's Stop. The page then says what was stopped and when.
    func stopWatching(controller: LibraryChannelPlayerController, at now: Int = Int(Date().timeIntervalSince1970)) async {
        if let channel = joining ?? controller.watching {
            heldChannelId = channel.id
            stopped = (channel.id, now)
        }
        await stop(controller: controller)
    }

    func stop(controller: LibraryChannelPlayerController) async {
        attempt &+= 1
        joining = nil
        failure = nil
        await controller.stop()
    }

    /// A channel that would not start, or a picture that broke off.
    func failure(controller: LibraryChannelPlayerController) -> Failure? {
        if let failure { return failure }
        guard controller.playbackError != nil, let channel = controller.watching else { return nil }
        let itemId = controller.resolved?.itemId
        return Failure(channel: channel, itemId: itemId,
                       title: titles[itemId]?.name ?? controller.title ?? channel.name)
    }

    func failureDetail(_ failure: Failure, controller: LibraryChannelPlayerController, nowMs: Int64) -> String {
        let next = Self.next(failure.channel, in: controller.programmes, afterMs: nowMs)
        return EncoreChannelText.failure(channel: failure.channel.name, reason: failure.reason, fileMissing: titles[failure.itemId]?.fileMissing ?? false,
                                         next: next.map(name), at: next?.startsAtMs)
    }

    static func nowMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1_000) }

    nonisolated static func onNow(_ channel: LibraryChannel, in programmes: [LibraryChannelProgramme], nowMs: Int64) -> LibraryChannelProgramme? {
        programmes.first { $0.channelId == channel.id && $0.isOnNow(atMs: nowMs) }
    }
    nonisolated static func next(_ channel: LibraryChannel, in programmes: [LibraryChannelProgramme], afterMs: Int64) -> LibraryChannelProgramme? {
        programmes.filter { $0.channelId == channel.id && $0.startsAtMs >= afterMs }.min { $0.startsAtMs < $1.startsAtMs }
    }
}

extension EncoreChannelText {
    /// Why a start was refused, in the viewer's words. The server's own name
    /// its schedule and its files, so they are read only for their code; nil
    /// when there is nothing more to say than that it did not play.
    static func failureReason(_ error: Error) -> String? {
        let refused = error as? APIError
        switch refused?.refusalCode {
        case "file_missing": return "Its file is missing."
        case "scheduled_media_unavailable": return "Its file is missing or has changed."
        case "channel_unavailable":
            return refused?.localizedDescription.contains("Settings") == true
                ? "Channels are switched off on your server." : "This channel is switched off."
        case "channel_empty": return "Nothing is scheduled on this channel."
        case "channel_store_unavailable": return "Your server can't read its channels right now."
        case "encoder_capacity", "transcode_capacity_pending", "rolling_insufficient_capacity", "waiting_for_playback_capacity":
            return "Your server is busy with other playback."
        default: return nil
        }
    }

    /// What a viewer is told under the picture's title, when there is something
    /// to tell. A join that failed is said in the picture's place instead.
    static func note(_ problem: LibraryChannelProblem?, paused: Bool, channel: String, next: (title: String, atMs: Int64)?) -> String? {
        switch problem {
        case .movedOnWhilePaused: return paused ? "\(channel) has moved on. Resume joins what is on now." : nil
        case .endedEarly:
            return next.map { "Next: \($0.title) at \(liveTvTime(Int($0.atMs / 1_000)))" } ?? "\(channel) carries on shortly."
        case .favouriteNotSaved: return "Couldn't save your favorite. Try again."
        case .joinFailed, nil: return nil
        }
    }

    /// What a phone says beside its channels: how many there are. A join under
    /// way is the one thing of the player's said there.
    static func status(message: String, busy: Bool, channels: Int) -> String {
        busy && message.hasPrefix("Joining ") ? message : count(channels)
    }

    /// A refused change to a channel, by the server's code where it gives one a
    /// viewer can act on; else `plain`.
    static func editorFailure(_ error: Error, _ plain: String) -> String {
        switch (error as? APIError)?.refusalCode {
        case "channel_limit_exceeded": return "You have as many channels as your server allows. Delete one first."
        case "channel_revision_changed": return "This channel was changed somewhere else. Close this and open it again."
        case "channel_empty": return "Nothing in your libraries matches. Change what belongs and try again."
        default: return plain
        }
    }
}

/// `Couldn't play The Long Tide`, over the picture that is not there.
struct EncoreChannelFailureMessage<Actions: View>: View {
    let title: String
    let detail: String
    @ViewBuilder let actions: Actions

    #if os(tvOS)
    private let sizes: (icon: CGFloat, title: CGFloat, detail: CGFloat, gap: CGFloat) = (44, 34, 25, 16)
    #else
    private let sizes: (icon: CGFloat, title: CGFloat, detail: CGFloat, gap: CGFloat) = (26, 19, 15, 10)
    #endif

    var body: some View {
        VStack(spacing: sizes.gap) {
            Image(systemName: "exclamationmark.triangle").font(.system(size: sizes.icon, weight: .medium)).accessibilityHidden(true)
            Text("Couldn't play \(title)").font(.system(size: sizes.title, weight: .bold)).accessibilityIdentifier("channel-failure")
            Text(detail).font(.system(size: sizes.detail, weight: .medium)).foregroundStyle(.white.opacity(0.7))
            HStack(spacing: sizes.gap) { actions }.padding(.top, sizes.gap / 2)
        }
        .multilineTextAlignment(.center)
        .foregroundStyle(.white)
        .padding(sizes.gap * 2)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.black)
    }
}

#if os(tvOS)
/// Where the header can take focus back from the page.
enum EncoreChannelsTool: Hashable { case segment, view, favourites, more }

/// The Channels tools at the end of Live TV's header, and how many there are.
struct EncoreChannelsTools<Key: Hashable>: View {
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject private var controller = LibraryChannelPlayerController.shared
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let focus: FocusState<Key?>.Binding
    let key: (EncoreChannelsTool) -> Key
    let input: (EncoreChannelsTool) -> LiveTvRemoteAdapter

    init(state: EncoreChannelsState, focus: FocusState<Key?>.Binding, key: @escaping (EncoreChannelsTool) -> Key,
         input: @escaping (EncoreChannelsTool) -> LiveTvRemoteAdapter) {
        self.state = state
        self.focus = focus
        self.key = key
        self.input = input
    }

    var body: some View {
        let phase = EncoreChannelsState.phase(loaded: state.loaded, channels: controller.channels.count, message: controller.message)
        HStack(spacing: 16) {
            if phase == .ready || phase == .empty {
                Text(EncoreChannelText.count(state.shown(controller.channels).count))
                    .font(EncoreLiveMetrics.secondary).foregroundStyle(Palette.muted).lineLimit(1)
                    .padding(.leading, 12).layoutPriority(-1)
                    .accessibilityIdentifier("channels-count")
            }
            Spacer(minLength: 8)
            if phase == .ready {
                Button { state.open(.view, navigation: navigation) } label: {
                    HStack(spacing: 10) {
                        Text("View:").opacity(0.7)
                        Text(state.showing.label)
                    }
                }
                .encoreLiveTool()
                .focused(focus, equals: key(.view)).modifier(input(.view))
                .accessibilityIdentifier("channels-view")
                Button { state.favouritesOnly.toggle() } label: {
                    Label("Favorites", systemImage: state.favouritesOnly ? "star.fill" : "star")
                }
                .encoreLiveTool(active: state.favouritesOnly)
                .focused(focus, equals: key(.favourites)).modifier(input(.favourites))
                .accessibilityAddTraits(state.favouritesOnly ? .isSelected : [])
                .accessibilityIdentifier("channels-favorites")
                Button { state.open(.more, navigation: navigation) } label: { Label("More", systemImage: "ellipsis") }
                    .encoreLiveTool()
                    .focused(focus, equals: key(.more)).modifier(input(.more))
                    .accessibilityIdentifier("channels-more")
            }
        }
    }
}

/// Channels on television: the list and what is on beside it.
struct EncoreChannelsPage: View {
    enum Action: String { case watch, fromStart, favourite }
    enum Focus: Hashable { case row(String), action(Action), retry, openTitle, page }

    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    /// Raised when the page should take focus: it opened, or a player closed.
    let focusRequest: Int
    @Binding var fullscreen: Bool
    let pictureInPicture: PictureInPictureController
    let watchFromStart: (LibraryChannelProgramme, LibraryChannel) -> Void
    let openTitle: (Int) -> Void
    let focusHeader: (EncoreChannelsTool) -> Void

    @FocusState private var focus: Focus?
    @State private var now = EncoreChannelsState.nowMs()
    @State private var arriving = false
    @State private var arrival = 0
    @State private var guideRequest = 0
    @State private var afterPanel: (() -> Void)?
    private let tick = Timer.publish(every: 10, on: .main, in: .common).autoconnect()

    private var channels: [LibraryChannel] { state.shown(controller.channels) }
    private var phase: EncoreChannelsState.Phase {
        EncoreChannelsState.phase(loaded: state.loaded, channels: controller.channels.count, message: controller.message)
    }

    var body: some View {
        GeometryReader { geometry in
            // The space offered runs on past the bottom of the screen. A list
            // that believed it would leave its last channel down there.
            let height = min(geometry.size.height, UIScreen.main.bounds.height - geometry.frame(in: .global).minY)
            content(width: geometry.size.width)
                .frame(width: geometry.size.width, height: height, alignment: .topLeading)
        }
        .focusSection()
        .onChange(of: controller.problem) { _, problem in state.adoptFailedJoin(problem, controller: controller) }
        .onChange(of: controller.busy) { _, busy in state.joinStarted(busy) }
        .onReceive(tick) { _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: focusRequest, initial: true) { _, request in
            guard request > 0 else { return }
            arriving = true
            arrive()
        }
        .onChange(of: arrivalFacts) { _, _ in now = EncoreChannelsState.nowMs(); arrive() }
        .onChange(of: focus) { previous, value in
            guard case .row(let id) = value else { return }
            // tvOS moves to the nearest row before the detail button handles
            // Left. Preserve the original channel for that return press.
            switch previous {
            case .action, .retry, .openTitle: break
            default: state.heldChannelId = id
            }
        }
        .remoteChoicePresentation(isPresented: Binding(get: { state.panel != nil && !fullscreen }, set: { if !$0 { state.closePanel() } }),
                                  scope: EncoreChannelsState.panelScope, onDismiss: panelClosed) {
            EncoreChannelsPanel(state: state, controller: controller, nowMs: now, fullscreen: false, after: { afterPanel = $0 },
                                play: watchFromStart, watch: join, openTitle: openTitle, stop: { focusHeader(.more) }, report: report)
        }
    }

    @ViewBuilder private func content(width: CGFloat) -> some View {
        let pictureWidth = EncoreLiveMetrics.pictureWidth(.large, contentWidth: width)
        let listWidth = width - pictureWidth - EncoreLiveMetrics.columnGap
        switch phase {
        case .loading: EncoreChannelsSkeleton(listWidth: listWidth, pictureWidth: pictureWidth)
        case .empty: emptyPage
        case .unavailable:
            message(icon: "exclamationmark.triangle", title: "Can't load channels",
                    detail: "Check that your server is on, then try again.") {
                Button("Try again") { Task { await controller.refresh() } }.encoreLiveAction()
                    .focused($focus, equals: .page).accessibilityIdentifier("channels-retry")
            }
        case .ready where state.showing == .guide && !channels.isEmpty:
            EncoreChannelsGuide(state: state, controller: controller, nowMs: now, width: width, focusRequest: guideRequest, join: join,
                                openLater: { state.open(.later($0), navigation: navigation) }, onTop: { focusHeader(.segment) })
                .contentMargins(.bottom, MarqueeTVMetrics.safeArea.bottom, for: .scrollContent)
        case .ready:
            HStack(alignment: .top, spacing: EncoreLiveMetrics.columnGap) {
                if channels.isEmpty { noFavourites.frame(width: listWidth) } else { list.frame(width: listWidth) }
                detail(width: pictureWidth).frame(width: pictureWidth, alignment: .topLeading)
            }
        }
    }

    // MARK: Focus

    private var arrivalFacts: [String] { ["\(phase)"] + channels.map(\.id) }

    /// The channel being watched, the one the list was left on, or the first
    /// that can be watched. A failure offers its way out first.
    private func arrive() {
        guard arriving, phase != .loading else { return }
        arriving = false
        switch phase {
        case .loading: break
        case .empty: focusHeader(.segment)
        case .unavailable: focus = .page
        case .ready where state.showing == .guide && !channels.isEmpty: arriveInGuide()
        case .ready:
            if state.failure(controller: controller) != nil { Task { await settle(on: .retry) }; return }
            guard let target = arrivalChannel else { focus = .page; return }
            state.heldChannelId = target.id
            arrival &+= 1
        }
    }

    /// The cell the guide was left on, or what is on now on the channel being
    /// watched.
    private func arriveInGuide() {
        let left = state.guidePosition.channelId
        if left == nil || !channels.contains(where: { $0.id == left }) || (controller.watching != nil && controller.watching?.id != left),
           let channel = arrivalChannel {
            state.guidePosition = .init(channelId: channel.id, programmeStart: onNow(channel).map { Int($0.startsAtMs / 1_000) }, anchor: Int(now / 1_000))
        }
        guideRequest &+= 1
    }

    private var arrivalChannel: LibraryChannel? {
        channels.first { $0.id == controller.watching?.id }
            ?? channels.first { $0.id == state.heldChannelId }
            ?? channels.first { status($0).joinable }
            ?? channels.first
    }

    /// A row the lazy list has not built yet takes focus once it exists.
    private func settleArrival(_ scroll: ScrollViewProxy) async {
        guard arrival > 0, let id = state.heldChannelId else { return }
        scroll.scrollTo(id)
        await settle(on: .row(id))
    }

    /// The system puts focus back somewhere of its own as full screen closes,
    /// so one write can be lost.
    private func settle(on target: Focus) async {
        for _ in 0..<10 {
            await Task.yield()
            guard !Task.isCancelled else { return }
            focus = target
            do { try await Task.sleep(nanoseconds: 50_000_000) } catch { return }
            if focus == target { return }
        }
    }

    private func rowInput(_ channel: LibraryChannel) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .guide, state: { .browser }) { _, input in
            switch input {
            case .up where channel.id == channels.first?.id: focusHeader(.segment)
            case .right:
                if state.failure(controller: controller) != nil { focus = .retry }
                else if let first = actions.first { focus = .action(first) }
            default: return false
            }
            return true
        }
    }

    /// Left and Right along `targets`, Left from the first back to the row the
    /// list was on, and Up to the open view.
    private func detailInput(_ source: Focus, among targets: [Focus]) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .guide, state: { .browser }) { _, input in
            let at = targets.firstIndex(of: source) ?? 0
            switch input {
            case .left where at > 0: focus = targets[at - 1]
            case .left:
                if !channels.contains(where: { $0.id == state.heldChannelId }) { state.heldChannelId = channels.first?.id }
                if channels.isEmpty { focus = .page } else { arrival &+= 1 }
            case .right: if at + 1 < targets.count { focus = targets[at + 1] }
            case .up: focusHeader(.segment)
            default: return false
            }
            return true
        }
    }

    // MARK: The list

    private func onNow(_ channel: LibraryChannel) -> LibraryChannelProgramme? {
        EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: now)
    }
    private func status(_ channel: LibraryChannel) -> EncoreChannelStatus { EncoreChannelStatus(channel, programme: onNow(channel)) }

    private var list: some View {
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(spacing: EncoreLiveMetrics.rowGap) {
                    ForEach(channels) { channel in
                        let programme = onNow(channel)
                        Button { join(channel) } label: {
                            EncoreLiveChannelRow(model: EncoreChannelRowModel(
                                library: channel, programme: programme, title: state.titles[programme?.itemId],
                                nowMs: now, watching: controller.watching?.id == channel.id))
                        }
                        .buttonStyle(EncoreLiveRowStyle())
                        .focusEffectDisabled()
                        .focused($focus, equals: .row(channel.id))
                        .modifier(rowInput(channel))
                        .id(channel.id)
                        .accessibilityIdentifier("channel-row:" + channel.id)
                        .remoteControl("channels:row:" + channel.id, label: channel.name, managesFocus: false) { join(channel) }
                        .task(id: programme?.itemId) { await state.titles.hold(programme) }
                    }
                }
                .padding(EncoreLiveMetrics.focusRoom)
                .padding(.bottom, MarqueeTVMetrics.safeArea.bottom)
            }
            // Not past the bottom: a row down there is off the screen, and would
            // still count as shown and look its title up.
            .padding([.top, .horizontal], -EncoreLiveMetrics.focusRoom)
            .task(id: arrival) { await settleArrival(scroll) }
        }
    }

    /// Joins the programme that is on. A channel that is not ready keeps focus
    /// and says why; there is nothing to join.
    private func join(_ channel: LibraryChannel) {
        guard status(channel).joinable else { return }
        state.heldChannelId = channel.id
        if controller.watching?.id != channel.id || state.failure(controller: controller) != nil {
            Task { await state.watch(channel, controller: controller) }
        }
        fullscreen = true
    }

    // MARK: What is on

    /// The channel being watched, or the one the list is on.
    private var detailChannel: LibraryChannel? {
        controller.watching.flatMap { watching in controller.channels.first { $0.id == watching.id } }
            ?? channels.first { $0.id == state.heldChannelId } ?? channels.first
    }

    private var actions: [Action] {
        guard let channel = detailChannel else { return [] }
        let status = status(channel)
        return (status.joinable ? [.watch] : []) + (status == .ready ? [.fromStart] : []) + [.favourite]
    }

    @ViewBuilder private func detail(width: CGFloat) -> some View {
        let height = (width * 9 / 16).rounded()
        if let failure = state.failure(controller: controller) {
            EncoreChannelFailureMessage(title: failure.title, detail: state.failureDetail(failure, controller: controller, nowMs: now)) { failureActions(failure) }
                .frame(width: width, height: height)
                .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                .task(id: failure.itemId) { await state.titles.hold(controller.programmes.first { $0.itemId == failure.itemId }) }
        } else if let channel = detailChannel {
            let programme = onNow(channel)
            let title = state.titles[programme?.itemId]
            let next = EncoreChannelsState.next(channel, in: controller.programmes, afterMs: programme?.endsAtMs ?? now)
            VStack(alignment: .leading, spacing: 20) {
                picture(channel, title: title, width: width, height: height)
                EncoreLiveProgramme(title: programme.map(state.name) ?? channel.name, pills: title?.pills ?? [],
                                    timeLeft: programme.flatMap { EncoreChannelText.timeLeft(endsAtMs: $0.endsAtMs, nowMs: now) },
                                    line: state.note(controller: controller, nowMs: now).map { Text($0) } ?? line(channel, next: next)) {
                    detailActions(channel, programme: programme)
                }
            }
            .task(id: programme?.itemId) { await state.titles.hold(programme) }
        }
    }

    /// `Harbor Nights · Next at 10:05 PM Night Ferry`
    private func line(_ channel: LibraryChannel, next: LibraryChannelProgramme?) -> Text {
        let status = status(channel)
        guard status == .ready else { return Text(status.words ?? "").foregroundStyle(Palette.muted) }
        guard let next else { return Text(channel.name).foregroundStyle(Palette.muted) }
        return Text("\(channel.name) · Next at \(liveTvTime(Int(next.startsAtMs / 1_000))) ").foregroundStyle(Palette.muted)
            + Text(state.name(next)).foregroundStyle(Palette.onBg).fontWeight(.semibold)
    }

    private func picture(_ channel: LibraryChannel, title: EncoreChannelTitle?, width: CGFloat, height: CGFloat) -> some View {
        ZStack {
            Color.black
            if controller.watching != nil {
                if !fullscreen {
                    PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture, pgsOverlay: nil, allowsPictureInPicture: false)
                }
            } else if let backdrop = title?.backdrop {
                AuthImage(path: backdrop, targetSize: CGSize(width: width, height: height)).id(backdrop)
            } else {
                Palette.surface
                Image(systemName: "play.tv").font(.system(size: 60)).foregroundStyle(Palette.muted)
            }
        }
        .frame(width: width, height: height)
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
        .accessibilityHidden(true)
    }

    @ViewBuilder private func detailActions(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> some View {
        let actions = actions
        let targets = actions.map(Focus.action)
        let watching = controller.watching?.id == channel.id
        if actions.contains(.watch) {
            Button { join(channel) } label: { Label(watching ? "Full screen" : "Watch", systemImage: "play.fill") }
                .encoreLiveAction(primary: true)
                .focused($focus, equals: .action(.watch)).modifier(detailInput(.action(.watch), among: targets))
                .accessibilityIdentifier("channel-watch")
        }
        if actions.contains(.fromStart), let programme {
            Button { watchFromStart(programme, channel) } label: { Label("Watch from start", systemImage: "arrow.counterclockwise") }
                .encoreLiveAction()
                .focused($focus, equals: .action(.fromStart)).modifier(detailInput(.action(.fromStart), among: targets))
                .accessibilityIdentifier("channel-from-start")
        }
        Button { Task { await controller.setFavourite(channel) } } label: {
            Label(channel.favourite ? "Favorited" : "Favorite", systemImage: channel.favourite ? "star.fill" : "star")
        }
        .encoreLiveAction()
        .focused($focus, equals: .action(.favourite)).modifier(detailInput(.action(.favourite), among: targets))
        .accessibilityIdentifier("channel-favorite")
    }

    // MARK: States

    @ViewBuilder private func failureActions(_ failure: EncoreChannelsState.Failure) -> some View {
        let targets: [Focus] = [.retry] + (failure.itemId == nil ? [] : [.openTitle])
        Button { Task { await state.watch(failure.channel, controller: controller); recoverFocus() } } label: {
            Label("Try again", systemImage: "arrow.clockwise")
        }
        .encoreLiveAction()
        .focused($focus, equals: .retry).modifier(detailInput(.retry, among: targets))
        .accessibilityIdentifier("channel-retry")
        if let itemId = failure.itemId {
            Button("Open \(failure.title)") { openTitle(itemId) }
                .encoreLiveAction()
                .focused($focus, equals: .openTitle).modifier(detailInput(.openTitle, among: targets))
                .accessibilityIdentifier("channel-open-title")
        }
    }

    /// Trying again takes its own button away; focus follows what replaced it.
    private func recoverFocus() {
        guard focus == nil || focus == .retry else { return }
        focus = state.failure(controller: controller) == nil ? .action(.watch) : .retry
    }

    private var emptyPage: some View {
        message(icon: "rectangle.stack", title: "No channels yet",
                detail: "A channel plays titles from your library on a schedule, like television. Make one on your phone, your tablet or the web and it appears here.") { EmptyView() }
    }

    private func message<Actions: View>(icon: String, title: String, detail: String, @ViewBuilder actions: () -> Actions) -> some View {
        VStack(spacing: 20) {
            Image(systemName: icon).font(.system(size: 38, weight: .medium)).foregroundStyle(Palette.onBg)
                .frame(width: 96, height: 96).background(Palette.surfaceHi, in: Circle()).accessibilityHidden(true)
            Text(title).font(.system(size: MarqueeTVMetrics.section, weight: .bold)).foregroundStyle(Palette.onBg)
                .accessibilityIdentifier("channels-message")
            Text(detail).font(.system(size: 27, weight: .medium)).foregroundStyle(Palette.muted)
                .multilineTextAlignment(.center).lineSpacing(4).frame(maxWidth: 880)
            actions()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var noFavourites: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text("No favorites yet").font(.system(size: MarqueeTVMetrics.body, weight: .semibold)).foregroundStyle(Palette.onBg)
            Button("Show all channels") { arriving = true; state.favouritesOnly = false }.encoreLiveAction()
                .focused($focus, equals: .page).accessibilityIdentifier("channels-show-all")
        }
    }

    // MARK: Panels

    private func panelClosed() {
        if let next = afterPanel { afterPanel = nil; next(); return }
        switch state.lastPanel {
        case .later: guideRequest &+= 1
        case .view: focusHeader(.view)
        case .more, nil: focusHeader(.more)
        }
    }

    private func report() {
        DiagnosticReportModel.shared.open(category: "playback", owner: "root")
        DiagnosticReportModel.shared.prepareFocusReturn = {
            let revision = navigation.physicalInputRevision
            return {
                guard navigation.physicalInputRevision == revision, !navigation.hasOwnedModal else { return }
                focusHeader(.more)
            }
        }
    }
}

/// The page while its channels are on their way: rows in their places.
private struct EncoreChannelsSkeleton: View {
    let listWidth: CGFloat
    let pictureWidth: CGFloat
    var body: some View {
        HStack(alignment: .top, spacing: EncoreLiveMetrics.columnGap) {
            VStack(spacing: EncoreLiveMetrics.rowGap) {
                ForEach(0..<6, id: \.self) { _ in
                    HStack(spacing: 20) {
                        RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Palette.surfaceHi)
                            .frame(width: EncoreLiveMetrics.rowArtwork.width, height: EncoreLiveMetrics.rowArtwork.height)
                        VStack(alignment: .leading, spacing: 16) {
                            RoundedRectangle(cornerRadius: 4).fill(Palette.surfaceHi).frame(width: 340, height: 22)
                            RoundedRectangle(cornerRadius: 4).fill(Palette.surfaceHi).frame(width: 490, height: 16)
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(.leading, 12)
                    .frame(width: listWidth, height: EncoreLiveMetrics.rowHeight)
                    .background(Palette.surface, in: RoundedRectangle(cornerRadius: EncoreLiveMetrics.radius, style: .continuous))
                }
            }
            RoundedRectangle(cornerRadius: 16, style: .continuous).fill(Palette.surface)
                .frame(width: pictureWidth, height: (pictureWidth * 9 / 16).rounded())
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading channels")
        .accessibilityIdentifier("channels-loading")
    }
}
#endif

import Combine
import SwiftUI

// Encore's Channels beyond the list: the guide, a later programme's panel and
// full screen. What each one says and offers is shared with the touch screens;
// the views below are television's.

/// The hours of the channels' schedules the guide is showing. The controller
/// keeps the next four hours for the list; the guide can look further either way.
@MainActor
final class EncoreChannelsSchedule: ObservableObject {
    static let reachSeconds = 24 * 3_600
    static let spanSeconds = LiveTvGridMetrics.visibleSlots * LiveTvGridMetrics.slotSeconds

    @Published private(set) var start: Int
    @Published private(set) var followsNow = true
    @Published private(set) var programmes: [LibraryChannelProgramme] = []
    private var read: (([String], Int64, Int64) async throws -> [LibraryChannelProgramme])?
    private var turn = 0

    init(now: Int = Int(Date().timeIntervalSince1970)) { start = LiveTvGridMetrics.window(now: now).start }

    func connect(_ read: @escaping ([String], Int64, Int64) async throws -> [LibraryChannelProgramme]) { self.read = read }

    /// What the list already knows, so the guide opens with something in it.
    func merge(_ fresh: [LibraryChannelProgramme]) {
        guard !fresh.isEmpty else { return }
        // A rebuilt schedule replaces the old one wherever the two overlap.
        let spans = Dictionary(grouping: fresh, by: \.channelId).mapValues { rows in
            (rows.map(\.startsAtMs).min() ?? 0, rows.map(\.endsAtMs).max() ?? 0)
        }
        let kept = programmes.filter { row in
            guard let span = spans[row.channelId] else { return true }
            return row.endsAtMs <= span.0 || row.startsAtMs >= span.1
        }
        let merged = (kept + fresh).sorted { ($0.channelId, $0.startsAtMs) < ($1.channelId, $1.startsAtMs) }
        if merged != programmes { programmes = merged }
    }

    func canPage(by delta: Int, now: Int) -> Bool { page(from: start, by: delta, now: now) != start }

    /// The new hours are read before they are shown, so focus has a programme
    /// to land on.
    func page(by delta: Int, now: Int, ids: [String]) async {
        await show(page(from: start, by: delta, now: now), follows: false, ids: ids)
    }

    func returnToNow(_ now: Int, ids: [String]) async {
        await show(LiveTvGridMetrics.window(now: now).start, follows: true, ids: ids)
    }

    /// Keeps the first column on the half hour that has begun.
    func follow(_ now: Int, ids: [String]) async {
        guard followsNow else { return }
        await returnToNow(now, ids: ids)
    }

    private func page(from start: Int, by delta: Int, now: Int) -> Int {
        let first = LiveTvGridMetrics.window(now: now).start
        return min(max(start + delta * Self.spanSeconds, first - Self.reachSeconds), first + Self.reachSeconds)
    }

    private func show(_ target: Int, follows: Bool, ids: [String]) async {
        turn &+= 1
        let mine = turn
        var fresh: [LibraryChannelProgramme] = []
        if let read, !ids.isEmpty {
            fresh = (try? await read(ids, Int64(target) * 1_000, Int64(target + Self.spanSeconds) * 1_000)) ?? []
        }
        // An answer that a later read has overtaken may be from an older schedule.
        guard mine == turn else { return }
        merge(fresh)
        followsNow = follows
        if start != target { start = target }
    }
}

/// The channel full screen is changing to, named until its picture is up. Every
/// way of changing channel there goes through it, so the last one chosen is the
/// one that starts.
@MainActor
final class EncoreChannelChange: ObservableObject {
    @Published private(set) var target: LibraryChannel?
    private var waiting: Task<Void, Never>?
    private var turn = 0
    private let pause: (UInt64) async throws -> Void

    init(pause: @escaping (UInt64) async throws -> Void = { try await Task.sleep(nanoseconds: $0) }) { self.pause = pause }

    /// Whether the picture is still another channel's than the one named.
    func waits(watching: String?) -> Bool { target.map { $0.id != watching } ?? false }

    /// Whether Pause has to wait. It also does while the channel on screen is
    /// started again, since the picture coming would undo it.
    func pauseWaits(watching: String?, busy: Bool) -> Bool { waits(watching: watching) || (target != nil && busy) }

    /// The channel that needs no start when it is chosen: the one on screen,
    /// unless another is being joined or its picture has broken off.
    static func playing(watching: String?, busy: Bool, failed: Bool) -> String? { busy || failed ? nil : watching }

    /// Names each channel as it is passed and joins the one the viewer stops on.
    /// Back on the one that is playing, nothing starts.
    func step(to channel: LibraryChannel, playing: String?, join: @escaping (LibraryChannel) async -> Void) {
        if channel.id == playing { return stay() }
        let mine = begin(channel)
        waiting = Task {
            do { try await pause(UInt64(LiveTvInputRouting.channelCoalesceMilliseconds) * 1_000_000) } catch { return }
            guard mine == turn else { return }
            start(channel, turn: mine, join: join)
        }
    }

    /// A channel chosen by name starts now, in place of a step still waiting.
    func select(_ channel: LibraryChannel, playing: String?, join: @escaping (LibraryChannel) async -> Void) {
        if channel.id == playing { return stay() }
        start(channel, turn: begin(channel), join: join)
    }

    private func stay() {
        turn &+= 1
        waiting?.cancel()
        target = nil
    }

    /// Full screen has closed. A join already asked for goes on.
    func leave() { waiting?.cancel() }

    private func begin(_ channel: LibraryChannel) -> Int {
        turn &+= 1
        waiting?.cancel()
        target = channel
        return turn
    }

    private func start(_ channel: LibraryChannel, turn mine: Int, join: @escaping (LibraryChannel) async -> Void) {
        Task {
            guard mine == turn else { return }
            await join(channel)
            guard mine == turn else { return }
            try? await pause(2_500_000_000)
            if mine == turn { target = nil }
        }
    }
}

/// The controls of a channel in full screen. There is no Record, and nothing
/// seeks: a channel is joined where it is.
enum EncoreChannelControl: String, CaseIterable, Hashable {
    case playPause, fromStart, guide, channels, more

    /// Nothing can be watched from the start while the channel is changing.
    static func row(_ capabilities: LibraryChannelCapabilities?, changing: Bool = false) -> [EncoreChannelControl] {
        allCases.filter { $0 != .fromStart || (!changing && capabilities?.watchFromStart != false) }
    }
}

enum EncoreChannelInput: Equatable {
    case step(Int), reveal, none

    /// With the controls hidden Up and Down change channel, as the buttons of a
    /// television do; the other directions bring the controls back.
    static func hidden(_ input: LiveTvContractInput) -> EncoreChannelInput {
        switch input {
        case .up: .step(-1)
        case .down: .step(1)
        case .left, .right, .select: .reveal
        default: .none
        }
    }

    /// The bar shows where the programme is. Left and Right do nothing on it.
    static func bar(_ input: LiveTvContractInput) -> Bool { input == .down }

    /// The next channel that can be watched, wrapping at both ends.
    static func channel(from current: String?, by delta: Int, among channels: [LibraryChannel],
                        programmes: [LibraryChannelProgramme], nowMs: Int64) -> LibraryChannel? {
        let ready = channels.filter {
            EncoreChannelStatus($0, programme: EncoreChannelsState.onNow($0, in: programmes, nowMs: nowMs)).joinable
        }
        guard let id = LiveTvGuideReducer.adjacent(visible: ready.map(\.id), current: current, delta: delta), id != current else { return nil }
        return ready.first { $0.id == id }
    }
}

extension EncoreChannelText {
    /// What a programme that is not on now offers, in the panel's order.
    static func laterChoices(name: String, channel: LibraryChannel, onNow: String?, left: String?, library: String?, playable: Bool,
                             play: @escaping () -> Void, watch: @escaping () -> Void, open: @escaping () -> Void) -> [RemoteChoice] {
        var choices: [RemoteChoice] = []
        if playable {
            choices.append(RemoteChoice(id: "play", label: "Play now", selected: false, detail: "It is in your library, so there is no wait", choose: play))
        }
        if let onNow {
            choices.append(RemoteChoice(id: "watch", label: "Watch \(channel.name)", selected: false,
                                        detail: "On now: " + [onNow, left].compactMap { $0 }.joined(separator: " · "), choose: watch))
        }
        choices.append(RemoteChoice(id: "open", label: "Open \(name)", selected: false,
                                    detail: library.map { "Its page in \($0)" } ?? "Its page in your library", choose: open))
        return choices
    }
}

/// The top of a later programme's panel: its artwork, when it is on and what
/// it is.
struct EncoreChannelProgrammeSummary: View {
    let channel: String
    let programme: LibraryChannelProgramme
    let title: EncoreChannelTitle?

    #if os(tvOS)
    private let artwork = CGSize(width: 96, height: 144)
    private let font = Font.system(size: 27, weight: .medium)
    private let gap: CGFloat = 24
    #else
    private let artwork = CGSize(width: 64, height: 96)
    private let font = Font.system(size: 15, weight: .medium)
    private let gap: CGFloat = 14
    #endif

    var body: some View {
        HStack(alignment: .top, spacing: gap) {
            EncoreChannelArtwork(path: title?.poster, size: artwork, radius: 8)
            VStack(alignment: .leading, spacing: gap / 3) {
                Text("\(channel) · \(EncoreChannelText.times(programme))").accessibilityIdentifier("channel-programme-times")
                if let title {
                    HStack(spacing: gap / 2) {
                        if !title.facts.isEmpty { Text(title.facts) }
                        #if os(tvOS)
                        MarqueePillRow(pills: title.pills)
                        #else
                        MarqueePillRow(pills: title.pills, touch: true)
                        #endif
                    }
                    if let overview = title.item.overview, !overview.isEmpty { Text(overview).lineLimit(3) }
                }
            }
            Spacer(minLength: 0)
        }
        .font(font)
        .foregroundStyle(Palette.muted)
        .padding(.horizontal, 20).padding(.bottom, gap / 2)
    }
}

extension EncoreChannelsSchedule {
    /// A channel made from the library as the grid's station: a name, no number.
    static func station(_ channel: LibraryChannel) -> LiveTvChannel {
        LiveTvChannel(id: channel.id, guideNumber: "", guideName: channel.name, favorite: channel.favourite, drm: false, support: "ready",
                      hd: nil, videoCodec: nil, audioCodec: nil)
    }

    static func guide(_ channels: [LibraryChannel], programmes: [LibraryChannelProgramme], window: LiveTvGuideWindow) -> LiveTvGuide {
        let rows = Dictionary(grouping: programmes, by: \.channelId)
        let listed: [LiveTvGuideChannel] = channels.map { channel in
            let programmes: [LiveTvProgramme] = channel.enabled ? (rows[channel.id] ?? []).map(Self.programme) : []
            return LiveTvGuideChannel(id: channel.id, guideNumber: "", affiliate: nil, imageUrl: nil, programmes: programmes)
        }
        return LiveTvGuide(source: "library", freshness: "fresh", ageSeconds: 0, fetchedAt: nil, window: window, refreshError: nil,
                           matchedChannels: nil, lineupChannels: nil, channels: listed)
    }

    static func programme(_ row: LibraryChannelProgramme) -> LiveTvProgramme {
        LiveTvProgramme(start: Int(row.startsAtMs / 1_000), end: Int(row.endsAtMs / 1_000), title: row.title)
    }
}

/// A programme that is not on now: what it is and what can be done with it.
struct EncoreChannelLaterPanel: View {
    @EnvironmentObject private var model: AppModel
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    let programme: LibraryChannelProgramme
    let nowMs: Int64
    /// Runs once the panel has gone: a player or a page cannot open under it.
    let after: (@escaping () -> Void) -> Void
    let play: (LibraryChannelProgramme, LibraryChannel) -> Void
    let watch: (LibraryChannel) -> Void
    let openTitle: (Int) -> Void

    var body: some View {
        if let channel = controller.channels.first(where: { $0.id == programme.channelId }) {
            let title = state.titles[programme.itemId]
            let onNow = EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: nowMs)
            RemoteChoicePanel(
                scope: EncoreChannelsState.panelScope, title: state.name(programme),
                choices: EncoreChannelText.laterChoices(
                    name: state.name(programme), channel: channel, onNow: channel.enabled ? onNow.map(state.name) : nil,
                    left: onNow.flatMap { EncoreChannelText.timeLeft(endsAtMs: $0.endsAtMs, nowMs: nowMs) },
                    library: title.flatMap { model.libraryName(for: $0.item) }, playable: title?.fileMissing != true,
                    play: { after { play(programme, channel) } }, watch: { after { watch(channel) } },
                    open: { after { openTitle(programme.itemId) } }),
                heading: AnyView(EncoreChannelProgrammeSummary(channel: channel.name, programme: programme, title: title)))
                .task(id: programme.itemId) { await state.titles.hold(programme) }
        }
    }
}

#if os(tvOS)
/// Where the guide was left, kept while a panel or a player lies over it.
struct EncoreChannelsGuidePosition: Equatable {
    var channelId: String?
    var programmeStart: Int?
    var header = false
    var anchor: Int?
}

/// Live TV's grid with the library's channels in it.
struct EncoreChannelsGuide: View {
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var schedule: EncoreChannelsSchedule
    @ObservedObject var controller: LibraryChannelPlayerController
    let nowMs: Int64
    let width: Double
    /// Over the picture it shows a few channels; on the page, what fits.
    var rows: Int? = nil
    let focusRequest: Int
    let join: (LibraryChannel) -> Void
    let openLater: (LibraryChannelProgramme) -> Void
    let onTop: () -> Void
    @State private var allowed = false

    private var channels: [LibraryChannel] { state.shown(controller.channels) }
    private var now: Int { Int(nowMs / 1_000) }

    init(state: EncoreChannelsState, controller: LibraryChannelPlayerController, nowMs: Int64, width: Double, rows: Int? = nil,
         focusRequest: Int, join: @escaping (LibraryChannel) -> Void, openLater: @escaping (LibraryChannelProgramme) -> Void,
         onTop: @escaping () -> Void) {
        self.state = state
        self.schedule = state.schedule
        self.controller = controller
        self.nowMs = nowMs
        self.width = width
        self.rows = rows
        self.focusRequest = focusRequest
        self.join = join
        self.openLater = openLater
        self.onTop = onTop
    }

    var body: some View {
        let stations = channels.map(EncoreChannelsSchedule.station)
        let window = LiveTvGridMetrics.window(start: schedule.start)
        let dimensions = EncoreLiveMetrics.guideDimensions(contentWidth: width)
        let ids = channels.map(\.id)
        LiveTvGuideGrid(
            layout: LiveTvGuideReducer.gridLayout(guide: EncoreChannelsSchedule.guide(channels, programmes: schedule.programmes, window: window), channels: stations, window: window, now: now,
                                                  slotSeconds: LiveTvGridMetrics.slotSeconds, pxPerSlot: dimensions.slotWidth),
            dimensions: dimensions,
            slots: LiveTvGuideReducer.gridSlots(window: window, slotSeconds: LiveTvGridMetrics.slotSeconds),
            playingChannelId: controller.watching?.id,
            marks: DvrMarks(),
            now: now,
            onAiring: { station in if let channel = channel(station.id) { join(channel) } },
            onFuture: { station, cell in
                guard let channel = channel(station.id), let programme = programme(station.id, start: cell.start) else { return }
                if programme.isOnNow(atMs: nowMs) { join(channel) } else { openLater(programme) }
            },
            restoreChannelId: state.guidePosition.channelId,
            restoreProgrammeStart: state.guidePosition.programmeStart,
            restoreChannelHeader: state.guidePosition.header,
            restoreAnchorTime: state.guidePosition.anchor,
            onFocus: { station, cell, header, anchor in
                state.guidePosition = .init(channelId: station.id, programmeStart: cell?.start, header: header, anchor: anchor)
                state.heldChannelId = station.id
            },
            onTopBoundary: { _ in allowed = false; onTop() },
            restoreRequest: focusRequest,
            restoreAllowed: allowed,
            onFocusOwnershipChanged: { allowed = $0 },
            paging: LiveTvGuidePaging(
                canEarlier: schedule.canPage(by: -1, now: now), canLater: schedule.canPage(by: 1, now: now),
                earlier: { Task { await schedule.page(by: -1, now: now, ids: ids) } },
                now: { Task { await schedule.returnToNow(now, ids: ids) } },
                later: { Task { await schedule.page(by: 1, now: now, ids: ids) } },
                followsNow: schedule.followsNow,
                day: Date(timeIntervalSince1970: TimeInterval(schedule.start)).formatted(.dateTime.weekday(.wide).day().month(.wide))),
            encore: true,
            cellTitle: { id, cell in state.titles[programme(id, start: cell.start)?.itemId]?.guideName },
            emptyCell: { station in
                guard let channel = channel(station.id) else { return nil }
                let status = EncoreChannelStatus(channel, programme: EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: nowMs))
                return (status.words ?? "No programme information", status.joinable ? "Watch \(channel.name)" : nil)
            },
            openCell: state.panel.flatMap { if case .later(let programme) = $0 { (programme.channelId, Int(programme.startsAtMs / 1_000)) } else { nil } }
        )
        .frame(maxHeight: rows.map { EncoreLiveMetrics.guideGridHeight(rows: $0) } ?? .infinity)
        .onChange(of: focusRequest, initial: true) { _, request in if request > 0 { allowed = true } }
        .onChange(of: controller.programmes, initial: true) { _, programmes in schedule.merge(programmes) }
        .task(id: "\(LiveTvGridMetrics.window(now: now).start)#\(ids.joined(separator: ","))") { await schedule.follow(now, ids: ids) }
        // The guide draws no artwork, so it asks only about the programme in focus.
        .task(id: focused?.itemId) { await state.titles.hold(focused) }
    }

    private var focused: LibraryChannelProgramme? {
        guard let id = state.guidePosition.channelId, let start = state.guidePosition.programmeStart else { return nil }
        return programme(id, start: start)
    }

    private func channel(_ id: String) -> LibraryChannel? { channels.first { $0.id == id } }
    private func programme(_ channelId: String, start: Int) -> LibraryChannelProgramme? {
        schedule.programmes.first { $0.channelId == channelId && Int($0.startsAtMs / 1_000) == start }
    }
}

/// Where the programme is. It takes focus to show the time and nothing else.
struct EncoreChannelBar: View {
    let programme: LibraryChannelProgramme
    let nowMs: Int64
    @Environment(\.isFocused) private var focused

    var body: some View {
        let progress = EncoreChannelText.progress(programme, nowMs: nowMs)
        HStack(spacing: 24) {
            Text(liveTvTime(Int(programme.startsAtMs / 1_000))).fixedSize()
            LiveTvProgressLine(value: progress, height: focused ? 12 : 8, track: .white.opacity(0.28))
                .overlay {
                    GeometryReader { bar in
                        if focused {
                            Text(liveTvTime(Int(nowMs / 1_000)))
                                .foregroundStyle(MarqueeTVFocus.ink)
                                .padding(.horizontal, 16).padding(.vertical, 6)
                                .background(MarqueeTVFocus.fill, in: Capsule())
                                .fixedSize()
                                .position(x: min(max(bar.size.width * progress, 80), bar.size.width - 80), y: -26)
                        }
                    }
                }
            Text(liveTvTime(Int(programme.endsAtMs / 1_000))).fixedSize()
        }
        .font(.system(size: 25, weight: .semibold))
        .frame(height: 32)
        .remoteNativeFocus(focused)
    }
}

private struct EncoreChannelBarStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { configuration.label }
}

/// A library channel in full screen.
struct EncoreChannelFullScreen: View {
    enum Focus: Hashable { case control(EncoreChannelControl), bar, retry, openTitle }
    static let guideRows = 3

    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @EnvironmentObject private var model: AppModel
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    let pictureInPicture: PictureInPictureController
    let close: () -> Void
    let play: (LibraryChannelProgramme, LibraryChannel) -> Void
    let openTitle: (Int) -> Void

    @State private var now = EncoreChannelsState.nowMs()
    @State private var controlsVisible = true
    @State private var guideOpen = false
    @State private var guideRequest = 0
    @State private var requested: Focus?
    @State private var lastControl = EncoreChannelControl.playPause
    /// The bar is above the row, so the engine would enter on it. It joins in
    /// once the row has had focus.
    @State private var rowEntered = false
    @State private var generation = 0
    @StateObject private var change = EncoreChannelChange()
    @State private var afterPanel: (() -> Void)?
    private let tick = Timer.publish(every: 10, on: .main, in: .common).autoconnect()

    private var failure: EncoreChannelsState.Failure? { state.failure(controller: controller) }
    private var changingTo: LibraryChannel? { change.target }
    private var channel: LibraryChannel? {
        let id = changingTo?.id ?? controller.watching?.id ?? state.heldChannelId
        return controller.channels.first { $0.id == id } ?? controller.watching
    }
    /// The programme that was joined, and before that the one that is on.
    private var programme: LibraryChannelProgramme? {
        guard let channel else { return nil }
        if changingTo == nil, let resolved = controller.resolved, resolved.channelId == channel.id {
            return LibraryChannelProgramme(source: resolved.source, channelId: channel.id, generationId: resolved.generationId,
                                           cycle: resolved.occurrence.cycle, ordinal: resolved.occurrence.ordinal,
                                           startsAtMs: resolved.startsAtMs, endsAtMs: resolved.endsAtMs, itemId: resolved.itemId,
                                           fileId: resolved.fileId, title: controller.title ?? channel.name)
        }
        return EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: now)
    }
    private var next: LibraryChannelProgramme? {
        channel.flatMap { EncoreChannelsState.next($0, in: controller.programmes, afterMs: programme?.endsAtMs ?? now) }
    }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture, pgsOverlay: nil, allowsPictureInPicture: false)
                .ignoresSafeArea()
            if let failure {
                failureSurface(failure)
            } else if guideOpen {
                guide
            } else if controlsVisible {
                overlay
            } else {
                LiveTvRevealSurface(state: inputState, apply: apply, identifier: "channel-player-reveal").ignoresSafeArea()
                if changingTo != nil { banner }
            }
            if controller.busy, failure == nil, !guideOpen { ProgressView().scaleEffect(1.6).tint(.white).allowsHitTesting(false) }
        }
        .liveTvRemoteAdapter(.root, state: inputState, apply: apply)
        .remoteChoicePresentation(isPresented: Binding(get: { state.panel != nil }, set: { if !$0 { state.closePanel() } }),
                                  scope: EncoreChannelsState.panelScope, backdrop: .video, onDismiss: panelClosed) { panel }
        .onReceive(tick) { _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: controller.watching?.id) { _, _ in now = EncoreChannelsState.nowMs(); generation &+= 1 }
        .onChange(of: controller.paused) { _, _ in generation &+= 1 }
        .onChange(of: controller.busy) { _, _ in generation &+= 1 }
        .task(id: generation) {
            if await PlaybackControlAutoHide.afterDelay(while: {
                controlsVisible && !guideOpen && state.panel == nil && failure == nil
                    && !controller.busy && !controller.paused && !controller.systemPaused
            }) { controlsVisible = false }
        }
        .task(id: programme?.itemId) { await state.titles.hold(programme) }
        .onDisappear { change.leave() }
    }

    // MARK: The controls

    private var overlay: some View {
        ZStack(alignment: .bottom) {
            shade
            NativePlaybackFocusRegion(preferred: requested ?? .control(.playPause), requested: requested, changed: { generation &+= 1 }) { focus in
                let title = state.titles[programme?.itemId]
                EncoreChannelOverlay(title: programme.map(state.name) ?? channel?.name ?? "", pills: title?.pills ?? [], message: state.note(controller: controller, nowMs: now),
                                     next: next.map { (Int($0.startsAtMs / 1_000), state.name($0)) }) {
                    status
                } bar: {
                    if let programme {
                        Button {} label: { EncoreChannelBar(programme: programme, nowMs: now) }
                            .buttonStyle(EncoreChannelBarStyle()).focusEffectDisabled()
                            .disabled(!rowEntered)
                            .focused(focus, equals: .bar)
                            .modifier(LiveTvRemoteAdapter(scope: .guide, state: inputState) { _, input in
                                generation &+= 1
                                if EncoreChannelInput.bar(input) { focus.wrappedValue = .control(lastControl) }
                                return true
                            })
                            .accessibilityLabel("Programme progress")
                            .accessibilityValue("\(Int(EncoreChannelText.progress(programme, nowMs: now) * 100)) percent")
                            .accessibilityIdentifier("channel-player-bar")
                    }
                } actions: {
                    buttons(focus)
                }
                .onChange(of: focus.wrappedValue) { _, target in if case .control = target { rowEntered = true } }
                .onDisappear { rowEntered = false }
                .task(id: requested) { await settle(focus, on: requested ?? .control(.playPause)) }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
    }

    /// The row's first write can come before the system will take it, and the
    /// engine then enters on Pause. Asks again until the viewer presses something.
    private func settle(_ focus: FocusState<Focus?>.Binding, on target: Focus) async {
        let revision = navigation.physicalInputRevision
        for _ in 0..<10 {
            do { try await Task.sleep(nanoseconds: 50_000_000) } catch { return }
            guard focus.wrappedValue != target, navigation.physicalInputRevision == revision else { return }
            focus.wrappedValue = target
        }
    }

    private var shade: some View {
        LinearGradient(colors: [.clear, .black.opacity(0.92)], startPoint: .top, endPoint: .bottom)
            .frame(height: EncoreLiveMetrics.surfaceShade).ignoresSafeArea().allowsHitTesting(false)
    }

    private var paused: Bool { controller.paused || controller.systemPaused }

    private var status: some View {
        HStack(spacing: 14) {
            Image(systemName: "rectangle.stack").accessibilityHidden(true)
            Text(channel?.name ?? "").fontWeight(.semibold).accessibilityIdentifier("channel-player-name")
            Text(paused ? "Paused" : "On now").foregroundStyle(.white.opacity(0.7))
        }
        .lineLimit(1)
    }

    private func buttons(_ focus: FocusState<Focus?>.Binding) -> some View {
        let row = EncoreChannelControl.row(controller.resolved?.capabilities, changing: changing)
        return HStack(spacing: 20) {
            ForEach(row, id: \.self) { control in
                Button { press(control) } label: { label(control).opacity(control == .playPause && pauseWaits ? 0.4 : 1) }
                    .focused(focus, equals: .control(control))
                    .modifier(controlInput(control, row: row, focus: focus))
                    .accessibilityIdentifier("channel-player-" + Self.identifier(control))
            }
        }
        .buttonStyle(EncoreLiveActionStyle(height: EncoreLiveMetrics.surfaceActionHeight,
                                           font: .system(size: MarqueeTVMetrics.body, weight: .semibold)))
        .focusEffectDisabled()
    }

    private static func identifier(_ control: EncoreChannelControl) -> String {
        switch control {
        case .playPause: "play"
        case .fromStart: "from-start"
        case .guide, .channels, .more: control.rawValue
        }
    }

    private func label(_ control: EncoreChannelControl) -> some View {
        switch control {
        case .playPause: Label(paused ? "Resume live" : "Pause", systemImage: paused ? "play.fill" : "pause.fill")
        case .fromStart: Label("Watch from start", systemImage: "arrow.counterclockwise")
        case .guide: Label("Guide", systemImage: "rectangle.grid.3x2")
        case .channels: Label("Channels", systemImage: "tv")
        case .more: Label("More", systemImage: "ellipsis")
        }
    }

    private func press(_ control: EncoreChannelControl) {
        generation &+= 1
        switch control {
        case .playPause: togglePause()
        case .fromStart: if let programme, let channel { play(programme, channel) }
        case .guide: openGuide()
        case .channels: state.showing = .onNow; close()
        case .more: state.open(.more, navigation: navigation)
        }
    }

    /// Left and Right along the row, Up to the bar. The press is judged from
    /// the button that received it; focus may already name its neighbour.
    private func controlInput(_ control: EncoreChannelControl, row: [EncoreChannelControl],
                              focus: FocusState<Focus?>.Binding) -> LiveTvRemoteAdapter {
        LiveTvRemoteAdapter(scope: .controls, state: inputState) { outcome, input in
            generation &+= 1
            let at = row.firstIndex(of: control) ?? 0
            switch input {
            case .left: focus.wrappedValue = .control(row[max(0, at - 1)])
            case .right: focus.wrappedValue = .control(row[min(row.count - 1, at + 1)])
            case .up: if programme != nil { lastControl = control; focus.wrappedValue = .bar }
            case .down: focus.wrappedValue = .control(control)
            default: return apply(outcome, input)
            }
            return true
        }
    }

    private func inputState() -> LiveTvInputState {
        if state.panel != nil { return .menu }
        if failure != nil { return .fullscreenHidden }
        if guideOpen { return .temporaryGuide }
        return controlsVisible ? .fullscreenControls : .fullscreenHidden
    }

    private func apply(_ outcome: LiveTvInputOutcome, _ input: LiveTvContractInput) -> Bool {
        generation &+= 1
        if inputState() == .fullscreenHidden, failure == nil, case .step(let delta) = EncoreChannelInput.hidden(input) {
            step(delta)
            return true
        }
        switch outcome {
        case .reveal: requested = .control(.playPause); controlsVisible = true
        case .hide: controlsVisible = false
        case .toggleChrome: controlsVisible.toggle()
        case .closePanel: closeGuide()
        case .returnBrowser: close()
        case .togglePlay: togglePause()
        default: return false
        }
        return true
    }

    // MARK: Changing channel

    private func step(_ delta: Int) {
        guard let target = EncoreChannelInput.channel(from: channel?.id, by: delta, among: state.shown(controller.channels),
                                                      programmes: controller.programmes, nowMs: now) else { return }
        state.heldChannelId = target.id
        change.step(to: target, playing: playing, join: watch)
    }

    private func join(_ target: LibraryChannel) {
        state.heldChannelId = target.id
        change.select(target, playing: playing, join: watch)
    }

    private var playing: String? {
        EncoreChannelChange.playing(watching: controller.watching?.id, busy: controller.busy, failed: failure != nil)
    }
    private var changing: Bool { change.waits(watching: controller.watching?.id) }
    private var pauseWaits: Bool { change.pauseWaits(watching: controller.watching?.id, busy: controller.busy) }

    /// Pause is about the picture, which while the channel changes is another's.
    private func togglePause() { if !pauseWaits { Task { await controller.togglePause() } } }

    private func watch(_ target: LibraryChannel) async { await state.watch(target, controller: controller) }

    private var banner: some View {
        ZStack(alignment: .bottomLeading) {
            shade
            VStack(alignment: .leading, spacing: 8) {
                status.font(.system(size: MarqueeTVMetrics.body, weight: .medium))
                Text(programme.map(state.name) ?? channel?.name ?? "").font(.system(size: 64, weight: .bold)).lineLimit(1).minimumScaleFactor(0.7)
            }
            .foregroundStyle(.white)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("channel-player-changing")
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
        .allowsHitTesting(false)
    }

    // MARK: The guide over the picture

    private func openGuide() {
        state.guidePosition = .init(channelId: channel?.id, programmeStart: programme.map { Int($0.startsAtMs / 1_000) }, anchor: Int(now / 1_000))
        Task { await state.schedule.returnToNow(Int(now / 1_000), ids: controller.channels.map(\.id)) }
        guideOpen = true
        guideRequest &+= 1
    }

    private func closeGuide() {
        guard guideOpen else { return }
        requested = .control(.guide)
        guideOpen = false
        controlsVisible = true
    }

    private var guide: some View {
        GeometryReader { geometry in
            VStack {
                Spacer()
                VStack(alignment: .leading, spacing: 10) {
                    Text([channel?.name, programme.map(state.name)].compactMap { $0 }.joined(separator: " · "))
                        .font(.system(size: MarqueeTVMetrics.body, weight: .semibold)).foregroundStyle(Palette.onBg).lineLimit(1)
                    EncoreChannelsGuide(state: state, controller: controller, nowMs: now, width: geometry.size.width, rows: Self.guideRows,
                                        focusRequest: guideRequest,
                                        join: { channel in
                                            closeGuide()
                                            requested = .control(.playPause)
                                            join(channel)
                                        },
                                        openLater: { state.open(.later($0), navigation: navigation) }, onTop: { guideRequest &+= 1 })
                }
                .padding(.vertical, 20)
                .frame(height: EncoreLiveMetrics.guideOverPictureHeight(rows: Self.guideRows))
                .background(Palette.bg.opacity(0.86))
            }
        }
    }

    // MARK: A programme that cannot play

    private func failureSurface(_ failure: EncoreChannelsState.Failure) -> some View {
        NativePlaybackFocusRegion(preferred: Focus.retry, requested: requested, changed: {}) { focus in
            EncoreChannelFailureMessage(title: failure.title, detail: state.failureDetail(failure, controller: controller, nowMs: now)) {
                Button { requested = nil; controlsVisible = true; join(failure.channel) } label: { Label("Try again", systemImage: "arrow.clockwise") }
                    .encoreLiveAction().focused(focus, equals: .retry).accessibilityIdentifier("channel-player-retry")
                if let itemId = failure.itemId {
                    Button("Open \(failure.title)") { openTitle(itemId) }
                        .encoreLiveAction().focused(focus, equals: .openTitle).accessibilityIdentifier("channel-player-open-title")
                }
            }
        }
        .ignoresSafeArea()
    }

    // MARK: Panels

    @ViewBuilder private var panel: some View {
        EncoreChannelsPanel(state: state, controller: controller, nowMs: now, fullscreen: true, changingTo: changingTo, after: { afterPanel = $0 },
                            play: play, watch: { channel in closeGuide(); requested = .control(.playPause); join(channel) },
                            openTitle: openTitle, stop: close, report: report)
    }

    private func panelClosed() {
        if let next = afterPanel { afterPanel = nil; next(); return }
        returnFocus()
    }

    private func returnFocus() {
        if guideOpen { guideRequest &+= 1; return }
        requested = nil
        Task { await Task.yield(); requested = .control(.more) }
    }

    private func report() {
        DiagnosticReportModel.shared.open(category: "playback", owner: "channel-player")
        DiagnosticReportModel.shared.prepareFocusReturn = {
            let revision = navigation.physicalInputRevision
            return { if navigation.physicalInputRevision == revision, !navigation.hasOwnedModal { returnFocus() } }
        }
    }
}

/// Every side panel Channels opens, over the page or over the picture.
struct EncoreChannelsPanel: View {
    @EnvironmentObject private var model: AppModel
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    let nowMs: Int64
    let fullscreen: Bool
    /// The channel full screen names while it changes, which is then what Favorite is about.
    var changingTo: LibraryChannel?
    /// Runs once the panel has gone: a player or a page cannot open under it.
    let after: (@escaping () -> Void) -> Void
    let play: (LibraryChannelProgramme, LibraryChannel) -> Void
    let watch: (LibraryChannel) -> Void
    let openTitle: (Int) -> Void
    let stop: () -> Void
    let report: () -> Void

    var body: some View {
        switch state.panel ?? state.lastPanel {
        case .view: RemoteChoicePanel(scope: EncoreChannelsState.panelScope, title: "View", choices: EncoreChannelsState.Showing.allCases.map { view in
            RemoteChoice(id: view.rawValue, label: view.label, selected: state.showing == view) { state.showing = view }
        })
        case .more: RemoteChoicePanel(scope: EncoreChannelsState.panelScope, title: "More", choices: more)
        case .later(let programme):
            EncoreChannelLaterPanel(state: state, controller: controller, programme: programme, nowMs: nowMs, after: after,
                                    play: play, watch: watch, openTitle: openTitle)
        case nil: EmptyView()
        }
    }

    private var more: [RemoteChoice] {
        var choices: [RemoteChoice] = []
        if let watching = controller.watching {
            let section = "This channel"
            if fullscreen, let channel = controller.channels.first(where: { $0.id == (changingTo ?? watching).id }) {
                choices.append(RemoteChoice(id: "favorite", label: "Favorite", selected: false, section: section, value: channel.favourite ? "On" : "Off") {
                    Task { await controller.setFavourite(channel) }
                })
            }
            if (changingTo ?? watching).id == watching.id, let itemId = controller.resolved?.itemId {
                let name = state.titles[itemId]?.name ?? controller.title ?? "this title"
                choices.append(RemoteChoice(id: "open", label: "Open \(name)", selected: false, section: section) { after { openTitle(itemId) } })
            }
            choices.append(RemoteChoice(id: "stop", label: "Stop watching", selected: false, section: section) {
                after { Task { await state.stop(controller: controller) }; stop() }
            })
        }
        if !fullscreen {
            choices.append(RemoteChoice(id: "refresh", label: "Refresh channels", selected: false, section: "Channel list") {
                state.titles.refresh()
                Task { await controller.refresh() }
            })
        }
        choices.append(RemoteChoice(id: "report", label: "Report a problem", selected: false, section: "Help") { after(report) })
        return choices
    }
}
#endif

import SwiftUI

// Encore's Channels on iPhone and iPad, from Live TV's touch parts.
// `LibraryChannelsView` keeps the players, the editor and the app's comings
// and goings; `LibraryChannelPlayerController` keeps every playback path.

/// What can be done with one channel beyond the page's own buttons: More under
/// the picture, and a held row.
struct EncoreChannelMenu {
    var channel: LibraryChannel
    /// It is the one playing.
    var watching = false
    /// It is on its way to the picture.
    var joining = false
    var joinable = false
    /// The name of what is on it, where that can be opened.
    var onNow: String? = nil
    /// What is on can be played from its beginning.
    var startsOver = true
    var fullscreen = false
    /// The page draws no heading, so nor its star, nor always New channel.
    var unheaded = false
    var favouritesOnly = false
    var muted = false
    var pictureInPicture = false
    /// Set where the page has no On now | Guide switch of its own: whether the
    /// guide is the view open now.
    var guideOpen: Bool? = nil

    struct Actions {
        var watch: () -> Void = {}
        var fromStart: () -> Void = {}
        var favourite: () -> Void = {}
        var open: () -> Void = {}
        var edit: () -> Void = {}
        var stop: () -> Void = {}
        var mute: () -> Void = {}
        var pictureInPicture: () -> Void = {}
        var favouritesOnly: () -> Void = {}
        var refresh: () -> Void = {}
        var report: () -> Void = {}
        var toggleGuide: () -> Void = {}
        var newChannel: () -> Void = {}
    }

    func choices(_ actions: Actions, subtitles: [RemoteChoice] = []) -> [RemoteChoice] {
        var list: [RemoteChoice] = []
        func add(_ id: String, _ label: String, detail: String? = nil, section: String? = nil, _ choose: @escaping () -> Void) {
            list.append(RemoteChoice(id: id, label: label, selected: false, detail: detail, section: section, choose: choose))
        }
        let section = "This channel"
        if watching {
            add("mute", muted ? "Unmute" : "Mute", section: section, actions.mute)
            if pictureInPicture { add("pip", "Picture in picture", section: section, actions.pictureInPicture) }
        } else if joinable, !joining {
            add("watch", "Watch", section: section, actions.watch)
        }
        if joinable, startsOver, let onNow { add("from-start", "Watch from start", detail: onNow, section: section, actions.fromStart) }
        add("favorite", channel.favourite ? "Remove from favorites" : "Add to favorites", section: section, actions.favourite)
        if let onNow { add("open", "Open \(onNow)", section: section, actions.open) }
        if channel.canEdit == true { add("edit", "Edit channel", section: section, actions.edit) }
        if watching || joining { add("stop", "Stop watching", section: section, actions.stop) }
        list += subtitles
        if !fullscreen {
            if let guideOpen { add("guide", guideOpen ? "On now" : "Channel guide", section: "Channel list", actions.toggleGuide) }
            if unheaded {
                add("favorites-only", favouritesOnly ? "Show every channel" : "Favorites only", section: "Channel list", actions.favouritesOnly)
                add("new", "New channel", section: "Channel list", actions.newChannel)
            }
            add("refresh", "Refresh channels", section: "Channel list", actions.refresh)
        }
        add("report", "Report a problem", section: "Help", actions.report)
        return list
    }
}

#if os(iOS)
/// The subtitle tracks the channel's stream carries, for Captions and More.
/// Nothing is offered where it carries none.
@MainActor
func encoreChannelSubtitleChoices(_ captions: LiveTvCaptions) -> [RemoteChoice] {
    guard !captions.choices.isEmpty else { return [] }
    let tracks: [(String, String, LiveTvCaptions.Selection)] =
        [("auto", "Automatic", .automatic), ("off", "Off", .off)] + captions.choices.map { ("\($0.id)", $0.label, .track($0.id)) }
    return tracks.map { id, label, selection in
        RemoteChoice(id: "subtitles-" + id, label: label, selected: captions.selection == selection, section: "Subtitles",
                     choose: captions.makeSelectionAction(selection))
    }
}

/// What the page and full screen both need to run More.
struct EncoreChannelTouchPlayer {
    let pictureInPicture: PictureInPictureController
    let captions: LiveTvCaptions
    let muted: Bool
    let toggleMute: () -> Void
    let watchFromStart: (LibraryChannelProgramme, LibraryChannel) -> Void
    let openTitle: (Int) -> Void
    let edit: (LibraryChannel) -> Void
}

/// A playing channel's controls, on the page and over the picture. While
/// another is being joined the ones about the picture wait; Stop never does.
@MainActor
func encoreChannelControls(id: String, remote: String, state: EncoreChannelsState, controller: LibraryChannelPlayerController,
                           captions: LiveTvCaptions, player: EncoreChannelTouchPlayer, nowMs: Int64,
                           openCaptions: @escaping () -> Void, fullScreen: @escaping () -> Void, more: EncoreTouchControl) -> EncoreTouchControls {
    func control(_ name: String, _ label: String, short: String? = nil, _ symbol: String, hint: String? = nil, waiting: Bool = false,
                 action: @escaping () -> Void) -> EncoreTouchControl {
        EncoreTouchControl(label: label, short: short, symbol: symbol, id: id + name, hint: hint, remote: .init(key: remote + name, managesFocus: false),
                           waiting: waiting, action: action)
    }
    let paused = controller.paused || controller.systemPaused
    let channel = state.joining ?? controller.watching
    let programme = channel.flatMap { encoreChannelProgramme($0, controller: controller, nowMs: nowMs) }
    var fromStart: EncoreTouchControl?
    if let channel, let programme, controller.resolved?.capabilities.watchFromStart != false {
        fromStart = control("from-start", "From start", "arrow.counterclockwise", waiting: controller.busy) { player.watchFromStart(programme, channel) }
    }
    return EncoreTouchControls(
        pause: control("play", paused ? "Resume live" : "Pause", short: paused ? "Resume" : nil, paused ? "play.fill" : "pause.fill", waiting: controller.busy) {
            Task { await controller.togglePause() }
        },
        stop: control("stop", "Stop", "stop.fill", hint: "Ends the channel") { Task { await state.stopWatching(controller: controller) } },
        mute: control("mute", player.muted ? "Unmute" : "Mute", player.muted ? "speaker.slash" : "speaker.wave.2", action: player.toggleMute),
        captions: captions.choices.isEmpty ? nil : control("captions", "Captions", "captions.bubble", action: openCaptions),
        fullScreen: control("full", "Full screen", "arrow.up.left.and.arrow.down.right", waiting: controller.watching == nil, action: fullScreen),
        more: more, extra: fromStart)
}

/// The programme a channel is showing: the one that was joined, or the one the
/// schedule has on now.
@MainActor
func encoreChannelProgramme(_ channel: LibraryChannel, controller: LibraryChannelPlayerController, nowMs: Int64) -> LibraryChannelProgramme? {
    if let resolved = controller.resolved, resolved.channelId == channel.id, controller.watching?.id == channel.id {
        return LibraryChannelProgramme(source: resolved.source, channelId: channel.id, generationId: resolved.generationId,
                                       cycle: resolved.occurrence.cycle, ordinal: resolved.occurrence.ordinal,
                                       startsAtMs: resolved.startsAtMs, endsAtMs: resolved.endsAtMs, itemId: resolved.itemId,
                                       fileId: resolved.fileId, title: controller.title ?? channel.name)
    }
    return EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: nowMs)
}

struct EncoreChannelsTouchPage: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    @ObservedObject var captions: LiveTvCaptions
    @ObservedObject var pictureInPicture: PictureInPictureController
    @Binding var fullscreen: Bool
    let player: EncoreChannelTouchPlayer
    /// Inside Live TV, whose own views already say On now and Guide.
    let embedded: Bool
    /// Live TV's views, where the page is one of them.
    let switcher: AnyView?
    let newChannel: () -> Void

    /// Live TV's own choice: one preference for the device.
    @AppStorage(EncoreLiveGuideSize.expandedKey) private var expanded = false
    @State private var now = EncoreChannelsState.nowMs()
    @State private var pageSize = CGSize.zero
    @State private var menuChannel: String?
    @State private var afterPanel: (() -> Void)?
    private let tick = Timer.publish(every: 10, on: .main, in: .common).autoconnect()

    private var wide: Bool { horizontalSizeClass == .regular }
    private var channels: [LibraryChannel] { state.shown(controller.channels) }
    private var phase: EncoreChannelsState.Phase {
        EncoreChannelsState.phase(loaded: state.loaded, channels: controller.channels.count, message: controller.message)
    }
    private var guideOpen: Bool { state.showing == .guide }
    private var failure: EncoreChannelsState.Failure? { state.failure(controller: controller) }

    /// As the server last described it.
    private func fresh(_ channel: LibraryChannel?) -> LibraryChannel? {
        channel.map { channel in controller.channels.first { $0.id == channel.id } ?? channel }
    }

    /// The channel in the picture's place: the one that would not play, the one
    /// on its way there, or the one that is there.
    private var current: LibraryChannel? { fresh(failure?.channel ?? state.joining ?? controller.watching) }

    private var stopped: (channel: LibraryChannel, at: Int)? {
        guard let stopped = state.stopped, let channel = controller.channels.first(where: { $0.id == stopped.channelId }) else { return nil }
        return (channel, stopped.at)
    }

    /// The channel Watch and More are about while nothing plays.
    private var offered: LibraryChannel? {
        stopped?.channel ?? channels.first { $0.id == state.heldChannelId } ?? channels.first { status($0).joinable }
            ?? channels.first ?? controller.channels.first
    }

    /// The page keeps the picture's place from the press that starts a channel.
    private var holdsPicture: Bool { current != nil || controller.busy }

    /// A phone on its side, and an iPad's window with no more height than that.
    private func isSideways(_ page: CGSize) -> Bool {
        holdsPicture && EncoreLiveTouchMetrics.beside(page) && (!wide || EncoreLiveTouchMetrics.low(page))
    }
    /// The heading holds the star; without it, More offers what the star does.
    private var headed: Bool { wide && !isSideways(pageSize) }
    private func content(of page: CGSize) -> CGSize { CGSize(width: page.width - 2 * EncoreMetrics.widePageMargin, height: page.height) }
    /// A programme is read beside the picture where there is a column for it.
    private var readsBeside: Bool { headed && holdsPicture && !expanded && EncoreLiveTouchMetrics.beside(content(of: pageSize)) }
    /// Full screen with nothing in it and nothing on its way.
    private var emptyFullScreen: Bool { fullscreen && controller.watching == nil && state.joining == nil }

    private func onNow(_ channel: LibraryChannel) -> LibraryChannelProgramme? {
        EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: now)
    }
    private func status(_ channel: LibraryChannel) -> EncoreChannelStatus { EncoreChannelStatus(channel, programme: onNow(channel)) }
    private func programme(_ channel: LibraryChannel) -> LibraryChannelProgramme? {
        encoreChannelProgramme(channel, controller: controller, nowMs: now)
    }

    var body: some View {
        GeometryReader { geometry in
            Group {
                if phase != .ready { notReady(width: geometry.size.width) }
                else if isSideways(geometry.size) { sideways(in: geometry.size) }
                else if wide { tablet(in: geometry.size) }
                else { phone(low: EncoreLiveTouchMetrics.low(geometry.size)) }
            }
            .frame(width: geometry.size.width, height: geometry.size.height, alignment: .top)
            .onChange(of: geometry.size, initial: true) { _, size in pageSize = size }
        }
        .background(Palette.bg)
        .onReceive(tick) { _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: controller.watching?.id) { _, _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: emptyFullScreen, initial: true) { _, empty in if empty { fullscreen = false } }
        .onChange(of: controller.programmes) { _, _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: current?.id) { _, _ in state.reading = nil }
        .onChange(of: state.reading) { _, programme in
            guard let programme, !readsBeside else { return }
            state.reading = nil
            open(.later(programme))
        }
        .onChange(of: readsBeside) { _, beside in if !beside { state.reading = nil } }
        .onChange(of: controller.channels.map(\.id)) { _, ids in
            if let reading = state.reading, !ids.contains(reading.channelId) { state.reading = nil }
        }
        .onChange(of: failure) { _, failure in if failure != nil { fullscreen = false } }
        .onChange(of: controller.problem) { _, problem in state.adoptFailedJoin(problem, controller: controller) }
        .onChange(of: controller.busy) { _, busy in state.joinStarted(busy) }
        .task(id: current.flatMap(programme)?.itemId) { await state.titles.hold(current.flatMap(programme)) }
        .task(id: failure?.itemId) {
            if let failure { await state.titles.hold(controller.programmes.first { $0.itemId == failure.itemId }) }
        }
        .remoteChoicePresentation(isPresented: Binding(get: { state.panel != nil && !fullscreen }, set: { if !$0 { state.closePanel() } }),
                                  scope: EncoreChannelsState.panelScope, onDismiss: panelClosed) { panel }
    }

    // MARK: The page at each size

    private func phone(low: Bool) -> some View {
        VStack(spacing: 0) {
            if holdsPicture { phonePicture(strip: expanded) }
            // On its side the list needs the room more than an offer it makes itself.
            else if !low || stopped != nil { nothingPlaying.pageMargin().padding(.top, 8) }
            views.pageMargin().padding(.vertical, 10)
            phoneContent(size: size)
        }
    }

    /// A phone on its side: under the picture there is no room for a list.
    private func sideways(in page: CGSize) -> some View {
        HStack(alignment: .top, spacing: 16) {
            phonePicture(strip: false).frame(width: EncoreLiveTouchMetrics.sidewaysPicture(in: page))
            VStack(spacing: 10) {
                views
                phoneContent(size: nil)
            }
        }
    }

    private func tablet(in size: CGSize) -> some View {
        VStack(spacing: 20) {
            heading(width: size.width)
            VStack(spacing: 16) {
                if holdsPicture { stage(in: content(of: size), reading: readsBeside ? state.reading : nil) } else { nothingPlaying }
                if guideOpen {
                    EncoreTouchPanel(title: "Guide", size: self.size) { guideTools(hours: true) } content: { guide }
                } else {
                    EncoreTouchPanel(title: "On now", size: self.size) {
                        Text(liveTvTime(Int(now / 1_000))).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
                    } content: { list(margin: 0).padding(.trailing, 12) }
                }
            }
            .animation(.easeInOut(duration: 0.25), value: expanded)
        }
        .pageMargin()
        .padding(.top, 8)
    }

    private func heading(width: CGFloat) -> some View {
        EncoreTouchTabletHeader(title: embedded ? "Live TV" : "Channels", width: width) { count } switcher: { views } tools: {
            if phase == .ready {
                EncoreTouchFavouritesButton(on: $state.favouritesOnly, id: "channels-favorites")
                newChannelButton(words: true)
                more.button(EncoreLiveTouchActionStyle(round: true, height: 44))
            }
        }
    }

    @ViewBuilder private func phoneContent(size: EncoreLiveGuideSize?) -> some View {
        if guideOpen {
            VStack(alignment: .leading, spacing: 4) {
                EncoreLiveGuideBar(title: nil, size: size) { guideTools(hours: false); phoneTools(sized: size != nil) }.pageMargin()
                guide.padding(.leading, EncoreMetrics.pageMargin)
            }
        } else {
            VStack(spacing: 0) {
                EncoreLiveGuideBar(title: "On now", size: size) { phoneTools(sized: size != nil) }.pageMargin()
                // The raised row reaches past the margin; its text keeps it.
                list(margin: EncoreMetrics.pageMargin - 12)
            }
        }
    }

    /// What a phone has no heading for. Beside the size button the bar has room
    /// for a glyph at most, and none next to the time steps: New channel is
    /// under More as well.
    @ViewBuilder private func phoneTools(sized: Bool) -> some View {
        if sized {
            if !guideOpen { newChannelButton(words: false) }
        } else {
            HStack(spacing: 8) {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { count.font(.system(size: 13)).foregroundStyle(Palette.muted).fixedSize(); Spacer(minLength: 0); newChannelButton(words: true) }
                    newChannelButton(words: true)
                    newChannelButton(words: false)
                }
                // With a picture, More is beside its other controls.
                if !holdsPicture { more.button(EncoreLiveTouchActionStyle(round: true, height: 44)) }
            }
            .layoutPriority(1)
        }
    }

    private var size: EncoreLiveGuideSize? {
        holdsPicture ? .page(expanded: $expanded, guide: guideOpen, remote: remote("guide-size")) : nil
    }

    // MARK: The picture

    /// The channel being watched, or the artwork of the one on its way.
    @ViewBuilder private func surface(strip: Bool) -> some View {
        if let failure {
            if strip {
                Image(systemName: "exclamationmark.triangle").font(.system(size: 24, weight: .medium)).foregroundStyle(.white)
                    .frame(maxWidth: .infinity, maxHeight: .infinity).background(.black).accessibilityHidden(true)
            } else {
                EncoreChannelFailureMessage(title: failure.title, detail: failureDetail(failure)) { EmptyView() }
            }
        } else {
            ZStack {
                if controller.watching != nil {
                    Color.black
                    if !fullscreen {
                        PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture, pgsOverlay: nil, allowsPictureInPicture: true)
                    }
                } else {
                    Palette.surface
                    if let backdrop = state.titles[current.flatMap(programme)?.itemId]?.backdrop {
                        Color.clear.overlay { AuthImage(path: backdrop, targetSize: CGSize(width: 800, height: 450)).id(backdrop) }.clipped()
                    }
                }
                if controller.busy { ProgressView().tint(.white).accessibilityLabel("Joining the channel") }
            }
        }
    }

    private func phonePicture(strip: Bool) -> some View {
        let playing = playing(strip: strip)
        return EncoreTouchPhonePicture(
            strip: strip, caption: failure != nil && !strip ? nil : (playing.title, playing.stripLine), badge: badge, captionId: "channel-caption",
            // A failure's reason is all the strip has to say.
            wraps: failure != nil,
            openFullScreen: enterFullScreen
        ) { surface(strip: strip) } actions: { actions(.phone) }
    }

    private func stage(in page: CGSize, reading: LibraryChannelProgramme?) -> some View {
        let playing = playing(strip: expanded)
        return EncoreTouchStage(page: page, strip: expanded, playing: playing, badge: badge, name: "channel", openFullScreen: enterFullScreen) {
            surface(strip: expanded)
        } details: {
            if let reading { later(reading) } else { EncoreTouchPlayingDetails(playing: playing) { EmptyView() } }
        } actions: { actions($0) }
    }

    private var badge: EncoreLiveTouchBadge? {
        controller.watching != nil && failure == nil ? EncoreLiveTouchBadge(paused: controller.paused || controller.systemPaused, words: "ON NOW") : nil
    }

    private func failureDetail(_ failure: EncoreChannelsState.Failure) -> String {
        state.failureDetail(failure, controller: controller, nowMs: now)
    }

    private func playing(strip: Bool) -> EncoreTouchPlaying {
        if let failure {
            return EncoreTouchPlaying(state: "Not playing", station: failure.channel.name, title: strip ? "Couldn't play \(failure.title)" : failure.title,
                                      line: failure.channel.name, stripLine: failureDetail(failure))
        }
        let channel = current, programme = channel.flatMap(programme), title = state.titles[programme?.itemId]
        let left = programme.flatMap { EncoreChannelText.timeLeft(endsAtMs: $0.endsAtMs, nowMs: now) }
        let times = programme.map(EncoreChannelText.times), note = state.note(controller: controller, nowMs: now)
        let next = channel.flatMap { EncoreChannelsState.next($0, in: controller.programmes, afterMs: programme?.endsAtMs ?? now) }
        // A note takes the times' place: it says what is happening to them.
        let facts = note ?? [times, title?.facts].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
        return EncoreTouchPlaying(
            state: controller.busy ? "Joining" : "On now", station: channel?.name,
            title: programme.map(state.name) ?? channel?.name ?? "Channels", facts: facts,
            line: [channel?.name, facts].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "),
            stripLine: note ?? [channel?.name, times, left].compactMap { $0 }.joined(separator: " · "),
            progress: programme.map { EncoreChannelText.progress($0, nowMs: now) }, left: left,
            synopsis: title?.item.overview, next: next.map { (Int($0.startsAtMs / 1_000), state.name($0)) })
    }

    /// A programme that is not on now, in the place of what is.
    @ViewBuilder private func later(_ programme: LibraryChannelProgramme) -> some View {
        if let channel = controller.channels.first(where: { $0.id == programme.channelId }) {
            let title = state.titles[programme.itemId], onNow = onNow(channel)
            EncoreTouchReading(
                state: programme.startsAtMs > now ? "Upcoming" : programme.isOnNow(atMs: now) ? "On now" : "Previously", station: channel.name,
                title: state.name(programme),
                facts: [EncoreChannelText.times(programme), title?.facts].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "),
                back: EncoreTouchControl(label: "What's playing", symbol: "", id: "channel-show-playing", remote: remote("show-playing")) { state.reading = nil }
            ) {
                ForEach(EncoreChannelText.laterChoices(
                    name: state.name(programme), channel: channel, onNow: channel.enabled ? onNow.map(state.name) : nil, left: nil, library: nil,
                    playable: title?.fileMissing != true, play: { player.watchFromStart(programme, channel) }, watch: { watch(channel) },
                    open: { player.openTitle(programme.itemId) })) { choice in
                    EncoreTouchControl(label: choice.label, symbol: choice.id == "open" ? "info.circle" : "play.fill", id: "channel-later-" + choice.id,
                                       remote: remote("later-" + choice.id), action: choice.choose)
                        .button(EncoreLiveTouchActionStyle(truncates: true, height: 44))
                }
            } extra: {
                if let overview = title?.item.overview {
                    Text(overview).font(.system(size: 15)).foregroundStyle(Palette.onBg).fixedSize(horizontal: false, vertical: true)
                }
            }
            .task(id: programme.itemId) { await state.titles.hold(programme) }
        }
    }

    /// In the picture's place once nothing plays.
    private var nothingPlaying: some View {
        let channel = offered.flatMap { status($0).joinable ? $0 : nil }
        let again = stopped != nil && channel?.id == stopped?.channel.id
        let hint = "Choose any channel below to watch."
        let line: String = if let stopped {
            [EncoreLiveLast.stopped(stopped.channel.name, at: stopped.at), wide ? hint : nil].compactMap { $0 }.joined(separator: " ")
        } else if let channel, let programme = onNow(channel) {
            "\(state.name(programme)) is on \(channel.name)."
        } else { hint }
        return EncoreTouchNothingPlaying(line: line, name: "channel") {
            if let channel {
                let label = again ? "Watch \(channel.name) again" : "Watch \(channel.name)"
                // A channel's name is as long as its maker liked; a long one is in the line already.
                let short = !wide || channel.name.count > 28
                Button { watch(channel) } label: { Label(short ? (again ? "Watch again" : "Watch") : label, systemImage: "play.fill") }
                .buttonStyle(EncoreLiveTouchActionStyle(primary: true))
                .layoutPriority(1)
                .accessibilityLabel(label)
                .accessibilityIdentifier("channel-watch")
                .remoteControl("channels:channel-watch", label: label, managesFocus: false) { watch(channel) }
            }
        }
    }

    // MARK: The controls

    private func remote(_ key: String) -> EncoreTouchControl.Remote { .init(key: "channels:" + key, managesFocus: false) }

    private func control(_ id: String, _ label: String, _ symbol: String, waiting: Bool = false, action: @escaping () -> Void) -> EncoreTouchControl {
        EncoreTouchControl(label: label, symbol: symbol, id: id, remote: remote(id), waiting: waiting, action: action)
    }

    private var more: EncoreTouchControl { control("channel-more", "More", "ellipsis") { if let channel = current ?? offered { openMore(channel) } } }

    private var controls: EncoreTouchControls {
        encoreChannelControls(id: "channel-", remote: "channels:channel-", state: state, controller: controller, captions: captions, player: player, nowMs: now,
                              openCaptions: { open(.captions) }, fullScreen: enterFullScreen, more: more)
    }

    /// The playing channel's, or what can be done about one that would not play.
    @ViewBuilder private func actions(_ place: EncoreTouchPlace) -> some View {
        if let failure {
            let retry = control("channel-retry", "Try again", "arrow.clockwise") { Task { await state.watch(failure.channel, controller: controller) } }
                .button(EncoreLiveTouchActionStyle(primary: true))
            let open = failure.itemId.map { itemId in
                control("channel-open-title", "Open \(failure.title)", "info.circle") { player.openTitle(itemId) }
            }
            switch place {
            case .phone:
                let more = more.button(EncoreLiveTouchActionStyle(round: true))
                let open = open?.button(EncoreLiveTouchActionStyle(fill: true))
                ViewThatFits(in: .horizontal) {
                    // The name takes what is left, if that is enough to say anything.
                    HStack(spacing: 8) { retry; open.frame(idealWidth: 120); more }
                    VStack(spacing: 8) { HStack { retry; Spacer(minLength: 8); more }; open }
                }
            case .strip:
                // The reason beside it needs room as well.
                HStack(spacing: 8) { retry; open?.button(EncoreLiveTouchActionStyle(fill: true)).frame(maxWidth: 220) }
            case .beside, .under:
                let open = open?.button(EncoreLiveTouchActionStyle(truncates: true))
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { retry; open }
                    VStack(alignment: .leading, spacing: 8) { retry; open }
                }
            }
        } else {
            EncoreTouchActions(controls: controls, place: place)
        }
    }

    private func enterFullScreen() { if controller.watching != nil, failure == nil { fullscreen = true } }

    private func openMore(_ channel: LibraryChannel) { menuChannel = channel.id; open(.more) }

    // MARK: Views, count and New channel

    /// Live TV's views, or this page's own two.
    @ViewBuilder private var views: some View {
        if let switcher { switcher } else {
            EncoreLiveTouchSwitcher(selected: LiveTvBrowseView.channels) {
                ForEach(EncoreChannelsState.Showing.allCases, id: \.self) { view in
                    let id = view == .guide ? "channels-view-guide" : "channels-view-on-now"
                    Button(view.label) { state.showing = view }
                        .buttonStyle(EncoreLiveTouchSegmentStyle(active: state.showing == view, compact: !wide))
                        .accessibilityIdentifier(id)
                        .accessibilityAddTraits(state.showing == view ? .isSelected : [])
                        .remoteControl("channels:" + id, label: view.label, managesFocus: false) { state.showing = view }
                }
            }
        }
    }

    @ViewBuilder private var count: some View {
        if phase == .ready {
            Text(EncoreChannelText.status(message: controller.message, busy: controller.busy, channels: channels.count))
                .lineLimit(1).accessibilityIdentifier("channels-count")
        }
    }

    private func newChannelButton(words: Bool) -> some View {
        Button(action: newChannel) {
            Group {
                if words { Label("New channel", systemImage: "plus") } else { Image(systemName: "plus") }
            }
            .font(.system(size: wide ? 14 : 13, weight: .semibold)).lineLimit(1).fixedSize()
            .foregroundStyle(Palette.onBg)
            .padding(.horizontal, wide ? 14 : 11).frame(minWidth: 44, minHeight: 44)
            .background(Palette.surface, in: Capsule())
            .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
        }
        .buttonStyle(.plain)
        .accessibilityLabel("New channel")
        .accessibilityIdentifier("channels-new")
        .remoteControl("channels:new", label: "New channel", managesFocus: false, activate: newChannel)
    }

    // MARK: The list and the guide

    private var noFavourites: some View {
        VStack(spacing: 16) {
            Text("No favorite channels yet").font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.muted)
            Button("Show all channels") { state.favouritesOnly = false }.buttonStyle(EncoreLiveTouchActionStyle())
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder private func list(margin: CGFloat) -> some View {
        if channels.isEmpty { noFavourites } else {
            let inPicture = current?.id
            ScrollView {
                LazyVStack(spacing: 4) {
                    ForEach(channels) { channel in
                        let programme = onNow(channel)
                        Button { watch(channel) } label: {
                            EncoreLiveTouchRow(model: EncoreChannelRowModel(
                                library: channel, programme: programme, title: state.titles[programme?.itemId],
                                nowMs: now, watching: inPicture == channel.id), tile: false)
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("channel-row:" + channel.id)
                        .remoteControl("channels:row:" + channel.id, label: channel.name, managesFocus: false) { watch(channel) }
                        .contextMenu {
                            ForEach(menu(channel)) { choice in
                                Button(choice.label) { choice.choose() }
                            }
                        }
                        .task(id: programme?.itemId) { await state.titles.hold(programme) }
                    }
                }
                .padding(.horizontal, margin)
                .padding(.bottom, 16)
            }
        }
    }

    private func guideTools(hours: Bool) -> some View {
        EncoreChannelsTouchGuideTools(state: state, controller: controller, nowMs: now, hours: hours)
    }

    @ViewBuilder private var guide: some View {
        if channels.isEmpty { noFavourites } else {
            EncoreChannelsTouchGuide(state: state, controller: controller, nowMs: now, watch: watch, openLater: { state.reading = $0 })
        }
    }

    /// Watches a channel where the viewer is. The one already on, or on its way,
    /// is not joined again.
    private func watch(_ channel: LibraryChannel) {
        state.reading = nil
        guard failure != nil || current?.id != channel.id, status(channel).joinable else { return }
        state.heldChannelId = channel.id
        Task { await state.watch(channel, controller: controller) }
    }

    // MARK: States

    private func notReady(width: CGFloat) -> some View {
        VStack(spacing: 0) {
            if wide { heading(width: width).pageMargin().padding(.top, 8) }
            else if let switcher { switcher.pageMargin().padding(.vertical, 10) }
            switch phase {
            case .loading:
                ProgressView("Loading channels…").tint(Palette.tint).foregroundStyle(Palette.muted)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .accessibilityIdentifier("channels-loading")
            case .empty:
                message(icon: "rectangle.stack", title: "No channels yet",
                        detail: "A channel plays titles from your library on a schedule, like television. Pick a subject and it fills itself.") {
                    Button(action: newChannel) { Label("Make a channel", systemImage: "plus") }
                        .buttonStyle(EncoreLiveTouchActionStyle(primary: true, fill: true))
                        .accessibilityIdentifier("channels-new")
                        .remoteControl("channels:new", label: "Make a channel", managesFocus: false, activate: newChannel)
                }
            default:
                message(icon: "exclamationmark.triangle", title: "Can't load channels",
                        detail: "Check that your server is on, then try again.") {
                    Button("Try again") { Task { await controller.refresh() } }
                        .buttonStyle(EncoreLiveTouchActionStyle(primary: true))
                        .accessibilityIdentifier("channels-retry")
                        .remoteControl("channels:retry", label: "Try again", managesFocus: false) { Task { await controller.refresh() } }
                }
            }
        }
    }

    private func message<Actions: View>(icon: String, title: String, detail: String, @ViewBuilder actions: () -> Actions) -> some View {
        VStack(spacing: 14) {
            Image(systemName: icon).font(.system(size: 24, weight: .medium)).foregroundStyle(Palette.onBg)
                .frame(width: 72, height: 72).background(Palette.surfaceHi, in: Circle()).accessibilityHidden(true)
            Text(title).font(.system(size: 22, weight: .bold)).foregroundStyle(Palette.onBg).accessibilityIdentifier("channels-message")
            Text(detail).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted).multilineTextAlignment(.center)
            actions().padding(.top, 8)
        }
        .frame(maxWidth: 420)
        .pageMargin()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    // MARK: Panels

    private func open(_ panel: EncoreChannelsState.Panel) { state.open(panel, navigation: navigation) }

    private func panelClosed() {
        if let next = afterPanel { afterPanel = nil; next() }
    }

    /// One list for More and for a held row.
    private func menu(_ channel: LibraryChannel, after: @escaping (@escaping () -> Void) -> Void = { $0() }) -> [RemoteChoice] {
        let programme = programme(channel)
        let watching = controller.watching?.id == channel.id
        return EncoreChannelMenu(channel: channel, watching: watching, joining: state.joining?.id == channel.id,
                                 joinable: status(channel).joinable, onNow: programme.map(state.name),
                                 startsOver: !controller.busy && (!watching || controller.resolved?.capabilities.watchFromStart != false), unheaded: !headed,
                                 favouritesOnly: state.favouritesOnly, muted: player.muted, pictureInPicture: pictureInPicture.isSupported,
                                 guideOpen: embedded ? guideOpen : nil)
            .choices(.init(
                watch: { watch(channel) },
                fromStart: { after { if let programme { player.watchFromStart(programme, channel) } } },
                favourite: { Task { await controller.setFavourite(channel) } },
                open: { after { if let programme { player.openTitle(programme.itemId) } } },
                edit: { after { player.edit(channel) } },
                stop: { Task { await state.stopWatching(controller: controller) } },
                mute: player.toggleMute,
                pictureInPicture: { after { pictureInPicture.toggle() } },
                favouritesOnly: { state.favouritesOnly.toggle() },
                refresh: { state.titles.refresh(); Task { await controller.refresh() } },
                report: { after { DiagnosticReportModel.shared.open(category: "playback", owner: "root") } },
                toggleGuide: { state.showing = guideOpen ? .onNow : .guide },
                newChannel: { after(newChannel) }),
                     subtitles: watching ? encoreChannelSubtitleChoices(captions) : [])
    }

    @ViewBuilder private var panel: some View {
        switch state.panel ?? state.lastPanel {
        case .later(let programme):
            EncoreChannelLaterPanel(state: state, controller: controller, programme: programme, nowMs: now,
                                    after: { afterPanel = $0 }, play: player.watchFromStart, watch: watch, openTitle: player.openTitle)
        case .captions: EncoreChannelCaptionsPanel(captions: captions)
        case .more:
            if let channel = controller.channels.first(where: { $0.id == menuChannel }) {
                RemoteChoicePanel(scope: EncoreChannelsState.panelScope, title: channel.name,
                                  choices: menu(channel, after: { afterPanel = $0 }),
                                  heading: channel.description.isEmpty ? nil : AnyView(
                                    Text(channel.description).font(.system(size: 13)).foregroundStyle(Palette.muted)
                                        .padding(.horizontal, 20).padding(.bottom, 8)))
            }
        default: EmptyView()
        }
    }
}

/// Captions: the stream's own tracks.
struct EncoreChannelCaptionsPanel: View {
    @ObservedObject var captions: LiveTvCaptions
    var body: some View {
        RemoteChoicePanel(scope: EncoreChannelsState.panelScope, title: "Captions", choices: encoreChannelSubtitleChoices(captions))
    }
}

/// The guide's time steps and the hours they have reached, for its bar.
struct EncoreChannelsTouchGuideTools: View {
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var schedule: EncoreChannelsSchedule
    @ObservedObject var controller: LibraryChannelPlayerController
    let nowMs: Int64
    /// A phone's bar has no room to say the hours.
    let hours: Bool

    init(state: EncoreChannelsState, controller: LibraryChannelPlayerController, nowMs: Int64, hours: Bool) {
        self.state = state
        self.schedule = state.schedule
        self.controller = controller
        self.nowMs = nowMs
        self.hours = hours
    }

    var body: some View {
        let now = Int(nowMs / 1_000), ids = state.shown(controller.channels).map(\.id)
        let time = EncoreTouchGuideTime(canEarlier: schedule.canPage(by: -1, now: now), canLater: schedule.canPage(by: 1, now: now),
                                        earlier: { Task { await schedule.page(by: -1, now: now, ids: ids) } },
                                        now: { Task { await schedule.returnToNow(now, ids: ids) } },
                                        later: { Task { await schedule.page(by: 1, now: now, ids: ids) } })
        if hours { EncoreTouchGuideTools(time: time, start: schedule.start, span: EncoreChannelsSchedule.spanSeconds) } else { time }
    }
}

/// Live TV's grid with the library's channels in it.
struct EncoreChannelsTouchGuide: View {
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var schedule: EncoreChannelsSchedule
    @ObservedObject var controller: LibraryChannelPlayerController
    let nowMs: Int64
    let watch: (LibraryChannel) -> Void
    let openLater: (LibraryChannelProgramme) -> Void

    init(state: EncoreChannelsState, controller: LibraryChannelPlayerController, nowMs: Int64,
         watch: @escaping (LibraryChannel) -> Void, openLater: @escaping (LibraryChannelProgramme) -> Void) {
        self.state = state
        self.schedule = state.schedule
        self.controller = controller
        self.nowMs = nowMs
        self.watch = watch
        self.openLater = openLater
    }

    private var now: Int { Int(nowMs / 1_000) }

    var body: some View {
        let channels = state.shown(controller.channels)
        let ids = channels.map(\.id)
        let window = LiveTvGridMetrics.window(start: schedule.start)
        GeometryReader { geometry in
            let width = Double(geometry.size.width)
            LiveTvGuideGrid(
                layout: LiveTvGuideReducer.gridLayout(
                    guide: EncoreChannelsSchedule.guide(channels, programmes: schedule.programmes, window: window),
                    channels: channels.map(EncoreChannelsSchedule.station), window: window, now: now,
                    slotSeconds: LiveTvGridMetrics.slotSeconds, pxPerSlot: LiveTvGridMetrics.pxPerSlot(contentWidth: width)),
                dimensions: LiveTvGridMetrics.dimensions(contentWidth: width),
                slots: LiveTvGuideReducer.gridSlots(window: window, slotSeconds: LiveTvGridMetrics.slotSeconds),
                playingChannelId: controller.watching?.id,
                now: now,
                onAiring: { station in if let channel = channel(station.id) { watch(channel) } },
                onFuture: choose,
                restoreChannelId: nil, restoreProgrammeStart: nil, restoreChannelHeader: false, restoreAnchorTime: nil,
                onFocus: { _, _, _, _ in }, onTopBoundary: { _ in }, restoreRequest: 0, restoreAllowed: false,
                onFocusOwnershipChanged: { _ in },
                encoreTouch: true,
                cellTitle: { id, cell in
                    schedule.programmes.first { $0.channelId == id && Int($0.startsAtMs / 1_000) == cell.start }
                        .flatMap { state.titles[$0.itemId]?.guideName }
                },
                emptyCell: emptyCell)
        }
        .onChange(of: controller.programmes, initial: true) { _, programmes in schedule.merge(programmes) }
        .task(id: "\(LiveTvGridMetrics.window(now: now).start)#\(ids.joined(separator: ","))") { await schedule.follow(now, ids: ids) }
    }

    private func emptyCell(_ station: LiveTvChannel) -> (title: String, detail: String?)? {
        guard let channel = channel(station.id) else { return nil }
        let status = EncoreChannelStatus(channel, programme: EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: nowMs))
        return (status.words ?? "No programme information", status.joinable ? "Watch \(channel.name)" : nil)
    }

    private func choose(_ station: LiveTvChannel, _ cell: LiveTvProgramme) {
        guard let channel = channel(station.id),
              let programme = schedule.programmes.first(where: { $0.channelId == station.id && Int($0.startsAtMs / 1_000) == cell.start })
        else { return }
        if programme.isOnNow(atMs: nowMs) { watch(channel) } else { openLater(programme) }
    }

    private func channel(_ id: String) -> LibraryChannel? { controller.channels.first { $0.id == id } }
}

/// A channel over the whole screen, with Live TV's controls. Its bar shows
/// where the programme is and is not draggable; nothing offers to record.
struct EncoreChannelTouchFullScreen: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    @ObservedObject var captions: LiveTvCaptions
    @ObservedObject var pictureInPicture: PictureInPictureController
    let player: EncoreChannelTouchPlayer
    let close: () -> Void

    @State private var now = EncoreChannelsState.nowMs()
    @State private var controlsVisible = true
    @State private var guideOpen = false
    @State private var generation = 0
    @State private var afterPanel: (() -> Void)?
    private let tick = Timer.publish(every: 10, on: .main, in: .common).autoconnect()

    private var paused: Bool { controller.paused || controller.systemPaused }

    /// The channel in the picture, or the one on its way there.
    private var channel: LibraryChannel? {
        (state.joining ?? controller.watching).map { current in controller.channels.first { $0.id == current.id } ?? current }
    }

    var body: some View {
        let channel = channel
        let programme = channel.flatMap { encoreChannelProgramme($0, controller: controller, nowMs: now) }
        ZStack {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture, pgsOverlay: nil, allowsPictureInPicture: true)
                .ignoresSafeArea()
            if guideOpen { EncoreTouchGuideTopBar(exit: exit, stop: controls.stop) }
            else if let channel { if controlsVisible { chrome(channel, programme: programme) } }
            else {
                exit.button(EncoreTouchPillStyle()).padding(.horizontal, 16).padding(.vertical, 6)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            if guideOpen {
                EncoreTouchGuideOverPicture(remote: remote("hide-guide"), hide: { showGuide(false) }) {
                    EncoreChannelsTouchGuideTools(state: state, controller: controller, nowMs: now, hours: true)
                } guide: {
                    EncoreChannelsTouchGuide(state: state, controller: controller, nowMs: now, watch: watch,
                                             openLater: { state.open(.later($0), navigation: navigation) })
                }
                .transition(.move(edge: .bottom))
            }
            if controller.busy { ProgressView().tint(.white).allowsHitTesting(false).accessibilityLabel("Joining the channel") }
        }
        .contentShape(Rectangle())
        .onTapGesture {
            guard !guideOpen else { return }
            controlsVisible.toggle(); generation &+= 1
        }
        .leavesFullScreenByGesture(allowed: !guideOpen, leave: close)
        .accessibilityAction(.escape, close)
        .animation(.easeOut(duration: 0.25), value: guideOpen)
        .accessibilityIdentifier("channel-player")
        .onReceive(tick) { _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: controller.watching?.id) { _, _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: controller.paused) { _, _ in generation &+= 1 }
        .onChange(of: controller.busy) { _, _ in generation &+= 1 }
        .onChange(of: controller.playbackError) { _, error in if error != nil { close() } }
        .task(id: generation) {
            if await PlaybackControlAutoHide.afterDelay(while: {
                controlsVisible && !guideOpen && state.panel == nil && !paused && !controller.busy && !UIAccessibility.isVoiceOverRunning
            }) { controlsVisible = false }
        }
        .task(id: programme?.itemId) { await state.titles.hold(programme) }
        .remoteChoicePresentation(isPresented: Binding(get: { state.panel != nil }, set: { if !$0 { state.closePanel() } }),
                                  scope: EncoreChannelsState.panelScope, backdrop: .video,
                                  onDismiss: { generation &+= 1; if let next = afterPanel { afterPanel = nil; next() } }) {
            switch state.panel ?? state.lastPanel {
            case .later(let later):
                EncoreChannelLaterPanel(state: state, controller: controller, programme: later, nowMs: now, after: { afterPanel = $0 },
                                        play: player.watchFromStart, watch: watch, openTitle: player.openTitle)
            case .captions: EncoreChannelCaptionsPanel(captions: captions)
            case .more:
                if let channel {
                    RemoteChoicePanel(scope: EncoreChannelsState.panelScope, title: channel.name, choices: more(channel, programme: programme))
                }
            default: EmptyView()
            }
        }
    }

    private func remote(_ key: String) -> EncoreTouchControl.Remote { .init(key: "channels:player-" + key, managesFocus: false) }

    private func showGuide(_ open: Bool) { guideOpen = open; generation &+= 1 }

    /// Changes the channel in the full screen that is up.
    private func watch(_ target: LibraryChannel) {
        showGuide(false)
        controlsVisible = true
        guard channel?.id != target.id,
              EncoreChannelStatus(target, programme: EncoreChannelsState.onNow(target, in: controller.programmes, nowMs: now)).joinable else { return }
        state.heldChannelId = target.id
        Task { await state.watch(target, controller: controller) }
    }

    private var exit: EncoreTouchControl { .exitFullScreen(id: "channel-player-close", remote: remote("close"), action: close) }

    private var controls: EncoreTouchControls {
        encoreChannelControls(id: "channel-player-", remote: "channels:player-", state: state, controller: controller, captions: captions,
                              player: player, nowMs: now, openCaptions: { state.open(.captions, navigation: navigation) }, fullScreen: {},
                              more: EncoreTouchControl(label: "More", symbol: "ellipsis", id: "channel-player-more", remote: remote("more")) {
                                  state.open(.more, navigation: navigation)
                              })
    }

    private func chrome(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> some View {
        let next = EncoreChannelsState.next(channel, in: controller.programmes, afterMs: programme?.endsAtMs ?? now)
        return EncoreTouchFullScreenChrome(
            title: programme.map(state.name) ?? channel.name,
            line: state.note(controller: controller, nowMs: now)
                ?? (controller.busy ? "Joining" : paused ? "Paused" : "On now") + " · " + channel.name,
            pills: state.titles[programme?.itemId]?.pills ?? [],
            time: programme.map { programme in
                (liveTvTime(Int(programme.startsAtMs / 1_000)),
                 [liveTvTime(Int(programme.endsAtMs / 1_000)), EncoreChannelText.timeLeft(endsAtMs: programme.endsAtMs, nowMs: now)]
                    .compactMap { $0 }.joined(separator: " · "))
            },
            progress: programme.map { EncoreChannelText.progress($0, nowMs: now) },
            next: next.map { (Int($0.startsAtMs / 1_000), state.name($0)) },
            exit: exit, controls: controls
        ) {
            controls.extra?.button(EncoreTouchLabelStyle())
            EncoreTouchControl(label: "Guide", symbol: "rectangle.split.3x3", id: "channel-player-guide", remote: remote("guide")) { showGuide(true) }
                .button(EncoreTouchLabelStyle())
            controls.more.button(EncoreTouchLabelStyle())
        }
    }

    private func more(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> [RemoteChoice] {
        EncoreChannelMenu(channel: channel, watching: true, joinable: true, onNow: programme.map(state.name),
                          startsOver: !controller.busy && controller.resolved?.capabilities.watchFromStart != false,
                          fullscreen: true, muted: player.muted, pictureInPicture: pictureInPicture.isSupported)
            .choices(.init(
                fromStart: { afterPanel = { if let programme { player.watchFromStart(programme, channel) } } },
                favourite: { Task { await controller.setFavourite(channel) } },
                open: { afterPanel = { if let programme { player.openTitle(programme.itemId) } } },
                edit: { afterPanel = { player.edit(channel) } },
                stop: { afterPanel = { Task { await state.stopWatching(controller: controller) } } },
                mute: player.toggleMute,
                pictureInPicture: { afterPanel = { pictureInPicture.toggle() } },
                report: { afterPanel = { DiagnosticReportModel.shared.open(category: "playback", owner: "channel-player") } }),
                     subtitles: encoreChannelSubtitleChoices(captions))
    }
}
#endif

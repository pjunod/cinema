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
    /// It is the one the picture and the buttons are about.
    var shown = false
    var joinable = false
    /// The name of what is on it, where that can be opened and started over.
    var onNow: String? = nil
    var fullscreen = false
    /// A phone has no room for the header's star.
    var phone = false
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
        } else if !shown, joinable {
            add("watch", "Watch", section: section, actions.watch)
        }
        // The channel in the picture has this as a button.
        if !shown, joinable, let onNow { add("from-start", "Watch from start", detail: onNow, section: section, actions.fromStart) }
        add("favorite", channel.favourite ? "Remove from favorites" : "Add to favorites", section: section, actions.favourite)
        if let onNow { add("open", "Open \(onNow)", section: section, actions.open) }
        if channel.canEdit == true, !fullscreen { add("edit", "Edit channel", section: section, actions.edit) }
        if watching { add("stop", "Stop watching", section: section, actions.stop) }
        list += subtitles
        if !fullscreen {
            if let guideOpen { add("guide", guideOpen ? "On now" : "Channel guide", section: "Channel list", actions.toggleGuide) }
            if phone { add("favorites-only", favouritesOnly ? "Show every channel" : "Favorites only", section: "Channel list", actions.favouritesOnly) }
            add("refresh", "Refresh channels", section: "Channel list", actions.refresh)
        }
        add("report", "Report a problem", section: "Help", actions.report)
        return list
    }
}

#if os(iOS)
/// The subtitle tracks the channel's stream carries, for More. Nothing is
/// offered where it carries none.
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
    @EnvironmentObject private var model: AppModel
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
    /// Live TV's views, on a phone, where they go under the picture.
    let switcher: AnyView?
    let newChannel: () -> Void
    let edit: (LibraryChannel) -> Void

    @State private var now = EncoreChannelsState.nowMs()
    @State private var menuChannel: String?
    @State private var afterPanel: (() -> Void)?
    private let tick = Timer.publish(every: 10, on: .main, in: .common).autoconnect()

    private var wide: Bool { horizontalSizeClass == .regular }
    private var channels: [LibraryChannel] { state.shown(controller.channels) }
    private var phase: EncoreChannelsState.Phase {
        EncoreChannelsState.phase(loaded: state.loaded, channels: controller.channels.count, message: controller.message)
    }
    private var guideOpen: Bool { state.showing == .guide }
    /// Inside Live TV the channel guide is under More.
    private var guideInMore: Bool { embedded }
    private var failure: EncoreChannelsState.Failure? { state.failure(controller: controller) }

    /// The channel the picture and its buttons are about.
    private var shown: LibraryChannel? {
        func current(_ id: String?) -> LibraryChannel? { controller.channels.first { $0.id == id } }
        return current(failure?.channel.id ?? controller.watching?.id)
            ?? channels.first { $0.id == state.heldChannelId }
            ?? channels.first { status($0).joinable }
            ?? channels.first
    }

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
                if phase != .ready { notReady }
                else if wide { tablet(width: geometry.size.width - 2 * EncoreMetrics.widePageMargin, height: geometry.size.height) }
                else if geometry.size.width > geometry.size.height { phoneSideways(width: geometry.size.width) }
                else { phone }
            }
            .frame(width: geometry.size.width, height: geometry.size.height, alignment: .top)
        }
        .background(Palette.bg)
        .onReceive(tick) { _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: controller.watching?.id) { _, id in
            now = EncoreChannelsState.nowMs()
            if id == nil { fullscreen = false }
        }
        .onChange(of: controller.programmes) { _, _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: failure) { _, failure in if failure != nil { fullscreen = false } }
        .onChange(of: controller.problem) { _, problem in state.adoptFailedJoin(problem, controller: controller) }
        .onChange(of: controller.busy) { _, busy in state.joinStarted(busy) }
        .remoteChoicePresentation(isPresented: Binding(get: { state.panel != nil && !fullscreen }, set: { if !$0 { state.closePanel() } }),
                                  scope: EncoreChannelsState.panelScope, onDismiss: panelClosed) { panel }
    }

    // MARK: The page at each size

    private var phone: some View {
        VStack(spacing: 0) {
            picture(captioned: true)
            controls.pageMargin().padding(.top, 12)
            if let switcher { switcher.pageMargin().padding(.top, 10) }
            countRow.pageMargin().padding(.vertical, 8)
            content
        }
    }

    private func phoneSideways(width: CGFloat) -> some View {
        HStack(alignment: .top, spacing: 16) {
            ScrollView {
                VStack(spacing: 10) {
                    picture(captioned: true)
                    controls
                }
                .padding(.bottom, 16)
            }
            .frame(width: (width * 0.44).rounded())
            VStack(spacing: 8) {
                if let switcher { switcher }
                countRow
                content
            }
        }
        .padding(.top, 8)
    }

    private func tablet(width: CGFloat, height: CGFloat) -> some View {
        let gap = EncoreLiveTouchMetrics.gap
        let beside = EncoreLiveTouchMetrics.split(width: width)
        return VStack(spacing: 16) {
            HStack(spacing: 12) {
                if guideInMore { count } else { views }
                Spacer(minLength: 0)
                moreWithoutControls
                Button { state.favouritesOnly.toggle() } label: {
                    Image(systemName: state.favouritesOnly ? "star.fill" : "star").font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(state.favouritesOnly ? Palette.tint : Palette.onBg)
                        .frame(width: 44, height: 44)
                        .background(Palette.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        .overlay { RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Palette.outline, lineWidth: 1) }
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Favorites only")
                .accessibilityAddTraits(state.favouritesOnly ? .isSelected : [])
                .accessibilityIdentifier("channels-favorites")
                newChannelButton
            }
            if guideOpen {
                let stage = min(width * 0.48 * 9 / 16, height * 0.4).rounded()
                HStack(alignment: .top, spacing: 20) {
                    picture(captioned: false).frame(width: (stage * 16 / 9).rounded(), height: stage)
                        .clipShape(RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous))
                    ScrollView {
                        VStack(alignment: .leading, spacing: 14) { heading; controls }
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(height: stage)
                }
                guide
            } else if beside {
                HStack(alignment: .top, spacing: gap) {
                    ScrollView { pane(upNext: true, tallest: height) }
                        .scrollBounceBehavior(.basedOnSize)
                        .frame(width: ((width - gap) * 0.623).rounded())
                    content
                }
            } else {
                pane(upNext: false, tallest: height * 0.4)
                content
            }
        }
        .padding(.horizontal, EncoreMetrics.widePageMargin)
        .padding(.top, 8)
    }

    private func pane(upNext: Bool, tallest: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            picture(captioned: false)
                .frame(maxWidth: (max(120, tallest - 80) * 16 / 9).rounded())
                .clipShape(RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous))
            controls
            heading
            if upNext { upNextList }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 24)
    }

    // MARK: The picture

    /// The channel being watched, or the artwork of what is on the one in view.
    private func picture(captioned: Bool) -> some View {
        let channel = shown
        let programme = channel.flatMap { self.programme($0) }
        return Group {
            if let failure {
                EncoreChannelFailureMessage(title: failure.title, detail: state.failureDetail(failure, controller: controller, nowMs: now)) {
                    EmptyView()
                }
                .task(id: failure.itemId) { await state.titles.hold(controller.programmes.first { $0.itemId == failure.itemId }) }
            } else {
                ZStack {
                    if controller.watching != nil {
                        Color.black
                        if !fullscreen {
                            PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture, pgsOverlay: nil,
                                          allowsPictureInPicture: true)
                        }
                    } else {
                        Palette.surface
                        if let backdrop = state.titles[programme?.itemId]?.backdrop {
                            Color.clear.overlay { AuthImage(path: backdrop, targetSize: CGSize(width: 800, height: 450)).id(backdrop) }.clipped()
                        } else if !controller.busy {
                            Image(systemName: "play.tv").font(.system(size: 36)).foregroundStyle(Palette.muted).accessibilityHidden(true)
                        }
                    }
                    if controller.busy { ProgressView().tint(.white).accessibilityLabel("Joining the channel") }
                }
                .overlay(alignment: .bottomLeading) {
                    if captioned, let channel { pictureCaption(channel, programme: programme) }
                }
                .overlay(alignment: .topLeading) {
                    if programme != nil, channel.map({ $0.enabled }) == true {
                        EncoreLiveTouchBadge(paused: controller.watching != nil && paused, words: "ON NOW").padding(captioned ? 16 : 12)
                    }
                }
                .contentShape(Rectangle())
                .onTapGesture { if controller.watching != nil { fullscreen = true } }
                .accessibilityAddTraits(controller.watching != nil ? .isButton : [])
                .accessibilityLabel(controller.watching != nil ? "Picture, full screen" : "Picture")
            }
        }
        .aspectRatio(16 / 9, contentMode: .fit)
        .fixedSize(horizontal: false, vertical: true)
        .task(id: programme?.itemId) { await state.titles.hold(programme) }
    }

    private var paused: Bool { controller.paused || controller.systemPaused }

    /// `Harbor Nights · 8:00 PM – 10:05 PM · 1 h 12 min left`
    private func line(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> String {
        if let note = state.note(controller: controller, nowMs: now) { return note }
        guard let programme, channel.enabled else {
            return [channel.name, status(channel).words].compactMap { $0 }.joined(separator: " · ")
        }
        return [channel.name, EncoreChannelText.times(programme), EncoreChannelText.timeLeft(endsAtMs: programme.endsAtMs, nowMs: now)]
            .compactMap { $0 }.joined(separator: " · ")
    }

    private func words(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(programme.map(state.name) ?? channel.name).font(.system(size: 22, weight: .bold)).lineLimit(1).minimumScaleFactor(0.7)
            Text(line(channel, programme: programme)).font(.system(size: 14, weight: .medium)).lineLimit(1).minimumScaleFactor(0.8)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("channel-caption")
    }

    private func pictureCaption(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> some View {
        words(channel, programme: programme)
            .foregroundStyle(.white)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, EncoreMetrics.pageMargin).padding(.top, 40).padding(.bottom, 12)
            .background { LinearGradient(colors: [.clear, .black.opacity(0.8)], startPoint: .top, endPoint: .bottom) }
            .allowsHitTesting(false)
    }

    /// The same two lines under an iPad's picture.
    @ViewBuilder private var heading: some View {
        if let channel = shown { words(channel, programme: programme(channel)).foregroundStyle(Palette.onBg) }
    }

    @ViewBuilder private var upNextList: some View {
        if let channel = shown {
            let later = Array(controller.programmes.filter { $0.channelId == channel.id && $0.startsAtMs > now }
                .sorted { $0.startsAtMs < $1.startsAtMs }.prefix(3))
            if !later.isEmpty {
                let rows = later.map { LiveTvProgramme(start: Int($0.startsAtMs / 1_000), end: Int($0.endsAtMs / 1_000), title: state.name($0)) }
                EncoreLiveUpNext(programmes: rows, stacked: true) { row in
                    if let programme = later.first(where: { Int($0.startsAtMs / 1_000) == row.start }) { open(.later(programme)) }
                }
            }
        }
    }

    // MARK: The buttons

    @ViewBuilder private var controls: some View {
        if let channel = shown {
            HStack(spacing: 8) {
                if let failure {
                    control("channel-retry", "Try again", "arrow.clockwise", primary: true, stacked: false) {
                        Task { await state.watch(failure.channel, controller: controller) }
                    }
                    if let itemId = failure.itemId {
                        control("channel-open-title", "Open \(failure.title)", "info.circle", stacked: false) { player.openTitle(itemId) }
                    }
                } else if controller.watching != nil {
                    let programme = programme(channel)
                    control("channel-play", paused ? "Resume live" : "Pause", paused ? "play.fill" : "pause.fill") {
                        Task { await controller.togglePause() }
                    }
                    if let programme, controller.resolved?.capabilities.watchFromStart != false {
                        control("channel-from-start", "From start", "arrow.counterclockwise") { player.watchFromStart(programme, channel) }
                    }
                    // The one amber action of an iPad's page while it plays.
                    control("channel-full", "Full screen", "arrow.up.left.and.arrow.down.right", primary: wide) { fullscreen = true }
                    moreButton(channel)
                } else {
                    if status(channel).joinable {
                        control("channel-watch", "Watch", "play.fill", primary: true, stacked: false) { watch(channel) }
                            .disabled(controller.busy)
                        if let programme = onNow(channel) {
                            control("channel-from-start", "From start", "arrow.counterclockwise") { player.watchFromStart(programme, channel) }
                        }
                    }
                    control("channel-favorite", channel.favourite ? "Favorited" : "Favorite", channel.favourite ? "star.fill" : "star") {
                        Task { await controller.setFavourite(channel) }
                    }
                    moreButton(channel)
                }
            }
        }
    }

    /// An iPad's buttons sit icon beside name; a phone's stack them, but for
    /// the one that starts the channel.
    private func control(_ id: String, _ label: String, _ symbol: String, primary: Bool = false, stacked: Bool = true,
                         action: @escaping () -> Void) -> some View {
        Button(action: action) { Label(label, systemImage: symbol) }
            .buttonStyle(EncoreLiveTouchActionStyle(primary: primary, stacked: stacked && !wide, fill: true))
            .accessibilityIdentifier(id)
            .remoteControl("channels:" + id, label: label, managesFocus: false, activate: action)
    }

    private func moreButton(_ channel: LibraryChannel) -> some View {
        control("channel-more", "More", "ellipsis") { openMore(channel) }
    }

    private func openMore(_ channel: LibraryChannel) { menuChannel = channel.id; open(.more) }

    // MARK: Views, count and New channel

    private var views: some View {
        EncoreLiveTouchSwitcher(selected: LiveTvBrowseView.channels) {
            ForEach(EncoreChannelsState.Showing.allCases, id: \.self) { view in
                let id = view == .guide ? "channels-view-guide" : "channels-view-on-now"
                Button(view.label) { state.showing = view }
                    .buttonStyle(EncoreLiveTouchSegmentStyle(active: state.showing == view, compact: !wide, tight: !wide))
                    .accessibilityIdentifier(id)
                    .accessibilityAddTraits(state.showing == view ? .isSelected : [])
                    .remoteControl("channels:" + id, label: view.label, managesFocus: false) { state.showing = view }
            }
        }
        .fixedSize()
    }

    private var countRow: some View {
        HStack(spacing: 8) {
            if !guideInMore { views }
            count.frame(maxWidth: .infinity, alignment: .leading)
            moreWithoutControls
            newChannelButton
        }
    }

    private var count: some View {
        ViewThatFits(in: .horizontal) {
            Text(EncoreChannelText.status(message: controller.message, busy: controller.busy, channels: channels.count))
                .font(.system(size: wide ? 14 : 13)).foregroundStyle(Palette.muted).lineLimit(1).fixedSize()
                .accessibilityIdentifier("channels-count")
            Color.clear.frame(width: 0, height: 0)
        }
    }

    /// A channel that cannot play has no More among its buttons; the guide
    /// still has to be within reach.
    @ViewBuilder private var moreWithoutControls: some View {
        if guideInMore, failure != nil, let channel = shown {
            Button { openMore(channel) } label: {
                Image(systemName: "ellipsis").font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg)
                    .frame(width: 44, height: 44)
                    .background(Palette.surface, in: Circle())
                    .overlay { Circle().stroke(Palette.outline, lineWidth: 1) }
            }
            .buttonStyle(.plain)
            .accessibilityLabel("More")
            .accessibilityIdentifier("channel-more")
            .remoteControl("channels:channel-more", label: "More", managesFocus: false) { openMore(channel) }
        }
    }

    private var newChannelButton: some View {
        Button(action: newChannel) {
            Label("New channel", systemImage: "plus")
                .font(.system(size: wide ? 14 : 13, weight: .semibold)).lineLimit(1).fixedSize()
                .foregroundStyle(Palette.onBg)
                .padding(.horizontal, wide ? 14 : 11).frame(height: 44)
                .background(Palette.surface, in: Capsule())
                .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("channels-new")
        .remoteControl("channels:new", label: "New channel", managesFocus: false, activate: newChannel)
    }

    // MARK: The list and the guide

    @ViewBuilder private var content: some View {
        if channels.isEmpty {
            VStack(spacing: 16) {
                Text("No favorite channels yet").font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.muted)
                Button("Show all channels") { state.favouritesOnly = false }.buttonStyle(EncoreLiveTouchActionStyle())
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if guideOpen {
            guide
        } else {
            list
        }
    }

    private var list: some View {
        let inView = shown?.id
        return ScrollView {
            LazyVStack(spacing: 4) {
                ForEach(channels) { channel in
                    let programme = onNow(channel)
                    Button { watch(channel) } label: {
                        EncoreLiveTouchRow(model: EncoreChannelRowModel(
                            library: channel, programme: programme, title: state.titles[programme?.itemId],
                            nowMs: now, watching: inView == channel.id), tile: false)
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
            // The raised row reaches past the margin; its text keeps it.
            .padding(.horizontal, wide ? 0 : EncoreMetrics.pageMargin - 12)
            .padding(.bottom, 16)
        }
    }

    private var guide: some View {
        EncoreChannelsTouchGuide(state: state, controller: controller, nowMs: now, watch: watch,
                                 openLater: { open(.later($0)) })
    }

    /// Watches a channel where it is now; the one already on fills the screen,
    /// and one that cannot be joined is shown saying why.
    private func watch(_ channel: LibraryChannel) {
        state.heldChannelId = channel.id
        if controller.watching?.id == channel.id, failure == nil { fullscreen = true }
        else if status(channel).joinable { Task { await state.watch(channel, controller: controller) } }
    }

    // MARK: States

    private var notReady: some View {
        VStack(spacing: 0) {
            if let switcher { switcher.pageMargin().padding(.vertical, 10) }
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
        let programme = onNow(channel)
        let watching = controller.watching?.id == channel.id
        return EncoreChannelMenu(channel: channel, watching: watching, shown: channel.id == shown?.id,
                                 joinable: status(channel).joinable, onNow: programme.map(state.name), phone: !wide,
                                 favouritesOnly: state.favouritesOnly, muted: player.muted, pictureInPicture: pictureInPicture.isSupported,
                                 guideOpen: guideInMore ? guideOpen : nil)
            .choices(.init(
                watch: { watch(channel) },
                fromStart: { after { if let programme { player.watchFromStart(programme, channel) } } },
                favourite: { Task { await controller.setFavourite(channel) } },
                open: { after { if let programme { player.openTitle(programme.itemId) } } },
                edit: { after { edit(channel) } },
                stop: { Task { await state.stop(controller: controller) } },
                mute: player.toggleMute,
                pictureInPicture: { after { pictureInPicture.toggle() } },
                favouritesOnly: { state.favouritesOnly.toggle() },
                refresh: { state.titles.refresh(); Task { await controller.refresh() } },
                report: { after { DiagnosticReportModel.shared.open(category: "playback", owner: "root") } },
                toggleGuide: { state.showing = guideOpen ? .onNow : .guide }),
                     subtitles: watching ? encoreChannelSubtitleChoices(captions) : [])
    }

    @ViewBuilder private var panel: some View {
        switch state.panel ?? state.lastPanel {
        case .later(let programme):
            EncoreChannelLaterPanel(state: state, controller: controller, programme: programme, nowMs: now,
                                    after: { afterPanel = $0 }, play: player.watchFromStart, watch: watch, openTitle: player.openTitle)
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

/// Live TV's grid with the library's channels in it, under its own time steps.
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
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                EncoreTouchGuideTime(canEarlier: schedule.canPage(by: -1, now: now), canLater: schedule.canPage(by: 1, now: now),
                                     earlier: { Task { await schedule.page(by: -1, now: now, ids: ids) } },
                                     now: { Task { await schedule.returnToNow(now, ids: ids) } },
                                     later: { Task { await schedule.page(by: 1, now: now, ids: ids) } })
                Text(Date(timeIntervalSince1970: TimeInterval(schedule.start)).formatted(.dateTime.weekday(.wide).day().month(.wide)))
                    .font(.footnote).foregroundStyle(Palette.muted)
                Spacer(minLength: 0)
            }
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
                    onFuture: { station, cell in
                        guard let channel = channel(station.id),
                              let programme = schedule.programmes.first(where: { $0.channelId == station.id && Int($0.startsAtMs / 1_000) == cell.start })
                        else { return }
                        if programme.isOnNow(atMs: nowMs) { watch(channel) } else { openLater(programme) }
                    },
                    restoreChannelId: nil, restoreProgrammeStart: nil, restoreChannelHeader: false, restoreAnchorTime: nil,
                    onFocus: { _, _, _, _ in }, onTopBoundary: { _ in }, restoreRequest: 0, restoreAllowed: false,
                    onFocusOwnershipChanged: { _ in },
                    encoreTouch: true,
                    cellTitle: { id, cell in
                        schedule.programmes.first { $0.channelId == id && Int($0.startsAtMs / 1_000) == cell.start }
                            .flatMap { state.titles[$0.itemId]?.guideName }
                    },
                    emptyCell: { station in
                        guard let channel = channel(station.id) else { return nil }
                        let status = EncoreChannelStatus(channel, programme: EncoreChannelsState.onNow(channel, in: controller.programmes, nowMs: nowMs))
                        return (status.words ?? "No programme information", status.joinable ? "Watch \(channel.name)" : nil)
                    })
            }
        }
        .pageMarginLeading()
        .onChange(of: controller.programmes, initial: true) { _, programmes in schedule.merge(programmes) }
        .task(id: "\(LiveTvGridMetrics.window(now: now).start)#\(ids.joined(separator: ","))") { await schedule.follow(now, ids: ids) }
    }

    private func channel(_ id: String) -> LibraryChannel? { controller.channels.first { $0.id == id } }
}

private struct PhoneGuideMargin: ViewModifier {
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    func body(content: Content) -> some View {
        content.padding(.leading, horizontalSizeClass == .regular ? 0 : EncoreMetrics.pageMargin)
    }
}

private extension View {
    /// A phone's grid starts on the page edge and runs off the other side.
    func pageMarginLeading() -> some View { modifier(PhoneGuideMargin()) }
}

/// A channel over the whole screen, in the player's own chrome. Its bar shows
/// where the programme is and is not draggable; nothing offers to record.
struct EncoreChannelTouchFullScreen: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @ObservedObject var state: EncoreChannelsState
    @ObservedObject var controller: LibraryChannelPlayerController
    @ObservedObject var captions: LiveTvCaptions
    @ObservedObject var pictureInPicture: PictureInPictureController
    let player: EncoreChannelTouchPlayer
    let close: () -> Void

    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var now = EncoreChannelsState.nowMs()
    @State private var controlsVisible = true
    @State private var generation = 0
    @State private var afterPanel: (() -> Void)?
    private let tick = Timer.publish(every: 10, on: .main, in: .common).autoconnect()

    private var paused: Bool { controller.paused || controller.systemPaused }

    var body: some View {
        let channel = controller.watching.flatMap { watching in controller.channels.first { $0.id == watching.id } } ?? controller.watching
        let programme = channel.flatMap { encoreChannelProgramme($0, controller: controller, nowMs: now) }
        ZStack {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture, pgsOverlay: nil, allowsPictureInPicture: true)
                .ignoresSafeArea()
            if controlsVisible, let channel { chrome(channel, programme: programme) }
            if controller.busy { ProgressView().tint(.white).allowsHitTesting(false) }
        }
        .contentShape(Rectangle())
        .onTapGesture { controlsVisible.toggle(); generation &+= 1 }
        .accessibilityIdentifier("channel-player")
        .onReceive(tick) { _ in now = EncoreChannelsState.nowMs() }
        .onChange(of: controller.watching?.id) { _, id in now = EncoreChannelsState.nowMs(); if id == nil { close() } }
        .onChange(of: controller.paused) { _, _ in generation &+= 1 }
        .onChange(of: controller.playbackError) { _, error in if error != nil { close() } }
        .task(id: generation) {
            if await PlaybackControlAutoHide.afterDelay(while: {
                controlsVisible && state.panel == nil && !paused && !controller.busy
            }) { controlsVisible = false }
        }
        .task(id: programme?.itemId) { await state.titles.hold(programme) }
        .remoteChoicePresentation(isPresented: Binding(get: { state.panel != nil }, set: { if !$0 { state.closePanel() } }),
                                  scope: EncoreChannelsState.panelScope, backdrop: .video,
                                  onDismiss: { generation &+= 1; if let next = afterPanel { afterPanel = nil; next() } }) {
            if let channel {
                RemoteChoicePanel(scope: EncoreChannelsState.panelScope, title: channel.name, choices: more(channel, programme: programme))
            }
        }
    }

    private func chrome(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> some View {
        let next = EncoreChannelsState.next(channel, in: controller.programmes, afterMs: programme?.endsAtMs ?? now)
        return EncoreTouchChrome(
            title: programme.map(state.name) ?? channel.name,
            line: state.note(controller: controller, nowMs: now)
                ?? channel.name + " · " + (controller.busy ? "Joining" : paused ? "Paused" : "On now"),
            pills: state.titles[programme?.itemId]?.pills ?? [], method: nil, onMethod: {}, time: nil,
            // A phone held upright has no room beside the names.
            aside: (horizontalSizeClass == .compact && verticalSizeClass == .regular ? nil : next).map {
                Text("Next \(liveTvTime(Int($0.startsAtMs / 1_000)))  ").foregroundStyle(.white.opacity(0.7))
                    + Text(state.name($0)).fontWeight(.semibold)
            }
        ) {
            Button(action: close) { Image(systemName: "chevron.left") }
                .buttonStyle(EncoreTouchRoundStyle(size: 44))
                .accessibilityLabel("Back to channels")
                .accessibilityIdentifier("channel-player-close")
                .remoteControl("channels:player-close", label: "Back to channels", managesFocus: false, activate: close)
        } transport: {
            Button { generation &+= 1; Task { await controller.togglePause() } } label: {
                Image(systemName: paused ? "play.fill" : "pause.fill")
            }
            .buttonStyle(EncoreTouchRoundStyle(size: 72, primary: true))
            .accessibilityLabel(paused ? "Resume live" : "Pause")
            .accessibilityIdentifier("channel-player-play")
            .remoteControl("channels:player-play", label: paused ? "Resume live" : "Pause", managesFocus: false) {
                Task { await controller.togglePause() }
            }
        } marker: {
            EmptyView()
        } timeline: {
            if let programme {
                HStack(spacing: 12) {
                    Text(liveTvTime(Int(programme.startsAtMs / 1_000))).fixedSize()
                    LiveTvProgressLine(value: EncoreChannelText.progress(programme, nowMs: now), height: 4, track: .white.opacity(0.3))
                    Text(liveTvTime(Int(programme.endsAtMs / 1_000))).fixedSize()
                }
                .font(.system(size: 13, weight: .semibold).monospacedDigit())
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("channel-player-bar")
            }
        } options: {
            Group {
                if let programme, controller.resolved?.capabilities.watchFromStart != false {
                    Button { player.watchFromStart(programme, channel) } label: { Label("From start", systemImage: "arrow.counterclockwise") }
                        .accessibilityIdentifier("channel-player-from-start")
                }
                Button { state.showing = .onNow; close() } label: { Label("Channels", systemImage: "tv") }
                    .accessibilityIdentifier("channel-player-channels")
                if paused {
                    Button { Task { await controller.togglePause() } } label: { Label("Resume live", systemImage: "play.fill") }
                }
                Button { state.open(.more, navigation: navigation) } label: { Label("More", systemImage: "ellipsis") }
                    .accessibilityIdentifier("channel-player-more")
                    .remoteControl("channels:player-more", label: "More", managesFocus: false) { state.open(.more, navigation: navigation) }
            }
            .buttonStyle(EncoreTouchLabelStyle())
        }
        .background {
            LinearGradient(colors: [.black.opacity(0.6), .clear, .clear, .black.opacity(0.75)], startPoint: .top, endPoint: .bottom)
                .ignoresSafeArea().allowsHitTesting(false)
        }
    }

    private func more(_ channel: LibraryChannel, programme: LibraryChannelProgramme?) -> [RemoteChoice] {
        EncoreChannelMenu(channel: channel, watching: true, shown: true, joinable: true, onNow: programme.map(state.name),
                          fullscreen: true, muted: player.muted, pictureInPicture: pictureInPicture.isSupported)
            .choices(.init(
                favourite: { Task { await controller.setFavourite(channel) } },
                open: { afterPanel = { if let programme { player.openTitle(programme.itemId) } } },
                stop: { afterPanel = { close(); Task { await state.stop(controller: controller) } } },
                mute: player.toggleMute,
                pictureInPicture: { afterPanel = { pictureInPicture.toggle() } },
                report: { afterPanel = { DiagnosticReportModel.shared.open(category: "playback", owner: "channel-player") } }),
                     subtitles: encoreChannelSubtitleChoices(captions))
    }
}
#endif

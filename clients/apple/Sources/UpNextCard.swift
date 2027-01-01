import SwiftUI

// The Up next card (PIPELINE-CONTRACT-BINGE.md "Screens", frame 3). At the
// natural end of an episode the player shows what comes next, for every
// show: one end-of-episode path, with a binge plan's states as extra states.
//
//   Ready              a playable file: 10 s countdown (autoplay on), Play now, Cancel
//   Almost ready       Curator is fetching it: progress, countdown held, what happens then, Skip, Close
//   Not available yet  searching, not aired, removed…: the reason, Skip, Close
//   Waiting on group   the plan waits for someone: their names, why, Close
//
// The next episode is found by `AppModel.upNextTarget(after:)`, the rule
// autoplay always used. The library learns of an episode only once its file is
// scanned, so the plan's own list says when one before it, or after its last,
// is still on its way (`bingeUpNextMissing`): the card then names that one, and
// becomes the library's episode when it lands. The binge read comes from the show's cache and is
// re-read with the episode every 30 s while the card is up, so "Almost ready"
// turns Ready (and starts counting) when the file lands. If the read fails or
// is slow the card is drawn from the library alone: playback never waits on
// binge. Back is the player's own (`PlayerRemoteAdapter`): with the card up
// the player reports its chrome hidden, so Back leaves the player, as Close.

/// The episode the card offers.
struct UpNextTarget {
    let item: Item
    /// The show it belongs to, for its binge read.
    let showId: Int?
    /// How to play it, when it has a file.
    let context: PlayContext?
    /// Whether the file can play now.
    let playable: Bool
    /// The episode just watched, which the plan's list is read from.
    var after: After? = nil
    /// Only the plan knows this episode: `item` stands in for one the library
    /// does not have yet.
    var missing = false
    /// How many polls it has been on disk in Curator and not in the library.
    var landed = 0

    struct After: Equatable {
        let itemId: Int
        let showId: Int?
        let episode: BingeEpisodeRef
        var show: Item? = nil
    }

    /// The episode the card should offer: the one the plan is still fetching,
    /// or the library's. Nil when there is neither.
    static func place(_ status: BingeStatus?, _ viewer: BingeViewer, after: After?, library: UpNextTarget?,
                      landing: BingeEpisodeRef? = nil) -> UpNextTarget? {
        guard let after, let gap = bingeUpNextMissing(status, viewer, after: after.episode, library: library?.ref, landing: landing)
        else { return library }
        // Never a server id, and stable for the episode.
        var item = Item(id: -(gap.season * 100_000 + gap.episode), kind: "episode", title: "")
        item.seasonNumber = gap.season
        item.episodeNumber = gap.episode
        return UpNextTarget(item: item, showId: after.showId, context: nil, playable: false, after: after, missing: true)
    }

    private var ref: BingeEpisodeRef { BingeEpisodeRef(season: item.seasonNumber ?? 0, episode: item.episodeNumber ?? 0) }

    /// How many polls the card keeps naming an episode Curator has on disk
    /// and the library still does not list. It is usually scanned within one;
    /// it never is when its file is filed under another episode.
    static let landingPolls = 4

    /// What the card shows after a poll: `library` is the library's answer
    /// now. Nil when nothing is coming after all.
    func refreshed(_ status: BingeStatus?, _ viewer: BingeViewer, library: UpNextTarget?) -> UpNextTarget? {
        guard let status else { return library ?? self }
        var landed = self.landed
        if missing, bingeOnDisk((status.episodes ?? []).first(where: { $0.season == ref.season && $0.episode == ref.episode })) {
            landed += 1
        }
        var next = Self.place(status, viewer, after: after, library: library,
                              landing: missing && landed <= Self.landingPolls ? ref : nil)
        if next?.missing == true, next?.ref == ref { next?.landed = landed }
        return next
    }

    var encoreHeading: (show: String?, episode: String?, title: String) {
        let numbers = [item.seasonNumber.map { "Season \($0)" }, item.episodeNumber.map { "Episode \($0)" }]
            .compactMap { $0 }.joined(separator: " · ")
        let hasTitle = !item.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return (after?.show?.title ?? item.showTitle, hasTitle && !numbers.isEmpty ? numbers : nil,
                hasTitle ? item.title : numbers)
    }

    var artworkPath: String? {
        [after?.show?.backdrop, item.backdrop, after?.show?.poster, item.poster]
            .compactMap { $0 }.first { !$0.isEmpty }
    }

    var facts: BingeUpNextFacts {
        BingeUpNextFacts(season: item.seasonNumber ?? 0, episode: item.episodeNumber ?? 0, itemId: item.id,
                         playable: playable && context != nil, offloaded: item.isOffloaded, missing: missing)
    }
}

@MainActor
final class UpNextModel: ObservableObject {
    static let countdownSeconds = 10

    @Published private(set) var target: UpNextTarget
    @Published private(set) var status: BingeStatus?
    @Published private(set) var countdown: Int?
    @Published private(set) var error: String?
    @Published private(set) var busy = false
    private(set) var viewer: BingeViewer
    let autoplay: Bool

    init(target: UpNextTarget, autoplay: Bool, viewer: BingeViewer, status: BingeStatus? = nil) {
        self.target = target
        self.autoplay = autoplay
        self.viewer = viewer
        self.status = status ?? target.showId.flatMap { BingeShowStore.cached(show: $0, user: viewer.id) }
        syncCountdown()
    }

    var view: BingeUpNextView {
        bingeUpNextState(status, target.facts, viewer, people: BingePeopleCache.current(user: viewer.id), autoplay: autoplay)
    }

    var title: String {
        let item = target.item
        let number = (item.seasonNumber ?? 0) > 0 && (item.episodeNumber ?? 0) > 0
            ? "S\(item.seasonNumber ?? 0) E\(item.episodeNumber ?? 0)" : ""
        return [number, item.title].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    /// The card's main line: the countdown while one runs.
    var line: String {
        let view = self.view
        if view.state == .ready, let countdown { return BingeCopy.text("upnext.ready", ["n": countdown]) }
        return view.line
    }

    /// The countdown starts the first time the card is Ready with autoplay
    /// on, and is held in every other state.
    private func syncCountdown() {
        if view.state != .ready { countdown = nil }
        else if countdown == nil, autoplay { countdown = Self.countdownSeconds }
    }

    /// One second of the card's life. True when the countdown ran out.
    func tick() -> Bool {
        guard let current = countdown, !busy else { return false }
        if current <= 1 { countdown = 0; return true }
        countdown = current - 1
        return false
    }

    func apply(status: BingeStatus?) {
        if let status, status != self.status { self.status = status }
        syncCountdown()
    }

    func apply(target: UpNextTarget) {
        self.target = target
        syncCountdown()
    }

    /// Re-read the plan and the episode. A failed read keeps what is shown.
    /// False when nothing is coming after all.
    @discardableResult
    func refresh(_ app: AppModel) async -> Bool {
        let current = target
        if let showId = current.showId,
           let answer = try? await BingeShowStore.read(app.requireAPI(), show: showId, user: viewer.id) {
            if target.item.id == current.item.id { apply(status: answer) }
        }
        var library: UpNextTarget?
        if current.missing, let after = current.after {
            // Its item is new when it lands, so it is looked for from the
            // episode just watched.
            guard let found = try? await app.libraryNext(after: after.itemId) else { return true }
            library = found.target
        } else {
            library = await app.upNextTarget(item: current.item.id, showId: current.showId) ?? current
            library?.after = current.after
        }
        // A Skip may have moved the card on, or the card may be closing.
        guard target.item.id == current.item.id, !Task.isCancelled else { return true }
        guard let fresh = current.refreshed(status, viewer, library: library) else { return false }
        apply(target: fresh)
        return true
    }

    /// Skip this episode for the plan, then move to the one after it. False
    /// when there is nothing after it.
    func skip(_ app: AppModel) async -> Bool {
        guard !busy, !target.missing else { return true }
        busy = true
        error = nil
        defer { busy = false }
        let skipped = target
        let api = app.requireAPI()
        let user = viewer.id
        // The write and its re-read are not the card's to cancel: Back closes
        // the card (and the player) at any time, and a Skip already sent must
        // still land. Its re-read goes through the show's store, so the show,
        // season or episode page the person returns to draws the skip.
        let write = Task { @MainActor () throws -> BingeStatus? in
            try await api.bingeSkip(episodeId: skipped.item.id)
            guard let showId = skipped.showId else { return nil }
            return try? await BingeShowStore.read(api, show: showId, user: user)
        }
        do {
            if let answer = try await write.value { status = answer }
        } catch {
            _ = app.noteAuthFailure(error)
            let plan = bingeErrorPlan(error, op: .skip)
            guard !Task.isCancelled else {
                // The card closed while the write ran: the refusal is said
                // on the page the person returned to, and that page re-reads
                // when the plan says the answer may have changed.
                if let showId = skipped.showId {
                    BingeShowStore.refused(plan.text, show: showId, user: user)
                    // Not this cancelled task's: it would cancel the read.
                    if plan.reread { Task { _ = try? await BingeShowStore.read(api, show: showId, user: user) } }
                }
                return true
            }
            let text = plan.text
            self.error = text
            bingeAnnounce(text)
            return true
        }
        // The card closed while the write ran: nothing more to show here.
        guard !Task.isCancelled else { return true }
        // A failed read is said on the card; only the end of the series
        // closes it.
        let next: UpNextTarget?
        do {
            next = try await app.findUpNext(after: skipped.item.id)
        } catch {
            guard !(error is CancellationError) else { return true }
            let text = bingeErrorPlan(error, op: .skip).text
            self.error = text
            bingeAnnounce(text)
            return true
        }
        guard let next else { return false }
        countdown = nil
        apply(target: next)
        return true
    }
}

/// The card, drawn over the ended episode inside the player.
struct UpNextCard: View {
    @EnvironmentObject private var model: AppModel
    @StateObject private var card: UpNextModel
    let onPlay: (PlayContext) -> Void
    let onClose: () -> Void
    let onCancel: () -> Void
    @FocusState private var focus: String?
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var artwork: UIImage?
    @State private var skipTask: Task<Void, Never>?
    /// The card's button that last held focus (or VoiceOver).
    @State private var lastFocus: String?
    #if os(iOS)
    @AccessibilityFocusState private var accessibilityFocus: String?
    #endif

    init(target: UpNextTarget, autoplay: Bool, viewer: BingeViewer,
         onPlay: @escaping (PlayContext) -> Void, onClose: @escaping () -> Void, onCancel: @escaping () -> Void) {
        _card = StateObject(wrappedValue: UpNextModel(target: target, autoplay: autoplay, viewer: viewer))
        self.onPlay = onPlay
        self.onClose = onClose
        self.onCancel = onCancel
    }

    private struct Action: Identifiable {
        let id: String
        let label: String
        let primary: Bool
    }

    private var actions: [Action] {
        let view = card.view
        if view.state == .ready {
            return [Action(id: "upnext:play", label: BingeCopy.text("upnext.play"), primary: true),
                    Action(id: "upnext:cancel", label: BingeCopy.text("upnext.cancel"), primary: false)]
        }
        var out: [Action] = []
        let skip = view.canSkip && view.state != .group
        if skip { out.append(Action(id: "upnext:skip", label: BingeCopy.text("act.skip"), primary: false)) }
        out.append(Action(id: "upnext:close", label: BingeCopy.text("act.close"), primary: !skip))
        return out
    }

    var body: some View {
        let view = card.view
        Group {
            if model.layout == .encore {
                encoreCard
            } else {
                standardCard
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityIdentifier("upnext:card")
        #if os(tvOS)
        .focusSection()
        #endif
        .defaultFocus($focus, actions.first?.id)
        .onAppear { enter() }
        .onChange(of: focus) { _, value in if let value { lastFocus = value } }
        #if os(iOS)
        .onChange(of: accessibilityFocus) { _, value in if let value { lastFocus = value } }
        #endif
        .onChange(of: view.state) { _, _ in bingeAnnounce(card.line) }
        // A poll that takes away the button holding focus moves focus to the
        // card's first action; one that leaves it (or a countdown tick, or
        // focus the person took elsewhere) moves nothing.
        .onChange(of: actions.map(\.id)) { old, new in
            if Self.refocus(held: heldFocus, last: lastFocus, old: old, new: new) { enter() }
        }
        .onDisappear { skipTask?.cancel() }
        // Counting and reading happen only while the app is in front.
        .task(id: scenePhase == .active) {
            guard scenePhase == .active else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                if card.tick() { play() }
            }
        }
        .task(id: scenePhase == .active) {
            guard scenePhase == .active else { return }
            guard await card.refresh(model) else { onClose(); return }
            while !Task.isCancelled {
                try? await Task.sleep(for: BingeShowModel.pollInterval)
                guard !Task.isCancelled else { return }
                guard await card.refresh(model) else { onClose(); return }
            }
        }
    }

    private var encoreCard: some View {
        let heading = card.target.encoreHeading
        return GeometryReader { geometry in
            ZStack(alignment: artwork == nil ? .center : .bottom) {
                LinearGradient(colors: [Color(red: 0.36, green: 0.23, blue: 0.18),
                                        Color(red: 0.16, green: 0.11, blue: 0.12), Color(white: 0.045)],
                               startPoint: .topTrailing, endPoint: .bottomLeading)
                    .ignoresSafeArea()
                if let artwork {
                    VStack(spacing: 0) {
                        Color.clear.overlay {
                            Image(uiImage: artwork).resizable().scaledToFill()
                        }
                        .clipped()
                        .mask(LinearGradient(stops: [.init(color: .black, location: 0.30),
                                                     .init(color: .clear, location: 1)],
                                             startPoint: .top, endPoint: .bottom))
                        .frame(height: geometry.size.height * 0.72)
                        Spacer(minLength: 0)
                    }
                    .ignoresSafeArea()
                    .accessibilityHidden(true)
                }
                ViewThatFits(in: .vertical) {
                    encoreContents(heading)
                    ScrollView { encoreContents(heading) }
                }
                .padding(.horizontal, 20)
                .padding(.vertical, artwork == nil ? 12 : min(geometry.size.height * 0.075, 80))
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .environment(\.colorScheme, .dark)
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.35), value: artwork != nil)
        .task(id: card.target.artworkPath) {
            artwork = nil
            guard let path = card.target.artworkPath else { return }
            let pixels = AuthImageCache.fullBleedPoints * AuthImageCache.displayScale
            let key = AuthImageCache.key(origin: Session.shared.identityOrigin, path: path, maxPixelSize: pixels)
            var image = await AuthImageCache.shared.localImage(path: path, maxPixelSize: pixels, key: key)?.image
            if image == nil, !Task.isCancelled {
                image = await AuthImageCache.shared.refreshImage(path: path, maxPixelSize: pixels, key: key)
            }
            if !Task.isCancelled { artwork = image }
        }
    }

    private func encoreContents(_ heading: (show: String?, episode: String?, title: String)) -> some View {
        VStack(spacing: 12) {
            if let show = heading.show, !show.isEmpty {
                Text(show).font(.title2.bold()).lineLimit(2)
            }
            Text([BingeCopy.text("upnext.kicker"), heading.episode].compactMap { $0 }.joined(separator: "  ·  ").uppercased())
                .font(kickerFont).tracking(1.4).foregroundStyle(Palette.accent)
            Text(heading.title).font(.largeTitle.bold()).accessibilityAddTraits(.isHeader)
            if card.view.state != .ready { status }
            actionRow(encore: true)
        }
        .foregroundStyle(.white)
        .multilineTextAlignment(.center)
        .frame(maxWidth: cardWidth)
    }

    private var standardCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(BingeCopy.text("upnext.kicker"))
                .font(kickerFont)
                .foregroundStyle(Palette.muted)
            Text(card.title)
                .font(titleFont)
                .foregroundStyle(Palette.onBg)
                .lineLimit(2)
                .accessibilityAddTraits(.isHeader)
            status
            actionRow(encore: false)
        }
        .padding(cardPadding)
        .frame(maxWidth: cardWidth, alignment: .leading)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).stroke(Palette.outline, lineWidth: 1))
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.black.opacity(0.45).ignoresSafeArea())
    }

    @ViewBuilder private var status: some View {
        let view = card.view
        Text(card.line)
            .font(lineFont)
            .foregroundStyle(Palette.onBg)
            .accessibilityIdentifier("upnext:line")
        if let reason = view.reason {
            Text(reason).font(lineFont).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true)
        }
        if view.state == .almost, let pct = view.pct {
            ProgressView(value: Double(pct), total: 100)
                .tint(Palette.accent)
                .accessibilityLabel(BingeCopy.text("upnext.almost_plain"))
                .accessibilityValue("\(pct)%")
        }
        if let error = card.error {
            Text(error).font(lineFont).foregroundStyle(Palette.accent).fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("upnext:error")
        }
    }

    private func actionRow(encore: Bool) -> some View {
        HStack(spacing: 14) {
            ForEach(actions) { action in
                Button { perform(action.id) } label: {
                    HStack(spacing: 8) {
                        if encore && action.id == "upnext:play" { Image(systemName: "play.fill") }
                        Text(action.label).lineLimit(1)
                        if encore && action.id == "upnext:play", let seconds = card.countdown {
                            ZStack {
                                if !reduceMotion {
                                    Circle().stroke(lineWidth: 2).opacity(0.25)
                                    Circle().trim(from: 0, to: CGFloat(seconds) / CGFloat(UpNextModel.countdownSeconds))
                                        .stroke(style: StrokeStyle(lineWidth: 2, lineCap: .round))
                                        .rotationEffect(.degrees(-90))
                                }
                                Text("\(seconds)").font(.caption.bold().monospacedDigit())
                            }
                            .frame(width: 30, height: 30)
                            .accessibilityHidden(true)
                        }
                    }
                    .padding(.horizontal, encore ? 4 : 0)
                }
                    .modifier(UpNextActionStyle(encore: encore, primary: action.primary))
                    .accessibilityValue(encore && action.id == "upnext:play" && card.countdown != nil ? card.line : "")
                    .disabled(card.busy)
                    .focused($focus, equals: action.id)
                    #if os(iOS)
                    .accessibilityFocused($accessibilityFocus, equals: action.id)
                    #endif
                    .accessibilityIdentifier(action.id)
            }
        }
    }

    /// Which of the card's buttons holds focus now: the focused one, or on
    /// iPhone and iPad the one VoiceOver is on.
    private var heldFocus: String? {
        #if os(iOS)
        accessibilityFocus ?? focus
        #else
        focus
        #endif
    }

    /// Whether a change of the card's buttons should move focus to its first
    /// action: only when the button that last held focus is gone. A button
    /// still holding focus keeps it, and focus that was never on the card's
    /// buttons (VoiceOver reading the title, touch with no focus) is not
    /// pulled to them.
    static func refocus(held: String?, last: String?, old: [String], new: [String]) -> Bool {
        if let held, new.contains(held) { return false }
        guard let last, old.contains(last) else { return false }
        return !new.contains(last)
    }

    private func enter() {
        let first = actions.first?.id
        focus = first
        #if os(iOS)
        accessibilityFocus = first
        #endif
    }

    private func perform(_ id: String) {
        switch id {
        case "upnext:play": play()
        case "upnext:skip":
            skipTask?.cancel()
            skipTask = Task {
                let more = await card.skip(model)
                guard !Task.isCancelled else { return }
                if more { enter() } else { onClose() }
            }
        default: onCancel()
        }
    }

    private func play() {
        guard let context = card.target.context, card.view.state == .ready else { return }
        onPlay(context)
    }

    private var cardWidth: CGFloat {
        #if os(tvOS)
        760
        #else
        460
        #endif
    }

    private var cardPadding: CGFloat {
        #if os(tvOS)
        36
        #else
        20
        #endif
    }

    private var kickerFont: Font {
        #if os(tvOS)
        .system(size: 24, weight: .semibold)
        #else
        .caption.weight(.semibold)
        #endif
    }

    private var titleFont: Font {
        #if os(tvOS)
        .system(size: 38, weight: .bold)
        #else
        .title3.bold()
        #endif
    }

    private var lineFont: Font {
        #if os(tvOS)
        .system(size: 26, weight: .medium)
        #else
        .callout
        #endif
    }
}

private struct UpNextActionStyle: ViewModifier {
    let encore: Bool
    let primary: Bool
    @ViewBuilder func body(content: Content) -> some View {
        if encore {
            #if os(tvOS)
            content.buttonStyle(EncoreLiveActionStyle(primary: primary))
            #else
            content.buttonStyle(EncoreLiveTouchActionStyle(primary: primary))
            #endif
        } else {
            content.bingeActionStyle(primary: primary)
        }
    }
}

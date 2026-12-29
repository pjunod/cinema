import SwiftUI

// The binge screens (docs/features/PIPELINE-CONTRACT-BINGE.md, "Screens"):
// the show strip, the episode badge, the Skip control, the start, join,
// leave and end dialogs, and the Home "Binging" rail. Every decision is in
// Binge.swift; this file draws and wires.
//
// Results stay on screen: a write from the strip shows its pending line in
// the strip, a refusal is said in the strip's own message line (or inside
// the open dialog), and each is announced. Dialogs take focus when they
// open and give it back to the control that opened them. A poll publishes
// only a changed answer, so it never moves scroll or focus.

// MARK: - Strip content (pure)

/// One line of the strip.
struct BingeStripLine: Equatable, Identifiable {
    enum Kind: Equatable { case pending, state, waiting, warning, plain }
    let kind: Kind
    let text: String
    var id: String { "\(kind)-\(text)" }
}

/// One control of the strip. `id` is its remote key and accessibility
/// identifier.
struct BingeStripAction: Equatable, Identifiable {
    enum Kind: Equatable {
        case start, withdraw, ask, join, leave, end
        case accept(BingeInvitation), decline(BingeInvitation)
        case pickUp(BingeEpisodeRef)
        case takeBack(BingeInvitation)
    }
    let id: String
    let kind: Kind
    let label: String
    var accessibilityLabel: String? = nil
    var primary = false
}

/// An invitation this person sent, with its Take back.
struct BingeSentInvitation: Equatable, Identifiable {
    let text: String
    let action: BingeStripAction
    var id: String { action.id }
}

/// What the strip draws for a read, by role (PHASE3-PLAN §2.1).
struct BingeStripContent: Equatable {
    var lines: [BingeStripLine] = []
    var chips: [String] = []
    /// Invitations this person sent, each with its Take back.
    var sent: [BingeSentInvitation] = []
    var actions: [BingeStripAction] = []

    /// Every control's key in reading order, for remote navigation.
    var keys: [String] { sent.map(\.action.id) + actions.map(\.id) }

    static func make(_ status: BingeStatus?, viewer: BingeViewer, people: [BingePerson], showTitle: String, now: Int) -> BingeStripContent {
        var out = BingeStripContent()
        let role = bingeRole(status, viewer)
        guard role != .off, let status else { return out }
        let line = bingeStatusLine(status, people: people)
        let local = status.localState
        func planLines() {
            if let state = line.state { out.lines.append(.init(kind: .state, text: state)) }
            if let waiting = line.waiting { out.lines.append(.init(kind: .waiting, text: waiting)) }
        }
        func chips() {
            let me = status.me(viewer)
            out.chips = (status.members ?? []).map { bingeMemberChip($0, me: me) }
        }
        switch role {
        case .off:
            break
        case .noPlan:
            if status.state == .ended || status.state == .declined { planLines() }
            if status.state != .declined {
                out.actions.append(.init(id: "binge:start", kind: .start, label: BingeCopy.text("act.start"), primary: true))
            }
        case .starting:
            out.lines.append(.init(kind: .pending, text: BingeCopy.text("local.starting")))
            // Any start not being withdrawn, accepted by Curator or not: the
            // role counts both as starting, and so does the line.
            if let from = (local.starting ?? []).first(where: { $0.leaving != true })?.from {
                out.lines.append(.init(kind: .plain, text: BingeCopy.text("local.from", ["s": from.season, "e": from.episode])))
            }
            out.actions.append(.init(id: "binge:withdraw", kind: .withdraw, label: BingeCopy.text("act.withdraw")))
        case .invited:
            let invitation = (local.invitations ?? [])[0]
            out.lines.append(.init(kind: .plain, text: BingeCopy.text("invite.received", [
                "name": bingePersonName(invitation.inviter, people: people),
                "show": showTitle.isEmpty ? "this show" : showTitle,
            ])))
            planLines()
            out.actions.append(.init(id: "binge:accept", kind: .accept(invitation), label: BingeCopy.text("act.accept"), primary: true))
            out.actions.append(.init(id: "binge:decline", kind: .decline(invitation), label: BingeCopy.text("act.decline")))
        case .asked:
            // A join on a plan the owner opened is taken at once; the row reads
            // as joining until the poller sees Curator show the person active.
            out.lines.append(.init(kind: .pending, text: BingeCopy.text(bingeOpenToJoin(status) ? "local.joining" : "local.asked")))
            planLines()
            out.actions.append(.init(id: "binge:withdraw", kind: .withdraw, label: BingeCopy.text("act.withdraw")))
        case .member:
            planLines()
            let pause = bingePauseNotice(status, viewer, now: now)
            if let pause { out.lines.append(.init(kind: .warning, text: pause.text)) }
            chips()
            for invitation in local.invited ?? [] {
                let name = bingePersonName(invitation.invitee, people: people)
                out.sent.append(BingeSentInvitation(text: BingeCopy.text("invite.sent", ["name": name]),
                                 action: .init(id: "binge:take-back:\(invitation.id)", kind: .takeBack(invitation),
                                       label: BingeCopy.text("act.take_back"),
                                       accessibilityLabel: BingeCopy.text("act.take_back") + ": " + name)))
            }
            if case .paused(_, let from)? = pause {
                out.actions.append(.init(id: "binge:pick-up", kind: .pickUp(from),
                                         label: BingeCopy.text("act.pick_up", ["s": from.season, "e": from.episode]), primary: true))
            }
            out.actions.append(.init(id: "binge:leave", kind: .leave, label: BingeCopy.text("act.leave")))
            if bingeCanEnd(status, viewer) {
                out.actions.append(.init(id: "binge:end", kind: .end, label: BingeCopy.text("act.end")))
            }
        case .leaving:
            out.lines.append(.init(kind: .pending, text: BingeCopy.text("local.leaving")))
        case .outsider:
            planLines()
            chips()
            if bingeJoinKind(status) == .join {
                out.actions.append(.init(id: "binge:join", kind: .join, label: BingeCopy.text("act.join"), primary: true))
            } else {
                out.actions.append(.init(id: "binge:ask", kind: .ask, label: BingeCopy.text("act.ask_join"), primary: true))
            }
            if bingeCanEnd(status, viewer) {
                out.actions.append(.init(id: "binge:end", kind: .end, label: BingeCopy.text("act.end")))
            }
        }
        return out
    }
}

// MARK: - The strip

/// The strip above a show's or season's episode list (frame 2).
struct BingeStrip: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNavigationScope) private var scope
    #if os(tvOS)
    @Environment(\.marqueeTV) private var marqueeTV
    #endif
    @ObservedObject var binge: BingeShowModel
    let showTitle: String
    /// A dialog's write (or its re-read) is in flight: the strip's controls
    /// stay disabled until it lands, so nothing is sent twice.
    var dialogBusy = false
    /// Opens a dialog; the page hosts it.
    let open: (BingeDialogRequest) -> Void

    private var busy: Bool { binge.busy != nil || dialogBusy }

    /// Where focus goes when a strip write lands. Its buttons were disabled
    /// while it ran, which on Apple TV gives focus away; unless the person
    /// moved it since, it comes back to the control they pressed, or to the
    /// strip's first control when the write took that one away.
    static func focusAfterWrite(pressed: String, keys: [String], movedSince: Bool) -> String? {
        guard !movedSince else { return nil }
        return keys.contains(pressed) ? pressed : keys.first
    }

    var body: some View {
        let content = BingeStripContent.make(binge.status, viewer: binge.viewer, people: binge.people,
                                             showTitle: showTitle, now: Int(Date().timeIntervalSince1970))
        if binge.role != .off, binge.status != nil {
            VStack(alignment: .leading, spacing: 10) {
                Label(BingeCopy.text("rail.title"), systemImage: "rectangle.stack.badge.play")
                    .font(stripHeadline)
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                ForEach(content.lines) { line in
                    lineView(line)
                }
                if !content.chips.isEmpty {
                    BingeChipList(chips: content.chips)
                        .accessibilityElement(children: .combine)
                        .accessibilityLabel(BingeCopy.text("act.members"))
                        .accessibilityValue(content.chips.joined(separator: ", "))
                }
                ForEach(content.sent) { sent in
                    HStack(spacing: 12) {
                        Text(sent.text).font(stripBody).foregroundStyle(Palette.muted).lineLimit(1)
                        button(sent.action)
                    }
                }
                if !content.actions.isEmpty {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 12) { ForEach(content.actions) { button($0) } }
                        VStack(alignment: .leading, spacing: 10) { ForEach(content.actions) { button($0) } }
                    }
                }
                if let notice = binge.notice {
                    Text(notice.text)
                        .font(stripBody)
                        .foregroundStyle(notice.isError ? Palette.accent : Palette.onBg)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("binge:message")
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .pageMargin()
            .padding(.vertical, 8)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("binge:strip")
            .tvNavigationFocusSection()
        }
    }

    private var stripHeadline: Font {
        #if os(tvOS)
        .system(size: marqueeTV ? MarqueeTVMetrics.section : 30, weight: .semibold)
        #else
        .headline
        #endif
    }

    private var stripBody: Font {
        #if os(tvOS)
        .system(size: 24, weight: .medium)
        #else
        .callout
        #endif
    }

    @ViewBuilder
    private func lineView(_ line: BingeStripLine) -> some View {
        switch line.kind {
        case .pending:
            Label(line.text, systemImage: "hourglass").font(stripBody).foregroundStyle(Palette.onBg)
        case .warning:
            Label(line.text, systemImage: "exclamationmark.triangle").font(stripBody).foregroundStyle(Palette.onBg)
        case .state:
            Text(line.text).font(stripBody).foregroundStyle(Palette.onBg).fixedSize(horizontal: false, vertical: true)
        case .waiting, .plain:
            Text(line.text).font(stripBody).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true)
        }
    }

    private func button(_ action: BingeStripAction) -> some View {
        Button { perform(action) } label: {
            Text(action.label).lineLimit(1)
        }
        .bingeActionStyle(primary: action.primary)
        .disabled(busy)
        .accessibilityLabel(action.accessibilityLabel ?? action.label)
        .accessibilityIdentifier(action.id)
        .remoteControl(action.id, label: action.accessibilityLabel ?? action.label, enabled: !busy) { perform(action) }
    }

    /// A write from the strip itself; focus comes back when it lands.
    private func run(_ action: BingeStripAction, _ write: @escaping () async -> Void) {
        Task { @MainActor in
            #if os(tvOS)
            // Read after the press has been handled, so the press itself does
            // not count as the person moving focus.
            let revision = navigation.physicalInputRevision
            await write()
            // Let the strip redraw and the page publish its new order first.
            try? await Task.sleep(for: .milliseconds(80))
            let keys = BingeStripContent.make(binge.status, viewer: binge.viewer, people: binge.people,
                                              showTitle: showTitle, now: Int(Date().timeIntervalSince1970)).keys
            if let key = Self.focusAfterWrite(pressed: action.id, keys: keys,
                                              movedSince: navigation.physicalInputRevision != revision) {
                navigation.focusControl(scope: scope, key: key)
            }
            #else
            await write()
            #endif
        }
    }

    private func perform(_ action: BingeStripAction) {
        guard let showId = binge.showId, !busy else { return }
        let status = binge.status
        switch action.kind {
        case .start:
            open(.init(kind: .start, showId: showId, showTitle: showTitle, status: status, opener: action.id))
        case .ask:
            open(.init(kind: .ask, showId: showId, showTitle: showTitle, status: status, opener: action.id))
        case .join:
            open(.init(kind: .open, showId: showId, showTitle: showTitle, status: status, opener: action.id))
        case .accept(let invitation):
            open(.init(kind: .accept(invitation), showId: showId, showTitle: showTitle, status: status, opener: action.id))
        case .leave:
            open(.init(kind: .leave, showId: showId, showTitle: showTitle, status: status, opener: action.id))
        case .end:
            open(.init(kind: .end, showId: showId, showTitle: showTitle, status: status, opener: action.id))
        case .withdraw:
            run(action) { await binge.act(.leave) { try await $0.bingeLeave(showId: showId) } }
        case .decline(let invitation):
            run(action) { await binge.act(.decline) { try await $0.bingeDecline(invitation: invitation.id) } }
        case .takeBack(let invitation):
            run(action) { await binge.act(.takeBack, success: BingeCopy.text("toast.taken_back")) { try await $0.bingeTakeBack(invitation: invitation.id) } }
        case .pickUp(let from):
            run(action) { await binge.act(.join) { try await $0.bingeJoin(showId: showId, from: from) } }
        }
    }
}

/// Member chips, wrapping onto as many lines as they need.
private struct BingeChipList: View {
    let chips: [String]
    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(Array(chips.enumerated()), id: \.offset) { _, chip in
                    Text(chip)
                        #if os(tvOS)
                        .font(.system(size: 22, weight: .medium))
                        #else
                        .font(.caption)
                        #endif
                        .foregroundStyle(Palette.onBg)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(Palette.surfaceHi, in: Capsule())
                }
            }
        }
    }
}

extension View {
    /// The strip's and dialogs' buttons: the house shelf action on tvOS, a
    /// bordered (prominent for the primary) button on touch.
    @ViewBuilder
    func bingeActionStyle(primary: Bool) -> some View {
        #if os(tvOS)
        self.shelfActionButtonStyle()
        #else
        if primary {
            self.buttonStyle(.borderedProminent).tint(Palette.tint)
        } else {
            self.buttonStyle(.bordered).tint(Palette.onBg)
        }
        #endif
    }
}

// MARK: - Episode badge and Skip

/// An episode's binge state as text with a symbol, never colour alone.
struct BingeEpisodeBadgeView: View {
    let badge: BingeBadge
    var body: some View {
        Label(badge.text, systemImage: badge.symbol)
            #if os(tvOS)
            .font(.system(size: 22, weight: .medium))
            #else
            .font(.caption)
            #endif
            .foregroundStyle(Palette.onBg)
            .lineLimit(1)
    }
}

/// On Apple TV, Skip lives in the episode page's More panel; this line is
/// where its result shows: *Skipped*, and the sentence the write left.
struct BingeEpisodeStatus: View {
    @ObservedObject var binge: BingeShowModel
    let itemId: Int

    var body: some View {
        let skipped = bingeSkipped(binge.status, itemId: itemId)
        if skipped || binge.notice != nil {
            VStack(alignment: .leading, spacing: 6) {
                if skipped {
                    Label(BingeCopy.text("ep.skipped"), systemImage: "forward.end")
                        .accessibilityIdentifier("binge:skipped")
                }
                if let notice = binge.notice {
                    Text(notice.text)
                        .foregroundStyle(notice.isError ? Palette.accent : Palette.onBg)
                        .accessibilityIdentifier("binge:message")
                }
            }
            #if os(tvOS)
            .font(.system(size: 24, weight: .medium))
            #else
            .font(.callout)
            #endif
            .foregroundStyle(Palette.onBg)
            .lineLimit(3)
        }
    }
}

/// *Skip this episode* (or *Skipped* with *Undo skip*) on an episode's page,
/// for an active member, beside the watched controls.
struct BingeSkipControl: View {
    @ObservedObject var binge: BingeShowModel
    let itemId: Int

    var body: some View {
        let skipped = bingeSkipped(binge.status, itemId: itemId)
        if skipped || bingeCanSkip(binge.status, binge.viewer) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 12) {
                    if skipped {
                        Label(BingeCopy.text("ep.skipped"), systemImage: "forward.end").foregroundStyle(Palette.onBg)
                        Button(BingeCopy.text("act.undo_skip")) {
                            Task { await binge.act(.unskip, success: BingeCopy.text("toast.unskipped")) { try await $0.bingeUnskip(episodeId: itemId) } }
                        }
                        .bingeActionStyle(primary: false)
                        .disabled(binge.busy != nil)
                        .accessibilityIdentifier("binge:unskip")
                        .remoteControl("binge:unskip", label: BingeCopy.text("act.undo_skip")) {
                            Task { await binge.act(.unskip, success: BingeCopy.text("toast.unskipped")) { try await $0.bingeUnskip(episodeId: itemId) } }
                        }
                    } else {
                        Button(BingeCopy.text("act.skip")) {
                            Task { await binge.act(.skip) { try await $0.bingeSkip(episodeId: itemId) } }
                        }
                        .bingeActionStyle(primary: false)
                        .disabled(binge.busy != nil)
                        .accessibilityIdentifier("binge:skip")
                        .remoteControl("binge:skip", label: BingeCopy.text("act.skip")) {
                            Task { await binge.act(.skip) { try await $0.bingeSkip(episodeId: itemId) } }
                        }
                    }
                }
                if let notice = binge.notice {
                    Text(notice.text)
                        .font(.callout)
                        .foregroundStyle(notice.isError ? Palette.accent : Palette.onBg)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("binge:message")
                }
            }
        }
    }
}

// MARK: - Dialogs

/// A request to open one of the binge dialogs, from the strip, the rail or
/// an episode page. `opener` is the control focus returns to.
struct BingeDialogRequest: Identifiable, Equatable {
    enum Kind: Equatable {
        case start, ask, accept(BingeInvitation), open, leave, end
    }
    let id = UUID()
    let kind: Kind
    let showId: Int
    let showTitle: String
    let status: BingeStatus?
    let opener: String
    var from: BingeEpisodeRef? = nil

    var title: String {
        switch kind {
        case .start: return BingeCopy.text("act.start")
        case .ask: return BingeCopy.text("act.ask_join")
        case .accept, .open: return BingeCopy.text("act.join")
        case .leave: return BingeCopy.text("act.leave")
        case .end: return BingeCopy.text("act.end")
        }
    }

    var isConfirmation: Bool { kind == .leave || kind == .end }
}

/// How a dialog ended.
enum BingeDialogOutcome: Equatable {
    /// The write was taken; say `message` (if any) where the dialog was
    /// opened, and re-read.
    case done(message: String?)
    /// Refused in a way that closes the dialog (or refused after the person
    /// had already closed it); say why where it was opened, and re-read.
    case refused(String)
    /// Refused with the message inside the still-open dialog, and the plan
    /// says the answer may have changed: re-read only.
    case reread
}

/// What a page does with a dialog's outcome: say it and re-read. The dialog's
/// write stays in flight (its opener's controls disabled) until this returns.
typealias BingeDialogSettle = @MainActor (BingeDialogRequest, BingeDialogOutcome) async -> Void

/// Opens and closes the binge dialogs through the platform's one presentation
/// host: a sheet on touch, the native remote cover on tvOS (opened through the
/// remote coordinator, so Back closes only the dialog and focus returns to the
/// opener).
///
/// It also owns the dialog's write, which belongs to the page, not to the
/// dialog's view: closing the dialog (swipe, Back) while the write runs
/// neither cancels it nor loses its result, which is said where the dialog
/// was opened. Until the write and its re-read land, no binge dialog opens
/// again and the page keeps its binge controls disabled.
@MainActor
final class BingeDialogController: ObservableObject {
    @Published var request: BingeDialogRequest?
    @Published private(set) var busy = false
    /// The remote scope of the open dialog: the page's own scope plus
    /// `:binge`, so the coordinator returns focus inside that page.
    private(set) var scope = "binge"
    private weak var navigation: RemoteNavigationCoordinator?

    func open(_ request: BingeDialogRequest, scope: String, navigation: RemoteNavigationCoordinator) {
        guard self.request == nil, !busy else { return }
        self.scope = scope
        self.navigation = navigation
        #if os(tvOS)
        guard !navigation.hasOwnedModal else { return }
        navigation.openModal(scope: scope, opener: request.opener) { [weak self] in self?.request = nil }
        #endif
        self.request = request
    }

    func close() {
        #if os(tvOS)
        if let navigation, navigation.activeScope == scope {
            navigation.closeModal()
            return
        }
        #endif
        request = nil
    }

    /// One dialog write, at most one at a time (a second activation is
    /// dropped before anything is sent). Returns the refusal to show inside
    /// the dialog when it is still open and the plan keeps it open; nil when
    /// the dialog has nothing more to show.
    func write(_ request: BingeDialogRequest, op: BingeOp, message: String?, api: PlurxAPI,
               authFailure: @escaping (Error) -> Void, settle: @escaping BingeDialogSettle,
               _ call: @escaping (PlurxAPI) async throws -> Void) async -> BingeErrorPlan? {
        guard !busy else { return nil }
        busy = true
        defer { busy = false }
        let outcome: BingeDialogOutcome
        do {
            try await call(api)
            outcome = .done(message: message)
        } catch {
            authFailure(error)
            let plan = bingeErrorPlan(error, op: op)
            if plan.mode == .inline, self.request?.id == request.id {
                if plan.reread { await settle(request, .reread) }
                return plan
            }
            outcome = .refused(plan.text)
        }
        // Close only this write's own dialog, never one opened since.
        if self.request?.id == request.id { close() }
        await settle(request, outcome)
        return nil
    }
}

private struct BingeDialogHost: ViewModifier {
    @ObservedObject var controller: BingeDialogController
    let settle: BingeDialogSettle

    func body(content: Content) -> some View {
        #if os(tvOS)
        content.remoteChoicePresentation(
            isPresented: Binding(get: { controller.request != nil },
                                 set: { if !$0 { controller.request = nil } }),
            scope: controller.scope
        ) {
            if let request = controller.request {
                BingeDialog(request: request, scope: controller.scope, controller: controller, settle: settle)
            }
        }
        #else
        content
            .remoteRestricted(controller.request != nil)
            .sheet(item: $controller.request) { request in
                BingeDialog(request: request, scope: controller.scope, controller: controller, settle: settle)
                    .presentationDetents([.large])
            }
        #endif
    }
}

extension View {
    func bingeDialogHost(_ controller: BingeDialogController, settle: @escaping BingeDialogSettle) -> some View {
        modifier(BingeDialogHost(controller: controller, settle: settle))
    }
}

/// The start dialog (frame 1), the join card in its three openings (frame
/// 5: ask, accept, an owner-started plan) and the leave and end
/// confirmations. Refusals that keep it open are said inside it, above its
/// buttons, with the primary button re-enabled and focused.
struct BingeDialog: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let request: BingeDialogRequest
    let scope: String
    @ObservedObject var controller: BingeDialogController
    let settle: BingeDialogSettle

    private enum Step: Equatable { case form, season, episode, justWatch }

    @State private var step: Step = .form
    @State private var seasons: [Item] = []
    @State private var episodes: [Item] = []
    @State private var season = 1
    @State private var episode = 1
    @State private var people: [BingePerson] = []
    @State private var invite: [Int] = []
    @State private var error: String?
    @State private var retry = false
    @FocusState private var focus: String?

    private var busy: Bool { controller.busy }

    private var api: PlurxAPI { model.requireAPI() }
    private var from: BingeEpisodeRef { BingeEpisodeRef(season: max(1, season), episode: max(1, episode)) }
    private var defaults: (lookahead: Int, keepAfter: Int, pauseDays: Int) {
        let status = request.status
        return (status?.defaults?.lookahead ?? status?.lookahead ?? 3,
                status?.defaults?.keepAfter ?? status?.keepAfter ?? 1,
                status?.defaults?.pauseDays ?? status?.pauseDays ?? 21)
    }

    var body: some View {
        framed {
            switch step {
            case .form: form
            case .season: seasonList
            case .episode: episodeList
            case .justWatch: justWatch
            }
        }
        .task(id: request.id) { await load() }
        .onAppear { enter() }
        .onChange(of: step) { _, _ in enter() }
        .onChange(of: keys) { _, value in navigation.setOrder(scope: scope, keys: value, columns: 1) }
    }

    // MARK: Frame

    @ViewBuilder
    private func framed<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        #if os(tvOS)
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                header
                content()
            }
            .padding(.horizontal, 28)
            .padding(.vertical, 40)
        }
        .frame(width: RemoteChoicePanelMetrics.width, alignment: .topLeading)
        .frame(maxHeight: .infinity, alignment: .top)
        .background {
            ZStack {
                RoundedRectangle(cornerRadius: RemoteChoicePanelMetrics.cornerRadius, style: .continuous).fill(.thickMaterial)
                RoundedRectangle(cornerRadius: RemoteChoicePanelMetrics.cornerRadius, style: .continuous).fill(Color.black.opacity(0.45))
            }
        }
        .environment(\.colorScheme, .dark)
        .remoteScope(scope)
        #else
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    header
                    content()
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(Palette.bg)
        }
        #endif
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(request.kind == .start ? BingeCopy.text("start.title", ["show": request.showTitle]) : request.showTitle)
                #if os(tvOS)
                .font(.system(size: 34, weight: .bold))
                #else
                .font(.title2.bold())
                #endif
                .foregroundStyle(Palette.onBg)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
            // The start dialog's heading already says what it does.
            if request.kind != .start {
                Text(step == .justWatch ? BingeCopy.text("just_watch_title") : request.title)
                    .font(bodyFont.weight(.semibold))
                    .foregroundStyle(Palette.muted)
            }
        }
    }

    private var bodyFont: Font {
        #if os(tvOS)
        .system(size: 24)
        #else
        .callout
        #endif
    }

    // MARK: Form

    @ViewBuilder
    private var form: some View {
        switch request.kind {
        case .leave, .end:
            confirmation
        case .start:
            membersSection
            note(BingeCopy.text("rules.window", [
                "lookahead": bingeCount(defaults.lookahead, "episode", "episodes"),
                "keep_after": bingeCount(defaults.keepAfter, "episode", "episodes"),
            ]))
            note(BingeCopy.text("rules.removal"))
            note(BingeCopy.text("pause_rule", ["pause_days": defaults.pauseDays]))
            note(approval)
            consentAndButtons
        case .ask:
            startAtRow
            note(BingeCopy.text("what_comes_back"))
            consentAndButtons
        case .accept(let invitation):
            note(BingeCopy.text("invite.received", ["name": bingePersonName(invitation.inviter, people: people), "show": request.showTitle]))
            startAtRow
            consentAndButtons
        case .open:
            note(BingeCopy.text("invite.open_plan", ["show": request.showTitle]))
            startAtRow
            note(BingeCopy.text("what_comes_back"))
            consentAndButtons
        }
    }

    private var approval: String {
        guard let approver = request.status?.approver, !approver.isEmpty else { return BingeCopy.text("rules.approval_unnamed") }
        return BingeCopy.text("rules.approval", ["approver": approver])
    }

    private func note(_ text: String) -> some View {
        Text(text).font(bodyFont).foregroundStyle(Palette.onBg).fixedSize(horizontal: false, vertical: true)
    }

    private var membersSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(BingeCopy.text("act.members")).font(bodyFont.weight(.semibold)).foregroundStyle(Palette.onBg)
            Text(BingeCopy.text("member.you")).font(bodyFont).foregroundStyle(Palette.onBg)
            startAtRow
            ForEach(people) { person in
                personRow(person)
            }
            if invite.count >= bingeMaxInvites {
                Text(BingeCopy.text("act.invite_limit", ["max": bingeMaxInvites]))
                    .font(bodyFont).foregroundStyle(Palette.muted)
            }
        }
    }

    private func personRow(_ person: BingePerson) -> some View {
        let on = invite.contains(person.id)
        let full = !on && invite.count >= bingeMaxInvites
        return VStack(alignment: .leading, spacing: 2) {
            #if os(tvOS)
            Button {
                toggle(person)
            } label: {
                HStack(spacing: 14) {
                    Image(systemName: on ? "checkmark.square" : "square")
                    Text(person.username).lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(BingeTVRowStyle())
            .disabled(full)
            .focused($focus, equals: "binge-dialog:person:\(person.id)")
            .accessibilityAddTraits(on ? .isSelected : [])
            .accessibilityIdentifier("binge-member:\(person.id)")
            .remoteControl("binge-dialog:person:\(person.id)", label: person.username, managesFocus: false) { toggle(person) }
            #else
            Toggle(isOn: Binding(get: { on }, set: { _ in toggle(person) })) {
                Text(person.username).lineLimit(1)
            }
            .disabled(full)
            .accessibilityIdentifier("binge-member:\(person.id)")
            #endif
            if on {
                Text(BingeCopy.text("act.invite_note")).font(.caption).foregroundStyle(Palette.muted)
            }
        }
    }

    private func toggle(_ person: BingePerson) {
        if let index = invite.firstIndex(of: person.id) { invite.remove(at: index) }
        else if invite.count < bingeMaxInvites { invite.append(person.id) }
    }

    @ViewBuilder
    private var startAtRow: some View {
        #if os(tvOS)
        Button {
            step = .season
        } label: {
            HStack {
                Text(BingeCopy.text("act.start_at"))
                Spacer()
                Text("S\(from.season) E\(from.episode)").foregroundStyle(Palette.muted)
            }
        }
        .buttonStyle(BingeTVRowStyle())
        .disabled(seasons.isEmpty)
        .focused($focus, equals: "binge-dialog:start-at")
        .accessibilityIdentifier("binge-dialog:start-at")
        .remoteControl("binge-dialog:start-at", label: BingeCopy.text("act.start_at"), managesFocus: false) { step = .season }
        #else
        VStack(alignment: .leading, spacing: 6) {
            Text(BingeCopy.text("act.start_at")).font(bodyFont.weight(.semibold)).foregroundStyle(Palette.onBg)
            HStack(spacing: 12) {
                Picker(BingeCopy.text("act.season"), selection: $season) {
                    if seasons.isEmpty { Text("\(BingeCopy.text("act.season")) \(season)").tag(season) }
                    ForEach(seasons, id: \.id) { item in
                        Text("\(BingeCopy.text("act.season")) \(item.seasonNumber ?? 0)").tag(item.seasonNumber ?? 0)
                    }
                }
                .pickerStyle(.menu)
                .accessibilityIdentifier("binge-dialog:season")
                Picker(BingeCopy.text("act.episode"), selection: $episode) {
                    if episodes.isEmpty { Text("\(BingeCopy.text("act.episode")) \(episode)").tag(episode) }
                    ForEach(episodes, id: \.id) { item in
                        Text(episodeLabel(item)).tag(item.episodeNumber ?? 0)
                    }
                }
                .pickerStyle(.menu)
                .accessibilityIdentifier("binge-dialog:episode")
            }
            .onChange(of: season) { _, value in Task { await loadEpisodes(season: value, want: nil) } }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(BingeCopy.text("act.start_at"))
        #endif
    }

    private func episodeLabel(_ item: Item) -> String {
        let number = item.episodeNumber ?? 0
        return item.title.isEmpty ? "\(BingeCopy.text("act.episode")) \(number)" : "\(number) · \(item.title)"
    }

    @ViewBuilder
    private var consentAndButtons: some View {
        // The consent line, unabridged and directly above the primary button.
        Text(BingeCopy.text("consent"))
            .font(bodyFont)
            .foregroundStyle(Palette.onBg)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityIdentifier("binge-dialog:consent")
        errorLine
        buttons
    }

    @ViewBuilder
    private var errorLine: some View {
        if let error {
            Text(error)
                .font(bodyFont)
                .foregroundStyle(Palette.accent)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("binge-dialog:error")
        }
    }

    private var primaryLabel: String {
        if retry { return BingeCopy.text("act.try_again") }
        switch request.kind {
        case .start:
            if let approver = request.status?.approver, !approver.isEmpty { return BingeCopy.text("act.ask", ["approver": approver]) }
            return BingeCopy.text("act.start_submit")
        case .ask: return BingeCopy.text("act.ask_join")
        case .accept, .open: return BingeCopy.text("act.join")
        case .leave: return BingeCopy.text("act.leave")
        case .end: return BingeCopy.text("act.end")
        }
    }

    private var secondary: (key: String, label: String) {
        switch request.kind {
        case .ask, .open: return ("binge-dialog:just-watch", BingeCopy.text("just_watch_title"))
        case .accept: return ("binge-dialog:decline", BingeCopy.text("act.decline"))
        case .leave: return ("binge-dialog:safe", BingeCopy.text("act.stay"))
        case .end: return ("binge-dialog:safe", BingeCopy.text("act.keep"))
        case .start: return ("binge-dialog:cancel", BingeCopy.text("act.cancel"))
        }
    }

    @ViewBuilder
    private var buttons: some View {
        let primary = dialogButton("binge-dialog:primary", primaryLabel, primary: true, destructive: request.isConfirmation) { submit() }
        let second = dialogButton(secondary.key, secondary.label, primary: false) { secondaryAction() }
        if request.isConfirmation {
            // The safe choice first, and focused.
            second
            primary
        } else {
            primary
            second
        }
    }

    private func dialogButton(_ key: String, _ label: String, primary: Bool, destructive: Bool = false,
                              action: @escaping () -> Void) -> some View {
        Button(role: destructive ? .destructive : nil, action: action) {
            Text(label).frame(maxWidth: .infinity, alignment: .leading)
        }
        #if os(tvOS)
        .buttonStyle(BingeTVRowStyle())
        #else
        .bingeActionStyle(primary: primary)
        .controlSize(.large)
        #endif
        .disabled(busy)
        .focused($focus, equals: key)
        .accessibilityIdentifier(key)
        .remoteControl(key, label: label, managesFocus: false) { action() }
    }

    private var confirmation: some View {
        VStack(alignment: .leading, spacing: 18) {
            note(BingeCopy.text(request.kind == .leave ? "act.leave_confirm" : "act.end_confirm"))
            errorLine
            buttons
        }
    }

    // MARK: Steps (tvOS Start at)

    private var seasonList: some View {
        VStack(alignment: .leading, spacing: RemoteChoicePanelMetrics.rowSpacing) {
            Text(BingeCopy.text("act.season")).font(bodyFont.weight(.semibold)).foregroundStyle(Palette.onBg)
            ForEach(seasons, id: \.id) { item in
                let n = item.seasonNumber ?? 0
                choiceRow("binge-dialog:season:\(n)", "\(BingeCopy.text("act.season")) \(n)", selected: n == season) {
                    season = n
                    Task {
                        await loadEpisodes(season: n, want: nil)
                        step = .episode
                    }
                }
            }
        }
    }

    private var episodeList: some View {
        VStack(alignment: .leading, spacing: RemoteChoicePanelMetrics.rowSpacing) {
            Text("\(BingeCopy.text("act.season")) \(season)").font(bodyFont.weight(.semibold)).foregroundStyle(Palette.onBg)
            ForEach(episodes, id: \.id) { item in
                let n = item.episodeNumber ?? 0
                choiceRow("binge-dialog:episode:\(n)", episodeLabel(item), selected: n == episode) {
                    episode = n
                    step = .form
                }
            }
        }
    }

    private func choiceRow(_ key: String, _ label: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 14) {
                Image(systemName: "checkmark").opacity(selected ? 1 : 0)
                Text(label).lineLimit(2)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        #if os(tvOS)
        .buttonStyle(BingeTVRowStyle())
        #else
        .buttonStyle(.bordered)
        #endif
        .focused($focus, equals: key)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(key)
        .remoteControl(key, label: label, managesFocus: false) { action() }
    }

    private var justWatch: some View {
        VStack(alignment: .leading, spacing: 18) {
            note(BingeCopy.text("just_watch_body"))
            dialogButton("binge-dialog:ok", BingeCopy.text("act.ok"), primary: true) { controller.close() }
        }
    }

    // MARK: Focus

    /// Every control's key in reading order, for remote navigation.
    private var keys: [String] {
        switch step {
        case .season: return seasons.map { "binge-dialog:season:\($0.seasonNumber ?? 0)" }
        case .episode: return episodes.map { "binge-dialog:episode:\($0.episodeNumber ?? 0)" }
        case .justWatch: return ["binge-dialog:ok"]
        case .form:
            let buttons = ["binge-dialog:primary", secondary.key]
            switch request.kind {
            case .leave, .end: return buttons.reversed()
            case .start: return ["binge-dialog:start-at"] + people.map { "binge-dialog:person:\($0.id)" } + buttons
            default: return ["binge-dialog:start-at"] + buttons
            }
        }
    }

    /// Where focus goes when the dialog (or a step) opens: the safe choice of
    /// a confirmation, else the Start at picker, else the selected choice.
    private var entryKey: String {
        switch step {
        case .season: return "binge-dialog:season:\(season)"
        case .episode: return "binge-dialog:episode:\(episode)"
        case .justWatch: return "binge-dialog:ok"
        case .form:
            if request.isConfirmation { return "binge-dialog:safe" }
            #if os(tvOS)
            return "binge-dialog:start-at"
            #else
            return "binge-dialog:primary"
            #endif
        }
    }

    private func enter() {
        #if os(tvOS)
        navigation.setOrder(scope: scope, keys: keys, columns: 1)
        let key = keys.contains(entryKey) ? entryKey : (keys.first ?? entryKey)
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(80))
            focus = key
            _ = navigation.focusControl(scope: scope, key: key)
        }
        #else
        focus = entryKey
        #endif
    }

    // MARK: Loading

    private func load() async {
        if case .start = request.kind {
            people = await BingePeopleCache.load(api, user: model.userId)
            navigation.setOrder(scope: scope, keys: keys, columns: 1)
        } else if case .accept = request.kind {
            people = await BingePeopleCache.load(api, user: model.userId)
        }
        guard !request.isConfirmation else { return }
        // The show's own seasons; a failed read leaves S1 E1, which the server
        // also defaults to.
        guard let show = try? await model.itemDetail(request.showId) else { return }
        let found = (show.children ?? []).filter { $0.kind == "season" && ($0.seasonNumber ?? 0) > 0 }
        guard !found.isEmpty else { return }
        seasons = found
        let unwatched = found.first { ($0.rollup?.leaves ?? 0) > ($0.rollup?.watched ?? 0) }
        let want = request.from?.season ?? (unwatched ?? found[0]).seasonNumber ?? 1
        season = want
        await loadEpisodes(season: want, want: request.from?.season == want ? request.from?.episode : nil)
        if step == .form { navigation.setOrder(scope: scope, keys: keys, columns: 1) }
    }

    private func loadEpisodes(season n: Int, want: Int?) async {
        guard let seasonItem = seasons.first(where: { $0.seasonNumber == n }),
              let detail = try? await model.itemDetail(seasonItem.id), season == n else { return }
        let found = (detail.children ?? []).filter { $0.kind == "episode" && $0.episodeNumber != nil }
        guard !found.isEmpty else { return }
        episodes = found
        let firstUnwatched = found.first { $0.watch?.watched != true } ?? found[0]
        episode = want ?? firstUnwatched.episodeNumber ?? 1
    }

    // MARK: Writes

    private func secondaryAction() {
        switch request.kind {
        case .ask, .open:
            // No call, nothing stored: the hold notice and OK.
            step = .justWatch
        case .accept(let invitation):
            write(.decline) { try await $0.bingeDecline(invitation: invitation.id) }
        default:
            controller.close()
        }
    }

    private func submit() {
        let showId = request.showId
        let from = self.from
        switch request.kind {
        case .start:
            let invite = self.invite
            write(.start, message: BingeCopy.text("toast.asked")) { try await $0.bingeStart(showId: showId, from: from, invite: invite) }
        case .ask:
            write(.join, message: BingeCopy.text("toast.asked")) { try await $0.bingeJoin(showId: showId, from: from) }
        case .open:
            // Curator takes a join on an opened plan at once; the strip says
            // Joining until the poller sees the person active.
            write(.join, message: BingeCopy.text("local.joining")) { try await $0.bingeJoin(showId: showId, from: from) }
        case .accept(let invitation):
            write(.accept, message: BingeCopy.text("toast.asked")) { try await $0.bingeAccept(invitation: invitation.id, from: from) }
        case .leave:
            write(.leave) { try await $0.bingeLeave(showId: showId) }
        case .end:
            write(.end) { try await $0.bingeEnd(showId: showId) }
        }
    }

    /// The controller runs the write, so closing this dialog does not cancel
    /// it; only a refusal that keeps the dialog open comes back here.
    private func write(_ op: BingeOp, message: String? = nil, _ call: @escaping (PlurxAPI) async throws -> Void) {
        guard !busy else { return }
        error = nil
        let api = self.api
        let model = self.model
        Task { @MainActor in
            guard let plan = await controller.write(request, op: op, message: message, api: api,
                                                    authFailure: { _ = model.noteAuthFailure($0) },
                                                    settle: settle, call) else { return }
            self.error = plan.text
            retry = plan.retry
            bingeAnnounce(plan.text)
            // Focus on the message's nearest action: the primary button.
            focus = "binge-dialog:primary"
            #if os(tvOS)
            _ = navigation.focusControl(scope: scope, key: "binge-dialog:primary")
            #endif
        }
    }
}

#if os(tvOS)
/// The house side-panel row (as `RemoteChoicePanel`'s): plain text at rest,
/// solid `Palette.onBg` with `Palette.bg` ink when focused, and it reports
/// actual native focus for remote admission.
struct BingeTVRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Row(configuration: configuration) }

    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .font(.system(size: RemoteChoicePanelMetrics.rowFontSize, weight: .semibold))
                .foregroundStyle(isFocused ? Palette.bg : Palette.onBg)
                .padding(.horizontal, 12)
                .frame(maxWidth: .infinity, minHeight: RemoteChoicePanelMetrics.rowHeight, alignment: .leading)
                .background(isFocused ? Palette.onBg : Palette.surfaceHi.opacity(0.35),
                            in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                .contentShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.02 : (configuration.isPressed ? 0.98 : 1)))
                .opacity(isEnabled ? 1 : 0.45)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}
#endif

// MARK: - Home rail

/// The Home "Binging" rail (frame 4): invitations first, then the person's
/// plans. Absent when there is nothing to show or binge is off.
struct BingeRail: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @ObservedObject var home: BingeHomeModel
    /// Opens the join card for an invitation card.
    let open: (BingeRailCard) -> Void

    static func key(_ card: BingeRailCard) -> String { "binge-rail:\(card.id)" }

    #if os(tvOS)
    private let headingGap: CGFloat = 12
    private let rowPadding: CGFloat = 10
    private var posterWidth: CGFloat { model.posterSize.posterWidth }
    #else
    @Environment(\.shelfStyle) private var shelfStyle
    private var headingGap: CGFloat { shelfStyle.headingGap }
    private var rowPadding: CGFloat { shelfStyle.rowPadding }
    private var posterWidth: CGFloat { shelfStyle.posterWidth(model.posterSize) }
    #endif

    var body: some View {
        if !home.cards.isEmpty {
            VStack(alignment: .leading, spacing: headingGap) {
                Text(BingeCopy.text("rail.title"))
                    #if os(tvOS)
                    .font(.system(size: 30, weight: .semibold))
                    #else
                    .font(shelfStyle.heading)
                    .frame(minHeight: shelfStyle.headingHeight)
                    #endif
                    .foregroundColor(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                    .pageMargin()
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .top, spacing: spacing) {
                        ForEach(home.cards) { card in
                            cardView(card)
                        }
                    }
                    .pageMargin()
                    #if os(tvOS)
                    .padding(.vertical, 28)
                    #endif
                }
                .encoreRail()
                if let notice = home.notice {
                    Text(notice.text)
                        .font(.callout)
                        .foregroundStyle(notice.isError ? Palette.accent : Palette.onBg)
                        .pageMargin()
                        .accessibilityIdentifier("binge-rail:message")
                }
            }
            .padding(.vertical, rowPadding)
            .accessibilityIdentifier("binge:rail")
            .tvNavigationFocusSection()
        }
    }

    private var spacing: CGFloat {
        #if os(tvOS)
        24
        #else
        shelfStyle.spacing
        #endif
    }

    @ViewBuilder
    private func cardView(_ card: BingeRailCard) -> some View {
        let key = Self.key(card)
        let label: String = {
            if case .open = card.kind { return BingeCopy.text("invite.open_plan", ["show": card.item.title]) }
            return [card.item.title, card.line, card.next, card.company].compactMap { $0 }.joined(separator: ", ")
        }()
        switch card.kind {
        case .plan:
            NavigationLink(value: Route.item(card.item.id)) { cardBody(card) }
                .posterButtonStyle()
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(label)
                .accessibilityIdentifier(key)
                .remoteControl(key, label: card.item.title) { navigation.navigate(to: .item(card.item.id)) }
        case .invitation, .open:
            Button { open(card) } label: { cardBody(card) }
                .posterButtonStyle()
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(label)
                .accessibilityHint(BingeCopy.text("act.join"))
                .accessibilityIdentifier(key)
                .remoteControl(key, label: card.item.title) { open(card) }
        }
    }

    private func cardBody(_ card: BingeRailCard) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            PosterCard(item: card.item, width: posterWidth)
            if let line = card.line {
                Text(line).font(lineFont).foregroundStyle(Palette.muted).lineLimit(2)
            }
            if let next = card.next {
                Text(next).font(lineFont).foregroundStyle(Palette.onBg).lineLimit(1)
            }
            if let company = card.company {
                Text(company).font(lineFont).foregroundStyle(Palette.muted).lineLimit(2)
            }
        }
        .frame(width: posterWidth, alignment: .leading)
    }

    private var lineFont: Font {
        #if os(tvOS)
        .system(size: 22, weight: .medium)
        #else
        .caption
        #endif
    }
}

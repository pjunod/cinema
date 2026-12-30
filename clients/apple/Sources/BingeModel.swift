import SwiftUI

/// A short sentence shown where the action happened (the strip, the rail or
/// the card), and announced to assistive technology. Each one is new, so the
/// same sentence twice is still said twice.
struct BingeNotice: Equatable {
    let id = UUID()
    let text: String
    let isError: Bool
}

@MainActor
func bingeAnnounce(_ text: String) {
    AccessibilityNotification.Announcement(text).post()
}

/// Who the caller may invite, read once and kept for five minutes: the start
/// dialog and the invitation names share it. It belongs to one person: a
/// different user starts it empty.
@MainActor
enum BingePeopleCache {
    private static var people: [BingePerson] = []
    private static var at: Date?
    private static var owner: Int?

    static func current(user: Int?) -> [BingePerson] { user == owner ? people : [] }

    static func load(_ api: PlurxAPI, user: Int?) async -> [BingePerson] {
        if user != owner { reset(); owner = user }
        if let at, Date().timeIntervalSince(at) < 300 { return people }
        if let answer = try? await api.bingePeople(), user == owner {
            people = answer.people ?? []
            at = Date()
        }
        return current(user: user)
    }

    static func reset() { people = []; at = nil; owner = nil }
}

/// Every read of a show's plan, per person: the last answer (so a season page
/// opened from its show, or the Up next card, draws at once) and the order
/// reads were sent in. A read overtaken by a newer read of the same show (a
/// slow poll after a write's re-read) is neither cached nor drawn.
@MainActor
enum BingeShowStore {
    struct Key: Hashable {
        let user: Int?
        let show: Int
    }
    private static var answers: [Key: BingeStatus] = [:]
    private static var sent: [Key: Int] = [:]
    private static var landed: [Key: Int] = [:]

    static func cached(show: Int, user: Int?) -> BingeStatus? { answers[Key(user: user, show: show)] }

    /// Number a read before it is sent.
    static func begin(show: Int, user: Int?) -> Int {
        let key = Key(user: user, show: show)
        sent[key, default: 0] += 1
        return sent[key]!
    }

    /// Keep an answer unless a newer read of the show has already landed,
    /// and hand it to every page showing that show for that person: a write
    /// whose own screen closed before it finished (the Up next card's Skip)
    /// still lands where the person is.
    static func land(_ answer: BingeStatus, show: Int, user: Int?, read: Int) -> Bool {
        let key = Key(user: user, show: show)
        guard read > landed[key, default: 0] else { return false }
        landed[key] = read
        answers[key] = answer
        for watcher in watchers.values { watcher(key, .answer(answer)) }
        return true
    }

    /// What a page showing a show hears from another screen.
    enum Event {
        /// A read of the show landed.
        case answer(BingeStatus)
        /// A write whose own screen has closed was refused: say it here.
        case refused(String)
    }

    private static var watchers: [UUID: (Key, Event) -> Void] = [:]

    /// Hear every landed answer and late refusal until `unwatch`.
    static func watch(_ id: UUID, _ heard: @escaping (Key, Event) -> Void) { watchers[id] = heard }
    static func unwatch(_ id: UUID) { watchers[id] = nil }

    /// Tell the pages showing this show that a write from a screen that has
    /// since closed (the Up next card's Skip) was refused.
    static func refused(_ text: String, show: Int, user: Int?) {
        let key = Key(user: user, show: show)
        for watcher in watchers.values { watcher(key, .refused(text)) }
    }

    /// Read a show's plan: nil when the answer was overtaken.
    static func read(_ api: PlurxAPI, show: Int, user: Int?) async throws -> BingeStatus? {
        let number = begin(show: show, user: user)
        let answer = try await api.bingeShow(show)
        return land(answer, show: show, user: user, read: number) ? answer : nil
    }

    static func reset() { answers = [:]; sent = [:]; landed = [:] }
}

/// Whether the signed-in person is an administrator, asked once per sign-in.
@MainActor
enum BingeViewerCache {
    private static var known: [Int: Bool] = [:]

    static func viewer(userId: Int?, api: PlurxAPI) async -> BingeViewer {
        if let userId, let admin = known[userId] { return BingeViewer(id: userId, isAdmin: admin) }
        guard let me = try? await api.me() else { return BingeViewer(id: userId) }
        known[me.id] = me.isAdmin == true
        return BingeViewer(id: me.id, isAdmin: me.isAdmin == true)
    }

    static func reset() { known = [:] }
}

/// Forget every binge answer: another person, or another server, is next.
@MainActor
func bingeResetCaches() {
    BingePeopleCache.reset()
    BingeViewerCache.reset()
    BingeShowStore.reset()
}

/// One show's binge, for its show, season and episode pages (pattern:
/// `OffloadStatusModel`). Plan events are asynchronous: a write answers at
/// once and its result shows through the next read, so every write re-reads,
/// and the `local` overlay draws the pending state. A failed read keeps the
/// last answer; an answer for another show, or older than one already shown,
/// is dropped. Nothing here ever holds up a page or playback.
@MainActor
final class BingeShowModel: ObservableObject {
    @Published private(set) var status: BingeStatus?
    @Published private(set) var people: [BingePerson] = []
    @Published private(set) var busy: BingeOp?
    @Published var notice: BingeNotice?
    @Published private(set) var viewer = BingeViewer()

    private(set) var showId: Int?
    private var generation = 0
    /// Whether this page has asked who the viewer is (for End as an admin).
    private var viewerChecked = false
    private var api: (@MainActor () -> PlurxAPI)?
    private var authFailure: (@MainActor (Error) -> Void)?

    static let pollInterval: Duration = .seconds(30)

    var role: BingeRole { bingeRole(status, viewer) }

    private let watcher = UUID()

    init(status: BingeStatus? = nil, viewer: BingeViewer = BingeViewer()) {
        self.status = status
        self.viewer = viewer
        // Another screen's read of this show (the Up next card's Skip, which
        // may finish after the card closed) is drawn here too. The store has
        // already dropped it if a newer read landed first.
        // A refusal for a write whose screen closed is said in this page's
        // message line (the strip, or the episode's Skip line).
        BingeShowStore.watch(watcher) { [weak self] key, event in
            guard let self, key.show == self.showId, key.user == self.viewer.id else { return }
            switch event {
            case .answer(let answer):
                if self.status != answer { self.status = answer }
            case .refused(let text):
                self.say(text, isError: true)
            }
        }
    }

    deinit {
        let watcher = self.watcher
        Task { @MainActor in BingeShowStore.unwatch(watcher) }
    }

    /// Point the model at a show (nil for a film or a special). A different
    /// show starts a new generation: late answers for the old one are dropped.
    func bind(showId: Int?, userId: Int?, api: @escaping @MainActor () -> PlurxAPI,
              authFailure: @escaping @MainActor (Error) -> Void = { _ in }) {
        self.api = api
        self.authFailure = authFailure
        // Another person (an account switch under a page still on screen)
        // starts over, as a different show does.
        let user = userId ?? viewer.id
        if user != viewer.id {
            viewer = BingeViewer(id: user)
            viewerChecked = false
            self.showId = nil
        }
        guard showId != self.showId else { return }
        generation &+= 1
        self.showId = showId
        notice = nil
        status = showId.flatMap { BingeShowStore.cached(show: $0, user: viewer.id) }
        people = BingePeopleCache.current(user: viewer.id)
    }

    /// Read the show's plan now.
    func refresh() async {
        guard let showId, let api else { return }
        let gen = generation
        let user = viewer.id
        let number = BingeShowStore.begin(show: showId, user: user)
        do {
            let answer = try await api().bingeShow(showId)
            guard gen == generation, BingeShowStore.land(answer, show: showId, user: user, read: number) else { return }
            await apply(answer, gen: gen)
        } catch {
            guard gen == generation, !(error is CancellationError) else { return }
            if bingeQuietRefusal(error) {
                guard BingeShowStore.land(.quietlyOff, show: showId, user: user, read: number) else { return }
                await apply(.quietlyOff, gen: gen)
            } else {
                // The last answer stays on screen; no toast from a read.
                authFailure?(error)
            }
        }
    }

    private func apply(_ answer: BingeStatus, gen: Int) async {
        // An unchanged answer publishes nothing, so a poll redraws nothing.
        if status != answer { status = answer }
        if !viewerChecked, let api {
            viewerChecked = true
            let known = await BingeViewerCache.viewer(userId: viewer.id ?? answer.me, api: api())
            guard gen == generation else { return }
            if known != viewer { viewer = known }
        }
        let local = answer.localState
        if !(local.invitations ?? []).isEmpty || !(local.invited ?? []).isEmpty, let api {
            let loaded = await BingePeopleCache.load(api(), user: viewer.id)
            guard gen == generation else { return }
            if loaded != people { people = loaded }
        }
    }

    /// Read now and then every 30 s until the task is cancelled: the caller
    /// runs it in a `.task` that ends when the page leaves the screen or the
    /// app leaves the foreground.
    func poll() async {
        while !Task.isCancelled {
            await refresh()
            try? await Task.sleep(for: Self.pollInterval)
        }
    }

    /// The people list for the start dialog.
    func loadPeople() async -> [BingePerson] {
        guard let api else { return people }
        let loaded = await BingePeopleCache.load(api(), user: viewer.id)
        if loaded != people { people = loaded }
        return loaded
    }

    /// One write. Nil when it worked (and the show has been re-read), else
    /// how its refusal renders.
    func perform(_ op: BingeOp, _ call: @escaping (PlurxAPI) async throws -> Void) async -> BingeErrorPlan? {
        // One write at a time: its controls stay disabled through every
        // redraw a poll causes, and a second press while it runs is dropped.
        guard let api, busy == nil else { return nil }
        busy = op
        defer { busy = nil }
        do {
            try await call(api())
            await refresh()
            return nil
        } catch is CancellationError {
            return nil
        } catch {
            authFailure?(error)
            let plan = bingeErrorPlan(error, op: op)
            if plan.reread { await refresh() }
            return plan
        }
    }

    /// A write from the strip or the episode page: its result is the strip's
    /// next read, and a refusal (or `success`) is said in the strip's own
    /// message line, which is where the person already is.
    func act(_ op: BingeOp, success: String? = nil, _ call: @escaping (PlurxAPI) async throws -> Void) async {
        guard busy == nil else { return }
        notice = nil
        if let plan = await perform(op, call) {
            say(plan.text, isError: true)
        } else if let success {
            say(success, isError: false)
        }
    }

    func say(_ text: String, isError: Bool) {
        notice = BingeNotice(text: text, isError: isError)
        bingeAnnounce(text)
    }
}

/// One card of the Home "Binging" rail.
struct BingeRailCard: Identifiable, Equatable {
    enum Kind: Equatable {
        /// An invitation from another person: opens the accept card.
        case invitation(BingeInvitation)
        /// A plan the owner opened that the person is not in: opens the join card.
        case open(planId: Int)
        /// A plan the person is in: opens the show.
        case plan(planId: Int)
    }
    let id: String
    let kind: Kind
    let item: Item
    let line: String?
    let next: String?
    /// The other people in the plan.
    var company: String?
}

/// The Home "Binging" rail (frame 4): invitations first, then the plans.
/// Read while Home is on screen; a failed read keeps the cards shown.
@MainActor
final class BingeHomeModel: ObservableObject {
    @Published private(set) var cards: [BingeRailCard] = []
    @Published private(set) var overview: BingeOverview?
    @Published var notice: BingeNotice?
    private(set) var people: [BingePerson] = []
    private var items: [Int: Item] = [:]
    /// Whose rail this is, and the order overview reads were sent in: an
    /// answer overtaken by a newer one is dropped.
    private var owner: Int?
    private var sent = 0
    private var landed = 0

    init(cards: [BingeRailCard] = []) { self.cards = cards }

    /// The cards for an overview, given the show items it names. Pure, so the
    /// rail's order and lines are tested from the shared fixture.
    nonisolated static func cards(_ overview: BingeOverview?, items: [Int: Item], people: [BingePerson], viewer: BingeViewer) -> [BingeRailCard] {
        guard let overview, overview.supported != false else { return [] }
        let local = overview.local ?? BingeLocal()
        let me = overview.me ?? viewer.id
        var out: [BingeRailCard] = []
        for invitation in local.invitations ?? [] {
            guard let show = invitation.show, let item = items[show] else { continue }
            let text = BingeCopy.text("invite.received", ["name": bingePersonName(invitation.inviter, people: people), "show": item.title])
            out.append(BingeRailCard(id: "inv-\(invitation.id)", kind: .invitation(invitation), item: item, line: text, next: nil))
        }
        for plan in overview.plans ?? [] {
            guard let show = plan.show, let item = items[show], let planId = plan.planId else { continue }
            let line = bingeRailLine(plan, people: people)
            let own = (plan.members ?? []).first { $0.userId != nil && $0.userId == me }
            var next: String?
            if let own, own.state == .paused {
                next = BingeCopy.text("member.paused", ["name": BingeCopy.text("member.you")])
            } else if let own, let ref = own.next {
                next = BingeCopy.text("rail.next", ["s": ref.season, "e": ref.episode])
            }
            out.append(BingeRailCard(id: "plan-\(planId)", kind: .plan(planId: planId), item: item, line: line, next: next,
                                     company: bingeRailWith(plan, me: me)))
        }
        // Plans the owner opened that this person is not in: Join, taken at once.
        for plan in bingeOpenPlans(overview) {
            guard let show = plan.show, let item = items[show], let planId = plan.planId else { continue }
            out.append(BingeRailCard(id: "open-\(planId)", kind: .open(planId: planId), item: item,
                                     line: BingeCopy.text("rail.open"), next: nil))
        }
        return out
    }

    func refresh(api: PlurxAPI, viewer: BingeViewer) async {
        if viewer.id != owner {
            owner = viewer.id
            items = [:]; people = []; overview = nil; notice = nil
            if !cards.isEmpty { cards = [] }
        }
        sent += 1
        let number = sent
        guard let answer = try? await api.bingeOverview(), !Task.isCancelled,
              viewer.id == owner, number > landed else { return }
        landed = number
        overview = answer
        guard answer.supported != false else {
            if !cards.isEmpty { cards = [] }
            return
        }
        let local = answer.local ?? BingeLocal()
        var ids: [Int] = []
        for id in (answer.plans ?? []).compactMap(\.show) + (local.invitations ?? []).compactMap(\.show) + bingeOpenPlans(answer).compactMap(\.show) where !ids.contains(id) {
            ids.append(id)
        }
        // A show's title and poster are read once, not on every poll; a card
        // whose show cannot be read is left out.
        for id in ids.prefix(24) where items[id] == nil {
            if let detail = try? await api.item(id) { items[id] = detail.item }
            if Task.isCancelled { return }
        }
        if !(local.invitations ?? []).isEmpty { people = await BingePeopleCache.load(api, user: viewer.id) }
        guard viewer.id == owner, number == landed else { return }
        let next = Self.cards(answer, items: items, people: people, viewer: viewer)
        if next != cards { cards = next }
    }

    func poll(api: @escaping @MainActor () -> PlurxAPI, viewer: BingeViewer) async {
        while !Task.isCancelled {
            await refresh(api: api(), viewer: viewer)
            try? await Task.sleep(for: BingeShowModel.pollInterval)
        }
    }

    func say(_ text: String, isError: Bool) {
        notice = BingeNotice(text: text, isError: isError)
        bingeAnnounce(text)
    }
}

/// What a page's binge poll is keyed on: its show, and whether the app is in
/// front. Either changing ends the old poll and starts (or skips) a new one.
struct BingePollKey: Equatable {
    let showId: Int?
    let active: Bool
}

import Foundation

// Binge plans: the wire models, the API calls and the pure model the binge
// screens draw from (docs/features/PIPELINE-CONTRACT-BINGE.md, "Screens").
// Nothing here touches a view, a clock or the network on its own: who the
// viewer is to a plan, what an episode's badge says, what the Up next card
// shows and how a refusal reads are all decided here, over the same shared
// fixtures (`tests/contracts/binge/`) the web and Android clients read.
// Cinema computes no window: every line is something the read said.

// MARK: - Wire models

/// An enum read from Curator that a newer Curator may extend. A value this
/// build does not know decodes as `.unknown` rather than failing the read.
protocol BingeOpenEnum: RawRepresentable, Decodable, Equatable where RawValue == String {
    static var unknown: Self { get }
}

extension BingeOpenEnum {
    init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = Self(rawValue: raw) ?? .unknown
    }
}

enum BingePlanState: String, BingeOpenEnum {
    case none, pendingApproval = "pending_approval", active, caughtUp = "caught_up"
    case dormant, complete, ended, declined, unknown
}

enum BingeWaiting: String, BingeOpenEnum {
    case space, floor, approval, packOverBudget = "pack_over_budget"
    case libraryBlocked = "library_blocked", group, join, unknown
}

enum BingeMemberState: String, BingeOpenEnum {
    case active, paused, left, unknown
}

enum BingeEpisodePhase: String, BingeOpenEnum {
    case offloaded, kept, ready, downloading, searching
    case waitingSpace = "waiting_space", notAired = "not_aired", notInWindow = "not_in_window", unknown
}

enum BingeKeptReason: String, BingeOpenEnum {
    case keepAfter = "keep_after", waitingFor = "waiting_for", wait, skipWait = "skip_wait"
    case inProgress = "in_progress", held, sync, offloadUnavailable = "offload_unavailable", unknown
}

/// A time from the read in unix seconds. Curator may send seconds or an ISO
/// string; anything else reads as no time.
struct BingeTime: Decodable, Equatable {
    let seconds: Int?

    init(seconds: Int?) { self.seconds = seconds }

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if container.decodeNil() { seconds = nil; return }
        if let value = try? container.decode(Int.self) { seconds = value; return }
        if let value = try? container.decode(Double.self), value.isFinite { seconds = Int(value); return }
        if let text = try? container.decode(String.self) { seconds = Self.parse(text); return }
        seconds = nil
    }

    /// The ISO forms the web's `Date.parse` reads: a year, a month or a day
    /// alone (UTC), or a date and time with or without seconds, a fraction
    /// and an offset (`Z`, `+02:00`, `+0200`). A time with no offset is the
    /// device's local time, as ECMAScript says. Anything else is no time.
    static func parse(_ text: String, timeZone: TimeZone = .current) -> Int? {
        let pattern = #"^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?(?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.(\d+))?)?(Z|[+-]\d{2}:?\d{2})?)?$"#
        guard let regex = try? NSRegularExpression(pattern: pattern),
              let found = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)) else { return nil }
        func group(_ i: Int) -> String? {
            Range(found.range(at: i), in: text).map { String(text[$0]) }
        }
        func number(_ i: Int) -> Int? { group(i).flatMap { Int($0) } }
        guard let year = number(1) else { return nil }
        let month = number(2) ?? 1, day = number(3) ?? 1
        let hasTime = group(4) != nil
        let hour = number(4) ?? 0, minute = number(5) ?? 0, second = number(6) ?? 0
        guard (1...12).contains(month), (1...31).contains(day), hour <= 24, minute <= 59, second <= 59,
              hour < 24 || (minute == 0 && second == 0) else { return nil }
        var zone = TimeZone(identifier: "UTC")!
        if let offset = group(8) {
            if offset != "Z" {
                let digits = offset.dropFirst().filter(\.isNumber)
                guard digits.count == 4, let hours = Int(digits.prefix(2)), let minutes = Int(digits.suffix(2)),
                      hours <= 23, minutes <= 59 else { return nil }
                let sign = offset.hasPrefix("-") ? -1 : 1
                zone = TimeZone(secondsFromGMT: sign * (hours * 3600 + minutes * 60))!
            }
        } else if hasTime {
            zone = timeZone
        }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = zone
        let parts = DateComponents(year: year, month: month, day: day, hour: hour, minute: minute, second: second)
        // A day the month does not have (Feb 30) is no time, not March 2.
        guard let first = calendar.date(from: DateComponents(year: year, month: month)),
              calendar.range(of: .day, in: .month, for: first)?.contains(day) == true,
              let date = calendar.date(from: parts) else { return nil }
        // Milliseconds, as JS keeps them, then whole seconds rounded down.
        let fraction = group(7).map { Double("0." + $0.prefix(3)) ?? 0 } ?? 0
        return Int((date.timeIntervalSince1970 + fraction).rounded(.down))
    }
}

/// `{season, episode}`: a point in a show, by number.
struct BingeEpisodeRef: Codable, Equatable, Hashable {
    var season: Int
    var episode: Int
}

struct BingeRequestedBy: Decodable, Equatable {
    var userId: Int?
    var user: String?
}

struct BingeDefaults: Decodable, Equatable {
    var lookahead: Int?
    var keepAfter: Int?
    var pauseDays: Int?
}

struct BingeMember: Decodable, Equatable {
    var userId: Int?
    var user: String?
    var state: BingeMemberState?
    var next: BingeEpisodeRef?
    var pausesAt: BingeTime?
}

struct BingeEpisodeEntry: Decodable, Equatable {
    var season: Int
    var episode: Int
    var state: BingeEpisodePhase?
    var reason: BingeKeptReason?
    var progress: Double?
    var airDate: String?
    var waitingFor: [Int?]?
}

struct BingeStarting: Decodable, Equatable {
    var show: Int?
    var from: BingeEpisodeRef?
    var at: BingeTime?
    var accepted: Bool?
    var leaving: Bool?
}

/// An invitation, received (`inviter`) or sent (`invitee`).
struct BingeInvitation: Decodable, Equatable, Identifiable {
    var id: String
    var show: Int?
    var inviter: Int?
    var invitee: Int?
    var planId: Int?
    var createdAt: BingeTime?
}

struct BingeSkip: Decodable, Equatable {
    var episode: Int?
    var at: BingeTime?
}

/// This server's own state for the caller: pending starts, asks, joins and
/// leaves (plan ids), invitations and skips.
struct BingeLocal: Decodable, Equatable {
    var starting: [BingeStarting]? = nil
    var asked: [Int]? = nil
    var joined: [Int]? = nil
    var leaving: [Int]? = nil
    var invitations: [BingeInvitation]? = nil
    var invited: [BingeInvitation]? = nil
    var skips: [BingeSkip]? = nil
}

/// `GET /binge/shows/{id}`, and each entry of `GET /binge`'s `plans`.
struct BingeStatus: Decodable, Equatable {
    var supported: Bool? = nil
    var reason: String? = nil
    var planId: Int? = nil
    var state: BingePlanState? = nil
    var waiting: BingeWaiting? = nil
    var waitingFor: [Int?]? = nil
    var requestedBy: BingeRequestedBy? = nil
    var approver: String? = nil
    /// Why the owner declined, sent only to the person who asked.
    var declinedReason: String? = nil
    var lookahead: Int? = nil
    var keepAfter: Int? = nil
    var pauseDays: Int? = nil
    var defaults: BingeDefaults? = nil
    var members: [BingeMember]? = nil
    var episodes: [BingeEpisodeEntry]? = nil
    /// The local show item: the read's own show, or an overview plan's match.
    var show: Int? = nil
    /// The caller's own user id.
    var me: Int? = nil
    var local: BingeLocal? = nil
    /// The owner opened this plan: anyone's join on it is accepted at once.
    /// Such a plan has no requester (`requested_by` is null).
    var open: Bool? = nil

    static let quietlyOff = BingeStatus(supported: false, reason: "no_show")
}

/// `GET /binge`.
struct BingeOverview: Decodable, Equatable {
    var supported: Bool? = nil
    var reason: String? = nil
    var plans: [BingeStatus]? = nil
    /// Plans the owner opened that the person is not in, each with a local `show`.
    var openPlans: [BingeStatus]? = nil
    var me: Int? = nil
    var local: BingeLocal? = nil
}

struct BingePerson: Decodable, Equatable, Identifiable, Hashable {
    var id: Int
    var username: String
}

struct BingePeopleAnswer: Decodable {
    var supported: Bool? = nil
    var people: [BingePerson]? = nil
}

/// Every write answers a small object the screens do not need: the result
/// shows through the next read. Decoding (rather than discarding) the body
/// keeps a refusal's typed code.
struct BingeAck: Decodable {}

private struct BingeEmptyBody: Encodable {}
private struct BingeStartBody: Encodable { var from: BingeEpisodeRef; var invite: [Int] }
private struct BingeFromBody: Encodable { var from: BingeEpisodeRef? }

// MARK: - API

extension PlurxAPI {
    private static func bingePathPart(_ id: String) -> String {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        return id.addingPercentEncoding(withAllowedCharacters: allowed) ?? id
    }

    func bingeShow(_ showId: Int) async throws -> BingeStatus { try await getTagsJSON("binge/shows/\(showId)") }
    func bingeOverview() async throws -> BingeOverview { try await getTagsJSON("binge") }
    func bingePeople() async throws -> BingePeopleAnswer { try await getTagsJSON("binge/people") }

    func bingeStart(showId: Int, from: BingeEpisodeRef, invite: [Int]) async throws {
        let _: BingeAck = try await postTagsJSON("binge/shows/\(showId)/start", body: BingeStartBody(from: from, invite: invite))
    }
    func bingeJoin(showId: Int, from: BingeEpisodeRef?) async throws {
        let _: BingeAck = try await postTagsJSON("binge/shows/\(showId)/join", body: BingeFromBody(from: from))
    }
    func bingeLeave(showId: Int) async throws {
        let _: BingeAck = try await postTagsJSON("binge/shows/\(showId)/leave", body: BingeEmptyBody())
    }
    func bingeEnd(showId: Int) async throws {
        let _: BingeAck = try await postTagsJSON("binge/shows/\(showId)/end", body: BingeEmptyBody())
    }
    func bingeSkip(episodeId: Int) async throws {
        let _: BingeAck = try await postTagsJSON("binge/episodes/\(episodeId)/skip", body: BingeEmptyBody())
    }
    func bingeUnskip(episodeId: Int) async throws {
        let _: BingeAck = try await deleteBridgeJSON("binge/episodes/\(episodeId)/skip")
    }
    func bingeAccept(invitation: String, from: BingeEpisodeRef?) async throws {
        let _: BingeAck = try await postTagsJSON("binge/invitations/\(Self.bingePathPart(invitation))/accept", body: BingeFromBody(from: from))
    }
    func bingeDecline(invitation: String) async throws {
        let _: BingeAck = try await postTagsJSON("binge/invitations/\(Self.bingePathPart(invitation))/decline", body: BingeEmptyBody())
    }
    /// 204, so there is no body to keep: a 404 is read from the status.
    func bingeTakeBack(invitation: String) async throws {
        try await deleteBridgeNoContent("binge/invitations/\(Self.bingePathPart(invitation))")
    }
}

// MARK: - Copy

/// Every string the binge screens show. `tests/contracts/binge/copy.json` is
/// the same table and `BingeTests` holds them equal, so the three clients
/// cannot drift. Checked against the owner's mockups on 2026-12-26.
enum BingeCopy {
    static let table: [String: String] = [
        "consent": "Joining shares what you watch of this show with Curator, by name, even if \"Send watch state to Curator\" is off. The binge's members, whoever started it and this server's admins can see which episode you are on.",
        "just_watch_title": "Just watch, don't join",
        "just_watch_body": "Episodes you're watching are kept for up to 21 days. Curator is told someone is watching, not who. In a small household it may still be easy to guess.",
        "what_comes_back": "Episodes from your starting point that were removed will be downloaded again, as space allows.",
        "pause_rule": "If you stop watching for {pause_days} days while an episode is ready for you, you're paused and stop holding episodes. Play the show to pick up again.",
        "rules.window": "Keeps {lookahead} ready ahead of each person, and {keep_after} behind.",
        "rules.removal": "An episode this binge downloaded is removed once nobody in it is waiting for it. Anyone who is paused or skipped it isn't waited for. It never removes episodes that were already in the library.",
        "rules.approval": "{approver} approves a binge before it starts. After that, the first episode can take a while.",
        "rules.approval_unnamed": "The server's owner approves a binge before it starts. After that, the first episode can take a while.",
        "state.pending_approval": "Waiting for {approver} to approve",
        "state.active": "Binging · keeping {lookahead} ready",
        "state.caught_up": "Caught up · new episodes arrive as they air",
        "state.dormant": "Paused · nobody is watching right now",
        "state.open": "Open binge · anyone can join",
        "state.complete": "Finished · everyone has watched the last episode",
        "state.ended": "This binge has ended",
        "state.declined": "{approver} declined this binge",
        "state.declined_unnamed": "This binge was declined",
        "state.declined_reason": "Reason: {reason}",
        "waiting.space": "Waiting for space",
        "waiting.floor": "Waiting for space on the server",
        "waiting.approval": "Waiting for approval",
        "waiting.pack_over_budget": "The next season only comes as a pack that is too large for this binge",
        "waiting.library_blocked": "Waiting: the library already has a copy that blocks this one",
        "waiting.group": "Waiting for {names} to catch up",
        "waiting.group_unknown": "Waiting for others to catch up",
        "waiting.join": "Waiting for someone to join",
        "member.you": "You",
        "member.next": "{name} · next S{s} E{e}",
        "member.paused": "{name} · paused",
        "warn.pausing": "You'll stop holding episodes in {days}",
        "warn.paused": "You're paused. Pick up at S{s} E{e}?",
        "local.starting": "Asked · waiting for an answer",
        "local.from": "Starting at S{s} E{e}",
        "local.asked": "Asked to join",
        "local.joining": "Joining…",
        "local.leaving": "Leaving",
        "ep.ready": "Ready",
        "ep.downloading": "Downloading {pct}%",
        "ep.searching": "Searching",
        "ep.waiting_space": "Waiting for space",
        "ep.not_aired": "Airs {date}",
        "ep.not_in_window": "Not downloaded yet",
        "ep.offloaded": "Removed after watching",
        "ep.kept.keep_after": "Kept a little longer",
        "ep.kept.waiting_for": "Kept for {names}",
        "ep.kept.waiting_for_unknown": "Kept for someone",
        "ep.kept.wait": "Kept · just watched",
        "ep.kept.skip_wait": "Kept · waiting on a skipped episode",
        "ep.kept.in_progress": "Kept · being watched",
        "ep.kept.held": "Kept · someone is watching",
        "ep.kept.sync": "Kept · checking with the server",
        "ep.kept.offload_unavailable": "Kept",
        "ep.skipped": "Skipped",
        "act.start": "Start a binge",
        "act.start_submit": "Start",
        "start.title": "Binge {show}",
        "act.ask": "Ask {approver}",
        "act.start_at": "Start at",
        "act.season": "Season",
        "act.episode": "Episode",
        "act.members": "Who's binging",
        "act.invite_note": "Invited · chooses a starting point when they accept",
        "act.invite_limit": "You can invite up to {max} people.",
        "act.ask_join": "Ask to join",
        "act.join": "Join",
        "act.accept": "Accept",
        "act.decline": "Decline",
        "act.leave": "Leave binge",
        "act.leave_confirm": "Leave this binge? Episodes are no longer kept ready for you.",
        "act.stay": "Stay",
        "act.end": "End binge",
        "act.end_confirm": "End this binge for everyone? Episodes already downloaded stay in the library.",
        "act.keep": "Keep",
        "act.withdraw": "Withdraw",
        "act.take_back": "Take back",
        "act.pick_up": "Pick up at S{s} E{e}",
        "act.skip": "Skip this episode",
        "act.undo_skip": "Undo skip",
        "act.cancel": "Cancel",
        "act.close": "Close",
        "act.ok": "OK",
        "act.try_again": "Try again",
        "toast.asked": "Asked",
        "toast.unskipped": "Skip removed here. The episode stays skipped for the binge.",
        "toast.taken_back": "Invitation taken back",
        "invite.received": "{name} invited you to binge {show}",
        "invite.sent": "Invited {name}",
        "invite.open_plan": "Open binge · join {show}",
        "rail.title": "Binging",
        "rail.next": "Next S{s} E{e}",
        "rail.with": "With {names}",
        "rail.open": "Open to join",
        "upnext.kicker": "Up next",
        "upnext.ready": "Up next in {n}",
        "upnext.play": "Play now",
        "upnext.cancel": "Cancel",
        "upnext.almost": "Almost ready · {pct}%",
        "upnext.almost_plain": "Almost ready",
        "upnext.almost_auto": "Plays by itself once it's ready.",
        "upnext.almost_manual": "You can play it once it's ready.",
        "upnext.unavailable": "Not available yet",
        "upnext.missing": "The file for this episode is missing.",
        "upnext.group": "Waiting for {names} to catch up",
        "upnext.group_unknown": "Waiting for others to catch up",
        "upnext.group_body": "The binge is out of space until they catch up, pause or leave.",
        "err.upgrading": "The server is being upgraded. Try again in a few minutes.",
        "err.unsupported": "This Curator doesn't support binge plans.",
        "err.no_curator": "Binge plans need Curator to be connected.",
        "err.already_starting": "Your binge for this show is still being set up. Try again shortly.",
        "err.not_startable": "A binge can't be started on this show.",
        "err.plan_exists": "This show already has a binge. You can join it from the show's page.",
        "err.no_open_plan": "The binge hasn't opened yet. Try again shortly.",
        "err.not_pending": "This invitation was already answered or has expired.",
        "err.curator_unreachable": "Curator can't be reached right now. Try again.",
        "err.forbidden": "You can't do that for this binge.",
        "err.generic": "Something went wrong. Try again.",
    ]

    /// A string with its `{name}` holes filled. A hole with no value stays
    /// visible rather than reading as an empty gap; an unknown key is itself.
    static func text(_ key: String, _ vars: [String: CustomStringConvertible] = [:]) -> String {
        guard let template = table[key] else { return key }
        var out = ""
        var rest = Substring(template)
        while let open = rest.firstIndex(of: "{") {
            out += rest[..<open]
            let after = rest.index(after: open)
            guard let close = rest[after...].firstIndex(of: "}") else { out += rest[open...]; return out }
            let name = String(rest[after..<close])
            if let value = vars[name] { out += value.description } else { out += rest[open...close] }
            rest = rest[rest.index(after: close)...]
        }
        return out + rest
    }

    static func has(_ key: String) -> Bool { table[key] != nil }
}

// MARK: - The pure model

/// The most people one start may invite (the server's MAX_INVITES).
let bingeMaxInvites = 20
/// A member's own pause is announced this far ahead.
let bingePauseWarnDays = 3

/// Who is looking: their user id when the read does not name it as `me`,
/// and whether they are an administrator (who may end any plan).
struct BingeViewer: Equatable {
    var id: Int? = nil
    var isAdmin = false
}

/// Who the viewer is to this show's binge (PHASE3-PLAN §1). `off` draws
/// nothing at all.
enum BingeRole: String, Equatable {
    case off, noPlan = "no_plan", starting, invited, asked, member, leaving, outsider
}

/// "1 episode", "3 episodes".
func bingeCount(_ n: Int, _ one: String, _ many: String) -> String { "\(n) \(n == 1 ? one : many)" }

/// Names as a sentence fragment: "Sam", "Sam and Mia", "Sam, Mia and Jo".
func bingeJoinNames(_ names: [String]) -> String {
    guard names.count >= 2 else { return names.joined() }
    return names.dropLast().joined(separator: ", ") + " and " + names[names.count - 1]
}

/// "Jan 8, 2027" from an ISO date, without the device's locale.
func bingeDate(_ iso: String?) -> String {
    guard let iso, iso.count >= 10 else { return iso ?? "" }
    let parts = iso.prefix(10).split(separator: "-")
    guard parts.count == 3, let year = Int(parts[0]), let month = Int(parts[1]), let day = Int(parts[2]),
          (1...12).contains(month) else { return iso }
    let names = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
    return "\(names[month - 1]) \(day), \(year)"
}

/// A plan is open while Curator has not ended or declined it.
func bingePlanOpen(_ state: BingePlanState?) -> Bool {
    guard let state else { return false }
    return state != .none && state != .ended && state != .declined
}

/// Whether the owner opened this plan (Curator ADR 0033 §2): anyone joins it
/// at once, with no one's OK.
func bingeOpenToJoin(_ status: BingeStatus?) -> Bool {
    guard let status else { return false }
    return status.open == true && bingePlanOpen(status.state)
}

/// What an outsider is offered: `join` (accepted at once) or `ask`.
enum BingeJoinKind: String, Equatable { case join, ask }

func bingeJoinKind(_ status: BingeStatus?) -> BingeJoinKind { bingeOpenToJoin(status) ? .join : .ask }

/// The plans the owner opened that the viewer may join, from the overview's
/// `open_plans`. A read can be anonymous or a moment old, so a plan the viewer
/// already asked to join, joined, is leaving, is in (`plans`), or is starting
/// on the show is left out here.
func bingeOpenPlans(_ overview: BingeOverview?) -> [BingeStatus] {
    guard let overview, overview.supported != false, let open = overview.openPlans else { return [] }
    let local = overview.local ?? BingeLocal()
    var mine = Set((local.asked ?? []) + (local.joined ?? []) + (local.leaving ?? []))
    for plan in overview.plans ?? [] { if let id = plan.planId { mine.insert(id) } }
    let starting = Set((local.starting ?? []).compactMap(\.show))
    return open.filter { plan in
        guard let id = plan.planId, bingePlanOpen(plan.state), !mine.contains(id) else { return false }
        if let show = plan.show, starting.contains(show) { return false }
        return true
    }
}

extension BingeStatus {
    var isOff: Bool { supported == false }
    var localState: BingeLocal { local ?? BingeLocal() }

    /// The caller's local user id: the read names it as `me`.
    func me(_ viewer: BingeViewer) -> Int? { me ?? viewer.id }

    /// The viewer's own `members` row, if the read lists them.
    func ownMember(_ viewer: BingeViewer) -> BingeMember? {
        guard let id = me(viewer) else { return nil }
        return (members ?? []).first { $0.userId == id }
    }

    func role(_ viewer: BingeViewer) -> BingeRole { bingeRole(self, viewer) }
}

func bingeRole(_ status: BingeStatus?, _ viewer: BingeViewer) -> BingeRole {
    guard let status, !status.isOff else { return .off }
    let local = status.localState
    // A start the person withdrew, or a plan they are leaving, is pending:
    // nothing else may be offered until Curator has taken it back.
    if !(local.leaving ?? []).isEmpty || (local.starting ?? []).contains(where: { $0.leaving == true }) { return .leaving }
    // Declined: the poller may not have cleared the membership or the accepted
    // start yet. A start still on its way is a newer request.
    if status.state == .declined, !(local.starting ?? []).contains(where: { $0.accepted != true }) { return .noPlan }
    if !(local.joined ?? []).isEmpty { return .member }
    if !(local.asked ?? []).isEmpty { return .asked }
    // A start that is not yet a membership: unanswered, or accepted by
    // Curator but not yet absorbed into `joined` by the plan poller. Either
    // way the person started this plan, so Start and Ask to join must not be
    // offered.
    if (local.starting ?? []).contains(where: { $0.leaving != true }) { return .starting }
    if !(local.invitations ?? []).isEmpty { return .invited }
    if bingePlanOpen(status.state) { return .outsider }
    return .noPlan
}

/// A member's own state: `paused` from their row, else `active`.
func bingeMemberState(_ status: BingeStatus?, _ viewer: BingeViewer) -> BingeMemberState {
    status?.ownMember(viewer)?.state == .paused ? .paused : .active
}

/// The requester or an admin may end an open plan.
func bingeCanEnd(_ status: BingeStatus?, _ viewer: BingeViewer) -> Bool {
    guard let status, bingePlanOpen(status.state) else { return false }
    if viewer.isAdmin { return true }
    guard let id = status.me(viewer), let requester = status.requestedBy?.userId else { return false }
    return requester == id
}

/// An active member may skip a regular episode.
func bingeCanSkip(_ status: BingeStatus?, _ viewer: BingeViewer) -> Bool {
    bingeRole(status, viewer) == .member && bingeMemberState(status, viewer) == .active
}

/// Display names for local user ids, from the read's own `members` (and the
/// invitable people, when known). Unknown people (`nil`, or an id nobody
/// named) are counted, never guessed.
func bingeNames(_ status: BingeStatus?, _ ids: [Int?], people: [BingePerson] = []) -> (known: [String], unknown: Int) {
    var known: [String] = []
    var unknown = 0
    for id in ids {
        let member = id.flatMap { id in (status?.members ?? []).first { $0.userId == id && !($0.user ?? "").isEmpty } }
        let name = member?.user ?? id.flatMap { id in people.first { $0.id == id }?.username }
        if let name, !name.isEmpty {
            if !known.contains(name) { known.append(name) }
        } else {
            unknown += 1
        }
    }
    return (known, unknown)
}

/// "Sam", "Sam and others", or nil when nobody is known.
func bingeNameText(_ names: (known: [String], unknown: Int)) -> String? {
    guard !names.known.isEmpty else { return nil }
    return names.unknown > 0 ? names.known.joined(separator: ", ") + " and others" : bingeJoinNames(names.known)
}

/// A person's name from the invitable list, or "Someone".
func bingePersonName(_ id: Int?, people: [BingePerson]) -> String {
    id.flatMap { id in people.first { $0.id == id }?.username } ?? "Someone"
}

/// The plan's state line and waiting line for the strip and the Home rail. A
/// declined plan waits for nothing; its second line is the owner's reason.
func bingeStatusLine(_ status: BingeStatus?, people: [BingePerson] = []) -> (state: String?, waiting: String?) {
    guard let status, !status.isOff else { return (nil, nil) }
    let approver = status.approver ?? "the approver"
    let state: String?
    switch status.state {
    case .pendingApproval?: state = BingeCopy.text("state.pending_approval", ["approver": approver])
    case .active?: state = BingeCopy.text("state.active", ["lookahead": bingeCount(status.lookahead ?? 0, "episode", "episodes")])
    case .caughtUp?: state = BingeCopy.text("state.caught_up")
    case .dormant?: state = BingeCopy.text(status.open == true ? "state.open" : "state.dormant")
    case .complete?: state = BingeCopy.text("state.complete")
    case .ended?: state = BingeCopy.text("state.ended")
    case .declined?:
        state = (status.approver ?? "").isEmpty ? BingeCopy.text("state.declined_unnamed") : BingeCopy.text("state.declined", ["approver": approver])
    default: state = nil
    }
    var waiting: String?
    if status.state == .declined {
        if let reason = status.declinedReason, !reason.isEmpty { waiting = BingeCopy.text("state.declined_reason", ["reason": reason]) }
    } else if status.waiting == .group {
        let who = bingeNameText(bingeNames(status, status.waitingFor ?? [], people: people))
        waiting = who.map { BingeCopy.text("waiting.group", ["names": $0]) } ?? BingeCopy.text("waiting.group_unknown")
    } else if let value = status.waiting, value != .unknown, BingeCopy.has("waiting.\(value.rawValue)") {
        waiting = BingeCopy.text("waiting.\(value.rawValue)")
    }
    return (state, waiting)
}

/// The Home rail's line for a plan: what it is waiting for, else its state. A
/// plan nobody approved keeps its state line, which names the approver.
func bingeRailLine(_ plan: BingeStatus, people: [BingePerson] = []) -> String? {
    let line = bingeStatusLine(plan, people: people)
    return plan.state == .pendingApproval || plan.state == .declined ? line.state : line.waiting ?? line.state
}

/// "With Sam and Mia": the other people watching along, or nil when there are
/// none. Someone paused holds nothing, so they are not named.
func bingeRailWith(_ plan: BingeStatus, me: Int?) -> String? {
    var names: [String] = []
    for member in plan.members ?? [] where member.state == .active && (member.userId == nil || member.userId != me) {
        guard let name = member.user, !name.isEmpty, !names.contains(name) else { continue }
        names.append(name)
    }
    return names.isEmpty ? nil : BingeCopy.text("rail.with", ["names": bingeJoinNames(names)])
}

/// The read's entry for one episode, matched by number.
func bingeEpisodeEntry(_ status: BingeStatus?, season: Int, episode: Int) -> BingeEpisodeEntry? {
    (status?.episodes ?? []).first { $0.season == season && $0.episode == episode }
}

/// Whether this person skipped the episode item here.
func bingeSkipped(_ status: BingeStatus?, itemId: Int?) -> Bool {
    guard let itemId else { return false }
    return (status?.localState.skips ?? []).contains { $0.episode == itemId }
}

/// Curator's progress as a whole percent: 0…1 or 0…100.
func bingePercent(_ progress: Double?) -> Int {
    guard let n = progress, n.isFinite, n >= 0 else { return 0 }
    return min(100, Int((n <= 1 ? n * 100 : n).rounded()))
}

/// The badge one episode row carries: text and a symbol, never colour alone.
struct BingeBadge: Equatable {
    let state: String
    let text: String
    let symbol: String
}

private let bingeBadgeSymbols: [String: String] = [
    "ready": "checkmark.circle", "downloading": "arrow.down.circle", "searching": "magnifyingglass",
    "waiting_space": "ellipsis.circle", "not_aired": "clock", "not_in_window": "circle.dashed",
    "offloaded": "tray.and.arrow.up", "kept": "pause.circle", "skipped": "forward.end",
]

/// An unknown state or reason gives no badge; season 0 never shows one.
func bingeBadge(_ status: BingeStatus?, season: Int, episode: Int, itemId: Int? = nil, people: [BingePerson] = []) -> BingeBadge? {
    guard let status, !status.isOff, season > 0 else { return nil }
    if bingeSkipped(status, itemId: itemId) {
        return BingeBadge(state: "skipped", text: BingeCopy.text("ep.skipped"), symbol: bingeBadgeSymbols["skipped"]!)
    }
    guard let entry = bingeEpisodeEntry(status, season: season, episode: episode), let phase = entry.state else { return nil }
    func badge(_ text: String) -> BingeBadge {
        BingeBadge(state: phase.rawValue, text: text, symbol: bingeBadgeSymbols[phase.rawValue] ?? "circle")
    }
    switch phase {
    case .ready, .searching, .waitingSpace, .notInWindow, .offloaded:
        return badge(BingeCopy.text("ep.\(phase.rawValue)"))
    case .downloading:
        return badge(BingeCopy.text("ep.downloading", ["pct": bingePercent(entry.progress)]))
    case .notAired:
        return badge(BingeCopy.text("ep.not_aired", ["date": bingeDate(entry.airDate)]))
    case .kept:
        guard let reason = entry.reason, reason != .unknown else { return nil }
        if reason == .waitingFor {
            let who = bingeNameText(bingeNames(status, entry.waitingFor ?? [], people: people))
            return badge(who.map { BingeCopy.text("ep.kept.waiting_for", ["names": $0]) } ?? BingeCopy.text("ep.kept.waiting_for_unknown"))
        }
        let key = "ep.kept.\(reason.rawValue)"
        return BingeCopy.has(key) ? badge(BingeCopy.text(key)) : nil
    case .unknown:
        return nil
    }
}

/// The viewer's pause notice: paused (with where to pick up), or pausing soon.
enum BingePauseNotice: Equatable {
    case paused(text: String, from: BingeEpisodeRef)
    case pausing(text: String)

    var text: String {
        switch self {
        case .paused(let text, _), .pausing(let text): return text
        }
    }
}

func bingePauseNotice(_ status: BingeStatus?, _ viewer: BingeViewer, now: Int) -> BingePauseNotice? {
    guard bingeRole(status, viewer) == .member, let own = status?.ownMember(viewer) else { return nil }
    if own.state == .paused {
        let next = own.next.flatMap { $0.season > 0 ? $0 : nil } ?? BingeEpisodeRef(season: 1, episode: 1)
        return .paused(text: BingeCopy.text("warn.paused", ["s": next.season, "e": next.episode]), from: next)
    }
    guard let at = own.pausesAt?.seconds, now > 0 else { return nil }
    let left = at - now
    guard left >= 0, left <= bingePauseWarnDays * 86_400 else { return nil }
    let days = max(1, Int((Double(left) / 86_400).rounded(.up)))
    return .pausing(text: BingeCopy.text("warn.pausing", ["days": bingeCount(days, "day", "days")]))
}

/// One member chip's text.
func bingeMemberChip(_ member: BingeMember, me: Int?) -> String {
    let name = member.userId != nil && member.userId == me ? BingeCopy.text("member.you") : (member.user ?? "")
    if member.state == .paused { return BingeCopy.text("member.paused", ["name": name]) }
    if let next = member.next { return BingeCopy.text("member.next", ["name": name, "s": next.season, "e": next.episode]) }
    return name
}

// MARK: - Up next

/// What the Up next card needs to know about the next episode.
struct BingeUpNextFacts: Equatable {
    var season: Int
    var episode: Int
    var itemId: Int? = nil
    var playable: Bool
    var offloaded = false
    /// Only the plan knows it: there is no item to skip yet.
    var missing = false
}

/// The episode that comes after `after` in the plan and is not in the library
/// yet, so the Up next card can name it: the library learns of an episode only
/// once its file is scanned. Nil when the library's own next is the answer.
///
/// `library` is the library's next episode, or nil at its end. When there is
/// one, only an active member is told of an episode before it, and only of one
/// the plan is getting now: anything else would hold up an episode that can
/// play. One Curator already has on disk is never named, since a file holding
/// two episodes is one item here, except `landing`: the missing episode the
/// card already shows, whose file is on disk and about to be scanned. Episodes
/// a member has watched or skipped (before their own next) are passed over.
func bingeUpNextMissing(_ status: BingeStatus?, _ viewer: BingeViewer, after: BingeEpisodeRef?,
                        library: BingeEpisodeRef?, landing: BingeEpisodeRef? = nil) -> BingeEpisodeRef? {
    guard let status, !status.isOff, let after, after.season > 0 else { return nil }
    if let library, library.season <= 0 { return nil }
    let active = bingeCanSkip(status, viewer)
    if library != nil, !active { return nil }
    let mine = bingeRole(status, viewer) == .member ? status.ownMember(viewer) : nil
    if active, let mine, mine.next == nil { return nil } // nothing left for them
    let own = mine?.next
    func before(_ a: BingeEpisodeRef, _ b: BingeEpisodeRef) -> Bool { (a.season, a.episode) < (b.season, b.episode) }
    return (status.episodes ?? [])
        .filter { entry in
            let ref = BingeEpisodeRef(season: entry.season, episode: entry.episode)
            guard entry.season > 0, before(after, ref) else { return false }
            if let own, before(ref, own) { return false }
            if let library, !before(ref, library) { return false }
            if bingeOnDisk(entry) { return ref == landing }
            return library == nil || [.downloading, .searching, .waitingSpace].contains(entry.state)
        }
        .map { BingeEpisodeRef(season: $0.season, episode: $0.episode) }
        .min(by: before)
}

/// Whether Curator has the episode's file.
func bingeOnDisk(_ entry: BingeEpisodeEntry?) -> Bool { entry?.state == .ready || entry?.state == .kept }

struct BingeUpNextView: Equatable {
    enum State: String { case ready, almost, unavailable, group }
    let state: State
    let line: String
    let reason: String?
    let pct: Int?
    let canSkip: Bool
    /// Only a Ready card counts down.
    var countdown: Bool { state == .ready }
}

/// What the Up next card shows for the next episode (PHASE3-PLAN §2.5).
/// Playback never waits on binge: a playable file is Ready whatever the read
/// says, and with no read the card is drawn from the library alone.
/// `autoplay`: whether the card counts down once it is Ready.
func bingeUpNextState(_ status: BingeStatus?, _ next: BingeUpNextFacts, _ viewer: BingeViewer, people: [BingePerson] = [],
                      autoplay: Bool = false) -> BingeUpNextView {
    let usable = status.flatMap { $0.isOff ? nil : $0 }
    let canSkip = usable != nil && next.season > 0 && !next.missing && bingeCanSkip(usable, viewer)
    if next.playable {
        return BingeUpNextView(state: .ready, line: BingeCopy.text("upnext.kicker"), reason: nil, pct: nil, canSkip: false)
    }
    let entry = next.season > 0 ? bingeEpisodeEntry(usable, season: next.season, episode: next.episode) : nil
    // Waiting for the group is the plan holding *this person's* next
    // episode, so only someone in the plan (or asking to be) is told to wait.
    let inPlan = usable.map { [.member, .asked].contains(bingeRole($0, viewer)) } ?? false
    if let usable, inPlan, usable.waiting == .group, !(entry?.state == .ready || entry?.state == .kept) {
        let who = bingeNameText(bingeNames(usable, usable.waitingFor ?? [], people: people))
        // The person waited for has nobody else to wait on.
        let held = usable.me(viewer).map { (usable.waitingFor ?? []).contains($0) } ?? false
        return BingeUpNextView(state: .group, line: who.map { BingeCopy.text("upnext.group", ["names": $0]) } ?? BingeCopy.text("upnext.group_unknown"),
                               reason: held ? nil : BingeCopy.text("upnext.group_body"), pct: nil, canSkip: false)
    }
    let then = BingeCopy.text(autoplay ? "upnext.almost_auto" : "upnext.almost_manual")
    if let entry, entry.state == .downloading {
        let pct = bingePercent(entry.progress)
        return BingeUpNextView(state: .almost, line: BingeCopy.text("upnext.almost", ["pct": pct]), reason: then, pct: pct, canSkip: canSkip)
    }
    // Curator has it; the library has not caught up yet.
    if let entry, entry.state == .ready || entry.state == .kept {
        return BingeUpNextView(state: .almost, line: BingeCopy.text("upnext.almost_plain"), reason: then, pct: nil, canSkip: canSkip)
    }
    let badge = entry != nil ? bingeBadge(usable, season: next.season, episode: next.episode, people: people) : nil
    let reason = badge?.text ?? (next.offloaded ? BingeCopy.text("ep.offloaded") : BingeCopy.text("upnext.missing"))
    return BingeUpNextView(state: .unavailable, line: BingeCopy.text("upnext.unavailable"), reason: reason, pct: nil, canSkip: canSkip)
}

// MARK: - Refusals

/// The binge writes, for how their refusals render.
enum BingeOp: String, Equatable {
    case start, join, accept, decline, leave, end, skip, unskip, takeBack = "take_back"
}

/// How a refusal renders (PHASE3-PLAN §2.8). `inline` keeps the dialog open
/// with the message inside it; `toast` closes it and says it where the action
/// was. A refusal never leaves the person at a dead dialog.
struct BingeErrorPlan: Equatable {
    enum Mode: String { case inline, toast }
    var text: String
    var mode: Mode
    var close: Bool
    var reread: Bool
    var retry = false
    var keep = false
}

/// The status, code and server sentence behind a thrown error. Apple's
/// `PlurxAPI.check` turns every 403 into `.http(403)`, so a 403 is matched
/// on its status, never its code.
func bingeErrorFacts(_ error: Error) -> (status: Int, code: String?, message: String?) {
    guard let error = error as? APIError else { return (0, nil, nil) }
    switch error {
    case .conflict(let code, let message): return (409, code, message)
    case .refused(let status, let code, let message, _): return (status, code, message)
    case .http(let status): return (status, nil, nil)
    case .badURL, .transport: return (0, nil, nil)
    }
}

func bingeErrorPlan(_ error: Error, op: BingeOp) -> BingeErrorPlan {
    let facts = bingeErrorFacts(error)
    func inline(_ key: String, reread: Bool = false, retry: Bool = false, keep: Bool = false) -> BingeErrorPlan {
        BingeErrorPlan(text: BingeCopy.text(key), mode: .inline, close: false, reread: reread, retry: retry, keep: keep)
    }
    func toast(_ text: String, reread: Bool = true) -> BingeErrorPlan {
        BingeErrorPlan(text: text, mode: .toast, close: true, reread: reread)
    }
    let invitation = op == .accept || op == .decline || op == .takeBack
    switch facts.status {
    case 409:
        switch facts.code {
        case "upgrading": return inline("err.upgrading", reread: true)
        case "unsupported": return inline("err.unsupported", reread: true)
        case "no_curator": return inline("err.no_curator")
        case "already_starting": return inline("err.already_starting", reread: true)
        case "not_startable": return inline("err.not_startable")
        case "plan_exists": return toast(BingeCopy.text("err.plan_exists"))
        case "no_open_plan": return op == .accept ? inline("err.no_open_plan", retry: true, keep: true) : toast(BingeCopy.text("err.no_open_plan"))
        case "not_pending": return toast(BingeCopy.text("err.not_pending"))
        default: return inline("err.generic", retry: true)
        }
    case 502: return inline("err.curator_unreachable", retry: true)
    case 403: return toast(BingeCopy.text("err.forbidden"))
    case 404 where invitation: return toast(BingeCopy.text("err.not_pending"))
    case 400: return toast(facts.message ?? BingeCopy.text("err.generic"), reread: false)
    default: return inline("err.generic", retry: true)
    }
}

/// A show read that means "no binge UI here", not a failure.
func bingeQuietRefusal(_ error: Error) -> Bool {
    let facts = bingeErrorFacts(error)
    return facts.status == 404 || (facts.status == 409 && facts.code == "no_external_ids")
}

package tv.plurx.app.data

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.doubleOrNull
import retrofit2.HttpException
import kotlin.math.ceil
import kotlin.math.roundToInt

// ---- binge plans: the wire, and the pure model (PIPELINE-CONTRACT-BINGE.md, "Screens") ----
//
// Everything the binge screens decide, with no Compose, no network and no
// clock of its own: who the viewer is to a plan, what each episode's badge
// says, what the Up next card shows, and how a refusal reads. The same
// derivations as the web's `pages/binge-model.js`, held equal by
// `BingeTest`, which runs them over the shared fixtures in
// `tests/contracts/binge/` that every client reads. Cinema computes no
// window: every line here is something the read said.
//
// States, reasons and roles stay `String` on the wire so a newer Curator's
// value survives decoding; an unknown one draws nothing.

/** A start point. No defaults: the fields are always encoded, never dropped as "default". */
@Serializable
data class BingeFrom(val season: Int, val episode: Int)

@Serializable
data class BingeUserRef(val user_id: Long? = null, val user: String? = null)

@Serializable
data class BingeMember(
    /** The member's local user id; null when Curator names someone this server does not know. */
    val user_id: Long? = null,
    val user: String? = null,
    /** `active`, `paused` or `left`. */
    val state: String? = null,
    val next: BingeFrom? = null,
    /** When the member pauses: unix seconds or an ISO time, null when nothing is ready for them. */
    val pauses_at: JsonElement? = null,
)

@Serializable
data class BingeEpisode(
    val season: Int = 0,
    val episode: Int = 0,
    /** `offloaded`, `kept`, `ready`, `downloading`, `searching`, `waiting_space`, `not_aired`, `not_in_window`. */
    val state: String = "",
    val reason: String? = null,
    /** 0..1 (or 0..100) while `downloading`. */
    val progress: Double? = null,
    val air_date: String? = null,
    val waiting_for: List<Long?> = emptyList(),
)

@Serializable
data class BingeDefaults(val lookahead: Int? = null, val keep_after: Int? = null, val pause_days: Int? = null)

@Serializable
data class BingeStarting(
    val show: Long? = null,
    val from: BingeFrom? = null,
    val at: Long? = null,
    val accepted: Boolean = false,
    val leaving: Boolean = false,
)

/** One invitation: `inviter` on a received one, `invitee` on a sent one. Local user ids. */
@Serializable
data class BingeInvitation(
    val id: String,
    val show: Long? = null,
    val inviter: Long? = null,
    val invitee: Long? = null,
    val plan_id: Long? = null,
    val created_at: Long? = null,
)

@Serializable
data class BingeSkip(val episode: Long? = null, val at: Long? = null)

/** What this server holds for the caller that Curator has not answered yet. */
@Serializable
data class BingeLocal(
    val starting: List<BingeStarting> = emptyList(),
    val asked: List<Long> = emptyList(),
    val joined: List<Long> = emptyList(),
    val leaving: List<Long> = emptyList(),
    val invitations: List<BingeInvitation> = emptyList(),
    val invited: List<BingeInvitation> = emptyList(),
    val skips: List<BingeSkip> = emptyList(),
)

/**
 * `GET binge/shows/{id}`, and each entry of `GET binge`'s `plans` and
 * `open_plans`.
 */
@Serializable
data class BingeStatus(
    val supported: Boolean = true,
    val reason: String? = null,
    val state: String? = null,
    val waiting: String? = null,
    val waiting_for: List<Long?> = emptyList(),
    val plan_id: Long? = null,
    val approver: String? = null,
    /** Why the owner declined, sent only to the person who asked. */
    val declined_reason: String? = null,
    val lookahead: Int? = null,
    val keep_after: Int? = null,
    val pause_days: Int? = null,
    val requested_by: BingeUserRef? = null,
    val members: List<BingeMember> = emptyList(),
    val episodes: List<BingeEpisode> = emptyList(),
    val defaults: BingeDefaults? = null,
    /** The local show item id; null on an overview plan nobody here has. */
    val show: Long? = null,
    /** The caller's own local user id. */
    val me: Long? = null,
    /** The owner opened this plan: anyone's join is accepted at once (`requested_by` is null). */
    val open: Boolean = false,
    val local: BingeLocal = BingeLocal(),
)

/** `GET binge`: the caller's plans for Home. */
@Serializable
data class BingeOverview(
    val supported: Boolean = true,
    val reason: String? = null,
    val plans: List<BingeStatus> = emptyList(),
    /** Plans the owner opened that the caller is not in. */
    val open_plans: List<BingeStatus> = emptyList(),
    val me: Long? = null,
    val local: BingeLocal = BingeLocal(),
)

@Serializable
data class BingePerson(val id: Long, val username: String = "")

/** `GET binge/people`: who the caller may invite (every other user, by name). */
@Serializable
data class BingePeople(val supported: Boolean = true, val people: List<BingePerson> = emptyList())

/** `GET binge/invitations`. */
@Serializable
data class BingeInvitations(
    val supported: Boolean = true,
    val received: List<BingeInvitation> = emptyList(),
    val sent: List<BingeInvitation> = emptyList(),
)

/** `POST binge/shows/{id}/start`. No defaults: both fields are always sent (a null `from` is left out). */
@Serializable
data class BingeStartBody(val from: BingeFrom?, val invite: List<Long>)

/** `POST binge/shows/{id}/join` and `binge/invitations/{id}/accept`. */
@Serializable
data class BingeFromBody(val from: BingeFrom?)

// ---- the copy -----------------------------------------------------------------

/**
 * Every string the binge screens show. `tests/contracts/binge/copy.json` is
 * the same table and `BingeTest` holds them equal, so the three clients
 * cannot drift. Checked against the owner's mockups on 2026-12-26.
 */
internal object BingeCopy {
    val table: Map<String, String> = linkedMapOf(
        "consent" to "Joining shares what you watch of this show with Curator, by name, even if \"Send watch state to Curator\" is off. The binge's members, whoever started it and this server's admins can see which episode you are on.",
        "just_watch_title" to "Just watch, don't join",
        "just_watch_body" to "Episodes you're watching are kept for up to 21 days. Curator is told someone is watching, not who. In a small household it may still be easy to guess.",
        "what_comes_back" to "Episodes from your starting point that were removed will be downloaded again, as space allows.",
        "pause_rule" to "If you stop watching for {pause_days} days while an episode is ready for you, you're paused and stop holding episodes. Play the show to pick up again.",
        "rules.window" to "Keeps {lookahead} ready ahead of each person, and {keep_after} behind.",
        "rules.removal" to "An episode this binge downloaded is removed once nobody in it is waiting for it. Anyone who is paused or skipped it isn't waited for. It never removes episodes that were already in the library.",
        "rules.approval" to "{approver} approves a binge before it starts. After that, the first episode can take a while.",
        "rules.approval_unnamed" to "The server's owner approves a binge before it starts. After that, the first episode can take a while.",
        "state.pending_approval" to "Waiting for {approver} to approve",
        "state.active" to "Binging · keeping {lookahead} ready",
        "state.caught_up" to "Caught up · new episodes arrive as they air",
        "state.dormant" to "Paused · nobody is watching right now",
        "state.open" to "Open binge · anyone can join",
        "state.complete" to "Finished · everyone has watched the last episode",
        "state.ended" to "This binge has ended",
        "state.declined" to "{approver} declined this binge",
        "state.declined_unnamed" to "This binge was declined",
        "state.declined_reason" to "Reason: {reason}",
        "waiting.space" to "Waiting for space",
        "waiting.floor" to "Waiting for space on the server",
        "waiting.approval" to "Waiting for approval",
        "waiting.pack_over_budget" to "The next season only comes as a pack that is too large for this binge",
        "waiting.library_blocked" to "Waiting: the library already has a copy that blocks this one",
        "waiting.group" to "Waiting for {names} to catch up",
        "waiting.group_unknown" to "Waiting for others to catch up",
        "waiting.join" to "Waiting for someone to join",
        "member.you" to "You",
        "member.next" to "{name} · next S{s} E{e}",
        "member.paused" to "{name} · paused",
        "warn.pausing" to "You'll stop holding episodes in {days}",
        "warn.paused" to "You're paused. Pick up at S{s} E{e}?",
        "local.starting" to "Asked · waiting for an answer",
        "local.from" to "Starting at S{s} E{e}",
        "local.asked" to "Asked to join",
        "local.joining" to "Joining…",
        "local.leaving" to "Leaving",
        "ep.ready" to "Ready",
        "ep.downloading" to "Downloading {pct}%",
        "ep.searching" to "Searching",
        "ep.waiting_space" to "Waiting for space",
        "ep.not_aired" to "Airs {date}",
        "ep.not_in_window" to "Not downloaded yet",
        "ep.offloaded" to "Removed after watching",
        "ep.kept.keep_after" to "Kept a little longer",
        "ep.kept.waiting_for" to "Kept for {names}",
        "ep.kept.waiting_for_unknown" to "Kept for someone",
        "ep.kept.wait" to "Kept · just watched",
        "ep.kept.skip_wait" to "Kept · waiting on a skipped episode",
        "ep.kept.in_progress" to "Kept · being watched",
        "ep.kept.held" to "Kept · someone is watching",
        "ep.kept.sync" to "Kept · checking with the server",
        "ep.kept.offload_unavailable" to "Kept",
        "ep.skipped" to "Skipped",
        "act.start" to "Start a binge",
        "act.start_submit" to "Start",
        "start.title" to "Binge {show}",
        "act.ask" to "Ask {approver}",
        "act.start_at" to "Start at",
        "act.season" to "Season",
        "act.episode" to "Episode",
        "act.members" to "Who's binging",
        "act.invite_note" to "Invited · chooses a starting point when they accept",
        "act.invite_limit" to "You can invite up to {max} people.",
        "act.ask_join" to "Ask to join",
        "act.join" to "Join",
        "act.accept" to "Accept",
        "act.decline" to "Decline",
        "act.leave" to "Leave binge",
        "act.leave_confirm" to "Leave this binge? Episodes are no longer kept ready for you.",
        "act.stay" to "Stay",
        "act.end" to "End binge",
        "act.end_confirm" to "End this binge for everyone? Episodes already downloaded stay in the library.",
        "act.keep" to "Keep",
        "act.withdraw" to "Withdraw",
        "act.take_back" to "Take back",
        "act.pick_up" to "Pick up at S{s} E{e}",
        "act.skip" to "Skip this episode",
        "act.undo_skip" to "Undo skip",
        "act.cancel" to "Cancel",
        "act.close" to "Close",
        "act.ok" to "OK",
        "act.try_again" to "Try again",
        "toast.asked" to "Asked",
        "toast.unskipped" to "Skip removed here. The episode stays skipped for the binge.",
        "toast.taken_back" to "Invitation taken back",
        "invite.received" to "{name} invited you to binge {show}",
        "invite.sent" to "Invited {name}",
        "invite.open_plan" to "Open binge · join {show}",
        "rail.title" to "Binging",
        "rail.next" to "Next S{s} E{e}",
        "rail.with" to "With {names}",
        "rail.open" to "Open to join",
        "upnext.kicker" to "Up next",
        "upnext.ready" to "Up next in {n}",
        "upnext.play" to "Play now",
        "upnext.cancel" to "Cancel",
        "upnext.almost" to "Almost ready · {pct}%",
        "upnext.almost_plain" to "Almost ready",
        "upnext.almost_auto" to "Plays by itself once it's ready.",
        "upnext.almost_manual" to "You can play it once it's ready.",
        "upnext.unavailable" to "Not available yet",
        "upnext.missing" to "The file for this episode is missing.",
        "upnext.group" to "Waiting for {names} to catch up",
        "upnext.group_unknown" to "Waiting for others to catch up",
        "upnext.group_body" to "The binge is out of space until they catch up, pause or leave.",
        "err.upgrading" to "The server is being upgraded. Try again in a few minutes.",
        "err.unsupported" to "This Curator doesn't support binge plans.",
        "err.no_curator" to "Binge plans need Curator to be connected.",
        "err.already_starting" to "Your binge for this show is still being set up. Try again shortly.",
        "err.not_startable" to "A binge can't be started on this show.",
        "err.plan_exists" to "This show already has a binge. You can join it from the show's page.",
        "err.no_open_plan" to "The binge hasn't opened yet. Try again shortly.",
        "err.not_pending" to "This invitation was already answered or has expired.",
        "err.curator_unreachable" to "Curator can't be reached right now. Try again.",
        "err.forbidden" to "You can't do that for this binge.",
        "err.generic" to "Something went wrong. Try again.",
    )

    private val hole = Regex("""\{(\w+)\}""")

    /** A string with its `{name}` holes filled. A hole with no value stays visible rather than reading as a gap. */
    fun text(key: String, vararg vars: Pair<String, Any>): String {
        val text = table[key] ?: return key
        if (vars.isEmpty()) return text
        val values = vars.toMap()
        return hole.replace(text) { match -> values[match.groupValues[1]]?.toString() ?: match.value }
    }

    fun has(key: String): Boolean = key in table
}

/** The most people one start may invite (the server's MAX_INVITES). */
internal const val BINGE_MAX_INVITES = 20

/** A member's own pause is announced this far ahead. */
internal const val BINGE_PAUSE_WARN_DAYS = 3

/** Reads poll this often while a screen that shows them is in the foreground. */
internal const val BINGE_POLL_MS = 30_000L

/** The Up next card's countdown, with autoplay on. */
internal const val UP_NEXT_COUNTDOWN_SEC = 10

// ---- small helpers ----------------------------------------------------------------

/** "1 episode", "3 episodes". */
internal fun bingeCount(n: Int, one: String, many: String): String = "$n ${if (n == 1) one else many}"

/** Names as a sentence fragment: "Sam", "Sam and Mia", "Sam, Mia and Jo". */
internal fun bingeJoinNames(names: List<String>): String =
    if (names.size < 2) names.joinToString("") else names.dropLast(1).joinToString(", ") + " and " + names.last()

private val MONTHS = listOf("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")

/** "Jan 8, 2027" from an ISO date, independent of the device's locale, as the web reads it. */
internal fun bingeDate(iso: String?): String {
    val match = Regex("""^(\d{4})-(\d{2})-(\d{2})""").find(iso ?: "") ?: return iso ?: ""
    val (year, month, day) = match.destructured
    return "${MONTHS.getOrElse(month.toInt() - 1) { "" }} ${day.toInt()}, $year"
}

/** A time from the read in unix seconds: Curator may send seconds or an ISO string. */
internal fun bingeSeconds(value: JsonElement?): Long? {
    val primitive = value as? JsonPrimitive ?: return null
    if (!primitive.isString) return primitive.doubleOrNull?.takeIf { it.isFinite() }?.toLong()
    val text = primitive.content.trim().takeIf { it.isNotEmpty() } ?: return null
    // What the web's Date.parse reads: a full timestamp with an offset or Z,
    // a timestamp with none, and a bare date. The last two are read as UTC
    // (Curator writes UTC; the device's zone must not move a pause time).
    return runCatching { java.time.OffsetDateTime.parse(text).toEpochSecond() }.getOrNull()
        ?: runCatching { java.time.LocalDateTime.parse(text).toEpochSecond(java.time.ZoneOffset.UTC) }.getOrNull()
        ?: runCatching { java.time.LocalDate.parse(text).atStartOfDay().toEpochSecond(java.time.ZoneOffset.UTC) }.getOrNull()
}

/** A plan is open while Curator has not ended or declined it. */
internal fun bingePlanOpen(state: String?): Boolean = state != null && state !in setOf("none", "ended", "declined")

// ---- the viewer ----------------------------------------------------------------------

/** Who is looking: their local user id (when the read has no `me`) and whether they are an admin. */
data class BingeViewer(val id: Long? = null, val isAdmin: Boolean = false)

/** Who the viewer is to this show's binge, derived once per read (PHASE3-PLAN §1). */
enum class BingeRole(val wire: String) {
    Off("off"), NoPlan("no_plan"), Starting("starting"), Invited("invited"),
    Asked("asked"), Member("member"), Leaving("leaving"), Outsider("outsider"),
}

/** The caller's local user id: the read names it as `me`. */
internal fun bingeMe(status: BingeStatus?, viewer: BingeViewer): Long? = status?.me ?: viewer.id

/**
 * Whether the owner opened this plan (Curator ADR 0033 §2, amended
 * 2026-12-19): anyone joins it at once, with no one's OK.
 */
internal fun bingeOpenToJoin(status: BingeStatus?): Boolean = status != null && status.open && bingePlanOpen(status.state)

/** The join an outsider is offered: `join` (accepted at once) or `ask`. */
internal fun bingeJoinKind(status: BingeStatus?): String = if (bingeOpenToJoin(status)) "join" else "ask"

/**
 * The plans the owner opened that the viewer may join, from the overview's
 * `open_plans`. A plan the viewer already asked to join, joined, is leaving,
 * or is starting on the show is left out, as the web leaves it out.
 */
internal fun bingeOpenPlans(overview: BingeOverview?): List<BingeStatus> {
    if (overview == null || !overview.supported) return emptyList()
    val local = overview.local
    val mine = (local.asked + local.joined + local.leaving).toMutableSet()
    overview.plans.forEach { plan -> plan.plan_id?.let { mine.add(it) } }
    val starting = local.starting.mapNotNull { it.show }.toSet()
    return overview.open_plans.filter { plan ->
        plan.plan_id != null && bingePlanOpen(plan.state) && plan.plan_id !in mine &&
            !(plan.show != null && plan.show in starting)
    }
}

/** The viewer's own `members` row, if the read lists them. */
internal fun bingeOwnMember(status: BingeStatus?, viewer: BingeViewer): BingeMember? {
    val id = bingeMe(status, viewer) ?: return null
    return status?.members?.firstOrNull { it.user_id == id }
}

/** `off` draws nothing. Null is a read that failed with nothing cached. */
internal fun bingeRole(status: BingeStatus?, viewer: BingeViewer): BingeRole {
    if (status == null || !status.supported) return BingeRole.Off
    val local = status.local
    // A start the person withdrew, or a plan they are leaving, is pending:
    // nothing else may be offered until Curator has taken it back.
    if (local.leaving.isNotEmpty() || local.starting.any { it.leaving }) return BingeRole.Leaving
    // Declined: the poller may not have cleared the membership or the accepted
    // start yet. A start still on its way is a newer request.
    if (status.state == "declined" && local.starting.none { !it.accepted }) return BingeRole.NoPlan
    if (local.joined.isNotEmpty()) return BingeRole.Member
    if (local.asked.isNotEmpty()) return BingeRole.Asked
    // A start that is not yet a membership: unanswered, or accepted by Curator
    // but not yet absorbed into `joined` by the plan poller. Either way the
    // person started this plan, so Start and Ask to join must not be offered.
    if (local.starting.any { !it.leaving }) return BingeRole.Starting
    if (local.invitations.isNotEmpty()) return BingeRole.Invited
    if (bingePlanOpen(status.state)) return BingeRole.Outsider
    return BingeRole.NoPlan
}

/** A member's own state: `paused` from their row, else `active`. */
internal fun bingeMemberState(status: BingeStatus?, viewer: BingeViewer): String =
    if (bingeOwnMember(status, viewer)?.state == "paused") "paused" else "active"

/** The requester or an admin may end an open plan. */
internal fun bingeCanEnd(status: BingeStatus?, viewer: BingeViewer): Boolean {
    if (status == null || !bingePlanOpen(status.state)) return false
    if (viewer.isAdmin) return true
    val id = bingeMe(status, viewer) ?: return false
    return status.requested_by?.user_id == id
}

/** An active member may skip a regular episode. */
internal fun bingeCanSkip(status: BingeStatus?, viewer: BingeViewer): Boolean =
    bingeRole(status, viewer) == BingeRole.Member && bingeMemberState(status, viewer) == "active"

// ---- names ---------------------------------------------------------------------------

internal data class BingeNames(val known: List<String>, val unknown: Int)

/**
 * Display names for local user ids, from the read's own `members` (and the
 * invitable people, when known). Unknown people (null, or an id nobody
 * named) are counted, never guessed.
 */
internal fun bingeNames(status: BingeStatus?, ids: List<Long?>, people: List<BingePerson> = emptyList()): BingeNames {
    val known = mutableListOf<String>()
    var unknown = 0
    for (id in ids) {
        val member = if (id == null) null else status?.members?.firstOrNull { it.user_id == id && !it.user.isNullOrEmpty() }
        val person = if (id == null || member != null) null else people.firstOrNull { it.id == id }
        val name = member?.user ?: person?.username?.takeIf { it.isNotEmpty() }
        if (name != null) { if (name !in known) known += name } else unknown++
    }
    return BingeNames(known, unknown)
}

/** "Sam", "Sam and others", or null when nobody is known. */
internal fun bingeNameText(names: BingeNames): String? {
    if (names.known.isEmpty()) return null
    return if (names.unknown > 0) names.known.joinToString(", ") + " and others" else bingeJoinNames(names.known)
}

/** A person's name from the invitable list; "Someone" when they are not on it. */
internal fun bingePersonName(id: Long?, people: List<BingePerson>): String =
    people.firstOrNull { it.id == id }?.username?.takeIf { it.isNotEmpty() } ?: "Someone"

// ---- lines and badges ------------------------------------------------------------------

internal data class BingeStatusLine(val state: String?, val waiting: String?)

/**
 * The plan's state line and waiting line for the strip and the Home rail. A
 * declined plan waits for nothing; its second line is the owner's reason.
 */
internal fun bingeStatusLine(status: BingeStatus?, people: List<BingePerson> = emptyList()): BingeStatusLine {
    if (status == null || !status.supported) return BingeStatusLine(null, null)
    val approver = status.approver?.takeIf { it.isNotEmpty() } ?: "the approver"
    val state = when (status.state) {
        "pending_approval" -> BingeCopy.text("state.pending_approval", "approver" to approver)
        "active" -> BingeCopy.text("state.active", "lookahead" to bingeCount(status.lookahead ?: 0, "episode", "episodes"))
        "dormant" -> BingeCopy.text(if (status.open) "state.open" else "state.dormant")
        "caught_up", "complete", "ended" -> BingeCopy.text("state.${status.state}")
        "declined" ->
            if (status.approver.isNullOrEmpty()) BingeCopy.text("state.declined_unnamed") else BingeCopy.text("state.declined", "approver" to approver)
        else -> null
    }
    val waiting = when {
        status.state == "declined" -> status.declined_reason?.takeIf { it.isNotEmpty() }?.let { BingeCopy.text("state.declined_reason", "reason" to it) }
        status.waiting == "group" -> {
            val who = bingeNameText(bingeNames(status, status.waiting_for, people))
            if (who != null) BingeCopy.text("waiting.group", "names" to who) else BingeCopy.text("waiting.group_unknown")
        }
        status.waiting != null && BingeCopy.has("waiting.${status.waiting}") -> BingeCopy.text("waiting.${status.waiting}")
        else -> null
    }
    return BingeStatusLine(state, waiting)
}

/** The read's entry for one episode, matched by number. */
internal fun bingeEpisodeState(status: BingeStatus?, season: Int, episode: Int): BingeEpisode? =
    status?.episodes?.firstOrNull { it.season == season && it.episode == episode }

/** Whether this person skipped the episode item here. */
internal fun bingeSkipped(status: BingeStatus?, itemId: Long?): Boolean =
    itemId != null && status?.local?.skips?.any { it.episode == itemId } == true

/** A whole percentage from 0..1 or 0..100. */
internal fun bingePercent(progress: Double?): Int {
    val n = progress ?: return 0
    if (!n.isFinite() || n < 0) return 0
    return minOf(100, (if (n <= 1) n * 100 else n).roundToInt())
}

private val BADGE_ICONS = mapOf(
    "ready" to "✓", "downloading" to "↓", "searching" to "⌕", "waiting_space" to "⋯", "not_aired" to "◷",
    "not_in_window" to "○", "offloaded" to "↥", "kept" to "⏸", "skipped" to "↷",
)

/** One episode row's badge: text and an icon, never colour alone. */
internal data class BingeBadge(val state: String, val text: String, val icon: String)

/** The badge for one episode. An unknown state or reason, a special, or no read gives none. */
internal fun bingeBadge(
    status: BingeStatus?,
    season: Int,
    episode: Int,
    itemId: Long? = null,
    people: List<BingePerson> = emptyList(),
): BingeBadge? {
    if (status == null || !status.supported || season <= 0) return null
    if (bingeSkipped(status, itemId)) return BingeBadge("skipped", BingeCopy.text("ep.skipped"), BADGE_ICONS.getValue("skipped"))
    val entry = bingeEpisodeState(status, season, episode) ?: return null
    fun badge(text: String) = BingeBadge(entry.state, text, BADGE_ICONS[entry.state].orEmpty())
    return when (entry.state) {
        "ready", "searching", "waiting_space", "not_in_window", "offloaded" -> badge(BingeCopy.text("ep.${entry.state}"))
        "downloading" -> badge(BingeCopy.text("ep.downloading", "pct" to bingePercent(entry.progress)))
        "not_aired" -> badge(BingeCopy.text("ep.not_aired", "date" to bingeDate(entry.air_date)))
        "kept" -> when {
            entry.reason == "waiting_for" -> {
                val who = bingeNameText(bingeNames(status, entry.waiting_for, people))
                badge(if (who != null) BingeCopy.text("ep.kept.waiting_for", "names" to who) else BingeCopy.text("ep.kept.waiting_for_unknown"))
            }
            BingeCopy.has("ep.kept.${entry.reason}") -> badge(BingeCopy.text("ep.kept.${entry.reason}"))
            else -> null
        }
        else -> null
    }
}

internal sealed interface BingePauseNotice {
    val text: String
    data class Paused(override val text: String, val from: BingeFrom) : BingePauseNotice
    data class Pausing(override val text: String) : BingePauseNotice
}

/** The viewer's pause notice: paused (with where to pick up) or pausing within three days. */
internal fun bingePauseNotice(status: BingeStatus?, viewer: BingeViewer, now: Long): BingePauseNotice? {
    if (bingeRole(status, viewer) != BingeRole.Member) return null
    val own = bingeOwnMember(status, viewer) ?: return null
    if (own.state == "paused") {
        val next = own.next?.takeIf { it.season > 0 } ?: BingeFrom(1, 1)
        return BingePauseNotice.Paused(BingeCopy.text("warn.paused", "s" to next.season, "e" to next.episode), next)
    }
    val at = bingeSeconds(own.pauses_at) ?: return null
    if (now <= 0) return null
    val left = at - now
    if (left < 0 || left > BINGE_PAUSE_WARN_DAYS * 86_400L) return null
    val days = maxOf(1, ceil(left / 86_400.0).toInt())
    return BingePauseNotice.Pausing(BingeCopy.text("warn.pausing", "days" to bingeCount(days, "day", "days")))
}

/** One member chip's text: "You · next S1 E7", "sam · paused". */
internal fun bingeMemberChip(member: BingeMember, me: Long?): String {
    val name = if (member.user_id != null && member.user_id == me) BingeCopy.text("member.you") else member.user.orEmpty()
    if (member.state == "paused") return BingeCopy.text("member.paused", "name" to name)
    val next = member.next ?: return name
    return BingeCopy.text("member.next", "name" to name, "s" to next.season, "e" to next.episode)
}

// ---- Up next ----------------------------------------------------------------------------

/** What the card needs to know about the next episode, from the library. */
data class UpNextFacts(
    val season: Int,
    val episode: Int,
    val itemId: Long? = null,
    val playable: Boolean,
    val offloaded: Boolean = false,
    /** Only the plan knows it: there is no item to skip yet. */
    val missing: Boolean = false,
)

/** What the plan is getting now. */
private val BINGE_FETCHING = setOf("downloading", "searching", "waiting_space")

/** Whether Curator has the episode's file. */
internal fun bingeOnDisk(entry: BingeEpisode?): Boolean = entry?.state == "ready" || entry?.state == "kept"

/**
 * The episode that comes after [after] in the plan and is not in the library
 * yet, so the Up next card can name it: the library learns of an episode only
 * once its file is scanned. Null when the library's own next is the answer.
 *
 * [library] is the library's next episode, or null at its end. When there is
 * one, only an active member is told of an episode before it, and only of one
 * the plan is getting now: anything else would hold up an episode that can
 * play. One Curator already has on disk is never named, since a file holding
 * two episodes is one item here, except [landing]: the missing episode the
 * card already shows, whose file is on disk and about to be scanned. Episodes
 * a member has watched or skipped (before their own next) are passed over.
 */
internal fun bingeUpNextMissing(
    status: BingeStatus?,
    viewer: BingeViewer,
    after: BingeFrom?,
    library: BingeFrom?,
    landing: BingeFrom? = null,
): BingeFrom? {
    if (status == null || !status.supported || after == null || after.season <= 0) return null
    if (library != null && library.season <= 0) return null
    val active = bingeCanSkip(status, viewer)
    if (library != null && !active) return null
    val mine = if (bingeRole(status, viewer) == BingeRole.Member) bingeOwnMember(status, viewer) else null
    if (active && mine != null && mine.next == null) return null // nothing left for them
    val own = mine?.next
    val order = compareBy<BingeFrom>({ it.season }, { it.episode })
    return status.episodes.asSequence()
        .filter {
            if (bingeOnDisk(it)) BingeFrom(it.season, it.episode) == landing
            else library == null || it.state in BINGE_FETCHING
        }
        .map { BingeFrom(it.season, it.episode) }
        .filter { it.season > 0 && order.compare(it, after) > 0 }
        .filter { own == null || order.compare(it, own) >= 0 }
        .filter { library == null || order.compare(it, library) < 0 }
        .minWithOrNull(order)
}

enum class UpNextState(val wire: String) { Ready("ready"), Almost("almost"), Unavailable("unavailable"), Group("group") }

internal data class UpNextView(
    val state: UpNextState,
    val line: String,
    val reason: String?,
    val pct: Int?,
    val canSkip: Boolean,
    val countdown: Boolean,
)

/**
 * What the Up next card shows for the next episode (PHASE3-PLAN §2.5).
 * Playback never waits on binge: a playable file is Ready whatever the read
 * says, and with no read the card is drawn from the library alone.
 */
internal fun bingeUpNextState(
    status: BingeStatus?,
    next: UpNextFacts,
    viewer: BingeViewer,
    people: List<BingePerson> = emptyList(),
    /** Whether the card counts down once it is Ready. */
    autoplay: Boolean = false,
): UpNextView {
    val usable = status?.takeIf { it.supported }
    val canSkip = usable != null && next.season > 0 && !next.missing && bingeCanSkip(usable, viewer)
    if (next.playable) return UpNextView(UpNextState.Ready, BingeCopy.text("upnext.kicker"), null, null, canSkip = false, countdown = true)
    val entry = if (usable != null && next.season > 0) bingeEpisodeState(usable, next.season, next.episode) else null
    val here = entry != null && (entry.state == "ready" || entry.state == "kept")
    // Waiting for the group is the plan holding *this person's* next episode,
    // so only someone in the plan (or asking to be) is told to wait for it.
    val inPlan = usable != null && bingeRole(usable, viewer).let { it == BingeRole.Member || it == BingeRole.Asked }
    if (inPlan && usable?.waiting == "group" && !here) {
        val who = bingeNameText(bingeNames(usable, usable.waiting_for, people))
        val line = if (who != null) BingeCopy.text("upnext.group", "names" to who) else BingeCopy.text("upnext.group_unknown")
        // The person waited for has nobody else to wait on.
        val held = bingeMe(usable, viewer)?.let { it in usable.waiting_for } ?: false
        return UpNextView(UpNextState.Group, line, if (held) null else BingeCopy.text("upnext.group_body"), null, canSkip = false, countdown = false)
    }
    val then = BingeCopy.text(if (autoplay) "upnext.almost_auto" else "upnext.almost_manual")
    if (entry?.state == "downloading") {
        val pct = bingePercent(entry.progress)
        return UpNextView(UpNextState.Almost, BingeCopy.text("upnext.almost", "pct" to pct), then, pct, canSkip, countdown = false)
    }
    // Curator has it; the library has not caught up yet.
    if (here) return UpNextView(UpNextState.Almost, BingeCopy.text("upnext.almost_plain"), then, null, canSkip, countdown = false)
    val badge = if (entry != null) bingeBadge(usable, next.season, next.episode, null, people) else null
    val reason = badge?.text ?: if (next.offloaded) BingeCopy.text("ep.offloaded") else BingeCopy.text("upnext.missing")
    return UpNextView(UpNextState.Unavailable, BingeCopy.text("upnext.unavailable"), reason, null, canSkip, countdown = false)
}

// ---- refusals -----------------------------------------------------------------------------

/** The writes, for the error table: what a refusal means depends on which one was refused. */
enum class BingeOp { Start, Join, Accept, Decline, Leave, End, Skip, Unskip, TakeBack }

enum class BingeErrorMode { Inline, Toast }

/**
 * How a refusal renders (PHASE3-PLAN §2.8). `Inline` keeps the dialog open
 * with the message in it; `Toast` closes it and says so where the person is.
 */
internal data class BingeErrorPlan(
    val text: String,
    val mode: BingeErrorMode,
    val close: Boolean,
    val reread: Boolean,
    val retry: Boolean,
    val keep: Boolean,
)

/** The plan for a refusal with this status and code (0 for no answer at all). */
internal fun bingeErrorPlan(status: Int, code: String?, message: String?, op: BingeOp): BingeErrorPlan {
    fun inline(key: String, reread: Boolean = false, retry: Boolean = false, keep: Boolean = false) =
        BingeErrorPlan(BingeCopy.text(key), BingeErrorMode.Inline, close = false, reread = reread, retry = retry, keep = keep)
    fun toast(text: String, reread: Boolean = true) =
        BingeErrorPlan(text, BingeErrorMode.Toast, close = true, reread = reread, retry = false, keep = false)
    val invitation = op == BingeOp.Accept || op == BingeOp.Decline || op == BingeOp.TakeBack
    return when (status) {
        409 -> when (code) {
            "upgrading" -> inline("err.upgrading", reread = true)
            "unsupported" -> inline("err.unsupported", reread = true)
            "no_curator" -> inline("err.no_curator")
            "already_starting" -> inline("err.already_starting", reread = true)
            "not_startable" -> inline("err.not_startable")
            "plan_exists" -> toast(BingeCopy.text("err.plan_exists"))
            "no_open_plan" -> if (op == BingeOp.Accept) inline("err.no_open_plan", retry = true, keep = true) else toast(BingeCopy.text("err.no_open_plan"))
            "not_pending" -> toast(BingeCopy.text("err.not_pending"))
            else -> inline("err.generic", retry = true)
        }
        502 -> inline("err.curator_unreachable", retry = true)
        // Matched on the status, not the code (`not_a_member`, `not_requester`).
        403 -> toast(BingeCopy.text("err.forbidden"))
        404 -> if (invitation) toast(BingeCopy.text("err.not_pending")) else inline("err.generic", retry = true)
        400 -> toast(message?.takeIf { it.isNotBlank() } ?: BingeCopy.text("err.generic"), reread = false)
        else -> inline("err.generic", retry = true)
    }
}

/** The plan for a thrown failure: a typed refusal, a bare HTTP status, or no answer. */
internal fun bingeErrorPlan(error: Throwable, op: BingeOp): BingeErrorPlan = when (error) {
    is RefusalException -> bingeErrorPlan(error.status, error.code, error.message, op)
    is HttpException -> bingeErrorPlan(error.code(), null, null, op)
    else -> bingeErrorPlan(0, null, null, op)
}

/**
 * A failed binge write as the refusal it is: `HttpException` with a legible
 * `{code, message}` body becomes [RefusalException], so the error table can
 * branch on the code. Anything else is returned unchanged.
 */
internal fun bingeRefusal(error: Throwable): Throwable {
    if (error !is HttpException) return error
    val body = runCatching { error.response()?.errorBody()?.string() }.getOrNull()
    return parseRefusal(error.code(), body) ?: error
}

/** A read that means "no binge UI here", not a failure: 404, or 409 `no_external_ids`. */
internal fun bingeQuietRefusal(error: Throwable): Boolean {
    val refusal = bingeRefusal(error)
    val status = refusalStatusOf(refusal)
    return status == 404 || (status == 409 && (refusal as? RefusalException)?.code == "no_external_ids")
}

// ---- where a page is ------------------------------------------------------------------------

/** The binge context of an item page: its show, and the season/episode it is. */
data class BingePageContext(
    val showId: Long,
    val showTitle: String,
    val kind: String,
    val itemId: Long,
    val season: Int?,
    val episode: Int?,
)

/** Movies, specials and anything outside a show have none. */
internal fun bingePageContext(detail: ItemDetail): BingePageContext? {
    val item = detail.item
    if (item.kind !in setOf("show", "season", "episode") || !item.capabilities.binge) return null
    val show = if (item.kind == "show") item else detail.ancestors.lastOrNull { it.kind == "show" } ?: return null
    val season = if (item.kind == "show") null else item.season_number
    if (item.kind != "show" && (season == null || season <= 0)) return null
    return BingePageContext(
        showId = show.id,
        showTitle = show.title,
        kind = item.kind,
        itemId = item.id,
        season = season,
        episode = if (item.kind == "episode") item.episode_number else null,
    )
}

// ---- the strip's controls -------------------------------------------------------------------

/**
 * The strip's controls, in drawn order, as companion-remote keys. One list
 * drives the drawing and the screen's `RemoteOrder`, so the two cannot
 * disagree.
 */
internal fun bingeStripActions(status: BingeStatus?, viewer: BingeViewer, now: Long): List<String> {
    val role = bingeRole(status, viewer)
    return buildList {
        when (role) {
            BingeRole.Off, BingeRole.Leaving -> Unit
            BingeRole.NoPlan -> if (status?.state != "declined") add("binge:start")
            BingeRole.Starting, BingeRole.Asked -> add("binge:withdraw")
            BingeRole.Invited -> { add("binge:accept"); add("binge:decline") }
            BingeRole.Member -> {
                status!!.local.invited.forEach { add("binge:take-back:${it.id}") }
                if (bingePauseNotice(status, viewer, now) is BingePauseNotice.Paused) add("binge:pick-up")
                add("binge:leave")
                if (bingeCanEnd(status, viewer)) add("binge:end")
            }
            BingeRole.Outsider -> {
                add(if (bingeJoinKind(status) == "join") "binge:join" else "binge:ask")
                if (bingeCanEnd(status, viewer)) add("binge:end")
            }
        }
    }
}

/** The episode page's Skip / Undo skip key, if either is offered. */
internal fun bingeSkipAction(status: BingeStatus?, viewer: BingeViewer, itemId: Long): String? = when {
    status == null || !status.supported -> null
    bingeSkipped(status, itemId) -> "binge:unskip"
    bingeCanSkip(status, viewer) -> "binge:skip"
    else -> null
}

// ---- the Home rail ------------------------------------------------------------------------------

/** One card of the Binging rail. */
sealed interface BingeRailCard {
    val show: Long
    /** The card's key, as the web's `data-binge-key`: `inv-{id}` or `plan-{plan_id}`. */
    val id: String
    /** An invitation someone sent: opens the accept card. */
    data class Invitation(override val show: Long, val invitation: BingeInvitation) : BingeRailCard {
        override val id: String get() = "inv-${invitation.id}"
    }
    /** A plan the owner opened that this person is not in: Join, taken at once. */
    data class OpenPlan(override val show: Long, val plan: BingeStatus) : BingeRailCard {
        override val id: String get() = "open-${plan.plan_id ?: "show-$show"}"
    }
    /** A plan this person is in: opens the show. */
    data class Plan(override val show: Long, val plan: BingeStatus) : BingeRailCard {
        override val id: String get() = bingePlanCardId(plan, show)
    }
}

private fun bingePlanCardId(plan: BingeStatus, show: Long): String = "plan-${plan.plan_id ?: "show-$show"}"

/**
 * The rail's cards in order, as the web draws them: every invitation, then
 * every plan, then every plan the owner opened that this person is not in. A plan whose show is not in this library has no card. One show
 * can have two cards (an invitation to it and a plan on it); [BingeRailCard.id]
 * tells them apart.
 */
internal fun bingeRailCards(overview: BingeOverview?): List<BingeRailCard> {
    if (overview == null || !overview.supported) return emptyList()
    return buildList {
        overview.local.invitations.forEach { invitation ->
            val show = invitation.show ?: return@forEach
            add(BingeRailCard.Invitation(show, invitation))
        }
        overview.plans.forEach { plan ->
            val show = plan.show ?: return@forEach
            add(BingeRailCard.Plan(show, plan))
        }
        bingeOpenPlans(overview).forEach { plan ->
            val show = plan.show ?: return@forEach
            add(BingeRailCard.OpenPlan(show, plan))
        }
    }.distinctBy { it.id }
}

/**
 * The rail's line for a plan: what it is waiting for, else its state. A plan
 * nobody approved keeps its state line, which names the approver.
 */
internal fun bingeRailLine(plan: BingeStatus, people: List<BingePerson> = emptyList()): String? {
    val line = bingeStatusLine(plan, people)
    return if (plan.state == "pending_approval" || plan.state == "declined") line.state else line.waiting ?: line.state
}

/**
 * "With Sam and Mia": the other people watching along, or null when there are
 * none. Someone paused holds nothing, so they are not named.
 */
internal fun bingeRailWith(plan: BingeStatus, me: Long?): String? {
    val names = plan.members
        .filter { it.state == "active" && (it.user_id == null || it.user_id != me) }
        .mapNotNull { member -> member.user?.takeIf { it.isNotEmpty() } }
        .distinct()
    return if (names.isEmpty()) null else BingeCopy.text("rail.with", "names" to bingeJoinNames(names))
}

/** The lines under a rail card's title. */
internal fun bingeRailLines(
    card: BingeRailCard,
    showTitle: String,
    me: Long?,
    people: List<BingePerson>,
): List<String> = when (card) {
    is BingeRailCard.Invitation -> listOf(BingeCopy.text("invite.received", "name" to bingePersonName(card.invitation.inviter, people), "show" to showTitle))
    is BingeRailCard.OpenPlan -> listOf(BingeCopy.text("rail.open"))
    is BingeRailCard.Plan -> {
        val own = card.plan.members.firstOrNull { it.user_id != null && it.user_id == me }
        listOfNotNull(
            bingeRailLine(card.plan, people),
            when {
                own == null -> null
                own.state == "paused" -> BingeCopy.text("member.paused", "name" to BingeCopy.text("member.you"))
                own.next != null -> BingeCopy.text("rail.next", "s" to own.next.season, "e" to own.next.episode)
                else -> null
            },
            bingeRailWith(card.plan, me),
        )
    }
}

// ---- read ordering -------------------------------------------------------------------

/**
 * Orders the reads of one thing (a show's binge read, the overview): each
 * read takes a ticket when it starts, and its answer lands only if no read
 * that started later has already landed. A slow poll that finishes after a
 * write's re-read is therefore neither cached nor drawn.
 */
internal class BingeReadOrder<K> {
    private val issued = HashMap<K, Long>()
    private val landed = HashMap<K, Long>()

    @Synchronized
    fun issue(key: K): Long = (issued[key] ?: 0L).plus(1).also { issued[key] = it }

    /** True (and recorded) when [ticket]'s answer may be used; false when a newer one landed. */
    @Synchronized
    fun land(key: K, ticket: Long): Boolean {
        if ((landed[key] ?: 0L) > ticket) return false
        landed[key] = ticket
        return true
    }

    /** True when a read newer than [ticket] has already landed. */
    @Synchronized
    fun overtaken(key: K, ticket: Long): Boolean = (landed[key] ?: 0L) > ticket
}

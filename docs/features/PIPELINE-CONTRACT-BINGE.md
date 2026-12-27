# Pipeline contract: Binge plans (cinema side)

**Status:** phase 1 (signals) built; phase 2 (plans) being built: replicated plan tables,
store, the consent rules and `holder` in the watch triggers, the `binge_status`
client and plan-show poller, the plan routes, `binge_sync`, the holder refresh and new-member
history built; the screens' server reads (people, local show ids, `me`, the
`binging` Home key) built; the web screens built (the show strip, episode badges, Skip, the
start and join dialogs, the Binging Home rail and the player's Up next card, with
their copy in `tests/contracts/binge/copy.json`, checked against the mockups 2026-12-26); the Apple and Android screens built from the same
copy and fixtures ·
**Parent:** [PIPELINE-CONTRACT.md](PIPELINE-CONTRACT.md) ·
**Wire:** builds on the watched outbox of [INTEGRATION.md](../INTEGRATION.md) §5 · Curator's
contract §4.8 and its ADR 0033 (binge plans)

A **binge plan** keeps a few episodes of a show ready ahead of a named group
of cinema users, and offloads behind them the episodes they have all watched.

- **Curator** owns the plan and every acquisition and offload decision.
- **Cinema** owns the people: it starts, invites, joins and leaves plans for
  its users, and it is the only source of watch signals.
- **Cinema never writes media storage and never talks to Runner.** Offloaded
  episodes arrive as ordinary `offloaded_paths`
  ([PIPELINE-CONTRACT-OFFLOAD.md](PIPELINE-CONTRACT-OFFLOAD.md)).

## The outbox, hardened for plan shows

Everything goes on the existing watched outbox (§5 of INTEGRATION): the same
endpoint, key and cluster lease. The outbox row gains an `event` column and a
JSON body; existing `watched` rows keep their shape.

Curator offloads on what these events say, so for any show with an open plan
the outbox changes in four ways:

1. **Same transaction.** An event is enqueued in the same transaction as the
   progress or watched write that caused it. Today the enqueue is a
   best-effort spawned task.
2. **Never failed for a transport error or a 5xx.** Today a row is failed
   after 4 attempts. A plan-show event is retried with capped backoff until it
   lands. A 4xx is still terminal and shows on the Curator card.
3. **Head-of-line per `(user_id, show)`.** Today the claim orders by
   `next_at, id`, so a retried row can be overtaken.
4. **`at` and a `seq` per `(user_id, show)` on every event,** so Curator can
   drop a stale or repeated one.

Events for other shows keep today's rules.

**Built (phase 1).** Rules 1, 3 and 4 hold for every event. Triggers on
`watch_state` (`crates/plurx-core/src/store/watch_signal.rs`) write the
outbox row in the statement that writes the progress or the mark, on SQLite
and Hiqlite, so Plex marks and coalesced Jellyfin finals are sent too. A Plex
`/:/scrobble` or `/:/unscrobble` is a manual mark, so it is sent with
`source: mark`. A Trakt or sharing import only raises the markers and sends
nothing. `unwatched` comes only from a manual unmark, or from taking a skip back.

- **Order.** The claim skips a row while an earlier row for the same
  `(user_id, show)` is pending. So a bulk mark of a show drains one row per
  `(user_id, show)` per pass (the drain's base tick is 1 second), and
  different shows and users drain side by side.
- **`seq`.** Each value comes from `watched_seq`. It is the larger of one
  above all of that user's counters and the write's `updated_at` in
  milliseconds. So it rises per user, a show whose item id changes cannot
  restart below what Curator applied, and neither can a counter rewound by
  restoring or importing an older backup.
- **Delivery.** Consent is checked again at delivery for a row sent under
  the setting (`consent = 'setting'`). Such a row queued while "Send watch
  state to Curator" was on is marked failed, not sent, once it is off. A 408
  or 429 is retried after its `Retry-After` in seconds (at most 10 minutes)
  and does not count toward the attempt limit, though a normal row is failed
  once its attempts are spent and it was queued a day ago (a binge-plan row
  keeps trying). Other 4xx answers are terminal. Rule 2 is the `plan_show`
  column and its retry rule; the phase-2 triggers set it. Curator's
  `200 {"matched":true,"applied":false}` counts as delivered.
- **Housekeeping.** Deleting a user deletes that user's pending rows
  (including their `holder` rows) and counters, except a `binge_leave` that
  names them by id. Delivered and failed rows are deleted 30 days after they
  settled.
- **Upgrades.** The triggers, indexes and counter are versioned as one set
  (`watch_signal_schema`). A node replaces only an older set, so in a rolling
  upgrade or rollback an older node leaves a newer set alone. The install
  transaction starts with a guard that fails if a newer set was installed
  after the plan was chosen, and the marker never goes down. A future
  rebuild or copy of `watch_state` must write `signal_source` as `NULL`, as
  imports do, or the insert trigger treats the copied row as a new watch.

## What cinema sends

- **Identity on every event** (built). `issuer` (this server's issuer UUID) and
  `user_id` (the user's permanent wire UUID). `user` stays, for display.
- **`started`** (built) is sent once per user, episode and watch-through, when
  playback first passes 2 minutes or 5% of the runtime, whichever is earlier.
  It is decided where progress is saved, so every client counts the same. A
  watch-through ends at `watched`, and a rewatch sends `started` again.
- **`unwatched`** (built) is sent when a user marks an episode unwatched, and
  when a member takes back *Skip this episode* on one they have not watched.
  That one carries `"skip_undone": true`, and Curator 0.67.4 and later drop
  the skip with it; an older one keeps the episode skipped. An ordinary
  mark-unwatched leaves a skip in place on both sides.
- **`skipped`** is sent when a member chooses *Skip this episode* (the show
  page and Up next offer it). Without it, an episode a member passed over
  stops waiting for them 7 days later.
- **`watched`** gains `source` (built): `playback` or `mark`. Curator waits an hour
  after a mark-watched before offloading, so a mistaken *mark season watched*
  can be undone.
- **`holder`** (built at `started` and `watched`) is for anyone not in the
  plan, on a show with an open plan.
  - It carries show ids, season, episode, `at`, `holder_ref` and `finished`.
  - It is sent only for a regular episode: season and episode both 1 or
    later. Curator answers a holder with no `holder_ref`, or a season or
    episode below 1, with a 400, since specials never enter a plan (ADR 0033
    §3), so cinema queues none for a special or an unnumbered episode
    (watch-signal object set version 3, SQLite v174).
  - It is sent at `started`, then at most every 24 h while their progress
    moves, and with `finished: true` at the end (the 24 h refresh, and a
    catch-up for a `started` sent before their `holder_ref` existed, are
    built: see "Built (phase 2, sync)").
  - `holder_ref` is an HMAC of the plan id and the user, under a key cinema
    generates and keeps. It is stable per person and plan, and Curator cannot
    reverse it. It is stable per person, plan and setting epoch: it
    rotates when "Send watch state to Curator" changes, so a holder cannot be
    tied to the same person's named events (built). In a small
    household it is still guessable, and the *Just watch* dialog says so.
- **Plan events:**
  - **`binge_start`** carries the show's ids, the requester's `from` and the
    number of invitations. Who was invited stays in cinema until they accept.
  - **`binge_join`** carries `from`, plus the invitation id when accepting.
    It is also how a paused member picks up again, and how a non-member asks
    to join.
  - **`binge_leave`** is sent when a member leaves, and when a cinema user is
    deleted (built). Like every plan event it carries the show's `kind`,
    `tmdb` and `imdb` besides `plan_id`.
  - **`binge_end`** comes from the requester or a cinema admin.
- **`binge_sync`** (built), every 15 minutes per open plan: each member's
  watched and skipped episodes, their watch-through in progress, their
  `from`, and their highest `seq` when the snapshot was built.
  - Curator offloads an episode only when a snapshot under 1 hour old and the
    events agree.
  - An entry older than an applied event is ignored.
  - So a lost, late or stale message cannot delete anything.
- **History for a new member** (built). When a person becomes an active
  member, what they had already watched of the show from their `from` on is
  sent as ordinary `watched` events under their new consent, so Curator's
  window starts where they are, not at `from`.

**Consent.**

- `Send watch state to Curator` stays off by default, and still governs named
  events in general.
- **Joining a plan is consent** for that person and that show. A member's
  named events for the plan's show are sent whatever the setting.
- **Everyone else,** on a show with an open plan, is sent only as `holder`. If
  the setting is on, their named events are also sent, as today.
- The join dialog says this in one line.

Cinema learns which shows have open plans from `binge_status` (below), and
refreshes that at least every 5 minutes. Consent comes from cinema's own
member record, never from Curator: a person counts as a member only once a
per-user read shows them active, so a pending join request or an accepted
invitation is not consent yet, and `binge_join` itself is the only named
event sent for them until then. Holds last 21 days and the snapshot backs
everything, so a stale list costs at worst a late `holder`, never a deletion.

**Built (phase 2, store).** `crates/plurx-core/src/store/binge.rs`, the same
SQL on SQLite (v170) and Hiqlite, versioned as one object set
(`binge_schema`) like the watch signals:

- `binge_plan_show` mirrors `plan_shows`, replaced whole in one transaction
  from a successful read. Plans that left lose their members and pending
  invitations recorded before the read's first second (times are Unix
  seconds), and their holder refs and holder sends.
- `plan_shows` does not say who started a plan. The per-show `binge_status`
  read does (`requested_by.user_id`, the requester's wire user id), and the
  poller records it on the mirror row (`requested_by`), where it survives
  later `plan_shows` refreshes. The requester is internal, used only to
  bind invitations: the binge routes (PR4) must not show it to anyone who
  is not a member of the plan.
- `binge_member` is `requested` until Curator shows the person active, then
  `active`; only `active` is consent.
- `binge_invitation` keeps who was invited. An invitation joins only the plan
  it is bound to: one its inviter started. It is bound when made for such a
  plan, or when the mirror shows an open plan for its show whose
  `requested_by` is the inviter. If the show's open plan was started by
  someone else, the inviter's start was absorbed, and the invitation
  expires. This can expire an invitation made just before a read too early,
  if the mirror still lists a plan that is ending and was started by
  someone else. That fails closed: nobody joins the wrong plan, and the
  inviter invites again. An invitation takes its show's ids from the show
  item, so the plan check and the join event use the same show. An unbound
  accept changes nothing. An accept records a `requested` member and queues
  the `binge_join` in the same transaction.
  An invitation still unbound after 7 days expires. Cinema has no per-user
  visibility (every signed-in person sees every show and every other user),
  so the invite route checks only that the invitee exists, and
  `GET /binge/people` lists exactly that set.
- `binge_skip`, `binge_holder_ref` (precomputed HMACs) and
  `binge_holder_sent` complete the set. Deleting a user deletes every binge
  row that names them. An import copies members, invitations, skips and
  start intents; the mirror and holder rows are rebuilt by the poller.
- Plan events go on the outbox in one transaction with the phase-1 `seq`
  formula and counter catch-up, so they are ordered with the person's watch
  events. The outbox row gains `plan_ref` and `consent` (`setting`, the
  default, `member`, `anonymous` or `action`; plan events are `action`).
  Routes and the poller come in the next phase-2 steps.

**Built (phase 2, triggers).** The watch-signal object set is at version 2
(SQLite v171) and the binge set at version 2 (SQLite v172); Hiqlite installs
the binge set first, then replaces an older watch-signal set. The `WHEN`
clauses are unchanged, so a mid-watch beat still runs no trigger body.

- A named event is written when the setting is on, or when the watcher is an
  `active` member of an open plan for the show (matched by TMDB or IMDb id;
  a movie never matches). Its `consent` is `member` or `setting`. A row about
  a plan's show has `plan_show` and `plan_ref` set. When several mirror rows
  match, `plan_ref` is the lowest plan the watcher is active in, else the
  lowest plan.
- Anyone else on a plan's show gets a `holder` at `started` (`finished:
  false`) and `watched` (`finished: true`), whatever the setting, if a
  `holder_ref` exists and the episode is a regular one (season and episode
  both 1 or later; object set version 3, SQLite v174, which replaces only
  the insert and update triggers; version 2 also queued specials, which
  Curator refused). Its body has no `user`, `user_id` or `seq`.
  `binge_holder_sent` records each one queued. A holder who starts and then
  unmarks the episode sends nothing more: the hold stays until Curator's
  21-day lapse.
- A holder row's `user_ref` is `NULL`; the person is in `anon_user` (SQLite
  v171), which only version 2 reads. The claim orders rows by
  `COALESCE(user_ref, anon_user)` and show, so `finished: true` never
  overtakes `false` or the person's earlier rows, and the user-delete
  cleanup deletes by either column. After a rollback, an older drain adds a
  wire id only to rows with a `user_ref`, so it can never name a holder; it
  may send a holder out of order, since it orders by `user_ref` alone.
- Deleting a user queues a `binge_leave` (`consent = 'action'`) for every
  plan Curator has seen them in, from a `BEFORE DELETE` trigger that reads
  the live wire id first: an `active` member, or a `requested` one whose
  `binge_join` settled successfully or is pending and claimed or tried.
  Successful settlement writes a membership marker (`binge_join_queued`,
  SQLite v172) that survives outbox expiry and disappears with membership.
  Expired failures and earlier users' settled rows never prove delivery. A
  join never claimed is dropped with the user and sends no leave; nor does a
  join that failed terminally (a 4xx), a request that queued no join, an
  invitee, a holder or a user with no wire id. The row has no `user_ref`, so the user-delete cleanup
  leaves it whatever order the triggers run in. Its `at` is the newest time
  the database holds for the person and plan (there is no clock in
  replicated SQL).
- Delivery re-checks the setting only for `setting` rows. In a rolling
  upgrade an older drain re-checks every row and fails member and holder rows
  while the setting is off, which is why plans wait until every node that can
  hold the outbox lease reports the `binge` feature.

**Built (phase 2, poller).** `crates/plurxd-app/src/binge.rs`:

- **Who is named.** A read sends `user_id` only for an admin, or a user
  with an `active` member row for that show's plan (any plan, for the read
  without ids), or, while the mirror has no open plan for the show, a user
  whose own `binge_start` for it Curator received in the last 30 days and who
  has not left it since. The mirror can be a poll old, so this can name them
  on a read of a plan someone else opened minutes ago; Curator answers as to
  any outsider. That last read
  is how the person who asked learns the owner declined, and why: Curator
  answers `state: "declined"` with `declined_reason` to them alone, for 7
  days (curator 0.67.5). A request the owner leaves longer than 30 days is
  declined unseen, since the delivered start is gone by then. The apps offer
  that person no Start while they are told so; the owner can still open a
  binge on the show. A plan closed before any poll saw it leaves an accepted
  start behind: the poller asks about it (anonymously) and, told there is no
  plan, removes the start and expires its invitations. The poller also reads a `requested` member under their own
  id, for that plan only, once Curator has their `binge_join` (delivered,
  or delivered and purged): Curator already knows them there. Every other
  read is anonymous; no read names one person for another.
- **The client** (`BingeClient`) caches one answer per identity sent and
  show for 30 s. Nothing on the playback path calls it.
- **The poller** runs on the `watched:outbox` lease owner, every 5 minutes
  and on a wake, as its own task under a 60 s timeout, so a hung Curator
  cannot stall the drain. It reads the no-ids form (no `user_id`) and
  replaces the mirror only from a supported answer: one with `plan_shows`
  and not `matched: false` (per show: one with `state`). An error or an
  older Curator changes nothing. Then, per open plan: an anonymous per-show
  read records `requested_by`, which binds or absorbs invitations; a
  `requested` member Curator lists as `active` is activated (only then is
  it consent); a missing list or entry changes nothing. Week-old unbound
  invitations expire.
- **Opened plans** (Curator ADR 0033 §2, amended 2026-12-19). The owner can
  open a plan from Curator: no requester (`requested_by` null), no members,
  `"open": true`, waiting `join` while nobody is in it. No requester will
  ever be named, so when the per-show read shows the mirrored plan opened,
  the poller settles it at once (`binge_plan_opened`): every start on the
  show made before the read that Curator already has was absorbed ("the
  existing plan stands") and goes, withdrawn ones too and with no
  `binge_leave` (Curator made nobody a member); every unbound invitation on
  the show made before the read expires. Those people see the opened plan
  and join it. A join on an opened plan is a `requested` row like any
  other and becomes `active` when the poller next reads them active, which
  the join's wake brings forward; Curator takes it at once unless the owner
  removed that person, when it is a request the owner decides.
- **Holder refs.** HMAC-SHA256 under `binge.holder_key` (32 random bytes,
  replicated, seeded with an insert that keeps an existing value, then read
  back; only ever a bound parameter, never logged) of a domain tag, the plan
  id, the user's wire id and the watch-sync epoch, length-prefixed. They are
  computed for every user and open plan after each mirror refresh, when an
  admin creates a user, and when the setting changes. `binge.watch_sync_epoch`
  rises in the same transaction as any change to "Send watch state to
  Curator", which also deletes every ref; refs computed under an older epoch
  are not written. Old refs are never finished; Curator lets them lapse.
- **Rolling upgrades.** Each heartbeat advertises `binge_v2` (`binge_v1`
  before snapshots; no tagged build advertised it). The poller reads nothing
  while any node in the roster lacks it on its current heartbeat. A rollback
  stops it and clears nothing, except pending `binge_sync` rows: the lease
  owner deletes them while the check fails, since an older drain sends a
  row with no `user_ref` unchecked when the setting is on. The connection
  test's `"binge"` feature uses the same check (see "Capability").

**Built (phase 2, routes).** `crates/plurxd-http/src/http/binge.rs`
(docs/API.md, "binge"), on binge object set version 3 (SQLite v173):

- **Start** writes a start intent, the invitations (deduplicated, never the
  starter, at most 20) and `binge_start` counting exactly the ones made, in
  one transaction; a show with a mirrored plan answers `plan_exists`.
  Curator's per-show read names the requester; the poller then turns a
  delivered start into a `requested` member with its join marker, which the
  usual read activates, and drops other people's earlier starts on the show
  (absorbed). A start Curator refused (or ignored, below) expires its
  invitations. A withdrawn start no drain claimed is dropped; one Curator
  may have seen, or a deleted starter's, is left by wire id once the plan
  is known, and until then the person cannot join the show's plan (409
  `already_starting`). Another person's start still waiting to be sent is
  not absorbed. Starts no plan named expire after a week, on supported
  reads only. An import copies them with the outbox, so a withdrawn start
  keeps its leave.
- **Join** asks the lowest open plan on the show and never downgrades an
  `active` member. **Leave** sends `binge_leave` only for a plan Curator
  may have seen the person in and drops a join no drain claimed. **Skip**
  sends `skipped` once per membership, for an active member's regular
  episode; taking it back sends one `unwatched` with `skip_undone`, unless they have watched the
  episode since (the watch is then what counts). A leave part-way through an
  episode queues that person's `holder` for it ahead of the `binge_leave`, in
  the same transaction and lane, so the episode is never free to go in
  between. **End** is for the requester, or an admin, sent with
  `"admin": true`; an admin's `binge_status` read says so too.
- **Ignored plan events.** A plan event Curator answers `200 {"matched":
  false}` fails for good (a leave: see below), so nothing it ignored is
  recorded as delivered.
- **Off.** Mid-upgrade, unpaired or unsupported: reads answer 200
  `{supported: false, reason}`, writes 409 with the reason. Consent
  withdrawals (leave, taking a skip back, decline, withdraw) are exempt:
  they wait only for the cluster upgrade, never for Curator; what Curator
  must learn waits in the outbox.
- **Consent at delivery.** A watch row queued under a member's consent is
  sent by name only while the person is still an active member of that
  plan (otherwise only under "Send watch state to Curator"). A
  `binge_leave` Curator answers `{"matched": false}` waits while Curator
  may be without plans (the last poll said so, or none has read it yet),
  so a downgrade cannot lose it; from a Curator known to have plans it
  fails for good (the plan is gone).
- **Privacy.** Wire ids and `issuer` never leave the routes; `requested_by`
  is shown to the plan's members and admins only, an invitee to its inviter
  only.
- **For the screens (phase 3 server prep).** `GET /binge/people` lists who
  the caller may invite: every other user, `{id, username}` by username,
  off like the other reads. The overview gives each `plans` entry `show`,
  the local show item matched by the entry's TMDB/IMDb ids or else its
  `plan_shows` entry's (`null` when this server has no such show), and both
  reads give `me`, the caller's user id, so a client finds its own
  `members` row. Home's built-in keys gain `binging`, the rail of the
  caller's plans and invitations, which a client draws only when there is
  one.
- **Opened plans on the screens.** `GET /binge` also returns Curator's
  `open_plans` (the opened plans the asker is not in), each with its local
  `show`, and a show read carries `open`. An outsider on an opened plan is
  offered *Join*, not *Ask to join*; a pending row there reads *Joining…*;
  Home's rail adds an *Open to join* card per opened plan, leaving out any
  the person already asked to join, joined, is leaving, or is starting a
  binge on, since an anonymous or 30-second-old read can still list it.
  Owner-named invitees (Curator 0.65.0) are gone, and with them waiting
  `invited` and the rail's invited card.

**Built (phase 2, sync).** `crates/plurx-core/src/store/binge.rs` and
`crates/plurxd-app/src/{binge,watched}.rs`, with no schema change (binge
object set version 3, SQLite v173):

- **Snapshots.** After each poll, while the last poll that read Curator
  found plans (a poll that failed leaves that as it was), the lease owner
  queues one `binge_sync` per open plan with an active member, in one
  statement: each active member with a wire id, in wire id order, with
  their highest `seq`, their `from`, and the regular episodes of the show
  (season 0 left out; a show present as several items counts once) they
  have watched, skipped in this membership and not watched, and are
  watching through. At most one row per plan exists: a new one is queued
  once the last is 14 minutes old, whatever became of it, and a plan that
  left the mirror takes its row. The row has no `user_ref`, so it waits
  behind no one's lane; `consent` is `member`.
- **Delivery.** A snapshot is sent as written only while it is still true:
  its plan is open and everyone it names is still an active member, by the
  same wire id, with no event newer than its `seq` (that is also its
  consent check). One that stopped being true is not sent and not failed:
  the drain deletes it and wakes the poller, whose next pass builds the
  replacement under its own checks (Curator has plans, cluster ready). `200 {"matched":
  false}` settles it `ok` (nothing is recorded as delivered by a snapshot)
  and wakes the poller; failures are those of any row.
- **Holder refresh.** In the same pass, a `holder` (the trigger's body and
  lane) is queued for an episode someone outside the show's plans is
  watching through, progress in the last 21 days, when none was ever
  queued (their `started` came before their `holder_ref`), or when the last
  is 24 hours old and their progress moved since. A repeat, or a second
  lease owner, queues nothing. Like the triggers, it skips a special or an
  unnumbered episode, which Curator refuses.
- **Holder refs** are merged, not replaced: the set computed for every user
  and open plan is compared with the stored refs, and only the missing ones
  are inserted (none, nothing is written), so a set computed before another
  node created a user never removes that user's ref. Each ref carries the
  wire id it was computed from and lands only while that is the user's live
  one, so a ref for a deleted user never reaches a new user given its id.
- **History.** The poller's activation of a `requested` member queues,
  before the activation in the same transaction, one `watched` (`source:
  mark`, at the watch's time) per regular episode at or after their `from`
  they have watched, then a `started` for each they are watching again,
  each with the next `seq`, `consent = 'member'`. Episodes before `from`
  are not sent. A member already sent under "Send watch state to Curator"
  gets them again with newer `seq`; Curator applies the same state.
  Known cost: the history shares the member's lane, which drains about
  one row a second, so a long history delays their live events by that
  long, and leaving and rejoining sends it again.
- **Unsupported Curator (known limit).** While the last poll says Curator
  has no plans, nothing new is built and no holder is refreshed, but the
  mirror is kept, so member and holder rows the triggers write are still
  sent (the recipient and data the member agreed to). Closing a mirror row
  no supported read has confirmed for 21 days is for the owner to decide.
- **Backups (known limit).** A snapshot carries each member's highest
  counter. After restoring an older backup that is below what Curator
  applied until the person's next event, so Curator ignores their entry and
  offloads that need them wait.

## What cinema reads (`binge_status`)

`binge_status` is a direct call to curator's webhook, not on the outbox. It
changes nothing.

- **With a show's ids,** it answers that show's plan:
  - state and waiting reason;
  - lead and trail;
  - each episode's state;
  - each member's state, next episode and pause date, but only if the asker
    is a member, the requester or a cinema admin.
- **Without ids,** it answers the asker's open plans, the opened plans
  anyone may join that the asker is not in (`open_plans`), plus
  `plan_shows`.
- **Without a plan,** it answers `state: none` with the defaults, for the
  start dialog.
- **Bytes are never included.** A `held` episode never names the holder;
  cinema shows the holder their own hold from its own data.

Cinema polls it while a show page, the end-of-episode card or Home is on
screen, at most every 30 s. It caches the last answer and never blocks
playback on it. A curator without binge support answers `200 {"matched":
false}` with no `state`, and cinema then shows no binge UI.

## Screens

These are the frames of the UI proposal:

1. **Start dialog.** Pick members, who are invited until they accept, and
   where you start from. It shows the pause rule (21 days, counted only while
   an episode is ready for you) and the defaults, says that the binge's own
   episodes are removed once nobody is waiting for them and that the owner
   approves first, then asks the approver.
2. **Show page.** A member strip, then each episode as offloaded, kept (with
   the reason), ready, downloading, searching or not aired yet. *Get them
   back* stays admin-only, as today.
3. **Up next.** Ready (countdown), almost ready (countdown held), not
   available yet, or waiting on the group. The library learns of an episode
   only when its file is scanned, so the plan's `episodes` say when one after
   the library's last is not here yet, or, for an active member, one in a gap
   before its next is downloading, searched for or waiting for space. The card
   names that one, with no Skip until it has an item, and becomes the library's
   episode when it lands. Once its file is on disk in Curator the card waits 4
   polls (2 minutes) for the scan, then gives way to the library's next, or
   closes: the file may be filed under another episode. The library's own next episode
   never waits for that read; the end of the library waits 3 s at most.
   An almost-ready card says whether it will play by itself (autoplay on).
4. **Home rail, "Binging".** The signed-in user's plans, their invitations,
   and the plans the owner opened that they may join. A plan's card says what
   it waits for (else its state), the user's next episode and who else is
   watching along.
5. **Join, invite, paused and end dialogs.** A non-member can *Ask to join*
   (or, on a plan the owner opened, *Join*, taken at once), which shows what
   comes back, or *Just watch, don't join*, which shows the 21-day hold and
   that the hold is anonymous. Every dialog that joins someone says who will
   see which episode they are on: the members, the requester and the admins.

All of it renders from `binge_status`; cinema computes no window.

## Capability

The connection test's `features` gains `"binge"` (built) while this server
sends the identity fields, `started` and `unwatched` under the outbox rules
above, and `holder` and `binge_sync`: every node in the cluster advertises
`binge_v2` on its current heartbeat (so whichever holds the outbox lease
builds snapshots) and the Curator webhook is set. Mid-upgrade or unpaired,
it is left out. Curator offers binge controls for a connection only then,
as advice, never a gate. Rollout: every cinema node first, then curator.

## Not in this contract

- Cinema decides nothing about acquisition or offload, and keeps no window.
- There is no group concept on cinema users: a plan's members are its group.
- Movies are not part of it, and neither is season 0.

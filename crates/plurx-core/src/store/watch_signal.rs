//! Watch signals for Curator, decided at the durable watch write
//! (docs/features/PIPELINE-CONTRACT-BINGE.md, phase 1).
//!
//! The watched outbox used to be filled by a spawned task after the write had
//! returned, from three of the five places that write watch state. A crash in
//! between lost the event, and Plex marks and coalesced Jellyfin finals never
//! sent one. Now the event is written by the same statement that writes the
//! progress or the mark, on both backends, through one pair of triggers on
//! `watch_state`:
//!
//! - A writer that should signal names itself in `watch_state.signal_source`
//!   in the same statement: `playback` for progress, `mark` for a manual
//!   mark (Plex `/:/scrobble` included), `absorb` for a remote import (Trakt,
//!   sharing) that may only raise the markers below and tells Curator
//!   nothing. The column keeps the last writer's name; only a statement that
//!   sets it fires the update trigger, so a writer that does not name a source
//!   (a repair copy, an import of rows, a restore) never fires it, and an
//!   import writes it as `NULL`.
//! - Two markers record what Curator has been told about the row.
//!   `signal_watched` is the last watched value signalled. `signal_phase` is
//!   the watch-through: `0` idle, `1` started (a `started` was decided), `2`
//!   finished and waiting for the position to fall back under the start
//!   threshold before a rewatch can start again. The trigger reconciles the
//!   row against them, so running it twice on the same row decides nothing
//!   new.
//! - **Hot path.** Both triggers carry, in their `WHEN`, the union of every
//!   step's condition on the row as written. A playback beat in the middle of
//!   a watch-through (started, not yet at 95%) matches none of them, so the
//!   trigger body does not run at all: the beat costs the `WHEN` comparisons
//!   on the new row and nothing else, with no second write of the row.
//! - The markers advance whether or not `Send watch state to Curator` is on;
//!   only the outbox row is conditional on it. Turning the setting on later
//!   does not replay history.
//!
//! **`started`** is decided when a playback write first puts the position at
//! or past 2 minutes or 5% of the runtime, whichever is earlier, in an idle
//! watch-through. **`watched`** carries `source`: `playback` when a playback
//! write reaches 95% in an open watch-through (or an item never signalled
//! watched), `mark` for a manual mark. **`unwatched`** is a manual unmark
//! (`source` `mark` only; playback never un-watches) of an item that was
//! signalled watched or started.
//!
//! **`seq`.** Each outbox row takes the next value of a durable counter,
//! `watched_seq`, kept per `(user_id, show)` in the same statement. The next
//! value is the larger of one above every counter the user already has and
//! the write's own `updated_at` in milliseconds (`updated_at * 1000`), so it
//! increases per user as well as per show: a show whose item id changes (a
//! library merge) can never restart below what Curator has applied for it,
//! and neither can a counter rewound by restoring or importing an older
//! backup, because the clock floor is past anything issued before the
//! backup's newer events. Both terms are values in the database, so every
//! voter computes the same number.
//!
//! **Versioned objects.** The triggers, indexes and counter are one set with
//! a version in `watch_signal_schema`. The replicated install replaces only
//! an older set, so an older node restarting during a rolling upgrade or a
//! rollback leaves a newer set alone. A rebuild or copy of `watch_state`
//! must write `signal_source` as `NULL`, as the import does, or the insert
//! trigger takes the copied row for a new watch.
//!
//! **Binge plans (object-set version 2, SQLite v171).** Who may be named is
//! decided per row, from Cinema's own `binge_member` (never from Curator):
//!
//! - A named event is written when the setting is on, or when the watcher is
//!   an `active` member of an open plan (`binge_plan_show`, matched by the
//!   show's TMDB or IMDb id) for this show. A `requested` member has not
//!   consented yet (Fable D3). With several matching plans, `plan_ref` is the
//!   lowest the watcher is active in, else the lowest. The row's `consent`
//!   is `member` or `setting`; delivery re-checks the setting only for
//!   `setting`. A row about a plan's show carries `plan_show` and `plan_ref`.
//! - Anyone else on a plan's show also gets a `holder` at `started`
//!   (`finished: false`) and at `watched` (`finished: true`), with the
//!   precomputed `holder_ref` and `consent = 'anonymous'`, whatever the
//!   setting. The body has no `user`, `user_id` or `seq` (Curator
//!   `PIPELINE_CONTRACT.md` §4.8 gives `holder` none), so nothing on the wire
//!   names the person. (A leave queues a `holder` just ahead of the named
//!   `binge_leave`, so its timing can suggest whose it is.) With no
//!   `holder_ref` yet, nothing
//!   is sent. `binge_holder_sent` records when it was queued. A holder who
//!   starts and then unmarks sends nothing more; the hold lasts until
//!   Curator's 21-day lapse.
//! - **Object-set version 3 (SQLite v174)** sends a `holder` only for a
//!   regular episode (season and episode both 1 or later). Curator refuses
//!   a holder for a special (season 0) or an unnumbered episode with a 400,
//!   since specials never enter a plan, so version 2's rows for them only
//!   ever failed. Only the insert and update trigger bodies change.
//! - A holder row's `user_ref` is `NULL` and the person is in `anon_user`
//!   (v171), which only version 2 reads: the claim's lane is
//!   `COALESCE(user_ref, anon_user)` and show, and the user-delete cleanup
//!   deletes by either. After a rollback a version-1 drain, which adds a wire
//!   id to any row with a `user_ref`, cannot name a holder; it may send one
//!   out of lane order.
//! - Deleting a user queues a `binge_leave` for every plan Curator has seen
//!   them in (`active`, or a queued `binge_join` that was delivered or may
//!   have been sent), from a `BEFORE DELETE` trigger (see
//!   `user_leave_trigger!`).
//!
//! The `WHEN` clauses are unchanged, so the hot path is as cheap as in v1.
//!
//! **Housekeeping.** Deleting a user deletes that user's pending outbox rows,
//! holders included, and counters (`users.id` can be reused), except a `binge_leave` that names
//! them by id. A delivered or failed row is deleted 30 days after it
//! settled, by the settle of a later row.
//!
//! The JSON body is built here, in SQL, with the user's wire id when one has
//! been allocated; the drain adds it at delivery for a user that has none yet
//! (an allocation is a random id, which replicated SQL cannot make).

/// The SQLite migration that introduces the signal schema.
pub(crate) const SQLITE_INTRODUCED_SCHEMA: i64 = 169;

/// The start threshold for the row named by the prefix: 2 minutes, or 5% of a
/// known runtime when that is earlier.
macro_rules! start_threshold {
    ($p:literal) => {
        concat!(
            "(CASE WHEN ",
            $p,
            "duration_ms>0 AND ",
            $p,
            "duration_ms/20<120000 THEN ",
            $p,
            "duration_ms/20 ELSE 120000 END)"
        )
    };
}

/// The watched threshold, the same comparison the progress writers use.
macro_rules! reached_end {
    ($p:literal) => {
        concat!(
            "(",
            $p,
            "duration_ms>0 AND ",
            $p,
            "position_ms*1.0/",
            $p,
            "duration_ms>=0.95)"
        )
    };
}

/// Each event's condition on the current row. They run in this order, each
/// after the previous step's marker update.
macro_rules! unwatched_due {
    ($p:literal) => {
        concat!(
            "(NEW.signal_source='mark' AND ",
            $p,
            "watched=0 AND (",
            $p,
            "signal_watched=1 OR ",
            $p,
            "signal_phase=1))"
        )
    };
}
macro_rules! rearm_due {
    ($p:literal) => {
        concat!(
            "(NEW.signal_source='playback' AND ",
            $p,
            "signal_phase=2 AND ",
            $p,
            "position_ms<",
            start_threshold!($p),
            ")"
        )
    };
}
macro_rules! started_due {
    ($p:literal) => {
        concat!(
            "(NEW.signal_source='playback' AND ",
            $p,
            "signal_phase=0 AND ",
            $p,
            "position_ms>=",
            start_threshold!($p),
            ")"
        )
    };
}
macro_rules! watched_due {
    ($p:literal) => {
        concat!(
            "((NEW.signal_source='playback' AND ",
            reached_end!($p),
            " AND (",
            $p,
            "signal_phase=1 OR ",
            $p,
            "signal_watched=0)) OR (NEW.signal_source='mark' AND ",
            $p,
            "watched=1 AND (",
            $p,
            "signal_watched=0 OR ",
            $p,
            "signal_phase=1)))"
        )
    };
}

/// The markers a remote import leaves: it is what the row now says, told to
/// no one.
macro_rules! absorbed_phase {
    ($p:literal) => {
        concat!(
            "(CASE WHEN ",
            $p,
            "watched=1 OR ",
            reached_end!($p),
            " THEN 2 WHEN ",
            $p,
            "position_ms>=",
            start_threshold!($p),
            " THEN 1 ELSE 0 END)"
        )
    };
}
/// A remote import only raises the markers: what was already told stays
/// told.
macro_rules! absorb_raises {
    ($p:literal) => {
        concat!(
            "(NEW.signal_source='absorb' AND (",
            $p,
            "signal_watched<",
            $p,
            "watched OR ",
            $p,
            "signal_phase<",
            absorbed_phase!($p),
            "))"
        )
    };
}
/// Whether any step of the body can do anything for the row as written: the
/// triggers' `WHEN`. Each step's condition on the row before any marker moves
/// is listed, and a later step can only become due after an earlier one moved
/// a marker, so a row that matches none of them is left untouched.
macro_rules! any_due {
    () => {
        concat!(
            "(",
            unwatched_due!("NEW."),
            " OR ",
            rearm_due!("NEW."),
            " OR ",
            started_due!("NEW."),
            " OR ",
            watched_due!("NEW."),
            " OR ",
            absorb_raises!("NEW."),
            ")"
        )
    };
}
/// The next `seq` for the outbox row's user: above every counter the user
/// has, and never below the write's own time in milliseconds.
macro_rules! next_seq_for {
    ($user:literal, $at:expr) => {
        concat!(
            "MAX((SELECT COALESCE(MAX(q.seq),0)+1 FROM watched_seq q WHERE q.user_id=",
            $user,
            "),",
            $at,
            "*1000)"
        )
    };
}
macro_rules! next_seq {
    () => {
        next_seq_for!("w.user_id", "w.updated_at")
    };
}
/// The counter catch-up after an outbox insert for `$user`: every show whose
/// newest queued `seq` is above the user's counters takes it.
macro_rules! counter_catch_up {
    ($user:literal) => {
        concat!(
            "INSERT INTO watched_seq(user_id,show_id,seq) SELECT o.user_ref,o.show_ref,MAX(o.seq) FROM watched_outbox o ",
            "WHERE o.user_ref=",
            $user,
            " AND o.seq>(SELECT COALESCE(MAX(q.seq),0) FROM watched_seq q WHERE q.user_id=",
            $user,
            ") ",
            "GROUP BY o.user_ref,o.show_ref ON CONFLICT(user_id,show_id) DO UPDATE SET seq=excluded.seq"
        )
    };
}

/// `next_seq!`'s formula for an outbox row written outside the trigger
/// (binge plan events): `$1` the user, `$2` the event's time in seconds.
pub(crate) const NEXT_SEQ_FOR_PARAMS: &str = next_seq_for!("$1", "$2");
/// The trigger's own counter catch-up for user `$1`, run after an outbox
/// insert written outside the trigger.
pub(crate) const COUNTER_CATCH_UP_FOR_PARAM: &str = counter_catch_up!("$1");

/// Version 1, as v169 published it (its text never changes; version 2 is
/// below). One event: the outbox row (only with consent and an id Curator
/// can match), then the counter catch-up, then the marker step. `$event` is
/// the wire name, `$source` an SQL expression for `source` (or `NULL`), `$due`
/// the condition with the `w.` prefix and `$due_bare` the same without it.
macro_rules! emit_v1 {
    ($event:literal, $source:literal, $due:expr, $due_bare:expr, $marker:literal) => {
        concat!(
            "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,updated_at,claim_until,event,user_ref,show_ref,seq,plan_show) ",
            "SELECT json_patch('{}',json_object('event','", $event, "','kind',i.kind,'tmdb',s.tmdb_id,'imdb',s.imdb_id,",
            "'season',CASE WHEN i.kind='episode' THEN i.season_number END,'episode',CASE WHEN i.kind='episode' THEN i.episode_number END,",
            "'watched_at',CASE WHEN '", $event, "'='watched' THEN w.updated_at END,'at',w.updated_at,",
            "'seq',", next_seq!(), ",",
            "'source',", $source, ",'user',u.username,'user_id',j.wire_id,",
            "'issuer',(SELECT value FROM settings WHERE key='instance.id'))),",
            "0,'','pending',w.updated_at,w.updated_at,w.updated_at,0,'", $event, "',w.user_id,s.id,",
            next_seq!(), ",0 ",
            "FROM watch_state w JOIN items i ON i.id=w.item_id AND i.kind IN ('movie','episode') ",
            "JOIN items s ON s.id=CASE WHEN i.kind='movie' THEN i.id ELSE COALESCE(",
            "(SELECT a.id FROM items a WHERE a.id=i.parent_id AND a.kind='show'),",
            "(SELECT b.id FROM items a JOIN items b ON b.id=a.parent_id WHERE a.id=i.parent_id AND b.kind='show'),",
            "(SELECT c.id FROM items a JOIN items b ON b.id=a.parent_id JOIN items c ON c.id=b.parent_id WHERE a.id=i.parent_id AND c.kind='show')) END ",
            "JOIN users u ON u.id=w.user_id ",
            "LEFT JOIN jellyfin_entity_ids j ON j.entity_kind='user' AND j.native_id=w.user_id AND j.retired=0 ",
            "WHERE w.user_id=NEW.user_id AND w.item_id=NEW.item_id AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL) ",
            "AND EXISTS(SELECT 1 FROM settings WHERE key='monarr.watched_sync' AND value='1') AND ", $due, ";\n",
            counter_catch_up!("NEW.user_id"),
            ";\n",
            "UPDATE watch_state SET ", $marker, " WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ", $due_bare, ";\n"
        )
    };
}

/// The trigger body shared by the insert and update triggers.
macro_rules! signal_body_v1 {
    () => {
        concat!(
            emit_v1!(
                "unwatched",
                "NULL",
                unwatched_due!("w."),
                unwatched_due!(""),
                "signal_watched=0,signal_phase=0"
            ),
            "UPDATE watch_state SET signal_phase=0 WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ",
            rearm_due!(""),
            ";\n",
            emit_v1!(
                "started",
                "NULL",
                started_due!("w."),
                started_due!(""),
                "signal_phase=1"
            ),
            emit_v1!(
                "watched",
                "NEW.signal_source",
                watched_due!("w."),
                watched_due!(""),
                "signal_phase=2,signal_watched=1"
            ),
            "UPDATE watch_state SET signal_watched=MAX(signal_watched,watched),",
            "signal_phase=MAX(signal_phase,",
            absorbed_phase!(""),
            ") WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ",
            absorb_raises!(""),
            ";\n"
        )
    };
}

macro_rules! insert_trigger_v1 {
    () => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_insert AFTER INSERT ON watch_state ",
            "WHEN NEW.signal_source IS NOT NULL AND ",
            any_due!(),
            " BEGIN\n",
            signal_body_v1!(),
            "END"
        )
    };
}
macro_rules! update_trigger_v1 {
    () => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_update AFTER UPDATE OF signal_source ON watch_state ",
            "WHEN NEW.signal_source IS NOT NULL AND ",
            any_due!(),
            " BEGIN\n",
            signal_body_v1!(),
            "END"
        )
    };
}

/// The watched row `w`, its item `i` (a movie or an episode) and the show
/// `s` it belongs to (the movie itself for a movie).
macro_rules! show_rows {
    () => {
        concat!(
            "FROM watch_state w JOIN items i ON i.id=w.item_id AND i.kind IN ('movie','episode') ",
            "JOIN items s ON s.id=CASE WHEN i.kind='movie' THEN i.id ELSE COALESCE(",
            "(SELECT a.id FROM items a WHERE a.id=i.parent_id AND a.kind='show'),",
            "(SELECT b.id FROM items a JOIN items b ON b.id=a.parent_id WHERE a.id=i.parent_id AND b.kind='show'),",
            "(SELECT c.id FROM items a JOIN items b ON b.id=a.parent_id JOIN items c ON c.id=b.parent_id WHERE a.id=i.parent_id AND c.kind='show')) END "
        )
    };
}
/// The open plan `p` for the show, matched by TMDB or IMDb id (a movie never
/// matches: TMDB numbers movies and shows apart), and `m`, the watcher's
/// active membership of it. When more than one mirror row matches, `p` is
/// the lowest plan the watcher is an active member of, else the lowest
/// plan, so `m` is found whenever the watcher is active in any of them. A
/// `requested` member is not consent yet (Fable D3), so it does not join.
macro_rules! plan_rows {
    () => {
        concat!(
            "LEFT JOIN binge_plan_show p ON s.kind='show' AND p.plan_id=COALESCE(",
            "(SELECT MIN(x.plan_id) FROM binge_plan_show x JOIN binge_member y ON y.plan_id=x.plan_id ",
            "AND y.user_id=w.user_id AND y.state='active' WHERE x.tmdb=s.tmdb_id OR x.imdb=s.imdb_id),",
            "(SELECT MIN(x.plan_id) FROM binge_plan_show x WHERE x.tmdb=s.tmdb_id OR x.imdb=s.imdb_id)) ",
            "LEFT JOIN binge_member m ON m.plan_id=p.plan_id AND m.user_id=w.user_id AND m.state='active' "
        )
    };
}
/// Every outbox column a v2 event writes.
macro_rules! outbox_columns {
    () => {
        "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) "
    };
}

/// A named event (v2): sent when the server-wide setting is on, or when the
/// watcher is an active member of the open plan for this show, whatever the
/// setting says (joining was the consent). The row says which: `member`,
/// which delivery sends as it is, or `setting`, which delivery re-checks. A
/// row about a show with an open plan carries `plan_show` and the plan.
macro_rules! named {
    ($event:literal, $source:literal, $due:expr) => {
        concat!(
            outbox_columns!(),
            "SELECT json_patch('{}',json_object('event','", $event, "','kind',i.kind,'tmdb',s.tmdb_id,'imdb',s.imdb_id,",
            "'season',CASE WHEN i.kind='episode' THEN i.season_number END,'episode',CASE WHEN i.kind='episode' THEN i.episode_number END,",
            "'watched_at',CASE WHEN '", $event, "'='watched' THEN w.updated_at END,'at',w.updated_at,",
            "'seq',", next_seq!(), ",",
            "'source',", $source, ",'user',u.username,'user_id',j.wire_id,",
            "'issuer',(SELECT value FROM settings WHERE key='instance.id'))),",
            "0,'','pending',w.updated_at,w.updated_at,w.updated_at,0,'", $event, "',w.user_id,s.id,",
            next_seq!(), ",p.plan_id IS NOT NULL,p.plan_id,CASE WHEN m.user_id IS NULL THEN 'setting' ELSE 'member' END ",
            show_rows!(),
            "JOIN users u ON u.id=w.user_id ",
            "LEFT JOIN jellyfin_entity_ids j ON j.entity_kind='user' AND j.native_id=w.user_id AND j.retired=0 ",
            plan_rows!(),
            "WHERE w.user_id=NEW.user_id AND w.item_id=NEW.item_id AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL) ",
            "AND (m.user_id IS NOT NULL OR EXISTS(SELECT 1 FROM settings WHERE key='monarr.watched_sync' AND value='1')) AND ",
            $due, ";\n"
        )
    };
}
/// The episodes a `holder` may name, for the episode row `i`: a regular
/// episode, season 1 or later with an episode number of 1 or later. Curator
/// refuses a holder with no `holder_ref`, or with a season or episode below 1
/// (a special, or an episode it cannot place), with a 400 (`Hold`, ADR 0033
/// §3: specials never enter a plan), so none is queued. The holder refresh
/// (`binge.rs`) uses the same rule.
macro_rules! holder_episode {
    () => {
        "i.season_number>=1 AND i.episode_number>=1"
    };
}
/// `holder_episode!` for SQL built outside the triggers.
pub(crate) const HOLDER_EPISODE_SQL: &str = holder_episode!();
/// The rows a `holder` is sent for: a regular episode watched by someone who
/// is not an active member of the open plan for this show, with a
/// precomputed `holder_ref` for it.
macro_rules! holder_rows {
    () => {
        concat!(
            show_rows!(),
            plan_rows!(),
            "JOIN binge_holder_ref r ON r.plan_id=p.plan_id AND r.user_id=w.user_id ",
            "WHERE w.user_id=NEW.user_id AND w.item_id=NEW.item_id AND m.user_id IS NULL AND ",
            holder_episode!(),
            " AND "
        )
    };
}
/// Version 2's holder rows, as v171 published them (its text never changes):
/// a special or an episode with no number was queued too, and Curator
/// refused it.
macro_rules! holder_rows_v2 {
    () => {
        concat!(
            show_rows!(),
            plan_rows!(),
            "JOIN binge_holder_ref r ON r.plan_id=p.plan_id AND r.user_id=w.user_id ",
            "WHERE w.user_id=NEW.user_id AND w.item_id=NEW.item_id AND m.user_id IS NULL AND "
        )
    };
}
/// A `holder` (v2), whatever the setting: it names no one. The body carries
/// the `holder_ref` and no `user`, `user_id` or `seq`, so it cannot be tied
/// to the person's named events. The row's `user_ref` is `NULL`, so no
/// drain, not even a pre-v2 one after a rollback (it adds a wire id to any
/// row with a `user_ref`), can name it; the person is kept in `anon_user`,
/// which only v2 reads: the claim's lane key and the user-delete cleanup use
/// `COALESCE(user_ref, anon_user)`, so a holder is ordered with the person's
/// other rows for the show (`finished: true` never overtakes `false`) and
/// goes with them. The time it was queued is recorded for the 24-hour
/// refresh. `$rows` is `holder_rows!`, or version 2's.
macro_rules! holder {
    ($finished:literal, $due:expr, $rows:expr) => {
        concat!(
            "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent,anon_user) ",
            "SELECT json_patch('{}',json_object('event','holder','kind',i.kind,'tmdb',s.tmdb_id,'imdb',s.imdb_id,",
            "'season',i.season_number,'episode',i.episode_number,'at',w.updated_at,",
            "'holder_ref',r.ref,'finished',json('", $finished, "'),",
            "'issuer',(SELECT value FROM settings WHERE key='instance.id'))),",
            "0,'','pending',w.updated_at,w.updated_at,w.updated_at,0,'holder',NULL,s.id,NULL,1,p.plan_id,'anonymous',w.user_id ",
            $rows,
            $due,
            ";\n",
            "INSERT INTO binge_holder_sent(plan_id,user_id,item_id,at) SELECT p.plan_id,w.user_id,w.item_id,w.updated_at ",
            $rows,
            $due,
            " ON CONFLICT(plan_id,user_id,item_id) DO UPDATE SET at=excluded.at;\n"
        )
    };
}
/// The counter catch-up and the marker step after an event's rows.
macro_rules! settle_step {
    ($due_bare:expr, $marker:literal) => {
        concat!(
            counter_catch_up!("NEW.user_id"),
            ";\n",
            "UPDATE watch_state SET ",
            $marker,
            " WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ",
            $due_bare,
            ";\n"
        )
    };
}

/// The trigger body since v2: the same steps and markers as v1, with the
/// plan consent rule on named events and a `holder` at `started` and
/// `watched`. Version 3 sends a holder only for a regular episode
/// (`holder_rows!`); `$rows` is version 2's for its published text.
macro_rules! signal_body {
    ($rows:expr) => {
        concat!(
            named!("unwatched", "NULL", unwatched_due!("w.")),
            settle_step!(unwatched_due!(""), "signal_watched=0,signal_phase=0"),
            "UPDATE watch_state SET signal_phase=0 WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ",
            rearm_due!(""),
            ";\n",
            named!("started", "NULL", started_due!("w.")),
            holder!("false", started_due!("w."), $rows),
            settle_step!(started_due!(""), "signal_phase=1"),
            named!("watched", "NEW.signal_source", watched_due!("w.")),
            holder!("true", watched_due!("w."), $rows),
            settle_step!(watched_due!(""), "signal_phase=2,signal_watched=1"),
            "UPDATE watch_state SET signal_watched=MAX(signal_watched,watched),",
            "signal_phase=MAX(signal_phase,",
            absorbed_phase!(""),
            ") WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ",
            absorb_raises!(""),
            ";\n"
        )
    };
}

/// The triggers since v2 keep v1's `WHEN` exactly: a playback beat in the
/// middle of a watch-through still runs no body. With no argument, the
/// current version; `insert_trigger_v2!` is v171's published text.
macro_rules! insert_trigger {
    () => {
        insert_trigger!(holder_rows!())
    };
    ($rows:expr) => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_insert AFTER INSERT ON watch_state ",
            "WHEN NEW.signal_source IS NOT NULL AND ",
            any_due!(),
            " BEGIN\n",
            signal_body!($rows),
            "END"
        )
    };
}
macro_rules! update_trigger {
    () => {
        update_trigger!(holder_rows!())
    };
    ($rows:expr) => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_update AFTER UPDATE OF signal_source ON watch_state ",
            "WHEN NEW.signal_source IS NOT NULL AND ",
            any_due!(),
            " BEGIN\n",
            signal_body!($rows),
            "END"
        )
    };
}
macro_rules! insert_trigger_v2 {
    () => {
        insert_trigger!(holder_rows_v2!())
    };
}
macro_rules! update_trigger_v2 {
    () => {
        update_trigger!(holder_rows_v2!())
    };
}

/// The time a user-delete `binge_leave` is stamped with, for the member row
/// `m` and its plan `p`: there is no clock in replicated SQL, so it is the
/// newest time the database itself holds for them: the join, the plan's last
/// refresh, the user's last watch write and the outbox's last change.
macro_rules! leave_at {
    () => {
        concat!(
            "MAX(m.joined_at,COALESCE(p.refreshed_at,0),",
            "COALESCE((SELECT MAX(ws.updated_at) FROM watch_state ws WHERE ws.user_id=OLD.id),0),",
            "COALESCE((SELECT MAX(o.updated_at) FROM watched_outbox o),0))"
        )
    };
}
/// A deleted user leaves every plan Curator has seen them in: an `active`
/// member, or a `requested` one whose queued `binge_join`
/// (`binge_join_queued`) was delivered (`ok`) or may have been sent: still
/// `pending` but claimed by a drain (`claim_until` set) or already tried
/// (`attempts > 0`, a timeout may have reached Curator). Replicated SQL has
/// no clock, so an expired claim counts as claimed. A join that settled
/// `ok` retains its membership marker after outbox expiry. A
/// join never claimed is dropped with the user (the cleanup deletes it), so
/// no lone leave goes; a join that failed terminally (a 4xx) sends no leave;
/// a request that never queued a join, an invitee who never accepted and a
/// holder send nothing. An `active` member always leaves, even with a
/// resume `binge_join` still pending: Curator already counts them. It
/// runs before the delete, while the user's wire id is still live (the
/// `jellyfin_retire_user` trigger retires it after), and only for a user who
/// has one: Curator never knew anyone else by id. The row carries no
/// `user_ref`, so the user-delete cleanup, which deletes the user's pending
/// rows, leaves it alone whatever order the delete triggers run in, and the
/// drain sends the body as it is. Its `seq` is the trigger's formula over
/// the user's counters, read before the cleanup deletes them.
macro_rules! user_leave_trigger {
    () => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_user_leave BEFORE DELETE ON users BEGIN\n",
            outbox_columns!(),
            "SELECT json_patch('{}',json_object('event','binge_leave','plan_id',m.plan_id,",
            "'kind',CASE WHEN p.plan_id IS NOT NULL THEN 'show' END,'tmdb',p.tmdb,'imdb',p.imdb,",
            "'at',", leave_at!(), ",'seq',", next_seq_for!("OLD.id", leave_at!()), ",",
            "'user',OLD.username,'user_id',j.wire_id,",
            "'issuer',(SELECT value FROM settings WHERE key='instance.id'))),",
            "0,'','pending',", leave_at!(), ",", leave_at!(), ",", leave_at!(), ",0,'binge_leave',NULL,NULL,NULL,1,m.plan_id,'action' ",
            "FROM binge_member m ",
            "JOIN jellyfin_entity_ids j ON j.entity_kind='user' AND j.native_id=m.user_id AND j.retired=0 ",
            "LEFT JOIN binge_plan_show p ON p.plan_id=m.plan_id ",
            "WHERE m.user_id=OLD.id AND (m.state='active' OR ",
            "EXISTS(SELECT 1 FROM binge_join_queued q WHERE q.plan_id=m.plan_id AND q.user_id=m.user_id) ",
            "OR EXISTS(SELECT 1 FROM watched_outbox o WHERE o.user_ref=OLD.id AND o.event='binge_join' ",
            "AND o.plan_ref=m.plan_id AND o.created_at>=m.joined_at AND o.status='pending' ",
            "AND (o.claim_until<>0 OR o.attempts>0))) ORDER BY m.plan_id;\n",
            "END"
        )
    };
}

macro_rules! counter_table {
    () => {
        "CREATE TABLE IF NOT EXISTS watched_seq (\
         user_id INTEGER NOT NULL, show_id INTEGER NOT NULL, seq INTEGER NOT NULL, \
         PRIMARY KEY(user_id, show_id)) STRICT"
    };
}
macro_rules! head_index_v1 {
    () => {
        "CREATE INDEX IF NOT EXISTS watched_outbox_head ON watched_outbox(user_ref, show_ref, id) \
         WHERE status = 'pending'"
    };
}
/// v2: the lane key is the named user or, for a `holder`, the anonymous one.
macro_rules! head_index {
    () => {
        "CREATE INDEX IF NOT EXISTS watched_outbox_head ON watched_outbox(COALESCE(user_ref, anon_user), show_ref, id) \
         WHERE status = 'pending'"
    };
}
macro_rules! seq_index {
    () => {
        "CREATE INDEX IF NOT EXISTS watched_outbox_seq ON watched_outbox(user_ref, seq)"
    };
}
macro_rules! done_index {
    () => {
        "CREATE INDEX IF NOT EXISTS watched_outbox_done ON watched_outbox(updated_at) \
         WHERE status IN ('ok', 'failed')"
    };
}
/// A deleted user's queued events and counters go with the user: the id can
/// be reused, and the events name someone who is no longer there.
macro_rules! user_delete_trigger_v1 {
    () => {
        "CREATE TRIGGER IF NOT EXISTS watch_signal_user_delete AFTER DELETE ON users BEGIN\n\
         DELETE FROM watched_outbox WHERE user_ref=OLD.id AND status='pending';\n\
         DELETE FROM watched_seq WHERE user_id=OLD.id;\n\
         END"
    };
}
/// v2: a `binge_leave` the user queued themselves and that names them by id
/// is kept, detached from the user id (which can be reused), so leaving a
/// plan and then being deleted still tells Curator; every other queued row
/// goes. The leaves `watch_signal_user_leave` queues carry no user id, so
/// this never touches them.
macro_rules! user_delete_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS watch_signal_user_delete AFTER DELETE ON users BEGIN\n\
         UPDATE watched_outbox SET user_ref=NULL,show_ref=NULL WHERE user_ref=OLD.id AND status='pending' \
         AND event='binge_leave' AND EXISTS(SELECT 1 FROM json_each(payload) WHERE key='user_id');\n\
         DELETE FROM watched_outbox WHERE (user_ref=OLD.id OR anon_user=OLD.id) AND status='pending';\n\
         DELETE FROM watched_seq WHERE user_id=OLD.id;\n\
         END"
    };
}
/// Settled rows are kept 30 days for the settings page and support, then
/// deleted by the settle of a later row. `NEW.updated_at` is the settle's own
/// time, so every voter deletes the same rows.
macro_rules! purge_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS watched_outbox_purge AFTER UPDATE OF status ON watched_outbox \
         WHEN NEW.status IN ('ok', 'failed') BEGIN\n\
         DELETE FROM watched_outbox WHERE status IN ('ok', 'failed') AND updated_at<NEW.updated_at-2592000;\n\
         END"
    };
}
macro_rules! marker_backfill {
    () => {
        concat!(
            "UPDATE watch_state SET signal_watched=watched, signal_phase=",
            absorbed_phase!("")
        )
    };
}

/// Columns, each with the name `pragma_table_info` reports for it, so the
/// replicated install adds only what is missing.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const COLUMNS: [(&str, &str, &str); 9] = [
    (
        "watch_state",
        "signal_phase",
        "ALTER TABLE watch_state ADD COLUMN signal_phase INTEGER NOT NULL DEFAULT 0 CHECK (signal_phase IN (0, 1, 2))",
    ),
    (
        "watch_state",
        "signal_watched",
        "ALTER TABLE watch_state ADD COLUMN signal_watched INTEGER NOT NULL DEFAULT 0 CHECK (signal_watched IN (0, 1))",
    ),
    (
        "watch_state",
        "signal_source",
        "ALTER TABLE watch_state ADD COLUMN signal_source TEXT CHECK (signal_source IS NULL OR signal_source IN ('playback', 'mark', 'absorb'))",
    ),
    (
        "watched_outbox",
        "event",
        "ALTER TABLE watched_outbox ADD COLUMN event TEXT NOT NULL DEFAULT 'watched'",
    ),
    (
        "watched_outbox",
        "user_ref",
        "ALTER TABLE watched_outbox ADD COLUMN user_ref INTEGER",
    ),
    (
        "watched_outbox",
        "show_ref",
        "ALTER TABLE watched_outbox ADD COLUMN show_ref INTEGER",
    ),
    (
        "watched_outbox",
        "seq",
        "ALTER TABLE watched_outbox ADD COLUMN seq INTEGER",
    ),
    (
        "watched_outbox",
        "plan_show",
        "ALTER TABLE watched_outbox ADD COLUMN plan_show INTEGER NOT NULL DEFAULT 0 CHECK (plan_show IN (0, 1))",
    ),
    // v2 (v171): the user a `holder` row is about, read only by v2.
    (
        "watched_outbox",
        "anon_user",
        "ALTER TABLE watched_outbox ADD COLUMN anon_user INTEGER",
    ),
];

/// Which of [`COLUMNS`] exist, by `table.column`.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const COLUMN_PRESENT_SQL: &str = "SELECT 'watch_state.' || name AS name \
     FROM pragma_table_info('watch_state') WHERE name LIKE 'signal_%' \
     UNION ALL SELECT 'watched_outbox.' || name AS name FROM pragma_table_info('watched_outbox') \
     WHERE name IN ('event', 'user_ref', 'show_ref', 'seq', 'plan_show', 'anon_user')";

/// The version of the object set below: the trigger bodies, indexes and
/// counter as one unit. A release that changes any of them raises it (and,
/// for SQLite, ships a migration that installs the new set). Version 2 adds
/// the binge-plan consent rule, the `holder` event and the user-delete
/// `binge_leave` (SQLite v171). Version 3 queues a `holder` only for a
/// regular episode, never a special Curator refuses (SQLite v174).
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const OBJECT_SET_VERSION: i64 = 3;
macro_rules! object_set_version {
    () => {
        "3"
    };
}

macro_rules! marker_table {
    () => {
        "CREATE TABLE IF NOT EXISTS watch_signal_schema (\
         singleton INTEGER PRIMARY KEY CHECK (singleton = 1), version INTEGER NOT NULL) STRICT"
    };
}
/// Raises the marker to this binary's version, or to `$version`.
macro_rules! marker_set {
    () => {
        marker_set!(object_set_version!())
    };
    ($version:expr) => {
        concat!(
            "INSERT INTO watch_signal_schema(singleton, version) VALUES (1, ",
            $version,
            ") ON CONFLICT(singleton) DO UPDATE SET version = excluded.version \
             WHERE watch_signal_schema.version < excluded.version"
        )
    };
}
/// Fails, by the marker's own `CHECK (singleton = 1)`, when the stored
/// version is higher than this binary's; otherwise leaves it as it is (and
/// writes version 0 when there is no row yet, raised later in the same
/// transaction).
macro_rules! version_guard {
    () => {
        version_guard!(object_set_version!())
    };
    ($version:expr) => {
        concat!(
            "INSERT INTO watch_signal_schema(singleton, version) VALUES (1, 0) \
             ON CONFLICT(singleton) DO UPDATE SET singleton = \
             CASE WHEN watch_signal_schema.version > ",
            $version,
            " THEN 0 ELSE 1 END"
        )
    };
}

/// The statements every install transaction starts with. The version read
/// that chose the plan happened outside the transaction, so another node may
/// have installed a newer set since; the guard then fails and the whole
/// transaction rolls back, leaving the newer set and its marker alone.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const INSTALL_GUARD: [&str; 2] = [marker_table!(), version_guard!()];

/// The installed object-set version, as `count` (read only when the marker
/// table exists).
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const VERSION_SQL: &str =
    "SELECT version AS count FROM watch_signal_schema WHERE singleton = 1";

/// The installed text of every object in [`OBJECTS`] and of the version
/// marker, by name.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const SHAPE_SQL: &str = "SELECT name, sql FROM sqlite_master WHERE name IN \
     ('watched_seq', 'watched_outbox_head', 'watched_outbox_seq', 'watched_outbox_done', \
      'watch_signal_insert', 'watch_signal_update', 'watch_signal_user_delete', \
      'watched_outbox_purge', 'watch_signal_user_leave', 'watch_signal_schema')";

/// The version marker's table name in [`SHAPE_SQL`].
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const MARKER_NAME: &str = "watch_signal_schema";

/// The objects, in install order, after the columns, each with its name and
/// kind. Each statement is idempotent. The v2 bodies read the binge tables
/// and outbox columns (`binge.rs`), so both install paths install the binge
/// set first.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const OBJECTS: [(&str, &str, &str); 9] = [
    ("watched_seq", "TABLE", counter_table!()),
    ("watched_outbox_head", "INDEX", head_index!()),
    ("watched_outbox_seq", "INDEX", seq_index!()),
    ("watched_outbox_done", "INDEX", done_index!()),
    ("watch_signal_insert", "TRIGGER", insert_trigger!()),
    ("watch_signal_update", "TRIGGER", update_trigger!()),
    (
        "watch_signal_user_delete",
        "TRIGGER",
        user_delete_trigger!(),
    ),
    ("watched_outbox_purge", "TRIGGER", purge_trigger!()),
    ("watch_signal_user_leave", "TRIGGER", user_leave_trigger!()),
];

/// The watch-signal object set, installed and upgraded by the shared
/// versioned-set rules (`object_set.rs`). The counter table holds state and
/// is never replaced; a table of another shape is refused.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const SET: super::object_set::ObjectSet = super::object_set::ObjectSet {
    label: "watch signal",
    columns: &COLUMNS,
    column_present_sql: COLUMN_PRESENT_SQL,
    backfill: Some(("signal_phase", MARKER_BACKFILL)),
    objects: &OBJECTS,
    version: OBJECT_SET_VERSION,
    guard: &INSTALL_GUARD,
    marker_set: marker_set!(),
    marker_name: MARKER_NAME,
    version_sql: VERSION_SQL,
    shape_sql: SHAPE_SQL,
};

/// Run once, in the transaction that adds the marker columns: what each
/// existing row says now counts as already told.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const MARKER_BACKFILL: &str = marker_backfill!();

/// The SQLite migration step that introduced the set (v169, object-set
/// version 1). Published: its text never changes.
pub(crate) const SQLITE_MIGRATION: &str = concat!(
    "ALTER TABLE watch_state ADD COLUMN signal_phase INTEGER NOT NULL DEFAULT 0 CHECK (signal_phase IN (0, 1, 2));\n",
    "ALTER TABLE watch_state ADD COLUMN signal_watched INTEGER NOT NULL DEFAULT 0 CHECK (signal_watched IN (0, 1));\n",
    "ALTER TABLE watch_state ADD COLUMN signal_source TEXT CHECK (signal_source IS NULL OR signal_source IN ('playback', 'mark', 'absorb'));\n",
    "ALTER TABLE watched_outbox ADD COLUMN event TEXT NOT NULL DEFAULT 'watched';\n",
    "ALTER TABLE watched_outbox ADD COLUMN user_ref INTEGER;\n",
    "ALTER TABLE watched_outbox ADD COLUMN show_ref INTEGER;\n",
    "ALTER TABLE watched_outbox ADD COLUMN seq INTEGER;\n",
    "ALTER TABLE watched_outbox ADD COLUMN plan_show INTEGER NOT NULL DEFAULT 0 CHECK (plan_show IN (0, 1));\n",
    marker_backfill!(),
    ";\n",
    counter_table!(),
    ";\n",
    head_index_v1!(),
    ";\n",
    seq_index!(),
    ";\n",
    done_index!(),
    ";\n",
    insert_trigger_v1!(),
    ";\n",
    update_trigger_v1!(),
    ";\n",
    user_delete_trigger_v1!(),
    ";\n",
    purge_trigger!(),
    ";\n",
    marker_table!(),
    ";\n",
    marker_set!("1"),
    ";\n",
);

/// The SQLite migration that installs object-set version 2 over version 1.
pub(crate) const SQLITE_V2_SCHEMA: i64 = 171;

/// The v171 step: `anon_user` added, the lane index and the three changed
/// triggers replaced, the user-delete `binge_leave` trigger added, the
/// marker raised. Published: its text never changes.
pub(crate) const SQLITE_V2_MIGRATION: &str = concat!(
    "ALTER TABLE watched_outbox ADD COLUMN anon_user INTEGER;\n",
    "DROP INDEX IF EXISTS watched_outbox_head;\n",
    head_index!(),
    ";\n",
    "DROP TRIGGER IF EXISTS watch_signal_insert;\n",
    "DROP TRIGGER IF EXISTS watch_signal_update;\n",
    "DROP TRIGGER IF EXISTS watch_signal_user_delete;\n",
    insert_trigger_v2!(),
    ";\n",
    update_trigger_v2!(),
    ";\n",
    user_delete_trigger!(),
    ";\n",
    user_leave_trigger!(),
    ";\n",
    marker_set!("2"),
    ";\n",
);

/// The SQLite migration that installs object-set version 3 over version 2.
pub(crate) const SQLITE_V3_SCHEMA: i64 = 174;

/// The v174 step: the insert and update triggers replaced, so a `holder` is
/// queued only for a regular episode, and the marker raised. Only these two
/// trigger bodies change: no column, index, table or other trigger.
pub(crate) const SQLITE_V3_MIGRATION: &str = concat!(
    "DROP TRIGGER IF EXISTS watch_signal_insert;\n",
    "DROP TRIGGER IF EXISTS watch_signal_update;\n",
    insert_trigger!(),
    ";\n",
    update_trigger!(),
    ";\n",
    marker_set!("3"),
    ";\n",
);

/// The claim's head-of-line rule, for an outbox row aliased `o`: no earlier
/// row for the same `(user_ref, show_ref)` is still pending, whether it is
/// waiting out a backoff or claimed by a worker right now. Rows without a key
/// (written before signals had one) are not ordered, as before.
macro_rules! head_of_line {
    () => {
        "NOT EXISTS (SELECT 1 FROM watched_outbox e \
         WHERE COALESCE(e.user_ref, e.anon_user) = COALESCE(o.user_ref, o.anon_user) \
         AND e.show_ref = o.show_ref AND e.status = 'pending' AND e.id < o.id)"
    };
}

/// The replicated claim, on both backends. `$1` the claim deadline, `$2` now,
/// `$3` the batch size.
pub(crate) const CLAIM_SQL: &str = concat!(
    "UPDATE watched_outbox SET claim_until = $1 \
     WHERE id IN (SELECT o.id FROM watched_outbox o \
       WHERE o.status = 'pending' AND o.next_at <= $2 AND o.claim_until <= $2 AND ",
    head_of_line!(),
    " ORDER BY o.next_at, o.id LIMIT $3) \
     RETURNING id, payload, attempts, last_error, status, next_at, claim_until, user_ref, plan_show, \
     created_at, consent"
);

/// The local hint, with the claim's own head-of-line rule: a row queued
/// behind one that is backing off is not worth a Raft proposal. `$1` now.
pub(crate) const HINT_SQL: &str = concat!(
    "SELECT o.id AS id FROM watched_outbox o \
     WHERE o.status = 'pending' AND o.next_at <= $1 AND o.claim_until <= $1 AND ",
    head_of_line!(),
    " LIMIT 1"
);

/// The SQL expression an import uses for a signal column. `signal_source` is
/// never restored: it is the intent of one write, and a restored one would
/// fire the trigger for a row nobody just wrote. A source older than
/// [`SQLITE_INTRODUCED_SCHEMA`] has none of the columns, so its markers say
/// that what each row holds was already told, as the migration does.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) fn import_projection(
    table: &str,
    column: &str,
    schema_version: i64,
    qualify: bool,
) -> Option<&'static str> {
    if (table, column) == ("watch_state", "signal_source") {
        return Some("NULL");
    }
    if (table, column) == ("watched_outbox", "anon_user") && schema_version < SQLITE_V2_SCHEMA {
        return Some("NULL");
    }
    if schema_version >= SQLITE_INTRODUCED_SCHEMA {
        return None;
    }
    match (table, column) {
        ("watch_state", "signal_watched") => {
            Some(if qualify { "source.watched" } else { "watched" })
        }
        ("watch_state", "signal_phase") => Some(if qualify {
            absorbed_phase!("source.")
        } else {
            absorbed_phase!("")
        }),
        ("watched_outbox", "event") => Some("'watched'"),
        ("watched_outbox", "user_ref" | "show_ref" | "seq") => Some("NULL"),
        ("watched_outbox", "plan_show") => Some("0"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn signal_sql_has_no_leader_only_values_and_no_bound_parameters() {
        for sql in super::OBJECTS.iter().map(|(_, _, sql)| *sql).chain([
            super::SQLITE_MIGRATION,
            super::SQLITE_V2_MIGRATION,
            super::SQLITE_V3_MIGRATION,
            super::MARKER_BACKFILL,
        ]) {
            crate::store::replicated::ReplicatedSql::new(sql).expect("replayable on every voter");
            assert!(!sql.contains('$') && !sql.contains('?'), "{sql}");
        }
    }

    /// v169 installed the columns and version 1; v174 carries every object
    /// version 3 changed, v171 every other object version 2 changed or
    /// added, and v169 every other one.
    #[test]
    fn the_sqlite_migrations_carry_every_column_and_object() {
        for (_, name, column) in super::COLUMNS {
            let migration = if name == "anon_user" {
                super::SQLITE_V2_MIGRATION
            } else {
                super::SQLITE_MIGRATION
            };
            assert!(migration.contains(column), "{column}");
        }
        let changed_from = |older: &[(&str, &str, &str)], name: &str, object: &str| {
            older
                .iter()
                .find(|(old_name, _, _)| *old_name == name)
                .is_none_or(|(_, _, old)| *old != object)
        };
        for (name, _, object) in super::OBJECTS {
            let migration = if changed_from(&V2_OBJECTS, name, object) {
                super::SQLITE_V3_MIGRATION
            } else if changed_from(&V1_OBJECTS, name, object) {
                super::SQLITE_V2_MIGRATION
            } else {
                super::SQLITE_MIGRATION
            };
            assert!(migration.contains(object), "{name}");
            assert!(super::SHAPE_SQL.contains(&format!("'{name}'")), "{name}");
        }
        for (name, _, object) in V2_OBJECTS {
            let migration = if changed_from(&V1_OBJECTS, name, object) {
                super::SQLITE_V2_MIGRATION
            } else {
                super::SQLITE_MIGRATION
            };
            assert!(migration.contains(object), "v2 {name}");
        }
        assert!(super::SQLITE_V3_MIGRATION.contains(marker_set!()));
        assert!(super::SQLITE_V2_MIGRATION.contains(marker_set!("2")));
        assert!(super::SQLITE_MIGRATION.contains(marker_set!("1")));
    }

    /// Version 3 holds back only a holder Curator refuses: its bodies are
    /// version 2's with the regular-episode rule on both holder statements
    /// of each event, and nothing else differs.
    #[test]
    fn version_three_adds_only_the_regular_episode_rule_to_holders() {
        let rule = concat!(" AND ", holder_episode!(), " AND ");
        for (index, v2) in [(4, insert_trigger_v2!()), (5, update_trigger_v2!())] {
            let current = super::OBJECTS[index].2;
            assert_eq!(current.matches(rule).count(), 4, "{current}");
            assert_eq!(current.replace(rule, " AND "), v2);
        }
        assert_eq!(super::HOLDER_EPISODE_SQL, holder_episode!());
    }

    /// Version 2 as v171 published it, as an older binary plans it.
    const V2_OBJECTS: [(&str, &str, &str); 9] = [
        ("watched_seq", "TABLE", counter_table!()),
        ("watched_outbox_head", "INDEX", head_index!()),
        ("watched_outbox_seq", "INDEX", seq_index!()),
        ("watched_outbox_done", "INDEX", done_index!()),
        ("watch_signal_insert", "TRIGGER", insert_trigger_v2!()),
        ("watch_signal_update", "TRIGGER", update_trigger_v2!()),
        (
            "watch_signal_user_delete",
            "TRIGGER",
            user_delete_trigger!(),
        ),
        ("watched_outbox_purge", "TRIGGER", purge_trigger!()),
        ("watch_signal_user_leave", "TRIGGER", user_leave_trigger!()),
    ];
    const V2_GUARD: [&str; 2] = [marker_table!(), version_guard!("2")];
    const V2_SET: super::super::object_set::ObjectSet = super::super::object_set::ObjectSet {
        label: "watch signal",
        columns: &super::COLUMNS,
        column_present_sql: super::COLUMN_PRESENT_SQL,
        backfill: Some(("signal_phase", super::MARKER_BACKFILL)),
        objects: &V2_OBJECTS,
        version: 2,
        guard: &V2_GUARD,
        marker_set: marker_set!("2"),
        marker_name: super::MARKER_NAME,
        version_sql: super::VERSION_SQL,
        shape_sql: super::SHAPE_SQL,
    };

    /// A rolling upgrade from version 2: the version-3 install replaces the
    /// insert and update triggers and raises the marker, ending exactly
    /// where v174 does; a version-2 binary that restarts afterwards plans
    /// nothing, and its guard refuses a stale plan.
    #[test]
    fn the_version_three_set_replaces_version_two_and_never_the_reverse() {
        let fresh = rusqlite::Connection::open_in_memory().expect("catalogue");
        crate::store::sqlite::SqliteStore::migrate(&fresh).expect("current schema");
        let current = installed(&fresh);

        let conn = crate::store::sqlite::SqliteStore::open_migrated_through(
            (super::SQLITE_V3_SCHEMA - 1) as usize,
        )
        .expect("v173 catalogue");
        assert_eq!(version(&conn), 2);
        assert_eq!(
            V2_SET.plan(&installed(&conn), 2).expect("v2 plan"),
            Some(vec![]),
            "v171 installed the published version 2"
        );
        let plan = super::SET
            .plan(&installed(&conn), version(&conn))
            .expect("upgrade plan")
            .expect("an older set is replaced");
        assert_eq!(
            plan,
            vec![
                "DROP TRIGGER watch_signal_insert".to_owned(),
                super::OBJECTS[4].2.to_owned(),
                "DROP TRIGGER watch_signal_update".to_owned(),
                super::OBJECTS[5].2.to_owned(),
                marker_set!().to_owned(),
            ]
        );
        apply(&conn, &plan).expect("apply version 3");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);
        let canonical = |rows: Vec<(String, String)>| {
            let mut rows = rows
                .into_iter()
                .map(|(name, sql)| (name, super::super::object_set::canonical(&sql)))
                .collect::<Vec<_>>();
            rows.sort();
            rows
        };
        assert_eq!(canonical(installed(&conn)), canonical(current.clone()));

        // An older binary restarting over version 3 replaces nothing.
        assert_eq!(
            V2_SET
                .plan(&current, super::OBJECT_SET_VERSION)
                .expect("v2 over v3"),
            None
        );
        // A version-2 plan chosen before version 3 committed is refused whole.
        let stale = V2_SET
            .plan(&current, 0)
            .expect("stale plan")
            .expect("chosen before any version was installed");
        assert!(!stale.is_empty());
        let mut batch = String::from("BEGIN;\n");
        for statement in V2_GUARD
            .iter()
            .copied()
            .chain(stale.iter().map(String::as_str))
        {
            batch.push_str(statement);
            batch.push_str(";\n");
        }
        batch.push_str("COMMIT;");
        let refused = fresh
            .execute_batch(&batch)
            .expect_err("version 3 is installed");
        let _ = fresh.execute_batch("ROLLBACK;");
        assert!(refused.to_string().contains("CHECK"), "{refused}");
        assert_eq!(
            installed(&fresh),
            current,
            "the stale plan changed version 3"
        );
    }

    /// Version 1 as v169 published it, as an older binary plans it.
    const V1_OBJECTS: [(&str, &str, &str); 8] = [
        ("watched_seq", "TABLE", counter_table!()),
        ("watched_outbox_head", "INDEX", head_index_v1!()),
        ("watched_outbox_seq", "INDEX", seq_index!()),
        ("watched_outbox_done", "INDEX", done_index!()),
        ("watch_signal_insert", "TRIGGER", insert_trigger_v1!()),
        ("watch_signal_update", "TRIGGER", update_trigger_v1!()),
        (
            "watch_signal_user_delete",
            "TRIGGER",
            user_delete_trigger_v1!(),
        ),
        ("watched_outbox_purge", "TRIGGER", purge_trigger!()),
    ];
    const V1_GUARD: [&str; 2] = [marker_table!(), version_guard!("1")];
    const V1_SET: super::super::object_set::ObjectSet = super::super::object_set::ObjectSet {
        label: "watch signal",
        columns: &super::COLUMNS,
        column_present_sql: super::COLUMN_PRESENT_SQL,
        backfill: Some(("signal_phase", super::MARKER_BACKFILL)),
        objects: &V1_OBJECTS,
        version: 1,
        guard: &V1_GUARD,
        marker_set: marker_set!("1"),
        marker_name: super::MARKER_NAME,
        version_sql: super::VERSION_SQL,
        shape_sql: super::SHAPE_SQL,
    };

    /// A rolling upgrade from version 1: the current install replaces the
    /// three changed triggers, adds the leave trigger and raises the marker,
    /// ending exactly where the migrations do; a version-1 binary that
    /// restarts afterwards plans nothing, and its guard refuses a stale plan.
    #[test]
    fn the_version_two_set_replaces_version_one_and_never_the_reverse() {
        let fresh = rusqlite::Connection::open_in_memory().expect("catalogue");
        crate::store::sqlite::SqliteStore::migrate(&fresh).expect("current schema");
        let current = installed(&fresh);

        let conn = crate::store::sqlite::SqliteStore::open_migrated_through(
            (super::SQLITE_V2_SCHEMA - 1) as usize,
        )
        .expect("v170 catalogue");
        assert_eq!(version(&conn), 1);
        assert_eq!(
            V1_SET.plan(&installed(&conn), 1).expect("v1 plan"),
            Some(vec![]),
            "v169 installed the published version 1"
        );
        let plan = super::SET
            .plan(&installed(&conn), version(&conn))
            .expect("upgrade plan")
            .expect("an older set is replaced");
        assert_eq!(
            plan,
            vec![
                "DROP INDEX watched_outbox_head".to_owned(),
                super::OBJECTS[1].2.to_owned(),
                "DROP TRIGGER watch_signal_insert".to_owned(),
                super::OBJECTS[4].2.to_owned(),
                "DROP TRIGGER watch_signal_update".to_owned(),
                super::OBJECTS[5].2.to_owned(),
                "DROP TRIGGER watch_signal_user_delete".to_owned(),
                super::OBJECTS[6].2.to_owned(),
                super::OBJECTS[8].2.to_owned(),
                marker_set!().to_owned(),
            ]
        );
        // The install adds the missing column ahead of the plan.
        let mut with_column = vec![super::COLUMNS[8].2.to_owned()];
        with_column.extend(plan);
        apply(&conn, &with_column).expect("apply the current set");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);
        let canonical = |rows: Vec<(String, String)>| {
            let mut rows = rows
                .into_iter()
                .map(|(name, sql)| (name, super::super::object_set::canonical(&sql)))
                .collect::<Vec<_>>();
            rows.sort();
            rows
        };
        assert_eq!(canonical(installed(&conn)), canonical(current.clone()));

        // An older binary restarting over the current set replaces nothing.
        assert_eq!(
            V1_SET
                .plan(&current, super::OBJECT_SET_VERSION)
                .expect("v1 over current"),
            None
        );
        // A version-1 plan chosen before version 2 committed is refused whole.
        let stale = V1_SET
            .plan(&current, 0)
            .expect("stale plan")
            .expect("chosen before any version was installed");
        assert!(!stale.is_empty());
        let mut batch = String::from("BEGIN;\n");
        for statement in V1_GUARD
            .iter()
            .copied()
            .chain(stale.iter().map(String::as_str))
        {
            batch.push_str(statement);
            batch.push_str(";\n");
        }
        batch.push_str("COMMIT;");
        let refused = fresh
            .execute_batch(&batch)
            .expect_err("the current set is installed");
        let _ = fresh.execute_batch("ROLLBACK;");
        assert!(refused.to_string().contains("CHECK"), "{refused}");
        assert_eq!(
            installed(&fresh),
            current,
            "the stale plan changed the current set"
        );
    }

    fn installed(conn: &rusqlite::Connection) -> Vec<(String, String)> {
        conn.prepare(super::SHAPE_SQL)
            .expect("shape read")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("shape rows")
            .collect::<Result<_, _>>()
            .expect("shape")
    }

    /// One install transaction: the guard, then the plan.
    fn apply(conn: &rusqlite::Connection, plan: &[String]) -> rusqlite::Result<()> {
        let mut batch = String::from("BEGIN;\n");
        for statement in super::INSTALL_GUARD
            .iter()
            .copied()
            .chain(plan.iter().map(String::as_str))
        {
            batch.push_str(statement);
            batch.push_str(";\n");
        }
        batch.push_str("COMMIT;");
        conn.execute_batch(&batch).inspect_err(|_| {
            let _ = conn.execute_batch("ROLLBACK;");
        })
    }

    fn update_body(conn: &rusqlite::Connection) -> String {
        conn.query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'watch_signal_update'",
            [],
            |row| row.get(0),
        )
        .expect("update trigger")
    }

    /// Two nodes read version 0 at startup; the newer one commits first. The
    /// older one's plan, chosen at version 0, is refused whole: the newer
    /// bodies and marker stay.
    #[test]
    fn a_plan_chosen_before_a_newer_install_is_refused_whole() {
        let conn = rusqlite::Connection::open_in_memory().expect("catalogue");
        crate::store::sqlite::SqliteStore::migrate(&conn).expect("current schema");
        conn.execute_batch("UPDATE watch_signal_schema SET version = 0;")
            .expect("older set");
        let stale = super::SET
            .plan(&installed(&conn), version(&conn))
            .expect("plan")
            .expect("older sets are replaced");

        conn.execute_batch(&format!(
            "DROP TRIGGER watch_signal_update;
             CREATE TRIGGER watch_signal_update AFTER UPDATE OF signal_source ON watch_state
             WHEN NEW.signal_source IS NOT NULL BEGIN SELECT 2; END;
             DROP INDEX watched_outbox_done;
             UPDATE watch_signal_schema SET version = {};",
            super::OBJECT_SET_VERSION + 1
        ))
        .expect("the newer node commits first");
        let newer = update_body(&conn);

        let refused = apply(&conn, &stale).expect_err("a newer set was installed");
        assert!(refused.to_string().contains("CHECK"), "{refused}");
        assert_eq!(update_body(&conn), newer, "the newer body was replaced");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION + 1);
        assert!(
            !installed(&conn)
                .iter()
                .any(|(name, _)| name == "watched_outbox_done"),
            "part of the refused plan was applied"
        );

        // The marker never goes down, even without the guard.
        conn.execute_batch(marker_set!()).expect("upsert");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION + 1);
    }

    fn version(conn: &rusqlite::Connection) -> i64 {
        conn.query_row(super::VERSION_SQL, [], |row| row.get(0))
            .expect("object-set version")
    }

    /// The current migration's own text is recognised as current. A newer
    /// installed set is left alone by this (older) binary, whatever its
    /// bodies say. An older set has a stale body replaced and a missing
    /// object created, and its marker raised.
    #[test]
    fn only_an_older_object_set_is_replaced() {
        let conn = rusqlite::Connection::open_in_memory().expect("catalogue");
        crate::store::sqlite::SqliteStore::migrate(&conn).expect("current schema");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);
        assert_eq!(
            super::SET
                .plan(&installed(&conn), version(&conn))
                .expect("plan"),
            Some(vec![]),
            "the migrated objects are the current ones"
        );

        let other_body = "DROP TRIGGER watch_signal_update;
             CREATE TRIGGER watch_signal_update AFTER UPDATE OF signal_source ON watch_state
             WHEN NEW.signal_source IS NOT NULL BEGIN SELECT 1; END;";
        // A newer release's set: an older binary restarting changes nothing.
        conn.execute_batch(other_body).expect("newer body");
        conn.execute_batch(&format!(
            "UPDATE watch_signal_schema SET version = {}",
            super::OBJECT_SET_VERSION + 1
        ))
        .expect("newer set");
        assert_eq!(
            super::SET
                .plan(&installed(&conn), version(&conn))
                .expect("newer plan"),
            None,
            "an older binary reinstalled its bodies over a newer set"
        );

        // An older release's set: this binary replaces it.
        conn.execute_batch(
            "DROP INDEX watched_outbox_done; UPDATE watch_signal_schema SET version = 0;",
        )
        .expect("older set");
        let plan = super::SET
            .plan(&installed(&conn), version(&conn))
            .expect("upgrade plan")
            .expect("older sets are replaced");
        assert_eq!(
            plan,
            vec![
                super::OBJECTS[3].2.to_owned(),
                "DROP TRIGGER watch_signal_update".to_owned(),
                super::OBJECTS[5].2.to_owned(),
                marker_set!().to_owned(),
            ]
        );
        apply(&conn, &plan).expect("apply upgrade");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);
        assert_eq!(
            super::SET
                .plan(&installed(&conn), version(&conn))
                .expect("settled"),
            Some(vec![])
        );
        let body: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'watch_signal_update'",
                [],
                |row| row.get(0),
            )
            .expect("replaced trigger");
        assert!(body.contains("watched_outbox"), "{body}");

        // A tree with no marker at all (a fresh replicated install) gets the
        // whole set and the marker.
        conn.execute_batch("DROP TABLE watch_signal_schema;")
            .expect("no marker");
        let fresh = super::SET
            .plan(&installed(&conn), 0)
            .expect("fresh plan")
            .expect("unversioned sets are replaced");
        assert_eq!(fresh, vec![marker_set!().to_owned()]);
        apply(&conn, &fresh).expect("guard creates the marker");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);

        conn.execute_batch("DROP TABLE watched_seq; CREATE TABLE watched_seq (x INTEGER);")
            .expect("foreign counter");
        assert!(super::SET.plan(&installed(&conn), 0).is_err());
    }

    #[test]
    fn the_object_set_version_literal_matches_the_constant() {
        assert_eq!(
            object_set_version!().parse::<i64>().expect("literal"),
            super::OBJECT_SET_VERSION
        );
    }
}

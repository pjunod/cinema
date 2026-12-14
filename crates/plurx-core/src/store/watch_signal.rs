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
//!   mark, `absorb` for a remote import (Trakt, sharing) that must update the
//!   markers below without telling Curator anything. The trigger clears the
//!   column again, so a row at rest always holds `NULL`, and a writer that does
//!   not name a source (a repair copy, an import of rows, a restore) never
//!   fires it.
//! - Two markers record what Curator has been told about the row.
//!   `signal_watched` is the last watched value signalled. `signal_phase` is
//!   the watch-through: `0` idle, `1` started (a `started` was decided), `2`
//!   finished and waiting for the position to fall back under the start
//!   threshold before a rewatch can start again. The trigger reconciles the
//!   row against them, so running it twice on the same row decides nothing
//!   new.
//! - The markers advance whether or not `Send watch state to Curator` is on;
//!   only the outbox row is conditional on it. Turning the setting on later
//!   does not replay history.
//!
//! **`started`** is decided when a playback write first puts the position at
//! or past 2 minutes or 5% of the runtime, whichever is earlier, in an idle
//! watch-through. **`watched`** carries `source`: `playback` when a playback
//! write reaches 95% in an open watch-through (or an item never signalled
//! watched), `mark` for a manual mark. **`unwatched`** is a manual unmark of
//! an item that was signalled watched or started.
//!
//! **`seq`.** Each outbox row takes the next value of a durable counter,
//! `watched_seq`, kept per `(user_id, show)` in the same statement. The next
//! value is drawn above every counter the user already has, so it increases
//! per user as well as per show: a show whose item id changes (a library
//! merge) can never restart below what Curator has applied for it.
//!
//! The JSON body is built here, in SQL, with the user's wire id when one has
//! been allocated; the drain adds it at delivery for a user that has none yet
//! (an allocation is a random id, which replicated SQL cannot make).

/// The SQLite migration that introduces the signal schema.
pub(crate) const SQLITE_INTRODUCED_SCHEMA: i64 = 161;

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
            "(NEW.signal_source IN ('playback','mark') AND ",
            $p,
            "watched=0 AND (",
            $p,
            "signal_watched=1 OR (NEW.signal_source='mark' AND ",
            $p,
            "signal_phase=1)))"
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
            "CASE WHEN ",
            $p,
            "watched=1 OR ",
            reached_end!($p),
            " THEN 2 WHEN ",
            $p,
            "position_ms>=",
            start_threshold!($p),
            " THEN 1 ELSE 0 END"
        )
    };
}

/// One event: the outbox row (only with consent and an id Curator can match),
/// then the counter catch-up, then the marker step. `$event` is the wire name,
/// `$source` an SQL expression for `source` (or `NULL`), `$due` the condition
/// with the `w.` prefix and `$due_bare` the same without it.
macro_rules! emit {
    ($event:literal, $source:literal, $due:expr, $due_bare:expr, $marker:literal) => {
        concat!(
            "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,updated_at,claim_until,event,user_ref,show_ref,seq,plan_show) ",
            "SELECT json_patch('{}',json_object('event','", $event, "','kind',i.kind,'tmdb',s.tmdb_id,'imdb',s.imdb_id,",
            "'season',CASE WHEN i.kind='episode' THEN i.season_number END,'episode',CASE WHEN i.kind='episode' THEN i.episode_number END,",
            "'watched_at',CASE WHEN '", $event, "'='watched' THEN w.updated_at END,'at',w.updated_at,",
            "'seq',(SELECT COALESCE(MAX(q.seq),0)+1 FROM watched_seq q WHERE q.user_id=w.user_id),",
            "'source',", $source, ",'user',u.username,'user_id',j.wire_id,",
            "'issuer',(SELECT value FROM settings WHERE key='instance.id'))),",
            "0,'','pending',w.updated_at,w.updated_at,w.updated_at,0,'", $event, "',w.user_id,s.id,",
            "(SELECT COALESCE(MAX(q.seq),0)+1 FROM watched_seq q WHERE q.user_id=w.user_id),0 ",
            "FROM watch_state w JOIN items i ON i.id=w.item_id AND i.kind IN ('movie','episode') ",
            "JOIN items s ON s.id=CASE WHEN i.kind='movie' THEN i.id ELSE COALESCE(",
            "(SELECT a.id FROM items a WHERE a.id=i.parent_id AND a.kind='show'),",
            "(SELECT b.id FROM items a JOIN items b ON b.id=a.parent_id WHERE a.id=i.parent_id AND b.kind='show'),",
            "(SELECT c.id FROM items a JOIN items b ON b.id=a.parent_id JOIN items c ON c.id=b.parent_id WHERE a.id=i.parent_id AND c.kind='show')) END ",
            "JOIN users u ON u.id=w.user_id ",
            "LEFT JOIN jellyfin_entity_ids j ON j.entity_kind='user' AND j.native_id=w.user_id AND j.retired=0 ",
            "WHERE w.user_id=NEW.user_id AND w.item_id=NEW.item_id AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL) ",
            "AND EXISTS(SELECT 1 FROM settings WHERE key='monarr.watched_sync' AND value='1') AND ", $due, ";\n",
            "INSERT INTO watched_seq(user_id,show_id,seq) SELECT o.user_ref,o.show_ref,MAX(o.seq) FROM watched_outbox o ",
            "WHERE o.user_ref=NEW.user_id AND o.seq>(SELECT COALESCE(MAX(q.seq),0) FROM watched_seq q WHERE q.user_id=NEW.user_id) ",
            "GROUP BY o.user_ref,o.show_ref ON CONFLICT(user_id,show_id) DO UPDATE SET seq=excluded.seq;\n",
            "UPDATE watch_state SET ", $marker, " WHERE user_id=NEW.user_id AND item_id=NEW.item_id AND ", $due_bare, ";\n"
        )
    };
}

/// The trigger body shared by the insert and update triggers.
macro_rules! signal_body {
    () => {
        concat!(
            emit!(
                "unwatched",
                "NULL",
                unwatched_due!("w."),
                unwatched_due!(""),
                "signal_watched=0,signal_phase=0"
            ),
            "UPDATE watch_state SET signal_phase=0 WHERE user_id=NEW.user_id AND item_id=NEW.item_id ",
            "AND NEW.signal_source='playback' AND signal_phase=2 AND position_ms<",
            start_threshold!(""),
            ";\n",
            emit!(
                "started",
                "NULL",
                started_due!("w."),
                started_due!(""),
                "signal_phase=1"
            ),
            emit!(
                "watched",
                "NEW.signal_source",
                watched_due!("w."),
                watched_due!(""),
                "signal_phase=2,signal_watched=1"
            ),
            "UPDATE watch_state SET ",
            "signal_watched=CASE WHEN NEW.signal_source='absorb' THEN watched ELSE signal_watched END,",
            "signal_phase=CASE WHEN NEW.signal_source='absorb' THEN ",
            absorbed_phase!(""),
            " ELSE signal_phase END,signal_source=NULL ",
            "WHERE user_id=NEW.user_id AND item_id=NEW.item_id;\n"
        )
    };
}

macro_rules! insert_trigger {
    () => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_insert AFTER INSERT ON watch_state ",
            "WHEN NEW.signal_source IS NOT NULL BEGIN\n",
            signal_body!(),
            "END"
        )
    };
}
macro_rules! update_trigger {
    () => {
        concat!(
            "CREATE TRIGGER IF NOT EXISTS watch_signal_update AFTER UPDATE OF signal_source ON watch_state ",
            "WHEN NEW.signal_source IS NOT NULL BEGIN\n",
            signal_body!(),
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
macro_rules! outbox_indexes {
    () => {
        concat!(
            "CREATE INDEX IF NOT EXISTS watched_outbox_head ON watched_outbox(user_ref, show_ref, id) ",
            "WHERE status = 'pending';\n",
            "CREATE INDEX IF NOT EXISTS watched_outbox_seq ON watched_outbox(user_ref, seq)"
        )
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
pub(crate) const COLUMNS: [(&str, &str, &str); 8] = [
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
];

/// Which of [`COLUMNS`] exist, by `table.column`.
pub(crate) const COLUMN_PRESENT_SQL: &str = "SELECT 'watch_state.' || name AS name \
     FROM pragma_table_info('watch_state') WHERE name LIKE 'signal_%' \
     UNION ALL SELECT 'watched_outbox.' || name AS name FROM pragma_table_info('watched_outbox') \
     WHERE name IN ('event', 'user_ref', 'show_ref', 'seq', 'plan_show')";

/// Which of [`OBJECTS`] exist, by name.
pub(crate) const OBJECT_PRESENT_SQL: &str = "SELECT name FROM sqlite_master WHERE name IN \
     ('watched_seq', 'watched_outbox_head', 'watched_outbox_seq', 'watch_signal_insert', \
      'watch_signal_update')";

/// The objects, in install order, after the columns. Each is idempotent.
pub(crate) const OBJECTS: [&str; 5] = [
    counter_table!(),
    "CREATE INDEX IF NOT EXISTS watched_outbox_head ON watched_outbox(user_ref, show_ref, id) \
     WHERE status = 'pending'",
    "CREATE INDEX IF NOT EXISTS watched_outbox_seq ON watched_outbox(user_ref, seq)",
    insert_trigger!(),
    update_trigger!(),
];

/// Run once, in the transaction that adds the marker columns: what each
/// existing row says now counts as already told.
pub(crate) const MARKER_BACKFILL: &str = marker_backfill!();

/// The SQLite migration step.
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
    outbox_indexes!(),
    ";\n",
    insert_trigger!(),
    ";\n",
    update_trigger!(),
    ";\n",
);

/// The claim's head-of-line rule, for an outbox row aliased `o`: no earlier
/// row for the same `(user_ref, show_ref)` is still pending, whether it is
/// waiting out a backoff or claimed by a worker right now. Rows without a key
/// (written before signals had one) are not ordered, as before.
macro_rules! head_of_line {
    () => {
        "NOT EXISTS (SELECT 1 FROM watched_outbox e \
         WHERE e.user_ref = o.user_ref AND e.show_ref = o.show_ref \
         AND e.status = 'pending' AND e.id < o.id)"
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
     RETURNING id, payload, attempts, last_error, status, next_at, claim_until, user_ref, plan_show"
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
pub(crate) fn import_projection(
    table: &str,
    column: &str,
    schema_version: i64,
    qualify: bool,
) -> Option<&'static str> {
    if (table, column) == ("watch_state", "signal_source") {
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
        for sql in super::OBJECTS
            .iter()
            .copied()
            .chain([super::SQLITE_MIGRATION, super::MARKER_BACKFILL])
        {
            crate::store::replicated::ReplicatedSql::new(sql).expect("replayable on every voter");
            assert!(!sql.contains('$') && !sql.contains('?'), "{sql}");
        }
    }

    #[test]
    fn the_sqlite_migration_carries_every_column_and_object() {
        for (_, _, column) in super::COLUMNS {
            assert!(super::SQLITE_MIGRATION.contains(column), "{column}");
        }
        for object in super::OBJECTS {
            assert!(super::SQLITE_MIGRATION.contains(object), "{object}");
        }
    }
}

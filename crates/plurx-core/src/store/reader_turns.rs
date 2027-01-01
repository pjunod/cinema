//! Reader turns: background work of different kinds shares the readers of a
//! full storage root or domain (`docs/server/READER-TURNS-BUILD.md`).
//!
//! A worker that could run, but for taken readers, records a *want* for its
//! group on the blocking key. While another group wants a key, a group is
//! charged for the time it holds a reader there, and a background claim by
//! the group charged more is refused. Work a viewer waits on ignores turns,
//! and a library scan keeps its own (`dispatch_turn_*`).
//!
//! One SQLite migration step and an idempotent, shape-verified install on
//! Hiqlite create the same objects. Older binaries compare every
//! `source_lease*` and `dispatch_turn_*` object with their own text, so these
//! have a prefix of their own.

use std::sync::LazyLock;

use super::background_jobs::{decode, encode, identifier, QueueSql};
use super::fragment_index_cluster::AnalysisClaimMode;
use crate::error::StoreError;

/// A want counts this long after it was last recorded.
pub const WANT_MS: i64 = 60_000;
/// A want younger than this is not written again.
pub const WANT_REFRESH_MS: i64 = 20_000;
/// A group is charged at most this much above the least-served group that
/// wants the key.
pub const MAX_LEAD_MS: i64 = 1_800_000;
/// What starting to read costs, whatever the work's length.
pub const START_MS: i64 = 10_000;
/// A full F+ fit held this long gives the reader up when it is another
/// group's turn.
pub const SLICE_MS: i64 = 1_200_000;

/// The scheduling group of a job kind: the Activity page's group, for the
/// three groups whose workers record wants. `NULL` for the others, which are
/// neither charged nor refused: a library scan has turns of its own, output
/// preparation learns of work only once a reader is free (its soundtrack
/// checks ask, see [`reader_want_group!`]), and a probe of a new file is
/// seconds long and may already interrupt Dolby Vision work.
macro_rules! reader_turn_group {
    ($kind:literal) => {
        concat!(
            "(CASE WHEN ",
            $kind,
            "='media_probe' THEN NULL ELSE NULLIF(NULLIF(NULLIF(",
            $crate::store::background_jobs_observation::job_group_sql!($kind),
            ",'library'),'prep'),'housekeeping') END)"
        )
    };
}
pub(crate) use reader_turn_group;

/// The group a job kind records its wants for: [`reader_turn_group!`], and
/// [`SOUNDTRACK_GROUP`] for the whole-file soundtrack checks a viewer's start
/// queued. That group is not in the installed triggers, so the checks are
/// never charged and their claims never refused. The copy index a viewer's
/// start asked for joins it ([`want_for_coordination`]), and its reads are
/// charged to it ([`play_charge`]).
macro_rules! reader_want_group {
    ($kind:literal) => {
        concat!(
            "(CASE WHEN ",
            $kind,
            " IN ('split_true_hd_prepare','audio_packet_prepare') THEN 'soundtracks' ELSE ",
            $crate::store::reader_turns::reader_turn_group!($kind),
            " END)"
        )
    };
}
pub(crate) use reader_want_group;

/// The group of the whole-file reads a viewer's start asked for
/// (soundtrack checks and copy indexes), as an SQL literal. The name is in
/// stored rows and older binaries, so it stays.
pub(crate) const SOUNDTRACK_GROUP: &str = "'soundtracks'";

/// It is another group's turn on `$key`: that group wants it and was charged
/// less than `$group`. The generic `source_io` key overlaps every root and
/// takes no part. `$now` and `$group` are SQL expressions.
macro_rules! claim_reader_turn {
    ($key:literal, $group:expr, $now:literal) => {
        concat!(
            "(",
            $key,
            " LIKE 'source_io:%' AND EXISTS(SELECT 1 FROM reader_turn_wants turn WHERE turn.resource_key=",
            $key,
            " AND turn.wanted_at_ms>",
            $now,
            "-60000 AND turn.grp!=",
            $group,
            " AND COALESCE((SELECT served_ms FROM reader_turn_service WHERE resource_key=turn.resource_key AND grp=turn.grp),0)",
            "<COALESCE((SELECT served_ms FROM reader_turn_service WHERE resource_key=turn.resource_key AND grp=",
            $group,
            "),0)))"
        )
    };
}
pub(crate) use claim_reader_turn;

/// [`claim_reader_turn!`] for statements assembled at run time.
pub(crate) fn other_groups_turn(key: &str, group: &str, now: &str) -> String {
    format!(
        claim_reader_turn!("{key}", "{group}", "{now}"),
        key = key,
        group = group,
        now = now
    )
}

/// Output preparation has no turns of its own and learns of work only when a
/// reader is free, so one preparation after another could keep a disk from a
/// read a viewer's start asked for. It leaves `$key` alone while it is the
/// turn of such a read, and not while that read waits for groups that were
/// served less: a row of plays would then never let a preparation start.
/// `$kind` and `$now` are SQL expressions.
macro_rules! output_waits_for_start {
    ($kind:literal, $key:literal, $now:literal) => {
        concat!(
            "(",
            $kind,
            " IN ('transcode_prepare','encoded_output_prepare','copy_output_prepare','artifact_hydrate','artifact_verify') AND ",
            $key,
            " LIKE 'source_io:%' AND EXISTS(SELECT 1 FROM reader_turn_wants start_read WHERE start_read.resource_key=",
            $key,
            " AND start_read.grp='soundtracks' AND start_read.wanted_at_ms>",
            $now,
            "-60000) AND NOT ",
            $crate::store::reader_turns::claim_reader_turn!($key, "'soundtracks'", $now),
            ")"
        )
    };
}
pub(crate) use output_waits_for_start;

/// It is the turn of a read a viewer's start asked for on `key`: one wants
/// the reader, and no other waiting group was served less.
pub(crate) fn start_reads_turn(key: &str, now: &str) -> String {
    format!(
        "(EXISTS(SELECT 1 FROM reader_turn_wants start_read WHERE start_read.resource_key={key}
            AND start_read.grp={SOUNDTRACK_GROUP} AND start_read.wanted_at_ms>{now}-{WANT_MS})
          AND NOT {})",
        other_groups_turn(key, SOUNDTRACK_GROUP, now)
    )
}

/// The group of analysis requests, as an SQL literal.
pub(crate) const ANALYSIS_GROUP: &str = "'analysis'";

/// One charge of `$ms` to the owner of lease `NEW`. It uses only the lease's
/// own times, so every replica computes the same rows. The tail of an
/// abandoned lease is never renewed and never charged. With nobody else
/// waiting, a key keeps no record. The last statement keeps every group, not
/// only the holder, within the lead of the least-served other group that
/// waits, so a group that starts waiting late is not owed the whole past.
macro_rules! reader_turn_charge {
    ($ms:literal) => {
        concat!(
            r#"
  DELETE FROM reader_turn_wants WHERE wanted_at_ms<=NEW.renewed_at_ms-60000;
  DELETE FROM reader_turn_service WHERE NOT EXISTS(
    SELECT 1 FROM reader_turn_wants want WHERE want.resource_key=reader_turn_service.resource_key);
  INSERT INTO reader_turn_service(resource_key,grp,served_ms)
  SELECT held.resource_key,held.grp,held.ms FROM (
    SELECT lease_key.value AS resource_key,
      CASE NEW.owner_kind WHEN 'analysis' THEN 'analysis' ELSE "#,
            reader_turn_group!("json_extract(NEW.owner_json,'$.job_kind')"),
            r#" END AS grp,
      "#,
            $ms,
            r#" AS ms
    FROM json_each(NEW.resource_keys_json) lease_key) held
  WHERE held.grp IS NOT NULL AND held.resource_key LIKE 'source_io:%'
    AND EXISTS(SELECT 1 FROM reader_turn_wants want
      WHERE want.resource_key=held.resource_key AND want.grp!=held.grp)
  ON CONFLICT(resource_key,grp) DO UPDATE SET served_ms=reader_turn_service.served_ms+excluded.served_ms;
  UPDATE reader_turn_service SET served_ms=MIN(served_ms,COALESCE(
    1800000+(SELECT MIN(COALESCE(other.served_ms,0)) FROM reader_turn_wants want
      LEFT JOIN reader_turn_service other ON other.resource_key=want.resource_key AND other.grp=want.grp
      WHERE want.resource_key=reader_turn_service.resource_key AND want.grp!=reader_turn_service.grp),served_ms))
  WHERE resource_key IN (SELECT value FROM json_each(NEW.resource_keys_json));
END;
"#
        )
    };
}

/// A start costs [`START_MS`] and a renewal the time since the last one, so
/// work that ends before its first renewal is not free.
pub(crate) const SCHEMA: &str = concat!(
    r#"
CREATE TABLE reader_turn_wants (
  resource_key TEXT NOT NULL,
  grp TEXT NOT NULL,
  wanted_at_ms INTEGER NOT NULL,
  PRIMARY KEY(resource_key,grp)
) STRICT;
-- next statement
CREATE TABLE reader_turn_service (
  resource_key TEXT NOT NULL,
  grp TEXT NOT NULL,
  served_ms INTEGER NOT NULL CHECK(served_ms>=0),
  PRIMARY KEY(resource_key,grp)
) STRICT;
-- next statement
CREATE TRIGGER reader_turn_start AFTER INSERT ON source_leases
WHEN NEW.phase='active' AND NEW.owner_kind IN ('job','analysis')
  AND EXISTS(SELECT 1 FROM reader_turn_wants)
BEGIN"#,
    reader_turn_charge!("10000"),
    r#"-- next statement
CREATE TRIGGER reader_turn_charge AFTER UPDATE OF renewed_at_ms ON source_leases
WHEN OLD.phase='active' AND NEW.phase='active' AND NEW.owner_kind IN ('job','analysis')
  AND NEW.renewed_at_ms>OLD.renewed_at_ms
  AND EXISTS(SELECT 1 FROM reader_turn_wants)
BEGIN"#,
    reader_turn_charge!("MIN(NEW.renewed_at_ms-OLD.renewed_at_ms,300000)"),
);

/// The SQLite schema version whose migration creates the objects.
pub const SQLITE_INTRODUCED_SCHEMA: i64 = 179;

pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'reader_turn_*' AND sql IS NOT NULL ORDER BY name";

/// The table the trigger fires on.
const DEPENDENCIES: &str = "CREATE TABLE source_leases(owner_kind TEXT,owner_json TEXT,resource_keys_json TEXT,phase TEXT,renewed_at_ms INTEGER);";

const _: () = assert!(WANT_MS == 60_000 && MAX_LEAD_MS == 1_800_000 && START_MS == 10_000);

#[cfg(any(feature = "hiqlite-store", test))]
pub(crate) fn statements() -> Vec<String> {
    super::source_leases::statements(SCHEMA)
}

fn rows(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(SHAPE_SQL)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

fn canonical(rows: &[(String, String)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(name, sql)| {
            (
                name.clone(),
                sql.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect()
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("reader turn schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("reader turn schema dependencies");
    conn.execute_batch(SCHEMA).expect("reader turn schema");
    canonical(&rows(&conn).expect("reader turn schema shape"))
});

/// Whether `shape` (rows of [`SHAPE_SQL`]) is the whole schema; an
/// incomplete or different one refuses.
pub(crate) fn has_schema(shape: &[(String, String)]) -> Result<bool, StoreError> {
    if shape.is_empty() {
        Ok(false)
    } else if canonical(shape) == *SHAPE {
        Ok(true)
    } else {
        Err(StoreError::Migration(
            "reader turn schema partial or incompatible".into(),
        ))
    }
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !has_schema(&rows(conn)?)? {
        return Err(StoreError::Migration("reader turn schema missing".into()));
    }
    Ok(())
}

/// `key` has no reader for background work of `group` now: every reader is
/// taken, or it is another group's turn. `node` and `now` are SQL.
pub(crate) fn blocked_key(key: &str, group: &str, node: &str, now: &str) -> String {
    format!(
        "({key} LIKE 'source_io:%' AND ({} OR {} OR {}))",
        super::source_leases::source_holders_except(key, node, now, ""),
        super::source_leases::maintenance_reader_except(key, node, now, ""),
        other_groups_turn(key, group, now),
    )
}

/// `key` has no reader for a paused job of `group` now: every reader is taken,
/// or it is another group's turn ([`paused_job_turn`]).
pub(crate) fn paused_job_blocked_key(key: &str, group: &str, node: &str, now: &str) -> String {
    format!(
        "({key} LIKE 'source_io:%' AND ({} OR {} OR {}))",
        super::source_leases::source_holders_except(key, node, now, ""),
        super::source_leases::maintenance_reader_except(key, node, now, ""),
        paused_job_turn(key, group, now),
    )
}

/// [`other_groups_turn`] for a paused job. It waits for a play's copy index,
/// which needs only the reader, but not for a soundtrack check. A check asks
/// even while another job holds the slot it needs. When that is the paused
/// job, each would wait for the other until the want lapsed, again at every
/// pause. The two share one group, so the index is known by its request.
pub(crate) fn paused_job_turn(key: &str, group: &str, now: &str) -> String {
    format!(
        "({key} LIKE 'source_io:%' AND EXISTS(SELECT 1 FROM reader_turn_wants turn WHERE turn.resource_key={key}
          AND turn.wanted_at_ms>{now}-{WANT_MS} AND turn.grp<>{group}
          AND COALESCE((SELECT served_ms FROM reader_turn_service WHERE resource_key=turn.resource_key AND grp=turn.grp),0)
            <COALESCE((SELECT served_ms FROM reader_turn_service WHERE resource_key=turn.resource_key AND grp={group}),0)
          AND (turn.grp<>{SOUNDTRACK_GROUP} OR {})))",
        plays_index_waits("turn.resource_key", now)
    )
}

/// The worker of a play's copy index was at work on `key` within the life of
/// a want. Between two attempts its request is queued again, and one whose
/// node went away must not hold a paused job back for good. A paused job asks
/// this about four times a second, so the join order keeps it to the requests
/// of those two states.
fn plays_index_waits(key: &str, now: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM analysis_requests play CROSS JOIN analysis_required_resources needed ON needed.request_id=play.request_id
          WHERE needed.resource_key={key} AND play.pipeline_version LIKE 'coordination-contract:%' AND play.cancel_requested=0
            AND play.fence>0 AND ((play.state='running' AND play.lease_expires_ms>{now})
              OR (play.state='queued' AND play.updated_at_ms>{now}-{WANT_MS})))"
    )
}

/// The want of `group` on `key` is missing or old enough to write again.
pub(crate) fn want_is_stale(key: &str, group: &str, now: &str) -> String {
    format!(
        "NOT EXISTS(SELECT 1 FROM reader_turn_wants fresh WHERE fresh.resource_key={key}
          AND fresh.grp={group} AND fresh.wanted_at_ms>{now}-{WANT_REFRESH_MS})"
    )
}

/// The keys on which `group` has to wait now and has no fresh want, as the
/// table `wanted(resource_key)`. Only a key someone holds or was charged for
/// can be one, so an idle fleet reads a handful of leases and stops here.
pub(crate) fn wanted_keys_cte(group: &str, node: &str, now: &str) -> String {
    format!(
        "contended AS (SELECT held_key.value AS resource_key FROM source_leases held,json_each(held.resource_keys_json) held_key
            UNION SELECT resource_key FROM source_lease_effective_resources
            UNION SELECT resource_key FROM reader_turn_service),
          wanted AS MATERIALIZED (SELECT resource_key FROM contended WHERE {} AND {})",
        blocked_key("contended.resource_key", group, node, now),
        want_is_stale("contended.resource_key", group, now),
    )
}

/// A read a viewer's start asked for (a soundtrack check or a copy index)
/// holds `key` now. Another does not ask for the reader meanwhile, so nothing
/// is kept for it when the first one ends. It may still take a free reader
/// first, as output preparation always could.
pub(crate) fn start_read_holds(key: &str, now: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM source_leases held,json_each(held.resource_keys_json) held_key
          WHERE held_key.value={key} AND held.expires_at_ms>{now}
            AND ((held.owner_kind='job' AND {}={SOUNDTRACK_GROUP})
              OR (held.owner_kind='analysis' AND EXISTS(SELECT 1 FROM analysis_requests reading
                WHERE reading.request_id=held.work_id AND reading.pipeline_version LIKE 'coordination-contract:%'))))",
        reader_want_group!("json_extract(held.owner_json,'$.job_kind')"),
    )
}

/// `group` is uncharged and starts to wait on `key` now, as a JSON boolean.
pub(crate) fn starts_uncharged_wait(key: &str, group: &str, now: &str) -> String {
    format!(
        "json(CASE WHEN {group}={SOUNDTRACK_GROUP} AND NOT EXISTS(SELECT 1 FROM reader_turn_wants live
          WHERE live.resource_key={key} AND live.grp={group} AND live.wanted_at_ms>{now}-{WANT_MS})
         THEN 'true' ELSE 'false' END)"
    )
}

/// Put each uncharged group that starts to wait level with the least-served
/// group already waiting, or with the most-served one when none is (as a rule
/// the holder). The next charge then makes it the newcomer's turn. Left at zero, the newcomer would
/// pull every other group down to the same [`MAX_LEAD_MS`] and so erase
/// their turns among themselves.
fn join_level_sql() -> String {
    format!(
        "INSERT INTO reader_turn_service(resource_key,grp,served_ms)
         SELECT json_extract(join_.value,'$.key'),json_extract(join_.value,'$.grp'),{}
         FROM json_each($1,'$.joins') join_ WHERE 1
         ON CONFLICT(resource_key,grp) DO UPDATE SET served_ms=MAX(reader_turn_service.served_ms,excluded.served_ms)",
        join_level(
            "json_extract(join_.value,'$.key')",
            "json_extract(join_.value,'$.grp')",
            "json_extract($1,'$.now_ms')"
        )
    )
}

/// The charge at which `group` joins the groups that wait on `key`.
fn join_level(key: &str, group: &str, now: &str) -> String {
    format!(
        "COALESCE(
           (SELECT MIN(COALESCE(other.served_ms,0)) FROM reader_turn_wants want
              LEFT JOIN reader_turn_service other ON other.resource_key=want.resource_key AND other.grp=want.grp
              WHERE want.resource_key={key} AND want.grp!={group} AND want.wanted_at_ms>{now}-{WANT_MS}),
           (SELECT MAX(served_ms) FROM reader_turn_service other
              WHERE other.resource_key={key} AND other.grp!={group} AND other.grp NOT IN ({PLAY_MS},{PLAY_ANALYSIS})),
           0)"
    )
}

/// Rows that live only inside [`play_charge`]'s transaction: the time to
/// charge a play's index on a key, and what `analysis` had been charged there.
const PLAY_MS: &str = "'play#ms'";
const PLAY_ANALYSIS: &str = "'play#analysis'";

/// The statements before and after a write that starts or renews the lease of
/// a play's index. The triggers charge that lease to `analysis`, whose
/// ordinary builds would pay for it, and their text is fixed. These put
/// `analysis` back and charge the group the play waits in. They must share
/// one transaction with the write.
///
/// `keys` is a query of `(resource_key, ms)`, the keys the write charges and
/// the time, evaluated before the write; it finds none when the write will
/// change nothing. Every statement reads `$1`, the request all of them are
/// given: a store refuses a parameter a statement does not name. Time is charged only while another group waits, as the
/// triggers do, but here `analysis` is another group.
pub(super) fn play_charge(keys: &str, now: &str) -> ([String; 2], [String; 4]) {
    let before = [
        format!(
            "INSERT INTO reader_turn_service(resource_key,grp,served_ms)
             SELECT charged.resource_key,{PLAY_MS},CASE WHEN EXISTS(SELECT 1 FROM reader_turn_wants want
                 WHERE want.resource_key=charged.resource_key AND want.grp!={SOUNDTRACK_GROUP}
                   AND want.wanted_at_ms>{now}-{WANT_MS}) THEN charged.ms ELSE 0 END
             FROM ({keys}) charged WHERE charged.resource_key LIKE 'source_io:%'
             ON CONFLICT(resource_key,grp) DO UPDATE SET served_ms=excluded.served_ms"
        ),
        format!(
            "INSERT INTO reader_turn_service(resource_key,grp,served_ms)
             SELECT was.resource_key,{PLAY_ANALYSIS},was.served_ms FROM reader_turn_service was
             WHERE json_valid($1) AND was.grp={ANALYSIS_GROUP} AND EXISTS(SELECT 1 FROM reader_turn_service play
               WHERE play.resource_key=was.resource_key AND play.grp={PLAY_MS})
             ON CONFLICT(resource_key,grp) DO UPDATE SET served_ms=excluded.served_ms"
        ),
    ];
    let after = [
        format!(
            "UPDATE reader_turn_service SET served_ms=(SELECT was.served_ms FROM reader_turn_service was
               WHERE was.resource_key=reader_turn_service.resource_key AND was.grp={PLAY_ANALYSIS})
             WHERE json_valid($1) AND grp={ANALYSIS_GROUP} AND EXISTS(SELECT 1 FROM reader_turn_service was
               WHERE was.resource_key=reader_turn_service.resource_key AND was.grp={PLAY_ANALYSIS})"
        ),
        format!(
            "DELETE FROM reader_turn_service WHERE json_valid($1) AND grp={ANALYSIS_GROUP}
               AND EXISTS(SELECT 1 FROM reader_turn_service play
                 WHERE play.resource_key=reader_turn_service.resource_key AND play.grp={PLAY_MS})
               AND NOT EXISTS(SELECT 1 FROM reader_turn_service was
                 WHERE was.resource_key=reader_turn_service.resource_key AND was.grp={PLAY_ANALYSIS})"
        ),
        format!(
            "INSERT INTO reader_turn_service(resource_key,grp,served_ms)
             SELECT play.resource_key,{SOUNDTRACK_GROUP},play.served_ms+{}
             FROM reader_turn_service play WHERE play.grp={PLAY_MS} AND play.served_ms>0
             ON CONFLICT(resource_key,grp) DO UPDATE SET served_ms=reader_turn_service.served_ms
               +(SELECT play.served_ms FROM reader_turn_service play
                 WHERE play.resource_key=excluded.resource_key AND play.grp={PLAY_MS})",
            join_level("play.resource_key", SOUNDTRACK_GROUP, now)
        ),
        format!("DELETE FROM reader_turn_service WHERE json_valid($1) AND grp IN ({PLAY_MS},{PLAY_ANALYSIS})"),
    ];
    (before, after)
}

/// Another group than the one reads a viewer's start asked for wait in wants
/// `key` now.
pub(crate) fn others_want(key: &str, now: &str) -> String {
    format!(
        "({key} LIKE 'source_io:%' AND EXISTS(SELECT 1 FROM reader_turn_wants waiting WHERE waiting.resource_key={key}
          AND waiting.grp!={SOUNDTRACK_GROUP} AND waiting.wanted_at_ms>{now}-{WANT_MS}))"
    )
}

/// Whether the read of a play's index should give its reader up: the phase
/// has held it for [`SLICE_MS`] and it is another group's turn on a key.
pub(super) async fn play_slice_over<T: QueueSql + ?Sized>(
    store: &T,
    lease_id: &str,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if lease_id.is_empty() || now_ms < 0 {
        return Err(StoreError::Task("invalid reader turn query".into()));
    }
    let now = "json_extract($1,'$.now_ms')";
    let turn = other_groups_turn("held_key.value", SOUNDTRACK_GROUP, now);
    let rows = store
        .queue_sql(
            format!(
                "SELECT 'true' AS result_json WHERE EXISTS(SELECT 1 FROM source_leases held,json_each(held.resource_keys_json) held_key
                  WHERE held.owner_kind='analysis' AND held.lease_id=json_extract($1,'$.lease_id')
                    AND held.phase='active' AND held.expires_at_ms>{now}
                    AND held.started_at_ms<={now}-{SLICE_MS} AND {turn})"
            ),
            encode(&serde_json::json!({"lease_id": lease_id, "now_ms": now_ms}))?,
            false,
            false,
        )
        .await?;
    Ok(!rows.is_empty())
}

#[derive(serde::Deserialize)]
pub(super) struct Blocked {
    pub(super) key: String,
    pub(super) grp: String,
    /// [`starts_uncharged_wait`].
    #[serde(default)]
    pub(super) joins: bool,
}

/// Record the wants `sql` finds. It is a read of this node's own rows
/// returning `{"key","grp"}`; a stale answer costs one small write or one
/// pass of delay. Nothing is written when it finds none.
pub(super) async fn record<T: QueueSql + ?Sized>(
    store: &T,
    sql: String,
    request: &serde_json::Value,
    now_ms: i64,
) -> Result<bool, StoreError> {
    let rows = store.queue_sql(sql, encode(request)?, false, false).await?;
    let blocked = rows
        .iter()
        .map(|row| decode::<Blocked>(row))
        .collect::<Result<Vec<_>, _>>()?;
    write_wants(store, &blocked, now_ms).await
}

/// Write a want for each of `blocked`; false when there is none.
pub(super) async fn write_wants<T: QueueSql + ?Sized>(
    store: &T,
    blocked: &[Blocked],
    now_ms: i64,
) -> Result<bool, StoreError> {
    if blocked.is_empty() {
        return Ok(false);
    }
    let rows = |joining: bool| {
        blocked
            .iter()
            .filter(|want| want.joins || !joining)
            .map(|want| serde_json::json!({"key": want.key, "grp": want.grp}))
            .collect::<Vec<_>>()
    };
    let (wants, joins) = (rows(false), rows(true));
    // One transaction: a want without its level counts as zero until it lapses.
    // The want is first, since a charge clears the levels of an unwanted key.
    let mut statements = vec![(
        "INSERT INTO reader_turn_wants(resource_key,grp,wanted_at_ms)
             SELECT json_extract(want.value,'$.key'),json_extract(want.value,'$.grp'),json_extract($1,'$.now_ms')
             FROM json_each($1,'$.wants') want WHERE 1
             ON CONFLICT(resource_key,grp) DO UPDATE SET wanted_at_ms=excluded.wanted_at_ms
               WHERE excluded.wanted_at_ms>reader_turn_wants.wanted_at_ms"
            .to_owned(),
        encode(&serde_json::json!({"wants": wants, "now_ms": now_ms}))?,
    )];
    if !joins.is_empty() {
        statements.push((
            join_level_sql(),
            encode(&serde_json::json!({"joins": joins, "now_ms": now_ms}))?,
        ));
    }
    store.queue_transaction(statements).await?;
    Ok(true)
}

/// Who is asking for analysis work: the arguments of
/// `claim_analysis_request_for_capacity_in_mode`, for a background claim.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AnalysisClaimant {
    pub node_id: String,
    /// The analysis engine, when this node may run fragment-index work.
    pub pipeline_version: Option<String>,
    pub targeted_only: bool,
    pub cross_node: bool,
    pub excluded_video_identities: Vec<String>,
    #[serde(skip)]
    pub mode: AnalysisClaimMode,
    pub now_ms: i64,
}

/// The blocking keys of the requests the claimant's claim would take but for
/// a reader. The filter is the claim's own, so nothing it could not run
/// records a want.
fn wanted_analysis_keys_sql(claimant: &AnalysisClaimant) -> String {
    use super::fragment_index_cluster as analysis;
    let now = "json_extract($1,'$.now_ms')";
    let node = "json_extract($1,'$.node_id')";
    let engine = "json_extract($1,'$.pipeline_version')";
    let untargeted = if claimant.targeted_only {
        "0"
    } else {
        "(component IN ('skip_markers','subtitle_source') AND target_node_id = '')"
    };
    let cross = if claimant.cross_node && claimant.pipeline_version.is_some() {
        analysis::analysis_cross_node_clause(node)
    } else {
        "0".to_owned()
    };
    format!(
        "WITH {wanted}
        SELECT json_object('key',wanted.resource_key,'grp',{ANALYSIS_GROUP}) AS result_json FROM wanted
        WHERE EXISTS (SELECT 1 FROM analysis_requests
          WHERE (target_node_id = {node} OR {untargeted} OR {cross})
            AND {component} AND state = 'queued' AND not_before_ms <= {now}
            AND ({engine} IS NULL OR component <> 'fragment_index' OR pipeline_version = {engine})
            AND pipeline_version NOT LIKE 'coordination-contract:%'
            AND EXISTS (SELECT 1 FROM analysis_required_resources required
              WHERE required.request_id = analysis_requests.request_id AND required.resource_key = wanted.resource_key)
            AND {turn} AND {exclusion} AND {unpaused} AND NOT {viewer}
            AND NOT EXISTS (SELECT 1 FROM analysis_required_resources required
              WHERE required.request_id = analysis_requests.request_id AND {foreground}))",
        wanted = wanted_keys_cte(ANALYSIS_GROUP, node, now),
        component = claimant.mode.component_clause(),
        turn = analysis::analysis_file_turn_clause(now, node),
        exclusion = analysis::analysis_executor_exclusion_clause(
            node,
            "json_extract($1,'$.excluded_video_identities')"
        ),
        unpaused =
            super::background_jobs_observation::analysis_lane_unpaused_sql("analysis_requests", now),
        viewer = analysis::analysis_live_viewer_clause(now),
        foreground = super::source_leases::foreground_window("required.resource_key", now),
    )
}

pub(super) async fn want_for_analysis<T: QueueSql + ?Sized>(
    store: &T,
    claimant: AnalysisClaimant,
) -> Result<bool, StoreError> {
    if !identifier(&claimant.node_id)
        || claimant.now_ms < 0
        || claimant
            .pipeline_version
            .as_deref()
            .is_some_and(str::is_empty)
    {
        return Err(StoreError::Task("invalid reader want".into()));
    }
    let request =
        serde_json::to_value(&claimant).map_err(|error| StoreError::Task(error.to_string()))?;
    record(
        store,
        wanted_analysis_keys_sql(&claimant),
        &request,
        claimant.now_ms,
    )
    .await
}

/// Record that a claimed copy coordinator could read its source but for taken
/// readers. A viewer's start asked for that index, so it waits in the group of
/// the soundtrack checks and under their rules. Nothing is recorded while
/// playback holds one of its keys: a reader would not help then.
pub(super) async fn want_for_coordination<T: QueueSql + ?Sized>(
    store: &T,
    claim: super::analysis_coordination::AnalysisCoordinationClaim,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if !claim.valid() || now_ms < 0 {
        return Err(StoreError::Task("invalid reader want".into()));
    }
    let now = "json_extract($1,'$.now_ms')";
    let node = "json_extract($1,'$.claim.node_id')";
    let key = "required.resource_key";
    let sql = format!(
        "SELECT DISTINCT json_object('key',{key},'grp',{SOUNDTRACK_GROUP},'joins',{joins}) AS result_json
        FROM analysis_requests request JOIN analysis_required_resources required ON required.request_id=request.request_id
        WHERE {owned} AND request.pipeline_version LIKE 'coordination-contract:%'
          AND {blocked} AND {stale} AND NOT {reading}
          AND NOT EXISTS (SELECT 1 FROM analysis_required_resources needed
            WHERE needed.request_id=request.request_id AND {foreground})",
        joins = starts_uncharged_wait(key, SOUNDTRACK_GROUP, now),
        owned = super::analysis_coordination::owned_request(),
        blocked = blocked_key(key, SOUNDTRACK_GROUP, node, now),
        stale = want_is_stale(key, SOUNDTRACK_GROUP, now),
        reading = start_read_holds(key, now),
        foreground = super::source_leases::foreground_window("needed.resource_key", now),
    );
    record(
        store,
        sql,
        &serde_json::json!({"claim": claim, "now_ms": now_ms}),
        now_ms,
    )
    .await
}

/// Whether running job `job_id` should give its reader up: it has held it
/// for [`SLICE_MS`] and it is another group's turn on one of its keys.
pub(super) async fn slice_over<T: QueueSql + ?Sized>(
    store: &T,
    job_id: &str,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if !identifier(job_id) || now_ms < 0 {
        return Err(StoreError::Task("invalid reader turn query".into()));
    }
    let now = "json_extract($1,'$.now_ms')";
    let turn = other_groups_turn(
        "held_key.value",
        reader_turn_group!("json_extract(held.owner_json,'$.job_kind')"),
        now,
    );
    let rows = store
        .queue_sql(
            format!(
                "SELECT CASE WHEN EXISTS(SELECT 1 FROM source_leases held,json_each(held.resource_keys_json) held_key
                  WHERE held.owner_kind='job' AND held.work_id=json_extract($1,'$.job_id')
                    AND held.phase='active' AND held.expires_at_ms>{now}
                    AND held.started_at_ms<={now}-{SLICE_MS} AND {turn})
                 THEN 'true' ELSE 'false' END AS result_json"
            ),
            encode(&serde_json::json!({"job_id": job_id, "now_ms": now_ms}))?,
            false,
            false,
        )
        .await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(Option::unwrap_or_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISK: &str = "source_io:disk";

    struct Disk {
        conn: rusqlite::Connection,
        now: i64,
    }

    impl Disk {
        fn new() -> Self {
            let conn = rusqlite::Connection::open_in_memory().expect("fixture");
            conn.execute_batch(DEPENDENCIES).expect("leases");
            conn.execute_batch(SCHEMA).expect("reader turns");
            Self { conn, now: 1 }
        }

        fn want(&self, group: &str) {
            self.conn
                .execute(
                    "INSERT INTO reader_turn_wants VALUES(?1,?2,?3)
                     ON CONFLICT DO UPDATE SET wanted_at_ms=excluded.wanted_at_ms",
                    rusqlite::params![DISK, group, self.now],
                )
                .expect("want");
        }

        /// `kind` holds the reader for `ms`, renewing every 10 s.
        fn hold(&mut self, kind: &str, ms: i64, waiting: &[&str]) {
            for group in waiting {
                self.want(group);
            }
            self.conn
                .execute(
                    "INSERT INTO source_leases VALUES('job',json_object('job_kind',?1),json_array(?2),'active',?3)",
                    rusqlite::params![kind, DISK, self.now],
                )
                .expect("claim");
            let end = self.now + ms;
            while self.now + 10_000 <= end {
                self.now += 10_000;
                for group in waiting {
                    self.want(group);
                }
                self.conn
                    .execute("UPDATE source_leases SET renewed_at_ms=?1", [self.now])
                    .expect("renew");
            }
            self.now = end;
            self.conn
                .execute("DELETE FROM source_leases", [])
                .expect("release");
        }

        fn served(&self, group: &str) -> i64 {
            self.conn
                .query_row(
                    "SELECT COALESCE(SUM(served_ms),0) FROM reader_turn_service WHERE grp=?1",
                    [group],
                    |row| row.get(0),
                )
                .expect("served")
        }

        fn refused(&self, group: &str) -> bool {
            let sql = format!(
                "SELECT {}",
                other_groups_turn(
                    &format!("'{DISK}'"),
                    &format!("'{group}'"),
                    &self.now.to_string()
                )
            );
            self.conn
                .query_row(&sql, [], |row| row.get(0))
                .expect("turn")
        }
    }

    #[test]
    fn a_group_that_waits_late_is_owed_only_the_lead() {
        let mut disk = Disk::new();
        for _ in 0..24 {
            disk.hold("dv_refit", 1_800_000, &["analysis"]);
            disk.hold("fragment_index_build", 1_800_000, &["dv"]);
        }
        assert!(disk.served("dv") > MAX_LEAD_MS && disk.served("analysis") > MAX_LEAD_MS);
        disk.hold("subtitle_extract", 10_000, &["dv", "analysis", "subtitles"]);
        let behind = disk.served("subtitles");
        for group in ["dv", "analysis"] {
            assert!(disk.refused(group), "{group} waits for the newcomer");
            let lead = disk.served(group) - behind;
            assert!(
                (1..=MAX_LEAD_MS).contains(&lead),
                "{group} leads by {lead} ms"
            );
        }
        disk.hold(
            "subtitle_extract",
            MAX_LEAD_MS + 20_000,
            &["dv", "analysis", "subtitles"],
        );
        assert!(!disk.refused("dv"), "the lead is the longest exclusion");
    }

    #[test]
    fn an_uncharged_group_joins_level_and_keeps_the_others_turns() {
        let mut disk = Disk::new();
        for _ in 0..6 {
            disk.hold("dv_refit", 1_800_000, &["analysis"]);
            disk.hold("fragment_index_build", 1_800_000, &["dv"]);
        }
        disk.hold("dv_refit", 600_000, &["analysis"]);
        let (dv, analysis) = (disk.served("dv"), disk.served("analysis"));
        assert!(dv > analysis && analysis > MAX_LEAD_MS);

        disk.want("soundtracks");
        disk.conn
            .execute(
                &join_level_sql(),
                [serde_json::json!({
                    "now_ms": disk.now,
                    "joins": [{"key": DISK, "grp": "soundtracks"}],
                })
                .to_string()],
            )
            .expect("join");
        assert_eq!(disk.served("soundtracks"), analysis, "level with who waits");
        disk.hold(
            "fragment_index_build",
            20_000,
            &["dv", "analysis", "soundtracks"],
        );
        assert!(disk.refused("dv") && disk.refused("analysis"));
        assert_eq!(
            disk.served("dv") - disk.served("analysis"),
            dv - analysis - 30_000,
            "the others keep their turns"
        );
    }

    #[test]
    fn a_paused_job_finds_a_plays_index_without_reading_every_request() {
        let directory = tempfile::tempdir().expect("owned plan fixture");
        let path = directory.path().join("store.db");
        drop(crate::store::sqlite::SqliteStore::open(&path).expect("current schema"));
        let conn = rusqlite::Connection::open(&path).expect("plan connection");
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT {}",
            plays_index_waits(&format!("'{DISK}'"), "1")
        );
        let plan = || {
            conn.prepare(&sql)
                .expect("plan")
                .query_map([], |row| row.get::<_, String>(3))
                .expect("plan rows")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("plan details")
        };
        let by_state = |plan: &[String]| {
            plan.iter()
                .any(|line| line.starts_with("SEARCH play USING INDEX analysis_requests_status"))
                && !plan.iter().any(|line| line.starts_with("SCAN play"))
        };
        let fresh = plan();
        assert!(by_state(&fresh), "{fresh:#?}");
        // About the size and spread of the production table.
        conn.execute_batch(
            "ANALYZE; DELETE FROM sqlite_stat1;
             INSERT INTO sqlite_stat1(tbl,idx,stat) VALUES
               ('analysis_requests','analysis_requests_status','30000 6000 2 1'),
               ('analysis_requests','analysis_requests_due','30000 7500 1500 2 1 1');
             ANALYZE sqlite_master;",
        )
        .expect("statistics");
        let measured = plan();
        assert!(by_state(&measured), "{measured:#?}");
    }

    #[test]
    fn work_shorter_than_a_renewal_is_charged_its_start() {
        let mut disk = Disk::new();
        disk.hold("dv_levels_scan", 60_000, &["analysis"]);
        assert!(disk.refused("dv"));
        let mut starts = 0;
        while disk.refused("dv") {
            disk.hold("fragment_index_build", 5_000, &["dv", "analysis"]);
            starts += 1;
            assert!(starts < 20, "short builds starve the other group");
        }
        assert_eq!(starts, 7, "a start and 60 s, 10 s at a time");
    }

    #[test]
    fn exempt_kinds_and_uncontended_disks_keep_no_record() {
        let mut disk = Disk::new();
        for kind in ["media_probe", "library_scan", "encoded_output_prepare"] {
            disk.hold(kind, 60_000, &["dv"]);
        }
        disk.hold("dv_refit", 60_000, &["dv"]);
        let rows: i64 = disk
            .conn
            .query_row("SELECT count(*) FROM reader_turn_service", [], |row| {
                row.get(0)
            })
            .expect("service rows");
        assert_eq!(rows, 0);
    }
}

//! The queue maintenance pass, told which rows are due.
//!
//! `job_dispatch_background_job_maintenance_command` searches the whole queue
//! for due work inside the replicated write, so every node read every open
//! waiter and job on its serial apply path, even when nothing was due. Here
//! the proposing node searches first, on its reader, and the write visits only
//! the rows it was given.
//!
//! The reader only narrows the search. It can lag, so the write repeats every
//! condition, the order and the page limit for each row: a stale candidate
//! changes nothing, and a missed one is found by the next pass. A row that
//! becomes due during the pass itself is missed in the same way, except a job
//! whose last waiter the pass has just settled. So under receipt pressure a
//! pass may delete newer receipts than a search inside the write would have
//! picked, when it has also finished the job of an older one. Both are
//! receipts that pressure may delete.
//!
//! This is a second command beside the first because `background_job_dispatch`
//! refuses a catalogue whose dispatch triggers differ from its own: an edited
//! trigger would stop an older voter from starting. Older nodes hold and apply
//! these objects like any others, and may go on proposing the first command.
//!
//! Both backends install the same statements: standalone SQLite as migration
//! v175, Hiqlite through an idempotent install step after the maintenance
//! indexes, which two of the searches name.
//!
//! The statements are frozen. Nodes of two builds that disagreed about them
//! would each reinstall their own, so a change needs a new table name, like
//! this one beside the first.

use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("background_queue_upkeep.sql");

/// The time and command id in `$1` with the due rows added. No row unless the
/// replica has every statement in `$1`'s `installed`, word for word: until
/// then the first command must be used.
///
/// The write takes one page of 128 from each list. Its earlier searches can
/// settle rows a later list names, a page each: two before the expired
/// waiters, one before the orphan jobs and one before the pressure receipts.
/// Those lists carry that many spare pages. Retired predictions cancel their
/// waiters without a limit, so a pass can still come up short; the next one
/// takes the rest.
pub(super) const CANDIDATES_SQL: &str = r#"
SELECT json_object('now_ms', json_extract($1, '$.now_ms'), 'command_id', json_extract($1, '$.command_id'),
  'expired_waiters', json((SELECT json_group_array(json_array(request_scope, request_id)) FROM (
    SELECT request_scope, request_id FROM background_job_waiters
    WHERE state IN ('pending','awaiting_hydration')
      AND deadline_ms <= json_extract($1, '$.now_ms')
    ORDER BY deadline_ms, request_scope, request_id LIMIT 384))),
  'orphan_jobs', json((SELECT json_group_array(id) FROM (
    SELECT job.id FROM background_jobs job
    WHERE job.state IN ('queued','running') AND job.revision < 9223372036854775807
      AND NOT EXISTS (SELECT 1 FROM background_job_waiters
        WHERE job_id = job.id AND state IN ('pending','awaiting_hydration'))
      AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
        AND remaining.kind = 'fragment_index_build'
        AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(job.payload_json, '$.cache_key'))
    ORDER BY job.id LIMIT 256))),
  'old_attempts', json((SELECT json_group_array(json_array(job_id, fence)) FROM (
    SELECT old.job_id, old.fence FROM background_job_attempts old
    WHERE old.finished_at_ms IS NOT NULL
      AND old.resolve_until_ms <= json_extract($1, '$.now_ms')
      AND ((SELECT COUNT(*) FROM background_job_attempts newer
        WHERE newer.job_id = old.job_id AND newer.finished_at_ms IS NOT NULL
          AND newer.fence > old.fence) >= 16
        OR ((SELECT COUNT(*) FROM background_job_attempts) >= 39872
          AND EXISTS (SELECT 1 FROM background_job_attempts newer
            WHERE newer.job_id = old.job_id AND newer.fence > old.fence)))
    ORDER BY old.finished_at_ms, old.job_id, old.fence LIMIT 128))),
  'pressure_receipts', json((SELECT json_group_array(json_array(request_scope, request_id)) FROM (
    SELECT waiter.request_scope, waiter.request_id FROM background_job_waiters waiter
    WHERE waiter.state IN ('succeeded','failed','cancelled') AND waiter.retain_identity = 0
      AND waiter.request_scope NOT LIKE 'user:%'
      AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.id = waiter.job_id
        AND job.state IN ('queued','running','cancelling'))
    ORDER BY waiter.updated_at_ms, waiter.request_scope, waiter.request_id
    LIMIT CASE WHEN (SELECT COUNT(*) FROM background_job_waiters) >= 15360
               THEN 256 ELSE 0 END)))
) AS result_json
WHERE (SELECT COUNT(*) FROM sqlite_master WHERE sql IN (SELECT value FROM json_each($1, '$.installed')))
  = json_array_length($1, '$.installed')
"#;

pub(super) const UPKEEP_SQL: &str = r#"
INSERT INTO queue_upkeep_commands (id, operation, request_json, result_json)
VALUES (json_extract($1, '$.command_id'), 'maintain', $1, '{}')
RETURNING result_json
"#;

/// What [`CANDIDATES_SQL`] reads. `installed` is the command and the two
/// indexes its searches name: without one of those SQLite refuses the write.
pub(super) fn candidates_request(command_id: &str, now_ms: i64) -> serde_json::Value {
    static INSTALLED: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
        let indexes = super::background_job_maintenance_indexes::indexes()
            .into_iter()
            .filter(|(name, _)| SCHEMA.contains(&format!("INDEXED BY {name}")))
            .map(|(_, sql)| sql);
        objects()
            .into_iter()
            .map(|(_, _, sql)| sql)
            .chain(indexes)
            .collect()
    });
    serde_json::json!({"command_id": command_id, "now_ms": now_ms, "installed": *INSTALLED})
}

/// Each object's type, name and committed statement, in install order.
pub(crate) fn objects() -> Vec<(&'static str, &'static str, &'static str)> {
    SCHEMA
        .split("-- next statement")
        .map(|sql| sql.trim().trim_end_matches(';'))
        .map(|sql| {
            let mut words = sql.split_whitespace().skip(1);
            let kind = words.next().expect("object type");
            (kind, words.next().expect("object name"), sql)
        })
        .collect()
}

#[cfg(test)]
#[path = "background_queue_upkeep_tests.rs"]
mod tests;

//! SQLite permanent Dolby Vision conversion ledger.

use std::collections::BTreeMap;

use async_trait::async_trait;
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row};

use super::SqliteStore;
use crate::error::StoreError;
use crate::store::dv_conversion::{
    eligibility_reason, held_reason, validate_recovery_guard_identity, DV_ORIGINAL_KEPT_ANYWAY,
};
use crate::store::dv_lost_conversions::page;
use crate::store::{
    keys, DvCommittedCleanup, DvConversion, DvConversionCandidate, DvConversionMode,
    DvConversionProgress, DvConversionProgressSnapshot, DvConversionQueueBatch, DvConversionState,
    DvConversionStore, DvLostConversion, DvRecoveryGuard, DvRecoveryGuardSnapshot,
    DvRecoveryGuardState, DvRecoveryGuardSummary, QueueDvConversionOutcome,
    DV_CONVERSION_LEDGER_READ_MAX, DV_CONVERSION_MODE_DISABLED_REASON,
    DV_CONVERSION_QUEUE_BATCH_MAX, DV_RECOVERY_GUARD_READ_MAX,
};

const JOINED_CONVERSION_COLS: &str = "d.file_id, d.state, d.el_type, d.original_path,
    d.bytes_before, d.bytes_after, d.error, d.queued_at_ms, d.finished_at_ms, d.requested_manually,
    d.recovery_guard_id, g.guard_id, g.file_id, g.library_id, g.source_path,
    g.recovery_path, g.state, g.created_at_ms, g.updated_at_ms";

const GUARD_COLS: &str = "guard_id, file_id, library_id, source_path, recovery_path,
    state, created_at_ms, updated_at_ms";

const QUALIFIED_GUARD_COLS: &str = "g.guard_id, g.file_id, g.library_id, g.source_path,
    g.recovery_path, g.state, g.created_at_ms, g.updated_at_ms";

fn invalid_state(column: usize, state: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        Type::Text,
        format!("invalid Dolby Vision conversion state `{state}`").into(),
    )
}

fn invalid_guard_state(column: usize, state: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        Type::Text,
        format!("invalid Dolby Vision recovery guard state `{state}`").into(),
    )
}

fn guard_from_row_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<DvRecoveryGuard> {
    let state: String = row.get(offset + 5)?;
    Ok(DvRecoveryGuard {
        guard_id: row.get(offset)?,
        file_id: row.get(offset + 1)?,
        library_id: row.get(offset + 2)?,
        source_path: row.get(offset + 3)?,
        recovery_path: row.get(offset + 4)?,
        state: DvRecoveryGuardState::parse(&state)
            .ok_or_else(|| invalid_guard_state(offset + 5, state))?,
        created_at_ms: row.get(offset + 6)?,
        updated_at_ms: row.get(offset + 7)?,
    })
}

fn guard_from_row(row: &Row<'_>) -> rusqlite::Result<DvRecoveryGuard> {
    guard_from_row_at(row, 0)
}

fn conversion_from_row(row: &Row<'_>) -> rusqlite::Result<DvConversion> {
    let state: String = row.get(1)?;
    Ok(DvConversion {
        file_id: row.get(0)?,
        state: DvConversionState::parse(&state).ok_or_else(|| invalid_state(1, state))?,
        el_type: row.get(2)?,
        original_path: row.get(3)?,
        bytes_before: row.get(4)?,
        bytes_after: row.get(5)?,
        error: row.get(6)?,
        queued_at_ms: row.get(7)?,
        finished_at_ms: row.get(8)?,
        requested_manually: row.get(9)?,
        recovery_guard: None,
    })
}

fn joined_conversion_from_row(row: &Row<'_>) -> rusqlite::Result<DvConversion> {
    let mut conversion = conversion_from_row(row)?;
    if let Some(guard_id) = row.get::<_, Option<String>>(10)? {
        let joined_guard_id = row.get::<_, Option<String>>(11)?.ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                11,
                Type::Null,
                format!("Dolby Vision conversion links missing recovery guard `{guard_id}`").into(),
            )
        })?;
        debug_assert_eq!(guard_id, joined_guard_id);
        conversion.recovery_guard = Some(guard_from_row_at(row, 11)?);
    }
    Ok(conversion)
}

fn read_conversion(
    conn: &rusqlite::Connection,
    file_id: i64,
) -> rusqlite::Result<Option<DvConversion>> {
    conn.query_row(
        &format!(
            "SELECT {JOINED_CONVERSION_COLS} FROM dv_conversions d
             LEFT JOIN dv_recovery_guards g ON g.guard_id = d.recovery_guard_id
             WHERE d.file_id = ?1"
        ),
        [file_id],
        joined_conversion_from_row,
    )
    .optional()
}

fn queue_refusal_outcome(
    conn: &rusqlite::Connection,
    file_id: i64,
) -> rusqlite::Result<QueueDvConversionOutcome> {
    let facts = conn
        .query_row(
            "SELECT f.container, f.dv_profile, f.dv_bl_compat_id,
                    f.dv_el_present, f.dv_rpu_present,
                    CASE WHEN json_valid(s.value) AND json_type(s.value) = 'object'
                         THEN json_extract(s.value, '$.\"' || i.library_id || '\"')
                         ELSE NULL END
               FROM files f
               JOIN items i ON i.id = f.item_id
          LEFT JOIN settings s ON s.key = ?2
              WHERE f.id = ?1",
            params![file_id, keys::LIBRARY_DV_DISK_CONVERT],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?.map(|value| value != 0),
                    row.get::<_, Option<i64>>(4)?.map(|value| value != 0),
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    Ok(match facts {
        None => QueueDvConversionOutcome::FileMissing,
        Some((container, profile, compat, el, rpu, mode)) => {
            if let Some(reason) = eligibility_reason(container.as_deref(), profile, compat, el, rpu)
            {
                QueueDvConversionOutcome::Ineligible(reason)
            } else if !mode.is_some_and(|mode| mode == "manual" || mode == "auto") {
                QueueDvConversionOutcome::Ineligible(DV_CONVERSION_MODE_DISABLED_REASON)
            } else {
                QueueDvConversionOutcome::Ineligible("eligible file was not admitted")
            }
        }
    })
}

pub(super) fn settle_lost(
    conn: &Connection,
    file_id: i64,
    source_path: &str,
    problem: Option<&str>,
) -> Result<bool, StoreError> {
    let changed = match problem {
        Some(problem) => conn.execute(
            "UPDATE dv_lost_conversions SET problem = ?1 WHERE file_id = ?2 AND source_path = ?3",
            params![problem, file_id, source_path],
        )?,
        None => conn.execute(
            "DELETE FROM dv_lost_conversions WHERE file_id = ?1 AND source_path = ?2",
            params![file_id, source_path],
        )?,
    };
    Ok(changed == 1)
}

/// Both statements in the caller's transaction, or neither.
pub(super) fn retire_guard_intent(
    conn: &Connection,
    file_id: i64,
    guard_id: &str,
) -> Result<bool, StoreError> {
    let unlinked = conn.execute(
        "UPDATE dv_conversions SET recovery_guard_id = NULL
          WHERE file_id = ?1 AND recovery_guard_id = ?2 AND state = 'verified'
            AND EXISTS (SELECT 1 FROM dv_recovery_guards g
                         WHERE g.guard_id = ?2 AND g.file_id = ?1 AND g.state = 'intent')",
        params![file_id, guard_id],
    )?;
    conn.execute(
        "DELETE FROM dv_recovery_guards
          WHERE file_id = ?1 AND guard_id = ?2 AND state = 'intent'
            AND NOT EXISTS (SELECT 1 FROM dv_conversions d WHERE d.recovery_guard_id = ?2)",
        params![file_id, guard_id],
    )?;
    Ok(unlinked == 1)
}

pub(super) fn note_held(
    conn: &Connection,
    file_id: i64,
    reason: Option<&str>,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "UPDATE dv_conversions SET error = ?2
          WHERE file_id = ?1 AND state IN ('queued', 'running', 'verified')",
        params![file_id, reason],
    )? == 1)
}

#[async_trait]
impl DvConversionStore for SqliteStore {
    async fn dv_conversion(&self, file_id: i64) -> Result<Option<DvConversion>, StoreError> {
        self.with_conn(move |conn| Ok(read_conversion(conn, file_id)?))
            .await
    }

    async fn dv_conversions_for_files(
        &self,
        file_ids: &[i64],
    ) -> Result<Vec<DvConversion>, StoreError> {
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        if file_ids.len() > DV_CONVERSION_LEDGER_READ_MAX {
            return Err(StoreError::Task(format!(
                "Dolby Vision ledger read has {} ids, maximum is {DV_CONVERSION_LEDGER_READ_MAX}",
                file_ids.len()
            )));
        }
        let encoded = serde_json::to_string(file_ids)
            .map_err(|error| StoreError::Database(error.to_string()))?;
        self.with_read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {JOINED_CONVERSION_COLS} FROM dv_conversions d
                  LEFT JOIN dv_recovery_guards g ON g.guard_id = d.recovery_guard_id
                  WHERE d.file_id IN (SELECT CAST(value AS INTEGER) FROM json_each(?1))
                  ORDER BY d.file_id"
            ))?;
            let rows = statement.query_map([encoded], joined_conversion_from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    async fn dv_conversion_eligibility_for_files(
        &self,
        file_ids: &[i64],
    ) -> Result<BTreeMap<i64, bool>, StoreError> {
        if file_ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        if file_ids.len() > DV_CONVERSION_LEDGER_READ_MAX {
            return Err(StoreError::Task(format!(
                "Dolby Vision eligibility read has {} ids, maximum is {DV_CONVERSION_LEDGER_READ_MAX}",
                file_ids.len()
            )));
        }
        let encoded = serde_json::to_string(file_ids)
            .map_err(|error| StoreError::Database(error.to_string()))?;
        self.with_read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT id,
                        CASE WHEN LOWER(container) = 'mkv'
                                   AND dv_profile = 7
                                   AND dv_bl_compat_id IN (1, 6)
                                   AND dv_el_present = 1 AND dv_rpu_present = 1 AND COALESCE(instr(probe_json, 'plurx_dv_layers_v1'), 0) = 0
                             THEN 1 ELSE 0 END
                   FROM files
                  WHERE id IN (SELECT CAST(value AS INTEGER) FROM json_each(?1))
                  ORDER BY id",
            )?;
            let rows = statement.query_map([encoded], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? != 0))
            })?;
            Ok(rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?)
        })
        .await
    }

    async fn dv_conversion_eligible(&self, file_id: i64) -> Result<bool, StoreError> {
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT 1 FROM files
                      WHERE id = ?1 AND LOWER(container) = 'mkv' AND dv_profile = 7
                        AND dv_bl_compat_id IN (1, 6)
                        AND dv_el_present = 1 AND dv_rpu_present = 1 AND COALESCE(instr(probe_json, 'plurx_dv_layers_v1'), 0) = 0",
                    [file_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
        })
        .await
    }

    async fn queue_dv_conversion(
        &self,
        file_id: i64,
        queued_at_ms: i64,
    ) -> Result<QueueDvConversionOutcome, StoreError> {
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let queued = tx
                .query_row(
                    "INSERT INTO dv_conversions
                   (file_id, state, queued_at_ms, requested_manually)
                 SELECT f.id, 'queued', ?2, 1
                   FROM files f
                   JOIN items i ON i.id = f.item_id
                   JOIN settings s ON s.key = ?3
                  WHERE f.id = ?1 AND LOWER(f.container) = 'mkv' AND f.dv_profile = 7
                    AND f.dv_bl_compat_id IN (1, 6)
                    AND f.dv_el_present = 1 AND f.dv_rpu_present = 1 AND COALESCE(instr(f.probe_json, 'plurx_dv_layers_v1'), 0) = 0
                    AND json_valid(s.value) AND json_type(s.value) = 'object'
                    AND json_extract(s.value, '$.\"' || i.library_id || '\"')
                        IN ('manual', 'auto')
                 ON CONFLICT(file_id) DO UPDATE SET
                   state = 'queued', el_type = NULL, original_path = NULL,
                   bytes_before = NULL, bytes_after = NULL, error = NULL,
                   queued_at_ms = excluded.queued_at_ms, finished_at_ms = NULL,
                   recovery_guard_id = NULL, requested_manually = 1
                 WHERE dv_conversions.state = 'failed'
                 RETURNING file_id, state, el_type, original_path, bytes_before,
                           bytes_after, error, queued_at_ms, finished_at_ms, requested_manually",
                    params![file_id, queued_at_ms, keys::LIBRARY_DV_DISK_CONVERT],
                    conversion_from_row,
                )
                .optional()?;
            let outcome = if let Some(queued) = queued {
                QueueDvConversionOutcome::Queued(queued)
            } else if let Some(existing) = read_conversion(&tx, file_id)? {
                match existing.state {
                    DvConversionState::Committed => {
                        QueueDvConversionOutcome::AlreadyCommitted(existing)
                    }
                    DvConversionState::Queued
                    | DvConversionState::Running
                    | DvConversionState::Verified => {
                        QueueDvConversionOutcome::AlreadyActive(existing)
                    }
                    DvConversionState::Failed => queue_refusal_outcome(&tx, file_id)?,
                }
            } else {
                queue_refusal_outcome(&tx, file_id)?
            };
            tx.commit()?;
            Ok(outcome)
        })
        .await
    }

    async fn queue_library_dv_conversion_batch(
        &self,
        library_id: i64,
        queued_at_ms: i64,
        retry_failed: bool,
        limit: i64,
        requested_manually: bool,
    ) -> Result<DvConversionQueueBatch, StoreError> {
        let limit = limit.clamp(0, DV_CONVERSION_QUEUE_BATCH_MAX);
        if limit == 0 {
            return Ok(DvConversionQueueBatch::default());
        }
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let enabled = tx
                .query_row(
                    "SELECT json_extract(value, '$.\"' || ?2 || '\"')
                       FROM settings
                      WHERE key = ?1 AND json_valid(value) AND json_type(value) = 'object'",
                    params![keys::LIBRARY_DV_DISK_CONVERT, library_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten()
                .is_some_and(|mode| mode == "manual" || mode == "auto");
            if !enabled {
                return Err(StoreError::Task(
                    DV_CONVERSION_MODE_DISABLED_REASON.to_owned(),
                ));
            }
            // Unseen files lead retries so a permanent low-ID failure prefix
            // cannot consume every bounded manual pass forever.
            let changed = tx.execute(
                "WITH candidates(file_id) AS (
                   SELECT f.id
                   FROM files f JOIN items i ON i.id = f.item_id
                   LEFT JOIN dv_conversions d ON d.file_id = f.id
                  WHERE i.library_id = ?1
                    AND LOWER(f.container) = 'mkv'
                    AND f.dv_profile = 7
                    AND f.dv_bl_compat_id IN (1, 6)
                    AND f.dv_el_present = 1
                    AND f.dv_rpu_present = 1 AND COALESCE(instr(f.probe_json, 'plurx_dv_layers_v1'), 0) = 0
                    AND (d.file_id IS NULL OR (?3 AND d.state = 'failed'))
                   ORDER BY CASE WHEN d.file_id IS NULL THEN 0 ELSE 1 END, f.id
                   LIMIT ?4
                 )
                 INSERT INTO dv_conversions (file_id, state, queued_at_ms, requested_manually)
                 SELECT file_id, 'queued', ?2, ?5 FROM candidates WHERE true
                 ON CONFLICT(file_id) DO UPDATE SET
                   state = 'queued', el_type = NULL, original_path = NULL,
                   bytes_before = NULL, bytes_after = NULL, error = NULL,
                   queued_at_ms = excluded.queued_at_ms, finished_at_ms = NULL,
                   requested_manually = excluded.requested_manually
                 WHERE ?3 AND dv_conversions.state = 'failed'",
                params![
                    library_id,
                    queued_at_ms,
                    retry_failed,
                    limit,
                    requested_manually
                ],
            )?;
            tx.commit()?;
            Ok(DvConversionQueueBatch {
                queued: changed as u64,
                saturated: changed as i64 == limit,
            })
        })
        .await
    }

    async fn dv_conversion_candidates(
        &self,
        after_file_id: i64,
        limit: i64,
    ) -> Result<Vec<DvConversionCandidate>, StoreError> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        self.with_read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT d.file_id, i.library_id, d.state
                   FROM dv_conversions d
                   JOIN files f ON f.id = d.file_id
                   JOIN items i ON i.id = f.item_id
                  WHERE d.file_id > ?1
                    AND d.state IN ('verified', 'running', 'queued')
                  ORDER BY d.file_id
                  LIMIT ?2",
            )?;
            let rows = statement.query_map(params![after_file_id, limit], |row| {
                let state: String = row.get(2)?;
                Ok(DvConversionCandidate {
                    file_id: row.get(0)?,
                    library_id: row.get(1)?,
                    state: DvConversionState::parse(&state)
                        .ok_or_else(|| invalid_state(2, state))?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    async fn dv_committed_cleanup_candidates(
        &self,
        after_file_id: i64,
        limit: i64,
    ) -> Result<Vec<DvCommittedCleanup>, StoreError> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        self.with_read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT d.file_id, f.path, d.queued_at_ms, d.finished_at_ms
                   FROM dv_conversions d
                   JOIN files f ON f.id = d.file_id
                  WHERE d.file_id > ?1 AND d.state = 'committed'
                    AND d.recovery_guard_id IS NULL
                  ORDER BY d.file_id LIMIT ?2",
            )?;
            let rows = statement.query_map(params![after_file_id, limit], |row| {
                Ok(DvCommittedCleanup {
                    file_id: row.get(0)?,
                    path: row.get(1)?,
                    queued_at_ms: row.get(2)?,
                    finished_at_ms: row.get(3)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    async fn dv_recovery_guard(&self, file_id: i64) -> Result<Option<DvRecoveryGuard>, StoreError> {
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {QUALIFIED_GUARD_COLS} FROM dv_recovery_guards g
                         JOIN dv_conversions d ON d.recovery_guard_id = g.guard_id
                         WHERE d.file_id = ?1"
                    ),
                    [file_id],
                    guard_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn dv_recovery_guard_by_id(
        &self,
        guard_id: &str,
    ) -> Result<Option<DvRecoveryGuard>, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {GUARD_COLS} FROM dv_recovery_guards WHERE guard_id = ?1"),
                    [guard_id],
                    guard_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn dv_recovery_guard_orphans(
        &self,
        after_guard_id: &str,
        limit: i64,
    ) -> Result<Vec<DvRecoveryGuard>, StoreError> {
        let limit = limit.clamp(0, DV_RECOVERY_GUARD_READ_MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let after_guard_id = after_guard_id.to_owned();
        self.with_read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT {GUARD_COLS} FROM dv_recovery_guards g
                 WHERE g.guard_id > ?1
                   AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                   WHERE d.recovery_guard_id = g.guard_id)
                 ORDER BY g.guard_id LIMIT ?2"
            ))?;
            let rows = statement.query_map(params![after_guard_id, limit], guard_from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    async fn dv_recovery_guard_summary(&self) -> Result<DvRecoveryGuardSummary, StoreError> {
        self.with_read(move |conn| {
            Ok(conn.query_row(
                "SELECT
                   COALESCE(SUM(state = 'intent'), 0),
                   COALESCE(SUM(state = 'active'), 0),
                   COALESCE(SUM(state = 'guard_removed'), 0),
                   COALESCE(SUM(state = 'scratch_removed'), 0),
                   COALESCE(SUM(NOT EXISTS (
                     SELECT 1 FROM dv_conversions d
                      WHERE d.recovery_guard_id = g.guard_id)), 0)
                 FROM dv_recovery_guards g",
                [],
                |row| {
                    Ok(DvRecoveryGuardSummary {
                        intent: row.get(0)?,
                        active: row.get(1)?,
                        guard_removed: row.get(2)?,
                        scratch_removed: row.get(3)?,
                        orphaned: row.get(4)?,
                    })
                },
            )?)
        })
        .await
    }

    async fn dv_recovery_guard_snapshot(
        &self,
        after_guard_id: &str,
        limit: i64,
    ) -> Result<DvRecoveryGuardSnapshot, StoreError> {
        let limit = limit.clamp(0, DV_RECOVERY_GUARD_READ_MAX);
        let after_guard_id = after_guard_id.to_owned();
        self.with_read(move |conn| {
            let mut statement = conn.prepare(
                "WITH guard_rows AS (
                   SELECT g.*,
                          CASE WHEN NOT EXISTS (
                            SELECT 1 FROM dv_conversions d
                             WHERE d.recovery_guard_id = g.guard_id)
                          THEN 1 ELSE 0 END AS orphaned
                     FROM dv_recovery_guards g
                 ), totals AS (
                   SELECT
                     COALESCE(SUM(CASE WHEN state = 'intent' THEN 1 ELSE 0 END), 0)
                       AS intent,
                     COALESCE(SUM(CASE WHEN state = 'active' THEN 1 ELSE 0 END), 0)
                       AS active,
                     COALESCE(SUM(CASE WHEN state = 'guard_removed' THEN 1 ELSE 0 END), 0)
                       AS guard_removed,
                     COALESCE(SUM(CASE WHEN state = 'scratch_removed' THEN 1 ELSE 0 END), 0)
                       AS scratch_removed,
                     COALESCE(SUM(orphaned), 0) AS orphaned
                   FROM guard_rows
                 ), orphan_page AS (
                   SELECT * FROM guard_rows
                    WHERE orphaned = 1 AND guard_id > ?1
                    ORDER BY guard_id LIMIT ?2
                 )
                 SELECT totals.intent, totals.active, totals.guard_removed,
                        totals.scratch_removed, totals.orphaned,
                        orphan_page.guard_id, orphan_page.file_id,
                        orphan_page.library_id, orphan_page.source_path,
                        orphan_page.recovery_path, orphan_page.state,
                        orphan_page.created_at_ms, orphan_page.updated_at_ms
                   FROM totals LEFT JOIN orphan_page ON 1 = 1
                  ORDER BY orphan_page.guard_id",
            )?;
            let mut rows = statement.query(params![after_guard_id, limit])?;
            let mut summary = None;
            let mut orphans = Vec::new();
            while let Some(row) = rows.next()? {
                let current = DvRecoveryGuardSummary {
                    intent: row.get(0)?,
                    active: row.get(1)?,
                    guard_removed: row.get(2)?,
                    scratch_removed: row.get(3)?,
                    orphaned: row.get(4)?,
                };
                if let Some(existing) = summary {
                    debug_assert_eq!(existing, current);
                } else {
                    summary = Some(current);
                }
                if row.get::<_, Option<String>>(5)?.is_some() {
                    orphans.push(guard_from_row_at(row, 5)?);
                }
            }
            Ok(DvRecoveryGuardSnapshot {
                summary: summary.ok_or_else(|| {
                    StoreError::Database("missing recovery guard snapshot row".to_owned())
                })?,
                orphans,
            })
        })
        .await
    }

    async fn dv_conversion_progress(
        &self,
        library_id: Option<i64>,
    ) -> Result<DvConversionProgress, StoreError> {
        self.with_read(move |conn| {
            Ok(conn.query_row(
                "SELECT
                   COALESCE(SUM(CASE WHEN LOWER(f.container) = 'mkv'
                                          AND f.dv_profile = 7
                                          AND f.dv_bl_compat_id IN (1, 6)
                                          AND f.dv_el_present = 1
                                          AND f.dv_rpu_present = 1 AND COALESCE(instr(f.probe_json, 'plurx_dv_layers_v1'), 0) = 0
                                     THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'queued' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'running' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'verified' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'committed' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'failed' THEN 1 ELSE 0 END), 0)
                 FROM files f
                 JOIN items i ON i.id = f.item_id
                 LEFT JOIN dv_conversions d ON d.file_id = f.id
                 WHERE ?1 IS NULL OR i.library_id = ?1",
                [library_id],
                |row| {
                    Ok(DvConversionProgress {
                        eligible: row.get(0)?,
                        queued: row.get(1)?,
                        running: row.get(2)?,
                        verified: row.get(3)?,
                        committed: row.get(4)?,
                        failed: row.get(5)?,
                    })
                },
            )?)
        })
        .await
    }

    async fn dv_conversion_progress_snapshot(
        &self,
    ) -> Result<DvConversionProgressSnapshot, StoreError> {
        self.with_read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT l.id,
                   COALESCE(SUM(CASE WHEN LOWER(f.container) = 'mkv'
                                          AND f.dv_profile = 7
                                          AND f.dv_bl_compat_id IN (1, 6)
                                          AND f.dv_el_present = 1
                                          AND f.dv_rpu_present = 1 AND COALESCE(instr(f.probe_json, 'plurx_dv_layers_v1'), 0) = 0
                                     THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'queued' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'running' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'verified' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'committed' THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(CASE WHEN d.state = 'failed' THEN 1 ELSE 0 END), 0)
                 FROM libraries l
                 LEFT JOIN items i ON i.library_id = l.id
                 LEFT JOIN files f ON f.item_id = i.id
                 LEFT JOIN dv_conversions d ON d.file_id = f.id
                 GROUP BY l.id ORDER BY l.id",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    DvConversionProgress {
                        eligible: row.get(1)?,
                        queued: row.get(2)?,
                        running: row.get(3)?,
                        verified: row.get(4)?,
                        committed: row.get(5)?,
                        failed: row.get(6)?,
                    },
                ))
            })?;
            let by_library = rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
            Ok(DvConversionProgressSnapshot::from_libraries(by_library))
        })
        .await
    }

    async fn set_library_dv_conversion_mode(
        &self,
        library_id: i64,
        mode: DvConversionMode,
    ) -> Result<bool, StoreError> {
        let library_key = library_id.to_string();
        let path = format!("$.\"{library_id}\"");
        let mode = mode.as_str().to_owned();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "INSERT INTO settings (key, value, updated_at)
                 SELECT ?1,
                        CASE WHEN ?3 = 'off' THEN '{}'
                             ELSE json_object(?2, ?3) END,
                        unixepoch()
                   FROM libraries WHERE id = ?4
                 ON CONFLICT(key) DO UPDATE SET
                   value = CASE WHEN ?3 = 'off'
                     THEN json_remove(
                       CASE WHEN json_valid(settings.value)
                             THEN CASE WHEN json_type(settings.value) = 'object'
                                       THEN settings.value ELSE '{}' END
                             ELSE '{}' END,
                       ?5)
                     ELSE json_set(
                       CASE WHEN json_valid(settings.value)
                             THEN CASE WHEN json_type(settings.value) = 'object'
                                       THEN settings.value ELSE '{}' END
                             ELSE '{}' END,
                       ?5, ?3)
                   END,
                   updated_at = excluded.updated_at",
                params![
                    keys::LIBRARY_DV_DISK_CONVERT,
                    library_key,
                    mode,
                    library_id,
                    path
                ],
            )? == 1)
        })
        .await
    }

    async fn begin_dv_recovery_guard(
        &self,
        file_id: i64,
        guard_id: &str,
        recovery_path: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        validate_recovery_guard_identity(guard_id, recovery_path)?;
        let guard_id = guard_id.to_owned();
        let recovery_path = recovery_path.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO dv_recovery_guards
                   (guard_id, file_id, library_id, source_path, recovery_path,
                    state, created_at_ms, updated_at_ms)
                 SELECT ?2, d.file_id, i.library_id, f.path, ?3,
                        'intent', ?4, ?4
                   FROM dv_conversions d
                   JOIN files f ON f.id = d.file_id
                   JOIN items i ON i.id = f.item_id
                  WHERE d.file_id = ?1 AND d.state = 'verified'
                    AND (d.recovery_guard_id IS NULL OR d.recovery_guard_id = ?2)
                 ON CONFLICT(guard_id) DO NOTHING",
                params![file_id, guard_id, recovery_path, now_ms],
            )?;
            let linked = tx.execute(
                "UPDATE dv_conversions AS d SET recovery_guard_id = ?2
                  WHERE d.file_id = ?1 AND d.state = 'verified'
                    AND (d.recovery_guard_id IS NULL OR d.recovery_guard_id = ?2)
                    AND EXISTS (
                      SELECT 1 FROM dv_recovery_guards g
                      JOIN files f ON f.id = d.file_id
                      JOIN items i ON i.id = f.item_id
                      WHERE g.guard_id = ?2 AND g.file_id = d.file_id
                        AND g.library_id = i.library_id
                        AND g.source_path = f.path AND g.recovery_path = ?3
                        AND g.state = 'intent')",
                params![file_id, guard_id, recovery_path],
            )?;
            if linked != 1 {
                return Ok(false);
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    async fn mark_dv_conversion_running(
        &self,
        file_id: i64,
        bytes_before: i64,
    ) -> Result<bool, StoreError> {
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'running', bytes_before = ?2, bytes_after = NULL,
                        error = NULL, finished_at_ms = NULL
                  WHERE file_id = ?1 AND state IN ('queued', 'running')",
                params![file_id, bytes_before],
            )? == 1)
        })
        .await
    }

    async fn mark_dv_conversion_verified(
        &self,
        file_id: i64,
        el_type: Option<&str>,
        bytes_after: i64,
    ) -> Result<bool, StoreError> {
        if !matches!(el_type, None | Some("mel" | "fel")) {
            return Err(StoreError::Task(
                "Dolby Vision enhancement-layer type must be mel, fel, or unknown".to_owned(),
            ));
        }
        let el_type = el_type.map(str::to_owned);
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'verified', el_type = ?2, bytes_after = ?3, error = NULL
                  WHERE file_id = ?1 AND state = 'running'",
                params![file_id, el_type, bytes_after],
            )? == 1)
        })
        .await
    }

    async fn mark_dv_conversion_committed(
        &self,
        file_id: i64,
        original_path: Option<&str>,
        bytes_after: i64,
        finished_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let Some(original_path) = original_path.map(str::to_owned) else {
            return Err(StoreError::Task(
                "a guardless committed Dolby Vision conversion requires a retained original path"
                    .to_owned(),
            ));
        };
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'committed', original_path = ?2, bytes_after = ?3,
                        error = CASE WHEN error = ?5 THEN error END, finished_at_ms = ?4
                  WHERE file_id = ?1 AND state = 'verified'
                    AND recovery_guard_id IS NULL",
                params![
                    file_id,
                    original_path,
                    bytes_after,
                    finished_at_ms,
                    DV_ORIGINAL_KEPT_ANYWAY
                ],
            )? == 1)
        })
        .await
    }

    async fn mark_dv_conversion_committed_with_guard(
        &self,
        file_id: i64,
        guard_id: &str,
        bytes_after: i64,
        finished_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let already_committed = tx
                .query_row(
                    "SELECT 1 FROM dv_conversions d
                     JOIN dv_recovery_guards g ON g.guard_id = d.recovery_guard_id
                     JOIN files f ON f.id = d.file_id
                     JOIN items i ON i.id = f.item_id
                     WHERE d.file_id = ?1 AND d.state = 'committed'
                       AND d.original_path IS NULL AND d.recovery_guard_id = ?2
                       AND d.bytes_after = ?3 AND d.finished_at_ms = ?4
                       AND g.file_id = d.file_id
                       AND g.library_id = i.library_id
                       AND g.source_path = f.path
                       AND g.state = 'active'",
                    params![file_id, guard_id, bytes_after, finished_at_ms],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if already_committed {
                tx.commit()?;
                return Ok(true);
            }
            let committed = tx.execute(
                "UPDATE dv_conversions
                    SET state = 'committed', original_path = NULL, bytes_after = ?3,
                        error = NULL, finished_at_ms = ?4
                  WHERE file_id = ?1 AND state = 'verified' AND recovery_guard_id = ?2
                    AND EXISTS (
                      SELECT 1
                        FROM dv_recovery_guards g
                        JOIN files f ON f.id = ?1
                        JOIN items i ON i.id = f.item_id
                       WHERE g.guard_id = ?2 AND g.file_id = ?1
                         AND g.library_id = i.library_id
                         AND g.source_path = f.path
                         AND g.state = 'intent')",
                params![file_id, guard_id, bytes_after, finished_at_ms],
            )?;
            if committed != 1 {
                return Ok(false);
            }
            let activated = tx.execute(
                "UPDATE dv_recovery_guards AS g
                    SET state = 'active', updated_at_ms = ?4
                  WHERE g.guard_id = ?2 AND g.file_id = ?1 AND g.state = 'intent'
                    AND EXISTS (
                      SELECT 1
                        FROM dv_conversions d
                        JOIN files f ON f.id = d.file_id
                        JOIN items i ON i.id = f.item_id
                       WHERE d.file_id = ?1 AND d.recovery_guard_id = ?2
                         AND d.state = 'committed' AND d.original_path IS NULL
                         AND d.bytes_after = ?3 AND d.finished_at_ms = ?4
                         AND g.library_id = i.library_id
                         AND g.source_path = f.path)",
                params![file_id, guard_id, bytes_after, finished_at_ms],
            )?;
            if activated != 1 {
                return Err(StoreError::Database(
                    "Dolby Vision recovery guard activation lost its intent row".to_owned(),
                ));
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    async fn advance_dv_recovery_guard(
        &self,
        guard_id: &str,
        expected: DvRecoveryGuardState,
        next: DvRecoveryGuardState,
        updated_at_ms: i64,
    ) -> Result<bool, StoreError> {
        if !expected.permits_cleanup_transition(next) {
            return Err(StoreError::Task(format!(
                "invalid Dolby Vision recovery guard transition {} -> {}",
                expected.as_str(),
                next.as_str()
            )));
        }
        let guard_id = guard_id.to_owned();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE dv_recovery_guards SET state = ?3, updated_at_ms = ?4
                  WHERE guard_id = ?1 AND state IN (?2, ?3)
                    AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                    WHERE d.recovery_guard_id = ?1)",
                params![guard_id, expected.as_str(), next.as_str(), updated_at_ms],
            )? == 1)
        })
        .await
    }

    async fn delete_dv_recovery_guard(&self, guard_id: &str) -> Result<bool, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "DELETE FROM dv_recovery_guards
                  WHERE guard_id = ?1 AND state = 'scratch_removed'
                    AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                    WHERE d.recovery_guard_id = ?1)",
                [guard_id],
            )? == 1)
        })
        .await
    }

    async fn dv_lost_conversions(
        &self,
        after: (i64, &str),
        limit: i64,
        only_problems: bool,
    ) -> Result<Vec<DvLostConversion>, StoreError> {
        page(self, after, limit, only_problems).await
    }

    async fn settle_dv_lost_conversion(
        &self,
        file_id: i64,
        source_path: &str,
        problem: Option<&str>,
    ) -> Result<bool, StoreError> {
        let (path, problem) = (source_path.to_owned(), held_reason(problem));
        self.with_conn(move |conn| settle_lost(conn, file_id, &path, problem.as_deref()))
            .await
    }

    async fn retire_dv_recovery_guard_intent(
        &self,
        file_id: i64,
        guard_id: &str,
    ) -> Result<bool, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let retired = retire_guard_intent(&tx, file_id, &guard_id)?;
            tx.commit()?;
            Ok(retired)
        })
        .await
    }

    async fn note_dv_conversion_held(
        &self,
        file_id: i64,
        reason: Option<&str>,
    ) -> Result<bool, StoreError> {
        let reason = held_reason(reason);
        self.with_conn(move |conn| note_held(conn, file_id, reason.as_deref()))
            .await
    }

    async fn mark_dv_conversion_failed(
        &self,
        file_id: i64,
        error: &str,
        finished_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let error = error.chars().take(4096).collect::<String>();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'failed', error = ?2, finished_at_ms = ?3,
                        recovery_guard_id = NULL
                  WHERE file_id = ?1 AND state != 'committed'",
                params![file_id, error, finished_at_ms],
            )? == 1)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::domain::{
        DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };
    use crate::store::{LibraryStore, MediaStore};

    async fn p7_file(store: &SqliteStore, name: &str, compat_id: i64) -> (i64, i64) {
        let library = store
            .create_library(&NewLibrary {
                name: name.to_owned(),
                kind: LibraryKind::Movies,
                paths: vec![PathBuf::from(format!("/{name}"))],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: name.to_owned(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file = store
            .upsert_file(
                item,
                &format!("/{name}/{name}.mkv"),
                80_000,
                7,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(7),
                        level: Some(6),
                        bl_compat_id: Some(compat_id),
                        el_present: Some(true),
                        rpu_present: Some(true),
                        in_band_only: false,
                    },
                    raw_json: Some("{}".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        store
            .set_library_dv_conversion_mode(library.id, DvConversionMode::Manual)
            .await
            .expect("enable manual conversion");
        (library.id, file)
    }

    #[tokio::test]
    async fn ledger_enforces_eligibility_transitions_and_committed_terminal_state() {
        let store = SqliteStore::open_in_memory().expect("store");
        let (library_id, file_id) = p7_file(&store, "HDR10", 6).await;
        let (_, hlg_file_id) = p7_file(&store, "HLG", 4).await;

        assert!(matches!(
            store
                .queue_dv_conversion(hlg_file_id, 10)
                .await
                .expect("reject HLG"),
            QueueDvConversionOutcome::Ineligible(_)
        ));
        assert!(matches!(
            store.queue_dv_conversion(file_id, 11).await.expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
        assert!(store
            .mark_dv_conversion_running(file_id, 80_000)
            .await
            .expect("running"));
        assert!(store
            .mark_dv_conversion_verified(file_id, Some("fel"), 60_000)
            .await
            .expect("verified"));
        assert!(store
            .mark_dv_conversion_committed(file_id, Some("/HDR10/HDR10.mkv.p7.orig"), 60_000, 12,)
            .await
            .expect("committed"));

        let row = store
            .dv_conversion(file_id)
            .await
            .expect("row")
            .expect("conversion");
        assert_eq!(row.state, DvConversionState::Committed);
        assert_eq!(row.el_type.as_deref(), Some("fel"));
        assert_eq!(row.bytes_before, Some(80_000));
        assert_eq!(row.bytes_after, Some(60_000));
        assert!(matches!(
            store
                .queue_dv_conversion(file_id, 13)
                .await
                .expect("terminal queue"),
            QueueDvConversionOutcome::AlreadyCommitted(_)
        ));
        assert!(!store
            .mark_dv_conversion_failed(file_id, "late stale worker", 14)
            .await
            .expect("terminal failure refused"));

        let progress = store
            .dv_conversion_progress(Some(library_id))
            .await
            .expect("progress");
        assert_eq!(progress.eligible, 1);
        assert_eq!(progress.committed, 1);
    }

    #[tokio::test]
    async fn guarded_commit_refuses_a_mismatched_raw_guard_without_partial_commit() {
        let store = SqliteStore::open_in_memory().expect("store");
        let (_, file_id) = p7_file(&store, "GuardMismatch", 6).await;
        assert!(matches!(
            store.queue_dv_conversion(file_id, 1).await.expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
        assert!(store
            .mark_dv_conversion_running(file_id, 80_000)
            .await
            .expect("running"));
        assert!(store
            .mark_dv_conversion_verified(file_id, Some("fel"), 60_000)
            .await
            .expect("verified"));
        assert!(store
            .begin_dv_recovery_guard(
                file_id,
                "mismatched-guard",
                "/GuardMismatch/.plurx-recovery.mkv",
                2,
            )
            .await
            .expect("begin guard"));
        store
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE dv_recovery_guards
                        SET source_path = '/wrong/source.mkv'
                      WHERE guard_id = 'mismatched-guard'",
                    [],
                )?;
                Ok(())
            })
            .await
            .expect("raw-seed mismatched guard");

        assert!(!store
            .mark_dv_conversion_committed_with_guard(file_id, "mismatched-guard", 60_000, 3)
            .await
            .expect("refuse mismatched guard"));
        let conversion = store
            .dv_conversion(file_id)
            .await
            .expect("read conversion")
            .expect("conversion");
        assert_eq!(conversion.state, DvConversionState::Verified);
        assert_eq!(
            conversion.recovery_guard.expect("linked guard").state,
            DvRecoveryGuardState::Intent
        );
    }

    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn sqlite_v90_provenance_upgrade_recovers_an_interrupted_version_stamp() {
        let dir = tempfile::tempdir().expect("create migration directory");
        let path = dir.path().join("v89.db");
        let connection = rusqlite::Connection::open(&path).expect("open predecessor fixture");
        SqliteStore::apply_migrations_for_test(&connection, 89).expect("create v89 schema");
        connection
            .execute_batch(crate::store::dv_conversion::DV_REQUEST_PROVENANCE_COLUMN)
            .expect("apply v90 DDL without stamp");
        // Reproduce the crash after DDL commits but before user_version advances.
        drop(connection);
        drop(SqliteStore::open(&path).expect("resume v90 after interrupted stamp"));
        let connection = rusqlite::Connection::open(&path).expect("inspect migrated database");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read schema version");
        assert_eq!(version, crate::store::SQLITE_SCHEMA_VERSION);
        assert!(
            SqliteStore::dv_request_provenance_column_exists(&connection)
                .expect("inspect provenance column shape")
        );
    }

    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn sqlite_v42_fixture_migrates_conversion_and_guard_ledgers_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("v42.db");
        let connection = rusqlite::Connection::open(&path).expect("fixture");
        SqliteStore::apply_migrations_for_test(
            &connection,
            // v42 exactly. Derived from head, this silently became v43 the
            // moment another migration landed, and the step the test is named
            // for stopped being covered.
            42,
        )
        .expect("v42 schema");
        drop(connection);

        let _store = SqliteStore::open(&path).expect("migrate v42");
        let connection = rusqlite::Connection::open(&path).expect("inspect");
        let tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                  WHERE type = 'table' AND name = 'dv_conversions'",
                [],
                |row| row.get(0),
            )
            .expect("table count");
        assert_eq!(tables, 1);
        let guards: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                  WHERE type = 'table' AND name = 'dv_recovery_guards'",
                [],
                |row| row.get(0),
            )
            .expect("guard table count");
        assert_eq!(guards, 1);
        let columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('dv_conversions')",
                [],
                |row| row.get(0),
            )
            .expect("conversion columns");
        assert_eq!(columns, 11);
    }

    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn sqlite_v43_guard_migration_rejects_a_malformed_preexisting_ledger() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("v43-malformed-guard.db");
        let connection = rusqlite::Connection::open(&path).expect("fixture");
        // v43 exactly: the version before the guard ledger this test is about.
        // Deriving it from the current head made it drift the moment another
        // migration landed on top — which it has, twice, since.
        SqliteStore::apply_migrations_for_test(&connection, 43).expect("v43 schema");
        connection
            .execute_batch(
                "CREATE TABLE dv_recovery_guards (
                    guard_id TEXT PRIMARY KEY,
                    state TEXT NOT NULL
                 ) STRICT;",
            )
            .expect("malformed guard ledger");
        drop(connection);

        let error = match SqliteStore::open(&path) {
            Ok(_) => panic!("malformed v44 guard ledger must refuse"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("already exists"), "{error}");
        let connection = rusqlite::Connection::open(&path).expect("inspect refused fixture");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("schema version");
        // The refusal leaves the database exactly where it was: still v43.
        assert_eq!(version, 43);
        let columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('dv_conversions')",
                [],
                |row| row.get(0),
            )
            .expect("rolled-back conversion columns");
        assert_eq!(columns, 9);
        connection
            .execute("DROP TABLE dv_recovery_guards", [])
            .expect("remove malformed guard ledger");
        drop(connection);

        let _store = SqliteStore::open(&path).expect("retry exact v44 migration");
    }

    #[cfg(feature = "hiqlite-store")]
    #[tokio::test]
    async fn sqlite_v43_guard_migration_refuses_an_unrecoverable_committed_claim() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("v43-unrecoverable-commit.db");
        let store = SqliteStore::open(&path).expect("current store");
        let (_, file_id) = p7_file(&store, "Unrecoverable", 6).await;
        assert!(matches!(
            store.queue_dv_conversion(file_id, 1).await.expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
        assert!(store
            .mark_dv_conversion_running(file_id, 80_000)
            .await
            .expect("running"));
        assert!(store
            .mark_dv_conversion_verified(file_id, Some("fel"), 60_000)
            .await
            .expect("verified"));
        assert!(store
            .mark_dv_conversion_committed(
                file_id,
                Some("/Unrecoverable/Unrecoverable.mkv.p7.orig"),
                60_000,
                2,
            )
            .await
            .expect("recoverable current commit"));
        drop(store);

        let connection = rusqlite::Connection::open(&path).expect("downgrade fixture");
        crate::queue_fixture::remove_jellyfin_compatibility_schema(&connection);
        crate::queue_fixture::remove_common_queue_schema(&connection);
        // v43 predates the session columns and queue tables that the
        // post-migration extensions guard; the reopen reinstalls them.
        crate::queue_fixture::remove_empty_post_migration_extensions(&connection);
        connection
            .execute_batch(
                "DROP TRIGGER IF EXISTS playback_settings_insert;
             DROP TRIGGER IF EXISTS playback_settings_update;
             DROP TRIGGER IF EXISTS playback_settings_delete;
             DROP TRIGGER IF EXISTS playback_input_keys_r1_insert;
             DROP TRIGGER IF EXISTS playback_input_keys_r1_update;
             DROP TRIGGER IF EXISTS playback_input_keys_r1_delete;
             DROP TABLE IF EXISTS playback_input_keys_schema;
             DROP TABLE IF EXISTS playback_input_generation;
             ",
            )
            .expect("remove v91 planning generation");
        connection
            .execute_batch(
                "DROP TABLE IF EXISTS continuous_quality_ledgers;
                 DROP TABLE IF EXISTS quality_preparation_owners;
                 DROP TABLE IF EXISTS quality_cancellation_receipts;
                 ",
            )
            .expect("remove v102 cancellation and v103 continuous dependencies");
        connection
            .execute_batch(
                // Everything v44 and later built has to go, or the replayed
                // migration meets its own leftovers instead of a v43 database:
                // v44's recovery guards, v45's negative index, v46's attempt
                // history, v47's request identity, v48's desired-selection
                // row, v49's pointer fence, v50's terminal-identity index,
                // v51's drain deadline, v52's producer-recovery ledger, v53's
                // recovery epoch, and v54's offline recovery fences.
                //
                // Leaving a *column* behind makes the replay fail outright on
                // an `ADD COLUMN` against a table that already has it.
                // Leaving a *table* behind is silent, because those steps are
                // `CREATE TABLE IF NOT EXISTS`: the fixture would keep a v50
                // table while calling itself v43 and nothing would say so. The
                // count assertion below is the only thing that catches that,
                // which is why it is maintained by hand.
                //
                // Newest first, because winding backwards by hand has an
                // ordering the forward path never needs. The fence triggers in
                // particular have to go before the table they name: once
                // `media_playback_desired` is dropped, any write to
                // `media_playback_pointers` fails with "no such table" rather
                // than with anything about this fixture.
                // v95 and v97 replace background-prefixed triggers, already
                // removed by the shared queue helper above.
                "DROP TABLE IF EXISTS candidate_recovery;
             DROP TABLE IF EXISTS candidate_link_priors;
             ALTER TABLE network_priors DROP COLUMN link_starved_at_ms;
             ALTER TABLE network_priors DROP COLUMN link_worst_rung_height;
             ALTER TABLE offline_packages DROP COLUMN audio_recipe;
             DROP TRIGGER IF EXISTS live_tv_capture_revision_update;
             DROP TRIGGER IF EXISTS live_tv_capture_revision_delete;
             DROP TABLE IF EXISTS live_tv_resource_records;
             DROP TABLE IF EXISTS live_tv_resource_revision;
             DROP TRIGGER IF EXISTS cache_publication_generation_guard;
                 DROP TRIGGER IF EXISTS subtitle_source_repair_epochs_advance;
                 DROP TRIGGER IF EXISTS subtitle_source_repair_epochs_delete_source;
                 DROP TRIGGER IF EXISTS subtitle_source_repair_epochs_supersede_source;
                 DROP TABLE IF EXISTS subtitle_source_repair_epochs;
                 DROP TRIGGER IF EXISTS subtitle_source_publications_delete_source;
                 DROP TRIGGER IF EXISTS subtitle_source_publications_supersede_source;
                 DROP TABLE IF EXISTS subtitle_source_publications;
                 DROP INDEX IF EXISTS analysis_requests_result_target_force;
                 DROP INDEX IF EXISTS analysis_requests_one_active_forced_fragment_successor;
                 DROP INDEX IF EXISTS analysis_requests_one_active_forced_skip_successor;
                 DROP INDEX IF EXISTS analysis_requests_one_active_source;
                 DROP TRIGGER IF EXISTS analysis_index_repairs_delete_source;
                 DROP TABLE IF EXISTS analysis_index_repairs;
                 DROP TABLE IF EXISTS file_grants;
                 DROP TRIGGER IF EXISTS classification_source_changed;
                 DROP TRIGGER IF EXISTS classification_au;
                 DROP TRIGGER IF EXISTS classification_ad;
                 DROP TRIGGER IF EXISTS classification_ai;
                 DROP TABLE IF EXISTS classification_fts;
                 DROP TABLE IF EXISTS media_classifications;
                 DROP TABLE IF EXISTS dvr_attention_acks;
                 DROP TABLE IF EXISTS dvr_events;
                 DROP TABLE IF EXISTS dvr_event_heads;
                 DROP TABLE IF EXISTS library_channel_subject_decisions;
                 DROP TABLE IF EXISTS library_channel_subject_jobs;
                 DROP TABLE IF EXISTS dvr_reminders;
                 DROP TABLE IF EXISTS dvr_recordings;
                 DROP TABLE IF EXISTS dvr_rules;
                 DROP TRIGGER IF EXISTS offline_claim_lifecycle_guard;
                 DROP TRIGGER IF EXISTS offline_recovery_guard;
                 DROP TRIGGER IF EXISTS library_channel_session_recipes_request_delete;
                 DROP TABLE IF EXISTS library_channel_session_recipes;
                 DROP TABLE IF EXISTS library_channel_requests;
                 DROP TABLE IF EXISTS library_channel_favourites;
                 DROP TABLE IF EXISTS library_channel_entries;
                 DROP TABLE IF EXISTS library_channel_generations;
                 DROP TABLE IF EXISTS library_channels;
                 ALTER TABLE transcode_cache_locations DROP COLUMN publication_generation;
                 ALTER TABLE offline_packages DROP COLUMN alternate_recipe_hash;
                 ALTER TABLE offline_packages DROP COLUMN decoder_recovery_state;
                 ALTER TABLE offline_packages DROP COLUMN claim_generation;
                 ALTER TABLE media_sessions DROP COLUMN recovery_epoch;
                 DROP TABLE IF EXISTS media_session_producer_recovery;
                 DROP TRIGGER IF EXISTS media_sessions_drain_ownership_fence_au;
                 ALTER TABLE media_sessions DROP COLUMN drain_deadline_ms;
                 DROP TRIGGER IF EXISTS media_playback_pointers_desired_fence_ai;
                 DROP TRIGGER IF EXISTS media_playback_pointers_desired_fence_au;
                 ALTER TABLE media_playback_pointers DROP COLUMN desired_revision;
                 DROP TABLE IF EXISTS media_playback_desired;
                 DROP INDEX dv_conversions_recovery_guard;
                 DROP INDEX IF EXISTS analysis_requests_terminal_identity;
                 DROP TABLE dv_recovery_guards;
                 DROP TABLE IF EXISTS fragment_index_outcomes;
                 ALTER TABLE dv_conversions DROP COLUMN recovery_guard_id;
                 ALTER TABLE cluster_fragment_index_jobs DROP COLUMN attempt_errors;
                 ALTER TABLE cluster_fragment_index_jobs DROP COLUMN index_diagnostic_json;
                 ALTER TABLE cluster_fragment_index_jobs DROP COLUMN index_retry_deadline_ms;
                 ALTER TABLE analysis_requests DROP COLUMN video_identity;
                 ALTER TABLE files DROP COLUMN downloaded_subtitles;
                 ALTER TABLE files DROP COLUMN luminance_source;
                 ALTER TABLE files DROP COLUMN mastering_max_luminance;
                 ALTER TABLE files DROP COLUMN max_fall;
                 ALTER TABLE files DROP COLUMN max_cll;
                 ALTER TABLE files DROP COLUMN field_order;
                 ALTER TABLE files DROP COLUMN video_codec_tag;
                 -- v66's publication proof. `fragment_indexes` itself is v27,
                 -- so the table stays standing in a v43 database and only the
                 -- column it gained above the guard goes. Leaving it would
                 -- make the replayed v66 `ADD COLUMN` fail outright with
                 -- `duplicate column name`.
                 ALTER TABLE fragment_indexes DROP COLUMN validated_revision;
                 PRAGMA user_version = 43;",
            )
            .expect("construct unrecoverable v43 commit");
        connection
            .execute(
                "UPDATE dv_conversions SET original_path = NULL WHERE file_id = ?1",
                [file_id],
            )
            .expect("remove the only recovery path from the v43 claim");
        drop(connection);

        let error = match SqliteStore::open(&path) {
            Ok(_) => panic!("v43 unrecoverable committed claim must refuse"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains("CHECK constraint failed"),
            "{error}"
        );
        let connection = rusqlite::Connection::open(&path).expect("inspect refused fixture");
        assert_eq!(
            connection
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .expect("schema version"),
            43
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('dv_conversions')",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("conversion columns"),
            9,
            "the refused migration must roll its added column back"
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master
                      WHERE type = 'table' AND name = 'dv_recovery_guards'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("guard table count"),
            0,
            "the refused migration must not leave a partial guard schema"
        );
        connection
            .execute(
                "UPDATE dv_conversions SET original_path = ?1 WHERE file_id = ?2",
                params!["/Unrecoverable/Unrecoverable.mkv.p7.orig", file_id],
            )
            .expect("repair source recovery claim");
        drop(connection);

        let _store = SqliteStore::open(&path).expect("retry repaired v44 migration");
    }

    #[test]
    fn historical_rewind_refuses_translation_data_and_partial_shapes_without_mutation() {
        for scenario in [
            "translation-job",
            "translation-data",
            "translation-shape",
            "managed-data",
            "managed-marker",
            "managed-shape",
        ] {
            let connection = rusqlite::Connection::open_in_memory().expect("fixture");
            SqliteStore::migrate(&connection).expect("current schema");
            match scenario {
                "translation-job" => {
                    connection.execute_batch("INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,not_before_ms,created_at_ms,updated_at_ms,target_node_id) VALUES('fixture-orphan-translation','subtitle_translation_prepare',1,'{\"fixture\":\"preserve\"}','fixture-orphan-translation',0,'cancelled',0,0,0,'fixture-node');").expect("orphaned accepted translation fixture");
                }
                "translation-data" => {
                    connection.execute("INSERT INTO subtitle_translation_capabilities VALUES('node','model',?1,'{}')", ["a".repeat(64)]).expect("retained translation capability");
                }
                "translation-shape" => {
                    connection
                        .execute_batch("DROP TRIGGER subtitle_translation_source_changed;")
                        .expect("partial translation fixture");
                }
                "managed-data" => {
                    connection
                        .execute_batch(
                            "INSERT INTO subtitle_model_receipts VALUES('node','model','{}');",
                        )
                        .expect("retained managed receipt");
                }
                "managed-marker" => {
                    connection
                        .execute_batch("DELETE FROM subtitle_managed_schema;")
                        .expect("missing managed marker");
                }
                "managed-shape" => {
                    connection
                        .execute_batch("DROP TRIGGER subtitle_managed_source_changed;")
                        .expect("partial managed fixture");
                }
                _ => unreachable!(),
            }
            let snapshot = || {
                let version: i64 = connection
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .expect("schema version");
                let objects = connection
                    .prepare("SELECT name,type,sql FROM sqlite_master ORDER BY name,type,sql")
                    .expect("complete schema")
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .expect("schema rows")
                    .collect::<Result<Vec<_>, _>>()
                    .expect("complete schema rows");
                let capabilities = connection.prepare("SELECT node_id,model_id,profile_id,receipt_json FROM subtitle_translation_capabilities ORDER BY node_id,model_id,profile_id").expect("capability snapshot")
                    .query_map([], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?)))
                    .expect("capability rows").collect::<Result<Vec<_>,_>>().expect("complete capability rows");
                let receipts = connection.prepare("SELECT node_id,model_id,receipt_json FROM subtitle_model_receipts ORDER BY node_id,model_id").expect("receipt snapshot")
                    .query_map([], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?)))
                    .expect("receipt rows").collect::<Result<Vec<_>,_>>().expect("complete receipt rows");
                let jobs = connection.prepare("SELECT json_array(id,kind,payload_version,payload_json,dedupe_key,priority,state,target_node_id,owner_node_id,owner_boot_id,claim_id,fence,revision,lease_expires_ms,failure_policy,failed_attempts,attempt_limit,retry_deadline_ms,attempt_errors,index_diagnostic_json,yield_count,abandoned_count,not_before_ms,checkpoint_json,result_ref,last_error_code,created_at_ms,updated_at_ms) FROM background_jobs ORDER BY id").expect("background job snapshot")
                    .query_map([], |row| row.get::<_,String>(0)).expect("background job rows").collect::<Result<Vec<_>,_>>().expect("complete background job rows");
                let markers = connection.prepare("SELECT 'translation',singleton,version FROM subtitle_translation_schema UNION ALL SELECT 'managed',singleton,version FROM subtitle_managed_schema ORDER BY 1,2,3").expect("independent marker snapshot")
                    .query_map([], |row| Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?,row.get::<_,i64>(2)?)))
                    .expect("marker rows").collect::<Result<Vec<_>,_>>().expect("complete independent marker rows");
                (version, objects, capabilities, receipts, jobs, markers)
            };
            let before = snapshot();
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::queue_fixture::rewind_empty_managed_subtitle_schema(&connection);
                }))
                .is_err(),
                "historical rewind must refuse {scenario}"
            );
            let after = snapshot();
            assert_eq!(
                before, after,
                "refused rewind preserves exact DDL, schema marker and owned row payloads"
            );
            if scenario == "translation-data" {
                let retained: i64 = connection
                    .query_row(
                        "SELECT count(*) FROM subtitle_translation_capabilities",
                        [],
                        |row| row.get(0),
                    )
                    .expect("retained capability");
                assert_eq!(retained, 1);
            }
            if scenario == "managed-data" {
                let retained: i64 = connection
                    .query_row("SELECT count(*) FROM subtitle_model_receipts", [], |row| {
                        row.get(0)
                    })
                    .expect("retained managed receipt");
                assert_eq!(retained, 1);
            }
        }
    }

    /// The downgrade fixture above has to undo every migration *after* the
    /// guard, including v89's preparation history index.
    ///
    /// The fixture is built by opening at the current version — the committed
    /// claim it needs can only be written through the store's own API — and
    /// then winding `user_version` back to 43. Everything the later migrations
    /// created is still standing at that point, so each one has to be dropped
    /// by hand or the reopen replays its `CREATE` against a database that
    /// already has it.
    ///
    /// `DROP TABLE IF EXISTS` makes the fixture idempotent, not complete: it
    /// keeps the *existing* drop harmless, and says nothing about the next
    /// table. That is precisely how this broke — v45 was appended, the fixture
    /// was not extended, and the failure landed on a guard test in a file the
    /// change never touched.
    ///
    /// Each entry names whatever that migration added, which is not always a
    /// table: v49 and v51 add a column and a trigger, and a column has to be
    /// dropped after the triggers that read it or SQLite refuses.
    ///
    /// So the count is asserted rather than the drops derived. Deriving them
    /// would mean working out which objects a migration created and how to
    /// undo them, which is a down-migration this store deliberately does not
    /// have. This fails on the commit that appends the migration, and names
    /// what to do about it there.
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn the_downgrade_fixture_undoes_every_migration_after_the_guard() {
        const GUARD_SCHEMA_VERSION: i64 = 44;
        const DROPPED_BY_THE_FIXTURE: &[&str] = &[
            "fragment_index_outcomes",
            "attempt_errors",
            "video_identity",
            "media_playback_desired",
            "desired_revision",
            "analysis_requests_terminal_identity",
            "drain_deadline_ms",
            "media_session_producer_recovery",
            // Not the bare column name: `recovery_epoch` is also a column of
            // v51's ledger table, so the guard's "some migration after the
            // guard creates this" check would pass for it whether or not v52
            // existed. The `ADD COLUMN` text belongs to v52 alone.
            "ADD COLUMN recovery_epoch",
            "ADD COLUMN claim_generation",
            "CREATE TABLE IF NOT EXISTS library_channels",
            "CREATE INDEX IF NOT EXISTS library_channels_build_state",
            // v57's three DVR tables. Both fixtures drop all three; naming the
            // recordings table here is enough to identify the migration,
            // because it is the only one that creates it.
            "CREATE TABLE IF NOT EXISTS dvr_recordings",
            "CREATE TABLE IF NOT EXISTS library_channel_subject_jobs",
            "CREATE TABLE IF NOT EXISTS dvr_event_heads",
            "ADD COLUMN video_codec_tag",
            "CREATE TABLE IF NOT EXISTS media_classifications",
            "CREATE TABLE IF NOT EXISTS file_grants",
            "CREATE TABLE analysis_index_repairs",
            "ADD COLUMN typed_code",
            // v64's field order. Like `video_codec_tag` it is an additive
            // `files` column, so both fixtures drop it or the replay meets its
            // own column and fails with `duplicate column name`.
            "ADD COLUMN field_order",
            // v65's four luminance columns, appended by the tone-map work. One
            // migration, so one entry: `max_cll` names it uniquely, exactly as
            // `dvr_recordings` names v57's three tables. The fixture drops all
            // four, newest first, because a replay would otherwise meet its own
            // column.
            "ADD COLUMN max_cll",
            // v66's publication proof, an additive `fragment_indexes` column
            // rather than a `files` one. The two fixtures undo it differently:
            // the v43 fixture drops the column, because that table is v27 and
            // survives its wind-back, while the v14 fixture drops the whole
            // table and takes the column with it.
            "ADD COLUMN validated_revision",
            "ADD COLUMN downloaded_subtitles",
            // v67 rebuilds the request table and adds the subtitle-source
            // publication and durable repair ledgers. Both tables and their
            // triggers are dropped by the fixtures above.
            "CREATE TABLE IF NOT EXISTS subtitle_source_repair_epochs",
            // v70's K-05 M5 read indexes. Nothing to drop: every statement is
            // `CREATE INDEX IF NOT EXISTS` on v2's `items`, so the replay after
            // either wind-back finds them standing and does nothing.
            "CREATE INDEX IF NOT EXISTS idx_items_top_level_title",
            // v71 queue objects are removed before older domain columns.
            "CREATE TABLE IF NOT EXISTS background_jobs",
            "CREATE TABLE IF NOT EXISTS background_job_domain_leases",
            "CREATE TABLE IF NOT EXISTS background_library_requests",
            "CREATE TABLE IF NOT EXISTS background_storage_domains",
            "CREATE TABLE IF NOT EXISTS background_provider_budgets",
            // v76 adds only background-prefixed triggers, removed by the same fixture helper.
            "CREATE TRIGGER IF NOT EXISTS background_subtitle_claimed",
            "CREATE TABLE IF NOT EXISTS background_artwork_locations",
            "CREATE TABLE IF NOT EXISTS background_transcode_artifacts",
            "CREATE TABLE IF NOT EXISTS background_predictions",
            "CREATE TABLE IF NOT EXISTS background_embeddings",
            "CREATE TRIGGER IF NOT EXISTS background_job_publish_probe_command",
            "CREATE TABLE IF NOT EXISTS background_artifact_repairs",
            // v83 adds the claim ledger and DVR revision triggers; both fixtures drop all four.
            "CREATE TABLE IF NOT EXISTS live_tv_resource_records",
            // v84 replaces a background-prefixed trigger. Both fixtures call
            // remove_common_queue_schema before dropping older domain columns.
            "DROP TRIGGER IF EXISTS background_subtitle_settled",
            // v85 replaces the enqueue and upkeep triggers under their own
            // names; remove_common_queue_schema drops every background_* object.
            "DROP TRIGGER IF EXISTS background_job_enqueue_command",
            // v86 replaces the upkeep trigger again (receipt pressure); the
            // same helper removes it.
            "DROP TRIGGER IF EXISTS background_job_maintenance_command",
            // v87 also creates analysis-prefixed source reservations, a view
            // and two triggers. The shared downgrade helper drops them beside
            // the background-prefixed queue objects before either replay.
            "CREATE TABLE IF NOT EXISTS analysis_source_reservations",
            // Both fixtures remove v88's index so replay exercises its creation.
            "CREATE INDEX IF NOT EXISTS analysis_requests_result_target_force",
            // Both fixtures drop background_jobs through the shared helper,
            // which also removes v89's source-scoped preparation index.
            "CREATE INDEX IF NOT EXISTS background_jobs_file_source",
            "ADD COLUMN requested_manually",
            "CREATE TABLE IF NOT EXISTS playback_input_generation",
            // v92's offline audio snapshot, an additive `offline_packages`
            // column: both fixtures drop it or the replay meets its own column.
            "ADD COLUMN audio_recipe",
            // v93's Link pair on the v19 `network_priors` table. The v43
            // fixture drops both columns; the v14 one drops the whole table.
            "ADD COLUMN link_worst_rung_height",
            "CREATE TABLE IF NOT EXISTS candidate_link_priors",
            // v95 and v97 replace background-prefixed triggers; the shared
            // helper drops every background_* object before either replay.
            // Each is named by the trigger only it creates.
            "CREATE TRIGGER IF NOT EXISTS background_job_publish_copy_output_command",
            "CREATE TABLE IF NOT EXISTS candidate_recovery",
            "CREATE TRIGGER IF NOT EXISTS background_job_encoded_output_target",
            // v98–v101 (Jellyfin compatibility): both fixtures call remove_jellyfin_compatibility_schema.
            "CREATE TABLE IF NOT EXISTS jellyfin_entity_ids",
            "CREATE TABLE IF NOT EXISTS jellyfin_login_tokens",
            "CREATE TABLE IF NOT EXISTS jellyfin_plays",
            "ADD COLUMN manual_revision",
            // v102 and v103: continuous quality. Both fixtures drop the three
            // tables (their indexes go with them) before replay.
            "CREATE TABLE IF NOT EXISTS quality_cancellation_receipts",
            "CREATE TABLE IF NOT EXISTS continuous_quality_ledgers",
            // Both fixtures remove later sharing tables before the Jellyfin downgrade.
            "CREATE TABLE sharing_identity",
            "CREATE TABLE sharing_ingress_custody",
            // v106-v110: both historical fixtures remove the Cinema adjunct
            // through the shared helper, including later columns and triggers.
            "CREATE TABLE remote_schema",
            "CREATE TABLE invitation_phones",
            "ADD COLUMN last_revision",
            "CREATE TRIGGER invitation_phone_rebind",
            "CREATE TRIGGER invitation_cleanup_guard",
            // v111: the shared guarded rewind removes the exact empty managed
            // extension and restores its predecessor resource view before replay.
            "CREATE TABLE subtitle_managed_schema",
            // v112: the shared rewind verifies exact shape and refuses all
            // translation data before removing the empty extension.
            "CREATE TABLE subtitle_translation_schema",
            // v113 and v114: the shared rewind verifies exact empty annotation
            // and title-job extensions before removing their objects/markers.
            "CREATE TABLE library_annotations_schema",
            "CREATE TABLE IF NOT EXISTS dv_title_jobs_schema",
            // v115: the same strict empty-extension rewind removes handoffs.
            "CREATE TABLE IF NOT EXISTS playback_handoffs_schema",
            // v116-v119: the guarded current tail removes empty text cues and
            // caption leases first; the exact translation drop plan removes
            // the replacement trigger and continuity children before demands.
            "CREATE TABLE subtitle_text_translation_schema",
            "CREATE TABLE shared_caption_schema",
            "DROP TRIGGER subtitle_translation_mutate",
            "ADD COLUMN continuity_id",
            // v120/v121: managed rewind recognizes the exact coupled v120/v2
            // or v121/v3 view/marker before removing the empty extension;
            // accepted artifact work still refuses and v111 reconstructs v1.
            "CREATE TABLE subtitle_managed_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version=2))",
            "CREATE TABLE subtitle_managed_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version=3))",
            // v122-v124: the shared source fixture validates empty source and
            // dispatch state, removes it, and restores exact managed v3 first.
            "CREATE TABLE IF NOT EXISTS foreground_source_owners",
            "CREATE TABLE subtitle_managed_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version=4))",
            "CREATE TABLE dispatch_turn_ready",
            // v125: the shared queue helper drops every background_* object,
            // the scan request sidecar and its marker among them.
            "CREATE TABLE IF NOT EXISTS background_scan_request_v2_schema",
            // v126: the shared managed rewind recognizes the exact coupled
            // v126/v5 view and marker before removing the empty extension.
            "CREATE TABLE subtitle_managed_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version=5))",
            // v127/v128: the shared coordination fixture validates the empty
            // coordination and v3 copy index tail, removes it, restores the
            // v124 claim reservation trigger, then managed v5 before the rest.
            "CREATE TABLE IF NOT EXISTS analysis_coordination_schema",
            "CREATE TABLE subtitle_managed_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version=6))",
            // v129: the shared queue helper drops every background_* object,
            // the replaced triggers and their marker among them.
            "CREATE TABLE IF NOT EXISTS background_custody_retention_schema",
            // v130: offload's `items.offloaded_at` and its two clearing triggers.
            "ADD COLUMN offloaded_at",
            // v131: storage-domain pending tables, views and marker.
            "CREATE TABLE IF NOT EXISTS background_storage_domain_pending",
            // v132: exact title-v2 triggers and marker are removed by the shared title teardown.
            "INSERT INTO dv_title_jobs_schema VALUES(1,2)",
            // v133: the empty delegation tail is removed after the source
            // lease rewind by the shared title rewind.
            "CREATE TABLE IF NOT EXISTS delegation_schema",
            // v136: the test rewind restores the exact v124 dispatch definitions.
            "DROP TRIGGER dispatch_turn_job",
            // v135: remove the exact empty curation extension before the F+ tail.
            "CREATE TABLE library_curation_schema",
            // v134: the shared title rewind removes the exact empty F+ curve extension.
            "CREATE TABLE IF NOT EXISTS background_dv_refit_schema",
            // v137/v138: the shared curation rewind restores the exact managed
            // v6 view and marker and the original analysis view, first.
            "INSERT INTO subtitle_managed_schema VALUES(1,7)",
            "CREATE TABLE IF NOT EXISTS analysis_source_scope_schema",
            // v139: the shared title rewind restores the exact v2 trigger
            // definitions and marker before removing the authority columns.
            "INSERT INTO dv_title_jobs_schema VALUES(1,3)",
            // v140/v141: the shared source-extension fixture drops the empty
            // lease table and restores the v1 owners and replaced dependents.
            "CREATE TABLE source_leases",
            "UPDATE source_lease_schema SET version=3",
            // v142–v144: the shared title rewind removes the three empty M7
            // tables and the two outcome triggers before rewinding source leases.
            "CREATE TABLE dv_m7_candidate_attempts_v1",
            "CREATE TABLE dv_m7_title_outcomes_v1",
            "CREATE TABLE dv_m7_rate_supersessions_v1",
            // v145/v146 are reversed before the shared source-lease rewind.
            "DROP VIEW dispatch_turn_translation_viewer",
            "DROP TRIGGER subtitle_translation_capture_continuity",
            // v147 restores the predecessor mutation trigger and drops only empty tables.
            "CREATE TABLE subtitle_translation_finish_demands(",
            // v148 replaces two lease definitions removed by the lease rewind.
            "DROP TRIGGER IF EXISTS source_lease_resume_admission;",
            // v149 adds the offline subtitle receipt column stripped above.
            "ALTER TABLE offline_packages ADD COLUMN subtitle_cache_identity",
            // v150 repairs rolling AI settings. The shared rewind removes its bridge.
            "The checked legacy settings bridge is installed by apply_migration_step",
            // v151 adds the Prepare column and its index to the title demand
            // table. The guarded title rewind removes the entire v4 extension.
            "ADD COLUMN prepare_until_ms",
            // The source-tail rewind removes empty access-token tables.
            "CREATE TABLE IF NOT EXISTS access_tokens_schema",
            // v153 replaces background_job_required_resources with the per-job
            // view. The source-tail rewind steps its ordinal back and the lease
            // rewind restores the published view by name.
            "resource.value AS resource_key FROM background_jobs job",
            // v154 adds the apply-path index extension; the source-tail rewind
            // drops its three indexes and marker.
            "CREATE TABLE IF NOT EXISTS apply_indexes_schema",
            // v155 adds the terminal history sweep; the source-tail rewind
            // drops its cursor and marker and restores the v67 trigger.
            "CREATE TABLE IF NOT EXISTS analysis_history_sweep_schema",
            // v156 replaces the F+ publish and prune triggers; the
            // source-tail rewind restores the version-1 triggers and marker.
            "INSERT INTO background_dv_refit_schema VALUES (1, 2)",
            // v157 adds the provisional source proof columns; the source-tail
            // rewind drops them while no local proof exists.
            "ADD COLUMN promoted_sha256",
            // v158 carries the whole retention rule in the history sweep; the
            // source-tail rewind restores the version-1 trigger and marker.
            "INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 2)",
            // v159 adds the Activity later-run indexes; the source-tail
            // rewind drops both.
            "CREATE INDEX IF NOT EXISTS background_jobs_later_run",
            // v160 installs command dispatch. Both historical fixtures use
            // the shared rewind to remove its exact empty catalogue first.
            "CREATE TABLE job_dispatch_schema",
            // v161 adds only the DVR paging index; the fixture drops it before v160.
            "CREATE INDEX dvr_recordings_airing_page",
            // v162 adds the empty native identity table.
            "CREATE TABLE storage_identity",
            // v163 and v164 add only subtitle scheduling indexes; the
            // fixture rewind drops both before the native identity table.
            "CREATE INDEX live_subtitle_translation_operations",
            "CREATE INDEX background_jobs_subtitle_operation",
            // v165 adds only the waiter consumer index; the fixture rewind
            // drops it with the subtitle scheduling indexes.
            "CREATE INDEX background_job_waiters_consumer",
            // v166 adds the empty DV active-area table; the shared rewind
            // drops it before v165.
            "CREATE TABLE dv_active_area",
            // v167 adds the unconfirmed binding and unproved core columns;
            // the source-tail rewind drops them while nothing is unproved.
            "ADD COLUMN unconfirmed",
            // v168 adds only the maintenance indexes; the source-tail rewind
            // drops them first.
            "CREATE INDEX background_job_waiters_retry_due",
            // v169 installs the watch signals. The shared native-identity
            // rewind removes their triggers, indexes, empty counter and
            // columns first.
            "CREATE TABLE IF NOT EXISTS watched_seq",
            // v170 adds the binge-plan tables. The shared watch-signal rewind
            // removes them, their trigger and the outbox columns first.
            "CREATE TABLE IF NOT EXISTS binge_plan_show",
            // v171 replaces three watch-signal triggers and adds the
            // user-delete leave. The shared binge rewind steps it back first.
            "CREATE TRIGGER IF NOT EXISTS watch_signal_user_leave",
            // v172 adds the queued-join table. The shared watch-signal v2
            // rewind steps it back first.
            "CREATE TABLE IF NOT EXISTS binge_join_queued",
            // v173 adds the start intents. The shared binge v2 rewind steps
            // it back first.
            "CREATE TABLE IF NOT EXISTS binge_start_intent",
            // v174 replaces two watch-signal triggers. The shared binge v3
            // rewind steps it back first.
            "INSERT INTO watch_signal_schema(singleton, version) VALUES (1, 3)",
            // v175 adds the history sweep's version 3 rules; the source-tail
            // rewind restores the version-2 trigger and marker.
            "INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 3)",
            // v176 adds the device sign-in requests. The shared history sweep
            // v3 rewind drops them first.
            "CREATE TABLE IF NOT EXISTS device_sign_ins_schema",
            // v177 adds the nearby-prompt opt-ins. The shared device sign-in
            // rewind drops them first.
            "CREATE TABLE IF NOT EXISTS device_sign_in_nearby",
            // v178 adds the empty speech engine receipt tables; the
            // source-tail rewind drops them first.
            "CREATE TABLE subtitle_engine_receipts",
            // v179 adds the reader turn tables and their charge triggers. The
            // shared history sweep v3 rewind drops them before those three.
            "CREATE TABLE reader_turn_wants",
            // v180 adds the queue upkeep command. The shared history sweep v3
            // rewind drops it after the lost conversions.
            "CREATE TABLE queue_upkeep_commands",
            // v181 adds one trigger. The shared rewind drops it after
            // the lost conversions.
            "CREATE TRIGGER analysis_ready_settles_build_interest",
            // v182 adds the empty table of lost conversions and its triggers.
            // The shared history sweep v3 rewind drops them after the Plex tables.
            "CREATE TABLE dv_lost_conversions",
            // v183–v185: the Plex accounts and the Plex import/session
            // adjuncts. The shared rewind drops them while they are empty.
            "CREATE TABLE plex_accounts",
            "CREATE TABLE sharing_plex_imports",
            "CREATE TABLE sharing_plex_sessions",
            // v186: Plex server epochs, also dropped while empty.
            "CREATE TABLE plex_server_epochs",
            // v187: the Plex session player key, dropped with its table.
            "ADD COLUMN player_key",
            // v188: the Plex session predecessor, dropped with its table.
            "ADD COLUMN predecessor",
            // v189: the Plex session's playing account, dropped with its table.
            "ADD COLUMN playing_account_uuid",
        ];

        assert!(
            crate::store::sqlite::MIGRATIONS[GUARD_SCHEMA_VERSION as usize - 1]
                .contains("CREATE TABLE dv_recovery_guards"),
            "v{GUARD_SCHEMA_VERSION} is no longer the Dolby Vision recovery              guard migration, so the fixtures above are describing the wrong              version — they pin schema 43 because 44 is the guard"
        );
        assert_eq!(
            crate::store::SQLITE_SCHEMA_VERSION - GUARD_SCHEMA_VERSION,
            DROPPED_BY_THE_FIXTURE.len() as i64,
            "a migration was appended above the Dolby Vision recovery guard. TWO fixtures wind a current database backwards by hand and must each drop whatever the new migration created, or the reopen replays it against a database that already has it: `sqlite_v43_guard_migration_refuses_an_unrecoverable_committed_claim` here, which winds back to v43, and `populated_v14_import_fixture` in `tests/store_contract.rs`, which winds back to v14 and is only exercised by the 20-minute `cluster-store-check` lane. This assertion is in the fast gate so both are named before that lane runs. Add the drops, then add the table to `DROPPED_BY_THE_FIXTURE`."
        );

        let receipts = rusqlite::Connection::open_in_memory().expect("receipt fixture");
        receipts
            .execute_batch(
                "CREATE TABLE subtitle_model_receipts(receipt_json TEXT NOT NULL);
                 INSERT INTO subtitle_model_receipts VALUES('{}');",
            )
            .expect("seed a managed model receipt");
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::queue_fixture::remove_common_queue_schema(&receipts);
        }))
        .expect_err("historical rewind must refuse a populated managed receipt table");
        let refusal = refused
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| refused.downcast_ref::<&str>().copied())
            .expect("fixture refusal message");
        assert!(refusal.contains("must not discard managed subtitle model receipts"));
        assert_eq!(
            receipts
                .query_row("SELECT count(*) FROM subtitle_model_receipts", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("receipt survives refused rewind"),
            1
        );

        for &table in DROPPED_BY_THE_FIXTURE {
            assert!(
                crate::store::sqlite::MIGRATIONS[GUARD_SCHEMA_VERSION as usize..]
                    .iter()
                    .any(|migration| migration.contains(table)),
                "{table} is listed as dropped by the fixture, but no migration \
                 after v{GUARD_SCHEMA_VERSION} creates it — the list and the \
                 fixture have drifted apart"
            );
        }
    }
}

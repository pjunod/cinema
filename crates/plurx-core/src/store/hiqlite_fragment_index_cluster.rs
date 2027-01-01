//! Replicated catalog and fenced queue for content-addressed fragment indexes.

use async_trait::async_trait;
use hiqlite::macros::params;
use hiqlite::Row;

use super::fragment_index_cluster::{
    analysis_request_id_is_valid, analysis_status_summary_sql, bounded_analysis_backoff_base_secs,
    bounded_analysis_backoff_max_secs, bounded_analysis_max_attempts,
    new_analysis_request_id_is_valid, valid_subtitle_source_publication,
};
use super::fragment_index_cluster::{
    ANALYSIS_HISTORY_COLS, ANALYSIS_HISTORY_PAGE_COLS, ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA,
    SUBTITLE_BACKFILL_CANDIDATES, SUBTITLE_BACKFILL_DIAGNOSTICS,
    SUBTITLE_BACKFILL_TERMINAL_SETTLE_MS,
};
use super::hiqlite::{database_error, validate_sql, HiqliteAuthStore};
use super::{
    AnalysisAttempt, AnalysisFileLabel, AnalysisHistoryCursor, AnalysisHistoryFilter,
    AnalysisHistoryPage, AnalysisHistoryQuery, AnalysisHistoryRow, AnalysisIndexRepairCandidate,
    AnalysisIndexRepairResult, AnalysisRequest, AnalysisStatusSummary,
    ClusterFragmentIndexArtifact, ClusterFragmentIndexJob, ClusterFragmentIndexLocation,
    ClusterFragmentIndexStore, FragmentIndexSourceObservation, NewAnalysisRequest,
    NewClusterFragmentIndexJob, SubtitleBackfillCandidate, SubtitleBackfillDiagnostics,
    SubtitleSourcePublication, SubtitleSourceStamp, SUBTITLE_SOURCE_REPAIR_LIMIT,
    SUBTITLE_SOURCE_REPAIR_WINDOW_MS,
};
use crate::error::StoreError;

const MAX_ERROR_CODE_BYTES: usize = 64;
use super::MAX_ACTIVE_ANALYSIS_REQUESTS as MAX_ANALYSIS_REQUESTS;
const MAX_LIST_ROWS: i64 = 500;
const MAX_ATTEMPT_HISTORY_PER_REQUEST: i64 = 64;

struct AnalysisSettingRow(String);

impl From<&mut Row<'_>> for AnalysisSettingRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("value"))
    }
}

struct SchemaCountRow(i64);

impl From<&mut Row<'_>> for SchemaCountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("count"))
    }
}

struct BuildInFlightRow(i64);

impl From<&mut Row<'_>> for BuildInFlightRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("in_flight"))
    }
}

struct SubtitleRepairCountsRow {
    lifetime: i64,
    recent: i64,
}

impl From<&mut Row<'_>> for SubtitleRepairCountsRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            lifetime: row.get("lifetime"),
            recent: row.get("recent"),
        }
    }
}

async fn configured_max_attempts(
    method: &'static str,
    store: &HiqliteAuthStore,
) -> Result<i64, StoreError> {
    let raw = store
        .client()
        .query_consistent_map::<AnalysisSettingRow, _>(
            method,
            "SELECT value FROM settings WHERE key = $1",
            params!(crate::store::keys::ANALYSIS_MAX_ATTEMPTS),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0);
    Ok(bounded_analysis_max_attempts(raw.as_deref()))
}

async fn configured_backoff_base_ms(
    method: &'static str,
    store: &HiqliteAuthStore,
) -> Result<i64, StoreError> {
    let raw = store
        .client()
        .query_consistent_map::<AnalysisSettingRow, _>(
            method,
            "SELECT value FROM settings WHERE key = $1",
            params!(crate::store::keys::ANALYSIS_BACKOFF_BASE_SECS),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0);
    Ok(bounded_analysis_backoff_base_secs(raw.as_deref()).saturating_mul(1_000))
}

async fn configured_backoff_max_ms(
    method: &'static str,
    store: &HiqliteAuthStore,
) -> Result<i64, StoreError> {
    let raw = store
        .client()
        .query_consistent_map::<AnalysisSettingRow, _>(
            method,
            "SELECT value FROM settings WHERE key = $1",
            params!(crate::store::keys::ANALYSIS_BACKOFF_MAX_SECS),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0);
    Ok(bounded_analysis_backoff_max_secs(raw.as_deref()).saturating_mul(1_000))
}

// These arrays are the immutable replicated-store migrations for schema v12,
// v13, and v15. Keep them as individual statements: Hiqlite's `batch` API applies
// statements independently, while `txn` rolls the complete version step back
// if any statement or the version-marker update fails.
//
// `CLUSTER_FRAGMENT_INDEX_SCHEMA` and `ANALYSIS_REQUESTS_SCHEMA` remain the
// matching SQLite migration strings. The parity test below prevents either
// representation from drifting without review.
const FRAGMENT_INDEX_SCHEMA_STATEMENTS: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS cluster_fragment_index_sources (
        node_id          TEXT NOT NULL,
        file_id          INTEGER NOT NULL,
        object_version   TEXT NOT NULL,
        source_size      INTEGER NOT NULL,
        source_mtime     INTEGER NOT NULL,
        source_sha256    TEXT NOT NULL,
        observed_at_ms   INTEGER NOT NULL,
        PRIMARY KEY (node_id, file_id)
    ) STRICT"#,
    r#"CREATE TABLE IF NOT EXISTS cluster_fragment_index_jobs (
        cache_key         TEXT PRIMARY KEY,
        file_id           INTEGER NOT NULL,
        source_size       INTEGER NOT NULL,
        source_mtime      INTEGER NOT NULL,
        source_sha256     TEXT NOT NULL,
        pipeline_sha256   TEXT NOT NULL,
        state             TEXT NOT NULL CHECK (
            state IN ('queued', 'running', 'ready', 'failed', 'cancelled')),
        owner_node_id     TEXT,
        fence             INTEGER NOT NULL DEFAULT 0 CHECK (fence >= 0),
        lease_expires_ms  INTEGER,
        attempts          INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
        not_before_ms     INTEGER NOT NULL,
        last_error_code   TEXT,
        created_at_ms     INTEGER NOT NULL,
        updated_at_ms     INTEGER NOT NULL
    ) STRICT"#,
    r#"CREATE INDEX IF NOT EXISTS cluster_fragment_index_jobs_due
        ON cluster_fragment_index_jobs(state, not_before_ms, created_at_ms, cache_key)"#,
    r#"CREATE TABLE IF NOT EXISTS cluster_fragment_index_artifacts (
        cache_key         TEXT PRIMARY KEY,
        file_id           INTEGER NOT NULL,
        source_size       INTEGER NOT NULL,
        source_mtime      INTEGER NOT NULL,
        source_sha256     TEXT NOT NULL,
        pipeline_sha256   TEXT NOT NULL,
        blob_sha256       TEXT NOT NULL,
        bytes             INTEGER NOT NULL CHECK (bytes > 0),
        built_by_node_id  TEXT NOT NULL,
        built_at_ms       INTEGER NOT NULL
    ) STRICT"#,
    r#"CREATE INDEX IF NOT EXISTS cluster_fragment_index_artifacts_file
        ON cluster_fragment_index_artifacts(file_id, source_size, source_mtime, pipeline_sha256)"#,
    r#"CREATE TABLE IF NOT EXISTS cluster_fragment_index_locations (
        cache_key         TEXT NOT NULL,
        node_id           TEXT NOT NULL,
        bytes             INTEGER NOT NULL CHECK (bytes > 0),
        verified_at_ms    INTEGER NOT NULL,
        last_seen_at_ms   INTEGER NOT NULL,
        PRIMARY KEY (cache_key, node_id)
    ) STRICT"#,
    r#"CREATE INDEX IF NOT EXISTS cluster_fragment_index_locations_node
        ON cluster_fragment_index_locations(node_id, last_seen_at_ms, cache_key)"#,
    r#"CREATE TRIGGER IF NOT EXISTS cluster_fragment_indexes_cancel_source BEFORE DELETE ON files
    BEGIN
        DELETE FROM cluster_fragment_index_sources WHERE file_id = OLD.id;
        UPDATE cluster_fragment_index_jobs
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               last_error_code = 'source_deleted'
         WHERE file_id = OLD.id AND state IN ('queued', 'running');
    END"#,
];

const ANALYSIS_REQUEST_SCHEMA_STATEMENTS: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS analysis_requests (
        request_id         TEXT PRIMARY KEY,
        file_id            INTEGER NOT NULL,
        source_size        INTEGER NOT NULL,
        source_mtime       INTEGER NOT NULL,
        component          TEXT NOT NULL CHECK (component IN ('fragment_index')),
        force_rebuild      INTEGER NOT NULL CHECK (force_rebuild IN (0, 1)),
        target_node_id     TEXT NOT NULL,
        state              TEXT NOT NULL CHECK (
            state IN ('queued', 'running', 'submitted', 'ready', 'failed', 'cancelled')),
        owner_node_id      TEXT,
        fence              INTEGER NOT NULL DEFAULT 0 CHECK (fence >= 0),
        lease_expires_ms   INTEGER,
        attempts           INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
        not_before_ms      INTEGER NOT NULL,
        result_cache_key   TEXT,
        last_error_code    TEXT,
        created_at_ms      INTEGER NOT NULL,
        updated_at_ms      INTEGER NOT NULL
    ) STRICT"#,
    r#"CREATE INDEX IF NOT EXISTS analysis_requests_due
        ON analysis_requests(target_node_id, state, not_before_ms, created_at_ms, request_id)"#,
    r#"CREATE INDEX IF NOT EXISTS analysis_requests_status
        ON analysis_requests(state, updated_at_ms DESC, request_id)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS analysis_requests_one_active_source
        ON analysis_requests(file_id, source_size, source_mtime, component, target_node_id)
        WHERE state IN ('queued', 'running', 'submitted')"#,
    r#"CREATE TRIGGER IF NOT EXISTS analysis_requests_cancel_source BEFORE DELETE ON files
    BEGIN
        UPDATE analysis_requests
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               last_error_code = 'source_deleted'
         WHERE file_id = OLD.id AND state IN ('queued', 'running', 'submitted');
    END"#,
    r#"CREATE TRIGGER IF NOT EXISTS analysis_requests_supersede_source
    AFTER UPDATE OF size, mtime ON files
    WHEN OLD.size <> NEW.size OR OLD.mtime <> NEW.mtime
    BEGIN
        UPDATE analysis_requests
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               last_error_code = 'source_superseded'
         WHERE file_id = NEW.id AND state IN ('queued', 'running', 'submitted')
           AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
    END"#,
    r#"CREATE TRIGGER IF NOT EXISTS analysis_requests_bound_terminal_history
    AFTER UPDATE OF state ON analysis_requests
    WHEN NEW.state IN ('ready', 'failed', 'cancelled')
    BEGIN
        DELETE FROM analysis_requests
         WHERE request_id IN (
           SELECT request_id FROM analysis_requests
            WHERE state IN ('ready', 'failed', 'cancelled')
              AND request_id <> NEW.request_id
            ORDER BY updated_at_ms, request_id
            LIMIT MAX((SELECT COUNT(*) FROM analysis_requests
                        WHERE state IN ('ready', 'failed', 'cancelled')) - 8192, 0));
    END"#,
];

const ANALYSIS_HISTORY_INDEX_STATEMENTS: &[&str] = &[
    r#"CREATE INDEX IF NOT EXISTS analysis_requests_result_history
        ON analysis_requests(result_cache_key, updated_at_ms DESC, request_id DESC)
        WHERE result_cache_key IS NOT NULL AND result_cache_key <> ''"#,
    r#"CREATE INDEX IF NOT EXISTS cluster_fragment_index_jobs_status_history
        ON cluster_fragment_index_jobs(state, updated_at_ms DESC, cache_key)"#,
];

const ANALYSIS_TERMINAL_IDENTITY_INDEX_STATEMENTS: &[&str] =
    &[ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA];

const ANALYSIS_COMPONENT_STATEMENTS: &[&str] = &[
    "ALTER TABLE cluster_fragment_index_jobs ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal' CHECK (priority IN ('normal','forced','foreground'))",
    "ALTER TABLE cluster_fragment_index_jobs ADD COLUMN trigger TEXT NOT NULL DEFAULT 'background' CHECK (trigger IN ('admin','background','foreground'))",
    "ALTER TABLE cluster_fragment_index_jobs ADD COLUMN target_node_id TEXT NOT NULL DEFAULT ''",
    "DROP TRIGGER IF EXISTS cluster_fragment_indexes_cancel_source",
    "DROP INDEX IF EXISTS cluster_fragment_index_jobs_status_history",
    "DROP INDEX IF EXISTS cluster_fragment_index_jobs_due",
    "ALTER TABLE cluster_fragment_index_jobs RENAME TO cluster_fragment_index_jobs_v21",
    r#"CREATE TABLE cluster_fragment_index_jobs (
        cache_key         TEXT NOT NULL,
        file_id           INTEGER NOT NULL,
        source_size       INTEGER NOT NULL,
        source_mtime      INTEGER NOT NULL,
        source_sha256     TEXT NOT NULL,
        pipeline_sha256   TEXT NOT NULL,
        priority          TEXT NOT NULL DEFAULT 'normal'
          CHECK (priority IN ('normal','forced','foreground')),
        trigger           TEXT NOT NULL DEFAULT 'background'
          CHECK (trigger IN ('admin','background','foreground')),
        target_node_id    TEXT NOT NULL DEFAULT '',
        state             TEXT NOT NULL CHECK (
            state IN ('queued', 'running', 'ready', 'failed', 'cancelled')),
        owner_node_id     TEXT,
        fence             INTEGER NOT NULL DEFAULT 0 CHECK (fence >= 0),
        lease_expires_ms  INTEGER,
        attempts          INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
        not_before_ms     INTEGER NOT NULL,
        last_error_code   TEXT,
        created_at_ms     INTEGER NOT NULL,
        updated_at_ms     INTEGER NOT NULL,
        PRIMARY KEY (cache_key, target_node_id)
    ) STRICT"#,
    r#"INSERT INTO cluster_fragment_index_jobs
        (cache_key, file_id, source_size, source_mtime, source_sha256,
         pipeline_sha256, priority, trigger, target_node_id, state,
         owner_node_id, fence, lease_expires_ms, attempts, not_before_ms,
         last_error_code, created_at_ms, updated_at_ms)
     SELECT cache_key, file_id, source_size, source_mtime, source_sha256,
            pipeline_sha256, priority, trigger,
            COALESCE((SELECT request.target_node_id FROM analysis_requests request
                       WHERE request.result_cache_key = cluster_fragment_index_jobs_v21.cache_key
                       ORDER BY request.updated_at_ms DESC, request.request_id DESC LIMIT 1), target_node_id), state,
            owner_node_id, fence, lease_expires_ms, attempts, not_before_ms,
            last_error_code, created_at_ms, updated_at_ms
       FROM cluster_fragment_index_jobs_v21"#,
    "DROP TABLE cluster_fragment_index_jobs_v21",
    r#"CREATE INDEX cluster_fragment_index_jobs_due
        ON cluster_fragment_index_jobs(state, not_before_ms, created_at_ms, cache_key, target_node_id)"#,
    r#"CREATE INDEX cluster_fragment_index_jobs_status_history
        ON cluster_fragment_index_jobs(state, updated_at_ms DESC, cache_key, target_node_id)"#,
    r#"CREATE TRIGGER cluster_fragment_indexes_cancel_source BEFORE DELETE ON files
    BEGIN
        DELETE FROM cluster_fragment_index_sources WHERE file_id = OLD.id;
        UPDATE cluster_fragment_index_jobs
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               fence = fence + 1, last_error_code = 'source_deleted',
               updated_at_ms = MAX(updated_at_ms, OLD.scanned_at * 1000)
         WHERE file_id = OLD.id AND state IN ('queued', 'running');
    END"#,
    "ALTER TABLE timeline_annotation_sets ADD COLUMN publication_priority TEXT NOT NULL DEFAULT 'normal' CHECK (publication_priority IN ('normal','forced'))",
    "DROP TABLE IF EXISTS analysis_attempts",
    "DROP TABLE IF EXISTS cluster_fragment_index_heads",
    "DROP TRIGGER IF EXISTS analysis_requests_bound_terminal_history",
    "DROP TRIGGER IF EXISTS analysis_requests_supersede_source",
    "DROP TRIGGER IF EXISTS analysis_requests_cancel_source",
    "DROP INDEX IF EXISTS analysis_requests_result_history",
    "DROP INDEX IF EXISTS analysis_requests_one_active_forced_successor",
    "DROP INDEX IF EXISTS analysis_requests_one_active_source",
    "DROP INDEX IF EXISTS analysis_requests_status",
    "DROP INDEX IF EXISTS analysis_requests_due",
    "ALTER TABLE analysis_requests RENAME TO analysis_requests_v21",
    r#"CREATE TABLE analysis_requests (
        request_id         TEXT PRIMARY KEY,
        file_id            INTEGER NOT NULL,
        source_size        INTEGER NOT NULL,
        source_mtime       INTEGER NOT NULL,
        component          TEXT NOT NULL CHECK (component IN ('fragment_index','skip_markers')),
        pipeline_version   TEXT NOT NULL DEFAULT 'legacy-fragment-index',
        requested_generation TEXT NOT NULL DEFAULT 'legacy-generation',
        expected_predecessor_generation TEXT NOT NULL DEFAULT '',
        priority           TEXT NOT NULL DEFAULT 'normal' CHECK (priority IN ('normal','forced')),
        trigger            TEXT NOT NULL DEFAULT 'admin' CHECK (trigger IN ('admin','background')),
        force_rebuild      INTEGER NOT NULL CHECK (force_rebuild IN (0, 1)),
        target_node_id     TEXT NOT NULL,
        state              TEXT NOT NULL CHECK (
            state IN ('queued', 'running', 'submitted', 'ready', 'failed', 'cancelled')),
        owner_node_id      TEXT,
        fence              INTEGER NOT NULL DEFAULT 0 CHECK (fence >= 0),
        lease_expires_ms   INTEGER,
        attempts           INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
        not_before_ms      INTEGER NOT NULL,
        result_cache_key   TEXT,
        last_error_code    TEXT,
        cancel_requested   INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
        created_at_ms      INTEGER NOT NULL,
        updated_at_ms      INTEGER NOT NULL
    ) STRICT"#,
    r#"INSERT INTO analysis_requests
        (request_id, file_id, source_size, source_mtime, component,
         pipeline_version, requested_generation, expected_predecessor_generation, priority, trigger,
         force_rebuild, target_node_id, state, owner_node_id, fence,
         lease_expires_ms, attempts, not_before_ms, result_cache_key,
         last_error_code, cancel_requested, created_at_ms, updated_at_ms)
     SELECT request_id, file_id, source_size, source_mtime, component,
            CASE component WHEN 'fragment_index' THEN 'legacy-fragment-index'
                           ELSE 'chapter-classifier-v1' END,
            request_id, '', CASE force_rebuild WHEN 1 THEN 'forced' ELSE 'normal' END,
            'admin', force_rebuild, target_node_id, state, owner_node_id, fence,
            lease_expires_ms, attempts, not_before_ms, result_cache_key,
            last_error_code, 0, created_at_ms, updated_at_ms
       FROM analysis_requests_v21"#,
    "DROP TABLE analysis_requests_v21",
    r#"CREATE INDEX analysis_requests_due
        ON analysis_requests(target_node_id, state, not_before_ms, created_at_ms, request_id)"#,
    r#"CREATE INDEX analysis_requests_status
        ON analysis_requests(state, updated_at_ms DESC, request_id)"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_source
        ON analysis_requests(file_id, source_size, source_mtime, component,
                             pipeline_version, requested_generation, target_node_id)
        WHERE state IN ('queued', 'running', 'submitted')"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_forced_successor
        ON analysis_requests(file_id, source_size, source_mtime, component)
        WHERE force_rebuild = 1 AND state IN ('queued', 'running', 'submitted')"#,
    r#"CREATE INDEX analysis_requests_result_history
        ON analysis_requests(result_cache_key, updated_at_ms DESC, request_id DESC)
        WHERE result_cache_key IS NOT NULL AND result_cache_key <> ''"#,
    r#"CREATE TRIGGER analysis_requests_cancel_source BEFORE DELETE ON files
    BEGIN
        DELETE FROM cluster_fragment_index_heads
         WHERE generation_cache_key IN (
           SELECT cache_key FROM cluster_fragment_index_jobs WHERE file_id = OLD.id);
        UPDATE analysis_attempts
           SET phase = 'canceled', phase_updated_at_ms = MAX(phase_updated_at_ms, OLD.scanned_at * 1000),
               terminal_code = 'source_deleted'
         WHERE (request_id, claim_epoch) IN (
           SELECT request_id, fence FROM analysis_requests
            WHERE file_id = OLD.id AND state IN ('running', 'submitted'));
        UPDATE analysis_requests
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               fence = fence + 1, cancel_requested = 1,
               last_error_code = 'source_deleted', updated_at_ms = MAX(updated_at_ms, OLD.scanned_at * 1000)
         WHERE file_id = OLD.id AND state IN ('queued', 'running', 'submitted');
    END"#,
    r#"CREATE TRIGGER analysis_requests_supersede_source
    AFTER UPDATE OF size, mtime ON files
    WHEN OLD.size <> NEW.size OR OLD.mtime <> NEW.mtime
    BEGIN
        DELETE FROM cluster_fragment_index_heads
         WHERE generation_cache_key IN (
           SELECT cache_key FROM cluster_fragment_index_jobs
            WHERE file_id = NEW.id
              AND (source_size <> NEW.size OR source_mtime <> NEW.mtime));
        UPDATE cluster_fragment_index_jobs
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               fence = fence + 1, last_error_code = 'source_superseded',
               updated_at_ms = MAX(updated_at_ms, NEW.scanned_at * 1000)
         WHERE file_id = NEW.id AND state IN ('queued', 'running')
           AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
        UPDATE analysis_attempts
           SET phase = 'stale', phase_updated_at_ms = MAX(phase_updated_at_ms, NEW.scanned_at * 1000),
               terminal_code = 'source_superseded'
         WHERE (request_id, claim_epoch) IN (
           SELECT request_id, fence FROM analysis_requests
            WHERE file_id = NEW.id AND state IN ('running', 'submitted')
              AND (source_size <> NEW.size OR source_mtime <> NEW.mtime));
        UPDATE analysis_requests
           SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
               fence = fence + 1, cancel_requested = 1,
               last_error_code = 'source_superseded', updated_at_ms = MAX(updated_at_ms, NEW.scanned_at * 1000)
         WHERE file_id = NEW.id AND state IN ('queued', 'running', 'submitted')
           AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
    END"#,
    r#"CREATE TRIGGER analysis_requests_bound_terminal_history
    AFTER UPDATE OF state ON analysis_requests
    WHEN NEW.state IN ('ready', 'failed', 'cancelled')
    BEGIN
        DELETE FROM analysis_requests
         WHERE request_id IN (
           SELECT candidate.request_id FROM analysis_requests candidate
            WHERE candidate.state IN ('ready', 'failed', 'cancelled')
              AND candidate.request_id <> NEW.request_id
              AND (candidate.force_rebuild = 1
                OR NOT EXISTS (SELECT 1 FROM files
                     WHERE files.id = candidate.file_id
                       AND files.size = candidate.source_size
                       AND files.mtime = candidate.source_mtime)
                OR EXISTS (SELECT 1 FROM analysis_requests newer
                     WHERE newer.state IN ('ready', 'failed', 'cancelled')
                       AND newer.force_rebuild = 0
                       AND newer.file_id = candidate.file_id
                       AND newer.source_size = candidate.source_size
                       AND newer.source_mtime = candidate.source_mtime
                       AND newer.component = candidate.component
                       AND newer.pipeline_version = candidate.pipeline_version
                       AND newer.requested_generation = candidate.requested_generation
                       AND newer.target_node_id = candidate.target_node_id
                       AND (newer.updated_at_ms > candidate.updated_at_ms
                         OR (newer.updated_at_ms = candidate.updated_at_ms
                           AND newer.request_id > candidate.request_id))))
            ORDER BY candidate.updated_at_ms, candidate.request_id
            LIMIT MAX((SELECT COUNT(*) FROM analysis_requests
                        WHERE state IN ('ready', 'failed', 'cancelled')) - 8192, 0));
    END"#,
    r#"CREATE TABLE analysis_attempts (
        request_id          TEXT NOT NULL REFERENCES analysis_requests(request_id) ON DELETE CASCADE,
        attempt             INTEGER NOT NULL CHECK (attempt > 0),
        claim_node_id       TEXT NOT NULL,
        claim_epoch         INTEGER NOT NULL CHECK (claim_epoch > 0),
        claim_expires_at_ms INTEGER NOT NULL,
        phase               TEXT NOT NULL CHECK (
            phase IN ('claimed','source_probe','hashing','staged','running','publishing','retry_wait','published','failed','canceled','stale')),
        started_at_ms       INTEGER NOT NULL,
        phase_updated_at_ms INTEGER NOT NULL,
        terminal_code       TEXT,
        PRIMARY KEY (request_id, claim_epoch)
    ) STRICT"#,
    r#"CREATE INDEX analysis_attempts_recent
        ON analysis_attempts(request_id, claim_epoch DESC)"#,
    r#"CREATE TABLE cluster_fragment_index_heads (
        logical_cache_key    TEXT PRIMARY KEY,
        generation_cache_key TEXT NOT NULL,
        request_id           TEXT NOT NULL,
        updated_at_ms        INTEGER NOT NULL
    ) STRICT"#,
    r#"CREATE TABLE analysis_lifecycle_counters (
        event  TEXT NOT NULL CHECK (event IN ('claim','lease_loss','retry','cancel','stale','failure','publication')),
        reason TEXT NOT NULL CHECK (reason IN (
          'all','lease_expired','source_catalog_read_failed','source_probe_timeout',
          'source_unavailable','source_attestation_failed','foreground_preempted',
          'source_attestation_timeout','source_record_failed','queue_write_failed',
          'queue_full_or_busy','pipeline_version_unavailable','admin_cancelled',
          'source_deleted','source_identity_changed','attempt_limit','stored_probe_invalid',
          'source_duration_missing','invalid_cache_identity','unsupported','other','validated')),
        count INTEGER NOT NULL DEFAULT 0 CHECK (count >= 0),
        PRIMARY KEY (event, reason)
    ) STRICT"#,
    r#"CREATE TRIGGER analysis_requests_lifecycle_counters
    AFTER UPDATE OF state ON analysis_requests
    WHEN OLD.state <> NEW.state
    BEGIN
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'claim', 'all', 1 WHERE NEW.state = 'running'
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'lease_loss', 'lease_expired', 1
       WHERE OLD.state = 'running'
         AND ((NEW.state = 'queued' AND NEW.last_error_code = 'lease_expired')
           OR (NEW.state = 'failed'
             AND OLD.lease_expires_ms IS NOT NULL
             AND OLD.lease_expires_ms <= NEW.updated_at_ms))
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'retry', CASE NEW.last_error_code
            WHEN 'lease_expired' THEN 'lease_expired'
            WHEN 'source_catalog_read_failed' THEN 'source_catalog_read_failed'
            WHEN 'source_probe_timeout' THEN 'source_probe_timeout'
            WHEN 'source_unavailable' THEN 'source_unavailable'
            WHEN 'source_attestation_failed' THEN 'source_attestation_failed'
            WHEN 'foreground_preempted' THEN 'foreground_preempted'
            WHEN 'source_attestation_timeout' THEN 'source_attestation_timeout'
            WHEN 'source_record_failed' THEN 'source_record_failed'
            WHEN 'queue_write_failed' THEN 'queue_write_failed'
            WHEN 'queue_full_or_busy' THEN 'queue_full_or_busy'
            WHEN 'pipeline_version_unavailable' THEN 'pipeline_version_unavailable'
            ELSE 'other' END, 1
           WHERE OLD.state = 'running' AND NEW.state = 'queued'
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'cancel', CASE NEW.last_error_code
            WHEN 'admin_cancelled' THEN 'admin_cancelled'
            WHEN 'source_deleted' THEN 'source_deleted'
            ELSE 'other' END, 1
           WHERE NEW.state = 'cancelled'
             AND COALESCE(NEW.last_error_code, '') NOT IN ('source_changed','source_superseded')
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'stale', 'source_identity_changed', 1
           WHERE NEW.state IN ('failed','cancelled')
             AND NEW.last_error_code IN ('source_changed','source_superseded')
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'failure', CASE NEW.last_error_code
            WHEN 'attempt_limit' THEN 'attempt_limit'
            WHEN 'pipeline_version_unavailable' THEN 'pipeline_version_unavailable'
            WHEN 'stored_probe_invalid' THEN 'stored_probe_invalid'
            WHEN 'source_duration_missing' THEN 'source_duration_missing'
            WHEN 'invalid_cache_identity' THEN 'invalid_cache_identity'
            WHEN 'unsupported' THEN 'unsupported'
            WHEN 'source_unavailable' THEN 'source_unavailable'
            ELSE 'other' END, 1
           WHERE NEW.state = 'failed'
             AND COALESCE(NEW.last_error_code, '') NOT IN ('source_changed','source_superseded')
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'publication', 'validated', 1
           WHERE NEW.state = 'ready' AND NEW.component = 'skip_markers'
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    END"#,
    r#"CREATE TRIGGER cluster_fragment_index_lifecycle_counters
    AFTER UPDATE OF state ON cluster_fragment_index_jobs
    WHEN OLD.state <> NEW.state
    BEGIN
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'claim', 'all', 1 WHERE NEW.state = 'running'
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'lease_loss', 'lease_expired', 1
           WHERE OLD.state = 'running'
             AND ((NEW.state = 'queued' AND NEW.last_error_code = 'lease_expired')
               OR (NEW.state = 'failed'
                 AND OLD.lease_expires_ms IS NOT NULL
                 AND OLD.lease_expires_ms <= NEW.updated_at_ms))
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'retry', CASE NEW.last_error_code
            WHEN 'lease_expired' THEN 'lease_expired'
            WHEN 'source_catalog_read_failed' THEN 'source_catalog_read_failed'
            WHEN 'source_unavailable' THEN 'source_unavailable'
            WHEN 'source_attestation_failed' THEN 'source_attestation_failed'
            WHEN 'foreground_preempted' THEN 'foreground_preempted'
            WHEN 'pipeline_version_unavailable' THEN 'pipeline_version_unavailable'
            ELSE 'other' END, 1
           WHERE OLD.state = 'running' AND NEW.state = 'queued'
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'cancel', CASE NEW.last_error_code
            WHEN 'source_deleted' THEN 'source_deleted' ELSE 'other' END, 1
           WHERE NEW.state = 'cancelled'
             AND COALESCE(NEW.last_error_code, '') NOT IN ('source_changed','source_superseded')
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'stale', 'source_identity_changed', 1
           WHERE NEW.state IN ('failed','cancelled')
             AND NEW.last_error_code IN ('source_changed','source_superseded')
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'failure', CASE NEW.last_error_code
            WHEN 'attempt_limit' THEN 'attempt_limit'
            WHEN 'pipeline_version_unavailable' THEN 'pipeline_version_unavailable'
            WHEN 'unsupported' THEN 'unsupported'
            WHEN 'source_unavailable' THEN 'source_unavailable'
            ELSE 'other' END, 1
           WHERE NEW.state = 'failed'
             AND COALESCE(NEW.last_error_code, '') NOT IN ('source_changed','source_superseded')
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
        INSERT INTO analysis_lifecycle_counters(event, reason, count)
          SELECT 'publication', 'validated', 1 WHERE NEW.state = 'ready'
          ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    END"#,
];

/// Replicated v26. One column, and nothing else — see
/// `fragment_index_cluster::ANALYSIS_ATTEMPT_ERRORS_SCHEMA` for why it is a
/// column rather than rows.
const ANALYSIS_ATTEMPT_ERRORS_STATEMENTS: &[&str] = &[
    "ALTER TABLE cluster_fragment_index_jobs ADD COLUMN attempt_errors TEXT NOT NULL DEFAULT ''",
];

fn migration_statements(
    statements: &'static [&'static str],
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    statements
        .iter()
        .map(|sql| {
            validate_sql(sql)?;
            Ok(((*sql).to_owned(), params!()))
        })
        .collect()
}

pub(super) fn fragment_index_schema_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(FRAGMENT_INDEX_SCHEMA_STATEMENTS)
}

pub(super) fn analysis_request_schema_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(ANALYSIS_REQUEST_SCHEMA_STATEMENTS)
}

pub(super) fn analysis_history_index_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(ANALYSIS_HISTORY_INDEX_STATEMENTS)
}

pub(super) fn analysis_terminal_identity_index_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(ANALYSIS_TERMINAL_IDENTITY_INDEX_STATEMENTS)
}

pub(super) fn analysis_component_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(ANALYSIS_COMPONENT_STATEMENTS)
}

pub(super) fn analysis_attempt_errors_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(ANALYSIS_ATTEMPT_ERRORS_STATEMENTS)
}

const SUBTITLE_SOURCE_SCHEMA_STATEMENTS: &[&str] = &[
    r#"CREATE TABLE analysis_attempts_v47_backup AS SELECT * FROM analysis_attempts;"#,
    r#"DROP TABLE analysis_attempts;"#,
    r#"DROP TRIGGER IF EXISTS analysis_requests_cancel_source;"#,
    r#"DROP TRIGGER IF EXISTS analysis_requests_supersede_source;"#,
    r#"DROP TRIGGER IF EXISTS analysis_requests_bound_terminal_history;"#,
    r#"DROP TRIGGER IF EXISTS analysis_requests_lifecycle_counters;"#,
    r#"ALTER TABLE analysis_requests RENAME TO analysis_requests_v46;"#,
    r#"CREATE TABLE analysis_requests (
    request_id         TEXT PRIMARY KEY,
    file_id            INTEGER NOT NULL,
    source_size        INTEGER NOT NULL,
    source_mtime       INTEGER NOT NULL,
    component          TEXT NOT NULL CHECK (component IN ('fragment_index','skip_markers','subtitle_source')),
    video_identity     TEXT NOT NULL DEFAULT '',
    pipeline_version   TEXT NOT NULL DEFAULT 'legacy-fragment-index',
    requested_generation TEXT NOT NULL DEFAULT 'legacy-generation',
    expected_predecessor_generation TEXT NOT NULL DEFAULT '',
    priority           TEXT NOT NULL DEFAULT 'normal' CHECK (priority IN ('normal','forced','foreground')),
    trigger            TEXT NOT NULL DEFAULT 'admin' CHECK (trigger IN ('admin','background','playback')),
    force_rebuild      INTEGER NOT NULL CHECK (force_rebuild IN (0, 1)),
    target_node_id     TEXT NOT NULL,
    state              TEXT NOT NULL CHECK (
        state IN ('queued', 'running', 'submitted', 'ready', 'failed', 'cancelled')),
    owner_node_id      TEXT,
    fence              INTEGER NOT NULL DEFAULT 0 CHECK (fence >= 0),
    lease_expires_ms   INTEGER,
    attempts           INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    not_before_ms      INTEGER NOT NULL,
    result_cache_key   TEXT,
    last_error_code    TEXT,
    cancel_requested   INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
    created_at_ms      INTEGER NOT NULL,
    updated_at_ms      INTEGER NOT NULL
) STRICT;"#,
    r#"INSERT INTO analysis_requests (request_id, file_id, source_size, source_mtime, component, video_identity, pipeline_version, requested_generation, expected_predecessor_generation, priority, trigger, force_rebuild, target_node_id, state, owner_node_id, fence, lease_expires_ms, attempts, not_before_ms, result_cache_key, last_error_code, cancel_requested, created_at_ms, updated_at_ms) SELECT request_id, file_id, source_size, source_mtime, component, video_identity, pipeline_version, requested_generation, expected_predecessor_generation, priority, trigger, force_rebuild, target_node_id, state, owner_node_id, fence, lease_expires_ms, attempts, not_before_ms, result_cache_key, last_error_code, cancel_requested, created_at_ms, updated_at_ms FROM analysis_requests_v46;"#,
    r#"DROP TABLE analysis_requests_v46;"#,
    r#"CREATE INDEX analysis_requests_due
    ON analysis_requests(target_node_id, state, not_before_ms, created_at_ms, request_id);"#,
    r#"CREATE INDEX analysis_requests_status
    ON analysis_requests(state, updated_at_ms DESC, request_id);"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_source ON analysis_requests(file_id, source_size, source_mtime, component, pipeline_version, video_identity, requested_generation, target_node_id) WHERE state IN ('queued','running','submitted');"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_forced_skip_successor ON analysis_requests(file_id, source_size, source_mtime, component) WHERE component = 'skip_markers' AND force_rebuild = 1 AND state IN ('queued','running','submitted');"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_forced_fragment_successor ON analysis_requests(file_id, source_size, source_mtime, component, pipeline_version, video_identity) WHERE component = 'fragment_index' AND force_rebuild = 1 AND state IN ('queued','running','submitted');"#,
    r#"CREATE INDEX analysis_requests_result_history
    ON analysis_requests(result_cache_key, updated_at_ms DESC, request_id DESC)
    WHERE result_cache_key IS NOT NULL AND result_cache_key <> '';"#,
    r#"CREATE INDEX analysis_requests_terminal_identity
    ON analysis_requests(file_id, source_size, source_mtime, component,
                         pipeline_version, requested_generation, target_node_id,
                         updated_at_ms, request_id)
    WHERE state IN ('ready', 'failed', 'cancelled') AND force_rebuild = 0;"#,
    r#"CREATE TRIGGER analysis_requests_cancel_source BEFORE DELETE ON files
BEGIN
    DELETE FROM cluster_fragment_index_heads
     WHERE generation_cache_key IN (
       SELECT cache_key FROM cluster_fragment_index_jobs WHERE file_id = OLD.id);
    UPDATE analysis_attempts
       SET phase = 'canceled', phase_updated_at_ms = MAX(phase_updated_at_ms, OLD.scanned_at * 1000),
           terminal_code = 'source_deleted'
     WHERE (request_id, claim_epoch) IN (
       SELECT request_id, fence FROM analysis_requests
        WHERE file_id = OLD.id AND state IN ('running', 'submitted'));
    UPDATE analysis_requests
       SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
           fence = fence + 1, cancel_requested = 1,
           last_error_code = 'source_deleted', updated_at_ms = MAX(updated_at_ms, OLD.scanned_at * 1000)
     WHERE file_id = OLD.id AND state IN ('queued', 'running', 'submitted');
END;"#,
    r#"CREATE TRIGGER analysis_requests_supersede_source
AFTER UPDATE OF size, mtime ON files
WHEN OLD.size <> NEW.size OR OLD.mtime <> NEW.mtime
BEGIN
    DELETE FROM cluster_fragment_index_heads
     WHERE generation_cache_key IN (
       SELECT cache_key FROM cluster_fragment_index_jobs
        WHERE file_id = NEW.id
          AND (source_size <> NEW.size OR source_mtime <> NEW.mtime));
    UPDATE cluster_fragment_index_jobs
       SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
           fence = fence + 1, last_error_code = 'source_superseded',
           updated_at_ms = MAX(updated_at_ms, NEW.scanned_at * 1000)
     WHERE file_id = NEW.id AND state IN ('queued', 'running')
       AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
    UPDATE analysis_attempts
       SET phase = 'stale', phase_updated_at_ms = MAX(phase_updated_at_ms, NEW.scanned_at * 1000),
           terminal_code = 'source_superseded'
     WHERE (request_id, claim_epoch) IN (
       SELECT request_id, fence FROM analysis_requests
        WHERE file_id = NEW.id AND state IN ('running', 'submitted')
          AND (source_size <> NEW.size OR source_mtime <> NEW.mtime));
    UPDATE analysis_requests
       SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
           fence = fence + 1, cancel_requested = 1,
           last_error_code = 'source_superseded', updated_at_ms = MAX(updated_at_ms, NEW.scanned_at * 1000)
     WHERE file_id = NEW.id AND state IN ('queued', 'running', 'submitted')
       AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
END;"#,
    r#"CREATE TRIGGER analysis_requests_bound_terminal_history
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.state IN ('ready', 'failed', 'cancelled')
BEGIN
    DELETE FROM analysis_requests
     WHERE request_id IN (
       SELECT candidate.request_id FROM analysis_requests candidate
        WHERE candidate.state IN ('ready', 'failed', 'cancelled')
          AND candidate.request_id <> NEW.request_id
          AND (candidate.force_rebuild = 1
            OR NOT EXISTS (SELECT 1 FROM files
                 WHERE files.id = candidate.file_id
                   AND files.size = candidate.source_size
                   AND files.mtime = candidate.source_mtime)
            OR EXISTS (SELECT 1 FROM analysis_requests newer
                 WHERE newer.state IN ('ready', 'failed', 'cancelled')
                   AND newer.force_rebuild = 0
                   AND newer.file_id = candidate.file_id
                   AND newer.source_size = candidate.source_size
                   AND newer.source_mtime = candidate.source_mtime
                   AND newer.component = candidate.component
                   AND newer.pipeline_version = candidate.pipeline_version
                   AND newer.requested_generation = candidate.requested_generation
                   AND newer.target_node_id = candidate.target_node_id
                   AND (newer.updated_at_ms > candidate.updated_at_ms
                     OR (newer.updated_at_ms = candidate.updated_at_ms
                       AND newer.request_id > candidate.request_id))))
        ORDER BY candidate.updated_at_ms, candidate.request_id
        LIMIT MAX((SELECT COUNT(*) FROM analysis_requests
                    WHERE state IN ('ready', 'failed', 'cancelled')) - 8192, 0));
END;"#,
    r#"CREATE TABLE analysis_attempts (
    request_id          TEXT NOT NULL REFERENCES analysis_requests(request_id) ON DELETE CASCADE,
    attempt             INTEGER NOT NULL CHECK (attempt > 0),
    claim_node_id       TEXT NOT NULL,
    claim_epoch         INTEGER NOT NULL CHECK (claim_epoch > 0),
    claim_expires_at_ms INTEGER NOT NULL,
    phase               TEXT NOT NULL CHECK (
        phase IN ('claimed','source_probe','hashing','staged','running','publishing','retry_wait','published','failed','canceled','stale')),
    started_at_ms       INTEGER NOT NULL,
    phase_updated_at_ms INTEGER NOT NULL,
    terminal_code       TEXT,
    PRIMARY KEY (request_id, claim_epoch)
) STRICT;"#,
    r#"CREATE INDEX analysis_attempts_recent
    ON analysis_attempts(request_id, claim_epoch DESC);"#,
    r#"INSERT INTO analysis_attempts SELECT * FROM analysis_attempts_v47_backup;"#,
    r#"DROP TABLE analysis_attempts_v47_backup;"#,
    r#"CREATE TRIGGER analysis_requests_lifecycle_counters
AFTER UPDATE OF state ON analysis_requests
WHEN OLD.state <> NEW.state
BEGIN
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'claim', 'all', 1 WHERE NEW.state = 'running'
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'lease_loss', 'lease_expired', 1
       WHERE OLD.state = 'running'
         AND ((NEW.state = 'queued' AND NEW.last_error_code = 'lease_expired')
           OR (NEW.state = 'failed'
             AND OLD.lease_expires_ms IS NOT NULL
             AND OLD.lease_expires_ms <= NEW.updated_at_ms))
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'retry', CASE NEW.last_error_code
        WHEN 'lease_expired' THEN 'lease_expired'
        WHEN 'source_catalog_read_failed' THEN 'source_catalog_read_failed'
        WHEN 'source_probe_timeout' THEN 'source_probe_timeout'
        WHEN 'source_unavailable' THEN 'source_unavailable'
        WHEN 'source_attestation_failed' THEN 'source_attestation_failed'
        WHEN 'foreground_preempted' THEN 'foreground_preempted'
        WHEN 'source_attestation_timeout' THEN 'source_attestation_timeout'
        WHEN 'source_record_failed' THEN 'source_record_failed'
        WHEN 'queue_write_failed' THEN 'queue_write_failed'
        WHEN 'queue_full_or_busy' THEN 'queue_full_or_busy'
        WHEN 'pipeline_version_unavailable' THEN 'pipeline_version_unavailable'
        ELSE 'other' END, 1
       WHERE OLD.state = 'running' AND NEW.state = 'queued'
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'cancel', CASE NEW.last_error_code
        WHEN 'admin_cancelled' THEN 'admin_cancelled'
        WHEN 'source_deleted' THEN 'source_deleted'
        ELSE 'other' END, 1
       WHERE NEW.state = 'cancelled'
         AND COALESCE(NEW.last_error_code, '') NOT IN ('source_changed','source_superseded')
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'stale', 'source_identity_changed', 1
       WHERE NEW.state IN ('failed','cancelled')
         AND NEW.last_error_code IN ('source_changed','source_superseded')
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'failure', CASE NEW.last_error_code
        WHEN 'attempt_limit' THEN 'attempt_limit'
        WHEN 'pipeline_version_unavailable' THEN 'pipeline_version_unavailable'
        WHEN 'stored_probe_invalid' THEN 'stored_probe_invalid'
        WHEN 'source_duration_missing' THEN 'source_duration_missing'
        WHEN 'invalid_cache_identity' THEN 'invalid_cache_identity'
        WHEN 'unsupported' THEN 'unsupported'
        WHEN 'source_unavailable' THEN 'source_unavailable'
        ELSE 'other' END, 1
       WHERE NEW.state = 'failed'
         AND COALESCE(NEW.last_error_code, '') NOT IN ('source_changed','source_superseded')
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
    INSERT INTO analysis_lifecycle_counters(event, reason, count)
      SELECT 'publication', 'validated', 1
       WHERE NEW.state = 'ready' AND NEW.component = 'skip_markers'
      ON CONFLICT(event, reason) DO UPDATE SET count = count + 1;
END;"#,
    r#"CREATE TABLE IF NOT EXISTS subtitle_source_publications (
 file_id INTEGER NOT NULL, source_size INTEGER NOT NULL, source_mtime INTEGER NOT NULL,
 source_attestation TEXT NOT NULL, node_id TEXT NOT NULL, ordinal INTEGER NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('pgs','text','text_styled')),
 format TEXT NOT NULL CHECK(format IN ('sup','webvtt','matroska')),
 verdict TEXT NOT NULL CHECK(verdict IN ('kept','empty','malformed','transient')),
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
 origin TEXT NOT NULL CHECK(origin IN ('extracted','hydrated')),
 sha256 TEXT NOT NULL DEFAULT '', bytes INTEGER NOT NULL DEFAULT 0 CHECK(bytes >= 0),
 published_at_ms INTEGER NOT NULL,
 PRIMARY KEY(file_id, source_size, source_mtime, node_id, ordinal, format)
) STRICT;"#,
    r#"CREATE INDEX IF NOT EXISTS subtitle_source_publications_stamp ON subtitle_source_publications(file_id, source_size, source_mtime, ordinal, format);"#,
    r#"CREATE INDEX IF NOT EXISTS subtitle_source_publications_node ON subtitle_source_publications(node_id, file_id);"#,
    r#"CREATE TRIGGER IF NOT EXISTS subtitle_source_publications_delete_source AFTER DELETE ON files BEGIN
 DELETE FROM subtitle_source_publications WHERE file_id = OLD.id;
 END;"#,
    r#"CREATE TRIGGER IF NOT EXISTS subtitle_source_publications_supersede_source AFTER UPDATE OF size, mtime ON files
 WHEN OLD.size <> NEW.size OR OLD.mtime <> NEW.mtime BEGIN
 DELETE FROM subtitle_source_publications WHERE file_id = NEW.id AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
 END;"#,
    r#"CREATE TABLE IF NOT EXISTS subtitle_source_repair_epochs (
 file_id INTEGER NOT NULL, source_size INTEGER NOT NULL, source_mtime INTEGER NOT NULL,
 pipeline_version TEXT NOT NULL, next_epoch INTEGER NOT NULL CHECK(next_epoch >= 0),
 last_1_ms INTEGER, last_2_ms INTEGER, last_3_ms INTEGER,
 PRIMARY KEY(file_id, source_size, source_mtime, pipeline_version)
) STRICT;"#,
    r#"CREATE TRIGGER IF NOT EXISTS subtitle_source_repair_epochs_advance
 AFTER UPDATE OF state ON analysis_requests
 WHEN OLD.state = 'ready' AND NEW.state = 'cancelled'
  AND NEW.component = 'subtitle_source'
  AND NEW.last_error_code IN ('artifact_lost','coverage_incomplete') BEGIN
 INSERT INTO subtitle_source_repair_epochs
  (file_id, source_size, source_mtime, pipeline_version,
   next_epoch, last_1_ms, last_2_ms, last_3_ms)
 VALUES (NEW.file_id, NEW.source_size, NEW.source_mtime, NEW.pipeline_version,
         1, NEW.updated_at_ms, NULL, NULL)
 ON CONFLICT(file_id, source_size, source_mtime, pipeline_version)
 DO UPDATE SET next_epoch = next_epoch + 1,
               last_3_ms = last_2_ms, last_2_ms = last_1_ms,
               last_1_ms = NEW.updated_at_ms;
 END;"#,
    r#"CREATE TRIGGER IF NOT EXISTS subtitle_source_repair_epochs_delete_source AFTER DELETE ON files BEGIN
 DELETE FROM subtitle_source_repair_epochs WHERE file_id = OLD.id;
 END;"#,
    r#"CREATE TRIGGER IF NOT EXISTS subtitle_source_repair_epochs_supersede_source AFTER UPDATE OF size, mtime ON files
 WHEN OLD.size <> NEW.size OR OLD.mtime <> NEW.mtime BEGIN
 DELETE FROM subtitle_source_repair_epochs WHERE file_id = NEW.id
  AND (source_size <> NEW.size OR source_mtime <> NEW.mtime);
 END;"#,
];

pub(super) fn subtitle_source_schema_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(SUBTITLE_SOURCE_SCHEMA_STATEMENTS)
}

const ANALYSIS_REQUEST_IDENTITY_STATEMENTS: &[&str] =
    &["ALTER TABLE analysis_requests ADD COLUMN video_identity TEXT NOT NULL DEFAULT ''"];

const CONTENT_ANALYSIS_REPAIR_STATEMENTS: &[&str] = &[
    "ALTER TABLE cluster_fragment_index_jobs ADD COLUMN index_retry_deadline_ms INTEGER NOT NULL DEFAULT 0",
    "ALTER TABLE cluster_fragment_index_jobs ADD COLUMN index_diagnostic_json TEXT NOT NULL DEFAULT ''",
    r#"CREATE TABLE analysis_index_repairs (
        repair_revision       TEXT NOT NULL,
        file_id               INTEGER NOT NULL,
        source_size           INTEGER NOT NULL,
        source_mtime          INTEGER NOT NULL,
        source_sha256         TEXT NOT NULL,
        pipeline_sha256       TEXT NOT NULL,
        target_node_id        TEXT NOT NULL,
        video_identity        TEXT NOT NULL,
        predecessor_cache_key TEXT NOT NULL,
        predecessor_fence     INTEGER NOT NULL,
        successor_request_id  TEXT NOT NULL,
        created_at_ms         INTEGER NOT NULL,
        PRIMARY KEY (
          repair_revision, file_id, source_size, source_mtime, source_sha256,
          pipeline_sha256, target_node_id
        )
    ) STRICT"#,
    "CREATE INDEX analysis_index_repairs_successor ON analysis_index_repairs(successor_request_id)",
    r#"CREATE TRIGGER analysis_index_repairs_delete_source AFTER DELETE ON files
       BEGIN
         DELETE FROM analysis_index_repairs WHERE file_id = OLD.id;
       END"#,
    "DROP INDEX IF EXISTS analysis_requests_one_active_forced_successor",
    "DROP INDEX IF EXISTS analysis_requests_one_active_source",
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_source
        ON analysis_requests(file_id, source_size, source_mtime, component,
                             pipeline_version, video_identity,
                             requested_generation, target_node_id)
        WHERE state IN ('queued', 'running', 'submitted')"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_forced_skip_successor
        ON analysis_requests(file_id, source_size, source_mtime, component)
        WHERE component = 'skip_markers' AND force_rebuild = 1
          AND state IN ('queued', 'running', 'submitted')"#,
    r#"CREATE UNIQUE INDEX analysis_requests_one_active_forced_fragment_successor
        ON analysis_requests(file_id, source_size, source_mtime, component,
                             pipeline_version, video_identity)
        WHERE component = 'fragment_index' AND force_rebuild = 1
          AND state IN ('queued', 'running', 'submitted')"#,
];

pub(super) fn analysis_request_identity_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(ANALYSIS_REQUEST_IDENTITY_STATEMENTS)
}

pub(super) fn content_analysis_repair_migration_statements(
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    migration_statements(CONTENT_ANALYSIS_REPAIR_STATEMENTS)
}

/// Whether the complete v22 analysis shape is already installed.
///
/// The bootstrap schema transaction lands before `cluster_meta` is seeded. A
/// process crash in that narrow gap, or an acknowledged bootstrap whose reply
/// is lost, must therefore be safely retryable even though v22 contains table
/// rebuilds and `ALTER TABLE ADD COLUMN` statements that are not independently
/// idempotent. The same predicate lets a schema coordinator settle a v21
/// marker after observing that another coordinator already installed v22.
pub(super) const ANALYSIS_COMPONENT_SCHEMA_CURRENT_SQL: &str = r#"
SELECT
    (SELECT COUNT(*) FROM pragma_table_info('cluster_fragment_index_jobs')
      WHERE name IN ('priority','trigger','target_node_id'))
  + (SELECT COUNT(*) FROM pragma_table_info('cluster_fragment_index_jobs')
      WHERE (name = 'cache_key' AND pk = 1)
         OR (name = 'target_node_id' AND pk = 2))
  + (SELECT COUNT(*) FROM pragma_table_info('timeline_annotation_sets')
      WHERE name = 'publication_priority')
  + (SELECT COUNT(*) FROM pragma_table_info('analysis_requests')
      WHERE name IN ('pipeline_version','requested_generation',
                     'expected_predecessor_generation','priority','trigger',
                     'cancel_requested'))
  + (SELECT COUNT(*) FROM sqlite_master
      WHERE type = 'table' AND name IN
        ('analysis_attempts','cluster_fragment_index_heads',
         'analysis_lifecycle_counters')) AS count
"#;

/// What [`ANALYSIS_COMPONENT_SCHEMA_CURRENT_SQL`] counts when every part of the
/// current analysis shape is installed.
///
/// It has two callers with different questions — the bootstrap idempotency
/// check here, and the v21 stale-marker predicate in `hiqlite.rs` — and they
/// used to carry the number separately. One of them was then updated and the
/// other was not.
///
/// It counts **v22's** objects and nothing later, which is the only thing that
/// makes it usable as a v21 stale-marker predicate. The attempt-history column
/// was briefly added here and it was wrong twice over: a tree can be a
/// perfectly current v22 shape without it, and counting it made every
/// migration fixture that winds the marker back — but keeps the bootstrapped
/// current tables — read as "not v22" and replay v22's DDL against tables that
/// already had it. Later shapes get their own guards; this one stays pinned to
/// the version it is named for.
pub(super) const ANALYSIS_COMPONENT_SCHEMA_OBJECTS: i64 = 15;

pub(super) async fn analysis_component_schema_is_current(
    client: &hiqlite::Client,
) -> Result<bool, StoreError> {
    validate_sql(ANALYSIS_COMPONENT_SCHEMA_CURRENT_SQL)?;
    let rows = client
        .query_consistent_map::<SchemaCountRow, _>(ANALYSIS_COMPONENT_SCHEMA_CURRENT_SQL, params!())
        .await
        .map_err(database_error)?;
    Ok(rows.len() == 1 && rows[0].0 == ANALYSIS_COMPONENT_SCHEMA_OBJECTS)
}

/// Counts the two tables only v47's step creates. That step is one Raft
/// transaction, so a tree holding both carries the whole v47 shape (the
/// rebuilt `analysis_requests` that admits `subtitle_source`, its triggers,
/// and the publication and repair-epoch ledgers) and a tree holding neither
/// carries none of it.
pub(super) const SUBTITLE_SOURCE_SCHEMA_CURRENT_SQL: &str = r#"
SELECT COUNT(*) AS count FROM sqlite_master
 WHERE type = 'table'
   AND name IN ('subtitle_source_publications', 'subtitle_source_repair_epochs')
"#;

pub(super) const SUBTITLE_SOURCE_SCHEMA_OBJECTS: i64 = 2;

async fn subtitle_source_schema_is_current(client: &hiqlite::Client) -> Result<bool, StoreError> {
    validate_sql(SUBTITLE_SOURCE_SCHEMA_CURRENT_SQL)?;
    let rows = client
        // authority: a stale replica could miss a committed v47 step and replay its table rebuild.
        .query_consistent_map::<SchemaCountRow, _>(SUBTITLE_SOURCE_SCHEMA_CURRENT_SQL, params!())
        .await
        .map_err(database_error)?;
    Ok(rows.len() == 1 && rows[0].0 == SUBTITLE_SOURCE_SCHEMA_OBJECTS)
}

/// Install the complete analysis schema on a fresh cluster: the v12-v42 shape
/// in one transaction, then v47's subtitle-source step in a second.
///
/// Bootstrap stamps `cluster_meta` at `AUTH_SCHEMA_VERSION` directly, so every
/// step the migration chain would have run has to happen here too. A step left
/// out is never run afterwards, because the stamped version says it already
/// was. Each half has its own presence guard, so a bootstrap retried after a
/// cancelled future resumes wherever the first attempt stopped.
/// `fresh_bootstrap_matches_the_migration_chain_from_a_frozen_v42_tree`
/// holds this to the chain: it fails when a fresh bootstrap and a frozen
/// schema-42 tree migrated through the real chain differ in any object.
pub(super) async fn install_schema(client: &hiqlite::Client) -> Result<(), StoreError> {
    if !analysis_component_schema_is_current(client).await? {
        install_analysis_base_schema(client).await?;
    }
    if !subtitle_source_schema_is_current(client).await? {
        client
            .txn(subtitle_source_schema_migration_statements()?)
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
    }
    client
        .execute(
            super::fragment_index_cluster::ANALYSIS_RESULT_TARGET_FORCE_SCHEMA,
            params!(),
        )
        .await
        .map_err(database_error)?;
    Ok(())
}

async fn install_analysis_base_schema(client: &hiqlite::Client) -> Result<(), StoreError> {
    let mut statements = fragment_index_schema_migration_statements()?;
    statements.extend(analysis_request_schema_migration_statements()?);
    statements.extend(analysis_history_index_migration_statements()?);
    statements.extend(analysis_component_migration_statements()?);
    statements.extend(analysis_attempt_errors_migration_statements()?);
    statements.extend(analysis_request_identity_migration_statements()?);
    statements.extend(analysis_terminal_identity_index_migration_statements()?);
    statements.extend(content_analysis_repair_migration_statements()?);
    client
        .txn(statements)
        .await
        .map_err(database_error)?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(database_error)?;
    Ok(())
}

const JOB_COLS: &str = "cache_key, file_id, source_size, source_mtime, source_sha256,
    pipeline_sha256, priority, trigger, target_node_id,
    state, COALESCE(owner_node_id, '') AS owner_node_id, fence,
    COALESCE(lease_expires_ms, 0) AS lease_expires_ms, attempts, not_before_ms,
    created_at_ms, updated_at_ms, COALESCE(last_error_code, '') AS last_error_code,
    attempt_errors, index_retry_deadline_ms, index_diagnostic_json";

struct JobRow(ClusterFragmentIndexJob);

impl From<&mut Row<'_>> for JobRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(ClusterFragmentIndexJob {
            cache_key: row.get("cache_key"),
            file_id: row.get("file_id"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            source_sha256: row.get("source_sha256"),
            pipeline_sha256: row.get("pipeline_sha256"),
            priority: row.get("priority"),
            trigger: row.get("trigger"),
            target_node_id: row.get("target_node_id"),
            state: row.get("state"),
            owner_node_id: row.get("owner_node_id"),
            fence: row.get("fence"),
            lease_expires_ms: row.get("lease_expires_ms"),
            attempts: row.get("attempts"),
            not_before_ms: row.get("not_before_ms"),
            created_at_ms: row.get("created_at_ms"),
            updated_at_ms: row.get("updated_at_ms"),
            last_error_code: row.get("last_error_code"),
            attempt_errors: row.get("attempt_errors"),
            index_retry_deadline_ms: row.get("index_retry_deadline_ms"),
            index_diagnostic_json: row.get("index_diagnostic_json"),
        })
    }
}

struct RepairCandidateRow(AnalysisIndexRepairCandidate);

impl From<&mut Row<'_>> for RepairCandidateRow {
    fn from(row: &mut Row<'_>) -> Self {
        let mut candidate = AnalysisIndexRepairCandidate {
            candidate_id: String::new(),
            repair_revision: super::CONTENT_ANALYSIS_REPAIR_REVISION.to_owned(),
            predecessor_cache_key: row.get("cache_key"),
            target_node_id: row.get("target_node_id"),
            predecessor_fence: row.get("fence"),
            predecessor_updated_at_ms: row.get("updated_at_ms"),
            file_id: row.get("file_id"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            source_sha256: row.get("source_sha256"),
            pipeline_sha256: row.get("pipeline_sha256"),
            pipeline_version: row.get("pipeline_version"),
            video_identity: row.get("video_identity"),
            cause: row.get("cause"),
            eligibility: String::new(),
            successor_request_id: row.get("successor_request_id"),
        };
        let already_ready = row.get::<i64>("already_ready") != 0;
        let identities = row.get::<i64>("identity_count");
        candidate.eligibility = if !candidate.successor_request_id.is_empty() {
            "already_created"
        } else if already_ready {
            "already_ready"
        } else if candidate.pipeline_version.is_empty()
            || candidate.video_identity.is_empty()
            || identities != 1
        {
            "identity_unresolved"
        } else {
            "eligible"
        }
        .to_owned();
        candidate.candidate_id = candidate.recompute_id();
        Self(candidate)
    }
}

const REQUEST_COLS: &str = "request_id, file_id, source_size, source_mtime, component,
    pipeline_version, video_identity, requested_generation, expected_predecessor_generation,
    priority, trigger, force_rebuild,
    target_node_id, state, COALESCE(owner_node_id, '') AS owner_node_id,
    fence, COALESCE(lease_expires_ms, 0) AS lease_expires_ms, attempts, not_before_ms,
    COALESCE(result_cache_key, '') AS result_cache_key,
    COALESCE(last_error_code, '') AS last_error_code, cancel_requested,
    created_at_ms, updated_at_ms";

struct RequestRow(AnalysisRequest);

struct SubtitleSourcePublicationRow(SubtitleSourcePublication);

struct SubtitleBackfillCandidateRow(SubtitleBackfillCandidate);

struct SubtitleBackfillDiagnosticsRow(SubtitleBackfillDiagnostics);

impl From<&mut Row<'_>> for SubtitleBackfillDiagnosticsRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(SubtitleBackfillDiagnostics {
            lease_holder: row.get("lease_holder"),
            remaining_files: row.get("remaining_files"),
            remaining_bytes: row.get("remaining_bytes"),
        })
    }
}

impl From<&mut Row<'_>> for SubtitleBackfillCandidateRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(SubtitleBackfillCandidate {
            file_id: row.get("file_id"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            scanned_at: row.get("scanned_at"),
            uncovered_ordinals: row.get("uncovered_ordinals"),
        })
    }
}

impl From<&mut Row<'_>> for SubtitleSourcePublicationRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(SubtitleSourcePublication {
            file_id: row.get("file_id"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            source_attestation: row.get("source_attestation"),
            node_id: row.get("node_id"),
            ordinal: row.get("ordinal"),
            kind: row.get("kind"),
            format: row.get("format"),
            verdict: row.get("verdict"),
            attempts: row.get("attempts"),
            origin: row.get("origin"),
            sha256: row.get("sha256"),
            bytes: row.get("bytes"),
            published_at_ms: row.get("published_at_ms"),
        })
    }
}

impl From<&mut Row<'_>> for RequestRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(AnalysisRequest {
            request_id: row.get("request_id"),
            file_id: row.get("file_id"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            component: row.get("component"),
            pipeline_version: row.get("pipeline_version"),
            video_identity: row.get("video_identity"),
            requested_generation: row.get("requested_generation"),
            expected_predecessor_generation: row.get("expected_predecessor_generation"),
            priority: row.get("priority"),
            trigger: row.get("trigger"),
            force_rebuild: row.get::<i64>("force_rebuild") != 0,
            target_node_id: row.get("target_node_id"),
            state: row.get("state"),
            owner_node_id: row.get("owner_node_id"),
            fence: row.get("fence"),
            lease_expires_ms: row.get("lease_expires_ms"),
            attempts: row.get("attempts"),
            not_before_ms: row.get("not_before_ms"),
            result_cache_key: row.get("result_cache_key"),
            last_error_code: row.get("last_error_code"),
            cancel_requested: row.get::<i64>("cancel_requested") != 0,
            created_at_ms: row.get("created_at_ms"),
            updated_at_ms: row.get("updated_at_ms"),
        })
    }
}

struct AttemptRow(AnalysisAttempt);

impl From<&mut Row<'_>> for AttemptRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(AnalysisAttempt {
            request_id: row.get("request_id"),
            attempt: row.get("attempt"),
            claim_node_id: row.get("claim_node_id"),
            claim_epoch: row.get("claim_epoch"),
            claim_expires_at_ms: row.get("claim_expires_at_ms"),
            phase: row.get("phase"),
            started_at_ms: row.get("started_at_ms"),
            phase_updated_at_ms: row.get("phase_updated_at_ms"),
            terminal_code: row.get("terminal_code"),
        })
    }
}

fn valid_analysis_phase(phase: &str) -> bool {
    matches!(
        phase,
        "claimed"
            | "source_probe"
            | "hashing"
            | "staged"
            | "publishing"
            | "retry_wait"
            | "published"
            | "failed"
            | "canceled"
            | "stale"
    )
}

struct LabelRow(AnalysisFileLabel);

impl From<&mut Row<'_>> for LabelRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(AnalysisFileLabel {
            file_id: row.get("file_id"),
            item_id: row.get("item_id"),
            title: row.get("title"),
        })
    }
}

struct HistoryRow(AnalysisHistoryRow, AnalysisHistoryCursor, i64);

impl From<&mut Row<'_>> for HistoryRow {
    fn from(row: &mut Row<'_>) -> Self {
        let history = AnalysisHistoryRow {
            row_key: row.get("row_key"),
            request_id: row.get("request_id"),
            job_id: row.get("job_id"),
            file_id: row.get("file_id"),
            item_id: row.get("item_id"),
            title: row.get("title"),
            component: row.get("component"),
            force_rebuild: row.get::<i64>("force_rebuild") != 0,
            target_node_id: row.get("target_node_id"),
            request_state: row.get("request_state"),
            job_state: row.get("job_state"),
            state: row.get("state"),
            disposition: row.get("disposition"),
            action: row.get("action"),
            owner_node_id: row.get("owner_node_id"),
            claim_epoch: row.get("claim_epoch"),
            lease_expires_ms: row.get("lease_expires_ms"),
            attempts: row.get("attempts"),
            not_before_ms: row.get("not_before_ms"),
            request_error_code: row.get("request_error_code"),
            job_error_code: row.get("job_error_code"),
            created_at_ms: row.get("created_at_ms"),
            updated_at_ms: row.get("updated_at_ms"),
            pipeline_version: row.get("pipeline_version"),
            requested_generation: row.get("requested_generation"),
            priority: row.get("priority"),
            trigger: row.get("trigger"),
            cancel_requested: row.get::<i64>("cancel_requested") != 0,
            phase: row.get("phase"),
            source_size: row.get("source_size"),
            job_attempt_errors: row.get("job_attempt_errors"),
            index_retry_deadline_ms: row.get("index_retry_deadline_ms"),
            index_diagnostic_json: row.get("index_diagnostic_json"),
        };
        let cursor = AnalysisHistoryCursor {
            sort_rank: row.get("sort_rank"),
            updated_at_ms: history.updated_at_ms,
            row_key: history.row_key.clone(),
        };
        Self(history, cursor, row.get("filtered_total"))
    }
}

struct StatusSummaryRow(AnalysisStatusSummary);

impl From<&mut Row<'_>> for StatusSummaryRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(AnalysisStatusSummary {
            total: row.get("total"),
            working: row.get("working"),
            queued: row.get("queued"),
            running: row.get("running"),
            submitted: row.get("submitted"),
            attention: row.get("attention"),
            expected: row.get("expected"),
            ready: row.get("ready"),
            latest_error_code: row.get("latest_error_code"),
            latest_error_file_id: row.get("latest_error_file_id"),
            latest_error_updated_at_ms: row.get("latest_error_updated_at_ms"),
        })
    }
}

fn analysis_filter_code(filter: AnalysisHistoryFilter) -> i64 {
    match filter {
        AnalysisHistoryFilter::All => 0,
        AnalysisHistoryFilter::Working => 1,
        AnalysisHistoryFilter::Attention => 2,
        AnalysisHistoryFilter::Ready => 3,
        AnalysisHistoryFilter::Expected => 4,
        AnalysisHistoryFilter::Counted => 5,
    }
}

fn analysis_search_pattern(search: &str) -> String {
    let escaped = search
        .trim()
        .to_lowercase()
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    if escaped.is_empty() {
        String::new()
    } else {
        format!("%{escaped}%")
    }
}

fn analysis_state_pattern(states: &[String]) -> String {
    if states.is_empty() {
        String::new()
    } else {
        format!(",{},", states.join(","))
    }
}

struct SourceRow(FragmentIndexSourceObservation);

impl From<&mut Row<'_>> for SourceRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(FragmentIndexSourceObservation {
            node_id: row.get("node_id"),
            file_id: row.get("file_id"),
            object_version: row.get("object_version"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            source_sha256: row.get("source_sha256"),
            observed_at_ms: row.get("observed_at_ms"),
        })
    }
}

struct ArtifactRow(ClusterFragmentIndexArtifact);

impl From<&mut Row<'_>> for ArtifactRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(ClusterFragmentIndexArtifact {
            cache_key: row.get("cache_key"),
            file_id: row.get("file_id"),
            source_size: row.get("source_size"),
            source_mtime: row.get("source_mtime"),
            source_sha256: row.get("source_sha256"),
            pipeline_sha256: row.get("pipeline_sha256"),
            blob_sha256: row.get("blob_sha256"),
            bytes: row.get("bytes"),
            built_by_node_id: row.get("built_by_node_id"),
            built_at_ms: row.get("built_at_ms"),
        })
    }
}

/// An artifact row paired with the logical key that resolved to it.
struct LogicalArtifactRow(String, ClusterFragmentIndexArtifact);

impl From<&mut Row<'_>> for LogicalArtifactRow {
    fn from(row: &mut Row<'_>) -> Self {
        let logical = row.get("logical_cache_key");
        Self(logical, ArtifactRow::from(row).0)
    }
}

struct LocationRow(ClusterFragmentIndexLocation);

impl From<&mut Row<'_>> for LocationRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(ClusterFragmentIndexLocation {
            cache_key: row.get("cache_key"),
            node_id: row.get("node_id"),
            bytes: row.get("bytes"),
            verified_at_ms: row.get("verified_at_ms"),
            last_seen_at_ms: row.get("last_seen_at_ms"),
        })
    }
}

struct CacheKeyRow(String);

struct BuilderRow(String);

impl From<&mut Row<'_>> for BuilderRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("built_by_node_id"))
    }
}

impl From<&mut Row<'_>> for CacheKeyRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("cache_key"))
    }
}

fn valid_hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_request(request: &NewAnalysisRequest) -> bool {
    new_analysis_request_id_is_valid(&request.request_id)
        && request.file_id > 0
        && request.source_size >= 0
        && matches!(
            request.component.as_str(),
            "fragment_index" | "skip_markers" | "subtitle_source"
        )
        && !request.pipeline_version.is_empty()
        && request.pipeline_version.len() <= 128
        && !request.requested_generation.is_empty()
        && request.requested_generation.len() <= 128
        && matches!(
            request.priority.as_str(),
            "normal" | "forced" | "foreground"
        )
        && matches!(
            request.trigger.as_str(),
            "admin" | "background" | "playback"
        )
        && (request.force_rebuild == (request.priority == "forced"))
        && !(request.component == "subtitle_source" && request.force_rebuild)
        && (request.priority != "foreground"
            || matches!(
                request.component.as_str(),
                "subtitle_source" | "fragment_index"
            ))
        && (request.trigger != "playback"
            || matches!(
                request.component.as_str(),
                "subtitle_source" | "fragment_index"
            ))
        && request.target_node_id.len() <= 128
        && ((matches!(
            request.component.as_str(),
            "skip_markers" | "subtitle_source"
        ) && request.target_node_id.is_empty())
            || (request.component == "fragment_index" && !request.target_node_id.is_empty()))
}

/// The source attestations a batch of availability probes names, by node.
const AVAILABILITY_SOURCES_SQL: &str =
    "SELECT node_id, file_id, object_version, source_size, source_mtime,
            source_sha256, observed_at_ms
       FROM cluster_fragment_index_sources
      WHERE node_id = $1
        AND file_id IN (SELECT CAST(value AS INTEGER) FROM json_each($2))
        AND object_version IN (SELECT value FROM json_each($3))";

/// The current artefact generation behind each logical cache key.
const AVAILABILITY_ARTIFACTS_SQL: &str =
    "SELECT k.value AS logical_cache_key, a.cache_key, a.file_id, a.source_size,
            a.source_mtime, a.source_sha256, a.pipeline_sha256, a.blob_sha256,
            a.bytes, a.built_by_node_id, a.built_at_ms
       FROM json_each($1) k
       JOIN cluster_fragment_index_artifacts a
         ON a.cache_key = COALESCE((
              SELECT h.generation_cache_key
                FROM cluster_fragment_index_heads h
               WHERE h.logical_cache_key = k.value
            ), k.value)";

impl HiqliteAuthStore {
    /// [`ClusterFragmentIndexStore::cluster_fragment_index_availability`]
    /// answered from this node's replica, for [`super::CatalogueReader`]'s
    /// bounded path only. Item detail's artefact fallback is an advisory badge
    /// (playback's source open stays authoritative), so it is a catalogue
    /// fact under the reader's lag bound rather than two leader round trips
    /// per page.
    pub(super) async fn local_cluster_fragment_index_availability(
        &self,
        node_id: &str,
        probes: &[crate::store::ClusterIndexAvailabilityProbe],
    ) -> Result<Vec<bool>, StoreError> {
        self.cluster_index_availability_read(
            "local_cluster_fragment_index_availability",
            node_id,
            probes,
            false,
        )
        .await
    }

    async fn cluster_index_availability_read(
        &self,
        method: &'static str,
        node_id: &str,
        probes: &[crate::store::ClusterIndexAvailabilityProbe],
        consistent: bool,
    ) -> Result<Vec<bool>, StoreError> {
        use crate::store::fragment_index_cluster::{
            check_cluster_index_availability_batch, cluster_index_availability_answers,
            cluster_index_availability_keys,
        };
        check_cluster_index_availability_batch(probes)?;
        if probes.is_empty() {
            return Ok(Vec::new());
        }
        crate::store::record_http_cluster_index_availability_call();
        let file_ids: Vec<i64> = probes.iter().map(|probe| probe.file_id).collect();
        let versions: Vec<&str> = probes
            .iter()
            .map(|probe| probe.object_version.as_str())
            .collect();
        let file_ids = serde_json::to_string(&file_ids).map_err(database_error)?;
        let versions = serde_json::to_string(&versions).map_err(database_error)?;
        let params = params!(node_id, file_ids, versions);
        let sources = if consistent {
            self.client()
                // authority: the reader's fallback when no bounded proof holds.
                .query_consistent_map::<SourceRow, _>(method, AVAILABILITY_SOURCES_SQL, params)
                .await?
        } else {
            self.client()
                .query_map::<SourceRow, _>(method, AVAILABILITY_SOURCES_SQL, params)
                .await?
        };
        let attested: Vec<FragmentIndexSourceObservation> =
            sources.into_iter().map(|row| row.0).collect();
        let keyed = cluster_index_availability_keys(probes, &attested);
        let keys: Vec<&str> = keyed
            .iter()
            .flatten()
            .map(|(key, _)| key.as_str())
            .collect();
        if keys.is_empty() {
            return Ok(vec![false; probes.len()]);
        }
        let keys = serde_json::to_string(&keys).map_err(database_error)?;
        let rows = if consistent {
            self.client()
                // authority: the reader's fallback when no bounded proof holds.
                .query_consistent_map::<LogicalArtifactRow, _>(
                    method,
                    AVAILABILITY_ARTIFACTS_SQL,
                    params!(keys),
                )
                .await?
        } else {
            self.client()
                .query_map::<LogicalArtifactRow, _>(
                    method,
                    AVAILABILITY_ARTIFACTS_SQL,
                    params!(keys),
                )
                .await?
        };
        let artifacts: Vec<(String, ClusterFragmentIndexArtifact)> =
            rows.into_iter().map(|row| (row.0, row.1)).collect();
        Ok(cluster_index_availability_answers(
            probes, &keyed, &artifacts,
        ))
    }
}

impl HiqliteAuthStore {
    /// Cancel the active analysis requests `target` selects (`$1` is the
    /// time, the rest its own parameters) with `node_removed`.
    async fn retire_analysis_requests_where(
        &self,
        method: &'static str,
        target: &str,
        params: Vec<hiqlite::Param>,
    ) -> Result<u64, StoreError> {
        let results = self
            .client()
            .txn(
                method,
                vec![
                    (
                        format!(
                            "UPDATE analysis_attempts
                            SET phase = 'canceled', phase_updated_at_ms = $1,
                                terminal_code = 'node_removed'
                          WHERE (request_id, claim_epoch) IN (
                            SELECT request_id, fence FROM analysis_requests
                             WHERE {target}
                               AND state IN ('queued', 'running', 'submitted'))"
                        ),
                        params.clone(),
                    ),
                    (
                        format!(
                            "UPDATE analysis_requests
                            SET state = 'cancelled', owner_node_id = NULL,
                                lease_expires_ms = NULL, fence = fence + 1,
                                cancel_requested = 1, last_error_code = 'node_removed',
                                updated_at_ms = $1
                          WHERE {target}
                            AND state IN ('queued', 'running', 'submitted')"
                        ),
                        params,
                    ),
                ],
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(results.get(1).copied().unwrap_or_default() as u64)
    }

    /// [`Self::retire_analysis_requests_where`] for every node membership
    /// has removed, and the settlement of the queued jobs that wait for one. A
    /// store used before membership created `cluster_nodes` (the store
    /// contract, a fresh install) has no removed node to consult.
    async fn retire_requests_of_removed_nodes(
        &self,
        method: &'static str,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        let membership = self
            .client()
            // authority: retirement needs committed membership schema before treating removed-target authority as absent.
            .query_consistent_map::<SchemaCountRow, _>(
                method,
                "SELECT COUNT(*) AS count FROM sqlite_master
                  WHERE type = 'table' AND name = 'cluster_nodes'",
                params!(),
            )
            .await?
            .first()
            .is_some_and(|row| row.0 != 0);
        if !membership {
            return Ok(0);
        }
        // Every pass asks this, and a removed node almost never has a request
        // left. Replicating the update regardless would make every node apply
        // a statement that changes nothing.
        let owed = self
            .client()
            // authority: a removed node's committed request must not be missed through replica lag.
            .query_consistent_map::<SchemaCountRow, _>(
                method,
                "SELECT EXISTS (SELECT 1 FROM analysis_requests
                   WHERE target_node_id <> '' AND target_node_id IN (
                     SELECT node_id FROM cluster_nodes WHERE removed_at IS NOT NULL)
                     AND state IN ('queued', 'running', 'submitted')) AS count",
                params!(),
            )
            .await?
            .first()
            .is_some_and(|row| row.0 != 0);
        let retired = if owed {
            self.retire_analysis_requests_where(
                method,
                "target_node_id <> '' AND target_node_id IN (
                   SELECT node_id FROM cluster_nodes WHERE removed_at IS NOT NULL)",
                params!(now_ms),
            )
            .await?
        } else {
            0
        };
        // Their queued jobs after the requests: cancelling a job ends the
        // request waiting on it, which would then lose its `node_removed`.
        // Housekeeping beside the requests, so a failure here is only logged.
        match super::background_jobs::settle_jobs_of_departed_nodes(self, now_ms).await {
            Ok(0) => {}
            Ok(settled) => tracing::info!(settled, "settled a removed node's queued jobs"),
            Err(error) => tracing::warn!(%error, "settling a removed node's queued jobs"),
        }
        Ok(retired)
    }
}

async fn matching_analysis_request(
    store: &HiqliteAuthStore,
    request: &NewAnalysisRequest,
) -> Result<Option<AnalysisRequest>, StoreError> {
    Ok(store
        .client()
        .query_consistent_map::<RequestRow, _>(
            "enqueue_analysis_request_with",
            format!(
                "SELECT {REQUEST_COLS} FROM analysis_requests
                  WHERE file_id = $1 AND source_size = $2 AND source_mtime = $3
                    AND component = $4
                    AND EXISTS (SELECT 1 FROM files WHERE id = $1 AND size = $2 AND mtime = $3)
                    AND ((pipeline_version = $5 AND requested_generation = $6
                          AND target_node_id = $7)
                      OR (force_rebuild = 1 AND pipeline_version = $5
                        AND target_node_id = $7
                        AND state IN ('queued', 'running', 'submitted', 'ready')))
                    AND video_identity = $8
                    AND (request_id = $9
                      OR state IN ('queued', 'running', 'submitted')
                      OR ($10 = 0 AND requested_generation = $6)
                      OR ($10 = 0 AND force_rebuild = 1 AND state = 'ready'
                        AND pipeline_version = $5 AND target_node_id = $7))
                  ORDER BY CASE WHEN request_id = $9 THEN 0
                      WHEN force_rebuild = 1
                        AND state IN ('queued', 'running', 'submitted') THEN 1
                      WHEN state IN ('queued', 'running', 'submitted') THEN 2
                      ELSE 3 END,
                    created_at_ms DESC, request_id DESC LIMIT 1"
            ),
            params!(
                request.file_id,
                request.source_size,
                request.source_mtime,
                &request.component,
                &request.pipeline_version,
                &request.requested_generation,
                &request.target_node_id,
                &request.video_identity,
                &request.request_id,
                if request.force_rebuild { 1_i64 } else { 0_i64 }
            ),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0))
}

#[async_trait]
impl ClusterFragmentIndexStore for HiqliteAuthStore {
    async fn subtitle_backfill_diagnostics(
        &self,
        now_ms: i64,
    ) -> Result<SubtitleBackfillDiagnostics, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<SubtitleBackfillDiagnosticsRow, _>(
                "subtitle_backfill_diagnostics",
                SUBTITLE_BACKFILL_DIAGNOSTICS,
                params!(now_ms),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0)
            .unwrap_or_default())
    }

    async fn subtitle_backfill_candidates(
        &self,
        after_scanned_at: i64,
        after_id: i64,
        now_ms: i64,
        limit: i64,
    ) -> Result<Vec<SubtitleBackfillCandidate>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<SubtitleBackfillCandidateRow, _>(
                "subtitle_backfill_candidates",
                SUBTITLE_BACKFILL_CANDIDATES,
                params!(
                    after_scanned_at,
                    after_id,
                    now_ms.saturating_sub(SUBTITLE_BACKFILL_TERMINAL_SETTLE_MS),
                    limit.clamp(1, 128)
                ),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn subtitle_backfill_queued(
        &self,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<i64, StoreError> {
        // A local replica read: it only sizes the backfill runway. See the
        // trait method for why a stale answer is safe.
        Ok(self
            .client()
            .query_map::<SchemaCountRow, _>(
                "subtitle_backfill_queued",
                super::fragment_index_cluster::subtitle_backfill_queued_sql(),
                params!(super::live_engines_param(live_engines)),
            )
            .await?
            .into_iter()
            .next()
            .map_or(0, |row| row.0))
    }

    async fn enqueue_or_promote_subtitle_source_with(
        &self,
        stamp: &SubtitleSourceStamp,
        priority: &str,
        now_ms: i64,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<Option<AnalysisRequest>, StoreError> {
        if stamp.file_id <= 0
            || stamp.source_size < 0
            || stamp.pipeline_version.is_empty()
            || stamp.pipeline_version.len() > 128
            || !matches!(priority, "normal" | "foreground")
        {
            return Err(StoreError::Task(
                "invalid subtitle source request".to_owned(),
            ));
        }
        self.retire_subtitle_source_ready(stamp, now_ms).await?;
        let live = super::live_engines_param(live_engines);
        // See the SQLite twin: runnable work holds the ceiling, stranded
        // fragment-index backlog only the hard bound. Ceiling-first, so
        // $13/$14 bind before $15/$16 (`validate_parameter_order`).
        let stranded = super::fragment_index_cluster::analysis_request_stranded_sql("$15");
        let insert = format!("INSERT OR IGNORE INTO analysis_requests (request_id,file_id,source_size,source_mtime,component,pipeline_version,video_identity,requested_generation,expected_predecessor_generation,priority,trigger,force_rebuild,target_node_id,state,owner_node_id,fence,lease_expires_ms,attempts,not_before_ms,result_cache_key,last_error_code,cancel_requested,created_at_ms,updated_at_ms) SELECT $1,$2,$3,$4,'subtitle_source',$5,'',$1,'',$6,$7,0,'','queued',NULL,0,NULL,0,$8,NULL,NULL,0,$8,$8 WHERE $9 < $10 AND COALESCE((SELECT next_epoch FROM subtitle_source_repair_epochs WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4 AND pipeline_version = $5), 0) = $11 AND COALESCE((SELECT COALESCE(last_1_ms >= $12, 0) + COALESCE(last_2_ms >= $12, 0) + COALESCE(last_3_ms >= $12, 0) FROM subtitle_source_repair_epochs WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4 AND pipeline_version = $5), 0) = $9 AND EXISTS (SELECT 1 FROM files WHERE id = $2 AND size = $3 AND mtime = $4) AND NOT EXISTS (SELECT 1 FROM analysis_requests WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4 AND component = 'subtitle_source' AND pipeline_version = $5 AND state IN ('queued','running','submitted')) AND $13 + CASE WHEN $6 = 'foreground' THEN $14 ELSE 0 END > (SELECT COUNT(*) FROM analysis_requests WHERE state IN ('queued','running','submitted') AND NOT {stranded}) AND $13 * $16 + CASE WHEN $6 = 'foreground' THEN $14 ELSE 0 END > (SELECT COUNT(*) FROM analysis_requests WHERE state IN ('queued','running','submitted'))");
        for _ in 0..4 {
            let repairs = self.client().query_consistent_map::<SubtitleRepairCountsRow, _>("enqueue_or_promote_subtitle_source_with", 
                "SELECT next_epoch AS lifetime, COALESCE(last_1_ms >= $1, 0) + COALESCE(last_2_ms >= $1, 0) + COALESCE(last_3_ms >= $1, 0) AS recent FROM subtitle_source_repair_epochs WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4 AND pipeline_version = $5",
                params!(now_ms.saturating_sub(SUBTITLE_SOURCE_REPAIR_WINDOW_MS), stamp.file_id, stamp.source_size, stamp.source_mtime, &stamp.pipeline_version),
            ).await?.into_iter().next().unwrap_or(SubtitleRepairCountsRow { lifetime: 0, recent: 0 });
            let generation = stamp.generation(repairs.lifetime);
            let trigger = if priority == "foreground" {
                "playback"
            } else {
                "background"
            };
            let results = self.client().txn("enqueue_or_promote_subtitle_source_with", vec![
                ("UPDATE background_predictions SET state = 'adopted', updated_at_ms = $1 WHERE state = 'pending' AND request_id IN (SELECT request_id FROM analysis_requests WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4 AND component = 'subtitle_source' AND pipeline_version = $5 AND state IN ('queued','running','submitted'))".to_owned(),
                 params!(now_ms, stamp.file_id, stamp.source_size, stamp.source_mtime, &stamp.pipeline_version)),
                ("UPDATE analysis_requests SET priority = 'foreground', trigger = 'playback', updated_at_ms = $1 WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4 AND component = 'subtitle_source' AND pipeline_version = $5 AND state = 'queued' AND priority = 'normal' AND $6 = 'foreground'".to_owned(),
                 params!(now_ms, stamp.file_id, stamp.source_size, stamp.source_mtime, &stamp.pipeline_version, priority)),
                (insert.clone(),
                 params!(&generation, stamp.file_id, stamp.source_size, stamp.source_mtime, &stamp.pipeline_version, priority, trigger, now_ms, repairs.recent, SUBTITLE_SOURCE_REPAIR_LIMIT, repairs.lifetime, now_ms.saturating_sub(SUBTITLE_SOURCE_REPAIR_WINDOW_MS), MAX_ANALYSIS_REQUESTS, super::fragment_index_cluster::PLAYBACK_ANALYSIS_HEADROOM, live.clone(), super::fragment_index_cluster::ANALYSIS_BACKLOG_BOUND_FACTOR)),
            ]).await?.into_iter().collect::<Result<Vec<_>, _>>().map_err(database_error)?;
            let _ = results;
            let active = self.client().query_consistent_map::<RequestRow, _>("enqueue_or_promote_subtitle_source_with", 
                format!("SELECT {REQUEST_COLS} FROM analysis_requests WHERE file_id = $1 AND source_size = $2 AND source_mtime = $3 AND component = 'subtitle_source' AND pipeline_version = $4 AND state IN ('queued','running','submitted') ORDER BY created_at_ms DESC LIMIT 1"),
                params!(stamp.file_id, stamp.source_size, stamp.source_mtime, &stamp.pipeline_version),
            ).await?.into_iter().next().map(|row| row.0);
            if active.is_some() {
                return Ok(active);
            }
            let terminal = self
                .client()
                .query_consistent_map::<RequestRow, _>(
                    "enqueue_or_promote_subtitle_source_with",
                    format!("SELECT {REQUEST_COLS} FROM analysis_requests WHERE request_id = $1"),
                    params!(&generation),
                )
                .await?
                .into_iter()
                .next()
                .map(|row| row.0);
            if terminal.is_some() {
                return Ok(terminal);
            }
            if repairs.recent >= SUBTITLE_SOURCE_REPAIR_LIMIT {
                return Ok(None);
            }
        }
        Err(StoreError::Task(
            "subtitle source enqueue changed during retry".to_owned(),
        ))
    }

    async fn retire_subtitle_source_ready(
        &self,
        stamp: &SubtitleSourceStamp,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        const SQL: &str = r#"UPDATE analysis_requests
           SET state = 'cancelled',
               last_error_code = CASE WHEN EXISTS (
                 SELECT 1 FROM subtitle_source_publications p
                 WHERE p.file_id = analysis_requests.file_id
                   AND p.source_size = analysis_requests.source_size
                   AND p.source_mtime = analysis_requests.source_mtime
                   AND p.origin = 'extracted'
               ) THEN 'coverage_incomplete' ELSE 'artifact_lost' END,
               owner_node_id = NULL, lease_expires_ms = NULL, updated_at_ms = $1
         WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4
           AND component = 'subtitle_source' AND pipeline_version = $5
           AND state = 'ready'
           AND (NOT EXISTS (
             SELECT 1 FROM subtitle_source_publications p
             WHERE p.file_id = analysis_requests.file_id
               AND p.source_size = analysis_requests.source_size
               AND p.source_mtime = analysis_requests.source_mtime
               AND p.origin = 'extracted'
           ) OR EXISTS (
             SELECT 1 FROM files AS f,
               json_each(CASE WHEN json_valid(f.subtitle_streams)
                              THEN f.subtitle_streams ELSE '[]' END) AS s
             WHERE f.id = analysis_requests.file_id
               AND f.size = analysis_requests.source_size
               AND f.mtime = analysis_requests.source_mtime
               AND json_type(s.value, '$.index') = 'integer'
               AND CAST(json_extract(s.value, '$.index') AS INTEGER) >= 0
               AND lower(json_extract(s.value, '$.codec')) IN
                   ('hdmv_pgs_subtitle','subrip','srt','ass','ssa','mov_text','webvtt','text')
               AND NOT EXISTS (
                 SELECT 1 FROM subtitle_source_publications AS p
                 WHERE p.file_id = f.id AND p.source_size = f.size
                   AND p.source_mtime = f.mtime
                   AND p.ordinal = CAST(json_extract(s.value, '$.index') AS INTEGER)
                   AND p.origin = 'extracted'
                   AND (p.verdict IN ('kept','empty','malformed')
                        OR (p.verdict = 'transient' AND p.attempts >= 3))
               )
           ))"#;
        let changed = self
            .execute(
                "retire_subtitle_source_ready",
                SQL,
                params!(
                    now_ms,
                    stamp.file_id,
                    stamp.source_size,
                    stamp.source_mtime,
                    &stamp.pipeline_version
                ),
            )
            .await?;
        Ok(changed > 0)
    }

    async fn retire_subtitle_source_ready_for_ordinal(
        &self,
        stamp: &SubtitleSourceStamp,
        ordinal: i64,
        source_attestation: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if ordinal < 0
            || source_attestation.len() != 64
            || !source_attestation
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(StoreError::Task(
                "invalid subtitle source observation".to_owned(),
            ));
        }
        let changed = self.execute("retire_subtitle_source_ready_for_ordinal", "UPDATE analysis_requests SET state = 'cancelled', last_error_code = CASE WHEN EXISTS (SELECT 1 FROM subtitle_source_publications p WHERE p.file_id = analysis_requests.file_id AND p.source_size = analysis_requests.source_size AND p.source_mtime = analysis_requests.source_mtime AND p.source_attestation = $1 AND p.origin = 'extracted') THEN 'coverage_incomplete' ELSE 'artifact_lost' END, owner_node_id = NULL, lease_expires_ms = NULL, updated_at_ms = $2 WHERE file_id = $3 AND source_size = $4 AND source_mtime = $5 AND component = 'subtitle_source' AND pipeline_version = $6 AND state = 'ready' AND NOT EXISTS (SELECT 1 FROM subtitle_source_publications p WHERE p.file_id = analysis_requests.file_id AND p.source_size = analysis_requests.source_size AND p.source_mtime = analysis_requests.source_mtime AND p.ordinal = $7 AND p.source_attestation = $1 AND p.origin = 'extracted' AND (p.verdict IN ('kept','empty','malformed') OR (p.verdict = 'transient' AND p.attempts >= 3)))", params!(source_attestation, now_ms, stamp.file_id, stamp.source_size, stamp.source_mtime, &stamp.pipeline_version, ordinal)).await?;
        Ok(changed > 0)
    }

    async fn upsert_subtitle_source_publication(
        &self,
        p: &SubtitleSourcePublication,
    ) -> Result<(), StoreError> {
        if !valid_subtitle_source_publication(p) {
            return Err(StoreError::Task(
                "invalid subtitle source publication".to_owned(),
            ));
        }
        self.execute("upsert_subtitle_source_publication", "INSERT INTO subtitle_source_publications(file_id,source_size,source_mtime,source_attestation,node_id,ordinal,kind,format,verdict,attempts,origin,sha256,bytes,published_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) ON CONFLICT(file_id,source_size,source_mtime,node_id,ordinal,format) DO UPDATE SET source_attestation=excluded.source_attestation,kind=excluded.kind,verdict=excluded.verdict,attempts=excluded.attempts,origin=excluded.origin,sha256=excluded.sha256,bytes=excluded.bytes,published_at_ms=excluded.published_at_ms", params!(p.file_id,p.source_size,p.source_mtime,&p.source_attestation,&p.node_id,p.ordinal,&p.kind,&p.format,&p.verdict,p.attempts,&p.origin,&p.sha256,p.bytes,p.published_at_ms)).await?;
        Ok(())
    }

    async fn list_subtitle_source_publications(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<Vec<SubtitleSourcePublication>, StoreError> {
        Ok(self.client().query_consistent_map::<SubtitleSourcePublicationRow, _>("list_subtitle_source_publications", "SELECT file_id,source_size,source_mtime,source_attestation,node_id,ordinal,kind,format,verdict,attempts,origin,sha256,bytes,published_at_ms FROM subtitle_source_publications WHERE file_id=$1 AND source_size=$2 AND source_mtime=$3 ORDER BY ordinal,format,node_id LIMIT 2048", params!(file_id,source_size,source_mtime)).await?.into_iter().map(|row| row.0).collect())
    }

    async fn delete_subtitle_source_publications(
        &self,
        file_id: i64,
        node_id: &str,
    ) -> Result<(), StoreError> {
        self.execute(
            "delete_subtitle_source_publications",
            "DELETE FROM subtitle_source_publications WHERE file_id=$1 AND node_id=$2",
            params!(file_id, node_id),
        )
        .await?;
        Ok(())
    }

    async fn delete_subtitle_source_publication(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        node_id: &str,
        ordinal: i64,
        format: &str,
    ) -> Result<(), StoreError> {
        self.execute("delete_subtitle_source_publication", "DELETE FROM subtitle_source_publications WHERE file_id=$1 AND source_size=$2 AND source_mtime=$3 AND node_id=$4 AND ordinal=$5 AND format=$6", params!(file_id,source_size,source_mtime,node_id,ordinal,format)).await?;
        Ok(())
    }
    async fn enqueue_analysis_request_with(
        &self,
        request: &NewAnalysisRequest,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<AnalysisRequest, StoreError> {
        if !valid_request(request) {
            return Err(StoreError::Task("invalid analysis request".to_owned()));
        }
        // The insert already rejects a retained request of this exact ordinary
        // generation. Join that winner on an authoritative read instead of
        // replicating the queue-wide capacity checks and no-op updates.
        if request.component == "fragment_index"
            && !request.force_rebuild
            && !request.requested_generation.starts_with("predict:")
        {
            let existing = matching_analysis_request(self, request).await?;
            if let Some(existing) = existing.filter(|existing| {
                existing.requested_generation == request.requested_generation
                    && matches!(
                        existing.state.as_str(),
                        "queued" | "running" | "submitted" | "ready" | "failed"
                    )
            }) {
                return Ok(existing);
            }
        }
        let live = super::live_engines_param(live_engines);
        let stranded = super::fragment_index_cluster::analysis_request_stranded_sql("$18");
        let draining = super::background_jobs_observation::analysis_lane_draining_sql("$9", "$10");
        let semantic_fingerprint = crate::segplan::argv_fingerprint(&[
            "timeline-annotations".to_owned(),
            request.pipeline_version.clone(),
        ]);
        let input =
            serde_json::to_string(request).map_err(|error| StoreError::Task(error.to_string()))?;
        let refusal = super::fragment_index_cluster::analysis_admission_refusal_sql();
        let results = self.client()
            .txn(
                "enqueue_analysis_request_with",
                vec![
                    (
                        "SELECT NOT EXISTS (SELECT 1 FROM analysis_requests WHERE request_id = $1) AS fresh".to_owned(),
                        params!(&request.request_id),
                    ),
                    (
                        format!(
                            "INSERT INTO analysis_requests
                (request_id, file_id, source_size, source_mtime, component,
                 pipeline_version, video_identity, requested_generation,
                 expected_predecessor_generation,
                 priority, trigger,
                 force_rebuild, target_node_id, state, owner_node_id, fence,
                 lease_expires_ms, attempts, not_before_ms, result_cache_key,
                 last_error_code, cancel_requested, created_at_ms, updated_at_ms)
             SELECT $1, $2, $3, $4, $5, $6, $7, $8,
                    CASE WHEN $5 = 'skip_markers' THEN COALESCE((
                      SELECT generation_id FROM timeline_annotation_sets
                       WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4
                    ), '') ELSE '' END,
                    $9, $10, $11, $12,
                    CASE WHEN $11 = 0 AND $5 = 'skip_markers' AND EXISTS (
                      SELECT 1 FROM timeline_annotation_sets
                       WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4
                         AND argv_fingerprint = $13 AND publication_priority = 'forced'
                    ) THEN 'ready' ELSE 'queued' END,
                    NULL, 0, NULL,
                    -- A coordinator retired as stranded hands its attempts on.
                    COALESCE((SELECT MAX(stranded.attempts) FROM analysis_requests stranded
                      WHERE stranded.file_id = $2 AND stranded.source_size = $3
                        AND stranded.source_mtime = $4 AND stranded.component = $5
                        AND stranded.pipeline_version = $6 AND stranded.video_identity = $7
                        AND stranded.requested_generation = $8
                        AND stranded.target_node_id = $12 AND stranded.state = 'cancelled'
                        AND stranded.last_error_code = 'coordination_stranded'), 0),
                    $14,
                    CASE WHEN $11 = 0 AND $5 = 'skip_markers' THEN (
                      SELECT generation_id FROM timeline_annotation_sets
                       WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4
                         AND argv_fingerprint = $13 AND publication_priority = 'forced'
                    ) ELSE NULL END,
                    NULL, 0, $15, $15
              WHERE EXISTS (SELECT 1 FROM files WHERE id = $2 AND size = $3 AND mtime = $4)
                -- A draining analysis group takes no new request.
                AND NOT {draining}
                AND ($8 NOT LIKE 'predict:%' OR EXISTS (
                    SELECT 1 FROM background_predictions prediction WHERE prediction.request_id = $1
                      AND prediction.state = 'pending' AND prediction.expires_ms > $15
                      AND prediction.file_id = $2
                      AND json_extract(prediction.request_json,'$.source_size') = $3
                      AND json_extract(prediction.request_json,'$.source_mtime') = $4
                      AND json_extract(prediction.request_json,'$.component') = $5
                      AND json_extract(prediction.request_json,'$.pipeline_version') = $6
                      AND json_extract(prediction.request_json,'$.target_node_id') = $12))
                    -- See the SQLite twin: runnable work holds the ceiling,
                    -- stranded fragment-index backlog only the hard bound.
                    -- Written ceiling-first so $16/$17 bind before $18/$19
                    -- (`validate_parameter_order`).
                    AND $16 + CASE WHEN $9 = 'foreground' AND $10 = 'playback'
                                   THEN $17 ELSE 0 END
                      > (SELECT COUNT(*) FROM analysis_requests
                          WHERE state IN ('queued', 'running', 'submitted')
                            AND NOT {stranded})
                    AND $16 * $19 + CASE WHEN $9 = 'foreground' AND $10 = 'playback'
                                        THEN $17 ELSE 0 END
                      > (SELECT COUNT(*) FROM analysis_requests
                          WHERE state IN ('queued', 'running', 'submitted'))
                AND ($11 = 0 OR $5 <> 'fragment_index' OR NOT EXISTS (
                  SELECT 1 FROM analysis_requests legacy
                   WHERE legacy.file_id = $2 AND legacy.source_size = $3
                     AND legacy.source_mtime = $4 AND legacy.component = $5
                     AND legacy.video_identity = ''
                     -- See the SQLite twin: a blank force displaces an ordinary
                     -- blank request and not another blank force still in
                     -- flight, and a force that names an identity yields to
                     -- any blank row in flight. A finished row is history:
                     -- the next click is a rebuild of its own.
                     AND ($7 <> '' OR legacy.force_rebuild = 1)
                     AND legacy.state IN ('queued','running','submitted')))
                AND ($11 = 1 OR (
                  NOT EXISTS (SELECT 1 FROM analysis_requests
                    WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4
                      AND component = $5 AND force_rebuild = 1
                      AND (($5 = 'skip_markers' AND target_node_id = $12)
                        OR ($5 = 'fragment_index' AND pipeline_version = $6
                          AND video_identity = $7))
                      AND state IN ('queued', 'running', 'submitted', 'ready'))
                  AND NOT EXISTS (SELECT 1 FROM analysis_requests
                    WHERE file_id = $2 AND source_size = $3 AND source_mtime = $4
                      AND component = $5 AND pipeline_version = $6
                      AND video_identity = $7
                      AND requested_generation = $8 AND target_node_id = $12
                      -- A coordinator retired as stranded was never worked, nor
                      -- was a request replaced under another engine or target;
                      -- neither uses up its generation.
                      AND NOT (state = 'cancelled'
                        AND last_error_code IN ('coordination_stranded', 'request_reconciled')))
                ))
             ON CONFLICT DO NOTHING"
                        ),
                        params!(
                            &request.request_id,
                            request.file_id,
                            request.source_size,
                            request.source_mtime,
                            &request.component,
                            &request.pipeline_version,
                            &request.video_identity,
                            &request.requested_generation,
                            &request.priority,
                            &request.trigger,
                            if request.force_rebuild { 1_i64 } else { 0_i64 },
                            &request.target_node_id,
                            semantic_fingerprint,
                            request.not_before_ms,
                            request.created_at_ms,
                            MAX_ANALYSIS_REQUESTS,
                            super::fragment_index_cluster::PLAYBACK_ANALYSIS_HEADROOM,
                            live.clone(),
                            super::fragment_index_cluster::ANALYSIS_BACKLOG_BOUND_FACTOR
                        ),
                    ),
                    // Only a newly inserted force can displace older work. A replay
                    // or collision on a historical force id must have no side effects.
                    (
                        "WITH result AS (SELECT $1 AND EXISTS (SELECT 1 FROM analysis_requests WHERE request_id = $2) AS inserted)
                         SELECT inserted, inserted AND $3 AS supersede FROM result".to_owned(),
                        params!(hiqlite::Param::StmtOutputIndexed(0, 0), &request.request_id, request.force_rebuild),
                    ),
                    // A Hiqlite transaction returns the row count of each SELECT.
                    // Encode the bounded refusal code in that count, in the same
                    // snapshot as the INSERT. A successful INSERT skips all diagnosis.
                    (
                        format!("SELECT 1 FROM (VALUES (1),(2),(3),(4),(5),(6)) LIMIT ({refusal})"),
                        params!(input, live, super::fragment_index_cluster::analysis_headroom(request), hiqlite::Param::StmtOutputIndexed(2, 0)),
                    ),
                    (
                        "UPDATE analysis_attempts
                        SET phase = 'canceled', phase_updated_at_ms = $1,
                            terminal_code = 'publication_superseded'
                      WHERE $2 = 1 AND (request_id, claim_epoch) IN (
                        SELECT older.request_id, older.fence FROM analysis_requests older
                         WHERE older.file_id = $3 AND older.source_size = $4
                           AND older.source_mtime = $5 AND older.component = $6
                           AND older.pipeline_version = $7 AND older.force_rebuild = 0
                           AND EXISTS (SELECT 1 FROM analysis_requests successor
                             WHERE successor.request_id = $8 AND successor.force_rebuild = 1)
                           AND (older.video_identity = $9 OR older.video_identity = ''
                                OR $9 = '')
                           AND older.state IN ('queued','running','submitted'))"
                            .to_owned(),
                        params!(
                            request.created_at_ms,
                            hiqlite::Param::StmtOutputIndexed(2, 1),
                            request.file_id,
                            request.source_size,
                            request.source_mtime,
                            &request.component,
                            &request.pipeline_version,
                            &request.request_id,
                            &request.video_identity
                        ),
                    ),
                    (
                        "UPDATE analysis_requests
                        SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
                            fence = fence + 1, cancel_requested = 1,
                            last_error_code = 'publication_superseded', updated_at_ms = $1
                      WHERE $2 = 1 AND file_id = $3 AND source_size = $4
                        AND source_mtime = $5 AND component = $6 AND pipeline_version = $7
                        AND EXISTS (SELECT 1 FROM analysis_requests successor
                          WHERE successor.request_id = $8 AND successor.force_rebuild = 1)
                        AND force_rebuild = 0 AND state IN ('queued','running','submitted')
                        AND (video_identity = $9 OR video_identity = '' OR $9 = '')"
                            .to_owned(),
                        params!(
                            request.created_at_ms,
                            hiqlite::Param::StmtOutputIndexed(2, 1),
                            request.file_id,
                            request.source_size,
                            request.source_mtime,
                            &request.component,
                            &request.pipeline_version,
                            &request.request_id,
                            &request.video_identity
                        ),
                    ),
                    (
                        "UPDATE cluster_fragment_index_jobs
                        SET state = 'cancelled', owner_node_id = NULL,
                            lease_expires_ms = NULL, fence = fence + 1,
                            last_error_code = 'publication_superseded', updated_at_ms = $1
                      WHERE NOT EXISTS (SELECT 1 FROM background_fragment_targets shared
                        WHERE shared.cache_key = cluster_fragment_index_jobs.cache_key
                          AND shared.target_node_id = cluster_fragment_index_jobs.target_node_id)
                      AND state IN ('queued','running')
                        AND (cache_key, target_node_id) IN (
                          SELECT older.result_cache_key, older.target_node_id
                            FROM analysis_requests older
                           WHERE older.file_id = $2 AND older.source_size = $3
                             AND older.source_mtime = $4 AND older.component = $5
                             AND older.pipeline_version = $6 AND older.force_rebuild = 0
                             AND older.state = 'cancelled'
                             AND older.last_error_code = 'publication_superseded'
                             AND older.updated_at_ms = $1)
                        AND $7 = 1
                        AND NOT EXISTS (SELECT 1 FROM analysis_requests active
                          WHERE active.result_cache_key = cluster_fragment_index_jobs.cache_key
                            AND active.target_node_id = cluster_fragment_index_jobs.target_node_id
                            AND active.state IN ('queued','running','submitted'))"
                            .to_owned(),
                        params!(
                            request.created_at_ms,
                            request.file_id,
                            request.source_size,
                            request.source_mtime,
                            &request.component,
                            &request.pipeline_version,
                            hiqlite::Param::StmtOutputIndexed(2, 1)
                        ),
                    ),
                ],
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        let active = matching_analysis_request(self, request).await?;
        if let Some(active) = active {
            return Ok(active);
        }
        Err(super::fragment_index_cluster::analysis_admission_error(
            results[3],
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn claim_analysis_request_for_capacity_in_mode(
        &self,
        node_id: &str,
        pipeline_version: Option<&str>,
        now_ms: i64,
        lease_expires_ms: i64,
        viewer_only: bool,
        targeted_only: bool,
        cross_node: bool,
        excluded_video_identities: &[String],
        mode: crate::store::fragment_index_cluster::AnalysisClaimMode,
    ) -> Result<Option<AnalysisRequest>, StoreError> {
        if node_id.is_empty()
            || node_id.len() > 128
            || pipeline_version.is_some_and(str::is_empty)
            || lease_expires_ms <= now_ms
        {
            return Err(StoreError::Task("invalid analysis claim".to_owned()));
        }
        let component = mode.component_clause();
        // The analysis lane is the `analysis` group: a pause stops new claims.
        let unpaused = super::background_jobs_observation::analysis_lane_unpaused_sql(
            "analysis_requests",
            "$3",
        );
        let excluded = super::fragment_index_cluster::analysis_claim_exclusions_json(
            excluded_video_identities,
        )?;
        let max_attempts =
            configured_max_attempts("claim_analysis_request_for_capacity", self).await?;
        let backoff_base_ms =
            configured_backoff_base_ms("claim_analysis_request_for_capacity", self).await?;
        let backoff_max_ms = configured_backoff_max_ms("claim_analysis_request_for_capacity", self)
            .await?
            .max(backoff_base_ms);
        // Requeueing expired leases and failing attempt-limited rows are
        // cluster-wide sweeps. A learner's targeted-only claim leaves them to
        // the voters' claims instead of running them on every wake.
        if !targeted_only {
            self.client()
                .txn("claim_analysis_request_for_capacity", vec![
                    (
                        format!("UPDATE analysis_attempts
                            SET phase = 'retry_wait', phase_updated_at_ms = $1,
                                terminal_code = 'lease_expired'
                          WHERE (request_id, claim_epoch) IN (
                            SELECT request_id, fence FROM analysis_requests
                             WHERE {component} AND state = 'running'
                               AND COALESCE(lease_expires_ms, 0) <= $1)"),
                        params!(now_ms),
                    ),
                    (
                        format!("UPDATE analysis_requests
                            SET state = 'queued', owner_node_id = NULL, lease_expires_ms = NULL,
                                not_before_ms = $1 + MIN(MAX(1000,
                                  ($2 * (1 << MIN(MAX(attempts - 1, 0), 30)) *
                                   (75 + (ABS(length(request_id) * 17
                                     + unicode(substr(request_id, 1, 1)) * 31
                                     + unicode(substr(request_id, -1, 1)) * 13
                                     + attempts * 7) % 51))) / 100), $3),
                                last_error_code = 'lease_expired',
                                updated_at_ms = $1
                          WHERE {component} AND state = 'running' AND COALESCE(lease_expires_ms, 0) <= $1"),
                        params!(now_ms, backoff_base_ms, backoff_max_ms),
                    ),
                    (
                        format!("UPDATE analysis_attempts
                            SET phase = 'failed', phase_updated_at_ms = $1,
                                terminal_code = COALESCE(NULLIF(terminal_code, ''), 'attempt_limit')
                          WHERE (request_id, claim_epoch) IN (
                            SELECT request_id, fence FROM analysis_requests
                             WHERE {component} AND attempts >= $2 AND state = 'queued' AND not_before_ms <= $1)"),
                        params!(now_ms, max_attempts),
                    ),
                    (
                        format!("UPDATE analysis_requests
                            SET state = 'failed', owner_node_id = NULL, lease_expires_ms = NULL,
                                last_error_code = 'attempt_limit', updated_at_ms = $1
                          WHERE {component} AND attempts >= $2 AND state = 'queued' AND not_before_ms <= $1"),
                        params!(now_ms, max_attempts),
                    ),
                ])
                .await?
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .map_err(database_error)?;
        }
        for _ in 0..8 {
            let capacity =
                super::fragment_index_cluster::analysis_source_capacity_clause("$3", "$1");
            let file_turn = super::fragment_index_cluster::analysis_file_turn_clause("$3", "$1");
            let viewer = if viewer_only {
                super::fragment_index_cluster::analysis_live_viewer_clause("$3")
            } else {
                "1".to_owned()
            };
            let untargeted = if targeted_only {
                "0"
            } else {
                "(component IN ('skip_markers','subtitle_source') AND target_node_id = '')"
            };
            // Another node's fragment-index row, for this exact engine.
            let cross = if cross_node && pipeline_version.is_some() {
                super::fragment_index_cluster::analysis_cross_node_clause("$1")
            } else {
                "0".to_owned()
            };
            // `validate_parameter_order`: placeholders first appear in
            // number order, so the exclusion list (`$5`) closes the WHERE
            // clause and the forced boost (`$6`) is the order's first new one.
            let exclusion =
                super::fragment_index_cluster::analysis_executor_exclusion_clause("$1", "$5");
            let order = super::fragment_index_cluster::analysis_claim_order("$1", "$3", "$6");
            let candidate = self
                .client()
                .query_consistent_map::<RequestRow, _>("claim_analysis_request_for_capacity", 
                    format!(
                        "SELECT {REQUEST_COLS} FROM analysis_requests
                          WHERE (target_node_id = $1 OR {untargeted} OR {cross})
                            AND {component} AND attempts < $2
                            AND state = 'queued' AND not_before_ms <= $3
                            AND ($4 IS NULL OR component <> 'fragment_index' OR pipeline_version = $4)
                            AND pipeline_version NOT LIKE 'coordination-contract:%'
                            AND {capacity} AND {file_turn} AND {viewer} AND {exclusion} AND {unpaused}
                          ORDER BY {order} LIMIT 1"
                    ),
                    params!(
                        node_id,
                        max_attempts,
                        now_ms,
                        pipeline_version,
                        excluded.clone(),
                        super::fragment_index_cluster::ANALYSIS_FORCED_PRIORITY_BOOST_MS
                    ),
                )
                .await?
                .into_iter()
                .next()
                .map(|row| row.0);
            let Some(mut candidate) = candidate else {
                return Ok(None);
            };
            let results = self
                .client()
                .txn(
                    "claim_analysis_request_for_capacity",
                    vec![
                        (
                            format!(
                                "UPDATE analysis_requests
                        SET state = 'running', owner_node_id = $1, fence = fence + 1,
                            lease_expires_ms = $2, attempts = attempts + 1,
                            last_error_code = NULL, updated_at_ms = $3
                      WHERE request_id = $4 AND fence = $5
                        AND state = 'queued' AND not_before_ms <= $3
                        AND {component}
                        AND ($6 IS NULL OR component <> 'fragment_index' OR pipeline_version = $6)
                            AND pipeline_version NOT LIKE 'coordination-contract:%'
                        AND {capacity} AND {file_turn} AND {viewer} AND {unpaused}"
                            ),
                            params!(
                                node_id,
                                lease_expires_ms,
                                now_ms,
                                &candidate.request_id,
                                candidate.fence,
                                pipeline_version
                            ),
                        ),
                        (
                            "INSERT INTO analysis_attempts
                            (request_id, attempt, claim_node_id, claim_epoch,
                             claim_expires_at_ms, phase, started_at_ms,
                             phase_updated_at_ms, terminal_code)
                         SELECT $1, attempts, $2, fence, $3, 'claimed', $4, $4, NULL
                           FROM analysis_requests
                          WHERE request_id = $1 AND state = 'running'
                            AND owner_node_id = $2 AND fence = $5 AND updated_at_ms = $4"
                                .to_owned(),
                            params!(
                                &candidate.request_id,
                                node_id,
                                lease_expires_ms,
                                now_ms,
                                candidate.fence + 1
                            ),
                        ),
                        (
                            "DELETE FROM analysis_attempts
                          WHERE request_id = $1 AND claim_epoch NOT IN (
                            SELECT claim_epoch FROM analysis_attempts
                             WHERE request_id = $1 ORDER BY claim_epoch DESC LIMIT $2)"
                                .to_owned(),
                            params!(&candidate.request_id, MAX_ATTEMPT_HISTORY_PER_REQUEST),
                        ),
                    ],
                )
                .await?
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .map_err(database_error)?;
            if results.first() == Some(&1) && results.get(1) == Some(&1) {
                candidate.state = "running".to_owned();
                candidate.owner_node_id = node_id.to_owned();
                candidate.fence += 1;
                candidate.lease_expires_ms = lease_expires_ms;
                candidate.attempts += 1;
                candidate.updated_at_ms = now_ms;
                candidate.last_error_code.clear();
                return Ok(Some(candidate));
            }
        }
        Ok(None)
    }

    async fn renew_analysis_request(
        &self,
        request_id: &str,
        node_id: &str,
        fence: i64,
        now_ms: i64,
        lease_expires_ms: i64,
    ) -> Result<bool, StoreError> {
        let results = self
            .client()
            .txn("renew_analysis_request", vec![
                (
                    "UPDATE analysis_requests SET lease_expires_ms = $1, updated_at_ms = $2
                  WHERE component <> 'subtitle_source' AND request_id = $3 AND state = 'running' AND owner_node_id = $4
                    AND fence = $5 AND lease_expires_ms > $2 AND $1 > $2"
                        .to_owned(),
                    params!(lease_expires_ms, now_ms, request_id, node_id, fence),
                ),
                (
                    "UPDATE analysis_attempts
                        SET claim_expires_at_ms = $1, phase_updated_at_ms = $2
                      WHERE request_id = $3 AND claim_epoch = $4
                        AND EXISTS (SELECT 1 FROM analysis_requests
                              WHERE request_id = $3 AND state = 'running'
                                AND owner_node_id = $5 AND fence = $4
                                AND lease_expires_ms = $1 AND updated_at_ms = $2)"
                        .to_owned(),
                    params!(lease_expires_ms, now_ms, request_id, fence, node_id),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(results.first() == Some(&1))
    }

    async fn record_analysis_request_phase(
        &self,
        request: &AnalysisRequest,
        phase: &str,
        terminal_code: Option<&str>,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if !valid_analysis_phase(phase)
            || terminal_code
                .is_some_and(|code| code.is_empty() || code.len() > MAX_ERROR_CODE_BYTES)
        {
            return Err(StoreError::Task("invalid analysis phase".to_owned()));
        }
        Ok(self
            .execute(
                "record_analysis_request_phase",
                "UPDATE analysis_attempts
                    SET phase = $1, phase_updated_at_ms = $2, terminal_code = $3
                  WHERE request_id = $4 AND attempt = $5 AND claim_epoch = $6
                    AND claim_node_id = $7
                    AND EXISTS (SELECT 1 FROM analysis_requests
                          WHERE request_id = $4 AND state = 'running'
                            AND owner_node_id = $7 AND fence = $6
                            AND attempts = $5 AND lease_expires_ms > $2)",
                params!(
                    phase,
                    now_ms,
                    terminal_code,
                    &request.request_id,
                    request.attempts,
                    request.fence,
                    &request.owner_node_id
                ),
            )
            .await?
            == 1)
    }

    async fn analysis_attempts(
        &self,
        request_id: &str,
        limit: i64,
    ) -> Result<Vec<AnalysisAttempt>, StoreError> {
        let limit = limit.clamp(1, 100);
        Ok(self
            .client()
            .query_consistent_map::<AttemptRow, _>(
                "analysis_attempts",
                "SELECT request_id, attempt, claim_node_id, claim_epoch,
                        claim_expires_at_ms, phase, started_at_ms,
                        phase_updated_at_ms, COALESCE(terminal_code, '') AS terminal_code
                   FROM analysis_attempts WHERE request_id = $1
                  ORDER BY claim_epoch DESC LIMIT $2",
                params!(request_id, limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn submit_fragment_index_analysis(
        &self,
        request: &AnalysisRequest,
        job: &NewClusterFragmentIndexJob,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        use crate::store::background_jobs::{BackgroundJobStore, EnqueueOutcome};
        let result = self
            .enqueue_fragment_job(
                crate::store::background_jobs_fragment_admission::EnqueueFragmentJob {
                    job: job.clone(),
                    analysis_request: Some(request.clone()),
                    repair: false,
                    now_ms,
                },
            )
            .await?;
        Ok(matches!(
            result,
            EnqueueOutcome::Accepted { .. }
                | EnqueueOutcome::Existing {
                    cancelled: false,
                    ..
                }
        ))
    }

    async fn retry_analysis_request(
        &self,
        request: &AnalysisRequest,
        error_code: &str,
        now_ms: i64,
        retry_at_ms: i64,
        charge_attempt: bool,
    ) -> Result<bool, StoreError> {
        if request.state != "running"
            || request.owner_node_id.is_empty()
            || error_code.is_empty()
            || error_code.len() > MAX_ERROR_CODE_BYTES
            || retry_at_ms <= now_ms
        {
            return Err(StoreError::Task("invalid analysis retry".to_owned()));
        }
        let results = self
            .client()
            .txn("retry_analysis_request", vec![
                (
                    "UPDATE analysis_requests
                    SET state = 'queued', owner_node_id = NULL, lease_expires_ms = NULL,
                        attempts = CASE WHEN $1 = 0 AND attempts > 0
                          THEN attempts - 1 ELSE attempts END,
                        not_before_ms = $2, last_error_code = $3, updated_at_ms = $4
                  WHERE component <> 'subtitle_source' AND request_id = $5 AND state = 'running' AND owner_node_id = $6
                    AND fence = $7 AND lease_expires_ms > $4"
                        .to_owned(),
                    params!(
                        if charge_attempt { 1_i64 } else { 0_i64 },
                        retry_at_ms,
                        error_code,
                        now_ms,
                        &request.request_id,
                        &request.owner_node_id,
                        request.fence
                    ),
                ),
                (
                    "UPDATE analysis_attempts
                        SET phase = 'retry_wait', phase_updated_at_ms = $1,
                            terminal_code = $2
                      WHERE request_id = $3 AND claim_epoch = $4
                        AND EXISTS (SELECT 1 FROM analysis_requests
                              WHERE request_id = $3 AND state = 'queued'
                                AND fence = $4 AND updated_at_ms = $1)"
                        .to_owned(),
                    params!(now_ms, error_code, &request.request_id, request.fence),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(results.first() == Some(&1))
    }

    async fn fail_analysis_request(
        &self,
        request_id: &str,
        node_id: &str,
        fence: i64,
        error_code: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if error_code.is_empty() || error_code.len() > MAX_ERROR_CODE_BYTES {
            return Err(StoreError::Task("invalid analysis failure code".to_owned()));
        }
        let results = self
            .client()
            .txn("fail_analysis_request", vec![
                (
                    "UPDATE analysis_requests
                    SET state = 'failed', owner_node_id = NULL, lease_expires_ms = NULL,
                        last_error_code = $1, updated_at_ms = $2
                  WHERE component <> 'subtitle_source' AND request_id = $3 AND state = 'running' AND owner_node_id = $4
                    AND fence = $5 AND lease_expires_ms > $2"
                        .to_owned(),
                    params!(error_code, now_ms, request_id, node_id, fence),
                ),
                (
                    "UPDATE analysis_attempts
                        SET phase = 'failed', phase_updated_at_ms = $1,
                            terminal_code = $2
                      WHERE request_id = $3 AND claim_epoch = $4
                        AND EXISTS (SELECT 1 FROM analysis_requests
                              WHERE request_id = $3 AND state = 'failed'
                                AND fence = $4 AND updated_at_ms = $1)"
                        .to_owned(),
                    params!(now_ms, error_code, request_id, fence),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(results.first() == Some(&1))
    }

    async fn retire_analysis_requests_for_node(
        &self,
        node_id: &str,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        if node_id.is_empty() {
            return Err(StoreError::Task("invalid removed node".to_owned()));
        }
        self.retire_analysis_requests_where(
            "retire_analysis_requests_for_node",
            "target_node_id = $2",
            params!(now_ms, node_id),
        )
        .await
    }

    async fn settle_analysis_requests(&self, now_ms: i64) -> Result<u64, StoreError> {
        // Rows targeted at a node membership has removed can never be
        // claimed. Removal retires them as it finishes; this catches the rows
        // a removal predating that, or one that could not, left behind.
        let retired = match self
            .retire_requests_of_removed_nodes("settle_analysis_requests", now_ms)
            .await
        {
            Ok(retired) => retired,
            Err(error) => {
                // Housekeeping beside the settle, not part of it: a failure
                // here must not stop the settle that follows.
                tracing::warn!(%error, "retiring a removed node's analysis requests");
                0
            }
        };
        // Both updates below touch only a submitted request whose job has
        // finished. They run on every node's serial apply path and visit every
        // submitted request, so replicate them only when one is due. A job that
        // finishes after this read is settled by the next pass.
        let due = self
            .client()
            // authority: a committed job completion must not be missed through replica lag.
            .query_consistent_map::<SchemaCountRow, _>(
                "settle_analysis_requests",
                "SELECT EXISTS (SELECT 1 FROM analysis_requests request
                   JOIN cluster_fragment_index_jobs job
                     ON job.cache_key = request.result_cache_key
                    AND job.target_node_id = request.target_node_id
                  WHERE request.state = 'submitted'
                    AND job.state IN ('ready', 'failed', 'cancelled')) AS count",
                params!(),
            )
            .await?
            .first()
            .is_some_and(|row| row.0 != 0);
        if !due {
            return Ok(retired);
        }
        let results = self
            .client()
            .txn("settle_analysis_requests", vec![
                (
                    "UPDATE analysis_attempts
                        SET phase = COALESCE((SELECT CASE job.state
                                WHEN 'ready' THEN CASE WHEN EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_heads head
                                   WHERE head.generation_cache_key = request.result_cache_key
                                ) AND EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_locations location
                                   WHERE location.cache_key = request.result_cache_key
                                     AND location.node_id = request.target_node_id
                                ) THEN 'published' WHEN NOT EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_heads head
                                   WHERE head.generation_cache_key = request.result_cache_key
                                ) THEN 'failed' ELSE 'retry_wait' END
                                WHEN 'failed' THEN 'failed'
                                WHEN 'cancelled' THEN 'canceled' END
                              FROM analysis_requests request
                              JOIN cluster_fragment_index_jobs job
                                ON job.cache_key = request.result_cache_key
                               AND job.target_node_id = request.target_node_id
                             WHERE request.request_id = analysis_attempts.request_id), phase),
                            terminal_code = (SELECT CASE WHEN job.state = 'ready' AND NOT EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_heads head
                                   WHERE head.generation_cache_key = request.result_cache_key
                                ) THEN 'publication_superseded' WHEN job.state = 'ready' AND NOT EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_locations location
                                   WHERE location.cache_key = request.result_cache_key
                                     AND location.node_id = request.target_node_id
                                ) THEN 'target_coverage_missing' ELSE job.last_error_code END
                              FROM analysis_requests request
                              JOIN cluster_fragment_index_jobs job
                                ON job.cache_key = request.result_cache_key
                               AND job.target_node_id = request.target_node_id
                             WHERE request.request_id = analysis_attempts.request_id),
                            phase_updated_at_ms = $1
                      WHERE (request_id, claim_epoch) IN (
                        SELECT request.request_id, request.fence
                          FROM analysis_requests request
                          JOIN cluster_fragment_index_jobs job
                            ON job.cache_key = request.result_cache_key
                           AND job.target_node_id = request.target_node_id
                         WHERE request.state = 'submitted'
                           AND job.state IN ('ready', 'failed', 'cancelled'))"
                        .to_owned(),
                    params!(now_ms),
                ),
                (
                    "UPDATE analysis_requests
                        SET state = COALESCE((SELECT CASE job.state
                                WHEN 'ready' THEN CASE WHEN EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_heads head
                                   WHERE head.generation_cache_key = analysis_requests.result_cache_key
                                ) AND EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_locations location
                                   WHERE location.cache_key = analysis_requests.result_cache_key
                                     AND location.node_id = analysis_requests.target_node_id
                                ) THEN 'ready' WHEN NOT EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_heads head
                                   WHERE head.generation_cache_key = analysis_requests.result_cache_key
                                ) THEN 'failed' ELSE 'queued' END
                                WHEN 'failed' THEN 'failed'
                                WHEN 'cancelled' THEN 'cancelled' ELSE analysis_requests.state END
                              FROM cluster_fragment_index_jobs job
                             WHERE job.cache_key = analysis_requests.result_cache_key
                               AND job.target_node_id = analysis_requests.target_node_id), state),
                            owner_node_id = CASE WHEN EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job
                              WHERE job.cache_key = analysis_requests.result_cache_key
                                AND job.target_node_id = analysis_requests.target_node_id
                                AND job.state = 'ready')
                              THEN NULL ELSE owner_node_id END,
                            lease_expires_ms = CASE WHEN EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job
                              WHERE job.cache_key = analysis_requests.result_cache_key
                                AND job.target_node_id = analysis_requests.target_node_id
                                AND job.state = 'ready')
                              THEN NULL ELSE lease_expires_ms END,
                            not_before_ms = CASE WHEN EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job
                              WHERE job.cache_key = analysis_requests.result_cache_key
                                AND job.target_node_id = analysis_requests.target_node_id
                                AND job.state = 'ready')
                              THEN $1 + 1000 ELSE not_before_ms END,
                            last_error_code = (SELECT CASE WHEN job.state = 'ready' AND NOT EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_heads head
                                   WHERE head.generation_cache_key = analysis_requests.result_cache_key
                                ) THEN 'publication_superseded' WHEN job.state = 'ready' AND NOT EXISTS (
                                  SELECT 1 FROM cluster_fragment_index_locations location
                                   WHERE location.cache_key = analysis_requests.result_cache_key
                                     AND location.node_id = analysis_requests.target_node_id
                                ) THEN 'target_coverage_missing' ELSE job.last_error_code END
                              FROM cluster_fragment_index_jobs job
                             WHERE job.cache_key = analysis_requests.result_cache_key
                               AND job.target_node_id = analysis_requests.target_node_id),
                            updated_at_ms = $1
                      WHERE state = 'submitted'
                        AND EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job
                             WHERE job.cache_key = analysis_requests.result_cache_key
                               AND job.target_node_id = analysis_requests.target_node_id
                               AND job.state IN ('ready', 'failed', 'cancelled'))"
                        .to_owned(),
                    params!(now_ms),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok((results.get(1).copied().unwrap_or_default() as u64).saturating_add(retired))
    }

    async fn analysis_requests(&self, limit: i64) -> Result<Vec<AnalysisRequest>, StoreError> {
        let limit = limit.clamp(1, MAX_LIST_ROWS);
        Ok(self
            .client()
            .query_consistent_map::<RequestRow, _>(
                "analysis_requests",
                format!(
                    "WITH visible AS (
                       SELECT * FROM (
                         SELECT * FROM analysis_requests
                          WHERE state IN ('queued', 'running', 'submitted')
                          ORDER BY updated_at_ms DESC, request_id LIMIT $1)
                       UNION ALL
                       SELECT * FROM (
                         SELECT * FROM analysis_requests
                          WHERE state IN ('ready', 'failed', 'cancelled')
                          ORDER BY updated_at_ms DESC, request_id LIMIT $1)
                     )
                     SELECT {REQUEST_COLS} FROM visible
                      ORDER BY CASE state WHEN 'running' THEN 0 WHEN 'queued' THEN 1
                        WHEN 'submitted' THEN 2 WHEN 'failed' THEN 3 ELSE 4 END,
                        updated_at_ms DESC, request_id LIMIT $1"
                ),
                params!(limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn analysis_reconciliation_page(
        &self,
        after: &str,
        limit: i64,
    ) -> Result<Vec<AnalysisRequest>, StoreError> {
        Ok(self
            .client()
            // authority: repair previews must include committed unfinished requests, not replica lag.
            .query_consistent_map::<RequestRow, _>(
                "analysis_reconciliation_page",
                format!(
                    "SELECT {REQUEST_COLS} FROM analysis_requests
                WHERE state IN ('queued','running','submitted') AND request_id > $1
                ORDER BY request_id LIMIT $2"
                ),
                params!(after, limit.clamp(1, 100)),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn analysis_reconciliation_forced_slot(
        &self,
        r: &NewAnalysisRequest,
    ) -> Result<Option<AnalysisRequest>, StoreError> {
        Ok(self
            .client()
            // authority: repair admission must see the committed owner of the unique forced slot.
            .query_consistent_map::<RequestRow, _>(
                "analysis_reconciliation_forced_slot",
                format!(
                    "SELECT {REQUEST_COLS} FROM analysis_requests
                WHERE file_id=$1 AND source_size=$2 AND source_mtime=$3
                  AND component='fragment_index' AND pipeline_version=$4 AND video_identity=$5
                  AND force_rebuild=1 AND state IN ('queued','running','submitted') LIMIT 1"
                ),
                params!(
                    r.file_id,
                    r.source_size,
                    r.source_mtime,
                    &r.pipeline_version,
                    &r.video_identity
                ),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn reconcile_analysis_request(
        &self,
        expected: &AnalysisRequest,
        replacement: &NewAnalysisRequest,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        use super::fragment_index_cluster::{
            reconciliation_applied, reconciliation_parameters, ANALYSIS_RECONCILE_SQL,
        };
        let (old, new) = reconciliation_parameters(expected, replacement)?;
        let statements: Vec<_> = ANALYSIS_RECONCILE_SQL
            .split("\n-- next\n")
            .map(|sql| (sql.to_owned(), params!(&old, &new, now_ms)))
            .collect();
        let counts = self
            .client()
            .txn("reconcile_analysis_request", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(reconciliation_applied(&counts))
    }

    async fn retire_stranded_subtitle_requests(
        &self,
        request_ids: &[String],
        live: &super::LiveAnalysisEngines,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        let Some((ids, live)) =
            super::fragment_index_cluster::stranded_subtitle_parameters(request_ids, live)?
        else {
            return Ok(0);
        };
        let statements: Vec<_> = super::fragment_index_cluster::retire_stranded_subtitle_sql()
            .into_iter()
            .map(|sql| (sql, params!(now_ms, &ids, &live)))
            .collect();
        let counts = self
            .client()
            .txn("retire_stranded_subtitle_requests", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(counts.last().map_or(0, |retired| *retired as u64))
    }

    async fn reopenable_analysis_requests(
        &self,
        component: Option<&str>,
        error_code: Option<&str>,
        limit: i64,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<Vec<AnalysisRequest>, StoreError> {
        let limit = limit.clamp(1, MAX_LIST_ROWS);
        let component = component.map(str::to_owned);
        let error_code = error_code.map(str::to_owned);
        let live = super::live_engine_targets_param(live_engines);
        let stands = super::fragment_index_cluster::reopen_successor_stands_sql();
        let actionable =
            super::fragment_index_cluster::analysis_failure_actionable_sql("terminal", "$3");
        Ok(self
            .client()
            .query_consistent_map::<RequestRow, _>(
                "reopenable_analysis_requests",
                format!(
                    // `$1` before `$2`: hiqlite binds by rusqlite's numeric
                    // index while SQLite indexes `$N` by first appearance, so
                    // a statement whose placeholders first appear out of order
                    // is refused by `validate_parameter_order` before any I/O.
                    // That is the shape of the outage this whole effort exists
                    // to repair; it is not going to be reintroduced by the
                    // endpoint that repairs it.
                    "SELECT {REQUEST_COLS} FROM analysis_requests terminal
                      WHERE terminal.state IN ('failed', 'cancelled')
                        AND terminal.force_rebuild = 0
                        AND ($1 IS NULL OR terminal.component = $1)
                    AND ($2 IS NULL OR terminal.last_error_code = $2)
                        AND {actionable}
                        AND NOT EXISTS (
                          SELECT 1 FROM analysis_requests successor
                           WHERE successor.file_id = terminal.file_id
                             AND successor.source_size = terminal.source_size
                             AND successor.source_mtime = terminal.source_mtime
                             AND successor.component = terminal.component
                             AND successor.pipeline_version = terminal.pipeline_version
                             AND successor.video_identity = terminal.video_identity
                             AND successor.target_node_id = terminal.target_node_id
                             AND successor.state IN ('queued','running','submitted','ready')
                         AND {stands})
                      ORDER BY terminal.updated_at_ms, terminal.request_id LIMIT $4"
                ),
                params!(component, error_code, live, limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn fragment_index_build_in_flight(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        target_node_id: &str,
        pipeline_version: &str,
    ) -> Result<bool, StoreError> {
        // Advisory and local, like the per-file lookup: a demand that waits
        // on a stale answer asks again on its next pass.
        Ok(self
            .client()
            .query_map::<BuildInFlightRow, _>(
                "fragment_index_build_in_flight",
                super::fragment_index_cluster::fragment_index_build_in_flight_sql(&|n| {
                    format!("${n}")
                }),
                params!(
                    file_id,
                    source_size,
                    source_mtime,
                    target_node_id,
                    pipeline_version
                ),
            )
            .await?
            .into_iter()
            .next()
            .is_some_and(|row| row.0 != 0))
    }

    async fn fragment_index_requests_for_files(
        &self,
        file_ids: &[i64],
    ) -> Result<Vec<AnalysisRequest>, StoreError> {
        let files = super::fragment_index_cluster::file_request_lookup_json(file_ids)?;
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        // Advisory and local: the action it labels is re-validated by the
        // route that runs it, so no quorum round trip is spent here.
        Ok(self
            .client()
            .query_map::<RequestRow, _>(
                "fragment_index_requests_for_files",
                super::fragment_index_cluster::fragment_index_requests_for_files_sql(
                    "$1",
                    REQUEST_COLS,
                ),
                params!(files),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn analysis_request(
        &self,
        request_id: &str,
    ) -> Result<Option<AnalysisRequest>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<RequestRow, _>(
                "analysis_request",
                format!("SELECT {REQUEST_COLS} FROM analysis_requests WHERE request_id = $1"),
                params!(request_id),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn retry_analysis_request_admin(
        &self,
        request_id: &str,
        requested_generation: &str,
        now_ms: i64,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<Option<AnalysisRequest>, StoreError> {
        if requested_generation.is_empty() || requested_generation.len() > 128 {
            return Err(StoreError::Task(
                "invalid requested analysis generation".to_owned(),
            ));
        }
        let live = super::live_engine_targets_param(live_engines);
        // `$2` is the live engines: the successor's engine is the select
        // list's second placeholder, and `validate_parameter_order` wants
        // each to first appear in number order.
        let actionable =
            super::fragment_index_cluster::analysis_failure_actionable_sql("original", "$2");
        let pipeline = super::fragment_index_cluster::analysis_retry_pipeline_sql("original", "$2");
        let coordinator = super::analysis_coordination::PIPELINE_PREFIX;
        let mut statements = vec![(
            format!(
                "INSERT INTO analysis_requests
                        (request_id, file_id, source_size, source_mtime, component,
                         pipeline_version, video_identity, requested_generation,
                         expected_predecessor_generation, priority, trigger,
                         force_rebuild, target_node_id, state, owner_node_id, fence,
                         lease_expires_ms, attempts, not_before_ms, result_cache_key,
                         last_error_code, cancel_requested, created_at_ms, updated_at_ms)
                     SELECT $1, original.file_id, original.source_size, original.source_mtime,
                            original.component, {pipeline},
                            original.video_identity, $1,
                            CASE WHEN original.component = 'skip_markers' THEN COALESCE((
                              SELECT generation_id FROM timeline_annotation_sets
                               WHERE file_id = original.file_id
                                 AND source_size = original.source_size
                                 AND source_mtime = original.source_mtime
                            ), '') ELSE original.expected_predecessor_generation END,
                            'forced', 'admin', 1,
                            original.target_node_id, 'queued', NULL, 0, NULL, 0,
                            $3, NULL, NULL, 0, $3, $3
                       FROM analysis_requests original
                      WHERE original.request_id = $4
                        AND original.state IN ('failed', 'cancelled')
                        -- A coordinator's generation is released below instead.
                        AND original.pipeline_version NOT GLOB '{coordinator}*'
                        AND {actionable}
                     ON CONFLICT DO NOTHING"
            ),
            params!(requested_generation, live.clone(), now_ms, request_id),
        )];
        statements.push((
            super::fragment_index_cluster::settle_retired_engine_request_sql(),
            params!(now_ms, request_id, live.clone()),
        ));
        statements.extend(
            super::fragment_index_cluster::release_terminal_coordinator_sql()
                .into_iter()
                .map(|sql| (sql, params!(now_ms, request_id, live.clone()))),
        );
        let counts = self
            .client()
            .txn("retry_analysis_request_admin", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        let released = counts.last().is_some_and(|released| *released == 1);
        let superseded = counts.get(1).is_some_and(|settled| *settled == 1);
        self.analysis_request(if released || superseded {
            request_id
        } else {
            requested_generation
        })
        .await
    }

    async fn preview_analysis_index_repairs(
        &self,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<AnalysisIndexRepairCandidate>, StoreError> {
        let limit = limit.clamp(1, super::CONTENT_ANALYSIS_REPAIR_MAX_CANDIDATES);
        Ok(self
            .client()
            .query_consistent_map::<RepairCandidateRow, _>("preview_analysis_index_repairs", 
                "SELECT job.cache_key AS cache_key, job.target_node_id AS target_node_id,
                        job.fence AS fence, job.updated_at_ms AS updated_at_ms,
                        job.file_id AS file_id, job.source_size AS source_size,
                        job.source_mtime AS source_mtime, job.source_sha256 AS source_sha256,
                        job.pipeline_sha256 AS pipeline_sha256,
                        COALESCE((SELECT request.pipeline_version
                          FROM analysis_requests request
                         WHERE request.result_cache_key = job.cache_key
                           AND request.target_node_id = job.target_node_id
                         ORDER BY request.updated_at_ms DESC, request.request_id DESC LIMIT 1), '') AS pipeline_version,
                        COALESCE((SELECT request.video_identity
                          FROM analysis_requests request
                         WHERE request.result_cache_key = job.cache_key
                           AND request.target_node_id = job.target_node_id
                           AND request.video_identity <> ''
                         ORDER BY request.updated_at_ms DESC, request.request_id DESC LIMIT 1), '') AS video_identity,
                        CASE WHEN (CASE WHEN json_valid(job.index_diagnostic_json)
                                        THEN json_extract(job.index_diagnostic_json, '$.code')
                                        ELSE '' END) = 'index_completion_unverified'
                             THEN 'index_completion_unverified'
                             ELSE COALESCE(job.last_error_code, '') END AS cause,
                        COALESCE((SELECT repair.successor_request_id
                          FROM analysis_index_repairs repair
                         WHERE repair.repair_revision = 'video-completion-v1'
                           AND repair.file_id = job.file_id
                           AND repair.source_size = job.source_size
                           AND repair.source_mtime = job.source_mtime
                           AND repair.source_sha256 = job.source_sha256
                           AND repair.pipeline_sha256 = job.pipeline_sha256
                           AND repair.target_node_id = job.target_node_id), '') AS successor_request_id,
                        (EXISTS(SELECT 1 FROM cluster_fragment_index_artifacts artifact
                                WHERE artifact.cache_key = job.cache_key)
                          OR EXISTS(SELECT 1 FROM cluster_fragment_index_heads head
                                WHERE head.logical_cache_key = job.cache_key)) AS already_ready,
                        (SELECT COUNT(DISTINCT request.video_identity)
                           FROM analysis_requests request
                          WHERE request.result_cache_key = job.cache_key
                            AND request.target_node_id = job.target_node_id
                            AND request.video_identity <> '') AS identity_count
                   FROM cluster_fragment_index_jobs job
                  WHERE job.state = 'failed'
                    AND (job.last_error_code IN ('truncated','index_completion_unverified')
                      OR (CASE WHEN json_valid(job.index_diagnostic_json)
                               THEN json_extract(job.index_diagnostic_json, '$.code')
                               ELSE '' END) = 'index_completion_unverified')
                    AND (job.cache_key || '|' || job.target_node_id) > $1
                  ORDER BY job.cache_key, job.target_node_id LIMIT $2",
                params!(after.unwrap_or_default(), limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn apply_analysis_index_repair(
        &self,
        candidate: &AnalysisIndexRepairCandidate,
        successor_request_id: &str,
        now_ms: i64,
    ) -> Result<AnalysisIndexRepairResult, StoreError> {
        if candidate.repair_revision != super::CONTENT_ANALYSIS_REPAIR_REVISION
            || !candidate.has_valid_id()
            || candidate.eligibility != "eligible"
            || !analysis_request_id_is_valid(successor_request_id)
        {
            return Err(StoreError::Task(
                "invalid content-analysis repair candidate".to_owned(),
            ));
        }
        let active_limit = super::MAX_ACTIVE_ANALYSIS_REQUESTS
            .saturating_sub(super::CONTENT_ANALYSIS_REPAIR_HEADROOM);
        self.client()
            .txn("apply_analysis_index_repair", vec![
                (
                    "INSERT INTO analysis_requests
                        (request_id, file_id, source_size, source_mtime, component,
                         pipeline_version, video_identity, requested_generation,
                         expected_predecessor_generation, priority, trigger, force_rebuild,
                         target_node_id, state, owner_node_id, fence, lease_expires_ms,
                         attempts, not_before_ms, result_cache_key, last_error_code,
                         cancel_requested, created_at_ms, updated_at_ms)
                     SELECT $1, job.file_id, job.source_size, job.source_mtime,
                            'fragment_index', $2, $3, $1, '', 'forced', 'admin', 1,
                            job.target_node_id, 'queued', NULL, 0, NULL, 0, $4,
                            NULL, NULL, 0, $4, $4
                       FROM cluster_fragment_index_jobs job
                       JOIN files ON files.id = job.file_id
                      WHERE job.cache_key = $5 AND job.target_node_id = $6
                        AND job.state = 'failed'
                        AND (job.last_error_code IN ('truncated','index_completion_unverified')
                          OR (CASE WHEN json_valid(job.index_diagnostic_json)
                                   THEN json_extract(job.index_diagnostic_json, '$.code')
                                   ELSE '' END) = 'index_completion_unverified')
                        AND job.fence = $7 AND job.updated_at_ms = $8
                        AND job.file_id = $9 AND job.source_size = $10 AND job.source_mtime = $11
                        AND job.source_sha256 = $12 AND job.pipeline_sha256 = $13
                        AND files.size = job.source_size AND files.mtime = job.source_mtime
                        AND (SELECT COUNT(*) FROM analysis_requests
                              WHERE state IN ('queued','running','submitted')) < $14
                        AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_artifacts artifact
                                         WHERE artifact.cache_key = job.cache_key)
                        AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_heads head
                                         WHERE head.logical_cache_key = job.cache_key)
                        AND NOT EXISTS (SELECT 1 FROM analysis_requests active
                          WHERE active.file_id = job.file_id AND active.source_size = job.source_size
                            AND active.source_mtime = job.source_mtime
                            AND active.component = 'fragment_index'
                            AND ((active.pipeline_version = $2 AND active.video_identity = $3)
                              OR active.video_identity = '')
                            AND active.state IN ('queued','running','submitted','ready'))
                        AND NOT EXISTS (SELECT 1 FROM analysis_index_repairs repair
                          WHERE repair.repair_revision = $15 AND repair.file_id = job.file_id
                            AND repair.source_size = job.source_size
                            AND repair.source_mtime = job.source_mtime
                            AND repair.source_sha256 = job.source_sha256
                            AND repair.pipeline_sha256 = job.pipeline_sha256
                            AND repair.target_node_id = job.target_node_id)
                     ON CONFLICT DO NOTHING"
                        .to_owned(),
                    params!(
                        successor_request_id,
                        &candidate.pipeline_version,
                        &candidate.video_identity,
                        now_ms,
                        &candidate.predecessor_cache_key,
                        &candidate.target_node_id,
                        candidate.predecessor_fence,
                        candidate.predecessor_updated_at_ms,
                        candidate.file_id,
                        candidate.source_size,
                        candidate.source_mtime,
                        &candidate.source_sha256,
                        &candidate.pipeline_sha256,
                        active_limit,
                        &candidate.repair_revision
                    ),
                ),
                (
                    "INSERT INTO analysis_index_repairs
                        (repair_revision, file_id, source_size, source_mtime, source_sha256,
                         pipeline_sha256, target_node_id, video_identity,
                         predecessor_cache_key, predecessor_fence,
                         successor_request_id, created_at_ms)
                     SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12
                      WHERE EXISTS (SELECT 1 FROM analysis_requests successor
                         WHERE successor.request_id = $11 AND successor.file_id = $2
                           AND successor.source_size = $3 AND successor.source_mtime = $4
                           AND successor.pipeline_version = $13
                           AND successor.video_identity = $8
                           AND successor.target_node_id = $7
                           AND successor.requested_generation = $11
                           AND successor.force_rebuild = 1
                           AND successor.state = 'queued')
                     ON CONFLICT DO NOTHING"
                        .to_owned(),
                    params!(
                        &candidate.repair_revision,
                        candidate.file_id,
                        candidate.source_size,
                        candidate.source_mtime,
                        &candidate.source_sha256,
                        &candidate.pipeline_sha256,
                        &candidate.target_node_id,
                        &candidate.video_identity,
                        &candidate.predecessor_cache_key,
                        candidate.predecessor_fence,
                        successor_request_id,
                        now_ms,
                        &candidate.pipeline_version
                    ),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        let existing = self
            .client()
            .query_consistent_map::<AnalysisSettingRow, _>(
                "apply_analysis_index_repair",
                "SELECT successor_request_id AS value FROM analysis_index_repairs
                  WHERE repair_revision = $1 AND file_id = $2 AND source_size = $3
                    AND source_mtime = $4 AND source_sha256 = $5
                    AND pipeline_sha256 = $6 AND target_node_id = $7",
                params!(
                    &candidate.repair_revision,
                    candidate.file_id,
                    candidate.source_size,
                    candidate.source_mtime,
                    &candidate.source_sha256,
                    &candidate.pipeline_sha256,
                    &candidate.target_node_id
                ),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0);
        let successor_exists = if existing.as_deref() == Some(successor_request_id) {
            self.analysis_request(successor_request_id).await?.is_some()
        } else {
            false
        };
        Ok(AnalysisIndexRepairResult {
            candidate_id: candidate.candidate_id.clone(),
            status: match existing.as_deref() {
                Some(value) if value == successor_request_id && successor_exists => "created",
                Some(_) => "already_created",
                None => "stale",
            }
            .to_owned(),
            successor_request_id: existing.unwrap_or_default(),
        })
    }

    async fn cancel_analysis_request_admin(
        &self,
        request_id: &str,
        now_ms: i64,
    ) -> Result<Option<AnalysisRequest>, StoreError> {
        self.client()
            .txn(
                "cancel_analysis_request_admin",
                vec![
                    (
                        "UPDATE analysis_attempts
                        SET phase = 'canceled', phase_updated_at_ms = $1,
                            terminal_code = 'admin_cancelled'
                      WHERE (request_id, claim_epoch) = (
                        SELECT request_id, fence FROM analysis_requests
                         WHERE request_id = $2 AND state IN ('running', 'submitted'))"
                            .to_owned(),
                        params!(now_ms, request_id),
                    ),
                    (
                        "UPDATE analysis_requests
                        SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
                            fence = fence + 1, cancel_requested = 1,
                            last_error_code = 'admin_cancelled', updated_at_ms = $1
                      WHERE request_id = $2
                        AND state IN ('queued', 'running', 'submitted')"
                            .to_owned(),
                        params!(now_ms, request_id),
                    ),
                    (
                        "UPDATE cluster_fragment_index_jobs
                        SET state = 'cancelled', owner_node_id = NULL, lease_expires_ms = NULL,
                            fence = fence + 1, last_error_code = 'admin_cancelled',
                            updated_at_ms = $1
                      WHERE NOT EXISTS (SELECT 1 FROM background_fragment_targets shared
                        WHERE shared.cache_key = cluster_fragment_index_jobs.cache_key
                          AND shared.target_node_id = cluster_fragment_index_jobs.target_node_id)
                      AND state IN ('queued', 'running')
                        AND cache_key = (SELECT result_cache_key FROM analysis_requests
                                          WHERE request_id = $2)
                        AND target_node_id = (SELECT target_node_id FROM analysis_requests
                                              WHERE request_id = $2)
                        AND NOT EXISTS (
                          SELECT 1 FROM analysis_requests other
                           WHERE other.request_id <> $2
                             AND other.result_cache_key = cluster_fragment_index_jobs.cache_key
                             AND other.target_node_id = cluster_fragment_index_jobs.target_node_id
                             AND other.state IN ('queued', 'running', 'submitted'))"
                            .to_owned(),
                        params!(now_ms, request_id),
                    ),
                ],
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        self.analysis_request(request_id).await
    }

    async fn complete_analysis_request(
        &self,
        request: &AnalysisRequest,
        result_key: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if request.state != "running"
            || request.owner_node_id.is_empty()
            || result_key.is_empty()
            || result_key.len() > 160
        {
            return Err(StoreError::Task(
                "invalid direct analysis completion".to_owned(),
            ));
        }
        let results = self
            .client()
            .txn("complete_analysis_request", vec![
                (
                    "UPDATE analysis_requests
                    SET state = 'ready', owner_node_id = NULL, lease_expires_ms = NULL,
                        result_cache_key = $1, last_error_code = NULL, updated_at_ms = $2
                  WHERE component <> 'subtitle_source' AND request_id = $3 AND state = 'running' AND owner_node_id = $4
                    AND fence = $5 AND lease_expires_ms > $2
                    AND file_id = $6 AND source_size = $7 AND source_mtime = $8
                    AND EXISTS (SELECT 1 FROM files
                          WHERE id = $6 AND size = $7 AND mtime = $8)"
                        .to_owned(),
                    params!(
                        result_key,
                        now_ms,
                        &request.request_id,
                        &request.owner_node_id,
                        request.fence,
                        request.file_id,
                        request.source_size,
                        request.source_mtime
                    ),
                ),
                (
                    "UPDATE analysis_attempts
                        SET phase = 'published', phase_updated_at_ms = $1,
                            terminal_code = NULL
                      WHERE request_id = $2 AND claim_epoch = $3
                        AND EXISTS (SELECT 1 FROM analysis_requests
                              WHERE request_id = $2 AND state = 'ready'
                                AND fence = $3 AND updated_at_ms = $1)"
                        .to_owned(),
                    params!(now_ms, &request.request_id, request.fence),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(results.first() == Some(&1))
    }

    async fn publish_timeline_annotation_set_for_request(
        &self,
        request: &AnalysisRequest,
        duration_ms: i64,
        set: &crate::segplan::TimelineAnnotationSet,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if request.state != "running" || request.owner_node_id.is_empty() {
            return Err(StoreError::Task(
                "invalid timeline analysis publication".to_owned(),
            ));
        }
        let set = crate::store::timeline_annotations::validated(set, duration_ms)?;
        if set.source_identity.size != u64::try_from(request.source_size).unwrap_or(u64::MAX)
            || set.source_identity.mtime_ms != request.source_mtime
            || set.generation_id != request.requested_generation
        {
            return Err(StoreError::Task(
                "timeline analysis source identity does not match its request".to_owned(),
            ));
        }
        let annotations_json = serde_json::to_string(&set.annotations).map_err(|error| {
            StoreError::Database(format!("encode timeline annotations: {error}"))
        })?;
        let results = self
            .client()
            .txn(
                "publish_timeline_annotation_set_for_request",
                vec![
                    (
                        "UPDATE analysis_requests
                        SET state = 'ready', owner_node_id = NULL, lease_expires_ms = NULL,
                            result_cache_key = $1, last_error_code = NULL, updated_at_ms = $2
                      WHERE request_id = $3 AND component = 'skip_markers'
                        AND state = 'running' AND owner_node_id = $4
                        AND fence = $5 AND lease_expires_ms > $2
                        AND file_id = $6 AND source_size = $7 AND source_mtime = $8
                        AND requested_generation = $1
                        AND expected_predecessor_generation = COALESCE((
                          SELECT generation_id FROM timeline_annotation_sets
                           WHERE file_id = $6 AND source_size = $7 AND source_mtime = $8
                        ), '')
                        AND (force_rebuild = 1 OR COALESCE((
                          SELECT publication_priority FROM timeline_annotation_sets
                           WHERE file_id = $6 AND source_size = $7 AND source_mtime = $8
                        ), 'normal') <> 'forced')
                        AND NOT EXISTS (
                          SELECT 1 FROM analysis_requests newer
                           WHERE newer.file_id = $6 AND newer.source_size = $7
                             AND newer.source_mtime = $8 AND newer.component = 'skip_markers'
                             AND (newer.created_at_ms > analysis_requests.created_at_ms
                               OR (newer.created_at_ms = analysis_requests.created_at_ms
                                 AND newer.request_id > analysis_requests.request_id))
                             AND newer.state IN ('queued','running','submitted','ready'))
                        AND EXISTS (SELECT 1 FROM files
                              WHERE id = $6 AND size = $7 AND mtime = $8)"
                            .to_owned(),
                        params!(
                            &set.generation_id,
                            now_ms,
                            &request.request_id,
                            &request.owner_node_id,
                            request.fence,
                            request.file_id,
                            request.source_size,
                            request.source_mtime
                        ),
                    ),
                    (
                        "INSERT INTO timeline_annotation_sets
                        (file_id, source_size, source_mtime, argv_fingerprint,
                         generation_id, version, annotations_json, updated_at_ms,
                         publication_priority)
                     SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
                      WHERE EXISTS (SELECT 1 FROM analysis_requests
                        WHERE request_id = $10 AND component = 'skip_markers'
                          AND state = 'ready' AND fence = $11
                          AND file_id = $1 AND source_size = $2 AND source_mtime = $3
                          AND result_cache_key = $5 AND updated_at_ms = $8)
                     ON CONFLICT(file_id) DO UPDATE SET
                        source_size = excluded.source_size,
                        source_mtime = excluded.source_mtime,
                        argv_fingerprint = excluded.argv_fingerprint,
                        generation_id = excluded.generation_id,
                        version = excluded.version,
                        annotations_json = excluded.annotations_json,
                        updated_at_ms = excluded.updated_at_ms,
                        publication_priority = excluded.publication_priority"
                            .to_owned(),
                        params!(
                            request.file_id,
                            request.source_size,
                            set.source_identity.mtime_ms,
                            &set.source_identity.argv_fingerprint,
                            &set.generation_id,
                            i64::from(set.version),
                            annotations_json,
                            now_ms,
                            if request.force_rebuild {
                                "forced"
                            } else {
                                "normal"
                            },
                            &request.request_id,
                            request.fence
                        ),
                    ),
                    (
                        "UPDATE analysis_attempts
                        SET phase = 'published', phase_updated_at_ms = $1,
                            terminal_code = NULL
                      WHERE request_id = $2 AND claim_epoch = $3
                        AND EXISTS (SELECT 1 FROM analysis_requests
                              WHERE request_id = $2 AND state = 'ready'
                                AND fence = $3 AND updated_at_ms = $1)"
                            .to_owned(),
                        params!(now_ms, &request.request_id, request.fence),
                    ),
                ],
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        match (
            results.first().copied(),
            results.get(1).copied(),
            results.get(2).copied(),
        ) {
            (Some(1), Some(1), Some(1)) => Ok(true),
            (Some(0), Some(0), Some(0)) => Ok(false),
            _ => Err(StoreError::Task(
                "timeline analysis publication was not atomic".to_owned(),
            )),
        }
    }

    async fn analysis_history(
        &self,
        query: &AnalysisHistoryQuery,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<AnalysisHistoryPage, StoreError> {
        let limit = query.limit.clamp(10, 100);
        let filter = analysis_filter_code(query.filter);
        let search = analysis_search_pattern(&query.search);
        let states = analysis_state_pattern(&query.states);
        let now_ms = query.now_ms;
        let live = super::live_engine_targets_param(live_engines);
        let cursor = query.cursor.clone().unwrap_or(AnalysisHistoryCursor {
            sort_rank: -1,
            updated_at_ms: 0,
            row_key: String::new(),
        });
        let canonical = super::fragment_index_cluster::analysis_canonical_cte("$1");
        let counted = super::background_jobs_observation::counted_request_failures_sql("$1");
        let sql = format!(
            "{canonical}, matching AS (
               SELECT * FROM classified
                WHERE ($2 = 0
                  OR ($2 = 1 AND disposition IN ('working', 'automatic'))
                  OR ($2 = 2 AND disposition = 'attention')
                  OR ($2 = 3 AND disposition = 'ready')
                  OR ($2 = 4 AND disposition IN ('expected', 'unsupported'))
                      OR ($2 = 5 AND request_id IN ({counted})))
                  AND ($3 = '' OR LOWER(title) LIKE $3 ESCAPE '\\'
                    OR CAST(file_id AS TEXT) LIKE $3 ESCAPE '\\'
                    OR LOWER(row_key) LIKE $3 ESCAPE '\\'
                    OR LOWER(owner_node_id) LIKE $3 ESCAPE '\\'
                    OR LOWER(target_node_id) LIKE $3 ESCAPE '\\'
                    OR LOWER(request_error_code) LIKE $3 ESCAPE '\\'
                    OR LOWER(job_error_code) LIKE $3 ESCAPE '\\'
                    OR LOWER(state) LIKE $3 ESCAPE '\\')
                  AND ($4 = '' OR INSTR($4, ',' || CASE
                    WHEN COALESCE(NULLIF(job_error_code, ''), request_error_code) = 'source_superseded'
                      THEN 'stale'
                    WHEN state = 'queued' AND not_before_ms > $5 THEN 'retry_wait'
                    WHEN state = 'running' THEN 'claimed'
                    WHEN state = 'submitted' THEN 'staged'
                    WHEN state = 'ready' THEN 'published'
                    WHEN state = 'cancelled' THEN 'canceled'
                    ELSE state END || ',') > 0)
             ), page AS (
               SELECT {ANALYSIS_HISTORY_COLS}, sort_rank FROM matching
                WHERE $6 < 0 OR sort_rank > $6
                   OR (sort_rank = $6 AND updated_at_ms < $7)
                   OR (sort_rank = $6 AND updated_at_ms = $7 AND row_key > $8)
                ORDER BY sort_rank, updated_at_ms DESC, row_key
                LIMIT $9
             ), totals AS (
               SELECT COUNT(*) AS filtered_total FROM matching
             )
             SELECT {ANALYSIS_HISTORY_PAGE_COLS}, COALESCE(page.sort_rank, -1) AS sort_rank,
                    totals.filtered_total
               FROM totals LEFT JOIN page ON 1 = 1
              ORDER BY page.sort_rank, page.updated_at_ms DESC, page.row_key"
        );
        let mut rows = self
            .client()
            .query_consistent_map::<HistoryRow, _>(
                "analysis_history",
                sql,
                params!(
                    live,
                    filter,
                    search,
                    states,
                    now_ms,
                    cursor.sort_rank,
                    cursor.updated_at_ms,
                    cursor.row_key,
                    limit + 1
                ),
            )
            .await?;
        let filtered_total = rows.first().map_or(0, |row| row.2);
        rows.retain(|row| !row.0.row_key.is_empty());
        let has_more = rows.len() > limit as usize;
        if has_more {
            rows.pop();
        }
        let next_cursor = has_more.then(|| rows.last().expect("non-empty history page").1.clone());
        Ok(AnalysisHistoryPage {
            rows: rows.into_iter().map(|row| row.0).collect(),
            filtered_total,
            next_cursor,
        })
    }

    async fn analysis_status_summary(
        &self,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<AnalysisStatusSummary, StoreError> {
        let live = super::live_engine_targets_param(live_engines);
        let sql = analysis_status_summary_sql("$1");
        self.client()
            .query_consistent_map::<StatusSummaryRow, _>(
                "analysis_status_summary",
                sql,
                params!(live),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0)
            .ok_or_else(|| StoreError::Task("analysis summary returned no row".to_owned()))
    }

    async fn analysis_file_labels(&self, limit: i64) -> Result<Vec<AnalysisFileLabel>, StoreError> {
        let limit = limit.clamp(1, MAX_LIST_ROWS);
        Ok(self
            .client()
            .query_consistent_map::<LabelRow, _>(
                "analysis_file_labels",
                "SELECT files.id AS file_id, files.item_id AS item_id, items.title AS title
                   FROM files JOIN items ON items.id = files.item_id
                  WHERE files.id IN (
                    SELECT file_id FROM (
                      SELECT file_id FROM analysis_requests
                       ORDER BY updated_at_ms DESC, request_id LIMIT $1)
                    UNION SELECT file_id FROM (
                      SELECT file_id FROM cluster_fragment_index_jobs
                       ORDER BY updated_at_ms DESC, cache_key LIMIT $1))
                  ORDER BY files.id LIMIT $1",
                params!(limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn cluster_fragment_index_jobs(
        &self,
        limit: i64,
    ) -> Result<Vec<ClusterFragmentIndexJob>, StoreError> {
        let limit = limit.clamp(1, MAX_LIST_ROWS);
        Ok(self
            .client()
            .query_consistent_map::<JobRow, _>(
                "cluster_fragment_index_jobs",
                format!(
                    "SELECT {JOB_COLS} FROM cluster_fragment_index_jobs
                      ORDER BY CASE state WHEN 'running' THEN 0 WHEN 'queued' THEN 1
                        WHEN 'failed' THEN 2 ELSE 3 END, updated_at_ms DESC, cache_key
                      LIMIT $1"
                ),
                params!(limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn cluster_fragment_index_job(
        &self,
        cache_key: &str,
        target_node_id: &str,
    ) -> Result<Option<ClusterFragmentIndexJob>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<JobRow, _>("cluster_fragment_index_job", 
                format!("SELECT {JOB_COLS} FROM cluster_fragment_index_jobs WHERE cache_key = $1 AND target_node_id = $2"),
                params!(cache_key, target_node_id),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn cluster_fragment_index_current_generation(
        &self,
        logical_cache_key: &str,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<CacheKeyRow, _>(
                "cluster_fragment_index_current_generation",
                "SELECT generation_cache_key AS cache_key
                   FROM cluster_fragment_index_heads WHERE logical_cache_key = $1",
                params!(logical_cache_key),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn record_fragment_index_source(
        &self,
        observation: &FragmentIndexSourceObservation,
    ) -> Result<(), StoreError> {
        if observation.node_id.is_empty()
            || observation.node_id.len() > 128
            || observation.file_id <= 0
            || observation.object_version.is_empty()
            || observation.object_version.len() > 512
            || observation.source_size < 0
            || !valid_hex_digest(&observation.source_sha256)
        {
            return Err(StoreError::Task(
                "invalid fragment-index source observation".to_owned(),
            ));
        }
        self.execute(
            "record_fragment_index_source",
            "INSERT INTO cluster_fragment_index_sources
                (node_id, file_id, object_version, source_size, source_mtime,
                 source_sha256, observed_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT(node_id, file_id) DO UPDATE SET
                object_version = excluded.object_version,
                source_size = excluded.source_size,
                source_mtime = excluded.source_mtime,
                source_sha256 = excluded.source_sha256,
                observed_at_ms = excluded.observed_at_ms
                 WHERE cluster_fragment_index_sources.object_version !=
                       'hevc-full-v1:' || excluded.object_version",
            params!(
                &observation.node_id,
                observation.file_id,
                &observation.object_version,
                observation.source_size,
                observation.source_mtime,
                &observation.source_sha256,
                observation.observed_at_ms
            ),
        )
        .await?;
        Ok(())
    }

    async fn fragment_index_source(
        &self,
        node_id: &str,
        file_id: i64,
        object_version: &str,
    ) -> Result<Option<FragmentIndexSourceObservation>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<SourceRow, _>(
                "fragment_index_source",
                "SELECT node_id, file_id, object_version, source_size, source_mtime,
                        source_sha256, observed_at_ms
                   FROM cluster_fragment_index_sources
                  WHERE node_id = $1 AND file_id = $2 AND object_version = $3",
                params!(node_id, file_id, object_version),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn fragment_index_peer_sources(
        &self,
        node_id: &str,
        file_id: i64,
    ) -> Result<Vec<FragmentIndexSourceObservation>, StoreError> {
        Ok(self
            .client()
            .query_map::<SourceRow, _>(
                "fragment_index_peer_sources",
                "SELECT node_id, file_id, object_version, source_size, source_mtime,
                        source_sha256, observed_at_ms
                   FROM cluster_fragment_index_sources
                  WHERE file_id = $1 AND node_id != $2
                    AND object_version LIKE 'hevc-full-v1:%'
                  ORDER BY observed_at_ms DESC, node_id
                  LIMIT $3",
                params!(
                    file_id,
                    node_id,
                    crate::store::fragment_index_cluster::FRAGMENT_INDEX_PEER_SOURCE_LIMIT
                ),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn cluster_fragment_index_artifact(
        &self,
        cache_key: &str,
    ) -> Result<Option<ClusterFragmentIndexArtifact>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<ArtifactRow, _>(
                "cluster_fragment_index_artifact",
                "SELECT cache_key, file_id, source_size, source_mtime, source_sha256,
                        pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms
                   FROM cluster_fragment_index_artifacts WHERE cache_key = COALESCE((
                     SELECT generation_cache_key FROM cluster_fragment_index_heads
                      WHERE logical_cache_key = $1
                   ), $1)",
                params!(cache_key),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn cluster_fragment_index_availability(
        &self,
        node_id: &str,
        probes: &[crate::store::ClusterIndexAvailabilityProbe],
    ) -> Result<Vec<bool>, StoreError> {
        self.cluster_index_availability_read(
            "cluster_fragment_index_availability",
            node_id,
            probes,
            true,
        )
        .await
    }

    async fn enqueue_cluster_fragment_index(
        &self,
        job: &NewClusterFragmentIndexJob,
    ) -> Result<bool, StoreError> {
        use crate::store::background_jobs::{BackgroundJobStore, EnqueueOutcome};
        let result = self
            .enqueue_fragment_job(
                crate::store::background_jobs_fragment_admission::EnqueueFragmentJob {
                    job: job.clone(),
                    analysis_request: None,
                    repair: false,
                    now_ms: job.created_at_ms,
                },
            )
            .await?;
        match result {
            EnqueueOutcome::Accepted { .. } => Ok(true),
            EnqueueOutcome::Existing {
                job_id,
                cancelled: false,
                ..
            } => Ok(self.background_job(&job_id).await?.is_some_and(|job| {
                matches!(
                    job.state,
                    crate::store::background_jobs::JobState::Queued
                        | crate::store::background_jobs::JobState::Running
                        | crate::store::background_jobs::JobState::Succeeded
                )
            })),
            _ => Ok(false),
        }
    }

    async fn requeue_cluster_fragment_index(
        &self,
        replacement: &NewClusterFragmentIndexJob,
    ) -> Result<bool, StoreError> {
        use crate::store::background_jobs::{BackgroundJobStore, EnqueueOutcome};
        let result = self
            .enqueue_fragment_job(
                crate::store::background_jobs_fragment_admission::EnqueueFragmentJob {
                    job: replacement.clone(),
                    analysis_request: None,
                    repair: true,
                    now_ms: replacement.created_at_ms,
                },
            )
            .await?;
        let job_id = match result {
            EnqueueOutcome::Accepted { job_id, .. }
            | EnqueueOutcome::Existing {
                job_id,
                cancelled: false,
                ..
            } => job_id,
            _ => return Ok(false),
        };
        Ok(self.background_job(&job_id).await?.is_some_and(|job| {
            matches!(
                job.state,
                crate::store::background_jobs::JobState::Queued
                    | crate::store::background_jobs::JobState::Running
            )
        }))
    }

    async fn put_cluster_fragment_index_location(
        &self,
        location: &ClusterFragmentIndexLocation,
    ) -> Result<(), StoreError> {
        if location.cache_key.len() != 64
            || location.node_id.is_empty()
            || location.node_id.len() > 128
            || location.bytes <= 0
        {
            return Err(StoreError::Task(
                "invalid fragment-index location".to_owned(),
            ));
        }
        self.execute(
            "put_cluster_fragment_index_location",
            "INSERT INTO cluster_fragment_index_locations
                (cache_key, node_id, bytes, verified_at_ms, last_seen_at_ms)
             SELECT $1, $2, $3, $4, $5
              WHERE EXISTS (SELECT 1 FROM cluster_fragment_index_artifacts
                             WHERE cache_key = $1 AND bytes = $3)
             ON CONFLICT(cache_key, node_id) DO UPDATE SET
                bytes = excluded.bytes, verified_at_ms = excluded.verified_at_ms,
                last_seen_at_ms = excluded.last_seen_at_ms",
            params!(
                &location.cache_key,
                &location.node_id,
                location.bytes,
                location.verified_at_ms,
                location.last_seen_at_ms
            ),
        )
        .await?;
        Ok(())
    }

    async fn cluster_fragment_index_locations(
        &self,
        cache_key: &str,
    ) -> Result<Vec<ClusterFragmentIndexLocation>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<LocationRow, _>(
                "cluster_fragment_index_locations",
                "SELECT cache_key, node_id, bytes, verified_at_ms, last_seen_at_ms
                   FROM cluster_fragment_index_locations
                  WHERE cache_key = $1 ORDER BY last_seen_at_ms DESC, node_id LIMIT 128",
                params!(cache_key),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn fragment_index_builders_held_by(
        &self,
        node_id: &str,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<Vec<String>, StoreError> {
        Ok(self
            .client()
            .query_consistent_map::<BuilderRow, _>(
                "fragment_index_builders_held_by",
                "SELECT DISTINCT artifacts.built_by_node_id AS built_by_node_id
                   FROM cluster_fragment_index_locations AS locations
                   JOIN cluster_fragment_index_artifacts AS artifacts
                     ON artifacts.cache_key = locations.cache_key
                  WHERE locations.node_id = $1
                    AND artifacts.file_id = $2
                    AND artifacts.source_size = $3
                    AND artifacts.source_mtime = $4
                  ORDER BY artifacts.built_by_node_id
                  LIMIT 16",
                params!(node_id, file_id, source_size, source_mtime),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn forget_cluster_fragment_index_location(
        &self,
        cache_key: &str,
        node_id: &str,
    ) -> Result<bool, StoreError> {
        Ok(self
            .execute(
                "forget_cluster_fragment_index_location",
                "DELETE FROM cluster_fragment_index_locations
                  WHERE cache_key = $1 AND node_id = $2",
                params!(cache_key, node_id),
            )
            .await?
            == 1)
    }

    async fn owed_cluster_fragment_index_copies(
        &self,
        node_id: &str,
        now_ms: i64,
    ) -> Result<Vec<String>, StoreError> {
        let since = now_ms.saturating_sub(super::fragment_index_cluster::FRAGMENT_DELIVERY_HOLD_MS);
        Ok(self
            .client()
            .query_map::<CacheKeyRow, _>(
                "owed_cluster_fragment_index_copies",
                super::fragment_index_cluster::OWED_FRAGMENT_COPIES,
                params!(node_id, now_ms, since),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn prune_cluster_fragment_indexes(
        &self,
        older_than_ms: i64,
        limit: i64,
    ) -> Result<Vec<String>, StoreError> {
        if !(1..=512).contains(&limit) {
            return Err(StoreError::Task(
                "invalid cluster fragment-index prune bound".to_owned(),
            ));
        }
        self.execute(
            "prune_cluster_fragment_indexes",
            "DELETE FROM cluster_fragment_index_locations
              WHERE (cache_key, node_id) IN (
                SELECT cache_key, node_id
                  FROM cluster_fragment_index_locations
                 WHERE last_seen_at_ms < $1
                 ORDER BY last_seen_at_ms, cache_key, node_id
                 LIMIT $2
              )",
            params!(older_than_ms, limit),
        )
        .await?;
        let candidates = self
            .client()
            .query_consistent_map::<CacheKeyRow, _>(
                "prune_cluster_fragment_indexes",
                super::fragment_index_cluster::FRAGMENT_PRUNE_CANDIDATES,
                params!(older_than_ms, limit),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect::<Vec<_>>();
        // The terminal delete only looks at the candidates' jobs, so with no
        // candidate there is nothing to replicate.
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let candidate_keys = serde_json::to_string(&candidates)
            .map_err(|error| StoreError::Task(error.to_string()))?;
        let mut statements = Vec::with_capacity(candidates.len() * 2 + 1);
        for cache_key in &candidates {
            statements.push((
                "DELETE FROM cluster_fragment_index_heads
                  WHERE generation_cache_key = $1
                    AND EXISTS (SELECT 1 FROM cluster_fragment_index_jobs
                      WHERE cache_key = $1 AND updated_at_ms < $2)
                    AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_jobs
                      WHERE cache_key = $1 AND (state IN ('queued', 'running')
                        OR updated_at_ms >= $2))
                    AND NOT EXISTS (SELECT 1 FROM analysis_requests
                      WHERE result_cache_key = $1
                        AND state IN ('queued', 'running', 'submitted'))
                    AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_locations
                      WHERE cache_key = $1)"
                    .to_owned(),
                params!(cache_key, older_than_ms),
            ));
            statements.push((
                "DELETE FROM cluster_fragment_index_artifacts
                  WHERE cache_key = $1
                    AND EXISTS (SELECT 1 FROM cluster_fragment_index_jobs
                      WHERE cache_key = $1
                        AND state IN ('ready', 'failed', 'cancelled')
                        AND updated_at_ms < $2)
                    AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_jobs
                      WHERE cache_key = $1 AND (state IN ('queued', 'running')
                        OR updated_at_ms >= $2))
                    AND NOT EXISTS (SELECT 1 FROM analysis_requests
                      WHERE result_cache_key = $1
                        AND state IN ('queued', 'running', 'submitted'))
                    AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_locations
                      WHERE cache_key = $1)
                    AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_heads
                      WHERE generation_cache_key = $1)"
                    .to_owned(),
                params!(cache_key, older_than_ms),
            ));
        }
        statements.push((
            super::fragment_index_cluster::FRAGMENT_PRUNE_TERMINAL_JOBS.to_owned(),
            params!(candidate_keys, older_than_ms, limit),
        ));
        let results = self
            .client()
            .txn("prune_cluster_fragment_indexes", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(candidates
            .into_iter()
            .zip(results.chunks_exact(2))
            .filter_map(|(key, result)| (result[1] == 1).then_some(key))
            .collect())
    }
}

#[cfg(test)]
mod tests;

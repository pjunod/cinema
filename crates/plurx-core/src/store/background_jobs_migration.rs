//! Finite legacy cutover inbox. Only the schema can add entries; runtime
//! drains bounded, atomic pages and leaves capacity refusals pending.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::background_jobs::{EnqueueJob, JobPayload, JobRequest, QueueSql, ENQUEUE_SQL};
use crate::error::StoreError;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobMigrationStatus {
    pub accepted: i64,
    pub awaiting_import: i64,
    pub materialized: i64,
    pub failed: i64,
    pub cancelled: i64,
}

#[derive(Deserialize)]
struct LegacyEntry {
    legacy_key: String,
    kind: String,
    snapshot: Value,
}

pub(super) const STATUS_SQL: &str = r#"
SELECT json_object('accepted', COALESCE((SELECT source_count FROM background_job_migration), 0),
    'awaiting_import', COUNT(*) FILTER (WHERE state = 'awaiting_import'),
    'materialized', COUNT(*) FILTER (WHERE state = 'materialized'),
    'failed', COUNT(*) FILTER (WHERE state = 'failed'),
    'cancelled', COUNT(*) FILTER (WHERE state = 'cancelled')) AS result_json
FROM background_job_legacy WHERE json_extract($1, '$.unused') IS NULL
"#;

const PAGE_SQL: &str = r#"
SELECT json_object('legacy_key', legacy_key, 'kind', kind, 'snapshot', json(snapshot_json)) AS result_json
FROM background_job_legacy WHERE state = 'awaiting_import' AND json_extract($1, '$.unused') IS NULL
ORDER BY legacy_key LIMIT 128
"#;

const REJECT_SQL: &str = r#"
INSERT INTO background_job_lifecycle_commands (id, operation, request_json, result_json)
SELECT json_extract($1, '$.command_id'), 'legacy_reject', $1, '{}'
WHERE EXISTS (SELECT 1 FROM background_job_legacy WHERE legacy_key = json_extract($1, '$.legacy_key')
    AND state = 'awaiting_import') RETURNING result_json
"#;

fn invalid() -> StoreError {
    StoreError::Task("legacy queue entry has an invalid bounded payload".into())
}
fn number(row: &Value, field: &str) -> Result<i64, StoreError> {
    row[field].as_i64().ok_or_else(invalid)
}
fn string(row: &Value, field: &str) -> Result<String, StoreError> {
    row[field].as_str().map(str::to_owned).ok_or_else(invalid)
}
fn identity(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
fn canonical_id(value: &str) -> String {
    let bytes = Sha256::digest(value.as_bytes());
    let mut id = [0u8; 16];
    id.copy_from_slice(&bytes[..16]);
    uuid::Uuid::from_bytes(id).to_string()
}

fn prepare(entry: &LegacyEntry, now_ms: i64) -> Result<Value, StoreError> {
    let row = &entry.snapshot;
    if row["attempt_errors"]
        .as_str()
        .is_some_and(|s| s.len() > 1980)
        || row["index_diagnostic_json"]
            .as_str()
            .is_some_and(|s| s.len() > 8192)
        || number(row, "attempts")? < 0
    {
        return Err(invalid());
    }
    let (mut request, failures) = if entry.kind == "transcode_prepare" {
        let legacy = crate::domain::NewPretranscodeJob {
            id: string(row, "id")?,
            dedupe_key: string(row, "dedupe_key")?,
            file_id: number(row, "file_id")?,
            source_size: number(row, "source_size")?,
            source_mtime: number(row, "source_mtime")?,
            target_height: number(row, "target_height")?,
            policy_generation: string(row, "policy_generation")?,
            requirements_json: string(row, "requirements_json")?,
            reason: string(row, "reason")?,
            priority: number(row, "priority")?,
            not_before_ms: number(row, "not_before_ms")?,
            created_at_ms: now_ms,
        };
        let mut request = super::background_jobs_pretranscode::enqueue_request(&legacy)?;
        // Keeping the old unique active job ID preserves the existing staging
        // identity. Workers still verify source, recipe and every retained part.
        request.request.scope = "legacy:transcode".into();
        request.request.request_id = identity(&entry.legacy_key);
        (
            request,
            number(row, "attempts")?.saturating_add(i64::from(row["state"] == "running")),
        )
    } else if entry.kind == "fragment_index_build" {
        let job: super::NewClusterFragmentIndexJob =
            serde_json::from_value(row.clone()).map_err(|_| invalid())?;
        let payload = JobPayload::FragmentIndexBuild {
            file_id: job.file_id,
            source_generation: job.source_sha256.clone(),
            source_size: job.source_size,
            source_mtime: job.source_mtime,
            source_sha256: job.source_sha256,
            cache_key: job.cache_key.clone(),
            pipeline_digest: job.pipeline_sha256,
        };
        let dedupe_key = format!("fragment:{}", job.cache_key);
        let request_digest = hex::encode(Sha256::digest(
            serde_json::to_vec(&json!({"payload": payload, "target_node_id": job.target_node_id}))
                .map_err(|_| invalid())?,
        ));
        let analysis_id = row["analysis_request_id"].as_str();
        let request_id = analysis_id
            .map(str::to_owned)
            .unwrap_or_else(|| identity(&entry.legacy_key));
        let request = EnqueueJob {
            id: canonical_id(&dedupe_key),
            payload,
            dedupe_key,
            priority: match job.priority.as_str() {
                "foreground" => 3,
                "forced" => 2,
                _ => 1,
            },
            not_before_ms: job.not_before_ms,
            now_ms,
            request: JobRequest {
                scope: if analysis_id.is_some() {
                    "analysis"
                } else {
                    "legacy:fragment"
                }
                .into(),
                request_id: request_id.clone(),
                request_digest,
                consumer_kind: "fragment_analysis".into(),
                consumer_ref: request_id,
                target_node_id: (!job.target_node_id.is_empty()).then_some(job.target_node_id),
                deadline_ms: None,
                retain_identity: true,
            },
        };
        // Legacy fragment claims already charged the active attempt.
        (request, number(row, "attempts")?)
    } else {
        return Err(invalid());
    };
    request.now_ms = now_ms;
    request.request.deadline_ms = None;
    // Only analysis history owns an indefinitely retained request identity.
    // The sealed migration mapping already prevents re-import after ordinary
    // legacy receipts age out, without consuming waiter capacity forever.
    request.request.retain_identity = request.request.scope == "analysis";
    request.validate()?;
    let mut body = serde_json::to_value(request).map_err(|_| invalid())?;
    body["legacy_key"] = entry.legacy_key.clone().into();
    body["legacy_snapshot"] = row.clone();
    body["legacy_failures"] = failures.into();
    body["attempt_limit"] = row["attempt_limit"]
        .as_i64()
        .unwrap_or(5)
        .clamp(1, 20)
        .into();
    // A transport retry reuses request/canonical identities, but its transient
    // SQL command needs no durable identity of its own.
    Ok(body)
}

pub(super) async fn import_page<T: QueueSql>(store: &T, now_ms: i64) -> Result<bool, StoreError> {
    if now_ms < 0 {
        return Err(invalid());
    }
    let rows = store
        .queue_sql(PAGE_SQL.into(), "{}".into(), false, true)
        .await?;
    if rows.is_empty() {
        return Ok(false);
    }
    let mut statements = Vec::new();
    let mut bytes = 1024usize;
    for row in rows {
        let entry: LegacyEntry = serde_json::from_str(&row).map_err(|_| invalid())?;
        let (sql, body) = match prepare(&entry, now_ms) {
            Ok(body) => (ENQUEUE_SQL, body),
            Err(_) => (
                REJECT_SQL,
                json!({"command_id": uuid::Uuid::new_v4().to_string(),
                "legacy_key": entry.legacy_key, "now_ms": now_ms, "code": "legacy_payload_invalid"}),
            ),
        };
        let body = serde_json::to_string(&body).map_err(|_| invalid())?;
        // txn executes mutations without result sets; the durable mapping is
        // the acknowledgement, and replay reads the same sealed identities.
        let sql = sql
            .trim_end()
            .strip_suffix("RETURNING result_json")
            .ok_or_else(invalid)?;
        // Include duplicated statement bytes in the replicated WAL bound.
        let added = sql.len() + body.len() + 256;
        if bytes + added > 512 * 1024 {
            break;
        }
        bytes += added;
        statements.push((sql.to_owned(), body));
    }
    if statements.is_empty() {
        return Err(invalid());
    }
    store.queue_transaction(statements).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::background_jobs::{BackgroundJobStore, CancelJob, JobQuery, WaiterQuery};
    use crate::store::sqlite::SqliteStore;

    fn legacy_database() -> (tempfile::TempDir, std::path::PathBuf, rusqlite::Connection) {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("queue.sqlite");
        drop(SqliteStore::open(&path).expect("current schema"));
        let connection = rusqlite::Connection::open(&path).expect("legacy connection");
        connection.execute_batch("INSERT INTO libraries (id, name, kind, paths) VALUES (1, 'Migration', 'movies', '[]');
            INSERT INTO items (id, library_id, kind, title, sort_title) VALUES (1, 1, 'movie', 'Film', 'film');
            INSERT INTO files (id, item_id, path, size, mtime) VALUES (1, 1, '/migration.mkv', 100, 1);
            DELETE FROM background_job_migration;").expect("legacy catalogue");
        (directory, path, connection)
    }

    fn fragment(
        connection: &rusqlite::Connection,
        generation: usize,
        target: &str,
        attempts: i64,
        deadline: i64,
    ) {
        let pipeline = format!("{generation:064x}");
        let cache_key =
            crate::store::cluster_fragment_index_key(1, 100, 1, &"a".repeat(64), &pipeline)
                .expect("key");
        connection.execute("INSERT INTO cluster_fragment_index_jobs
            (cache_key, file_id, source_size, source_mtime, source_sha256, pipeline_sha256,
            priority, trigger, target_node_id, state, attempts, not_before_ms, created_at_ms, updated_at_ms,
            attempt_errors, index_retry_deadline_ms)
            VALUES (?1, 1, 100, 1, ?2, ?3, 'normal', 'background', ?4, 'queued', ?5, 0, 100, 100, ?6, ?7)",
            rusqlite::params![cache_key, "a".repeat(64), pipeline, target, attempts,
                vec!["index_budget_exceeded"; attempts as usize].join(","), deadline]).expect("legacy target");
    }

    fn seal(connection: &rusqlite::Connection) {
        let transaction = connection
            .unchecked_transaction()
            .expect("schema transaction");
        transaction
            .execute_batch(crate::store::background_jobs::SCHEMA)
            .expect("seal legacy source");
        transaction.commit().expect("seal commit");
    }

    #[tokio::test]
    async fn migration_converges_targets_and_preserves_individual_ledgers_across_restart() {
        let (_directory, path, connection) = legacy_database();
        fragment(&connection, 1, "node-a", 1, 600_000);
        fragment(&connection, 1, "node-b", 3, 900_000);
        seal(&connection);
        drop(connection);
        let store = SqliteStore::open(&path).expect("new binary");
        assert_eq!(
            store
                .job_migration_status()
                .await
                .expect("status")
                .awaiting_import,
            2
        );
        assert!(store.import_legacy_jobs(1_000).await.expect("page"));
        let jobs = store
            .list_jobs(JobQuery {
                node_id: None,
                state: None,
                kind: None,
                after_id: None,
                limit: 100,
            })
            .await
            .expect("jobs");
        assert_eq!(jobs.jobs.len(), 1);
        let job = &jobs.jobs[0];
        assert_eq!(
            job.failed_attempts, 0,
            "old targets are not summed into execution totals"
        );
        assert_eq!(job.retry_deadline_ms, 900_000);
        let interests = store
            .job_waiters(WaiterQuery {
                job_id: job.id.clone(),
                after: None,
                limit: 100,
            })
            .await
            .expect("interests");
        assert_eq!(interests.waiters.len(), 2);
        for waiter in interests.waiters {
            let expected = if waiter.target_node_id.as_deref() == Some("node-a") {
                (1, 600_000)
            } else {
                (3, 900_000)
            };
            assert_eq!((waiter.failed_attempts, waiter.retry_deadline_ms), expected);
        }
        drop(store);
        let restarted = SqliteStore::open(&path).expect("restart");
        assert!(!restarted.import_legacy_jobs(2_000).await.expect("replay"));
        let status = restarted
            .job_migration_status()
            .await
            .expect("conservation");
        assert_eq!(
            (status.accepted, status.materialized, status.awaiting_import),
            (2, 2, 0)
        );
    }

    #[test]
    fn admission_query_plan_stays_bounded_as_adapters_are_added() {
        let (_directory, _path, connection) = legacy_database();
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {ENQUEUE_SQL}"))
            .expect("admission plan");
        let steps = statement
            .query_map(["{}"], |_| Ok(()))
            .expect("plan rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("plan")
            .len();
        assert!(
            steps <= 512,
            "admission expanded into {steps} planner steps; materialize repeated single-row stages"
        );
    }

    #[test]
    fn admission_dedupe_seeks_active_key_and_preserves_legacy_fallback() {
        let (_directory, _path, connection) = legacy_database();
        connection
            .execute_batch(
                "INSERT INTO background_jobs
                    (id, kind, payload_version, payload_json, dedupe_key, priority, state,
                     not_before_ms, created_at_ms, updated_at_ms)
                 VALUES
                    ('active', 'fragment_index_build', 1, '{}', 'shared', 0, 'queued', 0, 1, 1),
                    ('7', 'fragment_index_build', 1, '{}', 'shared', 0, 'failed', 0, 2, 2),
                    ('mapped-a', 'fragment_index_build', 1, '{}', 'shared', 0, 'failed', 0, 3, 3),
                    ('mapped-b', 'fragment_index_build', 1, '{}', 'shared', 0, 'cancelled', 0, 3, 3),
                    ('wrong', 'fragment_index_build', 1, '{}', 'other', 0, 'failed', 0, 4, 4),
                    ('pending', 'fragment_index_build', 1, '{}', 'shared', 0, 'failed', 0, 4, 4),
                    ('wrong-kind', 'transcode_prepare', 1, '{}', 'shared', 0, 'failed', 0, 4, 4);
                 INSERT INTO background_job_legacy (legacy_key, kind, snapshot_json, state, job_id)
                 VALUES
                    ('a', 'fragment_index_build', json_object('cache_key', 7), 'materialized', 'mapped-a'),
                    ('a-duplicate', 'fragment_index_build', json_object('cache_key', 7), 'materialized', 'mapped-a'),
                    ('b', 'fragment_index_build', json_object('cache_key', 7), 'materialized', 'mapped-b'),
                    ('wrong', 'fragment_index_build', json_object('cache_key', 7), 'materialized', 'wrong'),
                    ('pending', 'fragment_index_build', json_object('cache_key', 7), 'awaiting_import', 'pending'),
                    ('wrong-kind', 'transcode_prepare', json_object('cache_key', 7), 'materialized', 'wrong-kind'),
                    ('null', 'fragment_index_build', json_object('cache_key', 7), 'materialized', NULL);",
            )
            .expect("dedupe fixture");
        let (snapshot, _) = ENQUEUE_SQL
            .split_once("\n), active AS MATERIALIZED")
            .expect("enqueue snapshot");
        let sql = format!("{snapshot}\n) SELECT keyed_job FROM snapshot");
        let mut statement = connection.prepare(&sql).expect("keyed job lookup");
        let mut chosen = |body: &serde_json::Value| {
            statement.reset_status(rusqlite::StatementStatus::VmStep);
            let id: Option<String> = statement
                .query_row([body.to_string()], |row| row.get(0))
                .expect("chosen job");
            (id, statement.get_status(rusqlite::StatementStatus::VmStep))
        };
        let ordinary = json!({"id": 7, "dedupe_key": "shared", "payload": {"cache_key": 7}});
        let explicit_null = json!({
            "id": 7, "dedupe_key": "shared", "payload": {"cache_key": 7}, "legacy_key": null
        });
        let legacy = json!({
            "id": "mapped-b", "dedupe_key": "shared", "payload": {"cache_key": 7}, "legacy_key": "old"
        });
        for body in [&ordinary, &explicit_null, &legacy] {
            assert_eq!(chosen(body).0.as_deref(), Some("active"));
        }
        connection
            .execute("DELETE FROM background_jobs WHERE id = 'active'", [])
            .expect("remove active job");
        let miss = chosen(&ordinary);
        assert_eq!(miss.0, None);
        let fallback = chosen(&legacy);
        assert_eq!(fallback.0.as_deref(), Some("mapped-a"));
        assert_eq!(chosen(&explicit_null).0.as_deref(), Some("mapped-a"));
        let mut requested = explicit_null.clone();
        requested["payload"]["cache_key"] = json!("7");
        assert_eq!(chosen(&requested).0.as_deref(), Some("7"));
        requested["id"] = json!(null);
        assert_eq!(chosen(&requested).0, None);

        let mut explain = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("dedupe plan");
        let plan = explain
            .query_map(["{}"], |row| row.get::<_, String>(3))
            .expect("plan rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("plan");
        assert!(
            plan.iter().any(|step| step
                .contains("SEARCH background_jobs USING INDEX background_jobs_active_key")),
            "{plan:?}"
        );
        assert!(
            plan.iter().any(|step| step
                .contains("SEARCH background_jobs USING INDEX sqlite_autoindex_background_jobs_1")),
            "{plan:?}"
        );

        connection
            .execute_batch(
                "WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n < 1024)
                 INSERT INTO background_jobs
                    (id, kind, payload_version, payload_json, dedupe_key, priority, state,
                     not_before_ms, created_at_ms, updated_at_ms)
                 SELECT 'unrelated:' || n, 'fragment_index_build', 1, '{}', 'other', 0,
                    'succeeded', 0, n, n FROM rows;",
            )
            .expect("unrelated terminal jobs");
        assert_eq!(chosen(&ordinary), miss);
        assert_eq!(chosen(&legacy), fallback);
    }

    #[test]
    fn cache_repair_requires_the_latest_job_across_kinds() {
        use crate::store::background_jobs::CACHE_REPAIR_PREDECESSOR_SQL;
        use rusqlite::{OptionalExtension, StatementStatus};

        let (_directory, _path, connection) = legacy_database();
        let seed = |id: &str, kind: &str, state: &str, created_at: i64| {
            connection
                .execute(
                    "INSERT INTO background_jobs
                        (id, kind, payload_version, payload_json, dedupe_key, priority, state,
                         not_before_ms, created_at_ms, updated_at_ms, result_ref)
                     VALUES (?1, ?2, 1, '{}', 'shared', 0, ?3, 0, ?4, ?4, '{}')",
                    rusqlite::params![id, kind, state, created_at],
                )
                .expect("seed retained job");
        };
        let guard_start = "WHEN json_type(body, '$.cache_repair_of') IS NOT NULL AND NOT EXISTS (";
        let (_, rest) = ENQUEUE_SQL
            .split_once(guard_start)
            .expect("cache-repair guard");
        let (guard, _) = rest.split_once(" THEN 'no_demand'").expect("guard verdict");
        let guard_sql = format!(
            "WITH input AS (SELECT json($1) AS body)
             SELECT CASE {guard_start}{guard} THEN 0 ELSE 1 END FROM input"
        );
        let has_statistics: bool = connection
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'sqlite_stat1')",
                [],
                |row| row.get(0),
            )
            .expect("fixture statistics");
        assert!(!has_statistics);
        let mut advisory = connection
            .prepare(CACHE_REPAIR_PREDECESSOR_SQL)
            .expect("advisory query");
        let mut guard = connection
            .prepare(&guard_sql)
            .expect("replicated guard query");
        let mut check = |id: &str, key: &str, expected: bool| {
            let body = json!({"cache_repair_of": id, "dedupe_key": key}).to_string();
            advisory.reset_status(StatementStatus::VmStep);
            guard.reset_status(StatementStatus::VmStep);
            let predecessor: Option<String> = advisory
                .query_row([&body], |row| row.get(0))
                .optional()
                .expect("advisory predecessor");
            assert_eq!(
                predecessor.map(|result| serde_json::from_str::<serde_json::Value>(&result)
                    .expect("predecessor JSON")["id"]
                    .clone()),
                expected.then(|| json!(id))
            );
            let accepted: bool = guard
                .query_row([&body], |row| row.get(0))
                .expect("replicated guard");
            assert_eq!(accepted, expected, "cache repair of {id} for {key}");
            (
                advisory.get_status(StatementStatus::VmStep),
                guard.get_status(StatementStatus::VmStep),
            )
        };
        check("transcode-b", "shared", false);
        seed("transcode-b", "transcode_prepare", "succeeded", 10);
        seed("transcode-a", "transcode_prepare", "failed", 10);
        seed("z-artwork", "artwork_fetch", "succeeded", 9);
        check("transcode-b", "shared", true);
        check("transcode-b", "missing", false);

        seed("z-fragment", "fragment_index_build", "failed", 10);
        check("transcode-b", "shared", false);
        seed("transcode-c", "transcode_prepare", "succeeded", 11);
        let before = check("transcode-c", "shared", true);
        connection.execute_batch(
            "WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n < 8000)
             INSERT INTO background_jobs
                (id, kind, payload_version, payload_json, dedupe_key, priority, state,
                 not_before_ms, created_at_ms, updated_at_ms)
             SELECT 'unrelated:' || n, 'artwork_fetch', 1, '{}', 'other', 0, 'succeeded', 0, n, n
             FROM rows;"
        ).expect("unrelated retained history");
        let after = check("transcode-c", "shared", true);
        assert!(
            after.0 <= before.0 + 8 && after.1 <= before.1 + 8,
            "adding unrelated history grew the repair lookup from {before:?} to {after:?} VM steps"
        );
        seed("transcode-d", "transcode_prepare", "failed", 11);
        check("transcode-c", "shared", false);

        for sql in [CACHE_REPAIR_PREDECESSOR_SQL, &guard_sql] {
            let mut explain = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("repair query plan");
            let plan = explain
                .query_map(["{}"], |row| row.get::<_, String>(3))
                .expect("plan rows")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("plan details");
            assert!(
                plan.iter().any(
                    |step| step.contains("SEARCH background_jobs") && step.contains("(kind>?)")
                ),
                "{plan:?}"
            );
            assert!(
                plan.iter().any(
                    |step| step.contains("background_jobs_later_run (kind=? AND dedupe_key=?)")
                ),
                "{plan:?}"
            );
        }
    }

    #[test]
    fn artifact_hydrate_retry_seeks_keys_and_checks_full_uris() {
        let start =
            "AND json_extract(body, '$.payload.kind') = 'artifact_hydrate' AND NOT EXISTS (";
        let (_, rest) = ENQUEUE_SQL.split_once(start).expect("artifact retry guard");
        let (probe, _) = rest
            .split_once(") THEN 'source_changed'")
            .expect("guard verdict");
        let sql =
            format!("WITH input AS (SELECT json($1) AS body) SELECT EXISTS ({probe}) FROM input");
        for encoding in ["UTF-8", "UTF-16le", "UTF-16be"] {
            let connection = rusqlite::Connection::open_in_memory().expect("retry fixture");
            connection
                .execute_batch(&format!(
                    "PRAGMA encoding = '{encoding}';
                     CREATE TABLE files(id INTEGER PRIMARY KEY, size INTEGER, mtime INTEGER);
                     CREATE TABLE cluster_fragment_index_artifacts(
                       cache_key TEXT PRIMARY KEY, file_id INTEGER, source_size INTEGER, source_mtime INTEGER
                     ) STRICT;
                     CREATE TABLE background_artwork_locations(artifact_key TEXT PRIMARY KEY) STRICT;
                     CREATE TABLE background_transcode_artifacts(
                       recipe_hash TEXT, manifest_digest TEXT, file_id INTEGER, source_size INTEGER, source_mtime INTEGER
                     ) STRICT;
                     INSERT INTO files VALUES (1, 100, 100);"
                ))
                .expect("retry fixture schema");
            connection
                .execute(
                    "INSERT INTO cluster_fragment_index_artifacts VALUES (?1, 1, 100, 100)",
                    ["é\0fragment"],
                )
                .expect("fragment");
            connection
                .execute(
                    "INSERT INTO background_artwork_locations VALUES (?1)",
                    ["é\0artwork"],
                )
                .expect("artwork");
            let accepts = |uri: &str| {
                connection
                    .query_row(
                        &sql,
                        [json!({"payload": {"artifact_key": uri}}).to_string()],
                        |row| row.get::<_, bool>(0),
                    )
                    .expect("artifact retry verdict")
            };
            assert!(accepts("fragment:é\0fragment"), "{encoding}");
            assert!(accepts("artwork:é\0artwork"), "{encoding}");
            for mismatched in [
                "FRAGMENT:é\0fragment",
                "ARTWORK:é\0artwork",
                "artwork:é",
                "fragment:é",
                "artwork:é\0fragment",
            ] {
                assert!(!accepts(mismatched), "{encoding}: {mismatched:?}");
            }
            connection
                .execute("UPDATE files SET mtime = 101", [])
                .expect("replace fragment source");
            assert!(!accepts("fragment:é\0fragment"), "{encoding}");

            let mut explain = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("artifact retry plan");
            let plan = explain
                .query_map(["{}"], |row| row.get::<_, String>(3))
                .expect("plan rows")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("plan");
            for index in [
                "sqlite_autoindex_cluster_fragment_index_artifacts_1",
                "sqlite_autoindex_background_artwork_locations_1",
            ] {
                assert!(
                    plan.iter()
                        .any(|step| step.contains(index) && step.contains("SEARCH artifact")),
                    "{encoding}: {plan:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn migration_overflow_retains_all_accepted_work_until_capacity_frees() {
        let (_directory, path, connection) = legacy_database();
        let transaction = connection
            .unchecked_transaction()
            .expect("legacy seed transaction");
        for index in 0..2_050 {
            fragment(&transaction, index, "node-a", 0, 0);
            transaction.execute("INSERT INTO pretranscode_jobs
                (id, dedupe_key, file_id, source_size, source_mtime, target_height, policy_generation,
                requirements_json, reason, priority, state, not_before_ms, created_at_ms, updated_at_ms)
                VALUES (?1, ?2, 1, 100, 1, 720, 'policy:1', ?3, 'recent', 0, 'queued', 0, 100, 100)",
                rusqlite::params![uuid::Uuid::new_v4().to_string(), format!("transcode:{index}"),
                    json!({"version":1,"decoder":"h264","acceptable_encoder_families":["software"],
                        "output_contract":"hls-v1","tone_map":false,"output_grade":"sdr","scratch_bytes":1024}).to_string()]
            ).expect("legacy transcode");
        }
        transaction.commit().expect("legacy commit");
        seal(&connection);
        drop(connection);
        let store = SqliteStore::open(&path).expect("new binary");
        let mut full = store.job_migration_status().await.expect("initial status");
        // SQL size determines how many entries fit on a page. Each successful
        // page must remove at least one pending entry before capacity stops
        // progress, so allow one final page to observe that refusal.
        for _ in 0..=full.awaiting_import {
            let pending = full.awaiting_import;
            store.import_legacy_jobs(1_000).await.expect("bounded page");
            full = store.job_migration_status().await.expect("progress");
            if full.awaiting_import == pending {
                break;
            }
        }
        assert_eq!(full.accepted, 4_100);
        assert_eq!(
            full.materialized, 3_840,
            "foreground headroom remains available"
        );
        assert_eq!(full.awaiting_import, 260);
        // Free precisely the overflow. Cancelling all 3,840 accepted jobs
        // repeats unrelated cancellation coverage and dominates the fast lane;
        // retaining the others also proves draining does not discard them.
        let mut remaining = full.awaiting_import as usize;
        let mut cursor = None;
        loop {
            let page = store
                .list_jobs(JobQuery {
                    node_id: None,
                    state: None,
                    kind: None,
                    after_id: cursor,
                    limit: 128,
                })
                .await
                .expect("page");
            for job in page.jobs.into_iter().take(remaining) {
                store
                    .cancel_job(CancelJob {
                        job_id: job.id,
                        now_ms: 2_000,
                    })
                    .await
                    .expect("free capacity");
                remaining -= 1;
            }
            cursor = page.next_after_id;
            if remaining == 0 || cursor.is_none() {
                break;
            }
        }
        assert_eq!(remaining, 0, "freed the overflow capacity");
        // Each page also budgets duplicated SQL bytes. SQL growth may reduce
        // rows per page; require progress until every accepted overflow drains,
        // with at most one page per pending job rather than a guessed page count.
        let mut pending = full.awaiting_import;
        for _ in 0..full.awaiting_import {
            store.import_legacy_jobs(3_000).await.expect("drain");
            let progress = store.job_migration_status().await.expect("drain progress");
            assert!(
                progress.awaiting_import < pending,
                "drain must make progress"
            );
            pending = progress.awaiting_import;
            if pending == 0 {
                break;
            }
        }
        assert_eq!(pending, 0, "bounded drain exhausted all accepted overflow");
        let done = store.job_migration_status().await.expect("done");
        assert_eq!(
            (
                done.accepted,
                done.materialized,
                done.awaiting_import,
                done.failed
            ),
            (4_100, 4_100, 0, 0)
        );
    }
    #[tokio::test]
    async fn migration_terminal_legacy_receipts_expire_without_reimporting_work() {
        let (_directory, path, connection) = legacy_database();
        fragment(&connection, 1, "node-a", 0, 0);
        let id = uuid::Uuid::new_v4().to_string();
        connection.execute("INSERT INTO pretranscode_jobs
            (id, dedupe_key, file_id, source_size, source_mtime, target_height, policy_generation,
             requirements_json, reason, priority, state, not_before_ms, created_at_ms, updated_at_ms)
            VALUES (?1, 'legacy-retention', 1, 100, 1, 720, 'policy:1', ?2, 'recent', 0, 'queued', 0, 100, 100)",
            rusqlite::params![id, json!({"version":1,"decoder":"h264","acceptable_encoder_families":["software"],
                "output_contract":"hls-v1","tone_map":false,"output_grade":"sdr","scratch_bytes":1024}).to_string()]).expect("transcode");
        seal(&connection);
        let store = SqliteStore::open(&path).expect("new binary");
        while store.import_legacy_jobs(1000).await.expect("import") {}
        let jobs = store
            .list_jobs(JobQuery {
                node_id: None,
                state: None,
                kind: None,
                after_id: None,
                limit: 128,
            })
            .await
            .expect("jobs");
        assert_eq!(jobs.jobs.len(), 2);
        for job in jobs.jobs {
            store
                .cancel_job(CancelJob {
                    job_id: job.id,
                    now_ms: 2000,
                })
                .await
                .expect("finish interest");
        }
        let count = || {
            connection
                .query_row("SELECT COUNT(*) FROM background_job_waiters", [], |row| {
                    row.get::<_, i64>(0)
                })
                .expect("waiters")
        };
        store
            .maintain_jobs(604_800_999)
            .await
            .expect("before receipt expiry");
        assert_eq!(count(), 2, "seven-day replay receipts are retained");
        while store
            .maintain_jobs(604_803_000)
            .await
            .expect("retire details")
        {}
        assert_eq!(count(), 0, "ordinary legacy receipts return their capacity");
        assert!(!store
            .import_legacy_jobs(604_803_001)
            .await
            .expect("sealed replay"));
        assert_eq!(
            store
                .job_migration_status()
                .await
                .expect("sealed mapping")
                .materialized,
            2
        );
        assert_eq!(
            count(),
            0,
            "sealed mapping, not an immortal waiter, prevents replay"
        );
    }

    #[tokio::test]
    async fn migration_page_failure_rolls_back_jobs_receipts_and_cursor_together() {
        let (_directory, path, connection) = legacy_database();
        fragment(&connection, 1, "node-a", 0, 0);
        fragment(&connection, 2, "node-b", 0, 0);
        seal(&connection);
        connection
            .execute_batch(
                "CREATE TRIGGER fail_second_legacy_mapping
            BEFORE UPDATE OF state ON background_job_legacy
            WHEN NEW.state = 'materialized' AND EXISTS (
                SELECT 1 FROM background_job_legacy WHERE state = 'materialized')
            BEGIN SELECT RAISE(ABORT, 'injected mid-page failure'); END;",
            )
            .expect("fault trigger");
        drop(connection);
        let store = SqliteStore::open(&path).expect("store");
        assert!(store.import_legacy_jobs(1_000).await.is_err());
        let status = store
            .job_migration_status()
            .await
            .expect("status after failure");
        assert_eq!(
            (status.accepted, status.materialized, status.awaiting_import),
            (2, 0, 2)
        );
        assert!(store
            .list_jobs(JobQuery {
                node_id: None,
                state: None,
                kind: None,
                after_id: None,
                limit: 100
            })
            .await
            .expect("jobs")
            .jobs
            .is_empty());
        drop(store);
        let connection = rusqlite::Connection::open(&path).expect("inspect committed state");
        for table in [
            "background_job_waiters",
            "background_fragment_targets",
            "background_job_commands",
        ] {
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("rolled back table");
            assert_eq!(count, 0, "{table}");
        }
        connection
            .execute_batch("DROP TRIGGER fail_second_legacy_mapping")
            .expect("clear injected fault");
        drop(connection);
        let restarted = SqliteStore::open(&path).expect("restart");
        assert!(restarted
            .import_legacy_jobs(2_000)
            .await
            .expect("replay page"));
        assert!(!restarted
            .import_legacy_jobs(3_000)
            .await
            .expect("idempotent replay"));
        let status = restarted
            .job_migration_status()
            .await
            .expect("recovered status");
        assert_eq!(
            (status.accepted, status.materialized, status.awaiting_import),
            (2, 2, 0)
        );
    }

    #[tokio::test]
    async fn migration_charges_stopped_transcode_once_and_preserves_staging_identity() {
        let (_directory, path, connection) = legacy_database();
        let id = uuid::Uuid::new_v4().to_string();
        connection.execute("INSERT INTO pretranscode_jobs
            (id, dedupe_key, file_id, source_size, source_mtime, target_height, policy_generation,
             requirements_json, reason, priority, state, owner_node_id, staging_node_id, fence,
             lease_expires_ms, attempts, not_before_ms, created_at_ms, updated_at_ms)
            VALUES (?1, 'legacy-resume', 1, 100, 1, 720, 'policy:1', ?2, 'recent', 0,
                'running', 'old-worker', 'old-worker', 7, 9000, 2, 0, 100, 100)",
            rusqlite::params![id, json!({"version":1,"decoder":"h264","acceptable_encoder_families":["software"],
                "output_contract":"hls-v1","tone_map":false,"output_grade":"sdr","scratch_bytes":1024}).to_string()]
        ).expect("legacy running producer");
        seal(&connection);
        drop(connection);
        let store = SqliteStore::open(&path).expect("store");
        assert!(store.import_legacy_jobs(1000).await.expect("import"));
        let imported = store
            .background_job(&id)
            .await
            .expect("job")
            .expect("preserved id");
        assert_eq!(
            imported.state,
            crate::store::background_jobs::JobState::Queued
        );
        assert_eq!(imported.failed_attempts, 3);
        assert!(
            imported.token.is_none(),
            "legacy ownership must never authorize publication"
        );
        let checkpoint = imported.checkpoint.expect("staging checkpoint");
        assert_eq!(checkpoint["staging_node_id"], "old-worker");
        assert_eq!(checkpoint["legacy_job_id"], id);
        assert_eq!(checkpoint["prefer_until_ms"], 31_000);
        drop(store);
        let restarted = SqliteStore::open(&path).expect("restart");
        assert!(!restarted.import_legacy_jobs(2000).await.expect("replay"));
        assert_eq!(
            restarted
                .background_job(&id)
                .await
                .expect("job")
                .expect("job")
                .failed_attempts,
            3
        );
    }
}

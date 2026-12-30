//! SQLite v160 and the replicated command dispatch expansion.
use crate::error::StoreError;
use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("background_job_dispatch_expand.sql");
pub(crate) const SHAPE_SQL: &str =
    "SELECT name,sql FROM sqlite_schema WHERE sql IS NOT NULL AND ( \
     name GLOB 'job_dispatch_*' OR name GLOB 'background_job_*_commands' \
     OR name IN ('background_analysis_cancelled','background_prediction_retired', \
                 'background_artifact_repair_stopped','background_transcode_producer_recorded')) ORDER BY name";
pub(crate) const MARKER_SQL: &str =
    "SELECT coalesce((SELECT version FROM job_dispatch_schema WHERE singleton=1), 0) AS count";

fn shape(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut statement = conn.prepare(SHAPE_SQL)?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn expected_shape() -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open_in_memory().expect("command schema fixture");
    // Only the tables on which dispatch attaches a trigger are required to
    // parse the schema. The complete migration is exercised on both stores.
    conn.execute_batch(
        "CREATE TABLE analysis_requests(id);
         CREATE TABLE background_predictions(id);
         CREATE TABLE background_artifact_repairs(id);
         CREATE TABLE background_job_waiters(id);
         CREATE TABLE background_transcode_artifacts(id);
         CREATE TABLE background_library_requests(id);
         CREATE TABLE background_source_service_grants(id);
         CREATE TRIGGER background_analysis_cancelled AFTER UPDATE ON analysis_requests
             BEGIN SELECT 1; END;
         CREATE TRIGGER background_prediction_retired AFTER UPDATE ON background_predictions
             BEGIN SELECT 1; END;
         CREATE TRIGGER background_artifact_repair_stopped AFTER UPDATE ON background_artifact_repairs
             BEGIN SELECT 1; END;
         CREATE TRIGGER background_transcode_producer_recorded AFTER INSERT ON background_transcode_artifacts
             BEGIN SELECT 1; END;",
    )
    .expect("command schema fixture dependencies");
    conn.execute_batch(SCHEMA).expect("command dispatch schema");
    shape(&conn).expect("command dispatch catalog")
}

static EXPECTED: LazyLock<Vec<(String, String)>> = LazyLock::new(expected_shape);

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if shape(conn)? == *EXPECTED && conn.query_row(MARKER_SQL, [], |row| row.get::<_, i64>(0))? == 1
    {
        return Ok(());
    }
    Err(StoreError::Migration(
        "invalid command dispatch schema".into(),
    ))
}

/// Whether SQLite has the complete dispatch catalogue (`true`) or none of it
/// (`false`). A partial or altered catalogue is refused.
pub(crate) fn installed_sqlite(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    let actual = shape(conn)?;
    if installed(&actual)? {
        verify_sqlite(conn)?;
        return Ok(true);
    }
    Ok(false)
}

#[cfg(feature = "hiqlite-store")]
pub(crate) fn installed_hiqlite(actual: &[(String, String)]) -> Result<bool, StoreError> {
    installed(actual)
}

fn installed(actual: &[(String, String)]) -> Result<bool, StoreError> {
    if actual == EXPECTED.as_slice() {
        return Ok(true);
    }
    if !actual.iter().any(|(name, _)| {
        name.starts_with("job_dispatch_")
            || name.starts_with("background_job_") && name.ends_with("_commands")
    }) {
        return Ok(false);
    }
    Err(StoreError::Migration(
        "invalid command dispatch schema".into(),
    ))
}

#[cfg(feature = "hiqlite-store")]
pub(crate) fn hiqlite_statements() -> impl Iterator<Item = &'static str> {
    SCHEMA
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SqliteStore;
    use rusqlite::StatementStatus;

    #[test]
    fn dispatch_expansion_preserves_legacy_and_family_command_results() {
        for recursive_triggers in [false, true] {
            let conn = SqliteStore::open_migrated_through(159).expect("previous schema");
            conn.pragma_update(None, "recursive_triggers", recursive_triggers)
                .expect("trigger mode");
            let legacy_table = "background_job_commands";
            let family_table = "background_job_lifecycle_commands";
            let renew = |table| {
                conn.query_row(
                    &format!(
                        "INSERT INTO {table} VALUES ('test-renew','renew','{{}}','[]') \
                         RETURNING result_json"
                    ),
                    [],
                    |row| row.get::<_, String>(0),
                )
                .expect("renew command")
            };
            let original = renew(legacy_table);
            conn.execute_batch(SCHEMA).expect("dispatch expansion");
            verify_sqlite(&conn).expect("expanded dispatch shape");
            assert_eq!(renew(legacy_table), original);
            assert_eq!(renew(family_table), original);
            let envelopes: i64 = conn
                .query_row(
                    "SELECT (SELECT count(*) FROM background_job_commands) + \
                            (SELECT count(*) FROM background_job_lifecycle_commands)",
                    [],
                    |row| row.get(0),
                )
                .expect("remaining envelopes");
            assert_eq!(envelopes, 0);
            conn.execute(
                "INSERT INTO background_job_commands VALUES ('future','unknown','{}','{}')",
                [],
            )
            .expect("legacy unknown operation");
            let retained: bool = conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM background_job_commands WHERE id='future')",
                    [],
                    |row| row.get(0),
                )
                .expect("unknown legacy behavior");
            assert!(retained);
        }
    }

    #[test]
    fn waiter_pressure_limit_skips_the_candidate_scan_below_the_cap() {
        let conn = rusqlite::Connection::open_in_memory().expect("receipt probe");
        conn.execute_batch(
            "CREATE TABLE background_jobs(id TEXT PRIMARY KEY, state TEXT);
             CREATE TABLE background_job_waiters(
                 request_scope TEXT, request_id TEXT, state TEXT, retain_identity INTEGER,
                 job_id TEXT, updated_at_ms INTEGER, PRIMARY KEY(request_scope, request_id)
             );
             WITH RECURSIVE ids(id) AS (VALUES(1) UNION ALL SELECT id+1 FROM ids WHERE id<15359)
             INSERT INTO background_job_waiters
             SELECT 'analysis',id,'succeeded',0,'terminal',id FROM ids;",
        )
        .expect("seed below receipt pressure");
        let (_, tail) = SCHEMA
            .split_once("-- Receipt pressure (MAX_WAITERS")
            .expect("receipt pressure section");
        let start = tail
            .find("DELETE FROM background_job_waiters")
            .expect("receipt pressure deletion");
        let (delete, _) = tail[start..].split_once(';').expect("deletion terminator");
        let mut statement = conn.prepare(delete).expect("receipt pressure prune");
        assert_eq!(statement.execute([]).expect("below cap"), 0);
        assert!(
            statement.get_status(StatementStatus::VmStep) < 100,
            "the candidate scan ran below the cap"
        );
        conn.execute(
            "INSERT INTO background_job_waiters VALUES ('user:1','protected','succeeded',0,'terminal',0)",
            [],
        )
        .expect("reach the cap");
        assert_eq!(statement.execute([]).expect("at cap"), 128);
        let oldest: i64 = conn
            .query_row(
                "SELECT min(updated_at_ms) FROM background_job_waiters WHERE request_scope='analysis'",
                [],
                |row| row.get(0),
            )
            .expect("remaining receipts");
        assert_eq!(oldest, 129);
    }

    #[test]
    fn transcode_artifact_keeps_the_producer_from_either_command_path() {
        let conn = rusqlite::Connection::open_in_memory().expect("transcode fixture");
        conn.execute_batch(
            "CREATE TABLE background_jobs(id TEXT PRIMARY KEY, kind TEXT, payload_version INTEGER, payload_json TEXT);
             INSERT INTO background_jobs VALUES ('job','transcode_prepare',1,'{\"fixture\":true}');
             CREATE TABLE background_transcode_artifacts(recipe_hash TEXT, manifest_digest TEXT, producer_payload TEXT);
             CREATE TABLE background_job_commands(operation TEXT, request_json TEXT, result_json TEXT);
             CREATE TABLE background_job_transcode_commands(operation TEXT, request_json TEXT, result_json TEXT);",
        )
        .expect("transcode fixture dependencies");
        let start = SCHEMA
            .find("CREATE TRIGGER background_transcode_producer_recorded")
            .expect("transcode producer trigger");
        let (trigger, _) = SCHEMA[start..]
            .split_once("-- next statement")
            .expect("trigger terminator");
        conn.execute_batch(trigger)
            .expect("transcode context trigger");

        for table in [
            "background_job_commands",
            "background_job_transcode_commands",
        ] {
            conn.execute(
                &format!(
                    "INSERT INTO {table} VALUES ('publish_transcode', \
                     '{{\"token\":{{\"job_id\":\"job\"}},\"output\":{{\"recipe_hash\":\"recipe\",\"manifest_digest\":\"digest\"}}}}', \
                     '{{\"outcome\":\"published\"}}')"
                ),
                [],
            )
            .expect("command envelope");
            conn.execute(
                "INSERT INTO background_transcode_artifacts VALUES ('recipe','digest',NULL)",
                [],
            )
            .expect("transcode publication");
            let payload: String = conn
                .query_row(
                    "SELECT producer_payload FROM background_transcode_artifacts",
                    [],
                    |row| row.get(0),
                )
                .expect("source job payload");
            assert_eq!(payload, r#"{"fixture":true}"#);
            conn.execute_batch(&format!(
                "DELETE FROM {table}; DELETE FROM background_transcode_artifacts;"
            ))
            .expect("reset fixture");
        }
    }
}

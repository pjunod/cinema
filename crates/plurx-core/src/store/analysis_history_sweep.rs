//! Terminal analysis-request history, swept a window at a time
//! (`analysis_history_sweep.sql` says what it replaces and why). Version 2
//! (`analysis_history_sweep_v2.sql`) carries the whole retention rule, so the
//! hourly prune command it replaces is gone. Version 3
//! (`analysis_history_sweep_v3.sql`) drops repeats of a failed forced rebuild
//! at its next run and stops protecting history for removed nodes.
//!
//! SQLite installs version 1 as v155, version 2 as v158 and version 3 as v169.
//! The command dispatch extension (v160) recreates the version 2 trigger, so
//! version 3 follows it: hiqlite reaches [`BEFORE_DISPATCH`] first and
//! [`VERSION`] once dispatch is installed. Hiqlite's
//! version ladder is frozen, so it arrives there as a guarded extension with
//! its own marker, recognized only in the exact shape of a version. Before it
//! is installed the shape is the trigger the v47 step published under the
//! same name, and nothing else.
use crate::error::StoreError;
use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("analysis_history_sweep.sql");
pub(crate) const MIGRATION_V2: &str = include_str!("analysis_history_sweep_v2.sql");
pub(crate) const MIGRATION_V3: &str = include_str!("analysis_history_sweep_v3.sql");
/// The generation command dispatch expects to find, and recreates.
pub(crate) const BEFORE_DISPATCH: i64 = 2;
/// The generation every install reaches.
pub(crate) const VERSION: i64 = 3;
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name IN ('analysis_history_sweep_schema','analysis_history_sweep','analysis_requests_bound_terminal_history','analysis_requests_bound_terminal_generations','analysis_requests_terminal_generation') AND sql IS NOT NULL ORDER BY name";
/// The marker's version when the one cursor row stands beside it, else 0:
/// without the cursor the sweep would silently examine nothing.
pub(crate) const MARKER_SQL: &str =
    "SELECT coalesce((SELECT version FROM analysis_history_sweep_schema WHERE singleton=1), 0) \
     * (SELECT count(*) FROM analysis_history_sweep WHERE id=1) AS count";
/// [`SHAPE_SQL`] and [`MARKER_SQL`] in one statement, so one snapshot. Every
/// upgrade commits its shape and its marker together, but a peer may commit one
/// between two separate reads, and an old shape beside a new marker reads as
/// corruption. Only for a catalogue that has the marker and cursor tables.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn snapshot_sql() -> String {
    format!(
        "SELECT shape.name AS name, shape.sql AS sql, marker.count AS marker \
         FROM ({SHAPE_SQL}) shape CROSS JOIN ({MARKER_SQL}) marker ORDER BY shape.name"
    )
}
/// Requests one firing examines (the SQL's `OFFSET 63`).
#[cfg(test)]
pub(crate) const WINDOW: usize = 64;
const TRIGGER: &str = "analysis_requests_bound_terminal_history";
/// The tables the migrations read; trigger text does not depend on the rest.
const DEPENDENCIES: &str = "CREATE TABLE files(id INTEGER PRIMARY KEY, size, mtime); \
     CREATE TABLE analysis_requests(request_id TEXT PRIMARY KEY, file_id, source_size, source_mtime, \
       component, pipeline_version, video_identity, requested_generation, target_node_id, force_rebuild, state, \
       result_cache_key, updated_at_ms); \
     CREATE TABLE cluster_fragment_index_jobs(cache_key, target_node_id);";

/// The trigger the v47 step published, which this extension replaces.
pub(crate) fn legacy_trigger() -> &'static str {
    static LEGACY: LazyLock<&'static str> = LazyLock::new(|| {
        let schema = super::fragment_index_cluster::SUBTITLE_SOURCE_SCHEMA;
        let start = schema
            .find(&format!("CREATE TRIGGER {TRIGGER}\n"))
            .expect("published terminal-history trigger");
        let end = start + schema[start..].find("\nEND;").expect("trigger end") + "\nEND;".len();
        &schema[start..end]
    });
    *LEGACY
}

/// The statements that bring a catalogue at `version` to `target`.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn migration_statements(version: Option<i64>, target: i64) -> Vec<String> {
    let installed = usize::try_from(version.unwrap_or(0)).expect("validated sweep version");
    let target = usize::try_from(target).expect("published sweep version");
    [SCHEMA, MIGRATION_V2, MIGRATION_V3][installed..target]
        .iter()
        .flat_map(|migration| migration.split("-- next statement"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn rows(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(SHAPE_SQL)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

fn shape_of(migrations: &[&str]) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open_in_memory().expect("history sweep fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("history sweep dependencies");
    conn.execute_batch(legacy_trigger())
        .expect("published terminal-history trigger");
    for migration in migrations {
        conn.execute_batch(migration).expect("history sweep schema");
    }
    rows(&conn).expect("history sweep shape")
}

static SHAPE: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| shape_of(&[SCHEMA, MIGRATION_V2, MIGRATION_V3]));
static V2_SHAPE: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| shape_of(&[SCHEMA, MIGRATION_V2]));
static V1_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape_of(&[SCHEMA]));
static LEGACY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape_of(&[]));

/// `None` when only the published v47 trigger stands, `Some(n)` when the
/// exact shape of version `n` does; anything else is refused rather than
/// repaired.
pub(crate) fn version(shape: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    let canonical = |rows: &[(String, String)]| {
        rows.iter()
            .map(|(name, sql)| {
                (
                    name.clone(),
                    sql.split_whitespace().collect::<Vec<_>>().join(" "),
                )
            })
            .collect::<Vec<_>>()
    };
    if canonical(shape) == canonical(&LEGACY_SHAPE) {
        Ok(None)
    } else if canonical(shape) == canonical(&SHAPE) {
        Ok(Some(VERSION))
    } else if canonical(shape) == canonical(&V2_SHAPE) {
        Ok(Some(2))
    } else if canonical(shape) == canonical(&V1_SHAPE) {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "terminal history sweep schema is partial or incompatible".into(),
        ))
    }
}

/// [`version`], refusing an installed shape whose marker (see [`MARKER_SQL`])
/// does not agree with it.
pub(crate) fn marked_version(
    shape: &[(String, String)],
    marker: i64,
) -> Result<Option<i64>, StoreError> {
    let installed = version(shape)?;
    if installed.is_some_and(|version| version != marker) {
        return Err(StoreError::Migration(
            "terminal history sweep marker or cursor missing".into(),
        ));
    }
    Ok(installed)
}

/// The installed sweep version on SQLite: `None` while only the published v47
/// trigger stands, else the exact version whose marker and cursor agree with
/// its shape. A shape without its marker and cursor is refused.
pub(crate) fn sqlite_version(conn: &rusqlite::Connection) -> Result<Option<i64>, StoreError> {
    let shape = rows(conn)?;
    if version(&shape)?.is_none() {
        return Ok(None);
    }
    marked_version(&shape, conn.query_row(MARKER_SQL, [], |row| row.get(0))?)
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    verify_sqlite_at(conn, VERSION)
}

/// Requires exactly `expected`: a migration step checks the version that
/// stood at its own ordinal.
pub(crate) fn verify_sqlite_at(
    conn: &rusqlite::Connection,
    expected: i64,
) -> Result<(), StoreError> {
    if version(&rows(conn)?)? != Some(expected) {
        return Err(StoreError::Migration(
            "terminal history sweep schema missing".into(),
        ));
    }
    let count: i64 = conn.query_row(MARKER_SQL, [], |row| row.get(0))?;
    if count != expected {
        return Err(StoreError::Migration(
            "terminal history sweep marker or cursor missing".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "analysis_history_sweep_tests.rs"]
mod tests;

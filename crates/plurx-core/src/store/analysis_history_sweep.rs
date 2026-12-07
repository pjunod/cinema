//! Terminal analysis-request history, swept a window at a time
//! (`analysis_history_sweep.sql` says what it replaces and why).
//!
//! SQLite installs it as v155. Hiqlite's version ladder is frozen, so it
//! arrives there as a guarded extension with its own marker, recognized only
//! in its exact shape. Before it is installed the shape is the trigger the
//! v47 step published under the same name, and nothing else.
use crate::error::StoreError;
use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("analysis_history_sweep.sql");
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name IN ('analysis_history_sweep_schema','analysis_history_sweep','analysis_requests_bound_terminal_history') AND sql IS NOT NULL ORDER BY name";
/// The marker and the one cursor row: without the cursor the sweep would
/// silently examine nothing.
pub(crate) const MARKER_SQL: &str =
    "SELECT (SELECT count(*) FROM analysis_history_sweep_schema WHERE singleton=1 AND version=1) \
     * (SELECT count(*) FROM analysis_history_sweep WHERE id=1) AS count";
/// Requests one firing examines (the SQL's `OFFSET 63`).
#[cfg(test)]
pub(crate) const WINDOW: usize = 64;
const TRIGGER: &str = "analysis_requests_bound_terminal_history";
/// The tables the trigger reads; trigger text does not depend on the rest.
const DEPENDENCIES: &str = "CREATE TABLE files(id INTEGER PRIMARY KEY, size, mtime); \
     CREATE TABLE analysis_requests(request_id TEXT PRIMARY KEY, file_id, source_size, source_mtime, \
       component, pipeline_version, requested_generation, target_node_id, force_rebuild, state, updated_at_ms);";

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

#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> Vec<String> {
    SCHEMA
        .split("-- next statement")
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

fn shape_of(install: &str) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open_in_memory().expect("history sweep fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("history sweep dependencies");
    conn.execute_batch(legacy_trigger())
        .expect("published terminal-history trigger");
    if !install.is_empty() {
        conn.execute_batch(install).expect("history sweep schema");
    }
    rows(&conn).expect("history sweep shape")
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape_of(SCHEMA));
static LEGACY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape_of(""));

/// `None` when only the published v47 trigger stands, `Some(1)` when the
/// extension's exact shape does; anything else is refused rather than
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
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "terminal history sweep schema is partial or incompatible".into(),
        ))
    }
}

pub(crate) fn sqlite_installed(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    if version(&rows(conn)?)?.is_none() {
        return Ok(false);
    }
    let count: i64 = conn.query_row(MARKER_SQL, [], |row| row.get(0))?;
    if count != 1 {
        return Err(StoreError::Migration(
            "terminal history sweep marker or cursor missing".into(),
        ));
    }
    Ok(true)
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !sqlite_installed(conn)? {
        return Err(StoreError::Migration(
            "terminal history sweep schema missing".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "analysis_history_sweep_tests.rs"]
mod tests;

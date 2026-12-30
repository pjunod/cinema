//! Indexes for lookups that replicated applies make on every node
//! (`apply_indexes.sql` names each one and the statements it serves).
//!
//! SQLite installs them as v154. Hiqlite's version ladder is frozen, so they
//! arrive there as a guarded extension with its own marker, recognized only
//! in its exact shape, like every other later schema.
use crate::error::StoreError;
use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("apply_indexes.sql");
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name IN ('apply_indexes_schema','analysis_requests_source_identity','cluster_fragment_index_heads_generation','cluster_fragment_index_jobs_file') AND sql IS NOT NULL ORDER BY name";
pub(crate) const MARKER_SQL: &str =
    "SELECT count(*) AS count FROM apply_indexes_schema WHERE singleton=1 AND version=1";
/// Only the indexed columns: an index's catalogue text does not depend on
/// the rest of its table.
const DEPENDENCIES: &str = "CREATE TABLE analysis_requests(file_id, source_size, source_mtime, component, pipeline_version, state); \
                            CREATE TABLE cluster_fragment_index_heads(generation_cache_key); \
                            CREATE TABLE cluster_fragment_index_jobs(file_id);";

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

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("apply index schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("apply index schema dependencies");
    conn.execute_batch(SCHEMA).expect("apply index schema");
    rows(&conn).expect("apply index schema shape")
});

/// `None` when nothing of the extension exists, `Some(1)` when its exact shape
/// does; anything in between is refused rather than repaired.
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
    if shape.is_empty() {
        Ok(None)
    } else if canonical(shape) == canonical(&SHAPE) {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "apply index schema is partial or incompatible".into(),
        ))
    }
}

pub(crate) fn sqlite_schema_present(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    Ok(version(&rows(conn)?)?.is_some())
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !sqlite_schema_present(conn)? {
        return Err(StoreError::Migration("apply index schema missing".into()));
    }
    let count: i64 = conn.query_row(MARKER_SQL, [], |row| row.get(0))?;
    if count != 1 {
        return Err(StoreError::Migration("apply index marker missing".into()));
    }
    Ok(())
}

/// Plan and work helpers other apply-path tests share.
#[cfg(test)]
#[path = "apply_indexes_tests.rs"]
pub(crate) mod tests;

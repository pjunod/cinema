//! Files a scan added or changed, replicated, so fragment-index discovery
//! puts them ahead of its backlog on whichever node holds a discovery slot,
//! across restarts.
//!
//! An additive extension in the `hdr10plus_generated` pattern: its own
//! marker, revision-tagged object names, no schema version bump on either
//! store. Rows are written only by triggers on `files` (see the `.sql`), read
//! oldest first, and settled by discovery, fenced on the row's `revision`.
use crate::error::StoreError;

pub(crate) const SCHEMA: &str = include_str!("fragment_index_fresh.sql");

/// Every object revision 1 owns, sorted.
pub(crate) const OBJECT_NAMES: [&str; 6] = [
    "fragment_index_fresh_r1",
    "fragment_index_fresh_r1_file_delete",
    "fragment_index_fresh_r1_file_insert",
    "fragment_index_fresh_r1_file_published",
    "fragment_index_fresh_r1_order",
    "fragment_index_fresh_schema",
];

/// The oldest fresh files, oldest publication first.
pub(crate) const OLDEST: &str = "SELECT file_id, revision FROM fragment_index_fresh_r1 \
     ORDER BY noted_at, file_id LIMIT $1";

/// Settle one file, only if no publication has happened since it was read.
pub(crate) const SETTLE: &str =
    "DELETE FROM fragment_index_fresh_r1 WHERE file_id = $1 AND revision = $2";

/// One fresh file as discovery read it: settle it with this `revision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshIndexFile {
    pub file_id: i64,
    pub revision: i64,
}

/// `'a','b',…` over [`OBJECT_NAMES`], for an exact `IN` list.
pub(crate) fn object_name_list() -> String {
    OBJECT_NAMES
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The extension's canonical objects, over a stand-in `files` table.
pub(crate) fn schema_objects() -> Result<Vec<(String, String)>, StoreError> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE files(id INTEGER PRIMARY KEY, scanned_at INTEGER NOT NULL);")?;
    conn.execute_batch(SCHEMA)?;
    let mut query = conn.prepare(&format!(
        "SELECT name,sql FROM sqlite_master WHERE name IN ({}) ORDER BY name",
        object_name_list()
    ))?;
    let rows = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The statements a replicated install runs, in order.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> impl Iterator<Item = &'static str> {
    SCHEMA
        .split("-- next statement\n")
        .filter(|sql| !sql.trim().is_empty())
}

/// SQLite: install after `migrate`, idempotently; a partial or mutated shape
/// is refused rather than repaired.
pub(crate) fn install_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let expected = schema_objects()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)
        .map_err(|e| StoreError::Migration(format!("installing fresh index files: {e}")))?;
    tx.commit()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    Err(StoreError::Migration(
        "fresh index files extension did not settle".into(),
    ))
}

fn sqlite_shape(
    conn: &rusqlite::Connection,
    expected: &[(String, String)],
) -> Result<bool, StoreError> {
    let mut query = conn.prepare(&format!(
        "SELECT name,COALESCE(sql,'') FROM sqlite_master WHERE name IN ({}) ORDER BY name",
        object_name_list()
    ))?;
    let installed = query
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if installed.is_empty() {
        return Ok(false);
    }
    if installed != expected {
        return Err(StoreError::Migration(
            "fresh index files extension has incompatible shape".into(),
        ));
    }
    let marker: i64 = conn.query_row(
        "SELECT count(*) FROM fragment_index_fresh_schema WHERE singleton=1 AND version>=1",
        [],
        |row| row.get(0),
    )?;
    if marker != 1 {
        return Err(StoreError::Migration(
            "fresh index files marker missing".into(),
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_names_are_exactly_what_the_schema_creates() {
        let objects = schema_objects().expect("schema");
        let names: Vec<&str> = objects.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, OBJECT_NAMES);
    }

    #[test]
    fn publication_notes_and_a_fenced_settle_keeps_a_newer_one() {
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        conn.execute_batch(
            "CREATE TABLE files(id INTEGER PRIMARY KEY, size INTEGER, scanned_at INTEGER NOT NULL);",
        )
        .expect("files");
        install_sqlite(&conn).expect("install");
        install_sqlite(&conn).expect("idempotent");
        let oldest = |conn: &rusqlite::Connection| -> Vec<(i64, i64)> {
            conn.prepare(OLDEST)
                .expect("prepare")
                .query_map([16], |row| Ok((row.get(0)?, row.get(1)?)))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows")
        };
        conn.execute_batch(
            "INSERT INTO files VALUES(2, 1, 200); INSERT INTO files VALUES(1, 1, 100);",
        )
        .expect("insert");
        assert_eq!(oldest(&conn), vec![(1, 1), (2, 1)]);
        // A write that is not a publication leaves the row alone.
        conn.execute("UPDATE files SET size = 9 WHERE id = 1", [])
            .expect("graft");
        assert_eq!(oldest(&conn), vec![(1, 1), (2, 1)]);
        // Published again in the same second: a settle read before it misses.
        conn.execute("UPDATE files SET scanned_at = 100 WHERE id = 1", [])
            .expect("republish");
        assert_eq!(conn.execute(SETTLE, [1, 1]).expect("stale settle"), 0);
        assert_eq!(conn.execute(SETTLE, [1, 2]).expect("settle"), 1);
        assert_eq!(oldest(&conn), vec![(2, 1)]);
        conn.execute("DELETE FROM files WHERE id = 2", [])
            .expect("delete");
        assert!(oldest(&conn).is_empty());
    }
}

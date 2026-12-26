//! What is left of an unfinished Dolby Vision conversion whose film's row was
//! deleted.
//!
//! A publication moves the film into a hidden working directory beside it for
//! a moment. If its node stops there, the conversion's row is all that says so,
//! and that row goes with the film's: when a library is removed, when a scan
//! prunes the film that it does not find, when somebody forgets a path. So the
//! deletion itself leaves this record, whoever asked for it, also a node of an
//! older build. A pass then puts the film back and settles the record.
//!
//! A committed conversion needs none: its film is in place, and its original
//! is kept in plain sight or has a recovery guard.
//!
//! In a cascade the outer row is already gone when the inner trigger fires, so
//! a file's trigger can no longer see the library then. Each level therefore
//! writes the record, the outermost first, and one that knows no library
//! changes nothing.
//!
//! One SQLite migration step and an idempotent, shape-verified install on
//! hiqlite create the same objects.

use std::path::PathBuf;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::background_jobs::{decode, encode, QueueSql};
use crate::error::StoreError;

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE dv_lost_conversions (
  file_id INTEGER NOT NULL,
  source_path TEXT NOT NULL,
  library_id INTEGER,
  library_paths TEXT,
  problem TEXT,
  PRIMARY KEY (file_id, source_path)
) STRICT;
-- next statement
CREATE TRIGGER dv_lost_conversions_library_delete
BEFORE DELETE ON libraries
BEGIN
 INSERT INTO dv_lost_conversions(file_id,source_path,library_id,library_paths)
 SELECT f.id,f.path,OLD.id,OLD.paths
 FROM dv_conversions d JOIN files f ON f.id=d.file_id JOIN items i ON i.id=f.item_id
 WHERE i.library_id=OLD.id AND d.state IN ('queued','running','verified','failed')
 ORDER BY f.id
 ON CONFLICT(file_id,source_path) DO UPDATE SET library_id=excluded.library_id,
  library_paths=excluded.library_paths,problem=NULL;
END;
-- next statement
CREATE TRIGGER dv_lost_conversions_item_delete
BEFORE DELETE ON items
BEGIN
 INSERT INTO dv_lost_conversions(file_id,source_path,library_id,library_paths)
 SELECT f.id,f.path,l.id,l.paths
 FROM files f JOIN dv_conversions d ON d.file_id=f.id LEFT JOIN libraries l ON l.id=OLD.library_id
 WHERE f.item_id=OLD.id AND d.state IN ('queued','running','verified','failed')
 ORDER BY f.id
 ON CONFLICT(file_id,source_path) DO UPDATE SET library_id=excluded.library_id,
  library_paths=excluded.library_paths,problem=NULL WHERE excluded.library_paths IS NOT NULL;
END;
-- next statement
CREATE TRIGGER dv_lost_conversions_file_delete
BEFORE DELETE ON files
BEGIN
 INSERT INTO dv_lost_conversions(file_id,source_path,library_id,library_paths)
 SELECT OLD.id,OLD.path,l.id,l.paths
 FROM dv_conversions d LEFT JOIN items i ON i.id=OLD.item_id LEFT JOIN libraries l ON l.id=i.library_id
 WHERE d.file_id=OLD.id AND d.state IN ('queued','running','verified','failed')
 ON CONFLICT(file_id,source_path) DO UPDATE SET library_id=excluded.library_id,
  library_paths=excluded.library_paths,problem=NULL WHERE excluded.library_paths IS NOT NULL;
END;
"#;

/// The SQLite schema version whose migration creates the table.
pub const SQLITE_INTRODUCED_SCHEMA: i64 = 180;

pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'dv_lost_conversions*' AND sql IS NOT NULL ORDER BY name";

/// The most records that one read answers.
pub const DV_LOST_CONVERSION_READ_MAX: i64 = 64;

/// The objects the triggers read and fire on.
const DEPENDENCIES: &str = "CREATE TABLE libraries(id INTEGER PRIMARY KEY,paths TEXT);
CREATE TABLE items(id INTEGER PRIMARY KEY,library_id INTEGER REFERENCES libraries(id) ON DELETE CASCADE);
CREATE TABLE files(id INTEGER PRIMARY KEY,item_id INTEGER REFERENCES items(id) ON DELETE CASCADE,path TEXT);
CREATE TABLE dv_conversions(file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,state TEXT);";

/// An unfinished conversion whose row went with its film's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DvLostConversion {
    /// Names the working directory. It says nothing else any more: the id may
    /// belong to another film by now.
    pub file_id: i64,
    pub source_path: String,
    pub library_id: Option<i64>,
    /// The folders of its library, for telling a folder that is gone from one
    /// that is not mounted.
    pub library_paths: Vec<PathBuf>,
    /// Why it could not be settled so far.
    pub problem: Option<String>,
    /// An unfinished conversion of a film at this path, or any one of this
    /// very row, goes on: what is on the disk belongs to that.
    pub is_live: bool,
    /// Its recovery guard is still recorded, and removes the working directory.
    pub has_guard: bool,
}

#[cfg(any(feature = "hiqlite-store", test))]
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

fn canonical(rows: &[(String, String)]) -> Vec<(String, String)> {
    rows.iter()
        .map(|(name, sql)| (name.clone(), super::object_set::canonical(sql)))
        .collect()
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("lost-conversion schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("lost-conversion schema dependencies");
    conn.execute_batch(SCHEMA).expect("lost-conversion schema");
    canonical(&rows(&conn).expect("lost-conversion schema shape"))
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
            "lost DV conversion schema partial or incompatible".into(),
        ))
    }
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !has_schema(&rows(conn)?)? {
        return Err(StoreError::Migration(
            "lost DV conversion schema missing".into(),
        ));
    }
    Ok(())
}

/// The records after `after`, in the order of file id and path. A committed
/// conversion of another row at the path is no reason to wait: it has ended.
pub(super) async fn page<T: QueueSql>(
    store: &T,
    after: (i64, &str),
    limit: i64,
    only_problems: bool,
) -> Result<Vec<DvLostConversion>, StoreError> {
    store
        .queue_sql(
            "SELECT json_object('file_id',l.file_id,'source_path',l.source_path,
 'library_id',l.library_id,'library_paths',json(COALESCE(l.library_paths,'[]')),
 'problem',l.problem,
 'is_live',json(CASE WHEN EXISTS(SELECT 1 FROM files f JOIN dv_conversions d ON d.file_id=f.id
   WHERE f.path=l.source_path AND (f.id=l.file_id OR d.state<>'committed')) THEN 'true' ELSE 'false' END),
 'has_guard',json(CASE WHEN EXISTS(SELECT 1 FROM dv_recovery_guards g
   WHERE g.file_id=l.file_id AND g.source_path=l.source_path) THEN 'true' ELSE 'false' END)) AS result_json
FROM dv_lost_conversions l
WHERE (l.file_id,l.source_path)>(json_extract($1,'$.file'),json_extract($1,'$.path'))
 AND (json_extract($1,'$.only_problems')=0 OR l.problem IS NOT NULL)
ORDER BY l.file_id,l.source_path LIMIT json_extract($1,'$.limit')"
                .into(),
            encode(&serde_json::json!({
                "file": after.0,
                "path": after.1,
                "limit": limit.clamp(0, DV_LOST_CONVERSION_READ_MAX),
                "only_problems": only_problems,
            }))?,
            false,
            true,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch("PRAGMA foreign_keys=ON").expect("keys");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        conn
    }

    #[test]
    fn the_schema_refuses_a_partial_shape() {
        let conn = fixture();
        assert!(!has_schema(&rows(&conn).expect("empty")).expect("absent"));
        for sql in statements() {
            conn.execute_batch(&sql).expect("statement");
        }
        verify_sqlite(&conn).expect("complete");
        conn.execute_batch("DROP TRIGGER dv_lost_conversions_item_delete")
            .expect("partial fixture");
        assert!(verify_sqlite(&conn).is_err());
    }
}

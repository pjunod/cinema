//! Each Dolby Vision title's Level 5 active-area outcome
//! (`docs/clients/DV-LEVEL5-CAPTION-HINT.md` §3.5): one replicated row per
//! file, stamped with the source size and mtime it was read from.
//!
//! The levels job writes the row in its token-fenced publication, in the
//! same transaction and under the same conditions as its probe-document
//! graft (`dv_levels_jobs::publish`), so the row lands exactly when the
//! levels record does. It is not a graft itself: the probe document is
//! parsed whole on every playback and detail read, and a timeline can be
//! [`MAX_STORED_BODY`](crate::scan::dv_active_area::MAX_STORED_BODY) of JSON.
//! It never feeds `DvTitleStats`.
//!
//! A row whose stamp no longer matches the file is a miss, and the next
//! levels publication for the new source replaces it. Removing a file
//! removes its row by trigger, as the other per-file Dolby Vision tables do
//! (`dv_title_jobs_file_delete`, `background_dv_refit_file_delete`).
//!
//! One SQLite migration step and an idempotent, shape-verified install on
//! hiqlite create the same objects.

use std::sync::LazyLock;

use super::background_jobs::{decode, encode, QueueSql};
use crate::error::StoreError;
use crate::scan::dv_active_area::StoredOutcome;

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE dv_active_area (
  file_id INTEGER PRIMARY KEY,
  source_size INTEGER NOT NULL,
  source_mtime INTEGER NOT NULL,
  parser INTEGER NOT NULL,
  outcome TEXT NOT NULL
    CHECK (outcome IN ('timeline','no_active_area','unreadable','too_variable','refused')),
  body TEXT
    CHECK ((outcome='timeline') = (body IS NOT NULL)
      AND (body IS NULL OR length(CAST(body AS BLOB)) <= 262144))
) STRICT;
-- next statement
CREATE TRIGGER dv_active_area_file_delete
BEFORE DELETE ON files
BEGIN
 DELETE FROM dv_active_area WHERE file_id=OLD.id;
END;
"#;

/// The SQLite schema version whose migration creates the table.
pub const SQLITE_INTRODUCED_SCHEMA: i64 = 165;

pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'dv_active_area*' AND sql IS NOT NULL ORDER BY name";

/// The objects the trigger fires on.
const DEPENDENCIES: &str = "CREATE TABLE files(id INTEGER PRIMARY KEY,size INTEGER,mtime INTEGER);";

const _: () = assert!(crate::scan::dv_active_area::MAX_STORED_BODY == 262_144);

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
        .map(|(name, sql)| {
            (
                name.clone(),
                sql.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect()
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("active-area schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("active-area schema dependencies");
    conn.execute_batch(SCHEMA).expect("active-area schema");
    canonical(&rows(&conn).expect("active-area schema shape"))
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
            "DV active-area schema partial or incompatible".into(),
        ))
    }
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !has_schema(&rows(conn)?)? {
        return Err(StoreError::Migration(
            "DV active-area schema missing".into(),
        ));
    }
    Ok(())
}

/// The publication statement: records `$1.active_area` for the job's file,
/// stamped with the file's current size and mtime, where `fenced` (a
/// predicate over the `files` row) holds. The levels publication passes the
/// same predicate as its graft and runs this first, so the row is written
/// exactly when the graft is.
pub(super) fn upsert_sql(fenced: &str) -> String {
    format!(
        "INSERT INTO dv_active_area(file_id,source_size,source_mtime,parser,outcome,body)
        SELECT id,size,mtime,json_extract($1,'$.parser'),json_extract($1,'$.active_area.outcome'),
          json_extract($1,'$.active_area.body')
        FROM files WHERE {fenced}
        ON CONFLICT(file_id) DO UPDATE SET source_size=excluded.source_size,
          source_mtime=excluded.source_mtime,parser=excluded.parser,
          outcome=excluded.outcome,body=excluded.body"
    )
}

/// The outcome recorded for `file_id`'s current source; `None` when there is
/// none or the row describes an earlier size or mtime. A stale replica read
/// is safe: it can only answer a miss or an outcome a moment old.
pub(super) async fn outcome<T: QueueSql>(
    store: &T,
    file_id: i64,
) -> Result<Option<StoredOutcome>, StoreError> {
    if file_id <= 0 {
        return Err(StoreError::Task("invalid DV active-area lookup".into()));
    }
    let rows = store
        .queue_sql(
            "SELECT json_object('outcome',a.outcome,'body',a.body) AS result_json
FROM dv_active_area a JOIN files f ON f.id=a.file_id
WHERE a.file_id=json_extract($1,'$.file') AND a.source_size=f.size AND a.source_mtime=f.mtime"
                .into(),
            encode(&serde_json::json!({"file": file_id}))?,
            false,
            false,
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let stored: StoredOutcome = decode(row)?;
    if !stored.well_formed() {
        return Err(StoreError::Database("malformed DV active-area row".into()));
    }
    Ok(Some(stored))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_refuses_a_partial_shape_and_a_row_dies_with_its_file() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        assert!(!has_schema(&rows(&conn).expect("empty")).expect("absent"));
        for sql in statements() {
            conn.execute_batch(&sql).expect("statement");
        }
        verify_sqlite(&conn).expect("complete");
        conn.execute_batch(
            "INSERT INTO files VALUES(10,1,1),(11,1,1),(13,1,1);
             INSERT INTO dv_active_area VALUES
              (10,1,1,3,'timeline','{}'),
              (11,1,1,3,'no_active_area',NULL),
              (13,1,1,3,'refused',NULL);
             DELETE FROM files WHERE id=10;",
        )
        .expect("delete a file");
        let left: Vec<i64> = conn
            .prepare("SELECT file_id FROM dv_active_area")
            .expect("query")
            .query_map([], |row| row.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("file ids");
        assert_eq!(left, vec![11, 13]);
        // A body only with a timeline, and never over the stored bound.
        for bad in [
            "(12,1,1,3,'timeline',NULL)",
            "(12,1,1,3,'unreadable','{}')",
            "(12,1,1,3,'refused','{}')",
            "(12,1,1,3,'other',NULL)",
        ] {
            assert!(
                conn.execute_batch(&format!("INSERT INTO dv_active_area VALUES {bad}"))
                    .is_err(),
                "{bad}"
            );
        }
        let oversized = format!(
            "INSERT INTO dv_active_area VALUES (12,1,1,3,'timeline','{}')",
            "x".repeat(262_145)
        );
        assert!(conn.execute_batch(&oversized).is_err());
        conn.execute_batch("DROP TRIGGER dv_active_area_file_delete")
            .expect("partial fixture");
        assert!(verify_sqlite(&conn).is_err());
    }
}

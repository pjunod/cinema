//! Authored HDR10+ per file: whether a Dolby Vision title's HDR10 base layer
//! carries ST 2094-40 dynamic metadata of its own.
//!
//! A Dolby Vision file is labelled by its Dolby Vision record, so
//! `files.hdr_format` cannot also say HDR10+. Without this fact a hybrid
//! (Profile 7, or 8 with compatibility 1 or 6, plus authored HDR10+) read as
//! a title with no HDR10+: its HDR10 copies reported none, its re-encodes
//! dropped it, and generated HDR10+ was written over its own.
//!
//! An additive extension in the [`super::hdr10plus_generated`] pattern: its
//! own marker, revision-tagged object names, no schema version bump on either
//! store. Rows are fenced to the file identity (`size`, `mtime`) they were
//! observed for, and file reads project only the row for the current
//! identity ([`hdr10plus_authored_projection`]), so nothing stale is read.
use crate::error::StoreError;

pub(crate) const SCHEMA: &str = include_str!("hdr10plus_authored.sql");

/// Every object revision 1 owns, sorted.
pub(crate) const OBJECT_NAMES: [&str; 2] = ["hdr10plus_authored_r1", "hdr10plus_authored_schema"];

/// The file read's `hdr10plus_authored` column: the observation for the
/// row's current identity, or NULL when none has been made.
macro_rules! hdr10plus_authored_projection {
    () => {
        "(SELECT authored.authored FROM hdr10plus_authored_r1 authored \
          WHERE authored.file_id=files.id AND authored.size=files.size \
          AND authored.mtime=files.mtime) AS hdr10plus_authored"
    };
}
pub(super) use hdr10plus_authored_projection;

/// Titles whose base layer could carry HDR10+ of its own and have no
/// observation for their current identity: Dolby Vision with an HDR10 base
/// (Profile 7, or 8 with compatibility 1 or 6), HEVC.
/// The same titles [`super::hdr10plus_generated::CANDIDATES`] considers, so
/// each is observed before it could be scanned for generation.
pub(crate) const CANDIDATES: &str =
    "SELECT f.id, f.path, f.size, f.mtime, COALESCE(f.probe_json, '') AS probe_json FROM files f \
     WHERE f.dv_profile IN (7, 8) AND f.dv_bl_compat_id IN (1, 6) \
       AND f.video_codec IN ('hevc', 'h265') AND f.id > $1 \
       AND NOT EXISTS (SELECT 1 FROM hdr10plus_authored_r1 a WHERE a.file_id = f.id \
           AND a.size = f.size AND a.mtime = f.mtime) \
     ORDER BY f.id LIMIT $2";

/// Record an observation, fenced to the exact file snapshot it was read for:
/// a file replaced or rescanned since writes nothing.
pub(crate) const UPSERT: &str =
    "INSERT INTO hdr10plus_authored_r1(file_id, size, mtime, authored, observed_at) \
     SELECT f.id, f.size, f.mtime, $1, $2 FROM files f \
     WHERE f.id = $3 AND f.path = $4 AND f.size = $5 AND f.mtime = $6 \
       AND COALESCE(f.probe_json, '') = $7 \
     ON CONFLICT(file_id) DO UPDATE SET size = excluded.size, mtime = excluded.mtime, \
       authored = excluded.authored, observed_at = excluded.observed_at";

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
    conn.execute_batch("CREATE TABLE files(id INTEGER PRIMARY KEY);")?;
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
        .map_err(|e| StoreError::Migration(format!("installing authored HDR10+: {e}")))?;
    tx.commit()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    Err(StoreError::Migration(
        "authored HDR10+ extension did not settle".into(),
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
            "authored HDR10+ extension has incompatible shape".into(),
        ));
    }
    let marker: i64 = conn.query_row(
        "SELECT count(*) FROM hdr10plus_authored_schema WHERE singleton=1 AND version>=1",
        [],
        |row| row.get(0),
    )?;
    if marker != 1 {
        return Err(StoreError::Migration(
            "authored HDR10+ marker missing".into(),
        ));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory SQLite fixture");
        conn.execute_batch(
            "CREATE TABLE files(id INTEGER PRIMARY KEY, path TEXT, size INTEGER, mtime INTEGER, \
             video_codec TEXT, dv_profile INTEGER, dv_bl_compat_id INTEGER, probe_json TEXT);",
        )
        .expect("in-memory SQLite fixture");
        install_sqlite(&conn).expect("in-memory SQLite fixture");
        conn
    }

    fn candidates(conn: &rusqlite::Connection) -> Vec<i64> {
        let sql = CANDIDATES.replace("$1", "?1").replace("$2", "?2");
        let mut query = conn.prepare(&sql).expect("in-memory SQLite fixture");
        query
            .query_map(rusqlite::params![0, 100], |row| row.get(0))
            .expect("in-memory SQLite fixture")
            .collect::<Result<_, _>>()
            .expect("in-memory SQLite fixture")
    }

    fn upsert(conn: &rusqlite::Connection, id: i64, size: i64, authored: bool) -> usize {
        let sql = (1..=7).rev().fold(UPSERT.to_owned(), |sql, n| {
            sql.replace(&format!("${n}"), &format!("?{n}"))
        });
        conn.execute(
            &sql,
            rusqlite::params![authored, 1, id, format!("/m/{id}.mkv"), size, 20, "{}"],
        )
        .expect("in-memory SQLite fixture")
    }

    #[test]
    fn install_is_idempotent_and_refuses_a_mutated_shape() {
        let conn = store();
        install_sqlite(&conn).expect("in-memory SQLite fixture");
        conn.execute_batch("DROP TABLE hdr10plus_authored_r1; CREATE TABLE hdr10plus_authored_r1(file_id INTEGER);")
            .expect("in-memory SQLite fixture");
        assert!(install_sqlite(&conn).is_err());
    }

    #[test]
    fn only_unobserved_hdr10_base_dolby_vision_titles_are_candidates() {
        let conn = store();
        for (id, codec, profile, compat, probe) in [
            (1, "hevc", Some(8), Some(1), Some("{}")),
            (2, "hevc", Some(7), Some(6), Some("{}")),
            (3, "hevc", Some(8), Some(4), Some("{}")), // HLG base
            (4, "hevc", Some(5), Some(0), Some("{}")), // no compatible base
            (5, "av1", Some(10), Some(1), Some("{}")),
            (6, "hevc", None, None, Some("{}")),
            (7, "hevc", Some(8), Some(1), None), // no stored document
        ] {
            conn.execute(
                "INSERT INTO files VALUES(?1, ?2, 10, 20, ?3, ?4, ?5, ?6)",
                rusqlite::params![id, format!("/m/{id}.mkv"), codec, profile, compat, probe],
            )
            .expect("in-memory SQLite fixture");
        }
        assert_eq!(candidates(&conn), vec![1, 2, 7]);
        assert_eq!(upsert(&conn, 1, 10, false), 1);
        assert_eq!(candidates(&conn), vec![2, 7]);
        // A replaced file is observed again.
        conn.execute("UPDATE files SET size = 11 WHERE id = 1", [])
            .expect("in-memory SQLite fixture");
        assert_eq!(candidates(&conn), vec![1, 2, 7]);
    }

    #[test]
    fn a_write_for_a_replaced_file_records_nothing() {
        let conn = store();
        conn.execute(
            "INSERT INTO files VALUES(1, '/m/1.mkv', 11, 20, 'hevc', 8, 1, '{}')",
            [],
        )
        .expect("in-memory SQLite fixture");
        assert_eq!(upsert(&conn, 1, 10, true), 0);
        assert_eq!(upsert(&conn, 1, 11, true), 1);
        let projected: Option<i64> = conn
            .query_row(
                concat!(
                    "SELECT ",
                    hdr10plus_authored_projection!(),
                    " FROM files WHERE id = 1"
                ),
                [],
                |row| row.get(0),
            )
            .expect("in-memory SQLite fixture");
        assert_eq!(projected, Some(1));
        conn.execute("UPDATE files SET mtime = 21 WHERE id = 1", [])
            .expect("in-memory SQLite fixture");
        let projected: Option<i64> = conn
            .query_row(
                concat!(
                    "SELECT ",
                    hdr10plus_authored_projection!(),
                    " FROM files WHERE id = 1"
                ),
                [],
                |row| row.get(0),
            )
            .expect("in-memory SQLite fixture");
        assert_eq!(projected, None, "a stale observation is not read");
    }
}

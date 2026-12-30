//! Title logos: the wordmark TMDB publishes for a movie or show, which its
//! title page shows in place of the plain text title.
//!
//! An additive extension in the [`super::hdr10plus_authored`] pattern: its own
//! marker, revision-tagged object names, no schema version bump on either
//! store. A separate table rather than an `items` column because a row also
//! has to say "asked, and there is none", and because every row is fenced to
//! the `tmdb_id` it was asked for: a rematch, including one done by an older
//! node during a rolling upgrade, retires the old logo without touching this
//! table.
use crate::domain::ItemKind;
use crate::error::StoreError;

/// How long "TMDB has no logo for this" stands. New releases gain one later.
pub const ABSENT_RETRY_SECS: i64 = 30 * 24 * 60 * 60;
/// How long a title whose logo could not be fetched waits.
pub const FAILED_RETRY_SECS: i64 = 24 * 60 * 60;

/// A title to ask TMDB about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleLogoCandidate {
    pub item_id: i64,
    pub kind: ItemKind,
    pub tmdb_id: i64,
}

/// What asking TMDB for one title's logo produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleLogoOutcome {
    /// The artwork file now holding it.
    Stored(String),
    /// TMDB answered and has none we can show.
    Absent,
    /// The request or the download failed. A logo already stored for the same
    /// TMDB id is kept.
    Failed,
}

/// The bound values of [`UPSERT`] that depend on the outcome: filename,
/// `retry_at`, and whether to keep the stored filename.
pub(crate) fn upsert_values(
    outcome: &TitleLogoOutcome,
    now: i64,
) -> (Option<&str>, Option<i64>, i64) {
    match outcome {
        TitleLogoOutcome::Stored(filename) => (Some(filename), None, 0),
        TitleLogoOutcome::Absent => (None, Some(now.saturating_add(ABSENT_RETRY_SECS)), 0),
        TitleLogoOutcome::Failed => (None, Some(now.saturating_add(FAILED_RETRY_SECS)), 1),
    }
}

pub(crate) const SCHEMA: &str = include_str!("title_logos.sql");

/// Every object revision 1 owns, sorted.
pub(crate) const OBJECT_NAMES: [&str; 2] = ["title_logos_r1", "title_logos_schema"];

/// The logo of one title, for its current TMDB id.
pub(crate) const CURRENT: &str = "SELECT logo.filename FROM title_logos_r1 logo \
     JOIN items i ON i.id = logo.item_id AND i.tmdb_id = logo.tmdb_id \
     WHERE logo.item_id = $1 AND logo.filename IS NOT NULL";

/// [`CURRENT`] for a JSON array of item ids, for a page that shows many.
pub(crate) const CURRENT_FOR_ITEMS: &str = "SELECT logo.item_id, logo.filename \
     FROM title_logos_r1 logo \
     JOIN items i ON i.id = logo.item_id AND i.tmdb_id = logo.tmdb_id \
     WHERE logo.item_id IN (SELECT value FROM json_each($1)) AND logo.filename IS NOT NULL";

/// Matched movies and shows never asked about under their current TMDB id,
/// newest first, then those whose retry is due. An item still waiting for its
/// first enrichment is left until then, since that may yet correct its id.
pub(crate) const CANDIDATES: &str = "SELECT i.id, i.kind, i.tmdb_id FROM items i \
     JOIN libraries lib ON lib.id = i.library_id AND lib.kind IN ('movies', 'shows') \
     LEFT JOIN title_logos_r1 logo ON logo.item_id = i.id AND logo.tmdb_id = i.tmdb_id \
     WHERE i.kind IN ('movie', 'show') AND i.tmdb_id IS NOT NULL \
       AND i.metadata_at IS NOT NULL \
       AND (logo.item_id IS NULL OR logo.retry_at <= $1) \
     ORDER BY logo.item_id IS NOT NULL, i.added_at DESC, i.id DESC LIMIT $2";

/// Record an outcome, only while the item still has the TMDB id it was asked
/// under. That comparison is the whole fence: two writers under the same id
/// got the same answer from TMDB, so neither can publish a stale one.
pub(crate) const UPSERT: &str =
    "INSERT INTO title_logos_r1(item_id, tmdb_id, filename, checked_at, retry_at) \
     SELECT i.id, i.tmdb_id, $1, $2, $3 FROM items i WHERE i.id = $4 AND i.tmdb_id = $5 \
     ON CONFLICT(item_id) DO UPDATE SET \
       filename = CASE WHEN $6 = 1 AND title_logos_r1.tmdb_id = excluded.tmdb_id \
         THEN title_logos_r1.filename ELSE excluded.filename END, \
       tmdb_id = excluded.tmdb_id, checked_at = excluded.checked_at, \
       retry_at = excluded.retry_at";

/// Drop a logo whose file no node holds any more, so the title is asked again.
pub(crate) const FORGET: &str = "DELETE FROM title_logos_r1 WHERE item_id = $1 AND filename = $2";

/// `'a','b',…` over [`OBJECT_NAMES`], for an exact `IN` list.
pub(crate) fn object_name_list() -> String {
    OBJECT_NAMES
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The extension's canonical objects, over a stand-in `items` table.
pub(crate) fn schema_objects() -> Result<Vec<(String, String)>, StoreError> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY);")?;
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
        .map_err(|e| StoreError::Migration(format!("installing title logo: {e}")))?;
    tx.commit()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    Err(StoreError::Migration(
        "title logo extension did not settle".into(),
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
            "title logo extension has incompatible shape".into(),
        ));
    }
    let marker: i64 = conn.query_row(
        "SELECT count(*) FROM title_logos_schema WHERE singleton=1 AND version>=1",
        [],
        |row| row.get(0),
    )?;
    if marker != 1 {
        return Err(StoreError::Migration("title logo marker missing".into()));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_is_idempotent_and_refuses_a_mutated_shape() {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory SQLite fixture");
        conn.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY);")
            .expect("in-memory SQLite fixture");
        install_sqlite(&conn).expect("install");
        install_sqlite(&conn).expect("again");
        assert_eq!(
            schema_objects()
                .expect("objects")
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            OBJECT_NAMES
        );
        conn.execute_batch(
            "DROP TABLE title_logos_r1; CREATE TABLE title_logos_r1(item_id INTEGER);",
        )
        .expect("in-memory SQLite fixture");
        assert!(install_sqlite(&conn).is_err());
    }
}

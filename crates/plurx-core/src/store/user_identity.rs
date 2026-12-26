//! User IDs are never reused.
//!
//! `users.id` is a plain SQLite rowid: deleting the newest account frees its
//! ID for the next one, which would then own every retained row that names it
//! (playback history, adaptive attempts, quota). The database therefore keeps
//! the highest deleted ID and refuses an insert at or below it, and
//! [`NEXT_ID`] allocates above it.
//!
//! An additive extension in the [`super::title_logos`] pattern: its own
//! marker, revision-tagged object names, no schema version bump on either
//! store. An older node in a rolling upgrade records its deletions through the
//! same trigger. If the newest account was just deleted, its own account
//! creation is refused rather than handed the old ID, until an upgraded node
//! has created one; after a rollback, that means after upgrading again.
use crate::error::StoreError;

pub(crate) const SCHEMA: &str = include_str!("user_identity.sql");

/// Every object revision 1 owns, sorted.
pub(crate) const OBJECT_NAMES: [&str; 4] = [
    "user_identity_no_reuse_r1",
    "user_identity_r1",
    "user_identity_retire_r1",
    "user_identity_schema",
];

/// The ID of a new account, as an SQL expression.
pub(crate) const NEXT_ID: &str = "max(COALESCE((SELECT max(id) FROM users),0),\
     COALESCE((SELECT retired_through FROM user_identity_r1 WHERE singleton=1),0))+1";

/// Raise the mark over accounts deleted before it existed: these tables name
/// accounts without a foreign key, so they still do after a deletion. The
/// Jellyfin map keeps every retired ID for good. Runs at install, after every
/// table it reads exists, and after an import.
pub(crate) const RETIRE_REMEMBERED: &str = "UPDATE user_identity_r1 SET retired_through=max(retired_through,\
     COALESCE((SELECT max(user_id) FROM media_session_requests WHERE user_id NOT IN (SELECT id FROM users)),0),\
     COALESCE((SELECT max(user_id) FROM media_sessions WHERE user_id NOT IN (SELECT id FROM users)),0),\
     COALESCE((SELECT max(user_id) FROM subtitle_translation_demands WHERE user_id NOT IN (SELECT id FROM users)),0),\
     COALESCE((SELECT max(user_id) FROM subtitle_translation_requests WHERE user_id NOT IN (SELECT id FROM users)),0),\
     COALESCE((SELECT max(native_id) FROM jellyfin_entity_ids WHERE entity_kind='user' AND native_id NOT IN (SELECT id FROM users)),0)) \
     WHERE singleton=1";

/// Carry the mark of an imported database.
#[cfg(feature = "hiqlite-store")]
pub(crate) const IMPORT: &str =
    "UPDATE user_identity_r1 SET retired_through=max(retired_through,$1) WHERE singleton=1";

/// `'a','b',…` over [`OBJECT_NAMES`], for an exact `IN` list.
pub(crate) fn object_name_list() -> String {
    OBJECT_NAMES
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The extension's canonical objects, over a stand-in `users` table.
pub(crate) fn schema_objects() -> Result<Vec<(String, String)>, StoreError> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE users(id INTEGER PRIMARY KEY);")?;
    conn.execute_batch(SCHEMA)?;
    installed_objects(&conn)
}

/// The statements a replicated install runs, in order.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> impl Iterator<Item = &'static str> {
    SCHEMA
        .split("-- next statement\n")
        .filter(|sql| !sql.trim().is_empty())
        .chain([RETIRE_REMEMBERED])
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
        .and_then(|()| tx.execute(RETIRE_REMEMBERED, []))
        .map_err(|e| StoreError::Migration(format!("installing user identity: {e}")))?;
    tx.commit()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    Err(StoreError::Migration(
        "user identity extension did not settle".into(),
    ))
}

/// The mark of a database about to be imported, `None` when it predates it.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn source_mark(conn: &rusqlite::Connection) -> Result<Option<i64>, StoreError> {
    let installed = installed_objects(conn)?;
    if installed.is_empty() {
        return Ok(None);
    }
    if installed != schema_objects()? {
        return Err(StoreError::Migration(
            "user identity extension has incompatible shape".into(),
        ));
    }
    Ok(Some(conn.query_row(
        "SELECT retired_through FROM user_identity_r1 WHERE singleton=1",
        [],
        |row| row.get(0),
    )?))
}

fn installed_objects(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(&format!(
        "SELECT name,COALESCE(sql,'') FROM sqlite_master WHERE name IN ({}) ORDER BY name",
        object_name_list()
    ))?;
    let rows = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn sqlite_shape(
    conn: &rusqlite::Connection,
    expected: &[(String, String)],
) -> Result<bool, StoreError> {
    let installed = installed_objects(conn)?;
    if installed.is_empty() {
        return Ok(false);
    }
    if installed != expected {
        return Err(StoreError::Migration(
            "user identity extension has incompatible shape".into(),
        ));
    }
    let settled: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_identity_schema WHERE singleton=1 AND version>=1) \
         AND EXISTS(SELECT 1 FROM user_identity_r1 WHERE singleton=1)",
        [],
        |row| row.get(0),
    )?;
    if !settled {
        return Err(StoreError::Migration("user identity marker missing".into()));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory SQLite fixture");
        conn.execute_batch(
            "CREATE TABLE users(id INTEGER PRIMARY KEY, username TEXT);
             CREATE TABLE media_session_requests(user_id INTEGER);
             CREATE TABLE media_sessions(user_id INTEGER);
             CREATE TABLE subtitle_translation_demands(user_id INTEGER);
             CREATE TABLE subtitle_translation_requests(user_id INTEGER);
             CREATE TABLE jellyfin_entity_ids(entity_kind TEXT, native_id INTEGER);",
        )
        .expect("in-memory SQLite fixture");
        conn
    }

    #[test]
    fn install_is_idempotent_and_refuses_a_mutated_shape() {
        let conn = database();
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
        conn.execute_batch("DROP TRIGGER user_identity_retire_r1")
            .expect("in-memory SQLite fixture");
        assert!(install_sqlite(&conn).is_err());
    }

    /// What a binary without this extension does to a database that has it:
    /// its deletion is recorded, and its plain insert is refused instead of
    /// being given the deleted account's ID.
    #[test]
    fn an_older_writer_records_deletions_and_cannot_reuse_an_id() {
        let conn = database();
        install_sqlite(&conn).expect("install");
        let plain = "INSERT INTO users(username) VALUES('person') RETURNING id";
        let insert = || conn.query_row(plain, [], |row| row.get::<_, i64>(0));
        assert_eq!(insert().expect("first"), 1);
        assert_eq!(insert().expect("second"), 2);
        conn.execute("DELETE FROM users WHERE id=1", [])
            .expect("delete an older account");
        assert_eq!(insert().expect("a gap below the newest is no reuse"), 3);
        conn.execute("DELETE FROM users WHERE id=3", [])
            .expect("delete the newest account");
        let refused = insert().expect_err("the freed ID is refused");
        assert!(refused.to_string().contains("deleted account"));
        let next: i64 = conn
            .query_row(&format!("SELECT {NEXT_ID}"), [], |row| row.get(0))
            .expect("next ID");
        assert_eq!(next, 4);
    }

    #[test]
    fn install_remembers_accounts_deleted_before_it() {
        let conn = database();
        conn.execute_batch(
            "INSERT INTO users(id) VALUES(4);
             INSERT INTO media_session_requests VALUES(4),(7),(NULL);
             INSERT INTO media_sessions VALUES(9),(4),(NULL);
             INSERT INTO jellyfin_entity_ids VALUES('user',4),('user',11),('item',500);",
        )
        .expect("in-memory SQLite fixture");
        install_sqlite(&conn).expect("install");
        let next: i64 = conn
            .query_row(&format!("SELECT {NEXT_ID}"), [], |row| row.get(0))
            .expect("next ID");
        assert_eq!(next, 12);
    }
}

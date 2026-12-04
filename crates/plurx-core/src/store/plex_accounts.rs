//! The Plex source connector's tables, shared by both store backends.
//!
//! SQLite adds them as ordinary numbered migrations. The replicated store has
//! no numbered step for them: its schema forks at 81/82 (Source activation,
//! `sharing_source_schema.rs`), so they are marker-less exact adjuncts
//! provisioned at every Store construction, like the Source dispatch guard.
//! Old members ignore an unknown table; writes that old members would not see
//! are gated on the `plex_source_v1` member capability (plan §11).

/// One linked Plex account per Cinema user. `token` holds an envelope sealed
/// to the user and the Plex account (`PlexSecret::Account`), never cleartext.
/// Kept on one line: the replicated store compares it byte for byte with
/// `sqlite_master.sql`.
pub(crate) const PLEX_ACCOUNTS_SCHEMA: &str = "CREATE TABLE plex_accounts (user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,account_uuid TEXT NOT NULL CHECK(length(account_uuid) BETWEEN 1 AND 128),username TEXT NOT NULL CHECK(length(username)<=256),token TEXT NOT NULL,linked_at_ms INTEGER NOT NULL,last_checked_at_ms INTEGER NOT NULL,last_error TEXT CHECK(last_error IS NULL OR length(last_error)<=512)) STRICT";

/// One row per Plex import, beside its ordinary `sharing_imports` row
/// (plan §3.4). The import row's presence here is what makes its kind `plex`.
/// `token_envelope` is the server token sealed with
/// `PlexSecret::ServerToken`. `linked_user_id` names the admin whose link
/// produced the import; it has no foreign key, so deleting that user leaves
/// an import whose token no longer opens, and the import fails closed.
pub(crate) const SHARING_PLEX_IMPORTS_SCHEMA: &str = "CREATE TABLE sharing_plex_imports (import_id TEXT PRIMARY KEY REFERENCES sharing_imports(id) ON DELETE CASCADE,client_identifier TEXT NOT NULL UNIQUE CHECK(length(client_identifier) BETWEEN 1 AND 128),library_identity TEXT NOT NULL CHECK(length(library_identity) BETWEEN 1 AND 128),owner_kind TEXT NOT NULL CHECK(owner_kind IN ('owned','shared')),connections_json TEXT NOT NULL CHECK(json_valid(connections_json) AND json_type(connections_json)='array' AND length(connections_json)<=16384),token_envelope TEXT NOT NULL CHECK(length(token_envelope) BETWEEN 1 AND 4096),linked_user_id INTEGER NOT NULL,updated_at_ms INTEGER NOT NULL) STRICT";

/// One row per Plex playback session (plan §3.3), written in the activation
/// transaction, before the Plex decision request, so a crash after Plex starts
/// a session still owes a stop. It holds no token. There is no foreign key to
/// `media_sessions`, because the principal rebuild drops and renames that table,
/// and none to the import, because the End is owed even after the import is
/// gone (it then settles by expiry).
pub(crate) const SHARING_PLEX_SESSIONS_SCHEMA: &str = "CREATE TABLE sharing_plex_sessions (incarnation_id TEXT PRIMARY KEY CHECK(length(incarnation_id)=36),import_id TEXT NOT NULL CHECK(length(import_id)=36),plex_session TEXT NOT NULL UNIQUE CHECK(length(plex_session)=36),playing_account TEXT NOT NULL CHECK(length(playing_account) BETWEEN 1 AND 128),playing_user_id INTEGER,connection TEXT NOT NULL CHECK(length(connection) BETWEEN 1 AND 512),rating_key TEXT NOT NULL CHECK(length(rating_key) BETWEEN 1 AND 32),part_key TEXT NOT NULL CHECK(length(part_key) BETWEEN 1 AND 512),delivery TEXT NOT NULL CHECK(delivery IN ('transcode','direct')),viewer_address TEXT CHECK(viewer_address IS NULL OR length(viewer_address) BETWEEN 1 AND 64),state TEXT NOT NULL CHECK(state IN ('starting','active','ending','ended')),end_settled TEXT CHECK(end_settled IS NULL OR end_settled IN ('stopped','absent','token_refused','expired')),created_at_ms INTEGER NOT NULL,updated_at_ms INTEGER NOT NULL,CHECK((state='ended')=(end_settled IS NOT NULL))) STRICT";

/// v156: the viewer's player on each Plex session row, `hash(user,
/// playback_id)` as 64 hex digits. A fresh Start from the same player
/// supersedes that player's live session (playback §4 "Supersession").
/// Nullable because rows written before it name no player.
pub(crate) const SHARING_PLEX_SESSIONS_PLAYER_KEY: &str = "ALTER TABLE sharing_plex_sessions ADD COLUMN player_key TEXT CHECK(player_key IS NULL OR length(player_key)=64)";

/// The session table as v154 + v156 leave it, byte for byte as SQLite
/// records it after the `ALTER` (the column lands before the table
/// constraint). The replicated store provisions this exact text.
#[cfg(any(feature = "hiqlite-store", test))]
pub(crate) const SHARING_PLEX_SESSIONS_TABLE: &str = "CREATE TABLE sharing_plex_sessions (incarnation_id TEXT PRIMARY KEY CHECK(length(incarnation_id)=36),import_id TEXT NOT NULL CHECK(length(import_id)=36),plex_session TEXT NOT NULL UNIQUE CHECK(length(plex_session)=36),playing_account TEXT NOT NULL CHECK(length(playing_account) BETWEEN 1 AND 128),playing_user_id INTEGER,connection TEXT NOT NULL CHECK(length(connection) BETWEEN 1 AND 512),rating_key TEXT NOT NULL CHECK(length(rating_key) BETWEEN 1 AND 32),part_key TEXT NOT NULL CHECK(length(part_key) BETWEEN 1 AND 512),delivery TEXT NOT NULL CHECK(delivery IN ('transcode','direct')),viewer_address TEXT CHECK(viewer_address IS NULL OR length(viewer_address) BETWEEN 1 AND 64),state TEXT NOT NULL CHECK(state IN ('starting','active','ending','ended')),end_settled TEXT CHECK(end_settled IS NULL OR end_settled IN ('stopped','absent','token_refused','expired')),created_at_ms INTEGER NOT NULL,updated_at_ms INTEGER NOT NULL, player_key TEXT CHECK(player_key IS NULL OR length(player_key)=64),CHECK((state='ended')=(end_settled IS NOT NULL))) STRICT";

/// One row per Plex server ever imported (plan §6.1, T0 F10): its durable
/// catalogue epoch and the section UUIDs seen so far. Independent of any
/// account or import, so re-importing a server keeps watch history, and a
/// rebuilt Plex database (a section key with a new UUID) gets a new epoch.
pub(crate) const PLEX_SERVER_EPOCHS_SCHEMA: &str = "CREATE TABLE plex_server_epochs (client_identifier TEXT PRIMARY KEY CHECK(length(client_identifier) BETWEEN 1 AND 128),epoch TEXT NOT NULL CHECK(length(epoch)=36),sections_json TEXT NOT NULL CHECK(json_valid(sections_json) AND json_type(sections_json)='object' AND length(sections_json)<=131072),updated_at_ms INTEGER NOT NULL) STRICT";

pub(crate) const PLEX_ACCOUNT_COLS: &str =
    "user_id, account_uuid, username, token, linked_at_ms, last_checked_at_ms, last_error";

/// Every Plex adjunct table, in creation order. Later tasks append here.
#[cfg(feature = "hiqlite-store")]
pub(crate) const PLEX_ADJUNCT_TABLES: &[&str] = &[
    PLEX_ACCOUNTS_SCHEMA,
    SHARING_PLEX_IMPORTS_SCHEMA,
    SHARING_PLEX_SESSIONS_TABLE,
    PLEX_SERVER_EPOCHS_SCHEMA,
];

/// Exact earlier shapes a store may hold, each with the one step that
/// brings it to the current definition: (current, earlier, step).
#[cfg(feature = "hiqlite-store")]
const PLEX_ADJUNCT_UPGRADES: &[(&str, &str, &str)] = &[(
    SHARING_PLEX_SESSIONS_TABLE,
    SHARING_PLEX_SESSIONS_SCHEMA,
    SHARING_PLEX_SESSIONS_PLAYER_KEY,
)];

#[cfg(feature = "hiqlite-store")]
fn table_name(statement: &str) -> &str {
    statement
        .split_whitespace()
        .nth(2)
        .and_then(|word| word.split('(').next())
        .unwrap_or_default()
}

#[cfg(feature = "hiqlite-store")]
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// True while every Plex adjunct table exists with exactly its definition and
/// no triggers. The heartbeat publishes `plex_source_v1` only under it.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn plex_adjunct_guard() -> String {
    PLEX_ADJUNCT_TABLES
        .iter()
        .map(|statement| {
            let name = quote(table_name(statement));
            format!(
                "EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name={name} AND sql={sql}) \
                 AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND tbl_name={name})",
                sql = quote(statement)
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// `1` when the table exists with exactly `statement` as its definition and
/// carries no triggers.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn exact_table_shape(statement: &str) -> String {
    let name = quote(table_name(statement));
    format!(
        "SELECT CASE WHEN EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name={name} AND sql={sql}) \
         AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND tbl_name={name}) \
         THEN 1 ELSE 0 END AS count",
        sql = quote(statement)
    )
}

#[cfg(feature = "hiqlite-store")]
struct CountRow(i64);
#[cfg(feature = "hiqlite-store")]
impl From<&mut hiqlite::Row<'_>> for CountRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self(row.get("count"))
    }
}

/// Create any missing Plex adjunct table and verify every one is exact.
///
/// Run only at Store construction. Competing initialisers may both create:
/// the loser's error is ignored when the committed shape is exact, and a
/// partial or foreign definition is refused, never repaired.
#[cfg(feature = "hiqlite-store")]
pub(crate) async fn provision_plex_adjunct(
    client: &super::CountedClient,
) -> Result<(), crate::error::StoreError> {
    use crate::error::StoreError;
    for statement in PLEX_ADJUNCT_TABLES {
        let name = table_name(statement);
        let present = client
            .query_consistent_map::<CountRow, _>(
                "provision_plex_adjunct",
                format!(
                    "SELECT count(*) AS count FROM sqlite_master WHERE name={}",
                    quote(name)
                ),
                hiqlite::params!(),
            )
            .await
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let creation = match present.as_slice() {
            [row] if row.0 == 0 => Some(
                client
                    .execute("provision_plex_adjunct", *statement, hiqlite::params!())
                    .await,
            ),
            [row] if row.0 == 1 => None,
            _ => {
                return Err(StoreError::Migration(format!(
                    "Plex table {name} name is ambiguous"
                )))
            }
        };
        let is_exact = |shape: &'static str| async move {
            client
                .query_consistent_map::<CountRow, _>(
                    "provision_plex_adjunct",
                    exact_table_shape(shape),
                    hiqlite::params!(),
                )
                .await
                .map(|rows| matches!(rows.as_slice(), [row] if row.0 == 1))
                .map_err(|error| StoreError::Database(error.to_string()))
        };
        let mut exact = is_exact(statement).await?;
        // A store that holds an exact earlier shape takes its one step
        // forward; anything else is refused, never repaired.
        if !exact && creation.is_none() {
            for (current, earlier, step) in PLEX_ADJUNCT_UPGRADES {
                if current == statement && is_exact(earlier).await? {
                    let stepped = client
                        .execute("provision_plex_adjunct", *step, hiqlite::params!())
                        .await;
                    exact = is_exact(statement).await?;
                    if !exact {
                        stepped.map_err(|error| StoreError::Database(error.to_string()))?;
                    }
                }
            }
        }
        if !exact {
            if let Some(creation) = creation {
                creation.map_err(|error| StoreError::Database(error.to_string()))?;
            }
            return Err(StoreError::Migration(format!(
                "Plex table {name} is not exact"
            )));
        }
    }
    Ok(())
}

/// An account link turns Plex serving on (`$1` is seconds).
pub(crate) const PLEX_SWITCH_ON: &str = "INSERT INTO settings(key,value,updated_at) VALUES('plex_source_enabled','true',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at";
/// The last unlink turns it off (`$1` is seconds).
pub(crate) const PLEX_SWITCH_OFF_IF_UNLINKED: &str = "INSERT INTO settings(key,value,updated_at) SELECT 'plex_source_enabled','false',$1 WHERE NOT EXISTS(SELECT 1 FROM plex_accounts) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at";

#[cfg(all(test, feature = "hiqlite-store"))]
mod tests {
    use super::*;

    fn exact(conn: &rusqlite::Connection, statement: &str) -> i64 {
        conn.query_row(&exact_table_shape(statement), [], |row| row.get(0))
            .expect("shape")
    }

    /// A replicated store provisioned by the v154 binary holds the earlier
    /// session table exactly; the upgrade step brings it to the current
    /// definition byte for byte, so provisioning then finds it exact.
    #[test]
    fn the_v154_session_table_upgrades_to_the_exact_current_shape() {
        let conn = rusqlite::Connection::open_in_memory().expect("sqlite");
        conn.execute_batch(SHARING_PLEX_SESSIONS_SCHEMA)
            .expect("v154 table");
        assert_eq!(exact(&conn, SHARING_PLEX_SESSIONS_TABLE), 0);
        let [(current, earlier, step)] = PLEX_ADJUNCT_UPGRADES else {
            panic!("one upgrade step");
        };
        assert_eq!(*current, SHARING_PLEX_SESSIONS_TABLE);
        assert_eq!(exact(&conn, earlier), 1);
        conn.execute_batch(step).expect("upgrade step");
        assert_eq!(exact(&conn, SHARING_PLEX_SESSIONS_TABLE), 1);
        assert_eq!(exact(&conn, earlier), 0);
    }
}

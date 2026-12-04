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

pub(crate) const PLEX_ACCOUNT_COLS: &str =
    "user_id, account_uuid, username, token, linked_at_ms, last_checked_at_ms, last_error";

/// Every Plex adjunct table, in creation order. Later tasks append here.
#[cfg(feature = "hiqlite-store")]
pub(crate) const PLEX_ADJUNCT_TABLES: &[&str] = &[PLEX_ACCOUNTS_SCHEMA];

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
        let exact = client
            .query_consistent_map::<CountRow, _>(
                "provision_plex_adjunct",
                exact_table_shape(statement),
                hiqlite::params!(),
            )
            .await
            .map_err(|error| StoreError::Database(error.to_string()))?;
        if !matches!(exact.as_slice(), [row] if row.0 == 1) {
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

//! Linked Plex accounts (Plex source connector, plan §4.2).

use async_trait::async_trait;
use rusqlite::{params, OptionalExtension, Row};

use super::SqliteStore;
use crate::domain::PlexAccountLink;
use crate::error::StoreError;
use crate::secrets::{SealedRowCensus, SealedSecret};
use crate::store::plex_accounts::{PLEX_ACCOUNT_COLS, PLEX_SWITCH_OFF_IF_UNLINKED, PLEX_SWITCH_ON};
use crate::store::{persistable_credential, PlexAccountStore};

fn link_from_row(row: &Row<'_>) -> rusqlite::Result<PlexAccountLink> {
    Ok(PlexAccountLink {
        user_id: row.get(0)?,
        account_uuid: row.get(1)?,
        username: row.get(2)?,
        token: SealedSecret::from_stored(row.get::<_, String>(3)?),
        linked_at_ms: row.get(4)?,
        last_checked_at_ms: row.get(5)?,
        last_error: row.get(6)?,
    })
}

/// Delete a link and, in the same transaction, turn Plex serving off if it
/// was the last one (Plex plan §11).
fn delete_and_settle_switch(
    conn: &rusqlite::Connection,
    delete: &str,
    params: impl rusqlite::Params,
) -> Result<usize, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let deleted = tx.execute(delete, params)?;
    let now_s = crate::store::sharing::wall_clock_ms()?.div_euclid(1000);
    tx.execute(PLEX_SWITCH_OFF_IF_UNLINKED, params![now_s])?;
    tx.commit()?;
    Ok(deleted)
}

impl SqliteStore {
    /// The sealed Plex tokens on disk and the keys they name, for startup key
    /// selection beside the Trakt and sharing censuses.
    pub async fn sealed_plex_row_census(&self) -> Result<SealedRowCensus, StoreError> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare("SELECT token FROM plex_accounts")?;
            let tokens = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut census = SealedRowCensus::default();
            for token in tokens {
                census.observe_envelopes("plex", &[&SealedSecret::from_stored(token)]);
            }
            Ok(census)
        })
        .await
    }
}

#[async_trait]
impl PlexAccountStore for SqliteStore {
    async fn get_plex_account(&self, user_id: i64) -> Result<Option<PlexAccountLink>, StoreError> {
        self.with_conn(move |conn| {
            Ok(conn
                .query_row(
                    &format!("SELECT {PLEX_ACCOUNT_COLS} FROM plex_accounts WHERE user_id = ?1"),
                    params![user_id],
                    link_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn list_plex_accounts(&self) -> Result<Vec<PlexAccountLink>, StoreError> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {PLEX_ACCOUNT_COLS} FROM plex_accounts ORDER BY user_id"
            ))?;
            let rows = stmt
                .query_map([], link_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
    }

    async fn put_plex_account(&self, link: &PlexAccountLink) -> Result<(), StoreError> {
        let token = persistable_credential(&link.token)?;
        let link = link.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO plex_accounts
                   (user_id, account_uuid, username, token, linked_at_ms,
                    last_checked_at_ms, last_error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(user_id) DO UPDATE SET
                     account_uuid = excluded.account_uuid,
                     username = excluded.username,
                     token = excluded.token,
                     linked_at_ms = excluded.linked_at_ms,
                     last_checked_at_ms = excluded.last_checked_at_ms,
                     last_error = excluded.last_error",
                params![
                    link.user_id,
                    link.account_uuid,
                    link.username,
                    token,
                    link.linked_at_ms,
                    link.last_checked_at_ms,
                    link.last_error,
                ],
            )?;
            tx.execute(PLEX_SWITCH_ON, params![link.linked_at_ms.div_euclid(1000)])?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    async fn delete_plex_account(&self, user_id: i64) -> Result<(), StoreError> {
        self.with_conn(move |conn| {
            delete_and_settle_switch(
                conn,
                "DELETE FROM plex_accounts WHERE user_id = ?1",
                params![user_id],
            )?;
            Ok(())
        })
        .await
    }

    async fn delete_plex_account_if_current(
        &self,
        user_id: i64,
        expected_token: &SealedSecret,
    ) -> Result<bool, StoreError> {
        let expected = expected_token.as_stored().to_owned();
        self.with_conn(move |conn| {
            Ok(delete_and_settle_switch(
                conn,
                "DELETE FROM plex_accounts WHERE user_id = ?1 AND token = ?2",
                params![user_id, expected],
            )? > 0)
        })
        .await
    }

    async fn set_plex_account_check(
        &self,
        user_id: i64,
        expected_token: &SealedSecret,
        checked_at_ms: i64,
        last_error: Option<&str>,
    ) -> Result<bool, StoreError> {
        let expected = expected_token.as_stored().to_owned();
        let last_error = last_error.map(str::to_owned);
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE plex_accounts SET last_checked_at_ms = ?3, last_error = ?4
                 WHERE user_id = ?1 AND token = ?2",
                params![user_id, expected, checked_at_ms, last_error],
            )? > 0)
        })
        .await
    }
}

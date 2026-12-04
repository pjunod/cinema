//! Linked Plex accounts for the replicated hiqlite backend (plan §4.2).

use async_trait::async_trait;
use hiqlite::macros::params;
use hiqlite::Row;

use super::hiqlite::{database_error, HiqliteAuthStore};
use super::plex_accounts::{PLEX_ACCOUNT_COLS, PLEX_SWITCH_OFF_IF_UNLINKED, PLEX_SWITCH_ON};
use super::{persistable_credential, PlexAccountStore};
use crate::domain::PlexAccountLink;
use crate::error::StoreError;
use crate::secrets::SealedSecret;

struct PlexAccountRow {
    user_id: i64,
    account_uuid: String,
    username: String,
    token: String,
    linked_at_ms: i64,
    last_checked_at_ms: i64,
    last_error: Option<String>,
}

impl From<&mut Row<'_>> for PlexAccountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            user_id: row.get("user_id"),
            account_uuid: row.get("account_uuid"),
            username: row.get("username"),
            token: row.get("token"),
            linked_at_ms: row.get("linked_at_ms"),
            last_checked_at_ms: row.get("last_checked_at_ms"),
            last_error: row.get("last_error"),
        }
    }
}

impl From<PlexAccountRow> for PlexAccountLink {
    fn from(row: PlexAccountRow) -> Self {
        Self {
            user_id: row.user_id,
            account_uuid: row.account_uuid,
            username: row.username,
            // Raft carries only the envelope; both backends adopt it verbatim
            // so the compare-and-set stays an equality test.
            token: SealedSecret::from_stored(row.token),
            linked_at_ms: row.linked_at_ms,
            last_checked_at_ms: row.last_checked_at_ms,
            last_error: row.last_error,
        }
    }
}

#[async_trait]
impl PlexAccountStore for HiqliteAuthStore {
    async fn get_plex_account(&self, user_id: i64) -> Result<Option<PlexAccountLink>, StoreError> {
        Ok(self
            .client()
            // authority: an unlinked Plex token must stop authorizing outbound Plex requests on every member at once.
            .query_consistent_map::<PlexAccountRow, _>(
                "get_plex_account",
                format!("SELECT {PLEX_ACCOUNT_COLS} FROM plex_accounts WHERE user_id = $1"),
                params!(user_id),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .next()
            .map(Into::into))
    }

    async fn list_plex_accounts(&self) -> Result<Vec<PlexAccountLink>, StoreError> {
        Ok(self
            .client()
            // authority: startup credential-key selection counts every committed sealed Plex token.
            .query_consistent_map::<PlexAccountRow, _>(
                "list_plex_accounts",
                format!("SELECT {PLEX_ACCOUNT_COLS} FROM plex_accounts ORDER BY user_id"),
                params!(),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    async fn put_plex_account(&self, link: &PlexAccountLink) -> Result<(), StoreError> {
        let results = self
            .client()
            .txn(
                "put_plex_account",
                [
                    (
            "INSERT INTO plex_accounts (user_id, account_uuid, username, token, linked_at_ms, \
                 last_checked_at_ms, last_error) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT(user_id) DO UPDATE SET account_uuid = excluded.account_uuid, \
                 username = excluded.username, token = excluded.token, \
                 linked_at_ms = excluded.linked_at_ms, \
                 last_checked_at_ms = excluded.last_checked_at_ms, \
                 last_error = excluded.last_error",
            params!(
                link.user_id,
                link.account_uuid.clone(),
                link.username.clone(),
                // Refused before it becomes a Raft log entry every voter keeps.
                persistable_credential(&link.token)?,
                link.linked_at_ms,
                link.last_checked_at_ms,
                link.last_error.clone()
            ),
                    ),
                    (
                        PLEX_SWITCH_ON,
                        params!(link.linked_at_ms.div_euclid(1000)),
                    ),
                ],
            )
            .await?;
        for result in results {
            result.map_err(database_error)?;
        }
        Ok(())
    }

    async fn delete_plex_account(&self, user_id: i64) -> Result<(), StoreError> {
        self.delete_and_settle_switch(
            "delete_plex_account",
            "DELETE FROM plex_accounts WHERE user_id = $1",
            params!(user_id),
        )
        .await?;
        Ok(())
    }

    async fn delete_plex_account_if_current(
        &self,
        user_id: i64,
        expected_token: &SealedSecret,
    ) -> Result<bool, StoreError> {
        Ok(self
            .delete_and_settle_switch(
                "delete_plex_account_if_current",
                "DELETE FROM plex_accounts WHERE user_id = $1 AND token = $2",
                params!(user_id, expected_token.as_stored().to_owned()),
            )
            .await?
            > 0)
    }

    async fn set_plex_account_check(
        &self,
        user_id: i64,
        expected_token: &SealedSecret,
        checked_at_ms: i64,
        last_error: Option<&str>,
    ) -> Result<bool, StoreError> {
        Ok(self
            .execute(
                "set_plex_account_check",
                "UPDATE plex_accounts SET last_checked_at_ms = $1, last_error = $2 \
                 WHERE user_id = $3 AND token = $4",
                params!(
                    checked_at_ms,
                    last_error.map(str::to_owned),
                    user_id,
                    expected_token.as_stored().to_owned()
                ),
            )
            .await?
            > 0)
    }
}

impl HiqliteAuthStore {
    /// Delete a link and, in the same transaction, turn Plex serving off if
    /// it was the last one (Plex plan §11).
    async fn delete_and_settle_switch(
        &self,
        method: &'static str,
        delete: &'static str,
        params: hiqlite::Params,
    ) -> Result<usize, StoreError> {
        let now_s = crate::store::sharing::wall_clock_ms()?.div_euclid(1000);
        let mut results = self
            .client()
            .txn(
                method,
                [
                    (delete, params),
                    (PLEX_SWITCH_OFF_IF_UNLINKED, params!(now_s)),
                ],
            )
            .await?
            .into_iter();
        let deleted = results
            .next()
            .ok_or_else(|| StoreError::Task("incomplete Plex unlink".into()))?
            .map_err(database_error)?;
        for result in results {
            result.map_err(database_error)?;
        }
        Ok(deleted)
    }
}

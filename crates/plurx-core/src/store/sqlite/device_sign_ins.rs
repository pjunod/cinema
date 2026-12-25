//! Standalone device sign-ins; see `store/device_sign_ins.rs`.
use async_trait::async_trait;
use rusqlite::{params, OptionalExtension};

use super::SqliteStore;
use crate::domain::User;
use crate::error::StoreError;
use crate::store::device_sign_ins as ds;
use crate::store::{
    bounded_device_label, ClaimedDeviceSignIn, DeviceSignInDecision, DeviceSignInDecisionOutcome,
    DeviceSignInProgress, DeviceSignInRedemption, DeviceSignInStore, NearbyDeviceSignIn,
    NewDeviceSignIn,
};

fn nearby_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NearbyDeviceSignIn> {
    Ok(NearbyDeviceSignIn {
        id: row.get(0)?,
        code_hash: row.get(1)?,
        device: row.get(2)?,
        address: row.get(3)?,
        expires_at: row.get(4)?,
    })
}

impl SqliteStore {
    /// Run one of the two claim statements, then read who holds the request.
    async fn claim_sign_in_with(
        &self,
        claim: &'static str,
        code_hash: &str,
        user_id: i64,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<ClaimedDeviceSignIn>, StoreError> {
        let code_hash = code_hash.to_owned();
        let token_hash = token_hash.to_owned();
        self.with_conn(move |conn| {
            conn.execute(claim, params![user_id, token_hash, now, code_hash])?;
            Ok(conn
                .query_row(
                    ds::CLAIMED_SQL,
                    params![code_hash, token_hash, user_id, now],
                    |row| {
                        Ok(ClaimedDeviceSignIn {
                            id: row.get(0)?,
                            device: row.get(1)?,
                            address: row.get(2)?,
                            address_proxied: row.get::<_, i64>(3)? != 0,
                            expires_at: row.get(4)?,
                        })
                    },
                )
                .optional()?)
        })
        .await
    }
}

#[async_trait]
impl DeviceSignInStore for SqliteStore {
    async fn create_device_sign_in(&self, request: NewDeviceSignIn) -> Result<bool, StoreError> {
        let (address, address_key) = (request.shown_address(), request.address_key());
        let address_cap = request.address_cap();
        let device = bounded_device_label(request.device);
        self.with_conn(move |conn| {
            // The request and its opt-in commit together.
            let tx = conn.unchecked_transaction()?;
            let created = tx.execute(
                ds::INSERT_SQL,
                params![
                    request.id,
                    request.secret_hash,
                    request.code_hash,
                    device,
                    address,
                    address_key,
                    i64::from(request.address_proxied),
                    request.created_at,
                    request.expires_at,
                    address_cap,
                    ds::DEVICE_SIGN_IN_MAX_LIVE
                ],
            )? > 0;
            if request.nearby {
                tx.execute(ds::NEARBY_INSERT_SQL, params![request.id])?;
            }
            tx.commit()?;
            Ok(created)
        })
        .await
    }

    async fn claim_device_sign_in(
        &self,
        code_hash: &str,
        user_id: i64,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<ClaimedDeviceSignIn>, StoreError> {
        self.claim_sign_in_with(ds::CLAIM_SQL, code_hash, user_id, token_hash, now)
            .await
    }

    async fn nearby_device_sign_ins(
        &self,
        now: i64,
    ) -> Result<Vec<NearbyDeviceSignIn>, StoreError> {
        self.with_read(move |conn| {
            let mut query = conn.prepare(ds::NEARBY_LIST_SQL)?;
            let rows = query.query_map(params![now], nearby_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    async fn nearby_device_sign_in(
        &self,
        id: &str,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<NearbyDeviceSignIn>, StoreError> {
        let id = id.to_owned();
        let token_hash = token_hash.to_owned();
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    ds::NEARBY_ONE_SQL,
                    params![now, id, token_hash],
                    nearby_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn claim_nearby_device_sign_in(
        &self,
        code_hash: &str,
        user_id: i64,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<ClaimedDeviceSignIn>, StoreError> {
        self.claim_sign_in_with(ds::NEARBY_CLAIM_SQL, code_hash, user_id, token_hash, now)
            .await
    }

    async fn close_nearby_device_sign_in(&self, id: &str, now: i64) -> Result<(), StoreError> {
        let id = id.to_owned();
        self.with_conn(move |conn| {
            conn.execute(ds::NEARBY_CLOSE_SQL, params![now, id])?;
            Ok(())
        })
        .await
    }

    async fn decide_device_sign_in(
        &self,
        id: &str,
        user_id: i64,
        token_hash: &str,
        decision: DeviceSignInDecision,
        now: i64,
    ) -> Result<DeviceSignInDecisionOutcome, StoreError> {
        let id = id.to_owned();
        let token_hash = token_hash.to_owned();
        self.with_conn(move |conn| {
            if conn.execute(decision.sql(), params![now, id, token_hash, user_id])? > 0 {
                return Ok(DeviceSignInDecisionOutcome::Recorded);
            }
            let held: i64 =
                conn.query_row(ds::HELD_SQL, params![id, token_hash, user_id], |row| {
                    row.get(0)
                })?;
            Ok(if held > 0 {
                DeviceSignInDecisionOutcome::Gone
            } else {
                DeviceSignInDecisionOutcome::Unknown
            })
        })
        .await
    }

    async fn device_sign_in_progress(
        &self,
        id: &str,
        secret_hash: &str,
        now: i64,
    ) -> Result<Option<DeviceSignInProgress>, StoreError> {
        let id = id.to_owned();
        let secret_hash = secret_hash.to_owned();
        self.with_read(move |conn| {
            Ok(conn
                .query_row(ds::PROGRESS_SQL, params![id, secret_hash], |row| {
                    Ok(ds::ProgressRow {
                        expires_at: row.get(0)?,
                        claimed: row.get(1)?,
                        approved: row.get(2)?,
                        denied: row.get(3)?,
                        redeemed: row.get(4)?,
                        claimant_live: row.get(5)?,
                    })
                })
                .optional()?
                .map(|row| ds::progress(&row, now)))
        })
        .await
    }

    async fn redeem_device_sign_in(
        &self,
        redemption: &DeviceSignInRedemption,
    ) -> Result<Option<User>, StoreError> {
        let r = redemption.clone();
        self.with_conn(move |conn| {
            // The token and the request it spends commit together.
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                ds::MINT_TOKEN_SQL,
                params![r.token_hash, r.now, r.id, r.secret_hash],
            )?;
            tx.execute(
                ds::REDEEM_SQL,
                params![r.now, r.id, r.secret_hash, r.token_hash],
            )?;
            tx.commit()?;
            Ok(conn
                .query_row(
                    ds::REDEEMED_USER_SQL,
                    params![r.token_hash],
                    super::user_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn prune_device_sign_ins(&self, expired_before: i64) -> Result<u64, StoreError> {
        self.with_conn(move |conn| Ok(conn.execute(ds::PRUNE_SQL, params![expired_before])? as u64))
            .await
    }
}

/// Test fixture: move a request's deadline so expiry can be exercised through
/// the router without waiting it out.
#[cfg(any(test, feature = "fixtures"))]
impl SqliteStore {
    pub async fn fixture_expire_device_sign_in(
        &self,
        id: &str,
        expires_at: i64,
    ) -> Result<u64, StoreError> {
        let id = id.to_owned();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                "UPDATE device_sign_ins SET expires_at = ?2 WHERE id = ?1",
                params![id, expires_at],
            )? as u64)
        })
        .await
    }
}

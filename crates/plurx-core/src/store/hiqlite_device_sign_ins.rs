//! Replicated device sign-ins: the same statements as the standalone store,
//! with redemption as one Raft transaction. See `device_sign_ins.rs`.
use async_trait::async_trait;
use hiqlite::macros::params;

use super::device_sign_ins as ds;
use super::hiqlite::{database_error, validate_sql, HiqliteAuthStore};
use super::{
    bounded_device_label, ClaimedDeviceSignIn, DeviceSignInDecision, DeviceSignInDecisionOutcome,
    DeviceSignInProgress, DeviceSignInRedemption, DeviceSignInStore, NearbyDeviceSignIn,
    NewDeviceSignIn,
};
use crate::domain::User;
use crate::error::StoreError;

struct LiveRow {
    address: i64,
    all: i64,
}

impl From<&mut hiqlite::Row<'_>> for LiveRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self {
            address: row.get("address_live"),
            all: row.get("all_live"),
        }
    }
}

struct ClaimedRow(ClaimedDeviceSignIn);

impl From<&mut hiqlite::Row<'_>> for ClaimedRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self(ClaimedDeviceSignIn {
            id: row.get("id"),
            device: row.get("device"),
            address: row.get("address"),
            address_proxied: row.get::<i64>("address_proxied") != 0,
            expires_at: row.get("expires_at"),
        })
    }
}

struct NearbyRow(NearbyDeviceSignIn);

impl From<&mut hiqlite::Row<'_>> for NearbyRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self(NearbyDeviceSignIn {
            id: row.get("id"),
            code_hash: row.get("code_hash"),
            device: row.get("device"),
            address: row.get("address"),
            expires_at: row.get("expires_at"),
        })
    }
}

struct HeldRow(i64);

impl From<&mut hiqlite::Row<'_>> for HeldRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self(row.get("count"))
    }
}

impl From<&mut hiqlite::Row<'_>> for ds::ProgressRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self {
            expires_at: row.get("expires_at"),
            claimed: row.get::<i64>("claimed") != 0,
            approved: row.get::<i64>("approved") != 0,
            denied: row.get::<i64>("denied") != 0,
            redeemed: row.get::<i64>("redeemed") != 0,
            claimant_live: row.get::<i64>("claimant_live") != 0,
        }
    }
}

struct RedeemedUserRow(User);

impl From<&mut hiqlite::Row<'_>> for RedeemedUserRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self(User {
            id: row.get("id"),
            username: row.get("username"),
            password_hash: row.get("password_hash"),
            is_admin: row.get::<i64>("is_admin") != 0,
            created_at: row.get("created_at"),
        })
    }
}

impl HiqliteAuthStore {
    /// Run one of the two claim statements, then read who holds the request.
    async fn claim_sign_in_with(
        &self,
        claim: &'static str,
        code_hash: &str,
        user_id: i64,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<ClaimedDeviceSignIn>, StoreError> {
        self.execute(
            "claim_device_sign_in",
            claim,
            params!(user_id, token_hash, now, code_hash),
        )
        .await?;
        validate_sql(ds::CLAIMED_SQL)?;
        Ok(self
            .client()
            // authority: the claim verdict must observe the binding just committed, or a rival claim that won.
            .query_consistent_map::<ClaimedRow, _>(
                "claim_device_sign_in",
                ds::CLAIMED_SQL,
                params!(code_hash, token_hash, user_id, now),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }
}

#[async_trait]
impl DeviceSignInStore for HiqliteAuthStore {
    async fn create_device_sign_in(&self, request: NewDeviceSignIn) -> Result<bool, StoreError> {
        // Starting needs no sign-in, so a caller already at a cap is turned
        // away on this replica's own copy instead of buying a Raft entry per
        // attempt. The insert below still decides the caps.
        let (address, address_key) = (request.shown_address(), request.address_key());
        let address_cap = request.address_cap();
        let address_proxied = i64::from(request.address_proxied);
        validate_sql(ds::LIVE_SQL)?;
        let live = self
            .client()
            .query_map::<LiveRow, _>(
                "create_device_sign_in",
                ds::LIVE_SQL,
                params!(address_key.clone(), address_proxied, request.created_at),
            )
            .await?;
        if live.first().is_some_and(|live| {
            live.address >= address_cap || live.all >= ds::DEVICE_SIGN_IN_MAX_LIVE
        }) {
            return Ok(false);
        }
        let device = bounded_device_label(request.device);
        let mut statements = vec![(
            ds::INSERT_SQL,
            params!(
                request.id.clone(),
                request.secret_hash,
                request.code_hash,
                device,
                address,
                address_key,
                address_proxied,
                request.created_at,
                request.expires_at,
                address_cap,
                ds::DEVICE_SIGN_IN_MAX_LIVE
            ),
        )];
        if request.nearby {
            statements.push((ds::NEARBY_INSERT_SQL, params!(request.id)));
        }
        // One Raft transaction: the request and its opt-in.
        let changed = self
            .client()
            .txn("create_device_sign_in", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(changed.first().is_some_and(|rows| *rows > 0))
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
        // This replica's own copy: every signed-in client asks every few
        // seconds, and a request that shows up one poll later is still in time.
        validate_sql(ds::NEARBY_LIST_SQL)?;
        Ok(self
            .client()
            .query_map::<NearbyRow, _>("nearby_device_sign_ins", ds::NEARBY_LIST_SQL, params!(now))
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn nearby_device_sign_in(
        &self,
        id: &str,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<NearbyDeviceSignIn>, StoreError> {
        validate_sql(ds::NEARBY_ONE_SQL)?;
        Ok(self
            .client()
            // authority: a request listed by another node must not read as gone here, nor a closed one as open.
            .query_consistent_map::<NearbyRow, _>(
                "nearby_device_sign_in",
                ds::NEARBY_ONE_SQL,
                params!(now, id, token_hash),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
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
        self.execute(
            "close_nearby_device_sign_in",
            ds::NEARBY_CLOSE_SQL,
            params!(now, id),
        )
        .await?;
        Ok(())
    }

    async fn decide_device_sign_in(
        &self,
        id: &str,
        user_id: i64,
        token_hash: &str,
        decision: DeviceSignInDecision,
        now: i64,
    ) -> Result<DeviceSignInDecisionOutcome, StoreError> {
        // An approval is what lets a token exist, so it is fenced like one.
        let changed = self
            .credential_mutation(
                "decide_device_sign_in",
                vec![(decision.sql(), params!(now, id, token_hash, user_id))],
            )
            .await?[0];
        if changed > 0 {
            return Ok(DeviceSignInDecisionOutcome::Recorded);
        }
        validate_sql(ds::HELD_SQL)?;
        let held = self
            .client()
            // authority: a request claimed on another node a moment ago must read as gone, not as unknown.
            .query_consistent_map::<HeldRow, _>(
                "decide_device_sign_in",
                ds::HELD_SQL,
                params!(id, token_hash, user_id),
            )
            .await?;
        Ok(if held.first().is_some_and(|row| row.0 > 0) {
            DeviceSignInDecisionOutcome::Gone
        } else {
            DeviceSignInDecisionOutcome::Unknown
        })
    }

    async fn device_sign_in_progress(
        &self,
        id: &str,
        secret_hash: &str,
        now: i64,
    ) -> Result<Option<DeviceSignInProgress>, StoreError> {
        validate_sql(ds::PROGRESS_SQL)?;
        Ok(self
            .client()
            // authority: the device polls the node it started on right after another node approved; a stale replica could answer 404 for a live request.
            .query_consistent_map::<ds::ProgressRow, _>(
                "device_sign_in_progress",
                ds::PROGRESS_SQL,
                params!(id, secret_hash),
            )
            .await?
            .first()
            .map(|row| ds::progress(row, now)))
    }

    async fn redeem_device_sign_in(
        &self,
        redemption: &DeviceSignInRedemption,
    ) -> Result<Option<User>, StoreError> {
        let r = redemption;
        // One Raft transaction: the token and the request it spends.
        self.credential_mutation(
            "redeem_device_sign_in",
            vec![
                (
                    ds::MINT_TOKEN_SQL,
                    params!(
                        r.token_hash.clone(),
                        r.now,
                        r.id.clone(),
                        r.secret_hash.clone()
                    ),
                ),
                (
                    ds::REDEEM_SQL,
                    params!(
                        r.now,
                        r.id.clone(),
                        r.secret_hash.clone(),
                        r.token_hash.clone()
                    ),
                ),
            ],
        )
        .await?;
        validate_sql(ds::REDEEMED_USER_SQL)?;
        Ok(self
            .client()
            // authority: the redemption verdict must observe the transaction just committed, never a replica that predates it.
            .query_consistent_map::<RedeemedUserRow, _>(
                "redeem_device_sign_in",
                ds::REDEEMED_USER_SQL,
                params!(r.token_hash.clone()),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
    }

    async fn prune_device_sign_ins(&self, expired_before: i64) -> Result<u64, StoreError> {
        Ok(self
            .execute(
                "prune_device_sign_ins",
                ds::PRUNE_SQL,
                params!(expired_before),
            )
            .await? as u64)
    }
}

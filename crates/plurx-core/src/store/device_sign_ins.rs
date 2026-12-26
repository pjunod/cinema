//! Device sign-in — a device that is not signed in shows a QR code and a
//! short code, and a person signed in elsewhere approves it
//! (`docs/features/DEVICE-SIGN-IN.md`). The request row authorizes nothing by
//! itself: the login token is an ordinary row in `tokens`, inserted by the
//! redemption in the same transaction that spends the request. An
//! independently recognized extension schema, installed like
//! [`super::playback_handoffs`].
use async_trait::async_trait;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::LazyLock;

use crate::domain::User;
use crate::error::StoreError;

pub(crate) const SCHEMA: &str = include_str!("device_sign_ins.sql");
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'device_sign_ins*' AND sql IS NOT NULL ORDER BY name";
pub(crate) const MARKER_SQL: &str =
    "SELECT count(*) AS count FROM device_sign_ins_schema WHERE singleton=1 AND version=1";
/// The nearby prompt's own table, added after the extension shipped, so it is
/// installed and verified by itself.
pub(crate) const NEARBY_SCHEMA: &str = include_str!("device_sign_in_nearby.sql");
pub(crate) const NEARBY_SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'device_sign_in_nearby*' AND sql IS NOT NULL ORDER BY name";
/// The table this extension references.
const DEPENDENCIES: &str = "CREATE TABLE users(id INTEGER PRIMARY KEY);";

/// How long a request lives; an approval must be redeemed inside it too.
pub const DEVICE_SIGN_IN_TTL_SECS: i64 = 300;
/// Live requests one address (one /64 on IPv6) may hold.
pub const DEVICE_SIGN_IN_MAX_PER_ADDRESS: i64 = 5;
/// The same for an address that is only a proxy's, which many people share.
pub const DEVICE_SIGN_IN_MAX_PER_PROXY: i64 = 64;
/// Live requests the server (the whole cluster) may hold.
pub const DEVICE_SIGN_IN_MAX_LIVE: i64 = 512;

// Shared statements: both backends bind `$n` by first appearance, so each
// statement numbers its parameters in the order they first occur.

/// Live requests of one address, and of everyone. Parameters: address key,
/// proxied, now.
#[cfg(feature = "hiqlite-store")]
pub(crate) const LIVE_SQL: &str = "SELECT \
     COALESCE(SUM(CASE WHEN address_key = $1 AND address_proxied = $2 THEN 1 ELSE 0 END), 0) AS address_live, \
     COUNT(*) AS all_live FROM device_sign_ins \
     WHERE expires_at > $3 AND denied_at IS NULL AND redeemed_at IS NULL";

/// Records a request only while both caps have room. The caps are inside the
/// statement so they hold across the cluster, not per node. Parameters: id,
/// secret hash, code hash, device, address, address key, proxied, now, expiry,
/// address cap, global cap.
pub(crate) const INSERT_SQL: &str = "INSERT INTO device_sign_ins \
     (id, secret_hash, code_hash, device, address, address_key, address_proxied, created_at, \
      expires_at) \
     SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9 \
     WHERE (SELECT COUNT(*) FROM device_sign_ins l WHERE l.address_key = $6 \
            AND l.address_proxied = $7 AND l.expires_at > $8 \
            AND l.denied_at IS NULL AND l.redeemed_at IS NULL) < $10 \
     AND (SELECT COUNT(*) FROM device_sign_ins g WHERE g.expires_at > $8 \
          AND g.denied_at IS NULL AND g.redeemed_at IS NULL) < $11";

/// Opts a request in to the nearby prompt, in the transaction that records it;
/// a request the caps refused has no row to select. Parameter: id.
pub(crate) const NEARBY_INSERT_SQL: &str = "INSERT INTO device_sign_in_nearby (sign_in_id) \
     SELECT r.id FROM device_sign_ins r WHERE r.id = $1";
/// Unclaimed requests still open to the nearby prompt, oldest first. `rowid`
/// orders requests of the same second. Parameter: now.
pub(crate) const NEARBY_LIST_SQL: &str = "SELECT r.id AS id, r.code_hash AS code_hash, \
     r.device AS device, r.address AS address, r.expires_at AS expires_at \
     FROM device_sign_in_nearby n JOIN device_sign_ins r ON r.id = n.sign_in_id \
     WHERE n.closed_at IS NULL AND r.expires_at > $1 AND r.claimed_at IS NULL \
     ORDER BY r.created_at, r.rowid";
/// One of them, or one this sign-in already holds and has not answered, so
/// that a pick whose answer was lost can be sent again. Parameters: now, id,
/// asking token hash.
pub(crate) const NEARBY_ONE_SQL: &str = "SELECT r.id AS id, r.code_hash AS code_hash, \
     r.device AS device, r.address AS address, r.expires_at AS expires_at \
     FROM device_sign_in_nearby n JOIN device_sign_ins r ON r.id = n.sign_in_id \
     WHERE n.closed_at IS NULL AND r.expires_at > $1 AND r.id = $2 \
     AND (r.claimed_token_hash IS NULL OR r.claimed_token_hash = $3) \
     AND r.approved_at IS NULL AND r.denied_at IS NULL AND r.redeemed_at IS NULL";
/// [`CLAIM_SQL`] for a picked number: only while the prompt is open. The check
/// is in the statement so that of several numbers sent at once, the first to
/// commit decides. Parameters as [`CLAIM_SQL`].
pub(crate) const NEARBY_CLAIM_SQL: &str = "UPDATE device_sign_ins \
     SET claimed_user_id = $1, claimed_token_hash = $2, claimed_at = COALESCE(claimed_at, $3) \
     WHERE code_hash = $4 AND expires_at > $3 \
     AND (claimed_token_hash IS NULL OR claimed_token_hash = $2) \
     AND approved_at IS NULL AND denied_at IS NULL AND redeemed_at IS NULL \
     AND EXISTS (SELECT 1 FROM device_sign_in_nearby n \
                 WHERE n.sign_in_id = device_sign_ins.id AND n.closed_at IS NULL) \
     AND EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = $2 AND t.user_id = $1)";
/// Ends the nearby prompt for a request. Parameters: now, id.
pub(crate) const NEARBY_CLOSE_SQL: &str = "UPDATE device_sign_in_nearby SET closed_at = $1 \
     WHERE sign_in_id = $2 AND closed_at IS NULL";

/// Binds a live, undecided request to one sign-in; the same sign-in may look
/// it up again. Parameters: user id, claiming token hash, now, code hash.
pub(crate) const CLAIM_SQL: &str = "UPDATE device_sign_ins \
     SET claimed_user_id = $1, claimed_token_hash = $2, claimed_at = COALESCE(claimed_at, $3) \
     WHERE code_hash = $4 AND expires_at > $3 \
     AND approved_at IS NULL AND denied_at IS NULL AND redeemed_at IS NULL \
     AND (claimed_token_hash IS NULL OR claimed_token_hash = $2) \
     AND EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = $2 AND t.user_id = $1)";
/// After the claim: the request, only if this sign-in holds it and it still
/// waits for a decision. Parameters: code hash, claiming token hash, user id,
/// now.
pub(crate) const CLAIMED_SQL: &str = "SELECT r.id AS id, r.device AS device, \
     r.address AS address, r.address_proxied AS address_proxied, r.expires_at AS expires_at \
     FROM device_sign_ins r \
     WHERE r.code_hash = $1 AND r.claimed_token_hash = $2 AND r.claimed_user_id = $3 \
     AND r.expires_at > $4 \
     AND r.approved_at IS NULL AND r.denied_at IS NULL AND r.redeemed_at IS NULL";

/// The claiming sign-in approves, once. Parameters: now, id, claiming token
/// hash, user id.
pub(crate) const APPROVE_SQL: &str = "UPDATE device_sign_ins SET approved_at = $1 \
     WHERE id = $2 AND claimed_token_hash = $3 AND claimed_user_id = $4 AND expires_at > $1 \
     AND approved_at IS NULL AND denied_at IS NULL AND redeemed_at IS NULL \
     AND EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = $3 AND t.user_id = $4)";
/// The claiming sign-in declines, once. Parameters as [`APPROVE_SQL`].
pub(crate) const DENY_SQL: &str = "UPDATE device_sign_ins SET denied_at = $1 \
     WHERE id = $2 AND claimed_token_hash = $3 AND claimed_user_id = $4 AND expires_at > $1 \
     AND approved_at IS NULL AND denied_at IS NULL AND redeemed_at IS NULL \
     AND EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = $3 AND t.user_id = $4)";
/// Whether this sign-in holds the request at all, which separates "gone" from
/// "not yours". Parameters: id, claiming token hash, user id.
pub(crate) const HELD_SQL: &str = "SELECT COUNT(*) AS count FROM device_sign_ins \
     WHERE id = $1 AND claimed_token_hash = $2 AND claimed_user_id = $3";

/// The new device's own view of its request. Parameters: id, secret hash.
pub(crate) const PROGRESS_SQL: &str = "SELECT r.expires_at AS expires_at, \
     r.claimed_at IS NOT NULL AS claimed, r.approved_at IS NOT NULL AS approved, \
     r.denied_at IS NOT NULL AS denied, r.redeemed_at IS NOT NULL AS redeemed, \
     EXISTS (SELECT 1 FROM tokens s WHERE s.token_hash = r.claimed_token_hash \
             AND s.user_id = r.claimed_user_id) AS claimant_live \
     FROM device_sign_ins r WHERE r.id = $1 AND r.secret_hash = $2";

/// Redemption, step 1: the login token, only for an approved, unexpired,
/// unspent request whose approving sign-in still exists. Parameters: new
/// token hash, now, id, secret hash.
pub(crate) const MINT_TOKEN_SQL: &str = "INSERT INTO tokens \
     (token_hash, user_id, device, created_at, last_seen_at) \
     SELECT $1, r.claimed_user_id, r.device, $2, $2 FROM device_sign_ins r \
     WHERE r.id = $3 AND r.secret_hash = $4 AND r.expires_at > $2 \
     AND r.approved_at IS NOT NULL AND r.denied_at IS NULL AND r.redeemed_at IS NULL \
     AND EXISTS (SELECT 1 FROM tokens s WHERE s.token_hash = r.claimed_token_hash \
                 AND s.user_id = r.claimed_user_id)";
/// Step 2, in the same transaction: the request is spent by exactly the batch
/// that minted. Minting first ties the two through the token's own random
/// digest; tying them through `redeemed_at` would let two polls in the same
/// second both mint. Parameters: now, id, secret hash, new token hash.
pub(crate) const REDEEM_SQL: &str = "UPDATE device_sign_ins SET redeemed_at = $1 \
     WHERE id = $2 AND secret_hash = $3 AND redeemed_at IS NULL \
     AND EXISTS (SELECT 1 FROM tokens m WHERE m.token_hash = $4)";
/// After the redemption: whose token this attempt minted, if it minted one.
/// Parameter: new token hash.
pub(crate) const REDEEMED_USER_SQL: &str = "SELECT u.id AS id, u.username AS username, \
     u.password_hash AS password_hash, u.is_admin AS is_admin, u.created_at AS created_at \
     FROM tokens t JOIN users u ON u.id = t.user_id WHERE t.token_hash = $1";

/// Parameter: the cutoff.
pub(crate) const PRUNE_SQL: &str = "DELETE FROM device_sign_ins WHERE expires_at < $1";

/// A request as started. Digests only.
#[derive(Clone, Debug)]
pub struct NewDeviceSignIn {
    pub id: String,
    pub secret_hash: String,
    pub code_hash: String,
    /// The label the new device gave; it becomes the token's device label.
    pub device: Option<String>,
    pub address: IpAddr,
    /// `address` is a proxy's, not the device's, so it says nothing about
    /// where the device is.
    pub address_proxied: bool,
    /// Signed-in devices near `address` may be offered this request.
    pub nearby: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

impl NewDeviceSignIn {
    /// The whole address, as the approver is shown it.
    pub(crate) fn shown_address(&self) -> String {
        self.address.to_canonical().to_string()
    }

    /// What the per-address cap counts by. One IPv6 host picks freely among
    /// the addresses of its /64, so the /64 is the caller.
    pub(crate) fn address_key(&self) -> String {
        match self.address.to_canonical() {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => {
                let [a, b, c, d, ..] = v6.segments();
                format!("{}/64", Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
            }
        }
    }

    pub(crate) fn address_cap(&self) -> i64 {
        if self.address_proxied {
            DEVICE_SIGN_IN_MAX_PER_PROXY
        } else {
            DEVICE_SIGN_IN_MAX_PER_ADDRESS
        }
    }
}

/// What the approver is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimedDeviceSignIn {
    pub id: String,
    pub device: Option<String>,
    pub address: String,
    pub address_proxied: bool,
    pub expires_at: i64,
}

/// An unclaimed request that is open to the nearby prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearbyDeviceSignIn {
    pub id: String,
    pub code_hash: String,
    pub device: Option<String>,
    pub address: String,
    pub expires_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceSignInDecision {
    Approve,
    Deny,
}

impl DeviceSignInDecision {
    pub(crate) fn sql(self) -> &'static str {
        match self {
            Self::Approve => APPROVE_SQL,
            Self::Deny => DENY_SQL,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceSignInDecisionOutcome {
    Recorded,
    /// This sign-in held the request, which has expired or was already decided.
    Gone,
    /// No such request, or another sign-in holds it.
    Unknown,
}

/// Where a request stands for the device that started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceSignInStatus {
    Pending,
    Scanned,
    /// Approved and not yet redeemed.
    Approved,
    Denied,
    /// Too late, already redeemed, or the approving sign-in ended.
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceSignInProgress {
    pub status: DeviceSignInStatus,
    pub expires_at: i64,
}

/// One redemption attempt. The plaintext token never reaches the store.
#[derive(Clone)]
pub struct DeviceSignInRedemption {
    pub id: String,
    pub secret_hash: String,
    pub token_hash: String,
    pub now: i64,
}

#[async_trait]
pub trait DeviceSignInStore: Send + Sync {
    /// Record a request. `false` when the address or the server is at its cap.
    async fn create_device_sign_in(&self, request: NewDeviceSignIn) -> Result<bool, StoreError>;
    /// Bind the live request with this code to one sign-in. `None` when no
    /// live, undecided request has it or another sign-in holds it.
    async fn claim_device_sign_in(
        &self,
        code_hash: &str,
        user_id: i64,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<ClaimedDeviceSignIn>, StoreError>;
    /// Every unclaimed, unexpired request still open to the nearby prompt,
    /// oldest first. Which caller may see which is the caller's question.
    async fn nearby_device_sign_ins(&self, now: i64)
        -> Result<Vec<NearbyDeviceSignIn>, StoreError>;
    /// One of them by id, or one that the sign-in asking already holds and
    /// has not answered.
    async fn nearby_device_sign_in(
        &self,
        id: &str,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<NearbyDeviceSignIn>, StoreError>;
    /// [`Self::claim_device_sign_in`] through the nearby prompt: `None` also
    /// when the prompt has closed.
    async fn claim_nearby_device_sign_in(
        &self,
        code_hash: &str,
        user_id: i64,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<ClaimedDeviceSignIn>, StoreError>;
    /// End the nearby prompt for a request; its code keeps working.
    async fn close_nearby_device_sign_in(&self, id: &str, now: i64) -> Result<(), StoreError>;
    /// Approve or decline, only as the sign-in that claimed it.
    async fn decide_device_sign_in(
        &self,
        id: &str,
        user_id: i64,
        token_hash: &str,
        decision: DeviceSignInDecision,
        now: i64,
    ) -> Result<DeviceSignInDecisionOutcome, StoreError>;
    /// Where the request stands; `None` for an unknown id or a wrong secret.
    async fn device_sign_in_progress(
        &self,
        id: &str,
        secret_hash: &str,
        now: i64,
    ) -> Result<Option<DeviceSignInProgress>, StoreError>;
    /// Spend an approved request and insert its login token atomically.
    /// `Some` only for the one attempt whose token now exists.
    async fn redeem_device_sign_in(
        &self,
        redemption: &DeviceSignInRedemption,
    ) -> Result<Option<User>, StoreError>;
    /// Delete requests that expired before `expired_before`.
    async fn prune_device_sign_ins(&self, expired_before: i64) -> Result<u64, StoreError>;
}

/// The flags [`PROGRESS_SQL`] reads.
pub(crate) struct ProgressRow {
    pub expires_at: i64,
    pub claimed: bool,
    pub approved: bool,
    pub denied: bool,
    pub redeemed: bool,
    pub claimant_live: bool,
}

pub(crate) fn progress(row: &ProgressRow, now: i64) -> DeviceSignInProgress {
    let status = if row.redeemed {
        DeviceSignInStatus::Expired
    } else if row.denied {
        DeviceSignInStatus::Denied
    } else if row.expires_at <= now || (row.claimed && !row.claimant_live) {
        DeviceSignInStatus::Expired
    } else if row.approved {
        DeviceSignInStatus::Approved
    } else if row.claimed {
        DeviceSignInStatus::Scanned
    } else {
        DeviceSignInStatus::Pending
    };
    DeviceSignInProgress {
        status,
        expires_at: row.expires_at,
    }
}

#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> Vec<String> {
    SCHEMA
        .split("-- next statement")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn rows(conn: &rusqlite::Connection, shape: &str) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(shape)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("device sign-in schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("device sign-in schema dependencies");
    conn.execute_batch(SCHEMA).expect("device sign-in schema");
    canonical(&rows(&conn, SHAPE_SQL).expect("device sign-in schema shape"))
});

static NEARBY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("nearby schema fixture");
    conn.execute_batch(NEARBY_SCHEMA).expect("nearby schema");
    canonical(&rows(&conn, NEARBY_SHAPE_SQL).expect("nearby schema shape"))
});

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

/// `None` when nothing of the extension exists, `Some(1)` when its exact shape
/// does; anything in between is refused rather than repaired.
pub(crate) fn version(shape: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    if shape.is_empty() {
        Ok(None)
    } else if canonical(shape) == *SHAPE {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "device sign-in schema is partial or incompatible".into(),
        ))
    }
}

/// Whether the nearby table is there; any other shape under its name is
/// refused rather than repaired.
pub(crate) fn nearby_installed(shape: &[(String, String)]) -> Result<bool, StoreError> {
    if shape.is_empty() {
        Ok(false)
    } else if canonical(shape) == *NEARBY_SHAPE {
        Ok(true)
    } else {
        Err(StoreError::Migration(
            "device sign-in nearby schema is incompatible".into(),
        ))
    }
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !nearby_installed(&rows(conn, NEARBY_SHAPE_SQL)?)? {
        return Err(StoreError::Migration(
            "device sign-in nearby schema missing".into(),
        ));
    }
    if version(&rows(conn, SHAPE_SQL)?)? != Some(1) {
        return Err(StoreError::Migration(
            "device sign-in schema missing".into(),
        ));
    }
    let count: i64 = conn.query_row(MARKER_SQL, [], |row| row.get(0))?;
    if count != 1 {
        return Err(StoreError::Migration(
            "device sign-in marker missing".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_installs_whole_replays_and_refuses_a_partial_shape() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        assert_eq!(
            version(&rows(&conn, SHAPE_SQL).expect("shape")).expect("absent"),
            None
        );
        conn.execute_batch(SCHEMA).expect("install");
        conn.execute_batch(SCHEMA).expect("replay is idempotent");
        assert!(verify_sqlite(&conn).is_err(), "no nearby table yet");
        conn.execute_batch(NEARBY_SCHEMA).expect("install nearby");
        conn.execute_batch(NEARBY_SCHEMA)
            .expect("nearby replay is idempotent");
        verify_sqlite(&conn).expect("complete");
        conn.execute_batch("DELETE FROM device_sign_ins_schema")
            .expect("drop marker");
        assert!(verify_sqlite(&conn).is_err());
        conn.execute_batch("DROP INDEX device_sign_ins_expiry")
            .expect("drop index");
        assert!(version(&rows(&conn, SHAPE_SQL).expect("shape")).is_err());
    }

    #[test]
    fn a_nearby_table_of_another_shape_is_refused() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        let shape = |conn| nearby_installed(&rows(conn, NEARBY_SHAPE_SQL).expect("shape"));
        assert!(!shape(&conn).expect("absent"));
        conn.execute_batch("CREATE TABLE device_sign_in_nearby (sign_in_id TEXT)")
            .expect("foreign table");
        assert!(shape(&conn).is_err());
    }

    #[test]
    fn progress_reports_the_terminal_state_before_the_clock() {
        let row = |claimed, approved, denied, redeemed, claimant_live| ProgressRow {
            expires_at: 100,
            claimed,
            approved,
            denied,
            redeemed,
            claimant_live,
        };
        let status = |row: &ProgressRow, now| progress(row, now).status;
        let pending = row(false, false, false, false, false);
        assert_eq!(status(&pending, 99), DeviceSignInStatus::Pending);
        assert_eq!(status(&pending, 100), DeviceSignInStatus::Expired);
        let scanned = row(true, false, false, false, true);
        assert_eq!(status(&scanned, 99), DeviceSignInStatus::Scanned);
        let approved = row(true, true, false, false, true);
        assert_eq!(status(&approved, 99), DeviceSignInStatus::Approved);
        assert_eq!(status(&approved, 100), DeviceSignInStatus::Expired);
        // The approving sign-in ended before the device came back.
        let orphaned = row(true, true, false, false, false);
        assert_eq!(status(&orphaned, 99), DeviceSignInStatus::Expired);
        let denied = row(true, false, true, false, true);
        assert_eq!(status(&denied, 100), DeviceSignInStatus::Denied);
        let redeemed = row(true, true, false, true, true);
        assert_eq!(status(&redeemed, 99), DeviceSignInStatus::Expired);
    }
}

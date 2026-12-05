//! Personal access tokens and API-key expiry, with the same SQL on SQLite and
//! Hiqlite (through the shared [`Backend`]).
//!
//! A personal access token is a login-token kind: it authenticates as the
//! account that minted it, with that account's current role, on every route a
//! sign-in opens. What sets it apart from a sign-in is that a person names it
//! and gives it an absolute end date (or none), so it is exempt from the idle
//! sign-out, and that it lives in its own table (`access_tokens.sql` says why).
//!
//! Rows are addressed by a fingerprint: the first eight hex characters of the
//! stored digest, the same identifier the devices list already uses. A
//! fingerprint that matches more than one row is refused, never guessed.
use super::sharing::{Backend, Value};
use super::{CacheAdminMutationClaim, DeleteTokenByPrefixOutcome};
use crate::domain::User;
use crate::error::StoreError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("access_tokens.sql");
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'access_tokens*' AND sql IS NOT NULL ORDER BY name";
pub(crate) const MARKER_SQL: &str =
    "SELECT count(*) AS count FROM access_tokens_schema WHERE singleton=1 AND version=1";
const DEPENDENCIES: &str = "CREATE TABLE users(id INTEGER PRIMARY KEY); \
                            CREATE TABLE api_keys(id INTEGER PRIMARY KEY);";

/// Most personal access tokens one account may hold at once. Generous for a
/// person with several development machines and scripts; small enough that
/// one account cannot grow the replicated table without bound.
pub const PERSONAL_ACCESS_TOKENS_PER_ACCOUNT_MAX: i64 = 50;
/// How long an ended token stays listed before a later mint clears it.
const ENDED_TOKEN_RETENTION_SECS: i64 = 30 * 86_400;
/// Longest name, in bytes; matches the table's CHECK.
pub const PERSONAL_ACCESS_TOKEN_NAME_MAX: usize = 100;
/// Bound on one listing across every account.
pub const PERSONAL_ACCESS_TOKEN_LIST_MAX: i64 = 1_000;

/// One personal access token as the settings page sees it. Never the digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalAccessToken {
    pub fingerprint: String,
    pub user_id: i64,
    pub username: String,
    pub is_admin: bool,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub expires_at: Option<i64>,
}

/// What a mint writes. `password_hash` is the hash the caller just verified
/// the re-entered password against; the row is written only while it is
/// still the account's hash.
pub struct NewPersonalAccessToken<'a> {
    pub token_hash: &'a str,
    pub user_id: i64,
    pub name: &'a str,
    pub expires_at: Option<i64>,
    pub password_hash: &'a str,
}

/// Outcome of an edit or replacement addressed by fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FingerprintOutcome {
    Done,
    NotFound,
    Ambiguous,
    /// The account's password changed since the caller authenticated.
    PasswordChanged,
    /// The token is past its end date; it cannot be re-dated back to life.
    Ended,
    /// The cluster cache-revocation claim the write was conditional on is
    /// gone; nothing changed and the caller should retry.
    ClaimLost,
}

#[async_trait]
pub trait AccessTokenStore: Send + Sync {
    /// Mint one token for `user_id`. `Ok(false)` when the password changed
    /// since it was verified, the account is gone, or it already holds
    /// [`PERSONAL_ACCESS_TOKENS_PER_ACCOUNT_MAX`] live tokens.
    async fn personal_access_token_create(
        &self,
        new: NewPersonalAccessToken<'_>,
    ) -> Result<bool, StoreError>;
    /// One account's tokens, or every account's when `user_id` is `None`,
    /// newest first. Tokens a password change ended are left out.
    async fn personal_access_tokens(
        &self,
        user_id: Option<i64>,
    ) -> Result<Vec<PersonalAccessToken>, StoreError>;
    /// Rename and/or re-date one of `user_id`'s tokens. `expires_at` of
    /// `Some(None)` means it never expires.
    async fn personal_access_token_update(
        &self,
        user_id: i64,
        fingerprint: &str,
        name: Option<&str>,
        expires_at: Option<Option<i64>>,
    ) -> Result<FingerprintOutcome, StoreError>;
    /// Give one of `user_id`'s tokens a new secret, keeping its name, dates
    /// and history; the old secret stops working in the same write.
    async fn personal_access_token_replace(
        &self,
        user_id: i64,
        fingerprint: &str,
        new_token_hash: &str,
        password_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<FingerprintOutcome, StoreError>;
    /// Revoke one of `user_id`'s tokens. A clustered caller passes the exact
    /// cache-revocation claim it holds, as device revocation does.
    async fn personal_access_token_delete(
        &self,
        user_id: i64,
        fingerprint: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<DeleteTokenByPrefixOutcome, StoreError>;
    /// The account a live token belongs to, with its current role, or `None`
    /// for an unknown, expired or password-ended token. Records use at most
    /// once a minute.
    async fn personal_access_token_authenticate(
        &self,
        token_hash: &str,
    ) -> Result<Option<User>, StoreError>;
    /// Every API key's end date, as `(key id, expires_at)`.
    async fn api_key_expiries(&self) -> Result<Vec<(i64, i64)>, StoreError>;
    /// One API key's end date, if it has one.
    async fn api_key_expiry(&self, key_id: i64) -> Result<Option<i64>, StoreError>;
    /// Edit an API key. Each `Some` field is written; `expires_at` of
    /// `Some(None)` clears the end date. `Ok(false)` when no such key.
    async fn api_key_update(&self, key_id: i64, update: ApiKeyUpdate) -> Result<bool, StoreError>;
    /// Every account's sign-ins (browser and app sign-ins, Jellyfin
    /// compatibility logins and live playback handoff tokens), most recently
    /// used first, at most [`SIGN_IN_LIST_MAX`].
    async fn sign_ins(&self) -> Result<Vec<SignIn>, StoreError>;
    /// How many people each app connection currently has a live grant for,
    /// as `(client id, people)`.
    async fn delegation_connected_people(&self) -> Result<Vec<(String, i64)>, StoreError>;
    /// Rename an active app connection. `Ok(false)` when there is none.
    async fn delegation_rename(&self, id: &str, name: &str) -> Result<bool, StoreError>;
    /// Give an active app connection a new client secret. People stay
    /// connected; the old secret stops working in the same write.
    async fn delegation_replace_secret(
        &self,
        id: &str,
        secret_hash: &str,
    ) -> Result<bool, StoreError>;
}

/// Bound on the cross-account sign-in list.
pub const SIGN_IN_LIST_MAX: i64 = 1_000;

/// One sign-in, for the administrator's list. `kind` is `sign_in`,
/// `jellyfin` or `playback_handoff`. `expires_at` is set only for a handoff
/// token, whose end is absolute; a sign-in's end follows the idle policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    pub fingerprint: String,
    pub user_id: i64,
    pub username: String,
    pub is_admin: bool,
    pub kind: String,
    pub device: Option<String>,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub expires_at: Option<i64>,
}

/// Fields an API-key edit may change.
#[derive(Clone, Debug, Default)]
pub struct ApiKeyUpdate {
    pub name: Option<String>,
    pub scopes: Option<Vec<String>>,
    pub disabled: Option<bool>,
    pub expires_at: Option<Option<i64>>,
    /// A replacement secret's digest; the old secret stops working with it.
    pub key_hash: Option<String>,
}

fn invalid() -> StoreError {
    StoreError::Migration("invalid access token operation".into())
}

fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, StoreError> {
    serde_json::from_str(s).map_err(|_| invalid())
}

fn now() -> Result<i64, StoreError> {
    Ok(super::sharing::wall_clock_ms()? / 1000)
}

/// SHA-256 of the account's password hash: what a token remembers of it.
pub(crate) fn password_digest(password_hash: &str) -> String {
    crate::auth::hash_token(password_hash)
}

fn valid_fingerprint(fingerprint: &str) -> bool {
    fingerprint.len() == 8
        && fingerprint
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= PERSONAL_ACCESS_TOKEN_NAME_MAX
}

/// `NULL` is not a bindable [`Value`]; zero stands for it. No real end date
/// is the epoch.
fn optional_time(value: Option<i64>) -> Value {
    Value::Integer(value.unwrap_or(0))
}

const TOKEN_JSON: &str = "json_object('fingerprint',substr(p.token_hash,1,8),'user_id',u.id,\
     'username',u.username,'is_admin',json(CASE WHEN u.is_admin THEN 'true' ELSE 'false' END),\
     'name',p.name,'created_at',p.created_at,'last_used_at',p.last_used_at,\
     'expires_at',p.expires_at,'password_hash',u.password_hash,'digest',p.password_digest)";

#[derive(Deserialize)]
struct TokenRow {
    #[serde(flatten)]
    token: PersonalAccessToken,
    password_hash: String,
    digest: String,
}

impl TokenRow {
    fn live_for_password(&self) -> bool {
        password_digest(&self.password_hash) == self.digest
    }
}

/// Count of a user's rows with this fingerprint, for telling "not found"
/// from "ambiguous" after a write that changed nothing.
async fn fingerprint_count<T: Backend + ?Sized>(
    store: &T,
    user_id: i64,
    fingerprint: &str,
) -> Result<i64, StoreError> {
    let rows = store
        .sharing_read(
            "SELECT json_quote(count(*)) AS payload FROM access_tokens_personal \
             WHERE user_id=$1 AND substr(token_hash,1,8)=$2",
            vec![user_id.into(), fingerprint.to_owned().into()],
        )
        .await?;
    rows.first()
        .map(|r| decode(r))
        .transpose()?
        .ok_or_else(invalid)
}

async fn unchanged_outcome<T: Backend + ?Sized>(
    store: &T,
    user_id: i64,
    fingerprint: &str,
) -> Result<FingerprintOutcome, StoreError> {
    Ok(
        match fingerprint_count(store, user_id, fingerprint).await? {
            0 => FingerprintOutcome::NotFound,
            1 => FingerprintOutcome::PasswordChanged,
            _ => FingerprintOutcome::Ambiguous,
        },
    )
}

/// The statement-level guard every addressed write shares: exactly one of
/// this account's rows carries the fingerprint.
const ONE_ROW: &str = "user_id=$1 AND substr(token_hash,1,8)=$2 \
     AND (SELECT count(*) FROM access_tokens_personal \
          WHERE user_id=$1 AND substr(token_hash,1,8)=$2)=1";

#[async_trait]
impl<T: Backend> AccessTokenStore for T {
    async fn personal_access_token_create(
        &self,
        new: NewPersonalAccessToken<'_>,
    ) -> Result<bool, StoreError> {
        if !valid_hash(new.token_hash) || !valid_name(new.name) {
            return Err(invalid());
        }
        let digest = password_digest(new.password_hash);
        let created_at = now()?;
        let counts = self
            .sharing_txn(vec![
                // Tokens an earlier password ended are dead; clear them so
                // they neither count toward the cap nor linger in backups.
                // So are tokens that ended over a month ago: the list keeps
                // a recently ended one so its owner sees why a script stopped.
                (
                    "DELETE FROM access_tokens_personal WHERE user_id=$1 \
                     AND (password_digest<>$2 OR expires_at<=$3)"
                        .into(),
                    vec![
                        new.user_id.into(),
                        digest.clone().into(),
                        (created_at - ENDED_TOKEN_RETENTION_SECS).into(),
                    ],
                ),
                (
                    format!(
                        "INSERT INTO access_tokens_personal \
                         (token_hash,user_id,name,password_digest,created_at,expires_at) \
                         SELECT $1,id,$2,$3,$4,NULLIF($5,0) FROM users \
                         WHERE id=$6 AND password_hash=$7 \
                           AND (SELECT count(*) FROM access_tokens_personal WHERE user_id=$6 \
                                AND (expires_at IS NULL OR expires_at>$4))<{}",
                        PERSONAL_ACCESS_TOKENS_PER_ACCOUNT_MAX
                    ),
                    vec![
                        new.token_hash.to_owned().into(),
                        new.name.trim().to_owned().into(),
                        digest.into(),
                        created_at.into(),
                        optional_time(new.expires_at),
                        new.user_id.into(),
                        new.password_hash.to_owned().into(),
                    ],
                ),
            ])
            .await?;
        Ok(counts.get(1) == Some(&1))
    }

    async fn personal_access_tokens(
        &self,
        user_id: Option<i64>,
    ) -> Result<Vec<PersonalAccessToken>, StoreError> {
        let (filter, values): (&str, Vec<Value>) = match user_id {
            Some(id) => ("WHERE p.user_id=$1", vec![id.into()]),
            None => ("", vec![]),
        };
        let rows = self
            .sharing_read(
                &format!(
                    "SELECT {TOKEN_JSON} AS payload FROM access_tokens_personal p \
                     JOIN users u ON u.id=p.user_id {filter} \
                     ORDER BY p.created_at DESC, p.token_hash LIMIT {PERSONAL_ACCESS_TOKEN_LIST_MAX}"
                ),
                values,
            )
            .await?;
        rows.iter()
            .map(|row| decode::<TokenRow>(row))
            .filter(|row| row.as_ref().map_or(true, TokenRow::live_for_password))
            .map(|row| row.map(|row| row.token))
            .collect()
    }

    async fn personal_access_token_update(
        &self,
        user_id: i64,
        fingerprint: &str,
        name: Option<&str>,
        expires_at: Option<Option<i64>>,
    ) -> Result<FingerprintOutcome, StoreError> {
        if !valid_fingerprint(fingerprint) || name.is_some_and(|n| !valid_name(n)) {
            return Err(invalid());
        }
        let mut statements = Vec::new();
        if let Some(name) = name {
            statements.push((
                format!("UPDATE access_tokens_personal SET name=$3 WHERE {ONE_ROW}"),
                vec![
                    user_id.into(),
                    fingerprint.to_owned().into(),
                    name.trim().to_owned().into(),
                ],
            ));
        }
        if let Some(expires_at) = expires_at {
            // An ended token stays ended: re-dating is for a live one.
            statements.push((
                format!(
                    "UPDATE access_tokens_personal SET expires_at=NULLIF($3,0) WHERE {ONE_ROW} \
                     AND (expires_at IS NULL OR expires_at>$4)"
                ),
                vec![
                    user_id.into(),
                    fingerprint.to_owned().into(),
                    optional_time(expires_at),
                    now()?.into(),
                ],
            ));
        }
        if statements.is_empty() {
            return Err(invalid());
        }
        let counts = self.sharing_txn(statements).await?;
        if counts.iter().all(|count| *count == 1) {
            return Ok(FingerprintOutcome::Done);
        }
        Ok(match fingerprint_count(self, user_id, fingerprint).await? {
            0 => FingerprintOutcome::NotFound,
            1 => FingerprintOutcome::Ended,
            _ => FingerprintOutcome::Ambiguous,
        })
    }

    async fn personal_access_token_replace(
        &self,
        user_id: i64,
        fingerprint: &str,
        new_token_hash: &str,
        password_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<FingerprintOutcome, StoreError> {
        if !valid_fingerprint(fingerprint) || !valid_hash(new_token_hash) {
            return Err(invalid());
        }
        if claim.is_some() && !self.sharing_is_replicated() {
            return Err(StoreError::Database(
                "cluster cache-admin mutation claim cannot be used by standalone SQLite".to_owned(),
            ));
        }
        let digest = password_digest(password_hash);
        let mut sql = format!(
            "UPDATE access_tokens_personal SET token_hash=$3, last_used_at=NULL, \
             password_digest=$4 \
             WHERE {ONE_ROW} AND password_digest=$4 \
               AND EXISTS (SELECT 1 FROM users WHERE id=$1 AND password_hash=$5)"
        );
        let mut values: Vec<Value> = vec![
            user_id.into(),
            fingerprint.to_owned().into(),
            new_token_hash.to_owned().into(),
            digest.into(),
            password_hash.to_owned().into(),
        ];
        if let Some(claim) = claim {
            // The old secret stops under the same fence a revocation uses.
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM cluster_cache_admin_revocation_leases WHERE claim_id=$6)",
            );
            values.push(claim.as_str().to_owned().into());
        }
        let counts = self.sharing_txn(vec![(sql, values)]).await?;
        if counts.first() == Some(&1) {
            return Ok(FingerprintOutcome::Done);
        }
        let outcome = unchanged_outcome(self, user_id, fingerprint).await?;
        if let (FingerprintOutcome::PasswordChanged, Some(claim)) = (outcome, claim) {
            let live = self
                .sharing_read(
                    "SELECT json_quote(count(*)) AS payload \
                     FROM cluster_cache_admin_revocation_leases WHERE claim_id=$1",
                    vec![claim.as_str().to_owned().into()],
                )
                .await?
                .first()
                .map(|row| decode::<i64>(row))
                .transpose()?
                .unwrap_or(0);
            if live == 0 {
                return Ok(FingerprintOutcome::ClaimLost);
            }
        }
        Ok(outcome)
    }

    async fn personal_access_token_delete(
        &self,
        user_id: i64,
        fingerprint: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<DeleteTokenByPrefixOutcome, StoreError> {
        if !valid_fingerprint(fingerprint) {
            return Err(invalid());
        }
        let statement = match claim {
            Some(claim) => {
                if !self.sharing_is_replicated() {
                    return Err(StoreError::Database(
                        "cluster cache-admin mutation claim cannot be used by standalone SQLite"
                            .to_owned(),
                    ));
                }
                (
                    format!(
                        "DELETE FROM access_tokens_personal WHERE {ONE_ROW} \
                         AND EXISTS (SELECT 1 FROM cluster_cache_admin_revocation_leases \
                                     WHERE claim_id=$3)"
                    ),
                    vec![
                        user_id.into(),
                        fingerprint.to_owned().into(),
                        claim.as_str().to_owned().into(),
                    ],
                )
            }
            None => (
                format!("DELETE FROM access_tokens_personal WHERE {ONE_ROW}"),
                vec![user_id.into(), fingerprint.to_owned().into()],
            ),
        };
        if self.sharing_txn(vec![statement]).await?.first() == Some(&1) {
            return Ok(DeleteTokenByPrefixOutcome::Deleted);
        }
        Ok(match fingerprint_count(self, user_id, fingerprint).await? {
            0 => DeleteTokenByPrefixOutcome::NotFound,
            1 => DeleteTokenByPrefixOutcome::ClaimLost,
            _ => DeleteTokenByPrefixOutcome::Ambiguous,
        })
    }

    async fn personal_access_token_authenticate(
        &self,
        token_hash: &str,
    ) -> Result<Option<User>, StoreError> {
        #[derive(Deserialize)]
        struct AuthRow {
            id: i64,
            username: String,
            password_hash: String,
            is_admin: bool,
            created_at: i64,
            digest: String,
            last_used_at: Option<i64>,
            expires_at: Option<i64>,
        }
        if !valid_hash(token_hash) {
            return Ok(None);
        }
        let rows = self
            .sharing_read(
                "SELECT json_object('id',u.id,'username',u.username,\
                 'password_hash',u.password_hash,\
                 'is_admin',json(CASE WHEN u.is_admin THEN 'true' ELSE 'false' END),\
                 'created_at',u.created_at,'digest',p.password_digest,\
                 'last_used_at',p.last_used_at,'expires_at',p.expires_at) AS payload \
                 FROM access_tokens_personal p JOIN users u ON u.id=p.user_id \
                 WHERE p.token_hash=$1",
                vec![token_hash.to_owned().into()],
            )
            .await?;
        let Some(row) = rows.first().map(|r| decode::<AuthRow>(r)).transpose()? else {
            return Ok(None);
        };
        let now = now()?;
        if row.expires_at.is_some_and(|at| now >= at)
            || password_digest(&row.password_hash) != row.digest
        {
            return Ok(None);
        }
        if crate::auth::activity_refresh_due(row.last_used_at, now) {
            // Best effort, like a sign-in's activity stamp: the predicate
            // keeps it to one write a minute across every node, and an UPDATE
            // cannot bring back a row revoked after the read.
            let refreshed = self
                .sharing_txn(vec![(
                    "UPDATE access_tokens_personal SET last_used_at=$2 \
                     WHERE token_hash=$1 AND (last_used_at IS NULL OR last_used_at<$3)"
                        .into(),
                    vec![
                        token_hash.to_owned().into(),
                        now.into(),
                        now.saturating_sub(crate::auth::ACTIVITY_REFRESH_SECS)
                            .into(),
                    ],
                )])
                .await;
            if refreshed.is_err() {
                tracing::debug!("personal access token activity refresh failed");
            }
        }
        Ok(Some(User {
            id: row.id,
            username: row.username,
            password_hash: row.password_hash,
            is_admin: row.is_admin,
            created_at: row.created_at,
        }))
    }

    async fn api_key_expiries(&self) -> Result<Vec<(i64, i64)>, StoreError> {
        self.sharing_read(
            "SELECT json_array(key_id,expires_at) AS payload FROM access_tokens_key_expiry \
             ORDER BY key_id",
            vec![],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn api_key_expiry(&self, key_id: i64) -> Result<Option<i64>, StoreError> {
        self.sharing_read(
            "SELECT json_quote(expires_at) AS payload FROM access_tokens_key_expiry WHERE key_id=$1",
            vec![key_id.into()],
        )
        .await?
        .first()
        .map(|row| decode(row))
        .transpose()
    }

    async fn api_key_update(&self, key_id: i64, update: ApiKeyUpdate) -> Result<bool, StoreError> {
        let mut statements = Vec::new();
        if let Some(name) = update.name {
            if name.trim().is_empty() || name.len() > 200 {
                return Err(invalid());
            }
            statements.push((
                "UPDATE api_keys SET name=$2 WHERE id=$1".to_owned(),
                vec![key_id.into(), name.trim().to_owned().into()],
            ));
        }
        if let Some(scopes) = update.scopes {
            let scopes = serde_json::to_string(&scopes).map_err(|_| invalid())?;
            statements.push((
                "UPDATE api_keys SET scopes=$2 WHERE id=$1".to_owned(),
                vec![key_id.into(), scopes.into()],
            ));
        }
        if let Some(disabled) = update.disabled {
            statements.push((
                "UPDATE api_keys SET disabled=$2 WHERE id=$1".to_owned(),
                vec![key_id.into(), i64::from(disabled).into()],
            ));
        }
        if let Some(hash) = update.key_hash {
            if !valid_hash(&hash) {
                return Err(invalid());
            }
            statements.push((
                "UPDATE api_keys SET key_hash=$2, last_used_at=NULL WHERE id=$1".to_owned(),
                vec![key_id.into(), hash.into()],
            ));
        }
        let expiry = update.expires_at;
        match expiry {
            Some(Some(at)) => statements.push((
                "INSERT INTO access_tokens_key_expiry (key_id,expires_at) \
                 SELECT id,$2 FROM api_keys WHERE id=$1 \
                 ON CONFLICT(key_id) DO UPDATE SET expires_at=excluded.expires_at"
                    .to_owned(),
                vec![key_id.into(), at.into()],
            )),
            Some(None) => statements.push((
                // Clearing an end date that was never set is still a hit.
                "DELETE FROM access_tokens_key_expiry WHERE key_id=$1 \
                 AND EXISTS (SELECT 1 FROM api_keys WHERE id=$1)"
                    .to_owned(),
                vec![key_id.into()],
            )),
            None => {}
        }
        if statements.is_empty() {
            return Err(invalid());
        }
        let key_rows = self
            .sharing_read(
                "SELECT json_quote(count(*)) AS payload FROM api_keys WHERE id=$1",
                vec![key_id.into()],
            )
            .await?;
        let exists: i64 = key_rows
            .first()
            .map(|r| decode(r))
            .transpose()?
            .unwrap_or(0);
        if exists != 1 {
            return Ok(false);
        }
        self.sharing_txn(statements).await?;
        Ok(true)
    }

    async fn sign_ins(&self) -> Result<Vec<SignIn>, StoreError> {
        let user = "'user_id',u.id,'username',u.username,\
             'is_admin',json(CASE WHEN u.is_admin THEN 'true' ELSE 'false' END)";
        self.sharing_read(
            &format!(
                "SELECT payload FROM (\
                 SELECT json_object('fingerprint',substr(t.token_hash,1,8),{user},\
                   'kind',CASE WHEN EXISTS(SELECT 1 FROM jellyfin_login_tokens l \
                                           WHERE l.token_hash=t.token_hash) \
                               THEN 'jellyfin' ELSE 'sign_in' END,\
                   'device',substr(t.device,1,256),'created_at',t.created_at,\
                   'last_seen_at',t.last_seen_at,'expires_at',NULL) AS payload,\
                   t.last_seen_at AS seen \
                 FROM tokens t JOIN users u ON u.id=t.user_id \
                 UNION ALL \
                 SELECT json_object('fingerprint',substr(h.token_hash,1,8),{user},\
                   'kind','playback_handoff','device',substr(h.device,1,256),\
                   'created_at',h.created_at,'last_seen_at',h.created_at,\
                   'expires_at',h.expires_at) AS payload, h.created_at AS seen \
                 FROM playback_handoffs_tokens h JOIN users u ON u.id=h.user_id \
                 WHERE h.expires_at>$1 AND EXISTS(SELECT 1 FROM tokens s \
                   WHERE s.token_hash=h.source_token_hash AND s.user_id=h.user_id)) \
                 ORDER BY seen DESC LIMIT {SIGN_IN_LIST_MAX}"
            ),
            vec![now()?.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn delegation_connected_people(&self) -> Result<Vec<(String, i64)>, StoreError> {
        self.sharing_read(
            "SELECT json_array(c.id,(SELECT count(DISTINCT g.user_id) FROM delegation_grants g \
               WHERE g.client_id=c.id AND g.client_generation=c.generation AND g.expires_at>$1)) \
             AS payload FROM delegation_clients c WHERE c.active=1 ORDER BY c.id LIMIT 100",
            vec![now()?.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn delegation_rename(&self, id: &str, name: &str) -> Result<bool, StoreError> {
        if id.len() > 80 || name.trim().is_empty() || name.len() > 100 {
            return Err(invalid());
        }
        Ok(self
            .sharing_txn(vec![(
                "UPDATE delegation_clients SET name=$2 WHERE id=$1 AND active=1".into(),
                vec![id.to_owned().into(), name.trim().to_owned().into()],
            )])
            .await?
            .first()
            == Some(&1))
    }

    async fn delegation_replace_secret(
        &self,
        id: &str,
        secret_hash: &str,
    ) -> Result<bool, StoreError> {
        if id.len() > 80 || !valid_hash(secret_hash) {
            return Err(invalid());
        }
        Ok(self
            .sharing_txn(vec![(
                "UPDATE delegation_clients SET secret_hash=$2 WHERE id=$1 AND active=1".into(),
                vec![id.to_owned().into(), secret_hash.to_owned().into()],
            )])
            .await?
            .first()
            == Some(&1))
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

fn rows(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(SHAPE_SQL)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("access token schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("access token schema dependencies");
    conn.execute_batch(SCHEMA).expect("access token schema");
    rows(&conn).expect("access token schema shape")
});

/// `None` when nothing of the extension exists, `Some(1)` when its exact shape
/// does; anything in between is refused rather than repaired.
pub(crate) fn version(shape: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    let canonical = |rows: &[(String, String)]| {
        rows.iter()
            .map(|(name, sql)| {
                (
                    name.clone(),
                    sql.split_whitespace().collect::<Vec<_>>().join(" "),
                )
            })
            .collect::<Vec<_>>()
    };
    if shape.is_empty() {
        Ok(None)
    } else if canonical(shape) == canonical(&SHAPE) {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "access token schema is partial or incompatible".into(),
        ))
    }
}

pub(crate) fn sqlite_schema_present(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    Ok(version(&rows(conn)?)?.is_some())
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !sqlite_schema_present(conn)? {
        return Err(StoreError::Migration("access token schema missing".into()));
    }
    let count: i64 = conn.query_row(MARKER_SQL, [], |row| row.get(0))?;
    if count != 1 {
        return Err(StoreError::Migration("access token marker missing".into()));
    }
    Ok(())
}

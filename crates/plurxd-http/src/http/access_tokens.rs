//! Settings → Integrations → Access tokens: personal access tokens, the
//! management routes for API keys and app connections that the card needs,
//! and one administrator read that lists every credential kind.
//!
//! **Personal access tokens** are what a development session, a script or
//! the `plurxd` command line uses instead of a sign-in obtained by `curl`.
//! They are a login-token kind (they act as the account that made them, on
//! every route a sign-in opens, with that account's current role) and never
//! an API-key scope: docs/API.md §2.2 keeps those two doors apart. The rules
//! that make a long-lived bearer acceptable:
//!
//! - **Self only.** A person mints tokens for the account they are signed in
//!   as. An administrator cannot mint one that acts as somebody else.
//! - **Interactive, with the password.** Minting (and replacing a secret)
//!   needs the account password re-entered, and is refused when the caller
//!   is itself presenting a personal access token: a token cannot beget
//!   another token.
//! - **Absolute end date.** 90 days unless the person chooses otherwise;
//!   "never" is allowed only as an explicit choice. Exempt from the idle
//!   sign-out, which is for devices, not for named credentials.
//! - **Ends with the account.** A password change, an account deletion and
//!   revocation end it; a demotion takes effect on its next request, because
//!   the role is read with the token every time.
//!
//! Revocation goes through the same cluster cache-revocation fence as device
//! revocation, so no node keeps answering recovery reads from a cached proof
//! of a revoked token.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use plurx_core::auth;
use plurx_core::domain::scopes;
use plurx_core::store::access_tokens::{
    ApiKeyUpdate, FingerprintOutcome, NewPersonalAccessToken, PersonalAccessToken, SignIn,
};
use plurx_core::store::DeleteTokenByPrefixOutcome;
use serde::{Deserialize, Deserializer, Serialize};

use super::auth::ClientPeer;
use super::error::ApiError;
use super::extract::{AdminUser, AuthUser, RawToken};
use super::internal_auth_revocation::ClusterCacheRevocation;
use super::keys::KeyDto;
use super::users::{token_expiry_policy, unix_now};
use crate::state::AppState;

/// Default lifetime offered by the form and used when a client sends none.
pub(crate) const DEFAULT_LIFETIME_DAYS: i64 = 90;
/// Ten years: the longest dated end. Longer than that is "never", which must
/// be chosen as such.
const MAX_LIFETIME_SECS: i64 = 3_650 * 86_400;
/// An end date must leave time to use the token.
const MIN_LIFETIME_SECS: i64 = 60;

/// Distinguishes an absent JSON field from an explicit `null`.
fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// One personal access token on the wire.
#[derive(Debug, Serialize)]
pub struct PersonalAccessTokenDto {
    #[serde(flatten)]
    pub token: PersonalAccessToken,
    pub expired: bool,
}

fn token_dto(token: PersonalAccessToken, now: i64) -> PersonalAccessTokenDto {
    PersonalAccessTokenDto {
        expired: token.expires_at.is_some_and(|at| now >= at),
        token,
    }
}

/// The response that carries a secret, exactly once.
#[derive(Serialize)]
pub struct IssuedPersonalAccessToken {
    pub token: PersonalAccessTokenDto,
    pub secret: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    pub name: String,
    /// Unix seconds, or `null` for a token that never expires. Absent means
    /// the default, [`DEFAULT_LIFETIME_DAYS`] from now.
    #[serde(default, deserialize_with = "double_option")]
    pub expires_at: Option<Option<i64>>,
    pub password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub expires_at: Option<Option<i64>>,
    /// Required when the change makes the token last longer (a later end,
    /// or never): that is as good as minting it again.
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceRequest {
    pub password: String,
}

fn validate_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "a token needs a name — it is how you will know which one to revoke".into(),
        ));
    }
    if name.len() > plurx_core::store::access_tokens::PERSONAL_ACCESS_TOKEN_NAME_MAX {
        return Err(ApiError::BadRequest(
            "a token name is at most 100 bytes".into(),
        ));
    }
    Ok(name.to_owned())
}

pub(crate) fn validate_expiry(expires_at: Option<i64>, now: i64) -> Result<Option<i64>, ApiError> {
    match expires_at {
        None => Ok(None),
        Some(at) if at < now + MIN_LIFETIME_SECS => Err(ApiError::BadRequest(
            "the end date must be at least a minute from now".into(),
        )),
        Some(at) if at > now + MAX_LIFETIME_SECS => Err(ApiError::BadRequest(
            "the end date must be within ten years; choose never instead".into(),
        )),
        Some(at) => Ok(Some(at)),
    }
}

fn validate_fingerprint(fingerprint: &str) -> Result<String, ApiError> {
    if fingerprint.len() != 8 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::BadRequest(
            "a token fingerprint is exactly 8 hexadecimal characters".into(),
        ));
    }
    Ok(fingerprint.to_ascii_lowercase())
}

/// Minting any credential (a personal access token, an API key, an app
/// connection, a node join token) or replacing a secret is for a person at a
/// sign-in, never for a token: refuse a caller presenting a personal access
/// token, so a leaked one cannot multiply itself.
pub(crate) fn require_interactive(presented: &str) -> Result<(), ApiError> {
    if auth::is_personal_access_token(presented) {
        return Err(ApiError::typed_detail(
            StatusCode::FORBIDDEN,
            "interactive_sign_in_required",
            "A personal access token cannot create credentials, replace secrets, re-date tokens or start a playback handoff. Sign in to do that.",
            serde_json::json!({}),
        ));
    }
    Ok(())
}

fn outcome_error(outcome: FingerprintOutcome) -> Result<(), ApiError> {
    match outcome {
        FingerprintOutcome::Done => Ok(()),
        FingerprintOutcome::NotFound => Err(ApiError::NotFound("personal access token")),
        FingerprintOutcome::Ambiguous => Err(ApiError::Conflict(
            "token fingerprint is ambiguous; refresh the list".into(),
        )),
        FingerprintOutcome::PasswordChanged => Err(ApiError::Conflict(
            "the account password changed; sign in again".into(),
        )),
        FingerprintOutcome::Ended => Err(ApiError::Conflict(
            "this token has ended; generate a new one instead".into(),
        )),
        FingerprintOutcome::ClaimLost => Err(ApiError::ServiceUnavailable(
            "the change lost its cache-revocation exclusion; retry the request".into(),
        )),
    }
}

async fn own_token(
    state: &AppState,
    user_id: i64,
    fingerprint: &str,
) -> Result<PersonalAccessTokenDto, ApiError> {
    let now = unix_now();
    state
        .store
        .personal_access_tokens(Some(user_id))
        .await?
        .into_iter()
        .find(|token| token.fingerprint == fingerprint)
        .map(|token| token_dto(token, now))
        .ok_or(ApiError::NotFound("personal access token"))
}

/// GET /api/v1/me/access-tokens
pub async fn list_mine(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<PersonalAccessTokenDto>>, ApiError> {
    let now = unix_now();
    Ok(Json(
        state
            .store
            .personal_access_tokens(Some(user.id))
            .await?
            .into_iter()
            .map(|token| token_dto(token, now))
            .collect(),
    ))
}

/// POST /api/v1/me/access-tokens
pub async fn create(
    AuthUser(user): AuthUser,
    RawToken(presented): RawToken,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(req): Json<CreateRequest>,
) -> Result<Json<IssuedPersonalAccessToken>, ApiError> {
    require_interactive(&presented)?;
    let name = validate_name(&req.name)?;
    let now = unix_now();
    let expires_at = validate_expiry(
        req.expires_at
            .unwrap_or(Some(now + DEFAULT_LIFETIME_DAYS * 86_400)),
        now,
    )?;
    super::auth::confirm_password(&state, peer, &headers, &user, &req.password).await?;
    let secret =
        auth::generate_personal_access_token().map_err(|e| ApiError::Internal(e.to_string()))?;
    let hash = auth::hash_token(&secret);
    let created = state
        .store
        .personal_access_token_create(NewPersonalAccessToken {
            token_hash: &hash,
            user_id: user.id,
            name: &name,
            expires_at,
            password_hash: &user.password_hash,
        })
        .await?;
    if !created {
        return Err(ApiError::Conflict(format!(
            "could not create the token: the account holds the most it may ({}), \
             or its password just changed",
            plurx_core::store::access_tokens::PERSONAL_ACCESS_TOKENS_PER_ACCOUNT_MAX
        )));
    }
    let fingerprint: String = hash.chars().take(8).collect();
    tracing::info!(
        target: "plurxd::integrate",
        user = user.id, username = %user.username, token = %fingerprint, name = %name,
        expires_at = ?expires_at,
        "personal access token created"
    );
    Ok(Json(IssuedPersonalAccessToken {
        token: own_token(&state, user.id, &fingerprint).await?,
        secret,
    }))
}

/// PATCH /api/v1/me/access-tokens/{fingerprint}
pub async fn update(
    AuthUser(user): AuthUser,
    RawToken(presented): RawToken,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(req): Json<UpdateRequest>,
) -> Result<Json<PersonalAccessTokenDto>, ApiError> {
    // A token must not be able to rename or re-date itself, least of all
    // make itself last forever.
    require_interactive(&presented)?;
    let fingerprint = validate_fingerprint(&fingerprint)?;
    let name = req.name.as_deref().map(validate_name).transpose()?;
    let expires_at = req
        .expires_at
        .map(|at| validate_expiry(at, unix_now()))
        .transpose()?;
    if name.is_none() && expires_at.is_none() {
        return Err(ApiError::BadRequest(
            "nothing to change: send a name or an end date".into(),
        ));
    }
    if let Some(new_end) = expires_at {
        let current = own_token(&state, user.id, &fingerprint).await?;
        if current.expired {
            return Err(ApiError::Conflict(
                "this token has ended; generate a new one instead".into(),
            ));
        }
        let extends = match (current.token.expires_at, new_end) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(old), Some(new)) => new > old,
        };
        if extends {
            let password = req.password.as_deref().ok_or_else(|| {
                ApiError::typed_detail(
                    StatusCode::FORBIDDEN,
                    "password_required",
                    "Enter your password to make a token last longer.",
                    serde_json::json!({}),
                )
            })?;
            super::auth::confirm_password(&state, peer, &headers, &user, password).await?;
        }
    }
    outcome_error(
        state
            .store
            .personal_access_token_update(user.id, &fingerprint, name.as_deref(), expires_at)
            .await?,
    )?;
    tracing::info!(
        target: "plurxd::integrate",
        user = user.id, token = %fingerprint, renamed = name.is_some(),
        expires_at = ?expires_at, "personal access token changed"
    );
    Ok(Json(own_token(&state, user.id, &fingerprint).await?))
}

/// POST /api/v1/me/access-tokens/{fingerprint}/replace
pub async fn replace(
    AuthUser(user): AuthUser,
    RawToken(presented): RawToken,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(req): Json<ReplaceRequest>,
) -> Result<Json<IssuedPersonalAccessToken>, ApiError> {
    require_interactive(&presented)?;
    let fingerprint = validate_fingerprint(&fingerprint)?;
    super::auth::confirm_password(&state, peer, &headers, &user, &req.password).await?;
    let secret =
        auth::generate_personal_access_token().map_err(|e| ApiError::Internal(e.to_string()))?;
    let hash = auth::hash_token(&secret);
    // The old digest may be a cached admin proof somewhere in the cluster:
    // replace it under the same fence a revocation uses.
    let proof_revocation = ClusterCacheRevocation::begin_user(&state, user.id).await?;
    let outcome = state
        .store
        .personal_access_token_replace(
            user.id,
            &fingerprint,
            &hash,
            &user.password_hash,
            proof_revocation.mutation_claim(),
        )
        .await;
    proof_revocation.finish(&state).await?;
    outcome_error(outcome?)?;
    let new_fingerprint: String = hash.chars().take(8).collect();
    tracing::info!(
        target: "plurxd::integrate",
        user = user.id, old = %fingerprint, token = %new_fingerprint,
        "personal access token secret replaced"
    );
    Ok(Json(IssuedPersonalAccessToken {
        token: own_token(&state, user.id, &new_fingerprint).await?,
        secret,
    }))
}

/// DELETE /api/v1/me/access-tokens/{fingerprint}
pub async fn revoke_mine(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    revoke(&state, user.id, &fingerprint).await
}

/// DELETE /api/v1/users/{id}/access-tokens/{fingerprint} (admin)
pub async fn revoke_for_user(
    AdminUser(_admin): AdminUser,
    State(state): State<AppState>,
    Path((id, fingerprint)): Path<(i64, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .store
        .get_user(id)
        .await?
        .ok_or(ApiError::NotFound("user"))?;
    revoke(&state, id, &fingerprint).await
}

async fn revoke(
    state: &AppState,
    user_id: i64,
    fingerprint: &str,
) -> Result<Json<serde_json::Value>, ApiError> {
    let fingerprint = validate_fingerprint(fingerprint)?;
    let proof_revocation = ClusterCacheRevocation::begin_user(state, user_id).await?;
    let outcome = state
        .store
        .personal_access_token_delete(user_id, &fingerprint, proof_revocation.mutation_claim())
        .await?;
    proof_revocation.finish(state).await?;
    match outcome {
        DeleteTokenByPrefixOutcome::Deleted => {
            tracing::info!(
                target: "plurxd::integrate",
                user = user_id, token = %fingerprint, "personal access token revoked"
            );
            Ok(Json(serde_json::json!({ "ok": true })))
        }
        DeleteTokenByPrefixOutcome::NotFound => Err(ApiError::NotFound("personal access token")),
        DeleteTokenByPrefixOutcome::Ambiguous => Err(ApiError::Conflict(
            "token fingerprint is ambiguous; refresh the list".into(),
        )),
        DeleteTokenByPrefixOutcome::ClaimLost => Err(ApiError::ServiceUnavailable(
            "token revocation lost its cache-revocation exclusion; retry the request".into(),
        )),
    }
}

// ---------------------------------------------------------------------------
// API keys: rename, scopes, disable, end date, new secret.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyUpdateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    pub expires_at: Option<Option<i64>>,
}

pub(crate) fn validate_scopes(requested: &[String]) -> Result<(), ApiError> {
    if requested.is_empty() {
        return Err(ApiError::BadRequest(format!(
            "a key with no scopes can do nothing; pick from: {}",
            scopes::ALL.join(", ")
        )));
    }
    for s in requested {
        if !scopes::ALL.contains(&s.as_str()) {
            return Err(ApiError::BadRequest(format!(
                "unknown scope {s:?}; valid scopes are: {}",
                scopes::ALL.join(", ")
            )));
        }
    }
    Ok(())
}

async fn key_dto(state: &AppState, id: i64) -> Result<KeyDto, ApiError> {
    let key = state
        .store
        .list_api_keys()
        .await?
        .into_iter()
        .find(|key| key.id == id)
        .ok_or(ApiError::NotFound("api key"))?;
    let expires_at = state.store.api_key_expiry(id).await?;
    Ok(KeyDto::with_expiry(key, expires_at))
}

/// PATCH /api/v1/keys/{id} (admin)
pub async fn update_key(
    AdminUser(_admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<KeyUpdateRequest>,
) -> Result<Json<KeyDto>, ApiError> {
    let name = req
        .name
        .as_deref()
        .map(|name| {
            let name = name.trim();
            if name.is_empty() {
                Err(ApiError::BadRequest("a key needs a name".into()))
            } else {
                Ok(name.to_owned())
            }
        })
        .transpose()?;
    if let Some(requested) = &req.scopes {
        validate_scopes(requested)?;
    }
    let expires_at = req
        .expires_at
        .map(|at| validate_expiry(at, unix_now()))
        .transpose()?;
    let update = ApiKeyUpdate {
        name,
        scopes: req.scopes,
        disabled: req.disabled,
        expires_at,
        key_hash: None,
    };
    if update.name.is_none()
        && update.scopes.is_none()
        && update.disabled.is_none()
        && update.expires_at.is_none()
    {
        return Err(ApiError::BadRequest("nothing to change".into()));
    }
    let summary = format!(
        "renamed={} scopes={:?} disabled={:?} expires_at={:?}",
        update.name.is_some(),
        update.scopes,
        update.disabled,
        update.expires_at
    );
    if !state.store.api_key_update(id, update).await? {
        return Err(ApiError::NotFound("api key"));
    }
    tracing::info!(target: "plurxd::integrate", key = id, change = %summary, "api key changed");
    Ok(Json(key_dto(&state, id).await?))
}

/// The one response besides creation that carries a key secret.
#[derive(Serialize)]
pub struct ReplacedKey {
    #[serde(flatten)]
    pub key: KeyDto,
    pub key_secret: String,
}

/// POST /api/v1/keys/{id}/replace (admin)
pub async fn replace_key(
    AdminUser(_admin): AdminUser,
    RawToken(presented): RawToken,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ReplacedKey>, ApiError> {
    require_interactive(&presented)?;
    let secret = auth::generate_api_key().map_err(|e| ApiError::Internal(e.to_string()))?;
    let update = ApiKeyUpdate {
        key_hash: Some(auth::hash_token(&secret)),
        ..ApiKeyUpdate::default()
    };
    if !state.store.api_key_update(id, update).await? {
        return Err(ApiError::NotFound("api key"));
    }
    tracing::info!(target: "plurxd::integrate", key = id, "api key secret replaced");
    Ok(Json(ReplacedKey {
        key: key_dto(&state, id).await?,
        key_secret: secret,
    }))
}

// ---------------------------------------------------------------------------
// The administrator's whole list.
// ---------------------------------------------------------------------------

/// One sign-in row, with when it ends and whether it is the caller's own.
#[derive(Serialize)]
pub struct SignInDto {
    #[serde(flatten)]
    pub sign_in: SignIn,
    /// When it stops working if left unused (sign-ins), or its fixed end
    /// (playback handoffs). Absent while sign-ins do not expire.
    pub ends_at: Option<i64>,
    pub expired: bool,
    /// This is the credential the caller is using right now.
    pub current: bool,
}

#[derive(Serialize)]
pub struct AppConnectionDto {
    #[serde(flatten)]
    pub client: plurx_core::store::delegation::DelegationClient,
    pub people: i64,
}

/// Everything the Access tokens card lists, in one read.
#[derive(Serialize)]
pub struct AccessTokensOverview {
    pub now: i64,
    /// The caller's own sign-in fingerprint, so the page can mark it.
    pub current: String,
    pub personal_access_tokens: Vec<PersonalAccessTokenDto>,
    pub api_keys: Vec<KeyDto>,
    pub app_connections: Vec<AppConnectionDto>,
    /// `None` on a server that is not a cluster, where there is nothing to
    /// join.
    pub join_tokens: Option<Vec<plurx_core::cluster::membership::OutstandingJoinToken>>,
    pub sign_ins: Vec<SignInDto>,
    /// The idle window while sign-ins expire, in days.
    pub sign_in_idle_days: Option<i64>,
}

/// GET /api/v1/access-tokens (admin)
pub async fn overview(
    AdminUser(_admin): AdminUser,
    RawToken(presented): RawToken,
    State(state): State<AppState>,
) -> Result<Json<AccessTokensOverview>, ApiError> {
    let now = unix_now();
    let current: String = auth::hash_token(&presented).chars().take(8).collect();
    let policy = token_expiry_policy(&state.store.settings_snapshot().await?);
    let expiries = state
        .store
        .api_key_expiries()
        .await?
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    let api_keys = state
        .store
        .list_api_keys()
        .await?
        .into_iter()
        .map(|key| {
            let at = expiries.get(&key.id).copied();
            KeyDto::with_expiry(key, at)
        })
        .collect();
    let people = state
        .store
        .delegation_connected_people()
        .await?
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    let app_connections = state
        .store
        .delegation_clients()
        .await?
        .into_iter()
        .map(|client| AppConnectionDto {
            people: people.get(&client.id).copied().unwrap_or(0),
            client,
        })
        .collect();
    let operations = state.cluster.operations();
    let join_tokens = if operations.clustered() {
        Some(
            operations
                .list_issued_join_tokens()
                .await
                .map_err(super::cluster::api_error)?,
        )
    } else {
        None
    };
    let sign_ins = state
        .store
        .sign_ins()
        .await?
        .into_iter()
        .map(|sign_in| {
            let ends_at = match sign_in.expires_at {
                Some(at) => Some(at),
                None => policy.map(|policy| policy.expires_at(sign_in.last_seen_at)),
            };
            SignInDto {
                expired: ends_at.is_some_and(|at| now >= at),
                current: sign_in.kind != "playback_handoff" && sign_in.fingerprint == current,
                ends_at,
                sign_in,
            }
        })
        .collect();
    Ok(Json(AccessTokensOverview {
        now,
        personal_access_tokens: state
            .store
            .personal_access_tokens(None)
            .await?
            .into_iter()
            .map(|token| token_dto(token, now))
            .collect(),
        current,
        api_keys,
        app_connections,
        join_tokens,
        sign_ins,
        sign_in_idle_days: policy.map(|policy| policy.idle_days),
    }))
}

// ---------------------------------------------------------------------------
// App connections and join tokens: the two management actions the existing
// routes lacked.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameRequest {
    pub name: String,
}

/// PATCH /api/v1/delegation/clients/{id} (admin)
pub async fn rename_app_connection(
    AdminUser(_admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<RenameRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let name = req.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(ApiError::BadRequest(
            "client name required (100 bytes maximum)".into(),
        ));
    }
    if !state.store.delegation_rename(&id, name).await? {
        return Err(ApiError::NotFound("application connection"));
    }
    tracing::info!(target: "plurxd::integrate", client = %id, "app connection renamed");
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// POST /api/v1/delegation/clients/{id}/secret (admin)
pub async fn replace_app_connection_secret(
    AdminUser(_admin): AdminUser,
    RawToken(presented): RawToken,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    require_interactive(&presented)?;
    let client = state
        .store
        .delegation_client(&id)
        .await?
        .ok_or(ApiError::NotFound("application connection"))?;
    let secret = auth::generate_token()
        .map_err(|_| ApiError::Internal("random credential unavailable".into()))?;
    if !state
        .store
        .delegation_replace_secret(&id, &auth::hash_token(&secret))
        .await?
    {
        return Err(ApiError::NotFound("application connection"));
    }
    tracing::info!(target: "plurxd::integrate", client = %id, "app connection secret replaced");
    Ok(Json(
        serde_json::json!({"client":client,"clientSecret":secret,"issuer":state.store.instance_id().await?}),
    ))
}

/// GET /api/v1/cluster/join-tokens (admin)
pub async fn list_join_tokens(
    AdminUser(_admin): AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<plurx_core::cluster::membership::OutstandingJoinToken>>, ApiError> {
    let operations = state.cluster.operations();
    if !operations.clustered() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(
        operations
            .list_issued_join_tokens()
            .await
            .map_err(super::cluster::api_error)?,
    ))
}

/// DELETE /api/v1/cluster/join-tokens/{fingerprint} (admin)
pub async fn revoke_join_token(
    AdminUser(_admin): AdminUser,
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let fingerprint = validate_fingerprint(&fingerprint)?;
    let operations = state.cluster.operations();
    if !operations.clustered()
        || !operations
            .withdraw_issued_join_token(&fingerprint)
            .await
            .map_err(super::cluster::api_error)?
    {
        return Err(ApiError::NotFound("join token"));
    }
    tracing::info!(target: "plurxd::integrate", token = %fingerprint, "node join token revoked");
    Ok(Json(serde_json::json!({ "ok": true })))
}

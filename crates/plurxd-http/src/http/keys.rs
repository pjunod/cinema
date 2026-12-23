//! Scoped API keys: create, list, revoke (admin only).
//!
//! A key is what another application holds instead of a login token. The
//! difference matters: a token IS a user, so an admin token handed to a
//! neighbouring app also hands over every secret in `GET /api/v1/settings`.
//! A key carries a scope list and cannot widen itself.

use axum::extract::{Path, State};
use axum::Json;
use plurx_core::auth;
use plurx_core::domain::ApiKey;
use serde::{Deserialize, Serialize};

use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;

#[derive(Serialize)]
pub struct KeyDto {
    pub id: i64,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub disabled: bool,
    /// When the key stops working, if an end date was set (Unix seconds).
    pub expires_at: Option<i64>,
}

impl KeyDto {
    pub(crate) fn with_expiry(key: ApiKey, expires_at: Option<i64>) -> Self {
        KeyDto {
            expires_at,
            ..KeyDto::from(key)
        }
    }
}

impl From<ApiKey> for KeyDto {
    fn from(k: ApiKey) -> Self {
        // Note what is NOT here: `key_hash`. Listing keys is a routine,
        // frequently-open settings screen; the stored hash has no business
        // on it, and leaving it out means it cannot leak from there.
        KeyDto {
            id: k.id,
            name: k.name,
            scopes: k.scopes,
            created_at: k.created_at,
            last_used_at: k.last_used_at,
            disabled: k.disabled,
            expires_at: None,
        }
    }
}

#[derive(Deserialize)]
pub struct CreateKeyRequest {
    pub name: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Optional end date, Unix seconds (Settings → Integrations offers one).
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// The one and only response that carries the secret.
#[derive(Serialize)]
pub struct CreateKeyResponse {
    #[serde(flatten)]
    pub key: KeyDto,
    /// Shown exactly once. Not retrievable afterwards — losing it means
    /// issuing a new key, which is the correct cost of never storing it.
    pub key_secret: String,
}

/// POST /api/v1/keys (admin)
pub async fn create(
    AdminUser(_): AdminUser,
    super::extract::RawToken(presented): super::extract::RawToken,
    State(state): State<AppState>,
    Json(req): Json<CreateKeyRequest>,
) -> Result<Json<CreateKeyResponse>, ApiError> {
    super::access_tokens::require_interactive(&presented)?;
    let name = req.name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "a key needs a name — it is how you will know which one to revoke".to_owned(),
        ));
    }
    // Reject unknown scopes rather than storing them. A typo'd scope would
    // otherwise produce a key that looks correct in the UI and authorizes
    // nothing, and the failure would surface as a 403 in another
    // application, hours later.
    super::access_tokens::validate_scopes(&req.scopes)?;

    let expires_at = req
        .expires_at
        .map(|at| super::access_tokens::validate_expiry(Some(at), super::users::unix_now()))
        .transpose()?
        .flatten();

    let secret = auth::generate_api_key().map_err(|e| ApiError::Internal(e.to_string()))?;
    let key = state
        .store
        .create_api_key(&name, &auth::hash_token(&secret), &req.scopes)
        .await?;
    if let Some(at) = expires_at {
        let dated = state
            .store
            .api_key_update(
                key.id,
                plurx_core::store::access_tokens::ApiKeyUpdate {
                    expires_at: Some(Some(at)),
                    ..Default::default()
                },
            )
            .await;
        if !matches!(dated, Ok(true)) {
            // A key must not outlive the end it was asked for: take it back
            // rather than hand out a never-ending secret.
            let removed = state.store.delete_api_key(key.id).await;
            tracing::warn!(
                target: "plurxd::integrate",
                key = key.id, removed = ?removed,
                "api key end date could not be written; the key was withdrawn"
            );
            dated?;
            return Err(ApiError::Internal(
                "the key's end date could not be saved; nothing was created".into(),
            ));
        }
    }
    tracing::info!(
        target: "plurxd::integrate",
        key = key.id, name = %key.name, scopes = ?key.scopes, expires_at = ?expires_at,
        "api key created"
    );
    Ok(Json(CreateKeyResponse {
        key: KeyDto::with_expiry(key, expires_at),
        key_secret: secret,
    }))
}

/// GET /api/v1/keys (admin) — never includes secrets.
pub async fn list(
    AdminUser(_): AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Vec<KeyDto>>, ApiError> {
    let keys = state.store.list_api_keys().await?;
    let expiries = state
        .store
        .api_key_expiries()
        .await?
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    Ok(Json(
        keys.into_iter()
            .map(|key| {
                let expires_at = expiries.get(&key.id).copied();
                KeyDto::with_expiry(key, expires_at)
            })
            .collect(),
    ))
}

/// DELETE /api/v1/keys/{id} (admin)
pub async fn delete(
    AdminUser(_): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !state.store.delete_api_key(id).await? {
        return Err(ApiError::NotFound("api key"));
    }
    tracing::info!(target: "plurxd::integrate", key = id, "api key revoked");
    Ok(Json(serde_json::json!({ "ok": true })))
}

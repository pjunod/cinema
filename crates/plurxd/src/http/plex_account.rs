//! A user's own Plex account link (Plex source connector, plan §4.2).
//!
//! Self only: every route acts on the caller's own link. No route reads or
//! uses another user's Plex account, and no response carries a token.

use axum::extract::State;
use axum::Json;
use serde::Serialize;

use super::error::ApiError;
use super::extract::AuthUser;
use crate::plex_account::{PlexAccountStatus, PlexLinkError};
use crate::state::AppState;

#[derive(Serialize)]
pub struct PlexPendingDto {
    /// The code to enter at `plex.tv/link`.
    pub code: String,
    pub link_url: &'static str,
    pub expires_at_ms: i64,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct PlexAccountDto {
    pub linked: bool,
    pub username: Option<String>,
    pub linked_at_ms: Option<i64>,
    pub last_checked_at_ms: Option<i64>,
    pub last_error: Option<String>,
    pub pending: Option<PlexPendingDto>,
}

impl From<PlexAccountStatus> for PlexAccountDto {
    fn from(status: PlexAccountStatus) -> Self {
        let linked = status.linked;
        Self {
            linked: linked.is_some(),
            username: linked.as_ref().map(|l| l.username.clone()),
            linked_at_ms: linked.as_ref().map(|l| l.linked_at_ms),
            last_checked_at_ms: linked.as_ref().map(|l| l.last_checked_at_ms),
            last_error: linked.and_then(|l| l.last_error),
            pending: status.pending.map(|p| PlexPendingDto {
                code: p.code,
                link_url: "https://plex.tv/link",
                expires_at_ms: p.expires_at_ms,
                error: p.error,
            }),
        }
    }
}

fn api_error(error: PlexLinkError) -> ApiError {
    match error {
        PlexLinkError::Busy | PlexLinkError::TooSoon => ApiError::Conflict(error.to_string()),
        PlexLinkError::Unreachable => ApiError::ServiceUnavailable(error.to_string()),
        PlexLinkError::Store => ApiError::Internal(error.to_string()),
    }
}

async fn dto(state: &AppState, user_id: i64) -> Result<Json<PlexAccountDto>, ApiError> {
    Ok(Json(
        state
            .plex_accounts
            .status(user_id)
            .await
            .map_err(api_error)?
            .into(),
    ))
}

/// GET /api/v1/plex/account — the caller's link and any link in progress.
pub async fn status(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<PlexAccountDto>, ApiError> {
    dto(&state, user.id).await
}

/// POST /api/v1/plex/account/link — start a plex.tv PIN link.
pub async fn link(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<PlexAccountDto>, ApiError> {
    state
        .plex_accounts
        .link_start(user.id)
        .await
        .map_err(api_error)?;
    dto(&state, user.id).await
}

/// DELETE /api/v1/plex/account — unlink and sign this server out.
///
/// In this order (T4b, amendment 4): the link row goes first (compare and
/// delete), so every node refuses activation and renewal under it at once;
/// then playback under the link, and of the imports it made, ends here and
/// is waited for (at most 10 s), so each stop still holds a token Plex
/// accepts; then this server signs out with the token read before. When a
/// concurrent re-link replaced the link first, nothing ends.
pub async fn unlink(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<PlexAccountDto>, ApiError> {
    let removed = state
        .plex_accounts
        .unlink(user.id)
        .await
        .map_err(api_error)?;
    // Nothing removed (no link, or a concurrent re-link won the compare
    // and delete): the current link's playback goes on.
    if let Some(link) = removed {
        state
            .sharing
            .plex_sessions
            .end_for_unlink(
                user.id,
                crate::plex_source::playback::PlexSessions::END_WAIT,
            )
            .await;
        state.plex_accounts.sign_out(&link).await;
    }
    dto(&state, user.id).await
}

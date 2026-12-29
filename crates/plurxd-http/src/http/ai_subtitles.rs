//! Authenticated AI subtitle endpoints.
pub(crate) mod routes;
pub(crate) mod text_start;
use crate::{
    ai_subtitles::{readiness, settings},
    api_error::ApiError,
    http::extract::{AdminUser, AuthUser},
    state::AppState,
};
use axum::{extract::State, Json};

/// The settings document plus each node's `readiness` for it. Machine names are
/// for admins; anyone else is told node ids.
pub(crate) async fn get_settings(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let snapshot = settings::read_store(state.store.as_ref()).await?;
    let mut body = serde_json::to_value(&snapshot)
        .map_err(|_| ApiError::Internal("Could not encode AI subtitles settings".into()))?;
    let workers = crate::subtitle_translation_app::models::workers_public(&state).await?;
    let hostnames = super::system::node_hostnames(&state, user.is_admin).await;
    body["readiness"] = readiness::build(&workers, user.is_admin.then_some(&hostnames));
    Ok(Json(body))
}

pub(crate) async fn put_settings(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(input): Json<settings::UpdateRequest>,
) -> Result<Json<settings::Snapshot>, ApiError> {
    Ok(Json(
        settings::save_store(state.store.as_ref(), input).await?,
    ))
}

pub(super) mod preferences {
    use super::*;
    use crate::ai_subtitles::preferences::{decode, key, Preferences};
    pub(crate) async fn get(
        AuthUser(user): AuthUser,
        State(state): State<AppState>,
    ) -> Result<Json<Preferences>, ApiError> {
        if let Some(personal) = state
            .store
            .get_setting(&key(user.id))
            .await?
            .as_deref()
            .and_then(decode)
        {
            return Ok(Json(personal));
        }
        let defaults = state.transcode.lang_prefs().await;
        Ok(Json(Preferences::from_defaults(defaults)))
    }

    pub(crate) async fn put(
        AuthUser(user): AuthUser,
        State(state): State<AppState>,
        Json(input): Json<Preferences>,
    ) -> Result<Json<Preferences>, ApiError> {
        if !input.valid() {
            return Err(ApiError::BadRequest("Invalid subtitle language".into()));
        }
        let encoded = serde_json::to_string(&input)
            .map_err(|_| ApiError::Internal("Could not encode subtitle preferences".into()))?;
        state.store.put_setting(&key(user.id), &encoded).await?;
        Ok(Json(input))
    }
}

pub(super) mod timing {
    use super::*;
    use crate::ai_subtitles::{
        may_start,
        timing::{self, validate, Timing, Track, LIMIT_MS},
    };
    use axum::extract::{Path, Query};
    pub(crate) async fn get(
        _user: AuthUser,
        State(state): State<AppState>,
        Path((id, index)): Path<(i64, i64)>,
        Query(track): Query<Track>,
    ) -> Result<Json<serde_json::Value>, ApiError> {
        Ok(Json(
            timing::get(state.store.as_ref(), id, index, track).await?,
        ))
    }

    pub(crate) async fn put(
        AuthUser(user): AuthUser,
        State(state): State<AppState>,
        Path((id, index)): Path<(i64, i64)>,
        Query(track): Query<Track>,
        Json(input): Json<Timing>,
    ) -> Result<Json<Timing>, ApiError> {
        may_start(state.store.as_ref(), &user).await?;
        if !(-LIMIT_MS..=LIMIT_MS).contains(&input.offset_ms) {
            return Err(ApiError::BadRequest(
                "Choose a subtitle shift within 15 seconds".into(),
            ));
        }
        let key = validate(state.store.as_ref(), id, index, track).await?;
        state
            .store
            .put_setting(&key, &input.offset_ms.to_string())
            .await?;
        Ok(Json(input))
    }
}

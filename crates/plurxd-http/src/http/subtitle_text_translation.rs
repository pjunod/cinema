//! Authenticated routes for text subtitle translation jobs.
use super::extract::AuthUser;
use crate::{api_error::ApiError, state::AppState, subtitle_text_translation::api};
use axum::{
    extract::{Path, State},
    Json,
};
use serde_json::Value;

pub(super) async fn job(
    _user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    api::job(&crate::subtitle_translation_app::text_worker(&state), &id)
        .await
        .map(Json)
}

pub(super) async fn retry(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(job_id): Path<String>,
    Json(input): Json<api::RetryRequest>,
) -> Result<Json<Value>, ApiError> {
    api::retry(
        &crate::subtitle_translation_app::text_worker(&state),
        &user,
        job_id,
        input,
    )
    .await
    .map(Json)
}

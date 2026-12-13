//! Revision-bound EPUB locator state.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use plurx_core::domain::{ItemKind, MediaFile, ReadingStateWrite};
pub(super) use plurxd_catalog_http::reading::deserialize_i64_number_or_text;
use plurxd_catalog_http::reading::{
    validate_locator, LocatorError, PutReadingRequest, ReadingQuery,
};

use super::dto::ReadingDto;
use super::error::ApiError;
use super::extract::AuthUser;
use crate::state::AppState;

#[derive(serde::Serialize)]
pub struct ReadingResponse {
    pub state: Option<ReadingDto>,
    pub stale: bool,
}

async fn book_file(state: &AppState, item_id: i64, file_id: i64) -> Result<MediaFile, ApiError> {
    let item = state
        .store
        .get_item(item_id)
        .await?
        .ok_or(ApiError::NotFound("item"))?;
    if item.kind != ItemKind::Book {
        return Err(ApiError::BadRequest(
            "reading state is only available for text books".to_owned(),
        ));
    }
    let file = state
        .store
        .get_file(file_id)
        .await?
        .filter(|file| file.item_id == item_id)
        .ok_or(ApiError::NotFound("file"))?;
    Ok(file)
}

/// GET /api/v1/items/:id/reading-state?file_id=:file
pub async fn get_state(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Query(query): Query<ReadingQuery>,
) -> Result<Json<ReadingResponse>, ApiError> {
    let file = book_file(&state, item_id, query.file_id).await?;
    let stored = state
        .store
        .reading_state(user.id, item_id, query.file_id)
        .await?;
    let stale = stored
        .as_ref()
        .is_some_and(|saved| saved.file_size != file.size || saved.file_mtime != file.mtime);
    let state = if stale {
        None
    } else {
        stored.map(ReadingDto::try_from).transpose()?
    };
    Ok(Json(ReadingResponse { state, stale }))
}

/// PUT /api/v1/items/:id/reading-state
pub async fn put_state(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Json(request): Json<PutReadingRequest>,
) -> Result<Json<ReadingDto>, ApiError> {
    let file = book_file(&state, item_id, request.file_id).await?;
    if request.revision.size != file.size || request.revision.mtime != file.mtime {
        return Err(ApiError::Conflict(
            "the book file changed; reload it before saving reading state".to_owned(),
        ));
    }
    if !request.progression.is_finite() || !(0.0..=1.0).contains(&request.progression) {
        return Err(ApiError::BadRequest(
            "progression must be a finite number between 0 and 1".to_owned(),
        ));
    }
    let locator_json = validate_locator(&request.locator).map_err(|error| match error {
        LocatorError::Invalid(message) => ApiError::BadRequest(message),
        LocatorError::TooLarge(message) => {
            ApiError::typed(StatusCode::PAYLOAD_TOO_LARGE, "locator_too_large", message)
        }
        LocatorError::Json(error) => ApiError::from(error),
    })?;
    let saved = state
        .store
        .put_reading_state(
            user.id,
            item_id,
            &ReadingStateWrite {
                file_id: file.id,
                file_size: file.size,
                file_mtime: file.mtime,
                locator_json,
                progression_millis: (request.progression * 1_000_000.0).round() as i64,
                completed: request.completed,
                recorded_at: request.recorded_at,
            },
        )
        .await?;
    Ok(Json(ReadingDto::try_from(saved)?))
}

/// DELETE /api/v1/items/:id/reading-state?file_id=:file
pub async fn delete_state(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(item_id): Path<i64>,
    Query(query): Query<ReadingQuery>,
) -> Result<StatusCode, ApiError> {
    book_file(&state, item_id, query.file_id).await?;
    state
        .store
        .delete_reading_state(user.id, item_id, query.file_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

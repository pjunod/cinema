//! Library classification, search settings and related results.
use super::{
    dto::ItemDto,
    error::ApiError,
    extract::{AdminUser, AuthUser},
};
use crate::{
    library_search::{classification_status, semantic, SEMANTIC_KEY},
    state::AppState,
};
use axum::{
    extract::{Path, State},
    Json,
};
use plurx_core::{
    metadata::classification::{self, Overrides},
    store::classification::{Entry, Record},
};
use serde::Deserialize;

async fn entry(state: &AppState, id: i64) -> Result<Entry, ApiError> {
    state
        .store
        .classification_page(id.saturating_sub(1), 1)
        .await?
        .into_iter()
        .find(|e| e.input().is_ok_and(|i| i.id == id))
        .ok_or(ApiError::NotFound("media item"))
}
pub(super) async fn get_classification(
    AuthUser(_): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let e = entry(&state, id).await?;
    let stale = e.record.as_ref().is_none_or(|r| {
        r.source_json != e.source_json || r.classification.version != classification::VERSION
    });
    Ok(Json(
        serde_json::json!({"classification":e.record,"pending":stale}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Correction {
    expected_revision: i64,
    #[serde(flatten)]
    overrides: Overrides,
}
pub(super) async fn correct_classification(
    AdminUser(_): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(mut request): Json<Correction>,
) -> Result<Json<serde_json::Value>, ApiError> {
    request.overrides.validate().map_err(ApiError::BadRequest)?;
    let e = entry(&state, id).await?;
    let input = e.input()?;
    let record = e.record;
    let revision = record.as_ref().map(|r| r.revision).unwrap_or(0);
    if revision != request.expected_revision {
        return Err(ApiError::Conflict(
            "Classification changed; reload before correcting it.".into(),
        ));
    }
    let generated = record
        .filter(|r| r.source_json == e.source_json)
        .map(|r| r.classification)
        .unwrap_or_else(|| classification::classify(&input.metadata(), Vec::new()));
    let r = Record {
        source_json: e.source_json,
        classification: generated,
        overrides: request.overrides,
        revision,
    };
    if !state.store.write_classification(id, &r).await? {
        return Err(ApiError::Conflict(
            "Metadata changed; reload before correcting it.".into(),
        ));
    }
    Ok(Json(serde_json::json!({"revision":revision+1})))
}
pub(super) async fn settings(
    AuthUser(_): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let enabled = state.store.get_setting(SEMANTIC_KEY).await?.as_deref() == Some("true");
    let status = classification_status();
    Ok(Json(
        serde_json::json!({"semantic_enabled":enabled,"classification":status,"semantic":semantic::status()}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    semantic_enabled: bool,
}
pub(super) async fn update_settings(
    AdminUser(_): AdminUser,
    State(state): State<AppState>,
    Json(request): Json<Settings>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .store
        .put_setting(
            SEMANTIC_KEY,
            if request.semantic_enabled {
                "true"
            } else {
                "false"
            },
        )
        .await?;
    if !request.semantic_enabled {
        semantic::disable();
    }
    Ok(Json(
        serde_json::json!({"semantic_enabled":request.semantic_enabled}),
    ))
}

#[derive(Deserialize)]
pub(super) struct RelatedQuery {
    q: Option<String>,
}
pub(super) async fn related_search(
    AuthUser(_): AuthUser,
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<RelatedQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ids = semantic::related(state.store.as_ref(), &query.q.unwrap_or_default()).await;
    let mut results = Vec::new();
    for id in ids {
        if let Some(item) = state.store.get_item(id).await? {
            results.push(ItemDto::from(item));
        }
    }
    Ok(Json(
        serde_json::json!({"results":results,"semantic":semantic::status()}),
    ))
}

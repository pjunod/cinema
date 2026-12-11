//! Search and acquire captions without rewriting the original media: the
//! HTTP routes. The download domain is in `crate::subtitle_downloads`.

use super::error::ApiError;
use super::extract::{AdminUser, AuthUser};
use crate::state::AppState;
use crate::subtitle_downloads::{
    download_selected, languages, provider, provider_error, search_request, setting,
    DownloadRequest, AUTO, CURSOR, KEY, LANGUAGES, NEXT_RUN, PASSWORD, USERNAME,
};
use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn settings(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "configured": !setting(&state, KEY).await?.is_empty(),
        "username": setting(&state, USERNAME).await?,
        "password_configured": !setting(&state, PASSWORD).await?.is_empty(),
        "automatic": setting(&state,AUTO).await? == "true",
        "languages": languages(&state).await?,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdate {
    api_key: Option<String>,
    username: Option<String>,
    password: Option<String>,
    automatic: Option<bool>,
    languages: Option<Vec<String>>,
}

pub async fn update_settings(
    admin: AdminUser,
    State(state): State<AppState>,
    Json(update): Json<SettingsUpdate>,
) -> Result<Json<Value>, ApiError> {
    let mut values = Vec::new();
    let language_text = update.languages.as_ref().map(|values| values.join(","));
    if let Some(languages) = &update.languages {
        if languages.is_empty()
            || languages.len() > 3
            || languages
                .iter()
                .any(|v| !crate::online_subtitles::valid_language(v))
        {
            return Err(ApiError::BadRequest(
                "Choose one to three subtitle language codes".into(),
            ));
        }
    }
    if let Some(text) = &language_text {
        values.push((LANGUAGES, text.as_str()));
    }
    if let Some(enabled) = update.automatic {
        values.push((AUTO, if enabled { "true" } else { "false" }));
    }
    if update.automatic == Some(true)
        && update
            .api_key
            .as_deref()
            .unwrap_or(&setting(&state, KEY).await?)
            .trim()
            .is_empty()
    {
        return Err(ApiError::BadRequest(
            "Configure an OpenSubtitles API key before enabling automatic downloads".into(),
        ));
    }
    if update.automatic == Some(true) || update.languages.is_some() {
        values.push((NEXT_RUN, "0"));
        values.push((CURSOR, "0"));
    }
    for (key, value) in [
        (KEY, &update.api_key),
        (USERNAME, &update.username),
        (PASSWORD, &update.password),
    ] {
        if let Some(value) = value {
            if value.len() > 1024 || value.contains(['\r', '\n', '\0']) {
                return Err(ApiError::BadRequest(
                    "Invalid OpenSubtitles credential".into(),
                ));
            }
            values.push((key, value.as_str()));
        }
    }
    state.store.put_settings(&values).await?;
    settings(admin, State(state)).await
}

#[derive(Deserialize)]
pub struct SearchQuery {
    pub language: String,
}

pub async fn search(
    _user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let provider = provider(&state).await?;
    let (file, search) = search_request(&state, id, &query.language).await?;
    let results = provider.search(&search).await.map_err(provider_error)?;
    Ok(Json(
        json!({"results": results, "downloaded": file.downloaded_subtitles.iter().map(|s|s.provider_file_id).collect::<Vec<_>>()}),
    ))
}

pub async fn download(
    _user: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(request): Json<DownloadRequest>,
) -> Result<Json<Value>, ApiError> {
    let lease = state
        .jobs
        .acquire_job(format!("subtitles:file:{id}"))
        .await?
        .ok_or_else(|| {
            ApiError::Conflict(
                "Another subtitle download is already running for this file. Try again shortly."
                    .into(),
            )
        })?;
    let lost = lease.loss_token();
    let result = tokio::select! {
        _ = lost.cancelled() => Err(ApiError::ServiceUnavailable("Subtitle download ownership changed. Try again.".into())),
        result = download_selected(&state, id, &request, &lease) => result,
    };
    lease.release().await?;
    result.map(Json)
}

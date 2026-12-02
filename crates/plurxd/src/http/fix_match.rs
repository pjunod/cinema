//! Explicit user selection for the TMDB identity of a catalogue item.

use std::{sync::Arc, time::Duration};

use axum::{
    extract::{Path, Query, State},
    Json,
};
use plurx_core::{
    domain::{Item, ItemKind, LibraryKind},
    error::MetadataError,
    metadata::{
        enrich_library_for_targets_with_publication,
        tmdb::{Match, TmdbClient},
    },
    store::{keys, TmdbMatchChange},
};
use serde::{Deserialize, Serialize};

use super::{error::ApiError, extract::AdminUser};
use crate::state::AppState;

#[derive(Deserialize)]
pub(super) struct MatchQuery {
    tmdb_id: Option<i64>,
    query: Option<String>,
    year: Option<i32>,
}

#[derive(Deserialize)]
pub(super) struct MatchRequest {
    tmdb_id: i64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expected_tmdb_id: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct MatchChoice {
    tmdb_id: i64,
    title: String,
    year: Option<i32>,
}

impl From<&Match> for MatchChoice {
    fn from(value: &Match) -> Self {
        Self {
            tmdb_id: value.tmdb_id,
            title: value.title.clone(),
            year: value.year,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum MatchPreview {
    Exact(MatchChoice),
    Candidates(Vec<MatchChoice>),
}

#[derive(Serialize)]
pub(super) struct MatchResult {
    #[serde(flatten)]
    selection: MatchChoice,
    metadata_needs_refresh: bool,
}

pub(super) async fn preview(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<MatchQuery>,
) -> Result<Json<MatchPreview>, ApiError> {
    let item = supported_item(&state, id).await?;
    let client = configured_tmdb(&state).await?;
    match (
        query.tmdb_id,
        query.query.as_deref().map(str::trim),
        query.year,
    ) {
        (Some(id), None, None) => Ok(Json(MatchPreview::Exact(MatchChoice::from(
            &lookup(&client, item.kind, id).await?,
        )))),
        (None, Some(title), year) if !title.is_empty() && title.chars().count() <= 200 => {
            let candidates = if item.kind == ItemKind::Movie {
                client.search_movies(title, year, 8).await
            } else {
                client.search_shows(title, year, 8).await
            }
            .map_err(provider_error)?;
            Ok(Json(MatchPreview::Candidates(
                candidates.iter().map(MatchChoice::from).collect(),
            )))
        }
        _ => Err(ApiError::BadRequest(
            "enter a TMDB ID or a title up to 200 characters".into(),
        )),
    }
}

pub(super) async fn fix_match(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(request): Json<MatchRequest>,
) -> Result<Json<MatchResult>, ApiError> {
    let item = supported_item(&state, id).await?;
    if item.tmdb_id != request.expected_tmdb_id && item.tmdb_id != Some(request.tmdb_id) {
        return Err(stale_match());
    }
    let client = configured_tmdb(&state).await?;
    let selection = lookup(&client, item.kind, request.tmdb_id).await?;
    let change = TmdbMatchChange {
        item_id: id,
        library_id: item.library_id,
        kind: item.kind,
        expected_tmdb_id: item.tmdb_id,
        selection,
    };

    // Once accepted, the task owns both leases through cleanup, including
    // when the browser closes before it receives the result.
    let outcome = tokio::spawn(apply_match(state, admin.id, change, client))
        .await
        .map_err(|error| {
            tracing::error!(item_id = id, %error, "fix match task did not finish");
            ApiError::ServiceUnavailable("reload the item before retrying Fix Match".into())
        })??;
    Ok(Json(outcome))
}

async fn apply_match(
    state: AppState,
    admin_id: i64,
    change: TmdbMatchChange,
    client: TmdbClient,
) -> Result<MatchResult, ApiError> {
    let id = change.item_id;
    let library_id = change.library_id;
    let tmdb_id = change.selection.tmdb_id;
    let selection = MatchChoice::from(&change.selection);

    // Scan workers and artwork retries can both read provider identity and
    // later publish the answer. Keep each out across the identity change and
    // the first refresh, under the same lease used by that worker.
    let Some(scan_lease) = state
        .jobs
        .acquire_job(format!("scan:library:{library_id}"))
        .await?
    else {
        return Err(ApiError::Conflict(
            "a scan is active for this library; try Fix Match again when it finishes".into(),
        ));
    };
    let artwork_lease = state.jobs.acquire_job("provider:artwork".to_owned()).await;
    let outcome = match artwork_lease {
        Ok(Some(artwork_lease)) => {
            let artwork_lost = artwork_lease.loss_token();
            let publisher = scan_lease.publisher(state.store.as_ref());
            let scan_lost = scan_lease.loss_token();
            let outcome = tokio::select! {
                result = async {
                    // Read and compare under the scan lease for an already-applied retry.
                    // A different selection still requires a fresh confirmation.
                    if change.expected_tmdb_id == Some(change.selection.tmdb_id) {
                        let current = supported_item(&state, id).await?;
                        if current.tmdb_id != change.expected_tmdb_id {
                            return Err(stale_match());
                        }
                    } else {
                        if !publisher.replace_tmdb_match(&change).await? {
                            return Err(stale_match());
                        }
                        tracing::info!(admin_id, item_id = id, tmdb_id, "changed item metadata match");
                    }

                    let client = client.with_budget(publisher.provider_budget(Arc::clone(&state.store)));
                    let targets = [id];
                    let artwork = tokio::time::timeout(
                        Duration::from_secs(20),
                        enrich_library_for_targets_with_publication(
                            &publisher, &client, &state.artwork_dir, Some(library_id),
                            true, Some(&targets), None, None,
                        ),
                    )
                    .await;
                    Ok(MatchResult {
                        selection,
                        metadata_needs_refresh: artwork.map_or(true, |report| {
                            report.matched != 1 || report.errors != 0 || !report.problems.is_empty()
                        }),
                    })
                } => result,
                () = scan_lost.cancelled() => Err(lease_lost()),
                () = artwork_lost.cancelled() => Err(lease_lost()),
            };
            if let Err(error) = artwork_lease.release().await {
                tracing::warn!(%error, "fix match artwork lease cleanup was ambiguous");
            }
            outcome
        }
        Ok(None) => Err(ApiError::Conflict(
            "Cinema is refreshing artwork; try Fix Match again when it finishes".into(),
        )),
        Err(error) => Err(error.into()),
    };
    if let Err(error) = scan_lease.release().await {
        tracing::warn!(%error, "fix match scan lease cleanup was ambiguous");
    }
    outcome
}

async fn supported_item(state: &AppState, id: i64) -> Result<Item, ApiError> {
    let item = state
        .store
        .get_item(id)
        .await?
        .ok_or(ApiError::NotFound("item"))?;
    let library = state
        .store
        .get_library(item.library_id)
        .await?
        .ok_or(ApiError::NotFound("library"))?;
    if library.anime
        || !matches!(
            (item.kind, library.kind),
            (ItemKind::Movie, LibraryKind::Movies) | (ItemKind::Show, LibraryKind::Shows)
        )
    {
        return Err(ApiError::BadRequest(
            "Fix Match is available for TMDB movies and TV shows".into(),
        ));
    }
    Ok(item)
}

async fn configured_tmdb(state: &AppState) -> Result<TmdbClient, ApiError> {
    let key = state
        .store
        .get_setting(keys::TMDB_API_KEY)
        .await?
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(|| {
            ApiError::BadRequest("set a TMDB API key in Settings → Metadata first".into())
        })?;
    Ok(state.jobs.tmdb_client(key))
}

async fn lookup(client: &TmdbClient, kind: ItemKind, tmdb_id: i64) -> Result<Match, ApiError> {
    if tmdb_id <= 0 {
        return Err(ApiError::BadRequest(
            "TMDB ID must be a positive integer".into(),
        ));
    }
    let selection = if kind == ItemKind::Movie {
        client.movie_by_id(tmdb_id).await
    } else {
        client.show_by_id(tmdb_id).await
    }
    .map_err(provider_error)?;
    if selection.title.trim().is_empty() {
        return Err(ApiError::ServiceUnavailable(
            "TMDB returned a match without a title".into(),
        ));
    }
    Ok(selection)
}

fn provider_error(error: MetadataError) -> ApiError {
    match error {
        MetadataError::Status(404) => ApiError::NotFound("TMDB match"),
        MetadataError::Status(401 | 403) => {
            ApiError::BadRequest("TMDB rejected Cinema's API key; check Settings → Metadata".into())
        }
        _ => ApiError::ServiceUnavailable("TMDB could not look up the match; try again".into()),
    }
}

fn stale_match() -> ApiError {
    ApiError::Conflict("the current match changed; reload the item and try again".into())
}

fn lease_lost() -> ApiError {
    ApiError::ServiceUnavailable(
        "Cinema lost the library lease; reload the item before retrying".into(),
    )
}

//! `GET /api/v1/files/{id}/dv/active-area.json`: a Dolby Vision title's
//! Level 5 active-area timeline, the caption placement hint of
//! `docs/clients/DV-LEVEL5-CAPTION-HINT.md` (§4).
//!
//! Every answer comes from the durable per-file outcome the levels job
//! writes (`dv_active_area`), never from work done per request:
//!
//! - a timeline is `200` with `ETag` = its generation, and `If-None-Match`
//!   on that generation is `304`;
//! - a negative outcome is a stable `404` whose code names it;
//! - a miss (no outcome for the current size and mtime) asks for the levels
//!   job under its usual dedupe key and answers `202`, as does a source the
//!   pass will read but whose probe has not run yet.
//!
//! The stored runs are raw source PTS; the conversion onto the source
//! timeline that `pgs-v1` cue times and `media_origin_ms` use is applied
//! here, at serve time (`dv_active_area::serve`, §4.3).

use axum::extract::{Path as AxPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use plurx_core::domain::MediaFile;
use plurx_core::scan::dv_active_area::{self, StoredKind, StoredOutcome};

use super::error::ApiError;
use super::extract::AuthUser;
use crate::state::AppState;

pub(crate) const CONTENT_TYPE: &str = "application/json";

pub async fn timeline(
    _user: AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = state
        .store
        .get_file(id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let response = timeline_for_file(&state, &file).await?;
    Ok(conditional(response, &headers))
}

/// The answer for a file already resolved, Local or as a shared Source under
/// its grant witness. Always unconditional: a Source serves a receiver the
/// whole body, and each side applies its own caller's `If-None-Match`.
pub(crate) async fn timeline_for_file(
    state: &AppState,
    file: &MediaFile,
) -> Result<Response, ApiError> {
    if let Some(stored) = state.store.dv_active_area(file.id).await? {
        return outcome_response(&stored);
    }
    if !file.probed {
        // Not known yet: the probe decides whether the pass reads it, and
        // the pass discovers it from the probe. Nothing to enqueue.
        return Ok(preparing_response());
    }
    if !plurx_core::scan::dv_levels::reads(file) {
        return Err(refusal(StoredKind::NoActiveArea));
    }
    // A miss: a new or changed source, or a title scanned before the
    // backfill. The levels job is found or enqueued under its dedupe key,
    // so repeated requests share one job.
    match plurxd_media_core::source_probe::dv_levels_job(state.store.as_ref(), file).await {
        Ok(Some(_)) => {}
        // Declined (no demand yet: the source changed and has not been
        // probed again; or a full or draining queue). The walker reaches the
        // source once it is due; until then the answer is the same.
        Ok(None) => tracing::debug!(
            file_id = file.id,
            "DV active-area miss: the levels job is not enqueued yet"
        ),
        // The answer does not depend on the enqueue: the outcome is still
        // unknown, the walker still reaches the source, and the client asks
        // again on its next bind. A store fault is logged, not served.
        Err(error) => tracing::warn!(
            file_id = file.id,
            error = %error,
            "DV active-area miss: the levels job could not be enqueued"
        ),
    }
    Ok(preparing_response())
}

/// The response for a durable outcome.
pub(crate) fn outcome_response(stored: &StoredOutcome) -> Result<Response, ApiError> {
    match (stored.outcome, stored.body.as_deref()) {
        (StoredKind::Timeline, Some(body)) => {
            let served = dv_active_area::serve(body).map_err(|error| {
                tracing::error!(error = %error, "unservable DV active-area row");
                ApiError::Internal(error.to_string())
            })?;
            let bytes = serde_json::to_vec(&served)
                .map_err(|error| ApiError::Internal(format!("DV active-area JSON: {error}")))?;
            timeline_response(bytes, &served.generation)
        }
        (StoredKind::Timeline, None) => Err(ApiError::Internal(
            "DV active-area timeline without a body".into(),
        )),
        (kind, _) => Err(refusal(kind)),
    }
}

/// A `200` carrying a served document and its generation as the `ETag`.
pub(crate) fn timeline_response(bytes: Vec<u8>, generation: &str) -> Result<Response, ApiError> {
    let etag = HeaderValue::from_str(&format!("\"{generation}\""))
        .map_err(|error| ApiError::Internal(format!("DV active-area ETag: {error}")))?;
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE))],
        bytes,
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    response.headers_mut().insert(header::ETAG, etag);
    Ok(response)
}

/// A `200` whose `ETag` the caller's `If-None-Match` names becomes a `304`
/// with the same validators and no body. Everything else passes through.
pub(crate) fn conditional(response: Response, request: &HeaderMap) -> Response {
    if response.status() != StatusCode::OK {
        return response;
    }
    let Some(etag) = response.headers().get(header::ETAG).cloned() else {
        return response;
    };
    if !none_match(request, &etag) {
        return response;
    }
    let mut not_modified = StatusCode::NOT_MODIFIED.into_response();
    let headers = not_modified.headers_mut();
    headers.insert(header::ETAG, etag);
    if let Some(cache) = response.headers().get(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, cache.clone());
    }
    not_modified
}

/// RFC 9110 §13.1.2: weak comparison, any listed tag or `*`.
fn none_match(request: &HeaderMap, etag: &HeaderValue) -> bool {
    let Ok(etag) = etag.to_str() else {
        return false;
    };
    request
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

/// The levels job is queued or running, or a miss just asked for it.
pub(crate) fn preparing_response() -> Response {
    let mut response = (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"state": "preparing"})),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

/// The `404` for a negative outcome. The code is the outcome's own name.
pub(crate) fn refusal(kind: StoredKind) -> ApiError {
    let (code, message) = match kind {
        StoredKind::NoActiveArea | StoredKind::Timeline => (
            "no_active_area",
            "This file has no Dolby Vision Level 5 active area",
        ),
        StoredKind::Unreadable => (
            "unreadable",
            "This file's Dolby Vision metadata could not be read",
        ),
        StoredKind::TooVariable => (
            "too_variable",
            "This file's active area changes too often to serve",
        ),
        StoredKind::Refused => (
            "refused",
            "This file's Dolby Vision timing cannot yield a trustworthy timeline",
        ),
    };
    ApiError::typed(StatusCode::NOT_FOUND, code, message)
}

#[cfg(test)]
#[path = "dv_active_area_tests.rs"]
mod route_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn with_etag(tag: &str) -> Response {
        timeline_response(b"{}".to_vec(), tag).expect("response")
    }

    fn request(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::IF_NONE_MATCH, value.parse().expect("header"));
        }
        headers
    }

    #[test]
    fn if_none_match_is_a_weak_list_comparison() {
        let gen = "a".repeat(64);
        for matching in [
            vec![format!("\"{gen}\"")],
            vec![format!("W/\"{gen}\"")],
            vec![format!("\"other\", \"{gen}\"")],
            vec!["\"other\"".to_owned(), format!("\"{gen}\"")],
            vec!["*".to_owned()],
        ] {
            let values: Vec<&str> = matching.iter().map(String::as_str).collect();
            let response = conditional(with_etag(&gen), &request(&values));
            assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{matching:?}");
            assert_eq!(
                response.headers()[header::ETAG],
                format!("\"{gen}\"").as_str()
            );
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-cache"
            );
        }
        for missing in [vec![], vec![gen.clone()], vec!["\"other\"".to_owned()]] {
            let values: Vec<&str> = missing.iter().map(String::as_str).collect();
            assert_eq!(
                conditional(with_etag(&gen), &request(&values)).status(),
                StatusCode::OK,
                "{missing:?}"
            );
        }
        // Only a timeline is ever conditional.
        assert_eq!(
            conditional(preparing_response(), &request(&["*"])).status(),
            StatusCode::ACCEPTED
        );
    }

    #[test]
    fn each_negative_outcome_is_a_typed_404_named_for_it() {
        for kind in [
            StoredKind::NoActiveArea,
            StoredKind::Unreadable,
            StoredKind::TooVariable,
            StoredKind::Refused,
        ] {
            let error = outcome_response(&StoredOutcome {
                outcome: kind,
                body: None,
            })
            .expect_err("a refusal");
            assert_eq!(error.http_status(), StatusCode::NOT_FOUND);
            assert_eq!(error.code(), Some(kind.as_str()));
            assert_eq!(StoredKind::refusal(kind.as_str()), Some(kind));
        }
    }
}

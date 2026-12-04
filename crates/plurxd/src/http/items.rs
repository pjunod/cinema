//! Hand edits of item metadata — home libraries only.
//!
//! Movie and show items are owned by their provider agent: a hand edit there
//! would be silently clobbered by the next refresh, so this endpoint refuses
//! them. Movie and TV identities are corrected through Fix Match. Home libraries have no
//! agent, so the DB is the only truth there and editing is safe by
//! construction (docs/features/HOMEVIDEO-PLAN.md §2, §8.2).

use axum::extract::{Path, State};
use axum::Json;
use plurx_core::domain::{ItemEdit, LibraryKind};
use serde::Deserialize;

use super::dto::ItemDto;
use super::error::ApiError;
use super::extract::AdminUser;
use crate::state::AppState;

/// A PATCH body. Every field is doubly optional on the wire: absent means
/// "leave it alone", `null` means "clear it".
#[derive(Deserialize)]
pub struct ItemPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    pub overview: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub recorded_at: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub year: Option<Option<i32>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

/// serde folds `null` and "absent" into the same `None` unless the field is
/// deserialized through a wrapper like this — and telling them apart is the
/// whole point of a PATCH.
fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// A capture date we're willing to store: `YYYY-MM-DD`, optionally with a
/// `THH:MM:SS`. Anything else would break lexicographic sorting, which is the
/// only thing this column is for.
fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    let date_ok = bytes.len() >= 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[..10]
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !date_ok {
        return false;
    }
    match bytes.len() {
        10 => true,
        19 => bytes[10] == b'T' && bytes[13] == b':' && bytes[16] == b':',
        _ => false,
    }
}

/// PATCH /api/v1/items/:id — edit one item's metadata (admin).
pub async fn edit(
    AdminUser(_admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(patch): Json<ItemPatch>,
) -> Result<Json<ItemDto>, ApiError> {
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
    if library.kind != LibraryKind::Home {
        return Err(ApiError::BadRequest(
            "metadata editing is available for home libraries only — movies and shows are \
             owned by their metadata agent, and a hand edit would be overwritten by the \
             next refresh"
                .into(),
        ));
    }

    let title = match patch.title {
        Some(title) => {
            let trimmed = title.trim().to_owned();
            if trimmed.is_empty() {
                return Err(ApiError::BadRequest("title cannot be empty".into()));
            }
            Some(trimmed)
        }
        None => None,
    };
    // `null` clears the date; a value has to be one we can sort on.
    if let Some(Some(date)) = patch.recorded_at.as_ref() {
        if !valid_date(date.trim()) {
            return Err(ApiError::BadRequest(
                "recorded_at must be YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS".into(),
            ));
        }
    }
    let recorded_at = patch
        .recorded_at
        .map(|v| v.map(|d| d.trim().to_owned()).filter(|d| !d.is_empty()));
    let tags = patch.tags.map(|tags| {
        let mut cleaned: Vec<String> = Vec::new();
        for tag in tags {
            let tag = tag.trim().to_owned();
            if !tag.is_empty() && !cleaned.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                cleaned.push(tag);
            }
        }
        cleaned
    });

    let edit = ItemEdit {
        title,
        overview: patch
            .overview
            .map(|v| v.map(|o| o.trim().to_owned()).filter(|o| !o.is_empty())),
        recorded_at,
        year: patch.year,
        tags,
    };
    if edit.is_empty() {
        return Err(ApiError::BadRequest("no fields to update".into()));
    }

    let updated = state
        .store
        .update_item_fields(id, &edit)
        .await?
        .ok_or(ApiError::NotFound("item"))?;
    Ok(Json(ItemDto::from(updated)))
}

/// POST /api/v1/items/:id/reanalyze (admin) — re-run ffprobe over this item's
/// files and record what it says now.
///
/// The scan is incremental on size + mtime, and the fixes for a failed probe
/// (`chmod`, remounting a share) move neither, so a file that failed once has no
/// other way back: rescanning skips it, and re-adding the library is a
/// sledgehammer that loses watch state. This is that way back. It re-probes
/// every file on the item, not only the failed ones — an admin pressing
/// "reanalyze" is saying the details on screen are wrong, and refreshing half of
/// them is a worse answer than doing what was asked.
pub async fn reanalyze(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<plurx_core::scan::ReprobeReport>, ApiError> {
    if state.store.get_item(id).await?.is_none() {
        return Err(ApiError::NotFound("item"));
    }
    let files = state.store.files_for_item(id).await?;
    if files.is_empty() {
        return Err(ApiError::BadRequest(
            "this item has no files to analyze".into(),
        ));
    }
    let report = state
        .jobs
        .reanalyze_files(&files)
        .await
        .map_err(reprobe_refusal)?;
    tracing::info!(
        item = id,
        repaired = report.repaired,
        still_failing = report.still_failing,
        gone = report.gone,
        "reanalyze requested"
    );
    Ok(Json(report))
}

/// What a per-item M7 re-evaluation did.
#[derive(serde::Serialize)]
pub struct M7ReevaluateReport {
    /// How many of the item's title generations had a recorded M7 outcome
    /// that is now forgotten. The idle title sweep re-evaluates each of them,
    /// and any title that had no record yet, under the running M7 identity.
    pub cleared: u64,
}

/// POST /api/v1/items/:id/m7/reevaluate (admin) — forget eligible settled
/// M7 outcomes so the idle sweep can evaluate those titles again.
///
/// A settled title's M7 outcome is recorded under the M7 build and tools
/// that produced it, and the idle sweep re-evaluates refused titles when
/// those change. A change the identity cannot see (an experiment-directory
/// repair, a ruling that a terminal `inconclusive` deserves another look) has
/// no other way back. Active evaluations and legacy rate stops remain
/// available to the sweep that owns their transitions.
pub async fn reevaluate_m7(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<M7ReevaluateReport>, ApiError> {
    if state.store.get_item(id).await?.is_none() {
        return Err(ApiError::NotFound("item"));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let m7_configured = state.m7_experiment_dir.is_some();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let m7_configured = false;
    if !m7_configured {
        return Err(ApiError::Conflict(
            "M7 is not configured on this server".into(),
        ));
    }
    let cleared = state.store.clear_dv_m7_title_outcomes(id).await?;
    tracing::info!(item = id, cleared, "M7 re-evaluation requested");
    Ok(Json(M7ReevaluateReport { cleared }))
}

/// A probe repair the cluster's rules refused is not a server fault: answer it
/// with a code the caller can act on. One node at a time runs the pass, and
/// only a node that may take cluster-wide leases can run it.
fn reprobe_refusal(error: crate::state::ReprobeError) -> ApiError {
    use crate::state::ReprobeError;
    use axum::http::StatusCode;
    match error {
        ReprobeError::Busy {
            owner_node_id,
            held_here,
        } => ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "probe_repair_busy",
            message: if held_here {
                "a probe repair pass is already running on this node; retry when it finishes"
                    .to_owned()
            } else {
                format!(
                    "a probe repair pass is running on cluster node {owner_node_id}; retry when it finishes"
                )
            },
            retry_after_seconds: 30,
        },
        ReprobeError::LeaseLost => ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "probe_repair_interrupted",
            message: "this node lost the cluster probe-repair lease before the pass finished; \
                      files already re-probed stay published, so re-read the item before retrying"
                .to_owned(),
            retry_after_seconds: 5,
        },
        ReprobeError::NotEligible => ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "probe_repair_not_eligible",
            message: "this node cannot run cluster-wide jobs right now (not a committed voter, \
                      entering maintenance, or cluster membership unreadable); retry, or send \
                      the request to another voter"
                .to_owned(),
            retry_after_seconds: 5,
        },
        ReprobeError::Store(error) => error.into(),
    }
}

/// What a per-item artwork refresh did.
#[derive(serde::Serialize)]
pub struct RefreshArtworkReport {
    /// The poster the item has now, or `null` if it still has none — the
    /// answer the caller actually wants, since "the pass ran" and "there is a
    /// poster" are not the same thing, and this whole feature exists because
    /// they were once conflated.
    pub poster: Option<String>,
    /// Why the last attempt failed, when it did and left no poster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(flatten)]
    pub outcome: crate::state::EnrichOutcome,
}

/// POST /api/v1/items/:id/refresh-artwork (admin) — re-fetch this one item's
/// artwork from its provider.
///
/// A library refresh is the sledgehammer: it re-fetches every item, takes as
/// long as the library is big, and is the wrong tool when one show came back
/// from an import with a blank card. This does that item — and the ancestors
/// its artwork is fetched *through*, since an episode still comes from its
/// show's season — forced, so an item already marked enriched and already
/// holding a poster is fetched again regardless. Forced is the point: every
/// unforced path skips precisely the items someone would press this on.
pub async fn refresh_artwork(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<RefreshArtworkReport>, ApiError> {
    if state.store.get_item(id).await?.is_none() {
        return Err(ApiError::NotFound("item"));
    }
    let outcome = state.jobs.refresh_item_artwork(id).await?;
    // Re-read rather than trust the report: the report counts matches, and an
    // item can match and still end up with no image.
    let after = state.store.get_item(id).await?;
    let poster = after.as_ref().and_then(|i| i.poster_path.clone());
    let error = after
        .and_then(|i| i.artwork_error)
        .filter(|_| poster.is_none());
    tracing::info!(
        item = id,
        poster = poster.is_some(),
        error = error.as_deref().unwrap_or("-"),
        "artwork refresh requested"
    );
    Ok(Json(RefreshArtworkReport {
        poster,
        error,
        outcome,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_validated_for_sortability() {
        assert!(valid_date("2019-06-14"));
        assert!(valid_date("2019-06-14T18:22:03"));
        assert!(!valid_date("14/06/2019"));
        assert!(!valid_date("2019-06"));
        assert!(!valid_date("2019-06-14 18:22:03"));
        assert!(!valid_date("last summer"));
        assert!(!valid_date(""));
    }
}

#[cfg(test)]
mod reprobe_refusal_tests {
    use super::reprobe_refusal;
    use crate::state::ReprobeError;
    use axum::{http::StatusCode, response::IntoResponse};

    async fn render(error: ReprobeError) -> (StatusCode, Option<String>, serde_json::Value) {
        let response = reprobe_refusal(error).into_response();
        let status = response.status();
        let retry = response
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (
            status,
            retry,
            serde_json::from_slice(&body).expect("json body"),
        )
    }

    /// The cluster's own rules answer with a code and a retry hint, not the
    /// 500 a storage failure gets.
    #[tokio::test]
    async fn reanalyze_lease_refusals_are_typed_503s_not_internal_errors() {
        let (status, retry, body) = render(ReprobeError::Busy {
            owner_node_id: "node-b".to_owned(),
            held_here: false,
        })
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry.as_deref(), Some("30"));
        assert_eq!(body["code"], "probe_repair_busy");
        assert!(body["message"]
            .as_str()
            .is_some_and(|m| m.contains("node-b")));

        let (_, _, body) = render(ReprobeError::Busy {
            owner_node_id: "self".to_owned(),
            held_here: true,
        })
        .await;
        assert_eq!(body["code"], "probe_repair_busy");
        assert!(body["message"]
            .as_str()
            .is_some_and(|m| m.contains("on this node")));

        let (status, retry, body) = render(ReprobeError::LeaseLost).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry.as_deref(), Some("5"));
        assert_eq!(body["code"], "probe_repair_interrupted");

        let (status, retry, body) = render(ReprobeError::NotEligible).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            retry.as_deref(),
            Some("5"),
            "membership can be briefly unreadable on a voter, so retry is advised"
        );
        assert_eq!(body["code"], "probe_repair_not_eligible");

        let (status, _, _) = render(ReprobeError::Store(
            plurx_core::error::StoreError::Database("disk".to_owned()),
        ))
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }
}

//! Admin-only preview, status and apply surface for bounded show repair.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use plurx_core::domain::LibraryKind;
use plurx_core::store::{
    find_duplicate_shows, plan_identity_repair, DuplicateShowGroup, IdentityRepairBlocker,
    IdentityRepairOutcome, IDENTITY_REPAIR_SHOWS_MAX, IDENTITY_REPAIR_SHOWS_MIN,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::error::ApiError;
use super::extract::AdminUser;
use crate::job_manager::identity_repair::{CacheError, CachedPlan, CachedStatus};
use crate::state::AppState;

#[derive(Deserialize)]
pub(crate) struct PreviewRequest {
    show_ids: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct ApplyRequest {
    fingerprint: String,
    #[serde(default)]
    accept_watch_conflicts: bool,
}

fn parse_show_ids(values: Vec<String>) -> Result<Vec<i64>, ApiError> {
    if !(IDENTITY_REPAIR_SHOWS_MIN..=IDENTITY_REPAIR_SHOWS_MAX).contains(&values.len()) {
        return Err(ApiError::BadRequest(format!(
            "show_ids must contain {IDENTITY_REPAIR_SHOWS_MIN}..={IDENTITY_REPAIR_SHOWS_MAX} IDs"
        )));
    }
    let mut ids = values
        .into_iter()
        .map(|value| {
            if value.is_empty()
                || value.starts_with('+')
                || (value.len() > 1 && value.starts_with('0'))
                || !value.bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err(ApiError::BadRequest(
                    "show_ids must be canonical positive decimal strings".to_owned(),
                ));
            }
            value
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "show_ids must be canonical positive decimal strings".to_owned(),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    ids.sort_unstable();
    if ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(ApiError::BadRequest("show_ids must be unique".to_owned()));
    }
    Ok(ids)
}

fn store_error(error: plurx_core::error::StoreError) -> ApiError {
    let message = error.to_string();
    if message.contains("repair_too_large") {
        ApiError::typed(
            StatusCode::PAYLOAD_TOO_LARGE,
            "repair_too_large",
            "the repair exceeds a row, transaction, or 2 MiB preview bound",
        )
    } else if message.contains("library not found") {
        ApiError::NotFound("library")
    } else {
        ApiError::from(error)
    }
}

fn cache_error(error: CacheError) -> ApiError {
    match error {
        CacheError::Encode(message) => ApiError::Internal(message),
        CacheError::TooLarge => ApiError::typed(
            StatusCode::PAYLOAD_TOO_LARGE,
            "repair_too_large",
            "the repair preview exceeds 2 MiB",
        ),
        CacheError::Busy => ApiError::typed(
            StatusCode::CONFLICT,
            "repair_busy",
            "all identity repair preview slots are applying",
        ),
        CacheError::Unknown => ApiError::typed(
            StatusCode::GONE,
            "repair_plan_expired",
            "the preview is unknown on this node; create a fresh preview",
        ),
        CacheError::NotFound => ApiError::NotFound("identity repair plan"),
        CacheError::WrongNode(node_id) => ApiError::typed_detail(
            StatusCode::CONFLICT,
            "repair_wrong_node",
            "the preview must be used on its origin node",
            json!({ "node_id": node_id }),
        ),
        CacheError::Expired => ApiError::typed(
            StatusCode::GONE,
            "repair_plan_expired",
            "the preview expired; create a fresh preview of current rows",
        ),
    }
}

fn state_json(entry: &CachedPlan) -> Value {
    let plan = &entry.plan;
    let watch = |state: &plurx_core::store::IdentityRepairWatch| {
        json!({
            "user_id": state.user_id.to_string(),
            "item_id": state.item_id.to_string(),
            "position_ms": state.position_ms,
            "duration_ms": state.duration_ms,
            "watched": state.watched,
            "updated_at": state.updated_at,
        })
    };
    json!({
        "plan_id": entry.plan_id,
        "node_id": entry.node_id,
        "library_id": entry.library_id.to_string(),
        "expires_at": entry.expires_at_unix,
        "fingerprint": plan.fingerprint,
        "status": entry.status.as_str(),
        "source_directory": plan.source_directory,
        "survivor_show_id": plan.survivor_show_id.map(|id| id.to_string()),
        "input_show_ids": plan.input_show_ids.iter().map(i64::to_string).collect::<Vec<_>>(),
        "item_moves": plan.item_moves.iter().map(|movement| json!({
            "item_id": movement.item_id.to_string(),
            "expected_parent_id": movement.expected_parent_id.to_string(),
            "new_parent_id": movement.new_parent_id.to_string(),
        })).collect::<Vec<_>>(),
        "file_moves": plan.file_moves.iter().map(|movement| json!({
            "file_id": movement.file_id.to_string(),
            "expected_item_id": movement.expected_item_id.to_string(),
            "new_item_id": movement.new_item_id.to_string(),
        })).collect::<Vec<_>>(),
        "retired_item_ids": plan.retired_item_ids.iter().map(i64::to_string).collect::<Vec<_>>(),
        "watch_copies": plan.watch_copies.iter().map(|copy| json!({
            "user_id": copy.user_id.to_string(),
            "source_item_id": copy.source_item_id.to_string(),
            "destination_item_id": copy.destination_item_id.to_string(),
            "state": watch(&copy.state),
        })).collect::<Vec<_>>(),
        "watch_conflicts": plan.watch_conflicts.iter().map(|conflict| json!({
            "user_id": conflict.user_id.to_string(),
            "source_item_id": conflict.source_item_id.to_string(),
            "destination_item_id": conflict.destination_item_id.to_string(),
            "source": watch(&conflict.source),
            "destination": watch(&conflict.destination),
            "resolution": conflict.resolution,
        })).collect::<Vec<_>>(),
        "reference_summary": plan.reference_summary,
        "blockers": plan.blockers,
        "before_counts": plan.before_counts,
        "expected_after_counts": plan.expected_after_counts,
        "file_availability": plan.file_availability,
    })
}

/// Each listed group costs one repair snapshot, so a page stays small.
const DUPLICATE_PAGE_DEFAULT: usize = 10;
const DUPLICATE_PAGE_MAX: usize = 25;
/// A slow store ends the page early; `next` continues from there.
const DUPLICATE_PAGE_TIME: Duration = Duration::from_secs(15);
/// Long enough to tell groups apart, short enough for a query string.
const DUPLICATE_CURSOR_IDS: usize = IDENTITY_REPAIR_SHOWS_MAX;

#[derive(Deserialize)]
pub(crate) struct DuplicatesQuery {
    limit: Option<usize>,
    after: Option<String>,
}

/// `folder:12,40`: the last group already listed.
type DuplicateKey = (Vec<i64>, String);

fn duplicate_key(group: &DuplicateShowGroup) -> DuplicateKey {
    let mut ids = group.show_ids();
    ids.truncate(DUPLICATE_CURSOR_IDS);
    (ids, group.reason.as_str().to_owned())
}

fn encode_duplicate_key((ids, reason): &DuplicateKey) -> String {
    let ids = ids.iter().map(i64::to_string).collect::<Vec<_>>();
    format!("{reason}:{}", ids.join(","))
}

fn parse_duplicate_key(value: &str) -> Result<DuplicateKey, ApiError> {
    let parsed = value.split_once(':').and_then(|(reason, ids)| {
        let ids = ids
            .split(',')
            .map(|id| id.parse::<i64>().ok().filter(|id| *id > 0))
            .collect::<Option<Vec<_>>>()?;
        (matches!(reason, "folder" | "provider") && ids.len() <= DUPLICATE_CURSOR_IDS)
            .then(|| (ids, reason.to_owned()))
    });
    parsed.ok_or_else(|| ApiError::BadRequest("after is not a cursor from this list".to_owned()))
}

/// Many files can hit one blocker. List each reason once, with its first
/// example and how often it occurred.
fn blocker_summary(blockers: &[IdentityRepairBlocker]) -> Vec<Value> {
    let mut by_code = BTreeMap::<&str, (&str, usize)>::new();
    for blocker in blockers {
        by_code
            .entry(&blocker.code)
            .or_insert((&blocker.detail, 0))
            .1 += 1;
    }
    by_code
        .into_iter()
        .map(|(code, (detail, count))| json!({"code": code, "detail": detail, "count": count}))
        .collect()
}

/// Would this group merge right now? The same snapshot and planner a preview
/// uses, without caching a plan or changing a row.
async fn duplicate_group_json(
    state: &AppState,
    library_id: i64,
    group: &DuplicateShowGroup,
) -> Result<Value, ApiError> {
    let show_ids = group.show_ids();
    let one = |code: &str, detail: &str| {
        vec![IdentityRepairBlocker {
            code: code.to_owned(),
            detail: detail.to_owned(),
        }]
    };
    let plan = || async {
        state
            .store
            .identity_repair_snapshot(library_id, &show_ids)
            .await
            .and_then(plan_identity_repair)
    };
    let changed = |error: &plurx_core::error::StoreError| {
        error.to_string().contains("changed during preview")
    };
    let blockers = if show_ids.len() > IDENTITY_REPAIR_SHOWS_MAX {
        one("repair_too_large", "one repair combines at most 32 shows")
    } else if let Some(blocker) = group.certain_blocker() {
        vec![blocker]
    } else {
        let mut planned = plan().await;
        // Someone watching a listed show moves its progress between reads.
        if planned.as_ref().is_err_and(changed) {
            planned = plan().await;
        }
        match planned {
            Ok(plan) => plan.blockers,
            Err(error) if changed(&error) => one(
                "changed_while_checking",
                "the shows changed while they were being checked",
            ),
            Err(error) if error.to_string().contains("repair_too_large") => one(
                "repair_too_large",
                "the shows have more episodes or files than one repair may move",
            ),
            Err(error) => return Err(store_error(error)),
        }
    };
    Ok(json!({
        "reason": group.reason.as_str(),
        "show_ids": show_ids.iter().map(i64::to_string).collect::<Vec<_>>(),
        "shows": group.shows.iter().map(|show| json!({
            "id": show.identity.id.to_string(),
            "title": show.identity.title,
            "year": show.identity.year,
            "tmdb_id": show.identity.tmdb_id,
            "imdb_id": show.identity.imdb_id,
            "folders": show.folders,
            "episodes": show.episodes,
            "files": show.files,
        })).collect::<Vec<_>>(),
        "status": if blockers.is_empty() { "ready" } else { "blocked" },
        "blockers": blocker_summary(&blockers),
    }))
}

/// Shows in one library that look like one series. Reads only.
pub(crate) async fn duplicates(
    State(state): State<AppState>,
    AdminUser(_): AdminUser,
    Path(library_id): Path<i64>,
    Query(query): Query<DuplicatesQuery>,
) -> Result<Json<Value>, ApiError> {
    let after = query
        .after
        .as_deref()
        .map(parse_duplicate_key)
        .transpose()?;
    let limit = query
        .limit
        .unwrap_or(DUPLICATE_PAGE_DEFAULT)
        .clamp(1, DUPLICATE_PAGE_MAX);
    let library = state
        .store
        .get_library(library_id)
        .await?
        .ok_or(ApiError::NotFound("library"))?;
    if library.kind != LibraryKind::Shows {
        return Err(ApiError::BadRequest(
            "only a Shows library can have duplicate shows".to_owned(),
        ));
    }
    let evidence = state.store.show_identity_evidence(library_id).await?;
    // Parsing every path in a large library is too long for an async worker.
    let groups =
        tokio::task::spawn_blocking(move || find_duplicate_shows(evidence, &library.paths))
            .await
            .map_err(|error| ApiError::Internal(error.to_string()))?;
    let total = groups.len();
    // Sorted by the same key, so everything already listed is a prefix.
    let mut at = after.map_or(0, |after| {
        groups.partition_point(|group| duplicate_key(group) <= after)
    });
    let started = tokio::time::Instant::now();
    let mut page = Vec::new();
    while at < total
        && page.len() < limit
        && (page.is_empty() || started.elapsed() < DUPLICATE_PAGE_TIME)
    {
        page.push(duplicate_group_json(&state, library_id, &groups[at]).await?);
        at += 1;
    }
    let next =
        (at > 0 && at < total).then(|| encode_duplicate_key(&duplicate_key(&groups[at - 1])));
    Ok(Json(
        json!({ "groups": page, "total": total, "next": next }),
    ))
}

pub(crate) async fn preview(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(library_id): Path<i64>,
    Json(body): Json<PreviewRequest>,
) -> Result<Json<Value>, ApiError> {
    if library_id <= 0 {
        return Err(ApiError::BadRequest(
            "library ID must be positive".to_owned(),
        ));
    }
    let show_ids = parse_show_ids(body.show_ids)?;
    let snapshot = state
        .store
        .identity_repair_snapshot(library_id, &show_ids)
        .await
        .map_err(store_error)?;
    let plan = plan_identity_repair(snapshot.clone()).map_err(store_error)?;
    let entry = state
        .jobs
        .identity_repairs
        .insert(&state.node_id, admin.id, library_id, snapshot, plan)
        .await
        .map_err(cache_error)?;
    Ok(Json(state_json(&entry)))
}

pub(crate) async fn status(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path((library_id, plan_id)): Path<(i64, String)>,
) -> Result<Json<Value>, ApiError> {
    let entry = state
        .jobs
        .identity_repairs
        .get(&plan_id, admin.id, library_id, &state.node_id)
        .await
        .map_err(cache_error)?;
    Ok(Json(state_json(&entry)))
}

pub(crate) async fn apply(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path((library_id, plan_id)): Path<(i64, String)>,
    Json(body): Json<ApplyRequest>,
) -> Result<Json<Value>, ApiError> {
    if body.fingerprint.len() != 64
        || !body
            .fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(ApiError::BadRequest(
            "fingerprint must be a 64-character hexadecimal SHA-256".to_owned(),
        ));
    }
    let entry = state
        .jobs
        .identity_repairs
        .get(&plan_id, admin.id, library_id, &state.node_id)
        .await
        .map_err(cache_error)?;
    if entry.status == CachedStatus::Applied {
        return Ok(Json(state_json(&entry)));
    }
    if entry.status == CachedStatus::Applying {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "repair_busy",
            "this identity repair is already applying",
        ));
    }
    if entry.status == CachedStatus::Blocked || !entry.plan.ready() {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "repair_blocked",
            "the preview contains blockers and has no applicable plan",
        ));
    }
    if entry.status == CachedStatus::Stale {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "repair_stale",
            "catalogue state changed after preview; create a fresh preview",
        ));
    }
    if entry.status == CachedStatus::OutcomeUnknown {
        return Err(ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "repair_outcome_unknown",
            "read this plan status on its origin node before attempting a new preview",
        ));
    }
    if body.fingerprint != entry.plan.fingerprint {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "repair_stale",
            "the supplied fingerprint does not select this cached preview",
        ));
    }
    if !entry.plan.watch_conflicts.is_empty() && !body.accept_watch_conflicts {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "watch_conflicts_unaccepted",
            "accept_watch_conflicts must acknowledge this fingerprinted conflict list",
        ));
    }
    state
        .jobs
        .identity_repairs
        .set_status(&plan_id, CachedStatus::Applying)
        .await;
    let outcome = state
        .jobs
        .apply_identity_repair(&entry.snapshot, &entry.plan)
        .await;
    match outcome {
        Ok(Some(IdentityRepairOutcome::Applied | IdentityRepairOutcome::AlreadyApplied)) => {
            state
                .jobs
                .identity_repairs
                .set_status(&plan_id, CachedStatus::Applied)
                .await;
        }
        Ok(Some(IdentityRepairOutcome::Stale)) => {
            state
                .jobs
                .identity_repairs
                .set_status(&plan_id, CachedStatus::Stale)
                .await;
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "repair_stale",
                "catalogue state changed after preview; create a fresh preview",
            ));
        }
        Ok(None) => {
            state
                .jobs
                .identity_repairs
                .set_status(&plan_id, CachedStatus::Ready)
                .await;
            return Err(ApiError::typed(
                StatusCode::CONFLICT,
                "repair_busy",
                "the library scan lease is held by other work",
            ));
        }
        Err(error) => {
            state
                .jobs
                .identity_repairs
                .set_status(&plan_id, CachedStatus::OutcomeUnknown)
                .await;
            tracing::error!(library_id, plan_id, error = %error, "identity repair outcome is unknown");
            return Err(ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "repair_outcome_unknown",
                "the apply result is uncertain; read this plan status on the origin node",
            ));
        }
    }
    let applied = state
        .jobs
        .identity_repairs
        .get(&plan_id, admin.id, library_id, &state.node_id)
        .await
        .map_err(cache_error)?;
    Ok(Json(state_json(&applied)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_identity_repair_ids_are_strict_positive_decimal_strings() {
        assert_eq!(
            parse_show_ids(vec!["9007199254740993".to_owned(), "2".to_owned()])
                .expect("large exact IDs"),
            vec![2, 9_007_199_254_740_993]
        );
        for values in [
            vec!["1".to_owned(), "1".to_owned()],
            vec!["01".to_owned(), "2".to_owned()],
            vec!["-1".to_owned(), "2".to_owned()],
        ] {
            assert!(parse_show_ids(values).is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn scan_identity_plan_cache_is_admin_node_and_expiry_bound() {
        use crate::job_manager::identity_repair::{IdentityRepairCache, PLAN_TTL};
        use plurx_core::store::IdentityRepairSnapshot;

        let cache = IdentityRepairCache::default();
        let snapshot = IdentityRepairSnapshot {
            library_id: 9,
            library_kind: "shows".to_owned(),
            library_anime: false,
            library_paths: r#"["/media"]"#.to_owned(),
            input_show_ids: vec![1, 2],
            items: Vec::new(),
            files: Vec::new(),
            watches: Vec::new(),
            directory_owner_ids: Vec::new(),
            directory_guard_rows: Vec::new(),
            dependency_rows: Vec::new(),
            blockers: Vec::new(),
        };
        let plan = plan_identity_repair(snapshot.clone()).expect("bounded blocked plan");
        let entry = cache
            .insert("node-a", 7, 9, snapshot, plan)
            .await
            .expect("cache plan");

        assert!(matches!(
            cache
                .get(&entry.plan_id, 8, 9, "node-b")
                .await
                .map_err(cache_error),
            Err(ApiError::NotFound("identity repair plan"))
        ));
        assert!(matches!(
            cache
                .get(&entry.plan_id, 7, 9, "node-b")
                .await
                .map_err(cache_error),
            Err(ApiError::TypedDetail {
                code: "repair_wrong_node",
                ..
            })
        ));

        tokio::time::advance(PLAN_TTL).await;
        assert!(matches!(
            cache
                .get(&entry.plan_id, 7, 9, "node-a")
                .await
                .map_err(cache_error),
            Err(ApiError::Typed {
                code: "repair_plan_expired",
                ..
            })
        ));
    }
}

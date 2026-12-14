//! Watch-state endpoints: progress reporting and watched/unwatched marks.
//! In Phase 4 these writes replicate across the cluster (ARCHITECTURE §2.2);
//! the handler shape is unchanged.

use axum::extract::{Path, State};
use axum::Json;
use serde::Deserialize;

use super::dto::WatchDto;
use super::error::ApiError;
use super::extract::AuthUser;
use crate::state::AppState;

#[derive(Deserialize)]
pub struct ProgressRequest {
    pub position_ms: i64,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    /// Unix seconds when an offline client observed this final state. Older
    /// states are ignored by the store instead of rewinding newer playback.
    #[serde(default)]
    pub recorded_at: Option<i64>,
    /// The delivery method the player is on (`direct_play` · `remux` ·
    /// `transcode`), used only to label `plurx_watched_seconds_total`. Any
    /// other value, or none, is `unknown`; it is never stored.
    #[serde(default)]
    pub method: Option<String>,
}

/// POST /api/v1/items/:id/progress — report playback position. Crossing 95%
/// auto-marks the item watched (handled in the store).
pub async fn progress(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(req): Json<ProgressRequest>,
) -> Result<Json<WatchDto>, ApiError> {
    Ok(Json(apply_progress(&state, user.id, id, req).await?.into()))
}

/// Native progress semantics shared by protocol adapters: item validation,
/// coalescing/offline ordering, activity, telemetry, Trakt and watched outbox.
pub(crate) async fn apply_progress(
    state: &AppState,
    user_id: i64,
    id: i64,
    req: ProgressRequest,
) -> Result<plurx_core::domain::WatchState, ApiError> {
    if state.store.get_item(id).await?.is_none() {
        return Err(ApiError::NotFound("item"));
    }
    let position = req.position_ms.max(0);
    // Read before writing, so "already watched" and "just became watched"
    // are distinguishable — otherwise every beat after the crossing would
    // re-notify. The same row is the cluster-wide previous beat the watched
    // seconds ledger credits from when another node wrote it.
    let durable_before = state.store.watch_state(user_id, id).await?;
    let (watch, reported_position_ms, reported_duration_ms) = if req.recorded_at.is_some() {
        // Imported/offline facts carry their own ordering clock and are rare,
        // semantically complete writes rather than an active player's beat.
        let watch = state
            .store
            .put_progress_at(user_id, id, position, req.duration_ms, req.recorded_at)
            .await?;
        (watch, watch.position_ms, watch.duration_ms)
    } else {
        let update = state
            .progress
            .put(user_id, id, position, req.duration_ms)
            .await?;
        if !update.committed {
            tracing::trace!(user_id = user_id, item_id = id, "coalesced progress beat");
        }
        (
            update.watch,
            update.reported_position_ms,
            update.reported_duration_ms,
        )
    };
    progress_effects(
        state,
        user_id,
        id,
        &req,
        durable_before,
        crate::progress::ProgressUpdate {
            watch,
            reported_position_ms,
            reported_duration_ms,
            committed: true,
        },
        None,
    )
    .await;
    Ok(watch)
}

/// Compatibility writes share native effects only after their admission/commit fence accepts them.
pub(crate) async fn apply_jellyfin_progress(
    state: &AppState,
    write: plurx_core::store::JellyfinProgressWrite,
    method: &str,
    direct_key: &crate::delivery::Key,
) -> Result<Option<plurx_core::domain::WatchState>, ApiError> {
    let user_id = write.provenance.scope.user_id;
    let id = write.item_id;
    if state.store.get_item(id).await?.is_none() {
        return Err(ApiError::NotFound("item"));
    }
    let before = state.store.watch_state(user_id, id).await?;
    let req = ProgressRequest {
        position_ms: write.position_ms,
        duration_ms: write.duration_ms,
        recorded_at: None,
        method: Some(method.into()),
    };
    let Some(update) = state.progress.put_jellyfin(write).await? else {
        return Ok(None);
    };
    let watch = update.watch;
    progress_effects(state, user_id, id, &req, before, update, Some(direct_key)).await;
    Ok(Some(watch))
}

async fn progress_effects(
    state: &AppState,
    user_id: i64,
    id: i64,
    req: &ProgressRequest,
    durable_before: Option<plurx_core::domain::WatchState>,
    update: crate::progress::ProgressUpdate,
    direct_key: Option<&crate::delivery::Key>,
) {
    let watch = update.watch;
    let reported_position_ms = update.reported_position_ms;
    let reported_duration_ms = update.reported_duration_ms;
    let position = req.position_ms.max(0);
    let was_watched = durable_before.as_ref().is_some_and(|w| w.watched);
    let applied = req.recorded_at.is_none_or(|at| at >= watch.updated_at);
    // This beat is also the heartbeat for a direct play (`crate::delivery`).
    // It is the only signal that reaches the server from a player which has
    // stopped fetching: a viewer who paused with the rest of the film already
    // buffered makes no further range requests, and without this would drop
    // off the activity page while still sitting in front of it. In-memory and
    // synchronous — a hash lookup, not a store read — because every open
    // player in the house arrives here every few seconds.
    if req.recorded_at.is_none() {
        if req.method.as_deref() != Some("transcode") {
            // The beat's position is also where this direct play or remux is
            // now; the Activity page shows it while it is fresh.
            if let Some(key) = direct_key {
                state.direct_plays.touch_key(key, Some(position));
            } else {
                state.direct_plays.touch_item(user_id, id, Some(position));
            }
            state.streams.note_position(user_id, id, position);
        }
        // And the play it belongs to stays one start attempt however long
        // the viewer is paused (C-08 M5 row 4).
        state
            .start_attempts
            .progress_beat(user_id, id, std::time::Instant::now());
        // The denominator for stalled seconds and bytes per watched minute
        // (C-08 M5). Live beats only: an offline replay's position did not
        // advance in front of this node.
        crate::telemetry::record_progress_beat(
            &state.watch_ledger,
            user_id,
            id,
            position,
            req.method.as_deref(),
            durable_before.as_ref(),
        );
    }
    // Feed the Trakt scrobbler (fire-and-forget; a beat every ~5s while the
    // player is open, and the watched flip triggers the scrobble stop).
    let pct = match reported_duration_ms.filter(|d| *d > 0) {
        Some(dur) => (reported_position_ms as f64 / dur as f64 * 100.0).clamp(0.0, 100.0),
        None => 0.0,
    };
    if applied {
        state.trakt.on_progress(user_id, id, pct, watch.watched);
    }
    // The store wrote any watch signal in the same statement as the
    // progress (`plurx_core::store::watch_signal`). A beat that crossed the
    // start threshold or finished the item is the one likely to have queued
    // one, so ask the drain to claim promptly; any other beat is left to its
    // local hint, because a wake is a replicated claim.
    let crossed_start = start_threshold_crossed(durable_before.as_ref(), &watch);
    if applied && (crossed_start || (watch.watched && !was_watched)) {
        state.watched.wake();
    }
}

/// Whether this write took the position from under the start threshold
/// (2 minutes, or 5% of a known runtime when earlier) to at or past it — the
/// moment a `started` signal is decided. Only a hint for waking the drain:
/// the store decides the signal itself.
fn start_threshold_crossed(
    before: Option<&plurx_core::domain::WatchState>,
    after: &plurx_core::domain::WatchState,
) -> bool {
    let threshold = after
        .duration_ms
        .filter(|duration| *duration > 0)
        .map_or(120_000, |duration| (duration / 20).min(120_000));
    let before = before.map_or(0, |state| state.position_ms);
    before < threshold && after.position_ms >= threshold
}

/// POST /api/v1/items/:id/scrobble — mark watched. On a show, season, or
/// folder this marks every episode underneath: the container is a name for its
/// children, and marking only the container would leave Next Up cheerfully
/// offering episode one of a series you just said you'd seen.
pub async fn scrobble(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let changed = apply_watched(&state, user.id, id, true).await?;
    Ok(Json(serde_json::json!({ "ok": true, "updated": changed })))
}

/// POST /api/v1/items/:id/unscrobble — mark unwatched (clears progress).
/// Cascades the same way `scrobble` does.
pub async fn unscrobble(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let changed = apply_watched(&state, user.id, id, false).await?;
    Ok(Json(serde_json::json!({ "ok": true, "updated": changed })))
}

/// Share cascading manual marks and their notification/sync side effects.
/// Binding revision fences are an additional compatibility ingress contract.
pub(crate) async fn apply_watched(
    state: &AppState,
    user_id: i64,
    id: i64,
    watched: bool,
) -> Result<usize, ApiError> {
    apply_watched_with_origin(state, user_id, id, watched, None).await
}

pub(crate) async fn apply_watched_with_origin(
    state: &AppState,
    user_id: i64,
    id: i64,
    watched: bool,
    origin: Option<&plurx_core::store::JellyfinPlayScope>,
) -> Result<usize, ApiError> {
    if state.store.get_item(id).await?.is_none() {
        return Err(ApiError::NotFound("item"));
    }
    let changed = state
        .store
        .set_watched_tree_with_origin(user_id, id, watched, origin)
        .await?;
    // The mark wrote its watch signals in the same statement; deliver them
    // promptly.
    if !changed.is_empty() {
        state.watched.wake();
    }
    state.trakt.request_sync();
    Ok(changed.len())
}

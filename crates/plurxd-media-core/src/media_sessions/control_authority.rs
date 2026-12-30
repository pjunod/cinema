use super::{
    classify_owner_loss, prepared_successor_route, read_media_session_route, same_media_route,
    unix_ms, OwnerLoss, RouteReadSite,
};
use crate::playback_control::ControlStateError;
use plurx_core::domain::MediaSessionRoute;
use plurx_core::error::StoreError;
use std::time::Duration;

/// How long one authority decision may spend reading the store.
const AUTHORITY_READ_BUDGET: Duration = Duration::from_secs(2);

/// Whether [`route`](MediaSessionRoute) is a prepared successor the viewer's
/// commit has already made the current generation of its playback: it carries
/// the server's prepared marker, and the playback pointer names this exact
/// session, owner and epoch. A staged successor is not one; the pointer still
/// names its predecessor.
///
/// Shared by the media and control planes, so that the session whose segments
/// are being served is the session that can be controlled.
pub(super) async fn committed_prepared_successor(
    store: &dyn plurx_core::store::Store,
    route: &MediaSessionRoute,
) -> Result<bool, StoreError> {
    if !prepared_successor_route(route) {
        return Ok(false);
    }
    Ok(store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await?
        .is_some_and(|current| same_media_route(&current, route)))
}

/// Whether `route` authorizes a control exchange now, or why it does not.
///
/// An unsettled publication handoff refuses control, except on a committed
/// prepared successor. Its predecessor keeps serving for a whole drain after
/// the commit, and longer when its end cannot be projected; the viewer is
/// watching the successor all that time, and a pause, a seek or the end of
/// playback has to reach it. The handoff itself stays unsettled: takeover,
/// delete, and the next preparation still wait for it.
pub async fn authorize_control_exchange(
    store: &dyn plurx_core::store::Store,
    route: &MediaSessionRoute,
    now_unix_ms: i64,
) -> Result<(), ControlStateError> {
    let read_deadline = tokio::time::Instant::now() + AUTHORITY_READ_BUDGET;
    authorize_control_exchange_by(store, route, now_unix_ms, read_deadline).await
}

async fn authorize_control_exchange_by(
    store: &dyn plurx_core::store::Store,
    route: &MediaSessionRoute,
    now_unix_ms: i64,
    read_deadline: tokio::time::Instant,
) -> Result<(), ControlStateError> {
    if route.lease_expires_at_ms <= now_unix_ms {
        return Err(classify_control_owner(route, now_unix_ms));
    }
    if route.publication_ready_at_ms == 0 {
        return Ok(());
    }
    let committed =
        tokio::time::timeout_at(read_deadline, committed_prepared_successor(store, route))
            .await
            .map_err(|_| ControlStateError::Unavailable)?
            .map_err(|_| ControlStateError::Unavailable)?;
    if committed {
        Ok(())
    } else {
        Err(classify_control_owner(route, now_unix_ms))
    }
}

/// Re-read the committed owner tuple immediately at the local mutation gate.
/// That read is the control operation's authority linearization point: a
/// terminal transition committed before it is observed; one committed after
/// it is ordered after this exchange and the local retirement gate prevents
/// the two process-local mutations from crossing.
pub(crate) async fn verify_control_authority(
    store: &dyn plurx_core::store::Store,
    session_id: &str,
    generation: &str,
    owner_node_id: &str,
    owner_epoch: u64,
) -> Result<(), ControlStateError> {
    // One budget for both reads: this runs inside the mutation gate.
    let read_deadline = tokio::time::Instant::now() + AUTHORITY_READ_BUDGET;
    let route = tokio::time::timeout_at(
        read_deadline,
        read_media_session_route(store, RouteReadSite::Control, session_id),
    )
    .await
    .map_err(|_| ControlStateError::Unavailable)?
    .map_err(|_| ControlStateError::Unavailable)?
    .ok_or(ControlStateError::SessionEnded)?;
    if route.incarnation_id != generation {
        return Err(ControlStateError::StaleGeneration);
    }
    if route.owner_node_id != owner_node_id
        || u64::try_from(route.owner_epoch).ok() != Some(owner_epoch)
    {
        return Err(ControlStateError::OwnerChanged);
    }
    if route.state != "active" {
        return Err(ControlStateError::SessionEnded);
    }
    // Both producers of an owner transition go through one classification, so
    // this plane cannot answer a route differently from the media plane —
    // which folds the publication fence and the expired lease into the same
    // `OwnerTransition` and then classifies both together.
    //
    // One reading of the clock decides the liveness test and the
    // classification, so an exchange cannot land on the far side of the lease
    // boundary between them.
    //
    // Answering "retry after 500 ms" forever, against an owner whose session
    // nothing can take over, is the defect the media plane had — and the
    // client believes this one, because all three reporters treat 425 as
    // retryable.
    authorize_control_exchange_by(store, &route, unix_ms(), read_deadline).await
}

/// The one rule every control gate uses, shared with the media plane so the
/// two planes cannot answer the same route differently.
pub fn classify_control_owner(
    route: &plurx_core::domain::MediaSessionRoute,
    now_unix_ms: i64,
) -> ControlStateError {
    match classify_owner_loss(route, now_unix_ms) {
        OwnerLoss::Transitioning(_) => ControlStateError::OwnerTransition,
        OwnerLoss::Unrecoverable(_) => ControlStateError::OwnerLost,
    }
}

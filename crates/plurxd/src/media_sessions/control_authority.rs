use super::{classify_owner_loss, read_media_session_route, unix_ms, OwnerLoss, RouteReadSite};
use crate::playback_control::ControlStateError;
use std::time::Duration;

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
    let route = tokio::time::timeout(
        Duration::from_secs(2),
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
    let now_unix_ms = unix_ms();
    if route.publication_ready_at_ms != 0 || route.lease_expires_at_ms <= now_unix_ms {
        // Answering "retry after 500 ms" forever, against an owner whose
        // session nothing can take over, is the defect the media plane had —
        // and the client believes this one, because all three reporters treat
        // 425 as retryable.
        return Err(classify_control_owner(&route, now_unix_ms));
    }
    Ok(())
}

/// The one rule every control gate uses, shared with the media plane so the
/// two planes cannot answer the same route differently.
pub(crate) fn classify_control_owner(
    route: &plurx_core::domain::MediaSessionRoute,
    now_unix_ms: i64,
) -> ControlStateError {
    match classify_owner_loss(route, now_unix_ms) {
        OwnerLoss::Transitioning(_) => ControlStateError::OwnerTransition,
        OwnerLoss::Unrecoverable(_) => ControlStateError::OwnerLost,
    }
}

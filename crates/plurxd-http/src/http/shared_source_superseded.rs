//! Settlement of a Source incarnation whose owner process is gone.
//!
//! A Source owner keeps an invocation's authority in its process: the
//! retained entry and the accepted-driver registry whose boot the custody
//! ledger routes to. When that process dies, nothing in the new process can
//! answer for the incarnation, yet its durable rows remain: a `held` binding
//! that counts against the grant's occupancy, its request, its media session
//! and an unsealed custody ledger. Without this module every End for it is
//! refused as retryable forever, and the binding never releases.
//!
//! The new process proves the old one is gone from durable facts only: the
//! binding's request names this node, the ledger routes to this node under a
//! registry boot, and the native directory owner or live membership now
//! publishes a different boot (the data-directory lock admits one process per node, and each boot
//! is one process lifetime). From that it may do exactly what the dead
//! process's End would have done, through the same guarded store writes:
//! seal the ledger, take real closure receipts from ingress drivers that are
//! still alive, record slots whose own boot is superseded as supersession
//! (never as a closure receipt), end the media session, release the binding.
//! Start, media and Register never come here and stay fail-closed.
//!
//! A process can also die between its claim and the owner assignment. That
//! claim dispatched nothing, so recovery only releases it. A request that no
//! member ever claimed has no row at all; the ingress settles its End by
//! fencing the request (`ingress::end_unadmitted`).
use super::*;
use crate::http::sharing_direct_wire::SourceDirectStart;
use plurx_core::sharing_source_sessions::SupersededSourceIncarnation;
use plurx_core::store::sharing_source_ingress_custody::{SourceCustodyWrite, SourceIngressRoute};
use std::time::{Duration, Instant};

const RECONCILE_BATCH: usize = 16;
const MAX_RECOVERY_DRAINS: usize = 8;

/// Dispatched incarnations this node routed under a superseded boot.
pub(super) async fn lookup(
    state: &crate::state::AppState,
    incarnation: Option<Uuid>,
    after: Option<Uuid>,
    limit: usize,
) -> Result<Vec<SupersededSourceIncarnation>, ApiError> {
    let members = state
        .cluster
        .source_members()
        .observe()
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    state
        .store
        .superseded_source_incarnations(
            &state.node_id,
            state.sharing.accepted_drivers.boot_id(),
            incarnation,
            after,
            &members,
            limit,
        )
        .await
        .map_err(|_| unavailable())
}

/// The one superseded incarnation a forwarded authority names, when every
/// signed identity field agrees with the durable rows. Never from a missing
/// entry alone: the wire must name this node and the exact dead boot.
pub(super) async fn forwarded(
    state: &crate::state::AppState,
    wire: &forwarding::ForwardAuthority,
) -> Option<SupersededSourceIncarnation> {
    if wire.owner_node_id != state.node_id
        || wire.dispatch_generation != 1
        || wire.expected_registry_boot == state.sharing.accepted_drivers.boot_id()
    {
        return None;
    }
    let found = lookup(state, Some(wire.incarnation_id), None, 1)
        .await
        .ok()?;
    let [found] = found.as_slice() else {
        return None;
    };
    let assignment = found.assignment();
    let binding = assignment.binding();
    let target = &wire.reference;
    (found.dead_boot() == wire.expected_registry_boot
        && found.credential_matches(&wire.credential_hash)
        && assignment.custody_identity() == wire.owner_identity
        && binding.principal() == &wire.principal
        && binding.request_id() == wire.request_id.to_string()
        && binding.request_fingerprint() == wire.request_fingerprint
        && binding.playback_id() == wire.playback_id
        && binding.source_server_id() == target.server_id
        && binding.catalogue_epoch() == target.catalogue_epoch
        && binding.library_id() == &target.library_id
        && binding.item_id() == &target.item_id
        && binding.file_id() == &target.file_id
        && binding.file_revision() == &target.revision)
        .then(|| found.clone())
}

/// Whether a forwarded authority names a released incarnation of this node,
/// in this boot or an older one, with every signed identity field exact.
pub(super) async fn forwarded_released(
    state: &crate::state::AppState,
    wire: &forwarding::ForwardAuthority,
) -> bool {
    let plurx_core::playback_principal::PlaybackPrincipal::Sharing {
        grant_id,
        viewer_key,
    } = &wire.principal
    else {
        return false;
    };
    let target = &wire.reference;
    let route = state
        .store
        .lookup_source_ingress_route(
            &wire.credential_hash,
            viewer_key.as_str(),
            &wire.request_id.to_string(),
            target.server_id,
            target.catalogue_epoch,
            target.library_id.as_str(),
            target.item_id.as_str(),
            target.file_id.as_str(),
            target.revision.as_str(),
        )
        .await;
    matches!(route, Ok(Some(route)) if route.released
        && wire.owner_node_id == state.node_id
        && route.owner_node_id == wire.owner_node_id
        && route.grant_id == *grant_id
        && route.incarnation_id == wire.incarnation_id
        && route.dispatch_generation == wire.dispatch_generation
        && route.registry_boot_id == wire.expected_registry_boot
        && route.request_fingerprint == wire.request_fingerprint
        && route.playback_id == wire.playback_id
        && route.owner_identity == wire.owner_identity)
}

/// The superseded incarnation an End or cleanup Status names, found the way
/// the ingress routes it: by credential, viewer, request and exact target.
async fn named(
    state: &crate::state::AppState,
    hash: &str,
    viewer: &str,
    input: &SourceStartInput,
) -> Option<(SupersededSourceIncarnation, bool)> {
    let route = route(state, hash, viewer, input).await?;
    if route.owner_node_id != state.node_id
        || route.dispatch_generation != 1
        || route.registry_boot_id == state.sharing.accepted_drivers.boot_id()
    {
        return None;
    }
    let found = lookup(state, Some(route.incarnation_id), None, 1)
        .await
        .ok()?;
    let [found] = found.as_slice() else {
        return None;
    };
    let assignment = found.assignment();
    (found.dead_boot() == route.registry_boot_id
        && assignment.custody_identity() == route.owner_identity
        && assignment.binding().request_fingerprint() == route.request_fingerprint
        && assignment.binding().playback_id() == route.playback_id)
        .then(|| (found.clone(), route.sealed))
}

/// The durable route this credential, viewer, request, target and recipe name.
async fn route(
    state: &crate::state::AppState,
    hash: &str,
    viewer: &str,
    input: &SourceStartInput,
) -> Option<SourceIngressRoute> {
    let target = &input.reference;
    let route = state
        .store
        .lookup_source_ingress_route(
            hash,
            viewer,
            &input.request_id.to_string(),
            target.server_id,
            target.catalogue_epoch,
            target.library_id.as_str(),
            target.item_id.as_str(),
            target.file_id.as_str(),
            target.revision.as_str(),
        )
        .await
        .ok()??;
    (route.request_fingerprint == ingress::fingerprint(input)
        || route.request_fingerprint == ingress::fingerprint_recipe(&input.canonical_recipe, false))
    .then_some(route)
}

/// What a released or superseded incarnation's receipt states as its published session and
/// control epoch, given what a durable row still says and what the End names.
fn durable_lineage(
    incarnation: Uuid,
    published: Option<(Uuid, i64)>,
    known: Option<&SourcePublishedLineage>,
) -> Result<Option<(Uuid, i64)>, SourceStartFailure> {
    let Some(known) = known else {
        return Ok(published);
    };
    let named = (known.session_id, known.control_epoch);
    if known.incarnation_id != incarnation || published.is_some_and(|row| row != named) {
        return Err(SourceStartFailure::Conflict);
    }
    Ok(Some(named))
}

/// The receipt of an incarnation whose binding is already released.
///
/// The release proved the ledger sealed, every slot closed and nothing left,
/// and a released binding never returns to held. That holds under every boot
/// of every member, so any of them answers from the binding alone: after the
/// owner's bounded cache dropped the entry, after the owner left, and after
/// maintenance deleted the request row that named the published lineage.
/// Without that row the incarnation, which only this Source mints, is what
/// the receiver's lineage is checked against, and the rest is echoed.
async fn released(
    state: &crate::state::AppState,
    hash: &str,
    viewer: &str,
    input: &SourceOperationInput,
) -> Result<Option<SourceEndReceipt>, ApiError> {
    let Some(route) = route(state, hash, viewer, &input.start)
        .await
        .filter(|route| route.released)
    else {
        return Ok(None);
    };
    if let Ok(principal) = plurx_core::playback_principal::PlaybackPrincipal::sharing(
        route.grant_id,
        &route.viewer_key,
    ) {
        // No later operation needs the candidate this node pinned.
        state
            .source_http_starts
            .forwarding
            .unpin_request(&principal, input.start.request_id);
    }
    let lineage = durable_lineage(
        route.incarnation_id,
        route.released_lineage(),
        input.known.as_ref(),
    )
    .map_err(SourceStartFailure::response)?;
    Ok(Some(SourceEndReceipt {
        reference: input.start.reference.clone(),
        request_id: input.start.request_id,
        incarnation_id: route.incarnation_id,
        session_id: lineage.map(|(session, _)| session),
        control_epoch: lineage.map(|(_, epoch)| epoch),
        state: "settled",
        confirmation_id: if route.dispatch_generation == 0 {
            never_dispatched_confirmation(route.incarnation_id)
        } else {
            dispatched_confirmation(&route.owner_identity)
        },
        settled: true,
    }))
}

/// One receipt per incarnation, the same on every replay. Derived, so an End
/// answered after a lost reply, or by another attempt, carries the same id.
pub(super) fn confirmation(
    assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
) -> Uuid {
    dispatched_confirmation(&assignment.custody_identity())
}

fn dispatched_confirmation(custody_identity: &str) -> Uuid {
    derived_confirmation(
        b"plurx.sharing-source-superseded-end.v1\0",
        custody_identity.as_bytes(),
    )
}

/// The same rule for a claim released before any owner was assigned.
pub(super) fn never_dispatched_confirmation(incarnation: Uuid) -> Uuid {
    derived_confirmation(
        b"plurx.sharing-source-never-dispatched-end.v1\0",
        incarnation.as_bytes(),
    )
}

/// The same rule for an End whose request was never admitted: the fence row's
/// incarnation is written once, so every replay on any member derives one id.
pub(super) fn unadmitted_confirmation(
    fence: &plurx_core::sharing_source_sessions::SourceBindingHandle,
) -> Uuid {
    derived_confirmation(
        b"plurx.sharing-source-unadmitted-end.v1\0",
        fence.incarnation_id().as_bytes(),
    )
}

fn derived_confirmation(domain: &[u8], identity: &[u8]) -> Uuid {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    hash.update(domain);
    hash.update(identity);
    let bytes: [u8; 32] = hash.finalize().into();
    let mut random = [0_u8; 16];
    random.copy_from_slice(&bytes[..16]);
    uuid::Builder::from_random_bytes(random).into_uuid()
}

#[derive(Debug, PartialEq, Eq)]
enum SettlementFailure {
    Pending,
    Store,
}

impl From<plurx_core::error::StoreError> for SettlementFailure {
    fn from(_: plurx_core::error::StoreError) -> Self {
        Self::Store
    }
}

/// Bring the dead incarnation to the state the guarded release accepts.
/// Background recovery leaves live ingress drivers alone. An explicit End
/// may use the same graceful drain as a live owner's End.
async fn settle(
    state: &crate::state::AppState,
    found: &SupersededSourceIncarnation,
    drain_deadline: Option<Instant>,
) -> Result<Uuid, SettlementFailure> {
    let assignment = found.assignment();
    if found.released() {
        return Ok(confirmation(assignment));
    }
    let incarnation = assignment.binding().incarnation_id().to_string();
    let route = state
        .store
        .media_session_route_by_incarnation(&incarnation)
        .await?;
    if route.as_ref().is_some_and(|route| {
        route.owner_epoch != 1
            || route.owner_node_id != assignment.owner_node_id()
            || route.principal != *assignment.binding().principal()
    }) {
        return Err(SettlementFailure::Pending);
    }
    // A child can start before route activation, and an ended route does
    // not attest to physical shutdown. Outside Linux and Windows, require
    // the exact direct response, which identifies delivery without a child.
    if !cfg!(any(target_os = "linux", windows))
        && !route.as_ref().is_some_and(|route| {
            serde_json::from_str::<SourceDirectStart>(&route.response_json)
                .is_ok_and(|start| start.session_id == route.session_id && start.validate().is_ok())
        })
    {
        return Err(SettlementFailure::Pending);
    }
    if !matches!(
        state.store.seal_source_ingress_custody(assignment).await?,
        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay
    ) {
        return Err(SettlementFailure::Pending);
    }
    let ledger = state
        .store
        .source_ingress_custody(assignment)
        .await?
        .ok_or(SettlementFailure::Pending)?;
    for slot in ledger.state.open().cloned().collect::<Vec<_>>() {
        // The Store refuses slots without a fresh replacement boot.
        state
            .store
            .supersede_source_ingress_custody(assignment, &slot)
            .await?;
    }
    let ledger = state
        .store
        .source_ingress_custody(assignment)
        .await?
        .ok_or(SettlementFailure::Pending)?;
    if !ledger.state.settled() {
        let deadline = drain_deadline.ok_or(SettlementFailure::Pending)?;
        ingress::retire_custody(state, assignment, deadline)
            .await
            .map_err(|_| SettlementFailure::Pending)?;
    }
    let outcome = match route {
        Some(route) => {
            let terminal = if route.state == "ended" {
                route
            } else {
                state
                    .store
                    .end_media_session_if_owner(&plurx_core::domain::MediaSessionEnd {
                        incarnation_id: route.incarnation_id,
                        session_id: route.session_id,
                        expected_owner_node_id: route.owner_node_id,
                        expected_owner_epoch: route.owner_epoch,
                        expected_lease_expires_at_ms: route.lease_expires_at_ms,
                        terminal_reason: "deleted".into(),
                        now_ms: crate::fragment_index_cluster::unix_ms(),
                    })
                    .await?
                    .ok_or(SettlementFailure::Pending)?
            };
            state
                .store
                .settle_source_terminal_worker(assignment, &terminal)
                .await
        }
        None => {
            state
                .store
                .settle_source_superseded_without_route(found)
                .await
        }
    }?;
    match outcome {
        plurx_core::sharing_source_sessions::SourceReleaseOutcome::Released
        | plurx_core::sharing_source_sessions::SourceReleaseOutcome::ExactReplay => {
            tracing::info!(
                target: "plurx::sharing",
                stage = "source_superseded.settled",
                incarnation_id = %assignment.binding().incarnation_id(),
                dead_boot = %found.dead_boot(),
                "Source incarnation of a superseded owner boot settled"
            );
            Ok(confirmation(assignment))
        }
        plurx_core::sharing_source_sessions::SourceReleaseOutcome::Refused => {
            Err(SettlementFailure::Pending)
        }
    }
}

/// End for an incarnation this process has no entry for: settle it when a
/// superseded boot of this node owned it, otherwise the original refusal.
pub(super) async fn end(
    state: &crate::state::AppState,
    headers: &SourceHeaders,
    hash: &str,
    viewer: &str,
    input: &SourceOperationInput,
    connection: Option<&crate::SharingConnectionCancellation>,
    missing: SourceStartFailure,
) -> Result<SourceEndReceipt, ApiError> {
    if let Some(receipt) = released(state, hash, viewer, input).await? {
        return Ok(receipt);
    }
    let Some((found, _)) = named(state, hash, viewer, &input.start).await else {
        // A Start this node was meant to own may never have reached it, or
        // its entry has left the bounded cache. The Store decides; it settles
        // nothing while any member holds a claim.
        if input.known.is_none() && missing == SourceStartFailure::Unresolved {
            let request = ingress::unadmitted_request(hash, viewer, &input.start);
            return ingress::settle_unadmitted(state, &request, &input.start.reference)
                .await
                .map_err(SourceStartFailure::response);
        }
        return Err(missing.response());
    };
    let published = known_lineage(&found, input.known.as_ref())?;
    let deadline = headers.deadline(Duration::from_secs(9));
    if !found.released() {
        let drivers = ingress::end_request_drivers(state, headers, connection);
        if ingress::assignment_end_uses_registered_driver(state, found.assignment(), &drivers)
            .await?
        {
            // That connection must send this response before it can drain.
            // Keep one bounded settlement task for the incarnation.
            start_drain(state, found, deadline);
            return Err(SourceStartFailure::Unresolved.response());
        }
    }
    let confirmation_id = settle(state, &found, Some(deadline))
        .await
        .map_err(|_| SourceStartFailure::Unresolved.response())?;
    Ok(SourceEndReceipt {
        reference: input.start.reference.clone(),
        request_id: input.start.request_id,
        incarnation_id: found.assignment().binding().incarnation_id(),
        session_id: published.map(|(session, _)| session),
        control_epoch: published.map(|(_, epoch)| epoch),
        state: "settled",
        confirmation_id,
        settled: true,
    })
}

fn start_drain(
    state: &crate::state::AppState,
    found: SupersededSourceIncarnation,
    deadline: Instant,
) {
    let incarnation = found.assignment().binding().incarnation_id();
    let mut drains = state
        .source_http_starts
        .superseded_drains
        .lock()
        .expect("superseded Source drains");
    drains.retain(|_, task| !task.is_finished());
    if drains.len() >= MAX_RECOVERY_DRAINS {
        return;
    }
    drains.entry(incarnation).or_insert_with(|| {
        let state = state.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                settle(&state, &found, Some(deadline)),
            )
            .await;
        })
    });
}

fn known_lineage(
    found: &SupersededSourceIncarnation,
    known: Option<&SourcePublishedLineage>,
) -> Result<Option<(Uuid, i64)>, ApiError> {
    // Only rows that are gone excuse a lineage they do not confirm.
    if known.is_some() && found.published().is_none() && !found.lineage_lost() {
        return Err(SourceStartFailure::Conflict.response());
    }
    durable_lineage(
        found.assignment().binding().incarnation_id(),
        found.published(),
        known,
    )
    .map_err(SourceStartFailure::response)
}

/// Cleanup-only Status for such an incarnation observes; it never settles.
pub(super) async fn status(
    state: &crate::state::AppState,
    hash: &str,
    viewer: &str,
    input: &SourceOperationInput,
    require_sealed: bool,
) -> Result<Option<serde_json::Value>, ApiError> {
    // Released implies sealed, so this satisfies `require_sealed`.
    if let Some(receipt) = released(state, hash, viewer, input).await? {
        let mut facts = serde_json::json!({
            "reference": receipt.reference,
            "request_id": receipt.request_id,
            "incarnation_id": receipt.incarnation_id,
            "state": receipt.state,
        });
        if let (Some(session), Some(epoch)) = (receipt.session_id, receipt.control_epoch) {
            facts["session_id"] = serde_json::json!(session);
            facts["control_epoch"] = serde_json::json!(epoch);
        }
        return Ok(Some(facts));
    }
    let Some((found, sealed)) = named(state, hash, viewer, &input.start).await else {
        return Ok(None);
    };
    if require_sealed && !sealed {
        return Ok(None);
    }
    let published = known_lineage(&found, input.known.as_ref())?;
    let mut facts = serde_json::json!({
        "reference": input.start.reference,
        "request_id": input.start.request_id,
        "incarnation_id": found.assignment().binding().incarnation_id(),
        "state": if found.released() { "settled" } else { "unresolved" },
    });
    if let Some((session, epoch)) = published {
        facts["session_id"] = serde_json::json!(session);
        facts["control_epoch"] = serde_json::json!(epoch);
    }
    Ok(Some(facts))
}

/// Acknowledge an actual ingress closure receipt against the durable ledger
/// of a superseded incarnation. The receipt is the ingress registry's own;
/// only the retained entry that used to verify the owner is gone.
pub(super) async fn acknowledge(
    state: &crate::state::AppState,
    found: &SupersededSourceIncarnation,
    registration: &plurx_core::sharing_ingress_custody::IngressRegistration,
    confirmation: &str,
) -> Result<SourceCustodyWrite, ApiError> {
    let outcome = state
        .store
        .acknowledge_source_ingress_custody(found.assignment(), registration, confirmation)
        .await
        .map_err(|_| unavailable())?;
    if matches!(
        outcome,
        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay
    ) && settle(state, found, None).await == Err(SettlementFailure::Store)
    {
        // The exact ACK is replayable if settlement failed after recording
        // this natural close. An eligible ledger can settle on that replay.
        return Err(unavailable());
    }
    Ok(outcome)
}

/// Recover at startup and when the applied view observes a new ingress
/// registry boot. An ordinary heartbeat with the same boots has no work.
pub(crate) async fn reconcile_loop(
    state: crate::state::AppState,
    shutdown: tokio_util::sync::CancellationToken,
) {
    if state.cluster.native_source_boot().is_some() {
        // The native boot stays fixed for the life of the directory lock.
        // Retry only a failed startup scan, since no membership event can wake it.
        loop {
            let recovered = tokio::select! {
                () = shutdown.cancelled() => return,
                result = reconcile_boots(&state) => result.is_ok(),
            };
            if recovered {
                return;
            }
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }
    let mut observed = None;
    loop {
        let Some(watch) = state.cluster.ingress_boot_watch() else {
            return;
        };
        if let Ok(boots) = state.cluster.local_source_ingress_boots().await {
            if observed.as_ref() != Some(&boots) {
                let result = tokio::select! {
                    () = shutdown.cancelled() => return,
                    result = reconcile_boots(&state) => result,
                };
                if result.is_ok() {
                    observed = Some(boots);
                }
            }
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = watch.changed() => {}
        }
    }
}

/// Release the claims no owner was assigned, then restore the request rows
/// that `lookup` needs. First, so that an assignment the dead process had
/// already sent, committing under a release, is still found by `lookup`.
/// False when a release met a Store fault and is worth another pass.
async fn recover_claims(state: &crate::state::AppState) -> Result<bool, ApiError> {
    use plurx_core::sharing_source_sessions::SourceReleaseOutcome;
    let boot = state.sharing.accepted_drivers.boot_id();
    let members = state
        .cluster
        .source_members()
        .observe()
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let claims = state
        .store
        .superseded_unassigned_source_claims(&state.node_id, boot, &members)
        .await
        .map_err(|_| unavailable())?;
    let mut complete = true;
    for claim in claims {
        match state.store.release_source_never_dispatched(&claim).await {
            Ok(SourceReleaseOutcome::Released) => tracing::info!(
                target: "plurx::sharing",
                stage = "source_superseded.unassigned_released",
                incarnation_id = %claim.incarnation_id(),
                "Source claim released: its process ended before assigning an owner"
            ),
            // Another member released it, or its assignment committed first.
            Ok(SourceReleaseOutcome::ExactReplay | SourceReleaseOutcome::Refused) => {}
            Err(_) => complete = false,
        }
    }
    state
        .store
        .restore_superseded_source_requests(&state.node_id, boot, &members)
        .await
        .map_err(|_| unavailable())?;
    Ok(complete)
}

async fn reconcile_boots(state: &crate::state::AppState) -> Result<(), ApiError> {
    let mut store_failed = !recover_claims(state).await?;
    let mut after = None;
    loop {
        let batch = lookup(state, None, after, RECONCILE_BATCH).await?;
        let more = batch.len() == RECONCILE_BATCH;
        for found in batch {
            after = Some(found.assignment().binding().incarnation_id());
            store_failed |= settle(state, &found, None).await == Err(SettlementFailure::Store);
        }
        if !more {
            // Retry Store faults on the next applied event. A live ingress
            // left pending is expected and does not reopen the same scan.
            return if store_failed {
                Err(unavailable())
            } else {
                Ok(())
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_source_released_lineage_checks_what_durable_rows_still_state() {
        let (incarnation, session) = (Uuid::new_v4(), Uuid::new_v4());
        let named = |incarnation_id, session_id, control_epoch| SourcePublishedLineage {
            incarnation_id,
            session_id,
            control_epoch,
        };
        let row = Some((session, 3));
        let exact = named(incarnation, session, 3);
        for published in [row, None] {
            assert_eq!(
                durable_lineage(incarnation, published, Some(&exact)).ok(),
                Some(row)
            );
            assert_eq!(
                durable_lineage(incarnation, published, None).ok(),
                Some(published)
            );
            // Only this Source mints an incarnation: another is never it.
            assert!(durable_lineage(
                incarnation,
                published,
                Some(&named(Uuid::new_v4(), session, 3))
            )
            .is_err());
        }
        for other in [
            named(incarnation, Uuid::new_v4(), 3),
            named(incarnation, session, 4),
        ] {
            assert!(durable_lineage(incarnation, row, Some(&other)).is_err());
        }
    }
}

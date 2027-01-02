//! Actual Source owner adapters. Transport observations never become factory authority.
use super::forwarding::{
    CustodyAction, CustodyReply, ForwardAuthority, ForwardCustody, ForwardIngress, ForwardRoute,
    FreshAuthority,
};
use super::*;
use plurx_core::{
    playback_principal::PlaybackPrincipal, sharing_ingress_custody::IngressRegistration,
    sharing_source_sessions::SourceDispatchAssignment,
    store::sharing_source_ingress_custody::SourceCustodyWrite,
};
use std::{sync::Arc, time::Instant};
#[derive(Clone)]
pub(super) struct LocalCustody {
    registration: IngressRegistration,
    obligation: crate::sharing_connection_custody::CapturedIngressObligation,
}
/// Coordinates only this retained principal's known registration operation.
/// Dropping its waiter releases scheduling custody, never a common ambiguous
/// reservation. Every wait inherits the caller's absolute request deadline.
#[derive(Default)]
pub(super) struct RegistrationGate(
    tokio::sync::Mutex<()>,
    #[cfg(test)] pub(super) std::sync::atomic::AtomicUsize,
);
impl RegistrationGate {
    pub(super) async fn acquire(
        &self,
        deadline: Instant,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, ApiError> {
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), self.0.lock())
            .await
            .map_err(|_| live_refusal_retry())
    }
}

async fn repair_local(
    state: &crate::state::AppState,
    entry: &SourceStartEntry,
    value: &SourceDispatchAssignment,
) -> Result<(), ApiError> {
    use futures_util::FutureExt;
    let entries = entry
        .local_custody
        .lock()
        .expect("actual local Source custody")
        .clone();
    for held in entries {
        let Some(receipt) = held.obligation.joined().now_or_never() else {
            continue;
        };
        let permit = state
            .sharing
            .accepted_drivers
            .reconcile_guard(&held.obligation)
            .await;
        #[cfg(test)]
        entry
            .registration_gate
            .1
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let result = state
            .store
            .acknowledge_source_ingress_custody(value, &held.registration, receipt.confirmation())
            .await
            .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.repair.ack_store", error_class = "store", "Source admission refused"); unavailable() })?;
        if matches!(
            result,
            SourceCustodyWrite::Applied
                | SourceCustodyWrite::ExactReplay
                | SourceCustodyWrite::ReconciledClosed
        ) {
            held.obligation
                .release_after_ack(&receipt)
                .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.repair.local_release", error_class = "refused", "Source admission refused"); unavailable() })?;
            if let Ok(permit) = permit {
                permit.complete();
            }
            entry
                .local_custody
                .lock()
                .expect("actual local Source custody")
                .retain(|row| row.registration != held.registration);
        }
    }
    Ok(())
}

fn input(path: &str, bytes: &[u8]) -> Result<SourceStartInput, ApiError> {
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["", "sharing", "v1", "items", item, "files", file, "sessions"] => {
            parse_start_request(bytes, item, file)
        }
        ["", "sharing", "v1", "items", item, "files", file, "sessions", request, action] => {
            match *action {
                "control" => Ok(parse_live_operation(bytes, item, file, request, true)?
                    .0
                    .start),
                "vod-status" => Ok(parse_live_operation(bytes, item, file, request, false)?
                    .0
                    .start),
                "resources" => Ok(parse_resource_request(bytes, item, file, request)?
                    .operation
                    .start),
                "direct" => Ok(direct::parse_direct_request(bytes, item, file, request)?
                    .0
                    .start),
                "status" | "end" => Ok(parse_operation_request(bytes, item, file, request)?.start),
                _ => Err(invalid()),
            }
        }
        _ => Err(invalid()),
    }
}
pub(super) fn fingerprint_recipe(recipe: &[u8], range: bool) -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    hash.update(if range {
        b"plurx.sharing-source-invocation.bounded-range.v1\0".as_slice()
    } else {
        b"plurx.sharing-source-invocation.v2\0".as_slice()
    });
    hash.update(recipe);
    format!("{:x}", hash.finalize())
}
pub(super) fn fingerprint(input: &SourceStartInput) -> String {
    fingerprint_recipe(
        &input.canonical_recipe,
        receiver_presentation::range_bound(input),
    )
}
pub(super) fn actual_assignment(entry: &SourceStartEntry) -> Option<SourceDispatchAssignment> {
    let stage = entry
        .task
        .stage
        .lock()
        .expect("actual Source invocation stage");
    match &*stage {
        SourceStartTaskStage::Assigned(value)
        | SourceStartTaskStage::Activating(value)
        | SourceStartTaskStage::InvokingFactory(value) => Some(value.clone()),
        SourceStartTaskStage::FactoryRefused(value) => Some(value.assignment().clone()),
        _ => None,
    }
}
fn retained(
    state: &crate::state::AppState,
    wire: &ForwardAuthority,
) -> Result<(Arc<SourceStartEntry>, SourceDispatchAssignment), ApiError> {
    let entries = state
        .source_http_starts
        .entries
        .lock()
        .expect("actual Source owners");
    let settled = state
        .source_http_starts
        .settled
        .lock()
        .expect("actual retained Source cleanup owners");
    for entry in entries.iter().chain(settled.iter()) {
        if entry.identity.request_id != wire.request_id
            || entry.identity.reference != wire.reference
            || !entry
                .authenticated_hashes
                .lock()
                .expect("actual owner hashes")
                .iter()
                .any(|hash| hash == &wire.credential_hash)
        {
            continue;
        }
        let Some(assignment) = actual_assignment(entry) else {
            continue;
        };
        if assignment.binding().principal() == &wire.principal
            && assignment.binding().incarnation_id() == wire.incarnation_id
            && assignment.binding().request_fingerprint() == wire.request_fingerprint
            && assignment.binding().playback_id() == wire.playback_id
            && assignment.owner_node_id() == wire.owner_node_id
            && assignment.dispatch_generation() == wire.dispatch_generation
            && assignment.custody_identity() == wire.owner_identity
            && wire.expected_registry_boot == state.sharing.accepted_drivers.boot_id()
        {
            return Ok((Arc::clone(entry), assignment));
        }
    }
    Err(unavailable())
}
fn authority(
    state: &crate::state::AppState,
    entry: &SourceStartEntry,
    value: &SourceDispatchAssignment,
    hash: &str,
) -> ForwardAuthority {
    ForwardAuthority {
        credential_hash: hash.to_owned(),
        principal: value.binding().principal().clone(),
        owner_node_id: value.owner_node_id().to_owned(),
        incarnation_id: value.binding().incarnation_id(),
        dispatch_generation: value.dispatch_generation(),
        expected_registry_boot: state.sharing.accepted_drivers.boot_id(),
        reference: entry.identity.reference.clone(),
        request_id: entry.identity.request_id,
        request_fingerprint: value.binding().request_fingerprint().to_owned(),
        playback_id: value.binding().playback_id().to_owned(),
        owner_identity: value.custody_identity(),
        cleanup_only: false,
    }
}
/// `stage_affirmed`: the receiver reads a refusal's `stage` (AC-7), so a
/// refusal before assignment names the Start task's stage.
pub(super) async fn assigned(
    state: &crate::state::AppState,
    entry: &Arc<SourceStartEntry>,
    deadline: Instant,
    stage_affirmed: bool,
) -> Result<SourceDispatchAssignment, ApiError> {
    let refused = |failure: SourceStartFailure| {
        let stage =
            stage_affirmed.then(|| entry.task.stage.lock().expect("Source start stage").name());
        failure.response_at(stage)
    };
    loop {
        let changed = entry.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        // A completed refusal is retained invocation evidence, not a dispatch
        // assignment or negative-admission proof. Preserve its typed response
        // before the caller can register a protected writer on this entry.
        if let Some(failure) = entry
            .result
            .lock()
            .expect("owned Source result")
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .copied()
        {
            return Err(refused(failure));
        }
        if let Some(value) = actual_assignment(entry) {
            return Ok(value);
        }
        // Completion can race the assignment observation. Match this final
        // snapshot too, so a newly observed refusal never becomes generic503.
        match entry.result.lock().expect("owned Source result").as_ref() {
            Some(Err(failure)) => return Err(refused(*failure)),
            Some(Ok(_)) => return Err(unavailable()),
            None => {}
        }
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), changed)
            .await
            .map_err(|_| live_refusal_retry())?;
        if state.sharing.accepted_drivers.boot_id().is_nil() {
            return Err(unavailable());
        }
    }
}
/// Select the immutable invocation recipe before route fingerprint matching.
/// This reads existing authority only; it never creates another start/claim.
pub(super) async fn receiver_effective_body(
    state: &crate::state::AppState,
    headers: &SourceHeaders,
    path: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, ApiError> {
    let input = input(path, bytes)?;
    let hash = source_credential_hash(headers)?;
    let viewer = viewer_hash(headers)?;
    // A retained local owner already holds the exact invocation recipe and
    // checks the receiver itself, so it needs no durable route read.
    if let Ok(entry) = state
        .source_http_starts
        .cleanup_entry(&hash, &viewer, &input)
    {
        let unassigned = matches!(
            *entry.result.lock().expect("Source HTTP outcome"),
            Some(Err(super::SourceStartFailure::RetargetUnassigned))
        );
        if !unassigned {
            let selected = entry.identity.recipe.clone();
            if receiver_presentation::recipe_uses_split(&selected)
                && !path.ends_with("/end")
                && !path.ends_with("/status")
            {
                current_reference(state, headers, &input.reference).await?;
                if !receiver_presentation::authenticated_receiver_split(headers) {
                    return Err(receiver_presentation::unavailable());
                }
            }
            return receiver_presentation::operation_body(path, bytes, &selected);
        }
    }
    let current = current_reference(state, headers, &input.reference).await;
    // A failed live proof must not become a cleanup-only lookup at the
    // remote owner. It could not answer a live request.
    let current = if path.ends_with("/status") && super::super::sharing::answer::affirmed(headers) {
        Ok(current?)
    } else {
        current
    };
    // Header interpretation follows the existing exact current grant check.
    let ready = current.is_ok() && receiver_presentation::authenticated_receiver_ready(headers);
    let dolby_vision =
        current.is_ok() && receiver_presentation::authenticated_receiver_dolby_vision(headers);
    let processed_upgrade =
        current.is_ok() && receiver_presentation::authenticated_receiver_processed_upgrade(headers);
    let split = current.is_ok() && receiver_presentation::authenticated_receiver_split(headers);
    let route = state
        .store
        .lookup_source_ingress_route(
            &hash,
            &viewer,
            &input.request_id.to_string(),
            input.reference.server_id,
            input.reference.catalogue_epoch,
            input.reference.library_id.as_str(),
            input.reference.item_id.as_str(),
            input.reference.file_id.as_str(),
            input.reference.revision.as_str(),
        )
        .await
        .map_err(|_| unavailable())?;
    let cleanup = path.ends_with("/end")
        || (path.ends_with("/status")
            && (current.is_err() || route.as_ref().is_some_and(|route| route.sealed)));
    let selected = if let Some(recipe) = state
        .source_http_starts
        .forwarding
        .pinned_recipe(&hash, &viewer, &input)?
    {
        recipe
    } else if let Some(route) = route {
        receiver_presentation::select_persisted_recipe(
            &input.canonical_recipe,
            &route.request_fingerprint,
            cleanup,
        )?
    } else {
        if !cleanup {
            current?;
        }
        receiver_presentation::normalize_wire_for_receiver(
            &input.canonical_recipe,
            ready,
            dolby_vision,
            processed_upgrade,
            split,
        )?
    };
    if !cleanup
        && (receiver_presentation::internal_range(&selected)? && !ready
            || receiver_presentation::recipe_uses_split(&selected) && !split)
    {
        return Err(receiver_presentation::unavailable());
    }
    receiver_presentation::operation_body(path, bytes, &selected)
}

fn names_no_lineage(path: &str, bytes: &[u8]) -> Result<bool, ApiError> {
    Ok(operation_input(path, bytes)?.known.is_none())
}

fn operation_input(path: &str, bytes: &[u8]) -> Result<SourceOperationInput, ApiError> {
    let parts: Vec<_> = path.split('/').collect();
    let ["", "sharing", "v1", "items", item, "files", file, "sessions", request, _] =
        parts.as_slice()
    else {
        return Err(invalid());
    };
    parse_operation_request(bytes, item, file, request)
}

/// Settle an End for a request this Source never admitted.
///
/// A receiver records that it dispatched a Start before the first byte leaves,
/// so it owes an End even when that Start never arrived, or was refused before
/// its claim by a process that has since restarted. No member holds anything
/// for such a request, and answering "unavailable" made the receiver repeat
/// the End forever. The Store records the request as released in the row a
/// claim would need: from then on no Start for it can ever be admitted, which
/// is what the receipt states. If a claim committed first, the End stays
/// retryable and its next attempt finds that claim's route.
pub(super) async fn end_unadmitted(
    state: &crate::state::AppState,
    headers: &SourceHeaders,
    path: &str,
    bytes: &[u8],
    deadline: Instant,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let input = operation_input(path, bytes)?;
    if input.known.is_some() {
        return Err(unavailable());
    }
    let request = unadmitted_request(
        &source_credential_hash(headers)?,
        &viewer_hash(headers)?,
        &input.start,
    );
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        settle_unadmitted(state, &request, &input.start.reference),
    )
    .await
    .map_err(|_| unavailable())?
    .map(|receipt| axum::Json(receipt).into_response())
    .map_err(|_| unavailable())
}

pub(super) fn unadmitted_request(
    credential_hash: &str,
    viewer: &str,
    start: &SourceStartInput,
) -> plurx_core::sharing_source_sessions::UnadmittedSourceRequest {
    let target = &start.reference;
    plurx_core::sharing_source_sessions::UnadmittedSourceRequest {
        credential_hash: credential_hash.to_owned(),
        viewer_key: viewer.to_owned(),
        request_id: start.request_id.to_string(),
        request_fingerprint: fingerprint(start),
        playback_id: start.session.playback_id.clone(),
        source_server_id: target.server_id,
        catalogue_epoch: target.catalogue_epoch,
        library_id: target.library_id.clone(),
        item_id: target.item_id.clone(),
        file_id: target.file_id.clone(),
        file_revision: target.revision.clone(),
    }
}

/// Fence the request in the Store and state that as its End's receipt. Every
/// member derives the same receipt from the one fence row. Unresolved while
/// any claim for the request exists: only that claim's owner settles it.
pub(super) async fn settle_unadmitted(
    state: &crate::state::AppState,
    request: &plurx_core::sharing_source_sessions::UnadmittedSourceRequest,
    reference: &SourcePlaybackTarget,
) -> Result<SourceEndReceipt, SourceStartFailure> {
    let request_id =
        Uuid::parse_str(&request.request_id).map_err(|_| SourceStartFailure::Unresolved)?;
    let fence = state
        .store
        .fence_unadmitted_source_request(request)
        .await
        .map_err(|_| SourceStartFailure::Unresolved)?
        .ok_or(SourceStartFailure::Unresolved)?;
    state
        .source_http_starts
        .forwarding
        .unpin_request(fence.principal(), request_id);
    tracing::info!(target: "plurx::sharing", stage = "source_unadmitted.settled", request_id = %request_id, "Source settled the End of a request it never admitted");
    Ok(SourceEndReceipt {
        reference: reference.clone(),
        request_id,
        incarnation_id: fence.incarnation_id(),
        session_id: None,
        control_epoch: None,
        state: "settled",
        confirmation_id: super::superseded::unadmitted_confirmation(&fence),
        settled: true,
    })
}

pub(super) async fn resolve_forward_route(
    state: &crate::state::AppState,
    headers: &SourceHeaders,
    path: &str,
    bytes: &[u8],
    connection: &crate::SharingConnectionCancellation,
    deadline: Instant,
) -> Result<ForwardRoute, ApiError> {
    let input = input(path, bytes)?;
    let hash = source_credential_hash(headers)?;
    let viewer = viewer_hash(headers)?;
    let ends_unpublished = path.ends_with("/end") && names_no_lineage(path, bytes)?;
    if let Ok(entry) = state
        .source_http_starts
        .cleanup_entry(&hash, &viewer, &input)
    {
        let unassigned_retarget = matches!(
            *entry.result.lock().expect("Source HTTP outcome"),
            Some(Err(SourceStartFailure::RetargetUnassigned))
        );
        // An affirmative no-claim result confers no ownership and leaves no
        // cleanup obligation here: every later operation, End included,
        // follows the durable route to the owner that did claim. So does the
        // End of a Start that failed here before it could claim, and a Status
        // that names a lineage this entry never published.
        let elsewhere = path.ends_with("/end")
            || (path.ends_with("/status") && !names_no_lineage(path, bytes)?);
        if !unassigned_retarget && !(elsewhere && entry.failed_before_claim()) {
            return Ok(ForwardRoute::Local);
        }
    }
    let target = &input.reference;
    if let Some(route) = state
        .store
        .lookup_source_ingress_route(
            &hash,
            &viewer,
            &input.request_id.to_string(),
            target.server_id,
            target.catalogue_epoch,
            target.library_id.as_str(),
            target.item_id.as_str(),
            target.file_id.as_str(),
            target.revision.as_str(),
        )
        .await
        .map_err(|_| unavailable())?
    {
        let cleanup_legacy = path.ends_with("/end")
            || (path.ends_with("/status")
                && (route.sealed || current_reference(state, headers, target).await.is_err()));
        if route.request_fingerprint != fingerprint(&input)
            && !(cleanup_legacy
                && route.request_fingerprint == fingerprint_recipe(&input.canonical_recipe, false))
        {
            return Err(SourceStartFailure::Conflict.response());
        }
        if route.owner_node_id == state.node_id {
            return Ok(ForwardRoute::Local);
        }
        // A released binding answers its cleanup on any member, so that never
        // depends on the owner still being here to ask.
        if route.released && cleanup_legacy {
            return Ok(ForwardRoute::Local);
        }
        let principal = PlaybackPrincipal::sharing(route.grant_id, &route.viewer_key)
            .map_err(|_| unavailable())?;
        if route.dispatch_generation == 0 {
            return Ok(ForwardRoute::Pending(Box::new(FreshAuthority {
                credential_hash: hash,
                principal,
                candidate_node_id: route.owner_node_id,
                expected_registry_boot: Some(route.registry_boot_id),
                reference: input.reference,
                request_id: input.request_id,
            })));
        }
        if route.dispatch_generation != 1 {
            return Err(unavailable());
        }
        let cleanup_only = path.ends_with("/end")
            || (path.ends_with("/status")
                && (route.sealed || current_reference(state, headers, target).await.is_err()));
        return Ok(ForwardRoute::Retained(Box::new(ForwardAuthority {
            credential_hash: hash,
            principal,
            owner_node_id: route.owner_node_id,
            incarnation_id: route.incarnation_id,
            dispatch_generation: 1,
            expected_registry_boot: route.registry_boot_id,
            reference: input.reference,
            request_id: input.request_id,
            request_fingerprint: route.request_fingerprint,
            playback_id: route.playback_id,
            owner_identity: route.owner_identity,
            cleanup_only,
        })));
    }
    if let Some((principal, node, boot)) =
        state.source_http_starts.forwarding.pending_cleanup_route(
            &hash,
            &viewer,
            input.request_id,
            target,
            &input.canonical_recipe,
        )
    {
        // The candidate process may still hold this Start, so its End goes
        // there first. This node holds no unfinished entry for it (above), and
        // a replaced boot never will again: both leave it to the Store.
        if ends_unpublished
            && (node == state.node_id
                || !state
                    .store
                    .source_copy_coordination_boot_capable(&node, boot)
                    .await
                    .map_err(|_| unavailable())?)
        {
            return Ok(ForwardRoute::Unadmitted);
        }
        if node == state.node_id {
            return Ok(ForwardRoute::Local);
        }
        return Ok(ForwardRoute::Pending(Box::new(FreshAuthority {
            credential_hash: hash,
            principal,
            candidate_node_id: node,
            expected_registry_boot: Some(boot),
            reference: input.reference,
            request_id: input.request_id,
        })));
    }
    // Before the current-file check: this End is owed even when the grant has
    // ended or the file has changed since. An End that names a published
    // lineage contradicts the missing row, so it is never settled from absence.
    if ends_unpublished {
        return Ok(ForwardRoute::Unadmitted);
    }
    // NULL/absent assignment never permits another candidate after dispatch.
    let (_, grant) = current_reference(state, headers, target).await?;
    let principal = PlaybackPrincipal::sharing(grant, &viewer).map_err(|_| unavailable())?;
    if let Some((node, boot)) = state.source_http_starts.forwarding.pending_candidate(
        &principal,
        input.request_id,
        target,
        &input.canonical_recipe,
    ) {
        if node == state.node_id {
            return Ok(ForwardRoute::Local);
        }
        let boot = boot.ok_or_else(unavailable)?;
        return Ok(ForwardRoute::Pending(Box::new(FreshAuthority {
            credential_hash: hash,
            principal,
            candidate_node_id: node,
            expected_registry_boot: Some(boot),
            reference: input.reference,
            request_id: input.request_id,
        })));
    }
    if !path.ends_with("/sessions") {
        return Err(unavailable());
    }
    let local = FreshAuthority {
        credential_hash: hash.clone(),
        principal: principal.clone(),
        candidate_node_id: state.node_id.clone(),
        expected_registry_boot: Some(state.sharing.accepted_drivers.boot_id()),
        reference: input.reference.clone(),
        request_id: input.request_id,
    };
    let (local, remote) = tokio::join!(
        source_forward_locality(state, &local, connection, deadline, true),
        forwarding::collect_fresh_location(
            state,
            &principal,
            &hash,
            &input.reference,
            input.request_id,
            deadline
        )
    );
    let local = local?.map(|located| OwnerCandidate {
        node_id: state.node_id.clone(),
        registry_boot_id: state.sharing.accepted_drivers.boot_id(),
        filesystem: located.filesystem,
    });
    let OwnerCandidate {
        node_id: node,
        registry_boot_id: boot,
        ..
    } = preferred_owner(local.into_iter().chain(remote?)).ok_or_else(unavailable)?;
    if node == state.node_id {
        return Ok(ForwardRoute::Local);
    }
    Ok(ForwardRoute::Fresh(Box::new(FreshAuthority {
        credential_hash: hash,
        principal,
        candidate_node_id: node,
        expected_registry_boot: Some(boot),
        reference: input.reference,
        request_id: input.request_id,
    })))
}
pub(super) async fn prepare_forward_start(
    state: &crate::state::AppState,
    wire: &FreshAuthority,
    bytes: &[u8],
    deadline: Instant,
    receiver_range: bool,
    stage_affirmed: bool,
) -> Result<ForwardAuthority, ApiError> {
    if wire.candidate_node_id != state.node_id
        || wire
            .expected_registry_boot
            .is_some_and(|boot| boot != state.sharing.accepted_drivers.boot_id())
    {
        return Err(unavailable());
    }
    let input = parse_start_request(
        bytes,
        wire.reference.item_id.as_str(),
        wire.reference.file_id.as_str(),
    )?;
    if input.reference != wire.reference || input.request_id != wire.request_id {
        return Err(invalid());
    }
    let headers = SourceHeaders::verified_fresh(
        wire.credential_hash.clone(),
        wire.principal.clone(),
        deadline,
    )
    .with_receiver_range(receiver_range);
    let (hash, grant) = current_reference(state, &headers, &input.reference).await?;
    if receiver_presentation::range_bound(&input) && !receiver_range {
        return Err(receiver_presentation::unavailable());
    }
    let viewer = viewer_hash(&headers)?;
    let (entry, new) = state
        .source_http_starts
        .register(grant, &viewer, &input, &hash)
        .map_err(SourceStartFailure::response)?;
    if new {
        entry.start_owned_task(Arc::new(state.clone()), headers, input, deadline);
    }
    let value = assigned(state, &entry, deadline, stage_affirmed).await?;
    let ledger = state
        .store
        .source_ingress_custody(&value)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    if ledger.state.source_routing().is_none() || ledger.state.is_sealed() {
        return Err(unavailable());
    }
    Ok(authority(state, &entry, &value, &hash))
}
pub(super) fn registration(ingress: &ForwardIngress) -> Result<IngressRegistration, ApiError> {
    Ok(IngressRegistration {
        node_id: ingress.node_id.clone(),
        boot_id: ingress.driver.boot_id,
        connection_id: ingress.driver.connection_id,
        driver_sequence: ingress.driver.driver_sequence,
        registration_sequence: ingress.registration_sequence.ok_or_else(unavailable)?,
        closed_confirmation: None,
    })
}
pub(super) async fn validate_retained_forward(
    state: &crate::state::AppState,
    wire: &ForwardAuthority,
    ingress: &ForwardIngress,
    path: &str,
    bytes: &[u8],
    deadline: Instant,
) -> Result<(), ApiError> {
    let cleanup = path.ends_with("/end") || (path.ends_with("/status") && wire.cleanup_only);
    let (entry, value) = match retained(state, wire) {
        Ok(retained) => retained,
        // Absent after a restart. End and cleanup-only Status alone may
        // reach the owner's handler, and only when the signed authority
        // names this node under the exact boot the durable ledger routes to,
        // and that boot is superseded or the binding is already released
        // (this process dropped its entry); the handler answers from those rows.
        Err(refused) => {
            if cleanup
                && (super::superseded::forwarded(state, wire).await.is_some()
                    || super::superseded::forwarded_released(state, wire).await)
            {
                let input = input(path, bytes)?;
                if input.reference != wire.reference || input.request_id != wire.request_id {
                    return Err(invalid());
                }
                return Ok(());
            }
            return Err(refused);
        }
    };
    let input = input(path, bytes)?;
    if input.reference != entry.identity.reference || input.request_id != entry.identity.request_id
    {
        return Err(invalid());
    }
    if path.ends_with("/end") || (path.ends_with("/status") && wire.cleanup_only) {
        if receiver_presentation::public_recipe_hash(&input.canonical_recipe)?
            != entry.identity.public_recipe_hash
        {
            return Err(invalid());
        }
        return Ok(());
    }
    if fingerprint(&input) != value.binding().request_fingerprint() {
        return Err(invalid());
    }
    if wire.cleanup_only {
        return Err(unavailable());
    }
    let headers = SourceHeaders::verified_fresh(
        wire.credential_hash.clone(),
        wire.principal.clone(),
        deadline,
    );
    current_reference(state, &headers, &wire.reference).await?;
    let start = path.ends_with("/sessions");
    #[cfg(test)]
    if start {
        state.source_http_starts.forwarded_start_pause.hold().await;
    }
    let ledger = state
        .store
        .source_ingress_custody(&value)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let reg = registration(ingress)?;
    // A Start whose work already failed finds its ledger sealed. It goes on
    // to the owner's Start handler, which cannot register on a sealed ledger
    // and answers with the failure itself, in a reply the ingress can verify.
    if start && ledger.state.is_sealed() {
        return Ok(());
    }
    if ledger.state.is_sealed() || !ledger.state.open().any(|slot| slot == &reg) {
        return Err(unavailable());
    }
    Ok(())
}
pub(super) async fn apply_forward_custody(
    state: &crate::state::AppState,
    wire: &ForwardAuthority,
    custody: &ForwardCustody,
    deadline: Instant,
) -> Result<CustodyReply, ApiError> {
    let retained_result = retained(state, wire);
    #[cfg(test)]
    if retained_result.is_err() {
        eprintln!("Source custody diagnostic stage=retained_authority");
    }
    if retained_result.is_err() {
        // An ingress whose upstream to a dead owner process closed still
        // holds an actual closure receipt. Its ACK settles the durable slot;
        // Register for a superseded boot stays refused.
        if let CustodyAction::Ack { receipt } = &custody.action {
            if let Some(found) = super::superseded::forwarded(state, wire).await {
                if !receipt.matches(&custody.ingress.driver) {
                    return Err(unavailable());
                }
                let reg = registration(&custody.ingress)?;
                return Ok(
                    match super::superseded::acknowledge(
                        state,
                        &found,
                        &reg,
                        receipt.confirmation(),
                    )
                    .await?
                    {
                        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay => {
                            CustodyReply::Acknowledged
                        }
                        SourceCustodyWrite::ReconciledClosed => CustodyReply::ReconciledClosed,
                        SourceCustodyWrite::Refused => CustodyReply::Unresolved,
                    },
                );
            }
        }
    }
    let (entry, value) = retained_result?;
    let reg = registration(&custody.ingress)?;
    let _registration = entry.registration_gate.acquire(deadline).await?;
    let result = match &custody.action {
        CustodyAction::Register => {
            let headers = SourceHeaders::verified_fresh(
                wire.credential_hash.clone(),
                wire.principal.clone(),
                deadline,
            );
            current_reference(state, &headers, &wire.reference).await?;
            let members = state
                .cluster
                .source_members()
                .observe()
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            state
                .store
                .register_source_ingress_custody(&value, &reg, &members)
                .await
        }
        CustodyAction::Ack { receipt } => {
            if !receipt.matches(&custody.ingress.driver) {
                return Err(unavailable());
            }
            state
                .store
                .acknowledge_source_ingress_custody(&value, &reg, receipt.confirmation())
                .await
        }
    }
    .map_err(|_| {
        #[cfg(test)]
        eprintln!("Source custody diagnostic stage=store_write");
        unavailable()
    })?;
    entry.changed.notify_waiters();
    Ok(match result {
        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay => {
            if matches!(custody.action, CustodyAction::Register) {
                CustodyReply::Registered
            } else {
                CustodyReply::Acknowledged
            }
        }
        SourceCustodyWrite::ReconciledClosed => CustodyReply::ReconciledClosed,
        SourceCustodyWrite::Refused => CustodyReply::Unresolved,
    })
}
pub(super) async fn execute_forward_unassigned_cleanup(
    state: &crate::state::AppState,
    wire: &FreshAuthority,
    ingress: &ForwardIngress,
    path: &str,
    bytes: &[u8],
    deadline: Instant,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if wire.candidate_node_id != state.node_id
        || wire.expected_registry_boot != Some(state.sharing.accepted_drivers.boot_id())
    {
        return Err(unavailable());
    }
    let input = input(path, bytes)?;
    let PlaybackPrincipal::Sharing { viewer_key, .. } = &wire.principal else {
        return Err(unavailable());
    };
    let entry = match state.source_http_starts.cleanup_entry(
        &wire.credential_hash,
        viewer_key.as_str(),
        &input,
    ) {
        Ok(entry) => entry,
        // The forwarded Start never reached this process, or left its cache.
        Err(SourceStartFailure::Unresolved)
            if path.ends_with("/end") && names_no_lineage(path, bytes)? =>
        {
            let request = unadmitted_request(&wire.credential_hash, viewer_key.as_str(), &input);
            return settle_unadmitted(state, &request, &input.reference)
                .await
                .map(|receipt| axum::Json(receipt).into_response())
                .map_err(SourceStartFailure::response);
        }
        Err(missing) => return Err(missing.response()),
    };
    if path.ends_with("/end") {
        let owner = entry.end(Arc::new(state.clone()));
        if end_uses_registered_driver(state, &entry, std::slice::from_ref(&ingress.driver)).await? {
            return Err(unavailable());
        }
        return owner
            .wait(deadline)
            .await
            .map(|receipt| axum::Json(receipt).into_response())
            .map_err(SourceStartFailure::response);
    }
    if !path.ends_with("/status") {
        return Err(unavailable());
    }
    // Actual retained invocation facts only; no reconstructed g1/playable envelope.
    Ok(
        axum::Json(
            serde_json::json!({"state":"unresolved","request_id":entry.identity.request_id}),
        )
        .into_response(),
    )
}

pub(super) async fn register_local(
    state: &crate::state::AppState,
    connection: &crate::SharingConnectionCancellation,
    entry: &Arc<SourceStartEntry>,
    value: &SourceDispatchAssignment,
    deadline: Instant,
) -> Result<(), ApiError> {
    let _registration = entry.registration_gate.acquire(deadline).await?;
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        register_local_locked(state, connection, entry, value),
    )
    .await
    .map_err(|_| live_refusal_retry())?
}

async fn register_local_locked(
    state: &crate::state::AppState,
    connection: &crate::SharingConnectionCancellation,
    entry: &Arc<SourceStartEntry>,
    value: &SourceDispatchAssignment,
) -> Result<(), ApiError> {
    repair_local(state, entry, value).await?;
    // Definite never-sent refusals occur before reserving an ordinal.
    let existing = state
        .store
        .source_ingress_custody(value)
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.ledger_store", error_class = "store", "Source admission refused"); unavailable() })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.snapshot_0", error_class = "absent", "Source admission refused"); unavailable() })?;
    if existing.state.is_sealed() {
        tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.ledger", error_class = "sealed", "Source admission refused");
        return Err(unavailable());
    }
    let members = state.cluster.source_members().observe()
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.members_store", error_class = "store", "Source admission refused"); unavailable() })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.snapshot_1", error_class = "absent", "Source admission refused"); unavailable() })?;
    let captured = state
        .sharing
        .accepted_drivers
        .capture(connection, &state.node_id)
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.capture", error_class = "refused", "Source admission refused"); unavailable() })?;
    let driver = captured.id().clone();
    let mut permit = state
        .sharing
        .accepted_drivers
        .registration_guard()
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.registration_permit", error_class = "refused", "Source admission refused"); unavailable() })?;
    let obligation = captured
        .prepare_obligation(
            &mut permit,
            "source",
            value.binding().incarnation_id(),
            &value.custody_identity(),
        )
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.prepare_obligation", error_class = "refused", "Source admission refused"); unavailable() })?;
    let reg = IngressRegistration {
        node_id: state.node_id.clone(),
        boot_id: driver.boot_id,
        connection_id: driver.connection_id,
        driver_sequence: driver.driver_sequence,
        registration_sequence: obligation.registration_sequence(),
        closed_confirmation: None,
    };
    if existing.state.open().any(|slot| slot == &reg) {
        permit.complete();
        return Ok(());
    }
    if entry
        .local_custody
        .lock()
        .expect("actual local custody")
        .len()
        >= 32
    {
        permit.complete();
        let _ = obligation.release_refused_registration();
        return Err(unavailable());
    }
    let (completed, completion) = tokio::sync::oneshot::channel::<()>();
    let ack_state = state.clone();
    let ack_assignment = value.clone();
    let ack_reg = reg.clone();
    let ack_obligation = obligation.clone();
    // Capture only the coordinator, never the entry: the accepted driver must
    // not retain a strong entry/monitor ownership cycle.
    let ack_gate = Arc::clone(&entry.registration_gate);
    let monitor = connection.monitor(async move {
        // Even physical closure cannot race a later Register send by this owner.
        // Cancellation drops the sender; ambiguity then requires guarded ACK fencing.
        let _ = completion.await;
        let receipt = ack_obligation.joined().await;
        let reconciliation = ack_state
            .sharing
            .accepted_drivers
            .reconcile_guard(&ack_obligation)
            .await;
        let ack_deadline = Instant::now() + std::time::Duration::from_secs(60);
        let future = async {
            let _registration = ack_gate.acquire(ack_deadline).await?;
            #[cfg(test)]
            ack_gate
                .1
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let result = ack_state
                .store
                .acknowledge_source_ingress_custody(
                    &ack_assignment,
                    &ack_reg,
                    receipt.confirmation(),
                )
                .await
                .map_err(|_| unavailable())?;
            if matches!(
                result,
                SourceCustodyWrite::Applied
                    | SourceCustodyWrite::ExactReplay
                    | SourceCustodyWrite::ReconciledClosed
            ) && ack_obligation.release_after_ack(&receipt).is_ok()
            {
                if let Ok(permit) = reconciliation {
                    permit.complete();
                }
            }
            Ok::<_, ApiError>(())
        };
        let _ = tokio::time::timeout_at(tokio::time::Instant::from_std(ack_deadline), future).await;
    });
    if monitor.is_err() {
        tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.monitor", error_class = "refused", "Source admission refused");
        permit.complete();
        let _ = obligation.release_refused_registration();
        return Err(unavailable());
    }
    entry
        .local_custody
        .lock()
        .expect("actual local custody")
        .push(LocalCustody {
            registration: reg.clone(),
            obligation: obligation.clone(),
        });
    #[cfg(test)]
    entry
        .registration_gate
        .1
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let result = state
        .store
        .register_source_ingress_custody(value, &reg, &members)
        .await;
    let _ = completed.send(());
    match result.map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.register_store", error_class = "store", "Source admission refused"); unavailable() })? {
        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay => {
            permit.complete();
            entry.changed.notify_waiters();
            Ok(())
        }
        SourceCustodyWrite::Refused | SourceCustodyWrite::ReconciledClosed => { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.register.register_result", error_class = "refused_or_closed", "Source admission refused"); Err(unavailable()) },
    }
}

/// Whether this assignment's ledger takes no more connections: its owner is
/// retiring, or has.
pub(super) async fn custody_sealed(
    state: &crate::state::AppState,
    value: &SourceDispatchAssignment,
) -> bool {
    matches!(
        state.store.source_ingress_custody(value).await,
        Ok(Some(ledger)) if ledger.state.is_sealed()
    )
}

pub(super) async fn retire_custody_with_mode(
    state: &crate::state::AppState,
    value: &SourceDispatchAssignment,
    deadline: Instant,
    mode: crate::sharing_connection_custody::DriverCloseMode,
) -> Result<(), ApiError> {
    use crate::sharing_connection_custody::{AcceptedDriverId, DriverCloseRequest};
    match state
        .store
        .seal_source_ingress_custody(value)
        .await
        .map_err(|_| unavailable())?
    {
        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay => {}
        SourceCustodyWrite::Refused | SourceCustodyWrite::ReconciledClosed => {
            return Err(unavailable());
        }
    }
    let ledger = state
        .store
        .source_ingress_custody(value)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    use futures_util::{stream::FuturesUnordered, StreamExt};
    let mut closures = FuturesUnordered::new();
    for slot in ledger.state.open().cloned() {
        closures.push(async move {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(305_000);
            if left == 0 {
                return Err(unavailable());
            }
            let request = DriverCloseRequest {
                driver: AcceptedDriverId {
                    boot_id: slot.boot_id,
                    connection_id: slot.connection_id,
                    driver_sequence: slot.driver_sequence,
                },
                registration_sequence: slot.registration_sequence,
                principal_kind: "source".into(),
                incarnation_id: value.binding().incarnation_id(),
                owner_identity: value.custody_identity(),
                expected_owner_epoch: value.dispatch_generation(),
                mode,
                deadline_unix_ms: crate::state::clock_ms()
                    + i64::try_from(left).map_err(|_| unavailable())?,
            };
            let close = async {
                if slot.node_id == state.node_id {
                    state
                        .sharing
                        .accepted_drivers
                        .close(value.owner_node_id(), &request)
                        .await
                        .map_err(|_| {
                            #[cfg(test)]
                            eprintln!(
                                "Source retirement actual close refused local={}",
                                slot.node_id == state.node_id
                            );
                            unavailable()
                        })
                } else {
                    state
                        .media_sessions
                        .close_sharing_ingress(&slot.node_id, &request)
                        .await
                        .map_err(|_error| {
                            #[cfg(test)]
                            eprintln!("Source retirement remote driver close refused: {_error:?}");
                            unavailable()
                        })
                }
            };
            let receipt = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), close)
                .await
                .map_err(|_| unavailable())??;
            if !receipt.matches(&request.driver) {
                return Err(unavailable());
            }
            Ok((slot, receipt))
        });
    }
    // Poll every bounded close exchange under the same inherited deadline.
    // One unreachable ingress cannot prevent the other actual drivers from
    // receiving their drain/revoke signal. No independently spawned work.
    let mut closed = Vec::new();
    let mut failed = false;
    while let Some(outcome) = closures.next().await {
        match outcome {
            Ok(receipt) => closed.push(receipt),
            Err(_) => failed = true,
        }
    }
    // Serialize ledger acknowledgements after actual closure aggregation so
    // this fanout cannot create optimistic CAS contention against itself.
    for (slot, receipt) in closed {
        let ack = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            state
                .store
                .acknowledge_source_ingress_custody(value, &slot, receipt.confirmation()),
        )
        .await;
        if !matches!(
            ack,
            Ok(Ok(SourceCustodyWrite::Applied
                | SourceCustodyWrite::ExactReplay
                | SourceCustodyWrite::ReconciledClosed))
        ) {
            failed = true;
        }
    }
    // A connection-owned natural-close monitor can commit its exact receipt
    // while this owner's close exchange or acknowledgement is in flight.
    // Those exchange errors do not invalidate an already committed receipt;
    // only this exact assignment's sealed ledger decides settlement below.
    #[cfg(test)]
    if failed {
        eprintln!(
            "Source retirement close/ack exchange raced or refused; checking exact sealed ledger"
        );
    }
    #[cfg(not(test))]
    let _ = failed;
    let ledger = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        state.store.source_ingress_custody(value),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?
    .ok_or_else(unavailable)?;
    #[cfg(test)]
    eprintln!(
        "Source retirement exact ledger sealed={} settled={} open={}",
        ledger.state.is_sealed(),
        ledger.state.settled(),
        ledger.state.open().count()
    );
    if !ledger.state.is_sealed() || !ledger.state.settled() {
        return Err(unavailable());
    }
    Ok(())
}

pub(super) async fn retire_custody(
    state: &crate::state::AppState,
    value: &SourceDispatchAssignment,
    deadline: Instant,
) -> Result<(), ApiError> {
    retire_custody_with_mode(
        state,
        value,
        deadline,
        crate::sharing_connection_custody::DriverCloseMode::Drain,
    )
    .await
}

pub(super) fn end_request_drivers(
    state: &crate::state::AppState,
    headers: &SourceHeaders,
    connection: Option<&crate::SharingConnectionCancellation>,
) -> Vec<crate::sharing_connection_custody::AcceptedDriverId> {
    let mut drivers = Vec::with_capacity(2);
    if let Some(ingress) = headers.forwarded_ingress() {
        drivers.push(ingress.driver.clone());
    }
    if let Some(captured) = connection.and_then(|connection| {
        state
            .sharing
            .accepted_drivers
            .capture(connection, &state.node_id)
            .ok()
    }) {
        drivers.push(captured.id().clone());
    }
    drivers
}

pub(super) async fn end_uses_registered_driver(
    state: &crate::state::AppState,
    entry: &SourceStartEntry,
    drivers: &[crate::sharing_connection_custody::AcceptedDriverId],
) -> Result<bool, ApiError> {
    let Some(value) = actual_assignment(entry) else {
        return Ok(false);
    };
    assignment_end_uses_registered_driver(state, &value, drivers).await
}

pub(super) async fn assignment_end_uses_registered_driver(
    state: &crate::state::AppState,
    value: &SourceDispatchAssignment,
    drivers: &[crate::sharing_connection_custody::AcceptedDriverId],
) -> Result<bool, ApiError> {
    if drivers.is_empty() {
        return Ok(false);
    }
    let ledger = state
        .store
        .source_ingress_custody(value)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let same_driver = ledger.state.open().any(|slot| {
        drivers.iter().any(|driver| {
            slot.boot_id == driver.boot_id
                && slot.connection_id == driver.connection_id
                && slot.driver_sequence == driver.driver_sequence
        })
    });
    Ok(same_driver)
}

/// Why the current ingress admission did not allow a publication. A store
/// that could not answer, or a membership not yet observed, passes and is
/// answered as a retry; an admission that is not there is a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PublicationRefusal(pub(super) crate::transcode::source_actor::RefusalPersistence);
impl PublicationRefusal {
    pub(super) fn live_answer(self, headers: &HeaderMap) -> ApiError {
        if !self.is_transient() && super::super::sharing::answer::affirmed(headers) {
            ApiError::typed(StatusCode::GONE, "session_ended", "Shared playback ended")
        } else {
            self.into()
        }
    }
    pub(super) fn is_transient(self) -> bool {
        self.0 == crate::transcode::source_actor::RefusalPersistence::Transient
    }
}
impl From<PublicationRefusal> for ApiError {
    fn from(refusal: PublicationRefusal) -> Self {
        if refusal.is_transient() {
            super::live_refusal_retry()
        } else {
            unavailable()
        }
    }
}

pub(super) async fn publication_allowed(
    state: &crate::state::AppState,
    value: &SourceDispatchAssignment,
) -> Result<(), PublicationRefusal> {
    use crate::transcode::source_actor::RefusalPersistence::{Terminal, Transient};
    let members = state.cluster.source_members().observe()
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.publish.members_store", error_class = "store", "Source admission refused"); PublicationRefusal(Transient) })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.publish.snapshot_0", error_class = "absent", "Source admission refused"); PublicationRefusal(Transient) })?;
    state
        .store
        .prepare_source_ingress_admission(value, state.sharing.accepted_drivers.boot_id(), &members)
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.publish.admission_store", error_class = "store", "Source admission refused"); PublicationRefusal(Transient) })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_ingress.publish.snapshot_1", error_class = "absent", "Source admission refused"); PublicationRefusal(Terminal) })?;
    Ok(())
}

fn placement_credit(
    pool: &Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    Arc::clone(pool)
        .try_acquire_owned()
        .map_err(|_| super::forwarding::saturated())
}
static PLACEMENT_IO: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(32)));

/// Where a candidate owner reads the file from, by the filesystem type of
/// the path it just stated. A Source owner reads the original once and sends
/// it on; on a node that reaches the file over a network mount every byte
/// crosses the network twice, so a node with the file on a local filesystem
/// owns first. Network and userspace (FUSE) filesystems count as network, by
/// the same `statfs` classification the subtitle ride-along uses. A platform
/// that classification does not cover reports network.
///
/// The order is the ranking: `Local` sorts before `Network`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(super) enum SourceFilesystem {
    Local,
    Network,
}

impl SourceFilesystem {
    /// No reads and no source lease: one `statfs` on the path the scanner
    /// identity check has just stated, off the async runtime because a hung
    /// network mount can block it.
    async fn of(path: std::path::PathBuf) -> Self {
        match tokio::task::spawn_blocking(move || {
            crate::subtitle_ride_along::local_filesystem(&path)
        })
        .await
        {
            Ok(Ok(_)) => Self::Local,
            Ok(Err(_)) | Err(_) => Self::Network,
        }
    }
}

/// A candidate's proof that it holds the exact file now, and how it reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocatedSource {
    pub(super) size: i64,
    pub(super) mtime: i64,
    pub(super) filesystem: SourceFilesystem,
}

/// A node that may own a fresh Source start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OwnerCandidate {
    pub(super) node_id: String,
    pub(super) registry_boot_id: Uuid,
    pub(super) filesystem: SourceFilesystem,
}

/// The one ranking for fresh Source owners, used by the ingress and by the
/// locate collector alike: a local filesystem first, then the lowest node ID
/// so that equal candidates still agree on one owner.
pub(super) fn preferred_owner(
    candidates: impl IntoIterator<Item = OwnerCandidate>,
) -> Option<OwnerCandidate> {
    candidates.into_iter().min_by(|left, right| {
        (left.filesystem, &left.node_id).cmp(&(right.filesystem, &right.node_id))
    })
}

/// A live designation keeps the file's Source work on its node: any other
/// node reports itself unavailable, whatever its filesystem, so ranking never
/// moves a designated owner.
fn designation_admits(designated_owner: Option<&str>, node_id: &str) -> bool {
    designated_owner.is_none_or(|owner| owner == node_id)
}

/// Whether this node may take a Start now. The file's designated owner is the
/// only candidate there is, so it waits out a brief loss of its own quorum
/// authority, for no longer than running sessions are kept through one. Any
/// other node says no at once, so that the rest can answer.
async fn admits_media(
    cluster: &crate::cluster::Cluster,
    designated: bool,
    deadline: Instant,
) -> bool {
    if !designated {
        return cluster.admitting_new_media().await;
    }
    let grace = Instant::now() + crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    cluster
        .admitting_new_media_before(tokio::time::Instant::from_std(deadline.min(grace)))
        .await
}

/// Every answer other than a location costs a Start one candidate, and losing
/// them all refuses it. Each names its own gate here, once.
fn not_a_candidate(state: &crate::state::AppState, wire: &FreshAuthority, gate: &'static str) {
    tracing::info!(target: "plurx::sharing", gate, node_id = %state.node_id, file_id = %wire.reference.file_id.as_str(), request_id = %wire.request_id, "Source candidate withheld");
}

/// Read-only locality observation. The actual accepted driver owns the existing
/// scanner-identity inspection even when the request waiter disconnects.
pub(super) async fn source_forward_locality(
    state: &crate::state::AppState,
    wire: &FreshAuthority,
    connection: &crate::SharingConnectionCancellation,
    deadline: Instant,
    observe_filesystem: bool,
) -> Result<Option<LocatedSource>, ApiError> {
    if wire.candidate_node_id != state.node_id
        || wire
            .expected_registry_boot
            .is_some_and(|boot| boot != state.sharing.accepted_drivers.boot_id())
    {
        not_a_candidate(state, wire, "boot");
        return Err(unavailable());
    }
    let headers = SourceHeaders::verified_fresh(
        wire.credential_hash.clone(),
        wire.principal.clone(),
        deadline,
    );
    current_reference(state, &headers, &wire.reference)
        .await
        .inspect_err(|_| not_a_candidate(state, wire, "current_reference"))?;
    state
        .cluster
        .source_members()
        .observe()
        .await
        .map_err(|_| {
            not_a_candidate(state, wire, "member_observation");
            unavailable()
        })?
        .ok_or_else(|| {
            not_a_candidate(state, wire, "member_floor");
            unavailable()
        })?;
    if !state
        .store
        .source_copy_coordination_capable(&state.node_id)
        .await
        .map_err(|_| {
            not_a_candidate(state, wire, "copy_coordination_read");
            unavailable()
        })?
    {
        not_a_candidate(state, wire, "copy_coordination");
        return Ok(None);
    }
    let designated_owner = state
        .store
        .source_copy_designated_owner(
            wire.reference.server_id,
            wire.reference.catalogue_epoch,
            &wire.reference.file_id,
            &wire.reference.revision,
        )
        .await
        .map_err(|_| {
            not_a_candidate(state, wire, "designation_read");
            unavailable()
        })?;
    if !designation_admits(designated_owner.as_deref(), &state.node_id) {
        tracing::info!(target: "plurx::sharing", gate = "designated_elsewhere", node_id = %state.node_id, designated_owner = ?designated_owner, file_id = %wire.reference.file_id.as_str(), request_id = %wire.request_id, "Source candidate withheld");
        return Ok(None);
    }
    if !admits_media(
        &state.cluster,
        designated_owner.as_deref() == Some(state.node_id.as_str()),
        deadline,
    )
    .await
    {
        not_a_candidate(state, wire, "not_admitting_media");
        return Ok(None);
    }
    let file_id = wire
        .reference
        .file_id
        .as_str()
        .parse::<i64>()
        .map_err(|_| unavailable())?;
    let snapshot = state
        .store
        .playback_planning_snapshot(file_id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .map_err(|_| {
            not_a_candidate(state, wire, "file_read");
            unavailable()
        })?
        .ok_or_else(|| {
            not_a_candidate(state, wire, "file_missing");
            unavailable()
        })?;
    let file = snapshot.file;
    let size = file.size;
    let mtime = file.mtime;
    let permit = placement_credit(&PLACEMENT_IO)
        .inspect_err(|_| not_a_candidate(state, wire, "placement_capacity"))?;
    let (result, reply) = tokio::sync::oneshot::channel();
    connection
        .monitor(async move {
            let filesystem = match crate::fragment_index_cluster::inspect_source(&file).await {
                Ok(_) if observe_filesystem => Some(SourceFilesystem::of(file.path.clone()).await),
                Ok(_) => Some(SourceFilesystem::Network),
                Err(_) => None,
            };
            let _ = result.send(filesystem);
            drop(permit);
        })
        .map_err(|_| unavailable())?;
    let filesystem = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), reply)
        .await
        .map_err(|_| {
            not_a_candidate(state, wire, "file_inspection_deadline");
            live_refusal_retry()
        })?
        .map_err(|_| {
            not_a_candidate(state, wire, "file_inspection_stopped");
            unavailable()
        })?;
    let Some(filesystem) = filesystem else {
        not_a_candidate(state, wire, "file_inspection");
        return Ok(None);
    };
    current_reference(state, &headers, &wire.reference)
        .await
        .inspect_err(|_| not_a_candidate(state, wire, "current_reference_after_inspection"))?;
    Ok(Some(LocatedSource {
        size,
        mtime,
        filesystem,
    }))
}

#[cfg(test)]
mod owner_ranking_tests {
    use super::*;

    fn candidate(node_id: &str, filesystem: SourceFilesystem) -> OwnerCandidate {
        OwnerCandidate {
            node_id: node_id.to_owned(),
            registry_boot_id: Uuid::new_v4(),
            filesystem,
        }
    }

    /// The node holding the disk reads it once and sends it once; a node
    /// that reaches the same file over a network mount would carry every byte
    /// over the network twice. A lower node ID no longer outranks the disk.
    #[test]
    fn a_local_filesystem_outranks_a_lower_node_id_on_a_network_mount() {
        let network = candidate("1-network", SourceFilesystem::Network);
        let local = candidate("9-local", SourceFilesystem::Local);
        for candidates in [
            vec![network.clone(), local.clone()],
            vec![local.clone(), network.clone()],
        ] {
            assert_eq!(preferred_owner(candidates), Some(local.clone()));
        }
    }

    /// Candidates that read the file the same way still agree on one owner,
    /// the lowest node ID, whatever order their replies arrived in.
    #[test]
    fn candidates_of_one_filesystem_class_keep_the_lowest_node_id() {
        for filesystem in [SourceFilesystem::Local, SourceFilesystem::Network] {
            let low = candidate("3-low", filesystem);
            let high = candidate("7-high", filesystem);
            assert_eq!(
                preferred_owner([high.clone(), low.clone()]),
                Some(low.clone())
            );
            assert_eq!(preferred_owner([low.clone(), high]), Some(low));
        }
        assert_eq!(preferred_owner(Vec::new()), None);
    }

    /// A designation the store will not retire keeps the route on its node
    /// even when that node reads over the network: every other node, local
    /// disk or not, reports itself unavailable before it is ranked.
    #[test]
    fn a_live_designation_on_a_network_node_keeps_the_route_there() {
        let designated = candidate("7-designated-network", SourceFilesystem::Network);
        let local = candidate("1-local", SourceFilesystem::Local);
        let reporting = [local.clone(), designated.clone()]
            .into_iter()
            .filter(|node| designation_admits(Some(&designated.node_id), &node.node_id));
        assert_eq!(preferred_owner(reporting), Some(designated.clone()));
        // With no live designation both report, and the local disk owns.
        let reporting = [local.clone(), designated]
            .into_iter()
            .filter(|node| designation_admits(None, &node.node_id));
        assert_eq!(preferred_owner(reporting), Some(local));
    }

    /// The class is a closed wire word, and an older peer's reply without it
    /// still parses (ranked as network by the collector).
    #[test]
    fn the_filesystem_class_is_a_closed_wire_word() {
        assert_eq!(
            serde_json::to_string(&SourceFilesystem::Local).expect("encode"),
            "\"local\""
        );
        assert_eq!(
            serde_json::from_str::<SourceFilesystem>("\"network\"").expect("decode"),
            SourceFilesystem::Network
        );
        assert!(serde_json::from_str::<SourceFilesystem>("\"fast\"").is_err());
    }
}

#[cfg(test)]
mod registration_coordination_tests {
    use super::*;
    use futures_util::FutureExt;

    /// This pins registration scheduling and the existing ambiguity fence;
    /// constructed driver identities do not claim a physical closure receipt.
    #[tokio::test]
    async fn sharing_source_known_registration_overlap_waits_but_unknown_reservation_stays_fenced()
    {
        let registry = crate::sharing_connection_custody::AcceptedDriverRegistry::default();
        let first_connection = crate::SharingConnectionCancellation::new();
        let second_connection = crate::SharingConnectionCancellation::new();
        let third_connection = crate::SharingConnectionCancellation::new();
        let first = registry
            .capture(&first_connection, "owner")
            .expect("first driver");
        let second = registry
            .capture(&second_connection, "owner")
            .expect("second driver");
        let third = registry
            .capture(&third_connection, "owner")
            .expect("third driver");
        let incarnation = Uuid::new_v4();
        let identity = "a".repeat(64);
        let gate = RegistrationGate::default();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let first_guard = gate.acquire(deadline).await.expect("first operation");
        let mut first_permit = registry.registration_guard().await.expect("first permit");
        first
            .prepare_obligation(&mut first_permit, "source", incarnation, &identity)
            .expect("known registration in flight");
        let next = async {
            let _guard = gate.acquire(deadline).await.expect("queued operation");
            let mut permit = registry.registration_guard().await.expect("second permit");
            let obligation = second
                .prepare_obligation(&mut permit, "source", incarnation, &identity)
                .expect("definite predecessor registration completed");
            // Dropping this unresolved permit intentionally models a cancelled
            // or uncertain Register, not a successful durable registration.
            (obligation, permit)
        };
        tokio::pin!(next);
        assert!(
            next.as_mut().now_or_never().is_none(),
            "overlap waits instead of touching the common pending fence"
        );
        assert!(
            gate.acquire(Instant::now()).await.is_err(),
            "an expired caller cannot wait indefinitely"
        );
        first_permit.complete();
        drop(first_guard);
        let (unknown, unknown_permit) = next.await;
        drop(unknown_permit);
        let _next_guard = gate
            .acquire(deadline)
            .await
            .expect("scheduler custody released");
        let mut third_permit = registry.registration_guard().await.expect("third permit");
        assert!(
            third
                .prepare_obligation(&mut third_permit, "source", incarnation, &identity)
                .is_err(),
            "owner scheduling cannot clear an unknown registration"
        );
        // A separate principal remains independent despite the exact pending
        // reservation. No global lock is held through registration work.
        let unrelated_gate = RegistrationGate::default();
        let _unrelated = unrelated_gate
            .acquire(deadline)
            .await
            .expect("independent principal");
        let mut unrelated_permit = registry
            .registration_guard()
            .await
            .expect("independent permit");
        third
            .prepare_obligation(&mut unrelated_permit, "source", Uuid::new_v4(), &identity)
            .expect("unrelated registration proceeds");
        unrelated_permit.complete();
        // Only explicit reconciliation of the exact pending reservation can
        // release it. No physical-close ACK is manufactured by this test.
        assert!(registry.reconcile_guard(&unknown).await.is_ok());
    }
}

#[cfg(test)]
mod placement_credit_tests {
    use super::*;
    use axum::{http::header, response::IntoResponse};

    #[test]
    fn full_placement_pool_answers_429_with_retry_after() {
        let pool = Arc::new(tokio::sync::Semaphore::new(1));
        let _held = placement_credit(&pool).expect("first credit");
        let response = placement_credit(&pool)
            .expect_err("pool is full")
            .into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    }
}

//! A distinct audit for the private planning namespace-extinction command.
//! Audit JSON is validated as history, re-deriving the proof from the owner
//! rows it names; it is never accepted as a live physical close proof.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use crate::resource_custody::planning_exit::{previous_init_exited, registration_rank};

fn request_body(
    obligation: Uuid,
    graph: Uuid,
    owner: Uuid,
    witness: Uuid,
    closing_owner: Uuid,
    prior_operation: Uuid,
    prior_sequence: i64,
) -> serde_json::Value {
    serde_json::json!({
        "obligation": obligation, "graph": graph, "owner": owner,
        "witness": witness, "closing_owner": closing_owner,
        "prior_operation": prior_operation, "prior_sequence": prior_sequence,
    })
}

/// The immutable request fingerprint, keyed by exit kind so planning and
/// rolling-copy closes can never be confused in history.
fn request_fingerprint(
    kind: &v2::PlanningNamespaceExitKind,
    body: serde_json::Value,
) -> serde_json::Value {
    match kind {
        v2::PlanningNamespaceExitKind::PlanningPidNamespaceExtinctV1 => {
            serde_json::json!({ "close_previous_planning_v1": body })
        }
        v2::PlanningNamespaceExitKind::RollingCopyPidNamespaceExtinctV1 => {
            serde_json::json!({ "close_previous_rolling_copy_v1": body })
        }
    }
}

/// The scratch member reached its terminal state: retired, closed and empty,
/// with no bootstrap directory in flight.
pub(in crate::resource_custody) fn scratch_retired_closed(
    state: &v2::scratch::bootstrap::ScratchStateV3,
) -> bool {
    state.asset.lifecycle == v2::scratch::ScratchLifecycleV1::RetiredClosed
        && state.asset.directory.is_none()
        && state.asset.totals == v2::scratch::AssetTotalsV1::default()
        && state.bootstrap.phase == v2::scratch::bootstrap::BootstrapPhase::Closed
        && state.bootstrap.current.is_none()
        && state.bootstrap.parent.is_none()
        && state.bootstrap.possible_child.is_none()
        && !state.bootstrap.retained_parent_synced
}

#[cfg(target_os = "linux")]
fn rolling_copy_scratch_state<'a>(
    manifest: &'a v2::Manifest,
    members: &'a [TypedMemberRecord],
) -> Result<
    (
        v2::Id,
        &'a v2::scratch::bootstrap::ScratchPlanV3,
        &'a v2::scratch::bootstrap::ScratchStateV3,
    ),
    CustodyError,
> {
    let (member, plan) =
        v2::scratch::bootstrap::rolling_copy_scratch(manifest).ok_or_else(codec::invalid)?;
    let state = members
        .iter()
        .find(|record| record.envelope.planned.member_id() == member.uuid())
        .and_then(|record| match &record.envelope.observed {
            Some(v2::Observed::ScratchAssetsV3 { state }) => Some(state),
            _ => None,
        })
        .ok_or_else(codec::invalid)?;
    Ok((member, plan, state))
}

/// Rebuild the scratch member from its original journal operations, not from
/// the envelope projection, and require the terminal empty state.
#[cfg(target_os = "linux")]
fn require_retired_scratch(
    connection: &Connection,
    obligation: Uuid,
    graph: Uuid,
    manifest: &v2::Manifest,
    members: &[TypedMemberRecord],
) -> Result<(), CustodyError> {
    let (member, plan, state) = rolling_copy_scratch_state(manifest, members)?;
    let fold =
        scratch::bootstrap::restore(connection, obligation, graph, member, plan, Some(state))?;
    let closed = fold.state();
    if closed != *state || !scratch_retired_closed(&closed) || !fold.files().is_empty() {
        return Err(codec::invalid());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn fingerprint(
    claim: &crate::resource_custody::planning_exit::Claim,
    proof: &crate::resource_custody::recovery::PositivePreviousNamespaceExtinction,
) -> serde_json::Value {
    request_fingerprint(
        &claim.kind,
        request_body(
            claim.obligation,
            claim.graph,
            proof.owner_id(),
            proof.witness_owner_id(),
            proof.closing_owner_id(),
            claim.prior_operation,
            claim.prior_sequence,
        ),
    )
}

pub(super) fn validate_audit(
    connection: &Connection,
    obligation: Uuid,
    manifest: &v2::Manifest,
    audit: &v2::PlanningNamespaceExit,
) -> Result<(), CustodyError> {
    v2::validate_planning_namespace_exit(manifest, audit)?;
    if audit.kind == v2::PlanningNamespaceExitKind::RollingCopyPidNamespaceExtinctV1 {
        // The close re-derived the scratch fold before committing; history
        // keeps that terminal envelope beside the closed members.
        let (member, _) =
            v2::scratch::bootstrap::rolling_copy_scratch(manifest).ok_or_else(codec::invalid)?;
        let json: String = connection.query_row(
            "SELECT identity_json FROM members WHERE obligation_id=?1 AND member_id=?2",
            params![obligation.as_bytes(), member.uuid().as_bytes()],
            |row| row.get(0),
        )?;
        let envelope: v2::Envelope = codec::decode(&json)?;
        if !matches!(&envelope.observed,
            Some(v2::Observed::ScratchAssetsV3 { state }) if scratch_retired_closed(state))
        {
            return Err(codec::invalid());
        }
    }
    let old = super::direct_exit::owner_for_audit(connection, audit.owner_id.uuid())?;
    let witness = super::direct_exit::owner_for_audit(connection, audit.witness_owner_id.uuid())?;
    let closing = super::direct_exit::owner_for_audit(connection, audit.closing_owner_id.uuid())?;
    let old_rank = registration_rank(connection, old.owner_id)?;
    let witness_rank = registration_rank(connection, witness.owner_id)?;
    let closing_rank = registration_rank(connection, closing.owner_id)?;
    if !previous_init_exited(&old, &witness)
        || old_rank >= witness_rank
        || witness_rank > closing_rank
        || old.owner_id == closing.owner_id
        || old.node_id != closing.node_id
        || old.cluster_id != closing.cluster_id
    {
        return Err(codec::invalid());
    }
    validate_final_operation(
        connection,
        obligation,
        audit.prior_operation_id.uuid(),
        manifest.graph_id.uuid(),
        audit.prior_sequence,
        audit.prior_phase,
        None,
    )?;
    let (operation, graph, sequence, phase, trial) = obligation_tail(connection, obligation)?;
    if operation != audit.operation_id.uuid()
        || graph != manifest.graph_id.uuid()
        || sequence <= audit.prior_sequence
        || phase != Phase::Settled
        || trial.is_some()
    {
        return Err(codec::invalid());
    }
    // The close's immutable request fingerprint must describe this exact
    // original head and witness. Edited audit fields cannot match history.
    let expected = request_fingerprint(
        &audit.kind,
        request_body(
            obligation,
            graph,
            old.owner_id,
            witness.owner_id,
            closing.owner_id,
            audit.prior_operation_id.uuid(),
            audit.prior_sequence,
        ),
    );
    let fingerprint = hex::encode(Sha256::digest(
        serde_json::to_vec(&expected).map_err(|_| codec::invalid())?,
    ));
    let recorded: String = connection.query_row(
        "SELECT request_json FROM operations WHERE operation_id=?1",
        [operation.as_bytes()],
        |row| row.get(0),
    )?;
    if codec::decode::<String>(&recorded)? != fingerprint {
        return Err(codec::invalid());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn close(
    tx: &Transaction<'_>,
    witness: &storage::Witness,
    current: Uuid,
    operation: Uuid,
    claim: &crate::resource_custody::planning_exit::Claim,
    proof: &crate::resource_custody::recovery::PositivePreviousNamespaceExtinction,
) -> Result<DiskResult, CustodyError> {
    let recovered = snapshot(tx, witness)?;
    let current_owner = load_owner(tx, current, witness)?;
    let record = recovered
        .obligations
        .iter()
        .find(|record| record.obligation_id == claim.obligation)
        .ok_or_else(codec::invalid)?;
    let (last, graph, sequence, phase, trial) = obligation_tail(tx, claim.obligation)?;
    if last != claim.prior_operation
        || graph != claim.graph
        || sequence != claim.prior_sequence
        || phase == Phase::Settled
        || trial.is_some()
        || proof.closing_owner_id() != current
        || !proof.matches(tx, &recovered, &current_owner, record.owner_id)
        || recovered
            .recovered_r_holders
            .iter()
            .any(|holder| holder.obligation_id == claim.obligation)
        || recovered
            .recovered_s_holders
            .iter()
            .any(|holder| holder.obligation_id == claim.obligation)
    {
        return Err(codec::invalid());
    }
    let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
        return Err(codec::invalid());
    };
    if claim.kind == v2::PlanningNamespaceExitKind::RollingCopyPidNamespaceExtinctV1 {
        let old_owner = recovered
            .owners
            .iter()
            .find(|owner| owner.owner_id == record.owner_id)
            .ok_or_else(codec::invalid)?;
        if recovered
            .retained_assets
            .iter()
            .any(|asset| asset.obligation_id == claim.obligation)
            || crate::resource_custody::recovery::rolling_copy_local_output(
                manifest,
                old_owner,
                record.graph_id,
                recovered.installation_id,
            )
            .is_none()
        {
            return Err(codec::invalid());
        }
        require_retired_scratch(tx, claim.obligation, graph, manifest, members)?;
    }
    let audit = v2::PlanningNamespaceExit {
        version: 1,
        kind: claim.kind.clone(),
        owner_id: manifest.owner_id,
        graph_id: manifest.graph_id,
        operation_id: v2::Id::new(operation)?,
        closing_owner_id: v2::Id::new(current)?,
        witness_owner_id: v2::Id::new(proof.witness_owner_id())?,
        prior_operation_id: v2::Id::new(last)?,
        prior_sequence: sequence,
        prior_phase: phase,
    };
    v2::validate_planning_namespace_exit(manifest, &audit)?;
    let encoded = codec::encode(&audit)?;
    let next = next_sequence(tx)?;
    let closed = tx.execute(
        "UPDATE members SET phase='closed',proof_json=?2 WHERE obligation_id=?1",
        params![claim.obligation.as_bytes(), encoded],
    )?;
    if tx.execute("UPDATE obligations SET phase='settled',sequence=?2,last_operation_id=?3,hold_reason=NULL,settlement_json=?4 WHERE obligation_id=?1 AND sequence=?5 AND last_operation_id=?6",
        params![claim.obligation.as_bytes(), next, operation.as_bytes(), encoded, claim.prior_sequence, claim.prior_operation.as_bytes()])? != 1
        || closed != members.len()
    {
        return Err(codec::invalid());
    }
    Ok(DiskResult::Changed(CommitAck {
        operation_id: operation,
        obligation_id: claim.obligation,
        graph_id: graph,
        sequence: next,
        phase: Phase::Settled,
    }))
}

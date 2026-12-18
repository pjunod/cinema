//! A distinct audit for the private planning namespace-extinction command.
//! Audit JSON is validated as history, re-deriving the proof from the owner
//! rows it names; it is never accepted as a live physical close proof.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use crate::resource_custody::planning_exit::{recycled_init_namespace, registration_rank};

fn request_fingerprint(
    obligation: Uuid,
    graph: Uuid,
    owner: Uuid,
    witness: Uuid,
    closing_owner: Uuid,
    prior_operation: Uuid,
    prior_sequence: i64,
) -> serde_json::Value {
    serde_json::json!({"close_previous_planning_v1": {
        "obligation": obligation, "graph": graph, "owner": owner,
        "witness": witness, "closing_owner": closing_owner,
        "prior_operation": prior_operation, "prior_sequence": prior_sequence,
    }})
}

#[cfg(target_os = "linux")]
pub(super) fn fingerprint(
    claim: &crate::resource_custody::planning_exit::Claim,
    proof: &crate::resource_custody::recovery::PositivePreviousNamespaceExtinction,
) -> serde_json::Value {
    request_fingerprint(
        claim.obligation,
        claim.graph,
        proof.owner_id(),
        proof.witness_owner_id(),
        proof.closing_owner_id(),
        claim.prior_operation,
        claim.prior_sequence,
    )
}

pub(super) fn validate_audit(
    connection: &Connection,
    obligation: Uuid,
    manifest: &v2::Manifest,
    audit: &v2::PlanningNamespaceExit,
) -> Result<(), CustodyError> {
    v2::validate_planning_namespace_exit(manifest, audit)?;
    let old = super::direct_exit::owner_for_audit(connection, audit.owner_id.uuid())?;
    let witness = super::direct_exit::owner_for_audit(connection, audit.witness_owner_id.uuid())?;
    let closing = super::direct_exit::owner_for_audit(connection, audit.closing_owner_id.uuid())?;
    let old_rank = registration_rank(connection, old.owner_id)?;
    let witness_rank = registration_rank(connection, witness.owner_id)?;
    let closing_rank = registration_rank(connection, closing.owner_id)?;
    if !recycled_init_namespace(&old, &witness)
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
        obligation,
        graph,
        old.owner_id,
        witness.owner_id,
        closing.owner_id,
        audit.prior_operation_id.uuid(),
        audit.prior_sequence,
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
    let audit = v2::PlanningNamespaceExit {
        version: 1,
        kind: v2::PlanningNamespaceExitKind::PlanningPidNamespaceExtinctV1,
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

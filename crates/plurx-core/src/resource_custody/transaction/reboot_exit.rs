//! Journal half of the boot-ended disposal of retained S output.
//! Audit JSON is validated as history, re-deriving the proof from the owner
//! rows it names; it is never accepted as a live physical close proof.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use crate::resource_custody::planning_exit::{earlier_boot_of_same_node, registration_rank};

fn request_fingerprint(
    obligation: Uuid,
    graph: Uuid,
    owner: Uuid,
    closing_owner: Uuid,
    prior_operation: Uuid,
    prior_sequence: i64,
) -> serde_json::Value {
    serde_json::json!({"close_retained_boot_ended_v1": {
        "obligation": obligation, "graph": graph, "owner": owner,
        "closing_owner": closing_owner,
        "prior_operation": prior_operation, "prior_sequence": prior_sequence,
    }})
}

#[cfg(target_os = "linux")]
pub(super) fn fingerprint(
    claim: &crate::resource_custody::reboot_exit::Claim,
    proof: &crate::resource_custody::recovery::PositivePreviousBootEnd,
) -> serde_json::Value {
    request_fingerprint(
        claim.obligation,
        claim.graph,
        proof.owner_id(),
        proof.closing_owner_id(),
        claim.prior_operation,
        claim.prior_sequence,
    )
}

/// Only a V2 retained S row (one V3 scratch member) may carry this settlement.
fn retained_v2_row(connection: &Connection, obligation: Uuid) -> Result<(), CustodyError> {
    let custody_json: String = connection.query_row(
        "SELECT custody_json FROM retained_asset_owners WHERE obligation_id=?1",
        [obligation.as_bytes()],
        |row| row.get(0),
    )?;
    match v2::decode_retained_assets(&custody_json)? {
        v2::RetainedAssetsDocument::V2(custody)
            if custody.target_obligation_id.uuid() == obligation =>
        {
            Ok(())
        }
        _ => Err(codec::invalid()),
    }
}

pub(super) fn validate_audit(
    connection: &Connection,
    obligation: Uuid,
    manifest: &v2::Manifest,
    audit: &v2::RetainedBootEnded,
) -> Result<(), CustodyError> {
    v2::validate_retained_boot_ended(manifest, audit)?;
    retained_v2_row(connection, obligation)?;
    let old = super::direct_exit::owner_for_audit(connection, audit.owner_id.uuid())?;
    let closing = super::direct_exit::owner_for_audit(connection, audit.closing_owner_id.uuid())?;
    if !earlier_boot_of_same_node(&old, &closing)
        || registration_rank(connection, old.owner_id)?
            >= registration_rank(connection, closing.owner_id)?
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
    let expected = request_fingerprint(
        obligation,
        graph,
        old.owner_id,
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
    claim: &crate::resource_custody::reboot_exit::Claim,
    proof: &crate::resource_custody::recovery::PositivePreviousBootEnd,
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
        || !matches!(phase, Phase::Sealed | Phase::UnknownHeld)
        || trial.is_some()
        || proof.closing_owner_id() != current
        || !proof.matches(&recovered, &current_owner, record.owner_id)
        || recovered
            .recovered_s_holders
            .iter()
            .any(|holder| holder.obligation_id == claim.obligation)
    {
        return Err(codec::invalid());
    }
    retained_v2_row(tx, claim.obligation)?;
    let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
        return Err(codec::invalid());
    };
    let [v2::MemberPlan::ScratchAssetsV3 { slot, .. }] = manifest.members.as_slice() else {
        return Err(codec::invalid());
    };
    let audit = v2::RetainedBootEnded {
        version: 1,
        kind: v2::RetainedBootEndedKind::RetainedSBootEndedV1,
        owner_id: manifest.owner_id,
        graph_id: manifest.graph_id,
        member_id: slot.member_id,
        operation_id: v2::Id::new(operation)?,
        closing_owner_id: v2::Id::new(current)?,
        prior_operation_id: v2::Id::new(last)?,
        prior_sequence: sequence,
        prior_phase: phase,
    };
    v2::validate_retained_boot_ended(manifest, &audit)?;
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

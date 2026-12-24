//! Journal half of the removal of an ended daemon's output.
//!
//! The rows are ordinary ones: asset events and a physical settlement, under
//! the validation that any other writer's rows get. They carry no holder, so
//! nothing but the caller's proof says who wrote them.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use crate::resource_custody::container_exit::{finished_output, Closure};

/// Write all of `closure` in one transaction, or nothing. `remove` removes the
/// output. It runs once every row is written and accepted, and before the
/// commit, so that a refused row costs no file. False if it left the output.
pub(in crate::resource_custody) fn close(
    storage: &mut storage::Storage,
    owner: Uuid,
    closure: &Closure,
    proven: impl FnOnce(&Connection, &storage::Witness) -> Result<bool, CustodyError>,
    remove: impl FnOnce() -> bool,
) -> Result<bool, CustodyError> {
    scratch::bootstrap::discard_staged_fold();
    storage.verify()?;
    let tx = storage
        .connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let current: Vec<u8> = tx.query_row(
        "SELECT current_owner_id FROM journal_meta WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    if codec::uuid_from_bytes(&current)? != owner || !proven(&tx, &storage.witness)? {
        return Err(codec::invalid());
    }
    let (_, graph, sequence, phase, trial) = obligation_tail(&tx, closure.obligation)?;
    let (manifest, reowned): (String, bool) = tx.query_row(
        "SELECT manifest_json,
                EXISTS(SELECT 1 FROM recovered_r_holders WHERE obligation_id=?1)
             OR EXISTS(SELECT 1 FROM recovered_s_holders WHERE obligation_id=?1)
         FROM obligations WHERE obligation_id=?1",
        [closure.obligation.as_bytes()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let v2::ManifestDocument::V2(manifest) = v2::decode_manifest(&manifest)? else {
        return Err(codec::invalid());
    };
    let kept: Option<String> = tx
        .query_row(
            "SELECT custody_json FROM retained_asset_owners WHERE obligation_id=?1",
            [closure.obligation.as_bytes()],
            |row| row.get(0),
        )
        .optional()?;
    // Finished output has a record of its transfer from the job, and only it.
    let consistent = match &kept {
        None => !finished_output(&manifest),
        Some(json) => match v2::decode_retained_assets(json)? {
            v2::RetainedAssetsDocument::V2(custody) => {
                v2::validate_retained_assets_v2(&manifest, &custody)?;
                finished_output(&manifest)
                    && custody.target_obligation_id.uuid() == closure.obligation
                    && custody.target_graph_id.uuid() == closure.graph
            }
            _ => false,
        },
    };
    if !consistent
        || graph != closure.graph
        || sequence != closure.prior_sequence
        || trial.is_some()
        || reowned
        || manifest.owner_id.uuid() == owner
        || !matches!(
            phase,
            Phase::AcquisitionPossible | Phase::Sealed | Phase::UnknownHeld
        )
    {
        return Err(codec::invalid());
    }
    for (operation, change) in &closure.changes {
        let result = scratch::bootstrap::change_for_obligation(
            &tx,
            closure.obligation,
            closure.graph,
            operation.uuid(),
            phase,
            &manifest,
            change,
        )?;
        // The next event continues this fold. A rollback cannot leave it in
        // use: the worker compares it with the recorded state each time.
        scratch::bootstrap::promote_staged_fold();
        record(&tx, operation.uuid(), closure, &result)?;
    }
    let result = settle(&tx, &manifest, closure)?;
    record(
        &tx,
        closure.settlement.operation_id.uuid(),
        closure,
        &result,
    )?;
    #[cfg(all(test, target_os = "linux"))]
    crate::resource_custody::container_exit::tests::process::reached("written");
    if !remove() {
        return Ok(false);
    }
    tx.commit()?;
    storage.verify()?;
    Ok(true)
}

/// `recovered` is an image of the journal that this process took under the
/// installation lock. `close` compares the obligation's row, its holders and the
/// current owner with the journal itself, and the rows of owners never change,
/// so the image is as good here as another one.
#[cfg(target_os = "linux")]
pub(in crate::resource_custody) fn close_proven(
    storage: &mut storage::Storage,
    recovered: &RecoverySnapshot,
    current: &OwnerIdentity,
    ended: &crate::resource_custody::container_exit::Ended,
    closure: &Closure,
    remove: impl FnOnce() -> bool,
) -> Result<bool, CustodyError> {
    use crate::resource_custody::container_exit::Ended;
    let proven = |tx: &Connection, witness: &storage::Witness| {
        let current = load_owner(tx, current.owner_id, witness)?;
        let (obligation, graph) = (closure.obligation, closure.graph);
        Ok(match ended {
            Ended::Job(exit) => {
                let root = exit.root_member_id();
                exit.matches(recovered, &current, obligation, graph, root)
                    && exit.daemon_end().registered_in_order(tx)
            }
            Ended::FinishedOutput(end) => {
                end.ended_retained_output(recovered, &current, obligation, graph)
                    && end.registered_in_order(tx)
            }
        })
    };
    #[cfg(test)]
    let proven = |tx: &Connection, witness: &storage::Witness| {
        // After the proof, which reads the row that this changes.
        proven(tx, witness).inspect(|_| {
            crate::resource_custody::container_exit::tests::process::break_commit(tx);
        })
    };
    close(storage, current.owner_id, closure, proven, remove)
}

fn record(
    tx: &Transaction<'_>,
    operation: Uuid,
    closure: &Closure,
    result: &DiskResult,
) -> Result<(), CustodyError> {
    let request = serde_json::json!({"close_ended_container_v1": {
        "obligation": closure.obligation, "graph": closure.graph,
        "prior_sequence": closure.prior_sequence, "result": result,
    }});
    insert_operation(tx, operation, &request_digest(&request)?, result)
}

/// Write the settlement of `closure`, under the validation that any other
/// writer's settlement gets.
pub(super) fn settle(
    tx: &Transaction<'_>,
    manifest: &v2::Manifest,
    closure: &Closure,
) -> Result<DiskResult, CustodyError> {
    let settlement = &closure.settlement;
    let mut envelopes = Vec::with_capacity(manifest.members.len());
    for planned in &manifest.members {
        let json: String = tx.query_row(
            "SELECT identity_json FROM members WHERE obligation_id=?1 AND member_id=?2",
            params![
                closure.obligation.as_bytes(),
                planned.member_id().as_bytes()
            ],
            |row| row.get(0),
        )?;
        let envelope: v2::Envelope = codec::decode(&json)?;
        v2::validate_envelope(manifest, &envelope)?;
        envelopes.push(envelope);
    }
    v2::validate_settlement(manifest, &envelopes, settlement)?;
    let encoded = codec::encode(settlement)?;
    let operation = settlement.operation_id.uuid();
    let sequence = next_sequence(tx)?;
    let closed = tx.execute(
        "UPDATE members SET phase='closed',proof_json=?2 WHERE obligation_id=?1",
        params![closure.obligation.as_bytes(), encoded],
    )?;
    let settled = tx.execute(
        "UPDATE obligations SET phase='settled',sequence=?2,last_operation_id=?3,hold_reason=NULL,settlement_json=?4 WHERE obligation_id=?1",
        params![
            closure.obligation.as_bytes(),
            sequence,
            operation.as_bytes(),
            encoded
        ],
    )?;
    if settled != 1 || closed != manifest.members.len() {
        return Err(codec::invalid());
    }
    Ok(DiskResult::Changed(CommitAck {
        operation_id: operation,
        obligation_id: closure.obligation,
        graph_id: closure.graph,
        sequence,
        phase: Phase::Settled,
    }))
}

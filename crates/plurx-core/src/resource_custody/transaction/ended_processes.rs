//! Journal half of the settlement of direct reads whose daemon has ended.
//!
//! The rows are ordinary physical settlements, as in [`super::container_exit`],
//! so an older release opens the journal. Only the request digest of their
//! operations, see [`request`], tells them from the rows of a live close.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use crate::resource_custody::ended_processes::EndedRead;
use std::collections::BTreeSet;

/// What the operation of such a row is the digest of. All of it is also in the
/// journal's columns, so a reader can compute the digest again.
pub(super) fn request(read: &EndedRead, result: &DiskResult) -> serde_json::Value {
    serde_json::json!({"close_ended_direct_v1": {
        "obligation": read.closure.obligation, "graph": read.closure.graph,
        "owner": read.owner, "proof": read.proof.name(), "result": result,
    }})
}

/// Settle what `ended` selects, in one transaction: all of it or nothing.
/// `ended` sees the journal that the rows are written to. Returns what it chose.
pub(in crate::resource_custody) fn close(
    storage: &mut storage::Storage,
    owner: Uuid,
    ended: impl FnOnce(&Connection, &RecoverySnapshot) -> Result<Vec<EndedRead>, CustodyError>,
) -> Result<Vec<EndedRead>, CustodyError> {
    storage.verify()?;
    let tx = storage
        .connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let current: Vec<u8> = tx.query_row(
        "SELECT current_owner_id FROM journal_meta WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    if codec::uuid_from_bytes(&current)? != owner {
        return Err(codec::invalid());
    }
    let recovered = snapshot(&tx, &storage.witness)?;
    let reads = ended(&tx, &recovered)?;
    if reads.is_empty() {
        return Ok(reads);
    }
    let mut settled = BTreeSet::new();
    for read in &reads {
        let closure = &read.closure;
        let record = recovered
            .obligations
            .iter()
            .find(|record| record.obligation_id == closure.obligation)
            .ok_or_else(codec::invalid)?;
        let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
            return Err(codec::invalid());
        };
        // `recovered` has every unsettled row. A read domain outlives all of its
        // sources, whoever owns them.
        let occupied = v2::direct_daemon_scope(manifest)?.is_none()
            && recovered.obligations.iter().any(|source| {
                !settled.contains(&source.obligation_id)
                    && matches!(&source.inventory, ObligationInventory::TypedV2 { manifest, .. }
                        if v2::direct_daemon_scope(manifest).ok().flatten()
                            .is_some_and(|domain| domain.uuid() == record.obligation_id))
            });
        if occupied
            || !settled.insert(closure.obligation)
            || record.owner_id == owner
            || record.owner_id != read.owner
            || record.trial_group_id.is_some()
            || record.graph_id != closure.graph
            || record.sequence != closure.prior_sequence
            || !closure.changes.is_empty()
        {
            return Err(codec::invalid());
        }
        let result = container_exit::settle(&tx, manifest, closure)?;
        insert_operation(
            &tx,
            closure.settlement.operation_id.uuid(),
            &request_digest(&request(read, &result))?,
            &result,
        )?;
    }
    tx.commit()?;
    storage.verify()?;
    Ok(reads)
}

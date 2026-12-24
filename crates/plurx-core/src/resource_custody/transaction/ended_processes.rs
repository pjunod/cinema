//! Journal half of the settlement of direct reads whose daemon has ended.
//!
//! The rows are ordinary physical settlements, as in [`super::container_exit`],
//! so an older release opens the journal. Nothing but the caller's proof says
//! that a restarted daemon wrote them.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use crate::resource_custody::container_exit::Closure;

/// Settle what `ended` selects, in one transaction: all of it or nothing.
/// `ended` sees the journal that the rows are written to. Returns their number.
pub(in crate::resource_custody) fn close(
    storage: &mut storage::Storage,
    owner: Uuid,
    ended: impl FnOnce(&Connection, &RecoverySnapshot) -> Result<Vec<Closure>, CustodyError>,
) -> Result<usize, CustodyError> {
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
    let closures = ended(&tx, &recovered)?;
    if closures.is_empty() {
        return Ok(0);
    }
    for closure in &closures {
        let record = recovered
            .obligations
            .iter()
            .find(|record| record.obligation_id == closure.obligation)
            .ok_or_else(codec::invalid)?;
        let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
            return Err(codec::invalid());
        };
        if v2::direct_daemon_scope(manifest).is_err()
            || record.owner_id == owner
            || record.trial_group_id.is_some()
            || record.graph_id != closure.graph
            || record.sequence != closure.prior_sequence
            || !closure.changes.is_empty()
        {
            return Err(codec::invalid());
        }
        let result = container_exit::settle(&tx, manifest, closure)?;
        container_exit::record(
            &tx,
            closure.settlement.operation_id.uuid(),
            closure,
            &result,
        )?;
    }
    tx.commit()?;
    storage.verify()?;
    Ok(closures.len())
}

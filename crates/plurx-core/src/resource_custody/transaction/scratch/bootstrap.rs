//! Additive V3 bootstrap/output lineage in the SAME operations table/worker.
//! Known audit results do not manufacture retained native handles or receipts.
use super::*;
use crate::resource_custody::codec_v2::scratch::bootstrap::validate_projection;
use crate::resource_custody::codec_v2::scratch::bootstrap::*;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::resource_custody::transaction) struct AssetChangedV3 {
    pub version: u32,
    pub ack: CommitAck,
    pub change: AssetChangeV3,
    pub after: ScratchStateV3,
}
impl AssetChangedV3 {
    pub(in crate::resource_custody::transaction) fn validate(&self) -> Result<(), CustodyError> {
        if self.version != 3
            || self.after.version != 3
            || self.after.asset.version != 2
            || self.after.asset.asset_id != self.change.asset_id
            || self.ack.sequence < 1
            || self.after.asset.head.as_ref()
                != Some(&AssetEventRefV1 {
                    operation_id: v2::Id::new(self.ack.operation_id)?,
                    revision: self.after.asset.revision,
                })
            || self.after.asset.revision
                != self
                    .change
                    .previous
                    .as_ref()
                    .map_or(Some(1), |h| h.revision.checked_add(1))
                    .ok_or_else(codec::invalid)?
            || matches!(self.ack.phase, Phase::Prepared | Phase::Settled)
        {
            return Err(codec::invalid());
        }
        Ok(())
    }
}

pub(in crate::resource_custody::transaction) fn reader_extinction_fingerprint(
    obligation: Uuid,
    graph: Uuid,
    change: &AssetChangeV3,
) -> serde_json::Value {
    serde_json::json!({"close_previous_rolling_copy_readers_v1": {
        "obligation": obligation, "graph": graph, "change": change,
    }})
}

fn validate_reader_extinction_audit(
    connection: &Connection,
    record: &AssetChangedV3,
) -> Result<(), CustodyError> {
    let AssetEventV3::RollingCopyReadersExtinctV1 {
        owner_id,
        witness_owner_id,
        closing_owner_id,
        ..
    } = &record.change.event
    else {
        return Ok(());
    };
    let (manifest, trial): (String, Option<Vec<u8>>) = connection.query_row(
        "SELECT manifest_json,trial_group_id FROM obligations WHERE obligation_id=?1",
        [record.ack.obligation_id.as_bytes()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let manifest: v2::Manifest = codec::decode(&manifest)?;
    if trial.is_some()
        || manifest.owner_id != *owner_id
        || manifest.graph_id.uuid() != record.ack.graph_id
        || rolling_copy_scratch(&manifest).map(|(member, _)| member)
            != Some(record.change.scratch_member_id)
    {
        return Err(codec::invalid());
    }
    let old = super::super::direct_exit::owner_for_audit(connection, owner_id.uuid())?;
    let witness = super::super::direct_exit::owner_for_audit(connection, witness_owner_id.uuid())?;
    let closing = super::super::direct_exit::owner_for_audit(connection, closing_owner_id.uuid())?;
    use crate::resource_custody::planning_exit::{previous_init_exited, registration_rank};
    let old_rank = registration_rank(connection, old.owner_id)?;
    let witness_rank = registration_rank(connection, witness.owner_id)?;
    let closing_rank = registration_rank(connection, closing.owner_id)?;
    if !previous_init_exited(&old, &witness)
        || old_rank >= witness_rank
        || witness_rank > closing_rank
        || old.node_id != closing.node_id
        || old.cluster_id != closing.cluster_id
    {
        return Err(codec::invalid());
    }
    let expected = reader_extinction_fingerprint(
        record.ack.obligation_id,
        record.ack.graph_id,
        &record.change,
    );
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&expected).map_err(|_| codec::invalid())?,
    ));
    let encoded: String = connection.query_row(
        "SELECT request_json FROM operations WHERE operation_id=?1",
        [record.ack.operation_id.as_bytes()],
        |row| row.get(0),
    )?;
    if codec::decode::<String>(&encoded)? != digest {
        return Err(codec::invalid());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(in crate::resource_custody::transaction) fn close_previous_readers(
    tx: &Transaction<'_>,
    witness: &storage::Witness,
    current: Uuid,
    operation: Uuid,
    claim: &crate::resource_custody::rolling_copy_reader_exit::Claim,
    proof: &crate::resource_custody::recovery::PositivePreviousNamespaceExtinction,
) -> Result<DiskResult, CustodyError> {
    let recovered = super::super::snapshot(tx, witness)?;
    let current_owner = super::super::load_owner(tx, current, witness)?;
    let record = recovered
        .obligations
        .iter()
        .find(|record| record.obligation_id == claim.obligation)
        .ok_or_else(codec::invalid)?;
    let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
        return Err(codec::invalid());
    };
    let AssetEventV3::RollingCopyReadersExtinctV1 {
        owner_id,
        witness_owner_id,
        closing_owner_id,
        ..
    } = &claim.change.event
    else {
        return Err(codec::invalid());
    };
    if record.graph_id != claim.graph
        || record.sequence != claim.prior_sequence
        || record.trial_group_id.is_some()
        || owner_id.uuid() != record.owner_id
        || witness_owner_id.uuid() != proof.witness_owner_id()
        || closing_owner_id.uuid() != current
        || !proof.matches(tx, &recovered, &current_owner, record.owner_id)
        || rolling_copy_scratch(manifest).map(|(member, _)| member)
            != Some(claim.change.scratch_member_id)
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
    change_for_obligation(
        tx,
        claim.obligation,
        claim.graph,
        operation,
        record.phase,
        manifest,
        &claim.change,
    )
}

/// The old allocation stays durable. Only its eligibility to block live
/// producers can change, and only at the immutable reader-extinction head of
/// a wholly local graph that has never been transferred or adopted.
#[cfg(target_os = "linux")]
pub(in crate::resource_custody) fn extinct_rolling_copy_admission_path(
    connection: &Connection,
    obligation: Uuid,
) -> Result<Option<PathBuf>, CustodyError> {
    let row = connection.query_row(
        "SELECT o.owner_id,o.graph_id,o.manifest_json,o.phase,o.sequence,o.last_operation_id,p.result_json,o.resources
         FROM obligations o JOIN operations p ON p.operation_id=o.last_operation_id
         WHERE o.obligation_id=?1 AND o.phase IN ('acquisition_possible','sealed','unknown_held')
           AND o.trial_group_id IS NULL AND o.memory_claim='unknown_producer'",
        [obligation.as_bytes()],
        |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, i64>(4)?,
            row.get::<_, Vec<u8>>(5)?, row.get::<_, String>(6)?,
            row.get::<_, Vec<u8>>(7)?)),
    ).optional()?;
    let Some((owner, graph, manifest, phase, sequence, operation, result, resources)) = row else {
        return Ok(None);
    };
    let DiskResult::AssetChangedV3(record) = codec::decode(&result)? else {
        return Ok(None);
    };
    let AssetEventV3::RollingCopyReadersExtinctV1 { .. } = record.change.event else {
        return Ok(None);
    };
    if extinct_rolling_copy_capacity(codec::vector_from_bytes(&resources)?).is_none() {
        return Ok(None);
    }
    let owner = codec::uuid_from_bytes(&owner)?;
    let graph = codec::uuid_from_bytes(&graph)?;
    let operation = codec::uuid_from_bytes(&operation)?;
    if record.ack.obligation_id != obligation
        || record.ack.graph_id != graph
        || record.ack.operation_id != operation
        || record.ack.sequence != sequence
        || record.ack.phase != Phase::parse(&phase)?
    {
        return Err(codec::invalid());
    }
    // This event follows the same-owner read only. An import or transfer
    // would confer new authority and invalidate the projection.
    let reowned: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM recovered_r_holders WHERE obligation_id=?1)
             OR EXISTS(SELECT 1 FROM recovered_s_holders WHERE obligation_id=?1)
             OR EXISTS(SELECT 1 FROM retained_asset_owners WHERE obligation_id=?1)",
        [obligation.as_bytes()],
        |row| row.get(0),
    )?;
    if reowned {
        return Ok(None);
    }
    let v2::ManifestDocument::V2(manifest) = v2::decode_manifest(&manifest)? else {
        return Ok(None);
    };
    let old = super::super::direct_exit::owner_for_audit(connection, owner)?;
    let installation: Vec<u8> = connection.query_row(
        "SELECT installation_id FROM journal_meta WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    let Some(path) = crate::resource_custody::recovery::rolling_copy_local_output(
        &manifest,
        &old,
        graph,
        codec::uuid_from_bytes(&installation)?,
    ) else {
        return Ok(None);
    };
    let (member, plan) = rolling_copy_scratch(&manifest).ok_or_else(codec::invalid)?;
    validate_record_binding(connection, &record)?;
    let restored = restore(
        connection,
        obligation,
        graph,
        member,
        plan,
        Some(&record.after),
    )?;
    let (asset, bootstrap) = restored.state_ref();
    if asset.lifecycle != ScratchLifecycleV1::Open
        || bootstrap.phase != BootstrapPhase::SinkReady
        || asset.totals.readers != 0
        || asset.totals.pending_jobs != 0
    {
        return Err(codec::invalid());
    }
    Ok(Some(path.to_owned()))
}

pub(in crate::resource_custody::transaction) fn validate_record_binding(
    connection: &Connection,
    record: &AssetChangedV3,
) -> Result<(), CustodyError> {
    record.validate()?;
    let json: String = connection.query_row(
        "SELECT identity_json FROM members WHERE obligation_id=?1 AND member_id=?2",
        params![
            record.ack.obligation_id.as_bytes(),
            record.change.scratch_member_id.uuid().as_bytes()
        ],
        |r| r.get(0),
    )?;
    let envelope: v2::Envelope = codec::decode(&json)?;
    let v2::MemberPlan::ScratchAssetsV3 { slot, plan } = &envelope.planned else {
        return Err(codec::invalid());
    };
    if slot.member_id != record.change.scratch_member_id
        || plan.asset_id != record.change.asset_id
        || plan.generation_epoch != record.change.generation_epoch
    {
        return Err(codec::invalid());
    }
    validate_reader_extinction_audit(connection, record)?;
    validate_projection(plan, &record.after)
}

/// Stream the complete append-only history without an unbounded chain stack.
/// Bootstrap and output events share ONE head; a different member/version cannot
/// silently continue this asset. Full state equality includes possible/unknown
/// copies and partial child effects, not just the compact output revision.
pub(in crate::resource_custody) fn restore(
    connection: &Connection,
    obligation: Uuid,
    graph: Uuid,
    member: v2::Id,
    plan: &ScratchPlanV3,
    expected: Option<&ScratchStateV3>,
) -> Result<BootstrapFold, CustodyError> {
    #[cfg(test)]
    HISTORY_REPLAYS.with(|replays| replays.set(replays.get() + 1));
    let retained_json: Option<String> = connection
        .query_row(
            "SELECT custody_json FROM retained_asset_owners WHERE asset_id=?1",
            [plan.asset_id.uuid().as_bytes()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(json) = retained_json {
        let v2::RetainedAssetsDocument::V2(custody) = v2::decode_retained_assets(&json)? else {
            return Err(codec::invalid());
        };
        return restore_transferred(
            connection, obligation, graph, member, plan, expected, &custody,
        );
    }
    let mut fold = BootstrapFold::empty(plan, v2::Id::new(obligation)?, member)?;
    let mut prior_sequence = 0;
    let indexed = membership::indexed(connection)?;
    let mut statement = connection.prepare(membership::history_sql(indexed))?;
    let mut rows = if indexed {
        statement.query([plan.asset_id.uuid().as_bytes()])?
    } else {
        statement.query([])?
    };
    while let Some(row) = rows.next()? {
        let operation = codec::uuid_from_bytes(&row.get::<_, Vec<u8>>(0)?)?;
        let result: DiskResult = codec::decode(&row.get::<_, String>(1)?)?;
        if indexed {
            membership::validate_asset_row(connection, operation, &result, plan.asset_id.uuid())?;
        }
        let record = match result {
            DiskResult::AssetChangedV3(record) => record,
            DiskResult::AssetChangedV2(record) if record.change.asset_id == plan.asset_id => {
                return Err(codec::invalid());
            }
            _ => continue,
        };
        record.validate()?;
        if record.ack.operation_id != operation {
            return Err(codec::invalid());
        }
        if record.ack.obligation_id != obligation || record.change.scratch_member_id != member {
            if record.change.asset_id == plan.asset_id {
                return Err(codec::invalid());
            }
            continue;
        }
        if record.ack.graph_id != graph || record.ack.sequence <= prior_sequence {
            return Err(codec::invalid());
        }
        prior_sequence = record.ack.sequence;
        fold = fold.apply(plan, v2::Id::new(operation)?, &record.change)?;
        if fold.state() != record.after {
            return Err(codec::invalid());
        }
    }
    let state = fold.state();
    if expected.is_some_and(|expected| *expected != state)
        || (expected.is_none() && state.asset.revision != 0)
    {
        return Err(codec::invalid());
    }
    Ok(fold)
}

/// The fold this worker thread committed last for one asset. It is reused
/// only when its complete state equals the member envelope's recorded state
/// (same head operation and revision) under the same transfer row, so any
/// other writer, rolled-back transaction or new transfer falls back to the
/// verified replay.
struct CommittedFold {
    plan: ScratchPlanV3,
    /// The asset's `retained_asset_owners` document when the fold was
    /// committed; `None` before a transfer. Finished output is read for as
    /// long as it is kept, and every read appends to its history, so it needs
    /// this reuse more than output that is still being produced.
    custody_json: Option<String>,
    state: ScratchStateV3,
    fold: BootstrapFold,
}
type FoldKey = (Uuid, Uuid, v2::Id);
/// Bounds retained folds to the working set of live assets on this worker.
const COMMITTED_FOLD_LIMIT: usize = 256;
thread_local! {
    static COMMITTED: std::cell::RefCell<BTreeMap<FoldKey, CommittedFold>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
    static STAGED: std::cell::RefCell<Option<(FoldKey, CommittedFold)>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
thread_local! {
    /// How often this thread rebuilt an asset from its whole history.
    pub(in crate::resource_custody::transaction) static HISTORY_REPLAYS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Start of every journal transaction: nothing staged by an earlier,
/// uncommitted transaction can be promoted.
pub(in crate::resource_custody::transaction) fn discard_staged_fold() {
    STAGED.with(|staged| staged.borrow_mut().take());
}

/// Only after this transaction's COMMIT succeeded.
pub(in crate::resource_custody::transaction) fn promote_staged_fold() {
    if let Some((key, entry)) = STAGED.with(|staged| staged.borrow_mut().take()) {
        COMMITTED.with(|committed| {
            let mut committed = committed.borrow_mut();
            if entry.state.asset.lifecycle == ScratchLifecycleV1::RetiredClosed {
                committed.remove(&key);
                return;
            }
            // A transferred asset's producer can commit nothing more.
            committed
                .retain(|other, held| *other == key || held.plan.asset_id != entry.plan.asset_id);
            if committed.len() >= COMMITTED_FOLD_LIMIT && !committed.contains_key(&key) {
                committed.clear();
            }
            committed.insert(key, entry);
        });
    }
}

/// The verified replay, or this worker's own committed fold when it is the
/// exact recorded state. Taking the entry consumes it: a failed transaction
/// leaves nothing to reuse and the next change replays the history.
fn restore_for_change(
    connection: &Connection,
    obligation: Uuid,
    graph: Uuid,
    member: v2::Id,
    plan: &ScratchPlanV3,
    expected: Option<&ScratchStateV3>,
    custody_json: Option<&str>,
) -> Result<BootstrapFold, CustodyError> {
    let key = (obligation, graph, member);
    let cached = COMMITTED.with(|committed| committed.borrow_mut().remove(&key));
    if let (Some(entry), Some(expected)) = (cached, expected) {
        if entry.custody_json.as_deref() == custody_json
            && entry.plan == *plan
            && entry.state == *expected
        {
            return Ok(entry.fold);
        }
    }
    restore(connection, obligation, graph, member, plan, expected)
}

pub(in crate::resource_custody::transaction) fn change(
    tx: &Transaction<'_>,
    key: &TransitionKey,
    prior: Phase,
    manifest: &v2::Manifest,
    change: &AssetChangeV3,
) -> Result<DiskResult, CustodyError> {
    if matches!(
        change.event,
        AssetEventV3::RollingCopyReadersExtinctV1 { .. }
    ) {
        return Err(codec::invalid());
    }
    change_for_obligation(
        tx,
        key.handle.obligation_id,
        key.handle.graph_id,
        key.operation_id,
        prior,
        manifest,
        change,
    )
}

pub(in crate::resource_custody::transaction) fn change_for_obligation(
    tx: &Transaction<'_>,
    obligation: Uuid,
    graph: Uuid,
    operation: Uuid,
    prior: Phase,
    manifest: &v2::Manifest,
    change: &AssetChangeV3,
) -> Result<DiskResult, CustodyError> {
    // UnknownHeld permits reconciliation/cleanup, never a fresh acquisition.
    let acquisition = match &change.event {
        AssetEventV3::ArmBootstrapV1 { operation, .. } => matches!(
            operation,
            BootstrapIoV1::OpenNamespaceRoot { .. }
                | BootstrapIoV1::OpenNextComponent { .. }
                | BootstrapIoV1::CreateRenditionChild { .. }
        ),
        AssetEventV3::OutputV2 {
            event: AssetEventV1::ArmIo { operation, .. },
        } => !matches!(
            operation,
            AssetIoV1::CloseReader { .. }
                | AssetIoV1::RemoveOwned { .. }
                | AssetIoV1::RemoveAllOwned { .. }
                | AssetIoV1::SyncFiles { .. }
        ),
        _ => false,
    };
    if !matches!(
        prior,
        Phase::AcquisitionPossible | Phase::Sealed | Phase::UnknownHeld
    ) || (prior == Phase::UnknownHeld && acquisition)
    {
        return Err(codec::invalid());
    }
    codec::encode(change)?;
    let member = manifest
        .members
        .iter()
        .find(|m| m.member_id() == change.scratch_member_id.uuid())
        .ok_or_else(codec::invalid)?;
    let v2::MemberPlan::ScratchAssetsV3 { plan, .. } = member else {
        return Err(codec::invalid());
    };
    let (phase, json): (String, String) = tx.query_row(
        "SELECT phase,identity_json FROM members WHERE obligation_id=?1 AND member_id=?2",
        params![
            obligation.as_bytes(),
            change.scratch_member_id.uuid().as_bytes()
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut envelope: v2::Envelope = codec::decode(&json)?;
    v2::validate_envelope(manifest, &envelope)?;
    if envelope.planned != *member || !matches!(phase.as_str(), "acquisition_possible" | "acquired")
    {
        return Err(codec::invalid());
    }
    let expected = match &envelope.observed {
        Some(v2::Observed::ScratchAssetsV3 { state }) => Some(state),
        None => None,
        _ => return Err(codec::invalid()),
    };
    let retained_json: Option<String> = tx
        .query_row(
            "SELECT custody_json FROM retained_asset_owners WHERE asset_id=?1",
            [plan.asset_id.uuid().as_bytes()],
            |row| row.get(0),
        )
        .optional()?;
    let fold = restore_for_change(
        tx,
        obligation,
        graph,
        change.scratch_member_id,
        plan,
        expected,
        retained_json.as_deref(),
    )?
    .apply(plan, v2::Id::new(operation)?, change)?;
    let after = fold.state();
    if let Some(json) = &retained_json {
        let v2::RetainedAssetsDocument::V2(custody) = v2::decode_retained_assets(json)? else {
            return Err(codec::invalid());
        };
        if custody.target_obligation_id.uuid() != obligation
            || custody.target_graph_id.uuid() != graph
            || custody.transfer.target_member_id != change.scratch_member_id
        {
            return Err(codec::invalid());
        }
        let resources: Vec<u8> = tx.query_row(
            "SELECT resources FROM obligations WHERE obligation_id=?1",
            [obligation.as_bytes()],
            |row| row.get(0),
        )?;
        super::super::assets::validate_v2_current_totals(
            &after,
            codec::vector_from_bytes(&resources)?,
        )?;
    }
    envelope.observed = Some(v2::Observed::ScratchAssetsV3 {
        state: after.clone(),
    });
    v2::validate_envelope(manifest, &envelope)?;
    let sequence = next_sequence(tx)?;
    let record = AssetChangedV3 {
        version: 3,
        ack: CommitAck {
            operation_id: operation,
            obligation_id: obligation,
            graph_id: graph,
            sequence,
            phase: prior,
        },
        change: change.clone(),
        after,
    };
    record.validate()?;
    // execute() inserts the exact result before committing this SAME transaction.
    tx.execute("UPDATE members SET phase='acquired',identity_json=?3 WHERE obligation_id=?1 AND member_id=?2",
        params![obligation.as_bytes(), change.scratch_member_id.uuid().as_bytes(), codec::encode(&envelope)?])?;
    tx.execute(
        "UPDATE obligations SET sequence=?2,last_operation_id=?3 WHERE obligation_id=?1",
        params![obligation.as_bytes(), sequence, operation.as_bytes()],
    )?;
    STAGED.with(|staged| {
        *staged.borrow_mut() = Some((
            (obligation, graph, change.scratch_member_id),
            CommittedFold {
                plan: plan.clone(),
                custody_json: retained_json,
                state: record.after.clone(),
                fold,
            },
        ));
    });
    Ok(DiskResult::AssetChangedV3(record))
}

fn transfer_ack_matches(
    ack: &RetirementAck,
    operation: Uuid,
    custody: &v2::RetainedAssetsV2,
) -> bool {
    ack.version == 2
        && ack.operation_id.uuid() == operation
        && ack.operation_id == custody.transfer_operation_id
        && ack.source_obligation_id == custody.producer_obligation_id
        && ack.source_graph_id == custody.producer_graph_id
        && ack.target_obligation_id == custody.target_obligation_id
        && ack.target_graph_id == custody.target_graph_id
        && ack.asset_id == custody.asset_id
}

/// Verify the immutable producer row before deriving any target seed. Only the
/// original journal fold, never the serialized compact ref, supplies files.
fn validate_transfer_source(
    connection: &Connection,
    custody: &v2::RetainedAssetsV2,
    plan: &ScratchPlanV3,
) -> Result<(), CustodyError> {
    let v2::TransferIdentity::ScratchAssetsV3 {
        plan: transferred,
        snapshot,
    } = &custody.transfer.identity
    else {
        return Err(codec::invalid());
    };
    if transferred != plan
        || snapshot.member_id != custody.transfer.source_member_id
        || snapshot.obligation_id != custody.producer_obligation_id
        || custody.transfer.source_member_id == custody.transfer.target_member_id
        || custody.producer_obligation_id == custody.target_obligation_id
    {
        return Err(codec::invalid());
    }
    let chained: i64 = connection.query_row(
        "SELECT COUNT(*) FROM retained_asset_owners WHERE obligation_id=?1",
        [custody.producer_obligation_id.uuid().as_bytes()],
        |r| r.get(0),
    )?;
    if chained != 0 {
        return Err(codec::invalid());
    }
    let (phase, graph, manifest_json, settlement_json): (String, Vec<u8>, String, String) =
        connection.query_row(
            "SELECT phase,graph_id,manifest_json,settlement_json FROM obligations WHERE obligation_id=?1",
            [custody.producer_obligation_id.uuid().as_bytes()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    let v2::ManifestDocument::V2(manifest) = v2::decode_manifest(&manifest_json)? else {
        return Err(codec::invalid());
    };
    if phase != "settled"
        || codec::uuid_from_bytes(&graph)? != custody.producer_graph_id.uuid()
        || manifest.graph_id != custody.producer_graph_id
    {
        return Err(codec::invalid());
    }
    let identity_json: String = connection.query_row(
        "SELECT identity_json FROM members WHERE obligation_id=?1 AND member_id=?2",
        params![
            custody.producer_obligation_id.uuid().as_bytes(),
            custody.transfer.source_member_id.uuid().as_bytes()
        ],
        |r| r.get(0),
    )?;
    let envelope: v2::Envelope = codec::decode(&identity_json)?;
    v2::validate_envelope(&manifest, &envelope)?;
    if !matches!((&envelope.planned, &envelope.observed),
        (v2::MemberPlan::ScratchAssetsV3 { slot, plan: original }, Some(v2::Observed::ScratchAssetsV3 { state }))
            if slot.member_id == custody.transfer.source_member_id && original == plan && state == &snapshot.state)
    {
        return Err(codec::invalid());
    }
    let settlement: v2::Settlement = codec::decode(&settlement_json)?;
    if settlement.operation_id != custody.transfer_operation_id
        || settlement.graph_id != custody.producer_graph_id
        || settlement.members.iter().filter(|d| matches!(d,
            v2::MemberDisposition::Transferred { .. })).count() != 1
        || settlement.members.iter().filter(|d| matches!(d,
            v2::MemberDisposition::Transferred { transfer, target_obligation_id, target_graph_id, asset_id, operation_id }
                if transfer == &custody.transfer
                    && *target_obligation_id == custody.target_obligation_id
                    && *target_graph_id == custody.target_graph_id
                    && *asset_id == custody.asset_id
                    && *operation_id == custody.transfer_operation_id)).count() != 1
    {
        return Err(codec::invalid());
    }
    Ok(())
}

fn replay_producer_until_transfer(
    connection: &Connection,
    custody: &v2::RetainedAssetsV2,
    plan: &ScratchPlanV3,
) -> Result<BootstrapFold, CustodyError> {
    validate_transfer_source(connection, custody, plan)?;
    let mut fold = BootstrapFold::empty(
        plan,
        custody.producer_obligation_id,
        custody.transfer.source_member_id,
    )?;
    let mut boundary = false;
    let mut prior_sequence = 0;
    let indexed = membership::indexed(connection)?;
    let mut stmt = connection.prepare(membership::history_sql(indexed))?;
    let mut rows = if indexed {
        stmt.query([plan.asset_id.uuid().as_bytes()])?
    } else {
        stmt.query([])?
    };
    while let Some(row) = rows.next()? {
        let operation = codec::uuid_from_bytes(&row.get::<_, Vec<u8>>(0)?)?;
        let result: DiskResult = codec::decode(&row.get::<_, String>(1)?)?;
        if indexed {
            membership::validate_asset_row(connection, operation, &result, plan.asset_id.uuid())?;
        }
        match result {
            DiskResult::AssetChangedV3(record) if record.change.asset_id == plan.asset_id => {
                record.validate()?;
                if record.ack.operation_id != operation {
                    return Err(codec::invalid());
                }
                if !boundary {
                    if record.ack.obligation_id != custody.producer_obligation_id.uuid()
                        || record.ack.graph_id != custody.producer_graph_id.uuid()
                        || record.change.scratch_member_id != custody.transfer.source_member_id
                        || record.ack.sequence <= prior_sequence
                    {
                        return Err(codec::invalid());
                    }
                    prior_sequence = record.ack.sequence;
                    fold = fold.apply(plan, v2::Id::new(operation)?, &record.change)?;
                    if fold.state() != record.after {
                        return Err(codec::invalid());
                    }
                } else if record.ack.obligation_id != custody.target_obligation_id.uuid()
                    || record.ack.graph_id != custody.target_graph_id.uuid()
                    || record.change.scratch_member_id != custody.transfer.target_member_id
                {
                    return Err(codec::invalid());
                }
            }
            DiskResult::AssetChangedV2(record) if record.change.asset_id == plan.asset_id => {
                return Err(codec::invalid());
            }
            DiskResult::RetiredWithAssets(ack) if ack.asset_id == plan.asset_id => {
                if boundary
                    || !transfer_ack_matches(&ack, operation, custody)
                    || ack.sequence <= prior_sequence
                {
                    return Err(codec::invalid());
                }
                boundary = true;
            }
            _ => {}
        }
    }
    let v2::TransferIdentity::ScratchAssetsV3 { snapshot, .. } = &custody.transfer.identity else {
        return Err(codec::invalid());
    };
    if !boundary || fold.state() != snapshot.state {
        return Err(codec::invalid());
    }
    let full = fold.frozen_snapshot(plan)?;
    validate_frozen_snapshot_ref(plan, snapshot, &full)?;
    Ok(fold)
}

fn restore_transferred(
    connection: &Connection,
    obligation: Uuid,
    graph: Uuid,
    member: v2::Id,
    plan: &ScratchPlanV3,
    expected: Option<&ScratchStateV3>,
    custody: &v2::RetainedAssetsV2,
) -> Result<BootstrapFold, CustodyError> {
    let producer = obligation == custody.producer_obligation_id.uuid()
        && graph == custody.producer_graph_id.uuid()
        && member == custody.transfer.source_member_id;
    let target = obligation == custody.target_obligation_id.uuid()
        && graph == custody.target_graph_id.uuid()
        && member == custody.transfer.target_member_id;
    if producer == target || plan.asset_id != custody.asset_id {
        return Err(codec::invalid());
    }
    let original = replay_producer_until_transfer(connection, custody, plan)?;
    if producer {
        if expected != Some(&original.state()) {
            return Err(codec::invalid());
        }
        return Ok(original);
    }
    let v2::TransferIdentity::ScratchAssetsV3 { snapshot, .. } = &custody.transfer.identity else {
        return Err(codec::invalid());
    };
    let mut fold = original.adopt_frozen(
        plan,
        snapshot,
        custody.target_obligation_id,
        custody.transfer.target_member_id,
    )?;
    let mut boundary = false;
    let mut prior_sequence = 0;
    let indexed = membership::indexed(connection)?;
    let mut stmt = connection.prepare(membership::history_sql(indexed))?;
    let mut rows = if indexed {
        stmt.query([plan.asset_id.uuid().as_bytes()])?
    } else {
        stmt.query([])?
    };
    while let Some(row) = rows.next()? {
        let operation = codec::uuid_from_bytes(&row.get::<_, Vec<u8>>(0)?)?;
        let result: DiskResult = codec::decode(&row.get::<_, String>(1)?)?;
        if indexed {
            membership::validate_asset_row(connection, operation, &result, plan.asset_id.uuid())?;
        }
        match result {
            DiskResult::AssetChangedV3(record) if record.change.asset_id == plan.asset_id => {
                record.validate()?;
                if record.ack.operation_id != operation {
                    return Err(codec::invalid());
                }
                if !boundary {
                    if record.ack.obligation_id != custody.producer_obligation_id.uuid()
                        || record.ack.graph_id != custody.producer_graph_id.uuid()
                        || record.change.scratch_member_id != custody.transfer.source_member_id
                    {
                        return Err(codec::invalid());
                    }
                } else {
                    if record.ack.obligation_id != obligation
                        || record.ack.graph_id != graph
                        || record.change.scratch_member_id != member
                        || record.ack.sequence <= prior_sequence
                    {
                        return Err(codec::invalid());
                    }
                    prior_sequence = record.ack.sequence;
                    fold = fold.apply(plan, v2::Id::new(operation)?, &record.change)?;
                    if fold.state() != record.after {
                        return Err(codec::invalid());
                    }
                }
            }
            DiskResult::AssetChangedV2(record) if record.change.asset_id == plan.asset_id => {
                return Err(codec::invalid());
            }
            DiskResult::RetiredWithAssets(ack) if ack.asset_id == plan.asset_id => {
                if boundary || !transfer_ack_matches(&ack, operation, custody) {
                    return Err(codec::invalid());
                }
                prior_sequence = ack.sequence;
                boundary = true;
            }
            _ => {}
        }
    }
    let state = fold.state();
    if !boundary || expected != Some(&state) {
        return Err(codec::invalid());
    }
    Ok(fold)
}

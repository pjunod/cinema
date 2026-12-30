//! Reconcile daemon-local readers independently of the retained scratch charge.
use super::*;
use codec_v2::scratch::bootstrap::{rolling_copy_scratch, AssetChangeV3, AssetEventV3};

pub(super) struct Claim {
    pub(super) obligation: Uuid,
    pub(super) graph: Uuid,
    pub(super) prior_sequence: i64,
    pub(super) change: AssetChangeV3,
}

pub(super) fn close_previous(
    storage: &mut storage::Storage,
    options: &OpenOptions,
    mut snapshot: RecoverySnapshot,
) -> Result<RecoverySnapshot, CustodyError> {
    let candidates: Vec<_> = snapshot
        .obligations
        .iter()
        .filter_map(|record| {
            let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
                return None;
            };
            let (member, _) = rolling_copy_scratch(manifest)?;
            (record.owner_id != options.owner.owner_id
                && record.trial_group_id.is_none()
                && members.iter().any(|record| {
                    record.envelope.planned.member_id() == member.uuid()
                        && matches!(&record.envelope.observed,
                            Some(codec_v2::Observed::ScratchAssetsV3 { state })
                            if state.asset.totals.pending_jobs == 1 && state.asset.totals.readers != 0)
                }))
            .then_some(record.obligation_id)
        })
        .collect();
    if candidates.is_empty() {
        return Ok(snapshot);
    }
    // Earlier closures have registered the new owner under the same lock.
    snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    for obligation in candidates {
        if snapshot
            .recovered_r_holders
            .iter()
            .any(|holder| holder.obligation_id == obligation)
            || snapshot
                .recovered_s_holders
                .iter()
                .any(|holder| holder.obligation_id == obligation)
        {
            continue;
        }
        let record = snapshot
            .obligations
            .iter()
            .find(|record| record.obligation_id == obligation)
            .ok_or_else(codec::invalid)?;
        let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
            return Err(codec::invalid());
        };
        let (member, plan) = rolling_copy_scratch(manifest).ok_or_else(codec::invalid)?;
        let Some(codec_v2::Observed::ScratchAssetsV3 { state }) = members
            .iter()
            .find(|record| record.envelope.planned.member_id() == member.uuid())
            .and_then(|record| record.envelope.observed.as_ref())
        else {
            return Err(codec::invalid());
        };
        let Ok(proof) = recovery::prove_previous_namespace_extinction(
            options,
            &storage.connection,
            &snapshot,
            record.owner_id,
        ) else {
            continue;
        };
        let fold = transaction::scratch::bootstrap::restore(
            &storage.connection,
            obligation,
            record.graph_id,
            member,
            plan,
            Some(state),
        )?;
        let Some(pending_read_id) = fold.pending_read_for_extinction() else {
            continue;
        };
        let operation = QueuedOperation {
            id: Uuid::new_v4(),
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            command: Command::ClosePreviousRollingCopyReaders {
                claim: Claim {
                    obligation,
                    graph: record.graph_id,
                    prior_sequence: record.sequence,
                    change: AssetChangeV3 {
                        scratch_member_id: member,
                        asset_id: plan.asset_id,
                        generation_epoch: plan.generation_epoch,
                        previous: state.asset.head.clone(),
                        event: AssetEventV3::RollingCopyReadersExtinctV1 {
                            owner_id: codec_v2::Id::new(proof.owner_id())?,
                            witness_owner_id: codec_v2::Id::new(proof.witness_owner_id())?,
                            closing_owner_id: codec_v2::Id::new(proof.closing_owner_id())?,
                            pending_read_id,
                        },
                    },
                },
                proof,
            },
        };
        match transaction::execute(storage, &operation, options.owner.owner_id) {
            Ok(_) => {}
            // As in planning_exit: a refusal that certainly did not commit
            // leaves this job as it was. Only an unknown COMMIT outcome is a
            // journal fault that aborts startup.
            Err(error) if error.certainty != CommitCertainty::Unknown => {
                tracing::warn!(
                    target: "plurxd::resource_runtime",
                    %obligation,
                    %error,
                    "interrupted rolling copy keeps its readers; their closure was refused"
                );
            }
            Err(error) => return Err(error),
        }
        snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    }
    Ok(snapshot)
}

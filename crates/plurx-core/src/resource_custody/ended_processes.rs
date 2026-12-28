//! Which recovered obligations were nothing but processes, descriptors, tasks
//! and memory of a daemon instance that is proven to have ended.
//!
//! Such an obligation holds nothing any more, so this instance does not charge
//! it, and the journal's producer check does not count it. This is a projection
//! at startup, like the extinct rolling copy's: the journal row keeps its
//! original, unsettled form, and every open derives the answer again from the
//! recorded owners. No settlement is written, because an older release refuses a
//! journal with a proof that it does not know.
//!
//! The caller proves which instances ended
//! (`recovery::exited_previous_instances`): the daemon was PID 1 of a PID
//! namespace that has been destroyed, or it ran on an earlier boot. Here, every
//! member has to be of a kind that cannot outlive that proof:
//!
//! * A direct read has no process of its own. Its only descriptor and its read
//!   threads belong to the daemon, whichever way that ended.
//! * A fixed planning graph has process roots. Its manifest records no
//!   namespace for them, so only the end of the whole boot is accepted here.
//!   The end of a container is settled durably by [`super::planning_exit`].
//!
//! Anything with scratch, output, hardware, a tuner, a remote attempt or any
//! other root stays fully charged for its own reconciliation.
use super::*;
use std::collections::BTreeSet;

fn process_only(record: &ObligationRecord, owner: &OwnerIdentity, current: &OwnerIdentity) -> bool {
    let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
        return false;
    };
    if manifest.owner_id.uuid() != owner.owner_id
        || manifest.graph_id.uuid() != record.graph_id
        // Neither kind can spend any of these.
        || record.resources.hardware_slots != 0
        || record.resources.tuner_slots != 0
        || record.resources.scratch_bytes != 0
    {
        return false;
    }
    if codec_v2::direct_daemon_scope(manifest).is_ok() {
        // Validation binds the descriptor to the manifest's daemon and graph.
        let same_boot = manifest.members.iter().all(|member| match member {
            codec_v2::MemberPlan::DirectSourceV1 { source, .. } => {
                source.filesystem_domain.os_boot == owner.os_boot
            }
            _ => true,
        });
        return same_boot && record.resources.processes == 0;
    }
    planning_exit::earlier_boot_of_same_node(owner, current)
        && codec_v2::planning_namespace_scope(manifest).is_ok()
}

/// `ended` names the instances of which no process is left. The result never
/// names an obligation of `current`, whatever file its descriptors have open.
pub(super) fn select(
    recovered: &RecoverySnapshot,
    current: &OwnerIdentity,
    ended: &BTreeSet<Uuid>,
) -> BTreeSet<Uuid> {
    let reowned = |id: Uuid| {
        recovered
            .recovered_r_holders
            .iter()
            .any(|holder| holder.obligation_id == id)
            || recovered
                .recovered_s_holders
                .iter()
                .any(|holder| holder.obligation_id == id)
    };
    let mut selected = BTreeSet::new();
    let mut occupied = BTreeSet::new();
    for record in &recovered.obligations {
        let released = recovered
            .owners
            .iter()
            .find(|owner| owner.owner_id == record.owner_id)
            .is_some_and(|owner| {
                owner.owner_id != current.owner_id
                    && ended.contains(&owner.owner_id)
                    && record.trial_group_id.is_none()
                    && !reowned(record.obligation_id)
                    && process_only(record, owner, current)
            });
        if released {
            selected.insert(record.obligation_id);
        } else if let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory {
            if let Ok(Some(domain)) = codec_v2::direct_daemon_scope(manifest) {
                occupied.insert(domain.uuid());
            }
        }
    }
    // A read domain stays charged for as long as any source in it does.
    selected.retain(|id| !occupied.contains(id));
    selected
}

#[cfg(test)]
mod tests;

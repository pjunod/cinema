//! What a daemon instance that is proven to have ended still holds.
//!
//! [`select`] names the obligations that were nothing but its processes,
//! descriptors, tasks and memory. Such an obligation holds nothing any more, so
//! this instance does not charge it, and the journal's producer check does not
//! count it. This is a projection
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
//! other root stays charged for its own reconciliation.
//!
//! [`rebooted_producers`] names those of them whose processes a reboot ended:
//! an encode or a copy that ran when the host went down. Its files outlive the
//! reboot and stay charged and protected. Its processes do not, so it takes no
//! producer slot, neither in the ledger nor in the journal's producer check.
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

/// Every member is a local process, or something that a local process or the
/// daemon had open, or a file.
fn local_members_only(manifest: &codec_v2::Manifest) -> bool {
    manifest.attempt_id.is_none()
        && manifest.members.iter().all(|member| match member {
            codec_v2::MemberPlan::LegacyV1 { planned } => matches!(
                planned.adapter,
                Adapter::LinuxCgroupV2
                    | Adapter::ProcessRoot
                    | Adapter::RootPipeTask
                    | Adapter::Scratch
            ),
            _ => true,
        })
}

/// Producers of earlier boots that are not in `released`, the result of
/// [`select`]. Each still has its files, but no process, whatever its root was:
/// unlike the end of a daemon or of a container, a reboot spares none.
///
/// An instance that took the producer over has to be of an earlier boot too.
///
/// A trial keeps its group: an older release refuses a journal with two, so no
/// second trial starts while the first is unsettled. Only its processes ended.
///
/// No row here can also be imported by this instance, which would refund its
/// full recorded vector: an import needs the last holder to be of this boot
/// (`recovery::prove_previous_daemon_exit`).
pub(super) fn rebooted_producers(
    recovered: &RecoverySnapshot,
    current: &OwnerIdentity,
    ended: &BTreeSet<Uuid>,
    released: &BTreeSet<Uuid>,
) -> BTreeSet<Uuid> {
    let rebooted = |id: Uuid| {
        ended.contains(&id)
            && recovered.owners.iter().any(|owner| {
                owner.owner_id == id && planning_exit::earlier_boot_of_same_node(owner, current)
            })
    };
    recovered
        .obligations
        .iter()
        .filter(|record| {
            let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
                return false;
            };
            let id = record.obligation_id;
            record.memory_claim.is_active_producer()
                && record.resources.processes != 0
                && record.resources.tuner_slots == 0
                && manifest.owner_id.uuid() == record.owner_id
                && manifest.graph_id.uuid() == record.graph_id
                && local_members_only(manifest)
                && !released.contains(&id)
                && rebooted(record.owner_id)
                && recovered
                    .recovered_r_holders
                    .iter()
                    .filter(|holder| holder.obligation_id == id)
                    .all(|holder| rebooted(holder.current_owner_id))
                && recovered
                    .recovered_s_holders
                    .iter()
                    .filter(|holder| holder.obligation_id == id)
                    .all(|holder| rebooted(holder.current_owner_id))
        })
        .map(|record| record.obligation_id)
        .collect()
}

#[cfg(test)]
mod tests;

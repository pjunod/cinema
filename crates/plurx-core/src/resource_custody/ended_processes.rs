//! What a daemon instance that is proven to have ended still holds.
//!
//! [`select`] names the obligations that were nothing but its processes,
//! descriptors, tasks and memory. Such an obligation holds nothing any more, so
//! this instance does not charge it. Startup settles direct reads in the
//! journal ([`close_previous`]), because
//! every unsettled row counts toward the journal's limit and each crash leaves
//! more of them. The settlement is an ordinary one: an older release refuses a
//! journal with a proof that it does not know.
//!
//! No ordinary settlement fits a planning graph that a reboot ended, so its rows
//! stay unsettled. For those this is a projection, like the extinct rolling
//! copy's: every open derives the answer again from the recorded owners. The
//! same holds for a direct read that the journal refused to settle. The
//! journal's producer check counts none of these rows either.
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
//! reboot. Startup removes them and settles the row if it can
//! ([`super::container_exit`]); what it leaves stays charged and protected, but
//! takes no producer slot, neither in the ledger nor in the journal's producer
//! check. The caller first takes out each one whose output was written since
//! this kernel started (`container_exit::may_still_write`): its boot id can have
//! been a container manager's own, and its process may still run.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Why no process of an earlier instance is left.
#[derive(Clone, Copy)]
pub(super) enum Proof {
    /// It ran on an earlier boot of this node.
    Reboot,
    /// It was the init of a PID namespace that has been destroyed.
    PidNamespaceEnded,
}

impl Proof {
    /// Part of the recorded request digest: never change these.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Reboot => "reboot",
            Self::PidNamespaceEnded => "pid_namespace_ended",
        }
    }
}

/// One row to settle, whose it was and why it can be.
pub(super) struct EndedRead {
    pub(super) owner: Uuid,
    pub(super) proof: Proof,
    pub(super) closure: container_exit::Closure,
}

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

/// The settlements of all direct reads that [`select`] names, sources before
/// the read domains that they name.
pub(super) fn closures(
    recovered: &RecoverySnapshot,
    current: &OwnerIdentity,
    ended: &BTreeSet<Uuid>,
) -> Result<Vec<EndedRead>, CustodyError> {
    let selected = select(recovered, current, ended);
    let (mut sources, mut domains) = (Vec::new(), Vec::new());
    for record in &recovered.obligations {
        let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
            continue;
        };
        if !selected.contains(&record.obligation_id) {
            continue;
        }
        let Ok(domain) = codec_v2::direct_daemon_scope(manifest) else {
            continue;
        };
        let rebooted = recovered.owners.iter().any(|owner| {
            owner.owner_id == record.owner_id
                && planning_exit::earlier_boot_of_same_node(owner, current)
        });
        let read = EndedRead {
            owner: record.owner_id,
            // The only two that `recovery::exited_previous_instances` accepts.
            proof: if rebooted {
                Proof::Reboot
            } else {
                Proof::PidNamespaceEnded
            },
            closure: container_exit::Closure {
                obligation: record.obligation_id,
                graph: record.graph_id,
                prior_sequence: record.sequence,
                changes: vec![],
                settlement: settlement(manifest, members)?,
            },
        };
        if domain.is_some() {
            sources.push(read);
        } else {
            domains.push(read);
        }
    }
    sources.append(&mut domains);
    Ok(sources)
}

/// The kernel closed every descriptor of the daemon when it ended, so a source
/// that may have been opened is recorded as closed. The format has no other
/// fact for it: `DomainExtinct` is refused for a direct source. For one,
/// `ActualOwnedClose` therefore means that its descriptor no longer exists, not
/// that it was seen open, and no validation may ask for an observation.
fn settlement(
    manifest: &codec_v2::Manifest,
    members: &[TypedMemberRecord],
) -> Result<codec_v2::Settlement, CustodyError> {
    let operation_id = codec_v2::Id::new(Uuid::new_v4())?;
    let ([planned], [member]) = (manifest.members.as_slice(), members) else {
        return Err(codec::invalid());
    };
    let fact = match planned {
        codec_v2::MemberPlan::DirectSourceV1 { source, .. } => {
            let never_armed = member.phase == "planned";
            let close = |copy| {
                if never_armed {
                    codec_v2::CopyClosed::ProvenNeverAcquired { copy, operation_id }
                } else {
                    codec_v2::CopyClosed::ActualOwnedClose { copy, operation_id }
                }
            };
            codec_v2::ClosedFact::DirectSourceV1 {
                holder_id: source.holder_id,
                copies: source.planned_copies.iter().cloned().map(close).collect(),
            }
        }
        codec_v2::MemberPlan::DirectReadDomainV1 { domain, .. } => {
            codec_v2::ClosedFact::DirectReadDomainV1 {
                domain_id: domain.domain_id,
                close_operation_id: operation_id,
            }
        }
        _ => return Err(codec::invalid()),
    };
    Ok(codec_v2::Settlement {
        version: 2,
        owner_id: manifest.owner_id,
        graph_id: manifest.graph_id,
        operation_id,
        members: vec![codec_v2::MemberDisposition::Closed {
            member_id: codec_v2::Id::new(planned.member_id())?,
            fact,
        }],
    })
}

/// Settle the direct reads of every earlier instance that is proven to have
/// ended. Runs after [`super::direct_exit::close_previous`] registered the
/// current owner, under the same held installation lock.
#[cfg(target_os = "linux")]
pub(super) fn close_previous(
    storage: &mut storage::Storage,
    options: &OpenOptions,
    snapshot: RecoverySnapshot,
) -> Result<RecoverySnapshot, CustodyError> {
    close_proven(
        storage,
        options.owner.owner_id,
        snapshot,
        |tx, recovered| {
            let ended = recovery::exited_previous_instances(options, tx)?;
            closures(recovered, &options.owner, &ended)
        },
    )
}

/// A refusal does not stop the start: it leaves the rows as they were.
pub(super) fn close_proven(
    storage: &mut storage::Storage,
    current: Uuid,
    snapshot: RecoverySnapshot,
    ended: impl FnOnce(&rusqlite::Connection, &RecoverySnapshot) -> Result<Vec<EndedRead>, CustodyError>,
) -> Result<RecoverySnapshot, CustodyError> {
    let left = snapshot.obligations.iter().any(|record| {
        record.owner_id != current
            && matches!(&record.inventory, ObligationInventory::TypedV2 { manifest, .. }
                if codec_v2::direct_daemon_scope(manifest).is_ok())
    });
    if !left {
        return Ok(snapshot);
    }
    match transaction::ended_processes::close(storage, current, ended) {
        Ok(reads) if reads.is_empty() => return Ok(snapshot),
        Ok(reads) => log_settled(&reads),
        // They are not charged in any case, and the next start tries again.
        Err(error) => {
            tracing::warn!(
                target: "plurxd::resource_runtime",
                %error,
                "the journal did not settle the direct reads of ended runs; they still take journal rows"
            );
        }
    }
    // This also settles whether an uncertain commit happened. If the journal
    // cannot be read any more, no charge is certain and no daemon may start.
    transaction::snapshot(&storage.connection, &storage.witness)
}

/// One line for each ended run, which names at most this many of its rows.
const LOGGED_OBLIGATIONS: usize = 16;

fn log_settled(reads: &[EndedRead]) {
    let mut runs = BTreeMap::<Uuid, Vec<&EndedRead>>::new();
    for read in reads {
        runs.entry(read.owner).or_default().push(read);
    }
    for (previous_owner, reads) in runs {
        let obligations: Vec<_> = reads
            .iter()
            .take(LOGGED_OBLIGATIONS)
            .map(|read| read.closure.obligation.to_string())
            .collect();
        tracing::info!(
            target: "plurxd::resource_runtime",
            %previous_owner,
            proof = reads[0].proof.name(),
            rows = reads.len(),
            ?obligations,
            "settled the direct reads of an ended run"
        );
    }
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
pub(super) mod tests;

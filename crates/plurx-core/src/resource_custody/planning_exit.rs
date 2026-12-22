//! Startup-only closure of fixed planning P/M graphs whose original daemon
//! was the init (PID 1) of a PID namespace that has since been destroyed.
//!
//! Kernel facts this relies on: a PID namespace has exactly one init for its
//! whole life and PID 1 is never reused inside it; every process the init or
//! its descendants fork stays in that namespace or a nested one (setns can
//! only enter a descendant namespace); a namespace with any live or zombie
//! member stays allocated; and the nsfs inode of an allocated namespace is
//! unique among allocated namespaces on that boot. So if a daemon registered
//! LATER on the same boot was itself PID 1 of a namespace with the SAME nsfs
//! token, the original owner's namespace had already been freed, and every
//! process of the original graph, with every descendant regardless of session
//! or process group, had ended. Nothing here reopens a native object or mints
//! a current-runtime refund capability.
use super::*;

const PID_NAMESPACE_PROVIDER: &str = "linux_kernel_pid_namespace_v1";

fn known_linux_boot(boot: &BootIdentity) -> Option<Uuid> {
    match boot {
        BootIdentity::Known {
            value,
            provider,
            version: 1,
        } if provider == "linux_kernel_boot_id" && !value.is_nil() => Some(*value),
        _ => None,
    }
}

/// Pure comparison of two recorded owner identities. `witness` must also be
/// registered after `old` in journal order; callers check that separately
/// with [`registration_rank`]. Unknown boot, unknown namespace, a non-init
/// owner or an earlier/equal witness start all refuse.
pub(super) fn recycled_init_namespace(old: &OwnerIdentity, witness: &OwnerIdentity) -> bool {
    let (Some(old_boot), Some(witness_boot)) = (
        known_linux_boot(&old.os_boot),
        known_linux_boot(&witness.os_boot),
    ) else {
        return false;
    };
    let markers = (
        old.daemon_process.creation_marker,
        witness.daemon_process.creation_marker,
    );
    old.owner_id != witness.owner_id
        && old_boot == witness_boot
        && old.node_id == witness.node_id
        && old.cluster_id == witness.cluster_id
        && [old, witness].iter().all(|owner| {
            owner.platform_domain.platform == "linux"
                && owner.platform_domain.continuity_provider.as_deref()
                    == Some(PID_NAMESPACE_PROVIDER)
                && owner
                    .platform_domain
                    .namespace
                    .as_deref()
                    .is_some_and(|token| !token.is_empty())
                && owner.daemon_process.version == 1
                && owner.daemon_process.domain == "local_process_observation_v1"
                // The recorded PID is the daemon's own namespace-local PID.
                && owner.daemon_process.pid == 1
        })
        && old.platform_domain.namespace == witness.platform_domain.namespace
        // Same-boot start ticks. A distinct, strictly later start is a second
        // ordering check beside journal registration order, never a substitute.
        && matches!(markers, (Some(old), Some(witness)) if old != 0 && witness > old)
}

/// Positive evidence that the old owner's init, and with it every process of
/// its PID namespace, has exited. Pure comparison of recorded owners; the
/// caller checks journal registration order (`witness` strictly after `old`).
///
/// Either form suffices:
///
/// * [`recycled_init_namespace`]: a later same-boot init recorded the same
///   nsfs token, so the old namespace had already been freed.
/// * [`later_init_of_distinct_namespace`]: a later same-boot daemon that is
///   init of a different PID namespace registered under the installation lock.
///
/// The second form is the one ordinary restarts produce. Container restarts
/// get fresh namespace inodes, so waiting for a recycled token alone would
/// leave an interrupted job's custody held forever.
pub(crate) fn previous_init_exited(old: &OwnerIdentity, witness: &OwnerIdentity) -> bool {
    recycled_init_namespace(old, witness) || later_init_of_distinct_namespace(old, witness)
}

/// Every daemon instance holds the installation lock (`DAEMON_LOCK_FILENAME`,
/// an exclusive OFD lock on a CLOEXEC descriptor) from before its owner row is
/// inserted until its process exits: `plurxd` leaks one duplicate of the lock
/// as soon as it owns the store, so a graceful shutdown that drops the store
/// does not release it early. Owner rows are only inserted under that held
/// lock. An embedder that reopens a directory by dropping its handles stays in
/// the same process and hence the same PID namespace. So a strictly later owner
/// registered on the same boot as init of a *different* PID namespace proves
/// the old daemon had released the lock by exiting. The old daemon was init
/// (PID 1) of its namespace, and an init's exit makes the kernel SIGKILL every
/// remaining member of that namespace (pid_namespaces(7)), with every
/// descendant regardless of session or process group. No member can run user
/// code again; nothing here reopens a native object or mints a refund
/// capability.
fn later_init_of_distinct_namespace(old: &OwnerIdentity, witness: &OwnerIdentity) -> bool {
    let (Some(old_boot), Some(witness_boot)) = (
        known_linux_boot(&old.os_boot),
        known_linux_boot(&witness.os_boot),
    ) else {
        return false;
    };
    let markers = (
        old.daemon_process.creation_marker,
        witness.daemon_process.creation_marker,
    );
    old.owner_id != witness.owner_id
        && old_boot == witness_boot
        && old.node_id == witness.node_id
        && old.cluster_id == witness.cluster_id
        && [old, witness]
            .iter()
            .all(|owner| init_of_recorded_namespace(owner))
        && old.platform_domain.namespace != witness.platform_domain.namespace
        && matches!(markers, (Some(old), Some(witness)) if old != 0 && witness > old)
}

fn init_of_recorded_namespace(owner: &OwnerIdentity) -> bool {
    owner.platform_domain.platform == "linux"
        && owner.platform_domain.continuity_provider.as_deref() == Some(PID_NAMESPACE_PROVIDER)
        && owner
            .platform_domain
            .namespace
            .as_deref()
            .is_some_and(|token| !token.is_empty())
        && owner.daemon_process.version == 1
        && owner.daemon_process.domain == "local_process_observation_v1"
        && owner.daemon_process.pid == 1
}

/// Both boot identities are known Linux kernel boot ids of one node, and they
/// differ. Pure comparison of recorded owners; journal order is the caller's.
pub(super) fn earlier_boot_of_same_node(old: &OwnerIdentity, current: &OwnerIdentity) -> bool {
    matches!(
        (known_linux_boot(&old.os_boot), known_linux_boot(&current.os_boot)),
        (Some(old_boot), Some(current_boot)) if old_boot != current_boot
    ) && old.owner_id != current.owner_id
        && old.node_id == current.node_id
        && old.cluster_id == current.cluster_id
        && old.platform_domain.platform == "linux"
        && current.platform_domain.platform == "linux"
}

/// Owner rows are only ever inserted, one per daemon instance, under the held
/// installation lock; their rowid is the journal's registration order.
pub(super) fn registration_rank(
    connection: &rusqlite::Connection,
    owner_id: Uuid,
) -> Result<i64, CustodyError> {
    Ok(connection.query_row(
        "SELECT rowid FROM owners WHERE owner_id=?1",
        [owner_id.as_bytes()],
        |row| row.get(0),
    )?)
}

/// Every recorded owner with its registration rank. Reconstruction keeps only
/// the owners active custody names, so a witness is read from the table.
#[cfg(target_os = "linux")]
pub(super) fn recorded_owners(
    connection: &rusqlite::Connection,
) -> Result<Vec<(i64, OwnerIdentity)>, CustodyError> {
    let mut statement = connection.prepare(
        "SELECT rowid,owner_id,node_id,cluster_id,os_boot_json,daemon_process_json,platform_domain_json FROM owners ORDER BY rowid",
    )?;
    let mut rows = statement.query([])?;
    let mut owners = Vec::new();
    while let Some(row) = rows.next()? {
        let owner = OwnerIdentity {
            owner_id: codec::uuid_from_bytes(&row.get::<_, Vec<u8>>(1)?)?,
            node_id: row.get(2)?,
            cluster_id: row.get(3)?,
            os_boot: codec::decode(&row.get::<_, String>(4)?)?,
            daemon_process: codec::decode(&row.get::<_, String>(5)?)?,
            platform_domain: codec::decode(&row.get::<_, String>(6)?)?,
        };
        transaction::validate_owner(&owner)?;
        owners.try_reserve(1).map_err(|_| {
            CustodyError::new(ErrorKind::Exhausted, "recorded owner bound unavailable")
        })?;
        owners.push((row.get(0)?, owner));
    }
    Ok(owners)
}

#[cfg(target_os = "linux")]
pub(super) struct Claim {
    pub(super) kind: codec_v2::PlanningNamespaceExitKind,
    pub(super) obligation: Uuid,
    pub(super) graph: Uuid,
    pub(super) prior_operation: Uuid,
    pub(super) prior_sequence: i64,
}

/// Runs after [`super::direct_exit::close_previous`] registered the current
/// owner, under the same held installation lock. P graphs close before their
/// M companions, preserving the ordinary P-then-M settlement order.
#[cfg(target_os = "linux")]
pub(super) fn close_previous(
    storage: &mut storage::Storage,
    options: &OpenOptions,
    mut snapshot: RecoverySnapshot,
) -> Result<RecoverySnapshot, CustodyError> {
    let in_scope = |snapshot: &RecoverySnapshot, scope: codec_v2::PlanningScope| {
        snapshot
            .obligations
            .iter()
            .filter_map(|record| {
                let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
                    return None;
                };
                (record.phase != Phase::Settled
                    && record.trial_group_id.is_none()
                    && record.owner_id != options.owner.owner_id
                    && codec_v2::planning_namespace_scope(manifest).ok() == Some(scope))
                .then_some(record.obligation_id)
            })
            .collect::<Vec<_>>()
    };
    let scopes = [
        codec_v2::PlanningScope::Probe,
        codec_v2::PlanningScope::Metadata,
    ];
    if scopes
        .iter()
        .all(|scope| in_scope(&snapshot, *scope).is_empty())
    {
        return close_previous_retired_rolling_copies(storage, options, snapshot);
    }
    // The caller's image predates the current owner's registration.
    snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    for scope in scopes {
        for obligation in in_scope(&snapshot, scope) {
            let Some(record) = snapshot
                .obligations
                .iter()
                .find(|r| r.obligation_id == obligation)
            else {
                continue;
            };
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
            let Ok(proof) = recovery::prove_previous_namespace_extinction(
                options,
                &storage.connection,
                &snapshot,
                record.owner_id,
            ) else {
                // An unproven, live or foreign owner remains fully charged.
                // Other independent positive closures still proceed.
                continue;
            };
            let prior_operation: Vec<u8> = storage.connection.query_row(
                "SELECT last_operation_id FROM obligations WHERE obligation_id=?1",
                [obligation.as_bytes()],
                |row| row.get(0),
            )?;
            let operation = QueuedOperation {
                id: Uuid::new_v4(),
                deadline: Instant::now() + std::time::Duration::from_secs(30),
                command: Command::ClosePreviousPlanning {
                    claim: Claim {
                        kind: codec_v2::PlanningNamespaceExitKind::PlanningPidNamespaceExtinctV1,
                        obligation,
                        graph: record.graph_id,
                        prior_operation: codec::uuid_from_bytes(&prior_operation)?,
                        prior_sequence: record.sequence,
                    },
                    proof,
                },
            };
            // As for direct exits, a storage/unknown COMMIT error aborts
            // startup with the original durable hold still authoritative.
            let OperationResult::Changed(ack) =
                transaction::execute(storage, &operation, options.owner.owner_id)?
            else {
                return Err(codec::invalid());
            };
            if ack.obligation_id != obligation || ack.phase != Phase::Settled {
                return Err(codec::invalid());
            }
            snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
        }
    }
    close_previous_retired_rolling_copies(storage, options, snapshot)
}

/// A rolling-copy graph whose scratch member's own fold already reached
/// RetiredClosed with nothing left on disk, whose daemon then exited before
/// the graph's final settlement committed. Copy close commits those two steps
/// separately, so any daemon exit between them (a restart, redeploy or crash)
/// leaves exactly this state. Every other member is process-local to the
/// original daemon's PID namespace, so a proven init exit closes them; the
/// journal command re-derives the scratch fold before it settles.
#[cfg(target_os = "linux")]
fn close_previous_retired_rolling_copies(
    storage: &mut storage::Storage,
    options: &OpenOptions,
    snapshot: RecoverySnapshot,
) -> Result<RecoverySnapshot, CustodyError> {
    let candidates: Vec<Uuid> = snapshot
        .obligations
        .iter()
        .filter(|record| {
            record.phase != Phase::Settled
                && record.trial_group_id.is_none()
                && record.owner_id != options.owner.owner_id
                && retired_rolling_copy_candidate(record, &snapshot)
        })
        .map(|record| record.obligation_id)
        .collect();
    if candidates.is_empty() {
        return Ok(snapshot);
    }
    // The caller's image may predate the current owner's registration.
    let mut snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    for obligation in candidates {
        let Some(record) = snapshot
            .obligations
            .iter()
            .find(|r| r.obligation_id == obligation && r.phase != Phase::Settled)
        else {
            continue;
        };
        let Ok(proof) = recovery::prove_previous_namespace_extinction(
            options,
            &storage.connection,
            &snapshot,
            record.owner_id,
        ) else {
            // Unproven: this one graph stays charged and held. It never
            // blocks other closures or the daemon's startup.
            continue;
        };
        let prior_operation: Vec<u8> = storage.connection.query_row(
            "SELECT last_operation_id FROM obligations WHERE obligation_id=?1",
            [obligation.as_bytes()],
            |row| row.get(0),
        )?;
        let operation = QueuedOperation {
            id: Uuid::new_v4(),
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            command: Command::ClosePreviousPlanning {
                claim: Claim {
                    kind: codec_v2::PlanningNamespaceExitKind::RollingCopyPidNamespaceExtinctV1,
                    obligation,
                    graph: record.graph_id,
                    prior_operation: codec::uuid_from_bytes(&prior_operation)?,
                    prior_sequence: record.sequence,
                },
                proof,
            },
        };
        match transaction::execute(storage, &operation, options.owner.owner_id) {
            Ok(OperationResult::Changed(ack))
                if ack.obligation_id == obligation && ack.phase == Phase::Settled => {}
            // A refusal that certainly did not commit leaves only this graph
            // held and charged; it must never stop the daemon. An unknown
            // COMMIT outcome is a journal fault and still aborts startup.
            Err(error) if error.certainty != CommitCertainty::Unknown => {
                tracing::warn!(
                    target: "plurxd::resource_runtime",
                    %obligation,
                    %error,
                    "interrupted rolling copy stays held; its exit settlement was refused"
                );
            }
            Err(error) => return Err(error),
            Ok(_) => return Err(codec::invalid()),
        }
        snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    }
    Ok(snapshot)
}

/// Snapshot pre-filter only; the journal command re-checks everything,
/// including the scratch fold from original history.
#[cfg(target_os = "linux")]
fn retired_rolling_copy_candidate(record: &ObligationRecord, snapshot: &RecoverySnapshot) -> bool {
    let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
        return false;
    };
    let Some(owner) = snapshot
        .owners
        .iter()
        .find(|owner| owner.owner_id == record.owner_id)
    else {
        return false;
    };
    if snapshot
        .recovered_r_holders
        .iter()
        .any(|holder| holder.obligation_id == record.obligation_id)
        || snapshot
            .recovered_s_holders
            .iter()
            .any(|holder| holder.obligation_id == record.obligation_id)
        || snapshot
            .retained_assets
            .iter()
            .any(|asset| asset.obligation_id == record.obligation_id)
        || recovery::rolling_copy_local_output(
            manifest,
            owner,
            record.graph_id,
            snapshot.installation_id,
        )
        .is_none()
    {
        return false;
    }
    let Some((scratch, _)) = codec_v2::scratch::bootstrap::rolling_copy_scratch(manifest) else {
        return false;
    };
    members.iter().any(|member| {
        member.envelope.planned.member_id() == scratch.uuid()
            && matches!(&member.envelope.observed,
                Some(codec_v2::Observed::ScratchAssetsV3 { state })
                if transaction::scratch_retired_closed(state))
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const BOOT: &str = "5a1d0c3e-7f42-4b8e-9d61-2c9e0f4a7b13";

    /// The shape recorded on the stuck node: every daemon was PID 1 of its
    /// container's private PID namespace on one boot.
    pub(in crate::resource_custody) fn init_owner(namespace: &str, marker: u64) -> OwnerIdentity {
        OwnerIdentity {
            owner_id: Uuid::new_v4(),
            node_id: "fixture-node".into(),
            cluster_id: "fixture-cluster".into(),
            os_boot: BootIdentity::Known {
                value: Uuid::parse_str(BOOT).unwrap(),
                provider: "linux_kernel_boot_id".into(),
                version: 1,
            },
            daemon_process: ProcessIdentity {
                version: 1,
                pid: 1,
                creation_marker: Some(marker),
                domain: "local_process_observation_v1".into(),
            },
            platform_domain: PlatformDomain {
                version: 1,
                platform: "linux".into(),
                host_identity: None,
                namespace: Some(namespace.into()),
                continuity_provider: Some(PID_NAMESPACE_PROVIDER.into()),
            },
        }
    }

    #[test]
    fn later_same_boot_init_of_the_same_namespace_token_proves_the_old_namespace_freed() {
        let old = init_owner("7:4026532757", 89_914_803);
        let witness = init_owner("7:4026532757", 89_920_990);
        assert!(recycled_init_namespace(&old, &witness));
        // The relation is ordered: an earlier init proves nothing later.
        assert!(!recycled_init_namespace(&witness, &old));
    }

    /// The stuck-node incident: every restart got a fresh namespace inode, so no
    /// recycled token ever appeared and the old graph stayed held forever.
    #[test]
    fn later_same_boot_init_of_a_distinct_namespace_proves_the_old_init_exited() {
        let old = init_owner("7:4026532760", 89_914_803);
        let later = init_owner("7:4026532811", 89_920_990);
        assert!(!recycled_init_namespace(&old, &later));
        assert!(previous_init_exited(&old, &later));
        assert!(!previous_init_exited(&later, &old));
        // The recycled-token form still proves it as before.
        assert!(previous_init_exited(
            &old,
            &init_owner("7:4026532760", 89_920_990)
        ));
    }

    #[test]
    fn distinct_namespace_exit_refuses_every_weaker_identity() {
        let old = init_owner("7:4026532760", 89_914_803);
        let later = init_owner("7:4026532811", 89_920_990);
        let refuses = |change: &dyn Fn(&mut OwnerIdentity, &mut OwnerIdentity)| {
            let (mut old, mut later) = (old.clone(), later.clone());
            change(&mut old, &mut later);
            !later_init_of_distinct_namespace(&old, &later)
        };
        // Same namespace is an in-process successor or a recycled token, never
        // this form.
        assert!(refuses(
            &|o, w| w.platform_domain.namespace = o.platform_domain.namespace.clone()
        ));
        // A non-init daemon's exit does not take its namespace's members.
        assert!(refuses(&|o, _| o.daemon_process.pid = 2));
        assert!(refuses(&|_, w| w.daemon_process.pid = 2));
        assert!(refuses(&|o, w| w.owner_id = o.owner_id));
        assert!(refuses(&|_, w| w.daemon_process.creation_marker = Some(1)));
        assert!(refuses(&|_, w| w.daemon_process.creation_marker = None));
        assert!(refuses(&|o, _| o.daemon_process.creation_marker = Some(0)));
        assert!(refuses(&|_, w| w.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        }));
        assert!(refuses(&|o, _| o.platform_domain.namespace = None));
        assert!(refuses(
            &|_, w| w.platform_domain.namespace = Some(String::new())
        ));
        assert!(refuses(&|o, _| o.platform_domain.continuity_provider = None));
        assert!(refuses(&|_, w| w.platform_domain.platform = "macos".into()));
        assert!(refuses(&|_, w| w.daemon_process.domain = "other".into()));
        assert!(refuses(&|_, w| w.node_id = "other-node".into()));
        assert!(refuses(&|_, w| w.cluster_id = "other-cluster".into()));
    }

    #[test]
    fn every_incomplete_or_contradicting_identity_refuses() {
        let old = init_owner("7:4026532757", 89_914_803);
        let witness = init_owner("7:4026532757", 89_920_990);
        let refuses = |change: &dyn Fn(&mut OwnerIdentity, &mut OwnerIdentity)| {
            let (mut old, mut witness) = (old.clone(), witness.clone());
            change(&mut old, &mut witness);
            !recycled_init_namespace(&old, &witness)
        };
        // A different token says nothing about the old namespace's life.
        assert!(refuses(
            &|_, w| w.platform_domain.namespace = Some("7:4026532774".into())
        ));
        // Only an init's death takes every member with it.
        assert!(refuses(&|o, _| o.daemon_process.pid = 2));
        assert!(refuses(&|_, w| w.daemon_process.pid = 2));
        // The same daemon instance, or the same process, is not a witness.
        assert!(refuses(&|o, w| w.owner_id = o.owner_id));
        assert!(refuses(
            &|o, w| w.daemon_process.creation_marker = o.daemon_process.creation_marker
        ));
        assert!(refuses(&|_, w| w.daemon_process.creation_marker = None));
        assert!(refuses(&|o, _| o.daemon_process.creation_marker = Some(0)));
        // Namespace tokens are only comparable within one known boot.
        assert!(refuses(&|_, w| w.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        }));
        assert!(refuses(&|o, _| o.os_boot = BootIdentity::Unknown {
            reason: "fixture".into()
        }));
        assert!(refuses(&|o, w| {
            o.platform_domain.namespace = None;
            w.platform_domain.namespace = None;
        }));
        assert!(refuses(&|o, _| o.platform_domain.continuity_provider = None));
        assert!(refuses(&|_, w| w.platform_domain.platform = "macos".into()));
        assert!(refuses(&|_, w| w.daemon_process.domain = "other".into()));
        assert!(refuses(&|_, w| w.node_id = "other-node".into()));
    }
}

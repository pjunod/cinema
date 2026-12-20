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
        return Ok(snapshot);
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
    Ok(snapshot)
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

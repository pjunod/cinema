//! Authored runtime integration regressions; compile only until final review.
use super::*;
use crate::adaptive_resources::{CleanupAuthority, PhysicalCloseReceipt, WorkloadDemand};
use crate::resource_custody::{
    Adapter, DaemonLockGuard, FamilyEdge, FamilyRequest, InstallationContext, Manifest, MemberKind,
    NewObligation, ObligationRecord, OperationResult, PlannedMember, PrepareBatch, RecoveryMethod,
    RoleTarget,
};
use std::time::Duration;

fn vector(value: u64) -> ResourceVector {
    ResourceVector {
        cpu_ns_per_second: value,
        peak_memory_bytes: value,
        handles: value,
        processes: value,
        hardware_slots: value,
        tuner_slots: value,
        scratch_bytes: value,
    }
}

fn manifest(owner: Uuid) -> Manifest {
    Manifest {
        version: 1,
        owner_id: owner,
        graph_id: Uuid::new_v4(),
        attempt_id: None,
        members: vec![PlannedMember {
            member_id: Uuid::new_v4(),
            kind: MemberKind::Root,
            adapter: Adapter::ProcessRoot,
            adapter_version: 1,
            domain: "runtime-fixture".into(),
            locator: "unexecuted-root-slot".into(),
            recovery: RecoveryMethod::LiveOnly {
                reason: "no positive fixture backend".into(),
            },
            owned_by: None,
            depends_on: Vec::new(),
            maximum_cardinality: 1,
            protected_paths: Vec::new(),
        }],
    }
}

fn snapshot(phases: &[Phase], trial: bool) -> RecoverySnapshot {
    let owner = daemon_owner("fixture-node".into(), "fixture-cluster".into());
    let trial_id = trial.then(Uuid::new_v4);
    let family = Uuid::new_v4();
    let obligations: Vec<_> = phases
        .iter()
        .map(|phase| {
            let manifest = manifest(owner.owner_id);
            ObligationRecord {
                obligation_id: Uuid::new_v4(),
                graph_id: manifest.graph_id,
                owner_id: owner.owner_id,
                allocation_epoch: u64::MAX,
                resources: vector(2),
                memory_claim: crate::adaptive_resources::MemoryClaim::default(),
                trial_group_id: trial_id,
                phase: *phase,
                sequence: 1,
                inventory: crate::resource_custody::ObligationInventory::LegacyV1 {
                    manifest,
                    members: Vec::new(),
                },
                hold_reason: None,
                cleanup_only: true,
            }
        })
        .collect();
    let families: Vec<FamilyEdge> = obligations
        .iter()
        .enumerate()
        .map(|(index, record)| FamilyEdge {
            family_id: if index < 3 { family } else { Uuid::new_v4() },
            role: [Role::Video, Role::Audio, Role::Companion][index % 3],
            obligation_id: record.obligation_id,
        })
        .collect();
    RecoverySnapshot {
        journal_id: Uuid::new_v4(),
        installation_id: Uuid::new_v4(),
        family_authority: crate::resource_custody::FamilyAuthority::from_validated_rows(
            families.len() as u64,
            crate::resource_custody::family_edges_digest(&families),
            &families,
        ),
        families,
        total: vector(u64::try_from(phases.len()).expect("fixture count") * 2),
        obligations,
        trial_groups: trial_id.into_iter().collect(),
        protected_paths: Vec::new(),
        recovered_s_holders: Vec::new(),
        recovered_r_holders: Vec::new(),
        owners: vec![owner],
        retained_assets: Vec::new(),
    }
}

#[test]
fn every_persisted_phase_restores_full_cleanup_only_unknown_held_above_new_cap() {
    let recovered = snapshot(
        &[
            Phase::Prepared,
            Phase::AcquisitionPossible,
            Phase::Sealed,
            Phase::UnknownHeld,
        ],
        false,
    );
    assert!(recovered
        .obligations
        .iter()
        .all(|record| record.allocation_epoch == u64::MAX));
    let (ledger, bindings) = restore_accounting(10, Metric::Known(vector(1)), &recovered)
        .expect("over-cap holds must not be clamped or discarded");
    let held = ledger.snapshot().expect("held snapshot");
    assert_eq!(held.used, vector(8));
    assert_eq!(held.held, 4);
    assert_eq!(held.unknown_held, 4);
    assert_eq!(bindings.len(), 4);
    assert!(ledger
        .retained_physical_graphs()
        .expect("no synthetic graph")
        .is_empty());
    assert!(ledger
        .reserve(WorkloadDemand {
            resources: Metric::Known(vector(1)),
            limit_epoch: 10,
            trial: false,
        })
        .is_err());
    assert!(ledger
        .inner
        .lock()
        .expect("private state")
        .entries
        .values()
        .all(|entry| {
            entry.binding.allocation_epoch == 10
                && entry.state == ReservationState::UnknownHeld
                && entry.custody.is_none()
        }));
}

#[test]
fn shared_family_edges_count_once_and_all_trial_members_keep_the_latch() {
    let mut recovered = snapshot(&[Phase::Sealed, Phase::Prepared], true);
    // Every recovered process root carries an unknown kernel-task peak and the
    // ledger admits at most one such producer (fdda9a593). Keep the shared
    // audio obligation rootless and probe without a root, so the trial latch,
    // not task serialization, is what refuses the probe.
    recovered.obligations[1].resources.processes = 0;
    recovered.total.processes -= 2;
    recovered.families.push(FamilyEdge {
        family_id: Uuid::new_v4(),
        role: Role::Audio,
        obligation_id: recovered.obligations[1].obligation_id,
    });
    // The journal digest binds the complete edge set (ee8cc4674); an edge
    // added after the snapshot was built must be covered by a fresh digest.
    recovered.family_authority = crate::resource_custody::FamilyAuthority::from_validated_rows(
        recovered.families.len() as u64,
        crate::resource_custody::family_edges_digest(&recovered.families),
        &recovered.families,
    );
    let (ledger, _) =
        restore_accounting(1, Metric::Known(vector(100)), &recovered).expect("shared full edges");
    let held = ledger.snapshot().expect("snapshot");
    assert_eq!(
        held.used,
        ResourceVector {
            processes: 2,
            ..vector(4)
        }
    );
    assert_eq!(held.held, 2);
    assert!(held.trial_held);
    assert_eq!(
        ledger
            .inner
            .lock()
            .expect("trial state")
            .trial
            .as_ref()
            .expect("latch")
            .len(),
        2
    );
    assert!(matches!(
        ledger.reserve(WorkloadDemand {
            resources: Metric::Known(ResourceVector {
                processes: 0,
                ..vector(1)
            }),
            limit_epoch: 1,
            trial: true,
        }),
        Err(AdmissionRefusal::TrialAlreadyHeld)
    ));
}

#[test]
fn truncated_totals_trials_and_family_edges_never_construct_empty_accounting() {
    let good = snapshot(&[Phase::Prepared, Phase::Sealed], true);
    let mut bad = good.clone();
    bad.total = ResourceVector::default();
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
    bad = good.clone();
    bad.trial_groups.clear();
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
    bad = good.clone();
    bad.obligations[0].cleanup_only = false;
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
    bad = good.clone();
    bad.families.pop();
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
    bad = good.clone();
    bad.obligations[0].phase = Phase::Settled;
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
    bad = good.clone();
    bad.obligations[1].resources = vector(u64::MAX);
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
    bad = good;
    bad.families.push(bad.families[0].clone());
    assert!(restore_accounting(1, Metric::Known(vector(100)), &bad).is_err());
}

#[test]
fn restored_binding_is_fresh_and_an_old_receipt_cannot_refund_it() {
    let recovered = snapshot(&[Phase::Sealed], false);
    let (old, old_bindings) =
        restore_accounting(0, Metric::Known(vector(100)), &recovered).expect("old");
    let (new, new_bindings) =
        restore_accounting(0, Metric::Known(vector(1)), &recovered).expect("new");
    let obligation = recovered.obligations[0].obligation_id;
    assert_eq!(recovered.obligations[0].allocation_epoch, u64::MAX);
    assert_eq!(old_bindings[&obligation].allocation_epoch, 0);
    assert_eq!(new_bindings[&obligation].allocation_epoch, 0);
    assert_ne!(old_bindings[&obligation], new_bindings[&obligation]);
    let cleanup = CleanupAuthority {
        ledger: new.clone(),
        binding: new_bindings[&obligation],
    };
    assert_eq!(
        cleanup
            .close(PhysicalCloseReceipt {
                binding: old_bindings[&obligation],
                #[cfg(target_os = "linux")]
                _recovered_r: None,
            })
            .map_err(|rejected| rejected.reason),
        Err(AdmissionRefusal::ReceiptMismatch)
    );
    assert_eq!(new.snapshot().expect("new still held").used, vector(2));
    assert_eq!(old.snapshot().expect("old unchanged").used, vector(2));
}

#[test]
fn daemon_owner_uses_actual_graph_process_instance_and_only_pid_namespace_continuity() {
    let owner = daemon_owner("fixture-node".into(), "fixture-cluster".into());
    let ledger = ResourceLedger::new(1, Metric::Known(vector(100))).expect("ledger");
    let (reservation, _) = ledger
        .reserve(WorkloadDemand {
            resources: Metric::Known(vector(2)),
            limit_epoch: 1,
            trial: false,
        })
        .expect("reservation");
    let graph = reservation.into_physical_graph().expect("graph");
    assert_eq!(owner.owner_id, graph.identity().process_instance);
    assert_eq!(owner.daemon_process.pid, std::process::id());
    assert!(owner.platform_domain.host_identity.is_none());
    // fdda9a593: the only continuity claimed is the observed PID namespace,
    // never a host identity, configured node ID or sampled wall clock.
    #[cfg(target_os = "linux")]
    let expected = crate::resource_custody::recovery::current_pid_namespace_token()
        .map(|_| crate::resource_custody::recovery::PID_NAMESPACE_PROVIDER.to_owned());
    #[cfg(not(target_os = "linux"))]
    let expected: Option<String> = None;
    assert_eq!(owner.platform_domain.continuity_provider, expected);
}

pub(super) fn options(
    root: &Path,
    owner: OwnerIdentity,
    installation: InstallationContext,
) -> OpenOptions {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("fixture.lock"))
        .expect("fixture lock");
    OpenOptions {
        data_dir: std::fs::canonicalize(root).expect("canonical fixture"),
        excluded_roots: Vec::new(),
        installation,
        owner,
        daemon_lock: DaemonLockGuard::from_held_lock(file),
        queue_capacity: 4,
    }
}

/// A drained journal left by a former daemon instance. Its one prepared trial
/// obligation has no positive recovery backend, so no startup can settle it.
#[cfg(unix)]
pub(super) struct UnreconcilableCustody {
    pub(super) root: tempfile::TempDir,
    pub(super) former_owner: Uuid,
    pub(super) protected: PathBuf,
}

#[cfg(unix)]
impl UnreconcilableCustody {
    pub(super) async fn prepare() -> Self {
        let root = tempfile::tempdir().expect("durable TMPDIR fixture");
        let mut owner = daemon_owner("fixture-node".into(), "fixture-cluster".into());
        // Model a former instance. Reusing this process's real singleton UUID on
        // reopen must conflict: only actual daemon restart creates a new instance.
        owner.owner_id = Uuid::new_v4();
        let (journal, _) = CustodyJournal::open(options(
            root.path(),
            owner.clone(),
            InstallationContext::FirstInstallation,
        ))
        .expect("real journal");
        let ledger = ResourceLedger::new(1, Metric::Known(vector(100))).expect("fixture ledger");
        let (reservation, _) = ledger
            .reserve(WorkloadDemand {
                resources: Metric::Known(vector(2)),
                limit_epoch: 1,
                trial: true,
            })
            .expect("fixture binding");
        let protected = root.path().join("pending-source-scratch");
        let mut manifest = manifest(owner.owner_id);
        manifest.members[0]
            .protected_paths
            .push(protected.to_str().expect("fixture path").into());
        let operation = Uuid::new_v4();
        let result = journal
            .prepare(
                operation,
                PrepareBatch {
                    obligations: vec![NewObligation {
                        runtime_binding: reservation.custody_binding(),
                        allocation_epoch: 1,
                        resources: vector(2),
                        manifest,
                    }],
                    families: vec![FamilyRequest {
                        family: journal.new_family(),
                        roles: vec![(Role::Video, RoleTarget::New(0))],
                    }],
                    trial: true,
                },
                Instant::now() + Duration::from_secs(30),
            )
            .expect("prepare enqueued")
            .wait()
            .await
            .expect("prepare committed");
        assert!(matches!(result, OperationResult::Prepared(_)));
        journal.acknowledge(operation).expect("ack");
        journal
            .drain()
            .expect("actual DB owner joined before reopen");
        Self {
            root,
            former_owner: owner.owner_id,
            protected,
        }
    }

    /// The next daemon, opened the way the daemon's own startup opens it.
    pub(super) fn reopen_as_daemon(&self) -> NodeResourceRuntime {
        let renditions = self.root.path().join("renditions");
        std::fs::create_dir_all(&renditions).expect("configured rendition root");
        NodeResourceRuntime::open_with_rendition_root(
            options(
                self.root.path(),
                daemon_owner("fixture-node".into(), "fixture-cluster".into()),
                InstallationContext::Existing,
            ),
            renditions,
        )
        .expect("daemon reopens the former journal")
    }

    /// Nothing about the former job was freed, undercounted or unprotected.
    pub(super) fn assert_still_held(&self, runtime: &NodeResourceRuntime) {
        assert!(runtime.has_unreconciled_custody());
        let accounting = runtime.accounting().expect("held accounting");
        assert_eq!(accounting.used, vector(2), "the full charge stays");
        assert_eq!(accounting.held, 1);
        assert_eq!(accounting.unknown_held, 1);
        assert!(accounting.trial_held, "the trial latch stays");
        assert!(runtime.protects_output_path(&self.protected));
        assert!(runtime.protects_output_path(&self.protected.join("segment")));
        assert!(
            !runtime.protects_output_path(&self.root.path().join("unrelated")),
            "only the held job's own paths are withheld"
        );
    }
}

#[cfg(unix)]
#[test]
fn producer_containment_says_why_startup_found_no_root() {
    let root = tempfile::tempdir().expect("runtime root");
    #[allow(unused_mut)]
    let mut runtime = NodeResourceRuntime::open(options(
        root.path(),
        daemon_owner("fixture-node".into(), "fixture-cluster".into()),
        InstallationContext::FirstInstallation,
    ))
    .expect("first runtime");
    assert_eq!(
        runtime.producer_containment(),
        None,
        "a runtime that never probed claims nothing"
    );
    #[cfg(target_os = "linux")]
    {
        // An ordinary directory is no cgroup, whatever else this host supports.
        runtime
            .configure_finite_native_root(Some(root.path().to_owned()), None)
            .expect("a missing root is no startup failure");
        assert!(!runtime.has_finite_native_root());
        let containment = runtime.producer_containment().expect("probed");
        assert!(!containment.available);
        assert!(containment.reason.is_some_and(|reason| !reason.is_empty()));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn actual_journal_reopen_retains_prepared_trial_cost_paths_and_owner_data() {
    let fixture = UnreconcilableCustody::prepare().await;
    let UnreconcilableCustody {
        root,
        former_owner,
        protected,
    } = &fixture;
    let mut runtime = NodeResourceRuntime::open(options(
        root.path(),
        daemon_owner("fixture-node".into(), "fixture-cluster".into()),
        InstallationContext::Existing,
    ))
    .expect("composed real reconstruction");
    assert!(runtime.has_recovered_obligations());
    assert!(runtime.has_unreconciled_custody());
    assert!(
        runtime.has_unreconciled_custody_outside_rolling_copy_quarantine(),
        "a prepared legacy owner cannot be classified as extinct rolling copy"
    );
    let census = runtime
        .affected_owner_inventory()
        .snapshot()
        .expect("restored before native imports");
    let obligation = runtime.recovery().obligations[0].obligation_id;
    // A row that nothing holds any more is no reason to refuse to start over a
    // failure that would only withhold recovered work.
    let failure = |kind| {
        super::RuntimeOpenError::from(crate::resource_custody::CustodyError {
            kind,
            operation_id: None,
            obligations: Vec::new(),
            certainty: crate::resource_custody::CommitCertainty::NotStarted,
            message: "fixture reconciliation failure",
        })
    };
    for ended in [false, true] {
        if ended {
            runtime.ended_obligations.insert(obligation);
        }
        assert_eq!(runtime.has_recovered_obligations(), !ended);
        assert_eq!(runtime.ended_custody().unsettled, usize::from(ended));
        assert!(runtime.serves_despite(&failure(crate::resource_custody::ErrorKind::Conflict)));
        assert!(!runtime.serves_despite(&failure(crate::resource_custody::ErrorKind::Storage)));
    }
    assert_eq!(runtime.ended_custody().active_limit, 1024);
    runtime.ended_obligations.clear();
    assert_eq!(census.records().count(), 1);
    assert_eq!(
        census.records().next().unwrap().identity,
        super::super::owner_inventory::InventoryIdentity::Reservation(
            runtime.recovered_bindings[&obligation]
        )
    );
    assert_eq!(
        census.records().next().unwrap().phase,
        super::super::owner_inventory::OwnerPhase::UnknownHeld
    );
    assert!(!census.completeness().is_complete());
    assert!(
        runtime
            .recovered_inventory
            .lock()
            .unwrap()
            .contains_key(&obligation),
        "unsupported recovery retains its original durable-keyed selector"
    );
    assert_eq!(runtime.accounting().expect("full charge").used, vector(2));
    assert_eq!(runtime.accounting().expect("full hold").unknown_held, 1);
    assert!(runtime.accounting().expect("trial").trial_held);
    assert_eq!(runtime.recovery().obligations[0].phase, Phase::Prepared);
    assert_eq!(
        runtime.protected_paths().collect::<Vec<_>>(),
        vec![protected.as_path()]
    );
    assert_eq!(runtime.recovery().owners.len(), 1);
    assert_eq!(runtime.recovery().owners[0].owner_id, *former_owner);
    assert_ne!(runtime.owner().owner_id, *former_owner);
    runtime.drain().expect("actual composed DB owner joined");
    std::fs::remove_file(root.path().join("resource-custody/installation.json"))
        .expect("fault fixture only");
    assert!(NodeResourceRuntime::open(options(
        root.path(),
        daemon_owner("fixture-node".into(), "fixture-cluster".into()),
        InstallationContext::Existing
    ))
    .is_err());
    assert!(root
        .path()
        .join("resource-custody/obligations.sqlite3")
        .exists());
}

#[cfg(unix)]
#[tokio::test]
async fn daemon_startup_serves_while_an_unreconcilable_job_stays_held_and_charged() {
    let fixture = UnreconcilableCustody::prepare().await;
    let runtime = fixture.reopen_as_daemon();
    fixture.assert_still_held(&runtime);
    runtime
        .finish_daemon_startup()
        .await
        .expect("one unreconcilable job never stops the daemon");
    fixture.assert_still_held(&runtime);
    runtime.drain().expect("runtime DB owner joined");
}

#[test]
fn only_one_jobs_reconciliation_failure_may_retain_custody_and_serve() {
    use crate::resource_custody::{CommitCertainty, ErrorKind};

    assert!(RuntimeOpenError::Accounting(AdmissionRefusal::Unavailable).can_retain_custody());
    for kind in [
        ErrorKind::UnsupportedStorage,
        ErrorKind::UnreadableAuthority,
        ErrorKind::IdentityMismatch,
        ErrorKind::InvalidCommand,
        ErrorKind::Conflict,
        ErrorKind::ProducerBusy,
        ErrorKind::Exhausted,
        ErrorKind::QueueFull,
        ErrorKind::Deadline,
        ErrorKind::WorkerStopped,
        ErrorKind::Storage,
    ] {
        // Exhaustive on purpose: a new kind must choose a side here.
        let retained = match kind {
            ErrorKind::Conflict
            | ErrorKind::ProducerBusy
            | ErrorKind::QueueFull
            | ErrorKind::Deadline
            | ErrorKind::IdentityMismatch => true,
            ErrorKind::UnsupportedStorage
            | ErrorKind::UnreadableAuthority
            | ErrorKind::InvalidCommand
            | ErrorKind::Exhausted
            | ErrorKind::WorkerStopped
            | ErrorKind::Storage => false,
        };
        let error = RuntimeOpenError::Custody(CustodyError {
            kind,
            operation_id: None,
            obligations: Vec::new(),
            certainty: CommitCertainty::NotStarted,
            message: "fixture",
        });
        assert_eq!(error.can_retain_custody(), retained, "{kind:?}");
    }
}

#[test]
fn recovered_unknown_peak_keeps_full_charge_and_excludes_new_producers() {
    let mut recovered = snapshot(&[Phase::Sealed], false);
    recovered.obligations[0].memory_claim =
        crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    let (ledger, _) = restore_accounting(2, Metric::Known(vector(100)), &recovered)
        .expect("restore the original complete hold");
    let current = ledger.snapshot().expect("restored accounting");
    assert_eq!(current.used, vector(2));
    assert_eq!(current.unknown_held, 1);
    assert_eq!(current.unknown_peak_producers, 1);
    assert!(matches!(
        current.managed_memory_peak_bytes,
        Metric::Unknown(_)
    ));
    assert!(matches!(
        ledger.reserve(WorkloadDemand {
            resources: Metric::Known(vector(1)),
            limit_epoch: 2,
            trial: false,
        }),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    assert_eq!(
        ledger.snapshot().expect("held after refusal").used,
        vector(2)
    );
}

/// Two producers of an earlier boot would exclude each other, and every new one.
#[test]
fn rebooted_producers_are_charged_for_their_files_and_admit_a_new_producer() {
    let unknown = crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    let mut recovered = snapshot(&[Phase::Sealed, Phase::UnknownHeld], false);
    for record in &mut recovered.obligations {
        record.memory_claim = unknown;
    }
    let rebooted: BTreeSet<_> = recovered
        .obligations
        .iter()
        .map(|record| record.obligation_id)
        .collect();
    let restore = |rebooted: &BTreeSet<Uuid>| {
        let cap = Metric::Known(vector(100));
        restore_accounting_after_exits(2, cap, &recovered, |_| false, &BTreeSet::new(), rebooted)
            .expect("restored")
            .0
    };
    let demand = || WorkloadDemand {
        resources: Metric::Known(vector(1)),
        limit_epoch: 2,
        trial: false,
    };
    assert!(restore(&BTreeSet::new()).reserve(demand()).is_err());

    let ledger = restore(&rebooted);
    let accounting = ledger.snapshot().expect("restored accounting");
    assert_eq!(
        accounting.used,
        ResourceVector {
            scratch_bytes: recovered.total.scratch_bytes,
            ..ResourceVector::default()
        }
    );
    assert_eq!(accounting.unknown_held, 2);
    assert_eq!(accounting.unknown_peak_producers, 0);
    assert_eq!(accounting.unknown_task_peak_producers, 0);
    let _new_work = ledger.reserve(demand()).expect("a new producer");
}

/// Every contained producer needs the native factory, whose support a running
/// trial refuses. A trial that a reboot ended must not.
#[test]
fn a_rebooted_trial_refuses_only_another_trial() {
    use crate::adaptive_resources::finalization_support::FinalizationSupportProfile;
    let mut recovered = snapshot(&[Phase::UnknownHeld], true);
    recovered.obligations[0].memory_claim =
        crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    let id = recovered.obligations[0].obligation_id;
    let demand = |trial| WorkloadDemand {
        resources: Metric::Known(vector(1)),
        limit_epoch: 2,
        trial,
    };
    for rebooted in [BTreeSet::new(), BTreeSet::from([id])] {
        let cap = Metric::Known(vector(1 << 30));
        let (ledger, _) = restore_accounting_after_exits(
            2,
            cap,
            &recovered,
            |_| false,
            &BTreeSet::new(),
            &rebooted,
        )
        .expect("restored");
        ledger
            .observe_pinned_capacity(cap.into())
            .expect("fresh capacity");
        assert!(ledger.snapshot().expect("accounting").trial_held);
        let support = || {
            ledger
                .reserve_finalization_support(
                    FinalizationSupportProfile::fixture(),
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    2,
                    |_| Ok(()),
                )
                .err()
        };
        if rebooted.is_empty() {
            assert_eq!(support(), Some(AdmissionRefusal::TrialAlreadyHeld));
            assert!(ledger.reserve(demand(false)).is_err());
        } else {
            // Without a permit the request uses ordinary admission.
            assert_eq!(
                ledger.contained_incumbents(None),
                Err(AdmissionRefusal::TrialAlreadyHeld)
            );
            assert_eq!(
                ledger.reserve(demand(true)).err(),
                Some(AdmissionRefusal::TrialAlreadyHeld)
            );
            assert_eq!(support(), None);
            let _new_work = ledger.reserve(demand(false)).expect("a new producer");
        }
    }
}

/// The proof about the copy itself is the narrower one, so it decides.
#[test]
fn a_rebooted_copy_that_is_also_proven_extinct_keeps_the_extinct_charge() {
    let mut recovered = snapshot(&[Phase::Sealed], false);
    let old = &mut recovered.obligations[0];
    old.memory_claim = crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    old.resources.processes = 1;
    old.resources.hardware_slots = 0;
    old.resources.tuner_slots = 0;
    let (id, original) = (old.obligation_id, old.resources);
    recovered.total = original;
    let (ledger, _) = restore_accounting_after_exits(
        2,
        Metric::Known(vector(100)),
        &recovered,
        |_| true,
        &BTreeSet::new(),
        &BTreeSet::from([id]),
    )
    .expect("restored");
    let used = ledger.snapshot().expect("accounting").used;
    assert_eq!(used.peak_memory_bytes, original.peak_memory_bytes);
    assert_eq!(used.handles, original.handles);
    assert_eq!(used.scratch_bytes, original.scratch_bytes);
    assert_eq!(used.processes, 0);
}

#[test]
fn proven_extinct_copy_releases_producer_capacity_but_retains_scratch_and_other_holds() {
    let mut recovered = snapshot(&[Phase::Sealed], false);
    let old = &mut recovered.obligations[0];
    old.memory_claim = crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    old.resources.processes = 1;
    old.resources.hardware_slots = 0;
    old.resources.tuner_slots = 0;
    let extinct_id = old.obligation_id;
    let original = old.resources;
    recovered.total = original;
    let capacity = Metric::Known(ResourceVector {
        cpu_ns_per_second: 1,
        processes: 1,
        ..vector(100)
    });
    let (ledger, bindings) =
        restore_accounting_with_extinct_copies(2, capacity, &recovered, |id| id == extinct_id)
            .expect("restore an extinct producer's original scratch hold");
    let accounting = ledger.snapshot().expect("effective capacity");
    assert_eq!(accounting.held, 1);
    assert_eq!(accounting.unknown_held, 1);
    assert_eq!(accounting.unknown_peak_producers, 0);
    assert_eq!(accounting.unknown_task_peak_producers, 0);
    assert_eq!(accounting.used.cpu_ns_per_second, 0);
    assert_eq!(accounting.used.processes, 0);
    assert_eq!(accounting.used.scratch_bytes, original.scratch_bytes);
    assert_eq!(
        accounting.used.peak_memory_bytes,
        original.peak_memory_bytes
    );
    assert_eq!(accounting.used.handles, original.handles);
    assert_eq!(recovered.obligations[0].resources, original);
    assert_eq!(recovered.total, original);
    {
        let state = ledger.inner.lock().expect("private accounting");
        let entry = &state.entries[&bindings[&extinct_id].reservation];
        assert_eq!(entry.durable, Some(extinct_id));
        assert_eq!(entry.binding, bindings[&extinct_id]);
    }
    let demand = WorkloadDemand {
        resources: Metric::Known(vector(1)),
        limit_epoch: 2,
        trial: false,
    };
    let _new_work = ledger.reserve(demand).expect("available producer capacity");

    let mut mixed = snapshot(&[Phase::Sealed, Phase::UnknownHeld], false);
    let [extinct, unknown] = mixed.obligations.as_mut_slice() else {
        unreachable!();
    };
    extinct.memory_claim = crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    extinct.resources = original;
    unknown.memory_claim = crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    let extinct_id = extinct.obligation_id;
    let unknown_id = unknown.obligation_id;
    let unknown_cost = unknown.resources;
    mixed.total = original.checked_add(unknown_cost).unwrap();
    let (ledger, bindings) =
        restore_accounting_with_extinct_copies(2, Metric::Known(vector(100)), &mixed, |id| {
            id == extinct_id
        })
        .expect("restore exact proof beside an unrelated unresolved producer");
    let accounting = ledger.snapshot().expect("mixed hold summary");
    assert_eq!(accounting.unknown_held, 2);
    assert_eq!(accounting.unknown_peak_producers, 1);
    assert_eq!(accounting.unknown_task_peak_producers, 1);
    assert_eq!(
        accounting.used.scratch_bytes,
        original.scratch_bytes + unknown_cost.scratch_bytes
    );
    {
        let mut state = ledger.inner.lock().expect("private accounting");
        let unchanged = &state.entries[&bindings[&unknown_id].reservation];
        assert_eq!(unchanged.resources, unknown_cost);
        assert_eq!(unchanged.durable, Some(unknown_id));
        assert_eq!(
            quarantined_extinct_copy_count(&state, &mixed, &bindings, |id| id == extinct_id),
            1
        );
        assert_eq!(
            quarantined_extinct_copy_count(&state, &mixed, &bindings, |_| false),
            0
        );
        let reservation = bindings[&extinct_id].reservation;
        state.entries.get_mut(&reservation).unwrap().state = ReservationState::Reaping;
        assert_eq!(
            quarantined_extinct_copy_count(&state, &mixed, &bindings, |id| id == extinct_id),
            0
        );
        state.entries.get_mut(&reservation).unwrap().state = ReservationState::UnknownHeld;
    }
    assert!(matches!(
        ledger.reserve(demand),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));

    let (unsupported, unsupported_bindings) =
        restore_accounting_with_extinct_copies(2, Metric::Known(vector(100)), &mixed, |id| {
            id == unknown_id
        })
        .expect("an unsupported shape still restores with its original charge");
    assert_eq!(unsupported.snapshot().unwrap().used, mixed.total);
    let state = unsupported.inner.lock().expect("private accounting");
    assert_eq!(
        quarantined_extinct_copy_count(&state, &mixed, &unsupported_bindings, |id| {
            id == unknown_id
        }),
        0
    );
}

/// What only an ended daemon held keeps its binding, so that nothing takes it
/// for unknown custody, but it has no charge. The others keep theirs in full.
#[test]
fn an_ended_obligation_restores_without_a_charge_and_leaves_the_others_held() {
    let mut recovered = snapshot(&[Phase::AcquisitionPossible, Phase::UnknownHeld], false);
    recovered.obligations[0].memory_claim =
        crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    let (ended, held) = (
        recovered.obligations[0].obligation_id,
        recovered.obligations[1].obligation_id,
    );
    let (ledger, bindings) = restore_accounting_after_exits(
        2,
        Metric::Known(vector(100)),
        &recovered,
        |_| false,
        &BTreeSet::from([ended]),
        &BTreeSet::new(),
    )
    .expect("restore beside an unrelated hold");
    let accounting = ledger.snapshot().expect("effective capacity");
    assert_eq!(accounting.used, vector(2));
    assert_eq!(accounting.held, 1);
    assert_eq!(accounting.unknown_held, 1);
    assert_eq!(accounting.unknown_peak_producers, 0);
    assert_eq!(bindings.len(), 2);
    {
        let state = ledger.inner.lock().expect("private accounting");
        assert!(!state.entries.contains_key(&bindings[&ended].reservation));
        assert!(state.entries.contains_key(&bindings[&held].reservation));
    }
    let (ledger, _) = restore_accounting_after_exits(
        2,
        Metric::Known(vector(100)),
        &recovered,
        |_| false,
        &BTreeSet::from([ended, held]),
        &BTreeSet::new(),
    )
    .expect("restore when nothing is held");
    let _new_work = ledger
        .reserve(WorkloadDemand {
            resources: Metric::Known(vector(100)),
            limit_epoch: 2,
            trial: false,
        })
        .expect("the whole charge is available again");
}

/// A joined copy's live demotion writes no journal transition, so restart
/// reads the same full-R unknown-peak record it would have read before. With
/// the extinction proof it restores exactly the live demoted charge and
/// claims; without it, full R as before.
#[test]
fn a_live_demoted_copy_restarts_from_its_unchanged_full_r_record() {
    use crate::adaptive_resources::{FamilyDemand, FamilyRole, FamilyRoleDemand, MemoryClaim};
    let full = ResourceVector {
        processes: 1,
        hardware_slots: 0,
        tuner_slots: 0,
        ..vector(2)
    };
    let capacity = Metric::Known(vector(100));
    let live = ResourceLedger::new(2, capacity).expect("live ledger");
    let roles = [FamilyRoleDemand {
        role: FamilyRole::Video,
        demand: WorkloadDemand {
            resources: Metric::Known(full),
            limit_epoch: 2,
            trial: false,
        },
        retained: None,
    }];
    let held = live
        .reserve_families_claiming(
            &[FamilyDemand {
                identity: live.new_family().expect("copy family"),
                roles: &roles,
            }],
            Some(&[MemoryClaim::UnknownProducerPeak]),
        )
        .expect("live copy R");
    let binding = held[0].0.custody_binding();
    let demoted = {
        let mut state = live.inner.lock().expect("live accounting");
        assert!(state.demote_extinct_copy(binding));
        let entry = &state.entries[&binding.reservation];
        (entry.resources, entry.memory_claim, entry.task_claim)
    };

    let mut recovered = snapshot(&[Phase::Sealed], false);
    let record = &mut recovered.obligations[0];
    record.memory_claim = MemoryClaim::UnknownProducerPeak;
    record.resources = full;
    let id = record.obligation_id;
    recovered.total = full;
    let (proven, bindings) =
        restore_accounting_with_extinct_copies(3, capacity, &recovered, |candidate| {
            candidate == id
        })
        .expect("restore the extinct copy");
    {
        let state = proven.inner.lock().expect("restored accounting");
        let entry = &state.entries[&bindings[&id].reservation];
        assert_eq!(
            (entry.resources, entry.memory_claim, entry.task_claim),
            demoted
        );
        assert_eq!(state.used, demoted.0);
    }
    let (unproven, bindings) =
        restore_accounting_with_extinct_copies(3, capacity, &recovered, |_| false)
            .expect("restore full R without a proof");
    let state = unproven.inner.lock().expect("restored accounting");
    let entry = &state.entries[&bindings[&id].reservation];
    assert_eq!(entry.resources, full);
    assert_eq!(entry.memory_claim, MemoryClaim::UnknownProducerPeak);
    assert_eq!(state.used, full);
}

#[test]
fn conflicting_recovered_claims_keep_every_hold_and_fence_new_work() {
    let mut recovered = snapshot(&[Phase::Sealed, Phase::Prepared], false);
    recovered.obligations[0].memory_claim =
        crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
    let (ledger, bindings) = restore_accounting(2, Metric::Known(vector(100)), &recovered)
        .expect("preserve inconsistent accounting without empty authority");
    let current = ledger
        .snapshot()
        .expect("all restored holds remain visible");
    assert_eq!(current.used, vector(4));
    assert_eq!(current.held, 2);
    assert_eq!(current.unknown_held, 2);
    let reserve = || {
        ledger.reserve(WorkloadDemand {
            resources: Metric::Known(vector(1)),
            limit_epoch: 2,
            trial: false,
        })
    };
    assert!(matches!(
        reserve(),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    assert_eq!(
        ledger.snapshot().expect("conservative holds").used,
        vector(4)
    );
    // Reconciliation settles the old rows one at a time. The fence lasts as
    // long as an unknown peak is held, not for the life of the process.
    let settle = |obligation: Uuid| {
        let reservation = bindings[&obligation].reservation;
        let mut state = ledger.inner.lock().unwrap();
        state.entries.get_mut(&reservation).unwrap().durable = None;
        state.release(reservation).expect("settled recovered row");
    };
    settle(recovered.obligations[1].obligation_id);
    assert!(matches!(
        reserve(),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    settle(recovered.obligations[0].obligation_id);
    drop(reserve().expect("nothing recovered is held any more"));
}

fn contained_video_reservation(
    ledger: &ResourceLedger,
    epoch: u64,
) -> Result<
    Vec<(
        crate::adaptive_resources::ResourceReservation,
        CleanupAuthority,
    )>,
    AdmissionRefusal,
> {
    use crate::adaptive_resources::{
        ContainedProducerBound, FamilyDemand, FamilyRole, FamilyRoleDemand, MemoryClaim,
    };
    let roles = [FamilyRoleDemand {
        role: FamilyRole::Video,
        demand: WorkloadDemand {
            resources: Metric::Known(ResourceVector {
                processes: 1,
                ..vector(1)
            }),
            limit_epoch: epoch,
            trial: false,
        },
        retained: None,
    }];
    ledger.reserve_families_claiming_contained(
        &[FamilyDemand {
            identity: ledger.new_family()?,
            roles: &roles,
        }],
        Some(&[MemoryClaim::UnknownProducerPeak]),
        false,
        Some(ContainedProducerBound::new(
            crate::process::containment::NativeDomainLimits::new(1, 1).expect("fixture limits"),
            crate::process::containment::NativeDomainLimits::new(4, 4).expect("fixture parent"),
        )),
    )
}

/// A contained producer persists the ordinary bounded-active key. Its task
/// ceiling is live-only, so after restart the same row restores as a known
/// memory bound with an unknown task peak and serializes new producers,
/// exactly as a legacy bounded-active process root always did.
#[test]
fn restored_bounded_active_root_has_an_unknown_task_peak_and_serializes_contained_work() {
    let live = ResourceLedger::new(2, Metric::Known(vector(100))).expect("live ledger");
    let mut held = contained_video_reservation(&live, 2).expect("live contained producer");
    assert_eq!(
        live.inner
            .lock()
            .unwrap()
            .entries
            .values()
            .next()
            .unwrap()
            .memory_claim,
        crate::adaptive_resources::MemoryClaim::default(),
        "the persisted claim is the existing bounded_active key"
    );
    drop(held.pop());

    // Old and new journals both contain this exact row shape.
    let recovered = snapshot(&[Phase::Sealed], false);
    assert_eq!(
        recovered.obligations[0].memory_claim,
        crate::adaptive_resources::MemoryClaim::default()
    );
    let (ledger, _) = restore_accounting(2, Metric::Known(vector(100)), &recovered)
        .expect("restore the original complete hold");
    let current = ledger.snapshot().expect("restored accounting");
    assert_eq!(current.used, vector(2));
    assert_eq!(current.unknown_peak_producers, 0);
    assert_eq!(current.active_bounded_producers, 1);
    assert_eq!(current.unknown_task_peak_producers, 1);
    assert!(matches!(
        current.managed_kernel_task_peak,
        Metric::Unknown(_)
    ));
    assert!(matches!(
        contained_video_reservation(&ledger, 2),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    assert_eq!(
        ledger.contained_incumbents(None),
        Err(AdmissionRefusal::InsufficientEvidence)
    );
    assert_eq!(ledger.snapshot().expect("unchanged").used, vector(2));
}

/// In a container the daemon is the init of its PID namespace. On the same
/// boot, a later init in another namespace proves that an earlier one ended.
/// It proves nothing about a daemon that was not an init.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_earlier_container_init_has_exited_once_a_later_one_registered() {
    let root = tempfile::tempdir().expect("durable TMPDIR fixture");
    let earlier = |pid: u32, namespace: &str, marker: u64| {
        let mut owner = daemon_owner("fixture-node".into(), "fixture-cluster".into());
        owner.owner_id = Uuid::new_v4();
        owner.daemon_process.pid = pid;
        owner.daemon_process.creation_marker = Some(marker);
        owner.platform_domain.namespace = Some(namespace.into());
        owner.platform_domain.continuity_provider =
            Some(crate::resource_custody::recovery::PID_NAMESPACE_PROVIDER.into());
        owner
    };
    let first = earlier(1, "7:4026532757", 1);
    let shimmed = earlier(7, "7:4026532774", 2);
    let second = earlier(1, "7:4026532811", 3);
    let mut installation = InstallationContext::FirstInstallation;
    for owner in [&first, &shimmed, &second] {
        CustodyJournal::open(options(root.path(), owner.clone(), installation))
            .expect("earlier instance")
            .0
            .drain()
            .expect("earlier instance closed");
        installation = InstallationContext::Existing;
    }
    let runtime = NodeResourceRuntime::open(options(
        root.path(),
        daemon_owner("fixture-node".into(), "fixture-cluster".into()),
        InstallationContext::Existing,
    ))
    .expect("this instance");
    assert!(
        runtime.previous_instance_settled(first.owner_id),
        "the second init registered after the first one ended"
    );
    assert!(
        !runtime.previous_instance_settled(shimmed.owner_id),
        "a daemon under an init shim may leave children behind"
    );
    assert_eq!(
        runtime.previous_instance_settled(second.owner_id),
        std::process::id() == 1,
        "only this instance came later, and it proves this only as an init"
    );
}

/// An earlier instance is settled only when a reboot ended its processes and
/// nothing it recorded is still charged. A same-boot crash outside a container
/// proves neither.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_earlier_instance_settles_only_after_its_processes_and_charges_are_gone() {
    let root = tempfile::tempdir().expect("durable TMPDIR fixture");
    let earlier = |rebooted: bool| {
        let mut owner = daemon_owner("fixture-node".into(), "fixture-cluster".into());
        owner.owner_id = Uuid::new_v4();
        // Not the init of a PID namespace, even when the tests run as one.
        owner.daemon_process.pid = 4_242;
        if rebooted {
            owner.os_boot = BootIdentity::Known {
                value: Uuid::new_v4(),
                provider: "linux_kernel_boot_id".into(),
                version: 1,
            };
        }
        owner
    };
    let (charged, clean, crashed) = (earlier(true), earlier(true), earlier(false));
    let (journal, _) = CustodyJournal::open(options(
        root.path(),
        charged.clone(),
        InstallationContext::FirstInstallation,
    ))
    .expect("first instance");
    let ledger = ResourceLedger::new(1, Metric::Known(vector(100))).expect("fixture ledger");
    let (reservation, _) = ledger
        .reserve(WorkloadDemand {
            resources: Metric::Known(vector(2)),
            limit_epoch: 1,
            trial: false,
        })
        .expect("fixture binding");
    let operation = Uuid::new_v4();
    journal
        .prepare(
            operation,
            PrepareBatch {
                obligations: vec![NewObligation {
                    runtime_binding: reservation.custody_binding(),
                    allocation_epoch: 1,
                    resources: vector(2),
                    manifest: manifest(charged.owner_id),
                }],
                families: vec![FamilyRequest {
                    family: journal.new_family(),
                    roles: vec![(Role::Video, RoleTarget::New(0))],
                }],
                trial: false,
            },
            Instant::now() + Duration::from_secs(30),
        )
        .expect("prepare enqueued")
        .wait()
        .await
        .expect("prepare committed");
    journal.acknowledge(operation).expect("ack");
    journal.drain().expect("first instance closed");
    for owner in [&clean, &crashed] {
        CustodyJournal::open(options(
            root.path(),
            owner.clone(),
            InstallationContext::Existing,
        ))
        .expect("later instance")
        .0
        .drain()
        .expect("later instance closed");
    }
    let mut runtime = NodeResourceRuntime::open(options(
        root.path(),
        daemon_owner("fixture-node".into(), "fixture-cluster".into()),
        InstallationContext::Existing,
    ))
    .expect("this instance");
    assert_eq!(runtime.accounting().expect("restored").used, vector(2));
    assert!(runtime.previous_instance_settled(clean.owner_id));
    assert!(
        !runtime.previous_instance_settled(charged.owner_id),
        "its restored custody is still charged"
    );
    assert!(
        !runtime.previous_instance_settled(crashed.owner_id),
        "its children may still run"
    );
    assert!(!runtime.previous_instance_settled(runtime.owner().owner_id));
    assert!(
        !runtime.previous_instance_settled(Uuid::new_v4()),
        "never recorded here"
    );

    // The restart check exempts a quarantined extinct copy under the canonical
    // rendition root, and only there. This proof has to agree with it.
    let renditions = std::fs::canonicalize(root.path())
        .expect("canonical fixture")
        .join("renditions");
    let obligation = runtime.recovery().obligations[0].obligation_id;
    runtime
        .journal
        .quarantine_extinct_copy_for_test(obligation, renditions.join("copy"));
    runtime.rendition_root = Some(renditions);
    for canonical in [false, true] {
        runtime.rendition_root_is_canonical = canonical;
        assert_eq!(
            runtime.previous_instance_settled(charged.owner_id),
            canonical
        );
        assert_eq!(
            runtime.has_unreconciled_custody_outside_rolling_copy_quarantine(),
            !canonical
        );
    }
    assert_eq!(
        runtime.accounting().expect("restored").used,
        vector(2),
        "the exemption refunds nothing"
    );
}

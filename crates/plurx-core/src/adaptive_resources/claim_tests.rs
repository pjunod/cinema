use super::*;
use crate::process::observation::{Metric, UnknownReason};

fn capacity(cpu: Metric<u64>, memory: Metric<u64>) -> ResourceCapacity {
    ResourceCapacity {
        cpu_ns_per_second: cpu,
        memory_bytes: memory,
        handles: Metric::Known(100),
        kernel_tasks: Metric::Known(100),
        processes: Metric::Known(100),
        hardware_slots: Metric::Known(100),
        tuner_slots: Metric::Known(100),
        scratch_bytes: Metric::Known(100),
    }
}

fn vector(cpu: u64, memory: u64) -> ResourceVector {
    ResourceVector {
        cpu_ns_per_second: cpu,
        peak_memory_bytes: memory,
        handles: 1,
        processes: 1,
        ..ResourceVector::default()
    }
}

fn demand(epoch: u64, cpu: u64, memory: u64) -> WorkloadDemand {
    WorkloadDemand {
        resources: Metric::Known(vector(cpu, memory)),
        limit_epoch: epoch,
        trial: false,
    }
}

fn one_role<'a>(
    ledger: &'a ResourceLedger,
    role: FamilyRole,
    demand: WorkloadDemand,
) -> (FamilyIdentity, [FamilyRoleDemand<'a>; 1]) {
    (
        ledger.new_family().expect("family identity"),
        [FamilyRoleDemand {
            role,
            demand,
            retained: None,
        }],
    )
}

fn reserve_single(
    ledger: &ResourceLedger,
    role: FamilyRole,
    demand: WorkloadDemand,
    claim: Option<MemoryClaim>,
) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
    let (identity, roles) = one_role(ledger, role, demand);
    let families = [FamilyDemand {
        identity,
        roles: &roles,
    }];
    match claim {
        Some(claim) => ledger.reserve_families_claiming(&families, Some(&[claim])),
        None => ledger.reserve_families_claiming(&families, None),
    }
}

fn ledger(cpu: Metric<u64>, memory: Metric<u64>) -> ResourceLedger {
    ResourceLedger::with_capacity(1, capacity(cpu, memory)).expect("ledger")
}

#[test]
/// The fixed probe's metadata is an ordinary charge against a known memory
/// ceiling (a node with no cgroup limit publishes its physical RAM): no
/// special case, and a retained owner does not block the next pair.
fn fixed_probe_metadata_is_an_ordinary_charge_against_known_memory() {
    let reserve_probe = |ledger: &ResourceLedger| {
        let roles = [
            FamilyRoleDemand {
                role: FamilyRole::Video,
                demand: demand(1, 1, 8),
                retained: None,
            },
            FamilyRoleDemand {
                role: FamilyRole::Companion,
                demand: WorkloadDemand {
                    resources: Metric::Known(ResourceVector {
                        peak_memory_bytes: 12,
                        ..ResourceVector::default()
                    }),
                    limit_epoch: 1,
                    trial: false,
                },
                retained: None,
            },
        ];
        ledger.reserve_families_claiming(
            &[FamilyDemand {
                identity: ledger.new_family().expect("planning family"),
                roles: &roles,
            }],
            Some(&[
                MemoryClaim::UnknownProducerPeak,
                MemoryClaim::PlanningMetadata,
            ]),
        )
    };
    let known = ledger(Metric::Known(100), Metric::Known(100));
    assert!(matches!(
        reserve_single(
            &known,
            FamilyRole::Companion,
            demand(1, 1, 8),
            Some(MemoryClaim::PlanningMetadata),
        ),
        Err(AdmissionRefusal::InvalidBundle)
    ));
    assert_eq!(
        known
            .assess(demand(1, 1, 8))
            .expect("ordinary assessment")
            .refusal,
        None
    );
    let mut held = reserve_probe(&known).expect("first planning pair");
    let metadata = held.pop().expect("metadata charge");
    let used = |ledger: &ResourceLedger| {
        ledger
            .snapshot()
            .expect("ledger snapshot")
            .used
            .peak_memory_bytes
    };
    assert_eq!(used(&known), 20);
    drop(held);
    assert_eq!(used(&known), 12);
    let second = reserve_probe(&known).expect("next pair beside retained metadata");
    assert_eq!(used(&known), 32);
    drop(second);
    drop(metadata);
    assert_eq!(known.snapshot().expect("released").held, 0);

    // Memory that cannot be read still refuses; a ceiling below the pair is
    // a hard limit.
    let missing = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::Inaccessible),
    );
    assert!(matches!(
        reserve_probe(&missing),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let limited = ledger(Metric::Known(100), Metric::Known(19));
    assert!(matches!(
        reserve_probe(&limited),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    ));
}

#[test]
fn unknown_peak_batch_is_rejected_atomically() {
    let ledger = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    let (first_family, first_roles) = one_role(&ledger, FamilyRole::Video, demand(1, 1, 8));
    let (second_family, second_roles) = one_role(&ledger, FamilyRole::Audio, demand(1, 1, 8));
    let families = [
        FamilyDemand {
            identity: first_family,
            roles: &first_roles,
        },
        FamilyDemand {
            identity: second_family,
            roles: &second_roles,
        },
    ];
    let claims = [MemoryClaim::UnknownProducerPeak; 2];

    let result = ledger.reserve_families_claiming(&families, Some(&claims));

    assert!(matches!(
        result,
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let snapshot = ledger.snapshot().expect("unchanged ledger");
    assert_eq!(snapshot.used, ResourceVector::default());
    assert_eq!(snapshot.held, 0);
    assert_eq!(snapshot.unknown_peak_producers, 0);
}

#[test]
fn unknown_and_bounded_active_claims_exclude_each_other_in_both_orders() {
    let cap = || capacity(Metric::Known(100), Metric::Known(100));
    let unknown = MemoryClaim::UnknownProducerPeak;

    let unknown_first = ResourceLedger::with_capacity(1, cap()).expect("ledger");
    let mut held = reserve_single(
        &unknown_first,
        FamilyRole::Video,
        demand(1, 1, 8),
        Some(unknown),
    )
    .expect("serialized cold producer");
    assert!(matches!(
        reserve_single(&unknown_first, FamilyRole::Audio, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(held.pop());

    let bounded_first = ResourceLedger::with_capacity(1, cap()).expect("ledger");
    let mut held = reserve_single(&bounded_first, FamilyRole::Video, demand(1, 1, 8), None)
        .expect("bounded active producer");
    assert!(matches!(
        reserve_single(
            &bounded_first,
            FamilyRole::Audio,
            demand(1, 1, 8),
            Some(unknown)
        ),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(held.pop());
}

#[test]
fn dropping_spawn_possible_unknown_reservation_keeps_claim_and_charge() {
    let ledger = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    let mut held = reserve_single(
        &ledger,
        FamilyRole::Video,
        demand(1, 1, 8),
        Some(MemoryClaim::UnknownProducerPeak),
    )
    .expect("serialized cold producer");
    let (mut reservation, cleanup) = held.pop().expect("reservation");
    reservation
        .mark_spawn_possible()
        .expect("spawn ownership remains uncertain");
    drop(reservation);

    let snapshot = ledger.snapshot().expect("unknown hold remains");
    assert_eq!(snapshot.used, vector(1, 8));
    assert_eq!(snapshot.held, 1);
    assert_eq!(snapshot.unknown_held, 1);
    assert_eq!(snapshot.unknown_peak_producers, 1);
    assert_eq!(snapshot.active_bounded_producers, 0);
    assert!(matches!(
        reserve_single(&ledger, FamilyRole::Audio, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(cleanup);
    assert_eq!(ledger.snapshot().expect("still held").used, vector(1, 8));
}

/// A direct read role: known bytes and CPU, no process.
fn processless_demand(epoch: u64, cpu: u64, memory: u64) -> WorkloadDemand {
    WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            processes: 0,
            ..vector(cpu, memory)
        }),
        limit_epoch: epoch,
        trial: false,
    }
}

#[test]
fn a_processless_known_role_coexists_with_an_unknown_peak_and_still_spends_headroom() {
    let cap = || capacity(Metric::Known(100), Metric::Known(100));
    let unknown = MemoryClaim::UnknownProducerPeak;

    // A live direct role, then a serialized-cold finite producer.
    let direct_first = ResourceLedger::with_capacity(1, cap()).expect("ledger");
    let mut direct = reserve_single(
        &direct_first,
        FamilyRole::Companion,
        processless_demand(1, 1, 60),
        None,
    )
    .expect("direct read role");
    assert!(matches!(
        reserve_single(
            &direct_first,
            FamilyRole::Video,
            demand(1, 1, 50),
            Some(unknown)
        ),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    ));
    let mut producer = reserve_single(
        &direct_first,
        FamilyRole::Video,
        demand(1, 1, 40),
        Some(unknown),
    )
    .expect("an unknown peak fits beside a processless known role");
    let snapshot = direct_first.snapshot().expect("snapshot");
    assert_eq!(snapshot.used.peak_memory_bytes, 100);
    assert_eq!(snapshot.unknown_peak_producers, 1);
    drop(producer.pop());
    drop(direct.pop());

    // The producer first, then a direct role.
    let producer_first = ResourceLedger::with_capacity(1, cap()).expect("ledger");
    let mut producer = reserve_single(
        &producer_first,
        FamilyRole::Video,
        demand(1, 1, 40),
        Some(unknown),
    )
    .expect("serialized cold producer");
    let mut direct = reserve_single(
        &producer_first,
        FamilyRole::Companion,
        processless_demand(1, 1, 60),
        None,
    )
    .expect("a direct role fits beside an unknown peak");
    assert!(matches!(
        reserve_single(
            &producer_first,
            FamilyRole::Audio,
            processless_demand(1, 1, 1),
            None
        ),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    ));
    // A second process still serializes against the unknown peak.
    drop(direct.pop());
    assert!(matches!(
        reserve_single(&producer_first, FamilyRole::Audio, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(producer.pop());
}

#[test]
fn resident_claim_cannot_be_requested_without_retirement_swap() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    assert!(matches!(
        reserve_single(
            &ledger,
            FamilyRole::Video,
            demand(1, 1, 8),
            Some(MemoryClaim::KnownBounded {
                active_producer: false
            })
        ),
        Err(AdmissionRefusal::InvalidBundle)
    ));
    let snapshot = ledger.snapshot().expect("no residency minted");
    assert_eq!(snapshot.used, ResourceVector::default());
    assert_eq!(snapshot.held, 0);
}

#[test]
fn unknown_memory_keeps_known_cpu_hard_limit_effective() {
    let ledger = ledger(
        Metric::Known(4),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    assert!(matches!(
        reserve_single(
            &ledger,
            FamilyRole::Video,
            demand(1, 5, 8),
            Some(MemoryClaim::UnknownProducerPeak)
        ),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Cpu))
    ));
}

#[test]
fn unknown_nonmemory_capacity_refuses_serialized_cold_work() {
    let ledger = ledger(
        Metric::Unknown(UnknownReason::InsufficientEvidence),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    assert!(matches!(
        reserve_single(
            &ledger,
            FamilyRole::Video,
            demand(1, 1, 8),
            Some(MemoryClaim::UnknownProducerPeak)
        ),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let snapshot = ledger.snapshot().expect("refusal keeps ledger empty");
    assert_eq!(snapshot.used, ResourceVector::default());
    assert_eq!(snapshot.held, 0);
}

#[test]
fn unknown_kernel_task_peak_serializes_process_roots_in_both_orders() {
    let cap = || capacity(Metric::Known(100), Metric::Known(100));
    let first = ledger(Metric::Known(100), Metric::Known(100));
    let mut first_hold = reserve_single(&first, FamilyRole::Video, demand(1, 1, 8), None)
        .expect("first process root");
    assert!(matches!(
        reserve_single(&first, FamilyRole::Audio, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let snapshot = first.snapshot().expect("task claim snapshot");
    assert_eq!(snapshot.unknown_task_peak_producers, 1);
    assert_eq!(
        snapshot.managed_kernel_task_peak,
        Metric::Unknown(UnknownReason::Unbounded)
    );
    drop(first_hold.pop());
    assert_eq!(
        first
            .snapshot()
            .expect("no-spawn reservation releases its derived task claim")
            .unknown_task_peak_producers,
        0
    );

    let second = ResourceLedger::with_capacity(1, cap()).expect("ledger");
    let mut second_hold = reserve_single(&second, FamilyRole::Audio, demand(1, 1, 8), None)
        .expect("first process root");
    assert!(matches!(
        reserve_single(&second, FamilyRole::Video, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(second_hold.pop());
}

#[test]
fn zero_kernel_task_headroom_refuses_a_new_process_root() {
    let mut cap = capacity(Metric::Known(100), Metric::Known(100));
    cap.kernel_tasks = Metric::Known(0);
    let ledger = ResourceLedger::with_capacity(1, cap).expect("ledger");
    assert!(matches!(
        reserve_single(&ledger, FamilyRole::Video, demand(1, 1, 8), None),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::KernelTasks))
    ));
    assert_eq!(ledger.snapshot().expect("empty after refusal").held, 0);
}

#[test]
fn unknown_kernel_task_batch_is_rejected_atomically() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let (video_family, video_roles) = one_role(&ledger, FamilyRole::Video, demand(1, 1, 8));
    let (audio_family, audio_roles) = one_role(&ledger, FamilyRole::Audio, demand(1, 1, 8));
    assert!(matches!(
        ledger.reserve_families(&[
            FamilyDemand {
                identity: video_family,
                roles: &video_roles,
            },
            FamilyDemand {
                identity: audio_family,
                roles: &audio_roles,
            },
        ]),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let snapshot = ledger.snapshot().expect("no partial task admission");
    assert_eq!(snapshot.held, 0);
    assert_eq!(snapshot.used, ResourceVector::default());
    assert_eq!(snapshot.unknown_task_peak_producers, 0);
}

#[test]
fn stale_observed_headroom_refuses_without_erasing_existing_hold() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let mut held =
        reserve_single(&ledger, FamilyRole::Video, demand(1, 1, 8), None).expect("original hold");
    let before = ledger.snapshot().unwrap().used;
    let old = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        ledger.observe_capacity(capacity(Metric::Known(100), Metric::Known(100)), old),
        Ok(1)
    );
    assert!(matches!(
        reserve_single(&ledger, FamilyRole::Audio, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let snapshot = ledger.snapshot().unwrap();
    assert_eq!(snapshot.used, before);
    assert_eq!(snapshot.held, 1);
    drop(held.pop());
}

#[test]
fn older_concurrent_sample_cannot_replace_newer_lower_headroom() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let now = std::time::Instant::now();
    ledger.pin_evidence_clock(now);
    let old = now
        .checked_sub(std::time::Duration::from_millis(10))
        .unwrap();
    ledger
        .observe_capacity(capacity(Metric::Known(1), Metric::Known(100)), now)
        .unwrap();
    ledger
        .observe_capacity(capacity(Metric::Known(100), Metric::Known(100)), old)
        .unwrap();
    assert!(matches!(
        reserve_single(&ledger, FamilyRole::Video, demand(1, 2, 8), None),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Cpu))
    ));
    assert_eq!(ledger.snapshot().unwrap().held, 0);
}

fn limits(memory: u64, tasks: u32) -> crate::process::containment::NativeDomainLimits {
    crate::process::containment::NativeDomainLimits::new(memory, tasks)
        .expect("finite fixture limits")
}

/// A leaf inside a delegated parent large enough that only node capacity
/// decides; the parent fit has its own tests.
fn contained(memory: u64, tasks: u32) -> ContainedProducerBound {
    ContainedProducerBound::new(limits(memory, tasks), limits(1000, 1000))
}

fn reserve_contained(
    ledger: &ResourceLedger,
    demand: WorkloadDemand,
    bound: ContainedProducerBound,
) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
    let (identity, roles) = one_role(ledger, FamilyRole::Video, demand);
    ledger.reserve_families_claiming_contained(
        &[FamilyDemand {
            identity,
            roles: &roles,
        }],
        Some(&[MemoryClaim::UnknownProducerPeak]),
        demand.trial,
        Some(bound),
    )
}

#[test]
fn a_closed_contained_producer_readmits_its_successor_with_canonical_claims() {
    let claim = MemoryClaim::UnknownProducerPeak;
    let bound = contained(8, 4);
    let wanted = demand(1, 4, 8);
    let fresh = ledger(Metric::Known(100), Metric::Known(100));
    let (fresh_reservation, _) = reserve_contained(&fresh, wanted, bound)
        .expect("fresh contained admission fits")
        .pop()
        .unwrap();

    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let (mut predecessor, cleanup) = reserve_contained(&ledger, wanted, bound)
        .expect("original contained admission fits")
        .pop()
        .unwrap();
    predecessor.mark_spawn_possible().unwrap();
    drop(predecessor);
    cleanup.mark_reaping().unwrap();
    let old_binding = cleanup.binding;
    let family = ledger.new_family().unwrap();
    let mut state = ledger.inner.lock().unwrap();
    let old = &state.entries[&old_binding.reservation];
    assert_eq!(old.contained, Some(bound));
    let canonical = (
        MemoryClaim::KnownBounded {
            active_producer: true,
        },
        TaskClaim::KnownBounded { tasks: 4 },
    );
    assert_eq!((old.memory_claim, old.task_claim), canonical);
    state.cap.cpu_ns_per_second = Metric::Known(3);
    assert!(matches!(
        successor::rebind_locked(
            &ledger,
            &mut state,
            old_binding,
            (Some((family, FamilyRole::Video)), wanted),
            claim,
            Some(bound),
        ),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Cpu))
    ));
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.entries[&old_binding.reservation].binding, old_binding);
    assert_eq!(state.used, vector(4, 8));
    state.cap.cpu_ns_per_second = Metric::Known(100);
    let (successor, _) = successor::rebind_locked(
        &ledger,
        &mut state,
        old_binding,
        (Some((family, FamilyRole::Video)), wanted),
        claim,
        Some(bound),
    )
    .expect("the original canonical claim permits fresh contained successor admission");
    assert_eq!(state.entries.len(), 1);
    let rebound_id = successor.custody_binding().reservation;
    let rebound = &state.entries[&rebound_id];
    assert_eq!(rebound.contained, Some(bound));
    assert_eq!((rebound.memory_claim, rebound.task_claim), canonical);
    assert!(state.rebound_claim_matches(rebound, wanted, claim, Some(bound), Some(bound)));
    // Changing the leaf memory can leave the normalized pair equal, but
    // it cannot reuse the grant for a different enforced native domain.
    for changed in [None, Some(contained(7, 4)), Some(contained(8, 3))] {
        assert!(!state.rebound_claim_matches(rebound, wanted, claim, Some(bound), changed));
    }
    // Consumption of the paid grant is not a fresh admission.
    state.cap.cpu_ns_per_second = Metric::Known(3);
    let rebound = &state.entries[&rebound_id];
    assert!(state.rebound_claim_matches(rebound, wanted, claim, Some(bound), Some(bound)));

    // Losing known capacity at the same epoch would change a fresh
    // normalization, but the paid grant keeps its admitted pair: refusing it
    // would fail the seek after the predecessor closed, for no safety gain.
    state.cap.memory_bytes = Metric::Unknown(UnknownReason::InsufficientEvidence);
    let rebound = &state.entries[&rebound_id];
    assert!(state.rebound_claim_matches(rebound, wanted, claim, Some(bound), Some(bound)));
    assert_eq!((rebound.memory_claim, rebound.task_claim), canonical);
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.used, vector(4, 8));
    drop(state);
    drop((successor, fresh_reservation));
}

#[test]
fn a_serialized_native_successor_keeps_the_original_launch_proposal() {
    let claim = MemoryClaim::UnknownProducerPeak;
    let bound = contained(8, 4);
    let wanted = demand(1, 4, 8);
    let ledger = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    let (mut predecessor, cleanup) = reserve_contained(&ledger, wanted, bound)
        .expect("serialized predecessor")
        .pop()
        .unwrap();
    predecessor.mark_spawn_possible().unwrap();
    drop(predecessor);
    cleanup.mark_reaping().unwrap();
    let family = ledger.new_family().unwrap();
    let mut state = ledger.inner.lock().unwrap();
    let (successor, _) = successor::rebind_locked(
        &ledger,
        &mut state,
        cleanup.binding,
        (Some((family, FamilyRole::Video)), wanted),
        claim,
        Some(bound),
    )
    .expect("serialized successor");
    let rebound = &state.entries[&successor.custody_binding().reservation];
    assert_eq!(rebound.contained, None);
    assert_eq!(rebound.memory_claim, claim);
    assert_eq!(rebound.task_claim, TaskClaim::UnknownProducerPeak);
    assert!(state.rebound_claim_matches(rebound, wanted, claim, Some(bound), Some(bound)));
    for changed in [None, Some(contained(7, 4)), Some(contained(8, 3))] {
        assert!(!state.rebound_claim_matches(rebound, wanted, claim, Some(bound), changed));
    }
    // The first known memory sample at the same epoch would make a fresh
    // admission bounded, but the serialized grant stays consumable with the
    // pair it was admitted with.
    state.cap.memory_bytes = Metric::Known(100);
    let rebound = &state.entries[&successor.custody_binding().reservation];
    assert!(state.rebound_claim_matches(rebound, wanted, claim, Some(bound), Some(bound)));
    assert_eq!(state.entries.len(), 1);
    assert_eq!(state.used, vector(4, 8));
    drop(state);
    drop(successor);
}

fn trial_demand(epoch: u64, cpu: u64, memory: u64) -> WorkloadDemand {
    WorkloadDemand {
        trial: true,
        ..demand(epoch, cpu, memory)
    }
}

#[test]
fn contained_producers_coexist_within_known_task_headroom() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let mut first =
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 40)).expect("first contained");
    let mut second =
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 40)).expect("second contained");
    let snapshot = ledger.snapshot().expect("known claims");
    assert_eq!(snapshot.held, 2);
    assert_eq!(snapshot.unknown_peak_producers, 0);
    assert_eq!(snapshot.unknown_task_peak_producers, 0);
    assert_eq!(snapshot.active_bounded_producers, 2);
    assert_eq!(snapshot.managed_kernel_task_peak, Metric::Known(80));
    assert_eq!(snapshot.managed_memory_peak_bytes, Metric::Known(16));
    drop(second.pop());
    drop(first.pop());
    assert_eq!(ledger.snapshot().unwrap().held, 0);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn contained_fixed_planning_accounts_its_roots_once_beside_a_producer() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let incumbent =
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 40)).expect("incumbent leaf");
    let identity = ledger.new_family().expect("planning family");
    let roles = [
        FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    processes: 56,
                    ..vector(1, 20)
                }),
                ..demand(1, 1, 20)
            },
            retained: None,
        },
        FamilyRoleDemand {
            role: FamilyRole::Companion,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    peak_memory_bytes: 4,
                    ..ResourceVector::default()
                }),
                ..demand(1, 0, 4)
            },
            retained: None,
        },
    ];
    let family = [FamilyDemand {
        identity,
        roles: &roles,
    }];
    let claims = [
        MemoryClaim::UnknownProducerPeak,
        MemoryClaim::PlanningMetadata,
    ];
    assert!(matches!(
        ledger.reserve_families_claiming_contained(&family, Some(&claims), false, None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    let planning = ContainedProducerBound::for_fixed_planning(limits(16, 56), limits(1000, 1000));
    let owners = ledger
        .reserve_families_claiming_contained(&family, Some(&claims), false, Some(planning))
        .expect("the complete bounded planning group fits beside the incumbent");
    assert_eq!(owners.len(), 2);
    let snapshot = ledger.snapshot().expect("original charges");
    assert_eq!(snapshot.held, 3);
    assert_eq!(snapshot.active_bounded_producers, 2);
    assert_eq!(snapshot.unknown_task_peak_producers, 0);
    assert_eq!(snapshot.managed_kernel_task_peak, Metric::Known(96));
    drop(owners);
    drop(incumbent);
    assert_eq!(ledger.snapshot().unwrap().held, 0);
}

#[test]
fn summed_contained_task_ceilings_over_headroom_refuse_atomically() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let mut first =
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 60)).expect("first contained");
    assert!(matches!(
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 60)),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::KernelTasks))
    ));
    let snapshot = ledger.snapshot().expect("only the first remains");
    assert_eq!(snapshot.held, 1);
    assert_eq!(snapshot.used, vector(1, 8));
    assert_eq!(snapshot.managed_kernel_task_peak, Metric::Known(60));
    drop(first.pop());
}

#[test]
fn unknown_task_peak_still_serializes_against_contained_producers_in_both_orders() {
    let unknown_first = ledger(Metric::Known(100), Metric::Known(100));
    let mut held = reserve_single(
        &unknown_first,
        FamilyRole::Video,
        demand(1, 1, 8),
        Some(MemoryClaim::UnknownProducerPeak),
    )
    .expect("uncontained unknown producer");
    assert!(matches!(
        reserve_contained(&unknown_first, demand(1, 1, 8), contained(4, 4)),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(held.pop());

    // A default bounded-memory process root still has an unknown task peak.
    let bounded_root_first = ledger(Metric::Known(100), Metric::Known(100));
    let mut held = reserve_single(
        &bounded_root_first,
        FamilyRole::Audio,
        demand(1, 1, 8),
        None,
    )
    .expect("uncontained process root");
    assert!(matches!(
        reserve_contained(&bounded_root_first, demand(1, 1, 8), contained(4, 4)),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(held.pop());

    let contained_first = ledger(Metric::Known(100), Metric::Known(100));
    let mut held = reserve_contained(&contained_first, demand(1, 1, 8), contained(4, 4))
        .expect("contained producer");
    for claim in [None, Some(MemoryClaim::UnknownProducerPeak)] {
        assert!(matches!(
            reserve_single(&contained_first, FamilyRole::Audio, demand(1, 1, 8), claim),
            Err(AdmissionRefusal::InsufficientEvidence)
        ));
    }
    assert_eq!(contained_first.snapshot().unwrap().held, 1);
    drop(held.pop());
}

#[test]
fn contained_bound_without_known_capacity_keeps_the_serialized_unknown_claims() {
    let ledger = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    let mut held = reserve_contained(&ledger, demand(1, 1, 8), contained(4, 4))
        .expect("serialized cold producer");
    let snapshot = ledger.snapshot().expect("unknown claims");
    assert_eq!(snapshot.unknown_peak_producers, 1);
    assert_eq!(snapshot.unknown_task_peak_producers, 1);
    assert!(matches!(
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 4)),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(held.pop());
}

#[test]
fn contained_bound_must_describe_one_paid_process_root() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    // The demand must already pay the kernel memory ceiling.
    assert!(matches!(
        reserve_contained(&ledger, demand(1, 1, 8), contained(9, 4)),
        Err(AdmissionRefusal::InvalidBundle)
    ));
    let (identity, roles) = one_role(&ledger, FamilyRole::Video, demand(1, 1, 8));
    assert!(matches!(
        ledger.reserve_families_claiming_contained(
            &[FamilyDemand {
                identity,
                roles: &roles,
            }],
            None,
            false,
            Some(contained(4, 4)),
        ),
        Err(AdmissionRefusal::InvalidBundle)
    ));
    assert_eq!(ledger.snapshot().unwrap().held, 0);
}

#[test]
fn contained_trial_is_admitted_beside_a_contained_incumbent_only() {
    let ledger = ledger(Metric::Known(100), Metric::Known(100));
    let mut incumbent =
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 40)).expect("contained incumbent");
    assert_eq!(
        ledger.contained_incumbents(Some(contained(4, 40))),
        Ok(true)
    );
    let mut trial = reserve_contained(&ledger, trial_demand(1, 1, 8), contained(4, 40))
        .expect("contained trial beside the incumbent");
    let snapshot = ledger.snapshot().expect("both held");
    assert!(snapshot.trial_held);
    assert_eq!(snapshot.held, 2);
    // Trial slot uniqueness is unchanged.
    assert!(matches!(
        reserve_contained(&ledger, trial_demand(1, 1, 8), contained(4, 10)),
        Err(AdmissionRefusal::TrialAlreadyHeld)
    ));
    drop(trial.pop());
    drop(incumbent.pop());

    let ledger = self::ledger(Metric::Known(100), Metric::Known(100));
    let mut incumbent = reserve_single(
        &ledger,
        FamilyRole::Audio,
        demand(1, 1, 8),
        Some(MemoryClaim::UnknownProducerPeak),
    )
    .expect("unknown incumbent");
    assert_eq!(
        ledger.contained_incumbents(Some(contained(4, 4))),
        Err(AdmissionRefusal::InsufficientEvidence)
    );
    assert!(matches!(
        reserve_contained(&ledger, trial_demand(1, 1, 8), contained(4, 4)),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    assert!(!ledger.snapshot().unwrap().trial_held);
    drop(incumbent.pop());
    assert_eq!(ledger.contained_incumbents(None), Ok(false));
}

#[test]
fn contained_trial_with_unknown_capacity_still_requires_no_active_producer() {
    let ledger = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    let mut incumbent =
        reserve_contained(&ledger, demand(1, 1, 8), contained(4, 4)).expect("serialized incumbent");
    assert!(matches!(
        reserve_contained(&ledger, trial_demand(1, 1, 8), contained(4, 4)),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(incumbent.pop());
    let mut trial = reserve_contained(&ledger, trial_demand(1, 1, 8), contained(4, 4))
        .expect("serialized trial alone");
    assert!(ledger.snapshot().unwrap().trial_held);
    drop(trial.pop());
}

#[test]
fn contained_siblings_must_fit_their_delegated_parent_together() {
    // Leaves sized like the parent itself can starve or OOM each other.
    let ledger = self::ledger(Metric::Known(100), Metric::Known(100));
    let whole = ContainedProducerBound::new(limits(4, 40), limits(4, 40));
    let mut incumbent =
        reserve_contained(&ledger, demand(1, 1, 8), whole).expect("one leaf fills its parent");
    assert_eq!(
        ledger.contained_incumbents(Some(whole)),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    );
    assert!(matches!(
        reserve_contained(&ledger, trial_demand(1, 1, 8), whole),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    ));
    assert!(!ledger.snapshot().unwrap().trial_held);
    drop(incumbent.pop());

    // Half-parent leaves coexist; a third does not.
    let half = ContainedProducerBound::new(limits(2, 20), limits(4, 40));
    let mut first = reserve_contained(&ledger, demand(1, 1, 8), half).expect("first half");
    assert_eq!(ledger.contained_incumbents(Some(half)), Ok(true));
    let mut second =
        reserve_contained(&ledger, trial_demand(1, 1, 8), half).expect("trial in the second half");
    assert!(matches!(
        reserve_contained(&ledger, demand(1, 1, 8), half),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    ));
    assert_eq!(ledger.snapshot().unwrap().held, 2);
    drop(second.pop());
    drop(first.pop());

    // The parent's pids.max is checked independently of node headroom.
    let tasks = ContainedProducerBound::new(limits(1, 30), limits(100, 40));
    let mut first = reserve_contained(&ledger, demand(1, 1, 8), tasks).expect("first leaf");
    assert!(matches!(
        reserve_contained(&ledger, demand(1, 1, 8), tasks),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::KernelTasks))
    ));
    // A leaf of another delegated parent is not comparable evidence.
    let foreign = ContainedProducerBound::new(limits(1, 1), limits(100, 100));
    assert!(matches!(
        reserve_contained(&ledger, demand(1, 1, 8), foreign),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(first.pop());
    assert_eq!(ledger.snapshot().unwrap().held, 0);
}

#[test]
fn unknown_measured_dimensions_name_their_reason() {
    assert_eq!(
        capacity(Metric::Known(1), Metric::Known(1)).describe_unknown(),
        "none"
    );
    let mut unread = capacity(
        Metric::Known(1),
        Metric::Unknown(UnknownReason::Inaccessible),
    );
    unread.handles = Metric::Unknown(UnknownReason::Unbounded);
    unread.hardware_slots = Metric::Unknown(UnknownReason::InsufficientEvidence);
    assert_eq!(
        unread.unknown_measured(),
        [
            (ResourceDimension::Memory, UnknownReason::Inaccessible),
            (ResourceDimension::Handles, UnknownReason::Unbounded),
        ]
    );
    assert_eq!(
        unread.describe_unknown(),
        "Memory=Inaccessible, Handles=Unbounded"
    );
}

/// Only the exact fixed planning shape (one non-trial family: a Video
/// producer with a process root and a Companion holding heap metadata
/// alone) skips the residency rule; every other P/M bundle is refused.
#[test]
fn only_the_exact_planning_pair_skips_the_residency_rule() {
    let metadata = |resources: ResourceVector| WorkloadDemand {
        resources: Metric::Known(resources),
        limit_epoch: 1,
        trial: false,
    };
    let heap = ResourceVector {
        peak_memory_bytes: 12,
        ..ResourceVector::default()
    };
    let claims = [
        MemoryClaim::UnknownProducerPeak,
        MemoryClaim::PlanningMetadata,
    ];
    let reserve = |producer: WorkloadDemand, companion: WorkloadDemand, split: bool| {
        let ledger = ledger(Metric::Known(100), Metric::Known(100));
        let video = FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: producer,
            retained: None,
        };
        let held = FamilyRoleDemand {
            role: FamilyRole::Companion,
            demand: companion,
            retained: None,
        };
        let result = if split {
            let (first, second) = ([video], [held]);
            ledger.reserve_families_claiming(
                &[
                    FamilyDemand {
                        identity: ledger.new_family().expect("producer family"),
                        roles: &first,
                    },
                    FamilyDemand {
                        identity: ledger.new_family().expect("metadata family"),
                        roles: &second,
                    },
                ],
                Some(&claims),
            )
        } else {
            let roles = [video, held];
            ledger.reserve_families_claiming(
                &[FamilyDemand {
                    identity: ledger.new_family().expect("planning family"),
                    roles: &roles,
                }],
                Some(&claims),
            )
        };
        result.map(|held| held.len())
    };
    assert_eq!(reserve(demand(1, 1, 8), metadata(heap), false), Ok(2));
    let refused = Err(AdmissionRefusal::InvalidBundle);
    assert_eq!(
        reserve(demand(1, 1, 8), metadata(heap), true),
        refused,
        "different families"
    );
    let trial = WorkloadDemand {
        trial: true,
        ..demand(1, 1, 8)
    };
    assert_eq!(
        reserve(trial, metadata(heap), false),
        refused,
        "trial producer"
    );
    let processless = WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            processes: 0,
            ..vector(1, 8)
        }),
        ..demand(1, 1, 8)
    };
    assert_eq!(
        reserve(processless, metadata(heap), false),
        refused,
        "producer without a process root"
    );
    for (name, extra) in [
        (
            "cpu",
            ResourceVector {
                cpu_ns_per_second: 1,
                ..heap
            },
        ),
        ("handles", ResourceVector { handles: 1, ..heap }),
        (
            "scratch",
            ResourceVector {
                scratch_bytes: 1,
                ..heap
            },
        ),
        (
            "no heap",
            ResourceVector {
                peak_memory_bytes: 0,
                ..heap
            },
        ),
    ] {
        assert_eq!(
            reserve(demand(1, 1, 8), metadata(extra), false),
            refused,
            "metadata with {name}"
        );
    }
}

/// A joined rolling copy keeps memory, handles and scratch but no process,
/// CPU or unknown peak: the restart path's extinct-copy projection.
fn extinct_copy(memory: u64) -> ResourceVector {
    ResourceVector {
        scratch_bytes: 3,
        ..vector(1, memory)
    }
}

#[test]
fn a_demoted_extinct_copy_no_longer_serializes_but_a_live_unknown_peak_still_does() {
    let ledger = ledger(
        Metric::Known(100),
        Metric::Unknown(UnknownReason::InsufficientEvidence),
    );
    let unknown = MemoryClaim::UnknownProducerPeak;
    let copy_demand = WorkloadDemand {
        resources: Metric::Known(extinct_copy(8)),
        ..demand(1, 1, 8)
    };
    let mut copy = reserve_single(&ledger, FamilyRole::Video, copy_demand, Some(unknown))
        .expect("serialized cold copy");
    let binding = copy[0].0.custody_binding();
    // A real unknown-peak producer serializes the next process.
    assert!(matches!(
        reserve_single(&ledger, FamilyRole::Video, demand(1, 1, 8), Some(unknown)),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    {
        let state = ledger.inner.lock().unwrap();
        assert!(matches!(
            state.memory_claims_fit(&[(unknown, TaskClaim::UnknownProducerPeak)]),
            Err(AdmissionRefusal::InsufficientEvidence)
        ));
        assert!(matches!(
            state.task_claims_fit(&[(unknown, TaskClaim::UnknownProducerPeak)]),
            Err(AdmissionRefusal::InsufficientEvidence)
        ));
    }

    let charge = ResourceVector {
        cpu_ns_per_second: 0,
        processes: 0,
        ..extinct_copy(8)
    };
    {
        let mut state = ledger.inner.lock().unwrap();
        assert!(state.demote_extinct_copy(binding));
        // Idempotent: a re-entered join changes nothing.
        assert!(state.demote_extinct_copy(binding));
        assert_eq!(state.used, charge);
        let entry = &state.entries[&binding.reservation];
        assert_eq!(entry.resources, charge);
        assert_eq!(
            entry.memory_claim,
            MemoryClaim::KnownBounded {
                active_producer: false
            }
        );
        assert_eq!(entry.task_claim, TaskClaim::NoProducer);
        assert!(state
            .memory_claims_fit(&[(unknown, TaskClaim::UnknownProducerPeak)])
            .is_ok());
        assert!(state
            .task_claims_fit(&[(unknown, TaskClaim::UnknownProducerPeak)])
            .is_ok());
        // Two live unknown peaks beside it still serialize.
        assert!(matches!(
            state.memory_claims_fit(&[
                (unknown, TaskClaim::UnknownProducerPeak),
                (unknown, TaskClaim::UnknownProducerPeak),
            ]),
            Err(AdmissionRefusal::InsufficientEvidence)
        ));
        assert!(matches!(
            state.task_claims_fit(&[
                (unknown, TaskClaim::UnknownProducerPeak),
                (unknown, TaskClaim::UnknownProducerPeak),
            ]),
            Err(AdmissionRefusal::InsufficientEvidence)
        ));
    }
    let snapshot = ledger.snapshot().expect("snapshot");
    assert_eq!(snapshot.unknown_peak_producers, 0);
    let mut next = reserve_single(&ledger, FamilyRole::Video, demand(1, 1, 8), Some(unknown))
        .expect("the next copy is admitted beside an extinct copy");
    assert_eq!(
        ledger.snapshot().unwrap().used,
        charge.checked_add(vector(1, 8)).unwrap()
    );
    // ...and that live producer serializes a third one again.
    assert!(matches!(
        reserve_single(&ledger, FamilyRole::Audio, demand(1, 1, 8), None),
        Err(AdmissionRefusal::InsufficientEvidence)
    ));
    drop(next.pop());
    // The live reservation refunds whatever the entry now holds.
    drop(copy.pop());
    assert_eq!(ledger.snapshot().unwrap().used, ResourceVector::default());
}

#[test]
fn only_a_sole_uncontained_unknown_peak_copy_is_demoted() {
    let unknown = MemoryClaim::UnknownProducerPeak;
    let fresh = || {
        ledger(
            Metric::Known(100),
            Metric::Unknown(UnknownReason::InsufficientEvidence),
        )
    };
    let refused = |ledger: &ResourceLedger, binding: ReservationBinding, before: ResourceVector| {
        let mut state = ledger.inner.lock().unwrap();
        assert!(!state.demote_extinct_copy(binding));
        assert_eq!(state.used, before);
        let entry = &state.entries[&binding.reservation];
        assert_eq!(entry.resources, before);
        assert_eq!(entry.memory_claim, unknown);
    };

    // A trial member keeps full R.
    let trial = fresh();
    let held =
        reserve_single(&trial, FamilyRole::Video, demand(1, 1, 8), Some(unknown)).expect("copy");
    let binding = held[0].0.custody_binding();
    trial.inner.lock().unwrap().trial = Some(BTreeSet::from([binding.reservation]));
    refused(&trial, binding, vector(1, 8));
    trial.inner.lock().unwrap().trial = None;

    // A fenced or invalid ledger keeps full R.
    for fence in [true, false] {
        let fenced = fresh();
        let held = reserve_single(&fenced, FamilyRole::Video, demand(1, 1, 8), Some(unknown))
            .expect("copy");
        let binding = held[0].0.custody_binding();
        {
            let mut state = fenced.inner.lock().unwrap();
            if fence {
                state.native_overage_fenced = true;
            } else {
                state.invalid = true;
            }
        }
        refused(&fenced, binding, vector(1, 8));
    }

    // The Video role of a real two-role family (the fixed planning pair, the
    // one admitted shape with a second role) keeps full R.
    let shared = ledger(Metric::Known(100), Metric::Known(100));
    let metadata = WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            peak_memory_bytes: 4,
            ..ResourceVector::default()
        }),
        limit_epoch: 1,
        trial: false,
    };
    let roles = [
        FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: demand(1, 1, 8),
            retained: None,
        },
        FamilyRoleDemand {
            role: FamilyRole::Companion,
            demand: metadata,
            retained: None,
        },
    ];
    let family = [FamilyDemand {
        identity: shared.new_family().expect("family identity"),
        roles: &roles,
    }];
    let held = shared
        .reserve_families_claiming(&family, Some(&[unknown, MemoryClaim::PlanningMetadata]))
        .expect("two-role family");
    let video = held
        .iter()
        .map(|(reservation, _)| reservation.custody_binding())
        .find(|binding| {
            shared.inner.lock().unwrap().entries[&binding.reservation]
                .family_role
                .is_some_and(|(_, role)| role == FamilyRole::Video)
        })
        .expect("the family's Video role");
    {
        let mut state = shared.inner.lock().unwrap();
        let before = state.used;
        assert!(!state.demote_extinct_copy(video));
        assert_eq!(state.used, before);
        assert_eq!(state.entries[&video.reservation].memory_claim, unknown);
    }

    // A sole role that is not Video keeps full R.
    let audio = fresh();
    let held =
        reserve_single(&audio, FamilyRole::Audio, demand(1, 1, 8), Some(unknown)).expect("audio");
    refused(&audio, held[0].0.custody_binding(), vector(1, 8));

    // A binding that names the reservation under another epoch or ledger
    // is not this entry's binding.
    let mismatched = fresh();
    let held = reserve_single(
        &mismatched,
        FamilyRole::Video,
        demand(1, 1, 8),
        Some(unknown),
    )
    .expect("copy");
    let binding = held[0].0.custody_binding();
    for other in [
        ReservationBinding {
            allocation_epoch: binding.allocation_epoch + 1,
            ..binding
        },
        ReservationBinding {
            ledger: binding.ledger + 1,
            ..binding
        },
    ] {
        refused(&mismatched, other, vector(1, 8));
    }

    // A contained producer (a real contained admission: its enforced leaf
    // bound and the known claim pair it earns) keeps full R.
    let contained_ledger = ledger(Metric::Known(100), Metric::Known(100));
    let held = reserve_contained(&contained_ledger, demand(1, 4, 8), contained(8, 4))
        .expect("contained copy");
    let binding = held[0].0.custody_binding();
    assert!(
        contained_ledger.inner.lock().unwrap().entries[&binding.reservation]
            .contained
            .is_some()
    );
    {
        let mut state = contained_ledger.inner.lock().unwrap();
        let before = state.used;
        let claim = state.entries[&binding.reservation].memory_claim;
        assert!(!state.demote_extinct_copy(binding));
        assert_eq!(state.used, before);
        assert_eq!(state.entries[&binding.reservation].memory_claim, claim);
    }

    // A known bounded producer is not an unknown-peak copy.
    let known = ledger(Metric::Known(100), Metric::Known(100));
    let held = reserve_single(&known, FamilyRole::Video, demand(1, 1, 8), None).expect("producer");
    let binding = held[0].0.custody_binding();
    {
        let mut state = known.inner.lock().unwrap();
        assert!(!state.demote_extinct_copy(binding));
        assert_eq!(state.used, vector(1, 8));
    }

    // Two processes is not the one-root rolling-copy shape.
    let roots = fresh();
    let two = WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            processes: 2,
            ..vector(1, 8)
        }),
        ..demand(1, 1, 8)
    };
    let held = reserve_single(&roots, FamilyRole::Video, two, Some(unknown)).expect("two roots");
    let binding = held[0].0.custody_binding();
    refused(
        &roots,
        binding,
        ResourceVector {
            processes: 2,
            ..vector(1, 8)
        },
    );
}

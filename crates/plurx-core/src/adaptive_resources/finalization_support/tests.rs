use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

fn cap() -> ResourceCapacity {
    Metric::Known(ResourceVector {
        cpu_ns_per_second: 1_000_000,
        peak_memory_bytes: 1_000_000,
        handles: 100,
        processes: 100,
        hardware_slots: 100,
        tuner_slots: 100,
        scratch_bytes: 1_000_000,
    })
    .into()
}
fn ledger() -> ResourceLedger {
    ResourceLedger::with_capacity(1, cap()).expect("ledger")
}
fn fresh(ledger: &ResourceLedger) {
    ledger
        .observe_pinned_capacity(cap())
        .expect("actual fixture observation");
}
fn install(ledger: &ResourceLedger) -> Result<SupportIdentity, AdmissionRefusal> {
    ledger
        .reserve_finalization_support(
            FinalizationSupportProfile::fixture(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            1,
            |_| Ok(()),
        )
        .map(|(id, ())| id)
}
/// A producer with one process root and no contained ceilings.
fn root_demand() -> WorkloadDemand {
    WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            peak_memory_bytes: 1,
            processes: 1,
            ..ResourceVector::default()
        }),
        limit_epoch: 1,
        trial: false,
    }
}
fn contained_bound() -> ContainedProducerBound {
    ContainedProducerBound::new(
        crate::process::containment::NativeDomainLimits::new(4, 10).expect("fixture limits"),
        crate::process::containment::NativeDomainLimits::new(8, 20).expect("fixture parent"),
    )
}
/// A one-role family whose process root has contained ceilings, or none.
fn reserve_root(
    ledger: &ResourceLedger,
    contained: Option<ContainedProducerBound>,
) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
    let family = ledger.new_family().expect("family");
    let roles = [FamilyRoleDemand {
        role: FamilyRole::Video,
        demand: WorkloadDemand {
            resources: Metric::Known(ResourceVector {
                cpu_ns_per_second: 1,
                peak_memory_bytes: 8,
                handles: 1,
                processes: 1,
                ..ResourceVector::default()
            }),
            limit_epoch: 1,
            trial: false,
        },
        retained: None,
    }];
    ledger.reserve_families_claiming_contained(
        &[FamilyDemand {
            identity: family,
            roles: &roles,
        }],
        Some(&[MemoryClaim::UnknownProducerPeak]),
        false,
        contained,
    )
}
/// A processless known role, shaped as a direct read's: known bytes, no root.
fn demand(trial: bool) -> WorkloadDemand {
    WorkloadDemand {
        resources: Metric::Known(ResourceVector {
            peak_memory_bytes: 1,
            ..ResourceVector::default()
        }),
        limit_epoch: 1,
        trial,
    }
}

#[test]
fn support_requires_actual_fresh_nonfuture_known_ram_at_unchanged_epoch() {
    let ledger = ledger();
    let calls = AtomicUsize::new(0);
    let now = Instant::now();
    ledger.pin_evidence_clock(now);
    for observation in [
        None,
        Some(now - Duration::from_secs(2)),
        Some(now + Duration::from_secs(2)),
    ] {
        ledger.inner.lock().expect("state").capacity_observed_at = observation;
        assert_eq!(
            ledger
                .reserve_finalization_support(
                    FinalizationSupportProfile::fixture(),
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    1,
                    |_| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    }
                )
                .err(),
            Some(AdmissionRefusal::InsufficientEvidence)
        );
        assert_eq!(
            ledger.snapshot().expect("snapshot").used,
            ResourceVector::default()
        );
    }
    {
        let mut state = ledger.inner.lock().expect("state");
        state.capacity_observed_at = None;
    }
    let mut unknown_ram = cap();
    unknown_ram.memory_bytes = Metric::Unknown(UnknownReason::InsufficientEvidence);
    ledger
        .observe_pinned_capacity(unknown_ram)
        .expect("same epoch observation");
    assert_eq!(
        install(&ledger),
        Err(AdmissionRefusal::InsufficientEvidence)
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    fresh(&ledger);
    assert_eq!(ledger.snapshot().expect("snapshot").limit_epoch, 1);
    install(&ledger).expect("fresh known RAM now permits support");
}

/// A cold or loaded runner can deschedule a test for longer than the freshness
/// window between the fixture's observation and a reservation. Only the
/// ledger's own clock may age the evidence.
#[test]
fn a_stalled_test_does_not_age_the_fixture_observation() {
    let ledger = ledger();
    fresh(&ledger);
    std::thread::sleep(FRESH_FOR + Duration::from_millis(50));
    let (held, _) = ledger
        .reserve(demand(false))
        .expect("reservation after a host stall");
    install(&ledger).expect("support after a host stall");
    drop(held);
}

/// Reservation and support admit evidence up to exactly `FRESH_FOR` old and
/// refuse anything older; the snapshot reports the same age.
#[test]
fn capacity_evidence_expires_just_past_the_freshness_window() {
    let ledger = ledger();
    let observed = Instant::now();
    ledger
        .observe_capacity(cap(), observed)
        .expect("observation");
    ledger.pin_evidence_clock(observed + FRESH_FOR + Duration::from_nanos(1));
    assert_eq!(
        ledger.reserve(demand(false)).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    assert_eq!(
        install(&ledger),
        Err(AdmissionRefusal::InsufficientEvidence)
    );
    ledger.pin_evidence_clock(observed + FRESH_FOR);
    assert_eq!(
        ledger
            .snapshot()
            .expect("snapshot")
            .capacity_observation_age_ms,
        Metric::Known(1000)
    );
    let (held, _) = ledger
        .reserve(demand(false))
        .expect("evidence at the window's edge");
    install(&ledger).expect("support at the window's edge");
    drop(held);
}

/// A held sample admits however long ago it was taken, and the same sample is
/// refused again as soon as the hold is dropped.
#[test]
fn a_held_sample_stays_fresh_only_while_it_is_held() {
    let ledger = ledger();
    ledger
        .observe_capacity(cap(), Instant::now() - FRESH_FOR - Duration::from_millis(1))
        .expect("a sample the host then stalled on");
    assert_eq!(
        ledger.reserve(demand(false)).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    let held = ledger.hold_sampled_capacity();
    let (reservation, _) = ledger.reserve(demand(false)).expect("held sample");
    install(&ledger).expect("support from the held sample");
    drop(held);
    assert_eq!(
        ledger.reserve(demand(false)).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    drop(reservation);
}

#[test]
fn support_installation_checks_process_producers_trial_and_all_preflight_failures() {
    let ledger = ledger();
    fresh(&ledger);
    let first = reserve_root(&ledger, Some(contained_bound())).expect("first contained producer");
    let second = reserve_root(&ledger, Some(contained_bound())).expect("second contained producer");
    // Two producers with a process are one more than support may join while
    // it installs.
    assert_eq!(
        install(&ledger),
        Err(AdmissionRefusal::InsufficientEvidence)
    );
    assert!(ledger
        .snapshot()
        .expect("snapshot")
        .finalization_support
        .is_none());
    drop((first, second));
    let (trial, _) = ledger.reserve(demand(true)).expect("trial before support");
    assert_eq!(install(&ledger), Err(AdmissionRefusal::TrialAlreadyHeld));
    drop(trial);
    for failure in 0..5 {
        let mut state = ledger.inner.lock().expect("state");
        state.invalid = failure == 0;
        state.draining = failure == 1;
        state.native_overage_fenced = failure == 2;
        state.next_support_generation = if failure == 3 { u64::MAX } else { 1 };
        state.used.peak_memory_bytes = if failure == 4 { u64::MAX } else { 0 };
        drop(state);
        assert!(install(&ledger).is_err());
        assert!(ledger
            .snapshot()
            .expect("snapshot")
            .finalization_support
            .is_none());
    }
    let mut state = ledger.inner.lock().expect("state");
    state.used = ResourceVector::default();
    state.cap.memory_bytes = Metric::Known(1);
    drop(state);
    assert_eq!(
        install(&ledger),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    );
}

#[test]
fn support_is_additive_unknown_without_fake_producers_roots_or_trial_authority() {
    let ledger = ledger();
    fresh(&ledger);
    let identity = install(&ledger).expect("support");
    let baseline = ledger.snapshot().expect("support snapshot");
    assert_eq!(baseline.used.peak_memory_bytes, 64 * 1024);
    assert_eq!(baseline.held, 0);
    assert_eq!(baseline.unknown_peak_producers, 0);
    assert_eq!(baseline.unknown_task_peak_producers, 0);
    assert_eq!(baseline.used.processes, 0);
    assert!(matches!(
        baseline.managed_memory_peak_bytes,
        Metric::Unknown(_)
    ));
    assert!(matches!(
        baseline.managed_kernel_task_peak,
        Metric::Unknown(_)
    ));
    let (first, _) = ledger
        .reserve(root_demand())
        .expect("one conservative producer");
    assert_eq!(
        ledger.assess(root_demand()).expect("assessment").refusal,
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    assert_eq!(
        ledger.reserve(root_demand()).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    assert_eq!(
        ledger.reserve(demand(true)).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    assert_eq!(install(&ledger), Err(AdmissionRefusal::InvalidTransition));
    let mut foreign = identity;
    foreign.owner = Uuid::new_v4();
    assert_eq!(
        ledger.support_transition(
            foreign,
            FinalizationSupportPhase::ReservedUnallocated,
            FinalizationSupportPhase::Closing,
            || panic!("foreign identity must not reach census")
        ),
        Err(AdmissionRefusal::ReceiptMismatch)
    );
    drop(first);
    let after = ledger
        .snapshot()
        .expect("native retirement preserves support");
    assert_eq!(after.used, baseline.used);
    assert_eq!(after.held, 0);
    ledger.update_capacity(2, cap()).expect("capacity update");
    assert_eq!(
        ledger.snapshot().expect("support retained").used,
        baseline.used
    );
}

#[test]
fn support_joins_several_producers_only_when_each_has_contained_ceilings() {
    let ledger = ledger();
    fresh(&ledger);
    install(&ledger).expect("support");
    let reserve = |contained: Option<ContainedProducerBound>| reserve_root(&ledger, contained);
    let bound = contained_bound();
    let first = reserve(Some(bound)).expect("contained producer beside support");
    let second = reserve(Some(bound)).expect("second contained producer beside support");
    assert_eq!(
        ledger.contained_incumbents(Some(bound)),
        Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    );
    // Support still serializes every producer without contained ceilings.
    assert_eq!(
        reserve(None).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    // A processless known role (a direct read) joins them: it has no native
    // peak, and its bytes are charged.
    let before = ledger.snapshot().expect("support and two producers").used;
    let (direct, _) = ledger
        .reserve(demand(false))
        .expect("processless role beside support and contained producers");
    assert_eq!(
        ledger
            .snapshot()
            .expect("direct charged")
            .used
            .peak_memory_bytes,
        before.peak_memory_bytes + 1
    );
    drop(direct);
    let snapshot = ledger.snapshot().expect("support and two producers");
    assert_eq!(snapshot.held, 2);
    assert!(matches!(
        snapshot.managed_kernel_task_peak,
        Metric::Unknown(_)
    ));
    drop((first, second));
}

/// A direct read is a domain and a source with known bytes and no process.
/// Support (the ordinary finite finalizer) neither blocks it nor is blocked
/// by it, and every byte stays charged against capacity.
#[test]
fn processless_known_roles_coexist_with_support_and_stay_charged() {
    let ledger = ledger();
    fresh(&ledger);
    let (held, _) = ledger
        .reserve(demand(false))
        .expect("direct read before support");
    let (also, _) = ledger.reserve(demand(false)).expect("second direct role");
    install(&ledger).expect("processless roles do not block support");
    let base = ledger.snapshot().expect("support and two roles").used;
    // The read domain and the source are one Companion family each, reserved
    // together with default claims, as prepare_direct_source does.
    let role = [FamilyRoleDemand {
        role: FamilyRole::Companion,
        demand: demand(false),
        retained: None,
    }];
    let (domain, source) = (
        ledger.new_family().expect("domain family"),
        ledger.new_family().expect("source family"),
    );
    let pair = ledger
        .reserve_families_claiming_contained(
            &[
                FamilyDemand {
                    identity: domain,
                    roles: &role,
                },
                FamilyDemand {
                    identity: source,
                    roles: &role,
                },
            ],
            None,
            false,
            None,
        )
        .expect("a domain and source pair beside support");
    assert_eq!(pair.len(), 2);
    assert_eq!(
        ledger
            .snapshot()
            .expect("pair charged")
            .used
            .peak_memory_bytes,
        base.peak_memory_bytes + 2
    );
    // A process root still joins support alone.
    let (root, _) = ledger
        .reserve(root_demand())
        .expect("one root beside support");
    assert_eq!(
        ledger.reserve(root_demand()).err(),
        Some(AdmissionRefusal::InsufficientEvidence)
    );
    // Capacity still bounds the processless bytes.
    let mut state = ledger.inner.lock().expect("state");
    state.cap.memory_bytes = Metric::Known(state.used.peak_memory_bytes);
    drop(state);
    assert_eq!(
        ledger.reserve(demand(false)).err(),
        Some(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
    );
    drop((held, also, pair, root));
}

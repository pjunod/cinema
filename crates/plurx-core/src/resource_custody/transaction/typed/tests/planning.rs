//! Durable discovered-source copy growth, using audit DTOs only. No receipt
//! or native launch authority is created by this transaction fixture.
use super::*;

fn planning_source_fixture() -> (Fixture, v2::Envelope) {
    let mut f = fixture(false);
    let original = typed_manifest(&f);
    let (manifest, envelopes, _) = v2::tests::planning::planning_fixture();
    // Bind every nested owner/graph association to this real journal fixture.
    let rebind = |json: String| {
        json.replace(
            &manifest.owner_id.uuid().to_string(),
            &original.owner_id.uuid().to_string(),
        )
        .replace(
            &manifest.graph_id.uuid().to_string(),
            &original.graph_id.uuid().to_string(),
        )
    };
    let manifest: v2::Manifest = codec::decode(&rebind(codec::encode(&manifest).unwrap())).unwrap();
    let full: v2::Envelope = codec::decode(&rebind(
        codec::encode(
            envelopes
                .iter()
                .find(|e| matches!(e.planned, v2::MemberPlan::FixedProbeDiscoverSourceV1 { .. }))
                .unwrap(),
        )
        .unwrap(),
    ))
    .unwrap();
    let Command::PrepareTyped { batch, .. } = &mut f.command.command else {
        unreachable!()
    };
    batch.obligations[0].manifest = manifest;
    (f, full)
}

#[test]
fn journal_pairs_metadata_with_bounded_planning_only_with_a_sealed_loader() {
    use crate::adaptive_resources::MemoryClaim;

    let (mut fixture, _) = planning_source_fixture();
    let (metadata, _reservation) = new_obligation(fixture.owner, vector(10));
    let Command::PrepareTyped { batch, handles, .. } = &mut fixture.command.command else {
        unreachable!()
    };
    batch.obligations[0].memory_claim = MemoryClaim::KnownBounded {
        active_producer: true,
    };
    let graph_id = v2::Id::new(Uuid::new_v4()).unwrap();
    let member_id = v2::Id::new(Uuid::new_v4()).unwrap();
    let mut handle = handles[0].clone();
    handle.obligation_id = Uuid::new_v4();
    handle.graph_id = graph_id.uuid();
    handle.runtime_binding = metadata.runtime_binding;
    handles.push(handle);
    batch.obligations.push(TypedNewObligation {
        runtime_binding: metadata.runtime_binding,
        allocation_epoch: metadata.allocation_epoch,
        resources: ResourceVector {
            peak_memory_bytes: 10,
            ..ResourceVector::default()
        },
        memory_claim: MemoryClaim::PlanningMetadata,
        manifest: v2::Manifest {
            version: 2,
            owner_id: v2::Id::new(fixture.owner).unwrap(),
            graph_id,
            attempt_id: None,
            members: vec![v2::MemberPlan::FixedProbeMetadataV1 {
                slot: v2::MemberSlot {
                    member_id,
                    owned_by: None,
                    depends_on: vec![],
                    protected_paths: vec![],
                },
                metadata: v2::FixedProbeMetadataV1 {
                    version: 1,
                    member_id,
                    metadata_id: v2::Id::new(Uuid::new_v4()).unwrap(),
                    retained_memory_bytes: 10,
                },
            }],
        },
    });
    batch.families[0]
        .roles
        .push((Role::Companion, RoleTarget::New(1)));
    assert!(execute(&mut fixture.storage, &fixture.command, fixture.owner).is_err());

    let Command::PrepareTyped { batch, .. } = &mut fixture.command.command else {
        unreachable!()
    };
    let task = batch.obligations[0]
        .manifest
        .members
        .iter_mut()
        .find_map(|member| match member {
            v2::MemberPlan::FixedPlanningEngineTaskV1 { task, .. } => Some(task),
            _ => None,
        })
        .unwrap();
    task.dependency_tool_locator = "/usr/lib/ld-linux-x86-64.so.2".into();
    assert_eq!(prepare(&mut fixture).obligations.len(), 2);
    let durable = snapshot(&fixture.storage.connection, &fixture.storage.witness).unwrap();
    assert!(durable
        .obligations
        .iter()
        .any(|role| role.memory_claim == MemoryClaim::PlanningMetadata));
}

#[test]
fn discovered_source_growth_commits_original_parent_and_child_but_refuses_copy_removal() {
    let (mut f, full) = planning_source_fixture();
    let prepared = prepare(&mut f);
    let handle = &prepared.obligations[0];
    let mut parent = full.clone();
    let Some(v2::Observed::FixedProbeDiscoverSourceV1 { source }) = &mut parent.observed else {
        unreachable!()
    };
    source.copies.truncate(1);
    let armed = change_command(
        handle,
        sequence(&f),
        Mutation::Arm {
            members: vec![full.planned.member_id()],
        },
    );
    execute(&mut f.storage, &armed, f.owner).unwrap();
    let acquired = change_command(
        handle,
        sequence(&f),
        Mutation::RecordTypedAcquired {
            envelope: parent.clone(),
        },
    );
    execute(&mut f.storage, &acquired, f.owner).unwrap();
    let sealed = change_command(handle, sequence(&f), Mutation::Seal);
    execute(&mut f.storage, &sealed, f.owner).unwrap();
    let growth = change_command(
        handle,
        sequence(&f),
        Mutation::RecordTypedAcquired {
            envelope: full.clone(),
        },
    );
    execute(&mut f.storage, &growth, f.owner).unwrap();
    let after = sequence(&f);
    // Retry the exact operation, not a new parent-copy acquisition.
    execute(&mut f.storage, &growth, f.owner).unwrap();
    assert_eq!(sequence(&f), after);
    let removal = change_command(
        handle,
        after,
        Mutation::RecordTypedAcquired { envelope: parent },
    );
    assert!(execute(&mut f.storage, &removal, f.owner).is_err());
    assert_eq!(sequence(&f), after);
    let snapshot = snapshot(&f.storage.connection, &f.storage.witness).unwrap();
    assert_eq!(snapshot.total, vector(10));
    let ObligationInventory::TypedV2 { members, .. } = &snapshot.obligations[0].inventory else {
        unreachable!()
    };
    assert!(members.iter().any(|member| member.envelope == full));
}

#[test]
fn v7_typed_prepare_persists_complete_planning_adapter_inventory() {
    let (mut f, _) = planning_source_fixture();
    let expected = typed_manifest(&f)
        .members
        .iter()
        .map(|m| m.adapter().to_owned())
        .collect::<BTreeSet<_>>();
    let prepared = prepare(&mut f);
    assert_eq!(prepared.obligations.len(), 1);
    let mut statement = f
        .storage
        .connection
        .prepare("SELECT adapter FROM members")
        .unwrap();
    let actual = statement
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<BTreeSet<_>, _>>()
        .unwrap();
    assert_eq!(actual, expected);
    assert!(actual.contains("fixed_probe_discover_source"));
    assert!(actual.contains("fixed_probe_discover_task"));
    assert!(actual.contains("fixed_planning_engine_task"));
    assert_eq!(
        crate::resource_custody::transaction::snapshot(&f.storage.connection, &f.storage.witness)
            .unwrap()
            .obligations
            .len(),
        1
    );
}

/// Restart closure of the exact stuck shape: P is AcquisitionPossible with
/// armed LiveOnly roots and tasks and an acquired discovered source; M is
/// still Prepared. Every daemon was PID 1 of a private PID namespace on one
/// boot; a later daemon recorded the SAME namespace token.
#[cfg(target_os = "linux")]
pub(super) mod namespace_extinction {
    use super::*;
    use crate::adaptive_resources::MemoryClaim;
    use crate::resource_custody::planning_exit::tests::init_owner;

    const OLD_NAMESPACE: &str = "7:4026532757";
    const OTHER_NAMESPACE: &str = "7:4026532774";

    struct Stuck {
        f: Fixture,
        old: OwnerIdentity,
        p: Uuid,
        m: Uuid,
        _metadata: crate::adaptive_resources::ResourceReservation,
    }

    fn row_sequence(f: &Fixture, obligation: Uuid) -> i64 {
        f.storage
            .connection
            .query_row(
                "SELECT sequence FROM obligations WHERE obligation_id=?1",
                [obligation.as_bytes()],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn phase(f: &Fixture, obligation: Uuid) -> String {
        f.storage
            .connection
            .query_row(
                "SELECT phase FROM obligations WHERE obligation_id=?1",
                [obligation.as_bytes()],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// A planning graph spends processes and memory, never a device or scratch.
    fn planning_vector() -> ResourceVector {
        ResourceVector {
            hardware_slots: 0,
            tuner_slots: 0,
            scratch_bytes: 0,
            ..vector(10)
        }
    }

    /// The planning P+M family under `old`, driven through the real journal
    /// transitions the original daemon committed before it aborted.
    fn stuck_family(old: OwnerIdentity, earlier: &[OwnerIdentity]) -> Stuck {
        stuck_family_claiming(old, earlier, MemoryClaim::UnknownProducerPeak)
    }

    fn stuck_family_claiming(
        old: OwnerIdentity,
        earlier: &[OwnerIdentity],
        claim: MemoryClaim,
    ) -> Stuck {
        let mut f = fixture_for(false, old, earlier);
        let owner = f.owner;
        let original = typed_manifest(&f);
        let (manifest, envelopes, _) = v2::tests::planning::planning_fixture();
        let rebind = |json: String| {
            json.replace(
                &manifest.owner_id.uuid().to_string(),
                &original.owner_id.uuid().to_string(),
            )
            .replace(
                &manifest.graph_id.uuid().to_string(),
                &original.graph_id.uuid().to_string(),
            )
        };
        let mut manifest: v2::Manifest =
            codec::decode(&rebind(codec::encode(&manifest).unwrap())).unwrap();
        for member in &mut manifest.members {
            if let v2::MemberPlan::LegacyV1 { planned } = member {
                planned.domain = "local_process_observation_v1".into();
                planned.recovery = RecoveryMethod::LiveOnly {
                    reason: v2::FIXED_PLANNING_ROOT_LIVE_ONLY_REASON.into(),
                };
            }
            // A bounded planning producer names its sealed loader.
            if let v2::MemberPlan::FixedPlanningEngineTaskV1 { task, .. } = member {
                if claim != MemoryClaim::UnknownProducerPeak {
                    task.dependency_tool_locator = "/usr/lib/ld-linux-x86-64.so.2".into();
                }
            }
        }
        let source: v2::Envelope = codec::decode(&rebind(
            codec::encode(
                envelopes
                    .iter()
                    .find(|e| {
                        matches!(e.planned, v2::MemberPlan::FixedProbeDiscoverSourceV1 { .. })
                    })
                    .unwrap(),
            )
            .unwrap(),
        ))
        .unwrap();
        let (metadata, metadata_reservation) = new_obligation(owner, vector(10));
        let Command::PrepareTyped { batch, handles, .. } = &mut f.command.command else {
            unreachable!()
        };
        batch.obligations[0].manifest = manifest.clone();
        batch.obligations[0].memory_claim = claim;
        batch.obligations[0].resources = planning_vector();
        let graph_id = v2::Id::new(Uuid::new_v4()).unwrap();
        let member_id = v2::Id::new(Uuid::new_v4()).unwrap();
        let mut handle = handles[0].clone();
        handle.obligation_id = Uuid::new_v4();
        handle.graph_id = graph_id.uuid();
        handle.runtime_binding = metadata.runtime_binding;
        handles.push(handle);
        batch.obligations.push(TypedNewObligation {
            runtime_binding: metadata.runtime_binding,
            allocation_epoch: metadata.allocation_epoch,
            resources: ResourceVector {
                peak_memory_bytes: 10,
                ..ResourceVector::default()
            },
            memory_claim: MemoryClaim::PlanningMetadata,
            manifest: v2::Manifest {
                version: 2,
                owner_id: v2::Id::new(owner).unwrap(),
                graph_id,
                attempt_id: None,
                members: vec![v2::MemberPlan::FixedProbeMetadataV1 {
                    slot: v2::MemberSlot {
                        member_id,
                        owned_by: None,
                        depends_on: vec![],
                        protected_paths: vec![],
                    },
                    metadata: v2::FixedProbeMetadataV1 {
                        version: 1,
                        member_id,
                        metadata_id: v2::Id::new(Uuid::new_v4()).unwrap(),
                        retained_memory_bytes: 10,
                    },
                }],
            },
        });
        batch.families[0]
            .roles
            .push((Role::Companion, RoleTarget::New(1)));
        let prepared = prepare(&mut f);
        let (p, m) = (&prepared.obligations[0], &prepared.obligations[1]);
        let (p_id, m_id) = (p.obligation_id, m.obligation_id);
        let armed = change_command(
            p,
            row_sequence(&f, p_id),
            Mutation::Arm {
                members: manifest.members.iter().map(|m| m.member_id()).collect(),
            },
        );
        execute(&mut f.storage, &armed, owner).unwrap();
        let acquired = change_command(
            p,
            row_sequence(&f, p_id),
            Mutation::RecordTypedAcquired { envelope: source },
        );
        execute(&mut f.storage, &acquired, owner).unwrap();
        assert_eq!(phase(&f, p_id), "acquisition_possible");
        assert_eq!(phase(&f, m_id), "prepared");
        let old = f
            .storage
            .connection
            .query_row(
                "SELECT os_boot_json,daemon_process_json,platform_domain_json FROM owners WHERE owner_id=?1",
                [owner.as_bytes()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .map(|(boot, process, domain)| OwnerIdentity {
                owner_id: owner,
                node_id: "fixture-node".into(),
                cluster_id: "fixture-cluster".into(),
                os_boot: codec::decode(&boot).unwrap(),
                daemon_process: codec::decode(&process).unwrap(),
                platform_domain: codec::decode(&domain).unwrap(),
            })
            .unwrap();
        Stuck {
            f,
            old,
            p: p_id,
            m: m_id,
            _metadata: metadata_reservation,
        }
    }

    /// Register later owners in order, the last as the restarting daemon,
    /// then run the startup closure exactly as journal open does.
    fn restart(
        stuck: &mut Stuck,
        later: &[OwnerIdentity],
    ) -> Result<RecoverySnapshot, CustodyError> {
        for owner in later {
            register_owner(&mut stuck.f.storage.connection, owner).unwrap();
        }
        let current = later.last().unwrap().clone();
        let before = snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).unwrap();
        let options = options(stuck.f._root.path(), current, InstallationContext::Existing);
        crate::resource_custody::planning_exit::close_previous(
            &mut stuck.f.storage,
            &options,
            before,
        )
    }

    fn audit(f: &Fixture, obligation: Uuid) -> v2::PlanningNamespaceExit {
        let json: String = f
            .storage
            .connection
            .query_row(
                "SELECT settlement_json FROM obligations WHERE obligation_id=?1",
                [obligation.as_bytes()],
                |r| r.get(0),
            )
            .unwrap();
        let v2::SettlementDocument::PlanningNamespaceExit(record) =
            v2::decode_settlement(&json).unwrap()
        else {
            panic!("namespace extinction audit");
        };
        record
    }

    fn assert_held(stuck: &Stuck) {
        assert_eq!(phase(&stuck.f, stuck.p), "acquisition_possible");
        assert_eq!(phase(&stuck.f, stuck.m), "prepared");
        let durable = snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).unwrap();
        assert_eq!(durable.obligations.len(), 2);
    }

    #[test]
    fn recycled_namespace_token_settles_the_stuck_planning_family_p_before_m() {
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let witness = init_owner(OLD_NAMESPACE, 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        let closed = restart(&mut stuck, &[witness.clone(), current.clone()]).unwrap();
        assert!(closed.obligations.is_empty());
        assert_eq!(closed.total, ResourceVector::default());
        for obligation in [stuck.p, stuck.m] {
            assert_eq!(phase(&stuck.f, obligation), "settled");
            let record = audit(&stuck.f, obligation);
            assert_eq!(record.owner_id.uuid(), stuck.old.owner_id);
            assert_eq!(record.witness_owner_id.uuid(), witness.owner_id);
            assert_eq!(record.closing_owner_id.uuid(), current.owner_id);
        }
        assert_eq!(
            audit(&stuck.f, stuck.p).prior_phase,
            Phase::AcquisitionPossible
        );
        assert_eq!(audit(&stuck.f, stuck.m).prior_phase, Phase::Prepared);
        assert!(row_sequence(&stuck.f, stuck.p) < row_sequence(&stuck.f, stuck.m));
        let open_members: i64 = stuck
            .f
            .storage
            .connection
            .query_row(
                "SELECT count(*) FROM members WHERE phase!='closed'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(open_members, 0);
        // Reconstruction re-derives the proof from the recorded owners.
        snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).unwrap();
        // A second startup finds nothing left to close.
        let again = options(
            stuck.f._root.path(),
            current.clone(),
            InstallationContext::Existing,
        );
        let durable = snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).unwrap();
        let after = row_sequence(&stuck.f, stuck.m);
        crate::resource_custody::planning_exit::close_previous(
            &mut stuck.f.storage,
            &again,
            durable,
        )
        .unwrap();
        assert_eq!(row_sequence(&stuck.f, stuck.m), after);
    }

    #[test]
    fn edited_witness_in_the_audit_fails_reconstruction() {
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let witness = init_owner(OLD_NAMESPACE, 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[witness.clone(), current.clone()]).unwrap();
        let (from, to) = (witness.owner_id.to_string(), current.owner_id.to_string());
        stuck
            .f
            .storage
            .connection
            .execute(
                "UPDATE obligations SET settlement_json=replace(settlement_json,?1,?2) WHERE obligation_id=?3",
                rusqlite::params![from, to, stuck.p.as_bytes()],
            )
            .unwrap();
        stuck
            .f
            .storage
            .connection
            .execute(
                "UPDATE members SET proof_json=replace(proof_json,?1,?2) WHERE obligation_id=?3",
                rusqlite::params![from, to, stuck.p.as_bytes()],
            )
            .unwrap();
        assert!(snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).is_err());
    }

    /// Ordinary restarts never recycle the token: a later same-boot init of a
    /// distinct namespace registered under the installation lock proves the
    /// old init exited, and settles the family exactly as a recycled token.
    #[test]
    fn later_init_of_a_distinct_namespace_settles_the_stuck_planning_family() {
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let later = init_owner("7:4026532811", 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        let closed = restart(&mut stuck, &[later.clone(), current.clone()]).unwrap();
        assert!(closed.obligations.is_empty());
        assert_eq!(closed.total, ResourceVector::default());
        for obligation in [stuck.p, stuck.m] {
            assert_eq!(phase(&stuck.f, obligation), "settled");
            let record = audit(&stuck.f, obligation);
            assert_eq!(record.witness_owner_id.uuid(), later.owner_id);
            assert_eq!(record.closing_owner_id.uuid(), current.owner_id);
        }
        // Reconstruction re-derives the proof from the recorded owners.
        snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).unwrap();
    }

    /// The test process is not PID 1, so the current owner cannot witness by
    /// itself here; in production the restarted daemon is PID 1 of its own
    /// fresh namespace and witnesses the old init's exit.
    /// No settlement of the current format fits a graph that a reboot ended.
    /// Its charge is dropped at each start, but both rows stay in the journal
    /// and count toward its limit.
    #[test]
    fn a_reboot_leaves_the_planning_family_unsettled_and_uncharged() {
        use crate::resource_custody::ended_processes::{closures, select};
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let mut current = init_owner(OTHER_NAMESPACE, 900);
        current.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        };
        restart(&mut stuck, &[current.clone()]).unwrap();
        assert_held(&stuck);
        let mut recovered =
            snapshot(&stuck.f.storage.connection, &stuck.f.storage.witness).unwrap();
        for record in &mut recovered.obligations {
            // The fixture's charge has every resource. Planning has none of these.
            record.resources.hardware_slots = 0;
            record.resources.tuner_slots = 0;
            record.resources.scratch_bytes = 0;
        }
        let ended = BTreeSet::from([stuck.old.owner_id]);
        assert_eq!(
            select(&recovered, &current, &ended),
            BTreeSet::from([stuck.p, stuck.m])
        );
        assert!(closures(&recovered, &current, &ended).unwrap().is_empty());
    }

    #[test]
    fn a_different_namespace_token_without_a_witness_keeps_refusing() {
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[current]).unwrap();
        assert_held(&stuck);
    }

    #[test]
    fn a_witness_registered_before_the_old_owner_proves_nothing() {
        // Its namespace could have died before the old one was created.
        let earlier = init_owner(OLD_NAMESPACE, 89_920_990);
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[earlier]);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[current]).unwrap();
        assert_held(&stuck);
    }

    #[test]
    fn a_later_registered_witness_that_started_earlier_keeps_refusing() {
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let witness = init_owner(OLD_NAMESPACE, 89_900_000);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[witness, current]).unwrap();
        assert_held(&stuck);
    }

    #[test]
    fn a_non_init_old_daemon_keeps_refusing_even_with_a_recycled_token() {
        // Its children could have been reparented and survived it.
        let mut old = init_owner(OLD_NAMESPACE, 89_914_803);
        old.daemon_process.pid = 7;
        let mut stuck = stuck_family(old, &[]);
        let witness = init_owner(OLD_NAMESPACE, 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[witness, current]).unwrap();
        assert_held(&stuck);
    }

    #[test]
    fn unknown_old_namespace_or_boot_keeps_refusing() {
        let mut old = init_owner(OLD_NAMESPACE, 89_914_803);
        old.platform_domain.namespace = None;
        old.platform_domain.continuity_provider = None;
        let mut stuck = stuck_family(old, &[]);
        let witness = init_owner(OLD_NAMESPACE, 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[witness.clone(), current.clone()]).unwrap();
        assert_held(&stuck);

        let mut old = init_owner(OLD_NAMESPACE, 89_914_803);
        old.os_boot = BootIdentity::Unknown {
            reason: "fixture".into(),
        };
        let mut stuck = stuck_family(old, &[]);
        let witness = init_owner(OLD_NAMESPACE, 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        restart(&mut stuck, &[witness, current]).unwrap();
        assert_held(&stuck);
    }

    #[test]
    fn the_current_owner_is_a_witness_only_while_it_is_actually_pid_one() {
        // It records PID 1 of the old token, but this test process is not the
        // init of the namespace it observes, so the live check refuses.
        assert_ne!(std::process::id(), 1);
        let mut stuck = stuck_family(init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let current = init_owner(OLD_NAMESPACE, 89_920_990);
        restart(&mut stuck, &[current]).unwrap();
        assert_held(&stuck);
    }

    #[test]
    fn a_graph_with_external_custody_is_out_of_scope_even_when_the_namespace_died() {
        // The ordinary typed fixture holds a source, a VOD task and scratch.
        let mut f = fixture_for(false, init_owner(OLD_NAMESPACE, 89_914_803), &[]);
        let prepared = prepare(&mut f);
        let id = prepared.obligations[0].obligation_id;
        let witness = init_owner(OLD_NAMESPACE, 89_920_990);
        let current = init_owner(OTHER_NAMESPACE, 92_690_680);
        for owner in [&witness, &current] {
            register_owner(&mut f.storage.connection, owner).unwrap();
        }
        let before = snapshot(&f.storage.connection, &f.storage.witness).unwrap();
        let options = options(f._root.path(), current, InstallationContext::Existing);
        crate::resource_custody::planning_exit::close_previous(&mut f.storage, &options, before)
            .unwrap();
        assert_eq!(phase(&f, id), "prepared");
    }

    /// The next daemon on this data directory, opened as production opens it.
    pub(in super::super) fn reopen(
        root: &std::path::Path,
        owner: &OwnerIdentity,
    ) -> CustodyJournal {
        CustodyJournal::open(options(root, owner.clone(), InstallationContext::Existing))
            .expect("the next daemon opens the journal")
            .0
    }

    /// Prepare one new planning producer whose native peak is unknown.
    pub(in super::super) async fn prepare_unknown_producer(
        journal: &CustodyJournal,
        owner: &OwnerIdentity,
    ) -> Result<Uuid, CustodyError> {
        let (manifest, _, _) = v2::tests::planning::planning_fixture();
        let mut manifest: v2::Manifest = codec::decode(
            &codec::encode(&manifest)
                .unwrap()
                .replace(
                    &manifest.owner_id.uuid().to_string(),
                    &owner.owner_id.to_string(),
                )
                .replace(
                    &manifest.graph_id.uuid().to_string(),
                    &Uuid::new_v4().to_string(),
                ),
        )
        .unwrap();
        for member in &mut manifest.members {
            if let v2::MemberPlan::LegacyV1 { planned } = member {
                planned.domain = "local_process_observation_v1".into();
                planned.recovery = RecoveryMethod::LiveOnly {
                    reason: v2::FIXED_PLANNING_ROOT_LIVE_ONLY_REASON.into(),
                };
            }
        }
        let (new, _reservation) = new_obligation(owner.owner_id, planning_vector());
        let (operation, obligation) = (Uuid::new_v4(), Uuid::new_v4());
        let result = journal
            .prepare_typed(
                operation,
                TypedPrepareBatch {
                    obligations: vec![TypedNewObligation {
                        runtime_binding: new.runtime_binding,
                        allocation_epoch: new.allocation_epoch,
                        resources: new.resources,
                        memory_claim: MemoryClaim::UnknownProducerPeak,
                        manifest,
                    }],
                    families: vec![FamilyRequest {
                        family: journal.new_family(),
                        roles: vec![(Role::Video, RoleTarget::New(0))],
                    }],
                    trial: false,
                },
                vec![obligation],
                deadline(),
            )
            .expect("prepare queued")
            .wait()
            .await;
        journal.acknowledge(operation).expect("prepare decided");
        result.map(|_| obligation)
    }

    pub(in super::super) fn on_another_boot(marker: u64) -> OwnerIdentity {
        let mut owner = init_owner(OTHER_NAMESPACE, marker);
        owner.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        };
        owner
    }

    /// The host rebooted while a planning graph was in flight. The ledger does
    /// not charge what that graph left behind, so the journal must not refuse a
    /// producer for it either, on this start or on any later one.
    #[tokio::test]
    async fn planning_left_by_an_earlier_boot_does_not_refuse_a_new_producer() {
        for claim in [
            MemoryClaim::UnknownProducerPeak,
            MemoryClaim::KnownBounded {
                active_producer: true,
            },
        ] {
            let Stuck { f, p, m, .. } =
                stuck_family_claiming(init_owner(OLD_NAMESPACE, 1), &[], claim);
            let Fixture {
                _root: root,
                storage,
                ..
            } = f;
            drop(storage);
            let mut left = BTreeSet::from([p, m]);
            for marker in [2, 3] {
                let owner = on_another_boot(marker);
                let journal = reopen(root.path(), &owner);
                assert_eq!(
                    journal.ended_obligations(),
                    &left,
                    "{claim:?}: the ledger charges none of these"
                );
                let live = prepare_unknown_producer(&journal, &owner)
                    .await
                    .unwrap_or_else(|error| panic!("{claim:?}, start {marker}: {error:?}"));
                // The producer of this instance still holds the only slot.
                assert_eq!(
                    prepare_unknown_producer(&journal, &owner)
                        .await
                        .unwrap_err()
                        .kind,
                    ErrorKind::ProducerBusy
                );
                journal.drain().expect("journal closed");
                left.insert(live);
            }
            // Nothing was settled for it: an older release can still open this.
            let connection =
                Connection::open(root.path().join("resource-custody/obligations.sqlite3")).unwrap();
            let unsettled: i64 = connection
                .query_row(
                    "SELECT count(*) FROM obligations WHERE phase!='settled' AND settlement_json IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(unsettled, 4);
        }
    }

    /// Without a proof that its processes ended, the graph may still run.
    #[tokio::test]
    async fn planning_left_by_an_unproven_exit_still_refuses_a_new_producer() {
        let mut old = init_owner(OLD_NAMESPACE, 1);
        old.daemon_process.pid = 7;
        let Stuck { f, .. } = stuck_family(old, &[]);
        let Fixture {
            _root: root,
            storage,
            ..
        } = f;
        drop(storage);
        let owner = init_owner(OTHER_NAMESPACE, 2);
        let journal = reopen(root.path(), &owner);
        assert!(journal.ended_obligations().is_empty());
        assert_eq!(
            prepare_unknown_producer(&journal, &owner)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::ProducerBusy
        );
        journal.drain().expect("journal closed");
    }
}

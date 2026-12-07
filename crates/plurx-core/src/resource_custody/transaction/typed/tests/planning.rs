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

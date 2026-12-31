use super::*;
use crate::adaptive_resources::{MemoryClaim, ResourceVector};
use crate::resource_custody::planning_exit::tests::init_owner;
use codec_v2 as v2;

const OLD_NAMESPACE: &str = "7:4026532757";
const NEW_NAMESPACE: &str = "7:4026532811";

fn id() -> v2::Id {
    v2::Id::new(Uuid::new_v4()).unwrap()
}

fn slot(member_id: v2::Id, protected_paths: Vec<String>) -> v2::MemberSlot {
    v2::MemberSlot {
        member_id,
        owned_by: None,
        depends_on: vec![],
        protected_paths,
    }
}

fn graph(owner: &OwnerIdentity, graph_id: v2::Id, member: v2::MemberPlan) -> v2::Manifest {
    v2::Manifest {
        version: 2,
        owner_id: v2::Id::new(owner.owner_id).unwrap(),
        graph_id,
        attempt_id: None,
        members: vec![member],
    }
}

pub(in crate::resource_custody) fn read_domain(owner: &OwnerIdentity) -> v2::Manifest {
    let (graph_id, member) = (id(), id());
    graph(
        owner,
        graph_id,
        v2::MemberPlan::DirectReadDomainV1 {
            slot: slot(member, vec![]),
            domain: v2::DirectReadDomainPlanV1 {
                version: 1,
                domain_id: id(),
                owner_id: v2::Id::new(owner.owner_id).unwrap(),
                graph_id,
                maximum_parallel_reads: 1,
            },
        },
    )
}

/// Always the same file, so that tests can hold it from two instances.
pub(in crate::resource_custody) fn direct_source(
    owner: &OwnerIdentity,
    domain: Uuid,
    sharing: bool,
) -> v2::Manifest {
    let owner_id = v2::Id::new(owner.owner_id).unwrap();
    let (graph_id, member_id) = (id(), id());
    let filesystem_domain = v2::FilesystemDomain {
        platform: v2::FilesystemPlatform::Linux,
        domain_id: id(),
        daemon_owner_id: owner_id,
        os_boot: owner.os_boot.clone(),
        mount_namespace: v2::NativeValue::Unknown {
            reason: "not acquired".into(),
        },
    };
    let (provenance, expectation) = if sharing {
        (
            v2::DirectSourceProvenanceV1::Sharing {
                assignment_custody_identity: "a".repeat(64),
            },
            v2::DirectSourceExpectationV1::ScannerExact,
        )
    } else {
        (
            v2::DirectSourceProvenanceV1::Local {
                authenticated_user_id: 7,
                file_id: 42,
            },
            v2::DirectSourceExpectationV1::AuthorizedLocalPath,
        )
    };
    let path = "/fixture/input.mkv".to_owned();
    graph(
        owner,
        graph_id,
        v2::MemberPlan::DirectSourceV1 {
            slot: slot(member_id, vec![path.clone()]),
            source: v2::DirectSourcePlanV1 {
                version: 1,
                holder_id: id(),
                member_id,
                media_file_id: "42".into(),
                recipe_source_binding: provenance.binding().unwrap(),
                provenance,
                read_domain_obligation_id: v2::Id::new(domain).unwrap(),
                absolute_path: path,
                scanner_size: 0,
                scanner_mtime: 0,
                expectation,
                access: v2::SourceAccess::ReadOnlyRegular,
                filesystem_domain: filesystem_domain.clone(),
                planned_copies: vec![v2::SourceCopy {
                    copy_id: id(),
                    owner: v2::CopyOwner::DaemonSourceCell {
                        owner_id,
                        graph_id,
                        member_id,
                    },
                    acquisition_operation_id: id(),
                    parent_copy_id: None,
                }],
                recovery: v2::SourceRecovery::LocalSourceHandlesV1 {
                    owner_id,
                    graph_id,
                    filesystem_domain,
                },
            },
        },
    )
}

/// `manifest` with its original owner replaced by `owner`, everywhere.
fn owned_by(manifest: v2::Manifest, owner: &OwnerIdentity) -> v2::Manifest {
    let json = codec::encode(&manifest).unwrap().replace(
        &manifest.owner_id.uuid().to_string(),
        &owner.owner_id.to_string(),
    );
    codec::decode(&json).unwrap()
}

/// The planning constructor's P, whose roots are its own live-only ones.
fn planning_probe(owner: &OwnerIdentity) -> v2::Manifest {
    let (mut manifest, _, _) = v2::tests::planning::planning_fixture();
    for member in &mut manifest.members {
        if let v2::MemberPlan::LegacyV1 { planned } = member {
            planned.domain = "local_process_observation_v1".into();
            planned.recovery = RecoveryMethod::LiveOnly {
                reason: v2::FIXED_PLANNING_ROOT_LIVE_ONLY_REASON.into(),
            };
        }
    }
    owned_by(manifest, owner)
}

fn planning_metadata(owner: &OwnerIdentity) -> v2::Manifest {
    let member_id = id();
    graph(
        owner,
        id(),
        v2::MemberPlan::FixedProbeMetadataV1 {
            slot: slot(member_id, vec![]),
            metadata: v2::FixedProbeMetadataV1 {
                version: 1,
                member_id,
                metadata_id: id(),
                retained_memory_bytes: 10,
            },
        },
    )
}

/// A VOD writer: one root, its source, its output task and its scratch.
fn vod_writer(owner: &OwnerIdentity, native: bool) -> v2::Manifest {
    let mut manifest = v2::tests::fixture();
    if native {
        for member in &mut manifest.members {
            if let v2::MemberPlan::LegacyV1 { planned } = member {
                planned.recovery = RecoveryMethod::LiveOnly {
                    reason: v2::FINITE_NATIVE_LIVE_ONLY_REASON.into(),
                };
            }
        }
    }
    owned_by(manifest, owner)
}

struct Journal {
    snapshot: RecoverySnapshot,
    current: OwnerIdentity,
}

impl Journal {
    fn new(owners: &[&OwnerIdentity], current: &OwnerIdentity) -> Self {
        Self {
            snapshot: RecoverySnapshot {
                journal_id: Uuid::new_v4(),
                installation_id: Uuid::new_v4(),
                obligations: vec![],
                families: vec![],
                family_authority: FamilyAuthority::from_validated_rows(
                    0,
                    family_edges_digest(&[]),
                    &[],
                ),
                retained_assets: vec![],
                total: ResourceVector::default(),
                trial_groups: vec![],
                protected_paths: vec![],
                owners: owners.iter().map(|owner| (*owner).clone()).collect(),
                recovered_s_holders: vec![],
                recovered_r_holders: vec![],
            },
            current: current.clone(),
        }
    }

    fn hold(&mut self, manifest: v2::Manifest) -> Uuid {
        self.hold_as(Uuid::new_v4(), manifest)
    }

    fn hold_as(&mut self, obligation_id: Uuid, manifest: v2::Manifest) -> Uuid {
        v2::validate_manifest(&manifest).expect("a manifest that the journal accepts");
        self.snapshot.obligations.push(ObligationRecord {
            obligation_id,
            graph_id: manifest.graph_id.uuid(),
            owner_id: manifest.owner_id.uuid(),
            allocation_epoch: 1,
            resources: ResourceVector {
                cpu_ns_per_second: 1,
                peak_memory_bytes: 1,
                handles: 1,
                ..ResourceVector::default()
            },
            memory_claim: MemoryClaim::default(),
            trial_group_id: None,
            phase: Phase::AcquisitionPossible,
            sequence: 1,
            inventory: ObligationInventory::TypedV2 {
                manifest,
                members: vec![],
            },
            hold_reason: None,
            cleanup_only: true,
        });
        obligation_id
    }

    fn row(&mut self, obligation: Uuid) -> &mut ObligationRecord {
        self.snapshot
            .obligations
            .iter_mut()
            .find(|row| row.obligation_id == obligation)
            .unwrap()
    }

    /// One encode or copy that the owner of `manifest` had running.
    fn produce(&mut self, manifest: v2::Manifest) -> Uuid {
        let id = self.hold(manifest);
        let row = self.row(id);
        row.memory_claim = MemoryClaim::UnknownProducerPeak;
        row.resources.processes = 1;
        row.resources.scratch_bytes = 1;
        id
    }

    fn rebooted(&self, ended: &[&OwnerIdentity]) -> BTreeSet<Uuid> {
        rebooted_producers(
            &self.snapshot,
            &self.current,
            &ended.iter().map(|owner| owner.owner_id).collect(),
            &self.ended(ended),
        )
    }

    fn ended(&self, ended: &[&OwnerIdentity]) -> BTreeSet<Uuid> {
        select(
            &self.snapshot,
            &self.current,
            &ended.iter().map(|owner| owner.owner_id).collect(),
        )
    }
}

fn earlier_boot(mut owner: OwnerIdentity) -> OwnerIdentity {
    owner.os_boot = BootIdentity::Known {
        value: Uuid::new_v4(),
        provider: "linux_kernel_boot_id".into(),
        version: 1,
    };
    owner
}

fn old_and_current() -> (OwnerIdentity, OwnerIdentity) {
    (init_owner(OLD_NAMESPACE, 1), init_owner(NEW_NAMESPACE, 2))
}

/// One read domain with a local and a shared source in it.
fn direct_play(journal: &mut Journal, owner: &OwnerIdentity) -> [Uuid; 3] {
    let domain = journal.hold(read_domain(owner));
    [
        domain,
        journal.hold(direct_source(owner, domain, false)),
        journal.hold(direct_source(owner, domain, true)),
    ]
}

#[test]
fn direct_play_ends_with_its_container_and_with_its_boot() {
    let (container, current) = old_and_current();
    for old in [container.clone(), earlier_boot(container)] {
        let mut journal = Journal::new(&[&old, &current], &current);
        let held = direct_play(&mut journal, &old);
        assert_eq!(journal.ended(&[&old]), BTreeSet::from(held));
        assert!(
            journal.ended(&[]).is_empty(),
            "nothing proves that this instance ended"
        );
    }
}

/// A film that is open in this instance as well has its own obligations.
#[test]
fn this_instances_own_reads_of_the_same_file_stay_charged() {
    let (old, current) = old_and_current();
    let mut journal = Journal::new(&[&old, &current], &current);
    let left = direct_play(&mut journal, &old);
    direct_play(&mut journal, &current);
    assert_eq!(journal.ended(&[&old]), BTreeSet::from(left));
    assert_eq!(
        journal.ended(&[&old, &current]),
        BTreeSet::from(left),
        "not even a false proof about this instance frees its own reads"
    );
}

#[test]
fn a_read_domain_stays_charged_while_any_source_in_it_does() {
    let (old, current) = old_and_current();
    let mut journal = Journal::new(&[&old, &current], &current);
    let [_, held, freed] = direct_play(&mut journal, &old);
    journal.row(held).trial_group_id = Some(Uuid::new_v4());
    assert_eq!(journal.ended(&[&old]), BTreeSet::from([freed]));
}

/// A container's end settles planning in the journal, with its own audit. Here
/// only a reboot counts, because the manifest names no namespace for its roots.
#[test]
fn planning_ends_only_with_its_boot() {
    let (container, current) = old_and_current();
    let rebooted = earlier_boot(container.clone());
    let mut foreign = rebooted.clone();
    foreign.node_id = "another-node".into();
    for (old, ends) in [(rebooted, true), (container, false), (foreign, false)] {
        let mut journal = Journal::new(&[&old, &current], &current);
        let held = [
            journal.hold(planning_probe(&old)),
            journal.hold(planning_metadata(&old)),
        ];
        let expected = if ends {
            BTreeSet::from(held)
        } else {
            BTreeSet::new()
        };
        assert_eq!(journal.ended(&[&old]), expected);
    }
}

/// Files outlive every process, and nothing records the control group that a
/// native encoder ran in. Neither proof frees these, not even after a reboot,
/// which only ends their processes ([`rebooted_producers`]).
#[test]
fn a_writer_with_output_or_a_native_root_never_ends_here() {
    let (container, current) = old_and_current();
    for old in [container.clone(), earlier_boot(container)] {
        let mut journal = Journal::new(&[&old, &current], &current);
        journal.hold(vod_writer(&old, false));
        journal.hold(vod_writer(&old, true));
        // The same roots without their files are still not a recognised shape.
        let mut rootless = planning_probe(&old);
        for member in &mut rootless.members {
            if let v2::MemberPlan::LegacyV1 { planned } = member {
                planned.recovery = RecoveryMethod::LiveOnly {
                    reason: v2::FINITE_NATIVE_LIVE_ONLY_REASON.into(),
                };
            }
        }
        journal.hold(rootless);
        assert!(journal.ended(&[&old]).is_empty());
    }
}

#[test]
fn hardware_tuner_scratch_and_process_charges_keep_a_direct_read_held() {
    let (old, current) = old_and_current();
    let charges: [fn(&mut ResourceVector); 4] = [
        |resources| resources.hardware_slots = 1,
        |resources| resources.tuner_slots = 1,
        |resources| resources.scratch_bytes = 1,
        |resources| resources.processes = 1,
    ];
    for charge in charges {
        let mut journal = Journal::new(&[&old, &current], &current);
        let domain = journal.hold(read_domain(&old));
        charge(&mut journal.row(domain).resources);
        assert!(journal.ended(&[&old]).is_empty());
    }
}

#[test]
fn a_legacy_graph_stays_held() {
    let (old, current) = old_and_current();
    let mut journal = Journal::new(&[&old, &current], &current);
    let domain = journal.hold(read_domain(&old));
    let row = journal.row(domain);
    row.inventory = ObligationInventory::LegacyV1 {
        manifest: Manifest {
            version: 1,
            graph_id: row.graph_id,
            owner_id: row.owner_id,
            attempt_id: None,
            members: vec![],
        },
        members: vec![],
    };
    assert!(journal.ended(&[&old]).is_empty());
}

#[test]
fn a_record_that_does_not_match_its_recorded_owner_stays_held() {
    let (old, current) = old_and_current();
    let breaks: [fn(&mut Journal, Uuid, Uuid); 5] = [
        // The descriptor was opened on another boot than the owner's.
        |journal, _, _| {
            let owner = &mut journal.snapshot.owners[0];
            *owner = earlier_boot(owner.clone());
        },
        |journal, source, _| journal.row(source).graph_id = Uuid::new_v4(),
        |journal, source, other| journal.row(source).owner_id = other,
        // An owner that is not recorded cannot be proven to have ended.
        |journal, _, _| {
            journal.snapshot.owners.remove(0);
        },
        |journal, source, _| journal.row(source).trial_group_id = Some(Uuid::new_v4()),
    ];
    for (index, break_it) in breaks.into_iter().enumerate() {
        let other = init_owner(OLD_NAMESPACE, 3);
        let mut journal = Journal::new(&[&old, &other, &current], &current);
        let source = journal.hold(direct_source(&old, Uuid::new_v4(), false));
        assert_eq!(journal.ended(&[&old]), BTreeSet::from([source]));
        break_it(&mut journal, source, other.owner_id);
        assert!(
            journal.ended(&[&old, &other]).is_empty(),
            "mismatch {index} was accepted"
        );
    }
}

#[test]
fn an_obligation_that_a_later_instance_took_over_stays_held() {
    let (old, current) = old_and_current();
    let mut journal = Journal::new(&[&old, &current], &current);
    let domain = journal.hold(read_domain(&old));
    assert_eq!(journal.ended(&[&old]), BTreeSet::from([domain]));
    let head = v2::scratch::AssetEventRefV1 {
        operation_id: id(),
        revision: 1,
    };
    journal.snapshot.recovered_r_holders.push(RecoveredRHolder {
        obligation_id: domain,
        adoption_sequence: 1,
        operation_id: Uuid::new_v4(),
        previous_owner_id: old.owner_id,
        current_owner_id: current.owner_id,
        original_r_sequence: 1,
        head: head.clone(),
        root_member_id: Uuid::new_v4(),
        root_pid: 9,
        root_creation_marker: 9,
    });
    assert!(journal.ended(&[&old]).is_empty());
    journal.snapshot.recovered_r_holders.clear();
    journal.snapshot.recovered_s_holders.push(RecoveredSHolder {
        obligation_id: domain,
        adoption_sequence: 1,
        operation_id: Uuid::new_v4(),
        previous_owner_id: old.owner_id,
        current_owner_id: current.owner_id,
        original_s_sequence: 1,
        head,
        frozen_digest: "a".repeat(64),
    });
    assert!(journal.ended(&[&old]).is_empty());
}

fn holder(obligation_id: Uuid, old: &OwnerIdentity, new: &OwnerIdentity) -> RecoveredRHolder {
    RecoveredRHolder {
        obligation_id,
        adoption_sequence: 1,
        operation_id: Uuid::new_v4(),
        previous_owner_id: old.owner_id,
        current_owner_id: new.owner_id,
        original_r_sequence: 1,
        head: v2::scratch::AssetEventRefV1 {
            operation_id: id(),
            revision: 1,
        },
        root_member_id: Uuid::new_v4(),
        root_pid: 9,
        root_creation_marker: 9,
    }
}

/// The end of a daemon or of its container is no reason here: the first may
/// leave an encoder behind, and the second has its own, durable settlement.
#[test]
fn only_a_reboot_ends_the_processes_of_a_writer() {
    let (container, current) = old_and_current();
    let rebooted = earlier_boot(container.clone());
    let mut foreign = rebooted.clone();
    foreign.node_id = "another-node".into();
    for (old, ends) in [(rebooted, true), (container, false), (foreign, false)] {
        let mut journal = Journal::new(&[&old, &current], &current);
        let producers = BTreeSet::from([
            journal.produce(vod_writer(&old, false)),
            journal.produce(vod_writer(&old, true)),
        ]);
        journal.produce(vod_writer(&current, false));
        // These hold nothing at all after a reboot.
        journal.hold(planning_probe(&old));
        journal.hold(read_domain(&old));
        let expected = if ends { producers } else { BTreeSet::new() };
        assert_eq!(journal.rebooted(&[&old]), expected);
        assert!(journal.rebooted(&[]).is_empty(), "no proof of its end");
    }
}

#[test]
fn a_reboot_does_not_end_what_is_not_a_local_process() {
    let (container, current) = old_and_current();
    let old = earlier_boot(container);
    let breaks: [fn(&mut ObligationRecord); 8] = [
        |row| {
            let ObligationInventory::TypedV2 { manifest, .. } = &mut row.inventory else {
                unreachable!()
            };
            manifest.owner_id = id();
        },
        |row| {
            row.inventory = ObligationInventory::LegacyV1 {
                manifest: Manifest {
                    version: 1,
                    graph_id: row.graph_id,
                    owner_id: row.owner_id,
                    attempt_id: None,
                    members: vec![],
                },
                members: vec![],
            }
        },
        |row| row.resources.tuner_slots = 1,
        |row| row.graph_id = Uuid::new_v4(),
        // Output that is kept for reuse has no producer.
        |row| {
            row.memory_claim = MemoryClaim::KnownBounded {
                active_producer: false,
            }
        },
        |row| row.resources.processes = 0,
        |row| {
            let ObligationInventory::TypedV2 { manifest, .. } = &mut row.inventory else {
                unreachable!()
            };
            manifest.attempt_id = Some(id());
        },
        |row| {
            let ObligationInventory::TypedV2 { manifest, .. } = &mut row.inventory else {
                unreachable!()
            };
            for member in &mut manifest.members {
                if let v2::MemberPlan::LegacyV1 { planned } = member {
                    planned.adapter = Adapter::RemoteAttempt;
                }
            }
        },
    ];
    for (index, break_it) in breaks.into_iter().enumerate() {
        let mut journal = Journal::new(&[&old, &current], &current);
        let producer = journal.produce(vod_writer(&old, false));
        assert_eq!(journal.rebooted(&[&old]), BTreeSet::from([producer]));
        break_it(journal.row(producer));
        assert!(journal.rebooted(&[&old]).is_empty(), "case {index}");
    }
}

/// A trial runs an ordinary encoder, and a hardware session ends with it.
#[test]
fn a_reboot_ends_a_trial_and_a_hardware_encode() {
    let (container, current) = old_and_current();
    let old = earlier_boot(container);
    let mut journal = Journal::new(&[&old, &current], &current);
    let trial = journal.produce(vod_writer(&old, true));
    journal.row(trial).trial_group_id = Some(Uuid::new_v4());
    let hardware = journal.produce(vod_writer(&old, true));
    journal.row(hardware).resources.hardware_slots = 1;
    assert_eq!(journal.rebooted(&[&old]), BTreeSet::from([trial, hardware]));
}

/// Without a boot ID nothing says that the host has rebooted.
#[test]
fn an_unknown_boot_ends_no_producer() {
    let (container, current) = old_and_current();
    let mut old = earlier_boot(container);
    old.os_boot = BootIdentity::Unknown {
        reason: "unreadable".into(),
    };
    let mut journal = Journal::new(&[&old, &current], &current);
    journal.produce(vod_writer(&old, false));
    assert!(journal.rebooted(&[&old]).is_empty());
}

/// A daemon of the same boot had taken the encode over before the reboot.
#[test]
fn a_reboot_ends_an_adopted_producer_unless_this_boot_adopted_it() {
    let (container, current) = old_and_current();
    let old = earlier_boot(container);
    let mut heir = init_owner(NEW_NAMESPACE, 3);
    heir.os_boot = old.os_boot.clone();
    let mut journal = Journal::new(&[&old, &heir, &current], &current);
    let producer = journal.produce(vod_writer(&old, false));
    let holders = &mut journal.snapshot.recovered_r_holders;
    holders.push(holder(producer, &old, &heir));
    assert_eq!(journal.rebooted(&[&old, &heir]), BTreeSet::from([producer]));
    assert!(journal.rebooted(&[&old]).is_empty(), "the heir may live");
    let holders = &mut journal.snapshot.recovered_r_holders;
    holders.push(holder(producer, &heir, &current));
    assert!(journal.rebooted(&[&old, &heir]).is_empty());

    journal.snapshot.recovered_r_holders.clear();
    for (holds_now, ends) in [(&heir, true), (&current, false)] {
        journal.snapshot.recovered_s_holders = vec![RecoveredSHolder {
            obligation_id: producer,
            adoption_sequence: 1,
            operation_id: Uuid::new_v4(),
            previous_owner_id: old.owner_id,
            current_owner_id: holds_now.owner_id,
            original_s_sequence: 1,
            head: v2::scratch::AssetEventRefV1 {
                operation_id: id(),
                revision: 1,
            },
            frozen_digest: String::new(),
        }];
        assert_eq!(!journal.rebooted(&[&old, &heir]).is_empty(), ends);
    }
}

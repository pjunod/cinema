//! The rows that a restarted container writes about a job of the ended one, in
//! a real journal. The native facts are fixture data and prove nothing.
use super::*;
use crate::resource_custody::codec_v2::scratch::bootstrap::*;
use crate::resource_custody::codec_v2::scratch::*;
use crate::resource_custody::container_exit::{
    closure, finite_output_is_bound, restored, tests::break_commit, Closure, EndedRoot, Expected,
};
use crate::resource_custody::planning_exit::tests::init_owner;

const PID: u32 = 23;
const MARKER: u64 = 89_914_950;

fn id() -> v2::Id {
    v2::Id::new(Uuid::new_v4()).unwrap()
}

fn known(value: u64) -> v2::NativeValue<u64> {
    v2::NativeValue::Known { value }
}

/// A job of a daemon that ended, and the journal as that daemon left it.
struct Job {
    fixture: Fixture,
    handle: ObligationHandle,
    member: v2::Id,
    root: Uuid,
    plan: ScratchPlanV3,
    fold: Option<BootstrapFold>,
    inode: u64,
}

impl Job {
    /// An encode, or a rolling copy, whose process runs and whose output
    /// directory exists.
    fn started(copy: bool) -> Self {
        Self::launched(copy, "not a hostile-descendant proof", true)
    }

    /// The same, launched into a cgroup of its own.
    fn contained(copy: bool) -> Self {
        Self::launched(copy, v2::FINITE_NATIVE_LIVE_ONLY_REASON, true)
    }

    fn launched(copy: bool, reason: &str, observed: bool) -> Self {
        Self::planned(copy, reason, observed, |_| {})
    }

    /// An indexed copy, with the values that `finite_indexed` of the daemon
    /// gives it: one segment, no encoder, and a source that is bound by the
    /// digest of the command.
    fn indexed(reason: &str) -> Self {
        Self::planned(false, reason, true, |manifest| {
            let binding = hex::encode([0x7a; 32]);
            for member in &mut manifest.members {
                match member {
                    v2::MemberPlan::SourceV1 { source, .. } => {
                        source.source_association.recipe_source_binding = binding.clone();
                    }
                    v2::MemberPlan::VodOutputTaskV1 { task, .. } => {
                        task.source_association.recipe_source_binding = binding.clone();
                    }
                    v2::MemberPlan::ScratchAssetsV3 { slot, plan } => {
                        plan.outputs = OutputNamesV1 {
                            init: true,
                            first_segment: 0,
                            segment_end_exclusive: 1,
                            naming: OutputNamingV1::FiniteVodMetadataV2 {
                                encoded_process: false,
                            },
                        };
                        let DirectoryOriginV1::ConfiguredRootBootstrapV1 { bootstrap } =
                            &mut plan.directory;
                        bootstrap.child_component = format!("{}.ix1", plan.rendition_id);
                        bootstrap.protected_child_path =
                            format!("/cache/{}", bootstrap.child_component);
                        slot.protected_paths = vec![bootstrap.protected_child_path.clone()];
                    }
                    _ => {}
                }
            }
        })
    }

    fn planned(
        copy: bool,
        reason: &str,
        observed: bool,
        edit: impl FnOnce(&mut v2::Manifest),
    ) -> Self {
        let owner = init_owner("7:4026532757", 89_914_803);
        let mut fixture = fixture_for(false, owner.clone(), &[]);
        let (manifest, _, _) = v2::tests::never_acquired_v3_fixture();
        let mut manifest: v2::Manifest = codec::decode(
            &codec::encode(&manifest)
                .unwrap()
                .replace(
                    &manifest.owner_id.uuid().to_string(),
                    &fixture.owner.to_string(),
                )
                .replace(
                    &manifest.graph_id.uuid().to_string(),
                    &typed_manifest(&fixture).graph_id.uuid().to_string(),
                ),
        )
        .unwrap();
        edit(&mut manifest);
        let v2::MemberPlan::LegacyV1 { planned } = &mut manifest.members[0] else {
            unreachable!()
        };
        planned.recovery = RecoveryMethod::LiveOnly {
            reason: reason.into(),
        };
        let v2::MemberPlan::ScratchAssetsV3 { slot, plan } = &mut manifest.members[2] else {
            unreachable!()
        };
        let member = slot.member_id;
        plan.filesystem_domain.os_boot = owner.os_boot;
        plan.filesystem_domain.mount_namespace = known(4_026_532_700);
        if copy {
            plan.outputs.naming = OutputNamingV1::CopyRollingV1;
        }
        plan.limits.reader_leases = 4;
        let plan = plan.clone();
        let v2::MemberPlan::SourceV1 { source, .. } = &mut manifest.members[1] else {
            unreachable!()
        };
        source.filesystem_domain = plan.filesystem_domain.clone();
        source.recovery = v2::SourceRecovery::LocalSourceHandlesV1 {
            owner_id: manifest.owner_id,
            graph_id: manifest.graph_id,
            filesystem_domain: plan.filesystem_domain.clone(),
        };
        if copy {
            // A rolling copy also holds its executable.
            let mut executable = manifest.members[1].clone();
            let v2::MemberPlan::SourceV1 { slot, source } = &mut executable else {
                unreachable!()
            };
            slot.member_id = id();
            source.member_id = slot.member_id;
            source.holder_id = id();
            source.planned_copies[0].copy_id = id();
            source.planned_copies[0].acquisition_operation_id = id();
            source.planned_copies[0].owner = v2::CopyOwner::DaemonSourceCell {
                owner_id: manifest.owner_id,
                graph_id: manifest.graph_id,
                member_id: source.member_id,
            };
            manifest.members.push(executable);
        }
        let v2::MemberPlan::VodOutputTaskV1 { slot, task } = &mut manifest.members[3] else {
            unreachable!()
        };
        slot.depends_on.push(member);
        if copy {
            task.actor = v2::VodActor::RollingCopyV1;
        }
        let task = task.clone();
        assert_eq!(rolling_copy_scratch(&manifest).is_some(), copy);
        let v2::MemberPlan::LegacyV1 { planned: root } = &manifest.members[0] else {
            unreachable!()
        };
        let root = root.clone();
        assert_eq!(
            root.recovery,
            RecoveryMethod::LiveOnly {
                reason: reason.into()
            }
        );
        let Command::PrepareTyped { batch, .. } = &mut fixture.command.command else {
            unreachable!()
        };
        let job = &mut batch.obligations[0];
        job.resources.scratch_bytes = plan.limits.reserved_storage_bytes;
        job.resources.peak_memory_bytes = plan.limits.resident_memory_bytes;
        job.resources.handles = u64::from(plan.limits.live_handles);
        // What a software encode and a rolling copy claim: one process with an
        // unknown native peak.
        job.resources.cpu_ns_per_second = 1;
        job.resources.processes = 1;
        job.resources.hardware_slots = 0;
        job.resources.tuner_slots = 0;
        job.memory_claim = crate::adaptive_resources::MemoryClaim::UnknownProducerPeak;
        job.manifest = manifest.clone();
        let handle = prepare(&mut fixture).obligations[0].clone();
        let mut job = Self {
            fold: Some(
                BootstrapFold::empty(&plan, v2::Id::new(handle.obligation_id()).unwrap(), member)
                    .unwrap(),
            ),
            fixture,
            handle,
            member,
            root: root.member_id,
            plan,
            inode: 40,
        };
        job.change(Mutation::Arm {
            members: manifest.members.iter().map(|m| m.member_id()).collect(),
        });
        job.create_directory();
        if !observed {
            return job;
        }
        job.change(Mutation::RecordTypedAcquired {
            envelope: v2::Envelope {
                version: 2,
                planned: manifest.members[0].clone(),
                observed: Some(v2::Observed::LegacyV1 {
                    identity: ObservedIdentity {
                        version: 1,
                        member_id: root.member_id,
                        adapter: root.adapter,
                        adapter_version: root.adapter_version,
                        domain: root.domain.clone(),
                        object_identity: format!("{PID}:{MARKER}"),
                        process: Some(ProcessIdentity {
                            version: 1,
                            pid: PID,
                            creation_marker: Some(MARKER),
                            domain: root.domain,
                        }),
                    },
                }),
            },
        });
        job.change(Mutation::RecordTypedAcquired {
            envelope: v2::Envelope {
                version: 2,
                planned: manifest.members[3].clone(),
                observed: Some(v2::Observed::VodOutputTaskV1 { task }),
            },
        });
        job
    }

    fn change(&mut self, mutation: Mutation) {
        let command = change_command(&self.handle, sequence(&self.fixture), mutation);
        execute(&mut self.fixture.storage, &command, self.fixture.owner).unwrap();
    }

    fn state(&self) -> ScratchStateV3 {
        self.fold.as_ref().unwrap().state()
    }

    fn event(&mut self, operation: v2::Id, event: AssetEventV3) {
        let fold = self.fold.take().unwrap();
        let fold = super::bootstrap::apply_event(
            &mut self.fixture,
            fold,
            &self.handle,
            self.member,
            &self.plan,
            operation.uuid(),
            event,
        );
        self.fold = Some(fold);
    }

    fn arm_directory(&mut self, operation: BootstrapIoV1) -> v2::Id {
        let io_id = id();
        self.event(io_id, AssetEventV3::ArmBootstrapV1 { io_id, operation });
        io_id
    }

    fn arm(&mut self, operation: impl FnOnce(v2::Id) -> AssetIoV1) -> v2::Id {
        let io_id = id();
        let event = AssetEventV1::ArmIo {
            io_id,
            operation: operation(io_id),
        };
        self.event(io_id, AssetEventV3::OutputV2 { event });
        io_id
    }

    fn observe(&mut self, io_id: v2::Id, observation: AssetObservationV1) {
        let operation = match &observation {
            AssetObservationV1::File { observed, .. } => observed.file_id,
            _ => id(),
        };
        let event = AssetEventV1::ObserveIo {
            io_id,
            native_join_operation_id: id(),
            outcome: NativeOutcomeV1::Completed,
            observation,
        };
        self.event(operation, AssetEventV3::OutputV2 { event });
    }

    fn native(&mut self, file_type: v2::FileType) -> v2::NativeObject {
        self.inode += 1;
        v2::NativeObject {
            file_type,
            device: known(0x801),
            inode: known(self.inode),
            mount_id: known(17),
            filesystem_domain: self.plan.filesystem_domain.clone(),
        }
    }

    fn create_directory(&mut self) {
        let mut previous: Option<DirectoryObservedV1> = None;
        for step in 0..3 {
            let copy_id = id();
            let parent = previous.as_ref().map(|directory| OwnedDirectoryRefV1 {
                owning_obligation: v2::Id::new(self.handle.obligation_id()).unwrap(),
                member_id: self.member,
                directory_id: directory.directory_id,
            });
            let io_id = self.arm_directory(match (step, parent) {
                (1, Some(parent)) => BootstrapIoV1::OpenNextComponent {
                    index: 0,
                    parent,
                    copy_id,
                },
                (2, Some(parent)) => BootstrapIoV1::CreateRenditionChild { parent, copy_id },
                _ => BootstrapIoV1::OpenNamespaceRoot { copy_id },
            });
            let observed = DirectoryObservedV1 {
                directory_id: id(),
                acquisition_io_id: io_id,
                held_copy_ids: vec![copy_id],
                native_object: self.native(v2::FileType::Directory),
            };
            let closed_copy_ids = previous
                .filter(|_| step == 1)
                .map(|directory| directory.held_copy_ids)
                .unwrap_or_default();
            self.event(
                observed.directory_id,
                AssetEventV3::ObserveBootstrapV1 {
                    io_id,
                    native_join_operation_id: id(),
                    result: BootstrapResultV1 {
                        outcome: NativeOutcomeV1::Completed,
                        acquired: Some(observed.clone()),
                        closed_copy_ids,
                        child_effect: if step == 2 {
                            ChildEffect::Created
                        } else {
                            ChildEffect::None
                        },
                        inventory: InventoryCertainty::Exact,
                        parent_synced: false,
                    },
                },
            );
            previous = Some(observed);
        }
    }

    fn arm_publish(&mut self, output: OutputKey) -> v2::Id {
        let (logical_end, payload_capacity) = (900, 900);
        self.arm(|io| {
            let (slot_id, copy_id) = (FileSlotId(io), id());
            if output.is_fixed_metadata() {
                AssetIoV1::PublishMetadata {
                    slot_id,
                    output,
                    logical_end,
                    payload_capacity,
                    copy_id,
                }
            } else {
                AssetIoV1::PublishNew {
                    slot_id,
                    output,
                    logical_end,
                    payload_capacity,
                    copy_id,
                }
            }
        })
    }

    fn publish(&mut self, output: OutputKey) -> FileObservedV1 {
        let io_id = self.arm_publish(output);
        let observed = FileObservedV1 {
            file_id: id(),
            slot_id: FileSlotId(io_id),
            creation_io_id: io_id,
            native_object: self.native(v2::FileType::Regular),
            temporary: false,
            published: Some(output),
            logical_len: 900,
            reported_allocated_bytes: known(4096),
            charged_bytes: 8192,
            held_copy_ids: vec![],
        };
        self.observe(
            io_id,
            AssetObservationV1::File {
                observed: observed.clone(),
                content_binding: Some("fixture".into()),
            },
        );
        observed
    }

    fn lease(&self, io_id: v2::Id, file: &FileObservedV1) -> ReaderLeaseV1 {
        ReaderLeaseV1 {
            lease_id: io_id,
            asset_id: self.plan.asset_id,
            file_id: file.file_id,
            copy_id: id(),
            owner_id: id(),
            memory_cap: 100,
            read_range: ByteRangeV1 {
                start: 0,
                end_exclusive: 900,
            },
            cursor: 0,
            acquisition_io_id: io_id,
        }
    }

    fn open_reader(&mut self, file: &FileObservedV1) -> v2::Id {
        let mut lease = self.lease(id(), file);
        let io_id = self.arm(|io_id| {
            (lease.lease_id, lease.acquisition_io_id) = (io_id, io_id);
            AssetIoV1::OpenReader {
                lease: lease.clone(),
            }
        });
        self.observe(
            io_id,
            AssetObservationV1::ReaderOpened {
                lease,
                native_object: file.native_object.clone(),
            },
        );
        io_id
    }

    fn arm_replacement(&mut self, playlist: &FileObservedV1) -> v2::Id {
        self.arm(|io| AssetIoV1::ReplacePlaylist {
            prior_file_id: playlist.file_id,
            expected_native_object: playlist.native_object.clone(),
            slot_id: FileSlotId(io),
            logical_end: 900,
            payload_capacity: 900,
            copy_id: id(),
        })
    }

    /// What the start has to find on disk, or `None` for a job it holds.
    fn expected(&self) -> Option<Expected> {
        self.expected_after(false)
    }

    fn expected_after(&self, reboot: bool) -> Option<Expected> {
        Expected::new(&self.plan, self.fold.as_ref().unwrap(), reboot.then_some(1))
    }

    /// The daemon ends here. Its container starts again.
    fn restarted(&mut self) -> OwnerIdentity {
        let owner = init_owner("7:4026532811", 89_920_990);
        register_owner(&mut self.fixture.storage.connection, &owner).unwrap();
        owner
    }

    /// `rolling_copy_reader_exit` writes this for a rolling copy that was read
    /// at the crash, before the start looks at its output.
    fn close_extinct_readers(&mut self, current: &OwnerIdentity) {
        let fold = self.fold.take().unwrap();
        let current = v2::Id::new(current.owner_id).unwrap();
        let operation = id();
        let change = AssetChangeV3 {
            scratch_member_id: self.member,
            asset_id: self.plan.asset_id,
            generation_epoch: self.plan.generation_epoch,
            previous: fold.state().asset.head,
            event: AssetEventV3::RollingCopyReadersExtinctV1 {
                owner_id: v2::Id::new(self.fixture.owner).unwrap(),
                witness_owner_id: current,
                closing_owner_id: current,
                pending_read_id: fold.pending_read_for_extinction().unwrap(),
            },
        };
        let (obligation, graph) = (self.handle.obligation_id(), fold_graph(&self.fixture));
        super::super::scratch::bootstrap::discard_staged_fold();
        let tx = self.fixture.storage.connection.transaction().unwrap();
        let (json, phase): (String, String) = tx
            .query_row("SELECT manifest_json,phase FROM obligations", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        let manifest: v2::Manifest = codec::decode(&json).unwrap();
        let result = super::super::scratch::bootstrap::change_for_obligation(
            &tx,
            obligation,
            graph,
            operation.uuid(),
            Phase::parse(&phase).unwrap(),
            &manifest,
            &change,
        )
        .unwrap();
        let request = super::super::scratch::bootstrap::reader_extinction_fingerprint(
            obligation, graph, &change,
        );
        let digest = super::super::request_digest(&request).unwrap();
        super::super::insert_operation(&tx, operation.uuid(), &digest, &result).unwrap();
        tx.commit().unwrap();
        super::super::scratch::bootstrap::promote_staged_fold();
        self.fold = Some(fold.apply(&self.plan, operation, &change).unwrap());
    }

    fn arm_read(&mut self, lease_id: v2::Id) {
        self.arm(|_| AssetIoV1::ReadRange {
            lease_id,
            range: ByteRangeV1 {
                start: 0,
                end_exclusive: 100,
            },
        });
    }

    fn snapshot(&self) -> RecoverySnapshot {
        snapshot(
            &self.fixture.storage.connection,
            &self.fixture.storage.witness,
        )
        .unwrap()
    }

    fn closure(&self) -> Option<Closure> {
        self.closure_after(false)
    }

    fn closure_after(&self, rebooted: bool) -> Option<Closure> {
        let snapshot = self.snapshot();
        let [record] = snapshot.obligations.as_slice() else {
            panic!("one job")
        };
        let fold = restored(
            &self.fixture.storage.connection,
            record,
            self.member,
            &self.plan,
            &self.state(),
        )
        .unwrap();
        let root = EndedRoot {
            member_id: self.root,
            pid: PID,
            creation_marker: MARKER,
            rebooted,
        };
        closure(record, Some(&root), &self.plan, fold)
    }

    fn close(&mut self, owner: Uuid, closure: &Closure) -> Result<(), CustodyError> {
        let removed = super::super::container_exit::close(
            &mut self.fixture.storage,
            owner,
            closure,
            |_, _| Ok(true),
            || true,
        )?;
        assert!(removed);
        Ok(())
    }

    fn rows(&self) -> i64 {
        self.fixture
            .storage
            .connection
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row.get(0))
            .unwrap()
    }

    /// The restarted daemon removes the output, and every later start replays
    /// what it wrote.
    fn assert_settles(mut self, name: &str) {
        let owner = self.restarted();
        assert_ne!(self.snapshot().total, Default::default(), "{name}");
        let closure = self
            .closure()
            .unwrap_or_else(|| panic!("{name}: the job stays held"));
        self.close(owner.owner_id, &closure)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let settled = self.snapshot();
        assert!(settled.obligations.is_empty(), "{name}");
        assert_eq!(settled.total, Default::default(), "{name}");
        assert!(settled.recovered_r_holders.is_empty(), "{name}");
        // Once only.
        assert!(self.close(owner.owner_id, &closure).is_err(), "{name}");
    }

    fn assert_held(mut self, name: &str) {
        self.restarted();
        assert!(self.closure().is_none(), "{name}");
    }
}

fn fold_graph(fixture: &Fixture) -> Uuid {
    typed_manifest(fixture).graph_id.uuid()
}

#[test]
fn the_output_of_an_ended_container_is_retired_and_settled_in_one_transaction() {
    for copy in [false, true] {
        Job::started(copy).assert_settles("no output yet");
        let mut job = Job::started(copy);
        job.publish(OutputKey::Init);
        job.publish(OutputKey::Segment { index: 0 });
        job.assert_settles("quiet output");
    }
}

#[test]
fn the_output_of_a_contained_job_is_retired_and_settled() {
    for copy in [false, true] {
        Job::contained(copy).assert_settles("no output yet");
        let mut job = Job::contained(copy);
        job.publish(OutputKey::Init);
        job.arm_publish(OutputKey::Segment { index: 0 });
        job.assert_settles("a write in flight");
    }
}

#[test]
fn the_output_of_an_indexed_copy_is_retired_and_settled() {
    for reason in [
        "not a hostile-descendant proof",
        v2::FINITE_NATIVE_LIVE_ONLY_REASON,
    ] {
        Job::indexed(reason).assert_settles("no output yet");
        for complete in [false, true] {
            let mut job = Job::indexed(reason);
            job.publish(OutputKey::IdentityMetadata);
            job.publish(OutputKey::Init);
            let segment = OutputKey::Segment { index: 0 };
            if complete {
                job.publish(segment);
            } else {
                job.arm_publish(segment);
            }
            let snapshot = job.snapshot();
            let ObligationInventory::TypedV2 { manifest, .. } = &snapshot.obligations[0].inventory
            else {
                unreachable!()
            };
            let task = manifest.members.iter().find_map(|member| match member {
                v2::MemberPlan::VodOutputTaskV1 { task, .. } => Some(task),
                _ => None,
            });
            // The proof refuses this journal unless a whole namespace ended.
            for namespace_ended in [false, true] {
                assert_eq!(
                    finite_output_is_bound(task.unwrap(), &job.plan, namespace_ended),
                    namespace_ended
                );
            }
            job.assert_settles("init and segment");
        }
    }
}

/// The readers of a rolling copy are closed by an event of their own, before
/// the start looks at its output.
#[test]
fn a_contained_copy_whose_readers_were_ended_first_is_retired_and_settled() {
    for readers in [1, 3] {
        let mut job = Job::contained(true);
        let init = job.publish(OutputKey::Init);
        for _ in 1..readers {
            job.open_reader(&init);
        }
        let lease = job.open_reader(&init);
        job.arm_read(lease);
        assert_eq!(job.state().asset.totals.readers, readers);
        let owner = job.restarted();
        job.close_extinct_readers(&owner);
        assert_eq!(job.state().asset.totals.readers, 0);
        let closure = job.closure().unwrap();
        job.close(owner.owner_id, &closure).unwrap();
        assert!(job.snapshot().obligations.is_empty());
    }
}

/// The start goes on without this closure, unless the journal cannot say
/// whether it was committed.
#[cfg(target_os = "linux")]
#[test]
fn a_refused_reader_closure_leaves_the_job_and_the_start_goes_on() {
    use crate::resource_custody::rolling_copy_reader_exit::close_previous;
    let readers = |job: &Job| {
        let snapshot = job.snapshot();
        let [record] = snapshot.obligations.as_slice() else {
            panic!("one job")
        };
        let ObligationInventory::TypedV2 { members, .. } = &record.inventory else {
            unreachable!()
        };
        members
            .iter()
            .find_map(|member| match &member.envelope.observed {
                Some(v2::Observed::ScratchAssetsV3 { state }) => Some(state.asset.totals.readers),
                _ => None,
            })
            .expect("the output")
    };
    let mut job = Job::started(true);
    let init = job.publish(OutputKey::Init);
    let lease = job.open_reader(&init);
    job.arm_read(lease);
    // The daemon between the two is the witness, so this process need not be
    // the init of a container.
    job.restarted();
    let current = init_owner("7:4026532899", 89_930_000);
    register_owner(&mut job.fixture.storage.connection, &current).unwrap();
    let options = options(
        job.fixture._root.path(),
        current,
        InstallationContext::Existing,
    );
    let start = |job: &mut Job| {
        let snapshot = job.snapshot();
        close_previous(&mut job.fixture.storage, &options, snapshot)
    };

    let before = (job.rows(), sequence(&job.fixture));
    let journal = &job.fixture.storage.connection;
    journal
        .execute_batch(
            "CREATE TEMP TRIGGER refuse BEFORE INSERT ON main.operations
             BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
        )
        .unwrap();
    let held = start(&mut job).expect("the start goes on");
    assert_eq!(held.obligations.len(), 1);
    assert_ne!(held.total, Default::default());
    assert_eq!((job.rows(), sequence(&job.fixture)), before);
    assert_eq!(readers(&job), 1);

    let journal = &job.fixture.storage.connection;
    journal.execute_batch("DROP TRIGGER temp.refuse;").unwrap();
    job.fixture.storage.fail_after_commit_once = true;
    let Err(error) = start(&mut job) else {
        panic!("an unknown commit stops the start")
    };
    assert_eq!(error.certainty, CommitCertainty::Unknown);

    // That commit had happened. The next start finds nothing to close.
    let rows = job.rows();
    assert_eq!(readers(&job), 0);
    start(&mut job).unwrap();
    assert_eq!(job.rows(), rows);
}

/// The daemon had armed the launch when it ended. Whether a process existed is
/// not known, and the journal takes no settlement that names one.
#[test]
fn a_contained_job_without_a_recorded_process_is_not_settled() {
    for copy in [false, true] {
        let mut job = Job::launched(copy, v2::FINITE_NATIVE_LIVE_ONLY_REASON, false);
        let owner = job.restarted();
        let closure = job.closure().unwrap();
        assert!(job.close(owner.owner_id, &closure).is_err());
        assert_eq!(job.snapshot().obligations.len(), 1);
    }
}

#[test]
fn a_failed_commit_leaves_the_rows_of_the_ended_daemon() {
    let mut job = Job::started(false);
    job.publish(OutputKey::Init);
    let owner = job.restarted();
    let (rows, sequence_before) = (job.rows(), sequence(&job.fixture));
    let mut refused = job.closure().unwrap();
    let mut foreign = refused.settlement.clone();
    foreign.graph_id = id();
    let settlement = std::mem::replace(&mut refused.settlement, foreign);
    // Refused at its last row, after every event of the retirement. The files
    // are not touched before the journal has accepted all rows.
    let close = |job: &mut Job, closure: &Closure, remove: fn() -> bool| {
        super::super::container_exit::close(
            &mut job.fixture.storage,
            owner.owner_id,
            closure,
            |_, _| Ok(true),
            remove,
        )
    };
    assert!(close(&mut job, &refused, || panic!("a file was removed")).is_err());
    assert_eq!(
        (job.rows(), sequence(&job.fixture)),
        (rows, sequence_before)
    );
    assert_eq!(job.snapshot().obligations.len(), 1);
    refused.settlement = settlement;
    // Output that is not the recorded one stays, and so do the rows.
    assert!(!close(&mut job, &refused, || false).unwrap());
    assert_eq!(
        (job.rows(), sequence(&job.fixture)),
        (rows, sequence_before)
    );
    // The next start does all of it.
    job.close(owner.owner_id, &refused).unwrap();
    assert!(job.snapshot().obligations.is_empty());
}

#[test]
fn only_the_current_daemon_with_a_proof_writes_the_rows() {
    let mut job = Job::started(false);
    let ended = job.fixture.owner;
    let owner = job.restarted();
    let closure = job.closure().unwrap();
    assert!(job.close(ended, &closure).is_err());
    assert!(job.close(Uuid::new_v4(), &closure).is_err());
    let unproven = super::super::container_exit::close(
        &mut job.fixture.storage,
        owner.owner_id,
        &closure,
        |_, _| Ok(false),
        || panic!("a file was removed"),
    );
    assert!(unproven.is_err());
    assert_eq!(job.snapshot().obligations.len(), 1);
}

#[test]
fn an_output_that_was_being_handed_over_stays_held() {
    for freeze in [false, true] {
        let mut job = Job::started(false);
        job.publish(OutputKey::Init);
        let terminal_epoch = job.plan.generation_epoch;
        job.event(
            id(),
            AssetEventV3::OutputV2 {
                event: AssetEventV1::Fence { terminal_epoch },
            },
        );
        if freeze {
            let exact_head_before_freeze = job.state().asset.head.unwrap();
            job.event(
                id(),
                AssetEventV3::OutputV2 {
                    event: AssetEventV1::Freeze {
                        exact_head_before_freeze,
                    },
                },
            );
        }
        job.assert_held("handed over");
    }
}

/// Every operation that a daemon can have in flight while a job runs.
#[test]
fn a_job_with_an_operation_in_flight_is_retired_and_settled() {
    type InFlight = fn(&mut Job, &FileObservedV1);
    let cases: [(&str, InFlight); 9] = [
        ("write", |job, _| {
            job.arm_publish(OutputKey::Segment { index: 0 });
        }),
        ("sync", |job, init| {
            let file_ids = vec![init.file_id];
            job.arm(|_| AssetIoV1::SyncFiles { file_ids });
        }),
        ("removal", |job, init| {
            let (file_id, object) = (init.file_id, init.native_object.clone());
            job.arm(|_| AssetIoV1::RemoveOwned {
                file_id,
                expected_native_object: Some(object),
            });
        }),
        ("open", |job, init| {
            let mut lease = job.lease(id(), init);
            job.arm(|io_id| {
                (lease.lease_id, lease.acquisition_io_id) = (io_id, io_id);
                AssetIoV1::OpenReader { lease }
            });
        }),
        ("readers", |job, init| {
            job.open_reader(init);
            job.open_reader(init);
        }),
        ("read", |job, init| {
            job.open_reader(init);
            let lease_id = job.open_reader(init);
            job.arm(|_| AssetIoV1::ReadRange {
                lease_id,
                range: ByteRangeV1 {
                    start: 0,
                    end_exclusive: 100,
                },
            });
        }),
        ("close", |job, init| {
            let lease_id = job.open_reader(init);
            job.arm(|_| AssetIoV1::CloseReader { lease_id });
        }),
        ("reader and write", |job, init| {
            job.open_reader(init);
            job.arm_publish(OutputKey::Segment { index: 0 });
        }),
        ("reader and sync", |job, init| {
            job.open_reader(init);
            let file_ids = vec![init.file_id];
            job.arm(|_| AssetIoV1::SyncFiles { file_ids });
        }),
    ];
    for copy in [false, true] {
        for (name, in_flight) in cases {
            let mut job = Job::started(copy);
            let init = job.publish(OutputKey::Init);
            in_flight(&mut job, &init);
            assert!(job.expected().is_some(), "{name}");
            job.assert_settles(name);
        }
    }
}

#[test]
fn a_playlist_replacement_in_flight_is_retired_and_settled() {
    let mut job = Job::started(true);
    let playlist = job.publish(OutputKey::Playlist);
    let io_id = job.arm_replacement(&playlist);
    // The file at the playlist's name is the old one or the new one.
    assert_eq!(
        job.expected().unwrap().parts().0.cloned(),
        Some([
            "index.m3u8".to_owned(),
            format!(".index.m3u8.{}.tmp", io_id.uuid())
        ])
    );
    job.assert_settles("replacement");
}

#[test]
fn a_write_in_flight_is_expected_under_its_two_names() {
    let names = |job: &Job| job.expected().unwrap().parts().0.cloned();
    let mut job = Job::started(false);
    job.publish(OutputKey::Init);
    assert_eq!(names(&job), None);
    let io_id = job.arm_publish(OutputKey::Segment { index: 0 });
    assert_eq!(
        names(&job),
        Some([
            "seg00000.m4s".to_owned(),
            format!(".seg00000.m4s.{}.tmp", io_id.uuid())
        ])
    );
}

/// A reboot writes the rows that the end of a container does, and says so in
/// the evidence for the process.
#[test]
fn a_job_of_an_earlier_boot_is_retired_and_settled() {
    for copy in [false, true] {
        let mut job = Job::contained(copy);
        job.publish(OutputKey::Init);
        job.arm_publish(OutputKey::Segment { index: 0 });
        let mut owner = init_owner("7:4026531836", 900);
        owner.os_boot = BootIdentity::Known {
            value: Uuid::new_v4(),
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        };
        register_owner(&mut job.fixture.storage.connection, &owner).unwrap();
        let closure = job.closure_after(true).unwrap();
        let settlement = codec::encode(&closure.settlement).unwrap();
        assert!(settlement.contains("kernel boot of the software root"));
        assert!(!settlement.contains("PID namespace"));
        job.close(owner.owner_id, &closure).unwrap();
        let settled = job.snapshot();
        assert!(settled.obligations.is_empty());
        assert_eq!(settled.total, Default::default());
    }
}

/// The rename to a file's name may be lost with the power.
#[test]
fn a_published_file_has_its_first_name_too_after_a_reboot() {
    let mut job = Job::started(false);
    let init = job.publish(OutputKey::Init);
    let first = format!(".init.mp4.{}.tmp", init.creation_io_id.uuid());
    assert_eq!(job.expected().unwrap().names(), ["init.mp4"]);
    assert_eq!(
        job.expected_after(true).unwrap().names(),
        [first.as_str(), "init.mp4"]
    );
}

/// The events of a retirement are the ones that a live daemon writes. It can
/// end after any of them, and then so can the next daemon's work begin.
#[test]
fn a_retirement_that_was_interrupted_anywhere_is_finished() {
    for copy in [false, true] {
        for files in [false, true] {
            let start = || {
                let mut job = Job::started(copy);
                if files {
                    job.publish(OutputKey::Init);
                    job.publish(OutputKey::Segment { index: 0 });
                }
                job
            };
            let steps = start().closure().unwrap().changes.len();
            assert_eq!(steps, 7);
            for done in 1..=steps {
                let mut job = start();
                for (operation, change) in job.closure().unwrap().changes.drain(..done) {
                    job.event(operation, change.event);
                }
                let name = format!("{done} of {steps} events, files: {files}");
                // The directory's removal is recorded by the fifth event.
                assert_eq!(
                    job.expected().map(|expected| expected.parts().1),
                    (done < steps).then_some(done < 5),
                    "{name}"
                );
                job.assert_settles(&name);
            }
        }
    }
}

#[test]
fn a_write_that_had_already_failed_stays_held() {
    let mut job = Job::started(false);
    let io_id = job.arm_publish(OutputKey::Init);
    let observed = FileObservedV1 {
        file_id: id(),
        slot_id: FileSlotId(io_id),
        creation_io_id: io_id,
        native_object: job.native(v2::FileType::Regular),
        temporary: true,
        published: None,
        logical_len: 10,
        reported_allocated_bytes: known(4096),
        charged_bytes: 8192,
        held_copy_ids: vec![],
    };
    job.event(
        observed.file_id,
        AssetEventV3::OutputV2 {
            event: AssetEventV1::ObserveIo {
                io_id,
                native_join_operation_id: id(),
                outcome: NativeOutcomeV1::Failed {
                    error_class: "io".into(),
                },
                observation: AssetObservationV1::File {
                    observed,
                    content_binding: None,
                },
            },
        },
    );
    // Its file has the temporary name, which the record does not keep.
    assert!(job.expected().is_none());
}

/// The ordinary crash of a watched remux: the start first ends its readers and
/// then retires the output.
#[test]
fn a_remux_whose_readers_were_ended_first_is_retired_and_settled() {
    for readers in [1, 2, 3] {
        let mut job = Job::started(true);
        let init = job.publish(OutputKey::Init);
        let segment = job.publish(OutputKey::Segment { index: 0 });
        let leases: Vec<_> = [&init, &segment, &segment][..readers]
            .iter()
            .map(|file| job.open_reader(file))
            .collect();
        job.arm_read(leases[0]);
        let owner = job.restarted();
        job.close_extinct_readers(&owner);
        assert_eq!(job.snapshot().obligations.len(), 1);
        assert_eq!(job.state().asset.totals.readers, 0);
        let closure = job.closure().unwrap();
        job.close(owner.owner_id, &closure).unwrap();
        assert!(job.snapshot().obligations.is_empty(), "{readers} readers");
        assert_eq!(job.snapshot().total, Default::default());
    }
}

/// So a start never finds a retirement that still has a reader.
#[test]
fn a_retirement_begins_only_without_readers() {
    let mut job = Job::started(false);
    let init = job.publish(OutputKey::Init);
    job.open_reader(&init);
    let fold = job.fold.take().unwrap();
    let previous = fold.state().asset.head;
    let change = AssetChangeV3 {
        scratch_member_id: job.member,
        asset_id: job.plan.asset_id,
        generation_epoch: job.plan.generation_epoch,
        previous: previous.clone(),
        event: AssetEventV3::OutputV2 {
            event: AssetEventV1::BeginProducerCancellation {
                exact_head_before_cancellation: previous.unwrap(),
            },
        },
    };
    assert!(fold.apply(&job.plan, id(), &change).is_err());
}

#[test]
fn a_job_with_an_unreadable_history_is_held() {
    let mut job = Job::started(false);
    let earlier = job.state();
    job.publish(OutputKey::Init);
    let current = job.state();
    job.restarted();
    let snapshot = job.snapshot();
    let restored = |state| {
        restored(
            &job.fixture.storage.connection,
            &snapshot.obligations[0],
            job.member,
            &job.plan,
            state,
        )
    };
    assert!(restored(&current).is_some());
    assert!(restored(&earlier).is_none());
}

#[test]
fn a_commit_that_fails_after_the_removal_is_repeated_by_the_next_start() {
    let mut job = Job::started(false);
    job.publish(OutputKey::Init);
    let owner = job.restarted();
    let (rows, sequence_before) = (job.rows(), sequence(&job.fixture));
    let closure = job.closure().unwrap();
    let mut removed = false;
    let failed = super::super::container_exit::close(
        &mut job.fixture.storage,
        owner.owner_id,
        &closure,
        |tx, _| {
            break_commit(tx);
            Ok(true)
        },
        || {
            removed = true;
            true
        },
    );
    assert!(failed.is_err() && removed);
    // The journal is readable, writable and as the ended daemon left it.
    assert_eq!(
        (job.rows(), sequence(&job.fixture)),
        (rows, sequence_before)
    );
    assert_eq!(job.snapshot().obligations.len(), 1);
    job.close(owner.owner_id, &closure).unwrap();
    assert!(job.snapshot().obligations.is_empty());
}

#[cfg(target_os = "linux")]
const PRODUCER_CONFLICT: &str = "unknown producer peak conflicts with an active producer";

/// The host rebooted while an encode or a rolling copy ran. No process of it is
/// left, so it holds no producer slot, on this start or on any later one. Its
/// output is still on disk, so the job stays recorded as it was.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_encode_left_by_an_earlier_boot_does_not_refuse_a_new_producer() {
    left_by_an_earlier_boot_does_not_refuse_a_new_producer(false, false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_trial_encode_left_by_an_earlier_boot_does_not_refuse_a_new_producer() {
    left_by_an_earlier_boot_does_not_refuse_a_new_producer(false, true).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_rolling_copy_left_by_an_earlier_boot_does_not_refuse_a_new_producer() {
    left_by_an_earlier_boot_does_not_refuse_a_new_producer(true, false).await;
}

#[cfg(target_os = "linux")]
async fn left_by_an_earlier_boot_does_not_refuse_a_new_producer(copy: bool, trial: bool) {
    use super::planning::namespace_extinction::{
        on_another_boot, prepare_unknown_producer, reopen,
    };
    for contained in [false, true] {
        let mut job = if contained {
            Job::contained(copy)
        } else {
            Job::started(copy)
        };
        job.publish(OutputKey::Init);
        let left = job.handle.obligation_id();
        let row = |connection: &Connection| -> (String, String, Vec<u8>, i64, Option<String>) {
            connection
                .query_row(
                    "SELECT phase,memory_claim,resources,sequence,settlement_json
                     FROM obligations WHERE obligation_id=?1",
                    [left.as_bytes()],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .unwrap()
        };
        let Fixture {
            _root: root,
            storage,
            ..
        } = job.fixture;
        if trial {
            let group = Uuid::new_v4();
            let changed = storage
                .connection
                .execute(
                    "UPDATE obligations SET trial_group_id=?1",
                    [group.as_bytes()],
                )
                .unwrap();
            assert_eq!(changed, 1);
            let changed = storage
                .connection
                .execute(
                    r#"UPDATE operations SET result_json=replace(result_json,'"trial":null',?1)
                       WHERE instr(result_json,'"trial":null')"#,
                    [format!(r#""trial":"{group}""#)],
                )
                .unwrap();
            assert_eq!(changed, 1);
        }
        let before = row(&storage.connection);
        assert_eq!(before.1, "unknown_producer");
        drop(storage);
        for marker in [2, 3] {
            let owner = on_another_boot(marker);
            let journal = reopen(root.path(), &owner);
            prepare_unknown_producer(&journal, &owner)
                .await
                .unwrap_or_else(|error| panic!("contained {contained}, start {marker}: {error:?}"));
            // The producer of this instance still holds the only slot.
            assert_eq!(
                prepare_unknown_producer(&journal, &owner)
                    .await
                    .unwrap_err()
                    .message,
                PRODUCER_CONFLICT
            );
            journal.drain().expect("journal closed");
        }
        // Nothing was written about it: an older release can still open this.
        let journal = root.path().join("resource-custody/obligations.sqlite3");
        assert_eq!(row(&Connection::open(journal).unwrap()), before);
    }
}

/// The daemon was not the init of a PID namespace and ended on this boot. Its
/// encode or copy may still run.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_job_left_on_the_same_boot_still_refuses_a_new_producer() {
    use super::planning::namespace_extinction::{prepare_unknown_producer, reopen};
    for copy in [false, true] {
        let job = Job::started(copy);
        let Fixture {
            _root: root,
            storage,
            ..
        } = job.fixture;
        // Nothing but the owner row says how that daemon ran.
        storage
            .connection
            .execute(
                "UPDATE owners SET daemon_process_json=json_set(daemon_process_json,'$.pid',7)",
                [],
            )
            .unwrap();
        drop(storage);
        let owner = init_owner("7:4026532811", 89_920_990);
        let journal = reopen(root.path(), &owner);
        assert_eq!(
            prepare_unknown_producer(&journal, &owner)
                .await
                .unwrap_err()
                .message,
            PRODUCER_CONFLICT
        );
        journal.drain().expect("journal closed");
    }
}

/// The live extinction fact frees the producer slot only for this owner's own
/// armed rolling copy outside a trial. The first case shows that the fact works
/// on this row; every other case changes one thing and must stay refused.
#[test]
fn a_live_extinction_fact_exempts_only_this_owners_untrialed_rolling_copy() {
    use crate::adaptive_resources::MemoryClaim;

    let admits_another_producer = |copy, recorded, own, trial: bool, phase: &str| {
        let mut job = Job::started(copy);
        let row = job.handle.obligation_id();
        let owner = job.fixture.owner;
        let resources = ResourceVector {
            cpu_ns_per_second: 1,
            processes: 1,
            hardware_slots: 0,
            tuner_slots: 0,
            ..vector(10)
        };
        let group = trial.then(|| Uuid::new_v4().as_bytes().to_vec());
        let storage = &mut job.fixture.storage;
        let changed = storage
            .connection
            .execute(
                "UPDATE obligations
                 SET memory_claim='unknown_producer',resources=?2,trial_group_id=?3,phase=?4
                 WHERE obligation_id=?1 AND phase='acquisition_possible'",
                params![row.as_bytes(), codec::vector_bytes(resources), group, phase],
            )
            .unwrap();
        assert_eq!(changed, 1, "the job is armed and unsettled");
        if recorded {
            assert!(storage.live_extinct_copies.record(row));
        }
        let extinct_copies = storage.live_extinct_copies.clone();
        let live = LiveOwner {
            id: if own { owner } else { Uuid::new_v4() },
            extinct_copies: &extinct_copies,
            ended: &storage.ended_obligations,
        };
        let tx = storage.connection.transaction().unwrap();
        let incoming = [(MemoryClaim::UnknownProducerPeak, resources)];
        match check_memory_claim_combination(&tx, live, incoming) {
            Ok(()) => true,
            Err(error) => {
                assert_eq!(error.kind, ErrorKind::ProducerBusy);
                false
            }
        }
    };

    let armed = "acquisition_possible";
    assert!(admits_another_producer(true, true, true, false, armed));
    for (copy, recorded, own, trial, phase, name) in [
        (false, true, true, false, armed, "an encode"),
        (true, false, true, false, armed, "a copy not proven extinct"),
        (true, true, false, false, armed, "a copy of another owner"),
        (true, true, true, true, armed, "a copy in a trial"),
        (true, true, true, false, "prepared", "a copy never armed"),
    ] {
        let admitted = admits_another_producer(copy, recorded, own, trial, phase);
        assert!(!admitted, "{name}");
    }
}

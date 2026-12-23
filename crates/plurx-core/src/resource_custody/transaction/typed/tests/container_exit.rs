//! The rows that a restarted container writes about a job of the ended one, in
//! a real journal. The native facts are fixture data and prove nothing.
use super::*;
use crate::resource_custody::codec_v2::scratch::bootstrap::*;
use crate::resource_custody::codec_v2::scratch::*;
use crate::resource_custody::container_exit::{closure, Closure, EndedRoot, Expected};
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
        let v2::MemberPlan::ScratchAssetsV3 { slot, plan } = &mut manifest.members[2] else {
            unreachable!()
        };
        let member = slot.member_id;
        plan.filesystem_domain.os_boot = owner.os_boot;
        plan.filesystem_domain.mount_namespace = known(4_026_532_700);
        if copy {
            plan.outputs.naming = OutputNamingV1::CopyRollingV1;
        }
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
        let v2::MemberPlan::VodOutputTaskV1 { slot, task } = &mut manifest.members[3] else {
            unreachable!()
        };
        slot.depends_on.push(member);
        if copy {
            task.actor = v2::VodActor::RollingCopyV1;
        }
        let task = task.clone();
        let v2::MemberPlan::LegacyV1 { planned: root } = &manifest.members[0] else {
            unreachable!()
        };
        let root = root.clone();
        let Command::PrepareTyped { batch, .. } = &mut fixture.command.command else {
            unreachable!()
        };
        let job = &mut batch.obligations[0];
        job.resources.scratch_bytes = plan.limits.reserved_storage_bytes;
        job.resources.peak_memory_bytes = plan.limits.resident_memory_bytes;
        job.resources.handles = u64::from(plan.limits.live_handles);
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
        self.arm(|io| AssetIoV1::PublishNew {
            slot_id: FileSlotId(io),
            output,
            logical_end: 900,
            payload_capacity: 900,
            copy_id: id(),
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
        Expected::new(&self.plan, self.fold.as_ref().unwrap())
    }

    /// The daemon ends here. Its container starts again.
    fn restarted(&mut self) -> OwnerIdentity {
        let owner = init_owner("7:4026532811", 89_920_990);
        register_owner(&mut self.fixture.storage.connection, &owner).unwrap();
        owner
    }

    fn snapshot(&self) -> RecoverySnapshot {
        snapshot(
            &self.fixture.storage.connection,
            &self.fixture.storage.witness,
        )
        .unwrap()
    }

    fn closure(&self) -> Option<Closure> {
        let snapshot = self.snapshot();
        let [record] = snapshot.obligations.as_slice() else {
            panic!("one job")
        };
        let fold = super::super::scratch::bootstrap::restore(
            &self.fixture.storage.connection,
            record.obligation_id,
            record.graph_id,
            self.member,
            &self.plan,
            Some(&self.state()),
        )
        .unwrap();
        let root = EndedRoot {
            member_id: self.root,
            pid: PID,
            creation_marker: MARKER,
        };
        closure(record, &root, &self.plan, fold)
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

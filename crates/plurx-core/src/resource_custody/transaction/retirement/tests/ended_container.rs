//! Finished output whose container ended, in a real journal. The producer
//! settled long ago, so only the daemon's own charge and rows are left. The
//! native facts are fixture data and prove nothing.
use super::*;
use crate::resource_custody::container_exit::{
    closure, restored, tests::break_commit, Closure, Expected,
};
use crate::resource_custody::planning_exit::tests::init_owner;
use v2::scratch::bootstrap::{AssetChangeV3, AssetEventV3, BootstrapFold, BootstrapPhase};
use v2::scratch::*;

fn id() -> v2::Id {
    v2::Id::new(Uuid::new_v4()).unwrap()
}

/// Output that its daemon kept, and the journal as that daemon left it.
struct Kept {
    f: RetirementFixture,
    handle: ObligationHandle,
}

impl Kept {
    /// It is charged for exactly what it holds.
    fn new() -> Self {
        Self::with_spare(ResourceVector::default())
    }

    /// It can also have readers.
    fn playable() -> Self {
        Self::with_spare(ResourceVector {
            handles: 4,
            peak_memory_bytes: 4096,
            ..ResourceVector::default()
        })
    }

    fn with_spare(spare: ResourceVector) -> Self {
        let mut f = make_fixture_with_source(false, frozen_output_fixture());
        let Command::Change {
            mutation: Mutation::RetireWithAssets(proof),
            ..
        } = &mut f.command.command
        else {
            unreachable!()
        };
        f.target_resources = f.target_resources.checked_add(spare).unwrap();
        proof.target_resources = f.target_resources;
        let OperationResult::RetiredWithAssets { target, .. } =
            execute(&mut f.source.storage, &f.command, f.source.owner).unwrap()
        else {
            panic!("finished output")
        };
        Self { f, handle: target }
    }

    fn snapshot(&self) -> RecoverySnapshot {
        snapshot(
            &self.f.source.storage.connection,
            &self.f.source.storage.witness,
        )
        .unwrap()
    }

    fn fold(&self) -> BootstrapFold {
        let snapshot = self.snapshot();
        let [record] = snapshot.obligations.as_slice() else {
            panic!("one output")
        };
        let ObligationInventory::TypedV2 { members, .. } = &record.inventory else {
            unreachable!()
        };
        let Some(v2::Observed::ScratchAssetsV3 { state }) = &members[0].envelope.observed else {
            unreachable!()
        };
        let member = self.f.retained.transfer.target_member_id;
        let journal = &self.f.source.storage.connection;
        restored(journal, record, member, &self.f.source.plan, state).unwrap()
    }

    fn event(&mut self, operation: v2::Id, event: AssetEventV3) {
        let fold = self.fold();
        let snapshot = self.snapshot();
        let command = QueuedOperation {
            id: operation.uuid(),
            deadline: deadline(),
            command: Command::Change {
                key: TransitionKey {
                    handle: self.handle.clone(),
                    operation_id: operation.uuid(),
                    expected_sequence: snapshot.obligations[0].sequence,
                },
                mutation: Mutation::AssetChangeV3 {
                    change: AssetChangeV3 {
                        scratch_member_id: fold.member_id(),
                        asset_id: self.f.source.plan.asset_id,
                        generation_epoch: self.f.source.plan.generation_epoch,
                        previous: fold.state().asset.head,
                        event,
                    },
                },
            },
        };
        execute(&mut self.f.source.storage, &command, self.f.source.owner).unwrap();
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

    /// A player reads the file.
    fn open_reader(&mut self) -> v2::Id {
        let file = self.fold().files()[0].clone();
        let mut lease = ReaderLeaseV1 {
            lease_id: id(),
            asset_id: self.f.source.plan.asset_id,
            file_id: file.file_id,
            copy_id: id(),
            owner_id: id(),
            memory_cap: 100,
            read_range: ByteRangeV1 {
                start: 0,
                end_exclusive: 900,
            },
            cursor: 0,
            acquisition_io_id: id(),
        };
        let io_id = self.arm(|io_id| {
            (lease.lease_id, lease.acquisition_io_id) = (io_id, io_id);
            AssetIoV1::OpenReader {
                lease: lease.clone(),
            }
        });
        let event = AssetEventV1::ObserveIo {
            io_id,
            native_join_operation_id: id(),
            outcome: NativeOutcomeV1::Completed,
            observation: AssetObservationV1::ReaderOpened {
                lease,
                native_object: file.native_object,
            },
        };
        self.event(id(), AssetEventV3::OutputV2 { event });
        io_id
    }

    fn restarted(&mut self) -> Uuid {
        let owner = init_owner("7:4026532811", 89_920_990);
        register_owner(&mut self.f.source.storage.connection, &owner).unwrap();
        owner.owner_id
    }

    fn closure(&self) -> Option<Closure> {
        let snapshot = self.snapshot();
        closure(
            &snapshot.obligations[0],
            None,
            &self.f.source.plan,
            self.fold(),
        )
    }

    fn close(&mut self, owner: Uuid, closure: &Closure, proven: bool) -> Result<(), CustodyError> {
        let storage = &mut self.f.source.storage;
        super::super::super::container_exit::close(
            storage,
            owner,
            closure,
            |_, _| Ok(proven),
            || true,
        )
        .map(|removed| assert!(removed))
    }

    fn assert_settles(mut self, name: &str) {
        let fold = self.fold();
        assert_eq!(fold.state().bootstrap.phase, BootstrapPhase::SinkReady);
        assert!(Expected::new(&self.f.source.plan, &fold, None).is_some());
        let owner = self.restarted();
        // The restart alone changes nothing: the output is still charged.
        let held = self.snapshot();
        assert_eq!(held.total, self.f.target_resources, "{name}");
        assert!(!held.protected_paths.is_empty(), "{name}");
        let closure = self
            .closure()
            .unwrap_or_else(|| panic!("{name}: the output stays held"));
        assert!(self.close(owner, &closure, false).is_err(), "{name}");
        self.close(owner, &closure, true)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let settled = self.snapshot();
        assert!(settled.obligations.is_empty(), "{name}");
        assert!(settled.retained_assets.is_empty(), "{name}");
        assert!(settled.protected_paths.is_empty(), "{name}");
        assert_eq!(settled.total, Default::default(), "{name}");
        assert!(self.close(owner, &closure, true).is_err(), "{name}: once");
    }
}

#[test]
fn finished_output_of_an_ended_container_is_retired_and_settled() {
    Kept::new().assert_settles("nobody plays it");
}

#[test]
fn finished_output_that_was_in_use_at_the_end_is_retired_and_settled() {
    let mut open = Kept::playable();
    open.open_reader();
    open.open_reader();
    open.assert_settles("two readers");

    let mut read = Kept::playable();
    let lease_id = read.open_reader();
    read.arm(|_| AssetIoV1::ReadRange {
        lease_id,
        range: ByteRangeV1 {
            start: 0,
            end_exclusive: 100,
        },
    });
    read.assert_settles("a read");

    let mut close = Kept::playable();
    let lease_id = close.open_reader();
    close.arm(|_| AssetIoV1::CloseReader { lease_id });
    close.assert_settles("a close");
}

/// The events are the ones that a live daemon writes when it evicts output. It
/// can end after any of them.
#[test]
fn an_eviction_of_finished_output_that_was_interrupted_anywhere_is_finished() {
    let steps = Kept::new().closure().unwrap().changes.len();
    assert_eq!(steps, 7);
    for done in 1..=steps {
        let mut kept = Kept::new();
        for (operation, change) in kept.closure().unwrap().changes.drain(..done) {
            kept.event(operation, change.event);
        }
        let owner = kept.restarted();
        let closure = kept
            .closure()
            .unwrap_or_else(|| panic!("{done} of {steps} events"));
        assert_eq!(closure.changes.is_empty(), done == steps);
        kept.close(owner, &closure, true)
            .unwrap_or_else(|error| panic!("{done} of {steps} events: {error}"));
        assert!(kept.snapshot().obligations.is_empty());
    }
}

/// The record of the transfer has to name this very output.
#[test]
fn finished_output_without_its_own_transfer_record_is_not_settled() {
    let mut kept = Kept::new();
    let owner = kept.restarted();
    let closure = kept.closure().unwrap();
    let journal = &kept.f.source.storage.connection;
    journal
        .execute("DELETE FROM retained_asset_owners", [])
        .unwrap();
    assert!(kept.close(owner, &closure, true).is_err());
    let phase: String = kept
        .f
        .source
        .storage
        .connection
        .query_row(
            "SELECT phase FROM obligations WHERE obligation_id=?1",
            [kept.handle.obligation_id().as_bytes()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(phase, "sealed");
}

/// Another daemon adopted the output and may still serve it. The end of the one
/// that wrote it says nothing about that.
#[test]
fn finished_output_that_another_daemon_holds_is_not_settled() {
    let mut kept = Kept::new();
    let writer = kept.f.source.owner;
    let owner = kept.restarted();
    let closure = kept.closure().unwrap();
    let head = kept.fold().state().asset.head.unwrap();
    let journal = &kept.f.source.storage.connection;
    journal
        .execute(
            "INSERT INTO recovered_s_holders VALUES(?1,1,?2,?3,?4,1,?5,?6,?7)",
            params![
                kept.handle.obligation_id().as_bytes(),
                Uuid::new_v4().as_bytes(),
                writer.as_bytes(),
                owner.as_bytes(),
                head.operation_id.uuid().as_bytes(),
                i64::try_from(head.revision).unwrap(),
                "0".repeat(64),
            ],
        )
        .unwrap();
    assert!(kept.close(owner, &closure, true).is_err());
    let journal = &kept.f.source.storage.connection;
    journal
        .execute("DELETE FROM recovered_s_holders", [])
        .unwrap();
    kept.close(owner, &closure, true)
        .expect("nothing else kept it");
}

/// The proof itself says the same, before anything is planned from it.
#[cfg(target_os = "linux")]
#[test]
fn the_end_of_a_daemon_is_not_that_of_another_one_that_holds_its_output() {
    use crate::resource_custody::recovery::{self, PreviousInstanceEnd};
    let kept = Kept::new();
    let writer = kept.f.source.owner;
    let mut image = kept.snapshot();
    let old = image
        .owners
        .iter_mut()
        .find(|owner| owner.owner_id == writer)
        .unwrap();
    // It ran on an earlier boot than the current daemon.
    let mut earlier = init_owner("7:4026532757", 89_914_803);
    earlier.owner_id = writer;
    (earlier.node_id, earlier.cluster_id) = (old.node_id.clone(), old.cluster_id.clone());
    let mut current = init_owner("7:4026532811", 89_920_990);
    (current.node_id, current.cluster_id) = (old.node_id.clone(), old.cluster_id.clone());
    let BootIdentity::Known { value, .. } = &mut current.os_boot else {
        unreachable!()
    };
    *value = Uuid::new_v4();
    *old = earlier;
    let options = recovery::namespace_tests::options(current.clone());
    let end = recovery::prove_previous_boot_ended(&options, &image, writer).unwrap();
    let end = PreviousInstanceEnd::BootEnded(Box::new(end));
    let (obligation, graph) = (kept.handle.obligation_id(), image.obligations[0].graph_id);
    assert!(end.ended_retained_output(&image, &current, obligation, graph));
    let head = kept.fold().state().asset.head.unwrap();
    image.recovered_s_holders.push(RecoveredSHolder {
        obligation_id: obligation,
        adoption_sequence: 1,
        operation_id: Uuid::new_v4(),
        previous_owner_id: writer,
        current_owner_id: Uuid::new_v4(),
        original_s_sequence: 1,
        head,
        frozen_digest: "0".repeat(64),
    });
    assert!(!end.ended_retained_output(&image, &current, obligation, graph));
}

/// The rows of every table, with their columns.
type Rows = Vec<(String, Vec<String>, Vec<Vec<rusqlite::types::Value>>)>;

fn rows(journal: &Connection) -> Rows {
    let names = |sql: &str| -> Vec<String> {
        let mut names = journal.prepare(sql).unwrap();
        let names = names.query_map([], |row| row.get(0)).unwrap();
        names.collect::<Result<_, _>>().unwrap()
    };
    names(
        "SELECT name FROM sqlite_schema WHERE type='table'
         AND name<>'journal_meta' AND name NOT LIKE 'sqlite_%'",
    )
    .into_iter()
    .map(|table| {
        let columns = names(&format!("SELECT name FROM pragma_table_info('{table}')"));
        let mut rows = journal.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let rows = rows
            .query_map([], |row| (0..columns.len()).map(|at| row.get(at)).collect())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        (table, columns, rows)
    })
    .collect()
}

impl Kept {
    fn next_sequence(&self) -> i64 {
        let journal = &self.f.source.storage.connection;
        let sql = "SELECT next_sequence FROM journal_meta";
        journal.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// The output of yet another daemon, with the history of its job, moves
    /// into this journal. It gets a directory and sequences of its own there.
    fn add(&self, other: Kept) {
        use rusqlite::types::Value;
        let (first, count) = (self.next_sequence(), other.next_sequence());
        let installation = |kept: &Kept| {
            let bootstrap = kept.f.source.plan.bootstrap();
            bootstrap.authority.installation_id.uuid().to_string()
        };
        let (from, to) = (installation(&other), installation(self));
        let directory = &other.f.source.plan.bootstrap().child_component;
        let moved = |column: &str, value| match value {
            Value::Integer(at) if column.ends_with("sequence") => Value::Integer(at + first),
            Value::Text(text) if column == "state" => {
                Value::Text(text.replace("current", "retired"))
            }
            Value::Text(text) if column.ends_with("_json") => {
                let mut text = text
                    .replace(&from, &to)
                    .replace(&format!("{directory}\""), &format!("{directory}-{first}\""));
                for at in (0..=count).rev() {
                    for end in [",", "}"] {
                        text = text.replace(
                            &format!("sequence\":{at}{end}"),
                            &format!("sequence\":{}{end}", at + first),
                        );
                    }
                }
                Value::Text(text)
            }
            value => value,
        };
        let journal = &self.f.source.storage.connection;
        journal
            .execute_batch("BEGIN; PRAGMA defer_foreign_keys=ON")
            .unwrap();
        for (table, columns, rows) in rows(&other.f.source.storage.connection) {
            let places = vec!["?"; columns.len()].join(",");
            let insert = format!("INSERT INTO {table} VALUES ({places})");
            for row in rows {
                let row = columns
                    .iter()
                    .zip(row)
                    .map(|(column, value)| moved(column, value));
                journal
                    .execute(&insert, rusqlite::params_from_iter(row))
                    .unwrap();
            }
        }
        journal
            .execute("UPDATE journal_meta SET next_sequence=?1", [first + count])
            .unwrap();
        journal.execute_batch("COMMIT").unwrap();
    }
}

/// What the daemon does with one output, but for the native half.
fn settle_one(
    storage: &mut storage::Storage,
    image: &RecoverySnapshot,
    owner: Uuid,
    obligation: Uuid,
    remove: bool,
    broken: bool,
) -> Result<bool, CustodyError> {
    let record = image
        .obligations
        .iter()
        .find(|record| record.obligation_id == obligation)
        .unwrap();
    let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
        unreachable!()
    };
    let [v2::MemberPlan::ScratchAssetsV3 { slot, plan }] = manifest.members.as_slice() else {
        unreachable!()
    };
    let Some(v2::Observed::ScratchAssetsV3 { state }) = &members[0].envelope.observed else {
        unreachable!()
    };
    let fold = restored(&storage.connection, record, slot.member_id, plan, state).unwrap();
    let closure = closure(record, None, plan, fold).unwrap();
    super::super::super::container_exit::close(
        storage,
        owner,
        &closure,
        |tx, _| {
            if broken {
                break_commit(tx);
            }
            Ok(true)
        },
        || remove,
    )
}

/// Reading the journal takes longer with every output in it, so a start that
/// read it again for each output took the square of their number.
#[test]
fn many_outputs_are_settled_from_one_image_of_the_journal() {
    use crate::resource_custody::container_exit::close_each;

    for fails in [false, true] {
        let mut kept = Kept::new();
        for _ in 0..4 {
            kept.add(Kept::new());
        }
        let owner = kept.restarted();
        let image = kept.snapshot();
        let outputs: Vec<_> = image.obligations.iter().map(|r| r.obligation_id).collect();
        let [first, unproven, left, broken, last] = outputs[..] else {
            panic!("five outputs of five daemons")
        };
        let storage = &mut kept.f.source.storage;
        let before = SNAPSHOTS.get();
        let after = close_each(storage, image, &outputs, |storage, image, obligation| {
            if obligation == unproven {
                return None;
            }
            let breaks = fails && obligation == broken;
            let result = settle_one(
                storage,
                image,
                owner,
                obligation,
                obligation != left,
                breaks,
            );
            assert_eq!(result.is_err(), breaks);
            Some(result)
        })
        .unwrap();
        assert_eq!(SNAPSHOTS.get() - before, 1 + usize::from(fails));

        let mut held = vec![unproven, left];
        held.extend(fails.then_some(broken));
        let ids = |image: &RecoverySnapshot| -> Vec<_> {
            image.obligations.iter().map(|r| r.obligation_id).collect()
        };
        assert_eq!(ids(&after), held, "{first} and {last} are settled");
        assert_eq!(after.protected_paths.len(), held.len());
        let recorded = kept.snapshot();
        assert_eq!(ids(&recorded), held);
        assert_eq!(recorded.total, after.total);
    }
}

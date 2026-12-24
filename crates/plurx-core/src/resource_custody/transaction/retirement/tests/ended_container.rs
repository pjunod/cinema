//! Finished output whose container ended, in a real journal. The producer
//! settled long ago, so only the daemon's own charge and rows are left. The
//! native facts are fixture data and prove nothing.
use super::*;
use crate::resource_custody::container_exit::{closure, restored, Closure, Expected};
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
        assert!(Expected::new(&self.f.source.plan, &fold, false).is_some());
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

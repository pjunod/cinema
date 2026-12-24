//! What a crash during direct play leaves in a real journal, and how the next
//! start settles it. The owners are fixture data and prove nothing.
use super::*;
use crate::resource_custody::codec::ACTIVE_LIMIT;
use crate::resource_custody::container_exit::tests::break_commit;
use crate::resource_custody::ended_processes::{
    close_proven, closures, select,
    tests::{direct_source, read_domain},
    EndedRead, Proof,
};
use crate::resource_custody::planning_exit::{previous_init_exited, tests::init_owner};

const PLAYS: usize = 5;

/// A journal, and the daemon that has it open.
struct Node {
    _root: tempfile::TempDir,
    storage: storage::Storage,
    current: OwnerIdentity,
    earlier: Vec<OwnerIdentity>,
    starts: u64,
}

impl Node {
    fn new() -> Self {
        let root = crate::test_tempdir().unwrap();
        let current = init_owner("7:1", 1);
        let mut storage = storage::Storage::open(&options(
            root.path(),
            current.clone(),
            InstallationContext::FirstInstallation,
        ))
        .unwrap();
        register_owner(&mut storage.connection, &current).unwrap();
        Self {
            _root: root,
            storage,
            current,
            earlier: vec![],
            starts: 1,
        }
    }

    /// The daemon ends without closing anything, and a new container starts.
    fn crash(&mut self) {
        self.starts += 1;
        let next = init_owner(&format!("7:{}", self.starts), self.starts);
        register_owner(&mut self.storage.connection, &next).unwrap();
        self.earlier
            .push(std::mem::replace(&mut self.current, next));
    }

    /// Open `PLAYS` films in one read domain, or say why the journal refuses.
    fn play(&mut self) -> Result<Vec<ObligationHandle>, CustodyError> {
        let domain = read_domain(&self.current);
        let domain_id = Uuid::new_v4();
        let mut manifests = vec![(domain_id, domain)];
        for film in 0..PLAYS {
            let manifest = direct_source(&self.current, domain_id, film % 2 == 1);
            manifests.push((Uuid::new_v4(), manifest));
        }
        let journal_id = self.storage.witness.journal_id;
        let (mut obligations, mut handles, mut reservations) = (vec![], vec![], vec![]);
        for (index, (obligation_id, manifest)) in manifests.into_iter().enumerate() {
            let resources = ResourceVector {
                cpu_ns_per_second: u64::from(index == 0),
                peak_memory_bytes: 1,
                handles: u64::from(index != 0),
                ..ResourceVector::default()
            };
            let (legacy, reservation) = new_obligation(self.current.owner_id, resources);
            reservations.push(reservation);
            handles.push(ObligationHandle {
                journal_id,
                owner_id: self.current.owner_id,
                obligation_id,
                graph_id: manifest.graph_id.uuid(),
                runtime_binding: legacy.runtime_binding,
                #[cfg(target_os = "linux")]
                recovery: None,
            });
            obligations.push(TypedNewObligation {
                runtime_binding: legacy.runtime_binding,
                allocation_epoch: 1,
                resources,
                memory_claim: crate::adaptive_resources::MemoryClaim::default(),
                manifest,
            });
        }
        let family = |roles| FamilyRequest {
            family: FamilyHandle {
                journal_id,
                family_id: Uuid::new_v4(),
            },
            roles,
        };
        let role = |role, index| (role, RoleTarget::New(index));
        let command = QueuedOperation {
            id: Uuid::new_v4(),
            deadline: deadline(),
            command: Command::PrepareTyped {
                batch: TypedPrepareBatch {
                    obligations,
                    families: vec![
                        family(vec![
                            role(Role::Video, 0),
                            role(Role::Audio, 1),
                            role(Role::Companion, 2),
                        ]),
                        family(vec![
                            role(Role::Video, 3),
                            role(Role::Audio, 4),
                            role(Role::Companion, 5),
                        ]),
                    ],
                    trial: false,
                },
                handles: handles.clone(),
                trial: None,
            },
        };
        execute(&mut self.storage, &command, self.current.owner_id).map(|_| handles)
    }

    fn change(&mut self, handle: &ObligationHandle, mutation: Mutation) {
        let sequence = self
            .storage
            .connection
            .query_row(
                "SELECT sequence FROM obligations WHERE obligation_id=?1",
                [handle.obligation_id.as_bytes()],
                |row| row.get(0),
            )
            .unwrap();
        let command = change_command(handle, sequence, mutation);
        execute(&mut self.storage, &command, self.current.owner_id).unwrap();
    }

    fn arm(&mut self, handle: &ObligationHandle) {
        let snapshot = self.snapshot();
        let row = snapshot
            .obligations
            .iter()
            .find(|row| row.obligation_id == handle.obligation_id)
            .unwrap();
        let ObligationInventory::TypedV2 { manifest, .. } = &row.inventory else {
            unreachable!()
        };
        let members = vec![manifest.members[0].member_id()];
        self.change(handle, Mutation::Arm { members });
    }

    /// The number that the limit applies to.
    fn open_rows(&self) -> usize {
        self.storage
            .connection
            .query_row(
                "SELECT count(*) FROM obligations WHERE phase!='settled'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            .try_into()
            .unwrap()
    }

    fn snapshot(&self) -> RecoverySnapshot {
        snapshot(&self.storage.connection, &self.storage.witness).unwrap()
    }

    /// Those of the earlier daemons whose container a later one outlived.
    fn ended(&self) -> BTreeSet<Uuid> {
        self.earlier
            .iter()
            .filter(|old| previous_init_exited(old, &self.current))
            .map(|old| old.owner_id)
            .collect()
    }

    fn settle(&mut self, ended: &BTreeSet<Uuid>) -> Result<usize, CustodyError> {
        let current = self.current.clone();
        super::super::ended_processes::close(&mut self.storage, current.owner_id, |_, snapshot| {
            closures(snapshot, &current, ended)
        })
        .map(|reads| reads.len())
    }

    /// Offer the journal another choice of rows than `closures` makes. It has
    /// to refuse, and to leave every row as it was.
    fn refuses(&mut self, choose: impl FnOnce(&dyn Fn() -> Vec<EndedRead>) -> Vec<EndedRead>) {
        let (current, ended) = (self.current.clone(), self.ended());
        let rows = |node: &Self| {
            let rows = node.snapshot().obligations;
            rows.into_iter()
                .map(|row| (row.obligation_id, row.sequence, row.phase))
                .collect::<Vec<_>>()
        };
        let before = rows(self);
        let refused = super::super::ended_processes::close(
            &mut self.storage,
            current.owner_id,
            |_, snapshot| Ok(choose(&|| closures(snapshot, &current, &ended).unwrap())),
        );
        assert!(refused.is_err());
        assert_eq!(rows(self), before);
    }
}

/// Every crash leaves the read domain and each open film. They fill the
/// journal, which then refuses every new play, until a start settles them.
#[test]
fn crashes_during_direct_play_do_not_fill_the_journal() {
    let mut node = Node::new();
    while node.open_rows() + PLAYS < ACTIVE_LIMIT {
        let left = node.open_rows();
        node.play().unwrap();
        assert_eq!(node.open_rows(), left + PLAYS + 1);
        node.crash();
    }
    let left = node.open_rows();
    let refused = node.play().unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Exhausted);

    let ended = node.ended();
    assert_eq!(node.settle(&ended).unwrap(), left);
    let settled = node.snapshot();
    assert!(settled.obligations.is_empty());
    assert!(settled.protected_paths.is_empty());
    assert_eq!(settled.total, ResourceVector::default());
    node.play().expect("the journal takes new work again");
    let live = node.open_rows();
    assert_eq!(node.settle(&ended).unwrap(), 0, "nothing is left to settle");
    assert_eq!(node.open_rows(), live);
}

/// A film that was never opened, one that may have been and a read domain: the
/// recorded facts differ, and the domain is settled last.
#[test]
fn a_direct_play_is_settled_whatever_it_had_opened() {
    let mut node = Node::new();
    let handles = node.play().unwrap();
    let (domain, armed, sealed) = (&handles[0], &handles[1], &handles[2]);
    for handle in [domain, armed, sealed] {
        node.arm(handle);
    }
    node.change(sealed, Mutation::Seal);
    node.crash();
    let ended = node.ended();
    assert_eq!(node.settle(&ended).unwrap(), PLAYS + 1);
    assert!(node.snapshot().obligations.is_empty());

    let settled = |handle: &ObligationHandle| -> (i64, String) {
        node.storage
            .connection
            .query_row(
                "SELECT sequence,settlement_json FROM obligations WHERE obligation_id=?1",
                [handle.obligation_id.as_bytes()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    };
    let last = settled(domain).0;
    for (index, film) in handles[1..].iter().enumerate() {
        let (sequence, json) = settled(film);
        assert!(sequence < last, "a read domain outlives its sources");
        let v2::SettlementDocument::Physical(settlement) = v2::decode_settlement(&json).unwrap()
        else {
            panic!("an older release knows only the ordinary settlement")
        };
        let [v2::MemberDisposition::Closed {
            fact: v2::ClosedFact::DirectSourceV1 { copies, .. },
            ..
        }] = settlement.members.as_slice()
        else {
            panic!("a closed direct source")
        };
        let opened = matches!(copies.as_slice(), [v2::CopyClosed::ActualOwnedClose { .. }]);
        assert_eq!(opened, index < 2);
    }
}

/// Only the proof releases a row. The daemon that is running now, and one that
/// may still run, keep theirs.
#[test]
fn a_direct_play_without_a_proven_end_stays_held() {
    let mut node = Node::new();
    node.play().unwrap();
    node.crash();
    node.play().unwrap();
    let rows = |node: &Node| {
        let rows = node.snapshot().obligations;
        rows.into_iter()
            .map(|row| (row.obligation_id, row.owner_id, row.sequence, row.phase))
            .collect::<Vec<_>>()
    };
    let before = rows(&node);
    assert_eq!(node.settle(&BTreeSet::new()).unwrap(), 0);
    let current = node.current.owner_id;
    assert_eq!(node.settle(&BTreeSet::from([current])).unwrap(), 0);
    assert_eq!(rows(&node), before);

    let ended = node.ended();
    assert_eq!(node.settle(&ended).unwrap(), PLAYS + 1);
    let left = rows(&node);
    assert_eq!(left.len(), PLAYS + 1);
    assert!(left
        .iter()
        .all(|row| row.1 == current && before.contains(row)));
}

/// A commit that fails leaves every row as the ended daemon left it, and only
/// the daemon that has the journal open may write.
#[test]
fn a_direct_play_that_the_journal_does_not_settle_is_settled_by_the_next_start() {
    let mut node = Node::new();
    node.play().unwrap();
    node.crash();
    let ended = node.ended();
    let current = node.current.clone();
    let total = node.snapshot().total;
    let before = node.snapshot();
    let after = close_proven(
        &mut node.storage,
        current.owner_id,
        before,
        |tx, snapshot| {
            let closures = closures(snapshot, &current, &ended);
            break_commit(tx);
            closures
        },
    )
    .expect("the start goes on");
    // The rows are still there, and still known to hold nothing.
    assert_eq!(select(&after, &current, &ended).len(), PLAYS + 1);
    let stranger = node.earlier[0].owner_id;
    let refused = super::super::ended_processes::close(&mut node.storage, stranger, |_, _| {
        panic!("an earlier daemon is asked for nothing")
    });
    assert!(refused.is_err());
    let left = node.snapshot();
    assert_eq!((left.obligations.len(), left.total), (PLAYS + 1, total));
    node.crash();
    let ended = node.ended();
    assert_eq!(node.settle(&ended).unwrap(), PLAYS + 1);
    assert!(node.snapshot().obligations.is_empty());
}

/// `closures` puts every source before its read domain. The journal does not
/// rely on that.
#[test]
fn a_read_domain_with_an_unsettled_source_is_refused() {
    let mut node = Node::new();
    node.play().unwrap();
    node.crash();
    node.refuses(|choose| {
        let mut reads = choose();
        reads.remove(0);
        reads
    });
    node.refuses(|choose| {
        let mut reads = choose();
        reads.rotate_right(1);
        reads
    });
}

#[test]
fn a_direct_play_is_not_settled_twice() {
    let mut node = Node::new();
    node.play().unwrap();
    node.crash();
    // The second has operation IDs of its own, so nothing else collides.
    node.refuses(|choose| choose().into_iter().chain(choose()).collect());
}

/// The rows look like those of a live close. The digest of their operation is
/// computed from the journal's own columns and tells them apart, with the proof.
#[test]
fn a_row_settled_for_an_ended_run_can_be_told_from_a_live_close() {
    for proof in [Proof::PidNamespaceEnded, Proof::Reboot] {
        let mut node = Node::new();
        let handles = node.play().unwrap();
        node.crash();
        if matches!(proof, Proof::Reboot) {
            node.current.os_boot = BootIdentity::Known {
                value: Uuid::new_v4(),
                provider: "linux_kernel_boot_id".into(),
                version: 1,
            };
        }
        let owner = node.earlier[0].owner_id;
        assert_eq!(
            node.settle(&BTreeSet::from([owner])).unwrap(),
            handles.len()
        );
        for handle in &handles {
            let (request, result): (String, String) = node
                .storage
                .connection
                .query_row(
                    "SELECT request_json,result_json FROM operations WHERE operation_id=(SELECT last_operation_id FROM obligations WHERE obligation_id=?1)",
                    [handle.obligation_id.as_bytes()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            let result: serde_json::Value = serde_json::from_str(&result).unwrap();
            let expected = serde_json::json!({"close_ended_direct_v1": {
                "obligation": handle.obligation_id, "graph": handle.graph_id,
                "owner": owner, "proof": proof.name(), "result": result,
            }});
            let recorded: String = serde_json::from_str(&request).unwrap();
            assert_eq!(recorded, request_digest(&expected).unwrap());
        }
    }
}

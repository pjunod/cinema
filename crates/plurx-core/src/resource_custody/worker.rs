//! Cancellation-independent bounded owner queue. This is an I/O executor, not a
//! timer/recovery daemon. The existing supervisor decides when to retry holds.
use super::*;
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::collections::BTreeSet;
use std::sync::{mpsc, Mutex};
use tokio::sync::oneshot;

#[cfg(test)]
mod tests;

#[cfg(all(target_os = "linux", test))]
pub(crate) mod fixtures;

const MAX_OWNED_OPERATIONS: usize = 2048;

/// Requested capacity of one queued journal operation retained in the
/// owner book: one sparse BTree leaf/internal node pair for its key plus the
/// shared operation allocation. Variable command payloads are charged by
/// their callers. Allocator headers and RSS are out of scope.
#[cfg(target_os = "linux")]
pub(crate) fn owned_operation_requested_bytes() -> Option<usize> {
    let entry = std::mem::size_of::<Uuid>()
        .checked_add(std::mem::size_of::<Arc<Mutex<OwnedOperation>>>())?;
    let node = entry
        .checked_mul(11)?
        .checked_add(16 * std::mem::size_of::<usize>())?
        .checked_mul(2)?;
    node.checked_add(std::mem::size_of::<Mutex<OwnedOperation>>())?
        .checked_add(2 * std::mem::size_of::<usize>())
}
struct OwnedOperation {
    operation: QueuedOperation,
    result: Option<Result<OperationResult, CustodyError>>,
    queued: bool,
}
struct Book {
    operations: BTreeMap<Uuid, Arc<Mutex<OwnedOperation>>>,
}
struct Work {
    operation: Arc<Mutex<OwnedOperation>>,
    reply: oneshot::Sender<Result<OperationResult, CustodyError>>,
}
/// The owner handle is intentionally not Clone. Arc it at the composed runtime,
/// never expose it through request DTOs. Dropping all handles drains the worker.
pub struct CustodyJournal {
    journal_id: Uuid,
    owner_id: Uuid,
    sender: mpsc::SyncSender<Work>,
    book: Arc<Mutex<Book>>,
    worker: Option<std::thread::JoinHandle<()>>,
    // Shared with the worker's storage, which reads it inside each prepare.
    #[cfg(target_os = "linux")]
    live_extinct_copies: LiveExtinctCopies,
    #[cfg(target_os = "linux")]
    recovery_candidates: Mutex<
        Vec<(
            recovery::RetainedSImportClaim,
            recovery::PositivePreviousOwnerExit,
        )>,
    >,
    // Read-only evidence. This index cannot authorize scratch deletion or
    // refund and is rebuilt from the original identities on each open.
    #[cfg(target_os = "linux")]
    extinct_copy_output_paths: BTreeMap<Uuid, PathBuf>,
    #[cfg(target_os = "linux")]
    extinct_copy_admission_paths: BTreeMap<Uuid, PathBuf>,
    /// Earlier daemon instances whose every process is proven to have ended.
    #[cfg(target_os = "linux")]
    exited_instances: BTreeSet<Uuid>,
    /// Obligations of those instances that were only processes, descriptors
    /// and memory, and therefore hold nothing any more, but are not settled.
    #[cfg(target_os = "linux")]
    ended_obligations: BTreeSet<Uuid>,
    #[cfg(target_os = "linux")]
    rebooted_producers: BTreeSet<Uuid>,
    #[cfg(target_os = "linux")]
    recovery_candidates_r: Mutex<
        Vec<(
            recovery::ActiveFiniteRImportClaim,
            recovery::PositivePreviousRootExit,
        )>,
    >,
}
/// Waiter only. Drop does not cancel queued work, proof retention, or accounting.
#[must_use]
pub struct PendingOperation {
    id: Uuid,
    receiver: oneshot::Receiver<Result<OperationResult, CustodyError>>,
}
impl PendingOperation {
    pub fn operation_id(&self) -> Uuid {
        self.id
    }
    #[cfg(test)]
    pub(crate) async fn wait(mut self) -> Result<OperationResult, CustodyError> {
        self.wait_retained().await
    }
    /// Cancellation of a borrowed runtime wait preserves the actual receiver.
    pub(crate) async fn wait_retained(&mut self) -> Result<OperationResult, CustodyError> {
        (&mut self.receiver).await.map_err(|_| {
            let mut error = CustodyError::new(
                ErrorKind::WorkerStopped,
                "custody result waiter disconnected",
            )
            .bind(self.id, Vec::new());
            // The owner may have failed AFTER COMMIT, before sending its result.
            error.certainty = CommitCertainty::Unknown;
            error
        })?
    }
}
fn obligations(command: &Command) -> Vec<Uuid> {
    match command {
        #[cfg(target_os = "linux")]
        Command::ClosePreviousDirect { claim, .. } => vec![claim.obligation],
        #[cfg(target_os = "linux")]
        Command::ClosePreviousPlanning { claim, .. } => vec![claim.obligation],
        #[cfg(target_os = "linux")]
        Command::ClosePreviousBootEndedS { claim, .. } => vec![claim.obligation],
        #[cfg(target_os = "linux")]
        Command::ClosePreviousRollingCopyReaders { claim, .. } => vec![claim.obligation],
        #[cfg(target_os = "linux")]
        Command::RecoverRetainedS { proof, .. } => vec![proof.obligation_id()],
        #[cfg(target_os = "linux")]
        Command::RecoverActiveR { proof } => vec![proof.obligation_id()],
        Command::Prepare { handles, .. } | Command::PrepareTyped { handles, .. } => {
            handles.iter().map(|h| h.obligation_id).collect()
        }
        Command::Change {
            key,
            mutation: Mutation::RetireWithAssets(retirement),
        } => vec![key.handle.obligation_id, retirement.target.obligation_id],
        Command::Change { key, .. } => vec![key.handle.obligation_id],
    }
}
fn unavailable() -> CustodyError {
    CustodyError::new(ErrorKind::WorkerStopped, "custody owner state unavailable")
}

impl CustodyJournal {
    /// Install before the SAME original settlement is queued. This observes
    /// committed data only and grants no receipt, release or replay authority.
    #[cfg(all(target_os = "linux", test))]
    pub(crate) fn fixture_settlement_reply_gate(
        &self,
        operation_id: Uuid,
    ) -> Result<fixtures::SettlementReplyGate, CustodyError> {
        codec::nonnil(operation_id)?;
        let book = self.book.lock().map_err(|_| unavailable())?;
        if book.operations.contains_key(&operation_id) {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "fixture settlement operation already queued",
            ));
        }
        fixtures::SettlementReplyGate::install(self.owner_id, operation_id).ok_or_else(|| {
            CustodyError::new(
                ErrorKind::Conflict,
                "fixture settlement reply gate already installed",
            )
        })
    }

    /// The next operation this worker runs gets one uncertain COMMIT.
    #[cfg(all(target_os = "linux", test))]
    pub(crate) fn fail_next_commit_for_test(&self, fault: fixtures::CommitFault) {
        fixtures::fail_next_commit(self.journal_id, fault);
    }

    /// Blocking startup only. Keep the returned reconstruction authoritative and
    /// cleanup-only until main installs every charge/latch/protected path.
    pub fn open(options: OpenOptions) -> Result<(Self, RecoverySnapshot), CustodyError> {
        if options.queue_capacity == 0
            || options.queue_capacity > 1024
            || options.excluded_roots.len() > 64
        {
            return Err(CustodyError::new(
                ErrorKind::InvalidCommand,
                "invalid custody queue or storage bound",
            ));
        }
        transaction::validate_owner(&options.owner)?;
        let mut storage = storage::Storage::open(&options)?;
        let snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
        // The installation lock remains held. Daemon-only direct descriptors
        // and threads cannot outlive a positively exited owner. Close their
        // original rows before restoring any current runtime accounting.
        #[cfg(target_os = "linux")]
        let snapshot = direct_exit::close_previous(&mut storage, &options, snapshot)?;
        // That proof needs the same PID namespace, which a restarted container
        // never has. The end of the whole namespace or boot is as good here.
        #[cfg(target_os = "linux")]
        let snapshot = ended_processes::close_previous(&mut storage, &options, snapshot)?;
        // A fixed planning graph lived entirely in its daemon's process graph.
        // Close it only when that daemon was a PID namespace init and a later
        // same-boot init proved the namespace destroyed (planning_exit.rs).
        #[cfg(target_os = "linux")]
        let snapshot = planning_exit::close_previous(&mut storage, &options, snapshot)?;
        // Retained S output from an earlier kernel boot: the reboot ended its
        // producers; identify it by inode and dispose (reboot_exit.rs).
        #[cfg(target_os = "linux")]
        let snapshot = reboot_exit::close_previous(&mut storage, &options, snapshot)?;
        #[cfg(target_os = "linux")]
        let snapshot = rolling_copy_reader_exit::close_previous(&mut storage, &options, snapshot)?;
        // An encode or rolling copy whose container ended: remove its output
        // and settle it (container_exit.rs).
        #[cfg(target_os = "linux")]
        let snapshot = container_exit::close_previous(&mut storage, &options, snapshot)?;
        #[cfg(target_os = "linux")]
        let recovery_candidates = snapshot
            .retained_assets
            .iter()
            .filter_map(|asset| {
                let original = snapshot
                    .obligations
                    .iter()
                    .find(|o| o.obligation_id == asset.obligation_id)?;
                let effective = snapshot
                    .recovered_s_holders
                    .iter()
                    .filter(|holder| holder.obligation_id == asset.obligation_id)
                    .max_by_key(|holder| holder.adoption_sequence)
                    .map_or(original.owner_id, |holder| holder.current_owner_id);
                let exit =
                    recovery::prove_previous_daemon_exit(&options, &snapshot, effective).ok()?;
                let claim = recovery::select_dormant_retained_s(
                    &storage.connection,
                    &snapshot,
                    &exit,
                    asset.obligation_id,
                )
                .ok()?;
                Some((claim, exit))
            })
            .collect();
        #[cfg(target_os = "linux")]
        let mut recovery_candidates_r = Vec::new();
        #[cfg(target_os = "linux")]
        let (mut extinct_copy_output_paths, mut extinct_namespaces) =
            (BTreeMap::new(), BTreeMap::new());
        #[cfg(target_os = "linux")]
        let mut extinct_copy_admission_paths = BTreeMap::new();
        #[cfg(target_os = "linux")]
        for record in &snapshot.obligations {
            if !matches!(
                record.phase,
                Phase::AcquisitionPossible | Phase::Sealed | Phase::UnknownHeld
            ) {
                continue;
            }
            // The historical PID1 witness can remain useful when the
            // current container gets a different PID namespace token.
            if let Some(path) = recovery::rolling_copy_quarantine_path(record, &snapshot) {
                let extinct = *extinct_namespaces
                    .entry(record.owner_id)
                    .or_insert_with(|| {
                        recovery::prove_previous_namespace_extinction(
                            &options,
                            &storage.connection,
                            &snapshot,
                            record.owner_id,
                        )
                        .is_ok()
                    });
                if extinct {
                    extinct_copy_output_paths.insert(record.obligation_id, path.to_owned());
                }
            }
            if let Some(path) =
                transaction::scratch::bootstrap::extinct_rolling_copy_admission_path(
                    &storage.connection,
                    record.obligation_id,
                )?
            {
                extinct_copy_admission_paths.insert(record.obligation_id, path);
                // A projected ledger entry cannot also become a native
                // adopted producer whose exact original vector will refund.
                continue;
            }
            let previous_holder = snapshot
                .recovered_r_holders
                .iter()
                .filter(|holder| holder.obligation_id == record.obligation_id)
                .max_by_key(|holder| holder.adoption_sequence);
            let Ok(daemon_exit) =
                recovery::prove_previous_daemon_exit(&options, &snapshot, record.owner_id)
            else {
                continue;
            };
            let previous_holder_exit = if let Some(holder) = previous_holder {
                let Ok(exit) = recovery::prove_previous_daemon_exit(
                    &options,
                    &snapshot,
                    holder.current_owner_id,
                ) else {
                    continue;
                };
                Some(exit)
            } else {
                None
            };
            let Ok(root_exit) = recovery::prove_previous_fixed_root_exit(
                &options,
                &snapshot,
                recovery::PreviousInstanceEnd::SameNamespaceExit(Box::new(daemon_exit)),
                previous_holder_exit,
                record.obligation_id,
            ) else {
                continue;
            };
            let Ok(claim) = recovery::select_active_finite_r(
                &storage.connection,
                &snapshot,
                &root_exit,
                &options.owner,
            ) else {
                continue;
            };
            recovery_candidates_r.try_reserve(1).map_err(|_| {
                CustodyError::new(
                    ErrorKind::Exhausted,
                    "recovered R candidate bound unavailable",
                )
            })?;
            recovery_candidates_r.push((claim, root_exit));
        }
        // An unreadable history proves nothing: what it names stays held.
        #[cfg(target_os = "linux")]
        let exited_instances =
            recovery::exited_previous_instances(&options, &storage.connection).unwrap_or_default();
        #[cfg(target_os = "linux")]
        let ended_obligations =
            ended_processes::select(&snapshot, &options.owner, &exited_instances);
        #[cfg(target_os = "linux")]
        let mut rebooted_producers = ended_processes::rebooted_producers(
            &snapshot,
            &options.owner,
            &exited_instances,
            &ended_obligations,
        );
        // Another boot id alone does not prove that a writer has ended. One that
        // may still run keeps its full charge and its producer slot.
        #[cfg(target_os = "linux")]
        rebooted_producers.retain(|id| {
            snapshot.obligations.iter().any(|record| {
                record.obligation_id == *id
                    && matches!(&record.inventory, ObligationInventory::TypedV2 { manifest, .. }
                        if !container_exit::may_still_write(manifest))
            })
        });
        // The ledger counts a producer for none of these, so a prepare must
        // not either.
        #[cfg(target_os = "linux")]
        {
            storage.ended_obligations = &ended_obligations | &rebooted_producers;
        }
        #[cfg(not(target_os = "linux"))]
        transaction::register_owner(&mut storage.connection, &options.owner)?;
        storage.verify()?;
        let journal_id = storage.witness.journal_id;
        let owner_id = options.owner.owner_id;
        let (sender, receiver) = mpsc::sync_channel::<Work>(options.queue_capacity);
        let book = Arc::new(Mutex::new(Book {
            operations: BTreeMap::new(),
        }));
        let worker_book = book.clone();
        #[cfg(target_os = "linux")]
        let live_extinct_copies = storage.live_extinct_copies.clone();
        let daemon_lock = options.daemon_lock.0;
        let worker = std::thread::Builder::new()
            .name("resource-custody".into())
            .spawn(move || {
                // Lock lifetime includes every admitted queue operation and proof.
                let _daemon_lock = daemon_lock;
                while let Ok(work) = receiver.recv() {
                    #[cfg(all(target_os = "linux", test))]
                    fixtures::before_run(&mut storage);
                    let result = run(&mut storage, owner_id, &worker_book, &work.operation);
                    // Exact fixture-only delayed acknowledgment, after actual
                    // COMMIT/result storage and after every run() guard drops.
                    #[cfg(all(target_os = "linux", test))]
                    fixtures::after_run(owner_id, &work.operation, &result);
                    let _ = work.reply.send(result);
                }
            })?;
        Ok((
            Self {
                journal_id,
                owner_id,
                sender,
                book,
                worker: Some(worker),
                #[cfg(target_os = "linux")]
                live_extinct_copies,
                #[cfg(target_os = "linux")]
                recovery_candidates: Mutex::new(recovery_candidates),
                #[cfg(target_os = "linux")]
                extinct_copy_output_paths,
                #[cfg(target_os = "linux")]
                extinct_copy_admission_paths,
                #[cfg(target_os = "linux")]
                exited_instances,
                #[cfg(target_os = "linux")]
                ended_obligations,
                #[cfg(target_os = "linux")]
                rebooted_producers,
                #[cfg(target_os = "linux")]
                recovery_candidates_r: Mutex::new(recovery_candidates_r),
            },
            snapshot,
        ))
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn take_recovery_candidates(
        &self,
    ) -> Vec<(
        recovery::RetainedSImportClaim,
        recovery::PositivePreviousOwnerExit,
    )> {
        self.recovery_candidates
            .lock()
            .map(|mut candidates| std::mem::take(&mut *candidates))
            .unwrap_or_default()
    }
    /// Record that this obligation's rolling-copy process tree is extinct, for
    /// admission only: the row keeps full R, and nothing settles or refunds.
    /// The caller must hold the proof `joined_copy_extinct` establishes, and
    /// must record it BEFORE the ledger stops counting the copy, so a producer
    /// the ledger admits always finds the same fact here. `false` means it was
    /// not recorded, and the ledger must keep counting the copy.
    #[cfg(target_os = "linux")]
    pub(crate) fn record_live_extinct_copy(&self, handle: &ObligationHandle) -> bool {
        handle.journal_id == self.journal_id
            && handle.owner_id == self.owner_id
            && self.live_extinct_copies.record(handle.obligation_id)
    }

    /// Whether every process of this earlier daemon instance has ended.
    #[cfg(target_os = "linux")]
    pub(crate) fn previous_instance_exited(&self, instance: Uuid) -> bool {
        self.exited_instances.contains(&instance)
    }
    /// Recovered obligations that hold nothing any more, although the journal
    /// keeps them unsettled. See `ended_processes`.
    #[cfg(target_os = "linux")]
    pub(crate) fn ended_obligations(&self) -> &BTreeSet<Uuid> {
        &self.ended_obligations
    }
    /// Recovered producers without a process, because the host has rebooted.
    /// Their files stay charged. See `ended_processes`.
    #[cfg(target_os = "linux")]
    pub(crate) fn rebooted_producers(&self) -> &BTreeSet<Uuid> {
        &self.rebooted_producers
    }
    /// Stand in for the reconstruction of one extinct rolling-copy graph.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn quarantine_extinct_copy_for_test(&mut self, obligation: Uuid, path: PathBuf) {
        self.extinct_copy_output_paths.insert(obligation, path);
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn extinct_copy_output_path(&self, obligation: Uuid) -> Option<&std::path::Path> {
        self.extinct_copy_output_paths
            .get(&obligation)
            .map(PathBuf::as_path)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn extinct_copy_admission_path(&self, obligation: Uuid) -> Option<&std::path::Path> {
        self.extinct_copy_admission_paths
            .get(&obligation)
            .map(PathBuf::as_path)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn take_recovery_candidates_r(
        &self,
    ) -> Vec<(
        recovery::ActiveFiniteRImportClaim,
        recovery::PositivePreviousRootExit,
    )> {
        self.recovery_candidates_r
            .lock()
            .map(|mut candidates| std::mem::take(&mut *candidates))
            .unwrap_or_default()
    }
    /// Mint a recovered-S handle only from the exact native proof retained by
    /// a durably acknowledged adoption. The handle itself retains that owner.
    #[cfg(target_os = "linux")]
    pub(crate) fn take_recovered_s_handle(
        &self,
        operation_id: Uuid,
    ) -> Result<(ObligationHandle, i64), CustodyError> {
        let book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&operation_id).ok_or_else(unavailable)?;
        let operation = owned.lock().map_err(|_| unavailable())?;
        if operation.queued {
            return Err(unavailable());
        }
        let (
            Command::RecoverRetainedS { proof, .. },
            Some(Ok(OperationResult::RecoveredSAdoption(ack))),
        ) = (&operation.operation.command, &operation.result)
        else {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "recovered S adoption unacknowledged",
            ));
        };
        if ack.operation_id != operation_id
            || proof.journal_id() != self.journal_id
            || proof.current_owner_id() != self.owner_id
        {
            return Err(codec::invalid());
        }
        let authority = proof.adopted_authority(ack).ok_or_else(codec::invalid)?;
        let sequence = proof.claim().sequence();
        Ok((
            ObligationHandle {
                journal_id: self.journal_id,
                owner_id: self.owner_id,
                obligation_id: proof.obligation_id(),
                graph_id: proof.claim().graph_id(),
                runtime_binding: proof.binding(),
                recovery: Some(RecoveryAuthority::RetainedS(authority)),
            },
            sequence,
        ))
    }
    /// Require the exact known adoption operation before granting the current
    /// owner any journal writer capability for this historical producer.
    #[cfg(target_os = "linux")]
    pub(crate) fn take_recovered_r_handle(
        &self,
        operation_id: Uuid,
    ) -> Result<(ObligationHandle, i64), CustodyError> {
        let book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&operation_id).ok_or_else(unavailable)?;
        let operation = owned.lock().map_err(|_| unavailable())?;
        if operation.queued {
            return Err(unavailable());
        }
        let (Command::RecoverActiveR { proof }, Some(Ok(OperationResult::RecoveredRAdoption(ack)))) =
            (&operation.operation.command, &operation.result)
        else {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "recovered R adoption unacknowledged",
            ));
        };
        if ack.operation_id != operation_id
            || proof.journal_id() != self.journal_id
            || proof.current_owner_id() != self.owner_id
        {
            return Err(codec::invalid());
        }
        let authority = proof.adopted_authority(ack).ok_or_else(codec::invalid)?;
        Ok((
            ObligationHandle {
                journal_id: self.journal_id,
                owner_id: self.owner_id,
                obligation_id: proof.obligation_id(),
                graph_id: proof.graph_id(),
                runtime_binding: proof.binding(),
                recovery: Some(RecoveryAuthority::ProducerR(authority)),
            },
            proof.original_sequence(),
        ))
    }
    pub(crate) fn new_family(&self) -> FamilyHandle {
        FamilyHandle {
            journal_id: self.journal_id,
            family_id: Uuid::new_v4(),
        }
    }

    /// Mint the selected target handle in this same journal/owner namespace.
    /// This creates no journal command and carries no physical-transfer proof.
    pub(crate) fn retirement_target(
        &self,
        obligation_id: Uuid,
        graph_id: Uuid,
        runtime_binding: ReservationBinding,
    ) -> Result<ObligationHandle, CustodyError> {
        if obligation_id.is_nil() || graph_id.is_nil() {
            return Err(CustodyError::new(
                ErrorKind::InvalidCommand,
                "invalid retirement target graph",
            ));
        }
        Ok(ObligationHandle {
            journal_id: self.journal_id,
            owner_id: self.owner_id,
            obligation_id,
            graph_id,
            runtime_binding,
            #[cfg(target_os = "linux")]
            recovery: None,
        })
    }
    /// Create once and retain operation_id in the runtime before submission.
    /// Exact retry uses retry(), not this constructor (which mints obligations).
    pub(crate) fn prepare(
        &self,
        operation_id: Uuid,
        batch: PrepareBatch,
        deadline: Instant,
    ) -> Result<PendingOperation, CustodyError> {
        codec::nonnil(operation_id)?;
        let handles = batch
            .obligations
            .iter()
            .map(|n| ObligationHandle {
                journal_id: self.journal_id,
                owner_id: self.owner_id,
                obligation_id: Uuid::new_v4(),
                graph_id: n.manifest.graph_id,
                runtime_binding: n.runtime_binding,
                #[cfg(target_os = "linux")]
                recovery: None,
            })
            .collect();
        let trial = batch.trial.then(Uuid::new_v4);
        self.enqueue(QueuedOperation {
            id: operation_id,
            deadline,
            command: Command::Prepare {
                batch,
                handles,
                trial,
            },
        })
        .map_err(|(error, _unaccepted_prepare)| error)
    }
    /// The runtime must own its actual typed plan and reservation BEFORE enqueue.
    /// Cancellation retains this exact prepare and UUID in the same owner book.
    pub(crate) fn prepare_typed(
        &self,
        operation_id: Uuid,
        batch: TypedPrepareBatch,
        obligation_ids: Vec<Uuid>,
        deadline: Instant,
    ) -> Result<PendingOperation, CustodyError> {
        codec::nonnil(operation_id)?;
        if obligation_ids.len() != batch.obligations.len()
            || obligation_ids.iter().any(Uuid::is_nil)
            || obligation_ids
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != obligation_ids.len()
        {
            return Err(codec::invalid());
        }
        let handles = batch
            .obligations
            .iter()
            .zip(obligation_ids)
            .map(|(n, obligation_id)| ObligationHandle {
                journal_id: self.journal_id,
                owner_id: self.owner_id,
                obligation_id,
                graph_id: n.manifest.graph_id.uuid(),
                runtime_binding: n.runtime_binding,
                #[cfg(target_os = "linux")]
                recovery: None,
            })
            .collect();
        let trial = batch.trial.then(Uuid::new_v4);
        self.enqueue(QueuedOperation {
            id: operation_id,
            deadline,
            command: Command::PrepareTyped {
                batch,
                handles,
                trial,
            },
        })
        .map_err(|(error, _unaccepted_prepare)| error)
    }
    #[expect(
        clippy::result_large_err,
        reason = "Return the original key and move-only receipt mutation on rejection; boxing would allocate on the refused handoff and alter the structurally charged owner payload."
    )]
    pub(crate) fn change(
        &self,
        key: TransitionKey,
        mutation: Mutation,
        deadline: Instant,
    ) -> Result<PendingOperation, RejectedTransition> {
        if key.operation_id.is_nil() {
            return Err(RejectedTransition {
                error: codec::invalid(),
                key,
                mutation,
            });
        }
        if key.handle.journal_id != self.journal_id || key.handle.owner_id != self.owner_id {
            return Err(RejectedTransition {
                error: CustodyError::new(ErrorKind::Conflict, "foreign custody handle"),
                key,
                mutation,
            });
        }
        #[cfg(target_os = "linux")]
        if let Some(authority) = &key.handle.recovery {
            if authority.journal_id() != self.journal_id
                || authority.current_owner_id() != self.owner_id
                || authority.obligation_id() != key.handle.obligation_id
                || authority.binding() != key.handle.runtime_binding
                || !matches!(
                    (&key.handle.recovery, &mutation),
                    (
                        Some(RecoveryAuthority::RetainedS(_)),
                        Mutation::AssetChangeV3 { .. } | Mutation::SettleTyped(_)
                    ) | (
                        Some(RecoveryAuthority::ProducerR(_)),
                        Mutation::AssetChangeV3 { .. } | Mutation::SettleTyped(_)
                    )
                )
            {
                return Err(RejectedTransition {
                    error: CustodyError::new(
                        ErrorKind::Conflict,
                        "recovered writer authority differs",
                    ),
                    key,
                    mutation,
                });
            }
        }
        match self.enqueue(QueuedOperation {
            id: key.operation_id,
            deadline,
            command: Command::Change { key, mutation },
        }) {
            Ok(pending) => Ok(pending),
            Err((error, operation)) => match operation.command {
                Command::Change { key, mutation } => Err(RejectedTransition {
                    error,
                    key,
                    mutation,
                }),
                Command::Prepare { .. } | Command::PrepareTyped { .. } => {
                    unreachable!("change constructs only a transition")
                }
                #[cfg(target_os = "linux")]
                Command::RecoverRetainedS { .. } => {
                    unreachable!("change constructs only a transition")
                }
                #[cfg(target_os = "linux")]
                Command::RecoverActiveR { .. }
                | Command::ClosePreviousDirect { .. }
                | Command::ClosePreviousPlanning { .. }
                | Command::ClosePreviousBootEndedS { .. }
                | Command::ClosePreviousRollingCopyReaders { .. } => {
                    unreachable!("change constructs only a transition")
                }
            },
        }
    }
    #[cfg(target_os = "linux")]
    #[expect(
        clippy::result_large_err,
        reason = "Refusal must return both original recovery proofs directly to their existing owner without a new allocation or discarded proof."
    )]
    pub(crate) fn recover_retained_s(
        &self,
        operation_id: Uuid,
        proof: crate::adaptive_resources::runtime::recovery::NativeRetainedSImportProof,
        exit: recovery::PositivePreviousOwnerExit,
        deadline: Instant,
    ) -> Result<
        PendingOperation,
        (
            CustodyError,
            crate::adaptive_resources::runtime::recovery::NativeRetainedSImportProof,
            recovery::PositivePreviousOwnerExit,
        ),
    > {
        if operation_id.is_nil()
            || proof.journal_id() != self.journal_id
            || proof.current_owner_id() != self.owner_id
        {
            return Err((
                CustodyError::new(ErrorKind::Conflict, "foreign recovered S import"),
                proof,
                exit,
            ));
        }
        self.enqueue(QueuedOperation {
            id: operation_id,
            deadline,
            command: Command::RecoverRetainedS { proof, exit },
        })
        .map_err(|(error, operation)| match operation.command {
            Command::RecoverRetainedS { proof, exit } => (error, proof, exit),
            _ => unreachable!("recovery constructs only an adoption"),
        })
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn recover_active_r(
        &self,
        operation_id: Uuid,
        proof: crate::adaptive_resources::runtime::recovery::NativeActiveRImportProof,
        deadline: Instant,
    ) -> Result<
        PendingOperation,
        (
            CustodyError,
            crate::adaptive_resources::runtime::recovery::NativeActiveRImportProof,
        ),
    > {
        if operation_id.is_nil()
            || proof.journal_id() != self.journal_id
            || proof.current_owner_id() != self.owner_id
        {
            return Err((
                CustodyError::new(ErrorKind::Conflict, "foreign recovered R import"),
                proof,
            ));
        }
        self.enqueue(QueuedOperation {
            id: operation_id,
            deadline,
            command: Command::RecoverActiveR { proof },
        })
        .map_err(|(error, operation)| match operation.command {
            Command::RecoverActiveR { proof } => (error, proof),
            _ => unreachable!("R recovery constructs only an adoption"),
        })
    }
    #[expect(
        clippy::result_large_err,
        reason = "An unaccepted command and its original proof stay inline on return; owned_operation_requested_bytes covers the command layout, and boxing refusal adds an unprojected allocation."
    )]
    fn enqueue(
        &self,
        operation: QueuedOperation,
    ) -> Result<PendingOperation, (CustodyError, QueuedOperation)> {
        let id = operation.id;
        let affected = obligations(&operation.command);
        if operation.deadline <= Instant::now() {
            return Err((
                CustodyError::new(
                    ErrorKind::Deadline,
                    "custody deadline elapsed before enqueue",
                )
                .bind(id, affected),
                operation,
            ));
        }
        let mut book = match self.book.lock() {
            Ok(book) => book,
            Err(_) => return Err((unavailable().bind(id, affected), operation)),
        };
        if book.operations.contains_key(&id) {
            return Err((
                CustodyError::new(
                    ErrorKind::Conflict,
                    "custody operation already owned; retry exact operation",
                )
                .bind(id, affected),
                operation,
            ));
        }
        if book.operations.len() >= MAX_OWNED_OPERATIONS {
            return Err((
                CustodyError::new(
                    ErrorKind::QueueFull,
                    "custody retained operation bound reached",
                )
                .bind(id, affected),
                operation,
            ));
        }
        let owned = Arc::new(Mutex::new(OwnedOperation {
            operation,
            result: None,
            queued: true,
        }));
        let (reply, receiver) = oneshot::channel();
        match self.sender.try_send(Work {
            operation: owned.clone(),
            reply,
        }) {
            Ok(()) => {
                book.operations.insert(id, owned);
                Ok(PendingOperation { id, receiver })
            }
            Err(error) => {
                let (error, work) = match error {
                    mpsc::TrySendError::Full(work) => (
                        CustodyError::new(
                            ErrorKind::QueueFull,
                            "custody queue full before acquisition",
                        ),
                        work,
                    ),
                    mpsc::TrySendError::Disconnected(work) => (unavailable(), work),
                };
                drop(work);
                // Not in book and never delivered: only this local Arc exists.
                // Return the exact command, including its nonclone receipt.
                let mutex = match Arc::try_unwrap(owned) {
                    Ok(mutex) => mutex,
                    Err(_) => unreachable!("unaccepted work has no external owner"),
                };
                let owned = mutex
                    .into_inner()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Err((error.bind(id, affected), owned.operation))
            }
        }
    }
    /// Re-submit SAME retained command/proof and UUID; a fresh operation cannot
    /// overtake an uncertain one on that obligation. No behavioral polling.
    pub(crate) fn retry(
        &self,
        id: Uuid,
        deadline: Instant,
    ) -> Result<PendingOperation, CustodyError> {
        // Registration and queued-state change are atomic with forgetting/taking
        // an operation; no detached retry may execute after proof was returned.
        let book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&id).cloned().ok_or_else(unavailable)?;
        {
            let mut operation = owned.lock().map_err(|_| unavailable())?;
            if operation.result.as_ref().is_some_and(Result::is_ok) {
                let result = operation.result.clone().ok_or_else(unavailable)?;
                let (reply, receiver) = oneshot::channel();
                let _ = reply.send(result);
                return Ok(PendingOperation { id, receiver });
            }
            if operation.queued {
                return Err(CustodyError::new(
                    ErrorKind::Conflict,
                    "custody operation still executing",
                ));
            }
            operation.operation.deadline = deadline;
            operation.queued = true;
        }
        drop(book);
        let (reply, receiver) = oneshot::channel();
        if let Err(error) = self.sender.try_send(Work {
            operation: owned.clone(),
            reply,
        }) {
            owned.lock().map_err(|_| unavailable())?.queued = false;
            return Err(match error {
                mpsc::TrySendError::Full(_) => {
                    CustodyError::new(ErrorKind::QueueFull, "custody retry queue full")
                }
                mpsc::TrySendError::Disconnected(_) => unavailable(),
            });
        }
        Ok(PendingOperation { id, receiver })
    }
    /// Prepares whose COMMIT outcome is unknown. Each refuses every later
    /// prepare and arm until `retry` resolves the same command, so finding one
    /// must not depend on its caller. An operation still running is not one.
    #[cfg(target_os = "linux")]
    pub(crate) fn uncertain_prepares(&self) -> Vec<Uuid> {
        let Ok(book) = self.book.lock() else {
            return Vec::new();
        };
        book.operations
            .iter()
            .filter(|(_, owned)| {
                owned.try_lock().is_ok_and(|operation| {
                    !operation.queued
                        && matches!(&operation.result, Some(Err(error))
                            if error.certainty == CommitCertainty::Unknown)
                        && matches!(
                            operation.operation.command,
                            Command::Prepare { .. } | Command::PrepareTyped { .. }
                        )
                })
            })
            .map(|(id, _)| *id)
            .collect()
    }
    /// Main may forget a completed non-settlement command, including a definitive
    /// failure with no possible commit. Unknown results must retain exact retry.
    /// Durable operation history remains on disk; late UUID reuse still refuses.
    pub(crate) fn acknowledge(&self, id: Uuid) -> Result<(), CustodyError> {
        let mut book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&id).ok_or_else(unavailable)?;
        let operation = owned.lock().map_err(|_| unavailable())?;
        if operation.queued
            || operation
                .result
                .as_ref()
                .is_none_or(|r| matches!(r, Err(e) if e.certainty == CommitCertainty::Unknown))
            || matches!(
                operation.operation.command,
                Command::Change {
                    mutation: Mutation::Settle(_)
                        | Mutation::SettleTyped(_)
                        | Mutation::RetireWithAssets(_),
                    ..
                }
            )
        {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody operation still owns unresolved proof",
            ));
        }
        drop(operation);
        book.operations.remove(&id);
        Ok(())
    }
    /// Recover the exact mutation (including actual proof) after a definitive
    /// failed transition so the cleanup owner can correct invalid facts/sequence.
    /// Unknown COMMIT can only use retry; it cannot abandon operation custody.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "retain the original rejected proof-return seam for the legacy settlement adapter, whose current callers are fixtures; unknown commits still cannot abandon custody"
        )
    )]
    pub(crate) fn take_failed_transition(
        &self,
        id: Uuid,
    ) -> Result<RejectedTransition, CustodyError> {
        let mut book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&id).ok_or_else(unavailable)?;
        let mut operation = owned.lock().map_err(|_| unavailable())?;
        let error = match &operation.result {
            Some(Err(error))
                if !operation.queued && error.certainty != CommitCertainty::Unknown =>
            {
                error.clone()
            }
            _ => {
                return Err(CustodyError::new(
                    ErrorKind::Conflict,
                    "custody result remains owned",
                ))
            }
        };
        if !matches!(operation.operation.command, Command::Change { .. }) {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody operation is not a transition",
            ));
        }
        let command = std::mem::replace(&mut operation.operation.command, empty_command());
        drop(operation);
        book.operations.remove(&id);
        match command {
            Command::Change { key, mutation } => Ok(RejectedTransition {
                error,
                key,
                mutation,
            }),
            _ => unreachable!("validated transition"),
        }
    }
    /// Private post-COMMIT bridge. Only the exact runtime binding may take the
    /// original receipt for the matching in-memory refund. No receipt is reminted.
    pub(crate) fn take_settled_receipt(
        &self,
        id: Uuid,
        handle: &ObligationHandle,
    ) -> Result<PhysicalCloseReceipt, CustodyError> {
        let mut book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&id).ok_or_else(unavailable)?;
        let operation = owned.lock().map_err(|_| unavailable())?;
        if !matches!(&operation.result,Some(Ok(OperationResult::Changed(ack))) if ack.phase==Phase::Settled && ack.operation_id==id && ack.obligation_id==handle.obligation_id && ack.graph_id==handle.graph_id)
        {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody settlement is not durably acknowledged",
            ));
        }
        if !matches!(&operation.operation.command,Command::Change { key,mutation:Mutation::Settle(proof) } if key.handle.journal_id==handle.journal_id && key.handle.owner_id==handle.owner_id && key.handle.runtime_binding==handle.runtime_binding && proof.receipt.custody_binding()==handle.runtime_binding)
            && !matches!(&operation.operation.command,Command::Change { key,mutation:Mutation::SettleTyped(proof) } if key.handle.journal_id==handle.journal_id && key.handle.owner_id==handle.owner_id && key.handle.runtime_binding==handle.runtime_binding && proof.receipt.custody_binding()==handle.runtime_binding)
        {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody settlement receipt does not match runtime",
            ));
        }
        drop(operation);
        let owned = book.operations.remove(&id).ok_or_else(unavailable)?;
        // Worker releases its Arc before sending the reply; however it may still
        // be returning. Replace command under mutex, not Arc::try_unwrap racing.
        let mut operation = owned.lock().map_err(|_| unavailable())?;
        match std::mem::replace(&mut operation.operation.command, empty_command()) {
            Command::Change {
                mutation: Mutation::Settle(proof),
                ..
            } => Ok(proof.receipt),
            Command::Change {
                mutation: Mutation::SettleTyped(proof),
                ..
            } => Ok(proof.receipt),
            _ => Err(unavailable()),
        }
    }

    /// Take the original transfer receipt only after the exact durable
    /// retirement result and both nonclone runtime bindings have been matched.
    pub(crate) fn take_retirement_receipt(
        &self,
        id: Uuid,
        source: &ObligationHandle,
        target: &ObligationHandle,
    ) -> Result<CommittedRetirementReceipt, CustodyError> {
        if source.journal_id != self.journal_id
            || source.owner_id != self.owner_id
            || target.journal_id != self.journal_id
            || target.owner_id != self.owner_id
            || source.obligation_id == target.obligation_id
        {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody retirement handles do not belong to this owner",
            ));
        }
        let mut book = self.book.lock().map_err(|_| unavailable())?;
        let owned = book.operations.get(&id).ok_or_else(unavailable)?;
        let operation = owned.lock().map_err(|_| unavailable())?;
        if !matches!(
            &operation.result,
            Some(Ok(OperationResult::RetiredWithAssets { ack, target: ack_target }))
                if ack.operation_id.uuid() == id
                    && ack.source_obligation_id.uuid() == source.obligation_id
                    && ack.source_graph_id.uuid() == source.graph_id
                    && ack.target_obligation_id.uuid() == target.obligation_id
                    && ack.target_graph_id.uuid() == target.graph_id
                    && ack_target.obligation_id == target.obligation_id
                    && ack_target.graph_id == target.graph_id
                    && ack_target.journal_id == target.journal_id
                    && ack_target.owner_id == target.owner_id
                    && ack_target.runtime_binding == target.runtime_binding
        ) {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody retirement is not durably acknowledged",
            ));
        }
        if !matches!(
            &operation.operation.command,
            Command::Change {
                key,
                mutation: Mutation::RetireWithAssets(retirement),
            } if key.handle.journal_id == source.journal_id
                && key.handle.owner_id == source.owner_id
                && key.handle.obligation_id == source.obligation_id
                && key.handle.graph_id == source.graph_id
                && key.handle.runtime_binding == source.runtime_binding
                && retirement.target.journal_id == target.journal_id
                && retirement.target.owner_id == target.owner_id
                && retirement.target.obligation_id == target.obligation_id
                && retirement.target.graph_id == target.graph_id
                && retirement.target.runtime_binding == target.runtime_binding
                && retirement.receipt.source_binding() == source.runtime_binding
                && retirement.receipt.target_binding() == target.runtime_binding
                && matches!(
                    &operation.result,
                    Some(Ok(OperationResult::RetiredWithAssets { ack, .. }))
                        if ack.asset_id == retirement.retained.asset_id
                )
        ) {
            return Err(CustodyError::new(
                ErrorKind::Conflict,
                "custody retirement receipt does not match runtime",
            ));
        }
        drop(operation);
        let owned = book.operations.remove(&id).ok_or_else(unavailable)?;
        let mut operation = owned.lock().map_err(|_| unavailable())?;
        match std::mem::replace(&mut operation.operation.command, empty_command()) {
            Command::Change {
                mutation: Mutation::RetireWithAssets(retirement),
                ..
            } => Ok(CommittedRetirementReceipt {
                receipt: retirement.receipt,
            }),
            _ => Err(unavailable()),
        }
    }
    /// Blocking shutdown only. Closing the sender drains committed/queued work;
    /// request cancellation must never call this. No thread is left at handoff.
    pub fn drain(mut self) -> Result<(), CustodyError> {
        drop(self.sender);
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| unavailable())?;
        }
        Ok(())
    }
}

fn empty_command() -> Command {
    Command::Prepare {
        batch: PrepareBatch {
            obligations: Vec::new(),
            families: Vec::new(),
            trial: false,
        },
        handles: Vec::new(),
        trial: None,
    }
}

fn run(
    storage: &mut storage::Storage,
    owner: Uuid,
    book: &Arc<Mutex<Book>>,
    owned: &Arc<Mutex<OwnedOperation>>,
) -> Result<OperationResult, CustodyError> {
    // Take a short list snapshot; NEVER hold the book mutex across SQLite I/O.
    let others: Vec<_> = book
        .lock()
        .map_err(|_| unavailable())?
        .operations
        .values()
        .filter(|op| !Arc::ptr_eq(op, owned))
        .cloned()
        .collect();
    let mut operation = owned.lock().map_err(|_| unavailable())?;
    if let Some(Ok(result)) = &operation.result {
        return Ok(result.clone());
    }
    let prior_unknown =
        matches!(&operation.result, Some(Err(e)) if e.certainty == CommitCertainty::Unknown);
    let affected = obligations(&operation.operation.command);
    for other in others {
        let other = other.lock().map_err(|_| unavailable())?;
        if matches!(&other.result,Some(Err(e)) if e.certainty==CommitCertainty::Unknown)
            && (matches!(
                operation.operation.command,
                Command::Prepare { .. }
                    | Command::PrepareTyped { .. }
                    | Command::Change {
                        mutation: Mutation::Arm { .. },
                        ..
                    }
            ) || obligations(&other.operation.command)
                .iter()
                .any(|id| affected.contains(id)))
        {
            let mut error = CustodyError::new(
                ErrorKind::Conflict,
                "resolve exact uncertain operation before advancing custody",
            )
            .bind(operation.operation.id, affected);
            if prior_unknown {
                error.certainty = CommitCertainty::Unknown;
            }
            operation.result = Some(Err(error.clone()));
            operation.queued = false;
            return Err(error);
        }
    }
    let result = transaction::execute(storage, &operation.operation, owner).map_err(|mut e| {
        // A failure before COMMIT stored nothing, storage errors included. It
        // leaves an EARLIER uncertain COMMIT of this same operation uncertain
        // unless the transaction itself read that the operation is absent.
        if e.certainty == CommitCertainty::NotStarted {
            e.certainty = if prior_unknown {
                CommitCertainty::Unknown
            } else {
                CommitCertainty::RolledBack
            };
        }
        e.bind(operation.operation.id, affected)
    });
    if let Ok(OperationResult::Changed(ack)) = &result {
        if ack.phase == Phase::Settled {
            storage.live_extinct_copies.settled(ack.obligation_id);
        }
    }
    operation.result = Some(result.clone());
    operation.queued = false;
    result
}

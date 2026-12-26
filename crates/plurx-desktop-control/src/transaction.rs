//! Durable transaction state machine. All mutations require a held native coordination lock.
use crate::{
    installation::{InstallMethod, InstallationV1, RECOVERY},
    ipc::BoundDaemon,
    process,
    protocol::*,
    secure_fs::{Lock, SecureDir},
    supervisor,
    update::{self, AcceptedReleasesV1, Rollback, VerifiedManifest},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    time::{Duration, Instant},
};

pub const JOURNAL_SCHEMA: u32 = 1;
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Prepared,
    ShutdownCommitted,
    CleanStop,
    Installing,
    CandidateInstalled,
    Restoring,
    Committed,
    Cancelled,
    RecoveryRequired,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalV1 {
    pub schema_version: u32,
    pub transaction_id: String,
    pub installation_id: String,
    pub operation: Operation,
    pub old_version: String,
    pub target_version: Option<String>,
    pub manifest_digest: Option<String>,
    pub phase: Phase,
    pub initial_running: bool,
    pub initial_startup: StartupStateV1,
    pub policy_revision: String,
    pub config_digest: String,
    pub process: Option<ProcessIdentityV1>,
    pub shutdown_generation: Option<String>,
    pub clean_receipt: Option<ShutdownReceiptV1>,
    pub rollback: Rollback,
    pub worker_pid: Option<u32>,
    pub worker_generation: Option<String>,
    pub capsule_sha256: Option<String>,
    pub package_inventory_before: Option<String>,
    pub package_inventory_after: Option<String>,
    pub detail: Option<String>,
    pub expected_node_id: Option<String>,
    pub start_permit_expires: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActiveV1 {
    schema_version: u32,
    transaction_id: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    AllowUnchanged,
    AllowCommitted,
    RestoreOldIfPolicyUnchanged,
    HoldUncertainShutdown,
    HoldPackageRepair,
    HoldCandidateHealth,
    HoldUnknown,
}
impl JournalV1 {
    pub fn recovery_action(&self) -> RecoveryAction {
        if self.schema_version != 1 || self.validate_identity().is_err() {
            return RecoveryAction::HoldUnknown;
        }
        match self.phase {
            Phase::Prepared | Phase::Cancelled => RecoveryAction::AllowUnchanged,
            Phase::Committed => RecoveryAction::AllowCommitted,
            Phase::ShutdownCommitted => RecoveryAction::HoldUncertainShutdown,
            Phase::CleanStop => RecoveryAction::RestoreOldIfPolicyUnchanged,
            Phase::Installing => RecoveryAction::HoldPackageRepair,
            Phase::CandidateInstalled | Phase::Restoring => RecoveryAction::HoldCandidateHealth,
            Phase::RecoveryRequired => RecoveryAction::HoldUnknown,
        }
    }
    /// Reconcile a shutdown committed before the controller recorded its receipt.
    /// Absence of the bound process alone never proves a clean shutdown.
    pub fn complete_clean_shutdown(
        &mut self,
        receipt: ShutdownReceiptV1,
        process_gone: bool,
        supervisor_stopped: bool,
    ) -> Result<()> {
        self.validate_identity()?;
        if self.phase != Phase::ShutdownCommitted
            || !clean_receipt_matches(self, &receipt)
            || !process_gone
            || !supervisor_stopped
        {
            return Err(Error::new(ErrorCode::UnsafeShutdown, "committed shutdown lacks matching clean receipt and stopped process/supervisor evidence"));
        }
        self.transition(Phase::CleanStop)?;
        self.clean_receipt = Some(receipt);
        Ok(())
    }
    pub fn validate_identity(&self) -> Result<()> {
        if self.schema_version != 1
            || uuid::Uuid::parse_str(&self.transaction_id).is_err()
            || uuid::Uuid::parse_str(&self.installation_id).is_err()
        {
            return Err(Error::new(
                ErrorCode::RecoveryRequired,
                "unknown or corrupt transaction identity/schema",
            ));
        }
        Ok(())
    }
    pub fn terminal(&self) -> bool {
        matches!(self.phase, Phase::Committed | Phase::Cancelled)
    }
    /// The guard separately verifies the live owner of this finite version-bound permit.
    pub fn permits_start(&self, version: &str, now: u64) -> bool {
        self.phase == Phase::Restoring
            && self
                .start_permit_expires
                .is_some_and(|expires| now < expires)
            && (self.target_version.as_deref() == Some(version) || self.old_version == version)
    }
    pub fn transition(&mut self, next: Phase) -> Result<()> {
        use Phase::*;
        let allowed = matches!(
            (self.phase, next),
            (Prepared, ShutdownCommitted | CleanStop | Cancelled)
                | (ShutdownCommitted, CleanStop)
                | (CleanStop, Installing | Restoring | Committed)
                | (Installing, CandidateInstalled)
                | (CandidateInstalled, Restoring)
                | (Restoring, Committed | Cancelled)
        ) || (!self.terminal() && next == RecoveryRequired);
        if !allowed {
            return Err(Error::new(
                ErrorCode::RecoveryRequired,
                "invalid durable transaction transition",
            ));
        }
        self.phase = next;
        Ok(())
    }
}
/// Shared read-only refusal for preflight and transaction creation.
pub fn ensure_resolved(i: &InstallationV1, active: Option<&JournalV1>) -> Result<()> {
    if let Some(j) = active.filter(|j| !j.terminal()) {
        return Err(Error::new(
            ErrorCode::Busy,
            recovery_message(
                i,
                j,
                format!(
                    "installation has unresolved transaction {} at {:?}",
                    j.transaction_id, j.phase
                ),
            ),
        ));
    }
    Ok(())
}
/// Whether `plurx-recovery --transaction` can finish this journal without a
/// person inspecting packages or closures first. The CLI prints the command
/// only for these, and a native bootstrap settles them itself.
pub fn native_recoverable(i: &InstallationV1, j: &JournalV1) -> bool {
    match j.phase {
        Phase::Prepared | Phase::ShutdownCommitted | Phase::CleanStop => true,
        Phase::Restoring => promoted_by(i, j) || restores_unchanged(i, j),
        Phase::Installing => j.rollback == Rollback::BinaryCompatible,
        _ => false,
    }
}
fn promoted_by(i: &InstallationV1, j: &JournalV1) -> bool {
    j.operation == Operation::Upgrade && i.last_transaction_id.as_deref() == Some(&j.transaction_id)
}
/// A journal at `Restoring` that only starts the same files again: a restart,
/// or recovery of an operation that stopped the daemon and went no further.
/// Its files were never touched, so nothing but the start is unfinished: every
/// path that replaces them, native or packaged, records its transaction in the
/// installation before it reaches `Restoring`.
pub(crate) fn restores_unchanged(i: &InstallationV1, j: &JournalV1) -> bool {
    j.phase == Phase::Restoring && !promoted_by(i, j) && i.current_version == j.old_version
}
/// Whether the daemon is meant to run once `j` is over. A restart always ends
/// with one, even if it found the daemon down between two crashes.
pub(crate) fn wants_running(j: &JournalV1) -> bool {
    match j.operation {
        Operation::Restart => true,
        Operation::Stop => false,
        _ => j.initial_running,
    }
}
/// The start `j` waits for runs the installed files as they are, so anyone may
/// perform it.
pub(crate) fn starts_unchanged(i: &InstallationV1, j: &JournalV1) -> bool {
    j.installation_id == i.installation_id && restores_unchanged(i, j) && wants_running(j)
}
/// How a journal that changed no files ends: an upgrade that never installed
/// anything did not complete.
pub(crate) fn unchanged_outcome(j: &JournalV1) -> Phase {
    if j.operation == Operation::Upgrade {
        Phase::Cancelled
    } else {
        Phase::Committed
    }
}
/// The installation retained when `j` began is still the one installed. `i`
/// was validated when it loaded; the retained copy is only compared with it.
pub(crate) fn verify_unchanged(
    i: &InstallationV1,
    store: &TransactionStore,
    j: &JournalV1,
) -> Result<()> {
    if i.current_version != j.old_version {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "old binary identity changed; explicit repair required",
        ));
    }
    let retained: InstallationV1 = store
        .dir(&j.transaction_id)?
        .json("installation-before.json")?;
    if retained.installation_id != i.installation_id
        || retained.current_commit != i.current_commit
        || retained.current_version != j.old_version
        || retained.owner_uid != i.owner_uid
        || retained.service_uid != i.service_uid
    {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "retained installation identity changed; explicit repair required",
        ));
    }
    Ok(())
}
pub(crate) fn recovery_message(i: &InstallationV1, j: &JournalV1, mut message: String) -> String {
    if matches!(i.method, InstallMethod::LinuxDeb | InstallMethod::LinuxRpm)
        && (matches!(
            j.phase,
            Phase::Prepared | Phase::ShutdownCommitted | Phase::CleanStop
        ) || restores_unchanged(i, j))
    {
        message.push_str(&format!(
            "; run sudo {RECOVERY} --transaction {}",
            j.transaction_id
        ));
    }
    message
}

pub struct TransactionStore {
    pub root: SecureDir,
    pub transactions: SecureDir,
    _lock: Lock,
}
impl TransactionStore {
    pub fn locked(i: &InstallationV1) -> Result<Self> {
        let root = i.state_dir()?;
        let lock = root.lock()?;
        let transactions = root.child("transactions", true)?;
        Ok(Self {
            root,
            transactions,
            _lock: lock,
        })
    }
    pub fn active(&self) -> Result<Option<JournalV1>> {
        read_active(&self.root, &self.transactions)
    }
    pub fn dir(&self, id: &str) -> Result<SecureDir> {
        uuid::Uuid::parse_str(id)
            .map_err(|_| Error::new(ErrorCode::InvalidRequest, "transaction must be UUID"))?;
        self.transactions.child(id, false)
    }
    pub fn load(&self, id: &str) -> Result<JournalV1> {
        let j: JournalV1 = self.dir(id)?.json("journal.json")?;
        j.validate_identity()?;
        if j.transaction_id != id {
            return Err(Error::new(
                ErrorCode::RecoveryRequired,
                "journal directory identity differs",
            ));
        }
        Ok(j)
    }
    pub fn recovery_target(&self, i: &InstallationV1, id: &str) -> Result<JournalV1> {
        let journal = self.load(id)?;
        if journal.installation_id != i.installation_id {
            return Err(Error::new(
                ErrorCode::RecoveryRequired,
                "requested transaction belongs to another installation",
            ));
        }
        // A printed command can outlive the active pointer. A terminal journal
        // is a read-only success, even after another operation has begun.
        if !journal.terminal()
            && self.active()?.as_ref().map(|j| j.transaction_id.as_str()) != Some(id)
        {
            return Err(Error::new(
                ErrorCode::RecoveryRequired,
                "requested transaction is unresolved and is no longer active for this installation",
            ));
        }
        Ok(journal)
    }
    pub fn save(&self, journal: &JournalV1) -> Result<()> {
        journal.validate_identity()?;
        self.dir(&journal.transaction_id)?
            .write_json("journal.json", journal)?;
        crate::progress::publish(&self.root, journal)
    }
    /// Close an active journal that changed no files and only waits for the
    /// daemon it started again: its controller ended before it could. This
    /// store's lock proves that, so the start is the supervisor's business and
    /// must not hold the next operation. Every other journal is left as it is,
    /// and so is one whose daemon should run when the caller would leave it
    /// down (`keeps_running` is false).
    pub fn settle_unchanged(&self, i: &InstallationV1, keeps_running: bool) -> Result<()> {
        let Some(mut j) = self.active()?.filter(|j| {
            j.installation_id == i.installation_id
                && restores_unchanged(i, j)
                && (keeps_running || !wants_running(j))
        }) else {
            return Ok(());
        };
        verify_unchanged(i, self, &j).map_err(|e| {
            Error::new(
                e.code,
                format!("transaction {}: {}", j.transaction_id, e.message),
            )
        })?;
        j.transition(unchanged_outcome(&j))?;
        j.start_permit_expires = None;
        let handover = "installed files verified; a later operation took over its daemon start";
        j.detail = Some(match j.detail.take() {
            Some(failure) => format!("{failure}; {handover}"),
            None => handover.into(),
        });
        self.save(&j)
    }
    pub fn create(
        &self,
        i: &InstallationV1,
        operation: Operation,
        candidate: Option<&VerifiedManifest>,
    ) -> Result<JournalV1> {
        let active = self.active()?;
        if !active
            .as_ref()
            .is_some_and(|j| j.installation_id == i.installation_id && restores_unchanged(i, j))
        {
            ensure_resolved(i, active.as_ref())?;
        }
        let observed = supervisor::observe(i)?;
        if !observed.stopped() && observed.process.is_none() {
            return Err(Error::new(
                ErrorCode::PolicyConflict,
                "unknown process state cannot start a transaction",
            ));
        }
        // An upgrade restores the running state it finds; stop and restart
        // say themselves whether the daemon runs afterwards.
        self.settle_unchanged(
            i,
            operation != Operation::Upgrade || observed.process.is_some(),
        )?;
        ensure_resolved(i, self.active()?.as_ref())?;
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.transactions.child(&id, true)?;
        let j = JournalV1 {
            schema_version: 1,
            transaction_id: id.clone(),
            installation_id: i.installation_id.clone(),
            operation,
            old_version: i.current_version.clone(),
            target_version: candidate.map(|m| m.manifest().version.clone()),
            manifest_digest: candidate.map(|m| m.digest().to_string()),
            phase: Phase::Prepared,
            initial_running: observed.process.is_some(),
            initial_startup: observed.startup,
            policy_revision: observed.policy_revision,
            config_digest: config_digest(i)?,
            process: None,
            shutdown_generation: None,
            clean_receipt: None,
            rollback: candidate
                .map(|m| m.manifest().rollback)
                .unwrap_or(Rollback::BinaryCompatible),
            worker_pid: None,
            worker_generation: None,
            capsule_sha256: None,
            package_inventory_before: None,
            package_inventory_after: None,
            detail: None,
            expected_node_id: None,
            start_permit_expires: None,
        };
        dir.write_json("journal.json", &j)?;
        dir.write_json("installation-before.json", i)?;
        self.root.write_json(
            "active.json",
            &ActiveV1 {
                schema_version: 1,
                transaction_id: id,
            },
        )?;
        crate::progress::publish(&self.root, &j)?;
        Ok(j)
    }
    pub fn ledger(&self) -> Result<AcceptedReleasesV1> {
        match self.root.json("accepted-releases.json") {
            Ok(ledger) => Ok(ledger),
            Err(e) if is_missing(&e) => Ok(AcceptedReleasesV1::default()),
            Err(e) => Err(e),
        }
    }
    pub fn accept(&self, candidate: &VerifiedManifest) -> Result<()> {
        let mut ledger = self.ledger()?;
        candidate.accept(&mut ledger);
        self.root.write_json("accepted-releases.json", &ledger)
    }
}
// Missing is checked using the original OS error text only at optional leafs; malformed or unreadable files fail closed.
fn is_missing(error: &Error) -> bool {
    error.os_error == Some(libc::ENOENT)
}
fn optional_json<T: serde::de::DeserializeOwned>(dir: &SecureDir, name: &str) -> Result<Option<T>> {
    match dir.open(name) {
        Ok(file) => {
            let mut b = Vec::new();
            file.take(crate::secure_fs::MAX_JSON + 1)
                .read_to_end(&mut b)?;
            if b.len() as u64 > crate::secure_fs::MAX_JSON {
                return Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    "journal exceeds bound",
                ));
            }
            Ok(Some(serde_json::from_slice(&b)?))
        }
        Err(e) if is_missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}
pub fn read_active(root: &SecureDir, transactions: &SecureDir) -> Result<Option<JournalV1>> {
    let Some(active): Option<ActiveV1> = optional_json(root, "active.json")? else {
        return Ok(None);
    };
    if active.schema_version != 1 || uuid::Uuid::parse_str(&active.transaction_id).is_err() {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "unknown active transaction schema",
        ));
    }
    let j: JournalV1 = transactions
        .child(&active.transaction_id, false)?
        .json("journal.json")?;
    j.validate_identity()?;
    if j.transaction_id != active.transaction_id {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "active journal mismatch",
        ));
    }
    Ok(Some(j))
}
pub fn config_digest(i: &InstallationV1) -> Result<String> {
    let parent = i.paths.config.parent().ok_or_else(|| {
        Error::new(
            ErrorCode::InvalidInstallation,
            "configuration parent missing",
        )
    })?;
    let name = i
        .paths
        .config
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::new(ErrorCode::InvalidInstallation, "configuration name invalid"))?;
    let read = crate::secure_fs::open_dir(parent, i.owner_uid)
        .and_then(|directory| directory.read(name, 1024 * 1024));
    let mut digest = Sha256::new();
    digest.update(i.paths.config.as_os_str().as_encoded_bytes());
    match read {
        Ok(bytes) => {
            digest.update(b"present:");
            digest.update(bytes);
        }
        Err(e) if e.os_error == Some(libc::ENOENT) => {
            digest.update(b"absent:");
        }
        Err(e) => return Err(e),
    }
    Ok(hex::encode(digest.finalize()))
}
pub fn revalidate_policy(i: &InstallationV1, j: &JournalV1) -> Result<supervisor::Observation> {
    let o = supervisor::observe(i)?;
    if i.installation_id != j.installation_id
        || o.startup != j.initial_startup
        || o.policy_revision != j.policy_revision
        || config_digest(i)? != j.config_digest
    {
        return Err(Error::new(ErrorCode::PolicyConflict, "external startup/configuration policy changed; preserving current values, restoration held"));
    }
    Ok(o)
}
/// The daemon's receipt for this committed stop. A process that exited
/// without one never proved that it drained and closed its store.
pub(crate) fn shutdown_receipt(i: &InstallationV1, j: &JournalV1) -> Result<ShutdownReceiptV1> {
    i.receipt_dir()?
        .json(&format!("{}.json", j.transaction_id))
        .map_err(|e: Error| {
            if e.os_error != Some(libc::ENOENT) {
                return e;
            }
            let alive = j.process.as_ref().is_some_and(|p| {
                process::still_same(&process::KernelProcess {
                    pid: p.pid,
                    uid: p.uid,
                    generation: p.start_generation.clone(),
                })
                .unwrap_or(true)
            });
            if alive {
                Error::new(
                    ErrorCode::Busy,
                    "the daemon is still shutting down; wait for it to exit and retry",
                )
            } else {
                Error::new(
                    ErrorCode::UnsafeShutdown,
                    format!(
                        "no clean-shutdown receipt exists for transaction {}; the daemon log shows how it exited",
                        j.transaction_id
                    ),
                )
            }
        })
}
pub fn clean_receipt_matches(j: &JournalV1, r: &ShutdownReceiptV1) -> bool {
    r.schema_version == 1
        && r.operation_id == j.transaction_id
        && j.process.as_ref() == Some(&r.process)
        && j.shutdown_generation.as_ref() == Some(&r.generation)
        && r.http_drained
        && r.store_closed
        && r.exit_class == ExitClass::Clean
        && r.children_reaped
            .as_ref()
            .is_none_or(|children| children.survivors.is_empty())
}
/// Older daemons refuse immediately on a busy idle check. Retrying only
/// that refusal lets a transient job finish without a second install. An
/// older daemon still owns its shutdown protocol and clean receipt.
fn prepare_macos_upgrade(daemon: &mut BoundDaemon, j: &JournalV1) -> Result<ShutdownPreparedV1> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let result = daemon.prepare(&j.transaction_id, j.operation, j.target_version.clone());
        match result {
            Err(error)
                if error.code == ErrorCode::UnsafeShutdown
                    && matches!(
                        error.message.as_str(),
                        "playback, recordings or response delivery remain active; wait for idle and try again"
                            | "playback or recordings remain active; wait for idle and try again"
                    ) =>
            {
                if Instant::now() >= deadline {
                    return Err(Error::new(
                        error.code,
                        "The installed server could not confirm it was idle. Its version reports playback, recordings and background work together, and cannot pause background work for an upgrade.",
                    ));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            result => return result,
        }
    }
}

pub fn stop_clean(i: &InstallationV1, store: &TransactionStore, j: &mut JournalV1) -> Result<()> {
    let observed = revalidate_policy(i, j)?;
    if !j.initial_running {
        if !observed.stopped() {
            return Err(Error::new(
                ErrorCode::PolicyConflict,
                "previously stopped service changed externally",
            ));
        }
        j.transition(Phase::CleanStop)?;
        return store.save(j);
    }
    let mut daemon = BoundDaemon::connect(i)?;
    let prepared = if i.method == InstallMethod::MacosNative && j.operation == Operation::Upgrade {
        prepare_macos_upgrade(&mut daemon, j)?
    } else {
        daemon.prepare(&j.transaction_id, j.operation, j.target_version.clone())?
    };
    j.expected_node_id = Some(daemon.identity.node_id.clone());
    j.process = Some(daemon.identity.process.clone());
    j.shutdown_generation = Some(prepared.generation.clone());
    // Write-ahead uncertain commitment: connection loss/controller death cannot make a committed fence look harmless.
    j.transition(Phase::ShutdownCommitted)?;
    store.save(j)?;
    if let Err(error) = daemon.commit(&prepared) {
        // A confirmed cancellation from the same bound process proves the
        // write-ahead commitment never took effect. An ambiguous failure
        // still requires the original receipt-based recovery.
        if daemon.cancel(prepared).is_ok() {
            // The generic transition cannot abandon an uncertain shutdown.
            j.phase = Phase::Cancelled;
            j.detail = Some(error.message.clone());
            store.save(j)?;
        }
        return Err(error);
    }
    process::wait_gone(daemon.peer(), Duration::from_secs(60))?;
    let receipt = shutdown_receipt(i, j)?;
    if let Some(survivors) = receipt
        .children_reaped
        .as_ref()
        .map(|children| &children.survivors)
        .filter(|survivors| !survivors.is_empty())
    {
        return Err(Error::new(
            ErrorCode::UnsafeShutdown,
            format!(
                "the server stopped but could not end {}; executable replacement refused",
                crate::descendants::describe(survivors)
            ),
        ));
    }
    if !clean_receipt_matches(j, &receipt) {
        return Err(Error::new(ErrorCode::UnsafeShutdown, "missing/mismatched/unclean drain and store-close receipt; executable replacement refused"));
    }
    if !supervisor::observe(i)?.stopped() {
        return Err(Error::new(
            ErrorCode::UnsafeShutdown,
            "supervisor unexpectedly restarted or changed the daemon",
        ));
    }
    j.clean_receipt = Some(receipt);
    j.transition(Phase::CleanStop)?;
    store.save(j)
}
/// A guard never invokes package managers, fetches a release, or repairs an unknown journal.
pub fn guard(i: &InstallationV1) -> Result<()> {
    let root = i.state_dir()?;
    let transactions = root.child("transactions", false)?;
    let Some(j) = read_active(&root, &transactions)? else {
        return Ok(());
    };
    if j.installation_id != i.installation_id {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "journal is for another installation",
        ));
    }
    match j.recovery_action() {
        // The start this journal waits for is the one being guarded, whoever
        // asks for it. Its controller may be gone, and after a power cut the
        // boot that follows must not need it.
        RecoveryAction::HoldCandidateHealth if restores_unchanged(i, &j) && wants_running(&j) => {
            Ok(())
        }
        RecoveryAction::HoldCandidateHealth
            if crate::unix_time().is_ok_and(|now| j.permits_start(&i.current_version, now)) =>
        {
            let worker = j
                .worker_pid
                .zip(j.worker_generation.as_ref())
                .ok_or_else(|| {
                    Error::new(
                        ErrorCode::RecoveryRequired,
                        "missing restoration worker identity",
                    )
                })?;
            if !process::inspect(worker.0)
                .is_ok_and(|live| live.uid == i.owner_uid && live.generation == *worker.1)
            {
                return Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    "restoration worker is no longer the verified process",
                ));
            }
            Ok(())
        }
        RecoveryAction::AllowUnchanged | RecoveryAction::AllowCommitted => Ok(()),
        RecoveryAction::RestoreOldIfPolicyUnchanged => {
            let _lock = root.lock()?;
            if j.operation == Operation::Upgrade && i.current_version != j.old_version {
                return Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    "old installation identity changed before recovery",
                ));
            }
            revalidate_policy(i, &j)?;
            if wants_running(&j) {
                Ok(())
            } else {
                Err(Error::new(
                    ErrorCode::RecoveryRequired,
                    "transaction preserves deliberately stopped state; run explicit recovery/start",
                ))
            }
        }
        _ => Err(Error::new(
            ErrorCode::RecoveryRequired,
            recovery_message(
                i,
                &j,
                format!(
                    "transaction {} at {:?} holds daemon startup",
                    j.transaction_id, j.phase
                ),
            ),
        )),
    }
}
/// Retain the active worker independently of any package/control paths being replaced.
pub fn seal_worker(
    i: &InstallationV1,
    store: &TransactionStore,
    j: &mut JournalV1,
    source: &std::path::Path,
) -> Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let parent = source
        .parent()
        .ok_or_else(|| Error::new(ErrorCode::InvalidInstallation, "worker parent"))?;
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::new(ErrorCode::InvalidInstallation, "worker filename"))?;
    let source_dir = crate::secure_fs::open_dir(parent, i.owner_uid)?;
    let file = source_dir.open(name)?;
    if file.metadata()?.uid() != i.owner_uid || file.metadata()?.mode() & 0o111 == 0 {
        return Err(Error::new(
            ErrorCode::InvalidInstallation,
            "worker must be a trusted executable owned by native authority",
        ));
    }
    let bytes = source_dir.read(name, 256 * 1024 * 1024)?;
    let capsule = store.dir(&j.transaction_id)?.child("capsule", true)?;
    capsule.write("plurx-update-worker", &bytes, 0o500)?;
    j.capsule_sha256 = Some(hex::encode(Sha256::digest(bytes)));
    store.save(j)?;
    Ok(i.paths
        .state
        .join("transactions")
        .join(&j.transaction_id)
        .join("capsule/plurx-update-worker"))
}
pub fn verify_capsule(store: &TransactionStore, j: &JournalV1) -> Result<()> {
    let bytes = store
        .dir(&j.transaction_id)?
        .child("capsule", false)?
        .read("plurx-update-worker", 256 * 1024 * 1024)?;
    if j.capsule_sha256.as_deref() != Some(hex::encode(Sha256::digest(bytes)).as_str()) {
        return Err(Error::new(
            ErrorCode::RecoveryRequired,
            "immutable worker capsule verification failed",
        ));
    }
    Ok(())
}
pub fn reverify_candidate(
    i: &InstallationV1,
    store: &TransactionStore,
    j: &JournalV1,
) -> Result<VerifiedManifest> {
    let dir = store.dir(&j.transaction_id)?;
    let verified = update::verify_manifest(
        &dir.read(update::MANIFEST_NAME, update::MAX_MANIFEST as u64)?,
        &dir.read(update::SIGNATURE_NAME, 64)?,
        &update::production_keys()?,
        i,
        &store.ledger()?,
        crate::unix_time()?,
    )?;
    if j.manifest_digest.as_deref() != Some(verified.digest())
        || j.target_version.as_deref() != Some(&verified.manifest().version)
    {
        return Err(Error::new(
            ErrorCode::UntrustedUpdate,
            "journal candidate differs from independently verified signed metadata",
        ));
    }
    for asset in update::select_cohort(&verified, i)? {
        update::verify_staged(asset, &dir)?;
    }
    Ok(verified)
}

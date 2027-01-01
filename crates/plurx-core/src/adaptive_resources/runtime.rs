//! One node-local custody/accounting owner, composed before startup cleanup.
//!
//! Reconstruction never recreates acquisition handles or physical receipts.
//! The journal remains separate from replicated Store and advisory telemetry.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

use uuid::Uuid;

use super::{
    physical_graph, AdmissionRefusal, Entry, LedgerSnapshot, ReservationBinding, ReservationState,
    ResourceLedger, ResourceVector, State, TaskClaim, MAX_RESERVATIONS,
};
use crate::process::observation::{Metric, ProcessObserver, UnknownReason};
use crate::resource_custody::{
    BootIdentity, CustodyError, CustodyJournal, ObligationRecord, OpenOptions, OwnerIdentity,
    Phase, PlatformDomain, ProcessIdentity, RecoverySnapshot, Role,
};

pub mod application;
mod capacity_observer;
pub(in crate::adaptive_resources) mod finalization_support;
#[cfg(target_os = "linux")]
pub use finalization_support::attempt_root;
#[cfg(unix)]
pub use finalization_support::collector as ordinary_finite_collector;
#[cfg(target_os = "linux")]
mod finite_policy;
#[cfg(not(unix))]
#[path = "runtime/finalization_support/portable_gates.rs"]
pub mod ordinary_finite_collector;
#[cfg(target_os = "linux")]
pub use finite_policy::FinitePolicyServiceDiagnostics;
#[cfg(target_os = "linux")]
pub mod copy_vod;
#[cfg(target_os = "linux")]
pub mod direct_source;
#[cfg(unix)]
mod finite_lifetime;
#[cfg(target_os = "linux")]
pub(crate) mod finite_native;
#[cfg(unix)]
pub mod finite_vod;
mod operations;
#[cfg(target_os = "linux")]
pub(super) use operations::entry_window_closed;
#[cfg(target_os = "linux")]
pub mod planning_probe;
#[cfg(target_os = "linux")]
pub(crate) mod recovery;
#[cfg(unix)]
mod response_memory;
#[cfg(unix)]
pub(super) use operations::bootstrap::retirement::RetainedFiniteClosure;
#[cfg(target_os = "linux")]
pub(super) use operations::copy_close::CopyCancellationClosure;
#[cfg(target_os = "linux")]
pub(super) use operations::direct_source::DirectReadDomainClosure;
#[cfg(target_os = "linux")]
pub(super) use operations::direct_source::DirectSourceClosure;
#[cfg(unix)]
pub(super) use operations::finite_cancel::FiniteCancellationClosure;
#[cfg(unix)]
pub(super) use operations::finite_retirement::FiniteRetirementClosure;
#[cfg(target_os = "linux")]
pub(super) use operations::planning_settlement::PlanningNativeClosure;
#[cfg(target_os = "linux")]
pub(super) use operations::recovered_producer::RecoveredRClosure;
#[cfg(unix)]
pub use operations::source_files::RetainedSourceLease;

/// Bounded, nonblocking diagnostics for original planning ownership. These
/// counts describe live book entries, not physical closure or free capacity.
#[derive(Debug, Default, serde::Serialize)]
pub struct PlanningOwnershipDiagnostics {
    pub metadata_owners: usize,
    pub native_roles_held: usize,
    pub original_tasks_pending: usize,
    pub uncertain_native_owners: usize,
    pub cleanup_requested: usize,
}

/// Journal rows of earlier daemon runs that hold nothing any more but stay
/// unsettled. They are not charged, and [`NodeResourceRuntime::has_unreconciled_custody`]
/// ignores them, but each still takes one of the journal's `active_limit` rows.
/// A journal without a free row refuses new work. It always opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct EndedCustodyDiagnostics {
    pub unsettled: usize,
    /// Encodes and copies that a reboot ended. Unlike `unsettled` they are
    /// unreconciled custody: their files stay on disk and charged as scratch.
    /// They take journal rows too.
    pub rebooted_producers: usize,
    pub active_limit: usize,
}

/// Whether this node found a delegated cgroup root at startup. With one,
/// supported finite producers run inside bounded cgroups; without one they run
/// as ordinary children. Availability does not say that any producer used it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProducerContainmentDiagnostics {
    pub available: bool,
    /// Why startup found no usable root. Set only when `available` is false.
    pub reason: Option<String>,
}

/// Nonclone, nonserde, same-live-operation acquisition capability. Only the
/// retained operation bridge constructs it AFTER exact durable arm commit.
pub(super) struct DurableArm {
    binding: ReservationBinding,
    generation: Uuid,
}
impl DurableArm {
    /// Unit fixtures exercise physical adapter bounds without claiming a journal
    /// commit. Absent from every production build; never recovery evidence.
    #[cfg(test)]
    pub(super) fn adapter_fixture(binding: ReservationBinding, generation: Uuid) -> Self {
        Self {
            binding,
            generation,
        }
    }

    pub(super) fn matches(&self, binding: ReservationBinding, generation: Uuid) -> bool {
        self.binding == binding && self.generation == generation
    }
}

/// Runtime authority is constructed only through core startup's retained daemon
/// lock. Callers can inspect data, but cannot extract its ledger or journal to
/// bypass write-ahead custody. Unsupported physical/recovery backends still
/// prohibit production migration, independently of the private operation book.
pub struct NodeResourceRuntime {
    // The blocking owner also retains the actual daemon lock through queue drain.
    journal: CustodyJournal,
    owner: OwnerIdentity,
    recovered: RecoverySnapshot,
    ledger: ResourceLedger,
    // One node-local serialization boundary for affected owners, including
    // unpublished and closing work. Unbridged families start explicitly
    // unknown on every boot; recovery/serving-map absence cannot clear them.
    affected_owners: super::owner_inventory::OwnerInventory,
    /// Advisory cost summaries only. The journal and ledger never consult
    /// these records for admission, physical closure or refund.
    #[cfg(target_os = "linux")]
    history: Arc<Mutex<crate::resource_history::ResourceHistory>>,
    /// Fixed node-local monotonic evidence, separate from persisted priors.
    #[cfg(target_os = "linux")]
    finite_policy: Mutex<finite_policy::FinitePolicyRegistry>,
    recovered_bindings: BTreeMap<Uuid, ReservationBinding>,
    /// Recovered obligations without a charge, because nothing holds them any
    /// more. The journal keeps them unsettled.
    ended_obligations: BTreeSet<Uuid>,
    quarantined_extinct_copies: BTreeSet<Uuid>,
    // Original restored census custody exists before native imports can open.
    // Only installation of that obligation's runtime placeholder takes it.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Unsupported recovery still retains the same original selectors; only Linux has native adoption consumers."
        )
    )]
    recovered_inventory: Mutex<BTreeMap<Uuid, super::owner_inventory::RuntimeInventoryOwner>>,
    // Reopened native S owners remain under their complete restored holds.
    // Import alone cannot authorize serving or old-owner journal settlement.
    #[cfg(target_os = "linux")]
    recovered_s: Mutex<BTreeMap<Uuid, Arc<recovery::ImportedRetainedS>>>,
    #[cfg(target_os = "linux")]
    recovered_r: Mutex<BTreeMap<Uuid, Arc<recovery::ImportedActiveR>>>,
    #[cfg(target_os = "linux")]
    recovered_r_domains:
        Mutex<BTreeMap<Uuid, crate::resource_custody::recovery::PositivePreviousRootExit>>,
    #[cfg(target_os = "linux")]
    recovered_r_adoptions:
        Mutex<BTreeMap<Uuid, Arc<tokio::sync::Mutex<recovery::RecoveryRAdoption>>>>,
    #[cfg(target_os = "linux")]
    recovered_adoptions: Mutex<BTreeMap<Uuid, Arc<tokio::sync::Mutex<recovery::RecoveryAdoption>>>>,
    #[cfg(target_os = "linux")]
    direct_read_domain: Mutex<Option<Arc<direct_source::DirectReadDomain>>>,
    /// Woken when a closed direct read domain leaves its slot, so a source
    /// that arrived while it was closing can register the next one.
    #[cfg(target_os = "linux")]
    direct_read_domain_vacated: tokio::sync::Notify,
    finalization_support: Mutex<finalization_support::SupportSlot>,
    attempt_support: Mutex<finalization_support::SupportSlot>,
    native_factory_support: Mutex<finalization_support::SupportSlot>,
    #[cfg(target_os = "linux")]
    native_root: Option<finite_native::FiniteNativeRoot>,
    /// Why the startup probe left `native_root` empty.
    #[cfg(target_os = "linux")]
    native_root_refusal: Option<String>,
    capacity_observer: tokio::sync::Mutex<capacity_observer::CapacityObserver>,
    #[cfg(target_os = "linux")]
    mount_namespace_inode: Option<u64>,
    operations: Mutex<operations::Operations>,
    // Immutable actual daemon configuration, not a path authorized by audit JSON.
    rendition_root: Option<PathBuf>,
    #[cfg(target_os = "linux")]
    rendition_root_is_canonical: bool,
}

impl NodeResourceRuntime {
    /// Blocking startup composition. There is deliberately no empty fallback on
    /// open or reconstruction failure, and no retry as FirstInstallation.
    pub fn open(options: OpenOptions) -> Result<Self, RuntimeOpenError> {
        Self::open_for_rendition_root(options, None)
    }

    fn open_for_rendition_root(
        options: OpenOptions,
        rendition_root: Option<PathBuf>,
    ) -> Result<Self, RuntimeOpenError> {
        #[cfg(target_os = "linux")]
        let rendition_root_is_canonical = rendition_root
            .as_deref()
            .is_some_and(recovery::canonical_quarantine_root);
        #[cfg(target_os = "linux")]
        let history_directory = options.data_dir.clone();
        let owner = options.owner.clone();
        let (journal, recovered) = CustodyJournal::open(options)?;
        #[cfg(target_os = "linux")]
        let history = {
            let unix_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
                .unwrap_or(0);
            // The journal-restored installation identity persists across daemon
            // restarts; a fresh daemon owner UUID would discard every prior.
            Arc::new(Mutex::new(crate::resource_history::ResourceHistory::open(
                &history_directory,
                recovered.installation_id,
                unix_ms,
            )))
        };
        // Start with unknown physical capacity and the validated journal. An
        // old active producer leaves admission accounting only by the exact
        // extinct-copy proof, under the canonical scratch fence, or because the
        // host has rebooted since (`ended_processes`).
        #[cfg(target_os = "linux")]
        let quarantined_extinct_copies: BTreeSet<_> = recovered
            .obligations
            .iter()
            .filter(|record| extinct_copy_admission_charge(record).is_some())
            .map(|record| record.obligation_id)
            .filter(|id| {
                extinct_copy_matches_root(
                    &journal,
                    rendition_root
                        .as_deref()
                        .filter(|_| rendition_root_is_canonical),
                    *id,
                )
            })
            .collect();
        #[cfg(not(target_os = "linux"))]
        let quarantined_extinct_copies = BTreeSet::new();
        #[cfg(target_os = "linux")]
        let ended_obligations = journal.ended_obligations().clone();
        #[cfg(not(target_os = "linux"))]
        let ended_obligations = BTreeSet::new();
        if !ended_obligations.is_empty() {
            tracing::warn!(
                target: "plurxd::resource_runtime",
                ended_unsettled = ended_obligations.len(),
                recovered = recovered.obligations.len(),
                active_limit = crate::resource_custody::ACTIVE_OBLIGATION_LIMIT,
                "ended work of earlier runs is not charged, but still takes journal rows; new work is refused when none is free"
            );
        }
        #[cfg(target_os = "linux")]
        if !journal.rebooted_producers().is_empty() {
            tracing::warn!(
                target: "plurxd::resource_runtime",
                rebooted_producers = journal.rebooted_producers().len(),
                recovered = recovered.obligations.len(),
                active_limit = crate::resource_custody::ACTIVE_OBLIGATION_LIMIT,
                "encodes or copies that a reboot ended refuse no new producer, but their files stay on disk and charged as scratch, and each takes a journal row"
            );
        }
        let (ledger, recovered_bindings) = restore_accounting_after_exits(
            0,
            Metric::Unknown(UnknownReason::InsufficientEvidence),
            &recovered,
            |id| quarantined_extinct_copies.contains(&id),
            &ended_obligations,
            #[cfg(target_os = "linux")]
            journal.rebooted_producers(),
            #[cfg(not(target_os = "linux"))]
            &BTreeSet::new(),
        )?;
        let affected_owners = super::owner_inventory::OwnerInventory::new();
        let recovered_inventory = affected_owners
            .with_runtime_mutation(|inventory| {
                let mut restored = BTreeMap::new();
                for (&obligation, &binding) in &recovered_bindings {
                    if ended_obligations.contains(&obligation) {
                        continue;
                    }
                    // Recovery does not reconstruct an executable typed owner.
                    // Keep unsupported inventories unknown, including entries
                    // beyond the bounded census's original-owner slots.
                    let owner = inventory.register_selected_runtime(
                        binding,
                        None,
                        super::owner_inventory::OwnerPhase::UnknownHeld,
                    )?;
                    restored.insert(obligation, owner);
                }
                Ok::<_, super::owner_inventory::InventoryError>(restored)
            })
            .map_err(|_| AdmissionRefusal::Unavailable)?
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        Ok(Self {
            journal,
            owner,
            recovered,
            ledger,
            affected_owners,
            #[cfg(target_os = "linux")]
            history,
            #[cfg(target_os = "linux")]
            finite_policy: Mutex::new(finite_policy::FinitePolicyRegistry::default()),
            recovered_bindings,
            ended_obligations,
            quarantined_extinct_copies,
            recovered_inventory: Mutex::new(recovered_inventory),
            #[cfg(target_os = "linux")]
            recovered_s: Mutex::new(BTreeMap::new()),
            #[cfg(target_os = "linux")]
            recovered_r: Mutex::new(BTreeMap::new()),
            #[cfg(target_os = "linux")]
            recovered_r_domains: Mutex::new(BTreeMap::new()),
            #[cfg(target_os = "linux")]
            recovered_r_adoptions: Mutex::new(BTreeMap::new()),
            #[cfg(target_os = "linux")]
            recovered_adoptions: Mutex::new(BTreeMap::new()),
            #[cfg(target_os = "linux")]
            direct_read_domain: Mutex::new(None),
            #[cfg(target_os = "linux")]
            direct_read_domain_vacated: tokio::sync::Notify::new(),
            finalization_support: Mutex::new(finalization_support::SupportSlot::new()),
            attempt_support: Mutex::new(finalization_support::SupportSlot::new()),
            native_factory_support: Mutex::new(finalization_support::SupportSlot::new()),
            #[cfg(target_os = "linux")]
            native_root: None,
            #[cfg(target_os = "linux")]
            native_root_refusal: None,
            capacity_observer: tokio::sync::Mutex::new(capacity_observer::CapacityObserver::new()),
            #[cfg(target_os = "linux")]
            mount_namespace_inode: {
                use std::os::unix::fs::MetadataExt;
                std::fs::metadata("/proc/self/ns/mnt")
                    .ok()
                    .map(|metadata| metadata.ino())
            },
            operations: Mutex::new(operations::Operations::default()),
            rendition_root,
            #[cfg(target_os = "linux")]
            rendition_root_is_canonical,
        })
    }

    /// Original census shared by entry and physical/application close adapters.
    /// No adapter coverage is inferred from an empty book or restored ledger.
    pub fn affected_owner_inventory(&self) -> &super::owner_inventory::OwnerInventory {
        &self.affected_owners
    }

    /// Bind the real configured output root before this runtime is shared.
    /// This does not open/create/adopt the directory or authorize uncharged IO.
    pub fn open_with_rendition_root(
        options: OpenOptions,
        root: PathBuf,
    ) -> Result<Self, RuntimeOpenError> {
        let runtime = Self::open_for_rendition_root(options, Some(root))?;
        #[cfg(target_os = "linux")]
        {
            runtime
                .begin_recovered_s_imports(Instant::now() + std::time::Duration::from_secs(30))?;
            runtime
                .begin_recovered_r_imports(Instant::now() + std::time::Duration::from_secs(30))?;
        }
        Ok(runtime)
    }

    pub fn accounting(&self) -> Result<LedgerSnapshot, AdmissionRefusal> {
        self.ledger.snapshot()
    }

    /// Report accounting and the number of current unknown holds backed by the
    /// original extinct-copy proof and the canonical output quarantine.
    /// The count is taken under the same lock as the ordinary accounting.
    pub fn accounting_with_quarantined_extinct_copies(
        &self,
    ) -> Result<(LedgerSnapshot, usize), AdmissionRefusal> {
        let state = self
            .ledger
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        let quarantined = quarantined_extinct_copy_count(
            &state,
            &self.recovered,
            &self.recovered_bindings,
            |id| self.quarantined_extinct_copies.contains(&id),
        );
        Ok((self.ledger.snapshot_locked(&state), quarantined))
    }

    /// Advisory owner counts only. A busy or oversized book is unavailable,
    /// never an empty inventory or evidence authorizing admission/refund.
    pub fn planning_ownership_diagnostics(&self) -> Option<PlanningOwnershipDiagnostics> {
        #[cfg(target_os = "linux")]
        {
            self.read_planning_ownership_diagnostics()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// A nonblocking advisory read cannot grant capacity or delay admission.
    pub fn history_diagnostics(&self) -> Option<crate::resource_history::HistoryDiagnostics> {
        #[cfg(target_os = "linux")]
        {
            self.history
                .try_lock()
                .ok()
                .map(|history| history.diagnostics(Instant::now()))
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// Complete cleanup-only diagnostic data, not launch, fencing or refund
    /// capabilities. In particular, persisted Prepared is not live Reserved.
    pub fn recovery(&self) -> &RecoverySnapshot {
        &self.recovered
    }

    pub fn owner(&self) -> &OwnerIdentity {
        &self.owner
    }

    /// Whether an earlier instance left custody that something may still hold.
    pub fn has_recovered_obligations(&self) -> bool {
        self.recovered_bindings
            .keys()
            .any(|id| !self.ended_obligations.contains(id))
    }

    pub fn ended_custody(&self) -> EndedCustodyDiagnostics {
        EndedCustodyDiagnostics {
            unsettled: self.ended_obligations.len(),
            #[cfg(target_os = "linux")]
            rebooted_producers: self.journal.rebooted_producers().len(),
            #[cfg(not(target_os = "linux"))]
            rebooted_producers: 0,
            active_limit: crate::resource_custody::ACTIVE_OBLIGATION_LIMIT,
        }
    }

    /// `None` until startup has probed for a root, and where none is supported.
    pub fn producer_containment(&self) -> Option<ProducerContainmentDiagnostics> {
        #[cfg(target_os = "linux")]
        {
            let available = self.native_root.is_some();
            (available || self.native_root_refusal.is_some()).then(|| {
                ProducerContainmentDiagnostics {
                    available,
                    reason: self.native_root_refusal.clone(),
                }
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// Only Linux can prove that every process of an earlier instance ended.
    #[cfg(not(target_os = "linux"))]
    pub fn previous_instance_settled(&self, _instance: uuid::Uuid) -> bool {
        false
    }

    #[cfg(not(target_os = "linux"))]
    pub fn has_unreconciled_custody(&self) -> bool {
        if self.ledger.finalization_support_present() {
            return true;
        }
        self.has_recovered_obligations()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn has_unreconciled_custody_outside_rolling_copy_quarantine(&self) -> bool {
        self.has_unreconciled_custody()
    }

    /// Complete only the supported exact recovery operations before ordinary
    /// cleanup/serving. Unknown old domains remain fully held and charged;
    /// [`Self::finish_daemon_startup`] decides whether an error stops startup.
    pub async fn reconcile_startup_recovery(&self) -> Result<(), RuntimeOpenError> {
        #[cfg(target_os = "linux")]
        {
            // Every phase runs even when an earlier one failed for some job;
            // a later phase skips only the jobs that are not ready for it.
            let window = || Instant::now() + std::time::Duration::from_secs(30);
            let results = [
                self.reconcile_recovered_s_imports(window()).await,
                self.dispose_cleanup_only_recovered_s(window()).await,
                self.reconcile_recovered_r_imports(window()).await,
                self.cleanup_recovered_r_outputs(window()).await,
            ];
            if let Some(error) = results.into_iter().find_map(Result::err) {
                return Err(error);
            }
        }
        Ok(())
    }

    /// The daemon's startup step after open: reconcile every supported exact
    /// recovery. A recovered job that stays unreconciled never stops the
    /// daemon: its obligation keeps its ledger charge (admission cannot reuse
    /// that capacity; after a reboot it is the files alone), its paths stay
    /// excluded from every sweeper through [`Self::protects_output_path`], and
    /// startup scratch cleanup leaves the paths it holds in place
    /// ([`Self::held_recovered_paths`]). Only that
    /// job's own resources are withheld; everything else serves. Errors that
    /// mean the journal itself cannot be trusted still fail startup. The daemon
    /// and the restart tests both call exactly this.
    pub async fn finish_daemon_startup(&self) -> Result<(), RuntimeOpenError> {
        if let Err(error) = self.reconcile_startup_recovery().await {
            if !self.serves_despite(&error) {
                return Err(error);
            }
            tracing::warn!(
                target: "plurxd::resource_runtime",
                %error,
                "a recovered job's custody stays held and charged; serving continues"
            );
        }
        if self.has_unreconciled_custody() {
            tracing::warn!(
                target: "plurxd::resource_runtime",
                "serving with unreconciled recovered job custody held and charged"
            );
        }
        Ok(())
    }

    /// Whether only recovered jobs suffer from this reconciliation failure. An
    /// ended row counts as recovered here: that nothing holds it any more is no
    /// reason to refuse to start.
    fn serves_despite(&self, error: &RuntimeOpenError) -> bool {
        !self.recovered_bindings.is_empty() && error.can_retain_custody()
    }

    pub fn protected_paths(&self) -> impl Iterator<Item = &Path> {
        self.recovered.protected_paths.iter().map(|p| p.as_path())
    }

    /// Blocking final-owner shutdown, not request cancellation or settlement.
    /// Charges remain durable; joining the DB owner grants no physical refund.
    pub fn drain(self) -> Result<(), CustodyError> {
        if self
            .ledger
            .inner
            .lock()
            .map_or(true, |state| state.any_support())
        {
            return Err(CustodyError {
                kind: crate::resource_custody::ErrorKind::Conflict,
                operation_id: None,
                obligations: Vec::new(),
                certainty: crate::resource_custody::CommitCertainty::NotStarted,
                message: "finalization support still owns original runtime custody",
            });
        }
        self.journal.drain()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeOpenError {
    #[error("{0}")]
    Custody(#[from] CustodyError),
    #[error("resource custody accounting reconstruction unavailable")]
    Accounting(AdmissionRefusal),
}

impl RuntimeOpenError {
    /// A failure of one recovered job's reconciliation, which leaves that
    /// job's custody durably held and charged, as opposed to a journal or
    /// storage failure that makes every charge untrustworthy.
    fn can_retain_custody(&self) -> bool {
        use crate::resource_custody::ErrorKind;

        match self {
            Self::Accounting(_) => true,
            Self::Custody(error) => matches!(
                error.kind,
                ErrorKind::Conflict
                    | ErrorKind::ProducerBusy
                    | ErrorKind::QueueFull
                    | ErrorKind::Deadline
                    | ErrorKind::IdentityMismatch
            ),
        }
    }
}

impl From<AdmissionRefusal> for RuntimeOpenError {
    fn from(refusal: AdmissionRefusal) -> Self {
        Self::Accounting(refusal)
    }
}

/// Actual process instance is shared with GraphIdentity. Native process and boot
/// observations remain diagnostic: missing continuity is never replaced by a
/// random host identity, configured node ID or sampled wall clock.
pub(crate) fn daemon_owner(node_id: String, cluster_id: String) -> OwnerIdentity {
    let (owner_id, boot) = physical_graph::daemon_identity();
    #[cfg(target_os = "linux")]
    let pid_namespace = crate::resource_custody::recovery::current_pid_namespace_token();
    #[cfg(not(target_os = "linux"))]
    let pid_namespace: Option<String> = None;
    #[cfg(target_os = "linux")]
    let continuity_provider = pid_namespace
        .as_ref()
        .map(|_| crate::resource_custody::recovery::PID_NAMESPACE_PROVIDER.to_owned());
    #[cfg(not(target_os = "linux"))]
    let continuity_provider: Option<String> = None;
    let creation_marker = match ProcessObserver::new(std::process::id())
        .snapshot(Instant::now())
        .counters
    {
        Metric::Known(counters) => Some(counters.identity.start_marker),
        Metric::Unknown(_) => None,
    };
    let os_boot = match boot {
        Metric::Known(value) => BootIdentity::Known {
            value,
            provider: match std::env::consts::OS {
                "linux" => "linux_kernel_boot_id",
                "macos" => "macos_kernel_bootsessionuuid",
                _ => "unsupported",
            }
            .into(),
            version: 1,
        },
        Metric::Unknown(_) => BootIdentity::Unknown {
            reason: "native boot observation unavailable".into(),
        },
    };
    OwnerIdentity {
        owner_id,
        node_id,
        cluster_id,
        os_boot,
        daemon_process: ProcessIdentity {
            version: 1,
            pid: std::process::id(),
            creation_marker,
            // This scopes the marker's interpretation; it is NOT a positively
            // identified host or namespace continuity provider.
            domain: "local_process_observation_v1".into(),
        },
        platform_domain: PlatformDomain {
            version: 1,
            platform: std::env::consts::OS.into(),
            host_identity: None,
            namespace: pid_namespace,
            continuity_provider,
        },
    }
}

fn role_key(role: Role) -> u8 {
    match role {
        Role::Video => 0,
        Role::Audio => 1,
        Role::Companion => 2,
    }
}

/// Runs after complete journal validation, before publishing the runtime. Fresh
/// local bindings replace disk IDs as accounting identity. No ResourceReservation,
/// RetainedRole, CleanupAuthority or graph acquisition capability is returned.
#[cfg(test)]
fn restore_accounting(
    epoch: u64,
    cap: Metric<ResourceVector>,
    recovered: &RecoverySnapshot,
) -> Result<(ResourceLedger, BTreeMap<Uuid, ReservationBinding>), AdmissionRefusal> {
    restore_accounting_with_extinct_copies(epoch, cap, recovered, |_| false)
}

#[cfg(target_os = "linux")]
fn extinct_copy_matches_root(
    journal: &CustodyJournal,
    root: Option<&Path>,
    obligation: Uuid,
) -> bool {
    root.is_some_and(|root| {
        journal
            .extinct_copy_admission_path(obligation)
            .is_some_and(|path| path.parent() == Some(root))
    })
}

fn extinct_copy_admission_charge(record: &ObligationRecord) -> Option<ResourceVector> {
    crate::resource_custody::extinct_rolling_copy_capacity(record.resources).filter(|_| {
        record.trial_group_id.is_none()
            && record.memory_claim == super::MemoryClaim::UnknownProducerPeak
            && matches!(
                record.phase,
                Phase::AcquisitionPossible | Phase::Sealed | Phase::UnknownHeld
            )
    })
}

fn quarantined_extinct_copy_count(
    state: &State,
    recovered: &RecoverySnapshot,
    bindings: &BTreeMap<Uuid, ReservationBinding>,
    is_extinct_copy: impl Fn(Uuid) -> bool,
) -> usize {
    if state.invalid || state.native_overage_fenced {
        return 0;
    }
    recovered
        .obligations
        .iter()
        .filter(|record| {
            let id = record.obligation_id;
            if !is_extinct_copy(id) {
                return false;
            }
            let Some(charge) = extinct_copy_admission_charge(record) else {
                return false;
            };
            bindings.get(&id).is_some_and(|binding| {
                state
                    .entries
                    .get(&binding.reservation)
                    .is_some_and(|entry| {
                        entry.binding == *binding
                            && entry.durable == Some(id)
                            && entry.state == ReservationState::UnknownHeld
                            && entry.custody.is_none()
                            && entry.family_role.is_none()
                            && entry.resources == charge
                            && matches!(
                                entry.memory_claim,
                                super::MemoryClaim::KnownBounded {
                                    active_producer: false
                                }
                            )
                            && entry.task_claim == TaskClaim::NoProducer
                    })
            })
        })
        .count()
}

#[cfg(test)]
fn restore_accounting_with_extinct_copies(
    epoch: u64,
    cap: Metric<ResourceVector>,
    recovered: &RecoverySnapshot,
    is_extinct_copy: impl Fn(Uuid) -> bool,
) -> Result<(ResourceLedger, BTreeMap<Uuid, ReservationBinding>), AdmissionRefusal> {
    restore_accounting_after_exits(
        epoch,
        cap,
        recovered,
        is_extinct_copy,
        &BTreeSet::new(),
        &BTreeSet::new(),
    )
}

/// An `ended` obligation gets a binding but no entry, exactly as if it had
/// been refunded: whatever asks for its charge finds none. A `rebooted`
/// producer keeps an entry for its files alone.
fn restore_accounting_after_exits(
    epoch: u64,
    cap: Metric<ResourceVector>,
    recovered: &RecoverySnapshot,
    is_extinct_copy: impl Fn(Uuid) -> bool,
    ended: &BTreeSet<Uuid>,
    rebooted: &BTreeSet<Uuid>,
) -> Result<(ResourceLedger, BTreeMap<Uuid, ReservationBinding>), AdmissionRefusal> {
    let invalid = AdmissionRefusal::Unavailable;
    if recovered.journal_id.is_nil()
        || recovered.installation_id.is_nil()
        || recovered.obligations.len() > MAX_RESERVATIONS
    {
        return Err(invalid);
    }
    let mut total = ResourceVector::default();
    let mut ids = BTreeSet::new();
    let mut graphs = BTreeSet::new();
    let mut trials = BTreeSet::new();
    let mut edges = BTreeSet::new();
    let mut referenced = BTreeSet::new();
    let mut roles = BTreeMap::new();
    for record in &recovered.obligations {
        if !record.cleanup_only
            || record.phase == Phase::Settled
            || record.obligation_id.is_nil()
            || record.graph_id.is_nil()
            || record.owner_id.is_nil()
            || !ids.insert(record.obligation_id)
            || !graphs.insert(record.graph_id)
        {
            return Err(invalid);
        }
        total = total.checked_add(record.resources).ok_or(invalid)?;
        if let Some(trial) = record.trial_group_id {
            if trial.is_nil() {
                return Err(invalid);
            }
            trials.insert(trial);
        }
    }
    let declared_trials: BTreeSet<_> = recovered.trial_groups.iter().copied().collect();
    if total != recovered.total
        || trials != declared_trials
        || declared_trials.len() != recovered.trial_groups.len()
        || trials.len() > 1
    {
        return Err(invalid);
    }
    if !recovered.family_authority.matches(&recovered.families) {
        return Err(invalid);
    }
    // The journal validated every family row before projecting one role per
    // active obligation. Full family IDs remain durable in family_roles.
    for edge in &recovered.families {
        if edge.family_id.is_nil()
            || !ids.contains(&edge.obligation_id)
            || !edges.insert((edge.family_id, role_key(edge.role)))
        {
            return Err(invalid);
        }
        if roles
            .insert(edge.obligation_id, edge.role)
            .is_some_and(|existing| existing != edge.role)
        {
            return Err(invalid);
        }
        referenced.insert(edge.obligation_id);
    }
    let mut asset_ids = BTreeSet::new();
    let mut assets = BTreeSet::new();
    for asset in &recovered.retained_assets {
        if !ids.contains(&asset.obligation_id)
            || referenced.contains(&asset.obligation_id)
            || !asset_ids.insert(asset.obligation_id)
            || !assets.insert(asset.custody.asset_id())
            || asset.custody.target_obligation_id().uuid() != asset.obligation_id
        {
            return Err(invalid);
        }
        let record = recovered
            .obligations
            .iter()
            .find(|r| r.obligation_id == asset.obligation_id)
            .ok_or(invalid)?;
        let crate::resource_custody::ObligationInventory::TypedV2 { manifest, .. } =
            &record.inventory
        else {
            return Err(invalid);
        };
        use crate::resource_custody::codec_v2::{self as v2, RetainedAssetsDocument};
        match &asset.custody {
            RetainedAssetsDocument::V1(custody) => {
                v2::validate_retained_assets(manifest, custody).map_err(|_| invalid)?;
                v2::validate_retained_resources(manifest, record.resources).map_err(|_| invalid)?;
            }
            RetainedAssetsDocument::V2(custody) => {
                // CustodyJournal::open already replayed the original producer
                // fold and matched the full inventory to this compact ref.
                v2::validate_retained_assets_v2(manifest, custody).map_err(|_| invalid)?;
            }
        }
    }
    referenced.extend(asset_ids);
    if referenced != ids {
        return Err(invalid);
    }

    let ledger = ResourceLedger::new(epoch, cap)?;
    let mut bindings = BTreeMap::new();
    // No I/O/await or OS query occurs under this short private accounting lock.
    // The ledger is not visible until the complete reconstruction succeeds.
    {
        let mut state = ledger.inner.lock().map_err(|_| invalid)?;
        let mut trial_members = BTreeSet::new();
        let mut effective_total = ResourceVector::default();
        for record in &recovered.obligations {
            let mut resources = record.resources;
            let mut memory_claim = record.memory_claim;
            if let Some(charge) = extinct_copy_admission_charge(record)
                .filter(|_| is_extinct_copy(record.obligation_id))
            {
                // The old process has exited. Its scratch, memory and handles
                // stay charged while the original output remains protected.
                resources = charge;
                memory_claim = super::MemoryClaim::KnownBounded {
                    active_producer: false,
                };
            } else if rebooted.contains(&record.obligation_id) {
                // The host has rebooted since. Only the files are left.
                resources = crate::resource_custody::rebooted_producer_capacity(resources);
                memory_claim = super::MemoryClaim::KnownBounded {
                    active_producer: false,
                };
            }
            let id = state.next_reservation;
            state.next_reservation = id.checked_add(1).ok_or(invalid)?;
            let binding = ReservationBinding {
                ledger: ledger.id,
                reservation: id,
                // This is the fresh process-local ledger generation. Keep the
                // prior allocation epoch in the durable journal record; the
                // new ledger identity already makes old capabilities stale.
                allocation_epoch: epoch,
            };
            bindings.insert(record.obligation_id, binding);
            if ended.contains(&record.obligation_id) {
                continue;
            }
            effective_total = effective_total.checked_add(resources).ok_or(invalid)?;
            state.entries.insert(
                id,
                Entry {
                    binding,
                    // Full multi-family edges remain in the journal; this
                    // process only holds their validated role projection.
                    // No single live family is allowed to adopt old custody.
                    family_role: None,
                    resources,
                    memory_claim,
                    // Contained ceilings are not persisted, so a restored
                    // root never proves its task bound and stays serialized.
                    task_claim: TaskClaim::from_processes(resources.processes),
                    contained: None,
                    state: ReservationState::UnknownHeld,
                    custody: None,
                    durable: Some(record.obligation_id),
                },
            );
            if record.trial_group_id.is_some() {
                trial_members.insert(id);
            }
        }
        state.used = effective_total;
        // Conflicting restored producer claims keep complete custody and
        // accounting. `memory_claims_fit` refuses every new expansion while
        // they conflict, and only until reconciliation settles them.
        state.trial = (!trial_members.is_empty()).then_some(trial_members);
    }
    Ok((ledger, bindings))
}

#[cfg(test)]
mod tests;

//! Node-local atomic resource accounting with explicit unknown producer peaks.
//! Numeric memory is only the known allocation component for an unknown claim.
//! This is separate from the legacy software thread-service budget (whose idle-pool exception is
//! preserved separately). Unknown evidence never grants an expansion.
//!
//! Assessment is advisory; reservation rechecks the epoch and every dimension
//! under one short lock. No lock crosses I/O or await. Post-spawn Drop retains
//! accounting; only the actual cleanup owner may present a non-wire receipt.

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        reason = "Fixture assertions intentionally fail tests; production adaptive resource code is checked separately with strict Clippy."
    )
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use crate::process::observation::{Metric, UnknownReason};

mod capacity;
mod finalization_support;
pub use capacity::ResourceCapacity;
pub use finalization_support::{FinalizationSupportPhase, FinalizationSupportSnapshot};
mod memory_claim;
pub(crate) use memory_claim::MemoryClaim;
mod task_claim;
pub(crate) use task_claim::{ContainedProducerBound, TaskClaim};
mod history_mix;
pub mod owner_inventory;

pub mod physical_graph;
mod retained;
pub mod runtime;
mod successor;

static NEXT_LEDGER: AtomicU64 = AtomicU64::new(1);
const MAX_RESERVATIONS: usize = 1024;
const MAX_FAMILY_ROLES: usize = 3;
const MAX_OVERLAP_FAMILIES: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ResourceVector {
    pub cpu_ns_per_second: u64,
    pub peak_memory_bytes: u64,
    pub handles: u64,
    pub processes: u64,
    pub hardware_slots: u64,
    pub tuner_slots: u64,
    pub scratch_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceDimension {
    Cpu,
    Memory,
    Handles,
    Processes,
    KernelTasks,
    Hardware,
    Tuner,
    Scratch,
}

impl ResourceVector {
    pub fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            cpu_ns_per_second: self
                .cpu_ns_per_second
                .checked_add(other.cpu_ns_per_second)?,
            peak_memory_bytes: self
                .peak_memory_bytes
                .checked_add(other.peak_memory_bytes)?,
            handles: self.handles.checked_add(other.handles)?,
            processes: self.processes.checked_add(other.processes)?,
            hardware_slots: self.hardware_slots.checked_add(other.hardware_slots)?,
            tuner_slots: self.tuner_slots.checked_add(other.tuner_slots)?,
            scratch_bytes: self.scratch_bytes.checked_add(other.scratch_bytes)?,
        })
    }

    pub(crate) fn checked_sub(self, other: Self) -> Option<Self> {
        Some(Self {
            cpu_ns_per_second: self
                .cpu_ns_per_second
                .checked_sub(other.cpu_ns_per_second)?,
            peak_memory_bytes: self
                .peak_memory_bytes
                .checked_sub(other.peak_memory_bytes)?,
            handles: self.handles.checked_sub(other.handles)?,
            processes: self.processes.checked_sub(other.processes)?,
            hardware_slots: self.hardware_slots.checked_sub(other.hardware_slots)?,
            tuner_slots: self.tuner_slots.checked_sub(other.tuner_slots)?,
            scratch_bytes: self.scratch_bytes.checked_sub(other.scratch_bytes)?,
        })
    }

    fn positive_delta(self, previous: Self) -> Self {
        Self {
            cpu_ns_per_second: self
                .cpu_ns_per_second
                .saturating_sub(previous.cpu_ns_per_second),
            peak_memory_bytes: self
                .peak_memory_bytes
                .saturating_sub(previous.peak_memory_bytes),
            handles: self.handles.saturating_sub(previous.handles),
            processes: self.processes.saturating_sub(previous.processes),
            hardware_slots: self.hardware_slots.saturating_sub(previous.hardware_slots),
            tuner_slots: self.tuner_slots.saturating_sub(previous.tuner_slots),
            scratch_bytes: self.scratch_bytes.saturating_sub(previous.scratch_bytes),
        }
    }

    fn componentwise_max(self, other: Self) -> Self {
        Self {
            cpu_ns_per_second: self.cpu_ns_per_second.max(other.cpu_ns_per_second),
            peak_memory_bytes: self.peak_memory_bytes.max(other.peak_memory_bytes),
            handles: self.handles.max(other.handles),
            processes: self.processes.max(other.processes),
            hardware_slots: self.hardware_slots.max(other.hardware_slots),
            tuner_slots: self.tuner_slots.max(other.tuner_slots),
            scratch_bytes: self.scratch_bytes.max(other.scratch_bytes),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WorkloadDemand {
    /// Complete conservative resource bounds, not sampled RSS mistaken for a
    /// memory upper bound. A missing bound is Unknown, never a zero-cost role.
    pub resources: Metric<ResourceVector>,
    pub limit_epoch: u64,
    pub trial: bool,
}

/// Ledger-minted family identity. A successor uses a distinct identity; sharing
/// a role requires borrowing the actual retained reservation, not an integer
/// supplied over the wire. This identity carries no executable authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FamilyIdentity {
    ledger: u64,
    family: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FamilyRole {
    Video,
    Audio,
    Companion,
}

pub struct FamilyRoleDemand<'a> {
    pub role: FamilyRole,
    pub demand: WorkloadDemand,
    /// A retained physical role is checked against this ledger under its lock.
    /// It is counted once even if shared by both requested families.
    pub retained: Option<RetainedRole<'a>>,
}

/// Borrowed identity of an actual reservation owner, including a graph that
/// consumed the original reservation. This grants neither acquisition nor
/// release authority. The accounting transaction still verifies the live entry.
#[derive(Clone, Copy)]
pub struct RetainedRole<'a> {
    binding: ReservationBinding,
    owner: std::marker::PhantomData<&'a ()>,
}

/// Complete requested role set, not only the missing roles. At most three
/// distinct roles per family; no retained reservation is stolen or rebound.
pub struct FamilyDemand<'a> {
    pub identity: FamilyIdentity,
    pub roles: &'a [FamilyRoleDemand<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionRefusal {
    InsufficientEvidence,
    StaleEpoch,
    HardLimit(ResourceDimension),
    TrialAlreadyHeld,
    LedgerFull,
    ArithmeticOverflow,
    IdentityExhausted,
    UnknownReservation,
    InvalidTransition,
    ReceiptMismatch,
    InvalidBundle,
    Unavailable,
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct AdmissionAssessment {
    pub limit_epoch: u64,
    pub used: ResourceVector,
    pub refusal: Option<AdmissionRefusal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationState {
    Reserved,
    SpawnPossible,
    Reaping,
    UnknownHeld,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReservationBinding {
    ledger: u64,
    reservation: u64,
    allocation_epoch: u64,
}

/// Not serializable, clonable, or constructible by a remote request. Actual
/// process/non-process cleanup integration must mint this inside the core only
/// after closing the entire bound graph; PID leader waits cannot mint it.
/// There is deliberately no public "trust me, reaped" constructor.
#[derive(Debug)]
pub struct PhysicalCloseReceipt {
    binding: ReservationBinding,
    #[cfg(target_os = "linux")]
    _recovered_r: Option<Box<runtime::RecoveredRClosure>>,
}

impl PhysicalCloseReceipt {
    /// M has no native objects. Its original alias fence proves that the
    /// charged metadata and coordinator owners were destroyed; the runtime
    /// separately checks the exact M graph has no native acquisition.
    #[cfg(target_os = "linux")]
    fn from_planning_metadata(closure: runtime::planning_probe::FixedMetadataClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            _recovered_r: None,
        }
    }
    /// Consumes either both joined original planning closures, or the original
    /// sealed no-task graph witness after its SourceCell positively closed or
    /// proved no acquisition. P's settlement path checks the same seven facts
    /// and M survivor bound before constructing this receipt.
    #[cfg(target_os = "linux")]
    fn from_planning_native(closure: runtime::PlanningNativeClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            _recovered_r: None,
        }
    }
    /// Consumes the original fixed copy root/parser, source and scratch
    /// closures. A parser result or journal DTO cannot construct this.
    #[cfg(target_os = "linux")]
    fn from_copy_cancel(closure: runtime::CopyCancellationClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            _recovered_r: None,
        }
    }
    /// Consumes an original registered direct SourceCell close, after every
    /// escaped body/chunk owner has drained. No DTO can construct this proof.
    #[cfg(target_os = "linux")]
    fn from_direct_source(closure: runtime::DirectSourceClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            _recovered_r: None,
        }
    }
    #[cfg(target_os = "linux")]
    fn from_direct_read_domain(closure: runtime::DirectReadDomainClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            _recovered_r: None,
        }
    }
    /// Only the same live runtime's original no-writer root, source and
    /// producer-output native closures can construct a cancellation receipt.
    #[cfg(unix)]
    fn from_finite_cancel(closure: runtime::FiniteCancellationClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            #[cfg(target_os = "linux")]
            _recovered_r: None,
        }
    }
    /// Consumes the original native retained-output closure. Audit heads and
    /// serialized terminal states cannot construct this physical capability.
    #[cfg(unix)]
    fn from_retained_finite(closure: runtime::RetainedFiniteClosure) -> Self {
        Self {
            binding: closure.into_binding(),
            #[cfg(target_os = "linux")]
            _recovered_r: None,
        }
    }
    /// Consumes actual recovered producer scratch closure together with the
    /// private exact old-domain exit owner; no journal DTO can mint this.
    #[cfg(target_os = "linux")]
    fn from_recovered_r(closure: runtime::RecoveredRClosure) -> Self {
        Self {
            binding: closure.binding(),
            _recovered_r: Some(Box::new(closure)),
        }
    }

    /// Read-only core seam for committing a matching durable settlement.
    /// The binding is not a close proof, mint, wire token or refund authority.
    pub(crate) fn custody_binding(&self) -> ReservationBinding {
        self.binding
    }
}

/// Nonclone live retirement capability. Minting requires actual producer
/// closure AND transfer of every retained native owner to the selected target.
/// Journal audit records and successful waits alone cannot construct this.
/// The private finite adapter supplies this only after original process/source
/// closure and staging the same native output owners under the full R charge.
#[derive(Debug)]
pub(crate) struct PhysicalRetirementReceipt {
    source: ReservationBinding,
    target: ReservationBinding,
}
impl PhysicalRetirementReceipt {
    #[cfg(unix)]
    fn from_finite_vod(closure: runtime::FiniteRetirementClosure) -> Self {
        let (source, target) = closure.into_bindings();
        Self { source, target }
    }
    /// Accounting/journal fixtures only, never native acceptance evidence.
    #[cfg(test)]
    pub(crate) fn adapter_fixture(source: ReservationBinding, target: ReservationBinding) -> Self {
        Self { source, target }
    }
    pub(crate) fn source_binding(&self) -> ReservationBinding {
        self.source
    }
    pub(crate) fn target_binding(&self) -> ReservationBinding {
        self.target
    }
}

/// Failed close returns the ORIGINAL nonclone proof to its cleanup owner.
/// In particular a durable binding must route it through committed settlement.
#[derive(Debug)]
pub struct RejectedPhysicalClose {
    pub reason: AdmissionRefusal,
    pub receipt: PhysicalCloseReceipt,
}

struct Entry {
    binding: ReservationBinding,
    family_role: Option<(FamilyIdentity, FamilyRole)>,
    resources: ResourceVector,
    memory_claim: MemoryClaim,
    // Live-only: decided at reservation from the request's contained native
    // limits. Not persisted; reconstruction re-derives it from the process
    // count, which makes every restored root an unknown peak again.
    task_claim: TaskClaim,
    // Present exactly while the claims above are the contained known pair:
    // the leaf ceilings this producer occupies inside its delegated parent.
    contained: Option<ContainedProducerBound>,
    state: ReservationState,
    custody: Option<Arc<physical_graph::GraphCustody>>,
    // Private operation identity, never a disk/wire refund capability. Present
    // BEFORE prepare enqueue, including cleanup-only reconstruction.
    durable: Option<Uuid>,
}

#[derive(Clone, Copy)]
struct NativeOverageObservation {
    binding: ReservationBinding,
    observed_extra: ResourceVector,
}

struct State {
    epoch: u64,
    cap: ResourceCapacity,
    capacity_observed_at: Option<std::time::Instant>,
    /// See `ResourceLedger::pin_evidence_clock`.
    #[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
    pinned_evidence_clock: Option<std::time::Instant>,
    used: ResourceVector,
    next_reservation: u64,
    next_family: u64,
    entries: BTreeMap<u64, Entry>,
    // Bounded by MAX_RESERVATIONS active I/O observations. Entries are removed
    // with their reservation so this cannot become lifetime history.
    native_overages: BTreeMap<Uuid, NativeOverageObservation>,
    native_overage_debt: ResourceVector,
    native_overage_fenced: bool,
    trial: Option<BTreeSet<u64>>,
    invalid: bool,
    draining: bool,
    // Ephemeral daemon support is not a native role or persisted producer claim.
    support: Option<finalization_support::SupportEntry>,
    attempt_support: Option<finalization_support::SupportEntry>,
    native_factory_support: Option<finalization_support::SupportEntry>,
    next_support_generation: u64,
}

/// Keeps a test's real capacity sample as fresh as when it was measured, so a
/// stalled host cannot age it before the reservation the test makes from it.
/// Dropping it returns the ledger to the real clock. Hold it across that
/// reservation only: a newer sample would be later than the held clock.
/// Holds do not nest: whichever drops first releases the clock for all.
#[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
#[must_use = "the ledger returns to the real clock when this drops"]
pub struct HeldCapacitySample {
    ledger: ResourceLedger,
}

#[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
impl Drop for HeldCapacitySample {
    fn drop(&mut self) {
        // A poisoned ledger already refuses everything; do not panic in drop.
        if let Ok(mut state) = self.ledger.inner.lock() {
            state.pinned_evidence_clock = None;
        }
    }
}

#[derive(Clone)]
pub struct ResourceLedger {
    id: u64,
    inner: Arc<Mutex<State>>,
    // Startup-owned marker: active Drop never takes the ledger/census locks.
    support_unknown: Arc<std::sync::atomic::AtomicBool>,
    attempt_support_unknown: Arc<std::sync::atomic::AtomicBool>,
    native_factory_support_unknown: Arc<std::sync::atomic::AtomicBool>,
}

pub struct ResourceReservation {
    ledger: ResourceLedger,
    binding: ReservationBinding,
    transferred: bool,
}

/// Retained by the SAME cleanup owner outside potentially panicking work. It
/// survives loss of the reservation handle, but cannot spawn or release merely
/// because cancellation, a deadline, or an uncertain Drop happened.
pub struct CleanupAuthority {
    ledger: ResourceLedger,
    binding: ReservationBinding,
}

#[derive(Debug, serde::Serialize)]
pub struct LedgerSnapshot {
    pub limit_epoch: u64,
    pub capacity: ResourceCapacity,
    /// Fresh headroom sample age; unknown for explicit fixed fixture/policy caps.
    pub capacity_observation_age_ms: Metric<u64>,
    pub unknown_peak_producers: usize,
    /// Heap-only planning roles retain report/controller aliases independently
    /// of native P job completion. These bytes are already included in used.
    pub planning_metadata_held: usize,
    pub planning_metadata_reserved_bytes: Metric<u64>,
    /// Uncontained or restored active roots have unknown kernel-task peaks
    /// until their original process owner proves cleanup; such a peak is never
    /// reported as a number. Contained roots contribute their enforced ceiling.
    pub unknown_task_peak_producers: usize,
    pub managed_kernel_task_peak: Metric<u64>,
    /// Complete managed peak is unknown while any producer has an unknown
    /// additional peak. `used` still includes every known reserved component.
    pub managed_memory_peak_bytes: Metric<u64>,
    pub active_bounded_producers: usize,
    pub used: ResourceVector,
    pub held: usize,
    pub unknown_held: usize,
    pub trial_held: bool,
    /// Separate non-native structural allowance; absent keeps the old wire shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finalization_support: Option<finalization_support::FinalizationSupportSnapshot>,
    /// Independently charged pre-P attempt custody, never ordinary collector credit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_support: Option<finalization_support::FinalizationSupportSnapshot>,
    /// Process-lifetime prepaid native factory, distinct from both collectors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_factory_support: Option<finalization_support::FinalizationSupportSnapshot>,
    /// Cumulative extra charge observed by native-I/O snapshots. Overflowed
    /// cumulative accounting reports Unknown rather than a misleading value.
    pub native_overage_debt: Metric<ResourceVector>,
    /// Once raised, only a separate explicit recovery policy may clear this.
    pub native_overage_fenced: bool,
}

/// A rootless role, such as a direct read domain or source, whose memory is
/// a known bound and which runs no process. Its bytes stay charged in `used`
/// and checked against capacity, but it has no native peak, so neither an
/// unknown producer peak nor finalization support's unknown cohort need
/// serialize against it.
fn processless_known(memory: MemoryClaim, task: TaskClaim) -> bool {
    task == TaskClaim::NoProducer && memory.is_processless_known(0)
}

/// A contained proposal's demand: an unknown-peak claim whose process count
/// matches the bound and whose peak covers the enforced leaf memory.
fn contained_demand_fits(
    resources: ResourceVector,
    claim: MemoryClaim,
    bound: ContainedProducerBound,
) -> bool {
    let processes = if bound.is_fixed_planning() {
        bound.tasks()
    } else {
        1
    };
    claim == MemoryClaim::UnknownProducerPeak
        && resources.processes == processes
        && resources.peak_memory_bytes >= bound.memory_bytes()
}

/// A producer admitted with its domain's enforced memory and task ceilings.
fn contained_claims(memory: MemoryClaim, task: TaskClaim) -> bool {
    memory
        == (MemoryClaim::KnownBounded {
            active_producer: true,
        })
        && matches!(task, TaskClaim::KnownBounded { .. })
}

impl State {
    fn fence_native_overage(&mut self, binding: ReservationBinding) {
        self.invalid = true;
        self.native_overage_fenced = true;
        if let Some(entry) = self.entries.get_mut(&binding.reservation) {
            if entry.binding == binding {
                entry.state = ReservationState::UnknownHeld;
            }
        }
    }

    /// Spend only the extinct-copy charge for an uncontained rolling copy
    /// whose process tree the caller has shown extinct live: the root was
    /// launched with kernel-denied process creation (the `no_fork_root`
    /// seccomp filter), was waited with exit status, its parser joined and
    /// both its pipes closed (the matched original `CopyProcessClosure` with
    /// an entered terminal, completed or killed), its closed source facts are
    /// held, its own process group is empty and no hold remains. Memory, handles
    /// and scratch stay charged while the output remains protected; the
    /// process, its CPU and its unknown peak no longer serialize admission.
    /// The charge is the one restart projects, but restart rests on a
    /// different proof (the PID-namespace `RollingCopyReadersExtinctV1`).
    /// The durable record keeps full R until settlement, so recovery derives
    /// its charge from its own proof exactly as before. Any other shape keeps
    /// full R and returns false; a second call returns true unchanged.
    #[cfg(any(test, target_os = "linux"))]
    fn demote_extinct_copy(&mut self, binding: ReservationBinding) -> bool {
        const EXTINCT: MemoryClaim = MemoryClaim::KnownBounded {
            active_producer: false,
        };
        if self.invalid || self.native_overage_fenced {
            return false;
        }
        if self
            .trial
            .as_ref()
            .is_some_and(|members| members.contains(&binding.reservation))
        {
            return false;
        }
        let Some(entry) = self.entries.get(&binding.reservation) else {
            return false;
        };
        if entry.binding != binding || entry.contained.is_some() {
            return false;
        }
        if entry.memory_claim == EXTINCT && entry.task_claim == TaskClaim::NoProducer {
            return true;
        }
        // A rolling copy is its own one-role Video family. Any other role
        // shape (a companion, a successor rebinding, a shared family) keeps
        // full R until settlement.
        let sole_video = match entry.family_role {
            None => true,
            Some((family, role)) => {
                role == FamilyRole::Video
                    && self.entries.values().all(|other| {
                        other.binding == binding
                            || other.family_role.map(|(id, _)| id) != Some(family)
                    })
            }
        };
        if !sole_video || entry.memory_claim != MemoryClaim::UnknownProducerPeak {
            return false;
        }
        let Some(charge) = crate::resource_custody::extinct_rolling_copy_capacity(entry.resources)
        else {
            return false;
        };
        let Some(refund) = entry.resources.checked_sub(charge) else {
            return false;
        };
        let Some(used) = self.used.checked_sub(refund) else {
            return false;
        };
        self.used = used;
        let entry = self
            .entries
            .get_mut(&binding.reservation)
            .expect("selected entry");
        entry.resources = charge;
        entry.memory_claim = EXTINCT;
        entry.task_claim = TaskClaim::NoProducer;
        true
    }

    /// Every producer claim of this ledger, and candidate claims, as pairs.
    fn producer_claims_with<'a>(
        &'a self,
        additional: &'a [(MemoryClaim, TaskClaim)],
    ) -> impl Iterator<Item = (MemoryClaim, TaskClaim)> + 'a {
        self.entries
            .values()
            .map(|entry| (entry.memory_claim, entry.task_claim))
            .chain(additional.iter().copied())
    }
    /// An unknown producer peak serializes against every other producer.
    /// Ephemeral support is an unknown member too: it may join one producer,
    /// or several producers only when every one has enforced contained
    /// ceilings, which keeps support's own unknown component no larger than
    /// it is beside a single producer.
    fn memory_claims_fit(
        &self,
        additional: &[(MemoryClaim, TaskClaim)],
    ) -> Result<(), AdmissionRefusal> {
        let mut with_process = 0usize;
        let mut unknown = false;
        let mut uncontained = false;
        for (memory, task) in self.producer_claims_with(additional) {
            if !memory.is_active_producer() || processless_known(memory, task) {
                continue;
            }
            with_process += 1;
            unknown |= memory == MemoryClaim::UnknownProducerPeak;
            uncontained |= !contained_claims(memory, task);
        }
        // An unknown peak serializes against every other producer that has a
        // process; a processless known role spends only its charged bytes.
        if with_process > 1 && unknown {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        // Support's unknown cohort is the same: its installation counts only
        // producers with a process, and so does this rule.
        if with_process > 1 && self.support.is_some() && uncontained {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        Ok(())
    }
    /// An unknown task peak serializes against every other producer, and
    /// ephemeral support follows the memory rule above. Known contained
    /// producers may coexist only when the sum of their enforced task ceilings
    /// fits the node's current task headroom. That headroom already excludes
    /// their live tasks, so this conservatively counts those tasks twice.
    /// Unknown headroom refuses.
    fn task_claims_fit(
        &self,
        additional: &[(MemoryClaim, TaskClaim)],
    ) -> Result<(), AdmissionRefusal> {
        let mut active = 0usize;
        let mut unknown = false;
        let mut uncontained = false;
        let mut bounded = 0u64;
        for (memory, task) in self.producer_claims_with(additional) {
            if !task.is_active_producer() {
                continue;
            }
            active += 1;
            uncontained |= !contained_claims(memory, task);
            match task {
                TaskClaim::NoProducer => {}
                TaskClaim::KnownBounded { tasks } => {
                    bounded = bounded
                        .checked_add(tasks)
                        .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
                }
                TaskClaim::UnknownProducerPeak => unknown = true,
            }
        }
        if active <= 1 {
            return Ok(());
        }
        if unknown || (self.support.is_some() && uncontained) {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        match self.cap.kernel_tasks {
            Metric::Known(headroom) if bounded <= headroom => Ok(()),
            Metric::Known(_) => Err(AdmissionRefusal::HardLimit(ResourceDimension::KernelTasks)),
            Metric::Unknown(_) => Err(AdmissionRefusal::InsufficientEvidence),
        }
    }
    /// Sibling leaves share their delegated parent's own memory.max and
    /// pids.max. Kernel enforcement is hierarchical, so a leaf can be starved
    /// or OOM-killed by a sibling unless every leaf ceiling fits the parent
    /// together. The standing native reaper is a daemon thread outside that
    /// parent and is charged against node headroom instead.
    fn contained_domains_fit(
        &self,
        candidate: Option<ContainedProducerBound>,
    ) -> Result<(), AdmissionRefusal> {
        let Some(candidate) = candidate else {
            return Ok(());
        };
        let parent = candidate.parent();
        let mut memory = candidate.memory_bytes();
        let mut tasks = candidate.tasks();
        for held in self.entries.values().filter_map(|entry| entry.contained) {
            if held.parent() != parent {
                return Err(AdmissionRefusal::InsufficientEvidence);
            }
            memory = memory
                .checked_add(held.memory_bytes())
                .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
            tasks = tasks
                .checked_add(held.tasks())
                .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
        }
        if memory > parent.memory_bytes() {
            return Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory));
        }
        if tasks > u64::from(parent.tasks()) {
            return Err(AdmissionRefusal::HardLimit(ResourceDimension::KernelTasks));
        }
        Ok(())
    }
    /// Contained native ceilings replace an unknown producer peak only while
    /// both node memory and task capacity are known; otherwise the producer
    /// keeps the serialized unknown claims exactly as an uncontained root.
    fn producer_claims(
        &self,
        demand: WorkloadDemand,
        claim: MemoryClaim,
        contained: Option<ContainedProducerBound>,
    ) -> Result<(MemoryClaim, TaskClaim), AdmissionRefusal> {
        let Metric::Known(resources) = demand.resources else {
            // Admission refuses unknown demand separately, in its own order.
            return Ok((claim, TaskClaim::UnknownProducerPeak));
        };
        let Some(bound) = contained else {
            return Ok((claim, TaskClaim::from_processes(resources.processes)));
        };
        if !contained_demand_fits(resources, claim, bound) {
            return Err(AdmissionRefusal::InvalidBundle);
        }
        if matches!(self.cap.memory_bytes, Metric::Known(_))
            && matches!(self.cap.kernel_tasks, Metric::Known(_))
        {
            Ok((
                MemoryClaim::KnownBounded {
                    active_producer: true,
                },
                TaskClaim::KnownBounded {
                    tasks: bound.tasks(),
                },
            ))
        } else {
            Ok((claim, TaskClaim::from_processes(resources.processes)))
        }
    }
    #[cfg(any(unix, test))]
    fn rebound_claim_matches(
        &self,
        entry: &Entry,
        demand: WorkloadDemand,
        claim: MemoryClaim,
        granted: Option<ContainedProducerBound>,
        proposed: Option<ContainedProducerBound>,
    ) -> bool {
        if granted != proposed {
            return false;
        }
        let Some(bound) = proposed else {
            return entry.contained.is_none() && claim == entry.memory_claim;
        };
        // Serialized native admission retains the launch proposal on the
        // grant, while the ledger stores only an effective bounded ceiling.
        // The pair was fixed at admission. Consuming the paid grant must not
        // re-derive it from a capacity sample, which can change between
        // Known and Unknown within one epoch; accept exactly the two pairs
        // admission could have stored for this proposal. Admission refuses
        // unknown demand, so no stored pair matches it.
        let Metric::Known(resources) = demand.resources else {
            return false;
        };
        if !contained_demand_fits(resources, claim, bound) {
            return false;
        }
        let pair = (entry.memory_claim, entry.task_claim);
        let bounded = (
            MemoryClaim::KnownBounded {
                active_producer: true,
            },
            TaskClaim::KnownBounded {
                tasks: bound.tasks(),
            },
        );
        let serialized = (claim, TaskClaim::from_processes(resources.processes));
        (pair == bounded && entry.contained == proposed)
            || (pair == serialized && entry.contained.is_none())
    }

    /// The one clock every check of this ledger's capacity evidence reads.
    fn evidence_now(&self) -> std::time::Instant {
        #[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
        if let Some(pinned) = self.pinned_evidence_clock {
            return pinned;
        }
        std::time::Instant::now()
    }
    /// Age of a capacity observation; zero if it is later than the clock.
    fn evidence_age(&self, observed_at: std::time::Instant) -> std::time::Duration {
        self.evidence_now().saturating_duration_since(observed_at)
    }

    fn assess(&self, demand: WorkloadDemand) -> Result<ResourceVector, AdmissionRefusal> {
        let tasks = match demand.resources {
            Metric::Known(resources) => TaskClaim::from_processes(resources.processes),
            Metric::Unknown(_) => TaskClaim::UnknownProducerPeak,
        };
        self.assess_claim(demand, MemoryClaim::default(), tasks, false)
    }
    fn assess_claim(
        &self,
        demand: WorkloadDemand,
        claim: MemoryClaim,
        task_claim: TaskClaim,
        contained_trial: bool,
    ) -> Result<ResourceVector, AdmissionRefusal> {
        if self.invalid || self.draining {
            return Err(AdmissionRefusal::Unavailable);
        }
        if self.native_overage_fenced {
            return Err(AdmissionRefusal::Unavailable);
        }
        if demand.limit_epoch != self.epoch {
            return Err(AdmissionRefusal::StaleEpoch);
        }
        if self
            .capacity_observed_at
            .is_some_and(|at| self.evidence_age(at) > finalization_support::FRESH_FOR)
        {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        let Metric::Known(resources) = demand.resources else {
            return Err(AdmissionRefusal::InsufficientEvidence);
        };
        if resources == ResourceVector::default() {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        self.memory_claims_fit(&[(claim, task_claim)])?;
        self.task_claims_fit(&[(claim, task_claim)])?;
        if demand.trial && self.support.is_some() && !contained_trial {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        if demand.trial && self.trial.is_some() {
            return Err(AdmissionRefusal::TrialAlreadyHeld);
        }
        if self.entries.len() >= MAX_RESERVATIONS {
            return Err(AdmissionRefusal::LedgerFull);
        }
        let total = self
            .used
            .checked_add(resources)
            .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
        self.cap
            .check(total, resources, claim == MemoryClaim::UnknownProducerPeak)?;
        Ok(resources)
    }

    fn release(&mut self, id: u64) -> Result<(), AdmissionRefusal> {
        let entry = self
            .entries
            .get(&id)
            .ok_or(AdmissionRefusal::UnknownReservation)?;
        if entry.durable.is_some() {
            return Err(AdmissionRefusal::InvalidTransition);
        }
        let Some(next_used) = self.used.checked_sub(entry.resources) else {
            self.invalid = true;
            return Err(AdmissionRefusal::Unavailable);
        };
        self.used = next_used;
        self.entries.remove(&id);
        self.native_overages
            .retain(|_, observation| observation.binding.reservation != id);
        if let Some(members) = self.trial.as_mut() {
            members.remove(&id);
            if members.is_empty() {
                self.trial = None;
            }
        }
        Ok(())
    }
}

impl ResourceLedger {
    pub fn new(
        limit_epoch: u64,
        hard_cap: Metric<ResourceVector>,
    ) -> Result<Self, AdmissionRefusal> {
        Self::with_capacity(limit_epoch, hard_cap.into())
    }
    pub fn with_capacity(
        limit_epoch: u64,
        hard_cap: ResourceCapacity,
    ) -> Result<Self, AdmissionRefusal> {
        let id = NEXT_LEDGER
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .map_err(|_| AdmissionRefusal::IdentityExhausted)?;
        Ok(Self {
            id,
            inner: Arc::new(Mutex::new(State {
                epoch: limit_epoch,
                cap: hard_cap,
                capacity_observed_at: None,
                #[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
                pinned_evidence_clock: None,
                used: ResourceVector::default(),
                next_reservation: 1,
                next_family: 1,
                entries: BTreeMap::new(),
                native_overages: BTreeMap::new(),
                native_overage_debt: ResourceVector::default(),
                native_overage_fenced: false,
                trial: None,
                invalid: false,
                draining: false,
                support: None,
                attempt_support: None,
                native_factory_support: None,
                next_support_generation: 1,
            })),
            support_unknown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            attempt_support_unknown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            native_factory_support_unknown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    pub fn assess(&self, demand: WorkloadDemand) -> Result<AdmissionAssessment, AdmissionRefusal> {
        let state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        Ok(AdmissionAssessment {
            limit_epoch: state.epoch,
            used: state.used,
            refusal: state.assess(demand).err(),
        })
    }

    pub fn reserve(
        &self,
        demand: WorkloadDemand,
    ) -> Result<(ResourceReservation, CleanupAuthority), AdmissionRefusal> {
        self.reserve_roles(&[(None, demand, None)])?
            .pop()
            .ok_or(AdmissionRefusal::InvalidBundle)
    }

    pub fn new_family(&self) -> Result<FamilyIdentity, AdmissionRefusal> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        let family = state.next_family;
        state.next_family = family
            .checked_add(1)
            .ok_or(AdmissionRefusal::IdentityExhausted)?;
        Ok(FamilyIdentity {
            ledger: self.id,
            family,
        })
    }

    /// Reserve the complete missing-role set in one transaction, never by
    /// repeated single-role debits. A two-family overlap has at most six roles;
    /// this does NOT widen an ordinary single family to six. No incumbent is
    /// replaced, refunded or stolen. Only actual physical closure can debit
    /// the individual returned role reservations later.
    pub fn reserve_families(
        &self,
        families: &[FamilyDemand<'_>],
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        self.reserve_families_claiming(families, None)
    }
    pub(crate) fn reserve_families_claiming(
        &self,
        families: &[FamilyDemand<'_>],
        claims: Option<&[MemoryClaim]>,
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        self.reserve_families_claiming_contained(families, claims, false, None)
    }

    /// `contained` names the enforced native ceilings of the single missing
    /// producer role. Without it every process root keeps an unknown peak.
    pub(in crate::adaptive_resources) fn reserve_families_claiming_contained(
        &self,
        families: &[FamilyDemand<'_>],
        claims: Option<&[MemoryClaim]>,
        contained_trial: bool,
        contained: Option<ContainedProducerBound>,
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        if families.is_empty()
            || families.len() > MAX_OVERLAP_FAMILIES
            || families.iter().any(|family| {
                family.identity.ledger != self.id
                    || family.roles.is_empty()
                    || family.roles.len() > MAX_FAMILY_ROLES
            })
        {
            return Err(AdmissionRefusal::InvalidBundle);
        }
        let mut seen_families = BTreeSet::new();
        let mut roles = Vec::new();
        for family in families {
            if !seen_families.insert(family.identity) {
                return Err(AdmissionRefusal::InvalidBundle);
            }
            let mut seen_roles = BTreeSet::new();
            for role in family.roles {
                if !seen_roles.insert(role.role) {
                    return Err(AdmissionRefusal::InvalidBundle);
                }
                roles.push((
                    Some((family.identity, role.role)),
                    role.demand,
                    role.retained,
                ));
            }
        }
        self.reserve_roles_claiming_contained(&roles, claims, contained_trial, contained)
    }

    #[allow(clippy::type_complexity)]
    fn reserve_roles(
        &self,
        roles: &[(
            Option<(FamilyIdentity, FamilyRole)>,
            WorkloadDemand,
            Option<RetainedRole<'_>>,
        )],
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        self.reserve_roles_claiming(roles, None)
    }
    #[allow(clippy::type_complexity)]
    fn reserve_roles_claiming(
        &self,
        roles: &[(
            Option<(FamilyIdentity, FamilyRole)>,
            WorkloadDemand,
            Option<RetainedRole<'_>>,
        )],
        claims: Option<&[MemoryClaim]>,
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        self.reserve_roles_claiming_contained(roles, claims, false, None)
    }

    #[allow(clippy::type_complexity)]
    fn reserve_roles_claiming_contained(
        &self,
        roles: &[(
            Option<(FamilyIdentity, FamilyRole)>,
            WorkloadDemand,
            Option<RetainedRole<'_>>,
        )],
        claims: Option<&[MemoryClaim]>,
        contained_trial: bool,
        contained: Option<ContainedProducerBound>,
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        self.reserve_roles_locked(&mut state, roles, claims, contained_trial, contained)
    }

    /// The whole admission transaction under an already held ledger lock.
    /// Every fallible check precedes the one accounting commit.
    #[allow(clippy::type_complexity)]
    fn reserve_roles_locked(
        &self,
        state: &mut State,
        roles: &[(
            Option<(FamilyIdentity, FamilyRole)>,
            WorkloadDemand,
            Option<RetainedRole<'_>>,
        )],
        claims: Option<&[MemoryClaim]>,
        contained_trial: bool,
        contained: Option<ContainedProducerBound>,
    ) -> Result<Vec<(ResourceReservation, CleanupAuthority)>, AdmissionRefusal> {
        let mut missing = Vec::new();
        if state.invalid {
            return Err(AdmissionRefusal::Unavailable);
        }
        if let Some(bound) = contained {
            let valid = if bound.is_fixed_planning() {
                matches!(roles, [(Some((video, FamilyRole::Video)), _, None),
                    (Some((metadata, FamilyRole::Companion)), _, None)] if video == metadata)
            } else {
                matches!(roles, [(Some((_, FamilyRole::Video)), _, None)])
            };
            if !valid {
                return Err(AdmissionRefusal::InvalidBundle);
            }
        }
        if contained_trial
            && (!matches!(roles, [(Some((_, FamilyRole::Video)), demand, None)] if demand.trial)
                || claims != Some(&[MemoryClaim::UnknownProducerPeak]))
        {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        if !contained_trial
            && state.any_support()
            && roles.iter().any(|(_, demand, _)| demand.trial)
        {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        for (family_role, demand, retained) in roles {
            if demand.limit_epoch != state.epoch {
                return Err(AdmissionRefusal::StaleEpoch);
            }
            if let Some(held) = retained {
                if held.binding.ledger != self.id {
                    return Err(AdmissionRefusal::ReceiptMismatch);
                }
                let entry = state
                    .entries
                    .get(&held.binding.reservation)
                    .ok_or(AdmissionRefusal::UnknownReservation)?;
                if entry.binding != held.binding
                    || !matches!(
                        entry.state,
                        ReservationState::Reserved | ReservationState::SpawnPossible
                    )
                    || demand.resources != Metric::Known(entry.resources)
                    || entry.family_role.map(|(_, role)| role) != family_role.map(|(_, role)| role)
                {
                    return Err(AdmissionRefusal::InvalidBundle);
                }
                if state
                    .entries
                    .values()
                    .any(|other| other.family_role == *family_role && other.binding != held.binding)
                {
                    return Err(AdmissionRefusal::InvalidBundle);
                }
            } else {
                if family_role.is_some()
                    && state
                        .entries
                        .values()
                        .any(|entry| entry.family_role == *family_role)
                {
                    return Err(AdmissionRefusal::InvalidBundle);
                }
                missing.push((*family_role, *demand));
            }
        }
        if claims.is_some_and(|claims| claims.len() != missing.len()) {
            return Err(AdmissionRefusal::InvalidBundle);
        }
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        let defaults = vec![MemoryClaim::default(); missing.len()];
        let claims = claims.unwrap_or(&defaults);
        let fixed_planning_pair = claims
            == [
                MemoryClaim::UnknownProducerPeak,
                MemoryClaim::PlanningMetadata,
            ]
            && matches!(roles, [
                (Some((producer_family, FamilyRole::Video)), producer, None),
                (Some((metadata_family, FamilyRole::Companion)), metadata, None),
            ] if producer_family == metadata_family && !producer.trial && !metadata.trial
                && matches!(producer.resources, Metric::Known(resource) if resource.processes > 0))
            && matches!(missing[1].1.resources, Metric::Known(resource)
                if resource.processes == 0
                    && resource.cpu_ns_per_second == 0
                    && resource.hardware_slots == 0
                    && resource.tuner_slots == 0
                    && resource.scratch_bytes == 0
                    && resource.handles == 0
                    && resource.peak_memory_bytes > 0);
        if claims.iter().any(|claim| !claim.is_active_producer()) && !fixed_planning_pair {
            // Ordinary residency is earned only by a proof-bearing R→S swap.
            // The exact P/M exception is verified again against the typed M
            // manifest by the durable journal before either role may enter IO.
            return Err(AdmissionRefusal::InvalidBundle);
        }
        if contained.is_some_and(|bound| bound.is_fixed_planning() && !fixed_planning_pair) {
            return Err(AdmissionRefusal::InvalidBundle);
        }
        let pairs = missing
            .iter()
            .zip(claims)
            .enumerate()
            .map(|(index, ((_, demand), claim))| {
                state.producer_claims(*demand, *claim, contained.filter(|_| index == 0))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let claims: Vec<_> = pairs.iter().map(|(memory, _)| *memory).collect();
        // `contained` names exactly one missing role (checked above).
        let contained = contained.filter(|_| contained_claims(pairs[0].0, pairs[0].1));
        // A contained trial whose own peak stays unknown still requires that
        // no other producer is active. With known contained ceilings the
        // ordinary claim checks below decide coexistence with incumbents.
        if contained_trial
            && claims[0] == MemoryClaim::UnknownProducerPeak
            && state
                .entries
                .values()
                .any(|entry| entry.memory_claim.is_active_producer())
        {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        // All candidate producer claims and every old hold share this ledger's
        // one node-RAM domain. No caller-selected domain can evade serialization.
        state.memory_claims_fit(&pairs)?;
        let trial = missing
            .first()
            .ok_or(AdmissionRefusal::InvalidBundle)?
            .1
            .trial;
        if missing.iter().any(|(_, demand)| demand.trial != trial) {
            return Err(AdmissionRefusal::InvalidBundle);
        }
        if state
            .entries
            .len()
            .checked_add(missing.len())
            .is_none_or(|count| count > MAX_RESERVATIONS)
        {
            return Err(AdmissionRefusal::LedgerFull);
        }
        let resources: Vec<_> = missing
            .iter()
            .zip(&pairs)
            .map(|((_, demand), (claim, task_claim))| {
                state.assess_claim(*demand, *claim, *task_claim, contained_trial)
            })
            .collect::<Result<_, _>>()?;
        state.task_claims_fit(&pairs)?;
        state.contained_domains_fit(contained)?;
        let total = resources
            .iter()
            .try_fold(ResourceVector::default(), |sum, role| {
                sum.checked_add(*role)
            })
            .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
        let used = state
            .used
            .checked_add(total)
            .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
        state.cap.check(
            used,
            total,
            claims.contains(&MemoryClaim::UnknownProducerPeak),
        )?;
        let first_id = state.next_reservation;
        let count =
            u64::try_from(resources.len()).map_err(|_| AdmissionRefusal::ArithmeticOverflow)?;
        let next = first_id
            .checked_add(count)
            .ok_or(AdmissionRefusal::IdentityExhausted)?;
        let mut owned = Vec::with_capacity(resources.len());
        let mut trial_members = BTreeSet::new();
        // All fallible validation precedes the single accounting commit; at
        // most six plain-u64 map entries, and no external code under this lock.
        for (((id, resources), (family_role, _)), (memory_claim, task_claim)) in (first_id..next)
            .zip(resources)
            .zip(missing)
            .zip(pairs.iter().copied())
        {
            let binding = ReservationBinding {
                ledger: self.id,
                reservation: id,
                allocation_epoch: state.epoch,
            };
            state.entries.insert(
                id,
                Entry {
                    binding,
                    family_role,
                    resources,
                    memory_claim,
                    task_claim,
                    contained: contained.filter(|_| id == first_id),
                    state: ReservationState::Reserved,
                    custody: None,
                    durable: None,
                },
            );
            if trial {
                trial_members.insert(id);
            }
            owned.push((
                ResourceReservation {
                    ledger: self.clone(),
                    binding,
                    transferred: false,
                },
                CleanupAuthority {
                    ledger: self.clone(),
                    binding,
                },
            ));
        }
        state.used = used;
        state.next_reservation = next;
        if trial {
            state.trial = Some(trial_members);
        }
        Ok(owned)
    }

    pub fn update_hard_cap(
        &self,
        epoch: u64,
        cap: Metric<ResourceVector>,
    ) -> Result<(), AdmissionRefusal> {
        self.update_capacity(epoch, cap.into())
    }
    pub fn update_capacity(
        &self,
        epoch: u64,
        cap: ResourceCapacity,
    ) -> Result<(), AdmissionRefusal> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        if epoch <= state.epoch {
            return Err(AdmissionRefusal::StaleEpoch);
        }
        state.epoch = epoch;
        state.cap = cap;
        state.capacity_observed_at = None;
        // A lower cap never discards already held physical work.
        Ok(())
    }

    /// Install a fresh observational headroom sample without changing custody's
    /// allocation generation. Every reservation rechecks this sample under the
    /// ledger lock; an assessment made before it is never execution authority.
    /// Older concurrent samples cannot overwrite a newer one. Existing prepaid
    /// output readers remain tied to their original reservation and generation.
    pub(crate) fn observe_capacity(
        &self,
        cap: ResourceCapacity,
        observed_at: std::time::Instant,
    ) -> Result<u64, AdmissionRefusal> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        if state
            .capacity_observed_at
            .is_none_or(|old| observed_at > old)
        {
            state.cap = cap;
            state.capacity_observed_at = Some(observed_at);
        }
        Ok(state.epoch)
    }

    /// When the capacity sample a reservation made now would be judged by was
    /// taken.
    #[cfg(target_os = "linux")]
    pub(crate) fn capacity_evidence(&self) -> Option<std::time::Instant> {
        self.inner.lock().ok()?.capacity_observed_at
    }

    /// Whether a sample taken at `observed_at` is now too old to reserve on.
    #[cfg(target_os = "linux")]
    pub(crate) fn capacity_evidence_expired(&self, observed_at: std::time::Instant) -> bool {
        self.inner
            .lock()
            .is_ok_and(|state| state.evidence_age(observed_at) > finalization_support::FRESH_FOR)
    }

    /// Hold this ledger's evidence clock at `now`. A fixture's observation then
    /// ages only when the test moves the clock, never while a loaded host has
    /// the test descheduled. A runtime that refreshes real capacity must not
    /// stay pinned: its next sample would be later than the clock. Such a test
    /// uses `hold_sampled_capacity` around its own reservation instead.
    #[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
    fn pin_evidence_clock(&self, now: std::time::Instant) {
        self.inner.lock().expect("state").pinned_evidence_clock = Some(now);
    }

    /// Observe `cap` as a fixture and pin the evidence clock to that moment.
    /// The Linux attempt-root fixture is built for other crates' tests, hence
    /// the `fixtures` gate; no shipping build enables it.
    #[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
    fn observe_pinned_capacity(&self, cap: ResourceCapacity) -> Result<u64, AdmissionRefusal> {
        let now = std::time::Instant::now();
        self.pin_evidence_clock(now);
        self.observe_capacity(cap, now)
    }

    /// Hold the evidence clock at the time of the ledger's own latest sample
    /// until the returned guard drops.
    #[cfg(any(test, all(feature = "fixtures", target_os = "linux")))]
    fn hold_sampled_capacity(&self) -> HeldCapacitySample {
        let mut state = self.inner.lock().expect("state");
        state.pinned_evidence_clock = state.capacity_observed_at;
        HeldCapacitySample {
            ledger: self.clone(),
        }
    }

    /// Ledger-only demotion of a joined rolling copy to its extinct-copy
    /// charge; see `State::demote_extinct_copy`. The caller must hold the
    /// role's matched original `CopyProcessClosure` and have established
    /// kernel-denied process creation, an entered terminal, an empty process
    /// group and no hold (`runtime::operations::copy_vod::joined_copy_extinct`).
    #[cfg(target_os = "linux")]
    pub(in crate::adaptive_resources) fn demote_extinct_copy(
        &self,
        binding: ReservationBinding,
    ) -> bool {
        binding.ledger == self.id
            && self
                .inner
                .lock()
                .is_ok_and(|mut state| state.demote_extinct_copy(binding))
    }

    /// Record a monotonically observed native resource overage against the
    /// reservation that owns the I/O operation. This can only add charge; it
    /// cannot authorize settlement or physical-close refunds. `observed_extra`
    /// is a cumulative snapshot for this I/O identity, so repeated or lower
    /// snapshots add no charge. Any positive increment fences all admissions
    /// for this ledger until a separate recovery policy is implemented.
    pub(crate) fn record_native_overage(
        &self,
        binding: ReservationBinding,
        io_id: Uuid,
        observed_extra: ResourceVector,
    ) -> Result<(), AdmissionRefusal> {
        if io_id.is_nil() || binding.ledger != self.id {
            return Err(AdmissionRefusal::ReceiptMismatch);
        }
        let mut state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        let previous = match state.native_overages.get(&io_id).copied() {
            Some(previous) if previous.binding == binding => previous.observed_extra,
            Some(_) => return Err(AdmissionRefusal::ReceiptMismatch),
            None => ResourceVector::default(),
        };
        let entry_resources = state
            .entries
            .get(&binding.reservation)
            .ok_or(AdmissionRefusal::UnknownReservation)
            .and_then(|entry| {
                (entry.binding == binding)
                    .then_some(entry.resources)
                    .ok_or(AdmissionRefusal::ReceiptMismatch)
            })?;
        let delta = observed_extra.positive_delta(previous);
        if delta == ResourceVector::default() {
            return Ok(());
        }
        if !state.native_overages.contains_key(&io_id)
            && state.native_overages.len() >= MAX_RESERVATIONS
        {
            state.fence_native_overage(binding);
            return Err(AdmissionRefusal::LedgerFull);
        }
        let Some(next_resources) = entry_resources.checked_add(delta) else {
            state.fence_native_overage(binding);
            return Err(AdmissionRefusal::ArithmeticOverflow);
        };
        let Some(next_used) = state.used.checked_add(delta) else {
            state.fence_native_overage(binding);
            return Err(AdmissionRefusal::ArithmeticOverflow);
        };
        let Some(next_debt) = state.native_overage_debt.checked_add(delta) else {
            state.fence_native_overage(binding);
            return Err(AdmissionRefusal::ArithmeticOverflow);
        };
        let Some(entry) = state.entries.get_mut(&binding.reservation) else {
            state.invalid = true;
            state.native_overage_fenced = true;
            return Err(AdmissionRefusal::Unavailable);
        };
        entry.resources = next_resources;
        // An overage proves that the reservation is already associated with
        // native work. Dropping its ordinary handle must retain, never refund,
        // the newly enlarged charge.
        entry.state = ReservationState::UnknownHeld;
        state.used = next_used;
        state.native_overage_debt = next_debt;
        state.native_overage_fenced = true;
        let observed_extra = previous.componentwise_max(observed_extra);
        state.native_overages.insert(
            io_id,
            NativeOverageObservation {
                binding,
                observed_extra,
            },
        );
        Ok(())
    }

    /// Advisory only, before a contained trial is attempted: a refusal while
    /// another trial is held, `Ok(false)` when no producer is active, `Ok(true)` when every active producer holds
    /// known contained memory and task claims and the `prospective` leaf also
    /// fits their shared delegated parent, and a refusal when any active
    /// producer would still serialize against a new one. The reservation
    /// itself rechecks every claim and capacity under its own lock.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "Only the Linux finite trial path asks this.")
    )]
    pub(crate) fn contained_incumbents(
        &self,
        prospective: Option<ContainedProducerBound>,
    ) -> Result<bool, AdmissionRefusal> {
        let state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        // The reservation would refuse the trial and fail the request. A trial
        // that a reboot ended is held without being an active producer.
        if state.trial.is_some() {
            return Err(AdmissionRefusal::TrialAlreadyHeld);
        }
        let mut active = false;
        for entry in state.entries.values() {
            if !entry.memory_claim.is_active_producer() && !entry.task_claim.is_active_producer() {
                continue;
            }
            active = true;
            if !contained_claims(entry.memory_claim, entry.task_claim) {
                return Err(AdmissionRefusal::InsufficientEvidence);
            }
        }
        if active
            && (!matches!(state.cap.memory_bytes, Metric::Known(_))
                || !matches!(state.cap.kernel_tasks, Metric::Known(_)))
        {
            return Err(AdmissionRefusal::InsufficientEvidence);
        }
        if active {
            state.contained_domains_fit(Some(
                prospective.ok_or(AdmissionRefusal::InsufficientEvidence)?,
            ))?;
        }
        Ok(active)
    }

    pub fn snapshot(&self) -> Result<LedgerSnapshot, AdmissionRefusal> {
        let state = self
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        Ok(self.snapshot_locked(&state))
    }

    fn snapshot_locked(&self, state: &State) -> LedgerSnapshot {
        LedgerSnapshot {
            limit_epoch: state.epoch,
            capacity: state.cap,
            capacity_observation_age_ms: state
                .capacity_observed_at
                .map(|at| {
                    Metric::Known(
                        u64::try_from(state.evidence_age(at).as_millis()).unwrap_or(u64::MAX),
                    )
                })
                .unwrap_or(Metric::Unknown(UnknownReason::InsufficientEvidence)),
            managed_memory_peak_bytes: if state.any_support()
                || state
                    .entries
                    .values()
                    .any(|entry| entry.memory_claim == MemoryClaim::UnknownProducerPeak)
            {
                Metric::Unknown(UnknownReason::InsufficientEvidence)
            } else {
                Metric::Known(state.used.peak_memory_bytes)
            },
            unknown_peak_producers: state
                .entries
                .values()
                .filter(|entry| entry.memory_claim == MemoryClaim::UnknownProducerPeak)
                .count(),
            planning_metadata_held: state
                .entries
                .values()
                .filter(|entry| entry.memory_claim == MemoryClaim::PlanningMetadata)
                .count(),
            planning_metadata_reserved_bytes: state
                .entries
                .values()
                .filter(|entry| entry.memory_claim == MemoryClaim::PlanningMetadata)
                .try_fold(0u64, |bytes, entry| {
                    bytes.checked_add(entry.resources.peak_memory_bytes)
                })
                .map(Metric::Known)
                .unwrap_or(Metric::Unknown(UnknownReason::InvalidCounter)),
            unknown_task_peak_producers: state
                .entries
                .values()
                .filter(|entry| entry.task_claim == TaskClaim::UnknownProducerPeak)
                .count(),
            // Sum of enforced contained ceilings; any unknown peak or support
            // task keeps the complete managed peak unknown.
            managed_kernel_task_peak: if state.any_support()
                || state
                    .entries
                    .values()
                    .any(|entry| entry.task_claim == TaskClaim::UnknownProducerPeak)
            {
                Metric::Unknown(UnknownReason::Unbounded)
            } else {
                state
                    .entries
                    .values()
                    .try_fold(0u64, |sum, entry| match entry.task_claim {
                        TaskClaim::KnownBounded { tasks } => sum.checked_add(tasks),
                        _ => Some(sum),
                    })
                    .map(Metric::Known)
                    .unwrap_or(Metric::Unknown(UnknownReason::InvalidCounter))
            },
            active_bounded_producers: state
                .entries
                .values()
                .filter(|entry| entry.memory_claim == MemoryClaim::default())
                .count(),
            used: state.used,
            held: state.entries.len(),
            unknown_held: state
                .entries
                .values()
                .filter(|entry| entry.state == ReservationState::UnknownHeld)
                .count(),
            trial_held: state.trial.is_some(),
            finalization_support: state
                .support
                .map(|entry| entry.snapshot(self.support_unknown.load(Ordering::Acquire))),
            attempt_support: state
                .attempt_support
                .map(|entry| entry.snapshot(self.attempt_support_unknown.load(Ordering::Acquire))),
            native_factory_support: state.native_factory_support.map(|entry| {
                entry.snapshot(self.native_factory_support_unknown.load(Ordering::Acquire))
            }),
            native_overage_debt: if state.invalid && state.native_overage_fenced {
                Metric::Unknown(UnknownReason::Unbounded)
            } else {
                Metric::Known(state.native_overage_debt)
            },
            native_overage_fenced: state.native_overage_fenced,
        }
    }
}

impl ResourceReservation {
    /// Identity for core-owned durable registration, never acquisition or
    /// settlement authority. This does not transfer the reservation's custody.
    pub(crate) fn custody_binding(&self) -> ReservationBinding {
        self.binding
    }

    pub fn retained_role(&self) -> RetainedRole<'_> {
        RetainedRole {
            binding: self.custody_binding(),
            owner: std::marker::PhantomData,
        }
    }

    /// Must happen before calling any launcher, including a launcher that can
    /// fail after creating a child. This consumes exclusive no-spawn certainty.
    pub fn mark_spawn_possible(&mut self) -> Result<(), AdmissionRefusal> {
        let mut state = self
            .ledger
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        let entry = state
            .entries
            .get_mut(&self.binding.reservation)
            .ok_or(AdmissionRefusal::UnknownReservation)?;
        if entry.state != ReservationState::Reserved {
            return Err(AdmissionRefusal::InvalidTransition);
        }
        entry.state = ReservationState::SpawnPossible;
        Ok(())
    }
}

impl Drop for ResourceReservation {
    fn drop(&mut self) {
        if self.transferred {
            // Core graph custody now owns acquisition and no-spawn certainty.
            return;
        }
        let Ok(mut state) = self.ledger.inner.lock() else {
            return;
        };
        let Some(entry) = state.entries.get_mut(&self.binding.reservation) else {
            return;
        };
        if entry.state == ReservationState::Reserved && entry.durable.is_none() {
            // This unique, non-clonable handle still owns exclusive no-spawn
            // custody; the separate cleanup authority has no spawn operation.
            let _ = state.release(self.binding.reservation);
        } else {
            entry.state = ReservationState::UnknownHeld;
        }
    }
}

impl CleanupAuthority {
    pub fn mark_reaping(&self) -> Result<(), AdmissionRefusal> {
        let mut state = self
            .ledger
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        let entry = state
            .entries
            .get_mut(&self.binding.reservation)
            .ok_or(AdmissionRefusal::UnknownReservation)?;
        if entry.state == ReservationState::Reserved {
            return Err(AdmissionRefusal::InvalidTransition);
        }
        if let Some(custody) = entry.custody.as_ref() {
            custody.seal_entry();
        }
        entry.state = ReservationState::Reaping;
        Ok(())
    }

    pub fn close(&self, receipt: PhysicalCloseReceipt) -> Result<(), RejectedPhysicalClose> {
        self.close_unpersisted(&receipt)
            .map_err(|reason| RejectedPhysicalClose { reason, receipt })
    }

    fn close_unpersisted(&self, receipt: &PhysicalCloseReceipt) -> Result<(), AdmissionRefusal> {
        if receipt.custody_binding() != self.binding {
            return Err(AdmissionRefusal::ReceiptMismatch);
        }
        let mut state = self
            .ledger
            .inner
            .lock()
            .map_err(|_| AdmissionRefusal::Unavailable)?;
        let entry = state
            .entries
            .get(&self.binding.reservation)
            .ok_or(AdmissionRefusal::UnknownReservation)?;
        if entry.binding != receipt.custody_binding() {
            return Err(AdmissionRefusal::ReceiptMismatch);
        }
        if entry.state == ReservationState::Reserved {
            return Err(AdmissionRefusal::InvalidTransition);
        }
        state.release(self.binding.reservation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::observation::UnknownReason;

    fn vector(value: u64) -> ResourceVector {
        ResourceVector {
            cpu_ns_per_second: value,
            peak_memory_bytes: value,
            handles: value,
            processes: value,
            hardware_slots: value,
            tuner_slots: value,
            scratch_bytes: value,
        }
    }
    fn demand(value: u64, trial: bool) -> WorkloadDemand {
        WorkloadDemand {
            resources: Metric::Known(vector(value)),
            limit_epoch: 1,
            trial,
        }
    }
    /// The same charge without a process root. Every uncontained nonzero
    /// `processes` carries an unknown kernel-task peak and the ledger admits at
    /// most one such producer at a time (fdda9a593), so a probe of another dimension
    /// must not add a second root beside one that is already held.
    fn without_root(value: u64) -> ResourceVector {
        ResourceVector {
            processes: 0,
            ..vector(value)
        }
    }
    fn rootless_demand(value: u64, trial: bool) -> WorkloadDemand {
        WorkloadDemand {
            resources: Metric::Known(without_root(value)),
            ..demand(value, trial)
        }
    }

    #[test]
    fn reservation_rechecks_all_dimensions_and_epochs_atomically() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(2))).expect("ledger fixture");
        assert!(ledger
            .assess(demand(2, false))
            .expect("assessment")
            .refusal
            .is_none());
        let (mut first, cleanup) = ledger.reserve(demand(1, false)).expect("first reservation");
        first.mark_spawn_possible().expect("spawn custody");
        assert!(matches!(
            ledger.reserve(rootless_demand(2, false)),
            Err(AdmissionRefusal::HardLimit(ResourceDimension::Cpu))
        ));
        let mut memory = without_root(1);
        memory.peak_memory_bytes = 2;
        assert!(matches!(
            ledger.reserve(WorkloadDemand {
                resources: Metric::Known(memory),
                ..demand(1, false)
            }),
            Err(AdmissionRefusal::HardLimit(ResourceDimension::Memory))
        ));
        assert_eq!(ledger.snapshot().expect("held snapshot").used, vector(1));
        ledger
            .update_hard_cap(2, Metric::Known(vector(0)))
            .expect("lower physical cap");
        assert!(matches!(
            ledger.reserve(demand(1, false)),
            Err(AdmissionRefusal::StaleEpoch)
        ));
        drop(first);
        assert_eq!(
            ledger.snapshot().expect("uncertain snapshot").unknown_held,
            1
        );
        cleanup
            .close(PhysicalCloseReceipt {
                binding: cleanup.binding,
                #[cfg(target_os = "linux")]
                _recovered_r: None,
            })
            .expect("exact physical closure");
        assert_eq!(ledger.snapshot().expect("closed snapshot").used, vector(0));
    }

    #[test]
    fn uncertain_drop_holds_trial_until_original_cleanup_reconciles() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(10))).expect("ledger fixture");
        let (mut held, cleanup) = ledger.reserve(demand(1, true)).expect("trial reservation");
        held.mark_spawn_possible().expect("spawn custody");
        drop(held);
        assert!(ledger.snapshot().expect("held snapshot").trial_held);
        assert!(matches!(
            ledger.reserve(rootless_demand(1, true)),
            Err(AdmissionRefusal::TrialAlreadyHeld)
        ));
        cleanup.mark_reaping().expect("same owner reaping");
        let binding = cleanup.binding;
        cleanup
            .close(PhysicalCloseReceipt {
                binding,
                #[cfg(target_os = "linux")]
                _recovered_r: None,
            })
            .expect("confirmed closure");
        let (not_spawned, _cleanup) = ledger.reserve(demand(1, true)).expect("replacement trial");
        drop(not_spawned);
        assert_eq!(ledger.snapshot().expect("no-spawn snapshot").held, 0);
        assert!(!ledger.snapshot().expect("no-spawn snapshot").trial_held);
    }

    #[test]
    fn unknown_bounds_and_overflow_never_become_spare_capacity() {
        let ledger =
            ResourceLedger::new(1, Metric::Known(vector(u64::MAX))).expect("ledger fixture");
        let (mut held, _cleanup) = ledger
            .reserve(demand(u64::MAX, false))
            .expect("maximum vector");
        held.mark_spawn_possible().expect("spawn custody");
        assert!(matches!(
            ledger.reserve(rootless_demand(1, false)),
            Err(AdmissionRefusal::ArithmeticOverflow)
        ));
        assert!(matches!(
            ledger.reserve(WorkloadDemand {
                resources: Metric::Unknown(UnknownReason::InsufficientEvidence),
                ..demand(1, true)
            }),
            Err(AdmissionRefusal::InsufficientEvidence)
        ));
        assert_eq!(
            ledger.snapshot().expect("unchanged snapshot").used,
            vector(u64::MAX)
        );
    }

    #[test]
    fn native_overage_snapshots_add_only_new_monotonic_debt() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(100))).expect("ledger fixture");
        let (reservation, _cleanup) = ledger.reserve(demand(1, false)).expect("reservation");
        let binding = reservation.binding;
        let io_id = Uuid::new_v4();

        ledger
            .record_native_overage(binding, io_id, vector(2))
            .expect("first observed overage");
        ledger
            .record_native_overage(binding, io_id, vector(2))
            .expect("duplicate snapshot is idempotent");
        ledger
            .record_native_overage(binding, io_id, vector(1))
            .expect("lower snapshot cannot reduce observed debt");
        assert_eq!(ledger.snapshot().expect("snapshot").used, vector(3));
        assert_eq!(
            ledger.snapshot().expect("snapshot").native_overage_debt,
            Metric::Known(vector(2))
        );

        ledger
            .record_native_overage(binding, io_id, vector(4))
            .expect("increased cumulative snapshot");
        assert_eq!(ledger.snapshot().expect("snapshot").used, vector(5));
        assert_eq!(
            ledger.snapshot().expect("snapshot").native_overage_debt,
            Metric::Known(vector(4))
        );
        assert!(ledger.snapshot().expect("snapshot").native_overage_fenced);
        drop(reservation);
        let after_drop = ledger.snapshot().expect("charge survives reservation drop");
        assert_eq!(after_drop.held, 1);
        assert_eq!(after_drop.used, vector(5));
    }

    #[test]
    fn native_overage_rejects_a_foreign_reservation_binding() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(10))).expect("ledger fixture");
        let foreign =
            ResourceLedger::new(1, Metric::Known(vector(10))).expect("foreign ledger fixture");
        let (reservation, _cleanup) = foreign
            .reserve(demand(1, false))
            .expect("foreign reservation");
        assert!(matches!(
            ledger.record_native_overage(reservation.binding, Uuid::new_v4(), vector(1)),
            Err(AdmissionRefusal::ReceiptMismatch)
        ));
        let snapshot = ledger.snapshot().expect("snapshot");
        assert_eq!(snapshot.used, vector(0));
        assert_eq!(snapshot.native_overage_debt, Metric::Known(vector(0)));
        assert!(!snapshot.native_overage_fenced);
    }

    #[test]
    fn native_overage_overflow_fences_and_retains_original_charge() {
        let ledger =
            ResourceLedger::new(1, Metric::Known(vector(u64::MAX))).expect("ledger fixture");
        let (reservation, _cleanup) = ledger
            .reserve(demand(u64::MAX, false))
            .expect("maximum reservation");
        assert!(matches!(
            ledger.record_native_overage(reservation.binding, Uuid::new_v4(), vector(1)),
            Err(AdmissionRefusal::ArithmeticOverflow)
        ));
        drop(reservation);

        let snapshot = ledger.snapshot().expect("overflow snapshot");
        assert_eq!(snapshot.used, vector(u64::MAX));
        assert_eq!(snapshot.held, 1);
        assert_eq!(
            snapshot.native_overage_debt,
            Metric::Unknown(UnknownReason::Unbounded)
        );
        assert!(snapshot.native_overage_fenced);
        assert!(matches!(
            ledger.reserve(demand(1, false)),
            Err(AdmissionRefusal::Unavailable)
        ));
    }

    #[test]
    fn native_overage_fence_survives_cap_refresh_and_reservation_release() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(10))).expect("ledger fixture");
        let (mut reservation, cleanup) = ledger.reserve(demand(1, false)).expect("reservation");
        reservation.mark_spawn_possible().expect("spawn custody");
        ledger
            .record_native_overage(reservation.binding, Uuid::new_v4(), vector(1))
            .expect("observed overage");
        ledger
            .update_hard_cap(2, Metric::Known(vector(100)))
            .expect("cap refresh");
        cleanup
            .close(PhysicalCloseReceipt {
                binding: cleanup.binding,
                #[cfg(target_os = "linux")]
                _recovered_r: None,
            })
            .expect("physical close releases reservation");

        let snapshot = ledger.snapshot().expect("snapshot after close");
        assert_eq!(snapshot.held, 0);
        assert!(snapshot.native_overage_fenced);
        assert!(matches!(
            ledger.reserve(WorkloadDemand {
                limit_epoch: 2,
                ..demand(1, false)
            }),
            Err(AdmissionRefusal::Unavailable)
        ));
    }

    #[test]
    fn simultaneous_reservations_never_split_hard_dimensions() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(1))).expect("ledger fixture");
        let barrier = std::sync::Barrier::new(8);
        let successes: usize = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    let ledger = ledger.clone();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        let Ok((mut reservation, _cleanup)) = ledger.reserve(demand(1, false))
                        else {
                            return 0;
                        };
                        reservation.mark_spawn_possible().expect("spawn custody");
                        drop(reservation); // UnknownHeld still occupies every dimension.
                        1
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("reservation contender"))
                .sum()
        });
        assert_eq!(successes, 1);
        assert_eq!(ledger.snapshot().expect("atomic snapshot").used, vector(1));
    }

    #[test]
    fn mismatched_receipt_cannot_release_or_destroy_reconciliation_authority() {
        let first = ResourceLedger::new(1, Metric::Known(vector(1))).expect("first ledger");
        let second = ResourceLedger::new(1, Metric::Known(vector(1))).expect("second ledger");
        let (mut reservation, authority) =
            first.reserve(demand(1, false)).expect("first reservation");
        let (_other_reservation, other_authority) =
            second.reserve(demand(1, false)).expect("other reservation");
        reservation.mark_spawn_possible().expect("spawn custody");
        drop(reservation);
        assert_eq!(
            authority
                .close(PhysicalCloseReceipt {
                    binding: other_authority.binding,
                    #[cfg(target_os = "linux")]
                    _recovered_r: None,
                })
                .map_err(|rejected| rejected.reason),
            Err(AdmissionRefusal::ReceiptMismatch)
        );
        assert_eq!(
            first
                .snapshot()
                .expect("wrong-receipt snapshot")
                .unknown_held,
            1
        );
        authority
            .close(PhysicalCloseReceipt {
                binding: authority.binding,
                #[cfg(target_os = "linux")]
                _recovered_r: None,
            })
            .expect("matching closure after refusal");
        assert_eq!(first.snapshot().expect("closed snapshot").held, 0);
    }

    fn family_roles(count: usize, trial: bool) -> Vec<FamilyRoleDemand<'static>> {
        [FamilyRole::Video, FamilyRole::Audio, FamilyRole::Companion]
            .into_iter()
            .take(count)
            .map(|role| FamilyRoleDemand {
                role,
                demand: rootless_demand(1, trial),
                retained: None,
            })
            .collect()
    }

    #[test]
    fn adaptive_overlap_is_atomic_for_four_and_six_roles() {
        for count in [2, 3] {
            let ledger = ResourceLedger::new(1, Metric::Known(vector(6))).expect("ledger");
            let first = ledger.new_family().expect("first family");
            let second = ledger.new_family().expect("second family");
            let roles = family_roles(count, true);
            let mut owned = ledger
                .reserve_families(&[
                    FamilyDemand {
                        identity: first,
                        roles: &roles,
                    },
                    FamilyDemand {
                        identity: second,
                        roles: &roles,
                    },
                ])
                .expect("complete overlap");
            assert_eq!(owned.len(), count * 2);
            assert_eq!(
                ledger.snapshot().expect("snapshot").used,
                without_root((count * 2) as u64)
            );
            for (reservation, _) in &mut owned {
                reservation.mark_spawn_possible().expect("spawn");
            }
            let (last, last_cleanup) = owned.pop().expect("last trial role");
            drop(owned); // Uncertain siblings retain the one graph trial claim.
            drop(last);
            last_cleanup
                .close(PhysicalCloseReceipt {
                    binding: last_cleanup.binding,
                    #[cfg(target_os = "linux")]
                    _recovered_r: None,
                })
                .expect("one confirmed role");
            assert!(ledger.snapshot().expect("partial closure").trial_held);
            assert!(matches!(
                ledger.reserve(demand(1, true)),
                Err(AdmissionRefusal::TrialAlreadyHeld)
            ));
        }
    }

    #[test]
    fn overlap_rejects_seventh_role_third_family_and_overflow_without_mutation() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(6))).expect("ledger");
        let identities = [
            ledger.new_family().expect("family"),
            ledger.new_family().expect("family"),
            ledger.new_family().expect("family"),
        ];
        let roles = family_roles(3, false);
        let third = family_roles(1, false);
        assert!(matches!(
            ledger.reserve_families(&[
                FamilyDemand {
                    identity: identities[0],
                    roles: &roles
                },
                FamilyDemand {
                    identity: identities[1],
                    roles: &roles
                },
                FamilyDemand {
                    identity: identities[2],
                    roles: &third
                },
            ]),
            Err(AdmissionRefusal::InvalidBundle)
        ));
        let mut four = family_roles(3, false);
        four.push(FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: demand(1, false),
            retained: None,
        });
        assert!(matches!(
            ledger.reserve_families(&[FamilyDemand {
                identity: identities[0],
                roles: &four
            }]),
            Err(AdmissionRefusal::InvalidBundle)
        ));
        let mut huge = family_roles(2, false);
        huge[0].demand = demand(u64::MAX, false);
        ledger
            .update_hard_cap(2, Metric::Known(vector(u64::MAX)))
            .expect("cap");
        for role in &mut huge {
            role.demand.limit_epoch = 2;
        }
        assert!(matches!(
            ledger.reserve_families(&[FamilyDemand {
                identity: identities[0],
                roles: &huge
            }]),
            Err(AdmissionRefusal::ArithmeticOverflow)
        ));
        assert_eq!(ledger.snapshot().expect("unchanged").held, 0);
    }

    #[test]
    fn shared_retained_role_is_counted_once_and_never_rebound() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(3))).expect("ledger");
        let first = ledger.new_family().expect("first family");
        let second = ledger.new_family().expect("second family");
        let initial = [FamilyRoleDemand {
            role: FamilyRole::Audio,
            demand: rootless_demand(1, false),
            retained: None,
        }];
        let mut audio = ledger
            .reserve_families(&[FamilyDemand {
                identity: first,
                roles: &initial,
            }])
            .expect("shared audio");
        let (audio, _) = audio.first_mut().expect("audio role");
        audio.mark_spawn_possible().expect("audio spawn");
        let roles = [
            FamilyRoleDemand {
                role: FamilyRole::Video,
                demand: rootless_demand(1, false),
                retained: None,
            },
            FamilyRoleDemand {
                role: FamilyRole::Audio,
                demand: rootless_demand(1, false),
                retained: Some(audio.retained_role()),
            },
        ];
        let owned = ledger
            .reserve_families(&[
                FamilyDemand {
                    identity: first,
                    roles: &roles,
                },
                FamilyDemand {
                    identity: second,
                    roles: &roles,
                },
            ])
            .expect("two missing videos only");
        assert_eq!(owned.len(), 2);
        assert_eq!(ledger.snapshot().expect("all roles").used, without_root(3));
        assert_eq!(
            ledger
                .inner
                .lock()
                .expect("state")
                .entries
                .get(&audio.binding.reservation)
                .expect("audio")
                .family_role,
            Some((first, FamilyRole::Audio))
        );
        assert!(matches!(
            ledger.reserve_families(&[FamilyDemand {
                identity: second,
                roles: &roles
            }]),
            Err(AdmissionRefusal::InvalidBundle)
        ));
        assert_eq!(
            ledger.snapshot().expect("duplicate refused").used,
            without_root(3)
        );
        drop(owned); // Never spawned: only the original audio remains.
        assert_eq!(
            ledger.snapshot().expect("no-spawn refund").used,
            without_root(1)
        );
    }

    #[test]
    fn family_identity_retained_cost_and_physical_zero_are_not_waived() {
        let ledger = ResourceLedger::new(1, Metric::Known(vector(0))).expect("zero physical cap");
        let foreign = ResourceLedger::new(1, Metric::Known(vector(10))).expect("foreign ledger");
        let family = ledger.new_family().expect("family");
        let roles = family_roles(1, false);
        assert!(matches!(
            ledger.reserve_families(&[FamilyDemand {
                identity: family,
                roles: &roles
            }]),
            Err(AdmissionRefusal::HardLimit(ResourceDimension::Cpu))
        ));
        assert!(matches!(
            ledger.reserve_families(&[FamilyDemand {
                identity: foreign.new_family().expect("foreign family"),
                roles: &roles
            }]),
            Err(AdmissionRefusal::InvalidBundle)
        ));
        let (_reservation, _) = foreign
            .reserve(demand(1, false))
            .expect("foreign reservation");
        let changed = [FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: demand(2, false),
            retained: Some(_reservation.retained_role()),
        }];
        assert!(matches!(
            ledger.reserve_families(&[FamilyDemand {
                identity: family,
                roles: &changed
            }]),
            Err(AdmissionRefusal::ReceiptMismatch)
        ));
        assert_eq!(ledger.snapshot().expect("unchanged zero cap").held, 0);
    }
}

#[cfg(test)]
#[path = "adaptive_resources/claim_tests.rs"]
mod claim_tests;

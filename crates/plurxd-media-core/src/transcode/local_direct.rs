//! One admitted local file owner per raw response. The manager retains the
//! original worker until it joins, then settles the same core owner after its
//! rich application entry and nonclone memory lease have been destroyed.

use super::TranscodeManager;
use futures_util::FutureExt;
use plurx_core::adaptive_resources::runtime::direct_source::{
    DirectSourceApplication, DirectSourceApplicationWorker, DirectSourceBinding, DirectSourceBody,
    DirectSourceError, DirectSourceOwner, DirectSourceRequest, DirectSourceRetirementTicket,
};
use plurx_core::adaptive_resources::{ResourceVector, WorkloadDemand};
use plurx_core::domain::MediaFile;
use plurx_core::process::observation::{Metric, UnknownReason};
use plurx_core::resource_observation::{
    ServiceObservation, ServiceUnit, ServiceWindow, WorkPhase, WorkSample,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;

const MAX_LOCAL_DIRECT_OWNERS: usize = 64;
type SharedTicket = Arc<SettlingTicket>;

/// The retirement ticket a settling slot finishes, with the flag its settle
/// task sets on success before it wakes the manager.
struct SettlingTicket {
    ticket: AsyncMutex<DirectSourceRetirementTicket>,
    returned: AtomicBool,
    wake: Arc<Notify>,
}

pub(crate) struct LocalDirectOwners {
    // Fixed inline controller slots do not grow or retain refundable heap.
    entries: Mutex<[Option<LocalDirectRecord>; MAX_LOCAL_DIRECT_OWNERS]>,
    last_service_generation: AtomicU64,
    // Woken when an original worker or settle task returns, so its slot is
    // reconciled at once instead of on the next maintenance tick. Every
    // range request of a direct play holds a slot until it is reconciled.
    returned: Arc<Notify>,
}
impl Default for LocalDirectOwners {
    fn default() -> Self {
        Self {
            entries: Mutex::new(std::array::from_fn(|_| None)),
            last_service_generation: AtomicU64::new(0),
            returned: Arc::new(Notify::new()),
        }
    }
}

enum LocalDirectRecord {
    Active {
        entry: Arc<LocalDirectEntry>,
        worker: DirectSourceApplicationWorker,
        protection: crate::admission::ProtectedPlaybackLane,
    },
    Settling {
        ticket: SharedTicket,
        worker: JoinHandle<Result<(), DirectSourceError>>,
        protection: crate::admission::ProtectedPlaybackLane,
    },
}

type LocalDirectEntry = DirectSourceApplication<LocalDirectPayload>;
struct LocalDirectPayload {
    owner: Arc<DirectSourceOwner>,
    body_done: AtomicBool,
    changed: Notify,
    service_generation: Option<u64>,
    service: Mutex<DirectDeliveryService>,
    // Set by the original worker just before it returns its ticket. A woken
    // reconcile can run before Tokio marks that task finished; the flag says
    // to look again rather than wait for the next tick.
    returned: AtomicBool,
    wake: Arc<Notify>,
}

#[derive(Default)]
struct DirectDeliveryService {
    emitted: u64,
    window: ServiceWindow,
}

struct BudgetedWorker<F> {
    future: Pin<Box<F>>,
    _entry: Arc<LocalDirectEntry>,
}
impl<F: Future> Future for BudgetedWorker<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.get_mut().future.as_mut().poll(cx)
    }
}

/// The original response owns this until its Body ends or is dropped.
pub struct LocalDirectGuard(Arc<LocalDirectEntry>);
impl LocalDirectGuard {
    /// The sole Body calls this only when returning a verified charged chunk.
    pub fn note_emitted(&self, bytes: u64, read_deadline: Instant) {
        let Some(generation) = self.0.service_generation else {
            return;
        };
        let Ok(mut service) = self.0.service.lock() else {
            return;
        };
        let at = Instant::now();
        let millis = |span: Duration| i64::try_from(span.as_millis()).unwrap_or(i64::MAX);
        let slack_ms = read_deadline.checked_duration_since(at).map_or_else(
            || -millis(at.saturating_duration_since(read_deadline)),
            millis,
        );
        service.emitted = service.emitted.saturating_add(bytes);
        let completed = service.emitted;
        service.window.observe(WorkSample {
            generation,
            phase: WorkPhase::Producing,
            unit: ServiceUnit::Bytes,
            completed,
            deadline_slack_ms: Metric::Known(slack_ms),
            queued_bytes: Metric::Unknown(UnknownReason::InsufficientEvidence),
            at,
        });
    }
}
impl Drop for LocalDirectGuard {
    fn drop(&mut self) {
        self.0.body_done.store(true, Ordering::Release);
        self.0.changed.notify_waiters();
    }
}

pub struct LocalDirectOpen {
    pub owner: Arc<DirectSourceOwner>,
    pub guard: LocalDirectGuard,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalDirectFailure {
    Unavailable,
    NotFound,
    LengthMismatch,
}
/// A refused direct read is logged with the refusal, the dimension it was
/// classified under (the same label and unknown flag the admission-refusal
/// metric records), and every capacity dimension the node could not
/// measure, so a 503 names its cause even when several are Unknown.
fn admission_refused(
    runtime: &plurx_core::adaptive_resources::runtime::NodeResourceRuntime,
    stage: &'static str,
    typed: Option<plurx_core::adaptive_resources::AdmissionRefusal>,
    refusal: &str,
) -> LocalDirectFailure {
    let accounting = runtime.accounting();
    let (dimension, unknown_ceiling) = crate::cluster_features::classify_ledger_refusal(
        typed,
        accounting.as_ref().ok().map(|snapshot| &snapshot.capacity),
    );
    crate::cluster_features::record_admission_refusal(
        crate::cluster_features::AdmissionPath::LocalDirect,
        dimension,
        unknown_ceiling,
    );
    let (unknown, observation_age_ms) = accounting.map_or_else(
        |error| (format!("ledger unavailable: {error:?}"), String::new()),
        |snapshot| {
            (
                snapshot.capacity.describe_unknown(),
                format!("{:?}", snapshot.capacity_observation_age_ms),
            )
        },
    );
    log_admission_refused(
        stage,
        refusal,
        dimension,
        unknown_ceiling,
        &unknown,
        &observation_age_ms,
    );
    LocalDirectFailure::Unavailable
}

/// The warning `admission_refused` emits, given the classification the
/// admission-refusal metric recorded for the same refusal.
fn log_admission_refused(
    stage: &'static str,
    refusal: &str,
    dimension: crate::cluster_features::AdmissionDimension,
    unknown_ceiling: bool,
    unknown: &str,
    observation_age_ms: &str,
) {
    tracing::warn!(
        target: "plurxd::transcode",
        stage,
        refusal,
        dimension = dimension.label(),
        unknown_ceiling,
        unknown_capacity = %unknown,
        capacity_observation_age_ms = %observation_age_ms,
        "local direct read refused by resource admission"
    );
}

/// Every other step of a local direct open that refuses logs which step it
/// was and the error's class, so a 503 (or 404) names its cause instead of
/// arriving as an anonymous "direct source unavailable".
pub fn direct_refused(
    stage: &'static str,
    error_class: &str,
    outcome: LocalDirectFailure,
) -> LocalDirectFailure {
    tracing::warn!(
        target: "plurxd::transcode",
        stage,
        error_class,
        outcome = ?outcome,
        "local direct read refused"
    );
    outcome
}

impl TranscodeManager {
    fn local_direct_application_bytes() -> Option<u64> {
        use std::mem::{align_of, size_of, size_of_val};
        // ArcInner has two reference counters and the payload. Include
        // conservative field-alignment padding; allocator/Tokio private task
        // headers remain separate framework overhead.
        fn arc_layout<T>() -> Option<usize> {
            let alignment = align_of::<T>().max(align_of::<usize>());
            size_of::<T>()
                .checked_add(2 * size_of::<usize>())?
                .checked_add(3 * (alignment - 1))
        }
        let original = Self::prepare_local_retirement(None);
        let finalizer = Self::finish_local_retirement(None);
        let body_state = size_of::<(
            Arc<DirectSourceOwner>,
            DirectSourceBody,
            LocalDirectGuard,
            u64,
            u64,
        )>();
        let bytes = arc_layout::<LocalDirectEntry>()?
            .checked_add(arc_layout::<SettlingTicket>()?)?
            .checked_add(size_of_val(&original))?
            .checked_add(size_of_val(&finalizer))?
            .checked_add(size_of::<
                BudgetedWorker<Pin<Box<dyn Future<Output = ()> + Send>>>,
            >())?
            .checked_add(body_state)?
            .checked_add(size_of::<LocalDirectOpen>())?;
        u64::try_from(bytes).ok()
    }

    fn spawn_original(entry: Arc<LocalDirectEntry>) -> DirectSourceApplicationWorker {
        let future = Self::prepare_local_retirement(Some(Arc::clone(&entry)));
        let owner = Arc::clone(&entry.owner);
        owner
            .spawn_application_worker(BudgetedWorker {
                future: Box::pin(future),
                _entry: entry,
            })
            .expect("one original sealed local direct worker")
    }

    /// The one direct-source request a local direct play makes: one body of
    /// 64 bounded 64 KiB chunks, charged at the exact minimum footprint of the
    /// retained path, the formatted media id and this module's owners, at the
    /// capacity epoch the caller just refreshed.
    pub(crate) fn local_direct_request(
        binding: DirectSourceBinding,
        file: &MediaFile,
        epoch: u64,
    ) -> Option<DirectSourceRequest> {
        const CHUNK: usize = 64 * 1024;
        const CHUNKS: usize = 64;
        let media_file_id = file.id.to_string();
        let path_len = file.path.to_str()?.len();
        let application_owner_bytes = Self::local_direct_application_bytes()?;
        let memory = DirectSourceRequest::minimum_memory_bytes(
            path_len,
            // Retain and charge the same formatted String allocation.
            media_file_id.capacity(),
            1,
            CHUNK,
            CHUNKS,
            application_owner_bytes,
        )?;
        Some(DirectSourceRequest {
            binding,
            path: file.path.clone(),
            media_file_id,
            scanner_size: file.size,
            scanner_mtime: file.mtime,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    cpu_ns_per_second: 0,
                    peak_memory_bytes: memory,
                    handles: 1,
                    processes: 0,
                    hardware_slots: 0,
                    tuner_slots: 0,
                    scratch_bytes: 0,
                }),
                limit_epoch: epoch,
                trial: false,
            },
            max_bodies: 1,
            chunk_bytes: CHUNK,
            outstanding_chunks: CHUNKS,
            application_owner_bytes,
        })
    }

    /// Register original worker and memory lease before native entry. Failure
    /// after preparation remains in this manager for same-operation cleanup.
    pub async fn open_local_direct(
        self: &Arc<Self>,
        resource_runtime: Option<
            &Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
        >,
        binding: DirectSourceBinding,
        file: &MediaFile,
        deadline: Instant,
    ) -> Result<LocalDirectOpen, LocalDirectFailure> {
        use LocalDirectFailure::Unavailable;
        if file.id <= 0 {
            return Err(direct_refused("request", "invalid file id", Unavailable));
        }
        if Instant::now() >= deadline {
            return Err(direct_refused("request", "deadline elapsed", Unavailable));
        }
        let runtime = resource_runtime
            .ok_or_else(|| direct_refused("capacity", "no resource runtime", Unavailable))?;
        // Taken before the capacity sample: a playback trial can need seconds
        // to clean up and give the lane back, and a sample is good for one.
        let mut protection = self
            .admissions()
            .acquire_protected_playback_lane(deadline)
            .await
            .map_err(|reason| direct_refused("protected lane", reason, Unavailable))?;
        let (owner, entry) = loop {
            // A range that ends as the only one closes the shared read domain, and
            // the next range often arrives while it is still settling. That is a
            // few milliseconds' wait, not a refusal: AVPlayer can keep the sound
            // going and leave the picture frozen after one 503.
            runtime
                .direct_read_domain_open(deadline)
                .await
                .map_err(|error| {
                    admission_refused(runtime, "read domain", None, &error.to_string())
                })?;
            let epoch = runtime
                .refresh_admission_capacity(deadline)
                .await
                .map_err(|refusal| {
                    admission_refused(runtime, "capacity", Some(refusal), &format!("{refusal:?}"))
                })?;
            let request = Self::local_direct_request(binding.clone(), file, epoch)
                .ok_or_else(|| direct_refused("request", "unrepresentable request", Unavailable))?;
            // Claim an inline slot and keep its mutex through synchronous core
            // prepare and original task registration. No await separates them.
            let observe_service = matches!(&request.binding, DirectSourceBinding::Local { .. });
            break {
                let mut entries = self.local_direct_owners.entries.lock().map_err(|_| {
                    direct_refused("owner slot", "owner table poisoned", Unavailable)
                })?;
                let slot = entries
                    .iter_mut()
                    .find(|slot| slot.is_none())
                    .ok_or_else(|| {
                        direct_refused("owner slot", "every owner slot is held", Unavailable)
                    })?;
                let (owner, lease) = match runtime.prepare_direct_source(request, deadline) {
                    Ok(prepared) => prepared,
                    // Another range ended and closed the shared read domain since
                    // the wait above. Nothing was reserved: wait for the next one.
                    Err(error) if error.read_domain_closing() => continue,
                    // A stalled host let the sample expire on its way here.
                    // Nothing was reserved: take another, until the deadline.
                    Err(error)
                        if error.capacity_evidence_expired() && Instant::now() < deadline =>
                    {
                        tracing::debug!(
                            target: "plurxd::transcode",
                            "local direct capacity sample expired before the reservation; \
                             sampling again"
                        );
                        continue;
                    }
                    Err(error) => {
                        return Err(admission_refused(
                            runtime,
                            "reserve",
                            None,
                            &error.to_string(),
                        ))
                    }
                };
                let owner = Arc::new(owner);
                let service_generation = if observe_service {
                    self.local_direct_owners
                        .last_service_generation
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                            last.checked_add(1)
                        })
                        .ok()
                        .map(|last| last + 1)
                } else {
                    None
                };
                let entry = Arc::new(
                    lease
                        .wrap(LocalDirectPayload {
                            owner: Arc::clone(&owner),
                            body_done: AtomicBool::new(false),
                            changed: Notify::new(),
                            service_generation,
                            service: Mutex::new(DirectDeliveryService::default()),
                            returned: AtomicBool::new(false),
                            wake: Arc::clone(&self.local_direct_owners.returned),
                        })
                        .expect("one original local direct payload"),
                );
                drop(lease);
                let worker = Self::spawn_original(Arc::clone(&entry));
                *slot = Some(LocalDirectRecord::Active {
                    entry: Arc::clone(&entry),
                    worker,
                    protection: {
                        protection.arm_physical();
                        protection
                    },
                });
                (owner, entry)
            };
        };
        let guard = LocalDirectGuard(entry);
        if let Err(error) = owner.open(deadline).await {
            let outcome = if owner.known_open_error_kind() == Some(std::io::ErrorKind::NotFound) {
                LocalDirectFailure::NotFound
            } else {
                Unavailable
            };
            return Err(direct_refused("owner.open", &error.to_string(), outcome));
        }
        let length = owner
            .length()
            .map_err(|error| direct_refused("length", &error.to_string(), Unavailable))?;
        if length != file.size.max(0) as u64 {
            return Err(direct_refused(
                "length",
                "length differs from the scanned size",
                LocalDirectFailure::LengthMismatch,
            ));
        }
        owner
            .unchanged()
            .map_err(|error| direct_refused("unchanged", &error.to_string(), Unavailable))?;
        Ok(LocalDirectOpen {
            owner,
            guard,
            length,
        })
    }

    async fn prepare_local_retirement(
        entry: Option<Arc<LocalDirectEntry>>,
    ) -> Result<DirectSourceRetirementTicket, DirectSourceError> {
        let entry = entry.expect("registered local direct worker");
        loop {
            let notification = entry.changed.notified();
            tokio::pin!(notification);
            notification.as_mut().enable();
            if entry.body_done.load(Ordering::Acquire) {
                break;
            }
            notification.await;
        }
        loop {
            match entry
                .owner
                .prepare_retirement(Instant::now() + Duration::from_secs(305))
                .await
            {
                Ok(ticket) => {
                    entry.returned.store(true, Ordering::Release);
                    entry.wake.notify_one();
                    return Ok(ticket);
                }
                Err(_) => {
                    // A bounded waiter timing out does not replace the actual
                    // original worker. It keeps its payload and native owner
                    // while the same cleanup operation becomes joinable.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    async fn finish_local_retirement(
        ticket: Option<SharedTicket>,
    ) -> Result<(), DirectSourceError> {
        let cell = ticket.expect("registered local direct retirement");
        let result = cell
            .ticket
            .lock()
            .await
            .finish_retirement(Instant::now() + Duration::from_secs(305))
            .await;
        // Only a settled ticket wakes the manager: a failed settle is retried
        // on the maintenance tick, not in a loop of wakeups.
        if result.is_ok() {
            cell.returned.store(true, Ordering::Release);
            cell.wake.notify_one();
        }
        result
    }

    /// The signal `reap_loop` waits on to reconcile local direct slots as
    /// soon as one of their tasks returns.
    pub(super) fn local_direct_returned_signal(&self) -> Arc<Notify> {
        Arc::clone(&self.local_direct_owners.returned)
    }

    /// Reconcile after a wakeup until no slot is left whose task has
    /// returned but is not yet finished. That gap is normally the few
    /// instructions between a future's return and Tokio completing its task,
    /// but a preempted worker thread can stretch it, so after a few yields the
    /// loop waits in 1 ms steps (about 50 ms in all) before leaving any
    /// remainder to the maintenance tick.
    pub(super) async fn settle_returned_local_direct(self: &Arc<Self>) {
        for attempt in 0..64 {
            if self.reconcile_local_direct_owners(false) == 0 {
                return;
            }
            if attempt < 8 {
                tokio::task::yield_now().await;
            } else {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    }

    /// Sample only active bodies from the existing fixed owner table.
    /// Body exit removes its service row while original cleanup still owns R.
    pub fn local_direct_service(&self, now: Instant) -> Option<Vec<ServiceObservation>> {
        let entries = self.local_direct_owners.entries.try_lock().ok()?;
        let mut observations = Vec::new();
        for entry in entries.iter().flatten() {
            if let LocalDirectRecord::Active { entry, .. } = entry {
                let service = entry.service.try_lock().ok()?;
                if !entry.body_done.load(Ordering::Acquire) {
                    observations.extend(service.window.snapshot(now));
                }
            }
        }
        Some(observations)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn local_direct_request_fits_for_test(
        binding: DirectSourceBinding,
        file: &MediaFile,
        epoch: u64,
    ) -> bool {
        Self::local_direct_request(binding, file, epoch).is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_local_direct_custody(&self) -> (usize, usize) {
        // Diagnostics never mint completion. Tests drive the same maintenance
        // separately through its actual Arc manager below.
        let entries = self
            .local_direct_owners
            .entries
            .lock()
            .expect("local direct owners");
        (
            entries
                .iter()
                .filter(|slot| matches!(slot, Some(LocalDirectRecord::Active { .. })))
                .count(),
            entries
                .iter()
                .filter(|slot| matches!(slot, Some(LocalDirectRecord::Settling { .. })))
                .count(),
        )
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_drive_local_direct(self: &Arc<Self>) {
        self.reconcile_local_direct_owners(true);
    }

    /// Existing manager maintenance joins only completed original workers.
    /// Unknown results keep the same owner or ticket for another pass.
    /// Returns how many slots have a task that has returned but that Tokio
    /// has not yet marked finished. A failed settle is respawned only on the
    /// maintenance `tick`, never from a wakeup.
    pub(super) fn reconcile_local_direct_owners(self: &Arc<Self>, tick: bool) -> usize {
        enum Transition {
            None,
            HoldUnknown,
            ToSettling(DirectSourceRetirementTicket),
            RetrySettle,
            Remove,
        }
        let mut entries = self
            .local_direct_owners
            .entries
            .lock()
            .expect("local direct owners");
        let mut returning = 0;
        for slot in entries.iter_mut() {
            let transition = match slot.as_mut() {
                Some(LocalDirectRecord::Active { worker, .. }) if worker.is_finished() => {
                    match worker.now_or_never() {
                        Some(Ok(ticket)) => Transition::ToSettling(ticket),
                        Some(_) => Transition::HoldUnknown,
                        None => Transition::None,
                    }
                }
                // A finished settle is joined on the maintenance tick, or on a
                // wakeup only once it has reported success. Joining a failed
                // settle on a wakeup would consume its output while the spent
                // handle stays in the slot, and the next poll would panic.
                Some(LocalDirectRecord::Settling { worker, ticket, .. })
                    if worker.is_finished()
                        && (tick || ticket.returned.load(Ordering::Acquire)) =>
                {
                    match worker.now_or_never() {
                        Some(Ok(Ok(()))) => Transition::Remove,
                        Some(_) => Transition::RetrySettle,
                        None => Transition::None,
                    }
                }
                Some(LocalDirectRecord::Active { entry, .. }) => {
                    if entry.returned.load(Ordering::Acquire) {
                        returning += 1;
                    }
                    Transition::None
                }
                Some(LocalDirectRecord::Settling { ticket, .. }) => {
                    if ticket.returned.load(Ordering::Acquire) {
                        returning += 1;
                    }
                    Transition::None
                }
                None => Transition::None,
            };
            match transition {
                Transition::None => {}
                Transition::HoldUnknown => {
                    // Retain the original failed handle and payload. A new
                    // worker cannot certify the unknown original's closure.
                }
                Transition::ToSettling(ticket) => {
                    // Drop the joined task, rich entry and application lease
                    // before the compact ticket may settle/refund the role.
                    let Some(LocalDirectRecord::Active { protection, .. }) = slot.take() else {
                        unreachable!("only joined direct readers prepare a retirement ticket");
                    };
                    let ticket = Arc::new(SettlingTicket {
                        ticket: AsyncMutex::new(ticket),
                        returned: AtomicBool::new(false),
                        wake: Arc::clone(&self.local_direct_owners.returned),
                    });
                    let worker =
                        tokio::spawn(Self::finish_local_retirement(Some(Arc::clone(&ticket))));
                    *slot = Some(LocalDirectRecord::Settling {
                        ticket,
                        worker,
                        protection,
                    });
                }
                Transition::RetrySettle => {
                    if let Some(LocalDirectRecord::Settling { ticket, worker, .. }) = slot {
                        *worker =
                            tokio::spawn(Self::finish_local_retirement(Some(Arc::clone(ticket))));
                    }
                }
                Transition::Remove => {
                    let Some(LocalDirectRecord::Settling { protection, .. }) = slot.take() else {
                        unreachable!("only settled direct readers release original protection");
                    };
                    protection.known_finished();
                }
            }
        }
        returning
    }
}

#[cfg(test)]
mod tests {
    use crate::cluster_features::AdmissionDimension;
    use std::sync::Arc;

    /// A refused direct read names the dimension and unknown flag the
    /// admission-refusal metric records, besides every Unknown dimension, so
    /// a 503 on a node with several Unknown dimensions still says which one
    /// refused.
    #[test]
    fn admission_refusal_log_names_the_refusing_dimension() {
        let buffer = Arc::new(crate::logbuf::LogBuffer::new(8));
        {
            let _capture = crate::logbuf::capture_for_test(&buffer);
            super::log_admission_refused(
                "prepare",
                "InsufficientEvidence",
                AdmissionDimension::Memory,
                true,
                "memory=Inaccessible, handles=Unbounded",
                "Some(12)",
            );
        }
        let entries = buffer.tail("warn", 8);
        let entry = entries
            .iter()
            .find(|entry| {
                entry
                    .message
                    .contains("local direct read refused by resource admission")
            })
            .expect("the refusal is logged");
        assert_eq!(entry.target, "plurxd::transcode");
        for field in [
            "stage=\"prepare\"",
            "refusal=\"InsufficientEvidence\"",
            "dimension=\"memory\"",
            "unknown_ceiling=true",
            "unknown_capacity=memory=Inaccessible, handles=Unbounded",
        ] {
            assert!(
                entry.message.contains(field),
                "{field} missing from {}",
                entry.message
            );
        }
    }
}

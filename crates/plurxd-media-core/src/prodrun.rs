//! Carrying a [`crate::prodexec::Step`] out against a real child process.
//!
//! [`crate::prodexec`] is pure on purpose: `next_step` decides the single
//! operation a decision needs, `after` says what to believe once it succeeds,
//! and every interleaving rule lives there as a table. This is the thin layer
//! that actually performs the step, and it is thin on purpose too — it decides
//! nothing. It sends the signal the step names, and it routes every belief
//! change back through [`after`], so a reader asking "when does the executor
//! believe X" has exactly one file to read, and it is not this one.
//!
//! Two disciplines from `transcode.rs`'s `apply_ahead_window` are load-bearing
//! here, because this layer exists to repeat that function's correctness
//! without repeating its body:
//!
//! - **The whole signal-then-record sequence runs under the slot lock.** The
//!   idempotence in `next_step` is the first defence against signalling a pid
//!   that is no longer ours; the lock is the second, and there is no third. A
//!   pid is only certainly ours while the locked slot still holds the
//!   [`tokio::process::Child`] un-reaped — the kernel keeps the pid reserved
//!   until `wait`. Retirement transfers it under that lock to one detached
//!   owner, then keeps the slot reserved until successful wait and registered
//!   writer settlement, or the writer task ending without it. Waiters never
//!   hold the slot lock across that barrier.
//! - **Belief is recorded only after the operation succeeds.** A failed
//!   `kill(2)` returns the error and changes nothing — a producer recorded as
//!   stopped that is actually running produces past every horizon; one
//!   recorded as running that is actually stopped never resumes.
//!
//! The `touch` hook is the motion clock. `apply_ahead_window` calls
//! `progress.touch()` before its suspension flag flips, so a watchdog can
//! never observe "running" beside a motion clock that spans time the process
//! was not scheduled — that read would fail a healthy session at the moment of
//! its resume. This layer keeps the same order — signal, touch, belief — on
//! both edges, and never touches when it did not signal: a repeated `Stop`
//! against an already-stopped belief must not reset a watchdog's clock, for
//! the same reason `apply_ahead_window`'s `want_suspend == suspended` guard
//! exists. The hook is a closure so the caller can pass its own clock in
//! without this module learning anything about session internals.
//!
//! [`Step::Terminate`] and [`Step::Restart`] send SIGKILL and await the owned
//! child reaper and registered writer barrier. A stopped process does not run a
//! `SIGTERM` handler until something continues it, so terminating a suspended
//! producer politely is a wait that never ends. What this layer cannot do is
//! spawn — the command line belongs to the caller — so [`Step::Start`] and the
//! respawn half of [`Step::Restart`] come back as [`Performed::NeedsSpawn`],
//! and [`ProducerSlot::attach`] records the spawn once it has happened.

use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex, Weak,
    },
};

use tokio::process::Child;
use tokio::sync::OwnedMutexGuard;
use tokio::sync::{Mutex, Notify};

use crate::prodexec::{after, Producer, Step, Termination};

mod owned;
mod physical;
use physical::ProducerChild;

/// Identity minted only while attaching an actual job-owned producer.
/// It has no wire representation and cannot be constructed from an epoch.
#[derive(Clone)]
pub struct ProducerRegistration(Arc<GenerationLifetime>);

struct GenerationLifetime {
    source_input: StdMutex<Option<crate::source_input::SourceInput>>,
    identity: Arc<()>,
    writers: Mutex<Option<RegisteredWriters>>,
    receipt: StdMutex<Option<ConfirmedProducerReap>>,
    exit_status: StdMutex<Option<std::process::ExitStatus>>,
    child_exited: Notify,
    settled: Notify,
    retirement: tokio_util::sync::CancellationToken,
}

/// Owned only by the actual stdout/diagnostic task, so it lives and dies with
/// that task and the pipes it writes from. Dropping without settlement means
/// the task panicked or returned early: nothing of it can still be writing, so
/// the reaper records the abandonment on the receipt and releases as usual.
pub(crate) struct ProducerWriters(tokio::sync::oneshot::Sender<()>);
impl ProducerWriters {
    pub(crate) fn settled(self) {
        let _ = self.0.send(());
    }
}

enum RegisteredWriters {
    Barrier(tokio::sync::oneshot::Receiver<()>),
    Task(tokio::task::JoinHandle<()>),
}

impl RegisteredWriters {
    async fn join(self) -> WriterSettlement {
        let abandoned = match self {
            Self::Barrier(receiver) => receiver.await.is_err(),
            Self::Task(task) => task.await.is_err(),
        };
        if abandoned {
            WriterSettlement::Abandoned
        } else {
            WriterSettlement::Settled
        }
    }
}

/// How a registered generation's writer barrier ended. Either way the writer
/// is gone; the difference is a failure of that writer, never a reason to keep
/// holding the child's job or admission for an owner that no longer exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriterSettlement {
    /// The actual owned task returned, or a legacy writer settled its barrier.
    Settled,
    /// The actual owned task failed, or a legacy writer dropped its barrier.
    Abandoned,
}

/// Minted inside the detached process owner after successful wait and ended
/// writers. It proves one producer generation, not viewer or DB retirement.
#[derive(Clone)]
pub(crate) struct ConfirmedProducerReap {
    identity: Arc<()>,
    writers: WriterSettlement,
    exit_status: std::process::ExitStatus,
}
impl ConfirmedProducerReap {
    pub(crate) fn exit_success(&self) -> bool {
        self.exit_status.success()
    }
    pub(crate) fn matches(&self, generation: &ProducerRegistration) -> bool {
        Arc::ptr_eq(&self.identity, &generation.0.identity)
    }
    /// Whether this generation's writer settled or was abandoned.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn writers(&self) -> WriterSettlement {
        self.writers
    }
}
impl ProducerRegistration {
    /// Actual wait outcome only; this does not release writers, source input,
    /// admission or the child job and is not a physical settlement receipt.
    pub(crate) async fn wait_child_exit(&self) -> std::process::ExitStatus {
        loop {
            let changed = self.0.child_exited.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(status) = *self.0.exit_status.lock().expect("producer exit status") {
                return status;
            }
            changed.await;
        }
    }
    /// Stops only acquisition of new publication locks. Actual writes must
    /// settle before the writer barrier releases this generation's resources.
    pub(crate) fn retirement(&self) -> tokio_util::sync::CancellationToken {
        self.0.retirement.clone()
    }

    pub(crate) fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// A detached viewer can retain its exact old generation even after the
    /// slot moves on. Cancellation drops only the waiter, never the reaper.
    pub(crate) async fn wait_confirmed_reap(&self) -> ConfirmedProducerReap {
        loop {
            let changed = self.0.settled.notified();
            if let Some(receipt) = self.confirmed_reap() {
                return receipt;
            }
            changed.await;
        }
    }
    pub(crate) fn confirmed_reap(&self) -> Option<ConfirmedProducerReap> {
        self.0
            .receipt
            .lock()
            .expect("producer receipt lock")
            .clone()
    }
}

struct ReapOperation {
    finished: AtomicBool,
    changed: Notify,
}
impl ReapOperation {
    async fn wait(&self) {
        loop {
            let changed = self.changed.notified();
            if self.finished.load(Ordering::Acquire) {
                return;
            }
            changed.await;
        }
    }
}

/// The fault/await seam uses the same owned child in production and tests.
pub(crate) trait ProducerReapHooks: Send + Sync {
    fn wait<'a>(
        &'a self,
        child: &'a mut Child,
    ) -> Pin<Box<dyn Future<Output = io::Result<std::process::ExitStatus>> + Send + 'a>>;
}
struct ActualProducerWait;
impl ProducerReapHooks for ActualProducerWait {
    fn wait<'a>(
        &'a self,
        child: &'a mut Child,
    ) -> Pin<Box<dyn Future<Output = io::Result<std::process::ExitStatus>> + Send + 'a>> {
        Box::pin(child.wait())
    }
}

#[allow(clippy::too_many_arguments)]
fn owned_reap(
    mut child: ProducerChild,
    child_job: Option<crate::process_control::ChildJob>,
    resources: Option<Box<dyn Send>>,
    generation: Option<ProducerRegistration>,
    hooks: Arc<dyn ProducerReapHooks>,
    inner: Weak<Mutex<Inner>>,
    next: Producer,
    kill_first: bool,
) -> Arc<ReapOperation> {
    let operation = Arc::new(ReapOperation {
        finished: AtomicBool::new(false),
        changed: Notify::new(),
    });
    let completed = Arc::clone(&operation);
    if kill_first {
        if let Some(generation) = generation.as_ref() {
            generation.0.retirement.cancel();
        }
    }
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move{
            // One owned task retains admission and descendant ownership across
            // retries and cancellation. Errors never mint a reap receipt.
            let mut failures=0u64;
            if kill_first { let _ = child.start_kill().await; }
            let mut force_kill=kill_first;
            let exit_status=loop {
                let outcome=if !force_kill {
                    if let Some(generation)=generation.as_ref() {
                        tokio::select! { biased;
                            ()=generation.0.retirement.cancelled()=>{force_kill=true;let _=child.start_kill().await;continue;},
                            outcome=child.wait(hooks.as_ref())=>outcome,
                        }
                    } else { child.wait(hooks.as_ref()).await }
                } else { child.wait(hooks.as_ref()).await };
                match outcome {
                    Ok(status)=>break status,
                    Err(error)=>{
                        if failures==0 {tracing::warn!(target:"plurxd::prodrun",%error,"producer wait failed; admission retained");}
                        failures=failures.saturating_add(1);
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        let _=child.start_kill().await;
                    }
                }
            };
            if let Some(generation)=generation.as_ref() {
                *generation.0.exit_status.lock().expect("producer exit status")=Some(exit_status);
                generation.0.child_exited.notify_waiters();
            }
            let mut writers=WriterSettlement::Settled;
            if let Some(generation)=generation.as_ref(){
                let registered=generation.0.writers.lock().await.take();
                if let Some(registered)=registered {
                    writers=registered.join().await;
                    if writers==WriterSettlement::Abandoned {
                        tracing::error!(target:"plurxd::prodrun","producer writer task ended without confirming settlement; releasing its reaped generation");
                    }
                }
            }
            // Graph-backed generations require the ACTUAL registered task joins,
            // independently of any sender's settlement/drop. Physical capacity
            // remains core-owned UnknownHeld even after this narrow event.
            let mut join_failures = 0u64;
            loop {
                match child.join_graph_writers().await {
                    Ok(settlement) => {
                        if settlement == WriterSettlement::Abandoned {
                            writers = settlement;
                        }
                        break;
                    }
                    Err(error) => {
                        if join_failures == 0 {
                            tracing::warn!(target:"plurxd::prodrun",%error,"producer graph joins unfinished; custody retained");
                        }
                        join_failures = join_failures.saturating_add(1);
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
            if let Some(generation)=generation.as_ref() {
                let input={generation.0.source_input.lock().expect("producer source input").take()};
                if let Some(input)=input {
                    if let Err(error)=input.close_and_wait().await {
                        tracing::error!(%error,"producer source input could not settle; retaining physical resources");
                        std::future::pending::<()>().await;
                    }
                }
            }
            drop(child_job);
            drop(resources);
            if let Some(generation)=generation {
                *generation.0.receipt.lock().expect("producer receipt lock")=Some(ConfirmedProducerReap{identity:Arc::clone(&generation.0.identity),writers,exit_status});
                generation.0.settled.notify_waiters();
            }
            if let Some(inner)=inner.upgrade(){
                let mut state=inner.lock().await;
                if state.reaping.as_ref().is_some_and(|active|Arc::ptr_eq(active,&completed)){
                    state.reaping=None;
                    state.registration=None;
                    state.belief=next;
                }
            }
            completed.finished.store(true,Ordering::Release);
            completed.changed.notify_waiters();
        });
    } else {
        // Runtime shutdown cannot confirm a wait. Retain the bounded owner's
        // resources until process exit; never advertise an unproven release.
        if let ProducerChild::Legacy(child) = &mut child {
            let _ = child.start_kill();
        }
        std::mem::forget((child, child_job, resources, generation));
    }
    operation
}

/// One producer slot: the child (if any) and the recorded belief about it.
///
/// The lock is the second defence named above; every operation holds it
/// across the whole signal-then-record sequence, so no step can act on a
/// child another step is in the middle of reaping.
pub struct ProducerSlot {
    inner: Arc<Mutex<Inner>>,
}

/// Exclusive custody of a genuinely empty producer slot, acquired before spawn.
/// Keeping the guard through preparation prevents another start from racing
/// attachment. It never waits for an existing child's writer/reaper barrier.
pub(crate) struct EmptyProducerSlot(OwnedMutexGuard<Inner>);

#[cfg(unix)]
impl EmptyProducerSlot {
    pub(crate) fn attach_registered_job_owned(
        mut self,
        child: Child,
        child_job: crate::process_control::ChildJob,
        at: u32,
        resources: Box<dyn Send>,
    ) -> (ProducerRegistration, ProducerWriters) {
        let (registration, writers) = registered_generation();
        self.0.child = Some(ProducerChild::Legacy(child));
        self.0.child_job = Some(child_job);
        self.0.resources = Some(resources);
        self.0.registration = Some(registration.clone());
        self.0.belief = after(self.0.belief, Step::Start { at });
        (registration, writers)
    }
}

fn registered_generation() -> (ProducerRegistration, ProducerWriters) {
    registered_generation_with_source(None)
}
/// A registration no child was attached under, for a ledger test that only
/// records one.
#[cfg(any(test, feature = "test-support"))]
pub fn unattached_registration() -> ProducerRegistration {
    registered_generation().0
}
fn registered_generation_with_source(
    source_input: Option<crate::source_input::SourceInput>,
) -> (ProducerRegistration, ProducerWriters) {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    (
        new_registration(Some(RegisteredWriters::Barrier(receiver)), source_input),
        ProducerWriters(sender),
    )
}

fn new_registration(
    writers: Option<RegisteredWriters>,
    source_input: Option<crate::source_input::SourceInput>,
) -> ProducerRegistration {
    ProducerRegistration(Arc::new(GenerationLifetime {
        source_input: StdMutex::new(source_input),
        identity: Arc::new(()),
        writers: Mutex::new(writers),
        receipt: StdMutex::new(None),
        exit_status: StdMutex::new(None),
        child_exited: Notify::new(),
        settled: Notify::new(),
        retirement: tokio_util::sync::CancellationToken::new(),
    }))
}

struct Inner {
    child: Option<ProducerChild>,
    /// Windows descendant ownership follows the exact child through reap.
    /// On Unix this is a zero-sized proof that the shared spawn path was used.
    child_job: Option<crate::process_control::ChildJob>,
    /// Capacity follows the exact child, not its pipe reader or epoch.
    resources: Option<Box<dyn Send>>,
    belief: Producer,
    registration: Option<ProducerRegistration>,
    reaping: Option<Arc<ReapOperation>>,
    hooks: Arc<dyn ProducerReapHooks>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            owned_reap(
                child,
                self.child_job.take(),
                self.resources.take(),
                self.registration.take(),
                Arc::clone(&self.hooks),
                Weak::new(),
                self.belief,
                true,
            );
        }
    }
}

/// What the caller must do because this layer cannot: spawn a new child.
#[derive(Debug, PartialEq, Eq)]
pub enum Performed {
    /// The step is fully carried out and the belief already reflects it.
    Done,
    /// The old child (if any) is killed and reaped, and the slot is empty.
    /// The caller spawns a producer positioned at plan index `at`, then calls
    /// [`ProducerSlot::attach`]. Until it does, the belief honestly says
    /// absent — a spawn that has not happened is not recorded.
    NeedsSpawn { at: u32 },
}

/// Outcome of this exact slot-locked execution, separate from the unchanged
/// caller acknowledgment. Replayed Stop/Resume do not send a signal or create
/// a fresh resource-observation event. This is not native closure authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepEffect {
    Performed,
    Unchanged,
}

impl ProducerSlot {
    /// An empty slot: no child, and the belief [`prodexec`](crate::prodexec)
    /// starts from — absent, having produced nothing.
    pub fn new() -> ProducerSlot {
        ProducerSlot {
            inner: Arc::new(Mutex::new(Inner {
                child: None,
                child_job: None,
                resources: None,
                registration: None,
                reaping: None,
                hooks: Arc::new(ActualProducerWait),
                belief: Producer::Absent {
                    produced_through: None,
                },
            })),
        }
    }

    /// Reserve a ready slot before starting any new child. Busy/reaping slots
    /// refuse immediately; cancellation never has to await predecessor writers.
    pub(crate) fn try_reserve_empty(&self) -> io::Result<EmptyProducerSlot> {
        let state = Arc::clone(&self.inner)
            .try_lock_owned()
            .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "producer slot is not ready"))?;
        if state.child.is_some() || state.reaping.is_some() || state.resources.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "producer slot is not ready",
            ));
        }
        Ok(EmptyProducerSlot(state))
    }

    /// Nonblocking diagnostic read; contention means unknown, never authority.
    pub fn try_belief(&self) -> Option<Producer> {
        self.inner.try_lock().ok().map(|state| state.belief)
    }

    /// What the executor currently believes about the producer process.
    pub async fn belief(&self) -> Producer {
        self.inner.lock().await.belief
    }

    #[cfg(test)]
    async fn owns_child_job(&self) -> bool {
        self.inner.lock().await.child_job.is_some()
    }

    #[cfg(test)]
    pub(crate) async fn owns_registered_writer_task(&self) -> bool {
        let state = self.inner.lock().await;
        let Some(registration) = state.registration.as_ref() else {
            return false;
        };
        let writers = registration.0.writers.lock().await;
        matches!(writers.as_ref(), Some(RegisteredWriters::Task(_)))
    }

    /// Attach a freshly spawned child positioned at `at` — the caller's half
    /// of a [`Performed::NeedsSpawn`]. Records the belief via [`after`], as
    /// the successful completion of the `Start` this spawn is.
    #[cfg(test)]
    pub async fn attach(&self, child: Child, at: u32) {
        self.attach_owned(child, at, None).await;
    }

    /// Retain admission through confirmed termination, including slot drop.
    #[cfg_attr(not(test), allow(dead_code))]
    pub async fn attach_owned(&self, child: Child, at: u32, resources: Option<Box<dyn Send>>) {
        self.attach_resources(child, None, at, resources).await;
    }

    /// Attach a child together with its descendant-lifetime guard.
    #[cfg(test)]
    pub async fn attach_job_owned(
        &self,
        child: Child,
        child_job: crate::process_control::ChildJob,
        at: u32,
        resources: Option<Box<dyn Send>>,
    ) {
        self.attach_resources(child, Some(child_job), at, resources)
            .await;
    }

    pub(crate) async fn attach_registered_job_owned(
        &self,
        child: Child,
        child_job: crate::process_control::ChildJob,
        at: u32,
        resources: Option<Box<dyn Send>>,
    ) -> (ProducerRegistration, ProducerWriters) {
        let (registration, writers) = registered_generation();
        self.attach_resources_registered(
            child,
            Some(child_job),
            at,
            resources,
            Some(registration.clone()),
        )
        .await;
        (registration, writers)
    }
    pub(crate) async fn attach_registered_source_job_owned(
        &self,
        child: Child,
        child_job: crate::process_control::ChildJob,
        at: u32,
        resources: Option<Box<dyn Send>>,
        source_input: Option<crate::source_input::SourceInput>,
    ) -> (ProducerRegistration, ProducerWriters) {
        let (registration, writers) = registered_generation_with_source(source_input);
        self.attach_resources_registered(
            child,
            Some(child_job),
            at,
            resources,
            Some(registration.clone()),
        )
        .await;
        (registration, writers)
    }
    /// Hold the slot's lock, as a step in progress does, until the returned
    /// guard drops.
    #[cfg(test)]
    pub(crate) async fn hold(&self) -> Box<dyn Send> {
        Box::new(Arc::clone(&self.inner).lock_owned().await)
    }

    #[cfg(test)]
    pub(crate) async fn set_reap_hooks(&self, hooks: Arc<dyn ProducerReapHooks>) {
        self.inner.lock().await.hooks = hooks;
    }

    async fn attach_resources(
        &self,
        child: Child,
        child_job: Option<crate::process_control::ChildJob>,
        at: u32,
        resources: Option<Box<dyn Send>>,
    ) {
        self.attach_resources_registered(child, child_job, at, resources, None)
            .await;
    }
    async fn attach_resources_registered(
        &self,
        child: Child,
        child_job: Option<crate::process_control::ChildJob>,
        at: u32,
        resources: Option<Box<dyn Send>>,
        registration: Option<ProducerRegistration>,
    ) {
        loop {
            let mut inner = self.inner.lock().await;
            if let Some(reaping) = inner.reaping.clone() {
                drop(inner);
                reaping.wait().await;
                continue;
            }
            assert!(
                inner.child.is_none(),
                "attach expects the empty slot NeedsSpawn left behind"
            );
            inner.child = Some(ProducerChild::Legacy(child));
            inner.child_job = child_job;
            inner.resources = resources;
            inner.registration = registration;
            inner.belief = after(inner.belief, Step::Start { at });
            return;
        }
    }

    /// Record produced-through progress from a running generation's sink.
    ///
    /// Only a producer believed `Running` advances — progress reported by a
    /// generation the executor no longer believes in (killed, reaped, or
    /// replaced) must not resurrect a belief `after` already settled. The
    /// value only ever moves forward, because a generation's segments leave
    /// the segmenter in plan order and a late report must not walk the
    /// frontier back.
    pub async fn produced(&self, through: u32) {
        let mut inner = self.inner.lock().await;
        if let Producer::Running {
            produced_through, ..
        } = &mut inner.belief
        {
            *produced_through = Some(produced_through.map_or(through, |sofar| sofar.max(through)));
        }
    }

    /// Perform one step. Signals are sent under the slot lock; belief is
    /// updated only after the operation succeeds, and only through [`after`].
    ///
    /// `touch` is the caller's motion clock (`progress.touch()` on the live
    /// path). It runs after a successful SIGSTOP or SIGCONT and before the
    /// belief flips — a failed operation must not move the clock, and no
    /// observer may see the new belief beside a clock that predates it — and
    /// it never runs when nothing was signalled.
    ///
    /// A signalling step with no child attached is an error and leaves the
    /// belief exactly as it was: the belief and the slot disagreeing is the
    /// caller's bug, and recording an operation that did not happen would
    /// paper over it in the worst possible way.
    #[cfg(test)]
    pub async fn perform(&self, step: Step, touch: impl FnOnce()) -> io::Result<Performed> {
        self.perform_with_effect(step, touch)
            .await
            .map(|(ack, _)| ack)
    }

    /// Report the actual effect selected under the same owned slot lock.
    /// Existing test callers keep the same acknowledgment through perform().
    pub(crate) async fn perform_with_effect(
        &self,
        step: Step,
        touch: impl FnOnce(),
    ) -> io::Result<(Performed, StepEffect)> {
        self.perform_for_generation(None, step, touch).await
    }
    /// Observe only this registered child without transferring its ownership.
    /// Even after exit, admission and job custody remain until retirement and
    /// the registered writer barrier confirm the generation is finished.
    #[cfg(unix)]
    pub(crate) async fn try_wait_registered(
        &self,
        generation: &ProducerRegistration,
    ) -> io::Result<Option<std::process::ExitStatus>> {
        let mut state = self.inner.lock().await;
        if !state
            .registration
            .as_ref()
            .is_some_and(|current| current.same_generation(generation))
            || state.reaping.is_some()
        {
            return Err(no_child());
        }
        state.child.as_mut().ok_or_else(no_child)?.try_wait().await
    }
    /// Storage deletion needs a settled child and every registered writer.
    /// An empty slot is accepted only when no registration or reap is pending.
    pub(crate) async fn retire_storage(&self) -> io::Result<()> {
        loop {
            let mut state = self.inner.lock().await;
            if let Some(operation) = state.reaping.clone() {
                drop(state);
                operation.wait().await;
                continue;
            }
            if let Some(child) = state.child.take() {
                let next = after(
                    state.belief,
                    Step::Terminate {
                        why: Termination::Idle,
                    },
                );
                let operation = owned_reap(
                    child,
                    state.child_job.take(),
                    state.resources.take(),
                    state.registration.clone(),
                    Arc::clone(&state.hooks),
                    Arc::downgrade(&self.inner),
                    next,
                    true,
                );
                state.reaping = Some(Arc::clone(&operation));
                drop(state);
                operation.wait().await;
                continue;
            }
            return if state.registration.is_none() {
                Ok(())
            } else {
                Err(no_child())
            };
        }
    }

    /// Start exact-generation retirement without waiting for its own writers.
    /// Returns whether this call acquired the actual process for retirement.
    pub(crate) async fn request_registered_retirement(
        &self,
        generation: &ProducerRegistration,
    ) -> io::Result<bool> {
        generation.0.retirement.cancel();
        self.request_registered_reap(generation, true).await
    }
    /// Wait naturally after all output pipes reach EOF. The same retained
    /// reaper can still be cancelled by exact-generation retirement. Successful
    /// exit is observed before a caller may publish ENDLIST/complete evidence.
    pub(crate) async fn request_registered_completion(
        &self,
        generation: &ProducerRegistration,
    ) -> io::Result<bool> {
        self.request_registered_reap(generation, false).await
    }
    async fn request_registered_reap(
        &self,
        generation: &ProducerRegistration,
        kill: bool,
    ) -> io::Result<bool> {
        let mut state = self.inner.lock().await;
        if !state
            .registration
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.0, &generation.0))
        {
            return if generation.confirmed_reap().is_some() {
                Ok(false)
            } else {
                Err(no_child())
            };
        }
        if state.reaping.is_some() {
            return Ok(false);
        }
        let child = state.child.take().ok_or_else(no_child)?;
        let next = after(
            state.belief,
            Step::Terminate {
                why: Termination::Idle,
            },
        );
        let operation = owned_reap(
            child,
            state.child_job.take(),
            state.resources.take(),
            state.registration.clone(),
            Arc::clone(&state.hooks),
            Arc::downgrade(&self.inner),
            next,
            kill,
        );
        state.reaping = Some(operation);
        Ok(true)
    }
    pub(crate) async fn wait_registered_retirement(
        &self,
        generation: &ProducerRegistration,
    ) -> io::Result<ConfirmedProducerReap> {
        loop {
            if let Some(receipt) = generation.confirmed_reap() {
                return Ok(receipt);
            }
            let state = self.inner.lock().await;
            if !state
                .registration
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&current.0, &generation.0))
            {
                return Err(no_child());
            }
            let operation = state.reaping.clone().ok_or_else(no_child)?;
            drop(state);
            operation.wait().await;
        }
    }
    async fn perform_for_generation(
        &self,
        generation: Option<&ProducerRegistration>,
        step: Step,
        touch: impl FnOnce(),
    ) -> io::Result<(Performed, StepEffect)> {
        let mut inner = loop {
            let state = self.inner.lock().await;
            if let Some(generation) = generation {
                if !state
                    .registration
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(&current.0, &generation.0))
                {
                    return Err(no_child());
                }
            }
            if let Some(reaping) = state.reaping.clone() {
                drop(state);
                reaping.wait().await;
                continue;
            }
            break state;
        };
        match step {
            // Nothing about the process changes; the belief routing still
            // goes through `after` so this file decides nothing.
            Step::Nothing | Step::MakeRoom { .. } | Step::Report { .. } => {
                inner.belief = after(inner.belief, step);
                Ok((Performed::Done, StepEffect::Unchanged))
            }

            Step::Start { at } => {
                if inner.child.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Start against a slot that already holds a child",
                    ));
                }
                // The belief stays absent until `attach` records the spawn.
                Ok((Performed::NeedsSpawn { at }, StepEffect::Performed))
            }

            Step::Stop => {
                // `next_step` never asks to stop a stopped producer; this
                // guard is the same second defence `apply_ahead_window`'s
                // `want_suspend == suspended` check is. No signal, and no
                // touch — a repeat must not reset a watchdog's motion clock.
                if matches!(inner.belief, Producer::Stopped { .. }) {
                    inner.belief = after(inner.belief, step);
                    return Ok((Performed::Done, StepEffect::Unchanged));
                }
                inner
                    .child
                    .as_ref()
                    .ok_or_else(no_child)?
                    .signal(crate::process_control::ProcessSignal::Suspend)
                    .await?;
                touch();
                inner.belief = after(inner.belief, step);
                Ok((Performed::Done, StepEffect::Performed))
            }

            Step::Resume => {
                // Symmetric with `Stop`: already running means no signal.
                if matches!(inner.belief, Producer::Running { .. }) {
                    inner.belief = after(inner.belief, step);
                    return Ok((Performed::Done, StepEffect::Unchanged));
                }
                inner
                    .child
                    .as_ref()
                    .ok_or_else(no_child)?
                    .signal(crate::process_control::ProcessSignal::Resume)
                    .await?;
                // Clock first, belief second, exactly as `apply_ahead_window`
                // resumes: the watchdog must never observe "running" beside a
                // motion clock that still spans the suspension.
                touch();
                inner.belief = after(inner.belief, step);
                Ok((Performed::Done, StepEffect::Performed))
            }

            Step::Terminate { .. } | Step::Restart { .. } => {
                let next = match step {
                    Step::Restart { .. } => after(
                        inner.belief,
                        Step::Terminate {
                            why: Termination::Idle,
                        },
                    ),
                    _ => after(inner.belief, step),
                };
                let Some(child) = inner.child.take() else {
                    return match step {
                        Step::Restart { at } => {
                            Ok((Performed::NeedsSpawn { at }, StepEffect::Performed))
                        }
                        _ => Err(no_child()),
                    };
                };
                let operation = owned_reap(
                    child,
                    inner.child_job.take(),
                    inner.resources.take(),
                    inner.registration.clone(),
                    Arc::clone(&inner.hooks),
                    Arc::downgrade(&self.inner),
                    next,
                    true,
                );
                inner.reaping = Some(Arc::clone(&operation));
                drop(inner);
                operation.wait().await;
                Ok((
                    match step {
                        Step::Restart { at } => Performed::NeedsSpawn { at },
                        _ => Performed::Done,
                    },
                    StepEffect::Performed,
                ))
            }
        }
    }
}

impl Default for ProducerSlot {
    fn default() -> ProducerSlot {
        ProducerSlot::new()
    }
}

fn no_child() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "no child is attached to this producer slot",
    )
}

#[cfg(all(test, unix))]
mod tests {
    #[tokio::test]
    async fn natural_exit_records_real_status_but_retains_input_and_writers_until_ack() {
        for code in [0, 7] {
            let slot = super::ProducerSlot::new();
            let child = tokio::process::Command::new("/bin/sh")
                .args(["-c", &format!("exit {code}")])
                .kill_on_drop(true)
                .spawn()
                .expect("actual child");
            let job = crate::process_control::ChildJob::attach(&child).expect("child job");
            let (registration, writers) =
                slot.attach_registered_job_owned(child, job, 0, None).await;
            slot.request_registered_completion(&registration)
                .await
                .expect("natural completion owner");
            let status = registration.wait_child_exit().await;
            assert_eq!(status.success(), code == 0);
            assert!(
                registration.confirmed_reap().is_none(),
                "exit is not writer/input settlement"
            );
            assert!(
                !registration.retirement().is_cancelled(),
                "natural exit retains final publication fence"
            );
            writers.settled();
            let receipt = registration.wait_confirmed_reap().await;
            assert_eq!(receipt.exit_success(), code == 0);
            assert_eq!(receipt.exit_status.code(), Some(code));
        }
    }
    #[tokio::test]
    async fn late_retirement_cancels_the_same_natural_reaper_and_joins_before_receipt() {
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let job = crate::process_control::ChildJob::attach(&child).expect("child job");
        let (registration, writers) = slot.attach_registered_job_owned(child, job, 0, None).await;
        slot.request_registered_completion(&registration)
            .await
            .expect("natural owner");
        slot.request_registered_retirement(&registration)
            .await
            .expect("cancel existing owner");
        assert!(!registration.wait_child_exit().await.success());
        assert!(registration.confirmed_reap().is_none());
        writers.settled();
        let receipt = registration.wait_confirmed_reap().await;
        assert!(receipt.matches(&registration));
        assert!(!receipt.exit_success());
    }

    #[tokio::test]
    async fn a_vod_generation_carries_a_child_job_until_reap() {
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let child_job = crate::process_control::ChildJob::attach(&child).expect("child job");
        slot.attach_job_owned(child, child_job, 0, None).await;
        assert!(slot.owns_child_job().await);
        slot.perform(
            super::Step::Terminate {
                why: super::Termination::Idle,
            },
            || {},
        )
        .await
        .expect("reap exact producer");
        assert!(!slot.owns_child_job().await);
    }

    #[tokio::test]
    async fn encoded_capacity_is_released_only_after_slot_reap() {
        let admissions = crate::admission::Admissions::new();
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("child pid");
        let permit = admissions
            .try_admit_software(2, 2, crate::admission::Priority::Live)
            .expect("encoder permit");
        slot.attach_owned(child, 0, Some(Box::new(permit))).await;
        assert_eq!(admissions.software_in_use(), 2);
        slot.perform(
            super::Step::Terminate {
                why: super::Termination::Idle,
            },
            || {},
        )
        .await
        .expect("reap exact producer");
        assert_eq!(admissions.software_in_use(), 0);
        assert!(is_reaped(pid).await);
    }

    #[tokio::test]
    async fn dropping_encoded_slot_transfers_capacity_to_its_reaper() {
        let admissions = crate::admission::Admissions::new();
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("child pid");
        let permit = admissions
            .try_admit_software(2, 2, crate::admission::Priority::Live)
            .expect("encoder permit");
        slot.attach_owned(child, 0, Some(Box::new(permit))).await;
        drop(slot);
        // Drop transfers the child and permit together; cancellation of its
        // former task cannot advertise capacity before wait has completed.
        tokio::time::timeout(Duration::from_secs(5), async {
            while admissions.software_in_use() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("owned reaper releases capacity");
        assert!(is_reaped(pid).await);
    }

    #[tokio::test]
    async fn an_abandoned_writer_barrier_still_releases_the_reaped_generation() {
        let admissions = crate::admission::Admissions::new();
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("child pid");
        let child_job = crate::process_control::ChildJob::attach(&child).expect("child job");
        let permit = admissions
            .try_admit_software(2, 2, crate::admission::Priority::Live)
            .expect("encoder permit");
        let (generation, writers) = slot
            .attach_registered_job_owned(child, child_job, 0, Some(Box::new(permit)))
            .await;
        // The writer task is gone without settling: a panic drops its barrier.
        drop(writers);
        assert!(slot
            .request_registered_retirement(&generation)
            .await
            .expect("owned retirement"));
        let receipt = tokio::time::timeout(
            Duration::from_secs(5),
            slot.wait_registered_retirement(&generation),
        )
        .await
        .expect("an abandoned writer never parks the reaper")
        .expect("reaped generation");
        assert!(receipt.matches(&generation));
        assert_eq!(receipt.writers(), super::WriterSettlement::Abandoned);
        assert_eq!(admissions.software_in_use(), 0);
        assert!(is_reaped(pid).await);
        // The slot itself is free again: a respawn attaches instead of
        // waiting on a reaper parked for an owner that no longer exists.
        tokio::time::timeout(Duration::from_secs(5), slot.attach(sleeper(), 0))
            .await
            .expect("the slot is released for the next generation");
        slot.perform(terminate(), || {}).await.expect("cleanup");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn empty_reservation_refuses_a_predecessor_with_held_writers() {
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let job = crate::process_control::ChildJob::attach(&child).expect("child job");
        let (generation, writers) = slot.attach_registered_job_owned(child, job, 0, None).await;
        slot.request_registered_retirement(&generation)
            .await
            .expect("retire predecessor");
        assert!(
            slot.try_reserve_empty().is_err(),
            "held writer cannot admit a new child"
        );
        writers.settled();
        generation.wait_confirmed_reap().await;
        let reservation = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(reservation) = slot.try_reserve_empty() {
                    break reservation;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("confirmed empty slot");
        assert!(
            slot.try_reserve_empty().is_err(),
            "reservation prevents racing attachment"
        );
        drop(reservation);
        assert!(slot.try_reserve_empty().is_ok());
    }

    #[tokio::test]
    async fn a_settled_writer_barrier_is_recorded_as_settled() {
        let slot = super::ProducerSlot::new();
        let child = sleeper();
        let child_job = crate::process_control::ChildJob::attach(&child).expect("child job");
        let (generation, writers) = slot
            .attach_registered_job_owned(child, child_job, 0, None)
            .await;
        writers.settled();
        slot.request_registered_retirement(&generation)
            .await
            .expect("owned retirement");
        let receipt = slot
            .wait_registered_retirement(&generation)
            .await
            .expect("reaped generation");
        assert_eq!(receipt.writers(), super::WriterSettlement::Settled);
    }

    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::time::Duration;

    use crate::prodsched::Hold;

    /// A real child that will sit quietly until killed — the whole point of
    /// these tests is observing real process states, not a mock's.
    fn sleeper() -> Child {
        let mut command = tokio::process::Command::new("sleep");
        command.arg("300").kill_on_drop(true).process_group(0);
        command.spawn().expect("spawn sleep")
    }

    /// The process state letter from `/proc/<pid>/stat` — field three, read
    /// from after the closing paren so a comm with spaces cannot shift it.
    #[cfg(target_os = "linux")]
    async fn proc_state(pid: u32) -> Option<char> {
        let stat = tokio::fs::read_to_string(format!("/proc/{pid}/stat"))
            .await
            .ok()?;
        let (_, rest) = stat.rsplit_once(')')?;
        rest.split_whitespace().next()?.chars().next()
    }

    /// Darwin has no procfs. Its `ps` state column uses the same leading
    /// process-state letters these assertions need (`T`, `S`, and `Z`).
    #[cfg(target_os = "macos")]
    async fn proc_state(pid: u32) -> Option<char> {
        let pid = pid.to_string();
        let output = tokio::process::Command::new("ps")
            .args(["-o", "state=", "-p", &pid])
            .output()
            .await
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .chars()
            .next()
    }

    /// Signal delivery is fast but not instant; poll briefly rather than
    /// asserting against a race with the kernel.
    async fn settles_into(pid: u32, wanted: char) -> bool {
        for _ in 0..500 {
            if proc_state(pid).await == Some(wanted) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    async fn is_reaped(pid: u32) -> bool {
        // After `wait` the kernel forgets the pid entirely — no zombie left.
        for _ in 0..500 {
            let state = proc_state(pid).await;
            if state.is_none() || state == Some('Z') {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    fn stop() -> Step {
        Step::Stop
    }

    fn terminate() -> Step {
        Step::Terminate {
            why: Termination::Idle,
        }
    }

    #[tokio::test]
    async fn a_real_child_is_stopped_resumed_and_reaped_through_the_slot() {
        let slot = ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("a fresh child has a pid");
        slot.attach(child, 0).await;
        assert_eq!(
            slot.belief().await,
            Producer::Running {
                produced_through: None,
                positioned_at: 0
            }
        );

        // Suspend: the process actually enters the stopped state.
        assert_eq!(
            slot.perform(stop(), || {}).await.expect("stop"),
            Performed::Done
        );
        assert!(settles_into(pid, 'T').await, "the child never stopped");
        assert!(matches!(slot.belief().await, Producer::Stopped { .. }));

        // Resume: the process actually leaves it.
        assert_eq!(
            slot.perform(Step::Resume, || {}).await.expect("resume"),
            Performed::Done
        );
        assert!(settles_into(pid, 'S').await, "the child never resumed");
        assert!(matches!(slot.belief().await, Producer::Running { .. }));

        // Terminate: killed, reaped, and remembered as absent.
        assert_eq!(
            slot.perform(terminate(), || {}).await.expect("terminate"),
            Performed::Done
        );
        assert!(is_reaped(pid).await, "the child was never reaped");
        assert_eq!(
            slot.belief().await,
            Producer::Absent {
                produced_through: None
            }
        );
    }

    #[tokio::test]
    async fn a_terminate_reaches_a_child_that_is_stopped() {
        // The reason the step is SIGKILL at all: a stopped process does not
        // run a SIGTERM handler, so this is the case a graceful signal loses.
        let slot = ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("pid");
        slot.attach(child, 0).await;
        slot.perform(stop(), || {}).await.expect("stop");
        assert!(settles_into(pid, 'T').await);

        slot.perform(terminate(), || {}).await.expect("terminate");
        assert!(is_reaped(pid).await, "a stopped child must still die");
        assert_eq!(
            slot.belief().await,
            Producer::Absent {
                produced_through: None
            }
        );
    }

    #[tokio::test]
    async fn a_restart_reaps_the_old_child_and_asks_the_caller_to_spawn() {
        let slot = ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("pid");
        slot.attach(child, 0).await;

        let performed = slot
            .perform(Step::Restart { at: 300 }, || {})
            .await
            .expect("restart");
        assert_eq!(performed, Performed::NeedsSpawn { at: 300 });
        assert!(is_reaped(pid).await, "the old child must be gone first");
        // Honest in the gap: nothing is running until the caller spawns.
        assert_eq!(
            slot.belief().await,
            Producer::Absent {
                produced_through: None
            }
        );

        slot.attach(sleeper(), 300).await;
        assert_eq!(
            slot.belief().await,
            Producer::Running {
                produced_through: None,
                positioned_at: 300
            }
        );
        slot.perform(terminate(), || {}).await.expect("cleanup");
    }

    #[tokio::test]
    async fn a_signalling_step_with_no_child_is_an_error_that_leaves_belief_alone() {
        let slot = ProducerSlot::new();
        let before = slot.belief().await;
        let touched = AtomicUsize::new(0);

        for step in [stop(), Step::Resume, terminate()] {
            let error = slot
                .perform(step, || {
                    touched.fetch_add(1, Relaxed);
                })
                .await
                .expect_err("nothing to signal");
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "{step:?}");
        }
        assert_eq!(slot.belief().await, before, "belief must not be corrupted");
        assert_eq!(
            touched.load(Relaxed),
            0,
            "a failed operation must not move the motion clock"
        );
    }

    #[tokio::test]
    async fn a_second_stop_signals_nothing_and_does_not_move_the_clock() {
        // `next_step` answers `Nothing` for a stopped producer being stopped;
        // if a `Stop` arrives anyway, this layer must neither re-signal nor
        // reset the clock — the exact discipline behind `apply_ahead_window`'s
        // `want_suspend == suspended` guard.
        let slot = ProducerSlot::new();
        let child = sleeper();
        let pid = child.id().expect("pid");
        slot.attach(child, 0).await;

        let touched = AtomicUsize::new(0);
        let touch = || {
            touched.fetch_add(1, Relaxed);
        };
        slot.perform(stop(), touch).await.expect("first stop");
        assert!(settles_into(pid, 'T').await);
        assert_eq!(touched.load(Relaxed), 1, "the first stop touches");

        let belief = slot.belief().await;
        slot.perform(stop(), touch).await.expect("second stop");
        assert_eq!(slot.belief().await, belief, "belief must not flip");
        assert_eq!(touched.load(Relaxed), 1, "the second stop must not touch");
        assert!(settles_into(pid, 'T').await, "still stopped, still ours");

        slot.perform(terminate(), || {}).await.expect("cleanup");
    }

    #[tokio::test]
    async fn the_clock_is_touched_on_both_edges_and_before_the_belief_flips() {
        let slot = ProducerSlot::new();
        slot.attach(sleeper(), 0).await;

        let touched = AtomicUsize::new(0);
        let touch = || {
            touched.fetch_add(1, Relaxed);
        };
        slot.perform(stop(), touch).await.expect("stop");
        assert_eq!(touched.load(Relaxed), 1);
        slot.perform(Step::Resume, touch).await.expect("resume");
        assert_eq!(touched.load(Relaxed), 2);

        slot.perform(terminate(), || {}).await.expect("cleanup");
    }

    #[tokio::test]
    async fn steps_that_do_not_touch_the_process_still_route_belief_through_after() {
        let slot = ProducerSlot::new();
        for step in [
            Step::Nothing,
            Step::MakeRoom { wanted: 1_000 },
            Step::Report {
                hold: Hold::NoRoom { wanted: 1_000 },
            },
        ] {
            assert_eq!(
                slot.perform(step, || {}).await.expect("no-op"),
                Performed::Done,
                "{step:?}"
            );
        }
        assert_eq!(
            slot.belief().await,
            Producer::Absent {
                produced_through: None
            }
        );
    }

    #[tokio::test]
    async fn a_start_asks_the_caller_to_spawn_and_records_nothing_until_attach() {
        let slot = ProducerSlot::new();
        assert_eq!(
            slot.perform(Step::Start { at: 7 }, || {})
                .await
                .expect("start"),
            Performed::NeedsSpawn { at: 7 }
        );
        assert_eq!(
            slot.belief().await,
            Producer::Absent {
                produced_through: None
            },
            "a spawn that has not happened is not recorded"
        );

        slot.attach(sleeper(), 7).await;
        assert_eq!(
            slot.belief().await,
            Producer::Running {
                produced_through: None,
                positioned_at: 7
            }
        );
        slot.perform(terminate(), || {}).await.expect("cleanup");
    }

    #[tokio::test]
    async fn a_start_against_an_occupied_slot_is_refused() {
        let slot = ProducerSlot::new();
        slot.attach(sleeper(), 0).await;
        let error = slot
            .perform(Step::Start { at: 0 }, || {})
            .await
            .expect_err("the slot already holds a child");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(matches!(slot.belief().await, Producer::Running { .. }));
        slot.perform(terminate(), || {}).await.expect("cleanup");
    }
}

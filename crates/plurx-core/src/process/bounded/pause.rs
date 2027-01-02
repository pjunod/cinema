//! Per-operation owned process-group suspension. A stop signal is a request;
//! only observed stopped threads permit the daemon's source-slot transition.
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcePausePhase {
    Running,
    Stopping,
    Paused,
}

#[derive(Clone, Copy, Debug)]
pub struct SourcePauseObservation {
    pub revision: u64,
    pub phase: SourcePausePhase,
    pub paused_for: Duration,
}

struct State {
    requested: bool,
    revision: u64,
    next_child: u64,
    children: BTreeMap<u64, bool>,
    verified_since: Option<Instant>,
    verified_total: Duration,
    // Slot-gated owners exclude time only while a finite quota wait is live
    // and their exact pause RPC has acknowledged the verified stop.
    slot_gated: bool,
    slot_acknowledged: bool,
    credited_since: Option<Instant>,
    credited_total: Duration,
    // A capacity hold: all children are verified stopped, and the owner
    // released its CPU permit or was refused its source reader. That is not
    // active execution, so it earns credit like a finite quota hold.
    capacity_held: bool,
}
impl State {
    fn phase(&self) -> SourcePausePhase {
        if !self.requested {
            SourcePausePhase::Running
        } else if self.children.values().all(|stopped| *stopped) {
            SourcePausePhase::Paused
        } else {
            SourcePausePhase::Stopping
        }
    }
}

#[derive(Clone, Copy)]
struct PauseCreditSnapshot {
    at: Instant,
    total: Duration,
    accruing: bool,
}

impl PauseCreditSnapshot {
    fn active_deadline(self, started: Self, active_budget: Duration) -> Instant {
        started.at + active_budget.saturating_add(self.total.saturating_sub(started.total))
    }
}

/// Test-only evidence captured by the actual child active-time deadline,
/// before its error returns to the owner that kills and reaps the child.
#[cfg(any(test, feature = "fixtures"))]
#[derive(Clone, Copy, Debug)]
pub struct SourceChildActiveTimeout {
    pub child_id: u64,
    pub process_id: u32,
    pub active_budget: Duration,
    pub used_elapsed: Duration,
    pub used_credited: Duration,
    pub used_charged: Duration,
    pub elapsed: Duration,
    pub credited: Duration,
    pub charged: Duration,
}

struct Inner {
    state: Mutex<State>,
    changed: watch::Sender<u64>,
    max_paused: Duration,
    quota_waiters: std::sync::atomic::AtomicUsize,
    #[cfg(any(test, feature = "fixtures"))]
    active_timeouts: Mutex<Vec<SourceChildActiveTimeout>>,
}

/// One owned scanner attempt explicitly scopes this controller. It never
/// discovers or signals another job's child. All bounded children enlisted
/// in the scope must stop before its aggregate observation becomes Paused.
#[derive(Clone)]
pub struct SourcePauseController(Arc<Inner>);

impl SourcePauseController {
    pub fn new(max_paused: Duration) -> Self {
        Self::with_slot_gate(max_paused, false)
    }
    /// A source-slot owner separates physical stop proof from timeout credit.
    /// Call `confirm_pause_slot` only after its pause RPC acknowledges the
    /// exact revision. The quota guard closes credit synchronously on drop.
    pub fn new_slot_gated(max_paused: Duration) -> Self {
        Self::with_slot_gate(max_paused, true)
    }
    fn with_slot_gate(max_paused: Duration, slot_gated: bool) -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State {
                requested: false,
                revision: 0,
                next_child: 0,
                children: BTreeMap::new(),
                verified_since: None,
                verified_total: Duration::ZERO,
                slot_gated,
                slot_acknowledged: false,
                credited_since: None,
                credited_total: Duration::ZERO,
                capacity_held: false,
            }),
            changed: watch::channel(0).0,
            max_paused,
            quota_waiters: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(any(test, feature = "fixtures"))]
            active_timeouts: Mutex::new(Vec::new()),
        }))
    }
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn changed(&self, state: &mut State) {
        let now = Instant::now();
        if state.phase() == SourcePausePhase::Paused {
            state.verified_since.get_or_insert(now);
        } else if let Some(since) = state.verified_since.take() {
            state.verified_total = state
                .verified_total
                .saturating_add(now.duration_since(since));
        }
        let creditable = state.phase() == SourcePausePhase::Paused
            && (!state.slot_gated
                || state.capacity_held
                || (state.slot_acknowledged
                    && self
                        .0
                        .quota_waiters
                        .load(std::sync::atomic::Ordering::Acquire)
                        > 0));
        if creditable {
            state.credited_since.get_or_insert(now);
        } else if let Some(since) = state.credited_since.take() {
            state.credited_total = state
                .credited_total
                .saturating_add(now.duration_since(since));
        }
        self.0
            .changed
            .send_modify(|value| *value = value.wrapping_add(1));
    }
    pub fn observation(&self) -> SourcePauseObservation {
        let state = self.state();
        SourcePauseObservation {
            revision: state.revision,
            phase: state.phase(),
            paused_for: state
                .verified_since
                .map_or(Duration::ZERO, |since| since.elapsed()),
        }
    }
    /// Active-time credit. A slot-gated owner earns this only after both
    /// physical quiescence and its pause RPC acknowledge a live finite hold.
    pub fn paused_duration(&self) -> Duration {
        self.credit_snapshot().total
    }

    fn credit_snapshot(&self) -> PauseCreditSnapshot {
        let state = self.state();
        // Elapsed time and the credit it earned must describe the same instant.
        // Scheduling between separate reads during a hold can overcharge it.
        let at = Instant::now();
        PauseCreditSnapshot {
            at,
            total: state.credited_total.saturating_add(
                state
                    .credited_since
                    .map_or(Duration::ZERO, |since| at.duration_since(since)),
            ),
            accruing: state.credited_since.is_some(),
        }
    }
    /// Actual deadline observations for this controller only; never authority.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn test_child_active_timeouts(&self) -> Vec<SourceChildActiveTimeout> {
        self.0
            .active_timeouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    #[cfg(all(any(test, feature = "fixtures"), target_os = "linux"))]
    fn record_child_active_timeout(
        &self,
        child_id: u64,
        process_id: u32,
        active_budget: Duration,
        started: Instant,
        decision: (Instant, Duration),
        paused_before: Duration,
    ) {
        // Preserve the exact decision/credit inputs used by the timer.
        let (decision, used_credited) = decision;
        let used_elapsed = decision.duration_since(started);
        // Also observe actual child lifetime BEFORE returning its error to
        // outer kill/reap. One clock sample under the existing credit lock
        // subtracts all confirmed credit, including credit added while the
        // select waited. Lock wait is still pre-cleanup child lifetime.
        let current = self.credit_snapshot();
        let elapsed = current.at.duration_since(started);
        let credited = current.total.saturating_sub(paused_before);
        let observation = SourceChildActiveTimeout {
            child_id,
            process_id,
            active_budget,
            used_elapsed,
            used_credited,
            used_charged: used_elapsed.saturating_sub(used_credited),
            elapsed,
            credited,
            charged: elapsed.saturating_sub(credited),
        };
        self.0
            .active_timeouts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(observation);
    }
    fn verified_duration(&self) -> Duration {
        let state = self.state();
        state.verified_total.saturating_add(
            state
                .verified_since
                .map_or(Duration::ZERO, |since| since.elapsed()),
        )
    }
    pub fn pause_budget_exhausted(&self) -> bool {
        self.verified_duration() >= self.0.max_paused
    }
    /// Deliberate finite-byte service holds only. This is a request to the
    /// existing owner driver, never a stop acknowledgement or clock credit.
    pub fn finite_quota_wait(&self) -> SourceQuotaWait {
        self.0
            .quota_waiters
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let mut state = self.state();
        self.changed(&mut state);
        SourceQuotaWait(self.clone())
    }
    pub fn quota_waiters(&self) -> usize {
        self.0
            .quota_waiters
            .load(std::sync::atomic::Ordering::Acquire)
    }
    /// Wait for active execution to expire. Only aggregate verified pauses
    /// after this invocation are excluded; stop requests and D-state continue
    /// consuming active time. The existing owner's finite wall limit remains.
    pub async fn wait_active_budget(&self, active_budget: Duration) {
        let started = self.credit_snapshot();
        let wall = self.hard_deadline(active_budget);
        let mut changes = self.subscribe();
        loop {
            let observed = self.credit_snapshot();
            let deadline = observed.active_deadline(started, active_budget).min(wall);
            if observed.at >= deadline {
                return;
            }
            let sleep = if observed.accruing { wall } else { deadline };
            tokio::select! {
                ()=tokio::time::sleep_until(sleep)=>{},
                result=changes.changed()=>{if result.is_err(){return;}},
            }
        }
    }
    /// Returns the exact pause incarnation that a later resume must name.
    pub fn request_pause(&self) -> u64 {
        let mut state = self.state();
        if !state.requested {
            state.requested = true;
            state.slot_acknowledged = false;
            state.capacity_held = false;
            state.revision = state
                .revision
                .checked_add(1)
                .expect("finite pause generations");
            self.changed(&mut state);
        }
        state.revision
    }
    /// The existing owner has received the exact pause RPC acknowledgement.
    /// A stale result cannot enable credit for a successor revision.
    pub fn confirm_pause_slot(&self, revision: u64) -> bool {
        let mut state = self.state();
        if !state.slot_gated
            || state.revision != revision
            || state.phase() != SourcePausePhase::Paused
        {
            return false;
        }
        if state.slot_acknowledged {
            return true;
        }
        state.slot_acknowledged = true;
        self.changed(&mut state);
        true
    }
    /// Stop credit before validation and the store RPC that reacquires the
    /// source slot. The group stays physically stopped until `resume` succeeds.
    pub fn suspend_pause_credit(&self, revision: u64) -> bool {
        let mut state = self.state();
        if !state.slot_gated || state.revision != revision || !state.requested {
            return false;
        }
        if !state.slot_acknowledged {
            return true;
        }
        state.slot_acknowledged = false;
        self.changed(&mut state);
        true
    }
    /// After this exact revision's verified stop, the owner released its CPU
    /// permit, or asked for its source reader and was refused. The hold earns
    /// active-time credit until `end_capacity_hold` or `resume`. A stale
    /// revision earns nothing.
    pub fn confirm_capacity_hold(&self, revision: u64) -> bool {
        let mut state = self.state();
        if state.revision != revision || state.phase() != SourcePausePhase::Paused {
            return false;
        }
        if !state.capacity_held {
            state.capacity_held = true;
            self.changed(&mut state);
        }
        true
    }
    /// Stop capacity credit before the owner's validation and reacquisition
    /// work. The group stays physically stopped until `resume` succeeds.
    pub fn end_capacity_hold(&self) {
        let mut state = self.state();
        if state.capacity_held {
            state.capacity_held = false;
            self.changed(&mut state);
        }
    }
    /// Call only after the current fenced source slot was reacquired. A stale
    /// acknowledgement cannot resume a later pause or an unverified D-state.
    pub fn resume(&self, revision: u64) -> bool {
        let mut state = self.state();
        if state.revision != revision || state.phase() != SourcePausePhase::Paused {
            return false;
        }
        state.requested = false;
        state.slot_acknowledged = false;
        state.capacity_held = false;
        for stopped in state.children.values_mut() {
            *stopped = false;
        }
        self.changed(&mut state);
        true
    }
    pub(super) fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.changed.subscribe()
    }
    pub(super) fn hard_deadline(&self, active_budget: Duration) -> Instant {
        Instant::now()
            + active_budget
                .saturating_add(self.0.max_paused.saturating_sub(self.verified_duration()))
    }
    /// Enlist before spawning a manually owned child. Retain the returned
    /// guard through physical stop/cleanup; call `run_group` while its pipes
    /// are drained. The caller must create a fresh process group for the child.
    pub async fn enlist(&self, cancellation: &CancellationToken) -> io::Result<ChildPauseGuard> {
        let mut changes = self.subscribe();
        let wall = self.hard_deadline(Duration::ZERO);
        loop {
            {
                let mut state = self.state();
                if !state.requested {
                    let child = state.next_child;
                    state.next_child = state
                        .next_child
                        .checked_add(1)
                        .expect("finite owned children");
                    state.children.insert(child, false);
                    self.changed(&mut state);
                    return Ok(ChildPauseGuard {
                        controller: self.clone(),
                        child,
                    });
                }
            }
            tokio::select! {
                () = cancellation.cancelled() => return Err(io::Error::new(io::ErrorKind::Interrupted,"work cancelled")),
                () = tokio::time::sleep_until(wall) => return Err(io::Error::new(io::ErrorKind::TimedOut,"source pause wall age exhausted")),
                result = changes.changed() => { result.map_err(io::Error::other)?; }
            }
        }
    }
}

/// Lives only around a successfully issued finite allowance's exhausted
/// epoch wait. RPC failures, authority lookup and physical IO never create it.
pub struct SourceQuotaWait(SourcePauseController);
impl Drop for SourceQuotaWait {
    fn drop(&mut self) {
        let prior = self
            .0
             .0
            .quota_waiters
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        debug_assert!(prior > 0);
        let mut state = self.0.state();
        self.0.changed(&mut state);
    }
}

pub struct ChildPauseGuard {
    controller: SourcePauseController,
    child: u64,
}
impl ChildPauseGuard {
    /// Monitor the caller's own fresh child group while retaining the stream
    /// collectors. Errors request owner cleanup; this method never releases
    /// the caller's child/job/descriptors or claims successful reap.
    pub async fn run_group<T>(
        &self,
        process_id: u32,
        active_budget: Duration,
        work: impl std::future::Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        self.run_group_while(process_id, active_budget, || None, work)
            .await
    }

    /// [`Self::run_group`], asking `more` whenever the active budget is spent:
    /// what it grants extends the budget, and `None` ends the group.
    pub async fn run_group_while<T>(
        &self,
        process_id: u32,
        active_budget: Duration,
        more: impl FnMut() -> Option<Duration>,
        work: impl std::future::Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (process_id, active_budget, more, work);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "source pause needs Linux group verification",
            ))
        }
        #[cfg(target_os = "linux")]
        {
            let group = i32::try_from(process_id).map_err(io::Error::other)?;
            let controller = &self.controller;
            let mut changes = controller.subscribe();
            let mut ticks = tokio::time::interval(Duration::from_millis(100));
            let started = controller.credit_snapshot();
            let mut wall = controller.hard_deadline(active_budget);
            let (mut active_budget, mut more) = (active_budget, more);
            let mut stop_sent = false;
            let mut stop_revision = None;
            let mut acknowledged_revision = None;
            let mut stopped_observations = 0;
            let mut inspect_group = true;
            tokio::pin!(work);
            loop {
                if inspect_group {
                    let observation = controller.observation();
                    if observation.phase != SourcePausePhase::Running {
                        // A Running watch update may coalesce with a newer pause.
                        // The old stopped group is not an acknowledgement of the
                        // new revision, even when it never observed SIGCONT.
                        if stop_revision != Some(observation.revision) {
                            signal_group(group, libc::SIGSTOP)?;
                            stop_sent = true;
                            stop_revision = Some(observation.revision);
                            acknowledged_revision = None;
                            stopped_observations = 0;
                        }
                        if acknowledged_revision != Some(observation.revision) {
                            if verified_group(group, true).await.unwrap_or(false) {
                                stopped_observations += 1;
                                if stopped_observations >= 2
                                    && self.acknowledge(observation.revision)
                                {
                                    acknowledged_revision = Some(observation.revision);
                                }
                            } else {
                                stopped_observations = 0;
                            }
                        }
                    } else if stop_sent {
                        // resume(revision) is the slot-reacquisition CAS and has
                        // already happened before the controller says Running.
                        signal_group(group, libc::SIGCONT)?;
                        stop_sent = false;
                        stop_revision = None;
                        acknowledged_revision = None;
                        stopped_observations = 0;
                    }
                }
                // Credit comes only from aggregate verified quiescence. A
                // stop request or an outstanding daemon read cannot extend it.
                let observed = controller.credit_snapshot();
                let active_deadline = observed.active_deadline(started, active_budget);
                // The owner may have awaited a store RPC while this future
                // was not polled. A later finite hold cannot erase that spent
                // active time merely because credit is active now.
                if observed.at >= active_deadline {
                    if let Some(granted) = more().filter(|granted| !granted.is_zero()) {
                        active_budget = active_budget.saturating_add(granted);
                        wall += granted;
                        inspect_group = true;
                        continue;
                    }
                    #[cfg(any(test, feature = "fixtures"))]
                    controller.record_child_active_timeout(
                        self.child,
                        process_id,
                        active_budget,
                        started.at,
                        (observed.at, observed.total.saturating_sub(started.total)),
                        started.total,
                    );
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "source child active execution timed out",
                    ));
                }
                inspect_group = tokio::select! {
                    result=&mut work=>return result,
                    // A timer built with older credit can wake after a hold
                    // begins. Check fresh accounting before any group I/O.
                    ()=tokio::time::sleep_until(active_deadline),if !observed.accruing=>false,
                    ()=tokio::time::sleep_until(wall)=>{
                        // With no pause left both deadlines fall together, and
                        // a spent active budget is the one `more` may extend.
                        let now = controller.credit_snapshot();
                        if now.at < now.active_deadline(started, active_budget) {
                            return Err(io::Error::new(io::ErrorKind::TimedOut,"source child paused wall age exhausted"));
                        }
                        false
                    }
                    result=changes.changed()=>{result.map_err(io::Error::other)?; true},
                    _=ticks.tick()=>true,
                };
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn acknowledge(&self, revision: u64) -> bool {
        let mut state = self.controller.state();
        if state.requested && state.revision == revision {
            if let Some(stopped) = state.children.get_mut(&self.child) {
                *stopped = true;
            }
            self.controller.changed(&mut state);
            true
        } else {
            false
        }
    }
}
impl Drop for ChildPauseGuard {
    fn drop(&mut self) {
        let mut state = self.controller.state();
        state.children.remove(&self.child);
        self.controller.changed(&mut state);
    }
}

tokio::task_local! { static SOURCE_PAUSE: SourcePauseController; }
/// Explicitly propagate one scanner owner's controller into its directly
/// awaited bounded helpers. Spawned tasks do not inherit this scope.
/// A plain fn, not `async fn`, so the scope adds no second copy of `work`
/// (see `cancellable`).
pub fn pausable<F: std::future::Future>(
    controller: SourcePauseController,
    work: F,
) -> tokio::task::futures::TaskLocalFuture<SourcePauseController, F> {
    SOURCE_PAUSE.scope(controller, work)
}
/// Capture the explicitly scoped source owner for a spawned helper task or
/// manually owned child. There is no process-global controller fallback.
pub fn source_pause_controller() -> Option<SourcePauseController> {
    SOURCE_PAUSE.try_with(Clone::clone).ok()
}

#[cfg(target_os = "linux")]
fn stat_group_and_state(path: &std::path::Path) -> io::Result<(i32, u8)> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(16 * 1024)
        .read_to_end(&mut bytes)?;
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(|| io::Error::other("invalid process stat"))?;
    let tail = std::str::from_utf8(&bytes[end + 1..]).map_err(io::Error::other)?;
    let mut fields = tail.split_whitespace();
    let state = fields
        .next()
        .and_then(|state| state.as_bytes().first())
        .copied()
        .ok_or_else(|| io::Error::other("missing process state"))?;
    fields
        .next()
        .ok_or_else(|| io::Error::other("missing process parent"))?;
    let group = fields
        .next()
        .ok_or_else(|| io::Error::other("missing process group"))?
        .parse()
        .map_err(io::Error::other)?;
    Ok((group, state))
}

#[cfg(target_os = "linux")]
fn thread_quiescent(state: u8, stopped: bool) -> bool {
    matches!(state, b'Z' | b'X') || (stopped && matches!(state, b'T' | b't'))
}

/// Every member and every thread must be stopped or already dead. A D-state
/// thread, partial enumeration or permission failure never proves quiescence.
#[cfg(target_os = "linux")]
fn group_quiescent(group: i32, stopped: bool) -> io::Result<bool> {
    let mut members = 0usize;
    let mut entries = 0usize;
    for entry in std::fs::read_dir("/proc")? {
        entries += 1;
        if entries > 131_072 {
            return Err(io::Error::other("process inventory exceeded bound"));
        }
        let entry = entry?;
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        let path = entry.path();
        let (pgrp, _) = match stat_group_and_state(&path.join("stat")) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if pgrp != group {
            continue;
        }
        members += 1;
        let threads = match std::fs::read_dir(path.join("task")) {
            Ok(threads) => threads,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for thread in threads {
            entries += 1;
            if entries > 131_072 {
                return Err(io::Error::other("thread inventory exceeded bound"));
            }
            let (_, state) = match stat_group_and_state(&thread?.path().join("stat")) {
                Ok(value) => value,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if !thread_quiescent(state, stopped) {
                return Ok(false);
            }
        }
    }
    Ok(!stopped || members > 0)
}

/// Failure-only context uses the same group parser as physical verification.
/// Keep both the inventory and output bounded even on a crowded test host.
#[cfg(all(test, target_os = "linux"))]
pub(super) fn group_failure_snapshot(group: i32) -> String {
    use std::io::Read;
    const LIMIT: usize = 256;
    let mut records = Vec::new();
    fn record(records: &mut Vec<String>, path: std::path::PathBuf) {
        let stat = std::fs::File::open(&path).and_then(|file| {
            let mut text = String::new();
            file.take(1024).read_to_string(&mut text)?;
            Ok(text)
        });
        records.push(format!("{}={stat:?}", path.display()));
    }
    let inventory = (|| -> io::Result<()> {
        for (index, entry) in std::fs::read_dir("/proc")?.enumerate() {
            if index >= 131_072 {
                return Err(io::Error::other("diagnostic inventory truncated"));
            }
            let entry = entry?;
            if !entry
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
            {
                continue;
            }
            let path = entry.path();
            match stat_group_and_state(&path.join("stat")) {
                Ok((observed, _)) if observed == group => {}
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
            if records.len() >= LIMIT {
                return Err(io::Error::other("diagnostic group records truncated"));
            }
            record(&mut records, path.join("stat"));
            for thread in std::fs::read_dir(path.join("task"))? {
                if records.len() >= LIMIT {
                    return Err(io::Error::other("diagnostic group records truncated"));
                }
                record(&mut records, thread?.path().join("stat"));
            }
        }
        Ok(())
    })();
    format!("group={group}, inventory={inventory:?}, records={records:?}")
}

/// Observe all processes/threads in an owned Linux process group. `stopped`
/// admits T/t only after the caller requested a stop; false requires every
/// thread dead/gone. A caller must retain the exact child/group generation.
#[cfg(target_os = "linux")]
pub async fn verified_group(group: i32, stopped: bool) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        tokio::task::spawn_blocking(move || group_quiescent(group, stopped))
            .await
            .map_err(io::Error::other)?
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (group, stopped);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "source pause needs Linux process/thread verification",
        ))
    }
}

#[cfg(target_os = "linux")]
pub(super) fn signal_group(group: i32, signal: i32) -> io::Result<()> {
    #[cfg(unix)]
    {
        if unsafe { libc::kill(-group, signal) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (group, signal);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "source pause needs process groups",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stale_pause_acknowledgement_cannot_resume_a_successor() {
        let control = SourcePauseController::new(Duration::from_secs(60));
        let first = control.request_pause();
        assert_eq!(control.observation().phase, SourcePausePhase::Paused);
        assert!(!control.resume(first + 1));
        assert!(control.resume(first));
        let second = control.request_pause();
        assert!(second > first);
        assert!(!control.resume(first));
        assert_eq!(control.observation().phase, SourcePausePhase::Paused);
        assert!(control.resume(second));
    }

    #[tokio::test]
    async fn quota_request_alone_never_excludes_active_time() {
        let control = SourcePauseController::new(Duration::from_secs(1));
        let child = control
            .enlist(&CancellationToken::new())
            .await
            .expect("daemon read activity");
        let quota = control.finite_quota_wait();
        control.request_pause();
        assert_eq!(control.observation().phase, SourcePausePhase::Stopping);
        tokio::time::timeout(
            Duration::from_secs(1),
            control.wait_active_budget(Duration::from_millis(20)),
        )
        .await
        .expect("unverified stop still spends active budget");
        assert_eq!(control.paused_duration(), Duration::ZERO);
        assert_eq!(control.quota_waiters(), 1);
        drop(quota);
        assert_eq!(control.quota_waiters(), 0);
        drop(child);
    }

    #[tokio::test]
    async fn aggregate_verified_pause_freezes_active_budget_until_exact_resume() {
        let control = SourcePauseController::new(Duration::from_secs(1));
        let revision = control.request_pause();
        let clock = control.wait_active_budget(Duration::from_millis(40));
        tokio::pin!(clock);
        assert!(tokio::time::timeout(Duration::from_millis(70), &mut clock)
            .await
            .is_err());
        assert!(control.resume(revision));
        tokio::time::timeout(Duration::from_secs(1), clock)
            .await
            .expect("active clock resumes");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(start_paused = true)]
    async fn a_capacity_hold_credits_only_its_verified_stopped_revision() {
        let control = SourcePauseController::new_slot_gated(Duration::from_secs(60));
        let child = control
            .enlist(&CancellationToken::new())
            .await
            .expect("enlist child");
        let revision = control.request_pause();
        // Requested but not yet stopped: no hold may begin.
        assert!(!control.confirm_capacity_hold(revision));
        assert!(child.acknowledge(revision));
        tokio::time::advance(Duration::from_millis(100)).await;
        // A stopped, slot-gated child with no hold earns nothing.
        assert_eq!(control.paused_duration(), Duration::ZERO);
        assert!(!control.confirm_capacity_hold(revision + 1));
        assert!(control.confirm_capacity_hold(revision));
        tokio::time::advance(Duration::from_millis(300)).await;
        assert_eq!(control.paused_duration(), Duration::from_millis(300));
        // Reacquisition work is active time again.
        control.end_capacity_hold();
        tokio::time::advance(Duration::from_millis(200)).await;
        assert_eq!(control.paused_duration(), Duration::from_millis(300));
        assert!(control.confirm_capacity_hold(revision));
        assert!(control.resume(revision));
        tokio::time::advance(Duration::from_millis(200)).await;
        assert_eq!(control.paused_duration(), Duration::from_millis(300));
        // A successor pause starts without the old hold.
        let next = control.request_pause();
        assert!(child.acknowledge(next));
        tokio::time::advance(Duration::from_millis(100)).await;
        assert_eq!(control.paused_duration(), Duration::from_millis(300));
        drop(child);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(start_paused = true)]
    async fn active_budget_rechecks_coherent_credit_after_the_original_deadline() {
        const BUDGET: Duration = Duration::from_secs(2);
        let control = SourcePauseController::new_slot_gated(Duration::from_secs(8));
        let child = control
            .enlist(&CancellationToken::new())
            .await
            .expect("enlist child");
        let started = control.credit_snapshot();
        let budget = control.wait_active_budget(BUDGET);
        tokio::pin!(budget);
        assert!(futures_util::poll!(budget.as_mut()).is_pending());

        tokio::time::advance(Duration::from_millis(250)).await;
        let revision = control.request_pause();
        assert!(child.acknowledge(revision));
        tokio::time::advance(Duration::from_millis(250)).await;
        assert_eq!(control.paused_duration(), Duration::ZERO);
        let quota = control.finite_quota_wait();
        assert!(control.confirm_pause_slot(revision));
        let earlier = control.credit_snapshot();

        // Advance across the old timer while the owner has not polled it.
        // Comparing this later instant with earlier credit would time out.
        tokio::time::advance(Duration::from_secs(3)).await;
        let current = control.credit_snapshot();
        assert!(current.at >= earlier.active_deadline(started, BUDGET));
        assert!(earlier.at < earlier.active_deadline(started, BUDGET));
        assert_eq!(current.total - earlier.total, Duration::from_secs(3));
        assert_eq!(
            current.active_deadline(started, BUDGET) - current.at,
            Duration::from_millis(1500),
        );
        assert!(futures_util::poll!(budget.as_mut()).is_pending());

        assert!(control.resume(revision));
        drop(quota);
        tokio::time::advance(Duration::from_millis(1499)).await;
        assert!(futures_util::poll!(budget.as_mut()).is_pending());
        tokio::time::advance(Duration::from_millis(1)).await;
        let current = control.credit_snapshot();
        assert_eq!(current.active_deadline(started, BUDGET), current.at);
        budget.await;
    }

    #[tokio::test]
    async fn verified_pause_keeps_a_finite_wall_and_prior_history_is_not_new_credit() {
        let control = SourcePauseController::new(Duration::from_millis(50));
        let revision = control.request_pause();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(control.resume(revision));
        tokio::time::timeout(
            Duration::from_millis(45),
            control.wait_active_budget(Duration::from_millis(10)),
        )
        .await
        .expect("old pause history cannot extend a new active helper");
        control.request_pause();
        tokio::time::timeout(
            Duration::from_millis(100),
            control.wait_active_budget(Duration::from_millis(10)),
        )
        .await
        .expect("verified pause cannot exceed remaining finite wall credit");
    }

    #[tokio::test]
    async fn slot_rpc_waits_spend_active_time() {
        let control = SourcePauseController::new_slot_gated(Duration::from_secs(1));
        let quota = control.finite_quota_wait();
        let revision = control.request_pause();
        assert_eq!(control.observation().phase, SourcePausePhase::Paused);

        // Physical stop plus a finite wait is insufficient before the exact
        // pause RPC acknowledges the slot transition.
        tokio::time::timeout(
            Duration::from_millis(100),
            control.wait_active_budget(Duration::from_millis(30)),
        )
        .await
        .expect("pause RPC wait consumes active budget");
        assert_eq!(control.paused_duration(), Duration::ZERO);

        assert!(control.confirm_pause_slot(revision));
        let clock = control.wait_active_budget(Duration::from_millis(30));
        tokio::pin!(clock);
        assert!(tokio::time::timeout(Duration::from_millis(60), &mut clock)
            .await
            .is_err());
        assert!(control.paused_duration() >= Duration::from_millis(40));

        // The group remains stopped during the resume RPC, but its active
        // clock must run. No CONT is authorized until resume(revision).
        assert!(control.suspend_pause_credit(revision));
        tokio::time::timeout(Duration::from_millis(100), clock)
            .await
            .expect("resume RPC wait consumes active budget");
        assert_eq!(control.observation().phase, SourcePausePhase::Paused);
        drop(quota);
        assert!(control.resume(revision));
    }

    #[tokio::test]
    async fn verified_pressure_without_finite_quota_still_spends_active_time() {
        let control = SourcePauseController::new_slot_gated(Duration::from_secs(1));
        let revision = control.request_pause();
        assert!(control.confirm_pause_slot(revision));
        assert_eq!(control.observation().phase, SourcePausePhase::Paused);
        tokio::time::timeout(
            Duration::from_millis(100),
            control.wait_active_budget(Duration::from_millis(30)),
        )
        .await
        .expect("unidentified pressure is not finite quota service");
        assert_eq!(control.paused_duration(), Duration::ZERO);
        assert!(control.resume(revision));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "current_thread")]
    async fn coalesced_resume_and_repause_reacknowledges_new_revision() {
        let control = SourcePauseController::new(Duration::from_secs(2));
        let guard = control
            .enlist(&CancellationToken::new())
            .await
            .expect("enlist owned child");
        let mut command = tokio::process::Command::new("sleep");
        command.arg("30").process_group(0).kill_on_drop(true);
        let mut child = command.spawn().expect("spawn isolated child group");
        let process_id = child.id().expect("child process identity");
        let driver = tokio::spawn(async move {
            guard
                .run_group(process_id, Duration::from_millis(400), async {
                    std::future::pending::<io::Result<()>>().await
                })
                .await
        });
        let first = control.request_pause();
        tokio::time::timeout(Duration::from_secs(2), async {
            while control.observation().phase != SourcePausePhase::Paused {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("first revision reaches verified pause");

        // There is no await between these transitions on this single-thread
        // runtime. The driver can see only the newer Stopping observation.
        assert!(control.resume(first));
        let second = control.request_pause();
        assert!(second > first);
        tokio::time::timeout(Duration::from_secs(2), async {
            while control.observation().phase != SourcePausePhase::Paused {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("coalesced newer revision is reverified and acknowledged");
        assert_eq!(control.observation().revision, second);
        assert!(control.resume(second));
        let result = tokio::time::timeout(Duration::from_millis(1200), driver)
            .await
            .expect("active clock resumes before the longer wall limit")
            .expect("owned driver joins");
        assert_eq!(
            result
                .expect_err("pending work reaches active budget")
                .kind(),
            io::ErrorKind::TimedOut
        );
        child.start_kill().expect("stop fixture child");
        child.wait().await.expect("reap fixture child");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_granted_extension_lengthens_the_active_budget() {
        let control = SourcePauseController::new(Duration::ZERO);
        let guard = control
            .enlist(&CancellationToken::new())
            .await
            .expect("enlist owned child");
        let mut command = tokio::process::Command::new("sleep");
        command.arg("30").process_group(0).kill_on_drop(true);
        let mut child = command.spawn().expect("spawn isolated child group");
        let process_id = child.id().expect("child process identity");
        let step = Duration::from_millis(100);
        let mut asked = 0;
        let started = Instant::now();
        let result = guard
            .run_group_while(
                process_id,
                step,
                || {
                    asked += 1;
                    (asked <= 2).then_some(step)
                },
                std::future::pending::<io::Result<()>>(),
            )
            .await;
        assert_eq!(
            result.expect_err("no more is granted").kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(asked, 3);
        assert!(started.elapsed() >= 3 * step);
        child.start_kill().expect("stop fixture child");
        child.wait().await.expect("reap fixture child");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uninterruptible_or_running_threads_never_acknowledge_source_quiescence() {
        for &state in b"DRSI" {
            assert!(!thread_quiescent(state, true));
            assert!(!thread_quiescent(state, false));
        }
        for &state in b"Tt" {
            assert!(thread_quiescent(state, true));
            assert!(!thread_quiescent(state, false), "stopped is not reaped");
        }
        assert!(thread_quiescent(b'Z', false));
        assert!(thread_quiescent(b'X', false));
    }
}

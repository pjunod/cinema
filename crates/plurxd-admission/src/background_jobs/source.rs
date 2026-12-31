//! One finite source-byte spend ledger shared by every helper of an owner.
//! Raft allocates epoch receipts; individual reads spend them locally. A
//! replayed receipt never resets its remaining allowance.
use plurx_core::store::{
    background_jobs_resources::{BackgroundSourceOwner, BackgroundSourceServiceGrant},
    Store,
};
use plurxd_base::clock::clock_ms;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct Spent {
    bytes: u64,
    retain_until_ms: i64,
}
static SPENT: LazyLock<Mutex<HashMap<String, Spent>>> = LazyLock::new(Default::default);
const MAX_SPEND_RECEIPTS: usize = 16_384;

fn reserve(
    grant: &BackgroundSourceServiceGrant,
    max: usize,
    now_ms: i64,
) -> Result<Option<usize>, String> {
    if now_ms >= grant.expires_at_ms {
        return Ok(None);
    }
    let mut receipts = SPENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    receipts.retain(|_, spent| spent.retain_until_ms > now_ms);
    // Permissions can expire and renew within one allocation epoch while the
    // SAME receipt is replayed. Keep spent credit through that entire epoch
    // (plus one epoch of clock margin), never only its temporary permission.
    let retain_until = grant
        .expires_at_ms
        .max(grant.epoch_id.saturating_add(2).saturating_mul(5000));
    if !receipts.contains_key(&grant.receipt_id) && receipts.len() >= MAX_SPEND_RECEIPTS {
        return Err("source byte receipt inventory exhausted".into());
    }
    let spent = receipts.entry(grant.receipt_id.clone()).or_insert(Spent {
        bytes: 0,
        retain_until_ms: retain_until,
    });
    let available = grant.byte_allowance.map_or(max as u64, |allowance| {
        allowance.saturating_sub(spent.bytes)
    });
    let count = (max as u64).min(available) as usize;
    if count == 0 {
        return Ok(None);
    }
    // Reserve before issuing the read. Short/cancelled reads receive no
    // refund, so lost acknowledgements cannot manufacture source credit.
    spent.bytes = spent.bytes.saturating_add(count as u64);
    spent.retain_until_ms = spent.retain_until_ms.max(retain_until);
    Ok(Some(count))
}

#[derive(Default)]
struct PacingState {
    waiters: usize,
    since: Option<tokio::time::Instant>,
    total: Duration,
}

/// One sequential original-media operation's proven finite-quota waits.
/// Physical read, mutex contention, unavailable authority and grant RPC time
/// are never entered in this clock and still consume active execution budget.
#[derive(Clone, Default)]
pub struct SourcePacingClock {
    state: Arc<Mutex<PacingState>>,
    changed: Arc<tokio::sync::Notify>,
}
impl SourcePacingClock {
    fn set_waiting(&self, entering: bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entering {
            if state.waiters == 0 {
                state.since = Some(tokio::time::Instant::now());
            }
            state.waiters += 1;
        } else {
            state.waiters -= 1;
            if state.waiters == 0 {
                if let Some(since) = state.since.take() {
                    state.total = state.total.saturating_add(since.elapsed());
                }
            }
        }
        self.changed.notify_waiters();
    }
    fn elapsed(&self) -> (Duration, bool) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            state
                .total
                .saturating_add(state.since.map_or(Duration::ZERO, |since| since.elapsed())),
            state.waiters != 0,
        )
    }
    pub async fn scope<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        let result = PACING_CLOCK.scope(self.clone(), work).await;
        let paced = self.elapsed().0;
        if !paced.is_zero() {
            tracing::debug!(
                target: "plurxd::background_jobs::source",
                source_paced_ms = paced.as_millis(),
                timing_class = "source_paced",
                "original-media hash timing includes deliberate finite service holds"
            );
        }
        result
    }
    /// Replaces the operation's existing active timeout. The finite wall-age
    /// bound remains active budget plus eighteen hours, including paced time.
    pub async fn deadline(&self, active_budget: Duration) {
        let started = tokio::time::Instant::now();
        let baseline = self.elapsed().0;
        let wall = started + active_budget.saturating_add(Duration::from_secs(18 * 60 * 60));
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let (paced, waiting) = self.elapsed();
            let paced = paced.saturating_sub(baseline);
            let now = tokio::time::Instant::now();
            let deadline = (started + active_budget.saturating_add(paced)).min(wall);
            if now >= wall || now >= deadline {
                return;
            }
            tokio::select! {
                () = changed => {},
                () = tokio::time::sleep_until(if waiting {wall} else {deadline}) => {},
            }
        }
    }
}

tokio::task_local! { static PACING_CLOCK: SourcePacingClock; }

struct PacingWait<'a> {
    budget: &'a SourceReadBudget,
    clock: Option<SourcePacingClock>,
    quota: Option<plurx_core::process::bounded::SourceQuotaWait>,
}
impl Drop for PacingWait<'_> {
    fn drop(&mut self) {
        // Stop clock credit before publishing the absence of a waiter to the
        // owner; its next poll may begin a source-slot reacquisition RPC.
        drop(self.quota.take());
        let prior = self.budget.pacing_waiters.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(prior > 0);
        if let Some(clock) = &self.clock {
            clock.set_waiting(false);
        }
        if self.budget.pacing_waiters() == 0 {
            self.budget.changed.notify_waiters();
        }
    }
}

#[cfg(target_os = "linux")]
pub struct SourcePauseBinding(Arc<SourceReadBudget>);
#[cfg(target_os = "linux")]
impl Drop for SourcePauseBinding {
    fn drop(&mut self) {
        self.0
            .pause_controller
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

#[cfg(all(feature = "test-support", target_os = "linux"))]
#[derive(Clone, Debug)]
pub struct SourcePauseAckObservation {
    pub revision: u64,
    pub phase: plurx_core::process::bounded::SourcePausePhase,
    pub quota_waiters: usize,
    pub credited_before_ack: Duration,
}

pub struct SourceReadBudget {
    store: Arc<dyn Store>,
    owner: BackgroundSourceOwner,
    analysis_phase: Option<plurx_core::store::analysis_coordination::AnalysisPhysicalPhase>,
    grant: tokio::sync::Mutex<Option<BackgroundSourceServiceGrant>>,
    cancel: CancellationToken,
    runtime: tokio::runtime::Handle,
    invalidated: std::sync::atomic::AtomicBool,
    changed: tokio::sync::Notify,
    pacing_waiters: AtomicUsize,
    /// Entered strict native probes without an exact child/broker join.
    #[cfg(target_os = "linux")]
    native_probes: AtomicUsize,
    pause_controller: Mutex<Option<plurx_core::process::bounded::SourcePauseController>>,
    #[cfg(all(feature = "test-support", target_os = "linux"))]
    test_pause_acks: Mutex<Vec<SourcePauseAckObservation>>,
}
impl SourceReadBudget {
    pub fn new(
        store: Arc<dyn Store>,
        owner: BackgroundSourceOwner,
        cancel: CancellationToken,
    ) -> Arc<Self> {
        Self::new_scoped(store, owner, cancel, None)
    }
    /// The supervisor cancels this phase budget after its children join and
    /// before settling its exact receipt. The next physical phase gets a new
    /// budget, UUID and sequence; owner-only construction cannot obtain service.
    pub fn from_analysis_phase(
        store: Arc<dyn Store>,
        phase: plurx_core::store::analysis_coordination::AnalysisPhysicalPhase,
        cancel: CancellationToken,
    ) -> Arc<Self> {
        Self::new_scoped(store, phase.custody.owner.clone(), cancel, Some(phase))
    }
    fn new_scoped(
        store: Arc<dyn Store>,
        owner: BackgroundSourceOwner,
        cancel: CancellationToken,
        analysis_phase: Option<plurx_core::store::analysis_coordination::AnalysisPhysicalPhase>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            owner,
            analysis_phase,
            grant: tokio::sync::Mutex::new(None),
            cancel,
            runtime: tokio::runtime::Handle::current(),
            invalidated: std::sync::atomic::AtomicBool::new(false),
            changed: tokio::sync::Notify::new(),
            pacing_waiters: AtomicUsize::new(0),
            #[cfg(target_os = "linux")]
            native_probes: AtomicUsize::new(0),
            pause_controller: Mutex::new(None),
            #[cfg(all(feature = "test-support", target_os = "linux"))]
            test_pause_acks: Mutex::new(Vec::new()),
        })
    }
    pub(super) fn job_token(&self) -> Option<&plurx_core::store::background_jobs::JobToken> {
        match &self.owner {
            BackgroundSourceOwner::Job { token } => Some(token),
            _ => None,
        }
    }

    /// The same owner for one read that may fail or be cancelled alone. Byte
    /// receipts are spent in one shared ledger, so this adds no credit; the
    /// owner's own token, which is a job's claim, outlives the read.
    #[cfg(target_os = "linux")]
    pub fn for_one_read(&self) -> Arc<Self> {
        Self::new_scoped(
            Arc::clone(&self.store),
            self.owner.clone(),
            self.cancel.child_token(),
            self.analysis_phase.clone(),
        )
    }

    /// The existing operation supervisor retains this exact receipt and must
    /// release it explicitly after every read/bridge joins. The budget owns no
    /// cleanup actor and never treats Drop or lease expiry as completion.
    pub fn from_existing_custody(
        store: Arc<dyn Store>,
        custody: &plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken,
        cancel: CancellationToken,
    ) -> Arc<Self> {
        Self::new(store, custody.owner.clone(), cancel)
    }
    #[cfg(target_os = "linux")]
    pub async fn source_may_continue(&self) -> Result<bool, String> {
        if let Some(phase) = &self.analysis_phase {
            return self
                .store
                .analysis_source_phase_current(phase, clock_ms())
                .await
                .map_err(|error| format!("source phase observation: {error}"));
        }
        self.store
            .background_source_may_continue(self.owner.clone(), clock_ms())
            .await
            .map_err(|error| format!("source authority observation: {error}"))
    }
    /// The caller already proved aggregate child/thread stop and daemon-read
    /// settlement. Only the exact Job fence has a replicated release/resume
    /// transition; analysis/offline/read owners keep their custody charged.
    #[cfg(target_os = "linux")]
    pub async fn pause_verified(&self) -> Result<bool, String> {
        match &self.owner {
            BackgroundSourceOwner::Job { token } => self
                .store
                .pause_background_source(token.clone(), clock_ms())
                .await
                .map_err(|error| format!("source pause authority: {error}")),
            _ => Ok(true),
        }
    }
    #[cfg(target_os = "linux")]
    pub async fn resume_verified(&self) -> Result<bool, String> {
        match &self.owner {
            BackgroundSourceOwner::Job { token } => self
                .store
                .resume_background_source(token.clone(), clock_ms())
                .await
                .map_err(|error| format!("source resume authority: {error}")),
            _ => self.source_may_continue().await,
        }
    }
    pub async fn wait_pressure(&self) {
        loop {
            if self.cancel.is_cancelled()
                || !self
                    .store
                    .background_source_may_continue(self.owner.clone(), clock_ms())
                    .await
                    .unwrap_or(false)
            {
                return;
            }
            tokio::select! {
                ()=self.cancel.cancelled()=>return,
                ()=crate::source_budget::source_pressure_changed().notified()=>{},
                ()=tokio::time::sleep(Duration::from_millis(250))=>{},
            }
        }
    }

    pub fn invalidate_grant(&self) {
        self.invalidated
            .store(true, std::sync::atomic::Ordering::Release);
        self.changed.notify_waiters();
    }

    /// A finite receipt was successfully issued and exhausted. This is not
    /// an I/O stop acknowledgement: the owned controller must still verify
    /// every process thread and await actual daemon reads before releasing IO.
    pub fn pacing_waiters(&self) -> usize {
        self.pacing_waiters.load(Ordering::Acquire)
    }
    #[cfg(target_os = "linux")]
    pub fn bind_pause_controller(
        self: &Arc<Self>,
        controller: plurx_core::process::bounded::SourcePauseController,
    ) -> SourcePauseBinding {
        let mut bound = self
            .pause_controller
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            bound.is_none(),
            "one source pause driver owns a byte budget"
        );
        *bound = Some(controller);
        SourcePauseBinding(Arc::clone(self))
    }
    // Called only after the real pause_source RPC acknowledged a verified
    // aggregate stop, before any subsequent finite-slot credit confirmation.
    #[cfg(all(feature = "test-support", target_os = "linux"))]
    pub fn record_test_pause_ack(
        &self,
        control: &plurx_core::process::bounded::SourcePauseController,
        revision: u64,
    ) {
        self.test_pause_acks
            .lock()
            .expect("pause ACK observations")
            .push(SourcePauseAckObservation {
                revision,
                phase: control.observation().phase,
                quota_waiters: control.quota_waiters(),
                credited_before_ack: control.paused_duration(),
            });
    }

    fn pacing_wait(&self) -> PacingWait<'_> {
        self.pacing_waiters.fetch_add(1, Ordering::AcqRel);
        let clock = PACING_CLOCK.try_with(Clone::clone).ok();
        let quota = self
            .pause_controller
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(plurx_core::process::bounded::SourcePauseController::finite_quota_wait);
        if let Some(clock) = &clock {
            clock.set_waiting(true);
        }
        self.changed.notify_waiters();
        PacingWait {
            budget: self,
            clock,
            quota,
        }
    }

    async fn claim_service(
        &self,
        now_ms: i64,
    ) -> Result<Option<BackgroundSourceServiceGrant>, plurx_core::error::StoreError> {
        match &self.analysis_phase {
            Some(phase) => {
                self.store
                    .claim_analysis_source_phase_service(phase, now_ms)
                    .await
            }
            None => {
                self.store
                    .claim_background_source_service(self.owner.clone(), now_ms)
                    .await
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub fn begin_native_probe(&self) {
        self.native_probes
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    #[cfg(target_os = "linux")]
    pub fn finish_native_probe(&self) {
        self.native_probes
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }

    pub fn native_probes_joined(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self
            .native_probes
            .load(std::sync::atomic::Ordering::Acquire)
            == 0;
        #[cfg(not(target_os = "linux"))]
        true
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }
    pub async fn allowance(&self, max: usize) -> Result<usize, String> {
        let operation =
            plurx_core::process::bounded::cancellation().unwrap_or_else(|| self.cancel.clone());
        self.allowance_cancellable(max, &operation).await
    }
    async fn allowance_cancellable(
        &self,
        max: usize,
        cancel: &CancellationToken,
    ) -> Result<usize, String> {
        if max == 0 {
            return Err("zero-length source service request".into());
        }
        let mut cached = tokio::select! {
            ()=cancel.cancelled()=>return Err("source read cancelled".into()),
            ()=self.cancel.cancelled()=>return Err("source owner cancelled".into()),
            cached=self.grant.lock()=>cached,
        };
        loop {
            if cancel.is_cancelled() || self.cancel.is_cancelled() {
                return Err("source read cancelled".into());
            }
            if matches!(&self.owner, BackgroundSourceOwner::Companion { .. }) {
                // Optional foreground custody is physical, but byte service
                // is revocable. Revalidate every bounded bridge range so a
                // selected reader's new Refill projection takes effect before
                // another original-media read is issued.
                *cached = None;
            }
            if self
                .invalidated
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                *cached = None;
            }
            let now = clock_ms();
            if let Some(grant) = cached.as_ref() {
                if let Some(count) = reserve(grant, max, now)? {
                    return Ok(count);
                }
                if now >= grant.expires_at_ms {
                    *cached = None;
                }
            }
            if cached.is_none() {
                *cached = tokio::select! {
                    ()=cancel.cancelled()=>return Err("source read cancelled".into()),
                    ()=self.cancel.cancelled()=>return Err("source owner cancelled".into()),
                    granted=self.claim_service(now)=>granted.map_err(|error|format!("source byte grant: {error}"))?,
                };
                if let Some(grant) = cached.as_ref() {
                    if let Some(count) = reserve(grant, max, clock_ms())? {
                        return Ok(count);
                    }
                }
            }
            let wait = cached.as_ref().map_or(250, |grant| {
                grant.expires_at_ms.saturating_sub(clock_ms()).clamp(1, 250)
            });
            // Enter only after a successful finite receipt with no bytes
            // left. Drop the hold before any next Store RPC or physical read.
            // None/unlimited/error paths must consume ordinary active time.
            let _pacing = cached
                .as_ref()
                .filter(|grant| grant.byte_allowance.is_some() && clock_ms() < grant.expires_at_ms)
                .map(|_| self.pacing_wait());
            tokio::select! {
                ()=cancel.cancelled()=>return Err("source read cancelled".into()),
                ()=self.cancel.cancelled()=>return Err("source owner cancelled".into()),
                ()=self.changed.notified()=>{},
                ()=crate::source_budget::source_pressure_changed().notified()=>{},
                ()=tokio::time::sleep(Duration::from_millis(wait as u64))=>{},
            }
        }
    }
    #[cfg(all(feature = "test-support", target_os = "linux"))]
    pub fn test_pause_acks(&self) -> Vec<SourcePauseAckObservation> {
        self.test_pause_acks.lock().expect("pause ACKs").clone()
    }

    #[cfg(feature = "test-support")]
    pub async fn install_test_service_grant(&self, grant: BackgroundSourceServiceGrant) {
        self.install_test_service_grant_with(|| grant).await;
    }

    /// Start a timed receipt only after acquiring the allocator lock.
    #[cfg(feature = "test-support")]
    pub async fn install_test_service_grant_with(
        &self,
        make_grant: impl FnOnce() -> BackgroundSourceServiceGrant,
    ) {
        let mut grant = self.grant.lock().await;
        *grant = Some(make_grant());
    }

    #[cfg(all(feature = "test-support", target_os = "linux"))]
    pub async fn current_reserved_test_bytes(&self) -> Option<u64> {
        let grant = self.grant.lock().await;
        let receipt = &grant.as_ref()?.receipt_id;
        SPENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(receipt)
            .map(|spent| spent.bytes)
    }

    /// Blocking sparse read workers retain their operation cancellation and
    /// use this same asynchronous allocator through the captured runtime.
    pub fn allowance_blocking(
        &self,
        max: usize,
        cancel: &CancellationToken,
    ) -> Result<usize, String> {
        self.runtime
            .block_on(self.allowance_cancellable(max, cancel))
    }
}

/// This runs inside the pre-existing read owner, never in Drop or a new actor.
/// Close-before-resolve fences delayed registration/renewal acknowledgements.
pub async fn settle_read_lease(
    store: &Arc<dyn plurx_core::store::Store>,
    owner: &plurx_core::store::background_jobs_resources::BackgroundSourceOwner,
    mut receipt: Option<plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken>,
    physical_joined: bool,
) {
    loop {
        match store
            .close_read_attestation_source_lease(owner.clone(), clock_ms())
            .await
        {
            Ok(_) => break,
            Err(error) => {
                tracing::warn!(target: "plurxd::background_jobs::source", %error, "source read lease settlement pending");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
    loop {
        if let Some(held) = receipt.take() {
            if physical_joined {
                super::settle_joined_source_custody(store, held).await;
            } else {
                super::release_unread_source_lease(store, held).await;
            }
            return;
        } else {
            use plurx_core::store::background_jobs_resources::BackgroundSourceRegistration;
            match store
                .register_background_source_custody(owner.clone(), clock_ms())
                .await
            {
                Ok(BackgroundSourceRegistration::Registered(held)) => {
                    receipt = Some(held);
                    continue;
                }
                Ok(
                    BackgroundSourceRegistration::LostOwnership
                    | BackgroundSourceRegistration::NotRequired,
                ) => return,
                Err(error) => {
                    tracing::warn!(target: "plurxd::background_jobs::source", %error, "resolving source read lease receipt")
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[async_trait::async_trait]
impl crate::source_budget::SourceBudget for SourceReadBudget {
    async fn allowance(&self, want: usize) -> Result<usize, String> {
        SourceReadBudget::allowance(self, want).await
    }
}

tokio::task_local! { static SOURCE_BUDGET: Arc<SourceReadBudget>; }

/// The read-only and concrete budget scopes around one boxed operation.
pub type BudgetedWork<F> = tokio::task::futures::TaskLocalFuture<
    Arc<SourceReadBudget>,
    tokio::task::futures::TaskLocalFuture<
        Arc<dyn crate::source_budget::SourceBudget>,
        std::pin::Pin<Box<F>>,
    >,
>;

/// A plain fn, not `async fn`: each `async fn` layer here kept another full
/// copy of `work`, and the two nested scopes tripled the analysis and
/// fragment-index futures (plurxd c0a57a44 stack overflow).
pub fn budgeted<F: std::future::Future>(budget: Arc<SourceReadBudget>, work: F) -> BudgetedWork<F> {
    // The read-only view and concrete handle share one spend ledger.
    let read_budget = Arc::clone(&budget);
    // Keep large probe futures off the daemon worker stack.
    SOURCE_BUDGET.scope(
        budget,
        crate::source_budget::scope(read_budget, Box::pin(work)),
    )
}
pub fn source_budget() -> Option<Arc<SourceReadBudget>> {
    SOURCE_BUDGET.try_with(Arc::clone).ok()
}

impl super::JobFence {
    /// The live claim and the source custody it holds, for a holder that
    /// must name the read it is making. None once the claim is lost or past
    /// its lease, and for a claim that holds no source custody.
    pub async fn held_source_claim(
        &self,
    ) -> Option<(
        plurx_core::store::background_jobs::JobKind,
        plurx_core::store::background_jobs::JobToken,
        plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken,
    )> {
        let custody = self.0.source_custody.clone()?;
        let token = self.snapshot().await?;
        Some((self.0.kind, token, custody))
    }

    /// Whether this claim registered physical source custody. A job whose
    /// resources name no `source_io` key (a contract v2 targeted probe) has
    /// none, and the source service grants bytes only to a custody owner.
    pub fn holds_source_custody(&self) -> bool {
        self.0.source_custody.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(unreachable_code, clippy::diverging_sub_expression)]
    fn budget_scope_holds_its_work_once() {
        // Two nested scopes once kept three copies of the caller's work: the
        // source-probe title future reached 939 KiB (rust-lang/rust#62958).
        async fn heavy() {
            let held = [1_u8; 64 * 1024];
            tokio::task::yield_now().await;
            std::hint::black_box(&held);
        }
        fn size<F: std::future::Future>(_: impl FnOnce() -> F) -> usize {
            std::mem::size_of::<F>()
        }
        let work = size(heavy);
        let scoped = size(|| budgeted(unreachable!(), heavy()));
        assert!(
            scoped <= work + 1024,
            "budget scope holds its {work}-byte work in {scoped} bytes"
        );
    }

    #[tokio::test]
    async fn ambient_read_allowance_uses_the_same_scoped_budget() {
        let (_, _, active) = crate::background_jobs::tests::active().await;
        let budget = active.fence().source_budget();
        let port: Arc<dyn crate::source_budget::SourceBudget> = budget.clone();
        assert!(source_budget().is_none());
        assert!(crate::source_budget::current().is_none());

        budgeted(Arc::clone(&budget), async {
            assert!(Arc::ptr_eq(
                &source_budget().expect("concrete budget"),
                &budget
            ));
            assert!(Arc::ptr_eq(
                &crate::source_budget::current().expect("read allowance"),
                &port,
            ));
        })
        .await;

        assert!(source_budget().is_none());
        assert!(crate::source_budget::current().is_none());
        active.finish().await;
    }

    /// Regression for the plurxd c0a57a44 tokio-worker stack overflow: each
    /// nested `async fn` scope kept another full copy of `work`, tripling the
    /// analysis and fragment-index futures that run under this budget.
    #[tokio::test]
    async fn budgeted_holds_one_copy_of_its_work() {
        async fn large_work() -> usize {
            let held = std::hint::black_box([3_u8; 64 * 1024]);
            tokio::task::yield_now().await;
            held.iter().map(|byte| usize::from(*byte)).sum()
        }
        let (_, _, active) = crate::background_jobs::tests::active().await;
        let work = std::mem::size_of_val(&large_work());
        assert!(work >= 64 * 1024, "fixture must be large: {work}");
        let wrapped = budgeted(active.fence().source_budget(), large_work());
        assert!(
            std::mem::size_of_val(&wrapped) < work + 1024,
            "budgeted holds {} bytes for {work} bytes of work",
            std::mem::size_of_val(&wrapped)
        );
        assert_eq!(wrapped.await, 3 * 64 * 1024);
        active.finish().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn finite_wait_drop_closes_confirmed_slot_credit_before_driver_poll() {
        use plurx_core::process::bounded::SourcePauseController;
        let (_store, _job, active) = crate::background_jobs::tests::active().await;
        let budget = active.fence().source_budget();
        let control = SourcePauseController::new_slot_gated(Duration::from_secs(1));
        let _binding = budget.bind_pause_controller(control.clone());
        let revision = control.request_pause();
        assert!(control.confirm_pause_slot(revision));
        let wait = budget.pacing_wait();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let credited = control.paused_duration();
        assert!(credited >= Duration::from_millis(30));
        drop(wait);
        assert_eq!(budget.pacing_waiters(), 0);
        assert_eq!(control.quota_waiters(), 0);
        let after_drop = control.paused_duration();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            control.paused_duration(),
            after_drop,
            "finite credit must stop at the waiter's synchronous drop"
        );
        assert!(control.resume(revision));
        drop(_binding);
        active.finish().await;
    }

    #[tokio::test]
    async fn direct_hash_clock_excludes_only_known_finite_quota_waits() {
        let (_store, _job, active) = crate::background_jobs::tests::active().await;
        let budget = active.fence().source_budget();
        let clock = SourcePacingClock::default();
        let deadline = clock.deadline(Duration::from_millis(100));
        tokio::pin!(deadline);
        let holding = clock.scope(async {
            let guard = budget.pacing_wait();
            tokio::time::sleep(Duration::from_millis(180)).await;
            drop(guard);
        });
        tokio::pin!(holding);
        tokio::select! {
            ()=&mut deadline=>panic!("finite byte service waiting consumed active hash budget"),
            ()=&mut holding=>{},
        }
        assert_eq!(budget.pacing_waiters(), 0);
        let active_started = tokio::time::Instant::now();
        // Neither an actual read nor a refused budget request enters the
        // quota-wait clock. They remain ordinary active execution time.
        assert!(budget.allowance(0).await.is_err());
        let root = std::fs::canonicalize(std::env::temp_dir()).expect("canonical temp directory");
        let directory = tempfile::tempdir_in(root).expect("create source test temp directory");
        let source = directory.path().join("active-read.bin");
        tokio::fs::write(&source, vec![1u8; 4096])
            .await
            .expect("write active-read fixture");
        assert_eq!(
            tokio::fs::read(source)
                .await
                .expect("read active-read fixture")
                .len(),
            4096
        );
        deadline.await;
        assert!(active_started.elapsed() >= Duration::from_millis(70));
        assert!(active_started.elapsed() < Duration::from_millis(250));
        active.finish().await;
    }

    #[test]
    fn renewing_permission_inside_the_same_epoch_never_forgets_spent_bytes() {
        let epoch = clock_ms() / 5000;
        let now = epoch * 5000;
        let mut grant = BackgroundSourceServiceGrant {
            receipt_id: uuid::Uuid::new_v4().to_string(),
            epoch_id: epoch,
            expires_at_ms: now + 1000,
            byte_allowance: Some(1024),
            resource_keys: vec!["source_io".into()],
        };
        assert_eq!(
            reserve(&grant, 700, now + 1).expect("first permission"),
            Some(700)
        );
        grant.expires_at_ms = now + 4000;
        assert_eq!(
            reserve(&grant, 700, now + 1500).expect("renewed same receipt"),
            Some(324)
        );
        assert_eq!(
            reserve(&grant, 1, now + 1501).expect("same epoch exhausted"),
            None
        );
    }

    #[test]
    fn replayed_epoch_receipts_share_spend_and_never_reset_finite_allowance() {
        let now = clock_ms();
        let grant = BackgroundSourceServiceGrant {
            receipt_id: uuid::Uuid::new_v4().to_string(),
            epoch_id: now / 5000,
            expires_at_ms: now + 5000,
            byte_allowance: Some(1024),
            resource_keys: vec!["source_io".into()],
        };
        assert_eq!(reserve(&grant, 700, now).expect("first helper"), Some(700));
        assert_eq!(
            reserve(&grant.clone(), 700, now).expect("replayed receipt in second helper"),
            Some(324)
        );
        assert_eq!(reserve(&grant, 1, now).expect("exhausted"), None);
        assert_eq!(
            reserve(&grant, 700, now + 5000).expect("expired grants cannot spend"),
            None
        );
    }
}

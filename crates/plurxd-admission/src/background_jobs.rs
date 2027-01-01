//! Production lifecycle for common durable claims. A physical worker keeps
//! its admission guard until its child has joined; this module owns only the
//! durable token, monotonic deadline and cancellation notification.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use plurx_core::cluster::coordination::ClusterJobAuthority;
use plurx_core::error::StoreError;
use plurx_core::store::background_jobs::{
    BackgroundJob, ClaimJob, ClaimOutcome, ClaimPath, ClaimResolution, JobPublishOutcome,
    JobSettlement, JobToken, PublishTranscodeJob, ReaderWait, ReaderWaitCursor, RenewJobs,
    RenewOutcome, ResolveClaim, SettleJob, TranscodeJobOutput, JOB_LEASE_MS, JOB_RENEW_INTERVAL_MS,
};
use plurx_core::store::Store;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use plurx_core::{
    store::dv_m7_attempts::{
        M7CandidateAnchor, M7CandidateAuthority, M7CandidateIntent, M7CandidateLedger,
        M7CandidatePlan, M7CandidateReservation, M7CandidateScope,
    },
    transcode::dv_m7_receipt::M7SourceProbe,
};
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[cfg(any(test, feature = "test-support"))]
#[path = "background_job_faults.rs"]
pub mod faults;
#[path = "background_job_metrics.rs"]
mod metrics;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use metrics::claim_skipped;
use metrics::Event;
pub use metrics::{accepted_claims, prometheus};

#[path = "background_jobs/source.rs"]
mod source;
pub use source::{budgeted, settle_read_lease, source_budget, SourcePacingClock, SourceReadBudget};

const PUBLICATION_MARGIN: Duration = Duration::from_secs(3);

/// Why one claimed copy/encoded output preparation ended without publishing.
/// The class, not the message, decides the durable settlement: a preparation
/// that is refused for a reason that will hold on every rerun must consume
/// its attempt budget instead of re-running a full remux/encode forever.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreparationError {
    /// Preemption by a viewer, a lost lease, the pass deadline or a busy
    /// owner. No attempt is consumed; the row is queued again.
    Yield(&'static str),
    /// A store, I/O or process failure. Consumes one attempt through the
    /// shared retry backoff, so the attempt limit bounds a persistent fault.
    Retry(String),
    /// The same payload against the same facts refuses identically on every
    /// run (unsupported payload, changed policy, identity or delivery).
    Fail(&'static str),
    /// The source or the recipe the job names is gone or changed.
    Stop(&'static str),
}

impl std::fmt::Display for PreparationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Yield(code) => write!(f, "yield: {code}"),
            Self::Retry(detail) => write!(f, "retry: {detail}"),
            Self::Fail(code) => write!(f, "fail: {code}"),
            Self::Stop(code) => write!(f, "stop: {code}"),
        }
    }
}

/// Unclassified failures from store, filesystem and process layers are
/// transient by default; deterministic refusals are named explicitly.
impl From<String> for PreparationError {
    fn from(detail: String) -> Self {
        Self::Retry(detail)
    }
}

impl From<&str> for PreparationError {
    fn from(detail: &str) -> Self {
        Self::Retry(detail.to_owned())
    }
}

impl PreparationError {
    /// Durable settlement plus the bounded pass-telemetry reason. `preempted`
    /// is the caller's re-observation of lease loss, owner preemption or the
    /// pass deadline: a transient-looking error raised while a viewer was
    /// taking the owner is that preemption, not a consumed attempt.
    pub fn settlement(
        &self,
        job: &BackgroundJob,
        retry_code: &'static str,
        preempted: bool,
        now_ms: i64,
    ) -> (JobSettlement, &'static str) {
        match self {
            Self::Yield(code) => (
                JobSettlement::Yield {
                    error_code: Some((*code).to_owned()),
                    checkpoint: None,
                    not_before_ms: now_ms.saturating_add(5_000),
                },
                "yielded",
            ),
            Self::Retry(_) if preempted => (
                JobSettlement::Yield {
                    error_code: Some("preempted".to_owned()),
                    checkpoint: None,
                    not_before_ms: now_ms.saturating_add(5_000),
                },
                "yielded",
            ),
            Self::Retry(_) => (
                JobSettlement::Retry {
                    error_code: retry_code.to_owned(),
                    not_before_ms: now_ms
                        .saturating_add(retry_delay_ms(&job.id, job.failed_attempts)),
                },
                "retry",
            ),
            Self::Fail(code) => (
                JobSettlement::Fail {
                    error_code: (*code).to_owned(),
                },
                "failed",
            ),
            Self::Stop(code) => (
                JobSettlement::Stop {
                    error_code: (*code).to_owned(),
                },
                "stopped",
            ),
        }
    }
}

/// One finite Copy watchdog covers resolution through historical settlement.
/// Returning drops the owned operation before its caller settles or retires;
/// cancellation does not assert that an already-dispatched SQL write rolled back.
pub async fn watch_copy_preparation(
    fence: &JobFence,
    deadline: Instant,
    still_idle: impl Fn() -> bool,
    operation: impl std::future::Future<Output = Result<bool, PreparationError>>,
) -> Result<bool, PreparationError> {
    let lost = fence.loss_token();
    if lost.is_cancelled() && !fence.copy_output_completed() {
        return Err(PreparationError::Yield("lease_lost"));
    }
    if Instant::now() >= deadline {
        return Err(PreparationError::Yield("pass_deadline"));
    }
    if !still_idle() {
        return Err(PreparationError::Yield("preempted"));
    }
    tokio::pin!(operation);
    loop {
        tokio::select! {
            biased;
            result = &mut operation => return result,
            _ = tokio::time::sleep_until(deadline) =>
                return Err(PreparationError::Yield("pass_deadline")),
            _ = lost.cancelled(), if !fence.copy_output_completed() => {
                if !fence.copy_output_completed() {
                    // Settlement may be historical; the caller's settle is
                    // refused by the fence either way.
                    return Err(PreparationError::Yield("lease_lost"));
                }
            },
            _ = tokio::time::sleep(crate::fragment_admission::PRODUCER_POLL) => {
                if !still_idle() {
                    return Err(PreparationError::Yield("preempted"));
                }
            },
        }
    }
}

/// Disposable per-loop pacing. Empty polls never need a durable timestamp.
pub struct IdlePoll {
    idle_rounds: u32,
    jitter: u64,
}
impl Default for IdlePoll {
    fn default() -> Self {
        Self::new()
    }
}

impl IdlePoll {
    pub fn new() -> Self {
        Self {
            idle_rounds: 0,
            jitter: uuid::Uuid::new_v4().as_u128() as u64,
        }
    }
    /// Only callers with an acknowledged per-pass publication may use the
    /// burst delay. Claims, retries and yields are not productive outcomes.
    pub fn after_completion(&mut self, published: bool) -> Duration {
        if !published {
            return self.delay(false);
        }
        self.idle_rounds = 0;
        self.jitter = self
            .jitter
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        Duration::from_millis(100 + self.jitter % 151)
    }

    pub fn delay(&mut self, progressed: bool) -> Duration {
        if progressed {
            self.idle_rounds = 0;
        }
        let base_ms = (5000_u64 << self.idle_rounds.min(3)).min(25_000);
        self.jitter = self
            .jitter
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        let delay = Duration::from_millis(base_ms + self.jitter % 5001);
        if !progressed {
            self.idle_rounds = self.idle_rounds.saturating_add(1);
        }
        delay
    }
}

pub fn retry_delay_ms(id: &str, failed_attempts: i64) -> i64 {
    let base = match failed_attempts {
        0 => 5_000,
        1 => 30_000,
        2 => 120_000,
        _ => 600_000,
    };
    let jitter = id.bytes().fold(failed_attempts as u64, |seed, byte| {
        seed.wrapping_mul(31).wrapping_add(u64::from(byte))
    }) % (base as u64 / 5);
    base + jitter as i64
}

fn unix_ms() -> Result<i64, StoreError> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| StoreError::Task(format!("background clock precedes epoch: {error}")))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|_| StoreError::Task("background clock overflow".into()))
}

fn settlement_event(settlement: &JobSettlement) -> Event {
    match settlement {
        JobSettlement::Yield { .. } => Event::Yield,
        JobSettlement::Retry { .. } | JobSettlement::Fail { .. } => Event::ChargedFailure,
        JobSettlement::Cancel | JobSettlement::Stop { .. } => Event::Cancel,
    }
}

struct ClaimState {
    token: Option<JobToken>,
    cancelling: bool,
    // Set only by a positive same-original-claim Store result.
    logical_closed: bool,
}

struct OriginalHeartbeat {
    task: Option<plurx_core::adaptive_resources::runtime::application::OriginalUnitTask>,
    registered: bool,
    failed: bool,
    frame_bytes: usize,
}

fn original_claim_binding(token: &JobToken) -> [u8; 32] {
    use sha2::Digest as _;
    let JobToken {
        job_id,
        node_id,
        boot_id,
        claim_id,
        fence,
        revision: _,
        lease_expires_ms: _,
    } = token;
    let mut digest = sha2::Sha256::new();
    digest.update(b"plurx:live-background-original-claim:v1");
    for value in [job_id, node_id, boot_id, claim_id] {
        digest.update(value.len().to_le_bytes());
        digest.update(value.as_bytes());
    }
    digest.update(fence.to_le_bytes());
    digest.finalize().into()
}

/// Application-task and logical Store facts only; never a native close or
/// accounting capability. The constructor stays inside the original owner.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
    )
)]
pub struct BackgroundControllerClosed {
    binding: [u8; 32],
    joined: bool,
    logical_closed: bool,
}
impl BackgroundControllerClosed {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub fn closes_original(&self, token: &JobToken) -> bool {
        self.binding == original_claim_binding(token) && self.joined && self.logical_closed
    }
}

struct Inner {
    kind: plurx_core::store::background_jobs::JobKind,
    started: Instant,
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    state: Mutex<ClaimState>,
    claim_binding: [u8; 32],
    stop: CancellationToken,
    heartbeat: Mutex<OriginalHeartbeat>,
    // Actual outer payload destruction, distinct from either joined task or
    // logical claim closure. Only the owning carrier's Drop sets this flag.
    payloads_dropped: AtomicBool,
    application: plurx_core::adaptive_resources::runtime::application::PendingApplicationGroup,
    deadline: watch::Sender<Instant>,
    lost: CancellationToken,
    /// Historical acknowledged completion only; never artifact authority.
    copy_output_completed: AtomicBool,
    /// Retained independently of the renewable/retired job token. `finish`
    /// releases it; otherwise the store sweep does once its authority lapses.
    source_custody:
        Option<plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken>,
    source_budget: Arc<SourceReadBudget>,
}

/// What a fenced fragment-index publication did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentPublication {
    /// The artifact is catalogued and the job succeeded.
    Published,
    /// The claim may no longer publish here, so the Store was not asked.
    NotAttempted,
    /// The Store refused the artifact. The attempt may still own its job, to
    /// settle; if it does not, settling writes nothing.
    Refused,
}

/// What a fenced F+ publication did.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug, PartialEq, Eq)]
pub enum RefitPublication {
    /// The table is the file's current one and the job succeeded.
    Published,
    /// The attempt no longer owns the title (cancelled, superseded, lease
    /// lost): nothing was written and nothing is left to settle.
    Fenced,
    /// The title already has a table this one never replaces. The attempt
    /// still owns its job, to settle.
    Outranked,
    /// The rows fail their own check (a non-finite number, a table over the
    /// one-write bound, rows that disagree with their digest): the same rows
    /// fail again, so the attempt fails.
    Invalid(String),
}

#[derive(Clone)]
pub struct JobFence(
    Arc<plurx_core::adaptive_resources::runtime::application::ApplicationPayload<Inner>>,
);

pub struct ActiveBackgroundJob {
    fence: JobFence,
}

/// Own the encoded pass's actual rich job and its original controller. A
/// cancelled pass drops these values before publishing only that payload
/// destruction; the SAME original heartbeat handle remains in JobFence.
pub struct BackgroundJobController {
    payload: plurx_core::adaptive_resources::runtime::application::ApplicationPayload<
        BackgroundControllerPayload,
    >,
    fence: JobFence,
}
struct BackgroundControllerPayload {
    job: Option<BackgroundJob>,
    active: Option<ActiveBackgroundJob>,
    fence: JobFence,
}
impl BackgroundJobController {
    pub fn new(job: BackgroundJob, active: ActiveBackgroundJob) -> Self {
        let fence = active.fence();
        let payload = fence
            .0
            .application
            .wrap(BackgroundControllerPayload {
                job: Some(job),
                active: Some(active),
                fence: fence.clone(),
            })
            .expect("private original controller registration precedes M sealing");
        Self { payload, fence }
    }
    pub fn job(&self) -> &BackgroundJob {
        self.payload.job.as_ref().expect("owned original job")
    }
    pub fn fence(&self) -> JobFence {
        self.fence.clone()
    }
    /// The exact owned outer finish future, measured without constructing or
    /// polling a job/controller. Private Tokio task headers stay separate.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub fn frame_bytes() -> usize {
        fn size<A, F: std::future::Future>(_: impl Fn(A) -> F) -> usize {
            std::mem::size_of::<F>()
        }
        size(Self::finish)
    }
    pub async fn finish(self) -> BackgroundControllerClosed {
        let receipt = self.fence.finish_original_worker().await;
        metrics::execution(self.fence.0.kind, self.fence.0.started.elapsed());
        // self's Drop destroys job/active before the payload marker is set.
        receipt
    }
}
impl Drop for BackgroundControllerPayload {
    fn drop(&mut self) {
        let Self { job, active, fence } = self;
        drop(job.take());
        drop(active.take());
        fence.0.payloads_dropped.store(true, Ordering::Release);
    }
}

/// Tell the Store that this node could run `jobs` but for taken readers, so
/// their group gets its turn (`plurx_core::store::reader_turns`). Pass only
/// jobs this node can execute. A want is a hint: failing to record one costs
/// a pass, not the work.
pub async fn want_reader(store: &dyn Store, node_id: &str, jobs: &[String]) {
    let Ok(now_ms) = unix_ms() else {
        return;
    };
    if let Err(error) = store.want_reader_for_jobs(jobs, node_id, now_ms).await {
        tracing::debug!(target: "plurxd::background_jobs", %error, "reader want not recorded");
    }
}

/// Where this node's search for a job to ask with stands on each full disk.
///
/// A queue can hold any number of jobs this node cannot make, so one page may
/// have none it can. The next pass goes on from there instead of reading the
/// same page again, which would leave the live jobs behind it unasked for.
/// One worker owns one of these for one kind of job.
#[derive(Debug, Default)]
pub struct ReaderSearch(std::sync::Mutex<std::collections::BTreeMap<String, ReaderWaitCursor>>);

impl ReaderSearch {
    /// The next page of jobs of `kind` that wait on each full disk.
    async fn page(
        &self,
        store: &dyn Store,
        kind: plurx_core::store::background_jobs::JobKind,
        node: &str,
    ) -> Result<Vec<ReaderWait>, StoreError> {
        let after = self.places().clone();
        store
            .jobs_waiting_for_reader(kind, node, unix_ms()?, &after)
            .await
    }

    /// Stay at the job `asked` found on a disk, or move past a page that had
    /// none. A disk that offered nothing keeps its place: its want is fresh.
    fn settle(&self, page: &[ReaderWait], asked: &std::collections::BTreeMap<String, String>) {
        let mut places = self.places();
        for wait in page {
            if asked.get(&wait.key).is_none_or(|id| *id == wait.job.id) {
                places.insert(
                    wait.key.clone(),
                    ReaderWaitCursor {
                        created_at_ms: wait.job.created_at_ms,
                        id: wait.job.id.clone(),
                    },
                );
            }
        }
    }

    fn places(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::BTreeMap<String, ReaderWaitCursor>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A failed RPC is not a failed claim. Resolve the same identity while the
/// caller continues holding its local permit; do not try another candidate
/// merely because the first acknowledgement disappeared.
///
/// `claim_write` and `claim_refused` count proposals only, so their ratio is
/// the share of proposals the statement refused. A claim this node's applied
/// replica showed the statement refusing was never proposed: it counts
/// `claim_skipped{reason}` and nothing else. A claim the authoritative
/// pre-read settled, or one whose call failed before saying, is neither.
pub async fn claim_with_resolution(
    store: &dyn Store,
    candidate: &BackgroundJob,
    request: ClaimJob,
) -> Result<Option<(BackgroundJob, Instant)>, StoreError> {
    let kind = request.kind;
    let node_id = request.node_id.clone();
    let issued = Instant::now();
    let queue_age = request
        .now_ms
        .saturating_sub(candidate.created_at_ms)
        .max(0) as u64;
    let mut path = None;
    let result = claim_with_resolution_inner(store, request, &mut path).await;
    // Library work has turns of its own.
    use plurx_core::store::background_jobs::JobKind;
    if matches!(result, Ok(None))
        && !matches!(kind, JobKind::LibraryScan | JobKind::MetadataRefresh)
    {
        // The caller holds this node's capacity for the job, so a refusal
        // for want of a reader is the only thing in its way.
        want_reader(store, &node_id, std::slice::from_ref(&candidate.id)).await;
    }
    if let Some(ClaimPath::Skipped(block)) = path {
        metrics::claim_skipped(kind, block);
        return result;
    }
    let proposed = path == Some(ClaimPath::Proposed);
    if proposed {
        metrics::event(kind, Event::ClaimWrite);
    }
    metrics::claim_latency(kind, issued.elapsed());
    match &result {
        Ok(Some(_)) => {
            metrics::event(kind, Event::ClaimAccepted);
            metrics::queue_wait(kind, Duration::from_millis(queue_age));
            if candidate.state == plurx_core::store::background_jobs::JobState::Running {
                metrics::event(kind, Event::Takeover);
            }
        }
        Ok(None) if proposed => metrics::event(kind, Event::ClaimRefused),
        Ok(None) => {}
        Err(_) => metrics::event(kind, Event::ClaimError),
    }
    result
}

async fn claim_with_resolution_inner(
    store: &dyn Store,
    request: ClaimJob,
    path: &mut Option<ClaimPath>,
) -> Result<Option<(BackgroundJob, Instant)>, StoreError> {
    let issued = Instant::now();
    let deadline = issued + Duration::from_millis(JOB_LEASE_MS as u64);
    // `claim_artifact_job` is `claim_job` behind the same artifact-kind check
    // this worker already branches on; the attempt form reports the path.
    let claimed = store.claim_job_attempt(request.clone()).await;
    #[cfg(any(test, feature = "test-support"))]
    let claimed = faults::after_commit(faults::CLAIM, claimed);
    let claimed = claimed.map(|attempt| {
        *path = Some(attempt.path);
        attempt.outcome
    });
    match claimed {
        Ok(ClaimOutcome::Claimed { job }) if Instant::now() < deadline => {
            let remaining = job.token.as_ref().map_or(0, |token| {
                token
                    .lease_expires_ms
                    .saturating_sub(request.now_ms)
                    .clamp(0, JOB_LEASE_MS)
            });
            let confirmed_deadline = issued + Duration::from_millis(remaining as u64);
            return Ok((Instant::now() < confirmed_deadline).then_some((*job, confirmed_deadline)));
        }
        Ok(_) => return Ok(None),
        Err(error) => {
            tracing::warn!(target: "plurxd::background_jobs", job = request.job_id, %error, "resolving ambiguous background claim")
        }
    }
    while Instant::now() < deadline {
        let resolution = store
            .resolve_claim(ResolveClaim {
                job_id: request.job_id.clone(),
                node_id: request.node_id.clone(),
                boot_id: request.boot_id.clone(),
                claim_id: request.claim_id.clone(),
                fence: None,
                dispatched_at_ms: request.dispatched_at_ms,
                now_ms: unix_ms()?,
            })
            .await;
        match resolution {
            Ok(ClaimResolution::Running { token }) if Instant::now() < deadline => {
                // A takeover charges the abandoned attempt and can change
                // scheduling/checkpoint state. Recover the committed row,
                // never pair a new token with the pre-claim candidate image.
                if let Ok(Some(job)) = store.background_job(&request.job_id).await {
                    if job.token.as_ref() == Some(&token)
                        && job
                            .supported_payload()
                            .is_ok_and(|payload| payload.kind() == request.kind)
                    {
                        let remaining = token
                            .lease_expires_ms
                            .saturating_sub(request.now_ms)
                            .clamp(0, JOB_LEASE_MS);
                        let confirmed_deadline = issued + Duration::from_millis(remaining as u64);
                        return Ok((Instant::now() < confirmed_deadline)
                            .then_some((job, confirmed_deadline)));
                    }
                }
            }
            Ok(ClaimResolution::CancelRequested { cleanup_token }) => {
                store
                    .settle_job(SettleJob {
                        token: cleanup_token,
                        settlement: JobSettlement::Cancel,
                        now_ms: unix_ms()?,
                    })
                    .await?;
                return Ok(None);
            }
            Ok(ClaimResolution::LostOwnership | ClaimResolution::Settled { .. }) => {
                return Ok(None)
            }
            Ok(ClaimResolution::Running { .. } | ClaimResolution::ExpiredOrPruned) | Err(_) => {
                // Absence cannot prove that a timed-out write is not still in
                // flight. The original fixed lease deadline bounds this wait.
            }
        }
        tokio::time::sleep_until((Instant::now() + Duration::from_millis(250)).min(deadline)).await;
    }
    Ok(None)
}

/// Called by the operation owner after its read/child join, or before input
/// was ever exposed: deletes its source lease so the capacity frees now. A
/// lost delete costs nothing more than waiting for the lease's expiry.
pub async fn settle_joined_source_custody(
    store: &Arc<dyn Store>,
    receipt: plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken,
) {
    for attempt in 0..3 {
        let deleted = store
            .release_background_source_custody(receipt.clone(), unix_ms().unwrap_or_default())
            .await;
        #[cfg(any(test, feature = "test-support"))]
        let deleted = faults::after_commit(faults::SOURCE_RELEASE, deleted);
        match deleted {
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(target: "plurxd::background_jobs", lease_id=%receipt.custody_id,%error,attempt,
                "source lease release failed; it frees at expiry")
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Deletes the source lease of an operation that never exposed input, and
/// retries until the store answers: nothing else ends a lease whose owner
/// registered it and then never started reading.
pub async fn release_unread_source_lease(
    store: &Arc<dyn Store>,
    receipt: plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken,
) {
    loop {
        match store
            .release_background_source_custody(receipt.clone(), unix_ms().unwrap_or_default())
            .await
        {
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(target: "plurxd::background_jobs", custody_id=%receipt.custody_id,%error,
                "no-reader source deletion remains pending")
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// A registration error may be a committed insert with a lost acknowledgement.
/// Close the exact claim before resolving it, so no delayed write can create a
/// source reader after a no-reader receipt is released.
async fn settle_unstarted_job_source(
    store: &Arc<dyn Store>,
    owner: plurx_core::store::background_jobs_resources::BackgroundSourceOwner,
    mut receipt: Option<plurx_core::store::background_jobs_resources::BackgroundSourceCustodyToken>,
) {
    let plurx_core::store::background_jobs_resources::BackgroundSourceOwner::Job { token } = &owner
    else {
        return;
    };
    loop {
        let now_ms = unix_ms().unwrap_or_default();
        let resolution = store
            .resolve_claim(ResolveClaim {
                job_id: token.job_id.clone(),
                node_id: token.node_id.clone(),
                boot_id: token.boot_id.clone(),
                claim_id: token.claim_id.clone(),
                fence: Some(token.fence),
                dispatched_at_ms: now_ms,
                now_ms,
            })
            .await;
        let settlement = match resolution {
            Ok(ClaimResolution::Running { token }) => Some((
                token,
                JobSettlement::Yield {
                    error_code: Some("source_registration_unavailable".into()),
                    checkpoint: None,
                    not_before_ms: now_ms,
                },
            )),
            Ok(ClaimResolution::CancelRequested { cleanup_token }) => {
                Some((cleanup_token, JobSettlement::Cancel))
            }
            Ok(
                ClaimResolution::LostOwnership
                | ClaimResolution::Settled { .. }
                | ClaimResolution::ExpiredOrPruned,
            ) => break,
            Err(error) => {
                tracing::warn!(target: "plurxd::background_jobs", %error,job=%token.job_id,
                "unstarted source claim fencing will retry");
                None
            }
        };
        if let Some((token, settlement)) = settlement {
            if let Err(error) = store
                .settle_job(SettleJob {
                    token,
                    settlement,
                    now_ms,
                })
                .await
            {
                tracing::warn!(target: "plurxd::background_jobs", %error,"unstarted source claim settlement will retry");
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    loop {
        if let Some(held) = receipt.take() {
            release_unread_source_lease(store, held).await;
            return;
        }
        match store.register_background_source_custody(owner.clone(), unix_ms().unwrap_or_default()).await {
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::Registered(held)) => {
                receipt = Some(held);
            }
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::NotRequired
                | plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::LostOwnership) => return,
            Err(error) => tracing::warn!(target: "plurxd::background_jobs", %error,"unstarted source receipt resolution will retry"),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

impl ActiveBackgroundJob {
    pub async fn start(
        store: Arc<dyn Store>,
        authority: Arc<dyn ClusterJobAuthority>,
        token: JobToken,
        deadline: Instant,
        kind: plurx_core::store::background_jobs::JobKind,
    ) -> Result<Self, StoreError> {
        token.validate()?;
        if Instant::now() >= deadline {
            return Err(StoreError::Task(
                "background claim acknowledgement arrived after its deadline".to_owned(),
            ));
        }
        let owner = plurx_core::store::background_jobs_resources::BackgroundSourceOwner::Job {
            token: token.clone(),
        };
        let registration = store
            .register_background_source_custody(owner.clone(), unix_ms()?)
            .await;
        #[cfg(any(test, feature = "test-support"))]
        let registration = faults::after_commit(faults::SOURCE_REGISTER, registration);
        let source_custody = match registration {
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::Registered(receipt)) => Some(receipt),
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::NotRequired) => None,
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::LostOwnership) => {
                return Err(StoreError::Task("source custody claim unavailable before execution".into()));
            }
            Err(error) => {
                settle_unstarted_job_source(&store, owner, None).await;
                return Err(error);
            }
        };
        if Instant::now() >= deadline {
            settle_unstarted_job_source(&store, owner, source_custody).await;
            return Err(StoreError::Task(
                "source custody registration exceeded the claim deadline".into(),
            ));
        }
        let lost = CancellationToken::new();
        let source_budget = SourceReadBudget::new(
            Arc::clone(&store),
            source_custody
                .as_ref()
                .map_or(owner, |receipt| receipt.owner.clone()),
            lost.clone(),
        );
        let (deadline, _) = watch::channel(deadline);
        let application =
            plurx_core::adaptive_resources::runtime::application::PendingApplicationGroup::new();
        let fence = JobFence(Arc::new(
            application
                .wrap(Inner {
                    kind,
                    started: Instant::now(),
                    store,
                    authority,
                    claim_binding: original_claim_binding(&token),
                    state: Mutex::new(ClaimState {
                        token: Some(token),
                        cancelling: false,
                        logical_closed: false,
                    }),
                    stop: CancellationToken::new(),
                    heartbeat: Mutex::new(OriginalHeartbeat {
                        task: None,
                        registered: false,
                        failed: false,
                        frame_bytes: 0,
                    }),
                    payloads_dropped: AtomicBool::new(false),
                    application: application.clone(),
                    deadline,
                    lost,
                    copy_output_completed: AtomicBool::new(false),
                    source_custody,
                    source_budget,
                })
                .map_err(|_| {
                    StoreError::Task("original controller state registration failed".to_owned())
                })?,
        ));
        let heartbeat_stop = fence.0.stop.clone();
        let heartbeat_fence = fence.clone();
        let (start, registered) = tokio::sync::oneshot::channel();
        let heartbeat_future = async move {
            if registered.await.is_err() {
                return;
            }
            let mut tick =
                tokio::time::interval(Duration::from_millis(JOB_RENEW_INTERVAL_MS as u64));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                let deadline = *heartbeat_fence.0.deadline.borrow();
                tokio::select! {
                    biased;
                    () = heartbeat_stop.cancelled() => break,
                    () = tokio::time::sleep_until(deadline) => {
                        heartbeat_fence.0.lost.cancel();
                        break;
                    }
                    _ = tick.tick() => {}
                }
                let renewal = heartbeat_fence.renew();
                tokio::pin!(renewal);
                let renewed = tokio::select! {
                    biased;
                    () = heartbeat_stop.cancelled() => {
                        // A dispatched write must finish before retirement
                        // samples its final token, even during shutdown.
                        let _ = renewal.await;
                        break;
                    }
                    () = tokio::time::sleep_until(deadline) => {
                        heartbeat_fence.0.lost.cancel();
                        let _ = renewal.await;
                        break;
                    }
                    result = &mut renewal => result,
                };
                if !matches!(renewed, Ok(true)) {
                    if let Err(error) = renewed {
                        tracing::warn!(target: "plurxd::background_jobs", %error, "background renewal lost authority");
                    }
                    heartbeat_fence.0.lost.cancel();
                    break;
                }
            }
        };
        let frame_bytes = std::mem::size_of_val(&heartbeat_future);
        let heartbeat = fence
            .0
            .application
            .spawn_original(heartbeat_future)
            .map_err(|_| StoreError::Task("original heartbeat registration failed".to_owned()))?;
        {
            let mut original = fence
                .0
                .heartbeat
                .try_lock()
                .expect("controller not yet published");
            original.task = Some(heartbeat);
            original.registered = true;
            original.frame_bytes = frame_bytes;
        }
        let _ = start.send(());
        Ok(Self { fence })
    }

    pub fn fence(&self) -> JobFence {
        self.fence.clone()
    }

    /// Call only after the handler's child and output work have joined.
    pub async fn finish(self) {
        let _ = self.fence.finish_original_worker().await;
        metrics::execution(self.fence.0.kind, self.fence.0.started.elapsed());
    }
}

impl Drop for ActiveBackgroundJob {
    fn drop(&mut self) {
        self.fence.0.lost.cancel();
        self.fence.0.stop.cancel();
        // Dropping the caller does not establish that the child exited. Keep
        // the exact heartbeat owner and let the source lease lapse on its
        // own if the worker never supplies a joined completion.
    }
}

impl JobFence {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub fn same_controller_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    #[cfg(any(test, feature = "test-support"))]
    pub fn outer_payloads_dropped(&self) -> bool {
        self.0.payloads_dropped.load(Ordering::Acquire)
    }

    /// Known requested owner/frame capacity only. Private Tokio task/channel
    /// and cancellation-token allocations remain an explicit wider unknown.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub async fn controller_requested_heap_bytes(&self) -> Option<usize> {
        let Inner {
            kind: _,
            started: _,
            store: _,
            authority: _,
            state,
            claim_binding: _,
            stop: _,
            heartbeat,
            payloads_dropped: _,
            application: _,
            deadline: _,
            lost: _,
            copy_output_completed: _,
            source_custody: _,
            source_budget: _,
        } = &**self.0;
        let frame_bytes = {
            let original = heartbeat.lock().await;
            let OriginalHeartbeat {
                task: _,
                registered,
                failed: _,
                frame_bytes,
            } = &*original;
            if !registered {
                return None;
            }
            *frame_bytes
        };
        let state = state.lock().await;
        let ClaimState {
            token,
            cancelling: _,
            logical_closed: _,
        } = &*state;
        let mut bytes = std::mem::size_of::<
            plurx_core::adaptive_resources::runtime::application::ApplicationPayload<Inner>,
        >()
        .checked_add(2 * std::mem::size_of::<usize>())?
        .checked_add(frame_bytes)?
        .checked_add(std::mem::size_of_val(&self.finish_original_controller()))?;
        if let Some(token) = token {
            let JobToken {
                job_id,
                node_id,
                boot_id,
                claim_id,
                fence: _,
                revision: _,
                lease_expires_ms: _,
            } = token;
            let payload = [job_id, node_id, boot_id, claim_id]
                .into_iter()
                .try_fold(0usize, |sum, value| sum.checked_add(value.capacity()))?;
            // State token, original renewal local and its one Store request.
            bytes = bytes
                .checked_add(payload.checked_mul(3)?)?
                .checked_add(std::mem::size_of::<JobToken>())?;
        }
        Some(bytes)
    }

    /// Join by borrowing the handle inside its original retained owner. A
    /// cancelled/deadline waiter drops the mutex guard, never the JoinHandle.
    pub async fn finish_original_controller(&self) -> BackgroundControllerClosed {
        self.0.lost.cancel();
        self.0.stop.cancel();
        let joined = {
            let mut original = self.0.heartbeat.lock().await;
            if !original.registered || original.failed {
                false
            } else {
                if let Some(task) = original.task.as_mut() {
                    match task.wait().await {
                        Ok(()) => {
                            original.task.take();
                        }
                        Err(error) => {
                            tracing::warn!(target: "plurxd::background_jobs",
                                ?error,
                                "joining original background heartbeat remains uncertain"
                            );
                            original.failed = true;
                            original.task.take();
                        }
                    }
                }
                !original.failed && original.task.is_none()
            }
        };
        if joined {
            if let Err(error) = self.retire().await {
                tracing::warn!(target: "plurxd::background_jobs", %error, "background original-claim retirement remains ambiguous");
            }
        }
        BackgroundControllerClosed {
            binding: self.0.claim_binding,
            joined,
            logical_closed: self.0.state.lock().await.logical_closed,
        }
    }

    /// This caller has joined its handler before releasing source custody.
    /// A logical-controller-only waiter cannot supply that physical fact.
    async fn finish_original_worker(&self) -> BackgroundControllerClosed {
        let receipt = self.finish_original_controller().await;
        if let Some(custody) = self.0.source_custody.clone() {
            if self.0.source_budget.native_probes_joined() {
                settle_joined_source_custody(&self.0.store, custody).await;
            } else {
                tracing::warn!(target: "plurxd::background_jobs", lease_id = %custody.custody_id,
                    "strict probe still owes a positive join; leaving source lease to expire");
            }
        }
        receipt
    }

    pub fn application_group(
        &self,
    ) -> &plurx_core::adaptive_resources::runtime::application::PendingApplicationGroup {
        &self.0.application
    }

    pub fn copy_output_completed(&self) -> bool {
        self.0.copy_output_completed.load(Ordering::Acquire)
    }
    pub fn source_budget(&self) -> Arc<SourceReadBudget> {
        Arc::clone(&self.0.source_budget)
    }

    pub fn loss_token(&self) -> CancellationToken {
        self.0.lost.clone()
    }

    pub async fn snapshot(&self) -> Option<JobToken> {
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return None;
        }
        let state = self.0.state.lock().await;
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return None;
        }
        state.token.clone()
    }

    /// Check the same durable claim supplied by the worker before it opens a
    /// source. Renewal may change revision/expiry, so those are deliberately
    /// not identity fields. This is a liveness/identity preflight only; a
    /// later native action still needs its own physical resource owner.
    pub async fn snapshot_for_claim(&self, original: &JobToken) -> Option<JobToken> {
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return None;
        }
        let state = self.0.state.lock().await;
        if state.cancelling
            || self.0.lost.is_cancelled()
            || Instant::now() >= *self.0.deadline.borrow()
        {
            return None;
        }
        state
            .token
            .as_ref()
            .filter(|current| current.same_claim_as(original))
            .cloned()
    }

    /// The source controller can be driving the same future that holds
    /// `state` across a publication RPC. Waiting for that lock here would
    /// strand the publisher and its physical custody after the write commits.
    /// Source RPCs authenticate the original claim identity and recheck the
    /// current running state and expiry in the Store. Its renewable revision
    /// is required by publication, but is not part of physical source ownership.
    fn source_token(&self) -> Option<&JobToken> {
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return None;
        }
        self.0.source_budget.job_token()
    }

    pub async fn source_may_continue(&self) -> Result<bool, StoreError> {
        #[cfg(any(test, feature = "test-support"))]
        faults::worker::at(faults::worker::Point::SourcePermissionCheck).await;
        let Some(token) = self.source_token() else {
            return Ok(false);
        };
        let permitted = self
            .0
            .store
            .background_source_may_continue(
                plurx_core::store::background_jobs_resources::BackgroundSourceOwner::Job {
                    token: token.clone(),
                },
                unix_ms()?,
            )
            .await;
        #[cfg(any(test, feature = "test-support"))]
        if matches!(&permitted, Ok(false)) {
            faults::worker::at(faults::worker::Point::SourcePermissionDenied).await;
        }
        permitted
    }

    /// Caller must hold a verified whole-group stop acknowledgement, or have
    /// seen its reader finish.
    pub async fn pause_source(&self) -> Result<bool, StoreError> {
        let Some(token) = self.source_token().filter(|_| self.may_publish()) else {
            return Ok(false);
        };
        self.0
            .store
            .pause_background_source(token.clone(), unix_ms()?)
            .await
    }

    /// Source capacity is reacquired atomically before the caller sends CONT.
    #[cfg(target_os = "linux")]
    pub async fn resume_source(&self) -> Result<bool, StoreError> {
        if !self.0.authority.may_execute_job(self.0.kind).await {
            return Ok(false);
        }
        let Some(token) = self.source_token().filter(|_| self.may_publish()) else {
            return Ok(false);
        };
        self.0
            .store
            .resume_background_source(token.clone(), unix_ms()?)
            .await
    }

    pub async fn source_checkpoint_artifacts(
        &self,
        node_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        self.0.store.source_checkpoint_artifacts(node_id).await
    }

    /// The artifact must already be atomically durable. Serialize this update
    /// with renewal/settlement so its token cannot race our own heartbeat.
    pub async fn checkpoint(&self, checkpoint: serde_json::Value) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if self.0.lost.is_cancelled()
            || state.cancelling
            || Instant::now() >= *self.0.deadline.borrow()
            || !self.0.authority.may_execute_job(self.0.kind).await
        {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        self.0
            .store
            .checkpoint_job(token, checkpoint, unix_ms()?)
            .await
    }

    async fn renew(&self) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if self.0.lost.is_cancelled() || !self.0.authority.may_execute_job(self.0.kind).await {
            return Ok(false);
        }
        let Some(current) = state.token.clone() else {
            return Ok(false);
        };
        let binding = original_claim_binding(&current);
        let issued = Instant::now();
        let now_ms = unix_ms()?;
        metrics::event(self.0.kind, Event::RenewWrite);
        let renewed = self
            .0
            .store
            .renew_jobs(RenewJobs {
                tokens: vec![current.clone()],
                now_ms,
            })
            .await;
        #[cfg(any(test, feature = "test-support"))]
        let renewed = faults::after_commit(faults::RENEW, renewed);
        let token = match renewed {
            Ok(outcomes) => match outcomes.into_iter().next() {
                Some(RenewOutcome::Renewed { token }) => Some(token),
                _ => None,
            },
            Err(_) => None,
        };
        let token = match token {
            Some(token) => token,
            None => match self
                .0
                .store
                .resolve_claim(ResolveClaim {
                    job_id: current.job_id,
                    node_id: current.node_id,
                    boot_id: current.boot_id,
                    claim_id: current.claim_id,
                    fence: Some(current.fence),
                    dispatched_at_ms: now_ms,
                    now_ms: unix_ms()?,
                })
                .await?
            {
                ClaimResolution::Running { token } => token,
                ClaimResolution::CancelRequested { cleanup_token } => {
                    state.token = Some(cleanup_token);
                    state.cancelling = true;
                    return Ok(false);
                }
                ClaimResolution::Settled { .. } => {
                    state.logical_closed |= binding == self.0.claim_binding;
                    state.token = None;
                    return Ok(false);
                }
                _ => {
                    state.token = None;
                    return Ok(false);
                }
            },
        };
        let remaining = token
            .lease_expires_ms
            .saturating_sub(now_ms)
            .clamp(0, JOB_LEASE_MS);
        state.token = Some(token);
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return Ok(false);
        }
        let deadline = issued + Duration::from_millis(remaining as u64);
        self.0.deadline.send_replace(deadline);
        Ok(Instant::now() < deadline)
    }

    /// End this claim. A due time that has passed by the time the settlement
    /// is made means "at once": the Store refuses one, and a refused
    /// settlement would hold the job until its lease ran out.
    pub async fn settle(&self, settlement: JobSettlement) -> Result<bool, StoreError> {
        let mut settlement = settlement;
        let mut state = self.0.state.lock().await;
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let binding = original_claim_binding(&token);
        let event = settlement_event(&settlement);
        let now_ms = unix_ms()?;
        if let JobSettlement::Yield { not_before_ms, .. }
        | JobSettlement::Retry { not_before_ms, .. } = &mut settlement
        {
            *not_before_ms = (*not_before_ms).max(now_ms);
        }
        let result = self
            .0
            .store
            .settle_job(SettleJob {
                token,
                settlement,
                now_ms,
            })
            .await;
        #[cfg(any(test, feature = "test-support"))]
        let result = faults::after_commit(faults::SETTLE, result);
        let result = result?;
        if result {
            metrics::event(self.0.kind, event);
            state.logical_closed |= binding == self.0.claim_binding;
            state.token = None;
        }
        Ok(result)
    }

    pub async fn write_subtitle(
        &self,
        request: &plurx_core::store::AnalysisRequest,
        output: plurx_core::store::background_jobs_subtitle::SubtitleJobWrite,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let complete = matches!(
            output,
            plurx_core::store::background_jobs_subtitle::SubtitleJobWrite::Complete { .. }
        );
        let mut write = plurx_core::store::background_jobs_subtitle::WriteSubtitleJob {
            token,
            request: request.clone(),
            output,
            now_ms: unix_ms()?,
        };
        let result = match self.0.store.write_subtitle_job(write.clone()).await {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                write.now_ms = unix_ms()?;
                self.0.store.write_subtitle_job(write).await?
            }
        };
        if result && complete {
            state.token = None;
        }
        Ok(result)
    }

    pub async fn bind_library(
        &self,
        publisher: &plurx_core::store::PublicationStore<'_>,
    ) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if !self.0.authority.may_run_cluster_jobs().await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        publisher.bind_library_job(token, unix_ms()?).await
    }

    pub async fn complete_library(
        &self,
        publisher: &plurx_core::store::PublicationStore<'_>,
        request_id: String,
        result: plurx_core::store::background_jobs_library::LibraryWorkResult,
    ) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if !self.0.authority.may_run_cluster_jobs().await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let completed = publisher
            .complete_library_work(token, request_id, result, unix_ms()?)
            .await;
        #[cfg(any(test, feature = "test-support"))]
        let completed = {
            faults::worker::at(faults::worker::Point::CompletionCommitted).await;
            faults::after_commit(faults::COMPLETE, completed)
        };
        completed
    }

    pub async fn bind_transcode_recipe(&self, recipe_hash: &str) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        match self
            .0
            .store
            .bind_transcode_job_recipe(token.clone(), recipe_hash, unix_ms()?)
            .await
        {
            Ok(bound) => Ok(bound),
            Err(error) => {
                if !self.may_publish() {
                    return Err(error);
                }
                self.0
                    .store
                    .bind_transcode_job_recipe(token, recipe_hash, unix_ms()?)
                    .await
            }
        }
    }

    pub async fn publish_copy_output(
        &self,
        intent: plurx_core::store::background_jobs::CopyOutputIntent,
        output: plurx_core::store::background_jobs::CopyOutputJobOutput,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if self.0.kind != plurx_core::store::background_jobs::JobKind::CopyOutputPrepare
            || !self.0.authority.may_execute_job(self.0.kind).await
            || !self.may_publish()
        {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let mut request = plurx_core::store::background_jobs::PublishCopyOutputJob {
            token,
            intent,
            output,
            now_ms: unix_ms()?,
        };
        let result = match self.0.store.publish_copy_output_job(request.clone()).await {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_copy_output_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        if published {
            self.0.copy_output_completed.store(true, Ordering::Release);
        }
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn publish_encoded_output(
        &self,
        intent: plurx_core::store::background_jobs::EncodedOutputIntent,
        output: plurx_core::store::background_jobs::CopyOutputJobOutput,
    ) -> Result<bool, StoreError> {
        use plurx_core::store::background_jobs::{JobKind, PublishEncodedOutputJob};
        let mut state = self.0.state.lock().await;
        if self.0.kind != JobKind::EncodedOutputPrepare
            || !self.0.authority.may_execute_job(self.0.kind).await
            || !self.may_publish()
        {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let binding = original_claim_binding(&token);
        let mut request = PublishEncodedOutputJob {
            token,
            intent,
            output,
            now_ms: unix_ms()?,
        };
        let result = match self
            .0
            .store
            .publish_encoded_output_job(request.clone())
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_encoded_output_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        if published {
            self.0.copy_output_completed.store(true, Ordering::Release);
            state.logical_closed |= binding == self.0.claim_binding;
            state.token = None;
        }
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        Ok(published)
    }

    pub async fn publish_transcode(&self, output: TranscodeJobOutput) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        };
        let mut request = PublishTranscodeJob {
            token,
            output,
            now_ms: unix_ms()?,
        };
        let reply = self.0.store.publish_transcode_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            // Retry the exact publication once; the Store recognizes its
            // committed result even when the original token is now terminal.
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_transcode_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn publish_fragment(
        &self,
        artifact: plurx_core::store::ClusterFragmentIndexArtifact,
    ) -> Result<FragmentPublication, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(FragmentPublication::NotAttempted);
        }
        let Some(token) = state.token.clone() else {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(FragmentPublication::NotAttempted);
        };
        let mut request = plurx_core::store::background_jobs::PublishFragmentJob {
            token,
            artifact,
            now_ms: unix_ms()?,
        };
        let reply = self.0.store.publish_fragment_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_fragment_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(if published {
            FragmentPublication::Published
        } else {
            FragmentPublication::Refused
        })
    }

    pub async fn publish_artwork(
        &self,
        mut location: plurx_core::store::background_jobs_artwork::ArtworkLocation,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        };
        let now_ms = unix_ms()?;
        location.verified_at_ms = now_ms;
        let mut request = plurx_core::store::background_jobs_artwork::PublishArtworkJob {
            token,
            location,
            now_ms,
        };
        let reply = self.0.store.publish_artwork_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                request.location.verified_at_ms = request.now_ms;
                self.0.store.publish_artwork_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn observe_subtitle(
        &self,
        phase: plurx_core::store::background_jobs_transcription::SubtitlePhase,
    ) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        self.0
            .store
            .observe_subtitle_job(
                plurx_core::store::background_jobs_transcription::ObserveSubtitleJob {
                    token,
                    phase,
                    completed_cues: None,
                    total_cues: None,
                    now_ms: unix_ms()?,
                },
            )
            .await
    }

    pub async fn publish_text_slice(
        &self,
        source: plurx_core::store::background_jobs::JobPayload,
        cues: Vec<plurx_core::store::subtitle_text_translation::TextTranslationCue>,
    ) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        self.0
            .store
            .publish_text_translation_slice(
                plurx_core::store::subtitle_text_translation::PublishTextSlice {
                    token,
                    source,
                    cues,
                    now_ms: unix_ms()?,
                },
            )
            .await
    }

    pub async fn observe_text_progress(
        &self,
        phase: plurx_core::store::background_jobs_transcription::SubtitlePhase,
        completed: u32,
        total: u32,
    ) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        self.0
            .store
            .observe_subtitle_job(
                plurx_core::store::background_jobs_transcription::ObserveSubtitleJob {
                    token,
                    phase,
                    completed_cues: Some(completed),
                    total_cues: Some(total),
                    now_ms: unix_ms()?,
                },
            )
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn bind_translation_source(
        &self,
        source: plurx_core::store::background_jobs::JobPayload,
        source_sha256: String,
        proof: plurx_core::store::subtitle_translation::SourceProofKind,
        content_sha256: Option<String>,
        local_identity: String,
        resolved_language: Option<String>,
        unconfirmed: bool,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let mut request =
            plurx_core::store::subtitle_translation_publication::BindTranslationSource {
                token,
                source,
                source_sha256,
                proof,
                content_sha256,
                local_identity,
                resolved_language,
                unconfirmed,
                now_ms: unix_ms()?,
            };
        let result = match self.0.store.bind_translation_source(request.clone()).await {
            Ok(result) => result,
            Err(error) => {
                if !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.bind_translation_source(request).await?
            }
        };
        if result {
            state.token = None;
        }
        Ok(result)
    }
    pub async fn publish_translation_segment(
        &self,
        source: plurx_core::store::background_jobs::JobPayload,
        segment: plurx_core::store::subtitle_translation::SegmentDraft,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let mut request =
            plurx_core::store::subtitle_translation_publication::PublishTranslationSegment {
                token,
                source,
                segment,
                now_ms: unix_ms()?,
            };
        let result = match self
            .0
            .store
            .publish_translation_segment(request.clone())
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_translation_segment(request).await?
            }
        };
        if result {
            state.token = None;
        }
        Ok(result)
    }

    pub async fn publish_subtitle_model(
        &self,
        source: plurx_core::store::background_jobs::JobPayload,
        mut receipt: plurx_core::store::background_jobs_transcription::SubtitleModelReceipt,
        mut engines: Vec<plurx_core::store::background_jobs_transcription::SubtitleEngineReceipt>,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let now_ms = unix_ms()?;
        for receipt in std::iter::once(&mut receipt)
            .chain(engines.iter_mut().map(|engine| &mut engine.receipt))
        {
            receipt.node_id = token.node_id.clone();
            receipt.boot_id = token.boot_id.clone();
            receipt.job_id = token.job_id.clone();
            receipt.fence = token.fence;
            receipt.verified_at_ms = now_ms;
        }
        let mut request = plurx_core::store::background_jobs_transcription::PublishSubtitleModel {
            token,
            source,
            receipt,
            engines,
            now_ms,
        };
        let result = match self.0.store.publish_subtitle_model(request.clone()).await {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_subtitle_model(request).await?
            }
        };
        let published = result;
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn publish_transcription(
        &self,
        source: plurx_core::store::background_jobs::JobPayload,
        caption: plurx_core::domain::DownloadedSubtitle,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        };
        let now_ms = unix_ms()?;
        let mut request = plurx_core::store::background_jobs_transcription::PublishTranscription {
            token,
            source,
            caption,
            now_ms,
        };
        let reply = self
            .0
            .store
            .publish_transcription_job(request.clone())
            .await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_transcription_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn publish_embedding(
        &self,
        artifact: plurx_core::store::background_jobs_embeddings::SharedEmbedding,
        source_json: String,
        classification_revision: i64,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        };
        let now_ms = unix_ms()?;
        let mut request = plurx_core::store::background_jobs_embeddings::PublishEmbeddingJob {
            token,
            artifact,
            source_json,
            classification_revision,
            now_ms,
        };
        let reply = self.0.store.publish_embedding_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_embedding_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn publish_dv_levels(
        &self,
        record: &plurx_core::scan::dv_levels::DvLevelsRecord,
        active_area: &plurx_core::scan::dv_active_area::StoredOutcome,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.may_publish() || !self.0.authority.may_execute_job(self.0.kind).await {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let published = self
            .0
            .store
            .publish_dv_levels_job(token.clone(), record, active_area, unix_ms()?)
            .await?;
        if published {
            state.logical_closed |= original_claim_binding(&token) == self.0.claim_binding;
            state.token = None;
        }
        Ok(published)
    }

    /// Record a title's generated HDR10+ (or its verdict) and complete the
    /// job, only while this claim still holds it.
    pub async fn publish_hdr10plus_generation(
        &self,
        generation: &plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.may_publish() || !self.0.authority.may_execute_job(self.0.kind).await {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let published = self
            .0
            .store
            .publish_hdr10plus_generation_job(token.clone(), generation, unix_ms()?)
            .await?;
        if published {
            state.logical_closed |= original_claim_binding(&token) == self.0.claim_binding;
            state.token = None;
        }
        Ok(published)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn publish_audio_equivalence(
        &self,
        record: &plurx_core::scan::audio_equivalence::AudioEquivalenceRecord,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.may_publish() || !self.0.authority.may_execute_job(self.0.kind).await {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let published = self
            .0
            .store
            .publish_audio_equivalence_job(token.clone(), record, unix_ms()?)
            .await?;
        if published {
            state.logical_closed |= original_claim_binding(&token) == self.0.claim_binding;
            state.token = None;
        }
        Ok(published)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn publish_dv_title(
        &self,
        output: plurx_core::store::dv_title_jobs::TitleOutput,
        m7: Option<plurx_core::store::dv_m7_outcomes::M7TitleOutcome>,
    ) -> Result<JobPublishOutcome, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(JobPublishOutcome::LostOwnership);
        }
        let Some(token) = state.token.clone() else {
            return Ok(JobPublishOutcome::LostOwnership);
        };
        let mut request = plurx_core::store::dv_title_jobs::PublishTitleJob {
            token,
            output,
            m7,
            now_ms: unix_ms()?,
        };
        let result = match self.0.store.publish_dv_title_job(request.clone()).await {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_dv_title_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(result)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn m7_candidate_authority(
        &self,
        state: &ClaimState,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
    ) -> Result<Option<M7CandidateAuthority>, StoreError> {
        if !self.may_publish() || !self.0.authority.may_execute_job(self.0.kind).await {
            return Ok(None);
        }
        let Some(token) = state.token.clone() else {
            return Ok(None);
        };
        Ok(Some(M7CandidateAuthority {
            token,
            source_probe: probe.clone(),
            scope: scope.clone(),
            now_ms: unix_ms()?,
        }))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn record_m7_title_facts(
        &self,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
        stats: &plurx_core::scan::dv_title::DvTitleStats,
    ) -> Result<bool, StoreError> {
        let state = self.0.state.lock().await;
        let Some(authority) = self.m7_candidate_authority(&state, probe, scope).await? else {
            return Ok(false);
        };
        self.0
            .store
            .record_dv_m7_title_facts(&authority, stats)
            .await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn anchor_m7_candidate(
        &self,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
        plan: M7CandidatePlan,
    ) -> Result<M7CandidateAnchor, StoreError> {
        let state = self.0.state.lock().await;
        let Some(authority) = self.m7_candidate_authority(&state, probe, scope).await? else {
            return Ok(M7CandidateAnchor::Fenced);
        };
        self.0.store.anchor_dv_m7_candidate(&authority, plan).await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn legacy_m7_rate_stop(
        &self,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
        fit_table: [u8; 32],
    ) -> Result<Option<plurx_core::store::dv_m7_attempts::M7LegacyRateStop>, StoreError> {
        let state = self.0.state.lock().await;
        let Some(authority) = self.m7_candidate_authority(&state, probe, scope).await? else {
            return Ok(None);
        };
        self.0
            .store
            .legacy_m7_rate_stop(&authority, fit_table)
            .await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn supersede_m7_rate_stop(
        &self,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
        legacy: &plurx_core::store::dv_m7_attempts::M7LegacyRateStop,
        fit_table: [u8; 32],
        plan: M7CandidatePlan,
    ) -> Result<M7CandidateAnchor, StoreError> {
        let state = self.0.state.lock().await;
        let Some(authority) = self.m7_candidate_authority(&state, probe, scope).await? else {
            return Ok(M7CandidateAnchor::Fenced);
        };
        self.0
            .store
            .supersede_m7_rate_stop(&authority, legacy, fit_table, plan)
            .await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn m7_candidate_slots(
        &self,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
    ) -> Result<Option<M7CandidateLedger>, StoreError> {
        let state = self.0.state.lock().await;
        let Some(authority) = self.m7_candidate_authority(&state, probe, scope).await? else {
            return Ok(None);
        };
        self.0.store.dv_m7_candidate_slots(&authority).await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn reserve_m7_candidate_slot(
        &self,
        probe: &M7SourceProbe,
        scope: &M7CandidateScope,
        intent: M7CandidateIntent,
    ) -> Result<M7CandidateReservation, StoreError> {
        let state = self.0.state.lock().await;
        let Some(authority) = self.m7_candidate_authority(&state, probe, scope).await? else {
            return Ok(M7CandidateReservation::Fenced);
        };
        // A lost reply may already have consumed this slot. Only an
        // acknowledged new reservation permits calling the encoder.
        self.0
            .store
            .reserve_dv_m7_candidate_slot(&authority, intent)
            .await
    }

    /// Record the measurement while the title claim remains live.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn record_dv_m7_receipt(
        &self,
        source_probe: plurx_core::transcode::dv_m7_receipt::M7SourceProbe,
        receipt: plurx_core::transcode::dv_m7_receipt::M7Receipt,
    ) -> Result<bool, StoreError> {
        use plurx_core::store::dv_m7_receipts::RecordM7Receipt;

        let state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let mut request = RecordM7Receipt {
            token,
            source_probe,
            receipt,
            now_ms: unix_ms()?,
        };
        match self.0.store.record_dv_m7_receipt(request.clone()).await {
            Ok(recorded) => Ok(recorded),
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.record_dv_m7_receipt(request).await
            }
        }
    }

    /// Publish the title's whole curve table under the attempt's
    /// then-current token, in one replicated write (decision A). A store
    /// error is retried with backoff while the lease still holds (decision
    /// I); rows that fail their own check are deterministic and are not
    /// sent. The claim lock is released between tries so the heartbeat can
    /// renew the lease.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn publish_dv_refit(
        &self,
        title: plurx_core::store::dv_refit_jobs::RefitTitle,
        scenes: Vec<plurx_core::store::dv_refit_jobs::RefitSceneRow>,
    ) -> Result<RefitPublication, StoreError> {
        use plurx_core::store::dv_refit_jobs::PublishRefitJob;
        let mut delay = std::time::Duration::from_millis(500);
        loop {
            let mut state = self.0.state.lock().await;
            if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                metrics::event(self.0.kind, Event::FencedPublication);
                return Ok(RefitPublication::Fenced);
            }
            let Some(token) = state.token.clone() else {
                metrics::event(self.0.kind, Event::FencedPublication);
                return Ok(RefitPublication::Fenced);
            };
            let request = PublishRefitJob {
                token,
                title: title.clone(),
                scenes: scenes.clone(),
                now_ms: unix_ms()?,
            };
            if let Err(reason) = request.check() {
                return Ok(RefitPublication::Invalid(reason));
            }
            match self.0.store.publish_dv_refit_job(request).await {
                Ok(
                    JobPublishOutcome::Published { .. }
                    | JobPublishOutcome::AlreadyPublished { .. },
                ) => {
                    metrics::event(self.0.kind, Event::Published);
                    state.token = None;
                    return Ok(RefitPublication::Published);
                }
                Ok(JobPublishOutcome::ArtifactConflict) => {
                    metrics::event(self.0.kind, Event::FencedPublication);
                    return Ok(RefitPublication::Outranked);
                }
                Ok(_) => {
                    metrics::event(self.0.kind, Event::FencedPublication);
                    return Ok(RefitPublication::Fenced);
                }
                Err(error) => {
                    tracing::debug!(target: "plurxd::background_jobs", %error, "F+ publication retried while the claim holds");
                }
            }
            drop(state);
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(std::time::Duration::from_secs(8));
        }
    }

    #[cfg(unix)]
    pub async fn publish_soundtrack(
        &self,
        source_object_version: &str,
        demand_key: &str,
        manifest_sha256: &str,
    ) -> Result<bool, StoreError> {
        use plurx_core::store::background_jobs::JobKind;
        let mut state = self.0.state.lock().await;
        let kind = self.0.kind;
        use plurx_core::store::background_jobs::SoundtrackProof;
        let proof = match kind {
            JobKind::SplitTrueHdPrepare => SoundtrackProof::TrueHd,
            JobKind::AudioPacketPrepare => SoundtrackProof::Packets,
            _ => return Ok(false),
        };
        if !self.0.authority.may_execute_job(kind).await || !self.may_publish() {
            metrics::event(kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let publish = || async {
            self.0
                .store
                .publish_soundtrack(
                    proof,
                    &token,
                    source_object_version,
                    demand_key,
                    manifest_sha256,
                    unix_ms()?,
                )
                .await
        };
        let published = match publish().await {
            Ok(published) => published,
            Err(_) if self.0.authority.may_execute_job(kind).await && self.may_publish() => {
                publish().await?
            }
            Err(error) => return Err(error),
        };
        if published {
            state.token = None;
        }
        metrics::event(
            kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        Ok(published)
    }

    pub async fn publish_probe(
        &self,
        output: plurx_core::store::background_jobs_probe::ProbeOutput,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        };
        let now_ms = unix_ms()?;
        let mut request = plurx_core::store::background_jobs_probe::PublishProbeJob {
            token,
            output,
            now_ms,
        };
        let reply = self.0.store.publish_probe_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.publish_probe_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn verify_transcode(
        &self,
        candidate: plurx_core::store::background_jobs_integrity::TranscodeVerificationCandidate,
        valid: bool,
        next_object_index: i64,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let mut request = plurx_core::store::background_jobs_integrity::VerifyTranscode {
            token,
            recipe_hash: candidate.recipe_hash,
            manifest_digest: candidate.manifest_digest,
            relative_dir: candidate.relative_dir,
            publication_generation: candidate.publication_generation,
            valid,
            next_object_index,
            now_ms: unix_ms()?,
        };
        let reply = self.0.store.verify_transcode_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.verify_transcode_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn verify_artwork(
        &self,
        location: plurx_core::store::background_jobs_artwork::ArtworkLocation,
        valid: bool,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
            metrics::event(self.0.kind, Event::FencedPublication);
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let mut request = plurx_core::store::background_jobs_integrity::VerifyArtwork {
            token,
            location,
            valid,
            now_ms: unix_ms()?,
        };
        let reply = self.0.store.verify_artwork_job(request.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        let reply = faults::after_commit(faults::PUBLISH, reply);
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if !self.0.authority.may_execute_job(self.0.kind).await || !self.may_publish() {
                    return Err(error);
                }
                request.now_ms = unix_ms()?;
                self.0.store.verify_artwork_job(request).await?
            }
        };
        let published = matches!(
            result,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        );
        metrics::event(
            self.0.kind,
            if published {
                Event::Published
            } else {
                Event::FencedPublication
            },
        );
        if published {
            state.token = None;
        }
        Ok(published)
    }

    pub async fn fail_fragment(
        &self,
        code: plurx_core::content_analysis::IndexFailureCode,
        transient_allowlisted: bool,
        diagnostic: plurx_core::content_analysis::IndexDiagnostic,
    ) -> Result<bool, StoreError> {
        let mut state = self.0.state.lock().await;
        if self.0.lost.is_cancelled() || Instant::now() >= *self.0.deadline.borrow() {
            return Ok(false);
        }
        let Some(token) = state.token.clone() else {
            return Ok(false);
        };
        let result = self
            .0
            .store
            .fail_fragment_job(plurx_core::store::background_jobs::FragmentJobFailure {
                token,
                code,
                transient_allowlisted,
                diagnostic,
                now_ms: unix_ms()?,
            })
            .await?;
        if result {
            metrics::event(self.0.kind, Event::ChargedFailure);
            state.token = None;
        }
        Ok(result)
    }

    fn may_publish(&self) -> bool {
        !self.0.lost.is_cancelled()
            && self
                .0
                .deadline
                .borrow()
                .saturating_duration_since(Instant::now())
                > PUBLICATION_MARGIN
    }

    async fn retire(&self) -> Result<(), StoreError> {
        let mut state = self.0.state.lock().await;
        let Some(token) = state.token.clone() else {
            return Ok(());
        };
        let binding = original_claim_binding(&token);
        let now_ms = unix_ms()?;
        let settlement = if state.cancelling {
            JobSettlement::Cancel
        } else {
            JobSettlement::Yield {
                error_code: Some("worker_retired".into()),
                checkpoint: None,
                not_before_ms: now_ms,
            }
        };
        let event = settlement_event(&settlement);
        if matches!(
            self.0
                .store
                .settle_job(SettleJob {
                    token: token.clone(),
                    settlement,
                    now_ms
                })
                .await,
            Ok(true)
        ) {
            metrics::event(self.0.kind, event);
            state.logical_closed |= binding == self.0.claim_binding;
            state.token = None;
            return Ok(());
        }
        // Cancellation or an unacknowledged renewal may have advanced only
        // this attempt's revision. Resolve that identity, never a successor.
        let resolution = self
            .0
            .store
            .resolve_claim(ResolveClaim {
                job_id: token.job_id,
                node_id: token.node_id,
                boot_id: token.boot_id,
                claim_id: token.claim_id,
                fence: Some(token.fence),
                dispatched_at_ms: now_ms,
                now_ms: unix_ms()?,
            })
            .await?;
        let now_ms = unix_ms()?;
        let request = match resolution {
            ClaimResolution::Running { token } => Some(SettleJob {
                token,
                settlement: JobSettlement::Yield {
                    error_code: Some("worker_retired".into()),
                    checkpoint: None,
                    not_before_ms: now_ms,
                },
                now_ms,
            }),
            ClaimResolution::CancelRequested { cleanup_token } => Some(SettleJob {
                token: cleanup_token,
                settlement: JobSettlement::Cancel,
                now_ms,
            }),
            ClaimResolution::Settled { .. } => {
                state.logical_closed |= binding == self.0.claim_binding;
                state.token = None;
                None
            }
            _ => None,
        };
        if let Some(request) = request {
            let event = settlement_event(&request.settlement);
            let binding = original_claim_binding(&request.token);
            // Keep the exact original token available across unknown writes.
            state.token = Some(request.token.clone());
            if self.0.store.settle_job(request).await? {
                metrics::event(self.0.kind, event);
                state.logical_closed |= binding == self.0.claim_binding;
                state.token = None;
            }
        }
        Ok(())
    }
}

/// CPU threads each idle-node maintenance class is bounded to. The
/// admission claims exactly this, so the software pool shows what the
/// children really use. See `TranscodeManager::admit_fragment`.
///
/// A copy-output preparation runs the VOD copy recipe
/// (`copy_pipe_args_with_audio_delivery`), whose audio decode, filter and
/// encode carry no thread bound, beside fragment hashing; it stays charged
/// the whole budget until that argv is bounded and measured.
const COPY_PREPARATION_THREADS: usize = crate::fragment_admission::UNBOUNDED_MAINTENANCE_THREADS;
/// A fragment index pass runs the shared index argv with subtitle
/// ride-along outputs, and for HEVC scans the source tap in process. Its
/// cost is unmeasured and the argv is part of every cluster cache key, so it
/// stays charged the whole budget. The same claim covers artifact hydrates.
const FRAGMENT_JOB_THREADS: usize = crate::fragment_admission::UNBOUNDED_MAINTENANCE_THREADS;
/// A library scan probes one file at a time with single-threaded ffprobe
/// children (plurx-core `scan::probe_with_outcome`) and grabs thumbnails with
/// single-threaded ffmpeg ones (`metadata::local`).
const LIBRARY_SCAN_THREADS: usize = 1;

/// Physical capacity stays with the worker. Durable jobs hold the original
/// permit across claim resolution and return its fence to that same worker.
#[allow(
    async_fn_in_trait,
    reason = "Worker ports use static dispatch and do not require Send futures."
)]
pub trait BackgroundAdmission: Sync {
    type Permit: Send;
    type Fence: Send;

    async fn admit_pretranscode(
        &self,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
    ) -> Result<Option<Self::Permit>, String>;

    fn fence_pretranscode(
        job: plurx_core::domain::PretranscodeJob,
        durable: JobFence,
        admission: Self::Permit,
        original_claim: JobToken,
    ) -> Self::Fence;

    /// The next heavy-lane turn for a viewer-demand output preparation. Both
    /// wait in the lane's FIFO behind its holder, so maintenance that only
    /// try-acquires cannot retake the lane first, and neither asks a running
    /// job to yield. `None` when foreground work has the node at the turn.
    async fn admit_encoded_preparation(
        &self,
    ) -> Option<crate::fragment_admission::EncodedPreparationAdmission>;
    async fn admit_copy_preparation(
        &self,
        threads: usize,
    ) -> Option<crate::fragment_admission::FragmentAdmission>;
    async fn admit_fragment(
        &self,
        threads: usize,
    ) -> Option<crate::fragment_admission::FragmentAdmission>;
    async fn admit_interactive_library(
        &self,
    ) -> Option<crate::fragment_admission::FragmentAdmission>;
    async fn admit_targeted_probe(&self) -> Option<crate::fragment_admission::FragmentAdmission>;
    fn background_worker_in_use(&self) -> bool;
    fn background_yield_reason(&self) -> Option<&'static str>;
    fn fragment_worker_may_start(&self) -> bool;
}

/// Find a compatible candidate without letting an unreadable high-priority
/// item hide every lower item. Keyset pages bound each read; the active-row
/// cap bounds a complete pass. Admission is held through ambiguous claims.
pub enum PreparationClaim<Fence> {
    Encoded(
        plurx_core::store::background_jobs::BackgroundJob,
        ActiveBackgroundJob,
        crate::fragment_admission::EncodedPreparationAdmission,
    ),
    Transcode(
        plurx_core::domain::PretranscodeJob,
        ActiveBackgroundJob,
        Fence,
    ),
    Copy(
        plurx_core::store::background_jobs::BackgroundJob,
        ActiveBackgroundJob,
        crate::fragment_admission::FragmentAdmission,
    ),
}

/// Which preparation kinds one pass may claim, and what each may occupy.
///
/// The speculative lane is the discovery schedule's (`jobs.cache_produce_mins`)
/// and occupies the pre-transcode cache; the output lanes are the
/// `vod.output_preparation` switch's and occupy the retained registry. One
/// loop runs both, but neither may open the other: until 2026-10-04 the loop
/// ran only when the schedule was on, so viewer-demand rows had no executor
/// on any node that left discovery at "never".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparationLanes {
    pub speculative: bool,
    pub output: crate::fragment_admission::OutputPreparation,
}

impl PreparationLanes {
    #[cfg(any(test, feature = "test-support"))]
    pub const ALL: Self = Self {
        speculative: true,
        output: crate::fragment_admission::OutputPreparation::CopyAndEncoded,
    };

    pub fn kinds(self) -> Vec<plurx_core::store::background_jobs::JobKind> {
        let mut kinds = Vec::with_capacity(3);
        if self.speculative {
            kinds.push(plurx_core::store::background_jobs::JobKind::TranscodePrepare);
        }
        kinds.extend_from_slice(self.output.job_kinds());
        kinds
    }

    pub fn is_empty(self) -> bool {
        self.kinds().is_empty()
    }
}

/// The most one output preparation may occupy on a node now: the lesser of its
/// physical scratch and what its caches still admit. The claim and Activity's
/// `output_capacity` waiting reason both start from this.
#[must_use]
pub fn output_preparation_room(scratch_bytes: i64, output_capacity: i64) -> i64 {
    scratch_bytes.min(output_capacity)
}

/// Whether a reservation of `scratch_bytes` fits `room`. The one rule a claim
/// skips an output preparation by, and the one Activity explains it with.
#[must_use]
pub fn output_preparation_fits(scratch_bytes: i64, room: i64) -> bool {
    scratch_bytes <= room
}

/// The node an output preparation runs on and the bytes it reserves there;
/// `None` for every other kind of job.
#[must_use]
pub fn output_reservation(
    payload: &plurx_core::store::background_jobs::JobPayload,
) -> Option<(&str, i64)> {
    use plurx_core::store::background_jobs::JobPayload;
    match payload {
        JobPayload::CopyOutputPrepare { scratch_bytes, .. }
        | JobPayload::EncodedOutputPrepare { scratch_bytes, .. } => {
            Some((payload.target_node_id()?, *scratch_bytes))
        }
        _ => None,
    }
}

/// What one claim leaves with its caller besides the claim: the way to end
/// its wait for the heavy lane, and why it left queued rows where they were.
#[derive(Default)]
pub struct PreparationPass {
    /// Ends a wait for the heavy lane. It never interrupts a claim.
    pub give_up: CancellationToken,
    /// Whether the claim is waiting for the lane now.
    pub waiting: Arc<std::sync::atomic::AtomicBool>,
    pub refusals: std::collections::BTreeMap<&'static str, u64>,
}

impl PreparationPass {
    fn refuse(&mut self, reason: &'static str) {
        *self.refusals.entry(reason).or_default() += 1;
    }

    /// Wait for an output preparation's turn. Holds nothing while waiting.
    async fn turn<T>(&mut self, turn: impl std::future::Future<Output = Option<T>>) -> Option<T> {
        use std::sync::atomic::Ordering::Release;
        self.waiting.store(true, Release);
        let granted = tokio::select! {
            biased;
            () = self.give_up.cancelled() => None,
            granted = turn => Some(granted),
        };
        self.waiting.store(false, Release);
        let Some(granted) = granted else {
            self.refuse("lane_wait_ended");
            return None;
        };
        if granted.is_none() {
            self.refuse("lane_turn_refused");
        }
        granted
    }
}

/// The candidate as it is after a wait for the lane: a later playback may
/// have refreshed its catalog (a new revision), or it may have been cancelled
/// or settled meanwhile.
async fn reread_candidate(
    store: &dyn Store,
    id: &str,
) -> Result<Option<BackgroundJob>, StoreError> {
    use plurx_core::store::background_jobs::JobState;
    Ok(store
        .background_job(id)
        .await?
        .filter(|job| matches!(job.state, JobState::Queued | JobState::Running)))
}

#[allow(clippy::too_many_arguments)] // one claim's complete admission inputs
pub async fn claim_pretranscode<A: BackgroundAdmission>(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    transcode: &A,
    node: &str,
    allowed: &[plurx_core::store::background_jobs::JobKind],
    capabilities: &plurx_core::domain::PretranscodeWorkerCapabilities,
    speculative_capacity: i64,
    output_capacity: i64,
    excluded: &[String],
    pass: &mut PreparationPass,
) -> Result<Option<PreparationClaim<A::Fence>>, StoreError> {
    // Each lane is bounded by the store it publishes into: speculative
    // generations by the pre-transcode cache, output preparations by the
    // retained registry. Physical scratch bounds both.
    let mut speculative_capabilities = capabilities.clone();
    speculative_capabilities.scratch_bytes = capabilities.scratch_bytes.min(speculative_capacity);
    let output_room = output_preparation_room(capabilities.scratch_bytes, output_capacity);
    use plurx_core::store::background_jobs::{
        CandidateQuery, JobKind, JobPayload, MAX_ACTIVE_JOBS, MAX_PAGE_SIZE,
    };
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let boot = BOOT.get_or_init(|| uuid::Uuid::new_v4().to_string());
    // Execution authority is read once per pass for every kind it may claim,
    // and once more before its first claim, not once per candidate: a
    // learner's check is a quorum read, and per candidate it was one per
    // refusal. An owned job keeps re-checking authority while it runs.
    let mut kinds = Vec::new();
    for kind in [
        JobKind::TranscodePrepare,
        JobKind::CopyOutputPrepare,
        JobKind::EncodedOutputPrepare,
    ] {
        if allowed.contains(&kind) && authority.may_execute_job(kind).await {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        pass.refuse("not_authorized");
        return Ok(None);
    }
    // Re-read authority once more right before this pass first claims:
    // a node de-authorised while it walked the page claims nothing.
    let mut authority_rechecked = false;
    let mut cursor = None;
    for _ in 0..MAX_ACTIVE_JOBS.div_ceil(MAX_PAGE_SIZE) {
        let page = store
            .job_candidates(CandidateQuery {
                node_id: node.into(),
                kinds: kinds.clone(),
                after: cursor,
                now_ms: unix_ms()?,
                limit: MAX_PAGE_SIZE,
                // A refused claim here only moves to the next candidate.
                admissible_only: true,
            })
            .await?;
        for candidate in page.jobs {
            if candidate.payload_version != 1 || excluded.contains(&candidate.id) {
                continue;
            }
            if let Some(checkpoint) = &candidate.checkpoint {
                if checkpoint["staging_node_id"]
                    .as_str()
                    .is_some_and(|preferred| preferred != node)
                    && checkpoint["prefer_until_ms"]
                        .as_i64()
                        .is_some_and(|until| until > unix_ms().unwrap_or(i64::MAX))
                {
                    pass.refuse("staged_on_another_node");
                    continue;
                }
            }
            let Ok(payload) = candidate.supported_payload() else {
                continue;
            };
            if let JobPayload::EncodedOutputPrepare {
                intent,
                scratch_bytes,
                ..
            } = &payload
            {
                // An output row is bounded by the retained registry it
                // publishes into, not by the pre-transcode cache budget.
                if !kinds.contains(&JobKind::EncodedOutputPrepare) || intent.target_node_id != node
                {
                    continue;
                }
                if !output_preparation_fits(*scratch_bytes, output_room) {
                    pass.refuse("output_capacity");
                    continue;
                }
                let Some(admission) = pass.turn(transcode.admit_encoded_preparation()).await else {
                    return Ok(None);
                };
                let Some(candidate) = reread_candidate(store.as_ref(), &candidate.id).await? else {
                    pass.refuse("settled_while_waiting");
                    continue;
                };
                let now_ms = unix_ms()?;
                let request = ClaimJob {
                    job_id: candidate.id.clone(),
                    expected_revision: candidate.revision,
                    node_id: node.into(),
                    boot_id: boot.clone(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::EncodedOutputPrepare,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                };
                // Read again after every wait, which can outlast the authority
                // this pass started with.
                if !authority
                    .may_execute_job(JobKind::EncodedOutputPrepare)
                    .await
                {
                    pass.refuse("not_authorized");
                    return Ok(None);
                }
                authority_rechecked = true;
                let Some((job, deadline)) =
                    claim_with_resolution(store.as_ref(), &candidate, request).await?
                else {
                    pass.refuse("claim_not_granted");
                    continue;
                };
                let active = ActiveBackgroundJob::start(
                    Arc::clone(&store),
                    Arc::clone(&authority),
                    job.token.clone().ok_or_else(|| {
                        StoreError::Task("claimed encoded job has no ownership token".into())
                    })?,
                    deadline,
                    JobKind::EncodedOutputPrepare,
                )
                .await?;
                return Ok(Some(PreparationClaim::Encoded(job, active, admission)));
            }
            if let JobPayload::CopyOutputPrepare {
                intent,
                scratch_bytes,
                ..
            } = &payload
            {
                if !kinds.contains(&JobKind::CopyOutputPrepare) || intent.target_node_id != node {
                    continue;
                }
                if !output_preparation_fits(*scratch_bytes, output_room) {
                    pass.refuse("output_capacity");
                    continue;
                }
                let Some(admission) = pass
                    .turn(transcode.admit_copy_preparation(COPY_PREPARATION_THREADS))
                    .await
                else {
                    return Ok(None);
                };
                let Some(candidate) = reread_candidate(store.as_ref(), &candidate.id).await? else {
                    pass.refuse("settled_while_waiting");
                    continue;
                };
                let now_ms = unix_ms()?;
                let request = ClaimJob {
                    job_id: candidate.id.clone(),
                    expected_revision: candidate.revision,
                    node_id: node.into(),
                    boot_id: boot.clone(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::CopyOutputPrepare,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                };
                // Read again after every wait, which can outlast the authority
                // this pass started with.
                if !authority.may_execute_job(JobKind::CopyOutputPrepare).await {
                    pass.refuse("not_authorized");
                    return Ok(None);
                }
                authority_rechecked = true;
                let Some((job, deadline)) =
                    claim_with_resolution(store.as_ref(), &candidate, request).await?
                else {
                    pass.refuse("claim_not_granted");
                    continue;
                };
                let active = ActiveBackgroundJob::start(
                    Arc::clone(&store),
                    Arc::clone(&authority),
                    job.token.clone().ok_or_else(|| {
                        StoreError::Task("claimed copy job has no ownership token".into())
                    })?,
                    deadline,
                    JobKind::CopyOutputPrepare,
                )
                .await?;
                return Ok(Some(PreparationClaim::Copy(job, active, admission)));
            }
            let JobPayload::TranscodePrepare {
                requirements,
                target_height,
                file_id,
                ..
            } = &payload
            else {
                continue;
            };
            if !kinds.contains(&JobKind::TranscodePrepare) {
                continue;
            }
            if speculative_capabilities.scratch_bytes <= 0
                || !speculative_capabilities.validate()
                || !requirements.compatible_with(&speculative_capabilities)
                || i64::from(*target_height) > speculative_capabilities.max_target_height
            {
                continue;
            }
            let Some(file) = store.get_file(*file_id).await? else {
                continue;
            };
            let admission = match transcode
                .admit_pretranscode(&file, i64::from(*target_height))
                .await
            {
                Ok(Some(admission)) => admission,
                Ok(None) => {
                    // Speculative work takes only a free lane. Its refusal
                    // must not hide a viewer's row behind it, which waits.
                    pass.refuse("speculative_admission_refused");
                    kinds.retain(|kind| *kind != JobKind::TranscodePrepare);
                    if kinds.is_empty() {
                        return Ok(None);
                    }
                    continue;
                }
                Err(error) => {
                    tracing::debug!(target: "plurxd::background_jobs", job = candidate.id, %error, "candidate cannot use this encoder");
                    continue;
                }
            };
            let now_ms = unix_ms()?;
            let request = ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: node.into(),
                boot_id: boot.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::TranscodePrepare,
                payload_version: 1,
                now_ms,
                dispatched_at_ms: now_ms,
            };
            if !authority_rechecked {
                if !authority.may_execute_job(JobKind::TranscodePrepare).await {
                    pass.refuse("not_authorized");
                    return Ok(None);
                }
                authority_rechecked = true;
            }
            let Some((job, deadline)) =
                claim_with_resolution(store.as_ref(), &candidate, request).await?
            else {
                pass.refuse("claim_not_granted");
                continue;
            };
            let projection = plurx_core::store::background_jobs_pretranscode::projection(&job)?;
            let original_claim = job
                .token
                .clone()
                .ok_or_else(|| StoreError::Task("claimed job has no ownership token".into()))?;
            let active = ActiveBackgroundJob::start(
                Arc::clone(&store),
                Arc::clone(&authority),
                original_claim.clone(),
                deadline,
                JobKind::TranscodePrepare,
            )
            .await?;
            let fence = A::fence_pretranscode(
                projection.clone(),
                active.fence(),
                admission,
                original_claim,
            );
            return Ok(Some(PreparationClaim::Transcode(projection, active, fence)));
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(None)
}

/// The worker decides which copy recipes this node can build. Durable claim
/// selection still checks the source version before consulting the worker.
#[allow(
    async_fn_in_trait,
    reason = "Worker ports use static dispatch and do not require Send futures."
)]
pub trait FragmentCompatibility: Sync {
    async fn supports_pipeline(
        &self,
        store: &dyn Store,
        file: &plurx_core::domain::MediaFile,
        pipeline_digest: &str,
    ) -> Result<bool, StoreError>;
}

/// Whether this node can make the build. One whose recipe it cannot work out
/// is not one it can make now: that is about the file's facts, and must not end
/// the pass for every build behind it. A Store that cannot read the file at all
/// does end the pass, or an outage would be retried once for each build.
async fn fragment_candidate_compatible(
    store: &dyn Store,
    payload: &plurx_core::store::background_jobs::JobPayload,
    worker: &impl FragmentCompatibility,
) -> Result<bool, StoreError> {
    use plurx_core::store::background_jobs::JobPayload;
    let JobPayload::FragmentIndexBuild {
        file_id,
        source_size,
        source_mtime,
        pipeline_digest,
        ..
    } = payload
    else {
        return Ok(true); // Hydration consumes verified bytes, not this encoder.
    };
    let Some(file) = store.get_file(*file_id).await? else {
        return Ok(true);
    };
    if file.size != *source_size || file.mtime != *source_mtime {
        return Ok(true); // Let the claimed handler settle globally stale input.
    }
    Ok(worker
        .supports_pipeline(store, &file, pipeline_digest)
        .await
        .unwrap_or_else(|error| {
            tracing::debug!(target: "plurxd::background_jobs", file_id, %error,
                "could not tell whether this node can make a build");
            false
        }))
}

/// The boot every index claim of this process carries. The store lets a pass
/// claim its siblings beside its own running build by this identity, and
/// does not count that build's reader against them. It cannot see whether that
/// build's read is over: `claim_fragment` must take the node's one background lane before it claims,
/// so that one process never has two index reads.
fn fragment_boot() -> &'static str {
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BOOT.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

/// Reserve this node's actual indexing capacity before acquiring a durable lease.
pub async fn claim_fragment(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    transcode: &impl BackgroundAdmission,
    node: &str,
    excluded: &[String],
    worker: &impl FragmentCompatibility,
    search: &ReaderSearch,
) -> Result<
    Option<(
        plurx_core::store::ClusterFragmentIndexJob,
        ActiveBackgroundJob,
        crate::fragment_admission::FragmentAdmission,
    )>,
    StoreError,
> {
    use plurx_core::store::background_jobs::{
        CandidateQuery, JobKind, JobPayload, MAX_ACTIVE_JOBS, MAX_PAGE_SIZE,
    };
    let boot = fragment_boot();
    // Authority once per pass, as in `claim_pretranscode`.
    let mut eligible_kinds = Vec::new();
    for kind in [JobKind::FragmentIndexBuild, JobKind::ArtifactHydrate] {
        if authority.may_execute_job(kind).await {
            eligible_kinds.push(kind);
        }
    }
    if eligible_kinds.is_empty() {
        return Ok(None);
    }
    // Re-read authority once more right before this pass first claims:
    // a node de-authorised while it walked the page claims nothing.
    let mut authority_rechecked = false;
    let mut cursor = None;
    for _ in 0..MAX_ACTIVE_JOBS.div_ceil(MAX_PAGE_SIZE) {
        let page = store
            .job_candidates(CandidateQuery {
                node_id: node.into(),
                kinds: eligible_kinds.clone(),
                after: cursor,
                now_ms: unix_ms()?,
                limit: MAX_PAGE_SIZE,
                // A refused claim here only moves to the next candidate.
                admissible_only: true,
            })
            .await?;
        for candidate in page.jobs {
            let Ok(payload) = candidate.supported_payload() else {
                continue;
            };
            if !fragment_candidate_compatible(store.as_ref(), &payload, worker).await? {
                continue;
            }
            let (key, kind, artifact) = match &payload {
                JobPayload::FragmentIndexBuild { cache_key, .. } => {
                    (cache_key.clone(), JobKind::FragmentIndexBuild, None)
                }
                JobPayload::ArtifactHydrate {
                    artifact_key,
                    target_node_id,
                } if target_node_id == node => {
                    let Some(key) = artifact_key.strip_prefix("fragment:") else {
                        continue;
                    };
                    (
                        key.into(),
                        JobKind::ArtifactHydrate,
                        store.cluster_fragment_index_artifact(key).await?,
                    )
                }
                _ => continue,
            };
            if excluded.contains(&key) {
                continue;
            }
            let Some(admission) = transcode.admit_fragment(FRAGMENT_JOB_THREADS).await else {
                return Ok(None);
            };
            let now_ms = unix_ms()?;
            let request = ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: node.into(),
                boot_id: boot.into(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind,
                payload_version: 1,
                now_ms,
                dispatched_at_ms: now_ms,
            };
            if !authority_rechecked {
                if !authority.may_execute_job(kind).await {
                    return Ok(None);
                }
                authority_rechecked = true;
            }
            let Some((job, deadline)) =
                claim_with_resolution(store.as_ref(), &candidate, request).await?
            else {
                continue;
            };
            let projection = match plurx_core::store::background_jobs_fragment_admission::projection(
                &job,
                artifact.as_ref(),
            ) {
                Ok(projection) => projection,
                Err(error) => {
                    if let Some(token) = job.token {
                        store
                            .settle_job(SettleJob {
                                token,
                                settlement: JobSettlement::Fail {
                                    error_code: "artifact_metadata_missing".into(),
                                },
                                now_ms: unix_ms()?,
                            })
                            .await?;
                    }
                    tracing::warn!(target: "plurxd::background_jobs", %error, "durable delivery metadata disappeared before execution");
                    continue;
                }
            };
            let active = ActiveBackgroundJob::start(
                Arc::clone(&store),
                Arc::clone(&authority),
                job.token
                    .ok_or_else(|| StoreError::Task("claimed fragment has no token".into()))?,
                deadline,
                kind,
            )
            .await?;
            return Ok(Some((projection, active, admission)));
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    if eligible_kinds.contains(&JobKind::FragmentIndexBuild) {
        want_fragment_reader(store.as_ref(), node, excluded, worker, search).await?;
    }
    Ok(None)
}

/// The listing above leaves out what no reader is free for. For each full
/// disk, ask for a reader when a queued build there is one this node can make.
async fn want_fragment_reader(
    store: &dyn Store,
    node: &str,
    excluded: &[String],
    worker: &impl FragmentCompatibility,
    search: &ReaderSearch,
) -> Result<(), StoreError> {
    use plurx_core::store::background_jobs::{JobKind, JobPayload};
    let waits = search
        .page(store, JobKind::FragmentIndexBuild, node)
        .await?;
    let mut asked = std::collections::BTreeMap::new();
    for wait in &waits {
        if asked.contains_key(&wait.key) {
            continue;
        }
        let Ok(payload) = wait.job.supported_payload() else {
            continue;
        };
        if matches!(&payload, JobPayload::FragmentIndexBuild { cache_key, .. } if !excluded.contains(cache_key))
            && fragment_candidate_compatible(store, &payload, worker).await?
        {
            asked.insert(wait.key.clone(), wait.job.id.clone());
        }
    }
    search.settle(&waits, &asked);
    let jobs = asked.into_values().collect::<Vec<_>>();
    want_reader(store, node, &jobs).await;
    Ok(())
}

/// The queued builds of a fragment's other copy identities: same file, same
/// attested source, a pipeline in `pipelines` (shared-read §5.5).
///
/// Walks the same candidate pages [`claim_fragment`] reads — no new store
/// query. With `claim` false it only reports which are queued, so the lead's
/// pass can build them from its one read; no other process may claim them while
/// the lead runs (`ClaimBlock::SameFile`). With `claim` true, which the worker
/// does once that read is over and before the build before it settles, each
/// is CAS-claimed under a fence and heartbeat of its own, exactly as a claim
/// of its own would be, so its prebuilt index is published under that fence.
/// A candidate another worker took first, or one in `excluded`, is left where
/// it is; it is still built the old way.
#[allow(clippy::too_many_arguments)]
pub async fn fragment_siblings(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    node: &str,
    lead: &plurx_core::store::ClusterFragmentIndexJob,
    pipelines: &[String],
    excluded: &[String],
    worker: &impl FragmentCompatibility,
    claim: bool,
) -> Result<
    Vec<(
        plurx_core::store::ClusterFragmentIndexJob,
        Option<ActiveBackgroundJob>,
    )>,
    StoreError,
> {
    use plurx_core::store::background_jobs::{
        CandidateQuery, JobKind, JobPayload, MAX_ACTIVE_JOBS, MAX_PAGE_SIZE,
    };
    let boot = fragment_boot();
    let mut found: Vec<(
        plurx_core::store::ClusterFragmentIndexJob,
        Option<ActiveBackgroundJob>,
    )> = Vec::new();
    if pipelines.is_empty() || !authority.may_execute_job(JobKind::FragmentIndexBuild).await {
        return Ok(found);
    }
    let mut cursor = None;
    for _ in 0..MAX_ACTIVE_JOBS.div_ceil(MAX_PAGE_SIZE) {
        let page = store
            .job_candidates(CandidateQuery {
                node_id: node.into(),
                kinds: vec![JobKind::FragmentIndexBuild],
                after: cursor,
                now_ms: unix_ms()?,
                limit: MAX_PAGE_SIZE,
                admissible_only: false,
            })
            .await?;
        for candidate in page.jobs {
            if found.len() >= pipelines.len() {
                return Ok(found);
            }
            let Ok(payload) = candidate.supported_payload() else {
                continue;
            };
            let JobPayload::FragmentIndexBuild {
                file_id,
                source_sha256,
                cache_key,
                pipeline_digest,
                ..
            } = &payload
            else {
                continue;
            };
            if *file_id != lead.file_id
                || *source_sha256 != lead.source_sha256
                || *cache_key == lead.cache_key
                || !pipelines.contains(pipeline_digest)
                || found
                    .iter()
                    .any(|(job, _)| job.pipeline_sha256 == *pipeline_digest)
                || excluded.contains(cache_key)
                || !fragment_candidate_compatible(store.as_ref(), &payload, worker).await?
            {
                continue;
            }
            if !claim {
                found.push((
                    plurx_core::store::background_jobs_fragment_admission::projection(
                        &candidate, None,
                    )?,
                    None,
                ));
                continue;
            }
            let now_ms = unix_ms()?;
            let request = ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: node.into(),
                boot_id: boot.into(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms,
                dispatched_at_ms: now_ms,
            };
            let Some((job, deadline)) =
                claim_with_resolution(store.as_ref(), &candidate, request).await?
            else {
                continue;
            };
            let Some(token) = job.token.clone() else {
                continue;
            };
            let projection = match plurx_core::store::background_jobs_fragment_admission::projection(
                &job, None,
            ) {
                Ok(projection) => projection,
                Err(error) => {
                    store
                        .settle_job(SettleJob {
                            token,
                            settlement: JobSettlement::Fail {
                                error_code: "artifact_metadata_missing".into(),
                            },
                            now_ms: unix_ms()?,
                        })
                        .await?;
                    tracing::warn!(target: "plurxd::background_jobs", %error, "sibling fragment metadata disappeared before publication");
                    continue;
                }
            };
            let active = ActiveBackgroundJob::start(
                Arc::clone(&store),
                Arc::clone(&authority),
                token,
                deadline,
                JobKind::FragmentIndexBuild,
            )
            .await?;
            found.push((projection, Some(active)));
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(found)
}

/// Bounded, node-local eligibility observations. They never settle durable work:
/// another member may have a readable mount while this one does not.
#[derive(Default)]
pub struct LibraryReadiness {
    problems: std::sync::Mutex<std::collections::BTreeMap<i64, LibraryReadinessProblem>>,
    advertised: std::sync::Mutex<std::collections::BTreeMap<String, LibraryTurnObservation>>,
    interactive_waiting: AtomicBool,
}

/// How long a root-check failure stays a statement about this node if its
/// library worker loses authority or stops checking that library.
const LIBRARY_READINESS_TTL: Duration = Duration::from_secs(120);
const LIBRARY_TURN_REFRESH: Duration = Duration::from_secs(3);

struct LibraryTurnObservation {
    revision: i64,
    capacity: plurx_core::store::background_jobs::LibraryTurnCapacity,
    recorded: Instant,
    interactive: bool,
}

#[derive(Clone)]
struct LibraryReadinessProblem {
    roots: Vec<std::path::PathBuf>,
    message: String,
    observed: std::time::Instant,
}
impl LibraryReadiness {
    pub fn poll_interval(&self) -> Duration {
        if self.interactive_waiting.load(Ordering::Relaxed) {
            Duration::from_millis(750)
        } else {
            Duration::from_secs(5)
        }
    }

    /// Cache only the permission to request a turn. The durable claim always
    /// rechecks interest, eligibility and the complete set of shared resources.
    async fn advertise(
        &self,
        store: &dyn Store,
        candidate: &BackgroundJob,
        node: &str,
        roots: &[std::path::PathBuf],
        capacity: plurx_core::store::background_jobs::LibraryTurnCapacity,
    ) -> Result<bool, StoreError> {
        let now = Instant::now();
        {
            let mut recent = self
                .advertised
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            recent.retain(|_, row| {
                now.saturating_duration_since(row.recorded) < LIBRARY_TURN_REFRESH
            });
            if let Some(row) = recent
                .get(&candidate.id)
                .filter(|row| row.revision == candidate.revision && row.capacity == capacity)
            {
                return Ok(row.interactive);
            }
        }
        let interactive = store
            .advertise_library_turn(
                &candidate.id,
                candidate.revision,
                node,
                roots,
                capacity,
                unix_ms()?,
            )
            .await?;
        self.advertised
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                candidate.id.clone(),
                LibraryTurnObservation {
                    revision: candidate.revision,
                    capacity,
                    recorded: now,
                    interactive,
                },
            );
        Ok(interactive)
    }

    fn record(&self, library_id: i64, roots: &[std::path::PathBuf], problem: Option<String>) {
        let mut rows = self
            .problems
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(problem) = problem {
            if rows.len() >= 128 && !rows.contains_key(&library_id) {
                rows.pop_first();
            }
            rows.insert(
                library_id,
                LibraryReadinessProblem {
                    roots: roots.to_vec(),
                    message: problem.chars().take(512).collect(),
                    observed: std::time::Instant::now(),
                },
            );
        } else {
            rows.remove(&library_id);
        }
    }

    /// Compare against the current catalogue, including edits made on another
    /// node. A late check of old roots must not revive a superseded diagnosis.
    /// One batched read only when there are cached failures; no filesystem I/O
    /// or per-library store reads are added to the Activity request path.
    pub async fn current_problems(
        &self,
        store: &dyn Store,
    ) -> std::collections::HashMap<i64, String> {
        self.current_problems_at(store, std::time::Instant::now())
            .await
    }

    async fn current_problems_at(
        &self,
        store: &dyn Store,
        now: std::time::Instant,
    ) -> std::collections::HashMap<i64, String> {
        let observations: std::collections::BTreeMap<i64, LibraryReadinessProblem> = self
            .problems
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, problem)| {
                now.saturating_duration_since(problem.observed) < LIBRARY_READINESS_TTL
            })
            .map(|(id, problem)| (*id, problem.clone()))
            .collect();
        if observations.is_empty() {
            return std::collections::HashMap::new();
        }
        let Ok(libraries) = store.list_libraries().await else {
            // Without current configuration, the old diagnosis is unverified.
            return std::collections::HashMap::new();
        };
        libraries
            .into_iter()
            .filter_map(|library| {
                let observed = observations.get(&library.id)?;
                (observed.roots == library.paths).then(|| (library.id, observed.message.clone()))
            })
            .collect()
    }
}

async fn library_candidate_readiness(
    store: &dyn Store,
    authority: &dyn ClusterJobAuthority,
    transcode: &impl BackgroundAdmission,
    node: &str,
    library_filter: Option<i64>,
    readiness: &LibraryReadiness,
    candidate: &BackgroundJob,
) -> Result<Option<LibraryCandidateReadiness>, StoreError> {
    use plurx_core::store::background_jobs::{JobPayload, LibraryTurnCapacity};
    use plurx_core::store::background_jobs_library::{
        LIBRARY_TARGETED_GENERATION, LIBRARY_WORK_GENERATION,
    };
    let Ok(payload) = candidate.supported_payload() else {
        return Ok(None);
    };
    let kind = payload.kind();
    let (library_id, targeted) = match payload {
        JobPayload::LibraryScan {
            library_id,
            generation,
        }
        | JobPayload::MetadataRefresh {
            library_id,
            generation,
        } if generation == LIBRARY_WORK_GENERATION => (library_id, false),
        JobPayload::LibraryScan {
            library_id,
            generation,
        } if generation == LIBRARY_TARGETED_GENERATION => (library_id, true),
        _ => return Ok(None),
    };
    if library_filter.is_some_and(|wanted| wanted != library_id) {
        return Ok(None);
    }
    let library = store.get_library(library_id).await?;
    // A deleted library still needs its accepted requests settled.
    let mut problem = library
        .as_ref()
        .filter(|library| library.paths.is_empty())
        .map(|_| {
            "This node observed no library roots; waiting for a compatible worker.".to_owned()
        });
    let mut unreadable = None;
    for path in library.iter().flat_map(|library| &library.paths) {
        if let Err(error) = tokio::fs::read_dir(path).await {
            problem = Some(format!("This node could not read library root {}: {error}. Waiting for a compatible worker.", path.display()));
            unreadable = Some(path.clone());
            break;
        }
    }
    let readable = problem.is_none();
    readiness.record(
        library_id,
        library
            .as_ref()
            .map_or(&[], |library| library.paths.as_slice()),
        problem,
    );
    if !readable {
        if let Some(root) = unreadable.filter(|_| targeted) {
            note_targeted_wait(
                store,
                &candidate.id,
                &format!("root_unreadable:{}", root.display()),
            )
            .await;
        }
        return Ok(None);
    }
    if !authority.may_run_cluster_jobs().await {
        return Ok(None);
    }
    let protected = transcode.background_yield_reason().is_some();
    let capacity = if protected {
        LibraryTurnCapacity::Unavailable
    } else if transcode.fragment_worker_may_start() {
        LibraryTurnCapacity::Available
    } else if transcode.background_worker_in_use() {
        LibraryTurnCapacity::HeavyOccupied
    } else {
        LibraryTurnCapacity::Unavailable
    };
    let interactive = match library.as_ref() {
        Some(library) if candidate.priority >= 2 => {
            readiness
                .advertise(store, candidate, node, &library.paths, capacity)
                .await?
        }
        _ => false,
    };
    if protected && targeted {
        // Playback protection holds it, not the fence: drop a reason an
        // earlier pass wrote that may no longer be true.
        refresh_targeted_wait(store, &candidate.id, library_id, library.as_ref()).await;
    }
    Ok((!protected).then_some(LibraryCandidateReadiness {
        kind,
        interactive,
        targeted,
        library_id,
    }))
}

/// What one readable library candidate needs from the claim: its kind,
/// whether it holds an interactive dispatch turn, and whether it is a
/// contract v2 targeted request.
struct LibraryCandidateReadiness {
    kind: plurx_core::store::background_jobs::JobKind,
    interactive: bool,
    targeted: bool,
    library_id: i64,
}

async fn library_candidates(
    store: &dyn Store,
    node: &str,
    after: Option<plurx_core::store::background_jobs::CandidateCursor>,
) -> Result<plurx_core::store::background_jobs::CandidatePage, StoreError> {
    use plurx_core::store::background_jobs::{CandidateQuery, JobKind, MAX_PAGE_SIZE};
    store
        .job_candidates(CandidateQuery {
            node_id: node.into(),
            kinds: vec![JobKind::LibraryScan, JobKind::MetadataRefresh],
            after,
            now_ms: unix_ms()?,
            limit: MAX_PAGE_SIZE,
            admissible_only: false,
        })
        .await
}

/// Keep other readable libraries in line for the next source turn while the
/// only compatible worker is still executing its current library scan.
pub async fn advertise_library_successors(
    store: &dyn Store,
    authority: &dyn ClusterJobAuthority,
    transcode: &impl BackgroundAdmission,
    node: &str,
    readiness: &LibraryReadiness,
) -> Result<(), StoreError> {
    use plurx_core::store::background_jobs::{MAX_ACTIVE_JOBS, MAX_PAGE_SIZE};
    if !authority.may_run_cluster_jobs().await {
        return Ok(());
    }
    let mut cursor = None;
    for _ in 0..MAX_ACTIVE_JOBS.div_ceil(MAX_PAGE_SIZE) {
        let page = library_candidates(store, node, cursor).await?;
        for candidate in page.jobs.iter().filter(|candidate| candidate.priority >= 2) {
            library_candidate_readiness(
                store, authority, transcode, node, None, readiness, candidate,
            )
            .await?;
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(())
}

/// Library coordinators share the same physical heavy-work admission as
/// preparation/indexing. Source checks happen before claiming; domain-lease
/// contention is resolved by the caller through an uncharged yield.
pub async fn claim_library(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    transcode: &impl BackgroundAdmission,
    node: &str,
    library_filter: Option<i64>,
    readiness: &LibraryReadiness,
) -> Result<
    Option<(
        BackgroundJob,
        ActiveBackgroundJob,
        crate::fragment_admission::FragmentAdmission,
    )>,
    StoreError,
> {
    use plurx_core::store::background_jobs::{MAX_ACTIVE_JOBS, MAX_PAGE_SIZE};
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let boot = BOOT.get_or_init(|| uuid::Uuid::new_v4().to_string());
    readiness
        .interactive_waiting
        .store(false, Ordering::Relaxed);
    if !authority.may_run_cluster_jobs().await {
        return Ok(None);
    }
    let mut cursor = None;
    for _ in 0..MAX_ACTIVE_JOBS.div_ceil(MAX_PAGE_SIZE) {
        let page = library_candidates(store.as_ref(), node, cursor).await?;
        for candidate in page.jobs {
            let Some(LibraryCandidateReadiness {
                kind,
                interactive,
                targeted,
                library_id,
            }) = library_candidate_readiness(
                store.as_ref(),
                authority.as_ref(),
                transcode,
                node,
                library_filter,
                readiness,
                &candidate,
            )
            .await?
            else {
                continue;
            };
            // A targeted request runs under a probe admission: it is never
            // refused because the heavy lane is busy (contract v2 §5.1).
            let admission = if targeted {
                transcode.admit_targeted_probe().await
            } else if interactive {
                readiness.interactive_waiting.store(true, Ordering::Relaxed);
                tokio::time::timeout(
                    Duration::from_secs(1),
                    transcode.admit_interactive_library(),
                )
                .await
                .ok()
                .flatten()
            } else {
                transcode.admit_fragment(LIBRARY_SCAN_THREADS).await
            };
            let Some(admission) = admission else {
                return Ok(None);
            };
            if !authority.may_run_cluster_jobs().await {
                return Ok(None);
            }
            let now_ms = unix_ms()?;
            let Some((job, deadline)) = claim_with_resolution(
                store.as_ref(),
                &candidate,
                ClaimJob {
                    job_id: candidate.id.clone(),
                    expected_revision: candidate.revision,
                    node_id: node.into(),
                    boot_id: boot.clone(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                },
            )
            .await?
            else {
                if targeted {
                    // Refused while still queued — the provider cap, or a
                    // claim this pass raced — rather than lost to another
                    // worker: say what it waits on now, not what an earlier
                    // pass saw.
                    let queued = store
                        .background_job(&candidate.id)
                        .await?
                        .is_some_and(|job| {
                            job.state == plurx_core::store::background_jobs::JobState::Queued
                        });
                    if queued {
                        let library = store.get_library(library_id).await?;
                        refresh_targeted_wait(
                            store.as_ref(),
                            &candidate.id,
                            library_id,
                            library.as_ref(),
                        )
                        .await;
                    }
                }
                continue;
            };
            let active = ActiveBackgroundJob::start(
                Arc::clone(&store),
                Arc::clone(&authority),
                job.token
                    .clone()
                    .ok_or_else(|| StoreError::Task("library claim has no owner".into()))?,
                deadline,
                kind,
            )
            .await?;
            return Ok(Some((job, active, admission)));
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(None)
}

/// A targeted candidate this pass could not claim for a reason other than an
/// unreadable root (playback protection, the provider cap, a raced claim).
/// Its one named wait is its own library's fence: `full_scan:<library>`
/// while that lease is visibly live, otherwise nothing, so a reason written
/// by an earlier fence refusal or root check does not outlive it. The lease
/// read is this node's local hint and the write is advisory and idempotent.
async fn refresh_targeted_wait(
    store: &dyn Store,
    job_id: &str,
    library_id: i64,
    library: Option<&plurx_core::domain::Library>,
) {
    let Ok(now_ms) = unix_ms() else {
        return;
    };
    let fenced = match store
        .lease_expiry_hint(&format!("scan:library:{library_id}"))
        .await
    {
        Ok(expires) => expires.is_some_and(|expires| expires > now_ms),
        Err(error) => {
            tracing::warn!(target: "plurxd::background_jobs", %error, job_id, "reading the library fence for waiting_on");
            return;
        }
    };
    let waiting_on = if fenced {
        format!(
            "full_scan:{}",
            library.map_or_else(|| library_id.to_string(), |library| library.name.clone())
        )
    } else {
        String::new()
    };
    note_targeted_wait(store, job_id, &waiting_on).await;
}

/// Record, on every pending request of a targeted library job, what it is
/// waiting on. Advisory: the request record is still the authority, so a
/// failed write is logged and the claim decision stands.
pub async fn note_targeted_wait(store: &dyn Store, job_id: &str, waiting_on: &str) {
    let now_ms = match unix_ms() {
        Ok(now_ms) => now_ms,
        Err(error) => {
            tracing::warn!(target: "plurxd::background_jobs", %error, job_id, "no clock for targeted waiting_on");
            return;
        }
    };
    if let Err(error) = store
        .set_library_job_waiting_on(job_id, waiting_on, now_ms)
        .await
    {
        tracing::warn!(target: "plurxd::background_jobs", %error, job_id, waiting_on, "recording targeted waiting_on");
    }
}

/// The caller holds physical admission through execution and cleanup.
pub async fn claim_subtitle(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    node: &str,
    request_filter: Option<&str>,
    pipeline_digest: &str,
    search: &ReaderSearch,
) -> Result<Option<(BackgroundJob, ActiveBackgroundJob)>, StoreError> {
    use plurx_core::store::background_jobs::{
        CandidateQuery, JobKind, JobPayload, MAX_ACTIVE_JOBS, MAX_PAGE_SIZE,
    };
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let boot = BOOT.get_or_init(|| uuid::Uuid::new_v4().to_string());
    // Authority once per pass, as in `claim_pretranscode`.
    if !authority.may_execute_job(JobKind::SubtitleExtract).await {
        return Ok(None);
    }
    // Re-read authority once more right before this pass first claims:
    // a node de-authorised while it walked the page claims nothing.
    let mut authority_rechecked = false;
    let mut cursor = None;
    for _ in 0..MAX_ACTIVE_JOBS.div_ceil(MAX_PAGE_SIZE) {
        let page = store
            .job_candidates(CandidateQuery {
                node_id: node.into(),
                kinds: vec![JobKind::SubtitleExtract],
                after: cursor,
                now_ms: unix_ms()?,
                limit: MAX_PAGE_SIZE,
                // A refused claim here only moves to the next candidate.
                admissible_only: true,
            })
            .await?;
        for candidate in page.jobs {
            let Ok(JobPayload::SubtitleExtract {
                file_id,
                source_generation,
                track: None,
                pipeline_digest: expected,
            }) = candidate.supported_payload()
            else {
                continue;
            };
            if expected != pipeline_digest
                || request_filter.is_some_and(|wanted| wanted != source_generation)
            {
                continue;
            }
            let Some(file) = store.get_file(file_id).await? else {
                continue;
            };
            if tokio::fs::File::open(&file.path).await.is_err() {
                continue;
            }
            let now_ms = unix_ms()?;
            if !authority_rechecked {
                if !authority.may_execute_job(JobKind::SubtitleExtract).await {
                    return Ok(None);
                }
                authority_rechecked = true;
            }
            let Some((job, deadline)) = claim_with_resolution(
                store.as_ref(),
                &candidate,
                ClaimJob {
                    job_id: candidate.id.clone(),
                    expected_revision: candidate.revision,
                    node_id: node.into(),
                    boot_id: boot.clone(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::SubtitleExtract,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                },
            )
            .await?
            else {
                continue;
            };
            let active = ActiveBackgroundJob::start(
                Arc::clone(&store),
                Arc::clone(&authority),
                job.token
                    .clone()
                    .ok_or_else(|| StoreError::Task("subtitle claim has no owner".into()))?,
                deadline,
                JobKind::SubtitleExtract,
            )
            .await?;
            return Ok(Some((job, active)));
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    // The listing leaves out what no reader is free for. A viewer's own
    // request is live demand and needs no turn.
    if request_filter.is_none() {
        let mut asked = std::collections::BTreeMap::new();
        let waits = search
            .page(store.as_ref(), JobKind::SubtitleExtract, node)
            .await?;
        for wait in &waits {
            let Ok(JobPayload::SubtitleExtract {
                file_id,
                track: None,
                pipeline_digest: expected,
                ..
            }) = wait.job.supported_payload()
            else {
                continue;
            };
            if expected != pipeline_digest || asked.contains_key(&wait.key) {
                continue;
            }
            let Some(file) = store.get_file(file_id).await? else {
                continue;
            };
            if tokio::fs::File::open(&file.path).await.is_ok() {
                asked.insert(wait.key.clone(), wait.job.id.clone());
            }
        }
        search.settle(&waits, &asked);
        let jobs = asked.into_values().collect::<Vec<_>>();
        want_reader(store.as_ref(), node, &jobs).await;
    }
    Ok(None)
}

#[cfg(test)]
#[path = "../../../tests/support/active_background_job.rs"]
mod test_support;

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::test_support::active;
    use super::test_support::active_with_authority;
    use super::*;
    use plurx_core::store::background_jobs::{CancelJob, JobKind, JobPayload, JobState};
    use plurx_core::store::SqliteStore;

    /// Builds only recipes that are not `dead`, cannot tell for one that is
    /// `eeee`, and counts what it is asked.
    struct LiveRecipes(std::sync::atomic::AtomicUsize);

    impl FragmentCompatibility for LiveRecipes {
        async fn supports_pipeline(
            &self,
            _store: &dyn Store,
            _file: &plurx_core::domain::MediaFile,
            pipeline_digest: &str,
        ) -> Result<bool, StoreError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            if pipeline_digest.starts_with("eeee") {
                return Err(StoreError::Task("unreadable recipe facts".into()));
            }
            Ok(!pipeline_digest.starts_with("dead"))
        }
    }

    /// A changed recipe leaves queued builds no node can make. However many
    /// stand before it, a build this node can make still asks for its turn.
    #[tokio::test]
    async fn a_live_build_asks_for_a_reader_behind_builds_nobody_can_make() {
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
        use plurx_core::store::background_jobs::{EnqueueJob, JobRequest, WAITING_JOBS_PER_KEY};
        use plurx_core::store::{BackgroundJobStore, LibraryStore, MediaStore, SettingsStore};
        const DEAD: usize = 300;
        let store = SqliteStore::open_in_memory().expect("store");
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one root reader");
        let library = store
            .create_library(&NewLibrary {
                name: "dead recipes".into(),
                kind: LibraryKind::Movies,
                paths: vec!["/media".into()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "film".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(item, "/media/film.mkv", 4_096, 100, &ProbeResult::default())
            .await
            .expect("file");
        let now = unix_ms().expect("clock");
        let build_id = |n: usize| uuid::Uuid::from_u128(n as u128 + 1).to_string();
        let build = |n: usize, created_at_ms: i64, digest: &str| {
            let id = build_id(n);
            store.enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::FragmentIndexBuild {
                    file_id,
                    source_generation: format!("source:{n}"),
                    source_size: 4_096,
                    source_mtime: 100,
                    // The running build reads other bytes: builds of the same
                    // ones would wait for it, not for a reader.
                    source_sha256: if n == 0 { "c" } else { "d" }.repeat(64),
                    cache_key: format!("{n:064x}"),
                    pipeline_digest: digest.repeat(16),
                },
                dedupe_key: id.clone(),
                priority: 1,
                not_before_ms: created_at_ms,
                now_ms: created_at_ms,
                request: JobRequest {
                    scope: "dead-recipes".into(),
                    request_id: id.clone(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: id,
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
        };
        // One of them fails the check itself, on every pass.
        for n in 1..=DEAD {
            let digest = if n == 1 { "eeee" } else { "dead" };
            build(n, now - 5_000, digest).await.expect("dead build");
        }
        // The oldest build of all has the disk's one reader. Claimed last, so
        // its lease does not run out while the others are queued.
        build(0, now - 10_000, "cafe").await.expect("running build");
        let claimed_at = unix_ms().expect("clock");
        let running = store
            .background_job(&build_id(0))
            .await
            .expect("read")
            .expect("job");
        assert!(matches!(
            store
                .claim_job(ClaimJob {
                    job_id: running.id,
                    expected_revision: running.revision,
                    node_id: "node-b".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::FragmentIndexBuild,
                    payload_version: 1,
                    now_ms: claimed_at,
                    dispatched_at_ms: claimed_at,
                })
                .await
                .expect("claim"),
            ClaimOutcome::Claimed { .. }
        ));

        let (worker, search) = (LiveRecipes(Default::default()), ReaderSearch::default());
        let asked = || async {
            want_fragment_reader(&store, "node-a", &[], &worker, &search)
                .await
                .expect("pass");
            // A group with a fresh want is offered nothing more.
            store
                .jobs_waiting_for_reader(
                    JobKind::FragmentIndexBuild,
                    "node-a",
                    unix_ms().expect("clock"),
                    &Default::default(),
                )
                .await
                .expect("waiting")
                .is_empty()
        };
        for pass in 1..=4 {
            assert!(!asked().await, "pass {pass}: nothing here can be made");
            assert!(
                worker.0.load(Ordering::Relaxed) <= pass * WAITING_JOBS_PER_KEY,
                "pass {pass} checks one page"
            );
        }

        build(DEAD + 1, now - 1_000, "cafe")
            .await
            .expect("live build");
        let mut passes = 1;
        while !asked().await {
            passes += 1;
            assert!(passes <= 4, "the live build never asked for a reader");
        }
    }

    #[tokio::test]
    async fn library_readiness_rejects_observations_of_superseded_roots() {
        use plurx_core::domain::{LibraryKind, NewLibrary};
        use plurx_core::store::LibraryStore;
        let store = SqliteStore::open_in_memory().expect("store");
        let old = NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/old/movies".into()],
            anime: false,
        };
        let library = store.create_library(&old).await.expect("library");
        let readiness = LibraryReadiness::default();
        readiness.record(library.id, &old.paths, Some("old root unavailable".into()));
        assert_eq!(
            readiness.current_problems(&store).await.get(&library.id),
            Some(&"old root unavailable".to_owned())
        );

        // A direct Store edit also models configuration written through another
        // cluster member: no local HTTP invalidation callback is involved.
        let new = NewLibrary {
            paths: vec!["/new/movies".into()],
            ..old.clone()
        };
        store
            .update_library(library.id, &new)
            .await
            .expect("update");
        assert!(readiness.current_problems(&store).await.is_empty());
        // A filesystem check issued before the edit may finish after it.
        readiness.record(library.id, &old.paths, Some("late old failure".into()));
        assert!(readiness.current_problems(&store).await.is_empty());
        readiness.record(library.id, &new.paths, Some("new root unavailable".into()));
        assert_eq!(
            readiness.current_problems(&store).await.get(&library.id),
            Some(&"new root unavailable".to_owned())
        );
        readiness.record(library.id, &new.paths, None);
        assert!(readiness.current_problems(&store).await.is_empty());
    }

    /// A node that stops running the library loop stops re-checking. Its last
    /// failure must age out rather than tell Activity forever that a scan
    /// cannot start while other members run it.
    #[tokio::test]
    async fn library_readiness_forgets_an_observation_nobody_renewed() {
        use plurx_core::domain::{LibraryKind, NewLibrary};
        use plurx_core::store::LibraryStore;
        let store = SqliteStore::open_in_memory().expect("store");
        let new = NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/missing/movies".into()],
            anime: false,
        };
        let library = store.create_library(&new).await.expect("library");
        let readiness = LibraryReadiness::default();
        readiness.record(library.id, &new.paths, Some("root unavailable".into()));
        let now = std::time::Instant::now();
        assert_eq!(
            readiness
                .current_problems_at(&store, now + LIBRARY_READINESS_TTL - Duration::from_secs(1))
                .await
                .get(&library.id),
            Some(&"root unavailable".to_owned()),
            "a failure renewed within the TTL is still current"
        );
        assert!(
            readiness
                .current_problems_at(&store, now + LIBRARY_READINESS_TTL)
                .await
                .is_empty(),
            "an unrenewed failure ages out"
        );
        readiness.record(
            library.id,
            &new.paths,
            Some("root still unavailable".into()),
        );
        assert_eq!(
            readiness.current_problems(&store).await.get(&library.id),
            Some(&"root still unavailable".to_owned()),
            "a fresh check renews it"
        );
    }

    #[tokio::test]
    async fn preparation_refusals_settle_by_class_not_as_unbounded_yields() {
        let (store, id, active) = active().await;
        let job = store.background_job(&id).await.expect("job").expect("row");
        let now = 1_000_000_i64;
        let (settlement, reason) = PreparationError::Fail("encoded_policy_changed").settlement(
            &job,
            "copy_output_failed",
            false,
            now,
        );
        assert!(matches!(settlement, JobSettlement::Fail { ref error_code }
            if error_code == "encoded_policy_changed"));
        assert_eq!(reason, "failed");
        let (settlement, reason) = PreparationError::from("store unavailable").settlement(
            &job,
            "copy_output_failed",
            false,
            now,
        );
        let expected = now + retry_delay_ms(&job.id, job.failed_attempts);
        assert!(
            matches!(settlement, JobSettlement::Retry { ref error_code, not_before_ms }
            if error_code == "copy_output_failed" && not_before_ms == expected),
            "a transient fault consumes an attempt through the shared backoff"
        );
        assert_eq!(reason, "retry");
        let (settlement, _) = PreparationError::from("io while a viewer attached").settlement(
            &job,
            "copy_output_failed",
            true,
            now,
        );
        assert!(
            matches!(settlement, JobSettlement::Yield { .. }),
            "observed preemption never charges an attempt"
        );
        let (settlement, _) = PreparationError::Stop("source_changed").settlement(
            &job,
            "copy_output_failed",
            true,
            now,
        );
        assert!(
            matches!(settlement, JobSettlement::Stop { .. }),
            "a deterministic refusal is not softened by concurrent preemption"
        );
        active.finish().await;
    }

    #[tokio::test]
    async fn copy_watchdog_bounds_pending_operation_and_distinguishes_historical_completion() {
        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let (_store, _id, active) = active().await;
        let fence = active.fence();
        let dropped = Arc::new(AtomicBool::new(false));
        let guard = Dropped(Arc::clone(&dropped));
        let pending = async move {
            let _guard = guard;
            std::future::pending::<()>().await;
            Ok(true)
        };
        assert!(watch_copy_preparation(
            &fence,
            Instant::now() + Duration::from_millis(20),
            || true,
            pending
        )
        .await
        .is_err());
        assert!(
            dropped.load(Ordering::Acquire),
            "deadline drops private operation before caller settlement"
        );

        let checks = std::sync::atomic::AtomicUsize::new(0);
        let dropped = Arc::new(AtomicBool::new(false));
        let guard = Dropped(Arc::clone(&dropped));
        assert!(watch_copy_preparation(
            &fence,
            Instant::now() + Duration::from_secs(1),
            || checks.fetch_add(1, Ordering::Relaxed) == 0,
            async move {
                let _guard = guard;
                std::future::pending::<()>().await;
                Ok(true)
            }
        )
        .await
        .is_err());
        assert!(
            dropped.load(Ordering::Acquire),
            "changed observational predicate drops unfinished body"
        );

        fence.0.lost.cancel();
        assert!(
            watch_copy_preparation(
                &fence,
                Instant::now() + Duration::from_secs(1),
                || true,
                async { Ok(true) }
            )
            .await
            .is_err(),
            "unacknowledged loss must refuse"
        );
        // Model only the watchdog's phase signal, not SQL success or artifact
        // authority. The real publication consumer independently covers those.
        fence.0.copy_output_completed.store(true, Ordering::Release);
        assert!(watch_copy_preparation(
            &fence,
            Instant::now() + Duration::from_secs(1),
            || true,
            async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(true)
            }
        )
        .await
        .expect("historical completion is not own-lease loss"));
        active.finish().await;
    }

    /// The clock moves between building a settlement and making it.
    #[tokio::test]
    async fn a_due_time_that_has_passed_queues_the_job_at_once() {
        for retry in [false, true] {
            let (store, id, active) = active().await;
            let passed = unix_ms().expect("clock") - 50;
            let settlement = if retry {
                JobSettlement::Retry {
                    error_code: "copy_output_failed".into(),
                    not_before_ms: passed,
                }
            } else {
                JobSettlement::Yield {
                    error_code: Some("library_turn_limit".into()),
                    checkpoint: None,
                    not_before_ms: passed,
                }
            };
            assert!(active.fence().settle(settlement).await.expect("settle"));
            let job = store
                .background_job(&id)
                .await
                .expect("job read")
                .expect("job");
            assert_eq!(
                job.state,
                plurx_core::store::background_jobs::JobState::Queued
            );
            assert!(job.not_before_ms > passed);
            active.finish().await;
        }
    }

    #[tokio::test]
    async fn source_checkpoint_keeps_ownership_revision_and_survives_yield_without_accepting_stale_writers(
    ) {
        let (store, id, active) = active().await;
        let fence = active.fence();
        let token = fence.snapshot().await.expect("current ownership");
        let reference = serde_json::json!({"version":1,"node_id":"node-a","artifact":format!("{}.json", "a".repeat(64)),"offset":65});
        assert!(fence
            .checkpoint(serde_json::json!({"source_attestation":reference}))
            .await
            .expect("checkpoint write"));
        assert_eq!(fence.snapshot().await.expect("still owned"), token);
        let mut stale = token.clone();
        stale.fence += 1;
        assert!(!store
            .checkpoint_job(
                stale,
                serde_json::json!({"source_attestation":null}),
                unix_ms().expect("clock")
            )
            .await
            .expect("stale fence"));
        assert!(fence
            .settle(JobSettlement::Yield {
                error_code: Some("foreground_preempted".into()),
                checkpoint: Some(serde_json::json!({"staging_node_id":"node-a"})),
                not_before_ms: token.lease_expires_ms,
            })
            .await
            .expect("yield"));
        let job = store
            .background_job(&id)
            .await
            .expect("job read")
            .expect("job");
        assert_eq!(
            job.checkpoint.as_ref().expect("queued checkpoint")["source_attestation"],
            reference
        );
        assert_eq!(
            job.checkpoint.as_ref().expect("queued checkpoint")["staging_node_id"],
            "node-a"
        );
        assert!(!store
            .checkpoint_job(
                token,
                serde_json::json!({"source_attestation":null}),
                unix_ms().expect("clock")
            )
            .await
            .expect("settled writer"));
        assert_eq!(
            store
                .source_checkpoint_artifacts("node-a")
                .await
                .expect("owned artifacts"),
            vec![format!("{}.json", "a".repeat(64))]
        );
        active.finish().await;
    }

    struct ArtifactAuthority(std::sync::atomic::AtomicBool);
    #[plurx_core::cluster::coordination::cluster_job_async_trait]
    impl ClusterJobAuthority for ArtifactAuthority {
        async fn may_run_cluster_jobs(&self) -> bool {
            false
        }
        async fn may_execute_job(&self, kind: JobKind) -> bool {
            self.0.load(std::sync::atomic::Ordering::Acquire) && kind.permits_artifact_execution()
        }
    }

    #[tokio::test]
    async fn artifact_owner_renews_without_catalogue_authority_and_stops_on_role_loss() {
        let authority = Arc::new(ArtifactAuthority(std::sync::atomic::AtomicBool::new(true)));
        let (_store, _id, active) = active_with_authority(None, authority.clone()).await;
        assert!(!authority.may_run_cluster_jobs().await);
        assert!(!authority.may_execute_job(JobKind::LibraryScan).await);
        assert!(active
            .fence
            .renew()
            .await
            .expect("artifact ownership renews"));
        authority
            .0
            .store(false, std::sync::atomic::Ordering::Release);
        assert!(!active
            .fence
            .renew()
            .await
            .expect("role loss refuses renewal"));
        // Finish still retires this exact attempt after the physical worker is
        // gone; losing dispatch authority never forbids ownership cleanup.
        active.finish().await;
    }

    #[test]
    fn publication_pacing_keeps_refusal_retry_and_yield_on_idle_backoff() {
        let mut pacing = IdlePoll {
            idle_rounds: 0,
            jitter: 7,
        };
        // A claimed job that yields, retries, or loses publication is still
        // unproductive. None may reset the accumulated idle backoff.
        for _outcome in ["claim_refused", "yield", "retry", "publication_fenced"] {
            assert!(pacing.after_completion(false) >= Duration::from_secs(5));
        }
        assert!(pacing.after_completion(false) >= Duration::from_secs(25));
        for _ in 0..100 {
            let delay = pacing.after_completion(true);
            assert!((Duration::from_millis(100)..=Duration::from_millis(250)).contains(&delay));
        }
        assert!(pacing.after_completion(false) <= Duration::from_secs(10));
        // Claim-based legacy callers do not acquire the fast publication path.
        assert!(pacing.delay(true) >= Duration::from_secs(5));
    }

    #[test]
    fn idle_poll_is_bounded_and_progress_resets_backoff() {
        let mut pacing = IdlePoll {
            idle_rounds: 0,
            jitter: 17,
        };
        for round in 0..16 {
            let delay = pacing.delay(false);
            assert!(delay >= Duration::from_secs(5));
            assert!(delay <= Duration::from_secs(30));
            if round >= 3 {
                assert!(delay >= Duration::from_secs(25));
            }
        }
        assert!(pacing.delay(true) <= Duration::from_secs(10));
        assert!(pacing.delay(false) <= Duration::from_secs(10));
    }

    #[tokio::test]
    async fn retirement_resolves_cancellation_revision_after_child_join() {
        let (store, id, active) = active().await;
        let fence = active.fence();
        store
            .cancel_job(CancelJob {
                job_id: id.clone(),
                now_ms: unix_ms().expect("clock"),
            })
            .await
            .expect("cancel");
        active.finish().await;
        let job = store.background_job(&id).await.expect("read").expect("job");
        assert_eq!(job.state, JobState::Cancelled);
        assert!(job.token.is_none());
        assert!(fence.snapshot().await.is_none());
        assert!(fence.loss_token().is_cancelled());
    }

    #[tokio::test]
    async fn blocked_snapshot_cannot_return_a_token_after_local_revocation() {
        let (_, _, active) = active().await;
        let fence = active.fence();
        let locked = fence.0.state.lock().await;
        let waiter = {
            let fence = fence.clone();
            tokio::spawn(async move { fence.snapshot().await })
        };
        tokio::task::yield_now().await;
        fence.0.lost.cancel();
        drop(locked);
        assert!(waiter.await.expect("snapshot task").is_none());
        active.finish().await;
    }
    #[tokio::test]
    async fn lost_claim_acknowledgement_resolves_the_original_attempt() {
        let (store, id, active) = active().await;
        // Model process loss after physical join without retiring the claim.
        active.fence.0.stop.cancel();
        {
            let mut heartbeat = active.fence.0.heartbeat.lock().await;
            let original = heartbeat.task.as_mut().expect("original fixture heartbeat");
            original.wait().await.expect("join fixture heartbeat");
            heartbeat.task.take();
        }
        let custody = active
            .fence
            .0
            .source_custody
            .clone()
            .expect("source custody");
        settle_joined_source_custody(&store, custody).await;
        let candidate = store.background_job(&id).await.expect("read").expect("job");
        let now_ms = candidate
            .token
            .as_ref()
            .expect("predecessor")
            .lease_expires_ms
            + 1;
        let request = ClaimJob {
            job_id: id.clone(),
            expected_revision: candidate.revision,
            node_id: "recovery-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::FragmentIndexBuild,
            payload_version: 1,
            now_ms,
            // The queue clock jumps past the predecessor lease; resolution
            // still runs on the real clock, so dispatch must be real too.
            dispatched_at_ms: unix_ms().expect("dispatch clock"),
        };
        let (result, dropped) = faults::dropping(
            faults::CLAIM,
            claim_with_resolution(store.as_ref(), &candidate, request.clone()),
        )
        .await;
        assert_eq!(dropped, faults::CLAIM);
        let (recovered, _) = result.expect("resolve").expect("owned");
        assert_eq!(
            recovered.failed_attempts,
            candidate.failed_attempts + 1,
            "takeover accounting must come from the committed row"
        );
        let token = recovered.token.expect("token");
        assert_eq!(token.claim_id, request.claim_id);
        assert_eq!(token.boot_id, request.boot_id);
        assert_eq!(token.fence, candidate.fence + 1);
        assert_eq!(
            store
                .background_job(&id)
                .await
                .expect("read")
                .expect("job")
                .token,
            Some(token)
        );
        assert_eq!(store.job_attempts(&id).await.expect("attempts").len(), 2);
        active.finish().await;
    }

    #[tokio::test]
    async fn lost_renewal_acknowledgement_recovers_the_advanced_revision() {
        let (store, id, active) = active().await;
        let fence = active.fence();
        let before = fence.snapshot().await.expect("token");
        let (result, dropped) = faults::dropping(faults::RENEW, fence.renew()).await;
        assert_eq!(dropped, faults::RENEW);
        assert!(result.expect("renewal resolution"));
        let after = fence.snapshot().await.expect("recovered token");
        assert_eq!(after.claim_id, before.claim_id);
        assert_eq!(after.fence, before.fence);
        assert_eq!(after.revision, before.revision + 1);
        assert_eq!(
            store
                .background_job(&id)
                .await
                .expect("read")
                .expect("job")
                .token,
            Some(after)
        );
        active.finish().await;
    }

    #[tokio::test]
    async fn source_pressure_can_progress_while_the_publisher_holds_the_job_fence() {
        async fn while_publishing<T>(
            step: &str,
            operation: impl std::future::Future<Output = T>,
        ) -> T {
            // Give each SQLite operation its own watchdog, including headroom
            // beyond the store's five-second SQLite busy timeout.
            let started = Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(10), operation)
                .await
                .unwrap_or_else(|_| {
                    panic!("{step} did not finish while the publisher held the job fence")
                });
            eprintln!("{step}: {:?}", started.elapsed());
            result
        }

        let (store, id, active) = active().await;
        let fence = active.fence();
        // Keep the actual completion guard held across every source operation.
        let publishing = fence.0.state.lock().await;
        assert!(
            while_publishing("live permission", fence.source_may_continue())
                .await
                .expect("live reader")
        );
        #[cfg(target_os = "linux")]
        {
            assert!(while_publishing("pause source", fence.pause_source())
                .await
                .expect("verified pause"));
            assert!(while_publishing("resume source", fence.resume_source())
                .await
                .expect("reacquire slot"));
        }
        while_publishing(
            "cancel source job",
            store.cancel_job(plurx_core::store::background_jobs::CancelJob {
                job_id: id,
                now_ms: unix_ms().expect("clock"),
            }),
        )
        .await
        .expect("cancel reader")
        .expect("owned job");
        assert!(
            !while_publishing("revoked permission", fence.source_may_continue())
                .await
                .expect("revoked reader")
        );
        #[cfg(target_os = "linux")]
        {
            assert!(!while_publishing("revoked pause", fence.pause_source())
                .await
                .expect("revoked pause"));
            assert!(!while_publishing("revoked resume", fence.resume_source())
                .await
                .expect("revoked resume"));
        }
        drop(publishing);
        active.finish().await;
    }

    #[tokio::test]
    async fn joined_source_settlement_retries_without_losing_exact_receipt() {
        let (store, _id, active) = active().await;
        let receipt = active
            .fence
            .0
            .source_custody
            .clone()
            .expect("source custody");
        let ((), dropped) = faults::dropping(faults::SOURCE_RELEASE, active.finish()).await;
        assert_eq!(dropped, faults::SOURCE_RELEASE);
        assert!(!store
            .release_background_source_custody(receipt, unix_ms().expect("clock"))
            .await
            .expect("exact row already retired"));
    }

    /// A job can publish only the key it was claimed for. The refusal leaves
    /// the claim to settle, so the caller can charge or end the job.
    #[tokio::test]
    async fn a_refused_fragment_publication_leaves_the_claim_to_settle() {
        let (store, id, active) = active().await;
        let job = store.background_job(&id).await.expect("read").expect("job");
        let node_id = job.token.clone().expect("token").node_id;
        let JobPayload::FragmentIndexBuild {
            file_id,
            source_size,
            source_mtime,
            source_sha256,
            pipeline_digest,
            ..
        } = job.supported_payload().expect("payload")
        else {
            panic!("fragment");
        };
        let fence = active.fence();
        let refused = fence
            .publish_fragment(plurx_core::store::ClusterFragmentIndexArtifact {
                cache_key: "9".repeat(64),
                file_id,
                source_size,
                source_mtime,
                source_sha256,
                pipeline_sha256: pipeline_digest,
                blob_sha256: "e".repeat(64),
                bytes: 128,
                built_by_node_id: node_id,
                built_at_ms: unix_ms().expect("clock"),
            })
            .await
            .expect("publication resolution");
        assert_eq!(refused, FragmentPublication::Refused);
        assert!(fence.snapshot().await.is_some(), "the claim is still held");
        assert!(fence
            .settle(JobSettlement::Fail {
                error_code: "publication_superseded".into(),
            })
            .await
            .expect("settle"));
        let job = store.background_job(&id).await.expect("read").expect("job");
        assert_eq!(job.state, JobState::Failed);
        active.finish().await;
    }

    #[tokio::test]
    async fn lost_publication_acknowledgement_reconciles_one_artifact() {
        let (store, id, active) = active().await;
        let job = store.background_job(&id).await.expect("read").expect("job");
        let token = job.token.clone().expect("token");
        let JobPayload::FragmentIndexBuild {
            file_id,
            source_size,
            source_mtime,
            source_sha256,
            cache_key,
            pipeline_digest,
            ..
        } = job.supported_payload().expect("payload")
        else {
            panic!("fragment");
        };
        let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
            cache_key: cache_key.clone(),
            file_id,
            source_size,
            source_mtime,
            source_sha256,
            pipeline_sha256: pipeline_digest,
            blob_sha256: "e".repeat(64),
            bytes: 128,
            built_by_node_id: token.node_id,
            built_at_ms: unix_ms().expect("clock"),
        };
        let fence = active.fence();
        let (result, dropped) =
            faults::dropping(faults::PUBLISH, fence.publish_fragment(artifact.clone())).await;
        assert_eq!(dropped, faults::PUBLISH);
        assert_eq!(
            result.expect("publication resolution"),
            FragmentPublication::Published
        );
        assert!(fence.snapshot().await.is_none());
        assert_eq!(
            store
                .background_job(&id)
                .await
                .expect("read")
                .expect("job")
                .state,
            JobState::Succeeded
        );
        let saved = store
            .cluster_fragment_index_artifact(&cache_key)
            .await
            .expect("artifact")
            .expect("artifact");
        assert_eq!(saved.blob_sha256, artifact.blob_sha256);
        assert_eq!(
            store
                .cluster_fragment_index_locations(&cache_key)
                .await
                .expect("locations")
                .len(),
            1
        );
        assert_eq!(store.job_attempts(&id).await.expect("attempts").len(), 1);
        active.finish().await;
    }
    #[allow(
        clippy::unwrap_used,
        reason = "Fixture setup and expected-refusal assertions deliberately fail the test on the opposite result; production is checked separately."
    )]
    mod controller_lifetime {
        use super::*;
        include!("background_job_controller_tests.rs");
    }
}

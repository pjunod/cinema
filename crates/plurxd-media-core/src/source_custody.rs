//! Physical original-source custody in the replicated resource ledger.
//!
//! The move-only guard belongs to the actual read job or child reaper. HTTP
//! and session registries may retain an observer, but cannot return capacity.
use crate::source_fence::{self, SourceFence};
use plurx_core::{
    domain::MediaFile,
    store::{
        background_jobs_resources::{
            ForegroundSourceOwner, ForegroundSourcePhase, ForegroundSourcePolicy,
            ForegroundSourceProjection, ForegroundSourceToken, SourceServiceClass,
            SourceServiceGrant,
        },
        Store,
    },
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tokio::sync::{mpsc, oneshot};

pub mod capacity;
mod diagnostics;

/// Configure the process-wide verifier once from startup's canonical managed
/// roots. Unit AppStates do not mutate this registry or inherit test roots.
pub fn configure_access_roots(owned: &[PathBuf], tools: &[PathBuf]) -> Result<(), String> {
    plurx_core::process::source_lifetime::set_daemon_roots(owned, tools).map_err(|error| {
        let error = error.to_string();
        ACCESS_ROOTS_ERROR.get_or_init(|| error.clone());
        error
    })
}

/// Configure the inputs for the executable roots the daemon uses at startup.
pub fn daemon_access_root_paths(
    config: &plurx_core::config::Config,
    dirs: &crate::dirs::Dirs,
    validated_tool_directories: &[PathBuf],
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let media_programs = [
        crate::ffmpeg::ffmpeg_bin(),
        crate::ffmpeg::ffprobe_bin(),
        crate::ffmpeg::bound_ffprobe_bin(),
    ];
    access_root_paths(config, dirs, &media_programs, validated_tool_directories)
}

/// Construct startup's managed paths from the same validated tool capture
/// used for execution. This pure constructor does not alter verifier state.
pub fn access_root_paths(
    config: &plurx_core::config::Config,
    dirs: &crate::dirs::Dirs,
    media_programs: &[String],
    validated_tool_directories: &[PathBuf],
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let owned = vec![
        config.storage.data_dir.clone(),
        dirs.artwork.clone(),
        dirs.transcode.clone(),
        dirs.cache.clone(),
        dirs.subs.clone(),
        dirs.runtime_cache.clone(),
        dirs.renditions.clone(),
    ];
    let mut tools = Vec::new();
    for directory in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        if let Ok(path) = std::fs::canonicalize(directory) {
            tools.push(path);
        }
    }
    let search: Vec<_> = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .collect();
    for program in media_programs.iter().map(String::as_str).chain([
        "dovi_tool",
        "mkvmerge",
        "nvidia-smi",
        "vainfo",
        "vulkaninfo",
    ]) {
        let path = Path::new(program);
        let found = if path.components().count() > 1 {
            std::fs::canonicalize(path).ok()
        } else {
            search
                .iter()
                .map(|directory| directory.join(path))
                .find(|candidate| candidate.is_file())
                .and_then(|candidate| std::fs::canonicalize(candidate).ok())
        };
        if let Some(parent) = found.as_deref().and_then(Path::parent) {
            tools.push(parent.to_owned());
        }
    }
    if let Ok(executable) = std::env::current_exe().and_then(std::fs::canonicalize) {
        if let Some(parent) = executable.parent() {
            tools.push(parent.to_owned());
        }
    }
    // Daemon-created executable snapshots live in this managed runtime cache.
    tools.push(dirs.runtime_cache.clone());
    tools.extend_from_slice(validated_tool_directories);
    (owned, tools)
}

/// Why startup could not configure the roots, for the Developer status only.
static ACCESS_ROOTS_ERROR: OnceLock<String> = OnceLock::new();

/// Node-local fact for `GET /developer/source-launch`: whether launches on
/// this process can be verified at all, and why not. Advisory; nothing reads
/// it to allow or refuse work.
pub fn access_roots_fact() -> serde_json::Value {
    access_roots_fact_from(
        plurx_core::process::source_lifetime::daemon_roots_configured(),
        ACCESS_ROOTS_ERROR.get().map(String::as_str),
    )
}

fn access_roots_fact_from(configured: bool, startup_error: Option<&str>) -> serde_json::Value {
    let reason = (!configured).then(|| {
        startup_error
            .unwrap_or("startup has not configured source-access roots in this process")
            .to_owned()
    });
    serde_json::json!({"roots_configured": configured, "roots_unconfigured_reason": reason})
}

/// Local observations only; source recovery never uses these diagnostics as proof.
pub fn launch_prometheus() -> String {
    diagnostics::prometheus()
}

const LEASE_MS: i64 = 30_000;
const SHARED_DIRECT: &str = "shared-direct";
pub(crate) const SERVICE_EPOCH_MS: i64 = 5_000;
pub(crate) const BACKGROUND_QUANTUM: u64 = 1_048_576;
/// Bytes a new transfer input may read before its epoch grant paces it,
/// whatever the title's bitrate. Opening a container reads its index, whose
/// size follows the sample count rather than the bitrate: an hour of 24 fps
/// MP4 carries about 2.4 MB, read once by a probe and twice by a producer
/// with two demuxers. A grant sized from the bitrate alone made such a title
/// sleep out the rest of the epoch in the middle of its own index.
///
/// 16 MiB is what an ordinary 9 Mbps title may already read in its first
/// epoch. Read in transport chunks, as probes and two-demuxer producers do,
/// it covers that index twice for a three-hour film. An input with larger
/// windows is charged a whole window per seek, so it covers fewer opens.
///
/// It is granted per opened input, including an input reopened in a loop.
/// Direct transfers ignore it. All shared ranges of a session spend
/// one foreground epoch budget, including concurrent opens.
const CONTAINER_OPEN_BYTES: u64 = 16 * 1024 * 1024;

pub use plurxd_admission::source_budget::source_pressure_changed;

#[derive(Clone)]
pub struct SourceIdentity {
    pub(crate) node_id: String,
    pub(crate) boot_id: uuid::Uuid,
}
#[cfg(any(test, feature = "test-support"))]
impl SourceIdentity {
    pub fn parts_for_test(&self) -> (&str, uuid::Uuid) {
        (&self.node_id, self.boot_id)
    }
}
#[derive(Clone)]
pub struct SourceRequest {
    store: Arc<dyn Store>,
    owner: ForegroundSourceOwner,
    file: MediaFile,
    /// Seconds of media a new transfer input may read, beyond the
    /// [`CONTAINER_OPEN_BYTES`] every input gets, before epoch pacing engages.
    startup_burst_secs: f64,
}
/// Permission for a strict child that must keep its original descriptor in a
/// network-isolated sandbox. The existing child owner retains this value until
/// confirmed reap and broker join. No read is performed by this budget and no
/// quiescence is inferred from a syscall permission or elapsed lease.
#[cfg(target_os = "linux")]
pub(crate) struct SourceChildReadBudget {
    _source: SourceFence,
    custody: SourceCustody,
    budget: tokio::sync::Mutex<ChildReadGrant>,
    pause: Option<plurx_core::process::bounded::SourcePauseController>,
}
#[cfg(target_os = "linux")]
#[derive(Default)]
struct ChildReadGrant {
    grant: Option<SourceServiceGrant>,
    used: u64,
    /// Bytes reserved from the observer's startup burst; never refunded.
    startup_used: u64,
}
#[cfg(target_os = "linux")]
impl SourceChildReadBudget {
    #[cfg(test)]
    pub(crate) async fn epoch_bytes_used(&self) -> u64 {
        self.budget.lock().await.used
    }
    pub(crate) async fn reserve_bytes(
        &self,
        count: usize,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(), String> {
        if count == 0 {
            return Ok(());
        }
        if count > 1024 * 1024 {
            return Err("strict child source read exceeds syscall bound".into());
        }
        let observer = self.custody.observer();
        let mut budget = tokio::select! {biased;
            ()=cancel.cancelled()=>return Err("strict child source read cancelled".into()),
            budget=self.budget.lock()=>budget,
        };
        loop {
            if !observer.has_authority() {
                return Err("strict child source authority lost".into());
            }
            tokio::select! {biased;
                ()=cancel.cancelled()=>return Err("strict child source read cancelled".into()),
                result=observer.reads_allowed()=>result?,
            }
            if observer.rolling_policy() {
                return Ok(());
            }
            let now = source_fence::unix_ms();
            if budget
                .grant
                .as_ref()
                .is_none_or(|grant| now >= grant.expires_at_ms)
            {
                budget.grant = Some(observer.transfer_epoch().await?);
                budget.used = 0;
            }
            // The epoch above is still published, so background work sees the
            // same foreground signal while the burst is spent.
            if observer
                .startup_burst_bytes()
                .saturating_sub(budget.startup_used)
                >= count as u64
            {
                budget.startup_used = budget.startup_used.saturating_add(count as u64);
                return Ok(());
            }
            let grant = budget.grant.as_ref().expect("strict source epoch");
            if grant.foreground_bytes.saturating_sub(budget.used) >= count as u64 {
                // Reserve the whole issued scalar syscall before CONTINUE.
                // Failed, partial and abandoned reads never refund this credit.
                budget.used = budget.used.saturating_add(count as u64);
                return Ok(());
            }
            let now = source_fence::unix_ms();
            if now >= grant.expires_at_ms {
                continue;
            }
            let wait = grant.expires_at_ms.saturating_sub(now) as u64;
            let _quota = self
                .pause
                .as_ref()
                .map(|control| control.finite_quota_wait());
            tokio::select! {biased;
                ()=cancel.cancelled()=>return Err("strict child source read cancelled".into()),
                ()=observer.authority_lost()=>return Err("strict child source authority lost".into()),
                ()=tokio::time::sleep(std::time::Duration::from_millis(wait))=>{},
            }
        }
    }
}
impl SourceIdentity {
    pub fn request(
        &self,
        store: Arc<dyn Store>,
        file: &MediaFile,
        lifetime: &str,
        incarnation: uuid::Uuid,
        policy: ForegroundSourcePolicy,
    ) -> SourceRequest {
        use sha2::{Digest, Sha256};
        let mut identity = Sha256::new();
        identity.update(file.id.to_le_bytes());
        identity.update(file.size.to_le_bytes());
        identity.update(file.mtime.to_le_bytes());
        identity.update(file.path.as_os_str().to_string_lossy().as_bytes());
        SourceRequest {
            file: file.clone(),
            store,
            startup_burst_secs: 0.0,
            owner: ForegroundSourceOwner {
                owner_id: uuid::Uuid::new_v4().to_string(),
                lifetime_id: lifetime.to_owned(),
                session_incarnation: incarnation.to_string(),
                producer_attempt: "pending".to_owned(),
                node_id: self.node_id.clone(),
                boot_id: self.boot_id.to_string(),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                source_generation: hex::encode(identity.finalize()),
                policy,
            },
        }
    }
}

pub struct SourceCustody {
    observer: SourceObserver,
    token: ForegroundSourceToken,
    settled: bool,
}
#[derive(Clone)]
pub struct SourceObserver {
    commands: mpsc::UnboundedSender<Command>,
    reads: Arc<ReadActivity>,
    foreground_bytes: u64,
    startup_burst_bytes: u64,
}
/// A controlled command owner for deterministic lifecycle regressions. It
/// never opens a source, grants capacity, or substitutes for store qualification.
#[cfg(test)]
pub(crate) struct SourceObserverPolicyTestOwner(mpsc::UnboundedReceiver<Command>);
#[cfg(test)]
impl SourceObserverPolicyTestOwner {
    async fn next_command(&mut self) -> Option<Command> {
        tokio::time::timeout(std::time::Duration::from_secs(5), self.0.recv())
            .await
            .expect("policy lifecycle command must arrive")
    }
    pub(crate) async fn projection(&mut self) -> oneshot::Sender<Result<(), String>> {
        match self
            .next_command()
            .await
            .expect("live policy command owner")
        {
            Command::Project(projection, reply) => {
                assert_eq!(projection.phase, ForegroundSourcePhase::Refill);
                reply
            }
            _ => panic!("expected rolling-policy projection"),
        }
    }
    pub(crate) async fn cleanup_pending(&mut self) {
        assert!(matches!(
            self.next_command().await,
            Some(Command::CleanupPending)
        ));
    }
    /// Accept every projection (transfer epochs and refills) until the
    /// observer's input closes, so a read never waits on wall-clock epochs.
    pub(crate) fn accept_projections(mut self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            while let Some(command) = self.0.recv().await {
                if let Command::Project(_, reply) = command {
                    let _ = reply.send(Ok(()));
                }
            }
        })
    }
}
#[cfg(test)]
impl SourceObserver {
    pub(crate) fn policy_fixture() -> (Self, SourceObserverPolicyTestOwner) {
        let (commands, receiver) = mpsc::unbounded_channel();
        (
            Self {
                commands,
                reads: Arc::new(ReadActivity::default()),
                foreground_bytes: 1024,
                startup_burst_bytes: 0,
            },
            SourceObserverPolicyTestOwner(receiver),
        )
    }
    pub(crate) fn transfer_fixture(
        startup_burst_bytes: u64,
    ) -> (Self, SourceObserverPolicyTestOwner) {
        let (mut observer, owner) = Self::policy_fixture();
        observer.startup_burst_bytes = startup_burst_bytes;
        (observer, owner)
    }
}

#[derive(Default)]
struct ReadActivity {
    // Zero for readers that do not use the shared direct lease policy.
    direct_until: std::sync::atomic::AtomicI64,
    // A failed direct heartbeat suspends new reads until the exact
    // owner is confirmed. Only the existing owner heartbeat can resume it.
    verifying_direct: std::sync::atomic::AtomicBool,
    known: std::sync::atomic::AtomicBool,
    active: std::sync::atomic::AtomicUsize,
    rolling: std::sync::atomic::AtomicBool,
    policy_changed: tokio::sync::Notify,
    authority_lost: tokio_util::sync::CancellationToken,
    reads_held: std::sync::atomic::AtomicBool,
    sharing: std::sync::atomic::AtomicBool,
    gate: std::sync::Mutex<()>,
    reads_resumed: tokio::sync::Notify,
    completed_read: std::sync::atomic::AtomicBool,
    read_settled: tokio::sync::Notify,
    foreground_bytes: std::sync::atomic::AtomicU64,
}
impl ReadActivity {
    fn verifying(&self) -> bool {
        self.verifying_direct
            .load(std::sync::atomic::Ordering::Acquire)
    }
    fn verify_direct(&self, pending: bool) {
        let _gate = self.gate.lock().expect("source read gate");
        if self
            .verifying_direct
            .swap(pending, std::sync::atomic::Ordering::AcqRel)
            && !pending
        {
            self.reads_resumed.notify_waiters();
        }
    }
}
pub struct SourceReadActivity(Arc<ReadActivity>);
impl SourceReadActivity {
    pub fn completed(&self) {
        self.0
            .completed_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.0.read_settled.notify_one();
    }
}
impl Drop for SourceReadActivity {
    fn drop(&mut self) {
        self.0
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
enum Command {
    Project(
        ForegroundSourceProjection,
        oneshot::Sender<Result<(), String>>,
    ),
    Settled,
    CleanupPending,
}
impl SourceRequest {
    #[cfg(target_os = "linux")]
    pub(crate) async fn register_child_reads(
        self,
        held: &std::fs::File,
        attempt: &str,
    ) -> Result<Arc<SourceChildReadBudget>, String> {
        let source = SourceFence::clone_current_held(held)?;
        let custody = self
            .object_version(source.object_version())
            .register(attempt)
            .await?;
        // Deliberately do not call mediate_reads: the sandbox's actual syscall
        // completion cannot be inferred by its pre-read permission broker.
        Ok(Arc::new(SourceChildReadBudget {
            _source: source,
            custody,
            budget: tokio::sync::Mutex::default(),
            pause: plurx_core::process::bounded::source_pause_controller(),
        }))
    }
    /// Container average bits per second, from the scan or size and duration.
    fn average_bps(&self) -> Option<u128> {
        self.file
            .bitrate
            .filter(|rate| *rate > 0)
            .map(|rate| rate as u128)
            .or_else(|| {
                self.file
                    .duration_ms
                    .filter(|duration| *duration > 0)
                    .map(|duration| {
                        (self.file.size.max(0) as u128).saturating_mul(8_000) / (duration as u128)
                    })
            })
    }
    fn foreground_epoch_bytes(&self) -> u64 {
        // The quantum is a reserved minimum, not a low throughput ceiling.
        // Size a bounded five-second class for three times container average;
        // unknown-rate media gets a bounded 64 MiB class, explicitly unqualified.
        let foreground = self
            .average_bps()
            .map_or(64_u128 * 1024 * 1024, |bps| {
                bps.saturating_mul(5_000).saturating_mul(3) / 8_000
            })
            .clamp(u128::from(BACKGROUND_QUANTUM * 2), 512_u128 * 1024 * 1024)
            as u64;
        foreground.div_ceil(2) * 2
    }
    /// The same burst-then-hold shape as rolling input pacing
    /// ([`plurx_core::transcode::Pacing`]): a start reads this many seconds of
    /// media at source speed, so the player can build a buffer, and only then
    /// settles to the per-epoch rate. Unknown-rate media bursts one epoch
    /// class per five seconds requested. Bounded like the epoch class.
    pub(crate) fn with_startup_burst(mut self, seconds: f64) -> Self {
        self.startup_burst_secs = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        self
    }
    fn startup_burst_bytes(&self) -> u64 {
        let millis = (self.startup_burst_secs * 1_000.0) as u128;
        self.average_bps()
            .map_or_else(
                || u128::from(self.foreground_epoch_bytes()).saturating_mul(millis) / 5_000,
                |bps| bps.saturating_mul(millis) / 8_000,
            )
            .saturating_add(u128::from(CONTAINER_OPEN_BYTES))
            .min(512_u128 * 1024 * 1024) as u64
    }
    pub(crate) fn file(&self) -> &MediaFile {
        &self.file
    }
    pub fn object_version(mut self, version: &str) -> Self {
        use sha2::{Digest, Sha256};
        self.owner.source_generation = hex::encode(Sha256::digest(version.as_bytes()));
        self
    }
    /// Registration and exact activation form the start barrier. Neither
    /// waits for another reader's physical pause/reap, whose old charge remains.
    pub async fn register(&self, attempt: impl ToString) -> Result<SourceCustody, String> {
        let now = source_fence::unix_ms();
        let mut owner = self.owner.clone();
        owner.owner_id = uuid::Uuid::new_v4().to_string();
        owner.producer_attempt = attempt.to_string();
        let candidate = ForegroundSourceToken {
            owner: owner.clone(),
            fence: 1,
            lease_expires_at_ms: now + LEASE_MS,
        };
        let token = match self
            .store
            .register_foreground_source(owner, now, now + LEASE_MS)
            .await
        {
            Ok(Some(token)) => token,
            outcome => match self
                .store
                .resolve_foreground_source(candidate.clone())
                .await
            {
                Ok(Some(token)) => token,
                Ok(None) => {
                    return Err(match outcome {
                        Err(error) => error.to_string(),
                        _ => "original-source registration lost authority".into(),
                    });
                }
                Err(error) => {
                    // No input was opened. A lost registration acknowledgement
                    // still needs an exact cleanup owner until absence is proved.
                    let (commands, receiver) = mpsc::unbounded_channel();
                    let _ = commands.send(Command::Settled);
                    tokio::spawn(run_owner(
                        Arc::clone(&self.store),
                        candidate,
                        receiver,
                        Arc::new(ReadActivity::default()),
                    ));
                    return Err(error.to_string());
                }
            },
        };
        source_pressure_changed().notify_waiters();
        let (commands, receiver) = mpsc::unbounded_channel();
        let reads = Arc::new(ReadActivity::default());
        if token.owner.producer_attempt == SHARED_DIRECT {
            reads.direct_until.store(
                token.lease_expires_at_ms,
                std::sync::atomic::Ordering::Release,
            );
        }
        reads.foreground_bytes.store(
            self.foreground_epoch_bytes(),
            std::sync::atomic::Ordering::SeqCst,
        );
        reads.rolling.store(
            self.owner.policy == ForegroundSourcePolicy::Rolling,
            std::sync::atomic::Ordering::SeqCst,
        );
        tokio::spawn(run_owner(
            Arc::clone(&self.store),
            token.clone(),
            receiver,
            Arc::clone(&reads),
        ));
        Ok(SourceCustody {
            token,
            observer: SourceObserver {
                commands,
                reads,
                foreground_bytes: self.foreground_epoch_bytes(),
                startup_burst_bytes: self.startup_burst_bytes(),
            },
            settled: false,
        })
    }
}
impl SourceCustody {
    pub(crate) fn token(&self) -> ForegroundSourceToken {
        self.token.clone()
    }

    pub fn observer(&self) -> SourceObserver {
        self.observer.clone()
    }
    /// A failed wait is not cleanup proof. The independent ledger owner keeps
    /// renewing the visible cleanup charge until the physical owner repairs it.
    pub(crate) fn cleanup_pending(mut self) {
        self.settled = true;
        let _ = self.observer.commands.send(Command::CleanupPending);
    }
}
impl Drop for SourceCustody {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.observer.commands.send(Command::Settled);
        }
    }
}
impl SourceObserver {
    /// This RAII counter belongs inside the actual blocking read closure.
    /// Knowing the waiter disappeared never implies source quiescence.
    pub async fn begin_read(&self) -> Result<SourceReadActivity, String> {
        loop {
            if let Some(activity) = self.try_active_read() {
                return Ok(activity);
            }
            self.reads_allowed().await?;
        }
    }
    pub(crate) fn try_active_read(&self) -> Option<SourceReadActivity> {
        let _gate = self.reads.gate.lock().expect("source read gate");
        if !self.has_authority()
            || self.reads.verifying()
            || self
                .reads
                .reads_held
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        self.reads
            .active
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.reads
            .known
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Some(SourceReadActivity(Arc::clone(&self.reads)))
    }
    fn begin_projection(
        &self,
        projection: ForegroundSourceProjection,
    ) -> Result<oneshot::Receiver<Result<(), String>>, String> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(Command::Project(projection, reply))
            .map_err(|_| "original-source owner ended".to_owned())?;
        Ok(response)
    }
    async fn finish_projection(
        &self,
        response: oneshot::Receiver<Result<(), String>>,
    ) -> Result<(), String> {
        let result = response
            .await
            .map_err(|_| "original-source projection owner ended".to_owned())?;
        if result.is_err() {
            self.reads.authority_lost.cancel();
        }
        result
    }
    async fn project(&self, projection: ForegroundSourceProjection) -> Result<(), String> {
        self.finish_projection(self.begin_projection(projection)?)
            .await
    }
    pub async fn refill(&self) -> Result<(), String> {
        let mut projection = ForegroundSourceProjection::startup(source_fence::unix_ms());
        projection.phase = ForegroundSourcePhase::Refill;
        self.project(projection).await?;
        self.reads
            .reads_held
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.reads.reads_resumed.notify_waiters();
        Ok(())
    }
    pub(crate) async fn rolling(
        &self,
        lead_ms: Option<u64>,
        low_ms: u64,
        high_ms: u64,
        held: bool,
        fresh: bool,
    ) -> Result<(), String> {
        if !self.rolling_policy() {
            return Ok(());
        }
        let held = {
            let _gate = self.reads.gate.lock().expect("source read gate");
            if held {
                self.reads
                    .reads_held
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            held && self.reads.known.load(std::sync::atomic::Ordering::SeqCst)
                && self.reads.active.load(std::sync::atomic::Ordering::SeqCst) == 0
        };
        let sharing = held
            && fresh
            && lead_ms.is_some_and(|lead| {
                lead > low_ms
                    && (lead >= high_ms
                        || self.reads.sharing.load(std::sync::atomic::Ordering::SeqCst))
            });
        self.reads
            .sharing
            .store(sharing, std::sync::atomic::Ordering::SeqCst);
        let now = source_fence::unix_ms();
        let mut projection = ForegroundSourceProjection::startup(now);
        projection.phase = if sharing {
            ForegroundSourcePhase::Sharing
        } else {
            ForegroundSourcePhase::Refill
        };
        projection.source_quiescent = held;
        projection.contiguous_lead_ms = lead_ms;
        projection.low_ms = Some(low_ms);
        projection.high_ms = Some(high_ms);
        projection.observation_expires_at_ms = now + SERVICE_EPOCH_MS;
        self.project(projection).await
    }
    pub(crate) fn has_completed_read(&self) -> bool {
        self.reads
            .completed_read
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub(crate) fn mediate_reads(&self) {
        self.reads
            .known
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub(crate) async fn reads_allowed(&self) -> Result<(), String> {
        loop {
            let resumed = self.reads.reads_resumed.notified();
            tokio::pin!(resumed);
            resumed.as_mut().enable();
            if !self.has_authority() {
                return Err("source authority lost".into());
            }
            if self.reads.verifying() {
                tokio::select! {
                    ()=&mut resumed=>continue,
                    ()=self.authority_lost()=>return Err("source authority lost".into()),
                }
            }
            if !self
                .reads
                .reads_held
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(());
            }
            if !self.rolling_policy() {
                self.refill().await?;
                continue;
            }
            tokio::select! {
                ()=&mut resumed=>{},
                ()=self.authority_lost()=>return Err("source authority lost".into()),
            }
        }
    }
    pub(crate) fn has_authority(&self) -> bool {
        let until = self
            .reads
            .direct_until
            .load(std::sync::atomic::Ordering::Acquire);
        !self.reads.authority_lost.is_cancelled() && (until == 0 || source_fence::unix_ms() < until)
    }
    pub(crate) fn mark_cleanup_pending(&self) {
        let _ = self.commands.send(Command::CleanupPending);
    }
    pub(crate) async fn authority_lost(&self) {
        self.reads.authority_lost.cancelled().await;
    }
    pub(crate) async fn policy_changed(&self) {
        self.reads.policy_changed.notified().await;
    }
    /// Enqueue while the publication owner still holds its retirement fence;
    /// callers await durable authority outside that fence. This never infers
    /// retirement from a closed channel: active-owner errors remain errors.
    pub(crate) fn begin_rolling_policy(
        &self,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send + 'static {
        let response = (!self.rolling_policy()).then(|| {
            let mut projection = ForegroundSourceProjection::startup(source_fence::unix_ms());
            projection.phase = ForegroundSourcePhase::Refill;
            self.begin_projection(projection)
        });
        let observer = self.clone();
        async move {
            if let Some(response) = response {
                // Close the old transfer opportunity before making reads
                // unconstrained by that class's finite grant.
                observer.finish_projection(response?).await?;
                observer
                    .reads
                    .reads_held
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                observer.reads.reads_resumed.notify_waiters();
                observer
                    .reads
                    .rolling
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                observer.reads.policy_changed.notify_one();
            }
            Ok(())
        }
    }
    pub(crate) async fn declare_rolling_policy(&self) -> Result<(), String> {
        self.begin_rolling_policy().await
    }
    pub(crate) fn rolling_policy(&self) -> bool {
        self.reads.rolling.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Transfer bytes this input may read before its epoch grant paces it.
    pub(crate) fn startup_burst_bytes(&self) -> u64 {
        self.startup_burst_bytes
    }
    pub async fn transfer_epoch(&self) -> Result<SourceServiceGrant, String> {
        let now = source_fence::unix_ms();
        let grant = SourceServiceGrant {
            epoch_id: u64::try_from(now / SERVICE_EPOCH_MS).unwrap_or(0),
            starts_at_ms: (now / SERVICE_EPOCH_MS) * SERVICE_EPOCH_MS,
            expires_at_ms: (now / SERVICE_EPOCH_MS + 1) * SERVICE_EPOCH_MS,
            foreground_bytes: self.foreground_bytes,
            background_bytes: self.foreground_bytes / 2,
            foreground_floor_bps: None,
            supply_floor_bps: None,
            service_class: SourceServiceClass::WeightedUnqualified,
        };
        let mut projection = ForegroundSourceProjection::startup(now);
        projection.phase = ForegroundSourcePhase::TransferService;
        projection.observation_expires_at_ms = grant.expires_at_ms;
        projection.transfer_grant = Some(grant.clone());
        self.project(projection).await?;
        Ok(grant)
    }
    pub(crate) async fn companion_service(&self) -> Result<SourceServiceGrant, String> {
        // An expired finite epoch may have parked the descriptor in SourceIdle.
        // Reopen that exact read gate before publishing the next bounded class;
        // ordinary active epochs need no intervening Refill projection.
        if self
            .reads
            .reads_held
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            self.refill().await?;
        }
        self.transfer_epoch().await
    }
    /// Call only after the read join and all prefetch have settled. Holding
    /// buffered materialized output alone does not spend source occupancy.
    pub async fn idle(&self) -> Result<(), String> {
        let now = source_fence::unix_ms();
        let mut projection = ForegroundSourceProjection::startup(now);
        projection.phase = ForegroundSourcePhase::SourceIdle;
        projection.source_quiescent = true;
        projection.observation_expires_at_ms = now + SERVICE_EPOCH_MS;
        self.project(projection).await
    }
}
async fn release_settled(
    store: &dyn Store,
    token: &mut ForegroundSourceToken,
    now: i64,
) -> Result<(), String> {
    if let Ok(true) = store.release_foreground_source(token.clone(), now).await {
        return Ok(());
    }
    match store
        .resolve_foreground_source(token.clone())
        .await
        .map_err(|error| error.to_string())?
    {
        None => Ok(()),
        Some(current) => {
            *token = current;
            if store
                .release_foreground_source(token.clone(), now)
                .await
                .map_err(|error| error.to_string())?
            {
                Ok(())
            } else {
                Err("source release fence changed; exact owner retained".into())
            }
        }
    }
}
fn refresh_still_owned(
    token: &ForegroundSourceToken,
    resolved: Option<&ForegroundSourceToken>,
    now: i64,
) -> bool {
    now < token.lease_expires_at_ms && resolved == Some(token)
}

async fn run_owner(
    store: Arc<dyn Store>,
    mut token: ForegroundSourceToken,
    mut commands: mpsc::UnboundedReceiver<Command>,
    reads: Arc<ReadActivity>,
) {
    let mut projection = ForegroundSourceProjection::startup(source_fence::unix_ms());
    let mut published_projection = projection.clone();
    let mut version = 0_u64;
    let mut cleanup_pending = false;
    let mut release_pending = false;
    let mut first_read_promoted = false;
    let mut last_publication_ms = source_fence::unix_ms();
    let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(5));
    heartbeat.tick().await;
    loop {
        let reply = tokio::select! {
            command=commands.recv()=>match command {
                Some(Command::Settled)=>{release_pending=true;cleanup_pending=true;None},
                Some(Command::CleanupPending)=>{cleanup_pending=true;None},
                Some(Command::Project(next,reply)) if !cleanup_pending=>{
                    let now=source_fence::unix_ms();
                    if next.phase==published_projection.phase && next.source_quiescent==published_projection.source_quiescent
                        && next.transfer_grant.as_ref().map(|grant|grant.epoch_id)==published_projection.transfer_grant.as_ref().map(|grant|grant.epoch_id)
                        && now.saturating_sub(last_publication_ms)<SERVICE_EPOCH_MS {
                        projection=next;let _=reply.send(Ok(()));continue;
                    }
                    projection=next;Some(reply)
                },
                Some(Command::Project(_,reply))=>{let _=reply.send(Err("source cleanup is pending".into()));continue;},
                None=>{
                    if !cleanup_pending {release_pending=true;cleanup_pending=true;}
                    heartbeat.tick().await;None
                }
            },
            _=reads.read_settled.notified()=>{
                if first_read_promoted||cleanup_pending||reads.rolling.load(std::sync::atomic::Ordering::SeqCst) {continue;}
                first_read_promoted=true;
                if projection.phase!=ForegroundSourcePhase::Startup {continue;}
                let now=source_fence::unix_ms();
                projection=ForegroundSourceProjection::startup(now);
                projection.phase=ForegroundSourcePhase::TransferService;
                let foreground=reads.foreground_bytes.load(std::sync::atomic::Ordering::SeqCst).max(BACKGROUND_QUANTUM*2);
                projection.transfer_grant=Some(SourceServiceGrant {epoch_id:(now/SERVICE_EPOCH_MS) as u64,
                    starts_at_ms:(now/SERVICE_EPOCH_MS)*SERVICE_EPOCH_MS,expires_at_ms:(now/SERVICE_EPOCH_MS+1)*SERVICE_EPOCH_MS,
                    foreground_bytes:foreground,background_bytes:foreground/2,foreground_floor_bps:None,supply_floor_bps:None,
                    service_class:SourceServiceClass::WeightedUnqualified});
                projection.observation_expires_at_ms=(now/SERVICE_EPOCH_MS+1)*SERVICE_EPOCH_MS;None
            },
            _=heartbeat.tick()=>None,
        };
        let now = source_fence::unix_ms();
        if release_pending {
            // The reader joined: delete the playback lease now. A failed
            // delete retries on the next tick; the lease frees at its expiry.
            match release_settled(store.as_ref(), &mut token, now).await {
                Ok(()) => {
                    source_pressure_changed().notify_waiters();
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error,owner=%token.owner.owner_id,"source lease release will retry")
                }
            }
        }
        if reads.verifying() && now >= token.lease_expires_at_ms {
            reads.authority_lost.cancel();
            cleanup_pending = true;
        }
        if cleanup_pending {
            projection.phase = ForegroundSourcePhase::CleanupPending;
            projection.source_quiescent = false;
            projection.transfer_grant = None;
        } else if projection.observation_expires_at_ms <= now
            && matches!(
                projection.phase,
                ForegroundSourcePhase::Sharing | ForegroundSourcePhase::TransferService
            )
        {
            if projection.phase == ForegroundSourcePhase::Sharing {
                reads
                    .sharing
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
            let idle = {
                let _gate = reads.gate.lock().expect("source read gate");
                let idle = projection.phase == ForegroundSourcePhase::TransferService
                    && reads.known.load(std::sync::atomic::Ordering::SeqCst)
                    && reads.active.load(std::sync::atomic::Ordering::SeqCst) == 0;
                if idle {
                    reads
                        .reads_held
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                idle
            };
            projection.phase = if idle {
                ForegroundSourcePhase::SourceIdle
            } else {
                ForegroundSourcePhase::Refill
            };
            projection.source_quiescent = idle;
            projection.transfer_grant = None;
        }
        version = version
            .max(u64::try_from(token.fence).unwrap_or(0))
            .saturating_add(1);
        projection.observation_version = version;
        let result = store
            .project_foreground_source(token.clone(), projection.clone(), now, now + LEASE_MS)
            .await;
        match result {
            Ok(Some(next)) => {
                let expired = token.owner.producer_attempt == SHARED_DIRECT
                    && source_fence::unix_ms() >= token.lease_expires_at_ms;
                token = next;
                if expired {
                    reads.authority_lost.cancel();
                    cleanup_pending = true;
                    if let Some(reply) = reply {
                        let _ = reply.send(Err("direct lease expired".into()));
                    }
                    continue;
                }
                if token.owner.producer_attempt == SHARED_DIRECT && !cleanup_pending {
                    reads.direct_until.store(
                        token.lease_expires_at_ms,
                        std::sync::atomic::Ordering::Release,
                    );
                    // A successful CAS from our previous exact token is
                    // durable confirmation after an inconclusive lookup.
                    reads.verify_direct(false);
                }
                published_projection = projection.clone();
                last_publication_ms = now;
                source_pressure_changed().notify_waiters();
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(()));
                }
            }
            outcome => {
                // A committed write may have lost its acknowledgement. Resolve
                // the exact immutable owner before retrying a newer CAS; never
                // abandon the receiver while its physical custody survives.
                let refresh = !cleanup_pending
                    && reply.is_none()
                    && outcome.is_err()
                    && token.owner.producer_attempt == SHARED_DIRECT;
                if refresh {
                    reads.verify_direct(true);
                } else {
                    reads.authority_lost.cancel();
                }
                let resolved = store.resolve_foreground_source(token.clone()).await;
                // During a store outage keep the waiter, never the right
                // to read. The existing heartbeat uses the exact token for
                // its next CAS. Rejection, absence and expiry are terminal.
                if refresh
                    && resolved.is_err()
                    && source_fence::unix_ms() < token.lease_expires_at_ms
                {
                    continue;
                }
                if refresh
                    && refresh_still_owned(
                        &token,
                        resolved.as_ref().ok().and_then(Option::as_ref),
                        source_fence::unix_ms(),
                    )
                {
                    reads.verify_direct(false);
                    continue;
                }
                reads.authority_lost.cancel();
                cleanup_pending = true;
                match resolved {
                    Ok(Some(current)) => token = current,
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error,owner=%token.owner.owner_id,"source fence resolution will retry")
                    }
                }
                let error = match outcome {
                    Err(error) => error.to_string(),
                    _ => "source projection fence changed".into(),
                };
                if let Some(reply) = reply {
                    let _ = reply.send(Err(error));
                }
            }
        }
    }
}

/// One direct-range descriptor. A blocking read owns an Arc independently of
/// its waiter, so disconnect cannot return source credit before the read join.
#[cfg(not(target_os = "linux"))]
struct DirectReader {
    source: std::sync::Mutex<SourceFence>,
    _custody: SourceCustody,
}
/// Owned by a single frozen direct file in a single Source incarnation.
/// Every range spends the same epoch allowance. An outstanding physical read
/// retains its own custody reference independently of the HTTP waiter.
pub struct SharedDirectSession {
    request: SourceRequest,
    transfer: tokio::sync::Mutex<Option<Arc<SharedDirectLease>>>,
}
impl SharedDirectSession {
    pub(crate) fn new(request: SourceRequest) -> Self {
        Self {
            request,
            transfer: Default::default(),
        }
    }

    // Called only after a new range has passed the actor's authority,
    // file and renewal checks. Old bodies cannot adopt a replacement.
    pub async fn ready(&self) -> Result<Arc<SharedDirectLease>, String> {
        let mut current = self.transfer.lock().await;
        if let Some(lease) = current.as_ref() {
            if lease.transfer.lock().await.observer.has_authority() {
                return Ok(Arc::clone(lease));
            }
        }
        *current = None;
        let custody = self.request.register(SHARED_DIRECT).await?;
        let transfer = DirectTransfer::from_custody(Arc::new(custody)).await?;
        let lease = Arc::new(SharedDirectLease {
            transfer: tokio::sync::Mutex::new(transfer),
        });
        *current = Some(Arc::clone(&lease));
        Ok(lease)
    }
}

pub struct SharedDirectLease {
    transfer: tokio::sync::Mutex<DirectTransfer>,
}
impl SharedDirectLease {
    pub async fn reserve_read(&self, max: usize) -> std::io::Result<(usize, DirectTransferRead)> {
        let mut transfer = self.transfer.lock().await;
        transfer
            .observer
            .reads_allowed()
            .await
            .map_err(std::io::Error::other)?;
        transfer.reserve_read(max).await
    }
}

/// The existing transfer lease for an already-admitted direct reader.
pub struct DirectTransfer {
    custody: Arc<SourceCustody>,
    observer: SourceObserver,
    grant: SourceServiceGrant,
    used: u64,
}

pub struct DirectTransferRead {
    _activity: SourceReadActivity,
    _custody: Arc<SourceCustody>,
}

impl DirectTransferRead {
    pub fn completed(&self) {
        self._activity.completed();
    }
}

impl DirectTransfer {
    #[cfg(target_os = "linux")]
    pub async fn start(
        request: SourceRequest,
        version: &str,
        offset: u64,
        length: u64,
    ) -> Result<Self, String> {
        let custody = Arc::new(
            request
                .object_version(version)
                .register(format!("range-{offset}-{length}"))
                .await?,
        );
        Self::from_custody(custody).await
    }
    async fn from_custody(custody: Arc<SourceCustody>) -> Result<Self, String> {
        let observer = custody.observer();
        observer.mediate_reads();
        let grant = observer.transfer_epoch().await?;
        Ok(Self {
            custody,
            observer,
            grant,
            used: 0,
        })
    }

    pub async fn reserve_read(
        &mut self,
        max: usize,
    ) -> std::io::Result<(usize, DirectTransferRead)> {
        let now = source_fence::unix_ms();
        if self.used >= self.grant.foreground_bytes && now < self.grant.expires_at_ms {
            // Parallel bodies share this budget. Running out of credit is
            // not proof that the preceding physical read has joined.
            if self
                .observer
                .reads
                .active
                .load(std::sync::atomic::Ordering::Acquire)
                == 0
            {
                self.observer.idle().await.map_err(std::io::Error::other)?;
            }
            tokio::time::sleep(std::time::Duration::from_millis(
                (self.grant.expires_at_ms - now) as u64,
            ))
            .await;
        }
        if self.used >= self.grant.foreground_bytes
            || source_fence::unix_ms() >= self.grant.expires_at_ms
        {
            self.observer
                .refill()
                .await
                .map_err(std::io::Error::other)?;
            self.grant = self
                .observer
                .transfer_epoch()
                .await
                .map_err(std::io::Error::other)?;
            self.used = 0;
        }
        self.observer
            .reads_allowed()
            .await
            .map_err(std::io::Error::other)?;
        let activity = self
            .observer
            .begin_read()
            .await
            .map_err(std::io::Error::other)?;
        let count = (max as u64).min(self.grant.foreground_bytes.saturating_sub(self.used));
        self.used = self.used.saturating_add(count);
        Ok((
            count as usize,
            DirectTransferRead {
                _activity: activity,
                _custody: Arc::clone(&self.custody),
            },
        ))
    }
}

#[cfg(not(target_os = "linux"))]
pub async fn file_body(
    source: SourceFence,
    start: u64,
    len: u64,
    request: SourceRequest,
) -> Result<axum::body::Body, String> {
    let custody = request
        .object_version(source.object_version())
        .register(format!("range-{start}-{len}"))
        .await?;
    let observer = custody.observer();
    let reader = Arc::new(DirectReader {
        source: std::sync::Mutex::new(source),
        _custody: custody,
    });
    let stream = futures_util::stream::try_unfold(
        (
            reader,
            observer,
            start,
            len,
            None::<SourceServiceGrant>,
            0_u64,
        ),
        |(reader, observer, offset, remaining, mut grant, mut used)| async move {
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            if let Some(current) = &grant {
                let now = source_fence::unix_ms();
                if used >= current.foreground_bytes && now < current.expires_at_ms {
                    // No source read remains outstanding: yield the finite
                    // background quantum rather than holding startup forever.
                    observer.idle().await.map_err(std::io::Error::other)?;
                    tokio::time::sleep(std::time::Duration::from_millis(
                        (current.expires_at_ms - now) as u64,
                    ))
                    .await;
                }
                if used >= current.foreground_bytes
                    || source_fence::unix_ms() >= current.expires_at_ms
                {
                    observer.refill().await.map_err(std::io::Error::other)?;
                    grant = Some(
                        observer
                            .transfer_epoch()
                            .await
                            .map_err(std::io::Error::other)?,
                    );
                    used = 0;
                }
            }
            let allowance = grant.as_ref().map_or(64 * 1024, |grant| {
                grant.foreground_bytes.saturating_sub(used)
            });
            let size = remaining.min(64 * 1024).min(allowance) as usize;
            if !observer.has_authority() {
                return Err(std::io::Error::other("source authority lost"));
            }
            let work_reader = Arc::clone(&reader);
            let read_activity = observer.begin_read().await.map_err(std::io::Error::other)?;
            let bytes = plurx_core::media_io::blocking(move || {
                let read_activity = read_activity;
                use std::io::{Read, Seek};
                let mut source = work_reader.source.lock().expect("direct source read");
                if !source.unchanged_in_place() {
                    return Err(std::io::Error::other("source range changed"));
                }
                source.handle.seek(std::io::SeekFrom::Start(offset))?;
                let mut bytes = vec![0; size];
                let n = source.handle.read(&mut bytes)?;
                if !source.unchanged_in_place() {
                    return Err(std::io::Error::other("source range changed"));
                }
                bytes.truncate(n);
                if n > 0 {
                    read_activity.completed();
                }
                Ok::<_, std::io::Error>(bytes)
            })
            .await
            .map_err(std::io::Error::other)??;
            if bytes.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "source range truncated",
                ));
            }
            if grant.is_none() {
                grant = Some(
                    observer
                        .transfer_epoch()
                        .await
                        .map_err(std::io::Error::other)?,
                );
            }
            let count = bytes.len() as u64;
            Ok(Some((
                bytes::Bytes::from(bytes),
                (
                    reader,
                    observer,
                    offset + count,
                    remaining - count,
                    grant,
                    used + count,
                ),
            )))
        },
    );
    Ok(axum::body::Body::from_stream(stream))
}

/// Only callers holding an unreaped producer from producer_spawn may signal
/// this group. Its id cannot have been reused while that child is owned.
pub fn signal_group(
    pid: u32,
    signal: crate::process_control::ProcessSignal,
) -> std::io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        let group = i32::try_from(pid).map_err(std::io::Error::other)?;
        let signal = match signal {
            crate::process_control::ProcessSignal::Suspend => libc::SIGSTOP,
            crate::process_control::ProcessSignal::Resume => libc::SIGCONT,
            crate::process_control::ProcessSignal::Terminate => libc::SIGKILL,
        };
        // SAFETY: the exact unreaped child reserves this fresh group id.
        if unsafe { libc::kill(-group, signal) } == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(error)
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        crate::process_control::signal(pid, signal)
    }
}
pub(crate) async fn stopped_group(pid: Option<u32>) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Some(group) = pid.and_then(|pid| i32::try_from(pid).ok()) else {
            return false;
        };
        if !plurx_core::process::bounded::source_group_quiescent(group, true)
            .await
            .unwrap_or(false)
        {
            return false;
        }
        // Reissue STOP before a second complete group/thread census to close
        // a fork racing the first acknowledgement. D-state stays charged.
        if !signal_group(group as u32, crate::process_control::ProcessSignal::Suspend)
            .unwrap_or(false)
        {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        plurx_core::process::bounded::source_group_quiescent(group, true)
            .await
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        false
    }
}

tokio::task_local! {static FOREGROUND_REQUEST:SourceRequest;}
pub(crate) async fn with_request<T>(
    request: Option<SourceRequest>,
    work: impl std::future::Future<Output = T>,
) -> T {
    match request {
        Some(request) => FOREGROUND_REQUEST.scope(request, work).await,
        None => work.await,
    }
}
pub(crate) fn current_request() -> Option<SourceRequest> {
    FOREGROUND_REQUEST.try_with(Clone::clone).ok()
}

#[cfg(test)]
mod access_roots_tests {
    #[test]
    fn unconfigured_roots_are_reported_with_their_startup_reason() {
        let configured = super::access_roots_fact_from(true, Some("stale"));
        assert_eq!(configured["roots_configured"], true);
        assert!(configured["roots_unconfigured_reason"].is_null());
        let failed = super::access_roots_fact_from(false, Some("reader roots cannot be empty"));
        assert_eq!(failed["roots_configured"], false);
        assert_eq!(
            failed["roots_unconfigured_reason"],
            "reader roots cannot be empty"
        );
        let never = super::access_roots_fact_from(false, None);
        assert_eq!(
            never["roots_unconfigured_reason"],
            "startup has not configured source-access roots in this process"
        );
        // A test binary never runs startup, so the live reading is the degraded one.
        let live = super::access_roots_fact();
        assert_eq!(
            live["roots_configured"],
            plurx_core::process::source_lifetime::daemon_roots_configured()
        );
    }
}

#[test]
fn shared_direct_refresh_tolerates_only_the_same_unexpired_lease() {
    let token = ForegroundSourceToken {
        owner: ForegroundSourceOwner {
            owner_id: "owner".into(),
            lifetime_id: "session".into(),
            session_incarnation: "one".into(),
            producer_attempt: "shared-direct".into(),
            node_id: "node".into(),
            boot_id: "boot".into(),
            file_id: 1,
            source_size: 20,
            source_mtime: 1,
            source_generation: "current".into(),
            policy: ForegroundSourcePolicy::Transfer,
        },
        fence: 3,
        lease_expires_at_ms: 100,
    };
    assert!(refresh_still_owned(&token, Some(&token), 99));
    assert!(!refresh_still_owned(&token, Some(&token), 100));
    assert!(!refresh_still_owned(&token, None, 99));
    let mut changed = token.clone();
    changed.fence += 1;
    assert!(!refresh_still_owned(&token, Some(&changed), 99));
}

#[tokio::test]
async fn shared_direct_outage_parks_reads_until_verified_or_revoked() {
    let (commands, _receiver) = mpsc::unbounded_channel();
    let reads = Arc::new(ReadActivity::default());
    reads.direct_until.store(
        source_fence::unix_ms() + LEASE_MS,
        std::sync::atomic::Ordering::Release,
    );
    let observer = SourceObserver {
        commands,
        reads: reads.clone(),
        foreground_bytes: 1024,
        startup_burst_bytes: 1024,
    };
    reads.verify_direct(true);
    let next = observer.begin_read();
    tokio::pin!(next);
    assert!(futures_util::poll!(&mut next).is_pending());
    assert!(observer.has_authority());
    assert!(observer.try_active_read().is_none());
    reads.verify_direct(false);
    drop(next.await.expect("exact renewal releases the same waiter"));
    reads.verify_direct(true);
    let revoked = observer.begin_read();
    tokio::pin!(revoked);
    assert!(futures_util::poll!(&mut revoked).is_pending());
    reads.authority_lost.cancel();
    assert!(revoked.await.is_err());
    assert!(!observer.has_authority());
}

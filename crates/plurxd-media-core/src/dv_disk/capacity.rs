//! What one conversion tool runs under: a background CPU permit it gives back
//! while a viewer needs the node, and a restart admission it keeps until its
//! process is reaped.
//!
//! A conversion is hours of independent tools, so each tool is admitted on its
//! own and nothing is held between them. A live start is refused while any
//! background permit is held, so a tool that is asked to yield must hand the
//! permit back, and may do so only once its process has stopped:
//!
//! * On Linux the tool's process group is stopped, the stop is verified, and
//!   the permit is dropped (*parked*). When the demand ends the permit is taken
//!   again first and the group continued second.
//! * A stop that is not verified in time, and every platform without the
//!   verification, ends the tool instead. It is reaped, its permit released
//!   with it, and the tool starts over once the node is free.
//! * An upgrade or planned outage waits for every restart admission, which a
//!   parked tool still holds. It therefore ends the tool rather than park it.
//!   A running `ffprobe` is not ended: the drain waits out its own deadline.
//!
//! Work in this process (hashing media, authoring and reading back fitted RPUs)
//! runs on a blocking thread that holds the same claim until it has returned.
//! It checks for a stop between small steps, on every platform. One that is
//! asked to stop while inside a filesystem call gives its CPU permit back at
//! once, because it computes nothing after that call ([`WorkerStop`]); its
//! restart admission stays with it. A hash continues where it stopped; the RPU
//! passes take seconds and start over.
//!
//! A conversion that cannot finish under these rules is *deferred*: its ledger
//! row stays selectable. That is not a failure of the file. Its scratch goes,
//! so the next attempt starts from the source again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use plurx_core::process::bounded::{OriginalWorkKeeper, OriginalWorkUncertainty};
use plurxd_cluster::serving_fence::RestartAdmission;
use tokio_util::sync::CancellationToken;

use crate::admission::TranscodePermit;
use crate::fragment_admission::PRODUCER_POLL;

/// FFmpeg copying one input to one output runs its main, demuxer and muxer
/// threads. It opens no decoder or encoder.
pub(super) const FFMPEG_COPY_THREADS: usize = 3;
/// dovi_tool and mkvmerge have no option that bounds their threads. One is an
/// estimate: complete Linux runs were sampled at one task each.
pub(super) const DOVI_TOOL_THREADS: usize = 1;
pub(super) const MKVMERGE_THREADS: usize = 1;
/// The title scanner only demuxes; it opens no codec.
pub(super) const TITLE_SCANNER_THREADS: usize = 1;
/// In-process hashing and RPU work runs on one blocking thread.
pub(super) const WORKER_THREADS: usize = 1;

/// How long a tool may wait for capacity, and how long it may stay stopped.
pub(super) const MAX_CAPACITY_WAIT: Duration = Duration::from_secs(18 * 60 * 60);
/// How many times one tool or RPU pass may be ended for foreground work and started over.
pub(super) const MAX_TOOL_RESTARTS: usize = 3;
/// How long a stop may stay unverified before the tool is ended instead.
#[cfg(target_os = "linux")]
const PARK_STOP_GRACE: Duration = Duration::from_secs(5);

/// Why a conversion stopped short of a verified replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversionError {
    /// The node could not give it capacity. The file is not at fault and the
    /// conversion may be tried again.
    Deferred(String),
    Failed(String),
}

impl From<String> for ConversionError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

/// Publication and recovery report both alike: their row stays selectable.
impl From<ConversionError> for String {
    fn from(error: ConversionError) -> Self {
        error.to_string()
    }
}

impl From<&str> for ConversionError {
    fn from(reason: &str) -> Self {
        Self::Failed(reason.to_owned())
    }
}

impl std::fmt::Display for ConversionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Deferred(reason) | Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

/// What a running tool must do for other work on this node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolDemand {
    None,
    /// Give the CPU back; the tool may stay resident, stopped.
    Park(&'static str),
    /// Exit and release everything.
    End(&'static str),
}

/// The node capacity conversion tools are admitted against.
#[async_trait::async_trait]
pub trait DvDiskCapacity: Send + Sync {
    /// The restart admission alone, for a bounded `ffprobe`. It reads headers
    /// and the first packets, twice per conversion: too little to refuse a
    /// live start for, which any background permit does.
    async fn try_admit_probe(&self) -> Option<RestartAdmission>;
    /// A background permit for `threads`, clamped to this node's budget.
    async fn try_admit_threads(&self, threads: usize) -> Option<TranscodePermit>;
    async fn demand(&self) -> ToolDemand;
}

/// One tool's claim. As the tool's original-work keeper it lives until the
/// process is reaped.
pub(super) struct ToolAdmission {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    threads: usize,
    permit: Mutex<Permit>,
    // Last: the CPU permit is released before the restart barrier.
    restart: RestartAdmission,
}

enum Permit {
    /// No CPU is charged: a probe, or a stopped tool.
    None,
    Held(TranscodePermit),
    /// The process may have outlived its owner. Its charge is never returned.
    Uncertain,
}

impl ToolAdmission {
    fn permit(&self) -> std::sync::MutexGuard<'_, Permit> {
        self.permit.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Give the CPU back. The caller has verified that the process stopped, or
    /// that the worker thread computes nothing more.
    fn park(&self) -> bool {
        let mut permit = self.permit();
        if !matches!(*permit, Permit::Held(_)) {
            return false;
        }
        *permit = Permit::None;
        true
    }

    #[cfg(target_os = "linux")]
    async fn try_unpark(&self, capacity: &dyn DvDiskCapacity) -> bool {
        let Some(held) = capacity.try_admit_threads(self.threads).await else {
            return false;
        };
        *self.permit() = Permit::Held(held);
        true
    }
}

impl OriginalWorkKeeper for ToolAdmission {
    fn retain_uncertainty(&self, reason: OriginalWorkUncertainty) {
        self.restart.retain_native_cleanup_uncertainty(reason);
        if let Permit::Held(held) = std::mem::replace(&mut *self.permit(), Permit::Uncertain) {
            std::mem::forget(held);
        }
    }
}

/// Wait for a tool's capacity. Nothing is held while waiting but the
/// conversion's own leases, whose loss ends the wait.
pub(super) async fn admit_tool(
    capacity: &dyn DvDiskCapacity,
    program: &str,
    threads: usize,
    loss: &CancellationToken,
) -> Result<Arc<ToolAdmission>, ConversionError> {
    let admitted = async {
        loop {
            if capacity.demand().await == ToolDemand::None {
                if let Some(restart) = capacity.try_admit_probe().await {
                    if let Some(permit) = capacity.try_admit_threads(threads).await {
                        return Arc::new(ToolAdmission {
                            threads,
                            permit: Mutex::new(Permit::Held(permit)),
                            restart,
                        });
                    }
                }
            }
            tokio::time::sleep(PRODUCER_POLL).await;
        }
    };
    tokio::select! {
        biased;
        () = loss.cancelled() => {
            Err(format!("{program} cancelled after conversion lease loss").into())
        }
        admitted = tokio::time::timeout(MAX_CAPACITY_WAIT, admitted) => {
            admitted.map_err(|_| {
                ConversionError::Deferred(format!("{program} waited too long for node capacity"))
            })
        }
    }
}

/// Wait for the admission an `ffprobe` runs under. It takes no CPU permit and
/// does not yield to viewers; only an upgrade or outage keeps it waiting.
pub(super) async fn admit_probe(
    capacity: &dyn DvDiskCapacity,
    role: &str,
    loss: &CancellationToken,
) -> Result<Arc<ToolAdmission>, String> {
    loop {
        if let Some(admission) = try_admit_probe(capacity).await {
            return Ok(admission);
        }
        tokio::select! {
            biased;
            () = loss.cancelled() => {
                return Err(format!("ffprobe for {role} cancelled after conversion lease loss"));
            }
            () = tokio::time::sleep(PRODUCER_POLL) => {}
        }
    }
}

/// The same admission without waiting. A publication that already moved the
/// source must finish or roll back: its probe asks once and then runs anyway,
/// because a refusal would undo a verified replacement.
pub(super) async fn try_admit_probe(capacity: &dyn DvDiskCapacity) -> Option<Arc<ToolAdmission>> {
    let restart = capacity.try_admit_probe().await?;
    Some(Arc::new(ToolAdmission {
        threads: 0,
        permit: Mutex::new(Permit::None),
        restart,
    }))
}

/// Why a running tool has to be ended although nothing is wrong with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Interrupted {
    /// Start it over once the node is free.
    Restart(&'static str),
    /// It has been stopped for as long as a stop may last.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    PauseExhausted,
}

/// Wait until other work wants what a running claim holds.
pub(super) async fn demanded(capacity: &dyn DvDiskCapacity) -> &'static str {
    loop {
        tokio::time::sleep(PRODUCER_POLL).await;
        match capacity.demand().await {
            ToolDemand::None => {}
            ToolDemand::Park(reason) | ToolDemand::End(reason) => return reason,
        }
    }
}

/// Watch the node while a tool runs. Returns only when the tool must end.
#[cfg(not(target_os = "linux"))]
pub(super) async fn yield_to_demand(capacity: &dyn DvDiskCapacity) -> Interrupted {
    Interrupted::Restart(demanded(capacity).await)
}

/// How a worker thread is asked to stop, and whether it may be computing.
///
/// The thread announces that it computes, or stops doing so for a filesystem
/// call, before it looks at the stop. [`Self::halt`] asks first and looks at
/// the announcement second. So a thread that `halt` sees not computing sees
/// the stop before it computes again.
#[derive(Clone)]
pub(super) struct WorkerStop {
    asked: CancellationToken,
    computing: Arc<AtomicBool>,
}

impl WorkerStop {
    pub(super) fn new(asked: CancellationToken) -> Self {
        Self {
            asked,
            computing: Arc::default(),
        }
    }

    pub(super) fn is_asked(&self) -> bool {
        self.asked.is_cancelled()
    }

    /// Go on computing, unless asked to stop. A thread calls this first, and
    /// then at least once per few milliseconds of work.
    pub(super) fn check(&self) -> Result<(), String> {
        self.computing.store(true, Ordering::SeqCst);
        if self.is_asked() {
            return Err("stopped for other work".into());
        }
        Ok(())
    }

    /// Make one filesystem call, which may block for as long as the disk does.
    pub(super) fn filesystem<T>(&self, call: impl FnOnce() -> T) -> Result<T, String> {
        self.check()?;
        self.computing.store(false, Ordering::SeqCst);
        let result = call();
        self.check()?;
        Ok(result)
    }

    /// Ask the thread to stop. Its CPU goes back here if it is in a filesystem
    /// call or has not started, and otherwise when it returns.
    fn halt(&self, claim: &ToolAdmission) {
        self.asked.cancel();
        if !self.computing.load(Ordering::SeqCst) {
            claim.park();
        }
    }
}

/// Await `worker`, whose thread holds `claim` and watches `stop`, and halt it
/// when other work wants the node. A conversion that stops waiting for its
/// worker halts it too.
pub(super) async fn yield_worker<T>(
    capacity: &dyn DvDiskCapacity,
    claim: Arc<ToolAdmission>,
    stop: &WorkerStop,
    worker: impl std::future::Future<Output = T>,
) -> T {
    let halt = HaltOnDrop(stop, claim);
    tokio::pin!(worker);
    tokio::select! {
        biased;
        done = &mut worker => return done,
        _ = demanded(capacity) => drop(halt),
    }
    worker.await
}

struct HaltOnDrop<'a>(&'a WorkerStop, Arc<ToolAdmission>);

impl Drop for HaltOnDrop<'_> {
    fn drop(&mut self) {
        self.0.halt(&self.1);
    }
}

/// Watch the node while a tool runs, parking the tool for foreground demand.
/// `control` has exactly this tool enlisted, for as long as this is polled:
/// with no child enlisted its `Paused` phase would prove nothing. Returns only
/// when the tool must end.
#[cfg(target_os = "linux")]
pub(super) async fn yield_to_demand(
    capacity: &dyn DvDiskCapacity,
    program: &str,
    admission: &ToolAdmission,
    control: &plurx_core::process::bounded::SourcePauseController,
) -> Interrupted {
    use plurx_core::process::bounded::SourcePausePhase;

    /// The group's own monitor verifies a stop on this scale.
    const STOP_POLL: Duration = Duration::from_millis(50);

    loop {
        tokio::time::sleep(PRODUCER_POLL).await;
        let reason = match capacity.demand().await {
            ToolDemand::None => continue,
            ToolDemand::End(reason) => return Interrupted::Restart(reason),
            ToolDemand::Park(reason) => reason,
        };
        let asked = tokio::time::Instant::now();
        let revision = control.request_pause();
        loop {
            let seen = control.observation();
            if seen.revision == revision && seen.phase == SourcePausePhase::Paused {
                break;
            }
            if asked.elapsed() >= PARK_STOP_GRACE {
                return Interrupted::Restart("a stop that could not be verified");
            }
            tokio::time::sleep(STOP_POLL).await;
        }
        if !admission.park() {
            return Interrupted::Restart(reason);
        }
        tracing::info!(program, reason, "Dolby Vision conversion tool parked");
        loop {
            if control.pause_budget_exhausted() {
                return Interrupted::PauseExhausted;
            }
            match capacity.demand().await {
                ToolDemand::End(reason) => return Interrupted::Restart(reason),
                ToolDemand::Park(_) => {}
                ToolDemand::None => {
                    if admission.try_unpark(capacity).await {
                        break;
                    }
                }
            }
            tokio::time::sleep(PRODUCER_POLL).await;
        }
        // The permit is held again: only now may the group continue.
        if !control.resume(revision) {
            return Interrupted::Restart(reason);
        }
        tracing::info!(
            program,
            parked_ms = asked.elapsed().as_millis(),
            "Dolby Vision conversion tool resumed"
        );
    }
}

#[cfg(test)]
#[path = "capacity_tests.rs"]
mod tests;

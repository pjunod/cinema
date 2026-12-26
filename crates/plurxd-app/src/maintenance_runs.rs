//! What each Settings › Maintenance job last did, and running one now.
//!
//! Every job here already kept a stamp (`jobs.last_*`), which is the
//! scheduler's clock and nothing more: it says when a run started, not whether
//! it finished or what it found. The Maintenance page's Status column needs
//! both, so each job also writes a [`JobRun`] record when it starts and again
//! when it ends. Scheduled runs and Run now go through the same job bodies
//! below, so the two can never disagree about what a run does or records.
//!
//! Records are settings rows, replicated like the stamps they sit beside: a
//! cluster-wide job is reported from whichever voter ran it, and the
//! transcode-cleanup record is node-local (`.node.<id>`), because a cache is a
//! fact about the node that holds it.
use super::*;
use plurx_core::scan::ReprobeReport;

/// The jobs the Maintenance page reports on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceJob {
    ProbeRetry,
    ArtworkRetry,
    TranscodeCleanup,
    ScanOnStartup,
    CacheProduce,
}

impl MaintenanceJob {
    pub const ALL: [Self; 5] = [
        Self::ProbeRetry,
        Self::ArtworkRetry,
        Self::TranscodeCleanup,
        Self::ScanOnStartup,
        Self::CacheProduce,
    ];

    /// The route spelling, `/maintenance/jobs/{job}/run`.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|job| job.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ProbeRetry => "probe_retry",
            Self::ArtworkRetry => "artwork_retry",
            Self::TranscodeCleanup => "transcode_cleanup",
            Self::ScanOnStartup => "scan_on_startup",
            Self::CacheProduce => "cache_produce",
        }
    }

    /// The three timed housekeeping jobs have Run now. The startup scan is a
    /// switch about boot, and preparing titles ahead is queue work whose
    /// place to watch and steer is Activity.
    pub fn runnable(self) -> bool {
        matches!(
            self,
            Self::ProbeRetry | Self::ArtworkRetry | Self::TranscodeCleanup
        )
    }

    fn base_key(self) -> &'static str {
        match self {
            Self::ProbeRetry => keys::JOB_RUN_PROBE_RETRY,
            Self::ArtworkRetry => keys::JOB_RUN_ARTWORK_RETRY,
            Self::TranscodeCleanup => keys::JOB_RUN_TRANSCODE_CLEANUP,
            Self::ScanOnStartup => keys::JOB_RUN_SCAN_ON_STARTUP,
            Self::CacheProduce => keys::JOB_RUN_CACHE_PRODUCE,
        }
    }

    fn node_local(self) -> bool {
        matches!(self, Self::TranscodeCleanup)
    }

    /// The cluster lease a cluster-wide run holds while it runs. A record
    /// another node left open is live only while this lease is.
    fn lease_resource(self) -> Option<&'static str> {
        match self {
            Self::ProbeRetry => Some("repair:probe"),
            Self::ArtworkRetry => Some("provider:artwork"),
            Self::CacheProduce => Some("candidate:pretranscode"),
            Self::TranscodeCleanup | Self::ScanOnStartup => None,
        }
    }
}

/// Holds a job in [`JobManager::maintenance_running`] until dropped, however
/// the run ends.
pub struct RunningMark {
    running: Arc<std::sync::Mutex<HashSet<MaintenanceJob>>>,
    job: MaintenanceJob,
}

impl Drop for RunningMark {
    fn drop(&mut self) {
        if let Ok(mut running) = self.running.lock() {
            running.remove(&self.job);
        }
    }
}

/// Why a run started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTrigger {
    Scheduled,
    /// Run now, from Settings › Maintenance.
    Manual,
    Startup,
}

/// What a finished run found, per job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunResult {
    ProbeRetry {
        attempted: usize,
        repaired: usize,
        still_failing: usize,
    },
    ArtworkRetry {
        repaired: usize,
    },
    TranscodeCleanup {
        /// Unfinished leftovers and complete entries evicted.
        removed: usize,
        bytes_freed: i64,
        /// Another sweep on this node was already running and did the work;
        /// this run found nothing of its own to do.
        coalesced: bool,
    },
    ScanOnStartup {
        libraries: usize,
    },
    CacheProduce {
        enqueued: u64,
        skipped: u64,
    },
}

/// One run of one job. `finished_at` is `None` while it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRun {
    pub started_at: i64,
    #[serde(default)]
    pub finished_at: Option<i64>,
    pub trigger: RunTrigger,
    pub node_id: String,
    #[serde(default)]
    pub result: Option<RunResult>,
    #[serde(default)]
    pub error: Option<String>,
}

impl JobRun {
    fn finish(mut self, outcome: Result<RunResult, String>) -> Self {
        self.finished_at = Some(now());
        match outcome {
            Ok(result) => self.result = Some(result),
            Err(error) => self.error = Some(error),
        }
        self
    }
}

/// The last run of every Maintenance job, `None` where it never ran.
#[derive(Clone, Debug, Default, Serialize)]
pub struct MaintenanceRuns {
    pub probe_retry: Option<JobRun>,
    pub artwork_retry: Option<JobRun>,
    pub transcode_cleanup: Option<JobRun>,
    pub scan_on_startup: Option<JobRun>,
    pub cache_produce: Option<JobRun>,
}

/// Why Run now did not start a job.
#[derive(Debug)]
pub enum RunNowError {
    /// The job has no Run now.
    NotRunnable,
    /// This node is not a committed voter, so it may not take the
    /// cluster-wide lease the job runs under.
    NotEligible,
    /// The job is already running, here or on another node.
    Busy {
        owner_node_id: String,
    },
    Store(StoreError),
}

impl From<StoreError> for RunNowError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Where a record is written: through a held lease's fenced publisher for a
/// cluster-wide job, or straight to the store for node-local and unleased
/// ones.
enum RunWriter<'a, 'p> {
    Leased(&'a PublicationStore<'p>),
    Direct,
}

impl JobManager {
    fn run_key(&self, job: MaintenanceJob) -> String {
        if job.node_local() {
            self.local_job_key(job.base_key())
        } else {
            job.base_key().to_owned()
        }
    }

    async fn read_run(&self, job: MaintenanceJob) -> Option<JobRun> {
        let raw = self
            .store
            .get_setting(&self.run_key(job))
            .await
            .ok()
            .flatten()?;
        serde_json::from_str(&raw).ok()
    }

    async fn write_run(&self, job: MaintenanceJob, run: &JobRun, writer: RunWriter<'_, '_>) {
        let key = self.run_key(job);
        let Ok(value) = serde_json::to_string(run) else {
            return;
        };
        let written = match writer {
            RunWriter::Leased(publisher) => publisher.put_setting(&key, &value).await,
            RunWriter::Direct => self.store.put_setting(&key, &value).await,
        };
        if let Err(error) = written {
            tracing::warn!(%error, key, "recording a maintenance job run failed");
        }
    }

    /// Mark `job` as running in this process, or `None` when it already is.
    pub fn mark_running(&self, job: MaintenanceJob) -> Option<RunningMark> {
        let mut running = self.maintenance_running.lock().ok()?;
        running.insert(job).then(|| RunningMark {
            running: Arc::clone(&self.maintenance_running),
            job,
        })
    }

    fn is_running_here(&self, job: MaintenanceJob) -> bool {
        self.maintenance_running
            .lock()
            .is_ok_and(|running| running.contains(&job))
    }

    /// Write a run's final record, unless the stored record is no longer
    /// this run's: another node took the job over, or a later run began.
    /// Written straight to the store, because the run's own lease may be the
    /// thing that was lost, and a fenced write would then leave "Running".
    pub async fn finish_run(&self, job: MaintenanceJob, finished: &JobRun) {
        if let Some(current) = self.read_run(job).await {
            if current.node_id != finished.node_id || current.started_at != finished.started_at {
                tracing::debug!(
                    job = job.name(),
                    "a newer run owns the record; not overwriting it"
                );
                return;
            }
        }
        self.write_run(job, finished, RunWriter::Direct).await;
    }

    /// A record still open that nothing is running any more reads as
    /// interrupted. This node's own open record is live only while this
    /// process runs the job; another node's only while its lease is live.
    /// Nothing is written: the record is closed for good by the owner's next
    /// startup or the job's next run.
    async fn settle_open_run(&self, job: MaintenanceJob, run: JobRun) -> JobRun {
        if run.finished_at.is_some() {
            return run;
        }
        let live = if run.node_id == self.coordinator.node_id() {
            self.is_running_here(job)
        } else {
            match job.lease_resource() {
                Some(resource) => matches!(
                    self.store.lease_expiry_hint(resource).await,
                    Ok(Some(expires_at_ms)) if expires_at_ms > crate::media_sessions::unix_ms()
                ),
                None => false,
            }
        };
        if live {
            run
        } else {
            run.finish(Err(
                "Interrupted: the node running it stopped before it finished".to_owned(),
            ))
        }
    }

    pub(super) fn begin_run(&self, trigger: RunTrigger) -> JobRun {
        JobRun {
            started_at: now(),
            finished_at: None,
            trigger,
            node_id: self.coordinator.node_id().to_owned(),
            result: None,
            error: None,
        }
    }

    /// Every job's last run, for `GET /maintenance`.
    pub async fn maintenance_runs(&self) -> MaintenanceRuns {
        let mut runs = MaintenanceRuns::default();
        for job in MaintenanceJob::ALL {
            let run = match self.read_run(job).await {
                Some(run) => Some(self.settle_open_run(job, run).await),
                None => None,
            };
            *match job {
                MaintenanceJob::ProbeRetry => &mut runs.probe_retry,
                MaintenanceJob::ArtworkRetry => &mut runs.artwork_retry,
                MaintenanceJob::TranscodeCleanup => &mut runs.transcode_cleanup,
                MaintenanceJob::ScanOnStartup => &mut runs.scan_on_startup,
                MaintenanceJob::CacheProduce => &mut runs.cache_produce,
            } = run;
        }
        runs
    }

    /// Close the runs this node left open when its last process stopped.
    ///
    /// Called once at startup, before the scheduler dispatches anything, so
    /// no run of this process can be mistaken for one of the last. Without
    /// it a crash mid-run would leave the page saying "Running" until the
    /// job next ran, which for a daily job is a day of a false statement.
    pub async fn close_interrupted_runs(&self) {
        let node = self.coordinator.node_id().to_owned();
        for job in MaintenanceJob::ALL {
            let Some(run) = self.read_run(job).await else {
                continue;
            };
            // A Run now this process already started is not the last
            // process's leftover.
            if run.finished_at.is_some() || run.node_id != node || self.is_running_here(job) {
                continue;
            }
            let closed = run.finish(Err(
                "Interrupted: the server stopped before this run finished".to_owned(),
            ));
            self.write_run(job, &closed, RunWriter::Direct).await;
        }
    }

    /// Run now. The cluster-wide lease is claimed before answering, so a
    /// refusal (another node is running it, this node may not) is the answer
    /// rather than a run that silently does nothing; the work itself then
    /// runs on its own task and the page follows its record.
    pub async fn run_maintenance_job_now(
        self: &Arc<Self>,
        job: MaintenanceJob,
        transcode: Arc<TranscodeManager>,
    ) -> Result<JobRun, RunNowError> {
        match job {
            MaintenanceJob::ProbeRetry => {
                let lease = self.claim_run_now_lease("repair:probe").await?;
                let run = self.begin_run(RunTrigger::Manual);
                let state = Arc::clone(self);
                let started = run.clone();
                tokio::spawn(async move {
                    if let Err(error) = state.run_probe_retry(lease, started).await {
                        tracing::warn!(%error, "manual re-probe failed");
                    }
                });
                Ok(run)
            }
            MaintenanceJob::ArtworkRetry => {
                if self.retrying_artwork.swap(true, Ordering::Relaxed) {
                    return Err(RunNowError::Busy {
                        owner_node_id: self.coordinator.node_id().to_owned(),
                    });
                }
                let guard = ArtworkRetryGuard(Arc::clone(self));
                let lease = self.claim_run_now_lease("provider:artwork").await?;
                let run = self.begin_run(RunTrigger::Manual);
                let state = Arc::clone(self);
                let started = run.clone();
                tokio::spawn(async move { state.run_artwork_retry(lease, guard, started).await });
                Ok(run)
            }
            MaintenanceJob::TranscodeCleanup => {
                let running = self.mark_running(job).ok_or_else(|| RunNowError::Busy {
                    owner_node_id: self.coordinator.node_id().to_owned(),
                })?;
                let run = self.begin_run(RunTrigger::Manual);
                let state = Arc::clone(self);
                let started = run.clone();
                tokio::spawn(async move {
                    state
                        .run_transcode_cleanup(&transcode, started, running)
                        .await
                });
                Ok(run)
            }
            MaintenanceJob::ScanOnStartup | MaintenanceJob::CacheProduce => {
                Err(RunNowError::NotRunnable)
            }
        }
    }

    async fn claim_run_now_lease(&self, resource: &str) -> Result<ActiveJobLease, RunNowError> {
        match self.claim_job(resource.to_owned()).await? {
            crate::job_lease::ClusterJobClaim::Acquired(lease) => Ok(lease),
            crate::job_lease::ClusterJobClaim::NotEligible => Err(RunNowError::NotEligible),
            crate::job_lease::ClusterJobClaim::Held { owner_node_id } => {
                Err(RunNowError::Busy { owner_node_id })
            }
        }
    }

    /// Re-probe files whose media details were never read, under a held
    /// `repair:probe` lease. Scheduled and Run now both land here.
    pub(super) async fn run_probe_retry(
        &self,
        lease: ActiveJobLease,
        run: JobRun,
    ) -> Result<(), StoreError> {
        let _running = self.mark_running(MaintenanceJob::ProbeRetry);
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());
        self.stamp(keys::JOB_LAST_PROBE_RETRY, &publisher).await;
        self.write_run(
            MaintenanceJob::ProbeRetry,
            &run,
            RunWriter::Leased(&publisher),
        )
        .await;
        let result: Result<ReprobeReport, StoreError> = tokio::select! {
            result = async {
                let files = self.store.files_missing_probe(None).await?;
                if files.is_empty() {
                    return Ok(ReprobeReport::default());
                }
                let report = scan::reprobe_files_with_publication(&publisher, &files).await?;
                tracing::info!(
                    attempted = report.attempted,
                    repaired = report.repaired,
                    still_failing = report.still_failing,
                    "re-probe finished"
                );
                Ok(report)
            } => result,
            () = lost.cancelled() => Err(StoreError::Task(
                "cluster probe-repair lease was lost".to_owned(),
            )),
        };
        let finished = run.finish(
            result
                .as_ref()
                .map(|report| RunResult::ProbeRetry {
                    attempted: report.attempted,
                    repaired: report.repaired,
                    still_failing: report.still_failing,
                })
                .map_err(ToString::to_string),
        );
        self.finish_run(MaintenanceJob::ProbeRetry, &finished).await;
        drop(publisher);
        let _ = lease.release().await;
        result.map(|_| ())
    }

    /// One bounded artwork-retry batch under a held `provider:artwork` lease.
    /// `guard` keeps [`JobManager::retrying_artwork`] set until it ends. Title
    /// logos follow, once the lease and the run are both finished.
    pub(super) async fn run_artwork_retry(
        self: Arc<Self>,
        lease: ActiveJobLease,
        guard: ArtworkRetryGuard,
        run: JobRun,
    ) {
        let running = self.mark_running(MaintenanceJob::ArtworkRetry);
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());
        self.stamp(keys::JOB_LAST_ARTWORK_RETRY, &publisher).await;
        self.write_run(
            MaintenanceJob::ArtworkRetry,
            &run,
            RunWriter::Leased(&publisher),
        )
        .await;
        let result = tokio::select! {
            result = self.sweep_artwork_with_publication(
                keys::ARTWORK_RETRY_BACKOFF_SECS,
                &publisher,
            ) => result,
            () = lost.cancelled() => Err(StoreError::Task(
                "cluster artwork lease was lost".to_owned(),
            )),
        };
        let outcome = match &result {
            Ok(report) => {
                tracing::debug!(
                    repaired = report.repaired,
                    "cluster artwork retry publication complete"
                );
                Ok(RunResult::ArtworkRetry {
                    repaired: report.repaired,
                })
            }
            Err(error) => {
                tracing::warn!(error = %error, "artwork retry sweep failed");
                Err(error.to_string())
            }
        };
        let finished = run.finish(outcome);
        self.finish_run(MaintenanceJob::ArtworkRetry, &finished)
            .await;
        drop(publisher);
        let _ = lease.release().await;
        drop((running, guard));
        self.title_logo_pass().await;
    }

    /// Sweep this node's playback cache: crash leftovers first, then the
    /// oldest unused entries over the disk budget.
    ///
    /// Startup clears proven previous-process scratch under the daemon lock
    /// before admission; retirement alone owns live-process paths. The cache
    /// is swept here as well as before each producer run, and the redundancy
    /// is the point: production and eviction are different settings, and a
    /// server whose producer was turned off after filling the cache still has
    /// to be able to get its disk back.
    ///
    /// `_running` is this node's claim on the job: a scheduled tick and Run
    /// now never sweep at once, so neither replaces the other's record.
    pub(super) async fn run_transcode_cleanup(
        &self,
        transcode: &TranscodeManager,
        run: JobRun,
        _running: RunningMark,
    ) {
        self.stamp_local(keys::JOB_LAST_TRANSCODE_CLEANUP).await;
        self.write_run(MaintenanceJob::TranscodeCleanup, &run, RunWriter::Direct)
            .await;
        let outcome = match transcode.cache_location() {
            Some((root, node)) => {
                let swept = crate::cachekeep::sweep_with_readers(
                    &self.store,
                    root,
                    node,
                    transcode.cache_readers(),
                    now(),
                )
                .await;
                Ok(RunResult::TranscodeCleanup {
                    removed: swept.stale + swept.evicted,
                    bytes_freed: swept.bytes_freed,
                    coalesced: swept.coalesced,
                })
            }
            None => Err("This node has no playback cache directory".to_owned()),
        };
        let finished = run.finish(outcome);
        self.finish_run(MaintenanceJob::TranscodeCleanup, &finished)
            .await;
    }

    /// The startup scan's record: how many libraries it queued.
    pub(super) async fn record_startup_scan(&self, run: JobRun, libraries: usize) {
        let finished = run.finish(Ok(RunResult::ScanOnStartup { libraries }));
        self.write_run(MaintenanceJob::ScanOnStartup, &finished, RunWriter::Direct)
            .await;
    }

    /// The prepare-ahead pass's record: its start through the candidate
    /// lease, its end through [`Self::finish_run`].
    pub(super) async fn record_cache_produce(
        &self,
        run: &JobRun,
        publisher: &PublicationStore<'_>,
        outcome: Option<Result<RunResult, String>>,
    ) {
        match outcome {
            None => {
                self.write_run(
                    MaintenanceJob::CacheProduce,
                    run,
                    RunWriter::Leased(publisher),
                )
                .await;
            }
            Some(outcome) => {
                let finished = run.clone().finish(outcome);
                self.finish_run(MaintenanceJob::CacheProduce, &finished)
                    .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip_and_tolerate_missing_fields() {
        let run = JobRun {
            started_at: 10,
            finished_at: Some(12),
            trigger: RunTrigger::Manual,
            node_id: "atlas".into(),
            result: Some(RunResult::TranscodeCleanup {
                removed: 3,
                bytes_freed: 1_400,
                coalesced: false,
            }),
            error: None,
        };
        let text = serde_json::to_string(&run).expect("serialize");
        assert!(text.contains(r#""kind":"transcode_cleanup""#), "{text}");
        assert_eq!(serde_json::from_str::<JobRun>(&text).expect("parse"), run);
        let running: JobRun =
            serde_json::from_str(r#"{"started_at":5,"trigger":"scheduled","node_id":"n"}"#)
                .expect("a running record has no end, result or error");
        assert_eq!(running.finished_at, None);
    }

    #[test]
    fn only_the_three_timed_jobs_have_run_now() {
        let runnable: Vec<_> = MaintenanceJob::ALL
            .into_iter()
            .filter(|job| job.runnable())
            .map(MaintenanceJob::name)
            .collect();
        assert_eq!(
            runnable,
            ["probe_retry", "artwork_retry", "transcode_cleanup"]
        );
        for job in MaintenanceJob::ALL {
            assert_eq!(MaintenanceJob::parse(job.name()), Some(job));
        }
        assert_eq!(MaintenanceJob::parse("vod_index"), None);
    }
}

//! The scan check of a source whose stored probe does not name its scan type.
//!
//! A start waits for the verdict only until its own deadline, but the check
//! belongs to the file revision, not to that start: it runs to its own bound
//! and stores what it found. Starts for the same revision wait on the one
//! check, so a source slower than a start's deadline is ready for a retry
//! instead of being read from the beginning by each of them.
use super::*;
use tokio::sync::watch;

/// This source's facts were not known by the deadline; asking again can answer.
#[derive(Clone)]
pub(super) struct SourceFactsPending;

/// `Ok(None)` is a check that ran and could not vouch for the source.
pub(super) type SourceScanVerdict = Result<Option<DecodeFacts>, SourceFactsPending>;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct SourceScanKey {
    file_id: i64,
    object_version: String,
    catalog_digest: String,
}

impl SourceScanKey {
    pub(super) fn new(
        file: &plurx_core::domain::MediaFile,
        source: &crate::fragment_index_cluster::SourceFence,
        catalog: &DecodeCatalogMetadata,
    ) -> Self {
        Self {
            file_id: file.id,
            object_version: source.object_version().to_owned(),
            catalog_digest: catalog.digest().to_owned(),
        }
    }
}

type RunningScans = HashMap<SourceScanKey, watch::Receiver<Option<SourceScanVerdict>>>;

/// The checks running now, at most one per source revision. A finished check
/// leaves: its verdict is in the store and the decode-fact cache by then.
pub(super) struct SourceScans {
    running: Arc<std::sync::Mutex<RunningScans>>,
    /// How long one check may take, whoever waits for it.
    pub(super) budget: Duration,
}

impl Default for SourceScans {
    fn default() -> Self {
        Self {
            running: Arc::default(),
            budget: DECODE_PLAN_PROBE_BUDGET,
        }
    }
}

impl SourceScans {
    pub(super) fn running(&self, key: &SourceScanKey) -> Option<RunningSourceScan> {
        lock(&self.running).get(key).cloned().map(RunningSourceScan)
    }

    /// Start `check` in a task of its own, or join the one another start
    /// began for this revision meanwhile. `check` must bound itself.
    pub(super) fn start(
        &self,
        key: SourceScanKey,
        check: impl std::future::Future<Output = SourceScanVerdict> + Send + 'static,
    ) -> RunningSourceScan {
        let mut running = lock(&self.running);
        if let Some(verdict) = running.get(&key) {
            return RunningSourceScan(verdict.clone());
        }
        let (publish, verdict) = watch::channel(None);
        running.insert(key.clone(), verdict.clone());
        let registration = Registration {
            running: Arc::clone(&self.running),
            key,
        };
        // A runtime that is shutting down drops the task inside `spawn`, and
        // its registration takes this lock.
        drop(running);
        tokio::spawn(async move {
            // Leaves the map even if the check panics, so a later start can
            // begin another.
            let _registration = registration;
            publish.send_replace(Some(check.await));
        });
        RunningSourceScan(verdict)
    }
}

pub(super) struct RunningSourceScan(watch::Receiver<Option<SourceScanVerdict>>);

impl RunningSourceScan {
    /// The verdict, if it arrives by `deadline`. Giving up leaves the check
    /// running.
    pub(super) async fn verdict_by(mut self, deadline: tokio::time::Instant) -> SourceScanVerdict {
        match tokio::time::timeout_at(deadline, self.0.wait_for(Option::is_some)).await {
            Ok(Ok(verdict)) => verdict.clone().unwrap_or(Err(SourceFactsPending)),
            Ok(Err(_)) | Err(_) => Err(SourceFactsPending),
        }
    }
}

struct Registration {
    running: Arc<std::sync::Mutex<RunningScans>>,
    key: SourceScanKey,
}

impl Drop for Registration {
    fn drop(&mut self) {
        lock(&self.running).remove(&self.key);
    }
}

fn lock(running: &std::sync::Mutex<RunningScans>) -> std::sync::MutexGuard<'_, RunningScans> {
    running
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Everything one check needs, owned, so it can outlive the start that began it.
pub(super) struct SourceScan {
    pub(super) decode_facts: Arc<crate::decode_facts::DecodeFactCache>,
    pub(super) store: Arc<dyn Store>,
    pub(super) probe: crate::decode_facts::DecodeProbeIdentity,
    pub(super) fact_source: crate::decode_facts::DecodeFactSource,
    pub(super) source: crate::fragment_index_cluster::SourceFence,
    pub(super) catalog: DecodeCatalogMetadata,
    pub(super) file_id: i64,
    pub(super) size: i64,
    pub(super) mtime: i64,
}

impl SourceScan {
    pub(super) async fn run(self, budget: Duration) -> SourceScanVerdict {
        let collected = match self
            .decode_facts
            .get_or_probe(
                &self.probe,
                self.fact_source,
                Some(&self.catalog),
                crate::decode_facts::ProbeStreamSelection::LegacyVideoOrdinal(0),
                budget,
                None,
            )
            .await
        {
            Ok(collected) => collected,
            Err(crate::decode_facts::DecodeFactError::Deadline) => return Err(SourceFactsPending),
            Err(_) => return Ok(None),
        };
        if !self.source.unchanged().await {
            return Ok(None);
        }
        // Persist the verdict for this source revision, so the next plan reads
        // it from stored facts instead of probing the source again.
        if let Some(evidence) = collected.hevc_scan_evidence() {
            // Best effort: an unpersisted verdict is probed again next time.
            crate::store_result::observe(
                crate::store_result::Operation::MergeProbeHevcScan,
                crate::store_result::Discard::BestEffort,
                self.store
                    .merge_file_probe_hevc_scan(
                        self.file_id,
                        self.size,
                        self.mtime,
                        &evidence.to_string(),
                    )
                    .await,
            );
        }
        Ok(Some(collected))
    }
}

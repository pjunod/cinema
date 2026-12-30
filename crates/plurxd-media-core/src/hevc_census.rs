//! Measure, once per source revision, whether an HEVC file's in-band parameter
//! sets agree with its sample entry, and remember the answer in its probe.
//!
//! [`plurx_core::transcode::hevc_census`] explains why the copy path needs the
//! answer and owns its stored shape. This half opens the media: a handful of
//! single-keyframe copies spread over the film, run concurrently under one
//! budget, then grafted onto the stored probe so every node and every later
//! copy decides from the same record.
//!
//! Index workers resolve this prerequisite only after admission. Foreground
//! copy can still resolve it when playback races analysis. Both store the
//! verdict against the same catalog revision. Measured on the NAS-mounted
//! library: seven samples of a cold 2160p film cost about a second.
//!
//! A run with any failed or overrun sample is incomplete and can only record
//! a disagreement it actually saw. What it records otherwise depends on why
//! it is incomplete ([`SampleFailure`]):
//!
//! - **The revision's bytes.** Every sample ran to an exit and some gave no
//!   comparable keyframe. That is a property of the revision, so the run
//!   records [`hevc_census::Verdict::Inconclusive`] against it. The record
//!   answers every later copy start, which keeps the historical decision; a
//!   start waits on the census at most once per source revision. Background
//!   index work measures it again on its own turns, at most
//!   [`hevc_census::INDEX_ATTEMPTS`] times counted in the record, in case a
//!   failure was the moment's after all.
//! - **The moment.** A sample overran its bound, a start's run budget ran
//!   out, or the held read failed: the run says nothing about the revision,
//!   so nothing durable is written and no recorded attempt is charged. Index
//!   work measures it again on a later claim, which the claim's own charged
//!   attempt limit bounds. A start
//!   remembers it in this process ([`TRANSIENT_AT_START`]), so later starts
//!   do not wait on it again; the next process's first start measures it.
//!   A held read refused at its ceiling or failed by the storage is the
//!   revision's, not the moment's: the same reads fail the same way.
//!
//! No clock decides when a revision is tried again. A replaced file is a new
//! revision and is measured afresh. Nothing is recorded for a run cancelled
//! with its start, one whose source changed while it was read, or a start
//! whose source is not there as the scanned revision: the copy it decides
//! cannot read it either, and an absent mount says nothing about the
//! revision.
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Seek;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::fmp4::SampledParameterSets;
use plurx_core::store::Store;
use plurx_core::transcode::hevc_census::{self, Census};

/// One keyframe copy. A cold NAS seek plus one 4K keyframe is well under a
/// second; this is the ceiling for a stalled mount.
const SAMPLE_WALL_TIME: Duration = Duration::from_secs(5);
/// Every sample of a run a copy start waits on: concurrently for playback,
/// in turn for a Source start. A start waits on this at most once per source
/// revision. Index work, which nobody waits on, has no run budget: each
/// sample keeps its own bound, and the claim's cancellation ends the run.
const CENSUS_BUDGET: Duration = Duration::from_secs(6);
/// One keyframe of the largest source plus its moov.
const SAMPLE_MAX_BYTES: usize = 64 * 1024 * 1024;

/// One census per file at a time: concurrent requests for the same title wait
/// for the first and then read its record.
static IN_FLIGHT: LazyLock<Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// A source revision as the census record fences it: file id, size, mtime.
type RevisionKey = (i64, i64, i64);

/// Source revisions (file id, size, mtime) whose start census in this process
/// was stopped by the moment rather than answered by the bytes. A copy start
/// does not wait on the census for them again; index work, which nobody
/// waits on, still measures them, and the next process starts empty. A
/// revision is never removed: a replaced file has a new key, and a recorded
/// verdict answers before this set is consulted.
static TRANSIENT_AT_START: LazyLock<Mutex<HashSet<RevisionKey>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn revision_key(file: &MediaFile) -> RevisionKey {
    (file.id, file.size, file.mtime)
}

fn transient_at_start(file: &MediaFile) -> bool {
    TRANSIENT_AT_START
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .contains(&revision_key(file))
}

fn note_transient_at_start(file: &MediaFile, reason: &str) {
    tracing::info!(
        file_id = file.id,
        reason,
        "HEVC parameter-set census stopped by the moment; later starts in this process keep the stored decision"
    );
    TRANSIENT_AT_START
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(revision_key(file));
}

/// Why one sample gave no observation.
#[derive(Debug)]
enum SampleFailure {
    /// The sample ran to an exit and the revision's bytes gave no comparable
    /// keyframe: ffmpeg failed on them, the output was cut at the ceiling, or
    /// the fragment could not be compared. Measuring it again reads the same
    /// bytes.
    Revision(String),
    /// The sample never ran to an answer: it could not start, overran its
    /// bound, was aborted with its run, or read through a held read that was
    /// stopped (a revoked budget, a spent pause, a lost authority).
    Moment(String),
}

impl SampleFailure {
    /// The failure as logged: its class and what the child said.
    fn describe(&self) -> String {
        match self {
            Self::Revision(reason) => format!("revision: {reason}"),
            Self::Moment(reason) => format!("moment: {reason}"),
        }
    }
}

/// A finished census run: its record, and whether what kept it from
/// concluding was the moment rather than the revision.
#[derive(Debug)]
struct Run {
    census: Census,
    transient: bool,
}

impl Run {
    /// Whether the record says something about the revision worth keeping:
    /// a conclusion, or a failure its bytes would repeat.
    fn durable(&self) -> bool {
        self.census.is_conclusive() || !self.transient
    }
}

/// The file's stored probe, with its HEVC parameter-set census recorded first
/// when it has none for this revision.
///
/// Every copy path reads its probe through this before building a
/// [`plurx_core::transcode::CopyVideoOptions`], so the decision that keeps or
/// deletes the in-band parameter sets is made from the same record wherever
/// the copy runs. A store error reading the probe is returned; everything
/// about the census itself is best-effort and falls back to the stored probe.
pub async fn probe_json_for_copy(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Option<String>, StoreError> {
    let probe_json = store.get_file_probe_json(file.id).await?;
    probe_json_for_copy_from(store, file, probe_json).await
}

/// [`probe_json_for_copy`] for a caller that already holds the stored probe
/// (a rolling start reads it with the file and its settings in one
/// statement). The store is touched only when the census must be measured.
pub async fn probe_json_for_copy_from(
    store: &dyn Store,
    file: &MediaFile,
    probe_json: Option<String>,
) -> Result<Option<String>, StoreError> {
    if !hevc_census::needs_census(file, probe_json.as_deref()) || transient_at_start(file) {
        return Ok(probe_json);
    }
    let lock = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(in_flight.entry(file.id).or_default())
    };
    let measuring = lock.lock().await;
    let answer = measure_and_record(store, file).await;
    drop(measuring);
    // Nobody else waits on this file's lock: forget it, so the map holds only
    // files being measured rather than every HEVC title ever played.
    forget_census_lock(file.id, &lock);
    answer
}

/// The detail of the `vod_index_pending` refusal a start gives instead of
/// waiting for the census. The rolling start that takes over measures the
/// revision once its first playlist is out.
pub(crate) const UNMEASURED_AT_START: &str =
    "the source's HEVC parameter sets are not measured yet; no index exists to wait for";

/// Whether a start goes ahead without a census of this revision: it has no
/// record, and this node holds no index whose recipe the record would name.
///
/// Index work measures before it builds, so an index without a record means
/// the record was lost; that start measures, to find the index again.
pub async fn starts_unmeasured(
    store: &dyn Store,
    file: &MediaFile,
    probe_json: Option<&str>,
) -> Result<bool, StoreError> {
    if !hevc_census::needs_census(file, probe_json) || transient_at_start(file) {
        return Ok(false);
    }
    Ok(!store
        .holds_fragment_index_for_source(file.id, file.size, file.mtime)
        .await?)
}

/// The stored probe for a playback decision. Only the index lookup reads the
/// census there, so it is measured only when an index is held.
pub async fn probe_json_for_decision(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Option<String>, StoreError> {
    let probe_json = store.get_file_probe_json(file.id).await?;
    if starts_unmeasured(store, file, probe_json.as_deref()).await? {
        return Ok(probe_json);
    }
    probe_json_for_copy_from(store, file, probe_json).await
}

/// Record the census of a revision nobody is waiting on: behind a start that
/// went ahead without it, or before background work that copies the opening.
/// One sample at a time, as background work, so it does not compete with the
/// copy a viewer is watching. Answers whether the revision has a record now.
///
/// A run the moment stopped records and remembers nothing: no start waited on
/// it, and the next one behind a start measures again.
pub(crate) async fn record_in_background(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<bool, StoreError> {
    let probe = store.get_file_probe_json(file.id).await?;
    if !hevc_census::needs_census(file, probe.as_deref()) {
        return Ok(true);
    }
    let lock = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(in_flight.entry(file.id).or_default())
    };
    let answer = async {
        let _measuring = lock.lock().await;
        let probe = store.get_file_probe_json(file.id).await?;
        if !hevc_census::needs_census(file, probe.as_deref()) {
            return Ok(true);
        }
        let started = Instant::now();
        let recorded = match measure_for_index(file).await {
            Ok(Some(run)) if run.durable() => {
                record_census(store, file, probe, run.census, started).await?
            }
            Ok(_) => probe,
            Err(reason) => {
                tracing::debug!(file_id = file.id, %reason, "background census source unavailable");
                probe
            }
        };
        Ok(!hevc_census::needs_census(file, recorded.as_deref()))
    }
    .await;
    forget_census_lock(file.id, &lock);
    answer
}

fn forget_census_lock(file_id: i64, lock: &Arc<tokio::sync::Mutex<()>>) {
    let mut in_flight = IN_FLIGHT
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if in_flight
        .get(&file_id)
        .is_some_and(|held| Arc::ptr_eq(held, lock) && Arc::strong_count(held) == 2)
    {
        in_flight.remove(&file_id);
    }
}

async fn measure_and_record(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Option<String>, StoreError> {
    // Another request may have recorded it while this one waited.
    let probe_json = store.get_file_probe_json(file.id).await?;
    if !hevc_census::needs_census(file, probe_json.as_deref()) || transient_at_start(file) {
        return Ok(probe_json);
    }
    // The held paths open the source before sampling and record nothing
    // when they cannot; the playback census does the same, so an absent
    // mount is not written down as a verdict about the revision. A stat that
    // hangs on a stalled mount is the moment's, bounded like a sample.
    match tokio::time::timeout(
        SAMPLE_WALL_TIME,
        crate::fragment_index_cluster::inspect_source(file),
    )
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(reason)) => {
            tracing::debug!(file_id = file.id, %reason, "playback census source unavailable");
            return Ok(probe_json);
        }
        Err(_) => {
            note_transient_at_start(file, "the source stat overran its bound");
            return Ok(probe_json);
        }
    }
    let started = Instant::now();
    let run = measure(file).await;
    if !run.durable() {
        note_transient_at_start(file, "a sample was stopped before the bytes answered");
        return Ok(probe_json);
    }
    record_census(store, file, probe_json, run.census, started).await
}

async fn record_census(
    store: &dyn Store,
    file: &MediaFile,
    probe_json: Option<String>,
    census: Census,
    started: Instant,
) -> Result<Option<String>, StoreError> {
    match store
        .merge_file_probe_hevc_parameter_sets(file.id, file.size, file.mtime, &census.to_json())
        .await
    {
        Ok(true) => {
            tracing::info!(
                file_id = file.id,
                verdict = ?census.verdict,
                samples = census.samples,
                differing = census.differing,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "HEVC parameter-set census recorded"
            );
            store.get_file_probe_json(file.id).await
        }
        Ok(false) => {
            // The row no longer describes the revision measured (a rescan
            // replaced it, or its probe was cleared, and the next copy
            // measures the revision it finds), or another node's verdict for
            // it stands and an inconclusive run may not replace it. Either
            // way the stored probe is the answer.
            tracing::info!(
                file_id = file.id,
                verdict = ?census.verdict,
                "HEVC parameter-set census not recorded: the row changed or holds a verdict"
            );
            store.get_file_probe_json(file.id).await
        }
        // The store refused the write; the start that follows reads and
        // writes the same store, so it is not a census fault to remember.
        Err(error) => {
            tracing::warn!(file_id = file.id, %error, "recording the HEVC parameter-set census");
            Ok(probe_json)
        }
    }
}

#[derive(Debug)]
pub enum IndexCensus {
    Ready,
    Deferred,
    Failed(IndexCensusFailure),
}

/// Why an index census run is charged to its claim. Each cause has its own
/// retry code in the request's attempt history, so an exhausted request says
/// which one spent its budget rather than one code for all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexCensusFailure {
    /// The source could not be opened for the census read.
    SourceUnreadable,
    /// The moment stopped the run; nothing about the revision was recorded.
    Interrupted,
    /// The run was recorded inconclusive and counted against
    /// [`hevc_census::INDEX_ATTEMPTS`].
    Inconclusive,
}

impl IndexCensusFailure {
    /// The retry code the analysis claim records for this cause.
    pub fn code(self) -> &'static str {
        match self {
            Self::SourceUnreadable => "hevc_census_source_unreadable",
            Self::Interrupted => "hevc_census_interrupted",
            Self::Inconclusive => "hevc_census_inconclusive",
        }
    }
}

/// Resolve the HEVC recipe prerequisite under an admitted index source
/// owner. A cluster analysis claim already supplies the shared read budget.
///
/// Unlike a copy start, index work measures a revision whose record is
/// inconclusive: its identities follow the recipe. Each such run happens on
/// a claimed analysis request, and one that ends inconclusive counts itself in the
/// record, so a revision gets at most [`hevc_census::INDEX_ATTEMPTS`] of them
/// on every node together; after that the index takes the historical recipe
/// its copies use. A start never retries it.
///
/// A run the moment stopped is `Failed`, and the claim's own charged attempt
/// limit bounds its retries.
pub async fn ensure_index_census(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<IndexCensus, StoreError> {
    index_census_for(store, file).await
}

async fn index_census_for(store: &dyn Store, file: &MediaFile) -> Result<IndexCensus, StoreError> {
    let probe = store.get_file_probe_json(file.id).await?;
    if !hevc_census::needs_conclusive_census(file, probe.as_deref()) {
        return Ok(IndexCensus::Ready);
    }
    let lock = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(in_flight.entry(file.id).or_default())
    };
    let answer = async {
        // Foreground measurement may be in progress. Let it finish without
        // holding up its reader or duplicating reads under two owners.
        let Ok(_measuring) = lock.try_lock() else {
            return Ok(IndexCensus::Deferred);
        };
        let probe = store.get_file_probe_json(file.id).await?;
        if !hevc_census::needs_conclusive_census(file, probe.as_deref()) {
            return Ok(IndexCensus::Ready);
        }
        let started = Instant::now();
        let census = match measure_for_index(file).await {
            Ok(run) => run,
            Err(reason) => {
                tracing::info!(file_id = file.id, %reason, "index census source unavailable");
                return Ok(IndexCensus::Failed(IndexCensusFailure::SourceUnreadable));
            }
        };
        // Never finished: cancelled with the claim, or the source changed
        // under the read and the rescan's revision is the one to measure.
        // Neither is an attempt at this revision.
        let Some(run) = census else {
            return Ok(IndexCensus::Deferred);
        };
        settle_index_run(store, file, probe, run, started).await
    }
    .await;
    forget_census_lock(file.id, &lock);
    answer
}

/// What a finished index run leaves behind, under the file's census lock.
///
/// A run the bytes answered (a verdict, or a failure they would repeat) is
/// recorded and, if inconclusive, counted in the record. A run the moment
/// stopped records nothing about the revision and is `Failed`: the claim's
/// attempt limit retries it, so a revision that every run stalls on does not
/// hold the heavy lane for ever.
async fn settle_index_run(
    store: &dyn Store,
    file: &MediaFile,
    probe: Option<String>,
    run: Run,
    started: Instant,
) -> Result<IndexCensus, StoreError> {
    if !run.durable() {
        tracing::info!(
            file_id = file.id,
            "HEVC census claim stopped by the moment; the claim's attempt limit retries it"
        );
        return Ok(IndexCensus::Failed(IndexCensusFailure::Interrupted));
    }
    let previous = hevc_census::stored(file, probe.as_deref());
    let census = run.census.counted_for_index(previous.as_ref());
    let recorded = record_census(store, file, probe, census, started).await?;
    Ok(
        if hevc_census::needs_conclusive_census(file, recorded.as_deref()) {
            IndexCensus::Failed(IndexCensusFailure::Inconclusive)
        } else {
            IndexCensus::Ready
        },
    )
}

/// Record the census for a Source (shared) copy start before it decides the
/// copy's argv.
///
/// The Source actor calls this under its own preparation authority, after
/// the grant's file witness was taken. The census is not part of the shared
/// file revision (`store::sharing_catalogue_details`), so recording it here
/// leaves that witness standing; without it a Source-first play of a title
/// that redefines its parameter sets copied it with them deleted. The read
/// is the index census's: a held fence on the file, a bounded input, and
/// bounded single-keyframe children that are joined when the run completes
/// and killed with the future when a start's deadline abandons it. Like the
/// local playback census, it runs before the copy's admission: seven
/// one-keyframe copies within `CENSUS_BUDGET`. A local playback or index
/// census already measuring the file is waited for rather than duplicated.
/// A run its bytes keep from concluding records that, as every copy start
/// does, so the next Source start of this revision does not measure it again
/// (one the moment stopped is remembered in this process instead); the
/// copy keeps the stored decision and its own HEVC trace then refuses a
/// configuration change as `hevc_configuration_unsupported` until index work
/// measures the revision conclusively.
///
/// `read` says whose read it is. A shared start passes its own foreground
/// request ([`CensusRead::Foreground`]), so the read is registered as the
/// start's: background readers of the same storage yield before the census's
/// first byte, as they do for the copy's own reads.
pub(crate) async fn ensure_source_census(
    store: &dyn Store,
    file: &MediaFile,
    read: CensusRead<'_>,
) -> Result<(), StoreError> {
    let probe = store.get_file_probe_json(file.id).await?;
    if !hevc_census::needs_census(file, probe.as_deref()) || transient_at_start(file) {
        return Ok(());
    }
    let lock = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(in_flight.entry(file.id).or_default())
    };
    let answer = async {
        let _measuring = lock.lock().await;
        // Another owner may have recorded it while this one waited.
        let probe = store.get_file_probe_json(file.id).await?;
        if !hevc_census::needs_census(file, probe.as_deref()) || transient_at_start(file) {
            return Ok(());
        }
        let started = Instant::now();
        match measure_held(
            file,
            // A viewer on the receiver waits on the copy this decides.
            plurx_core::process::ChildWork::realtime("HEVC Source census"),
            Some(CENSUS_BUDGET),
            read,
            None,
        )
        .await
        {
            Ok(Some(run)) if run.durable() => {
                record_census(store, file, probe, run.census, started).await?;
            }
            Ok(Some(_)) => {
                note_transient_at_start(file, "a sample was stopped before the bytes answered");
            }
            // Cancelled with the start, or the source changed under the
            // read: nothing was measured for this revision.
            Ok(None) => {}
            // The source could not be opened, so the copy this start decides
            // cannot read it either; the next start that can open it measures.
            Err(reason) => {
                tracing::debug!(file_id = file.id, %reason, "Source census source unavailable");
            }
        }
        Ok(())
    }
    .await;
    forget_census_lock(file.id, &lock);
    answer
}

/// Own one finite census input until its children and queued reads settle.
/// A study under the shared source budget never exposes a raw descriptor to
/// the child. The local lane uses the same held-descriptor policy as its
/// fragment pass.
async fn measure_for_index(file: &MediaFile) -> Result<Option<Run>, String> {
    measure_held(
        file,
        plurx_core::process::ChildWork::background("HEVC index census"),
        None,
        CensusRead::Background,
        None,
    )
    .await
}

/// Whose read a Source census is.
pub(crate) enum CensusRead<'a> {
    /// Background work under the node's background read budget.
    Background,
    /// A start's own read: through its foreground request, on the object its
    /// playback fence holds.
    Foreground {
        request: &'a crate::source_custody::SourceRequest,
        fence: &'a crate::fragment_index_cluster::SourceFence,
    },
}

/// The foreground input's attempt name, as its registration records it.
pub(crate) const SOURCE_CENSUS_ATTEMPT: &str = "source-hevc-census";

/// What a caller is shown of each sample the census read: where in the film
/// it was taken and the keyframe copy itself.
pub(crate) type SampleObserver<'a> = &'a mut (dyn FnMut(f64, &[u8]) + Send);

struct RehearsalRead<'a> {
    budget: Arc<dyn crate::source_budget::SourceBudget>,
    observer: SampleObserver<'a>,
}

/// Rehearse a Source census with the viewer's total time limit. The child
/// remains background work, and the caller owns the broker's read budget.
pub(crate) async fn measure_for_rehearsal(
    file: &MediaFile,
    budget: Arc<dyn crate::source_budget::SourceBudget>,
    cancel: tokio_util::sync::CancellationToken,
    observer: SampleObserver<'_>,
    collect_diagnostics: bool,
) -> Result<Option<Census>, String> {
    if !collect_diagnostics && transient_at_start(file) {
        return Ok(None);
    }
    let lock = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(in_flight.entry(file.id).or_default())
    };
    // Never queue rehearsal work ahead of the viewer that owns this census.
    let answer = match lock.try_lock() {
        Ok(_measuring) => plurx_core::process::bounded::cancellable(
            cancel,
            measure_held(
                file,
                plurx_core::process::ChildWork::background("HEVC Source rehearsal census"),
                Some(CENSUS_BUDGET),
                CensusRead::Background,
                Some(RehearsalRead { budget, observer }),
            ),
        )
        .await
        .map(|run| run.filter(Run::durable).map(|run| run.census)),
        Err(_) => Err("source_census_busy".into()),
    };
    forget_census_lock(file.id, &lock);
    answer
}

/// [`measure_for_index`]'s held-source read, with the children classed for
/// whoever waits on the answer and, for a start, its run budget.
async fn measure_held(
    file: &MediaFile,
    work: plurx_core::process::ChildWork,
    run_budget: Option<Duration>,
    read: CensusRead<'_>,
    mut rehearsal: Option<RehearsalRead<'_>>,
) -> Result<Option<Run>, String> {
    use plurx_core::process::bounded;
    if rehearsal.is_some() {
        bounded::check_cancellation().map_err(|error| error.to_string())?;
    }
    let (source, input) = match read {
        CensusRead::Background => {
            let object = crate::fragment_index_cluster::inspect_source(file).await?;
            let source =
                crate::fragment_index_cluster::open_source_fence(file, Some(&object)).await?;
            let mime = crate::source_input::file_range::file_content_type(&file.path);
            // A rehearsal reads under its caller's budget; other background
            // work under the node's.
            let input = if let Some(rehearsal) = &rehearsal {
                let held = crate::fragment_index_cluster::SourceFence::clone_held(
                    &source.handle,
                    source.object_version(),
                )?;
                Some(
                    crate::source_input::SourceInput::open_background_held(
                        held,
                        mime,
                        Arc::clone(&rehearsal.budget),
                    )
                    .await?,
                )
            } else if let Some(budget) = crate::background_jobs::source_budget() {
                let held = crate::fragment_index_cluster::SourceFence::clone_held(
                    &source.handle,
                    source.object_version(),
                )?;
                Some(
                    crate::source_input::SourceInput::open_background_held(held, mime, budget)
                        .await?,
                )
            } else {
                None
            };
            (source, input)
        }
        CensusRead::Foreground { request, fence } => {
            // Independent descriptions of the same held object: one the
            // children are checked against, one the registered input reads.
            let source = fence.reopen(file).await?;
            let input = crate::source_input::SourceInput::open_foreground_held(
                request.clone(),
                fence.reopen(file).await?,
                SOURCE_CENSUS_ATTEMPT,
            )
            .await?;
            (source, Some(input))
        }
    };
    if let Some(input) = &input {
        // Every sample seeks more than once, and each seek discards what was
        // read past the last one. At the full window that alone spent the
        // ceiling on ordinary films.
        input.bound_read_ahead();
    }
    let result = async {
        // Ordinary background index work keeps its read quota. The Source
        // rehearsal uses the Source census's time and per-sample output
        // bounds, with a broker for cooperative cancellation.
        if let Some(input) = input.as_ref().filter(|_| rehearsal.is_none()) {
            input.seal_read_ceiling(128 * 1024 * 1024)?;
        }
        let deadline = run_budget.map(|budget| Instant::now() + budget);
        let cancel = bounded::cancellation();
        let mut observations = Vec::new();
        let mut failures = Vec::new();
        let mut timed_out = false;
        for at in hevc_census::sample_points(file.duration_ms) {
            let Some(budget) = next_sample_budget(deadline, Instant::now())
                .filter(|_| bounded::check_cancellation().is_ok())
            else {
                timed_out = true;
                break;
            };
            match sample_for_index(
                &source.handle,
                input.as_ref().map(|source| source.url()),
                at,
                budget,
                cancel.as_ref(),
                work,
                rehearsal
                    .as_mut()
                    .map(|rehearsal| &mut *rehearsal.observer as SampleObserver<'_>),
            )
            .await
            {
                Ok(sample) => observations.push(sample),
                Err(reason) => failures.push(reason),
            }
        }
        Ok(
            if bounded::check_cancellation().is_err() || !source.unchanged().await {
                None
            } else if let Some(input) = input.as_ref().filter(|input| input.source_read_failed()) {
                // What the children saw came through a failed read; keep none
                // of it.
                failures.push(held_read_failure(
                    input.source_physical_read_failed(),
                    input.source_read_ceiling_exhausted(),
                ));
                Some(conclude(file, &[], &failures, false))
            } else {
                Some(conclude(file, &observations, &failures, timed_out))
            },
        )
    }
    .await;
    if let Some(input) = input {
        input
            .close_and_wait()
            .await
            .map_err(|error| error.to_string())?;
    }
    result
}

/// Why a held read failed the run. A storage error or a spent read ceiling is
/// what the same reads of this file do again, and the record's log line says
/// which; a revoked budget, a spent pause or a lost authority is the moment's.
fn held_read_failure(storage_failed: bool, ceiling_spent: bool) -> SampleFailure {
    if storage_failed {
        SampleFailure::Revision("the storage failed the held source read".to_owned())
    } else if ceiling_spent {
        SampleFailure::Revision("the held source read spent its byte ceiling".to_owned())
    } else {
        SampleFailure::Moment("the held source read was stopped".to_owned())
    }
}

/// How long the next of a held census's serial samples may run, or `None`
/// when the run is over.
///
/// A start's run has a deadline, [`CENSUS_BUDGET`] after it began, because a
/// viewer waits on the answer; its samples share what is left. An index
/// census has none: nobody waits on it, its reads are paced by source
/// arbitration, and its claim's cancellation ends it when playback needs the
/// disk. Every sample is also held to [`SAMPLE_WALL_TIME`], the ceiling for a
/// stalled mount.
fn next_sample_budget(deadline: Option<Instant>, now: Instant) -> Option<Duration> {
    let remaining = deadline.map_or(SAMPLE_WALL_TIME, |deadline| {
        deadline.saturating_duration_since(now)
    });
    (!remaining.is_zero()).then(|| remaining.min(SAMPLE_WALL_TIME))
}

/// One serial sample's ffmpeg. A child that reads through the source broker
/// needs no directory of its own and runs in the daemon's, which is where
/// the source-access policy requires a brokered child to be. The broker's
/// read-ahead is bounded for these samples, so the child bounds its half.
fn serial_sample_command(path: &Path, at_seconds: f64, brokered: bool) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
    let mut args = hevc_census::sample_args(path, at_seconds);
    if brokered {
        crate::source_input::bound_child_read_ahead(&mut args);
    }
    command.args(args);
    if brokered {
        plurx_core::process::source_lifetime::configure_brokered_cwd(command.as_std_mut());
    }
    command
}

async fn sample_for_index(
    mut file: &std::fs::File,
    input_url: Option<&str>,
    at_seconds: f64,
    budget: Duration,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: plurx_core::process::ChildWork,
    observer: Option<SampleObserver<'_>>,
) -> Result<SampledParameterSets, SampleFailure> {
    if input_url.is_none() {
        file.rewind()
            .map_err(|error| SampleFailure::Moment(error.to_string()))?;
    }
    #[cfg(unix)]
    let raw_input = Path::new("/dev/fd/3");
    #[cfg(windows)]
    let raw_path;
    #[cfg(windows)]
    let raw_input = if input_url.is_some() {
        Path::new("")
    } else {
        raw_path = crate::ffmpeg::windows_source_path(file).map_err(SampleFailure::Moment)?;
        crate::ffmpeg::verify_windows_source_path(file, &raw_path)
            .map_err(SampleFailure::Moment)?;
        raw_path.as_path()
    };
    let path = input_url.map_or(raw_input, Path::new);
    let command = serial_sample_command(path, at_seconds, input_url.is_some());
    #[cfg(unix)]
    let descriptors = crate::producer_spawn::Descriptors::from_files(
        input_url.is_none().then_some(file),
        None,
        None,
        false,
    );
    #[cfg(not(unix))]
    let descriptors = crate::producer_spawn::Descriptors::default();
    let pass = crate::ffmpeg::bounded_ffmpeg_output_descriptors_cancellable(
        command,
        budget,
        SAMPLE_MAX_BYTES as u64,
        work.purpose,
        cancel,
        work,
        descriptors,
    );
    let output = if input_url.is_some() {
        plurx_core::process::source_lifetime::mediated(pass).await
    } else {
        pass.await
    }
    // The child never ran to an exit (it could not start, overran its bound,
    // or was cancelled): the moment's. One that exited answered from the
    // bytes it was given; a failed held read is caught for the whole run.
    .map_err(SampleFailure::Moment)?;
    if !output.status.success() {
        return Err(SampleFailure::Revision(format!(
            "ffmpeg exited {}",
            output.status
        )));
    }
    let output = output.output.map_err(SampleFailure::Revision)?;
    if let Some(observer) = observer {
        observer(at_seconds, &output.stdout);
    }
    hevc_census::observe(&output.stdout).map_err(SampleFailure::Revision)
}

/// Sample the film and conclude.
async fn measure(file: &MediaFile) -> Run {
    let mut samples = tokio::task::JoinSet::new();
    let keeper = plurx_core::process::bounded::original_keeper();
    let cancel = tokio_util::sync::CancellationToken::new();
    for (order, at) in hevc_census::sample_points(file.duration_ms)
        .into_iter()
        .enumerate()
    {
        let args = hevc_census::sample_args(&file.path, at);
        if let Some(keeper) = keeper.clone() {
            let cancel = cancel.clone();
            samples.spawn(async move {
                let observed = plurx_core::process::bounded::with_original_work_keeper(
                    keeper,
                    plurx_core::process::bounded::cancellable(cancel, sample(args)),
                )
                .await;
                (order, observed)
            });
        } else {
            samples.spawn(async move { (order, sample(args).await) });
        }
    }
    let deadline = tokio::time::Instant::now() + CENSUS_BUDGET;
    let mut observations = Vec::new();
    let mut failures = Vec::new();
    let mut timed_out = false;
    loop {
        match tokio::time::timeout_at(deadline, samples.join_next()).await {
            Ok(Some(Ok((order, Ok(observed))))) => observations.push((order, observed)),
            Ok(Some(Ok((_, Err(reason))))) => failures.push(reason),
            Ok(Some(Err(joined))) => failures.push(SampleFailure::Moment(joined.to_string())),
            Ok(None) => break,
            Err(_) => {
                if keeper.is_some() {
                    // Keep the existing census answer deadline. Each original
                    // bounded helper owns the same lane until its cleanup.
                    cancel.cancel();
                    samples.detach_all();
                } else {
                    samples.abort_all();
                }
                timed_out = true;
                break;
            }
        }
    }
    // The samples finish in any order; the verdict reads them in the film's.
    observations.sort_by_key(|(order, _)| *order);
    let observations: Vec<_> = observations
        .into_iter()
        .map(|(_, observed)| observed)
        .collect();
    conclude(file, &observations, &failures, timed_out)
}

/// What a run of samples may record.
///
/// A sample that failed is a part of the film the census did not see, so the
/// run is incomplete whether it failed fast or overran the budget: a later
/// keyframe is exactly where a chunk-encoded film redefines what its opening
/// one repeated. Only a disagreement survives a partial run; otherwise the
/// run is recorded as inconclusive.
fn conclude(
    file: &MediaFile,
    observations: &[SampledParameterSets],
    failures: &[SampleFailure],
    timed_out: bool,
) -> Run {
    let complete = !timed_out && failures.is_empty();
    let census = Census::from_observations(file, observations, complete);
    let transient = timed_out
        || failures
            .iter()
            .any(|failure| matches!(failure, SampleFailure::Moment(_)));
    let failures: Vec<String> = failures.iter().map(SampleFailure::describe).collect();
    if !census.is_conclusive() {
        tracing::warn!(
            file_id = file.id,
            observed = observations.len(),
            complete,
            transient,
            failures = ?failures,
            "HEVC parameter-set census was inconclusive; copying with the stored decision"
        );
    } else if !failures.is_empty() {
        tracing::debug!(file_id = file.id, failures = ?failures, "HEVC census samples failed");
    }
    Run { census, transient }
}

async fn sample(args: Vec<OsString>) -> Result<SampledParameterSets, SampleFailure> {
    let output = plurx_core::process::bounded::output(
        crate::ffmpeg::ffmpeg_bin(),
        &args,
        SAMPLE_WALL_TIME,
        SAMPLE_MAX_BYTES,
        // A viewer is waiting on the copy decision this answers.
        plurx_core::process::ChildWork::realtime("HEVC parameter-set census"),
    )
    .await
    // The child never ran to an exit: it could not start, overran its bound,
    // or was cancelled. Its output is capped, not refused, so a sample over
    // the ceiling exits and is the revision's.
    .map_err(|error| SampleFailure::Moment(error.to_string()))?;
    observe_sample(output).map_err(SampleFailure::Revision)
}

fn observe_sample(
    output: plurx_core::process::bounded::Output,
) -> Result<SampledParameterSets, String> {
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffmpeg exited {:?}: {}",
            output.status.code(),
            stderr.lines().last().unwrap_or_default()
        ));
    }
    hevc_census::observe(&output.stdout)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use plurx_core::fmp4::{FragmentReader, Segmenter, Unit};
    use plurx_core::testfixtures;
    use plurx_core::transcode::{self, CopyVideoOptions};
    use std::process::Command;

    /// A real encode whose PPS 0 is redefined halfway through, the shape of
    /// the chunk-encoded WEB-DL that painted UNABOMBER pink and green: two
    /// x265 passes with different chroma QP offsets, each repeating its
    /// headers at every keyframe, joined into one Matroska track whose
    /// `hvcC` keeps the first pass's definition.
    fn changing_pps_fixture(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        testfixtures::require_ffmpeg();
        for (name, cb, cr) in [("first", -6, -8), ("second", -1, -2)] {
            let mut encode = Command::new(testfixtures::ffmpeg());
            encode
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x96:rate=24:duration=2",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:v",
                    "libx265",
                    "-preset",
                    "ultrafast",
                    "-x265-params",
                ])
                .arg(format!(
                    "keyint=24:min-keyint=24:open-gop=0:bframes=0:repeat-headers=1:\
                     scenecut=0:cbqpoffs={cb}:crqpoffs={cr}:log-level=none:pools=1"
                ))
                .arg(dir.join(format!("{name}.mkv")));
            testfixtures::run(&mut encode);
        }
        let list = dir.join("concat.txt");
        std::fs::write(&list, "file 'first.mkv'\nfile 'second.mkv'\n").expect("concat list");
        let changing = dir.join("changing.mkv");
        let mut mux = Command::new(testfixtures::ffmpeg());
        mux.args(["-y", "-v", "error", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-c", "copy"])
            .arg(&changing);
        testfixtures::run(&mut mux);
        (dir.join("first.mkv"), changing)
    }

    /// `source` with its CodecPrivate cut to the 23-byte minimum `hvcC` (no
    /// parameter-set arrays), the WEB-DL shape whose sets are only in band.
    /// An EBML Void takes the freed bytes, so no offset in the file moves.
    fn with_minimum_record(source: &std::path::Path) -> std::path::PathBuf {
        let mut bytes = std::fs::read(source).expect("fixture");
        // The track's CodecPrivate is the one after its CodecID.
        let codec: &[u8] = b"V_MPEGH/ISO/HEVC";
        let codec = bytes
            .windows(codec.len())
            .position(|id| id == codec)
            .expect("HEVC CodecID");
        let at = codec
            + bytes[codec..]
                .windows(2)
                .position(|id| id == [0x63, 0xa2])
                .expect("CodecPrivate");
        let width = bytes[at + 2].leading_zeros() as usize + 1;
        let size = bytes[at + 2..at + 2 + width]
            .iter()
            .fold(0_u64, |size, byte| (size << 8) | u64::from(*byte))
            & !(1 << (7 * width));
        let record = at + 2 + width;
        let end = record + usize::try_from(size).expect("record size");
        assert_eq!(bytes[record], 1, "an hvcC record");
        let mut minimum = vec![0x63, 0xa2, 0x80 | 23];
        minimum.extend_from_slice(&bytes[record..record + 22]);
        minimum.push(0);
        let void = end - at - minimum.len() - 9;
        minimum.push(0xec);
        minimum.extend_from_slice(&((1_u64 << 56) | void as u64).to_be_bytes());
        minimum.resize(end - at, 0);
        bytes[at..end].copy_from_slice(&minimum);
        let out = source.with_extension("minimum.mkv");
        std::fs::write(&out, bytes).expect("minimum-record fixture");
        out
    }

    fn hevc_file(path: &std::path::Path, duration_ms: i64) -> MediaFile {
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 4190,
            item_id: 1,
            path: path.to_owned(),
            size: std::fs::metadata(path).expect("fixture").len() as i64,
            mtime: 1,
            duration_ms: Some(duration_ms),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main 10".into()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    fn hevc_file_at(path: std::path::PathBuf) -> MediaFile {
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 4191,
            item_id: 1,
            path,
            size: 1,
            mtime: 1,
            duration_ms: Some(1_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main 10".into()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    #[tokio::test]
    async fn held_index_census_finds_the_same_varying_recipe_as_playback() {
        let temp = crate::test_tempdir().expect("tempdir");
        let (_, path) = changing_pps_fixture(temp.path());
        let mut file = hevc_file(&path, 4_000);
        let metadata = std::fs::metadata(&path).expect("source metadata");
        file.mtime = metadata
            .modified()
            .expect("source mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("source epoch")
            .as_secs() as i64;

        let index = measure_for_index(&file)
            .await
            .expect("held index source")
            .expect("index census")
            .census;
        let playback = measure(&file).await.census;
        // Recipes read the verdict for the measured revision. The sample count
        // is how far each run got inside its wall-clock budget: the index
        // census samples serially, so a loaded host stops it sooner.
        assert_eq!(index.verdict, hevc_census::Verdict::Varying);
        assert_eq!(index.verdict, playback.verdict);
        assert_eq!((index.size, index.mtime), (playback.size, playback.mtime));
    }

    /// Seven samples of an ordinary film once cost over 128 MiB of issued
    /// reads, most of it dropped at the next seek, so every index run of it
    /// ended inconclusive at the read ceiling. The film here is 50 MB.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_brokered_census_does_not_pay_for_what_its_seeks_discard() {
        #[derive(Default)]
        struct Issued(std::sync::atomic::AtomicU64);
        #[async_trait::async_trait]
        impl crate::source_budget::SourceBudget for Issued {
            async fn allowance(&self, want: usize) -> Result<usize, String> {
                self.0
                    .fetch_add(want as u64, std::sync::atomic::Ordering::SeqCst);
                Ok(want)
            }
        }

        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing) = changing_pps_fixture(temp.path());
        // Uncompressed sound spaces the keyframes 12 MB apart, as a film's
        // own bitrate does.
        let path = temp.path().join("spaced.mkv");
        let mut mux = Command::new(testfixtures::ffmpeg());
        mux.args(["-y", "-v", "error", "-i"])
            .arg(&changing)
            .args([
                "-f",
                "lavfi",
                "-i",
                "anullsrc=channel_layout=7.1:sample_rate=384000",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:v",
                "copy",
                "-c:a",
                "pcm_s32le",
                "-t",
                "4",
            ])
            .arg(&path);
        testfixtures::run(&mut mux);
        // The last sample stays short of the last keyframe: past it, ffmpeg
        // reads to the end of the file, which is no seek's discard.
        let mut file = hevc_file(&path, 3_400);
        assert!(file.size > 40_000_000, "{} bytes", file.size);
        file.mtime = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .expect("source mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("source epoch")
            .as_secs() as i64;

        let issued = Arc::new(Issued::default());
        let mut samples = 0;
        let mut observer = |_: f64, _: &[u8]| samples += 1;
        let run = measure_held(
            &file,
            plurx_core::process::ChildWork::background("HEVC census read test"),
            None,
            CensusRead::Background,
            Some(RehearsalRead {
                budget: issued.clone(),
                observer: &mut observer,
            }),
        )
        .await
        .expect("held source")
        .expect("finished run");
        assert_eq!(run.census.verdict, hevc_census::Verdict::Varying);
        assert_eq!(samples, 7);
        let issued = issued.0.load(std::sync::atomic::Ordering::SeqCst);
        assert!(issued > 0, "the census read through its budget");
        // How much of its allowance each connection has taken when its seek
        // drops it follows the host's load, up to the 2 MiB that the
        // `bounded_read_ahead_*` source input tests hold a stalled child to.
        // A sample opens four: header, index, first cluster, its keyframe.
        assert!(issued <= 7 * 4 * 2 * 1024 * 1024, "{issued} bytes issued");
    }

    #[tokio::test]
    async fn index_census_defers_while_another_owner_is_measuring() {
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
        use plurx_core::store::{LibraryStore, MediaStore, SqliteStore};

        let store = SqliteStore::open_in_memory().expect("store");
        let library = store
            .create_library(&NewLibrary {
                name: "Index census".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Index census".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let id = store
            .upsert_file(
                item,
                "/media/census-contention.mkv",
                4096,
                2,
                &ProbeResult {
                    video_codec: Some("hevc".into()),
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        let file = store.get_file(id).await.expect("query").expect("source");
        let lock = {
            let mut in_flight = IN_FLIGHT.lock().expect("census lock map");
            Arc::clone(in_flight.entry(id).or_default())
        };
        let measuring = lock.lock().await;
        let result = ensure_index_census(&store, &file).await;
        drop(measuring);
        forget_census_lock(id, &lock);

        assert!(matches!(result, Ok(IndexCensus::Deferred)));
    }

    /// Decoded-frame MD5s, in presentation order.
    fn frame_hashes(path: &std::path::Path) -> Vec<String> {
        let out = Command::new(testfixtures::ffmpeg())
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-f", "framemd5", "-"])
            .output()
            .expect("decoding a fixture");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .expect("framemd5 is text")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.rsplit(',').next().expect("hash").trim().to_owned())
            .collect()
    }

    /// Run the production copy argv for `options`, cut it with the production
    /// segmenter exactly as a copy session does, and write the init plus
    /// every segment as one playable MP4.
    fn served_copy(
        file: &MediaFile,
        options: CopyVideoOptions,
        out: &std::path::Path,
    ) -> std::path::PathBuf {
        let args = transcode::copy_index_pipe_args(file, options);
        let output = Command::new(testfixtures::ffmpeg())
            .args(&args)
            .output()
            .expect("running the copy pipe");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut reader = FragmentReader::new();
        reader.push(&output.stdout);
        let mut served = Vec::new();
        let mut segmenter: Option<Segmenter> = None;
        while let Some(unit) = reader.next_unit().expect("reading the copy pipe") {
            match unit {
                Unit::Init(init) => {
                    served.extend_from_slice(&init.bytes);
                    let timescale = init.video().map_or(1, |video| video.timescale);
                    let policy = plurx_core::fmp4::CutPolicy::new(2, 2, 64 << 20, 6, timescale);
                    segmenter = Some(
                        Segmenter::new(init, policy)
                            .retaining_hevc_parameter_sets(options.retains_hevc_parameter_sets()),
                    );
                }
                Unit::Fragment(fragment) => {
                    let segmenter = segmenter.as_mut().expect("init first");
                    if let Some(published) = segmenter.push(fragment).expect("segmenting") {
                        served.extend_from_slice(&published.segment.bytes);
                    }
                }
                Unit::Trailer => {}
            }
        }
        for published in segmenter.expect("init").finish().expect("finishing") {
            served.extend_from_slice(&published.segment.bytes);
        }
        std::fs::write(out, &served).expect("writing the served copy");
        out.to_owned()
    }

    #[tokio::test]
    async fn a_redefined_pps_is_measured_retained_and_decodes_to_the_source_pixels() {
        let temp = crate::test_tempdir().expect("tempdir");
        let (stable_path, changing_path) = changing_pps_fixture(temp.path());
        let stable = hevc_file(&stable_path, 2_000);
        let changing = hevc_file(&changing_path, 4_000);

        // The census: a film that only repeats its record agrees with it; one
        // that redefines PPS 0 does not.
        let stable_census = measure(&stable).await.census;
        assert_eq!(stable_census.verdict, hevc_census::Verdict::Constant);
        let changing_census = measure(&changing).await.census;
        assert_eq!(changing_census.verdict, hevc_census::Verdict::Varying);
        assert!(changing_census.differing >= 1, "{changing_census:?}");

        // The record reaches the copy decision through the stored probe.
        let probe = format!(
            r#"{{"streams":[],"{}":{}}}"#,
            hevc_census::PROBE_KEY,
            changing_census.to_json()
        );
        let retaining = CopyVideoOptions::from_probe(&changing, Some(&probe), false, false);
        assert!(retaining.retains_hevc_parameter_sets());
        let historical = CopyVideoOptions::from_probe(&changing, Some("{}"), false, false);
        assert!(!historical.retains_hevc_parameter_sets());
        let argv = transcode::copy_video_args(&changing, retaining).join(" ");
        assert!(
            argv.contains("-tag:v hvc1"),
            "retention does not change the admitted HLS sample entry: {argv}"
        );
        assert!(
            !argv.contains("32-34"),
            "retained copies keep types 32-34: {argv}"
        );

        // Pixels. The source decodes one way; the historical copy deletes the
        // redefinition and decodes the second half against the stale PPS; the
        // retaining copy is frame-for-frame the source.
        let source = frame_hashes(&changing_path);
        let deleted = frame_hashes(&served_copy(
            &changing,
            historical,
            &temp.path().join("deleted.mp4"),
        ));
        let kept = frame_hashes(&served_copy(
            &changing,
            retaining,
            &temp.path().join("kept.mp4"),
        ));
        assert_eq!(source.len(), 96, "two seconds at 24 fps, twice");
        assert_ne!(deleted, source, "the fixture must reproduce the corruption");
        assert_eq!(
            kept, source,
            "retained parameter sets must decode to the source"
        );

        // And a file that only repeats its record keeps today's bytes: the
        // census says constant, so the argv is the historical one.
        let stable_probe = format!(
            r#"{{"streams":[],"{}":{}}}"#,
            hevc_census::PROBE_KEY,
            stable_census.to_json()
        );
        assert_eq!(
            CopyVideoOptions::from_probe(&stable, Some(&stable_probe), false, false),
            CopyVideoOptions::from_probe(&stable, Some("{}"), false, false),
        );
    }

    /// Production file 2586 (2026-12-21): ffmpeg wrote its 23-byte record as
    /// an empty `hvcC` in every sample, so each index run ended inconclusive
    /// and spent a charged attempt without ever reading the film.
    #[tokio::test]
    async fn a_source_with_the_minimum_record_reaches_a_verdict() {
        let temp = crate::test_tempdir().expect("tempdir");
        let (stable, changing) = changing_pps_fixture(temp.path());
        let stable = hevc_file(&with_minimum_record(&stable), 2_000);
        let changing = hevc_file(&with_minimum_record(&changing), 4_000);

        let census = measure(&stable).await.census;
        assert_eq!(census.verdict, hevc_census::Verdict::Constant, "{census:?}");
        assert_eq!(census.samples, 7);
        let census = measure(&changing).await.census;
        assert_eq!(census.verdict, hevc_census::Verdict::Varying, "{census:?}");
    }

    /// An Annex B source is measured from its own packets, and what the index
    /// may claim depends on the muxer: FFmpeg 9.1's `hvc1` output drops the
    /// in-band sets of such a source and 8.1.3's keeps them.
    #[tokio::test]
    async fn a_retaining_index_never_describes_a_copy_that_lost_its_sets() {
        use plurx_core::fmp4;

        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing) = changing_pps_fixture(temp.path());
        let stream = temp.path().join("changing.ts");
        let mut mux = Command::new(testfixtures::ffmpeg());
        mux.args(["-y", "-v", "error", "-i"])
            .arg(&changing)
            .args(["-c", "copy", "-f", "mpegts"])
            .arg(&stream);
        testfixtures::run(&mut mux);
        let mut file = hevc_file(&stream, 4_000);
        file.container = Some("mpegts".into());
        let census = measure(&file).await.census;
        assert_eq!(census.verdict, hevc_census::Verdict::Varying, "{census:?}");

        let retaining = CopyVideoOptions::new(true, false).with_parameter_set_retention(true);
        let pipe = |file: &MediaFile, video| {
            let output = Command::new(crate::ffmpeg::ffmpeg_bin())
                .args(transcode::copy_index_pipe_args(file, video))
                .output()
                .expect("the copy pipe");
            assert!(output.status.success(), "{output:?}");
            output.stdout
        };
        let carried = |bytes: &[u8]| {
            let mut reader = FragmentReader::new();
            reader.push(bytes);
            let mut init = None;
            let mut carried = false;
            while let Some(unit) = reader.next_unit().expect("copy pipe") {
                match unit {
                    Unit::Init(parsed) => init = Some(parsed),
                    Unit::Fragment(fragment) => {
                        carried |= fmp4::carries_in_band_parameter_sets(
                            init.as_ref().expect("init first"),
                            &fragment,
                        );
                    }
                    Unit::Trailer => {}
                }
            }
            carried
        };
        let kept = carried(&pipe(&file, retaining));
        let outcome =
            crate::fragindex::build(&file, retaining, temp.path(), Duration::from_secs(60)).await;
        assert!(
            kept || !matches!(outcome, crate::fragindex::IndexOutcome::Built(_)),
            "an index claimed a retaining copy that kept nothing: {outcome:?}"
        );

        // The same refusal without depending on which FFmpeg this is: a copy
        // that deleted its sets, read as one that promised to keep them.
        let matroska = hevc_file(&changing, 4_000);
        let stripped = pipe(&matroska, CopyVideoOptions::new(true, false));
        assert!(!carried(&stripped));
        for (retains, refused) in [(false, false), (true, true)] {
            let outcome = crate::fragindex::index_pipe_bytes(&stripped, retains).await;
            let lost = matches!(
                &outcome,
                crate::fragindex::IndexOutcome::Unsupported(reason)
                    if reason.contains("dropped the in-band HEVC parameter sets")
            );
            assert_eq!(lost, refused, "{outcome:?}");
        }
    }

    #[test]
    fn a_failed_held_read_names_its_cause() {
        let ceiling = held_read_failure(false, true);
        let storage = held_read_failure(true, false);
        assert!(ceiling.describe().contains("byte ceiling"));
        assert!(storage.describe().contains("storage"));
        assert!(matches!(ceiling, SampleFailure::Revision(_)));
        assert!(matches!(storage, SampleFailure::Revision(_)));
        assert!(matches!(
            held_read_failure(false, false),
            SampleFailure::Moment(_)
        ));
    }

    #[tokio::test]
    async fn retained_index_outcome_matches_the_actual_decoder_configuration() {
        use plurx_core::fmp4::{self, Fmp4Error, PromotionInputs};
        use sha2::{Digest, Sha256};

        // Keeping the actual PPS updates preserves decoded pixels, as the
        // preceding native regression proves. Native FFmpeg versions differ
        // in hvcC array-completeness flags, so inspect the actual init rather
        // than assuming either indexability or an incomplete configuration.
        // An indexable stream alone is not a client/VOD qualification claim.
        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing_path) = changing_pps_fixture(temp.path());
        let changing = hevc_file(&changing_path, 4_000);
        let census = measure(&changing).await.census;
        assert_eq!(census.verdict, hevc_census::Verdict::Varying);
        let probe = format!(
            r#"{{"streams":[],"{}":{}}}"#,
            hevc_census::PROBE_KEY,
            census.to_json()
        );
        let retaining = CopyVideoOptions::from_probe(&changing, Some(&probe), false, false);
        assert!(retaining.retains_hevc_parameter_sets());

        // Use the same selected FFmpeg and production argv as the index pass.
        // Derive promotion independently from the actual first clean fragment.
        let output = Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(transcode::copy_index_pipe_args(&changing, retaining))
            .output()
            .expect("capturing the actual retaining copy");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut reader = FragmentReader::new();
        reader.push(&output.stdout);
        let Some(Unit::Init(init)) = reader.next_unit().expect("actual copy init") else {
            panic!("the copy pipe must begin with an initialization segment");
        };
        let Some(Unit::Fragment(first)) = reader.next_unit().expect("first copy fragment") else {
            panic!("the copy pipe must produce a video fragment after its init");
        };
        assert!(fmp4::classify(&first, &init).is_clean());
        let mut promotion = PromotionInputs::from_fragment(&first, &init);
        promotion.hdr10_sei.clear();
        promotion.indexed_hdr10_metadata = true;
        let mut served_init = init.clone();
        fmp4::promote_from(&mut served_init, &promotion)
            .expect("production-shaped promotion of the actual init");
        let configuration = fmp4::validate_hevc_decoder_configuration(&served_init);

        let outcome =
            crate::fragindex::build(&changing, retaining, temp.path(), Duration::from_secs(60))
                .await;
        match configuration {
            Ok(()) => {
                let crate::fragindex::IndexOutcome::Built(index) = outcome else {
                    panic!("a validated actual configuration must index: {outcome:?}");
                };
                assert_eq!(
                    index.init_sha256,
                    hex::encode(Sha256::digest(&init.bytes)),
                    "the index must describe the actual production-pipe init"
                );
                assert!(
                    !index.rows.is_empty(),
                    "a built index must cover actual fragments"
                );
                assert!(
                    index.parameter_sets_constant,
                    "retained updates must not create conflicting promotion inputs: {:?}",
                    index.promotion
                );
                assert!(
                    index.promotion.parameter_sets.is_empty(),
                    "the configured init must not acquire redundant retained parameter sets: {:?}",
                    index.promotion
                );
            }
            Err(Fmp4Error::Unsupported(expected))
                if expected.contains("out-of-band HEVC decoder configuration")
                    && expected.contains("complete VPS/SPS/PPS") =>
            {
                let crate::fragindex::IndexOutcome::Unsupported(reason) = outcome else {
                    panic!("the actual incomplete configuration must be refused: {outcome:?}");
                };
                assert!(
                    reason.contains(&expected),
                    "the index refusal must match the actual decoder-configuration failure: {reason}"
                );
            }
            Err(error) => panic!("unexpected retaining-copy configuration error: {error}"),
        }
    }

    #[test]
    fn a_census_with_a_failed_sample_cannot_conclude_constant() {
        use hevc_census::Verdict;
        use plurx_core::fmp4::InBandParameterSets::{self, *};
        fn seen<const N: usize>(observed: [InBandParameterSets; N]) -> Vec<SampledParameterSets> {
            observed.into_iter().map(Into::into).collect()
        }
        let file = hevc_file_at(std::path::PathBuf::from("/m/film.mkv"));
        let failed = || {
            [SampleFailure::Revision(
                "ffmpeg exited 1: seek failed".to_owned(),
            )]
        };
        // Every sample agreed and none failed: agreement.
        let agreed = conclude(&file, &seen([MatchSampleEntry, Absent]), &[], false);
        assert_eq!(agreed.census.verdict, Verdict::Constant);
        assert!(agreed.durable());
        // The opening keyframe agreed but a later one was never seen.
        let unseen = conclude(&file, &seen([MatchSampleEntry]), &failed(), false);
        assert_eq!(unseen.census.verdict, Verdict::Inconclusive);
        // A sample its bytes failed is a fact about the revision, kept.
        assert!(!unseen.transient && unseen.durable());
        // Or the budget ran out before it was: the moment's, not kept.
        let overrun = conclude(&file, &seen([MatchSampleEntry]), &[], true);
        assert_eq!(overrun.census.verdict, Verdict::Inconclusive);
        assert!(overrun.transient && !overrun.durable());
        // A sample that never ran to an answer is the moment's too, even
        // beside one the bytes failed.
        let stalled = conclude(
            &file,
            &seen([MatchSampleEntry]),
            &[
                SampleFailure::Revision("ffmpeg exited 1".to_owned()),
                SampleFailure::Moment("timed out".to_owned()),
            ],
            false,
        );
        assert!(stalled.transient && !stalled.durable());
        // A disagreement that was seen stands either way.
        let seen = conclude(
            &file,
            &seen([MatchSampleEntry, DifferFromSampleEntry]),
            &failed(),
            true,
        );
        assert_eq!(seen.census.verdict, Verdict::Varying);
        assert!(seen.durable());
    }

    /// On 2026-11-28 one node recorded 6 of 140 index censuses and another
    /// none of 69: serial samples that each succeeded in a second or two ran
    /// out of the six seconds a viewer waits, with no viewer waiting. An
    /// index census has no run deadline (`measure_for_index` passes none), so
    /// every sample keeps the full per-sample bound; a start's census shares
    /// what is left of [`CENSUS_BUDGET`].
    #[test]
    fn a_background_census_is_not_held_to_the_viewers_budget() {
        let now = Instant::now();
        // No run deadline: however long the run has gone, the next sample
        // still gets its full time.
        assert_eq!(next_sample_budget(None, now), Some(SAMPLE_WALL_TIME));
        // A start's census keeps the budget a viewer waits on.
        let started = now;
        let deadline = Some(started + CENSUS_BUDGET);
        assert_eq!(
            next_sample_budget(deadline, started),
            Some(SAMPLE_WALL_TIME)
        );
        assert_eq!(
            next_sample_budget(deadline, started + CENSUS_BUDGET - Duration::from_secs(2)),
            Some(Duration::from_secs(2))
        );
        assert_eq!(next_sample_budget(deadline, started + CENSUS_BUDGET), None);
    }

    /// Every mediated census child on three nodes was launched from the
    /// daemon's inherited directory and refused by the source-access
    /// policy as `cwd_outside_daemon_roots`. Roots are process-wide, so this
    /// runs in its own test process.
    #[tokio::test]
    async fn a_brokered_census_sample_runs_in_the_daemons_directory() {
        const CHILD: &str = "PLURX_CENSUS_BROKERED_CWD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = tokio::process::Command::new(std::env::current_exe().expect("test image"))
                .args([
                    "--exact",
                    "hevc_census::tests::a_brokered_census_sample_runs_in_the_daemons_directory",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .kill_on_drop(true)
                .output()
                .await
                .expect("isolated policy test");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let root = crate::test_tempdir().expect("daemon root fixture");
        let tools = root.path().join("tools");
        std::fs::create_dir(&tools).expect("tool root");
        plurx_core::process::source_lifetime::set_daemon_roots(&[root.path().to_owned()], &[tools])
            .expect("roots");
        let owned = root.path().canonicalize().expect("canonical daemon root");

        let brokered =
            serial_sample_command(Path::new("http://127.0.0.1:32123/source"), 12.0, true);
        assert_eq!(brokered.as_std().get_current_dir(), Some(owned.as_path()));
        // A held descriptor is not a brokered launch and keeps its directory.
        let held = serial_sample_command(Path::new("/dev/fd/3"), 12.0, false);
        assert_eq!(held.as_std().get_current_dir(), None);
    }

    /// An in-memory store holding one probed HEVC file at `path`, recorded
    /// as the revision `(size, mtime)`.
    async fn census_store(
        path: &std::path::Path,
        size: i64,
        mtime: i64,
    ) -> (plurx_core::store::SqliteStore, MediaFile) {
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
        use plurx_core::store::{LibraryStore, MediaStore, SqliteStore};

        let store = SqliteStore::open_in_memory().expect("store");
        let library = store
            .create_library(&NewLibrary {
                name: "Census verdicts".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Census verdicts".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let probe = ProbeResult {
            duration_ms: Some(4_000),
            video_codec: Some("hevc".into()),
            raw_json: Some("{}".into()),
            ..Default::default()
        };
        let id = store
            .upsert_file(
                item,
                path.to_str().expect("utf-8 path"),
                size,
                mtime,
                &probe,
            )
            .await
            .expect("file");
        let file = store.get_file(id).await.expect("query").expect("source");
        (store, file)
    }

    /// The changing-PPS fixture's revision, and at `path` bytes of the same
    /// size and mtime that no sample can read: a revision whose census
    /// cannot conclude, every time it is measured.
    fn unreadable_revision(
        dir: &std::path::Path,
        path: &std::path::Path,
    ) -> (i64, i64, std::path::PathBuf) {
        let (_, fixture) = changing_pps_fixture(dir);
        let metadata = std::fs::metadata(&fixture).expect("fixture metadata");
        std::fs::write(path, vec![0x5a_u8; metadata.len() as usize]).expect("unreadable bytes");
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("unreadable file")
            .set_modified(metadata.modified().expect("fixture mtime"))
            .expect("same mtime");
        let mtime = metadata
            .modified()
            .expect("fixture mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("fixture epoch")
            .as_secs() as i64;
        (metadata.len() as i64, mtime, fixture)
    }

    /// The index census. Index work that another test's census
    /// holds the lock of (stores in this binary share file ids) is deferred;
    /// ask again rather than flake.
    async fn index_census(store: &plurx_core::store::SqliteStore, file: &MediaFile) -> IndexCensus {
        loop {
            match ensure_index_census(store, file)
                .await
                .expect("index census")
            {
                IndexCensus::Deferred => tokio::task::yield_now().await,
                answer => return answer,
            }
        }
    }

    /// The census used to forget an inconclusive run and suppress the next
    /// attempt for ten minutes, per scope, in memory. It is recorded against
    /// the revision instead: no later copy start (playback or Source)
    /// measures that revision again, however much later it comes, while
    /// index work does and replaces the record with a conclusive one. No
    /// clock is read.
    #[tokio::test]
    async fn an_inconclusive_census_is_recorded_once_and_measured_again_only_by_the_index() {
        use hevc_census::Verdict;
        use plurx_core::store::MediaStore;

        let temp = crate::test_tempdir().expect("tempdir");
        let path = temp.path().join("film.mkv");
        let (size, mtime, fixture) = unreadable_revision(temp.path(), &path);
        let (store, file) = census_store(&path, size, mtime).await;
        let verdict = |probe: Option<String>| {
            hevc_census::stored(&file, probe.as_deref()).map(|census| census.verdict)
        };

        // A playback start whose samples cannot read the revision concludes
        // nothing and says so in the stored probe, against this revision.
        let probe = probe_json_for_copy(&store, &file).await.expect("probe");
        assert_eq!(verdict(probe.clone()), Some(Verdict::Inconclusive));
        assert!(!hevc_census::needs_census(&file, probe.as_deref()));
        assert!(!hevc_census::in_band_parameter_sets_vary(
            &file,
            probe.as_deref()
        ));

        // The same revision's bytes become readable (same size and mtime).
        // Measured, it would be Varying; neither a playback nor a Source start
        // measures it again.
        std::fs::rename(&fixture, &path).expect("readable bytes");
        let probe = probe_json_for_copy(&store, &file).await.expect("probe");
        assert_eq!(verdict(probe), Some(Verdict::Inconclusive));
        ensure_source_census(&store, &file, CensusRead::Background)
            .await
            .expect("Source census");
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        assert_eq!(
            verdict(probe),
            Some(Verdict::Inconclusive),
            "a Source start does not measure a revision a start already concluded nothing about"
        );

        // Index work does measure it, and its conclusive record replaces the
        // inconclusive one for every copy path.
        assert!(matches!(
            index_census(&store, &file).await,
            IndexCensus::Ready
        ));
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        assert_eq!(verdict(probe.clone()), Some(Verdict::Varying));
        assert!(hevc_census::in_band_parameter_sets_vary(
            &file,
            probe.as_deref()
        ));

        // A replaced file is a new revision, measured afresh by a start.
        let mut replaced = file.clone();
        replaced.mtime += 1;
        assert!(hevc_census::needs_census(&replaced, probe.as_deref()));
    }

    /// A decision for a film nobody indexed does not open it for a census.
    /// With an index held and the record lost, it measures: the verdict names
    /// the index to look for.
    #[tokio::test]
    async fn a_decision_measures_only_to_find_a_held_index() {
        use plurx_core::store::{FragmentIndexStore, MediaStore};

        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing) = changing_pps_fixture(temp.path());
        // A revision no other test shares.
        let mtime = 1_700_000_789_i64;
        std::fs::File::options()
            .write(true)
            .open(&changing)
            .expect("fixture")
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64))
            .expect("unique mtime");
        let size = std::fs::metadata(&changing)
            .expect("fixture metadata")
            .len() as i64;
        let (store, file) = census_store(&changing, size, mtime).await;

        let probe = probe_json_for_decision(&store, &file).await.expect("probe");
        assert!(starts_unmeasured(&store, &file, probe.as_deref())
            .await
            .expect("lookup"));
        let stored = store.get_file_probe_json(file.id).await.expect("probe");
        assert_eq!(probe, stored);
        assert!(hevc_census::stored(&file, stored.as_deref()).is_none());

        let index = plurx_core::segplan::FragmentIndex::new(
            16_000,
            vec![plurx_core::segplan::IndexRow {
                dts: 0,
                first_cto: None,
                duration: 28_016,
                bytes: 104_452,
                video_bytes: 103_836,
                class: plurx_core::fmp4::CutClass::CleanIdr,
            }],
            "abc123",
            plurx_core::segplan::SourceIdentity::new(size as u64, mtime, "fingerprint"),
        );
        store
            .put_fragment_index(file.id, &index)
            .await
            .expect("local index");
        let probe = probe_json_for_decision(&store, &file).await.expect("probe");
        assert!(hevc_census::in_band_parameter_sets_vary(
            &file,
            probe.as_deref()
        ));
        assert!(!starts_unmeasured(&store, &file, probe.as_deref())
            .await
            .expect("lookup"));
    }

    /// The measurement behind a start says whether it left a record, so the
    /// start's index demand is not filed with an unmeasured recipe.
    #[tokio::test]
    async fn a_background_census_answers_whether_it_left_a_record() {
        use plurx_core::store::MediaStore;

        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing) = changing_pps_fixture(temp.path());
        let mtime = 1_700_000_987_i64;
        std::fs::File::options()
            .write(true)
            .open(&changing)
            .expect("fixture")
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64))
            .expect("unique mtime");
        let size = std::fs::metadata(&changing)
            .expect("fixture metadata")
            .len() as i64;
        let (store, file) = census_store(&changing, size, mtime).await;

        let away = temp.path().join("away.mkv");
        std::fs::rename(&changing, &away).expect("unmount the source");
        assert!(!record_in_background(&store, &file).await.expect("store"));
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        assert!(hevc_census::stored(&file, probe.as_deref()).is_none());

        std::fs::rename(&away, &changing).expect("the source returns");
        assert!(record_in_background(&store, &file).await.expect("store"));
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        assert!(hevc_census::in_band_parameter_sets_vary(
            &file,
            probe.as_deref()
        ));
    }

    /// A start whose run the moment stopped (an overrun sample, a spent run
    /// budget, a failed held read) records nothing about the revision: the
    /// next process, or index work, measures it with no attempt charged.
    /// Within this process later starts keep the stored decision rather than
    /// wait on the census again. No clock is read.
    #[tokio::test]
    async fn a_start_stopped_by_the_moment_records_nothing_and_does_not_wait_again() {
        use hevc_census::Verdict;
        use plurx_core::store::MediaStore;

        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing) = changing_pps_fixture(temp.path());
        // A revision no other test shares: the set is this process's.
        let mtime = 1_700_000_123_i64;
        std::fs::File::options()
            .write(true)
            .open(&changing)
            .expect("fixture")
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64))
            .expect("unique mtime");
        let size = std::fs::metadata(&changing)
            .expect("fixture metadata")
            .len() as i64;
        let (store, file) = census_store(&changing, size, mtime).await;

        note_transient_at_start(&file, "a sample overran its bound");
        let probe = probe_json_for_copy(&store, &file).await.expect("probe");
        assert!(hevc_census::stored(&file, probe.as_deref()).is_none());
        ensure_source_census(&store, &file, CensusRead::Background)
            .await
            .expect("Source census");
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        assert!(
            hevc_census::stored(&file, probe.as_deref()).is_none(),
            "a start does not wait on a census the moment stopped in this process"
        );

        // Index work measures it, and its verdict answers starts.
        assert!(matches!(
            index_census(&store, &file).await,
            IndexCensus::Ready
        ));
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        let census = hevc_census::stored(&file, probe.as_deref()).expect("record");
        assert_eq!(census.verdict, Verdict::Varying);
        let probe = probe_json_for_copy(&store, &file).await.expect("probe");
        assert!(hevc_census::in_band_parameter_sets_vary(
            &file,
            probe.as_deref()
        ));
    }

    /// An index run the moment stopped writes nothing about the revision and
    /// charges no recorded attempt: the claim answers `Failed` each time and
    /// its own attempt limit bounds the retries. A start in the process still
    /// measures it. No clock is read.
    #[tokio::test]
    async fn index_runs_the_moment_stops_record_nothing() {
        use hevc_census::Verdict;
        use plurx_core::store::MediaStore;

        let temp = crate::test_tempdir().expect("tempdir");
        let (_, changing) = changing_pps_fixture(temp.path());
        // A revision no other test shares.
        let mtime = 1_700_000_457_i64;
        std::fs::File::options()
            .write(true)
            .open(&changing)
            .expect("fixture")
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64))
            .expect("unique mtime");
        let size = std::fs::metadata(&changing)
            .expect("fixture metadata")
            .len() as i64;
        let (store, file) = census_store(&changing, size, mtime).await;
        let stalled = || Run {
            census: Census::from_observations(&file, &[], false),
            transient: true,
        };

        for run in 1..=hevc_census::INDEX_ATTEMPTS + 1 {
            let probe = store.get_file_probe_json(file.id).await.expect("probe");
            let answer = settle_index_run(&store, &file, probe, stalled(), Instant::now())
                .await
                .expect("settle");
            assert!(
                matches!(answer, IndexCensus::Failed(IndexCensusFailure::Interrupted)),
                "run {run}: {answer:?}"
            );
            let probe = store.get_file_probe_json(file.id).await.expect("probe");
            assert!(
                hevc_census::stored(&file, probe.as_deref()).is_none(),
                "run {run}"
            );
        }

        // A start measures it.
        let probe = probe_json_for_copy(&store, &file).await.expect("probe");
        let census = hevc_census::stored(&file, probe.as_deref()).expect("record");
        assert_eq!(census.verdict, Verdict::Varying);
    }

    /// Index work measures an inconclusive revision on each of its turns,
    /// counting the attempts in the record, and stops at the bound: a
    /// revision no run can read does not take the heavy lane forever, on any
    /// node, and no clock is read to decide that.
    #[tokio::test]
    async fn index_census_attempts_at_an_unreadable_revision_are_counted_and_bounded() {
        use plurx_core::store::MediaStore;

        let temp = crate::test_tempdir().expect("tempdir");
        let path = temp.path().join("film.mkv");
        let (size, mtime, _) = unreadable_revision(temp.path(), &path);
        let (store, file) = census_store(&path, size, mtime).await;
        let attempts = |probe: Option<String>| {
            hevc_census::stored(&file, probe.as_deref()).map(|census| census.index_attempts)
        };

        // Each run that concludes nothing counts itself; the one that
        // reaches the bound leaves the index free to take the historical
        // recipe, as copies do.
        for attempt in 1..=hevc_census::INDEX_ATTEMPTS {
            let answer = index_census(&store, &file).await;
            let probe = store.get_file_probe_json(file.id).await.expect("probe");
            let expected_failed = attempt < hevc_census::INDEX_ATTEMPTS;
            assert_eq!(
                matches!(
                    answer,
                    IndexCensus::Failed(IndexCensusFailure::Inconclusive)
                ),
                expected_failed,
                "attempt {attempt}: {answer:?}, stored probe {probe:?}"
            );
            assert_eq!(attempts(probe), Some(attempt));
        }
        // Past the bound it does not measure again.
        assert!(matches!(
            index_census(&store, &file).await,
            IndexCensus::Ready
        ));
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        assert_eq!(attempts(probe.clone()), Some(hevc_census::INDEX_ATTEMPTS));
        assert!(!hevc_census::in_band_parameter_sets_vary(
            &file,
            probe.as_deref()
        ));

        // A start's run records an uncounted inconclusive record; the store
        // refuses it over the counted one, so no start resets the bound.
        let probe = store.get_file_probe_json(file.id).await.expect("probe");
        let mut uncounted = hevc_census::stored(&file, probe.as_deref()).expect("record");
        uncounted.index_attempts = 0;
        assert!(!store
            .merge_file_probe_hevc_parameter_sets(
                file.id,
                file.size,
                file.mtime,
                &uncounted.to_json()
            )
            .await
            .expect("merge"));
        let probe = probe_json_for_copy(&store, &file).await.expect("probe");
        assert_eq!(attempts(probe), Some(hevc_census::INDEX_ATTEMPTS));
    }
}

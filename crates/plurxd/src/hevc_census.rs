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
//! library: seven concurrent samples of a cold 2160p film cost about a
//! second. The index and Source censuses sample one after another through a
//! held source instead; [`serial_sample_budget`] says how long each may run.
//! A census
//! that fails or overruns records nothing and answers with the stored probe
//! unchanged, which is the copy path's behaviour before this existed. A run
//! with any failed sample is incomplete and can only record a disagreement it
//! actually saw. A failure is not retried for [`RETRY_AFTER_FAILURE`] so a file
//! that cannot be read does not charge every request for the attempt.
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Seek;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::fmp4::InBandParameterSets;
use plurx_core::store::Store;
use plurx_core::transcode::hevc_census::{self, Census};

/// One keyframe copy. A cold NAS seek plus one 4K keyframe is well under a
/// second; this is the ceiling for a stalled mount.
const SAMPLE_WALL_TIME: Duration = Duration::from_secs(5);
/// How long a viewer waits for the whole census: the playback request waits
/// on this at most once per source revision. It bounds the concurrent
/// playback samples and a Source start's serial ones. Background index work
/// has no viewer and is not held to it ([`serial_sample_budget`]).
const CENSUS_BUDGET: Duration = Duration::from_secs(6);
/// One keyframe of the largest source plus its moov.
const SAMPLE_MAX_BYTES: usize = 64 * 1024 * 1024;
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(600);

/// One census per file at a time: concurrent requests for the same title wait
/// for the first and then read its record.
static IN_FLIGHT: LazyLock<Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum CensusScope {
    Playback,
    Index,
    Source,
}

/// Successful verdicts are shared. The two admission paths have different
/// read and execution budgets, so a failure only suppresses its own path.
type FailedRevision = (i64, i64, i64, CensusScope);
static FAILED: LazyLock<Mutex<HashMap<FailedRevision, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The file's stored probe, with its HEVC parameter-set census recorded first
/// when it has none for this revision.
///
/// Every copy path reads its probe through this before building a
/// [`plurx_core::transcode::CopyVideoOptions`], so the decision that keeps or
/// deletes the in-band parameter sets is made from the same record wherever
/// the copy runs. A store error reading the probe is returned; everything
/// about the census itself is best-effort and falls back to the stored probe.
pub(crate) async fn probe_json_for_copy(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Option<String>, StoreError> {
    let probe_json = store.get_file_probe_json(file.id).await?;
    probe_json_for_copy_from(store, file, probe_json).await
}

/// [`probe_json_for_copy`] for a caller that already holds the stored probe
/// (a rolling start reads it with the file and its settings in one
/// statement). The store is touched only when the census must be measured.
pub(crate) async fn probe_json_for_copy_from(
    store: &dyn Store,
    file: &MediaFile,
    probe_json: Option<String>,
) -> Result<Option<String>, StoreError> {
    if !hevc_census::needs_census(file, probe_json.as_deref())
        || recently_failed(file, CensusScope::Playback)
    {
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
    if !hevc_census::needs_census(file, probe_json.as_deref())
        || recently_failed(file, CensusScope::Playback)
    {
        return Ok(probe_json);
    }
    let started = Instant::now();
    let Some(census) = measure(file).await else {
        note_failure(file, CensusScope::Playback);
        return Ok(probe_json);
    };
    record_census(
        store,
        file,
        probe_json,
        census,
        started,
        CensusScope::Playback,
    )
    .await
}

async fn record_census(
    store: &dyn Store,
    file: &MediaFile,
    probe_json: Option<String>,
    census: Census,
    started: Instant,
    scope: CensusScope,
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
            // The row no longer describes the revision measured: a rescan
            // replaced it, or its probe was cleared. The next copy measures
            // the revision it finds.
            tracing::info!(
                file_id = file.id,
                "HEVC parameter-set census not recorded: the file changed while it was measured"
            );
            note_failure(file, scope);
            Ok(probe_json)
        }
        Err(error) => {
            tracing::warn!(file_id = file.id, %error, "recording the HEVC parameter-set census");
            note_failure(file, scope);
            Ok(probe_json)
        }
    }
}

pub(crate) enum IndexCensus {
    Ready,
    Deferred,
    Failed,
}

/// Resolve the HEVC recipe prerequisite under an admitted index source
/// owner. A cluster analysis claim already supplies the shared read budget;
/// the node-local pass supplies its heavy-lane admission and a held source.
pub(crate) async fn ensure_index_census(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<IndexCensus, StoreError> {
    let probe = store.get_file_probe_json(file.id).await?;
    if !hevc_census::needs_census(file, probe.as_deref()) {
        return Ok(IndexCensus::Ready);
    }
    // Foreground measurement may be in progress. Let it finish without
    // holding up its reader or duplicating reads under two owners.
    if recently_failed(file, CensusScope::Index) {
        return Ok(IndexCensus::Deferred);
    }
    let lock = {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        Arc::clone(in_flight.entry(file.id).or_default())
    };
    let answer = async {
        let Ok(_measuring) = lock.try_lock() else {
            return Ok(IndexCensus::Deferred);
        };
        let probe = store.get_file_probe_json(file.id).await?;
        if !hevc_census::needs_census(file, probe.as_deref()) {
            return Ok(IndexCensus::Ready);
        }
        let started = Instant::now();
        let census = match measure_for_index(file).await {
            Ok(census) => census,
            Err(reason) => {
                tracing::debug!(file_id = file.id, %reason, "index census source unavailable");
                return Ok(IndexCensus::Failed);
            }
        };
        let Some(census) = census else {
            if plurx_core::process::bounded::check_cancellation().is_err() {
                return Ok(IndexCensus::Deferred);
            }
            note_failure(file, CensusScope::Index);
            return Ok(IndexCensus::Failed);
        };
        let recorded =
            record_census(store, file, probe, census, started, CensusScope::Index).await?;
        Ok(if hevc_census::needs_census(file, recorded.as_deref()) {
            IndexCensus::Failed
        } else {
            IndexCensus::Ready
        })
    }
    .await;
    forget_census_lock(file.id, &lock);
    answer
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
/// census already measuring the file is waited for rather than duplicated. A run that fails or concludes nothing leaves
/// the stored decision, and the copy's own HEVC trace then refuses a
/// configuration change as `hevc_configuration_unsupported`.
pub(crate) async fn ensure_source_census(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<(), StoreError> {
    let probe = store.get_file_probe_json(file.id).await?;
    if !hevc_census::needs_census(file, probe.as_deref())
        || recently_failed(file, CensusScope::Source)
    {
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
        if !hevc_census::needs_census(file, probe.as_deref())
            || recently_failed(file, CensusScope::Source)
        {
            return Ok(());
        }
        let started = Instant::now();
        match measure_held::<crate::background_jobs::SourceReadBudget>(
            file,
            // A viewer on the receiver waits on the copy this decides.
            plurx_core::process::ChildWork::realtime("HEVC Source census"),
            None,
        )
        .await
        {
            Ok(Some(census)) => {
                record_census(store, file, probe, census, started, CensusScope::Source).await?;
            }
            // As for the index census: an inconclusive complete run is
            // remembered, a cancelled one and an unreadable source are not,
            // so a transient mount fault does not cost the next start its
            // census.
            Ok(None) => {
                if plurx_core::process::bounded::check_cancellation().is_ok() {
                    note_failure(file, CensusScope::Source);
                }
            }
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
///
/// The shared-start qualifier measures through this too and records nothing:
/// it grafts the answer onto its own copy of the probe.
async fn measure_for_index(file: &MediaFile) -> Result<Option<Census>, String> {
    measure_held::<crate::background_jobs::SourceReadBudget>(
        file,
        plurx_core::process::ChildWork::background("HEVC index census"),
        None,
    )
    .await
}

/// What a caller is shown of each sample the census read: where in the film
/// it was taken and the keyframe copy itself.
pub(crate) type SampleObserver<'a> = &'a mut (dyn FnMut(f64, &[u8]) + Send);

struct RehearsalRead<'a, B> {
    budget: Arc<B>,
    observer: SampleObserver<'a>,
}

/// Rehearse a Source census with the viewer's total time limit. The child
/// remains background work, and the caller owns the broker's read budget.
#[cfg(unix)]
pub(crate) async fn measure_for_rehearsal<
    B: crate::source_input::SourceInputByteBudget + 'static,
>(
    file: &MediaFile,
    budget: Arc<B>,
    cancel: tokio_util::sync::CancellationToken,
    observer: SampleObserver<'_>,
    collect_diagnostics: bool,
) -> Result<Option<Census>, String> {
    if !collect_diagnostics && recently_failed(file, CensusScope::Source) {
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
        Ok(_measuring) => {
            plurx_core::process::bounded::cancellable(
                cancel,
                measure_held(
                    file,
                    plurx_core::process::ChildWork::background("HEVC Source rehearsal census"),
                    Some(RehearsalRead { budget, observer }),
                ),
            )
            .await
        }
        Err(_) => Err("source_census_busy".into()),
    };
    forget_census_lock(file.id, &lock);
    answer
}

/// Open a held source through either its usual input path or the
/// rehearsal's cancellable, node-local broker.
async fn measure_held<B: crate::source_input::SourceInputByteBudget + 'static>(
    file: &MediaFile,
    work: plurx_core::process::ChildWork,
    mut rehearsal: Option<RehearsalRead<'_, B>>,
) -> Result<Option<Census>, String> {
    use plurx_core::process::bounded;
    if rehearsal.is_some() {
        bounded::check_cancellation().map_err(|error| error.to_string())?;
    }
    let object = crate::fragment_index_cluster::inspect_source(file).await?;
    let source = crate::fragment_index_cluster::open_source_fence(file, Some(&object)).await?;
    let mime = crate::http::stream::file_content_type(&file.path);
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
        Some(crate::source_input::SourceInput::open_background_held(held, mime, budget).await?)
    } else {
        None
    };
    let result = async {
        // Ordinary background index work keeps its read quota. The Source
        // rehearsal uses the Source census's time and per-sample output
        // bounds, with a broker for cooperative cancellation.
        if let Some(input) = input.as_ref().filter(|_| rehearsal.is_none()) {
            input.seal_read_ceiling(128 * 1024 * 1024)?;
        }
        let started = Instant::now();
        let cancel = bounded::cancellation();
        let mut observations = Vec::new();
        let mut failures = Vec::new();
        let mut timed_out = false;
        let timing_class = if rehearsal.is_some() {
            plurx_core::process::ChildClass::Realtime
        } else {
            work.class
        };
        for at in hevc_census::sample_points(file.duration_ms) {
            let budget = serial_sample_budget(timing_class, started.elapsed());
            let Some(budget) = budget.filter(|_| bounded::check_cancellation().is_ok()) else {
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
            if bounded::check_cancellation().is_ok()
                && source.unchanged().await
                && !input
                    .as_ref()
                    .is_some_and(|input| input.source_read_failed())
            {
                conclude(file, &observations, &failures, timed_out)
            } else {
                None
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

/// How long the next of a held census's serial samples may run, or `None`
/// when the run is over.
///
/// [`CENSUS_BUDGET`] is what a viewer waits for the whole answer, so a Source
/// start's samples share what is left of it. An index census runs for
/// background analysis: nobody waits on it, its reads are paced by source
/// arbitration, and its owner cancels it when playback needs the disk. Each
/// of its samples gets the full [`SAMPLE_WALL_TIME`], the ceiling for a
/// stalled mount, and nothing ends the run early. Held to the viewer's
/// budget, seven serial samples of a 2160p film at one to two seconds each
/// never finished: the run recorded nothing, charged its analysis request an
/// attempt and read the same keyframes again ten minutes later.
fn serial_sample_budget(
    class: plurx_core::process::ChildClass,
    run_elapsed: Duration,
) -> Option<Duration> {
    match class {
        plurx_core::process::ChildClass::Realtime => {
            let remaining = CENSUS_BUDGET.saturating_sub(run_elapsed);
            (!remaining.is_zero()).then(|| remaining.min(SAMPLE_WALL_TIME))
        }
        plurx_core::process::ChildClass::Background => Some(SAMPLE_WALL_TIME),
    }
}

/// One serial sample's ffmpeg. A child that reads through the source broker
/// needs no directory of its own and runs in the daemon's, which is where
/// the source-access policy requires a brokered child to be.
fn serial_sample_command(path: &Path, at_seconds: f64, brokered: bool) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
    command.args(hevc_census::sample_args(path, at_seconds));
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
) -> Result<InBandParameterSets, String> {
    if input_url.is_none() {
        file.rewind().map_err(|error| error.to_string())?;
    }
    #[cfg(unix)]
    let raw_input = Path::new("/dev/fd/3");
    #[cfg(windows)]
    let raw_path;
    #[cfg(windows)]
    let raw_input = if input_url.is_some() {
        Path::new("")
    } else {
        raw_path = crate::ffmpeg::windows_source_path(file)?;
        crate::ffmpeg::verify_windows_source_path(file, &raw_path)?;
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
    }?;
    if let Some(observer) = observer {
        observer(at_seconds, &output.stdout);
    }
    hevc_census::observe(&output.stdout)
}

fn recently_failed(file: &MediaFile, scope: CensusScope) -> bool {
    let mut failed = FAILED.lock().unwrap_or_else(|poison| poison.into_inner());
    failed.retain(|_, at| at.elapsed() < RETRY_AFTER_FAILURE);
    failed.contains_key(&(file.id, file.size, file.mtime, scope))
}

fn note_failure(file: &MediaFile, scope: CensusScope) {
    FAILED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert((file.id, file.size, file.mtime, scope), Instant::now());
}

/// Sample the film and conclude, or `None` when nothing conclusive came back.
async fn measure(file: &MediaFile) -> Option<Census> {
    let mut samples = tokio::task::JoinSet::new();
    for at in hevc_census::sample_points(file.duration_ms) {
        let args = hevc_census::sample_args(&file.path, at);
        samples.spawn(sample(args));
    }
    let deadline = tokio::time::Instant::now() + CENSUS_BUDGET;
    let mut observations = Vec::new();
    let mut failures = Vec::new();
    let mut timed_out = false;
    loop {
        match tokio::time::timeout_at(deadline, samples.join_next()).await {
            Ok(Some(Ok(Ok(observed)))) => observations.push(observed),
            Ok(Some(Ok(Err(reason)))) => failures.push(reason),
            Ok(Some(Err(joined))) => failures.push(joined.to_string()),
            Ok(None) => break,
            Err(_) => {
                samples.abort_all();
                timed_out = true;
                break;
            }
        }
    }
    conclude(file, &observations, &failures, timed_out)
}

/// What a run of samples may record.
///
/// A sample that failed is a part of the film the census did not see, so the
/// run is incomplete whether it failed fast or overran the budget: a later
/// keyframe is exactly where a chunk-encoded film redefines what its opening
/// one repeated. Only a disagreement survives a partial run.
fn conclude(
    file: &MediaFile,
    observations: &[InBandParameterSets],
    failures: &[String],
    timed_out: bool,
) -> Option<Census> {
    let complete = !timed_out && failures.is_empty();
    let census = Census::from_observations(file, observations, complete);
    if census.is_none() {
        tracing::warn!(
            file_id = file.id,
            observed = observations.len(),
            complete,
            failures = ?failures,
            "HEVC parameter-set census was inconclusive; copying with the stored decision"
        );
    } else if !failures.is_empty() {
        tracing::debug!(file_id = file.id, failures = ?failures, "HEVC census samples failed");
    }
    census
}

async fn sample(args: Vec<OsString>) -> Result<InBandParameterSets, String> {
    let output = plurx_core::process::bounded::output(
        crate::ffmpeg::ffmpeg_bin(),
        &args,
        SAMPLE_WALL_TIME,
        SAMPLE_MAX_BYTES,
        // A viewer is waiting on the copy decision this answers.
        plurx_core::process::ChildWork::realtime("HEVC parameter-set census"),
    )
    .await
    .map_err(|error| error.to_string())?;
    observe_sample(output)
}

fn observe_sample(
    output: plurx_core::process::bounded::Output,
) -> Result<InBandParameterSets, String> {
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

    fn hevc_file(path: &std::path::Path, duration_ms: i64) -> MediaFile {
        MediaFile {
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
            .expect("index census");
        let playback = measure(&file).await.expect("playback census");
        // Recipes read the verdict for the measured revision.
        assert_eq!(index.verdict, hevc_census::Verdict::Varying);
        assert_eq!(index.verdict, playback.verdict);
        assert_eq!((index.size, index.mtime), (playback.size, playback.mtime));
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
        let stable_census = measure(&stable).await.expect("stable census");
        assert_eq!(stable_census.verdict, hevc_census::Verdict::Constant);
        let changing_census = measure(&changing).await.expect("changing census");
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
        let census = measure(&changing).await.expect("census");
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
        use InBandParameterSets::*;
        let file = hevc_file_at(std::path::PathBuf::from("/m/film.mkv"));
        let failed = ["ffmpeg exited Some(1): seek failed".to_owned()];
        // Every sample agreed and none failed: agreement.
        assert_eq!(
            conclude(&file, &[MatchSampleEntry, Absent], &[], false).map(|c| c.verdict),
            Some(hevc_census::Verdict::Constant)
        );
        // The opening keyframe agreed but a later one was never seen.
        assert_eq!(conclude(&file, &[MatchSampleEntry], &failed, false), None);
        // Or the budget ran out before it was.
        assert_eq!(conclude(&file, &[MatchSampleEntry], &[], true), None);
        // A disagreement that was seen stands either way.
        assert_eq!(
            conclude(
                &file,
                &[MatchSampleEntry, DifferFromSampleEntry],
                &failed,
                true
            )
            .map(|c| c.verdict),
            Some(hevc_census::Verdict::Varying)
        );
    }

    /// On 2026-11-28 one node recorded 6 of 140 index censuses and another
    /// none of 69: serial samples that each succeeded in a second or two ran
    /// out of the six seconds a viewer waits, with no viewer waiting.
    #[test]
    fn a_background_census_is_not_held_to_the_viewers_budget() {
        use plurx_core::process::ChildClass::{Background, Realtime};
        // Four samples at a second and a half each have used the viewer's
        // budget; the fifth background sample still gets its full time.
        for elapsed in [Duration::ZERO, CENSUS_BUDGET, CENSUS_BUDGET * 5] {
            assert_eq!(
                serial_sample_budget(Background, elapsed),
                Some(SAMPLE_WALL_TIME)
            );
        }
        // A viewer's census keeps the budget it always had.
        assert_eq!(
            serial_sample_budget(Realtime, Duration::ZERO),
            Some(SAMPLE_WALL_TIME)
        );
        assert_eq!(
            serial_sample_budget(Realtime, CENSUS_BUDGET - Duration::from_secs(2)),
            Some(Duration::from_secs(2))
        );
        assert_eq!(serial_sample_budget(Realtime, CENSUS_BUDGET), None);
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

    #[tokio::test]
    async fn an_unreadable_file_records_nothing_and_is_not_retried_at_once() {
        let temp = crate::test_tempdir().expect("tempdir");
        let missing = temp.path().join("gone.mkv");
        let mut file = hevc_file_at(missing);
        file.id = 4191;
        testfixtures::require_ffmpeg();
        assert_eq!(measure(&file).await, None);
        note_failure(&file, CensusScope::Index);
        assert!(recently_failed(&file, CensusScope::Index));
        assert!(!recently_failed(&file, CensusScope::Playback));
        note_failure(&file, CensusScope::Playback);
        assert!(recently_failed(&file, CensusScope::Playback));
        let mut replaced = file.clone();
        replaced.mtime += 1;
        assert!(
            !recently_failed(&replaced, CensusScope::Playback),
            "a new revision is measured afresh"
        );
    }
}

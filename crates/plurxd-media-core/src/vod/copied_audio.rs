//! Copied-audio evidence for indexed copy renditions.
//!
//! A rendition that copies one source audio stream into its fragments beside
//! indexed copied video serves only once that stream's evidence is prepared:
//! every restarted generation verifies and places its audio against it
//! ([`plurx_core::fmp4::CopiedAudioClock`]). Like a missing fragment index,
//! missing evidence refuses the rendition as `vod_index_pending` and queues
//! the one source read that prepares it; the caller keeps its rolling first
//! play. A Source start has no such first play and waits for the read
//! instead, as it does for a cold index
//! ([`VodServe::prepare_source_copied_audio`]). The refusal is made wherever
//! a rendition is built, so a rendition resurrected from disk or built for a
//! successor is held to it too, and a
//! built rendition holds its evidence open for its whole life.
//!
//! The evidence is node-local, under the runtime cache, keyed by the source
//! revision and audio stream. Its format version lives in the header, so a
//! file of an older version is removed and prepared again.

use super::*;
use plurx_core::fmp4::{
    CopiedAudioClock, CopiedAudioCodec, CopiedAudioEvidence, EvidenceError, EvidenceHeader,
    EvidenceStream, EvidenceWriter, UnitRecord,
};
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::io::AsyncBufReadExt;

/// A preparation that failed on the way, not on the source, is not retried
/// before this, so a source the pass cannot read is not reread on every
/// playback attempt. One that failed on what the source holds is not
/// retried for that source revision at all.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

/// The pass is abandoned once ffmpeg reports no packet for this long: a
/// stalled source read must not hold the one pass permit.
const STALL_AFTER: Duration = Duration::from_secs(120);

/// What one rendition's copied audio needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CopiedAudioDemand {
    /// The source audio stream, as ffmpeg's `a:N`.
    ordinal: i64,
    /// The catalogued codec, as ffmpeg names it. The rate comes from the
    /// pass: older catalogue rows do not record it.
    codec: String,
    /// Names the stream's evidence and is checked inside it.
    source: [u8; 32],
}

/// Whether `recipe` copies one source audio stream into the fragments of
/// its indexed copied video, whatever its codec.
pub(super) fn copied_audio_demand(recipe: &Recipe, indexed: bool) -> Option<CopiedAudioDemand> {
    if !indexed || recipe.encoding.is_some() || recipe.audio_excluded {
        return None;
    }
    muxed_copy_demand(
        &recipe.file,
        recipe.aac,
        recipe.audio_index,
        recipe.audio_delivery.as_ref(),
    )
}

/// The same for a muxed copy of `file` whose recipe is not built yet.
fn muxed_copy_demand(
    file: &MediaFile,
    aac: bool,
    audio_index: Option<i64>,
    delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> Option<CopiedAudioDemand> {
    if delivery.map_or(aac, |delivery| {
        delivery.transcodes()
            || matches!(
                delivery.action,
                plurx_core::playback::audio::AudioAction::None
            )
    }) {
        return None;
    }
    let ordinal = delivery
        .map_or(audio_index, |delivery| {
            delivery.delivered_index(audio_index)
        })
        .unwrap_or(0);
    // The copy maps `a:N?`: a stream the file does not have is no audio.
    let stream = file
        .audio_streams
        .iter()
        .find(|stream| stream.index == ordinal)?;
    let mut hash = Sha256::new();
    hash.update(b"plurx:copied-audio-evidence\0");
    for value in [file.id, file.size, file.mtime, ordinal] {
        hash.update(value.to_le_bytes());
    }
    hash.update(stream.codec.as_bytes());
    Some(CopiedAudioDemand {
        ordinal,
        codec: stream.codec.clone(),
        source: hash.finalize().into(),
    })
}

pub(super) fn evidence_root(runtime_cache: &Path) -> PathBuf {
    runtime_cache.join("copied-audio")
}

fn evidence_path(runtime_cache: &Path, demand: &CopiedAudioDemand) -> PathBuf {
    evidence_root(runtime_cache).join(hex::encode(demand.source))
}

/// The prepared evidence for `demand`, or `None` when it must be prepared.
/// Evidence of another version, or damaged, is removed.
pub(super) async fn open_evidence(
    runtime_cache: &Path,
    demand: &CopiedAudioDemand,
) -> Result<Option<Arc<CopiedAudioEvidence>>, String> {
    let path = evidence_path(runtime_cache, demand);
    let source = demand.source;
    let codec = CopiedAudioCodec::from_source(&demand.codec);
    tokio::task::spawn_blocking(move || {
        match CopiedAudioEvidence::open(&path, &source) {
            Ok(evidence) if evidence.header().stream.codec == codec => {
                // Recently used for the playback cache's eviction order.
                let _ = std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .and_then(|file| file.set_modified(SystemTime::now()));
                Ok(Some(Arc::new(evidence)))
            }
            Ok(_) | Err(EvidenceError::Stale { .. } | EvidenceError::Invalid(_)) => {
                match std::fs::remove_file(&path) {
                    Ok(()) => Ok(None),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(format!("removing unusable copied-audio evidence: {error}")),
                }
            }
            Err(EvidenceError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    })
    .await
    .map_err(|error| format!("opening copied-audio evidence: {error}"))?
}

/// Paths remembered as failed or once re-prepared after a mismatch; the
/// oldest is forgotten first.
const REMEMBERED: usize = 4096;

/// A failed preparation, by evidence path: one source revision's stream.
struct Failed {
    at: Instant,
    /// The source cannot be described: not retried for this revision.
    permanent: bool,
    why: String,
}

#[derive(Default)]
struct Preparations {
    /// By evidence path: one pass per stream and runtime cache.
    running: HashSet<PathBuf>,
    failed: HashMap<PathBuf, Failed>,
    /// Evidence already prepared again once after a generation disagreed.
    reprepared: HashMap<PathBuf, Instant>,
}

/// Insert into a remembered map, forgetting its oldest entry when full.
fn remember<V>(map: &mut HashMap<PathBuf, V>, path: PathBuf, value: V, at: impl Fn(&V) -> Instant) {
    if map.len() >= REMEMBERED && !map.contains_key(&path) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, value)| at(value))
            .map(|(path, _)| path.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(path, value);
}

impl Preparations {
    fn fail(&mut self, path: PathBuf, failure: PassFailure) {
        let (permanent, why) = match failure {
            PassFailure::Transient(why) => (false, why),
            PassFailure::Source(why) => (true, why),
        };
        let failed = Failed {
            at: Instant::now(),
            permanent,
            why,
        };
        remember(&mut self.failed, path, failed, |failed| failed.at);
    }

    /// A generation disagreed with `path`'s evidence: prepare it again
    /// once per source revision, then fail that revision for good.
    fn disagreed(&mut self, path: PathBuf, reason: &str) {
        if self.reprepared.contains_key(&path) {
            let why = format!("a generation disagreed with evidence prepared again: {reason}");
            self.fail(path, PassFailure::Source(why));
        } else {
            remember(&mut self.reprepared, path, Instant::now(), |at| *at);
        }
    }

    /// Why `path` is not prepared now, if it failed recently or for good.
    fn refusal(&self, path: &Path) -> Option<(bool, &str)> {
        self.failed
            .get(path)
            .filter(|failed| failed.permanent || failed.at.elapsed() < RETRY_AFTER)
            .map(|failed| (failed.permanent, failed.why.as_str()))
    }
}

/// Why a pass prepared no evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PassFailure {
    /// The read failed or stalled, or the source changed under it.
    Transient(String),
    /// The source's audio cannot be described: another read says the same.
    Source(String),
}

impl std::fmt::Display for PassFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transient(why) | Self::Source(why) => f.write_str(why),
        }
    }
}

impl From<String> for PassFailure {
    fn from(why: String) -> Self {
        Self::Transient(why)
    }
}

impl From<&str> for PassFailure {
    fn from(why: &str) -> Self {
        Self::Transient(why.to_owned())
    }
}

/// The evidence writer refuses what the source holds as invalid data.
fn writing(error: io::Error, what: &str) -> PassFailure {
    let why = format!("{what} copied-audio evidence: {error}");
    if error.kind() == io::ErrorKind::InvalidData {
        PassFailure::Source(why)
    } else {
        PassFailure::Transient(why)
    }
}

/// Ends one path's preparation however its task ends, a panic included.
struct Running {
    path: PathBuf,
    result: Option<Result<(), PassFailure>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        {
            let mut preparations = PREPARATIONS.lock().unwrap_or_else(|e| e.into_inner());
            preparations.running.remove(&self.path);
            let failure = match self.result.take() {
                Some(Ok(())) => None,
                Some(Err(failure)) => Some(failure),
                None => Some(PassFailure::Transient(
                    "the evidence pass panicked".to_owned(),
                )),
            };
            if let Some(failure) = failure {
                preparations.fail(self.path.clone(), failure);
            }
        }
        PASS_ENDED.notify_waiters();
    }
}

static PREPARATIONS: LazyLock<StdMutex<Preparations>> = LazyLock::new(StdMutex::default);
/// One evidence pass reads a whole source; a second at once would compete
/// with it for the same disks.
static PASSES: Semaphore = Semaphore::const_new(1);
/// Wakes the starts that wait for a pass, whichever stream it read.
static PASS_ENDED: Notify = Notify::const_new();

/// One stream's evidence now.
enum Prepared {
    Ready(Arc<CopiedAudioEvidence>),
    /// Its pass is queued or reading the source.
    Running,
    /// Its last pass failed, and is not retried now.
    Failed {
        permanent: bool,
        why: String,
    },
}

/// Why a start that waits for its evidence cannot have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EvidenceWait {
    /// The pass outlasts the start. It goes on for the next one.
    Deadline,
    /// The source's audio cannot be verified, whoever asks.
    Source(String),
    /// The pass could not read the source this time.
    Unavailable(String),
}

impl Shared {
    /// Admit `recipe` only once its copied audio, if any, can be verified.
    pub(super) async fn copied_audio_gate(
        &self,
        recipe: &Recipe,
        indexed: bool,
    ) -> Result<(), String> {
        self.copied_audio_evidence(recipe, indexed).await.map(drop)
    }

    /// The prepared evidence a rendition of `recipe` verifies its copied
    /// audio with, or `None` when it copies none. Missing evidence is the
    /// `vod_index_pending` refusal, and its preparation is started.
    pub(super) async fn copied_audio_evidence(
        &self,
        recipe: &Recipe,
        indexed: bool,
    ) -> Result<Option<Arc<CopiedAudioEvidence>>, String> {
        let Some(demand) = copied_audio_demand(recipe, indexed) else {
            return Ok(None);
        };
        let reason = match self.find_or_prepare(&recipe.file, &demand).await? {
            Prepared::Ready(evidence) => return Ok(Some(evidence)),
            Prepared::Running => "copied audio evidence preparation is running".to_owned(),
            Prepared::Failed { why, .. } => {
                format!("copied audio evidence preparation failed: {why}")
            }
        };
        Err(crate::transcode::vod_refusal_error(
            "vod_index_pending",
            reason,
        ))
    }

    /// `demand`'s evidence: the file, or once it is evicted, a live
    /// rendition's open evidence no generation disagreed with. When there is
    /// neither, the pass that prepares it is started.
    async fn find_or_prepare(
        &self,
        file: &MediaFile,
        demand: &CopiedAudioDemand,
    ) -> Result<Prepared, String> {
        let path = evidence_path(&self.runtime_cache, demand);
        let lasting = PREPARATIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .failed
            .get(&path)
            .filter(|failed| failed.permanent)
            .map(|failed| failed.why.clone());
        if let Some(why) = lasting {
            return Ok(Prepared::Failed {
                permanent: true,
                why,
            });
        }
        if let Some(evidence) = open_evidence(&self.runtime_cache, demand).await? {
            return Ok(Prepared::Ready(evidence));
        }
        // Evicted: a live rendition's open evidence still serves, the same
        // whichever rendition holds it.
        let held = self
            .renditions
            .lock()
            .await
            .iter()
            .filter(|(_, rendition)| {
                rendition.failure().is_none() && !rendition.closed.load(Relaxed)
            })
            .filter_map(|(key, rendition)| Some((key, rendition.copied_audio_evidence.get()?)))
            .filter(|(_, evidence)| {
                evidence.header().stream.source == demand.source && !evidence.disagreed()
            })
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, evidence)| Arc::clone(evidence));
        if let Some(evidence) = held {
            return Ok(Prepared::Ready(evidence));
        }
        let mut preparations = PREPARATIONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((permanent, why)) = preparations.refusal(&path) {
            let why = why.to_owned();
            return Ok(Prepared::Failed { permanent, why });
        }
        preparations.failed.remove(&path);
        if preparations.running.insert(path.clone()) {
            let runtime_cache = self.runtime_cache.clone();
            let file = file.clone();
            let demand = demand.clone();
            tokio::spawn(async move {
                let mut running = Running { path, result: None };
                let _pass = PASSES.acquire().await;
                let result = prepare_evidence(&runtime_cache, &file, &demand, STALL_AFTER).await;
                if let Err(error) = &result {
                    tracing::warn!(
                        target: "plurxd::vodserve",
                        file_id = file.id,
                        %error,
                        "copied audio evidence was not prepared"
                    );
                }
                running.result = Some(result);
            });
        }
        Ok(Prepared::Running)
    }

    /// `demand`'s evidence, waiting for its pass until `deadline`.
    async fn await_evidence(
        &self,
        file: &MediaFile,
        demand: &CopiedAudioDemand,
        deadline: Instant,
    ) -> Result<(), EvidenceWait> {
        loop {
            // Registered before the look, so a pass that ends between the
            // look and the wait still wakes it.
            let mut ended = std::pin::pin!(PASS_ENDED.notified());
            ended.as_mut().enable();
            match self
                .find_or_prepare(file, demand)
                .await
                .map_err(EvidenceWait::Unavailable)?
            {
                Prepared::Ready(_) => return Ok(()),
                Prepared::Failed {
                    permanent: true,
                    why,
                } => return Err(EvidenceWait::Source(why)),
                Prepared::Failed { why, .. } => return Err(EvidenceWait::Unavailable(why)),
                Prepared::Running => {}
            }
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), ended)
                .await
                .map_err(|_| EvidenceWait::Deadline)?;
        }
    }
}

impl VodServe {
    /// Prepare the evidence a Source's muxed copy of `file` needs. A Source
    /// start has no rolling first play to fall back to, so like its cold
    /// index it waits here, before it holds any producer capacity.
    pub(crate) async fn prepare_source_copied_audio(
        &self,
        request: &SessionRequest,
        file: &MediaFile,
        deadline: Instant,
    ) -> Result<(), EvidenceWait> {
        let SessionKind::Copy { aac, .. } = request.kind else {
            return Ok(());
        };
        let Some(demand) = muxed_copy_demand(
            file,
            aac,
            request.audio_index,
            request.audio_delivery.as_ref(),
        ) else {
            return Ok(());
        };
        self.shared.await_evidence(file, &demand, deadline).await
    }

    /// The evidence every copy of `file`'s audio needs, as its earlier plays
    /// left it: a fixture that stores a fragment index stores this too.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn prepare_copied_audio_fixture(&self, file: &MediaFile) {
        for stream in &file.audio_streams {
            let demand =
                muxed_copy_demand(file, false, Some(stream.index), None).expect("a file stream");
            let deadline = Instant::now() + Duration::from_secs(60);
            self.shared
                .await_evidence(file, &demand, deadline)
                .await
                .expect("the fixture's copied audio evidence");
        }
    }
}

/// After a generation of `rendition` failed because its copied audio
/// disagrees with the evidence it holds, remove that evidence, so the next
/// rendition prepares it again from the source. A wrong origin or a muxer
/// defect disagrees with good evidence too: a second disagreement after
/// that one re-preparation fails the source revision for good instead of
/// rereading the source on every playback.
pub(super) async fn discard_disagreeing_evidence(
    shared: &Shared,
    rendition: &Rendition,
    reason: &str,
) {
    if !reason.contains(plurx_core::fmp4::COPIED_AUDIO_MISMATCH) {
        return;
    }
    let Some(demand) = copied_audio_demand(&rendition.recipe, rendition.index.is_some()) else {
        return;
    };
    let Some(evidence) = rendition.copied_audio_evidence.get().cloned() else {
        return;
    };
    evidence.mark_disagreed();
    let path = evidence_path(&shared.runtime_cache, &demand);
    PREPARATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .disagreed(path.clone(), reason);
    let removed = tokio::task::spawn_blocking(move || remove_if_read(&evidence, &path))
        .await
        .map_err(io::Error::other)
        .and_then(|removed| removed);
    match removed {
        Ok(true) => tracing::warn!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            "removed copied-audio evidence a generation disagreed with: {reason}"
        ),
        Ok(false) => {}
        Err(error) => tracing::warn!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            "removing copied-audio evidence a generation disagreed with: {error}"
        ),
    }
}

/// Remove `path` only if it is the file `evidence` was read from: a newer
/// preparation installed there stays.
fn remove_if_read(evidence: &CopiedAudioEvidence, path: &Path) -> io::Result<bool> {
    match evidence.is_file_at(path) {
        Ok(true) => std::fs::remove_file(path).map(|()| true),
        Ok(false) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The source read that prepares `demand`'s evidence: the stream's packets,
/// copied unchanged, hashed by ffmpeg in source order. With `-copyts` the
/// first packet's time is its source PTS, the clock the landing probe reads.
/// A read that makes no progress for `stall` is abandoned.
pub(super) async fn prepare_evidence(
    runtime_cache: &Path,
    file: &MediaFile,
    demand: &CopiedAudioDemand,
    stall: Duration,
) -> Result<(), PassFailure> {
    let root = evidence_root(runtime_cache);
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(|error| format!("creating {}: {error}", root.display()))?;
    let stage = root.join(format!(".stage-{}", uuid::Uuid::new_v4()));
    let result = write_stage(runtime_cache, file, demand, &stage, stall).await;
    let result = match result {
        Ok(()) => tokio::fs::rename(&stage, evidence_path(runtime_cache, demand))
            .await
            .map_err(|error| format!("installing copied-audio evidence: {error}").into()),
        Err(error) => Err(error),
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&stage).await;
    }
    result
}

/// `step`, unless it makes no progress for `stall`.
async fn progressing<T>(
    stall: Duration,
    what: &str,
    step: impl std::future::Future<Output = T>,
) -> Result<T, PassFailure> {
    tokio::time::timeout(stall, step).await.map_err(|_| {
        PassFailure::Transient(format!(
            "{what} made no progress for {} s",
            stall.as_secs_f64()
        ))
    })
}

async fn write_stage(
    runtime_cache: &Path,
    file: &MediaFile,
    demand: &CopiedAudioDemand,
    stage: &Path,
    stall: Duration,
) -> Result<(), PassFailure> {
    let inspect = || {
        progressing(
            stall,
            "inspecting the source",
            crate::fragment_index_cluster::inspect_source(file),
        )
    };
    let before = inspect().await??;
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    command
        .args(["-hide_banner", "-loglevel", "error", "-copyts", "-i"])
        .arg(&file.path)
        .args(["-map", &format!("0:a:{}", demand.ordinal)])
        .args([
            "-c:a",
            "copy",
            "-f",
            "framehash",
            "-hash",
            "sha256",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    let mut child = plurx_core::process::spawn_job_reaped(
        &mut command,
        crate::process_control::ChildWork::background("copied audio evidence"),
    )
    .map_err(|error| format!("spawning the copied-audio evidence pass: {error}"))?;
    let stdout = child
        .take_stdout()
        .ok_or("the copied-audio evidence pass has no stdout")?;
    // Read back too: sealing recognises runs of equal widths from the starts.
    let out = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(stage)
        .map_err(|error| format!("creating copied-audio evidence: {error}"))?;
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let mut reader = FramehashReader::default();
    let mut writer = None;
    let mut out = Some(out);
    // What the source holds is refused only once ffmpeg read it all: a
    // read that also fails may have handed over damaged packets.
    let mut refused = None;
    while let Some(line) = progressing(stall, "the copied-audio evidence pass", lines.next_line())
        .await?
        .map_err(|error| format!("reading the copied-audio evidence pass: {error}"))?
    {
        if refused.is_some() {
            continue;
        }
        let Some(packet) = reader.line(&line)? else {
            continue;
        };
        let written = match &mut writer {
            Some(writer) => Ok(writer),
            None => reader
                .stream(demand)
                .map_err(PassFailure::Source)
                .and_then(|stream| {
                    EvidenceWriter::new(out.take().expect("one writer"), stream)
                        .map_err(|error| writing(error, "starting"))
                })
                .map(|started| writer.insert(started)),
        }
        .and_then(|writer| {
            writer
                .push(packet.pts, packet.duration, packet.record)
                .map_err(|error| writing(error, "writing"))
        });
        match written {
            Ok(()) => {}
            Err(failure @ PassFailure::Source(_)) => refused = Some(failure),
            Err(failure) => return Err(failure),
        }
    }
    let status = progressing(stall, "the copied-audio evidence pass", child.wait())
        .await?
        .map_err(|error| format!("waiting for the copied-audio evidence pass: {error}"))?;
    if !status.success() {
        // A partial read is not evidence.
        return Err(format!("the copied-audio evidence pass exited {status}").into());
    }
    if inspect().await?? != before {
        return Err("the source changed while its audio evidence was prepared".into());
    }
    if let Some(refused) = refused {
        return Err(refused);
    }
    let writer = writer
        .ok_or_else(|| PassFailure::Source("the source audio stream has no packets".into()))?;
    let file = writer.finish().map_err(|error| writing(error, "sealing"))?;
    file.sync_all()
        .map_err(|error| format!("syncing copied-audio evidence: {error}").into())
}

/// ffmpeg's `framehash` text for one stream: header facts, then a packet
/// per line as `stream, dts, pts, duration, size, sha256`, then any side
/// data.
#[derive(Debug, Default)]
pub(super) struct FramehashReader {
    time_base: Option<(u32, u32)>,
    codec: Option<String>,
    rate: Option<u32>,
}

/// One packet of the pass, times in the stream's time base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FramehashPacket {
    pub(super) pts: i64,
    pub(super) duration: i64,
    pub(super) record: UnitRecord,
}

impl FramehashReader {
    pub(super) fn line(&mut self, line: &str) -> Result<Option<FramehashPacket>, String> {
        if let Some(rest) = line.strip_prefix("#tb 0:") {
            let (num, den) = rest.trim().split_once('/').ok_or("unreadable time base")?;
            self.time_base = Some((
                num.trim().parse().map_err(|_| "unreadable time base")?,
                den.trim().parse().map_err(|_| "unreadable time base")?,
            ));
        } else if let Some(rest) = line.strip_prefix("#codec_id 0:") {
            self.codec = Some(rest.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("#sample_rate 0:") {
            self.rate = Some(rest.trim().parse().map_err(|_| "unreadable sample rate")?);
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            let fields: Vec<&str> = line.split(',').map(str::trim).collect();
            let [stream, _dts, pts, duration, size, hash, ..] = fields[..] else {
                return Err(format!("unreadable packet line {line:?}"));
            };
            if stream != "0" {
                return Err("the evidence pass wrote a second stream".to_owned());
            }
            let pts = pts
                .parse()
                .map_err(|_| format!("packet without a source time: {line:?}"))?;
            let size = size
                .parse()
                .map_err(|_| format!("unreadable size {line:?}"))?;
            // A duration the demuxer does not know is 0.
            let duration = duration.parse().unwrap_or(0);
            let record = UnitRecord::from_hex(size, hash)
                .ok_or_else(|| format!("a {size}-byte unit the evidence cannot record"))?;
            return Ok(Some(FramehashPacket {
                pts,
                duration,
                record,
            }));
        }
        Ok(None)
    }

    /// The stream once the first packet arrives, checked against `demand`.
    pub(super) fn stream(&self, demand: &CopiedAudioDemand) -> Result<EvidenceStream, String> {
        let codec = self.codec.as_deref().ok_or("the pass named no codec")?;
        if codec != demand.codec {
            return Err(format!(
                "the stream is {codec}, not the catalogued {}",
                demand.codec
            ));
        }
        Ok(EvidenceStream {
            codec: CopiedAudioCodec::from_source(codec),
            rate: self
                .rate
                .filter(|rate| *rate > 0)
                .ok_or("the pass named no sample rate")?,
            time_base: self
                .time_base
                .filter(|(num, den)| *num > 0 && *den > 0)
                .ok_or("the pass named no time base")?,
            source: demand.source,
        })
    }
}

/// Where source unit 0 of `evidence` sits on the film, in its sample clock.
///
/// The index counts film time from the first video keyframe, whose source
/// PTS is `video` and whose film presentation time is row 0's decode time
/// plus its composition offset. The audio keeps its source distance from
/// that picture, shifted by the file's audio offset. Rounded to the nearest
/// tick; the clock tolerates the source's millisecond rounding. Negative
/// when the audio starts before the picture.
pub(crate) fn copied_audio_origin(
    evidence: &EvidenceHeader,
    video: crate::m7_copy::LandingPacket,
    index: &FragmentIndex,
    audio_offset_ms: i64,
) -> Result<i64, String> {
    audio_film_time(
        evidence.first_pts,
        evidence.stream.time_base,
        evidence.stream.rate,
        video,
        index,
        audio_offset_ms,
    )
}

/// Map a source audio timestamp onto the indexed film clock. Planning and
/// generation must agree even when the first picture is reordered.
pub(super) fn audio_film_time(
    pts: i64,
    time_base: (u32, u32),
    rate: u32,
    video: crate::m7_copy::LandingPacket,
    index: &FragmentIndex,
    audio_offset_ms: i64,
) -> Result<i64, String> {
    let row = index.rows.first().ok_or("the index has no rows")?;
    let cto = row
        .first_cto
        .ok_or("the index has no composition offset for its first picture")?;
    let (an, ad) = time_base;
    let (vn, vd) = video.time_base;
    let ts = i128::from(index.timescale);
    // Seconds as numerator / denominator, all integer.
    let denominator = i128::from(ad) * i128::from(vd) * ts * 1000;
    let numerator = i128::from(pts) * i128::from(an) * i128::from(vd) * ts * 1000
        - i128::from(video.pts) * i128::from(vn) * i128::from(ad) * ts * 1000
        + (i128::from(row.dts) + i128::from(cto)) * i128::from(ad) * i128::from(vd) * 1000
        + i128::from(audio_offset_ms) * i128::from(ad) * i128::from(vd) * ts;
    let scaled = numerator * i128::from(rate);
    let ticks = (2 * scaled + denominator).div_euclid(2 * denominator);
    i64::try_from(ticks).map_err(|_| "copied audio sits beyond any film time".to_owned())
}

/// The clock a generation of `rendition` verifies its copied audio with,
/// or `None` when it copies none. Kept on the rendition after the first
/// generation.
pub(super) async fn copied_audio_clock(
    shared: &Shared,
    rendition: &Rendition,
    retirement: &tokio_util::sync::CancellationToken,
) -> Result<Option<CopiedAudioClock>, String> {
    let Some(demand) = copied_audio_demand(&rendition.recipe, rendition.index.is_some()) else {
        return Ok(None);
    };
    let index = rendition
        .index
        .as_ref()
        .expect("demanded only when indexed");
    rendition
        .copied_audio
        .get_or_try_init(|| async {
            // Every built rendition holds its evidence; only one constructed
            // outside the build reads it here.
            let evidence = match rendition.copied_audio_evidence.get() {
                Some(evidence) => Arc::clone(evidence),
                None => open_evidence(&shared.runtime_cache, &demand)
                    .await?
                    .ok_or("the rendition's copied-audio evidence is no longer kept")?,
            };
            let attested = attested_source_setup(rendition);
            let production = recipe_pipe_args(&rendition.recipe, 0.0, attested);
            let probe = crate::m7_copy::copy_origin_probe_args(&production)
                .ok_or("the copy has no source input to measure its first picture")?;
            let video = crate::m7_copy::measure_film_origin(
                &recipe_program(&rendition.recipe),
                &probe,
                rendition
                    .source
                    .as_ref()
                    .filter(|_| attested)
                    .map(|source| (source, &rendition.recipe.file)),
                &rendition.landing_origin,
                &shared.runtime_cache,
                Some(retirement),
            )
            .await?;
            let origin = copied_audio_origin(
                evidence.header(),
                video,
                index,
                rendition.recipe.file.audio_offset_ms,
            )?;
            Ok::<_, String>(CopiedAudioClock::new(evidence, origin))
        })
        .await
        .cloned()
        .map(Some)
}

/// The plan entry a generation for `at` seeks to. Copied audio starts one
/// video entry earlier: the demuxer drops audio before the keyframe it
/// lands on, so a seek at the target could lose units the target owns. The
/// landing discards the extra entry's video and keeps its audio for placing.
///
/// `audio_offset_ms` delays the copied audio on the film (positive) by
/// reading it from the same seek, so the units owned from the target on
/// come from that much earlier in the source: the seek moves back by it.
pub(crate) fn generation_seek_entry(
    plan: &SegmentPlan,
    at: u32,
    audio_offset_ms: Option<i64>,
) -> u32 {
    let Some(offset_ms) = audio_offset_ms else {
        return at;
    };
    if at == 0 {
        return 0;
    }
    let Some(target) = plan.entry(at) else {
        return at;
    };
    let lead = u64::try_from(offset_ms.max(0))
        .unwrap_or(0)
        .saturating_mul(u64::from(plan.timescale));
    let needed = target.start_ticks.saturating_sub(lead.div_ceil(1000));
    let covering = plan
        .entries
        .iter()
        .filter(|entry| {
            entry.kind == PlanEntryKind::Video && entry.index <= at && entry.start_ticks <= needed
        })
        .map(|entry| entry.index)
        .max()
        .unwrap_or(0);
    if covering == 0 {
        return 0;
    }
    video_entry_at_or_before(plan, covering - 1)
}

/// Evidence is a derived cache: shared playback pressure may remove it, and
/// the next create prepares it again. An open rendition keeps its handle.
pub(super) struct CopiedAudioCache {
    pub(super) root: PathBuf,
}

fn evidence_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn stale_stage(name: &str, metadata: &std::fs::Metadata) -> bool {
    name.strip_prefix(".stage-")
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        && metadata
            .modified()
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= Duration::from_secs(24 * 60 * 60))
}

#[async_trait::async_trait]
impl crate::playback_cache::CacheOwner for CopiedAudioCache {
    async fn candidates(&self) -> io::Result<Vec<crate::playback_cache::CacheCandidate>> {
        let mut entries = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut candidates = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
            if metadata.is_file() && (evidence_name(name) || stale_stage(name, &metadata)) {
                candidates.push(crate::playback_cache::CacheCandidate {
                    path: entry.path(),
                    last_used: metadata.modified()?,
                });
            }
        }
        Ok(candidates)
    }

    async fn evict(&self, candidate: &crate::playback_cache::CacheCandidate) -> io::Result<bool> {
        if candidate.path.parent() != Some(self.root.as_path()) {
            return Ok(false);
        }
        match tokio::fs::remove_file(&candidate.path).await {
            Ok(()) => Ok(true),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
#[path = "copied_audio_tests.rs"]
pub(super) mod tests;

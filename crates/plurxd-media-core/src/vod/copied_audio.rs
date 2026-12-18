//! Copied-audio evidence for indexed copy renditions.
//!
//! A rendition that copies one source audio stream into its fragments beside
//! indexed copied video serves only once that stream's evidence is prepared:
//! every restarted generation verifies and places its audio against it
//! ([`plurx_core::fmp4::CopiedAudioClock`]). Like a missing fragment index,
//! missing evidence refuses the create as `vod_index_pending` and queues the
//! one source read that prepares it; the caller keeps its rolling first play.
//!
//! The evidence is node-local, under the runtime cache, keyed by the source
//! revision and audio stream. Its format version lives in the header, so a
//! file of an older version is removed and prepared again.

use super::*;
use plurx_core::fmp4::{
    CopiedAudioClock, CopiedAudioCodec, CopiedAudioEvidence, EvidenceError, EvidenceHeader,
    EvidenceWriter, UnitRecord,
};
use std::collections::HashMap;
use std::sync::LazyLock;
use tokio::io::AsyncBufReadExt;

/// A failed preparation is not retried before this, so a source the pass
/// cannot read is not reread on every playback attempt.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

/// What one rendition's copied audio needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CopiedAudioDemand {
    /// The source audio stream, as ffmpeg's `a:N`.
    ordinal: i64,
    codec: CopiedAudioCodec,
    rate: u32,
    /// Names the stream's evidence and is checked inside it.
    source: [u8; 32],
}

/// Whether `recipe` copies one source audio stream into the fragments of
/// its indexed copied video. `Err` is the refusal for a copied stream whose
/// units have no fixed duration: a restart could not be verified.
pub(super) fn copied_audio_demand(
    recipe: &Recipe,
    indexed: bool,
) -> Result<Option<CopiedAudioDemand>, String> {
    if !indexed || recipe.encoding.is_some() || recipe.audio_excluded {
        return Ok(None);
    }
    let delivery = recipe.audio_delivery.as_ref();
    if delivery.map_or(recipe.aac, |delivery| {
        delivery.transcodes()
            || matches!(
                delivery.action,
                plurx_core::playback::audio::AudioAction::None
            )
    }) {
        return Ok(None);
    }
    let ordinal = delivery
        .map_or(recipe.audio_index, |delivery| {
            delivery.delivered_index(recipe.audio_index)
        })
        .unwrap_or(0);
    // The copy maps `a:N?`: a stream the file does not have is no audio.
    let Some(stream) = recipe
        .file
        .audio_streams
        .iter()
        .find(|stream| stream.index == ordinal)
    else {
        return Ok(None);
    };
    let rate = stream
        .sample_rate
        .and_then(|rate| u32::try_from(rate).ok())
        .unwrap_or(0);
    let codec = CopiedAudioCodec::from_source(&stream.codec, rate).ok_or_else(|| {
        format!(
            "copied {} audio at {rate} Hz has no fixed unit duration, so a restarted \
             generation's audio cannot be verified",
            stream.codec
        )
    })?;
    let mut hash = Sha256::new();
    hash.update(b"plurx:copied-audio-evidence\0");
    for value in [recipe.file.id, recipe.file.size, recipe.file.mtime, ordinal] {
        hash.update(value.to_le_bytes());
    }
    hash.update(codec.name());
    hash.update(rate.to_le_bytes());
    Ok(Some(CopiedAudioDemand {
        ordinal,
        codec,
        rate,
        source: hash.finalize().into(),
    }))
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
    let (codec, rate) = (demand.codec, demand.rate);
    tokio::task::spawn_blocking(move || {
        match CopiedAudioEvidence::open(&path, &source) {
            Ok(evidence) if evidence.header().codec == codec && evidence.header().rate == rate => {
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

#[derive(Default)]
struct Preparations {
    running: HashSet<[u8; 32]>,
    failed: HashMap<[u8; 32], (Instant, String)>,
}

static PREPARATIONS: LazyLock<StdMutex<Preparations>> = LazyLock::new(StdMutex::default);
/// One evidence pass reads a whole source; a second at once would compete
/// with it for the same disks.
static PASSES: Semaphore = Semaphore::const_new(1);

impl Shared {
    /// Admit `recipe` only once its copied audio, if any, can be verified.
    pub(super) async fn copied_audio_gate(
        &self,
        recipe: &Recipe,
        indexed: bool,
    ) -> Result<(), String> {
        let demand = match copied_audio_demand(recipe, indexed) {
            Ok(Some(demand)) => demand,
            Ok(None) => return Ok(()),
            Err(reason) => {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_source_unsupported",
                    reason,
                ))
            }
        };
        if open_evidence(&self.runtime_cache, &demand).await?.is_some() {
            return Ok(());
        }
        let reason = {
            let mut preparations = PREPARATIONS.lock().unwrap_or_else(|e| e.into_inner());
            match preparations.failed.get(&demand.source) {
                Some((at, why)) if at.elapsed() < RETRY_AFTER => {
                    format!("copied audio evidence preparation failed: {why}")
                }
                _ => {
                    preparations.failed.remove(&demand.source);
                    if preparations.running.insert(demand.source) {
                        let runtime_cache = self.runtime_cache.clone();
                        let file = recipe.file.clone();
                        tokio::spawn(async move {
                            let _pass = PASSES.acquire().await;
                            let result = prepare_evidence(&runtime_cache, &file, &demand).await;
                            let mut preparations =
                                PREPARATIONS.lock().unwrap_or_else(|e| e.into_inner());
                            preparations.running.remove(&demand.source);
                            if let Err(error) = result {
                                tracing::warn!(
                                    target: "plurxd::vodserve",
                                    file_id = file.id,
                                    %error,
                                    "copied audio evidence was not prepared"
                                );
                                preparations
                                    .failed
                                    .insert(demand.source, (Instant::now(), error));
                            }
                        });
                    }
                    "copied audio evidence preparation is running".to_owned()
                }
            }
        };
        Err(crate::transcode::vod_refusal_error(
            "vod_index_pending",
            reason,
        ))
    }
}

/// The source read that prepares `demand`'s evidence: the stream's packets,
/// copied unchanged, hashed by ffmpeg in source order. With `-copyts` the
/// first packet's time is its source PTS, the clock the landing probe reads.
pub(super) async fn prepare_evidence(
    runtime_cache: &Path,
    file: &MediaFile,
    demand: &CopiedAudioDemand,
) -> Result<(), String> {
    let root = evidence_root(runtime_cache);
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(|error| format!("creating {}: {error}", root.display()))?;
    let stage = root.join(format!(".stage-{}", uuid::Uuid::new_v4()));
    let result = write_stage(runtime_cache, file, demand, &stage).await;
    let result = match result {
        Ok(()) => tokio::fs::rename(&stage, evidence_path(runtime_cache, demand))
            .await
            .map_err(|error| format!("installing copied-audio evidence: {error}")),
        Err(error) => Err(error),
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&stage).await;
    }
    result
}

async fn write_stage(
    runtime_cache: &Path,
    file: &MediaFile,
    demand: &CopiedAudioDemand,
    stage: &Path,
) -> Result<(), String> {
    let before = crate::fragment_index_cluster::inspect_source(file).await?;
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
    let (mut child, _job) = crate::process_control::spawn_job_owned(
        &mut command,
        crate::process_control::ChildWork::background("copied audio evidence"),
    )
    .map_err(|error| format!("spawning the copied-audio evidence pass: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or("the copied-audio evidence pass has no stdout")?;
    let out = std::fs::File::create(stage)
        .map_err(|error| format!("creating copied-audio evidence: {error}"))?;
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let mut reader = FramehashReader::default();
    let mut writer = None;
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|error| format!("reading the copied-audio evidence pass: {error}"))?
    {
        let Some((pts, record)) = reader.line(&line)? else {
            continue;
        };
        if writer.is_none() {
            let header = reader.header(demand, pts)?;
            writer = Some(
                EvidenceWriter::new(out.try_clone().map_err(|e| e.to_string())?, header)
                    .map_err(|error| error.to_string())?,
            );
        }
        writer
            .as_mut()
            .expect("created above")
            .push(record)
            .map_err(|error| format!("writing copied-audio evidence: {error}"))?;
    }
    let status = child
        .wait()
        .await
        .map_err(|error| format!("waiting for the copied-audio evidence pass: {error}"))?;
    if !status.success() {
        // A partial read is not evidence.
        return Err(format!("the copied-audio evidence pass exited {status}"));
    }
    if crate::fragment_index_cluster::inspect_source(file).await? != before {
        return Err("the source changed while its audio evidence was prepared".to_owned());
    }
    let writer = writer.ok_or("the source audio stream has no packets")?;
    let file = writer
        .finish()
        .map_err(|error| format!("sealing copied-audio evidence: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("syncing copied-audio evidence: {error}"))
}

/// ffmpeg's `framehash` text for one stream: header facts, then a packet
/// per line as `stream, dts, pts, duration, size, sha256`.
#[derive(Debug, Default)]
pub(super) struct FramehashReader {
    time_base: Option<(u32, u32)>,
    codec: Option<String>,
    rate: Option<u32>,
}

impl FramehashReader {
    pub(super) fn line(&mut self, line: &str) -> Result<Option<(i64, UnitRecord)>, String> {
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
            let [stream, _dts, pts, _duration, size, hash] = fields[..] else {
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
            let record = UnitRecord::from_hex(size, hash)
                .ok_or_else(|| format!("a {size}-byte unit the evidence cannot record"))?;
            return Ok(Some((pts, record)));
        }
        Ok(None)
    }

    /// The header once the first packet arrives, checked against `demand`.
    fn header(&self, demand: &CopiedAudioDemand, first_pts: i64) -> Result<EvidenceHeader, String> {
        let codec = self.codec.as_deref().ok_or("the pass named no codec")?;
        if codec != demand.codec.name() || self.rate != Some(demand.rate) {
            return Err(format!(
                "the stream is {codec} at {:?} Hz, not the catalogued {} at {} Hz",
                self.rate,
                demand.codec.name(),
                demand.rate
            ));
        }
        Ok(EvidenceHeader {
            codec: demand.codec,
            rate: demand.rate,
            units: 0,
            first_pts,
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
/// tick; the clock tolerates the source's millisecond rounding.
pub(super) fn copied_audio_origin(
    evidence: &EvidenceHeader,
    video: crate::m7_copy::LandingPacket,
    index: &FragmentIndex,
    audio_offset_ms: i64,
) -> Result<u64, String> {
    let row = index.rows.first().ok_or("the index has no rows")?;
    let cto = row
        .first_cto
        .ok_or("the index has no composition offset for its first picture")?;
    let (an, ad) = evidence.time_base;
    let (vn, vd) = video.time_base;
    let ts = i128::from(index.timescale);
    // Seconds as numerator / denominator, all integer.
    let denominator = i128::from(ad) * i128::from(vd) * ts * 1000;
    let numerator = i128::from(evidence.first_pts) * i128::from(an) * i128::from(vd) * ts * 1000
        - i128::from(video.pts) * i128::from(vn) * i128::from(ad) * ts * 1000
        + (i128::from(row.dts) + i128::from(cto)) * i128::from(ad) * i128::from(vd) * 1000
        + i128::from(audio_offset_ms) * i128::from(ad) * i128::from(vd) * ts;
    let scaled = numerator * i128::from(evidence.rate);
    let ticks = (2 * scaled + denominator).div_euclid(2 * denominator);
    u64::try_from(ticks).map_err(|_| {
        "copied audio starts before the film's first picture; its first units have no film time"
            .to_owned()
    })
}

/// The clock a generation of `rendition` verifies its copied audio with,
/// or `None` when it copies none. Kept on the rendition after the first
/// generation, so the evidence stays open for its life.
pub(super) async fn copied_audio_clock(
    shared: &Shared,
    rendition: &Rendition,
    retirement: &tokio_util::sync::CancellationToken,
) -> Result<Option<CopiedAudioClock>, String> {
    let Some(demand) = copied_audio_demand(&rendition.recipe, rendition.index.is_some())? else {
        return Ok(None);
    };
    let index = rendition
        .index
        .as_ref()
        .expect("demanded only when indexed");
    rendition
        .copied_audio
        .get_or_try_init(|| async {
            let evidence = open_evidence(&shared.runtime_cache, &demand)
                .await?
                .ok_or("the rendition's copied-audio evidence is no longer kept")?;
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
pub(super) fn generation_seek_entry(plan: &SegmentPlan, at: u32, copies_audio: bool) -> u32 {
    if !copies_audio || at == 0 {
        return at;
    }
    video_entry_at_or_before(plan, at - 1)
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

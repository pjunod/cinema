//! Durable, node-local speaker Atmos renders (`JobKind::SpeakerAtmosPrepare`).
//!
//! A render is the object-rendered stereo WAVE that `speaker_atmos_asset`
//! serves from `speaker-atmos-v1/<file>/<track>/<sha256(source)>.wav`. A
//! discovery that finds none queues one here, so the first play keeps the
//! ordinary soundtrack and later plays use the render.
//!
//! The work follows the split TrueHD preparation: one held, budgeted pass over
//! the original through the source bridge copies the selected soundtrack into
//! node-local staging, and everything after it reads only staging. The node's
//! renderer bundle (the pinned TrueHD object decoder and the reviewed .NET
//! renderer) does the decoding and rendering; this module owns the source
//! fence, every timeline and format check, and the publication. The offline
//! `prepare-cinema-atmos` tool in the same bundle applies the same checks and
//! stays the reference implementation.
//!
//! The bundle lives outside the playback cache, at
//! `<data dir>/tools/cinema-atmos-renderer/current` (or the absolute path in
//! `PLURX_SPEAKER_ATMOS_RENDERER`). Its `SHA256SUMS` must hash to
//! [`RENDERER_MANIFEST_SHA256`] and every listed file must match it; files
//! must not be writable by the service. A node without a verified bundle
//! queues and claims nothing, and playback keeps the ordinary soundtrack.

use crate::{
    background_jobs::{ActiveBackgroundJob, JobFence},
    source_input::SourceInput,
    transcode::{FragmentAdmission, TranscodeManager},
};
use plurx_core::{
    cluster::coordination::ClusterJobAuthority,
    domain::{AudioStream, MediaFile},
    error::StoreError,
    fs_secure::SecureDirectory,
    process::ChildWork,
    store::{
        background_jobs::{
            speaker_atmos_job_key, BackgroundJob, CandidateQuery, ClaimJob, EnqueueJob, JobKind,
            JobPayload, JobRequest, JobSettlement, JobState,
        },
        Store,
    },
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufRead, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

const KIND: JobKind = JobKind::SpeakerAtmosPrepare;

/// `sha256(SHA256SUMS)` of the supported renderer bundle: TrueHDD 0.7.1, the
/// reviewed Cavern renderer (`AtmosProbe.dll`, source f1f905363101) and the
/// private .NET 8.0.20 runtime. A different bundle is not used.
pub(crate) const RENDERER_MANIFEST_SHA256: &str =
    "fdddf815753ae7e19c51859d39b14b0053a33eebbc42c6f43b04e72bd4c9e75e";

/// Cache layout served by `speaker_atmos_asset`. An output-changing renderer
/// upgrade must move to a new profile directory, since a render's name keys
/// only on its source.
pub(crate) const PROFILE_DIR: &str = "speaker-atmos-v1";

const BUNDLE_DIR: &str = "tools/cinema-atmos-renderer/current";
const MANIFEST: &str = "SHA256SUMS";
const MANIFEST_MAX_BYTES: u64 = 256 * 1024;
const TRUEHDD: &str = "decoder/truehdd";
const DOTNET: &str = "runtime/dotnet";
const RENDERER: &str = "AtmosProbe.dll";
/// Renderer output: 48 kHz, two float32 channels.
const WAVE_FRAME_BYTES: u64 = 8;
/// Upper bound of the decoded object master per 48 kHz sample frame: 16
/// channels of 32-bit PCM, plus its metadata, rounded up.
const MASTER_FRAME_BYTES: u64 = 72;
/// TrueHD's maximum elementary stream rate, in bytes per millisecond.
const TRACK_BYTES_PER_MS: u64 = 2_250;
/// A failed render of the same source and bundle is not retried sooner.
const RETRY_AFTER_MS: i64 = 30 * 60 * 1000;
/// Re-verify the bundle for discovery at most this often while unchanged.
const CAPABILITY_TTL: Duration = Duration::from_secs(600);

static CONFIGURED_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Where this daemon's renderer bundle lives; set once from the data dir.
pub(crate) fn configure_bundle_root(data_dir: &Path) {
    let _ = CONFIGURED_ROOT.set(data_dir.join(BUNDLE_DIR));
}

fn bundle_root() -> Option<PathBuf> {
    match std::env::var_os("PLURX_SPEAKER_ATMOS_RENDERER") {
        Some(path) if Path::new(&path).is_absolute() => Some(PathBuf::from(path)),
        Some(_) => None,
        None => CONFIGURED_ROOT.get().cloned(),
    }
}

/// A verified renderer bundle: the absolute programs this node runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Renderer {
    pub(crate) digest: String,
    truehdd: PathBuf,
    dotnet: PathBuf,
    assembly: PathBuf,
}

/// Verify the bundle at `root` against [`RENDERER_MANIFEST_SHA256`].
pub(crate) fn verify_bundle(root: &Path) -> io::Result<Renderer> {
    // SAFETY: geteuid has no preconditions and cannot fail.
    verify_bundle_pinned(root, RENDERER_MANIFEST_SHA256, unsafe { libc::geteuid() })
}

fn verify_bundle_pinned(root: &Path, pin: &str, service: u32) -> io::Result<Renderer> {
    let root = std::fs::canonicalize(root)?;
    let manifest = read_trusted(&root, &root.join(MANIFEST), MANIFEST_MAX_BYTES, service)?;
    if hex::encode(Sha256::digest(&manifest)) != pin {
        return Err(invalid("unsupported speaker Atmos renderer bundle"));
    }
    let manifest = std::str::from_utf8(&manifest).map_err(|_| invalid("bundle manifest"))?;
    let mut listed = std::collections::BTreeSet::new();
    for line in manifest.lines().filter(|line| !line.is_empty()) {
        let (expected, name) = line
            .split_once("  ")
            .ok_or_else(|| invalid("bundle manifest line"))?;
        let name = name.strip_prefix("./").unwrap_or(name);
        let relative = Path::new(name);
        if expected.len() != 64
            || !expected.bytes().all(|byte| byte.is_ascii_hexdigit())
            || name.is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(invalid("bundle manifest entry"));
        }
        let mut file = open_trusted(&root, &root.join(relative), service)?;
        let mut hasher = Sha256::new();
        io::copy(&mut file, &mut hasher)?;
        if hex::encode(hasher.finalize()) != expected.to_ascii_lowercase() {
            return Err(invalid("renderer bundle file does not match its manifest"));
        }
        listed.insert(name.to_owned());
    }
    for required in [TRUEHDD, DOTNET, RENDERER] {
        if !listed.contains(required) {
            return Err(invalid("renderer bundle is incomplete"));
        }
    }
    Ok(Renderer {
        digest: pin.to_owned(),
        truehdd: root.join(TRUEHDD),
        dotnet: root.join(DOTNET),
        assembly: root.join(RENDERER),
    })
}

/// Open a bundle file that resolves inside `root`, is a regular file and is
/// not writable by anyone but its owner, who is not this service (unless the
/// service runs as root).
fn open_trusted(root: &Path, path: &Path, service: u32) -> io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let resolved = std::fs::canonicalize(path)?;
    if !resolved.starts_with(root) || resolved != path {
        return Err(invalid("renderer bundle path leaves the bundle"));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&resolved)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.mode() & 0o022 != 0
        || (service != 0 && metadata.uid() == service)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "renderer bundle files must be read-only to the service",
        ));
    }
    Ok(file)
}

fn read_trusted(root: &Path, path: &Path, limit: u64, service: u32) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_trusted(root, path, service)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("bundle manifest is too large"));
    }
    Ok(bytes)
}

type ManifestIdentity = (u64, u64, i64, i64, u64);

struct Capability {
    root: PathBuf,
    identity: ManifestIdentity,
    checked: Instant,
    renderer: Renderer,
}

static CAPABILITY: Mutex<Option<Capability>> = Mutex::new(None);

fn manifest_identity(root: &Path) -> io::Result<ManifestIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(root.join(MANIFEST))?;
    Ok((
        metadata.dev(),
        metadata.ino(),
        metadata.mtime(),
        metadata.ctime(),
        metadata.size(),
    ))
}

/// This node's verified renderer, if it has one. Discovery uses a recent
/// verification of the unchanged bundle; every job verifies it again.
pub(crate) async fn available() -> Option<Renderer> {
    let root = bundle_root()?;
    tokio::task::spawn_blocking(move || {
        let identity = manifest_identity(&root).ok()?;
        let mut cached = CAPABILITY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(capability) = cached.as_ref().filter(|capability| {
            capability.root == root
                && capability.identity == identity
                && capability.checked.elapsed() < CAPABILITY_TTL
        }) {
            return Some(capability.renderer.clone());
        }
        match verify_bundle(&root) {
            Ok(renderer) => {
                *cached = Some(Capability {
                    root,
                    identity,
                    checked: Instant::now(),
                    renderer: renderer.clone(),
                });
                Some(renderer)
            }
            Err(error) => {
                *cached = None;
                tracing::warn!(%error, "speaker Atmos renderer bundle is unavailable");
                None
            }
        }
    })
    .await
    .ok()
    .flatten()
}

/// Whether a soundtrack can carry objects a speaker render consumes. An
/// unreported profile is unknown, so the job's own probe decides.
pub(crate) fn eligible(stream: &AudioStream) -> bool {
    let atmos = |profile: &Option<String>| {
        profile
            .as_deref()
            .is_none_or(|profile| profile.contains("Atmos"))
    };
    matches!(stream.codec.as_str(), "truehd" | "eac3") && atmos(&stream.profile)
}

/// Queue a render for this source generation when none is ready, queued or
/// recently refused. The caller still answers that no render exists.
pub(crate) async fn request(
    store: &dyn Store,
    node: &str,
    file: &MediaFile,
    track: usize,
    source_object_version: &str,
) -> io::Result<()> {
    if !file.audio_streams.get(track).is_some_and(eligible) || file.size <= 0 {
        return Ok(());
    }
    let Some(renderer) = available().await else {
        return Ok(());
    };
    let audio_index = i64::try_from(track).map_err(io::Error::other)?;
    let key = speaker_atmos_job_key(
        file.id,
        audio_index,
        source_object_version,
        &renderer.digest,
        node,
    );
    let prior = store
        .latest_speaker_atmos_job(&key, node)
        .await
        .map_err(io::Error::other)?;
    let now = crate::state::clock_ms();
    if let Some(job) = prior.as_ref() {
        let settled_long_ago = now.saturating_sub(job.updated_at_ms) >= RETRY_AFTER_MS;
        match job.state {
            // The render was published and has since been removed.
            JobState::Succeeded | JobState::Cancelled => {}
            JobState::Failed
                if settled_long_ago && job.last_error_code.as_deref() != Some(SOURCE_REFUSED) => {}
            _ => return Ok(()),
        }
    }
    let old = prior.as_ref().map_or("", |job| job.id.as_str());
    let request_key = hex::encode(Sha256::digest(format!("{key}:{old}")));
    store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::SpeakerAtmosPrepare {
                file_id: file.id,
                audio_index,
                source_size: file.size,
                source_mtime: file.mtime,
                source_object_version: source_object_version.to_owned(),
                renderer_digest: renderer.digest,
                target_node_id: node.into(),
            },
            dedupe_key: key.clone(),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "speaker-atmos".into(),
                request_id: request_key.clone(),
                request_digest: request_key,
                consumer_kind: "speaker-atmos".into(),
                consumer_ref: key,
                target_node_id: Some(node.into()),
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .map_err(io::Error::other)?;
    crate::state::wake_fragment_analysis();
    Ok(())
}

/// The permanent refusal: this source cannot be rendered by this bundle.
const SOURCE_REFUSED: &str = "speaker_atmos_source_refused";

pub(crate) async fn work_one(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    transcode: &TranscodeManager,
    node: &str,
) -> Result<(), StoreError> {
    if !transcode.fragment_worker_may_start() || !authority.may_execute_job(KIND).await {
        return Ok(());
    }
    let now = crate::state::clock_ms();
    let candidates = store
        .job_candidates(CandidateQuery {
            node_id: node.into(),
            kinds: vec![KIND],
            after: None,
            now_ms: now,
            limit: 16,
            admissible_only: true,
        })
        .await?;
    if candidates.jobs.is_empty() {
        return Ok(());
    }
    // A node whose bundle is gone does not claim; its jobs wait for it.
    if available().await.is_none() {
        return Ok(());
    }
    let Some(admission) = transcode.admit_speaker_atmos().await else {
        return Ok(());
    };
    static BOOT: OnceLock<String> = OnceLock::new();
    let boot = BOOT.get_or_init(|| uuid::Uuid::new_v4().to_string());
    for candidate in candidates.jobs {
        if !authority.may_execute_job(KIND).await {
            break;
        }
        let now = crate::state::clock_ms();
        let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
            store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: node.into(),
                boot_id: boot.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: KIND,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            continue;
        };
        let token = job
            .token
            .clone()
            .ok_or_else(|| StoreError::Task("claimed speaker Atmos render has no token".into()))?;
        let active = ActiveBackgroundJob::start(
            Arc::clone(&store),
            Arc::clone(&authority),
            token,
            deadline,
            KIND,
        )
        .await?;
        let fence = active.fence();
        let admission = Arc::new(admission);
        let keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> = admission.clone();
        let result = plurx_core::process::bounded::with_original_work_keeper(
            keeper,
            prepare_with_pressure(store.as_ref(), &job, &fence, transcode, &admission),
        )
        .await;
        if let Err(error) = result {
            tracing::info!(job_id = %job.id, %error, "speaker Atmos render did not publish");
            let now = crate::state::clock_ms();
            let settlement = match error.kind() {
                io::ErrorKind::Interrupted => JobSettlement::Yield {
                    error_code: Some("foreground_preempted".into()),
                    checkpoint: None,
                    not_before_ms: now.saturating_add(5_000),
                },
                io::ErrorKind::InvalidData => JobSettlement::Fail {
                    error_code: SOURCE_REFUSED.into(),
                },
                _ => JobSettlement::Retry {
                    error_code: "speaker_atmos_render_failed".into(),
                    not_before_ms: now.saturating_add(60_000),
                },
            };
            let settled = fence.settle(settlement).await;
            active.finish().await;
            settled?;
        } else {
            active.finish().await;
        }
        break;
    }
    Ok(())
}

async fn prepare_with_pressure(
    store: &dyn Store,
    job: &BackgroundJob,
    fence: &JobFence,
    transcode: &TranscodeManager,
    admission: &FragmentAdmission,
) -> io::Result<()> {
    let lost = fence.loss_token();
    if transcode.fragment_must_yield(admission)
        || !fence
            .source_may_continue()
            .await
            .map_err(io::Error::other)?
    {
        return Err(interrupted());
    }
    let stop = lost.child_token();
    let work = plurx_core::process::bounded::cancellable(
        stop.clone(),
        prepare_owned(store, job, fence, transcode, &stop),
    );
    tokio::pin!(work);
    let pressure = async {
        let mut tick = tokio::time::interval(Duration::from_millis(300));
        loop {
            tick.tick().await;
            if transcode.fragment_must_yield(admission)
                || !fence.source_may_continue().await.unwrap_or(false)
            {
                return;
            }
        }
    };
    tokio::select! {
        result = &mut work => result,
        () = lost.cancelled() => {
            stop.cancel();
            let _ = work.await;
            Err(interrupted())
        }
        () = pressure => {
            stop.cancel();
            let _ = work.await;
            Err(interrupted())
        }
    }
}

fn interrupted() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "speaker Atmos render yielded its source",
    )
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The file name a render of this source generation is published under.
pub(crate) fn source_key(source_object_version: &str) -> String {
    hex::encode(Sha256::digest(source_object_version.as_bytes()))
}

/// Holds node-local staging and removes it however the attempt ends.
struct Staging<'a> {
    directory: &'a SecureDirectory,
    stage: String,
    wave: String,
}

impl Staging<'_> {
    async fn remove(&self) {
        if let Err(error) = self.directory.remove_child_tree(&self.stage, 64, 2).await {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(%error, "speaker Atmos staging cleanup deferred to cache sweep");
            }
        }
        if let Err(error) = self.directory.unlink_child(&self.wave).await {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(%error, "speaker Atmos staging cleanup deferred to cache sweep");
            }
        }
    }
}

async fn prepare_owned(
    store: &dyn Store,
    job: &BackgroundJob,
    fence: &JobFence,
    transcode: &TranscodeManager,
    stop: &tokio_util::sync::CancellationToken,
) -> io::Result<()> {
    let JobPayload::SpeakerAtmosPrepare {
        file_id,
        audio_index,
        source_size,
        source_mtime,
        source_object_version,
        renderer_digest,
        ..
    } = job.supported_payload().map_err(io::Error::other)?
    else {
        return Err(invalid(
            "speaker Atmos worker received a different job kind",
        ));
    };
    let file = store
        .get_file(file_id)
        .await
        .map_err(io::Error::other)?
        .filter(|file| file.size == source_size && file.mtime == source_mtime)
        .ok_or_else(|| invalid("speaker Atmos source revision expired"))?;
    let track = usize::try_from(audio_index).map_err(|_| invalid("speaker Atmos track"))?;
    if !file.audio_streams.get(track).is_some_and(eligible) {
        return Err(invalid("speaker Atmos track has no object soundtrack"));
    }
    let duration_ms = file
        .duration_ms
        .and_then(|ms| u64::try_from(ms).ok())
        .filter(|&ms| ms > 0)
        .ok_or_else(|| invalid("speaker Atmos source has no duration"))?;
    let root = bundle_root().ok_or_else(|| io::Error::other("no renderer bundle"))?;
    let renderer = tokio::task::spawn_blocking(move || verify_bundle(&root))
        .await
        .map_err(io::Error::other)??;
    if renderer.digest != renderer_digest {
        // A replaced bundle is a new render, queued by the next discovery.
        return Err(invalid("speaker Atmos renderer bundle changed"));
    }
    let runtime = transcode.runtime_cache_dir();
    let directory = SecureDirectory::open(runtime)
        .await?
        .create_child_directory(PROFILE_DIR)
        .await?
        .create_child_directory(&file_id.to_string())
        .await?
        .create_child_directory(&track.to_string())
        .await?;
    let directory_path = runtime
        .join(PROFILE_DIR)
        .join(file_id.to_string())
        .join(track.to_string());
    let publish = format!("{}.wav", source_key(&source_object_version));
    let _publish_pin = crate::playback_cache::pin(&directory_path.join(&publish))?;
    let attempt = uuid::Uuid::new_v4().simple().to_string();
    let staging = Staging {
        directory: &directory,
        stage: format!(".stage-{attempt}"),
        wave: format!(".render-{attempt}.wav"),
    };
    let _stage_pin = crate::playback_cache::pin(&directory_path.join(&staging.stage))?;
    let _wave_pin = crate::playback_cache::pin(&directory_path.join(&staging.wave))?;
    directory.create_child_directory(&staging.stage).await?;
    let render = Render {
        file: &file,
        track,
        duration_ms,
        source_object_version: &source_object_version,
        renderer: &renderer,
        fence,
        stage: directory_path.join(&staging.stage),
        wave: directory_path.join(&staging.wave),
        stop,
    };
    let result = async {
        let frames = render.run().await?;
        if crate::fragment_index_cluster::inspect_source(&file)
            .await
            .map_err(io::Error::other)?
            != source_object_version
        {
            return Err(invalid("speaker Atmos source changed during rendering"));
        }
        if stop.is_cancelled() {
            return Err(interrupted());
        }
        let wave_bytes = frames * WAVE_FRAME_BYTES + 80;
        let reserve = crate::playback_cache::reserve_without_eviction(
            &directory_path.join(&publish),
            wave_bytes,
        )
        .await?;
        if directory
            .rename_child_noreplace(&staging.wave, &publish)
            .await?
        {
            if let Some(reserve) = reserve {
                reserve.commit(directory.child_metadata(&publish).await?.identity.size);
            }
        } else if !complete_wave_path(&directory_path.join(&publish)).await? {
            return Err(io::Error::other("speaker Atmos cache entry is invalid"));
        }
        let result_ref = format!(
            "sa1:{}",
            hex::encode(Sha256::digest(format!(
                "{}:{}",
                renderer.digest,
                source_key(&source_object_version)
            )))
        );
        if !fence
            .publish_speaker_atmos(&source_object_version, &result_ref)
            .await
            .map_err(io::Error::other)?
        {
            return Err(interrupted());
        }
        Ok(())
    }
    .await;
    staging.remove().await;
    result
}

struct Render<'a> {
    file: &'a MediaFile,
    track: usize,
    duration_ms: u64,
    source_object_version: &'a str,
    renderer: &'a Renderer,
    fence: &'a JobFence,
    stage: PathBuf,
    wave: PathBuf,
    stop: &'a tokio_util::sync::CancellationToken,
}

/// What the bridged header probe reports about the selected soundtrack.
#[derive(Debug, PartialEq)]
struct SourceFacts {
    codec: String,
    duration: f64,
}

impl Render<'_> {
    /// Render into `self.wave`, returning its sample frames per channel.
    async fn run(&self) -> io::Result<u64> {
        let facts = self.probe_source().await?;
        let track_path = self.stage.join("track.mka");
        let track_reserve = crate::playback_cache::reserve_without_eviction(
            &track_path,
            self.duration_ms
                .saturating_add(1_000)
                .saturating_mul(TRACK_BYTES_PER_MS)
                .min(u64::try_from(self.file.size).unwrap_or(u64::MAX)),
        )
        .await?;
        self.copy_track(&track_path).await?;
        let (time_base, packets) = self.track_timeline(&track_path).await?;
        let raw = self.stage.join(format!("selected.{}", facts.codec));
        let track_bytes = tokio::fs::metadata(&track_path).await?.len();
        let raw_reserve =
            crate::playback_cache::reserve_without_eviction(&raw, track_bytes).await?;
        self.extract_raw(&track_path, &raw).await?;
        tokio::fs::remove_file(&track_path).await?;
        drop(track_reserve);
        let frame_samples = if facts.codec == "eac3" {
            eac3_frame_samples(&raw).await?
        } else {
            TRUEHD_FRAME_SAMPLES
        };
        let timeline_samples = continuous_timeline(&packets, time_base, frame_samples)?;
        let frames = timeline_samples;
        let (input, command, master_reserve) = if facts.codec == "truehd" {
            let master = self.stage.join("master");
            let reserve = crate::playback_cache::reserve_without_eviction(
                &master,
                frames.saturating_mul(MASTER_FRAME_BYTES),
            )
            .await?;
            self.decode_truehd(&raw, &master).await?;
            tokio::fs::remove_file(&raw).await?;
            drop(raw_reserve);
            (master.with_extension("atmos"), "render-master", reserve)
        } else {
            (raw, "render-joc-track", raw_reserve)
        };
        let wave_reserve = crate::playback_cache::reserve_without_eviction(
            &self.wave,
            frames.saturating_mul(WAVE_FRAME_BYTES).saturating_add(80),
        )
        .await?;
        let rendered = self.render(&input, command).await?;
        drop(master_reserve);
        drop(wave_reserve);
        check_render(&rendered, timeline_samples, facts.duration)?;
        if !complete_wave_path(&self.wave).await? {
            return Err(invalid("incomplete rendered WAVE file"));
        }
        tokio::fs::File::open(&self.wave).await?.sync_all().await?;
        Ok(frames)
    }

    async fn bridge(&self) -> io::Result<SourceInput> {
        let source = crate::fragment_index_cluster::open_source_fence(
            self.file,
            Some(self.source_object_version),
        )
        .await
        .map_err(io::Error::other)?;
        SourceInput::open_background_held(
            source,
            "application/octet-stream",
            self.fence.source_budget(),
        )
        .await
        .map_err(io::Error::other)
    }

    /// Run one child that reads the original through its own bridge.
    async fn bridged(
        &self,
        program: String,
        args: impl FnOnce(&str) -> Vec<String>,
        wall: Duration,
        limit: usize,
        purpose: &'static str,
    ) -> io::Result<plurx_core::process::bounded::Output> {
        if self.stop.is_cancelled() {
            return Err(interrupted());
        }
        let input = self.bridge().await?;
        let mut command = tokio::process::Command::new(program);
        command.args(args(input.url()));
        let output = plurx_core::process::bounded::output_command(
            &mut command,
            wall,
            limit,
            ChildWork::background(purpose),
        )
        .await;
        let closed = input.close_and_wait().await;
        if self.stop.is_cancelled() {
            return Err(interrupted());
        }
        closed.map_err(io::Error::other)?;
        succeeded(output?)
    }

    async fn probe_source(&self) -> io::Result<SourceFacts> {
        let output = self
            .bridged(
                crate::ffmpeg::ffprobe_bin(),
                |url| {
                    [
                        "-v",
                        "error",
                        "-protocol_whitelist",
                        "http,tcp",
                        "-show_entries",
                        "format=duration:stream=codec_type,codec_name,profile,sample_rate,start_time",
                        "-of",
                        "json",
                        url,
                    ]
                    .map(str::to_owned)
                    .to_vec()
                },
                Duration::from_secs(120),
                4 * 1024 * 1024,
                "speaker Atmos source probe",
            )
            .await?;
        source_facts(&output.stdout, self.track)
    }

    async fn copy_track(&self, track_path: &Path) -> io::Result<()> {
        let map = format!("0:a:{}", self.track);
        let destination = track_path.to_string_lossy().into_owned();
        self.bridged(
            crate::ffmpeg::ffmpeg_bin(),
            |url| {
                [
                    "-v",
                    "error",
                    "-nostdin",
                    "-protocol_whitelist",
                    "http,tcp",
                    "-i",
                    url,
                    "-map",
                    &map,
                    "-c",
                    "copy",
                    "-copytb",
                    "1",
                    "-f",
                    "matroska",
                    &destination,
                ]
                .map(str::to_owned)
                .to_vec()
            },
            self.realtime_bound(),
            64 * 1024,
            "speaker Atmos soundtrack copy",
        )
        .await
        .map(drop)
    }

    /// The staged soundtrack's time base and its packet timestamps.
    async fn track_timeline(&self, track_path: &Path) -> io::Result<((u64, u64), Vec<i64>)> {
        let packets_path = self.stage.join("packets.txt");
        let mut command = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin());
        command
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=time_base:packet=pts",
                "-of",
                "compact=p=0",
                "-o",
            ])
            .arg(&packets_path)
            .arg(track_path);
        self.local(&mut command, "speaker Atmos timeline probe")
            .await?;
        let path = packets_path.clone();
        tokio::task::spawn_blocking(move || {
            parse_timeline(io::BufReader::new(std::fs::File::open(path)?))
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn extract_raw(&self, track_path: &Path, raw: &Path) -> io::Result<()> {
        let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
        command
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(track_path)
            .args(["-map", "0:a:0", "-c", "copy", "-f", "data"])
            .arg(raw);
        // The data muxer warns about repeated millisecond timestamps of
        // 40-sample TrueHD frames; only the exit status decides.
        let output = plurx_core::process::bounded::output_command(
            &mut command,
            self.realtime_bound(),
            256 * 1024,
            ChildWork::background("speaker Atmos soundtrack extract"),
        )
        .await?;
        if !output.status.success() {
            return Err(io::Error::other("speaker Atmos soundtrack extract failed"));
        }
        Ok(())
    }

    async fn decode_truehd(&self, raw: &Path, master: &Path) -> io::Result<()> {
        let mut command = tokio::process::Command::new(&self.renderer.truehdd);
        command
            .args([
                "decode",
                "--presentation",
                "3",
                "--strict",
                "--json",
                "--no-estimate-progress",
                "--output-path",
            ])
            .arg(master)
            .arg(raw);
        let output = plurx_core::process::bounded::output_command_bundle_env(
            &mut command,
            self.realtime_bound(),
            1024 * 1024,
            ChildWork::background("speaker Atmos TrueHD object decode"),
            &[],
        )
        .await?;
        check_truehd_decode(&succeeded(output)?.stdout)
    }

    async fn render(&self, input: &Path, command_name: &str) -> io::Result<serde_json::Value> {
        let report = self.stage.join("render.json");
        let mut command = tokio::process::Command::new(&self.renderer.dotnet);
        command
            .arg(&self.renderer.assembly)
            .arg(command_name)
            .arg("--input")
            .arg(input)
            .arg("--output")
            .arg(&self.wave)
            .arg("--report")
            .arg(&report);
        let threads = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(2);
        let environment = [
            ("DOTNET_PROCESSOR_COUNT", threads.to_string().into()),
            ("DOTNET_EnableDiagnostics", "0".into()),
            ("DOTNET_CLI_TELEMETRY_OPTOUT", "1".into()),
            ("HOME", self.stage.clone().into_os_string()),
        ]
        .map(|(key, value): (&str, std::ffi::OsString)| (key.to_owned(), value));
        let output = plurx_core::process::bounded::output_command_bundle_env(
            &mut command,
            self.realtime_bound(),
            1024 * 1024,
            ChildWork::background("speaker Atmos render"),
            &environment,
        )
        .await?;
        succeeded(output)?;
        let report = tokio::fs::read(&report).await?;
        serde_json::from_slice(&report).map_err(|_| invalid("speaker Atmos render report"))
    }

    async fn local(
        &self,
        command: &mut tokio::process::Command,
        purpose: &'static str,
    ) -> io::Result<plurx_core::process::bounded::Output> {
        if self.stop.is_cancelled() {
            return Err(interrupted());
        }
        succeeded(
            plurx_core::process::bounded::output_command(
                command,
                self.realtime_bound(),
                64 * 1024,
                ChildWork::background(purpose),
            )
            .await?,
        )
    }

    /// Every step runs well under real time; allow three times the title.
    fn realtime_bound(&self) -> Duration {
        Duration::from_millis(self.duration_ms.saturating_mul(3)).max(Duration::from_secs(600))
    }
}

/// Under `-v error` any diagnostic is an error, even when the tool exits zero.
fn succeeded(
    output: plurx_core::process::bounded::Output,
) -> io::Result<plurx_core::process::bounded::Output> {
    if !output.status.success() || output.stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
        return Err(io::Error::other(format!(
            "speaker Atmos helper failed: {}",
            String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(512)]).trim()
        )));
    }
    Ok(output)
}

const TRUEHD_FRAME_SAMPLES: u64 = 40;

fn source_facts(json: &[u8], track: usize) -> io::Result<SourceFacts> {
    #[derive(serde::Deserialize)]
    struct Probe {
        streams: Vec<Stream>,
        format: Format,
    }
    #[derive(serde::Deserialize)]
    struct Stream {
        codec_type: String,
        codec_name: Option<String>,
        profile: Option<String>,
        sample_rate: Option<String>,
        start_time: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Format {
        duration: String,
    }
    let probe: Probe =
        serde_json::from_slice(json).map_err(|_| invalid("speaker Atmos source probe"))?;
    let audio = probe
        .streams
        .iter()
        .filter(|stream| stream.codec_type == "audio")
        .nth(track)
        .ok_or_else(|| invalid("speaker Atmos track is missing"))?;
    let video = probe
        .streams
        .iter()
        .find(|stream| stream.codec_type == "video")
        .ok_or_else(|| invalid("speaker Atmos source has no video"))?;
    let starts_at_zero = |stream: &Stream| {
        stream
            .start_time
            .as_deref()
            .and_then(|start| start.parse::<f64>().ok())
            == Some(0.0)
    };
    if !starts_at_zero(audio) || !starts_at_zero(video) {
        return Err(invalid("source audio and video must both start at zero"));
    }
    if audio.sample_rate.as_deref() != Some("48000") {
        return Err(invalid("source audio must use 48 kHz"));
    }
    let codec = audio.codec_name.clone().unwrap_or_default();
    match codec.as_str() {
        "truehd" if audio.profile.as_deref() == Some("Dolby TrueHD + Dolby Atmos") => {}
        "truehd" => return Err(invalid("source TrueHD track has no Atmos presentation")),
        "eac3" => {}
        _ => return Err(invalid("selected track has no supported Atmos codec")),
    }
    let duration = probe
        .format
        .duration
        .parse::<f64>()
        .ok()
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .ok_or_else(|| invalid("speaker Atmos source has no duration"))?;
    Ok(SourceFacts { codec, duration })
}

/// Parse `ffprobe -show_entries stream=time_base:packet=pts -of compact=p=0`.
fn parse_timeline(reader: impl BufRead) -> io::Result<((u64, u64), Vec<i64>)> {
    let mut time_base = None;
    let mut packets = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let line = line.trim();
        if let Some(value) = line.strip_prefix("time_base=") {
            let (numerator, denominator) = value
                .split_once('/')
                .ok_or_else(|| invalid("speaker Atmos time base"))?;
            time_base = Some((
                numerator
                    .parse()
                    .map_err(|_| invalid("speaker Atmos time base"))?,
                denominator
                    .parse()
                    .map_err(|_| invalid("speaker Atmos time base"))?,
            ));
        } else if let Some(value) = line.strip_prefix("pts=") {
            packets.push(
                value
                    .parse()
                    .map_err(|_| invalid("missing audio packet timestamp"))?,
            );
        } else if !line.is_empty() {
            return Err(invalid("missing audio packet timestamp"));
        }
    }
    Ok((
        time_base.ok_or_else(|| invalid("speaker Atmos time base"))?,
        packets,
    ))
}

/// Compare packet timestamps to the render grid within one container tick,
/// returning the timeline's length in 48 kHz samples.
fn continuous_timeline(
    packets: &[i64],
    (numerator, denominator): (u64, u64),
    frame_samples: u64,
) -> io::Result<u64> {
    if numerator == 0 || denominator == 0 || numerator.saturating_mul(1000) > denominator {
        return Err(invalid("unsupported source timestamp precision"));
    }
    let step = u128::from(numerator) * 48_000;
    let denominator = u128::from(denominator);
    let mut expected: u128 = 0;
    for &pts in packets {
        let pts = u128::try_from(pts)
            .map_err(|_| invalid("source audio timestamps are discontinuous"))?;
        if (pts * step).abs_diff(expected * denominator) > step {
            return Err(invalid("source audio timestamps are discontinuous"));
        }
        expected += u128::from(frame_samples);
    }
    if expected == 0 {
        return Err(invalid("source audio timeline is unavailable"));
    }
    u64::try_from(expected).map_err(|_| invalid("source audio timeline is unavailable"))
}

async fn eac3_frame_samples(raw: &Path) -> io::Result<u64> {
    use tokio::io::AsyncReadExt;
    let mut header = [0_u8; 6];
    tokio::fs::File::open(raw)
        .await?
        .read_exact(&mut header)
        .await
        .map_err(|_| invalid("E-AC-3 does not begin with a sync frame"))?;
    eac3_samples_from_header(&header)
}

fn eac3_samples_from_header(header: &[u8; 6]) -> io::Result<u64> {
    if !header.starts_with(&[0x0b, 0x77]) {
        return Err(invalid("E-AC-3 does not begin with a sync frame"));
    }
    Ok([1, 2, 3, 6][usize::from((header[4] >> 4) & 3)] * 256)
}

fn check_truehd_decode(stdout: &[u8]) -> io::Result<()> {
    let result: serde_json::Value =
        serde_json::from_slice(stdout).map_err(|_| invalid("TrueHD object decode report"))?;
    let presentations = result["presentations"].as_array();
    let complete = result["skippedFrames"] == 0
        && result["concealedFrames"] == 0
        && presentations.is_some_and(|presentations| {
            presentations.len() == 1
                && presentations[0]["index"] == 3
                && presentations[0]["segments"]
                    .as_array()
                    .is_some_and(|segments| {
                        segments.len() == 1
                            && segments[0]["objects"].as_i64().is_some_and(|n| n > 0)
                    })
        });
    if complete {
        Ok(())
    } else {
        Err(invalid(
            "TrueHD object presentation is incomplete or changes layout",
        ))
    }
}

fn check_render(
    report: &serde_json::Value,
    timeline_samples: u64,
    duration: f64,
) -> io::Result<()> {
    if report["object_metadata_consumed"] != true {
        return Err(invalid("render did not consume object metadata"));
    }
    let count = report["output"]["samples_per_channel"]
        .as_u64()
        .ok_or_else(|| invalid("speaker Atmos render report"))?;
    if count != timeline_samples || (count as f64 / 48_000.0 - duration).abs() > 1.0 {
        return Err(invalid(
            "rendered audio duration differs from the movie timeline",
        ));
    }
    Ok(())
}

async fn complete_wave_path(path: &Path) -> io::Result<bool> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        use std::os::unix::fs::OpenOptionsExt;
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let mut header = Vec::with_capacity(104);
        file.take(104).read_to_end(&mut header)?;
        Ok(metadata.is_file() && complete_wave(&header, metadata.len()))
    })
    .await
    .map_err(io::Error::other)?
}

/// The fixed stereo float WAVE format the renderer emits (RIFF or RF64).
fn complete_wave(header: &[u8], file_len: u64) -> bool {
    let u32_at = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap_or_default());
    let u64_at = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap_or_default());
    let u16_at = |at: usize| u16::from_le_bytes(header[at..at + 2].try_into().unwrap_or_default());
    if header.len() < 68 || &header[8..12] != b"WAVE" {
        return false;
    }
    let (total, offset, length) = if &header[..4] == b"RIFF" {
        (u64::from(u32_at(4)) + 8, 12, u64::from(u32_at(64)))
    } else if &header[..4] == b"RF64"
        && header.len() == 104
        && &header[12..20] == b"ds64\x1c\x00\x00\x00"
    {
        let (riff, length, samples) = (u64_at(20), u64_at(28), u64_at(36));
        if samples.checked_mul(8) != Some(length) {
            return false;
        }
        (riff + 8, 48, length)
    } else {
        return false;
    };
    if header.len() < offset + 56 {
        return false;
    }
    let format = (
        u16_at(offset + 8),
        u16_at(offset + 10),
        u32_at(offset + 12),
        u32_at(offset + 16),
        u16_at(offset + 20),
        u16_at(offset + 22),
        u16_at(offset + 24),
        u16_at(offset + 26),
        u32_at(offset + 28),
    );
    &header[offset..offset + 8] == b"fmt \x28\x00\x00\x00"
        && format == (0xfffe, 2, 48_000, 384_000, 8, 32, 22, 32, 3)
        && header[offset + 32..offset + 48] == hex_literal("0300000000001000800000aa00389b71")
        && &header[offset + 48..offset + 52] == b"data"
        && length > 0
        && length % 8 == 0
        && total == file_len
        && file_len == offset as u64 + 56 + length
}

fn hex_literal(text: &str) -> [u8; 16] {
    let mut bytes = [0_u8; 16];
    if let Ok(decoded) = hex::decode(text) {
        bytes.copy_from_slice(&decoded);
    }
    bytes
}

#[cfg(test)]
mod tests;

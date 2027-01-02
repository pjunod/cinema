//! Progressive foreign-speech translation over durable source and core fences.
pub mod config;
pub mod cue_lease;
pub mod manager;
pub mod profile;
mod promotion;
mod read_attestation;
pub(crate) use read_attestation::ReadPreparationSlot;
pub mod head;
pub mod runtime;
pub mod sweep;
pub mod ttfc;

use crate::{api_error::ApiError, subtitle_models::artifacts};
use plurx_core::{
    domain::MediaFile,
    error::StoreError,
    store::{
        background_jobs::JobKind,
        subtitle_translation::{SourceProofKind, TranslationProfile},
        subtitle_translation_read::{TranslationQuery, TranslationRead},
    },
};
#[cfg(feature = "test-support")]
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::{Notify, RwLock};

struct Adopted {
    revision: plurx_core::store::subtitle_translation::SourceRevision,
    identity: plurx_core::fs_secure::FileIdentity,
    key: String,
}

pub struct Runtime {
    sources: RwLock<VecDeque<Arc<runtime::VerifiedSource>>>,
    promotions: std::sync::Mutex<promotion::Promotions>,
    /// Digest-holding assets this boot joined: a promoted provisional asset
    /// an earlier boot attested, joined with this boot's complete digest or
    /// as an unconfirmed binding, or a full-digest asset joined unconfirmed.
    /// Each records the held revision and identity and the asset's key, and
    /// is kept per file, so a re-held source of the same object still vouches.
    adopted: std::sync::Mutex<VecDeque<Adopted>>,
    reads: Arc<read_attestation::ReadAttestations>,
    /// GPU engines that failed an attempt since boot, by engine digest and
    /// model. The retried job runs on the CPU engine until the model is
    /// verified again, or until the CPU engine reproduces the failure.
    failed_accelerators: std::sync::Mutex<FailedAccelerators>,
    killed_accelerators: std::sync::Mutex<KilledAccelerators>,
    /// Wakes the viewer lane, which also schedules.
    pub wake: Notify,
    /// Wakes the background lane: a finish range or a text model operation
    /// was queued.
    pub background_wake: Notify,
    /// Time to first cue of this boot's viewer work, audio and text.
    pub ttfc: ttfc::Ttfc,
    /// First captions shown until the real range at the playhead lands.
    pub heads: head::Heads,
    /// Cue read leases this node holds, reused across a viewer's polls.
    pub cue_leases: cue_lease::CueLeases,
    operation_cursor: RwLock<Option<String>>,
    candidate_cursor: RwLock<Option<plurx_core::store::background_jobs::CandidateCursor>>,
    /// The background lane's own place in the same candidates.
    finish_cursor: RwLock<Option<plurx_core::store::background_jobs::CandidateCursor>>,
    /// Held while the viewer lane waits for or runs a job, so that no finish
    /// queues behind it and takes the heavy turn the moment it ends.
    viewer_running: tokio::sync::Mutex<()>,
    turn: std::sync::atomic::AtomicUsize,
    maintenance_at: std::sync::atomic::AtomicI64,
}
const ACCELERATOR_PREFIX: &str = "accelerator_";
/// The engine's own file is gone, replaced or could not be made ready to run.
/// Unlike the codes [`recognizer_stage_error`] marks, no other stage has them.
const ENGINE_FILE_CODES: [&str; 2] = ["packaged_engine_changed", "engine_staging_failed"];

/// A GPU child something else ended by SIGKILL: the system, most likely for
/// memory, or an operator from Activity. Its own runner's kills are reported as
/// a timeout or an interruption.
pub(crate) const KILLED: &str = "inference_killed";
/// How long a killed engine is left alone, and how many kills since boot end
/// its use: by then the engine may be what the node has no room for.
const KILLED_PAUSE: std::time::Duration = std::time::Duration::from_secs(600);
const KILLED_LIMIT: u32 = 3;
type KilledAccelerators = std::collections::BTreeMap<(String, String), (u32, tokio::time::Instant)>;

/// Log how a recognizer child that did not succeed ended, and name its code.
pub(crate) fn recognizer_exit(
    device: artifacts::RecognizerDevice,
    status: std::process::ExitStatus,
    stderr: &[u8],
) -> &'static str {
    let text = String::from_utf8_lossy(stderr);
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    let last: String = last.unwrap_or_default().trim().chars().take(200).collect();
    tracing::warn!(device = device.name(), %status, last, "speech engine did not finish");
    if device != artifacts::RecognizerDevice::Cpu
        && plurxd_media::ffmpeg_process::killed_externally(status)
    {
        return KILLED;
    }
    "inference_failed"
}

/// For each demoted GPU engine and model: the job and failure code that would
/// clear it if the CPU engine reproduced them, when the failure could have
/// been the content's or the node's.
type FailedAccelerators = std::collections::BTreeMap<(String, String), Option<(String, String)>>;

/// Mark what a recognizer stage returned: on a GPU engine, anything that went
/// wrong there short of an interruption is the accelerator's failure, its
/// unusable output included. The same codes from decoding or publication are
/// not marked, and do not take the engine out of use.
pub(crate) fn recognizer_stage_error(
    device: artifacts::RecognizerDevice,
    error: StoreError,
) -> StoreError {
    match &error {
        StoreError::Task(reason)
            if device != artifacts::RecognizerDevice::Cpu
                && matches!(
                    reason.as_str(),
                    "inference_failed"
                        | KILLED
                        | "inference_timeout"
                        | "output_invalid"
                        | "output_too_large"
                ) =>
        {
            StoreError::Task(format!("{ACCELERATOR_PREFIX}{reason}"))
        }
        _ => error,
    }
}

impl Runtime {
    /// Whether the viewer lane waits for or runs a job right now.
    pub(crate) fn viewer_is_running(&self) -> bool {
        self.viewer_running.try_lock().is_err()
    }

    pub fn try_borrow_read_preparation_slot(&self) -> Option<ReadPreparationSlot> {
        self.reads.try_borrow_slot()
    }

    pub(crate) fn new() -> Self {
        Self {
            sources: RwLock::new(VecDeque::new()),
            promotions: std::sync::Mutex::new(promotion::Promotions::default()),
            adopted: std::sync::Mutex::new(VecDeque::new()),
            reads: read_attestation::ReadAttestations::new(),
            failed_accelerators: std::sync::Mutex::default(),
            killed_accelerators: std::sync::Mutex::default(),
            operation_cursor: RwLock::new(None),
            candidate_cursor: RwLock::new(None),
            finish_cursor: RwLock::new(None),
            viewer_running: tokio::sync::Mutex::new(()),
            turn: std::sync::atomic::AtomicUsize::new(0),
            maintenance_at: std::sync::atomic::AtomicI64::new(0),
            wake: Notify::new(),
            background_wake: Notify::new(),
            ttfc: ttfc::Ttfc::default(),
            heads: head::Heads::default(),
            cue_leases: cue_lease::CueLeases::default(),
        }
    }
    fn killed_accelerators(&self) -> std::sync::MutexGuard<'_, KilledAccelerators> {
        self.killed_accelerators
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn failed_accelerators(&self) -> std::sync::MutexGuard<'_, FailedAccelerators> {
        self.failed_accelerators
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(crate) fn accelerator_failed(&self, engine_sha256: &str, model_id: &str) -> bool {
        let key = (engine_sha256.to_owned(), model_id.to_owned());
        self.failed_accelerators().contains_key(&key)
            || self
                .killed_accelerators()
                .get(&key)
                .is_some_and(|(_, until)| tokio::time::Instant::now() < *until)
    }
    /// Record that something else killed the engine: it is out of use for the
    /// returned pause, or until the model is verified again after too many.
    pub(crate) fn record_accelerator_killed(
        &self,
        engine_sha256: &str,
        model_id: &str,
    ) -> Option<std::time::Duration> {
        let key = (engine_sha256.to_owned(), model_id.to_owned());
        let until = tokio::time::Instant::now() + KILLED_PAUSE;
        let kills = {
            let mut killed = self.killed_accelerators();
            let entry = killed.entry(key).or_insert((0, until));
            *entry = (entry.0 + 1, until);
            entry.0
        };
        if kills < KILLED_LIMIT {
            return Some(KILLED_PAUSE);
        }
        self.record_accelerator_failure(engine_sha256, model_id);
        None
    }
    pub(crate) fn record_accelerator_failure(&self, engine_sha256: &str, model_id: &str) {
        self.failed_accelerators()
            .insert((engine_sha256.to_owned(), model_id.to_owned()), None);
    }
    pub(crate) fn clear_accelerator_failure(&self, engine_sha256: &str, model_id: &str) {
        let key = (engine_sha256.to_owned(), model_id.to_owned());
        self.failed_accelerators().remove(&key);
        self.killed_accelerators().remove(&key);
    }
    /// The error of job `job_id`'s attempt on `engine`. A failure a GPU
    /// engine's recognizer stage marked ([`recognizer_stage_error`]), or a GPU
    /// engine whose file cannot be run ([`ENGINE_FILE_CODES`]), takes the
    /// engine out of use for the model; the job is retried, not failed. When
    /// the retry on the CPU engine returns the same code, the content or the
    /// node caused it and the engine is back in use.
    pub(crate) fn attempt_error(
        &self,
        engine: &crate::subtitle_models::artifacts::Engine,
        model_id: &str,
        job_id: &str,
        error: StoreError,
    ) -> StoreError {
        if engine.device == crate::subtitle_models::artifacts::RecognizerDevice::Cpu {
            self.cpu_attempt_error(model_id, job_id, &error);
            return error;
        }
        self.gpu_attempt_error(
            &engine.binary_sha256,
            engine.device.name(),
            model_id,
            job_id,
            error,
        )
    }
    fn cpu_attempt_error(&self, model_id: &str, job_id: &str, error: &StoreError) {
        let StoreError::Task(reason) = error else {
            return;
        };
        self.failed_accelerators().retain(|(_, model), content| {
            model != model_id
                || !content
                    .as_ref()
                    .is_some_and(|(job, code)| job == job_id && code == reason)
        });
    }
    fn gpu_attempt_error(
        &self,
        engine_sha256: &str,
        device: &str,
        model_id: &str,
        job_id: &str,
        error: StoreError,
    ) -> StoreError {
        let StoreError::Task(reason) = &error else {
            return error;
        };
        let error = if ENGINE_FILE_CODES.contains(&reason.as_str()) {
            StoreError::Task(format!("{ACCELERATOR_PREFIX}{reason}"))
        } else {
            error
        };
        let StoreError::Task(reason) = &error else {
            return error;
        };
        let Some(code) = reason.strip_prefix(ACCELERATOR_PREFIX) else {
            return error;
        };
        tracing::warn!(
            device,
            model = model_id,
            reason = %reason,
            "GPU speech engine failed; retrying on the CPU engine"
        );
        if code == KILLED {
            self.record_accelerator_killed(engine_sha256, model_id);
            return error;
        }
        let key = (engine_sha256.to_owned(), model_id.to_owned());
        // A copy of the engine that could not be staged may be a full disk.
        if matches!(
            code,
            "output_invalid" | "output_too_large" | "engine_staging_failed"
        ) {
            // A crash or timeout already recorded stays the engine's.
            self.failed_accelerators()
                .entry(key)
                .or_insert_with(|| Some((job_id.to_owned(), code.to_owned())));
        } else {
            self.failed_accelerators().insert(key, None);
        }
        error
    }
    fn adopted(&self) -> std::sync::MutexGuard<'_, VecDeque<Adopted>> {
        self.adopted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    /// Record that `source` joined the digest-holding asset keyed by `key`:
    /// the store accepted this boot's binding to it, with the complete digest
    /// this boot hashed or as an unconfirmed binding awaiting its re-proof.
    pub(crate) fn adopt(&self, source: &runtime::VerifiedSource, key: &str) {
        let mut adopted = self.adopted();
        adopted.retain(|known| known.key != key);
        adopted.push_back(Adopted {
            revision: source.revision().clone(),
            identity: source.identity(),
            key: key.to_owned(),
        });
        while adopted.len() > 64 {
            adopted.pop_front();
        }
    }
    /// Forget the asset keyed by `key`: its re-proof found another digest,
    /// so this boot's held object no longer vouches for it.
    pub(crate) fn unadopt(&self, key: &str) {
        self.adopted().retain(|known| known.key != key);
    }
    /// Whether the held `source` proves an asset keyed by `key` under
    /// `proof`: on its own, or as the same held object that joined that
    /// digest-holding asset.
    pub(crate) fn vouches(
        &self,
        source: &runtime::VerifiedSource,
        proof: SourceProofKind,
        key: &str,
    ) -> bool {
        source.vouches(proof, key)
            || self.adopted().iter().any(|known| {
                known.key == key
                    && known.revision == *source.revision()
                    && known.identity == source.identity()
            })
    }
    /// How many read attestations this process has started or cached.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn read_attestation_count(&self) -> usize {
        self.reads.entry_count()
    }
    #[cfg(test)]
    pub(crate) async fn forget_sources(&self) {
        self.sources.write().await.clear();
    }
    pub(crate) async fn remember(&self, source: Arc<runtime::VerifiedSource>) {
        let mut entries = self.sources.write().await;
        entries.retain(|v| v.revision().file_id != source.revision().file_id);
        entries.push_back(source);
        while entries.len() > 64 {
            entries.pop_front();
        }
    }
    pub(crate) async fn cached(&self, file: &MediaFile) -> Option<Arc<runtime::VerifiedSource>> {
        let candidate = self
            .sources
            .read()
            .await
            .iter()
            .find(|v| {
                v.revision().file_id == file.id
                    && v.revision().source_size == file.size
                    && v.revision().source_mtime == file.mtime
            })
            .cloned()?;
        if !candidate.unchanged().await {
            return None;
        }
        let current = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            crate::fragment_index_cluster::open_source_playback_fence(
                file,
                Some(candidate.object_version()),
            ),
        )
        .await
        .ok()?
        .ok()?;
        (plurx_core::media_io::identity(&current.handle).await.ok() == Some(candidate.identity()))
            .then_some(candidate)
    }
}
/// The node and boot that attest a held source and own its bindings.
#[derive(Clone, Copy)]
pub(crate) struct WorkerBoot<'a> {
    pub(crate) node_id: &'a str,
    pub(crate) boot_id: &'a str,
}

/// One speech profile's readiness on this node, from the one model receipt.
/// A profile is verified when the current receipt for its model matches this
/// node, this boot, the packaged engine and the model file it names
/// ([`crate::subtitle_models::current_receipt`]); there is no per-profile
/// record any more.
fn profile_capability(
    selected: &TranslationProfile,
    spec: &crate::subtitle_models::artifacts::CatalogModel,
    engine: Result<crate::subtitle_models::EngineIdentity<'_>, &str>,
    model: &Result<plurx_core::fs_secure::FileIdentity, String>,
    receipts: &[plurx_core::store::background_jobs_transcription::SubtitleModelReceipt],
    failed: bool,
    worker: WorkerBoot<'_>,
) -> Result<Value, StoreError> {
    let profile_id = selected.id()?;
    let verified = match (&engine, model) {
        (Ok(engine), Ok(model)) => crate::subtitle_models::current_receipt(
            receipts,
            worker.node_id,
            worker.boot_id,
            spec,
            engine,
            *model,
        )
        .map(|receipt| receipt.verified_at_ms),
        _ => None,
    };
    let (status, reason) = if failed {
        ("verification_failed", Some("model_verification_failed"))
    } else if engine.is_err() {
        ("unknown", Some("engine_unavailable"))
    } else if model.as_ref().is_err_and(|e| e == "model_not_installed") {
        ("missing", Some("model_missing"))
    } else if model.is_err() {
        ("unknown", Some("model_unavailable"))
    } else if verified.is_some() {
        ("verified", None)
    } else {
        ("unverified_cache", Some("translation_unverified"))
    };
    Ok(
        json!({"task":selected.task.name(),"model_id":spec.id,"profile_id":profile_id,"status":status,"reason":reason,"verified_at_ms":if status=="verified"{verified}else{None},"model_sha256":spec.sha256,"engine_sha256":engine.as_ref().ok().map(|e|e.binary_sha256.to_owned())}),
    )
}
#[cfg(any(test, feature = "test-support"))]
tokio::task_local! {
    pub static TEST_WORKER_OBSERVATIONS: Vec<Value>;
}

pub struct LocalWorker<'a> {
    pub store: &'a Arc<dyn plurx_core::store::Store>,
    pub node_id: &'a str,
    /// What this node is called beside its peers: its hostname, else its node
    /// id. Never the server name, which every node of a cluster shares.
    pub node_name: &'a str,
    pub models: &'a Arc<crate::subtitle_models::Runtime>,
    pub transcode: &'a dyn crate::fragment_admission::SubtitleCapacity,
    /// Read-attestation admission, which background source promotion hashes
    /// under alongside foreground read attestations.
    pub reads: Arc<dyn crate::fragment_admission::ReadCapacity>,
    pub shutdown: &'a tokio_util::sync::CancellationToken,
    pub authority: Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    pub cache_root: &'a std::path::Path,
}

impl<'a> LocalWorker<'a> {
    pub(crate) fn boot(&self) -> WorkerBoot<'_> {
        WorkerBoot {
            node_id: self.node_id,
            boot_id: &self.models.boot_id,
        }
    }

    pub(crate) fn transcription(&self) -> crate::subtitle_transcription::ManagedWorker<'a> {
        crate::subtitle_transcription::ManagedWorker {
            worker: self.transcode,
            runtime_cache_dir: self.cache_root,
            node_id: self.node_id,
        }
    }

    pub(crate) fn execution(&self) -> runtime::Execution<'a> {
        runtime::Execution {
            store: self.store.as_ref(),
            translation: &self.models.translation,
            boot: WorkerBoot {
                node_id: self.node_id,
                boot_id: &self.models.boot_id,
            },
            worker: self.transcode,
            #[cfg(unix)]
            model_root: &self.models.root,
            #[cfg(unix)]
            cache_root: self.cache_root,
        }
    }
}

/// A failed peer read must defer takeover. A successful read without a
/// matching owner is a distinct observation evaluated by the manager.
#[async_trait::async_trait]
pub trait TranslationOwners: Sync {
    async fn owner(
        &self,
        target: &str,
    ) -> Result<
        Option<crate::subtitle_models::OwnerAvailability>,
        plurxd_cluster::cluster::ClusterError,
    >;

    /// Whether the applied Raft membership lists `target` as a learner. A
    /// learner never keeps AI subtitle work (owner, 2026-12-19), whatever
    /// its own binary claims, so the manager treats it as an absent owner.
    async fn learner(&self, target: &str) -> Result<bool, plurxd_cluster::cluster::ClusterError>;
}

pub struct Manager<'a> {
    pub worker: LocalWorker<'a>,
    pub owners: &'a dyn TranslationOwners,
}

pub async fn observe_worker(worker: &LocalWorker<'_>) -> Result<Vec<Value>, ApiError> {
    #[cfg(any(test, feature = "test-support"))]
    if let Ok(observations) = TEST_WORKER_OBSERVATIONS.try_with(Clone::clone) {
        return Ok(observations);
    }
    let now = crate::clock::clock_ms();
    let engines = artifacts::inspect_engines().await;
    let mut accelerated_in_use = false;
    let mut models = std::collections::BTreeMap::new();
    let proofs = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        crate::subtitle_models::selection::Proofs::load(worker.store.as_ref(), worker.node_id),
    )
    .await
    .map_err(|_| ApiError::ServiceUnavailable("Worker readiness unavailable".into()))??;
    let failures = worker.models.verification_failures.read().await.clone();
    let vad =
        crate::subtitle_models::verified_speech_vad(&worker.models.root, worker.shutdown).await;
    let mut capabilities = Vec::new();
    for selected in profile::profiles() {
        let spec = profile::model_spec_for(&selected)?;
        // Both tasks share immutable bytes and one receipt; observe each
        // model's file once per response.
        if !models.contains_key(&spec.sha256) {
            models.insert(
                spec.sha256.clone(),
                artifacts::model_identity(&worker.models.root, &spec).await,
            );
        }
        let model = if profile::uses_vad(&selected) && vad.is_err() {
            &vad
        } else {
            &models[&spec.sha256]
        };
        let engine = engines.as_ref().map(|engines| {
            let chosen = model.as_ref().map_or(&engines.cpu, |identity| {
                proofs.choose(
                    &worker.models.translation,
                    worker.boot(),
                    &spec,
                    engines,
                    *identity,
                    crate::subtitle_models::selection::Work::Window,
                )
            });
            accelerated_in_use |= chosen.device != artifacts::RecognizerDevice::Cpu;
            chosen
        });
        capabilities.push(profile_capability(
            &selected,
            &spec,
            engine
                .map(crate::subtitle_models::EngineIdentity::of)
                .map_err(String::as_str),
            model,
            &proofs.receipts,
            failures.contains(&spec.id),
            worker.boot(),
        )?);
    }
    let (cpu_budget, cpu_used, capacity_available) =
        worker.transcode.speech_capacity_observation().await;
    let engine = engines.as_ref().map(|engines| match &engines.accelerated {
        Some(engine) if accelerated_in_use => engine,
        _ => &engines.cpu,
    });
    let eligible = worker
        .authority
        .may_execute_job(JobKind::SubtitleTranslationRange)
        .await;
    Ok(vec![
        json!({"node_id":worker.node_id,"label":worker.node_name,"current":true,"eligible":eligible,"observed_at_ms":now,"expires_at_ms":now+30000,"engine":engine.ok().map(|e|json!({"adapter_contract":e.adapter_contract,"binary_sha256":e.binary_sha256,"platform":e.platform})),"capacity":{"cpu_threads_required":2,"cpu_threads_budget":cpu_budget,"cpu_threads_used":cpu_used,"available":capacity_available,"reason":if capacity_available{None}else{Some("waiting_for_playback_capacity")}},"capabilities":capabilities}),
    ])
}

fn probe_duration_ms(stream: &Value) -> Option<i64> {
    if let Some(seconds) = stream["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
    {
        return (seconds.is_finite() && seconds > 0.0).then_some((seconds * 1000.0) as i64);
    }
    let tags = stream["tags"].as_object()?;
    let tag = tags
        .iter()
        .find(|(key, _)| {
            key.eq_ignore_ascii_case("duration")
                || key.to_ascii_lowercase().starts_with("duration-")
        })?
        .1
        .as_str()?;
    let mut parts = tag.split(':');
    let (h, m, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let seconds =
        h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + s.parse::<f64>().ok()?;
    (seconds.is_finite() && seconds > 0.0).then_some((seconds * 1000.0) as i64)
}

/// Clock coordinates are milliseconds/samples after subtracting the container
/// origin, matching FFmpeg -copyts -start_at_zero and delivery media origins.
#[derive(Clone, Copy, Debug)]
pub struct SourceClock {
    pub(crate) origin_samples: i64,
    pub(crate) audio_start_samples: i64,
    pub(crate) input_tolerance_samples: i64,
    pub duration_ms: i64,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) source_index: Option<i64>,
}
#[cfg(feature = "test-support")]
#[doc(hidden)]
impl SourceClock {
    pub fn origin_samples(&self) -> i64 {
        self.origin_samples
    }

    pub fn audio_start_samples(&self) -> i64 {
        self.audio_start_samples
    }

    pub fn source_index(&self) -> Option<i64> {
        self.source_index
    }
}

fn rational_samples(numerator: i128, denominator: i128) -> Result<i64, &'static str> {
    if denominator <= 0 {
        return Err("source_clock_unsupported");
    }
    let rounded = numerator
        .checked_abs()
        .ok_or("source_clock_unsupported")?
        .checked_add(denominator / 2)
        .ok_or("source_clock_unsupported")?
        / denominator;
    let samples = rounded * numerator.signum();
    if samples.abs() > 604_800 * 16_000 {
        return Err("source_clock_unsupported");
    }
    i64::try_from(samples).map_err(|_| "source_clock_unsupported")
}
fn probe_samples(value: &Value) -> Result<i64, &'static str> {
    let raw = value.as_str().ok_or("source_clock_unsupported")?;
    let (negative, raw) = raw
        .strip_prefix('-')
        .map_or((false, raw), |value| (true, value));
    let mut parts = raw.split('.');
    let seconds = parts.next().ok_or("source_clock_unsupported")?;
    let fraction = parts.next().unwrap_or("");
    if parts.next().is_some()
        || seconds.is_empty()
        || fraction.len() > 9
        || !seconds
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err("source_clock_unsupported");
    }
    let denominator = 10_i128.pow(fraction.len() as u32);
    let seconds: i128 = seconds.parse().map_err(|_| "source_clock_unsupported")?;
    let fraction: i128 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().map_err(|_| "source_clock_unsupported")?
    };
    let ticks = seconds
        .checked_mul(denominator)
        .and_then(|v| v.checked_add(fraction))
        .and_then(|v| v.checked_mul(16_000))
        .ok_or("source_clock_unsupported")?;
    rational_samples(if negative { -ticks } else { ticks }, denominator)
}
fn stream_start_samples(stream: &Value) -> Result<i64, &'static str> {
    // Prefer the stream's rational clock over a decimal ffprobe rendering.
    if let (Some(pts), Some(base)) = (stream["start_pts"].as_i64(), stream["time_base"].as_str()) {
        let (numerator, denominator) = base.split_once('/').ok_or("source_clock_unsupported")?;
        let numerator: i128 = numerator.parse().map_err(|_| "source_clock_unsupported")?;
        let denominator: i128 = denominator
            .parse()
            .map_err(|_| "source_clock_unsupported")?;
        if numerator <= 0 {
            return Err("source_clock_unsupported");
        }
        let ticks = i128::from(pts)
            .checked_mul(numerator)
            .and_then(|v| v.checked_mul(16_000))
            .ok_or("source_clock_unsupported")?;
        return rational_samples(ticks, denominator);
    }
    probe_samples(&stream["start_time"])
}
// A timestamp may differ from the underlying sample clock by one container
// tick. Comparing it to the first timestamp spends that uncertainty at both
// ends, plus one sample for FFmpeg's conversion to the 16 kHz timebase.
fn input_clock_tolerance(stream: &Value) -> i64 {
    let Some((Ok(numerator), Ok(denominator))) = stream["time_base"]
        .as_str()
        .and_then(|base| base.split_once('/'))
        .map(|(n, d)| (n.parse::<u32>(), d.parse::<u32>()))
    else {
        return 1;
    };
    let numerator = u64::from(numerator);
    let denominator = u64::from(denominator);
    // Use the strict sample-clock check for missing, finer, or unqualified
    // coarse timebases. Only measured granularities up to 1 ms are supported.
    if numerator * 16_000 <= denominator || numerator * 1_000 > denominator {
        return 1;
    }
    (numerator * 32_000).div_ceil(denominator) as i64 + 1
}

pub(crate) fn source_clock(
    value: &Value,
    ordinal: i64,
    container_ms: i64,
) -> Result<SourceClock, &'static str> {
    let streams = value["streams"]
        .as_array()
        .ok_or("source_clock_unsupported")?;
    if !(0..=255).contains(&ordinal) || !(1..=14_400_000).contains(&container_ms) {
        return Err("delivery_unsupported");
    }
    let origin_samples = probe_samples(&value["format"]["start_time"])?;
    let audio = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .nth(ordinal as usize)
        .ok_or("direct_audio_selection_unverified")?;
    let audio_start_samples = stream_start_samples(audio)? - origin_samples;
    // A stream wholly outside the bounded source timeline cannot supply cores.
    if audio_start_samples.abs() > 14_400_000 * 16 {
        return Err("source_clock_unsupported");
    }
    let duration_ms = probe_duration_ms(audio).map_or(container_ms, |duration| {
        (audio_start_samples.div_euclid(16) + duration).min(container_ms)
    });
    if duration_ms <= 0 {
        return Err("delivery_unsupported");
    }
    Ok(SourceClock {
        origin_samples,
        audio_start_samples,
        input_tolerance_samples: input_clock_tolerance(audio),
        duration_ms,
        #[cfg(any(test, feature = "test-support"))]
        source_index: audio["index"].as_i64().filter(|n| *n >= 0),
    })
}
pub async fn selected_file_capability(
    store: &dyn plurx_core::store::Store,
    file: &MediaFile,
    ordinal: i64,
) -> Result<SourceClock, &'static str> {
    if !file
        .audio_streams
        .iter()
        .any(|audio| audio.index == ordinal)
    {
        return Err("direct_audio_selection_unverified");
    }
    if file.size <= 0 || file.video_codec.is_none() {
        return Err("delivery_unsupported");
    }
    let raw = store
        .get_file_probe_json(file.id)
        .await
        .map_err(|_| "source_unverified")?
        .ok_or("source_unverified")?;
    if raw.len() > 1024 * 1024 {
        return Err("source_clock_unsupported");
    }
    let value: Value = serde_json::from_str(&raw).map_err(|_| "source_clock_unsupported")?;
    if value["streams"].as_array().map(|streams| {
        streams
            .iter()
            .filter(|s| s["codec_type"] == "audio")
            .count()
    }) != Some(file.audio_streams.len())
    {
        return Err("source_changed");
    }
    source_clock(
        &value,
        ordinal,
        file.duration_ms.ok_or("delivery_unsupported")?,
    )
}
pub async fn eligible_local_worker(
    worker: &LocalWorker<'_>,
    file: &MediaFile,
    selected: &TranslationProfile,
) -> Result<String, ApiError> {
    // Create validated the selected audio and source clock before worker choice.
    if !profile::registered(selected) {
        return Err(ApiError::BadRequest(
            "Choose the current translation profile".into(),
        ));
    }
    let rows = observe_worker(worker).await?;
    if !rows.iter().any(|w| {
        w["eligible"] == true
            && w["capabilities"].as_array().is_some_and(|caps| {
                caps.iter().any(|c| {
                    c["status"] == "verified"
                        && c["profile_id"].as_str() == selected.id().ok().as_deref()
                })
            })
    }) {
        return Err(ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "translation_unverified",
            "Install and test the translation model in Settings",
        ));
    }
    source_worker(worker.node_id, file).await
}

pub async fn source_worker(node_id: &str, file: &MediaFile) -> Result<String, ApiError> {
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        crate::fragment_index_cluster::open_source_playback_fence(file, None),
    )
    .await
    .map_err(|_| {
        ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "worker_source_unavailable",
            "The worker cannot access this source",
        )
    })?
    .map_err(|_| {
        ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "worker_source_unavailable",
            "The worker cannot access this source",
        )
    })?;
    Ok(node_id.to_owned())
}

pub struct ReadServices<'a> {
    pub store: &'a Arc<dyn plurx_core::store::Store>,
    pub runtime: &'a Runtime,
    pub transcode: Arc<dyn crate::fragment_admission::ReadCapacity>,
    pub node_id: &'a str,
    /// This process's boot: only the attesting node and boot vouch for an
    /// unpromoted provisional asset.
    pub boot_id: &'a str,
    pub shutdown: &'a tokio_util::sync::CancellationToken,
}

impl ReadServices<'_> {
    fn boot(&self) -> WorkerBoot<'_> {
        WorkerBoot {
            node_id: self.node_id,
            boot_id: self.boot_id,
        }
    }
}

fn hex_digest(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
}
pub async fn authorize_asset_source(
    services: &ReadServices<'_>,
    asset_id: &str,
) -> Result<(), ApiError> {
    let now = crate::clock::clock_ms();
    let rows = services
        .store
        .read_subtitle_translation(TranslationRead {
            user_id: 0,
            now_ms: now,
            query: TranslationQuery::Asset {
                asset_id: asset_id.into(),
            },
        })
        .await?;
    let asset = rows
        .first()
        .ok_or(ApiError::NotFound("translation asset"))?;
    let file_id = asset["file_id"]
        .as_str()
        .and_then(|v| v.parse().ok())
        .ok_or(ApiError::NotFound("translation asset"))?;
    let file = services
        .store
        .get_file(file_id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let expected_size = asset["source_size"]
        .as_str()
        .and_then(|value| value.parse::<i64>().ok());
    let expected_mtime = asset["source_mtime"]
        .as_str()
        .and_then(|value| value.parse::<i64>().ok());
    if expected_size != Some(file.size) || expected_mtime != Some(file.mtime) {
        return Err(ApiError::typed(
            axum::http::StatusCode::GONE,
            "source_changed",
            "The source changed",
        ));
    }
    // Same authenticated local-catalog scope as /files/{id}/direct. Source
    // references and remote-library credentials never enter this local route.
    let key =
        hex_digest(&asset["content_revision"]).ok_or(ApiError::NotFound("translation asset"))?;
    let proof = serde_json::from_value::<SourceProofKind>(asset["source_proof_kind"].clone())
        .map_err(|_| ApiError::NotFound("translation asset"))?;
    // The complete digest: the key of a full-digest asset, or the promoted
    // digest of a provisional one (absent until promotion).
    let content = match proof {
        SourceProofKind::Sha256 => Some(key),
        SourceProofKind::Local => hex_digest(&asset["content_sha256"]),
    };
    let translation = services.runtime;
    if let Some(source) = translation.cached(&file).await {
        if translation.vouches(&source, proof, key)
            || content.is_some_and(|content| source.content_sha256() == Some(content))
        {
            return Ok(());
        }
    }
    // An unpromoted provisional asset holds only for the node and boot that
    // attested it. Nothing else can vouch for it, and a read attestation has
    // no digest to compare, so it never starts one.
    let Some(content) = content else {
        if attested_here(services, asset_id, &file, key).await? {
            return Ok(());
        }
        return Err(ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "source_unverified",
            "The source is not verified on this server",
        ));
    };
    services
        .runtime
        .reads
        .authorize(services, &file, content)
        .await
}

/// Whether this node and boot bound the unpromoted provisional asset keyed
/// by `key` and still hold that object: the held source fell out of the
/// cache, so hold the catalogued source again and compare its local key. It
/// reads no content. Another object at the path retires the asset.
async fn attested_here(
    services: &ReadServices<'_>,
    asset_id: &str,
    file: &MediaFile,
    key: &str,
) -> Result<bool, ApiError> {
    let boot = services.boot_id;
    let bound_here = services
        .store
        .read_subtitle_translation(TranslationRead {
            user_id: 0,
            now_ms: crate::clock::clock_ms(),
            query: TranslationQuery::SourceBinding {
                asset_id: asset_id.into(),
                node_id: services.node_id.to_owned(),
            },
        })
        .await?
        .iter()
        .any(|binding| {
            binding["boot_id"] == boot
                && binding["source_sha256"] == key
                && binding["source_proof_kind"] == "local"
        });
    if !bound_here {
        return Ok(false);
    }
    let revision = plurx_core::store::subtitle_translation::SourceRevision {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
    };
    let held = match runtime::hold_local_source(
        services.store.as_ref(),
        services.boot(),
        file,
        &revision,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
    {
        Ok(held) => held,
        Err(_) => return Ok(false),
    };
    if held.local_key() != key {
        // The path now names another object than the one this boot attested:
        // retire the asset the way a retried preparation does, so later
        // reads find it gone instead of re-holding the source each time.
        manager::discard_provisional(services.store.as_ref(), services.boot(), asset_id).await?;
        return Err(ApiError::typed(
            axum::http::StatusCode::GONE,
            "source_changed",
            "The source changed",
        ));
    }
    services.runtime.remember(Arc::new(held)).await;
    Ok(true)
}

#[cfg(feature = "test-support")]
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ModelRequest {
    version: u8,
    request_id: String,
    intent_expires_at_ms: i64,
    purpose: String,
    profile_id: String,
    node_ids: Vec<String>,
}
/// The version 2 (translation purpose) model setup request. It enqueues the
/// same one model operation as version 1, whose receipt qualifies every
/// speech profile of the model.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub async fn model_operation(
    store: &dyn plurx_core::store::Store,
    local_node_id: &str,
    models: &crate::subtitle_models::Runtime,
    id: &str,
    action: plurx_core::store::background_jobs_transcription::ModelAction,
    body: Value,
) -> Result<axum::Json<Value>, ApiError> {
    use plurx_core::store::background_jobs::EnqueueOutcome;
    let request: ModelRequest = serde_json::from_value(body)
        .map_err(|_| ApiError::BadRequest("Invalid translation model request".into()))?;
    let selected = profile::profiles()
        .into_iter()
        .find(|p| p.id().is_ok_and(|id| id == request.profile_id))
        .ok_or_else(|| ApiError::BadRequest("Choose a current speech profile".into()))?;
    let spec = profile::model_spec_for(&selected)?;
    let now = crate::clock::clock_ms();
    let unique = request
        .node_ids
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    if request.version != 2
        || action.is_translation()
        || request.purpose != "translation"
        || request.profile_id != selected.id()?
        || id != spec.id
        || uuid::Uuid::parse_str(&request.request_id).is_err()
        || request.node_ids.is_empty()
        || request.node_ids.len() > 16
        || unique.len() != request.node_ids.len()
        || request
            .node_ids
            .iter()
            .any(|n| n.is_empty() || n.len() > 128)
    {
        return Err(ApiError::BadRequest(
            "Choose the current translation model and distinct workers".into(),
        ));
    }
    if request.intent_expires_at_ms <= now || request.intent_expires_at_ms > now + 300000 {
        return Err(ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "intent_expired",
            "Refresh and try again",
        ));
    }
    let model = crate::subtitle_models::catalog()
        .models
        .iter()
        .find(|model| model.id == spec.id && model.sha256 == spec.sha256)
        .ok_or(ApiError::NotFound("subtitle model"))?;
    let mut operations = Vec::new();
    for node in &request.node_ids {
        // Initial qualified route is the serving single worker. A caller cannot
        // use this setup endpoint to install on an unqualified remote node.
        if node != local_node_id {
            operations.push(json!({"node_id":node,"job_id":null,"outcome":"worker_not_current"}));
            continue;
        }
        let outcome =
            crate::subtitle_models::enqueue_model_operation(store, model, node, action, None)
                .await?;
        let job_id = match &outcome {
            EnqueueOutcome::Accepted { job_id, .. } | EnqueueOutcome::Existing { job_id, .. } => {
                Some(job_id.clone())
            }
            _ => None,
        };
        let mut value =
            serde_json::to_value(outcome).map_err(|e| ApiError::Internal(e.to_string()))?;
        value["node_id"] = json!(node);
        value["job_id"] = json!(job_id);
        operations.push(value);
    }
    models.verification_failures.write().await.remove(&spec.id);
    Ok(axum::Json(
        json!({"version":2,"purpose":"translation","model_id":id,"profile_id":request.profile_id,"operations":operations,"intent_expires_at_ms":request.intent_expires_at_ms,"server_now_ms":now}),
    ))
}

#[cfg(test)]
mod duration_tests {
    use super::{probe_duration_ms, source_clock, stream_start_samples};
    use serde_json::json;

    #[test]
    fn selected_audio_uses_ordinal_and_normalizes_signed_container_origin() {
        let probe = json!({"format":{"start_time":"-1.500000"},"streams":[
            {"index":0,"codec_type":"video","start_time":"-1.500000"},
            {"index":2,"codec_type":"audio","start_time":"-1.500000","duration":"20"},
            {"index":5,"codec_type":"audio","start_pts":-48000,"time_base":"1/48000","start_time":"-1.000000","duration":"10"}
        ]});
        let clock = source_clock(&probe, 1, 20_000).expect("selected audio clock");
        assert_eq!(clock.origin_samples, -24_000);
        assert_eq!(clock.audio_start_samples, 8_000);
        assert_eq!(clock.source_index, Some(5));
        assert_eq!(clock.duration_ms, 10_500);
        assert!(source_clock(&probe, 2, 20_000).is_err());
    }

    #[test]
    fn rational_audio_clock_refuses_invalid_and_overflowing_metadata() {
        assert_eq!(
            stream_start_samples(&json!({"start_pts":1,"time_base":"1/48000"}))
                .expect("rounded sample"),
            0
        );
        assert!(stream_start_samples(&json!({"start_pts":1,"time_base":"1/0"})).is_err());
        assert!(stream_start_samples(
            &json!({"start_pts":i64::MIN,"time_base":"18446744073709551616/1"})
        )
        .is_err());
        assert!(stream_start_samples(&json!({"start_time":"NaN"})).is_err());
    }

    #[test]
    fn audio_timeline_reads_stream_seconds_or_matroska_tag() {
        assert_eq!(
            probe_duration_ms(&json!({"duration":"5400.000000"})),
            Some(5_400_000)
        );
        assert_eq!(
            probe_duration_ms(&json!({"tags":{"DURATION-eng":"01:30:00.200000000"}})),
            Some(5_400_200)
        );
        assert_eq!(probe_duration_ms(&json!({"tags":{"title":"x"}})), None);
        assert_eq!(probe_duration_ms(&json!({"duration":"N/A"})), None);
    }
}

#[cfg(all(test, unix))]
mod accelerator_tests {
    use super::*;

    #[test]
    fn a_gpu_failure_retries_on_the_cpu_and_other_errors_do_not() {
        let runtime = Runtime::new();
        let task = |reason: &str| StoreError::Task(reason.into());
        let renamed = |error: StoreError| match error {
            StoreError::Task(reason) => reason,
            other => other.to_string(),
        };
        assert!(!runtime.accelerator_failed("gpu", "base.en"));
        use artifacts::RecognizerDevice::{Cpu, Metal};
        let attempt = |error| runtime.gpu_attempt_error("gpu", "metal", "base.en", "job", error);
        for other in ["decode_failed", "worker_interrupted", "source_changed"] {
            assert_eq!(
                renamed(attempt(recognizer_stage_error(Metal, task(other)))),
                other
            );
        }
        // The same code from decoding or publication is not the engine's.
        assert_eq!(renamed(attempt(task("output_invalid"))), "output_invalid");
        // Nothing the CPU engine returns is renamed.
        assert_eq!(
            renamed(recognizer_stage_error(Cpu, task("output_invalid"))),
            "output_invalid"
        );
        assert!(!runtime.accelerator_failed("gpu", "base.en"));
        for code in [
            "inference_failed",
            "inference_timeout",
            "output_invalid",
            "output_too_large",
        ] {
            runtime.clear_accelerator_failure("gpu", "base.en");
            assert_eq!(
                renamed(attempt(recognizer_stage_error(Metal, task(code)))),
                format!("accelerator_{code}")
            );
            assert!(runtime.accelerator_failed("gpu", "base.en"), "{code}");
        }
        assert!(!runtime.accelerator_failed("gpu", "small.en"));
        runtime.clear_accelerator_failure("gpu", "base.en");
        assert!(!runtime.accelerator_failed("gpu", "base.en"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_killed_gpu_engine_is_used_again_after_a_pause_until_it_keeps_happening() {
        let runtime = Runtime::new();
        let killed_once = || {
            let error = StoreError::Task(KILLED.into());
            let error = recognizer_stage_error(artifacts::RecognizerDevice::Metal, error);
            runtime.gpu_attempt_error("gpu", "metal", "base.en", "job", error)
        };
        let failed = || runtime.accelerator_failed("gpu", "base.en");
        for _ in 1..KILLED_LIMIT {
            assert!(
                killed_once().to_string().contains("accelerator_"),
                "the job goes on"
            );
            assert!(failed(), "its retry runs on the CPU");
            tokio::time::advance(KILLED_PAUSE).await;
            assert!(!failed(), "the engine was not at fault");
        }
        killed_once();
        tokio::time::advance(KILLED_PAUSE * 9).await;
        assert!(failed(), "the node has no room for it");
        runtime.clear_accelerator_failure("gpu", "base.en");
        assert!(!failed());
    }

    #[test]
    fn a_failure_the_cpu_engine_reproduces_was_the_content() {
        use artifacts::RecognizerDevice::Metal;
        let runtime = Runtime::new();
        let task = |reason: &str| StoreError::Task(reason.into());
        let gpu = |job: &str, code: &str| {
            let error = recognizer_stage_error(Metal, task(code));
            drop(runtime.gpu_attempt_error("gpu", "metal", "base.en", job, error));
        };
        let failed = || runtime.accelerator_failed("gpu", "base.en");
        for code in [
            "output_invalid",
            "output_too_large",
            "engine_staging_failed",
        ] {
            gpu("job", code);
            // Another job's failure, or a different one, proves nothing.
            runtime.cpu_attempt_error("base.en", "other", &task(code));
            runtime.cpu_attempt_error("base.en", "job", &task("inference_failed"));
            assert!(failed(), "{code}");
            runtime.cpu_attempt_error("base.en", "job", &task(code));
            assert!(!failed(), "{code}");
        }
        // A crash, a backend that would not start and a timeout stay the
        // accelerator's, whatever the CPU engine then does.
        for code in [
            "inference_failed",
            "inference_timeout",
            "packaged_engine_changed",
        ] {
            gpu("job", code);
            gpu("job", "output_invalid");
            runtime.cpu_attempt_error("base.en", "job", &task(code));
            runtime.cpu_attempt_error("base.en", "job", &task("output_invalid"));
            assert!(failed(), "{code}");
            runtime.clear_accelerator_failure("gpu", "base.en");
        }
    }
}

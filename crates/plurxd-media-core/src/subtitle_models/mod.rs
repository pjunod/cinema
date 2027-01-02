//! Managed local subtitle artifacts over the common durable job ownership.
pub(crate) mod admitted_work;
pub mod artifacts;
pub mod config;
pub(crate) mod recognizer_child;
pub(crate) mod selection;
pub mod self_install;

#[cfg(test)]
pub(crate) mod test_fixture;
use artifacts::CatalogModel;
use plurx_core::{
    error::StoreError,
    store::background_jobs::{BackgroundJob, EnqueueJob, EnqueueOutcome, JobPayload, JobRequest},
    store::background_jobs_transcription::ModelAction,
};
use plurxd_media::subtitle_models::{
    accepted_model_identity, self_test_for, Engine, Engines, SelfTest,
};
pub(crate) use plurxd_media::subtitle_models::{current_receipt, EngineIdentity};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::sync::RwLock;

#[derive(Clone, Debug, Deserialize)]
pub struct Catalog {
    #[serde(rename = "version")]
    _version: u8,
    pub(crate) revision: String,
    pub(crate) adapter_contract: String,
    pub models: Vec<CatalogModel>,
}
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("catalog.json")).expect("reviewed subtitle catalog")
});
static CATALOG_V1: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("catalog-v1.json"))
        .expect("previous accepted subtitle catalog")
});
pub(crate) fn accepted_model_spec(
    revision: &str,
    id: &str,
    sha: &str,
    adapter: &str,
) -> Option<&'static CatalogModel> {
    let current = catalog();
    if adapter != current.adapter_contract {
        return None;
    }
    let model = current
        .models
        .iter()
        .find(|m| m.id == id && m.sha256 == sha)?;
    if revision == current.revision {
        return Some(model);
    }
    (revision == CATALOG_V1.revision
        && adapter == CATALOG_V1.adapter_contract
        && CATALOG_V1.models.iter().any(|old| old == model))
    .then_some(model)
}
pub fn catalog() -> &'static Catalog {
    &CATALOG
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct EngineObservation {
    pub contract: String,
    pub platform: String,
    pub binary_sha256: String,
    pub status: String,
    /// Where the verified engine's recognizer runs (`cpu`, `metal`); empty
    /// without one. A string, so that a device this build does not know
    /// cannot make it refuse a peer's whole snapshot.
    #[serde(default = "device_of_older_peer")]
    pub device: String,
}

/// A peer that predates the device field has CPU engines only.
fn device_of_older_peer() -> String {
    "cpu".into()
}

impl EngineObservation {
    fn observed(inspected: Result<&Engine, &String>) -> Self {
        match inspected {
            Ok(engine) => Self {
                contract: engine.adapter_contract.clone(),
                platform: engine.platform.clone(),
                binary_sha256: engine.binary_sha256.clone(),
                status: "available".into(),
                device: engine.device.name().into(),
            },
            Err(reason) => Self {
                contract: catalog().adapter_contract.clone(),
                platform: String::new(),
                binary_sha256: String::new(),
                status: if reason == "packaged_engine_missing" {
                    "missing"
                } else {
                    "unqualified"
                }
                .into(),
                device: String::new(),
            },
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelObservation {
    pub model_id: String,
    pub model_sha256: String,
    pub status: String,
    pub verified_at_ms: Option<i64>,
    pub reason: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct JobWaitObservation {
    pub job_id: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerObservation {
    pub node_id: String,
    pub label: String,
    pub eligible: bool,
    pub observed_at_ms: i64,
    pub expires_at_ms: i64,
    pub(crate) engine: Option<EngineObservation>,
    pub models: Vec<ModelObservation>,
    pub waits: Vec<JobWaitObservation>,
    /// Logical CPUs this node offers; absent from older peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<u32>,
    /// What the saved AI subtitles settings need on this node and how far
    /// its self-install has got. `None` from a peer that predates
    /// self-install; `Some(empty)` when the settings need nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<Vec<self_install::Requirement>>,
}
#[cfg(feature = "test-support")]
#[doc(hidden)]
impl WorkerObservation {
    pub fn for_test(
        node_id: &str,
        label: &str,
        eligible: bool,
        observed_at_ms: i64,
        expires_at_ms: i64,
        cores: Option<u32>,
    ) -> Self {
        Self {
            node_id: node_id.to_owned(),
            label: label.to_owned(),
            eligible,
            observed_at_ms,
            expires_at_ms,
            engine: None,
            models: Vec::new(),
            waits: Vec::new(),
            cores,
            requirements: None,
        }
    }
}

const OBSERVATION_TTL: Duration = Duration::from_secs(60);

const GPU_UNPROVED: &str = "gpu_unproved:";
/// The CPU engine's timed re-run failed inside a GPU proof.
const CPU_RERUN_FAILED: &str = "cpu_rerun_failed:";
/// How long that proof waits before running again.
const CPU_RERUN_DELAY_MS: i64 = 10 * 60 * 1000;

/// A verification has two parts, each its own job: the CPU engine's proof,
/// which verifies the model, and then the GPU engine's, which only adds to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VerifyPart {
    Cpu,
    Gpu,
}

#[derive(Clone, Copy)]
struct GpuPart {
    attempt: u64,
    /// A fixed code for readiness.
    reason: &'static str,
    /// Whether the automatic verification will try it again.
    open: bool,
    /// When it may be tried, after something else killed the last try.
    not_before: Option<tokio::time::Instant>,
    /// The proof is running now and holds a session of its own.
    proving: bool,
}

/// The identity an automatic verification is keyed by.
fn verification_identity(
    model_id: &str,
    model: plurx_core::fs_secure::FileIdentity,
    engine: plurx_core::fs_secure::FileIdentity,
    gpu_attempt: Option<u64>,
) -> String {
    let identity = format!(
        "{model_id}:{}:{}",
        artifacts::identity_key(model),
        artifacts::identity_key(engine)
    );
    match gpu_attempt {
        Some(attempt) => format!("{identity}:gpu{attempt}"),
        None => identity,
    }
}

/// The engine runs one part of a verification makes, and what each timed run
/// cost. The CPU part is the CPU engine's proof alone. The GPU part proves the
/// GPU engine first and only then times both, each as a cold spawn.
async fn run_verification<'e, P>(
    engines: &'e Engines,
    part: VerifyPart,
    mut prove: impl FnMut(&'e Engine) -> P,
) -> Result<Vec<(&'e Engine, selection::Timing)>, StoreError>
where
    P: std::future::Future<Output = Result<(), StoreError>>,
{
    if part == VerifyPart::Cpu {
        prove(&engines.cpu).await?;
        return Ok(vec![(&engines.cpu, selection::Timing::default())]);
    }
    let gpu = engines
        .accelerated
        .as_ref()
        .ok_or_else(|| StoreError::Task("engine_unavailable".into()))?;
    prove(gpu).await?;
    let mut timed = Vec::new();
    for engine in [&engines.cpu, gpu] {
        let (outcome, timing) = selection::timed(prove(engine)).await;
        outcome.map_err(|error| match error {
            StoreError::Task(reason) if engine.device == artifacts::RecognizerDevice::Cpu => {
                StoreError::Task(format!("{CPU_RERUN_FAILED}{reason}"))
            }
            other => other,
        })?;
        timed.push((engine, timing));
    }
    Ok(timed)
}

/// The receipt rows a verification writes. The first, the CPU engine's, is
/// also the model receipt.
fn verification_rows(
    spec: &CatalogModel,
    model: plurx_core::fs_secure::FileIdentity,
    runs: &[(&Engine, selection::Timing)],
) -> Vec<plurx_core::store::background_jobs_transcription::SubtitleEngineReceipt> {
    use plurx_core::store::background_jobs_transcription::{
        SubtitleEngineReceipt, SubtitleModelReceipt,
    };
    runs.iter()
        .map(|(engine, timing)| SubtitleEngineReceipt {
            receipt: SubtitleModelReceipt {
                node_id: String::new(),
                boot_id: String::new(),
                model_id: spec.id.clone(),
                model_sha256: spec.sha256.clone(),
                adapter_contract: engine.adapter_contract.clone(),
                engine_sha256: engine.binary_sha256.clone(),
                model_file_identity: artifacts::identity_key(model),
                engine_file_identity: artifacts::identity_key(engine.identity),
                job_id: String::new(),
                fence: 0,
                verified_at_ms: 0,
            },
            window_ms: timing.window_ms,
            compute_ms: timing.compute_ms,
        })
        .collect()
}

pub struct Runtime {
    pub translation: crate::subtitle_translation::Runtime,
    /// Persistent service data, never the disposable runtime-cache directory.
    pub root: PathBuf,
    pub boot_id: String,
    local: RwLock<Option<(Instant, WorkerObservation)>>,
    peers: RwLock<Option<(Instant, Vec<Value>)>>,
    waits: RwLock<BTreeMap<String, (Instant, String)>>,
    automatic_verifications: RwLock<BTreeMap<String, String>>,
    /// Models whose GPU proof is not done in this boot, by model id.
    gpu_parts: RwLock<BTreeMap<String, GpuPart>>,
    gpu_attempts: std::sync::atomic::AtomicU64,
    pub(crate) verification_failures: RwLock<std::collections::BTreeSet<String>>,
    pub(crate) self_install: self_install::Attempts,
    candidate_cursor: RwLock<Option<plurx_core::store::background_jobs::CandidateCursor>>,
}
impl Runtime {
    pub fn new(data_dir: &Path) -> Self {
        let data_dir = if data_dir.as_os_str().is_empty() {
            PathBuf::new()
        } else if data_dir.is_absolute() {
            data_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(data_dir))
                .unwrap_or_default()
        };
        Self {
            translation: crate::subtitle_translation::Runtime::new(),
            root: if data_dir.is_absolute() {
                data_dir.join("subtitle-models")
            } else {
                PathBuf::new()
            },
            boot_id: uuid::Uuid::new_v4().to_string(),
            local: RwLock::new(None),
            peers: RwLock::new(None),
            waits: RwLock::new(BTreeMap::new()),
            automatic_verifications: RwLock::new(Default::default()),
            gpu_parts: RwLock::new(Default::default()),
            gpu_attempts: Default::default(),
            verification_failures: RwLock::new(Default::default()),
            self_install: Default::default(),
            candidate_cursor: RwLock::new(None),
        }
    }
    /// Leave `model`'s GPU proof to do, under a new verification key.
    async fn open_gpu_part(&self, model: &str, reason: &'static str) {
        self.open_gpu_part_at(model, reason, None).await;
    }
    async fn open_gpu_part_at(
        &self,
        model: &str,
        reason: &'static str,
        not_before: Option<tokio::time::Instant>,
    ) {
        let attempt = self
            .gpu_attempts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.gpu_parts.write().await.insert(
            model.to_owned(),
            GpuPart {
                attempt,
                reason,
                open: true,
                not_before,
                proving: false,
            },
        );
    }
    /// Take the engine whose proof failed out of use. One that something else
    /// killed is proved again after a pause, until it has been killed too often.
    async fn gpu_proof_failed(&self, engine_sha256: Option<&str>, model: &str, reason: &str) {
        let again = engine_sha256.and_then(|engine| {
            if reason.ends_with(crate::subtitle_translation::KILLED) {
                return self.translation.record_accelerator_killed(engine, model);
            }
            self.translation.record_accelerator_failure(engine, model);
            None
        });
        if let Some(pause) = again {
            let due = tokio::time::Instant::now() + pause;
            self.open_gpu_part_at(model, "interrupted", Some(due)).await;
        } else {
            self.note_gpu_part(model, "gpu_self_test_failed", true)
                .await;
        }
    }
    async fn set_gpu_proving(&self, model: &str, proving: bool) {
        if let Some(part) = self.gpu_parts.write().await.get_mut(model) {
            part.proving = proving;
        }
    }
    /// The GPU proof to ask capacity for. While it runs, the session it holds
    /// is no reason to report.
    async fn gpu_part_to_schedule(&self, model: &str) -> Option<GpuPart> {
        self.gpu_part(model)
            .await
            .filter(|part| part.open && !part.proving)
            .filter(|part| {
                part.not_before
                    .is_none_or(|at| at <= tokio::time::Instant::now())
            })
    }
    /// Record why the open GPU proof has not happened, or, with `close`, why
    /// it will not be retried on its own.
    async fn note_gpu_part(&self, model: &str, reason: &'static str, close: bool) {
        if let Some(part) = self.gpu_parts.write().await.get_mut(model) {
            part.reason = reason;
            part.open &= !close;
        }
    }
    async fn gpu_part(&self, model: &str) -> Option<GpuPart> {
        self.gpu_parts.read().await.get(model).copied()
    }
    pub async fn local_observation(&self) -> Option<WorkerObservation> {
        let entry = self.local.read().await;
        entry
            .as_ref()
            .filter(|(when, _)| when.elapsed() <= OBSERVATION_TTL)
            .map(|(_, value)| value.clone())
    }
    pub async fn cached_workers(&self) -> Option<Vec<Value>> {
        self.peers
            .read()
            .await
            .as_ref()
            .filter(|(when, _)| when.elapsed() < Duration::from_secs(5))
            .map(|(_, rows)| rows.clone())
    }

    pub async fn cache_workers(&self, rows: &[Value]) {
        *self.peers.write().await = Some((Instant::now(), rows.to_vec()));
    }

    async fn record_wait(&self, id: &str, reason: &str) {
        let mut rows = self.waits.write().await;
        rows.retain(|_, (when, _)| when.elapsed() <= OBSERVATION_TTL);
        if rows.len() >= 32 && !rows.contains_key(id) {
            rows.pop_first();
        }
        rows.insert(id.into(), (Instant::now(), reason.into()));
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn spoken_language_tag(tag: Option<&str>) -> Option<String> {
    let tag = tag?.trim();
    if tag.is_empty()
        || ["und", "unknown", "n/a"]
            .iter()
            .any(|unknown| tag.eq_ignore_ascii_case(unknown))
    {
        None
    } else {
        Some(crate::subtitle_transcription::normalized_language(tag))
    }
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn spoken_language_tag_for_test(tag: Option<&str>) -> Option<String> {
    spoken_language_tag(tag)
}

/// Signed observation of the peer that owns a translation operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerAvailability {
    pub accepting_work: bool,
    pub observed_at_ms: i64,
}

#[cfg(test)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelOperationRequest {
    #[serde(rename = "version")]
    _version: u8,
    #[serde(rename = "node_ids")]
    _node_ids: Vec<String>,
}
pub(crate) async fn enqueue_model_operation(
    store: &dyn plurx_core::store::Store,
    model: &CatalogModel,
    node_id: &str,
    action: ModelAction,
    boot: Option<&str>,
) -> Result<EnqueueOutcome, StoreError> {
    let payload = JobPayload::SubtitleModelOperation {
        translation_profile: None,
        action,
        model_id: model.id.clone(),
        catalog_revision: catalog().revision.clone(),
        model_sha256: model.sha256.clone(),
        adapter_contract: catalog().adapter_contract.clone(),
        target_node_id: node_id.into(),
    };
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&payload).map_err(|e| StoreError::Task(e.to_string()))?,
    ));
    let now = crate::clock::clock_ms();
    store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload,
            dedupe_key: format!("subtitle-model:{digest}:{}", boot.unwrap_or("request")),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "subtitle-model".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: digest.clone(),
                consumer_kind: "subtitle_model_operation".into(),
                consumer_ref: digest,
                target_node_id: Some(node_id.into()),
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
}

#[cfg(test)]
fn generation_enqueue(
    file: &plurx_core::domain::MediaFile,
    audio_index: i64,
    language: &str,
    model: &CatalogModel,
) -> Result<EnqueueJob, StoreError> {
    let payload = managed_payload(file, audio_index, language, model);
    let key = plurx_core::store::background_jobs_transcription::artifact_key(&payload)?;
    let now = crate::clock::clock_ms();
    Ok(EnqueueJob {
        id: uuid::Uuid::new_v4().to_string(),
        payload,
        dedupe_key: format!("transcription:{key}"),
        priority: 0,
        not_before_ms: now,
        now_ms: now,
        request: JobRequest {
            scope: "subtitle-transcription".into(),
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: key.clone(),
            consumer_kind: "subtitle_transcribe_managed".into(),
            consumer_ref: key,
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    })
}

// This recipe revision binds PCM silence/EOF normalization independently of
// the common engine adapter. Unreleased older recipe jobs are not reinterpreted.
const MANAGED_NORMALIZATION_REVISION: &str = "mono16k-s16-digital-zero-pcm-eof-v1";
fn managed_pipeline_digest(
    profile: &plurx_core::store::background_jobs_transcription::ManagedProfile,
    model: &CatalogModel,
    audio_index: i64,
    language: &str,
) -> String {
    hex::encode(Sha256::digest(format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        MANAGED_NORMALIZATION_REVISION,
        profile.adapter_contract,
        profile.catalog_revision,
        model.sha256,
        audio_index,
        language
    )))
}
fn managed_recipe_current(payload: &JobPayload, model: &CatalogModel) -> bool {
    match payload {
        JobPayload::SubtitleTranscribeManaged {
            profile,
            audio_index,
            language,
            pipeline_digest,
            ..
        } => pipeline_digest == &managed_pipeline_digest(profile, model, *audio_index, language),
        _ => false,
    }
}
#[cfg(test)]
fn managed_payload(
    file: &plurx_core::domain::MediaFile,
    audio_index: i64,
    language: &str,
    model: &CatalogModel,
) -> JobPayload {
    let profile = plurx_core::store::background_jobs_transcription::ManagedProfile {
        model_id: model.id.clone(),
        catalog_revision: catalog().revision.clone(),
        adapter_contract: catalog().adapter_contract.clone(),
    };
    let pipeline_digest = managed_pipeline_digest(&profile, model, audio_index, language);
    JobPayload::SubtitleTranscribeManaged {
        file_id: file.id,
        audio_index,
        source_size: file.size,
        source_mtime: file.mtime,
        language: language.into(),
        model_sha256: model.sha256.clone(),
        pipeline_digest,
        profile,
    }
}

impl WorkerObservation {
    pub fn bounded(&self, node: &str) -> bool {
        self.node_id == node
            && self.node_id.len() <= 256
            && self.label.len() <= 256
            && self.observed_at_ms >= 0
            && self.expires_at_ms >= self.observed_at_ms
            && self.expires_at_ms.saturating_sub(self.observed_at_ms) <= 60_000
            && self.models.len() <= 5
            && self.waits.len() <= 32
            && self.cores.is_none_or(|cores| (1..=4096).contains(&cores))
            && self.requirements.as_ref().is_none_or(|rows| {
                rows.len() <= 4 && rows.iter().all(self_install::Requirement::bounded)
            })
            && self.engine.as_ref().is_none_or(|engine| {
                engine.contract.len() <= 256
                    && engine.platform.len() <= 64
                    && engine.binary_sha256.len() <= 64
                    && engine.device.len() <= 16
                    && matches!(
                        engine.status.as_str(),
                        "available" | "missing" | "unqualified"
                    )
            })
            && self.models.iter().all(|model| {
                model.model_id.len() <= 64
                    && model.model_sha256.len() == 64
                    && matches!(
                        model.status.as_str(),
                        "missing"
                            | "unverified_cache"
                            | "installed"
                            | "verified"
                            | "verification_failed"
                            | "unknown"
                    )
                    && model
                        .reason
                        .as_ref()
                        .is_none_or(|reason| reason.len() <= 64)
            })
            && self.waits.iter().all(|wait| {
                uuid::Uuid::parse_str(&wait.job_id).is_ok()
                    && matches!(
                        wait.reason.as_str(),
                        "waiting_for_playback_capacity"
                            | "no_compatible_worker"
                            | "engine_unavailable"
                            | "model_verification_failed"
                            | "worker_observation_unavailable"
                            | "worker_source_unavailable"
                    )
            })
    }
}
/// One engine the package carries and what this boot has shown about it.
pub struct SpeechEngineReport {
    pub device: &'static str,
    /// Models with a receipt for this engine from this boot.
    pub proved: Vec<String>,
    /// Models on which this engine failed since it was last verified.
    pub failed: Vec<String>,
}

/// The package's engines as this node sees them.
pub struct SpeechReport {
    pub engines: Vec<SpeechEngineReport>,
    /// Why a GPU engine the package carries cannot be run here.
    pub gpu_unavailable: Option<String>,
    /// What this boot's verifications measured, per model, where the package
    /// carries both engines.
    pub comparisons: Vec<SpeechComparison>,
    /// Models whose GPU proof is not done, each with its reason code.
    pub unproved: Vec<(String, &'static str)>,
}

/// One model's measured costs on each engine, and what follows from them.
pub struct SpeechComparison {
    pub model: String,
    /// One cold window.
    pub window: SpeechCost,
    /// The compute a whole-file pass repeats.
    pub track: SpeechCost,
}

pub struct SpeechCost {
    pub cpu_ms: Option<u64>,
    pub gpu_ms: Option<u64>,
    pub gpu_runs: bool,
}

/// The package's engines as this node sees them: the portable CPU engine
/// first, then the GPU engine when one is packaged. Advisory reading only.
pub async fn speech_engine_report(
    store: &dyn plurx_core::store::Store,
    runtime: &Runtime,
    node_id: &str,
) -> Result<SpeechReport, String> {
    let engines = artifacts::inspect_engines().await?;
    let proofs = selection::Proofs::load(store, node_id)
        .await
        .map_err(|_| "model_receipts_unavailable".to_owned())?;
    let receipts = &proofs.receipts;
    let comparisons = engines.accelerated.as_ref().map_or_else(Vec::new, |gpu| {
        catalog()
            .models
            .iter()
            .filter_map(|spec| {
                let row = |engine: &Engine| {
                    proofs.engines.iter().find(|row| {
                        row.receipt.boot_id == runtime.boot_id
                            && row.receipt.model_id == spec.id
                            && row.receipt.engine_sha256 == engine.binary_sha256
                    })
                };
                let (cpu, accelerated) = (row(&engines.cpu), row(gpu));
                (cpu.is_some() || accelerated.is_some()).then(|| {
                    let cost = |work: selection::Work| {
                        let of = |row: Option<&plurx_core::store::background_jobs_transcription::SubtitleEngineReceipt>| {
                            row.and_then(|row| work.cost(row.window_ms, row.compute_ms))
                        };
                        let (cpu_ms, gpu_ms) = (of(cpu), of(accelerated));
                        SpeechCost {
                            cpu_ms,
                            gpu_ms,
                            gpu_runs: selection::gpu_measured_faster(cpu_ms, gpu_ms)
                                && !runtime
                                    .translation
                                    .accelerator_failed(&gpu.binary_sha256, &spec.id),
                        }
                    };
                    SpeechComparison {
                        model: spec.id.clone(),
                        window: cost(selection::Work::Window),
                        track: cost(selection::Work::Track),
                    }
                })
            })
            .collect()
    });
    let reports = std::iter::once(&engines.cpu)
        .chain(&engines.accelerated)
        .map(|engine| {
            let mut report = SpeechEngineReport {
                device: engine.device.name(),
                proved: Vec::new(),
                failed: Vec::new(),
            };
            for receipt in receipts.iter().filter(|receipt| {
                receipt.boot_id == runtime.boot_id && receipt.engine_sha256 == engine.binary_sha256
            }) {
                report.proved.push(receipt.model_id.clone());
            }
            report.proved.sort();
            report.proved.dedup();
            if engine.device != artifacts::RecognizerDevice::Cpu {
                report.failed = catalog()
                    .models
                    .iter()
                    .filter(|spec| {
                        runtime
                            .translation
                            .accelerator_failed(&engine.binary_sha256, &spec.id)
                    })
                    .map(|spec| spec.id.clone())
                    .collect();
                report.proved.retain(|model| !report.failed.contains(model));
            }
            report
        })
        .collect();
    let unproved = runtime
        .gpu_parts
        .read()
        .await
        .iter()
        .map(|(model, part)| (model.clone(), part.reason))
        .collect();
    Ok(SpeechReport {
        unproved,
        engines: reports,
        gpu_unavailable: engines.accelerated_unavailable.clone(),
        comparisons,
    })
}

/// The VAD companion has no individual self-test receipt. Check its digest
/// through the same identity-keyed cache used by inference and installation.
pub(crate) async fn verified_speech_vad(
    root: &std::path::Path,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<plurx_core::fs_secure::FileIdentity, String> {
    artifacts::open_model_cancellable(
        root,
        &crate::subtitle_translation::profile::vad_spec(),
        shutdown,
    )
    .await
    .map(|model| model.identity)
}

pub struct ModelWorker<'a> {
    pub local: crate::subtitle_translation::LocalWorker<'a>,
    pub cluster: &'a plurxd_cluster::cluster::Cluster,
}

impl ModelWorker<'_> {
    pub fn install_deps(&self) -> self_install::InstallDeps<'_> {
        self_install::InstallDeps {
            store: self.local.store.as_ref(),
            subtitle_models: self.local.models,
            node_id: self.local.node_id,
            authority: std::sync::Arc::clone(&self.local.authority),
        }
    }
}

async fn refresh_local(state: &ModelWorker<'_>) -> Result<(), StoreError> {
    let now = crate::clock::clock_ms();
    let inspected = artifacts::inspect_engines().await;
    let engines = inspected.as_ref().ok();
    let mut accelerated_in_use = false;
    let proofs = selection::Proofs::load(state.local.store.as_ref(), state.local.node_id).await?;
    let receipts = &proofs.receipts;
    let vad_available = verified_speech_vad(&state.local.models.root, state.local.shutdown)
        .await
        .is_ok();
    let mut models = Vec::new();
    for spec in &catalog().models {
        let opened = if state.local.models.root.is_absolute() {
            artifacts::model_identity(&state.local.models.root, spec).await
        } else {
            Err("model_store_unavailable".into())
        };
        let receipt = receipts
            .iter()
            .find(|receipt| receipt.model_id == spec.id && receipt.model_sha256 == spec.sha256);
        let failed = state
            .local
            .models
            .verification_failures
            .read()
            .await
            .contains(&spec.id);
        let accepted = opened.as_ref().ok().is_some_and(|identity| {
            accepted_model_identity(state.local.node_id, spec, *identity, receipt)
        });
        let verified = accepted
            && !failed
            && opened
                .as_ref()
                .ok()
                .zip(engines)
                .is_some_and(|(model, engines)| {
                    let boot = state.local.boot();
                    let translation = &state.local.models.translation;
                    let engine = proofs.choose(
                        translation,
                        boot,
                        spec,
                        engines,
                        *model,
                        selection::Work::Window,
                    );
                    let usable = proofs.usable(translation, boot, spec, engine, *model);
                    accelerated_in_use |=
                        usable && engine.device != artifacts::RecognizerDevice::Cpu;
                    usable
                });
        let needs_vad = crate::subtitle_translation::profile::model_specs()
            .iter()
            .any(|progressive| progressive.id == spec.id);
        let verified = verified && (!needs_vad || vad_available);
        let status = if opened.is_ok() && (!accepted || (needs_vad && !vad_available)) {
            "unverified_cache"
        } else if failed {
            "verification_failed"
        } else if verified {
            "verified"
        } else if opened.is_ok() {
            "installed"
        } else if opened.as_ref().err().is_some_and(|error| {
            matches!(
                error.as_str(),
                "model_not_installed" | "model_store_unavailable"
            )
        }) {
            "missing"
        } else {
            "unknown"
        };
        models.push(ModelObservation {
            model_id: spec.id.clone(),
            model_sha256: spec.sha256.clone(),
            status: status.into(),
            verified_at_ms: verified.then(|| receipt.expect("verified receipt").verified_at_ms),
            reason: if status == "unknown" || status == "verification_failed" {
                Some("model_verification_failed".into())
            } else {
                None
            },
        });
        if !verified && !failed && (!needs_vad || vad_available) {
            if let Some((model, engines)) = opened.as_ref().ok().zip(engines) {
                requalify_accepted_model(state, spec, *model, engines.cpu.identity, receipt)
                    .await?;
            }
        }
        // The GPU proof is scheduled once the CPU one stands, by the same
        // automatic verification, and only while a session could be taken.
        if verified {
            if let Some(((model, engines), part)) = opened
                .as_ref()
                .ok()
                .zip(engines)
                .filter(|(_, engines)| engines.accelerated.is_some())
                .zip(state.local.models.gpu_part_to_schedule(&spec.id).await)
            {
                match state.local.transcode.speech_gpu_refusal().await {
                    Some(reason) => {
                        state
                            .local
                            .models
                            .note_gpu_part(&spec.id, reason, false)
                            .await
                    }
                    None => {
                        let key = verification_identity(
                            &spec.id,
                            *model,
                            engines.cpu.identity,
                            Some(part.attempt),
                        );
                        schedule_automatic_verification(state, spec, &key).await?;
                    }
                }
            }
        }
    }
    let waits = state
        .local
        .models
        .waits
        .read()
        .await
        .iter()
        .filter(|(_, (when, _))| when.elapsed() <= OBSERVATION_TTL)
        .map(|(job_id, (_, reason))| JobWaitObservation {
            job_id: job_id.clone(),
            reason: reason.clone(),
        })
        .collect();
    let observation = WorkerObservation {
        node_id: state.local.node_id.to_owned(),
        label: state.local.node_name.chars().take(64).collect(),
        eligible: state.cluster.ready() && !state.cluster.maintenance_active(),
        observed_at_ms: now,
        expires_at_ms: now.saturating_add(60_000),
        engine: Some(EngineObservation::observed(inspected.as_ref().map(
            |engines| match &engines.accelerated {
                Some(engine) if accelerated_in_use => engine,
                _ => &engines.cpu,
            },
        ))),
        models,
        waits,
        cores: std::thread::available_parallelism()
            .ok()
            .and_then(|cores| u32::try_from(cores.get()).ok()),
        requirements: state.local.models.self_install.observed().await,
    };
    *state.local.models.local.write().await = Some((Instant::now(), observation));
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum ModelOperationOrigin<'a> {
    Explicit,
    /// The node's own install of a model its saved settings need
    /// ([`self_install`]), bound to the boot that enqueued it.
    SelfInstall {
        boot_id: &'a str,
    },
    Automatic {
        boot_id: &'a str,
        identity_sha: &'a str,
    },
}

fn model_operation_origin<'a>(
    job: &'a BackgroundJob,
    payload: &JobPayload,
) -> Option<ModelOperationOrigin<'a>> {
    let JobPayload::SubtitleModelOperation { action, .. } = payload else {
        return None;
    };
    let digest = hex::encode(Sha256::digest(serde_json::to_vec(payload).ok()?));
    let prefix = format!("subtitle-model:{digest}:");
    let suffix = job.dedupe_key.strip_prefix(&prefix)?;
    if suffix == "request" {
        return Some(ModelOperationOrigin::Explicit);
    }
    if let Some(rest) = suffix.strip_prefix(self_install::KEY_PREFIX) {
        let (boot_id, attempt) = rest.split_once(':')?;
        return (*action == ModelAction::Install
            && uuid::Uuid::parse_str(boot_id).is_ok()
            && !attempt.is_empty()
            && attempt.len() <= 4
            && attempt.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some(ModelOperationOrigin::SelfInstall { boot_id });
    }
    let (boot_id, identity_sha) = suffix.split_once(':')?;
    (*action == ModelAction::Verify
        && uuid::Uuid::parse_str(boot_id).is_ok()
        && identity_sha.len() == 64
        && identity_sha
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then_some(ModelOperationOrigin::Automatic {
        boot_id,
        identity_sha,
    })
}

fn automatic_model_operation_current(
    state: &ModelWorker<'_>,
    job: &BackgroundJob,
    payload: &JobPayload,
    spec: &CatalogModel,
    model: plurx_core::fs_secure::FileIdentity,
    engine: plurx_core::fs_secure::FileIdentity,
    receipt: Option<&plurx_core::store::background_jobs_transcription::SubtitleModelReceipt>,
) -> bool {
    let Some(ModelOperationOrigin::Automatic {
        boot_id,
        identity_sha,
    }) = model_operation_origin(job, payload)
    else {
        return false;
    };
    let key = verification_identity(&spec.id, model, engine, None);
    boot_id == state.local.models.boot_id
        && accepted_model_identity(state.local.node_id, spec, model, receipt)
        && identity_sha == hex::encode(Sha256::digest(key.as_bytes()))
}

/// The part of a verification this model operation is: the GPU part when it
/// is the automatic verification scheduled for the open GPU proof.
async fn verification_part(
    state: &ModelWorker<'_>,
    job: &BackgroundJob,
    payload: &JobPayload,
    spec: &CatalogModel,
    model: plurx_core::fs_secure::FileIdentity,
    engine: plurx_core::fs_secure::FileIdentity,
) -> VerifyPart {
    let Some(ModelOperationOrigin::Automatic {
        boot_id,
        identity_sha,
    }) = model_operation_origin(job, payload)
    else {
        return VerifyPart::Cpu;
    };
    let Some(part) = state.local.models.gpu_part(&spec.id).await else {
        return VerifyPart::Cpu;
    };
    let key = verification_identity(&spec.id, model, engine, Some(part.attempt));
    if part.open
        && boot_id == state.local.models.boot_id
        && identity_sha == hex::encode(Sha256::digest(key.as_bytes()))
    {
        VerifyPart::Gpu
    } else {
        VerifyPart::Cpu
    }
}

async fn retire_obsolete_model_operation(
    state: &ModelWorker<'_>,
    job: &BackgroundJob,
    spec: &CatalogModel,
) -> Result<(), StoreError> {
    state
        .local
        .store
        .cancel_job(plurx_core::store::background_jobs::CancelJob {
            job_id: job.id.clone(),
            now_ms: crate::clock::clock_ms(),
        })
        .await?;
    // A failed or stale queued attempt must not suppress a fresh current-boot
    // verification. Durable admission still coalesces an already-current job.
    state
        .local
        .models
        .automatic_verifications
        .write()
        .await
        .remove(&spec.id);
    Ok(())
}

/// Only a successfully accepted installation may be requalified automatically.
/// A cancelled/crashed first install or replacement can leave immutable cache
/// bytes, but those bytes do not carry permission to finish the stopped work.
/// Explicit Install/Test may deliberately qualify them in its own fenced job.
async fn requalify_accepted_model(
    state: &ModelWorker<'_>,
    spec: &CatalogModel,
    model: plurx_core::fs_secure::FileIdentity,
    engine: plurx_core::fs_secure::FileIdentity,
    receipt: Option<&plurx_core::store::background_jobs_transcription::SubtitleModelReceipt>,
) -> Result<bool, StoreError> {
    if !accepted_model_identity(state.local.node_id, spec, model, receipt) {
        return Ok(false);
    }
    let key = verification_identity(&spec.id, model, engine, None);
    schedule_automatic_verification(state, spec, &key).await
}

async fn schedule_automatic_verification(
    state: &ModelWorker<'_>,
    spec: &CatalogModel,
    identity: &str,
) -> Result<bool, StoreError> {
    // A node that may not run the verification queues none: a learner never
    // runs AI subtitle work (owner, 2026-12-19), and its boot-scoped row
    // would otherwise sit queued forever. Maintenance retries next refresh.
    if !state
        .local
        .authority
        .may_execute_job(plurx_core::store::background_jobs::JobKind::SubtitleModelOperation)
        .await
    {
        return Ok(false);
    }
    if state
        .local
        .models
        .automatic_verifications
        .read()
        .await
        .get(&spec.id)
        .is_some_and(|saved| saved == identity)
    {
        return Ok(true);
    }
    let outcome = enqueue_model_operation(
        state.local.store.as_ref(),
        spec,
        state.local.node_id,
        ModelAction::Verify,
        Some(&format!(
            "{}:{}",
            state.local.models.boot_id,
            hex::encode(Sha256::digest(identity.as_bytes()))
        )),
    )
    .await?;
    let scheduled = matches!(
        outcome,
        EnqueueOutcome::Accepted { .. }
            | EnqueueOutcome::Existing {
                cancelled: false,
                ..
            }
    );
    if scheduled {
        state
            .local
            .models
            .automatic_verifications
            .write()
            .await
            .insert(spec.id.clone(), identity.into());
    }
    Ok(scheduled)
}

struct PreparedSource {
    file: plurx_core::domain::MediaFile,
    held: crate::fragment_index_cluster::SourceFence,
}
enum SourceEligibility {
    Ready(Box<PreparedSource>),
    LocalUnavailable,
    Obsolete,
}
async fn prepare_generation_source(
    state: &ModelWorker<'_>,
    payload: &JobPayload,
) -> Result<SourceEligibility, StoreError> {
    let JobPayload::SubtitleTranscribeManaged {
        file_id,
        source_size,
        source_mtime,
        ..
    } = payload
    else {
        return Ok(SourceEligibility::Obsolete);
    };
    let Some(file) = state.local.store.get_file(*file_id).await? else {
        return Ok(SourceEligibility::Obsolete);
    };
    if file.size != *source_size || file.mtime != *source_mtime {
        return Ok(SourceEligibility::Obsolete);
    }
    let Ok(held) = crate::fragment_index_cluster::open_source_playback_fence(&file, None).await
    else {
        return Ok(SourceEligibility::LocalUnavailable);
    };
    Ok(SourceEligibility::Ready(Box::new(PreparedSource {
        file,
        held,
    })))
}

#[cfg(test)]
const MANAGED_SCHEDULE_KEY: &str = "subtitles.transcription.managed.schedule.v1";
#[cfg(test)]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    version: u8,
    configuration_revision: String,
    next_run_ms: i64,
    cursor: i64,
}
#[cfg(test)]
impl Schedule {
    fn current(raw: Option<&str>, revision: &str) -> Self {
        raw.filter(|raw| raw.len() <= 512)
            .and_then(|raw| serde_json::from_str::<Self>(raw).ok())
            .filter(|value| {
                value.version == 1
                    && value.configuration_revision == revision
                    && value.next_run_ms >= 0
                    && value.cursor >= 0
            })
            .unwrap_or_else(|| Self {
                version: 1,
                configuration_revision: revision.into(),
                next_run_ms: 0,
                cursor: 0,
            })
    }
    fn encoded(&self) -> Result<String, StoreError> {
        serde_json::to_string(self).map_err(|error| StoreError::Task(error.to_string()))
    }
}
async fn next_candidates(
    state: &ModelWorker<'_>,
    kinds: Vec<plurx_core::store::background_jobs::JobKind>,
) -> Result<plurx_core::store::background_jobs::CandidatePage, StoreError> {
    let mut cursor = state.local.models.candidate_cursor.write().await;
    let page = state
        .local
        .store
        .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
            node_id: state.local.node_id.to_owned(),
            kinds,
            after: cursor.clone(),
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await?;
    *cursor = page.next.clone();
    Ok(page)
}

#[cfg(test)]
async fn automatic_page(
    state: &ModelWorker<'_>,
    settings: &config::Snapshot,
    lease: &crate::job_lease::ActiveJobLease,
) -> Result<(), StoreError> {
    let Some(model) = catalog().models.iter().find(|model| {
        model.id == settings.model_id && model.languages.contains(&settings.language)
    }) else {
        return Ok(());
    };
    if settings.mode != config::Mode::Managed
        || !settings.effective_enabled
        || settings.interval_mins == 0
    {
        return Ok(());
    }
    let now = crate::clock::clock_ms();
    let raw = state.local.store.get_setting(MANAGED_SCHEDULE_KEY).await?;
    let mut schedule = Schedule::current(raw.as_deref(), &settings.revision);
    if schedule.next_run_ms > now {
        return Ok(());
    }
    schedule.next_run_ms = now.saturating_add(i64::from(settings.interval_mins) * 60_000);
    let publisher = lease.publisher(state.local.store.as_ref());
    publisher
        .put_setting(MANAGED_SCHEDULE_KEY, &schedule.encoded()?)
        .await?;
    let ids = state
        .local
        .store
        .subtitle_candidate_file_ids(schedule.cursor, 8)
        .await?;
    for id in &ids {
        let current = config::read(state.local.store.as_ref()).await?;
        if current.mode != config::Mode::Managed
            || !current.effective_enabled
            || current.revision != settings.revision
        {
            break;
        }
        if let Some(file) = state.local.store.get_file(*id).await? {
            if crate::subtitle_transcription::eligible(&file)
                && !file.subtitle_streams.iter().any(|track| {
                    spoken_language_tag(track.language.as_deref()).as_deref()
                        == Some(settings.language.as_str())
                })
            {
                let matching = |track: &&plurx_core::domain::AudioStream| {
                    spoken_language_tag(track.language.as_deref()).as_deref()
                        == Some(settings.language.as_str())
                };
                if let Some(audio) = file
                    .audio_streams
                    .iter()
                    .filter(matching)
                    .find(|track| track.default)
                    .or_else(|| file.audio_streams.iter().find(matching))
                {
                    let _ = publisher
                        .enqueue_transcription(generation_enqueue(
                            &file,
                            audio.index,
                            &settings.language,
                            model,
                        )?)
                        .await?;
                }
            }
        }
        schedule.cursor = *id;
        publisher
            .put_setting(MANAGED_SCHEDULE_KEY, &schedule.encoded()?)
            .await?;
    }
    if ids.is_empty() {
        schedule.cursor = 0;
        publisher
            .put_setting(MANAGED_SCHEDULE_KEY, &schedule.encoded()?)
            .await?;
    }
    Ok(())
}

/// Whether this node's role, not a passing state, refuses AI subtitle work:
/// it may run other immutable work but not AI subtitle work, which is a
/// ready learner (owner, 2026-12-19). Maintenance and lost membership refuse
/// every kind, so they answer false and keep their queued rows.
pub(crate) async fn refuses_ai_subtitles_by_role(
    authority: &dyn plurx_core::cluster::coordination::ClusterJobAuthority,
) -> bool {
    use plurx_core::store::background_jobs::JobKind;
    !authority
        .may_execute_job(JobKind::SubtitleModelOperation)
        .await
        && authority.may_execute_job(JobKind::FragmentIndexBuild).await
}

pub async fn worker_pass(
    state: &ModelWorker<'_>,
    shutdown: &tokio_util::sync::CancellationToken,
) -> Result<(), StoreError> {
    refresh_local(state).await?;
    if let Err(error) = self_install::pass(&state.install_deps()).await {
        tracing::debug!(%error, "AI subtitles self-install pass stopped");
    }
    use plurx_core::store::background_jobs::{ClaimJob, JobKind, JobSettlement};
    let authority = std::sync::Arc::clone(&state.local.authority);
    let candidates = next_candidates(state, vec![JobKind::SubtitleModelOperation]).await?;
    for candidate in candidates.jobs {
        let payload = candidate.supported_payload()?;
        if matches!(&payload,JobPayload::SubtitleModelOperation{action,..} if action.is_translation())
        {
            // A queued row of the removed per-profile translation path: the
            // one model operation replaced it, so settle it unrun.
            state
                .local
                .store
                .cancel_job(plurx_core::store::background_jobs::CancelJob {
                    job_id: candidate.id.clone(),
                    now_ms: crate::clock::clock_ms(),
                })
                .await?;
            continue;
        }
        let kind = payload.kind();
        if shutdown.is_cancelled() {
            continue;
        }
        if !authority.may_execute_job(kind).await {
            // A model operation names the node whose model it installs or
            // tests, so only that node could ever run it. On a learner,
            // which runs no AI subtitle work (owner, 2026-12-19), settle
            // its own rows instead of leaving them queued forever.
            if payload.target_node_id() == Some(state.local.node_id)
                && refuses_ai_subtitles_by_role(authority.as_ref()).await
            {
                tracing::info!(
                    job_id = %candidate.id,
                    "learner cancelled its own AI subtitle model operation: learners run no AI subtitle work"
                );
                state
                    .local
                    .store
                    .cancel_job(plurx_core::store::background_jobs::CancelJob {
                        job_id: candidate.id.clone(),
                        now_ms: crate::clock::clock_ms(),
                    })
                    .await?;
            }
            continue;
        }
        let spec = match &payload {
            JobPayload::SubtitleModelOperation {
                model_id,
                catalog_revision,
                model_sha256,
                adapter_contract,
                ..
            } => accepted_model_spec(catalog_revision, model_id, model_sha256, adapter_contract),
            JobPayload::SubtitleTranscribeManaged {
                model_sha256,
                profile,
                ..
            } => accepted_model_spec(
                &profile.catalog_revision,
                &profile.model_id,
                model_sha256,
                &profile.adapter_contract,
            ),
            _ => None,
        };
        let Some(spec) = spec else {
            state
                .local
                .models
                .record_wait(&candidate.id, "no_compatible_worker")
                .await;
            continue;
        };
        if matches!(payload, JobPayload::SubtitleTranscribeManaged { .. })
            && !managed_recipe_current(&payload, spec)
        {
            state
                .local
                .models
                .record_wait(&candidate.id, "no_compatible_worker")
                .await;
            continue;
        }
        let generation = matches!(payload, JobPayload::SubtitleTranscribeManaged { .. });
        let automatic_model_identity = if !generation {
            match model_operation_origin(&candidate, &payload) {
                Some(ModelOperationOrigin::Explicit) => None,
                Some(ModelOperationOrigin::SelfInstall { boot_id }) => {
                    if boot_id != state.local.models.boot_id {
                        // A previous boot's self-install; this boot decides
                        // afresh and enqueues its own.
                        retire_obsolete_model_operation(state, &candidate, spec).await?;
                        continue;
                    }
                    None
                }
                Some(ModelOperationOrigin::Automatic { boot_id, .. }) => {
                    let model = artifacts::model_identity(&state.local.models.root, spec)
                        .await
                        .ok();
                    let receipts = state
                        .local
                        .store
                        .subtitle_model_receipts(state.local.node_id)
                        .await?;
                    let receipt = receipts.iter().find(|receipt| receipt.model_id == spec.id);
                    if boot_id != state.local.models.boot_id
                        || !model.is_some_and(|model| {
                            accepted_model_identity(state.local.node_id, spec, model, receipt)
                        })
                    {
                        retire_obsolete_model_operation(state, &candidate, spec).await?;
                        continue;
                    }
                    model
                }
                None => {
                    retire_obsolete_model_operation(state, &candidate, spec).await?;
                    continue;
                }
            }
        } else {
            None
        };
        let engines = match artifacts::inspect_engines().await {
            Ok(engines) => engines,
            Err(_) => {
                state
                    .local
                    .models
                    .record_wait(&candidate.id, "engine_unavailable")
                    .await;
                continue;
            }
        };
        let mut part = VerifyPart::Cpu;
        if let Some(model) = automatic_model_identity {
            let receipts = state
                .local
                .store
                .subtitle_model_receipts(state.local.node_id)
                .await?;
            let receipt = receipts.iter().find(|receipt| receipt.model_id == spec.id);
            part = verification_part(
                state,
                &candidate,
                &payload,
                spec,
                model,
                engines.cpu.identity,
            )
            .await;
            if part == VerifyPart::Cpu
                && !automatic_model_operation_current(
                    state,
                    &candidate,
                    &payload,
                    spec,
                    model,
                    engines.cpu.identity,
                    receipt,
                )
            {
                retire_obsolete_model_operation(state, &candidate, spec).await?;
                continue;
            }
        }
        // Generation runs one engine, chosen before the claim; a model
        // operation proves every engine the package carries.
        let mut use_accelerated = false;
        let model_identity = if generation {
            let model = match artifacts::model_identity(&state.local.models.root, spec).await {
                Ok(model) => model,
                Err(_) => {
                    state
                        .local
                        .models
                        .record_wait(&candidate.id, "no_compatible_worker")
                        .await;
                    continue;
                }
            };
            let proofs =
                selection::Proofs::load(state.local.store.as_ref(), state.local.node_id).await?;
            let translation = &state.local.models.translation;
            let engine = proofs.choose(
                translation,
                state.local.boot(),
                spec,
                &engines,
                model,
                selection::Work::Track,
            );
            use_accelerated = engine.device != artifacts::RecognizerDevice::Cpu;
            if state
                .local
                .models
                .verification_failures
                .read()
                .await
                .contains(&spec.id)
                || !proofs.usable(translation, state.local.boot(), spec, engine, model)
            {
                state
                    .local
                    .models
                    .record_wait(&candidate.id, "model_verification_failed")
                    .await;
                continue;
            }
            Some(model)
        } else {
            None
        };
        let prepared_source = if generation {
            match prepare_generation_source(state, &payload).await? {
                SourceEligibility::Ready(source) => Some(source),
                SourceEligibility::LocalUnavailable => {
                    state
                        .local
                        .models
                        .record_wait(&candidate.id, "worker_source_unavailable")
                        .await;
                    continue;
                }
                SourceEligibility::Obsolete => {
                    state
                        .local
                        .store
                        .cancel_job(plurx_core::store::background_jobs::CancelJob {
                            job_id: candidate.id.clone(),
                            now_ms: crate::clock::clock_ms(),
                        })
                        .await?;
                    continue;
                }
            }
        } else {
            None
        };
        let admission = if generation {
            match state
                .local
                .transcode
                .admit_fragment(crate::subtitle_transcription::TRANSCRIPTION_THREADS)
                .await
            {
                Some(admission) if state.local.transcode.fragment_worker_idle(&admission) => {
                    Some(std::sync::Arc::new(admission))
                }
                _ => {
                    state
                        .local
                        .models
                        .record_wait(&candidate.id, "waiting_for_playback_capacity")
                        .await;
                    continue;
                }
            }
        } else {
            None
        };
        let now = crate::clock::clock_ms();
        let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
            state.local.store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: state.local.node_id.to_owned(),
                boot_id: state.local.models.boot_id.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            continue;
        };
        let active = crate::background_jobs::ActiveBackgroundJob::start(
            std::sync::Arc::clone(state.local.store),
            std::sync::Arc::clone(&authority),
            job.token
                .clone()
                .ok_or_else(|| StoreError::Task("subtitle claim token missing".into()))?,
            deadline,
            kind,
        )
        .await?;
        let fence = active.fence();
        let cancel = fence.loss_token().child_token();
        // Keep the claimed job's inference and verification futures out of the
        // worker frame that also polls receipt reads and lease heartbeats.
        let operation = crate::background_work::box_background_work(|| async {
            if let JobPayload::SubtitleModelOperation { action, .. } = &payload {
                if !fence
                    .observe_subtitle(if *action == ModelAction::Install {
                        plurx_core::store::background_jobs_transcription::SubtitlePhase::Downloading
                    } else {
                        plurx_core::store::background_jobs_transcription::SubtitlePhase::Verifying
                    })
                    .await?
                {
                    return Err(StoreError::Task("subtitle_operation_fenced".into()));
                }
                let preadmission = if *action == ModelAction::Verify {
                    Some(admit_model_test(state, &fence, &cancel).await?)
                } else {
                    None
                };
                // Refused before the model is hashed: the CPU proof already
                // stands, and there is nothing else for this job to do.
                if part == VerifyPart::Gpu {
                    let admission = preadmission.as_ref().expect("verification admission");
                    if let Err(reason) = state.local.transcode.claim_speech_gpu(admission).await {
                        return Err(StoreError::Task(format!("{GPU_UNPROVED}{reason}")));
                    }
                }
                let model = match action {
                    ModelAction::Install => {
                        if crate::subtitle_translation::profile::model_specs()
                            .iter()
                            .any(|progressive| progressive.id == spec.id)
                        {
                            artifacts::install_model(
                                &state.local.models.root,
                                &crate::subtitle_translation::profile::vad_spec(),
                                &cancel,
                            )
                            .await
                            .map_err(StoreError::Task)?;
                        }
                        artifacts::install_model(&state.local.models.root, spec, &cancel)
                            .await
                            .map_err(StoreError::Task)?
                    }
                    ModelAction::Verify => {
                        hash_admitted_model(
                            state,
                            spec,
                            &cancel,
                            preadmission.as_ref().expect("verification admission"),
                        )
                        .await?
                    }
                    _ => {
                        return Err(StoreError::Task(
                            "translation model operation owned by translation worker".into(),
                        ))
                    }
                };
                if automatic_model_identity.is_some_and(|accepted| accepted != model.identity) {
                    return Err(StoreError::Task("automatic_verification_obsolete".into()));
                }
                let admission = match preadmission {
                    Some(admission) => admission,
                    None => admit_model_test(state, &fence, &cancel).await?,
                };
                admitted_work::scope(Some(&admission), async {
                    if !state.local.transcode.speech_capacity_available(&admission) {
                        return Err(StoreError::Task("waiting_for_playback_capacity".into()));
                    }
                    if !fence
                        .observe_subtitle(
                            plurx_core::store::background_jobs_transcription::SubtitlePhase::Verifying,
                        )
                        .await?
                    {
                        return Err(StoreError::Task("subtitle_operation_fenced".into()));
                    }
                    let runs = run_verification(&engines, part, |engine| {
                        prove_engine(state, spec, engine, &model, &fence, &admission, &cancel)
                    })
                    .await?;
                    if cancel.is_cancelled() {
                        return Err(StoreError::Task("worker_interrupted".into()));
                    }
                    let named = artifacts::model_identity(&state.local.models.root, spec)
                        .await
                        .map_err(StoreError::Task)?;
                    if named != model.identity {
                        return Err(StoreError::Task(
                            if automatic_model_identity.is_some() {
                                "automatic_verification_obsolete"
                            } else {
                                "artifact_changed"
                            }
                            .into(),
                        ));
                    }
                    for (engine, _) in &runs {
                        state
                            .local
                            .models
                            .translation
                            .clear_accelerator_failure(&engine.binary_sha256, &spec.id);
                    }
                    let rows = verification_rows(spec, model.identity, &runs);
                    let receipt = rows
                        .first()
                        .map(|row| row.receipt.clone())
                        .ok_or_else(|| StoreError::Task("model_self_test_failed".into()))?;
                    fence.publish_subtitle_model(payload.clone(), receipt, rows).await
                })
                .await
            } else if let JobPayload::SubtitleTranscribeManaged {
                file_id,
                source_size,
                source_mtime,
                ..
            } = &payload
            {
                let source = prepared_source
                    .as_ref()
                    .expect("preclaim source eligibility");
                let current = state
                    .local
                    .store
                    .get_file(*file_id)
                    .await?
                    .ok_or_else(|| StoreError::Task("source_changed".into()))?;
                if current.size != *source_size || current.mtime != *source_mtime {
                    return Err(StoreError::Task("source_changed".into()));
                }
                if !source.held.unchanged().await
                    || crate::fragment_index_cluster::open_source_playback_fence(
                        &source.file,
                        Some(source.held.object_version()),
                    )
                    .await
                    .is_err()
                {
                    return Err(StoreError::Task("worker_source_unavailable".into()));
                }
                let file = &source.file;
                let model = hash_admitted_model(
                    state,
                    spec,
                    &cancel,
                    admission.as_ref().expect("generation admission"),
                )
                .await?;
                if Some(model.identity) != model_identity {
                    return Err(StoreError::Task("worker_interrupted".into()));
                }
                let chosen = if use_accelerated {
                    engines.accelerated.as_ref().unwrap_or(&engines.cpu)
                } else {
                    &engines.cpu
                };
                let engine = selection::admitted(
                    state.local.transcode,
                    admission.as_ref().expect("generation admission"),
                    &engines,
                    chosen,
                )
                .await;
                let caption = crate::subtitle_transcription::transcribe_managed(
                    state.local.transcription(),
                    file,
                    &payload,
                    engine,
                    &model,
                    &fence,
                    admission.as_ref().expect("generation admission"),
                    &cancel,
                )
                .await
                .map_err(|error| {
                    if cancel.is_cancelled() {
                        error
                    } else {
                        state.local.models.translation.attempt_error(
                            engine,
                            &spec.id,
                            &candidate.id,
                            error,
                        )
                    }
                })?;
                if !fence
                    .observe_subtitle(
                        plurx_core::store::background_jobs_transcription::SubtitlePhase::Publishing,
                    )
                    .await?
                {
                    return Err(StoreError::Task("subtitle_operation_fenced".into()));
                }
                fence.publish_transcription(payload.clone(), caption).await
            } else {
                Ok(false)
            }
        });
        let operation = admitted_work::scope(admission.as_ref(), operation);
        let operation = plurx_core::process::bounded::cancellable(cancel.clone(), operation);
        let operation = async {
            if generation {
                crate::background_jobs::budgeted(fence.source_budget(), operation).await
            } else {
                operation.await
            }
        };
        tokio::pin!(operation);
        if part == VerifyPart::Gpu {
            state.local.models.set_gpu_proving(&spec.id, true).await;
        }
        let result = loop {
            tokio::select! {
                result=&mut operation=>break result,
                ()=shutdown.cancelled()=>{cancel.cancel();break operation.await;},
                ()=tokio::time::sleep(Duration::from_secs(15))=>{let _=tokio::time::timeout(Duration::from_secs(2),refresh_local(state)).await;}
            }
        };
        if part == VerifyPart::Gpu {
            state.local.models.set_gpu_proving(&spec.id, false).await;
        }
        match result {
            Ok(true) => {
                if !generation {
                    state
                        .local
                        .models
                        .verification_failures
                        .write()
                        .await
                        .remove(&spec.id);
                    if part == VerifyPart::Cpu && engines.accelerated.is_some() {
                        state
                            .local
                            .models
                            .open_gpu_part(&spec.id, "gpu_verification_pending")
                            .await;
                    } else {
                        state.local.models.gpu_parts.write().await.remove(&spec.id);
                    }
                }
            }
            Ok(false) => {
                let _ = fence
                    .settle(JobSettlement::Stop {
                        error_code: "subtitle_publication_refused".into(),
                    })
                    .await;
            }
            Err(error) => {
                let reason = error.to_string();
                if reason.contains("automatic_verification_obsolete") {
                    let _ = fence
                        .settle(JobSettlement::Stop {
                            error_code: "automatic_verification_obsolete".into(),
                        })
                        .await;
                    state
                        .local
                        .models
                        .automatic_verifications
                        .write()
                        .await
                        .remove(&spec.id);
                    if part == VerifyPart::Gpu {
                        state
                            .local
                            .models
                            .open_gpu_part(&spec.id, "gpu_verification_pending")
                            .await;
                    }
                } else if cancel.is_cancelled()
                    || shutdown.is_cancelled()
                    || reason.contains("waiting_for_playback_capacity")
                    || reason.contains("worker_interrupted")
                    || reason.contains("worker_source_unavailable")
                {
                    if part == VerifyPart::Gpu {
                        state
                            .local
                            .models
                            .note_gpu_part(&spec.id, "interrupted", false)
                            .await;
                    }
                    let _ = fence
                        .settle(JobSettlement::Yield {
                            error_code: Some(
                                if reason.contains("worker_source_unavailable") {
                                    "worker_source_unavailable"
                                } else if reason.contains("playback") {
                                    "waiting_for_playback_capacity"
                                } else {
                                    "worker_interrupted"
                                }
                                .into(),
                            ),
                            checkpoint: None,
                            not_before_ms: crate::clock::clock_ms().saturating_add(5000),
                        })
                        .await;
                } else if part == VerifyPart::Gpu && reason.contains(CPU_RERUN_FAILED) {
                    // Neither proof moves: the GPU one is still to do.
                    tracing::warn!(
                        model = %spec.id,
                        error = %reason,
                        "CPU speech engine failed while timing the GPU engine"
                    );
                    state
                        .local
                        .models
                        .note_gpu_part(&spec.id, "gpu_verification_pending", false)
                        .await;
                    let code = reason.split(CPU_RERUN_FAILED).nth(1).unwrap_or_default();
                    let _ = fence
                        .settle(JobSettlement::Yield {
                            error_code: Some(safe_operation_error(code).into()),
                            checkpoint: None,
                            not_before_ms: crate::clock::clock_ms()
                                .saturating_add(CPU_RERUN_DELAY_MS),
                        })
                        .await;
                } else if part == VerifyPart::Gpu {
                    // The CPU proof stands whatever happened here.
                    let refused = ["hardware_session_unavailable", "hardware_sessions_disabled"]
                        .into_iter()
                        .find(|code| reason.contains(&format!("{GPU_UNPROVED}{code}")));
                    let code = match refused {
                        Some(code) => {
                            state.local.models.open_gpu_part(&spec.id, code).await;
                            code
                        }
                        None => {
                            tracing::warn!(
                                model = %spec.id,
                                error = %reason,
                                "GPU speech engine failed its self-test"
                            );
                            let engine = engines.accelerated.as_ref();
                            state
                                .local
                                .models
                                .gpu_proof_failed(
                                    engine.map(|gpu| gpu.binary_sha256.as_str()),
                                    &spec.id,
                                    &reason,
                                )
                                .await;
                            "gpu_self_test_failed"
                        }
                    };
                    let _ = fence
                        .settle(JobSettlement::Stop {
                            error_code: code.into(),
                        })
                        .await;
                } else if reason.contains("accelerator_") {
                    // The next claim of this job runs on the CPU engine.
                    let _ = fence
                        .settle(JobSettlement::Retry {
                            error_code: safe_operation_error(&reason).into(),
                            not_before_ms: crate::clock::clock_ms().saturating_add(1000),
                        })
                        .await;
                } else {
                    if !generation {
                        state
                            .local
                            .models
                            .verification_failures
                            .write()
                            .await
                            .insert(spec.id.clone());
                    }
                    let _ = fence
                        .settle(JobSettlement::Fail {
                            error_code: safe_operation_error(&reason).into(),
                        })
                        .await;
                }
            }
        }
        active.finish().await;
        refresh_local(state).await?;
        return Ok(());
    }
    Ok(())
}
/// Run the model's fixed self-test window on one engine.
async fn prove_engine(
    state: &ModelWorker<'_>,
    spec: &CatalogModel,
    engine: &Engine,
    model: &artifacts::ManagedModel,
    fence: &crate::background_jobs::JobFence,
    admission: &crate::fragment_admission::FragmentAdmission,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<(), StoreError> {
    match self_test_for(spec) {
        SelfTest::English => {
            crate::subtitle_transcription::self_test_managed(
                state.local.transcription(),
                engine,
                model,
                fence,
                admission,
                cancel,
            )
            .await
        }
        SelfTest::GermanToEnglish => {
            crate::subtitle_translation::runtime::self_test_translation(
                state.local.execution(),
                engine,
                model,
                spec,
                plurx_core::store::subtitle_translation::SpeechTask::TranslateToEnglish,
                fence,
                admission,
                cancel,
            )
            .await
        }
    }
}

async fn admit_model_test(
    state: &ModelWorker<'_>,
    fence: &crate::background_jobs::JobFence,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<std::sync::Arc<crate::fragment_admission::FragmentAdmission>, StoreError> {
    use plurx_core::store::background_jobs_transcription::SubtitlePhase;
    if !fence
        .observe_subtitle(SubtitlePhase::WaitingForCapacity)
        .await?
    {
        return Err(StoreError::Task("subtitle_operation_fenced".into()));
    }
    let admission = state
        .local
        .transcode
        .admit_speech_queued(cancel)
        .await
        .ok_or_else(|| StoreError::Task("waiting_for_playback_capacity".into()))?;
    if cancel.is_cancelled() {
        return Err(StoreError::Task("worker_interrupted".into()));
    }
    if !fence.observe_subtitle(SubtitlePhase::Verifying).await? {
        return Err(StoreError::Task("subtitle_operation_fenced".into()));
    }
    Ok(std::sync::Arc::new(admission))
}

async fn hash_admitted_model(
    state: &ModelWorker<'_>,
    spec: &CatalogModel,
    cancel: &tokio_util::sync::CancellationToken,
    admission: &std::sync::Arc<crate::fragment_admission::FragmentAdmission>,
) -> Result<artifacts::ManagedModel, StoreError> {
    if !state.local.transcode.speech_capacity_available(admission) {
        return Err(StoreError::Task("waiting_for_playback_capacity".into()));
    }
    let operation = admitted_work::scope(
        Some(admission),
        artifacts::open_model_cancellable(&state.local.models.root, spec, cancel),
    );
    tokio::pin!(operation);
    loop {
        tokio::select! {
            result=&mut operation=>return result.map_err(StoreError::Task),
            ()=tokio::time::sleep(Duration::from_millis(250))=>{
                if cancel.is_cancelled() || !state.local.transcode.speech_capacity_available(admission) {
                    let reason = if cancel.is_cancelled() { "worker_interrupted" } else { "waiting_for_playback_capacity" };
                    cancel.cancel();
                    let _ = operation.await;
                    return Err(StoreError::Task(reason.into()));
                }
            }
        }
    }
}

fn safe_operation_error(reason: &str) -> &'static str {
    let code = reason.rsplit(": ").next().unwrap_or(reason);
    let code = code.strip_prefix("accelerator_").unwrap_or(code);
    if code == crate::subtitle_translation::KILLED {
        return "inference_failed";
    }
    if [
        "decode_failed",
        "no_speech_detected",
        "inference_failed",
        "inference_timeout",
        "output_invalid",
        "output_too_large",
        "source_changed",
        "worker_interrupted",
    ]
    .contains(&code)
    {
        return match code {
            "decode_failed" => "decode_failed",
            "no_speech_detected" => "no_speech_detected",
            "inference_failed" => "inference_failed",
            "inference_timeout" => "inference_timeout",
            "output_invalid" => "output_invalid",
            "output_too_large" => "output_too_large",
            "source_changed" => "source_changed",
            _ => "worker_interrupted",
        };
    }
    if reason.contains("disk") || reason.contains("reservation") {
        "insufficient_disk"
    } else if reason.contains("download") || reason.contains("redirect") {
        "model_download_failed"
    } else if reason.contains("engine") {
        "engine_unavailable"
    } else {
        "model_verification_failed"
    }
}

#[cfg(test)]
mod tests {
    fn observation_wire(engine: EngineObservation) -> Value {
        serde_json::to_value(WorkerObservation {
            node_id: "node".into(),
            label: "node".into(),
            eligible: true,
            observed_at_ms: 1,
            expires_at_ms: 2,
            engine: Some(engine),
            models: Vec::new(),
            waits: Vec::new(),
            cores: None,
            requirements: None,
        })
        .expect("observation wire")
    }

    fn verified_engine(
        device: plurxd_media::subtitle_models::RecognizerDevice,
    ) -> Result<Engine, String> {
        let path = std::env::current_exe().expect("test binary");
        let open = || std::fs::File::open(&path).expect("held file");
        let identity = plurx_core::fs_secure::local_file_identity(&open()).expect("file identity");
        Ok(Engine {
            device,
            handle: open(),
            path: path.clone(),
            binary_sha256: "a".repeat(64),
            adapter_contract: catalog().adapter_contract.clone(),
            platform: "macos-arm64".into(),
            identity,
            self_test_handle: open(),
            self_test_identity: identity,
            self_test_sha256: "b".repeat(64),
        })
    }

    #[test]
    fn engine_observation_carries_the_verified_device() {
        use plurxd_media::subtitle_models::RecognizerDevice::{Cpu, Metal};
        for (device, name) in [(Cpu, "cpu"), (Metal, "metal")] {
            let engine = EngineObservation::observed(verified_engine(device).as_ref());
            assert_eq!(engine.device, name);
            let wire = observation_wire(engine.clone());
            assert_eq!(wire["engine"]["device"], name);
            let parsed: WorkerObservation = serde_json::from_value(wire).expect("parsed");
            assert!(parsed.bounded("node"));
            assert_eq!(parsed.engine, Some(engine));
        }
        let absent = EngineObservation::observed(Err(&"packaged_engine_missing".to_owned()));
        assert_eq!(
            (absent.status.as_str(), absent.device.as_str()),
            ("missing", "")
        );
        assert_eq!(observation_wire(absent)["engine"]["device"], "");
    }

    #[test]
    fn engine_device_is_compatible_between_releases() {
        // The released parser's shape, which ignores what it does not know.
        #[derive(Deserialize)]
        struct ReleasedEngine {
            contract: String,
            platform: String,
            binary_sha256: String,
            status: String,
        }
        let newer = observation_wire(EngineObservation::observed(
            verified_engine(plurxd_media::subtitle_models::RecognizerDevice::Metal).as_ref(),
        ));
        let released: ReleasedEngine =
            serde_json::from_value(newer["engine"].clone()).expect("released parser");
        assert_eq!(released.contract, catalog().adapter_contract);
        assert_eq!(released.platform, "macos-arm64");
        assert_eq!(released.binary_sha256, "a".repeat(64));
        assert_eq!(released.status, "available");

        let mut wire = newer;
        let fields = wire["engine"].as_object_mut().expect("engine object");
        fields.remove("device").expect("device on the wire");
        let older: WorkerObservation = serde_json::from_value(wire.clone()).expect("older peer");
        assert_eq!(older.engine.expect("engine").device, "cpu");

        // A device a later release names must not invalidate the observation.
        wire["engine"]["device"] = "later".into();
        let later: WorkerObservation = serde_json::from_value(wire.clone()).expect("later peer");
        assert!(later.bounded("node"));
        wire["engine"]["device"] = "x".repeat(17).into();
        let oversize: WorkerObservation = serde_json::from_value(wire).expect("parsed");
        assert!(!oversize.bounded("node"));
    }

    use super::test_fixture::SubtitleWorkerFixture;
    use super::*;
    use plurx_core::store::{
        background_jobs::{CancelJob, ClaimJob, ClaimOutcome, JobState},
        SqliteStore,
    };

    /// The running proof holds a session, which must not be reported as why
    /// that proof has not happened.
    #[tokio::test]
    async fn a_running_gpu_proof_is_not_asked_for_capacity() {
        let root = crate::test_tempdir().expect("root");
        let models = Runtime::new(root.path());
        models.open_gpu_part("m", "gpu_verification_pending").await;
        assert!(models.gpu_part_to_schedule("m").await.is_some());
        models.set_gpu_proving("m", true).await;
        assert!(models.gpu_part_to_schedule("m").await.is_none());
        models.set_gpu_proving("m", false).await;
        assert!(models.gpu_part_to_schedule("m").await.is_some());
        models
            .note_gpu_part("m", "gpu_self_test_failed", true)
            .await;
        assert!(models.gpu_part_to_schedule("m").await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_killed_gpu_proof_is_done_again_after_a_pause_but_not_for_ever() {
        let root = crate::test_tempdir().expect("root");
        let models = Runtime::new(root.path());
        let pause = Duration::from_secs(600);
        let killed = "storage task failed: accelerator_inference_killed";
        models.open_gpu_part("m", "gpu_verification_pending").await;
        for _ in 0..2 {
            let before = models.gpu_part("m").await.expect("part").attempt;
            models.gpu_proof_failed(Some("gpu"), "m", killed).await;
            assert!(models.gpu_part_to_schedule("m").await.is_none());
            tokio::time::advance(pause).await;
            let again = models.gpu_part_to_schedule("m").await.expect("due");
            assert_ne!(again.attempt, before, "a new verification");
        }
        models.gpu_proof_failed(Some("gpu"), "m", killed).await;
        tokio::time::advance(pause * 9).await;
        assert!(models.gpu_part_to_schedule("m").await.is_none());
        assert!(models.translation.accelerator_failed("gpu", "m"));

        // A crash of the engine's own is not tried again at all.
        models.open_gpu_part("n", "gpu_verification_pending").await;
        let crashed = killed.replace("killed", "failed");
        models.gpu_proof_failed(Some("gpu"), "n", &crashed).await;
        tokio::time::advance(pause * 9).await;
        assert!(models.gpu_part_to_schedule("n").await.is_none());
        // Outside the node log it is the failure it always was.
        assert_eq!(safe_operation_error(killed), "inference_failed");
    }
    fn state(root: &Path) -> SubtitleWorkerFixture {
        SubtitleWorkerFixture::new(
            root,
            std::sync::Arc::new(SqliteStore::open_in_memory().expect("SQLite")),
            "worker-one",
            "Subtitle manager test",
        )
    }

    fn persistent_state(root: &Path, database: &Path) -> SubtitleWorkerFixture {
        let mut state = state(root);
        state.store = std::sync::Arc::new(SqliteStore::open(database).expect("persistent SQLite"));
        state.subtitle_models = std::sync::Arc::new(Runtime::new(root));
        state
    }

    async fn model_receipt_fixture(
        state: &SubtitleWorkerFixture,
        identity: plurx_core::fs_secure::FileIdentity,
        action: ModelAction,
        cancelled: bool,
    ) {
        use plurx_core::store::{
            background_jobs::{JobKind, JobSettlement, SettleJob},
            background_jobs_transcription::{PublishSubtitleModel, SubtitleModelReceipt},
        };
        let spec = &catalog().models[0];
        let outcome =
            enqueue_model_operation(state.store.as_ref(), spec, &state.node_id, action, None)
                .await
                .expect("explicit operation");
        let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
            panic!("fresh explicit operation: {outcome:?}");
        };
        let queued = state
            .store
            .background_job(&job_id)
            .await
            .expect("read")
            .expect("job");
        let now = crate::clock::clock_ms();
        let ClaimOutcome::Claimed { job } = state
            .store
            .claim_artifact_job(ClaimJob {
                job_id: job_id.clone(),
                expected_revision: queued.revision,
                node_id: state.node_id.clone(),
                boot_id: state.subtitle_models.boot_id.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleModelOperation,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            })
            .await
            .expect("claim")
        else {
            panic!("owned model operation");
        };
        let source = job.supported_payload().expect("typed operation");
        let token = job.token.expect("owned token");
        let receipt = SubtitleModelReceipt {
            node_id: state.node_id.clone(),
            boot_id: state.subtitle_models.boot_id.clone(),
            model_id: spec.id.clone(),
            model_sha256: spec.sha256.clone(),
            adapter_contract: catalog().adapter_contract.clone(),
            engine_sha256: "e".repeat(64),
            model_file_identity: artifacts::identity_key(identity),
            engine_file_identity: "engine-original".into(),
            job_id: job_id.clone(),
            fence: token.fence,
            verified_at_ms: now + 1,
        };
        if cancelled {
            // Refresh can run while Install owns bytes but before it has a receipt.
            let receipts = state
                .store
                .subtitle_model_receipts(&state.node_id)
                .await
                .expect("receipts");
            let prior = receipts.iter().find(|receipt| receipt.model_id == spec.id);
            assert!(!requalify_accepted_model(
                &state.model_worker(),
                spec,
                identity,
                identity,
                prior
            )
            .await
            .expect("refresh during install"));
            let stopped = state
                .store
                .cancel_job(CancelJob {
                    job_id,
                    now_ms: now + 1,
                })
                .await
                .expect("Stop")
                .expect("stopped job");
            assert!(!state
                .store
                .publish_subtitle_model(PublishSubtitleModel {
                    token,
                    source,
                    receipt,
                    engines: Vec::new(),
                    now_ms: now + 2,
                })
                .await
                .expect("fenced ready publication"));
            assert!(state
                .store
                .settle_job(SettleJob {
                    token: stopped.token.expect("current cancelling token"),
                    settlement: JobSettlement::Cancel,
                    now_ms: now + 2,
                })
                .await
                .expect("retire stopped attempt"));
        } else {
            assert!(state
                .store
                .publish_subtitle_model(PublishSubtitleModel {
                    token,
                    source,
                    receipt,
                    engines: Vec::new(),
                    now_ms: now + 1,
                })
                .await
                .expect("successful fenced receipt"));
        }
    }

    #[test]
    fn additive_small_catalog_preserves_only_exact_prior_generation_model_tuples() {
        let previous = &*CATALOG_V1;
        for old in &previous.models {
            assert_eq!(
                accepted_model_spec(
                    &previous.revision,
                    &old.id,
                    &old.sha256,
                    &previous.adapter_contract
                ),
                Some(old)
            );
            assert!(accepted_model_spec(
                &previous.revision,
                &old.id,
                &"f".repeat(64),
                &previous.adapter_contract
            )
            .is_none());
            assert!(accepted_model_spec(
                "unknown",
                &old.id,
                &old.sha256,
                &previous.adapter_contract
            )
            .is_none());
        }
        let small = catalog()
            .models
            .iter()
            .find(|m| m.id == "small")
            .expect("appended model");
        assert!(accepted_model_spec(
            &previous.revision,
            &small.id,
            &small.sha256,
            &previous.adapter_contract
        )
        .is_none());
        assert_eq!(small, &crate::subtitle_translation::profile::model_spec());
        assert!(serde_json::from_value::<ModelOperationRequest>(
            json!({"version":1,"node_ids":["worker"],"purpose":"translation"})
        )
        .is_err());
    }

    // Exercises the Unix immutable-model store (0700 directory, 0400 files
    // and replacement of an open inode), not a portable permission fixture.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_install_cache_cannot_requalify_after_restart_or_replacement() {
        use plurx_core::fs_secure::local_file_identity;
        let root = crate::test_tempdir().expect("private root");
        let database = root.path().join("eligibility.sqlite");
        let spec = &catalog().models[0];
        let model_root = root.path().join("subtitle-models");
        std::fs::create_dir(&model_root).expect("model root");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&model_root, std::fs::Permissions::from_mode(0o700))
            .expect("private models");
        let cached_path = model_root.join(format!("{}.bin", spec.sha256));
        // Only filesystem identity and durable receipt eligibility are under
        // test here; these bytes do not claim to be a recognizer model.
        let cache = std::fs::File::create(&cached_path).expect("cache");
        cache
            .set_len(spec.download_bytes)
            .expect("sparse metadata fixture");
        cache
            .set_permissions(std::fs::Permissions::from_mode(0o400))
            .expect("model permissions");
        drop(cache);
        let held = std::fs::File::open(&cached_path).expect("held original cache");
        let original = local_file_identity(&held).expect("identity");
        let initial = persistent_state(root.path(), &database);
        model_receipt_fixture(&initial, original, ModelAction::Install, true).await;
        assert!(initial
            .store
            .subtitle_model_receipts(&initial.node_id)
            .await
            .expect("receipts")
            .is_empty());
        initial.shutdown.cancel();
        drop(initial);

        let rebooted = persistent_state(root.path(), &database);
        assert!(!requalify_accepted_model(
            &rebooted.model_worker(),
            spec,
            original,
            original,
            None
        )
        .await
        .expect("cancelled cache stays ineligible after actual SQLite reopen"));
        assert!(rebooted
            .subtitle_models
            .automatic_verifications
            .read()
            .await
            .is_empty());
        // A fresh explicit Test deliberately qualifies already downloaded cache.
        model_receipt_fixture(&rebooted, original, ModelAction::Verify, false).await;
        let accepted_boot = rebooted.subtitle_models.boot_id.clone();
        rebooted.shutdown.cancel();
        drop(rebooted);

        let next_boot = persistent_state(root.path(), &database);
        assert_ne!(next_boot.subtitle_models.boot_id, accepted_boot);
        let receipts = next_boot
            .store
            .subtitle_model_receipts(&next_boot.node_id)
            .await
            .expect("durable receipt");
        let prior = receipts.first().expect("successful explicit Test receipt");
        assert!(accepted_model_identity(
            &next_boot.node_id,
            spec,
            original,
            Some(prior)
        ));
        let changed_engine = plurx_core::fs_secure::FileIdentity {
            inode: original.inode.saturating_add(1),
            ..original
        };
        assert!(requalify_accepted_model(
            &next_boot.model_worker(),
            spec,
            original,
            changed_engine,
            Some(prior)
        )
        .await
        .expect("successful unchanged installation requalifies across boot and engine change"));
        let candidates = next_boot
            .store
            .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
                node_id: next_boot.node_id.clone(),
                kinds: vec![plurx_core::store::background_jobs::JobKind::SubtitleModelOperation],
                after: None,
                now_ms: crate::clock::clock_ms() + 10,
                limit: 32,
                admissible_only: false,
            })
            .await
            .expect("automatic Verify");
        assert_eq!(candidates.jobs.len(), 1);
        let auto = candidates.jobs[0].clone();
        assert!(matches!(
            auto.supported_payload().expect("automatic payload"),
            JobPayload::SubtitleModelOperation {
                action: ModelAction::Verify,
                ..
            }
        ));
        let automatic_payload = auto.supported_payload().expect("automatic payload");
        assert!(automatic_model_operation_current(
            &next_boot.model_worker(),
            &auto,
            &automatic_payload,
            spec,
            original,
            changed_engine,
            Some(prior)
        ));
        let mut old_boot_auto = auto.clone();
        old_boot_auto.dedupe_key = auto
            .dedupe_key
            .replace(&next_boot.subtitle_models.boot_id, &accepted_boot);
        assert!(
            !automatic_model_operation_current(
                &next_boot.model_worker(),
                &old_boot_auto,
                &automatic_payload,
                spec,
                original,
                changed_engine,
                Some(prior)
            ),
            "old-boot automatic work cannot claim unchanged accepted bytes"
        );
        let mut malformed = auto.clone();
        malformed.dedupe_key.push_str(":extra");
        assert!(model_operation_origin(&malformed, &automatic_payload).is_none());
        malformed.dedupe_key = "subtitle-model:not-the-payload-digest:request".into();
        assert!(model_operation_origin(&malformed, &automatic_payload).is_none());
        let digest = hex::encode(Sha256::digest(
            serde_json::to_vec(&automatic_payload).expect("typed payload"),
        ));
        malformed.dedupe_key = format!("subtitle-model:{digest}:request");
        assert_eq!(
            model_operation_origin(&malformed, &automatic_payload),
            Some(ModelOperationOrigin::Explicit)
        );
        malformed.dedupe_key = format!("subtitle-model:{digest}:not-a-boot:{}", "a".repeat(64));
        assert!(model_operation_origin(&malformed, &automatic_payload).is_none());

        // Retaining the old descriptor prevents inode reuse. Equal-length new
        // bytes cannot inherit the successful old receipt just through a name.
        let replacement = root.path().join("replacement.bin");
        let replacement_file = std::fs::File::create(&replacement).expect("replacement");
        replacement_file
            .set_len(spec.download_bytes)
            .expect("same-length replacement");
        replacement_file
            .set_permissions(std::fs::Permissions::from_mode(0o400))
            .expect("replacement permissions");
        drop(replacement_file);
        std::fs::rename(&replacement, &cached_path).expect("replace path");
        let replaced = local_file_identity(&std::fs::File::open(&cached_path).expect("new cache"))
            .expect("new identity");
        assert_ne!(original, replaced);
        model_receipt_fixture(&next_boot, replaced, ModelAction::Install, true).await;
        assert_eq!(
            next_boot
                .store
                .background_job(&auto.id)
                .await
                .expect("auto job")
                .expect("auto job")
                .state,
            JobState::Queued,
            "auto A remains queued throughout the cancelled replacement B"
        );
        assert!(
            !automatic_model_operation_current(
                &next_boot.model_worker(),
                &auto,
                &automatic_payload,
                spec,
                replaced,
                changed_engine,
                Some(prior)
            ),
            "queued automatic A cannot qualify cancelled replacement B"
        );
        worker_pass(&next_boot.model_worker(), &next_boot.shutdown)
            .await
            .expect("real worker retires queued stale auto A before engine access");
        assert_eq!(
            next_boot
                .store
                .background_job(&auto.id)
                .await
                .expect("retired auto")
                .expect("retired auto")
                .state,
            JobState::Cancelled
        );
        let observation = next_boot
            .subtitle_models
            .local_observation()
            .await
            .expect("worker refresh");
        let orphan = observation
            .models
            .iter()
            .find(|model| model.model_id == spec.id)
            .expect("cached model projection");
        assert_eq!(orphan.status, "unverified_cache");
        assert!(orphan.verified_at_ms.is_none());
        assert!(observation.bounded(&next_boot.node_id));

        assert!(!accepted_model_identity(
            &next_boot.node_id,
            spec,
            replaced,
            Some(prior)
        ));
        next_boot.shutdown.cancel();
        drop(next_boot);

        let final_boot = persistent_state(root.path(), &database);
        let receipts = final_boot
            .store
            .subtitle_model_receipts(&final_boot.node_id)
            .await
            .expect("older receipt persists");
        assert!(!requalify_accepted_model(
            &final_boot.model_worker(),
            spec,
            replaced,
            changed_engine,
            receipts.first()
        )
        .await
        .expect("cancelled replacement cannot resurrect on another boot"));
        // Fresh explicit Install intentionally completes the orphan cache.
        model_receipt_fixture(&final_boot, replaced, ModelAction::Install, false).await;
        let receipts = final_boot
            .store
            .subtitle_model_receipts(&final_boot.node_id)
            .await
            .expect("replacement accepted");
        assert!(accepted_model_identity(
            &final_boot.node_id,
            spec,
            replaced,
            receipts.first()
        ));
        assert!(!accepted_model_identity(
            "another-node",
            spec,
            replaced,
            receipts.first()
        ));
        final_boot.shutdown.cancel();
    }

    #[test]
    fn managed_normalization_revision_is_bound_and_stale_recipes_are_not_executable() {
        let model = &catalog().models[0];
        let profile = plurx_core::store::background_jobs_transcription::ManagedProfile {
            model_id: model.id.clone(),
            catalog_revision: catalog().revision.clone(),
            adapter_contract: catalog().adapter_contract.clone(),
        };
        let mut payload = JobPayload::SubtitleTranscribeManaged {
            file_id: 1,
            audio_index: 7,
            source_size: 2,
            source_mtime: 3,
            language: "en".into(),
            model_sha256: model.sha256.clone(),
            pipeline_digest: managed_pipeline_digest(&profile, model, 7, "en"),
            profile: profile.clone(),
        };
        assert!(managed_recipe_current(&payload, model));
        let JobPayload::SubtitleTranscribeManaged {
            pipeline_digest, ..
        } = &mut payload
        else {
            unreachable!()
        };
        *pipeline_digest = hex::encode(Sha256::digest(format!(
            "{}\n{}\n{}\n{}\n{}\n",
            profile.adapter_contract, profile.catalog_revision, model.sha256, 7, "en"
        )));
        assert!(
            !managed_recipe_current(&payload, model),
            "older normalization recipe must not silently execute new output rules"
        );
    }
    #[tokio::test]
    async fn foreground_capacity_prevents_even_a_cold_model_open() {
        let root = crate::test_tempdir().expect("private root");
        let state = state(root.path());
        let admission = state
            .transcode
            .admit_fragment(1)
            .await
            .expect("idle admission");
        let admission = std::sync::Arc::new(admission);
        let demand = state.transcode.test_mark_live_waiting();
        let cancel = tokio_util::sync::CancellationToken::new();
        // No model store exists: any metadata/content access would fail with a
        // storage error. Capacity must win before that access or qualification.
        let error = hash_admitted_model(
            &state.model_worker(),
            &catalog().models[0],
            &cancel,
            &admission,
        )
        .await
        .err()
        .expect("foreground refusal");
        assert!(error.to_string().contains("waiting_for_playback_capacity"));
        assert!(!state.subtitle_models.root.exists());
        assert!(!cancel.is_cancelled());
        drop(demand);
        assert!(state.transcode.fragment_worker_idle(&admission));
        state.shutdown.cancel();
    }

    /// The execution authority a committed, ready learner has.
    struct LearnerAuthority;
    #[plurx_core::cluster::coordination::cluster_job_async_trait]
    impl plurx_core::cluster::coordination::ClusterJobAuthority for LearnerAuthority {
        async fn may_run_cluster_jobs(&self) -> bool {
            false
        }
        async fn may_execute_job(&self, kind: plurx_core::store::background_jobs::JobKind) -> bool {
            kind.permits_learner_execution()
        }
    }

    async fn model_jobs_for(
        store: &dyn plurx_core::store::Store,
        node: &str,
    ) -> Vec<BackgroundJob> {
        store
            .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
                node_id: node.to_owned(),
                kinds: vec![plurx_core::store::background_jobs::JobKind::SubtitleModelOperation],
                after: None,
                now_ms: crate::clock::clock_ms(),
                limit: 32,
                admissible_only: false,
            })
            .await
            .expect("model candidates")
            .jobs
    }

    /// Owner, 2026-12-19: a learner runs no AI subtitle work, so its model
    /// refresh queues no automatic verification it could never claim.
    #[tokio::test]
    async fn a_learner_queues_no_automatic_model_verification() {
        let root = crate::test_tempdir().expect("private root");
        let state = state(root.path()).with_authority(std::sync::Arc::new(LearnerAuthority));
        let spec = &catalog().models[0];
        assert!(
            !schedule_automatic_verification(&state.model_worker(), spec, "identity-one")
                .await
                .expect("learner refresh")
        );
        assert!(state
            .subtitle_models
            .automatic_verifications
            .read()
            .await
            .is_empty());
        assert!(model_jobs_for(state.store.as_ref(), &state.node_id)
            .await
            .is_empty());
        state.shutdown.cancel();
    }

    /// A model operation names the node it installs on, so a learner
    /// cancels its own rather than leaving it queued forever; another
    /// node's operation is not its to settle.
    #[tokio::test]
    async fn a_learner_cancels_its_own_model_operation_and_leaves_others() {
        let root = crate::test_tempdir().expect("private root");
        let state = state(root.path()).with_authority(std::sync::Arc::new(LearnerAuthority));
        let spec = &catalog().models[0];
        let job_id = |outcome| match outcome {
            EnqueueOutcome::Accepted { job_id, .. } => job_id,
            outcome => panic!("enqueue: {outcome:?}"),
        };
        let own = job_id(
            enqueue_model_operation(
                state.store.as_ref(),
                spec,
                &state.node_id,
                ModelAction::Install,
                None,
            )
            .await
            .expect("own install"),
        );
        let other = job_id(
            enqueue_model_operation(
                state.store.as_ref(),
                spec,
                "voter-node",
                ModelAction::Install,
                None,
            )
            .await
            .expect("voter install"),
        );
        worker_pass(&state.model_worker(), &state.shutdown)
            .await
            .expect("learner worker pass");
        let job_state = |id: String| {
            let store = std::sync::Arc::clone(&state.store);
            async move {
                store
                    .background_job(&id)
                    .await
                    .expect("read job")
                    .expect("job exists")
                    .state
            }
        };
        assert_eq!(job_state(own).await, JobState::Cancelled);
        assert_eq!(job_state(other).await, JobState::Queued);
        state.shutdown.cancel();
    }

    #[tokio::test]
    async fn automatic_verification_retries_after_queue_capacity_returns_and_tracks_only_catalog_models(
    ) {
        let root = crate::test_tempdir().expect("private root");
        let state = state(root.path());
        let spec = &catalog().models[0];
        let now = crate::clock::clock_ms();
        let mut ids = Vec::new();
        for index in 0..8 {
            let id = uuid::Uuid::new_v4().to_string();
            ids.push(id.clone());
            let outcome = state
                .store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: JobPayload::SubtitleModelOperation {
                        translation_profile: None,
                        action: ModelAction::Install,
                        model_id: format!("occupied-{index}"),
                        catalog_revision: catalog().revision.clone(),
                        model_sha256: spec.sha256.clone(),
                        adapter_contract: catalog().adapter_contract.clone(),
                        target_node_id: state.node_id.clone(),
                    },
                    dedupe_key: format!("full:{id}"),
                    priority: 0,
                    not_before_ms: now,
                    now_ms: now,
                    request: JobRequest {
                        scope: "subtitle-model".into(),
                        request_id: id.clone(),
                        request_digest: "d".repeat(64),
                        consumer_kind: "subtitle_model_operation".into(),
                        consumer_ref: id,
                        target_node_id: Some(state.node_id.clone()),
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("fill queue");
            assert!(matches!(outcome, EnqueueOutcome::Accepted { .. }));
        }
        assert!(
            !schedule_automatic_verification(&state.model_worker(), spec, "identity-one")
                .await
                .expect("bounded queue")
        );
        assert!(state
            .subtitle_models
            .automatic_verifications
            .read()
            .await
            .is_empty());
        for id in ids {
            state
                .store
                .cancel_job(CancelJob {
                    job_id: id,
                    now_ms: now + 1,
                })
                .await
                .expect("release capacity");
        }
        assert!(
            schedule_automatic_verification(&state.model_worker(), spec, "identity-one")
                .await
                .expect("retry after capacity")
        );
        assert!(
            schedule_automatic_verification(&state.model_worker(), spec, "identity-one")
                .await
                .expect("same identity coalesces")
        );
        assert!(
            schedule_automatic_verification(&state.model_worker(), spec, "identity-two")
                .await
                .expect("replaced inode has own verification demand")
        );
        assert_eq!(
            state
                .subtitle_models
                .automatic_verifications
                .read()
                .await
                .len(),
            1,
            "replacement does not grow per-file history"
        );
        let page = state
            .store
            .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
                node_id: state.node_id.clone(),
                kinds: vec![plurx_core::store::background_jobs::JobKind::SubtitleModelOperation],
                after: None,
                now_ms: crate::clock::clock_ms(),
                limit: 32,
                admissible_only: false,
            })
            .await
            .expect("candidates");
        assert_eq!(
            page.jobs.len(),
            2,
            "distinct local identities cannot coalesce with old running verification"
        );
        state.shutdown.cancel();
    }
    #[tokio::test]
    async fn inaccessible_source_worker_does_not_claim_another_workers_executable_job() {
        use plurx_core::domain::{
            AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
        };
        let root = crate::test_tempdir().expect("private root");
        let state = state(root.path());
        let path = root.path().join("source.mkv");
        std::fs::write(&path, b"source fixture").expect("source");
        let meta = std::fs::metadata(&path).expect("metadata");
        let mtime = meta
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_secs() as i64;
        let library = state
            .store
            .create_library(&NewLibrary {
                name: "Shared source".into(),
                kind: LibraryKind::Movies,
                paths: vec![root.path().to_path_buf()],
                anime: false,
            })
            .await
            .expect("library");
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Shared source".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = state
            .store
            .upsert_file(
                item,
                path.to_str().expect("path"),
                meta.len() as i64,
                mtime,
                &ProbeResult {
                    duration_ms: Some(1000),
                    video_codec: Some("h264".into()),
                    audio_streams: vec![
                        AudioStream {
                            index: 0,
                            language: Some("en".into()),
                            ..Default::default()
                        },
                        AudioStream {
                            index: 1,
                            language: Some("en".into()),
                            ..Default::default()
                        },
                    ],
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        let file = state
            .store
            .get_file(file_id)
            .await
            .expect("file")
            .expect("file");
        let settings = config::read(state.store.as_ref()).await.expect("defaults");
        config::save(
            state.store.as_ref(),
            config::UpdateRequest {
                version: 1,
                expected_revision: settings.revision,
                mode: config::Mode::Managed,
                enabled: true,
                interval_mins: 0,
                language: "en".into(),
                model_id: catalog().models[0].id.clone(),
                advanced: None,
            },
            &catalog().models,
        )
        .await
        .expect("enable without model");
        let payload = managed_payload(&file, 0, "en", &catalog().models[0]);
        let key = plurx_core::store::background_jobs_transcription::artifact_key(&payload)
            .expect("artifact");
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::clock::clock_ms();
        state
            .store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: payload.clone(),
                dedupe_key: key.clone(),
                priority: 0,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "subtitle-transcription".into(),
                    request_id: id.clone(),
                    request_digest: key.clone(),
                    consumer_kind: "subtitle_transcribe_managed".into(),
                    consumer_ref: key,
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue");
        let queued_payload = managed_payload(&file, 1, "en", &catalog().models[0]);
        let queued_id = uuid::Uuid::new_v4().to_string();
        let queued_key =
            plurx_core::store::background_jobs_transcription::artifact_key(&queued_payload)
                .expect("second artifact");
        state
            .store
            .enqueue_job(EnqueueJob {
                id: queued_id.clone(),
                payload: queued_payload.clone(),
                dedupe_key: queued_key.clone(),
                priority: 0,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "subtitle-transcription".into(),
                    request_id: queued_id.clone(),
                    request_digest: queued_key.clone(),
                    consumer_kind: "subtitle_transcribe_managed".into(),
                    consumer_ref: queued_key,
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("second queued request");
        let hidden = root.path().join("temporarily-unmounted");
        std::fs::rename(&path, &hidden).expect("simulate unavailable mount");
        assert!(matches!(
            prepare_generation_source(&state.model_worker(), &payload)
                .await
                .expect("eligibility"),
            SourceEligibility::LocalUnavailable
        ));
        assert_eq!(
            state
                .store
                .background_job(&id)
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Queued
        );
        std::fs::rename(&hidden, &path).expect("second worker source available");
        let mut other = state.clone();
        other.node_id = "worker-two".into();
        let SourceEligibility::Ready(prepared) =
            prepare_generation_source(&other.model_worker(), &payload)
                .await
                .expect("second eligibility")
        else {
            panic!("accessible source");
        };
        assert!(prepared.held.unchanged().await);
        let result = state
            .store
            .claim_artifact_job(ClaimJob {
                job_id: id,
                expected_revision: 0,
                node_id: other.node_id.clone(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: payload.kind(),
                payload_version: 1,
                now_ms: now + 1,
                dispatched_at_ms: now + 1,
            })
            .await
            .expect("second worker claim");
        assert!(
            matches!(result,ClaimOutcome::Claimed{job} if job.token.as_ref().expect("token").node_id=="worker-two")
        );
        state
            .store
            .upsert_file(
                item,
                path.to_str().expect("path"),
                file.size + 1,
                mtime,
                &ProbeResult {
                    duration_ms: Some(1000),
                    video_codec: Some("h264".into()),
                    audio_streams: file.audio_streams.clone(),
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("authoritative source revision changes");
        assert!(matches!(
            prepare_generation_source(&state.model_worker(), &queued_payload)
                .await
                .expect("obsolete eligibility"),
            SourceEligibility::Obsolete
        ));
        assert_eq!(
            state
                .store
                .background_job(&queued_id)
                .await
                .expect("job")
                .expect("queued job")
                .state,
            JobState::Cancelled,
            "authoritatively obsolete work does not remain waiting for a mount"
        );
        state.shutdown.cancel();
    }
    async fn test_media(
        state: &SubtitleWorkerFixture,
        label: &str,
        language: &str,
        caption: Option<&str>,
    ) -> plurx_core::domain::MediaFile {
        use plurx_core::domain::{
            AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult, SubtitleStream,
        };
        let library = state
            .store
            .create_library(&NewLibrary {
                name: label.into(),
                kind: LibraryKind::Movies,
                paths: vec![PathBuf::from("/media")],
                anime: false,
            })
            .await
            .expect("library");
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: label.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let id = state
            .store
            .upsert_file(
                item,
                &format!("/media/{label}.mkv"),
                100,
                100,
                &ProbeResult {
                    duration_ms: Some(1000),
                    video_codec: Some("h264".into()),
                    audio_streams: vec![AudioStream {
                        index: 0,
                        language: Some(language.into()),
                        default: true,
                        ..Default::default()
                    }],
                    subtitle_streams: caption
                        .map(|language| {
                            vec![SubtitleStream {
                                index: 0,
                                language: Some(language.into()),
                                ..Default::default()
                            }]
                        })
                        .unwrap_or_default(),
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        state
            .store
            .get_file(id)
            .await
            .expect("get file")
            .expect("file")
    }
    async fn test_settings(
        state: &SubtitleWorkerFixture,
        enabled: bool,
        interval: u32,
        model: &str,
    ) -> config::Snapshot {
        let current = config::read(state.store.as_ref())
            .await
            .expect("current config");
        config::save(
            state.store.as_ref(),
            config::UpdateRequest {
                version: 1,
                expected_revision: current.revision,
                mode: config::Mode::Managed,
                enabled,
                interval_mins: interval,
                language: "en".into(),
                model_id: model.into(),
                advanced: None,
            },
            &catalog().models,
        )
        .await
        .expect("save advisory choice")
    }
    #[tokio::test]
    async fn bounded_candidate_cursor_reaches_install_after_thirty_two_ineligible_generation_jobs()
    {
        use plurx_core::store::background_jobs::JobKind;
        let root = crate::test_tempdir().expect("root");
        let state = state(root.path());
        let file = test_media(&state, "candidate-pagination", "en", None).await;
        test_settings(&state, true, 0, "base.en").await;
        for index in 0..32 {
            let mut request = generation_enqueue(&file, index, "en", &catalog().models[0])
                .expect("enqueue input");
            request.priority = 1;
            let JobPayload::SubtitleTranscribeManaged { profile, .. } = &mut request.payload else {
                panic!("managed")
            };
            profile.model_id = "not-installed-catalog-model".into();
            assert!(matches!(
                state.store.enqueue_job(request).await.expect("queued"),
                EnqueueOutcome::Accepted { .. }
            ));
        }
        let operation = enqueue_model_operation(
            state.store.as_ref(),
            &catalog().models[0],
            &state.node_id,
            ModelAction::Install,
            None,
        )
        .await
        .expect("install");
        let EnqueueOutcome::Accepted { job_id, .. } = operation else {
            panic!("accepted install")
        };
        let kinds = vec![
            JobKind::SubtitleTranscribeManaged,
            JobKind::SubtitleModelOperation,
        ];
        let first = next_candidates(&state.model_worker(), kinds.clone())
            .await
            .expect("first page");
        assert_eq!(first.jobs.len(), 32);
        assert!(first
            .jobs
            .iter()
            .all(|job| job.supported_payload().expect("payload").kind()
                == JobKind::SubtitleTranscribeManaged));
        let second = next_candidates(&state.model_worker(), kinds.clone())
            .await
            .expect("next bounded pass");
        let job = second
            .jobs
            .iter()
            .find(|job| job.id == job_id)
            .expect("later eligible install");
        let now = crate::clock::clock_ms();
        assert!(matches!(
            state
                .store
                .claim_artifact_job(ClaimJob {
                    job_id: job.id.clone(),
                    expected_revision: job.revision,
                    node_id: state.node_id.clone(),
                    boot_id: state.subtitle_models.boot_id.clone(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::SubtitleModelOperation,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now
                })
                .await
                .expect("claim later work"),
            ClaimOutcome::Claimed { .. }
        ));
        assert!(
            state
                .subtitle_models
                .candidate_cursor
                .read()
                .await
                .is_none(),
            "end wraps to permit earlier newly eligible work"
        );
        assert_eq!(
            next_candidates(&state.model_worker(), kinds)
                .await
                .expect("wrapped pass")
                .jobs
                .len(),
            32
        );
        state.shutdown.cancel();
    }
    #[tokio::test]
    async fn managed_discovery_obeys_known_language_cursor_interval_and_configuration_revision() {
        use plurx_core::store::background_jobs::JobKind;
        let root = crate::test_tempdir().expect("root");
        let state = state(root.path());
        for index in 0..10 {
            test_media(&state, &format!("sweep-{index}"), "eng", None).await;
        }
        test_media(&state, "sweep-unknown", " UND ", None).await;
        test_media(&state, "sweep-covered", "en", Some("en")).await;
        test_media(&state, "sweep-other-caption", "en", Some("fr")).await;
        let settings = test_settings(&state, true, 60, "base.en").await;
        let coordinator = plurx_core::cluster::coordination::StoreCoordinator::new(
            std::sync::Arc::clone(&state.store),
            state.node_id.clone(),
        )
        .expect("lease coordinator");
        let authority = state.execution_authority();
        let lease = crate::job_lease::acquire_cluster_job(
            &coordinator,
            authority.as_ref(),
            "subtitle-transcription:sweep".into(),
        )
        .await
        .expect("lease")
        .expect("lease");
        automatic_page(&state.model_worker(), &settings, &lease)
            .await
            .expect("first page");
        let raw = state
            .store
            .get_setting(MANAGED_SCHEDULE_KEY)
            .await
            .expect("schedule")
            .expect("schedule");
        let mut schedule: Schedule = serde_json::from_str(&raw).expect("bounded schedule");
        assert_eq!(schedule.cursor, 8);
        let count = || plurx_core::store::background_jobs::CandidateQuery {
            node_id: state.node_id.clone(),
            kinds: vec![JobKind::SubtitleTranscribeManaged],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        };
        assert_eq!(
            state
                .store
                .job_candidates(count())
                .await
                .expect("jobs")
                .jobs
                .len(),
            8
        );
        automatic_page(&state.model_worker(), &settings, &lease)
            .await
            .expect("interval defers scan");
        assert_eq!(
            state
                .store
                .job_candidates(count())
                .await
                .expect("jobs")
                .jobs
                .len(),
            8
        );
        schedule.next_run_ms = 0;
        state
            .store
            .put_settings(&[(MANAGED_SCHEDULE_KEY, &schedule.encoded().expect("encoding"))])
            .await
            .expect("clock due");
        automatic_page(&state.model_worker(), &settings, &lease)
            .await
            .expect("next page");
        assert_eq!(
            state
                .store
                .job_candidates(count())
                .await
                .expect("jobs")
                .jobs
                .len(),
            11,
            "unknown spoken language and existing English excluded, French caption permits English"
        );
        let changed = test_settings(&state, true, 60, "base").await;
        automatic_page(&state.model_worker(), &changed, &lease)
            .await
            .expect("new model ignores stale future pacing");
        assert_eq!(
            state
                .store
                .job_candidates(count())
                .await
                .expect("jobs")
                .jobs
                .len(),
            19,
            "new model profile queued without rewriting accepted old requests"
        );
        let stopped = test_settings(&state, true, 0, "base.en").await;
        automatic_page(&state.model_worker(), &stopped, &lease)
            .await
            .expect("manual only");
        let disabled = test_settings(&state, false, 60, "base.en").await;
        automatic_page(&state.model_worker(), &disabled, &lease)
            .await
            .expect("disabled");
        assert_eq!(
            state
                .store
                .job_candidates(count())
                .await
                .expect("jobs")
                .jobs
                .len(),
            19
        );
        let replay = Schedule::current(
            Some(&schedule.encoded().expect("old schedule")),
            &changed.revision,
        );
        assert_eq!(replay.next_run_ms, 0);
        assert_eq!(replay.cursor, 0);
        lease.release().await.expect("release");
        state.shutdown.cancel();
    }

    fn capable() -> self_install::Facts {
        self_install::Facts {
            speech_engine: true,
            text_engine: true,
            free_disk_bytes: Some(64 << 30),
            memory_bytes: Some(32 << 30),
            may_execute_speech: true,
            may_execute_text: true,
        }
    }
    fn ai_settings(from_audio: bool) -> crate::ai_subtitles::settings::Settings {
        crate::ai_subtitles::settings::Settings {
            version: 1,
            download_match: false,
            translate_text: false,
            from_audio,
            ahead_of_time: false,
            who: crate::ai_subtitles::settings::Who::Admins,
            quality: crate::ai_subtitles::settings::Quality::Balanced,
        }
    }
    async fn queued_model_operations(state: &SubtitleWorkerFixture) -> Vec<BackgroundJob> {
        state
            .store
            .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
                node_id: state.node_id.clone(),
                kinds: vec![plurx_core::store::background_jobs::JobKind::SubtitleModelOperation],
                after: None,
                now_ms: crate::clock::clock_ms() + 10,
                limit: 32,
                admissible_only: false,
            })
            .await
            .expect("model operations")
            .jobs
    }
    fn small() -> &'static CatalogModel {
        catalog()
            .models
            .iter()
            .find(|model| model.id == "small")
            .expect("small in the catalog")
    }

    /// With the audio route on and `small` missing, one worker pass enqueues
    /// exactly one self-install for this node and a second pass none; with
    /// the audio route off, nothing.
    #[tokio::test]
    async fn audio_route_self_installs_a_missing_model_once() {
        let root = crate::test_tempdir().expect("private root");
        let state = persistent_state(root.path(), &root.path().join("self-install.sqlite"));
        refresh_local(&state.model_worker()).await.expect("observe");
        let now = crate::clock::clock_ms();
        let off = self_install::pass_with(
            &state.model_worker().install_deps(),
            &ai_settings(false),
            &capable(),
            now,
        )
        .await
        .expect("pass with the audio route off");
        assert!(off.is_empty());
        assert!(queued_model_operations(&state).await.is_empty());

        let rows = self_install::pass_with(
            &state.model_worker().install_deps(),
            &ai_settings(true),
            &capable(),
            now,
        )
        .await
        .expect("first pass");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model_id, "small");
        assert_eq!(rows[0].state, "downloading");
        let jobs = queued_model_operations(&state).await;
        assert_eq!(jobs.len(), 1);
        let payload = jobs[0].supported_payload().expect("typed payload");
        assert!(matches!(
            &payload,
            JobPayload::SubtitleModelOperation {
                action: ModelAction::Install,
                model_id,
                target_node_id,
                translation_profile: None,
                ..
            } if model_id == "small" && *target_node_id == state.node_id
        ));
        assert_eq!(
            model_operation_origin(&jobs[0], &payload),
            Some(ModelOperationOrigin::SelfInstall {
                boot_id: &state.subtitle_models.boot_id
            })
        );
        let again = self_install::pass_with(
            &state.model_worker().install_deps(),
            &ai_settings(true),
            &capable(),
            now + 1,
        )
        .await
        .expect("second pass");
        assert_eq!(again[0].state, "downloading");
        assert_eq!(queued_model_operations(&state).await.len(), 1);
        assert_eq!(
            state
                .subtitle_models
                .local_observation()
                .await
                .and_then(|o| o.requirements),
            Some(again),
            "the outcome reaches the worker observation"
        );

        // A node that cannot hold or run the model reports why and installs nothing.
        let other = persistent_state(root.path(), &root.path().join("small-node.sqlite"));
        refresh_local(&other.model_worker()).await.expect("observe");
        let mut tight = capable();
        tight.memory_bytes = Some(small().download_bytes);
        let rows = self_install::pass_with(
            &other.model_worker().install_deps(),
            &ai_settings(true),
            &tight,
            now,
        )
        .await
        .expect("unsupported pass");
        assert_eq!(rows[0].state, "unsupported");
        assert_eq!(rows[0].reason.as_deref(), Some("insufficient_memory"));
        let mut no_engine = capable();
        no_engine.speech_engine = false;
        let rows = self_install::pass_with(
            &other.model_worker().install_deps(),
            &ai_settings(true),
            &no_engine,
            now,
        )
        .await
        .expect("engine-less pass");
        assert_eq!(rows[0].reason.as_deref(), Some("engine_unavailable"));
        assert!(queued_model_operations(&other).await.is_empty());
        state.shutdown.cancel();
        other.shutdown.cancel();
    }

    /// A cached model with no accepted receipt (a cancelled install) gets a
    /// self-install, never an automatic verification.
    #[cfg(unix)]
    #[tokio::test]
    async fn unverified_cache_is_repaired_by_a_self_install_not_an_automatic_verify() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::test_tempdir().expect("private root");
        let state = persistent_state(root.path(), &root.path().join("cache.sqlite"));
        let model_root = root.path().join("subtitle-models");
        std::fs::create_dir(&model_root).expect("model root");
        std::fs::set_permissions(&model_root, std::fs::Permissions::from_mode(0o700))
            .expect("private models");
        // Both speech artifacts are present. Their metadata alone cannot
        // qualify the speech model or authorize automatic verification.
        for spec in [small(), &crate::subtitle_translation::profile::vad_spec()] {
            let cached_path = model_root.join(format!("{}.bin", spec.sha256));
            let cache = std::fs::File::create(&cached_path).expect("cache");
            cache
                .set_len(spec.download_bytes)
                .expect("sparse metadata fixture");
            cache
                .set_permissions(std::fs::Permissions::from_mode(0o400))
                .expect("model permissions");
        }
        assert_eq!(
            verified_speech_vad(&state.subtitle_models.root, &state.shutdown)
                .await
                .expect_err("same-length corrupt VAD"),
            "artifact_digest_mismatch"
        );
        refresh_local(&state.model_worker()).await.expect("observe");
        let observed = state
            .subtitle_models
            .local_observation()
            .await
            .expect("observation");
        assert_eq!(
            observed
                .models
                .iter()
                .find(|model| model.model_id == "small")
                .expect("small observed")
                .status,
            "unverified_cache"
        );
        let mut full_disk = capable();
        full_disk.free_disk_bytes = Some(0);
        let rows = self_install::pass_with(
            &state.model_worker().install_deps(),
            &ai_settings(true),
            &full_disk,
            crate::clock::clock_ms(),
        )
        .await
        .expect("pass");
        assert_eq!(
            rows[0].state, "downloading",
            "present bytes need no new disk"
        );
        let jobs = queued_model_operations(&state).await;
        assert_eq!(jobs.len(), 1);
        assert!(matches!(
            jobs[0].supported_payload().expect("typed payload"),
            JobPayload::SubtitleModelOperation {
                action: ModelAction::Install,
                ..
            }
        ));
        assert!(state
            .subtitle_models
            .automatic_verifications
            .read()
            .await
            .is_empty());
        state.shutdown.cancel();
    }

    /// A failed self-install backs off 15 min, then 1 h, capped at 6 h, and
    /// reports why.
    #[tokio::test]
    async fn failed_self_install_backs_off_and_reports_the_reason() {
        assert_eq!(self_install::backoff_ms(1), 15 * 60_000);
        assert_eq!(self_install::backoff_ms(2), 60 * 60_000);
        assert_eq!(self_install::backoff_ms(3), 6 * 60 * 60_000);
        assert_eq!(self_install::backoff_ms(40), 6 * 60 * 60_000);
        let root = crate::test_tempdir().expect("private root");
        let state = persistent_state(root.path(), &root.path().join("backoff.sqlite"));
        refresh_local(&state.model_worker()).await.expect("observe");
        let now = crate::clock::clock_ms();
        let settings = ai_settings(true);
        self_install::pass_with(
            &state.model_worker().install_deps(),
            &settings,
            &capable(),
            now,
        )
        .await
        .expect("first attempt");
        let first = queued_model_operations(&state).await;
        assert_eq!(first.len(), 1);
        state
            .store
            .cancel_job(plurx_core::store::background_jobs::CancelJob {
                job_id: first[0].id.clone(),
                now_ms: now + 1,
            })
            .await
            .expect("stop the attempt");
        let rows = self_install::pass_with(
            &state.model_worker().install_deps(),
            &settings,
            &capable(),
            now + 2,
        )
        .await
        .expect("backed-off pass");
        assert_eq!(rows[0].state, "failed");
        assert_eq!(rows[0].reason.as_deref(), Some("install_cancelled"));
        assert_eq!(rows[0].retry_at_ms, Some(now + 2 + 15 * 60_000));
        assert!(queued_model_operations(&state).await.is_empty());
        let later = self_install::pass_with(
            &state.model_worker().install_deps(),
            &settings,
            &capable(),
            now + 15 * 60_000 + 3,
        )
        .await
        .expect("retry pass");
        assert_eq!(later[0].state, "downloading");
        let retried = queued_model_operations(&state).await;
        assert_eq!(retried.len(), 1);
        assert_ne!(retried[0].id, first[0].id);
        assert!(retried[0].dedupe_key.ends_with(":1"));
        state.shutdown.cancel();
    }

    /// A multilingual model's receipt comes from the German clip translated
    /// to English; English-only models keep the English clip.
    #[test]
    fn multilingual_models_self_test_with_the_german_translate_case() {
        for model in &catalog().models {
            assert_eq!(
                self_test_for(model),
                if model.languages.len() > 1 {
                    SelfTest::GermanToEnglish
                } else {
                    SelfTest::English
                },
                "{}",
                model.id
            );
        }
        assert_eq!(self_test_for(small()), SelfTest::GermanToEnglish);
        let base_en = catalog()
            .models
            .iter()
            .find(|m| m.id == "base.en")
            .expect("base.en");
        assert_eq!(self_test_for(base_en), SelfTest::English);
        assert_eq!(
            crate::subtitle_translation::profile::SELF_TEST_LANGUAGE,
            "de"
        );
        assert_eq!(
            small().sha256,
            crate::subtitle_translation::profile::MODEL_SHA256
        );
    }

    /// A queued row of the removed translation install path is settled by
    /// the one model worker instead of running or failing to deserialize.
    #[tokio::test]
    async fn queued_legacy_translation_model_actions_are_cancelled() {
        let root = crate::test_tempdir().expect("private root");
        let state = persistent_state(root.path(), &root.path().join("legacy.sqlite"));
        let selected = crate::subtitle_translation::profile::selected_profile();
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::clock::clock_ms();
        let payload = JobPayload::SubtitleModelOperation {
            translation_profile: Some(selected.clone()),
            action: ModelAction::TranslationVerify,
            model_id: selected.model_id.clone(),
            catalog_revision: catalog().revision.clone(),
            model_sha256: selected.model_sha256.clone(),
            adapter_contract: selected.adapter_contract.clone(),
            target_node_id: state.node_id.clone(),
        };
        state
            .store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload,
                dedupe_key: format!("translation-auto:{}", "a".repeat(64)),
                priority: 0,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "translation-auto".into(),
                    request_id: id.clone(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "subtitle_model_operation".into(),
                    consumer_ref: id.clone(),
                    target_node_id: Some(state.node_id.clone()),
                    deadline_ms: None,
                    retain_identity: true,
                },
            })
            .await
            .expect("queued legacy row");
        worker_pass(
            &state.model_worker(),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("worker pass");
        let job = state
            .store
            .background_job(&id)
            .await
            .expect("lookup")
            .expect("retained");
        assert_eq!(job.state, JobState::Cancelled);
        state.shutdown.cancel();
    }
}

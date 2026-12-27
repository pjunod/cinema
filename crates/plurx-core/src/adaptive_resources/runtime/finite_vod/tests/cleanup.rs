//! Actual queued journal and fixed producer owners. Execution and
//! qualification are recorded separately in source-bound receipts.
use super::*;
use crate::domain::MediaFile;
use crate::resource_custody::InstallationContext;
use crate::transcode::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

struct Barrier {
    entered: Notify,
    release: Semaphore,
}
fn gates() -> &'static Mutex<BTreeMap<Uuid, Arc<Barrier>>> {
    static GATES: OnceLock<Mutex<BTreeMap<Uuid, Arc<Barrier>>>> = OnceLock::new();
    GATES.get_or_init(|| Mutex::new(BTreeMap::new()))
}
struct Gate {
    member: Uuid,
    barrier: Arc<Barrier>,
}
impl Gate {
    fn install(member: Uuid) -> Self {
        let barrier = Arc::new(Barrier {
            entered: Notify::new(),
            release: Semaphore::new(0),
        });
        assert!(gates()
            .lock()
            .expect("fixture gates")
            .insert(member, Arc::clone(&barrier))
            .is_none());
        Self { member, barrier }
    }
    async fn entered(&self) {
        self.barrier.entered.notified().await;
    }
}
impl Drop for Gate {
    fn drop(&mut self) {
        gates().lock().expect("fixture gates").remove(&self.member);
        self.barrier.release.add_permits(1);
    }
}
/// Scheduling only: the original SourceRoot command is already queued. This
/// hook cannot manufacture a journal error, native result or close witness.
pub(in crate::adaptive_resources::runtime) async fn before_source_root_ack(member: Uuid) {
    let barrier = gates().lock().expect("fixture gates").get(&member).cloned();
    if let Some(barrier) = barrier {
        barrier.entered.notify_one();
        barrier
            .release
            .acquire()
            .await
            .expect("fixture release")
            .forget();
    }
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(60)
}
fn executable_path(name: &str) -> PathBuf {
    let path = PathBuf::from(name);
    let selected = if path.is_absolute() {
        path
    } else {
        std::env::split_paths(&std::env::var_os("PATH").expect("fixture PATH"))
            .map(|entry| entry.join(&path))
            .find(|candidate| candidate.is_file())
            .expect("install the actual selected FFmpeg executable")
    };
    std::fs::canonicalize(selected).expect("canonical actual executable")
}

fn original_owner(
    root: &Path,
    reject_prepare: bool,
) -> (Arc<NodeResourceRuntime>, SoftwareVodOwner) {
    let (runtime, owner) = original_owner_at_generation(
        root,
        reject_prepare,
        SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
    );
    (
        runtime,
        owner.expect("same original accepted queue command"),
    )
}

/// The existing actual Software fixture with its same private preparation
/// selector. This grants no native owner, outcome, FD or closure capability.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(in crate::adaptive_resources::runtime) fn original_entered_prefix_fixture(
    root: &Path,
) -> (
    Arc<NodeResourceRuntime>,
    SoftwareVodOwner,
    OwnedPreparation,
    Uuid,
) {
    let (runtime, owner) = original_owner(root, false);
    let preparation = owner.preparation.clone();
    let member = owner.scratch_member;
    (runtime, owner, preparation, member)
}

fn original_owner_at_generation(
    root: &Path,
    reject_prepare: bool,
    generation_epoch: u64,
) -> (
    Arc<NodeResourceRuntime>,
    Result<SoftwareVodOwner, FiniteVodError>,
) {
    original_owner_with_cutoff(root, reject_prepare, generation_epoch, None)
}

/// A successful-output fixture selects its explicit parser bounds before R
/// admission. Existing prefix/cleanup fixtures retain their original profile.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(in crate::adaptive_resources::runtime) fn original_software_fixture_with_producer(
    root: &Path,
    producer: SoftwareAvcPumpPlan,
) -> (
    Arc<NodeResourceRuntime>,
    SoftwareVodOwner,
    OwnedPreparation,
    Uuid,
) {
    original_software_fixture_selected(root, producer, None)
}

/// Runs the same normal finite owner with a real delegated, finite cgroup.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(in crate::adaptive_resources::runtime) fn original_software_fixture_selected(
    root: &Path,
    producer: SoftwareAvcPumpPlan,
    native_root: Option<&Path>,
) -> (
    Arc<NodeResourceRuntime>,
    SoftwareVodOwner,
    OwnedPreparation,
    Uuid,
) {
    let loader_env = native_fixture_loader_env();
    let (runtime, owner) = original_owner_with_producer(
        root,
        false,
        SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
        None,
        producer,
        loader_env,
        native_root,
    );
    let owner = owner.expect("same original accepted command with explicit producer bounds");
    let preparation = owner.preparation.clone();
    let member = owner.scratch_member;
    (runtime, owner, preparation, member)
}

#[cfg(target_arch = "x86_64")]
pub(in crate::adaptive_resources::runtime) fn fixture_preparation(
    owner: &SoftwareVodOwner,
) -> OwnedPreparation {
    owner.preparation.clone()
}

fn native_fixture_loader_env() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    // Match the ordinary finite child's explicit loader planning. The selected
    // child clears its environment; the probe's inherited loader path alone
    // cannot make this fixed executable runnable.
    std::env::var_os("LD_LIBRARY_PATH")
        .map(|value| {
            let text = value.to_str().expect("fixture loader path is valid UTF-8");
            assert!(
                text.len() <= 4096 && !text.contains('\0'),
                "fixture loader path exceeds the production planning bound"
            );
            (std::ffi::OsString::from("LD_LIBRARY_PATH"), value)
        })
        .into_iter()
        .collect()
}

fn original_owner_with_cutoff(
    root: &Path,
    reject_prepare: bool,
    generation_epoch: u64,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
) -> (
    Arc<NodeResourceRuntime>,
    Result<SoftwareVodOwner, FiniteVodError>,
) {
    original_owner_with_producer(
        root,
        reject_prepare,
        generation_epoch,
        continuous_entry_deadline,
        super::tests::pump_plan(),
        Vec::new(),
        None,
    )
}

fn original_owner_with_producer(
    root: &Path,
    reject_prepare: bool,
    generation_epoch: u64,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
    producer: SoftwareAvcPumpPlan,
    loader_env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    native_root: Option<&Path>,
) -> (
    Arc<NodeResourceRuntime>,
    Result<SoftwareVodOwner, FiniteVodError>,
) {
    let (runtime, request) = original_request_with_producer(
        root,
        reject_prepare,
        generation_epoch,
        continuous_entry_deadline,
        Some(producer),
        loader_env,
        native_root,
    );
    let owner = runtime.prepare_software_vod(request, deadline());
    (runtime, owner)
}

fn original_request_with_producer(
    root: &Path,
    reject_prepare: bool,
    generation_epoch: u64,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
    producer: Option<SoftwareAvcPumpPlan>,
    loader_env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    native_root: Option<&Path>,
) -> (Arc<NodeResourceRuntime>, SoftwareVodRequest) {
    crate::testfixtures::require_ffmpeg();
    let source = root.join("source.mkv");
    crate::testfixtures::run(
        std::process::Command::new(crate::testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-i"])
            .arg(crate::testfixtures::source("h264"))
            .args(["-t", "1", "-an", "-c:v", "copy"])
            .arg(&source),
    );
    let mut options = super::super::tests::options(
        root,
        super::super::daemon_owner(
            "finite-cleanup-node".into(),
            "finite-cleanup-cluster".into(),
        ),
        InstallationContext::FirstInstallation,
    );
    let renditions = root.join("renditions");
    std::fs::create_dir(&renditions).expect("actual configured output root");
    options.queue_capacity = 4;
    let mut runtime = NodeResourceRuntime::open_with_rendition_root(options, renditions)
        .expect("original runtime");
    if let Some(native_root) = native_root {
        runtime
            .configure_finite_native_root(Some(native_root.to_owned()), None)
            .expect("default native root configuration");
    }
    let runtime = Arc::new(runtime);
    let request = fixture_request(
        &runtime,
        root,
        source,
        (producer, loader_env, native_root.is_some()),
        generation_epoch,
        reject_prepare,
        continuous_entry_deadline,
    );
    runtime
        .update_capacity(1, request.demand.resources)
        .expect("known fixture capacity");
    (runtime, request)
}

fn fixture_request(
    runtime: &NodeResourceRuntime,
    root: &Path,
    source: PathBuf,
    (producer, loader_env, native): (
        Option<SoftwareAvcPumpPlan>,
        Vec<(std::ffi::OsString, std::ffi::OsString)>,
        bool,
    ),
    generation_epoch: u64,
    reject_prepare: bool,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
) -> SoftwareVodRequest {
    let (file, identity, document) = probe_fixture_media_source(&source);
    let source = file.path.clone();
    let executable_path = executable_path(&crate::testfixtures::ffmpeg());
    let executable_metadata =
        std::fs::metadata(&executable_path).expect("actual executable metadata");
    let executable_identity =
        crate::source_identity::SourceIdentity::from_metadata(&executable_metadata);
    let executable_digest = hex::encode(Sha256::digest(
        std::fs::read(&executable_path).expect("actual executable bytes"),
    ));
    let facts = DecodeFacts::from_ffprobe_json(
        &document,
        DecodeSourceIdentity::from_sha256(hex::encode(Sha256::digest(
            std::fs::read(&source).expect("actual source bytes"),
        )))
        .expect("bound source digest"),
    )
    .expect("actual source decode facts");
    let capabilities = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new(
            executable_digest.clone(),
            "finite-cleanup-fixture".into(),
            None,
        )
        .expect("actual executable version"),
        vec![],
        vec![SoftwareDecoder {
            codec: file.video_codec.clone().expect("probed video codec"),
            implementation: None,
        }],
    )
    .expect("fixed software decoder inventory");
    let options = TranscodeOptions {
        pipeline: Pipeline::Cpu,
        target_height: 360,
        video_bitrate_kbps: 800,
        software_threads: Some(1),
        ..Default::default()
    };
    let plan = resolve_transcode(
        &TranscodeRequest::new(
            Encoder::Software,
            TranscodeMediaOptions::from_options_with_facts(&file, &options, &facts),
        ),
        &facts,
        &capabilities,
        &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
        &AttemptRestrictions::none(),
    )
    .expect("actual software recipe");
    let execution = TranscodeExecution::from_options(&file, &options, Pacing::unpaced(), ".")
        .expect("actual execution");
    let grid = VodFrameGrid::new(24, 1).expect("original pump grid");
    let engine_objects = if native {
        native_fixture_engine_objects(&executable_path)
    } else {
        vec![engine_object_version(executable_path.clone())]
    };
    let executable = SoftwareAvcExecutable::new(
        executable_path.clone(),
        executable_identity,
        &executable_digest,
    )
    .expect("actual executable plan");
    let snapshot = FiniteEngineSnapshot::from_captured(&engine_objects, None)
        .expect("actual engine metadata fence");
    let (command, producer) = match producer {
        Some(producer) => (
            SoftwareAvcCommand::compile(
                &file,
                &plan,
                &execution,
                grid,
                1.0,
                false,
                VodSourceClock::ProducerDefaultZero,
                executable,
                snapshot,
                loader_env,
                root.to_owned(),
            )
            .expect("fixed software command"),
            producer,
        ),
        None => {
            let input = indexed_fixture_plan(&file, identity, executable.path());
            let (command, producer, binding) = SoftwareAvcCommand::compile_indexed_one_entry(
                file.clone(),
                identity,
                executable,
                snapshot,
                root.to_owned(),
                input,
            )
            .expect("same source and fixed indexed command");
            assert_eq!(command.indexed_binding(), Some(binding));
            (command, producer)
        }
    };
    let indexed_binding = command.indexed_binding();
    let mut vector = ResourceVector {
        cpu_ns_per_second: 1_000_000_000,
        peak_memory_bytes: 256 * 1024 * 1024,
        handles: 64,
        processes: 1,
        hardware_slots: 0,
        tuner_slots: 0,
        scratch_bytes: 64 * 1024 * 1024,
    };
    let native_plan = if native {
        let before = runtime.accounting().expect("ledger before pure projection");
        let fd_count = || {
            std::fs::read_dir("/proc/self/fd")
                .expect("actual FD table")
                .count()
        };
        let fds = fd_count();
        let plan = runtime
            .finite_native_plan(&command)
            .expect("actual ordinary fixed recipe fits the unprivileged native sealed profile");
        let (handles, bytes) = plan
            .requested_resources()
            .expect("concrete native allowance");
        assert_eq!(
            runtime
                .finite_native_plan(&command)
                .and_then(|plan| plan.requested_resources()),
            Some((handles, bytes))
        );
        let after = runtime.accounting().expect("ledger after pure projection");
        assert_eq!(before.used, after.used);
        assert_eq!(before.held, after.held);
        assert!(after.native_factory_support.is_none());
        assert_eq!(fds, fd_count(), "projection must leave no new descriptor");
        vector.handles += handles;
        vector.peak_memory_bytes += bytes;
        Some(plan)
    } else {
        None
    };
    // The original public constructor queues these immutable bounds. The
    // actual journal validator rejects zero file objects; no fixture returns
    // an injected error or replaces the original accepted command/result.
    SoftwareVodRequest {
        native_plan,
        rebound: None,
        rendition_id: "original-finite".into(),
        generation_epoch,
        // As in production: an encode is bound to its own rendition key, an
        // indexed copy to the digest of its command.
        recipe_source_binding: indexed_binding
            .map_or_else(|| "original-finite".into(), hex::encode),
        command,
        producer,
        sources: vec![FiniteSourceRequest {
            path: source,
            media_file_id: "1".into(),
            object_version: identity.render_s1(),
            scanner_size: file.size,
            scanner_mtime: file.mtime,
        }],
        segment_count: 1,
        encoded_process_marker: indexed_binding.is_none(),
        demand: WorkloadDemand {
            resources: Metric::Known(vector),
            limit_epoch: 1,
            trial: false,
        },
        application_owner_bytes: 0,
        #[cfg(target_os = "linux")]
        placement_observation: None,
        output: FiniteOutputLimits {
            response_memory_bytes: 1024 * 1024,
            retained_metadata_bytes: 1024 * 1024,
            client_state_bytes: 1024 * 1024,
            resident_file_objects: if reject_prepare { 0 } else { 4 },
            resident_logical_bytes: 4 * 1024 * 1024,
            reserved_storage_bytes: 64 * 1024 * 1024,
            one_file_logical_bytes: 1024 * 1024,
            one_io_payload_bytes: 1024 * 1024,
            live_handles: 8,
            reader_leases: 4,
            // Bootstrap, maximum payload, and bounded sync/publication workspace.
            resident_memory_bytes: 3 * 1024 * 1024,
            allocation_unit_bytes: 4096,
            per_object_reserve_bytes: 4096,
            child_directory_reserve_bytes: 4096,
            parent_entry_reserve_bytes: 4096,
            bootstrap_memory_bytes: 1024 * 1024,
        },
        continuous_entry_deadline,
    }
}

#[cfg(target_arch = "x86_64")]
pub(in crate::adaptive_resources::runtime) fn original_native_successor_requests(
    root: &Path,
    delegated: &Path,
    producer: SoftwareAvcPumpPlan,
    next_producer: SoftwareAvcPumpPlan,
) -> (
    Arc<NodeResourceRuntime>,
    SoftwareVodRequest,
    SoftwareVodRequest,
) {
    let (runtime, original) = original_request_with_producer(
        root,
        false,
        SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
        None,
        Some(producer),
        native_fixture_loader_env(),
        Some(delegated),
    );
    let next = fixture_request(
        &runtime,
        root,
        root.join("source.mkv"),
        (Some(next_producer), native_fixture_loader_env(), true),
        original.generation_epoch + 1,
        false,
        None,
    );
    (runtime, original, next)
}

pub(in crate::adaptive_resources::runtime) fn original_indexed_native_request(
    root: &Path,
    delegated: &Path,
) -> (Arc<NodeResourceRuntime>, SoftwareVodRequest) {
    original_request_with_producer(
        root,
        false,
        SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
        None,
        None,
        Vec::new(),
        Some(delegated),
    )
}

/// The indexed copy of the production constructor, admitted. Without a
/// `native_root` its journal differs from a contained one in the recovery
/// method of its root and in the charge of its cgroup.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(in crate::adaptive_resources::runtime) fn original_indexed_fixture_selected(
    root: &Path,
    native_root: Option<&Path>,
) -> (
    Arc<NodeResourceRuntime>,
    SoftwareVodOwner,
    OwnedPreparation,
    Uuid,
) {
    let (runtime, request) = original_request_with_producer(
        root,
        false,
        SoftwareVodRequest::INITIAL_GENERATION_EPOCH,
        None,
        None,
        Vec::new(),
        native_root,
    );
    let prepare = || runtime.prepare_software_vod(request, deadline());
    let owner = match native_root {
        Some(_) => prepare(),
        None => super::UNCONTAINED_INDEXED.sync_scope((), prepare),
    }
    .expect("the original indexed command");
    let preparation = owner.preparation.clone();
    let member = owner.scratch_member;
    (runtime, owner, preparation, member)
}

fn probe_fixture_media_source(
    source: &Path,
) -> (
    MediaFile,
    crate::source_identity::SourceIdentity,
    serde_json::Value,
) {
    let source = std::fs::canonicalize(source).expect("actual source path");
    let metadata = std::fs::metadata(&source).expect("actual source metadata");
    let identity = crate::source_identity::SourceIdentity::from_metadata(&metadata);
    let probe_bytes = crate::testfixtures::run(
        std::process::Command::new(crate::testfixtures::ffprobe())
            .args([
                "-v",
                "error",
                "-show_streams",
                "-show_format",
                "-of",
                "json",
            ])
            .arg(&source),
    );
    let document: serde_json::Value =
        serde_json::from_slice(&probe_bytes).expect("actual probe JSON");
    let probe = crate::scan::probe::parse_probe_json(&document);
    let file = MediaFile {
        audio_equivalence: Vec::new(),
        id: 1,
        item_id: 1,
        path: source.clone(),
        size: i64::try_from(metadata.len()).expect("source size"),
        mtime: identity.mtime,
        duration_ms: probe.duration_ms,
        container: probe.container,
        video_codec: probe.video_codec,
        video_codec_tag: probe.video_codec_tag,
        field_order: probe.field_order,
        video_profile: probe.video_profile,
        width: probe.width,
        height: probe.height,
        bit_depth: probe.bit_depth,
        hdr: probe.hdr,
        hdr_format: probe.hdr_format,
        max_cll: probe.max_cll,
        max_fall: probe.max_fall,
        mastering_max_luminance: probe.mastering_max_luminance,
        luminance_source: probe.luminance_source,
        hdr10plus_authored: None,
        dolby_vision: probe.dolby_vision,
        bitrate: probe.bitrate,
        audio_streams: probe.audio_streams,
        subtitle_streams: probe.subtitle_streams,
        downloaded_subtitles: Vec::new(),
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
    };
    (file, identity, document)
}

fn native_fixture_engine_objects(executable: &Path) -> Vec<(PathBuf, String)> {
    let report = crate::testfixtures::run(std::process::Command::new("ldd").arg(executable));
    let report = std::str::from_utf8(&report).expect("actual loader dependency output");
    assert!(
        !report.contains("not found"),
        "actual loader closure: {report}"
    );
    let mut paths = vec![executable.to_owned()];
    for line in report.lines() {
        let path = if let Some((_, resolved)) = line.split_once("=>") {
            resolved.split_whitespace().next()
        } else {
            line.split_whitespace().next()
        };
        if let Some(path) = path.filter(|path| path.starts_with('/')) {
            paths.push(std::fs::canonicalize(path).expect("actual loader object"));
        }
    }
    paths.sort_unstable();
    paths.dedup();
    paths.into_iter().map(engine_object_version).collect()
}

pub(in crate::adaptive_resources::runtime) fn fresh_indexed_verification_profile(
    root: &Path,
) -> (SoftwareAvcCommand, SoftwareAvcPumpPlan, FiniteSourceRequest) {
    let (file, identity, _) = probe_fixture_media_source(&root.join("source.mkv"));
    let path = executable_path(&crate::testfixtures::ffmpeg());
    let executable_identity =
        crate::source_identity::SourceIdentity::from_metadata(&std::fs::metadata(&path).unwrap());
    let executable_digest = hex::encode(Sha256::digest(std::fs::read(&path).unwrap()));
    let snapshot =
        FiniteEngineSnapshot::from_captured(&native_fixture_engine_objects(&path), None).unwrap();
    let executable =
        SoftwareAvcExecutable::new(path.clone(), executable_identity, &executable_digest).unwrap();
    let input = indexed_fixture_plan(&file, identity, &path);
    let source = FiniteSourceRequest {
        path: file.path.clone(),
        media_file_id: file.id.to_string(),
        object_version: identity.render_s1(),
        scanner_size: file.size,
        scanner_mtime: file.mtime,
    };
    let (command, pump, _) = SoftwareAvcCommand::compile_indexed_one_entry(
        file,
        identity,
        executable,
        snapshot,
        root.to_owned(),
        input,
    )
    .unwrap();
    (command, pump, source)
}

fn indexed_fixture_plan(
    file: &MediaFile,
    identity: crate::source_identity::SourceIdentity,
    executable: &Path,
) -> IndexedAvcPlanInput {
    use crate::fmp4::{
        self, CutPolicy, FiniteSegmenterLimits, FragmentReaderBounds, MergeMemoryLimits,
    };
    use crate::segplan::{self, FragmentIndex, IndexRow, TrackDurations};
    use crate::vod_generation::{self, GenerationMemoryLimits};

    let video = CopyVideoOptions::new(false, false);
    let index_bytes = crate::testfixtures::run(
        std::process::Command::new(executable).args(copy_index_pipe_args(file, video)),
    );
    let mut parser = fmp4::FragmentReader::new();
    parser.push(&index_bytes);
    let Some(fmp4::Unit::Init(init)) = parser.next_unit().unwrap() else {
        panic!("actual index init");
    };
    let timescale = init.video().unwrap().timescale;
    let mut rows = Vec::new();
    while let Some(fmp4::Unit::Fragment(fragment)) = parser.next_unit().unwrap() {
        rows.push(IndexRow::from_fragment(&fragment, &init).unwrap());
    }
    assert_eq!(rows.len(), 1, "short fixture has only the zero-origin row");
    let source = segplan::SourceIdentity::new(
        identity.size,
        identity.mtime,
        segplan::argv_fingerprint(&indexed_copy_video_args(file, video)),
    );
    let mut index = FragmentIndex::new(
        timescale,
        rows,
        hex::encode(Sha256::digest(&init.bytes)),
        source,
    );
    index.promotion.indexed_hdr10_metadata = true;
    let policy = CutPolicy::new(1, 1, 1024 * 1024, 2, timescale);
    let plan = segplan::plan_copy(
        &index,
        &policy,
        &TrackDurations {
            video_ms: file.duration_ms.unwrap_or_default(),
            audio_ms: 0,
            audio_bits_per_second: 0,
        },
    );
    assert_eq!(plan.len(), 1);
    let parser_bytes = vod_generation::copy_parser_input_bytes(&plan);
    let memory = GenerationMemoryLimits {
        reader: FragmentReaderBounds {
            buffer_bytes: parser_bytes,
            unit_bytes: parser_bytes,
            max_tracks: 8,
            max_runs: 64,
            max_samples: 4096,
        },
        read_chunk_bytes: 4096,
        retained_fragment_memory_bytes: 16 * 1024 * 1024,
        retained_fragments: 4,
        init_memory_bytes: 1024 * 1024,
        segmenter: FiniteSegmenterLimits {
            merge: MergeMemoryLimits {
                workspace_bytes: 1024 * 1024,
                output_bytes: 1024 * 1024,
                max_tracks: 8,
                max_samples: 4096,
            },
            prefix_memory_bytes: 1024 * 1024,
            split_memory_bytes: 4 * 1024 * 1024,
            published_batch_bytes: 1024 * 1024,
            retained_fragments: 4,
        },
    };
    let contract = fmp4::copy_video_init_contract_sha256(&init)
        .unwrap()
        .into_bytes()
        .try_into()
        .unwrap();
    IndexedAvcPlanInput {
        plan,
        index,
        cut_policy: policy,
        memory,
        video_init_contract_sha256: contract,
        diagnostic_bytes: 4096,
        metadata_bytes: 1024,
    }
}

fn engine_object_version(path: PathBuf) -> (PathBuf, String) {
    let metadata = std::fs::metadata(&path).expect("actual loader object metadata");
    // Engine versions use the existing bare seven-field identity.
    let version = format!(
        "{}:{}:{}:{}:{}:{}:{}",
        metadata.dev(),
        metadata.ino(),
        metadata.size(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    );
    (path, version)
}

#[tokio::test]
async fn exact_recent_service_uses_ordinary_admission_before_local_trial() {
    use crate::adaptive_resources::MemoryClaim;
    use crate::resource_history::CostSample;
    use crate::resource_policy::TrialRefusal;

    let root = crate::test_tempdir().expect("actual software routing fixture");
    let (runtime, mut request) = original_request_with_producer(
        root.path(),
        false,
        1,
        None,
        Some(super::tests::pump_plan()),
        Vec::new(),
        None,
    );
    let clock = Arc::new(crate::cluster::clock::ClusterClockGuard::new(false));
    let original = clock
        .capture_continuous()
        .expect("actual Linux clock")
        .deadline_after(Duration::from_secs(30))
        .expect("original live cutoff");
    request.continuous_entry_deadline = Some(original.clone());

    let placement_mix = runtime.ledger.prospective_history_mix().expect("idle mix");
    let roles = [
        FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    processes: 1,
                    ..ResourceVector::default()
                }),
                ..request.demand
            },
            retained: None,
        },
        FamilyRoleDemand {
            role: FamilyRole::Companion,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    peak_memory_bytes: 1024,
                    ..ResourceVector::default()
                }),
                ..request.demand
            },
            retained: None,
        },
    ];
    let mut planning = runtime
        .ledger
        .reserve_families_claiming(
            &[FamilyDemand {
                identity: runtime.new_family().expect("original planning family"),
                roles: &roles,
            }],
            Some(&[
                MemoryClaim::UnknownProducerPeak,
                MemoryClaim::PlanningMetadata,
            ]),
        )
        .expect("original planning pair");
    let (metadata, _metadata_close) = planning.pop().expect("original M");
    let (producer, _producer_close) = planning.pop().expect("original unstarted P");
    drop(producer);
    let placement_request = [42; 32];
    request.placement_observation = Some(FinitePlacementObservation {
        request: placement_request,
        original_metadata: metadata.custody_binding(),
    });

    let allocate = |request: &SoftwareVodRequest| {
        runtime.allocate_local_finite_trial(request, &original, Instant::now())
    };
    assert!(matches!(
        allocate(&request),
        Err(TrialRefusal::UnknownMemory)
    ));
    let history_key = pump::history_basis(&request)
        .expect("exact original recipe")
        .with_mix(placement_mix);
    let sample = CostSample {
        at: Instant::now(),
        unix_ms: 1000,
        cpu_ns: 500_000_000,
        elapsed_ns: 1_000_000_000,
        completed_units: 1,
        observed_resident_bytes: 1024,
    };
    {
        let mut history = runtime.history.lock().expect("real resource history");
        assert!(history.observe(history_key, sample));
        history.tag_finite_placement_sample(history_key, sample, placement_request, placement_mix);
    }
    assert!(matches!(allocate(&request), Ok(None)));
    request.rendition_id.push_str("-different-recipe");
    assert!(matches!(
        allocate(&request),
        Err(TrialRefusal::UnknownMemory)
    ));

    drop(metadata);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("sole original runtime")
        .drain()
        .expect("original journal drain");
}

#[tokio::test]
async fn expired_original_continuous_cutoff_refuses_r_before_any_reservation() {
    let root = crate::test_tempdir().expect("actual software cutoff fixture");
    let clock = Arc::new(crate::cluster::clock::ClusterClockGuard::new(false));
    clock.hold_boottime_for_test();
    let original = clock
        .capture_continuous()
        .expect("actual Linux clock")
        .deadline_after(Duration::from_millis(50))
        .expect("original live cutoff");
    clock.advance_held_boottime_for_test(Duration::from_millis(50));
    let (runtime, result) = original_owner_with_cutoff(root.path(), false, 1, Some(original));
    let Err(error) = result else {
        panic!("an expired original cutoff must not admit an R owner");
    };
    assert!(error.definitely_before_reservation());
    assert_eq!(
        runtime.accounting().expect("same empty ledger").used,
        ResourceVector::default()
    );
    Arc::try_unwrap(runtime)
        .ok()
        .expect("sole original runtime")
        .drain()
        .expect("original journal drain");
}

#[tokio::test]
async fn zero_typed_software_generation_refuses_before_any_reservation() {
    let root = crate::test_tempdir().expect("actual software generation fixture");
    let (runtime, result) = original_owner_at_generation(root.path(), false, 0);
    let Err(error) = result else {
        panic!("zero typed generation must not allocate an owner");
    };
    assert!(error.definitely_before_reservation());
    assert_eq!(
        runtime.accounting().expect("same empty ledger").used,
        ResourceVector::default()
    );
    Arc::try_unwrap(runtime)
        .ok()
        .expect("sole original runtime")
        .drain()
        .expect("original journal drain");
}

async fn finish_same_ticket(
    runtime: Arc<NodeResourceRuntime>,
    owner: SoftwareVodOwner,
    mut ticket: FiniteCloseTicket,
) {
    let charge = runtime.accounting().expect("held original charge").used;
    assert_ne!(charge, ResourceVector::default());
    let output_alias = owner.output();
    let control_alias = owner.control();
    assert!(
        ticket
            .finish_retirement(Instant::now() + Duration::from_millis(1))
            .await
            .is_err(),
        "live original owner blocks final release"
    );
    drop(owner);
    assert!(
        ticket
            .finish_retirement(Instant::now() + Duration::from_millis(1))
            .await
            .is_err(),
        "original output/control aliases still block"
    );
    assert_eq!(
        runtime
            .accounting()
            .expect("same charge while aliases live")
            .used,
        charge
    );
    drop(output_alias);
    drop(control_alias);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("same original receipt/ticket closes after aliases drop");
    assert_eq!(
        runtime.accounting().expect("one final refund").used,
        ResourceVector::default()
    );
    drop(ticket);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("no original app/native selector remains")
        .drain()
        .expect("join original journal");
}

#[tokio::test]
async fn grouped_finite_input_arm_refunds_before_and_between_native_source_opens() {
    for open_first in [false, true] {
        let root = crate::test_tempdir().expect("durable finite input fixture");
        let (runtime, mut owner) = original_owner(root.path(), false);
        owner
            .prepare(deadline())
            .await
            .expect("all original source cells registered");
        runtime
            .arm_registered_finite_inputs(&owner.preparation, deadline())
            .await
            .expect("one known Arm for the whole registered input set");
        runtime
            .arm_registered_finite_inputs(&owner.preparation, deadline())
            .await
            .expect("reuse original acknowledged Arms");
        if open_first {
            runtime
                .acquire_prepared_source(&owner.preparation, 0, owner.source_members[0], deadline())
                .await
                .expect("one original source open with its own durable observation");
        }
        let ticket = owner
            .prepare_cancel(deadline())
            .await
            .expect("settle the original unopened and opened inputs without entering root");
        finish_same_ticket(runtime, owner, ticket).await;
    }
}

#[tokio::test]
async fn accepted_finite_cleanup_ignores_new_admission_epoch_but_waits_for_original_app_aliases() {
    let root = crate::test_tempdir().expect("durable finite fixture");
    let (runtime, owner) = original_owner(root.path(), false);
    assert!(runtime
        .acknowledge_finite_preparation_for_cleanup(&owner.preparation)
        .await
        .expect("original accepted preparation"));
    runtime
        .arm_scratch_bootstrap(&owner.preparation, 0, owner.scratch_member, deadline())
        .await
        .expect("original committed bootstrap arm, no root entry");
    runtime
        .update_capacity(2, Metric::Known(ResourceVector::default()))
        .expect("new admission fenced to zero");
    let ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("same accepted original cleanup, no readmission");
    finish_same_ticket(runtime, owner, ticket).await;
}

/// A predecessor's close hands its exact charge to its successor in the
/// same locked refund: one entry, never two and never none. The successor
/// is not journaled until its own preparation, so a restart in between (the
/// unadopted grant is gone with the process) recovers no charge at all.
#[tokio::test]
async fn a_successor_close_rebinds_the_charge_and_a_restart_before_its_prepare_refunds_whole() {
    let root = crate::test_tempdir().expect("durable finite fixture");
    let (runtime, owner) = original_owner(root.path(), false);
    assert!(runtime
        .acknowledge_finite_preparation_for_cleanup(&owner.preparation)
        .await
        .expect("original accepted preparation"));
    runtime
        .arm_scratch_bootstrap(&owner.preparation, 0, owner.scratch_member, deadline())
        .await
        .expect("original committed bootstrap arm, no root entry");
    let charge = runtime.accounting().expect("held original charge").used;
    assert_ne!(charge, ResourceVector::default());
    let demand = owner
        .successor_demand()
        .expect("the predecessor's own demand");
    let mut ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("same accepted original cleanup");
    drop(owner);
    let grant = ticket
        .finish_retirement_into_successor(demand, deadline())
        .await
        .expect("the predecessor closes")
        .expect("its charge is rebound to the successor");
    let accounting = runtime.accounting().expect("one rebound entry");
    assert_eq!(
        accounting.used, charge,
        "the same charge, now the successor's"
    );
    assert_eq!(accounting.held, 1, "exactly one entry across the handover");
    // The process ends before the successor's journaled preparation: its
    // ordinary reservation leaves with it.
    drop(grant);
    assert_eq!(
        runtime.accounting().expect("clean refund").used,
        ResourceVector::default()
    );
    drop(ticket);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("no original selector remains")
        .drain()
        .expect("join original journal");
    // A restart is a new daemon instance over the same journal.
    let mut restarted = super::super::daemon_owner(
        "finite-cleanup-node".into(),
        "finite-cleanup-cluster".into(),
    );
    restarted.owner_id = Uuid::new_v4();
    let reopened = NodeResourceRuntime::open_with_rendition_root(
        super::super::tests::options(root.path(), restarted, InstallationContext::Existing),
        root.path().join("renditions"),
    )
    .expect("reopened runtime");
    assert!(
        !reopened.has_recovered_obligations(),
        "neither the predecessor nor an unjournaled successor is recovered"
    );
    assert_eq!(
        reopened.accounting().expect("restored ledger").used,
        ResourceVector::default()
    );
    reopened.drain().expect("join reopened journal");
}

/// A successor demand that will never be adopted (its collector stopped, or
/// its predecessor never closed) leaves no family registered in the book.
#[tokio::test]
async fn an_abandoned_successor_demand_unregisters_its_family() {
    let root = crate::test_tempdir().expect("durable finite fixture");
    let (runtime, owner) = original_owner(root.path(), false);
    let demand = owner.successor_demand().expect("a successor demand");
    let family = demand.family;
    let charge = runtime.accounting().expect("predecessor charge").used;
    runtime.abandon_finite_successor(demand);
    assert!(
        runtime.remove_unused_family(family).is_err(),
        "the abandoned successor's family already left the book"
    );
    assert_eq!(
        runtime.accounting().expect("unchanged charge").used,
        charge,
        "abandoning a demand moves no charge"
    );
    drop(owner);
}

/// Before the producer arms its output, the role's own planned output has
/// published nothing: a lookup is `None`, so a first init request starts the
/// producer and waits. A member this role does not plan is still a state
/// error, never an empty answer.
#[tokio::test]
async fn an_unarmed_planned_output_has_no_file_yet_and_a_foreign_member_is_state() {
    let root = crate::test_tempdir().expect("durable finite fixture");
    let (runtime, owner) = original_owner(root.path(), false);
    assert!(runtime
        .acknowledge_finite_preparation_for_cleanup(&owner.preparation)
        .await
        .expect("original accepted preparation"));
    let output = owner.output();
    assert!(
        matches!(output.file_len(FiniteFile::Init).await, Ok(None)),
        "the producer has not armed its own planned output"
    );
    let foreign = FiniteOutput {
        member: Uuid::new_v4(),
        ..owner.output()
    };
    assert!(
        foreign.file_len(FiniteFile::Init).await.is_err(),
        "a member the role does not plan stays a state error"
    );
    runtime
        .arm_scratch_bootstrap(&owner.preparation, 0, owner.scratch_member, deadline())
        .await
        .expect("original committed bootstrap arm, no root entry");
    assert!(
        matches!(output.file_len(FiniteFile::Init).await, Ok(None)),
        "armed but unpublished"
    );
    drop((output, foreign));
    let ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("same original cleanup");
    finish_same_ticket(runtime, owner, ticket).await;
}

#[tokio::test]
async fn definitely_unaccepted_finite_prepare_keeps_charge_until_same_no_root_ticket_drops_app_aliases(
) {
    let root = crate::test_tempdir().expect("durable finite fixture");
    let (runtime, owner) = original_owner(root.path(), true);
    assert!(
        owner
            .runtime
            .resolve_preparation(&owner.preparation, deadline())
            .await
            .is_err(),
        "real known prepare rejection"
    );
    assert_ne!(
        runtime
            .accounting()
            .expect("rejected prepare still owns app allocations")
            .used,
        ResourceVector::default()
    );
    let ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("original known-unaccepted/no-root receipt");
    finish_same_ticket(runtime, owner, ticket).await;
}

#[tokio::test]
async fn cancelled_original_source_root_observation_resumes_before_parent_file_close_without_relaunch(
) {
    let root = crate::test_tempdir().expect("durable actual native fixture");
    let (runtime, mut owner) = original_owner(root.path(), false);
    owner
        .prepare_inputs(deadline())
        .await
        .expect("same actual source/executable Files");
    // start() owns the original output bootstrap before native root entry.
    // Pre-opening it here would re-enter arm_scratch_bootstrap after SinkReady,
    // whose original pending root job has already been acknowledged.
    let gate = Gate::install(owner.source_members[0]);
    {
        let start = owner.start(deadline());
        tokio::pin!(start);
        tokio::select! { _ = gate.entered() => {}, result = &mut start => panic!("must reach original SourceRoot wait: {result:?}") }
    }
    // Dropped borrowed start retains the same queued SourceRoot receiver,
    // original Child/Job and original source Files. Cleanup must acknowledge
    // that receiver before it consumes a parent's actual close inputs.
    drop(gate);
    let charge = runtime.accounting().expect("whole original R held").used;
    let ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("resume original observation before native close");
    assert_eq!(
        runtime
            .accounting()
            .expect("native close alone does not refund app")
            .used,
        charge
    );
    finish_same_ticket(runtime, owner, ticket).await;
}

#[tokio::test]
async fn existing_rendition_child_fails_start_and_original_cancel_settles_the_whole_r() {
    let root = crate::test_tempdir().expect("durable actual native fixture");
    let (runtime, mut owner) = original_owner(root.path(), false);
    // Another owner's directory already occupies this exact rendition name.
    // The original mkdirat must fail with EEXIST and never adopt it.
    let foreign = owner.directory_path.as_ref().clone();
    std::fs::create_dir_all(&foreign).expect("foreign existing rendition child");
    std::fs::write(foreign.join("foreign-marker"), b"not ours").expect("foreign content");
    assert!(
        owner.start(deadline()).await.is_err(),
        "an existing child is never adopted as the output"
    );
    // The daemon's failed-start path: stop, then join the never-entered root.
    owner.request_stop().expect("original stop request");
    assert!(
        owner.join_producer().await.is_err(),
        "no producer root was ever entered"
    );
    let charge = runtime.accounting().expect("whole original R held").used;
    assert_ne!(charge, ResourceVector::default());
    let mut ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("a definite failed child creation still closes the held parent and settles R");
    assert_eq!(
        runtime
            .accounting()
            .expect("native close alone does not refund app")
            .used,
        charge
    );
    drop(owner);
    ticket
        .finish_retirement(deadline())
        .await
        .expect("same original ticket settles after the last application alias");
    assert_eq!(
        runtime.accounting().expect("one final refund").used,
        ResourceVector::default()
    );
    assert!(
        runtime
            .retained_preparations()
            .expect("original book")
            .is_empty(),
        "no original preparation remains retained"
    );
    assert_eq!(
        std::fs::read(foreign.join("foreign-marker")).expect("foreign child untouched"),
        b"not ours"
    );
    drop(ticket);
    Arc::try_unwrap(runtime)
        .ok()
        .expect("no original app/native selector remains")
        .drain()
        .expect("join original journal");
}

#[tokio::test]
async fn fixed_finite_workspace_consumes_only_actual_completed_ticket() {
    let root = crate::test_tempdir().expect("original fixed-workspace fixture");
    let (runtime, owner) = original_owner(root.path(), false);
    assert!(runtime
        .acknowledge_finite_preparation_for_cleanup(&owner.preparation)
        .await
        .expect("original accepted preparation"));
    runtime
        .arm_scratch_bootstrap(&owner.preparation, 0, owner.scratch_member, deadline())
        .await
        .expect("original bootstrap with no native root");
    let original = owner.preparation.finite_identity(0);
    let ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("original ticket");
    assert_eq!(ticket.original_identity(), original);
    let mut ticket = match ticket.into_completed() {
        Err(original) => *original,
        Ok(_) => panic!("live native/application selection cannot become terminal"),
    };
    let charge = runtime.accounting().expect("original charge").used;
    let output = owner.output();
    let control = owner.control();
    let mut workspace = FiniteCloseWorkspace::new();
    assert!(ticket
        .finish_retirement_in(&mut workspace, Instant::now() + Duration::from_millis(1))
        .await
        .is_err());
    assert_eq!(runtime.accounting().expect("held aliases").used, charge);
    drop((owner, output, control));
    ticket
        .finish_retirement_in(&mut workspace, deadline())
        .await
        .expect("actual original close with fixed workspace");
    let completed = match ticket.into_completed() {
        Ok(completed) => completed,
        Err(_) => panic!("actual successful empty ticket must be consumable"),
    };
    assert_eq!(completed.original_identity(), original);
    assert_eq!(
        runtime.accounting().expect("one refund").used,
        ResourceVector::default()
    );
    Arc::try_unwrap(runtime)
        .ok()
        .expect("completed scalar retains no runtime or native graph")
        .drain()
        .expect("original journal join");
}

#[tokio::test]
async fn empty_finite_ticket_selectors_without_native_success_refuse_completion() {
    let root = crate::test_tempdir().expect("original incomplete-ticket fixture");
    let (runtime, owner) = original_owner(root.path(), false);
    assert!(runtime
        .acknowledge_finite_preparation_for_cleanup(&owner.preparation)
        .await
        .expect("original accepted preparation"));
    runtime
        .arm_scratch_bootstrap(&owner.preparation, 0, owner.scratch_member, deadline())
        .await
        .expect("original bootstrap with no native root");
    let mut ticket = owner
        .prepare_cancel(deadline())
        .await
        .expect("original ticket");
    let original = ticket.original_identity();
    let charge = runtime.accounting().expect("original live charge").used;
    // A destructor panic after selection.take can leave these options empty.
    // Keep their real owners here to prove emptiness supplies no native result.
    let preparation = ticket.preparation.take();
    let app_state = ticket.app_state.take();
    let mut ticket = match ticket.into_completed() {
        Err(original) => *original,
        Ok(_) => panic!("missing selectors cannot mint a native completion"),
    };
    assert_eq!(ticket.original_identity(), original);
    assert_eq!(runtime.accounting().expect("no false refund").used, charge);
    ticket.preparation = preparation;
    ticket.app_state = app_state;
    drop(owner);
    let mut workspace = FiniteCloseWorkspace::new();
    ticket
        .finish_retirement_in(&mut workspace, deadline())
        .await
        .expect("restored same original selection completes through real proof");
    assert!(ticket.into_completed().is_ok());
    assert_eq!(
        runtime.accounting().expect("actual final refund").used,
        ResourceVector::default()
    );
    Arc::try_unwrap(runtime)
        .ok()
        .expect("no original ticket graph survives")
        .drain()
        .expect("original journal join");
}

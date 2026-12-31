//! Real Store and media fixtures used by both output-preparation test owners.
use std::{path::PathBuf, sync::Arc};

use plurx_core::{
    domain::MediaFile,
    store::{SqliteStore, Store},
    testfixtures,
};

pub struct CopyPreparationAuthority;

#[plurx_core::cluster::coordination::cluster_job_async_trait]
impl plurx_core::cluster::coordination::ClusterJobAuthority for CopyPreparationAuthority {
    async fn may_run_cluster_jobs(&self) -> bool {
        true
    }
}

pub fn fixture_file() -> MediaFile {
    media_file_at(testfixtures::source("clean-cra"), 12_000)
}

pub fn media_file_at(path: PathBuf, duration_ms: i64) -> MediaFile {
    let metadata = std::fs::metadata(&path).ok();
    let size = metadata.as_ref().map(|m| m.len() as i64).unwrap_or(1);
    let mtime = metadata
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|t| t.as_secs() as i64)
        .unwrap_or(1);
    MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path,
        size,
        mtime,
        duration_ms: Some(duration_ms),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main".into()),
        width: Some(640),
        height: Some(360),
        bit_depth: Some(8),
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(1_000_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

/// A queued copy preparation row for `target`, enqueued directly: the drain
/// and the claim filter never look past the row.
pub async fn d2_queue_copy_row(
    store: &Arc<dyn Store>,
    file: &MediaFile,
    target: &str,
    tag: &str,
) -> String {
    d2_queue_copy_row_sized(store, file, target, tag, file.size, 64 << 20).await
}

/// A queued copy row as a VOD start wrote it for a source of `source_size`
/// bytes, asking for `scratch_bytes`.
pub async fn d2_queue_copy_row_sized(
    store: &Arc<dyn Store>,
    file: &MediaFile,
    target: &str,
    tag: &str,
    source_size: i64,
    scratch_bytes: i64,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    d2_queue_copy_row_with_id(store, file, target, tag, source_size, scratch_bytes, id).await
}

/// [`d2_queue_copy_row_sized`] with a chosen job id, to fix scan order.
#[allow(clippy::too_many_arguments)]
pub async fn d2_queue_copy_row_with_id(
    store: &Arc<dyn Store>,
    file: &MediaFile,
    target: &str,
    tag: &str,
    source_size: i64,
    scratch_bytes: i64,
    id: String,
) -> String {
    use plurx_core::store::background_jobs::*;
    let intent = CopyOutputIntent {
        target_node_id: target.into(),
        audio_index: None,
        audio_offset_ms: 0,
        audio_claim: None,
        audio_delivery: plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None,
            downmix: None,
            reason: "no_audio".into(),
        },
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        hdr10_requested: false,
        grade: plurx_core::transcode::OutputGrade::Sdr,
        normalized_geometry: true,
        profile: None,
        width: 640,
        height: 360,
        video_identity: "a".repeat(64),
        pipeline_identity: "b".repeat(64),
    };
    let now = crate::media_sessions::unix_ms();
    let dedupe = format!("copy-{tag}");
    assert!(matches!(
        store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::CopyOutputPrepare {
                    copy_output_version: 1,
                    file_id: file.id,
                    source_generation: "g".repeat(16),
                    source_size,
                    source_mtime: file.mtime,
                    source_object_version: "g".repeat(16),
                    policy_generation: "copy:1".into(),
                    intent,
                    scratch_bytes,
                    candidate_catalog: None,
                    reason: "recent_demand".into(),
                },
                dedupe_key: dedupe.clone(),
                priority: 1,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "copy".into(),
                    request_id: dedupe,
                    request_digest: "c".repeat(64),
                    consumer_kind: "copy_output".into(),
                    consumer_ref: file.id.to_string(),
                    target_node_id: Some(target.into()),
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    id
}

/// A queued encoded preparation row for a source of `source_size` bytes,
/// asking for `scratch_bytes`.
pub async fn d2_queue_encoded_row_sized(
    store: &Arc<dyn Store>,
    file: &MediaFile,
    target: &str,
    tag: &str,
    source_size: i64,
    scratch_bytes: i64,
) -> String {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery};
    use plurx_core::store::background_jobs::*;
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::media_sessions::unix_ms();
    let dedupe = format!("encoded-{tag}");
    let intent = EncodedOutputIntent {
        target_node_id: target.into(),
        target_height: 360,
        requested_height: Some(360),
        copy_for_burn: None,
        audio_index: None,
        audio_offset_ms: 0,
        audio_claim: AudioClaim {
            muxed_copy: None,
            hls_truehd_sample_entry: None,
            decoders: vec!["aac".into()],
            sinks: vec![],
        },
        audio_delivery: AudioDelivery {
            action: AudioAction::None,
            downmix: None,
            source_index: None,
            reason: "no_audio".into(),
        },
        subtitle_burn: None,
        subtitle_digest: None,
        hdr10_requested: false,
        grade: plurx_core::transcode::OutputGrade::Sdr,
        normalized_geometry: false,
        profile: None,
        width: 640,
        height: 360,
        plan_digest: "a".repeat(64),
        executable_digest: "b".repeat(64),
        engine_digest: "c".repeat(64),
        candidate_id: None,
        candidate_digest: None,
    };
    assert!(matches!(
        store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::EncodedOutputPrepare {
                    encoded_output_version: 1,
                    file_id: file.id,
                    source_generation: "g".repeat(16),
                    source_size,
                    source_mtime: file.mtime,
                    source_object_version: "g".repeat(16),
                    policy_generation: "encoded:1".into(),
                    intent,
                    candidate_catalog: None,
                    scratch_bytes,
                    reason: "recent_demand".into(),
                },
                dedupe_key: dedupe.clone(),
                priority: 1,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "encoded".into(),
                    request_id: dedupe,
                    request_digest: "d".repeat(64),
                    consumer_kind: "encoded_output".into(),
                    consumer_ref: file.id.to_string(),
                    target_node_id: Some(target.into()),
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    id
}

pub async fn d2_store_with_file() -> (Arc<dyn Store>, MediaFile, tempfile::TempDir) {
    d2_store_with_source_len(None).await
}

/// [`d2_store_with_file`] with the source extended (sparsely) to `len`
/// bytes, for a title as large as a real remux without writing one.
pub async fn d2_store_with_source_len(
    len: Option<u64>,
) -> (Arc<dyn Store>, MediaFile, tempfile::TempDir) {
    let base = crate::test_tempdir().expect("d2");
    let path = base.path().join("source.mkv");
    std::fs::copy(fixture_file().path, &path).expect("owned source");
    if let Some(len) = len {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("owned source")
            .set_len(len)
            .expect("sparse source");
    }
    let file = media_file_at(path, 12_000);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "d2".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![base.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "d2".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: file.duration_ms,
        container: file.container.clone(),
        video_codec: file.video_codec.clone(),
        width: file.width,
        height: file.height,
        ..Default::default()
    };
    assert_eq!(
        store
            .upsert_file(
                item,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &probe
            )
            .await
            .expect("file"),
        file.id
    );
    (store, file, base)
}

pub async fn d2_job_state(
    store: &Arc<dyn Store>,
    id: &str,
) -> plurx_core::store::background_jobs::JobState {
    store
        .background_job(id)
        .await
        .expect("job")
        .expect("row")
        .state
}

/// Internal VOD fixtures shared by unit tests and the daemon's retained adapter.
pub(super) mod retained_support {
    use super::media_file_at;
    use crate::vodserve::*;
    use plurx_core::store::SqliteStore;

    pub(in crate::vodserve) fn local_serve(base: PathBuf, store: Arc<dyn Store>) -> Arc<VodServe> {
        let cache = base.join("cluster-index");
        VodServe::new_cluster(base, store, "test-local".into(), cache, None, None)
    }

    /// A `VodServe` with an empty store, for tests that drive internals
    /// directly against a hand-built rendition.
    pub(in crate::vodserve) fn bare_serve(base: &Path) -> Arc<VodServe> {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        local_serve(base.to_path_buf(), store)
    }

    /// A synthetic ~7 s-per-segment index, prodsched's own fixture shape.
    pub(in crate::vodserve) fn synthetic_index(fragments: usize) -> FragmentIndex {
        use plurx_core::fmp4::CutClass;
        use plurx_core::segplan::IndexRow;
        let mut rows = Vec::new();
        let mut dts = 0u64;
        for i in 0..fragments {
            let duration = if i % 2 == 0 { 28_016 } else { 28_032 };
            rows.push(IndexRow {
                dts,
                first_cto: None,
                duration,
                bytes: 100_000,
                video_bytes: 99_400,
                class: CutClass::CleanIdr,
            });
            dts += duration;
        }
        FragmentIndex::new(
            16_000,
            rows,
            "sha",
            SourceIdentity::new(1, 1, "fingerprint"),
        )
    }

    /// A rendition built by hand — no driver, no store, no producer — for
    /// tests that exercise one internal mechanism deterministically.
    pub(in crate::vodserve) async fn synthetic_rendition(base: &Path) -> Arc<Rendition> {
        let index = synthetic_index(240);
        let policy = CutPolicy::new(6, 2, 64 * 1024 * 1024, 15, 16_000);
        let ms = index_video_ms(&index);
        let plan = plurx_core::segplan::plan_copy(
            &index,
            &policy,
            &TrackDurations {
                video_ms: ms,
                audio_ms: ms,
                audio_bits_per_second: 256_000,
            },
        );
        let dir = RenditionDir::new(base.join("synthetic"));
        dir.create().await.expect("create rendition dir");
        let plan_len = plan.len();
        Arc::new(Rendition {
            ephemeral_processing: false,
            _processed_instance_allowance: None,
            key: "synthetic-rendition".to_string(),
            dir,
            recipe: Recipe {
                audio_excluded: false,
                dv_refit_gain: None,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file: media_file_at(PathBuf::from("unused.mkv"), ms),
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                source_object_version: None,
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: None,
            },
            source: None,
            playlist: plan.muxed_copy_playlist().into_bytes(),
            timescale: plan.timescale,
            seconds_per_segment: plan.duration_ticks() as f64
                / f64::from(plan.timescale)
                / plan.len() as f64,
            index: Some(index),
            policy,
            working_set_budget: 8 << 30,
            completed_cache_budget: 50 << 30,
            materialize_budget: Duration::from_secs(30),
            source_burst_secs: crate::transcode::HLS_BURST_SECS_DEFAULT,
            build_settings: None,
            manifest: Mutex::new(Manifest::new(plan.clone())),
            output_measurement: StdMutex::new(PublishedOutputMeasurement::default()),
            private_storage: None,
            copy_preparation: StdMutex::new(None),
            resume_preparation: StdMutex::new(None),
            preparation_epoch: AtomicU64::new(0),
            retained_offer: StdMutex::new(None),
            cancelled_preparation_epoch: AtomicU64::new(0),
            plan,
            identity: Mutex::new(IdentityState::default()),
            slot: Arc::new(ProducerSlot::new()),
            source_owners: SourceRenditionOwners::default(),
            retained_admission: crate::vodencode::RetainedEncodeAdmission::default(),
            readers: Mutex::new(ReaderTable::legacy()),
            publication_serial: AtomicU64::new(0),
            publication_versions: StdMutex::new(vec![None; plan_len]),
            marker_prewarm_dispatch: StdMutex::new(None),
            active_marker_prewarms: AtomicU32::new(0),
            marker_prewarm_generation: AtomicU64::new(0),
            failed: StdMutex::new(None),
            unplaced: StdMutex::new(HashMap::new()),
            landing_origin: tokio::sync::OnceCell::new(),
            copied_audio: tokio::sync::OnceCell::new(),
            copied_audio_evidence: std::sync::OnceLock::new(),
            capacity_hold: StdMutex::new(None),
            ahead_hold: AtomicBool::new(false),
            init_notify: Notify::new(),
            wake: Notify::new(),
            #[cfg(test)]
            hooks: Box::new(RenditionTestHooks::default()),
            #[cfg(not(test))]
            hooks: Box::new(NoopRenditionHooks),
            gen_epoch: AtomicU64::new(0),
            last_child_pid: AtomicU32::new(0),
            dormant_since: StdMutex::new(None),
            closed: AtomicBool::new(false),
            warned_admission: AtomicBool::new(false),
            permit_wait_logged: AtomicBool::new(false),
            space_hold_since: StdMutex::new(None),
            handoff: StdMutex::new(None),
            handoff_expiry_armed: AtomicBool::new(false),
            demand_since: StdMutex::new(DemandTable::legacy()),
            fragment_received: StdMutex::new(None),
            #[cfg(target_os = "linux")]
            finite_metadata_lease: None,
            #[cfg(target_os = "linux")]
            finite_client_lease: None,
            #[cfg(target_os = "linux")]
            processed_owner_release: std::sync::OnceLock::new(),
        })
    }
}

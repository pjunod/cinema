use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::AcqRel};

use plurx_core::store::{
    ClusterFragmentIndexStore as _, FragmentIndexStore, LibraryStore as _, MediaSessionStore as _,
    MediaStore as _, PlaybackTelemetryStore as _, RenditionPlanStore as _, SqliteStore,
    TimelineAnnotationStore as _,
};
use plurx_core::testfixtures;

use crate::fragindex::IndexOutcome;

/// 2026-12-28, Breaking Dawn Part 2: a FEL successor staged at 4810.806 s, the
/// start of its verified entry 2403, attached at 2402 and spent the switch
/// margin rendering an entry nobody needed.
#[test]
fn a_start_on_an_entry_boundary_names_that_entry() {
    let grid = plurx_core::transcode::VodFrameGrid::new(24_000, 1_001).expect("film cadence");
    let plan = grid.plan(6_911_071, 0);
    assert!(plan.entries.len() > 2_403);
    for entry in &plan.entries {
        let start_ms = ticks_to_ms(entry.start_ticks, plan.timescale);
        assert_eq!(
            entry_containing(&plan, start_ms as f64 / 1_000.0),
            entry.index,
            "a start at {start_ms} ms"
        );
        if start_ms > 0 {
            assert_eq!(
                vod_serve_delivery::preferred_playlist_start_ms(
                    start_ms as f64 / 1_000.0,
                    6_911_071
                ),
                Some(start_ms),
                "the playlist hint names the same entry"
            );
            assert_eq!(
                entry_containing(&plan, (start_ms - 1) as f64 / 1_000.0),
                entry.index - 1,
                "a start one millisecond earlier"
            );
        }
    }
}

#[tokio::test]
async fn fitted_status_uses_only_the_attached_digest_and_does_not_change_rendition_key() {
    let base = crate::test_tempdir().expect("refit status fixture");
    let rendition = synthetic_rendition(base.path()).await;
    let mut recipe = rendition.recipe.clone();
    let identity = crate::fragindex::identity_for(&recipe.file, recipe.video);
    let key = rendition_key(&recipe, &identity);
    let digest = [0x31; 32];
    recipe.dv_refit_gain = Some(crate::dv_refit_serving::PinnedRefitGain {
        digest,
        gain: Some(0.37),
    });
    assert_eq!(rendition_key(&recipe, &identity), key);
    assert!(recipe.fitted_refit_report().is_none());

    recipe.video = recipe.video.with_dolby_vision_conversion(true);
    let identity_report = recipe.refit_report().expect("actual To81 identity copy");
    assert_eq!(identity_report.state, "identity");
    assert!(identity_report.reason.is_some());
    recipe.video = recipe.video.with_dolby_vision_refit(Some(digest));
    let report = recipe
        .fitted_refit_report()
        .expect("matching attached table");
    assert_eq!(report.state, "fitted");
    assert_eq!(report.gain, Some(0.37));
    assert_eq!(report.reason, None);

    recipe.dv_refit_gain.as_mut().expect("fact").digest = [0x32; 32];
    assert!(recipe.fitted_refit_report().is_none());
}

struct CleanupObservingCommitter {
    rendition: Arc<Rendition>,
    session_id: String,
    started: AtomicBool,
    reader_detached: AtomicBool,
    attempts: Arc<AtomicUsize>,
    expires_at_unix_ms: i64,
}

#[derive(Default)]
struct RecordingPreparationAdmission {
    outcome: std::sync::Mutex<Option<crate::playback_control::PreparationControlOutcome>>,
}

impl crate::playback_control::PreparationSettlementAdmission for RecordingPreparationAdmission {
    fn accepted(&self, outcome: crate::playback_control::PreparationControlOutcome) {
        *self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(outcome);
    }
}

impl crate::playback_control::TerminalControlCommitter for CleanupObservingCommitter {
    fn start(
        &self,
        result: &crate::playback_control::LocalControlResult,
    ) -> crate::playback_control::TerminalCommitReceipt {
        self.started.store(true, Release);
        let detached = self
            .rendition
            .readers
            .try_lock()
            .ok()
            .is_some_and(|readers| !readers.contains_key(&self.session_id));
        self.reader_detached.store(detached, Release);
        let response = crate::playback_control::terminal_response_for_test(result);
        let attempts = Arc::clone(&self.attempts);
        crate::playback_control::TerminalCommitReceipt::retryable_until(
            self.expires_at_unix_ms,
            move |attempt| {
                let index = attempts.fetch_add(1, AcqRel);
                attempt.complete(if index == 0 {
                    Err(())
                } else {
                    Ok(response.clone())
                });
            },
        )
    }
}

#[tokio::test]
async fn maintenance_converges_beyond_one_bounded_encoded_generation_batch() {
    let base = crate::test_tempdir().expect("encoded generation cache");
    let copy = base.path().join("copy-rendition");
    let current = base.path().join("current-encoded");
    for path in [&copy, &current] {
        std::fs::create_dir_all(path).expect("rendition directory");
    }
    let current_process = crate::ffmpeg::encoded_process_identity();
    std::fs::write(
        current.join(ENCODED_PROCESS_NAME),
        format!("{current_process}\n"),
    )
    .expect("current marker");
    let stale_keys = (0..=ENCODED_RECONCILE_BATCH)
        .map(|index| format!("stale-encoded-{index:03}"))
        .collect::<Vec<_>>();
    for key in &stale_keys {
        let path = base.path().join(key);
        std::fs::create_dir_all(&path).expect("stale rendition directory");
        std::fs::write(path.join(ENCODED_PROCESS_NAME), "process-old\n").expect("stale marker");
    }

    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let index = synthetic_index(16);
    let duration_ms = index_video_ms(&index);
    let plan = plurx_core::segplan::plan_copy(
        &index,
        &shipped_policy(index.timescale),
        &TrackDurations {
            video_ms: duration_ms,
            audio_ms: duration_ms,
            audio_bits_per_second: 256_000,
        },
    );
    let identity = SourceIdentity::new(1, 1, "generation-plan");
    for key in stale_keys
        .iter()
        .map(String::as_str)
        .chain(["copy-rendition", "current-encoded"])
    {
        sqlite
            .put_rendition_plan(key, 7, &plan, &identity)
            .await
            .expect("store rendition plan");
    }
    let store: Arc<dyn Store> = sqlite.clone();
    let serve = local_serve(base.path().to_path_buf(), store);

    serve.maintain().await;
    assert_eq!(
        stale_keys
            .iter()
            .filter(|key| base.path().join(key).exists())
            .count(),
        1,
        "one later batch remains after the bounded first pass"
    );
    serve.maintain().await;
    assert!(stale_keys.iter().all(|key| !base.path().join(key).exists()));
    assert!(copy.exists(), "an unmarked copy rendition is preserved");
    assert!(
        current.exists(),
        "the current encoded generation is preserved"
    );
    for key in &stale_keys {
        assert!(sqlite
            .rendition_plan(key, &identity)
            .await
            .expect("read stale plan")
            .is_none());
    }
    for key in ["copy-rendition", "current-encoded"] {
        assert!(sqlite
            .rendition_plan(key, &identity)
            .await
            .expect("read preserved plan")
            .is_some());
    }
}

/// The conversion reaches the pipeline, and therefore the identity.
///
/// This is the join between "the plan review said convert" and everything
/// downstream: the generation, the playlist facts and the index pass all
/// read these options rather than carrying their own copy of the answer,
/// so the flag arriving here is what makes them agree — and the argv
/// fingerprint is what stops a converting session ever landing on the
/// unconverted stream's index.
#[test]
fn a_converting_session_gets_a_converting_pipeline_and_its_own_identity() {
    let mut file = fixture_file();
    file.hdr = Some("dolby_vision".into());
    file.dolby_vision.profile = Some(7);
    file.dolby_vision.level = Some(6);
    file.dolby_vision.bl_compat_id = Some(1);

    let converting = copy_video_pipeline(&file, None, true, true, true);
    assert!(converting.converts_dolby_vision());
    assert!(
        converting.preserves_dolby_vision(),
        "there is nothing to convert in a stream the filter removed"
    );

    let preserving = copy_video_pipeline(&file, None, true, true, false);
    assert!(!preserving.converts_dolby_vision());
    assert!(preserving.preserves_dolby_vision());

    let stripping = copy_video_pipeline(&file, None, true, false, false);
    assert!(!stripping.preserves_dolby_vision());

    // Three pipelines, three identities. Two of them sharing one would
    // hand a session a playlist whose cut points describe media it never
    // produces — the failure the whole third-identity design exists to
    // prevent.
    let fingerprints: std::collections::HashSet<_> = [converting, preserving, stripping]
        .into_iter()
        .map(|video| crate::fragindex::identity_for(&file, video).argv_fingerprint)
        .collect();
    assert_eq!(fingerprints.len(), 3, "{fingerprints:?}");
}

/// A shared artifact for the selected converting recipe is sufficient to
/// open copy VOD even when this node has no legacy file-keyed index.  This
/// reaches the same hydrate path used for a blob fetched from a peer; the
/// local cache is preinstalled only to keep transport/authentication out
/// of a recipe-identity regression.
#[tokio::test]
async fn requeue_through_the_no_holder_arm_after_converting_artifact_hydrates() {
    exercise_cluster_converting_artifact(false).await;
}

#[tokio::test]
async fn stale_portable_hevc_refusal_leaves_room_for_the_local_index() {
    exercise_cluster_converting_artifact(true).await;
}

async fn exercise_cluster_converting_artifact(stale_refusal: bool) {
    testfixtures::require_ffmpeg();
    let source_dir = crate::test_tempdir().expect("source dir");
    let source_path = source_dir.path().join("profile-seven.mkv");
    std::fs::write(&source_path, b"attested source bytes").expect("source");
    let metadata = std::fs::metadata(&source_path).expect("source metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;

    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = sqlite
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Shared index".to_owned(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = sqlite
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Profile seven".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = sqlite
        .upsert_file(
            item,
            &source_path.to_string_lossy(),
            metadata.len() as i64,
            mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: Some(12_000),
                container: Some("mkv".to_owned()),
                video_codec: Some("hevc".to_owned()),
                video_profile: Some("Main 10".to_owned()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(10),
                hdr: Some("dolby_vision".to_owned()),
                hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned()),
                dolby_vision: plurx_core::domain::DolbyVisionFacts {
                    profile: Some(7),
                    level: Some(6),
                    bl_compat_id: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = sqlite
        .get_file(file_id)
        .await
        .expect("read file")
        .expect("stored file");
    let video = copy_video_pipeline(&file, None, true, true, true);
    assert!(video.converts_dolby_vision());
    assert!(!video.retains_hevc_parameter_sets());

    let object_version = crate::fragment_index_cluster::inspect_copy_source(&file)
        .await
        .expect("source identity");
    let source_sha256 = "a".repeat(64);
    sqlite
        .record_fragment_index_source(&plurx_core::store::FragmentIndexSourceObservation {
            node_id: "node-a".to_owned(),
            file_id,
            object_version: object_version.clone(),
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256: source_sha256.clone(),
            observed_at_ms: 1,
        })
        .await
        .expect("source observation");

    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let pipeline_sha256 = crate::fragment_index_cluster::pipeline_digest(&file, &engine, video);
    let cache_key = plurx_core::store::cluster_fragment_index_key(
        file.id,
        file.size,
        file.mtime,
        &source_sha256,
        &pipeline_sha256,
    )
    .expect("cache key");
    let now = crate::fragment_index_cluster::unix_ms();
    let queued = plurx_core::store::NewClusterFragmentIndexJob {
        cache_key: cache_key.clone(),
        file_id,
        source_size: file.size,
        source_mtime: file.mtime,
        source_sha256: source_sha256.clone(),
        pipeline_sha256: pipeline_sha256.clone(),
        priority: "foreground".to_owned(),
        trigger: "foreground".to_owned(),
        target_node_id: "node-a".to_owned(),
        not_before_ms: now,
        created_at_ms: now,
    };
    assert!(sqlite
        .enqueue_cluster_fragment_index(&queued)
        .await
        .expect("enqueue"));
    let claimed = sqlite
        .fixture_claim_cluster_fragment_index("node-a", &[], now, now + 60_000)
        .await
        .expect("claim")
        .expect("claimed job");

    let record = plurx_core::fmp4::DolbyVisionRecord::new(8, 6, false, true, true, 1)
        .expect("converted record");
    let mut index = synthetic_index(3);
    index.promotion.dolby_vision = Some(record.clone());
    if stale_refusal {
        index.promotion.hevc_configuration = Some(plurx_core::hevc_configuration::Proof {
            revision: plurx_core::hevc_configuration::REVISION,
            source_node_id: "node-a".into(),
            source_object_version: crate::fragment_index_cluster::local_object_version(
                &object_version,
            )
            .to_owned(),
            source_sha256: Some(source_sha256.clone()),
            stream_index: 0,
            slices: 12,
            refusal: Some("source extradata lacks a complete decoder configuration".into()),
            parser: 0,
        });
    }
    let blob = plurx_core::store::encode_cluster_fragment_index_blob(
        &index,
        &source_sha256,
        &pipeline_sha256,
    )
    .expect("encode artifact");
    let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
        cache_key: cache_key.clone(),
        file_id,
        source_size: file.size,
        source_mtime: file.mtime,
        source_sha256,
        pipeline_sha256,
        blob_sha256: plurx_core::store::cluster_fragment_index_blob_sha256(&blob),
        bytes: blob.len() as i64,
        built_by_node_id: "node-a".to_owned(),
        built_at_ms: now + 1,
    };
    let location = plurx_core::store::ClusterFragmentIndexLocation {
        cache_key: cache_key.clone(),
        node_id: "node-a".to_owned(),
        bytes: artifact.bytes,
        verified_at_ms: now + 1,
        last_seen_at_ms: now + 1,
    };
    assert!(sqlite
        .fixture_complete_cluster_fragment_index(&claimed, &artifact, &location, now + 1)
        .await
        .expect("publish artifact"));
    let cache = crate::test_tempdir().expect("cluster index cache");
    crate::fragment_index_cluster::install_local_blob(cache.path(), &artifact, &blob)
        .await
        .expect("install cluster blob");
    assert!(sqlite
        .fragment_index(file.id, &crate::fragindex::identity_for(&file, video))
        .await
        .expect("read v1 index")
        .is_none());

    let base = crate::test_tempdir().expect("rendition root");
    let store: Arc<dyn Store> = sqlite.clone();
    let serve = VodServe::new_cluster(
        base.path().to_path_buf(),
        store,
        "node-a".to_owned(),
        cache.path().to_path_buf(),
        None,
        None,
    );
    // The cluster index is keyed by this process's engine; without the Dolby
    // Vision filter a start here would derive another key. An offer reads no
    // blob, so it cannot see a stale refusal inside one: not asserted.
    if !stale_refusal && crate::ffmpeg::has_dovi_rpu().await {
        let copy = crate::media_pool::CopyOffer {
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
            generated_hdr10plus: false,
            dv_refit_digest: None,
        };
        assert!(serve
            .copy_index_usable(&file, &copy)
            .await
            .expect("offer answer"));
    }
    let hydrated = serve
        .try_cluster_fragment_index(
            &file,
            video,
            None,
            super::shared::AttachmentPurpose::SelectedDetail,
            true,
        )
        .await
        .expect("selected converting artifact hydrates");
    if stale_refusal {
        assert!(
            hydrated.is_none(),
            "the verified path can use its local index"
        );
        let purpose = super::shared::AttachmentPurpose::SelectedDetail;
        assert!(serve
            .try_cluster_fragment_index_matching(
                &file,
                video,
                None,
                purpose,
                Some(&cache_key),
                true,
            )
            .await
            .expect("verify the issued v2 artifact")
            .is_none());
        assert!(serve
            .try_cluster_fragment_index_matching(
                &file,
                video,
                None,
                purpose,
                Some(&cache_key),
                false,
            )
            .await
            .expect("unverified recovery keeps the issued artifact")
            .is_some());
        return;
    }
    let (hydrated, hydrated_version, hydrated_key) = hydrated.expect("source is already attested");
    assert_eq!(hydrated_key, cache_key);
    assert_eq!(
        hydrated_version,
        crate::fragment_index_cluster::local_object_version(&object_version),
        "hydration returns the local fence identity, not the full-attestation memo key"
    );
    assert_eq!(hydrated.promotion.dolby_vision, Some(record));
    assert_eq!(hydrated.rows, index.rows);

    crate::fragment_index_cluster::remove_local_blob(cache.path(), &cache_key).await;
    let selected = serve
        .try_cluster_fragment_index(
            &file,
            video,
            None,
            super::shared::AttachmentPurpose::SelectedDetail,
            true,
        )
        .await
        .expect_err("speculation never rehydrates or repairs a missing blob");
    assert!(selected.contains("requires foreground hydration"));
    let unrepaired = sqlite
        .cluster_fragment_index_job(&cache_key, "node-a")
        .await
        .expect("read original job")
        .expect("published job");
    assert_eq!(unrepaired.state, "ready");
    let unavailable = serve
        .try_cluster_fragment_index(
            &file,
            video,
            None,
            super::shared::AttachmentPurpose::Playback,
            true,
        )
        .await
        .expect_err("a catalogue row without any verified holder is not playable");
    assert!(
        unavailable.contains("no verified holder could supply"),
        "{unavailable}"
    );
    let repair = sqlite
        .cluster_fragment_index_job(&cache_key, "node-a")
        .await
        .expect("read repair job")
        .expect("the no-holder arm retains a repair job");
    assert_eq!(repair.state, "queued");
    // The failed viewer request is no longer a live waiter. Its bounded
    // automatic repair must leave foreground capacity for active viewers.
    assert_eq!(repair.priority, "normal");
    assert_eq!(repair.trigger, "background");
}

include!("../../vodencode_tests.rs");

/// An Original start of a plain HEVC film from a display that reported no
/// peak: the common copy. Its offer must carry the question, and the answer
/// must follow the rules the start itself applies to this node's own index.
#[tokio::test]
async fn an_ordinary_copy_offer_answers_from_this_nodes_own_index() {
    use plurx_core::store::SettingsStore;

    let source_dir = crate::test_tempdir().expect("source directory");
    let source_path = source_dir.path().join("plain.mkv");
    std::fs::write(&source_path, b"a plain hevc source object").expect("source object");
    let metadata = std::fs::metadata(&source_path).expect("source metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = sqlite
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Own index".to_owned(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = sqlite
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Plain".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = sqlite
        .upsert_file(
            item,
            &source_path.to_string_lossy(),
            metadata.len() as i64,
            mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: Some(12_000),
                container: Some("mkv".to_owned()),
                video_codec: Some("hevc".to_owned()),
                width: Some(3840),
                height: Some(2160),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = sqlite
        .get_file(file_id)
        .await
        .expect("read file")
        .expect("stored file");

    let start = request("plain", 0.0);
    assert!(crate::hdr10plus_copy_serving::wants_generated(&start));
    let copy = crate::media_pool::CopyOffer::of(&start).expect("a copy start asks");
    let transcode = SessionRequest {
        kind: SessionKind::Transcode { height: 1080 },
        ..request("plain", 0.0)
    };
    assert!(crate::media_pool::CopyOffer::of(&transcode).is_none());

    let base = crate::test_tempdir().expect("base");
    let store: Arc<dyn Store> = sqlite.clone();
    let serve = VodServe::new_cluster(
        base.path().join("vod"),
        store,
        "node-a".to_owned(),
        base.path().join("indexes"),
        None,
        None,
    );
    let usable = || async {
        serve
            .copy_index_usable(&file, &copy)
            .await
            .expect("offer answer")
    };
    assert!(!usable().await, "there is no index yet");

    let video = copy_video_pipeline(
        &file,
        None,
        crate::ffmpeg::has_dovi_rpu().await,
        false,
        false,
    );
    let mut index = FragmentIndex::new(
        16_000,
        synthetic_index(3).rows,
        "sha",
        crate::fragindex::identity_for(&file, video),
    );
    sqlite
        .put_fragment_index(file.id, &index)
        .await
        .expect("unproven index");
    assert!(!usable().await, "a start refuses an HEVC index with no proof");

    let object = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .expect("source object");
    let proof = |node: &str| plurx_core::hevc_configuration::Proof {
        revision: plurx_core::hevc_configuration::REVISION,
        source_node_id: node.into(),
        source_object_version: object.clone(),
        source_sha256: None,
        stream_index: 0,
        slices: 12,
        refusal: None,
        parser: 0,
    };
    index.promotion.hevc_configuration = Some(proof("node-b"));
    sqlite
        .put_fragment_index(file.id, &index)
        .await
        .expect("another node's proof");
    assert!(!usable().await, "another node's proof is not this node's");
    sqlite
        .put_setting(plurx_core::store::keys::HEVC_UNVERIFIED_COPY, "true")
        .await
        .expect("setting");
    assert!(usable().await, "the setting lets a start use it anyway");
    sqlite
        .put_setting(plurx_core::store::keys::HEVC_UNVERIFIED_COPY, "false")
        .await
        .expect("setting");

    index.promotion.hevc_configuration = Some(proof("node-a"));
    sqlite
        .put_fragment_index(file.id, &index)
        .await
        .expect("proven index");
    assert!(usable().await);
    assert!(
        sqlite.analysis_requests(10).await.expect("requests").is_empty(),
        "asking queues nothing"
    );
}

fn request(playback_id: &str, start_seconds: f64) -> SessionRequest {
    SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 1,
        playback_id: playback_id.to_string(),
        request_id: None,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Copy {
            aac: true,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
        start_seconds,
        audio_index: None,
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    }
}

fn settings() -> VodSettings {
    VodSettings {
        working_set_bytes: 8 << 30,
        completed_cache_bytes: 50 << 30,
        block_budget: Duration::from_secs(30),
        materialize_budget: Duration::from_secs(30),
        blocked_get_cap: DEFAULT_GLOBAL_WAIT_CAP,
        hevc_unverified_copy: false,
        live_recovery: true,
        output_preparation: crate::vodserve::OutputPreparation::Off,
        output_budget_bytes: 50 << 30,
        source_burst_secs: crate::transcode::HLS_BURST_SECS_DEFAULT,
    }
}

#[test]
fn forced_generation_holder_repair_targets_the_resolved_artifact() {
    let logical_key = "a".repeat(64);
    let generation_key = "b".repeat(64);
    let repair = plurx_core::store::NewClusterFragmentIndexJob {
        cache_key: logical_key,
        file_id: 1,
        source_size: 10,
        source_mtime: 20,
        source_sha256: "c".repeat(64),
        pipeline_sha256: "d".repeat(64),
        priority: "foreground".to_owned(),
        trigger: "foreground".to_owned(),
        target_node_id: "node-a".to_owned(),
        not_before_ms: 30,
        created_at_ms: 30,
    };
    let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
        cache_key: generation_key.clone(),
        file_id: 1,
        source_size: 10,
        source_mtime: 20,
        source_sha256: repair.source_sha256.clone(),
        pipeline_sha256: repair.pipeline_sha256.clone(),
        blob_sha256: "e".repeat(64),
        bytes: 40,
        built_by_node_id: "node-a".to_owned(),
        built_at_ms: 30,
    };

    let resolved = repair_job_for_artifact(repair, &artifact);

    assert_eq!(resolved.cache_key, generation_key);
    assert_eq!(resolved.source_sha256, artifact.source_sha256);
    assert_eq!(resolved.pipeline_sha256, artifact.pipeline_sha256);
}

/// A store holding the fixture's real fragment index, built by the real
/// index pipe — the whole attach sequence starts from what a scan would
/// have persisted.
async fn store_with_index(file: &MediaFile) -> (Arc<dyn Store>, FragmentIndex) {
    testfixtures::require_ffmpeg();
    let have_dovi = crate::ffmpeg::has_dovi_rpu().await;
    let runtime = crate::test_tempdir().expect("runtime cache dir");
    let outcome = crate::fragindex::build(
        file,
        CopyVideoOptions::new(have_dovi, false),
        runtime.path(),
        Duration::from_secs(120),
    )
    .await;
    let IndexOutcome::Built(mut index) = outcome else {
        panic!("the fixture must index: {outcome:?}");
    };
    if let Some(proof) = index.promotion.hevc_configuration.as_mut() {
        proof.source_node_id = "test-local".into();
    }
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_fragment_index(file.id, &index)
        .await
        .expect("store the index");
    (Arc::new(store) as Arc<dyn Store>, *index)
}

/// [`local_serve`] owning the node resource runtime a production `VodServe`
/// is built with, and the global playback budget the daemon registers over
/// its renditions. Finite VOD on Linux builds every rendition through the
/// runtime and reserves its quota from the budget; keep the returned fixture
/// alive for as long as the serve is used.
async fn local_serve_with_runtime(
    base: PathBuf,
    store: Arc<dyn Store>,
) -> (Arc<VodServe>, Option<crate::test_runtime::RealRuntime>) {
    let runtime = crate::test_runtime::for_finite_serving().await;
    let cache = base.join("cluster-index");
    let runtime_cache = cache.parent().unwrap_or(cache.as_path()).to_owned();
    let serve = VodServe::new_cluster_with_runtime(
        base.clone(),
        runtime_cache,
        Arc::clone(&store),
        "test-local".into(),
        cache,
        None,
        None,
        runtime
            .as_ref()
            .map(crate::test_runtime::RealRuntime::handle),
    );
    if let Some(runtime) = &runtime {
        serve.register_playback_cache(&runtime.playback_budget(store, vec![base]));
    }
    (serve, runtime)
}

#[tokio::test]
async fn hevc_vod_checks_proof_before_reusing_a_cached_rendition() {
    let file = fixture_file();
    let (store, mut index) = store_with_index(&file).await;
    let base = crate::test_tempdir().expect("HEVC regression fixture");
    let serve = local_serve(base.path().to_path_buf(), Arc::clone(&store));
    create(&serve, &file, "verified", "verified-play", &settings()).await;
    let good = index
        .promotion
        .hevc_configuration
        .clone()
        .expect("real trace proof");
    for (name, proof, expected) in [
        ("missing", None, "hevc_configuration_unverified"),
        (
            "peer",
            Some(plurx_core::hevc_configuration::Proof {
                source_node_id: "another-node".into(),
                ..good.clone()
            }),
            "hevc_configuration_unverified",
        ),
        // A refusal stored by the reader before the glued-line and
        // promoting-copy fixes is not a fact about the source: the title is
        // analysed again, never refused outright on it.
        (
            "stale refusal",
            Some(plurx_core::hevc_configuration::Proof {
                refusal: Some("HEVC parameter sets change; immutable copy is unsafe".into()),
                parser: 0,
                ..good.clone()
            }),
            "hevc_configuration_unverified",
        ),
        (
            "varying",
            Some(plurx_core::hevc_configuration::Proof {
                refusal: Some("changed PPS".into()),
                parser: plurx_core::hevc_configuration::PARSER,
                ..good
            }),
            "hevc_configuration_unsupported",
        ),
    ] {
        index.promotion.hevc_configuration = proof;
        store
            .put_fragment_index(file.id, &index)
            .await
            .expect("HEVC regression fixture");
        let error = serve
            .try_create(
                &request(name, 0.0),
                &file,
                &settings(),
                VodAttribution {
                    user_name: "user",
                    item_title: "fixture",
                    supersession_user: "user",
                },
                name.into(),
            )
            .await
            .expect_err("bad proof must refuse even with an existing rendition");
        assert_eq!(
            crate::transcode::vod_refusal(&error)
                .expect("HEVC regression fixture")
                .0,
            expected
        );
        assert!(!serve.owns(name).await);
    }
    serve.end("verified", Terminal::Deleted).await;
}

async fn serve_on(base: &Path) -> (Arc<VodServe>, MediaFile) {
    serve_on_file(base, fixture_file()).await
}

async fn serve_on_file(base: &Path, file: MediaFile) -> (Arc<VodServe>, MediaFile) {
    let (store, _) = store_with_index(&file).await;
    (local_serve(base.to_path_buf(), store), file)
}

/// [`bare_serve`] with its node resource runtime; see [`local_serve_with_runtime`].
pub(super) async fn bare_serve_with_runtime(
    base: &Path,
) -> (Arc<VodServe>, Option<crate::test_runtime::RealRuntime>) {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    local_serve_with_runtime(base.to_path_buf(), store).await
}

async fn activate_control_route(store: &SqliteStore, session_id: &str, generation: &str) {
    activate_control_route_with_recipe(store, session_id, generation, "node-a", "{}").await;
}

/// A route whose durable recipe is the worker envelope a real start
/// records, for paths (continuous family binding) that read it back.
async fn activate_control_route_with_recipe(
    store: &SqliteStore,
    session_id: &str,
    generation: &str,
    owner_node_id: &str,
    recipe_json: &str,
) {
    let now_ms = crate::media_sessions::unix_ms();
    let fingerprint = "a".repeat(64);
    let playback_id = format!("vod-control-{session_id}");
    store
        .claim_media_session_request(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            &fingerprint,
            &playback_id,
            generation,
            now_ms,
            now_ms + 60_000,
        )
        .await
        .expect("claim route");
    assert!(store
        .assign_media_session_request_owner(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            generation,
            owner_node_id,
            now_ms,
        )
        .await
        .expect("assign route owner"));
    let activation = plurx_core::domain::MediaSessionActivation {
        recovery_epoch: String::new(),
        expected_desired_revision: None,
        incarnation_id: generation.to_owned(),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id,
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: Some(generation.to_owned()),
        request_fingerprint: fingerprint,
        owner_node_id: owner_node_id.to_owned(),
        recipe_json: recipe_json.to_owned(),
        response_json: "{}".to_owned(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms,
        // A serving node renews this lease; no fixture does. It has to outlive
        // the whole test, or its later durable writes are refused as unowned.
        lease_expires_at_ms: now_ms + 900_000,
    };
    store
        .activate_media_session(&activation)
        .await
        .expect("activate route")
        .expect("route accepted");
    store
        .settle_media_session_activation(
            &activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            now_ms,
        )
        .await
        .expect("confirm route")
        .expect("route confirmed");
    store
        .publish_media_session_activation(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            generation,
            now_ms,
        )
        .await
        .expect("publish route")
        .expect("route published");
}

async fn activate_ended_route(store: &SqliteStore, session_id: &str, generation: &str) {
    activate_control_route(store, session_id, generation).await;
    let ended = store
        .end_media_session(session_id, "deleted", crate::media_sessions::unix_ms())
        .await
        .expect("end durable VOD route")
        .expect("durable VOD route exists");
    assert_eq!(ended.state, "ended");
    assert_eq!(ended.incarnation_id, generation);
}

async fn insert_control_session(
    serve: &VodServe,
    session_id: &str,
    rendition: Arc<Rendition>,
    touched: Instant,
) {
    rendition.attach_reader(session_id, 0).await;
    let rendition_key = rendition.key.clone();
    let file = Arc::new(rendition.recipe.file.clone());
    serve.shared.sessions.lock().await.insert(
        session_id.to_owned(),
        Session {
            original_subtitle_catalog: true,
            adopted_reader: None,
            requested_audio_index: None,
            speaker_atmos_source: None,
            vod_copy_layout: None,
            encoded_projection: None,
            children: Vec::new(),
            parked_children: Vec::new(),
            #[cfg(target_os = "linux")]
            succession: None,
            root_admission: None,
            processed_reuse_scope: None,
            processed_reuse_seed: None,
            preferred_start_ms: None,
            passive_grant: None,
            rendition: Some(rendition),
            retained_output: None,
            rendition_key,
            client: None,
            file,
            playback_id: "vod-control".into(),
            user_name: "paul".into(),
            item_title: "Fixture".into(),
            started_unix: 1,
            target_height: 360,
            kind: request("vod-control", 0.0).kind,
            supersession_user: "[\"user_id\",1]".into(),
            block_budget: Duration::from_secs(8),
            lifecycle: serve.shared.session_lifecycle(session_id),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(touched),
            delivery: Arc::new(crate::meter::Meter::new()),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations: Vec::new(),
            control_observed_at: None,
            placed_by: std::sync::OnceLock::new(),
            last_control_snapshot: None,
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            #[cfg(target_os = "linux")]
            finite_session_slot: None,
            #[cfg(target_os = "linux")]
            finite_control_slot: None,
            terminal_cleanup: None,
            tombstone: None,
        },
    );
}

#[tokio::test]
async fn continuous_private_readers_share_source_from_exact_parent_control() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let root = synthetic_rendition(base.path()).await;
    let video = synthetic_rendition(base.path()).await;
    let audio = synthetic_rendition(base.path()).await;
    let companion = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, "parent", Arc::clone(&root), Instant::now()).await;
    let children = [
        ("video-reader", Arc::clone(&video), false),
        ("audio-reader", Arc::clone(&audio), false),
        ("companion-reader", Arc::clone(&companion), true),
    ];
    for (id, rendition, _) in &children {
        rendition.attach_reader(id, 0).await;
    }
    {
        let mut sessions = serve.shared.sessions.lock().await;
        let parent = sessions.get_mut("parent").expect("parent");
        parent.control_observed_at = Some(Instant::now());
        parent.last_control_snapshot = Some(
            crate::playback_control::PlaybackDemandSnapshot::test_default(
                crate::playback_control::ClientPlatform::Apple,
            ),
        );
        for (id, rendition, companion_bootstrap) in &children {
            parent.children.push(ParentMediaReader {
                versioned_family: true,
                companion_bootstrap: *companion_bootstrap,
                controlled: true,
                candidate_id: None,
                reader_id: (*id).into(),
                rendition: Arc::clone(rendition),
                _reservation: None,
            });
        }
        for (id, rendition, _) in &children {
            let owner = driver::source_control_session(&sessions, rendition, id)
                .expect("private reader resolves its parent");
            assert!(owner.last_control_snapshot.is_some());
            assert!(Arc::ptr_eq(
                &owner.incarnation,
                &sessions["parent"].incarnation
            ));
        }
        assert!(driver::source_control_session(&sessions, &root, "parent").is_some());
    }
    serve.shared.sessions.lock().await.remove("parent");
    let replacement = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, "parent", Arc::clone(&replacement), Instant::now()).await;
    let sessions = serve.shared.sessions.lock().await;
    for (id, rendition, _) in &children {
        assert!(
            driver::source_control_session(&sessions, rendition, id).is_none(),
            "old private reader cannot inherit same-ID replacement control"
        );
    }
    assert!(driver::source_control_session(&sessions, &root, "parent").is_none());
}

#[tokio::test]
async fn companion_source_purpose_follows_selected_and_optional_generations() {
    let base = crate::test_tempdir().expect("base");
    let rendition = synthetic_rendition(base.path()).await;
    let mut companion = Reader::with_priority(0, crate::admission::Priority::Speculative);
    companion.companion_bootstrap = true;
    rendition
        .readers
        .lock()
        .await
        .insert("companion".into(), companion);
    assert!(driver::source_readers_are_optional(&rendition).await);
    rendition
        .readers
        .lock()
        .await
        .get_mut("companion")
        .expect("reader")
        .admission_priority = crate::admission::Priority::Live;
    assert!(
        !driver::source_readers_are_optional(&rendition).await,
        "accepted selection makes every subsequent generation required"
    );
    rendition
        .readers
        .lock()
        .await
        .get_mut("companion")
        .expect("reader")
        .admission_priority = crate::admission::Priority::Speculative;
    assert!(
        driver::source_readers_are_optional(&rendition).await,
        "supersession restores optional service on the same rendition"
    );
    rendition
        .readers
        .lock()
        .await
        .insert("other-selected".into(), Reader::new(0));
    assert!(
        !driver::source_readers_are_optional(&rendition).await,
        "a second actual required reader keeps the shared producer required"
    );
}

async fn insert_finished_terminal_session(
    serve: &VodServe,
    session_id: &str,
    rendition: Arc<Rendition>,
) {
    let cleanup = Arc::new(TerminalCleanup::new());
    cleanup.complete();
    insert_terminal_session(serve, session_id, rendition, cleanup).await;
}

async fn insert_terminal_session(
    serve: &VodServe,
    session_id: &str,
    rendition: Arc<Rendition>,
    cleanup: Arc<TerminalCleanup>,
) {
    let rendition_key = rendition.key.clone();
    let file = Arc::new(rendition.recipe.file.clone());
    serve.shared.sessions.lock().await.insert(
        session_id.to_owned(),
        Session {
            original_subtitle_catalog: true,
            adopted_reader: None,
            requested_audio_index: None,
            speaker_atmos_source: None,
            vod_copy_layout: None,
            encoded_projection: None,
            children: Vec::new(),
            parked_children: Vec::new(),
            #[cfg(target_os = "linux")]
            succession: None,
            root_admission: None,
            processed_reuse_scope: None,
            processed_reuse_seed: None,
            preferred_start_ms: None,
            passive_grant: None,
            rendition: None,
            retained_output: None,
            rendition_key,
            client: None,
            file,
            playback_id: "vod-terminal".into(),
            user_name: "paul".into(),
            item_title: "Fixture".into(),
            started_unix: 1,
            target_height: 360,
            kind: request("vod-terminal", 0.0).kind,
            supersession_user: "[\"user_id\",1]".into(),
            block_budget: Duration::from_secs(8),
            lifecycle: serve.shared.session_lifecycle(session_id),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(Instant::now()),
            delivery: Arc::new(crate::meter::Meter::new()),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations: Vec::new(),
            control_observed_at: None,
            placed_by: std::sync::OnceLock::new(),
            last_control_snapshot: None,
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            #[cfg(target_os = "linux")]
            finite_session_slot: None,
            #[cfg(target_os = "linux")]
            finite_control_slot: None,
            terminal_cleanup: Some(cleanup),
            tombstone: Some(Terminal::Deleted),
        },
    );
}

#[tokio::test]
async fn stored_marker_prewarm_is_subordinate_and_hits_only_its_own_production() {
    use plurx_core::segplan::{AnnotationProvenance, TimelineAnnotation, TimelineAnnotationSet};

    let base = crate::test_tempdir().expect("base");
    let rendition = synthetic_rendition(base.path()).await;
    let file = &rendition.recipe.file;
    let duration_ms = file.duration_ms.expect("synthetic duration");
    assert!(
        duration_ms > 400_000,
        "fixture must contain the credits marker"
    );
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "Markers".to_owned(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Marker fixture".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let stored_file_id = store
        .upsert_file(
            item,
            &file.path.to_string_lossy(),
            file.size,
            file.mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: Some(duration_ms),
                ..plurx_core::domain::ProbeResult::default()
            },
        )
        .await
        .expect("file");
    assert_eq!(stored_file_id, file.id);
    let annotations = TimelineAnnotationSet {
        source_identity: crate::chapter_markers::annotation_source_identity(file),
        generation_id: uuid::Uuid::new_v4().to_string(),
        version: 1,
        annotations: vec![TimelineAnnotation {
            kind: AnnotationKind::Credits,
            start_ticks: 200_000,
            end_ticks: 400_000,
            timescale: 1_000,
            start_ms: 200_000,
            end_ms: 400_000,
            provenance: AnnotationProvenance::Authored,
            confidence_millis: 1_000,
            detector_version: "stored-marker-fixture".to_owned(),
            manual_override_revision: None,
        }],
    };
    store
        .put_timeline_annotation_set(file.id, duration_ms, &annotations)
        .await
        .expect("store exact marker");
    let destinations = stored_marker_destinations(
        store.as_ref(),
        file,
        &rendition.plan,
        rendition.seconds_per_segment,
    )
    .await;
    assert_eq!(destinations.len(), 1);
    let destination = destinations[0];
    assert_eq!(destination.end_ms, 400_000);
    assert!(destination.eligible);

    let frontier = entry_containing(&rendition.plan, 150.0);
    assert!(destination.target_entry > frontier);
    rendition.attach_reader("prewarmed", frontier).await;
    let ledger = rendition.readers.lock().await["prewarmed"]
        .marker_prewarm
        .clone();
    let mut rendering = crate::playback_control::PlaybackDemandSnapshot::test_default(
        crate::playback_control::ClientPlatform::Web,
    );
    rendering.position_ms = 150_000;
    rendering.buffered_from_ms = Some(145_000);
    rendering.buffered_through_ms = 170_000;
    assert!(
        apply_marker_prewarm_control(&rendition, "prewarmed", 7, &rendering, &destinations,)
            .await
            .is_none()
    );
    assert_eq!(
        ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records
            .len(),
        1,
        "the approaching stored marker registers one bounded request"
    );

    let ledgers = vec![Arc::clone(&ledger)];
    let mut manifest = rendition.manifest.lock().await;
    let empty_position = Position {
        produced_through: None,
        positioned_at: None,
        seconds_per_segment: rendition.seconds_per_segment,
        ahead_held: false,
        permit_wanted: false,
        working_set: WorkingSet::default(),
    };
    assert_eq!(
        decide(&manifest, &[Demand::idle_at(frontier)], empty_position, &[]),
        Action::Reposition { to: frontier },
        "the foreground fixture itself starts at the playhead window"
    );
    let foreground = decide_with_marker_prewarm(
        &manifest,
        &[Demand::idle_at(frontier)],
        empty_position,
        &[],
        &ledgers,
    );
    assert_eq!(
        foreground.action,
        Action::Reposition { to: frontier },
        "ordinary playhead fill wins before speculative work"
    );
    assert!(foreground.owners.is_empty());
    assert!(
        !ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records[0]
            .active
    );

    let horizon =
        ((f64::from(AHEAD_HORIZON_SECONDS) / rendition.seconds_per_segment).ceil() as u32).max(1);
    let foreground_end = frontier.saturating_add(horizon);
    assert!(foreground_end < destination.target_entry);
    for entry in 0..=foreground_end {
        assert!(manifest.materialize(entry, 1_000, i64::from(entry)));
    }
    let filled_position = Position {
        produced_through: Some(foreground_end),
        positioned_at: Some(0),
        seconds_per_segment: rendition.seconds_per_segment,
        ahead_held: false,
        permit_wanted: false,
        working_set: WorkingSet {
            used_bytes: 2,
            budget_bytes: 1,
            held: false,
        },
    };
    let pressured = decide_with_marker_prewarm(
        &manifest,
        &[Demand::idle_at(frontier)],
        filled_position,
        &[],
        &ledgers,
    );
    assert!(matches!(
        pressured.action,
        Action::Suspend {
            reason: crate::prodsched::Hold::Ahead { .. },
            ..
        }
    ));
    assert!(pressured.owners.is_empty());
    assert!(
        !ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records[0]
            .active,
        "prewarm never makes room under pressure"
    );

    let unpressured = Position {
        working_set: WorkingSet::default(),
        ..filled_position
    };
    let prewarm = decide_with_marker_prewarm(
        &manifest,
        &[Demand::idle_at(frontier)],
        unpressured,
        &[],
        &ledgers,
    );
    assert_eq!(
        prewarm.action,
        Action::Produce {
            next: foreground_end + 1
        },
        "the same bounded scheduler advances toward the target only after foreground is full"
    );
    assert_eq!(prewarm.owners.len(), 1);
    let producer = Producer::Running {
        produced_through: Some(foreground_end),
        positioned_at: 0,
    };
    update_marker_prewarm_dispatch(
        &rendition,
        producer,
        next_step(producer, prewarm.action),
        &prewarm,
    );
    let mut prewarm_publication = None;
    for entry in destination.target_entry..=destination.window_end_entry {
        assert!(manifest.materialize(entry, 1_000, i64::from(entry)));
        let publication =
            credit_marker_prewarm_publication(&rendition, rendition.gen_epoch.load(Relaxed), entry)
                .await;
        if entry == destination.target_entry {
            prewarm_publication = Some(publication);
        }
    }
    let prewarm_publication = prewarm_publication.expect("target publication");
    let completed = decide_with_marker_prewarm(
        &manifest,
        &[Demand::idle_at(frontier)],
        unpressured,
        &[],
        &ledgers,
    );
    assert!(
        completed.owners.is_empty(),
        "a complete prewarm window stops scheduling but remains correlatable"
    );
    let pending = {
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
    };
    assert!(
        pending.matched,
        "the marker beacon binds the unique approach request"
    );
    assert!(
        pending.outcome.is_none(),
        "the approach position is not a landing"
    );
    drop(manifest);

    let mut seeking = rendering.clone();
    seeking.position_ms = destination.end_ms;
    seeking.buffered_from_ms = Some(destination.end_ms);
    seeking.buffered_through_ms = destination.end_ms;
    seeking.render_state = crate::playback_control::RenderState::Seeking;
    seeking.seek_target_ms = Some(destination.end_ms);
    assert!(
        apply_marker_prewarm_control(&rendition, "prewarmed", 9, &seeking, &destinations,)
            .await
            .is_none(),
        "an arbitrary exact-target seek is not a marker skip"
    );

    let mut landed = rendering.clone();
    landed.position_ms = destination.end_ms;
    landed.buffered_from_ms = Some(destination.end_ms);
    landed.buffered_through_ms = destination.end_ms;
    let hit = apply_marker_prewarm_control(&rendition, "prewarmed", 10, &landed, &destinations)
        .await
        .expect("the first settled post-seek snapshot emits the result");
    assert!(hit.hit);
    assert_eq!(hit.requested_sequence, Some(7));
    assert!(hit
        .produced_range
        .is_some_and(|range| (range.first..=range.last).contains(&destination.target_entry)));
    let serve = local_serve(
        base.path().join("marker-telemetry"),
        Arc::clone(&store) as Arc<dyn Store>,
    );
    serve.emit_marker_prewarm(
        "prewarmed",
        file.id,
        SessionKind::Copy {
            aac: true,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
        hit,
    );
    let expected_session = session_log_id("prewarmed");
    let mut emitted = None;
    for _ in 0..3_000 {
        let events = store
            .playback_events(&plurx_core::domain::PlaybackEventQuery {
                event: Some("marker_prewarm".to_owned()),
                limit: 10,
                ..plurx_core::domain::PlaybackEventQuery::default()
            })
            .await
            .expect("read marker telemetry");
        emitted = events
            .into_iter()
            .find(|event| event.session_id.as_deref() == Some(expected_session.as_str()));
        if emitted.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let emitted = emitted.expect("server marker prewarm telemetry persisted");
    assert_eq!(emitted.detail.as_deref(), Some("hit"));
    let emitted_extra: serde_json::Value =
        serde_json::from_str(emitted.extra.as_deref().expect("prewarm proof"))
            .expect("valid prewarm proof JSON");
    assert_eq!(
        emitted_extra["destination_entry"].as_u64(),
        Some(u64::from(destination.target_entry))
    );
    assert_eq!(
        emitted_extra["produced_range"]["first_entry"].as_u64(),
        Some(u64::from(destination.target_entry))
    );
    let ratio = crate::telemetry::prometheus()
        .lines()
        .find_map(|line| {
            line.strip_prefix("plurx_playback_marker_prewarm_hit_ratio ")
                .and_then(|value| value.parse::<f64>().ok())
        })
        .expect("marker prewarm ratio");
    assert!(ratio > 0.0, "a proven server hit moves the ratio off zero");
    let duplicate = {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
    };
    assert!(duplicate.matched);
    assert!(duplicate.outcome.is_none(), "one skip emits only once");

    let mut inside_marker = rendering.clone();
    inside_marker.position_ms = 250_000;

    // The rendition now contains the landing segment, but it was produced
    // for another playback. This is the rejected ordinary-buffer
    // definition made adversarial: the second playback must still miss.
    rendition.attach_reader("ordinary-buffer", frontier).await;
    apply_marker_prewarm_control(&rendition, "ordinary-buffer", 1, &rendering, &destinations).await;
    apply_marker_prewarm_control(
        &rendition,
        "ordinary-buffer",
        2,
        &inside_marker,
        &destinations,
    )
    .await;
    let ordinary_ledger = rendition.readers.lock().await["ordinary-buffer"]
        .marker_prewarm
        .clone();
    let miss = {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ledger = ordinary_ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let beacon = ledger.note_client_skip(&manifest, &publications);
        assert!(beacon.matched);
        assert!(beacon.outcome.is_none());
        ledger
            .settle_pending_at(destination.target_entry, &manifest, &publications)
            .expect("a later landing emits the uncredited miss")
    };
    assert!(!miss.hit);
    assert_eq!(miss.produced_range, None);
    let duplicate_inside = {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ordinary_ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
    };
    assert!(duplicate_inside.matched);
    assert!(
        duplicate_inside.outcome.is_none(),
        "an inside-marker arm is consumed and cannot emit twice"
    );

    // Old credit cannot attach to a new ordinary publication of the same
    // entry after eviction.
    apply_marker_prewarm_control(&rendition, "prewarmed", 11, &inside_marker, &destinations).await;
    let mut manifest = rendition.manifest.lock().await;
    assert!(manifest.evict(destination.target_entry));
    assert!(manifest.materialize(destination.target_entry, 2_000, 2));
    rendition.active_marker_prewarms.store(0, Release);
    let ordinary_publication = credit_marker_prewarm_publication(
        &rendition,
        rendition.gen_epoch.load(Relaxed),
        destination.target_entry,
    )
    .await;
    assert_ne!(ordinary_publication, prewarm_publication);
    let rematerialized = {
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ledger = ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let beacon = ledger.note_client_skip(&manifest, &publications);
        assert!(beacon.matched);
        assert!(beacon.outcome.is_none());
        ledger
            .settle_pending_at(destination.target_entry, &manifest, &publications)
            .expect("the repeated explicit skip settles")
    };
    assert!(!rematerialized.hit, "ordinary regeneration is not prewarm");
    drop(manifest);

    // A disabled playback never receives another reader's shared
    // prewarm attribution.
    let mut manifest = rendition.manifest.lock().await;
    assert!(manifest.evict(destination.target_entry));
    drop(manifest);
    apply_marker_prewarm_control(&rendition, "prewarmed", 12, &rendering, &destinations).await;
    let mut held = rendering.clone();
    held.demand = crate::playback_control::PlaybackDemand::Hold;
    apply_marker_prewarm_control(&rendition, "prewarmed", 13, &held, &destinations).await;
    rendition.attach_reader("enabled", frontier).await;
    apply_marker_prewarm_control(&rendition, "enabled", 1, &rendering, &destinations).await;
    let enabled_ledger = rendition.readers.lock().await["enabled"]
        .marker_prewarm
        .clone();
    let mut manifest = rendition.manifest.lock().await;
    let enabled = decide_with_marker_prewarm(
        &manifest,
        &[Demand::idle_at(frontier)],
        unpressured,
        &[],
        &[Arc::clone(&ledger), Arc::clone(&enabled_ledger)],
    );
    assert_eq!(enabled.owners.len(), 1);
    assert!(!ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .records
        .iter()
        .any(|record| record.active));
    assert!(enabled_ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .records
        .iter()
        .any(|record| record.active));
    update_marker_prewarm_dispatch(
        &rendition,
        producer,
        next_step(producer, enabled.action),
        &enabled,
    );
    assert!(manifest.materialize(destination.target_entry, 3_000, 3));
    let shared_publication = credit_marker_prewarm_publication(
        &rendition,
        rendition.gen_epoch.load(Relaxed),
        destination.target_entry,
    )
    .await;
    let publications = rendition
        .publication_versions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(
        publications[destination.target_entry as usize],
        Some(shared_publication)
    );
    assert!(enabled_ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .records
        .iter()
        .any(|record| record
            .credited_publication(destination.target_entry, Some(shared_publication))));
    assert!(!ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .records
        .iter()
        .any(|record| record
            .credited_publication(destination.target_entry, Some(shared_publication))));
}

#[tokio::test]
async fn marker_prewarm_skip_time_and_request_identity_are_immutable() {
    let base = crate::test_tempdir().expect("base");
    let rendition = synthetic_rendition(base.path()).await;
    let target_entry = entry_containing(&rendition.plan, 200.0);
    let destination = MarkerDestination {
        kind: AnnotationKind::Intro,
        start_ms: 100_000,
        end_ms: 200_000,
        target_entry,
        window_end_entry: target_entry.saturating_add(1),
        eligible: true,
    };
    let frontier = entry_containing(&rendition.plan, 50.0);
    let mut approach = crate::playback_control::PlaybackDemandSnapshot::test_default(
        crate::playback_control::ClientPlatform::Web,
    );
    approach.position_ms = 50_000;
    approach.buffered_from_ms = Some(45_000);
    approach.buffered_through_ms = 65_000;
    rendition.attach_reader("race", frontier).await;
    apply_marker_prewarm_control(&rendition, "race", 1, &approach, &[destination]).await;
    let ledger = rendition.readers.lock().await["race"]
        .marker_prewarm
        .clone();

    let manifest = rendition.manifest.lock().await;
    let candidate = ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .candidate(&manifest)
        .expect("approach candidate");
    let owners = ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .activate(candidate)
        .into_iter()
        .map(|record_nonce| MarkerPrewarmOwner {
            ledger: Arc::clone(&ledger),
            record_nonce,
        })
        .collect::<Vec<_>>();
    let decision = MarkerPrewarmDecision {
        action: Action::Reposition { to: target_entry },
        candidate: Some(candidate),
        owners,
    };
    let producer = Producer::Running {
        produced_through: None,
        positioned_at: target_entry,
    };
    update_marker_prewarm_dispatch(
        &rendition,
        producer,
        next_step(producer, decision.action),
        &decision,
    );
    let before_publication = {
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
    };
    assert!(before_publication.matched);
    assert!(before_publication.outcome.is_none());
    drop(manifest);

    let mut manifest = rendition.manifest.lock().await;
    assert!(manifest.materialize(target_entry, 1_000, 1));
    credit_marker_prewarm_publication(&rendition, rendition.gen_epoch.load(Relaxed), target_entry)
        .await;
    let after_beacon = {
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .settle_pending_at(target_entry, &manifest, &publications)
            .expect("landing settles the snapshotted miss")
    };
    assert!(
        !after_beacon.hit,
        "production after skip time cannot upgrade the miss"
    );

    // Reusing protocol sequence 1 after a settled request creates a new
    // ledger nonce. The old in-flight dispatch cannot credit that record.
    assert!(manifest.evict(target_entry));
    drop(manifest);
    apply_marker_prewarm_control(&rendition, "race", 1, &approach, &[destination]).await;
    let new_nonce = ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .approach_skip
        .expect("replacement request")
        .nonce;
    assert_ne!(new_nonce, decision.owners[0].record_nonce);
    let mut manifest = rendition.manifest.lock().await;
    assert!(manifest.materialize(target_entry, 2_000, 2));
    credit_marker_prewarm_publication(&rendition, rendition.gen_epoch.load(Relaxed), target_entry)
        .await;
    let reused_sequence = {
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(state.note_client_skip(&manifest, &publications).matched);
        state
            .settle_pending_at(target_entry, &manifest, &publications)
            .expect("replacement landing")
    };
    assert!(
        !reused_sequence.hit,
        "an old dispatch cannot credit a nonce replacement"
    );
    assert!(manifest.evict(target_entry));
    drop(manifest);

    // The opposite network ordering is also deterministic: a Rendering
    // snapshot can prove landing before the fire-and-forget beacon arrives.
    rendition.attach_reader("late-beacon", frontier).await;
    apply_marker_prewarm_control(&rendition, "late-beacon", 1, &approach, &[destination]).await;
    let late = rendition.readers.lock().await["late-beacon"]
        .marker_prewarm
        .clone();
    let mut manifest = rendition.manifest.lock().await;
    let candidate = late
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .candidate(&manifest)
        .expect("late candidate");
    let owners = late
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .activate(candidate)
        .into_iter()
        .map(|record_nonce| MarkerPrewarmOwner {
            ledger: Arc::clone(&late),
            record_nonce,
        })
        .collect();
    let decision = MarkerPrewarmDecision {
        action: Action::Reposition { to: target_entry },
        candidate: Some(candidate),
        owners,
    };
    update_marker_prewarm_dispatch(
        &rendition,
        producer,
        next_step(producer, decision.action),
        &decision,
    );
    assert!(manifest.materialize(target_entry, 3_000, 3));
    credit_marker_prewarm_publication(&rendition, rendition.gen_epoch.load(Relaxed), target_entry)
        .await;
    drop(manifest);
    let mut landed = approach.clone();
    landed.position_ms = destination.end_ms;
    landed.buffered_from_ms = Some(destination.end_ms);
    landed.buffered_through_ms = destination.end_ms;
    assert!(
        apply_marker_prewarm_control(&rendition, "late-beacon", 2, &landed, &[destination],)
            .await
            .is_none(),
        "landing waits for explicit skip intent"
    );
    let late_hit = {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        late.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
            .outcome
            .expect("delayed beacon settles the latched landing")
    };
    assert!(late_hit.hit);

    // A natural pass can leave an exact landing waiting for a beacon.
    // Re-entering the same marker makes that old landing stale; a new
    // beacon, even if Seeking overtakes it on the control channel, must
    // wait for the new seek's own landing.
    {
        let mut manifest = rendition.manifest.lock().await;
        assert!(manifest.evict(target_entry));
    }
    rendition.attach_reader("rewind", frontier).await;
    apply_marker_prewarm_control(&rendition, "rewind", 1, &approach, &[destination]).await;
    let rewind = rendition.readers.lock().await["rewind"]
        .marker_prewarm
        .clone();
    {
        let mut manifest = rendition.manifest.lock().await;
        let candidate = rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .candidate(&manifest)
            .expect("rewind candidate");
        let owners = rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .activate(candidate)
            .into_iter()
            .map(|record_nonce| MarkerPrewarmOwner {
                ledger: Arc::clone(&rewind),
                record_nonce,
            })
            .collect();
        let rewind_decision = MarkerPrewarmDecision {
            action: Action::Reposition { to: target_entry },
            candidate: Some(candidate),
            owners,
        };
        update_marker_prewarm_dispatch(
            &rendition,
            producer,
            next_step(producer, rewind_decision.action),
            &rewind_decision,
        );
        assert!(manifest.materialize(target_entry, 4_000, 4));
        credit_marker_prewarm_publication(
            &rendition,
            rendition.gen_epoch.load(Relaxed),
            target_entry,
        )
        .await;
    }
    assert!(
        apply_marker_prewarm_control(&rendition, "rewind", 2, &landed, &[destination])
            .await
            .is_none(),
        "a natural traversal waits for an explicit marker beacon"
    );
    assert!(rewind
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .awaiting_beacon
        .is_some());
    assert!(
        apply_marker_prewarm_control(&rendition, "rewind", 3, &landed, &[destination])
            .await
            .is_none()
    );
    assert!(
        rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .awaiting_beacon
            .is_none(),
        "a landing-first reorder latch expires at the next accepted control"
    );

    let mut reentered = approach.clone();
    reentered.position_ms = destination.start_ms;
    apply_marker_prewarm_control(&rendition, "rewind", 4, &reentered, &[destination]).await;
    {
        let state = rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            state.awaiting_beacon.is_none(),
            "re-entry invalidates the old traversal's landing"
        );
        assert!(state.armed_skip.is_some());
    }
    let mut held_before_beacon = reentered.clone();
    held_before_beacon.demand = crate::playback_control::PlaybackDemand::Hold;
    held_before_beacon.playback_rate = 0.0;
    apply_marker_prewarm_control(&rendition, "rewind", 5, &held_before_beacon, &[destination])
        .await;
    assert!(
        rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .armed_skip
            .is_some(),
        "a pause disables speculation without erasing skip correlation"
    );

    let mut seeking_first = held_before_beacon.clone();
    seeking_first.render_state = crate::playback_control::RenderState::Seeking;
    seeking_first.seek_target_ms = Some(destination.end_ms);
    apply_marker_prewarm_control(&rendition, "rewind", 6, &seeking_first, &[destination]).await;
    let reordered_beacon = {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
    };
    assert!(reordered_beacon.matched);
    assert!(
        reordered_beacon.outcome.is_none(),
        "Seeking cannot turn the previous traversal into an immediate hit"
    );
    let reordered_hit =
        apply_marker_prewarm_control(&rendition, "rewind", 7, &landed, &[destination])
            .await
            .expect("the new skip settles only at its new landing");
    assert!(reordered_hit.hit);

    apply_marker_prewarm_control(&rendition, "rewind", 8, &held_before_beacon, &[destination])
        .await;
    let held_replay = {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rewind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications)
    };
    assert!(held_replay.matched);
    assert!(held_replay.outcome.is_none());
    let held_replay_miss =
        apply_marker_prewarm_control(&rendition, "rewind", 9, &landed, &[destination])
            .await
            .expect("a held replay still emits one authoritative result");
    assert!(
        !held_replay_miss.hit,
        "a replay that could not schedule new prewarm is a miss"
    );

    let second = MarkerDestination {
        kind: AnnotationKind::Credits,
        start_ms: 250_000,
        end_ms: 300_000,
        target_entry: entry_containing(&rendition.plan, 300.0),
        window_end_entry: entry_containing(&rendition.plan, 300.0).saturating_add(1),
        eligible: true,
    };
    let mut second_approach = approach.clone();
    second_approach.position_ms = 220_000;
    apply_marker_prewarm_control(
        &rendition,
        "late-beacon",
        3,
        &second_approach,
        &[destination, second],
    )
    .await;
    {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let second_beacon = late
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications);
        assert!(second_beacon.matched, "a later marker is not a duplicate");
        assert!(second_beacon.outcome.is_none());
    }
    let mut second_landing = second_approach.clone();
    second_landing.position_ms = second.end_ms;
    second_landing.buffered_from_ms = Some(second.end_ms);
    second_landing.buffered_through_ms = second.end_ms;
    let second_miss = apply_marker_prewarm_control(
        &rendition,
        "late-beacon",
        4,
        &second_landing,
        &[destination, second],
    )
    .await
    .expect("the second marker emits independently");
    assert!(!second_miss.hit);
    assert_eq!(second_miss.requested_sequence, Some(3));

    // An abandoned first seek cannot reserve the one sessionless beacon
    // slot forever. Reaching a different exact marker opportunity cancels
    // that stale pending request and lets the later marker settle.
    apply_marker_prewarm_control(
        &rendition,
        "late-beacon",
        5,
        &approach,
        &[destination, second],
    )
    .await;
    {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let first_abandoned = late
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications);
        assert!(first_abandoned.matched);
        assert!(first_abandoned.outcome.is_none());
    }
    apply_marker_prewarm_control(
        &rendition,
        "late-beacon",
        6,
        &second_approach,
        &[destination, second],
    )
    .await;
    {
        let manifest = rendition.manifest.lock().await;
        let publications = rendition
            .publication_versions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let later_beacon = late
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_client_skip(&manifest, &publications);
        assert!(later_beacon.matched);
        assert!(
            later_beacon.outcome.is_none(),
            "marker B replaces marker A's abandoned pending seek"
        );
    }
    let later_landing = apply_marker_prewarm_control(
        &rendition,
        "late-beacon",
        7,
        &second_landing,
        &[destination, second],
    )
    .await
    .expect("marker B settles after marker A was abandoned");
    assert!(!later_landing.hit);
    assert_eq!(later_landing.requested_sequence, Some(6));

    // Publishing the speculative window endpoint exhausts attribution,
    // but the producer-origin fence survives until the old generation is
    // physically retired.
    {
        let mut manifest = rendition.manifest.lock().await;
        if manifest
            .state(destination.window_end_entry)
            .is_some_and(SegState::is_materialized)
        {
            assert!(manifest.evict(destination.window_end_entry));
        }
        assert!(manifest.materialize(destination.window_end_entry, 5_000, 5));
    }
    let old_epoch = rendition.gen_epoch.load(Relaxed);
    credit_marker_prewarm_publication(&rendition, old_epoch, destination.window_end_entry).await;
    assert!(rendition
        .marker_prewarm_dispatch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_none());
    assert_eq!(rendition.active_marker_prewarms.load(Acquire), 0);
    assert_eq!(
        rendition.marker_prewarm_generation.load(Acquire),
        old_epoch.saturating_add(1)
    );
    assert!(fence_marker_prewarm_before_room(
        &rendition,
        producer,
        Step::MakeRoom { wanted: 1 },
    ));
    assert_eq!(rendition.gen_epoch.load(Relaxed), old_epoch + 1);
    assert_eq!(rendition.active_marker_prewarms.load(Acquire), 0);
    assert!(rendition
        .marker_prewarm_dispatch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_none());

    // Once real playhead demand adopts that same process, it is no longer
    // speculative and a later capacity pass must not kill it.
    let current_epoch = rendition.gen_epoch.load(Relaxed);
    rendition
        .marker_prewarm_generation
        .store(current_epoch.saturating_add(1), Release);
    let stale_owner = Arc::new(StdMutex::new(MarkerPrewarmLedger::default()));
    {
        let mut state = stale_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.records.push(MarkerPrewarmRecord {
            destination,
            requested_sequence: 10,
            nonce: 1,
            schedulable: false,
            active: true,
            settled: false,
            produced: Vec::new(),
        });
    }
    *rendition
        .marker_prewarm_dispatch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(MarkerPrewarmDispatch {
        producer_epoch: current_epoch,
        candidate: MarkerPrewarmCandidate {
            target_entry,
            window_end_entry: target_entry,
            target_materialized: false,
        },
        owners: vec![MarkerPrewarmOwner {
            ledger: Arc::clone(&stale_owner),
            record_nonce: 1,
        }],
    });
    rendition.active_marker_prewarms.store(1, Release);
    let stopped = Producer::Stopped {
        produced_through: Some(target_entry.saturating_sub(1)),
        positioned_at: target_entry,
        reason: crate::prodsched::Hold::Ahead { horizon: 1 },
    };
    let foreground = MarkerPrewarmDecision {
        action: Action::Produce { next: target_entry },
        candidate: None,
        owners: Vec::new(),
    };
    let resume = next_step(stopped, foreground.action);
    assert_eq!(resume, Step::Resume);
    update_marker_prewarm_dispatch(&rendition, stopped, resume, &foreground);
    assert_eq!(rendition.marker_prewarm_generation.load(Acquire), 0);
    assert_eq!(rendition.active_marker_prewarms.load(Acquire), 0);
    assert!(rendition
        .marker_prewarm_dispatch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_none());
    {
        let mut manifest = rendition.manifest.lock().await;
        if manifest
            .state(target_entry)
            .is_some_and(SegState::is_materialized)
        {
            assert!(manifest.evict(target_entry));
        }
        assert!(manifest.materialize(target_entry, 6_000, 6));
    }
    credit_marker_prewarm_publication(&rendition, current_epoch, target_entry).await;
    assert!(
        stale_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records[0]
            .produced
            .is_empty(),
        "foreground publication cannot inherit stale prewarm owners"
    );
    assert!(!fence_marker_prewarm_before_room(
        &rendition,
        Producer::Running {
            produced_through: Some(target_entry),
            positioned_at: target_entry,
        },
        Step::MakeRoom { wanted: 1 },
    ));

    // With no foreground owner and no remaining attribution, the same
    // ahead decision retires speculative ffmpeg instead of parking it.
    rendition
        .marker_prewarm_generation
        .store(current_epoch.saturating_add(1), Release);
    let running = Producer::Running {
        produced_through: Some(target_entry),
        positioned_at: target_entry,
    };
    let ahead = MarkerPrewarmDecision {
        action: Action::Suspend {
            produced_through: target_entry,
            reason: crate::prodsched::Hold::Ahead { horizon: 1 },
        },
        candidate: None,
        owners: Vec::new(),
    };
    assert!(matches!(
        retire_completed_marker_prewarm(
            &rendition,
            running,
            &ahead,
            next_step(running, ahead.action),
        ),
        Step::Terminate {
            why: Termination::Idle
        }
    ));
}

#[tokio::test]
async fn marker_prewarm_placeholder_correlates_without_a_client_session_id() {
    let base = crate::test_tempdir().expect("base");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("in-memory store"));
    let serve = local_serve(base.path().join("serve"), store);
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(
        &serve,
        "marker-client",
        Arc::clone(&rendition),
        Instant::now(),
    )
    .await;

    let target_entry = entry_containing(&rendition.plan, 200.0);
    let destination = MarkerDestination {
        kind: AnnotationKind::Intro,
        start_ms: 100_000,
        end_ms: 200_000,
        target_entry,
        window_end_entry: target_entry.saturating_add(1),
        eligible: true,
    };
    let mut inside = crate::playback_control::PlaybackDemandSnapshot::test_default(
        crate::playback_control::ClientPlatform::Apple,
    );
    inside.position_ms = 50_000;
    inside.buffered_from_ms = Some(45_000);
    inside.buffered_through_ms = 65_000;
    apply_marker_prewarm_control(&rendition, "marker-client", 1, &inside, &[destination]).await;
    {
        let mut sessions = serve.shared.sessions.lock().await;
        let session = sessions.get_mut("marker-client").expect("session");
        session.marker_destinations = vec![destination];
        session.last_control_snapshot = Some(inside);
    }

    insert_control_session(
        &serve,
        "same-file-unarmed",
        Arc::clone(&rendition),
        Instant::now(),
    )
    .await;
    {
        let mut sessions = serve.shared.sessions.lock().await;
        let ended = sessions
            .get_mut("same-file-unarmed")
            .expect("second session");
        ended.kind = SessionKind::Transcode { height: 720 };
        ended.rendition = None;
        ended.tombstone = Some(Terminal::Deleted);
    }
    assert!(
        !serve
            .consume_marker_prewarm_placeholder(1, rendition.recipe.file.id, "remux")
            .await,
        "method filtering cannot hide another same-file VOD candidate"
    );
    serve
        .shared
        .sessions
        .lock()
        .await
        .remove("same-file-unarmed");

    assert!(
        !serve
            .consume_marker_prewarm_placeholder(1, rendition.recipe.file.id, "transcode",)
            .await,
        "a transcode beacon cannot consume a copy/remux ledger"
    );
    {
        let mut sessions = serve.shared.sessions.lock().await;
        sessions.get_mut("marker-client").expect("session").kind =
            SessionKind::Transcode { height: 720 };
    }
    assert!(
        !serve
            .consume_marker_prewarm_placeholder(1, rendition.recipe.file.id, "remux")
            .await,
        "a remux beacon cannot consume a transcode ledger"
    );
    {
        let mut sessions = serve.shared.sessions.lock().await;
        sessions.get_mut("marker-client").expect("session").kind = SessionKind::Copy {
            aac: true,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
    }

    assert!(
        serve
            .consume_marker_prewarm_placeholder(1, rendition.recipe.file.id, "remux")
            .await,
        "an early auto-skip beacon binds the unique approach request without a session id"
    );
    assert!(
        !serve
            .consume_marker_prewarm_placeholder(1, rendition.recipe.file.id, "direct_play")
            .await,
        "direct play never consumes its client-owned miss"
    );
}

async fn create(
    serve: &Arc<VodServe>,
    file: &MediaFile,
    session_id: &str,
    playback_id: &str,
    settings: &VodSettings,
) -> VodStart {
    serve
        .try_create(
            &request(playback_id, 0.0),
            file,
            settings,
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            session_id.to_string(),
        )
        .await
        .expect("the fixture is VOD-presentable")
}

async fn fetch(serve: &Arc<VodServe>, session: &str, name: &str) -> SegmentReady {
    // A blocking GET may answer a typed Pending under a slow generation or
    // while a successor generation replaces its producer; that is the
    // protocol working, so retry the way a client would, for one producer
    // deadline.
    let retry_until = Instant::now() + Duration::from_secs(30);
    while Instant::now() < retry_until {
        match serve.segment(session, name).await {
            Some(VodPublication {
                result: Ok(Some(ready)),
                owner,
            }) => {
                let index = planned_index(name);
                assert!(serve.commit_resolved_media(session, &owner, index).await);
                return ready;
            }
            Some(VodPublication {
                result: Err(VodError::Pending { .. }),
                ..
            }) => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            other => panic!("fetching {name}: unexpected answer {:?}", describe(other)),
        }
    }
    panic!("fetching {name} never materialized");
}

fn describe(answer: Option<VodPublication<Option<SegmentReady>>>) -> String {
    match answer {
        None => "None".into(),
        Some(VodPublication {
            result: Ok(None), ..
        }) => "Ok(None)".into(),
        Some(VodPublication {
            result: Ok(Some(ready)),
            ..
        }) => format!("Ok(Some(len {}))", ready.len),
        Some(VodPublication {
            result: Err(error), ..
        }) => format!("Err({error:?})"),
    }
}

async fn read_ready(ready: SegmentReady) -> Vec<u8> {
    let mut ready = ready;
    let bytes = ready
        .file
        .read_all_bounded(
            ready.len,
            std::time::Instant::now() + Duration::from_secs(30),
        )
        .await
        .expect("read segment");
    bytes.to_vec()
}

async fn plan_len(serve: &Arc<VodServe>, session: &str) -> usize {
    let sessions = serve.shared.sessions.lock().await;
    sessions
        .get(session)
        .expect("session")
        .live_rendition()
        .expect("live rendition")
        .plan
        .len()
}

async fn rendition_of(serve: &Arc<VodServe>, session: &str) -> Arc<Rendition> {
    let sessions = serve.shared.sessions.lock().await;
    Arc::clone(
        sessions
            .get(session)
            .expect("session")
            .live_rendition()
            .expect("live rendition"),
    )
}

async fn wait_until(what: &str, deadline: Duration, mut check: impl AsyncFnMut() -> bool) {
    let started = Instant::now();
    while started.elapsed() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} never happened within {deadline:?}");
}

/// The race test's hooks: the first waiter past its re-check holds the
/// pause; later ones pass through once it is released.
struct WaitCheckPause(Arc<crate::seam_hooks::AsyncPause>);

impl crate::vodserve::session::CleanupWaitHooks for WaitCheckPause {
    fn after_wait_check(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(async move {
            self.0.hold().await;
        })
    }
}

#[tokio::test]
async fn terminal_cleanup_completion_after_wait_registration_is_not_lost() {
    let pause = crate::seam_hooks::AsyncPause::new("terminal cleanup wait check");
    let cleanup = Arc::new(TerminalCleanup::with_hooks(Box::new(WaitCheckPause(
        Arc::clone(&pause),
    ))));
    let waiter = tokio::spawn({
        let cleanup = Arc::clone(&cleanup);
        async move { cleanup.wait().await }
    });

    // `wait` has re-read the finished flag (still false) and has not yet
    // awaited its Notified future. A completion in this gap is seen by no
    // later state read, so only a waiter registered before the re-check
    // observes it; one registered after the re-check never wakes.
    let held = pause.reached().await;
    cleanup.complete();
    held.release();
    tokio::time::timeout(Duration::from_millis(250), waiter)
        .await
        .expect("registered terminal waiter must observe completion")
        .expect("terminal waiter task");
}

/// The race test's scenario through the production constructor: the
/// no-op hook is ready at once, so the first poll leaves the waiter parked
/// on its enabled notification, and the completion in that gap wakes it.
/// Polled by hand, no task and no timer.
#[test]
fn terminal_cleanup_shipped_shape() {
    use std::future::Future;
    let cleanup = TerminalCleanup::new();
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut waiter = std::pin::pin!(cleanup.wait());
    assert!(
        waiter.as_mut().poll(&mut context).is_pending(),
        "an unfinished cleanup parks its waiter"
    );
    cleanup.complete();
    assert!(
        waiter.as_mut().poll(&mut context).is_ready(),
        "the production hook let the waiter reach its enabled notification"
    );
}

#[tokio::test(start_paused = true)]
async fn terminal_retention_starts_when_cleanup_completes() {
    let cleanup = TerminalCleanup::new();
    tokio::time::advance(TERMINAL_TOMBSTONE_RETENTION + Duration::from_secs(1)).await;
    assert!(
        !cleanup.retention_expired(),
        "creation time must not consume the post-cleanup replay window"
    );

    cleanup.complete();
    assert!(!cleanup.retention_expired());
    tokio::time::advance(TERMINAL_TOMBSTONE_RETENTION - Duration::from_millis(1)).await;
    assert!(!cleanup.retention_expired());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(cleanup.retention_expired());
}

/// M6's preparation slot exists on the engine that serves the sessions.
///
/// This is the whole point of moving it off the rolling actor. `create`
/// sets `Presentation::Vod` for every session, so a slot only the actor
/// held would have staged successors on a path viewers do not take — and
/// M6 §3.4's acceptance would have passed while the feature fired on
/// nothing, which is the defect class the replacement seam already had
/// once.
#[tokio::test]
async fn a_vod_session_holds_a_preparation_slot() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let session_id = uuid::Uuid::new_v4().to_string();
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;

    let gate = serve
        .preparation_gate(&session_id)
        .await
        .expect("a live VOD session has a gate");
    let successor = uuid::Uuid::new_v4().to_string();
    let predecessor = uuid::Uuid::new_v4().to_string();
    assert!(
        gate.stage_preparation(successor.clone(), predecessor.clone(), i64::MAX, None)
            .await
    );
    assert!(
        !gate.may_commit_preparation(&successor).await,
        "staging alone is not commit authority; a client acknowledgement must reserve it"
    );
    // One per playback, and the second ask is refused rather than
    // replacing the first: the store's primary key would reject it, and an
    // engine that believed in two could commit the wrong one.
    assert!(
        !gate
            .stage_preparation(
                uuid::Uuid::new_v4().to_string(),
                predecessor,
                i64::MAX,
                None
            )
            .await
    );
    assert!(gate.settle_preparation(&successor, true).await);
    assert!(
        !gate.may_commit_preparation(&successor).await,
        "a settled successor is no longer committable",
    );
}

/// An abandoned successor frees the slot, on this engine too.
///
/// `settle_preparation(_, false)` aborts before it clears, and it is the
/// only VOD-specific logic in the whole implementation — the rolling side
/// pins the same pair, and the two must not drift.
#[tokio::test]
async fn an_abandoned_successor_frees_the_vod_slot() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let session_id = uuid::Uuid::new_v4().to_string();
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;
    let gate = serve.preparation_gate(&session_id).await.expect("gate");

    let abandoned = uuid::Uuid::new_v4().to_string();
    assert!(
        gate.stage_preparation(
            abandoned.clone(),
            uuid::Uuid::new_v4().to_string(),
            i64::MAX,
            None,
        )
        .await
    );
    assert!(gate.settle_preparation(&abandoned, false).await);
    assert!(
        !gate.may_commit_preparation(&abandoned).await,
        "an aborted successor is not committable",
    );
    // And the slot is free for the next one, which is the property that
    // distinguishes an abandon from a leak.
    assert!(
        gate.stage_preparation(
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
            i64::MAX,
            None,
        )
        .await
    );
}

/// A gate outlives its attachment, and a session id does not identify one.
///
/// An idle reap removes a VOD session deliberately *without* a tombstone,
/// and a reconnect resurrects the same durable id sharing the same
/// lifecycle gate — that gate is stable across exactly this, on purpose.
/// So a gate that trusted the id would take the replacement's slot for a
/// successor whose predecessor no longer holds the pointer, and the
/// store's CAS would be the only thing left. The incarnation pin is what
/// stops that.
#[tokio::test]
async fn a_gate_does_not_follow_its_session_id_to_a_new_incarnation() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let session_id = uuid::Uuid::new_v4().to_string();
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;
    let stale = serve.preparation_gate(&session_id).await.expect("gate");

    // The reap, then the resurrection under the same id.
    serve.shared.sessions.lock().await.remove(&session_id);
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;

    assert!(
        !stale
            .stage_preparation(
                uuid::Uuid::new_v4().to_string(),
                uuid::Uuid::new_v4().to_string(),
                i64::MAX,
                None,
            )
            .await,
        "the stale gate must not take the replacement's slot",
    );
    // And the new attachment's own gate is unobstructed, which is what
    // that refusal is protecting.
    let fresh = serve.preparation_gate(&session_id).await.expect("gate");
    assert!(
        fresh
            .stage_preparation(
                uuid::Uuid::new_v4().to_string(),
                uuid::Uuid::new_v4().to_string(),
                i64::MAX,
                None,
            )
            .await
    );
}

/// Ending a session ends its staged successor, under the same lock.
///
/// This is what lets `may_commit_preparation` trust the slot rather than
/// layering a second refusal on it: the rolling actor's `terminate` aborts
/// the slot it holds, and every VOD path that writes a tombstone now does
/// the same. Without it the gate would say no while `ControlState` still
/// said the successor was committable — two authorities over one slot.
#[tokio::test]
async fn ending_a_vod_session_ends_its_staged_successor() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let session_id = uuid::Uuid::new_v4().to_string();
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;
    let gate = serve.preparation_gate(&session_id).await.expect("gate");
    let staged = uuid::Uuid::new_v4().to_string();
    assert!(
        gate.stage_preparation(
            staged.clone(),
            uuid::Uuid::new_v4().to_string(),
            i64::MAX,
            None
        )
        .await
    );

    serve.begin_end(&session_id, Terminal::Deleted).await;

    assert!(
        !gate.may_commit_preparation(&staged).await,
        "the slot itself refuses, not a check layered over it",
    );
    let sessions = serve.shared.sessions.lock().await;
    let session = sessions.get(&session_id).expect("session");
    assert!(
        !session
            .control
            .lock()
            .expect("control lock")
            .may_commit_preparation(&staged),
        "and the state agrees with the gate rather than contradicting it",
    );
}

/// A split child logs under its parent's target. The scanner moved to
/// `vod/discovery.rs`, a `#[path]` child whose default target is
/// `plurxd::vodserve::discovery`; the console, journald and the log view
/// label the line with the target, and a move does not change a log line.
#[test]
fn a_line_logged_by_a_vod_child_keeps_the_vodserve_target() {
    use tracing_subscriber::prelude::*;
    let base = crate::test_tempdir().expect("base");
    // A plain file where the directory should be: `read_dir` fails with
    // something other than `NotFound`, which is the logged branch.
    let not_a_directory = base.path().join("not-a-directory");
    std::fs::write(&not_a_directory, b"").expect("a plain file");
    let logs = Arc::new(crate::logbuf::LogBuffer::new(8));
    let guard = crate::test_tracing_default(
        tracing_subscriber::registry().with(crate::logbuf::BufferLayer(Arc::clone(&logs))),
    );
    let found =
        EncodedGenerationScanner::new(not_a_directory).discover("process", 1, 1, &HashSet::new());
    drop(guard);
    assert!(found.is_empty());
    let refused = logs
        .tail("trace", 8)
        .into_iter()
        .find(|entry| {
            entry
                .message
                .contains("cannot discover obsolete encoded VOD generations")
        })
        .expect("the failed discovery is logged");
    assert_eq!(refused.target, "plurxd::vodserve");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn ordinary_cold_hardware_admission_is_owned_by_the_first_original_reader() {
    use plurx_core::store::SettingsStore as _;

    let base = crate::test_tempdir().expect("hardware build fixture");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let store = Arc::new(SqliteStore::open_in_memory().expect("capacity policy"));
    store
        .put_setting(plurx_core::store::keys::MAX_HW_SESSIONS, "1")
        .await
        .expect("one hardware slot");
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "64")
        .await
        .expect("CPU budget");
    let hardware = Arc::get_mut(&mut encoding).expect("new frozen recipe");
    hardware.plan = encoded_plan(
        &file,
        &hardware.options,
        plurx_core::transcode::Encoder::Qsv,
    );
    hardware.resources = crate::admission::TranscodeResourceEstimate::of(
        &hardware.plan,
        &crate::admission::Workload::of(&file, hardware.options.target_height),
    );
    assert!(hardware.resources.hardware_slot);
    hardware.store = Arc::clone(&store) as Arc<dyn Store>;
    let serve = local_serve(base.path().join("hardware-start"), store);
    let _driver_control = serve.control_driver_for_test(&encoding);
    let active = encoding
        .admissions
        .try_admit_bundle(1, 64, &encoding.resources, crate::admission::Priority::Live)
        .expect("another producer owns the actual hardware slot");
    let mut recipe = synthetic_rendition(base.path()).await.recipe.clone();
    recipe.source_object_version = Some(encoding.source_object_version.clone());
    recipe.file = file.clone();
    recipe.encoding = Some(Arc::clone(&encoding));
    let identity = SourceIdentity::new(file.size as u64, file.mtime, "hardware-first-fixture");
    let settings_value = settings();
    let clock = Arc::new(plurx_core::cluster::clock::ClusterClockGuard::new(false));
    let build = |key: &'static str, recipe| {
        let allowance = Duration::from_secs(10);
        let proof = clock
            .capture_continuous()
            .expect("initial local capture")
            .deadline_after(allowance)
            .expect("initial continuous allowance");
        serve.shared.attach_rendition_with_storage(
            key,
            &identity,
            None,
            recipe,
            file.duration_ms.expect("fixture duration"),
            &settings_value,
            None,
            None,
            Some(
                InitialHardwareStart::with_continuous(
                    tokio::time::Instant::now() + allowance,
                    proof,
                    false,
                )
                .expect("initial hardware gate"),
            ),
            super::shared::AttachmentPurpose::Playback,
            crate::vodencode::FiniteAdmissionRequest {
                priority: crate::admission::Priority::Live,
                prepared: None,
                start_seconds: 0.0,
                #[cfg(target_os = "linux")]
                successor: None,
            },
        )
    };
    let refused = match build("busy-cold", recipe.clone()).await {
        Err(error) => error,
        Ok(_) => panic!("occupied hardware recipe must refuse before build"),
    };
    assert!(crate::transcode::is_initial_hardware_capacity_error(
        &refused
    ));
    assert!(!serve.shared.base.join("busy-cold").exists());
    assert!(!serve
        .shared
        .renditions
        .lock()
        .await
        .contains_key("busy-cold"));
    assert_eq!(encoding.admissions.snapshot().hardware_used, 1);
    drop(active);

    let background = encoding
        .admissions
        .try_admit_bundle(
            1,
            64,
            &crate::admission::TranscodeResourceEstimate {
                hardware_slot: false,
                cpu_threads: 64,
                decoder_threads: None,
            },
            crate::admission::Priority::Background,
        )
        .expect("index work holds the idle CPU budget");
    let (attachment, ()) = tokio::join!(build("background-yield", recipe.clone()), async {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !encoding.admissions.live_capacity_is_waiting() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the live wait is visible to index work");
        assert_eq!(encoding.admissions.snapshot().hardware_used, 0);
        drop(background);
    });
    let attachment = attachment
        .expect("background work yielded")
        .expect("cold rendition");
    assert!(attachment.initial_hardware.is_some());
    assert!(!encoding.admissions.live_is_waiting());
    drop(attachment);
    assert_eq!(encoding.admissions.snapshot().hardware_used, 0);

    let mut attachment = build("accepted-cold", recipe.clone())
        .await
        .expect("actual key owner can admit")
        .expect("cold rendition plan");
    assert_eq!(encoding.admissions.snapshot().hardware_used, 1);
    let mut original = Reader::new(0);
    original.initial_hardware = Some((
        0,
        attachment.initial_hardware.take().expect("original permit"),
    ));
    let rendition = Arc::clone(&attachment.rendition);
    assert!(rendition
        .readers
        .lock()
        .await
        .insert("reader".to_owned(), original)
        .is_none());
    drop(attachment);
    let existing = build("accepted-cold", recipe.clone())
        .await
        .expect("same rendition")
        .expect("shared attachment");
    assert!(Arc::ptr_eq(&existing.rendition, &rendition));
    assert!(
        existing.initial_hardware.is_none(),
        "a shared viewer must not readmit"
    );
    assert_eq!(encoding.admissions.snapshot().hardware_used, 1);
    drop(existing);
    // Replace the actual reader with the same key, without ever kicking the
    // driver. The new reader must never inherit the original slot.
    drop(
        rendition
            .readers
            .lock()
            .await
            .insert("reader".to_owned(), Reader::new(0)),
    );
    assert_eq!(encoding.admissions.snapshot().hardware_used, 0);
    drop(rendition.readers.lock().await.remove("reader"));

    let mut idle = build("idle-cold", recipe.clone())
        .await
        .expect("idle fixture build")
        .expect("cold rendition plan");
    let mut missed = Reader::new(1);
    missed.initial_hardware = Some((0, idle.initial_hardware.take().expect("idle permit")));
    missed.authority_only = true;
    let rendition = Arc::clone(&idle.rendition);
    assert!(rendition
        .readers
        .lock()
        .await
        .insert("paused".to_owned(), missed)
        .is_none());
    drop(idle);
    super::driver::driver_pass(&serve.shared, &rendition).await;
    assert_eq!(encoding.admissions.snapshot().hardware_used, 0);

    let abandoned = build("abandoned-cold", recipe.clone())
        .await
        .expect("prepare cancellation fixture")
        .expect("cold rendition plan");
    assert!(abandoned.initial_hardware.is_some());
    drop(abandoned);
    assert_eq!(encoding.admissions.snapshot().hardware_used, 0);

    let mut replaced = build("replaced-after-handoff", recipe.clone())
        .await
        .expect("build the original reader's rendition")
        .expect("cold rendition plan");
    let rendition = Arc::clone(&replaced.rendition);
    let mut original = Reader::new(0);
    original.initial_hardware = Some((0, replaced.initial_hardware.take().expect("first flight")));
    let (entry, permit) = {
        let mut readers = rendition.readers.lock().await;
        assert!(readers
            .insert("replaced-reader".to_owned(), original)
            .is_none());
        let (entry, permit) = readers
            .take_initial_hardware()
            .expect("actual driver handoff");
        assert!(entry.reader_is_current(&readers));
        assert!(readers
            .insert("replaced-reader".to_owned(), Reader::new(0))
            .is_some());
        assert!(readers
            .insert("shared-viewer".to_owned(), Reader::new(0))
            .is_none());
        assert!(!entry.reader_is_current(&readers));
        (entry, permit)
    };
    drop(replaced);
    spawn_generation(&serve.shared, &rendition, 0, Some(permit), Some(&entry)).await;
    assert_eq!(rendition.last_child_pid.load(Relaxed), 0);
    assert!(
        rendition.failure().is_none(),
        "other readers retain ordinary service"
    );
    assert_eq!(encoding.admissions.snapshot().hardware_used, 0);
    drop(
        encoding
            .try_permit()
            .await
            .expect("ordinary admission still available"),
    );

    let mut expired = build("expired-cold", recipe)
        .await
        .expect("build the exact first flight")
        .expect("cold rendition plan");
    let mut permit = expired.initial_hardware.take().expect("original permit");
    // Keep the scheduling instant live while BOOTTIME expires, as it can
    // when the machine suspends. The real driver must never readmit or spawn.
    clock.hold_boottime_for_test();
    permit.start.continuous = clock
        .capture_continuous()
        .expect("entry capture")
        .deadline_after(Duration::from_millis(50))
        .expect("entry allowance");
    assert!(permit.start.entry_is_live());
    clock.advance_held_boottime_for_test(Duration::from_millis(50));
    assert!(tokio::time::Instant::now() < permit.start.deadline());
    assert!(!permit.start.entry_is_live());
    let mut reader = Reader::new(0);
    reader.initial_hardware = Some((0, permit));
    let rendition = Arc::clone(&expired.rendition);
    assert!(rendition
        .readers
        .lock()
        .await
        .insert("expired-reader".to_owned(), reader)
        .is_none());
    drop(expired);
    super::driver::driver_pass(&serve.shared, &rendition).await;
    assert_eq!(rendition.last_child_pid.load(Relaxed), 0);
    assert_eq!(
        rendition
            .failure()
            .expect("terminal initial start")
            .decision,
        crate::playback_control::ProducerDecisionReason::StartupDeadline
    );
    assert_eq!(encoding.admissions.snapshot().hardware_used, 0);
}

/// This is compatibility admission before native entry. A requested hardware
/// encoder is not evidence of an available device, and no producer is started.
#[tokio::test]
async fn continuous_group_automatic_ignores_zero_rollback_cache_but_preserves_zero_limits() {
    use plurx_core::resource_settings::{CapacityUpdate, LimitChoice, ReadState};
    use plurx_core::store::SettingsStore as _;

    let base = crate::test_tempdir().expect("continuous settings fixture");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("actual capacity Store"));
    for key in [
        plurx_core::store::keys::MAX_HW_SESSIONS,
        plurx_core::store::keys::SW_POOL_THREADS,
    ] {
        sqlite
            .put_setting(key, "0")
            .await
            .expect("legacy zero cache");
    }
    let frozen = Arc::get_mut(&mut encoding).expect("unshared frozen request");
    frozen.plan = encoded_plan(&file, &frozen.options, plurx_core::transcode::Encoder::Qsv);
    frozen.resources = crate::admission::TranscodeResourceEstimate::of(
        &frozen.plan,
        &crate::admission::Workload::of(&file, frozen.options.target_height),
    );
    assert!(
        frozen.resources.hardware_slot,
        "request needs compatibility slot"
    );
    frozen.store = Arc::clone(&sqlite) as Arc<dyn Store>;
    let mut rendition = synthetic_rendition(base.path()).await;
    let unpublished = Arc::get_mut(&mut rendition).expect("unpublished original rendition");
    unpublished.recipe.file = file;
    unpublished.recipe.encoding = Some(Arc::clone(&encoding));
    let serve = local_serve(
        base.path().join("continuous-group"),
        Arc::clone(&sqlite) as Arc<dyn Store>,
    );
    let _build_gate = serve
        .shared
        .rendition_build_gate(&rendition.key)
        .expect("running rendition gate directory")
        .lock_owned()
        .await;
    assert!(serve
        .shared
        .renditions
        .lock()
        .await
        .insert(rendition.key.clone(), Arc::clone(&rendition))
        .is_none());
    let media = [rendition];
    let reserve = || {
        VodServe::reserve_media_group(
            &media,
            crate::admission::Priority::Speculative,
            false,
            crate::admission::LiveDemand::current(
                crate::admission::demand_purpose::VOD_FIRST_START,
            ),
        )
    };
    let baseline = encoding.admissions.snapshot();
    let snapshot = sqlite
        .resource_capacity_snapshot()
        .await
        .expect("coherent legacy snapshot")
        .expect("installed capacity schema");
    assert_eq!(
        plurx_core::resource_settings::ResourceSettings::from_snapshot(&snapshot.values)
            .hardware_sessions
            .state,
        ReadState::LegacyAmbiguous
    );
    assert!(
        reserve().await.is_err(),
        "legacy hardware zero remains disabled"
    );

    assert!(sqlite
        .put_resource_capacity(&CapacityUpdate {
            expected_revision: snapshot.revision,
            hardware_sessions: Some(LimitChoice::Explicit { value: 0 }),
            software_pool_threads: Some(LimitChoice::Explicit { value: 0 }),
        })
        .await
        .expect("typed explicit zero"));
    assert!(
        reserve().await.is_err(),
        "explicit hardware zero remains disabled"
    );

    let explicit = sqlite
        .resource_capacity_snapshot()
        .await
        .expect("explicit snapshot")
        .expect("installed capacity schema");
    assert!(sqlite
        .put_resource_capacity(&CapacityUpdate {
            expected_revision: explicit.revision,
            hardware_sessions: Some(LimitChoice::Automatic),
            software_pool_threads: Some(LimitChoice::Automatic),
        })
        .await
        .expect("explicit Automatic selection"));
    let automatic = sqlite
        .resource_capacity_snapshot()
        .await
        .expect("Automatic snapshot")
        .expect("installed capacity schema");
    for key in [
        plurx_core::store::keys::MAX_HW_SESSIONS,
        plurx_core::store::keys::SW_POOL_THREADS,
    ] {
        assert_eq!(
            automatic.values.get(key).map(String::as_str),
            Some("0"),
            "Automatic preserves the original conservative rollback cache"
        );
    }
    assert_eq!(
        plurx_core::resource_settings::admission_pair(sqlite.as_ref())
            .await
            .expect("actual coherent effective Automatic pair"),
        (None, None),
        "both Automatic policies ignore their original zero rollback caches"
    );
    let permits = reserve()
        .await
        .expect("verified Automatic ignores both zero rollback caches");
    assert_eq!(permits.len(), 1);
    assert_eq!(
        encoding.admissions.snapshot().hardware_used,
        baseline.hardware_used + 1
    );
    drop(permits);
    assert_eq!(
        encoding.admissions.snapshot().hardware_used,
        baseline.hardware_used
    );
    assert_eq!(
        encoding.admissions.snapshot().software_used,
        baseline.software_used
    );

    let before_zero = sqlite
        .resource_capacity_snapshot()
        .await
        .expect("current revision")
        .expect("installed capacity schema");
    assert!(sqlite
        .put_resource_capacity(&CapacityUpdate {
            expected_revision: before_zero.revision,
            hardware_sessions: None,
            software_pool_threads: Some(LimitChoice::Explicit { value: 0 }),
        })
        .await
        .expect("explicit serialized software policy"));
    let incumbent_weight = encoding.resources().cpu_threads;
    assert!(
        incumbent_weight > 0,
        "actual resolved software-decode/filter demand"
    );
    let incumbent = encoding
        .admissions
        .try_admit_software(0, incumbent_weight, crate::admission::Priority::Live)
        .expect("actual incumbent software permit");
    assert!(
        reserve().await.is_err(),
        "explicit software zero cannot admit a family beside the incumbent"
    );
    drop(incumbent);
    assert_eq!(encoding.admissions.snapshot(), baseline);
    let permits = reserve()
        .await
        .expect("software zero permits the original idle-pool family");
    assert!(
        encoding
            .admissions
            .try_admit_software(usize::MAX, 1, crate::admission::Priority::Speculative)
            .is_none(),
        "the actual exclusive zero-budget family blocks another software claimant"
    );
    drop(permits);
    assert_eq!(
        encoding.admissions.snapshot().hardware_used,
        baseline.hardware_used
    );
    assert_eq!(
        encoding.admissions.snapshot().software_used,
        baseline.software_used
    );
}

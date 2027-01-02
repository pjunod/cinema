//! SQLite-backed public projections, lifecycle mutations and leased reads.
//! Worker publication fixtures use the real claim/bind/publish transactions;
//! they are synthetic protocol evidence and do not qualify a speech engine.
use super::*;
use axum::response::IntoResponse;
use plurx_core::{
    domain::{AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult, User},
    store::{
        background_jobs::{
            ClaimJob, ClaimOutcome, EnqueueJob, EnqueueOutcome, JobKind, JobRequest, JobSettlement,
            SettleJob,
        },
        subtitle_translation::{
            cue_id, ExecutionProvenance, RangeRecipe, SegmentDraft, SourceProofKind, TranslationCue,
        },
        subtitle_translation_publication::{
            BindTranslationSource, PromoteTranslationSource, PublishTranslationSegment,
        },
        subtitle_translation_settings::{TranslationSettings, SETTINGS_KEY},
    },
};
use std::{sync::Arc, time::Duration};

struct Fixture {
    state: AppState,
    admin: User,
    viewer: User,
    other: User,
    file: MediaFile,
    sha256: String,
    _root: tempfile::TempDir,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}

/// What a probe reported about the fixture's film: one video, one audio track.
fn probe_json() -> String {
    json!({"format":{"start_time":"0.000","duration":"61.000"},"streams":[{"index":0,"codec_type":"video","start_time":"0.000"},{"index":1,"codec_type":"audio","start_time":"0.000","duration":"61.000"}]}).to_string()
}
async fn fixture() -> Fixture {
    let root = crate::test_tempdir().expect("owned translation fixture");
    let directory = root.path().canonicalize().expect("canonical fixture root");
    let store = Arc::new(
        plurx_core::store::SqliteStore::open(&directory.join("store.db")).expect("SQLite schema"),
    );
    let state = crate::test_state::new(
        "test".into(),
        store,
        crate::dirs::Dirs {
            artwork: directory.join("artwork"),
            transcode: directory.join("transcode"),
            cache: directory.join("cache"),
            subs: directory.join("subs"),
            runtime_cache: directory.join("runtime"),
            renditions: directory.join("renditions"),
        },
        "translation-http-worker".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    let admin = state
        .store
        .create_user("translation-admin", "unused", true)
        .await
        .expect("admin");
    let viewer = state
        .store
        .create_user("translation-viewer", "unused", false)
        .await
        .expect("viewer");
    let other = state
        .store
        .create_user("translation-other", "unused", true)
        .await
        .expect("second admin");
    state
        .store
        .put_setting(
            SETTINGS_KEY,
            &serde_json::to_string(&TranslationSettings {
                enabled: true,
                ..Default::default()
            })
            .expect("complete versioned settings fixture"),
        )
        .await
        .expect("translation on");
    state
        .store
        .put_setting(
            "subtitles.ai.v1",
            crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON,
        )
        .await
        .expect("AI subtitles on");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Translation fixture".into(),
            kind: LibraryKind::Movies,
            paths: vec![directory.clone()],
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
            title: "Owned source".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let path = directory.join("source.mp4");
    let bytes =
        b"owned source bytes whose complete hash is checked before cached translation is served";
    std::fs::write(&path, bytes).expect("source bytes");
    let metadata = std::fs::metadata(&path).expect("source metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs() as i64;
    let probe = ProbeResult {
        duration_ms: Some(61_000),
        container: Some("mp4".into()),
        video_codec: Some("h264".into()),
        audio_streams: vec![AudioStream {
            index: 0,
            codec: "aac".into(),
            language: Some("deu".into()),
            default: true,
            ..Default::default()
        }],
        raw_json: Some(probe_json()),
        ..Default::default()
    };
    let file_id = state
        .store
        .upsert_file(
            item,
            &path.to_string_lossy(),
            bytes.len() as i64,
            mtime,
            &probe,
        )
        .await
        .expect("probed source");
    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("source read")
        .expect("source");
    Fixture {
        state,
        admin,
        viewer,
        other,
        file,
        sha256: hex::encode(Sha256::digest(bytes)),
        _root: root,
    }
}
fn input<T: serde::de::DeserializeOwned>(body: Value) -> T {
    serde_json::from_value(body).expect("request shape")
}
fn envelope_value() -> Value {
    json!({"version":1,"request_id":uuid::Uuid::new_v4().to_string(),"intent_expires_at_ms":crate::clock::clock_ms()+120_000})
}
fn create_input(fixture: &Fixture, language: &str) -> CreateRequest {
    let profile = crate::subtitle_translation::profile::selected_profile();
    input(
        json!({"version":1,"request_id":uuid::Uuid::new_v4().to_string(),"intent_expires_at_ms":crate::clock::clock_ms()+120_000,"source_size":fixture.file.size.to_string(),"source_mtime":fixture.file.mtime.to_string(),"audio_index":0,"spoken_language":language,"output_language":"en","task":"translate","model_id":profile.model_id,"profile_id":profile.id().expect("profile"),"playback_id":uuid::Uuid::new_v4().to_string(),"position_ms":0,"playback_rate":1.0,"paused":false}),
    )
}
async fn body(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private,no-cache"
    );
    assert_eq!(response.headers()[header::VARY], "Authorization");
    assert!(response.headers().contains_key(CLOCK_HEADER));
    let bytes = axum::body::to_bytes(response.into_body(), PAGE_BYTES)
        .await
        .expect("bounded body");
    serde_json::from_slice(&bytes).expect("JSON")
}
async fn refused<T>(result: Result<T, ApiError>, status: StatusCode, code: &str) {
    let error = match result {
        Ok(_) => panic!("request unexpectedly succeeded"),
        Err(error) => error,
    };
    let response = error.into_response();
    assert_eq!(response.status(), status);
    let bytes = axum::body::to_bytes(response.into_body(), PAGE_BYTES)
        .await
        .expect("error body");
    let value: Value = serde_json::from_slice(&bytes).expect("error JSON");
    assert_eq!(value["code"], code, "{value}");
}
async fn seed_operation(f: &Fixture, language: &str) -> (CreateRequest, Value) {
    let request = create_input(f, language);
    let digest = config::request_digest(
        "POST",
        &format!("/files/{}/subtitle-translation", f.file.id),
        &request,
    )
    .expect("request digest");
    let receipt = f
        .state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: f.admin.id,
            request_id: request.request_id.clone(),
            request_digest: digest,
            intent_expires_at_ms: request.intent_expires_at_ms,
            now_ms: crate::clock::clock_ms(),
            action: TranslationAction::Create {
                source: SourceRevision {
                    file_id: f.file.id,
                    source_size: f.file.size,
                    source_mtime: f.file.mtime,
                },
                profile: crate::subtitle_translation::profile::selected_profile(),
                audio_index: 0,
                spoken_language: language.into(),
                duration_ms: 61_000,
                target_node_id: f.state.node_id.clone(),
                playback_id: request.playback_id.clone(),
                position_ms: 0,
                playback_rate: 1.0,
                paused: false,
                finish: false,
                continuity_id: None,
            },
        })
        .await
        .expect("admitted operation fixture");
    assert_eq!(receipt["outcome"], "accepted");
    (request, receipt)
}
async fn claim(f: &Fixture, id: &str, kind: JobKind) -> BackgroundJob {
    let job = f
        .state
        .store
        .background_job(id)
        .await
        .expect("job read")
        .expect("queued job");
    let now = crate::clock::clock_ms();
    match f
        .state
        .store
        .claim_artifact_job(ClaimJob {
            job_id: id.into(),
            expected_revision: job.revision,
            node_id: f.state.node_id.clone(),
            boot_id: f.state.subtitle_models.boot_id.clone(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        })
        .await
        .expect("claim")
    {
        ClaimOutcome::Claimed { job } => *job,
        other => panic!("claim refused: {other:?}"),
    }
}
async fn bound(f: &Fixture, language: &str) -> RangeRecipe {
    bound_with(f, language, SourceProofKind::Sha256, &f.sha256).await
}
/// Bind a fresh operation under `proof`: the complete digest, or a
/// provisional revision key `key` attested by this node and boot.
async fn bound_with(f: &Fixture, language: &str, proof: SourceProofKind, key: &str) -> RangeRecipe {
    let (_, receipt) = seed_operation(f, language).await;
    let job = claim(
        f,
        receipt["job_id"].as_str().expect("preparation job"),
        JobKind::SubtitleTranslationPrepare,
    )
    .await;
    let source = job.supported_payload().expect("preparation payload");
    let JobPayload::SubtitleTranslationPrepare {
        file_id,
        source_size,
        source_mtime,
        operation_id,
        operation_epoch,
        profile,
        audio_index,
        spoken_language,
        duration_ms,
        ..
    } = source.clone()
    else {
        panic!("preparation payload")
    };
    let mut recipe = RangeRecipe {
        asset_id: String::new(),
        operation_id,
        operation_epoch,
        source: SourceRevision {
            file_id,
            source_size,
            source_mtime,
        },
        source_sha256: key.into(),
        source_proof: proof,
        profile,
        audio_index,
        spoken_language,
        duration_ms,
        core_index: 0,
    };
    recipe.asset_id = recipe.expected_asset_id().expect("asset identity");
    assert!(f
        .state
        .store
        .bind_translation_source(BindTranslationSource {
            token: job.token.expect("job token"),
            source,
            source_sha256: key.into(),
            proof,
            content_sha256: None,
            resolved_language: None,
            unconfirmed: false,
            local_identity: "synthetic-claimed-source-publication".into(),
            now_ms: crate::clock::clock_ms()
        })
        .await
        .expect("source binding"));
    recipe
}
async fn authorize(f: &Fixture, asset: &str) {
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match crate::http::subtitle_translation::authorize_asset_source(&f.state, asset).await {
            Ok(()) => return,
            Err(error)
                if error.code() == Some("source_verifying")
                    && tokio::time::Instant::now() < until =>
            {
                tokio::time::sleep(Duration::from_millis(5)).await
            }
            Err(error) => panic!("held source verification failed: {error:?}"),
        }
    }
}
async fn range_job(f: &Fixture, recipe: &RangeRecipe) -> BackgroundJob {
    let operation = read_rows(
        &f.state,
        f.admin.id,
        TranslationQuery::Operation {
            operation_id: recipe.operation_id.clone(),
        },
    )
    .await
    .expect("operation")
    .remove(0);
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::clock::clock_ms();
    let outcome = f
        .state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::SubtitleTranslationRange {
                file_id: f.file.id,
                recipe: recipe.clone(),
                producer_preparation_job_id: operation["preparation_job_id"]
                    .as_str()
                    .expect("producer")
                    .into(),
                target_node_id: f.state.node_id.clone(),
            },
            dedupe_key: format!("translation-http-range:{id}"),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "translation-http-test".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "e".repeat(64),
                consumer_kind: "subtitle_translation".into(),
                consumer_ref: recipe.operation_id.clone(),
                target_node_id: Some(f.state.node_id.clone()),
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue range");
    assert!(matches!(outcome, EnqueueOutcome::Accepted { .. }));
    claim(f, &id, JobKind::SubtitleTranslationRange).await
}
async fn publish(f: &Fixture, recipe: &RangeRecipe, text: &str) {
    let job = range_job(f, recipe).await;
    let token = job.token.clone().expect("range token");
    let (start_ms, end_ms) = recipe.core_bounds().expect("core bounds");
    let draft = SegmentDraft {
        asset_id: recipe.asset_id.clone(),
        core_index: recipe.core_index,
        start_ms,
        end_ms,
        cues: vec![TranslationCue {
            cue_id: cue_id(
                &recipe.asset_id,
                recipe.core_index,
                0,
                start_ms,
                start_ms + 500,
                text,
            )
            .expect("cue identity"),
            start_ms,
            end_ms: start_ms + 500,
            text: text.into(),
        }],
        provenance: ExecutionProvenance {
            engine_sha256: "b".repeat(64),
            model_sha256: recipe.profile.model_sha256.clone(),
            operation_epoch: recipe.operation_epoch,
            platform: "linux-x86_64".into(),
            profile_id: recipe.profile.id().expect("profile"),
            source_sha256: recipe.source_sha256.clone(),
            worker_fence: token.fence,
        },
    };
    assert!(f
        .state
        .store
        .publish_translation_segment(PublishTranslationSegment {
            token,
            source: job.supported_payload().expect("range payload"),
            segment: draft,
            now_ms: crate::clock::clock_ms()
        })
        .await
        .expect("atomic segment publication"));
}
fn lease_headers(lease: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        LEASE_HEADER,
        HeaderValue::from_str(lease).expect("lease header"),
    );
    headers
}
fn page_cursor(kind: &str, user: i64, asset: &str, lease: &Value) -> Cursor {
    let mut page = cursor(kind, user);
    page.asset_id = Some(asset.into());
    page.lease_id = Some(lease["lease_id"].as_str().expect("lease").into());
    page.snapshot_revision = Some(lease["revision"].as_str().expect("revision").into());
    page.after = "-1".into();
    page.window_start_ms = Some(0);
    page.window_end_ms = Some(61_000);
    page.through = Some(2);
    page
}

#[tokio::test]
async fn a_text_translation_waits_for_the_model_to_be_verified_after_a_restart() {
    use crate::{
        subtitle_text_translation::{
            manager::{worker_pass, Lane},
            TEST_WORKER_OBSERVATIONS,
        },
        subtitle_translation_app::text_worker,
    };
    use plurx_core::store::background_jobs::{EnqueueJob, JobPayload, JobRequest, JobState};
    let f = fixture().await;
    let enabled = json!({"version":1,"revision":"0","enabled":true,
        "model_id":"opus-mt-mul-en","target_language":"en"});
    f.state
        .store
        .put_setting("subtitles.text_translation.config.v1", &enabled.to_string())
        .await
        .expect("text translation on");
    let now = crate::clock::clock_ms();
    let id = uuid::Uuid::new_v4().to_string();
    f.state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::SubtitleTextTranslateArtifact {
                file_id: f.file.id,
                source_size: f.file.size,
                source_mtime: f.file.mtime,
                subtitle_index: 0,
                input_sha256: "a".repeat(64),
                source_language: "de".into(),
                target_language: "en".into(),
                engine_sha256: "e".repeat(64),
                model_id: "opus-mt-mul-en".into(),
                model_sha256: "b".repeat(64),
                adapter_contract: "candle-marian-0.11-v1".into(),
                target_node_id: f.state.node_id.clone(),
                admin_user_id: f.admin.id,
            },
            dedupe_key: "subtitle-text:restart".into(),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: format!("subtitle-text-user:{}", f.admin.id),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "d".repeat(64),
                consumer_kind: "subtitle_text_translation".into(),
                consumer_ref: "restart".into(),
                target_node_id: Some(f.state.node_id.clone()),
                deadline_ms: Some(now + 86_400_000),
                retain_identity: false,
            },
        })
        .await
        .expect("queue the translation");
    let pass = |status: &'static str| {
        let state = f.state.clone();
        async move {
            TEST_WORKER_OBSERVATIONS
                .scope(
                    vec![json!({"status":status})],
                    worker_pass(&text_worker(&state), Lane::Viewer, &Default::default()),
                )
                .await
                .expect("worker pass")
        }
    };
    let job_state = || async {
        f.state
            .store
            .background_job(&id)
            .await
            .expect("read job")
            .expect("job")
            .state
    };
    assert!(!pass("unverified_cache").await);
    assert_eq!(job_state().await, JobState::Queued);
    // Once verified it is claimed. This fixture has no subtitle to read.
    assert!(pass("verified").await);
    assert_eq!(job_state().await, JobState::Failed);
    let job = f.state.store.background_job(&id).await.expect("read job");
    let reason = job.expect("job").last_error_code.unwrap_or_default();
    assert!(
        reason.starts_with("subtitle_") || reason.starts_with("source_"),
        "{reason}"
    );
}

#[tokio::test]
async fn settings_models_and_options_project_saved_preferences_without_qualifying_a_worker() {
    let f = fixture().await;
    let saved = body(
        settings(AdminUser(f.admin.clone()), State(f.state.clone()))
            .await
            .expect("settings"),
    )
    .await;
    assert_eq!(saved["enabled"], true);
    let mut update = envelope_value();
    update["expected_revision"] = saved["revision"].clone();
    update["enabled"] = json!(false);
    update["model_id"] = Value::Null;
    update["profile_id"] = Value::Null;
    update["preferred_spoken_language"] = json!("de");
    let changed = body(
        update_settings(
            AdminUser(f.admin.clone()),
            State(f.state.clone()),
            Json(input(update.clone())),
        )
        .await
        .expect("save"),
    )
    .await;
    assert_eq!(changed["enabled"], false);
    assert_eq!(changed["preferred_spoken_language"], "de");
    let replay = body(
        update_settings(
            AdminUser(f.admin.clone()),
            State(f.state.clone()),
            Json(input(update)),
        )
        .await
        .expect("save replay"),
    )
    .await;
    assert_eq!(changed["revision"], replay["revision"]);
    let catalog = body(
        models(AdminUser(f.admin.clone()), State(f.state.clone()))
            .await
            .expect("models"),
    )
    .await;
    assert_eq!(catalog["profiles"].as_array().expect("profiles").len(), 8);
    assert_eq!(catalog["models"].as_array().expect("models").len(), 2);
    let default_profile_id = crate::subtitle_translation::profile::default_profile()
        .id()
        .expect("default profile");
    assert_eq!(catalog["default_profile_id"], default_profile_id);
    assert!(catalog["workers"]
        .as_array()
        .expect("worker observations")
        .iter()
        .all(|worker| worker["capabilities"]
            .as_array()
            .expect("capabilities")
            .iter()
            .all(|cap| cap["status"] != "verified")));
    let options_document = body(
        options(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
        )
        .await
        .expect("options"),
    )
    .await;
    assert_eq!(options_document["file_id"], f.file.id.to_string());
    assert_eq!(options_document["default_profile_id"], default_profile_id);
    assert_eq!(options_document["capability"]["supported"], true);
    assert_eq!(
        options_document["audio_tracks"][0]["normalized_language"],
        "de"
    );
    assert_eq!(options_document["audio_tracks"][0]["source_index"], 1);
    assert_eq!(options_document["permissions"]["demand"], false);
    assert_eq!(options_document["permissions"]["read"], true);
    assert!(options_document["assets"]
        .as_array()
        .expect("assets")
        .is_empty());
    refused(
        options(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(0),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    let model_jobs = f
        .state
        .store
        .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
            node_id: f.state.node_id.clone(),
            kinds: vec![JobKind::SubtitleModelOperation],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await
        .expect("model qualification queue");
    assert!(model_jobs.jobs.is_empty());
}

/// The two lanes as the daemon runs them. A finish waits for the heavy turn
/// (up to 15 s a pass) when a viewer asks: the request must reach the capacity
/// queue meanwhile, which is what makes background work yield.
#[tokio::test]
async fn a_viewers_request_reaches_the_capacity_queue_while_a_finish_waits() {
    use crate::subtitle_translation::{profile, TEST_WORKER_OBSERVATIONS};
    let f = fixture().await;
    let now = crate::clock::clock_ms();
    let finish = f
        .state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: f.admin.id,
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "a".repeat(64),
            now_ms: now,
            intent_expires_at_ms: now + 60_000,
            action: TranslationAction::Create {
                source: SourceRevision {
                    file_id: f.file.id,
                    source_size: f.file.size,
                    source_mtime: f.file.mtime,
                },
                profile: profile::selected_profile(),
                audio_index: 0,
                spoken_language: "de".into(),
                duration_ms: 61_000,
                target_node_id: f.state.node_id.clone(),
                playback_id: String::new(),
                position_ms: 0,
                playback_rate: 1.0,
                paused: false,
                finish: true,
                continuity_id: None,
            },
        })
        .await
        .expect("a finish with no viewer");
    assert_eq!(finish["outcome"], "accepted");
    let _title = f
        .state
        .transcode
        .background_heavy_gate()
        .try_acquire_owned()
        .expect("another title holds the heavy turn");
    let profile_id = profile::selected_profile().id().expect("profile");
    let state = f.state.clone();
    let worker = tokio::spawn(TEST_WORKER_OBSERVATIONS.scope(
        vec![json!({"capabilities":[{"status":"verified","profile_id":profile_id}]})],
        async move {
            let shutdown = state.shutdown.clone();
            crate::subtitle_translation_app::worker::run(state, shutdown).await;
        },
    ));
    let viewer_waits = || {
        crate::background_jobs::BackgroundAdmission::background_yield_reason(&*f.state.transcode)
    };
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(viewer_waits(), None, "a finish asks nobody to yield");

    seed_operation(&f, "fr").await;
    f.state.subtitle_models.translation.wake.notify_one();
    tokio::time::timeout(Duration::from_secs(8), async {
        while viewer_waits().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the viewer is in the queue before the finish's wait ends");
    f.state.shutdown.cancel();
    worker.await.expect("both lanes stop");
}

#[tokio::test]
async fn finishing_starts_nothing_while_a_viewers_job_can_run() {
    use crate::subtitle_translation::{manager::FinishPass, profile, TEST_WORKER_OBSERVATIONS};
    let f = fixture().await;
    let profile_id = profile::selected_profile().id().expect("profile");
    let pass = || {
        TEST_WORKER_OBSERVATIONS.scope(
            vec![json!({"capabilities":[{"status":"verified","profile_id":profile_id}]})],
            async {
                crate::subtitle_translation_app::finish_pass(&f.state, &f.state.shutdown)
                    .await
                    .expect("finish pass")
            },
        )
    };
    assert_eq!(pass().await, FinishPass::Idle);
    let (_, receipt) = seed_operation(&f, "de").await;
    let job = receipt["job_id"].as_str().expect("preparation job");
    assert_eq!(pass().await, FinishPass::Blocked);
    let waiting = f
        .state
        .store
        .background_job(job)
        .await
        .expect("job read")
        .expect("the viewer's job");
    assert_eq!(waiting.fence, 0, "left for the viewer lane: {waiting:?}");
}

#[tokio::test]
async fn create_replays_before_source_or_settings_changes_but_rechecks_current_admin_authority() {
    let f = fixture().await;
    let (request, receipt) = seed_operation(&f, "de").await;
    let expected = mutation_receipt(&receipt, "accepted").expect("safe receipt");
    let first = body(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(input(serde_json::to_value(&request).expect("input"))),
        )
        .await
        .expect("lost response replay"),
    )
    .await;
    assert_eq!(first, expected);
    f.state
        .store
        .put_setting(
            SETTINGS_KEY,
            &serde_json::to_string(&TranslationSettings::default())
                .expect("complete disabled settings fixture"),
        )
        .await
        .expect("disable");
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON
                .replace("\"from_audio\":true", "\"from_audio\":false"),
        )
        .await
        .expect("disable AI speech");
    let changed_probe = ProbeResult {
        video_codec: Some("h264".into()),
        ..Default::default()
    };
    f.state
        .store
        .upsert_file(
            f.file.item_id,
            &f.file.path.to_string_lossy(),
            f.file.size + 1,
            f.file.mtime + 1,
            &changed_probe,
        )
        .await
        .expect("scanner changed source");
    let replay = body(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(input(serde_json::to_value(&request).expect("input"))),
        )
        .await
        .expect("exact replay after changed admission"),
    )
    .await;
    assert_eq!(replay, expected);
    let mut changed = serde_json::to_value(&request).expect("input");
    changed["paused"] = json!(true);
    refused(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(input(changed)),
        )
        .await,
        StatusCode::CONFLICT,
        "request_conflict",
    )
    .await;
    let db = rusqlite::Connection::open(f._root.path().join("store.db"))
        .expect("owned fixture connection");
    db.execute("UPDATE users SET is_admin=0 WHERE id=?1", [f.admin.id])
        .expect("revoke admin");
    refused(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(request),
        )
        .await,
        StatusCode::FORBIDDEN,
        "permission_denied",
    )
    .await;
}

#[tokio::test]
async fn create_reuses_the_recipe_and_stop_releases_only_the_requesting_viewer() {
    let f = fixture().await;
    let (_, original) = seed_operation(&f, "de").await;
    let request = create_input(&f, "de");
    let playback = request.playback_id.clone();
    let created = body(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(request),
        )
        .await
        .expect("join existing recipe"),
    )
    .await;
    assert_eq!(created["operation_id"], original["operation_id"]);
    let op = created["operation_id"]
        .as_str()
        .expect("operation")
        .to_owned();
    let demand_id = created["demand_id"].as_str().expect("demand").to_owned();
    let mut demand_body = envelope_value();
    demand_body["expected_operation_epoch"] = created["operation_epoch"].clone();
    demand_body["demand_generation"] = json!("2");
    demand_body["playback_id"] = json!(playback);
    demand_body["position_ms"] = json!(30_000);
    demand_body["playback_rate"] = json!(2.0);
    demand_body["paused"] = json!(false);
    let renewed = body(
        demand(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath((op.clone(), demand_id.clone())),
            Json(input(demand_body.clone())),
        )
        .await
        .expect("demand renewal"),
    )
    .await;
    assert_eq!(renewed["outcome"], "updated");
    assert_eq!(renewed["demand_generation"], "2");
    let replay = body(
        demand(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath((op.clone(), demand_id.clone())),
            Json(input(demand_body)),
        )
        .await
        .expect("renewal replay"),
    )
    .await;
    assert_eq!(replay, renewed);
    let mut release_body = envelope_value();
    release_body["expected_operation_epoch"] = created["operation_epoch"].clone();
    release_body["demand_generation"] = json!("3");
    release_body["playback_id"] = json!(playback);
    let released = body(
        release(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath((op.clone(), demand_id)),
            Json(input(release_body)),
        )
        .await
        .expect("release viewer demand"),
    )
    .await;
    assert_eq!(released["outcome"], "released");
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON.replace("admins", "everyone"),
        )
        .await
        .expect("allow viewer demand");
    let other = seed_operation_as(&f, &f.viewer, "de").await;
    assert_eq!(other["operation_id"], op);
    assert_eq!(other["outcome"], "accepted");
    let mut stop_body = envelope_value();
    stop_body["expected_operation_epoch"] = created["operation_epoch"].clone();
    let stopped = body(
        stop(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(op.clone()),
            Json(input(stop_body.clone())),
        )
        .await
        .expect("stop root"),
    )
    .await;
    assert_eq!(stopped["outcome"], "viewer_released");
    assert_eq!(stopped["operation_epoch"], "1");
    let stopped_replay = body(
        stop(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(op.clone()),
            Json(input(stop_body)),
        )
        .await
        .expect("stop replay"),
    )
    .await;
    assert_eq!(stopped_replay, stopped);
    let observed = body(
        operation(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(op.clone()),
        )
        .await
        .expect("viewer operation"),
    )
    .await;
    assert_eq!(observed["operation_epoch"], "1");
    assert_eq!(observed["state"], "checking_source");
    assert!(observed.get("target_node_id").is_none());
    let active = f
        .state
        .store
        .read_subtitle_translation(TranslationRead {
            user_id: 0,
            now_ms: crate::clock::clock_ms(),
            query: TranslationQuery::LiveDemands {
                operation_id: op,
                operation_epoch: 1,
            },
        })
        .await
        .expect("viewer demands after Stop");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["user_id"], f.viewer.id);
}

#[tokio::test]
async fn invalid_create_and_demands_never_leave_partial_jobs_or_authority() {
    let f = fixture().await;
    let base = serde_json::to_value(create_input(&f, "de")).expect("create input");
    for (field, value) in [
        ("version", json!(2)),
        ("request_id", json!("invalid")),
        ("source_size", json!("01")),
        ("source_mtime", json!("+1")),
        ("spoken_language", json!("en")),
        ("output_language", json!("fr")),
        ("audio_index", json!(256)),
        ("position_ms", json!(-1)),
        ("playback_rate", json!(0.0)),
        ("profile_id", json!("bad")),
    ] {
        let mut bad = base.clone();
        bad[field] = value;
        refused(
            create(
                AuthUser(f.admin.clone()),
                State(f.state.clone()),
                ApiPath(f.file.id),
                Json(input(bad)),
            )
            .await,
            StatusCode::BAD_REQUEST,
            "invalid_request",
        )
        .await;
    }
    let mut expired = base.clone();
    expired["intent_expires_at_ms"] = json!(0);
    refused(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(input(expired)),
        )
        .await,
        StatusCode::GONE,
        "intent_expired",
    )
    .await;
    let mut stale = base.clone();
    stale["source_size"] = json!((f.file.size + 1).to_string());
    refused(
        create(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(input(stale)),
        )
        .await,
        StatusCode::CONFLICT,
        "source_changed",
    )
    .await;
    refused(
        create(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(input(base)),
        )
        .await,
        StatusCode::FORBIDDEN,
        "ai_subtitles_admins_only",
    )
    .await;
    let jobs = f
        .state
        .store
        .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
            node_id: f.state.node_id.clone(),
            kinds: vec![
                JobKind::SubtitleTranslationPrepare,
                JobKind::SubtitleTranslationRange,
            ],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await
        .expect("no accepted jobs");
    assert!(jobs.jobs.is_empty());
}

#[tokio::test]
async fn manifest_leases_reuse_etags_but_a_new_stop_view_cannot_be_hidden_by_not_modified() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    publish(&f, &recipe, "A & B <literal>").await;
    let first = manifest(
        AuthUser(f.viewer.clone()),
        State(f.state.clone()),
        ApiPath(recipe.asset_id.clone()),
        HeaderMap::new(),
        Query(ManifestQuery {
            position_ms: 0,
            renew_lease: None,
        }),
    )
    .await
    .expect("manifest");
    let tag = first.headers()[header::ETAG].clone();
    assert!(first.headers().contains_key(EXPIRY_HEADER));
    let first = body(first).await;
    assert_eq!(first["segments"].as_array().expect("segment refs").len(), 1);
    assert_eq!(first["coverage"][0]["start_ms"], 0);
    assert_eq!(first["coverage"][0]["end_ms"], 30_000);
    let lease = first["snapshot"]["lease_id"].as_str().expect("lease");
    let mut conditional = lease_headers(lease);
    conditional.insert(header::IF_NONE_MATCH, tag);
    let unchanged = manifest(
        AuthUser(f.viewer.clone()),
        State(f.state.clone()),
        ApiPath(recipe.asset_id.clone()),
        conditional.clone(),
        Query(ManifestQuery {
            position_ms: 0,
            renew_lease: None,
        }),
    )
    .await
    .expect("conditional manifest");
    assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
    assert!(axum::body::to_bytes(unchanged.into_body(), 16)
        .await
        .expect("empty body")
        .is_empty());
    let stopped = f
        .state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: f.admin.id,
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "d".repeat(64),
            now_ms: crate::clock::clock_ms(),
            intent_expires_at_ms: crate::clock::clock_ms() + 60_000,
            action: TranslationAction::Stop {
                operation_id: recipe.operation_id.clone(),
                expected_operation_epoch: 1,
            },
        })
        .await
        .expect("administrative root stop");
    assert_eq!(stopped["state"], "stopped");
    let changed = body(
        manifest(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            conditional,
            Query(ManifestQuery {
                position_ms: 0,
                renew_lease: None,
            }),
        )
        .await
        .expect("live Stop is visible"),
    )
    .await;
    assert_eq!(changed["operation"]["state"], "stopped");
    assert_eq!(changed["snapshot"]["lease_id"], lease);
    assert_eq!(
        changed["segments"], first["segments"],
        "accepted immutable bytes survive Stop"
    );
    let renewed = body(
        manifest(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id),
            lease_headers(lease),
            Query(ManifestQuery {
                position_ms: 0,
                renew_lease: Some(1),
            }),
        )
        .await
        .expect("explicit lease read"),
    )
    .await;
    assert_eq!(
        renewed["snapshot"]["lease_id"], lease,
        "a sufficiently fresh lease is reused without extending expiry"
    );
    assert!(
        renewed["snapshot"]["expires_in_ms"]
            .as_i64()
            .expect("remaining lease")
            <= first["snapshot"]["expires_in_ms"]
                .as_i64()
                .expect("initial remaining lease")
    );
}

/// A viewer polls cues every few seconds. Polls of an unchanged manifest
/// reuse the lease this node holds instead of writing a new one through the
/// store; a newly published core changes the manifest, so the next poll
/// leases it and its cue is readable at once. Authorization still runs on
/// every poll: replacing the source refuses the next one.
#[tokio::test]
async fn cue_polls_reuse_the_held_lease_until_a_new_core_is_published() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    publish(&f, &recipe, "first core").await;
    let poll = || {
        ai_cue_window(
            &f.state,
            f.viewer.id,
            &recipe.asset_id,
            30_000,
            0,
            60_000,
            None,
        )
    };
    let connection = rusqlite::Connection::open(f._root.path().join("store.db"))
        .expect("owned fixture connection");
    let last_read = || {
        connection
            .query_row(
                "SELECT last_read_at_ms FROM subtitle_translation_assets WHERE id=?1",
                [&recipe.asset_id],
                |row| row.get::<_, i64>(0),
            )
            .expect("asset read time")
    };
    let (cues, _) = poll().await.expect("first poll");
    assert_eq!(cues.len(), 1);
    let leased_at = last_read();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let (cues, _) = poll().await.expect("second poll");
    assert_eq!(cues.len(), 1);
    assert_eq!(
        last_read(),
        leased_at,
        "an unchanged manifest reuses the held lease: no lease write"
    );
    let second = RangeRecipe {
        core_index: 1,
        ..recipe.clone()
    };
    publish(&f, &second, "second core").await;
    let (cues, _) = poll().await.expect("poll after a new core");
    assert_eq!(
        cues.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(),
        ["first core", "second core"],
        "the new core's cue is visible on the very next poll"
    );
    assert!(last_read() > leased_at, "the new manifest was leased");
    // A held lease never stands in for the asset read: once the source is
    // replaced, the very next poll of the same asset is refused.
    poll().await.expect("a reused poll before the change");
    f.state
        .store
        .upsert_file(
            f.file.item_id,
            &f.file.path.to_string_lossy(),
            f.file.size + 1,
            f.file.mtime + 1,
            &ProbeResult {
                video_codec: Some("h264".into()),
                ..Default::default()
            },
        )
        .await
        .expect("authoritative source replacement");
    assert!(
        poll().await.is_err(),
        "the replaced source revokes the held lease's reads"
    );
}

/// Until a range covers the playhead, a viewer reads the preparation's
/// provisional captions; they are not coverage, and a published range
/// replaces exactly the part it covers.
#[tokio::test]
async fn provisional_captions_fill_the_wait_and_give_way_to_a_published_range() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    let cue =
        |start_ms, end_ms, text: &str| plurx_core::store::subtitle_translation::TranslationCue {
            cue_id: "a".repeat(64),
            start_ms,
            end_ms,
            text: text.into(),
        };
    f.state.subtitle_models.translation.heads.set(
        &recipe.operation_id,
        vec![cue(27_000, 29_000, "early"), cue(31_000, 33_000, "later")],
    );
    let poll = |head: Option<&'static str>| {
        let operation = head.map(|_| recipe.operation_id.as_str());
        ai_cue_window(
            &f.state,
            f.viewer.id,
            &recipe.asset_id,
            30_000,
            0,
            60_000,
            operation,
        )
    };
    let texts = |cues: &[plurx_core::store::subtitle_translation::TranslationCue]| {
        cues.iter().map(|cue| cue.text.clone()).collect::<Vec<_>>()
    };
    let (cues, covered) = poll(Some("head")).await.expect("provisional poll");
    assert_eq!(texts(&cues), ["early", "later"]);
    assert_eq!(covered, None, "provisional captions are not coverage");
    assert!(
        poll(None).await.expect("saved-track poll").0.is_empty(),
        "a reader that does not ask for them never sees them"
    );
    publish(&f, &recipe, "published").await;
    let (cues, covered) = poll(Some("head")).await.expect("poll after the range");
    assert_eq!(texts(&cues), ["published", "later"]);
    assert_eq!(covered, Some((0, 30_000)));
}

/// A held lease the store has since removed (cleanup, or a discarded
/// asset) is acquired again, not served as an empty poll.
#[tokio::test]
async fn a_cue_poll_reacquires_a_held_lease_the_store_removed() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    publish(&f, &recipe, "first core").await;
    let poll = || {
        ai_cue_window(
            &f.state,
            f.viewer.id,
            &recipe.asset_id,
            30_000,
            0,
            60_000,
            None,
        )
    };
    assert_eq!(poll().await.expect("first poll").0.len(), 1);
    let connection = rusqlite::Connection::open(f._root.path().join("store.db"))
        .expect("owned fixture connection");
    let removed = connection
        .execute(
            "DELETE FROM subtitle_translation_read_leases WHERE asset_id=?1",
            [&recipe.asset_id],
        )
        .expect("store-side lease removal");
    assert_eq!(removed, 1);
    let (cues, _) = poll().await.expect("poll after removal");
    assert_eq!(cues.len(), 1, "a fresh lease serves the cue");
}

#[tokio::test]
async fn leased_segments_and_pages_are_bound_to_account_asset_revision_and_actual_bytes() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    publish(&f, &recipe, "Raw <b> text & punctuation").await;
    let document = body(
        manifest(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            HeaderMap::new(),
            Query(ManifestQuery {
                position_ms: 0,
                renew_lease: None,
            }),
        )
        .await
        .expect("manifest"),
    )
    .await;
    let snapshot = &document["snapshot"];
    let headers = lease_headers(snapshot["lease_id"].as_str().expect("lease"));
    let segment_id = document["segments"][0]["segment_id"]
        .as_str()
        .expect("segment")
        .to_owned();
    let wire = segment(
        AuthUser(f.viewer.clone()),
        State(f.state.clone()),
        ApiPath((recipe.asset_id.clone(), segment_id.clone())),
        headers.clone(),
    )
    .await
    .expect("immutable segment");
    let bytes = axum::body::to_bytes(wire.into_body(), PAGE_BYTES)
        .await
        .expect("raw bytes");
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        document["segments"][0]["digest"]
    );
    let decoded: Value = serde_json::from_slice(&bytes).expect("segment JSON");
    assert_eq!(decoded["cues"][0]["text"], "Raw <b> text & punctuation");
    let (cues, coverage_range) = ai_cue_window(
        &f.state,
        f.viewer.id,
        &recipe.asset_id,
        30_000,
        0,
        30_000,
        None,
    )
    .await
    .expect("unified cue window");
    assert_eq!(coverage_range, Some((0, 30_000)));
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "Raw <b> text & punctuation");
    let coverage_cursor = page_cursor("coverage", f.viewer.id, &recipe.asset_id, snapshot);
    let covered = body(
        coverage(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            headers.clone(),
            Query(PageQuery {
                cursor: encode_cursor(&coverage_cursor).expect("cursor"),
            }),
        )
        .await
        .expect("coverage page"),
    )
    .await;
    assert_eq!(covered["entries"][0]["end_ms"], 30_000);
    let segment_cursor = page_cursor("segments", f.viewer.id, &recipe.asset_id, snapshot);
    let segments = body(
        segments(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            headers.clone(),
            Query(PageQuery {
                cursor: encode_cursor(&segment_cursor).expect("cursor"),
            }),
        )
        .await
        .expect("segments page"),
    )
    .await;
    assert_eq!(segments["entries"][0]["segment_id"], segment_id);
    refused(
        segment(
            AuthUser(f.other.clone()),
            State(f.state.clone()),
            ApiPath((recipe.asset_id.clone(), segment_id.clone())),
            headers.clone(),
        )
        .await,
        StatusCode::GONE,
        "translation_snapshot_expired",
    )
    .await;
    refused(
        segment(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath((recipe.asset_id.clone(), segment_id.clone())),
            HeaderMap::new(),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    refused(
        segment(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath((recipe.asset_id.clone(), "f".repeat(64))),
            headers.clone(),
        )
        .await,
        StatusCode::NOT_FOUND,
        "segment_unavailable",
    )
    .await;
    let mut stale = coverage_cursor.clone();
    stale.snapshot_revision = Some("999".into());
    refused(
        coverage(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            headers.clone(),
            Query(PageQuery {
                cursor: encode_cursor(&stale).expect("cursor"),
            }),
        )
        .await,
        StatusCode::GONE,
        "translation_snapshot_expired",
    )
    .await;
    refused(
        coverage(
            AuthUser(f.other.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            headers.clone(),
            Query(PageQuery {
                cursor: encode_cursor(&coverage_cursor).expect("cursor"),
            }),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    let connection = rusqlite::Connection::open(f._root.path().join("store.db"))
        .expect("owned fixture connection");
    connection
        .execute(
            "UPDATE subtitle_translation_segments SET body='{}' WHERE segment_id=?1",
            [&segment_id],
        )
        .expect("corrupted stored bytes");
    assert!(matches!(
        ai_cue_window(
            &f.state,
            f.viewer.id,
            &recipe.asset_id,
            30_000,
            0,
            30_000,
            None
        )
        .await,
        Err(ApiError::Internal(_))
    ));
    refused(
        segment(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath((recipe.asset_id, segment_id)),
            headers,
        )
        .await,
        StatusCode::SERVICE_UNAVAILABLE,
        "segment_unavailable",
    )
    .await;
}

#[tokio::test]
async fn failed_range_projection_retry_and_stale_failure_pages_use_the_live_view_fence() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    let job = range_job(&f, &recipe).await;
    f.state
        .store
        .settle_job(SettleJob {
            token: job.token.expect("claim token"),
            settlement: JobSettlement::Fail {
                error_code: "inference_failed".into(),
            },
            now_ms: crate::clock::clock_ms(),
        })
        .await
        .expect("range failure");
    let operation = body(
        operation(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.operation_id.clone()),
        )
        .await
        .expect("failure projection"),
    )
    .await;
    assert_eq!(operation["state"], "partial");
    assert_eq!(operation["failed_ranges"][0]["reason"], "inference_failed");
    let document = body(
        manifest(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.asset_id.clone()),
            HeaderMap::new(),
            Query(ManifestQuery {
                position_ms: 0,
                renew_lease: None,
            }),
        )
        .await
        .expect("partial manifest"),
    )
    .await;
    let snapshot = &document["snapshot"];
    let headers = lease_headers(snapshot["lease_id"].as_str().expect("lease"));
    let mut page = page_cursor("failures", f.viewer.id, &recipe.asset_id, snapshot);
    page.operation_id = Some(recipe.operation_id.clone());
    page.epoch = Some(operation["operation_epoch"].as_str().expect("epoch").into());
    page.view_revision = Some(operation["view_revision"].as_str().expect("view").into());
    let pages = body(
        failed_ranges(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.operation_id.clone()),
            headers.clone(),
            Query(PageQuery {
                cursor: encode_cursor(&page).expect("cursor"),
            }),
        )
        .await
        .expect("failure page"),
    )
    .await;
    assert_eq!(pages["entries"].as_array().expect("failures").len(), 1);
    let mut retry_input = envelope_value();
    retry_input["scope"] = json!("range");
    retry_input["expected_operation_epoch"] = operation["operation_epoch"].clone();
    retry_input["expected_operation_state"] = json!("partial");
    retry_input["core_index"] = json!(0);
    retry_input["expected_range_revision"] =
        operation["failed_ranges"][0]["range_revision"].clone();
    retry_input["expected_range_state"] = json!("failed");
    retry_input["playback_id"] = json!(uuid::Uuid::new_v4().to_string());
    retry_input["position_ms"] = json!(0);
    retry_input["playback_rate"] = json!(1.0);
    retry_input["paused"] = json!(false);
    let retried = body(
        retry(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(recipe.operation_id.clone()),
            Json(input(retry_input)),
        )
        .await
        .expect("retry selected failed range"),
    )
    .await;
    assert_eq!(retried["outcome"], "range_retry_queued");
    assert_eq!(retried["core_index"], 0);
    assert!(retried["job_id"].is_string());
    refused(
        failed_ranges(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.operation_id.clone()),
            headers,
            Query(PageQuery {
                cursor: encode_cursor(&page).expect("old cursor"),
            }),
        )
        .await,
        StatusCode::GONE,
        "translation_snapshot_expired",
    )
    .await;
}

#[tokio::test]
async fn asset_pages_are_bound_to_the_file_and_viewer_and_source_changes_revoke_cached_reads() {
    let f = fixture().await;
    let recipe = bound(&f, "de").await;
    authorize(&f, &recipe.asset_id).await;
    let options = body(
        options(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
        )
        .await
        .expect("asset options"),
    )
    .await;
    assert_eq!(options["assets"].as_array().expect("assets").len(), 1);
    let mut page = cursor("assets", f.viewer.id);
    page.file_id = Some(f.file.id.to_string());
    page.after = recipe.asset_id.clone();
    let encoded = encode_cursor(&page).expect("asset page cursor");
    let last = body(
        assets(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Query(PageQuery {
                cursor: encoded.clone(),
            }),
        )
        .await
        .expect("end of assets"),
    )
    .await;
    assert!(last["entries"].as_array().expect("entries").is_empty());
    assert!(last["next_cursor"].is_null());
    refused(
        assets(
            AuthUser(f.other.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Query(PageQuery { cursor: encoded }),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    page.file_id = Some((f.file.id + 1).to_string());
    refused(
        assets(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Query(PageQuery {
                cursor: encode_cursor(&page).expect("cursor"),
            }),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    f.state
        .store
        .upsert_file(
            f.file.item_id,
            &f.file.path.to_string_lossy(),
            f.file.size + 1,
            f.file.mtime + 1,
            &ProbeResult {
                video_codec: Some("h264".into()),
                ..Default::default()
            },
        )
        .await
        .expect("authoritative source replacement");
    // LIVE_ASSET's canonical size/mtime predicate hides this old asset
    // before authorize_asset_source can obtain a source to recheck. Preserve
    // that ordinary absence response rather than exposing obsolete metadata.
    assert!(read_rows(
        &f.state,
        f.viewer.id,
        TranslationQuery::Asset {
            asset_id: recipe.asset_id.clone()
        },
    )
    .await
    .expect("canonical asset visibility")
    .is_empty());
    let absent = match manifest(
        AuthUser(f.viewer.clone()),
        State(f.state.clone()),
        ApiPath(recipe.asset_id),
        HeaderMap::new(),
        Query(ManifestQuery {
            position_ms: 0,
            renew_lease: None,
        }),
    )
    .await
    {
        Ok(_) => panic!("replaced source must not expose its stale cached asset"),
        Err(error) => error.into_response(),
    };
    assert_eq!(absent.status(), StatusCode::NOT_FOUND);
    let bytes = axum::body::to_bytes(absent.into_body(), PAGE_BYTES)
        .await
        .expect("ordinary absence body");
    let absent: Value = serde_json::from_slice(&bytes).expect("absence JSON");
    assert_eq!(absent, json!({"error":"translation asset not found"}));
    refused(
        operation(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(recipe.operation_id),
        )
        .await,
        StatusCode::CONFLICT,
        "source_changed",
    )
    .await;
}

#[tokio::test]
async fn asset_listing_continues_after_sixteen_entries_without_duplicates_or_account_reuse() {
    let f = fixture().await;
    let mut expected = std::collections::BTreeSet::new();
    for language in [
        "de", "fr", "es", "it", "pt", "nl", "da", "sv", "no", "fi", "pl", "cs", "sk", "ro", "hu",
        "tr", "uk",
    ] {
        let recipe = bound(&f, language).await;
        expected.insert(recipe.asset_id);
        // End each owned demand so this pagination fixture respects the real
        // four-live-demands-per-user limit rather than changing that limit.
        let now = crate::clock::clock_ms();
        let stopped = f
            .state
            .store
            .mutate_subtitle_translation(TranslationMutation {
                user_id: f.admin.id,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: uuid::Uuid::new_v4().simple().to_string().repeat(2),
                intent_expires_at_ms: now + 120_000,
                now_ms: now,
                action: TranslationAction::Stop {
                    operation_id: recipe.operation_id,
                    expected_operation_epoch: 1,
                },
            })
            .await
            .expect("release fixture demand through Stop");
        assert_eq!(stopped["outcome"], "accepted");
    }
    let first = body(
        options(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
        )
        .await
        .expect("first asset page"),
    )
    .await;
    assert_eq!(first["assets"].as_array().expect("first page").len(), 16);
    let cursor = first["assets_next_cursor"]
        .as_str()
        .expect("seventeenth asset has a cursor")
        .to_owned();
    let second = body(
        assets(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Query(PageQuery {
                cursor: cursor.clone(),
            }),
        )
        .await
        .expect("second asset page"),
    )
    .await;
    assert_eq!(second["entries"].as_array().expect("last page").len(), 1);
    assert!(second["next_cursor"].is_null());
    let all = first["assets"]
        .as_array()
        .expect("first")
        .iter()
        .chain(second["entries"].as_array().expect("second"))
        .map(|asset| {
            asset["asset_id"]
                .as_str()
                .expect("asset identity")
                .to_owned()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(all, expected);
    refused(
        assets(
            AuthUser(f.other.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Query(PageQuery { cursor }),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
}

async fn seed_operation_as(f: &Fixture, user: &User, language: &str) -> Value {
    let request = create_input(f, language);
    let digest = config::request_digest(
        "POST",
        &format!("/files/{}/subtitle-translation", f.file.id),
        &request,
    )
    .expect("request digest");
    f.state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: user.id,
            request_id: request.request_id.clone(),
            request_digest: digest,
            intent_expires_at_ms: request.intent_expires_at_ms,
            now_ms: crate::clock::clock_ms(),
            action: TranslationAction::Create {
                source: SourceRevision {
                    file_id: f.file.id,
                    source_size: f.file.size,
                    source_mtime: f.file.mtime,
                },
                profile: crate::subtitle_translation::profile::selected_profile(),
                audio_index: 0,
                spoken_language: language.into(),
                duration_ms: 61_000,
                target_node_id: f.state.node_id.clone(),
                playback_id: request.playback_id.clone(),
                position_ms: 0,
                playback_rate: 1.0,
                paused: false,
                finish: false,
                continuity_id: None,
            },
        })
        .await
        .expect("operation fixture")
}

/// AI subtitles T2: a non-admin may start progressive work only when
/// `subtitles.ai.v1` says everyone (403 otherwise), and holds at most two
/// active operations; a third new start is 429 while joining an operation
/// already running is not counted.
#[tokio::test]
async fn non_admin_create_needs_who_everyone_and_is_bounded_to_two_active_operations() {
    let f = fixture().await;
    refused(
        create(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(create_input(&f, "de")),
        )
        .await,
        StatusCode::FORBIDDEN,
        "ai_subtitles_admins_only",
    )
    .await;
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON
                .replace("\"who\":\"admins\"", "\"who\":\"everyone\""),
        )
        .await
        .expect("everyone");
    for language in ["de", "fr"] {
        let receipt = seed_operation_as(&f, &f.viewer, language).await;
        assert_eq!(receipt["outcome"], "accepted", "{receipt}");
    }
    refused(
        create(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(create_input(&f, "es")),
        )
        .await,
        StatusCode::TOO_MANY_REQUESTS,
        "ai_subtitles_busy",
    )
    .await;
    let joined = body(
        create(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            Json(create_input(&f, "de")),
        )
        .await
        .expect("joining a running operation is not a new start"),
    )
    .await;
    assert!(joined["operation_id"].is_string(), "{joined}");
    // An admin's new start passes the per-user bound and the `who` check; in
    // this fixture it then stops at worker selection, never at the bound.
    let admin = create(
        AuthUser(f.admin.clone()),
        State(f.state.clone()),
        ApiPath(f.file.id),
        Json(create_input(&f, "es")),
    )
    .await;
    if let Err(error) = admin {
        assert_ne!(error.code(), Some("ai_subtitles_busy"), "{error:?}");
        assert_ne!(error.code(), Some("ai_subtitles_admins_only"), "{error:?}");
    }
}

#[tokio::test]
async fn ai_audio_start_and_heartbeat_recover_a_removed_producer() {
    use crate::{
        http::ai_subtitles::routes,
        subtitle_translation::{profile, TEST_WORKER_OBSERVATIONS},
    };
    enum Recovery {
        Start,
        Heartbeat,
        Unattended,
    }
    for recovery in [Recovery::Start, Recovery::Heartbeat, Recovery::Unattended] {
        let f = fixture().await;
        let requester = if matches!(recovery, Recovery::Unattended) {
            let settings = crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON
                .replace(r#""ahead_of_time":false"#, r#""ahead_of_time":true"#);
            f.state
                .store
                .put_setting("subtitles.ai.v1", &settings)
                .await
                .expect("enable library generation");
            0
        } else {
            f.admin.id
        };
        let playback = uuid::Uuid::new_v4().to_string();
        let profile = profile::default_profile();
        let verified = vec![
            json!({"eligible":true,"capabilities":[{"status":"verified","profile_id":profile.id().expect("registered profile")}]}),
        ];
        let now = crate::clock::clock_ms();
        let old = f
            .state
            .store
            .mutate_subtitle_translation(TranslationMutation {
                user_id: requester,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "a".repeat(64),
                now_ms: now,
                intent_expires_at_ms: now + 60_000,
                action: TranslationAction::Create {
                    source: SourceRevision {
                        file_id: f.file.id,
                        source_size: f.file.size,
                        source_mtime: f.file.mtime,
                    },
                    profile,
                    audio_index: 0,
                    spoken_language: "de".into(),
                    duration_ms: 61_000,
                    target_node_id: "removed-node".into(),
                    playback_id: String::new(),
                    position_ms: 0,
                    playback_rate: 1.0,
                    paused: false,
                    finish: true,
                    continuity_id: None,
                },
            })
            .await
            .expect("create a finish on the removed producer");
        assert_eq!(old["outcome"], "accepted");
        if matches!(recovery, Recovery::Unattended) {
            TEST_WORKER_OBSERVATIONS
                .scope(
                    verified,
                    crate::subtitle_translation_app::reconcile_peer_finishes(&f.state),
                )
                .await
                .expect("recover scheduled finish with no viewer or heartbeat");
        } else {
            let start = routes::start(
                AuthUser(f.admin.clone()),
                State(f.state.clone()),
                ApiPath(f.file.id),
                Json(input(
                    json!({"request_id":uuid::Uuid::new_v4().to_string(),"target":"en",
                "route":"audio","audio_index":0,"spoken_language":"de","playback_id":playback}),
                )),
            );
            // Only the local model observation is synthetic; both routes use the
            // real peer directory, source-access check, Store CAS and job queue.
            let started = TEST_WORKER_OBSERVATIONS
                .scope(
                    if matches!(recovery, Recovery::Start) {
                        verified.clone()
                    } else {
                        vec![]
                    },
                    start,
                )
                .await
                .expect("join existing audio operation")
                .0;
            if matches!(recovery, Recovery::Heartbeat) {
                assert_eq!(
                    f.state
                        .store
                        .background_job(old["job_id"].as_str().expect("original preparation ID"))
                        .await
                        .expect("read original preparation")
                        .expect("original preparation exists")
                        .state,
                    plurx_core::store::background_jobs::JobState::Queued
                );
                let _ = TEST_WORKER_OBSERVATIONS
                .scope(
                    verified,
                    routes::update_viewer(
                        AuthUser(f.admin.clone()),
                        State(f.state.clone()),
                        ApiPath(started["id"].as_str().expect("joined intent ID").into()),
                        Json(input(
                            json!({"playback_id":playback,"position_ms":500,"playback_rate":1.0}),
                        )),
                    ),
                )
                .await
                .expect("heartbeat from the newly qualified receiver");
            }
        }
        let op = f
            .state
            .store
            .read_subtitle_translation(TranslationRead {
                user_id: f.admin.id,
                now_ms: crate::clock::clock_ms(),
                query: TranslationQuery::Operation {
                    operation_id: old["operation_id"]
                        .as_str()
                        .expect("original operation ID")
                        .into(),
                },
            })
            .await
            .expect("read current producer")
            .pop()
            .expect("current producer exists");
        assert_eq!(op["target_node_id"], f.state.node_id);
        assert_eq!(op["operation_epoch"], old["operation_epoch"]);
        assert_ne!(op["preparation_job_id"], old["job_id"]);
        assert_eq!(op["preparation_state"], "queued");
        assert_eq!(
            f.state
                .store
                .background_job(old["job_id"].as_str().expect("original preparation ID"))
                .await
                .expect("read original preparation")
                .expect("original preparation exists")
                .state,
            plurx_core::store::background_jobs::JobState::Cancelled
        );
    }
}

/// Owner, 2026-12-19: AI subtitle work never stays on the learner. A voter
/// pulls an operation off a learner even while the learner answers as a
/// fresh, accepting owner (an older binary that still claims the work). A
/// fresh voter incumbent keeps it, so the two never trade it in steady
/// state. A learner's own reconcile never takes an operation over. The
/// library sweep's finish recovery moves it the same way, and a failed
/// roster read defers rather than guessing.
#[tokio::test]
async fn ai_audio_work_moves_off_a_learner_and_never_onto_one() {
    use crate::cluster::ClusterError;
    use crate::subtitle_translation::{
        manager, profile, Manager, TranslationOwners, TEST_WORKER_OBSERVATIONS,
    };
    use plurx_core::cluster::coordination::ClusterJobAuthority;

    /// The incumbent always answers as fresh and accepting; only its
    /// membership role differs; `None` is a failed roster read.
    struct Roster {
        incumbent_is_learner: Option<bool>,
    }
    #[async_trait::async_trait]
    impl TranslationOwners for Roster {
        async fn owner(
            &self,
            _: &str,
        ) -> Result<Option<crate::subtitle_models::OwnerAvailability>, ClusterError> {
            Ok(Some(crate::subtitle_models::OwnerAvailability {
                accepting_work: true,
                observed_at_ms: crate::clock::clock_ms(),
            }))
        }
        async fn learner(&self, _: &str) -> Result<bool, ClusterError> {
            self.incumbent_is_learner.ok_or_else(ClusterError::for_test)
        }
    }
    /// The execution authority a committed, ready learner has.
    struct LearnerAuthority;
    #[plurx_core::cluster::coordination::cluster_job_async_trait]
    impl ClusterJobAuthority for LearnerAuthority {
        async fn may_run_cluster_jobs(&self) -> bool {
            false
        }
        async fn may_execute_job(&self, kind: JobKind) -> bool {
            kind.permits_learner_execution()
        }
    }

    // (incumbent is a learner, this node is a learner, sweep path, moves here)
    for (incumbent_is_learner, local_is_learner, sweep, moves) in [
        (Some(true), false, false, true),
        (Some(false), false, false, false),
        (Some(true), true, false, false),
        (Some(true), false, true, true),
        (None, false, false, false),
        (None, false, true, false),
    ] {
        let f = fixture().await;
        let profile = profile::default_profile();
        let verified = vec![
            json!({"eligible":true,"capabilities":[{"status":"verified","profile_id":profile.id().expect("registered profile")}]}),
        ];
        let now = crate::clock::clock_ms();
        let created = f
            .state
            .store
            .mutate_subtitle_translation(TranslationMutation {
                user_id: f.admin.id,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "a".repeat(64),
                now_ms: now,
                intent_expires_at_ms: now + 60_000,
                action: TranslationAction::Create {
                    source: SourceRevision {
                        file_id: f.file.id,
                        source_size: f.file.size,
                        source_mtime: f.file.mtime,
                    },
                    profile,
                    audio_index: 0,
                    spoken_language: "de".into(),
                    duration_ms: 61_000,
                    target_node_id: "peer-node".into(),
                    playback_id: String::new(),
                    position_ms: 0,
                    playback_rate: 1.0,
                    paused: false,
                    finish: true,
                    continuity_id: None,
                },
            })
            .await
            .expect("create an operation on the peer");
        assert_eq!(created["outcome"], "accepted", "{created}");
        let operation_id = created["operation_id"].as_str().expect("operation ID");
        let mut worker = crate::subtitle_translation_app::local_worker(&f.state);
        if local_is_learner {
            worker.authority = Arc::new(LearnerAuthority);
        }
        let roster = Roster {
            incumbent_is_learner,
        };
        let inputs = Manager {
            worker,
            owners: &roster,
        };
        if sweep {
            TEST_WORKER_OBSERVATIONS
                .scope(verified, manager::reconcile_peer_finishes(&inputs))
                .await
                .expect("finish recovery pass");
        } else {
            TEST_WORKER_OBSERVATIONS
                .scope(
                    verified,
                    manager::reconcile_after_demand(&inputs, operation_id, f.admin.id),
                )
                .await;
        }
        let op = f
            .state
            .store
            .read_subtitle_translation(TranslationRead {
                user_id: f.admin.id,
                now_ms: crate::clock::clock_ms(),
                query: TranslationQuery::Operation {
                    operation_id: operation_id.into(),
                },
            })
            .await
            .expect("read current producer")
            .pop()
            .expect("current producer exists");
        let expected = if moves {
            f.state.node_id.as_str()
        } else {
            "peer-node"
        };
        assert_eq!(
            op["target_node_id"], expected,
            "incumbent learner {incumbent_is_learner:?}, local learner {local_is_learner}, sweep {sweep}"
        );
    }
}

/// A live producer can be busy with other heavy work for hours. An idle node
/// takes the longest-waiting finish from it, one per sweep, and leaves every
/// finish that is recent, watched or running, or that it has no room for.
#[tokio::test]
async fn an_idle_node_takes_a_finish_that_waits_on_a_busy_peer() {
    use crate::cluster::ClusterError;
    use crate::subtitle_translation::{
        manager, profile, Manager, TranslationOwners, TEST_WORKER_OBSERVATIONS,
    };

    /// The peer always answers as a fresh, accepting voter.
    struct LiveVoter;
    #[async_trait::async_trait]
    impl TranslationOwners for LiveVoter {
        async fn owner(
            &self,
            _: &str,
        ) -> Result<Option<crate::subtitle_models::OwnerAvailability>, ClusterError> {
            Ok(Some(crate::subtitle_models::OwnerAvailability {
                accepting_work: true,
                observed_at_ms: crate::clock::clock_ms(),
            }))
        }
        async fn learner(&self, _: &str) -> Result<bool, ClusterError> {
            Ok(false)
        }
    }
    async fn create(
        f: &Fixture,
        language: &str,
        node: &str,
        minutes_ago: i64,
        playback: &str,
    ) -> Value {
        let now = crate::clock::clock_ms() - minutes_ago * 60_000;
        let created = f
            .state
            .store
            .mutate_subtitle_translation(TranslationMutation {
                user_id: f.admin.id,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "a".repeat(64),
                now_ms: now,
                intent_expires_at_ms: now + 60_000,
                action: TranslationAction::Create {
                    source: SourceRevision {
                        file_id: f.file.id,
                        source_size: f.file.size,
                        source_mtime: f.file.mtime,
                    },
                    profile: profile::default_profile(),
                    audio_index: 0,
                    spoken_language: language.into(),
                    duration_ms: 61_000,
                    target_node_id: node.into(),
                    playback_id: playback.into(),
                    position_ms: 0,
                    playback_rate: 1.0,
                    paused: false,
                    finish: true,
                    continuity_id: None,
                },
            })
            .await
            .expect("create a requested finish");
        assert_eq!(created["outcome"], "accepted", "{created}");
        created
    }
    async fn run_on_peer(f: &Fixture, job_id: &str) {
        let job = f
            .state
            .store
            .background_job(job_id)
            .await
            .expect("read the preparation")
            .expect("preparation exists");
        let now = crate::clock::clock_ms();
        let claim = f
            .state
            .store
            .claim_job(ClaimJob {
                job_id: job.id,
                expected_revision: job.revision,
                node_id: "peer-node".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleTranslationPrepare,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            })
            .await
            .expect("claim on the peer");
        assert!(
            matches!(
                claim,
                plurx_core::store::background_jobs::ClaimOutcome::Claimed { .. }
            ),
            "{claim:?}"
        );
    }
    /// One caption segment under the peer's node-local proof, with or without
    /// the whole-file digest that lets another node adopt it.
    fn publish_on_peer(f: &Fixture, id: &str, minutes_ago: i64, promoted: bool) {
        let asset = hex::encode(Sha256::digest(id));
        let at = crate::clock::clock_ms() - minutes_ago * 60_000;
        let digest = promoted.then(|| "d".repeat(64));
        let db =
            rusqlite::Connection::open(f._root.path().join("store.db")).expect("fixture store");
        db.execute(
            "INSERT INTO subtitle_translation_assets(id,operation_id,file_id,source_json,source_sha256,source_proof_kind,promoted_sha256,profile_json,profile_id,audio_index,spoken_language,duration_ms,core_count,manifest_revision,created_at_ms,last_read_at_ms)
 SELECT ?1,id,file_id,source_json,?1,'local',?2,profile_json,?1,audio_index,spoken_language,duration_ms,3,1,?3,?3 FROM subtitle_translation_operations WHERE id=?4",
            rusqlite::params![asset, digest, at, id],
        )
        .expect("provisional asset");
        db.execute(
            "INSERT INTO subtitle_translation_segments(asset_id,core_index,segment_id,publication_id,digest,body,start_ms,end_ms,accepted_revision,created_at_ms) VALUES(?1,0,?1,?1,?1,'{}',0,1000,1,?2)",
            rusqlite::params![asset, at],
        )
        .expect("published segment");
        db.execute(
            "UPDATE subtitle_translation_operations SET asset_id=?1 WHERE id=?2",
            rusqlite::params![asset, id],
        )
        .expect("bind the asset");
    }
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Case {
        Waiting,
        Recent,
        Watched,
        Running,
        HeavyTurnTaken,
        OwnWork,
        Transferable,
        Untransferable,
        UntransferableForHours,
    }
    for case in [
        Case::Waiting,
        Case::Recent,
        Case::Watched,
        Case::Running,
        Case::HeavyTurnTaken,
        Case::OwnWork,
        Case::Transferable,
        Case::Untransferable,
        Case::UntransferableForHours,
    ] {
        let f = fixture().await;
        let age = match case {
            Case::Recent => 29,
            Case::UntransferableForHours => 122,
            _ => 32,
        };
        let newer = create(&f, "fr", "peer-node", age - 1, "").await;
        let older = create(&f, "de", "peer-node", age, "").await;
        let mut held = None;
        match case {
            Case::Watched => {
                for language in ["fr", "de"] {
                    let playback = uuid::Uuid::new_v4().to_string();
                    create(&f, language, "peer-node", 0, &playback).await;
                }
            }
            Case::Running => {
                let id = older["job_id"].as_str().expect("preparation ID");
                run_on_peer(&f, id).await;
            }
            Case::HeavyTurnTaken => {
                held = Some(
                    f.state
                        .transcode
                        .background_heavy_gate()
                        .try_acquire_owned()
                        .expect("take this node's heavy turn"),
                );
            }
            Case::OwnWork => {
                create(&f, "es", &f.state.node_id, 0, "").await;
            }
            Case::Transferable | Case::Untransferable | Case::UntransferableForHours => {
                for op in [&newer, &older] {
                    let id = op["operation_id"].as_str().expect("operation ID");
                    publish_on_peer(&f, id, age, case == Case::Transferable);
                }
            }
            Case::Waiting | Case::Recent => {}
        }
        {
            let inputs = Manager {
                worker: crate::subtitle_translation_app::local_worker(&f.state),
                owners: &LiveVoter,
            };
            let verified = vec![
                json!({"eligible":true,"capabilities":[{"status":"verified","profile_id":profile::default_profile().id().expect("registered profile")}]}),
            ];
            TEST_WORKER_OBSERVATIONS
                .scope(verified, manager::reconcile_peer_finishes(&inputs))
                .await
                .expect("finish recovery pass");
        }
        let mut producers = Vec::new();
        for op in [&older, &newer] {
            let row = f
                .state
                .store
                .read_subtitle_translation(TranslationRead {
                    user_id: f.admin.id,
                    now_ms: crate::clock::clock_ms(),
                    query: TranslationQuery::Operation {
                        operation_id: op["operation_id"].as_str().expect("operation ID").into(),
                    },
                })
                .await
                .expect("read the producer")
                .pop()
                .expect("operation exists");
            producers.push(row["target_node_id"].as_str().expect("producer").to_owned());
        }
        let here = f.state.node_id.as_str();
        // A running finish is left alone, and the next one in line moves.
        let expected = match case {
            Case::Waiting | Case::Transferable | Case::UntransferableForHours => {
                [here, "peer-node"]
            }
            Case::Running => ["peer-node", here],
            _ => ["peer-node", "peer-node"],
        };
        assert_eq!(producers, expected, "{case:?}");
        drop(held);
    }
}

#[tokio::test]
async fn scheduled_provider_search_and_cursor_respect_backoff_and_service_receipt_quota() {
    use crate::subtitle_translation::{profile, TEST_WORKER_OBSERVATIONS};
    use crate::subtitle_translation_app::schedule;
    use std::cell::Cell;
    for rate_limited in [false, true] {
        let f = fixture().await;
        let settings = crate::ai_subtitles::settings::Settings {
            ahead_of_time: true,
            translate_text: false,
            ..serde_json::from_str(crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON)
                .expect("initial settings")
        };
        f.state
            .store
            .put_setting(
                "subtitles.ai.v1",
                &serde_json::to_string(&settings).expect("settings"),
            )
            .await
            .expect("enable scheduler");
        f.state
            .store
            .put_setting("subtitles.opensubtitles.api_key", "unused-test-provider")
            .await
            .expect("configure test provider");
        let db =
            rusqlite::Connection::open(f._root.path().join("store.db")).expect("fixture store");
        let start_ms = crate::clock::clock_ms();
        db.execute("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1016)
          INSERT INTO subtitle_translation_requests SELECT 0,'scheduled-test-'||i,printf('%064d',0),'{}',?1-120000,?1+604800000 FROM n",[start_ms]).expect("fill scheduled receipt allowance");
        let lease = f
            .state
            .jobs
            .acquire_job(crate::subtitle_downloads::AUTOMATIC_LEASE.into())
            .await
            .expect("lease request")
            .expect("scheduler lease");
        let verified = vec![
            json!({"eligible":true,"capabilities":[{"status":"verified","profile_id":profile::default_profile().id().expect("registered profile")}]}),
        ];
        let calls = Cell::new(0);
        let search = |_: i64| {
            calls.set(calls.get() + 1);
            std::future::ready(if rate_limited {
                Err(ApiError::TypedRetry {
                    status: StatusCode::TOO_MANY_REQUESTS,
                    code: "subtitle_provider_quota",
                    message: "try later".into(),
                    retry_after_seconds: 7200,
                })
            } else {
                Ok(())
            })
        };
        let pass = || {
            TEST_WORKER_OBSERVATIONS.scope(
                verified.clone(),
                schedule::sweep_with_lease(&f.state, &lease, &f.state.shutdown, &settings, search),
            )
        };
        for _ in 0..3 {
            pass().await.expect("run scheduled page");
            assert!(f
                .state
                .store
                .get_setting("subtitles.ai.schedule_cursor.v1")
                .await
                .expect("cursor")
                .is_none());
            if !rate_limited {
                f.state
                    .store
                    .put_setting(crate::subtitle_downloads::NEXT_RUN, "0")
                    .await
                    .expect("force a fresh page to exercise the negative cache");
            }
        }
        assert_eq!(calls.get(), 1);
        if rate_limited {
            let after = f
                .state
                .store
                .get_setting(crate::subtitle_downloads::NEXT_RUN)
                .await
                .expect("provider state")
                .expect("backoff")
                .parse::<i64>()
                .expect("Unix time");
            assert!(after >= start_ms / 1000 + 7200);
        } else {
            // The next admission reaps expired private service intents even
            // when they were saved with the old seven-day retention.
            db.execute(
                "UPDATE subtitle_translation_requests SET created_at_ms=?1-360001 WHERE user_id=0",
                [start_ms],
            )
            .expect("age internal replay windows");
            pass().await.expect("resume the blocked file");
            assert_eq!(
                f.state
                    .store
                    .get_setting("subtitles.ai.schedule_cursor.v1")
                    .await
                    .expect("cursor")
                    .as_deref(),
                Some(f.file.id.to_string().as_str())
            );
            let accepted = || {
                db.query_row("SELECT count(*) FROM subtitle_translation_requests WHERE user_id=0 AND json_extract(outcome_json,'$.outcome')='accepted'", [], |row|row.get::<_,i64>(0)).expect("count accepted scheduler receipts")
            };
            assert_eq!(accepted(), 1);
            pass().await.expect("wrap catalog cursor");
            pass().await.expect("revisit the pending finish");
            assert_eq!(
                accepted(),
                1,
                "an existing scheduled finish needs no new receipt"
            );
            assert_eq!(calls.get(), 1);
        }
        lease.release().await.expect("release scheduler lease");
    }
}

#[tokio::test]
async fn ai_download_match_replays_the_exact_receipt_and_stable_track() {
    use crate::http::ai_subtitles::routes;
    use plurx_core::domain::DownloadedSubtitle;

    let f = fixture().await;
    for (id, language) in [(11, "fr"), (22, "en")] {
        assert!(f
            .state
            .store
            .add_downloaded_subtitle(
                f.file.id,
                &DownloadedSubtitle {
                    source_size: f.file.size,
                    source_mtime: f.file.mtime,
                    provider_file_id: id,
                    transcription: None,
                    text_translation: None,
                    language: language.into(),
                    title: language.into(),
                    hearing_impaired: false,
                    forced: false,
                    vtt: "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nCaption\n".into(),
                }
            )
            .await
            .expect("install fixture subtitle"));
    }
    let request_id = uuid::Uuid::new_v4().to_string();
    let input = || {
        Json(
            serde_json::from_value(json!({
                "request_id": request_id, "target": "en", "route": "auto",
            }))
            .expect("unified start body"),
        )
    };
    let start = || {
        routes::start(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(f.file.id),
            input(),
        )
    };
    let (first, second) = tokio::join!(start(), start());
    let Json(answer) = first.expect("initial start");
    assert_eq!(second.expect("concurrent replay").0, answer);
    assert_eq!(answer["route"], "download");
    assert_eq!(answer["state"], "complete");
    assert_eq!(answer["track_id"], "provider:22");
    let id = answer["id"].as_str().expect("operation id").to_owned();
    assert_eq!(
        routes::status(
            AuthUser(f.admin.clone()),
            State(f.state.clone()),
            ApiPath(id.clone())
        )
        .await
        .expect("read completed operation")
        .0,
        answer
    );
    assert!(routes::status(
        AuthUser(f.other.clone()),
        State(f.state.clone()),
        ApiPath(id.clone())
    )
    .await
    .is_err());
    assert_eq!(start().await.expect("exact replay").0["id"], id);
}

#[tokio::test]
async fn audio_progress_has_the_duration_of_the_admitted_operation() {
    let f = fixture().await;
    let (_, receipt) = seed_operation(&f, "de").await;
    let rows = read_rows(
        &f.state,
        f.admin.id,
        TranslationQuery::Operation {
            operation_id: receipt["operation_id"]
                .as_str()
                .expect("operation ID")
                .to_owned(),
        },
    )
    .await
    .expect("operation details");
    assert_eq!(rows[0]["duration_ms"], 61_000);
    assert_eq!(rows[0]["accepted_duration_ms"], 0);
}

#[tokio::test]
async fn expired_text_job_does_not_hide_the_file_or_leak_the_intent() {
    use crate::http::ai_subtitles::routes;
    use plurx_core::store::{
        ai_subtitles::{Intent, IntentAccess, IntentRoute},
        subtitle_translation::SourceRevision,
    };
    let f = fixture().await;
    let uuid = || uuid::Uuid::new_v4().to_string();
    let now = crate::clock::clock_ms();
    let id = uuid();
    let request_id = uuid();
    let reserve = IntentAccess::Reserve {
        request_id,
        intent: Box::new(Intent {
            id: id.clone(),
            digest: f.sha256.clone(),
            source: SourceRevision {
                file_id: f.file.id,
                source_size: f.file.size,
                source_mtime: f.file.mtime,
            },
            route: IntentRoute::Text,
            track_index: 0,
            language: Some("de".into()),
            speech_profile_id: None,
            playback_id: None,
            position_ms: 0,
            issued_at_ms: now,
            producer_id: None,
            stored_track_id: None,
            text_input_sha256: Some(f.sha256.clone()),
            viewer_released: false,
            preparation: None,
            preparation_failed: None,
            audio_fallback: None,
        }),
    };
    // The receipt outlives the queue's terminal-job retention window.
    let link = IntentAccess::Link {
        id: id.clone(),
        producer_id: uuid(),
    };
    for access in [reserve, link] {
        f.state
            .store
            .ai_subtitle_intent(f.admin.id, now, access)
            .await
            .expect("reserve or link intent")
            .expect("retained intent");
    }
    let status = |user: &User| {
        routes::status(
            AuthUser(user.clone()),
            State(f.state.clone()),
            ApiPath(id.clone()),
        )
    };
    assert!(matches!(status(&f.other).await, Err(ApiError::NotFound(_))));
    let answer = status(&f.admin).await.expect("owner status").0;
    assert_eq!(answer["state"], "failed");
    assert_eq!(answer["reason"], "job_expired");
    assert!(answer["track_id"].is_null());
    let options = routes::describe(
        AuthUser(f.admin.clone()),
        State(f.state.clone()),
        ApiPath(f.file.id),
        Query(input(json!({}))),
    )
    .await
    .expect("file description")
    .0;
    assert_eq!(options["operation"], answer);
    let cues = routes::cues(
        AuthUser(f.admin.clone()),
        State(f.state.clone()),
        ApiPath(id),
        Query(input(json!({"from_ms":0,"to_ms":30_000}))),
    )
    .await
    .expect("expired cue projection")
    .0;
    assert_eq!(cues["state"], "failed");
    assert_eq!(cues["cues"], json!([]));
    assert_eq!(cues["ready_to_ms"], 0);
}

#[tokio::test]
async fn a_text_start_answers_before_its_track_is_extracted_and_keeps_its_viewer() {
    use crate::{
        http::ai_subtitles::{routes, text_start},
        subtitle_text_translation::TEST_WORKER_OBSERVATIONS,
    };
    use plurx_core::{
        domain::SubtitleStream,
        store::ai_subtitles::{Intent, IntentAccess, IntentRoute, TEXT_PREPARATION_MS},
        store::subtitle_translation::SourceRevision,
    };
    let f = fixture().await;
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON
                .replace("admins", "everyone")
                .replace(r#""download_match":true"#, r#""download_match":false"#),
        )
        .await
        .expect("allow text starts");
    // An embedded track nobody has extracted, in a film that cannot be read.
    let file_id = f
        .state
        .store
        .upsert_file(
            f.file.item_id,
            &f._root.path().join("embedded.mkv").to_string_lossy(),
            100,
            20,
            &ProbeResult {
                duration_ms: Some(61_000),
                raw_json: Some("{}".into()),
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: Some("de".into()),
                    title: None,
                    default: false,
                    forced: false,
                    hearing_impaired: false,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("file with an embedded track");
    let file = f
        .state
        .store
        .get_file(file_id)
        .await
        .expect("read file")
        .expect("file");
    let uuid = || uuid::Uuid::new_v4().to_string();
    let verified = || vec![json!({"status":"verified"})];

    let started = TEST_WORKER_OBSERVATIONS
        .scope(
            verified(),
            routes::start(
                AuthUser(f.viewer.clone()),
                State(f.state.clone()),
                ApiPath(file_id),
                Json(input(
                    json!({"request_id":uuid(),"route":"text","target":"en","playback_id":uuid()}),
                )),
            ),
        )
        .await
        .expect("a start does not wait for the extraction")
        .0;
    assert_eq!(started["state"], "queued");
    assert_eq!(started["reason"], "preparing_source");
    let id = started["id"].as_str().expect("operation").to_owned();
    let failed = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let answer = routes::status(
                AuthUser(f.viewer.clone()),
                State(f.state.clone()),
                ApiPath(id.clone()),
            )
            .await
            .expect("a pending start is readable")
            .0;
            if answer["state"] != "queued" {
                break answer;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a preparation that cannot succeed ends");
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["reason"], "subtitle_unavailable");

    // Another request, whose viewer seeks and leaves during the extraction.
    let now = crate::clock::clock_ms();
    let source = SourceRevision {
        file_id,
        source_size: 100,
        source_mtime: 20,
    };
    let playback = uuid();
    let access = |now, access| f.state.store.ai_subtitle_intent(f.viewer.id, now, access);
    let intent = access(
        now,
        IntentAccess::Reserve {
            request_id: uuid(),
            intent: Box::new(Intent {
                id: uuid(),
                digest: f.sha256.clone(),
                source: source.clone(),
                route: IntentRoute::Text,
                track_index: 0,
                language: Some("de".into()),
                speech_profile_id: None,
                playback_id: Some(playback.clone()),
                position_ms: 0,
                issued_at_ms: now,
                producer_id: None,
                stored_track_id: None,
                text_input_sha256: None,
                viewer_released: false,
                preparation: None,
                preparation_failed: None,
                audio_fallback: None,
            }),
        },
    )
    .await
    .expect("reserve")
    .expect("receipt");
    let latest = |now| {
        access(
            now,
            IntentAccess::Latest {
                source: source.clone(),
            },
        )
    };
    assert_eq!(
        latest(now).await.expect("latest").expect("pending").id,
        intent.id,
        "the title page shows a start that is still being prepared"
    );
    assert!(latest(now + TEXT_PREPARATION_MS)
        .await
        .expect("latest later")
        .is_none());
    let watch = |position_ms| {
        access(
            now,
            IntentAccess::MoveTextViewer {
                id: intent.id.clone(),
                playback_id: playback.clone(),
                position_ms,
            },
        )
    };
    assert_eq!(
        watch(30_000)
            .await
            .expect("seek")
            .expect("receipt")
            .position_ms,
        30_000
    );
    access(
        now,
        IntentAccess::ReleaseTextViewer {
            id: intent.id.clone(),
            playback_id: playback.clone(),
        },
    )
    .await
    .expect("leave during the extraction");
    assert_eq!(
        watch(5_000)
            .await
            .expect("late report")
            .expect("receipt")
            .position_ms,
        30_000
    );
    // The extraction finishes.
    let sidecar = crate::subtitles::vtt_path(&f.state.subs_dir, &file, 0);
    std::fs::create_dir_all(sidecar.parent().expect("subtitle directory"))
        .expect("subtitle directory");
    std::fs::write(
        &sidecar,
        "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nGuten Tag\n",
    )
    .expect("extracted track");
    let linked = TEST_WORKER_OBSERVATIONS
        .scope(
            verified(),
            text_start::link(&f.state, &f.viewer, &file, &intent),
        )
        .await
        .expect("submit the prepared translation");
    assert!(linked.producer_id.is_some());
    assert_eq!(
        f.state
            .store
            .ai_subtitle_active_work(f.viewer.id, None, crate::clock::clock_ms())
            .await
            .expect("active work"),
        0,
        "a viewer who left during the extraction holds no slot"
    );
}

/// The fixture's film, which no tool can read, with a German text track in it.
async fn embed_track(f: &Fixture) -> plurx_core::domain::MediaFile {
    use plurx_core::domain::SubtitleStream;
    let id = f
        .state
        .store
        .upsert_file(
            f.file.item_id,
            &f.file.path.to_string_lossy(),
            f.file.size,
            f.file.mtime,
            &ProbeResult {
                duration_ms: f.file.duration_ms,
                container: f.file.container.clone(),
                video_codec: f.file.video_codec.clone(),
                audio_streams: f.file.audio_streams.clone(),
                raw_json: Some(probe_json()),
                subtitle_streams: vec![SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: Some("de".into()),
                    title: None,
                    default: false,
                    forced: false,
                    hearing_impaired: false,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("file with an embedded track");
    f.state
        .store
        .get_file(id)
        .await
        .expect("read file")
        .expect("file")
}

/// Poll one operation until it leaves `queued`/`preparing_source`.
async fn prepared(f: &Fixture, id: &str) -> Value {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let answer = crate::http::ai_subtitles::routes::status(
                AuthUser(f.viewer.clone()),
                State(f.state.clone()),
                ApiPath(id.to_owned()),
            )
            .await
            .expect("a pending start is readable")
            .0;
            if answer["reason"] != "preparing_source" {
                break answer;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the preparation settles")
}

#[tokio::test]
async fn an_interrupted_text_start_resumes_once_its_claim_lapses() {
    use crate::{http::ai_subtitles::routes, subtitle_text_translation};
    use plurx_core::store::{
        ai_subtitles::{Intent, IntentAccess, IntentRoute},
        subtitle_translation::SourceRevision,
    };
    let f = fixture().await;
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON.replace("admins", "everyone"),
        )
        .await
        .expect("allow text starts");
    let file = embed_track(&f).await;
    let uuid = || uuid::Uuid::new_v4().to_string();
    let now = crate::clock::clock_ms();
    let access = |now, access| f.state.store.ai_subtitle_intent(f.viewer.id, now, access);
    let intent = access(
        now,
        IntentAccess::Reserve {
            request_id: uuid(),
            intent: Box::new(Intent {
                id: uuid(),
                digest: f.sha256.clone(),
                source: SourceRevision {
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                },
                route: IntentRoute::Text,
                track_index: 0,
                language: Some("de".into()),
                speech_profile_id: None,
                playback_id: Some(uuid()),
                position_ms: 0,
                issued_at_ms: now,
                producer_id: None,
                stored_track_id: None,
                text_input_sha256: None,
                viewer_released: false,
                preparation: None,
                preparation_failed: None,
                audio_fallback: None,
            }),
        },
    )
    .await
    .expect("reserve")
    .expect("receipt");
    let sidecar = crate::subtitles::vtt_path(&f.state.subs_dir, &file, 0);
    std::fs::create_dir_all(sidecar.parent().expect("subtitle directory"))
        .expect("subtitle directory");
    std::fs::write(
        &sidecar,
        "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nGuten Tag\n",
    )
    .expect("extracted track");
    let owner = uuid();
    // A claim must end after the moment it is made, so both come from one
    // reading of the clock.
    let claim = |lasts_ms| {
        let now = crate::clock::clock_ms();
        let until_ms = now + lasts_ms;
        access(
            now,
            IntentAccess::PrepareText {
                id: intent.id.clone(),
                owner: owner.clone(),
                until_ms,
            },
        )
    };
    let read = |observed: Vec<Value>| {
        subtitle_text_translation::TEST_WORKER_OBSERVATIONS.scope(
            observed,
            routes::status(
                AuthUser(f.viewer.clone()),
                State(f.state.clone()),
                ApiPath(intent.id.clone()),
            ),
        )
    };
    let settle = || tokio::time::sleep(std::time::Duration::from_millis(300));
    let verified = || vec![json!({"status":"verified"})];
    let waiting = |answer: &Value| {
        assert_eq!(answer["state"], "queued", "{answer}");
        assert_eq!(answer["reason"], "preparing_source", "{answer}");
    };
    // Another node is at work: reading here starts nothing.
    claim(60_000).await.expect("claim");
    waiting(&read(verified()).await.expect("read").0);
    settle().await;
    waiting(&read(vec![]).await.expect("still theirs").0);
    // Lines already translated around the viewer show during the wait, and
    // are not reported as coverage.
    f.state.subtitle_models.translation.heads.set(
        &intent.id,
        vec![plurx_core::store::subtitle_translation::TranslationCue {
            cue_id: "0".into(),
            start_ms: 1_000,
            end_ms: 2_000,
            text: "Good day".into(),
        }],
    );
    let early = routes::cues(
        AuthUser(f.viewer.clone()),
        State(f.state.clone()),
        ApiPath(intent.id.clone()),
        Query(input(json!({"from_ms":0,"to_ms":30_000}))),
    )
    .await
    .expect("lines before the track")
    .0;
    waiting(&early);
    assert_eq!(
        early["cues"],
        json!([{"start_ms":1_000,"end_ms":2_000,"text":"Good day"}])
    );
    assert_eq!(early["ready_to_ms"], 0);
    // That node went away. One without a text model leaves the request alone.
    claim(1).await.expect("lapse");
    settle().await;
    waiting(&read(vec![]).await.expect("read").0);
    settle().await;
    // The next read on a node that can translate continues it.
    waiting(&read(verified()).await.expect("read").0);
    let answer = prepared(&f, &intent.id).await;
    assert_eq!(answer["route"], "text");
    assert_ne!(answer["state"], "failed", "{answer}");
    let linked = access(
        crate::clock::clock_ms(),
        IntentAccess::Operation {
            id: intent.id.clone(),
        },
    )
    .await
    .expect("read")
    .expect("receipt");
    assert!(linked.producer_id.is_some());
}

#[tokio::test]
async fn an_auto_start_falls_back_to_audio_when_its_subtitle_is_unusable() {
    use crate::{http::ai_subtitles::routes, subtitle_text_translation, subtitle_translation};
    let f = fixture().await;
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON
                .replace("admins", "everyone")
                .replace(r#""download_match":true"#, r#""download_match":false"#),
        )
        .await
        .expect("allow text starts");
    let file_id = embed_track(&f).await.id;
    let uuid = || uuid::Uuid::new_v4().to_string();
    let speech = subtitle_translation::profile::profiles()
        .iter()
        .map(|profile| json!({"status":"verified","profile_id":profile.id().expect("profile")}))
        .collect::<Vec<_>>();
    let started = subtitle_text_translation::TEST_WORKER_OBSERVATIONS
        .scope(
            vec![json!({"status":"verified"})],
            subtitle_translation::TEST_WORKER_OBSERVATIONS.scope(
                vec![json!({"eligible":true,"capabilities":speech})],
                routes::start(
                    AuthUser(f.viewer.clone()),
                    State(f.state.clone()),
                    ApiPath(file_id),
                    Json(input(
                        json!({"request_id":uuid(),"route":"auto","target":"en","playback_id":uuid()}),
                    )),
                ),
            ),
        )
        .await
        .expect("start")
        .0;
    assert_eq!(started["route"], "text");
    let answer = prepared(&f, started["id"].as_str().expect("operation")).await;
    assert_eq!(answer["route"], "audio", "{answer}");
    assert_ne!(answer["state"], "failed", "{answer}");
}

#[tokio::test]
async fn ai_text_stop_releases_only_its_viewer_and_describe_preserves_exact_quota_joins() {
    use crate::{http::ai_subtitles::routes, subtitle_text_translation::TEST_WORKER_OBSERVATIONS};
    use plurx_core::{domain::DownloadedSubtitle, store::ai_subtitles::IntentAccess};
    let f = fixture().await;
    f.state
        .store
        .put_setting(
            "subtitles.ai.v1",
            &crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON
                .replace("admins", "everyone")
                .replace(r#""download_match":true"#, r#""download_match":false"#),
        )
        .await
        .expect("allow text starts");
    let mut files = Vec::new();
    for number in 1..=3 {
        let path = f._root.path().join(format!("subtitles-{number}.mkv"));
        let file = f
            .state
            .store
            .upsert_file(
                f.file.item_id,
                &path.to_string_lossy(),
                100,
                20,
                &ProbeResult {
                    duration_ms: Some(61_000),
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("text file");
        assert!(f
            .state
            .store
            .add_downloaded_subtitle(
                file,
                &DownloadedSubtitle {
                    source_size: 100,
                    source_mtime: 20,
                    provider_file_id: number,
                    language: "de".into(),
                    title: "German".into(),
                    hearing_impaired: false,
                    forced: false,
                    transcription: None,
                    text_translation: None,
                    vtt: format!("WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nTitel {number}\n"),
                }
            )
            .await
            .expect("German caption"));
        files.push(file);
    }
    let uuid = || uuid::Uuid::new_v4().to_string();
    let request = || json!({"request_id":uuid(),"route":"auto","target":"en","playback_id":uuid()});
    let start = |user: &User, file, request: &Value| {
        routes::start(
            AuthUser(user.clone()),
            State(f.state.clone()),
            ApiPath(file),
            Json(input(request.clone())),
        )
    };
    let describe = |file| {
        routes::describe(
            AuthUser(f.viewer.clone()),
            State(f.state.clone()),
            ApiPath(file),
            Query(input(json!({}))),
        )
    };
    let stop = |user: &User, id: &str, playback: &Value| {
        routes::release_viewer(
            AuthUser(user.clone()),
            State(f.state.clone()),
            ApiPath(id.to_owned()),
            Query(input(json!({"playback_id":playback}))),
        )
    };
    TEST_WORKER_OBSERVATIONS
        .scope(vec![json!({"status":"verified"})], async {
            let first_request = request();
            let first = start(&f.viewer, files[0], &first_request)
                .await
                .expect("first text job")
                .0;
            let id = first["id"].as_str().expect("first operation");
            let _ = start(&f.viewer, files[1], &request())
                .await
                .expect("second text job");
            let fresh = describe(files[2])
                .await
                .expect("describe a fresh request")
                .0;
            assert_eq!(fresh["blocked"]["code"], "quota");
            assert_eq!(fresh["allowed"], false);
            refused(
                start(&f.viewer, files[2], &request()).await,
                StatusCode::TOO_MANY_REQUESTS,
                "ai_subtitles_busy",
            )
            .await;
            assert_eq!(
                describe(files[0]).await.expect("describe exact join").0["allowed"],
                true
            );
            assert_eq!(
                start(&f.viewer, files[0], &first_request)
                    .await
                    .expect("exact replay at capacity")
                    .0,
                first
            );

            let download_key = "subtitles.opensubtitles.api_key";
            f.state
                .store
                .put_setting(download_key, "fixture-online-provider")
                .await
                .expect("configure online matches");
            let with_matching =
                crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON.replace("admins", "everyone");
            f.state
                .store
                .put_setting("subtitles.ai.v1", &with_matching)
                .await
                .expect("allow exact downloads");
            let download = describe(files[2])
                .await
                .expect("describe download at quota")
                .0;
            assert_eq!(download["allowed"], true);
            assert_eq!(download["route"], "download");
            assert!(download["blocked"].is_null());
            assert_eq!(download["alternatives"], json!([]));
            f.state
                .store
                .put_setting(download_key, "")
                .await
                .expect("disable fixture provider");

            let second_playback = request();
            let joined = start(&f.viewer, files[0], &second_playback)
                .await
                .expect("second playback can join at capacity")
                .0;
            let other_playback = request();
            let other = start(&f.other, files[0], &other_playback)
                .await
                .expect("other viewer joins")
                .0;
            let active = |user: i64| {
                f.state
                    .store
                    .ai_subtitle_active_work(user, None, crate::clock::clock_ms())
            };
            let watch = |user: &User, id: &str, playback: &Value, position_ms: i64| {
                routes::update_viewer(
                    AuthUser(user.clone()),
                    State(f.state.clone()),
                    ApiPath(id.to_owned()),
                    Json(input(json!({"playback_id":playback,"position_ms":position_ms,"playback_rate":1.0}))),
                )
            };
            let position = |user: i64, id: String| {
                let store = Arc::clone(&f.state.store);
                async move {
                    store
                        .ai_subtitle_intent(
                            user,
                            crate::clock::clock_ms(),
                            IntentAccess::Operation { id },
                        )
                        .await
                        .expect("read the viewer's receipt")
                        .expect("receipt")
                        .position_ms
                }
            };
            let joined_id = joined["id"].as_str().expect("joined operation").to_owned();
            let _ = watch(&f.viewer, id, &first_request["playback_id"], 42_000)
                .await
                .expect("a text viewer reports its playhead");
            assert_eq!(position(f.viewer.id, id.to_owned()).await, 42_000);
            assert_eq!(
                position(f.viewer.id, joined_id.clone()).await,
                0,
                "another playback of the same work keeps its own playhead"
            );
            let _ = watch(&f.viewer, id, &second_playback["playback_id"], 7_000)
                .await
                .expect("wrong playback is a no-op");
            assert_eq!(position(f.viewer.id, id.to_owned()).await, 42_000);
            stop(&f.viewer, id, &second_playback["playback_id"])
                .await
                .expect("wrong playback is a no-op");
            assert_eq!(active(f.viewer.id).await.expect("two jobs"), 2);
            for _ in 0..2 {
                stop(&f.viewer, id, &first_request["playback_id"])
                    .await
                    .expect("idempotent first release");
            }
            assert_eq!(
                active(f.viewer.id)
                    .await
                    .expect("same account still watches"),
                2
            );
            let _ = watch(&f.viewer, id, &first_request["playback_id"], 9_000)
                .await
                .expect("a released viewer may still report");
            assert_eq!(
                position(f.viewer.id, id.to_owned()).await,
                42_000,
                "a released viewer no longer steers the work"
            );
            stop(
                &f.viewer,
                joined["id"].as_str().expect("second operation"),
                &second_playback["playback_id"],
            )
            .await
            .expect("release second playback");
            assert_eq!(active(f.viewer.id).await.expect("one slot freed"), 1);
            assert_eq!(
                active(f.other.id).await.expect("other account unaffected"),
                1
            );
            assert_eq!(
                describe(files[2])
                    .await
                    .expect("fresh work after release")
                    .0["allowed"],
                true
            );
            let _ = start(&f.viewer, files[2], &request())
                .await
                .expect("fill the released slot");
            assert_eq!(
                start(&f.viewer, files[0], &first_request)
                    .await
                    .expect("released receipt still replays")
                    .0,
                first
            );
            assert_eq!(
                describe(files[0])
                    .await
                    .expect("finish-only producer needs a fresh viewer slot")
                    .0["blocked"]["code"],
                "quota"
            );
            stop(
                &f.other,
                other["id"].as_str().expect("other operation"),
                &other_playback["playback_id"],
            )
            .await
            .expect("release other viewer");
            let intent = f
                .state
                .store
                .ai_subtitle_intent(
                    f.viewer.id,
                    crate::clock::clock_ms(),
                    IntentAccess::Operation { id: id.into() },
                )
                .await
                .expect("read existing receipt")
                .expect("linked text operation");
            claim(
                &f,
                &intent.producer_id.expect("finish producer"),
                JobKind::SubtitleTextTranslateArtifact,
            )
            .await;
        })
        .await;
}

#[tokio::test]
async fn after_restart_local_asset_reads_return_source_unverified_without_starting_read_attestation(
) {
    let f = fixture().await;
    // A provisional asset whose attestation this process does not hold, as
    // after a restart: only the attesting node and boot could vouch for it.
    let key = "c".repeat(64);
    let recipe = bound_with(&f, "de", SourceProofKind::Local, &key).await;
    // The same node after a restart: the same store, a new boot.
    let directory = f
        ._root
        .path()
        .canonicalize()
        .expect("canonical fixture root");
    let restarted = crate::test_state::new(
        "test".into(),
        Arc::clone(&f.state.store),
        crate::dirs::Dirs {
            artwork: directory.join("artwork"),
            transcode: directory.join("transcode"),
            cache: directory.join("cache"),
            subs: directory.join("subs"),
            runtime_cache: directory.join("runtime"),
            renditions: directory.join("renditions"),
        },
        f.state.node_id.clone(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    refused(
        authorize_asset_source(&restarted, &recipe.asset_id).await,
        StatusCode::CONFLICT,
        "source_unverified",
    )
    .await;
    refused(
        asset_row(&restarted, f.viewer.id, &recipe.asset_id).await,
        StatusCode::CONFLICT,
        "source_unverified",
    )
    .await;
    assert_eq!(
        restarted
            .subtitle_models
            .translation
            .read_attestation_count(),
        0,
        "an unpromoted key has no digest to attest"
    );
    restarted.shutdown.cancel();
    // Once promoted, its complete digest is attested like any stored asset.
    assert!(f
        .state
        .store
        .promote_translation_source(PromoteTranslationSource {
            asset_id: recipe.asset_id.clone(),
            operation_id: recipe.operation_id.clone(),
            node_id: f.state.node_id.clone(),
            boot_id: f.state.subtitle_models.boot_id.clone(),
            local_identity: "synthetic-claimed-source-publication".into(),
            revision_key: key,
            sha256: f.sha256.clone(),
            now_ms: crate::clock::clock_ms(),
        })
        .await
        .expect("promotion"));
    authorize(&f, &recipe.asset_id).await;
    assert_eq!(
        f.state.subtitle_models.translation.read_attestation_count(),
        1
    );
}

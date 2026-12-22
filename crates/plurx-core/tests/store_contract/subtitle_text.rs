use super::{for_each_backend, seed_file};
use plurx_core::store::background_jobs::*;
use plurx_core::store::shared_caption_read::{
    GrantCaptionPrincipal, GrantCaptionQuery, GrantCaptionRead,
};
use plurx_core::store::subtitle_text_translation::{PublishTextSlice, TextTranslationCue};

#[tokio::test]
async fn subtitle_text_contract_preserves_receipts_and_immutable_cues() {
    for_each_backend(|store, backend| async move {
        let (viewer_id, file_id) = seed_file(&store, "text-contract").await;
        let admin = store
            .create_user("text-contract-admin", "hash", true)
            .await
            .expect("admin");
        let file = store
            .get_file(file_id)
            .await
            .expect("file lookup")
            .expect("file");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &plurx_core::domain::ProbeResult {
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("source probe");
        store
            .put_setting(
                "subtitles.text_translation.config.v1",
                r#"{"version":1,"enabled":true}"#,
            )
            .await
            .expect("enabled text translation");
        store
            .put_setting("subtitles.ai.v1", r#"{"version":1,"download_match":true,"translate_text":true,"from_audio":true,"ahead_of_time":false,"who":"admins","quality":"balanced"}"#)
            .await
            .expect("AI subtitles translate text on");
        let source = JobPayload::SubtitleTextTranslate {
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            subtitle_index: 0,
            input_sha256: "a".repeat(64),
            source_language: "de".into(),
            target_language: "en".into(),
            engine_sha256: "e".repeat(64),
            model_id: "opus-mt-mul-en".into(),
            model_sha256: "b".repeat(64),
            adapter_contract: "candle-marian-0.11-v1".into(),
            target_node_id: "text-worker".into(),
            admin_user_id: admin.id,
        };
        let job_id = uuid::Uuid::new_v4().to_string();
        let request_id = uuid::Uuid::new_v4().to_string();
        let digest = "d".repeat(64);
        assert!(store
            .text_translation_request_receipt(admin.id, &request_id, &digest)
            .await
            .expect("absent receipt")
            .is_none());
        let queued = store
            .enqueue_job(EnqueueJob {
                id: job_id.clone(),
                payload: source.clone(),
                dedupe_key: "text-contract".into(),
                priority: 1,
                not_before_ms: 1000,
                now_ms: 1000,
                request: JobRequest {
                    scope: format!("subtitle-text-user:{}", admin.id),
                    request_id: request_id.clone(),
                    request_digest: digest.clone(),
                    consumer_kind: "subtitle_text_translation".into(),
                    consumer_ref: "contract".into(),
                    target_node_id: Some("text-worker".into()),
                    deadline_ms: Some(86400000),
                    retain_identity: false,
                },
            })
            .await
            .expect("text admission");
        assert!(
            matches!(queued, EnqueueOutcome::Accepted { .. }),
            "{backend}: {queued:?}"
        );
        let receipt = store
            .text_translation_request_receipt(admin.id, &request_id, &digest)
            .await
            .expect("receipt")
            .expect("durable receipt");
        assert_eq!(receipt["outcome"], "existing", "{backend}");
        assert_eq!(receipt["job_id"], job_id, "{backend}");
        assert_eq!(
            store
                .text_translation_request_receipt(admin.id, &request_id, &"f".repeat(64))
                .await
                .expect("receipt conflict")
                .expect("conflict")["outcome"],
            "conflict",
            "{backend}"
        );
        assert!(
            store
                .text_translation_request_receipt(viewer_id, &request_id, &digest)
                .await
                .expect("viewer receipt denied")
                .is_none(),
            "{backend}"
        );
        let job = store
            .background_job(&job_id)
            .await
            .expect("job")
            .expect("queued job");
        let claimed = store
            .claim_artifact_job(ClaimJob {
                job_id: job_id.clone(),
                expected_revision: job.revision,
                node_id: "text-worker".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleTextTranslate,
                payload_version: 1,
                now_ms: 1100,
                dispatched_at_ms: 1100,
            })
            .await
            .expect("claim");
        let ClaimOutcome::Claimed { job } = claimed else {
            panic!("{backend}: claim {claimed:?}")
        };
        let input = PublishTextSlice {
            token: job.token.expect("claim token"),
            source: source.clone(),
            cues: vec![TextTranslationCue {
                cue_index: 0,
                input_sha256: "c".repeat(64),
                id: "original-cue".into(),
                start_ms: 0,
                end_ms: 1000,
                text: "Translated caption".into(),
            }],
            now_ms: 1200,
        };
        assert!(
            store
                .publish_text_translation_slice(input.clone())
                .await
                .expect("publish"),
            "{backend}"
        );
        assert!(
            store
                .publish_text_translation_slice(input.clone())
                .await
                .expect("exact replay"),
            "{backend}"
        );
        let mut conflict = input.clone();
        conflict.cues[0].text = "Changed caption".into();
        assert!(
            !store
                .publish_text_translation_slice(conflict)
                .await
                .expect("immutable conflict"),
            "{backend}"
        );
        assert_eq!(
            store
                .read_text_translation_cues(source.clone())
                .await
                .expect("durable cues"),
            input.cues,
            "{backend}"
        );
        // A Source grant reads only committed progressive assets. Merely
        // reading with a valid principal cannot create demand or a work job.
        let before = serde_json::to_value(
            store
                .job_counts(1250)
                .await
                .expect("job counts before grant read"),
        )
        .expect("serializable counts");
        let read = GrantCaptionRead {
            principal: GrantCaptionPrincipal {
                grant_id: uuid::Uuid::new_v4().to_string(),
                binding_sha256: "9".repeat(64),
                file_id,
            },
            now_ms: 1250,
            query: GrantCaptionQuery::Assets { after: None },
        };
        assert!(
            store
                .read_shared_captions(read.clone())
                .await
                .expect("empty grant projection")
                .is_empty(),
            "{backend}"
        );
        let mut invalid = read;
        invalid.principal.binding_sha256 = "invalid".into();
        assert!(
            store.read_shared_captions(invalid).await.is_err(),
            "{backend}"
        );
        assert_eq!(
            serde_json::to_value(
                store
                    .job_counts(1250)
                    .await
                    .expect("job counts after grant read")
            )
            .expect("serializable counts"),
            before,
            "{backend}: grant read cannot enqueue work"
        );
        store
            .settle_job(SettleJob {
                token: input.token.clone(),
                settlement: JobSettlement::Yield {
                    error_code: None,
                    checkpoint: None,
                    not_before_ms: 1400,
                },
                now_ms: 1300,
            })
            .await
            .expect("retire old claim");
        let mut stale = input.clone();
        stale.cues[0].cue_index = 1;
        stale.now_ms = 1350;
        assert!(
            !store
                .publish_text_translation_slice(stale)
                .await
                .expect("stale claim refused"),
            "{backend}"
        );
        assert_eq!(
            store
                .read_text_translation_cues(source)
                .await
                .expect("preserved immutable cues"),
            input.cues,
            "{backend}"
        );
    })
    .await;
}

/// AI subtitles T2: `who` replaces the `is_admin` check in text admission.
/// A viewer's text translation job is refused at enqueue and at claim while
/// `subtitles.ai.v1` says admins, and is queued and claimed when it says
/// everyone. The job is the artifact kind the HTTP start enqueues.
#[tokio::test]
async fn non_admin_text_translation_is_claimable_only_when_ai_subtitles_who_is_everyone() {
    for_each_backend(|store, backend| async move {
        let (viewer_id, file_id) = seed_file(&store, "ai-text-who").await;
        let file = store
            .get_file(file_id)
            .await
            .expect("file lookup")
            .expect("file");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &plurx_core::domain::ProbeResult {
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("source probe");
        let who = |who: &str| {
            format!(
                r#"{{"version":1,"download_match":true,"translate_text":true,"from_audio":false,"ahead_of_time":false,"who":"{who}","quality":"balanced"}}"#
            )
        };
        store
            .put_setting("subtitles.ai.v1", &who("admins"))
            .await
            .expect("admins only");
        let source = JobPayload::SubtitleTextTranslateArtifact {
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            subtitle_index: 0,
            input_sha256: "a".repeat(64),
            source_language: "de".into(),
            target_language: "en".into(),
            engine_sha256: "e".repeat(64),
            model_id: "opus-mt-mul-en".into(),
            model_sha256: "b".repeat(64),
            adapter_contract: "candle-marian-0.11-v1".into(),
            target_node_id: "text-worker".into(),
            admin_user_id: viewer_id,
        };
        let enqueue = |job_id: String, dedupe: &'static str| EnqueueJob {
            id: job_id,
            payload: source.clone(),
            dedupe_key: dedupe.into(),
            priority: 1,
            not_before_ms: 1000,
            now_ms: 1000,
            request: JobRequest {
                scope: format!("subtitle-text-user:{viewer_id}"),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "d".repeat(64),
                consumer_kind: "subtitle_text_translation".into(),
                consumer_ref: "ai-who".into(),
                target_node_id: Some("text-worker".into()),
                deadline_ms: Some(86400000),
                retain_identity: false,
            },
        };
        let refused = store
            .enqueue_job(enqueue(uuid::Uuid::new_v4().to_string(), "ai-who-refused"))
            .await
            .expect("admins-only verdict");
        assert!(
            !matches!(refused, EnqueueOutcome::Accepted { .. }),
            "{backend}: a viewer's text job is refused while admins-only: {refused:?}"
        );
        store
            .put_setting("subtitles.ai.v1", &who("everyone"))
            .await
            .expect("everyone");
        let job_id = uuid::Uuid::new_v4().to_string();
        let queued = store
            .enqueue_job(enqueue(job_id.clone(), "ai-who-accepted"))
            .await
            .expect("everyone verdict");
        assert!(
            matches!(queued, EnqueueOutcome::Accepted { .. }),
            "{backend}: {queued:?}"
        );
        let claim = |revision| ClaimJob {
            job_id: job_id.clone(),
            expected_revision: revision,
            node_id: "text-worker".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::SubtitleTextTranslateArtifact,
            payload_version: 1,
            now_ms: 1100,
            dispatched_at_ms: 1100,
        };
        store
            .put_setting("subtitles.ai.v1", &who("admins"))
            .await
            .expect("back to admins only");
        let job = store
            .background_job(&job_id)
            .await
            .expect("job")
            .expect("queued job");
        let refused = store
            .claim_artifact_job(claim(job.revision))
            .await
            .expect("admins-only claim");
        assert!(
            !matches!(refused, ClaimOutcome::Claimed { .. }),
            "{backend}: claim refused while admins-only: {refused:?}"
        );
        store
            .put_setting("subtitles.ai.v1", &who("everyone"))
            .await
            .expect("everyone again");
        let job = store
            .background_job(&job_id)
            .await
            .expect("job")
            .expect("still queued");
        let claimed = store
            .claim_artifact_job(claim(job.revision))
            .await
            .expect("everyone claim");
        assert!(
            matches!(claimed, ClaimOutcome::Claimed { .. }),
            "{backend}: {claimed:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn text_recipe_joins_across_nodes_and_publishes_for_the_remaining_viewer() {
    use plurx_core::{
        domain::{DownloadedSubtitle, SubtitleTextTranslation},
        store::background_jobs_transcription::{artifact_key, PublishTranscription},
    };

    for_each_backend(|store, backend| async move {
        let (viewer, file_id) = seed_file(&store, "text-shared-recipe").await;
        let admin = store.create_user("text-shared-admin", "hash", true).await.expect("admin");
        let file = store.get_file(file_id).await.expect("file lookup").expect("file");
        store.upsert_file(
            file.item_id, &file.path.to_string_lossy(), file.size, file.mtime,
            &plurx_core::domain::ProbeResult { raw_json: Some("{}".into()), ..Default::default() },
        ).await.expect("source probe");
        let settings = |who| format!(r#"{{"version":1,"translate_text":true,"from_audio":true,"who":"{who}"}}"#);
        store.put_setting("subtitles.ai.v1", &settings("everyone")).await.expect("text enabled");
        let job = |actor, node: &str, index, engine: &str| EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::SubtitleTextTranslateArtifact {
                file_id, source_size: file.size, source_mtime: file.mtime, subtitle_index: index,
                input_sha256: "a".repeat(64), source_language: "de".into(), target_language: "en".into(),
                engine_sha256: engine.repeat(64), model_id: "opus-mt-mul-en".into(),
                model_sha256: "b".repeat(64), adapter_contract: "candle-marian-0.11-v1".into(),
                target_node_id: node.into(), admin_user_id: actor,
            },
            // Also exercise a pre-upgrade producer with an actor-specific key.
            dedupe_key: format!("subtitle-text:{actor}:{node}:{index}"),
            priority: 1,
            not_before_ms: 1_000,
            now_ms: 1_000,
            request: JobRequest {
                scope: format!("subtitle-text-user:{actor}"), request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "d".repeat(64), consumer_kind: "subtitle_text_translation".into(),
                consumer_ref: "shared-text-recipe".into(), target_node_id: Some(node.into()),
                deadline_ms: Some(86_400_000), retain_identity: false,
            },
        };
        let producer = job(viewer, "text-worker-a", 0, "e");
        let id = producer.id.clone();
        let source = producer.payload.clone();
        assert!(matches!(store.enqueue_job(producer).await.expect("first admission"),
            EnqueueOutcome::Accepted { job_id, .. } if job_id == id), "{backend}");

        let joined = job(admin.id, "text-worker-b", 0, "f");
        let receipt = joined.request.clone();
        let (shared, one, two) = tokio::join!(
            store.enqueue_job(joined),
            store.enqueue_job(job(viewer, "text-worker-a", 1, "e")),
            store.enqueue_job(job(viewer, "text-worker-b", 2, "f")),
        );
        assert!(matches!(shared.expect("join"), EnqueueOutcome::Accepted { job_id, .. } if job_id == id),
            "{backend}: same recipe must reuse the first producer");
        let quota_results = [one.expect("first competing start"), two.expect("second competing start")];
        assert_eq!(quota_results.iter().filter(|outcome| matches!(outcome, EnqueueOutcome::UserQuota)).count(), 1,
            "{backend}: {quota_results:?}");
        assert_eq!(quota_results.iter().filter(|outcome| matches!(outcome, EnqueueOutcome::Accepted { .. })).count(), 1,
            "{backend}: {quota_results:?}");
        assert_eq!(store.text_translation_request_receipt(admin.id, &receipt.request_id, &receipt.request_digest)
            .await.expect("peer receipt").expect("durable peer receipt")["job_id"], id, "{backend}");

        store.put_setting("subtitles.ai.v1", &settings("admins")).await.expect("revoke first actor");
        let worker_job = store.background_job(&id).await.expect("producer lookup").expect("producer");
        let claimed = store.claim_artifact_job(ClaimJob {
            job_id: id.clone(), expected_revision: worker_job.revision, node_id: "text-worker-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(), claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::SubtitleTextTranslateArtifact, payload_version: 1, now_ms: 1_100, dispatched_at_ms: 1_100,
        }).await.expect("claim");
        let ClaimOutcome::Claimed { job } = claimed else { panic!("{backend}: {claimed:?}"); };
        let token = job.token.expect("worker token");
        assert!(store.publish_text_translation_slice(PublishTextSlice {
            token: token.clone(), source: source.clone(),
            cues: vec![TextTranslationCue {
                cue_index: 0, input_sha256: "c".repeat(64), id: "cue".into(),
                start_ms: 0, end_ms: 1_000, text: "Translated caption".into(),
            }],
            now_ms: 1_200,
        }).await.expect("shared cue publication"), "{backend}");
        let artifact = artifact_key(&source).expect("exact producer provenance");
        let final_track = PublishTranscription {
            token, source: source.clone(), now_ms: 1_250,
            caption: DownloadedSubtitle {
                source_size: file.size, source_mtime: file.mtime, provider_file_id: 0,
                transcription: None, language: "en".into(), title: "English".into(),
                hearing_impaired: false, forced: false,
                vtt: "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nTranslated caption\n".into(),
                text_translation: Some(SubtitleTextTranslation {
                    artifact_key: artifact.clone(), subtitle_index: 0, input_sha256: "a".repeat(64),
                    source_language: "de".into(), target_language: "en".into(),
                    model_id: "opus-mt-mul-en".into(), model_sha256: "b".repeat(64),
                    // The server was upgraded after the job was queued.
                    adapter_contract: "candle-marian-0.11-v1".into(), engine_sha256: "9".repeat(64),
                    generated_at_ms: 1_250,
                }),
            },
        };
        let published = store.publish_transcription_job(final_track.clone()).await.expect("fenced final publication");
        assert!(matches!(&published, JobPublishOutcome::AlreadyPublished { result_ref, .. } if result_ref == &artifact),
            "{backend}: {published:?}");
        assert!(matches!(store.publish_transcription_job(final_track).await.expect("exact publication replay"),
            JobPublishOutcome::AlreadyPublished { .. }), "{backend}");
        let tracks = store.get_file(file_id).await.expect("published file").expect("file").downloaded_subtitles;
        assert_eq!(tracks.len(), 1, "{backend}");
        assert_eq!(tracks[0].stable_id(), artifact, "{backend}");
        assert!(store.read_text_translation_cues(source).await.expect("retired staging cues").is_empty(), "{backend}");
    }).await;
}

#[tokio::test]
async fn a_full_translation_queue_still_admits_the_model_check_it_waits_for() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "text-full-queue").await;
        let admin = store
            .create_user("text-full-admin", "hash", true)
            .await
            .expect("admin");
        let file = store
            .get_file(file_id)
            .await
            .expect("file lookup")
            .expect("file");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &plurx_core::domain::ProbeResult {
                    raw_json: Some("{}".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("source probe");
        store
            .put_setting(
                "subtitles.ai.v1",
                r#"{"version":1,"translate_text":true,"from_audio":true,"who":"admins"}"#,
            )
            .await
            .expect("text enabled");
        let enqueue = |payload, key: String, scope: String| EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload,
            dedupe_key: key,
            priority: 1,
            not_before_ms: 1_000,
            now_ms: 1_000,
            request: JobRequest {
                scope,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "d".repeat(64),
                consumer_kind: "subtitle_text_translation".into(),
                consumer_ref: "full-queue".into(),
                target_node_id: Some("text-worker".into()),
                deadline_ms: Some(86_400_000),
                retain_identity: false,
            },
        };
        let translation = |index: i64| {
            enqueue(
                JobPayload::SubtitleTextTranslateArtifact {
                    file_id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    subtitle_index: index,
                    input_sha256: "a".repeat(64),
                    source_language: "de".into(),
                    target_language: "en".into(),
                    engine_sha256: "e".repeat(64),
                    model_id: "opus-mt-mul-en".into(),
                    model_sha256: "b".repeat(64),
                    adapter_contract: "candle-marian-0.11-v1".into(),
                    target_node_id: "text-worker".into(),
                    admin_user_id: admin.id,
                },
                format!("subtitle-text:full:{index}"),
                format!("subtitle-text-user:{}", admin.id),
            )
        };
        for index in 0..32 {
            assert!(
                matches!(
                    store
                        .enqueue_job(translation(index))
                        .await
                        .expect("fill the queue"),
                    EnqueueOutcome::Accepted { .. }
                ),
                "{backend}: {index}"
            );
        }
        assert!(
            matches!(
                store
                    .enqueue_job(translation(32))
                    .await
                    .expect("one too many"),
                EnqueueOutcome::QueueFull
            ),
            "{backend}"
        );
        let check = store
            .enqueue_job(enqueue(
                JobPayload::SubtitleTextModelOperation {
                    action: plurx_core::store::background_jobs_transcription::ModelAction::Install,
                    model_id: "opus-mt-mul-en".into(),
                    catalog_revision: "fixture".into(),
                    model_sha256: "b".repeat(64),
                    adapter_contract: "candle-marian-0.11-v1".into(),
                    target_node_id: "text-worker".into(),
                    target_boot_id: uuid::Uuid::new_v4().to_string(),
                    admin_user_id: 0,
                },
                "subtitle-text:self-install".into(),
                "subtitle-text-self-install".into(),
            ))
            .await
            .expect("model check");
        assert!(
            matches!(check, EnqueueOutcome::Accepted { .. }),
            "{backend}: {check:?}"
        );
    })
    .await;
}

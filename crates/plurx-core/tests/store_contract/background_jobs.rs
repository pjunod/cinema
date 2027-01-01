use super::{for_each_backend, seed_file, set_storage_domains};
#[cfg(feature = "hiqlite-contract-tests")]
use super::{
    open_contract_hiqlite_store, populated_current_import_fixture, ContractCluster,
    CONTRACT_API_SECRET, HIQLITE_CASE,
};
use plurx_core::domain::PretranscodeRequirements;
use plurx_core::store::background_jobs::*;

// A real queued/claimed metadata job retains the same source-reader reservation
// as the long-running production holder that exposed model/range starvation.
async fn metadata_source_request(
    store: &dyn plurx_core::store::Store,
    library_id: i64,
    now_ms: i64,
) -> ClaimJob {
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::MetadataRefresh {
                library_id,
                generation: id.clone(),
            },
            dedupe_key: id.clone(),
            priority: 0,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "source-resource-regression".into(),
                request_id: id.clone(),
                request_digest: "9".repeat(64),
                consumer_kind: "metadata".into(),
                consumer_ref: id.clone(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue metadata reader");
    ClaimJob {
        job_id: id,
        expected_revision: 0,
        node_id: "worker".into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::MetadataRefresh,
        payload_version: 1,
        now_ms,
        dispatched_at_ms: now_ms,
    }
}

#[tokio::test]
async fn text_model_install_claim_does_not_wait_for_metadata_source_reader() {
    use plurx_core::store::background_jobs_transcription::ModelAction;
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "text-model-resource").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let library_id = store
            .get_item(file.item_id)
            .await
            .expect("item")
            .expect("item")
            .library_id;
        let admin = store
            .create_user("text-model-admin", "hash", true)
            .await
            .expect("admin");
        let metadata = metadata_source_request(store.as_ref(), library_id, 1000).await;
        assert!(
            matches!(
                store
                    .claim_job(metadata.clone())
                    .await
                    .expect("metadata claim"),
                ClaimOutcome::Claimed { .. }
            ),
            "{backend}"
        );
        let id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::SubtitleTextModelOperation {
                    action: ModelAction::Install,
                    model_id: "opus-mt-mul-en".into(),
                    catalog_revision: "plurx-marian-mul-en-v1".into(),
                    model_sha256: "a".repeat(64),
                    adapter_contract: "candle-marian-0.11-v1".into(),
                    target_node_id: "worker".into(),
                    target_boot_id: uuid::Uuid::new_v4().to_string(),
                    admin_user_id: admin.id,
                },
                dedupe_key: id.clone(),
                priority: 0,
                not_before_ms: 1001,
                now_ms: 1001,
                request: JobRequest {
                    scope: "subtitle-text-model".into(),
                    request_id: id.clone(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "subtitle_text_translation".into(),
                    consumer_ref: id.clone(),
                    target_node_id: Some("worker".into()),
                    deadline_ms: Some(100000),
                    retain_identity: true,
                },
            })
            .await
            .expect("text model enqueue");
        let outcome = store
            .claim_artifact_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: "worker".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleTextModelOperation,
                payload_version: 1,
                now_ms: 1002,
                dispatched_at_ms: 1002,
            })
            .await
            .expect("text model claim");
        assert!(
            matches!(outcome, ClaimOutcome::Claimed { .. }),
            "{backend}: artifact download must not wait for metadata"
        );
        let holders = store
            .source_io_holders(1002)
            .await
            .expect("source reservations");
        assert!(
            holders.iter().any(|held| held.work_id == metadata.job_id),
            "{backend}"
        );
        assert!(
            !holders.iter().any(|held| held.work_id == id),
            "{backend}: model setup must not own media reader"
        );
    })
    .await;
}

#[tokio::test]
async fn fragment_admission_receipts_cannot_bypass_analysis_or_source_fences() {
    for_each_backend(|store, backend| async move {
        for scenario in ["replay", "cancelled", "reclaimed", "source_changed"] {
            let prefix = format!("fragment-receipt-{scenario}");
            let (_, file_id) = seed_file(&store, &prefix).await;
            let file = store.get_file(file_id).await.expect("file").expect("file");
            let source = "a".repeat(64);
            let pipeline = "b".repeat(64);
            let cache_key = plurx_core::store::cluster_fragment_index_key(
                file_id, file.size, file.mtime, &source, &pipeline,
            ).expect("fragment identity");
            let mut stale = None;
            let mut now_ms = 1_000;
            let analysis_request = if scenario == "source_changed" {
                None
            } else {
                let request = plurx_core::store::NewAnalysisRequest {
                    request_id: uuid::Uuid::new_v4().to_string(), file_id,
                    source_size: file.size, source_mtime: file.mtime,
                    component: "fragment_index".into(), pipeline_version: pipeline.clone(),
                    video_identity: String::new(), requested_generation: prefix.clone(),
                    priority: "normal".into(), trigger: "background".into(),
                    force_rebuild: false, target_node_id: "node-a".into(),
                    not_before_ms: now_ms, created_at_ms: now_ms,
                };
                store.enqueue_analysis_request(&request).await.expect("analysis request");
                let first = store.claim_analysis_request("node-a", now_ms, now_ms + 20)
                    .await.expect("claim").expect("claim");
                stale = Some(first.clone());
                if scenario == "reclaimed" {
                    assert!(store.claim_analysis_request("node-a", now_ms + 20, now_ms + 1_020)
                        .await.expect("expire analysis owner").is_none());
                    now_ms += 20 + plurx_core::store::analysis_backoff_ms(
                        &request.request_id, 1, 5_000, 300_000,
                    );
                    let current = store.claim_analysis_request("node-a", now_ms, now_ms + 1_000)
                        .await.expect("reclaim").expect("current claim");
                    assert!(current.fence > first.fence);
                    Some(current)
                } else { Some(first) }
            };
            let mut input = EnqueueFragmentJob {
                job: plurx_core::store::NewClusterFragmentIndexJob {
                    cache_key: cache_key.clone(), file_id, source_size: file.size,
                    source_mtime: file.mtime, source_sha256: source, pipeline_sha256: pipeline,
                    priority: "normal".into(), trigger: "background".into(),
                    target_node_id: "node-a".into(), not_before_ms: now_ms, created_at_ms: now_ms,
                }, analysis_request, repair: false, now_ms,
            };
            let EnqueueOutcome::Accepted { job_id, .. } = store.enqueue_fragment_job(input.clone())
                .await.expect("valid initial handoff") else { panic!("{backend}/{scenario}: initial handoff refused") };
            if scenario == "source_changed" {
                assert!(matches!(store.enqueue_fragment_job(input.clone()).await.expect("ordinary replay"),
                    EnqueueOutcome::Existing { cancelled: false, .. }));
                store.upsert_file(file.item_id, &format!("/{prefix}/movie.mkv"), file.size,
                    file.mtime + 1, &plurx_core::domain::ProbeResult::default())
                    .await.expect("replace source generation");
            } else {
                input.analysis_request = stale;
                if scenario == "cancelled" {
                    store.cancel_analysis_request_admin(
                        &input.analysis_request.as_ref().expect("analysis").request_id, now_ms + 1,
                    ).await.expect("cancel submitted analysis");
                }
                // Receipt reuse used to let a stale caller raise both priorities.
                input.analysis_request.as_mut().expect("analysis").priority = "foreground".into();
            }
            input.job.priority = "foreground".into();
            let before = serde_json::json!({
                "job": store.background_job(&job_id).await.expect("before job"),
                "waiters": store.job_waiters(WaiterQuery { job_id: job_id.clone(), after: None, limit: 100 }).await.expect("before waiters").waiters,
                "domain": store.cluster_fragment_index_job(&cache_key, "node-a").await.expect("before domain"),
            });
            let outcome = store.enqueue_fragment_job(input).await.expect("fenced replay verdict");
            assert!(matches!((&outcome, scenario), (EnqueueOutcome::SourceChanged, "source_changed")
                | (EnqueueOutcome::RequestFenced, "replay" | "cancelled" | "reclaimed")),
                "{backend}/{scenario}: {outcome:?}");
            let after = serde_json::json!({
                "job": store.background_job(&job_id).await.expect("after job"),
                "waiters": store.job_waiters(WaiterQuery { job_id: job_id.clone(), after: None, limit: 100 }).await.expect("after waiters").waiters,
                "domain": store.cluster_fragment_index_job(&cache_key, "node-a").await.expect("after domain"),
            });
            assert_eq!(after, before, "{backend}/{scenario}: fenced replay mutated durable state");
        }
    }).await;
}

#[tokio::test]
async fn background_jobs_transcode_publication_is_atomic_idempotent_and_source_fenced() {
    for_each_backend(|store, backend| async move {
        for (index, scenario) in ["published", "source_replaced", "cancelled"]
            .into_iter()
            .enumerate()
        {
            // A failed or cancelled source reader keeps its physical slot for
            // the original 30-second lease. Give each scenario a later clock.
            let now_ms = 1_000 + index as i64 * 40_000;
            let (_, file_id) = seed_file(&store, &format!("background-{scenario}")).await;
            let file = store.get_file(file_id).await.expect("file").expect("file");
            let job_id = uuid::Uuid::new_v4().to_string();
            let recipe = match scenario {
                "published" => "a".repeat(64),
                "source_replaced" => "b".repeat(64),
                _ => "c".repeat(64),
            };
            let accepted = store
                .enqueue_job(EnqueueJob {
                    id: job_id.clone(),
                    payload: JobPayload::TranscodePrepare {
                        file_id,
                        source_generation: format!("source:{file_id}"),
                        source_size: file.size,
                        source_mtime: file.mtime,
                        recipe_key: recipe.clone(),
                        target_height: 720,
                        policy_generation: "policy:1".to_owned(),
                        requirements: PretranscodeRequirements {
                            version: 1,
                            decoder: "h264".to_owned(),
                            acceptable_encoder_families: vec!["software".to_owned()],
                            output_contract: "hls-v1".to_owned(),
                            tone_map: false,
                            output_grade: "sdr".to_owned(),
                            scratch_bytes: 1_024,
                        },
                        reason: "recent".to_owned(),
                    },
                    dedupe_key: format!("transcode:{recipe}"),
                    priority: 1,
                    not_before_ms: now_ms,
                    now_ms,
                    request: JobRequest {
                        scope: "internal:pretranscode".to_owned(),
                        request_id: job_id.clone(),
                        request_digest: recipe.clone(),
                        consumer_kind: "pretranscode".to_owned(),
                        consumer_ref: job_id.clone(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .unwrap_or_else(|error| panic!("{backend}: enqueue: {error}"));
            assert!(matches!(accepted, EnqueueOutcome::Accepted { .. }));
            let claim = store
                .claim_job(ClaimJob {
                    job_id: job_id.clone(),
                    expected_revision: 0,
                    node_id: "node-a".to_owned(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::TranscodePrepare,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                })
                .await
                .unwrap_or_else(|error| panic!("{backend}: claim: {error}"));
            let ClaimOutcome::Claimed { job } = claim else {
                panic!("{backend}: claimed")
            };
            if scenario == "published" {
                let metrics = store
                    .prometheus_store_snapshot("node-a", 2)
                    .await
                    .expect("metrics");
                let slot = JOB_METRIC_STATES
                    .iter()
                    .position(|state| *state == "running")
                    .expect("state");
                assert_eq!(metrics.background_jobs.counts[slot], 1, "{backend}");
                assert_eq!(
                    metrics.background_jobs.oldest_age_seconds[slot], 1,
                    "{backend}"
                );
                assert_eq!(
                    metrics.background_jobs.source_io_reservations, 1,
                    "{backend}"
                );
                assert_eq!(metrics.background_jobs.legacy_pending, 0, "{backend}");
            }
            let publication = PublishTranscodeJob {
                token: job.token.expect("token"),
                output: TranscodeJobOutput {
                    recipe_hash: recipe,
                    recipe_version: 1,
                    relative_dir: scenario.to_owned(),
                    bytes: 100,
                    expected_previous_bytes: None,
                    manifest_digest: "d".repeat(64),
                },
                now_ms: now_ms + 1_000,
            };
            if scenario == "source_replaced" {
                store
                    .upsert_file(
                        file.item_id,
                        file.path.to_str().expect("path"),
                        file.size + 1,
                        file.mtime + 1,
                        &Default::default(),
                    )
                    .await
                    .expect("rescan");
            } else if scenario == "cancelled" {
                store
                    .cancel_job(CancelJob {
                        job_id,
                        now_ms: now_ms + 500,
                    })
                    .await
                    .expect("cancel");
            }
            let result = store
                .publish_transcode_job(publication.clone())
                .await
                .unwrap_or_else(|error| panic!("{backend}: publish: {error}"));
            match scenario {
                "published" => {
                    assert!(
                        matches!(result, JobPublishOutcome::Published { .. }),
                        "{backend}: {result:?}"
                    );
                    let repeated = store
                        .publish_transcode_job(publication)
                        .await
                        .expect("reconcile");
                    assert!(matches!(
                        repeated,
                        JobPublishOutcome::AlreadyPublished { .. }
                    ));
                }
                "source_replaced" => assert!(matches!(result, JobPublishOutcome::LostOwnership)),
                _ => assert!(matches!(result, JobPublishOutcome::LostOwnership)),
            }
            assert_eq!(
                store.cache_bytes("node-a").await.expect("cache bytes"),
                100,
                "{backend}: only the first successful publication may create a cache location"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn background_transcode_copies_preserve_source_proof_and_settle_only_the_receiving_target() {
    for_each_backend(|store, backend| async move {
        use plurx_core::store::background_jobs_transcode::artifact_key;
        let (_, file_id) = seed_file(&store, "transcode-copies").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let id = uuid::Uuid::new_v4().to_string();
        let recipe = "a".repeat(64);
        let manifest = "d".repeat(64);
        let long_target = "z".repeat(256);
        for target in ["node-a", "node-b", long_target.as_str()] {
            let mut input = preparation_request(&file, &id, 1_000);
            input.id = uuid::Uuid::new_v4().to_string();
            input.request.request_id = uuid::Uuid::new_v4().to_string();
            input.request.target_node_id = Some(target.into());
            assert!(matches!(
                store.enqueue_job(input).await.expect("demand"),
                EnqueueOutcome::Accepted { .. }
            ));
        }
        let candidate = store
            .job_candidates(CandidateQuery {
                node_id: "node-a".into(),
                kinds: vec![JobKind::TranscodePrepare],
                after: None,
                now_ms: 1_001,
                limit: 8,
                admissible_only: false,
            })
            .await
            .expect("candidate")
            .jobs
            .remove(0);
        let parent = candidate.id.clone();
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: parent.clone(),
                expected_revision: candidate.revision,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::TranscodePrepare,
                payload_version: 1,
                now_ms: 1_001,
                dispatched_at_ms: 1_001,
            })
            .await
            .expect("producer")
        else {
            panic!("{backend}: producer not claimed")
        };
        let output = TranscodeJobOutput {
            recipe_hash: recipe.clone(),
            recipe_version: 1,
            relative_dir: "aa/original".into(),
            bytes: 100,
            expected_previous_bytes: None,
            manifest_digest: manifest.clone(),
        };
        assert!(matches!(
            store
                .publish_transcode_job(PublishTranscodeJob {
                    token: job.token.expect("token"),
                    output: output.clone(),
                    now_ms: 1_002,
                })
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        let key = artifact_key(&recipe, &manifest);
        let holders = store.transcode_copy_sources(&key).await.expect("holders");
        assert_eq!(holders.len(), 1, "{backend}");
        assert_eq!(holders[0].source_size, file.size);
        let intents = store.delivery_intents(1_003).await.expect("outbox");
        assert_eq!(intents.len(), 2, "{backend}: two receiving nodes");
        for intent in intents {
            assert_eq!(intent.artifact_key, key);
            let target = intent.target_node_id.clone();
            let (payload, digest) = plurx_core::store::background_jobs::hydration_identity(&key, &target).expect("shared identity");
            let hot_request_id = uuid::Uuid::new_v4().to_string();
            let hot = EnqueueJob {
                id: uuid::Uuid::new_v4().to_string(), payload,
                dedupe_key: format!("hydrate:{digest}"), priority: 0,
                not_before_ms: 1_003, now_ms: 1_003,
                request: JobRequest {
                    scope: "automatic:hot-copy".into(), request_id: hot_request_id.clone(),
                    request_digest: digest, consumer_kind: "hot_copy".into(), consumer_ref: key.clone(),
                    target_node_id: Some(target.clone()), deadline_ms: Some(1_000_000), retain_identity: false,
                },
            };
            let before = if target == "node-b" { Some(store.enqueue_job(hot.clone()).await.expect("hot first")) } else { None };
            let EnqueueOutcome::Accepted { job_id, .. } = store
                .enqueue_delivery(intent, 1_003)
                .await
                .expect("admit delivery")
            else {
                panic!("{backend}: delivery not admitted")
            };
            let hot_outcome = match before {
                Some(outcome) => outcome,
                None => store.enqueue_job(hot).await.expect("hot second"),
            };
            let EnqueueOutcome::Accepted { job_id: hot_job, .. } = hot_outcome else { panic!("{backend}: hot interest refused") };
            assert_eq!(hot_job, job_id, "{backend}: both admission orders share one hydration job, including a 256-byte target");
            store.cancel_waiter(CancelWaiter {
                scope: "automatic:hot-copy".into(), request_id: hot_request_id, now_ms: 1_003,
            }).await.expect("cancel only forecast");
            let waiters = store.job_waiters(WaiterQuery { job_id: job_id.clone(), after: None, limit: 8 }).await.expect("independent interests");
            assert_eq!(waiters.waiters.len(), 2);
            assert!(waiters.waiters.iter().any(|waiter| waiter.scope.starts_with("delivery:") && waiter.state == "pending"));
            assert!(waiters.waiters.iter().any(|waiter| waiter.scope == "automatic:hot-copy" && waiter.state == "cancelled"));
            let copy = store
                .background_job(&job_id)
                .await
                .expect("copy")
                .expect("copy");
            let ClaimOutcome::Claimed { job } = store
                .claim_job(ClaimJob {
                    job_id,
                    expected_revision: copy.revision,
                    node_id: target.clone(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::ArtifactHydrate,
                    payload_version: 1,
                    now_ms: 1_004,
                    dispatched_at_ms: 1_004,
                })
                .await
                .expect("copy claim")
            else {
                panic!("{backend}: copy not claimed")
            };
            assert!(
                store
                    .background_staging_jobs(&target)
                    .await
                    .expect("copy staging inventory")
                    .contains(&job.id),
                "{backend}: hydration owns cache bytes"
            );
            let mut publication = PublishTranscodeJob {
                token: job.token.expect("copy token"),
                output: output.clone(),
                now_ms: 1_005,
            };
            publication.output.relative_dir = format!("aa/copy-{target}");
            if target == "node-b" {
                let mut stale = publication.clone();
                stale.token.fence += 1;
                assert!(matches!(
                    store.publish_transcode_job(stale).await.expect("stale"),
                    JobPublishOutcome::LostOwnership
                ));
                let mut wrong_manifest = publication.clone();
                wrong_manifest.output.manifest_digest = "e".repeat(64);
                assert!(matches!(
                    store
                        .publish_transcode_job(wrong_manifest)
                        .await
                        .expect("wrong manifest"),
                    JobPublishOutcome::LostOwnership
                ));
                assert!(matches!(
                    store
                        .publish_transcode_job(publication.clone())
                        .await
                        .expect("copy publish"),
                    JobPublishOutcome::Published { .. }
                ));
                assert!(matches!(
                    store
                        .publish_transcode_job(publication)
                        .await
                        .expect("ack replay"),
                    JobPublishOutcome::AlreadyPublished { .. }
                ));
                let holders = store
                    .transcode_copy_sources(&key)
                    .await
                    .expect("verified holders");
                assert_eq!(holders.len(), 2);
                assert!(holders.iter().all(
                    |holder| holder.built_by_node_id == "node-a" && holder.built_at_ms == 1_002
                ));
                let waiters = store
                    .job_waiters(WaiterQuery {
                        job_id: parent.clone(),
                        after: None,
                        limit: 8,
                    })
                    .await
                    .expect("waiters");
                assert_eq!(
                    waiters
                        .waiters
                        .iter()
                        .find(|waiter| waiter.target_node_id.as_deref() == Some("node-b"))
                        .expect("B")
                        .state,
                    "succeeded"
                );
                assert_eq!(
                    waiters
                        .waiters
                        .iter()
                        .find(|waiter| waiter.target_node_id.as_deref() == Some(long_target.as_str()))
                        .expect("C")
                        .state,
                    "awaiting_hydration"
                );
            } else {
                store
                    .upsert_file(
                        file.item_id,
                        file.path.to_str().expect("path"),
                        file.size + 1,
                        file.mtime + 1,
                        &Default::default(),
                    )
                    .await
                    .expect("replace source");
                assert!(matches!(
                    store
                        .publish_transcode_job(publication)
                        .await
                        .expect("stale source"),
                    JobPublishOutcome::SourceChanged
                ));
                assert!(store
                    .transcode_copy_sources(&key)
                    .await
                    .expect("current holders")
                    .is_empty());
                assert!(store
                    .cache_hit(&recipe, &target)
                    .await
                    .expect("C cache")
                    .is_none());
            }
        }
    })
    .await;
}

#[tokio::test]
async fn background_jobs_one_fragment_build_keeps_remote_delivery_durable() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "durable-fragment-delivery").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source_sha256 = "a".repeat(64);
        let pipeline_digest = "b".repeat(64);
        let cache_key = plurx_core::store::cluster_fragment_index_key(
            file_id,
            file.size,
            file.mtime,
            &source_sha256,
            &pipeline_digest,
        )
        .expect("key");
        let id = uuid::Uuid::new_v4().to_string();
        let payload = JobPayload::FragmentIndexBuild {
            file_id,
            source_generation: cache_key.clone(),
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256: source_sha256.clone(),
            cache_key: cache_key.clone(),
            pipeline_digest: pipeline_digest.clone(),
        };
        for (index, target) in ["node-a", "node-b", "node-b"].into_iter().enumerate() {
            let outcome = store
                .enqueue_job(EnqueueJob {
                    id: if index == 0 {
                        id.clone()
                    } else {
                        uuid::Uuid::new_v4().to_string()
                    },
                    payload: payload.clone(),
                    dedupe_key: format!("fragment:{cache_key}"),
                    priority: 2,
                    not_before_ms: 1_000,
                    now_ms: 1_000,
                    request: JobRequest {
                        scope: "user:1".into(),
                        request_id: format!("fragment-{index}"),
                        request_digest: "c".repeat(64),
                        consumer_kind: "analysis".into(),
                        consumer_ref: index.to_string(),
                        target_node_id: Some(target.into()),
                        deadline_ms: None,
                        retain_identity: true,
                    },
                })
                .await
                .unwrap_or_else(|error| panic!("{backend}: enqueue: {error}"));
            assert!(matches!(outcome, EnqueueOutcome::Accepted { job_id, .. } if job_id == id));
        }
        store
            .cancel_waiter(CancelWaiter {
                scope: "user:1".into(),
                request_id: "fragment-2".into(),
                now_ms: 1_001,
            })
            .await
            .expect("cancel one interest");
        let viewer = ArtifactViewerInterest {
            cache_key: cache_key.clone(),
            file_id,
            target_node_id: "node-b".into(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
            playback_id: "remote-fragment-viewer".into(),
            now_ms: 1_001,
        };
        assert!(store
            .join_artifact_viewer(viewer.clone())
            .await
            .expect("join remote viewer"));
        let revision = store
            .background_job(&id)
            .await
            .expect("read")
            .expect("job")
            .revision;
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: revision,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: 1_002,
                dispatched_at_ms: 1_002,
            })
            .await
            .expect("build claim")
        else {
            panic!("{backend}: build not claimed")
        };
        let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
            cache_key: cache_key.clone(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256,
            pipeline_sha256: pipeline_digest,
            blob_sha256: "d".repeat(64),
            bytes: 100,
            built_by_node_id: "node-a".into(),
            built_at_ms: 1_003,
        };
        let publication = PublishFragmentJob {
            token: job.token.expect("token"),
            artifact: artifact.clone(),
            now_ms: 1_003,
        };
        assert!(matches!(
            store
                .publish_fragment_job(publication.clone())
                .await
                .expect("build publication"),
            JobPublishOutcome::Published { .. }
        ));
        assert!(matches!(
            store
                .publish_fragment_job(publication)
                .await
                .expect("lost acknowledgement replay"),
            JobPublishOutcome::AlreadyPublished { .. }
        ));
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: id.clone(),
                after: None,
                limit: 100,
            })
            .await
            .expect("receipts")
            .waiters;
        assert_eq!(waiters.len(), 4, "{backend}");
        assert!(
            waiters
                .iter()
                .any(|waiter| waiter.request_id == viewer.consumer_id()
                    && waiter.state == "awaiting_hydration"),
            "{backend}: the viewer follows the exact parent into target hydration"
        );
        // A scheduler restart needs no in-memory callback to recover this intent.
        let intents = store.delivery_intents(1_004).await.expect("durable outbox");
        assert_eq!(intents.len(), 1, "{backend}");
        assert_eq!(intents[0].target_node_id, "node-b");
        assert_eq!(
            intents[0].priority, 3,
            "{backend}: viewer priority reaches hydration"
        );
        let EnqueueOutcome::Accepted {
            job_id: hydration_id,
            ..
        } = store
            .enqueue_delivery(intents[0].clone(), 1_004)
            .await
            .expect("schedule delivery")
        else {
            panic!("{backend}: hydration not admitted")
        };
        assert_eq!(
            store
                .background_job(&hydration_id)
                .await
                .expect("hydration job")
                .expect("hydration exists")
                .priority,
            3,
            "{backend}: hydration retains its viewer priority"
        );
        assert!(store
            .delivery_intents(1_005)
            .await
            .expect("scheduled outbox")
            .is_empty());
        assert!(matches!(
            store
                .enqueue_delivery(intents[0].clone(), 1_005)
                .await
                .expect("retry scheduler acknowledgement"),
            EnqueueOutcome::Existing { .. }
        ));
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: hydration_id.clone(),
                expected_revision: 0,
                node_id: "node-b".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::ArtifactHydrate,
                payload_version: 1,
                now_ms: 1_005,
                dispatched_at_ms: 1_005,
            })
            .await
            .expect("delivery claim")
        else {
            panic!("{backend}: delivery not claimed")
        };
        assert!(matches!(
            store
                .publish_fragment_job(PublishFragmentJob {
                    token: job.token.expect("token"),
                    artifact: artifact.clone(),
                    now_ms: 1_006
                })
                .await
                .expect("delivery publication"),
            JobPublishOutcome::Published { .. }
        ));
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: id,
                after: None,
                limit: 100,
            })
            .await
            .expect("delivered receipts")
            .waiters;
        assert_eq!(waiters.len(), 4, "{backend}");
        assert!(
            waiters
                .iter()
                .any(|waiter| waiter.request_id == viewer.consumer_id()
                    && waiter.state == "succeeded"),
            "{backend}: target delivery settles the viewer independently"
        );
        assert_eq!(
            store
                .cluster_fragment_index_artifact(&cache_key)
                .await
                .expect("artifact")
                .expect("artifact"),
            artifact,
            "hydration preserves the original builder: {backend}"
        );
        // Losing a repaired copy in a later rate window must not be hidden
        // behind the previous repair's seven-day receipt.
        let mut prior_repair = None;
        for now_ms in [2_000, 3_602_000] {
            store
                .forget_cluster_fragment_index_location(&cache_key, "node-a")
                .await
                .expect("lose local holder");
            let replacement = plurx_core::store::NewClusterFragmentIndexJob {
                cache_key: cache_key.clone(),
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                source_sha256: artifact.source_sha256.clone(),
                pipeline_sha256: artifact.pipeline_sha256.clone(),
                priority: "normal".into(),
                trigger: "background".into(),
                target_node_id: "node-a".into(),
                not_before_ms: now_ms,
                created_at_ms: now_ms,
            };
            let input = EnqueueFragmentJob {
                job: replacement.clone(),
                analysis_request: None,
                repair: true,
                now_ms,
            };
            let EnqueueOutcome::Accepted { job_id, .. } = store
                .enqueue_fragment_job(input.clone())
                .await
                .expect("repair admission")
            else {
                panic!("{backend}: a new repair window was suppressed");
            };
            assert_ne!(prior_repair.as_ref(), Some(&job_id));
            assert!(matches!(
                store
                    .enqueue_fragment_job(input)
                    .await
                    .expect("same window replay"),
                EnqueueOutcome::Existing { .. }
            ));
            let ClaimOutcome::Claimed { job } = store
                .claim_job(ClaimJob {
                    job_id: job_id.clone(),
                    expected_revision: 0,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::FragmentIndexBuild,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                })
                .await
                .expect("repair claim")
            else {
                panic!("{backend}: repair was not claimable");
            };
            assert!(matches!(
                store
                    .publish_fragment_job(PublishFragmentJob {
                        token: job.token.expect("repair token"),
                        artifact: artifact.clone(),
                        now_ms: now_ms + 1,
                    })
                    .await
                    .expect("repair publication"),
                JobPublishOutcome::Published { .. }
            ));
            assert!(!store
                .requeue_cluster_fragment_index(&replacement)
                .await
                .expect("completed receipt is not pending work"));
            prior_repair = Some(job_id);
        }
    })
    .await;
}

/// A rebuild of a published index that only ran out of time in the queue is
/// asked for again: its copy still waits for it. One an administrator
/// cancelled is not.
#[tokio::test]
async fn an_index_repair_that_expired_in_the_queue_is_asked_for_again() {
    for_each_backend(|store, backend| async move {
        const HOUR: i64 = 3_600_000;
        let (_, file_id) = seed_file(&store, "expired-index-repair").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source_sha256 = "a".repeat(64);
        let pipeline_sha256 = "b".repeat(64);
        let cache_key = plurx_core::store::cluster_fragment_index_key(
            file_id,
            file.size,
            file.mtime,
            &source_sha256,
            &pipeline_sha256,
        )
        .expect("key");
        let ask = |repair, now_ms| {
            let input = EnqueueFragmentJob {
                job: plurx_core::store::NewClusterFragmentIndexJob {
                    cache_key: cache_key.clone(),
                    file_id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source_sha256.clone(),
                    pipeline_sha256: pipeline_sha256.clone(),
                    priority: "normal".into(),
                    trigger: "background".into(),
                    target_node_id: String::new(),
                    not_before_ms: now_ms,
                    created_at_ms: now_ms,
                },
                analysis_request: None,
                repair,
                now_ms,
            };
            let store = store.clone();
            async move { store.enqueue_fragment_job(input).await.expect("enqueue") }
        };
        let EnqueueOutcome::Accepted { job_id, .. } = ask(false, 1_000).await else {
            panic!("{backend}: build")
        };
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id,
                expected_revision: 0,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: 1_001,
                dispatched_at_ms: 1_001,
            })
            .await
            .expect("claim")
        else {
            panic!("{backend}: not claimed")
        };
        let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
            cache_key: cache_key.clone(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256: source_sha256.clone(),
            pipeline_sha256: pipeline_sha256.clone(),
            blob_sha256: "d".repeat(64),
            bytes: 100,
            built_by_node_id: "node-a".into(),
            built_at_ms: 1_003,
        };
        assert!(matches!(
            store
                .publish_fragment_job(PublishFragmentJob {
                    token: job.token.expect("token"),
                    artifact,
                    now_ms: 1_002,
                })
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        store
            .forget_cluster_fragment_index_location(&cache_key, "node-a")
            .await
            .expect("lose the only holder");

        // Asked for through the turn of two hours, with upkeep just before
        // each new request: the build keeps its place.
        let first = ask(true, 2 * HOUR + 1_200_000).await;
        let EnqueueOutcome::Accepted { job_id: queued, .. } = first else {
            panic!("{backend}: repair: {first:?}")
        };
        let mut last = 0;
        for now_ms in [3 * HOUR + 8_000, 4 * HOUR + 25_000] {
            store.maintain_jobs(now_ms - 1).await.expect("upkeep");
            let joined = ask(true, now_ms).await;
            let EnqueueOutcome::Accepted { job_id, .. } = joined else {
                panic!("{backend}: renewal: {joined:?}")
            };
            assert_eq!(job_id, queued, "{backend}: the build lost its place");
            last = now_ms;
        }

        // The copy's server stops asking for longer than that.
        let end = last + 2 * HOUR;
        store.maintain_jobs(end).await.expect("upkeep");
        let expired = store
            .background_job(&queued)
            .await
            .expect("read")
            .expect("job");
        assert_eq!(expired.state, JobState::Cancelled, "{backend}");
        let automatic = ask(false, end + 1).await;
        assert!(
            !matches!(automatic, EnqueueOutcome::Accepted { .. }),
            "{backend}: only a repair is let through: {automatic:?}"
        );
        let again = ask(true, end + 1).await;
        let EnqueueOutcome::Accepted { job_id, .. } = again else {
            panic!("{backend}: a repair that expired was refused: {again:?}")
        };
        assert_ne!(job_id, queued, "{backend}");

        store
            .cancel_job(CancelJob {
                job_id,
                now_ms: end + 2,
            })
            .await
            .expect("cancel");
        let refused = ask(true, end + HOUR).await;
        assert!(
            matches!(refused, EnqueueOutcome::DomainTerminal),
            "{backend}: a cancelled repair came back: {refused:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn the_last_fragment_copy_is_kept_while_another_node_is_owed_it() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "owed-fragment-copy").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let (source, pipeline) = ("a".repeat(64), "b".repeat(64));
        let cache_key = plurx_core::store::cluster_fragment_index_key(
            file_id, file.size, file.mtime, &source, &pipeline,
        )
        .expect("key");
        let id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload: JobPayload::FragmentIndexBuild {
                    file_id,
                    source_generation: cache_key.clone(),
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source.clone(),
                    cache_key: cache_key.clone(),
                    pipeline_digest: pipeline.clone(),
                },
                dedupe_key: format!("fragment:{cache_key}"),
                priority: 2,
                not_before_ms: 1_000,
                now_ms: 1_000,
                request: JobRequest {
                    scope: "user:1".into(),
                    request_id: "owed".into(),
                    request_digest: "c".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: "owed".into(),
                    target_node_id: Some("node-b".into()),
                    deadline_ms: Some(5_000),
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue");
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: id,
                expected_revision: 0,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: 1_001,
                dispatched_at_ms: 1_001,
            })
            .await
            .expect("claim")
        else {
            panic!("{backend}: build not claimed")
        };
        let published = store
            .publish_fragment_job(PublishFragmentJob {
                token: job.token.expect("token"),
                artifact: plurx_core::store::ClusterFragmentIndexArtifact {
                    cache_key: cache_key.clone(),
                    file_id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source,
                    pipeline_sha256: pipeline,
                    blob_sha256: "d".repeat(64),
                    bytes: 100,
                    built_by_node_id: "node-a".into(),
                    built_at_ms: 1_002,
                },
                now_ms: 1_002,
            })
            .await
            .expect("publish");
        assert!(matches!(published, JobPublishOutcome::Published { .. }));
        let owed = |node: &'static str, now_ms: i64| {
            let store = store.clone();
            async move {
                store
                    .owed_cluster_fragment_index_copies(node, now_ms)
                    .await
                    .expect("owed copies")
            }
        };
        let holder = |node: &str| plurx_core::store::ClusterFragmentIndexLocation {
            cache_key: cache_key.clone(),
            node_id: node.into(),
            bytes: 100,
            verified_at_ms: 1_002,
            last_seen_at_ms: 1_002,
        };
        let kept = [cache_key.clone()];
        assert_eq!(owed("node-a", 2_000).await, kept, "{backend}: last copy");
        assert!(owed("node-b", 2_000).await.is_empty(), "{backend}: no copy");
        assert!(
            owed("node-a", 5_001).await.is_empty(),
            "{backend}: nobody waits past the deadline"
        );
        store
            .put_cluster_fragment_index_location(&holder("node-c"))
            .await
            .expect("second holder");
        assert!(
            owed("node-a", 2_000).await.is_empty(),
            "{backend}: another node can supply it"
        );
        store
            .forget_cluster_fragment_index_location(&cache_key, "node-a")
            .await
            .expect("evicted");
        assert_eq!(owed("node-c", 2_000).await, kept, "{backend}: now the last");
    })
    .await;
}

#[tokio::test]
async fn background_jobs_fragment_targets_share_claims_and_keep_domain_history() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "durable-fragment-domain").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source = "a".repeat(64);
        let pipeline = "b".repeat(64);
        let key = plurx_core::store::cluster_fragment_index_key(
            file_id, file.size, file.mtime, &source, &pipeline,
        )
        .expect("key");
        let mut id = String::new();
        for target in ["node-a", "node-b"] {
            let outcome = store
                .enqueue_fragment_job(EnqueueFragmentJob {
                    job: plurx_core::store::NewClusterFragmentIndexJob {
                        cache_key: key.clone(),
                        file_id,
                        source_size: file.size,
                        source_mtime: file.mtime,
                        source_sha256: source.clone(),
                        pipeline_sha256: pipeline.clone(),
                        priority: "normal".into(),
                        trigger: "background".into(),
                        target_node_id: target.into(),
                        not_before_ms: 1_000,
                        created_at_ms: 1_000,
                    },
                    analysis_request: None,
                    repair: false,
                    now_ms: 1_000,
                })
                .await
                .unwrap_or_else(|error| panic!("{backend}: admit target: {error}"));
            let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
                panic!("{backend}: not accepted: {outcome:?}")
            };
            if id.is_empty() {
                id = job_id;
            } else {
                assert_eq!(id, job_id);
            }
        }
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: "node-c".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: 1_001,
                dispatched_at_ms: 1_001,
            })
            .await
            .expect("claim")
        else {
            panic!("{backend}: not claimed")
        };
        for target in ["node-a", "node-b"] {
            let domain = store
                .cluster_fragment_index_job(&key, target)
                .await
                .expect("domain row")
                .expect("domain row");
            assert_eq!(domain.owner_node_id, "node-c", "{backend}");
            assert_eq!(domain.state, "running");
            assert_eq!(domain.attempts, 1);
        }
        store
            .fail_fragment_job(FragmentJobFailure {
                token: job.token.expect("token"),
                code: plurx_core::content_analysis::IndexFailureCode::IndexBudgetExceeded,
                transient_allowlisted: false,
                diagnostic: Default::default(),
                now_ms: 1_002,
            })
            .await
            .expect("typed failure");
        for target in ["node-a", "node-b"] {
            let domain = store
                .cluster_fragment_index_job(&key, target)
                .await
                .expect("domain row")
                .expect("domain row");
            assert_eq!(domain.state, "queued");
            assert_eq!(domain.attempts, 1);
            assert_eq!(domain.attempt_errors, "index_budget_exceeded");
            assert!(domain.index_retry_deadline_ms > 1_002);
        }
    })
    .await;
}

#[tokio::test]
async fn background_retry_is_new_audited_interest_idempotent_and_source_fenced() {
    for_each_backend(|store, backend| async move {
        let (user_id, file_id) = seed_file(&store, "background-retry").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let original_id = uuid::Uuid::new_v4().to_string();
        let input = preparation_request(&file, &original_id, 1000);
        store.enqueue_job(input.clone()).await.expect("enqueue");
        let request_id = uuid::Uuid::new_v4().to_string();
        assert!(matches!(store.retry_background_job(&original_id, &request_id, user_id, 1001, None).await.expect("active conflict"), Some(EnqueueOutcome::Conflict)), "{backend}");
        store.cancel_job(CancelJob { job_id: original_id.clone(), now_ms: 1002 }).await.expect("cancel");
        let result = store.retry_background_job(&original_id, &request_id, user_id, 1003, None).await.expect("retry");
        let Some(EnqueueOutcome::Accepted { job_id, .. }) = result else { panic!("{backend}: retry: {result:?}"); };
        assert_ne!(job_id, original_id);
        let retried = store.background_job(&job_id).await.expect("read").expect("new job");
        assert_eq!(retried.priority, 2);
        assert_eq!(retried.failed_attempts, 0);
        assert_eq!(store.background_job(&original_id).await.expect("original").expect("original").state, JobState::Cancelled);
        assert!(matches!(store.retry_background_job(&original_id, &request_id, user_id, 1004, None).await.expect("replay"), Some(EnqueueOutcome::Existing { job_id: replay, .. }) if replay == job_id));
        let waiters = store.job_waiters(WaiterQuery { job_id: job_id.clone(), after: None, limit: 100 }).await.expect("audit");
        assert_eq!(waiters.waiters.len(), 1);
        assert_eq!(waiters.waiters[0].consumer_ref, original_id);
        assert_eq!(waiters.waiters[0].scope, format!("user:{user_id}"));
        store.upsert_file(file.item_id, file.path.to_str().expect("path"), file.size + 1, file.mtime + 1, &Default::default()).await.expect("replace source");
        assert!(matches!(store.retry_background_job(&original_id, &uuid::Uuid::new_v4().to_string(), user_id, 1005, None).await.expect("source refusal"), Some(EnqueueOutcome::SourceChanged)), "{backend}");
        // The original retry receipt is still stable after replacement.
        assert!(matches!(store.retry_background_job(&original_id, &request_id, user_id, 1006, None).await.expect("replay after replacement"), Some(EnqueueOutcome::Existing { job_id: replay, .. }) if replay == job_id));
    }).await;
}

/// The Activity page's controls on every backend: a pinned retry is placed
/// in its own enqueue's transaction, front and pin move queued work, and the
/// list and overview read it back.
#[tokio::test]
async fn background_retry_pins_to_one_node_in_its_enqueue() {
    for_each_backend(|store, backend| async move {
        let (user_id, file_id) = seed_file(&store, "background-retry-pinned").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let original_id = uuid::Uuid::new_v4().to_string();
        store.enqueue_job(preparation_request(&file, &original_id, 1000)).await.expect("enqueue");
        store.cancel_job(CancelJob { job_id: original_id.clone(), now_ms: 1002 }).await.expect("cancel");
        let request_id = uuid::Uuid::new_v4().to_string();
        let result = store
            .retry_background_job(&original_id, &request_id, user_id, 1003, Some("node-b"))
            .await
            .expect("pinned retry");
        let Some(EnqueueOutcome::Accepted { job_id, .. }) = result else { panic!("{backend}: retry: {result:?}"); };
        let listed = |node: &'static str| {
            let store = store.clone();
            async move {
                store
                    .job_candidates(CandidateQuery {
                        node_id: node.into(),
                        kinds: vec![JobKind::TranscodePrepare],
                        after: None,
                        now_ms: 1004,
                        limit: 10,
                        admissible_only: false,
                    })
                    .await
                    .expect("candidates")
                    .jobs
                    .into_iter()
                    .map(|job| job.id)
                    .collect::<Vec<_>>()
            }
        };
        assert!(listed("node-a").await.is_empty(), "{backend}: another node never sees it");
        assert_eq!(listed("node-b").await, std::slice::from_ref(&job_id), "{backend}");
        // A replay finds the same pinned job.
        assert!(matches!(store.retry_background_job(&original_id, &request_id, user_id, 1005, Some("node-b")).await.expect("replay"), Some(EnqueueOutcome::Existing { job_id: replay, .. }) if replay == job_id), "{backend}");
        // Moving it: pin elsewhere and put it at the front.
        assert!(store.pin_background_job(&job_id, Some("node-a"), 1006).await.expect("pin"), "{backend}");
        assert_eq!(listed("node-a").await, std::slice::from_ref(&job_id), "{backend}");
        // A replay after the move answers with the same job and never pins
        // it back where the original request asked.
        assert!(matches!(store.retry_background_job(&original_id, &request_id, user_id, 1006, Some("node-b")).await.expect("replay after move"), Some(EnqueueOutcome::Existing { job_id: replay, .. }) if replay == job_id), "{backend}");
        assert_eq!(listed("node-a").await, std::slice::from_ref(&job_id), "{backend}: the move stands");
        assert!(listed("node-b").await.is_empty(), "{backend}: not re-pinned");
        // Unpinning hands it back to every node.
        assert!(store.pin_background_job(&job_id, None, 1006).await.expect("unpin"), "{backend}");
        assert_eq!(listed("node-b").await, std::slice::from_ref(&job_id), "{backend}: unpinned");
        assert!(store.pin_background_job(&job_id, Some("node-a"), 1006).await.expect("pin again"), "{backend}");
        assert_eq!(store.front_background_job(&job_id, 1006).await.expect("front"), FrontOutcome::Fronted, "{backend}");
        let page = store
            .list_job_rows(JobListQuery {
                state: Some(JobListState::Active),
                group: Some("prep".into()),
                limit: 10,
                now_ms: 1007,
                ..Default::default()
            })
            .await
            .expect("list");
        assert_eq!(page.total, 1, "{backend}");
        let row = &page.rows[0];
        assert_eq!((row.job.id.as_str(), row.front, row.position), (job_id.as_str(), true, Some(1)), "{backend}");
        assert_eq!((row.group.as_str(), row.requested_by.as_str()), ("prep", "manual"), "{backend}");
        assert_eq!(row.target_node_id.as_deref(), Some("node-a"), "{backend}");
        assert_eq!(row.item_id, Some(file.item_id), "{backend}");
        let overview = store.job_overview(1007, None).await.expect("overview");
        assert!(overview.kinds.iter().any(|kind| kind.kind == "transcode_prepare" && kind.queued == 1), "{backend}");
        assert_eq!(
            overview.nodes,
            vec![NodeJobCount { node_id: "node-a".into(), running: 0, queued_pinned: 1 }],
            "{backend}: per-node counts"
        );
    }).await;
}

/// An administrator's retry is derived for its target, not copied. It names
/// the engine the target reports now, and a request whose engine is retired
/// gets no successor: it is settled `pipeline_superseded`. A target that
/// reports nothing is no evidence, and its retry names what the request
/// named. A later request still queued under a retired engine is no run: it
/// holds no failure in flight. A failure with a queued or running later run
/// is counted as being retried.
#[tokio::test]
async fn an_admin_retry_is_derived_for_its_target_and_never_strands() {
    use plurx_core::store::{LiveAnalysisEngines, NewAnalysisRequest};
    const CODE: &str = "index_source_io";
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "derived-retry").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let request = |id: &str, identity: &str, target: &str, engine: &str| NewAnalysisRequest {
            request_id: id.into(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "fragment_index".into(),
            pipeline_version: engine.into(),
            video_identity: identity.into(),
            requested_generation: format!("generation-{id}"),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: target.into(),
            not_before_ms: 0,
            created_at_ms: 0,
        };
        let mut now = 1_000;
        for row in [
            // Its target moved to another engine; node-b still runs this one.
            request("moved", "video-moved", "node-a", "old-engine"),
            // Its target reports nothing and no node runs its engine.
            request("silent", "video-silent", "node-c", "silent-engine"),
            // Its target moved on and no node runs its engine.
            request("retired", "video-retired", "node-a", "gone-engine"),
        ] {
            now += 200_000;
            let row = NewAnalysisRequest {
                not_before_ms: now,
                created_at_ms: now,
                ..row
            };
            let (id, node) = (row.request_id.as_str(), row.target_node_id.as_str());
            store
                .enqueue_analysis_request(&row)
                .await
                .unwrap_or_else(|error| panic!("{backend}: enqueue {id}: {error}"));
            let claimed = store
                .claim_analysis_request(node, now + 1, now + 500)
                .await
                .unwrap_or_else(|error| panic!("{backend}: claim {id}: {error}"))
                .unwrap_or_else(|| panic!("{backend}: {id} is claimable"));
            assert_eq!(claimed.request_id, id, "{backend}");
            assert!(
                store
                    .fail_analysis_request(id, node, claimed.fence, CODE, now + 2)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: fail {id}: {error}")),
                "{backend}: {id}"
            );
        }
        let live = LiveAnalysisEngines {
            engines: [
                ("node-a".to_owned(), "new-engine".to_owned()),
                ("node-b".to_owned(), "old-engine".to_owned()),
            ]
            .into(),
            members: None,
        };
        // (count, retry_pending, retrying) of the one cause.
        let cause = |inventory: Option<LiveAnalysisEngines>, at: i64| {
            let store = store.clone();
            async move {
                let overview = store
                    .job_overview(at, inventory.as_ref())
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: overview: {error}"));
                assert!(
                    overview.causes.len() <= 1,
                    "{backend}: {:?}",
                    overview.causes
                );
                let counts = overview
                    .causes
                    .first()
                    .map(|cause| (cause.count, cause.retry_pending, cause.retrying))
                    .unwrap_or_default();
                let summary = summarize_activity(&overview);
                assert_eq!(
                    summary.causes.first().map_or(0, |cause| cause.retrying),
                    counts.2,
                    "{backend}: the summary carries the count"
                );
                counts
            }
        };
        let request_count = || {
            let store = store.clone();
            async move {
                store
                    .analysis_status_summary(None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: summary: {error}"))
                    .total
            }
        };
        // The retired one is no cause; silence retires nothing.
        assert_eq!(
            cause(Some(live.clone()), now + 10).await,
            (2, 2, 0),
            "{backend}"
        );
        assert_eq!(cause(None, now + 10).await, (3, 3, 0), "{backend}");

        // A request still queued under the retired engine, for the moved
        // failure's work: with evidence that nothing claims it, it is no run.
        now += 200_000;
        store
            .enqueue_analysis_request(&NewAnalysisRequest {
                not_before_ms: now,
                created_at_ms: now,
                ..request("stranded", "video-moved", "node-a", "gone-engine")
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: enqueue stranded: {error}"));
        assert_eq!(
            store
                .analysis_request("stranded")
                .await
                .expect("stranded")
                .expect("stranded")
                .state,
            "queued",
            "{backend}"
        );
        assert_eq!(
            cause(Some(live.clone()), now + 10).await,
            (2, 2, 0),
            "{backend}"
        );
        // Without evidence it stands as the newest run of all three's cause.
        assert_eq!(cause(None, now + 10).await, (3, 2, 1), "{backend}");
        let before = request_count().await;

        now += 200_000;
        // Retired engine: nothing is queued, and the request says why.
        let retired = store
            .retry_analysis_request_admin("retired", "retired-retry", now, Some(&live))
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry retired: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the settled request is returned"));
        assert_eq!(
            (
                retired.request_id.as_str(),
                retired.state.as_str(),
                retired.last_error_code.as_str()
            ),
            ("retired", "failed", "pipeline_superseded"),
            "{backend}"
        );
        assert_eq!(
            request_count().await,
            before,
            "{backend}: nothing was queued"
        );
        // Settled, it is no cause under any inventory.
        assert_eq!(cause(None, now + 10).await, (2, 1, 1), "{backend}");
        assert!(
            store
                .retry_analysis_request_admin("retired", "retired-again", now, None)
                .await
                .unwrap_or_else(|error| panic!("{backend}: retry settled: {error}"))
                .is_none(),
            "{backend}: a superseded request is not retried"
        );

        // The moved failure's retry names the engine its target runs now.
        let successor = store
            .retry_analysis_request_admin("moved", "moved-retry", now, Some(&live))
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry moved: {error}"))
            .unwrap_or_else(|| panic!("{backend}: a successor"));
        assert_eq!(
            (
                successor.request_id.as_str(),
                successor.pipeline_version.as_str(),
                successor.video_identity.as_str(),
                successor.target_node_id.as_str(),
                successor.state.as_str(),
                successor.force_rebuild,
            ),
            (
                "moved-retry",
                "new-engine",
                "video-moved",
                "node-a",
                "queued",
                true
            ),
            "{backend}"
        );
        // It is the failure's run in flight: counted, and being retried.
        assert_eq!(
            cause(Some(live.clone()), now + 10).await,
            (2, 1, 1),
            "{backend}"
        );
        let left = store
            .analysis_request_failures(CODE, None, None, 10, Some(&live))
            .await
            .unwrap_or_else(|error| panic!("{backend}: page: {error}"))
            .into_iter()
            .map(|failure| failure.request_id)
            .collect::<Vec<_>>();
        assert_eq!(
            left,
            ["silent"],
            "{backend}: only the other is left to retry"
        );
        // Its target claims it under the engine it runs.
        let claimed = store
            .claim_analysis_request("node-a", now + 1, now + 500)
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim successor: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the successor is claimable"));
        assert_eq!(claimed.request_id, "moved-retry", "{backend}");
        assert_eq!(
            cause(Some(live.clone()), now + 10).await,
            (2, 1, 1),
            "{backend}"
        );

        // A target that reports nothing is no evidence: its retry names what
        // the request named, and waits for it as the request did.
        now += 200_000;
        let copied = store
            .retry_analysis_request_admin("silent", "silent-retry", now, Some(&live))
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry unknown: {error}"))
            .unwrap_or_else(|| panic!("{backend}: a successor"));
        assert_eq!(copied.pipeline_version, "silent-engine", "{backend}");
        assert_eq!(
            cause(Some(live.clone()), now + 10).await,
            (2, 0, 2),
            "{backend}"
        );
    })
    .await;
}

/// A node that does not answer is judged by the engine it last recorded, so
/// its old failures do not come back while it is off. A node that reports the
/// old engine brings them back, for then they can run. The record settles
/// nothing for good and does not decide what a retry names.
#[tokio::test]
async fn a_silent_node_does_not_bring_back_failures_of_engines_it_left() {
    use plurx_core::store::{last_analysis_engine_key, LiveAnalysisEngines, NewAnalysisRequest};
    const CODE: &str = "index_source_io";
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "silent-node").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let now = 200_000;
        store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: "left".into(),
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".into(),
                pipeline_version: "old-engine".into(),
                video_identity: "video".into(),
                requested_generation: "generation".into(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: "node-a".into(),
                not_before_ms: now,
                created_at_ms: now,
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: enqueue: {error}"));
        let claimed = store
            .claim_analysis_request("node-a", now + 1, now + 500)
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim: {error}"))
            .unwrap_or_else(|| panic!("{backend}: claimable"));
        assert!(store
            .fail_analysis_request("left", "node-a", claimed.fence, CODE, now + 2)
            .await
            .unwrap_or_else(|error| panic!("{backend}: fail: {error}")));

        let reports = |entries: &[(&str, &str)]| LiveAnalysisEngines {
            engines: entries
                .iter()
                .map(|(node, engine)| ((*node).to_owned(), (*engine).to_owned()))
                .collect(),
            members: None,
        };
        // Whether the failure is listed, and offered by a bulk reopen.
        let listed = |live: Option<LiveAnalysisEngines>| {
            let store = store.clone();
            async move {
                let counted = store
                    .job_overview(now + 10, live.as_ref())
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: overview: {error}"))
                    .causes
                    .iter()
                    .map(|cause| cause.count)
                    .sum::<i64>();
                let offered = store
                    .reopenable_analysis_requests(None, None, 10, live.as_ref())
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: reopenable: {error}"))
                    .len();
                assert_eq!(counted, offered as i64, "{backend}: one rule");
                counted == 1
            }
        };
        let record = |node: &'static str, engine: &'static str| {
            let store = store.clone();
            async move {
                store
                    .put_setting(&last_analysis_engine_key(node), engine)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: record: {error}"));
            }
        };
        let others = || Some(reports(&[("node-b", "other-engine")]));

        // Never heard from: nothing says the engine is gone.
        assert!(listed(others()).await, "{backend}");
        assert!(listed(None).await, "{backend}");

        // Off, but last seen on a newer engine; also with no inventory at all.
        record("node-a", "new-engine").await;
        assert!(!listed(others()).await, "{backend}");
        assert!(!listed(None).await, "{backend}");

        // What a node reports now outranks what it recorded.
        let back = Some(reports(&[("node-a", "old-engine")]));
        assert!(listed(back).await, "{backend}");

        // A record hides the failure but settles nothing for good, and a
        // server that slept through the upgrade keeps no engine alive.
        record("node-c", "old-engine").await;
        assert!(!listed(others()).await, "{backend}");
        for live in [others(), None] {
            assert!(
                store
                    .retry_analysis_request_admin("left", "refused", now + 20, live.as_ref())
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: refused retry: {error}"))
                    .is_none(),
                "{backend}"
            );
        }
        let kept = store
            .analysis_request("left")
            .await
            .expect("read")
            .expect("row");
        assert_eq!(kept.last_error_code, CODE, "{backend}");

        // Once that server reports, it can take the work, so the failure is
        // back, and its retry names the engine that runs, not the record.
        let taker = Some(reports(&[("node-c", "old-engine")]));
        assert!(listed(taker.clone()).await, "{backend}");

        // Rolled back for good, then off: the failure can run there again.
        record("node-a", "old-engine").await;
        assert!(listed(None).await, "{backend}");

        record("node-a", "new-engine").await;
        let successor = store
            .retry_analysis_request_admin("left", "taken", now + 30, taker.as_ref())
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry: {error}"))
            .unwrap_or_else(|| panic!("{backend}: a successor"));
        assert_eq!(successor.pipeline_version, "old-engine", "{backend}");
    })
    .await;
}

/// A replaced index build ends once: its analysis request ends with it, under
/// its code, and nothing is left to claim or to act on.
#[tokio::test]
async fn a_replaced_index_build_ends_its_request_under_its_code() {
    use super::QueueFixture as _;
    use plurx_core::store::{NewAnalysisRequest, NewClusterFragmentIndexJob};
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "replaced-index-build").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source_sha256 = "e".repeat(64);
        let pipeline_sha256 = "f".repeat(64);
        let cache_key = plurx_core::store::cluster_fragment_index_key(
            file_id,
            file.size,
            file.mtime,
            &source_sha256,
            &pipeline_sha256,
        )
        .expect("key");
        store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: "replaced-build".into(),
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".into(),
                pipeline_version: pipeline_sha256.clone(),
                video_identity: String::new(),
                requested_generation: "replaced-generation".into(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: "node-a".into(),
                not_before_ms: 10,
                created_at_ms: 10,
            })
            .await
            .expect("enqueue");
        let claim = store
            .claim_analysis_request("node-a", 10, 1_010)
            .await
            .expect("claim")
            .expect("claimable");
        let build = NewClusterFragmentIndexJob {
            cache_key: cache_key.clone(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256,
            pipeline_sha256,
            priority: "normal".into(),
            trigger: "background".into(),
            target_node_id: "node-a".into(),
            not_before_ms: 11,
            created_at_ms: 11,
        };
        assert!(store
            .submit_fragment_index_analysis(&claim, &build, 11)
            .await
            .expect("submit"));
        let worker = store
            .fixture_claim_cluster_fragment_index("node-a", &[], 11, 1_011)
            .await
            .expect("claim the build")
            .expect("a build");
        let token = store
            .fixture_fragment_token(&cache_key, "node-a", worker.fence)
            .await
            .expect("token")
            .expect("token");
        let job_id = token.job_id.clone();
        assert!(
            store
                .settle_job(SettleJob {
                    token,
                    settlement: JobSettlement::Fail {
                        error_code: "publication_superseded".into(),
                    },
                    now_ms: 12,
                })
                .await
                .expect("settle"),
            "{backend}"
        );
        let job = store
            .background_job(&job_id)
            .await
            .expect("read")
            .expect("job");
        assert_eq!(job.state, JobState::Failed, "{backend}");
        let request = store
            .analysis_request("replaced-build")
            .await
            .expect("read")
            .expect("request");
        assert_eq!(
            (request.state.as_str(), request.last_error_code.as_str()),
            ("failed", "publication_superseded"),
            "{backend}"
        );
        assert!(
            store
                .fixture_claim_cluster_fragment_index("node-a", &[], 400_000, 401_000)
                .await
                .expect("claim again")
                .is_none(),
            "{backend}: nothing is left to run"
        );
        let summary = store.analysis_status_summary(None).await.expect("summary");
        assert_eq!((summary.attention, summary.expected), (0, 1), "{backend}");
        // Its job is not a failure either: the newer index serves the file.
        let overview = store.job_overview(13, None).await.expect("overview");
        assert_eq!(overview.causes, vec![], "{backend}");

        // Retention removes the ended job, unlike a verdict on the file, so
        // the key can be built again if the newer index is itself pruned.
        assert_eq!(
            store
                .prune_cluster_fragment_indexes(1_000, 128)
                .await
                .expect("prune"),
            Vec::<String>::new(),
            "{backend}: no artifact is removed"
        );
        assert!(
            store
                .cluster_fragment_index_job(&cache_key, "node-a")
                .await
                .expect("read")
                .is_none(),
            "{backend}: the ended job is not kept"
        );
        assert!(
            store
                .enqueue_cluster_fragment_index(&NewClusterFragmentIndexJob {
                    not_before_ms: 402_000,
                    created_at_ms: 402_000,
                    ..build
                })
                .await
                .expect("enqueue again"),
            "{backend}: the key can be built again"
        );
    })
    .await;
}

/// Needs attention holds only failures a retry could help. A failed analysis
/// request whose own target reports another engine and whose engine no node
/// reports, whose target was removed, whose source revision is gone or whose
/// demand moved on is neither counted, paged, reopened nor retried, and history
/// calls it expected. An unknown inventory retires no engine, nor does a target
/// missing from a known one.
#[tokio::test]
async fn dead_analysis_failures_leave_needs_attention_everywhere() {
    use plurx_core::store::analysis_coordination::AnalysisCoordinationSource;
    use plurx_core::store::{
        AnalysisHistoryFilter, AnalysisHistoryQuery, LiveAnalysisEngines, NewAnalysisRequest,
    };
    const REAL: &str = "index_source_io";
    const LONG: &str = "copy_keyframes_too_far";
    const LONG_WITH_AUDIO: &str = "copy_target_exceeded";
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "dead-failures").await;
        let (_, moved_id) = seed_file(&store, "dead-failures-moved").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let moved = store
            .get_file(moved_id)
            .await
            .expect("moved")
            .expect("moved");
        let request = |id: &str, target: &str, engine: &str| NewAnalysisRequest {
            request_id: id.into(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "fragment_index".into(),
            pipeline_version: engine.into(),
            // One identity each, so no row is another's later run.
            video_identity: format!("video-{id}"),
            requested_generation: format!("generation-{id}"),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: target.into(),
            not_before_ms: 0,
            created_at_ms: 0,
        };
        // A copy coordinator names no engine, and only its role can claim it.
        let copy = AnalysisCoordinationSource {
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            origin_node_id: "node-removed".into(),
            object_version: "object-version-1".into(),
            video_identity: "0123456789abcdef".into(),
            contract_version: 1,
            requested_generation: "generation-fenced-copy".into(),
        };
        let long = AnalysisCoordinationSource {
            origin_node_id: "node-a".into(),
            requested_generation: "generation-long-copy".into(),
            ..copy.clone()
        };
        let loud = AnalysisCoordinationSource {
            requested_generation: "generation-loud-copy".into(),
            ..long.clone()
        };
        let live_codes = [
            "pipeline_superseded",
            "publication_superseded",
            "source_superseded",
            "source_changed",
            "source_deleted",
        ];
        let mut rows = vec![
            (request("genuine", "node-a", "live-engine"), REAL),
            // Its own digest, which no reporting node runs: digests are per host.
            (request("absent", "node-absent", "absent-engine"), REAL),
            (
                NewAnalysisRequest {
                    priority: "forced".into(),
                    trigger: "admin".into(),
                    force_rebuild: true,
                    ..request("forced", "node-a", "live-engine")
                },
                REAL,
            ),
            (
                NewAnalysisRequest {
                    component: "skip_markers".into(),
                    video_identity: String::new(),
                    ..request("markers", "", "chapters-v1")
                },
                REAL,
            ),
            (request("retired", "node-a", "retired-engine"), REAL),
            // Its target moved on, but node-b runs that digest and may claim it.
            (request("elsewhere", "node-a", "node-b-engine"), REAL),
            (request("fenced", "node-removed", "live-engine"), REAL),
            // Its removed target ends a copy coordinator too.
            (
                NewAnalysisRequest {
                    video_identity: copy.video_marker(),
                    ..request("fenced-copy", "node-removed", &copy.pipeline_marker())
                },
                REAL,
            ),
            // Keyframes too far apart: a verdict from a copy coordinator, whose
            // every read of the file stops there, and from nothing else.
            (
                NewAnalysisRequest {
                    video_identity: long.video_marker(),
                    requested_generation: long.requested_generation.clone(),
                    ..request("long-copy", "node-a", &long.pipeline_marker())
                },
                LONG,
            ),
            (request("long-build", "node-a", "live-engine"), LONG),
            // The soundtrack made it too long; another one may fit.
            (
                NewAnalysisRequest {
                    video_identity: loud.video_marker(),
                    requested_generation: loud.requested_generation.clone(),
                    ..request("loud-copy", "node-a", &loud.pipeline_marker())
                },
                LONG_WITH_AUDIO,
            ),
            (
                NewAnalysisRequest {
                    file_id: moved_id,
                    source_size: moved.size,
                    source_mtime: moved.mtime,
                    ..request("moved", "node-a", "live-engine")
                },
                REAL,
            ),
        ];
        rows.extend(live_codes.map(|code| (request(code, "node-a", "live-engine"), code)));
        let mut now = 1_000;
        for (row, code) in &rows {
            // Past the reader slot the row before it held.
            now += 200_000;
            let row = NewAnalysisRequest {
                not_before_ms: now,
                created_at_ms: now,
                ..row.clone()
            };
            let id = row.request_id.as_str();
            let queued = store
                .enqueue_analysis_request(&row)
                .await
                .unwrap_or_else(|error| panic!("{backend}: enqueue {id}: {error}"));
            let node = if row.target_node_id.is_empty() {
                "node-a"
            } else {
                row.target_node_id.as_str()
            };
            let coordinator = match id {
                "fenced-copy" => Some(&copy),
                "long-copy" => Some(&long),
                "loud-copy" => Some(&loud),
                _ => None,
            };
            let fence = if let Some(copy) = coordinator {
                store
                    .establish_analysis_coordination(id, copy.clone(), now)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: establish {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} has a role"));
                store
                    .claim_analysis_coordination(
                        id,
                        copy.clone(),
                        node,
                        queued.fence,
                        now + 1,
                        now + 500,
                    )
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: claim {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} is claimable"))
                    .fence
            } else {
                let claimed = store
                    .claim_analysis_request(node, now + 1, now + 500)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: claim {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} is claimable"));
                assert_eq!(claimed.request_id, id, "{backend}");
                claimed.fence
            };
            assert!(
                store
                    .fail_analysis_request(id, node, fence, code, now + 2)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: fail {id}: {error}")),
                "{backend}: {id}"
            );
        }
        store
            .upsert_file(
                moved.item_id,
                moved.path.to_str().expect("path"),
                moved.size + 1,
                moved.mtime + 1,
                &Default::default(),
            )
            .await
            .expect("replace the source");
        store
            .put_setting("internal.cluster_job_owner_removed.node-removed", "1")
            .await
            .expect("fence the removed node");

        let live = LiveAnalysisEngines {
            engines: [
                ("node-a".to_owned(), "live-engine".to_owned()),
                ("node-b".to_owned(), "node-b-engine".to_owned()),
            ]
            .into(),
            members: None,
        };
        // node-a is restarting: only its peer answered this read.
        let partial = LiveAnalysisEngines {
            engines: [("node-b".to_owned(), "node-b-engine".to_owned())].into(),
            members: None,
        };
        let dead = [
            "retired",
            "fenced",
            "fenced-copy",
            "long-copy",
            "moved",
            "pipeline_superseded",
            "publication_superseded",
            "source_superseded",
            "source_changed",
            "source_deleted",
        ];
        for (inventory, actionable) in [
            (
                Some(&live),
                vec![
                    "absent",
                    "elsewhere",
                    "forced",
                    "genuine",
                    "long-build",
                    "loud-copy",
                    "markers",
                ],
            ),
            (
                Some(&partial),
                vec![
                    "absent",
                    "elsewhere",
                    "forced",
                    "genuine",
                    "long-build",
                    "loud-copy",
                    "markers",
                    "retired",
                ],
            ),
            (
                None,
                vec![
                    "absent",
                    "elsewhere",
                    "forced",
                    "genuine",
                    "long-build",
                    "loud-copy",
                    "markers",
                    "retired",
                ],
            ),
        ] {
            let known = inventory.map(|live| live.engines.len());
            let mut paged = Vec::new();
            for code in live_codes.iter().chain([&REAL, &LONG, &LONG_WITH_AUDIO]) {
                paged.extend(
                    store
                        .analysis_request_failures(code, None, None, 100, inventory)
                        .await
                        .unwrap_or_else(|error| panic!("{backend}: page {code}: {error}"))
                        .into_iter()
                        .map(|failure| failure.request_id),
                );
            }
            paged.sort();
            assert_eq!(paged, actionable, "{backend}: paged, inventory {known:?}");
            let overview = store
                .job_overview(now + 10, inventory)
                .await
                .unwrap_or_else(|error| panic!("{backend}: overview: {error}"));
            let counted: i64 = overview.causes.iter().map(|cause| cause.count).sum();
            assert_eq!(
                overview
                    .causes
                    .iter()
                    .map(|cause| cause.retry_pending)
                    .sum::<i64>(),
                actionable.len() as i64,
                "{backend}: a retry acts on what it pages, inventory {known:?}"
            );
            assert_eq!(
                counted,
                actionable.len() as i64,
                "{backend}: counted, inventory {known:?}"
            );
            let summary = store
                .analysis_status_summary(inventory)
                .await
                .unwrap_or_else(|error| panic!("{backend}: summary: {error}"));
            assert_eq!(
                summary.attention, counted,
                "{backend}: the summary agrees, inventory {known:?}"
            );
            assert_eq!(
                summary.expected,
                (rows.len() - actionable.len()) as i64,
                "{backend}: the rest are expected, inventory {known:?}"
            );
            let mut reopenable = store
                .reopenable_analysis_requests(None, None, 100, inventory)
                .await
                .unwrap_or_else(|error| panic!("{backend}: reopenable: {error}"))
                .into_iter()
                .map(|row| row.request_id)
                .collect::<Vec<_>>();
            reopenable.sort();
            let unforced = actionable
                .iter()
                .copied()
                .filter(|id| *id != "forced")
                .collect::<Vec<_>>();
            assert_eq!(reopenable, unforced, "{backend}: inventory {known:?}");
        }

        let history = store
            .analysis_history(
                &AnalysisHistoryQuery {
                    limit: 100,
                    cursor: None,
                    filter: AnalysisHistoryFilter::All,
                    search: String::new(),
                    states: Vec::new(),
                    now_ms: now + 10,
                },
                Some(&live),
            )
            .await
            .unwrap_or_else(|error| panic!("{backend}: history: {error}"));
        assert_eq!(history.rows.len(), rows.len(), "{backend}");
        for row in &history.rows {
            let id = row.request_id.as_str();
            let expected = match id {
                // The current revision of a superseded source can be asked for.
                "source_superseded" => ("expected", "analyze_current"),
                id if dead.contains(&id) => ("expected", "none"),
                _ => ("attention", "retry"),
            };
            assert_eq!(
                (row.disposition.as_str(), row.action.as_str()),
                expected,
                "{backend}: {id}"
            );
        }

        // No caller can mint a successor for a dead row. The one whose engine
        // is retired is settled as superseded and handed back; the rest are
        // answered with nothing.
        for id in dead {
            let again = format!("{id}-again");
            let answer = store
                .retry_analysis_request_admin(id, &again, now + 20, Some(&live))
                .await
                .unwrap_or_else(|error| panic!("{backend}: retry {id}: {error}"))
                .map(|row| (row.request_id, row.state, row.last_error_code));
            let settled = (id == "retired").then(|| {
                (
                    id.to_owned(),
                    "failed".to_owned(),
                    "pipeline_superseded".to_owned(),
                )
            });
            assert_eq!(answer, settled, "{backend}: {id}");
            assert!(
                store
                    .analysis_request(&again)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: read {again}: {error}"))
                    .is_none(),
                "{backend}: {id} has no successor"
            );
        }
        // Discovery still finds the superseded generation as its tombstone.
        let (superseded, _) = rows
            .iter()
            .find(|(row, _)| row.request_id == "pipeline_superseded")
            .expect("row");
        let found = store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: "rediscovered".into(),
                not_before_ms: now + 30,
                created_at_ms: now + 30,
                ..superseded.clone()
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: rediscover: {error}"));
        assert_eq!(
            (found.request_id.as_str(), found.state.as_str()),
            ("pipeline_superseded", "failed"),
            "{backend}"
        );
        assert_eq!(
            store.analysis_requests(100).await.expect("requests").len(),
            rows.len(),
            "{backend}: nothing was created"
        );
        for id in ["genuine", "absent", "elsewhere", "forced", "markers"] {
            let successor = store
                .retry_analysis_request_admin(id, &format!("{id}-again"), now + 40, Some(&live))
                .await
                .unwrap_or_else(|error| panic!("{backend}: retry {id}: {error}"))
                .unwrap_or_else(|| panic!("{backend}: {id} can be retried"));
            assert_eq!(successor.state, "queued", "{backend}: {id}");
        }

        // Each retry fails again. The work is still counted once, and the
        // history sweep takes the forced row its own retry replaced; an
        // ordinary failure stays as discovery's marker.
        for _ in 0..5 {
            now += 200_000;
            let mut claimed = None;
            for node in ["node-a", "node-absent"] {
                claimed = store
                    .claim_analysis_request(node, now, now + 500)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: claim a retry: {error}"));
                if claimed.is_some() {
                    break;
                }
            }
            let claimed = claimed.unwrap_or_else(|| panic!("{backend}: a retry is claimable"));
            assert!(
                store
                    .fail_analysis_request(
                        &claimed.request_id,
                        &claimed.owner_node_id,
                        claimed.fence,
                        REAL,
                        now + 1,
                    )
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: fail a retry: {error}")),
                "{backend}: {}",
                claimed.request_id
            );
        }
        for (id, kept) in [
            ("genuine", true),
            ("absent", true),
            ("elsewhere", true),
            ("markers", true),
            ("forced", false),
        ] {
            assert_eq!(
                store
                    .analysis_request(id)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: read {id}: {error}"))
                    .is_some(),
                kept,
                "{backend}: {id}"
            );
        }
        let mut remaining = store
            .analysis_request_failures(REAL, None, None, 100, Some(&live))
            .await
            .unwrap_or_else(|error| panic!("{backend}: page the retries: {error}"))
            .into_iter()
            .map(|failure| failure.request_id)
            .collect::<Vec<_>>();
        remaining.sort();
        assert_eq!(
            remaining,
            [
                "absent-again",
                "elsewhere-again",
                "forced-again",
                "genuine-again",
                "markers-again"
            ],
            "{backend}"
        );
    })
    .await;
}

/// A healthy copy index that reader observations contradict is repaired by a
/// coordinator of its repair generation, which first quarantines the head.
/// When that coordinator fails before the quarantine, the head is still
/// healthy and published, but not at the generation the failure was for: the
/// failure stays in Needs attention and a retry releases its generation, so
/// a fresh coordinator can quarantine the head.
#[tokio::test]
async fn a_failed_repair_coordinator_of_a_healthy_head_stays_listed_and_retryable() {
    use plurx_core::store::analysis_coordination::{
        AnalysisCoordinationClaim, AnalysisCoordinationSource, STRANDED_CODE,
    };
    use plurx_core::store::{
        AnalysisHistoryFilter, AnalysisHistoryQuery, CopyIndexV3Artifact, CopyIndexV3HeadState,
        FragmentIndexOutputIdentity, FragmentIndexSourceObservation, NewAnalysisRequest,
    };
    const NODE: &str = "node-a";
    const NAMESPACE: &str = "contract-catalogue";
    const CODE: &str = "copy_quarantine_retry";
    const NOW: i64 = 1_000_000;
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "coordinator-repair").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source_sha256 = "5".repeat(64);
        store
            .record_fragment_index_source(&FragmentIndexSourceObservation {
                node_id: NODE.into(),
                file_id,
                object_version: "hevc-full-v1:dev:1:ino:2".into(),
                source_size: file.size,
                source_mtime: file.mtime,
                source_sha256: source_sha256.clone(),
                observed_at_ms: NOW,
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: source receipt: {error}"));
        let normal = AnalysisCoordinationSource {
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            origin_node_id: NODE.into(),
            object_version: "dev:1:ino:2".into(),
            video_identity: "ab".repeat(16),
            contract_version: plurx_core::store::FRAGMENT_INDEX_CONTRACT,
            requested_generation: "c".repeat(64),
        };
        let coordinate = |id: &'static str, source: AnalysisCoordinationSource, at: i64| {
            let store = std::sync::Arc::clone(&store);
            async move {
                let request = store
                    .enqueue_analysis_request(&NewAnalysisRequest {
                        request_id: id.into(),
                        file_id: source.file_id,
                        source_size: source.source_size,
                        source_mtime: source.source_mtime,
                        component: "fragment_index".into(),
                        pipeline_version: source.pipeline_marker(),
                        video_identity: source.video_marker(),
                        requested_generation: source.requested_generation.clone(),
                        priority: "normal".into(),
                        trigger: "background".into(),
                        force_rebuild: false,
                        target_node_id: NODE.into(),
                        not_before_ms: at,
                        created_at_ms: at,
                    })
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: enqueue {id}: {error}"));
                assert_eq!(
                    request.request_id, id,
                    "{backend}: {id} is a new coordinator"
                );
                store
                    .establish_analysis_coordination(id, source.clone(), at)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: establish {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} has a role"));
                store
                    .claim_analysis_coordination(
                        id,
                        source,
                        NODE,
                        request.fence,
                        at + 1,
                        at + 600_000,
                    )
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: claim {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} is claimable"))
            }
        };
        // Everything Needs attention and its actions read: the overview's
        // count, the page Retry all walks, the history list of exactly the
        // counted requests, and what a bulk reopen offers.
        let listed = |at: i64| {
            let store = std::sync::Arc::clone(&store);
            async move {
                let counted: i64 = store
                    .job_overview(at, None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: overview: {error}"))
                    .causes
                    .iter()
                    .map(|cause| cause.count)
                    .sum();
                let paged = store
                    .analysis_request_failures(CODE, None, None, 100, None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: page: {error}"))
                    .into_iter()
                    .map(|failure| failure.request_id)
                    .collect::<Vec<_>>();
                let history = store
                    .analysis_history(
                        &AnalysisHistoryQuery {
                            limit: 100,
                            cursor: None,
                            filter: AnalysisHistoryFilter::Counted,
                            search: String::new(),
                            states: Vec::new(),
                            now_ms: at,
                        },
                        None,
                    )
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: history: {error}"))
                    .rows
                    .into_iter()
                    .map(|row| row.request_id)
                    .collect::<Vec<_>>();
                let reopenable = store
                    .reopenable_analysis_requests(None, None, 100, None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: reopenable: {error}"))
                    .into_iter()
                    .map(|row| row.request_id)
                    .collect::<Vec<_>>();
                (counted, paged, history, reopenable)
            }
        };
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();

        // The normal generation is built and published.
        let claim: AnalysisCoordinationClaim = coordinate("normal", normal.clone(), NOW).await;
        let head = store
            .ensure_copy_index_v3_head(NAMESPACE, normal.clone(), claim.clone(), NOW + 2)
            .await
            .unwrap_or_else(|error| panic!("{backend}: head: {error}"))
            .unwrap_or_else(|| panic!("{backend}: a seeded head"));
        assert_eq!(head.state, CopyIndexV3HeadState::Pending, "{backend}");
        let output_contract_sha256 = "a".repeat(64);
        let artifact = CopyIndexV3Artifact {
            blob_sha256: "1".repeat(64),
            contract_key: plurx_core::store::cluster_fragment_index_v3_key(
                NAMESPACE,
                file_id,
                &source_sha256,
                &FragmentIndexOutputIdentity {
                    contract_version: plurx_core::store::FRAGMENT_INDEX_CONTRACT,
                    keyframe_table_sha256: output_contract_sha256.clone(),
                },
            )
            .expect("contract key"),
            catalog_namespace: NAMESPACE.into(),
            file_id,
            source_sha256: source_sha256.clone(),
            contract_version: plurx_core::store::FRAGMENT_INDEX_CONTRACT,
            output_contract_sha256,
            init_contract_sha256: "7".repeat(64),
            bytes: 4096,
            built_by_node_id: NODE.into(),
            built_at_ms: NOW,
            producer_engine_sha256: "e".repeat(64),
        };
        let job_id = uuid::Uuid::new_v4().to_string();
        let dedupe = "d".repeat(64);
        let outcome = store
            .enqueue_job(EnqueueJob {
                id: job_id.clone(),
                payload: plurx_core::store::copy_index_v3_publish_payload(
                    &claim,
                    &normal,
                    &artifact,
                    head.head_epoch,
                )
                .expect("payload"),
                dedupe_key: dedupe.clone(),
                priority: 1,
                not_before_ms: NOW + 3,
                now_ms: NOW + 3,
                request: JobRequest {
                    scope: "copy-index-v3".into(),
                    request_id: dedupe.clone(),
                    request_digest: dedupe,
                    consumer_kind: "copy_index_v3".into(),
                    consumer_ref: claim.request_id.clone(),
                    target_node_id: None,
                    deadline_ms: Some(NOW + 600_000),
                    retain_identity: false,
                },
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: enqueue publisher: {error}"));
        assert!(
            matches!(outcome, EnqueueOutcome::Accepted { .. }),
            "{backend}: {outcome:?}"
        );
        let job = store
            .background_job(&job_id)
            .await
            .expect("job")
            .expect("publisher row");
        let token = match store
            .claim_job(ClaimJob {
                job_id,
                expected_revision: job.revision,
                node_id: NODE.into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexPublish,
                payload_version: 1,
                now_ms: NOW + 3,
                dispatched_at_ms: NOW + 3,
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim publisher: {error}"))
        {
            ClaimOutcome::Claimed { job } => job.token.expect("token"),
            other => panic!("{backend}: publisher not claimed: {other:?}"),
        };
        let outcome = store
            .publish_copy_index_v3(PublishCopyIndexV3 {
                token,
                claim: claim.clone(),
                source: normal.clone(),
                artifact: artifact.clone(),
                expected_head_epoch: head.head_epoch,
                now_ms: NOW + 4,
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: publish: {error}"));
        assert!(
            matches!(outcome, JobPublishOutcome::Published { .. }),
            "{backend}: {outcome:?}"
        );
        // The publication ended its coordinator as ready, in one transaction.
        let ready = store
            .analysis_request("normal")
            .await
            .expect("normal")
            .expect("normal");
        assert_eq!(ready.state, "ready", "{backend}");
        assert_eq!(
            listed(NOW + 6).await,
            (0, ids(&[]), ids(&[]), ids(&[])),
            "{backend}: nothing failed yet"
        );

        // Readers contradict the published index. The repair generation's
        // coordinator fails before it quarantines the head.
        let key = plurx_core::store::copy_index_v3_source_key(NAMESPACE, &normal).expect("key");
        let epoch = head.head_epoch + 1;
        let repair = AnalysisCoordinationSource {
            requested_generation: plurx_core::store::copy_index_v3_rebuild_generation(
                &key,
                &artifact.blob_sha256,
                epoch,
            )
            .expect("repair generation"),
            ..normal.clone()
        };
        let claim = coordinate("repair", repair.clone(), NOW + 10).await;
        assert!(
            store
                .fail_analysis_request("repair", NODE, claim.fence, CODE, NOW + 20)
                .await
                .unwrap_or_else(|error| panic!("{backend}: fail repair: {error}")),
            "{backend}"
        );
        let healthy = store
            .copy_index_v3_head(&key)
            .await
            .expect("head")
            .expect("head");
        assert_eq!(
            (
                healthy.state,
                healthy.published_generation.as_deref(),
                healthy.desired_generation.as_str()
            ),
            (
                CopyIndexV3HeadState::Healthy,
                Some(normal.requested_generation.as_str()),
                normal.requested_generation.as_str()
            ),
            "{backend}: the contradicted head is still the published one"
        );
        assert_eq!(
            listed(NOW + 30).await,
            (1, ids(&["repair"]), ids(&["repair"]), ids(&["repair"])),
            "{backend}: the head does not serve the repair generation"
        );
        let failed = store
            .analysis_request("repair")
            .await
            .expect("repair")
            .expect("repair");
        let released = store
            .retry_analysis_request_admin("repair", "repair-again", NOW + 40, None)
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry repair: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the failed repair can be retried"));
        assert_eq!(
            (
                released.request_id.as_str(),
                released.state.as_str(),
                released.last_error_code.as_str(),
                released.attempts,
                released.fence,
            ),
            ("repair", "cancelled", STRANDED_CODE, 0, failed.fence + 1),
            "{backend}: released as a strand is, behind a new fence"
        );
        assert_eq!(
            listed(NOW + 50).await,
            (0, ids(&[]), ids(&[]), ids(&[])),
            "{backend}: nothing is left to retry"
        );

        // The repair generation is free: a fresh coordinator takes it and
        // quarantines the contradicted head.
        let claim = coordinate("repair-fresh", repair.clone(), NOW + 60).await;
        assert!(
            store
                .quarantine_copy_index_v3_head(QuarantineCopyIndexV3Head {
                    catalog_namespace: NAMESPACE.into(),
                    source: repair.clone(),
                    claim,
                    expected_epoch: epoch,
                    bad_blob_sha256: artifact.blob_sha256.clone(),
                    code: "row_mismatch".into(),
                    now_ms: NOW + 70,
                })
                .await
                .unwrap_or_else(|error| panic!("{backend}: quarantine: {error}")),
            "{backend}: the fresh coordinator quarantines the head"
        );
        let quarantined = store
            .copy_index_v3_head(&key)
            .await
            .expect("head")
            .expect("head");
        assert_eq!(
            (quarantined.state, quarantined.desired_generation.as_str()),
            (
                CopyIndexV3HeadState::Quarantined,
                repair.requested_generation.as_str()
            ),
            "{backend}"
        );
    })
    .await;
}

/// An administrator's retry of a failed copy coordinator copies nothing: no
/// claim accepts a coordinator without its role. It releases the generation
/// with a full attempt budget, so the request the origin node's worker makes
/// when the source is next asked for is queued, takes the role and is claimed
/// through the coordination protocol. A coordinator whose source revision is
/// gone is neither listed nor retried.
#[tokio::test]
async fn an_admin_retry_frees_a_failed_copy_coordinator_for_a_fresh_one() {
    use plurx_core::store::analysis_coordination::{AnalysisCoordinationSource, STRANDED_CODE};
    use plurx_core::store::NewAnalysisRequest;
    const NODE: &str = "node-a";
    const CODE: &str = "copy_publication_retry";
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "coordinator-retry").await;
        let (_, gone_id) = seed_file(&store, "coordinator-retry-gone").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let gone = store.get_file(gone_id).await.expect("gone").expect("gone");
        let source = |file: &plurx_core::domain::MediaFile| AnalysisCoordinationSource {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            origin_node_id: NODE.into(),
            object_version: "object-version-1".into(),
            video_identity: "0123456789abcdef".into(),
            contract_version: 1,
            requested_generation: "coordinator-retry-generation".into(),
        };
        let earlier_generation =
            |file: &plurx_core::domain::MediaFile| AnalysisCoordinationSource {
                requested_generation: "coordinator-retry-earlier".into(),
                ..source(file)
            };
        // What the copy-analysis worker does for a source it is asked for.
        let coordinate = |id: &'static str, source: AnalysisCoordinationSource, at: i64| {
            let store = std::sync::Arc::clone(&store);
            async move {
                let request = store
                    .enqueue_analysis_request(&NewAnalysisRequest {
                        request_id: id.into(),
                        file_id: source.file_id,
                        source_size: source.source_size,
                        source_mtime: source.source_mtime,
                        component: "fragment_index".into(),
                        pipeline_version: source.pipeline_marker(),
                        video_identity: source.video_marker(),
                        requested_generation: source.requested_generation.clone(),
                        priority: "normal".into(),
                        trigger: "background".into(),
                        force_rebuild: false,
                        target_node_id: NODE.into(),
                        not_before_ms: at,
                        created_at_ms: at,
                    })
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: enqueue {id}: {error}"));
                assert_eq!(
                    (request.request_id.as_str(), request.state.as_str()),
                    (id, "queued"),
                    "{backend}: {id} is a new queued coordinator"
                );
                let role = store
                    .establish_analysis_coordination(id, source.clone(), at)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: establish {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} has a role"));
                assert_eq!(role.request_id, id, "{backend}: {id} owns the role");
                let claim = store
                    .claim_analysis_coordination(id, source, NODE, request.fence, at + 1, at + 500)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: claim {id}: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: {id} is claimable"));
                (request, claim)
            }
        };
        let listed = |at: i64| {
            let store = std::sync::Arc::clone(&store);
            async move {
                let counted: i64 = store
                    .job_overview(at, None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: overview: {error}"))
                    .causes
                    .iter()
                    .map(|cause| cause.count)
                    .sum();
                let mut paged = store
                    .analysis_request_failures(CODE, None, None, 100, None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: page: {error}"))
                    .into_iter()
                    .map(|failure| failure.request_id)
                    .collect::<Vec<_>>();
                paged.sort();
                let mut reopenable = store
                    .reopenable_analysis_requests(None, None, 100, None)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: reopenable: {error}"))
                    .into_iter()
                    .map(|row| row.request_id)
                    .collect::<Vec<_>>();
                reopenable.sort();
                assert_eq!(counted, paged.len() as i64, "{backend}: counted and paged");
                (paged, reopenable)
            }
        };

        // The source failed under an earlier generation too. The later
        // failure stands for both in Needs attention.
        let (_, claim) = coordinate("earlier", earlier_generation(&file), 500).await;
        assert!(
            store
                .fail_analysis_request("earlier", NODE, claim.fence, CODE, 510)
                .await
                .unwrap_or_else(|error| panic!("{backend}: fail earlier: {error}")),
            "{backend}"
        );
        // An earlier coordinator spent an attempt and was retired as stranded
        // by a restart; its replacement inherits that attempt, then fails.
        let (_, _) = coordinate("first", source(&file), 1_000).await;
        let running = store
            .analysis_request("first")
            .await
            .expect("first")
            .expect("first");
        assert!(
            store
                .retry_analysis_request(&running, CODE, 1_010, 1_020, true)
                .await
                .unwrap_or_else(|error| panic!("{backend}: charge first: {error}")),
            "{backend}"
        );
        assert!(
            store
                .retire_queued_analysis_coordination("first", 1_030)
                .await
                .unwrap_or_else(|error| panic!("{backend}: strand first: {error}")),
            "{backend}"
        );
        let (inherited, claim) = coordinate("failed", source(&file), 2_000).await;
        assert_eq!(inherited.attempts, 1, "{backend}: the attempt is handed on");
        assert!(
            store
                .fail_analysis_request("failed", NODE, claim.fence, CODE, 2_010)
                .await
                .unwrap_or_else(|error| panic!("{backend}: fail: {error}")),
            "{backend}"
        );
        let (_, claim) = coordinate("gone", source(&gone), 3_000).await;
        assert!(
            store
                .fail_analysis_request("gone", NODE, claim.fence, CODE, 3_010)
                .await
                .unwrap_or_else(|error| panic!("{backend}: fail gone: {error}")),
            "{backend}"
        );
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(
            listed(4_000).await,
            (
                ids(&["failed", "gone"]),
                ids(&["earlier", "failed", "gone"])
            ),
            "{backend}"
        );

        store
            .upsert_file(
                gone.item_id,
                gone.path.to_str().expect("path"),
                gone.size + 1,
                gone.mtime + 1,
                &Default::default(),
            )
            .await
            .expect("replace the source");
        assert_eq!(
            listed(4_100).await,
            (ids(&["failed"]), ids(&["earlier", "failed"])),
            "{backend}: gone is dead"
        );
        assert!(
            store
                .retry_analysis_request_admin("gone", "gone-again", 4_200, None)
                .await
                .unwrap_or_else(|error| panic!("{backend}: retry gone: {error}"))
                .is_none(),
            "{backend}: a dead coordinator is not retried"
        );
        let untouched = store
            .analysis_request("gone")
            .await
            .expect("gone")
            .expect("gone");
        assert_eq!(
            (untouched.state.as_str(), untouched.last_error_code.as_str()),
            ("failed", CODE),
            "{backend}"
        );

        let before = store.analysis_requests(100).await.expect("requests").len();
        let released = store
            .retry_analysis_request_admin("failed", "failed-again", 5_000, None)
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry: {error}"))
            .unwrap_or_else(|| panic!("{backend}: a failed coordinator can be retried"));
        assert_eq!(
            (
                released.request_id.as_str(),
                released.state.as_str(),
                released.last_error_code.as_str(),
                released.attempts,
            ),
            ("failed", "cancelled", STRANDED_CODE, 0),
            "{backend}: the generation is released, not copied"
        );
        assert_eq!(
            store.analysis_requests(100).await.expect("requests").len(),
            before,
            "{backend}: no role-less copy was queued"
        );
        assert!(
            store
                .analysis_request("failed-again")
                .await
                .expect("successor")
                .is_none(),
            "{backend}"
        );
        assert_eq!(
            listed(5_100).await,
            (Vec::new(), Vec::new()),
            "{backend}: the earlier generation's failure does not take its place"
        );
        for id in ["earlier", "first"] {
            let row = store.analysis_request(id).await.expect(id).expect(id);
            assert_eq!(
                (
                    row.state.as_str(),
                    row.last_error_code.as_str(),
                    row.attempts
                ),
                ("cancelled", STRANDED_CODE, 0),
                "{backend}: {id} hands no attempt on"
            );
        }
        assert!(
            store
                .retry_analysis_request_admin("failed", "failed-twice", 5_200, None)
                .await
                .unwrap_or_else(|error| panic!("{backend}: retry twice: {error}"))
                .is_none(),
            "{backend}: a released coordinator has nothing to retry"
        );

        // The source is asked for again: the same generation is coordinated
        // afresh, with every attempt left, and claimed through the protocol.
        let (fresh, claim) = coordinate("fresh", source(&file), 6_000).await;
        assert_eq!(fresh.attempts, 0, "{backend}: the attempt budget is reset");
        let claimed = store
            .analysis_request("fresh")
            .await
            .expect("fresh")
            .expect("fresh");
        assert_eq!(
            (
                claimed.state.as_str(),
                claimed.owner_node_id.as_str(),
                claimed.fence,
                claimed.attempts,
            ),
            ("running", NODE, claim.fence, 1),
            "{backend}"
        );
    })
    .await;
}

/// The Activity page's later-run, request-failure and continuation reads on
/// both backends: a retry is the cancelled job's latest run, a failed
/// analysis request that never had a job is listed for a cause retry until a
/// later request for the same source is queued, and a draining group declines
/// new work but admits the continuation of work already accepted.
/// A verdict about the file itself is a settled outcome, not a failure to
/// attend to: a fragment build that ended `unsupported` and a probe FFprobe
/// refused are not failure causes and are never offered for retry, while a
/// failure of the run still is. Both stay in the failed listing as history,
/// an analysis request that ended `unsupported` is neither paged, reopened
/// nor retried, and a changed file gets new work.
#[tokio::test]
async fn file_verdicts_are_settled_outcomes_not_failure_causes() {
    use plurx_core::store::{AnalysisHistoryFilter, AnalysisHistoryQuery, NewAnalysisRequest};
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "settled-verdicts").await;
        let (_, other_id) = seed_file(&store, "settled-verdicts-other").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source = "a".repeat(64);
        let pipeline = "b".repeat(64);
        let fragment = |file: &plurx_core::domain::MediaFile, at: i64| {
            let key = plurx_core::store::cluster_fragment_index_key(
                file.id, file.size, file.mtime, &source, &pipeline,
            )
            .expect("key");
            EnqueueFragmentJob {
                job: plurx_core::store::NewClusterFragmentIndexJob {
                    cache_key: key,
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source.clone(),
                    pipeline_sha256: pipeline.clone(),
                    priority: "normal".into(),
                    trigger: "background".into(),
                    target_node_id: "node-a".into(),
                    not_before_ms: at,
                    created_at_ms: at,
                },
                analysis_request: None,
                repair: false,
                now_ms: at,
            }
        };
        let claim = |job_id: String, kind: JobKind, now_ms: i64| ClaimJob {
            job_id,
            expected_revision: 0,
            node_id: "node-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        };

        // The indexer ran and found the source cannot be indexed.
        let outcome = store
            .enqueue_fragment_job(fragment(&file, 1_000))
            .await
            .unwrap_or_else(|error| panic!("{backend}: admit the build: {error}"));
        let EnqueueOutcome::Accepted {
            job_id: build_id, ..
        } = outcome
        else {
            panic!("{backend}: build not accepted: {outcome:?}")
        };
        let ClaimOutcome::Claimed { job } = store
            .claim_job(claim(build_id.clone(), JobKind::FragmentIndexBuild, 1_001))
            .await
            .expect("claim the build")
        else {
            panic!("{backend}: build not claimed")
        };
        assert!(
            store
                .fail_fragment_job(FragmentJobFailure {
                    token: job.token.expect("token"),
                    code: plurx_core::content_analysis::IndexFailureCode::Unsupported,
                    transient_allowlisted: false,
                    diagnostic: Default::default(),
                    now_ms: 1_002,
                })
                .await
                .expect("unsupported"),
            "{backend}"
        );

        // The indexer exited cleanly on vouched reads and the video of a
        // third file ends before its own declared duration.
        let (_, short_id) = seed_file(&store, "settled-verdicts-short").await;
        let short_file = store.get_file(short_id).await.expect("file").expect("file");
        let outcome = store
            .enqueue_fragment_job(fragment(&short_file, 1_000))
            .await
            .unwrap_or_else(|error| panic!("{backend}: admit the short build: {error}"));
        let EnqueueOutcome::Accepted {
            job_id: short_build_id,
            ..
        } = outcome
        else {
            panic!("{backend}: short build not accepted: {outcome:?}")
        };
        let ClaimOutcome::Claimed { job } = store
            .claim_job(claim(
                short_build_id.clone(),
                JobKind::FragmentIndexBuild,
                1_003,
            ))
            .await
            .expect("claim the short build")
        else {
            panic!("{backend}: short build not claimed")
        };
        assert!(
            store
                .fail_fragment_job(FragmentJobFailure {
                    token: job.token.expect("token"),
                    code: plurx_core::content_analysis::IndexFailureCode::SourceVideoShort,
                    transient_allowlisted: false,
                    diagnostic: Default::default(),
                    now_ms: 1_004,
                })
                .await
                .expect("shortfall"),
            "{backend}"
        );
        assert_eq!(
            store
                .background_job(&short_build_id)
                .await
                .expect("short build")
                .expect("short build")
                .last_error_code
                .as_deref(),
            Some("source_video_short"),
            "{backend}"
        );

        // FFprobe refused one file; another probe failed for its own reasons.
        let mut probes = Vec::new();
        for (index, (probed, code)) in [(file_id, "probe_refused"), (other_id, "probe_unreadable")]
            .into_iter()
            .enumerate()
        {
            // Inside the probe coordinator's lease.
            let now_ms = 10_000 + 40_000 * index as i64;
            let id = uuid::Uuid::new_v4().to_string();
            let accepted = store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: probe_fixture(&store, probed).await,
                    dedupe_key: format!("leaf:{probed}"),
                    priority: 1,
                    not_before_ms: now_ms,
                    now_ms,
                    request: JobRequest {
                        scope: "probe-contract".into(),
                        request_id: id.clone(),
                        request_digest: "b".repeat(64),
                        consumer_kind: "probe".into(),
                        consumer_ref: probed.to_string(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("admit the probe");
            assert!(
                matches!(accepted, EnqueueOutcome::Accepted { .. }),
                "{backend}: {accepted:?}"
            );
            let ClaimOutcome::Claimed { job } = store
                .claim_artifact_job(claim(id.clone(), JobKind::MediaProbe, now_ms))
                .await
                .expect("claim the probe")
            else {
                panic!("{backend}: probe not claimed")
            };
            assert!(
                store
                    .settle_job(SettleJob {
                        token: job.token.expect("token"),
                        settlement: JobSettlement::Fail {
                            error_code: code.into(),
                        },
                        now_ms: now_ms + 1,
                    })
                    .await
                    .expect("settle the probe"),
                "{backend}: {code}"
            );
            probes.push(id);
        }
        let now = 100_000;
        for id in [&build_id, &short_build_id, &probes[0], &probes[1]] {
            let job = store.background_job(id).await.expect("job").expect("job");
            assert_eq!(job.state, JobState::Failed, "{backend}: {id}");
        }
        let build = store
            .background_job(&build_id)
            .await
            .expect("build")
            .expect("build");
        assert_eq!(
            build.last_error_code.as_deref(),
            Some("unsupported"),
            "{backend}"
        );

        // Only the failure of the run is a cause; no cause offers a retry.
        let observation = store.job_overview(now, None).await.expect("overview");
        // The failed count agrees with the causes: verdicts are not in it.
        let failed = observation
            .kinds
            .iter()
            .filter(|kind| kind.failed_24h > 0)
            .map(|kind| (kind.kind.as_str(), kind.failed_24h))
            .collect::<Vec<_>>();
        assert_eq!(failed, vec![("media_probe", 1)], "{backend}");
        let causes = observation
            .causes
            .iter()
            .map(|cause| (cause.kind.as_str(), cause.code.as_str(), cause.count))
            .collect::<Vec<_>>();
        assert_eq!(
            causes,
            vec![("media_probe", "probe_unreadable", 1)],
            "{backend}"
        );
        let summary = summarize_activity(&observation);
        assert!(
            summary
                .causes
                .iter()
                .all(|cause| !cause.retryable && cause.retry_count == 0),
            "{backend}: {:?}",
            summary.causes
        );

        // History keeps all four; the retryable listing holds none of them.
        let listed = |retryable_only: bool| {
            let store = store.clone();
            async move {
                let mut ids = store
                    .list_job_rows(JobListQuery {
                        state: Some(JobListState::Failed),
                        retryable_only,
                        limit: 10,
                        now_ms: now,
                        ..Default::default()
                    })
                    .await
                    .expect("failed rows")
                    .rows
                    .into_iter()
                    .map(|row| row.job.id)
                    .collect::<Vec<_>>();
                ids.sort();
                ids
            }
        };
        let mut all = vec![
            build_id.clone(),
            short_build_id.clone(),
            probes[0].clone(),
            probes[1].clone(),
        ];
        all.sort();
        assert_eq!(listed(false).await, all, "{backend}: history");
        assert!(listed(true).await.is_empty(), "{backend}: nothing to retry");

        // An analysis request that ended with the same verdict.
        let request = NewAnalysisRequest {
            request_id: "verdict".into(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "skip_markers".into(),
            pipeline_version: "verdict-contract".into(),
            video_identity: String::new(),
            requested_generation: "verdict-generation".into(),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: String::new(),
            not_before_ms: now,
            created_at_ms: now,
        };
        store
            .enqueue_analysis_request(&request)
            .await
            .unwrap_or_else(|error| panic!("{backend}: request: {error}"));
        let claimed = store
            .claim_analysis_request("node-a", now + 1, now + 500)
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the request is claimable"));
        assert_eq!(claimed.request_id, "verdict", "{backend}");
        assert!(
            store
                .fail_analysis_request("verdict", "node-a", claimed.fence, "unsupported", now + 2)
                .await
                .expect("fail the request"),
            "{backend}"
        );
        assert!(
            store
                .analysis_request_failures("unsupported", None, None, 10, None)
                .await
                .expect("request failures")
                .is_empty(),
            "{backend}: not paged for a cause retry"
        );
        assert!(
            store
                .reopenable_analysis_requests(None, None, 10, None)
                .await
                .expect("reopenable")
                .is_empty(),
            "{backend}: not reopened"
        );
        assert!(
            store
                .retry_analysis_request_admin("verdict", "verdict-again", now + 3, None)
                .await
                .expect("retry")
                .is_none(),
            "{backend}: no successor for a verdict"
        );
        assert_eq!(
            store
                .job_overview(now + 4, None)
                .await
                .expect("overview")
                .causes
                .iter()
                .map(|cause| cause.code.as_str())
                .collect::<Vec<_>>(),
            vec!["probe_unreadable"],
            "{backend}: the request is no cause either"
        );
        let history = store
            .analysis_history(
                &AnalysisHistoryQuery {
                    limit: 10,
                    cursor: None,
                    filter: AnalysisHistoryFilter::All,
                    search: String::new(),
                    states: Vec::new(),
                    now_ms: now + 4,
                },
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("{backend}: history: {error}"));
        let row = history
            .rows
            .iter()
            .find(|row| row.request_id == "verdict")
            .unwrap_or_else(|| panic!("{backend}: the verdict stays in the history"));
        assert_eq!(row.disposition, "unsupported", "{backend}");

        // A request that ended with the shortfall verdict is settled the same
        // way: no cause, no retry, and nothing left to do in the history.
        let mut short_request = request.clone();
        short_request.request_id = "shortfall".into();
        short_request.file_id = short_id;
        short_request.source_size = short_file.size;
        short_request.source_mtime = short_file.mtime;
        short_request.requested_generation = "shortfall-generation".into();
        short_request.not_before_ms = now + 5;
        short_request.created_at_ms = now + 5;
        store
            .enqueue_analysis_request(&short_request)
            .await
            .unwrap_or_else(|error| panic!("{backend}: short request: {error}"));
        let claimed = store
            .claim_analysis_request("node-a", now + 6, now + 500)
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the short request is claimable"));
        assert_eq!(claimed.request_id, "shortfall", "{backend}");
        assert!(
            store
                .fail_analysis_request(
                    "shortfall",
                    "node-a",
                    claimed.fence,
                    "source_video_short",
                    now + 7
                )
                .await
                .expect("fail the short request"),
            "{backend}"
        );
        assert!(
            store
                .analysis_request_failures("source_video_short", None, None, 10, None)
                .await
                .expect("request failures")
                .is_empty(),
            "{backend}: a shortfall is not paged for a cause retry"
        );
        assert!(
            store
                .reopenable_analysis_requests(None, None, 10, None)
                .await
                .expect("reopenable")
                .is_empty(),
            "{backend}: a shortfall is not reopened"
        );
        assert!(
            store
                .retry_analysis_request_admin("shortfall", "shortfall-again", now + 8, None)
                .await
                .expect("retry")
                .is_none(),
            "{backend}: no successor for a shortfall"
        );
        let observation = store.job_overview(now + 9, None).await.expect("overview");
        assert_eq!(
            observation
                .causes
                .iter()
                .map(|cause| cause.code.as_str())
                .collect::<Vec<_>>(),
            vec!["probe_unreadable"],
            "{backend}: the short request is no cause either"
        );
        let history = store
            .analysis_history(
                &AnalysisHistoryQuery {
                    limit: 10,
                    cursor: None,
                    filter: AnalysisHistoryFilter::All,
                    search: String::new(),
                    states: Vec::new(),
                    now_ms: now + 9,
                },
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("{backend}: history: {error}"));
        let row = history
            .rows
            .iter()
            .find(|row| row.request_id == "shortfall")
            .unwrap_or_else(|| panic!("{backend}: the shortfall stays in the history"));
        assert_eq!(row.disposition, "expected", "{backend}");

        // The file changes: its new revision is new work under a new key.
        store
            .upsert_file(
                file.item_id,
                file.path.to_str().expect("path"),
                file.size + 1,
                file.mtime + 1,
                &Default::default(),
            )
            .await
            .expect("replace the source");
        let changed = store.get_file(file_id).await.expect("file").expect("file");
        let outcome = store
            .enqueue_fragment_job(fragment(&changed, now + 10))
            .await
            .unwrap_or_else(|error| panic!("{backend}: admit the changed file: {error}"));
        let EnqueueOutcome::Accepted {
            job_id: rebuilt, ..
        } = outcome
        else {
            panic!("{backend}: the changed file gets a build: {outcome:?}")
        };
        assert_ne!(rebuilt, build_id, "{backend}");
        let rebuilt = store
            .background_job(&rebuilt)
            .await
            .expect("rebuilt")
            .expect("rebuilt");
        assert_eq!(rebuilt.state, JobState::Queued, "{backend}");
    })
    .await;
}

/// `unsupported` is a verdict about the file only on an index build's
/// request. A copy coordinator reads no file, so one that ended with that
/// code is still a failure: counted, offered, and released by a retry.
#[tokio::test]
async fn a_copy_coordinator_ending_unsupported_is_still_released_by_a_retry() {
    use plurx_core::store::analysis_coordination::{AnalysisCoordinationSource, STRANDED_CODE};
    use plurx_core::store::NewAnalysisRequest;
    const NODE: &str = "node-a";
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "coordinator-unsupported").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source = AnalysisCoordinationSource {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            origin_node_id: NODE.into(),
            object_version: "object-version-1".into(),
            video_identity: "0123456789abcdef".into(),
            contract_version: 1,
            requested_generation: "coordinator-unsupported-generation".into(),
        };
        let request = store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: "coordinator".into(),
                file_id: source.file_id,
                source_size: source.source_size,
                source_mtime: source.source_mtime,
                component: "fragment_index".into(),
                pipeline_version: source.pipeline_marker(),
                video_identity: source.video_marker(),
                requested_generation: source.requested_generation.clone(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: NODE.into(),
                not_before_ms: 1_000,
                created_at_ms: 1_000,
            })
            .await
            .unwrap_or_else(|error| panic!("{backend}: enqueue: {error}"));
        store
            .establish_analysis_coordination("coordinator", source.clone(), 1_000)
            .await
            .unwrap_or_else(|error| panic!("{backend}: establish: {error}"))
            .unwrap_or_else(|| panic!("{backend}: a role"));
        let claim = store
            .claim_analysis_coordination("coordinator", source, NODE, request.fence, 1_001, 1_500)
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim: {error}"))
            .unwrap_or_else(|| panic!("{backend}: claimable"));
        assert!(
            store
                .fail_analysis_request("coordinator", NODE, claim.fence, "unsupported", 1_010)
                .await
                .unwrap_or_else(|error| panic!("{backend}: fail: {error}")),
            "{backend}"
        );
        let paged = store
            .analysis_request_failures("unsupported", None, None, 100, None)
            .await
            .unwrap_or_else(|error| panic!("{backend}: page: {error}"));
        assert_eq!(paged.len(), 1, "{backend}: still a failure cause");
        let released = store
            .retry_analysis_request_admin("coordinator", "coordinator-again", 2_000, None)
            .await
            .unwrap_or_else(|error| panic!("{backend}: retry: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the coordinator can be retried"));
        assert_eq!(
            (released.state.as_str(), released.last_error_code.as_str()),
            ("cancelled", STRANDED_CODE),
            "{backend}: the generation is released"
        );
    })
    .await;
}

/// A hydration handed back because the node holding its artwork could not be
/// asked is blocked from its first hand-back, under its own code and naming
/// the holder its checkpoint carries: it is never shown as turned down by
/// the node that ran it, and no other node is offered.
#[tokio::test]
async fn a_hand_back_waiting_for_a_holder_names_the_holder_it_waits_for() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "holder-wait").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let id = uuid::Uuid::new_v4().to_string();
        let outcome = store
            .enqueue_job(preparation_request(&file, &id, 1_000))
            .await
            .expect("enqueue");
        assert!(
            matches!(outcome, EnqueueOutcome::Accepted { .. }),
            "{backend}: {outcome:?}"
        );
        for attempt in 0..2_i64 {
            let now_ms = 2_000 + attempt * 10_000;
            let job = store.background_job(&id).await.expect("job").expect("job");
            let ClaimOutcome::Claimed { job } = store
                .claim_job(ClaimJob {
                    job_id: id.clone(),
                    expected_revision: job.revision,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::TranscodePrepare,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: attempt {attempt} not claimed")
            };
            assert!(
                store
                    .settle_job(SettleJob {
                        token: job.token.expect("token"),
                        settlement: JobSettlement::Yield {
                            error_code: Some("artwork_holder_unreachable".into()),
                            checkpoint: Some(serde_json::json!({"waiting_for_node": "node-b"})),
                            not_before_ms: now_ms + 1,
                        },
                        now_ms: now_ms + 1,
                    })
                    .await
                    .expect("yield"),
                "{backend}"
            );
            let page = store
                .list_job_rows(JobListQuery {
                    state: Some(JobListState::Blocked),
                    limit: 10,
                    now_ms: now_ms + 2,
                    ..Default::default()
                })
                .await
                .expect("blocked rows");
            let listed = page
                .rows
                .iter()
                .map(|row| (row.job.id.clone(), row.blocked.clone().expect("facts")))
                .collect::<Vec<_>>();
            assert_eq!(
                listed,
                vec![(
                    id.clone(),
                    BlockedFacts {
                        code: "holder_unreachable".into(),
                        detail: None,
                        refused_by: Some("node-b".into()),
                        suggested_node: None,
                    }
                )],
                "{backend}: after hand-back {attempt}"
            );
        }
        let attempts = store.job_attempts(&id).await.expect("attempts");
        assert_eq!(
            attempts
                .iter()
                .filter(|attempt| attempt.outcome.as_deref() == Some("yielded")
                    && attempt.error_code.as_deref() == Some("artwork_holder_unreachable"))
                .count(),
            2,
            "{backend}: each hand-back is an attempt the worker can count"
        );
        assert_eq!(
            store
                .background_job(&id)
                .await
                .expect("job")
                .expect("job")
                .yield_count,
            0,
            "{backend}: yield_count counts only compacted attempts"
        );
    })
    .await;
}

/// A title turn's settled hand-back is no refusal: the node stored its
/// verdict (or had none due) and the job waits for its own work, however
/// often one node repeats it. Nor is a delivery that its own node could not
/// store yet. A deferral under another code twice in a row
/// on one node is still shown as turned down.
#[tokio::test]
async fn a_settled_title_hand_back_is_not_shown_as_turned_down() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "title-hand-back").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let id = uuid::Uuid::new_v4().to_string();
        let outcome = store
            .enqueue_job(preparation_request(&file, &id, 1_000))
            .await
            .expect("enqueue");
        assert!(
            matches!(outcome, EnqueueOutcome::Accepted { .. }),
            "{backend}: {outcome:?}"
        );
        let mut now_ms = 2_000_i64;
        for (code, blocked) in [
            ("title_qualification_continuation", None),
            ("artifact_delivery_failed", None),
            // The render slot was taken, which another try finds free.
            ("fel_measurement_busy", None),
            // The turn was stopped for other work, which says as little.
            ("title_playback_released", None),
            ("title_yielded_to_probe", None),
            ("title_yielded_to_own_playback", None),
            ("title_yielded_to_playback_title", None),
            // This node can never make the measurement as it is set up.
            (
                "fel_measurement_over_budget",
                Some("fel_measurement_over_budget"),
            ),
            ("m7_retry_pending", Some("m7_retry_pending")),
            ("fel_qualification_failed", Some("fel_qualification_failed")),
            (
                "fel_qualification_unavailable",
                Some("fel_qualification_unavailable"),
            ),
        ] {
            for _ in 0..2 {
                now_ms += 10_000;
                let job = store.background_job(&id).await.expect("job").expect("job");
                let ClaimOutcome::Claimed { job } = store
                    .claim_job(ClaimJob {
                        job_id: id.clone(),
                        expected_revision: job.revision,
                        node_id: "node-a".into(),
                        boot_id: uuid::Uuid::new_v4().to_string(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: JobKind::TranscodePrepare,
                        payload_version: 1,
                        now_ms,
                        dispatched_at_ms: now_ms,
                    })
                    .await
                    .expect("claim")
                else {
                    panic!("{backend}: {code} not claimed")
                };
                assert!(
                    store
                        .settle_job(SettleJob {
                            token: job.token.expect("token"),
                            settlement: JobSettlement::Yield {
                                error_code: Some(code.into()),
                                checkpoint: None,
                                not_before_ms: now_ms + 1,
                            },
                            now_ms: now_ms + 1,
                        })
                        .await
                        .expect("yield"),
                    "{backend}: {code}"
                );
            }
            let page = store
                .list_job_rows(JobListQuery {
                    state: Some(JobListState::Blocked),
                    limit: 10,
                    now_ms: now_ms + 2,
                    ..Default::default()
                })
                .await
                .expect("blocked rows");
            let facts = page
                .rows
                .iter()
                .find(|row| row.job.id == id)
                .and_then(|row| row.blocked.as_ref())
                .map(|facts| {
                    (
                        facts.code.clone(),
                        facts.detail.clone(),
                        facts.refused_by.clone(),
                    )
                });
            assert_eq!(
                facts,
                blocked.map(|detail| (
                    "refused".to_owned(),
                    Some(detail.to_owned()),
                    Some("node-a".to_owned())
                )),
                "{backend}: {code} twice on one node"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn activity_later_runs_request_failures_and_continuations_agree() {
    for_each_backend(|store, backend| async move {
        let (user_id, file_id) = seed_file(&store, "activity-later-runs").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");

        // A cancelled job's retry is its latest run; a live job has none.
        let original_id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue_job(preparation_request(&file, &original_id, 1000))
            .await
            .expect("enqueue");
        assert_eq!(
            store.latest_job_run(&original_id).await.expect("live run"),
            None,
            "{backend}: a queued job has no later run"
        );
        store
            .cancel_job(CancelJob {
                job_id: original_id.clone(),
                now_ms: 1002,
            })
            .await
            .expect("cancel");
        assert_eq!(
            store
                .latest_job_run(&original_id)
                .await
                .expect("no retry yet"),
            None,
            "{backend}"
        );
        let result = store
            .retry_background_job(
                &original_id,
                &uuid::Uuid::new_v4().to_string(),
                user_id,
                1003,
                None,
            )
            .await
            .expect("retry");
        let Some(EnqueueOutcome::Accepted { job_id, .. }) = result else {
            panic!("{backend}: retry: {result:?}");
        };
        let run = store
            .latest_job_run(&original_id)
            .await
            .expect("later run")
            .expect("a later run");
        assert_eq!(
            (run.job_id.as_deref(), run.live()),
            (Some(job_id.as_str()), true),
            "{backend}: {run:?}"
        );

        // A failed request that never had a job is a cause retry's to act on.
        let request = |id: &str, at: i64| plurx_core::store::NewAnalysisRequest {
            request_id: id.into(),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "skip_markers".into(),
            pipeline_version: "activity-contract".into(),
            video_identity: String::new(),
            requested_generation: format!("{id}-generation"),
            priority: "normal".into(),
            trigger: "admin".into(),
            force_rebuild: false,
            // Skip markers are cluster-owned: no target node.
            target_node_id: String::new(),
            not_before_ms: at,
            created_at_ms: at,
        };
        store
            .enqueue_analysis_request(&request("markers", 2000))
            .await
            .unwrap_or_else(|error| panic!("{backend}: request: {error}"));
        let claimed = store
            .claim_analysis_request("node-a", 2001, 3001)
            .await
            .unwrap_or_else(|error| panic!("{backend}: claim: {error}"))
            .unwrap_or_else(|| panic!("{backend}: the request is claimable"));
        assert_eq!(claimed.request_id, "markers", "{backend}");
        assert!(
            store
                .fail_analysis_request(
                    "markers",
                    "node-a",
                    claimed.fence,
                    "source_unavailable",
                    2002
                )
                .await
                .expect("fail"),
            "{backend}"
        );
        let failures = store
            .analysis_request_failures("source_unavailable", None, None, 10, None)
            .await
            .expect("failures");
        assert_eq!(
            failures
                .iter()
                .map(|failure| failure.request_id.as_str())
                .collect::<Vec<_>>(),
            vec!["markers"],
            "{backend}"
        );
        assert!(
            store
                .analysis_request_failures("source_unavailable", Some("node-a"), None, 10, None)
                .await
                .expect("node failures")
                .is_empty(),
            "{backend}: a node filter keeps only requests targeted at that node"
        );
        assert!(
            store
                .analysis_request_failures("other", None, None, 10, None)
                .await
                .expect("other code")
                .is_empty(),
            "{backend}"
        );
        assert!(
            store
                .analysis_request_failures(
                    "source_unavailable",
                    None,
                    Some(failures[0].clone()),
                    10,
                    None
                )
                .await
                .expect("after the last")
                .is_empty(),
            "{backend}: strictly after the cursor"
        );
        store
            .enqueue_analysis_request(&request("markers-again", 2100))
            .await
            .expect("later request");
        assert!(
            store
                .analysis_request_failures("source_unavailable", None, None, 10, None)
                .await
                .expect("retried")
                .is_empty(),
            "{backend}: a live later request is the retry"
        );

        // A drain declines new work and admits a continuation.
        let scan = |generation: &str| EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::LibraryScan {
                library_id: 1,
                generation: generation.into(),
            },
            dedupe_key: format!("activity-drain:{generation}"),
            priority: 0,
            not_before_ms: 3000,
            now_ms: 3000,
            request: JobRequest {
                scope: "activity-contract".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "a".repeat(64),
                consumer_kind: "scan".into(),
                consumer_ref: "library:1".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        };
        store
            .put_setting(&job_drain_key(Some("library")), "true")
            .await
            .expect("drain");
        let declined = store.enqueue_job(scan("new")).await.expect("new work");
        assert!(
            matches!(declined, EnqueueOutcome::GroupDraining),
            "{backend}: {declined:?}"
        );
        let continued = store
            .enqueue_continuation(scan("continued"), &job_id)
            .await
            .expect("continuation");
        assert!(
            matches!(continued, EnqueueOutcome::Accepted { .. }),
            "{backend}: {continued:?}"
        );
    })
    .await;
}

/// An administrator's retry of an index build is a forced generation, whose
/// key is its own, so it never repeats the failed build's. Once its request
/// has a job, that job is still the failed build's later run: live it is the
/// retry, failed it is the one failure counted. A build of the same file for
/// another pipeline is other work.
#[tokio::test]
async fn a_forced_index_build_is_the_later_run_of_the_failed_one() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "forced-later-run").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let source = "a".repeat(64);
        let build = |request: Option<plurx_core::store::AnalysisRequest>, digest: &str, at| {
            let pipeline = digest.repeat(64);
            let cache_key = match &request {
                Some(request) => plurx_core::store::cluster_fragment_index_generation_key(
                    file.id,
                    file.size,
                    file.mtime,
                    &source,
                    &pipeline,
                    &request.requested_generation,
                ),
                None => plurx_core::store::cluster_fragment_index_key(
                    file.id, file.size, file.mtime, &source, &pipeline,
                ),
            }
            .expect("key");
            let forced = request.is_some();
            EnqueueFragmentJob {
                job: plurx_core::store::NewClusterFragmentIndexJob {
                    cache_key,
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source.clone(),
                    pipeline_sha256: pipeline,
                    priority: if forced { "forced" } else { "normal" }.into(),
                    trigger: if forced { "admin" } else { "background" }.into(),
                    target_node_id: "node-a".into(),
                    not_before_ms: at,
                    created_at_ms: at,
                },
                analysis_request: request,
                repair: false,
                now_ms: at,
            }
        };
        let forced = |id: &str, at: i64| {
            let store = store.clone();
            let request = plurx_core::store::NewAnalysisRequest {
                request_id: id.into(),
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".into(),
                pipeline_version: "engine".into(),
                video_identity: "video".into(),
                requested_generation: id.into(),
                priority: "forced".into(),
                trigger: "admin".into(),
                force_rebuild: true,
                target_node_id: "node-a".into(),
                not_before_ms: at,
                created_at_ms: at,
            };
            async move {
                store
                    .enqueue_analysis_request(&request)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: request: {error}"));
                let claimed = store
                    .claim_analysis_request("node-a", at, at + 1_000)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: claim: {error}"))
                    .unwrap_or_else(|| panic!("{backend}: the request is claimable"));
                assert_eq!(claimed.request_id, request.request_id, "{backend}");
                claimed
            }
        };
        let admit = |input: EnqueueFragmentJob| {
            let store = store.clone();
            async move {
                let outcome = store
                    .enqueue_fragment_job(input)
                    .await
                    .unwrap_or_else(|error| panic!("{backend}: admit: {error}"));
                let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
                    panic!("{backend}: not accepted: {outcome:?}")
                };
                job_id
            }
        };
        let fail = |job_id: String, now_ms: i64| {
            let store = store.clone();
            async move {
                let ClaimOutcome::Claimed { job } = store
                    .claim_job(ClaimJob {
                        job_id,
                        expected_revision: 0,
                        node_id: "node-a".into(),
                        boot_id: uuid::Uuid::new_v4().to_string(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: JobKind::FragmentIndexBuild,
                        payload_version: 1,
                        now_ms,
                        dispatched_at_ms: now_ms,
                    })
                    .await
                    .expect("claim the build")
                else {
                    panic!("{backend}: build not claimed")
                };
                assert!(
                    store
                        .fail_fragment_job(FragmentJobFailure {
                            token: job.token.expect("token"),
                            code:
                                plurx_core::content_analysis::IndexFailureCode::IndexProcessFailed,
                            transient_allowlisted: false,
                            diagnostic: Default::default(),
                            now_ms: now_ms + 1,
                        })
                        .await
                        .expect("fail the build"),
                    "{backend}"
                );
            }
        };
        let causes = |now_ms: i64| {
            let store = store.clone();
            async move {
                let observation = store.job_overview(now_ms, None).await.expect("overview");
                observation
                    .causes
                    .iter()
                    .filter(|cause| cause.kind == "fragment_index_build")
                    .map(|cause| (cause.count, cause.retry_pending, cause.retrying))
                    .collect::<Vec<_>>()
            }
        };

        let original = admit(build(None, "b", 1_000)).await;
        fail(original.clone(), 1_001).await;
        let other = admit(build(None, "c", 1_010)).await;
        assert_eq!(
            store.latest_job_run(&original).await.expect("later run"),
            None,
            "{backend}: another pipeline's build is other work"
        );
        fail(other, 1_011).await;
        assert_eq!(causes(1_020).await, vec![(2, 2, 0)], "{backend}");

        let request = forced("again", 2_000).await;
        let retry = admit(build(Some(request), "b", 2_001)).await;
        let run = store
            .latest_job_run(&original)
            .await
            .expect("later run")
            .unwrap_or_else(|| panic!("{backend}: the forced build is a later run"));
        assert_eq!(
            (run.job_id.as_deref(), run.live()),
            (Some(retry.as_str()), true),
            "{backend}: {run:?}"
        );
        assert_eq!(
            causes(2_002).await,
            vec![(2, 1, 1)],
            "{backend}: the failure being retried offers no second retry"
        );

        fail(retry.clone(), 2_003).await;
        assert_eq!(
            causes(2_010).await,
            vec![(2, 2, 0)],
            "{backend}: the work that failed again is counted once"
        );
        let run = store
            .latest_job_run(&original)
            .await
            .expect("later run")
            .expect("the forced build");
        assert_eq!(run.job_id.as_deref(), Some(retry.as_str()), "{backend}");
        assert_eq!(
            store.latest_job_run(&retry).await.expect("later run"),
            None,
            "{backend}: the older build is not the newer one's retry"
        );
    })
    .await;
}

/// The self-install pass keys each model operation by the worker boot and its
/// count of failures, so the operation that replaces a failed one never
/// repeats its key. A newer operation for the same node and model is still
/// the failed one's later run: queued it is the retry, failed it is the
/// failure that is counted, and an operation for another node or another
/// model is other work.
#[tokio::test]
async fn a_newer_model_operation_for_the_node_and_model_is_the_later_run() {
    use plurx_core::store::background_jobs_transcription::{
        ModelAction, PublishSubtitleModel, SubtitleModelReceipt,
    };
    const BOOT: &str = "7b0d3c52-5b0e-4c55-9d53-0e2f1a6f8f11";
    for_each_backend(|store, backend| async move {
        let text = |node: &str, model: &str| JobPayload::SubtitleTextModelOperation {
            action: ModelAction::Install,
            model_id: model.into(),
            catalog_revision: "plurx-marian-mul-en-v1".into(),
            model_sha256: "a".repeat(64),
            adapter_contract: "candle-marian-0.11-v1".into(),
            target_node_id: node.into(),
            target_boot_id: BOOT.into(),
            admin_user_id: 0,
        };
        let speech = |node: &str, model: &str| JobPayload::SubtitleModelOperation {
            translation_profile: None,
            action: ModelAction::Install,
            model_id: model.into(),
            catalog_revision: "whisper-catalog-v1".into(),
            model_sha256: "c".repeat(64),
            adapter_contract: "whisper-cpp-v1".into(),
            target_node_id: node.into(),
        };
        let enqueue = |payload: JobPayload, at: i64| {
            let store = store.clone();
            async move {
                let id = uuid::Uuid::new_v4().to_string();
                let node = payload.target_node_id().map(str::to_owned);
                let outcome = store
                    .enqueue_job(EnqueueJob {
                        id: id.clone(),
                        payload,
                        // As the self-install pass: no two operations share a key.
                        dedupe_key: format!("model-operation:{id}"),
                        priority: 0,
                        not_before_ms: at,
                        now_ms: at,
                        request: JobRequest {
                            scope: "model-operation-contract".into(),
                            request_id: id.clone(),
                            request_digest: "b".repeat(64),
                            consumer_kind: "model_operation".into(),
                            consumer_ref: id.clone(),
                            target_node_id: node,
                            deadline_ms: None,
                            retain_identity: false,
                        },
                    })
                    .await
                    .expect("enqueue");
                assert!(
                    matches!(outcome, EnqueueOutcome::Accepted { .. }),
                    "{backend}: {outcome:?}"
                );
                id
            }
        };
        let claim = |id: String, kind: JobKind, at: i64| {
            let store = store.clone();
            async move {
                let ClaimOutcome::Claimed { job } = store
                    .claim_artifact_job(ClaimJob {
                        job_id: id,
                        expected_revision: 0,
                        node_id: "worker".into(),
                        boot_id: BOOT.into(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind,
                        payload_version: 1,
                        now_ms: at,
                        dispatched_at_ms: at,
                    })
                    .await
                    .expect("claim")
                else {
                    panic!("{backend}: the operation is claimable");
                };
                job.token.expect("token")
            }
        };
        let publish = |id: String, kind: JobKind, at: i64, source: JobPayload| {
            let store = store.clone();
            let claimed = claim(id, kind, at);
            async move {
                let token = claimed.await;
                let (JobPayload::SubtitleTextModelOperation {
                    model_id,
                    model_sha256,
                    adapter_contract,
                    ..
                }
                | JobPayload::SubtitleModelOperation {
                    model_id,
                    model_sha256,
                    adapter_contract,
                    ..
                }) = source.clone()
                else {
                    panic!("{backend}: a model operation");
                };
                let receipt = SubtitleModelReceipt {
                    node_id: token.node_id.clone(),
                    boot_id: token.boot_id.clone(),
                    model_id,
                    model_sha256,
                    adapter_contract,
                    engine_sha256: "e".repeat(64),
                    model_file_identity: "dev:ino:size:mtime".into(),
                    engine_file_identity: "dev:ino:size:mtime".into(),
                    job_id: token.job_id.clone(),
                    fence: token.fence,
                    verified_at_ms: at + 1,
                };
                assert!(
                    store
                        .publish_subtitle_model(PublishSubtitleModel {
                            token,
                            source,
                            receipt,
                            engines: Vec::new(),
                            now_ms: at + 1,
                        })
                        .await
                        .expect("publish"),
                    "{backend}"
                );
            }
        };
        let settle = |id: String, kind: JobKind, at: i64, settlement: JobSettlement| {
            let store = store.clone();
            let claimed = claim(id, kind, at);
            async move {
                let token = claimed.await;
                assert!(
                    store
                        .settle_job(SettleJob {
                            token,
                            settlement,
                            now_ms: at + 1,
                        })
                        .await
                        .expect("settle"),
                    "{backend}"
                );
            }
        };
        let fail = |id: String, kind: JobKind, at: i64| {
            settle(
                id,
                kind,
                at,
                JobSettlement::Fail {
                    error_code: "model_verification_failed".into(),
                },
            )
        };
        let later = |id: String| {
            let store = store.clone();
            async move {
                store
                    .latest_job_run(&id)
                    .await
                    .expect("later run")
                    .map(|run| (run.job_id, run.state))
            }
        };
        let counted = |kind: &'static str| {
            let store = store.clone();
            async move {
                store
                    .job_overview(10_000, None)
                    .await
                    .expect("overview")
                    .causes
                    .into_iter()
                    .filter(|cause| cause.kind == kind)
                    .map(|cause| (cause.count, cause.retry_pending))
                    .collect::<Vec<_>>()
            }
        };

        // The text bundle is the one text model there is.
        for (kind, name, payload, model, another) in [
            (
                JobKind::SubtitleTextModelOperation,
                "subtitle_text_model_operation",
                &text as &dyn Fn(&str, &str) -> JobPayload,
                "opus-mt-mul-en",
                None,
            ),
            (
                JobKind::SubtitleModelOperation,
                "subtitle_model_operation",
                &speech,
                "base",
                Some("small"),
            ),
        ] {
            let failed = enqueue(payload("worker", model), 1000).await;
            fail(failed.clone(), kind, 1001).await;
            assert_eq!(later(failed.clone()).await, None, "{backend}: {name}");
            assert_eq!(counted(name).await, vec![(1, 1)], "{backend}: {name}");

            // Other work: another node's operation, and another model's.
            enqueue(payload("elsewhere", model), 1010).await;
            if let Some(another) = another {
                enqueue(payload("worker", another), 1011).await;
            }
            assert_eq!(later(failed.clone()).await, None, "{backend}: {name}");

            // The replacement, queued: the failure is being retried.
            let replacement = enqueue(payload("worker", model), 1020).await;
            assert_eq!(
                later(failed.clone()).await,
                Some((Some(replacement.clone()), "queued".into())),
                "{backend}: {name}"
            );
            assert_eq!(counted(name).await, vec![(1, 0)], "{backend}: {name}");

            // The replacement failed: it is the one failure that is counted.
            fail(replacement.clone(), kind, 1021).await;
            assert_eq!(
                later(failed.clone()).await,
                Some((Some(replacement.clone()), "failed".into())),
                "{backend}: {name}"
            );
            assert_eq!(later(replacement).await, None, "{backend}: {name}");
            assert_eq!(counted(name).await, vec![(1, 1)], "{backend}: {name}");

            // One succeeds: nothing is left to attend to, and an operation
            // stopped after it does not bring the failures back.
            let source = payload("worker", model);
            let fixed = enqueue(source.clone(), 1030).await;
            publish(fixed.clone(), kind, 1031, source).await;
            assert_eq!(counted(name).await, vec![], "{backend}: {name}");
            let stopped = enqueue(payload("worker", model), 1040).await;
            settle(
                stopped,
                kind,
                1041,
                JobSettlement::Stop {
                    error_code: "worker_changed".into(),
                },
            )
            .await;
            assert_eq!(
                later(failed.clone()).await,
                Some((Some(fixed), "succeeded".into())),
                "{backend}: {name}"
            );
            assert_eq!(counted(name).await, vec![], "{backend}: {name}");
        }
    })
    .await;
}

/// A failed copy of artwork leaves the failure causes, and the list behind
/// them, once a later run found no node that holds it, or once no location row
/// advertises it. A copy someone cancelled settles nothing.
#[tokio::test]
async fn a_failed_artwork_copy_is_settled_once_nobody_holds_the_artwork() {
    use plurx_core::store::background_jobs_artwork::{
        ArtworkLocation, ArtworkVariantSpec, PublishArtworkJob, ARTWORK_PIPELINE,
    };
    for_each_backend(|store, backend| async move {
        let spec = ArtworkVariantSpec {
            source_name: "poster.png".into(),
            source_sha256: "a".repeat(64),
            width: 300,
            format: "png".into(),
            pipeline: ARTWORK_PIPELINE.into(),
        };
        let key = spec.artifact_key();
        let EnqueueOutcome::Accepted { job_id, .. } = store
            .enqueue_artwork_demand(spec.clone(), "node-a", 1000)
            .await
            .expect("demand")
        else {
            panic!("{backend}: demand")
        };
        let token = integrity_claim(&store, &job_id, JobKind::ArtworkDerivative, 1000).await;
        store
            .publish_artwork_job(PublishArtworkJob {
                token,
                location: ArtworkLocation {
                    artifact_key: key.clone(),
                    node_id: "node-a".into(),
                    spec,
                    blob_sha256: "b".repeat(64),
                    bytes: 100,
                    built_by_node_id: "node-a".into(),
                    built_at_ms: 1001,
                    verified_at_ms: 1001,
                },
                now_ms: 1001,
            })
            .await
            .expect("publish");
        let hydrate = |artifact: String, at: i64, settlement: Option<JobSettlement>| {
            let store = store.clone();
            async move {
                let id = uuid::Uuid::new_v4().to_string();
                let outcome = store
                    .enqueue_job(EnqueueJob {
                        id: id.clone(),
                        payload: JobPayload::ArtifactHydrate {
                            artifact_key: format!("artwork:{artifact}"),
                            target_node_id: "node-b".into(),
                        },
                        dedupe_key: format!("hydrate:{artifact}"),
                        priority: 0,
                        not_before_ms: at,
                        now_ms: at,
                        request: JobRequest {
                            scope: "unheld-artwork".into(),
                            request_id: id.clone(),
                            request_digest: "a".repeat(64),
                            consumer_kind: "artifact_copy".into(),
                            consumer_ref: id.clone(),
                            target_node_id: None,
                            deadline_ms: None,
                            retain_identity: false,
                        },
                    })
                    .await
                    .expect("hydration");
                assert!(
                    matches!(outcome, EnqueueOutcome::Accepted { .. }),
                    "{backend}: {outcome:?}"
                );
                match settlement {
                    Some(settlement) => {
                        let token =
                            integrity_claim_on(&store, &id, JobKind::ArtifactHydrate, at, "node-b")
                                .await;
                        assert!(
                            store
                                .settle_job(SettleJob {
                                    token,
                                    settlement,
                                    now_ms: at + 1,
                                })
                                .await
                                .expect("settle"),
                            "{backend}"
                        );
                    }
                    None => {
                        store
                            .cancel_job(CancelJob {
                                job_id: id,
                                now_ms: at + 1,
                            })
                            .await
                            .expect("cancel");
                    }
                }
            }
        };
        // The cause's count, and the failed rows a cause retry would page.
        let counted = || {
            let store = store.clone();
            async move {
                let causes = store
                    .job_overview(10_000, None)
                    .await
                    .expect("overview")
                    .causes
                    .into_iter()
                    .filter(|cause| cause.kind == "artifact_hydrate")
                    .map(|cause| cause.count)
                    .sum::<i64>();
                let listed = store
                    .list_job_rows(JobListQuery {
                        kind: Some(JobKind::ArtifactHydrate),
                        state: Some(JobListState::Failed),
                        without_superseded: true,
                        limit: 10,
                        now_ms: 10_000,
                        ..JobListQuery::default()
                    })
                    .await
                    .expect("list")
                    .total;
                (causes, listed)
            }
        };
        let fail = || {
            Some(JobSettlement::Fail {
                error_code: "artwork_unavailable".into(),
            })
        };

        // A row advertises it: the failure stands, and a cancelled retry of it
        // leaves it standing.
        hydrate(key.clone(), 1010, fail()).await;
        assert_eq!(counted().await, (1, 1), "{backend}");
        hydrate(key.clone(), 1020, None).await;
        assert_eq!(counted().await, (1, 1), "{backend}: cancelled by hand");

        // A later run found nobody to copy from.
        hydrate(
            key.clone(),
            1030,
            Some(JobSettlement::Stop {
                error_code: plurx_core::store::background_jobs::ARTWORK_NOT_HELD.into(),
            }),
        )
        .await;
        assert_eq!(counted().await, (0, 0), "{backend}: not held");

        // No row advertises this one, so no retry could copy it.
        hydrate("f".repeat(64), 1040, fail()).await;
        assert_eq!(counted().await, (0, 0), "{backend}: no holder on record");
    })
    .await;
}

/// A failed copy to a removed server is work nobody can use: it is neither
/// counted nor listed, even when its queued retry was cancelled with the
/// server, and a retry of it is refused.
#[tokio::test]
async fn a_failed_copy_to_a_removed_server_is_not_counted_or_retried() {
    for_each_backend(|store, backend| async move {
        let admin = store
            .create_user("removed-copy", "test", true)
            .await
            .expect("admin")
            .id;
        let hydrate = |at: i64| EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::ArtifactHydrate {
                artifact_key: format!("transcode:{}", "a".repeat(64)),
                target_node_id: "node-b".into(),
            },
            dedupe_key: "removed-copy".into(),
            priority: 0,
            not_before_ms: at,
            now_ms: at,
            request: JobRequest {
                scope: "removed-copy".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "a".repeat(64),
                consumer_kind: "artifact_copy".into(),
                consumer_ref: "removed-copy".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        };
        let failed = hydrate(1_000);
        store.enqueue_job(failed.clone()).await.expect("enqueue");
        let token = integrity_claim_on(
            &store,
            &failed.id,
            JobKind::ArtifactHydrate,
            1_000,
            "node-b",
        )
        .await;
        assert!(store
            .settle_job(SettleJob {
                token,
                settlement: JobSettlement::Fail {
                    error_code: "transcode_copy_unavailable".into(),
                },
                now_ms: 1_001,
            })
            .await
            .expect("fail"));
        let retry = hydrate(1_010);
        store.enqueue_job(retry.clone()).await.expect("retry");
        store
            .cancel_job(CancelJob {
                job_id: retry.id,
                now_ms: 1_011,
            })
            .await
            .expect("cancel the retry");
        for (fenced, expected) in [(false, 1), (true, 0)] {
            if fenced {
                store
                    .put_setting("internal.cluster_job_owner_removed.node-b", "1")
                    .await
                    .expect("fence");
            }
            let counted = store
                .job_overview(10_000, None)
                .await
                .expect("overview")
                .causes
                .into_iter()
                .filter(|cause| cause.kind == "artifact_hydrate")
                .map(|cause| cause.count)
                .sum::<i64>();
            let listed = store
                .list_job_rows(JobListQuery {
                    kind: Some(JobKind::ArtifactHydrate),
                    state: Some(JobListState::Failed),
                    without_superseded: true,
                    limit: 10,
                    now_ms: 10_000,
                    ..JobListQuery::default()
                })
                .await
                .expect("list")
                .total;
            assert_eq!(
                (counted, listed),
                (expected, expected),
                "{backend}: fenced {fenced}"
            );
        }
        let outcome = store
            .retry_background_job(
                &failed.id,
                &uuid::Uuid::new_v4().to_string(),
                admin,
                1_020,
                None,
            )
            .await
            .expect("retry");
        assert!(
            matches!(outcome, Some(EnqueueOutcome::DomainTerminal)),
            "{backend}: {outcome:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_candidates_rotate_scopes_and_offer_lower_work_after_eight_completions() {
    for_each_backend(|store, backend| async move {
        let request = |index: usize, priority: u8, scope: &str| EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::LibraryScan {
                library_id: 1,
                generation: format!("generation:{index}"),
            },
            dedupe_key: format!("fairness:{index}"),
            priority,
            not_before_ms: 1000,
            now_ms: 1000,
            request: JobRequest {
                scope: scope.into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "a".repeat(64),
                consumer_kind: "scan".into(),
                consumer_ref: "library:1".into(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        };
        let high_old_scope = request(0, 2, "user:1");
        let high_new_scope = request(1, 2, "user:2");
        let low = request(2, 0, "user:3");
        for item in [&high_old_scope, &high_new_scope, &low] {
            store.enqueue_job(item.clone()).await.expect("candidate");
        }
        for index in 0..8 {
            let completed = request(index + 3, 2, "user:1");
            store
                .enqueue_job(completed.clone())
                .await
                .expect("history enqueue");
            let now = 2000 + index as i64 * 10;
            let ClaimOutcome::Claimed { job } = store
                .claim_job(ClaimJob {
                    job_id: completed.id,
                    expected_revision: 0,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::LibraryScan,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                })
                .await
                .expect("history claim")
            else {
                panic!("{backend}: history claim");
            };
            store
                .settle_job(SettleJob {
                    token: job.token.expect("token"),
                    settlement: JobSettlement::Fail {
                        error_code: "unsupported".into(),
                    },
                    now_ms: now + 1,
                })
                .await
                .expect("terminal completion");
            if index == 6 {
                let candidates = store
                    .job_candidates(CandidateQuery {
                        node_id: "node-a".into(),
                        kinds: vec![JobKind::LibraryScan],
                        after: None,
                        now_ms: 2070,
                        limit: 100,
                        admissible_only: false,
                    })
                    .await
                    .expect("seven completions");
                assert_eq!(
                    candidates.jobs[0].id, high_new_scope.id,
                    "{backend}: rotate the previously unserved user first within priority"
                );
                assert_eq!(candidates.jobs[1].id, high_old_scope.id);
                assert_eq!(candidates.jobs[2].id, low.id);
            }
        }
        let viewer = request(20, 3, "user:4");
        store.enqueue_job(viewer.clone()).await.expect("viewer");
        let mut cursor = None;
        let mut order = Vec::new();
        loop {
            let page = store
                .job_candidates(CandidateQuery {
                    node_id: "node-a".into(),
                    kinds: vec![JobKind::LibraryScan],
                    after: cursor,
                    now_ms: 3000,
                    limit: 1,
                    admissible_only: false,
                })
                .await
                .expect("paged fair candidates");
            order.extend(page.jobs.into_iter().map(|job| job.id));
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(
            order,
            vec![viewer.id, low.id, high_new_scope.id, high_old_scope.id],
            "{backend}: priority 3 stays first; stable cursor preserves the lower-class turn"
        );
    })
    .await;
}

fn preparation_request(file: &plurx_core::domain::MediaFile, id: &str, now_ms: i64) -> EnqueueJob {
    plurx_core::store::background_jobs_pretranscode::enqueue_request(
        &plurx_core::domain::NewPretranscodeJob {
            id: id.into(),
            dedupe_key: "a".repeat(64),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            target_height: 720,
            policy_generation: "policy:1".into(),
            requirements_json: serde_json::to_string(&PretranscodeRequirements {
                version: 1,
                decoder: "h264".into(),
                acceptable_encoder_families: vec!["software".into()],
                output_contract: "hls-v1".into(),
                tone_map: false,
                output_grade: "sdr".into(),
                scratch_bytes: 1024,
            })
            .expect("requirements"),
            reason: "recent".into(),
            priority: 0,
            not_before_ms: now_ms,
            created_at_ms: now_ms,
        },
    )
    .expect("request")
}

#[tokio::test]
async fn background_evicted_transcode_gets_one_new_interest_without_resetting_failures() {
    for_each_backend(|store, backend| async move {
        use plurx_core::cluster::coordination::LeaseClaim;
        let unix_ms = || -> Result<i64, std::time::SystemTimeError> {
            Ok(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis() as i64)
        };
        let (_, file_id) = seed_file(&store, "background-eviction").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let now = unix_ms().expect("clock");
        let LeaseClaim::Acquired(mut lease) = store
            .acquire_lease("candidate:eviction", "node-a", now, now + 90_000)
            .await
            .expect("producer lease")
        else {
            panic!("{backend}: lease");
        };
        let input = preparation_request(&file, &uuid::Uuid::new_v4().to_string(), now);
        let successor = lease.publication_successor().expect("successor");
        assert!(matches!(
            store
                .enqueue_job_fenced(input.clone(), lease, successor.clone())
                .await
                .expect("admission"),
            EnqueueOutcome::Accepted { .. }
        ));
        lease = successor;
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: input.id.clone(),
                expected_revision: 0,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::TranscodePrepare,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            })
            .await
            .expect("claim")
        else {
            panic!("{backend}: claim");
        };
        let published = store
            .publish_transcode_job(PublishTranscodeJob {
                token: job.token.expect("token"),
                output: TranscodeJobOutput {
                    recipe_hash: "b".repeat(64),
                    recipe_version: 1,
                    relative_dir: "first".into(),
                    bytes: 100,
                    expected_previous_bytes: None,
                    manifest_digest: "d".repeat(64),
                },
                now_ms: now + 1,
            })
            .await
            .expect("publish");
        assert!(matches!(published, JobPublishOutcome::Published { .. }));
        let mut next = input.clone();
        next.id = uuid::Uuid::new_v4().to_string();
        let successor = lease.publication_successor().expect("successor");
        assert!(matches!(
            store
                .enqueue_job_fenced(next.clone(), lease, successor.clone())
                .await
                .expect("cached"),
            EnqueueOutcome::Existing { .. }
        ));
        lease = successor;
        store
            .forget_cache_entry(&"b".repeat(64), "node-a", "local")
            .await
            .expect("evict");
        let successor = lease.publication_successor().expect("successor");
        let outcome = store
            .enqueue_job_fenced(next, lease, successor.clone())
            .await
            .expect("repair demand");
        let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
            panic!("{backend}: expected repair {outcome:?}");
        };
        lease = successor;
        assert_ne!(job_id, input.id);
        let interests = store
            .job_waiters(WaiterQuery {
                job_id: job_id.clone(),
                after: None,
                limit: 100,
            })
            .await
            .expect("repair interest");
        assert_eq!(interests.waiters.len(), 1);
        assert_eq!(interests.waiters[0].consumer_kind, "transcode_cache_repair");
        assert_eq!(interests.waiters[0].consumer_ref, input.id);
        // Failed or cancelled repair remains terminal across ordinary ticks.
        store
            .cancel_job(CancelJob {
                job_id: job_id.clone(),
                now_ms: unix_ms().expect("clock"),
            })
            .await
            .expect("cancel repair");
        for _ in 0..2 {
            let mut repeated = input.clone();
            repeated.id = uuid::Uuid::new_v4().to_string();
            let successor = lease.publication_successor().expect("successor");
            assert!(matches!(
                store
                    .enqueue_job_fenced(repeated, lease, successor.clone())
                    .await
                    .expect("repeat tick"),
                EnqueueOutcome::Existing { .. }
            ));
            lease = successor;
        }
        assert_eq!(
            store
                .list_jobs(JobQuery {
                    node_id: None,
                    state: None,
                    kind: Some(JobKind::TranscodePrepare),
                    after_id: None,
                    limit: 100
                })
                .await
                .expect("jobs")
                .jobs
                .len(),
            2
        );
        assert_eq!(
            store
                .background_job(&input.id)
                .await
                .expect("original")
                .expect("original")
                .state,
            JobState::Succeeded
        );
    })
    .await;
}

#[tokio::test]
async fn background_offline_join_preserves_recipe_authority_and_independent_interests() {
    for_each_backend(|store, backend| async move {
        let (user_id, file_id) = seed_file(&store, "background-offline-join").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64;
        let input = preparation_request(&file, &uuid::Uuid::new_v4().to_string(), now);
        store.enqueue_job(input.clone()).await.expect("speculation");
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: input.id.clone(),
                expected_revision: 0,
                node_id: "offline-node".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::TranscodePrepare,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            })
            .await
            .expect("claim")
        else {
            panic!("{backend}: claim");
        };
        let token = job.token.expect("token");
        let recipe = "b".repeat(64);
        assert!(store
            .bind_transcode_job_recipe(token.clone(), &recipe, now + 1)
            .await
            .expect("bind"));
        let mut stale = token.clone();
        stale.revision += 1;
        assert!(!store
            .bind_transcode_job_recipe(stale, &recipe, now + 1)
            .await
            .expect("stale binding"));
        let mut packages = Vec::new();
        for ordinal in 0..2 {
            let mut request = super::offline_request(
                &format!("joined-{ordinal}"),
                &format!("joined-request-{ordinal}"),
                user_id,
                file_id,
            );
            request.expires_at = now / 1000 + 3600;
            store
                .create_offline_package(&request, 10, 100_000, 100_000)
                .await
                .expect("quota admission");
            let package = store
                .claim_next_offline_package("offline-node")
                .await
                .expect("claim package")
                .expect("package");
            assert!(store
                .set_offline_package_recipe(
                    &package.id,
                    &package.node_id,
                    package.claim_generation,
                    &recipe
                )
                .await
                .expect("package recipe"));
            let join = JoinOfflineJob {
                package_id: package.id.clone(),
                node_id: package.node_id.clone(),
                claim_generation: package.claim_generation,
                recipe_hash: recipe.clone(),
                now_ms: now + 2,
            };
            for mismatch in 0..3 {
                let mut changed = join.clone();
                match mismatch {
                    0 => changed.recipe_hash = "c".repeat(64),
                    1 => changed.node_id = "other-node".into(),
                    _ => changed.claim_generation += 1,
                }
                assert!(
                    store
                        .join_offline_job(changed)
                        .await
                        .expect("mismatch")
                        .is_none(),
                    "{backend}"
                );
            }
            for _ in 0..2 {
                let outcome = store
                    .join_offline_job(join.clone())
                    .await
                    .expect("join")
                    .expect("match");
                match outcome {
                    EnqueueOutcome::Accepted { job_id, .. }
                    | EnqueueOutcome::Existing {
                        job_id,
                        cancelled: false,
                        ..
                    } => assert_eq!(job_id, input.id),
                    other => panic!("{backend}: {other:?}"),
                }
            }
            packages.push(package);
        }
        let promoted = store
            .background_job(&input.id)
            .await
            .expect("job")
            .expect("job");
        assert_eq!(promoted.priority, 2);
        assert_eq!(promoted.token.expect("unchanged authority"), token);
        assert!(!store
            .bind_transcode_job_recipe(token.clone(), &"c".repeat(64), now + 3)
            .await
            .expect("cannot replace joined recipe"));
        assert!(matches!(
            store
                .publish_transcode_job(PublishTranscodeJob {
                    token: token.clone(),
                    output: TranscodeJobOutput {
                        recipe_hash: "c".repeat(64),
                        recipe_version: 1,
                        relative_dir: "wrong-recipe".into(),
                        bytes: 100,
                        expected_previous_bytes: None,
                        manifest_digest: "d".repeat(64)
                    },
                    now_ms: now + 3,
                })
                .await
                .expect("wrong output"),
            JobPublishOutcome::LostOwnership
        ));
        assert!(store
            .settle_job(SettleJob {
                token,
                settlement: JobSettlement::Yield {
                    error_code: None,
                    checkpoint: Some(
                        serde_json::json!({"effective_recipe_hash": "c".repeat(64), "part": 2})
                    ),
                    not_before_ms: now + 4
                },
                now_ms: now + 4
            })
            .await
            .expect("yield"));
        let yielded = store
            .background_job(&input.id)
            .await
            .expect("job")
            .expect("job");
        assert_eq!(
            yielded.checkpoint.as_ref().expect("binding")["effective_recipe_hash"],
            recipe
        );
        let remote = || CandidateQuery {
            node_id: "other-node".into(),
            kinds: vec![JobKind::TranscodePrepare],
            after: None,
            now_ms: now + 5,
            limit: 10,
            admissible_only: false,
        };
        assert!(store
            .job_candidates(remote())
            .await
            .expect("affinity")
            .jobs
            .is_empty());
        for (ordinal, package) in packages.iter().enumerate() {
            assert!(store
                .delete_offline_package(&package.id, user_id)
                .await
                .expect("delete own package"));
            let job = store
                .background_job(&input.id)
                .await
                .expect("job")
                .expect("job");
            assert_eq!(
                job.state,
                JobState::Queued,
                "{backend}: automatic interest survives"
            );
            assert_eq!(job.priority, if ordinal == 0 { 2 } else { 0 });
            assert_eq!(
                store
                    .job_candidates(remote())
                    .await
                    .expect("remaining affinity")
                    .jobs
                    .len(),
                ordinal
            );
        }
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: input.id,
                after: None,
                limit: 10,
            })
            .await
            .expect("interests");
        assert_eq!(
            waiters
                .waiters
                .iter()
                .filter(|waiter| waiter.state == "pending")
                .count(),
            1
        );
        assert_eq!(
            waiters
                .waiters
                .iter()
                .filter(|waiter| waiter.consumer_kind == "offline_preparation"
                    && waiter.state == "cancelled")
                .count(),
            2
        );
    })
    .await;
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_jobs_v70_backup_import_seals_legacy_work() {
    use plurx_core::store::ClusterFragmentIndexStore;
    use sha2::{Digest, Sha256};
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store = open_contract_hiqlite_store(&cluster).await;
    store
        .validation_reset_contract_state()
        .await
        .expect("fresh target");
    let source = tempfile::tempdir().expect("source");
    let path = populated_current_import_fixture(source.path());
    {
        let connection = rusqlite::Connection::open(&path).expect("fixture");
        let objects = connection.prepare("SELECT type, name FROM sqlite_master WHERE name LIKE 'background_%' AND type IN ('trigger','table') ORDER BY CASE type WHEN 'trigger' THEN 0 ELSE 1 END")
            .expect("queue objects").query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            .expect("objects").collect::<Result<Vec<_>, _>>().expect("names");
        for (kind, name) in objects {
            connection
                .execute_batch(&format!("DROP {} \"{}\"", kind, name.replace('"', "\"\"")))
                .expect("remove v71 shape");
        }
        connection.execute("INSERT INTO pretranscode_jobs
            (id, dedupe_key, file_id, source_size, source_mtime, target_height, policy_generation,
             requirements_json, reason, priority, state, not_before_ms, created_at_ms, updated_at_ms)
            SELECT ?1, 'v70-backup', id, size, mtime, 720, 'policy:1', ?2, 'recent', 0, 'queued', 0, 1, 1
            FROM files ORDER BY id LIMIT 1",
            rusqlite::params![uuid::Uuid::new_v4().to_string(), serde_json::json!({"version":1,"decoder":"h264",
                "acceptable_encoder_families":["software"],"output_contract":"hls-v1","tone_map":false,
                "output_grade":"sdr","scratch_bytes":1024}).to_string()]).expect("accepted legacy work");
        connection.execute("INSERT INTO analysis_requests
            (request_id, file_id, source_size, source_mtime, component, pipeline_version, force_rebuild, target_node_id,
             state, owner_node_id, lease_expires_ms, fence, attempts, not_before_ms, created_at_ms, updated_at_ms)
            SELECT 'legacy-running-subtitle', id, size, mtime, 'subtitle_source', 'subtitle-source-v1', 0, '',
             'running', 'dead-owner', 999999, 7, 2, 0, 1, 1 FROM files ORDER BY id LIMIT 1", [])
            .expect("legacy running subtitle");
        connection
            .pragma_update(None, "user_version", 70)
            .expect("v70 marker");
    }
    // Read the old binary's prepared snapshot directly: opening through the
    // current SQLite store would migrate it and conceal the import boundary.
    let digest = hex::encode(Sha256::digest(
        std::fs::read(&path).expect("snapshot bytes"),
    ));
    let report = store
        .import_sqlite_backup(&path, &digest, 70)
        .await
        .expect("v70 import");
    assert_eq!(report.source_schema_version, 70);
    let recovered = store
        .analysis_request("legacy-running-subtitle")
        .await
        .expect("cutover")
        .expect("legacy subtitle");
    assert_eq!(recovered.state, "queued");
    assert!(recovered.owner_node_id.is_empty());
    assert_eq!(recovered.fence, 8);
    assert_eq!(recovered.attempts, 2);

    assert!(report
        .tables
        .iter()
        .filter(|table| table.table.starts_with("background_"))
        .all(|table| table.row_count == 0));
    let migration = store
        .job_migration_status()
        .await
        .expect("finite legacy seal");
    assert!(migration.accepted > 0);
    assert_eq!(migration.accepted, migration.awaiting_import);
    assert!(store
        .import_legacy_jobs(1000)
        .await
        .expect("materialize imported work"));
    assert!(
        store
            .job_migration_status()
            .await
            .expect("progress")
            .materialized
            > 0
    );
    let admitted = store
        .enqueue_subtitle_job(recovered, 1000)
        .await
        .expect("recovered admission");
    let EnqueueOutcome::Accepted { job_id, .. } = admitted else {
        panic!("legacy subtitle must be admitted: {admitted:?}");
    };
    assert_eq!(
        store
            .background_job(&job_id)
            .await
            .expect("common job")
            .expect("job")
            .failed_attempts,
        2
    );
}

#[tokio::test]
async fn background_library_publication_requires_both_live_owners() {
    use super::{acquired, publication_successor};
    for_each_backend(|store, backend| async move {
        // Every scenario claims on one node and each earlier scenario's lease
        // still charges its 60 s grace; this contract is about publication
        // ownership, not source capacity.
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "16")
            .await
            .expect("source readers per root");
        for scenario in ["live", "cancelled", "expired", "taken_over", "roots_changed"] {
            let (_, file_id) = seed_file(&store, &format!("dual-owner-{scenario}")).await;
            let file = store
                .get_file(file_id)
                .await
                .expect("file read")
                .expect("file");
            let library_id = store
                .get_item(file.item_id)
                .await
                .expect("item read")
                .expect("item")
                .library_id;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_millis() as i64;
            let claim_time = if scenario == "expired" {
                now - 31_000
            } else {
                now
            };
            if scenario == "roots_changed" {
                let library = store.get_library(library_id).await.expect("library").expect("library");
                assert!(set_storage_domains(store.as_ref(), vec![plurx_core::store::background_jobs_resources::StorageDomainMapping {
                    library_id, root_path: library.paths[0].to_string_lossy().into_owned(), domain_id: "old-nas".into(),
                }], now).await.expect("map original storage"));
            }
            let id = uuid::Uuid::new_v4().to_string();
            let admitted = store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: JobPayload::LibraryScan {
                        library_id,
                        generation: "full-v1".into(),
                    },
                    dedupe_key: format!("scan:{library_id}"),
                    priority: 2,
                    not_before_ms: claim_time,
                    now_ms: claim_time,
                    request: JobRequest {
                        scope: "binding-fixture".into(),
                        request_id: id.clone(),
                        request_digest: "a".repeat(64),
                        consumer_kind: "library_scan".into(),
                        consumer_ref: library_id.to_string(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("admission");
            assert!(
                matches!(admitted, EnqueueOutcome::Accepted { .. }),
                "{backend}"
            );
            let ClaimOutcome::Claimed { job } = store
                .claim_job(ClaimJob {
                    job_id: id.clone(),
                    expected_revision: 0,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::LibraryScan,
                    payload_version: 1,
                    now_ms: claim_time,
                    dispatched_at_ms: claim_time,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: claim refused");
            };
            let token = job.token.expect("token");
            let lease = acquired(
                store
                    .acquire_lease(
                        &format!("scan:library:{library_id}"),
                        "node-a",
                        now,
                        now + 90_000,
                    )
                    .await
                    .expect("domain lease"),
                backend,
            );
            let binding = BindLibraryJob {
                token: token.clone(),
                lease: lease.clone(),
                now_ms: claim_time,
            };
            assert!(
                store.bind_library_job(binding.clone()).await.expect("bind"),
                "{backend}"
            );
            assert!(
                store
                    .bind_library_job(binding)
                    .await
                    .expect("binding replay"),
                "{backend}"
            );
            if scenario == "cancelled" {
                store
                    .cancel_job(CancelJob {
                        job_id: id.clone(),
                        now_ms: now + 1,
                    })
                    .await
                    .expect("cancel");
            } else if scenario == "taken_over" {
                let takeover = store
                    .claim_job(ClaimJob {
                        job_id: id.clone(),
                        expected_revision: token.revision,
                        node_id: "node-b".into(),
                        boot_id: uuid::Uuid::new_v4().to_string(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: JobKind::LibraryScan,
                        payload_version: 1,
                        now_ms: token.lease_expires_ms + 1,
                        dispatched_at_ms: token.lease_expires_ms + 1,
                    })
                    .await
                    .expect("takeover");
                assert!(
                    matches!(takeover, ClaimOutcome::Claimed { .. }),
                    "{backend}"
                );
            }
            if scenario == "roots_changed" {
                let library = store.get_library(library_id).await.expect("library").expect("library");
                store.update_library(library_id, &plurx_core::domain::NewLibrary {
                    name: library.name, kind: library.kind, paths: vec![std::path::PathBuf::from("/new-unmapped-storage")], anime: library.anime,
                }).await.expect("change library root");
                let renewed = store.renew_jobs(RenewJobs { tokens: vec![token.clone()], now_ms: now }).await.expect("renewal verdict");
                assert!(matches!(renewed.as_slice(), [RenewOutcome::LostOwnership { .. }]), "{backend}: old slots cannot renew new storage work");
                assert!(matches!(store.resolve_claim(ResolveClaim { job_id: id.clone(), node_id: token.node_id.clone(),
                    boot_id: token.boot_id.clone(), claim_id: token.claim_id.clone(), fence: Some(token.fence),
                    dispatched_at_ms: now, now_ms: now }).await.expect("reconcile refusal"), ClaimResolution::LostOwnership),
                    "{backend}: acknowledgement recovery cannot restore invalid resource ownership");

            }
            let allowance = store.update_provider_budget(plurx_core::store::background_jobs_provider::ProviderBudgetRequest {
                provider: plurx_core::metadata::Provider::Tmdb,
                lease: lease.clone(), now_ms: now,
                action: plurx_core::store::background_jobs_provider::ProviderBudgetAction::Observe { cooldown_ms: 0, interval_ms: None },
            }).await.expect("joint provider authority");
            assert_eq!(allowance, if scenario == "live" {
                plurx_core::store::background_jobs_provider::ProviderBudgetOutcome::Observed
            } else {
                plurx_core::store::background_jobs_provider::ProviderBudgetOutcome::LostAuthority
            }, "{backend}: {scenario}: provider authority follows both owners");
            let replacement = publication_successor(&lease);
            let result = store
                .put_setting_fenced(
                    &format!("dual-owner:{scenario}"),
                    "published",
                    &lease,
                    &replacement,
                )
                .await;
            if scenario == "live" {
                result.expect("both owners live");
                // A domain publication advances its revision independently of
                // queue renewal. The stable binding must still authorize it.
                store
                    .put_setting_fenced(
                        &format!("dual-owner:{scenario}"),
                        "second",
                        &replacement,
                        &publication_successor(&replacement),
                    )
                    .await
                    .expect("domain revision advanced");
                store
                    .cancel_job(CancelJob {
                        job_id: id.clone(),
                        now_ms: now + 1,
                    })
                    .await
                    .expect("cleanup");
            } else {
                assert!(
                    matches!(
                        result,
                        Err(plurx_core::error::StoreError::FenceRejected { .. })
                    ),
                    "{backend}: {scenario}: {result:?}"
                );
                assert!(
                    store
                        .get_setting(&format!("dual-owner:{scenario}"))
                        .await
                        .expect("read")
                        .is_none(),
                    "{backend}"
                );
            }
            // Release expired reservations between scenarios without rewriting
            // or removing the binding: retirement must not restore authority.
            store.cancel_job(CancelJob { job_id: id, now_ms: now + 120_000 }).await.expect("retire scenario owner");
            store.maintain_jobs(now + 120_000).await.expect("upkeep");
        }
    })
    .await;
}

fn scan_report(
    added: usize,
    updated: usize,
    unchanged: usize,
    removed: usize,
) -> plurx_core::scan::ScanReport {
    let mut report = plurx_core::scan::ScanReport::default();
    (
        report.added,
        report.updated,
        report.unchanged,
        report.removed_files,
    ) = (added, updated, unchanged, removed);
    report
}

#[tokio::test]
async fn background_library_intents_preserve_hints_and_do_not_settle_late_arrivals() {
    use super::acquired;
    use plurx_core::store::background_jobs_library::{
        LibraryIdHints, LibraryWorkInput, LibraryWorkResult,
    };
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "durable-library-intents").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let library_id = store.get_item(file.item_id).await.expect("item").expect("item").library_id;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis() as i64;
        let input = NewLibraryWork {
            request_id: "scan-request-one".into(), library_id, now_ms: now,
            input: LibraryWorkInput::Targeted {
                path: file.path.clone(), ids: Some(LibraryIdHints { tmdb: Some(123), ..Default::default() }),
                book: None, correlation_id: Some("caller-one".into()), source: Some("integration".into()),
            },
        };
        let EnqueueOutcome::Accepted { job_id, .. } = store.enqueue_library_work(input.clone()).await.expect("enqueue")
            else { panic!("{backend}: first admission refused"); };
        assert!(matches!(store.enqueue_library_work(input.clone()).await.expect("replay"), EnqueueOutcome::Existing { .. }), "{backend}");
        let mut different = input.clone();
        different.input = LibraryWorkInput::Targeted { path: file.path.clone(),
            ids: Some(LibraryIdHints { tmdb: Some(456), ..Default::default() }), book: None,
            correlation_id: Some("caller-two".into()), source: Some("integration".into()) };
        assert!(matches!(store.enqueue_library_work(different.clone()).await.expect("identity conflict"), EnqueueOutcome::Conflict), "{backend}");
        different.request_id = "scan-request-two".into();
        let ClaimOutcome::Claimed { job } = store.claim_job(ClaimJob {
            job_id: job_id.clone(), expected_revision: 0, node_id: "node-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(), claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::LibraryScan, payload_version: 1, now_ms: now, dispatched_at_ms: now,
        }).await.expect("claim") else { panic!("{backend}: claim refused"); };
        let token = job.token.expect("token");
        let lease = acquired(store.acquire_lease(&format!("scan:library:{library_id}"), "node-a", now, now + 90_000)
            .await.expect("domain lease"), backend);
        assert!(store.bind_library_job(BindLibraryJob { token: token.clone(), lease: lease.clone(), now_ms: now })
            .await.expect("bind"), "{backend}");
        // Arrives after the worker took its first snapshot, with a distinct
        // hint for the same path. It joins the computation but owes its own work.
        assert!(matches!(store.enqueue_library_work(different).await.expect("late join"),
            EnqueueOutcome::Accepted { job_id: joined, .. } if joined == job_id), "{backend}");
        let mut shared = input.clone();
        shared.request_id = "scan-request-shared".into();
        assert!(matches!(store.enqueue_library_work(shared.clone()).await.expect("shared join"),
            EnqueueOutcome::Accepted { job_id: joined, .. } if joined == job_id), "{backend}");
        let completion = CompleteLibraryWork { token: token.clone(), lease: lease.clone(),
            request_id: input.request_id.clone(), now_ms: now + 1,
            result: LibraryWorkResult::Completed { scan: plurx_core::scan::TargetedScan {
                report: scan_report(3, 1, 2114, 0),
                items: vec![] } },
        };
        assert!(store.complete_library_work(completion.clone()).await.expect("first completion"), "{backend}");
        assert!(!store.complete_library_work(completion.clone()).await.expect("completion replay"), "{backend}");
        // One scan answered both requests, so its counts must not double.
        let copy = CompleteLibraryWork { request_id: shared.request_id, ..completion.clone() };
        assert!(store.complete_library_work(copy).await.expect("shared completion"), "{backend}");
        assert_eq!(store.background_job(&job_id).await.expect("job").expect("job").state, JobState::Running, "{backend}");
        let pending = store.library_work_requests(LibraryWorkQuery {
            job_id: Some(job_id.clone()), pending_only: true, limit: 256, ..Default::default()
        }).await.expect("pending");
        assert_eq!(pending.len(), 1, "{backend}");
        assert_eq!(pending[0].request_id, "scan-request-two", "{backend}");
        assert!(matches!(&pending[0].input, LibraryWorkInput::Targeted { ids: Some(ids), .. } if ids.tmdb == Some(456)), "{backend}");
        assert!(store.job_overview(now + 1, None).await.expect("running overview").attempts.iter().all(|row| row.scan.is_none()),
            "{backend}: nothing is summed before the job succeeds");
        // The late request was scanned again and found one more file. What the
        // first pass added is unchanged now, not a second set of files.
        let mut second = CompleteLibraryWork { request_id: "scan-request-two".into(), ..completion };
        second.now_ms = now + 2;
        second.result = LibraryWorkResult::Completed { scan: plurx_core::scan::TargetedScan {
            report: scan_report(1, 0, 2116, 2), items: vec![] } };
        assert!(store.complete_library_work(second).await.expect("second completion"), "{backend}");
        assert_eq!(store.background_job(&job_id).await.expect("job").expect("job").state, JobState::Succeeded, "{backend}");
        let summary = summarize_activity(&store.job_overview(now + 3, None).await.expect("overview"));
        assert_eq!(summary.finished.iter().find(|row| row.kind == "library_scan").and_then(|row| row.scan),
            Some(ScanTotals { jobs: 1, added: 4, updated: 1, unchanged: 2116, removed: 2 }), "{backend}");
        let results = store.library_work_requests(LibraryWorkQuery { job_id: Some(job_id), limit: 256, ..Default::default() })
            .await.expect("durable results");
        assert_eq!(results.len(), 3, "{backend}");
        assert!(results.iter().all(|row| row.state == "succeeded" && row.result.is_some()), "{backend}");
    }).await;
}

/// Every node offers the same finished recording. Offers join the pending
/// request, a finished one answers for its interval, and a later one runs.
#[tokio::test]
async fn background_library_offers_from_every_node_run_once_per_interval() {
    use super::acquired;
    use plurx_core::store::background_jobs_library::{LibraryWorkInput, LibraryWorkResult};
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "library-offers").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let library_id = store.get_item(file.item_id).await.expect("item").expect("item").library_id;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_millis() as i64;
        let offer = |now_ms| NewLibraryWork {
            request_id: uuid::Uuid::new_v4().to_string(), library_id, now_ms,
            input: LibraryWorkInput::Targeted { path: file.path.clone(), ids: None, book: None,
                correlation_id: None, source: Some("dvr".into()) },
        };
        let interval = 60_000;
        let (one, two) = tokio::join!(
            store.offer_library_work(offer(now), interval),
            store.offer_library_work(offer(now), interval)
        );
        let (one, two) = (one.expect("first node"), two.expect("second node"));
        let ((EnqueueOutcome::Accepted { job_id, .. }, EnqueueOutcome::Existing { job_id: joined, .. })
            | (EnqueueOutcome::Existing { job_id: joined, .. }, EnqueueOutcome::Accepted { job_id, .. })) = (one, two)
            else { panic!("{backend}: exactly one node's offer is admitted") };
        assert_eq!(job_id, joined, "{backend}");
        // Still pending past the interval: no second request piles up.
        assert!(matches!(store.offer_library_work(offer(now + 2 * interval), interval).await.expect("later sweep"),
            EnqueueOutcome::Existing { job_id: id, .. } if id == job_id), "{backend}");
        // Someone asking for the same path outside the sweep keeps an
        // identity of their own.
        let mut asked = offer(now);
        asked.request_id = "asked-by-caller".into();
        assert!(matches!(store.enqueue_library_work(asked).await.expect("caller"),
            EnqueueOutcome::Accepted { job_id: id, .. } if id == job_id), "{backend}");

        let ClaimOutcome::Claimed { job } = store.claim_job(ClaimJob {
            job_id: job_id.clone(), expected_revision: 0, node_id: "node-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(), claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::LibraryScan, payload_version: 1, now_ms: now, dispatched_at_ms: now,
        }).await.expect("claim") else { panic!("{backend}: claim refused") };
        let token = job.token.expect("token");
        let lease = acquired(store.acquire_lease(&format!("scan:library:{library_id}"), "node-a", now, now + 90_000)
            .await.expect("domain lease"), backend);
        assert!(store.bind_library_job(BindLibraryJob { token: token.clone(), lease: lease.clone(), now_ms: now })
            .await.expect("bind"), "{backend}");
        let pending = store.library_work_requests(LibraryWorkQuery {
            job_id: Some(job_id.clone()), pending_only: true, limit: 256, ..Default::default()
        }).await.expect("pending");
        assert_eq!(pending.len(), 2, "{backend}: one offer and the caller's request");
        for request in pending {
            assert!(store.complete_library_work(CompleteLibraryWork { token: token.clone(), lease: lease.clone(),
                request_id: request.request_id, now_ms: now + 1,
                result: LibraryWorkResult::Completed { scan: plurx_core::scan::TargetedScan {
                    report: scan_report(0, 0, 1, 0), items: vec![] } },
            }).await.expect("completion"), "{backend}");
        }
        assert_eq!(store.background_job(&job_id).await.expect("job").expect("job").state, JobState::Succeeded, "{backend}");

        // It finished without linking the row, so every node offers it again.
        // A clock far behind the receipt's is not held back by it.
        assert!(matches!(store.offer_library_work(offer(now + interval - 1), interval).await.expect("same interval"),
            EnqueueOutcome::Existing { job_id: id, cancelled: false, .. } if id == job_id), "{backend}");
        for at in [now - interval, now + interval] {
            let EnqueueOutcome::Accepted { job_id: id, .. } =
                store.offer_library_work(offer(at), interval).await.expect("outside the interval")
                else { panic!("{backend}: an offer at {at} must run") };
            assert_ne!(id, job_id, "{backend}");
            store.cancel_job(CancelJob { job_id: id, now_ms: at }).await.expect("cancel");
        }
    }).await;
}

#[tokio::test]
async fn background_library_accepted_intent_survives_database_reopen() {
    use plurx_core::store::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use plurx_core::store::{SqliteStore, Store};
    use std::sync::Arc;
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("durable-library.sqlite");
    let original: Arc<dyn Store> = Arc::new(SqliteStore::open(&path).expect("open"));
    let (_, file_id) = seed_file(&original, "library-restart").await;
    let file = original
        .get_file(file_id)
        .await
        .expect("file")
        .expect("file");
    let library_id = original
        .get_item(file.item_id)
        .await
        .expect("item")
        .expect("item")
        .library_id;
    let input = NewLibraryWork {
        request_id: "restart-request".into(),
        library_id,
        input: LibraryWorkInput::Full {
            refresh: true,
            trigger: LibraryTrigger::Manual,
        },
        now_ms: 1_000,
    };
    let EnqueueOutcome::Accepted { job_id, .. } = original
        .enqueue_library_work(input.clone())
        .await
        .expect("admission")
    else {
        panic!("admission refused");
    };
    drop(original);
    let reopened = SqliteStore::open(&path).expect("reopen");
    let rows = reopened
        .library_work_requests(LibraryWorkQuery {
            request_id: Some(input.request_id.clone()),
            limit: 1,
            ..Default::default()
        })
        .await
        .expect("persisted request");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].job_id, job_id);
    assert_eq!(rows[0].state, "pending");
    assert!(matches!(
        rows[0].input,
        LibraryWorkInput::Full { refresh: true, .. }
    ));
    assert!(matches!(
        reopened
            .enqueue_library_work(input)
            .await
            .expect("replay after restart"),
        EnqueueOutcome::Existing { .. }
    ));
}

#[tokio::test]
async fn background_storage_aliases_share_capacity_and_contention_is_atomic() {
    use plurx_core::store::background_jobs_resources::StorageDomainMapping;
    for_each_backend(|store, backend| async move {
        let mut files = Vec::new();
        let mut mappings = Vec::new();
        for (index, domain) in ["nas", "nas", "nas", "other"].into_iter().enumerate() {
            let prefix = format!("storage-domain-{index}");
            let (_, file_id) = seed_file(&store, &prefix).await;
            let file = store.get_file(file_id).await.expect("file").expect("file");
            let item = store
                .get_item(file.item_id)
                .await
                .expect("item")
                .expect("item");
            mappings.push(StorageDomainMapping {
                library_id: item.library_id,
                root_path: format!("/{prefix}"),
                domain_id: domain.into(),
            });
            files.push(file_id);
        }
        for domain in ["nas", "other"] {
            store
                .put_setting(
                    &format!(
                        "{}{}",
                        plurx_core::store::keys::JOB_DOMAIN_SOURCE_READERS_PREFIX,
                        domain,
                    ),
                    "1",
                )
                .await
                .expect("explicit storage-domain reader cap");
        }
        assert!(
            store
                .save_storage_domains(mappings.clone(), None, 1_000)
                .await
                .expect("save mappings").is_some(),
            "{backend}"
        );
        assert!(matches!(store.apply_pending_storage_domains(1_000).await.expect("apply mappings"),
            plurx_core::store::background_jobs_resources::StorageDomainApply::Applied { .. }), "{backend}");
        assert_eq!(
            store.storage_domains().await.expect("mappings"),
            mappings,
            "{backend}"
        );
        let mut claims = Vec::new();
        for (index, file_id) in files.into_iter().enumerate() {
            let id = uuid::Uuid::new_v4().to_string();
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: probe_fixture(&store, file_id).await,
                    dedupe_key: format!("storage-probe:{index}"),
                    priority: 1,
                    not_before_ms: 1_000,
                    now_ms: 1_000,
                    request: JobRequest {
                        scope: "storage-test".into(),
                        request_id: id.clone(),
                        request_digest: "b".repeat(64),
                        consumer_kind: "probe".into(),
                        consumer_ref: id.clone(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("enqueue");
            let claim = ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: format!("node-{index}"),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::MediaProbe,
                payload_version: 1,
                now_ms: 1_000,
                dispatched_at_ms: 1_000,
            };
            let outcome = store.claim_job(claim.clone()).await.expect("claim");
            assert_eq!(
                matches!(outcome, ClaimOutcome::Claimed { .. }),
                matches!(index, 0 | 3),
                "{backend}: alias {index}"
            );
            if index == 2 {
                assert!(
                    store.job_attempts(&id).await.expect("attempts").is_empty(),
                    "{backend}: contention must not create an attempt"
                );
            }
            claims.push(claim);
        }
        let revision = store.save_storage_domains(vec![], None, 1_001).await
            .expect("save while busy").expect("valid empty mapping");
        assert!(matches!(store.apply_pending_storage_domains(1_001).await.expect("deferred apply"),
            plurx_core::store::background_jobs_resources::StorageDomainApply::Waiting { revision: waiting_revision }
                if waiting_revision == revision), "{backend}: save must persist while readers are live");
        let pending = store.storage_domain_state(1_001).await.expect("pending state");
        assert_eq!(pending.pending.as_ref().map(|p| p.revision), Some(revision), "{backend}");
        assert!(!pending.applied.is_empty(), "{backend}: old mapping stays applied while waiting");
        let running = store.background_job(&claims[0].job_id).await.expect("read running job").expect("running job");
        let old_token = running.token.expect("running token");
        let renewal = store.renew_jobs(RenewJobs { tokens: vec![old_token.clone()], now_ms: 1_002 })
            .await.expect("renew under pending mapping");
        let RenewOutcome::Renewed { token } = renewal.into_iter().next().expect("renewal result") else {
            panic!("{backend}: running job must retain ownership while its root change waits");
        };
        assert!(matches!(store.resolve_claim(ResolveClaim {
            job_id: token.job_id.clone(), node_id: token.node_id.clone(), boot_id: token.boot_id.clone(),
            claim_id: token.claim_id.clone(), fence: Some(token.fence), dispatched_at_ms: 1_000, now_ms: 1_003,
        }).await.expect("claim acknowledgement across pending mapping"), ClaimResolution::Running { .. }),
            "{backend}: claim acknowledgement must retain ownership until apply");
        assert_eq!(
            store.storage_domains().await.expect("unchanged"),
            mappings,
            "{backend}"
        );
        let job = store
            .background_job(&claims[0].job_id)
            .await
            .expect("job")
            .expect("job");
        store
            .settle_job(SettleJob {
                token: job.token.expect("token"),
                now_ms: 1_002,
                settlement: JobSettlement::Yield {
                    error_code: None,
                    checkpoint: None,
                    not_before_ms: 5_000,
                },
            })
            .await
            .expect("yield");
        assert!(
            matches!(
                store
                    .claim_job(ClaimJob {
                        now_ms: 31_001,
                        dispatched_at_ms: 31_001,
                        ..claims[2].clone()
                    })
                    .await
                    .expect("freed alias slot"),
                ClaimOutcome::Claimed { .. }
            ),
            "{backend}"
        );
        // The last claim's lease expires at 61_001 and charges the domain for
        // the 60 s lease grace after that.
        assert!(matches!(store.apply_pending_storage_domains(121_002).await.expect("expired owners no longer block remap"),
            plurx_core::store::background_jobs_resources::StorageDomainApply::Applied { .. }), "{backend}");
        assert!(store.storage_domains().await.expect("cleared").is_empty());
    })
    .await;
}

#[tokio::test]
async fn storage_domain_apply_waits_only_for_disturbed_named_readers_and_uses_latest_save() {
    use plurx_core::store::background_jobs_resources::{
        ForegroundSourceOwner, ForegroundSourcePolicy, StorageDomainApply, StorageDomainMapping,
    };
    for_each_backend(|store, backend| async move {
        let (_, held_file_id) = seed_file(&store, "domain-held-reader").await;
        let held_file = store.get_file(held_file_id).await.expect("file").expect("held file");
        let held_library = store.get_item(held_file.item_id).await.expect("item").expect("item").library_id;
        let (_, other_file_id) = seed_file(&store, "domain-other-reader").await;
        let other_file = store.get_file(other_file_id).await.expect("file").expect("other file");
        let other_library = store.get_item(other_file.item_id).await.expect("item").expect("item").library_id;
        let held_root = store.get_library(held_library).await.expect("library").expect("held library").paths[0].display().to_string();
        let other_root = store.get_library(other_library).await.expect("library").expect("other library").paths[0].display().to_string();
        let mappings = vec![
            StorageDomainMapping { library_id: held_library, root_path: held_root.clone(), domain_id: "nas-a".into() },
            StorageDomainMapping { library_id: other_library, root_path: other_root.clone(), domain_id: "nas-b".into() },
        ];
        assert!(set_storage_domains(store.as_ref(), mappings.clone(), 1_000).await.expect("initial mappings"), "{backend}");
        let token = store.register_foreground_source(ForegroundSourceOwner {
            owner_id: uuid::Uuid::new_v4().to_string(), lifetime_id: "storage-domain-reader".into(),
            session_incarnation: uuid::Uuid::new_v4().to_string(), producer_attempt: "producer-1".into(),
            node_id: "node-a".into(), boot_id: uuid::Uuid::new_v4().to_string(), file_id: held_file_id,
            source_size: held_file.size, source_mtime: held_file.mtime, source_generation: "domain-source".into(),
            policy: ForegroundSourcePolicy::Rolling,
        }, 1_001, 20_000).await.expect("foreground registration").expect("registered reader");

        // Moving another root's domain does not disturb this holder and applies immediately.
        let unrelated = vec![
            mappings[0].clone(),
            StorageDomainMapping { library_id: other_library, root_path: other_root.clone(), domain_id: "nas-c".into() },
        ];
        assert!(set_storage_domains(store.as_ref(), unrelated, 1_002).await.expect("unrelated move"), "{backend}");

        // Moving the reader's own domain saves successfully but remains pending.
        let desired = vec![
            StorageDomainMapping { library_id: held_library, root_path: held_root.clone(), domain_id: "nas-d".into() },
            StorageDomainMapping { library_id: other_library, root_path: other_root.clone(), domain_id: "nas-c".into() },
        ];
        let first = store.save_storage_domains(desired, None, 1_003).await.expect("save disturbed move").expect("valid roots");
        assert!(matches!(store.apply_pending_storage_domains(1_003).await.expect("wait for reader"),
            StorageDomainApply::Waiting { revision } if revision == first), "{backend}");
        let state = store.storage_domain_state(1_003).await.expect("wait state");
        assert_eq!(state.waiting_total, 1, "{backend}");
        assert_eq!(state.waiting_on[0].reason, "old_domain_reader", "{backend}");
        assert!(state.applied.iter().any(|mapping| mapping.domain_id == "nas-a"), "{backend}: old mapping remains effective");

        // A later save supersedes the pending target; release allows that revision to apply.
        let latest = vec![
            StorageDomainMapping { library_id: held_library, root_path: held_root.clone(), domain_id: "nas-e".into() },
            StorageDomainMapping { library_id: other_library, root_path: other_root.clone(), domain_id: "nas-c".into() },
        ];
        let second = store.save_storage_domains(latest.clone(), None, 1_004).await.expect("newer save").expect("valid roots");
        assert_eq!(second, first + 1, "{backend}");
        assert!(store.release_foreground_source(token, 1_005).await.expect("release reader"), "{backend}");
        let (left, right) = tokio::join!(
            store.apply_pending_storage_domains(1_005),
            store.apply_pending_storage_domains(1_005),
        );
        let outcomes = [left.expect("first concurrent apply"), right.expect("second concurrent apply")];
        assert_eq!(outcomes.iter().filter(|outcome| matches!(outcome, StorageDomainApply::Applied { revision } if *revision == second)).count(), 1, "{backend}");
        assert_eq!(outcomes.iter().filter(|outcome| matches!(outcome, StorageDomainApply::NothingPending)).count(), 1, "{backend}");
        assert_eq!(store.storage_domains().await.expect("final mappings"), latest, "{backend}");

        // A stale root is an input error and must not replace the settled revision.
        let stale = vec![StorageDomainMapping { library_id: held_library, root_path: "/removed-root".into(), domain_id: "nas-z".into() }];
        assert_eq!(store.save_storage_domains(stale, None, 1_006).await.expect("stale root is nonfatal"), None, "{backend}");
        assert_eq!(store.storage_domains().await.expect("settled mappings"), latest, "{backend}");
    }).await;
}

#[tokio::test]
async fn storage_domain_bare_to_named_applies_while_a_foreground_reader_holds_bare_key() {
    use plurx_core::store::background_jobs_resources::{
        ForegroundSourceOwner, ForegroundSourcePolicy, StorageDomainMapping,
    };
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "bare-domain-reader").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let item = store.get_item(file.item_id).await.expect("item").expect("item");
        let library = store.get_library(item.library_id).await.expect("library").expect("library");
        let root = library.paths[0].display().to_string();
        // Keep the foreground owner outside the configured library root. Mapping
        // the different root leaves this file's generic source_io identity unchanged.
        let unrooted_file_id = store
            .upsert_file(
                file.item_id,
                "/unconfigured-originals/bare-reader.mkv",
                file.size,
                file.mtime,
                &Default::default(),
            )
            .await
            .expect("seed unmatched foreground source");
        let token = store.register_foreground_source(ForegroundSourceOwner {
            owner_id: uuid::Uuid::new_v4().to_string(), lifetime_id: "bare-reader".into(),
            session_incarnation: uuid::Uuid::new_v4().to_string(), producer_attempt: "producer-1".into(),
            node_id: "node-a".into(), boot_id: uuid::Uuid::new_v4().to_string(), file_id: unrooted_file_id,
            source_size: file.size, source_mtime: file.mtime, source_generation: "bare-source".into(),
            policy: ForegroundSourcePolicy::Rolling,
        }, 1_000, 20_000).await.expect("foreground registration").expect("reader");

        let revision = store.save_storage_domains(vec![StorageDomainMapping {
            library_id: library.id, root_path: root, domain_id: "nas-a".into(),
        }], None, 1_001).await.expect("save mapping beside bare reader").expect("valid root");
        assert!(matches!(store.apply_pending_storage_domains(1_001).await.expect("apply beside bare reader"),
            plurx_core::store::background_jobs_resources::StorageDomainApply::Applied { revision: applied } if applied == revision), "{backend}");
        assert_eq!(store.storage_domain_state(1_001).await.expect("state").waiting_total, 0, "{backend}: bare source_io remains a universal conflict");
        assert!(store.release_foreground_source(token, 1_002).await.expect("release reader"), "{backend}");
    }).await;
}

#[tokio::test]
async fn storage_domain_paused_job_and_its_holders_count_once() {
    use plurx_core::store::background_jobs_resources::{StorageDomainApply, StorageDomainMapping};
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "paused-domain-job").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let library_id = store
            .get_item(file.item_id)
            .await
            .expect("item")
            .expect("item")
            .library_id;
        let library = store
            .get_library(library_id)
            .await
            .expect("library")
            .expect("library");
        let root_path = library.paths[0].display().to_string();
        let initial = vec![StorageDomainMapping {
            library_id,
            root_path: root_path.clone(),
            domain_id: "nas-a".into(),
        }];
        assert!(
            set_storage_domains(store.as_ref(), initial, 1_000)
                .await
                .expect("initial mapping"),
            "{backend}"
        );
        let request = metadata_source_request(store.as_ref(), library_id, 1_001).await;
        let ClaimOutcome::Claimed { job } =
            store.claim_job(request).await.expect("claim affected job")
        else {
            panic!("{backend}: source job should claim");
        };
        let token = job.token.expect("job token");
        assert!(
            store
                .pause_background_source(token, 1_002)
                .await
                .expect("pause job"),
            "{backend}"
        );
        let revision = store
            .save_storage_domains(
                vec![StorageDomainMapping {
                    library_id,
                    root_path,
                    domain_id: "nas-b".into(),
                }],
                None,
                1_003,
            )
            .await
            .expect("save beside paused job")
            .expect("valid root");
        assert!(
            matches!(store.apply_pending_storage_domains(1_003).await.expect("wait for paused job"),
            StorageDomainApply::Waiting { revision: waiting } if waiting == revision),
            "{backend}"
        );
        let state = store
            .storage_domain_state(1_003)
            .await
            .expect("waiting state");
        assert_eq!(
            state.waiting_total, 1,
            "{backend}: job reservation, pause and job row share one work/fence"
        );
        assert!(
            state
                .waiting_on
                .iter()
                .any(|wait| wait.reason == "library_job"),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_provider_contention_does_not_reserve_independent_storage() {
    use plurx_core::store::background_jobs_library::{LibraryTrigger, LibraryWorkInput};
    use plurx_core::store::background_jobs_resources::StorageDomainMapping;
    for_each_backend(|store, backend| async move {
        let mut libraries = Vec::new();
        let mut files = Vec::new();
        let mut mappings = Vec::new();
        for index in 0..3 {
            let prefix = format!("provider-slot-{index}");
            let (_, file_id) = seed_file(&store, &prefix).await;
            let file = store.get_file(file_id).await.expect("file").expect("file");
            let library_id = store
                .get_item(file.item_id)
                .await
                .expect("item")
                .expect("item")
                .library_id;
            mappings.push(StorageDomainMapping {
                library_id,
                root_path: format!("/{prefix}"),
                domain_id: prefix,
            });
            libraries.push(library_id);
            files.push(file_id);
        }
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one maintenance reader per root");
        assert!(set_storage_domains(store.as_ref(), mappings, 1_000)
            .await
            .expect("map"));
        for (index, library_id) in libraries.into_iter().enumerate() {
            let request_id = format!("provider-work-{index}");
            let EnqueueOutcome::Accepted { job_id, .. } = store
                .enqueue_library_work(NewLibraryWork {
                    request_id,
                    library_id,
                    now_ms: 1_000,
                    input: LibraryWorkInput::Full {
                        refresh: true,
                        trigger: LibraryTrigger::Manual,
                    },
                })
                .await
                .expect("enqueue")
            else {
                panic!("{backend}: refused");
            };
            let result = store
                .claim_job(ClaimJob {
                    job_id,
                    expected_revision: 0,
                    node_id: format!("node-{index}"),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::MetadataRefresh,
                    payload_version: 1,
                    now_ms: 1_000,
                    dispatched_at_ms: 1_000,
                })
                .await
                .expect("claim");
            assert_eq!(
                matches!(result, ClaimOutcome::Claimed { .. }),
                index < 2,
                "{backend}"
            );
        }
        // The failed provider claim leaves the independent source unreserved.
        // One maintenance probe can claim it; the second physical slot stays
        // reserved for a viewer under the shared source-I/O policy.
        for index in 0..2 {
            let id = uuid::Uuid::new_v4().to_string();
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: probe_fixture(&store, files[2]).await,
                    dedupe_key: format!("provider-probe:{index}"),
                    priority: 1,
                    not_before_ms: 1_000,
                    now_ms: 1_000,
                    request: JobRequest {
                        scope: "provider-test".into(),
                        request_id: id.clone(),
                        request_digest: "d".repeat(64),
                        consumer_kind: "probe".into(),
                        consumer_ref: id.clone(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("probe enqueue");
            assert_eq!(
                matches!(
                    store
                        .claim_job(ClaimJob {
                            job_id: id,
                            expected_revision: 0,
                            node_id: format!("probe-{index}"),
                            boot_id: uuid::Uuid::new_v4().to_string(),
                            claim_id: uuid::Uuid::new_v4().to_string(),
                            kind: JobKind::MediaProbe,
                            payload_version: 1,
                            now_ms: 1_000,
                            dispatched_at_ms: 1_000
                        })
                        .await
                        .expect("probe claim"),
                    ClaimOutcome::Claimed { .. }
                ),
                index == 0,
                "{backend}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn background_provider_budget_is_shared_charged_once_and_keeps_cooldowns() {
    use super::acquired;
    use plurx_core::metadata::Provider;
    use plurx_core::store::background_jobs_provider::{
        ProviderBudgetAction as Action, ProviderBudgetOutcome as Outcome,
        ProviderBudgetRequest as Request,
    };
    for_each_backend(|store, backend| async move {
        let artwork = acquired(
            store
                .acquire_lease("provider:artwork", "node-a", 1_000, 200_000)
                .await
                .expect("artwork lease"),
            backend,
        );
        let genres = acquired(
            store
                .acquire_lease("provider:genres", "node-b", 1_000, 200_000)
                .await
                .expect("genre lease"),
            backend,
        );
        let first = Request {
            provider: Provider::Tmdb,
            lease: artwork.clone(),
            now_ms: 1_000,
            action: Action::Charge,
        };
        assert_eq!(
            store
                .update_provider_budget(first.clone())
                .await
                .expect("dispatch"),
            Outcome::Charged,
            "{backend}"
        );
        // Replaying a lost acknowledgement never refunds the spent dispatch.
        assert_eq!(
            store
                .update_provider_budget(first)
                .await
                .expect("lost reply retry"),
            Outcome::Wait { until_ms: 1_100 },
            "{backend}"
        );
        let second = Request {
            provider: Provider::Tmdb,
            lease: genres,
            now_ms: 1_099,
            action: Action::Charge,
        };
        assert_eq!(
            store
                .update_provider_budget(second.clone())
                .await
                .expect("other node"),
            Outcome::Wait { until_ms: 1_100 },
            "{backend}"
        );
        assert_eq!(
            store
                .update_provider_budget(Request {
                    now_ms: 1_100,
                    ..second.clone()
                })
                .await
                .expect("refill"),
            Outcome::Charged,
            "{backend}"
        );
        assert_eq!(
            store
                .update_provider_budget(Request {
                    action: Action::Observe {
                        cooldown_ms: 60_000,
                        interval_ms: Some(4_001)
                    },
                    now_ms: 1_101,
                    ..second.clone()
                })
                .await
                .expect("429 cooldown"),
            Outcome::Observed,
            "{backend}"
        );
        assert_eq!(
            store
                .update_provider_budget(Request {
                    lease: artwork.clone(),
                    now_ms: 2_000,
                    ..second.clone()
                })
                .await
                .expect("shared cooldown"),
            Outcome::Wait { until_ms: 61_101 },
            "{backend}"
        );
        // An unrelated later response cannot shorten the server's cooldown.
        store
            .update_provider_budget(Request {
                action: Action::Observe {
                    cooldown_ms: 0,
                    interval_ms: Some(100),
                },
                now_ms: 3_000,
                ..second.clone()
            })
            .await
            .expect("response");
        assert_eq!(
            store
                .update_provider_budget(Request {
                    now_ms: 61_100,
                    ..second.clone()
                })
                .await
                .expect("cooldown retained"),
            Outcome::Wait { until_ms: 61_101 },
            "{backend}"
        );
        assert_eq!(
            store
                .update_provider_budget(Request {
                    now_ms: 61_101,
                    ..second.clone()
                })
                .await
                .expect("cooldown elapsed"),
            Outcome::Charged,
            "{backend}"
        );
        // AniList has a separate allowance with conservative non-burst spacing.
        assert_eq!(
            store
                .update_provider_budget(Request {
                    provider: Provider::AniList,
                    now_ms: 1_000,
                    ..second.clone()
                })
                .await
                .expect("anilist"),
            Outcome::Charged,
            "{backend}"
        );
        assert_eq!(
            store
                .update_provider_budget(Request {
                    provider: Provider::AniList,
                    now_ms: 1_001,
                    ..second.clone()
                })
                .await
                .expect("anilist spacing"),
            Outcome::Wait { until_ms: 3_100 },
            "{backend}"
        );
        assert_eq!(
            store
                .update_provider_budget(Request {
                    now_ms: 200_001,
                    ..second
                })
                .await
                .expect("expired owner"),
            Outcome::LostAuthority,
            "{backend}"
        );
        assert!(
            store
                .update_provider_budget(Request {
                    provider: Provider::Tmdb,
                    lease: plurx_core::cluster::coordination::Lease {
                        resource: "catalogue:unrelated".into(),
                        ..artwork
                    },
                    now_ms: 300_000,
                    action: Action::Charge
                })
                .await
                .is_err(),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_artifact_claim_cannot_adopt_catalogue_or_provider_authority() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "artifact-only-claim").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let library_id = store
            .get_item(file.item_id)
            .await
            .expect("item")
            .expect("item")
            .library_id;
        for (index, payload) in [
            JobPayload::LibraryScan {
                library_id,
                generation: "library-work-v1".into(),
            },
            JobPayload::MetadataRefresh {
                library_id,
                generation: "library-work-v1".into(),
            },
            probe_fixture(&store, file_id).await,
        ]
        .into_iter()
        .enumerate()
        {
            let kind = payload.kind();
            let id = uuid::Uuid::new_v4().to_string();
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload,
                    dedupe_key: format!("artifact-scope:{index}"),
                    priority: 1,
                    not_before_ms: 1_000,
                    now_ms: 1_000,
                    request: JobRequest {
                        scope: "artifact-scope".into(),
                        request_id: id.clone(),
                        request_digest: "d".repeat(64),
                        consumer_kind: "test".into(),
                        consumer_ref: id.clone(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("enqueue");
            let request = ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: "artifact-worker".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind,
                payload_version: 1,
                now_ms: 1_000,
                dispatched_at_ms: 1_000,
            };
            if kind.permits_artifact_execution() {
                assert!(
                    matches!(
                        store
                            .claim_artifact_job(request)
                            .await
                            .expect("artifact scope"),
                        ClaimOutcome::Claimed { .. }
                    ),
                    "{backend}"
                );
            } else {
                assert!(
                    store.claim_artifact_job(request.clone()).await.is_err(),
                    "{backend}: {kind:?}"
                );
                assert!(
                    store
                        .job_attempts(&id)
                        .await
                        .expect("no attempt")
                        .is_empty(),
                    "{backend}"
                );
                assert!(matches!(
                    store
                        .claim_job(request.clone())
                        .await
                        .expect("voter coordinator"),
                    ClaimOutcome::Claimed { .. }
                ));
                // Even knowing a live coordinator's exact claim identity cannot
                // smuggle it through artifact acknowledgement replay.
                assert!(
                    matches!(
                        store
                            .claim_artifact_job(ClaimJob {
                                kind: JobKind::MediaProbe,
                                ..request
                            })
                            .await
                            .expect("wrong-kind replay"),
                        ClaimOutcome::Unsupported
                    ),
                    "{backend}"
                );
                let token = store
                    .background_job(&id)
                    .await
                    .expect("job")
                    .expect("job")
                    .token
                    .expect("token");
                store
                    .settle_job(SettleJob {
                        token,
                        settlement: JobSettlement::Stop {
                            error_code: "scope_fixture_complete".into(),
                        },
                        now_ms: 1_001,
                    })
                    .await
                    .expect("cleanup");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn background_subtitles_share_one_owner_and_publish_with_exact_current_authority() {
    use super::subtitle_jobs_fixture::SubtitleFixture;
    use plurx_core::store::background_jobs_subtitle::{SubtitleJobWrite, WriteSubtitleJob};
    for_each_backend(|store, backend| async move {
        for (index, scenario) in ["complete", "cancel", "takeover", "forged_source"]
            .iter()
            .enumerate()
        {
            let now = 1_000 + index as i64 * 100_000;
            let (_, file_id) = seed_file(&store, &format!("subtitle-common-{scenario}")).await;
            let stamp = super::subtitle_source_stamp(file_id);
            let queued = store
                .enqueue_or_promote_subtitle_source(&stamp, "foreground", now)
                .await
                .expect("subtitle ownership contract")
                .expect("subtitle ownership contract");
            assert!(
                store
                    .claim_analysis_request("node-a", now, now + 1_000)
                    .await
                    .expect("subtitle ownership contract")
                    .is_none(),
                "{backend}: old scheduler cannot claim subtitles"
            );
            assert!(store
                .subtitle_job_intents(128)
                .await
                .expect("subtitle ownership contract")
                .contains(&queued.request_id));
            let request = store
                .claim_subtitle_fixture(&queued.request_id, "node-a", now + 1, now + 1_000)
                .await
                .expect("subtitle ownership contract")
                .expect("subtitle ownership contract");
            assert!(!store
                .subtitle_job_intents(128)
                .await
                .expect("subtitle ownership contract")
                .contains(&queued.request_id));
            assert!(
                store
                    .claim_subtitle_fixture(&queued.request_id, "node-b", now + 2, now + 1_000)
                    .await
                    .expect("subtitle ownership contract")
                    .is_none(),
                "{backend}: joined demand cannot create another owner"
            );
            let token = store
                .subtitle_fixture_token(&request)
                .await
                .expect("subtitle ownership contract");
            assert!(!store
                .renew_analysis_request(
                    &request.request_id,
                    "node-a",
                    request.fence,
                    now + 2,
                    now + 60_000
                )
                .await
                .expect("subtitle ownership contract"));
            assert!(!store
                .complete_analysis_request(&request, "old-path", now + 2)
                .await
                .expect("subtitle ownership contract"));
            let mut write = WriteSubtitleJob {
                token: token.clone(),
                request: request.clone(),
                now_ms: now + 3,
                output: SubtitleJobWrite::Representation {
                    publication: plurx_core::store::SubtitleSourcePublication {
                        file_id,
                        source_size: stamp.source_size,
                        source_mtime: stamp.source_mtime,
                        source_attestation: "a".repeat(64),
                        node_id: "node-a".into(),
                        ordinal: 0,
                        kind: "text".into(),
                        format: "webvtt".into(),
                        verdict: "kept".into(),
                        attempts: 1,
                        origin: "extracted".into(),
                        sha256: "b".repeat(64),
                        bytes: 20,
                        published_at_ms: now + 3,
                    },
                },
            };
            match *scenario {
                "cancel" => {
                    store
                        .cancel_analysis_request_admin(&request.request_id, now + 3)
                        .await
                        .expect("subtitle ownership contract");
                    assert_eq!(
                        store
                            .background_job(&token.job_id)
                            .await
                            .expect("subtitle ownership contract")
                            .expect("subtitle ownership contract")
                            .state,
                        JobState::Cancelling
                    );
                }
                "takeover" => {
                    let later = store
                        .claim_subtitle_fixture(
                            &queued.request_id,
                            "node-b",
                            now + 40_000,
                            now + 41_000,
                        )
                        .await
                        .expect("subtitle ownership contract")
                        .expect("subtitle ownership contract");
                    assert!(later.fence > request.fence);
                    write.now_ms = now + 40_001;
                    assert!(
                        !store
                            .write_subtitle_job(write.clone())
                            .await
                            .expect("subtitle ownership contract"),
                        "{backend}: old owner cannot publish after takeover"
                    );
                    store
                        .fail_subtitle_fixture(&later, "fixture_done", now + 40_002)
                        .await
                        .expect("subtitle ownership contract");
                }
                "forged_source" => {
                    // Matching an existing request ID/fence is insufficient:
                    // the complete source tuple must come from that record.
                    write.request.source_size += 1;
                    if let SubtitleJobWrite::Representation { publication } = &mut write.output {
                        publication.source_size += 1;
                    }
                }
                _ => {}
            }
            assert_eq!(
                store
                    .write_subtitle_job(write)
                    .await
                    .expect("subtitle ownership contract"),
                *scenario == "complete",
                "{backend}/{scenario}"
            );
            if *scenario == "complete" {
                let completed = WriteSubtitleJob {
                    token: token.clone(),
                    request: request.clone(),
                    now_ms: now + 4,
                    output: SubtitleJobWrite::Complete {
                        result_key: "subtitle-test-result".into(),
                    },
                };
                assert!(store
                    .write_subtitle_job(completed.clone())
                    .await
                    .expect("subtitle ownership contract"));
                assert!(
                    store
                        .write_subtitle_job(completed)
                        .await
                        .expect("subtitle ownership contract"),
                    "{backend}: lost completion acknowledgement is idempotent"
                );
                let waiters = store
                    .job_waiters(WaiterQuery {
                        job_id: token.job_id,
                        after: None,
                        limit: 10,
                    })
                    .await
                    .expect("retired subtitle receipts");
                assert_eq!(waiters.waiters.len(), 1, "{backend}");
                assert_eq!(waiters.waiters[0].state, "succeeded", "{backend}");
                assert_eq!(
                    waiters.waiters[0].result_ref.as_deref(),
                    Some("subtitle-test-result"),
                    "{backend}"
                );
                assert_eq!(
                    store
                        .analysis_request(&request.request_id)
                        .await
                        .expect("subtitle ownership contract")
                        .expect("subtitle ownership contract")
                        .state,
                    "ready"
                );
            } else {
                assert!(store
                    .list_subtitle_source_publications(
                        file_id,
                        stamp.source_size,
                        stamp.source_mtime
                    )
                    .await
                    .expect("subtitle ownership contract")
                    .is_empty());
            }
        }
    })
    .await;
}

#[tokio::test]
async fn background_subtitle_admin_retry_and_later_intents_remain_admissible() {
    use super::subtitle_jobs_fixture::SubtitleFixture;
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "subtitle-retry-outbox").await;
        let original = store
            .enqueue_or_promote_subtitle_source(
                &super::subtitle_source_stamp(file_id),
                "normal",
                1000,
            )
            .await
            .expect("enqueue")
            .expect("request");
        store
            .cancel_analysis_request_admin(&original.request_id, 1001)
            .await
            .expect("cancel");
        let retry = store
            .retry_analysis_request_admin(
                &original.request_id,
                "subtitle-admin-successor",
                1002,
                None,
            )
            .await
            .expect("retry")
            .expect("successor");
        assert!(retry.force_rebuild, "{backend}: exercise real Retry input");
        let (_, later_file) = seed_file(&store, "subtitle-later-outbox").await;
        let later = store
            .enqueue_or_promote_subtitle_source(
                &super::subtitle_source_stamp(later_file),
                "normal",
                1003,
            )
            .await
            .expect("later")
            .expect("request");
        for request in [retry, later] {
            let claimed = store
                .claim_subtitle_fixture(&request.request_id, "node-a", 1004, 2000)
                .await
                .expect("admit retry and later demand")
                .expect("common owner");
            assert!(
                store
                    .complete_subtitle_fixture(&claimed, "retry-result", 1005)
                    .await
                    .expect("complete"),
                "{backend}"
            );
        }
        assert!(
            store
                .subtitle_job_intents(128)
                .await
                .expect("outbox")
                .is_empty(),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_artwork_publication_fences_builds_and_completes_verified_delivery() {
    use plurx_core::store::background_jobs_artwork::{
        ArtworkLocation, ArtworkVariantSpec, PublishArtworkJob, ARTWORK_PIPELINE,
    };
    for_each_backend(|store, backend| async move {
        let spec = ArtworkVariantSpec {
            source_name: "poster.png".into(),
            source_sha256: "a".repeat(64),
            width: 300,
            format: "png".into(),
            pipeline: ARTWORK_PIPELINE.into(),
        };
        let key = spec.artifact_key();
        let id = uuid::Uuid::new_v4().to_string();
        for (index, node) in ["node-a", "node-b"].iter().enumerate() {
            let mut alias = spec.clone();
            if index == 1 {
                alias.source_name = "alias.png".into();
            }
            assert_eq!(alias.artifact_key(), key);
            let admitted = store
                .enqueue_job(EnqueueJob {
                    id: if index == 0 {
                        id.clone()
                    } else {
                        uuid::Uuid::new_v4().to_string()
                    },
                    payload: JobPayload::ArtworkDerivative {
                        artifact_key: key.clone(),
                        spec: alias,
                    },
                    dedupe_key: format!("artwork:{key}"),
                    priority: 1,
                    not_before_ms: 1000,
                    now_ms: 1000,
                    request: JobRequest {
                        scope: "artwork".into(),
                        request_id: node.to_string(),
                        request_digest: key.clone(),
                        consumer_kind: "artwork".into(),
                        consumer_ref: key.clone(),
                        target_node_id: Some(node.to_string()),
                        deadline_ms: Some(100_000),
                        retain_identity: false,
                    },
                })
                .await
                .expect("enqueue");
            assert!(
                matches!(admitted, EnqueueOutcome::Accepted { job_id, .. } if job_id == id),
                "{backend}"
            );
        }
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::ArtworkDerivative,
                payload_version: 1,
                now_ms: 1000,
                dispatched_at_ms: 1000,
            })
            .await
            .expect("claim")
        else {
            panic!("{backend}: claim")
        };
        let publication = PublishArtworkJob {
            token: job.token.expect("token"),
            now_ms: 2000,
            location: ArtworkLocation {
                artifact_key: key.clone(),
                node_id: "node-a".into(),
                spec: spec.clone(),
                blob_sha256: "b".repeat(64),
                bytes: 123,
                built_by_node_id: "node-a".into(),
                built_at_ms: 2000,
                verified_at_ms: 2000,
            },
        };
        let mut forged = publication.clone();
        forged.token.fence += 1;
        assert!(matches!(
            store.publish_artwork_job(forged).await.expect("fenced"),
            JobPublishOutcome::LostOwnership
        ));
        assert!(store
            .artwork_locations(&key, 2000)
            .await
            .expect("empty")
            .is_empty());
        assert!(matches!(
            store
                .publish_artwork_job(publication.clone())
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        let mut replay = publication.clone();
        replay.now_ms += 1;
        replay.location.verified_at_ms += 1;
        assert!(matches!(
            store.publish_artwork_job(replay).await.expect("lost reply"),
            JobPublishOutcome::AlreadyPublished { .. }
        ));
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: id.clone(),
                after: None,
                limit: 10,
            })
            .await
            .expect("waiters")
            .waiters;
        assert_eq!(
            waiters
                .iter()
                .find(|w| w.request_id == "node-a")
                .expect("local")
                .state,
            "succeeded"
        );
        assert_eq!(
            waiters
                .iter()
                .find(|w| w.request_id == "node-b")
                .expect("remote")
                .state,
            "awaiting_hydration"
        );
        let intents = store.delivery_intents(3000).await.expect("outbox");
        let delivery = intents
            .into_iter()
            .find(|i| i.artifact_key == format!("artwork:{key}"))
            .expect("artwork delivery");
        let EnqueueOutcome::Accepted {
            job_id: hydration, ..
        } = store
            .enqueue_delivery(delivery, 3000)
            .await
            .expect("admit delivery")
        else {
            panic!("delivery")
        };
        let claim = ClaimJob {
            job_id: hydration.clone(),
            expected_revision: 0,
            node_id: "node-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::ArtifactHydrate,
            payload_version: 1,
            now_ms: 3000,
            dispatched_at_ms: 3000,
        };
        assert!(!matches!(
            store.claim_job(claim.clone()).await.expect("wrong target"),
            ClaimOutcome::Claimed { .. }
        ));
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                node_id: "node-b".into(),
                ..claim
            })
            .await
            .expect("hydrate")
        else {
            panic!("hydrate claim")
        };
        let mut received = publication.clone();
        received.token = job.token.expect("token");
        received.now_ms = 4000;
        received.location.node_id = "node-b".into();
        received.location.verified_at_ms = 4000;
        let mut corrupt = received.clone();
        corrupt.location.blob_sha256 = "c".repeat(64);
        assert!(!matches!(
            store
                .publish_artwork_job(corrupt)
                .await
                .expect("corrupt transfer"),
            JobPublishOutcome::Published { .. }
        ));
        assert!(matches!(
            store
                .publish_artwork_job(received)
                .await
                .expect("verified copy"),
            JobPublishOutcome::Published { .. }
        ));
        assert_eq!(
            store
                .artwork_locations(&key, 4000)
                .await
                .expect("two holders")
                .len(),
            2
        );
        assert!(store
            .job_waiters(WaiterQuery {
                job_id: id,
                after: None,
                limit: 10
            })
            .await
            .expect("receipts")
            .waiters
            .iter()
            .all(|w| w.state == "succeeded"));
        assert!(store
            .delivery_intents(4000)
            .await
            .expect("drained")
            .is_empty());
        let mut future = spec;
        future.pipeline = "ffmpeg-lanczos-fit-v2".into();
        assert_ne!(future.artifact_key(), key);
        store.maintain_jobs(700_000_000).await.expect("retention");
        assert!(store
            .artwork_locations(&key, 700_000_000)
            .await
            .expect("expired")
            .is_empty());
    })
    .await;
}

#[tokio::test]
async fn background_artwork_grid_demand_coalesces_and_does_not_erase_failure_budget() {
    use plurx_core::store::background_jobs_artwork::{ArtworkVariantSpec, ARTWORK_PIPELINE};
    for_each_backend(|store, backend| async move {
        let spec = ArtworkVariantSpec { source_name: "grid.png".into(), source_sha256: "c".repeat(64), width: 500, format: "png".into(), pipeline: ARTWORK_PIPELINE.into() };
        let EnqueueOutcome::Accepted { job_id, .. } = store.enqueue_artwork_demand(spec.clone(), "node-a", 1000).await.expect("demand") else { panic!("{backend}: demand") };
        for _ in 0..20 {
            assert!(matches!(store.enqueue_artwork_demand(spec.clone(), "node-a", 1001).await.expect("repeat"), EnqueueOutcome::Existing { job_id: existing, .. } if existing == job_id));
        }
        assert_eq!(store.job_waiters(WaiterQuery { job_id: job_id.clone(), after: None, limit: 128 }).await.expect("receipts").waiters.len(), 1);
        store.cancel_job(CancelJob { job_id: job_id.clone(), now_ms: 2000 }).await.expect("cancel");
        assert!(matches!(store.enqueue_artwork_demand(spec.clone(), "node-a", 3000).await.expect("cooldown"), EnqueueOutcome::Existing { cancelled: true, .. }));
        assert!(matches!(store.enqueue_artwork_demand(spec, "node-a", 3_603_000).await.expect("new later demand"), EnqueueOutcome::Accepted { job_id: next, .. } if next != job_id));
    }).await;
}

#[tokio::test]
async fn background_prediction_cap_preserves_foreground_admission_and_releases_cancelled_slots() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "prediction-cap").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let mut prototype = preparation_request(&file, &uuid::Uuid::new_v4().to_string(), 1000);
        let mut first = None;
        for index in 0..64 {
            let mut request = prototype.clone();
            request.id = uuid::Uuid::new_v4().to_string();
            request.request.request_id = format!("prediction-{index}");
            if index == 0 {
                first = Some(request.request.clone());
            }
            assert!(
                matches!(
                    store.enqueue_job(request).await.expect("prediction"),
                    EnqueueOutcome::Accepted { .. }
                ),
                "{backend}: slot {index}"
            );
        }
        prototype.id = uuid::Uuid::new_v4().to_string();
        prototype.request.request_id = "overflow".into();
        assert!(
            matches!(
                store.enqueue_job(prototype.clone()).await.expect("bounded"),
                EnqueueOutcome::QueueFull
            ),
            "{backend}"
        );
        let mut foreground = prototype.clone();
        foreground.id = uuid::Uuid::new_v4().to_string();
        foreground.priority = 3;
        foreground.request.scope = "user:foreground".into();
        assert!(
            matches!(
                store.enqueue_job(foreground).await.expect("foreground"),
                EnqueueOutcome::Accepted { .. }
            ),
            "{backend}: speculation cannot fill foreground capacity"
        );
        let first = first.expect("first interest");
        store
            .cancel_waiter(CancelWaiter {
                scope: first.scope,
                request_id: first.request_id,
                now_ms: 1001,
            })
            .await
            .expect("cancel one interest");
        assert!(
            matches!(
                store.enqueue_job(prototype).await.expect("released slot"),
                EnqueueOutcome::Accepted { .. }
            ),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_preparation_demand_expires_after_one_day_and_dormant_users_are_not_viewers() {
    use plurx_core::store::background_jobs_preparation::PreparationDemand;
    for_each_backend(|store, backend| async move {
        let (user, file_id) = seed_file(&store, "preparation-demand").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let watch = store.put_progress(user, file.item_id, 1000, Some(100_000)).await.expect("demand");
        let now = watch.updated_at * 1000;
        let demand = store.preparation_demands(now).await.expect("demand snapshot");
        assert!(demand.iter().any(|row| matches!(row, PreparationDemand::Item { item_id, .. } if *item_id == file.item_id)), "{backend}");
        assert!(!demand.iter().any(|row| matches!(row, PreparationDemand::Viewer { .. })), "{backend}: watch history is not an active lease");
        assert!(store.preparation_demands(now + 86_400_000).await.expect("expired snapshot").is_empty(), "{backend}");
        assert!(store.hot_artifacts(now).await.expect("empty artifact snapshot").is_empty(), "{backend}: demand alone is not proof of stored bytes");
    }).await;
}

#[tokio::test]
async fn a_hot_rendition_names_the_nodes_that_hold_another_generation_of_it() {
    use plurx_core::store::background_jobs_transcode::artifact_key;
    for_each_backend(|store, backend| async move {
        let (user, file_id) = seed_file(&store, "hot-generations").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let watch = store
            .put_progress(user, file.item_id, 1000, Some(100_000))
            .await
            .expect("demand");
        let recipe = "a".repeat(64);
        // Two nodes encode one recipe; their bytes, so their manifests, differ.
        for (node, digest) in [("node-a", 'd'), ("node-b", 'e')] {
            let mut request = preparation_request(&file, &uuid::Uuid::new_v4().to_string(), 1_000);
            request.dedupe_key = format!("generation:{node}");
            request.request.request_id = uuid::Uuid::new_v4().to_string();
            let EnqueueOutcome::Accepted { job_id, .. } =
                store.enqueue_job(request).await.expect("demand")
            else {
                panic!("{backend}: preparation refused")
            };
            let queued = store
                .background_job(&job_id)
                .await
                .expect("job")
                .expect("job");
            let ClaimOutcome::Claimed { job } = store
                .claim_job(ClaimJob {
                    job_id,
                    expected_revision: queued.revision,
                    node_id: node.into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::TranscodePrepare,
                    payload_version: 1,
                    now_ms: 1_001,
                    dispatched_at_ms: 1_001,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: {node} did not claim")
            };
            assert!(matches!(
                store
                    .publish_transcode_job(PublishTranscodeJob {
                        token: job.token.expect("token"),
                        output: TranscodeJobOutput {
                            recipe_hash: recipe.clone(),
                            recipe_version: 1,
                            relative_dir: format!("aa/{node}"),
                            bytes: 100,
                            expected_previous_bytes: None,
                            manifest_digest: digest.to_string().repeat(64),
                        },
                        now_ms: 1_002,
                    })
                    .await
                    .expect("publish"),
                JobPublishOutcome::Published { .. }
            ));
        }
        let hot = store
            .hot_artifacts(watch.updated_at * 1000)
            .await
            .expect("hot artifacts");
        for (holder, digest, other) in [("node-a", 'd', "node-b"), ("node-b", 'e', "node-a")] {
            let key = artifact_key(&recipe, &digest.to_string().repeat(64));
            let artifact = hot
                .iter()
                .find(|artifact| artifact.artifact_key == key)
                .unwrap_or_else(|| panic!("{backend}: {holder}'s generation is hot"));
            assert_eq!(artifact.holders, [holder], "{backend}");
            assert_eq!(artifact.occupied, [other], "{backend}");
        }
    })
    .await;
}

#[tokio::test]
async fn background_prediction_lifecycle_cancels_only_owned_work_and_playback_adopts_subtitles() {
    use plurx_core::cluster::coordination::LeaseClaim;
    use plurx_core::store::background_jobs_predictions::SyncPredictions;
    use plurx_core::store::{NewAnalysisRequest, SubtitleSourceStamp};
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "prediction-lifecycle").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64;
        let LeaseClaim::Acquired(lease) = store
            .acquire_lease("candidate:prediction", "node-a", now, now + 90_000)
            .await
            .expect("lease")
        else {
            panic!("{backend}: lease")
        };
        let replacement = lease.publication_successor().expect("replacement");
        let request = |id: char, component: &str| NewAnalysisRequest {
            request_id: id.to_string().repeat(64),
            file_id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: component.into(),
            pipeline_version: "prediction-pipeline".into(),
            video_identity: String::new(),
            requested_generation: format!("predict:{}", id.to_string().repeat(64)),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: if component == "fragment_index" {
                "node-a".into()
            } else {
                String::new()
            },
            not_before_ms: now,
            created_at_ms: now,
        };
        let index = request('a', "fragment_index");
        let subtitle = request('b', "subtitle_source");
        store
            .sync_predictions(SyncPredictions {
                requests: vec![index.clone(), subtitle.clone()],
                desired_files: vec![file_id],
                lease: lease.clone(),
                replacement: replacement.clone(),
                now_ms: now,
            })
            .await
            .expect("persist predictions");
        assert_eq!(
            store.pending_predictions(now).await.expect("outbox").len(),
            2,
            "{backend}"
        );
        store
            .enqueue_analysis_request(&index)
            .await
            .expect("index intent");
        let analysis = store
            .enqueue_analysis_request(&subtitle)
            .await
            .expect("subtitle intent");
        let admitted = store
            .enqueue_subtitle_job(analysis, now)
            .await
            .expect("subtitle job");
        let EnqueueOutcome::Accepted { job_id, .. } = admitted else {
            panic!("{backend}: subtitle job")
        };
        let waiters = || WaiterQuery {
            job_id: job_id.clone(),
            after: None,
            limit: 128,
        };
        assert_eq!(
            store.job_waiters(waiters()).await.expect("waiters").waiters[0].deadline_ms,
            Some(now + 86_400_000)
        );
        let adopted = store
            .enqueue_or_promote_subtitle_source(
                &SubtitleSourceStamp {
                    file_id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    pipeline_version: subtitle.pipeline_version.clone(),
                },
                "foreground",
                now + 1,
            )
            .await
            .expect("playback adopts")
            .expect("analysis");
        assert_eq!(adopted.request_id, subtitle.request_id, "{backend}");
        assert_eq!(
            store.job_waiters(waiters()).await.expect("waiters").waiters[0].deadline_ms,
            None,
            "{backend}: actual playback outlives prediction"
        );
        let third = replacement.publication_successor().expect("successor");
        store
            .sync_predictions(SyncPredictions {
                requests: vec![],
                desired_files: vec![],
                lease: replacement.clone(),
                replacement: third.clone(),
                now_ms: now + 2,
            })
            .await
            .expect("demand disappeared");
        assert_eq!(
            store
                .analysis_request(&index.request_id)
                .await
                .expect("index")
                .expect("index")
                .state,
            "cancelled",
            "{backend}"
        );
        assert_eq!(
            store
                .analysis_request(&subtitle.request_id)
                .await
                .expect("subtitle")
                .expect("subtitle")
                .state,
            "queued",
            "{backend}: adopted request remains ordinary work"
        );
        assert_eq!(
            store
                .background_job(&job_id)
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Queued,
            "{backend}"
        );
        assert!(
            store
                .sync_predictions(SyncPredictions {
                    requests: vec![],
                    desired_files: vec![],
                    lease,
                    replacement,
                    now_ms: now + 3
                })
                .await
                .is_err(),
            "{backend}: stale discovery cannot mutate predictions"
        );

        // A crash between intent persistence and domain admission is safe in
        // both directions: another pass can drain it, and a retired intent
        // cannot be materialized by the old producer's delayed request.
        let mut delayed = request('c', "fragment_index");
        delayed.pipeline_version = "delayed-pipeline".into();
        let fourth = third.publication_successor().expect("successor");
        store
            .sync_predictions(SyncPredictions {
                requests: vec![delayed.clone()],
                desired_files: vec![file_id],
                lease: third,
                replacement: fourth.clone(),
                now_ms: now + 4,
            })
            .await
            .expect("new outbox intent");
        assert_eq!(
            store
                .pending_predictions(now + 4)
                .await
                .expect("outbox")
                .len(),
            1
        );
        let fifth = fourth.publication_successor().expect("successor");
        store
            .sync_predictions(SyncPredictions {
                requests: vec![],
                desired_files: vec![],
                lease: fourth,
                replacement: fifth,
                now_ms: now + 5,
            })
            .await
            .expect("retire before dispatch");
        delayed.created_at_ms = now + 6;
        delayed.not_before_ms = now + 6;
        assert!(
            store.enqueue_analysis_request(&delayed).await.is_err(),
            "{backend}: no orphan speculative request after retire"
        );
        assert!(
            store
                .analysis_request(&delayed.request_id)
                .await
                .expect("delayed request")
                .is_none(),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_next_episode_uses_the_active_session_before_watch_completion() {
    use plurx_core::domain::{MediaSessionActivation, MEDIA_SESSION_PUBLICATION_BLOCKED};
    use plurx_core::store::background_jobs_preparation::PreparationDemand;
    for_each_backend(|store, backend| async move {
        let fixture = super::seed_watch_fence_fixture(&store, "prediction-next").await;
        let mut files = Vec::new();
        for (number, episode) in fixture.episodes.iter().enumerate() {
            files.push(
                store
                    .upsert_file(
                        *episode,
                        &format!("/prediction-next/{number}.mkv"),
                        100,
                        1,
                        &Default::default(),
                    )
                    .await
                    .expect("episode file"),
            );
        }
        assert!(
            store
                .next_up(fixture.user, 1)
                .await
                .expect("normal rail")
                .is_empty(),
            "{backend}: no completed episodes yet"
        );
        let activation = MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: uuid::Uuid::new_v4().to_string(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: fixture.user,
            },
            playback_id: "prediction-next-playback".into(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "node-a".into(),
            recipe_json: serde_json::json!({"request":{"file_id":files[0]}}).to_string(),
            response_json: "{}".into(),
            publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: 1000,
            lease_expires_at_ms: 91_000,
        };
        store
            .activate_media_session(&activation)
            .await
            .expect("activate")
            .expect("route");
        super::confirm_media_activation(store.as_ref(), &activation, 0, backend).await;
        let viewers = store
            .preparation_demands(1001)
            .await
            .expect("snapshot")
            .into_iter()
            .filter_map(|demand| match demand {
                PreparationDemand::Viewer {
                    user_id,
                    next_item_id,
                    ..
                } => Some((user_id, next_item_id)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            viewers,
            vec![(fixture.user, Some(fixture.episodes[1]))],
            "{backend}: exactly one following episode"
        );
        assert!(
            !store
                .preparation_demands(91_001)
                .await
                .expect("expired viewer")
                .iter()
                .any(|demand| matches!(demand, PreparationDemand::Viewer { .. })),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn background_embeddings_share_verified_vectors_and_fence_source_changes() {
    use plurx_core::store::background_jobs_embeddings::{
        entry_digest, EmbeddingModel, PublishEmbeddingJob, SharedEmbedding,
    };
    for_each_backend(|store, backend| async move {
        for scenario in ["published", "source_changed", "cancelled", "expired"] {
            let (_, file_id) = seed_file(&store, &format!("embedding-{scenario}")).await;
            let item_id = store
                .get_file(file_id)
                .await
                .expect("file")
                .expect("file")
                .item_id;
            let entry = store
                .classification_page(item_id - 1, 1)
                .await
                .expect("entry")
                .remove(0);
            let model = EmbeddingModel {
                weights_sha256: "a".repeat(64),
                config_sha256: "b".repeat(64),
                tokenizer_sha256: "c".repeat(64),
                tokenizer_version: "v1".into(),
                dimensions: 3,
                normalization_version: "l2-v1".into(),
            };
            let content = entry_digest(&entry);
            let id = uuid::Uuid::new_v4().to_string();
            let request = EnqueueJob {
                id: id.clone(),
                payload: JobPayload::SemanticEmbedding {
                    item_id,
                    content_digest: content.clone(),
                    model_digest: model.digest(),
                },
                dedupe_key: format!("embed:{item_id}:{}", model.digest()),
                priority: 3,
                not_before_ms: 1000,
                now_ms: 1000,
                request: JobRequest {
                    scope: "semantic".into(),
                    request_id: format!("{item_id}:a"),
                    request_digest: content.clone(),
                    consumer_kind: "semantic".into(),
                    consumer_ref: item_id.to_string(),
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            };
            assert!(
                matches!(
                    store.enqueue_job(request.clone()).await.expect("enqueue"),
                    EnqueueOutcome::Accepted { .. }
                ),
                "{backend}"
            );
            let mut other = request.clone();
            other.id = uuid::Uuid::new_v4().to_string();
            other.request.request_id = format!("{item_id}:b");
            assert!(matches!(
                store.enqueue_job(other.clone()).await.expect("join"),
                EnqueueOutcome::Existing { .. } | EnqueueOutcome::Accepted { .. }
            ));
            store
                .cancel_waiter(CancelWaiter {
                    scope: "semantic".into(),
                    request_id: request.request.request_id.clone(),
                    now_ms: 1001,
                })
                .await
                .expect("independent cancellation");
            let candidate = store.background_job(&id).await.expect("read").expect("job");
            let ClaimOutcome::Claimed { job } = store
                .claim_artifact_job(ClaimJob {
                    job_id: id.clone(),
                    expected_revision: candidate.revision,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::SemanticEmbedding,
                    payload_version: 1,
                    now_ms: 1010,
                    dispatched_at_ms: 1010,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: claim");
            };
            let vector = vec![1., 0., 0.];
            let mut publication = PublishEmbeddingJob {
                token: job.token.expect("token"),
                artifact: SharedEmbedding {
                    item_id,
                    content_digest: content.clone(),
                    model: model.clone(),
                    vector_sha256: SharedEmbedding::vector_digest(&vector),
                    vector,
                },
                source_json: entry.source_json.clone(),
                classification_revision: 0,
                now_ms: 1100,
            };
            for invalid in ["model", "dimension", "hash", "norm"] {
                let mut bad = publication.clone();
                match invalid {
                    "model" => bad.artifact.model.tokenizer_version = "v2".into(),
                    "dimension" => bad.artifact.vector.push(0.),
                    "hash" => bad.artifact.vector_sha256 = "0".repeat(64),
                    _ => {
                        bad.artifact.vector = vec![2., 0., 0.];
                        bad.artifact.vector_sha256 =
                            SharedEmbedding::vector_digest(&bad.artifact.vector);
                    }
                }
                assert!(
                    !matches!(
                        store.publish_embedding_job(bad).await,
                        Ok(JobPublishOutcome::Published { .. })
                    ),
                    "{backend}: {invalid}"
                );
            }
            if scenario == "source_changed" {
                let record = plurx_core::store::classification::Record {
                    source_json: entry.source_json.clone(),
                    revision: 0,
                    overrides: Default::default(),
                    classification: plurx_core::metadata::classification::classify(
                        &entry.input().expect("input").metadata(),
                        vec!["new classification".into()],
                    ),
                };
                assert!(store
                    .write_classification(item_id, &record)
                    .await
                    .expect("change"));
            } else if scenario == "cancelled" {
                store
                    .cancel_job(CancelJob {
                        job_id: id.clone(),
                        now_ms: 1050,
                    })
                    .await
                    .expect("cancel");
            } else if scenario == "expired" {
                publication.now_ms = publication.token.lease_expires_ms;
            }
            let verdict = store
                .publish_embedding_job(publication.clone())
                .await
                .expect("publish");
            if scenario == "published" {
                assert!(
                    matches!(verdict, JobPublishOutcome::Published { .. }),
                    "{backend}"
                );
                publication.now_ms += 1;
                assert!(matches!(
                    store
                        .publish_embedding_job(publication)
                        .await
                        .expect("lost reply"),
                    JobPublishOutcome::AlreadyPublished { .. }
                ));
                let reused = store
                    .embedding_for(item_id, &content, &model.digest())
                    .await
                    .expect("new node lookup");
                assert_eq!(
                    reused.artifact.expect("portable vector").vector,
                    vec![1., 0., 0.]
                );
                assert_eq!(reused.last_completed_job.as_deref(), Some(id.as_str()));
                let mut late = other;
                late.id = uuid::Uuid::new_v4().to_string();
                late.request.request_id = format!("{item_id}:late-node");
                assert!(matches!(
                    store.enqueue_job(late).await.expect("late discovery"),
                    EnqueueOutcome::NoDemand
                ));
                let waiters = store
                    .job_waiters(WaiterQuery {
                        job_id: id,
                        after: None,
                        limit: 10,
                    })
                    .await
                    .expect("waiters")
                    .waiters;
                assert_eq!(
                    waiters
                        .iter()
                        .filter(|waiter| waiter.state == "succeeded")
                        .count(),
                    1
                );
                assert_eq!(
                    waiters
                        .iter()
                        .filter(|waiter| waiter.state == "cancelled")
                        .count(),
                    1
                );
                let mut wrong_model = model;
                wrong_model.dimensions = 4;
                assert!(store
                    .embedding_for(item_id, &content, &wrong_model.digest())
                    .await
                    .expect("different model")
                    .artifact
                    .is_none());
            } else {
                assert!(
                    matches!(verdict, JobPublishOutcome::LostOwnership),
                    "{backend}: {scenario}"
                );
                assert!(store
                    .embedding_for(item_id, &content, &model.digest())
                    .await
                    .expect("absent")
                    .artifact
                    .is_none());
            }
        }
    })
    .await;
}

async fn probe_fixture(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    file_id: i64,
) -> JobPayload {
    use plurx_core::store::background_jobs_probe::{generation, ProbeCoordinator};
    let coordinator = match store
        .acquire_lease("repair:probe", "probe-coordinator", 1000, 200_000)
        .await
        .expect("coordinator")
    {
        plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) => {
            ProbeCoordinator::from_lease(&lease)
        }
        plurx_core::cluster::coordination::LeaseClaim::Held {
            owner_node_id,
            fence,
            ..
        } => ProbeCoordinator {
            resource: "repair:probe".into(),
            node_id: owner_node_id,
            fence,
        },
    };
    let file = store.get_file(file_id).await.expect("file").expect("file");
    let probe_digest = "a".repeat(64);
    JobPayload::MediaProbe {
        file_id,
        source_generation: generation(file_id, file.size, file.mtime, &coordinator, &probe_digest),
        probe_digest,
        source_size: file.size,
        source_mtime: file.mtime,
        coordinator,
    }
}

#[tokio::test]
async fn background_probe_facts_require_current_source_and_coordinator_to_apply() {
    use plurx_core::store::background_jobs_probe::{ApplyProbeJob, ProbeOutput, PublishProbeJob};
    for_each_backend(|store, backend| async move {
        let coordinator = super::acquired(
            store
                .acquire_lease("repair:probe", "probe-coordinator", 1000, 200_000)
                .await
                .expect("coordinator"),
            backend,
        );
        for (index, scenario) in [
            "published",
            "source_changed",
            "cancelled",
            "wrong_coordinator",
        ]
        .into_iter()
        .enumerate()
        {
            let now_ms = 1_000 + index as i64 * 40_000;
            let (_, file_id) = seed_file(&store, &format!("leaf-{scenario}")).await;
            let file = store.get_file(file_id).await.expect("file").expect("file");
            let payload = probe_fixture(&store, file_id).await;
            let id = uuid::Uuid::new_v4().to_string();
            let accepted = store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: payload.clone(),
                    dedupe_key: format!("leaf:{file_id}"),
                    priority: 1,
                    not_before_ms: now_ms,
                    now_ms,
                    request: JobRequest {
                        scope: "probe-contract".into(),
                        request_id: id.clone(),
                        request_digest: "b".repeat(64),
                        consumer_kind: "probe".into(),
                        consumer_ref: file_id.to_string(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("admit");
            assert!(
                matches!(accepted, EnqueueOutcome::Accepted { .. }),
                "{backend}"
            );
            let ClaimOutcome::Claimed { job } = store
                .claim_artifact_job(ClaimJob {
                    job_id: id.clone(),
                    expected_revision: 0,
                    node_id: "leaf-worker".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::MediaProbe,
                    payload_version: 1,
                    now_ms,
                    dispatched_at_ms: now_ms,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: claim");
            };
            let publication = PublishProbeJob {
                token: job.token.expect("token"),
                output: ProbeOutput {
                    source: payload,
                    probe: plurx_core::domain::ProbeResult {
                        duration_ms: Some(123456),
                        video_codec: Some("hevc".into()),
                        raw_json: Some("{}".into()),
                        ..Default::default()
                    },
                },
                now_ms: now_ms + 100,
            };
            if scenario == "source_changed" {
                store
                    .upsert_file(
                        file.item_id,
                        file.path.to_str().expect("path"),
                        file.size + 1,
                        file.mtime + 1,
                        &Default::default(),
                    )
                    .await
                    .expect("replace");
            } else if scenario == "cancelled" {
                store
                    .cancel_job(CancelJob {
                        job_id: id.clone(),
                        now_ms: now_ms + 50,
                    })
                    .await
                    .expect("cancel");
            }
            let result = store
                .publish_probe_job(publication.clone())
                .await
                .expect("publish");
            let mut apply = ApplyProbeJob {
                job_id: id,
                lease: coordinator.clone(),
                now_ms: now_ms + 200,
            };
            if matches!(scenario, "source_changed" | "cancelled") {
                assert!(
                    matches!(result, JobPublishOutcome::LostOwnership),
                    "{backend}: {scenario}"
                );
                assert!(!store.apply_probe_job(apply).await.expect("cannot apply"));
                // Model the worker's joined retirement before the next case
                // asks for the same bounded source-I/O lane.
                store
                    .settle_job(SettleJob {
                        token: publication.token,
                        settlement: JobSettlement::Stop {
                            error_code: "source_or_interest_changed".into(),
                        },
                        now_ms: now_ms + 200,
                    })
                    .await
                    .expect("retire refused publication");
            } else {
                assert!(
                    matches!(result, JobPublishOutcome::Published { .. }),
                    "{backend}: {scenario}"
                );
                assert!(matches!(
                    store.publish_probe_job(publication).await.expect("replay"),
                    JobPublishOutcome::AlreadyPublished { .. }
                ));
                assert_ne!(
                    store
                        .get_file(file_id)
                        .await
                        .expect("file")
                        .expect("file")
                        .duration_ms,
                    Some(123456),
                    "worker must not publish catalogue facts"
                );
                if scenario == "wrong_coordinator" {
                    apply.lease.fence += 1;
                    assert!(!store
                        .apply_probe_job(apply)
                        .await
                        .expect("stale coordinator"));
                } else {
                    assert!(store
                        .apply_probe_job(apply.clone())
                        .await
                        .expect("coordinator applies"));
                    assert!(store
                        .apply_probe_job(apply.clone())
                        .await
                        .expect("application replay"));
                    assert_eq!(
                        store
                            .get_file(file_id)
                            .await
                            .expect("file")
                            .expect("file")
                            .duration_ms,
                        Some(123456)
                    );
                    // These facts have a probe document and no field order,
                    // which is what a worker that predates the parsed-probe
                    // `unknown` rule publishes. The coordinator's apply must
                    // not strand the probed row as `NULL`.
                    assert_eq!(
                        store
                            .get_file(file_id)
                            .await
                            .expect("file")
                            .expect("file")
                            .field_order
                            .as_deref(),
                        Some("unknown"),
                        "{backend}: probed facts without a field order store `unknown`"
                    );
                    store
                        .upsert_file(
                            file.item_id,
                            file.path.to_str().expect("path"),
                            file.size + 1,
                            file.mtime + 1,
                            &Default::default(),
                        )
                        .await
                        .expect("replace after publication");
                    assert!(!store
                        .apply_probe_job(apply)
                        .await
                        .expect("cannot apply old facts to replacement"));
                }
            }
        }
    })
    .await;
}

async fn integrity_claim(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    id: &str,
    kind: JobKind,
    now: i64,
) -> JobToken {
    integrity_claim_on(store, id, kind, now, "node-a").await
}
async fn integrity_claim_on(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    id: &str,
    kind: JobKind,
    now: i64,
    node: &str,
) -> JobToken {
    let job = store
        .background_job(id)
        .await
        .expect("lookup")
        .expect("job");
    let outcome = store
        .claim_job(ClaimJob {
            job_id: id.into(),
            expected_revision: job.revision,
            node_id: node.into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        })
        .await
        .expect("claim");
    let ClaimOutcome::Claimed { job } = outcome else {
        panic!("claim refused: {outcome:?}")
    };
    job.token.expect("token")
}
async fn integrity_verify_claim(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    key: &str,
    now: i64,
) -> JobToken {
    integrity_verify_claim_on(store, key, now, "node-a").await
}

pub(super) async fn integrity_verify_claim_on(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    key: &str,
    now: i64,
    node: &str,
) -> JobToken {
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::ArtifactVerify {
                artifact_key: key.into(),
                target_node_id: node.into(),
            },
            dedupe_key: id.clone(),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "integrity-contract".into(),
                request_id: id.clone(),
                request_digest: "a".repeat(64),
                consumer_kind: "artifact_verify".into(),
                consumer_ref: id.clone(),
                target_node_id: None,
                deadline_ms: Some(now + 300_000),
                retain_identity: false,
            },
        })
        .await
        .expect("admission");
    integrity_claim_on(store, &id, JobKind::ArtifactVerify, now, node).await
}

#[tokio::test]
async fn background_integrity_repairs_retain_producers_and_stop_after_one_rebuild() {
    use plurx_core::store::background_jobs_integrity::VerifyTranscode;
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "integrity-repair").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let id = uuid::Uuid::new_v4().to_string();
        let input = preparation_request(&file, &id, 1000);
        let producer = input.payload.clone();
        store.enqueue_job(input).await.expect("producer");
        let token = integrity_claim(&store, &id, JobKind::TranscodePrepare, 1000).await;
        let recipe = "a".repeat(64);
        let digest = "d".repeat(64);
        store
            .publish_transcode_job(PublishTranscodeJob {
                token,
                output: TranscodeJobOutput {
                    recipe_hash: recipe.clone(),
                    recipe_version: 1,
                    relative_dir: "aa/first".into(),
                    bytes: 100,
                    expected_previous_bytes: None,
                    manifest_digest: digest.clone(),
                },
                now_ms: 1001,
            })
            .await
            .expect("publication");
        // Retire execution receipts while the cache locator keeps the artifact alive.
        let now = 700_000_000;
        for _ in 0..4 {
            store.maintain_jobs(now).await.expect("retention");
        }
        assert!(
            store
                .background_job(&id)
                .await
                .expect("retired producer")
                .is_none(),
            "{backend}"
        );
        let location = store
            .transcode_verification_candidates("node-a", None)
            .await
            .expect("locations")
            .remove(0);
        let key = format!("transcode:{recipe}:{digest}");
        let token = integrity_verify_claim(&store, &key, now).await;
        let verify = VerifyTranscode {
            token,
            recipe_hash: recipe.clone(),
            manifest_digest: digest.clone(),
            relative_dir: location.relative_dir,
            publication_generation: location.publication_generation,
            valid: false,
            next_object_index: 0,
            now_ms: now + 1,
        };
        let mut stale = verify.clone();
        stale.publication_generation += 1;
        assert!(matches!(
            store
                .verify_transcode_job(stale)
                .await
                .expect("generation fence"),
            JobPublishOutcome::LostOwnership
        ));
        assert!(store
            .artifact_repairs(false)
            .await
            .expect("no plan")
            .is_empty());
        assert!(store
            .cache_hit(&recipe, "node-a")
            .await
            .expect("still present")
            .is_some());
        assert!(matches!(
            store
                .verify_transcode_job(verify.clone())
                .await
                .expect("corruption"),
            JobPublishOutcome::Published { .. }
        ));
        assert!(matches!(
            store
                .verify_transcode_job(verify)
                .await
                .expect("lost acknowledgement"),
            JobPublishOutcome::AlreadyPublished { .. }
        ));
        assert!(store
            .cache_hit(&recipe, "node-a")
            .await
            .expect("retired locator")
            .is_none());
        let mut plan = store
            .artifact_repairs(true)
            .await
            .expect("repair")
            .remove(0);
        assert_eq!(
            serde_json::to_value(plan.producer_payload.clone()).expect("stored producer"),
            serde_json::to_value(Some(producer)).expect("original producer"),
            "{backend}: producer survives history"
        );
        assert_eq!(plan.phase, "copy");
        assert!(matches!(
            store
                .enqueue_artifact_repair(plan.clone(), now + 2)
                .await
                .expect("no copy opportunity"),
            EnqueueOutcome::NoDemand
        ));
        assert!(matches!(
            store
                .enqueue_artifact_repair(plan.clone(), now + 2)
                .await
                .expect("stale replay"),
            EnqueueOutcome::NoDemand
        ));
        plan = store.artifact_repairs(true).await.expect("build").remove(0);
        assert_eq!(plan.phase, "build");
        let EnqueueOutcome::Accepted { job_id: build, .. } = store
            .enqueue_artifact_repair(plan, now + 5)
            .await
            .expect("rebuild")
        else {
            panic!("{backend}: build admission")
        };
        let token = integrity_claim(&store, &build, JobKind::TranscodePrepare, now + 5).await;
        store
            .settle_job(SettleJob {
                token,
                settlement: JobSettlement::Fail {
                    error_code: "producer_failed".into(),
                },
                now_ms: now + 6,
            })
            .await
            .expect("build exhausted");
        store.maintain_jobs(now + 7).await.expect("terminal repair");
        assert!(store
            .artifact_repairs(true)
            .await
            .expect("no automatic loop")
            .is_empty());
        assert_eq!(
            store
                .artifact_repairs(false)
                .await
                .expect("visible failure")[0]
                .phase,
            "failed"
        );
        for _ in 0..3 {
            store.maintain_jobs(now + 8).await.expect("repeat upkeep");
        }
        assert!(store
            .artifact_repairs(true)
            .await
            .expect("still stopped")
            .is_empty());
    })
    .await;
}

#[tokio::test]
async fn background_artwork_verification_repairs_copy_then_rebuild_then_deliver() {
    artwork_repair_contract(false).await;
}
#[tokio::test]
async fn background_repair_rebuilds_after_last_holder_disappears_after_admission() {
    artwork_repair_contract(true).await;
}
async fn artwork_repair_contract(holder_disappears: bool) {
    use plurx_core::store::{
        background_jobs_artwork::{
            ArtworkLocation, ArtworkVariantSpec, PublishArtworkJob, ARTWORK_PIPELINE,
        },
        background_jobs_integrity::VerifyArtwork,
    };
    for_each_backend(move |store, backend| async move {
        let spec = ArtworkVariantSpec {
            source_name: "poster.png".into(),
            source_sha256: "a".repeat(64),
            width: 300,
            format: "png".into(),
            pipeline: ARTWORK_PIPELINE.into(),
        };
        let key = spec.artifact_key();
        let EnqueueOutcome::Accepted { job_id, .. } = store
            .enqueue_artwork_demand(spec.clone(), "node-a", 1000)
            .await
            .expect("demand")
        else {
            panic!("{backend}: demand")
        };
        let token = integrity_claim(&store, &job_id, JobKind::ArtworkDerivative, 1000).await;
        let mut location = ArtworkLocation {
            artifact_key: key.clone(),
            node_id: "node-a".into(),
            spec,
            blob_sha256: "b".repeat(64),
            bytes: 100,
            built_by_node_id: "node-a".into(),
            built_at_ms: 1001,
            verified_at_ms: 1001,
        };
        store
            .publish_artwork_job(PublishArtworkJob {
                token,
                location: location.clone(),
                now_ms: 1001,
            })
            .await
            .expect("original");
        // Retain one advertised peer. The copy phase below models that peer
        // failing actual byte verification, so exactly one rebuild may follow.
        let peer_id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue_job(EnqueueJob {
                id: peer_id.clone(),
                payload: JobPayload::ArtifactHydrate {
                    artifact_key: format!("artwork:{key}"),
                    target_node_id: "node-b".into(),
                },
                dedupe_key: peer_id.clone(),
                priority: 0,
                not_before_ms: 1001,
                now_ms: 1001,
                request: JobRequest {
                    scope: "integrity-peer".into(),
                    request_id: peer_id.clone(),
                    request_digest: "a".repeat(64),
                    consumer_kind: "artifact_copy".into(),
                    consumer_ref: peer_id.clone(),
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("peer copy");
        let token =
            integrity_claim_on(&store, &peer_id, JobKind::ArtifactHydrate, 1001, "node-b").await;
        let mut peer_location = location.clone();
        peer_location.node_id = "node-b".into();
        assert!(matches!(
            store
                .publish_artwork_job(PublishArtworkJob {
                    token,
                    location: peer_location,
                    now_ms: 1001
                })
                .await
                .expect("peer holder"),
            JobPublishOutcome::Published { .. }
        ));
        let token = integrity_verify_claim(&store, &format!("artwork:{key}"), 1002).await;
        let observation = VerifyArtwork {
            token,
            location: location.clone(),
            valid: false,
            now_ms: 1003,
        };
        let mut forged = observation.clone();
        forged.location.verified_at_ms += 1;
        assert!(matches!(
            store
                .verify_artwork_job(forged)
                .await
                .expect("locator fence"),
            JobPublishOutcome::LostOwnership
        ));
        assert!(matches!(
            store
                .verify_artwork_job(observation.clone())
                .await
                .expect("bad bytes"),
            JobPublishOutcome::Published { .. }
        ));
        assert!(matches!(
            store.verify_artwork_job(observation).await.expect("replay"),
            JobPublishOutcome::AlreadyPublished { .. }
        ));
        assert!(store
            .artwork_locations(&key, 1004)
            .await
            .expect("retired bad holder")
            .iter()
            .all(|holder| holder.node_id != "node-a"));
        for (now, phase, kind) in [
            (1004, "copy", JobKind::ArtifactHydrate),
            (1008, "build", JobKind::ArtworkDerivative),
            (1012, "deliver", JobKind::ArtifactHydrate),
        ] {
            let plan = store.artifact_repairs(true).await.expect("plan").remove(0);
            assert_eq!(plan.phase, phase, "{backend}");
            let EnqueueOutcome::Accepted { job_id, .. } = store
                .enqueue_artifact_repair(plan, now)
                .await
                .expect("repair admission")
            else {
                panic!("{backend}: {phase}")
            };
            if phase == "copy" && holder_disappears {
                store
                    .put_setting("internal.cluster_job_owner_removed.node-b", "1")
                    .await
                    .expect("holder removed");
                store
                    .maintain_jobs(now + 2)
                    .await
                    .expect("repair discovers lost holder");
                assert_eq!(
                    store.artifact_repairs(true).await.expect("rebuild")[0].phase,
                    "build"
                );
                assert_eq!(
                    store
                        .background_job(&job_id)
                        .await
                        .expect("copy")
                        .expect("copy job")
                        .state,
                    JobState::Cancelled
                );
                continue;
            }
            let token = integrity_claim(&store, &job_id, kind, now).await;
            if phase == "copy" {
                store
                    .settle_job(SettleJob {
                        token,
                        settlement: JobSettlement::Fail {
                            error_code: "no_valid_peer".into(),
                        },
                        now_ms: now + 1,
                    })
                    .await
                    .expect("copy failed");
            } else {
                location.verified_at_ms = now + 1;
                assert!(matches!(
                    store
                        .publish_artwork_job(PublishArtworkJob {
                            token,
                            location: location.clone(),
                            now_ms: now + 1
                        })
                        .await
                        .expect("repaired bytes"),
                    JobPublishOutcome::Published { .. }
                ));
            }
            store.maintain_jobs(now + 2).await.expect("advance plan");
        }
        assert!(store
            .artifact_repairs(true)
            .await
            .expect("settled")
            .is_empty());
        assert_eq!(
            store.artifact_repairs(false).await.expect("ready")[0].phase,
            "ready"
        );
        assert_eq!(
            store
                .artwork_locations(&key, 1020)
                .await
                .expect("restored")
                .len(),
            if holder_disappears { 1 } else { 2 }
        );
    })
    .await;
}

/// A retried extraction runs as a new request with a job of its own, so its
/// outcome settles the failure it was made for: counted as being retried while
/// it is queued, gone when it succeeds, and one failure, not two, when it fails
/// again. A failure for a file that was replaced is not counted at all.
#[tokio::test]
async fn a_failed_subtitle_extraction_ends_with_its_retry_or_its_file() {
    use super::subtitle_jobs_fixture::SubtitleFixture;
    for_each_backend(|store, backend| async move {
        let mut failed = Vec::new();
        for (at, name) in [(1_000, "subs-retried"), (2_000, "subs-moved")] {
            let (_, file_id) = seed_file(&store, name).await;
            let request = store
                .enqueue_or_promote_subtitle_source(
                    &super::subtitle_source_stamp(file_id),
                    "foreground",
                    at,
                )
                .await
                .expect("request")
                .expect("request");
            let id = request.request_id;
            let claimed = store
                .claim_subtitle_fixture(&id, "node-a", at + 1, 0)
                .await
                .expect("claim")
                .expect("claimed");
            assert!(
                store
                    .fail_subtitle_fixture(&claimed, "source_unavailable", at + 2)
                    .await
                    .expect("fail"),
                "{backend}"
            );
            failed.push((file_id, id));
        }
        let counted = |at| {
            let store = std::sync::Arc::clone(&store);
            async move {
                let overview = store.job_overview(at, None).await.expect("overview");
                let failed_24h: i64 = overview
                    .kinds
                    .iter()
                    .filter(|kind| kind.kind == "subtitle_extract")
                    .map(|kind| kind.failed_24h)
                    .sum();
                let cause = overview
                    .causes
                    .iter()
                    .find(|cause| cause.kind == "subtitle_extract")
                    .map_or((0, 0), |cause| (cause.count, cause.retrying));
                (cause, failed_24h)
            }
        };
        assert_eq!(counted(3_000).await, ((2, 0), 2), "{backend}");

        let file = store
            .get_file(failed[1].0)
            .await
            .expect("file")
            .expect("file");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size + 1,
                file.mtime + 1,
                &plurx_core::domain::ProbeResult::default(),
            )
            .await
            .expect("replaced");
        assert_eq!(
            counted(3_001).await,
            ((1, 0), 1),
            "{backend}: replaced file"
        );

        let retry = |of: String, id: &'static str, at| {
            let store = std::sync::Arc::clone(&store);
            async move {
                store
                    .retry_analysis_request_admin(&of, id, at, None)
                    .await
                    .expect("retry")
                    .expect("a new request");
            }
        };
        retry(failed[0].1.clone(), "retry-1", 4_000).await;
        assert_eq!(counted(4_001).await.0, (1, 1), "{backend}: being retried");
        let again = store
            .claim_subtitle_fixture("retry-1", "node-a", 4_002, 0)
            .await
            .expect("claim")
            .expect("claimed");
        assert!(store
            .fail_subtitle_fixture(&again, "scratch_space_exhausted", 4_003)
            .await
            .expect("fail"));
        assert_eq!(
            counted(4_004).await.0,
            (1, 0),
            "{backend}: failed again, once"
        );

        retry("retry-1".into(), "retry-2", 5_000).await;
        let done = store
            .claim_subtitle_fixture("retry-2", "node-a", 5_001, 0)
            .await
            .expect("claim")
            .expect("claimed");
        assert!(store
            .complete_subtitle_fixture(&done, "subtitles", 5_002)
            .await
            .expect("complete"));
        assert_eq!(
            counted(5_003).await.0,
            (0, 0),
            "{backend}: the retry succeeded"
        );
    })
    .await;
}

#[tokio::test]
async fn background_subtitles_source_changes_cancel_selected_candidates() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "subtitle-obsolete").await;
        let request = store
            .enqueue_or_promote_subtitle_source(
                &super::subtitle_source_stamp(file_id),
                "foreground",
                1_000,
            )
            .await
            .expect("subtitle reconciliation fixture")
            .expect("subtitle reconciliation fixture");
        let admitted = store
            .enqueue_subtitle_job(request, 1_000)
            .await
            .expect("subtitle reconciliation fixture");
        let EnqueueOutcome::Accepted { job_id, .. } = admitted else {
            panic!("{backend}: admission")
        };
        let query = CandidateQuery {
            node_id: "node-a".into(),
            kinds: vec![JobKind::SubtitleExtract],
            after: None,
            now_ms: 1_001,
            limit: 100,
            admissible_only: false,
        };
        assert_eq!(
            store
                .job_candidates(query.clone())
                .await
                .expect("subtitle reconciliation fixture")
                .jobs
                .len(),
            1
        );
        let file = store
            .get_file(file_id)
            .await
            .expect("subtitle reconciliation fixture")
            .expect("subtitle reconciliation fixture");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size + 1,
                file.mtime + 1,
                &plurx_core::domain::ProbeResult::default(),
            )
            .await
            .expect("subtitle reconciliation fixture");
        // The source can change after candidate selection. The atomic claim must
        // return an ordinary refusal, not throw the subtitle projection trigger.
        let job = store
            .background_job(&job_id)
            .await
            .expect("subtitle reconciliation fixture")
            .expect("subtitle reconciliation fixture");
        let outcome = store
            .claim_artifact_job(ClaimJob {
                job_id: job_id.clone(),
                expected_revision: job.revision,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleExtract,
                payload_version: 1,
                now_ms: 1_001,
                dispatched_at_ms: 1_001,
            })
            .await
            .expect("obsolete demand is not an ambiguous database error");
        assert!(
            !matches!(outcome, ClaimOutcome::Claimed { .. }),
            "{backend}"
        );
        assert!(store
            .job_candidates(query)
            .await
            .expect("subtitle reconciliation fixture")
            .jobs
            .is_empty());
        store
            .maintain_jobs(1_002)
            .await
            .expect("source-change upkeep");
        let retired = store
            .background_job(&job_id)
            .await
            .expect("subtitle reconciliation fixture")
            .expect("subtitle reconciliation fixture");
        assert_eq!(retired.state, JobState::Cancelled, "{backend}");
        assert_eq!(
            retired.last_error_code.as_deref(),
            Some("subtitle_request_cancelled")
        );
        assert!(store
            .job_attempts(&job_id)
            .await
            .expect("subtitle reconciliation fixture")
            .is_empty());
    })
    .await;
}

// The v61 and v62 fixtures replay the two retention migrations. Start
// with their published triggers and remove the newer extension's claim.
#[cfg(feature = "hiqlite-contract-tests")]
async fn pre_v63_retention_rewind(client: &hiqlite::Client) -> Vec<(String, hiqlite::Params)> {
    let mut rewind = super::replicated_dispatch_drops(client).await;
    if let Some(lease_rewind) = super::replicated_source_lease_rewind(client).await {
        // The exact lease catalogue check covers the overlaid custody-retention
        // definitions. The same transaction restores their frozen v1 shape.
        super::require_replicated_fixture_marker(client, "background_custody_retention_schema", 1)
            .await;
        rewind.extend(lease_rewind);
        rewind.extend(
            super::queue_fixture::source_extensions_fixture::custody_retention_rewind_plan(),
        );
    } else {
        rewind.extend(super::replicated_custody_retention_rewind(client).await);
    }
    let mut statements: Vec<_> = rewind
        .into_iter()
        .map(|sql| (sql, hiqlite::params!()))
        .collect();
    let base = include_str!("../../src/store/background_jobs_schema.sql");
    for name in [
        "background_job_enqueue_command",
        "background_job_maintenance_command",
    ] {
        let predecessor = base
            .split("-- next statement\n")
            .find(|sql| sql.contains(&format!("CREATE TRIGGER IF NOT EXISTS {name}\n")))
            .expect("published predecessor trigger");
        statements.push((format!("DROP TRIGGER {name}"), hiqlite::params!()));
        statements.push((predecessor.to_owned(), hiqlite::params!()));
    }
    statements
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn background_subtitles_replicated_ready_orphans_are_refused_and_retired() {
    use plurx_core::store::Store;
    use std::sync::Arc;
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store: Arc<dyn Store> = Arc::new(open_contract_hiqlite_store(&cluster).await);
    let (_, file_id) = seed_file(&store, "subtitle-ready-orphan").await;
    let request = store
        .enqueue_or_promote_subtitle_source(
            &super::subtitle_source_stamp(file_id),
            "foreground",
            1_000,
        )
        .await
        .expect("request")
        .expect("request");
    let EnqueueOutcome::Accepted { job_id, .. } = store
        .enqueue_subtitle_job(request.clone(), 1_000)
        .await
        .expect("admit")
    else {
        panic!("admission")
    };
    let query = CandidateQuery {
        node_id: "node-a".into(),
        kinds: vec![JobKind::SubtitleExtract],
        after: None,
        now_ms: 1_001,
        limit: 100,
        admissible_only: false,
    };
    assert_eq!(
        store
            .job_candidates(query.clone())
            .await
            .expect("candidate")
            .jobs
            .len(),
        1
    );
    // Manufacture the historical split projection through the replicated log.
    // Ordinary source changes already cancel both records together.
    let client = hiqlite::Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        super::CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("fixture client");
    client.execute("UPDATE analysis_requests SET state='ready', result_cache_key='published-source' WHERE request_id=$1",
        hiqlite::params!(request.request_id.clone())).await.expect("historical ready demand");
    // v61 differs only in this trigger. Upgrade the exact predecessor with the
    // historical orphan present, rather than reconstructing unrelated v10 DDL.
    drop(store);
    let old_projection = include_str!("../../src/store/background_jobs_subtitle.sql")
        .split("-- next statement\n")
        .find(|sql| sql.contains("CREATE TRIGGER IF NOT EXISTS background_subtitle_settled"))
        .expect("predecessor projection trigger");
    super::downgrade_dv_request_provenance(&client).await;
    let mut rewind = pre_v63_retention_rewind(&client).await;
    rewind.extend([
        (
            "DROP TRIGGER background_subtitle_settled".to_owned(),
            hiqlite::params!(),
        ),
        (old_projection.to_owned(), hiqlite::params!()),
        (
            "UPDATE cluster_meta SET schema_version=61 WHERE singleton=1".to_owned(),
            hiqlite::params!(),
        ),
    ]);
    for result in client
        .txn(rewind)
        .await
        .expect("install predecessor fixture")
    {
        result.expect("predecessor statement");
    }
    let store: Arc<dyn Store> = Arc::new(
        plurx_core::store::HiqliteAuthStore::open_or_migrate(
            client.clone(),
            &cluster._root.path().join("subtitle-upgrade-telemetry.db"),
        )
        .await
        .expect("upgrade v61 to current schema"),
    );
    let job = store
        .background_job(&job_id)
        .await
        .expect("job")
        .expect("job");
    let outcome = store
        .claim_artifact_job(ClaimJob {
            job_id: job_id.clone(),
            expected_revision: job.revision,
            node_id: "node-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::SubtitleExtract,
            payload_version: 1,
            now_ms: 1_001,
            dispatched_at_ms: 1_001,
        })
        .await
        .expect("obsolete demand must not raise an ambiguous SQL error");
    assert!(matches!(outcome, ClaimOutcome::Contended));
    assert!(store
        .job_candidates(query)
        .await
        .expect("candidates")
        .jobs
        .is_empty());
    assert!(store.maintain_jobs(1_002).await.expect("reconcile"));
    let retired = store
        .background_job(&job_id)
        .await
        .expect("read")
        .expect("retained job");
    assert_eq!(retired.state, JobState::Cancelled);
    assert_eq!(
        retired.last_error_code.as_deref(),
        Some("subtitle_demand_obsolete")
    );
    let preserved = store
        .analysis_request(&request.request_id)
        .await
        .expect("read")
        .expect("retained request");
    assert_eq!(preserved.state, "ready");
    assert_eq!(preserved.result_cache_key, "published-source");
    assert!(store
        .job_attempts(&job_id)
        .await
        .expect("no fabricated attempt")
        .is_empty());
    assert!(!store.maintain_jobs(1_003).await.expect("idle upkeep"));
}

/// The seeded settled rows are UUID-shaped, as the job id validator requires.
#[cfg(feature = "hiqlite-contract-tests")]
fn history_id(i: usize) -> String {
    format!("00000000-0000-4000-8000-{i:012}")
}

#[cfg(feature = "hiqlite-contract-tests")]
fn settled_history_fixture(now_ms: i64) -> EnqueueJob {
    EnqueueJob {
        id: uuid::Uuid::new_v4().to_string(),
        payload: JobPayload::FragmentIndexBuild {
            file_id: 1,
            source_generation: "source:1".to_owned(),
            source_size: 100,
            source_mtime: 1,
            source_sha256: "d".repeat(64),
            cache_key: "c".repeat(64),
            pipeline_digest: "a".repeat(64),
        },
        dedupe_key: "fragment:history".to_owned(),
        priority: 1,
        not_before_ms: now_ms,
        now_ms,
        request: JobRequest {
            scope: "user:1".to_owned(),
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "b".repeat(64),
            consumer_kind: "analysis".to_owned(),
            consumer_ref: "analysis:1".to_owned(),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    }
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn background_jobs_replicated_settled_history_yields_after_the_v63_upgrade() {
    use plurx_core::store::Store;
    use std::sync::Arc;
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store: Arc<dyn Store> = Arc::new(open_contract_hiqlite_store(&cluster).await);
    let template = settled_history_fixture(1_000);
    store.enqueue_job(template.clone()).await.expect("enqueue");
    store
        .cancel_job(CancelJob {
            job_id: template.id.clone(),
            now_ms: 1_001,
        })
        .await
        .expect("settle the template");
    let client = hiqlite::Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        super::CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("fixture client");
    // Put the v62 enqueue and upkeep triggers back and stamp v62, so the
    // migration every deployed node takes is the one under test.
    drop(store);
    super::downgrade_dv_request_provenance(&client).await;
    let mut rewind = pre_v63_retention_rewind(&client).await;
    rewind.extend([
            ("UPDATE cluster_meta SET schema_version=62 WHERE singleton=1".to_owned(), hiqlite::params!()),
            ("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<9999)
              INSERT INTO background_jobs (id, kind, payload_version, payload_json, dedupe_key, priority,
                  state, not_before_ms, created_at_ms, updated_at_ms)
              SELECT '00000000-0000-4000-8000-'||printf('%012d', i), kind, payload_version, payload_json, 'history-'||i, priority,
                  'succeeded', 1000, 1000, 2000+i FROM n, background_jobs WHERE id = $1".to_owned(),
             hiqlite::params!(template.id.clone())),
    ]);
    for result in client
        .txn(rewind)
        .await
        .expect("install predecessor fixture")
    {
        result.expect("predecessor statement");
    }
    let store: Arc<dyn Store> = Arc::new(
        plurx_core::store::HiqliteAuthStore::open_or_migrate(
            client.clone(),
            &cluster._root.path().join("retention-upgrade-telemetry.db"),
        )
        .await
        .expect("upgrade v62 to current schema"),
    );
    let fresh = settled_history_fixture(20_000);
    assert!(
        matches!(
            store.enqueue_job(fresh.clone()).await.expect("admit"),
            EnqueueOutcome::Accepted { .. }
        ),
        "settled history must not refuse live work on the replicated store"
    );
    assert!(store
        .background_job(&template.id)
        .await
        .expect("read")
        .is_none());
    assert!(store
        .background_job(&history_id(127))
        .await
        .expect("read")
        .is_none());
    assert!(store
        .background_job(&history_id(128))
        .await
        .expect("read")
        .is_some());
    assert!(store
        .background_job(&fresh.id)
        .await
        .expect("read")
        .is_some());
    assert!(store.maintain_jobs(20_001).await.expect("pressure upkeep"));
    assert!(store
        .background_job(&history_id(255))
        .await
        .expect("read")
        .is_none());
    assert!(store
        .background_job(&history_id(256))
        .await
        .expect("read")
        .is_some());
}

#[tokio::test]
async fn probe_batches_respect_scan_parent_and_shared_domain_reservations() {
    use plurx_core::store::background_jobs_resources::StorageDomainMapping;
    for_each_backend(|store, backend| async move {
        let mut files = Vec::new();
        let mut mappings = Vec::new();
        for (index, domain) in ["nas", "nas", "other"].into_iter().enumerate() {
            let prefix = format!("probe-batch-{index}");
            let (_, file_id) = seed_file(&store, &prefix).await;
            let file = store.get_file(file_id).await.expect("file").expect("file");
            let item = store.get_item(file.item_id).await.expect("item").expect("item");
            mappings.push(StorageDomainMapping { library_id: item.library_id,
                root_path: format!("/{prefix}"), domain_id: domain.into() });
            files.push(file_id);
        }
        for domain in ["nas", "other"] {
            store
                .put_setting(
                    &format!(
                        "{}{}",
                        plurx_core::store::keys::JOB_DOMAIN_SOURCE_READERS_PREFIX,
                        domain,
                    ),
                    "1",
                )
                .await
                .expect("explicit storage-domain reader cap");
        }
        assert!(set_storage_domains(store.as_ref(), mappings.clone(), 1_000).await.expect("map"));
        let mut payloads = vec![JobPayload::LibraryScan {
            library_id: mappings[0].library_id, generation: "batch-parent".into(),
        }];
        for file in files { payloads.push(probe_fixture(&store, file).await); }
        let mut claims = Vec::new();
        for (index, payload) in payloads.into_iter().enumerate() {
            let id = uuid::Uuid::new_v4().to_string();
            let kind = payload.kind();
            store.enqueue_job(EnqueueJob { id: id.clone(), payload,
                dedupe_key: format!("probe-batch:{index}"), priority: 1, not_before_ms: 1_000, now_ms: 1_000,
                request: JobRequest { scope: "probe-batch".into(), request_id: id.clone(), request_digest: "b".repeat(64),
                    consumer_kind: "probe-test".into(), consumer_ref: id.clone(), target_node_id: None,
                    deadline_ms: None, retain_identity: false },
            }).await.expect("enqueue");
            let claim = ClaimJob { job_id: id.clone(), expected_revision: 0,
                node_id: "worker".into(), boot_id: uuid::Uuid::new_v4().to_string(), claim_id: uuid::Uuid::new_v4().to_string(),
                kind, payload_version: 1, now_ms: 1_000, dispatched_at_ms: 1_000,
            };
            let outcome = store.claim_job(claim.clone()).await.expect("claim");
            assert_eq!(matches!(outcome, ClaimOutcome::Claimed { .. }), matches!(index, 0 | 3),
                "{backend}: scan owns the background NAS reader; both NAS probes refused; independent domain allowed");
            if matches!(index, 1 | 2) { assert!(store.job_attempts(&id).await.expect("attempts").is_empty(), "{backend}"); }
            claims.push(claim);
        }
        let parent = store.background_job(&claims[0].job_id).await.expect("parent").expect("parent");
        store.settle_job(SettleJob { token: parent.token.expect("token"), now_ms: 1_001,
            settlement: JobSettlement::Yield { error_code: None,
                checkpoint: None, not_before_ms: 60_000 },
        }).await.expect("scan yielded after inline probing");
        // Physical reservations deliberately survive settlement to lease expiry.
        for (index, expected) in [(1, true), (2, false)] {
            let outcome = store.claim_job(ClaimJob { now_ms: 31_001, dispatched_at_ms: 31_001,
                ..claims[index].clone()
            }).await.expect("post-scan probe claim");
            assert_eq!(matches!(outcome, ClaimOutcome::Claimed { .. }), expected,
                "{backend}: one background probe per domain; viewer capacity stays reserved");
            if !expected { assert!(store.job_attempts(&claims[index].job_id).await.expect("attempts").is_empty()); }
        }
    }).await;
}

async fn subtitle_configuration_fixture(
    store: &dyn plurx_core::store::Store,
    managed: bool,
    enabled: bool,
) {
    let legacy = serde_json::json!({"enabled":!managed && enabled,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"});
    let settings = serde_json::json!({"version":1,"revision":uuid::Uuid::new_v4().to_string(),"mode":if managed{"managed"}else{"advanced"},"enabled":enabled,"interval_mins":0,"language":"en","model_id":"base.en","advanced":{"command":"whisper-cli","model_path":""},"legacy_snapshot":legacy});
    store
        .put_settings(&[
            ("subtitles.transcription.config", &legacy.to_string()),
            ("subtitles.transcription.managed.v1", &settings.to_string()),
        ])
        .await
        .expect("subtitle configuration fixture");
}

#[tokio::test]
async fn background_jobs_transcription_publication_is_atomic_namespaced_and_stop_fenced() {
    for_each_backend(|store, backend| async move {
        for (index, (scenario, managed)) in [
            ("published", false),
            ("cancelled", false),
            ("source_replaced", false),
            ("published", true),
            ("cancelled", true),
            ("source_replaced", true),
        ]
        .into_iter()
        .enumerate()
        {
            let now = 1_000 + index as i64 * 40_000;
            subtitle_configuration_fixture(store.as_ref(), managed, true).await;
            let (_, id) = seed_file(&store, &format!("transcription-{scenario}-{managed}")).await;
            let file = store.get_file(id).await.expect("file").expect("file");
            store
                .upsert_file(
                    file.item_id,
                    file.path.to_str().expect("path"),
                    file.size,
                    file.mtime,
                    &plurx_core::domain::ProbeResult {
                        raw_json: Some("{}".into()),
                        video_codec: Some("h264".into()),
                        ..Default::default()
                    },
                )
                .await
                .expect("probe");
            // A provider identity never shares the generated-caption namespace.
            let online = plurx_core::domain::DownloadedSubtitle {
                text_translation: None,
                source_size: file.size,
                source_mtime: file.mtime,
                provider_file_id: 123,
                transcription: None,
                language: "en".into(),
                title: "Provider caption".into(),
                hearing_impaired: false,
                forced: false,
                vtt: "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nProvider\n".into(),
            };
            assert!(store
                .add_downloaded_subtitle(id, &online)
                .await
                .expect("online caption"));
            let source = JobPayload::SubtitleTranscribe {
                file_id: id,
                audio_index: 0,
                source_size: file.size,
                source_mtime: file.mtime,
                language: "en".into(),
                model_sha256: "a".repeat(64),
                pipeline_digest: "b".repeat(64),
            };
            let source = if managed {
                JobPayload::SubtitleTranscribeManaged {
                    file_id: id,
                    audio_index: 0,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    language: "en".into(),
                    model_sha256: "a".repeat(64),
                    pipeline_digest: "b".repeat(64),
                    profile: plurx_core::store::background_jobs_transcription::ManagedProfile {
                        model_id: "base.en".into(),
                        catalog_revision: "catalog-v1".into(),
                        adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
                    },
                }
            } else {
                source
            };
            let key = plurx_core::store::background_jobs_transcription::artifact_key(&source)
                .expect("key");
            let mut french = source.clone();
            let (JobPayload::SubtitleTranscribe { language, .. }
            | JobPayload::SubtitleTranscribeManaged { language, .. }) = &mut french
            else {
                unreachable!()
            };
            *language = "fr".into();
            assert_ne!(
                key,
                plurx_core::store::background_jobs_transcription::artifact_key(&french)
                    .expect("key")
            );
            let job_id = uuid::Uuid::new_v4().to_string();
            assert!(
                matches!(
                    store
                        .enqueue_job(EnqueueJob {
                            id: job_id.clone(),
                            payload: source.clone(),
                            dedupe_key: format!("transcription:{key}"),
                            priority: 0,
                            not_before_ms: now,
                            now_ms: now,
                            request: JobRequest {
                                scope: "subtitle-transcription".into(),
                                request_id: job_id.clone(),
                                request_digest: key.clone(),
                                consumer_kind: "subtitle_transcribe".into(),
                                consumer_ref: key.clone(),
                                target_node_id: None,
                                deadline_ms: None,
                                retain_identity: false
                            }
                        })
                        .await
                        .expect("enqueue"),
                    EnqueueOutcome::Accepted { .. }
                ),
                "{backend}"
            );
            let ClaimOutcome::Claimed { job } = store
                .claim_artifact_job(ClaimJob {
                    job_id: job_id.clone(),
                    expected_revision: 0,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: source.kind(),
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: claim refused")
            };
            let caption = plurx_core::domain::DownloadedSubtitle {
                text_translation: None,
                source_size: file.size,
                source_mtime: file.mtime,
                provider_file_id: 0,
                transcription: Some(plurx_core::domain::SubtitleTranscription {
                    audio_index: 0,
                    artifact_key: key.clone(),
                    model_sha256: "a".repeat(64),
                    pipeline_digest: "b".repeat(64),
                    adapter: if managed {
                        "whisper.cpp-1.9.2-cpu-v1"
                    } else {
                        "whisper.cpp"
                    }
                    .into(),
                    progressive_asset_id: None,
                    execution: managed.then(|| plurx_core::domain::SubtitleExecution {
                        engine_sha256: "e".repeat(64),
                        platform: "macos-arm64".into(),
                    }),
                    generated_at_ms: now,
                }),
                language: "en".into(),
                title: "Machine transcription (whisper.cpp)".into(),
                hearing_impaired: false,
                forced: false,
                vtt: "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nGenerated\n".into(),
            };
            let publication =
                plurx_core::store::background_jobs_transcription::PublishTranscription {
                    token: job.token.expect("token"),
                    source,
                    caption,
                    now_ms: now + 1,
                };
            if !managed && scenario == "published" {
                let mut changed = publication.clone();
                let origin = changed
                    .caption
                    .transcription
                    .as_mut()
                    .expect("legacy origin");
                origin.adapter = "whisper.cpp-1.9.2-cpu-v1".into();
                origin.execution = Some(plurx_core::domain::SubtitleExecution {
                    engine_sha256: "e".repeat(64),
                    platform: "macos-arm64".into(),
                });
                assert!(store
                    .publish_transcription_job(changed)
                    .await
                    .expect_err("cross-kind provenance refused")
                    .to_string()
                    .contains("legacy execution provenance"));
            }
            if managed && scenario == "published" {
                for invalid in ["missing", "digest", "platform", "adapter"] {
                    let mut changed = publication.clone();
                    let provenance = changed.caption.transcription.as_mut().expect("provenance");
                    match invalid {
                        "missing" => provenance.execution = None,
                        "digest" => {
                            provenance
                                .execution
                                .as_mut()
                                .expect("execution")
                                .engine_sha256 = "not-a-digest".into()
                        }
                        "platform" => {
                            provenance.execution.as_mut().expect("execution").platform =
                                "/private/host/path".into()
                        }
                        _ => provenance.adapter = "whisper.cpp-future-unqualified".into(),
                    }
                    assert!(store
                        .publish_transcription_job(changed)
                        .await
                        .expect_err("unqualified execution refused")
                        .to_string()
                        .contains("managed execution provenance"));
                }
                for change_audio in [false, true] {
                    let mut changed = publication.clone();
                    let JobPayload::SubtitleTranscribeManaged {
                        audio_index,
                        profile,
                        ..
                    } = &mut changed.source
                    else {
                        unreachable!()
                    };
                    if change_audio {
                        *audio_index = 1;
                    } else {
                        profile.adapter_contract = "changed-qualified-profile".into();
                    }
                    let altered_key =
                        plurx_core::store::background_jobs_transcription::artifact_key(
                            &changed.source,
                        )
                        .expect("subtitle store contract");
                    let provenance = changed
                        .caption
                        .transcription
                        .as_mut()
                        .expect("subtitle store contract");
                    provenance.artifact_key = altered_key;
                    if change_audio {
                        provenance.audio_index = 1;
                    }
                    let rejected = store.publish_transcription_job(changed).await;
                    if change_audio {
                        assert!(matches!(
                            rejected.expect("changed audio fence"),
                            JobPublishOutcome::LostOwnership
                        ));
                    } else {
                        assert!(rejected
                            .expect_err("changed profile cannot publish")
                            .to_string()
                            .contains("managed execution provenance"));
                    }
                }
            }
            if scenario == "cancelled" {
                store
                    .cancel_job(CancelJob {
                        job_id: job_id.clone(),
                        now_ms: now + 1,
                    })
                    .await
                    .expect("Stop");
            }
            if scenario == "source_replaced" {
                store
                    .upsert_file(
                        file.item_id,
                        file.path.to_str().expect("path"),
                        file.size + 1,
                        file.mtime + 1,
                        &plurx_core::domain::ProbeResult {
                            raw_json: Some("{}".into()),
                            ..Default::default()
                        },
                    )
                    .await
                    .expect("replace source");
            }
            if scenario == "published" {
                subtitle_configuration_fixture(store.as_ref(), managed, false).await;
            }
            let outcome = store
                .publish_transcription_job(publication.clone())
                .await
                .unwrap_or_else(|error| panic!("{backend}: publish: {error}"));
            let current = store.get_file(id).await.expect("file").expect("file");
            if scenario == "published" {
                assert!(
                    matches!(
                        outcome,
                        JobPublishOutcome::Published { .. }
                            | JobPublishOutcome::AlreadyPublished { .. }
                    ),
                    "{backend}"
                );
                assert_eq!(
                    current.downloaded_subtitles.len(),
                    2,
                    "{backend}: distinct provider and local captions"
                );
                let origin = current.downloaded_subtitles[1]
                    .transcription
                    .as_ref()
                    .expect("generated origin");
                if managed {
                    let execution = origin
                        .execution
                        .as_ref()
                        .expect("durable managed execution");
                    assert_eq!(origin.adapter, "whisper.cpp-1.9.2-cpu-v1");
                    assert_eq!(execution.engine_sha256, "e".repeat(64));
                    assert_eq!(execution.platform, "macos-arm64");
                } else {
                    assert!(origin.execution.is_none());
                    assert!(serde_json::to_value(origin)
                        .expect("historical serialization")
                        .get("execution")
                        .is_none());
                }

                assert_eq!(
                    current
                        .downloaded_subtitle(current.subtitle_streams.len() as i64 - 1)
                        .expect("selectable caption")
                        .transcription
                        .as_ref()
                        .expect("provenance")
                        .artifact_key,
                    key
                );
                assert_eq!(
                    store
                        .background_job(&job_id)
                        .await
                        .expect("job")
                        .expect("job")
                        .state,
                    JobState::Succeeded
                );
                assert!(matches!(
                    store
                        .publish_transcription_job(publication)
                        .await
                        .expect("replay"),
                    JobPublishOutcome::AlreadyPublished { .. }
                ));
                assert_eq!(
                    store
                        .get_file(id)
                        .await
                        .expect("file")
                        .expect("file")
                        .downloaded_subtitles
                        .len(),
                    2
                );
            } else {
                assert!(
                    matches!(
                        outcome,
                        JobPublishOutcome::LostOwnership | JobPublishOutcome::SourceChanged
                    ),
                    "{backend}"
                );
                assert!(
                    current
                        .downloaded_subtitles
                        .iter()
                        .all(|caption| caption.transcription.is_none()),
                    "{backend}: Stop/stale source cannot publish"
                );
                assert_ne!(
                    store
                        .background_job(&job_id)
                        .await
                        .expect("job")
                        .expect("job")
                        .state,
                    JobState::Succeeded
                );
            }
        }
    })
    .await;
}

/// A job only a removed server could run is cancelled and its waiter with it;
/// one an administrator only pinned there runs elsewhere. A server whose
/// removal is not final, fenced as it already is, keeps all its work.
#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn hiqlite_settle_ends_jobs_that_wait_for_a_removed_server() {
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store = open_contract_hiqlite_store(&cluster).await;
    store
        .validation_reset_contract_state()
        .await
        .expect("reset replicated contract state");
    let raw = hiqlite::Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        CONTRACT_API_SECRET.to_owned(),
        true,
        None,
    )
    .await
    .expect("connect raw replicated client");
    raw.execute(
        "CREATE TABLE IF NOT EXISTS cluster_nodes (node_id TEXT PRIMARY KEY, removed_at INTEGER)",
        hiqlite::params!(),
    )
    .await
    .expect("the membership table");
    for node in ["node-gone", "node-leaving"] {
        raw.execute(
            "INSERT INTO cluster_nodes (node_id, removed_at) VALUES ($1, NULL)",
            hiqlite::params!(node),
        )
        .await
        .expect("a member");
    }
    let store: std::sync::Arc<dyn plurx_core::store::Store> = std::sync::Arc::new(store);
    let (_, file_id) = seed_file(&store, "removed-server").await;
    let intent = EncodedOutputIntent {
        target_node_id: "node-gone".into(),
        target_height: 360,
        requested_height: Some(360),
        copy_for_burn: None,
        audio_index: None,
        audio_offset_ms: 0,
        audio_claim: plurx_core::playback::audio::AudioClaim {
            muxed_copy: None,
            hls_truehd_sample_entry: None,
            decoders: vec!["aac".into()],
            sinks: vec![],
        },
        audio_delivery: plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None,
            downmix: None,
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
    let output = JobPayload::EncodedOutputPrepare {
        encoded_output_version: 1,
        file_id,
        source_generation: "source:1".into(),
        source_size: 10_000,
        source_mtime: 1,
        source_object_version: "object:1".into(),
        policy_generation: "policy:1".into(),
        intent,
        candidate_catalog: None,
        scratch_bytes: 1_000,
        reason: "recent_demand".into(),
    };
    let audio = |node: &str| JobPayload::AudioPacketPrepare {
        file_id,
        source_size: 10_000,
        source_mtime: 1,
        source_object_version: "a".repeat(64),
        demand_key: "b".repeat(64),
        contract: "c".repeat(64),
        target_node_id: node.into(),
    };
    let build = JobPayload::FragmentIndexBuild {
        file_id,
        source_generation: "source:1".into(),
        source_size: 10_000,
        source_mtime: 1,
        source_sha256: "d".repeat(64),
        cache_key: "e".repeat(64),
        pipeline_digest: "f".repeat(64),
    };
    let model = |node: &str| JobPayload::SubtitleModelOperation {
        translation_profile: None,
        action: plurx_core::store::background_jobs_transcription::ModelAction::Install,
        model_id: format!("model-{node}"),
        catalog_revision: "catalog-v1".into(),
        model_sha256: "a".repeat(64),
        adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
        target_node_id: node.into(),
    };
    let mut ids = Vec::new();
    for payload in [
        output,
        audio("node-gone"),
        model("node-gone"),
        audio("node-leaving"),
        audio("node-here"),
        build,
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        let node = payload.target_node_id().map(str::to_owned);
        let outcome = store
            .enqueue_job(EnqueueJob {
                id: id.clone(),
                payload,
                dedupe_key: id.clone(),
                priority: 1,
                not_before_ms: 1_000,
                now_ms: 1_000,
                request: JobRequest {
                    scope: "removed-server".into(),
                    request_id: id.clone(),
                    request_digest: "a".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: id.clone(),
                    target_node_id: node,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("enqueue");
        assert!(
            matches!(outcome, EnqueueOutcome::Accepted { .. }),
            "{outcome:?}"
        );
        ids.push(id);
    }
    // An offline download's placement is settled with the download, not here.
    let file = store.get_file(file_id).await.expect("file").expect("file");
    let offline_id = uuid::Uuid::new_v4().to_string();
    let mut offline = preparation_request(&file, &offline_id, 1_000);
    offline.request.consumer_kind = "offline_preparation".into();
    offline.request.target_node_id = Some("node-gone".into());
    let outcome = store.enqueue_job(offline).await.expect("offline");
    assert!(
        matches!(outcome, EnqueueOutcome::Accepted { .. }),
        "{outcome:?}"
    );
    ids.push(offline_id);
    let pinned = &ids[5];
    assert!(store
        .pin_background_job(pinned, Some("node-gone"), 1_001)
        .await
        .expect("pin"));
    // Both removals have begun; neither is final.
    for node in ["node-gone", "node-leaving"] {
        store
            .put_setting(&format!("internal.cluster_job_owner_removed.{node}"), "1")
            .await
            .expect("fence");
    }
    let begun = super::contract_applied_index(&raw).await;
    store.settle_analysis_requests(1_002).await.expect("settle");
    assert_eq!(
        super::contract_applied_index(&raw).await,
        begun,
        "a removal that may still be rolled back touches no job"
    );
    raw.execute(
        "UPDATE cluster_nodes SET removed_at = 1003 WHERE node_id = $1",
        hiqlite::params!("node-gone"),
    )
    .await
    .expect("the removal is final");
    store.settle_analysis_requests(1_004).await.expect("settle");
    for (index, id) in ids.iter().enumerate() {
        let job = store.background_job(id).await.expect("read").expect("job");
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: id.clone(),
                after: None,
                limit: 10,
            })
            .await
            .expect("waiters")
            .waiters;
        assert_eq!(waiters.len(), 1, "job {index}");
        if index < 3 {
            assert_eq!(job.state, JobState::Cancelled, "job {index}");
            assert_eq!(job.last_error_code.as_deref(), Some("node_removed"));
            assert_eq!(waiters[0].state, "cancelled", "job {index}");
        } else {
            assert_eq!(job.state, JobState::Queued, "job {index}");
            assert_eq!(job.last_error_code, None, "job {index}");
            assert_eq!(waiters[0].state, "pending", "job {index}");
        }
    }
    let after = store.job_overview(1_005, None).await.expect("overview");
    let gone = after
        .nodes
        .iter()
        .filter(|count| count.node_id == "node-gone")
        .map(|count| count.queued_pinned)
        .sum::<i64>();
    assert_eq!(
        gone, 1,
        "the pin is gone and the offline placement is kept: {:?}",
        after.nodes
    );
    let settled = super::contract_applied_index(&raw).await;
    store.settle_analysis_requests(1_006).await.expect("settle");
    assert_eq!(
        super::contract_applied_index(&raw).await,
        settled,
        "nothing is owed now, so nothing is replicated"
    );
}

#[tokio::test]
async fn managed_subtitle_model_operations_are_node_bounded_stop_fenced_and_not_media_readers() {
    use plurx_core::store::background_jobs_transcription::{
        ModelAction, ObserveSubtitleJob, PublishSubtitleModel, SubtitleEngineReceipt,
        SubtitleModelReceipt, SubtitlePhase,
    };
    for_each_backend(|store, backend| async move {
        let now = 1000;
        let mut jobs = Vec::new();
        for (i, node) in ["node-a", "node-a", "node-b"].into_iter().enumerate() {
            let id = uuid::Uuid::new_v4().to_string();
            let source = JobPayload::SubtitleModelOperation {
                translation_profile: None,
                action: if i == 1 {
                    ModelAction::Verify
                } else {
                    ModelAction::Install
                },
                model_id: format!("model-{i}"),
                catalog_revision: "catalog-v1".into(),
                model_sha256: "a".repeat(64),
                adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
                target_node_id: node.into(),
            };
            assert!(
                matches!(
                    store
                        .enqueue_job(EnqueueJob {
                            id: id.clone(),
                            payload: source.clone(),
                            dedupe_key: id.clone(),
                            priority: 0,
                            not_before_ms: now,
                            now_ms: now,
                            request: JobRequest {
                                scope: "subtitle-model".into(),
                                request_id: id.clone(),
                                request_digest: "c".repeat(64),
                                consumer_kind: "subtitle_model".into(),
                                consumer_ref: id.clone(),
                                target_node_id: Some(node.into()),
                                deadline_ms: None,
                                retain_identity: false
                            }
                        })
                        .await
                        .expect("subtitle store contract"),
                    EnqueueOutcome::Accepted { .. }
                ),
                "{backend}"
            );
            let request = ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: node.into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleModelOperation,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            };
            let claim = store
                .claim_artifact_job(request)
                .await
                .expect("subtitle store contract");
            if i == 1 {
                assert!(
                    !matches!(claim, ClaimOutcome::Claimed { .. }),
                    "{backend}: one install per node"
                );
                continue;
            }
            let ClaimOutcome::Claimed { job } = claim else {
                panic!("{backend}: independent install claim");
            };
            jobs.push((source, job.token.expect("subtitle store contract")));
        }
        assert!(
            store
                .source_io_holders(now)
                .await
                .expect("subtitle store contract")
                .is_empty(),
            "{backend}: downloads reserve no media-reader slots"
        );
        for i in 0..9 {
            let id = uuid::Uuid::new_v4().to_string();
            let outcome = store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: JobPayload::SubtitleModelOperation {
                        translation_profile: None,
                        action: ModelAction::Verify,
                        model_id: id.clone(),
                        catalog_revision: "catalog-v1".into(),
                        model_sha256: "a".repeat(64),
                        adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
                        target_node_id: "node-c".into(),
                    },
                    dedupe_key: id.clone(),
                    priority: 0,
                    not_before_ms: now,
                    now_ms: now,
                    request: JobRequest {
                        scope: "subtitle-model".into(),
                        request_id: id.clone(),
                        request_digest: "c".repeat(64),
                        consumer_kind: "subtitle_model".into(),
                        consumer_ref: id.clone(),
                        target_node_id: Some("node-c".into()),
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("subtitle store contract");
            assert_eq!(
                matches!(outcome, EnqueueOutcome::QueueFull),
                i == 8,
                "{backend}: queued requests count toward node bound"
            );
        }
        let (source, token) = jobs.remove(0);
        assert!(store
            .observe_subtitle_job(ObserveSubtitleJob {
                token: token.clone(),
                phase: SubtitlePhase::Downloading,
                completed_cues: None,
                total_cues: None,
                now_ms: now + 1
            })
            .await
            .expect("subtitle store contract"));
        let receipt = SubtitleModelReceipt {
            node_id: token.node_id.clone(),
            boot_id: token.boot_id.clone(),
            model_id: "model-0".into(),
            model_sha256: "a".repeat(64),
            adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
            engine_sha256: "b".repeat(64),
            model_file_identity: "dev:ino:size:mtime".into(),
            engine_file_identity: "dev:ino:size:mtime".into(),
            job_id: token.job_id.clone(),
            fence: token.fence,
            verified_at_ms: now + 2,
        };
        store
            .cancel_job(CancelJob {
                job_id: token.job_id.clone(),
                now_ms: now + 1,
            })
            .await
            .expect("subtitle store contract");
        assert!(!store
            .observe_subtitle_job(ObserveSubtitleJob {
                token: token.clone(),
                phase: SubtitlePhase::Verifying,
                completed_cues: None,
                total_cues: None,
                now_ms: now + 2
            })
            .await
            .expect("subtitle store contract"));
        assert!(
            !store
                .publish_subtitle_model(PublishSubtitleModel {
                    token,
                    source,
                    receipt,
                    engines: Vec::new(),
                    now_ms: now + 2
                })
                .await
                .expect("subtitle store contract"),
            "{backend}: Stop cannot publish ready"
        );
        assert!(store
            .subtitle_model_receipts("node-a")
            .await
            .expect("subtitle store contract")
            .is_empty());
        let (source, token) = jobs.remove(0);
        let receipt = SubtitleModelReceipt {
            node_id: token.node_id.clone(),
            boot_id: token.boot_id.clone(),
            model_id: "model-2".into(),
            model_sha256: "a".repeat(64),
            adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
            engine_sha256: "b".repeat(64),
            model_file_identity: "identity-one".into(),
            engine_file_identity: "identity-two".into(),
            job_id: token.job_id.clone(),
            fence: token.fence,
            verified_at_ms: now + 2,
        };
        let publication = PublishSubtitleModel {
            token: token.clone(),
            source,
            engines: vec![
                SubtitleEngineReceipt {
                    receipt: receipt.clone(),
                    window_ms: Some(900),
                    compute_ms: Some(700),
                },
                SubtitleEngineReceipt {
                    receipt: SubtitleModelReceipt {
                        engine_sha256: "c".repeat(64),
                        ..receipt.clone()
                    },
                    window_ms: Some(300),
                    compute_ms: Some(100),
                },
            ],
            receipt,
            now_ms: now + 2,
        };
        let mut publication = publication;
        let renewed = store
            .renew_jobs(RenewJobs {
                tokens: vec![token.clone()],
                now_ms: now + 1,
            })
            .await
            .expect("subtitle store contract");
        let RenewOutcome::Renewed {
            token: current_token,
        } = &renewed[0]
        else {
            panic!("{backend}: renewal");
        };
        assert!(
            !store
                .publish_subtitle_model(publication.clone())
                .await
                .expect("subtitle store contract"),
            "{backend}: prior renewal token cannot publish ready"
        );
        publication.token = current_token.clone();
        let mut wrong = publication.clone();
        wrong.receipt.boot_id = uuid::Uuid::new_v4().to_string();
        assert!(store.publish_subtitle_model(wrong).await.is_err());
        let mut foreign = publication.clone();
        foreign.engines[1].receipt.boot_id = uuid::Uuid::new_v4().to_string();
        assert!(
            store.publish_subtitle_model(foreign).await.is_err(),
            "{backend}: a second engine's receipt is fenced like the first"
        );
        assert!(store
            .publish_subtitle_model(publication.clone())
            .await
            .expect("subtitle store contract"));
        let mut later_retry = publication.clone();
        later_retry.now_ms += 1;
        assert!(
            store
                .publish_subtitle_model(later_retry)
                .await
                .expect("fresh now exact receipt replay"),
            "{backend}: lost reply retry retains receipt completion time"
        );
        assert!(
            store
                .publish_subtitle_model(publication)
                .await
                .expect("subtitle store contract"),
            "{backend}: uncertain success replay is idempotent"
        );
        assert_eq!(
            store
                .subtitle_model_receipts("node-b")
                .await
                .expect("subtitle store contract")
                .len(),
            1,
            "{backend}: the model receipt stays one per model"
        );
        let engines = store
            .subtitle_engine_receipts("node-b")
            .await
            .expect("subtitle store contract");
        assert_eq!(
            engines
                .iter()
                .map(|engine| engine.window_ms)
                .collect::<Vec<_>>(),
            [Some(900), Some(300)],
            "{backend}: one row per engine that passed"
        );
        assert_eq!(
            store
                .background_job(&token.job_id)
                .await
                .expect("subtitle store contract")
                .expect("subtitle store contract")
                .state,
            JobState::Succeeded
        );
        assert!(
            !store
                .observe_subtitle_job(ObserveSubtitleJob {
                    token,
                    phase: SubtitlePhase::Verifying,
                    completed_cues: None,
                    total_cues: None,
                    now_ms: now + 3
                })
                .await
                .expect("subtitle store contract"),
            "{backend}: terminal observation fenced"
        );
    })
    .await;
}

#[tokio::test]
async fn managed_subtitle_configuration_cas_fences_legacy_writers_atomically() {
    use plurx_core::store::background_jobs_transcription::SubtitleConfigurationWrite;
    for_each_backend(|store,backend|async move {
        let managed_key="subtitles.transcription.managed.v1";
        let legacy_key="subtitles.transcription.config";
        let revision=uuid::Uuid::new_v4().to_string();
        let legacy=serde_json::json!({"enabled":false,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"});
        let initial=SubtitleConfigurationWrite {expected_revision:Some("0".into()),expected_legacy:None,revision:revision.clone(),managed:serde_json::json!({"version":1,"revision":revision,"mode":"managed","enabled":true}),legacy:legacy.clone(),now_ms:1_000};
        assert!(store.write_subtitle_configuration(initial.clone()).await.expect("subtitle store contract"),"{backend}: readiness never gates saved enabled");
        assert!(store.write_subtitle_configuration(initial).await.expect("subtitle store contract"),"{backend}: uncertain retry recognizes exact pair");
        let old_managed=store.get_setting(managed_key).await.expect("subtitle store contract").expect("subtitle store contract");
        let observed_legacy=store.get_setting(legacy_key).await.expect("subtitle store contract");
        let mut draft=SubtitleConfigurationWrite {expected_revision:Some(revision),expected_legacy:observed_legacy,revision:uuid::Uuid::new_v4().to_string(),managed:serde_json::json!({}),legacy,now_ms:1_001};
        draft.managed=serde_json::json!({"version":1,"revision":draft.revision,"mode":"managed","enabled":false});
        // An unchanged managed UUID cannot conceal an old binary's write.
        let old_writer="{\"enabled\":true,\"interval_mins\":5,\"command\":\"whisper-cli\",\"model_path\":\"/models/old\",\"language\":\"fr\"}";
        store.put_settings(&[(legacy_key,old_writer),("subtitles.transcription.next_run","777")]).await.expect("subtitle store contract");
        assert!(!store.write_subtitle_configuration(draft.clone()).await.expect("subtitle store contract"),"{backend}: legacy drift atomically refuses both keys");
        assert_eq!(store.get_setting(managed_key).await.expect("subtitle store contract").as_deref(),Some(old_managed.as_str()));
        assert_eq!(store.get_setting(legacy_key).await.expect("subtitle store contract").as_deref(),Some(old_writer));
        assert_eq!(store.get_setting("subtitles.transcription.next_run").await.expect("subtitle store contract").as_deref(),Some("777"),"{backend}: refused CAS preserves discovery cursor");
        draft.expected_legacy=Some(old_writer.into());
        draft.expected_revision=Some("0".into());
        assert!(!store.write_subtitle_configuration(draft.clone()).await.expect("subtitle store contract"),"{backend}: stale managed UUID refuses both keys");
        draft.expected_revision=None;
        assert!(store.write_subtitle_configuration(draft.clone()).await.is_err(),"{backend}: LWW is Advanced only");
        let long_path=format!("/{}","\\".repeat(4095));
        draft.legacy=serde_json::json!({"enabled":false,"interval_mins":0,"command":long_path,"model_path":long_path,"language":"en"});
        draft.managed["advanced"]=draft.legacy.clone();
        draft.managed["legacy_snapshot"]=draft.legacy.clone();
        draft.managed["mode"]=serde_json::json!("advanced");
        assert!(store.write_subtitle_configuration(draft).await.expect("subtitle store contract"),"{backend}: explicit legacy endpoint is Advanced LWW");
    }).await;
}

#[tokio::test]
async fn subtitle_configuration_disable_and_legacy_drift_atomically_fence_new_admission() {
    for_each_backend(|store,backend|async move {
        let (_,file_id)=seed_file(&store,"subtitle-mode-admission").await;
        let file=store.get_file(file_id).await.expect("file").expect("file");
        store.upsert_file(file.item_id,file.path.to_str().expect("path"),file.size,file.mtime,&plurx_core::domain::ProbeResult{raw_json:Some("{}".into()),..Default::default()}).await.expect("probe");
        for managed in [false,true] {
            subtitle_configuration_fixture(store.as_ref(),managed,true).await;
            let payload=if managed{JobPayload::SubtitleTranscribeManaged{file_id,audio_index:0,source_size:file.size,source_mtime:file.mtime,language:"en".into(),model_sha256:"a".repeat(64),pipeline_digest:"b".repeat(64),profile:plurx_core::store::background_jobs_transcription::ManagedProfile{model_id:"base.en".into(),catalog_revision:"catalog-v1".into(),adapter_contract:"whisper-cpu-v1".into()}}}else{JobPayload::SubtitleTranscribe{file_id,audio_index:0,source_size:file.size,source_mtime:file.mtime,language:"en".into(),model_sha256:"a".repeat(64),pipeline_digest:"b".repeat(64)}};
            let now=if managed{50000}else{1000};
            let make_request=||{let id=uuid::Uuid::new_v4().to_string();EnqueueJob{id:id.clone(),payload:payload.clone(),dedupe_key:format!("subtitle-admission:{id}"),priority:0,not_before_ms:now,now_ms:now,request:JobRequest{scope:"subtitle-mode-admission".into(),request_id:id.clone(),request_digest:"c".repeat(64),consumer_kind:"subtitle_transcribe".into(),consumer_ref:id,target_node_id:None,deadline_ms:None,retain_identity:false}}};
            let pending=make_request();let id=pending.id.clone();
            assert!(matches!(store.enqueue_job(pending).await.expect("enabled enqueue"),EnqueueOutcome::Accepted{..}),"{backend}: enabled admission");
            subtitle_configuration_fixture(store.as_ref(),managed,false).await;
            assert!(matches!(store.enqueue_job(make_request()).await.expect("disabled enqueue"),EnqueueOutcome::ProducerFenced),"{backend}: disable precedes enqueue");
            let claim=||ClaimJob{job_id:id.clone(),expected_revision:0,node_id:"node-a".into(),boot_id:uuid::Uuid::new_v4().to_string(),claim_id:uuid::Uuid::new_v4().to_string(),kind:payload.kind(),payload_version:1,now_ms:now,dispatched_at_ms:now};
            assert!(!matches!(store.claim_artifact_job(claim()).await.expect("disabled claim"),ClaimOutcome::Claimed{..}),"{backend}: disable after discovery precedes claim");
            subtitle_configuration_fixture(store.as_ref(),managed,true).await;
            if managed {
                store.put_settings(&[("subtitles.transcription.config",r#"{"enabled":true,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"}"#)]).await.expect("old writer drift");
                assert!(matches!(store.enqueue_job(make_request()).await.expect("drift enqueue"),EnqueueOutcome::ProducerFenced),"{backend}: oldwriter blocks new managed enqueue");
                assert!(!matches!(store.claim_artifact_job(claim()).await.expect("drift claim"),ClaimOutcome::Claimed{..}),"{backend}: oldwriter blocks new managed claim");
                subtitle_configuration_fixture(store.as_ref(),managed,true).await;
            }
            assert!(matches!(store.claim_artifact_job(claim()).await.expect("reenabled claim"),ClaimOutcome::Claimed{..}),"{backend}: reenabled queued snapshot executes");
            store.cancel_job(CancelJob{job_id:id,now_ms:now+1}).await.expect("cleanup stop");
        }
    }).await;
}

#[tokio::test]
async fn managed_caption_execution_provenance_survives_publish_reopen_and_legacy_roundtrip() {
    use plurx_core::{
        domain::{DownloadedSubtitle, SubtitleExecution, SubtitleTranscription},
        store::{MediaStore, SqliteStore, Store},
    };
    use std::sync::Arc;
    let root = tempfile::tempdir().expect("private database root");
    let path = root.path().join("captions.sqlite");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&path).expect("open"));
    subtitle_configuration_fixture(store.as_ref(), true, true).await;
    let (_, id) = seed_file(&store, "managed-execution-reopen").await;
    let file = store.get_file(id).await.expect("file").expect("file");
    store
        .upsert_file(
            file.item_id,
            file.path.to_str().expect("path"),
            file.size,
            file.mtime,
            &plurx_core::domain::ProbeResult {
                raw_json: Some("{}".into()),
                video_codec: Some("h264".into()),
                ..Default::default()
            },
        )
        .await
        .expect("probe");
    let source = JobPayload::SubtitleTranscribeManaged {
        file_id: id,
        audio_index: 0,
        source_size: file.size,
        source_mtime: file.mtime,
        language: "en".into(),
        model_sha256: "a".repeat(64),
        pipeline_digest: "b".repeat(64),
        profile: plurx_core::store::background_jobs_transcription::ManagedProfile {
            model_id: "base.en".into(),
            catalog_revision: "catalog-v1".into(),
            adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
        },
    };
    let key =
        plurx_core::store::background_jobs_transcription::artifact_key(&source).expect("artifact");
    let job_id = uuid::Uuid::new_v4().to_string();
    assert!(matches!(
        store
            .enqueue_job(EnqueueJob {
                id: job_id.clone(),
                payload: source.clone(),
                dedupe_key: key.clone(),
                priority: 0,
                not_before_ms: 1000,
                now_ms: 1000,
                request: JobRequest {
                    scope: "subtitle-transcription".into(),
                    request_id: job_id.clone(),
                    request_digest: key.clone(),
                    consumer_kind: "subtitle_transcribe_managed".into(),
                    consumer_ref: key.clone(),
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false
                },
            })
            .await
            .expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    let ClaimOutcome::Claimed { job } = store
        .claim_artifact_job(ClaimJob {
            job_id,
            expected_revision: 0,
            node_id: "worker-one".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: source.kind(),
            payload_version: 1,
            now_ms: 1000,
            dispatched_at_ms: 1000,
        })
        .await
        .expect("claim")
    else {
        panic!("managed claim")
    };
    let origin = SubtitleTranscription {
        audio_index: 0,
        artifact_key: key.clone(),
        model_sha256: "a".repeat(64),
        pipeline_digest: "b".repeat(64),
        adapter: "whisper.cpp-1.9.2-cpu-v1".into(),
        generated_at_ms: 1001,
        progressive_asset_id: None,
        execution: Some(SubtitleExecution {
            engine_sha256: "e".repeat(64),
            platform: "macos-arm64".into(),
        }),
    };
    let caption = DownloadedSubtitle {
        text_translation: None,
        source_size: file.size,
        source_mtime: file.mtime,
        provider_file_id: 0,
        transcription: Some(origin),
        language: "en".into(),
        title: "Managed caption".into(),
        hearing_impaired: false,
        forced: false,
        vtt: "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHello\n".into(),
    };
    assert!(matches!(
        store
            .publish_transcription_job(
                plurx_core::store::background_jobs_transcription::PublishTranscription {
                    token: job.token.expect("token"),
                    source,
                    caption,
                    now_ms: 1001
                }
            )
            .await
            .expect("publish"),
        JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
    ));
    let persisted_job = store
        .background_job(&job.id)
        .await
        .expect("job")
        .expect("job");
    assert_eq!(persisted_job.state, JobState::Succeeded);
    assert_eq!(persisted_job.result_ref.as_deref(), Some(key.as_str()));
    drop(store);
    let reopened = SqliteStore::open(&path).expect("reopen");
    let file = reopened
        .get_file(id)
        .await
        .expect("reopened file")
        .expect("file");
    let origin = file.downloaded_subtitles[0]
        .transcription
        .as_ref()
        .expect("persisted provenance");
    assert_eq!(
        origin.execution.as_ref().expect("execution").engine_sha256,
        "e".repeat(64)
    );
    assert_eq!(
        origin.execution.as_ref().expect("execution").platform,
        "macos-arm64"
    );
    assert_eq!(origin.adapter, "whisper.cpp-1.9.2-cpu-v1");
    assert!(file
        .downloaded_subtitle(0)
        .expect("selectable caption")
        .vtt
        .contains("Hello"));
    let mut old = serde_json::to_value(origin).expect("JSON");
    old.as_object_mut().expect("object").remove("execution");
    old["adapter"] = serde_json::json!("whisper.cpp");
    let legacy: SubtitleTranscription =
        serde_json::from_value(old.clone()).expect("historical provenance remains readable");
    assert!(legacy.execution.is_none());
    assert_eq!(
        serde_json::to_value(legacy).expect("unchanged legacy JSON"),
        old
    );
    let mut unknown = serde_json::to_value(origin).expect("JSON");
    unknown["execution"]["path"] = serde_json::json!("/private/host/path");
    assert!(
        serde_json::from_value::<SubtitleTranscription>(unknown).is_err(),
        "execution extension is closed"
    );
}

#[tokio::test]
async fn progressive_translation_source_bind_publication_stop_and_read_leases_share_one_store_fence(
) {
    use plurx_core::store::{
        subtitle_translation::{
            cue_id, ExecutionProvenance, RangeRecipe, SegmentDraft, SourceRevision, TranslationCue,
            TranslationProfile,
        },
        subtitle_translation_mutation::{TranslationAction, TranslationMutation},
        subtitle_translation_publication::{BindTranslationSource, PublishTranslationSegment},
        subtitle_translation_read::{AcquireTranslationLease, TranslationQuery, TranslationRead},
        subtitle_translation_settings::{
            settings_revision, TranslationSettings, TranslationSettingsWrite,
        },
    };
    for_each_backend(|store, backend| async move {
        let boot = uuid::Uuid::new_v4().to_string();
        let (_, id) = seed_file(&store, "progressive-translation").await;
        // One background reader per node beside the live slot: the numbers
        // this contract was written against.
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one background reader");
        let user = store
            .create_user("translation-admin", "hash", true)
            .await
            .expect("admin");
        let file = store.get_file(id).await.expect("file").expect("file");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &plurx_core::domain::ProbeResult {
                    raw_json: Some("{}".into()),
                    duration_ms: Some(61000),
                    ..Default::default()
                },
            )
            .await
            .expect("complete probe");
        let settings_id = uuid::Uuid::new_v4().to_string();
        let saved = store
            .write_translation_settings(TranslationSettingsWrite {
                user_id: user.id,
                request_id: settings_id.clone(),
                request_digest: "1".repeat(64),
                intent_expires_at_ms: 300000,
                now_ms: 1000,
                expected_revision: settings_revision(None).expect("absent"),
                expected_raw: None,
                settings: TranslationSettings {
                    version: 1,
                    revision: settings_id,
                    enabled: true,
                    model_id: None,
                    profile_id: None,
                    preferred_spoken_language: None,
                },
            })
            .await
            .expect("save unready");
        store
            .put_setting("subtitles.ai.v1", r#"{"version":1,"download_match":true,"translate_text":true,"from_audio":true,"ahead_of_time":false,"who":"admins","quality":"balanced"}"#)
            .await
            .expect("AI subtitles from audio on");
        assert_eq!(saved["outcome"], "saved", "{backend}");
        let profile = TranslationProfile {
            task: Default::default(),
            version: 1,
            model_id: "small".into(),
            model_sha256: "a".repeat(64),
            adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
            pipeline_revision: "translation-window-v1".into(),
            core_ms: 30000,
            left_context_ms: 5000,
            right_context_ms: 5000,
            timeline_contract: "source-audio-clock-v1".into(),
        };
        let source = SourceRevision {
            file_id: id,
            source_size: file.size,
            source_mtime: file.mtime,
        };
        let continuity = uuid::Uuid::new_v4().to_string();
        let playback = uuid::Uuid::new_v4().to_string();
        let input = TranslationMutation {
            user_id: user.id,
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "2".repeat(64),
            intent_expires_at_ms: 300000,
            now_ms: 1100,
            action: TranslationAction::Create {
                source: source.clone(),
                profile: profile.clone(),
                audio_index: 0,
                spoken_language: "de".into(),
                duration_ms: 61000,
                target_node_id: "worker".into(),
                playback_id: playback.clone(),
                position_ms: 0,
                playback_rate: 1.0,
                paused: false,
                finish: false,
                continuity_id: Some(continuity.clone()),
            },
        };
        let accepted = store
            .mutate_subtitle_translation(input.clone())
            .await
            .expect("create");
        assert_eq!(accepted["outcome"], "accepted", "{backend}");
        let op = accepted["operation_id"]
            .as_str()
            .expect("operation")
            .to_owned();
        assert!(store.next_translation_finish_core(&op, 1, 1100).await
            .expect("viewer-only operation has no finish authority").is_none());
        let prep = store
            .background_job(accepted["job_id"].as_str().expect("prep"))
            .await
            .expect("job")
            .expect("job");
        let library_id=store.get_item(file.item_id).await.expect("item").expect("item").library_id;
        let metadata_request=metadata_source_request(store.as_ref(),library_id,1150).await;
        let ClaimOutcome::Claimed {job:metadata_job}=store.claim_job(metadata_request).await.expect("metadata reader") else {panic!("{backend}: metadata must hold speculative reader")};
        assert!(matches!(store.claim_artifact_job(ClaimJob {
            job_id:prep.id.clone(),expected_revision:prep.revision,node_id:"worker".into(),boot_id:boot.clone(),claim_id:uuid::Uuid::new_v4().to_string(),kind:JobKind::SubtitleTranslationPrepare,payload_version:1,now_ms:17000,dispatched_at_ms:17000
        }).await.expect("expired preparation demand"),ClaimOutcome::Contended),"{backend}: expired demand cannot give preparation the live slot");
        let claimed = store
            .claim_artifact_job(ClaimJob {
                job_id: prep.id.clone(),
                expected_revision: prep.revision,
                node_id: "worker".into(),
                boot_id: boot.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleTranslationPrepare,
                payload_version: 1,
                now_ms: 1200,
                dispatched_at_ms: 1200,
            })
            .await
            .expect("claim");
        let ClaimOutcome::Claimed { job } = claimed else {
            panic!("{backend}: {claimed:?}");
        };
        assert!(
            store
                .bind_translation_source(BindTranslationSource {
                    token: job.token.expect("token"),
                    source: prep.supported_payload().expect("payload"),
                    source_sha256: "b".repeat(64),
                    proof: plurx_core::store::subtitle_translation::SourceProofKind::Sha256,
                    content_sha256: None,
                    resolved_language: None,
                    unconfirmed: false,
                    local_identity: "held-current-boot".into(),
                    now_ms: 1300
                })
                .await
                .expect("bind"),
            "{backend}"
        );
        let asset = store
            .read_subtitle_translation(TranslationRead {
                user_id: user.id,
                now_ms: 1400,
                query: TranslationQuery::Operation {
                    operation_id: op.clone(),
                },
            })
            .await
            .expect("operation")[0]["asset_id"]
            .as_str()
            .expect("asset")
            .to_owned();
        let recipe = RangeRecipe {
            asset_id: asset.clone(),
            operation_id: op.clone(),
            operation_epoch: 1,
            source,
            source_sha256: "b".repeat(64),
            source_proof: plurx_core::store::subtitle_translation::SourceProofKind::Sha256,
            profile: profile.clone(),
            audio_index: 0,
            spoken_language: "de".into(),
            duration_ms: 61000,
            core_index: 0,
        };
        let jobid = uuid::Uuid::new_v4().to_string();
        let payload = JobPayload::SubtitleTranslationRange {
            file_id: id,
            recipe: recipe.clone(),
            target_node_id: "worker".into(),
            producer_preparation_job_id: prep.id.clone(),
        };
        store
            .enqueue_job(EnqueueJob {
                id: jobid.clone(),
                payload: payload.clone(),
                dedupe_key: jobid.clone(),
                priority: 1,
                not_before_ms: 1400,
                now_ms: 1400,
                request: JobRequest {
                    scope: "translation".into(),
                    request_id: jobid.clone(),
                    request_digest: "3".repeat(64),
                    consumer_kind: "subtitle_translation_range".into(),
                    consumer_ref: op.clone(),
                    target_node_id: Some("worker".into()),
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("range");
        let third_reader=metadata_source_request(store.as_ref(),library_id,1451).await;
        let candidate = store
            .background_job(&jobid)
            .await
            .expect("job")
            .expect("job");
        assert!(matches!(store.claim_artifact_job(ClaimJob {
            job_id:jobid.clone(),expected_revision:candidate.revision,node_id:"worker".into(),boot_id:boot.clone(),claim_id:uuid::Uuid::new_v4().to_string(),kind:JobKind::SubtitleTranslationRange,payload_version:1,now_ms:17000,dispatched_at_ms:17000
        }).await.expect("expired demand claim"),ClaimOutcome::Contended),"{backend}: expired demand cannot borrow the live source slot");
        let wrong_id=uuid::Uuid::new_v4().to_string();
        let mut wrong_recipe=recipe.clone();wrong_recipe.operation_id=uuid::Uuid::new_v4().to_string();
        let wrong=store.enqueue_job(EnqueueJob {id:wrong_id.clone(),payload:JobPayload::SubtitleTranslationRange {file_id:id,recipe:wrong_recipe,target_node_id:"worker".into(),producer_preparation_job_id:prep.id.clone()},dedupe_key:wrong_id.clone(),priority:1,not_before_ms:1452,now_ms:1452,request:JobRequest {scope:"forged-range".into(),request_id:wrong_id.clone(),request_digest:"d".repeat(64),consumer_kind:"subtitle_translation_range".into(),consumer_ref:op.clone(),target_node_id:Some("worker".into()),deadline_ms:None,retain_identity:false}}).await.expect("wrong operation enqueue");
        assert!(!matches!(wrong,EnqueueOutcome::Accepted{..}|EnqueueOutcome::Existing{..}),"{backend}: another operation's demand is not source authority");
        let forged_id=uuid::Uuid::new_v4().to_string();
        store.enqueue_job(EnqueueJob {id:forged_id.clone(),payload:JobPayload::FragmentIndexBuild {file_id:id,source_generation:"forged-source".into(),source_size:file.size,source_mtime:file.mtime,source_sha256:"d".repeat(64),cache_key:"e".repeat(64),pipeline_digest:"f".repeat(64)},dedupe_key:forged_id.clone(),priority:1,not_before_ms:1452,now_ms:1452,request:JobRequest {scope:"forged-range".into(),request_id:forged_id.clone(),request_digest:"e".repeat(64),consumer_kind:"subtitle_translation_range".into(),consumer_ref:op.clone(),target_node_id:Some("worker".into()),deadline_ms:Some(10000),retain_identity:false}}).await.expect("forged consumer enqueue");
        assert!(matches!(store.claim_artifact_job(ClaimJob {job_id:forged_id,expected_revision:0,node_id:"worker".into(),boot_id:boot.clone(),claim_id:uuid::Uuid::new_v4().to_string(),kind:JobKind::FragmentIndexBuild,payload_version:1,now_ms:1453,dispatched_at_ms:1453}).await.expect("forged consumer claim"),ClaimOutcome::Contended),"{backend}: a consumer label cannot grant a media reader the live slot");
        let claimed = store
            .claim_artifact_job(ClaimJob {
                job_id: jobid,
                expected_revision: candidate.revision,
                node_id: "worker".into(),
                boot_id: boot.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::SubtitleTranslationRange,
                payload_version: 1,
                now_ms: 1500,
                dispatched_at_ms: 1500,
            })
            .await
            .expect("claim range");
        let ClaimOutcome::Claimed { job } = claimed else {
            panic!("{backend}: {claimed:?}");
        };
        assert!(matches!(store.claim_job(third_reader.clone()).await.expect("third reader"),ClaimOutcome::Contended),"{backend}: two source readers remain the hard maximum");
        let token = job.token.expect("token");
        let advanced = store
            .mutate_subtitle_translation(TranslationMutation {
                user_id: user.id,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "6".repeat(64),
                intent_expires_at_ms: 300000,
                now_ms: 1550,
                action: TranslationAction::Demand {
                    operation_id: op.clone(),
                    expected_operation_epoch: 1,
                    demand_id: accepted["demand_id"].as_str().expect("demand").into(),
                    expected_generation: 1,
                    playback_id: playback,
                    position_ms: 31000,
                    playback_rate: 1.0,
                    paused: false,
                    continuity_id: Some(continuity.clone()),
                },
            })
            .await
            .expect("advance across core boundary");
        assert_eq!(advanced["continuity_id"], continuity, "{backend}");
        let interest = store
            .read_subtitle_translation(TranslationRead {
                user_id: 0,
                now_ms: 1551,
                query: TranslationQuery::RangeInterest {
                    job_id: job.id.clone(),
                },
            })
            .await
            .expect("owned continuity");
        assert_eq!(
            interest[0]["interested"], true,
            "{backend}: running core survives advancing viewer"
        );
        store.settle_job(SettleJob {token:metadata_job.token.expect("metadata token"),settlement:JobSettlement::Yield {error_code:None,checkpoint:None,not_before_ms:20000},now_ms:1552}).await.expect("release metadata reader");
        assert!(matches!(store.claim_job(ClaimJob {now_ms:1553,dispatched_at_ms:1553,..third_reader}).await.expect("spare speculative reader"),ClaimOutcome::Claimed{..}),"{backend}: held range stays a live reader under its captured continuity after playback advances");
        let segment = SegmentDraft {
            asset_id: asset.clone(),
            core_index: 0,
            start_ms: 0,
            end_ms: 30000,
            cues: vec![TranslationCue {
                cue_id: cue_id(&asset, 0, 0, 0, 1000, "Literal & <caption>").expect("cue id"),
                start_ms: 0,
                end_ms: 1000,
                text: "Literal & <caption>".into(),
            }],
            provenance: ExecutionProvenance {
                engine_sha256: "c".repeat(64),
                model_sha256: profile.model_sha256.clone(),
                operation_epoch: 1,
                platform: "linux-x86_64".into(),
                profile_id: profile.id().expect("profile"),
                source_sha256: "b".repeat(64),
                worker_fence: token.fence,
            },
        };
        assert!(
            store
                .publish_translation_segment(PublishTranslationSegment {
                    token,
                    source: payload,
                    segment,
                    now_ms: 1600
                })
                .await
                .expect("publish"),
            "{backend}"
        );
        assert!(
            store
                .acquire_translation_lease(AcquireTranslationLease {
                    user_id: user.id,
                    asset_id: asset.clone(),
                    now_ms: 1700
                })
                .await
                .expect("lease")
                .is_some(),
            "{backend}"
        );
        store
            .maintain_translation_cache(1800)
            .await
            .expect("bounded cache upkeep");
        for (offset, core_index) in [2, 1].into_iter().enumerate() {
            let now = 1810 + (offset as i64) * 30;
            let mut next = recipe.clone();
            next.core_index = core_index;
            let job_id = uuid::Uuid::new_v4().to_string();
            let payload = JobPayload::SubtitleTranslationRange {
                file_id: id,
                recipe: next.clone(),
                target_node_id: "worker".into(),
                producer_preparation_job_id: prep.id.clone(),
            };
            store
                .enqueue_job(EnqueueJob {
                    id: job_id.clone(),
                    payload: payload.clone(),
                    dedupe_key: job_id.clone(),
                    priority: 1,
                    not_before_ms: now,
                    now_ms: now,
                    request: JobRequest {
                        scope: "translation".into(),
                        request_id: job_id.clone(),
                        request_digest: "5".repeat(64),
                        consumer_kind: "subtitle_translation_range".into(),
                        consumer_ref: op.clone(),
                        target_node_id: Some("worker".into()),
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("remaining core enqueue");
            let queued = store
                .background_job(&job_id)
                .await
                .expect("job")
                .expect("queued core");
            let claim = store
                .claim_artifact_job(ClaimJob {
                    job_id,
                    expected_revision: queued.revision,
                    node_id: "worker".into(),
                    boot_id: boot.clone(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::SubtitleTranslationRange,
                    payload_version: 1,
                    now_ms: now + 1,
                    dispatched_at_ms: now + 1,
                })
                .await
                .expect("claim remaining core");
            let ClaimOutcome::Claimed { job } = claim else {
                panic!("{backend}: {claim:?}")
            };
            let token = job.token.expect("core token");
            let (start_ms, end_ms) = next.core_bounds().expect("core bounds");
            let segment = SegmentDraft {
                asset_id: asset.clone(),
                core_index,
                start_ms,
                end_ms,
                cues: vec![],
                provenance: ExecutionProvenance {
                    engine_sha256: "c".repeat(64),
                    model_sha256: profile.model_sha256.clone(),
                    operation_epoch: 1,
                    platform: "linux-x86_64".into(),
                    profile_id: profile.id().expect("profile"),
                    source_sha256: "b".repeat(64),
                    worker_fence: token.fence,
                },
            };
            assert!(
                store
                    .publish_translation_segment(PublishTranslationSegment {
                        token,
                        source: payload,
                        segment,
                        now_ms: now + 2
                    })
                    .await
                    .expect("remaining publication"),
                "{backend}"
            );
            let rows = store
                .read_subtitle_translation(TranslationRead {
                    user_id: user.id,
                    now_ms: now + 3,
                    query: TranslationQuery::Operation {
                        operation_id: op.clone(),
                    },
                })
                .await
                .expect("operation completion");
            assert_eq!(
                rows[0]["state"],
                if core_index == 1 {
                    "complete"
                } else {
                    "partial"
                },
                "{backend}: all expected readable cores, not the last core or row count alone"
            );
        }
        let stop = store
            .mutate_subtitle_translation(TranslationMutation {
                user_id: user.id,
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "4".repeat(64),
                intent_expires_at_ms: 300000,
                now_ms: 1900,
                action: TranslationAction::Stop {
                    operation_id: op,
                    expected_operation_epoch: 1,
                },
            })
            .await
            .expect("Stop");
        assert_eq!(stop["state"], "stopped", "{backend}");
        assert_eq!(
            store
                .mutate_subtitle_translation(input)
                .await
                .expect("replay"),
            accepted,
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn text_caption_dispatch_refuses_unowned_work_and_reads_absent_state() {
    use plurx_core::store::shared_caption_read::{
        GrantCaptionPrincipal, GrantCaptionQuery, GrantCaptionRead,
    };
    use plurx_core::store::subtitle_text_translation::{PublishTextSlice, TextTranslationCue};
    for_each_backend(|store, backend| async move {
        let source = JobPayload::SubtitleTextTranslate {
            file_id: 1,
            source_size: 100,
            source_mtime: 20,
            subtitle_index: 0,
            input_sha256: "a".repeat(64),
            source_language: "de".into(),
            target_language: "en".into(),
            engine_sha256: "e".repeat(64),
            model_id: "opus-mt-mul-en".into(),
            model_sha256: "b".repeat(64),
            adapter_contract: "candle-marian-0.11-v1".into(),
            target_node_id: "worker".into(),
            admin_user_id: 1,
        };
        let publication = PublishTextSlice {
            token: JobToken {
                job_id: uuid::Uuid::new_v4().to_string(),
                node_id: "worker".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                fence: 1,
                revision: 1,
                lease_expires_ms: 2_000,
            },
            source: source.clone(),
            cues: vec![TextTranslationCue {
                cue_index: 0,
                input_sha256: "c".repeat(64),
                id: "cue-0".into(),
                start_ms: 0,
                end_ms: 1_000,
                text: "Translated caption".into(),
            }],
            now_ms: 1_000,
        };
        assert!(
            !store
                .publish_text_translation_slice(publication.clone())
                .await
                .expect("unclaimed publication verdict"),
            "{backend}: no claimed authority"
        );
        let mut invalid = publication;
        invalid.token.fence = 0;
        assert!(
            store.publish_text_translation_slice(invalid).await.is_err(),
            "{backend}: invalid fence refused"
        );
        assert!(
            store
                .read_text_translation_cues(source)
                .await
                .expect("absent text cues")
                .is_empty(),
            "{backend}: refused publication created no output"
        );
        assert!(
            store
                .read_text_translation_cues(JobPayload::MetadataRefresh {
                    library_id: 1,
                    generation: uuid::Uuid::new_v4().to_string()
                })
                .await
                .is_err(),
            "{backend}: unsupported source refused"
        );
        let request_id = uuid::Uuid::new_v4().to_string();
        assert!(
            store
                .text_translation_request_receipt(1, &request_id, &"a".repeat(64))
                .await
                .expect("absent receipt")
                .is_none(),
            "{backend}: no invented receipt"
        );
        assert!(
            store
                .text_translation_request_receipt(0, &request_id, &"a".repeat(64))
                .await
                .is_err(),
            "{backend}: invalid receipt principal refused"
        );
        let read = GrantCaptionRead {
            principal: GrantCaptionPrincipal {
                grant_id: uuid::Uuid::new_v4().to_string(),
                binding_sha256: "f".repeat(64),
                file_id: 1,
            },
            now_ms: 1_000,
            query: GrantCaptionQuery::Assets { after: None },
        };
        assert!(
            store
                .read_shared_captions(read.clone())
                .await
                .expect("absent shared captions")
                .is_empty(),
            "{backend}: no invented asset"
        );
        let mut invalid = read;
        invalid.principal.grant_id = "invalid".into();
        assert!(
            store.read_shared_captions(invalid).await.is_err(),
            "{backend}: invalid grant refused"
        );
    })
    .await;
}

// A dead worker's running row returns to the queue on the sweep, not only
// when a claimer reaches it: the same charged attempt, `lease_expired` entry,
// fence and attempt outcome a takeover records, and nothing for a live lease.
#[tokio::test]
async fn expired_lease_sweep_requeues_with_takeover_bookkeeping() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "expired-lease-sweep").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let library_id = store
            .get_item(file.item_id)
            .await
            .expect("item")
            .expect("item")
            .library_id;
        let claim = |job: &BackgroundJob, now_ms: i64| ClaimJob {
            job_id: job.id.clone(),
            expected_revision: job.revision,
            node_id: "worker".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::MetadataRefresh,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        };
        let claimed = |outcome: ClaimOutcome| match outcome {
            ClaimOutcome::Claimed { job } => *job,
            other => panic!("{backend}: expected a claim, got {other:?}"),
        };
        let job = |id: String| {
            let store = std::sync::Arc::clone(&store);
            async move { store.background_job(&id).await.expect("job").expect("job") }
        };

        let start = 10_000;
        let request = metadata_source_request(store.as_ref(), library_id, start).await;
        let dead = claimed(store.claim_job(request).await.expect("claim"));
        let stale = dead.token.clone().expect("token");
        let expiry = stale.lease_expires_ms;
        // The dead owner's reservation lapses with its lease, so a second
        // reader can claim at the expiry and hold a live lease through it.
        let request = metadata_source_request(store.as_ref(), library_id, expiry).await;
        let live = claimed(store.claim_job(request).await.expect("live claim"));

        // A lease expired by less than the grace is left alone: the owner's
        // clock or its renewal may merely lag the sweeper's.
        let sweep_at = expiry + EXPIRED_LEASE_SWEEP_GRACE_MS;
        for early in [expiry - 1, expiry, sweep_at - 1] {
            store
                .requeue_expired_running_jobs(early)
                .await
                .expect("early sweep");
            assert_eq!(
                job(dead.id.clone()).await.revision,
                dead.revision,
                "{backend}: inside the grace at {early}"
            );
        }

        store
            .requeue_expired_running_jobs(sweep_at)
            .await
            .expect("sweep");
        let swept = job(dead.id.clone()).await;
        assert_eq!(swept.state, JobState::Queued, "{backend}");
        assert!(
            swept.token.is_none(),
            "{backend}: queued rows carry no owner"
        );
        assert_eq!(swept.failed_attempts, dead.failed_attempts + 1, "{backend}");
        assert_eq!(swept.attempt_errors, "lease_expired", "{backend}");
        assert_eq!(
            swept.last_error_code.as_deref(),
            Some("lease_expired"),
            "{backend}"
        );
        assert_eq!(swept.fence, dead.fence + 1, "{backend}");
        assert_eq!(swept.revision, dead.revision + 1, "{backend}");
        let attempts = store.job_attempts(&dead.id).await.expect("attempts");
        assert_eq!(attempts.len(), 1, "{backend}");
        assert_eq!(attempts[0].fence, dead.fence, "{backend}");
        assert_eq!(attempts[0].finished_at_ms, Some(sweep_at), "{backend}");
        assert_eq!(
            attempts[0].outcome.as_deref(),
            Some("lease_expired"),
            "{backend}"
        );
        // The live job's lease has expired too, but by less than the grace.
        let untouched = job(live.id.clone()).await;
        assert!(
            untouched
                .token
                .as_ref()
                .expect("live token")
                .lease_expires_ms
                < sweep_at
        );
        assert_eq!(untouched.state, JobState::Running, "{backend}");
        assert_eq!(untouched.revision, live.revision, "{backend}");
        assert_eq!(untouched.fence, live.fence, "{backend}");

        // A worker whose clock still shows its lease live loses by fence.
        let renewed = store
            .renew_jobs(RenewJobs {
                tokens: vec![stale.clone()],
                now_ms: expiry - 1,
            })
            .await
            .expect("stale renewal");
        assert!(
            matches!(renewed.as_slice(), [RenewOutcome::LostOwnership { .. }]),
            "{backend}: {renewed:?}"
        );
        assert!(
            !store
                .settle_job(SettleJob {
                    token: stale,
                    settlement: JobSettlement::Retry {
                        error_code: "late".into(),
                        not_before_ms: expiry,
                    },
                    now_ms: expiry - 1,
                })
                .await
                .expect("stale settlement"),
            "{backend}"
        );

        // Idempotent: a repeat pass (another node, or the next tick) writes nothing.
        store
            .requeue_expired_running_jobs(sweep_at)
            .await
            .expect("repeat sweep");
        assert_eq!(
            job(dead.id.clone()).await.revision,
            swept.revision,
            "{backend}"
        );
        assert_eq!(
            job(live.id.clone()).await.revision,
            live.revision,
            "{backend}"
        );
        assert!(store
            .settle_job(SettleJob {
                token: untouched.token.expect("live token"),
                settlement: JobSettlement::Stop {
                    error_code: "test_done".into(),
                },
                now_ms: expiry + 1,
            })
            .await
            .expect("live owner settles"));

        // Expire every remaining attempt but the last through the sweep.
        let mut now = sweep_at + 1;
        let mut current = swept;
        while current.failed_attempts + 1 < current.attempt_limit {
            let owned = claimed(
                store
                    .claim_job(claim(&current, now))
                    .await
                    .expect("reclaim"),
            );
            now = owned.token.expect("token").lease_expires_ms + EXPIRED_LEASE_SWEEP_GRACE_MS;
            store
                .requeue_expired_running_jobs(now)
                .await
                .expect("sweep");
            current = job(dead.id.clone()).await;
            assert_eq!(current.state, JobState::Queued, "{backend}");
            assert_eq!(current.fence, owned.fence + 1, "{backend}");
            now += 1;
        }
        // The last attempt cannot be taken over, so the sweep leaves it to
        // the maintenance command, which settles it terminally.
        let last = claimed(
            store
                .claim_job(claim(&current, now))
                .await
                .expect("last claim"),
        );
        let lapsed = last.token.clone().expect("token").lease_expires_ms;
        assert!(
            !matches!(
                store
                    .claim_job(claim(&last, lapsed))
                    .await
                    .expect("takeover"),
                ClaimOutcome::Claimed { .. }
            ),
            "{backend}: an exhausted job is not claimable"
        );
        store
            .requeue_expired_running_jobs(lapsed + EXPIRED_LEASE_SWEEP_GRACE_MS)
            .await
            .expect("exhausted sweep");
        assert_eq!(
            job(dead.id.clone()).await.revision,
            last.revision,
            "{backend}"
        );
        store.maintain_jobs(lapsed).await.expect("upkeep");
        let settled = job(dead.id.clone()).await;
        assert_eq!(settled.state, JobState::Failed, "{backend}");
        assert_eq!(settled.failed_attempts, settled.attempt_limit, "{backend}");
        assert_eq!(
            settled.last_error_code.as_deref(),
            Some("execution_abandoned"),
            "{backend}"
        );
        // Every swept attempt ended `lease_expired`; the terminal one is the
        // job's failure, as for any exhausted job.
        let attempts = store.job_attempts(&dead.id).await.expect("attempts");
        for attempt in &attempts {
            let expected = if attempt.fence == last.fence {
                ("failed", "execution_abandoned")
            } else {
                ("lease_expired", "")
            };
            assert_eq!(
                attempt.outcome.as_deref(),
                Some(expected.0),
                "{backend}: {attempts:?}"
            );
            if attempt.fence == last.fence {
                assert_eq!(attempt.error_code.as_deref(), Some(expected.1), "{backend}");
            }
        }
    })
    .await;
}

// A fragment build budgets per waiter: leaving `running` through the sweep
// charges the waiter that took part in the lapsed attempt, through the same
// `background_fragment_interest_failed` trigger an ordinary retry uses.
#[tokio::test]
async fn expired_lease_sweep_charges_participating_fragment_waiters() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "expired-lease-fragment").await;
        let file = store.get_file(file_id).await.expect("file").expect("file");
        let (source, pipeline) = ("c".repeat(64), "d".repeat(64));
        let key = plurx_core::store::cluster_fragment_index_key(
            file_id, file.size, file.mtime, &source, &pipeline,
        )
        .expect("key");
        let outcome = store
            .enqueue_fragment_job(EnqueueFragmentJob {
                job: plurx_core::store::NewClusterFragmentIndexJob {
                    cache_key: key.clone(),
                    file_id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source,
                    pipeline_sha256: pipeline,
                    priority: "normal".into(),
                    trigger: "background".into(),
                    target_node_id: "node-a".into(),
                    not_before_ms: 1_000,
                    created_at_ms: 1_000,
                },
                analysis_request: None,
                repair: false,
                now_ms: 1_000,
            })
            .await
            .expect("admit fragment build");
        let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
            panic!("{backend}: not accepted: {outcome:?}")
        };
        let mut now = 1_001;
        for round in 1..=2_i64 {
            let current = store
                .background_job(&job_id)
                .await
                .expect("job")
                .expect("job");
            let ClaimOutcome::Claimed { job: owned } = store
                .claim_job(ClaimJob {
                    job_id: job_id.clone(),
                    expected_revision: current.revision,
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::FragmentIndexBuild,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                })
                .await
                .expect("claim")
            else {
                panic!("{backend}: round {round} not claimed")
            };
            let lease = owned.token.as_ref().expect("token").lease_expires_ms;
            now = lease + EXPIRED_LEASE_SWEEP_GRACE_MS;
            store
                .requeue_expired_running_jobs(now)
                .await
                .expect("sweep");
            let swept = store
                .background_job(&job_id)
                .await
                .expect("job")
                .expect("job");
            assert_eq!(swept.state, JobState::Queued, "{backend}: round {round}");
            assert_eq!(swept.fence, owned.fence + 1, "{backend}");
            assert_eq!(swept.failed_attempts, round, "{backend}");
            // The domain row projects the participating waiter's own budget.
            let domain = store
                .cluster_fragment_index_job(&key, "node-a")
                .await
                .expect("domain row")
                .expect("domain row");
            assert_eq!(domain.state, "queued", "{backend}");
            assert_eq!(
                domain.attempts, round,
                "{backend}: waiter charged once per lapse"
            );
            assert_eq!(
                domain.attempt_errors,
                vec!["lease_expired"; round as usize].join(","),
                "{backend}"
            );
            let attempt = store
                .job_attempts(&job_id)
                .await
                .expect("attempts")
                .into_iter()
                .find(|attempt| attempt.fence == owned.fence)
                .expect("lapsed attempt");
            assert_eq!(
                attempt.outcome.as_deref(),
                Some("lease_expired"),
                "{backend}"
            );
            // A repeat pass charges nothing more.
            store
                .requeue_expired_running_jobs(now)
                .await
                .expect("repeat sweep");
            let again = store
                .cluster_fragment_index_job(&key, "node-a")
                .await
                .expect("domain row")
                .expect("domain row");
            assert_eq!(again.attempts, round, "{backend}");
            now += 1;
        }
    })
    .await;
}

/// One complete-output preparation per output. Playbacks of the same output
/// carry different candidate catalogs (binding generation, presentation
/// target revision); a later one joins the queued job instead of conflicting,
/// and hands it its newer catalog while no worker has claimed it.
#[tokio::test]
async fn a_later_playback_joins_one_output_preparation_and_refreshes_its_catalog() {
    for_each_backend(|store, backend| async move {
        let (_, file_id) = seed_file(&store, "output-catalog").await;
        let intent = EncodedOutputIntent {
            target_node_id: "node-a".into(),
            target_height: 360,
            requested_height: Some(360),
            copy_for_burn: None,
            audio_index: None,
            audio_offset_ms: 0,
            audio_claim: plurx_core::playback::audio::AudioClaim {
                muxed_copy: None,
                hls_truehd_sample_entry: None,
                decoders: vec!["aac".into()],
                sinks: vec![],
            },
            audio_delivery: plurx_core::playback::audio::AudioDelivery {
                source_index: None,
                action: plurx_core::playback::audio::AudioAction::None,
                downmix: None,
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
        let payload = |generation: i64, scratch_bytes: i64| JobPayload::EncodedOutputPrepare {
            encoded_output_version: 1,
            file_id,
            source_generation: "source:1".into(),
            source_size: 10_000,
            source_mtime: 1,
            source_object_version: "object:1".into(),
            policy_generation: "policy:1".into(),
            intent: intent.clone(),
            candidate_catalog: Some(serde_json::json!({ "binding": { "generation": generation } })),
            scratch_bytes,
            reason: "recent_demand".into(),
        };
        let key = "output-catalog-key".to_owned();
        let enqueue = |id: &str, playback: &str, payload: JobPayload| EnqueueJob {
            id: id.to_owned(),
            payload,
            dedupe_key: key.clone(),
            priority: 1,
            not_before_ms: 1000,
            now_ms: 1000,
            request: JobRequest {
                scope: "encoded_output_prepare".into(),
                request_id: format!("{key}:{playback}"),
                request_digest: "d".repeat(64),
                consumer_kind: "encoded_output".into(),
                consumer_ref: file_id.to_string(),
                target_node_id: Some("node-a".into()),
                deadline_ms: None,
                retain_identity: false,
            },
        };
        let first = uuid::Uuid::new_v4().to_string();
        assert!(
            matches!(
                store.enqueue_job(enqueue(&first, "a", payload(74, 1000))).await.expect("first"),
                EnqueueOutcome::Accepted { ref job_id, .. } if *job_id == first
            ),
            "{backend}"
        );
        let second = uuid::Uuid::new_v4().to_string();
        match store
            .enqueue_job(enqueue(&second, "b", payload(76, 1000)))
            .await
            .expect("second")
        {
            EnqueueOutcome::Accepted { job_id, .. } => {
                assert_eq!(
                    job_id, first,
                    "{backend}: the later playback joins the queued job"
                );
            }
            other => panic!("{backend}: a catalog-only difference must join, got {other:?}"),
        }
        assert!(
            store
                .background_job(&second)
                .await
                .expect("lookup")
                .is_none(),
            "{backend}"
        );
        assert!(
            matches!(
                store
                    .enqueue_job(enqueue(
                        &uuid::Uuid::new_v4().to_string(),
                        "c",
                        payload(76, 2000)
                    ))
                    .await
                    .expect("other output"),
                EnqueueOutcome::Conflict
            ),
            "{backend}: a different output under the same key still conflicts"
        );

        let before = store
            .background_job(&first)
            .await
            .expect("job")
            .expect("row");
        let refresh = |payload: JobPayload, now_ms: i64| RefreshOutputJobCatalog {
            job_id: first.clone(),
            dedupe_key: key.clone(),
            payload,
            now_ms,
        };
        assert!(
            !store
                .refresh_output_job_catalog(refresh(payload(76, 2000), 1001))
                .await
                .expect("refresh"),
            "{backend}: a different output is never swapped in"
        );
        assert!(
            store
                .refresh_output_job_catalog(refresh(payload(76, 1000), 1001))
                .await
                .expect("refresh"),
            "{backend}"
        );
        let refreshed = store
            .background_job(&first)
            .await
            .expect("job")
            .expect("row");
        assert_eq!(refreshed.revision, before.revision + 1, "{backend}");
        assert_eq!(refreshed.state, JobState::Queued, "{backend}");
        match &refreshed.supported_payload().expect("payload") {
            JobPayload::EncodedOutputPrepare {
                candidate_catalog, ..
            } => assert_eq!(
                candidate_catalog,
                &Some(serde_json::json!({ "binding": { "generation": 76 } })),
                "{backend}"
            ),
            other => panic!("{backend}: {other:?}"),
        }
        assert!(
            !store
                .refresh_output_job_catalog(refresh(payload(76, 1000), 1002))
                .await
                .expect("same"),
            "{backend}: an unchanged catalog writes nothing"
        );

        let stale = store
            .claim_job(ClaimJob {
                job_id: first.clone(),
                expected_revision: before.revision,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::EncodedOutputPrepare,
                payload_version: 1,
                now_ms: 1003,
                dispatched_at_ms: 1003,
            })
            .await
            .expect("stale claim");
        assert!(
            !matches!(stale, ClaimOutcome::Claimed { .. }),
            "{backend}: a claim read against the old payload must lose"
        );
        let claimed = match store
            .claim_job(ClaimJob {
                job_id: first.clone(),
                expected_revision: refreshed.revision,
                node_id: "node-a".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::EncodedOutputPrepare,
                payload_version: 1,
                now_ms: 1004,
                dispatched_at_ms: 1004,
            })
            .await
            .expect("claim")
        {
            ClaimOutcome::Claimed { job } => job,
            other => panic!("{backend}: claim {other:?}"),
        };
        assert!(
            !store
                .refresh_output_job_catalog(refresh(payload(80, 1000), 1005))
                .await
                .expect("running"),
            "{backend}: a claimed job keeps the catalog it restores from"
        );
        let running = store
            .background_job(&first)
            .await
            .expect("job")
            .expect("row");
        assert_eq!(running.revision, claimed.revision, "{backend}");
    })
    .await;
}

/// A restarted boot binds a full-digest asset unconfirmed: an unproved core
/// withholds every durable product until the background re-proof confirms,
/// another digest retires the asset into a new epoch, and a gone source
/// discards only that boot's unproved cores. Same SQL on every
/// backend, so the replicated store must agree with SQLite.
#[tokio::test]
async fn unconfirmed_bindings_confirm_or_retire_on_every_backend() {
    use plurx_core::store::{
        subtitle_translation::{SourceProofKind, SourceRevision, TranslationProfile},
        subtitle_translation_mutation::{TranslationAction, TranslationMutation},
        subtitle_translation_publication::{BindTranslationSource, ConfirmTranslationSource},
        subtitle_translation_read::{TranslationQuery, TranslationRead},
        subtitle_translation_settings::{
            settings_revision, TranslationSettings, TranslationSettingsWrite,
        },
    };
    for_each_backend(|store, backend| async move {
        let (first_boot, next_boot) = (uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string());
        let (_, id) = seed_file(&store, "unconfirmed-translation").await;
        let user = store
            .create_user("unconfirmed-admin", "hash", true)
            .await
            .expect("admin");
        let file = store.get_file(id).await.expect("file").expect("file");
        store
            .upsert_file(
                file.item_id,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &plurx_core::domain::ProbeResult {
                    raw_json: Some("{}".into()),
                    duration_ms: Some(61000),
                    ..Default::default()
                },
            )
            .await
            .expect("complete probe");
        let settings_id = uuid::Uuid::new_v4().to_string();
        store
            .write_translation_settings(TranslationSettingsWrite {
                user_id: user.id,
                request_id: settings_id.clone(),
                request_digest: "1".repeat(64),
                intent_expires_at_ms: 300000,
                now_ms: 1000,
                expected_revision: settings_revision(None).expect("absent"),
                expected_raw: None,
                settings: TranslationSettings {
                    version: 1,
                    revision: settings_id,
                    enabled: true,
                    model_id: None,
                    profile_id: None,
                    preferred_spoken_language: None,
                },
            })
            .await
            .expect("settings");
        store
            .put_setting("subtitles.ai.v1", r#"{"version":1,"download_match":true,"translate_text":true,"from_audio":true,"ahead_of_time":false,"who":"admins","quality":"balanced"}"#)
            .await
            .expect("AI subtitles from audio on");
        let profile = TranslationProfile {
            task: Default::default(),
            version: 1,
            model_id: "small".into(),
            model_sha256: "a".repeat(64),
            adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
            pipeline_revision: "translation-window-v1".into(),
            core_ms: 30000,
            left_context_ms: 5000,
            right_context_ms: 5000,
            timeline_contract: "source-audio-clock-v1".into(),
        };
        let source = SourceRevision {
            file_id: id,
            source_size: file.size,
            source_mtime: file.mtime,
        };
        let read = |query, now_ms| {
            let store = store.clone();
            async move {
                store
                    .read_subtitle_translation(TranslationRead {
                        user_id: 0,
                        now_ms,
                        query,
                    })
                    .await
                    .expect("service read")
            }
        };
        let claim = |job_id: String, boot: String, now_ms: i64| {
            let store = store.clone();
            async move {
                let job = store.background_job(&job_id).await.expect("job").expect("job");
                match store
                    .claim_artifact_job(ClaimJob {
                        job_id,
                        expected_revision: job.revision,
                        node_id: "worker".into(),
                        boot_id: boot,
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: JobKind::SubtitleTranslationPrepare,
                        payload_version: 1,
                        now_ms,
                        dispatched_at_ms: now_ms,
                    })
                    .await
                    .expect("claim")
                {
                    ClaimOutcome::Claimed { job } => *job,
                    other => panic!("{other:?}"),
                }
            }
        };
        let bind = |job: BackgroundJob, key: String, identity: &'static str, unconfirmed: bool, now_ms: i64| {
            let store = store.clone();
            async move {
                store
                    .bind_translation_source(BindTranslationSource {
                        token: job.token.clone().expect("token"),
                        source: job.supported_payload().expect("payload"),
                        source_sha256: key,
                        proof: SourceProofKind::Sha256,
                        content_sha256: None,
                        resolved_language: None,
                        unconfirmed,
                        local_identity: identity.into(),
                        now_ms,
                    })
                    .await
                    .expect("bind")
            }
        };
        // Create an operation on audio `audio_index`, bind it under `key`
        // from the first boot, and re-prepare it on the next boot, which
        // binds unconfirmed. Returns the operation and its asset.
        let resumed = |audio_index: i64, key: String, now: i64| {
            let store = store.clone();
            let (profile, source) = (profile.clone(), source.clone());
            let (first_boot, next_boot) = (first_boot.clone(), next_boot.clone());
            async move {
                let accepted = store
                    .mutate_subtitle_translation(TranslationMutation {
                        user_id: user.id,
                        request_id: uuid::Uuid::new_v4().to_string(),
                        request_digest: "2".repeat(64),
                        intent_expires_at_ms: now + 300000,
                        now_ms: now,
                        action: TranslationAction::Create {
                            source,
                            profile,
                            audio_index,
                            spoken_language: "de".into(),
                            duration_ms: 61000,
                            target_node_id: "worker".into(),
                            playback_id: uuid::Uuid::new_v4().to_string(),
                            position_ms: 0,
                            playback_rate: 1.0,
                            paused: false,
                            finish: false,
                            continuity_id: None,
                        },
                    })
                    .await
                    .expect("create");
                assert_eq!(accepted["outcome"], "accepted", "{backend}: {accepted}");
                let operation = accepted["operation_id"].as_str().expect("op").to_owned();
                let job = claim(accepted["job_id"].as_str().expect("prep").into(), first_boot, now + 10).await;
                assert!(bind(job, key.clone(), "first-hashed", false, now + 20).await, "{backend}");
                let op = read(TranslationQuery::Operation { operation_id: operation.clone() }, now + 30).await.remove(0);
                let counter = |name: &str| op[name].as_str().expect("counter").parse::<i64>().expect("number");
                let moved = store
                    .mutate_subtitle_translation(TranslationMutation {
                        user_id: user.id,
                        request_id: uuid::Uuid::new_v4().to_string(),
                        request_digest: "3".repeat(64),
                        intent_expires_at_ms: now + 300000,
                        now_ms: now + 40,
                        action: TranslationAction::Retarget {
                            operation_id: operation.clone(),
                            expected_operation_epoch: counter("operation_epoch"),
                            expected_view_revision: counter("view_revision"),
                            expected_preparation_job_id: op["preparation_job_id"].as_str().expect("producer").into(),
                            expected_target_node_id: "worker".into(),
                            target_node_id: "worker".into(),
                        },
                    })
                    .await
                    .expect("retarget");
                assert_eq!(moved["outcome"], "accepted", "{backend}: {moved}");
                let job = claim(moved["job_id"].as_str().expect("replacement").into(), next_boot, now + 50).await;
                assert!(bind(job, key, "next-held", true, now + 60).await, "{backend}: unconfirmed bind");
                let asset = op["asset_id"].as_str().expect("asset").to_owned();
                (operation, asset)
            }
        };
        let confirm = |operation: &str, asset: &str, key: &str, sha256: Option<&str>, now_ms: i64| {
            let store = store.clone();
            let request = ConfirmTranslationSource {
                asset_id: asset.into(),
                operation_id: operation.into(),
                node_id: "worker".into(),
                boot_id: next_boot.clone(),
                local_identity: "next-held".into(),
                revision_key: key.into(),
                sha256: sha256.map(str::to_owned),
                now_ms,
            };
            async move { store.confirm_translation_source(request).await.expect("confirm") }
        };
        let mark = |asset: String, now_ms: i64| async move {
            read(TranslationQuery::SourceBinding { asset_id: asset, node_id: "worker".into() }, now_ms)
                .await
                .remove(0)["unconfirmed"]
                .clone()
        };

        // The matching digest confirms the binding.
        let key = "b".repeat(64);
        let (operation, asset) = resumed(0, key.clone(), 2000).await;
        assert_eq!(mark(asset.clone(), 2100).await, "bound", "{backend}");
        let promotable = read(
            TranslationQuery::Promotable { node_id: "worker".into(), boot_id: next_boot.clone() },
            2100,
        )
        .await;
        assert_eq!(promotable.len(), 1, "{backend}: {promotable:?}");
        assert_eq!(promotable[0]["expected_sha256"], key.as_str(), "{backend}");
        assert!(confirm(&operation, &asset, &key, Some(&key), 2200).await, "{backend}");
        assert!(mark(asset.clone(), 2300).await.is_null(), "{backend}: confirmed");
        let op = read(TranslationQuery::Operation { operation_id: operation.clone() }, 2300).await.remove(0);
        assert_eq!(op["asset_id"], asset.as_str(), "{backend}");

        // Another digest retires the asset and moves the operation's epoch.
        let key = "c".repeat(64);
        let (operation, asset) = resumed(1, key.clone(), 3000).await;
        assert!(confirm(&operation, &asset, &key, Some(&"d".repeat(64)), 3200).await, "{backend}");
        let op = read(TranslationQuery::Operation { operation_id: operation.clone() }, 3300).await.remove(0);
        assert!(op["asset_id"].is_null(), "{backend}: {op}");
        assert_eq!(op["operation_epoch"], "2", "{backend}");
        assert!(
            read(TranslationQuery::Asset { asset_id: asset.clone() }, 3300).await.is_empty(),
            "{backend}: retired"
        );

        // A gone source discards only what its boot published unconfirmed
        // (nothing here) and drops the binding; the asset stays. A sweep by
        // a later boot finds no unproved core to discard.
        let key = "e".repeat(64);
        let (operation, asset) = resumed(2, key.clone(), 4000).await;
        assert!(confirm(&operation, &asset, &key, None, 4200).await, "{backend}");
        let op = read(TranslationQuery::Operation { operation_id: operation.clone() }, 4300).await.remove(0);
        assert_eq!(op["asset_id"], asset.as_str(), "{backend}: {op}");
        store
            .discard_provisional_translation_sources(
                plurx_core::store::subtitle_translation_publication::DiscardProvisionalSources {
                    node_id: "worker".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    asset_id: None,
                    now_ms: 4400,
                },
            )
            .await
            .expect("sweep");
        assert!(
            !read(TranslationQuery::Asset { asset_id: asset.clone() }, 4500).await.is_empty(),
            "{backend}: the asset stays"
        );
    })
    .await;
}

/// One index build that servers wait for through their analysis requests,
/// while a delivery of the same index to each of them is already running.
struct AwaitedBuild {
    id: String,
    name: String,
    artifact: plurx_core::store::ClusterFragmentIndexArtifact,
    deliveries: std::collections::BTreeMap<String, JobToken>,
}

fn build_claim(job_id: &str, revision: i64, node: &str, kind: JobKind, now_ms: i64) -> ClaimJob {
    ClaimJob {
        job_id: job_id.into(),
        expected_revision: revision,
        node_id: node.into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind,
        payload_version: 1,
        now_ms,
        dispatched_at_ms: now_ms,
    }
}

async fn claimed_token(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    claim: ClaimJob,
) -> JobToken {
    match store.claim_job(claim).await.expect("claim") {
        ClaimOutcome::Claimed { job } => job.token.expect("token"),
        other => panic!("not claimed: {other:?}"),
    }
}

/// node-a builds the index for `nodes`, a delivery to each of them starts,
/// and only then do their requests queue the build this returns. That order
/// keeps each server's row mapped to the build, not to its delivery.
async fn awaited_build(
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    name: &str,
    nodes: &[&str],
) -> AwaitedBuild {
    use plurx_core::store::{NewAnalysisRequest, NewClusterFragmentIndexJob};
    let (_, file_id) = seed_file(store, name).await;
    let file = store.get_file(file_id).await.expect("file").expect("file");
    let source_sha256 = "a".repeat(64);
    let pipeline_digest = "b".repeat(64);
    let cache_key = plurx_core::store::cluster_fragment_index_key(
        file_id,
        file.size,
        file.mtime,
        &source_sha256,
        &pipeline_digest,
    )
    .expect("key");
    let mut first = String::new();
    for node in nodes {
        let outcome = store
            .enqueue_job(EnqueueJob {
                id: uuid::Uuid::new_v4().to_string(),
                payload: JobPayload::FragmentIndexBuild {
                    file_id,
                    source_generation: source_sha256.clone(),
                    source_size: file.size,
                    source_mtime: file.mtime,
                    source_sha256: source_sha256.clone(),
                    cache_key: cache_key.clone(),
                    pipeline_digest: pipeline_digest.clone(),
                },
                dedupe_key: format!("fragment:{cache_key}"),
                priority: 2,
                not_before_ms: 1_000,
                now_ms: 1_000,
                request: JobRequest {
                    scope: "user:1".into(),
                    request_id: format!("{name}-first-{node}"),
                    request_digest: "c".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: "first".into(),
                    target_node_id: Some((*node).into()),
                    deadline_ms: None,
                    retain_identity: true,
                },
            })
            .await
            .expect("first build");
        let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
            panic!("{name}: not accepted: {outcome:?}")
        };
        first = job_id;
    }
    let revision = store
        .background_job(&first)
        .await
        .expect("read")
        .expect("first build")
        .revision;
    let token = claimed_token(
        store,
        build_claim(
            &first,
            revision,
            "node-a",
            JobKind::FragmentIndexBuild,
            1_001,
        ),
    )
    .await;
    let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
        cache_key: cache_key.clone(),
        file_id,
        source_size: file.size,
        source_mtime: file.mtime,
        source_sha256: source_sha256.clone(),
        pipeline_sha256: pipeline_digest.clone(),
        blob_sha256: "d".repeat(64),
        bytes: 100,
        built_by_node_id: "node-a".into(),
        built_at_ms: 1_002,
    };
    assert!(matches!(
        store
            .publish_fragment_job(PublishFragmentJob {
                token,
                artifact: artifact.clone(),
                now_ms: 1_002,
            })
            .await
            .expect("first publication"),
        JobPublishOutcome::Published { .. }
    ));

    let mut deliveries = std::collections::BTreeMap::new();
    for intent in store.delivery_intents(1_003).await.expect("outbox") {
        let node = intent.target_node_id.clone();
        // Another build of the same test may still owe a delivery.
        if !nodes.contains(&node.as_str()) || !intent.artifact_key.ends_with(&cache_key) {
            continue;
        }
        let outcome = store
            .enqueue_delivery(intent, 1_003)
            .await
            .expect("schedule the delivery");
        let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
            panic!("{name}: delivery not accepted: {outcome:?}")
        };
        let token = claimed_token(
            store,
            build_claim(&job_id, 0, &node, JobKind::ArtifactHydrate, 1_004),
        )
        .await;
        deliveries.insert(node, token);
    }
    assert_eq!(deliveries.len(), nodes.len(), "{name}: a delivery each");

    for node in nodes {
        store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: format!("{name}-{node}"),
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".into(),
                pipeline_version: pipeline_digest.clone(),
                video_identity: String::new(),
                requested_generation: format!("{name}-generation"),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: (*node).into(),
                not_before_ms: 1_005,
                created_at_ms: 1_005,
            })
            .await
            .expect("request");
        let analysis = store
            .claim_analysis_request(node, 1_005, 2_005)
            .await
            .expect("claim the request")
            .expect("claimable request");
        assert!(
            store
                .submit_fragment_index_analysis(
                    &analysis,
                    &NewClusterFragmentIndexJob {
                        cache_key: cache_key.clone(),
                        file_id,
                        source_size: file.size,
                        source_mtime: file.mtime,
                        source_sha256: source_sha256.clone(),
                        pipeline_sha256: pipeline_digest.clone(),
                        priority: "normal".into(),
                        trigger: "background".into(),
                        target_node_id: (*node).into(),
                        not_before_ms: 1_006,
                        created_at_ms: 1_006,
                    },
                    1_006,
                )
                .await
                .expect("submit"),
            "{name}"
        );
    }
    let id = store
        .job_candidates(CandidateQuery {
            node_id: "node-b".into(),
            kinds: vec![JobKind::FragmentIndexBuild],
            after: None,
            now_ms: 1_007,
            limit: 8,
            admissible_only: false,
        })
        .await
        .expect("candidates")
        .jobs
        .into_iter()
        .find(|job| job.dedupe_key == format!("fragment:{cache_key}"))
        .unwrap_or_else(|| panic!("{name}: the requests queued a build"))
        .id;
    AwaitedBuild {
        id,
        name: name.into(),
        artifact,
        deliveries,
    }
}

impl AwaitedBuild {
    /// The delivery publishes on `node`, which answers that node's request.
    async fn deliver(
        &self,
        store: &std::sync::Arc<dyn plurx_core::store::Store>,
        node: &str,
        now_ms: i64,
    ) {
        assert!(matches!(
            store
                .publish_fragment_job(PublishFragmentJob {
                    token: self.deliveries[node].clone(),
                    artifact: self.artifact.clone(),
                    now_ms,
                })
                .await
                .expect("delivery publication"),
            JobPublishOutcome::Published { .. }
        ));
        let request = store
            .analysis_request(&format!("{}-{node}", self.name))
            .await
            .expect("read")
            .expect("request");
        assert_eq!(request.state, "ready", "{}: {node} is answered", self.name);
    }

    async fn job(&self, store: &std::sync::Arc<dyn plurx_core::store::Store>) -> BackgroundJob {
        store
            .background_job(&self.id)
            .await
            .expect("read")
            .expect("build")
    }

    /// The build, then `node`'s place in it and `node`'s index row.
    async fn state(
        &self,
        store: &std::sync::Arc<dyn plurx_core::store::Store>,
        node: &str,
    ) -> (JobState, String, String) {
        let request = format!("{}-{node}", self.name);
        let waiter = store
            .job_waiters(WaiterQuery {
                job_id: self.id.clone(),
                after: None,
                limit: 8,
            })
            .await
            .expect("waiters")
            .waiters
            .into_iter()
            .find(|waiter| waiter.request_id == request)
            .expect("the request's waiter");
        let row = store
            .cluster_fragment_index_job(&self.artifact.cache_key, node)
            .await
            .expect("read")
            .expect("index row");
        (self.job(store).await.state, waiter.state, row.state)
    }
}

/// Production, 2026-12-30: an index build waited 29 days for a request that
/// had already been answered, and nothing could end it.
#[tokio::test]
async fn a_delivery_that_answers_a_request_ends_its_queued_build() {
    for_each_backend(|store, backend| async move {
        let build = awaited_build(&store, "answered-alone", &["node-b"]).await;
        build.deliver(&store, "node-b", 1_010).await;
        assert_eq!(
            build.state(&store, "node-b").await,
            (JobState::Succeeded, "succeeded".into(), "ready".into()),
            "{backend}: nobody waits for the build"
        );
        let job = build.job(&store).await;
        let result: serde_json::Value =
            serde_json::from_str(job.result_ref.as_deref().expect("result")).expect("result");
        assert_eq!(result["artifact_kind"], "fragment_index", "{backend}");
        assert_eq!(result["node_id"], "node-b", "{backend}");
        assert_eq!(result["bytes"], 100, "{backend}");
        assert_eq!(job.fence, 0, "{backend}: it was never claimed");
    })
    .await;
}

/// A build stays queued while another server waits for it, and ending it
/// never reopens the row of a server that already has the index.
#[tokio::test]
async fn a_shared_build_ends_only_when_every_server_is_answered() {
    for_each_backend(|store, backend| async move {
        let build = awaited_build(&store, "answered-shared", &["node-b", "node-c"]).await;
        build.deliver(&store, "node-b", 1_010).await;
        assert_eq!(
            build.state(&store, "node-b").await,
            (JobState::Queued, "succeeded".into(), "ready".into()),
            "{backend}: node-b is done"
        );
        assert_eq!(
            build.state(&store, "node-c").await,
            (JobState::Queued, "pending".into(), "queued".into()),
            "{backend}: node-c still waits"
        );
        // An ordinary pass over the build rewrites the rows mapped to it.
        store.maintain_jobs(1_011).await.expect("maintenance");
        build.deliver(&store, "node-c", 1_012).await;
        for node in ["node-b", "node-c"] {
            assert_eq!(
                build.state(&store, node).await,
                (JobState::Succeeded, "succeeded".into(), "ready".into()),
                "{backend}: {node} has the index"
            );
        }
    })
    .await;
}

/// A request can be answered while its build runs. The build is then asked to
/// stop, as when its last waiter is cancelled; a shared one keeps running.
#[tokio::test]
async fn a_running_build_whose_request_was_answered_stops() {
    for_each_backend(|store, backend| async move {
        let run = |build: AwaitedBuild, store: std::sync::Arc<dyn plurx_core::store::Store>| async move {
            let revision = build.job(&store).await.revision;
            let claim = build_claim(
                &build.id,
                revision,
                "node-a",
                JobKind::FragmentIndexBuild,
                1_008,
            );
            let token = claimed_token(&store, claim).await;
            build.deliver(&store, "node-b", 1_010).await;
            (build, token)
        };
        let build = awaited_build(&store, "answered-running", &["node-b"]).await;
        let (build, mut token) = run(build, store.clone()).await;
        assert_eq!(
            build.state(&store, "node-b").await,
            (JobState::Cancelling, "succeeded".into(), "ready".into()),
            "{backend}: nobody waits for the run"
        );
        token.revision += 1;
        assert!(
            store
                .settle_job(SettleJob {
                    token,
                    settlement: JobSettlement::Cancel,
                    now_ms: 1_011,
                })
                .await
                .expect("stop"),
            "{backend}: the worker acknowledges"
        );
        assert_eq!(
            build.state(&store, "node-b").await,
            (JobState::Cancelled, "succeeded".into(), "ready".into()),
            "{backend}: the build ends and the answer stands"
        );

        let build = awaited_build(&store, "running-shared", &["node-b", "node-c"]).await;
        let (build, token) = run(build, store.clone()).await;
        assert_eq!(
            build.state(&store, "node-b").await,
            (JobState::Running, "succeeded".into(), "ready".into()),
            "{backend}: node-c still waits"
        );
        assert!(
            matches!(
                store
                    .publish_fragment_job(PublishFragmentJob {
                        token,
                        artifact: build.artifact.clone(),
                        now_ms: 1_011,
                    })
                    .await
                    .expect("publication"),
                JobPublishOutcome::Published { .. }
            ),
            "{backend}: the run publishes for node-c"
        );
        assert_eq!(
            build.state(&store, "node-b").await,
            (JobState::Succeeded, "succeeded".into(), "ready".into()),
            "{backend}: node-b keeps its answer"
        );
    })
    .await;
}

/// Builds stranded before v181 are ended when the trigger is added.
#[tokio::test]
async fn upgrading_ends_a_build_whose_request_was_already_answered() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("stranded.db");
    let open = || -> std::sync::Arc<dyn plurx_core::store::Store> {
        std::sync::Arc::new(super::SqliteStore::open(&path).expect("store"))
    };
    let store = open();
    let connection = rusqlite::Connection::open(&path).expect("connection");
    super::queue_fixture::source_extensions_fixture::rewind_empty_plex_to_v182(&connection);
    connection
        .execute_batch(
            // The lost Dolby Vision conversions are v182, above the trigger.
            "DROP TRIGGER dv_lost_conversions_library_delete;
             DROP TRIGGER dv_lost_conversions_item_delete;
             DROP TRIGGER dv_lost_conversions_file_delete;
             DROP TABLE dv_lost_conversions;
             DROP TRIGGER analysis_ready_settles_build_interest;
             PRAGMA user_version=180;",
        )
        .expect("v180 catalogue");
    drop(connection);
    let both = ["node-b", "node-c"];
    let alone = awaited_build(&store, "stranded-alone", &["node-b"]).await;
    alone.deliver(&store, "node-b", 1_010).await;
    let answered = awaited_build(&store, "stranded-answered", &both).await;
    for node in both {
        answered.deliver(&store, node, 1_010).await;
    }
    let shared = awaited_build(&store, "stranded-shared", &both).await;
    shared.deliver(&store, "node-b", 1_010).await;
    for build in [&alone, &answered, &shared] {
        let (job, waiter, _) = build.state(&store, "node-b").await;
        assert_eq!(
            (job, waiter.as_str()),
            (JobState::Queued, "pending"),
            "{}: stranded before the upgrade",
            build.name
        );
    }
    drop(store);
    let store = open();
    let done = (JobState::Succeeded, "succeeded".into(), "ready".into());
    assert_eq!(alone.state(&store, "node-b").await, done);
    for node in both {
        assert_eq!(answered.state(&store, node).await, done, "{node}");
    }
    assert_eq!(
        shared.state(&store, "node-b").await,
        (JobState::Queued, "succeeded".into(), "ready".into())
    );
    let (job, waiter, _) = shared.state(&store, "node-c").await;
    assert_eq!((job, waiter.as_str()), (JobState::Queued, "pending"));
}

/// A voter ends what was stranded when it adds the trigger, and opening the
/// store again changes nothing more.
#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_voter_upgrade_ends_a_build_whose_request_was_already_answered() {
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store: std::sync::Arc<dyn plurx_core::store::Store> =
        std::sync::Arc::new(open_contract_hiqlite_store(&cluster).await);
    let client = super::Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        super::CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("client");
    client
        .execute(
            "DROP TRIGGER analysis_ready_settles_build_interest",
            hiqlite::params!(),
        )
        .await
        .expect("older catalogue");
    let both = ["node-b", "node-c"];
    let build = awaited_build(&store, "stranded-voter", &both).await;
    for node in both {
        build.deliver(&store, node, 1_010).await;
    }
    let (job, waiter, _) = build.state(&store, "node-b").await;
    assert_eq!((job, waiter.as_str()), (JobState::Queued, "pending"));
    drop(store);
    let telemetry = cluster._root.path().join("ready-interest.db");
    let mut revisions = Vec::new();
    for _ in 0..2 {
        let store: std::sync::Arc<dyn plurx_core::store::Store> = std::sync::Arc::new(
            super::HiqliteAuthStore::open_or_migrate(client.clone(), &telemetry)
                .await
                .expect("voter installs the trigger"),
        );
        for node in both {
            assert_eq!(
                build.state(&store, node).await,
                (JobState::Succeeded, "succeeded".into(), "ready".into()),
                "{node}"
            );
        }
        revisions.push(build.job(&store).await.revision);
    }
    assert_eq!(revisions[0], revisions[1], "reopening changes nothing");
}

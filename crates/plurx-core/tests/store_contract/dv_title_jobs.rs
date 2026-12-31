//! The same source/attempt-fenced title lifecycle on every store backend.
#[path = "dv_title_probe_provenance.rs"]
mod probe_provenance;
use super::{for_each_backend, for_each_fresh_backend, seed_file};
use plurx_core::{
    domain::{DolbyVisionFacts, MediaFile, ProbeResult},
    scan::dv_title::{DvTitleStats, TitleConstant, PROBE_FIELD},
    store::{background_jobs::*, dv_title_jobs::*, Store},
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn encoder_class() -> plurx_core::transcode::dv_fel_qualification::EncoderClass {
    plurx_core::transcode::dv_fel_qualification::EncoderClass {
        family: "Vaapi".into(),
        gpu: "0x1002:0x15bf".into(),
        driver: "Mesa 26.0".into(),
        ffmpeg: "FFmpeg 8.0".into(),
    }
}

fn probe() -> ProbeResult {
    ProbeResult {
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(7),
            rpu_present: Some(true),
            ..Default::default()
        },
        raw_json: Some(r#"{"streams":[{"index":0,"codec_type":"video"}]}"#.into()),
        ..Default::default()
    }
}
fn stats() -> DvTitleStats {
    DvTitleStats {
        schema: 1,
        complete: true,
        decoded_frames: 2,
        valid_l1_frames: 2,
        missing_l1_frames: 0,
        invalid_l1_frames: 0,
        max_l1_pq: Some(3900),
        mastering_luminance: TitleConstant::Unknown,
        mastering_primaries: TitleConstant::Unknown,
        el_kind: TitleConstant::Unknown,
    }
}
pub(super) async fn reprobe(store: &Arc<dyn Store>, file: &MediaFile) {
    store
        .upsert_file(
            file.item_id,
            file.path.to_str().expect("path"),
            file.size,
            file.mtime,
            &probe(),
        )
        .await
        .expect("fresh ordinary probe");
}
async fn seed(store: &Arc<dyn Store>, name: &str) -> MediaFile {
    let (_, id) = seed_file(store, name).await;
    let file = store.get_file(id).await.expect("file").expect("file");
    reprobe(store, &file).await;
    store.get_file(id).await.expect("DV file").expect("DV file")
}
async fn demand(store: &Arc<dyn Store>, file: i64, scanner: &str) -> TitleDemand {
    store
        .dv_title_demands(scanner, 0, 1_000)
        .await
        .expect("demand")
        .into_iter()
        .find(|d| d.file_id == file)
        .expect("current source demands a title scan")
}
async fn bound(store: &Arc<dyn Store>, file: i64, scanner: &str) -> TitleDemand {
    let current = demand(store, file, scanner).await;
    store
        .bind_dv_title_demand(current.probe_revision, scanner, 1, 1_000)
        .await
        .expect("bind installed scanner");
    demand(store, file, scanner).await
}
async fn enqueue(
    store: &Arc<dyn Store>,
    demand: &TitleDemand,
    scanner: &str,
    now: i64,
) -> EnqueueOutcome {
    enqueue_at(store, demand, scanner, now, now).await
}
async fn enqueue_at(
    store: &Arc<dyn Store>,
    demand: &TitleDemand,
    scanner: &str,
    now: i64,
    not_before: i64,
) -> EnqueueOutcome {
    let identity = hex::encode(Sha256::digest(
        serde_json::to_vec(&(
            "dv-title-v1",
            demand.file_id,
            demand.probe_revision,
            scanner,
        ))
        .expect("request identity"),
    ));
    store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::DvTitleScan {
                file_id: demand.file_id,
                source_size: demand.source_size,
                source_mtime: demand.source_mtime,
                probe_revision: demand.probe_revision,
                scanner_digest: scanner.into(),
            },
            dedupe_key: format!("dv-title:{identity}"),
            priority: 0,
            not_before_ms: not_before,
            now_ms: now,
            request: JobRequest {
                scope: "dv-title".into(),
                request_id: identity.clone(),
                request_digest: identity,
                consumer_kind: "dv_title_scan".into(),
                consumer_ref: demand.file_id.to_string(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue title")
}
async fn claim(store: &Arc<dyn Store>, id: &str, now: i64) -> BackgroundJob {
    let candidate = store.background_job(id).await.expect("job").expect("job");
    let outcome = store
        .claim_job(ClaimJob {
            job_id: id.into(),
            expected_revision: candidate.revision,
            node_id: "title-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::DvTitleScan,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        })
        .await
        .expect("claim title");
    match outcome {
        ClaimOutcome::Claimed { job } => *job,
        other => panic!("expected title claim: {other:?}"),
    }
}
async fn active(
    store: &Arc<dyn Store>,
    file: i64,
    scanner: &str,
    now: i64,
) -> (TitleDemand, BackgroundJob) {
    let demand = bound(store, file, scanner).await;
    let EnqueueOutcome::Accepted { job_id, .. } = enqueue(store, &demand, scanner, now).await
    else {
        panic!("new title demand must enqueue");
    };
    let job = claim(store, &job_id, now).await;
    (demand, job)
}
fn publication(
    demand: &TitleDemand,
    job: &BackgroundJob,
    scanner: &str,
    now: i64,
) -> PublishTitleJob {
    PublishTitleJob {
        token: job.token.clone().expect("live attempt"),
        output: TitleOutput {
            file_id: demand.file_id,
            probe_revision: demand.probe_revision,
            source_size: demand.source_size,
            source_mtime: demand.source_mtime,
            scanner_digest: scanner.into(),
            stats: stats(),
        },
        m7: None,
        now_ms: now,
    }
}

#[tokio::test]
async fn title_publication_is_atomic_idempotent_and_never_self_enqueues() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-publish").await;
        let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
        let publish = publication(&demand, &job, &scanner, 1_001);
        assert!(
            matches!(
                store
                    .publish_dv_title_job(publish.clone())
                    .await
                    .expect("publish"),
                JobPublishOutcome::Published { .. }
            ),
            "{backend}"
        );
        assert!(
            matches!(
                store
                    .publish_dv_title_job(publish)
                    .await
                    .expect("idempotent replay"),
                JobPublishOutcome::AlreadyPublished { .. }
            ),
            "{backend}"
        );
        let stored = store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        let document: serde_json::Value = serde_json::from_str(&stored).expect("JSON");
        assert_eq!(
            document[PROBE_FIELD],
            serde_json::to_value(stats()).expect("stats"),
            "{backend}"
        );
        assert!(
            store
                .dv_title_demands(&scanner, 0, 1_000)
                .await
                .expect("settled demand")
                .is_empty(),
            "{backend}: attach must not create another generation"
        );
        assert_eq!(
            store
                .background_job(&job.id)
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Succeeded
        );
        assert_eq!(
            store
                .prometheus_store_snapshot("title-node", 2)
                .await
                .expect("resources")
                .background_jobs
                .source_io_reservations,
            0
        );
        reprobe(&store, &file).await;
        assert!(demand.probe_revision < demand_for(&store, file.id, &scanner).await);
    })
    .await;
}
#[tokio::test]
async fn maintenance_title_scan_waits_for_a_pending_index_pass_of_the_same_file() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let indexed = seed(&store, "title-waits-for-index").await;
        let other = seed(&store, "title-without-index").await;
        let pending = |store: Arc<dyn Store>, scanner: String| async move {
            store
                .dv_title_demands(&scanner, 0, 1_000)
                .await
                .expect("demands")
                .into_iter()
                .map(|demand| demand.file_id)
                .collect::<Vec<_>>()
        };
        let before = pending(Arc::clone(&store), scanner.clone()).await;
        assert!(
            before.contains(&indexed.id) && before.contains(&other.id),
            "{backend}"
        );
        store
            .enqueue_analysis_request(&plurx_core::store::NewAnalysisRequest {
                request_id: "title-ride-index".into(),
                file_id: indexed.id,
                source_size: indexed.size,
                source_mtime: indexed.mtime,
                component: "fragment_index".into(),
                pipeline_version: "b".repeat(64),
                video_identity: String::new(),
                requested_generation: "title-ride".into(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: "title-node".into(),
                not_before_ms: 1_000,
                created_at_ms: 1_000,
            })
            .await
            .expect("enqueue index pass");
        let during = pending(Arc::clone(&store), scanner.clone()).await;
        assert!(
            !during.contains(&indexed.id),
            "{backend}: the index pass's ride reads this title; a maintenance scan must wait"
        );
        assert!(
            during.contains(&other.id),
            "{backend}: other titles are unaffected"
        );
        let stale = store
            .dv_title_demands(&scanner, 0, 1_000 + 86_400_001)
            .await
            .expect("demands a day later")
            .into_iter()
            .map(|demand| demand.file_id)
            .collect::<Vec<_>>();
        assert!(
            stale.contains(&indexed.id),
            "{backend}: a pass queued for a day no longer holds the scan back"
        );
        let backed_off = seed(&store, "title-index-in-backoff").await;
        store
            .enqueue_analysis_request(&plurx_core::store::NewAnalysisRequest {
                request_id: "title-ride-index-backoff".into(),
                file_id: backed_off.id,
                source_size: backed_off.size,
                source_mtime: backed_off.mtime,
                component: "fragment_index".into(),
                pipeline_version: "b".repeat(64),
                video_identity: String::new(),
                requested_generation: "title-ride".into(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: "title-node".into(),
                not_before_ms: 600_000,
                created_at_ms: 1_000,
            })
            .await
            .expect("enqueue backed-off pass");
        assert!(
            pending(Arc::clone(&store), scanner.clone())
                .await
                .contains(&backed_off.id),
            "{backend}: a pass in retry backoff does not read now; the scan may"
        );
    })
    .await;
}

async fn demand_for(store: &Arc<dyn Store>, file: i64, scanner: &str) -> i64 {
    demand(store, file, scanner).await.probe_revision
}

#[tokio::test]
async fn title_manual_cancel_wins_publication_and_does_not_become_scheduler_yield() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-cancel").await;
        let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
        store
            .cancel_job(CancelJob {
                job_id: job.id.clone(),
                now_ms: 1_001,
            })
            .await
            .expect("cancel by ID");
        assert!(
            matches!(
                store
                    .publish_dv_title_job(publication(&demand, &job, &scanner, 1_002))
                    .await
                    .expect("cancel race"),
                JobPublishOutcome::LostOwnership
            ),
            "{backend}"
        );
        assert!(
            !store
                .settle_job(SettleJob {
                    token: job.token.expect("old token"),
                    settlement: JobSettlement::Yield {
                        error_code: Some("title_interrupted".into()),
                        not_before_ms: 1_003,
                        checkpoint: None
                    },
                    now_ms: 1_002,
                })
                .await
                .expect("stale yield rejected"),
            "{backend}"
        );
        assert!(
            store
                .dv_title_demands(&scanner, 0, 1_000)
                .await
                .expect("cancel suppression")
                .is_empty(),
            "{backend}"
        );
        assert_eq!(
            store
                .bind_dv_title_demand(demand.probe_revision, &scanner, 1, 1_000)
                .await
                .expect("idempotent scanner binding"),
            Some(demand.probe_revision),
        );
        assert!(store
            .dv_title_demands(&scanner, 0, 1_000)
            .await
            .expect("cancel remains suppressed")
            .is_empty());
        let stored = store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        assert!(!stored.contains(PROBE_FIELD), "{backend}");
        reprobe(&store, &file).await;
        assert!(
            demand.probe_revision < demand_for(&store, file.id, &scanner).await,
            "{backend}: explicit reprobe changes generation"
        );
    })
    .await;
}

/// A scanner verdict (`title_scan_refused`) fails the title job once, with
/// attempts to spare, and closes only that probe revision under that
/// scanner: a new scanner or a changed file demands the title again.
#[tokio::test]
async fn title_scan_refusal_settles_the_demand_until_the_source_or_scanner_changes() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-refused").await;
        let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
        assert!(
            store
                .settle_job(SettleJob {
                    token: job.token.clone().expect("token"),
                    settlement: JobSettlement::Fail {
                        error_code: "title_scan_refused".into(),
                    },
                    now_ms: 1_001,
                })
                .await
                .expect("verdict"),
            "{backend}"
        );
        let failed = store
            .background_job(&job.id)
            .await
            .expect("job")
            .expect("job");
        assert_eq!(failed.state, JobState::Failed, "{backend}");
        assert!(failed.failed_attempts < failed.attempt_limit, "{backend}");
        assert_eq!(
            failed.last_error_code.as_deref(),
            Some("title_scan_refused")
        );
        assert_eq!(
            store
                .job_overview(1_002, None)
                .await
                .expect("overview")
                .causes,
            vec![],
            "{backend}: a verdict about the file is not a failure to attend to"
        );
        let open = |scanner: String| {
            let store = Arc::clone(&store);
            async move {
                store
                    .dv_title_demands(&scanner, 0, 2_000)
                    .await
                    .expect("demands")
                    .into_iter()
                    .find(|d| d.file_id == file.id)
            }
        };
        assert!(
            open(scanner.clone()).await.is_none(),
            "{backend}: the refused revision is not scanned again by the same scanner"
        );
        assert!(
            open("b".repeat(64)).await.is_some(),
            "{backend}: a new scanner demands the title again"
        );
        reprobe(&store, &file).await;
        let reopened = open(scanner.clone()).await.expect("a changed file reopens");
        assert!(reopened.probe_revision > demand.probe_revision, "{backend}");
    })
    .await;
}

#[tokio::test]
async fn title_scheduler_yield_releases_resources_and_retains_exact_demand() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-yield").await;
        let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
        assert_eq!(
            store
                .prometheus_store_snapshot("title-node", 1)
                .await
                .expect("held resources")
                .background_jobs
                .source_io_reservations,
            1
        );
        assert!(
            store
                .settle_job(SettleJob {
                    token: job.token.clone().expect("token"),
                    settlement: JobSettlement::Yield {
                        error_code: Some("title_interrupted".into()),
                        not_before_ms: 2_000,
                        checkpoint: None
                    },
                    now_ms: 1_001,
                })
                .await
                .expect("yield"),
            "{backend}"
        );
        assert_eq!(
            store
                .prometheus_store_snapshot("title-node", 2)
                .await
                .expect("released resources")
                .background_jobs
                .source_io_reservations,
            0
        );
        assert_eq!(
            demand.probe_revision,
            demand_for(&store, file.id, &scanner).await,
            "{backend}"
        );
        let resumed = claim(&store, &job.id, 2_000).await;
        assert!(resumed.fence > job.fence, "{backend}");
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &job, &scanner, 2_001))
                .await
                .expect("stale preemption result"),
            JobPublishOutcome::LostOwnership
        ));
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &resumed, &scanner, 2_001))
                .await
                .expect("resumed publication"),
            JobPublishOutcome::Published { .. }
        ));
    })
    .await;
}

#[tokio::test]
async fn title_reprobe_and_scanner_aba_never_reuse_a_request_or_attach_old_results() {
    for_each_backend(|store, backend| async move {
        let scanner_a = "a".repeat(64);
        let scanner_b = "b".repeat(64);
        let file = seed(&store, "title-aba").await;
        let (first, first_job) = active(&store, file.id, &scanner_a, 1_000).await;
        let second = store
            .bind_dv_title_demand(first.probe_revision, &scanner_b, 2, 1_001)
            .await
            .expect("bind successor")
            .expect("successor revision");
        assert_eq!(
            store
                .bind_dv_title_demand(second, &scanner_a, 1, 1_002)
                .await
                .expect("refuse downgrade"),
            None,
            "{backend}: the old A cannot reclaim its binding"
        );
        let third_revision = store
            .bind_dv_title_demand(second, &scanner_a, 3, 1_002)
            .await
            .expect("bind a new release with A's bytes")
            .expect("third revision");
        let third = demand(&store, file.id, &scanner_a).await;
        assert_eq!(third.probe_revision, third_revision);
        assert!(
            first.probe_revision < second && second < third.probe_revision,
            "{backend}: revisions increase even when scanner bytes repeat"
        );
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&first, &first_job, &scanner_a, 1_001))
                .await
                .expect("scanner supersession"),
            JobPublishOutcome::LostOwnership
        ));
        let EnqueueOutcome::Accepted { job_id, .. } =
            enqueue(&store, &third, &scanner_a, 40_000).await
        else {
            panic!("{backend}: reused stale scanner-A request");
        };
        let current = claim(&store, &job_id, 40_000).await;
        reprobe(&store, &file).await;
        assert!(
            third.probe_revision < demand_for(&store, file.id, &scanner_a).await,
            "{backend}: identical facts are still a new ordinary probe"
        );
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&third, &current, &scanner_a, 40_001))
                .await
                .expect("reprobe supersession"),
            JobPublishOutcome::LostOwnership
        ));
        assert!(!store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe")
            .contains(PROBE_FIELD));
        store.delete_files(&[file.id]).await.expect("delete source");
        let replacement = store
            .upsert_file(
                file.item_id,
                file.path.to_str().expect("path"),
                file.size,
                file.mtime,
                &probe(),
            )
            .await
            .expect("reinsert same source snapshot");
        assert!(
            third.probe_revision < demand_for(&store, replacement, &scanner_a).await,
            "{backend}: delete/reinsert must not reuse demand identity"
        );
    })
    .await;
}

#[tokio::test]
async fn standalone_title_finishes_after_store_reopen_with_a_new_worker_boot() {
    let dir = tempfile::tempdir().expect("standalone data directory");
    let path = dir.path().join("title.sqlite");
    let open = || -> Arc<dyn Store> {
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("open standalone store"))
    };
    let scanner = "a".repeat(64);
    let (demand, old) = {
        let store = open();
        let file = seed_playback(&store, "title-worker-restart").await;
        let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
        assert!(store
            .request_dv_fel_variant(file.id, &playback_recipe(&demand))
            .await
            .expect("retain exact pending recipe"));
        (demand, job)
    };
    let store = open();
    let now = old.token.as_ref().expect("original lease").lease_expires_ms;
    let listed = store
        .dv_title_demands(&scanner, 0, now)
        .await
        .expect("discovery after boot");
    assert!(listed
        .iter()
        .any(|d| d.active_job_id.as_ref() == Some(&old.id)));
    let replacement = claim(&store, &old.id, now).await;
    assert!(replacement.fence > old.fence);
    assert!(matches!(
        store
            .publish_dv_title_job(publication(&demand, &old, &scanner, now + 1))
            .await
            .expect("old publication"),
        JobPublishOutcome::LostOwnership
    ));
    assert!(matches!(
        store
            .publish_dv_title_job(publication(&demand, &replacement, &scanner, now + 2))
            .await
            .expect("replacement publication"),
        JobPublishOutcome::Published { .. }
    ));
    let attempts = store
        .job_attempts(&old.id)
        .await
        .expect("retained attempts");
    assert_eq!(attempts.len(), 2);
    assert!(attempts
        .iter()
        .any(|a| a.fence == old.fence && a.outcome.as_deref() == Some("lease_expired")));
}

#[tokio::test]
async fn title_demand_and_manual_cancel_suppression_survive_store_reopen() {
    let dir = tempfile::tempdir().expect("durable store fixture");
    let path = dir.path().join("titles.sqlite");
    let scanner = "a".repeat(64);
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("open"));
    let file = seed(&store, "title-restart").await;
    let first = bound(&store, file.id, &scanner).await;
    drop(store);
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("reopen pending"));
    assert_eq!(
        first.probe_revision,
        demand_for(&store, file.id, &scanner).await
    );
    let (current, job) = active(&store, file.id, &scanner, 1_000).await;
    store
        .cancel_job(CancelJob {
            job_id: job.id,
            now_ms: 1_001,
        })
        .await
        .expect("cancel");
    drop(store);
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("reopen cancelled"));
    assert!(store
        .dv_title_demands(&scanner, 0, 1_000)
        .await
        .expect("suppressed")
        .is_empty());
    assert_eq!(
        store
            .bind_dv_title_demand(current.probe_revision, &scanner, 1, 1_000)
            .await
            .expect("same scanner"),
        Some(current.probe_revision)
    );
    assert!(store
        .dv_title_demands(&scanner, 0, 1_000)
        .await
        .expect("still suppressed")
        .is_empty());
}

#[tokio::test]
async fn admin_title_priority_preserves_retry_timing_and_selects_the_exact_job() {
    for_each_fresh_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let ordinary = seed(&store, "ordinary-title").await;
        let expedited = seed(&store, "expedited-title").await;
        let normal_demand = bound(&store, ordinary.id, &scanner).await;
        let demand = bound(&store, expedited.id, &scanner).await;
        assert!(matches!(
            enqueue(&store, &normal_demand, &scanner, 1_001).await,
            EnqueueOutcome::Accepted { .. }
        ));
        let EnqueueOutcome::Accepted { job_id, .. } =
            enqueue_at(&store, &demand, &scanner, 1_002, 2_000).await
        else {
            panic!("{backend}: expected queued title");
        };
        let baseline = store
            .background_job(&job_id)
            .await
            .expect("job lookup")
            .expect("job");
        assert!(store
            .prioritize_enhancement_job(&job_id, 1_500)
            .await
            .expect("promote"));
        assert_eq!(
            store
                .enhancement_job_priority(&job_id)
                .await
                .expect("read preference"),
            Some(true)
        );
        assert!(store
            .prioritize_enhancement_job(&job_id, 1_600)
            .await
            .expect("repeat"));
        let promoted = store
            .background_job(&job_id)
            .await
            .expect("job lookup")
            .expect("job");
        assert_eq!(promoted.priority, baseline.priority);
        assert_eq!(promoted.revision, baseline.revision);
        assert_eq!(promoted.updated_at_ms, baseline.updated_at_ms);
        assert_eq!(promoted.not_before_ms, 2_000);
        assert_eq!(promoted.failed_attempts, 0);
        assert!(promoted.token.is_none());
        assert!(store
            .prioritized_enhancement_jobs("title-node", "", 1_999)
            .await
            .expect("priority page")
            .is_empty());
        assert_eq!(
            store
                .prioritized_enhancement_jobs("title-node", "", 2_000)
                .await
                .expect("priority page"),
            vec![PrioritizedEnhancementJob {
                id: job_id.clone(),
                file_id: expedited.id,
                kind: JobKind::DvTitleScan
            }]
        );
        assert!(store
            .prioritized_enhancement_jobs("title-node", &job_id, 2_000)
            .await
            .expect("past priority job")
            .is_empty());
        let running = claim(&store, &job_id, 2_000).await;
        assert_eq!(
            store
                .enhancement_job_priority(&job_id)
                .await
                .expect("read preference after claim"),
            Some(false)
        );
        assert!(!store
            .prioritize_enhancement_job(&job_id, 2_001)
            .await
            .expect("repeat after claim"));
        let after_claim = store
            .background_job(&job_id)
            .await
            .expect("job lookup")
            .expect("job");
        assert_eq!(after_claim.priority, baseline.priority);
        assert_eq!(after_claim.revision, running.revision);
        assert_eq!(after_claim.token, running.token);
    })
    .await;
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn queued_title_remains_visible_before_replica_priority_schema_arrives() {
    let _case = super::HIQLITE_CASE.lock().await;
    let cluster = super::ContractCluster::start().await;
    let store: Arc<dyn Store> = Arc::new(super::open_contract_hiqlite_store(&cluster).await);
    let scanner = "a".repeat(64);
    let file = seed(&store, "title-priority-rollout").await;
    let demand = bound(&store, file.id, &scanner).await;
    let EnqueueOutcome::Accepted { job_id, .. } = enqueue(&store, &demand, &scanner, 1_001).await
    else {
        panic!("expected queued title");
    };
    let client = super::Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        super::CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("connect isolated reader");
    // Recreate the preceding additive catalogue on this disposable cluster.
    client
        .execute(
            "DROP TABLE background_job_admin_priorities",
            hiqlite::params!(),
        )
        .await
        .expect("preference table removed");
    let reader = super::HiqliteAuthStore::open(
        client,
        &cluster._root.path().join("priority-reader-telemetry.db"),
    )
    .await
    .expect("open without schema migrations");
    assert!(reader
        .background_job(&job_id)
        .await
        .expect("job lookup")
        .is_some());
    assert_eq!(
        reader
            .enhancement_job_priority(&job_id)
            .await
            .expect("read capability"),
        None
    );
    assert!(!reader
        .prioritize_enhancement_job(&job_id, 1_002)
        .await
        .expect("prioritize unavailable"));
    assert!(reader
        .prioritized_enhancement_jobs("title-node", "", 1_002)
        .await
        .expect("priority poll")
        .is_empty());

    let _voter = super::open_contract_hiqlite_store(&cluster).await;
    assert_eq!(
        reader
            .enhancement_job_priority(&job_id)
            .await
            .expect("read capability after migration"),
        Some(false)
    );
    assert!(reader
        .prioritize_enhancement_job(&job_id, 1_003)
        .await
        .expect("prioritize available"));
    assert_eq!(
        reader
            .enhancement_job_priority(&job_id)
            .await
            .expect("read marked preference"),
        Some(true)
    );
}

#[tokio::test]
async fn title_priority_observation_requires_live_higher_priority_same_node_work() {
    use plurx_core::store::background_jobs_probe::{generation, ProbeCoordinator};
    for_each_fresh_backend(|store, backend| async move {
        // One background reader per node beside the live slot: the numbers this
        // contract was written against.
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("source readers per root");
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-priority").await;
        let demand = bound(&store, file.id, &scanner).await;
        let EnqueueOutcome::Accepted { job_id, .. } =
            enqueue(&store, &demand, &scanner, 1_000).await
        else {
            panic!("{backend}: expected queued title");
        };
        assert!(store
            .prioritize_enhancement_job(&job_id, 1_000)
            .await
            .expect("prioritize the queued job"));
        let title = claim(&store, &job_id, 1_000).await;
        assert_eq!(
            title.priority, 0,
            "{backend}: scheduling preference leaves running priority intact"
        );
        let plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) = store
            .acquire_lease("repair:probe", "coordinator", 1_000, 60_000)
            .await
            .expect("lease")
        else {
            panic!("coordinator");
        };
        let coordinator = ProbeCoordinator::from_lease(&lease);
        let mut ids = Vec::new();
        for (priority, target) in [(1, None), (0, None), (1, Some("other-node"))] {
            let id = uuid::Uuid::new_v4().to_string();
            assert!(matches!(
                store
                    .enqueue_job(EnqueueJob {
                        id: id.clone(),
                        payload: JobPayload::MediaProbe {
                            file_id: file.id,
                            source_generation: generation(
                                file.id,
                                file.size,
                                file.mtime,
                                &coordinator,
                                &scanner
                            ),
                            source_size: file.size,
                            source_mtime: file.mtime,
                            probe_digest: scanner.clone(),
                            coordinator: coordinator.clone(),
                        },
                        dedupe_key: format!("title-priority-probe:{id}"),
                        priority,
                        not_before_ms: 1_000,
                        now_ms: 1_000,
                        request: JobRequest {
                            scope: "title-priority".into(),
                            request_id: id.clone(),
                            request_digest: "b".repeat(64),
                            consumer_kind: "probe".into(),
                            consumer_ref: id.clone(),
                            target_node_id: target.map(str::to_owned),
                            deadline_ms: None,
                            retain_identity: false,
                        },
                    })
                    .await
                    .expect("enqueue ordinary probe"),
                EnqueueOutcome::Accepted { .. }
            ));
            ids.push(id);
        }
        for (index, id) in ids.iter().enumerate() {
            assert_eq!(
                store
                    .probe_can_preempt_title(
                        id,
                        &title.id,
                        if index == 2 {
                            "other-node"
                        } else {
                            "title-node"
                        },
                        1_001,
                    )
                    .await
                    .expect("priority observation"),
                index == 0,
                "{backend}: candidate {index}"
            );
        }
        // MediaProbe is unassigned execution: a waiter's target is its
        // consumer, not a job executor constraint. The title's actual owner
        // may still execute that same readable source for a remote consumer.
        assert!(store
            .probe_can_preempt_title(&ids[2], &title.id, "title-node", 1_001)
            .await
            .expect("remote consumer does not restrict unassigned execution"));
        // The title owns the single background-reader slot. Another ordinary
        // probe cannot manufacture a concurrent blocker by claiming that slot.
        let ordinary_claim = store
            .claim_job(ClaimJob {
                job_id: ids[1].clone(),
                expected_revision: 0,
                node_id: "title-node".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::MediaProbe,
                payload_version: 1,
                now_ms: 1_002,
                dispatched_at_ms: 1_002,
            })
            .await
            .expect("ordinary background reader claim");
        assert!(
            matches!(ordinary_claim, ClaimOutcome::Contended),
            "{backend}: title already owns the background-reader slot: {ordinary_claim:?}"
        );
        // Attest actual live fragment demand through the production viewer
        // bridge. It may use the reserved second reader slot alongside title
        // work, and must conservatively prevent preemption for another probe.
        let source = "c".repeat(64);
        let key = plurx_core::store::cluster_fragment_index_key(
            file.id, file.size, file.mtime, &source, &scanner,
        )
        .expect("live fragment key");
        let outcome = store
            .enqueue_fragment_job(
                plurx_core::store::background_jobs_fragment_admission::EnqueueFragmentJob {
                    job: plurx_core::store::NewClusterFragmentIndexJob {
                        cache_key: key.clone(),
                        file_id: file.id,
                        source_size: file.size,
                        source_mtime: file.mtime,
                        source_sha256: source,
                        pipeline_sha256: scanner,
                        priority: "foreground".into(),
                        trigger: "foreground".into(),
                        target_node_id: "title-node".into(),
                        not_before_ms: 1_002,
                        created_at_ms: 1_002,
                    },
                    analysis_request: None,
                    repair: false,
                    now_ms: 1_002,
                },
            )
            .await
            .expect("enqueue live fragment reader");
        let EnqueueOutcome::Accepted { job_id, .. } = outcome else {
            panic!("{backend}: live fragment admission: {outcome:?}");
        };
        let viewer = store
            .create_user("title-priority-viewer", "hash", false)
            .await
            .expect("live viewer");
        assert!(store
            .join_artifact_viewer(plurx_core::store::ArtifactViewerInterest {
                cache_key: key,
                file_id: file.id,
                target_node_id: "title-node".into(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: viewer.id,
                },
                playback_id: "title-priority-playback".into(),
                now_ms: 1_002,
            })
            .await
            .expect("attest live fragment demand"));
        let candidate = store
            .background_job(&job_id)
            .await
            .expect("live fragment job")
            .expect("live fragment job");
        let outcome = store
            .claim_job(ClaimJob {
                job_id,
                expected_revision: candidate.revision,
                node_id: "title-node".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: 1_002,
                dispatched_at_ms: 1_002,
            })
            .await
            .expect("live resource reader claim");
        let ClaimOutcome::Claimed { job: blocker } = outcome else {
            panic!("{backend}: live blocker claim: {outcome:?}");
        };
        assert!(
            !store
                .probe_can_preempt_title(&ids[0], &title.id, "title-node", 1_003)
                .await
                .expect("blocked probe cannot preempt"),
            "{backend}"
        );
        assert!(store
            .settle_job(SettleJob {
                token: blocker.token.expect("blocker token"),
                now_ms: 1_004,
                settlement: JobSettlement::Yield {
                    error_code: None,
                    checkpoint: None,
                    not_before_ms: 5_000
                },
            })
            .await
            .expect("release blocker"));
        assert!(
            store
                .probe_can_preempt_title(&ids[0], &title.id, "title-node", 1_005)
                .await
                .expect("runnable again"),
            "{backend}"
        );
        store
            .release_lease(&lease, 1_006)
            .await
            .expect("coordinator offline");
        assert!(
            !store
                .probe_can_preempt_title(&ids[0], &title.id, "title-node", 1_007)
                .await
                .expect("offline probe cannot preempt"),
            "{backend}"
        );
        assert!(
            !store
                .probe_can_preempt_title(&ids[0], &title.id, "other-node", 1_007)
                .await
                .expect("other executor"),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_fel_verdict_lives_with_the_title_facts_and_goes_stale_with_its_identity() {
    use plurx_core::transcode::dv_fel_qualification::{self as q, FelVerdict};
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let (_, id) = seed_file(&store, "title-fel-verdict").await;
        let file = store.get_file(id).await.expect("file").expect("file");
        let mut fel = probe();
        fel.dolby_vision.el_present = Some(true);
        store
            .upsert_file(
                file.item_id,
                file.path.to_str().expect("path"),
                file.size,
                file.mtime,
                &fel,
            )
            .await
            .expect("FEL probe");
        let file = store.get_file(id).await.expect("file").expect("file");
        let (scanned, job) = active(&store, file.id, &scanner, 1_000).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&scanned, &job, &scanner, 1_001))
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        let identity = q::identity(
            &scanner,
            plurx_core::transcode::RECONSTRUCTED_P81_RECIPE,
            &encoder_class(),
        );
        let verdict = FelVerdict {
            schema: q::SCHEMA,
            identity: identity.clone(),
            source_size: file.size,
            source_mtime: file.mtime,
            admitted: false,
            served_mean: 2.9,
            dropped_mean: 1.79,
            served_p99: 7.78,
            dropped_p99: 9.6,
            p99_tolerance: 0.0,
            measured_at_ms: 2_000,
            windows: Vec::new(),
            derived_from: None,
            refused: None,
        };
        let value = serde_json::to_value(&verdict).expect("verdict");
        // Another source generation never receives this verdict.
        assert!(
            !store
                .put_dv_fel_verdict(file.id, file.size + 1, file.mtime, &value)
                .await
                .expect("stale"),
            "{backend}"
        );
        assert!(
            store
                .put_dv_fel_verdict(file.id, file.size, file.mtime, &value)
                .await
                .expect("store"),
            "{backend}"
        );
        let stored = store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        // Beside the title aggregate, which it leaves intact; read back as
        // this source's current verdict for this renderer and recipe.
        let document: serde_json::Value = serde_json::from_str(&stored).expect("JSON");
        assert_eq!(
            document[PROBE_FIELD],
            serde_json::to_value(stats()).expect("stats")
        );
        assert_eq!(
            q::verdict_state(Some(&stored), file.size, file.mtime, &identity),
            q::VerdictState::Current(verdict.clone()),
            "{backend}"
        );
        assert_eq!(
            store
                .dv_fel_verdict_counts(&identity)
                .await
                .expect("counts"),
            (1, 0)
        );
        assert_eq!(
            store
                .dv_fel_verdict_counts(&"b".repeat(64))
                .await
                .expect("counts"),
            (0, 0)
        );
        // A verdict measured under this identity is current; under any other
        // it is what a renderer change re-qualifies.
        assert!(
            store
                .dv_fel_stale_titles(&identity, &scanner, "title-node", 2_000, 16)
                .await
                .expect("current")
                .is_empty(),
            "{backend}"
        );
        assert_eq!(
            store
                .dv_fel_stale_titles(&"b".repeat(64), &scanner, "title-node", 2_000, 16)
                .await
                .expect("stale"),
            vec![file.id],
            "{backend}"
        );
        assert!(store
            .dv_fel_stale_titles(&identity, &scanner, "title-node", 2_000, 0)
            .await
            .is_err());
        // Another scanner's settled title is not one a head measurement here
        // can reopen.
        assert!(
            store
                .dv_fel_stale_titles(&"b".repeat(64), &"c".repeat(64), "title-node", 2_000, 16)
                .await
                .expect("other scanner")
                .is_empty(),
            "{backend}"
        );
        // A verdict is never written for a title without an enhancement layer.
        let plain = seed(&store, "title-fel-verdict-mel").await;
        assert!(
            !store
                .put_dv_fel_verdict(plain.id, plain.size, plain.mtime, &value)
                .await
                .expect("not FEL"),
            "{backend}"
        );
        assert!(store
            .put_dv_fel_verdict(file.id, file.size, file.mtime, &serde_json::json!([]))
            .await
            .is_err());
    })
    .await;
}

fn analysis(file: &MediaFile, scanner: &str) -> AnalysisTitleOutput {
    AnalysisTitleOutput {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
        scanner_digest: scanner.into(),
        scanner_generation: 1,
        stats: stats(),
    }
}

async fn stored_aggregate(store: &Arc<dyn Store>, file: i64) -> Option<DvTitleStats> {
    let document = store
        .get_file_probe_json(file)
        .await
        .expect("probe")
        .expect("probe");
    DvTitleStats::from_probe_json(&document)
}

/// The content-analysis pass's aggregate lands on the title's current
/// demand only: bound to the pass's scanner like a job's, refused for a
/// source the catalogue no longer describes, dropped with its generation when
/// another scanner binds, and left open for the job to settle without a read.
#[tokio::test]
async fn analysis_title_aggregate_is_fenced_to_source_scanner_and_generation() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-analysis").await;
        let before = demand(&store, file.id, &scanner).await;

        let mut stale = analysis(&file, &scanner);
        stale.source_size += 1;
        assert_eq!(
            store
                .publish_dv_title_from_analysis(stale)
                .await
                .expect("stale"),
            AnalysisTitleOutcome::NoDemand,
            "{backend}"
        );
        assert_eq!(stored_aggregate(&store, file.id).await, None, "{backend}");

        // An unbound demand is bound to the pass's scanner, then receives it.
        assert_eq!(
            store
                .publish_dv_title_from_analysis(analysis(&file, &scanner))
                .await
                .expect("publish"),
            AnalysisTitleOutcome::Published,
            "{backend}"
        );
        assert_eq!(
            stored_aggregate(&store, file.id).await,
            Some(stats()),
            "{backend}"
        );
        // Still open, same generation: the title worker's own bind changes
        // nothing, which is what lets its job reuse the aggregate.
        let open = demand(&store, file.id, &scanner).await;
        assert_eq!(open.probe_revision, before.probe_revision, "{backend}");
        assert_eq!(
            DvTitleStats::from_probe_json(&open.probe_json),
            Some(stats()),
            "{backend}"
        );
        assert_eq!(
            store
                .bind_dv_title_demand(open.probe_revision, &scanner, 1, 1_000)
                .await
                .expect("rebind"),
            Some(open.probe_revision),
            "{backend}"
        );
        assert_eq!(
            stored_aggregate(&store, file.id).await,
            Some(stats()),
            "{backend}"
        );

        // Equal generations cannot select different scanner digests.
        let other = "b".repeat(64);
        assert_eq!(
            store
                .bind_dv_title_demand(open.probe_revision, &other, 1, 1_000)
                .await
                .expect("conflicting bind"),
            None,
            "{backend}"
        );

        // The successor rotates demand while retaining the published aggregate.
        let rotated = store
            .bind_dv_title_demand(open.probe_revision, &other, 2, 1_000)
            .await
            .expect("rotate")
            .expect("rotated");
        assert_ne!(rotated, open.probe_revision, "{backend}");
        assert_eq!(
            stored_aggregate(&store, file.id).await,
            Some(stats()),
            "{backend}"
        );
        assert_eq!(
            store
                .bind_dv_title_demand(rotated, &scanner, 1, 1_000)
                .await
                .expect("old worker"),
            None,
            "{backend}"
        );
        assert!(!demand(&store, file.id, &other).await.aggregate_current);
        assert!(store
            .dv_title_demand_for_file(&scanner, 1, file.id, 1_000)
            .await
            .expect("old worker discovery")
            .is_none());
        assert_eq!(
            store
                .publish_dv_title_from_analysis(analysis(&file, &scanner))
                .await
                .expect("old analysis worker"),
            AnalysisTitleOutcome::NoDemand,
            "{backend}"
        );

        // That scanner's queued job keeps its generation: the pass does not
        // rotate it away, and the job publishes its own answer.
        let other_demand = demand(&store, file.id, &other).await;
        let EnqueueOutcome::Accepted { job_id, .. } =
            enqueue(&store, &other_demand, &other, 4_000).await
        else {
            panic!("successor demand must enqueue");
        };
        assert_eq!(
            store
                .publish_dv_title_from_analysis(AnalysisTitleOutput {
                    scanner_generation: 3,
                    ..analysis(&file, &scanner)
                })
                .await
                .expect("busy"),
            AnalysisTitleOutcome::Busy,
            "{backend}"
        );
        assert_eq!(
            demand(&store, file.id, &other).await.probe_revision,
            rotated
        );

        // The successor replaces the retained aggregate and settles the demand.
        let job = claim(&store, &job_id, 4_001).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&other_demand, &job, &other, 4_002))
                .await
                .expect("job publication"),
            JobPublishOutcome::Published { .. }
        ));
        assert_eq!(
            store
                .publish_dv_title_from_analysis(AnalysisTitleOutput {
                    scanner_generation: 2,
                    ..analysis(&file, &other)
                })
                .await
                .expect("settled"),
            AnalysisTitleOutcome::Current,
            "{backend}"
        );
        assert!(store
            .publish_dv_title_from_analysis(AnalysisTitleOutput {
                scanner_digest: "not a digest".into(),
                ..analysis(&file, &scanner)
            })
            .await
            .is_err());
    })
    .await;
}

#[tokio::test]
async fn fel_recipe_variants_preserve_peers_and_late_requests_reopen_the_title_outbox() {
    use plurx_core::transcode::{
        dv_fel_qualification as q, EnhancementRateEnvelope, EnhancementRateLimits,
        EnhancementRateProvenance,
    };
    for_each_backend(|store, backend| async move {
        eprintln!("exact FEL variant backend entered: {backend}");
        let scanner = "a".repeat(64);
        let (_, id) = seed_file(&store, "fel-exact-variants").await;
        let file = store.get_file(id).await.expect("file").expect("file");
        let mut p = probe();
        p.dolby_vision.el_present = Some(true);
        store
            .upsert_file(
                file.item_id,
                file.path.to_str().expect("path"),
                file.size,
                file.mtime,
                &p,
            )
            .await
            .expect("FEL probe");
        let file = store.get_file(id).await.expect("file").expect("file");
        let envelope = |peak| {
            EnhancementRateEnvelope::resolve(
                90_000,
                EnhancementRateProvenance::ContainerAverageVideoUpperBound,
                3840,
                2160,
                (24, 1),
                true,
                EnhancementRateLimits {
                    video_peak_bps: Some(peak),
                    ..Default::default()
                },
            )
            .expect("checked envelope")
        };
        let first =
            q::FelRecipeRequest::new("b".repeat(64), file.size, file.mtime, envelope(135_000_000), q::FelRecipeOutput::new(0,(3840,2160),(24,1)));
        let second =
            q::FelRecipeRequest::new("b".repeat(64), file.size, file.mtime, envelope(130_000_000), q::FelRecipeOutput::new(0,(3840,2160),(24,1)));
        assert_ne!(
            first.identity, second.identity,
            "same target with a different peak is different evidence"
        );
        assert!(
            store
                .request_dv_fel_variant(id, &first)
                .await
                .expect("first request"),
            "{backend}"
        );
        let (scanned, mut job) = active(&store, id, &scanner, 1000).await;
        // Arrives after the worker's snapshot/claim and must survive completion.
        assert!(store
            .request_dv_fel_variant(id, &second)
            .await
            .expect("late request"));
        assert!(store.dv_title_demands(&scanner, 0, 1_000).await.expect("running demand").iter().all(|d|d.file_id!=id));
        // Qualification Busy/preempted does not complete its request. The same
        // durable title job must be discoverable and reclaimable after Yield,
        // including the recipe which arrived after its original snapshot.
        for (now,reason) in [(1001,"fel_busy"),(1004,"fel_preempted")] {
            assert!(store.settle_job(SettleJob {
                token:job.token.clone().expect("owner"), now_ms:now,
                settlement:JobSettlement::Yield { error_code:Some(reason.into()),
                    not_before_ms:now+1,checkpoint:Some(serde_json::json!({"fel_title_aggregate":publication(&scanned,&job,&scanner,now).output})) },
            }).await.expect("yield pending measurement"));
            let resumed=demand(&store,id,&scanner).await;
            assert_eq!(resumed.queued_job_id.as_deref(),Some(job.id.as_str()));
            assert_eq!(q::pending_recipes(&resumed.probe_json,file.size,file.mtime).len(),2);
            job=claim(&store,resumed.queued_job_id.as_deref().expect("queued resume"),now+2).await;
            assert!(job.checkpoint.is_some(),"resume retains scanned title aggregate");
        }
        let receipt = |request: q::FelRecipeRequest, at| q::FelRecipeVerdict {
            verdict: q::FelVerdict::unmeasurable(
                request.identity.clone(),
                request.source_size,
                request.source_mtime,
                at,
            ),
            request,
            encoder: Some(encoder_class()),
        };
        assert!(store
            .put_dv_fel_verdict(
                id,
                file.size,
                file.mtime,
                &serde_json::to_value(receipt(first.clone(), 1001)).expect("receipt")
            )
            .await
            .expect("publish first"));
        let document = store
            .get_file_probe_json(id)
            .await
            .expect("probe")
            .expect("probe");
        assert_eq!(
            q::pending_recipes(&document, file.size, file.mtime),
            vec![second.clone()]
        );
        assert!(matches!(
            q::verdict_state(Some(&document), file.size, file.mtime, &first.identity),
            q::VerdictState::Current(_)
        ));
        assert!(store.attach_dv_title_viewer(TitleViewerRequest {
            file_id:id,viewer:"late-exact-viewer".into(),request:second.clone(),scanner_digest:scanner.clone(),scanner_generation:1,
            deadline_ms:60_000,now_ms:1007,
        }).await.expect("late exact viewer"));
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&scanned, &job, &scanner, 1008))
                .await
                .expect("complete"),
            JobPublishOutcome::Published { .. }
        ));
        let waiters=store.job_waiters(WaiterQuery {job_id:job.id.clone(),after:None,limit:20}).await.expect("late viewer waits");
        assert!(waiters.waiters.iter().any(|w|w.consumer_ref==second.identity && w.state=="pending"),
            "a full title aggregate cannot claim exact quality measurement complete");
        assert!(store
            .dv_title_demands(&scanner, 0, 1_000)
            .await
            .expect("pending wakes after completion")
            .iter()
            .any(|d| d.file_id == id));
        assert!(store
            .put_dv_fel_verdict(
                id,
                file.size,
                file.mtime,
                &serde_json::to_value(receipt(second.clone(), 1003)).expect("second receipt")
            )
            .await
            .expect("publish second"));
        let waiters=store.job_waiters(WaiterQuery {job_id:job.id.clone(),after:None,limit:20}).await.expect("exact verdict completion");
        assert!(waiters.waiters.iter().any(|w|w.consumer_ref==second.identity && w.state=="succeeded"));
        let document = store
            .get_file_probe_json(id)
            .await
            .expect("probe")
            .expect("probe");
        assert!(q::pending_recipes(&document, file.size, file.mtime).is_empty());
        for request in [&first, &second] {
            assert!(matches!(
                q::verdict_state(Some(&document), file.size, file.mtime, &request.identity),
                q::VerdictState::Current(_)
            ));
        }
        assert_eq!(
            store.dv_fel_verdict_counts(&"b".repeat(64)).await.expect("variant readiness counts"),
            (1, 0), "multiple completed variants count this title only once"
        );
        assert_eq!(
            store.dv_fel_verdict_counts(&"f".repeat(64)).await.expect("other backend counts"),
            (0, 0)
        );
        assert!(store
            .put_dv_fel_verdict(
                id, file.size + 1, file.mtime,
                &serde_json::to_value(receipt(first.clone(), 1004)).expect("inconsistent receipt")
            ).await.is_err(), "mismatched API/request/verdict source facts are malformed");
        let mut stale = first.clone();
        stale.source_size += 1;
        assert!(!store
            .put_dv_fel_verdict(
                id,
                file.size + 1,
                file.mtime,
                &serde_json::to_value(receipt(stale, 1004)).expect("coherent stale source receipt")
            )
            .await
            .expect("source fence"));
        for i in 0..8 {
            let request = q::FelRecipeRequest::new(
                format!("{i:064x}"),
                file.size,
                file.mtime,
                envelope(130_000_000),
                q::FelRecipeOutput::new(0,(3840,2160),(24,1)),
            );
            assert!(store
                .request_dv_fel_variant(id, &request)
                .await
                .expect("bounded request"));
        }
        let ninth =
            q::FelRecipeRequest::new("f".repeat(64), file.size, file.mtime, envelope(130_000_000), q::FelRecipeOutput::new(0,(3840,2160),(24,1)));
        assert!(!store
            .request_dv_fel_variant(id, &ninth)
            .await
            .expect("pending bound"));
        let pending_doc = store
            .get_file_probe_json(id)
            .await
            .expect("pending")
            .expect("pending");
        for (i, request) in q::pending_recipes(&pending_doc, file.size, file.mtime)
            .into_iter()
            .enumerate()
        {
            assert!(store
                .put_dv_fel_verdict(
                    id,
                    file.size,
                    file.mtime,
                    &serde_json::to_value(receipt(request, 2000 + i as i64)).expect("receipt")
                )
                .await
                .expect("publish bounded variants"));
        }
        let final_doc = store
            .get_file_probe_json(id)
            .await
            .expect("final")
            .expect("final");
        let parsed: serde_json::Value = serde_json::from_str(&final_doc).expect("JSON");
        assert_eq!(
            parsed[q::VARIANTS_KEY].as_object().expect("variants").len(),
            8
        );
        assert!(q::pending_recipes(&final_doc, file.size, file.mtime).is_empty());
        assert!(
            matches!(
                q::verdict_state(Some(&final_doc), file.size, file.mtime, &first.identity),
                q::VerdictState::Missing
            ),
            "oldest complete variant evicts only under bounded pressure"
        );
        eprintln!("exact FEL variant backend completed: {backend}");
    })
    .await;
}

/// A viewer interest uses the ordinary enqueue authority and claim path.
async fn playback_title(
    store: &Arc<dyn Store>,
    demand: &TitleDemand,
    scanner: &str,
    deadline_ms: Option<i64>,
) -> String {
    let recipe = playback_recipe(demand);
    assert!(store
        .request_dv_fel_variant(demand.file_id, &recipe)
        .await
        .expect("pending exact recipe"));
    let id = uuid::Uuid::new_v4().to_string();
    let outcome = store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::DvTitleScan {
                file_id: demand.file_id,
                source_size: demand.source_size,
                source_mtime: demand.source_mtime,
                probe_revision: demand.probe_revision,
                scanner_digest: scanner.into(),
            },
            dedupe_key: format!("playback-title:{id}"),
            priority: 3,
            not_before_ms: 1_000,
            now_ms: 1_000,
            request: JobRequest {
                scope: "playback-title".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "playback_qualification".into(),
                consumer_ref: recipe.identity.clone(),
                target_node_id: None,
                deadline_ms,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue viewer through actual source authority");
    assert!(matches!(outcome, EnqueueOutcome::Accepted { .. }));
    id
}

#[tokio::test]
async fn title_live_playback_demands_precede_cursor_and_remain_visible_while_running() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let viewer = seed_playback(&store, "title-live-viewer").await;
        let requested = bound(&store, viewer.id, &scanner).await;
        let ordinary = seed(&store, "title-live-ordinary").await;
        let later = bound(&store, ordinary.id, &scanner).await;
        let job_id = playback_title(&store, &requested, &scanner, Some(5_000)).await;
        let rows = store
            .dv_title_playback_demands(0, 1_001, None)
            .await
            .expect("independent live cursor");
        assert_eq!(rows.len(), 1, "{backend}");
        assert_eq!(rows[0].file_id, viewer.id);
        assert!(rows[0].playback_requested);
        assert_eq!(
            rows[0].playback_recipes,
            vec![playback_recipe(&requested).identity]
        );
        assert_eq!(rows[0].queued_job_id.as_deref(), Some(job_id.as_str()));
        assert_eq!(rows[0].scanner_digest.as_deref(), Some(scanner.as_str()));
        assert!(store
            .dv_title_playback_demands(requested.probe_revision, 1_001, None)
            .await
            .expect("live cursor applies")
            .is_empty());
        let ordinary_rows = store
            .dv_title_demands(&scanner, requested.probe_revision, 1_001)
            .await
            .expect("maintenance cursor independent");
        assert_eq!(
            ordinary_rows.iter().map(|d| d.file_id).collect::<Vec<_>>(),
            vec![ordinary.id]
        );
        let _running = claim(&store, &job_id, 1_002).await;
        let rows = store
            .dv_title_playback_demands(later.probe_revision, 1_003, Some(viewer.id))
            .await
            .expect("direct owned live interest");
        assert_eq!(rows.len(), 1, "{backend}");
        assert!(rows[0].queued_job_id.is_none());
        assert_eq!(rows[0].active_job_id.as_deref(), Some(job_id.as_str()));
        assert!(store.dv_title_playback_demands(0, -1, None).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn title_expired_unbounded_cancelled_and_stale_playback_do_not_promote() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        for case in ["expired", "unbounded", "cancelled", "source", "scanner"] {
            let file = seed_playback(&store, &format!("title-inactive-{case}")).await;
            let requested = bound(&store, file.id, &scanner).await;
            let deadline = match case {
                "expired" => Some(1_001),
                "unbounded" => None,
                _ => Some(5_000),
            };
            let job_id = playback_title(&store, &requested, &scanner, deadline).await;
            match case {
                "cancelled" => {
                    store
                        .cancel_waiter(CancelWaiter {
                            scope: "playback-title".into(),
                            request_id: job_id,
                            now_ms: 1_001,
                        })
                        .await
                        .expect("cancel viewer");
                }
                "source" => {
                    store
                        .upsert_file(
                            file.item_id,
                            file.path.to_str().expect("path"),
                            file.size + 1,
                            file.mtime + 1,
                            &probe(),
                        )
                        .await
                        .expect("replace source");
                }
                "scanner" => {
                    let successor = "c".repeat(64);
                    assert_eq!(
                        store
                            .bind_dv_title_demand(requested.probe_revision, &successor, 2, 1_001)
                            .await
                            .expect("live viewer fences rotation"),
                        None,
                        "{backend}"
                    );
                    store
                        .bind_dv_title_demand(requested.probe_revision, &successor, 2, 5_000)
                        .await
                        .expect("replace scanner generation");
                }
                _ => {}
            }
            let rows = store
                .dv_title_demands(&scanner, 0, 1_001)
                .await
                .expect("inactive viewer");
            assert!(
                rows.iter().all(|d| !d.playback_requested),
                "{backend}: {case}"
            );
            let cursor = rows
                .iter()
                .map(|d| d.probe_revision)
                .max()
                .unwrap_or(requested.probe_revision);
            assert!(
                store
                    .dv_title_demands(&scanner, cursor, 1_001)
                    .await
                    .expect("past cursor")
                    .iter()
                    .all(|d| d.file_id != file.id),
                "{backend}: {case}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn title_ordinary_demands_keep_bounded_revision_paging() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let mut ids = Vec::new();
        for n in 0..130 {
            ids.push(seed(&store, &format!("title-page-{n}")).await.id);
        }
        let first = store
            .dv_title_demands(&scanner, 0, 1_000)
            .await
            .expect("first page");
        assert_eq!(first.len(), 128, "{backend}");
        assert!(first.iter().all(|d| !d.playback_requested));
        assert!(first
            .windows(2)
            .all(|d| d[0].probe_revision < d[1].probe_revision));
        let second = store
            .dv_title_demands(&scanner, first.last().expect("page").probe_revision, 1_000)
            .await
            .expect("remaining page");
        assert_eq!(
            second.iter().map(|d| d.file_id).collect::<Vec<_>>(),
            ids[128..],
            "{backend}"
        );
    })
    .await;
}

async fn seed_playback(store: &Arc<dyn Store>, name: &str) -> MediaFile {
    let file = seed(store, name).await;
    let mut fel_probe = probe();
    fel_probe.dolby_vision.el_present = Some(true);
    store
        .upsert_file(
            file.item_id,
            file.path.to_str().expect("path"),
            file.size,
            file.mtime,
            &fel_probe,
        )
        .await
        .expect("FEL source facts");
    store.get_file(file.id).await.expect("file").expect("file")
}

fn playback_recipe(
    demand: &TitleDemand,
) -> plurx_core::transcode::dv_fel_qualification::FelRecipeRequest {
    use plurx_core::transcode::{
        dv_fel_qualification as q, EnhancementRateEnvelope, EnhancementRateLimits,
        EnhancementRateProvenance,
    };
    let envelope = EnhancementRateEnvelope::resolve(
        90_000,
        EnhancementRateProvenance::ContainerAverageVideoUpperBound,
        3840,
        2160,
        (24, 1),
        true,
        EnhancementRateLimits::default(),
    )
    .expect("recipe envelope");
    q::FelRecipeRequest::new(
        "b".repeat(64),
        demand.source_size,
        demand.source_mtime,
        envelope,
        q::FelRecipeOutput::new(0, (3840, 2160), (24, 1)),
    )
}

#[tokio::test]
async fn title_maintenance_rediscovers_expired_fel_attempt_and_fences_old_worker() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-expired-fel").await;
        let (demand, old) = active(&store, file.id, &scanner, 1_000).await;
        assert!(store
            .request_dv_fel_variant(file.id, &playback_recipe(&demand))
            .await
            .expect("retain recipe with no active viewer"));
        use plurx_core::store::background_jobs_resources::{
            BackgroundSourceOwner, BackgroundSourceRegistration, SOURCE_LEASE_GRACE_MS,
        };
        let token = old.token.clone().expect("claim");
        let expiry = token.lease_expires_ms;
        let BackgroundSourceRegistration::Registered(custody) = store
            .register_background_source_custody(BackgroundSourceOwner::Job { token }, 1_001)
            .await
            .expect("register source")
        else {
            panic!("expected charged source lease on {backend}")
        };
        for (now, expired) in [(expiry - 1, false), (expiry, true)] {
            let counts = store.job_counts(now).await.expect("counts");
            let row = counts
                .iter()
                .find(|c| c.kind == "dv_title_scan" && c.state == "running")
                .expect("running title");
            assert_eq!(
                (row.count, row.expired_leases),
                (1, i64::from(expired)),
                "{backend}"
            );
            let demands = store
                .dv_title_demands(&scanner, 0, now)
                .await
                .expect("maintenance");
            assert_eq!(
                demands
                    .iter()
                    .any(|d| d.active_job_id.as_ref() == Some(&old.id)),
                expired,
                "{backend}"
            );
        }
        // The replacement takes the job over at a new fence at once; the old
        // fence's lease is not deleted and keeps charging every other reader
        // through its grace, and the old worker loses publication by fence.
        let takeover = store
            .claim_job(ClaimJob {
                job_id: old.id.clone(),
                expected_revision: old.revision,
                node_id: "replacement".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::DvTitleScan,
                payload_version: 1,
                now_ms: expiry,
                dispatched_at_ms: expiry,
            })
            .await
            .expect("replacement claim at expiry");
        let ClaimOutcome::Claimed { job: current } = takeover else {
            panic!("{backend}: replacement takes the expired attempt over: {takeover:?}")
        };
        // The expired-lease sweep does not revoke the replacement: it reaches
        // only a lease expired by its grace, and the old fence's lease is no
        // longer the job's.
        store
            .requeue_expired_running_jobs(expiry + SOURCE_LEASE_GRACE_MS)
            .await
            .expect("sweep after the takeover");
        let live = store
            .background_job(&old.id)
            .await
            .expect("job")
            .expect("job");
        assert_eq!(live.state, JobState::Running, "{backend}");
        assert_eq!(live.revision, current.revision, "{backend}");
        assert!(store
            .resolve_background_source_custody(custody.clone())
            .await
            .expect("observe source")
            .is_some());
        store
            .enqueue_analysis_request(&plurx_core::store::NewAnalysisRequest {
                request_id: "after-title".into(),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".into(),
                pipeline_version: "admission-engine".into(),
                video_identity: String::new(),
                requested_generation: "title-lease-generation".into(),
                priority: "normal".into(),
                trigger: "background".into(),
                force_rebuild: false,
                target_node_id: "replacement".into(),
                not_before_ms: expiry,
                created_at_ms: expiry,
            })
            .await
            .expect("queue competing analysis");
        let claim_analysis = |now| {
            let store = Arc::clone(&store);
            async move {
                store
                    .claim_analysis_request_for_capacity(
                        "replacement",
                        Some("admission-engine"),
                        now,
                        now + 30_000,
                        false,
                        false,
                        false,
                        &[],
                    )
                    .await
                    .expect("analysis capacity")
            }
        };
        assert!(
            claim_analysis(expiry).await.is_none(),
            "{backend}: the old reader stays charged, so analysis leaves the live slot to playback"
        );
        assert!(store
            .settle_job(SettleJob {
                token: current.token.expect("new token"),
                settlement: JobSettlement::Yield {
                    error_code: Some("title_interrupted".into()),
                    not_before_ms: expiry + 2,
                    checkpoint: None,
                },
                now_ms: expiry + 1,
            })
            .await
            .expect("new owner can settle"));
        let recovered_at = expiry + SOURCE_LEASE_GRACE_MS;
        store
            .reap_expired_source_leases(recovered_at)
            .await
            .expect("normal bounded sweep");
        assert!(store
            .resolve_background_source_custody(custody)
            .await
            .expect("observe release")
            .is_none());
        assert!(current.fence > old.fence, "{backend}");
        let attempts = store.job_attempts(&old.id).await.expect("attempts");
        assert_eq!(attempts.len(), 2, "{backend}");
        assert!(attempts
            .iter()
            .any(|a| a.fence == old.fence && a.outcome.as_deref() == Some("lease_expired")));
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &old, &scanner, recovered_at + 1))
                .await
                .expect("late publication"),
            JobPublishOutcome::LostOwnership
        ));
        assert_eq!(
            claim_analysis(recovered_at + 2)
                .await
                .expect("released source admits analysis")
                .request_id,
            "after-title"
        );
    })
    .await;
}

#[tokio::test]
async fn fel_head_rebuild_reopens_exact_settled_title_without_remeasurement() {
    use plurx_core::transcode::dv_fel_qualification as q;

    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-fel-head").await;
        let (settled, ordinary) = active(&store, file.id, &scanner, 1_000).await;
        let recipe = playback_recipe(&settled);
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&settled, &ordinary, &scanner, 1_001))
                .await
                .expect("settle original title scan"),
            JobPublishOutcome::Published { .. }
        ));
        let request = |now_ms| FelHeadRequest {
            file_id: file.id,
            node: "title-node".into(),
            scanner_digest: scanner.clone(),
            request: recipe.clone(),
            measure_if_missing: false,
            now_ms,
            purpose: FelHeadPurpose::Viewer {
                deadline_ms: now_ms + 120_000,
            },
        };
        assert!(
            !store
                .request_dv_fel_head(request(1_002))
                .await
                .expect("unmeasured title refusal"),
            "{backend}"
        );
        let window = q::WindowScore {
            start_ms: 1_000,
            served_mean: 1.0,
            served_p99: 2.0,
            dropped_mean: 2.0,
            dropped_p99: 2.0,
            samples: 3,
        };
        let verdict = q::FelVerdict::from_windows(
            recipe.identity.clone(),
            file.size,
            file.mtime,
            1_003,
            vec![window; q::WINDOWS],
            &mut [1.0; 3],
            &mut [2.0; 3],
        )
        .expect("quality measurement control");
        assert!(verdict.admitted);
        assert!(store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::json!(q::FelRecipeVerdict {
                    request: recipe.clone(),
                    verdict,
                    encoder: Some(encoder_class()),
                }),
            )
            .await
            .expect("existing measured verdict"));
        let original = store
            .get_file_probe_json(file.id)
            .await
            .expect("read the existing file probe")
            .expect("the file has its original probe");
        let mut stale = request(1_004);
        stale.request = q::FelRecipeRequest::new(
            recipe.backend_identity.clone(),
            file.size,
            file.mtime + 1,
            recipe.envelope,
            recipe.output,
        );
        assert!(!store
            .request_dv_fel_head(stale)
            .await
            .expect("stale source"));
        assert!(store
            .dv_title_demands(&scanner, 0, 1_004)
            .await
            .expect("refusals leave the title settled")
            .is_empty());

        let (first, duplicate) = tokio::join!(
            store.request_dv_fel_head(request(1_005)),
            store.request_dv_fel_head(request(1_006)),
        );
        assert_ne!(
            first.expect("new head job"),
            duplicate.expect("competing head job"),
            "{backend}"
        );
        let reopened = demand(&store, file.id, &scanner).await;
        assert_eq!(reopened.probe_revision, settled.probe_revision);
        assert_eq!(reopened.probe_json, original);
        assert_eq!(reopened.fel_head_target.as_deref(), Some("title-node"));
        assert!(!reopened.playback_requested);
        assert!(store
            .dv_title_playback_demands(0, 1_007, Some(file.id))
            .await
            .expect("native head demand is not a playback qualification")
            .is_empty());
        let id = reopened.active_job_id.expect("single queued episode");
        let queued = store
            .background_job(&id)
            .await
            .expect("read the requeued title job")
            .expect("the original title job remains queued");
        assert_eq!(queued.state, JobState::Queued);
        let wrong_node = store
            .claim_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: queued.revision,
                node_id: "other-node".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::DvTitleScan,
                payload_version: 1,
                now_ms: 1_007,
                dispatched_at_ms: 1_007,
            })
            .await
            .expect("authoritative claim");
        assert!(!matches!(wrong_node, ClaimOutcome::Claimed { .. }));
        let worker = claim(&store, &id, 1_008).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&settled, &worker, &scanner, 1_009))
                .await
                .expect("settle without new measurement"),
            JobPublishOutcome::Published { .. }
        ));
        assert!(store
            .request_dv_fel_head(request(2_000))
            .await
            .expect("rebuild after restart"));
        let later = store
            .dv_title_demand_for_file(&scanner, 1, file.id, 2_000)
            .await
            .expect("look up the warm target independent of the cursor")
            .expect("existing head episode");
        assert_ne!(later.active_job_id.as_deref(), Some(id.as_str()));
        assert_eq!(
            later.fel_head_recipe.as_deref(),
            Some(recipe.identity.as_str())
        );
        assert_eq!(later.probe_revision, settled.probe_revision);
        assert_eq!(later.probe_json, original);
        assert!(q::pending_recipes(&later.probe_json, file.size, file.mtime).is_empty());
        let later_job = later.active_job_id.expect("later head episode");
        let worker = claim(&store, &later_job, 2_001).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&settled, &worker, &scanner, 2_002))
                .await
                .expect("settle head"),
            JobPublishOutcome::Published { .. }
        ));

        // A changed backend must measure its exact recipe in the same generation.
        let mut refresh = request(2_004);
        refresh.measure_if_missing = true;
        refresh.request = q::FelRecipeRequest::new(
            "d".repeat(64),
            file.size,
            file.mtime,
            recipe.envelope,
            recipe.output,
        );
        assert_ne!(recipe.identity, refresh.request.identity);
        assert!(store
            .request_dv_fel_head(refresh.clone())
            .await
            .expect("stale backend refresh"));
        assert!(!store
            .request_dv_fel_head(refresh.clone())
            .await
            .expect("deduplicated refresh"));
        let pending = store
            .dv_title_demand_for_file(&scanner, 1, file.id, 2_005)
            .await
            .expect("read prewarm demand")
            .expect("queued refresh");
        assert_eq!(pending.probe_revision, settled.probe_revision);
        assert_eq!(
            pending.probe_json, original,
            "title aggregate and old verdict remain intact"
        );
        assert_eq!(
            pending.fel_head_recipe.as_deref(),
            Some(refresh.request.identity.as_str())
        );
        assert!(matches!(
            q::verdict_state(
                Some(&pending.probe_json),
                file.size,
                file.mtime,
                &refresh.request.identity,
            ),
            q::VerdictState::Missing
        ));
    })
    .await;
}

/// The stale-verdict sweep's reopen is this node's maintenance work: a
/// `fel_requalification` waiter with no deadline. On 2026-12-10 every
/// 30-minute sweep reopen on one live node lapsed unclaimed behind the
/// per-root reader cap. It now waits for a reader as long as it takes, and
/// only its target claims it. It is paused like any maintenance, a viewer
/// may join it, and it ends when its target leaves the cluster or can no
/// longer measure, or when the scanner changes.
#[tokio::test]
async fn stale_sweep_reopen_waits_for_its_node_without_lapsing() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-fel-durable").await;
        let (settled, ordinary) = active(&store, file.id, &scanner, 1_000).await;
        let recipe = playback_recipe(&settled);
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&settled, &ordinary, &scanner, 1_001))
                .await
                .expect("settle original title scan"),
            JobPublishOutcome::Published { .. }
        ));
        let request = |node: &str, now_ms: i64, purpose: FelHeadPurpose| FelHeadRequest {
            file_id: file.id,
            node: node.into(),
            scanner_digest: scanner.clone(),
            request: recipe.clone(),
            measure_if_missing: true,
            now_ms,
            purpose,
        };
        let try_claim = |id: String, node: &'static str, now_ms: i64| {
            let store = store.clone();
            async move {
                let job = store.background_job(&id).await.expect("job").expect("job");
                let outcome = store
                    .claim_job(ClaimJob {
                        job_id: id,
                        expected_revision: job.revision,
                        node_id: node.into(),
                        boot_id: uuid::Uuid::new_v4().to_string(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: JobKind::DvTitleScan,
                        payload_version: 1,
                        now_ms,
                        dispatched_at_ms: now_ms,
                    })
                    .await
                    .expect("authoritative claim");
                matches!(outcome, ClaimOutcome::Claimed { .. })
            }
        };
        let open_job = |now_ms: i64| {
            let store = store.clone();
            let scanner = scanner.clone();
            async move {
                store
                    .dv_title_demand_for_file(&scanner, 1, file.id, now_ms)
                    .await
                    .expect("read the title")
                    .filter(|demand| demand.active_job_id.is_some())
            }
        };
        let sweep = request("title-node", 1_002, FelHeadPurpose::Requalification);
        assert!(
            store
                .request_dv_fel_head(sweep.clone())
                .await
                .expect("sweep reopen"),
            "{backend}"
        );
        assert!(!store
            .request_dv_fel_head(sweep)
            .await
            .expect("deduplicated sweep reopen"));

        // Well past any viewer deadline, and after queue upkeep has run.
        let later = 1_002 + 6 * 60 * 60 * 1000;
        store.maintain_jobs(later).await.expect("queue upkeep");
        let open = open_job(later).await.expect("the reopen has not lapsed");
        assert_eq!(
            open.fel_head_target.as_deref(),
            Some("title-node"),
            "{backend}"
        );
        // It may be claimed days later, over a deploy that changed the
        // recipe, so it names no recipe: its node measures the one it runs
        // then. (File 5420's named one ended with no verdict on 2026-12-20.)
        assert_eq!(open.fel_head_recipe, None, "{backend}");
        let id = open.active_job_id.clone().expect("queued sweep job");

        // Maintenance, not a viewer: a pause holds it, and only its target
        // may take it.
        store
            .put_setting("jobs.paused.all", "true")
            .await
            .expect("pause background work");
        assert!(
            !try_claim(id.clone(), "title-node", later).await,
            "{backend}: a paused sweep reopen was claimed"
        );
        store
            .put_setting("jobs.paused.all", "false")
            .await
            .expect("resume background work");
        assert!(
            !try_claim(id.clone(), "other-node", later).await,
            "{backend}"
        );

        // A viewer joins the queued reopen and is served first; when the
        // viewer lapses the reopen is this node's again.
        assert!(
            store
                .request_dv_fel_head(request(
                    "viewer-node",
                    later,
                    FelHeadPurpose::Viewer {
                        deadline_ms: later + 60_000
                    },
                ))
                .await
                .expect("viewer joins the sweep reopen"),
            "{backend}"
        );
        let joined = open_job(later).await.expect("joined title");
        assert_eq!(joined.fel_head_target.as_deref(), Some("viewer-node"));
        assert_eq!(
            joined.fel_head_recipe.as_deref(),
            Some(recipe.identity.as_str()),
            "{backend}: a viewer's head keeps its exact recipe"
        );
        assert_eq!(joined.active_job_id.as_deref(), Some(id.as_str()));
        assert!(
            !try_claim(id.clone(), "title-node", later).await,
            "{backend}: the sweep's node took a job a viewer is waiting on"
        );
        store
            .maintain_jobs(later + 60_001)
            .await
            .expect("viewer lapses");
        let resumed = open_job(later + 60_002).await.expect("still open");
        assert_eq!(resumed.fel_head_target.as_deref(), Some("title-node"));
        assert_eq!(
            store
                .background_job(&id)
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Queued,
            "{backend}"
        );

        // The target leaves the cluster: upkeep ends its reopen and the
        // title settles again.
        let gone = later + 120_000;
        assert!(try_claim(id.clone(), "title-node", gone).await, "{backend}");
        store
            .put_setting("internal.cluster_job_owner_removed.title-node", "1")
            .await
            .expect("remove the target node");
        store.maintain_jobs(gone + 1).await.expect("queue upkeep");
        assert!(
            matches!(
                store
                    .background_job(&id)
                    .await
                    .expect("job")
                    .expect("job")
                    .state,
                JobState::Cancelling | JobState::Cancelled
            ),
            "{backend}"
        );

        // A node that can no longer measure ends its own reopen.
        let mut retire_at = gone + 24 * 60 * 60 * 1000;
        store.maintain_jobs(retire_at).await.expect("settle");
        assert!(
            store
                .request_dv_fel_head(request(
                    "node-b",
                    retire_at,
                    FelHeadPurpose::Requalification
                ))
                .await
                .expect("node-b reopen"),
            "{backend}"
        );
        let node_b_job = open_job(retire_at)
            .await
            .expect("node-b reopen")
            .active_job_id
            .expect("node-b job");
        retire_at += 1;
        assert_eq!(
            store
                .retire_dv_fel_requalification("node-b", retire_at, 16)
                .await
                .expect("retire node-b"),
            1,
            "{backend}"
        );
        assert_eq!(
            store
                .background_job(&node_b_job)
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Cancelled,
            "{backend}"
        );

        // A queued sweep reopen never holds back a scanner change.
        retire_at += 1;
        assert!(store
            .request_dv_fel_head(request(
                "node-c",
                retire_at,
                FelHeadPurpose::Requalification
            ))
            .await
            .expect("node-c reopen"));
        let node_c = open_job(retire_at).await.expect("node-c reopen");
        assert!(
            store
                .bind_dv_title_demand(node_c.probe_revision, &"b".repeat(64), 2, retire_at + 1)
                .await
                .expect("bind a new scanner")
                .is_some(),
            "{backend}: a sweep reopen held the scanner back"
        );
        assert_eq!(
            store
                .background_job(node_c.active_job_id.as_deref().expect("node-c job"))
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Cancelled,
            "{backend}: the old scanner's reopen survived the change"
        );
    })
    .await;
}

/// The stale listing remembers a sweep reopen from its durable waiter, not
/// the node's memory: a claim the reader cap refused, or a restart, must not
/// leave the title to a days-behind maintenance walk (file 6781 waited 4.5
/// days from 2026-12-13). Listed for its own node only, while that node may
/// claim it.
#[tokio::test]
async fn a_queued_sweep_reopen_stays_listed_for_its_node_while_it_may_claim_it() {
    use plurx_core::transcode::dv_fel_qualification::{self as q, FelVerdict};
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let (_, id) = seed_file(&store, "title-fel-own-reopen").await;
        let file = store.get_file(id).await.expect("file").expect("file");
        let mut fel = probe();
        fel.dolby_vision.el_present = Some(true);
        store
            .upsert_file(
                file.item_id,
                file.path.to_str().expect("path"),
                file.size,
                file.mtime,
                &fel,
            )
            .await
            .expect("FEL probe");
        let file = store.get_file(id).await.expect("file").expect("file");
        let (scanned, job) = active(&store, file.id, &scanner, 1_000).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&scanned, &job, &scanner, 1_001))
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        let measured = q::identity(
            &scanner,
            plurx_core::transcode::RECONSTRUCTED_P81_RECIPE,
            &encoder_class(),
        );
        let verdict = FelVerdict {
            schema: q::SCHEMA,
            identity: measured,
            source_size: file.size,
            source_mtime: file.mtime,
            admitted: false,
            served_mean: 2.9,
            dropped_mean: 1.79,
            served_p99: 7.78,
            dropped_p99: 9.6,
            p99_tolerance: 0.0,
            measured_at_ms: 1_001,
            windows: Vec::new(),
            derived_from: None,
            refused: None,
        };
        assert!(store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::to_value(&verdict).expect("verdict"),
            )
            .await
            .expect("store the verdict"));
        // This node's identity differs from the one measured: stale.
        let current = "b".repeat(64);
        let listed = |node: &'static str, now_ms: i64| {
            let store = store.clone();
            let current = current.clone();
            let scanner = scanner.clone();
            async move {
                store
                    .dv_fel_stale_titles(&current, &scanner, node, now_ms, 16)
                    .await
                    .expect("stale listing")
            }
        };
        assert_eq!(
            listed("title-node", 1_002).await,
            vec![file.id],
            "{backend}"
        );
        assert!(store
            .dv_fel_stale_titles(&current, &scanner, "", 1_002, 16)
            .await
            .is_err());

        let recipe = playback_recipe(&scanned);
        let request = |node: &str, now_ms: i64, purpose: FelHeadPurpose| FelHeadRequest {
            file_id: file.id,
            node: node.into(),
            scanner_digest: scanner.clone(),
            request: recipe.clone(),
            measure_if_missing: true,
            now_ms,
            purpose,
        };
        assert!(
            store
                .request_dv_fel_head(request(
                    "title-node",
                    1_003,
                    FelHeadPurpose::Requalification
                ))
                .await
                .expect("sweep reopen"),
            "{backend}"
        );
        // Its job is queued (the reader cap refused the turn's claim): still
        // listed for its own node, hours later too, and for no other.
        assert_eq!(
            listed("title-node", 1_004).await,
            vec![file.id],
            "{backend}"
        );
        let hours = 1_004 + 5 * 60 * 60 * 1000;
        store.maintain_jobs(hours).await.expect("queue upkeep");
        assert_eq!(
            listed("title-node", hours).await,
            vec![file.id],
            "{backend}"
        );
        assert!(listed("other-node", hours).await.is_empty(), "{backend}");
        // The claim's own job gates apply: a paused reopen is not offered
        // (its turn would be refused every backoff), and is again on resume.
        store
            .put_setting("jobs.paused.all", "true")
            .await
            .expect("pause background work");
        assert!(listed("title-node", hours).await.is_empty(), "{backend}");
        store
            .put_setting("jobs.paused.all", "false")
            .await
            .expect("resume background work");
        assert_eq!(
            listed("title-node", hours).await,
            vec![file.id],
            "{backend}"
        );

        // A viewer joins and is served first: not this node's to take while
        // the viewer waits; listed again once it lapses.
        assert!(
            store
                .request_dv_fel_head(request(
                    "viewer-node",
                    hours,
                    FelHeadPurpose::Viewer {
                        deadline_ms: hours + 60_000
                    },
                ))
                .await
                .expect("viewer joins"),
            "{backend}"
        );
        assert!(
            listed("title-node", hours + 1).await.is_empty(),
            "{backend}"
        );
        store
            .maintain_jobs(hours + 60_001)
            .await
            .expect("viewer lapses");
        assert_eq!(
            listed("title-node", hours + 60_002).await,
            vec![file.id],
            "{backend}"
        );

        // A node that can no longer measure ends its reopen: no waiter is
        // left for the listing to offer it.
        let reopen = store
            .dv_title_demand_for_file(&scanner, 1, file.id, hours + 60_002)
            .await
            .expect("read the title")
            .and_then(|demand| demand.active_job_id)
            .expect("queued reopen");
        assert_eq!(
            store
                .retire_dv_fel_requalification("title-node", hours + 60_003, 16)
                .await
                .expect("retire"),
            1,
            "{backend}"
        );
        assert_eq!(
            store
                .background_job(&reopen)
                .await
                .expect("job")
                .expect("job")
                .state,
            JobState::Cancelled,
            "{backend}"
        );
        // Ending it loses nothing: the title is still stale, so the node's
        // next pass that can measure lists it again.
        let again = hours + 60_004;
        assert_eq!(
            listed("title-node", again).await,
            vec![file.id],
            "{backend}: a retired reopen lost its title"
        );

        // An M7 reopen takes the title's one job. No reopen can be queued
        // beside it, so it is offered itself to every node still to measure.
        assert_eq!(
            store
                .reopen_stale_dv_m7_titles(
                    &"d".repeat(64),
                    plurx_core::transcode::dv_refit::FIT_VERSION,
                    16,
                    again,
                )
                .await
                .expect("M7 reopen"),
            vec![file.id],
            "{backend}"
        );
        assert!(
            !store
                .request_dv_fel_head(request(
                    "title-node",
                    again,
                    FelHeadPurpose::Requalification
                ))
                .await
                .expect("refused beside the M7 job"),
            "{backend}"
        );
        for node in ["title-node", "other-node"] {
            assert_eq!(listed(node, again).await, vec![file.id], "{backend}");
        }
        let open = store
            .dv_title_demand_for_file(&scanner, 1, file.id, again)
            .await
            .expect("read the title")
            .expect("M7 reopen");
        assert_eq!(open.fel_head_target, None, "{backend}");
        assert!(open.aggregate_current, "{backend}: no whole-title read");
        let m7_job = open.queued_job_id.expect("queued M7 job");
        store
            .put_setting("jobs.paused.all", "true")
            .await
            .expect("pause background work");
        assert!(listed("title-node", again).await.is_empty(), "{backend}");
        store
            .put_setting("jobs.paused.all", "false")
            .await
            .expect("resume background work");
        // Once a node runs it, nobody else is offered it.
        claim(&store, &m7_job, again).await;
        assert!(
            listed("other-node", again + 1).await.is_empty(),
            "{backend}"
        );
    })
    .await;
}

/// An older binary's claim gate reads a requalification-only job as
/// unrestricted and would measure its own recipe in the target's place. The
/// sweep therefore asks only once every node still in the cluster proves,
/// in its current heartbeat, that it honours the target.
#[tokio::test]
async fn stale_sweep_asks_only_once_every_node_honours_its_target() {
    let directory = tempfile::tempdir().expect("contract directory");
    let path = directory.path().join("plurx.db");
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("store"));
    let scanner = "a".repeat(64);
    let file = seed_playback(&store, "title-fel-rollout").await;
    let (settled, ordinary) = active(&store, file.id, &scanner, 1_000).await;
    let recipe = playback_recipe(&settled);
    assert!(matches!(
        store
            .publish_dv_title_job(publication(&settled, &ordinary, &scanner, 1_001))
            .await
            .expect("settle original title scan"),
        JobPublishOutcome::Published { .. }
    ));
    let request = |now_ms: i64, purpose: FelHeadPurpose| FelHeadRequest {
        file_id: file.id,
        node: "title-node".into(),
        scanner_digest: scanner.clone(),
        request: recipe.clone(),
        measure_if_missing: true,
        now_ms,
        purpose,
    };
    let raw = rusqlite::Connection::open(&path).expect("raw handle");
    raw.busy_timeout(std::time::Duration::from_secs(5))
        .expect("busy timeout");
    raw.execute_batch(
        "CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY,last_seen_at INTEGER,removed_at INTEGER);
         CREATE TABLE cluster_node_capabilities(node_id TEXT,capability TEXT,last_seen_at INTEGER,
           PRIMARY KEY(node_id,capability));
         INSERT INTO cluster_nodes VALUES('title-node',50,NULL),('old-node',60,NULL),('gone-node',10,20);",
    )
    .expect("a cluster roster");
    let prove = |node: &str, seen: i64| {
        raw.execute(
            "INSERT OR REPLACE INTO cluster_node_capabilities VALUES(?1,?2,?3)",
            rusqlite::params![node, FEL_REQUALIFICATION_CAPABILITY, seen],
        )
        .expect("heartbeat proof");
    };
    prove("title-node", 50);
    // old-node's proof is from an earlier heartbeat, not its current binary.
    prove("old-node", 59);
    assert!(!store
        .request_dv_fel_head(request(1_002, FelHeadPurpose::Requalification))
        .await
        .expect("refused while a node runs an older binary"));
    // A removed node is not asked. The refusal opened nothing, so the title
    // is still settled and can be reopened.
    prove("old-node", 60);
    assert!(store
        .request_dv_fel_head(request(1_003, FelHeadPurpose::Requalification))
        .await
        .expect("admitted once every node proves it"));
    drop(directory);
}

/// Retiring pre-v4 FEL state removes, a bounded page of titles at a time,
/// every verdict row with no encoder class and the v1 verdict, and keeps v4
/// rows answering their requests. A title that held a verdict keeps an
/// (emptied) variants object, its once-qualified mark. Repeating it is a
/// no-op.
#[tokio::test]
async fn pre_v4_fel_verdicts_are_retired_in_bounded_pages() {
    use plurx_core::transcode::dv_fel_qualification as q;
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-fel-legacy").await;
        let demand = demand(&store, file.id, &scanner).await;
        let request = playback_recipe(&demand);
        let pre_v4_request = q::FelRecipeRequest::new(
            "c".repeat(64),
            request.source_size,
            request.source_mtime,
            request.envelope,
            request.output,
        );
        let pre_v4 = q::FelRecipeVerdict {
            verdict: q::FelVerdict::unmeasurable(
                pre_v4_request.identity.clone(),
                file.size,
                file.mtime,
                900,
            ),
            request: pre_v4_request,
            encoder: None,
        };
        let current = q::FelRecipeVerdict {
            verdict: q::FelVerdict::unmeasurable(
                request.identity.clone(),
                file.size,
                file.mtime,
                1_000,
            ),
            request: request.clone(),
            encoder: Some(encoder_class()),
        };
        for row in [&pre_v4, &current] {
            assert!(store
                .put_dv_fel_verdict(
                    file.id,
                    file.size,
                    file.mtime,
                    &serde_json::to_value(row).expect("row")
                )
                .await
                .expect("store row"));
        }
        // A second title holds only a v1 verdict.
        let v1_file = seed_playback(&store, "title-fel-v1").await;
        let v1 = q::FelVerdict::unmeasurable("d".repeat(64), v1_file.size, v1_file.mtime, 800);
        assert!(store
            .put_dv_fel_verdict(
                v1_file.id,
                v1_file.size,
                v1_file.mtime,
                &serde_json::to_value(&v1).expect("v1")
            )
            .await
            .expect("store v1"));
        assert!(store.retire_obsolete_dv_fel(0).await.is_err(), "{backend}");
        assert_eq!(
            store.retire_obsolete_dv_fel(1).await.expect("page"),
            1,
            "{backend}"
        );
        assert_eq!(
            store.retire_obsolete_dv_fel(8).await.expect("page"),
            1,
            "{backend}"
        );
        assert_eq!(
            store.retire_obsolete_dv_fel(8).await.expect("drained"),
            0,
            "{backend}"
        );
        let stored = store
            .get_file_probe_json(file.id)
            .await
            .expect("probe")
            .expect("probe");
        let document: serde_json::Value = serde_json::from_str(&stored).expect("json");
        let variants = document["plurx_dv_fel_variants_v3"]
            .as_object()
            .expect("variants");
        assert_eq!(
            variants.keys().collect::<Vec<_>>(),
            vec![&current.request.identity],
            "{backend}"
        );
        assert_eq!(
            q::verdict_for(Some(&stored), &current.request),
            q::VerdictState::Current(current.verdict.clone()),
            "{backend}"
        );
        let stored = store
            .get_file_probe_json(v1_file.id)
            .await
            .expect("probe")
            .expect("probe");
        let document: serde_json::Value = serde_json::from_str(&stored).expect("json");
        assert!(document.get(q::PROBE_KEY).is_none(), "{backend}");
        assert_eq!(
            document["plurx_dv_fel_variants_v3"],
            serde_json::json!({}),
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn title_consumed_playback_recipe_returns_to_ordinary_paging() {
    use plurx_core::transcode::dv_fel_qualification as q;
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-consumed-playback").await;
        let demand = bound(&store, file.id, &scanner).await;
        let _job = playback_title(&store, &demand, &scanner, Some(5_000)).await;
        assert!(
            store
                .dv_title_playback_demands(0, 1_001, None)
                .await
                .expect("live")[0]
                .playback_requested
        );
        let request = playback_recipe(&demand);
        let verdict =
            q::FelVerdict::unmeasurable(request.identity.clone(), file.size, file.mtime, 1_002);
        assert!(store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::to_value(q::FelRecipeVerdict {
                    request,
                    verdict,
                    encoder: Some(encoder_class()),
                })
                .expect("receipt")
            )
            .await
            .expect("independent quality receipt"));
        assert!(
            store
                .dv_title_demands(&scanner, demand.probe_revision, 1_003)
                .await
                .expect("past cursor")
                .is_empty(),
            "{backend}"
        );
        let maintenance = store
            .dv_title_demands(&scanner, 0, 1_003)
            .await
            .expect("maintenance");
        assert_eq!(maintenance.len(), 1, "{backend}");
        assert!(!maintenance[0].playback_requested);
    })
    .await;
}

#[tokio::test]
async fn title_viewer_bootstraps_current_work_and_keeps_recipe_interest_exact() {
    use plurx_core::transcode::dv_fel_qualification as q;
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-bootstrap-viewer").await;
        let demand = demand(&store, file.id, &scanner).await;
        let first = playback_recipe(&demand);
        assert!(store
            .request_dv_fel_variant(file.id, &first)
            .await
            .expect("register first"));
        let viewer = |request: q::FelRecipeRequest, now| TitleViewerRequest {
            file_id: file.id,
            viewer: "viewer".into(),
            request,
            scanner_digest: scanner.clone(),
            scanner_generation: 1,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        assert!(
            store
                .attach_dv_title_viewer(viewer(first.clone(), 1_000))
                .await
                .expect("bootstrap without physical admission"),
            "{backend}"
        );
        let live = store
            .dv_title_playback_demands(0, 1_001, None)
            .await
            .expect("fresh queued viewer");
        assert_eq!(live.len(), 1);
        let job = live[0].queued_job_id.clone().expect("bootstrapped job");
        assert!(store
            .attach_dv_title_viewer(viewer(first.clone(), 1_002))
            .await
            .expect("idempotent renewal"));
        assert_eq!(
            store
                .dv_title_playback_demands(0, 1_003, None)
                .await
                .expect("renewed")[0]
                .queued_job_id
                .as_deref(),
            Some(job.as_str())
        );
        let envelope = plurx_core::transcode::EnhancementRateEnvelope::resolve(
            90_000,
            plurx_core::transcode::EnhancementRateProvenance::ContainerAverageVideoUpperBound,
            3840,
            2160,
            (24, 1),
            true,
            plurx_core::transcode::EnhancementRateLimits {
                video_peak_bps: Some(130_000_000),
                ..Default::default()
            },
        )
        .expect("second exact envelope");
        let second = q::FelRecipeRequest::new(
            first.backend_identity.clone(),
            file.size,
            file.mtime,
            envelope,
            first.output,
        );
        assert!(second.valid());
        assert!(store
            .request_dv_fel_variant(file.id, &second)
            .await
            .expect("peer request"));
        assert_eq!(
            store
                .dv_title_playback_demands(0, 1_004, None)
                .await
                .expect("only exact viewer recipe")[0]
                .playback_recipes,
            vec![first.identity.clone()],
            "an unrelated pending backend is not live work"
        );
        assert!(store
            .attach_dv_title_viewer(TitleViewerRequest {
                viewer: "peer".into(),
                ..viewer(second.clone(), 1_004)
            })
            .await
            .expect("peer exact waiter"));
        let receipt = q::FelRecipeVerdict {
            request: first.clone(),
            verdict: q::FelVerdict::unmeasurable(
                first.identity.clone(),
                file.size,
                file.mtime,
                1_005,
            ),
            encoder: Some(encoder_class()),
        };
        assert!(store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::to_value(receipt).expect("receipt")
            )
            .await
            .expect("finish exact measurement"));
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: job.clone(),
                after: None,
                limit: 20,
            })
            .await
            .expect("waiters");
        assert!(waiters
            .waiters
            .iter()
            .any(|w| w.consumer_ref == first.identity && w.state == "succeeded"));
        assert!(waiters
            .waiters
            .iter()
            .any(|w| w.consumer_ref == second.identity && w.state == "pending"));
        assert!(!store
            .attach_dv_title_viewer(viewer(first, 1_006))
            .await
            .expect("completed recipe cannot revive"));
        assert!(store
            .attach_dv_title_viewer(viewer(second.clone(), 1_007))
            .await
            .expect("same viewer advances exact recipe"));
        let live = store
            .dv_title_playback_demands(0, 1_008, None)
            .await
            .expect("remaining recipe");
        assert_eq!(live[0].playback_recipes, vec![second.identity]);
    })
    .await;
}

#[tokio::test]
async fn failed_title_revisit_leaves_the_next_discovery_turn_available() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let old = seed(&store, "title-revisit-error").await;
        let new = seed(&store, "title-after-error").await;
        let mut cursor = TitleMaintenanceCursor::default();
        let rows = cursor
            .next_page(store.as_ref(), &scanner, 1, 1000)
            .await
            .expect("discovery")
            .demands;
        assert_eq!(rows[0].file_id, old.id, "{backend}");
        cursor.examined(&rows[0], &scanner);
        // The read fails before it can return or advance a row.
        assert!(cursor
            .next_page(store.as_ref(), "invalid scanner", 1, 1001)
            .await
            .is_err());
        let rows = cursor
            .next_page(store.as_ref(), &scanner, 1, 1002)
            .await
            .expect("next turn")
            .demands;
        assert_eq!(
            rows[0].file_id, new.id,
            "{backend}: a failed read pinned discovery"
        );
        cursor.examined(&rows[0], &scanner);
        let rows = cursor
            .next_page(store.as_ref(), &scanner, 1, 1003)
            .await
            .expect("historical turn")
            .demands;
        assert_eq!(rows[0].file_id, old.id, "{backend}");
        cursor.examined(&rows[0], &scanner);
        assert!(cursor
            .next_page(store.as_ref(), "invalid scanner", 1, 1004)
            .await
            .is_err());
        let rows = cursor
            .next_page(store.as_ref(), &scanner, 1, 1005)
            .await
            .expect("retry historical work")
            .demands;
        assert_eq!(
            rows.iter().map(|row| row.file_id).collect::<Vec<_>>(),
            [new.id, old.id],
            "{backend}: a failed read loses neither demand nor the position"
        );
    })
    .await;
}

#[tokio::test]
async fn maintenance_revisits_the_oldest_released_source_while_new_titles_arrive() {
    use plurx_core::store::background_jobs_resources::StorageDomainMapping;

    for_each_backend(|store, backend| async move {
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one maintenance reader per root");
        let scanner = "a".repeat(64);
        let old = seed(&store, "title-oldest").await;
        let (_, independent_id) = seed_file(&store, "title-independent").await;
        let independent = store
            .get_file(independent_id)
            .await
            .expect("read")
            .expect("file");
        let mut domains = Vec::new();
        for (file, name) in [(&old, "title-oldest"), (&independent, "title-independent")] {
            let item = store
                .get_item(file.item_id)
                .await
                .expect("read")
                .expect("item");
            domains.push(StorageDomainMapping {
                library_id: item.library_id,
                root_path: format!("/{name}"),
                domain_id: name.into(),
            });
        }
        assert!(super::set_storage_domains(store.as_ref(), domains, 1_000)
            .await
            .expect("install domains"));
        let oldest = bound(&store, old.id, &scanner).await;
        let EnqueueOutcome::Accepted {
            job_id: old_job, ..
        } = enqueue(&store, &oldest, &scanner, 1_001).await
        else {
            panic!("expected new oldest title")
        };
        let mut blocker = None;
        for index in 1..128 {
            let id = store
                .upsert_file(
                    old.item_id,
                    &format!("/title-oldest/{index}.mkv"),
                    old.size,
                    old.mtime,
                    &probe(),
                )
                .await
                .expect("populate blocked source");
            if blocker.is_none() {
                blocker = Some(active(&store, id, &scanner, 1_002).await);
            }
        }
        let (held_demand, held_job) = blocker.expect("source holder");
        reprobe(&store, &independent).await;

        let mut cursor = TitleMaintenanceCursor::default();
        // The first discovery page hits the busy disk. A permanently blocked
        // prefix must leave a discovery turn for the next disk.
        {
            let rows = cursor
                .next_page(store.as_ref(), &scanner, 1, 1_003)
                .await
                .expect("page")
                .demands;
            assert_eq!(rows.len(), 128, "{backend}");
            assert_eq!(rows[0].file_id, old.id, "{backend}");
            let job = store
                .background_job(&old_job)
                .await
                .expect("read")
                .expect("old job");
            let verdict = store
                .explain_job_claim(ClaimJob {
                    job_id: old_job.clone(),
                    expected_revision: job.revision,
                    node_id: "title-node".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::DvTitleScan,
                    payload_version: 1,
                    now_ms: 1_003,
                    dispatched_at_ms: 1_003,
                })
                .await
                .expect("read admission")
                .expect("known title");
            assert_eq!(
                verdict.block,
                Some(ClaimBlock::MaintenanceReader),
                "{backend}"
            );
            cursor.examined(rows.last().expect("full page"), &scanner);
        }
        let rows = cursor
            .next_page(store.as_ref(), &scanner, 1, 1_004)
            .await
            .expect("next disk")
            .demands;
        let free = rows.first().expect("disjoint title");
        assert_eq!(free.file_id, independent.id, "{backend}");
        cursor.examined(free, &scanner);
        store
            .bind_dv_title_demand(free.probe_revision, &scanner, 1, 1_000)
            .await
            .expect("bind independent");
        let EnqueueOutcome::Accepted {
            job_id: free_job, ..
        } = enqueue(&store, free, &scanner, 1_004).await
        else {
            panic!("expected independent title")
        };
        claim(&store, &free_job, 1_004).await;

        assert!(matches!(
            store
                .publish_dv_title_job(publication(&held_demand, &held_job, &scanner, 1_005))
                .await
                .expect("release old disk"),
            JobPublishOutcome::Published { .. }
        ));
        store
            .upsert_file(
                independent.item_id,
                "/title-independent/new.mkv",
                old.size,
                old.mtime,
                &probe(),
            )
            .await
            .expect("new demand keeps the forward walk nonempty");
        let rows = cursor
            .next_page(store.as_ref(), &scanner, 1, 1_006)
            .await
            .expect("revisit released disk")
            .demands;
        // Newest first from the last position, then around to the oldest.
        cursor.examined(&rows[0], &scanner);
        let revisited = rows.get(1).expect("old demand");
        assert_eq!(revisited.file_id, old.id, "{backend}");
        cursor.examined(revisited, &scanner);
        assert_eq!(
            claim(&store, &old_job, 1_006).await.id,
            old_job,
            "{backend}"
        );
    })
    .await;
}

#[tokio::test]
async fn first_scans_go_before_titles_reopened_over_a_stored_aggregate() {
    use plurx_core::store::background_jobs_resources::StorageDomainMapping;

    // Turns a node takes on this cursor: the files it tries, in order.
    async fn turn(
        store: &Arc<dyn Store>,
        cursor: &mut TitleMaintenanceCursor,
        scanner: &str,
    ) -> Vec<TitleDemand> {
        cursor
            .next_page(store.as_ref(), scanner, 1, 2_000)
            .await
            .expect("maintenance turn")
            .demands
    }

    for_each_backend(|store, backend| async move {
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one maintenance reader per root");
        let scanner = "a".repeat(64);
        // Two titles scanned long ago on one disk, then reopened over their
        // stored aggregates, as the M7 sweep does: same (oldest) generation.
        let first = seed(&store, "title-first-scan").await;
        let (item, size, mtime) = (first.item_id, first.size, first.mtime);
        let library = store
            .get_item(item)
            .await
            .expect("read")
            .expect("item")
            .library_id;
        assert!(super::set_storage_domains(
            store.as_ref(),
            vec![StorageDomainMapping {
                library_id: library,
                root_path: "/title-first-scan".into(),
                domain_id: "title-first-scan".into(),
            }],
            1_000
        )
        .await
        .expect("install domain"));
        let add = |name: &'static str| {
            let store = Arc::clone(&store);
            async move {
                let mut facts = probe();
                facts.dolby_vision.el_present = Some(true);
                let id = store
                    .upsert_file(
                        item,
                        &format!("/title-first-scan/{name}.mkv"),
                        size,
                        mtime,
                        &facts,
                    )
                    .await
                    .expect("title");
                store.get_file(id).await.expect("file").expect("file")
            }
        };
        let reopened = [add("reopened-a").await, add("reopened-b").await];
        for file in &reopened {
            let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
            assert!(matches!(
                store
                    .publish_dv_title_job(publication(&demand, &job, &scanner, 1_001))
                    .await
                    .expect("scanned"),
                JobPublishOutcome::Published { .. }
            ));
        }
        // The first scans: newer generations, each with its waiting job. The
        // seed file is one of them.
        let mut waiting = Vec::new();
        for file in [add("scan-a").await, add("scan-b").await] {
            let demand = bound(&store, file.id, &scanner).await;
            let EnqueueOutcome::Accepted { job_id, .. } =
                enqueue(&store, &demand, &scanner, 1_002).await
            else {
                panic!("a first scan enqueues");
            };
            waiting.push((file.id, job_id));
        }
        let seed_file = demand_for_seed(&store, item, &scanner).await;
        let mut reopened_ids: Vec<_> = reopened.iter().map(|file| file.id).collect();
        let mut swept = store
            .reopen_stale_dv_m7_titles(
                &"d".repeat(64),
                plurx_core::transcode::dv_refit::FIT_VERSION,
                16,
                1_003,
            )
            .await
            .expect("M7 sweep");
        swept.sort_unstable();
        reopened_ids.sort_unstable();
        assert_eq!(swept, reopened_ids, "{backend}: both titles reopen");

        // Every title is tried in vain, turn after turn. Whenever a turn offers a reopened
        // title, it has offered every first scan before it.
        let scans: std::collections::BTreeSet<i64> = waiting
            .iter()
            .map(|(id, _)| *id)
            .chain([seed_file])
            .collect();
        let mut cursor = TitleMaintenanceCursor::default();
        let mut evaluations = 0;
        for _ in 0..12 {
            let rows = turn(&store, &mut cursor, &scanner).await;
            let mut tried = std::collections::BTreeSet::new();
            for row in &rows {
                if reopened_ids.contains(&row.file_id) {
                    evaluations += 1;
                    assert_eq!(tried, scans, "{backend}: an evaluation went ahead");
                } else {
                    tried.insert(row.file_id);
                }
                cursor.examined(row, &scanner);
            }
            assert!(
                rows.first().is_some_and(|row| scans.contains(&row.file_id)),
                "{backend}: a turn on a freed disk starts with a first scan"
            );
        }
        // Scans that cannot start here never hold evaluations back for good.
        assert!(evaluations >= 4, "{backend}: evaluations starved");

        // Each time the disk frees, the next first scan has the reader, also
        // when the walk stopped partway through the scans it had to try.
        for _ in 0..scans.len() {
            let mut claimed = None;
            for _ in 0..3 {
                let rows = turn(&store, &mut cursor, &scanner).await;
                if let Some(row) = rows.first() {
                    cursor.examined(row, &scanner);
                    claimed = Some(row.clone());
                    break;
                }
            }
            let row = claimed.expect("work waits");
            assert!(
                scans.contains(&row.file_id),
                "{backend}: a reopened title took a first scan's reader"
            );
            cursor.claimed(&row, &scanner);
            let job_id = match row.queued_job_id.clone() {
                Some(id) => id,
                None => {
                    let demand = bound(&store, row.file_id, &scanner).await;
                    let EnqueueOutcome::Accepted { job_id, .. } =
                        enqueue(&store, &demand, &scanner, 2_000).await
                    else {
                        panic!("a first scan enqueues");
                    };
                    job_id
                }
            };
            let job = claim(&store, &job_id, 2_000).await;
            let demand = demand(&store, row.file_id, &scanner).await;
            assert!(matches!(
                store
                    .publish_dv_title_job(publication(&demand, &job, &scanner, 2_001))
                    .await
                    .expect("scanned"),
                JobPublishOutcome::Published { .. }
            ));
        }
        // With no first scan left the reopened titles follow at once.
        let mut last = Vec::new();
        for _ in 0..2 {
            let rows = turn(&store, &mut cursor, &scanner).await;
            last.extend(rows.iter().map(|row| row.file_id));
            for row in &rows {
                cursor.examined(row, &scanner);
            }
        }
        assert!(
            reopened_ids.iter().all(|id| last.contains(id)),
            "{backend}: evaluations run once the scans are done"
        );
    })
    .await;
}

/// One title reopened over its stored aggregate, and `count` titles that wait
/// for their first scan. Returns the reopened file, then the waiting ones.
async fn one_reopened_and_waiting(
    store: &Arc<dyn Store>,
    scanner: &str,
    name: &str,
    count: usize,
) -> (i64, Vec<i64>) {
    let reopened = seed_playback(store, name).await;
    let (demand, job) = active(store, reopened.id, scanner, 1_000).await;
    assert!(matches!(
        store
            .publish_dv_title_job(publication(&demand, &job, scanner, 1_001))
            .await
            .expect("scanned"),
        JobPublishOutcome::Published { .. }
    ));
    let mut waiting = Vec::new();
    for index in 0..count {
        waiting.push(add_waiting(store, &reopened, name, index).await);
    }
    assert_eq!(
        store
            .reopen_stale_dv_m7_titles(
                &"d".repeat(64),
                plurx_core::transcode::dv_refit::FIT_VERSION,
                16,
                1_003,
            )
            .await
            .expect("M7 sweep"),
        [reopened.id]
    );
    (reopened.id, waiting)
}

async fn add_waiting(store: &Arc<dyn Store>, beside: &MediaFile, name: &str, index: usize) -> i64 {
    store
        .upsert_file(
            beside.item_id,
            &format!("/{name}/waiting-{index}.mkv"),
            beside.size,
            beside.mtime,
            &probe(),
        )
        .await
        .expect("waiting title")
}

#[tokio::test]
async fn refused_scans_filling_whole_pages_do_not_stop_evaluations() {
    for count in [127, 128, 129] {
        for_each_backend(|store, backend| async move {
            let scanner = "a".repeat(64);
            let (reopened, waiting) =
                one_reopened_and_waiting(&store, &scanner, "title-full-pages", count).await;
            let mut cursor = TitleMaintenanceCursor::default();
            let mut offered = 0;
            for _ in 0..8 {
                let page = cursor
                    .next_page(store.as_ref(), &scanner, 1, 2_000)
                    .await
                    .expect("turn");
                let order: Vec<_> = page.demands.iter().map(|row| row.file_id).collect();
                if let Some(at) = order.iter().position(|id| *id == reopened) {
                    offered += 1;
                    assert!(
                        order[..at].contains(&waiting[0]),
                        "{backend}/{count}: the oldest scan was not tried first"
                    );
                }
                for row in &page.demands {
                    cursor.examined(row, &scanner);
                }
            }
            assert!(offered >= 2, "{backend}/{count}: offered {offered} times");
        })
        .await;
    }
}

#[tokio::test]
async fn evaluations_wait_out_a_long_lap_in_which_a_scan_was_claimed() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let (reopened, waiting) =
            one_reopened_and_waiting(&store, &scanner, "title-long-lap", 130).await;
        let mut cursor = TitleMaintenanceCursor::default();
        let mut offered = Vec::new();
        for index in 0..8 {
            let rows = cursor
                .next_page(store.as_ref(), &scanner, 1, 2_000)
                .await
                .expect("turn")
                .demands;
            if index == 2 {
                assert_eq!(rows.last().map(|row| row.file_id), Some(waiting[127]));
            }
            if rows.iter().any(|row| row.file_id == reopened) {
                offered.push(index);
            }
            for row in &rows {
                cursor.examined(row, &scanner);
                if index == 0 {
                    // The lap's only claim; its title waits again at once.
                    cursor.claimed(row, &scanner);
                    break;
                }
            }
        }
        // Turn 2 wraps to the oldest after a lap with a claim, turn 3 after
        // one without.
        assert_eq!(offered.first(), Some(&3), "{backend}: {offered:?}");
    })
    .await;
}

#[tokio::test]
async fn an_arriving_title_does_not_let_an_evaluation_pass_the_older_scans() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let (reopened, mut waiting) =
            one_reopened_and_waiting(&store, &scanner, "title-arrival", 3).await;
        let beside = store.get_file(reopened).await.expect("read").expect("file");
        let mut cursor = TitleMaintenanceCursor::default();
        for index in 3..7 {
            let rows = cursor
                .next_page(store.as_ref(), &scanner, 1, 2_000)
                .await
                .expect("turn")
                .demands;
            let ahead: std::collections::BTreeSet<_> = rows
                .iter()
                .map(|row| row.file_id)
                .take_while(|id| *id != reopened)
                .collect();
            assert_eq!(ahead, waiting.iter().copied().collect(), "{backend}");
            for row in &rows {
                cursor.examined(row, &scanner);
            }
            waiting.push(add_waiting(&store, &beside, "title-arrival", index).await);
        }
    })
    .await;
}

#[tokio::test]
async fn scans_that_keep_handing_themselves_back_do_not_stop_evaluations() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let (reopened, waiting) =
            one_reopened_and_waiting(&store, &scanner, "title-yielding", 3).await;
        let mut cursor = TitleMaintenanceCursor::default();
        // Whatever stands first is claimed. A scan then yields uncharged and
        // waits again; an evaluation is refused, so the turn goes on.
        let mut claims = std::collections::BTreeMap::new();
        let mut evaluations = 0;
        for _ in 0..16 {
            let rows = cursor
                .next_page(store.as_ref(), &scanner, 1, 2_000)
                .await
                .expect("turn")
                .demands;
            for row in &rows {
                cursor.examined(row, &scanner);
                if row.file_id == reopened {
                    evaluations += 1;
                } else {
                    cursor.claimed(row, &scanner);
                    *claims.entry(row.file_id).or_insert(0) += 1;
                    break;
                }
            }
        }
        assert!(evaluations >= 3, "{backend}: {evaluations} evaluations");
        for id in waiting {
            assert!(
                claims.get(&id).is_some_and(|count| *count >= 3),
                "{backend}: the scans take turns: {claims:?}"
            );
        }
    })
    .await;
}

/// The one demand of `item` that is neither added title.
async fn demand_for_seed(store: &Arc<dyn Store>, item: i64, scanner: &str) -> i64 {
    let mut found = Vec::new();
    for demand in store
        .dv_title_demands(scanner, 0, 1_000)
        .await
        .expect("demands")
    {
        let file = store
            .get_file(demand.file_id)
            .await
            .expect("file")
            .expect("file");
        if file.item_id == item && !file.path.to_string_lossy().contains("scan-") {
            found.push(demand.file_id);
        }
    }
    assert_eq!(found.len(), 1, "the seed title waits for its first scan");
    found[0]
}

#[tokio::test]
async fn title_live_paging_reaches_after_full_page_and_direct_own_interest() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let initial = seed_playback(&store, "title-many-live").await;
        let mut last = initial.id;
        let mut setup_after = 0;
        for n in 0..129 {
            let id = if n == 0 {
                initial.id
            } else {
                let mut p = probe();
                p.dolby_vision.el_present = Some(true);
                store
                    .upsert_file(
                        initial.item_id,
                        &format!("/title-many-live/{n}.mkv"),
                        initial.size,
                        initial.mtime,
                        &p,
                    )
                    .await
                    .expect("distinct source")
            };
            // Fixture discovery obeys the same ordinary page bound as the
            // scheduler. Starting every lookup at zero would hide source 129
            // before this test ever reaches the live paging assertion.
            let current = store
                .dv_title_demands(&scanner, setup_after, 1_000)
                .await
                .expect("next fixture demand page")
                .into_iter()
                .find(|demand| demand.file_id == id)
                .expect("new source follows the setup cursor");
            store
                .bind_dv_title_demand(current.probe_revision, &scanner, 1, 1_000)
                .await
                .expect("bind fixture scanner")
                .expect("current fixture generation");
            let demand = store
                .dv_title_demands(&scanner, setup_after, 1_000)
                .await
                .expect("bound fixture demand page")
                .into_iter()
                .find(|demand| demand.file_id == id)
                .expect("bound source follows the setup cursor");
            setup_after = demand.probe_revision;
            playback_title(&store, &demand, &scanner, Some(60_000)).await;
            last = id;
        }
        let first = store
            .dv_title_playback_demands(0, 1_001, None)
            .await
            .expect("first live page");
        assert_eq!(first.len(), 128, "{backend}");
        let second = store
            .dv_title_playback_demands(first.last().expect("cursor").probe_revision, 1_001, None)
            .await
            .expect("second live page");
        assert_eq!(
            second.iter().map(|d| d.file_id).collect::<Vec<_>>(),
            vec![last],
            "{backend}"
        );
        let own = store
            .dv_title_playback_demands(0, 1_001, Some(last))
            .await
            .expect("direct own interest");
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].file_id, last);
    })
    .await;
}

#[tokio::test]
async fn title_live_preemption_rejects_running_and_backoff_candidates() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let maintenance = seed(&store, "title-preempt-maintenance").await;
        let (_, current) = active(&store, maintenance.id, &scanner, 1_000).await;
        let viewer = seed_playback(&store, "title-preempt-viewer").await;
        let demand = bound(&store, viewer.id, &scanner).await;
        let candidate = playback_title(&store, &demand, &scanner, Some(60_000)).await;
        assert!(
            store
                .dv_title_can_preempt(&candidate, &current.id, "title-node", 1_001)
                .await
                .expect("queued eligible"),
            "{backend}"
        );
        let running = claim(&store, &candidate, 1_002).await;
        assert!(!store
            .dv_title_can_preempt(&candidate, &current.id, "title-node", 1_003)
            .await
            .expect("healthy running"));
        assert!(store
            .settle_job(SettleJob {
                token: running.token.expect("owner"),
                now_ms: 1_004,
                settlement: JobSettlement::Yield {
                    error_code: Some("busy".into()),
                    not_before_ms: 10_000,
                    checkpoint: None
                }
            })
            .await
            .expect("backoff"));
        assert!(!store
            .dv_title_can_preempt(&candidate, &current.id, "title-node", 1_005)
            .await
            .expect("future retry"));
    })
    .await;
}

#[tokio::test]
async fn title_live_handoff_accounts_for_current_reader_release() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let maintenance = seed(&store, "title-handoff-current").await;
        let (_, current) = active(&store, maintenance.id, &scanner, 1_000).await;
        let other = seed_playback(&store, "title-handoff-other").await;
        let other_demand = bound(&store, other.id, &scanner).await;
        let other_id = playback_title(&store, &other_demand, &scanner, Some(60_000)).await;
        let _other = claim(&store, &other_id, 1_001).await;
        let viewer = seed_playback(&store, "title-handoff-viewer").await;
        let demand = bound(&store, viewer.id, &scanner).await;
        let candidate = playback_title(&store, &demand, &scanner, Some(60_000)).await;
        assert!(
            store
                .dv_title_can_preempt(&candidate, &current.id, "title-node", 1_002)
                .await
                .expect("current release makes one slot"),
            "{backend}"
        );
        assert!(store
            .settle_job(SettleJob {
                token: current.token.expect("owner"),
                now_ms: 1_003,
                settlement: JobSettlement::Yield {
                    error_code: Some("viewer".into()),
                    not_before_ms: 10_000,
                    checkpoint: None
                }
            })
            .await
            .expect("current owner yields"));
        let _claimed = claim(&store, &candidate, 1_004).await;
    })
    .await;
}

#[tokio::test]
async fn title_terminal_episode_new_recipe_bootstraps_a_new_job() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-new-episode").await;
        let demand = bound(&store, file.id, &scanner).await;
        let first = playback_recipe(&demand);
        assert!(store
            .request_dv_fel_variant(file.id, &first)
            .await
            .expect("pending"));
        let attach = |request, now| TitleViewerRequest {
            file_id: file.id,
            viewer: "viewer".into(),
            request,
            scanner_digest: scanner.clone(),
            scanner_generation: 1,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        assert!(store
            .attach_dv_title_viewer(attach(first.clone(), 1_000))
            .await
            .expect("first episode"));
        let id = store
            .dv_title_playback_demands(0, 1_001, None)
            .await
            .expect("live")[0]
            .queued_job_id
            .clone()
            .expect("job");
        let job = claim(&store, &id, 1_002).await;
        assert!(store
            .settle_job(SettleJob {
                token: job.token.expect("owner"),
                now_ms: 1_003,
                settlement: JobSettlement::Stop {
                    error_code: "unmeasurable".into()
                }
            })
            .await
            .expect("terminal episode"));
        let second = plurx_core::transcode::dv_fel_qualification::FelRecipeRequest::new(
            "c".repeat(64),
            file.size,
            file.mtime,
            first.envelope,
            first.output,
        );
        assert!(store
            .request_dv_fel_variant(file.id, &second)
            .await
            .expect("new pending"));
        assert!(store
            .attach_dv_title_viewer(attach(second.clone(), 1_004))
            .await
            .expect("new episode"));
        let next = store
            .dv_title_playback_demands(0, 1_005, None)
            .await
            .expect("new live");
        assert_ne!(
            next[0].queued_job_id.as_deref(),
            Some(id.as_str()),
            "{backend}"
        );
        assert_eq!(next[0].playback_recipes, vec![second.identity]);
    })
    .await;
}

/// A viewer keeps one waiter row for its whole session. The row its recipe
/// settled earlier must not refuse it once that recipe is unmeasured again
/// (requested anew, or read again under an advanced scanner): the scan would
/// run as ordinary maintenance while the viewer waits unrecorded.
#[tokio::test]
async fn a_viewer_whose_recipe_is_unmeasured_again_waits_on_the_new_scan() {
    use plurx_core::transcode::dv_fel_qualification as q;
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-viewer-again").await;
        let demand = demand(&store, file.id, &scanner).await;
        let recipe = playback_recipe(&demand);
        let viewer = |scanner: &str, generation, now| TitleViewerRequest {
            file_id: file.id,
            viewer: "viewer".into(),
            request: recipe.clone(),
            scanner_digest: scanner.to_owned(),
            scanner_generation: generation,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("register"));
        assert!(store
            .attach_dv_title_viewer(viewer(&scanner, 1, 1_000))
            .await
            .expect("first wait"));
        let receipt = q::FelRecipeVerdict {
            request: recipe.clone(),
            verdict: q::FelVerdict::unmeasurable(
                recipe.identity.clone(),
                file.size,
                file.mtime,
                1_001,
            ),
            encoder: Some(encoder_class()),
        };
        assert!(store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::to_value(receipt).expect("receipt")
            )
            .await
            .expect("measured"));
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("requested anew"));
        assert!(
            store
                .attach_dv_title_viewer(viewer(&scanner, 1, 1_002))
                .await
                .expect("wait again"),
            "{backend}: a succeeded row does not refuse an unmeasured recipe"
        );
        let first = store
            .dv_title_playback_demands(0, 1_003, None)
            .await
            .expect("live")[0]
            .queued_job_id
            .clone()
            .expect("queued scan");
        let job = claim(&store, &first, 1_004).await;
        assert!(store
            .settle_job(SettleJob {
                token: job.token.expect("owner"),
                now_ms: 1_005,
                settlement: JobSettlement::Stop {
                    error_code: "unmeasurable".into()
                }
            })
            .await
            .expect("scan fails"));
        assert!(
            !store
                .attach_dv_title_viewer(viewer(&scanner, 1, 1_006))
                .await
                .expect("same generation"),
            "{backend}: the generation that failed this viewer stays settled"
        );
        assert!(
            store
                .dv_title_demands(&scanner, 0, 1_007)
                .await
                .expect("settled title")
                .is_empty(),
            "{backend}: a refused viewer reopens nothing"
        );
        let installed = "c".repeat(64);
        store
            .bind_dv_title_demand(demand.probe_revision, &installed, 2, 1_008)
            .await
            .expect("advanced scanner")
            .expect("rebound title");
        assert!(
            store
                .attach_dv_title_viewer(viewer(&installed, 2, 1_009))
                .await
                .expect("wait under the new scanner"),
            "{backend}: a failed row does not refuse the next generation"
        );
        let live = store
            .dv_title_playback_demands(0, 1_010, None)
            .await
            .expect("live again");
        assert_eq!(live.len(), 1, "{backend}");
        assert_ne!(
            live[0].queued_job_id.as_deref(),
            Some(first.as_str()),
            "{backend}"
        );
        assert_eq!(live[0].playback_recipes, vec![recipe.identity.clone()]);
    })
    .await;
}

#[tokio::test]
async fn title_manual_cancellation_suppresses_same_viewer_renewal_until_new_intent() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed_playback(&store, "title-cancelled-viewer").await;
        let demand = demand(&store, file.id, &scanner).await;
        let recipe = playback_recipe(&demand);
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("pending"));
        let viewer = |name: &str, now| TitleViewerRequest {
            file_id: file.id,
            viewer: name.into(),
            request: recipe.clone(),
            scanner_digest: scanner.clone(),
            scanner_generation: 1,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        assert!(store
            .attach_dv_title_viewer(viewer("original", 1_000))
            .await
            .expect("first intent"));
        let id = store
            .dv_title_playback_demands(0, 1_001, None)
            .await
            .expect("live")[0]
            .active_job_id
            .clone()
            .expect("job");
        store
            .cancel_job(CancelJob {
                job_id: id.clone(),
                now_ms: 1_002,
            })
            .await
            .expect("manual cancel");
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("retained request"));
        assert!(
            !store
                .attach_dv_title_viewer(viewer("original", 1_003))
                .await
                .expect("renewal respects manual cancellation"),
            "{backend}"
        );
        assert!(store
            .dv_title_demands(&scanner, 0, 1_004)
            .await
            .expect("cancelled outbox stays terminal")
            .is_empty());
        assert!(store
            .dv_title_playback_demands(0, 1_004, None)
            .await
            .expect("no revived viewer")
            .is_empty());
        assert!(store
            .attach_dv_title_viewer(viewer("new-viewer", 1_005))
            .await
            .expect("new independent intent"));
        assert_ne!(
            store
                .dv_title_playback_demands(0, 1_006, None)
                .await
                .expect("new viewer")[0]
                .active_job_id
                .as_deref(),
            Some(id.as_str())
        );
    })
    .await;
}

fn m7_receipt(
    demand: &TitleDemand,
    scanner: &str,
    probe: &plurx_core::transcode::dv_m7_receipt::M7SourceProbe,
    experiment: u8,
) -> plurx_core::transcode::dv_m7_receipt::M7Receipt {
    use plurx_core::transcode::{
        dv_m7_receipt::{CalibrationWindow, M7Binding, M7Receipt, WindowBinding, MODEL_VERSION},
        dv_m7_scoring::{
            aggregation::{Aggregator, FrozenMargin, WindowShape, AGGREGATION_REVISION},
            ModelSampleScore, SCORING_REVISION,
        },
        dv_refit::FIT_VERSION,
        Rational,
    };
    let clock = Rational::new(1, 1_000).expect("clock");
    let binding = M7Binding {
        file_id: demand.file_id,
        source_size: demand.source_size,
        source_mtime: demand.source_mtime,
        probe_revision: demand.probe_revision,
        source_sha256: [1; 32],
        held_source_version: "attested-source".into(),
        probe_sha256: probe.sha256(),
        scanner_digest: scanner.into(),
        renderer_digest: "b".repeat(64),
        scorer_sha256: [2; 32],
        model_version: MODEL_VERSION.into(),
        scoring_revision: SCORING_REVISION,
        aggregation_revision: AGGREGATION_REVISION,
        protocol_sha256: [3; 32],
        recipe_sha256: [experiment; 32],
        fit_method: FIT_VERSION.into(),
        fit_table_sha256: [4; 32],
        calibration: vec![CalibrationWindow {
            first_ordinal: 0,
            last_ordinal: 0,
            first_pts: 0,
            end_pts: 1,
            time_base: clock,
            receipt_sha256: [5; 32],
        }],
        margin: 0.12345678901234567,
        windows: vec![WindowBinding {
            first_ordinal: 1,
            last_ordinal: 1,
            first_pts: 1,
            end_pts: 2,
            time_base: clock,
            frames: 1,
            sites_per_frame: 2,
            source_census_sha256: [6; 32],
            candidate_census_sha256: [7; 32],
            authored_crop_sha256: [8; 32],
            encoder_sha256: [9; 32],
            encoded_sha256: [10; 32],
            authored_sha256: [11; 32],
            authoring_receipt_sha256: [12; 32],
            source_vcl_sha256: [13; 32],
            whole_publication_sha256: [14; 32],
            whole_readback_sha256: [15; 32],
            whole_rpu_sha256: [16; 32],
            seek_publication_sha256: [17; 32],
            seek_readback_sha256: [18; 32],
            seek_rpu_sha256: [19; 32],
        }],
    };
    let scratch = tempfile::tempdir().expect("scratch");
    let plan = [WindowShape {
        frames: 1,
        sites_per_frame: 2,
    }];
    let mut aggregate = Aggregator::new(
        scratch.path(),
        &plan,
        FrozenMargin::new(binding.margin).expect("margin"),
        Aggregator::required_spill_bytes(&plan).expect("bound"),
    )
    .expect("aggregator");
    let sample = |nits| {
        [ModelSampleScore {
            reference_luminance_nits: nits,
            served_fplus_delta_e_itp: 10.123456789012345,
            candidate_delta_e_itp: if experiment == 1 { 12.34 } else { 2.34 },
        }; 4]
    };
    aggregate
        .push_frame(
            &[
                sample(0.02),
                sample(if experiment == 2 { 0.03 } else { 0.5 }),
            ],
            || false,
        )
        .expect("score");
    let report = aggregate.finish(|| false).expect("report");
    let mut raw = Vec::new();
    let receipt = M7Receipt::from_report(binding, 1_000 + i64::from(experiment), &report, &mut raw)
        .expect("receipt");
    assert_eq!(
        receipt.report_sha256(),
        <[u8; 32]>::from(Sha256::digest(&raw))
    );
    receipt
}

#[tokio::test]
async fn m7_receipts_are_fenced_bounded_and_nonterminal_on_each_backend() {
    use plurx_core::{
        store::dv_m7_receipts::RecordM7Receipt,
        transcode::{
            dv_m7_receipt::{M7SourceProbe, PROBE_KEY as M7_KEY},
            dv_m7_scoring::aggregation::Disposition,
        },
    };
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-m7").await;
        let (demand, job) = active(&store, file.id, &scanner, 1_000).await;
        let source = M7SourceProbe::from_probe_json(&demand.probe_json).expect("source probe");
        let token = job.token.clone().expect("live claim");
        let record = |receipt, source_probe, token: JobToken, now_ms| RecordM7Receipt {
            token,
            source_probe,
            receipt,
            now_ms,
        };
        let rejected = m7_receipt(&demand, &scanner, &source, 1);
        let uncertain = m7_receipt(&demand, &scanner, &source, 2);
        assert_eq!(rejected.disposition(), Disposition::Refused);
        assert_eq!(uncertain.disposition(), Disposition::Inconclusive);

        let mut stale_token = token.clone();
        stale_token.revision += 1;
        assert!(!store
            .record_dv_m7_receipt(record(rejected.clone(), source.clone(), stale_token, 1_001,))
            .await
            .expect("lost revision"));
        assert!(!store
            .record_dv_m7_receipt(record(
                rejected.clone(),
                source.clone(),
                token.clone(),
                token.lease_expires_ms,
            ))
            .await
            .expect("expired lease"));

        let unrelated = M7SourceProbe::from_probe_json(
            r#"{"streams":[{"index":0,"codec_type":"video","color_primaries":"bt2020"}]}"#,
        )
        .expect("different source contents");
        let receipt = m7_receipt(&demand, &scanner, &unrelated, 3);
        assert!(!store
            .record_dv_m7_receipt(record(receipt, unrelated, token.clone(), 1_003,))
            .await
            .expect("source facts changed"));

        for receipt in [&rejected, &rejected, &uncertain] {
            assert!(
                store
                    .record_dv_m7_receipt(record(
                        receipt.clone(),
                        source.clone(),
                        token.clone(),
                        1_002,
                    ))
                    .await
                    .expect("payload recorded"),
                "{backend}"
            );
            let exact = store
                .dv_m7_receipt(receipt.binding(), &source)
                .await
                .expect("lookup")
                .expect("exact receipt");
            assert_eq!(exact.disposition(), receipt.disposition());
            assert_eq!(exact.report_sha256(), receipt.report_sha256());
        }
        let mut changed = uncertain.binding().clone();
        changed.windows[0].seek_readback_sha256 = [200; 32];
        assert!(store
            .dv_m7_receipt(&changed, &source)
            .await
            .expect("lookup")
            .is_none());
        changed = uncertain.binding().clone();
        changed.source_sha256 = [201; 32];
        assert!(store
            .dv_m7_receipt(&changed, &source)
            .await
            .expect("lookup")
            .is_none());
        changed = uncertain.binding().clone();
        changed.margin += 0.001;
        assert!(store
            .dv_m7_receipt(&changed, &source)
            .await
            .expect("lookup")
            .is_none());

        for experiment in 3..=9 {
            let receipt = m7_receipt(&demand, &scanner, &source, experiment);
            assert!(store
                .record_dv_m7_receipt(record(receipt, source.clone(), token.clone(), 1_020,))
                .await
                .expect("record an independent measurement"));
        }
        assert!(store
            .dv_m7_receipt(rejected.binding(), &source)
            .await
            .expect("lookup")
            .is_none());
        assert!(store
            .dv_m7_receipt(uncertain.binding(), &source)
            .await
            .expect("lookup")
            .is_some());
        let raw = store
            .get_file_probe_json(file.id)
            .await
            .expect("read")
            .expect("source");
        let document: serde_json::Value = serde_json::from_str(&raw).expect("stored JSON");
        assert_eq!(document[M7_KEY].as_object().expect("measurements").len(), 8);
        assert_eq!(
            M7SourceProbe::from_probe_json(&raw)
                .expect("same source")
                .sha256(),
            source.sha256()
        );
        let live = store
            .background_job(&job.id)
            .await
            .expect("job")
            .expect("running");
        assert_eq!(live.state, JobState::Running);
        assert_eq!(live.token.expect("held token").revision, token.revision);
        let waiters = store
            .job_waiters(WaiterQuery {
                job_id: job.id.clone(),
                after: None,
                limit: 20,
            })
            .await
            .expect("maintenance waiter");
        assert!(waiters
            .waiters
            .iter()
            .any(|waiter| waiter.consumer_kind == "dv_title_scan" && waiter.state == "pending"));

        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &job, &scanner, 1_021))
                .await
                .expect("ordinary title can still publish"),
            JobPublishOutcome::Published { .. }
        ));
        assert!(store
            .dv_m7_receipt(uncertain.binding(), &source)
            .await
            .expect("after title publish")
            .is_some());
        assert!(!store
            .record_dv_m7_receipt(record(uncertain.clone(), source.clone(), token, 1_022,))
            .await
            .expect("settled claim fenced"));
        reprobe(&store, &file).await;
        assert!(store
            .dv_m7_receipt(uncertain.binding(), &source)
            .await
            .expect("after reprobe")
            .is_none());
    })
    .await;
}

#[tokio::test]
#[expect(
    clippy::unwrap_used,
    reason = "fixture setup and assertions intentionally stop at the first invalid store result"
)]
#[expect(
    clippy::cloned_ref_to_slice_refs,
    reason = "the assertion compares the owned journal vector against an owned fixture slot"
)]
async fn m7_candidate_slots_survive_reprobe_duplicate_catalogue_ids_and_owner_change() {
    use plurx_core::{
        store::dv_m7_attempts::{
            M7CandidateAnchor, M7CandidateAuthority, M7CandidateIntent, M7CandidatePlan,
            M7CandidateReservation, M7CandidateScope,
        },
        transcode::dv_m7_receipt::M7SourceProbe,
    };
    for_each_backend(|store, backend| async move {
        let digest = [31; 32];
        let scanner = "a".repeat(64);
        let old = seed(&store, "m7-replicated-old").await;
        let mut fel_probe = probe();
        fel_probe.dolby_vision.el_present = Some(true);
        store
            .upsert_file(
                old.item_id,
                old.path.to_str().unwrap(),
                old.size,
                old.mtime,
                &fel_probe,
            )
            .await
            .unwrap();
        let alias = seed(&store, "m7-replicated-alias").await;
        assert_ne!(old.id, alias.id);
        let authority =
            |demand: &TitleDemand, token: JobToken, scanner: &str, now_ms| M7CandidateAuthority {
                token,
                source_probe: M7SourceProbe::from_probe_json(&demand.probe_json).unwrap(),
                scope: M7CandidateScope {
                    file_id: demand.file_id,
                    source_size: demand.source_size,
                    source_mtime: demand.source_mtime,
                    probe_revision: demand.probe_revision,
                    scanner_digest: scanner.into(),
                    source_sha256: digest,
                },
                now_ms,
            };
        let plan = M7CandidatePlan {
            protocol_sha256: [32; 32],
            recipe_sha256: [33; 32],
            maximum_attempts: 4,
        };
        let intent = |slot, binding| M7CandidateIntent {
            source_sha256: digest,
            protocol_sha256: plan.protocol_sha256,
            recipe_sha256: plan.recipe_sha256,
            binding_sha256: [binding; 32],
            slot,
            target_kbps: 90_000 + u32::from(slot),
            maximum_attempts: plan.maximum_attempts,
        };
        let (demand, job) = active(&store, old.id, &scanner, 1000).await;
        let owner_a = authority(&demand, job.token.unwrap(), &scanner, 1001);
        let fit_method = plurx_core::transcode::dv_refit::FIT_VERSION;
        assert!(store
            .dv_refit_demands(
                &scanner,
                fit_method,
                true,
                plurx_core::store::dv_refit_jobs::RefitWalk::Files { after_file_id: 0 },
                16
            )
            .await
            .unwrap()
            .is_empty());
        let mut complete = stats();
        complete.el_kind = TitleConstant::Consistent(plurx_core::scan::dv_title::TitleElKind::Fel);
        let mut expired = owner_a.clone();
        expired.now_ms = expired.token.lease_expires_ms;
        assert!(!store
            .record_dv_m7_title_facts(&expired, &complete)
            .await
            .unwrap());
        assert!(store
            .record_dv_m7_title_facts(&owner_a, &complete)
            .await
            .unwrap());
        assert!(store
            .dv_refit_demands(
                &scanner,
                fit_method,
                true,
                plurx_core::store::dv_refit_jobs::RefitWalk::Files { after_file_id: 0 },
                16
            )
            .await
            .unwrap()
            .iter()
            .any(|row| row.file_id == old.id));
        assert_eq!(
            store
                .background_job(&owner_a.token.job_id)
                .await
                .unwrap()
                .unwrap()
                .state,
            JobState::Running
        );
        assert_eq!(
            store.anchor_dv_m7_candidate(&owner_a, plan).await.unwrap(),
            M7CandidateAnchor::Ready,
            "{backend}"
        );
        assert_eq!(
            store
                .reserve_dv_m7_candidate_slot(&owner_a, intent(1, 41))
                .await
                .unwrap(),
            M7CandidateReservation::Conflict,
            "slot zero must be reserved before slot one"
        );
        let first = intent(0, 41);
        let (one, two) = tokio::join!(
            store.reserve_dv_m7_candidate_slot(&owner_a, first.clone()),
            store.reserve_dv_m7_candidate_slot(&owner_a, first.clone())
        );
        assert!(matches!(
            (one.unwrap(), two.unwrap()),
            (
                M7CandidateReservation::Reserved,
                M7CandidateReservation::AlreadyConsumed
            ) | (
                M7CandidateReservation::AlreadyConsumed,
                M7CandidateReservation::Reserved
            )
        ));
        assert!(store
            .settle_job(SettleJob {
                token: owner_a.token.clone(),
                settlement: JobSettlement::Yield {
                    error_code: Some("fixture_m7_restart".into()),
                    checkpoint: None,
                    not_before_ms: 1003,
                },
                now_ms: 1002,
            })
            .await
            .unwrap());
        assert_eq!(
            store
                .reserve_dv_m7_candidate_slot(&owner_a, intent(1, 41))
                .await
                .unwrap(),
            M7CandidateReservation::Fenced
        );

        let alias_demand = bound(&store, alias.id, &scanner).await;
        let EnqueueOutcome::Accepted { job_id, .. } =
            enqueue(&store, &alias_demand, &scanner, 1003).await
        else {
            panic!("new catalogue file must enqueue");
        };
        let candidate = store.background_job(&job_id).await.unwrap().unwrap();
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id,
                expected_revision: candidate.revision,
                node_id: "m7-takeover-node".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::DvTitleScan,
                payload_version: 1,
                now_ms: 1003,
                dispatched_at_ms: 1003,
            })
            .await
            .unwrap()
        else {
            panic!("a fresh owner must be able to claim the duplicate catalogue file");
        };
        let owner_b = authority(&alias_demand, job.token.unwrap(), &scanner, 1004);
        let conflicting = M7CandidatePlan {
            protocol_sha256: [45; 32],
            ..plan
        };
        assert_eq!(
            store
                .anchor_dv_m7_candidate(&owner_b, conflicting)
                .await
                .unwrap(),
            M7CandidateAnchor::DifferentProtocol,
            "a current claim on a byte-identical file cannot replace the frozen source protocol"
        );
        assert_eq!(
            store
                .dv_m7_candidate_slots(&owner_b)
                .await
                .unwrap()
                .unwrap()
                .slots,
            [first.clone()]
        );
        assert_eq!(
            store
                .reserve_dv_m7_candidate_slot(&owner_b, intent(0, 99))
                .await
                .unwrap(),
            M7CandidateReservation::AlreadyConsumed
        );
        let mut changed_probe = owner_b.clone();
        changed_probe.source_probe =
            M7SourceProbe::from_probe_json(r#"{"format":{"changed":true}}"#).unwrap();
        assert_eq!(
            store
                .reserve_dv_m7_candidate_slot(&changed_probe, intent(1, 41))
                .await
                .unwrap(),
            M7CandidateReservation::Fenced
        );
        assert!(store
            .settle_job(SettleJob {
                token: owner_b.token.clone(),
                settlement: JobSettlement::Yield {
                    error_code: Some("fixture_m7_worker_finished".into()),
                    checkpoint: None,
                    not_before_ms: 1006,
                },
                now_ms: 1005,
            })
            .await
            .unwrap());

        reprobe(&store, &old).await;
        let next_scanner = "b".repeat(64);
        let (new_demand, new_job) = active(&store, old.id, &next_scanner, 1007).await;
        let owner_c = authority(&new_demand, new_job.token.unwrap(), &next_scanner, 1008);
        assert_eq!(
            store.anchor_dv_m7_candidate(&owner_c, plan).await.unwrap(),
            M7CandidateAnchor::Ready,
        );
        for slot in 1..4 {
            assert_eq!(
                store
                    .reserve_dv_m7_candidate_slot(&owner_c, intent(slot, 41))
                    .await
                    .unwrap(),
                M7CandidateReservation::Reserved,
            );
        }
        let journal = store
            .dv_m7_candidate_slots(&owner_c)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            journal.slots,
            [first, intent(1, 41), intent(2, 41), intent(3, 41)]
        );
        assert!(store
            .reserve_dv_m7_candidate_slot(&owner_c, intent(4, 41))
            .await
            .is_err());
        assert_eq!(
            store
                .anchor_dv_m7_candidate(&owner_c, conflicting)
                .await
                .unwrap(),
            M7CandidateAnchor::DifferentProtocol,
        );
    })
    .await;
}

/// A per-file reader reserves only the library root holding its file, so one
/// disk's maintenance reader does not hold back work on another disk of the
/// same library. A file under no root still reserves every root.
#[tokio::test]
async fn a_per_file_reader_reserves_only_the_disk_that_holds_its_file() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
    use plurx_core::store::background_jobs_resources::StorageDomainMapping;
    use plurx_core::store::NewAnalysisRequest;

    for_each_backend(|store, backend| async move {
        store
            .put_setting(plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT, "1")
            .await
            .expect("one maintenance reader per root");
        let scanner = "a".repeat(64);
        let mut domains = Vec::new();
        let mut libraries = Vec::new();
        for (name, roots) in [("Two disks", ["/scope-a", "/scope-b"])] {
            let library = store
                .create_library(&NewLibrary {
                    name: name.into(),
                    kind: LibraryKind::Movies,
                    paths: roots.iter().map(Into::into).collect(),
                    anime: false,
                })
                .await
                .expect("two-root library");
            for root in roots {
                domains.push(StorageDomainMapping {
                    library_id: library.id,
                    root_path: root.into(),
                    domain_id: format!("disk-{}", &root[7..]),
                });
            }
            libraries.push(library.id);
        }
        assert!(super::set_storage_domains(store.as_ref(), domains, 1_000)
            .await
            .expect("install domains"));
        let mut files = std::collections::HashMap::new();
        for (library, path) in [
            (libraries[0], "/scope-a/a.mkv"),
            (libraries[0], "/scope-b/b.mkv"),
            (libraries[0], "/scope-b/c.mkv"),
            (libraries[0], "/scope-x/z.mkv"),
            (libraries[0], "/scope-a/e.mkv"),
        ] {
            let item = store
                .insert_item(&NewItem {
                    library_id: library,
                    kind: ItemKind::Movie,
                    parent_id: None,
                    title: path.into(),
                    year: Some(2024),
                    season_number: None,
                    episode_number: None,
                })
                .await
                .expect("item");
            let file = store
                .upsert_file(item, path, 10_000, 1, &probe())
                .await
                .expect("file");
            files.insert(path, file);
        }
        let held = |holders: &[plurx_core::store::background_jobs::SourceIoHolder], work: &str| {
            let mut keys = holders
                .iter()
                .filter(|holder| holder.work_id == work)
                .map(|holder| holder.resource_key.clone())
                .collect::<Vec<_>>();
            keys.sort();
            keys
        };

        let root_key = |path: &str| {
            format!(
                "source_io:root/{}/{}",
                libraries[0],
                hex::encode_upper(path)
            )
        };

        // Analysis hashes only its own file, on disk-a of the same library.
        let analysis = store
            .enqueue_analysis_request(&NewAnalysisRequest {
                request_id: format!("scope-analysis-{backend}"),
                file_id: files["/scope-a/e.mkv"],
                source_size: 10_000,
                source_mtime: 1,
                component: "fragment_index".to_owned(),
                pipeline_version: "b".repeat(64),
                video_identity: String::new(),
                requested_generation: "scope-generation".to_owned(),
                priority: "normal".to_owned(),
                trigger: "background".to_owned(),
                force_rebuild: false,
                target_node_id: "scope-node".to_owned(),
                not_before_ms: 1_000,
                created_at_ms: 1_000,
            })
            .await
            .expect("enqueue analysis");
        let claimed = store
            .claim_analysis_request("scope-node", 1_001, 31_001)
            .await
            .expect("claim analysis")
            .expect("analysis claims its disk");
        assert_eq!(claimed.request_id, analysis.request_id, "{backend}");
        let holders = store.source_io_holders(1_001).await.expect("holders");
        assert_eq!(
            held(&holders, &analysis.request_id),
            ["source_io:disk-a".to_owned(), root_key("/scope-a")],
            "{backend}: analysis reserves only the disk holding its file"
        );

        let admission = |job_id: String, now: i64| {
            let store = Arc::clone(&store);
            async move {
                let job = store
                    .background_job(&job_id)
                    .await
                    .expect("read")
                    .expect("job");
                store
                    .explain_job_claim(ClaimJob {
                        job_id,
                        expected_revision: job.revision,
                        node_id: "title-node".into(),
                        boot_id: uuid::Uuid::new_v4().to_string(),
                        claim_id: uuid::Uuid::new_v4().to_string(),
                        kind: JobKind::DvTitleScan,
                        payload_version: 1,
                        now_ms: now,
                        dispatched_at_ms: now,
                    })
                    .await
                    .expect("read admission")
                    .expect("known title")
                    .block
            }
        };
        let queued = |path: &'static str, now: i64| {
            let store = Arc::clone(&store);
            let scanner = scanner.clone();
            let file = files[path];
            async move {
                let demand = bound(&store, file, &scanner).await;
                let EnqueueOutcome::Accepted { job_id, .. } =
                    enqueue(&store, &demand, &scanner, now).await
                else {
                    panic!("new title demand must enqueue: {path}");
                };
                job_id
            }
        };

        // The production starvation: with disk-a's analysis running, a title
        // scan on disk-b of the same library still claims (v6 refused it).
        let (_, busy) = active(&store, files["/scope-b/b.mkv"], &scanner, 1_002).await;
        let holders = store.source_io_holders(1_002).await.expect("holders");
        assert_eq!(
            held(&holders, &busy.id),
            ["source_io:disk-b".to_owned(), root_key("/scope-b")],
            "{backend}: a title scan reserves only the disk holding its file"
        );
        // The unmapped file uses the node-local fallback and shares the title node's budget.
        let nowhere = queued("/scope-x/z.mkv", 1_003).await;
        assert_eq!(
            admission(nowhere, 1_003).await,
            Some(ClaimBlock::MaintenanceReader),
            "{backend}: a file under no root respects the node-local budget"
        );
        // The reader on scope-a fills its root budget across nodes.
        let analysis_disk = queued("/scope-a/a.mkv", 1_004).await;
        assert_eq!(
            admission(analysis_disk, 1_004).await,
            Some(ClaimBlock::MaintenanceReader),
            "{backend}: scope-a keeps one maintenance reader"
        );
        // A second reader on disk-b is still refused.
        let same_disk = queued("/scope-b/c.mkv", 1_005).await;
        assert_eq!(
            admission(same_disk, 1_005).await,
            Some(ClaimBlock::MaintenanceReader),
            "{backend}: scope-b keeps one maintenance reader"
        );
    })
    .await;
}

/// A Dolby Vision title stored as MP4, on an item of its own.
async fn seed_mp4(store: &Arc<dyn Store>, name: &str) -> MediaFile {
    let (item, _) = seed_file(store, name).await;
    let id = store
        .upsert_file(
            item,
            &format!("/{name}/title.mp4"),
            20_000,
            30,
            &ProbeResult {
                container: Some("mp4".into()),
                ..probe()
            },
        )
        .await
        .expect("MP4 title");
    store.get_file(id).await.expect("file").expect("file")
}
async fn refuse(store: &Arc<dyn Store>, job: BackgroundJob, now: i64) {
    assert!(store
        .settle_job(SettleJob {
            token: job.token.expect("token"),
            settlement: JobSettlement::Fail {
                error_code: "title_scan_refused".into(),
            },
            now_ms: now,
        })
        .await
        .expect("refusal verdict"));
}

/// A successor scanner keeps what it would only reproduce: a predecessor's
/// complete aggregate, settled or on still-open demand. Refusals (whatever
/// the container), open work, and another scanner's aggregate are left for
/// the ordinary rotation, which reads them again. Nothing is written when
/// there is nothing to carry.
#[tokio::test]
async fn title_verdicts_carry_forward_only_where_the_successor_reproduces_them() {
    for_each_backend(|store, backend| async move {
        let predecessor = "a".repeat(64);
        let successor = "b".repeat(64);
        let stranger = "c".repeat(64);
        let predecessors = vec![predecessor.clone()];

        let published = seed(&store, "carry-published").await;
        assert_eq!(published.container.as_deref(), Some("mkv"), "{backend}");
        let (demand, job) = active(&store, published.id, &predecessor, 1_000).await;
        let carried = demand.probe_revision;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &job, &predecessor, 1_001))
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        let refused_mkv = seed(&store, "carry-refused-mkv").await;
        let (_, job) = active(&store, refused_mkv.id, &predecessor, 1_000).await;
        refuse(&store, job, 1_001).await;
        let refused_mp4 = seed_mp4(&store, "carry-refused-mp4").await;
        assert_eq!(refused_mp4.container.as_deref(), Some("mp4"), "{backend}");
        let (_, job) = active(&store, refused_mp4.id, &predecessor, 1_000).await;
        refuse(&store, job, 1_001).await;
        let open = seed(&store, "carry-open").await;
        let open_demand = bound(&store, open.id, &predecessor).await;
        assert!(matches!(
            enqueue(&store, &open_demand, &predecessor, 1_000).await,
            EnqueueOutcome::Accepted { .. }
        ));
        let open_aggregate = seed(&store, "carry-open-aggregate").await;
        assert!(matches!(
            store
                .publish_dv_title_from_analysis(analysis(&open_aggregate, &predecessor))
                .await
                .expect("index pass aggregate"),
            AnalysisTitleOutcome::Published
        ));
        let foreign = seed(&store, "carry-foreign").await;
        let (demand, job) = active(&store, foreign.id, &stranger, 1_000).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &job, &stranger, 1_001))
                .await
                .expect("publish under another scanner"),
            JobPublishOutcome::Published { .. }
        ));

        assert_eq!(
            store
                .carry_forward_dv_title_verdicts(&successor, 2, &predecessors)
                .await
                .expect("carry"),
            2,
            "{backend}: the settled and the open aggregate"
        );
        assert_eq!(
            store
                .carry_forward_dv_title_verdicts(&successor, 2, &predecessors)
                .await
                .expect("carry again"),
            0,
            "{backend}: nothing left to carry"
        );
        let mut reread: Vec<i64> = store
            .dv_title_demands(&successor, 0, 2_000)
            .await
            .expect("successor demands")
            .into_iter()
            .map(|d| d.file_id)
            .collect();
        reread.sort_unstable();
        let mut expected = vec![
            refused_mkv.id,
            refused_mp4.id,
            open.id,
            open_aggregate.id,
            foreign.id,
        ];
        expected.sort_unstable();
        assert_eq!(
            reread, expected,
            "{backend}: what the successor reads again"
        );
        assert_eq!(
            stored_aggregate(&store, published.id).await,
            Some(stats()),
            "{backend}: the carried aggregate stays published"
        );
        let reopened = store
            .dv_title_demands(&successor, 0, 2_000)
            .await
            .expect("successor demands")
            .into_iter()
            .find(|d| d.file_id == open_aggregate.id)
            .expect("open demand stays open");
        assert_eq!(
            DvTitleStats::from_probe_json(&reopened.probe_json),
            Some(stats()),
            "{backend}: the open title settles from its carried aggregate, without a read"
        );
        // The carried generation is the successor's own: binding it is a no-op,
        // and it still reopens when the source changes.
        assert_eq!(
            store
                .bind_dv_title_demand(carried, &successor, 2, 1_000)
                .await
                .expect("bind carried"),
            Some(carried),
            "{backend}"
        );
        assert_eq!(stored_aggregate(&store, published.id).await, Some(stats()));
        reprobe(&store, &published).await;
        assert!(
            demand_for(&store, published.id, &successor).await > carried,
            "{backend}: a changed source is read again"
        );

        for invalid in [vec!["not a digest".to_owned()], vec![successor.clone()]] {
            assert!(
                store
                    .carry_forward_dv_title_verdicts(&successor, 2, &invalid)
                    .await
                    .is_err(),
                "{backend}: {invalid:?}"
            );
        }
        assert_eq!(
            store
                .carry_forward_dv_title_verdicts(&successor, 2, &[])
                .await
                .expect("no predecessors"),
            0
        );
    })
    .await;
}

/// A scanner whose sources change without a generation advance leaves its
/// predecessor's titles stranded: at the same generation no worker may rebind
/// them and no viewer may attach, so the scan queued for the old digest waits
/// for an executable no node runs (one title in production, 2026-11-29). Advancing
/// the generation lets the installed scanner take the title and the viewer
/// attach to fresh work under it.
#[tokio::test]
async fn a_title_stranded_on_a_same_generation_digest_returns_after_an_advance() {
    for_each_backend(|store, backend| async move {
        let previous = "a".repeat(64);
        let installed = "c".repeat(64);
        let file = seed_playback(&store, "title-stranded-digest").await;
        let stranded = bound(&store, file.id, &previous).await;
        let EnqueueOutcome::Accepted {
            job_id: old_job, ..
        } = enqueue(&store, &stranded, &previous, 1_000).await
        else {
            panic!("the previous scanner's work must enqueue");
        };
        let recipe = playback_recipe(&stranded);
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("register the viewer's recipe"));
        let viewer = |generation, now| TitleViewerRequest {
            file_id: file.id,
            viewer: "viewer".into(),
            request: recipe.clone(),
            scanner_digest: installed.clone(),
            scanner_generation: generation,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        assert!(
            !store
                .attach_dv_title_viewer(viewer(1, 1_001))
                .await
                .expect("same-generation viewer"),
            "{backend}: a viewer never rotates a same-generation binding"
        );
        assert_eq!(
            store
                .bind_dv_title_demand(stranded.probe_revision, &installed, 1, 1_002)
                .await
                .expect("same-generation worker"),
            None,
            "{backend}: the same generation keeps the previous scanner's binding"
        );
        let rotated = store
            .bind_dv_title_demand(stranded.probe_revision, &installed, 2, 1_003)
            .await
            .expect("advanced worker")
            .expect("an advance rebinds the stranded title");
        assert_ne!(
            rotated, stranded.probe_revision,
            "{backend}: a new scanner reads again"
        );
        assert!(
            store
                .attach_dv_title_viewer(viewer(2, 1_004))
                .await
                .expect("advanced viewer"),
            "{backend}: the viewer attaches once the title is bound to its scanner"
        );
        let live = store
            .dv_title_playback_demands(0, 1_005, None)
            .await
            .expect("live viewer demand");
        let title = live
            .iter()
            .find(|demand| demand.file_id == file.id)
            .expect("the viewer's title is live work");
        let job = title
            .queued_job_id
            .as_deref()
            .expect("fresh work for the installed scanner");
        assert_ne!(
            job, old_job,
            "{backend}: the previous scanner's job is not reused"
        );
        assert_eq!(title.scanner_digest.as_deref(), Some(installed.as_str()));
    })
    .await;
}

/// After a scanner advance, watching a title still bound to the predecessor
/// moves it to the installed scanner and queues its scan at once, instead of
/// leaving the viewer without priority until maintenance reaches the title.
/// The worker's own rule holds: only a higher generation rebinds, never over
/// another live viewer, and only for a recipe that still needs measuring.
#[tokio::test]
async fn a_viewer_rebinds_a_title_left_on_a_predecessor_scanner() {
    for_each_backend(|store, backend| async move {
        let previous = "a".repeat(64);
        let installed = "c".repeat(64);
        let file = seed_playback(&store, "title-viewer-rebind").await;
        let stranded = bound(&store, file.id, &previous).await;
        let EnqueueOutcome::Accepted {
            job_id: old_job, ..
        } = enqueue(&store, &stranded, &previous, 1_000).await
        else {
            panic!("the predecessor's work must enqueue");
        };
        let recipe = playback_recipe(&stranded);
        let viewer = |name: &str, scanner: &str, generation, now| TitleViewerRequest {
            file_id: file.id,
            viewer: name.into(),
            request: recipe.clone(),
            scanner_digest: scanner.to_owned(),
            scanner_generation: generation,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        // Binding the predecessor to its own revision answers only while the
        // title is still its: a probe that changes nothing.
        let still_bound = |now| {
            let (store, previous) = (store.clone(), previous.clone());
            async move {
                store
                    .bind_dv_title_demand(stranded.probe_revision, &previous, 1, now)
                    .await
                    .expect("predecessor binding")
                    == Some(stranded.probe_revision)
            }
        };

        assert!(!store
            .attach_dv_title_viewer(viewer("new", &installed, 2, 1_001))
            .await
            .expect("unregistered recipe"));
        assert!(
            still_bound(1_002).await,
            "{backend}: a viewer with nothing to measure rotates nothing"
        );
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("register the viewer's recipe"));
        assert!(!store
            .attach_dv_title_viewer(viewer("new", &installed, 1, 1_003))
            .await
            .expect("same generation"));
        assert!(
            still_bound(1_004).await,
            "{backend}: the same generation never replaces a scanner"
        );

        assert!(store
            .attach_dv_title_viewer(viewer("old", &previous, 1, 1_005))
            .await
            .expect("viewer of the predecessor"));
        assert!(!store
            .attach_dv_title_viewer(viewer("new", &installed, 2, 1_006))
            .await
            .expect("another viewer waits"));
        assert!(
            still_bound(1_007).await,
            "{backend}: a live viewer keeps the scan it waits on"
        );

        // The other viewer stopped renewing.
        assert!(
            store
                .attach_dv_title_viewer(viewer("new", &installed, 2, 61_006))
                .await
                .expect("rebind"),
            "{backend}: the viewer moves the title to its newer scanner"
        );
        let live = store
            .dv_title_playback_demands(0, 61_007, Some(file.id))
            .await
            .expect("live viewer demand");
        assert_eq!(live.len(), 1, "{backend}");
        assert_eq!(live[0].scanner_digest.as_deref(), Some(installed.as_str()));
        assert_eq!(live[0].scanner_generation, 2, "{backend}");
        assert_ne!(live[0].probe_revision, stranded.probe_revision, "{backend}");
        assert_eq!(live[0].playback_recipes, vec![recipe.identity.clone()]);
        let job = live[0].queued_job_id.clone().expect("fresh scan");
        assert_ne!(job, old_job, "{backend}: the old scan is not reused");
        assert_eq!(
            store
                .background_job(&old_job)
                .await
                .expect("old scan")
                .expect("old scan is kept")
                .state,
            plurx_core::store::background_jobs::JobState::Cancelled,
            "{backend}: the predecessor's scan ends with its binding"
        );

        assert!(
            !store
                .attach_dv_title_viewer(viewer("old", &previous, 1, 61_008))
                .await
                .expect("predecessor viewer"),
            "{backend}: an older scanner never takes the title back"
        );
        assert!(store
            .attach_dv_title_viewer(viewer("new", &installed, 2, 61_009))
            .await
            .expect("renewal"));
        let renewed = store
            .dv_title_playback_demands(0, 61_010, Some(file.id))
            .await
            .expect("renewed demand");
        assert_eq!(renewed[0].probe_revision, live[0].probe_revision);
        assert_eq!(
            renewed[0].queued_job_id.as_deref(),
            Some(job.as_str()),
            "{backend}: a renewal joins the same scan"
        );
    })
    .await;
}

/// A scan that failed under the predecessor scanner says nothing about the
/// installed one: the same viewer may still move the title and wait again.
#[tokio::test]
async fn a_predecessors_failed_scan_does_not_stop_its_viewer_rebinding() {
    for_each_backend(|store, backend| async move {
        let previous = "a".repeat(64);
        let installed = "c".repeat(64);
        let file = seed_playback(&store, "title-viewer-rebind-failed").await;
        let title = bound(&store, file.id, &previous).await;
        let recipe = playback_recipe(&title);
        assert!(store
            .request_dv_fel_variant(file.id, &recipe)
            .await
            .expect("register"));
        let viewer = |scanner: &str, generation, now| TitleViewerRequest {
            file_id: file.id,
            viewer: "viewer".into(),
            request: recipe.clone(),
            scanner_digest: scanner.to_owned(),
            scanner_generation: generation,
            deadline_ms: now + 60_000,
            now_ms: now,
        };
        assert!(store
            .attach_dv_title_viewer(viewer(&previous, 1, 1_000))
            .await
            .expect("first wait"));
        let first = store
            .dv_title_playback_demands(0, 1_001, Some(file.id))
            .await
            .expect("live")[0]
            .queued_job_id
            .clone()
            .expect("queued scan");
        let job = claim(&store, &first, 1_002).await;
        assert!(store
            .settle_job(SettleJob {
                token: job.token.expect("owner"),
                now_ms: 1_003,
                settlement: JobSettlement::Stop {
                    error_code: "unmeasurable".into()
                }
            })
            .await
            .expect("scan fails"));
        assert!(!store
            .attach_dv_title_viewer(viewer(&previous, 1, 1_004))
            .await
            .expect("the generation that failed stays settled"));
        assert!(
            store
                .attach_dv_title_viewer(viewer(&installed, 2, 1_005))
                .await
                .expect("installed scanner"),
            "{backend}"
        );
        let live = store
            .dv_title_playback_demands(0, 1_006, Some(file.id))
            .await
            .expect("live again");
        assert_eq!(live.len(), 1, "{backend}");
        assert_ne!(live[0].queued_job_id.as_deref(), Some(first.as_str()));
        assert_eq!(live[0].scanner_digest.as_deref(), Some(installed.as_str()));
    })
    .await;
}

fn prepare(file: &MediaFile, now: i64, limit: i64) -> PrepareTitleRequest {
    PrepareTitleRequest {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
        now_ms: now,
        ttl_ms: 10_000,
        limit,
    }
}

/// Prepare records one expiring request on the title's demand row: a repeat
/// joins it, the cluster-wide cap refuses a new one, a scanner rotation
/// carries it, and publication answers it.
#[tokio::test]
async fn title_prepare_request_joins_caps_rides_rotation_and_ends_at_publication() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let successor = "b".repeat(64);
        let file = seed(&store, "title-prepare").await;
        let other = seed(&store, "title-prepare-other").await;
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&file, 1_000, 1))
                .await
                .expect("request"),
            PrepareTitleOutcome::Requested { until_ms: 11_000 },
            "{backend}"
        );
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&file, 2_000, 1))
                .await
                .expect("repeat"),
            PrepareTitleOutcome::Joined { until_ms: 11_000 },
            "{backend}: a repeat keeps the standing expiry"
        );
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&other, 2_000, 1))
                .await
                .expect("capped"),
            PrepareTitleOutcome::QueueFull,
            "{backend}"
        );
        assert_eq!(
            store
                .dv_title_prepare_until(other.id, 2_000)
                .await
                .expect("lookup"),
            None,
            "{backend}: a refusal writes nothing"
        );
        let changed = PrepareTitleRequest {
            source_size: other.size + 1,
            ..prepare(&other, 2_000, 2)
        };
        assert_eq!(
            store
                .request_dv_title_prepare(changed)
                .await
                .expect("changed source"),
            PrepareTitleOutcome::SourceChanged,
            "{backend}"
        );
        let listed = store
            .dv_title_prepared_files((0, 0), 2_000, 16)
            .await
            .expect("prepared");
        assert_eq!(listed.len(), 1, "{backend}");
        assert_eq!(listed[0].file_id, file.id);
        assert_eq!(listed[0].prepare_until_ms, 11_000);
        assert!(
            store
                .dv_title_prepared_files(
                    (listed[0].prepare_until_ms, listed[0].revision),
                    2_000,
                    16
                )
                .await
                .expect("after cursor")
                .is_empty(),
            "{backend}: the cursor moves past what it read"
        );

        // A scanner rotation replaces the demand row and keeps the request.
        let first = bound(&store, file.id, &scanner).await;
        let rotated = store
            .bind_dv_title_demand(first.probe_revision, &successor, 2, 2_000)
            .await
            .expect("rotate")
            .expect("unowned title rotates");
        assert!(rotated > first.probe_revision, "{backend}");
        assert_eq!(
            store
                .dv_title_prepare_until(file.id, 2_000)
                .await
                .expect("lookup"),
            Some(11_000),
            "{backend}: rotation carries the request"
        );

        // Publication answers it; a later Prepare finds the title ready.
        let (demand, job) = {
            let demand = demand(&store, file.id, &successor).await;
            let EnqueueOutcome::Accepted { job_id, .. } =
                enqueue(&store, &demand, &successor, 2_000).await
            else {
                panic!("{backend}: rotated title enqueues");
            };
            let job = claim(&store, &job_id, 2_000).await;
            (demand, job)
        };
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&demand, &job, &successor, 2_001))
                .await
                .expect("publish"),
            JobPublishOutcome::Published { .. }
        ));
        assert_eq!(
            store
                .dv_title_prepare_until(file.id, 2_002)
                .await
                .expect("lookup"),
            None,
            "{backend}: publication clears the request"
        );
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&file, 2_002, 64))
                .await
                .expect("ready"),
            PrepareTitleOutcome::Ready,
            "{backend}"
        );
        // The cap counted only a standing request; it is free again.
        assert!(matches!(
            store
                .request_dv_title_prepare(prepare(&other, 2_002, 1))
                .await
                .expect("request other"),
            PrepareTitleOutcome::Requested { .. }
        ));
    })
    .await;
}

/// A settled generation ends its request and refuses a new one; an expired
/// request no longer counts, lists or shows, and a fresh one replaces it. A
/// file the scan does not read is refused without a write.
#[tokio::test]
async fn title_prepare_request_expires_ends_at_settlement_and_refuses_non_titles() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "title-prepare-settled").await;
        assert!(matches!(
            store
                .request_dv_title_prepare(prepare(&file, 1_000, 64))
                .await
                .expect("request"),
            PrepareTitleOutcome::Requested { .. }
        ));
        assert!(store
            .dv_title_prepared_files((0, 0), 11_000, 16)
            .await
            .expect("expired")
            .is_empty());
        assert_eq!(
            store
                .dv_title_prepare_until(file.id, 11_000)
                .await
                .expect("expired lookup"),
            None,
            "{backend}"
        );
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&file, 11_000, 1))
                .await
                .expect("fresh request"),
            PrepareTitleOutcome::Requested { until_ms: 21_000 },
            "{backend}: an expired request neither joins nor holds the cap"
        );
        let (_, job) = active(&store, file.id, &scanner, 11_000).await;
        assert_eq!(
            store
                .active_file_job(JobKind::DvTitleScan, file.id, file.size, file.mtime)
                .await
                .expect("in-flight job")
                .map(|active| active.id),
            Some(job.id.clone()),
            "{backend}: the Picture row's job lookup finds the running scan"
        );
        store
            .cancel_job(CancelJob {
                job_id: job.id.clone(),
                now_ms: 11_001,
            })
            .await
            .expect("cancel");
        assert_eq!(
            store
                .dv_title_prepare_until(file.id, 11_002)
                .await
                .expect("lookup"),
            None,
            "{backend}: settlement clears the request"
        );
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&file, 11_002, 64))
                .await
                .expect("settled"),
            PrepareTitleOutcome::Settled,
            "{backend}"
        );
        let (_, plain) = super::seed_file(&store, "title-prepare-plain").await;
        let plain = store.get_file(plain).await.expect("file").expect("file");
        assert_eq!(
            store
                .request_dv_title_prepare(prepare(&plain, 11_002, 64))
                .await
                .expect("plain"),
            PrepareTitleOutcome::NotApplicable,
            "{backend}"
        );
        assert_eq!(
            store
                .request_dv_title_prepare(PrepareTitleRequest {
                    file_id: i64::MAX,
                    ..prepare(&plain, 11_002, 64)
                })
                .await
                .expect("missing"),
            PrepareTitleOutcome::NotApplicable,
            "{backend}"
        );
    })
    .await;
}
